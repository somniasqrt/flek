//! "Sign in to Slack": an embedded webview on app.slack.com (ADR 0001).
//!
//! A script on app.slack.com waits for `localConfig_v2` (written once the
//! user is signed in) and hands the tokens and `navigator.userAgent` over by
//! navigating to `https://flek.invalid/…#<json>`. That navigation is caught
//! and cancelled in `signin_window`, so it never leaves the machine. The `d`
//! cookie is HttpOnly, so it is read from the webview's native cookie store.
//! The window has no IPC access (no capability names it).

use flek_core::auth::{self, OriginKind, SessionOrigin};
use flek_core::Secret;
use tauri::{AppHandle, Manager};

use crate::signin_window::{self, bounded_page_text, session_cookie, Captured, SLACK};
use crate::state::{self, AppState, Status};

pub use crate::signin_window::LABEL;

/// Opens (or focuses) the sign-in window.
pub fn open(app: &AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window(LABEL) {
        w.show()?;
        return w.set_focus();
    }
    let mut builder = signin_window::builder(
        app,
        SLACK,
        |app, captured| {
            tauri::async_runtime::spawn(finish(app, captured));
        },
        |app, url| {
            let _ = crate::commands::open_url(app, url.to_string());
        },
    )
    .title(crate::i18n::t(
        app.state::<AppState>().settings().language,
        crate::i18n::Key::SignIn,
    ))
    .inner_size(520.0, 760.0);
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
        let cookie = session_cookie(&window, &SLACK)?;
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
