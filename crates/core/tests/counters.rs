//! Stored conversation counters (migration 0007) always equal a real count.

use flek_core::store::directory::{self, set_read_markers};
use flek_core::store::messages::{self, MessageRow};
use flek_core::store::{migrations, Store};
use rusqlite::{params, Connection};

fn setup(c: &Connection) {
    c.execute_batch(
        "INSERT INTO teams (id, name, self_user_id) VALUES ('T1', 'Team', 'U0ME');
         INSERT INTO conversations (id, team_id, kind, name) VALUES
             ('C1', 'T1', 'public_channel', 'general'),
             ('C2', 'T1', 'public_channel', 'random');",
    )
    .unwrap();
}

fn msg_text(ts: &str, user: &str, text: &str) -> MessageRow {
    MessageRow {
        ts: ts.into(),
        user_id: Some(user.into()),
        text: text.into(),
        raw_json: "{}".into(),
        ..Default::default()
    }
}

fn msg(ts: &str, user: &str) -> MessageRow {
    msg_text(ts, user, "x")
}

/// `(messages, unread, latest_ts)` counted from scratch, as before 0007.
fn recount(c: &Connection, id: &str) -> (i64, Option<i64>, Option<String>) {
    c.query_row(
        "SELECT
            (SELECT COUNT(*) FROM messages m WHERE m.conversation_id = cv.id AND m.deleted = 0),
            CASE WHEN last_read IS NULL THEN NULL ELSE (
                SELECT COUNT(*) FROM messages m
                WHERE m.conversation_id = cv.id AND m.deleted = 0 AND m.ts > last_read
                  AND (m.thread_ts IS NULL OR m.thread_ts = m.ts OR m.subtype = 'thread_broadcast')
                  AND m.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = cv.team_id)
            ) END,
            (SELECT MAX(ts) FROM messages m WHERE m.conversation_id = cv.id)
         FROM conversations cv WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

/// Unread mentions counted from scratch, independent of migration 0027 triggers.
fn recount_mentions(c: &Connection, id: &str) -> Option<i64> {
    c.query_row(
        "SELECT CASE WHEN last_read IS NULL THEN NULL ELSE (
            SELECT COUNT(*) FROM messages m
            WHERE m.conversation_id = cv.id AND m.deleted = 0 AND m.ts > last_read
              AND (m.thread_ts IS NULL OR m.thread_ts = m.ts OR m.subtype = 'thread_broadcast')
              AND m.user_id IS NOT (SELECT self_user_id FROM teams WHERE teams.id = cv.team_id)
              AND m.text IS NOT NULL
              AND (
                  COALESCE(instr(m.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = cv.team_id) || '>') > 0, 0)
                  OR COALESCE(instr(m.text, '<@' || (SELECT self_user_id FROM teams WHERE teams.id = cv.team_id) || '|') > 0, 0)
                  OR instr(m.text, '<!here') > 0
                  OR instr(m.text, '<!channel') > 0
                  OR instr(m.text, '<!everyone') > 0
              )
        ) END
        FROM conversations cv WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .unwrap()
}

fn stored(c: &Connection, id: &str) -> (i64, Option<i64>, Option<String>) {
    let rows = directory::list_conversations(c, "T1").unwrap();
    let r = rows.into_iter().find(|r| r.id == id).unwrap();
    (r.messages, r.unread, r.latest_ts)
}

fn stored_mentions(c: &Connection, id: &str) -> Option<i64> {
    let rows = directory::list_conversations(c, "T1").unwrap();
    rows.into_iter().find(|r| r.id == id).unwrap().mentions
}

fn check(c: &Connection, step: &str) {
    for id in ["C1", "C2"] {
        assert_eq!(stored(c, id), recount(c, id), "{id} after {step}");
        assert_eq!(
            stored_mentions(c, id),
            recount_mentions(c, id),
            "{id} mentions after {step}"
        );
    }
}

