//! Drives the real sign-in window through a local stand-in for Slack: the
//! workspace link whose handler fails, the "Launching…" page, and a session
//! cookie on the parent domain. Nothing here contacts Slack or the Keychain.
//! It covers Flek's side only; if Slack changes its pages, sign in by hand.

#[cfg(target_os = "macos")]
#[allow(dead_code, unused_imports)]
#[path = "../src/signin_window.rs"]
mod signin_window;

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

/// Not run elsewhere yet: Windows sign-in was never tried on a real machine.
#[cfg(not(target_os = "macos"))]
fn main() {
    println!("signin_window: skipped, macOS only");
}

#[cfg(target_os = "macos")]
mod macos {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    use super::signin_window::{self, session_cookie, Site};

    const TOKEN: &str = "xoxc-fake-token";
    const COOKIE: &str = "xoxd-fake%2Bcookie";
    const DOMAIN: &str = "slack.localhost";

    type Log = Arc<Mutex<Vec<String>>>;

    pub fn run() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Log::default();
        let requests = log.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = requests.clone();
                std::thread::spawn(move || serve(stream, port, &log));
            }
        });

        let site = Site {
            scheme: "http",
            domain: DOMAIN,
            port,
        };
        let (tx, rx) = mpsc::channel();
        let external = Log::default();
        let opened = external.clone();
        let mut app = tauri::Builder::default()
            .build(tauri::generate_context!())
            .unwrap();
        app.set_activation_policy(tauri::ActivationPolicy::Accessory);
        let window = signin_window::builder(
            app.handle(),
            site,
            move |_, captured| {
                let _ = tx.send(captured);
            },
            move |_, url| opened.lock().unwrap().push(url.to_string()),
        )
        .visible(false)
        .build()
        .unwrap();

        std::thread::spawn(move || {
            // A panic here must fail the test, not leave the event loop running.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let captured = rx
                    .recv_timeout(Duration::from_secs(30))
                    .unwrap_or_else(|_| panic!("no session handed over; requests: {log:?}"))
                    .expect("usable page data");
                let tokens: Vec<_> = captured.teams.iter().map(|t| t.token.as_str()).collect();
                assert_eq!(tokens, [TOKEN]);
                let cookie = session_cookie(&window, &site).expect("session cookie");
                assert_eq!(cookie.expose(), COOKIE);
                let log = log.lock().unwrap();
                let opens = log.iter().filter(|r| r.contains("/open")).count();
                assert_eq!(opens, 1, "repeated clicks must not restart: {log:?}");
                assert_eq!(*external.lock().unwrap(), ["https://example.test/terms"]);
            }));
            println!(
                "signin_window: {}",
                if result.is_ok() { "ok" } else { "FAILED" }
            );
            std::process::exit(i32::from(result.is_err()));
        });
        app.run(|_, _| {});
    }

    fn serve(mut stream: TcpStream, port: u16, log: &Log) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (mut line, mut host, mut cookie) = (String::new(), String::new(), String::new());
        reader.read_line(&mut line).unwrap_or_default();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) < 3 {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "host" => host = value.trim().to_owned(),
                    "cookie" => cookie = value.trim().to_owned(),
                    _ => {}
                }
            }
        }
        let path = line.split(' ').nth(1).unwrap_or("/").to_owned();
        let sub = host.split(DOMAIN).next().unwrap_or_default().to_owned();
        log.lock().unwrap().push(format!("{sub}{path}"));
        let signed_in = cookie.contains(COOKIE);
        let url = |sub: &str, path: &str| format!("http://{sub}{DOMAIN}:{port}{path}");
        let redirect = |to: String| format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\n");
        let (head, body) = match (sub.as_str(), path.as_str()) {
            ("app.", "/") => (redirect(url("", "/get-started")), String::new()),
            ("", "/get-started") => (String::new(), get_started(&url("app.", "/open"))),
            // Slow enough for an impatient second click.
            ("app.", "/open") => {
                std::thread::sleep(Duration::from_millis(600));
                (redirect(url("team.", "/login")), String::new())
            }
            ("team.", "/login") => (
                format!(
                    "{}Set-Cookie: d={COOKIE}; Domain={DOMAIN}; Path=/; HttpOnly\r\n",
                    redirect(url("team.", "/ssb/redirect"))
                ),
                String::new(),
            ),
            ("team.", "/ssb/redirect") => (String::new(), LAUNCHING.to_owned()),
            ("team.", "/messages/T0FAKE") if signed_in => {
                (redirect(url("app.", "/client/T0FAKE")), String::new())
            }
            ("app.", "/client/T0FAKE") if signed_in => (String::new(), client()),
            _ => (
                "HTTP/1.1 404 Not Found\r\n".to_owned(),
                "not found".to_owned(),
            ),
        };
        let head = if head.is_empty() {
            "HTTP/1.1 200 OK\r\n".to_owned()
        } else {
            head
        };
        let _ = write!(
            stream,
            "{head}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }

    /// As seen on 2026-12-22: the page cancels the click, then its own code fails.
    fn get_started(open: &str) -> String {
        format!(
            r#"<a id="terms" href="https://example.test/terms" target="_blank">Terms</a>
            <a id="open" href="{open}" target="_blank"><span>Open</span></a>
            <script>
              var open = document.getElementById("open");
              open.addEventListener("click", function (e) {{ e.preventDefault(); Promise.reject("failed"); }});
              document.getElementById("terms").click();
              for (var i = 1; i < 4; i++) setTimeout(function () {{ open.firstChild.click(); }}, i * 100);
            </script>"#
        )
    }

    const LAUNCHING: &str = r#"<a href="/help">Help</a>
        <a data-qa="ssb_redirect_open_in_browser" href="/messages/T0FAKE">use Slack in your browser</a>
        <script>location.href = "slack://T0FAKE/magic-login/fake";</script>"#;

    fn client() -> String {
        format!(
            r#"<script>setTimeout(function () {{
              localStorage.setItem("localConfig_v2", JSON.stringify({{ teams: {{ T0FAKE: {{ id: "T0FAKE", token: "{TOKEN}" }} }} }}));
            }}, 200);</script>"#
        )
    }
}
