use rmcp::{
    model::{Implementation, ServerCapabilities, ServerConfig},
    service::{QuitReason, ServerInitializeError},
    transport::stdio,
    ServerHandler, ServiceExt,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Initialize(#[from] Box<ServerInitializeError>),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
}

#[derive(Debug, Default, Clone)]
struct FlekServer;

impl ServerHandler for FlekServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("flek", env!("CARGO_PKG_VERSION")))
    }
}

pub async fn serve() -> Result<(), Error> {
    let service = FlekServer.serve(stdio()).await.map_err(Box::new)?;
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
        let info = FlekServer.get_info();
        assert_eq!(info.server_info.name, "flek");
        assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
        assert!(info.capabilities.tools.is_some());
    }

    #[tokio::test]
    async fn server_handles_initialize_and_empty_tools_list() {
        let (server_io, client_io) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let service = FlekServer.serve(server_io).await?;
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
        assert_eq!(tools_resp["result"]["tools"], rmcp::serde_json::json!([]));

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
