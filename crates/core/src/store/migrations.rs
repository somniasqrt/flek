//! Numbered SQL migrations, applied in order at startup.

use rusqlite::{params, Connection};

use crate::Result;

/// `(version, sql)`; versions must be increasing. Never edit an applied one,
/// add a new file instead.
const MIGRATIONS: &[(u32, &str)] = &[
    // Append-only schema versions.
    (1, include_str!("migrations/0001_init.sql")),
    (2, include_str!("migrations/0002_conversation_label.sql")),
    (3, include_str!("migrations/0003_threads.sql")),
    (4, include_str!("migrations/0004_author_name.sql")),
    (5, include_str!("migrations/0005_search.sql")),
    (6, include_str!("migrations/0006_unread.sql")),
    (7, include_str!("migrations/0007_counters.sql")),
    (8, include_str!("migrations/0008_previews.sql")),
    (9, include_str!("migrations/0009_link_images.sql")),
    (10, include_str!("migrations/0010_files_from_history.sql")),
    (11, include_str!("migrations/0011_custom_emoji.sql")),
    (12, include_str!("migrations/0012_sync_skip.sql")),
    (13, include_str!("migrations/0013_channel_details.sql")),
    (14, include_str!("migrations/0014_presence.sql")),
    (15, include_str!("migrations/0015_rail.sql")),
    (
        16,
        include_str!("migrations/0016_conversation_preferences.sql"),
    ),
    (17, include_str!("migrations/0017_channel_browser.sql")),
    (18, include_str!("migrations/0018_activity_reads.sql")),
    (19, include_str!("migrations/0019_thread_retry.sql")),
    (20, include_str!("migrations/0020_download_retries.sql")),
    (
        21,
        include_str!("migrations/0021_notification_explicit.sql"),
    ),
    (22, include_str!("migrations/0022_events.sql")),
    (23, include_str!("migrations/0023_search_materials.sql")),
    (24, include_str!("migrations/0024_message_actions.sql")),
    (25, include_str!("migrations/0025_message_search_cover.sql")),
    (26, include_str!("migrations/0026_deleted_files.sql")),
    (27, include_str!("migrations/0027_mention_counts.sql")),
    (28, include_str!("migrations/0028_history_floor.sql")),
];

/// Latest schema version this build knows.
pub fn latest_version() -> u32 {
    MIGRATIONS.last().map_or(0, |(v, _)| *v)
}

/// Current schema version of the database (0 for a fresh one).
pub fn current_version(conn: &Connection) -> Result<u32> {
    let exists: bool = conn.query_row(
        "
            SELECT EXISTS (
                SELECT 1
                FROM sqlite_master
                WHERE TYPE = 'table'
                AND name = 'schema_version')
        ",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(0);
    }
    Ok(conn.query_row(
        "
            SELECT COALESCE(MAX(VERSION), 0)
            FROM schema_version
        ",
        [],
        |r| r.get(0),
    )?)
}

/// Applies pending migrations under one immediate transaction.
/// Up-to-date databases take no write lock. When pending, version inspection
/// is repeated under the write lock with schema changes, so concurrent
/// starters cannot both apply the same migration.
/// Returns the versions that were applied.
pub fn migrate(conn: &mut Connection) -> Result<Vec<u32>> {
    migrate_to(conn, latest_version())
}

/// Applies pending migrations up to `target` (tests use it to build old schemas).
pub fn migrate_to(conn: &mut Connection, target: u32) -> Result<Vec<u32>> {
    let current = current_version(conn)?;
    if current > latest_version() {
        return Err(crate::Error::Store(format!(
            "database schema v{current} is newer than this build (v{})",
            latest_version()
        )));
    }
    if current >= target.min(latest_version()) {
        return Ok(Vec::new());
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let current = current_version(&tx)?;
    if current > latest_version() {
        return Err(crate::Error::Store(format!(
            "database schema v{current} is newer than this build (v{})",
            latest_version()
        )));
    }

    tx.execute_batch(
        "
            CREATE TABLE IF NOT EXISTS schema_version(VERSION INTEGER PRIMARY KEY, applied_at
                    INTEGER NOT NULL)
        ",
    )?;
    let mut applied = Vec::new();
    for &(version, sql) in MIGRATIONS
        .iter()
        .filter(|(v, _)| *v > current && *v <= target)
    {
        tx.execute_batch(sql)?;
        if version == 23 {
            super::materials::backfill(&tx)?;
        }
        tx.execute(
            "
                INSERT INTO schema_version(VERSION, applied_at)
                VALUES (?1, unixepoch())
            ",
            params![version],
        )?;
        tracing::info!(version, "applied migration");
        applied.push(version);
    }
    tx.commit()?;
    Ok(applied)
}
