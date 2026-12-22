//! Connects the bundled `flek` CLI (its MCP server) to Claude Desktop by
//! editing `claude_desktop_config.json`. The file belongs to the user and may
//! hold secrets of other servers: keep a backup, never log its contents.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Map, Value};

const SERVER: &str = "flek";

/// What Preferences shows. `cli` is `None` when this build has no bundled CLI.
#[derive(Debug, Serialize)]
pub struct ClaudeInfo {
    cli: Option<String>,
    /// Flek runs from the disk image or a temporary copy, so its path is not
    /// permanent and must not be written anywhere.
    movable: bool,
    installed: bool,
    connected: bool,
}

pub fn info() -> ClaudeInfo {
    let cli = bundled_cli();
    let config = config_path();
    ClaudeInfo {
        movable: cli.as_deref().is_some_and(is_temporary),
        installed: config
            .as_deref()
            .and_then(Path::parent)
            .is_some_and(Path::is_dir),
        connected: match (&cli, &config) {
            (Some(cli), Some(config)) => is_connected(config, cli),
            _ => false,
        },
        cli: cli.map(|p| p.to_string_lossy().into_owned()),
    }
}

pub fn connect(ukrainian: bool) -> Result<(), &'static str> {
    let cli = bundled_cli().ok_or("claude_cli_missing")?;
    if is_temporary(&cli) {
        return Err("claude_move_app");
    }
    let config = config_path().ok_or("claude_not_installed")?;
    write_entry(&config, &cli, ukrainian)
}

/// The installer puts `flek` next to the app's own executable.
fn bundled_cli() -> Option<PathBuf> {
    let name = if cfg!(windows) { "flek.exe" } else { "flek" };
    let path = std::env::current_exe().ok()?.parent()?.join(name);
    // A development build has both binaries in target/, which is not an install.
    (path.is_file() && !cfg!(debug_assertions)).then_some(path)
}

/// Disk images mount under /Volumes; Gatekeeper runs a quarantined app that was
/// not moved by the user from a random "AppTranslocation" folder.
fn is_temporary(path: &Path) -> bool {
    path.starts_with("/Volumes")
        || path
            .components()
            .any(|c| c.as_os_str() == "AppTranslocation")
}

fn config_path() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("Claude")
            .join("claude_desktop_config.json"),
    )
}

/// A missing or empty file is an empty config; anything unreadable is an error,
/// so that a file Flek does not understand is never replaced.
fn read(path: &Path) -> Result<Map<String, Value>, &'static str> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(_) => return Err("claude_config_unreadable"),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str(&text).map_err(|_| "claude_config_unreadable")
}

fn is_connected(config: &Path, cli: &Path) -> bool {
    read(config).is_ok_and(|root| {
        let entry = &root.get("mcpServers").unwrap_or(&Value::Null)[SERVER];
        entry["command"].as_str().map(Path::new) == Some(cli) && has_mcp_arg(entry)
    })
}

fn has_mcp_arg(entry: &Value) -> bool {
    entry["args"]
        .as_array()
        .is_some_and(|args| args.iter().any(|a| a == "mcp"))
}

fn write_entry(config: &Path, cli: &Path, ukrainian: bool) -> Result<(), &'static str> {
    // Follow a symlinked config (dotfiles) instead of replacing the link.
    let config = &std::fs::canonicalize(config).unwrap_or_else(|_| config.to_path_buf());
    let parent = config
        .parent()
        .filter(|p| p.is_dir())
        .ok_or("claude_not_installed")?;
    let mut root = read(config)?;
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("claude_config_unreadable")?;
    let command = cli.to_str().ok_or("claude_config_write")?;
    match servers.get_mut(SERVER) {
        // Keep the user's own options, such as `--team`; only repoint it.
        Some(entry) if entry.is_object() && has_mcp_arg(entry) => entry["command"] = json!(command),
        _ => {
            let mut entry = json!({ "command": command, "args": ["mcp"] });
            if ukrainian {
                // The send confirmation dialog follows LANG.
                entry["env"] = json!({ "LANG": "uk_UA.UTF-8" });
            }
            servers.insert(SERVER.into(), entry);
        }
    }
    save(config, parent, &root).map_err(|_| "claude_config_write")
}

