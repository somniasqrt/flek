use flek_core::{
    reads::{self, Window},
    references::{self, Match, Resolution},
    search,
    store::Store,
    views,
};
use rmcp::{
    schemars::JsonSchema,
    serde::{Deserialize, Serialize},
};
use thiserror::Error;

pub const DEFAULT_READ_CHANNEL_LIMIT: usize = 30;
pub const MAX_READ_CHANNEL_LIMIT: usize = 100;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 50;

#[derive(Debug, Error)]
pub enum ToolError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Ambiguous(String),
    #[error("{0}")]
    TeamSelection(String),
    #[error("{0}")]
    Storage(String),
}

impl ToolError {
    pub(crate) fn from_core(err: flek_core::Error) -> Self {
        match err {
            flek_core::Error::Ambiguous { .. } => {
                Self::Ambiguous(redact_credentials(&err.to_string()))
            }
            flek_core::Error::TeamSelection(_) => {
                Self::TeamSelection(redact_credentials(&err.to_string()))
            }
            flek_core::Error::NotFound(_) => Self::NotFound(redact_credentials(&err.to_string())),
            flek_core::Error::Usage(_) => Self::Validation(redact_credentials(&err.to_string())),
            flek_core::Error::Sqlite(_) => Self::Storage("local database error".into()),
            flek_core::Error::Io(_) => Self::Storage("local storage I/O error".into()),
            flek_core::Error::Json(_) => Self::Storage("local data encoding error".into()),
            flek_core::Error::Http(_) | flek_core::Error::WebSocket(_) => {
                Self::Storage("network error".into())
            }
            other => Self::Storage(redact_credentials(&other.to_string())),
        }
    }

    pub(crate) fn from_search_core(err: flek_core::Error) -> Self {
        match err {
            flek_core::Error::NotFound(ref msg) if msg.starts_with("no conversation matches ") => {
                Self::NotFound("search filter conversation not found".into())
            }
            flek_core::Error::NotFound(ref msg) if msg.starts_with("no user matches ") => {
                Self::NotFound("search filter user not found".into())
            }
            flek_core::Error::Usage(ref msg) if msg.starts_with("unknown has:") => {
                Self::Validation(
                    "invalid has: filter (use has:link, has:file, has:pin, has::emoji:)".into(),
                )
            }
            flek_core::Error::Usage(ref msg) if msg.starts_with("unknown is:") => {
                Self::Validation("invalid is: filter (use is:thread, is:saved)".into())
            }
            flek_core::Error::Usage(ref msg)
                if msg.starts_with("invalid has:")
                    || msg.starts_with("empty emoji name in has:") =>
            {
                Self::Validation("invalid has: emoji filter (use has::emoji:)".into())
            }
            flek_core::Error::Usage(ref msg)
                if msg.starts_with("invalid hasmy:")
                    || msg.starts_with("empty emoji name in hasmy:") =>
            {
                Self::Validation("invalid hasmy: emoji filter (use hasmy::emoji:)".into())
            }
            flek_core::Error::Usage(ref msg) if msg.starts_with("bad date ") => Self::Validation(
                "invalid date filter (expected YYYY-MM-DD, YYYY-MM, or YYYY)".into(),
            ),
            other => Self::from_core(other),
        }
    }
}

fn redact_credentials(text: &str) -> String {
    let mut out = text.to_owned();
    for prefix in ["xoxc-", "xoxd-", "xoxp-", "xoxb-"] {
        let mut offset = 0;
        while let Some(pos) = out[offset..].find(prefix).map(|i| i + offset) {
            let end = out[pos..]
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ',' | ';')
                })
                .map_or(out.len(), |i| pos + i);
            out.replace_range(pos..end, "[redacted]");
            offset = pos + "[redacted]".len();
        }
    }
    out
}

#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
pub struct ListChannelsArgs {
    #[serde(default)]
    #[schemars(description = "Include archived conversations (default false).")]
    pub archived: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
pub struct ReadChannelArgs {
    #[schemars(
        description = "Exact channel name (with or without #), DM person, or conversation ID."
    )]
    pub channel: String,
    #[schemars(description = "Maximum number of messages to return (1..=100, default 30).")]
    pub limit: Option<usize>,
    #[schemars(
        description = "Optional Slack timestamp (seconds.microseconds) inclusive upper bound (ts <= before)."
    )]
    pub before: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
