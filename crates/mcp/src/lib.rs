pub mod confirm;
pub mod tools;

use flek_core::{auth, store::Store, writes::WriteSession};
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    service::{QuitReason, ServerInitializeError},
    tool, tool_handler, tool_router,
    transport::stdio,
    ServerHandler, ServiceExt,
};
use std::{path::PathBuf, sync::Arc};
use thiserror::Error;

#[derive(Debug, Default, Clone)]
pub struct ServeOptions {
    pub db: Option<PathBuf>,
    pub team: Option<String>,
    pub agent_config: Option<PathBuf>,
    pub agent_log: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Core(#[from] flek_core::Error),
    #[error(transparent)]
    Initialize(#[from] Box<ServerInitializeError>),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
}

#[derive(Clone)]
struct FlekServer {
    store: Store,
    team: Option<String>,
    agent_config: Option<PathBuf>,
    agent_log: Option<PathBuf>,
    confirmer: Arc<dyn confirm::Confirmer>,
    tool_router: ToolRouter<Self>,
}

impl FlekServer {
    fn new(
        store: Store,
        team: Option<String>,
        agent_config: Option<PathBuf>,
        agent_log: Option<PathBuf>,
        confirmer: Arc<dyn confirm::Confirmer>,
    ) -> Self {
        Self {
            store,
            team,
            agent_config,
            agent_log,
            confirmer,
            tool_router: Self::tool_router(),
        }
    }
}

fn json_result<T: rmcp::serde::Serialize>(value: &T) -> CallToolResult {
    match rmcp::serde_json::to_string(value) {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(_) => CallToolResult::error(vec![ContentBlock::text(
            "failed to serialize tool response",
        )]),
    }
}

fn tool_error(err: tools::ToolError) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(err.to_string())])
}

