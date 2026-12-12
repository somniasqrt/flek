mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use flek_core::{
    agent::{ActionLog, AgentConfig},
    api::{chat::UpdateMessage, AuthTest, Client},
    archive::{archive_state, team_history_floor, ArchiveState, ARCHIVE_MARGIN_SECS},
    error::ErrorKind,
    search,
    store::{
        directory,
        messages::{self, MessageRow, SyncState},
        Store,
    },
    sync::{
        backfill::{backfill_conversation, RateLimiter},
        import::import_path,
        live, message_actions, reactions,
        send::{self, Outgoing},
        upload::{Destination, Upload},
        SyncOptions,
    },
    views,
    writes::{MessageAction, MessageInput, PreparedUpload, PreparedWrite, WriteSession},
    Error, Secret,
};
use serde_json::{json, Value};
use tokio::sync::watch;
use wiremock::{
    matchers::{any, method, path},
    Mock, MockServer, ResponseTemplate,
};

const FLOOR: &str = "1700100000.500000";
const ARCHIVED_TS: &str = "1700013600.499999";
const AT_MARGIN_TS: &str = "1700013600.500000";
const BETWEEN_TS: &str = "1700050000.000000";
const LIVE_TS: &str = "1700150000.000000";
const ARCHIVED_REPLY_TS: &str = "1700160000.000000";
const FIXED_ERROR: &str =
    "message is in the archive; Slack no longer returns it, so it cannot be changed";

fn row(ts: &str, user: &str, text: &str, thread_ts: Option<&str>) -> MessageRow {
    MessageRow {
        ts: ts.into(),
        thread_ts: thread_ts.map(str::to_owned),
        user_id: Some(user.into()),
        text: text.into(),
        raw_json: json!({"ts": ts, "user": user, "text": text}).to_string(),
        ..Default::default()
    }
}

fn fixture() -> Store {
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
                "INSERT INTO users (id, team_id, name, real_name, display_name, deleted) VALUES
                    ('U0FAKE1', 'T0FAKE', 'alice', 'Alice Fake', 'Alice', 0),
                    ('U0FAKE2', 'T0FAKE', 'bob', 'Bob Fake', 'Bob', 0);
                 INSERT INTO conversations (id, team_id, kind, name, label) VALUES
                    ('C0FAKE', 'T0FAKE', 'public_channel', 'general', 'general'),
                    ('C0FAKE2', 'T0FAKE', 'public_channel', 'random', 'random');",
            )?;
            messages::upsert_messages(
                c,
                "C0FAKE",
                &[
                    row(ARCHIVED_TS, "U0FAKE1", "fake text", None),
                    row(AT_MARGIN_TS, "U0FAKE1", "fake text", None),
                    row(BETWEEN_TS, "U0FAKE1", "fake text", None),
                    row(LIVE_TS, "U0FAKE1", "fake text", None),
                    row(ARCHIVED_REPLY_TS, "U0FAKE1", "fake text", Some(ARCHIVED_TS)),
                ],
            )?;
            Ok(())
        })
        .unwrap();
    store
}

fn set_floor(store: &Store, floor: Option<&str>) {
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE teams SET history_floor_ts = ?1 WHERE id = 'T0FAKE'",
                [floor],
            )?;
            Ok(())
        })
        .unwrap();
}

fn mock_client(server: &MockServer) -> Client {
    Client::with_base_url(
        Secret::new("xoxc-fake-token"),
        Secret::new("xoxd-fake-cookie"),
        &server.uri(),
    )
    .unwrap()
    .without_pacing()
}

fn mock_session(server: &MockServer) -> WriteSession {
    WriteSession {
        client: mock_client(server),
        team_id: "T0FAKE".into(),
        user_id: "U0FAKE1".into(),
    }
}

fn fake_auth() -> AuthTest {
    AuthTest {
        url: "https://fake.slack.com/".into(),
        team: "Fake Team".into(),
        user: "alice".into(),
        team_id: "T0FAKE".into(),
        user_id: "U0FAKE1".into(),
        enterprise_id: None,
    }
}