pub struct ReadThreadArgs {
    #[schemars(
        description = "Exact channel name (with or without #), DM person, or conversation ID."
    )]
    pub channel: String,
    #[schemars(
        description = "Slack timestamp (seconds.microseconds) of the thread root or a reply."
    )]
    pub ts: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
pub struct SearchArgs {
    #[schemars(
        description = "Search query supporting words, phrases, exclusions, and Slack filters (from:, in:, before:, after:, on:, during:, has:link, has:file, is:thread)."
    )]
    pub query: String,
    #[schemars(description = "Maximum number of results to return (1..=50, default 20).")]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(crate = "rmcp::serde")]
pub struct ChannelPage {
    pub messages: Vec<views::Message>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(crate = "rmcp::serde")]
pub struct ThreadPage {
    pub messages: Vec<views::Message>,
}

pub fn resolve_team(store: &Store, requested: Option<&str>) -> Result<String, ToolError> {
    store
        .with_read(|conn| reads::default_team(conn, requested))
        .map_err(ToolError::from_core)
}

pub fn validate_read_channel(args: &ReadChannelArgs) -> Result<usize, ToolError> {
    let limit = args.limit.unwrap_or(DEFAULT_READ_CHANNEL_LIMIT);
    if limit == 0 || limit > MAX_READ_CHANNEL_LIMIT {
        return Err(ToolError::Validation(format!(
            "limit must be between 1 and {MAX_READ_CHANNEL_LIMIT}"
        )));
    }
    if let Some(before) = &args.before {
        if !references::valid_ts(before) {
            return Err(ToolError::Validation(
                "invalid before timestamp; expected Slack ts (seconds.microseconds)".into(),
            ));
        }
    }
    Ok(limit)
}

pub fn validate_read_thread(args: &ReadThreadArgs) -> Result<(), ToolError> {
    if !references::valid_ts(&args.ts) {
        return Err(ToolError::Validation(
            "invalid thread timestamp; expected Slack ts (seconds.microseconds)".into(),
        ));
    }
    Ok(())
}

pub fn validate_search(args: &SearchArgs) -> Result<usize, ToolError> {
    let limit = args.limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
    if limit == 0 || limit > MAX_SEARCH_LIMIT {
        return Err(ToolError::Validation(format!(
            "limit must be between 1 and {MAX_SEARCH_LIMIT}"
        )));
    }
    Ok(limit)
}

pub fn list_channels(
    store: &Store,
    team: &str,
    args: &ListChannelsArgs,
) -> Result<Vec<views::Conversation>, ToolError> {
    store
        .with_read(|conn| views::conversations(conn, team, args.archived))
        .map_err(ToolError::from_core)
}

pub fn read_channel(
    store: &Store,
    team: &str,
    args: &ReadChannelArgs,
) -> Result<ChannelPage, ToolError> {
    let limit = validate_read_channel(args)?;
    store
        .with_read(|conn| {
            let conv = match references::resolve(conn, team, &args.channel, Match::Exact)? {
                Resolution::Found(c) => *c,
                Resolution::NotFound => {
                    return Ok(Err(ToolError::NotFound("conversation not found".into())));
                }
                Resolution::Ambiguous(candidates) => {
                    return Err(flek_core::Error::Ambiguous { candidates });
                }
            };
            let window = Window {
                until: args.before.clone(),
                limit,
                ..Default::default()
            };
            let page = reads::history(conn, &conv.id, &window)?;
            Ok(Ok(ChannelPage {
                messages: page.messages,
                next_cursor: page.next_cursor,
            }))
        })
        .map_err(ToolError::from_core)?
}

pub fn read_thread(
    store: &Store,
    team: &str,
    args: &ReadThreadArgs,
) -> Result<ThreadPage, ToolError> {
    validate_read_thread(args)?;
    store
        .with_read(|conn| {
            let conv = match references::resolve(conn, team, &args.channel, Match::Exact)? {
                Resolution::Found(c) => *c,
                Resolution::NotFound => {
                    return Ok(Err(ToolError::NotFound("conversation not found".into())));
                }
                Resolution::Ambiguous(candidates) => {
                    return Err(flek_core::Error::Ambiguous { candidates });
                }
            };
            let messages = reads::thread(conn, &conv.id, &args.ts)?;
            Ok(Ok(ThreadPage { messages }))
        })
        .map_err(ToolError::from_core)?
}

