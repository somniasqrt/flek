//! "Sign in to Slack": an embedded webview on app.slack.com (ADR 0001).
//!
//! A script on app.slack.com waits for `localConfig_v2` (written once the
//! user is signed in) and hands the tokens and `navigator.userAgent` over by
//! navigating to `https://flek.invalid/…#<json>`. That navigation is caught
//! and cancelled here, so it never leaves the machine. The `d` cookie is
//! HttpOnly, so it is read from the webview's native cookie store. The
//! window has no IPC access (no capability names it).

use std::sync::atomic::{AtomicU8, Ordering};

use flek_core::auth::{self, OriginKind, SessionOrigin};
use flek_core::Secret;
use serde::Deserialize;
use tauri::webview::{Cookie, NewWindowResponse};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::state::{self, AppState, Status};

pub const LABEL: &str = "signin";
const SLACK_URL: &str = "https://app.slack.com/";
const DONE_HOST: &str = "flek.invalid";

const CAPTURE_SCRIPT: &str = r#"
(function () {
  if (location.origin !== "https://app.slack.com") return;
  function tick() {
    try {
      var raw = localStorage.getItem("localConfig_v2");
      var cfg = raw ? JSON.parse(raw) : null;
      var teams = cfg && cfg.teams ? Object.keys(cfg.teams).map(function (k) {
        var t = cfg.teams[k];
        return { id: t.id || k, name: t.name || "", token: t.token };
      }).filter(function (t) {
        return typeof t.token === "string" && t.token.indexOf("xoxc-") === 0;
      }) : [];
      if (teams.length) {
        var payload = JSON.stringify({ teams: teams, user_agent: navigator.userAgent });
        location.href = "https://flek.invalid/signed-in#" + encodeURIComponent(payload);
        return;
      }
    } catch (e) {}
    setTimeout(tick, 1000);
  }
  tick();
})();
"#;

/// The "Open" links next to workspaces point to app.slack.com, but Slack's own
/// click handler fails in this window and swallows the click. Follow the link
/// in place before that handler runs. The page stays on screen for a second or
/// two, and a second click would cancel the first one, so ignore repeats and
/// dim the link meanwhile.
const OPEN_WORKSPACE_SCRIPT: &str = r#"
(function () {
  if (window !== window.top || !/(^|\.)slack\.com$/.test(location.hostname)) return;
  var opening = false;
  window.addEventListener("click", function (event) {
    var link = event.target && event.target.closest ? event.target.closest("a[href]") : null;
    if (!link || link.protocol !== "https:" || link.host !== "app.slack.com") return;
    event.preventDefault();
    event.stopImmediatePropagation();
    if (opening) return;
    opening = true;
    link.style.opacity = "0.5";
    document.documentElement.style.cursor = "progress";
    setTimeout(function () {
      opening = false;
      link.style.opacity = "";
      document.documentElement.style.cursor = "";
    }, 15000);
    location.href = link.href;
  }, true);
})();
"#;

/// Follows the page's own link to the web client. Without one it opens the
/// workspace's `/messages`, which leads there; app.slack.com alone would show
/// Slack's home page. Limited per window, so it cannot loop.
const CONTINUE_IN_BROWSER_SCRIPT: &str = r#"
(function () {
  if (!/(^|\.)slack\.com$/.test(location.hostname) || location.hostname === "app.slack.com") return;
  var tries = 0;
  (function next() {
    var link = Array.prototype.find.call(document.querySelectorAll("a[href]"), function (a) {
      if (a.protocol !== "https:" || !/(^|\.)slack\.com$/.test(a.host)) return false;
      return a.host === "app.slack.com" || /in_browser/.test(a.getAttribute("data-qa") || "") ||
        (a.host === location.host && /^\/(messages|client)(\/|$)/.test(a.pathname));
    });
    if (!link && tries++ < 15) { setTimeout(next, 200); return; }
    location.href = link ? link.href : location.origin + "/messages";
  })();
})();
"#;

