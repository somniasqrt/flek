use crate::confirm::{ConfirmRequest, Confirmer, Decision};
use flek_core::{
    agent::{ActionLog, AgentConfig},
    reads::{self, Window},
    references::{self, Match, Resolution},
    search,
    store::{directory, Store},
    views,
    writes::{MessageInput, PreparedWrite, WriteReceipt, WriteSession},
};
use rmcp::{
    schemars::JsonSchema,
    serde::{Deserialize, Serialize},
};
use std::{future::Future, path::PathBuf, sync::Arc};
use thiserror::Error;

pub const DEFAULT_READ_CHANNEL_LIMIT: usize = 30;
pub const MAX_READ_CHANNEL_LIMIT: usize = 100;
pub const DEFAULT_SEARCH_LIMIT: usize = 20;
pub const MAX_SEARCH_LIMIT: usize = 50;
pub const MAX_SEND_TEXT_CHARS: usize = 4000;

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
    Confirmation(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    RateLimited(String),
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
            flek_core::Error::ArchivedMessage => Self::Forbidden(err.to_string()),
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

    pub(crate) fn from_send_core(err: flek_core::Error) -> Self {
        match err {
            flek_core::Error::Forbidden => {
                Self::Forbidden("message not sent: forbidden by policy".into())
            }
            flek_core::Error::ArchivedMessage => Self::Forbidden(err.to_string()),
            flek_core::Error::Slack { ref code, .. }
                if code == "rate_limited" || code == "ratelimited" =>
            {
                Self::RateLimited("message not sent: rate limit exceeded".into())
            }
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

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(crate = "rmcp::serde")]
#[schemars(crate = "rmcp::schemars")]
pub struct SendMessageArgs {
    #[schemars(
        description = "Exact channel name (with or without #), DM person, or conversation ID."
    )]
    pub channel: String,
    #[schemars(description = "Message text to send (non-empty, at most 4000 characters).")]
    pub text: String,
    #[schemars(
        description = "Optional Slack timestamp (seconds.microseconds) of the thread root to reply to."
    )]
    pub thread_ts: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(crate = "rmcp::serde")]
pub struct SendMessageResult {
    pub ts: String,
    pub permalink: Option<String>,
}