/// Back up, then replace atomically with the original permissions.
fn save(config: &Path, parent: &Path, root: &Map<String, Value>) -> std::io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(&serde_json::to_vec_pretty(root)?)?;
    temp.write_all(b"\n")?;
    if config.exists() {
        std::fs::copy(config, config.with_extension("json.flek-backup"))?;
        temp.as_file()
            .set_permissions(std::fs::metadata(config)?.permissions())?;
    }
    temp.as_file().sync_all()?;
    temp.persist(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLI: &str = "/Applications/Flek.app/Contents/MacOS/flek";

    fn json_at(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn creates_the_config_and_reports_connected() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("claude_desktop_config.json");
        assert!(!is_connected(&config, Path::new(CLI)));
        write_entry(&config, Path::new(CLI), true).unwrap();
        assert!(is_connected(&config, Path::new(CLI)));
        assert_eq!(
            json_at(&config),
            json!({"mcpServers": {"flek": {
                "command": CLI, "args": ["mcp"], "env": {"LANG": "uk_UA.UTF-8"}
            }}})
        );
    }

    #[test]
    fn keeps_other_settings_and_backs_up() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("claude_desktop_config.json");
        let before = r#"{"theme":"dark","mcpServers":{"other":{"command":"x","env":{"KEY":"v"}}}}"#;
        std::fs::write(&config, before).unwrap();
        write_entry(&config, Path::new(CLI), false).unwrap();
        let after = json_at(&config);
        assert_eq!(after["theme"], "dark");
        assert_eq!(
            after["mcpServers"]["other"],
            json!({"command": "x", "env": {"KEY": "v"}})
        );
        assert_eq!(
            after["mcpServers"]["flek"],
            json!({"command": CLI, "args": ["mcp"]})
        );
        let backup = dir.path().join("claude_desktop_config.json.flek-backup");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), before);
    }

    #[test]
    fn repoints_an_existing_entry_but_keeps_its_options() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("claude_desktop_config.json");
        std::fs::write(
            &config,
            r#"{"mcpServers":{"flek":{"command":"/old/flek","args":["mcp","--team","T0FAKE"]}}}"#,
        )
        .unwrap();
        assert!(!is_connected(&config, Path::new(CLI)));
        write_entry(&config, Path::new(CLI), true).unwrap();
        assert_eq!(
            json_at(&config)["mcpServers"]["flek"],
            json!({"command": CLI, "args": ["mcp", "--team", "T0FAKE"]})
        );
    }

    #[test]
    fn never_replaces_a_config_it_cannot_understand() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("claude_desktop_config.json");
        for bad in ["{ not json", "[]", r#"{"mcpServers":[]}"#] {
            std::fs::write(&config, bad).unwrap();
            assert_eq!(
                write_entry(&config, Path::new(CLI), false),
                Err("claude_config_unreadable")
            );
            assert_eq!(std::fs::read_to_string(&config).unwrap(), bad);
        }
    }

    #[test]
    fn needs_claude_desktop_and_a_permanent_path() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("missing/claude_desktop_config.json");
        assert_eq!(
            write_entry(&config, Path::new(CLI), false),
            Err("claude_not_installed")
        );
        assert!(!is_temporary(Path::new(CLI)));
        assert!(is_temporary(Path::new(
            "/Volumes/Flek/Flek.app/Contents/MacOS/flek"
        )));
        assert!(is_temporary(Path::new(
            "/private/var/folders/x/T/AppTranslocation/1/d/Flek.app/Contents/MacOS/flek"
        )));
    }

    #[cfg(unix)]
    #[test]
    fn keeps_private_permissions_and_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        let link = dir.path().join("claude_desktop_config.json");
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&real, &link).unwrap();
        write_entry(&link, Path::new(CLI), false).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(
            std::fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert!(is_connected(&link, Path::new(CLI)));
    }
}
