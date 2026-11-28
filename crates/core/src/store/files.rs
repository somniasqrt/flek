//! File metadata and the local cache path.

use rusqlite::{params, Connection, Transaction};
use serde_json::Value;

use crate::Result;

/// File metadata as stored.
#[derive(Debug, Clone, Default)]
pub struct FileRow {
    pub id: String,
    pub name: Option<String>,
    pub title: Option<String>,
    pub mimetype: Option<String>,
    pub filetype: Option<String>,
    pub size: Option<i64>,
    pub url_private: Option<String>,
    pub url_private_download: Option<String>,
    pub permalink: Option<String>,
    pub is_external: bool,
    pub hidden_by_limit: bool,
    /// Slack sent a tombstone: the file was deleted there.
    pub deleted: bool,
    pub raw_json: String,
}

impl FileRow {
    /// From a Slack file object. `None` when it has no id.
    pub fn from_slack(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            id: s("id")?,
            name: s("name"),
            title: s("title"),
            mimetype: s("mimetype"),
            filetype: s("filetype"),
            size: v.get("size").and_then(Value::as_i64),
            url_private: s("url_private"),
            url_private_download: s("url_private_download"),
            permalink: s("permalink"),
            is_external: v
                .get("is_external")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            hidden_by_limit: s("mode").as_deref() == Some("hidden_by_limit"),
            deleted: s("mode").as_deref() == Some("tombstone"),
            raw_json: v.to_string(),
        })
    }
}

/// Upserts a file; hidden versions cannot replace full ones, and tombstones
/// never overwrite stored metadata: they only mark the file deleted, for good.
/// Cache paths are never touched here.
pub(crate) fn upsert_file(tx: &Transaction<'_>, f: &FileRow) -> Result<()> {
    if f.deleted {
        tx.prepare_cached(
            "
                INSERT INTO files(id, deleted, raw_json)
                VALUES (?1, 1, ?2)
                ON CONFLICT (id) DO UPDATE
                SET deleted = 1
            ",
        )?
        .execute(params![f.id, f.raw_json])?;
        return Ok(());
    }
    tx.prepare_cached(
        "
            INSERT INTO files(id, name, title, mimetype, filetype, SIZE, url_private,
                    url_private_download, permalink, is_external, hidden_by_limit, raw_json)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT (id) DO UPDATE
            SET name = excluded.name, title = excluded.title, mimetype = excluded.mimetype,
                filetype = excluded.filetype, SIZE = excluded.size, url_private = excluded.url_private,
                url_private_download = excluded.url_private_download, permalink = excluded.permalink,
                is_external = excluded.is_external, hidden_by_limit = excluded.hidden_by_limit,
                raw_json = excluded.raw_json
            WHERE (excluded.hidden_by_limit = 0
                OR files.hidden_by_limit = 1)
        ",
    )?
    .execute(params![
        f.id,
        f.name,
        f.title,
        f.mimetype,
        f.filetype,
        f.size,
        f.url_private,
        f.url_private_download,
        f.permalink,
        f.is_external,
        f.hidden_by_limit,
        f.raw_json
    ])?;
    Ok(())
}

/// A file that should be in the local cache.
#[derive(Debug, Clone)]
pub struct PendingDownload {
    pub id: String,
    pub name: Option<String>,
    pub mimetype: Option<String>,
    pub size: Option<i64>,
    pub url: String,
    /// Recorded path (the file may have been removed from the cache since).
    pub local_path: Option<String>,
}

const DOWNLOADABLE_WHERE: &str = "
    files.hidden_by_limit = 0
    AND files.deleted = 0
    AND files.is_external = 0
    AND files.auto_download_paused = 0
    AND NOT EXISTS (
        SELECT 1 FROM file_download_failures f
        WHERE f.file_id = files.id AND f.preview = 0
        AND (f.permanent = 1 OR f.retry_after > unixepoch()))
    AND files.url_private_download IS NOT NULL
    AND (?1 IS NULL
        OR COALESCE(files.size, 0) <= ?1)
";

