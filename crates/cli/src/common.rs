//! Shared offline database selection and terminal formatting.

use crate::Global;
use anyhow::{Context, Result};
use flek_core::store::{self, Store};

pub(super) fn open_db(g: &Global) -> Result<Store> {
    let path = match &g.db {
        Some(p) => p.clone(),
        None => store::default_path()?,
    };
    Store::open(&path).with_context(|| format!("opening database {}", path.display()))
}

pub(super) fn default_team(db: &Store, g: &Global) -> Result<String> {
    Ok(db.with_read(|c| flek_core::reads::default_team(c, g.team.as_deref()))?)
}

/// Slack ts → local ("2026-11-08", "14:03").
pub(super) fn format_ts(ts: &str) -> (String, String) {
    let secs = ts
        .split('.')
        .next()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    match chrono::DateTime::from_timestamp(secs, 0) {
        Some(t) => {
            let t = t.with_timezone(&chrono::Local);
            (
                t.format("%Y-%m-%d").to_string(),
                t.format("%H:%M").to_string(),
            )
        }
        None => (String::new(), ts.to_owned()),
    }
}
