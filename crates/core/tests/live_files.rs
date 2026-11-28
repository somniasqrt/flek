//! Live file downloads: targeted message-scoped fetching, rule adherence,
//! idempotency, bus-driven fetcher, and engine follow integration (M6.1.5).

use std::sync::Arc;
use std::time::Duration;

use flek_core::api::{AuthTest, Client};
use flek_core::store::Store;
use flek_core::sync::engine::{Engine, EngineOptions, Priority};
use flek_core::sync::files::{download_files_for_messages, fetch_live_files, TokenBucket};
use flek_core::sync::live::{bus, Change, Progress};
use flek_core::{files, Secret};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn store() -> Store {
    let store = Store::open_in_memory().unwrap();
    store
        .with_conn(|c| {
            c.execute_batch(
                "INSERT INTO teams (id, name) VALUES ('T1', 'Team');
                 INSERT INTO conversations (id, team_id, kind, name)
                 VALUES ('C1', 'T1', 'public_channel', 'general');",
            )?;
            Ok(())
        })
        .unwrap();
    store
}

fn client(base: &str) -> Client {
    Client::with_base_url(Secret::new("xoxc-fake"), Secret::new("xoxd-fake"), base)
        .unwrap()
        .without_pacing()
}

#[allow(clippy::too_many_arguments)]
fn insert_message_file(
    store: &Store,
    conv: &str,
    ts: &str,
    id: &str,
    name: &str,
    mimetype: &str,
    size: Option<i64>,
    url: &str,
    raw: serde_json::Value,
) {
    store
        .with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO messages (conversation_id, ts, text, raw_json)
                 VALUES (?1, ?2, 'msg', '{}')",
                rusqlite::params![conv, ts],
            )?;
            c.execute(
                "INSERT INTO files (id, name, mimetype, size, url_private_download, raw_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![id, name, mimetype, size, url, raw.to_string()],
            )?;
            c.execute(
                "INSERT INTO message_files (conversation_id, ts, file_id) VALUES (?1, ?2, ?3)",
                rusqlite::params![conv, ts, id],
            )?;
            Ok(())
        })
        .unwrap();
}