fn page(messages: Value, has_more: bool) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "ok": true,
        "messages": messages,
        "has_more": has_more
    }))
}

#[test]
fn floor_null_classifies_every_message_as_live() {
    let store = fixture();
    store
        .with_read(|c| {
            assert_eq!(team_history_floor(c, "T0FAKE")?, None);
            for ts in [
                "1000000000.000000",
                ARCHIVED_TS,
                AT_MARGIN_TS,
                BETWEEN_TS,
                LIVE_TS,
            ] {
                assert_eq!(
                    archive_state(c, "T0FAKE", "C0FAKE", ts)?,
                    ArchiveState::Live
                );
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn floor_margin_splits_archived_from_live_at_exact_86400_seconds() {
    assert_eq!(ARCHIVE_MARGIN_SECS, 86_400);
    let store = fixture();
    set_floor(&store, Some(FLOOR));
    store
        .with_read(|c| {
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", "1600000000.000000")?,
                ArchiveState::Archived
            );
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", ARCHIVED_TS)?,
                ArchiveState::Archived
            );
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", AT_MARGIN_TS)?,
                ArchiveState::Live
            );
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", BETWEEN_TS)?,
                ArchiveState::Live
            );
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", FLOOR)?,
                ArchiveState::Live
            );
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", LIVE_TS)?,
                ArchiveState::Live
            );
            Ok(())
        })
        .unwrap();
    set_floor(&store, Some("1000.000000"));
    store
        .with_read(|c| {
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", "1.000000")?,
                ArchiveState::Live
            );
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn floor_null_allows_every_write_and_reaches_slack() {
    let server = MockServer::start().await;
    for endpoint in [
        "reactions.add",
        "reactions.remove",
        "pins.add",
        "pins.remove",
        "stars.add",
        "conversations.mark",
    ] {
        Mock::given(method("POST"))
            .and(path(format!("/{endpoint}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/chat.update"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "channel": "C0FAKE",
            "ts": ARCHIVED_TS,
            "text": "fake text updated"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat.delete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "channel": "C0FAKE",
            "ts": ARCHIVED_TS
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/chat.postMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "channel": "C0FAKE2",
            "ts": "1700200000.000001",
            "message": {
                "type": "message",
                "user": "U0FAKE1",
                "text": "fake text",
                "ts": "1700200000.000001"
            }
        })))
        .expect(3)
        .mount(&server)
        .await;

    let store = fixture();
    let dir = tempfile::tempdir().unwrap();
    let log = ActionLog::new(dir.path().join("log.db"));
    let cfg = AgentConfig {
        writes_per_minute: 60,
        ..Default::default()
    };

    for (action, emoji) in [
        (MessageAction::React, Some("tada")),
        (MessageAction::Unreact, Some("tada")),
        (MessageAction::Pin, None),
        (MessageAction::Unpin, None),
        (MessageAction::Save, None),
        (MessageAction::MarkRead, None),
    ] {
        let prepared = store
            .with_read(|c| {
                PreparedWrite::message_action(
                    c,
                    "T0FAKE",
                    action,
                    "general",
                    Some(ARCHIVED_TS),
                    emoji,
                )
            })
            .unwrap();
        prepared
            .run_guarded(&log, &cfg, true, &store, || async {
                Ok(mock_session(&server))
            })
            .await
            .unwrap();
    }

    let forward = store
        .with_read(|c| {
            PreparedWrite::forward(
                c,
                "T0FAKE",
                "general",
                Some(ARCHIVED_TS),
                "random",
                "fake text",
                &cfg,
            )
        })
        .unwrap();
    forward
        .run_guarded(&log, &cfg, true, &store, || async {
            Ok(mock_session(&server))
        })
        .await
        .unwrap();

    let reply = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    thread_ts: Some(ARCHIVED_TS.into()),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .unwrap();
    reply
        .run_guarded(&log, &cfg, true, &store, || async {
            Ok(mock_session(&server))
        })
        .await
        .unwrap();

    let top = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .unwrap();
    top.run_guarded(&log, &cfg, true, &store, || async {
        Ok(mock_session(&server))
    })
    .await
    .unwrap();

    let edit = store
        .with_read(|c| {
            PreparedWrite::own_message(
                c,
                "T0FAKE",
                false,
                "general",
                Some(ARCHIVED_TS),
                Some("fake text updated"),
            )
        })
        .unwrap();
    edit.run_guarded(&log, &cfg, true, &store, || async {
        Ok(mock_session(&server))
    })
    .await
    .unwrap();

    let delete = store
        .with_read(|c| {
            PreparedWrite::own_message(c, "T0FAKE", true, "general", Some(ARCHIVED_TS), None)
        })
        .unwrap();
    delete
        .run_guarded(&log, &cfg, true, &store, || async {
            Ok(mock_session(&server))
        })
        .await
        .unwrap();

    server.verify().await;
}

#[tokio::test]
async fn imported_only_complete_conversation_does_not_set_floor() {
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

    let dir = tempfile::tempdir().unwrap();
    let archive_file = dir.path().join("general.json");
    std::fs::write(
        &archive_file,
        json!([
            {"ts": "1700500000.000000", "author": "alice", "text": "fake text"},
            {"ts": "1700600000.000000", "author": "alice", "text": "fake text"}
        ])
        .to_string(),
    )
    .unwrap();

    store
        .with_conn(|c| {
            import_path(c, "T0FAKE", &archive_file, Some("general"))?;
            messages::set_sync_state(
                c,
                "C0FAKE",
                &SyncState {
                    oldest_ts: Some("1700500000.000000".into()),
                    newest_ts: Some("1700600000.000000".into()),
                    complete: true,
                },
            )?;
            Ok(())
        })
        .unwrap();

    store
        .with_read(|c| {
            assert_eq!(team_history_floor(c, "T0FAKE")?, None);
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", "1600000000.000000")?,
                ArchiveState::Live
            );
            Ok(())
        })
        .unwrap();

    let server = MockServer::start().await;
    Mock::given(path("/conversations.history"))
        .respond_with(page(
            json!([
                {"type": "message", "ts": "1700100000.000000", "user": "U0FAKE1", "text": "fake text"}
            ]),
            false,
        ))
        .expect(1)
        .mount(&server)
        .await;
    let client = mock_client(&server);
    let mut limiter = RateLimiter::new(Duration::ZERO);
    backfill_conversation(
        &client,
        &store,
        &mut limiter,
        "C0FAKE2",
        &SyncOptions::default(),
    )
    .await
    .unwrap();

    store
        .with_read(|c| {
            assert_eq!(
                team_history_floor(c, "T0FAKE")?.as_deref(),
                Some("1700100000.000000")
            );
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn paid_looking_history_sets_old_floor_and_full_pass_moves_floor_to_its_oldest() {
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
                    ('C0FAKE', 'T0FAKE', 'public_channel', 'general', 'general');",
            )?;
            Ok(())
        })
        .unwrap();

    let server = MockServer::start().await;
    Mock::given(path("/conversations.history"))
        .respond_with(page(
            json!([
                {"type": "message", "ts": "1700000000.000000", "user": "U0FAKE1", "text": "fake text"},
                {"type": "message", "ts": "1514764800.000000", "user": "U0FAKE1", "text": "fake text"}
            ]),
            false,
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = mock_client(&server);
    let mut limiter = RateLimiter::new(Duration::ZERO);
    backfill_conversation(
        &client,
        &store,
        &mut limiter,
        "C0FAKE",
        &SyncOptions::default(),
    )
    .await
    .unwrap();

    store
        .with_read(|c| {
            assert_eq!(
                team_history_floor(c, "T0FAKE")?.as_deref(),
                Some("1514764800.000000")
            );
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", "1700000000.000000")?,
                ArchiveState::Live
            );
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", "1600000000.000000")?,
                ArchiveState::Live
            );
            Ok(())
        })
        .unwrap();

    server.reset().await;
    Mock::given(path("/conversations.history"))
        .respond_with(page(
            json!([
                {"type": "message", "ts": "1700500000.000000", "user": "U0FAKE1", "text": "fake text"}
            ]),
            false,
        ))
        .expect(1)
        .mount(&server)
        .await;
    backfill_conversation(
        &client,
        &store,
        &mut limiter,
        "C0FAKE",
        &SyncOptions::default(),
    )
    .await
    .unwrap();
    store
        .with_read(|c| {
            assert_eq!(
                team_history_floor(c, "T0FAKE")?.as_deref(),
                Some("1514764800.000000")
            );
            Ok(())
        })
        .unwrap();

    server.reset().await;
    Mock::given(path("/conversations.history"))
        .respond_with(page(
            json!([
                {"type": "message", "ts": "1700500000.000000", "user": "U0FAKE1", "text": "fake text"},
                {"type": "message", "ts": "1700100000.500000", "user": "U0FAKE1", "text": "fake text"}
            ]),
            false,
        ))
        .expect(1)
        .mount(&server)
        .await;
    backfill_conversation(
        &client,
        &store,
        &mut limiter,
        "C0FAKE",
        &SyncOptions {
            full: true,
            skip_catch_up: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    store
        .with_read(|c| {
            assert_eq!(team_history_floor(c, "T0FAKE")?.as_deref(), Some(FLOOR));
            assert_eq!(
                archive_state(c, "T0FAKE", "C0FAKE", "1600000000.000000")?,
                ArchiveState::Archived
            );
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn every_write_kind_for_archived_target_is_refused_with_zero_slack_requests() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .expect(0)
        .mount(&server)
        .await;

    let store = fixture();
    set_floor(&store, Some(FLOOR));
    let client = mock_client(&server);
    let bus = live::bus();
    let cfg = AgentConfig::default();
    let dir = tempfile::tempdir().unwrap();
    let upload_path = dir.path().join("fake.txt");
    std::fs::write(&upload_path, b"fake text").unwrap();

    for (action, emoji) in [
        (MessageAction::React, Some("tada")),
        (MessageAction::Unreact, Some("tada")),
        (MessageAction::Pin, None),
        (MessageAction::Unpin, None),
        (MessageAction::Save, None),
    ] {
        let err = store
            .with_read(|c| {
                PreparedWrite::message_action(
                    c,
                    "T0FAKE",
                    action,
                    "general",
                    Some(ARCHIVED_TS),
                    emoji,
                )
            })
            .err()
            .expect("must refuse archived target");
        assert!(matches!(err, Error::ArchivedMessage));
    }

    let edit_err = store
        .with_read(|c| {
            PreparedWrite::own_message(
                c,
                "T0FAKE",
                false,
                "general",
                Some(ARCHIVED_TS),
                Some("fake text"),
            )
        })
        .err()
        .expect("edit must refuse archived target");
    assert!(matches!(edit_err, Error::ArchivedMessage));

    let delete_err = store
        .with_read(|c| {
            PreparedWrite::own_message(c, "T0FAKE", true, "general", Some(ARCHIVED_TS), None)
        })
        .err()
        .expect("delete must refuse archived target");
    assert!(matches!(delete_err, Error::ArchivedMessage));

    let forward_err = store
        .with_read(|c| {
            PreparedWrite::forward(
                c,
                "T0FAKE",
                "general",
                Some(ARCHIVED_TS),
                "random",
                "fake text",
                &cfg,
            )
        })
        .err()
        .expect("forward must refuse archived source");
    assert!(matches!(forward_err, Error::ArchivedMessage));

    let reply_err = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    thread_ts: Some(ARCHIVED_TS.into()),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .err()
        .expect("thread reply must refuse archived root");
    assert!(matches!(reply_err, Error::ArchivedMessage));

    let nested_reply_err = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    thread_ts: Some(ARCHIVED_REPLY_TS.into()),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .err()
        .expect("reply targeting archived thread root via reply ts must refuse");
    assert!(matches!(nested_reply_err, Error::ArchivedMessage));

    let schedule_err = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    thread_ts: Some(ARCHIVED_TS.into()),
                    post_at: Some(chrono::Utc::now().timestamp() + 3600),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .err()
        .expect("scheduled thread reply must refuse archived root");
    assert!(matches!(schedule_err, Error::ArchivedMessage));

    let upload_err = store
        .with_read(|c| {
            PreparedUpload::prepare(
                c,
                "T0FAKE",
                &upload_path,
                "general",
                Some(ARCHIVED_TS.into()),
                "fake text",
                &cfg,
            )
        })
        .err()
        .expect("thread upload must refuse archived root");
    assert!(matches!(upload_err, Error::ArchivedMessage));

    assert!(matches!(
        reactions::set(
            &client,
            &store,
            "U0FAKE1",
            "C0FAKE",
            ARCHIVED_TS,
            "tada",
            true
        )
        .await,
        Err(Error::ArchivedMessage)
    ));
    assert!(matches!(
        reactions::set(
            &client,
            &store,
            "U0FAKE1",
            "C0FAKE",
            ARCHIVED_TS,
            "tada",
            false
        )
        .await,
        Err(Error::ArchivedMessage)
    ));
    assert!(matches!(
        message_actions::edit(
            &client,
            &store,
            "T0FAKE",
            "U0FAKE1",
            UpdateMessage {
                channel: "C0FAKE".into(),
                ts: ARCHIVED_TS.into(),
                text: "fake text".into(),
                blocks: None,
                text_escaped: false,
            },
        )
        .await,
        Err(Error::ArchivedMessage)
    ));
    assert!(matches!(
        message_actions::delete(&client, &store, "T0FAKE", "U0FAKE1", "C0FAKE", ARCHIVED_TS).await,
        Err(Error::ArchivedMessage)
    ));
    assert!(matches!(
        message_actions::pin(
            &client,
            &store,
            &bus,
            "C0FAKE",
            ARCHIVED_TS,
            "U0FAKE1",
            true
        )
        .await,
        Err(Error::ArchivedMessage)
    ));
    assert!(matches!(
        message_actions::pin(
            &client,
            &store,
            &bus,
            "C0FAKE",
            ARCHIVED_TS,
            "U0FAKE1",
            false
        )
        .await,
        Err(Error::ArchivedMessage)
    ));
    message_actions::save(
        Some(&client),
        &store,
        &bus,
        "C0FAKE",
        ARCHIVED_TS,
        "U0FAKE1",
        true,
    )
    .await
    .unwrap();
    store
        .with_read(|c| {
            let (count, local_only): (i64, i64) = c.query_row(
                "SELECT COUNT(*), MIN(local_only) FROM saved_messages WHERE conversation_id = 'C0FAKE' AND ts = ?1",
                [ARCHIVED_TS],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!((count, local_only), (1, 1));
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        message_actions::forward(
            &client,
            &store,
            &fake_auth(),
            "C0FAKE",
            ARCHIVED_TS,
            "C0FAKE2",
            "fake text",
        )
        .await,
        Err(Error::ArchivedMessage)
    ));
    assert!(matches!(
        send::send(
            &client,
            &store,
            "U0FAKE1",
            Outgoing {
                conversation_id: "C0FAKE".into(),
                text: "fake text".into(),
                thread_ts: Some(ARCHIVED_TS.into()),
                ..Default::default()
            },
        )
        .await,
        Err(Error::ArchivedMessage)
    ));
    let mut upload = Upload::from_path(&upload_path).await.unwrap();
    let (_tx, cancel) = watch::channel(false);
    assert!(matches!(
        upload
            .send(
                &client,
                &store,
                Destination {
                    conversation_id: "C0FAKE".into(),
                    thread_ts: Some(ARCHIVED_TS.into()),
                    comment: "fake text".into(),
                    blocks: None,
                },
                None,
                cancel,
                Arc::new(|_| {}),
            )
            .await,
        Err(Error::ArchivedMessage)
    ));

    assert!(server.received_requests().await.unwrap().is_empty());
    server.verify().await;
}

#[tokio::test]
async fn live_thread_reply_top_level_send_and_mark_read_remain_allowed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat.postMessage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "channel": "C0FAKE",
            "ts": "1700200000.000001",
            "message": {
                "type": "message",
                "user": "U0FAKE1",
                "text": "fake text",
                "ts": "1700200000.000001"
            }
        })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/conversations.mark"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .expect(1)
        .mount(&server)
        .await;

    let store = fixture();
    set_floor(&store, Some(FLOOR));
    let dir = tempfile::tempdir().unwrap();
    let log = ActionLog::new(dir.path().join("log.db"));
    let cfg = AgentConfig {
        writes_per_minute: 60,
        ..Default::default()
    };

    let live_reply = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    thread_ts: Some(LIVE_TS.into()),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .unwrap();
    live_reply
        .run_guarded(&log, &cfg, true, &store, || async {
            Ok(mock_session(&server))
        })
        .await
        .unwrap();

    let top_level = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .unwrap();
    top_level
        .run_guarded(&log, &cfg, true, &store, || async {
            Ok(mock_session(&server))
        })
        .await
        .unwrap();

    let mark_read = store
        .with_read(|c| {
            PreparedWrite::message_action(
                c,
                "T0FAKE",
                MessageAction::MarkRead,
                "general",
                Some(ARCHIVED_TS),
                None,
            )
        })
        .unwrap();
    mark_read
        .run_guarded(&log, &cfg, true, &store, || async {
            Ok(mock_session(&server))
        })
        .await
        .unwrap();

    server.verify().await;
}

#[tokio::test]
async fn refusal_precedes_audit_rate_limit_and_session_resolution() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .expect(0)
        .mount(&server)
        .await;

    let store = fixture();
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("log.db");
    let log = ActionLog::new(&log_path);
    let cfg = AgentConfig {
        writes_per_minute: 1,
        ..Default::default()
    };

    let prepared = store
        .with_read(|c| {
            PreparedWrite::message_action(
                c,
                "T0FAKE",
                MessageAction::React,
                "general",
                Some(ARCHIVED_TS),
                Some("tada"),
            )
        })
        .unwrap();

    let upload_path = dir.path().join("fake.txt");
    std::fs::write(&upload_path, b"fake text").unwrap();
    let prepared_upload = store
        .with_read(|c| {
            PreparedUpload::prepare(
                c,
                "T0FAKE",
                &upload_path,
                "general",
                Some(ARCHIVED_TS.into()),
                "fake text",
                &cfg,
            )
        })
        .unwrap();

    set_floor(&store, Some(FLOOR));

    let session_called = AtomicBool::new(false);
    let err = prepared
        .run_guarded(&log, &cfg, true, &store, || async {
            session_called.store(true, Ordering::SeqCst);
            Ok(mock_session(&server))
        })
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::ArchivedMessage));
    assert!(!session_called.load(Ordering::SeqCst));
    assert!(log.entries(10).unwrap().is_empty());
    assert!(!log_path.exists());

    let err = prepared
        .run_guarded_confirmed(&log, &cfg, &store, || async {
            session_called.store(true, Ordering::SeqCst);
            Ok(mock_session(&server))
        })
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::ArchivedMessage));
    assert!(!session_called.load(Ordering::SeqCst));
    assert!(log.entries(10).unwrap().is_empty());

    let (_tx, cancel) = watch::channel(false);
    let err = prepared_upload
        .run_guarded(
            &log,
            &cfg,
            true,
            &store,
            cancel,
            Arc::new(|_| {}),
            || async {
                session_called.store(true, Ordering::SeqCst);
                Ok(mock_session(&server))
            },
        )
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::ArchivedMessage));
    assert!(!session_called.load(Ordering::SeqCst));
    assert!(log.entries(10).unwrap().is_empty());
    assert!(!log_path.exists());

    let live_send = store
        .with_read(|c| {
            PreparedWrite::message(
                c,
                "T0FAKE",
                "general",
                MessageInput {
                    text: "fake text".into(),
                    ..Default::default()
                },
                &cfg,
            )
        })
        .unwrap();
    let reservation = log.reserve(&cfg, &live_send.action, true).unwrap();
    reservation.finish(Ok(())).unwrap();
    assert_eq!(log.entries(10).unwrap().len(), 1);
    let limited = log.reserve(&cfg, &live_send.action, true).err().unwrap();
    assert_eq!(limited.kind(), ErrorKind::RateLimited);
    assert!(server.received_requests().await.unwrap().is_empty());
    server.verify().await;
}