#[tool_router]
impl FlekServer {
    #[tool(
        name = "list_channels",
        description = "Read-only local tool listing Slack channels and DMs the user is a member of from the local Flek archive, where messages hidden by Slack's free-plan limit can still appear.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_channels(
        &self,
        Parameters(args): Parameters<tools::ListChannelsArgs>,
    ) -> CallToolResult {
        let store = self.store.clone();
        let requested_team = self.team.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let team = tools::resolve_team(&store, requested_team.as_deref())?;
            tools::list_channels(&store, &team, &args)
        })
        .await;
        match outcome {
            Ok(Ok(channels)) => json_result(&channels),
            Ok(Err(err)) => tool_error(err),
            Err(_) => CallToolResult::error(vec![ContentBlock::text("database task failed")]),
        }
    }

    #[tool(
        name = "read_channel",
        description = "Read-only local tool returning messages from a Slack channel or DM in the local Flek archive, including messages hidden by Slack's free-plan limit. Limit is 1..=100 (default 30). Optional before is a Slack timestamp (seconds.microseconds) acting as an inclusive upper bound (ts <= before). Returns messages and next_cursor when older messages exist.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn read_channel(
        &self,
        Parameters(args): Parameters<tools::ReadChannelArgs>,
    ) -> CallToolResult {
        if let Err(err) = tools::validate_read_channel(&args) {
            return tool_error(err);
        }
        let store = self.store.clone();
        let requested_team = self.team.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let team = tools::resolve_team(&store, requested_team.as_deref())?;
            tools::read_channel(&store, &team, &args)
        })
        .await;
        match outcome {
            Ok(Ok(page)) => json_result(&page),
            Ok(Err(err)) => tool_error(err),
            Err(_) => CallToolResult::error(vec![ContentBlock::text("database task failed")]),
        }
    }

    #[tool(
        name = "read_thread",
        description = "Read-only local tool returning a Slack thread (root and stored replies) from the local Flek archive, including messages hidden by Slack's free-plan limit. Requires an exact channel reference and a Slack timestamp (seconds.microseconds) for the thread root or a reply.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn read_thread(
        &self,
        Parameters(args): Parameters<tools::ReadThreadArgs>,
    ) -> CallToolResult {
        if let Err(err) = tools::validate_read_thread(&args) {
            return tool_error(err);
        }
        let store = self.store.clone();
        let requested_team = self.team.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let team = tools::resolve_team(&store, requested_team.as_deref())?;
            tools::read_thread(&store, &team, &args)
        })
        .await;
        match outcome {
            Ok(Ok(thread)) => json_result(&thread),
            Ok(Err(err)) => tool_error(err),
            Err(_) => CallToolResult::error(vec![ContentBlock::text("database task failed")]),
        }
    }

    #[tool(
        name = "search",
        description = "Read-only local full-text search over the local Flek archive, including messages hidden by Slack's free-plan limit. Strictly offline; no network or credentials are used. Limit is 1..=50 (default 20).",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn search(&self, Parameters(args): Parameters<tools::SearchArgs>) -> CallToolResult {
        if let Err(err) = tools::validate_search(&args) {
            return tool_error(err);
        }
        let store = self.store.clone();
        let requested_team = self.team.clone();
        let team = match tokio::task::spawn_blocking(move || {
            tools::resolve_team(&store, requested_team.as_deref())
        })
        .await
        {
            Ok(Ok(team)) => team,
            Ok(Err(err)) => return tool_error(err),
            Err(_) => {
                return CallToolResult::error(vec![ContentBlock::text("database task failed")])
            }
        };
        match tools::search(&self.store, &team, &args).await {
            Ok(page) => json_result(&page),
            Err(err) => tool_error(err),
        }
    }

    #[tool(
        name = "send_message",
        description = "Sends a Slack message as the user after the user confirms in a native dialog; the dialog shows the exact text.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn send_message(
        &self,
        Parameters(args): Parameters<tools::SendMessageArgs>,
    ) -> CallToolResult {
        if let Err(err) = tools::validate_send_message(&args) {
            return tool_error(err);
        }
        let store = self.store.clone();
        let requested_team = self.team.clone();
        let team = match tokio::task::spawn_blocking(move || {
            tools::resolve_team(&store, requested_team.as_deref())
        })
        .await
        {
            Ok(Ok(team)) => team,
            Ok(Err(err)) => return tool_error(err),
            Err(_) => {
                return CallToolResult::error(vec![ContentBlock::text("database task failed")])
            }
        };
        let agent_config_path = match self
            .agent_config
            .clone()
            .map(Ok)
            .unwrap_or_else(flek_core::agent::default_config_path)
        {
            Ok(path) => path,
            Err(err) => return tool_error(tools::ToolError::from_send_core(err)),
        };
        let agent_log_path = match self
            .agent_log
            .clone()
            .map(Ok)
            .unwrap_or_else(flek_core::agent::default_log_path)
        {
            Ok(path) => path,
            Err(err) => return tool_error(tools::ToolError::from_send_core(err)),
        };
        let runtime = tools::SendRuntime {
            agent_config_path,
            agent_log_path,
            confirmer: self.confirmer.clone(),
        };
        match tools::send_message(&self.store, &team, &args, &runtime, |team_id| async move {
            let creds = auth::CredentialStore::keychain();
            let session = auth::resolve_session(&creds, Some(&team_id)).await?;
            Ok(WriteSession {
                client: session.client()?,
                team_id: session.identity.team_id.clone(),
                user_id: session.identity.user_id.clone(),
            })
        })
        .await
        {
            Ok(sent) => json_result(&sent),
            Err(err) => tool_error(err),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for FlekServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("flek", env!("CARGO_PKG_VERSION")))
    }
}