pub struct SendRuntime {
    pub agent_config_path: PathBuf,
    pub agent_log_path: PathBuf,
    pub confirmer: Arc<dyn Confirmer>,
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

pub fn validate_send_message(args: &SendMessageArgs) -> Result<(), ToolError> {
    if args.text.trim().is_empty() {
        return Err(ToolError::Validation(
            "message text must not be empty".into(),
        ));
    }
    if args.text.chars().count() > MAX_SEND_TEXT_CHARS {
        return Err(ToolError::Validation(format!(
            "message text must be at most {MAX_SEND_TEXT_CHARS} characters"
        )));
    }
    if let Some(thread_ts) = &args.thread_ts {
        if !references::valid_ts(thread_ts) {
            return Err(ToolError::Validation(
                "invalid thread_ts; expected Slack ts (seconds.microseconds)".into(),
            ));
        }
    }
    Ok(())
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

fn format_destination_label(kind: &str, label: &str) -> String {
    if matches!(kind, "public_channel" | "private_channel") && !label.starts_with('#') {
        format!("#{label}")
    } else {
        label.to_owned()
    }
}

fn format_team_label(team_id: &str, team_name: Option<&str>) -> String {
    match team_name
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != team_id)
    {
        Some(name) => format!("{name} ({team_id})"),
        None => team_id.to_owned(),
    }
}

pub async fn send_message<F, Fut>(
    store: &Store,
    team: &str,
    args: &SendMessageArgs,
    runtime: &SendRuntime,
    resolve_session: F,
) -> Result<SendMessageResult, ToolError>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = flek_core::Result<WriteSession>>,
{
    send_message_with(
        store,
        team,
        args,
        runtime,
        resolve_session,
        |prepared, session| async move {
            prepared
                .execute(&session.client, store, &session.user_id)
                .await
        },
    )
    .await
}

pub(crate) async fn send_message_with<F, Fut, E, EFut>(
    store: &Store,
    team: &str,
    args: &SendMessageArgs,
    runtime: &SendRuntime,
    resolve_session: F,
    execute: E,
) -> Result<SendMessageResult, ToolError>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = flek_core::Result<WriteSession>>,
    E: FnOnce(PreparedWrite, WriteSession) -> EFut,
    EFut: Future<Output = flek_core::Result<WriteReceipt>>,
{
    validate_send_message(args)?;

    let store_for_prepare = store.clone();
    let team_owned = team.to_owned();
    let channel_query = args.channel.clone();
    let text_owned = args.text.clone();
    let thread_ts_owned = args.thread_ts.clone();
    let config_path = runtime.agent_config_path.clone();

    let (config, prepared, confirm_request) = tokio::task::spawn_blocking(move || {
        store_for_prepare
            .with_read(|conn| {
                let conv =
                    match references::resolve(conn, &team_owned, &channel_query, Match::Exact)? {
                        Resolution::Found(c) => *c,
                        Resolution::NotFound => {
                            return Ok(Err(ToolError::NotFound("conversation not found".into())));
                        }
                        Resolution::Ambiguous(candidates) => {
                            return Err(flek_core::Error::Ambiguous { candidates });
                        }
                    };
                let config = match AgentConfig::load(&config_path) {
                    Ok(cfg) => cfg,
                    Err(err) => return Ok(Err(ToolError::from_send_core(err))),
                };
                let input = MessageInput {
                    text: text_owned,
                    blocks: None,
                    thread_ts: thread_ts_owned.clone(),
                    broadcast: false,
                    post_at: None,
                };
                let prepared =
                    match PreparedWrite::message(conn, &team_owned, &conv.id, input, &config) {
                        Ok(p) => p,
                        Err(err) => return Ok(Err(ToolError::from_send_core(err))),
                    };
                let exact_text = match prepared.request.params.get("text") {
                    Some(text) => text.clone(),
                    None => {
                        return Ok(Err(ToolError::Storage(
                            "prepared message missing text".into(),
                        )));
                    }
                };
                let team_name =
                    directory::stored_identity(conn, &team_owned)?.map(|identity| identity.team);
                let confirm_request = ConfirmRequest {
                    destination_label: format_destination_label(&conv.kind, &conv.label),
                    team: format_team_label(&team_owned, team_name.as_deref()),
                    text: exact_text,
                    thread_ts: thread_ts_owned,
                };
                Ok(Ok((config, prepared, confirm_request)))
            })
            .map_err(ToolError::from_send_core)?
    })
    .await
    .map_err(|_| ToolError::Storage("database task failed".into()))??;

    let confirmer = runtime.confirmer.clone();
    let decision = tokio::task::spawn_blocking(move || confirmer.confirm(&confirm_request))
        .await
        .map_err(|_| {
            ToolError::Confirmation("message not sent: confirmation dialog task failed".into())
        })?
        .map_err(|err| ToolError::Confirmation(err.to_string()))?;

    match decision {
        Decision::Send => {}
        Decision::Cancel => {
            return Err(ToolError::Confirmation(
                "message not sent: confirmation declined".into(),
            ));
        }
        Decision::Timeout => {
            return Err(ToolError::Confirmation(
                "message not sent: no confirmation within 60 seconds".into(),
            ));
        }
    }

    let log = ActionLog::new(runtime.agent_log_path.clone());
    let action = prepared.action.clone();
    let team_id = action.team_id.clone();
    let receipt = flek_core::writes::guarded_confirmed(
        &log,
        &config,
        &action,
        move || resolve_session(team_id),
        move |session| execute(prepared, session),
    )
    .await
    .map_err(ToolError::from_send_core)?;

    let ts = receipt
        .ts
        .ok_or_else(|| ToolError::Storage("send accepted without a timestamp".into()))?;
    Ok(SendMessageResult {
        ts,
        permalink: receipt.permalink,
    })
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

    struct FakeConfirmer {
        outcome: Result<Decision, crate::confirm::ConfirmError>,
        calls: std::sync::Mutex<Vec<ConfirmRequest>>,
    }

    impl FakeConfirmer {
        fn new(outcome: Result<Decision, crate::confirm::ConfirmError>) -> Arc<Self> {
            Arc::new(Self {
                outcome,
                calls: std::sync::Mutex::new(Vec::new()),
            })
        }

        fn calls(&self) -> Vec<ConfirmRequest> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Confirmer for FakeConfirmer {
        fn confirm(
            &self,
            request: &ConfirmRequest,
        ) -> Result<Decision, crate::confirm::ConfirmError> {
            self.calls.lock().unwrap().push(request.clone());
            self.outcome.clone()
        }
    }

    fn fake_session(team_id: &str) -> WriteSession {
        WriteSession {
            client: flek_core::api::Client::with_base_url(
                flek_core::Secret::new("xoxc-fake-token"),
                flek_core::Secret::new("xoxd-fake-cookie"),
                "http://127.0.0.1:9",
            )
            .unwrap()
            .without_pacing(),
            team_id: team_id.into(),
            user_id: "U0FAKE1".into(),
        }
    }

    fn send_runtime(dir: &tempfile::TempDir, confirmer: Arc<dyn Confirmer>) -> SendRuntime {
        SendRuntime {
            agent_config_path: dir.path().join("agent.toml"),
            agent_log_path: dir.path().join("agent-actions.db"),
            confirmer,
        }
    }

    #[tokio::test]
    async fn send_message_declined_dialog_skips_session_rate_limit_and_audit() {
        let store = fixture();
        let dir = tempfile::tempdir().unwrap();
        let confirmer = FakeConfirmer::new(Ok(Decision::Cancel));
        let runtime = send_runtime(&dir, confirmer.clone());
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let session_calls_clone = session_calls.clone();
        let execute_calls_clone = execute_calls.clone();

        let err = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "general".into(),
                text: "hi @bob".into(),
                thread_ts: None,
            },
            &runtime,
            move |team| async move {
                session_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(fake_session(&team))
            },
            move |_prepared, _session| async move {
                execute_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(WriteReceipt::default())
            },
        )
        .await
        .unwrap_err();

        assert!(matches!(err, ToolError::Confirmation(_)), "{err}");
        assert_eq!(err.to_string(), "message not sent: confirmation declined");
        let calls = confirmer.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].destination_label, "#general");
        assert_eq!(calls[0].team, "Fake Workspace (T0FAKE)");
        assert_eq!(calls[0].text, "hi <@U0FAKE2>");
        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!runtime.agent_log_path.exists());
        assert!(ActionLog::new(&runtime.agent_log_path)
            .entries(10)
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn send_message_timeout_dialog_skips_session_rate_limit_and_audit() {
        let store = fixture();
        let dir = tempfile::tempdir().unwrap();
        let confirmer = FakeConfirmer::new(Ok(Decision::Timeout));
        let runtime = send_runtime(&dir, confirmer.clone());
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let session_calls_clone = session_calls.clone();
        let execute_calls_clone = execute_calls.clone();

        let err = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "#general".into(),
                text: "timeout test".into(),
                thread_ts: None,
            },
            &runtime,
            move |team| async move {
                session_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(fake_session(&team))
            },
            move |_prepared, _session| async move {
                execute_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(WriteReceipt::default())
            },
        )
        .await
        .unwrap_err();

        assert!(matches!(err, ToolError::Confirmation(_)), "{err}");
        assert_eq!(
            err.to_string(),
            "message not sent: no confirmation within 60 seconds"
        );
        assert_eq!(confirmer.calls().len(), 1);
        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!runtime.agent_log_path.exists());
        assert!(ActionLog::new(&runtime.agent_log_path)
            .entries(10)
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn send_message_confirmed_with_policy_absent_resolves_session_once_and_executes() {
        let store = fixture();
        let dir = tempfile::tempdir().unwrap();
        let confirmer = FakeConfirmer::new(Ok(Decision::Send));
        let runtime = send_runtime(&dir, confirmer.clone());
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen_team = Arc::new(std::sync::Mutex::new(None));
        let seen_prepared = Arc::new(std::sync::Mutex::new(None));
        let session_calls_clone = session_calls.clone();
        let execute_calls_clone = execute_calls.clone();
        let seen_team_clone = seen_team.clone();
        let seen_prepared_clone = seen_prepared.clone();

        let result = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "general".into(),
                text: "hello @bob".into(),
                thread_ts: Some("1700000002.000000".into()),
            },
            &runtime,
            move |team| async move {
                session_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                *seen_team_clone.lock().unwrap() = Some(team.clone());
                Ok(fake_session(&team))
            },
            move |prepared, session| async move {
                execute_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                assert_eq!(session.team_id, "T0FAKE");
                *seen_prepared_clone.lock().unwrap() = Some((
                    prepared.request.method.clone(),
                    prepared.request.params.clone(),
                ));
                Ok(WriteReceipt {
                    action: "send".into(),
                    channel: Some("C0FAKEGEN".into()),
                    ts: Some("1700000999.000001".into()),
                    permalink: Some(
                        "https://fake.slack.com/archives/C0FAKEGEN/p1700000999000001".into(),
                    ),
                    ..Default::default()
                })
            },
        )
        .await
        .unwrap();

        assert_eq!(result.ts, "1700000999.000001");
        assert_eq!(
            result.permalink.as_deref(),
            Some("https://fake.slack.com/archives/C0FAKEGEN/p1700000999000001")
        );
        assert_eq!(confirmer.calls().len(), 1);
        assert_eq!(confirmer.calls()[0].text, "hello <@U0FAKE2>");
        assert_eq!(
            confirmer.calls()[0].thread_ts.as_deref(),
            Some("1700000002.000000")
        );
        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(seen_team.lock().unwrap().as_deref(), Some("T0FAKE"));
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let (method, params) = seen_prepared.lock().unwrap().clone().unwrap();
        assert_eq!(method, "chat.postMessage");
        assert_eq!(params.get("channel").map(String::as_str), Some("C0FAKEGEN"));
        assert_eq!(
            params.get("text").map(String::as_str),
            Some("hello <@U0FAKE2>")
        );
        assert_eq!(
            params.get("thread_ts").map(String::as_str),
            Some("1700000002.000000")
        );
        let entries = ActionLog::new(&runtime.agent_log_path).entries(10).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].team_id, "T0FAKE");
        assert_eq!(entries[0].action, "send");
        assert_eq!(entries[0].targets, vec!["C0FAKEGEN"]);
        assert_eq!(entries[0].outcome, "accepted");

        std::fs::write(&runtime.agent_config_path, "signature = \"via mcp\"\n").unwrap();
        let sig_confirmer = FakeConfirmer::new(Ok(Decision::Send));
        let sig_runtime = SendRuntime {
            confirmer: sig_confirmer.clone(),
            ..runtime
        };
        let sig_result = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "general".into(),
                text: "signed hello".into(),
                thread_ts: None,
            },
            &sig_runtime,
            |team| async move { Ok(fake_session(&team)) },
            |prepared, _session| async move {
                assert_eq!(
                    prepared.request.params.get("text").map(String::as_str),
                    Some("signed hello\n\nvia mcp")
                );
                Ok(WriteReceipt {
                    action: "send".into(),
                    channel: Some("C0FAKEGEN".into()),
                    ts: Some("1700000999.000002".into()),
                    permalink: None,
                    ..Default::default()
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(sig_result.ts, "1700000999.000002");
        assert_eq!(sig_confirmer.calls()[0].text, "signed hello\n\nvia mcp");
    }

    #[tokio::test]
    async fn send_message_allow_rule_for_another_channel_refuses_after_confirmation() {
        let store = fixture();
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("agent.toml");
        std::fs::write(
            &config_path,
            "[[allow]]\nteam = \"T0FAKE\"\nchannels = [\"C0FAKEDEV1\"]\nactions = [\"send\"]\n",
        )
        .unwrap();
        let confirmer = FakeConfirmer::new(Ok(Decision::Send));
        let runtime = send_runtime(&dir, confirmer.clone());
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let session_calls_clone = session_calls.clone();
        let execute_calls_clone = execute_calls.clone();

        let err = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "general".into(),
                text: "blocked by policy".into(),
                thread_ts: None,
            },
            &runtime,
            move |team| async move {
                session_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(fake_session(&team))
            },
            move |_prepared, _session| async move {
                execute_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(WriteReceipt::default())
            },
        )
        .await
        .unwrap_err();

        assert!(matches!(err, ToolError::Forbidden(_)), "{err}");
        assert_eq!(confirmer.calls().len(), 1);
        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(ActionLog::new(&runtime.agent_log_path)
            .entries(10)
            .unwrap()
            .is_empty());

        let allowed = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "dev-alpha".into(),
                text: "allowed by policy".into(),
                thread_ts: None,
            },
            &runtime,
            |team| async move { Ok(fake_session(&team)) },
            |_prepared, _session| async move {
                Ok(WriteReceipt {
                    action: "send".into(),
                    channel: Some("C0FAKEDEV1".into()),
                    ts: Some("1700000999.000010".into()),
                    permalink: None,
                    ..Default::default()
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(allowed.ts, "1700000999.000010");
    }

    #[tokio::test]
    async fn send_message_rejects_empty_and_overlong_text_before_dialog() {
        let store = fixture();
        let dir = tempfile::tempdir().unwrap();
        let confirmer = FakeConfirmer::new(Ok(Decision::Send));
        let runtime = send_runtime(&dir, confirmer.clone());
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        for (text, thread_ts) in [
            (String::new(), None),
            ("   \n\t  ".into(), None),
            ("a".repeat(MAX_SEND_TEXT_CHARS + 1), None),
            ("я".repeat(MAX_SEND_TEXT_CHARS + 1), None),
            ("ok".into(), Some("bad-ts".into())),
        ] {
            let s_calls = session_calls.clone();
            let e_calls = execute_calls.clone();
            let err = send_message_with(
                &store,
                "T0FAKE",
                &SendMessageArgs {
                    channel: "general".into(),
                    text,
                    thread_ts,
                },
                &runtime,
                move |team| async move {
                    s_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(fake_session(&team))
                },
                move |_prepared, _session| async move {
                    e_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(WriteReceipt::default())
                },
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::Validation(_)), "{err}");
        }

        assert!(confirmer.calls().is_empty());
        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!runtime.agent_log_path.exists());

        let exact_limit_confirmer = FakeConfirmer::new(Ok(Decision::Cancel));
        let exact_runtime = send_runtime(&dir, exact_limit_confirmer.clone());
        let err = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "general".into(),
                text: "a".repeat(MAX_SEND_TEXT_CHARS),
                thread_ts: None,
            },
            &exact_runtime,
            |team| async move { Ok(fake_session(&team)) },
            |_prepared, _session| async move { Ok(WriteReceipt::default()) },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::Confirmation(_)), "{err}");
        assert_eq!(exact_limit_confirmer.calls().len(), 1);
    }

    #[tokio::test]
    async fn send_message_rejects_ambiguous_or_unknown_channel_before_dialog() {
        let store = fixture();
        let dir = tempfile::tempdir().unwrap();
        let confirmer = FakeConfirmer::new(Ok(Decision::Send));
        let runtime = send_runtime(&dir, confirmer.clone());
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        for channel in ["dev", "gen"] {
            let s_calls = session_calls.clone();
            let e_calls = execute_calls.clone();
            let err = send_message_with(
                &store,
                "T0FAKE",
                &SendMessageArgs {
                    channel: channel.into(),
                    text: "hello".into(),
                    thread_ts: None,
                },
                &runtime,
                move |team| async move {
                    s_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(fake_session(&team))
                },
                move |_prepared, _session| async move {
                    e_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(WriteReceipt::default())
                },
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::Ambiguous(_)), "{channel}: {err}");
        }

        let s_calls = session_calls.clone();
        let e_calls = execute_calls.clone();
        let unknown = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "missing-channel-999".into(),
                text: "secret-text-999".into(),
                thread_ts: None,
            },
            &runtime,
            move |team| async move {
                s_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(fake_session(&team))
            },
            move |_prepared, _session| async move {
                e_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(WriteReceipt::default())
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(unknown, ToolError::NotFound(_)), "{unknown}");
        assert!(!unknown.to_string().contains("missing-channel-999"));
        assert!(!unknown.to_string().contains("secret-text-999"));

        assert!(confirmer.calls().is_empty());
        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!runtime.agent_log_path.exists());
    }

    #[tokio::test]
    async fn send_message_fails_closed_on_non_macos_and_dialog_errors() {
        let store = fixture();
        let dir = tempfile::tempdir().unwrap();
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let non_macos_runtime = send_runtime(
            &dir,
            Arc::new(crate::confirm::MacDialog::for_platform(false)),
        );
        let s_calls = session_calls.clone();
        let e_calls = execute_calls.clone();
        let err = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "general".into(),
                text: "hello".into(),
                thread_ts: None,
            },
            &non_macos_runtime,
            move |team| async move {
                s_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(fake_session(&team))
            },
            move |_prepared, _session| async move {
                e_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(WriteReceipt::default())
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::Confirmation(_)), "{err}");
        assert!(err.to_string().contains("macOS"), "{err}");

        for dialog_err in [
            crate::confirm::ConfirmError::OsascriptMissing,
            crate::confirm::ConfirmError::NonZeroExit,
            crate::confirm::ConfirmError::UnexpectedOutput,
        ] {
            let confirmer = FakeConfirmer::new(Err(dialog_err));
            let runtime = send_runtime(&dir, confirmer);
            let s_calls = session_calls.clone();
            let e_calls = execute_calls.clone();
            let err = send_message_with(
                &store,
                "T0FAKE",
                &SendMessageArgs {
                    channel: "general".into(),
                    text: "hello".into(),
                    thread_ts: None,
                },
                &runtime,
                move |team| async move {
                    s_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(fake_session(&team))
                },
                move |_prepared, _session| async move {
                    e_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(WriteReceipt::default())
                },
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::Confirmation(_)), "{err}");
        }

        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!non_macos_runtime.agent_log_path.exists());
    }

    #[tokio::test]
    async fn send_message_refuses_archived_thread_root_before_dialog() {
        let store = fixture();
        store
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE teams SET history_floor_ts = '1700200000.000000' WHERE id = 'T0FAKE'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let confirmer = FakeConfirmer::new(Ok(Decision::Send));
        let runtime = send_runtime(&dir, confirmer.clone());
        let session_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let execute_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let s_calls = session_calls.clone();
        let e_calls = execute_calls.clone();

        let err = send_message_with(
            &store,
            "T0FAKE",
            &SendMessageArgs {
                channel: "general".into(),
                text: "fake text".into(),
                thread_ts: Some("1700000002.000000".into()),
            },
            &runtime,
            move |team| async move {
                s_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(fake_session(&team))
            },
            move |_prepared, _session| async move {
                e_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(WriteReceipt::default())
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::Forbidden(_)), "{err}");
        assert_eq!(
            err.to_string(),
            "message is in the archive; Slack no longer returns it, so it cannot be changed"
        );
        assert!(confirmer.calls().is_empty());
        assert_eq!(session_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(execute_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!runtime.agent_log_path.exists());
    }
}