#[test]
fn error_text_contains_no_ts_and_no_message_text() {
    let store = Store::open_in_memory().unwrap();
    let secret_ts = "1600000123.456789";
    let secret_body = "fake text private-needle-999";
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
                    ('C0FAKE', 'T0FAKE', 'public_channel', 'general', 'general');",
            )?;
            messages::upsert_messages(
                c,
                "C0FAKE",
                &[row(secret_ts, "U0FAKE1", secret_body, None)],
            )?;
            c.execute(
                "UPDATE teams SET history_floor_ts = ?1 WHERE id = 'T0FAKE'",
                [FLOOR],
            )?;
            Ok(())
        })
        .unwrap();

    let err = store
        .with_read(|c| {
            PreparedWrite::own_message(c, "T0FAKE", true, "general", Some(secret_ts), None)
        })
        .err()
        .unwrap();
    assert!(matches!(err, Error::ArchivedMessage));
    assert_eq!(err.kind(), ErrorKind::Forbidden);
    assert_eq!(err.kind().exit_code(), 8);
    let rendered = err.to_string();
    assert_eq!(rendered, FIXED_ERROR);
    assert!(!rendered.contains(secret_ts));
    assert!(!rendered.contains("1600000123"));
    assert!(!rendered.contains(secret_body));
    assert!(!rendered.contains("private-needle-999"));
}

