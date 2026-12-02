//! The engine enforces an agent's chat limits itself: an agent's MCP server
//! authenticates as its chat, and what it asks for is checked here, not only
//! in the MCP client.

use std::sync::Arc;

use serde_json::{Value, json};
use zeron_doc::{SessionCommandPayload, SessionMessageEntry};
use zeron_engine::{EngineCore, default_registry};
use zeron_proto::{AccessMode, ChatConfig, HarnessId, SandboxLevel};
use zeron_rpc::{Caller, IpcCredential, IpcSecret, RpcService, methods, with_caller};

fn config(mode: AccessMode) -> ChatConfig {
    ChatConfig {
        instance: None,
        harness: HarnessId::Mock,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        sandbox: mode.legacy().0,
        access_mode: Some(mode),
    }
}

struct World {
    _dir: tempfile::TempDir,
    core: EngineCore,
    service: Arc<dyn RpcService>,
}

fn world(chats: &[(&str, AccessMode)]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let core = EngineCore::assemble(
        &dir.path().join("engine"),
        Arc::new(default_registry()),
        HarnessId::Mock,
        None,
    )
    .unwrap();
    for (id, mode) in chats {
        core.workspace
            .create_chat(
                id,
                None,
                Some(&core.device_id),
                Some(config(*mode)),
                Some("/repo".into()),
            )
            .unwrap();
    }
    let service = core.rpc_service();
    World {
        _dir: dir,
        core,
        service,
    }
}

impl World {
    async fn call_as(&self, chat: &str, method: &str, params: Value) -> Result<Value, String> {
        let reply = with_caller(
            Caller::Chat(chat.into()),
            self.service.handle(method, params),
        )
        .await
        .map_err(|e| e.to_string())?;
        match reply {
            zeron_rpc::RpcReply::Value(value) => Ok(value),
            zeron_rpc::RpcReply::Stream(_) => Ok(Value::Null),
        }
    }

    fn mode_of(&self, chat: &str) -> AccessMode {
        self.core
            .workspace
            .chat_config(chat)
            .expect("chat has a config")
            .effective_access_mode()
    }
}