pub async fn search(
    store: &Store,
    team: &str,
    args: &SearchArgs,
) -> Result<search::Page, ToolError> {
    let limit = validate_search(args)?;
    let options = search::Options {
        limit,
        ..Default::default()
    };
    let team_owned = team.to_owned();
    let query_owned = args.query.clone();
    let options_for_prepare = options.clone();
    let prepared = store
        .read(move |conn| search::prepare(conn, &team_owned, &query_owned, &options_for_prepare))
        .await
        .map_err(ToolError::from_search_core)?;
    search::run(store, team, prepared, &options, None, ("**", "**"))
        .await
        .map_err(ToolError::from_search_core)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flek_core::{
        api::{Conversation, Profile, TextValue, User},
        store::{
            directory,
            messages::{self, MessageRow},
        },
    };
    use rmcp::serde_json::json;

    fn fake_user(id: &str, team: &str, name: &str, display: &str) -> User {
        User {
            id: id.into(),
            team_id: Some(team.into()),
            name: name.into(),
            real_name: Some(display.into()),
            profile: Profile {
                display_name: display.into(),
                real_name: display.into(),
            },
            is_bot: false,
            deleted: false,
            raw: json!({"id": id, "name": name}),
        }
    }

    fn fake_channel(id: &str, name: &str, archived: bool) -> Conversation {
        Conversation {
            id: id.into(),
            name: Some(name.into()),
            is_im: false,
            is_mpim: false,
            is_private: false,
            is_group: false,
            is_archived: archived,
            user: None,
            created: Some(1700000000),
            topic: TextValue::default(),
            purpose: TextValue::default(),
            raw: json!({"id": id, "name": name, "is_channel": true}),
        }
    }

    fn fake_message(ts: &str, user_id: &str, text: &str) -> MessageRow {
        MessageRow {
            ts: ts.into(),
            user_id: Some(user_id.into()),
            text: text.into(),
            raw_json: json!({"ts": ts, "user": user_id, "text": text}).to_string(),
            ..Default::default()
        }
    }

    fn fixture() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .with_conn(|conn| {
                directory::upsert_team(
                    conn,
                    "T0FAKE",
                    "Fake Workspace",
                    "https://fake.slack.com/",
                    "U0FAKE1",
                )?;
                directory::upsert_users(
                    conn,
                    "T0FAKE",
                    &[
                        fake_user("U0FAKE1", "T0FAKE", "alice", "Alice Fake"),
                        fake_user("U0FAKE2", "T0FAKE", "bob", "Bob Fake"),
                    ],
                )?;
                let general = fake_channel("C0FAKEGEN", "general", false);
                let archived = fake_channel("C0FAKEARC", "old-notes", true);
                let non_member = fake_channel("C0FAKENON", "non-member", false);
                let dev_a = fake_channel("C0FAKEDEV1", "dev-alpha", false);
                let dev_b = fake_channel("C0FAKEDEV2", "dev-beta", false);
                directory::upsert_conversations(
                    conn,
                    "T0FAKE",
                    "U0FAKE1",
                    &[
                        general.clone(),
                        archived.clone(),
                        non_member,
                        dev_a.clone(),
                        dev_b.clone(),
                    ],
                )?;
                directory::replace_memberships(
                    conn,
                    "T0FAKE",
                    "U0FAKE1",
                    &[general, archived, dev_a, dev_b],
                )?;
                let mut root = fake_message("1700000002.000000", "U0FAKE1", "hello fake root");
                root.reply_count = 2;
                root.latest_reply = Some("1700000002.000200".into());
                let mut reply1 = fake_message("1700000002.000100", "U0FAKE2", "first fake reply");
                reply1.thread_ts = Some("1700000002.000000".into());
                let mut reply2 = fake_message("1700000002.000200", "U0FAKE1", "second fake reply");
                reply2.thread_ts = Some("1700000002.000000".into());
                let mut hidden = fake_message(
                    "1700000004.000000",
                    "U0FAKE2",
                    "secret-body-marker archived payload",
                );
                hidden.hidden_by_limit = true;
                messages::upsert_messages(
                    conn,
                    "C0FAKEGEN",
                    &[
                        fake_message("1700000001.000000", "U0FAKE1", "hello fake one"),
                        root,
                        reply1,
                        reply2,
                        fake_message("1700000003.000000", "U0FAKE2", "hello fake three"),
                        hidden,
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        store
    }

    #[test]
    fn resolve_team_handles_zero_one_and_many_teams() {
        let empty = Store::open_in_memory().unwrap();
        let err = resolve_team(&empty, None).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no stored team; run `flek auth import` and `flek sync`"
        );

        let store = fixture();
        assert_eq!(resolve_team(&store, None).unwrap(), "T0FAKE");

        store
            .with_conn(|conn| {
                directory::upsert_users(
                    conn,
                    "T0FAKE",
                    &[fake_user("U0EXT", "T0STUB", "ext", "External User")],
                )
            })
            .unwrap();
        assert_eq!(resolve_team(&store, None).unwrap(), "T0FAKE");

        store
            .with_conn(|conn| {
                directory::upsert_team(
                    conn,
                    "T0FAKE2",
                    "Second Fake",
                    "https://fake2.slack.com/",
                    "U0FAKE9",
                )
            })
            .unwrap();
        let err = resolve_team(&store, None).unwrap_err();
        assert!(err.to_string().contains("--team"), "{err}");
        assert_eq!(resolve_team(&store, Some("T0FAKE2")).unwrap(), "T0FAKE2");
    }

    #[test]
    fn list_channels_returns_only_member_channels_and_respects_archived() {
        let store = fixture();
        let active =
            list_channels(&store, "T0FAKE", &ListChannelsArgs { archived: false }).unwrap();
        let active_ids: Vec<&str> = active.iter().map(|c| c.id.as_str()).collect();
        assert!(active_ids.contains(&"C0FAKEGEN"));
        assert!(active_ids.contains(&"C0FAKEDEV1"));
        assert!(active_ids.contains(&"C0FAKEDEV2"));
        assert!(!active_ids.contains(&"C0FAKEARC"));
        assert!(!active_ids.contains(&"C0FAKENON"));
        assert!(active.iter().all(|c| c.is_member && !c.is_archived));

        let with_archived =
            list_channels(&store, "T0FAKE", &ListChannelsArgs { archived: true }).unwrap();
        let archived_ids: Vec<&str> = with_archived.iter().map(|c| c.id.as_str()).collect();
        assert!(archived_ids.contains(&"C0FAKEARC"));
        assert!(!archived_ids.contains(&"C0FAKENON"));
    }

    #[test]
    fn read_channel_unique_ambiguous_unknown_and_before() {
        let store = fixture();
        let page = read_channel(
            &store,
            "T0FAKE",
            &ReadChannelArgs {
                channel: "general".into(),
                limit: Some(2),
                before: None,
            },
        )
        .unwrap();
        assert_eq!(page.messages.len(), 2);
        assert!(page.next_cursor.is_some());
        assert_eq!(page.messages[0].ts, "1700000003.000000");
        assert_eq!(page.messages[1].ts, "1700000004.000000");

        let bounded = read_channel(
            &store,
            "T0FAKE",
            &ReadChannelArgs {
                channel: "#general".into(),
                limit: Some(10),
                before: Some("1700000002.000000".into()),
            },
        )
        .unwrap();
        let ts_list: Vec<&str> = bounded.messages.iter().map(|m| m.ts.as_str()).collect();
        assert_eq!(ts_list, vec!["1700000001.000000", "1700000002.000000"]);
        assert!(bounded.next_cursor.is_none());

        let ambiguous = read_channel(
            &store,
            "T0FAKE",
            &ReadChannelArgs {
                channel: "dev".into(),
                limit: None,
                before: None,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(ambiguous.contains("dev-alpha"), "{ambiguous}");
        assert!(ambiguous.contains("C0FAKEDEV1"), "{ambiguous}");
        assert!(ambiguous.contains("dev-beta"), "{ambiguous}");
        assert!(ambiguous.contains("C0FAKEDEV2"), "{ambiguous}");

        let unknown = read_channel(
            &store,
            "T0FAKE",
            &ReadChannelArgs {
                channel: "missing-channel-xyz".into(),
                limit: None,
                before: None,
            },
        )
        .unwrap_err();
        assert!(matches!(unknown, ToolError::NotFound(_)));
    }

    #[test]
    fn read_channel_rejects_out_of_bounds_limit_before_touching_database() {
        let empty = Store::open_in_memory().unwrap();
        empty
            .with_conn(|conn| {
                conn.execute_batch("DROP TABLE messages; DROP TABLE conversations;")?;
                Ok(())
            })
            .unwrap();
        for bad_limit in [0, 101] {
            let err = read_channel(
                &empty,
                "T0FAKE",
                &ReadChannelArgs {
                    channel: "general".into(),
                    limit: Some(bad_limit),
                    before: None,
                },
            )
            .unwrap_err();
            assert!(matches!(err, ToolError::Validation(_)), "{err}");
            assert!(err.to_string().contains("100"), "{err}");
        }
        let bad_before = read_channel(
            &empty,
            "T0FAKE",
            &ReadChannelArgs {
                channel: "general".into(),
                limit: Some(10),
                before: Some("not-a-ts".into()),
            },
        )
        .unwrap_err();
        assert!(
            matches!(bad_before, ToolError::Validation(_)),
            "{bad_before}"
        );
    }

    #[test]
    fn read_thread_returns_replies_and_rejects_invalid_ts() {
        let store = fixture();
        let thread = read_thread(
            &store,
            "T0FAKE",
            &ReadThreadArgs {
                channel: "general".into(),
                ts: "1700000002.000000".into(),
            },
        )
        .unwrap();
        let texts: Vec<&str> = thread.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["hello fake root", "first fake reply", "second fake reply"]
        );

        let err = read_thread(
            &store,
            "T0FAKE",
            &ReadThreadArgs {
                channel: "general".into(),
                ts: "invalid-ts-token".into(),
            },
        )
        .unwrap_err();
        assert!(matches!(err, ToolError::Validation(_)), "{err}");
    }

    #[tokio::test]
    async fn search_returns_fts_hits_rejects_limit_and_stays_offline() {
        let store = fixture();
        let page = search(
            &store,
            "T0FAKE",
            &SearchArgs {
                query: "archived".into(),
                limit: Some(10),
            },
        )
        .await
        .unwrap();
        assert!(!page.remote.searched);
        assert_eq!(page.results.len(), 1);
        assert_eq!(page.results[0].result.message.ts, "1700000004.000000");
        assert!(page.results[0].result.message.hidden_by_limit);
        assert!(page.results[0].result.snippet.contains("**archived**"));

        let empty = Store::open_in_memory().unwrap();
        empty
            .with_conn(|conn| {
                conn.execute_batch("DROP TABLE messages; DROP TABLE conversations;")?;
                Ok(())
            })
            .unwrap();
        for bad_limit in [0, 51] {
            let err = search(
                &empty,
                "T0FAKE",
                &SearchArgs {
                    query: "hello".into(),
                    limit: Some(bad_limit),
                },
            )
            .await
            .err()
            .expect("out-of-range search limit must fail");
            assert!(matches!(err, ToolError::Validation(_)), "{err}");
            assert!(err.to_string().contains("50"), "{err}");
        }
    }

    #[tokio::test]
    async fn error_text_never_contains_raw_query_or_message_body() {
        let store = fixture();
        let body_marker = "secret-body-marker";
        let raw_channel = "raw-channel-query-991";
        let err = read_channel(
            &store,
            "T0FAKE",
            &ReadChannelArgs {
                channel: raw_channel.into(),
                limit: None,
                before: None,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(!err.contains(raw_channel), "{err}");
        assert!(!err.contains(body_marker), "{err}");

        let raw_ts = "raw-ts-query-992";
        let err = read_thread(
            &store,
            "T0FAKE",
            &ReadThreadArgs {
                channel: "general".into(),
                ts: raw_ts.into(),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(!err.contains(raw_ts), "{err}");
        assert!(!err.contains(body_marker), "{err}");

        for raw_query in [
            "in:raw-missing-chan-993",
            "from:raw-missing-user-994",
            "has:raw-bad-filter-995",
            "is:raw-bad-is-996",
            "before:raw-bad-date-997",
            "-raw-only-excluded-998",
        ] {
            let err = search(
                &store,
                "T0FAKE",
                &SearchArgs {
                    query: raw_query.into(),
                    limit: Some(10),
                },
            )
            .await
            .err()
            .expect("invalid search query must fail")
            .to_string();
            let marker = raw_query
                .split_once(':')
                .map_or(raw_query.trim_start_matches('-'), |(_, v)| v);
            assert!(!err.contains(raw_query), "{raw_query} -> {err}");
            assert!(!err.contains(marker), "{raw_query} -> {err}");
            assert!(!err.contains(body_marker), "{raw_query} -> {err}");
        }
    }
}
