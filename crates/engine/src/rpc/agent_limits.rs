//! What an agent may do through its injected `godspeed mcp` server.
//!
//! A run's MCP server authenticates with its chat's capability
//! ([`zeron_rpc::auth`]), so the engine knows which chat is calling
//! ([`zeron_rpc::current_caller`]) and enforces that chat's limits itself,
//! whatever the MCP client checked:
//!
//! - only the methods the MCP tools use ([`AGENT_METHODS`]); terminals,
//!   settings, sign-in and the rest are the owner's;
//! - a chat it creates gets at most its own access mode;
//! - it can't message, steer or answer a chat that runs with more access,
//!   or its own chat, and a run it queues carries no more access than it has
//!   and none of the run-level extras (environment, extra writable roots);
//! - it can approve a request only when its own mode would have let it
//!   through, and file edits only inside the asking chat's folder.
//!
//! Checks run before a call is forwarded to another device: the receiving
//! engine sees a relayed call from this user's device, not the agent.

use super::*;
use zeron_proto::{AccessMode, ChatConfig, UserInputQuestion};
use zeron_rpc::Caller;

/// The RPC methods the Godspeed MCP tools call. Anything else is refused to
/// an agent caller.
pub(crate) const AGENT_METHODS: &[&str] = &[
    methods::ENGINE_INFO,
    methods::LOCAL_DEVICE,
    methods::LIST_HARNESSES,
    methods::LIST_MODELS,
    methods::WATCH_CHATS,
    methods::WATCH_DEVICES,
    methods::WATCH_SESSIONS,
    methods::WATCH_SPACES,
    methods::WATCH_DOC_MESSAGES,
    methods::MUTATE,
    methods::QUEUE_COMMAND,
    methods::QUEUE_MESSAGE,
    methods::CREATE_WORKTREE,
    methods::RESOLVE_WORKTREE,
    methods::DELETE_WORKTREE,
    methods::PUBLISH_VISUAL,
    methods::PUBLISH_IMAGE,
    methods::PREVIEW_ACT,
    methods::LIST_CONDUCTORS,
    methods::GET_CONDUCTOR_TREE,
    methods::GET_CONDUCTOR_MEMBERSHIP,
    methods::GET_CONDUCTOR_NOTES,
    methods::SET_CONDUCTOR_NOTES,
];

/// `Mutate` ops the MCP tools use.
const AGENT_MUTATIONS: &[&str] = &["createChat", "renameChat", "setChatArchived", "setChatProject"];

pub(crate) fn agent_may_call(method: &str) -> bool {
    AGENT_METHODS.contains(&method)
}

fn refused(message: impl Into<String>) -> RpcError {
    RpcError::Failed(message.into())
}

/// Refuses every method outside [`AGENT_METHODS`] to an agent caller, ahead
/// of whatever service it wraps (the headless daemon's lifecycle methods,
/// the window's sign-in methods, the engine).
pub struct AgentMethodGate {
    inner: std::sync::Arc<dyn RpcService>,
}

impl AgentMethodGate {
    pub fn wrap(inner: std::sync::Arc<dyn RpcService>) -> std::sync::Arc<dyn RpcService> {
        std::sync::Arc::new(Self { inner })
    }
}

#[async_trait]
impl RpcService for AgentMethodGate {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        if let Caller::Chat(chat) = zeron_rpc::current_caller()
            && !agent_may_call(method)
        {
            tracing::warn!(chat = %chat, method, "refused an agent call outside the MCP tools");
            return Err(refused(format!(
                "{method} isn't available to agents; ask the user to do it in Godspeed"
            )));
        }
        self.inner.handle(method, params).await
    }

    async fn handle_http(&self, request: zeron_rpc::HttpRequest) -> zeron_rpc::HttpResponse {
        self.inner.handle_http(request).await
    }
}

/// A chat's access mode as the engine knows it; `None` for an unknown chat.
fn chat_mode(chat: &zeron_proto::Chat) -> AccessMode {
    chat.config
        .as_ref()
        .map(ChatConfig::effective_access_mode)
        .unwrap_or_default()
}

fn rank(mode: AccessMode) -> usize {
    AccessMode::ALL.iter().position(|m| *m == mode).unwrap_or(0)
}

impl EngineRpc {
    fn known_chat(&self, chat_id: &str) -> Result<zeron_proto::Chat, RpcError> {
        self.workspace
            .chat(chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| refused(format!("unknown chat {chat_id}")))
    }

    /// The access mode of the calling agent's chat. A caller whose chat is
    /// gone (or not synced here) gets the least access.
    fn caller_mode(&self, caller: &str) -> AccessMode {
        match self.workspace.chat(caller) {
            Ok(Some(chat)) => chat_mode(&chat),
            _ => AccessMode::Supervised,
        }
    }

    /// The folder a chat works in: its cwd, else its project's.
    fn chat_workspace(&self, chat: &zeron_proto::Chat) -> Option<String> {
        chat.cwd.clone().or_else(|| {
            let space_id = chat.space_id.as_deref()?;
            self.workspace.space(space_id).ok().flatten().map(|s| s.path)
        })
    }