#[derive(Deserialize)]
struct Captured {
    teams: Vec<CapturedTeam>,
    user_agent: String,
}

#[derive(Deserialize)]
struct CapturedTeam {
    token: String,
}

/// Opens (or focuses) the sign-in window.
pub fn open(app: &AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window(LABEL) {
        w.show()?;
        return w.set_focus();
    }
    let handle = app.clone();
    let popup_handle = app.clone();
    let continued = AtomicU8::new(0);
    let url: Url = SLACK_URL.parse().expect("valid URL");
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(url))
        .title(crate::i18n::t(
            app.state::<AppState>().settings().language,
            crate::i18n::Key::SignIn,
        ))
        .inner_size(520.0, 760.0)
        .incognito(true)
        .initialization_script(CAPTURE_SCRIPT)
        .initialization_script(OPEN_WORKSPACE_SCRIPT)
        // Slack opens a chosen workspace in a new tab. This window has no tabs,
        // so continue in place; other sites belong in the user's browser.
        .on_new_window(move |url, _| {
            trace_page("new tab", &url);
            let app = popup_handle.clone();
            match popup_target(&url) {
                Popup::SameWindow => {
                    tauri::async_runtime::spawn(async move {
                        if let Some(w) = app.get_webview_window(LABEL) {
                            let _ = w.navigate(url);
                        }
                    });
                }
                Popup::Browser => {
                    let _ = crate::commands::open_url(app, url.to_string());
                }
                Popup::Ignore => {}
            }
            NewWindowResponse::Deny
        })
        .on_page_load(|_, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                trace_page("loaded", payload.url());
            }
        })
        .on_navigation(move |url| {
            // The "Launching…" page tries to open the official app and then waits.
            // Refuse, and take its "use Slack in your browser" way instead.
            if url.scheme() == "slack" {
                if continued.load(Ordering::Relaxed) < 3 {
                    continued.fetch_add(1, Ordering::Relaxed);
                    let app = handle.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Some(w) = app.get_webview_window(LABEL) {
                            let _ = w.eval(CONTINUE_IN_BROWSER_SCRIPT);
                        }
                    });
                }
                return false;
            }
            if url.host_str() != Some(DONE_HOST) {
                return true;
            }
            // Read the source window, not a substring of the destination URL.
            let current = handle.get_webview_window(LABEL).and_then(|w| w.url().ok());
            if !completion_allowed(current.as_ref(), url) {
                return false;
            }
            let fragment = url.fragment().unwrap_or_default();
            if fragment.len() > 256 * 1024 {
                return false;
            }
            let decoded = percent_encoding::percent_decode_str(fragment).decode_utf8_lossy();
            let captured = serde_json::from_str::<Captured>(&decoded).ok();
            let app = handle.clone();
            tauri::async_runtime::spawn(async move { finish(app, captured).await });
            false
        });
    if let Some(ua) = auth::webview::sign_in_user_agent() {
        builder = builder.user_agent(&ua);
    }
    builder.build()?;
    state::set_status(app, Status::SigningIn);
    Ok(())
}

/// The window was closed by hand before signing in finished.
pub fn closed(app: &AppHandle) {
    if app.state::<AppState>().status() == Status::SigningIn {
        state::set_status(
            app,
            Status::SignIn {
                desktop: state::desktop_installed(),
                reason: None,
            },
        );
    }
}

