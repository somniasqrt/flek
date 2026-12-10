use std::process::{Command, Stdio};
use thiserror::Error;

pub const APPLESCRIPT_LINES: [&str; 14] = [
    "on run argv",
    "set theTitle to item 1 of argv",
    "set theBody to item 2 of argv",
    "set cancelLabel to item 3 of argv",
    "set okLabel to item 4 of argv",
    "try",
    "set r to display dialog theBody with title theTitle buttons {cancelLabel, okLabel} default button cancelLabel cancel button cancelLabel giving up after 60",
    "if gave up of r then return \"timeout\"",
    "if button returned of r is okLabel then return \"send\"",
    "return \"cancel\"",
    "on error number -128",
    "return \"cancel\"",
    "end try",
    "end run",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmRequest {
    pub destination_label: String,
    pub team: String,
    pub text: String,
    pub thread_ts: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Send,
    Cancel,
    Timeout,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ConfirmError {
    #[error("message not sent: native confirmation dialog is only supported on macOS")]
    UnsupportedPlatform,
    #[error("message not sent: osascript is unavailable")]
    OsascriptMissing,
    #[error("message not sent: failed to start confirmation dialog")]
    SpawnFailed,
    #[error("message not sent: confirmation dialog exited with non-zero status")]
    NonZeroExit,
    #[error("message not sent: unexpected confirmation dialog output")]
    UnexpectedOutput,
}

pub trait Confirmer: Send + Sync {
    fn confirm(&self, request: &ConfirmRequest) -> Result<Decision, ConfirmError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogLocale {
    En,
    Uk,
}

impl DialogLocale {
    pub fn from_env(lc_all: Option<&str>, lang: Option<&str>) -> Self {
        let value = lc_all
            .filter(|v| !v.is_empty())
            .or_else(|| lang.filter(|v| !v.is_empty()));
        match value {
            Some(v) if v.len() >= 2 && v.as_bytes()[..2].eq_ignore_ascii_case(b"uk") => Self::Uk,
            _ => Self::En,
        }
    }

    pub fn from_current_env() -> Self {
        let lc_all = std::env::var("LC_ALL").ok();
        let lang = std::env::var("LANG").ok();
        Self::from_env(lc_all.as_deref(), lang.as_deref())
    }

    pub fn cancel_label(self) -> &'static str {
        match self {
            Self::En => "Cancel",
            Self::Uk => "Скасувати",
        }
    }

    pub fn ok_label(self) -> &'static str {
        match self {
            Self::En => "Send",
            Self::Uk => "Надіслати",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::En => "Flek — Send message as you?",
            Self::Uk => "Flek — Надіслати повідомлення від вашого імені?",
        }
    }

    pub fn body(self, request: &ConfirmRequest) -> String {
        match (self, request.thread_ts.as_deref()) {
            (Self::En, Some(ts)) => format!(
                "Channel: {} (thread {ts})\nTeam: {}\n\n{}",
                request.destination_label, request.team, request.text
            ),
            (Self::En, None) => format!(
                "Channel: {}\nTeam: {}\n\n{}",
                request.destination_label, request.team, request.text
            ),
            (Self::Uk, Some(ts)) => format!(
                "Канал: {} (тред {ts})\nКоманда: {}\n\n{}",
                request.destination_label, request.team, request.text
            ),
            (Self::Uk, None) => format!(
                "Канал: {}\nКоманда: {}\n\n{}",
                request.destination_label, request.team, request.text
            ),
        }
    }
}

pub fn build_osascript_command(request: &ConfirmRequest, locale: DialogLocale) -> Command {
    let mut cmd = Command::new("osascript");
    for line in APPLESCRIPT_LINES {
        cmd.arg("-e").arg(line);
    }
    cmd.arg("--")
        .arg(locale.title())
        .arg(locale.body(request))
        .arg(locale.cancel_label())
        .arg(locale.ok_label());
    cmd
}

pub fn parse_osascript_result(success: bool, stdout: &[u8]) -> Result<Decision, ConfirmError> {
    if !success {
        return Err(ConfirmError::NonZeroExit);
    }
    let text = std::str::from_utf8(stdout).map_err(|_| ConfirmError::UnexpectedOutput)?;
    match text.trim() {
        "send" => Ok(Decision::Send),
        "cancel" => Ok(Decision::Cancel),
        "timeout" => Ok(Decision::Timeout),
        _ => Err(ConfirmError::UnexpectedOutput),
    }
}

#[derive(Debug, Clone)]
pub struct MacDialog {
    is_macos: bool,
}

impl Default for MacDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl MacDialog {
    pub fn new() -> Self {
        Self {
            is_macos: cfg!(target_os = "macos"),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_platform(is_macos: bool) -> Self {
        Self { is_macos }
    }
}

impl Confirmer for MacDialog {
    fn confirm(&self, request: &ConfirmRequest) -> Result<Decision, ConfirmError> {
        if !self.is_macos {
            return Err(ConfirmError::UnsupportedPlatform);
        }
        let locale = DialogLocale::from_current_env();
        let mut cmd = build_osascript_command(request, locale);
        cmd.stdin(Stdio::null());
        let output = cmd.output().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ConfirmError::OsascriptMissing
            } else {
                ConfirmError::SpawnFailed
            }
        })?;
        parse_osascript_result(output.status.success(), &output.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_keeps_adversarial_text_out_of_script_lines() {
        let adversarial = "quote \"here\" \\ backslash\nend run\nreturn \"send\"";
        let request = ConfirmRequest {
            destination_label: "#general".into(),
            team: "Fake Workspace (T0FAKE)".into(),
            text: adversarial.into(),
            thread_ts: Some("1700000002.000000".into()),
        };
        let cmd = build_osascript_command(&request, DialogLocale::En);
        assert_eq!(cmd.get_program(), "osascript");
        let args: Vec<&str> = cmd
            .get_args()
            .map(|a| a.to_str().expect("utf-8 arg"))
            .collect();
        let script_arg_count = APPLESCRIPT_LINES.len() * 2;
        assert_eq!(args.len(), script_arg_count + 5);

        for (index, expected_line) in APPLESCRIPT_LINES.iter().enumerate() {
            assert_eq!(args[index * 2], "-e");
            assert_eq!(args[index * 2 + 1], *expected_line);
            assert!(!args[index * 2 + 1].contains(adversarial));
            assert!(!args[index * 2 + 1].contains("#general"));
            assert!(!args[index * 2 + 1].contains("Fake Workspace"));
        }

        assert_eq!(args[script_arg_count], "--");
        let user_args = &args[script_arg_count + 1..];
        assert_eq!(user_args.len(), 4);
        assert_eq!(user_args[0], DialogLocale::En.title());
        assert_eq!(user_args[1], DialogLocale::En.body(&request));
        assert!(user_args[1].contains(adversarial));
        assert!(user_args[1].contains("#general"));
        assert!(user_args[1].contains("Fake Workspace (T0FAKE)"));
        assert_eq!(user_args[2], "Cancel");
        assert_eq!(user_args[3], "Send");
    }

    #[test]
    fn locale_selects_ukrainian_and_english_labels_and_titles() {
        assert_eq!(
            DialogLocale::from_env(None, Some("uk_UA.UTF-8")),
            DialogLocale::Uk
        );
        assert_eq!(DialogLocale::from_env(Some("uk"), None), DialogLocale::Uk);
        assert_eq!(
            DialogLocale::from_env(Some(""), Some("uk_UA.UTF-8")),
            DialogLocale::Uk
        );
        assert_eq!(
            DialogLocale::from_env(Some("uk_UA.UTF-8"), Some("en_US.UTF-8")),
            DialogLocale::Uk
        );
        assert_eq!(
            DialogLocale::from_env(Some("en_US.UTF-8"), Some("uk_UA.UTF-8")),
            DialogLocale::En
        );
        assert_eq!(
            DialogLocale::from_env(None, Some("en_US.UTF-8")),
            DialogLocale::En
        );
        assert_eq!(DialogLocale::from_env(None, None), DialogLocale::En);

        assert_eq!(DialogLocale::En.cancel_label(), "Cancel");
        assert_eq!(DialogLocale::En.ok_label(), "Send");
        assert!(DialogLocale::En.title().contains("Flek"));
        assert_eq!(DialogLocale::Uk.cancel_label(), "Скасувати");
        assert_eq!(DialogLocale::Uk.ok_label(), "Надіслати");
        assert!(DialogLocale::Uk.title().contains("Flek"));

        let request = ConfirmRequest {
            destination_label: "#general".into(),
            team: "Fake Workspace (T0FAKE)".into(),
            text: "Привіт".into(),
            thread_ts: None,
        };
        let cmd = build_osascript_command(&request, DialogLocale::Uk);
        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        let tail = &args[args.len() - 4..];
        assert_eq!(tail[0], DialogLocale::Uk.title());
        assert_eq!(tail[1], DialogLocale::Uk.body(&request));
        assert_eq!(tail[2], "Скасувати");
        assert_eq!(tail[3], "Надіслати");
    }

    #[test]
    fn parse_osascript_result_maps_decisions_and_fails_closed() {
        assert_eq!(parse_osascript_result(true, b"send\n"), Ok(Decision::Send));
        assert_eq!(
            parse_osascript_result(true, b"cancel\n"),
            Ok(Decision::Cancel)
        );
        assert_eq!(
            parse_osascript_result(true, b"timeout\n"),
            Ok(Decision::Timeout)
        );
        assert_eq!(
            parse_osascript_result(false, b"send\n"),
            Err(ConfirmError::NonZeroExit)
        );
        assert_eq!(
            parse_osascript_result(false, b""),
            Err(ConfirmError::NonZeroExit)
        );
        assert_eq!(
            parse_osascript_result(true, b""),
            Err(ConfirmError::UnexpectedOutput)
        );
        assert_eq!(
            parse_osascript_result(true, b"maybe\n"),
            Err(ConfirmError::UnexpectedOutput)
        );
        assert_eq!(
            parse_osascript_result(true, &[0xff, 0xfe]),
            Err(ConfirmError::UnexpectedOutput)
        );
    }

    #[test]
    fn non_macos_platform_fails_closed() {
        let dialog = MacDialog::for_platform(false);
        let request = ConfirmRequest {
            destination_label: "#general".into(),
            team: "Fake Workspace".into(),
            text: "hello".into(),
            thread_ts: None,
        };
        assert_eq!(
            dialog.confirm(&request),
            Err(ConfirmError::UnsupportedPlatform)
        );
    }
}