#[tokio::test]
async fn json_message_view_has_additive_archive_state_without_search_collision() {
    let store = fixture();
    set_floor(&store, Some(FLOOR));

    let (archived, live) = store
        .with_read(|c| {
            Ok((
                views::message(c, "C0FAKE", ARCHIVED_TS)?.unwrap(),
                views::message(c, "C0FAKE", LIVE_TS)?.unwrap(),
            ))
        })
        .unwrap();

    let archived_json = serde_json::to_value(&archived).unwrap();
    let live_json = serde_json::to_value(&live).unwrap();
    assert_eq!(archived_json["archive_state"], "archived");
    assert_eq!(live_json["archive_state"], "live");

    for field in [
        "conversation_id",
        "conversation",
        "ts",
        "datetime",
        "thread_ts",
        "reply_count",
        "user_id",
        "user",
        "text",
        "text_resolved",
        "edited",
        "deleted",
        "hidden_by_limit",
        "archive_state",
        "files",
        "reactions",
        "permalink",
    ] {
        assert!(archived_json.get(field).is_some(), "missing {field}");
        assert!(live_json.get(field).is_some(), "missing {field}");
    }
    assert_eq!(archived_json["ts"], ARCHIVED_TS);
    assert_eq!(archived_json["text"], "fake text");
    assert_eq!(live_json["ts"], LIVE_TS);

    let opts = search::Options {
        limit: 10,
        ..Default::default()
    };
    let prepared = store
        .with_read(|c| search::prepare(c, "T0FAKE", "fake", &opts))
        .unwrap();
    let page = search::run(&store, "T0FAKE", prepared, &opts, None, ("**", "**"))
        .await
        .unwrap();
    let raw = serde_json::to_string(&page).unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    let results = parsed["results"].as_array().unwrap();
    assert!(!results.is_empty());
    let mut saw_archived = false;
    let mut saw_live = false;
    for item in results {
        assert_eq!(item["source"], "local");
        match item["archive_state"].as_str() {
            Some("archived") => saw_archived = true,
            Some("live") => saw_live = true,
            other => panic!("unexpected archive_state: {other:?}"),
        }
    }
    assert!(saw_archived);
    assert!(saw_live);
    assert_eq!(raw.matches("\"source\":").count(), results.len());
}
