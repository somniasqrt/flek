use crate::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

pub const ARCHIVE_MARGIN_SECS: u64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveState {
    Live,
    Archived,
}

pub fn parse_ts(ts: &str) -> Option<(u64, u32)> {
    let (secs, micros) = ts.split_once('.')?;
    if secs.is_empty()
        || micros.len() != 6
        || !secs.bytes().all(|b| b.is_ascii_digit())
        || !micros.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((secs.parse().ok()?, micros.parse().ok()?))
}

pub fn classify_ts(floor: Option<&str>, ts: &str) -> ArchiveState {
    let Some((floor_secs, floor_micros)) = floor.and_then(parse_ts) else {
        return ArchiveState::Live;
    };
    let Some(cutoff_secs) = floor_secs.checked_sub(ARCHIVE_MARGIN_SECS) else {
        return ArchiveState::Live;
    };
    let Some(message_ts) = parse_ts(ts) else {
        return ArchiveState::Live;
    };
    if message_ts < (cutoff_secs, floor_micros) {
        ArchiveState::Archived
    } else {
        ArchiveState::Live
    }
}

pub fn team_history_floor(conn: &Connection, team: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "
                SELECT history_floor_ts
                FROM teams
                WHERE id = ?1
            ",
            [team],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

fn conversation_team(conn: &Connection, conversation_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "
                SELECT team_id
                FROM conversations
                WHERE id = ?1
            ",
            [conversation_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?)
}

pub fn archive_state(
    conn: &Connection,
    team: &str,
    conversation_id: &str,
    ts: &str,
) -> Result<ArchiveState> {
    let floor = if !team.is_empty() {
        team_history_floor(conn, team)?
    } else if let Some(found_team) = conversation_team(conn, conversation_id)? {
        team_history_floor(conn, &found_team)?
    } else {
        None
    };
    Ok(classify_ts(floor.as_deref(), ts))
}

pub fn require_live(conn: &Connection, team: &str, conversation_id: &str, ts: &str) -> Result<()> {
    if archive_state(conn, team, conversation_id, ts)? == ArchiveState::Archived {
        return Err(Error::ArchivedMessage);
    }
    Ok(())
}

pub fn is_archived_for_conversation(
    conn: &Connection,
    conversation_id: &str,
    ts: &str,
) -> Result<bool> {
    match conversation_team(conn, conversation_id)? {
        Some(team) => {
            Ok(archive_state(conn, &team, conversation_id, ts)? == ArchiveState::Archived)
        }
        None => Ok(false),
    }
}

pub fn require_live_for_conversation(
    conn: &Connection,
    conversation_id: &str,
    ts: &str,
) -> Result<()> {
    if let Some(team) = conversation_team(conn, conversation_id)? {
        require_live(conn, &team, conversation_id, ts)?;
    }
    Ok(())
}

pub fn require_live_thread(
    conn: &Connection,
    team: &str,
    conversation_id: &str,
    thread_ts: &str,
) -> Result<()> {
    require_live(conn, team, conversation_id, thread_ts)?;
    let root: Option<String> = conn
        .query_row(
            "
                SELECT thread_ts
                FROM messages
                WHERE conversation_id = ?1
                AND ts = ?2
            ",
            params![conversation_id, thread_ts],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    if let Some(root) = root.filter(|r| r != thread_ts) {
        require_live(conn, team, conversation_id, &root)?;
    }
    Ok(())
}

pub fn require_live_thread_for_conversation(
    conn: &Connection,
    conversation_id: &str,
    thread_ts: &str,
) -> Result<()> {
    if let Some(team) = conversation_team(conn, conversation_id)? {
        require_live_thread(conn, &team, conversation_id, thread_ts)?;
    }
    Ok(())
}

pub(crate) fn record_live_floor_candidate(
    conn: &Connection,
    conversation_id: &str,
    candidate: Option<&str>,
) -> Result<()> {
    conn.execute(
        "
            UPDATE sync_state
            SET live_floor_ts = ?2
            WHERE conversation_id = ?1
            AND complete = 1
        ",
        params![conversation_id, candidate],
    )?;
    let Some(team_id) = conversation_team(conn, conversation_id)? else {
        return Ok(());
    };
    let mut stmt = conn.prepare(
        "
            SELECT s.live_floor_ts
            FROM sync_state s
            JOIN conversations c ON c.id = s.conversation_id
            WHERE c.team_id = ?1
            AND s.complete = 1
            AND s.live_floor_ts IS NOT NULL
        ",
    )?;
    let mut min_candidate: Option<((u64, u32), String)> = None;
    let rows = stmt.query_map([&team_id], |r| r.get::<_, String>(0))?;
    for row in rows {
        let ts = row?;
        if let Some(parsed) = parse_ts(&ts) {
            if min_candidate
                .as_ref()
                .is_none_or(|(best, _)| parsed < *best)
            {
                min_candidate = Some((parsed, ts));
            }
        }
    }
    conn.execute(
        "
            UPDATE teams
            SET history_floor_ts = ?2
            WHERE id = ?1
        ",
        params![team_id, min_candidate.map(|(_, ts)| ts)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        directory,
        messages::{self, SyncState},
        migrations, Store,
    };

    fn setup() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .with_conn(|c| {
                directory::upsert_team(
                    c,
                    "T0FAKE",
                    "Fake Team",
                    "https://fake.slack.com/",
                    "U0FAKE1",
                )?;
                c.execute_batch(
                    "INSERT INTO conversations (id, team_id, kind, name, label) VALUES
                        ('C0FAKE', 'T0FAKE', 'public_channel', 'general', 'general'),
                        ('C0FAKE2', 'T0FAKE', 'public_channel', 'random', 'random');",
                )?;
                Ok(())
            })
            .unwrap();
        store
    }

    #[test]
    fn floor_candidate_uses_max_of_live_complete_conversations_and_excludes_imports() {
        let store = setup();
        store
            .with_conn(|c| {
                messages::set_sync_state(
                    c,
                    "C0FAKE",
                    &SyncState {
                        oldest_ts: Some("1700900000.000000".into()),
                        newest_ts: Some("1700950000.000000".into()),
                        complete: true,
                    },
                )?;
                assert_eq!(team_history_floor(c, "T0FAKE")?, None);

                messages::set_sync_state(
                    c,
                    "C0FAKE2",
                    &SyncState {
                        oldest_ts: Some("1514764800.000000".into()),
                        newest_ts: Some("1700000000.000000".into()),
                        complete: true,
                    },
                )?;
                record_live_floor_candidate(c, "C0FAKE2", Some("1514764800.000000"))?;
                assert_eq!(
                    team_history_floor(c, "T0FAKE")?.as_deref(),
                    Some("1514764800.000000")
                );
                assert_eq!(
                    archive_state(c, "T0FAKE", "C0FAKE2", "1700000000.000000")?,
                    ArchiveState::Live
                );

                record_live_floor_candidate(c, "C0FAKE2", Some("1700100000.000000"))?;
                assert_eq!(
                    team_history_floor(c, "T0FAKE")?.as_deref(),
                    Some("1700100000.000000")
                );

                record_live_floor_candidate(c, "C0FAKE2", None)?;
                assert_eq!(team_history_floor(c, "T0FAKE")?, None);

                record_live_floor_candidate(c, "C0FAKE2", Some("1600000000.000000"))?;
                assert_eq!(
                    team_history_floor(c, "T0FAKE")?.as_deref(),
                    Some("1600000000.000000")
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn migration_28_adds_nullable_floor_columns_from_v27() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v27.db");
        let mut conn = Connection::open(&path).unwrap();
        migrations::migrate_to(&mut conn, 27).unwrap();
        conn.execute_batch(
            "INSERT INTO teams (id, name) VALUES ('T0FAKE', 'Fake Team');
             INSERT INTO conversations (id, team_id, kind) VALUES ('C0FAKE', 'T0FAKE', 'public_channel');
             INSERT INTO sync_state (conversation_id, oldest_ts, newest_ts, complete, updated_at)
             VALUES ('C0FAKE', '1700000000.000000', '1700000100.000000', 1, 1700000200);",
        )
        .unwrap();
        drop(conn);

        let store = Store::open(&path).unwrap();
        store
            .with_read(|c| {
                assert_eq!(team_history_floor(c, "T0FAKE")?, None);
                assert_eq!(
                    archive_state(c, "T0FAKE", "C0FAKE", "1600000000.000000")?,
                    ArchiveState::Live
                );
                let live_floor: Option<String> = c.query_row(
                    "SELECT live_floor_ts FROM sync_state WHERE conversation_id = 'C0FAKE'",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(live_floor, None);
                Ok(())
            })
            .unwrap();
    }
}