async fn finish(app: AppHandle, captured: Option<Captured>) {
    let state = app.state::<AppState>();
    // Sign-out cannot race a pending auth.test and let it save credentials later.
    let _maintenance = state.maintenance.lock().await;
    let result = async {
        let mut captured = captured.ok_or_else(|| "signin_page_invalid".to_owned())?;
        captured.user_agent = bounded_page_text(&captured.user_agent, 512);
        if captured.teams.is_empty() || captured.teams.len() > 64 {
            return Err("signin_page_invalid".to_owned());
        }
        let window = app
            .get_webview_window(LABEL)
            .ok_or_else(|| "signin_window_closed".to_owned())?;
        let cookie = session_cookie(&window)?;
        let origin = SessionOrigin::new(OriginKind::Webview, captured.user_agent);
        let creds = &app.state::<AppState>().creds;

        auth::validate_and_save_first(
            creds,
            captured
                .teams
                .into_iter()
                .map(|team| Secret::new(team.token)),
            cookie,
            Some(origin),
        )
        .await
        .map_err(|e| e.to_string())
    }
    .await;

    // Status first, then close: closing reports an abandoned sign-in.
    match result {
        Ok(session) => state::start(&app, session),
        Err(reason) => {
            // Codes and core error texts only; neither carries a secret.
            eprintln!("sign-in failed: {reason}");
            state::set_status(
                &app,
                Status::SignIn {
                    desktop: state::desktop_installed(),
                    reason: Some(reason),
                },
            );
        }
    }
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.destroy();
    }
    crate::show_main(&app);
}

/// The HttpOnly `d` cookie from the webview's cookie store. It is set for
/// `.slack.com`, and on macOS `cookies_for_url` only returns cookies whose domain
/// equals the host exactly, so read them all and match the domain here.
fn session_cookie(window: &WebviewWindow) -> Result<Secret, String> {
    let cookies = window
        .cookies()
        .map_err(|_| "signin_cookie_unreadable".to_owned())?;
    pick_session_cookie(&cookies).ok_or_else(|| "signin_cookie_missing".to_owned())
}

fn pick_session_cookie(cookies: &[Cookie<'static>]) -> Option<Secret> {
    cookies
        .iter()
        .find(|c| {
            c.name() == "d"
                && c.value().starts_with("xoxd-")
                && matches!(c.domain(), Some("slack.com" | "app.slack.com"))
        })
        .map(|c| Secret::new(c.value().to_owned()))
}

#[derive(Debug, PartialEq)]
enum Popup {
    SameWindow,
    Browser,
    Ignore,
}

fn popup_target(url: &Url) -> Popup {
    let host = url.host_str().unwrap_or_default();
    let slack = host == "slack.com" || host.ends_with(".slack.com");
    match url.scheme() {
        _ if !url.username().is_empty() || url.password().is_some() => Popup::Ignore,
        "https" if slack && url.port_or_known_default() == Some(443) => Popup::SameWindow,
        "http" | "https" if !slack => Popup::Browser,
        _ => Popup::Ignore,
    }
}

/// Development builds print which sign-in page is open, to debug the flow.
fn trace_page(step: &str, url: &Url) {
    if cfg!(debug_assertions) {
        eprintln!("sign-in: {step} {}", public_page(url));
    }
}

/// Host and plain-word path parts only: sign-in URLs can carry one-time codes.
fn public_page(url: &Url) -> String {
    let path: Vec<&str> = url
        .path_segments()
        .into_iter()
        .flatten()
        .map(|part| {
            let plain = part.len() <= 20
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || matches!(b, b'-' | b'_'));
            if plain {
                part
            } else {
                "…"
            }
        })
        .collect();
    format!("{}/{}", url.host_str().unwrap_or("-"), path.join("/"))
}

/// Only the actual HTTPS Slack app page can hand off a captured session.
fn completion_allowed(current: Option<&Url>, destination: &Url) -> bool {
    current.is_some_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("app.slack.com")
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
    }) && destination.scheme() == "https"
        && destination.host_str() == Some(DONE_HOST)
        && destination.port_or_known_default() == Some(443)
        && destination.username().is_empty()
        && destination.password().is_none()
        && destination.path() == "/signed-in"
}

