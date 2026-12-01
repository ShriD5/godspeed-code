//! zeron-mcp — a Model Context Protocol server over the running engine.
//!
//! `godspeed mcp` speaks MCP (JSON-RPC 2.0, newline-delimited) on stdin/stdout
//! and proxies every tool into the engine's localhost IPC — the same
//! `zeron_rpc` WebSocket the headed app and `godspeed sync` dial. Nothing here
//! talks to the edge or touches the filesystem: the engine stays the single
//! authority for chats, devices, projects, and the command plane.
//!
//! The server is hand-rolled rather than an SDK: the MCP surface a stdio
//! tool server needs is five methods (`initialize`, `ping`, `tools/list`,
//! `tools/call`, and the `initialized` notification), and the repo already
//! owns JSON-RPC framing for the Codex and ACP drivers. Zero new crates.
//!
//! When the engine launches a harness it can inject this server into the
//! agent's MCP config with `GODSPEED_CHAT_ID` / `GODSPEED_DEVICE_ID` and a
//! per-chat capability file in the environment. The engine authenticates the
//! chat from that capability (never from the plain env), attributes every
//! send to it and enforces its access limits; a chat can never message itself.

mod jsonrpc;
mod preview;
mod tools;
mod transcript;
mod godspeed;

pub use jsonrpc::serve_stdio;
pub use tools::{ToolDef, Tools};
pub use transcript::{RenderOptions, RenderedMessage, render_entries};
pub use godspeed::{CredentialSource, Origin, Godspeed};

/// How `godspeed mcp` finds the engine and who it speaks for.
#[derive(Debug, Clone)]
pub struct McpConfig {
    /// Loopback IPC port of the engine to proxy (`GODSPEED_IPC_PORT`, default 27654).
    pub ipc_port: u16,
    /// The chat whose agent spawned this server, when injected by the engine.
    pub origin: Origin,
    /// What to authenticate to the engine with.
    pub credential: CredentialSource,
    /// Whether a desktop window can serve the `preview_*` tools. The engine
    /// sets `GODSPEED_PREVIEW=0` when none is attached; unset means yes.
    pub preview: bool,
}

impl McpConfig {
    /// Resolve from the process environment: `GODSPEED_IPC_PORT` for the
    /// engine, the run's capability file when the engine injected this server
    /// (it names the originating chat), else the install's IPC token in
    /// `data_dir` (a person running `godspeed mcp` by hand).
    pub fn from_env(data_dir: &std::path::Path) -> Self {
        let ipc_port = std::env::var("GODSPEED_IPC_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(27654);
        let preview = std::env::var(zeron_proto::MCP_PREVIEW_ENV).map_or(true, |v| v.trim() != "0");
        let capability = std::env::var_os(zeron_rpc::auth::CAPABILITY_FILE_ENV)
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from);
        let mut origin = Origin::from_env();
        let credential = match capability {
            Some(path) => {
                // The engine authenticates the chat from the capability, so
                // that is who this server speaks for, whatever the env says.
                if let Ok(capability) = zeron_rpc::ChatCapability::read_file(&path) {
                    origin.chat_id = Some(capability.chat_id().to_owned());
                }
                CredentialSource::Capability(path)
            }
            None => CredentialSource::Owner(data_dir.to_path_buf()),
        };
        Self {
            ipc_port,
            origin,
            credential,
            preview,
        }
    }
}

/// Run the MCP server on this process's stdin/stdout until stdin closes.
pub async fn run(config: McpConfig) -> anyhow::Result<()> {
    let godspeed = Godspeed::new(
        format!("ws://127.0.0.1:{}", config.ipc_port),
        config.origin,
        config.credential,
    );
    let tools = Tools::new(std::sync::Arc::new(godspeed)).with_preview(config.preview);
    serve_stdio(std::sync::Arc::new(tools)).await
}