pub async fn serve(options: ServeOptions) -> Result<(), Error> {
    let path = match options.db {
        Some(path) => path,
        None => flek_core::store::default_path()?,
    };
    let store = Store::open(&path)?;
    let service = FlekServer::new(
        store,
        options.team,
        options.agent_config,
        options.agent_log,
        Arc::new(confirm::MacDialog::new()),
    )
    .serve(stdio())
    .await
    .map_err(Box::new)?;
    match service.waiting().await? {
        QuitReason::JoinError(err) => Err(Error::Join(err)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::ProtocolVersion;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn server_info_advertises_flek_and_tools_capability() {
        let store = Store::open_in_memory().unwrap();
        let info = FlekServer::new(
            store,
            None,
            None,
            None,
            Arc::new(confirm::MacDialog::for_platform(false)),
        )
        .get_info();
        assert_eq!(info.server_info.name, "flek");
        assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
        assert!(info.capabilities.tools.is_some());
    }

    #[tokio::test]
    async fn server_handles_initialize_and_lists_five_tools() {
        let store = Store::open_in_memory().unwrap();
        let (server_io, client_io) = tokio::io::duplex(16384);
        let server = tokio::spawn(async move {
            let service = FlekServer::new(
                store,
                None,
                None,
                None,
                Arc::new(confirm::MacDialog::for_platform(false)),
            )
            .serve(server_io)
            .await?;
            let quit = service.waiting().await.expect("server task panicked");
            Ok::<_, ServerInitializeError>(quit)
        });

        let (read_half, mut write_half) = tokio::io::split(client_io);
        let mut lines = BufReader::new(read_half).lines();

        let init = rmcp::serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": ProtocolVersion::LATEST_WITH_INITIALIZE.as_str(),
                "capabilities": {},
                "clientInfo": {
                    "name": "test",
                    "version": "0.1.0"
                }
            }
        });
        write_half
            .write_all(format!("{init}\n").as_bytes())
            .await
            .unwrap();
        write_half.flush().await.unwrap();

        let init_line = lines.next_line().await.unwrap().unwrap();
        let init_resp: rmcp::serde_json::Value = rmcp::serde_json::from_str(&init_line).unwrap();
        assert_eq!(init_resp["jsonrpc"], "2.0");
        assert_eq!(init_resp["id"], 1);
        assert_eq!(init_resp["result"]["serverInfo"]["name"], "flek");
        assert_eq!(
            init_resp["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(init_resp["result"]["capabilities"]["tools"].is_object());

        let initialized = rmcp::serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        write_half
            .write_all(format!("{initialized}\n").as_bytes())
            .await
            .unwrap();

        let list_tools = rmcp::serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        });
        write_half
            .write_all(format!("{list_tools}\n").as_bytes())
            .await
            .unwrap();
        write_half.flush().await.unwrap();

        let tools_line = lines.next_line().await.unwrap().unwrap();
        let tools_resp: rmcp::serde_json::Value = rmcp::serde_json::from_str(&tools_line).unwrap();
        assert_eq!(tools_resp["jsonrpc"], "2.0");
        assert_eq!(tools_resp["id"], 2);
        let names: Vec<&str> = tools_resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "list_channels",
                "read_channel",
                "read_thread",
                "search",
                "send_message"
            ]
        );

        let call_empty = rmcp::serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "list_channels",
                "arguments": {}
            }
        });
        write_half
            .write_all(format!("{call_empty}\n").as_bytes())
            .await
            .unwrap();
        write_half.flush().await.unwrap();

        let call_line = lines.next_line().await.unwrap().unwrap();
        let call_resp: rmcp::serde_json::Value = rmcp::serde_json::from_str(&call_line).unwrap();
        assert_eq!(call_resp["id"], 3);
        assert_eq!(call_resp["result"]["isError"], true);
        assert_eq!(
            call_resp["result"]["content"][0]["text"],
            "no stored team; run `flek auth import` and `flek sync`"
        );

        write_half.shutdown().await.unwrap();
        drop(write_half);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );

        let quit = tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(quit, QuitReason::Closed));
    }
}