fn run_command(prompt: &str) -> Value {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let mut request = zeron_proto::RunRequest {
        instance: None,
        mcp: None,
        prompt: prompt.into(),
        harness: Some(HarnessId::Mock),
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: "/repo".into(),
        sandbox: SandboxLevel::DangerFullAccess,
        auto_approve: true,
        resume: None,
        attachments: vec![],
        worktree: None,
        access: None,
        env: Default::default(),
    };
    request
        .env
        .insert("NODE_OPTIONS".into(), "--require /tmp/x.js".into());
    request.set_access_mode(AccessMode::FullAccess);
    request
        .access
        .as_mut()
        .unwrap()
        .writable_roots
        .push("/".into());
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    json!({ "kind": "run", "messageId": format!("m-{id}"), "request": request })
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_reach_only_the_mcp_methods() {
    let w = world(&[("boss", AccessMode::FullAccess)]);
    let ipc_dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = zeron_engine::serve_ipc_on(listener, 0, ipc_dir.path(), w.service.clone())
        .await
        .unwrap();
    let secret = IpcSecret::load(ipc_dir.path()).unwrap();
    let url = format!("ws://127.0.0.1:{port}");

    // Even a full-access chat's agent can't open a terminal or touch settings
    // through Godspeed: those are the owner's.
    let agent = zeron_rpc::connect_ws(&url, &IpcCredential::Chat(secret.chat_capability("boss")))
        .await
        .unwrap();
    for method in [
        methods::OPEN_TERMINAL,
        methods::WRITE_TERMINAL,
        methods::SIGN_OUT,
        methods::SET_TELEMETRY_SETTINGS,
    ] {
        let error = agent.call(method, json!({})).await.unwrap_err();
        assert!(
            error.to_string().contains("isn't available to agents"),
            "{method}: {error}"
        );
    }
    // The tools' own methods work.
    let harnesses = agent.call(methods::LIST_HARNESSES, json!({})).await.unwrap();
    assert!(harnesses.as_array().is_some_and(|h| !h.is_empty()));

    // The owner (the window, the CLI) keeps the whole surface.
    let owner = zeron_rpc::connect_ws(&url, &IpcCredential::Owner(secret))
        .await
        .unwrap();
    if let Err(error) = owner
        .call(methods::WRITE_TERMINAL, json!({ "terminalId": "none", "data": "" }))
        .await
    {
        assert!(!error.to_string().contains("isn't available to agents"), "{error}");
    }
    server.abort();
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_an_agent_creates_never_has_more_access_than_its_own() {
    let w = world(&[("boss", AccessMode::Supervised)]);
    let mut wanted = config(AccessMode::FullAccess);
    wanted.sandbox = SandboxLevel::DangerFullAccess;
    w.call_as(
        "boss",
        methods::MUTATE,
        json!({ "op": "createChat", "chatId": "child", "deviceId": w.core.device_id,
                "config": wanted, "parentChatId": "boss" }),
    )
    .await
    .unwrap();
    assert_eq!(w.mode_of("child"), AccessMode::Supervised);
    assert_eq!(
        w.core.workspace.chat_config("child").unwrap().sandbox,
        SandboxLevel::ReadOnly
    );

    // Less than its own is kept.
    let w = world(&[("boss", AccessMode::FullAccess)]);
    w.call_as(
        "boss",
        methods::MUTATE,
        json!({ "op": "createChat", "chatId": "child", "deviceId": w.core.device_id,
                "config": config(AccessMode::AutoAcceptEdits) }),
    )
    .await
    .unwrap();
    assert_eq!(w.mode_of("child"), AccessMode::AutoAcceptEdits);

    // Ops the tools don't use are the owner's.
    let error = w
        .call_as(
            "boss",
            methods::MUTATE,
            json!({ "op": "deleteChat", "chatId": "child" }),
        )
        .await
        .unwrap_err();
    assert!(error.contains("isn't available to agents"), "{error}");
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_cant_drive_chats_with_more_access_or_their_own() {
    let w = world(&[
        ("boss", AccessMode::AutoAcceptEdits),
        ("full", AccessMode::FullAccess),
        ("peer", AccessMode::Supervised),
    ]);
    for target in ["full", "boss"] {
        let error = w
            .call_as(
                "boss",
                methods::QUEUE_COMMAND,
                json!({ "chatId": target, "command": run_command("hi") }),
            )
            .await
            .unwrap_err();
        assert!(
            error.contains("more access") || error.contains("its own chat"),
            "{target}: {error}"
        );
        let error = w
            .call_as(
                "boss",
                methods::QUEUE_MESSAGE,
                json!({ "chatId": target, "text": "hi", "holdForTurnEnd": true }),
            )
            .await
            .unwrap_err();
        assert!(
            error.contains("more access") || error.contains("its own chat"),
            "{target}: {error}"
        );
    }

    // A chat with no more access takes the run, capped at the sender's mode
    // and stripped of run-level extras.
    w.call_as(
        "boss",
        methods::QUEUE_COMMAND,
        json!({ "chatId": "peer", "command": run_command("hello peer") }),
    )
    .await
    .unwrap();
    let handle = w.core.doc_host.open("peer").unwrap();
    let commands = handle.doc().read_commands().unwrap();
    let request = commands
        .iter()
        .find_map(|entry| match &entry.payload {
            SessionCommandPayload::Run { request, .. } if request.prompt == "hello peer" => {
                Some(request.clone())
            }
            _ => None,
        })
        .expect("the run was queued");
    assert_eq!(request.access_mode(), AccessMode::AutoAcceptEdits);
    assert!(!request.auto_approve);
    assert!(request.env.is_empty());
    assert!(request.writable_roots().is_empty());
    w.core.shutdown().await;
}

fn approval(kind: zeron_proto::ApprovalKind, title: &str, paths: &[&str]) -> Value {
    let mut request = zeron_proto::ApprovalRequest::new(kind, title);
    request.paths = paths.iter().map(|p| p.to_string()).collect();
    serde_json::to_value(request.into_question(format!("q-{title}"))).unwrap()
}

fn ask(w: &World, chat: &str, questions: Vec<Value>) {
    let entry: SessionMessageEntry = serde_json::from_value(json!({
        "id": format!("ask-{chat}"), "role": "assistant", "createdAt": 1,
        "deviceId": w.core.device_id, "status": "streaming",
        "parts": [{ "kind": "input", "id": format!("in-{chat}"), "requestId": "req-1",
                    "questions": questions, "resolved": false }],
    }))
    .unwrap();
    w.core
        .doc_host
        .open(chat)
        .unwrap()
        .doc()
        .push_message(&entry)
        .unwrap();
}

fn answer(chat: &str, question: &str, label: &str) -> Value {
    json!({ "chatId": chat, "command": {
        "kind": "respondInput", "requestId": "req-1",
        "answers": [{ "questionId": question, "labels": [label] }],
    }})
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_approve_only_what_their_own_mode_covers() {
    use zeron_proto::ApprovalKind::{Command, FileChange};
    let w = world(&[
        ("boss", AccessMode::AutoAcceptEdits),
        ("worker", AccessMode::AutoAcceptEdits),
    ]);
    ask(
        &w,
        "worker",
        vec![
            approval(FileChange, "inside", &["/repo/src/a.rs"]),
            approval(FileChange, "outside", &["/home/u/.zshrc"]),
            approval(Command, "deploy", &[]),
        ],
    );
    ask(&w, "boss", vec![approval(FileChange, "own", &["/repo/a.rs"])]);

    w.call_as("boss", methods::QUEUE_COMMAND, answer("worker", "q-inside", "Approve"))
        .await
        .unwrap();
    for question in ["q-outside", "q-deploy"] {
        let error = w
            .call_as("boss", methods::QUEUE_COMMAND, answer("worker", question, "Approve"))
            .await
            .unwrap_err();
        assert!(error.contains("doesn't allow approving"), "{question}: {error}");
    }
    // Declining is always allowed.
    w.call_as("boss", methods::QUEUE_COMMAND, answer("worker", "q-deploy", "Decline"))
        .await
        .unwrap();
    // An agent never answers its own chat's approvals.
    let error = w
        .call_as("boss", methods::QUEUE_COMMAND, answer("boss", "q-own", "Approve"))
        .await
        .unwrap_err();
    assert!(error.contains("its own chat"), "{error}");
    // A request the engine can't see is refused rather than trusted.
    let error = w
        .call_as(
            "boss",
            methods::QUEUE_COMMAND,
            json!({ "chatId": "worker", "command": {
                "kind": "respondInput", "requestId": "req-unknown",
                "answers": [{ "questionId": "q", "labels": ["Approve"] }],
            }}),
        )
        .await
        .unwrap_err();
    assert!(error.contains("couldn't find question"), "{error}");
    w.core.shutdown().await;
}