#[test]
fn counters_follow_every_change() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            setup(c);
            check(c, "setup");

            messages::upsert_messages(
                c,
                "C1",
                &[
                    msg("100.000000", "U0BOB"),
                    msg("200.000000", "U0BOB"),
                    msg("300.000000", "U0ME"),
                ],
            )?;
            check(c, "insert without a read marker");
            assert_eq!(stored(c, "C1").1, None);

            set_read_markers(c, &[("C1".into(), Some("150.000000".into()))])?;
            check(c, "read marker set");
            assert_eq!(stored(c, "C1"), (3, Some(1), Some("300.000000".into())));

            // A thread reply is counted as a message but not as unread;
            // a broadcast is unread.
            let mut reply = msg("400.000000", "U0BOB");
            reply.thread_ts = Some("200.000000".into());
            let mut broadcast = msg("500.000000", "U0BOB");
            broadcast.thread_ts = Some("200.000000".into());
            broadcast.subtype = Some("thread_broadcast".into());
            messages::upsert_messages(c, "C1", &[reply, broadcast])?;
            check(c, "reply and broadcast");
            assert_eq!(stored(c, "C1").1, Some(2));

            // Re-upserting the same rows (edits) changes nothing.
            messages::upsert_messages(c, "C1", &[msg("200.000000", "U0BOB")])?;
            check(c, "edit");

            messages::mark_deleted(c, "C1", &["200.000000".into()])?;
            check(c, "deleted flag");
            assert_eq!(stored(c, "C1"), (4, Some(1), Some("500.000000".into())));

            set_read_markers(c, &[("C1".into(), Some("450.000000".into()))])?;
            check(c, "marker moved");

            c.execute(
                "UPDATE teams SET self_user_id = 'U0BOB' WHERE id = 'T1'",
                [],
            )?;
            check(c, "self user changed");

            c.execute("DELETE FROM reactions", [])?;
            c.execute("DELETE FROM messages WHERE ts = '100.000000'", [])?;
            check(c, "row deleted");

            set_read_markers(c, &[("C1".into(), None)])?;
            check(c, "marker cleared");

            messages::upsert_messages(c, "C2", &[msg("050.000000", "U0BOB")])?;
            check(c, "other conversation");
            Ok(())
        })
        .unwrap();
}

#[test]
fn migration_fills_counters_for_existing_data() {
    let mut c = Connection::open_in_memory().unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    migrations::migrate_to(&mut c, 6).unwrap();
    setup(&c);
    for (ts, user) in [
        ("100.000000", "U0BOB"),
        ("200.000000", "U0BOB"),
        ("300.000000", "U0ME"),
    ] {
        c.execute(
            "INSERT INTO messages (conversation_id, ts, user_id, text) VALUES ('C1', ?1, ?2, 'x')",
            params![ts, user],
        )
        .unwrap();
    }
    c.execute(
        "UPDATE conversations SET last_read = '150.000000' WHERE id = 'C1'",
        [],
    )
    .unwrap();

    migrations::migrate(&mut c).unwrap();
    check(&c, "migration");
    assert_eq!(stored(&c, "C1"), (3, Some(1), Some("300.000000".into())));
}

#[test]
fn mention_counts_follow_every_change() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            setup(c);
            check(c, "setup");

            // Without a read marker, mention_count stays NULL even with mentions.
            messages::upsert_messages(
                c,
                "C1",
                &[
                    msg_text("100.000000", "U0BOB", "hi <@U0ME>"),
                    msg_text("200.000000", "U0BOB", "ping <@U0ME>"),
                    msg_text("210.000000", "U0BOB", "ping <@U0ME|me>"),
                    msg_text("220.000000", "U0BOB", "heads up <!here>"),
                    msg_text("230.000000", "U0BOB", "attention <!channel>"),
                    msg_text("240.000000", "U0BOB", "all <!everyone|everyone>"),
                    msg_text("250.000000", "U0BOB", "for <@UOTHER> only"),
                    msg_text("260.000000", "U0ME", "own <!channel>"),
                ],
            )?;
            check(c, "insert without read marker");
            assert_eq!(stored_mentions(c, "C1"), None);

            // NULL text (hidden_by_limit) must not count or turn mention_count into NULL.
            c.execute(
                "INSERT INTO messages (conversation_id, ts, user_id, text) VALUES ('C1', '265.000000', 'U0BOB', NULL)",
                [],
            )?;
            check(c, "null text before marker");

            set_read_markers(c, &[("C1".into(), Some("150.000000".into()))])?;
            check(c, "read marker set");
            assert_eq!(stored_mentions(c, "C1"), Some(5));

            // NULL text inserted after read marker must keep mention_count intact.
            c.execute(
                "INSERT INTO messages (conversation_id, ts, user_id, text) VALUES ('C1', '266.000000', 'U0BOB', NULL)",
                [],
            )?;
            check(c, "null text after marker");
            assert_eq!(stored_mentions(c, "C1"), Some(5));

            // Thread reply with a mention does not count; thread_broadcast does.
            let mut reply = msg_text("300.000000", "U0BOB", "reply for <@U0ME>");
            reply.thread_ts = Some("200.000000".into());
            let mut broadcast = msg_text("310.000000", "U0BOB", "broadcast for <@U0ME>");
            broadcast.thread_ts = Some("200.000000".into());
            broadcast.subtype = Some("thread_broadcast".into());
            messages::upsert_messages(c, "C1", &[reply, broadcast])?;
            check(c, "reply and broadcast");
            assert_eq!(stored_mentions(c, "C1"), Some(6));

            // Editing text adds and removes a mention.
            messages::upsert_messages(
                c,
                "C1",
                &[msg_text("250.000000", "U0BOB", "now for <@U0ME> and <@UOTHER>")],
            )?;
            check(c, "edit adds mention");
            assert_eq!(stored_mentions(c, "C1"), Some(7));

            messages::upsert_messages(
                c,
                "C1",
                &[msg_text("250.000000", "U0BOB", "for <@UOTHER> only")],
            )?;
            check(c, "edit removes mention");
            assert_eq!(stored_mentions(c, "C1"), Some(6));

            // Soft delete decrements mention_count.
            messages::mark_deleted(c, "C1", &["200.000000".into()])?;
            check(c, "soft delete mention");
            assert_eq!(stored_mentions(c, "C1"), Some(5));

            // Hard DELETE decrements mention_count.
            c.execute("DELETE FROM messages WHERE ts = '210.000000'", [])?;
            check(c, "hard delete mention");
            assert_eq!(stored_mentions(c, "C1"), Some(4));

            // Changing teams.self_user_id recounts mentions for the new user.
            c.execute(
                "UPDATE teams SET self_user_id = 'UOTHER' WHERE id = 'T1'",
                [],
            )?;
            check(c, "self_user_id changed");
            // UOTHER is mentioned in 250 (<@UOTHER>) plus broadcasts 220, 230, 240, 260 (now from another user).
            assert_eq!(stored_mentions(c, "C1"), Some(5));

            // Moving last_read past all mentions drops count to 0.
            set_read_markers(c, &[("C1".into(), Some("999.000000".into()))])?;
            check(c, "marker past all mentions");
            assert_eq!(stored_mentions(c, "C1"), Some(0));

            // Clearing last_read resets mention_count to NULL.
            set_read_markers(c, &[("C1".into(), None)])?;
            check(c, "marker cleared");
            assert_eq!(stored_mentions(c, "C1"), None);
            Ok(())
        })
        .unwrap();
}