    /// Check (and narrow) an agent caller's request before it is handled or
    /// forwarded. Returns the params to use.
    pub(super) fn enforce_agent_limits(
        &self,
        caller: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        if !agent_may_call(method) {
            return Err(refused(format!("{method} isn't available to agents")));
        }
        match method {
            methods::MUTATE => self.agent_mutation(caller, params),
            methods::QUEUE_COMMAND => self.agent_command(caller, params),
            methods::QUEUE_MESSAGE => {
                let mut params = params;
                let target = params
                    .get("chatId")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.agent_may_drive(caller, &target)?;
                // Attachments are the user's; the MCP sends text only.
                if let Some(object) = params.as_object_mut() {
                    object.remove("attachments");
                }
                Ok(params)
            }
            _ => Ok(params),
        }
    }

    /// The caller may send to, steer or answer `target`: another chat that
    /// runs with no more access than the caller's own.
    fn agent_may_drive(&self, caller: &str, target: &str) -> Result<AccessMode, RpcError> {
        if target == caller {
            return Err(refused(
                "an agent can't send to, steer or answer its own chat",
            ));
        }
        let mode = self.caller_mode(caller);
        let target_chat = self.known_chat(target)?;
        let target_mode = chat_mode(&target_chat);
        if rank(target_mode) > rank(mode) {
            return Err(refused(format!(
                "that chat runs in {}, which is more access than your chat's {}; ask the user instead",
                target_mode.label(),
                mode.label()
            )));
        }
        Ok(mode)
    }

    fn agent_mutation(
        &self,
        caller: &str,
        mut params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        let op = params
            .get("op")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !AGENT_MUTATIONS.contains(&op.as_str()) {
            return Err(refused(format!("{op} isn't available to agents")));
        }
        if op == "createChat" {
            // A new chat never gets more access than the chat creating it;
            // with no mode named it gets exactly the creator's.
            let cap = self.caller_mode(caller);
            let config: Option<ChatConfig> = match params.get("config") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => Some(
                    serde_json::from_value(value.clone())
                        .map_err(|e| RpcError::BadParams(e.to_string()))?,
                ),
            };
            if let Some(mut config) = config {
                let mode = config.effective_access_mode().at_most(cap);
                config.access_mode = Some(mode);
                config.sandbox = mode.legacy().0;
                params["config"] = serde_json::to_value(&config)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
            } else {
                return Err(refused(
                    "an agent must name the new chat's harness (config) so its access can be capped",
                ));
            }
        }
        Ok(params)
    }

    fn agent_command(
        &self,
        caller: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        let mut p: QueueCommandParams = parse_params(params)?;
        match &mut p.command {
            SessionCommandPayload::Interrupt {} => {}
            SessionCommandPayload::Steer { .. } => {
                self.agent_may_drive(caller, &p.chat_id)?;
            }
            SessionCommandPayload::Run { request, .. } => {
                let mode = self.agent_may_drive(caller, &p.chat_id)?;
                let capped = request.access_mode().at_most(mode);
                request.set_access_mode(capped);
                if let Some(access) = request.access.as_mut() {
                    access.writable_roots.clear();
                }
                request.env = Default::default();
                request.mcp = None;
            }
            SessionCommandPayload::RespondInput {
                request_id,
                answers,
            } => {
                let mode = self.agent_may_drive(caller, &p.chat_id)?;
                let target = self.known_chat(&p.chat_id)?;
                let workspace = self.chat_workspace(&target);
                let questions = self.pending_questions(&p.chat_id, request_id)?;
                for answer in answers.iter() {
                    let question = questions.iter().find(|q| q.id == answer.question_id);
                    let Some(approval) = question.and_then(|q| q.approval.as_ref()) else {
                        continue;
                    };
                    for label in &answer.labels {
                        let approves = approval
                            .decision_for(label)
                            .is_none_or(|decision| decision.approves());
                        if approves && !mode.covers(approval, workspace.as_deref()) {
                            return Err(refused(format!(
                                "your chat runs in {}, which doesn't allow approving \"{}\" for another agent; decline it or leave it for the user",
                                mode.label(),
                                approval.title
                            )));
                        }
                    }
                }
            }
        }
        // Queued attachment transfers are the user's; the MCP sends none.
        p.transfers.clear();
        Ok(serde_json::json!({
            "chatId": p.chat_id,
            "command": p.command,
        }))
    }

    /// The questions of `chat_id`'s input request `request_id`, from its doc.
    /// Not finding it refuses: an approval the engine can't see isn't one an
    /// agent may answer.
    fn pending_questions(
        &self,
        chat_id: &str,
        request_id: &str,
    ) -> Result<Vec<UserInputQuestion>, RpcError> {
        let handle = self
            .doc_host
            .open(chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let entries = handle
            .doc()
            .read_entries()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        entries
            .iter()
            .rev()
            .flat_map(|entry| entry.parts.iter())
            .find_map(|part| match part {
                MessagePart::Input {
                    request_id: id,
                    questions,
                    ..
                } if id == request_id => Some(questions.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                refused(format!(
                    "couldn't find question {request_id} on this device yet; leave it for the user or retry"
                ))
            })
    }
}