/// Page metadata is display/header input only, never a path or command.
fn bounded_page_text(value: &str, max_bytes: usize) -> String {
    let mut result = String::new();
    for c in value.chars().filter(|c| !c.is_control()) {
        if result.len() + c.len_utf8() > max_bytes {
            break;
        }
        result.push(c);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_requires_the_exact_slack_source_origin() {
        let done = Url::parse("https://flek.invalid/signed-in#fake").unwrap();
        for source in [
            "https://app.slack.com/client/T",
            "https://app.slack.com:443/",
        ] {
            assert!(completion_allowed(
                Some(&Url::parse(source).unwrap()),
                &done
            ));
        }
        for source in [
            "https://app.slack.com.evil.test",
            "http://app.slack.com",
            "https://evil.test/?u=app.slack.com",
            "https://app.slack.com@evil.test",
            "https://evil@app.slack.com",
            "https://app.slack.com:8443/",
        ] {
            assert!(
                !completion_allowed(Some(&Url::parse(source).unwrap()), &done),
                "{source}"
            );
        }
        assert!(!completion_allowed(None, &done));
        let slack = Url::parse(SLACK_URL).unwrap();
        for target in [
            "http://flek.invalid/signed-in",
            "https://flek.invalid/other",
            "https://flek.invalid.evil.test/signed-in",
            "https://evil@flek.invalid/signed-in",
        ] {
            assert!(!completion_allowed(
                Some(&slack),
                &Url::parse(target).unwrap()
            ));
        }
    }

    #[test]
    fn new_tabs_stay_in_the_window_only_for_slack() {
        for (url, expected) in [
            ("https://fake.slack.com/ssb/redirect?x=1", Popup::SameWindow),
            ("https://slack.com/signin", Popup::SameWindow),
            ("https://example.test/", Popup::Browser),
            ("https://slack.com.evil.test/", Popup::Browser),
            ("https://evilslack.com/", Popup::Browser),
            ("https://slack.com@evil.test/", Popup::Ignore),
            ("http://fake.slack.com/", Popup::Ignore),
            ("https://fake.slack.com:8443/", Popup::Ignore),
            ("slack://open", Popup::Ignore),
            ("about:blank", Popup::Ignore),
            ("javascript:alert(1)", Popup::Ignore),
            ("file:///tmp/a", Popup::Ignore),
        ] {
            assert_eq!(popup_target(&Url::parse(url).unwrap()), expected, "{url}");
        }
    }

    #[test]
    fn session_cookie_is_found_on_the_parent_domain_only() {
        let cookie = |name: &'static str, value: &'static str, domain: &'static str| {
            Cookie::build((name, value)).domain(domain).build()
        };
        let noise = [
            cookie("d", "xoxd-evil", "slack.com.evil.test"),
            cookie("d", "xoxd-other", "files.slack.com"),
            cookie("d", "other", ".slack.com"),
            cookie("d-s", "xoxd-no", ".slack.com"),
        ];
        assert!(pick_session_cookie(&noise).is_none());
        for domain in [".slack.com", "slack.com", "app.slack.com"] {
            let mut cookies = noise.to_vec();
            cookies.push(cookie("d", "xoxd-fake%2B", domain));
            assert_eq!(
                pick_session_cookie(&cookies).unwrap().expose(),
                "xoxd-fake%2B",
                "{domain}"
            );
        }
    }

    #[test]
    fn traced_pages_hide_codes_queries_and_fragments() {
        for (url, shown) in [
            (
                "https://fake.slack.com/z-app-123-abc?token=1#x",
                "fake.slack.com/…",
            ),
            (
                "https://app.slack.com/client/T0FAKE",
                "app.slack.com/client/…",
            ),
            (
                "https://fake.slack.com/ssb/redirect?code=9",
                "fake.slack.com/ssb/redirect",
            ),
        ] {
            assert_eq!(public_page(&Url::parse(url).unwrap()), shown);
        }
    }

    #[test]
    fn untrusted_page_metadata_is_bounded_and_has_no_controls() {
        assert_eq!(bounded_page_text("team\r\n\0\tname", 256), "teamname");
        assert_eq!(bounded_page_text(&"я".repeat(300), 511).len(), 510);
        assert_eq!(bounded_page_text(&"a".repeat(1024), 512).len(), 512);
    }
}