#[test]
fn migration_0027_backfills_mention_counts() {
    let mut c = Connection::open_in_memory().unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    migrations::migrate_to(&mut c, 26).unwrap();
    setup(&c);
    for (ts, user, text, thread_ts, subtype) in [
        ("100.000000", "U0BOB", Some("old <@U0ME>"), None, None),
        ("200.000000", "U0BOB", Some("hi <@U0ME>"), None, None),
        ("210.000000", "U0BOB", Some("hi <@U0ME|me>"), None, None),
        ("220.000000", "U0BOB", Some("<!here>"), None, None),
        ("230.000000", "U0BOB", Some("<!channel>"), None, None),
        (
            "240.000000",
            "U0BOB",
            Some("<!everyone|everyone>"),
            None,
            None,
        ),
        ("250.000000", "U0BOB", Some("<@UOTHER>"), None, None),
        ("260.000000", "U0ME", Some("<!channel>"), None, None),
        ("270.000000", "U0BOB", None, None, None),
        (
            "280.000000",
            "U0BOB",
            Some("<@U0ME> in reply"),
            Some("200.000000"),
            None,
        ),
        (
            "290.000000",
            "U0BOB",
            Some("<@U0ME> broadcast"),
            Some("200.000000"),
            Some("thread_broadcast"),
        ),
    ] {
        c.execute(
            "INSERT INTO messages (conversation_id, ts, user_id, text, thread_ts, subtype) VALUES ('C1', ?1, ?2, ?3, ?4, ?5)",
            params![ts, user, text, thread_ts, subtype],
        )
        .unwrap();
    }
    c.execute(
        "UPDATE conversations SET last_read = '150.000000' WHERE id = 'C1'",
        [],
    )
    .unwrap();

    migrations::migrate(&mut c).unwrap();
    check(&c, "migration 0027");
    assert_eq!(stored_mentions(&c, "C1"), Some(6));
    assert_eq!(stored_mentions(&c, "C2"), None);
}

#[test]
fn muted_conversation_keeps_mentions_while_zeroing_unread() {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            setup(c);
            set_read_markers(c, &[("C1".into(), Some("100.000000".into()))])?;
            messages::upsert_messages(
                c,
                "C1",
                &[
                    msg_text("200.000000", "U0BOB", "plain unread"),
                    msg_text("210.000000", "U0BOB", "hey <@U0ME>"),
                ],
            )?;
            c.execute(
                "UPDATE conversations SET notification = 'muted' WHERE id = 'C1'",
                [],
            )?;
            let rows = directory::list_conversations(c, "T1")?;
            let c1 = rows.into_iter().find(|r| r.id == "C1").unwrap();
            assert_eq!(c1.unread, Some(0));
            assert_eq!(c1.mentions, Some(1));
            assert_eq!(c1.mentions, recount_mentions(c, "C1"));
            Ok(())
        })
        .unwrap();
}