const PREVIEWS_WHERE: &str = "
    files.hidden_by_limit = 0
    AND files.deleted = 0
    AND files.is_external = 0
    AND files.auto_download_paused = 0
    AND COALESCE(json_extract(files.raw_json, '$.thumb_pdf'),
        json_extract(files.raw_json, '$.thumb_video'), json_extract(files.raw_json, '$.thumb_480'),
        json_extract(files.raw_json, '$.thumb_360'), json_extract(files.raw_json, '$.thumb_720'),
        json_extract(files.raw_json, '$.thumb_960'), json_extract(files.raw_json, '$.thumb_1024'),
        json_extract(files.raw_json, '$.thumb_160'), json_extract(files.raw_json, '$.thumb_80'),
        json_extract(files.raw_json, '$.thumb_64')) IS NOT NULL
    AND NOT EXISTS (
        SELECT 1 FROM file_download_failures f
        WHERE f.file_id = files.id AND f.preview = 1
        AND (f.permanent = 1 OR f.retry_after > unixepoch()))
";

fn pending_download_row(r: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<PendingDownload> {
    Ok(PendingDownload {
        id: r.get(offset)?,
        name: r.get(offset + 1)?,
        mimetype: r.get(offset + 2)?,
        size: r.get(offset + 3)?,
        url: r.get(offset + 4)?,
        local_path: r.get(offset + 5)?,
    })
}

fn preview_download_row(
    r: &rusqlite::Row<'_>,
    offset: usize,
) -> rusqlite::Result<Option<PendingDownload>> {
    let name: Option<String> = r.get(offset + 1)?;
    let mime: Option<String> = r.get(offset + 2)?;
    let path: Option<String> = r.get(offset + 3)?;
    let raw: String = r.get(offset + 4)?;
    let raw: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let svg = matches!(
        crate::files::viewer_kind(
            std::path::Path::new(path.as_deref().or(name.as_deref()).unwrap_or_default()),
            mime.as_deref(),
        ),
        Some(crate::files::ViewerKind::Svg)
    );
    let fields: &[&str] = if svg {
        &[
            "thumb_480",
            "thumb_360",
            "thumb_720",
            "thumb_960",
            "thumb_1024",
            "thumb_160",
            "thumb_80",
            "thumb_64",
        ]
    } else {
        &["thumb_pdf", "thumb_video"]
    };
    let url = fields.iter().find_map(|key| {
        raw.get(key)
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
    });
    let id = r.get(offset)?;
    let local_path = r.get(offset + 5)?;
    Ok(url.map(|url| PendingDownload {
        id,
        name: Some(crate::files::PREVIEW_NAME.to_owned()),
        mimetype: Some("image/png".to_owned()),
        size: None,
        url: url.to_owned(),
        local_path,
    }))
}

/// Downloadable files: hosted by Slack, not hidden, within `max_size`.
pub fn downloadable(conn: &Connection, max_size: Option<i64>) -> Result<Vec<PendingDownload>> {
    let sql = format!(
        "
            SELECT files.id, files.name, files.mimetype, files.size,
                   files.url_private_download, files.local_path
            FROM files
            WHERE {DOWNLOADABLE_WHERE}
            ORDER BY files.id
        "
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([max_size], |r| pending_download_row(r, 0))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// Downloadable files attached to the given `(conversation_id, ts)` message keys.
/// Driven by `message_files`'s `(conversation_id, ts, file_id)` primary key.
pub fn downloadable_for_messages(
    conn: &Connection,
    keys: &[(String, String)],
    max_size: Option<i64>,
) -> Result<Vec<(String, String, PendingDownload)>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let keys = serde_json::to_string(keys)?;
    let sql = format!(
        "
            SELECT mf.conversation_id, mf.ts,
                   files.id, files.name, files.mimetype, files.size,
                   files.url_private_download, files.local_path
            FROM json_each(?2) k
            CROSS JOIN message_files mf
                ON mf.conversation_id = json_extract(k.value, '$[0]')
                AND mf.ts = json_extract(k.value, '$[1]')
            CROSS JOIN files
                ON files.id = mf.file_id
            WHERE {DOWNLOADABLE_WHERE}
            ORDER BY files.id, mf.conversation_id, mf.ts
        "
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params![max_size, keys], |r| {
            Ok((r.get(0)?, r.get(1)?, pending_download_row(r, 2)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn set_local_path(conn: &Connection, id: &str, path: &str) -> Result<()> {
    conn.execute(
        "
            UPDATE files
            SET local_path = ?2
            WHERE id = ?1
        ",
        params![id, path],
    )?;
    clear_failure(conn, id, false)?;
    conn.execute(
        "UPDATE files SET auto_download_paused = 0 WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

/// Previews Slack rendered for files (PDF first pages, video frames and SVG
/// raster thumbnails). Read stored raw_json so old files need no resync.
pub fn previews_to_fetch(conn: &Connection) -> Result<Vec<PendingDownload>> {
    let sql = format!(
        "
            SELECT files.id, files.name, files.mimetype, files.local_path,
                   files.raw_json, files.preview_path
            FROM files
            WHERE {PREVIEWS_WHERE}
            ORDER BY files.id
        "
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| preview_download_row(r, 0))?;
    Ok(rows
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// Previews for files attached to the given `(conversation_id, ts)` message keys.
/// Driven by `message_files`'s `(conversation_id, ts, file_id)` primary key.
pub fn previews_to_fetch_for_messages(
    conn: &Connection,
    keys: &[(String, String)],
) -> Result<Vec<(String, String, PendingDownload)>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let keys = serde_json::to_string(keys)?;
    let sql = format!(
        "
            SELECT mf.conversation_id, mf.ts,
                   files.id, files.name, files.mimetype, files.local_path,
                   files.raw_json, files.preview_path
            FROM json_each(?1) k
            CROSS JOIN message_files mf
                ON mf.conversation_id = json_extract(k.value, '$[0]')
                AND mf.ts = json_extract(k.value, '$[1]')
            CROSS JOIN files
                ON files.id = mf.file_id
            WHERE {PREVIEWS_WHERE}
            ORDER BY files.id, mf.conversation_id, mf.ts
        "
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([&keys], |r| {
        let conv: String = r.get(0)?;
        let ts: String = r.get(1)?;
        Ok(preview_download_row(r, 2)?.map(|p| (conv, ts, p)))
    })?;
    Ok(rows
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect())
}

pub fn set_preview_path(conn: &Connection, id: &str, path: &str) -> Result<()> {
    conn.execute(
        "
            UPDATE files
            SET preview_path = ?2
            WHERE id = ?1
        ",
        params![id, path],
    )?;
    clear_failure(conn, id, true)?;
    Ok(())
}

/// First transient failure waits one minute, doubling up to one day.
pub fn record_failure(conn: &Connection, id: &str, preview: bool, permanent: bool) -> Result<()> {
    conn.execute(
        "
            INSERT INTO file_download_failures(file_id, preview, failure_count,
                last_failure_at, permanent, retry_after)
            VALUES (?1, ?2, 1, unixepoch(), ?3, unixepoch() + 60)
            ON CONFLICT (file_id, preview) DO UPDATE
            SET failure_count = MIN(failure_count + 1, 31), last_failure_at = unixepoch(),
                permanent = ?3,
                retry_after = unixepoch() + MIN(86400, 60 * (1 << MIN(failure_count, 11)))
        ",
        params![id, preview, permanent],
    )?;
    Ok(())
}

fn clear_failure(conn: &Connection, id: &str, preview: bool) -> Result<()> {
    conn.execute(
        "DELETE FROM file_download_failures WHERE file_id = ?1 AND preview = ?2",
        params![id, preview],
    )?;
    Ok(())
}

/// Snapshot only the small failure table so cache hits can clear stale retries
/// without making unchanged cached files take the writer on every pass.
pub(crate) fn retrying(conn: &Connection) -> Result<std::collections::HashSet<(String, bool)>> {
    let mut stmt = conn.prepare("SELECT file_id, preview FROM file_download_failures")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// RTM `file_deleted`: marks the file and returns the conversations that show it.
pub fn mark_deleted(conn: &Connection, id: &str) -> Result<Vec<String>> {
    let changed = conn.execute(
        "
            UPDATE files
            SET deleted = 1
            WHERE id = ?1
            AND deleted = 0
        ",
        [id],
    )?;
    if changed == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "
            SELECT DISTINCT conversation_id
            FROM message_files
            WHERE file_id = ?1
            ORDER BY conversation_id
        ",
    )?;
    let rows = stmt
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn scoped_queries_use_message_files_pk_and_respect_filters() {
        let store = Store::open_in_memory().unwrap();
        store
            .with_conn(|c| {
                c.execute_batch(
                    "INSERT INTO teams (id, name) VALUES ('T1', 'Team');
                     INSERT INTO conversations (id, team_id, kind, name)
                       VALUES ('C1', 'T1', 'public_channel', 'general');
                     INSERT INTO messages (conversation_id, ts, text, raw_json) VALUES
                       ('C1', '1.000000', 'a', '{}'),
                       ('C1', '2.000000', 'b', '{}');
                     INSERT INTO files (id, name, mimetype, size, url_private_download, raw_json) VALUES
                       ('FOK', 'a.pdf', 'application/pdf', 100, 'https://files.slack.com/ok', '{\"thumb_pdf\":\"https://files.slack.com/t\"}'),
                       ('FBIG', 'b.png', 'image/png', 5000, 'https://files.slack.com/big', '{}'),
                       ('FHID', 'c.png', 'image/png', 10, 'https://files.slack.com/hid', '{}'),
                       ('FPAU', 'd.png', 'image/png', 10, 'https://files.slack.com/pau', '{}'),
                       ('FBCK', 'e.png', 'image/png', 10, 'https://files.slack.com/bck', '{}'),
                       ('FOTH', 'f.png', 'image/png', 10, 'https://files.slack.com/oth', '{}');
                     UPDATE files SET hidden_by_limit = 1 WHERE id = 'FHID';
                     UPDATE files SET auto_download_paused = 1 WHERE id = 'FPAU';
                     INSERT INTO message_files (conversation_id, ts, file_id) VALUES
                       ('C1', '1.000000', 'FOK'),
                       ('C1', '1.000000', 'FBIG'),
                       ('C1', '1.000000', 'FHID'),
                       ('C1', '1.000000', 'FPAU'),
                       ('C1', '1.000000', 'FBCK'),
                       ('C1', '2.000000', 'FOTH');",
                )?;
                record_failure(c, "FBCK", false, false)?;

                let keys = vec![("C1".to_owned(), "1.000000".to_owned())];
                let files = downloadable_for_messages(c, &keys, Some(1000))?;
                assert_eq!(files.len(), 1);
                assert_eq!((&files[0].0[..], &files[0].1[..], &files[0].2.id[..]), ("C1", "1.000000", "FOK"));

                let previews = previews_to_fetch_for_messages(c, &keys)?;
                assert_eq!(previews.len(), 1);
                assert_eq!(previews[0].2.id, "FOK");

                assert!(downloadable_for_messages(c, &[], Some(1000))?.is_empty());
                assert!(previews_to_fetch_for_messages(c, &[])?.is_empty());

                let keys_json = serde_json::to_string(&keys)?;
                for (sql, bind_max) in [
                    (
                        format!(
                            "EXPLAIN QUERY PLAN
                             SELECT mf.conversation_id, mf.ts, files.id
                             FROM json_each(?2) k
                             CROSS JOIN message_files mf
                                 ON mf.conversation_id = json_extract(k.value, '$[0]')
                                 AND mf.ts = json_extract(k.value, '$[1]')
                             CROSS JOIN files ON files.id = mf.file_id
                             WHERE {DOWNLOADABLE_WHERE}"
                        ),
                        true,
                    ),
                    (
                        format!(
                            "EXPLAIN QUERY PLAN
                             SELECT mf.conversation_id, mf.ts, files.id
                             FROM json_each(?1) k
                             CROSS JOIN message_files mf
                                 ON mf.conversation_id = json_extract(k.value, '$[0]')
                                 AND mf.ts = json_extract(k.value, '$[1]')
                             CROSS JOIN files ON files.id = mf.file_id
                             WHERE {PREVIEWS_WHERE}"
                        ),
                        false,
                    ),
                ] {
                    let mut stmt = c.prepare(&sql)?;
                    let plan: Vec<String> = if bind_max {
                        stmt.query_map(params![Some(1000i64), &keys_json], |r| r.get(3))?
                            .collect::<std::result::Result<_, _>>()?
                    } else {
                        stmt.query_map([&keys_json], |r| r.get(3))?
                            .collect::<std::result::Result<_, _>>()?
                    };
                    assert!(
                        plan.iter().any(|p| p.contains("SEARCH mf USING PRIMARY KEY")),
                        "expected message_files PK seek, got: {plan:?}"
                    );
                    assert!(
                        !plan.iter().any(|p| p.contains("SCAN files")),
                        "unexpected files table scan: {plan:?}"
                    );
                }
                Ok(())
            })
            .unwrap();
    }
}
