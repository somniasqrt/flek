//! The sign-in window itself: Slack's page, the scripts that carry the user
//! through it and the hand-over of the session. It knows nothing about Flek's
//! state, so `tests/signin_window.rs` drives this same code in a real webview
//! against a local stand-in for Slack.

use std::sync::atomic::{AtomicU8, Ordering};

use flek_core::Secret;
use serde::Deserialize;
use tauri::webview::{Cookie, NewWindowResponse};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "signin";
const DONE_HOST: &str = "flek.invalid";

/// Where Slack lives. The app only ever uses [`SLACK`].
#[derive(Debug, Clone, Copy)]
pub struct Site {
    pub scheme: &'static str,
    pub domain: &'static str,
    pub port: u16,
}

pub const SLACK: Site = Site {
    scheme: "https",
    domain: "slack.com",
    port: 443,
};

impl Site {
    /// The web client's page, `https://app.slack.com/`.
    pub fn app_url(&self) -> Url {
        // `Url` drops the scheme's default port.
        format!("{}://app.{}:{}/", self.scheme, self.domain, self.port)
            .parse()
            .expect("valid URL")
    }

    fn owns(&self, host: &str) -> bool {
        host.strip_suffix(self.domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    }

    /// Gives a script the `APP` origin and the `ours(hostname)` check.
    fn script(&self, body: &str) -> String {
        format!(
            "(function () {{ var APP = {app:?}, DOMAIN = {domain:?}; \
             function ours(h) {{ return h === DOMAIN || h.endsWith(\".\" + DOMAIN); }}\n{body}\n}})();",
            app = self.app_url().origin().ascii_serialization(),
            domain = self.domain,
        )
    }
}

const CAPTURE_SCRIPT: &str = r#"
(function () {
  if (location.origin !== APP) return;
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
  if (window !== window.top || !ours(location.hostname)) return;
  var opening = false;
  window.addEventListener("click", function (event) {
    var link = event.target && event.target.closest ? event.target.closest("a[href]") : null;
    if (!link || link.origin !== APP) return;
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
  if (!ours(location.hostname) || location.origin === APP) return;
  var tries = 0;
  (function next() {
    var link = Array.prototype.find.call(document.querySelectorAll("a[href]"), function (a) {
      if (a.protocol !== location.protocol || !ours(a.hostname)) return false;
      return a.origin === APP || /in_browser/.test(a.getAttribute("data-qa") || "") ||
        (a.origin === location.origin && /^\/(messages|client)(\/|$)/.test(a.pathname));
    });
    if (!link && tries++ < 15) { setTimeout(next, 200); return; }
    location.href = link ? link.href : location.origin + "/messages";
  })();
})();
"#;

#[derive(Deserialize)]
pub struct Captured {
    pub teams: Vec<CapturedTeam>,
    pub user_agent: String,
}

#[derive(Deserialize)]
pub struct CapturedTeam {
    pub token: String,
}

/// Prepares the window. `on_captured` gets what the signed-in page handed over
/// (`None` when it was unusable); `on_external` gets links to other sites.
pub fn builder<'a>(
    app: &'a AppHandle,
    site: Site,
    on_captured: impl Fn(AppHandle, Option<Captured>) + Send + 'static,
    on_external: impl Fn(AppHandle, Url) + Send + 'static,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    let handle = app.clone();
    let popup_handle = app.clone();
    let continued = AtomicU8::new(0);
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(site.app_url()))
        .incognito(true)
        .initialization_script(site.script(CAPTURE_SCRIPT))
        .initialization_script(site.script(OPEN_WORKSPACE_SCRIPT))
        // Slack opens a chosen workspace in a new tab. This window has no tabs,
        // so continue in place; other sites belong in the user's browser.
        .on_new_window(move |url, _| {
            trace_page("new tab", &url);
            let app = popup_handle.clone();
            match popup_target(&site, &url) {
                Popup::SameWindow => {
                    tauri::async_runtime::spawn(async move {
                        if let Some(w) = app.get_webview_window(LABEL) {
                            let _ = w.navigate(url);
                        }
                    });
                }
                Popup::Browser => on_external(app, url),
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
                            let _ = w.eval(site.script(CONTINUE_IN_BROWSER_SCRIPT));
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
            if !completion_allowed(&site, current.as_ref(), url) {
                return false;
            }
            let fragment = url.fragment().unwrap_or_default();
            if fragment.len() > 256 * 1024 {
                return false;
            }
            let decoded = percent_encoding::percent_decode_str(fragment).decode_utf8_lossy();
            let captured = serde_json::from_str::<Captured>(&decoded).ok();
            on_captured(handle.clone(), captured);
            false
        })
}

/// The HttpOnly `d` cookie from the webview's cookie store. It is set for
/// `.slack.com`, and on macOS `cookies_for_url` only returns cookies whose domain
/// equals the host exactly, so read them all and match the domain here.
pub fn session_cookie(window: &WebviewWindow, site: &Site) -> Result<Secret, String> {
    let cookies = window
        .cookies()
        .map_err(|_| "signin_cookie_unreadable".to_owned())?;
    pick_session_cookie(site, &cookies).ok_or_else(|| "signin_cookie_missing".to_owned())
}

fn pick_session_cookie(site: &Site, cookies: &[Cookie<'static>]) -> Option<Secret> {
    cookies
        .iter()
        .find(|c| {
            c.name() == "d"
                && c.value().starts_with("xoxd-")
                && c.domain()
                    .is_some_and(|d| d.strip_prefix("app.").unwrap_or(d) == site.domain)
        })
        .map(|c| Secret::new(c.value().to_owned()))
}

#[derive(Debug, PartialEq)]
enum Popup {
    SameWindow,
    Browser,
    Ignore,
}

fn popup_target(site: &Site, url: &Url) -> Popup {
    let slack = site.owns(url.host_str().unwrap_or_default());
    match url.scheme() {
        _ if !url.username().is_empty() || url.password().is_some() => Popup::Ignore,
        scheme
            if slack && scheme == site.scheme && url.port_or_known_default() == Some(site.port) =>
        {
            Popup::SameWindow
        }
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
fn completion_allowed(site: &Site, current: Option<&Url>, destination: &Url) -> bool {
    current.is_some_and(|url| {
        url.origin() == site.app_url().origin()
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
pub fn bounded_page_text(value: &str, max_bytes: usize) -> String {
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
    fn slack_is_exactly_the_https_site() {
        assert_eq!(SLACK.app_url().as_str(), "https://app.slack.com/");
        for host in ["slack.com", "app.slack.com", "a.b.slack.com"] {
            assert!(SLACK.owns(host), "{host}");
        }
        for host in ["", "evilslack.com", "slack.com.evil.test", "com"] {
            assert!(!SLACK.owns(host), "{host}");
        }
        assert!(SLACK
            .script("")
            .contains(r#"APP = "https://app.slack.com", DOMAIN = "slack.com""#));
    }

    #[test]
    fn completion_requires_the_exact_slack_source_origin() {
        let done = Url::parse("https://flek.invalid/signed-in#fake").unwrap();
        for source in [
            "https://app.slack.com/client/T",
            "https://app.slack.com:443/",
        ] {
            assert!(completion_allowed(
                &SLACK,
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
                !completion_allowed(&SLACK, Some(&Url::parse(source).unwrap()), &done),
                "{source}"
            );
        }
        assert!(!completion_allowed(&SLACK, None, &done));
        let slack = SLACK.app_url();
        for target in [
            "http://flek.invalid/signed-in",
            "https://flek.invalid/other",
            "https://flek.invalid.evil.test/signed-in",
            "https://evil@flek.invalid/signed-in",
        ] {
            assert!(!completion_allowed(
                &SLACK,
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
            assert_eq!(
                popup_target(&SLACK, &Url::parse(url).unwrap()),
                expected,
                "{url}"
            );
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
        assert!(pick_session_cookie(&SLACK, &noise).is_none());
        for domain in [".slack.com", "slack.com", "app.slack.com"] {
            let mut cookies = noise.to_vec();
            cookies.push(cookie("d", "xoxd-fake%2B", domain));
            assert_eq!(
                pick_session_cookie(&SLACK, &cookies).unwrap().expose(),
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
