//! End to end against the real binary: a fresh `godspeed headless` in a temp
//! data dir on free ports. A client without the IPC token is served nothing,
//! while the token-holding client and `godspeed mcp` work as before.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zeron_rpc::{IpcCredential, IpcSecret, methods};

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn godspeed(data: &Path, ipc: u16, hooks: u16) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_godspeed"));
    command
        .env("GODSPEED_DATA_DIR", data)
        .env("GODSPEED_IPC_PORT", ipc.to_string())
        .env("GODSPEED_HOOKS_PORT", hooks.to_string())
        .env("GODSPEED_HARNESS", "mock")
        .env("GODSPEED_EDGE_URL", "http://127.0.0.1:1")
        .env("GODSPEED_WORKOS_CLIENT_ID", "client_test")
        .env("GODSPEED_TELEMETRY", "0")
        .env_remove(zeron_rpc::auth::CAPABILITY_FILE_ENV)
        .env_remove("GODSPEED_CHAT_ID");
    command
}

fn start(data: &Path, ipc: u16, hooks: u16) -> Daemon {
    let child = godspeed(data, ipc, hooks)
        .arg("headless")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn godspeed headless");
    let daemon = Daemon(child);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !(IpcSecret::path(data).exists()
        && std::net::TcpStream::connect(("127.0.0.1", ipc)).is_ok())
    {
        assert!(Instant::now() < deadline, "headless engine did not start");
        std::thread::sleep(Duration::from_millis(100));
    }
    daemon
}

/// One MCP session over the binary's stdio: initialize, then one tool call.
fn mcp_call(mut command: Command, tool: &str) -> Value {
    let mut child = command
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn godspeed mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |message: Value| {
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    };
    send(
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "e2e", "version": "0" } } }),
    );
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": tool, "arguments": {} } }));
    let reply = loop {
        let mut line = String::new();
        assert!(stdout.read_line(&mut line).unwrap() > 0, "mcp closed");
        let message: Value = serde_json::from_str(&line).unwrap();
        if message["id"] == 2 {
            break message;
        }
    };
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    reply
}

#[test]
fn a_fresh_headless_engine_serves_only_token_holders() {
    let dir = tempfile::tempdir().unwrap();
    let (ipc, hooks) = (free_port(), free_port());
    let _daemon = start(dir.path(), ipc, hooks);
    let url = format!("ws://127.0.0.1:{ipc}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(IpcSecret::path(dir.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the token is private");
    }

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        // No token: an OpenTerminal is answered with a refusal, nothing else.
        let (mut raw, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        let frame = json!({ "id": 1, "method": methods::OPEN_TERMINAL,
            "params": { "cwd": "/", "cols": 80, "rows": 24 } });
        raw.send(Message::Text(frame.to_string())).await.unwrap();
        let mut replies = Vec::new();
        while let Some(Ok(message)) = raw.next().await {
            if let Message::Text(text) = message {
                replies.push(serde_json::from_str::<Value>(&text).unwrap());
            }
        }
        let answer = replies
            .iter()
            .find(|r| r["id"] == 1)
            .expect("the call is answered");
        assert!(answer.get("ok").is_none(), "{answer}");
        assert!(
            answer["err"].as_str().unwrap().contains("update Godspeed"),
            "{answer}"
        );

        // A wrong token is refused.
        let wrong = IpcCredential::Owner(IpcSecret::generate());
        assert!(zeron_rpc::connect_ws(&url, &wrong).await.is_err());

        // The webhook port serves no RPC.
        let token = IpcCredential::Owner(IpcSecret::load(dir.path()).unwrap());
        assert!(
            zeron_rpc::connect_ws(&format!("ws://127.0.0.1:{hooks}"), &token)
                .await
                .is_err()
        );

        // The token holder (what the desktop app and CLI use) works.
        let client = zeron_rpc::connect_ws(&url, &token).await.unwrap();
        let info = client.call(methods::ENGINE_INFO, json!({})).await.unwrap();
        assert!(info["deviceId"].is_string(), "{info}");

        // An agent run's capability reaches only the MCP tools' methods.
        let agent = IpcCredential::Chat(
            IpcSecret::load(dir.path())
                .unwrap()
                .chat_capability("e2e-chat"),
        );
        let agent = zeron_rpc::connect_ws(&url, &agent).await.unwrap();
        let error = agent
            .call(
                methods::OPEN_TERMINAL,
                json!({ "cwd": "/", "cols": 80, "rows": 24 }),
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("isn't available to agents"),
            "{error}"
        );
    });

    // `godspeed mcp` started by hand reads the token from the data dir.
    let reply = mcp_call(godspeed(dir.path(), ipc, hooks), "list_harnesses");
    assert_eq!(reply["result"]["isError"], json!(false), "{reply}");

    // As injected into an agent run: a chat capability, not the token.
    let capability = IpcSecret::load(dir.path())
        .unwrap()
        .chat_capability("e2e-chat");
    let file = dir.path().join("e2e.cap");
    capability.write_file(&file).unwrap();
    let mut injected = godspeed(dir.path(), ipc, hooks);
    injected.env(zeron_rpc::auth::CAPABILITY_FILE_ENV, &file);
    let reply = mcp_call(injected, "list_harnesses");
    assert_eq!(reply["result"]["isError"], json!(false), "{reply}");
}