fn paths_of(store: &Store, id: &str) -> (Option<String>, Option<String>) {
    store
        .with_read(|c| {
            Ok(c.query_row(
                "SELECT local_path, preview_path FROM files WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap()
}

#[tokio::test]
async fn targeted_fetch_downloads_only_requested_message_and_preview() {
    let server = MockServer::start().await;
    let base = server.uri();
    let client = client(&base);
    let store = store();
    let cache = tempfile::tempdir().unwrap();

    insert_message_file(
        &store,
        "C1",
        "1.000000",
        "F1",
        "shot.png",
        "image/png",
        Some(8),
        &format!("{base}/download/F1"),
        json!({"id": "F1"}),
    );
    insert_message_file(
        &store,
        "C1",
        "1.000000",
        "F1PDF",
        "doc.pdf",
        "application/pdf",
        Some(5),
        &format!("{base}/download/F1PDF"),
        json!({"id": "F1PDF", "thumb_pdf": format!("{base}/thumb/F1PDF")}),
    );
    insert_message_file(
        &store,
        "C1",
        "2.000000",
        "F2",
        "other.png",
        "image/png",
        Some(8),
        &format!("{base}/download/F2"),
        json!({"id": "F2"}),
    );

    // Verify the scoped query is driven by message_files's primary key, not a files scan.
    let plan: Vec<String> = store
        .with_read(|c| {
            let mut stmt = c.prepare(
                "EXPLAIN QUERY PLAN
                 SELECT mf.conversation_id, mf.ts, files.id
                 FROM json_each(?1) k
                 CROSS JOIN message_files mf
                     ON mf.conversation_id = json_extract(k.value, '$[0]')
                     AND mf.ts = json_extract(k.value, '$[1]')
                 CROSS JOIN files ON files.id = mf.file_id",
            )?;
            let keys = serde_json::to_string(&[("C1", "1.000000")]).unwrap();
            let rows = stmt.query_map([&keys], |r| r.get::<_, String>(3))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .unwrap();
    assert!(
        plan.iter()
            .any(|line| line.contains("SEARCH mf USING PRIMARY KEY")),
        "expected message_files primary key seek, got: {plan:?}"
    );
    assert!(
        !plan.iter().any(|line| line.contains("SCAN files")),
        "scoped query must not scan files: {plan:?}"
    );

    Mock::given(path("/download/F1"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNGdata".to_vec(), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/download/F1PDF"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"%PDF-".to_vec(), "application/pdf"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/thumb/F1PDF"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/download/F2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
        .expect(0)
        .mount(&server)
        .await;

    let mut bucket = TokenBucket::for_files();
    let keys = vec![("C1".to_owned(), "1.000000".to_owned())];
    let (stats, changed) = download_files_for_messages(
        &client,
        &store,
        cache.path(),
        Some(1_000_000),
        &keys,
        &mut bucket,
    )
    .await
    .unwrap();

    assert_eq!((stats.downloaded, stats.previews, stats.failed), (2, 1, 0));
    assert_eq!(changed, keys);

    let f1_expected = files::cache_path(cache.path(), "F1", Some("shot.png"));
    let f1pdf_expected = files::cache_path(cache.path(), "F1PDF", Some("doc.pdf"));
    let f1pdf_preview = files::preview_path(cache.path(), "F1PDF");
    assert_eq!(
        paths_of(&store, "F1"),
        (Some(f1_expected.to_string_lossy().into_owned()), None)
    );
    assert_eq!(
        paths_of(&store, "F1PDF"),
        (
            Some(f1pdf_expected.to_string_lossy().into_owned()),
            Some(f1pdf_preview.to_string_lossy().into_owned()),
        )
    );
    assert_eq!(paths_of(&store, "F2"), (None, None));
}

#[tokio::test]
async fn scoped_fetch_respects_cap_hidden_paused_and_backoff() {
    let server = MockServer::start().await;
    let base = server.uri();
    let client = client(&base);
    let store = store();
    let cache = tempfile::tempdir().unwrap();

    for (id, size) in [
        ("FOK", 10),
        ("FBIG", 5000),
        ("FHIDDEN", 10),
        ("FPAUSED", 10),
        ("FBACKOFF", 10),
    ] {
        insert_message_file(
            &store,
            "C1",
            "1.000000",
            id,
            &format!("{id}.png"),
            "image/png",
            Some(size),
            &format!("{base}/download/{id}"),
            json!({"id": id}),
        );
    }
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE files SET hidden_by_limit = 1 WHERE id = 'FHIDDEN'",
                [],
            )?;
            c.execute(
                "UPDATE files SET auto_download_paused = 1 WHERE id = 'FPAUSED'",
                [],
            )?;
            flek_core::store::files::record_failure(c, "FBACKOFF", false, false)?;
            Ok(())
        })
        .unwrap();

    Mock::given(path("/download/FOK"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    for skipped in ["FBIG", "FHIDDEN", "FPAUSED", "FBACKOFF"] {
        Mock::given(path(format!("/download/{skipped}")))
            .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
            .expect(0)
            .mount(&server)
            .await;
    }

    let mut bucket = TokenBucket::for_files();
    let keys = vec![("C1".to_owned(), "1.000000".to_owned())];
    // Cap = 0 disables downloads completely.
    let (zero_stats, zero_changed) =
        download_files_for_messages(&client, &store, cache.path(), Some(0), &keys, &mut bucket)
            .await
            .unwrap();
    assert_eq!(zero_stats.downloaded, 0);
    assert!(zero_changed.is_empty());

    let (stats, changed) = download_files_for_messages(
        &client,
        &store,
        cache.path(),
        Some(1000),
        &keys,
        &mut bucket,
    )
    .await
    .unwrap();
    assert_eq!((stats.downloaded, stats.failed), (1, 0));
    assert_eq!(changed, keys);
    assert!(paths_of(&store, "FOK").0.is_some());
    for skipped in ["FBIG", "FHIDDEN", "FPAUSED", "FBACKOFF"] {
        assert_eq!(paths_of(&store, skipped).0, None, "{skipped} was fetched");
    }
}

#[tokio::test]
async fn scoped_fetch_is_idempotent_with_no_second_request_or_change() {
    let server = MockServer::start().await;
    let base = server.uri();
    let client = client(&base);
    let store = store();
    let cache = tempfile::tempdir().unwrap();

    insert_message_file(
        &store,
        "C1",
        "1.000000",
        "F1",
        "shot.png",
        "image/png",
        Some(4),
        &format!("{base}/download/F1"),
        json!({"id": "F1"}),
    );
    insert_message_file(
        &store,
        "C1",
        "1.000000",
        "F2",
        "doc.pdf",
        "application/pdf",
        Some(5),
        &format!("{base}/download/F2"),
        json!({"id": "F2", "thumb_pdf": format!("{base}/thumb/F2")}),
    );

    Mock::given(path("/download/F1"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/download/F2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"%PDF-".to_vec(), "application/pdf"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/thumb/F2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
        .expect(1)
        .mount(&server)
        .await;

    let mut bucket = TokenBucket::for_files();
    let keys = vec![("C1".to_owned(), "1.000000".to_owned())];
    let (first_stats, first_changed) = download_files_for_messages(
        &client,
        &store,
        cache.path(),
        Some(1_000_000),
        &keys,
        &mut bucket,
    )
    .await
    .unwrap();
    assert_eq!((first_stats.downloaded, first_stats.previews), (2, 1));
    assert_eq!(first_changed, keys);

    let (second_stats, second_changed) = download_files_for_messages(
        &client,
        &store,
        cache.path(),
        Some(1_000_000),
        &keys,
        &mut bucket,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            second_stats.downloaded,
            second_stats.previews,
            second_stats.cached
        ),
        (0, 0, 2)
    );
    assert!(
        second_changed.is_empty(),
        "second pass must report nothing changed so no Change::Message loop occurs"
    );
}

#[tokio::test]
async fn live_fetcher_caches_on_bus_message_reemits_once_and_reloads_settings() {
    let server = MockServer::start().await;
    let base = server.uri();
    let client = client(&base);
    let store = store();
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let settings_path = dir.path().join("settings.json");

    let mut settings = flek_core::settings::Settings {
        max_file_bytes: Some(10 << 20),
        ..Default::default()
    };
    settings.save(&settings_path).unwrap();

    insert_message_file(
        &store,
        "C1",
        "1.000000",
        "F1",
        "shot.png",
        "image/png",
        Some(4),
        &format!("{base}/download/F1"),
        json!({"id": "F1"}),
    );
    Mock::given(path("/download/F1"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/download/F2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNG".to_vec(), "image/png"))
        .expect(0)
        .mount(&server)
        .await;

    let events = bus();
    let fetcher_rx = events.subscribe();
    let mut observer = events.subscribe();
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

    let options = EngineOptions {
        settings_path: Some(settings_path.clone()),
        files: Some((cache_dir.clone(), None)),
        ..Default::default()
    };

    let fetcher = fetch_live_files(
        &client,
        &store,
        &events,
        fetcher_rx,
        Duration::from_millis(20),
        || options.reload_settings().ok().and_then(|o| o.files),
        stop_rx,
    );

    let driver = async {
        // Trigger download via bus event.
        events
            .send(Change::Message {
                conversation_id: "C1".into(),
                ts: "1.000000".into(),
            })
            .unwrap();
        // First is our own send, second is the fetcher's re-emit after caching.
        let mut count = 0;
        while count < 2 {
            if let Change::Message {
                conversation_id,
                ts,
            } = observer.recv().await.unwrap()
            {
                if conversation_id == "C1" && ts == "1.000000" {
                    count += 1;
                }
            }
        }
        assert!(paths_of(&store, "F1").0.is_some());

        // Wait several debounce intervals: must not loop or emit again.
        let extra = tokio::time::timeout(Duration::from_millis(120), observer.recv()).await;
        assert!(extra.is_err(), "unexpected looped bus event: {extra:?}");

        // Reloading settings disables downloads for subsequent live messages.
        settings.max_file_bytes = Some(0);
        settings.save(&settings_path).unwrap();
        insert_message_file(
            &store,
            "C1",
            "2.000000",
            "F2",
            "disabled.png",
            "image/png",
            Some(4),
            &format!("{base}/download/F2"),
            json!({"id": "F2"}),
        );
        events
            .send(Change::Message {
                conversation_id: "C1".into(),
                ts: "2.000000".into(),
            })
            .unwrap();
        let _ = observer.recv().await.unwrap();
        let extra = tokio::time::timeout(Duration::from_millis(120), observer.recv()).await;
        assert!(
            extra.is_err(),
            "disabled downloads must not emit: {extra:?}"
        );
        assert_eq!(paths_of(&store, "F2").0, None);

        stop_tx.send(true).unwrap();
    };

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(fetcher, driver);
    })
    .await
    .unwrap();
}

/// Same-origin proxy that routes `GET /ws` to the websocket mock and every
/// other HTTP request (API POSTs and file GETs) to wiremock.
async fn proxy_origin(api: &MockServer, websocket: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let ws_url = origin.replacen("http:", "ws:", 1) + "/ws";
    Mock::given(path("/rtm.connect"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true, "url": ws_url})))
        .with_priority(1)
        .mount(api)
        .await;
    let api_addr = reqwest::Url::parse(&api.uri())
        .unwrap()
        .socket_addrs(|| None)
        .unwrap()[0];
    let ws_addr = reqwest::Url::parse(websocket)
        .unwrap()
        .socket_addrs(|| None)
        .unwrap()[0];
    tokio::spawn(async move {
        loop {
            let Ok((mut incoming, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut peek = [0; 7];
                if incoming.read_exact(&mut peek).await.is_err() {
                    return;
                }
                let target = if &peek == b"GET /ws" {
                    ws_addr
                } else {
                    api_addr
                };
                let mut outgoing = tokio::net::TcpStream::connect(target).await.unwrap();
                outgoing.write_all(&peek).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await;
            });
        }
    });
    origin
}

#[tokio::test]
async fn engine_follow_downloads_live_message_file_without_new_pass() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (push_tx, push_rx) = tokio::sync::oneshot::channel::<String>();
    let push_rx = Arc::new(tokio::sync::Mutex::new(Some(push_rx)));
    let socket = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::text(
            json!({"type": "hello"}).to_string(),
        ))
        .await
        .unwrap();
        if let Some(rx) = push_rx.lock().await.take() {
            if let Ok(frame) = rx.await {
                ws.send(tokio_tungstenite::tungstenite::Message::text(frame))
                    .await
                    .unwrap();
            }
        }
        while ws.next().await.is_some() {}
    });

    let server = MockServer::start().await;
    for (method, payload) in [
        ("users.list", json!({"ok": true, "members": []})),
        (
            "users.conversations",
            json!({"ok": true, "channels": [{"id": "C1", "name": "general", "is_channel": true}]}),
        ),
        ("client.counts", json!({"ok": true, "channels": []})),
        (
            "conversations.history",
            json!({"ok": true, "has_more": false, "messages": []}),
        ),
        ("emoji.list", json!({"ok": true, "emoji": {}})),
    ] {
        Mock::given(path(format!("/{method}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .mount(&server)
            .await;
    }
    Mock::given(path("/download/FLIVE"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"\x89PNGlive".to_vec(), "image/png"))
        .expect(1)
        .mount(&server)
        .await;

    let origin = proxy_origin(&server, &ws_addr).await;
    let client = Client::with_base_url(Secret::new("xoxc-fake"), Secret::new("xoxd-fake"), &origin)
        .unwrap()
        .without_pacing();
    let store = Store::open_in_memory().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let events = bus();
    let mut changes = events.subscribe();

    let engine = Engine {
        client,
        store: store.clone(),
        me: AuthTest {
            url: "https://fake.slack.com/".into(),
            team: "Fake".into(),
            user: "me".into(),
            team_id: "T1".into(),
            user_id: "U0ME".into(),
            enterprise_id: None,
        },
        bus: events.clone(),
        priority: Priority::default(),
        options: EngineOptions {
            files: Some((cache.path().to_path_buf(), Some(1_000_000))),
            follow: true,
            refresh_days: 0,
            history_interval: Duration::ZERO,
            ..Default::default()
        },
    };

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let live_frame = json!({
        "type": "message",
        "channel": "C1",
        "ts": "1700000010.000100",
        "user": "U1",
        "text": "fresh screenshot",
        "files": [{
            "id": "FLIVE",
            "name": "shot.png",
            "mimetype": "image/png",
            "size": 8,
            "url_private_download": format!("{origin}/download/FLIVE")
        }]
    })
    .to_string();

    let mut push_tx = Some(push_tx);
    let watch = async {
        let mut caught_up = false;
        let mut message_hits = 0;
        loop {
            match changes.recv().await.unwrap() {
                Change::CaughtUp => {
                    caught_up = true;
                    if let Some(tx) = push_tx.take() {
                        tx.send(live_frame.clone()).unwrap();
                    }
                }
                Change::Progress(Progress::Files { .. }) if caught_up => {
                    panic!("live file downloads must not emit Progress::Files");
                }
                Change::Message {
                    conversation_id,
                    ts,
                } if conversation_id == "C1" && ts == "1700000010.000100" => {
                    message_hits += 1;
                    if message_hits == 2 {
                        stop_tx.send(true).unwrap();
                        break;
                    }
                }
                _ => {}
            }
        }
    };

    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(engine.run(stop_rx), watch)
    })
    .await
    .unwrap();
    result.unwrap();
    socket.abort();

    let expected = files::cache_path(cache.path(), "FLIVE", Some("shot.png"));
    assert_eq!(
        paths_of(&store, "FLIVE").0.as_deref(),
        Some(expected.to_string_lossy().as_ref())
    );
    assert_eq!(std::fs::read(&expected).unwrap(), b"\x89PNGlive");
}
