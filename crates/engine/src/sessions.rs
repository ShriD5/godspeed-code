//! SessionsEngine — per-chat agent runs: dispatch, steering, interrupts, input bridging,
//! journal + broadcast fan-out, and 120ms coalesced doc streaming.
//!
//! Pragmatic port of godspeed's `sessions.ts` (spec: feature-inventory §3.2):
//! - every `AgentEvent` is (a) appended to the on-disk run journal, (b) broadcast to
//!   in-process subscribers, (c) folded via `fold_event_into_parts` and diffed into the
//!   chat's `SessionDoc` through `SegmentWriter` on a coalesced `STREAM_COMMIT_MS` timer;
//! - the user message entry is pushed to the doc immediately on dispatch (id = the
//!   command's client-minted message id, so optimistic echoes never flicker);
//! - a `Steered` event splits the assistant entry at the exact boundary;
//! - recovery (interrupt or a stale journal at boot) stamps the streaming entry `aborted`.
//!
//! Scope notes: sessions are keyed by chat id (one live run per chat). Godspeed's pulse
//! loop is ported as the 15s liveness heartbeat in `drive_run`; its stall watchdog is
//! deliberately NOT ported (rejected in review — agents may legitimately wait on
//! something for far longer than any timeout, and a live child IS the working signal).
//! Every dying path must instead carry its own visible error (child crash with stderr,
//! spawn failure, stream error, engine-restart recovery).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use chrono::Utc;
use futures::StreamExt;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use zeron_doc::{
    DocError, MessagePart, MessageRole, MessageStatus, STREAM_COMMIT_MS, SegmentWriter, SessionDoc,
    SessionMessageEntry, fold_event_into_parts, sanitize_tool_call,
};
use zeron_harness::{CancellationToken, Harness, RunControls, SteerMessage, TurnControl};
use zeron_proto::{
    AgentEvent, DoneStatus, HarnessId, RunRequest, Session, SessionStatus, UserInputAnswer,
    UserInputQuestion,
};

use crate::doc_host::{ChatDocHandle, DocHost};
use crate::registry::{HarnessDescriptor, HarnessRegistry};
use crate::run_journal::RunJournal;
use crate::{EngineError, new_id, now_ms};

/// One journaled event: the durable seq plus the event, as broadcast to subscribers.
#[derive(Debug, Clone)]
pub struct JournaledEvent {
    pub seq: u64,
    pub event: AgentEvent,
}

/// Outcome of a steer attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerOutcome {
    /// Delivered into the live run's steering mailbox.
    Accepted,
    /// A live run owns the turn, but an update prevents accepting another prompt.
    DeferredByUpdate,
    /// No live steerable run — the caller should dispatch the prompt as a new turn.
    NotSteerable,
}

type PendingInputs = Arc<Mutex<HashMap<String, oneshot::Sender<Vec<UserInputAnswer>>>>>;

/// A harness-native session id plus the cwd it was created under. Harness
/// session stores are cwd-scoped (claude keys conversations by project
/// directory — godspeed sessions.ts:563 "harness session stores are keyed by
/// cwd"), so resume is only injected for runs launched from the same cwd.
#[derive(Debug, Clone)]
struct HarnessSessionRef {
    session_id: String,
    cwd: String,
}

/// The configuration a live harness runtime launched with. The steering
/// mailbox carries only the prompt (and its images), so a request whose
/// launch settings differ would silently run with the old process's — it
/// must replace the runtime and resume its harness-native session instead.
/// The driver decides what "differ" means ([`Harness::same_runtime`]): a
/// replacement kills the runtime's background work, so a setting the
/// launch never reads, or the same value spelled differently by another
/// client, must never force one.
#[derive(Clone)]
struct RuntimeConfig {
    harness_id: HarnessId,
    request: RunRequest,
    harness: Arc<dyn Harness>,
}

impl RuntimeConfig {
    fn new(harness_id: HarnessId, request: &RunRequest, harness: Arc<dyn Harness>) -> Self {
        Self {
            harness_id,
            request: request.clone(),
            harness,
        }
    }

    fn can_route(&self, harness_id: HarnessId, request: &RunRequest) -> bool {
        self.harness_id == harness_id
            && self.request.instance == request.instance
            && self.harness.same_runtime(&self.request, request)
    }

    /// How `request` reaches this runtime: `Some(false)` as is, `Some(true)`
    /// with its configuration adopted in place first
    /// ([`Harness::reconfigures_in_place`]), `None` only by replacing it.
    fn route(&self, harness_id: HarnessId, request: &RunRequest) -> Option<bool> {
        if self.can_route(harness_id, request) {
            Some(false)
        } else if self.harness_id == harness_id
            && self.request.instance == request.instance
            && self.harness.reconfigures_in_place(&self.request, request)
        {
            Some(true)
        } else {
            None
        }
    }
}

/// Whether two spellings name one directory: a trailing slash, or a
/// symlink or `..` that resolves to the same place. Clients spell a chat's
/// folder differently, and a spelling is never a reason to replace a runtime.
fn same_dir(a: &str, b: &str) -> bool {
    fn trim(path: &str) -> &str {
        match path.trim_end_matches(['/', '\\']) {
            "" if path.starts_with('/') => "/",
            trimmed => trimmed,
        }
    }
    if a == b || trim(a) == trim(b) {
        return true;
    }
    if a.trim().is_empty() || b.trim().is_empty() {
        return false;
    }
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// Line `next` up with the configuration the chat's runtime runs (`live`)
/// where it only spells it differently or leaves it out:
/// - a folder (cwd or extra root) naming the same directory takes the
///   runtime's spelling;
/// - extra writable roots no sender can pick (an always-on agent's memory
///   folder) are inherited by a send that names none.
fn align_with_live(next: &mut RunRequest, live: &RunRequest) {
    if next.cwd != live.cwd && same_dir(&next.cwd, &live.cwd) {
        next.cwd = live.cwd.clone();
    }
    let live_roots = live.writable_roots();
    let roots = next.writable_roots();
    let respelled = roots.len() == live_roots.len()
        && roots
            .iter()
            .all(|r| live_roots.iter().any(|l| same_dir(r, l)))
        && live_roots
            .iter()
            .all(|l| roots.iter().any(|r| same_dir(r, l)));
    if live_roots.is_empty() || roots == live_roots || !(roots.is_empty() || respelled) {
        return;
    }
    let mode = next.access_mode();
    next.access
        .get_or_insert_with(|| zeron_proto::RunAccess::new(mode))
        .writable_roots = live_roots.to_vec();
}

/// What a new run configuration changes about a live runtime's, for the
/// log: the fields every driver's launch reads. Environment values are
/// redacted (only the variable names show) and MCP servers show by name.
fn config_changes(
    live_harness: HarnessId,
    live: &RunRequest,
    next_harness: HarnessId,
    next: &RunRequest,
) -> Vec<String> {
    let mut changes = Vec::new();
    if live_harness != next_harness {
        changes.push(format!("harness {live_harness:?} -> {next_harness:?}"));
    }
    if live.instance != next.instance {
        changes.push(format!(
            "instance {:?} -> {:?}",
            live.instance, next.instance
        ));
    }
    if live.cwd != next.cwd {
        changes.push(format!("cwd {:?} -> {:?}", live.cwd, next.cwd));
    }
    if live.access_mode() != next.access_mode() {
        changes.push(format!(
            "access mode {:?} -> {:?}",
            live.access_mode(),
            next.access_mode()
        ));
    }
    if live.writable_roots() != next.writable_roots() {
        changes.push(format!(
            "writable roots {:?} -> {:?}",
            live.writable_roots(),
            next.writable_roots()
        ));
    }
    if live.model != next.model {
        changes.push(format!("model {:?} -> {:?}", live.model, next.model));
    }
    if live.reasoning != next.reasoning {
        changes.push(format!(
            "reasoning {:?} -> {:?}",
            live.reasoning, next.reasoning
        ));
    }
    let mut keys: Vec<&String> = live
        .model_options
        .keys()
        .chain(next.model_options.keys())
        .collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        let (a, b) = (live.model_options.get(key), next.model_options.get(key));
        let one = |v: Option<&serde_json::Value>| {
            v.map(|v| serde_json::Map::from_iter([(key.clone(), v.clone())]))
                .unwrap_or_default()
        };
        if !zeron_harness::same_model_options(&one(a), &one(b)) {
            changes.push(format!("model option {key} {a:?} -> {b:?}"));
        }
    }
    let mut env: Vec<&String> = live.env.keys().chain(next.env.keys()).collect();
    env.sort();
    env.dedup();
    for key in env {
        if live.env.get(key) != next.env.get(key) {
            changes.push(format!("env {key} changed (value redacted)"));
        }
    }
    let mcp = |r: &RunRequest| r.mcp.as_ref().map(|m| m.name.clone());
    if live.mcp != next.mcp {
        changes.push(format!("mcp server {:?} -> {:?}", mcp(live), mcp(next)));
    }
    changes
}

/// The user-facing name of what a deferred configuration changes.
fn deferred_change_label(live: &RunRequest, next: &RunRequest) -> &'static str {
    if live.access_mode() != next.access_mode() {
        "access mode"
    } else if live.cwd != next.cwd {
        "folder"
    } else if live.writable_roots() != next.writable_roots() {
        "writable folders"
    } else {
        "settings"
    }
}

/// Whether a request only a new process can apply is delivered to this
/// runtime instead, under its own configuration: replacing it would kill the
/// background work (subagents, background shells) it reports. Only the same
/// harness, and only a runtime still taking prompts.
fn keeps_runtime(handle: &RunHandle, harness_id: HarnessId) -> bool {
    handle.runtime_config.harness_id == harness_id
        && handle.steerable
        && !handle.retiring.load(std::sync::atomic::Ordering::Acquire)
        && handle.turn.background_live()
}

/// A run's live voice calls. They hold its idle reaper off, and each hang-up
/// wakes the reaper to restart its window from there.
#[derive(Default)]
pub(crate) struct VoiceActivity {
    calls: std::sync::atomic::AtomicUsize,
    ended: tokio::sync::Notify,
}
impl VoiceActivity {
    pub(crate) fn live(&self) -> bool {
        self.calls.load(std::sync::atomic::Ordering::Acquire) > 0
    }
    /// A live call until the returned guard drops.
    pub(crate) fn call(self: &Arc<Self>) -> VoiceCall {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        VoiceCall(self.clone())
    }
}
pub(crate) struct VoiceCall(Arc<VoiceActivity>);
impl Drop for VoiceCall {
    fn drop(&mut self) {
        self.0
            .calls
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        // A stored permit: the reaper hears it even while busy elsewhere.
        self.0.ended.notify_one();
    }
}

struct RunHandle {
    voice: Option<zeron_harness::codex::realtime::RealtimeHandle>,
    voice_active: Arc<VoiceActivity>,
    run_id: String,
    steerable: bool,
    runtime_config: RuntimeConfig,
    steer_tx: mpsc::Sender<SteerMessage>,
    /// Harness-level cancellation (protocol interrupt + child teardown).
    interrupt_token: CancellationToken,
    /// Turn-level stop + the runtime's background-work report. Used for
    /// stopping a turn when the driver [`Harness::stops_turn_in_place`].
    turn: TurnControl,
    stops_turn_in_place: bool,
    /// An explicit steer arriving while a tool call is open stops the turn
    /// in place first ([`Harness::steer_stops_tool`]).
    steer_stops_tool: bool,
    /// Tool calls of the turn in flight that have not returned yet (a
    /// command running, a wait), kept by the run task.
    open_tools: Arc<std::sync::atomic::AtomicUsize>,
    /// A steer is stopping this turn ([`SessionsEngine::steer_now`]): the
    /// steers the stop cancels go to `redeliver` instead of being dropped.
    redeliver_on_stop: Arc<std::sync::atomic::AtomicBool>,
    redeliver: Arc<Mutex<Vec<RoutedSteer>>>,
    /// The harness stream is open. Before that there is no runtime to keep:
    /// a stop tears the pending start down instead.
    started: Arc<std::sync::atomic::AtomicBool>,
    /// Engine-level cancel: arms the run task's grace deadline so a harness that
    /// ignores its token can never strand the run.
    cancel: watch::Sender<bool>,
    engine_tx: mpsc::UnboundedSender<AgentEvent>,
    pending_inputs: PendingInputs,
    /// Steers accepted into the mailbox but not yet confirmed by a `Steered`
    /// event — the at-least-once ledger. A run can die with accepted steers
    /// still in its mailbox (idle reaper vs. a routed send; a mid-turn error
    /// discarding queued boundary steers): the run task drains this at exit
    /// and re-dispatches each entry as a fresh turn, so an accepted message
    /// can never silently evaporate from a transcript that shows it as sent.
    routed_steers: Arc<Mutex<std::collections::VecDeque<RoutedSteer>>>,
    /// This runtime's provider session holds the fork's copied history (a
    /// side chat's bootstrap went out on its run or on one of its steers).
    fork_history_sent: Arc<std::sync::atomic::AtomicBool>,
    /// The user stopped this runtime: it is being torn down and takes no
    /// more prompts. Flipped under the ledger lock, so every accepted steer
    /// is unambiguously before the stop (cancelled with it) or after it
    /// (re-dispatched to a fresh runtime — never lost).
    retiring: Arc<std::sync::atomic::AtomicBool>,
    /// A run configuration sent while this runtime held background work,
    /// which only a new process could apply. The runtime was kept and took
    /// the message under its own configuration; the next send after the
    /// work ends replaces it (see [`keeps_runtime`]).
    deferred_config: Option<RunRequest>,
    /// The run is compacting its idle context ([`crate::idle_compaction`]):
    /// sends wait in the queue until it is done. Set under the ledger lock.
    idle_compacting: Arc<std::sync::atomic::AtomicBool>,
}

/// One accepted-but-unconfirmed steer: enough to re-dispatch it verbatim.
#[derive(Debug, Clone)]
struct RoutedSteer {
    prompt: String,
    message_id: String,
    /// The delivered text carried the fork's copied history: its delivery
    /// is recorded only when the runtime confirms consuming it (`Steered`).
    /// An orphan re-dispatches the bare prompt, still owing the history.
    fork_history: bool,
    /// Accepted after the user's Stop began tearing the runtime down: the
    /// Stop did not cancel it, so the message still runs.
    after_stop: bool,
    /// The run configuration it was sent with, images included: an orphan
    /// re-dispatches exactly this, not whatever the chat's latest request
    /// became. `None` when the chat had no recorded request.
    request: Option<Box<RunRequest>>,
    /// The engine's own idle `/compact`, not a user message: never
    /// re-dispatched when its run dies.
    idle_compaction: bool,
}

struct Inner {
    voice: crate::voice::VoiceManager,
    device_id: String,
    /// The engine is shutting down: dying runs re-dispatch nothing.
    shutting_down: std::sync::atomic::AtomicBool,
    /// Per chat: messages a Stop cancelled while they were still on their
    /// way (see [`SessionsEngine::cancel_sent_messages`]).
    cancelled_sends: Mutex<HashMap<String, std::collections::HashSet<String>>>,
    /// The loopback IPC endpoint this engine serves, once known: what the
    /// injected `godspeed mcp` server dials back into.
    ipc: std::sync::RwLock<Option<IpcEndpoint>>,
    /// The webhook listener's port, once bound (0 = webhooks on the IPC port).
    hooks_port: std::sync::atomic::AtomicU16,
    /// The desktop window serving `preview_*` actions, shared with every RPC
    /// service. A run started with no window attached gets no preview tools.
    preview_driver: crate::preview_driver::PreviewDriverHub,
    journal: Arc<RunJournal>,
    registry: Arc<HarnessRegistry>,
    /// Set-once (first wins), cleared on runtime retirement: sessions and
    /// doc-host reference each other through Arcs, so this back-edge must be
    /// severable for a replaced engine graph to drop.
    doc_host: Mutex<Option<DocHost>>,
    /// chat_id → live run.
    runs: Mutex<HashMap<String, RunHandle>>,
    /// chat_id → broadcast hub (retained across runs so subscribers survive turns).
    hubs: Mutex<HashMap<String, broadcast::Sender<JournaledEvent>>>,
    statuses: Mutex<HashMap<String, Session>>,
    sessions_tx: watch::Sender<Vec<Session>>,
    /// Last dispatched request per chat — the steer→new-turn fallback re-derives its
    /// run config from this (chat config rows land with the workspace doc in M4).
    last_requests: Mutex<HashMap<String, RunRequest>>,
    /// Harness-native session ids per chat (resume continuity across turns) —
    /// the live-process cache over the durable copy on the workspace chat row
    /// (godspeed kept the same pair on `chats.harness_session_id`). An empty
    /// session id is the "do not resume" tombstone after a rejected resume.
    harness_sessions: Mutex<HashMap<String, HarnessSessionRef>>,
    /// Auto-titler for untitled chats (wired at engine assembly; absent in bare tests).
    titles: OnceLock<crate::titles::TitleGenerator>,
    generated_images: OnceLock<(crate::uploads::Uploads, std::path::PathBuf)>,
    /// [`crate::Repos::scratch_root`]; bare tests fall back to
    /// `~/.godspeed/scratch`.
    scratch_root: OnceLock<std::path::PathBuf>,
    /// Fired with `(chat_id, cwd)` when a user prompt starts a turn (fresh
    /// dispatch or accepted steer) — the diff sync snapshots the checkout tree
    /// for the Changes pane's "Latest turn" scope. Absent in bare tests.
    turn_listener: OnceLock<TurnListener>,
    /// Fired when a turn ends on a usage limit — usage-limit recovery marks
    /// the chat Limited. Absent in bare tests.
    limit_listener: OnceLock<LimitListener>,
    /// Asked for the "Latest turn" file stats when a turn ends, for its
    /// receipt ([`zeron_doc::TurnStats::files`]). Absent in bare tests.
    turn_files: OnceLock<TurnFilesListener>,
    /// Told the chat whose turn just got its [`zeron_doc::TurnStats`] —
    /// the usage history indexes it. Absent in bare tests.
    turn_stats_listener: OnceLock<TurnStatsListener>,
    /// Told the chat whose pending approval or question was just answered —
    /// the anonymous telemetry counts them. Absent in bare tests.
    input_listener: OnceLock<InputListener>,
    /// The device's idle-compaction setting, read on each decision. Absent in
    /// bare tests, where it reads on.
    idle_compaction_setting: OnceLock<IdleCompactionSetting>,
}

/// Reads whether idle compaction is on for this device.
pub type IdleCompactionSetting = Arc<dyn Fn() -> bool + Send + Sync>;

/// Turn-start hook: called with `(chat_id, cwd)`.
pub type TurnListener = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Usage-limit hook: called with the chat and what the provider said.
pub type LimitListener = Arc<dyn Fn(&str, crate::limit_recovery::LimitSignal) + Send + Sync>;

/// Turn-end hook: called with the chat whose turn just ended; returns the
/// capture of that turn's changed files, or `None` when no turn base exists
/// (not a checkout, or no turn recorded since boot).
pub type TurnFilesListener = Arc<
    dyn Fn(&str) -> Option<futures::future::BoxFuture<'static, Option<Vec<zeron_doc::ToolDiffStat>>>>
        + Send
        + Sync,
>;

/// Turn-stats hook: called with the chat whose turn was just stamped.
pub type TurnStatsListener = Arc<dyn Fn(&str) + Send + Sync>;

/// Input hook: called with the chat whose pending request was answered.
pub type InputListener = Arc<dyn Fn(&str) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct SessionsEngine {
    inner: Arc<Inner>,
}

impl SessionsEngine {
    pub fn new(
        device_id: String,
        journal: Arc<RunJournal>,
        registry: Arc<HarnessRegistry>,
    ) -> Self {
        let (sessions_tx, _) = watch::channel(Vec::new());
        Self {
            inner: Arc::new(Inner {
                voice: crate::voice::VoiceManager::default(),
                device_id,
                shutting_down: std::sync::atomic::AtomicBool::new(false),
                cancelled_sends: Mutex::new(HashMap::new()),
                ipc: std::sync::RwLock::new(None),
                hooks_port: std::sync::atomic::AtomicU16::new(0),
                preview_driver: Default::default(),
                journal,
                registry,
                doc_host: Mutex::new(None),
                runs: Mutex::new(HashMap::new()),
                hubs: Mutex::new(HashMap::new()),
                statuses: Mutex::new(HashMap::new()),
                sessions_tx,
                last_requests: Mutex::new(HashMap::new()),
                harness_sessions: Mutex::new(HashMap::new()),
                titles: OnceLock::new(),
                generated_images: OnceLock::new(),
                scratch_root: OnceLock::new(),
                turn_listener: OnceLock::new(),
                limit_listener: OnceLock::new(),
                turn_files: OnceLock::new(),
                turn_stats_listener: OnceLock::new(),
                input_listener: OnceLock::new(),
                idle_compaction_setting: OnceLock::new(),
            }),
        }
    }

    pub(crate) fn voice_manager(&self) -> crate::voice::VoiceManager {
        self.inner.voice.clone()
    }

    /// Record the loopback IPC endpoint this engine serves. Runs started
    /// after this carry Godspeed's MCP server (see [`Inner::zeron_mcp`]);
    /// until then agents get no Godspeed tools rather than a dead server.
    pub fn set_ipc(&self, endpoint: IpcEndpoint) {
        *self
            .inner
            .ipc
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(endpoint);
    }

    /// Record the port webhooks are served on (see `serve_ipc_on`).
    pub fn set_hooks_port(&self, port: u16) {
        self.inner
            .hooks_port
            .store(port, std::sync::atomic::Ordering::Relaxed);
    }

    /// The window attachment point for the `preview_*` tools, one per engine.
    pub(crate) fn preview_driver(&self) -> crate::preview_driver::PreviewDriverHub {
        self.inner.preview_driver.clone()
    }

    /// The loopback IPC port recorded by [`Self::set_ipc`], if any.
    pub fn ipc_port(&self) -> Option<u16> {
        self.inner.ipc_endpoint().map(|endpoint| endpoint.port)
    }

    /// The webhook port recorded by [`Self::set_hooks_port`], if any.
    pub fn hooks_port(&self) -> Option<u16> {
        match self
            .inner
            .hooks_port
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            0 => None,
            port => Some(port),
        }
    }

    /// Wire the doc host (called once at engine assembly; the two services are mutually
    /// referential by design — sessions stream into docs, docs execute commands here).
    pub fn set_doc_host(&self, host: DocHost) {
        // First set wins (the OnceLock contract this slot replaced).
        let mut slot = lock(&self.inner.doc_host);
        if slot.is_none() {
            *slot = Some(host);
        }
    }

    /// Sever the doc-host back-edge (runtime retirement; the doc host's
    /// `shutdown_workers` clears its own sessions edge). Every access site
    /// already treats a missing doc host as "not wired".
    pub fn clear_doc_host(&self) {
        lock(&self.inner.doc_host).take();
    }

    /// Bind generated-image intake to the same profile store used by attachment RPCs.
    /// Where projectless chats' scratch folders resolve (set once at boot).
    pub(crate) fn set_scratch_root(&self, root: std::path::PathBuf) {
        let _ = self.inner.scratch_root.set(root);
    }

    pub fn set_generated_images(
        &self,
        uploads: crate::uploads::Uploads,
        allowed_root: std::path::PathBuf,
    ) {
        let _ = self.inner.generated_images.set((uploads, allowed_root));
    }

    /// Wire the chat auto-titler (called once at engine assembly). After each
    /// completed exchange the run task fires it for still-untitled chats.
    pub fn set_titles(&self, titles: crate::titles::TitleGenerator) {
        let _ = self.inner.titles.set(titles);
    }

    /// Retitle `chat_id` from its conversation (see
    /// [`crate::titles::TitleGenerator::regenerate`]).
    pub fn regenerate_title(&self, chat_id: &str) -> Result<(), EngineError> {
        let (Some(titles), Some(docs)) = (self.inner.titles.get(), self.inner.doc_host()) else {
            return Err(EngineError::Other(
                "title generation is not available".into(),
            ));
        };
        if !titles.regenerate(chat_id, docs) {
            return Err(EngineError::Other(
                "a title is already being generated".into(),
            ));
        }
        Ok(())
    }

    /// Wire the turn-start listener (called once at engine assembly).
    pub fn set_turn_listener(&self, listener: TurnListener) {
        let _ = self.inner.turn_listener.set(listener);
    }

    /// Wire the usage-limit listener (called once at engine assembly).
    pub fn set_limit_listener(&self, listener: LimitListener) {
        let _ = self.inner.limit_listener.set(listener);
    }

    /// Wire the turn-end file-stats capture (called once at engine assembly).
    pub fn set_turn_files_listener(&self, listener: TurnFilesListener) {
        let _ = self.inner.turn_files.set(listener);
    }

    /// Wire the turn-stats listener (called once at engine assembly).
    pub fn set_turn_stats_listener(&self, listener: TurnStatsListener) {
        let _ = self.inner.turn_stats_listener.set(listener);
    }

    /// Wire the device's idle-compaction setting (engine assembly).
    pub fn set_idle_compaction_setting(&self, setting: IdleCompactionSetting) {
        let _ = self.inner.idle_compaction_setting.set(setting);
    }

    /// Wire the answered-input listener (called once at engine assembly).
    pub fn set_input_listener(&self, listener: InputListener) {
        let _ = self.inner.input_listener.set(listener);
    }

    fn note_turn_start(&self, chat_id: &str, cwd: &str) {
        if let Some(listener) = self.inner.turn_listener.get() {
            listener(chat_id, cwd);
        }
    }

    fn doc_handle(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        let host = self
            .inner
            .doc_host()
            .ok_or_else(|| EngineError::Other("doc host not wired into sessions engine".into()))?;
        host.open(chat_id)
    }

    /// Status watch: the full session list, re-sent on every transition.
    pub fn watch_sessions(&self) -> watch::Receiver<Vec<Session>> {
        self.inner.sessions_tx.subscribe()
    }

    pub fn session_status(&self, chat_id: &str) -> Option<Session> {
        lock(&self.inner.statuses).get(chat_id).cloned()
    }

    /// Whether this harness takes a prompt *during* a turn, rather than only at
    /// the boundary between turns. The queue drain's central question: a
    /// mid-turn agent gets the message now, everything else holds it until the
    /// turn ends. Catalog lookup only — never spawns.
    pub fn steers_mid_turn(&self, harness: HarnessId) -> bool {
        self.inner
            .registry
            .descriptors()
            .iter()
            .find(|d| d.id == harness)
            .is_some_and(HarnessDescriptor::steers_mid_turn)
    }

    /// Whether this chat has a turn in flight — streaming, or parked on a
    /// question it is still owed an answer to (see [`is_active`]). A persistent
    /// session parked BETWEEN turns is not: it holds a warm child with nothing
    /// outstanding, and takes the next prompt straight through its mailbox.
    /// When the turn now running started (epoch millis), while one is.
    pub fn turn_started_ms(&self, chat_id: &str) -> Option<i64> {
        lock(&self.inner.statuses)
            .get(chat_id)
            .filter(|session| is_active(session))
            .and_then(|session| session.started_at)
            .map(|started| started.timestamp_millis())
    }

    pub fn turn_in_flight(&self, chat_id: &str) -> bool {
        lock(&self.inner.statuses)
            .get(chat_id)
            .is_some_and(is_active)
    }

    /// Whether the chat's live runtime reports background work (subagents,
    /// background shells) still running — parked or not.
    pub fn holds_background_work(&self, chat_id: &str) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.turn.background_live())
    }

    /// Any run currently working or blocked on input — the auto-updater's
    /// "don't restart from under a session" gate.
    pub fn any_active(&self) -> bool {
        lock(&self.inner.statuses).values().any(is_active)
            || lock(&self.inner.runs)
                .values()
                .any(|r| r.voice_active.live())
    }

    /// A text prompt for `chat_id` would land in the mailbox of a live
    /// turn-boundary agent mid-turn. The agent reads it only after the turn,
    /// but a mailbox delivery writes the user message now — above the reply
    /// still streaming for the message before it. Such prompts belong in the
    /// visible queue. `request` = a Run that may differ from the live config
    /// (one the runtime adopts in place still lands in its mailbox; any other
    /// config restarts the runtime instead, which is no hold).
    pub fn defers_to_turn_end(
        &self,
        chat_id: &str,
        request: Option<(HarnessId, &RunRequest)>,
    ) -> bool {
        // An idle compaction holds every send until it is done, however the
        // agent steers: the next turn should start from the summary.
        if lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.idle_compacting.load(std::sync::atomic::Ordering::Acquire))
        {
            return true;
        }
        if !self.turn_in_flight(chat_id) {
            return false;
        }
        // Compared the way dispatch will compare it.
        let request = request.map(|(id, r)| {
            let mut r = r.clone();
            if let Some(live) = self.live_config_for(chat_id, id) {
                align_with_live(&mut r, &live);
            }
            (id, r)
        });
        let live = lock(&self.inner.runs).get(chat_id).map(|h| {
            (
                h.runtime_config.harness_id,
                h.steerable
                    && request.as_ref().is_none_or(|(id, r)| {
                        h.runtime_config.route(*id, r).is_some() || keeps_runtime(h, *id)
                    }),
            )
        });
        live.is_some_and(|(harness, routable)| routable && !self.steers_mid_turn(harness))
    }

    /// The configuration a send for `chat_id` on `harness_id` lines up
    /// with: the live runtime's, else the chat's last run on that harness.
    fn live_config_for(&self, chat_id: &str, harness_id: HarnessId) -> Option<RunRequest> {
        let live = lock(&self.inner.runs).get(chat_id).map(|h| {
            (h.runtime_config.harness_id == harness_id).then(|| h.runtime_config.request.clone())
        });
        match live {
            Some(live) => live,
            None => self
                .last_request(chat_id)
                .filter(|r| r.harness.is_none_or(|h| h == harness_id)),
        }
    }

    /// Whether an accepted agent update gates the chat's live run, so a new
    /// prompt waits in the queue rather than joining that run's transcript.
    pub fn live_run_update_pending(&self, chat_id: &str) -> bool {
        let harness = lock(&self.inner.runs)
            .get(chat_id)
            .map(|h| h.runtime_config.harness_id);
        harness.is_some_and(|harness| self.inner.registry.update_pending(harness))
    }

    /// The chat's live run accepts steering into its mailbox.
    pub fn live_run_steerable(&self, chat_id: &str) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.steerable && !h.retiring.load(std::sync::atomic::Ordering::Acquire))
    }

    /// The last request dispatched for a chat (steer→new-turn fallback).
    pub fn last_request(&self, chat_id: &str) -> Option<RunRequest> {
        lock(&self.inner.last_requests).get(chat_id).cloned()
    }

    /// Subscribe to a chat's live event stream: returns the journal replay after
    /// `after_seq` plus a live receiver. Subscribe-then-replay ordering means overlap
    /// (dedupe by seq) rather than gaps.
    pub fn subscribe(
        &self,
        chat_id: &str,
        after_seq: u64,
    ) -> Result<(Vec<JournaledEvent>, broadcast::Receiver<JournaledEvent>), EngineError> {
        let rx = {
            let mut hubs = lock(&self.inner.hubs);
            hubs.entry(chat_id.to_string())
                .or_insert_with(|| broadcast::channel(1024).0)
                .subscribe()
        };
        let replay = self
            .inner
            .journal
            .replay(chat_id, after_seq)?
            .into_iter()
            .map(|(seq, event)| JournaledEvent { seq, event })
            .collect();
        Ok((replay, rx))
    }

    /// Local experimental bootstrap. No Submit, empty user entry or title request.
    pub async fn start_idle(
        &self,
        chat_id: &str,
        request: RunRequest,
    ) -> Result<String, EngineError> {
        // A fresh explicit request may renew an identity-invalidated idle
        // process. Never interrupt a native delegated turn to recover voice.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let stale = lock(&self.inner.runs).get(chat_id).map(|run| {
                (
                    run.voice.as_ref().is_some_and(|v| v.invalidated()),
                    run.voice_active.live(),
                )
            });
            match stale {
                Some((true, false)) => {
                    if self.turn_in_flight(chat_id) {
                        return Err(EngineError::Other(
                            "identity changed during delegated work".into(),
                        ));
                    }
                    self.interrupt(chat_id).await?;
                    break;
                }
                Some((true, _)) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(EngineError::Other("voice cleanup in progress".into()));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                _ => break,
            }
        }
        self.dispatch_inner(chat_id, HarnessId::Codex, request, None, false, true)
            .await
    }

    pub(crate) fn take_voice_bridge(
        &self,
        chat_id: &str,
    ) -> Option<(
        zeron_harness::codex::realtime::RealtimeHandle,
        tokio::sync::broadcast::Receiver<zeron_proto::voice::VoiceEvent>,
        Arc<VoiceActivity>,
    )> {
        let mut runs = lock(&self.inner.runs);
        let run = runs.get_mut(chat_id)?;
        Some((
            run.voice.clone()?,
            run.voice.as_ref()?.events.subscribe(),
            run.voice_active.clone(),
        ))
    }

    /// Start (or route) a run for `chat_id`.
    ///
    /// - The user message entry is written to the doc immediately (id = `message_id`).
    /// - A live steerable run receives the prompt as its next turn via the mailbox
    ///   (godspeed's persistent-session routing); otherwise any live run is interrupted
    ///   first — never two runtimes driving one chat.
    pub async fn dispatch(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        request: RunRequest,
        message_id: Option<String>,
    ) -> Result<String, EngineError> {
        self.dispatch_with(chat_id, harness_id, request, message_id, false)
            .await
    }

    /// [`Self::dispatch`] with the startup-crash retry marker: the retry
    /// re-dispatches with `startup_retry = true`, which makes that attempt
    /// final (its own startup death surfaces instead of retrying again).
    /// Boxed future: `drive_run` re-enters this for that retry, and the
    /// erasure breaks the opaque-type cycle the recursion would otherwise form.
    fn dispatch_with<'a>(
        &'a self,
        chat_id: &'a str,
        harness_id: HarnessId,
        request: RunRequest,
        message_id: Option<String>,
        startup_retry: bool,
    ) -> futures::future::BoxFuture<'a, Result<String, EngineError>> {
        Box::pin(self.dispatch_inner(
            chat_id,
            harness_id,
            request,
            message_id,
            startup_retry,
            false,
        ))
    }

    async fn dispatch_inner(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        mut request: RunRequest,
        mut message_id: Option<String>,
        startup_retry: bool,
        idle: bool,
    ) -> Result<String, EngineError> {
        // Project-less chats store a home-relative cwd (the creating device
        // can't know the host's home); expand it here, on the host, where the
        // run spawns, creating a new chat's scratch folder.
        let scratch_root = self
            .inner
            .scratch_root
            .get()
            .cloned()
            .unwrap_or_else(|| crate::repos::home_dir().join(".godspeed").join("scratch"));
        request.cwd = crate::repos::resolve_chat_cwd(&request.cwd, &scratch_root)
            .map_err(EngineError::Other)?;
        // Native-only catalog entries have no portable file fallback. Reject
        // cross-harness delivery before recording or routing the user turn.
        zeron_proto::invocation::validate_harness_invocations(&request.prompt, harness_id)
            .map_err(EngineError::Other)?;
        if take_fresh_session(&mut request) && !idle {
            self.start_fresh_session(chat_id, &request.cwd, message_id.as_deref())
                .await?;
        }
        // Another device's send names the same folder in its own spelling,
        // and leaves out roots it can't pick: run it as the chat runs.
        if let Some(live) = self.live_config_for(chat_id, harness_id) {
            align_with_live(&mut request, &live);
        }
        let routed = lock(&self.inner.runs).get(chat_id).map(|h| {
            let route = h.runtime_config.route(harness_id, &request);
            // Only a new process could apply this request, but this one holds
            // background work: it takes the message under its own
            // configuration instead (`Some(false)`), and the change waits.
            let kept = (!idle && route.is_none() && keeps_runtime(h, harness_id))
                .then(|| h.turn.background_tasks());
            (
                h.run_id.clone(),
                h.steerable && !h.retiring.load(std::sync::atomic::Ordering::Acquire),
                if kept.is_some() { Some(false) } else { route },
                h.steer_tx.clone(),
                h.routed_steers.clone(),
                h.fork_history_sent.clone(),
                h.retiring.clone(),
                kept,
                (
                    h.runtime_config.harness_id,
                    h.runtime_config.request.clone(),
                ),
                h.deferred_config.clone(),
            )
        });
        if let Some((
            run_id,
            steerable,
            route,
            steer_tx,
            ledger,
            history_sent,
            retiring,
            kept,
            (live_harness, live_request),
            deferred,
        )) = routed
        {
            if idle {
                // No prompt rides an idle start, so nothing could carry an
                // in-place reconfiguration: only the runtime as is will do.
                return if route == Some(false) && harness_id == HarnessId::Codex {
                    Ok(run_id)
                } else {
                    Err(EngineError::Other("incompatible live runtime".into()))
                };
            }
            let user_id = message_id.clone().unwrap_or_else(new_id);
            let mut bootstrap = None;
            let same_runtime = route.is_some();
            let reconfigure = route == Some(true);
            let accepted = if steerable && same_runtime {
                bootstrap =
                    self.warm_fork_history(chat_id, harness_id, &request.prompt, &history_sent);
                let delivered = bootstrap.as_deref().unwrap_or(&request.prompt);
                // Warm dispatch uses the same mailbox as explicit steering.
                // Register acceptance before a fast boundary can retire it.
                let message = SteerMessage {
                    // OpenCode must see the canonical selection before it
                    // decodes the provider command: a project-scoped command
                    // can disappear between composer discovery and delivery.
                    prompt: if harness_id == HarnessId::Opencode {
                        delivered.to_owned()
                    } else {
                        zeron_proto::invocation::harness_prompt(delivered, harness_id)
                    },
                    message_id: Some(user_id.clone()),
                    // Images ride the mailbox too: replacing the runtime just
                    // to inline them killed its background work.
                    attachments: request.attachments.clone(),
                    // A changed model/effort/option the live process adopts
                    // in place: replacing it killed its background work.
                    config: reconfigure.then(|| Box::new(request.clone())),
                };
                if let Ok(permit) = steer_tx.reserve().await {
                    // Commit the reserved slot atomically with the update
                    // marker. An accepted update releases the slot instead, and
                    // the prompt takes the fresh-run path behind the update.
                    self.inner
                        .registry
                        .while_update_clear(harness_id, || {
                            let mut pending = lock(&ledger);
                            pending.push_back(RoutedSteer {
                                prompt: request.prompt.clone(),
                                message_id: user_id.clone(),
                                fork_history: bootstrap.is_some(),
                                after_stop: retiring.load(std::sync::atomic::Ordering::Acquire),
                                request: Some(Box::new(request.clone())),
                                idle_compaction: false,
                            });
                            permit.send(message);
                        })
                        .is_some()
                } else {
                    false
                }
            } else {
                false
            };
            if accepted {
                if reconfigure {
                    // The runtime runs this configuration from now on: later
                    // sends compare against it, and a re-dispatch of an
                    // orphaned steer starts from it.
                    if let Some(h) = lock(&self.inner.runs)
                        .get_mut(chat_id)
                        .filter(|h| h.run_id == run_id)
                    {
                        h.runtime_config.request = request.clone();
                    }
                    lock(&self.inner.last_requests).insert(chat_id.to_string(), request.clone());
                }
                // A kept runtime records the change it still owes; any other
                // accepted send runs as the user last asked, owing nothing.
                if let Some(h) = lock(&self.inner.runs)
                    .get_mut(chat_id)
                    .filter(|h| h.run_id == run_id)
                {
                    h.deferred_config = kept.map(|_| request.clone());
                }
                let handle = self.doc_handle(chat_id)?;
                handle.write_user_message(&user_id, &request.prompt, now_ms())?;
                if let Some(tasks) = kept {
                    let changes = config_changes(live_harness, &live_request, harness_id, &request);
                    tracing::info!(
                        chat = %chat_id,
                        background_tasks = tasks,
                        changes = %changes.join("; "),
                        "kept the live harness for its background work; the changed run configuration applies after it"
                    );
                    // One notice per distinct pending change, not per message.
                    let repeated = deferred.as_ref().is_some_and(|previous| {
                        config_changes(harness_id, previous, harness_id, &request).is_empty()
                    });
                    if !repeated {
                        let what = deferred_change_label(&live_request, &request);
                        let text = format!(
                            "Kept the running session ({tasks} background task{}) — the new {what} applies after {}.",
                            if tasks == 1 { "" } else { "s" },
                            if tasks == 1 {
                                "it finishes"
                            } else {
                                "they finish"
                            },
                        );
                        if let Err(err) = handle.doc().push_message(&SessionMessageEntry {
                            id: format!("{user_id}:runtime-kept"),
                            role: MessageRole::System,
                            parts: vec![MessagePart::Text {
                                id: "t0".into(),
                                text,
                            }],
                            created_at: now_ms(),
                            device_id: self.inner.device_id.clone(),
                            status: Some(MessageStatus::Complete),
                            continuation_of: None,
                            duration_ms: None,
                            turn_stats: None,
                        }) {
                            tracing::warn!(chat = %chat_id, error = %err, "kept-runtime notice write failed");
                        }
                    }
                }
                self.note_turn_start(chat_id, &request.cwd);
                if self.is_live(chat_id, &run_id) {
                    if bootstrap.is_some() {
                        history_sent.store(true, std::sync::atomic::Ordering::Release);
                    }
                    // Working BEFORE the lastMessageAt bump: both ride the
                    // workspace doc from this one peer, so causal order makes it
                    // impossible for an observer to hold [new message, old status]
                    // — that gap read as unseen-with-no-live-run = a phantom
                    // "completed" flash on every remote send (2026-07-31).
                    self.set_status(chat_id, SessionStatus::Working, false);
                    self.inner.note_message(chat_id, &request.prompt);
                    return Ok(run_id);
                }
                // The run died around the send. If its exit drain already
                // claimed the entry, that re-dispatch owns the message —
                // otherwise reclaim it and fall through to a fresh run.
                let reclaimed = {
                    let mut ledger = lock(&ledger);
                    let before = ledger.len();
                    ledger.retain(|s| s.message_id != user_id);
                    ledger.len() != before
                };
                if !reclaimed {
                    self.inner.note_message(chat_id, &request.prompt);
                    return Ok(run_id);
                }
                // Keep the already-written doc entry's id for the fresh run
                // below (write_user_message dedupes by id).
                message_id = Some(user_id);
            }
            if !same_runtime {
                let changes = config_changes(live_harness, &live_request, harness_id, &request);
                tracing::info!(
                    chat = %chat_id,
                    changes = %changes.join("; "),
                    deferred = deferred.is_some(),
                    "restarting live harness to apply changed run configuration"
                );
            }
            // Mailbox closed (runtime mid-teardown / non-steering harness) or
            // the routed run died with the message reclaimed, or the launch
            // configuration changed: replace the runtime.
            self.terminate(chat_id).await?;
        }

        // A Stop sent after this message cancelled it while it was on its
        // way: never start the stopped work again in a fresh runtime.
        if let Some(id) = &message_id
            && lock(&self.inner.cancelled_sends)
                .get_mut(chat_id)
                .is_some_and(|ids| ids.remove(id))
        {
            tracing::info!(chat = %chat_id, "message cancelled by a later Stop: not dispatched");
            return Ok(String::new());
        }
        let harness = self
            .inner
            .registry
            .resolve_instance(harness_id, request.instance.as_deref())?;
        let handle = self.doc_handle(chat_id)?;
        let user_id = message_id.unwrap_or_else(new_id);
        if !idle {
            handle.write_user_message(&user_id, &request.prompt, now_ms())?;
        }

        // Engine-owned resume (godspeed sessions.ts:736 — every dispatch read the
        // chat's stored harness session): callers always send `resume: None`;
        // the engine threads the chat's prior harness session back in so a new
        // process (app restart) continues the same harness conversation. The
        // startup-crash retry injects too — a stale id is the harness's
        // problem now (`session/load` falls back to `session/new` internally),
        // and starting the retry fresh silently dropped a good conversation.
        let mut resume_injected = false;
        if request.resume.is_none() {
            request.resume = self.inner.resume_for(chat_id, &request.cwd);
            resume_injected = request.resume.is_some();
        }
        lock(&self.inner.last_requests).insert(chat_id.to_string(), request.clone());

        let run_id = new_id();
        let (steer_tx, steer_rx) = mpsc::channel::<SteerMessage>(32);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (engine_tx, engine_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let pending_inputs: PendingInputs = Arc::new(Mutex::new(HashMap::new()));

        // Input bridge: the harness asks questions; we mint the request id, park the
        // resolver for `respond_input`, and surface the event through the run pipeline.
        let request_input = {
            let pending = pending_inputs.clone();
            let engine_tx = engine_tx.clone();
            Box::new(move |questions: Vec<UserInputQuestion>| {
                let (mut tx, rx) = oneshot::channel();
                let (answer_tx, answer_rx) = oneshot::channel();
                let request_id = new_id();
                lock(&pending).insert(request_id.clone(), answer_tx);
                let _ = engine_tx.send(AgentEvent::InputRequested {
                    request_id: request_id.clone(),
                    questions,
                });
                let pending = pending.clone();
                let engine_tx = engine_tx.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        // A dropped resolver stays an error for the harness, as before.
                        answer = answer_rx => if let Ok(answer) = answer { let _ = tx.send(answer); },
                        _ = tx.closed() => {
                            lock(&pending).remove(&request_id);
                            let _ = engine_tx.send(AgentEvent::InputResolved { request_id });
                        }
                    }
                });
                rx
            })
        };
        let interrupt_token = CancellationToken::new();
        let turn = TurnControl::default();
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fork_history_sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (voice_handle, realtime, _voice_events) = zeron_harness::codex::realtime::channel();
        let voice_active = Arc::new(VoiceActivity::default());
        let controls = RunControls {
            realtime: (harness_id == HarnessId::Codex).then_some(realtime),
            execution_lease: None,
            request_input,
            steering: steer_rx,
            interrupt: interrupt_token.clone(),
            turn: turn.clone(),
        };

        lock(&self.inner.runs).insert(
            chat_id.to_string(),
            RunHandle {
                voice: (harness_id == HarnessId::Codex).then_some(voice_handle),
                voice_active: voice_active.clone(),
                run_id: run_id.clone(),
                steerable: harness.supports_steering(),
                runtime_config: RuntimeConfig::new(harness_id, &request, harness.clone()),
                steer_tx,
                interrupt_token,
                stops_turn_in_place: harness.supports_steering() && harness.stops_turn_in_place(),
                steer_stops_tool: harness.supports_steering()
                    && harness.stops_turn_in_place()
                    && harness.steer_stops_tool(),
                open_tools: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                redeliver_on_stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                redeliver: Arc::new(Mutex::new(Vec::new())),
                turn: turn.clone(),
                started: started.clone(),
                cancel: cancel_tx,
                engine_tx,
                pending_inputs,
                routed_steers: Arc::new(Mutex::new(std::collections::VecDeque::new())),
                fork_history_sent: fork_history_sent.clone(),
                retiring: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                deferred_config: None,
                idle_compacting: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            },
        );
        self.set_status(
            chat_id,
            if idle {
                SessionStatus::Idle
            } else {
                SessionStatus::Working
            },
            true,
        );
        // AFTER Working (same causal-order guarantee as the steer path): the
        // lastMessageAt bump must never be observable ahead of the live run.
        if !idle {
            self.inner.note_message(chat_id, &request.prompt);
        }

        // Name the chat NOW, off the first prompt — not after the first
        // exchange completes ("called New session for a long time for no
        // reason"; the titler only needs the prompt and skips titled chats;
        // the Done-time call below stays as the retry for a failed
        // generation).
        if !idle && let Some(titles) = self.inner.titles.get() {
            titles.maybe_generate(
                chat_id,
                harness_id,
                &request.prompt,
                &request.cwd,
                self.inner.doc_host(),
            );
        }

        tokio::spawn(drive_run(
            self.inner.clone(),
            chat_id.to_string(),
            run_id.clone(),
            harness,
            request,
            handle.writer(),
            controls,
            engine_rx,
            cancel_rx,
            RunResumeState {
                idle,
                voice_active,
                user_message_id: user_id,
                resume_injected,
                startup_retry,
                fork_history_sent,
                started,
            },
            turn,
        ));
        Ok(run_id)
    }

    /// A warm send's prompt with the fork's copied history in front, when the
    /// live provider session never received it (the fork's first turns were
    /// native commands) and no earlier send in this runtime carries it
    /// (`sent`). `None` = send the prompt as is.
    fn warm_fork_history(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        prompt: &str,
        sent: &std::sync::atomic::AtomicBool,
    ) -> Option<String> {
        if sent.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let session = lock(&self.inner.harness_sessions)
            .get(chat_id)
            .map(|known| known.session_id.clone())
            .filter(|id| !id.is_empty());
        let handle = self.doc_handle(chat_id).ok()?;
        self.inner.fork_history_prompt(
            chat_id,
            handle.doc(),
            harness_id,
            prompt,
            None,
            ProviderSession::Continued(session.as_deref()),
        )
    }

    /// Push a steer prompt into the live run's mailbox. `NotSteerable` when no live
    /// steerable run exists — the caller (command executor) dispatches a new turn.
    pub async fn steer(
        &self,
        chat_id: &str,
        prompt: &str,
        message_id: Option<String>,
    ) -> Result<SteerOutcome, EngineError> {
        self.steer_at(chat_id, prompt, message_id, now_ms()).await
    }

    pub(crate) async fn steer_at(
        &self,
        chat_id: &str,
        prompt: &str,
        message_id: Option<String>,
        issued_at: i64,
    ) -> Result<SteerOutcome, EngineError> {
        self.steer_with(chat_id, prompt, Vec::new(), message_id, issued_at)
            .await
    }

    /// [`Self::steer_at`] carrying files: `attachments` (this device's
    /// paths) ride the mailbox with the prompt, so a driver that inlines
    /// images delivers them as images, as a run's do.
    pub(crate) async fn steer_with(
        &self,
        chat_id: &str,
        prompt: &str,
        attachments: Vec<String>,
        message_id: Option<String>,
        issued_at: i64,
    ) -> Result<SteerOutcome, EngineError> {
        let target = lock(&self.inner.runs)
            .get(chat_id)
            .filter(|h| h.steerable && !h.retiring.load(std::sync::atomic::Ordering::Acquire))
            .map(|h| {
                (
                    h.run_id.clone(),
                    h.runtime_config.harness_id,
                    h.steer_tx.clone(),
                    h.routed_steers.clone(),
                    h.fork_history_sent.clone(),
                    h.retiring.clone(),
                )
            });
        let Some((run_id, harness_id, steer_tx, ledger, history_sent, retiring)) = target else {
            return Ok(SteerOutcome::NotSteerable);
        };
        zeron_proto::invocation::validate_harness_invocations(prompt, harness_id)
            .map_err(EngineError::Other)?;
        let user_id = message_id.unwrap_or_else(new_id);
        let bootstrap = self.warm_fork_history(chat_id, harness_id, prompt, &history_sent);
        let delivered = bootstrap.as_deref().unwrap_or(prompt);
        // A steer runs on the configuration live now; record it with the
        // message so a re-dispatch keeps it.
        let sent_with = self.last_request(chat_id).map(|mut request| {
            request.prompt = prompt.to_string();
            request.attachments = attachments.clone();
            Box::new(request)
        });
        let message = SteerMessage {
            prompt: if harness_id == HarnessId::Opencode {
                delivered.to_owned()
            } else {
                zeron_proto::invocation::harness_prompt(delivered, harness_id)
            },
            message_id: Some(user_id.clone()),
            attachments,
            config: None,
        };
        // Saturation is backpressure, not a dead runtime. Waiting for room
        // preserves the live process and every accepted message in a burst.
        let Ok(permit) = steer_tx.reserve().await else {
            return Ok(SteerOutcome::NotSteerable);
        };
        let accepted = self.inner.registry.while_update_clear(harness_id, || {
            // Serialize mailbox acceptance with confirmation and Done-time
            // inspection: a fast consumer must never outrun its ledger entry.
            // The update marker is checked in the same critical section, so an
            // accepted update releases the reserved slot instead.
            let mut pending = lock(&ledger);
            pending.push_back(RoutedSteer {
                prompt: prompt.to_string(),
                message_id: user_id.clone(),
                fork_history: bootstrap.is_some(),
                after_stop: retiring.load(std::sync::atomic::Ordering::Acquire),
                request: sent_with,
                idle_compaction: false,
            });
            permit.send(message);
        });
        if accepted.is_none() {
            return Ok(SteerOutcome::DeferredByUpdate);
        }
        let handle = self.doc_handle(chat_id)?;
        handle.write_user_message(&user_id, prompt, issued_at.min(now_ms()))?;
        // A routed steer is a turn too. Fired here (not only on the confirmed
        // path) — a reclaim falls back to dispatch, which just re-snapshots.
        if let Some(request) = self.last_request(chat_id) {
            self.note_turn_start(chat_id, &request.cwd);
        }
        if self.is_live(chat_id, &run_id) {
            if bootstrap.is_some() {
                history_sent.store(true, std::sync::atomic::Ordering::Release);
            }
            self.set_status(chat_id, SessionStatus::Working, false);
            self.inner.note_message(chat_id, prompt);
            return Ok(SteerOutcome::Accepted);
        }
        // The run died around the send. Exit drain claimed the entry → its
        // re-dispatch owns the message; still ours → reclaim and report
        // NotSteerable so the executor falls back to a fresh dispatch
        // (same message id — the doc entry dedupes).
        let reclaimed = {
            let mut ledger = lock(&ledger);
            let before = ledger.len();
            ledger.retain(|s| s.message_id != user_id);
            ledger.len() != before
        };
        if reclaimed {
            return Ok(SteerOutcome::NotSteerable);
        }
        self.inner.note_message(chat_id, prompt);
        Ok(SteerOutcome::Accepted)
    }

    /// Whether a steer for the chat would stop its turn first: a tool call
    /// is open (a command running, a wait) in a live turn whose runtime
    /// stops turns in place and opted in ([`Harness::steer_stops_tool`]).
    /// Never while the agent waits on a question: answering it is the way
    /// on.
    pub fn steer_stops_tool(&self, chat_id: &str) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        if !self.turn_in_flight(chat_id) {
            return false;
        }
        lock(&self.inner.runs).get(chat_id).is_some_and(|h| {
            h.steer_stops_tool
                && h.steerable
                && h.started.load(Acquire)
                && !h.retiring.load(Acquire)
                && h.open_tools.load(Acquire) > 0
                && lock(&h.pending_inputs).is_empty()
        })
    }

    /// An explicit steer, read by the agent at once. While a tool call is
    /// open ([`Self::steer_stops_tool`]) the turn is stopped in place first:
    /// the foreground call ends, the runtime and its background work (shells,
    /// terminals, agents) stay, and the prompt starts the next turn in that
    /// same runtime. Steers sent earlier that the stop cancelled go first,
    /// under their own ids. Otherwise, or when the stop doesn't settle, it
    /// is an ordinary steer ([`Self::steer_at`]), read at the next step
    /// boundary. Nothing here tears a runtime down.
    ///
    /// A message from another chat never stops the turn: Claude Code words
    /// every interrupt as the person rejecting the tool call and telling the
    /// agent to stop and wait, so the agent would take the other chat's
    /// message as an order to stop. It waits for the step boundary instead.
    pub(crate) async fn steer_now(
        &self,
        chat_id: &str,
        prompt: &str,
        attachments: Vec<String>,
        message_id: Option<String>,
        issued_at: i64,
    ) -> Result<SteerOutcome, EngineError> {
        let from_another_chat = zeron_proto::agent_messages::agent_message_sender(prompt).is_some();
        if !from_another_chat
            && self.steer_stops_tool(chat_id)
            && self.stop_turn_keeping_runtime(chat_id).await
        {
            let earlier = lock(&self.inner.runs)
                .get(chat_id)
                .map(|h| std::mem::take(&mut *lock(&h.redeliver)))
                .unwrap_or_default();
            for steer in earlier {
                let attachments = steer
                    .request
                    .as_ref()
                    .map(|r| r.attachments.clone())
                    .unwrap_or_default();
                let outcome = self
                    .steer_with(
                        chat_id,
                        &steer.prompt,
                        attachments,
                        Some(steer.message_id),
                        now_ms(),
                    )
                    .await?;
                if outcome != SteerOutcome::Accepted {
                    tracing::warn!(chat = %chat_id, ?outcome, "an earlier steer didn't go again after the stop");
                }
            }
        }
        self.steer_with(chat_id, prompt, attachments, message_id, issued_at)
            .await
    }

    /// End the in-flight turn in place for a steer, keeping the runtime and
    /// its background work. Unlike [`Self::stop_turn`] it never falls back
    /// to tearing the runtime down: false when the run can't stop in place
    /// or the stop doesn't settle, and the steer then waits its turn.
    async fn stop_turn_keeping_runtime(&self, chat_id: &str) -> bool {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, Release};
        const STOP_SETTLE: std::time::Duration = std::time::Duration::from_secs(15);
        let target = lock(&self.inner.runs)
            .get(chat_id)
            .filter(|h| {
                h.stops_turn_in_place && h.started.load(Acquire) && !h.retiring.load(Acquire)
            })
            .map(|h| {
                (
                    h.run_id.clone(),
                    h.turn.clone(),
                    h.redeliver_on_stop.clone(),
                )
            });
        let Some((run_id, turn, redeliver_on_stop)) = target else {
            return false;
        };
        if !self.turn_in_flight(chat_id) {
            return false;
        }
        redeliver_on_stop.store(true, Release);
        turn.stop_turn();
        let deadline = tokio::time::Instant::now() + STOP_SETTLE;
        while tokio::time::Instant::now() < deadline {
            if !self.is_live(chat_id, &run_id) {
                return false;
            }
            if !self.turn_in_flight(chat_id) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // Not settled: a late stop clears its steers as any stop does.
        redeliver_on_stop.swap(false, AcqRel);
        tracing::warn!(chat = %chat_id, "a steer's turn stop did not settle; it waits for the turn");
        false
    }

    /// A Stop acting now cancels these messages, sent before it but still
    /// on their way: one that reaches dispatch after the runtime went down
    /// is dropped rather than run in a fresh runtime.
    pub fn cancel_sent_messages(&self, chat_id: &str, message_ids: Vec<String>) {
        if message_ids.is_empty() {
            return;
        }
        lock(&self.inner.cancelled_sends)
            .entry(chat_id.to_string())
            .or_default()
            .extend(message_ids);
    }

    /// The user's Stop: a hard boundary. The in-flight turn ends `aborted`
    /// and the runtime goes with it — background subagents, background
    /// shells, everything the agent runs. The next message resumes the
    /// conversation in a fresh process. (Sending, steering and switching
    /// models never come here: they keep the runtime and its work.)
    pub async fn interrupt(&self, chat_id: &str) -> Result<bool, EngineError> {
        self.terminate(chat_id).await
    }

    /// End the in-flight turn so another prompt can take its place ("send
    /// now"), keeping the runtime and its background work. Its streaming
    /// entry is stamped `aborted`; this waits (bounded) for that settlement
    /// so callers observe a consistent doc. Returns whether there was a turn
    /// (or runtime) to stop.
    ///
    /// A driver that [`Harness::stops_turn_in_place`] ends only the turn: the
    /// runtime parks with its background work — subagents, background shells
    /// — still running, and the next prompt routes into it. Drivers without
    /// that, runs whose harness has not started yet, and stops that do not
    /// settle fall back to [`Self::terminate`].
    pub async fn stop_turn(&self, chat_id: &str) -> Result<bool, EngineError> {
        const STOP_SETTLE: std::time::Duration = std::time::Duration::from_secs(15);
        let target = lock(&self.inner.runs)
            .get(chat_id)
            .filter(|h| {
                h.stops_turn_in_place && h.started.load(std::sync::atomic::Ordering::Acquire)
            })
            .map(|h| (h.run_id.clone(), h.turn.clone(), h.pending_inputs.clone()));
        let Some((run_id, turn, pending)) = target else {
            return self.terminate(chat_id).await;
        };
        if !self.turn_in_flight(chat_id) {
            return Ok(false); // parked between turns: nothing to stop
        }
        // Unpark questions first: the stopped turn can never be answered.
        let parked: Vec<_> = lock(&pending).drain().map(|(_, tx)| tx).collect();
        for tx in parked {
            let _ = tx.send(Vec::new());
        }
        turn.stop_turn();
        let deadline = tokio::time::Instant::now() + STOP_SETTLE;
        while tokio::time::Instant::now() < deadline {
            if !self.is_live(chat_id, &run_id) || !self.turn_in_flight(chat_id) {
                return Ok(true);
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tracing::warn!(chat = %chat_id, "turn stop did not settle; tearing the runtime down");
        self.terminate(chat_id).await
    }

    /// Tear the chat's live runtime down (protocol interrupt, then the
    /// child). The run settles with a synthetic `Done{interrupted}` and its
    /// streaming entry stamped `aborted`; this waits (bounded) for that
    /// settlement. Background work the runtime held dies with it.
    pub async fn terminate(&self, chat_id: &str) -> Result<bool, EngineError> {
        let target = lock(&self.inner.runs).get(chat_id).map(|h| {
            (
                h.run_id.clone(),
                h.interrupt_token.clone(),
                h.cancel.clone(),
                h.pending_inputs.clone(),
                h.routed_steers.clone(),
                h.retiring.clone(),
            )
        });
        let Some((run_id, token, cancel, pending, ledger, retiring)) = target else {
            return Ok(false);
        };
        // From here the runtime takes no prompt: a send now starts a fresh
        // runtime, and one that raced into this mailbox is re-dispatched.
        {
            let _order = lock(&ledger);
            retiring.store(true, std::sync::atomic::Ordering::Release);
        }
        // Publish cancellation BEFORE waking the harness. Otherwise a fast
        // EOF after token.cancel() can beat this watch notification and be
        // classified as an error instead of an interrupted turn.
        let _ = cancel.send(true);
        // Unpark questions before harness teardown, which can await them.
        let parked: Vec<_> = lock(&pending).drain().map(|(_, tx)| tx).collect();
        for tx in parked {
            let _ = tx.send(Vec::new());
        }
        // Harness-level interrupt (protocol + child teardown) …
        token.cancel();
        // Bounded settle wait (the run task appends Done + stamps `aborted`).
        for _ in 0..500 {
            if !self.is_live(chat_id, &run_id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok(true)
    }

    /// `/clear`: end the chat's provider session so the send that asked for
    /// it starts a new one. The live runtime goes (its process holds the old
    /// conversation), the stored session is tombstoned, and a marker entry
    /// bounds what any history replay may carry into the new session. The
    /// doc host may already have written the send's own message: the marker
    /// goes before it.
    async fn start_fresh_session(
        &self,
        chat_id: &str,
        cwd: &str,
        message_id: Option<&str>,
    ) -> Result<(), EngineError> {
        self.terminate(chat_id).await?;
        lock(&self.inner.harness_sessions).insert(
            chat_id.to_string(),
            HarnessSessionRef {
                session_id: String::new(),
                cwd: cwd.to_string(),
            },
        );
        if let Some(ws) = self.inner.workspace() {
            ws.set_chat_harness_session(chat_id, "", cwd);
        }
        let handle = self.doc_handle(chat_id)?;
        let doc = handle.doc();
        doc.clear_carried_context()?;
        doc.clear_context_usage()?;
        let id = format!("{}{}", zeron_doc::FRESH_SESSION_ENTRY_PREFIX, new_id());
        let marker = SessionMessageEntry {
            id,
            role: MessageRole::System,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: "New session".into(),
            }],
            created_at: now_ms(),
            device_id: self.inner.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            turn_stats: None,
        };
        match message_id {
            Some(before) => doc.push_message_before(&marker, before)?,
            None => doc.push_message(&marker)?,
        }
        tracing::info!(chat = %chat_id, "starting a fresh provider session");
        Ok(())
    }

    /// Whether the chat has a run on this device (one `inject_event` can reach).
    pub fn has_run(&self, chat_id: &str) -> bool {
        lock(&self.inner.runs).contains_key(chat_id)
    }

    /// Fold an engine-made event (a `show_visual` page, a `show_image` image)
    /// into the chat's live run, after whatever the harness streamed so far.
    /// Returns `false` when the chat has no run on this device.
    pub fn inject_event(&self, chat_id: &str, event: AgentEvent) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.engine_tx.send(event).is_ok())
    }

    /// Ask the user on the chat's live turn, as a harness would through its
    /// input bridge (an engine-made approval card: the preview tools'
    /// network approval). `None` when the chat has no run on this device.
    /// Like the bridge, a run that ends first answers with nothing.
    pub fn ask_input(
        &self,
        chat_id: &str,
        questions: Vec<UserInputQuestion>,
    ) -> Option<oneshot::Receiver<Vec<UserInputAnswer>>> {
        let runs = lock(&self.inner.runs);
        let handle = runs.get(chat_id)?;
        let (tx, rx) = oneshot::channel();
        let request_id = new_id();
        lock(&handle.pending_inputs).insert(request_id.clone(), tx);
        if handle
            .engine_tx
            .send(AgentEvent::InputRequested {
                request_id: request_id.clone(),
                questions,
            })
            .is_err()
        {
            lock(&handle.pending_inputs).remove(&request_id);
            return None;
        }
        Some(rx)
    }

    /// Resolve a pending `request_input` question set. Returns `false` when no such
    /// request is pending (unknown id, or the run already settled).
    pub fn respond_input(
        &self,
        chat_id: &str,
        request_id: &str,
        answers: Vec<UserInputAnswer>,
    ) -> Result<bool, EngineError> {
        let target = lock(&self.inner.runs)
            .get(chat_id)
            .map(|h| (h.pending_inputs.clone(), h.engine_tx.clone()));
        let Some((pending, engine_tx)) = target else {
            return Ok(false);
        };
        let Some(resolver) = lock(&pending).remove(request_id) else {
            return Ok(false);
        };
        let _ = resolver.send(answers);
        let _ = engine_tx.send(AgentEvent::InputResolved {
            request_id: request_id.to_string(),
        });
        if let Some(listener) = self.inner.input_listener.get() {
            listener(chat_id);
        }
        Ok(true)
    }

    /// Boot recovery: for every journal whose last event is not `Done` (a run died
    /// mid-stream), stamp this device's abandoned `streaming` doc entries `aborted`
    /// with a VISIBLE "Run interrupted by engine restart" error part, close the
    /// journal with a synthetic `Done{interrupted}` — and then PICK THE RUN BACK
    /// UP: a fresh crashed turn with revival budget left is re-dispatched against
    /// the remembered harness session (godspeed: "not just eulogized";
    /// `MAX_AUTO_RESUME` = 3 consecutive revivals, fresh = crashed < 12h ago).
    pub fn recover_stale(&self) -> Result<usize, EngineError> {
        const MAX_AUTO_RESUME: u32 = 3;
        const RESUME_FRESH_MS: i64 = 12 * 60 * 60 * 1000;

        let stale = self.inner.journal.stale_sessions()?;
        let mut recovered = 0usize;
        for chat_id in stale {
            if lock(&self.inner.runs).contains_key(&chat_id) {
                continue; // a live run owns this journal
            }
            let handle = self.doc_handle(&chat_id)?;
            // Harness continuity first: the crashed run's session id may only
            // exist in the journal (the debounced workspace-row write may
            // never have landed) — remember it so the revived run resumes the
            // same harness conversation (godspeed recoverDraft, sessions.ts:538).
            if let Some((session_id, cwd)) = self.inner.journal_harness_session(&chat_id) {
                self.inner
                    .remember_harness_session(&chat_id, &session_id, &cwd);
            }
            // The revival prompt: the last user message (idempotent re-dispatch
            // under the SAME id — `write_user_message` dedupes by id, so the
            // transcript never shows a duplicate).
            let prompt = handle.doc().read_entries().ok().and_then(|entries| {
                entries
                    .iter()
                    .rev()
                    .find(|e| e.role == MessageRole::User)
                    .and_then(|e| {
                        e.parts.iter().find_map(|p| match p {
                            MessagePart::Text { text, .. } => Some((e.id.clone(), text.clone())),
                            _ => None,
                        })
                    })
            });
            let attempts = self.inner.journal.resume_attempts(&chat_id);
            // Fresh: the crashed reply's streaming entry is recent — or no
            // reply entry reached disk at all (the doc saves on a debounce,
            // and a kill moments into the turn leaves the user's message as
            // the transcript's last word), and that message is recent.
            let fresh = handle
                .doc()
                .read_entries()
                .ok()
                .and_then(|entries| {
                    entries
                        .iter()
                        .rev()
                        .find(|e| e.status == Some(MessageStatus::Streaming))
                        .or_else(|| entries.last().filter(|e| e.role == MessageRole::User))
                        .map(|e| now_ms() - e.created_at < RESUME_FRESH_MS)
                })
                .unwrap_or(false);
            let will_resume = fresh && prompt.is_some() && attempts < MAX_AUTO_RESUME;

            let note = if will_resume {
                "Run interrupted by engine restart — resuming"
            } else {
                "Run interrupted by engine restart"
            };
            let done = AgentEvent::Done {
                status: DoneStatus::Interrupted,
                result: None,
                error: Some(note.into()),
                session_id: None,
            };
            self.inner.publish(&chat_id, &done);
            let stamped = handle.mark_abandoned_streams(note)?.len();
            self.set_status(&chat_id, SessionStatus::Idle, false);
            tracing::info!(chat = %chat_id, stamped, will_resume, attempts, "recovered stale session journal");
            recovered += 1;

            if !will_resume {
                continue;
            }
            let attempt = self.inner.journal.note_resume_attempt(&chat_id);
            let (user_id, prompt_text) = prompt.expect("gated by will_resume");
            let sessions = self.clone();
            tokio::spawn(async move {
                let Some(host) = sessions.inner.doc_host() else {
                    return;
                };
                let request = sessions
                    .last_request(&chat_id)
                    .or_else(|| host.request_from_chat_row(&chat_id, &prompt_text))
                    // Last resort: the journal's own cwd (godspeed's draft config)
                    // — a crash can predate the debounced workspace-row write.
                    .or_else(|| {
                        let (_, cwd) = sessions.inner.journal_harness_session(&chat_id)?;
                        Some(RunRequest {
                            instance: None,
                            mcp: None,
                            prompt: String::new(),
                            harness: None,
                            model: None,
                            reasoning: None,
                            model_options: Default::default(),
                            cwd,
                            sandbox: zeron_proto::SandboxLevel::WorkspaceWrite,
                            auto_approve: false,
                            attachments: Vec::new(),
                            resume: None,
                            worktree: None,
                            access: None,
                            env: Default::default(),
                        })
                    });
                let Some(mut request) = request else {
                    tracing::warn!(chat = %chat_id, "auto-resume skipped: no run config");
                    return;
                };
                request.prompt = prompt_text;
                request.resume = None; // dispatch re-injects the remembered session
                request.attachments = Vec::new();
                let harness_id = host.harness_for_request(&chat_id, &request);
                match host
                    .dispatch_with_source_context(
                        &sessions,
                        &chat_id,
                        harness_id,
                        request,
                        Some(user_id),
                    )
                    .await
                {
                    Ok(_) => {
                        tracing::info!(chat = %chat_id, attempt, "auto-resumed crashed run")
                    }
                    Err(err) => {
                        tracing::warn!(chat = %chat_id, error = %err, "auto-resume dispatch failed")
                    }
                }
            });
        }
        Ok(recovered)
    }

    /// Graceful shutdown: interrupt every live run so streaming entries settle.
    pub async fn shutdown(&self) {
        self.inner
            .shutting_down
            .store(true, std::sync::atomic::Ordering::Release);
        self.inner.voice.retire();
        let chats: Vec<String> = lock(&self.inner.runs).keys().cloned().collect();
        for chat_id in chats {
            if let Err(err) = self.terminate(&chat_id).await {
                tracing::warn!(chat = %chat_id, error = %err, "shutdown interrupt failed");
            }
        }
        // Lines still waiting to be written (`run_journal`'s batching).
        self.inner.journal.flush_all();
    }

    fn is_live(&self, chat_id: &str, run_id: &str) -> bool {
        lock(&self.inner.runs)
            .get(chat_id)
            .is_some_and(|h| h.run_id == run_id)
    }

    fn set_status(&self, chat_id: &str, status: SessionStatus, fresh_start: bool) {
        self.inner.set_status(chat_id, status, fresh_start);
    }
}

impl Inner {
    /// Journal + broadcast one event (the two unconditional legs of the pipeline).
    /// Sanitize before ANY journal/publish path, including nested subagent events.
    async fn prepare_generated_image(
        &self,
        chat_id: &str,
        event: AgentEvent,
        seen: &mut std::collections::HashSet<String>,
    ) -> Vec<AgentEvent> {
        let mut parents = Vec::new();
        let mut leaf = event;
        while let AgentEvent::Subagent {
            parent_tool_use_id,
            event,
        } = leaf
        {
            parents.push(parent_tool_use_id);
            leaf = *event;
        }
        let events = if let AgentEvent::GeneratedImage { id, path, .. } = leaf {
            let key = std::iter::once(chat_id)
                .chain(parents.iter().map(String::as_str))
                .chain(std::iter::once(id.as_str()))
                .collect::<Vec<_>>()
                .join("\0");
            if seen.contains(&key) {
                return vec![];
            }
            let result = if let Some((uploads, allowed_root)) = self.generated_images.get() {
                let uploads = uploads.clone();
                let root = allowed_root.clone();
                let stable_key = key.clone();
                tokio::task::spawn_blocking(move || {
                    uploads.import_generated_image(std::path::Path::new(&path), &root, &stable_key)
                })
                .await
                .unwrap_or_else(|err| Err(EngineError::Other(err.to_string())))
            } else {
                Err(EngineError::Other(
                    "Generated image intake is not configured".into(),
                ))
            };
            match result {
                Ok(image) => {
                    seen.insert(key);
                    vec![AgentEvent::GeneratedImage {
                        id,
                        path: image.path,
                        name: image.name,
                        mime_type: image.mime_type,
                    }]
                }
                Err(err) => {
                    tracing::warn!(chat = %chat_id, error = %err, "generated image import failed");
                    vec![
                        AgentEvent::ToolResult {
                            id: id.strip_suffix(":image").unwrap_or(&id).into(),
                            is_error: true,
                            output: None,
                            diff: None,
                        },
                        AgentEvent::Error {
                            message: "Generated image unavailable".into(),
                        },
                    ]
                }
            }
        } else {
            vec![leaf]
        };
        events
            .into_iter()
            .map(|mut event| {
                for parent in parents.iter().rev() {
                    event = AgentEvent::Subagent {
                        parent_tool_use_id: parent.clone(),
                        event: Box::new(event),
                    };
                }
                event
            })
            .collect()
    }

    fn publish(&self, chat_id: &str, event: &AgentEvent) -> u64 {
        let seq = match self.journal.append(chat_id, event) {
            Ok(seq) => seq,
            Err(err) => {
                tracing::error!(chat = %chat_id, error = %err, "journal append failed");
                0
            }
        };
        if let Some(hub) = lock(&self.hubs).get(chat_id) {
            let _ = hub.send(JournaledEvent {
                seq,
                event: event.clone(),
            });
        }
        seq
    }

    /// Bump the session's freshness on stream activity WITHOUT a status
    /// transition. Long silent-LOOKING stretches (thinking heartbeats, a big
    /// tool input being generated) still carry events — the UI's 45s
    /// staleness gate must not flip "Working" off mid-run. Throttled: a
    /// workspace-doc mirror per delta would be far too chatty.
    fn touch_session(&self, chat_id: &str) {
        const TOUCH_THROTTLE_MS: i64 = 10_000;
        let now = Utc::now();
        let session = {
            let mut statuses = lock(&self.statuses);
            let Some(entry) = statuses.get_mut(chat_id) else {
                return;
            };
            let age = now
                .signed_duration_since(entry.updated_at)
                .num_milliseconds();
            if age < TOUCH_THROTTLE_MS {
                return;
            }
            entry.updated_at = now;
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
            self.sessions_tx.send_replace(list);
            session
        };
        if let Some(ws) = self.workspace() {
            ws.record_session(&session);
        }
    }

    fn set_status(&self, chat_id: &str, status: SessionStatus, fresh_start: bool) {
        self.set_status_with_completion(chat_id, status, fresh_start, None);
    }

    /// Publish how many subagents of `chat_id` are streaming. A change is
    /// mirrored like any status transition (it doubles as a heartbeat); an
    /// unchanged count is a no-op, and a chat without a status row has
    /// nothing to badge yet.
    fn set_running_subagents(&self, chat_id: &str, running: usize) {
        let running = u32::try_from(running).unwrap_or(u32::MAX);
        let session = {
            let mut statuses = lock(&self.statuses);
            let Some(entry) = statuses.get_mut(chat_id) else {
                return;
            };
            if entry.running_subagents == running {
                return;
            }
            entry.running_subagents = running;
            entry.updated_at = Utc::now();
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
            self.sessions_tx.send_replace(list);
            session
        };
        if let Some(ws) = self.workspace() {
            ws.record_session(&session);
        }
    }

    /// Publish how many background tasks `chat_id`'s runtime reports (see
    /// [`BackgroundReport`]). Same discipline as
    /// [`Self::set_running_subagents`]: a change is mirrored, an unchanged
    /// count is a no-op.
    fn set_background_tasks(&self, chat_id: &str, tasks: usize) {
        let tasks = u32::try_from(tasks).unwrap_or(u32::MAX);
        let session = {
            let mut statuses = lock(&self.statuses);
            let Some(entry) = statuses.get_mut(chat_id) else {
                return;
            };
            if entry.background_tasks == tasks {
                return;
            }
            entry.background_tasks = tasks;
            entry.updated_at = Utc::now();
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
            self.sessions_tx.send_replace(list);
            session
        };
        if let Some(ws) = self.workspace() {
            ws.record_session(&session);
        }
    }

    fn has_pending_steers(&self, chat_id: &str, run_id: &str) -> bool {
        lock(&self.runs)
            .get(chat_id)
            .filter(|h| h.run_id == run_id)
            .is_some_and(|h| !lock(&h.routed_steers).is_empty())
    }

    /// Publish the completion marker atomically with the settled status. Keep
    /// it on subsequent Working/heartbeat rows for coalesced and remote watches.
    fn set_status_with_completion(
        &self,
        chat_id: &str,
        status: SessionStatus,
        fresh_start: bool,
        completed_turn: Option<String>,
    ) {
        self.write_status(chat_id, status, fresh_start, completed_turn, false);
    }

    /// `AwaitingInput`, flagged when the pending request is a permission
    /// approval ("Needs approval" on every device's sidebar).
    fn set_awaiting_input(&self, chat_id: &str, approval: bool) {
        self.write_status(chat_id, SessionStatus::AwaitingInput, false, None, approval);
    }

    fn write_status(
        &self,
        chat_id: &str,
        status: SessionStatus,
        fresh_start: bool,
        completed_turn: Option<String>,
        awaiting_approval: bool,
    ) {
        let now = Utc::now();
        let session = {
            let mut statuses = lock(&self.statuses);
            let entry = statuses
                .entry(chat_id.to_string())
                .or_insert_with(|| Session {
                    last_completed_turn: None,
                    chat_id: chat_id.to_string(),
                    device_id: self.device_id.clone(),
                    status,
                    started_at: None,
                    updated_at: now,
                    running_subagents: 0,
                    background_tasks: 0,
                    awaiting_approval: false,
                });
            // `started_at` is the elapsed-timer base and must only ever mean
            // "this turn". Entering Working from a settled state always
            // restamps (a steer into a parked session is a NEW turn — reusing
            // the old base showed the previous turn's 30min on send), and a
            // settled session drops its base entirely so no later reader can
            // resurrect a stale elapsed.
            let was_active = matches!(
                entry.status,
                SessionStatus::Working | SessionStatus::AwaitingInput
            );
            if let Some(turn) = completed_turn {
                entry.last_completed_turn = Some(turn);
            }
            entry.status = status;
            entry.updated_at = now;
            entry.awaiting_approval = status == SessionStatus::AwaitingInput && awaiting_approval;
            match status {
                SessionStatus::Working if fresh_start || !was_active => {
                    entry.started_at = Some(now);
                }
                SessionStatus::Working | SessionStatus::AwaitingInput => {}
                SessionStatus::Idle | SessionStatus::Errored => {
                    entry.started_at = None;
                }
            }
            let session = entry.clone();
            let mut list: Vec<Session> = statuses.values().cloned().collect();
            list.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
            // send_replace: keep the current value fresh even with no receivers,
            // so late WatchSessions subscribers see the last transition.
            self.sessions_tx.send_replace(list);
            session
        };
        // Mirror the transition into the workspace doc's session-status row so
        // remote devices' sidebars show this run (staleness-checked client-side).
        if let Some(ws) = self.workspace() {
            ws.record_session(&session);
        }
    }

    /// The doc host, once wired. `None` before assembly or after retirement.
    fn doc_host(&self) -> Option<DocHost> {
        lock(&self.doc_host).clone()
    }

    /// A message the user already sent follows the turn that is ending
    /// (see [`crate::doc_host::ChatDocHandle::continues_with_sent_message`]).
    fn continues_with_sent_message(&self, chat_id: &str) -> bool {
        self.doc_host()
            .and_then(|host| host.open(chat_id).ok())
            .is_some_and(|handle| handle.continues_with_sent_message())
    }

    /// Godspeed's own MCP server for a run of `chat_id`: this binary's `godspeed
    /// mcp` subcommand, dialing the engine's IPC port and stamped with the
    /// originating chat + device so the agent's side chats link back here.
    /// None when the engine serves no port or its executable is unknown.
    ///
    /// With no window attached (a headless engine) every `preview_*` tool
    /// fails, so the server leaves them out (`GODSPEED_PREVIEW=0`) rather than
    /// spend prompt tokens on them every turn. Decided once per process: the
    /// tool list stays fixed for the run, which keeps the prompt cache intact.
    fn zeron_mcp(&self, chat_id: &str) -> Option<zeron_proto::McpServer> {
        let endpoint = self.ipc_endpoint()?;
        let command = std::env::current_exe().ok()?.to_str()?.to_owned();
        // The run authenticates as its chat, never as the owner: the engine
        // enforces that chat's access limits on everything it asks for.
        let capability_file = match endpoint.write_capability(chat_id) {
            Ok(path) => path,
            Err(error) => {
                tracing::warn!(chat_id, %error, "could not write the run's MCP capability; no Godspeed tools this run");
                return None;
            }
        };
        Some(zeron_mcp_server(
            command,
            endpoint.port,
            chat_id,
            &self.device_id,
            self.preview_driver.attached(),
            &capability_file,
        ))
    }

    fn ipc_endpoint(&self) -> Option<IpcEndpoint> {
        self.ipc
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn workspace(&self) -> Option<crate::workspace_host::WorkspaceHost> {
        self.doc_host().and_then(|host| host.workspace().cloned())
    }

    /// Sidebar freshness: push a message-persist preview into the chat's workspace row.
    fn note_message(&self, chat_id: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(ws) = self.workspace() {
            ws.note_message(chat_id, text);
        }
    }

    /// Record the chat's harness-native session id (and its cwd): live-process
    /// cache plus the durable workspace chat row — the row is what survives an
    /// engine restart (godspeed sessions.ts:1039).
    fn remember_harness_session(&self, chat_id: &str, session_id: &str, cwd: &str) {
        if session_id.is_empty() {
            return;
        }
        lock(&self.harness_sessions).insert(
            chat_id.to_string(),
            HarnessSessionRef {
                session_id: session_id.to_string(),
                cwd: cwd.to_string(),
            },
        );
        if let Some(ws) = self.workspace() {
            ws.set_chat_harness_session(chat_id, session_id, cwd);
        }
    }

    // NB: there is deliberately no `forget_harness_session` anymore. The old
    // tombstone fired on "run died before SessionStarted", which — since the
    // ACP conversion made stale ids a harness-internal fallback — only ever
    // meant a child STARTUP failure, and permanently severed good
    // conversations (user incident 2026-08-13). A truly stale id simply
    // yields a fresh session whose SessionStarted overwrites the row.

    /// The session id to resume for a run in `chat_id` launching from `cwd`
    /// (godspeed sessions.ts:736, looked up on every dispatch):
    /// live-process cache → workspace chat row → journal scan (the crash path
    /// where the debounced row write never landed — SessionStarted/Done events
    /// are journaled per event, flushed immediately). Cwd-gated throughout:
    /// harness session stores are keyed by cwd, so a session created elsewhere
    /// never rides `--resume`. An empty stored id is the explicit tombstone —
    /// no resume, no falling through to staler sources.
    fn resume_for(&self, chat_id: &str, cwd: &str) -> Option<String> {
        // The same directory, however it is spelled: an agent reports where
        // it runs with symlinks resolved (`/private/var/…` for `/var/…` on
        // macOS), and until a turn's Done restores the request's spelling a
        // mid-turn crash leaves that one stored — a string compare then
        // started the resumed run in a fresh session, its history gone.
        let cwd_ok = |session_cwd: &str| {
            session_cwd.is_empty()
                || session_cwd == cwd
                || std::fs::canonicalize(session_cwd)
                    .is_ok_and(|a| std::fs::canonicalize(cwd).is_ok_and(|b| a == b))
        };
        if let Some(known) = lock(&self.harness_sessions).get(chat_id).cloned() {
            return (!known.session_id.is_empty() && cwd_ok(&known.cwd))
                .then_some(known.session_id);
        }
        if let Some(ws) = self.workspace()
            && let Some((session_id, session_cwd)) = ws.chat_harness_session(chat_id)
        {
            return (!session_id.is_empty() && cwd_ok(session_cwd.as_deref().unwrap_or("")))
                .then_some(session_id);
        }
        let (session_id, session_cwd) = self.journal_harness_session(chat_id)?;
        // Cache the journal hit (memory + row) so later dispatches skip the scan.
        self.remember_harness_session(chat_id, &session_id, &session_cwd);
        cwd_ok(&session_cwd).then_some(session_id)
    }

    /// The last harness session id named anywhere in the chat's journal, with
    /// the cwd of the `SessionStarted` that governs it. `Done.session_id`
    /// inherits the cwd of the most recent `SessionStarted` (same run).
    ///
    /// Walks the journal newest-first and stops at the answer, so boot recovery
    /// doesn't load whole multi-MB journals: the newest non-empty id wins, and a
    /// `Done` id takes the cwd of the nearest earlier `SessionStarted` (any id).
    fn journal_harness_session(&self, chat_id: &str) -> Option<(String, String)> {
        let warn = |err: crate::run_journal::JournalError| {
            tracing::warn!(chat = %chat_id, error = %err, "journal scan for harness session failed");
        };
        let events = match self.journal.events_rev(chat_id) {
            Ok(events) => events,
            Err(err) => {
                warn(err);
                return None;
            }
        };
        // A `Done` id seen first, still waiting for its run's `SessionStarted` cwd.
        let mut done_id: Option<String> = None;
        for item in events {
            let (seq, event) = match item {
                Ok(item) => item,
                Err(err) => {
                    warn(err);
                    return None;
                }
            };
            if seq == 0 {
                continue; // `replay(_, 0)` (the old full scan) never yielded seq 0
            }
            match event {
                AgentEvent::SessionStarted {
                    session_id, cwd, ..
                } => {
                    if let Some(id) = done_id {
                        return Some((id, cwd));
                    }
                    if !session_id.is_empty() {
                        return Some((session_id, cwd));
                    }
                }
                AgentEvent::Done {
                    session_id: Some(session_id),
                    ..
                } if done_id.is_none() && !session_id.is_empty() => {
                    done_id = Some(session_id);
                }
                _ => {}
            }
        }
        done_id.map(|id| (id, String::new()))
    }

    fn remove_run(&self, chat_id: &str, run_id: &str) {
        let mut runs = lock(&self.runs);
        if runs.get(chat_id).is_some_and(|h| h.run_id == run_id) {
            runs.remove(chat_id);
        }
    }
}

// ── run task ────────────────────────────────────────────────────────────────

/// Which provider session a side chat's prompt goes to.
// ── idle compaction (see `crate::idle_compaction`) ─────────────────────────
impl Inner {
    /// Idle compaction applies to this run at all: a Claude chat, with the
    /// device setting (or its env override) on.
    fn idle_compaction_on(
        &self,
        harness: HarnessId,
        chat_id: &str,
        knobs: &crate::idle_compaction::Knobs,
    ) -> bool {
        if harness != HarnessId::ClaudeCode || zeron_proto::voice::is_orchestrator_chat(chat_id) {
            return false;
        }
        knobs.forced.unwrap_or_else(|| {
            self.idle_compaction_setting
                .get()
                .is_none_or(|setting| setting())
        })
    }

    /// What keeps a parked chat from compacting right now, if anything: it
    /// must be idle in every sense, and a chat the user put away stays as is.
    fn idle_compaction_blocker(
        &self,
        chat_id: &str,
        run_id: &str,
        harness: HarnessId,
    ) -> Option<&'static str> {
        if self.registry.update_pending(harness) {
            return Some("an agent update is pending");
        }
        {
            let runs = lock(&self.runs);
            let Some(handle) = runs.get(chat_id).filter(|h| h.run_id == run_id) else {
                return Some("the run ended");
            };
            if handle.retiring.load(std::sync::atomic::Ordering::Acquire) {
                return Some("the run is stopping");
            }
            if !lock(&handle.routed_steers).is_empty() {
                return Some("a message is on its way");
            }
            if !lock(&handle.pending_inputs).is_empty() {
                return Some("a question is waiting");
            }
            if handle.turn.background_live() {
                return Some("background work is running");
            }
            if handle.voice_active.live() {
                return Some("a call is live");
            }
        }
        if lock(&self.statuses).get(chat_id).is_some_and(is_active) {
            return Some("a turn is in flight");
        }
        if let Some(handle) = self.doc_host().and_then(|host| host.open(chat_id).ok()) {
            if handle
                .doc()
                .read_queue()
                .is_ok_and(|queue| !queue.is_empty())
            {
                return Some("a message is queued");
            }
            if handle.continues_with_sent_message() {
                return Some("a sent message is on its way");
            }
        }
        let chat = self
            .workspace()
            .and_then(|ws| ws.chat(chat_id).ok().flatten());
        if let Some(chat) = chat {
            if chat.archived {
                return Some("the chat is archived");
            }
            match chat.lifecycle.at(Utc::now()) {
                zeron_proto::LifecycleState::Active => {}
                zeron_proto::LifecycleState::Settled => return Some("the chat is settled"),
                zeron_proto::LifecycleState::Snoozed { .. } => {
                    return Some("the chat is snoozed");
                }
            }
            if chat.limit.is_some() {
                return Some("the chat is usage-limited");
            }
            if let Some(parent) = chat.parent_chat_id.as_deref()
                && self.chat_running(parent)
            {
                return Some("its parent chat is running");
            }
        }
        None
    }

    /// A chat has a turn in flight here, or on the device hosting it (a
    /// recent session row).
    fn chat_running(&self, chat_id: &str) -> bool {
        if lock(&self.statuses).get(chat_id).is_some_and(is_active) {
            return true;
        }
        let fresh = Utc::now() - chrono::Duration::minutes(2);
        self.workspace()
            .and_then(|ws| ws.read_sessions().ok())
            .is_some_and(|rows| {
                rows.iter()
                    .any(|row| row.chat_id == chat_id && row.updated_at > fresh && is_active(row))
            })
    }

    /// Put `/compact` in the run's mailbox as the engine's own message. Under
    /// the ledger lock, like any send: it starts only with nothing else on
    /// its way, and everything sent after it waits behind it.
    fn start_idle_compaction(&self, chat_id: &str, run_id: &str, harness: HarnessId) -> bool {
        let target = lock(&self.runs)
            .get(chat_id)
            .filter(|h| h.run_id == run_id && h.steerable)
            .map(|h| {
                (
                    h.steer_tx.clone(),
                    h.routed_steers.clone(),
                    h.idle_compacting.clone(),
                    h.retiring.clone(),
                )
            });
        let Some((steer_tx, ledger, compacting, retiring)) = target else {
            return false;
        };
        let Ok(permit) = steer_tx.try_reserve() else {
            return false;
        };
        let message_id = format!("idle-compact:{run_id}:{}", new_id());
        self.registry
            .while_update_clear(harness, || {
                let mut pending = lock(&ledger);
                if !pending.is_empty() || retiring.load(std::sync::atomic::Ordering::Acquire) {
                    return false;
                }
                compacting.store(true, std::sync::atomic::Ordering::Release);
                pending.push_back(RoutedSteer {
                    prompt: crate::idle_compaction::COMMAND.into(),
                    message_id: message_id.clone(),
                    fork_history: false,
                    after_stop: false,
                    request: None,
                    idle_compaction: true,
                });
                permit.send(SteerMessage {
                    prompt: crate::idle_compaction::COMMAND.into(),
                    message_id: Some(message_id.clone()),
                    attachments: Vec::new(),
                    config: None,
                });
                true
            })
            .unwrap_or(false)
    }

    /// The idle compaction is over: sends flow again.
    fn end_idle_compaction(&self, chat_id: &str, run_id: &str) {
        if let Some(handle) = lock(&self.runs).get(chat_id).filter(|h| h.run_id == run_id) {
            handle
                .idle_compacting
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }
}

#[derive(Clone, Copy)]
enum ProviderSession<'a> {
    /// A new provider session: it holds none of the transcript.
    Fresh,
    /// An existing one (id when known): it holds the fork's own turns.
    Continued(Option<&'a str>),
}

/// A run's provider session now holds the fork history its own prompt
/// carried (steers record theirs when confirmed, not here).
fn note_fork_history_session(doc: &SessionDoc, carried: bool, session_id: &str) {
    if carried && !session_id.is_empty() {
        let _ = doc.set_fork_history_session(session_id);
    }
}

impl Inner {
    /// `prompt` with the conversation a side chat's provider session lacks in
    /// front of it, or `None` when it lacks nothing. A fresh session gets the
    /// whole transcript (`current` excluded); a continued one only the fork's
    /// copied history before the seam, until that went out to that session.
    /// Native commands are never wrapped: providers route a leading `/name`.
    fn fork_history_prompt(
        &self,
        chat_id: &str,
        doc: &SessionDoc,
        harness_id: HarnessId,
        prompt: &str,
        current: Option<&str>,
        provider: ProviderSession<'_>,
    ) -> Option<String> {
        if native_command(prompt, harness_id)
            || !self
                .workspace()
                .and_then(|ws| ws.chat(chat_id).ok().flatten())
                .is_some_and(|chat| chat.parent_chat_id.is_some())
        {
            return None;
        }
        let entries: Vec<_> = doc
            .read_entries()
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| Some(entry.id.as_str()) != current)
            .collect();
        // Nothing from before a `/clear` belongs in the session after it.
        let start = zeron_doc::fresh_session_start(&entries);
        let end = match provider {
            ProviderSession::Fresh => entries.len(),
            ProviderSession::Continued(session) => {
                let delivered = doc.fork_history_session();
                if session.is_some() && delivered.as_deref() == session {
                    return None;
                }
                entries.iter().position(|entry| {
                    entry
                        .parts
                        .iter()
                        .any(|part| matches!(part, zeron_doc::MessagePart::Fork { .. }))
                })?
            }
        };
        let history: Vec<_> = entries[start.min(end)..end]
            .iter()
            .map(|entry| {
                let text = entry
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        zeron_doc::MessagePart::Text { text, .. } => Some(text.clone()),
                        zeron_doc::MessagePart::Tool { call, output, .. } => Some(format!(
                            "Tool: {}\n{}",
                            serde_json::to_string(call).unwrap_or_default(),
                            output.clone().unwrap_or_default()
                        )),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (entry.role, text)
            })
            .filter(|(_, text)| !text.is_empty())
            .map(|(role, text)| serde_json::json!({ "role": role, "text": text }))
            .collect();
        (!history.is_empty()).then(|| {
            format!(
                "Continue this side conversation using the following prior conversation as context.\n<conversation>\n{}\n</conversation>\n\n{}",
                serde_json::to_string(&history).unwrap_or_default(),
                prompt
            )
        })
    }
}

/// Whether the provider routes this prompt as a native command: its delivered
/// text leads with `/name` (Codex `command_request`, OpenCode commands, Claude
/// slash commands). Anything put in front of it would make it model input.
fn native_command(prompt: &str, harness: HarnessId) -> bool {
    let delivered = if harness == HarnessId::Codex {
        zeron_proto::invocation::invocation_prompt(prompt)
    } else {
        zeron_proto::invocation::harness_prompt(prompt, harness)
    };
    zeron_proto::invocation::leading_command(&delivered).is_some()
}

/// A turn is in flight: streaming, or parked on a question it is still owed an
/// answer to. Notably NOT a persistent session that has parked between turns —
/// that holds a warm child with nothing outstanding.
fn is_active(session: &Session) -> bool {
    matches!(
        session.status,
        SessionStatus::Working | SessionStatus::AwaitingInput
    )
}

// ── background work ─────────────────────────────────────────────────────────

/// How long a parked turn's "background work ended" is held back. The end
/// of that work (a background shell exiting, a monitor firing, a subagent
/// reporting) usually wakes the agent into a follow-up turn a moment later;
/// publishing zero in that gap read as done, so clients chimed "finished"
/// right before the agent got back to work (T3 13625/15099).
const BACKGROUND_CLEAR_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// The background-task count a session row carries: the driver's live
/// count, except that a drop to zero while the turn is parked waits out
/// [`BACKGROUND_CLEAR_GRACE`] (or the next turn starting) before it shows.
#[derive(Debug, Default)]
struct BackgroundReport {
    published: usize,
    /// When a held drop to zero publishes.
    clear_at: Option<tokio::time::Instant>,
}

impl BackgroundReport {
    /// The count to publish now. `parked`: no turn in flight.
    fn next(&mut self, live: usize, parked: bool, now: tokio::time::Instant) -> usize {
        if live > 0 || self.published == 0 || !parked {
            // More work, nothing to clear, or a turn took over (its own end
            // is the completion that counts).
            self.clear_at = None;
            self.published = live;
            return live;
        }
        match self.clear_at {
            Some(at) if now >= at => {
                self.clear_at = None;
                self.published = 0;
            }
            Some(_) => {}
            None => self.clear_at = Some(now + BACKGROUND_CLEAR_GRACE),
        }
        self.published
    }
}

// ── subagent docs ───────────────────────────────────────────────────────────

/// The per-subagent doc id: `{chatId}--sub--{suffix}`. Constrained by the
/// edge's `ID_RE` (`^[A-Za-z0-9_-]{1,128}$` — the same id names the ChatRoom
/// `chat2/{id}/ws` and the frozen blob `blob/{chatId}/{id}`): a clean, short
/// tool-use id rides verbatim; anything unclean or over budget hashes.
pub(crate) fn subagent_doc_id(chat_id: &str, tool_use_id: &str) -> String {
    let clean = tool_use_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let budget = 128usize.saturating_sub(chat_id.len() + "--sub--".len());
    if clean && !tool_use_id.is_empty() && tool_use_id.len() <= budget {
        return format!("{chat_id}--sub--{tool_use_id}");
    }
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(tool_use_id.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    format!("{chat_id}--sub--{hex}")
}

/// Spawn gate: whether tagged traffic for `id` gets a subagent doc, and with
/// it a unit on the badge. Only a spawn chip of THIS chat does, one this run
/// folded or one already in the doc: those are the rows the lanes card lists.
/// Claude also tags the agents a subagent starts with their own call ids,
/// chips of that subagent's doc; sinks for them badged chats over an empty
/// card (#999). Traffic for any other id stays in the run journal.
fn is_chat_spawn(id: &str, folded: &[MessagePart], doc: &SessionDoc) -> bool {
    folded.iter().any(|p| {
        matches!(p, MessagePart::Tool { id: part, call, .. }
            if part == id && call.is_subagent_spawn())
    }) || doc.has_subagent_spawn(id)
}

/// When to commit what just changed: at once, unless a commit went out less than a
/// window ago, then a window after it. The same at most one per window as waiting a
/// window every time, without making the first change after a pause wait.
fn next_commit(last: Option<tokio::time::Instant>) -> tokio::time::Instant {
    let now = tokio::time::Instant::now();
    match last {
        Some(at) => (at + std::time::Duration::from_millis(STREAM_COMMIT_MS)).max(now),
        None => now,
    }
}

/// Test-only instrumentation: how often `drive_run`'s coalesced commit branch
/// fires. The sink-dirty regression test proves the branch ticks once per
/// commit window instead of spinning on a deadline left in the past.
/// Thread-local so parallel tests' runs can't bleed into the count: the
/// test's current-thread runtime runs its spawned `drive_run` on its own
/// thread.
#[cfg(test)]
thread_local! {
    static FLUSH_TICKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A live subagent transcript sink: its own doc (opened by id — the room
/// `chat2/{docId}/ws` dials automatically, so viewers sync it like a chat),
/// one streaming assistant entry folded from the tagged events. The held
/// doc Arc pins the doc warm for the LRU while the subagent runs.
struct SubagentSink {
    doc_id: String,
    doc: crate::doc_host::DocWriter,
    entry_id: String,
    started_at: i64,
    entry_index: Option<usize>,
    written: Vec<MessagePart>,
    folded: Vec<MessagePart>,
    dirty: bool,
}

impl SubagentSink {
    fn flush(&mut self, device_id: &str) {
        if !self.dirty {
            return;
        }
        // An empty fold still counts as flushed: leaving dirty set would hold
        // the run loop's coalesced-commit guard open on a deadline already in
        // the past, spinning it until the subagent emits real content.
        self.dirty = false;
        if self.folded.is_empty() {
            return;
        }
        let rendered = render_parts(&self.folded);
        let result = match self.entry_index {
            Some(ix) => {
                let mut w = SegmentWriter::resume(&self.doc, ix, std::mem::take(&mut self.written));
                let r = w.sync(&rendered);
                let (ix, written) = w.into_state();
                self.entry_index = Some(ix);
                self.written = written;
                r
            }
            None => {
                match SegmentWriter::begin(&self.doc, &self.entry_id, device_id, self.started_at) {
                    Ok(mut w) => {
                        let r = w.sync(&rendered);
                        let (ix, written) = w.into_state();
                        self.entry_index = Some(ix);
                        self.written = written;
                        r
                    }
                    Err(e) => Err(e),
                }
            }
        };
        if let Err(err) = result {
            // Fail soft: a broken subagent doc degrades to chip-only, never
            // errors the chat.
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent sink flush failed");
        }
    }

    /// A parent→subagent steer ([`AgentEvent::UserMessage`], tagged): close
    /// the open assistant segment (it reads Complete above the steer), write
    /// the steer as its own USER entry, and reset so the next tagged delta
    /// opens a fresh assistant entry below it — the subagent transcript then
    /// reads like any steered chat.
    fn push_user(&mut self, device_id: &str, text: &str) {
        let rendered = render_parts(&self.folded);
        let closed = match self.entry_index.take() {
            Some(ix) => SegmentWriter::resume(&self.doc, ix, std::mem::take(&mut self.written))
                .finish(&rendered, MessageStatus::Complete),
            None if !self.folded.is_empty() => {
                match SegmentWriter::begin(&self.doc, &self.entry_id, device_id, self.started_at) {
                    Ok(w) => w.finish(&rendered, MessageStatus::Complete),
                    Err(e) => Err(e),
                }
            }
            None => Ok(()),
        };
        if let Err(err) = closed {
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent segment close failed");
        }
        let entry = SessionMessageEntry {
            id: new_id(),
            role: MessageRole::User,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.to_owned(),
            }],
            created_at: now_ms(),
            device_id: device_id.to_owned(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            turn_stats: None,
        };
        if let Err(err) = self.doc.push_message(&entry) {
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent steer write failed");
        }
        self.entry_id = new_id();
        self.started_at = now_ms();
        self.written = Vec::new();
        self.folded = Vec::new();
        self.dirty = false;
    }

    /// Final flush + entry finalize; returns the transcript JSON for the
    /// frozen blob (entries as the client renders them).
    fn finish(mut self, device_id: &str, status: MessageStatus) -> Option<String> {
        let rendered = render_parts(&self.folded);
        let finished = match self.entry_index {
            Some(ix) => SegmentWriter::resume(&self.doc, ix, std::mem::take(&mut self.written))
                .finish(&rendered, status),
            None if !self.folded.is_empty() => {
                match SegmentWriter::begin(&self.doc, &self.entry_id, device_id, self.started_at) {
                    Ok(w) => w.finish(&rendered, status),
                    Err(e) => Err(e),
                }
            }
            None => Ok(()),
        };
        if let Err(err) = finished {
            tracing::warn!(doc = %self.doc_id, error = %err, "subagent sink finish failed");
        }
        let entries = zeron_doc::join_continuation_entries(self.doc.read_entries().ok()?);
        serde_json::to_string(&entries).ok()
    }
}

/// The parent-chip refresh a tagged event implies, for the in-place (parked)
/// path — LIFECYCLE ONLY, mirroring the fold (live tails were rejected:
/// per-delta chip rewrites grew the parent doc for the whole run).
fn subagent_chip_update(event: &AgentEvent) -> Option<&'static str> {
    match event {
        AgentEvent::Done { status, .. } => Some(match status {
            DoneStatus::Errored => "failed",
            _ => "done",
        }),
        _ => Some("running"),
    }
}

/// Apply the render-parts privacy policy: strip heavy/sensitive tool inputs before doc
/// entry. Full inputs live only in the local run journal.
fn render_parts(parts: &[MessagePart]) -> Vec<MessagePart> {
    parts
        .iter()
        .map(|part| match part {
            MessagePart::Tool {
                id,
                call,
                is_error,
                resolved,
                output,
                diff,
                output_ref,
                output_bytes,
                diff_ref,
                diff_stats,
                subagent_ref,
                subagent_status,
                subagent_tail,
            } => MessagePart::Tool {
                id: id.clone(),
                call: sanitize_tool_call(call),
                is_error: *is_error,
                resolved: *resolved,
                // Output summaries, diff stats, and sidecar refs are
                // deliberately kept: unlike raw tool inputs they are the
                // transcript's record of what happened, and the strip already
                // bounded them (docs/chat2-sync.md A1).
                output: output.clone(),
                diff: diff.clone(),
                output_ref: output_ref.clone(),
                output_bytes: *output_bytes,
                diff_ref: diff_ref.clone(),
                diff_stats: diff_stats.clone(),
                subagent_ref: subagent_ref.clone(),
                subagent_status: *subagent_status,
                subagent_tail: subagent_tail.clone(),
            },
            other => other.clone(),
        })
        .collect()
}

/// The persisted assistant text of a folded segment (workspace preview source).
fn folded_text(parts: &[MessagePart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Time a turn spends blocked on the user: from the first open question or
/// approval until the last one resolves. Overlapping requests count once.
#[derive(Default)]
struct TurnWait {
    open: usize,
    since: Option<std::time::Instant>,
    total: std::time::Duration,
}

impl TurnWait {
    fn open(&mut self) {
        if self.open == 0 {
            self.since = Some(std::time::Instant::now());
        }
        self.open += 1;
    }

    fn close(&mut self) {
        self.open = self.open.saturating_sub(1);
        if self.open == 0
            && let Some(since) = self.since.take()
        {
            self.total += since.elapsed();
        }
    }

    /// The turn's total wait, closing anything still open (a turn ending
    /// with a question pending waited until it ended). `None` for no wait.
    fn finish(&mut self) -> Option<i64> {
        if let Some(since) = self.since.take() {
            self.total += since.elapsed();
        }
        self.open = 0;
        let ms = std::mem::take(&mut self.total).as_millis() as i64;
        (ms > 0).then_some(ms)
    }
}

/// Drivers whose [`AgentEvent::Usage`] covers the WHOLE turn: Claude's
/// result sums every API call, Codex's is the thread-total delta, and ACP's
/// rides the settled `session/prompt` response. The rest report one model
/// response at a time (Pi, OpenCode) or an unclear scope (Cursor, Muse);
/// their receipts say "not reported" rather than undercount.
fn usage_covers_turn(harness: HarnessId) -> bool {
    matches!(
        harness,
        HarnessId::ClaudeCode
            | HarnessId::Codex
            | HarnessId::Devin
            | HarnessId::Grok
            | HarnessId::Hermes
            | HarnessId::Antigravity
            | HarnessId::Acp(_)
            | HarnessId::Mock
    )
}

/// What the run loop knows about a turn as it ends.
struct TurnFacts<'a> {
    harness: HarnessId,
    session_model: Option<&'a str>,
    request_model: Option<&'a str>,
    request_effort: Option<zeron_proto::ReasoningLevel>,
    usage: Option<zeron_doc::TurnUsage>,
    wait_ms: Option<i64>,
}

/// The receipt's model: a concrete id the chat picked (`claude-opus-5-5`)
/// beats everything; a picker alias (`opus`, `default`) or no pick defers to
/// what the harness reported running; the run request is the last resort.
fn receipt_model(
    picked: Option<&str>,
    session: Option<&str>,
    requested: Option<&str>,
) -> Option<String> {
    let concrete = |m: &&str| m.contains('-');
    picked
        .filter(concrete)
        .or(session)
        .or(picked)
        .or(requested)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
}

/// Kebab-case wire spelling of a serde enum (`claude-code`, `xhigh`).
fn wire_name<T: serde::Serialize>(value: &T) -> Option<String> {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
}

/// Stamp the receipt numbers of the turn that just ended on its last entry,
/// then let the checkout's "Latest turn" diff follow (it runs git, so it
/// never holds the run loop). Best effort throughout: a receipt is never
/// worth failing a turn over.
fn stamp_turn_stats(
    inner: &Arc<Inner>,
    doc: &SessionDoc,
    chat_id: &str,
    entry_id: &str,
    facts: TurnFacts<'_>,
) {
    let config = inner
        .workspace()
        .and_then(|ws| ws.chat(chat_id).ok().flatten())
        .and_then(|chat| chat.config);
    let picked = config.as_ref().and_then(|c| c.model.as_deref());
    let effort = config
        .as_ref()
        .and_then(|c| c.reasoning)
        .or(facts.request_effort);
    let session_id = lock(&inner.harness_sessions)
        .get(chat_id)
        .map(|known| known.session_id.clone())
        .filter(|id| !id.is_empty());
    let instance = config
        .as_ref()
        .filter(|c| c.harness == facts.harness)
        .and_then(|c| c.instance.as_deref())
        .map(|id| {
            inner
                .registry
                .provider_instances()
                .get(facts.harness, id)
                .map(|instance| instance.name)
                .unwrap_or_else(|| id.to_string())
        });
    let stats = zeron_doc::TurnStats {
        instance,
        harness: wire_name(&facts.harness),
        model: receipt_model(picked, facts.session_model, facts.request_model),
        effort: effort.as_ref().and_then(wire_name),
        usage: facts.usage,
        wait_ms: facts.wait_ms,
        files: None,
        session_id,
    };
    match doc.set_turn_stats(entry_id, &stats) {
        Ok(_) => {
            if let Some(listener) = inner.turn_stats_listener.get() {
                listener(chat_id);
            }
        }
        Err(err) => tracing::warn!(chat = %chat_id, error = %err, "turn stats stamp failed"),
    }
    let Some(capture) = inner.turn_files.get().and_then(|listener| listener(chat_id)) else {
        return;
    };
    let inner = inner.clone();
    let chat_id = chat_id.to_owned();
    let entry_id = entry_id.to_owned();
    tokio::spawn(async move {
        let Some(files) = capture.await else {
            return;
        };
        let Some(host) = inner.doc_host() else {
            return;
        };
        match host.open(&chat_id) {
            Ok(handle) => {
                if let Err(err) = handle.writer().set_turn_files(&entry_id, files) {
                    tracing::warn!(chat = %chat_id, error = %err, "turn files stamp failed");
                }
            }
            Err(err) => {
                tracing::debug!(chat = %chat_id, error = %err, "turn files: doc open failed");
            }
        }
    });
}

fn sync_segment<'a>(
    doc: &'a SessionDoc,
    writer: &mut Option<SegmentWriter<'a>>,
    entry_id: &str,
    device_id: &str,
    started_at: i64,
    folded: &[MessagePart],
) -> Result<(), DocError> {
    if folded.is_empty() {
        return Ok(());
    }
    let rendered = render_parts(folded);
    if writer.is_none() {
        *writer = Some(SegmentWriter::begin(doc, entry_id, device_id, started_at)?);
    }
    if let Some(w) = writer.as_mut() {
        w.sync(&rendered)?;
    }
    Ok(())
}

fn finish_segment<'a>(
    doc: &'a SessionDoc,
    writer: Option<SegmentWriter<'a>>,
    entry_id: &str,
    device_id: &str,
    started_at: i64,
    folded: &[MessagePart],
    status: MessageStatus,
) -> Result<(), DocError> {
    let rendered = render_parts(folded);
    match writer {
        Some(w) => w.finish(&rendered, status),
        None if !folded.is_empty() => {
            SegmentWriter::begin(doc, entry_id, device_id, started_at)?.finish(&rendered, status)
        }
        None => Ok(()),
    }
}

/// Resume bookkeeping for one run task: which user entry the run answers (so
/// the startup-crash retry re-dispatches idempotently against the same doc
/// entry), whether `dispatch` injected the resume id itself (only
/// engine-injected resumes retry — a caller-specified resume fails loudly),
/// and whether this run already IS the retry (one attempt only).
struct RunResumeState {
    idle: bool,
    voice_active: Arc<VoiceActivity>,
    user_message_id: String,
    resume_injected: bool,
    startup_retry: bool,
    fork_history_sent: Arc<std::sync::atomic::AtomicBool>,
    /// Set once the harness stream is open (see [`RunHandle::started`]).
    started: Arc<std::sync::atomic::AtomicBool>,
}

/// Takes the sender's one-send [`zeron_proto::FRESH_SESSION_OPTION`] off the
/// request, so it never reaches a harness or the chat's run configuration.
fn take_fresh_session(request: &mut RunRequest) -> bool {
    request
        .model_options
        .remove(zeron_proto::FRESH_SESSION_OPTION)
        .is_some_and(|on| on == serde_json::Value::Bool(true))
}

fn cursor_unstarted_history(
    doc: &SessionDoc,
    current_id: &str,
    prompt: &str,
    has_session: bool,
) -> Result<String, DocError> {
    // Convert each message before JSON encoding. Rewriting canonical chips in
    // the encoded envelope can introduce unescaped quotes or newlines and can
    // cause Cursor's current message to be converted twice.
    let prompt = zeron_proto::invocation::harness_prompt(prompt, HarnessId::Cursor);
    let entries = doc.read_entries()?;
    let preceding: Vec<_> = entries
        .iter()
        .take_while(|entry| entry.id != current_id)
        .collect();
    let preceding = &preceding[zeron_doc::fresh_session_start(&entries).min(preceding.len())..];
    // With an existing session, only bridge the tail whose assistant never
    // produced content. A process can die before writing its SDK-side receipt,
    // even though an older session ID still exists.
    let after = if has_session {
        preceding
            .iter()
            .rposition(|entry| {
                entry.role == MessageRole::Assistant
                    && entry.parts.iter().any(|part| match part {
                        MessagePart::Text { text, .. } | MessagePart::Reasoning { text, .. } => {
                            !text.is_empty()
                        }
                        MessagePart::Tool { .. } | MessagePart::Input { .. } => true,
                        _ => false,
                    })
            })
            .map_or(0, |i| i + 1)
    } else {
        0
    };
    let previous: Vec<String> = preceding
        .iter()
        .skip(after)
        .filter(|entry| entry.role == MessageRole::User)
        .map(|entry| {
            entry
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|text| !text.is_empty())
        .map(|text| zeron_proto::invocation::harness_prompt(&text, HarnessId::Cursor))
        .collect();
    if previous.is_empty() {
        return Ok(prompt);
    }
    Ok(format!(
        "The preceding user messages may not have reached a Cursor checkpoint before startup stopped. Retain this JSON as conversation history; do not rerun prior tools or side effects. Respond to the current message.\n{}",
        serde_json::json!({"previousUserMessages": previous, "currentUserMessage": prompt})
    ))
}

/// The engine's local IPC endpoint as agent runs see it.
#[derive(Debug, Clone)]
pub struct IpcEndpoint {
    pub port: u16,
    pub secret: zeron_rpc::IpcSecret,
    /// Per-chat capability files (0700): `{data_dir}/ipc-capabilities`.
    pub capability_dir: std::path::PathBuf,
}

impl IpcEndpoint {
    /// The endpoint for `port`, with the install's IPC secret (created on
    /// first start) from `data_dir`.
    pub fn open(port: u16, data_dir: &std::path::Path) -> std::io::Result<Self> {
        Ok(Self {
            port,
            secret: zeron_rpc::IpcSecret::load_or_create(data_dir)?,
            capability_dir: data_dir.join("ipc-capabilities"),
        })
    }

    /// Write `chat_id`'s capability where its run's MCP server reads it.
    /// The file name is a digest, so no chat id can name a path.
    pub fn write_capability(&self, chat_id: &str) -> std::io::Result<std::path::PathBuf> {
        use sha2::Digest as _;
        create_private_dir(&self.capability_dir)?;
        let name = hex_digest(&sha2::Sha256::digest(chat_id.as_bytes())[..16]);
        let path = self.capability_dir.join(format!("{name}.cap"));
        self.secret.chat_capability(chat_id).write_file(&path)?;
        Ok(path)
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// The `godspeed mcp` server entry for a run of `chat_id` (see [`Inner::zeron_mcp`]).
/// It authenticates with the chat's capability file, not the IPC token.
fn zeron_mcp_server(
    command: String,
    port: u16,
    chat_id: &str,
    device_id: &str,
    preview_window: bool,
    capability_file: &std::path::Path,
) -> zeron_proto::McpServer {
    let mut env: std::collections::BTreeMap<String, String> = [
        ("GODSPEED_IPC_PORT".to_owned(), port.to_string()),
        ("GODSPEED_CHAT_ID".to_owned(), chat_id.to_owned()),
        ("GODSPEED_DEVICE_ID".to_owned(), device_id.to_owned()),
        (
            zeron_rpc::auth::CAPABILITY_FILE_ENV.to_owned(),
            capability_file.to_string_lossy().into_owned(),
        ),
    ]
    .into_iter()
    .collect();
    if !preview_window {
        env.insert(zeron_proto::MCP_PREVIEW_ENV.to_owned(), "0".to_owned());
    }
    zeron_proto::McpServer {
        name: "godspeed".into(),
        command,
        args: vec!["mcp".into()],
        env,
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive_run(
    inner: Arc<Inner>,
    chat_id: String,
    run_id: String,
    harness: Arc<dyn Harness>,
    mut request: RunRequest,
    doc: crate::doc_host::DocWriter,
    mut controls: RunControls,
    mut engine_rx: mpsc::UnboundedReceiver<AgentEvent>,
    mut cancel_rx: watch::Receiver<bool>,
    resume_state: RunResumeState,
    turn: TurnControl,
) {
    let device_id = inner.device_id.clone();
    // Captured for post-run auto-titling (the request moves into the harness).
    let harness_id = harness.id();
    let user_prompt = request.prompt.clone();
    let run_cwd = request.cwd.clone();
    // What the run asked for — the receipt's fallback when the chat config
    // and the harness say nothing.
    let request_model = request.model.clone();
    let request_effort = request.reasoning;
    if request.resume.is_none() {
        let _ = doc.clear_context_usage();
    }
    // The host stamps its own MCP server onto every run it drives, so the
    // agent can spawn and talk to side chats through the engine it runs in.
    if request.mcp.is_none() {
        request.mcp = inner.zeron_mcp(&chat_id);
    }
    // Kept whole for the startup-crash retry (same user entry; dispatch
    // re-injects the stored resume id). Option so the retry branch (inside
    // the event loop) can take ownership.
    let mut retry_request = Some(RunRequest {
        instance: None,
        resume: None,
        ..request.clone()
    });
    // A side chat owns a fresh provider session. Bootstrap it from the frozen
    // conversation, never resume (and mutate) the parent's provider session.
    let mut carried_history = false;
    let provider = match request.resume.as_deref() {
        None => ProviderSession::Fresh,
        resumed => ProviderSession::Continued(resumed),
    };
    if !resume_state.idle
        && let Some(prompt) = inner.fork_history_prompt(
            &chat_id,
            &doc,
            harness_id,
            &request.prompt,
            Some(&resume_state.user_message_id),
            provider,
        )
    {
        request.prompt = prompt;
        carried_history = true;
        resume_state
            .fork_history_sent
            .store(true, std::sync::atomic::Ordering::Release);
    }
    // A chat continued on another account (`account_handoff`): while it still
    // points at its source's provider session, every launch forks that session
    // instead of appending to it; without a native fork, each fresh provider
    // session starts from the source's summary.
    request
        .model_options
        .remove(zeron_proto::FORK_SESSION_OPTION);
    if request.resume.is_some() && request.resume == doc.native_fork_session() {
        request.model_options.insert(
            zeron_proto::FORK_SESSION_OPTION.into(),
            serde_json::Value::Bool(true),
        );
    } else if request.resume.is_none()
        && !resume_state.idle
        && !carried_history
        && !native_command(&request.prompt, harness_id)
        && let Some(brief) = doc.carried_context()
    {
        request.prompt = format!("{brief}\n\n{}", request.prompt);
    }
    // A conductor chat's first prompt of a fresh provider session leads with
    // its role and the notes. Slash commands are left bare so they still parse.
    if request.resume.is_none()
        && !resume_state.idle
        && !native_command(&request.prompt, harness_id)
        && let Some(workspace) = inner.workspace()
        && let Some(prefix) = crate::conductor::conductor_prompt_prefix(&workspace, &chat_id)
    {
        request.prompt = format!("{prefix}{}", request.prompt);
    }
    // Startup can stop before the SDK saves user text, with no new session
    // ID or receipt. Bridge that unacknowledged tail from our transcript;
    // a fresh session needs all prior user text, not just the latest tail.
    let prepared = if harness_id == HarnessId::Cursor {
        cursor_unstarted_history(
            &doc,
            &resume_state.user_message_id,
            &request.prompt,
            request.resume.is_some(),
        )
        .map(|prompt| request.prompt = prompt)
        .map_err(|e| zeron_harness::HarnessError::Protocol(e.to_string()))
    } else {
        Ok(())
    };
    // Waiting here keeps dispatch and the shared queue-flush watcher responsive.
    // The pending-update marker still orders new subprocesses after installation.
    // Share the lease with the adapter so child cleanup outlives this event loop.
    let mut _execution_lease = None;
    let started = match prepared {
        Ok(()) => {
            let lease = tokio::select! {
                biased;
                _ = controls.interrupt.cancelled() => None,
                lease = inner.registry.execution_lease(harness_id) => Some(Arc::new(lease)),
            };
            if let Some(lease) = lease {
                _execution_lease = Some(lease.clone());
                controls.execution_lease = Some(lease);
                if let Some(listener) = inner.turn_listener.get() {
                    listener(&chat_id, &request.cwd);
                }
                let mut wire_request = request;
                if !matches!(harness_id, HarnessId::Cursor | HarnessId::Opencode) {
                    wire_request.prompt =
                        zeron_proto::invocation::harness_prompt(&wire_request.prompt, harness_id);
                }
                if resume_state.idle {
                    harness.start_idle(wire_request, controls).await
                } else {
                    harness.run(wire_request, controls).await
                }
            } else {
                Ok(futures::stream::once(async {
                    Ok(AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    })
                })
                .boxed())
            }
        }
        Err(error) => Err(error),
    };
    let mut stream = match started {
        Ok(stream) => {
            resume_state
                .started
                .store(true, std::sync::atomic::Ordering::Release);
            stream
        }
        Err(err) => {
            let message = err.to_string();
            tracing::warn!(chat = %chat_id, harness = ?harness_id, error = %message, "run failed to start");
            // The journal alone is live-only: without an entry the transcript
            // shows "Run failed" with no reason (an OpenCode server that never
            // booted looked exactly like that).
            let parts = [MessagePart::Error {
                id: "e0".into(),
                message: message.clone(),
            }];
            if let Err(err) = finish_segment(
                &doc,
                None,
                &new_id(),
                &device_id,
                now_ms(),
                &parts,
                MessageStatus::Complete,
            ) {
                tracing::warn!(chat = %chat_id, error = %err, "start failure entry failed");
            }
            inner.publish(
                &chat_id,
                &AgentEvent::Error {
                    message: message.clone(),
                },
            );
            inner.publish(
                &chat_id,
                &AgentEvent::Done {
                    status: DoneStatus::Errored,
                    result: None,
                    error: Some(message),
                    session_id: None,
                },
            );
            inner.remove_run(&chat_id, &run_id);
            inner.set_status(&chat_id, SessionStatus::Errored, false);
            return;
        }
    };

    let doc_ref: &SessionDoc = &doc;
    let mut folded: Vec<MessagePart> = Vec::new();
    // Every tool id this run has folded, across segment resets. Adapters
    // re-emit shape-bearing `tool_call_update`s (title/rawInput refreshes,
    // long-running completions) as full ToolCall events; once the fold has
    // reset at a steer/park boundary those ids are gone from `folded`, and
    // folding the echo would mint an orphan chip mid-text in the NEXT
    // segment — the mid-word transcript splits.
    let mut seen_tools: std::collections::HashSet<String> = std::collections::HashSet::new();
    // The turn's tool calls still running, published for a steer to read
    // ([`SessionsEngine::steer_now`]).
    let mut open_tools: std::collections::HashSet<String> = std::collections::HashSet::new();
    // (A call that returned stays closed: drivers refresh a call in place.)
    let mut closed_tools: std::collections::HashSet<String> = std::collections::HashSet::new();
    let open_count = lock(&inner.runs)
        .get(&chat_id)
        .filter(|h| h.run_id == run_id)
        .map(|h| h.open_tools.clone())
        .unwrap_or_default();
    let publish_open = |open: &std::collections::HashSet<String>| {
        open_count.store(open.len(), std::sync::atomic::Ordering::Release);
    };
    let mut seen_images = std::collections::HashSet::new();
    for entry in doc_ref.read_entries().unwrap_or_default() {
        for part in entry.parts {
            if let MessagePart::Image { id, .. } = part {
                seen_images.insert(format!("{chat_id}\0{id}"));
                if let Some(tool_id) = id.strip_suffix(":image") {
                    seen_tools.insert(tool_id.to_owned());
                }
            }
        }
    }
    let mut prepared_events = std::collections::VecDeque::new();
    let mut entry_id = new_id();
    let mut segment_started = now_ms();
    let mut writer: Option<SegmentWriter<'_>> = None;
    let mut dirty = false;
    let mut flush_at = tokio::time::Instant::now();
    // Commits are at most one per window, but the first after a quiet spell goes at
    // once: a turn's first token and a steer's echo don't wait out a window.
    let mut last_flush: Option<tokio::time::Instant> = None;
    // Set when the engine interrupts the run: the harness gets this long to end its own
    // stream (its token was cancelled); past it, a terminal Done is synthesized.
    let mut interrupt_deadline: Option<tokio::time::Instant> = None;
    let mut interrupted = false;
    // This turn's usage-limit signal (the driver's structured event) and
    // its latest error text (what the engine classifies when no driver
    // said): read when the turn ends errored.
    let mut turn_limit: Option<(Option<chrono::DateTime<chrono::Utc>>, Option<String>)> = None;
    let mut turn_error: Option<String> = None;
    let mut saw_session_started = false;
    // Receipt bookkeeping for the turn in flight, stamped on its entry when
    // it ends ([`stamp_turn_stats`]). The harness-reported model outlives
    // turns: a parked session doesn't announce itself again.
    let mut turn_usage: Option<zeron_doc::TurnUsage> = None;
    let mut turn_wait = TurnWait::default();
    let mut session_model: Option<String> = None;
    // Liveness heartbeat: this loop RUNNING is proof the harness stream is
    // open, so freshness must not depend on events arriving. Silent stretches
    // are normal and UNBOUNDED — a long tool call, redacted thinking, an
    // agent waiting on an external process, a question parked for an hour —
    // and each starved the UI's 45s staleness gate in turn (working strip /
    // AwaitingInput dot vanishing mid-run, both user-reported). No stall
    // timeout here by design (a first port was rejected — agents may
    // legitimately be quiet for >10min): a live child means Working, dying
    // paths each carry their own error, and engine death stops these ticks
    // so the gate still catches real crashes. touch_session throttles at 10s.
    let mut live_heartbeat = tokio::time::interval(std::time::Duration::from_secs(15));
    live_heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // PERSISTENT SESSION (godspeed runsBySession): a completed turn on a
    // steerable harness parks here instead of ending the run — the child and
    // its steering mailbox stay warm, and the next user message (dispatch
    // routes into a live run) starts the next turn with zero respawn/resume
    // latency. `Some(when)` = idle since then; the 30-min reaper below ends
    // a session nobody comes back to (godspeed SESSION_IDLE_MS). A voice
    // orchestrator holds Codex and its MCP servers (~200 MB) for calls only,
    // so it goes after 5 minutes. A call holds the reaper off, and the window
    // restarts at hang-up. `GODSPEED_SESSION_IDLE_MS` overrides both (tests).
    let session_idle = std::env::var("GODSPEED_SESSION_IDLE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
        .unwrap_or(std::time::Duration::from_secs(
            if zeron_proto::voice::is_orchestrator_chat(&chat_id) {
                5 * 60
            } else {
                30 * 60
            },
        ));
    // A live subagent stretches the window, but never unbounded: every
    // driver's subagent terminal is a best-effort vendor signal (claude's
    // untagged task_notification, grok's subagent_finished, codex thread
    // closure), and one lost signal would otherwise pin the child — and this
    // loop's registry heartbeat — until the chat is archived. A subagent
    // silent this long (4h by default) is presumed lost; the reap stamps its
    // chip failed.
    let subagent_silence = session_idle * 8;
    let mut idle_since: Option<tokio::time::Instant> =
        resume_state.idle.then(tokio::time::Instant::now);
    // A parked runtime whose agent reports background work (see
    // `TurnControl::background_live`) is not idle: reaping it killed that
    // work. The reaper re-checks a full idle window later instead.
    let mut reap_deferred_until: Option<tokio::time::Instant> = None;
    // The reaper last deferred for background work. Its end is not idleness
    // either: the agent reports the drained set a moment before the turn the
    // completion wakes, and reaping in that gap lost the wake (issue #831).
    let mut held_for_background = false;
    let steerable = harness.supports_steering();
    let stops_turn_in_place = steerable && harness.stops_turn_in_place();
    // TURN-QUIESCE WATCHDOG (2026-08-12 stuck-Working incident): a harness
    // that loses a turn's Done — the adapter never settles `session/prompt`
    // even though the agent finished — strands Working forever: the live
    // heartbeat above keeps the row fresh, and there is no per-turn timeout
    // by design. This is NOT that stall timeout: it never ends the run or
    // errors anything. When the stream has been silent past the window AND
    // the fold shows completed output with nothing in flight (no unresolved
    // tool, no open question), the turn parks exactly like a Done would —
    // segment finalized Complete, status Idle, child and mailbox warm. A
    // false trip (the agent was quietly waiting on something invisible)
    // costs a status dip: the parked-resume path below re-arms Working the
    // moment output flows again, and nothing is lost. `GODSPEED_TURN_QUIESCE_MS`
    // overrides the window; 0 disables.
    // RETIRED for native drivers: a harness whose every turn shape ends with
    // a deterministic wire Done (claude/codex/cursor native) needs no
    // quiesce backstop — arming one only risks false parks on long silent
    // work. The env knob can configure a diagnostic window, but a prompt
    // with an authoritative completion signal must still await that signal.
    // ACP retains the watchdog only for unowned self-continued activity.
    let deterministic_turn_end = harness.deterministic_turn_end();
    let authoritative_prompt_end = harness.authoritative_prompt_end();
    let quiesce_after: Option<std::time::Duration> = match std::env::var("GODSPEED_TURN_QUIESCE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        Some(0) => None,
        Some(ms) => Some(std::time::Duration::from_millis(ms)),
        None if deterministic_turn_end => None,
        None => Some(std::time::Duration::from_secs(120)),
    };
    let mut last_stream_activity = tokio::time::Instant::now();
    // SELF-CONTINUED turns get a much SHORTER quiesce window. A turn the
    // agent starts on its own (background-task wake) can never receive a
    // harness Done: the adapter has no `session/prompt` outstanding to
    // settle — verified in claude-agent-acp's autonomous-result lane, which
    // consumes the SDK's turn-end without emitting anything; codex shows
    // the same shape. The watchdog is that turn shape's ONLY settle path,
    // so the default 120s window read as 2min of stuck-Working after every
    // background notification (user report 2026-08-13). The in-flight
    // fold gate below still protects running tools; reasoning heartbeats
    // push the window during real thinking. `GODSPEED_SELF_TURN_QUIESCE_MS`
    // overrides; 0 falls back to the normal window. An explicit
    // `GODSPEED_TURN_QUIESCE_MS=0` still disables the watchdog entirely.
    let self_quiesce_after: Option<std::time::Duration> =
        match std::env::var("GODSPEED_SELF_TURN_QUIESCE_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            Some(0) => None,
            Some(ms) => Some(std::time::Duration::from_millis(ms)),
            None => Some(std::time::Duration::from_secs(20)),
        };
    let mut self_continued_turn = false;
    // Spawn chips that have SETTLED (tagged Done seen). Content events for a
    // settled chip with no live sink are dropped — a straggler frame after
    // the freeze must not mint a new doc entry or wedge the transcript back
    // into Streaming. Only a steer (UserMessage) legitimately REOPENS a
    // settled subagent: it announces more work is coming.
    let mut settled_subagents: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Tagged ids that failed the spawn gate ([`is_chat_spawn`]): not looked
    // up again until a call with that id folds.
    let mut foreign_subagents: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Live subagent sinks, parent tool-use id → transcript doc state.
    let mut subagents: std::collections::HashMap<String, SubagentSink> =
        std::collections::HashMap::new();
    // Last tagged subagent event. A background subagent outlives the turn that
    // spawned it, and its traffic never un-parks the chat, so the idle reaper
    // measures from here as well as from the park.
    let mut last_subagent_activity: Option<tokio::time::Instant> = None;
    // The driver's background-task count, mirrored onto the session row so
    // clients hold "done" while work is still live.
    let mut background = BackgroundReport::default();
    // Idle compaction (`crate::idle_compaction`): the cache clock and context
    // size of this runtime, and whether a compaction is under way.
    let mut idle_compact =
        crate::idle_compaction::Tracker::new(crate::idle_compaction::Knobs::from_env());
    if !resume_state.idle {
        idle_compact.turn_started(Utc::now());
    }
    // When the user's own idleness began, kept across an idle compaction's
    // park: the compaction is not activity, so the reaper keeps that schedule.
    let mut compact_origin: Option<tokio::time::Instant> = None;
    let mut reap_origin: Option<tokio::time::Instant> = None;

    let mut final_completed_turn = None;
    let final_status = loop {
        if idle_since.is_none() {
            reap_origin = None;
        }
        inner.set_background_tasks(
            &chat_id,
            background.next(
                turn.background_tasks(),
                idle_since.is_some(),
                tokio::time::Instant::now(),
            ),
        );
        let event: AgentEvent = if let Some(event) = prepared_events.pop_front() {
            event
        } else {
            // A parked chat's idle compaction, when one is due: how long to
            // wait (re-read off the wall clock at least every MAX_SLEEP), and
            // the instant the idle reaper must not beat.
            let compact_due = (idle_since.is_some()
                && !idle_compact.compacting()
                && inner.idle_compaction_on(harness_id, &chat_id, idle_compact.knobs()))
            .then(|| idle_compact.due_at())
            .flatten()
            .map(|due| (due - Utc::now()).to_std().unwrap_or_default());
            let compact_wait = compact_due.map(|wait| wait.min(crate::idle_compaction::MAX_SLEEP));
            let compact_deadline = compact_due.map(|wait| tokio::time::Instant::now() + wait);
            let compaction_holds_reaper = idle_compact.holds_reaper();
            let raw_event = tokio::select! {
                biased;
                changed = cancel_rx.changed(), if !interrupted => {
                    let _ = changed;
                    interrupted = true;
                    interrupt_deadline = Some(
                        tokio::time::Instant::now() + std::time::Duration::from_secs(3),
                    );
                    continue;
                }
                _ = tokio::time::sleep_until(
                    interrupt_deadline.unwrap_or_else(tokio::time::Instant::now)
                ), if interrupt_deadline.is_some() => AgentEvent::Done {
                    status: DoneStatus::Interrupted,
                    result: None,
                    error: None,
                    session_id: None,
                },
                _ = live_heartbeat.tick() => {
                    inner.touch_session(&chat_id);
                    continue;
                }
                // The driver's background count moved (a driver may update
                // it without emitting an event), or a held "background work
                // ended" is due: the top of the loop publishes either.
                _ = turn.background_changed() => continue,
                _ = tokio::time::sleep_until(
                    background.clear_at.unwrap_or_else(tokio::time::Instant::now)
                ), if background.clear_at.is_some() => continue,
                // A hang-up restarts the idle window, however long the call.
                _ = resume_state.voice_active.ended.notified() => {
                    if idle_since.is_some() {
                        idle_since = Some(tokio::time::Instant::now());
                    }
                    continue;
                }
                // An accepted update must not wait behind a warm between-turn
                // child for the full idle-reaper window. The completed turn is
                // already durable, so retire the parked process cleanly and let
                // the queued exclusive lease proceed.
                _ = tokio::time::sleep_until(tokio::time::Instant::now()),
                    if idle_since.is_some()
                        && !resume_state.voice_active.live()
                        && !compaction_holds_reaper
                        && inner.registry.update_pending(harness_id)
                        && !turn.background_live()
                        && (subagents.is_empty()
                            || last_subagent_activity.is_none_or(|at| at.elapsed() >= subagent_silence)) =>
                {
                    if let Some(token) = lock(&inner.runs)
                        .get(&chat_id)
                        .filter(|h| h.run_id == run_id)
                        .map(|h| h.interrupt_token.clone())
                    {
                        token.cancel();
                    }
                    break SessionStatus::Idle;
                }
                // Idle compaction: the cache is about to expire on a large
                // parked context. Re-checked on the wall clock, then against
                // everything that keeps a chat from being idle.
                _ = tokio::time::sleep(compact_wait.unwrap_or_default()),
                    if compact_wait.is_some() && !resume_state.voice_active.live() =>
                {
                    let now = Utc::now();
                    if idle_compact.due_at().is_none_or(|due| now < due) {
                        continue;
                    }
                    if !idle_compact.still_warm(now) {
                        tracing::info!(chat = %chat_id, "idle compaction skipped: the prompt cache expires too soon");
                        idle_compact.skip();
                        continue;
                    }
                    if let Some(reason) = inner.idle_compaction_blocker(&chat_id, &run_id, harness_id) {
                        tracing::info!(chat = %chat_id, reason, "idle compaction waits");
                        idle_compact.retry_later(now);
                        continue;
                    }
                    if !inner.start_idle_compaction(&chat_id, &run_id, harness_id) {
                        idle_compact.retry_later(now);
                        continue;
                    }
                    tracing::info!(
                        chat = %chat_id,
                        expires_at = ?idle_compact.expires_at(),
                        "idle compaction started before the prompt cache expires"
                    );
                    idle_compact.requested();
                    compact_origin = idle_since;
                    // Working now, not at the confirmation: the queue holds
                    // from this moment.
                    inner.set_status(&chat_id, SessionStatus::Working, true);
                    continue;
                }
                // Idle reaper (godspeed SESSION_IDLE_MS): a parked persistent session
                // nobody returned to within its window releases its child. The turn
                // was finalized at Done, so this end is clean — no aborted stamp.
                // A live background subagent is somebody still using the child:
                // the window counts from its last activity, and stretches to
                // `subagent_silence` while its sink is open.
                _ = tokio::time::sleep_until(
                    {
                        let window = if subagents.is_empty() { session_idle } else { subagent_silence };
                        // After an idle compaction, the user's idleness sets
                        // the schedule; a compaction still to come waits.
                        let base = idle_since
                            .map(|at| reap_origin.unwrap_or(at))
                            .map(|at| at.max(last_subagent_activity.unwrap_or(at)) + window)
                            .map(|base| compact_deadline.map_or(base, |due| base.max(due)));
                        match (base, reap_deferred_until) {
                            (Some(base), Some(deferred)) => base.max(deferred),
                            (base, deferred) => base.or(deferred).unwrap_or_else(tokio::time::Instant::now),
                        }
                    }
                ), if idle_since.is_some()
                    && !resume_state.voice_active.live()
                    && !compaction_holds_reaper => {
                    // A call that began after this wait was armed holds it off.
                    if resume_state.voice_active.live() {
                        continue;
                    }
                    // The driver's own report of background work (Claude's
                    // background agents and shells) is authoritative — it
                    // lists every task the process still runs — so it holds
                    // the runtime for as long as that work lives.
                    if turn.background_live() {
                        tracing::info!(chat = %chat_id, "idle reaper deferred: the agent reports background work");
                        reap_deferred_until = Some(tokio::time::Instant::now() + session_idle);
                        held_for_background = true;
                        continue;
                    }
                    if std::mem::take(&mut held_for_background) {
                        // The work just ended: a full idle window from here.
                        reap_deferred_until = Some(tokio::time::Instant::now() + session_idle);
                        continue;
                    }
                    tracing::info!(
                        chat = %chat_id,
                        live_subagents = subagents.len(),
                        "reaping idle persistent session"
                    );
                    if let Some(token) = lock(&inner.runs)
                        .get(&chat_id)
                        .filter(|h| h.run_id == run_id)
                        .map(|h| h.interrupt_token.clone())
                    {
                        token.cancel();
                    }
                    break SessionStatus::Idle;
                }
                // Engine-made events are final: a `show_image` image is
                // already in uploads, outside the generated-image intake root.
                Some(event) = engine_rx.recv() => {
                    prepared_events.push_back(event);
                    continue;
                }
                next = stream.next() => match next {
                    Some(Ok(event)) => event,
                    // A stream error while PARKED is a post-turn child death —
                    // the turn was already finalized, so the run ends clean
                    // instead of stamping a completed session Errored.
                    Some(Err(err)) if idle_since.is_some() => {
                        tracing::warn!(chat = %chat_id, error = %err, "parked session child died; ending clean");
                        break SessionStatus::Idle;
                    }
                    Some(Err(err)) => AgentEvent::Done {
                        status: DoneStatus::Errored,
                        result: None,
                        error: Some(err.to_string()),
                        session_id: None,
                    },
                    None if interrupted => AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    },
                    // Stream end while PARKED idle: a per-turn adapter closing
                    // after its final Done — a clean end, not a crash (the turn
                    // was already finalized). Persistent adapters keep the
                    // stream open and never hit this.
                    None if idle_since.is_some() => break SessionStatus::Idle,
                    None => AgentEvent::Done {
                        status: DoneStatus::Errored,
                        result: None,
                        error: Some("harness stream ended without Done".into()),
                        session_id: None,
                    },
                },
                _ = tokio::time::sleep_until(flush_at), if dirty || subagents.values().any(|s| s.dirty) => {
                    #[cfg(test)]
                    FLUSH_TICKS.with(|t| t.set(t.get() + 1));
                    // Coalesced STREAM_COMMIT_MS tick: one doc commit per window
                    // (parent + any dirty subagent docs).
                    last_flush = Some(tokio::time::Instant::now());
                    if dirty {
                        if let Err(err) = sync_segment(
                            doc_ref, &mut writer, &entry_id, &device_id, segment_started, &folded,
                        ) {
                            tracing::warn!(chat = %chat_id, error = %err, "segment sync failed");
                        }
                        dirty = false;
                    }
                    for sink in subagents.values_mut() {
                        sink.flush(&device_id);
                    }
                    // The journal keeps up with the transcript it backs.
                    inner.journal.flush(&chat_id);
                    continue;
                }
                // Turn-quiesce watchdog (see the knob above). Armed only when the
                // fold says nothing is in flight: an unresolved tool part is a
                // command still running (legitimately silent for minutes — the
                // rejected stall-timeout case), an unresolved input part is a
                // question awaiting the user. The live-plan chip is exempt from
                // the tool check: it is a singleton that never resolves. An EMPTY
                // fold still arms — a Steered boundary that no output ever
                // follows is one of the wedge shapes — it just parks without
                // writing a segment (an empty finalize would leave a stub entry).
                _ = tokio::time::sleep_until({
                    let mut window = quiesce_after.unwrap_or_default();
                    if self_continued_turn && let Some(short) = self_quiesce_after {
                        window = window.min(short);
                    }
                    last_stream_activity + window
                }), if quiesce_after.is_some()
                    && (self_continued_turn || !authoritative_prompt_end)
                    && idle_since.is_none()
                    && !interrupted
                    && steerable
                    && !folded.iter().any(|p| match p {
                        MessagePart::Tool { id, resolved: false, .. } => {
                            id != zeron_proto::LIVE_PLAN_TOOL_ID
                        }
                        MessagePart::Input { resolved: false, .. } => true,
                        _ => false,
                    }) =>
                {
                    tracing::warn!(
                        chat = %chat_id,
                        quiet_ms = quiesce_after.unwrap_or_default().as_millis() as u64,
                        "turn quiesced: stream silent after completed output with no \
                         turn-end; parking (suspected missing harness Done)"
                    );
                    // Some adapters close a completed response through this
                    // engine watchdog instead of a native Done. Preserve that
                    // completion notice, but never notify for an empty boundary
                    // or while an accepted steer still awaits delivery.
                    let completed_turn = ((!folded.is_empty() || writer.is_some())
                        && !inner.has_pending_steers(&chat_id, &run_id)
                        && !inner.continues_with_sent_message(&chat_id))
                        .then(|| entry_id.clone());
                    if !folded.is_empty() || writer.is_some() {
                        if let Err(err) = finish_segment(
                            doc_ref,
                            writer.take(),
                            &entry_id,
                            &device_id,
                            segment_started,
                            &folded,
                            MessageStatus::Complete,
                        ) {
                            tracing::warn!(chat = %chat_id, error = %err, "quiesce segment finish failed");
                        }
                        inner.note_message(&chat_id, &folded_text(&folded));
                        stamp_turn_stats(
                            &inner,
                            doc_ref,
                            &chat_id,
                            &entry_id,
                            TurnFacts {
                                harness: harness_id,
                                session_model: session_model.as_deref(),
                                request_model: request_model.as_deref(),
                                request_effort,
                                usage: turn_usage.take(),
                                wait_ms: turn_wait.finish(),
                            },
                        );
                    }
                    turn_usage = None;
                    turn_wait = TurnWait::default();
                    folded.clear();
                    dirty = false;
                    entry_id = new_id();
                    segment_started = now_ms();
                    idle_since = Some(tokio::time::Instant::now());
                    reap_deferred_until = None;
                    self_continued_turn = false;
                    inner.set_status_with_completion(
                        &chat_id, SessionStatus::Idle, false, completed_turn,
                    );
                    continue;
                }
            };

            prepared_events.extend(
                inner
                    .prepare_generated_image(&chat_id, raw_event, &mut seen_images)
                    .await,
            );
            let Some(event) = prepared_events.pop_front() else {
                continue;
            };
            event
        };

        // ── usage limits ───────────────────────────────────────────────
        // Engine state (the chat's Limited marker), never stream traffic:
        // viewports can't decode it and the transcript has the error. A
        // subagent's own limit stays its own (t3code #15665): only the
        // parent turn's end decides the chat.
        match &event {
            AgentEvent::UsageLimit { reset_at, window } => {
                turn_limit = Some((*reset_at, window.clone()));
                continue;
            }
            // Idle-compaction state, never stream traffic either.
            AgentEvent::PromptCache { ttl_secs } => {
                idle_compact.note_ttl(*ttl_secs);
                continue;
            }
            AgentEvent::CompactionSummary { text } => {
                idle_compact.note_summary(text);
                continue;
            }
            AgentEvent::Subagent { event: nested, .. }
                if matches!(
                    nested.as_ref(),
                    AgentEvent::UsageLimit { .. }
                        | AgentEvent::PromptCache { .. }
                        | AgentEvent::CompactionSummary { .. }
                ) =>
            {
                continue;
            }
            AgentEvent::Error { message } => turn_error = Some(message.clone()),
            _ => {}
        }

        // ── subagent routing ───────────────────────────────────────────
        // Tagged events NEVER fold into the parent transcript: they stream
        // into the subagent's own doc, and the parent keeps only the spawn
        // chip (ref + status + one-line tail) — refreshed through the live
        // fold while its segment still streams, else stamped in place (the
        // eager-done norm: the chip's entry finished before the background
        // subagent spoke). Handled BEFORE the parked gate so a parked
        // session's background traffic still reaches the subagent doc
        // without un-parking the chat.
        if let AgentEvent::Subagent {
            parent_tool_use_id,
            event: sub_event,
        } = &event
        {
            inner.publish(&chat_id, &event);
            last_subagent_activity = Some(tokio::time::Instant::now());
            // Background subagents can outlive the turn and be the only
            // traffic for minutes: keep the row (and its count) inside the
            // UI's staleness window while any is live.
            if !subagents.is_empty() {
                inner.touch_session(&chat_id);
            }
            let is_steer = matches!(
                sub_event.as_ref(),
                AgentEvent::UserMessage { .. } | AgentEvent::Steered { .. }
            );
            if is_steer {
                settled_subagents.remove(parent_tool_use_id);
            } else if settled_subagents.contains(parent_tool_use_id)
                && !subagents.contains_key(parent_tool_use_id)
            {
                // Straggler after the freeze: chip-only silence (the old
                // pre-viz behavior), never a reopened doc.
                continue;
            }
            let sub_id = subagent_doc_id(&chat_id, parent_tool_use_id);
            let chip_streaming = folded
                .iter()
                .any(|p| matches!(p, MessagePart::Tool { id, .. } if id == parent_tool_use_id));
            let sink_known = subagents.contains_key(parent_tool_use_id);
            // A Done with NO sink (a subagent that never streamed — codex
            // turn ends can beat registration) is chip-only: minting a doc
            // just to freeze it empty helps no one, and stamping the ref
            // would link the chip to that never-created doc (an empty tab
            // on click).
            let done_only = !sink_known && matches!(sub_event.as_ref(), AgentEvent::Done { .. });
            let opens_sink =
                !sink_known && !done_only && !foreign_subagents.contains(parent_tool_use_id) && {
                    let spawn = is_chat_spawn(parent_tool_use_id, &folded, doc_ref);
                    if !spawn {
                        foreign_subagents.insert(parent_tool_use_id.clone());
                    }
                    spawn
                };
            if chip_streaming {
                if !sink_known && !done_only {
                    for p in folded.iter_mut() {
                        if let MessagePart::Tool {
                            id,
                            call,
                            subagent_ref,
                            ..
                        } = p
                            && id == parent_tool_use_id
                            // Genus gate: a subagent ref may only ever bind
                            // to a SPAWN call — mis-keyed tagged traffic
                            // must not turn an ordinary chip into a spawn
                            // link (empty tab on click).
                            && call.is_subagent_spawn()
                        {
                            *subagent_ref = Some(sub_id.clone());
                        }
                    }
                }
                zeron_doc::fold_event_into_parts(&mut folded, &event);
                if !dirty {
                    dirty = true;
                    flush_at = next_commit(last_flush);
                }
            }
            // Open the sink lazily; an open failure degrades to chip-only.
            if opens_sink {
                let opened = inner.doc_host().and_then(|host| match host.open(&sub_id) {
                    Ok(handle) => Some(handle.writer()),
                    Err(err) => {
                        tracing::warn!(doc = %sub_id, error = %err, "subagent doc open failed (chip-only)");
                        None
                    }
                });
                if let Some(sub_doc) = opened {
                    subagents.insert(
                        parent_tool_use_id.clone(),
                        SubagentSink {
                            doc_id: sub_id.clone(),
                            doc: sub_doc,
                            entry_id: new_id(),
                            started_at: now_ms(),
                            entry_index: None,
                            written: Vec::new(),
                            folded: Vec::new(),
                            dirty: false,
                        },
                    );
                    inner.set_running_subagents(&chat_id, subagents.len());
                    if !chip_streaming {
                        let _ = doc_ref.update_subagent_chip(
                            parent_tool_use_id,
                            Some(&sub_id),
                            Some("running"),
                            None,
                        );
                    }
                }
            }
            let done = matches!(sub_event.as_ref(), AgentEvent::Done { .. });
            if done {
                settled_subagents.insert(parent_tool_use_id.clone());
                if !chip_streaming {
                    // A resumed run can finish an older chip without ever
                    // opening a sink. The chip's lifecycle is independent of
                    // whether this run received transcript content.
                    let _ = doc_ref.update_subagent_chip(
                        parent_tool_use_id,
                        None,
                        subagent_chip_update(sub_event),
                        None,
                    );
                }
            }
            if let Some(sink) = subagents.get_mut(parent_tool_use_id) {
                if let AgentEvent::UserMessage { text } = sub_event.as_ref() {
                    // A steer splits ENTRIES, not parts — handled at the
                    // sink level (the fold ignores UserMessage).
                    sink.push_user(&device_id, text);
                    continue;
                }
                let was_clean = !sink.dirty;
                zeron_doc::fold_event_into_parts(&mut sink.folded, sub_event);
                sink.dirty = true;
                // A sink waking on its own must arm the same commit window
                // the parent's dirty flag does — `flush_at` is otherwise only
                // rescheduled on the parent's flip, so a past deadline would
                // fire the commit branch on every event instead of once per
                // STREAM_COMMIT_MS window.
                if was_clean && !dirty && flush_at <= tokio::time::Instant::now() {
                    flush_at = next_commit(last_flush);
                }
                if done {
                    let status = match sub_event.as_ref() {
                        AgentEvent::Done {
                            status: DoneStatus::Errored,
                            ..
                        } => MessageStatus::Complete,
                        AgentEvent::Done {
                            status: DoneStatus::Interrupted,
                            ..
                        } => MessageStatus::Aborted,
                        _ => MessageStatus::Complete,
                    };
                    let sink = subagents.remove(parent_tool_use_id).expect("checked");
                    inner.set_running_subagents(&chat_id, subagents.len());
                    let doc_id = sink.doc_id.clone();
                    // FREEZE: the finished transcript uploads as a static R2
                    // blob (`blob/{chatId}/{subDocId}`) so viewers of
                    // finished subagents never wake the doc's room; dropping
                    // the sink unpins the doc for the LRU and the room
                    // idles. The live doc remains the fallback.
                    if let Some(json) = sink.finish(&device_id, status)
                        && let Some(host) = inner.doc_host()
                    {
                        host.upload_tool_sidecar(
                            &chat_id,
                            zeron_doc::SidecarPayload {
                                part_id: doc_id,
                                output: Some(json),
                                diff: None,
                            },
                        );
                    }
                }
            }
            continue;
        }

        // Any stream activity proves the run is alive — keep the session's
        // freshness inside the UI's 45s staleness window (throttled), and
        // push the quiesce watchdog's window out.
        inner.touch_session(&chat_id);
        last_stream_activity = tokio::time::Instant::now();
        // The engine's input bridge is the sole authority on input requests:
        // it mints the id and parks the resolver BEFORE emitting the event,
        // so a legitimate id is always pending here. A harness emitting its
        // own copy (a different id no resolver knows) would fold an
        // unanswerable twin chip into the doc — and answering the twin would
        // never resume the run. Dropped BEFORE the parked gate below: letting
        // it un-park the session and then dropping it would disarm the idle
        // reaper with no turn running (a leaked child no reap ever ends).
        if let AgentEvent::InputRequested { request_id, .. } = &event {
            let pending = lock(&inner.runs)
                .get(&chat_id)
                .map(|h| h.pending_inputs.clone());
            let known = pending.is_some_and(|p| lock(&p).contains_key(request_id));
            if !known {
                tracing::warn!(
                    chat = %chat_id,
                    request = %request_id,
                    "dropping harness-emitted InputRequested (unknown id; \
                     the engine input bridge owns this lifecycle)"
                );
                continue;
            }
        }
        // Capacity/occupancy can settle after Done; updating it must not reopen a turn.
        if let AgentEvent::ContextUsage { tokens, window } = &event {
            idle_compact.note_context(*tokens, *window);
            if let Err(err) = doc_ref.update_context_usage(*tokens, *window) {
                tracing::warn!(%chat_id, error = %err, "context usage write failed");
            }
            continue;
        }
        // PARKED: a steer boundary, a terminal Done, or SELF-CONTINUED OUTPUT
        // re-opens the session; everything else stays gated. The ACP child
        // keeps forwarding `session/update` frames after a turn completes,
        // and they split two ways:
        //
        // - Post-turn NOISE — late tool_call_updates for commands folded in a
        //   prior segment, command refreshes, reasoning heartbeats. Treating
        //   those as "the next turn" re-armed Working with no Done ever
        //   coming (the eternally-running session bug) and folded orphan
        //   parts into a phantom segment. Still dropped.
        // - SELF-CONTINUED WORK — Claude Code re-invokes itself when a
        //   background task finishes (turns no prompt started) and streams
        //   real output for them. Dropping those LOST transcript content
        //   (2026-08-12: "Build finished successfully…" streamed by the
        //   agent, absent from the doc). Fresh text or a genuinely new tool
        //   call resumes the session: new segment, Working, and the turn
        //   settles again via Done — or via the quiesce watchdog, which is
        //   what makes this resume safe where the naive version was not.
        //
        // The RESUME_GATE separates the two by arrival time: a finished
        // turn's tail flush lands within milliseconds of its Done, while a
        // self-continued turn starts a whole new agent round trip (seconds
        // at minimum, minutes in the incident). Inside the gate everything
        // non-boundary stays inert, exactly as before.
        let turn_was_active = idle_since.is_none();
        const RESUME_GATE: std::time::Duration = std::time::Duration::from_secs(1);
        if idle_since.is_some() {
            let self_continued = idle_since
                .is_some_and(|parked_at| parked_at.elapsed() >= RESUME_GATE)
                && (matches!(
                    &event,
                    AgentEvent::TextDelta { text } if !text.is_empty()
                ) || matches!(
                    &event,
                    AgentEvent::ToolCall { id, .. }
                        if id == zeron_proto::LIVE_PLAN_TOOL_ID || !seen_tools.contains(id)
                ));
            if self_continued {
                tracing::info!(
                    chat = %chat_id,
                    "parked session resumed by self-continued agent output"
                );
                idle_since = None;
                self_continued_turn = true;
                idle_compact.turn_started(Utc::now());
                // The park cleared the fold; rotate to a fresh entry and
                // fall through — this event is the new segment's first part.
                entry_id = new_id();
                segment_started = now_ms();
                inner.set_status(&chat_id, SessionStatus::Working, true);
            } else {
                match &event {
                    AgentEvent::SessionStarted { .. }
                        if resume_state.idle && !saw_session_started => {}
                    AgentEvent::Steered { .. } => {
                        idle_since = None;
                        inner.set_status(&chat_id, SessionStatus::Working, true);
                    }
                    AgentEvent::Done { .. } => {
                        idle_since = None;
                    }
                    // A question with NO turn behind it (post-turn permission
                    // noise): answer it empty right here. Un-parking into
                    // AwaitingInput would disarm the idle reaper with no Done
                    // ever coming — stranded status, leaked warm child.
                    AgentEvent::InputRequested { request_id, .. } => {
                        let resolver = lock(&inner.runs)
                            .get(&chat_id)
                            .and_then(|h| lock(&h.pending_inputs).remove(request_id));
                        if let Some(tx) = resolver {
                            let _ = tx.send(Vec::new());
                        }
                        tracing::debug!(chat = %chat_id, "parked session: post-turn input request auto-declined");
                        continue;
                    }
                    // A stale answer settling after its turn already closed:
                    // nothing is running — stay parked.
                    AgentEvent::InputResolved { .. } => continue,
                    _ => continue,
                }
            }
        }
        // Empty reasoning deltas are PURE heartbeats: redacted thinking and
        // tool-input-generation windows stream them with no text. They fold
        // to nothing, so journaling/publishing them is only noise (hundreds
        // per long turn observed) — the touch above already did their job.
        if matches!(&event, AgentEvent::ReasoningDelta { text } if text.is_empty()) {
            continue;
        }

        // Stale tool echoes: a ToolCall/ToolResult naming an id folded in a
        // PRIOR segment (the fold reset at a steer or park since) belongs to
        // a chip that already rendered in its own entry. Folding the echo
        // would splice a phantom chip into the middle of the current
        // segment's streaming text (the mid-word transcript splits). Dropped;
        // same-segment refreshes still land in place.
        let in_segment = |folded: &[MessagePart], id: &str| {
            folded
                .iter()
                .any(|p| matches!(p, MessagePart::Tool { id: pid, .. } if pid == id))
        };
        match &event {
            // The live plan chip is a deliberate singleton (every update
            // reuses `LIVE_PLAN_TOOL_ID` so the fold refreshes in place):
            // treating its reappearance after a park/steer reset as a stale
            // echo dropped the todo list for the rest of the run — from the
            // first boundary on, plans never rendered again.
            AgentEvent::ToolCall { id, .. } if id == zeron_proto::LIVE_PLAN_TOOL_ID => {}
            AgentEvent::ToolResult { id, .. } if id == zeron_proto::LIVE_PLAN_TOOL_ID => {}
            AgentEvent::ToolCall { id, .. } => {
                if !in_segment(&folded, id) && seen_tools.contains(id) {
                    continue;
                }
                seen_tools.insert(id.clone());
                // This call may be (or become) a spawn: look again.
                foreign_subagents.remove(id);
            }
            AgentEvent::ToolResult { id, .. }
                if !in_segment(&folded, id) && seen_tools.contains(id) =>
            {
                continue;
            }
            _ => {}
        }
        match &event {
            AgentEvent::ToolCall { id, .. }
                if id != zeron_proto::LIVE_PLAN_TOOL_ID && !closed_tools.contains(id) =>
            {
                if open_tools.insert(id.clone()) {
                    publish_open(&open_tools);
                }
            }
            AgentEvent::ToolResult { id, .. } => {
                closed_tools.insert(id.clone());
                if open_tools.remove(id) {
                    publish_open(&open_tools);
                }
            }
            AgentEvent::Done { .. } => {
                closed_tools.clear();
                if !open_tools.is_empty() {
                    open_tools.clear();
                    publish_open(&open_tools);
                }
            }
            _ => {}
        }

        // Startup-crash retry: a run that dies before ever starting (errored
        // Done, no SessionStarted, nothing streamed) means the AGENT CHILD
        // failed to come up — not that the injected resume id was bad. Since
        // the ACP conversion (2026-08-08) a stale id is handled inside the
        // harness (`session/load` falls back to `session/new`), so the old
        // guess here — tombstone the id, retry fresh — fired only on child
        // startup failures and permanently severed GOOD conversations (user
        // incident 2026-08-13). The id stays; retry ONCE against the same
        // user entry, resume and all, in case the crash was transient. A
        // helper that is down hard fails the retry too and surfaces its
        // crash text (the harness now appends exit status + stderr).
        if resume_state.resume_injected
            && !resume_state.idle
            && !resume_state.startup_retry
            && !saw_session_started
            && folded.is_empty()
            && !interrupted
            && matches!(
                &event,
                AgentEvent::Done {
                    status: DoneStatus::Errored,
                    ..
                }
            )
            && let Some(retry) = retry_request.take()
        {
            tracing::warn!(
                chat = %chat_id,
                "run died before session start; retrying once (resume kept)"
            );
            inner.remove_run(&chat_id, &run_id);
            let engine = SessionsEngine {
                inner: inner.clone(),
            };
            let chat = chat_id.clone();
            let message_id = resume_state.user_message_id.clone();
            tokio::spawn(async move {
                // The user entry write inside dispatch is idempotent by
                // message id; `startup_retry` makes this attempt final.
                if let Err(err) = engine
                    .dispatch_with(&chat, harness_id, retry, Some(message_id), true)
                    .await
                {
                    tracing::error!(chat = %chat, error = %err, "startup-crash retry dispatch failed");
                    // No run is coming: leaving the row Working would spin
                    // the session forever with nothing behind it.
                    engine
                        .inner
                        .set_status(&chat, SessionStatus::Errored, false);
                }
            });
            return;
        }

        // A steer boundary splits the assistant entry exactly where the fold resets.
        if let AgentEvent::Steered {
            next_assistant_message_id,
            ..
        } = &event
        {
            inner.publish(&chat_id, &event);
            // A steer boundary means a real prompt owns the turn again — its
            // Done will come; the short self-continued window stands down.
            self_continued_turn = false;
            // A message that reached the agent mid-compaction starts its turn
            // here: the compaction's turn ended at this boundary, with no
            // Done of its own. Its segment is the compaction's row.
            let compaction_ended = idle_compact.is_running();
            if compaction_ended {
                folded = vec![idle_compact.finish(&folded, None)];
                inner.end_idle_compaction(&chat_id, &run_id);
            }
            if let Err(err) = finish_segment(
                doc_ref,
                writer.take(),
                &entry_id,
                &device_id,
                segment_started,
                &folded,
                MessageStatus::Complete,
            ) {
                tracing::warn!(chat = %chat_id, error = %err, "segment finish failed");
            }
            if !compaction_ended {
                inner.note_message(&chat_id, &folded_text(&folded));
            }
            folded.clear();
            dirty = false;
            entry_id = next_assistant_message_id.clone().unwrap_or_else(new_id);
            segment_started = now_ms();
            // The elapsed timer is per user message, not per child process: a
            // steer boundary restarts it (matches the parked-resume path and
            // the composer's optimistic overlay, which already reads 0:00).
            inner.set_status(&chat_id, SessionStatus::Working, true);
            // The boundary confirms delivery of the oldest accepted steer —
            // retire its at-least-once ledger entry.
            let confirmed = lock(&inner.runs)
                .get(&chat_id)
                .filter(|h| h.run_id == run_id)
                .and_then(|h| lock(&h.routed_steers).pop_front());
            // The engine's own `/compact` began; anything else is a real turn.
            if confirmed
                .as_ref()
                .is_some_and(|steer| steer.idle_compaction)
            {
                idle_compact.running();
            } else {
                idle_compact.turn_started(Utc::now());
            }
            // Consumed: a steer carrying the fork history delivered it to
            // this runtime's provider session.
            if confirmed.is_some_and(|steer| steer.fork_history)
                && let Some(session) = lock(&inner.harness_sessions)
                    .get(&chat_id)
                    .map(|known| known.session_id.clone())
                    .filter(|id| !id.is_empty())
            {
                let _ = doc.set_fork_history_session(&session);
            }
            continue;
        }

        match &event {
            AgentEvent::SessionStarted {
                session_id,
                cwd,
                model,
                ..
            } => {
                saw_session_started = true;
                if !model.trim().is_empty() {
                    session_model = Some(model.trim().to_owned());
                }
                // The event's own cwd (where the harness actually created the
                // session) scopes the stored id, not the request's.
                inner.remember_harness_session(&chat_id, session_id, cwd);
                note_fork_history_session(&doc, carried_history, session_id);
            }
            AgentEvent::Done {
                session_id: Some(session_id),
                ..
            } => {
                inner.remember_harness_session(&chat_id, session_id, &run_cwd);
                note_fork_history_session(&doc, carried_history, session_id);
            }
            AgentEvent::InputRequested { questions, .. } => {
                // Known-id guaranteed: the unknown-id twin was dropped above,
                // before the parked gate.
                let approval = questions.iter().any(UserInputQuestion::is_approval);
                inner.set_awaiting_input(&chat_id, approval);
                turn_wait.open();
            }
            AgentEvent::InputResolved { .. } => {
                inner.set_status(&chat_id, SessionStatus::Working, false);
                turn_wait.close();
            }
            // The agent sends its next request with this result.
            AgentEvent::ToolResult { .. } => idle_compact.tool_result(Utc::now()),
            AgentEvent::Usage { .. } if usage_covers_turn(harness_id) => {
                turn_usage = zeron_doc::TurnUsage::from_event(&event);
            }
            _ => {}
        }

        inner.publish(&chat_id, &event);

        // Defensive rule from godspeed: a mid-run SessionStarted re-emission (Claude SDK
        // background re-invocations) must not wipe the segment being written.
        let skip_fold = matches!(&event, AgentEvent::SessionStarted { .. }) && !folded.is_empty();
        if !skip_fold {
            fold_event_into_parts(&mut folded, &event);
            // R2 sidecar PARKED (2026-08-10, product call): the fold's
            // summary/stats ARE the doc's whole record — no refs stamped, no
            // uploads. Full outputs survive only in the host's local run
            // journal. To reintroduce: `zeron_doc::sidecar_payload(&event)`
            // → `apply_sidecar_refs` → `doc_host.upload_tool_sidecar`, all
            // still in place and tested.
        }

        if let AgentEvent::Done { status, .. } = &event {
            // A question still pending at turn end can never be legitimately
            // answered (its turn is over): drain the resolvers NOW, or a late
            // `respond_input` finds one, emits InputResolved, and un-parks
            // the session into Working with no turn behind it — stranded
            // Working, timer forever, reaper disarmed. Empty answers unblock
            // the harness-side bridge like an interrupt does.
            let pending = lock(&inner.runs)
                .get(&chat_id)
                .filter(|h| h.run_id == run_id)
                .map(|h| h.pending_inputs.clone());
            if let Some(pending) = pending {
                for (_, tx) in lock(&pending).drain() {
                    let _ = tx.send(Vec::new());
                }
            }
            let message_status = match status {
                DoneStatus::Interrupted => MessageStatus::Aborted,
                DoneStatus::Completed | DoneStatus::Errored => MessageStatus::Complete,
            };
            // The end of an idle compaction's turn: its whole entry is the
            // compaction's quiet row, and nothing about it is news to the
            // user (no preview, no title, no completion ping). The queue it
            // held flows again before the status settles.
            let compaction_turn = idle_compact.compacting();
            if compaction_turn {
                let error = match (status, &event) {
                    (DoneStatus::Completed, _) => None,
                    (DoneStatus::Interrupted, _) => Some("stopped".to_owned()),
                    (DoneStatus::Errored, AgentEvent::Done { error, .. }) => error
                        .clone()
                        .or_else(|| turn_error.clone())
                        .or_else(|| Some(String::new())),
                    (DoneStatus::Errored, _) => Some(String::new()),
                };
                folded = vec![idle_compact.finish(&folded, error)];
                inner.end_idle_compaction(&chat_id, &run_id);
                turn_limit = None;
                turn_error = None;
            }
            // No dangling chips: a run that ends for ANY reason (completed,
            // errored, interrupted) terminally resolves its input parts — an
            // unresolved question must not outlive the run that asked it
            // (its resolver died with the run; an answer could never land).
            for part in folded.iter_mut() {
                if let MessagePart::Input { resolved, .. } = part {
                    *resolved = true;
                }
            }
            // A Done landing on a PARKED session with nothing streamed (the
            // idle reaper's or an interrupt's own teardown) has no entry to
            // finalize — writing one would leave an empty aborted stub.
            let nothing_streamed = writer.is_none() && folded.is_empty();
            if !nothing_streamed {
                if let Err(err) = finish_segment(
                    doc_ref,
                    writer.take(),
                    &entry_id,
                    &device_id,
                    segment_started,
                    &folded,
                    message_status,
                ) {
                    tracing::warn!(chat = %chat_id, error = %err, "final segment finish failed");
                }
                if !compaction_turn {
                    inner.note_message(&chat_id, &folded_text(&folded));
                    // Claude reports no usage for a compaction (its result
                    // says zero), so it gets no receipt either.
                    stamp_turn_stats(
                        &inner,
                        doc_ref,
                        &chat_id,
                        &entry_id,
                        TurnFacts {
                            harness: harness_id,
                            session_model: session_model.as_deref(),
                            request_model: request_model.as_deref(),
                            request_effort,
                            usage: turn_usage.take(),
                            wait_ms: turn_wait.finish(),
                        },
                    );
                }
            }
            turn_usage = None;
            turn_wait = TurnWait::default();
            if *status == DoneStatus::Completed {
                // A cleanly completed turn resets the auto-resume revival
                // budget: only consecutive crash-revive-crash cycles spend it.
                inner.journal.clear_resume_attempts(&chat_id);
            }
            // Exchange completed on an untitled chat → name it (fire-and-forget;
            // interrupted/errored turns never trigger naming).
            if *status == DoneStatus::Completed
                && !compaction_turn
                && let Some(titles) = inner.titles.get()
            {
                titles.maybe_generate(
                    &chat_id,
                    harness_id,
                    &user_prompt,
                    &run_cwd,
                    inner.doc_host(),
                );
            }
            // A turn stopped in place: the runtime lives on, parked like a
            // completed turn. Steers it had accepted but not yet delivered
            // were cancelled with the turn (never delivered, never
            // confirmed) — drop them, or they would hold the parked session
            // Working forever.
            let stopped_in_place =
                *status == DoneStatus::Interrupted && stops_turn_in_place && !interrupted;
            // A steer that stopped the turn to be read at once
            // (`SessionsEngine::steer_now`) takes them to deliver again
            // ahead of itself: they were sent first, and still go.
            if stopped_in_place
                && let Some((ledger, redeliver_on_stop, redeliver)) = lock(&inner.runs)
                    .get(&chat_id)
                    .filter(|h| h.run_id == run_id)
                    .map(|h| {
                        (
                            h.routed_steers.clone(),
                            h.redeliver_on_stop.clone(),
                            h.redeliver.clone(),
                        )
                    })
            {
                let cancelled: Vec<RoutedSteer> = lock(&ledger).drain(..).collect();
                if redeliver_on_stop.swap(false, std::sync::atomic::Ordering::AcqRel) {
                    lock(&redeliver).extend(cancelled);
                }
            }
            // An accepted steer awaiting its boundary owns the continuation:
            // the previous Done is an internal handoff, not a completion ping.
            // So does a message the user already sent that is still on its
            // way (see `continues_with_sent_message`); rows the user queued
            // themselves still notify.
            let pending_steer = inner.has_pending_steers(&chat_id, &run_id);
            let completed_turn = (*status == DoneStatus::Completed
                && !interrupted
                && turn_was_active
                && !compaction_turn
                && !pending_steer
                && !inner.continues_with_sent_message(&chat_id))
            .then(|| entry_id.clone());
            // PERSISTENT SESSION: a cleanly completed turn on a steerable
            // harness PARKS instead of ending — child + mailbox stay warm for
            // the next routed dispatch; per-turn state resets for it.
            // A failed idle compaction parks too: the runtime is fine, and
            // the chat must not turn Errored over housekeeping.
            if (*status == DoneStatus::Completed || stopped_in_place || compaction_turn)
                && steerable
                && !interrupted
                && !inner.registry.update_pending(harness_id)
            {
                folded.clear();
                dirty = false;
                entry_id = new_id();
                segment_started = now_ms();
                // Resume-retry is strictly a first-turn concern.
                saw_session_started = true;
                idle_since = Some(tokio::time::Instant::now());
                reap_deferred_until = None;
                self_continued_turn = false;
                if compaction_turn {
                    reap_origin = compact_origin.take();
                    // A moment for a message the compaction held to go out
                    // before a reap that is already due.
                    reap_deferred_until = Some(
                        tokio::time::Instant::now()
                            + session_idle.min(std::time::Duration::from_secs(15)),
                    );
                }
                // Accepted steers still own this runtime. Publishing Idle
                // here lets the ordinary queue overtake that continuation.
                inner.set_status_with_completion(
                    &chat_id,
                    if pending_steer {
                        SessionStatus::Working
                    } else {
                        SessionStatus::Idle
                    },
                    false,
                    completed_turn,
                );
                continue;
            }
            // A turn the provider refused for a usage limit: the driver's
            // signal, else the error text read the same way (drivers with
            // text-only failures). Reported before the Errored status
            // publishes, so watchers see the marker with it.
            let limit = std::mem::take(&mut turn_limit);
            let error_text = std::mem::take(&mut turn_error);
            if *status == DoneStatus::Errored && !interrupted {
                let done_error = match &event {
                    AgentEvent::Done { error, .. } => error.clone(),
                    _ => None,
                };
                let now = chrono::Utc::now();
                let limit = limit.or_else(|| {
                    done_error
                        .iter()
                        .chain(error_text.iter())
                        .find_map(|text| zeron_harness::limits::classify(text, now))
                        .map(|hit| (hit.reset_at, None))
                });
                if let Some((reset_at, window)) = limit
                    && let Some(listener) = inner.limit_listener.get()
                {
                    listener(
                        &chat_id,
                        crate::limit_recovery::LimitSignal {
                            reset_at,
                            window,
                            harness: harness_id,
                        },
                    );
                }
            }
            final_completed_turn = completed_turn;
            break match status {
                DoneStatus::Errored => SessionStatus::Errored,
                _ => SessionStatus::Idle,
            };
        }

        if !folded.is_empty() && !dirty {
            dirty = true;
            flush_at = next_commit(last_flush);
        }
    };

    // Any subagent still streaming when the run ends freezes as-is: the
    // parent process is gone, so nothing more can arrive on this stream.
    for (parent_id, sink) in subagents.drain() {
        let doc_id = sink.doc_id.clone();
        let _ = doc_ref.update_subagent_chip(&parent_id, None, Some("failed"), None);
        if let Some(json) = sink.finish(&device_id, MessageStatus::Aborted)
            && let Some(host) = inner.doc_host()
        {
            host.upload_tool_sidecar(
                &chat_id,
                zeron_doc::SidecarPayload {
                    part_id: doc_id,
                    output: Some(json),
                    diff: None,
                },
            );
        }
    }
    inner.set_running_subagents(&chat_id, 0);
    inner.set_background_tasks(&chat_id, 0);

    // Claim any accepted-but-unconfirmed steers BEFORE the handle goes away:
    // a routed send that raced this exit either finds its entry gone (we own
    // it — re-dispatched below) or reclaims it and starts a fresh run itself.
    let orphans: Vec<RoutedSteer> = lock(&inner.runs)
        .get(&chat_id)
        .filter(|h| h.run_id == run_id)
        .map(|h| std::mem::take(&mut *lock(&h.routed_steers)).into())
        .unwrap_or_default();
    inner.remove_run(&chat_id, &run_id);
    inner.set_status_with_completion(&chat_id, final_status, false, final_completed_turn);
    // A Stop cancels the messages it found waiting; one accepted after it
    // began is still the user's next message and must run.
    let orphans: Vec<RoutedSteer> = if inner
        .shutting_down
        .load(std::sync::atomic::Ordering::Acquire)
    {
        Vec::new()
    } else if interrupted {
        orphans.into_iter().filter(|s| s.after_stop).collect()
    } else {
        orphans
    };
    // An idle compaction that never ran is not owed to anyone.
    let orphans: Vec<RoutedSteer> = orphans.into_iter().filter(|s| !s.idle_compaction).collect();
    if !orphans.is_empty() {
        // The dying run accepted these into its mailbox but never confirmed a
        // Steered boundary (idle-reaper race, a mid-turn error discarding
        // queued boundary steers, a parked child death). Their user entries
        // are already in the transcript — a message that shows as sent must
        // never silently not run. Re-dispatch each as a fresh turn
        // (write_user_message dedupes by id; resume is engine-injected).
        let engine = SessionsEngine {
            inner: inner.clone(),
        };
        let chat = chat_id.clone();
        tokio::spawn(async move {
            for steer in orphans {
                let Some(mut request) = steer
                    .request
                    .map(|request| *request)
                    .or_else(|| engine.last_request(&chat))
                else {
                    tracing::warn!(chat = %chat, "orphaned steer lost: no run config to re-dispatch");
                    break;
                };
                request.prompt = steer.prompt.clone();
                request.resume = None;
                tracing::info!(chat = %chat, "re-dispatching steer orphaned by a dying run");
                let Some(host) = engine.inner.doc_host() else {
                    tracing::warn!(chat = %chat, "orphaned steer lost: doc host unavailable");
                    break;
                };
                if let Err(err) = host
                    .dispatch_with_source_context(
                        &engine,
                        &chat,
                        harness_id,
                        request,
                        Some(steer.message_id.clone()),
                    )
                    .await
                {
                    tracing::warn!(chat = %chat, error = %err, "orphaned steer re-dispatch failed");
                    engine
                        .inner
                        .set_status(&chat, SessionStatus::Errored, false);
                    break;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_first_change_after_a_pause_commits_at_once_and_a_stream_stays_paced() {
        let window = std::time::Duration::from_millis(STREAM_COMMIT_MS);
        let start = tokio::time::Instant::now();
        assert_eq!(next_commit(None), start, "a turn's first token");
        assert_eq!(next_commit(Some(start)), start + window, "just committed: a window on");
        tokio::time::advance(window * 3).await;
        assert_eq!(next_commit(Some(start)), tokio::time::Instant::now(), "quiet since");
        tokio::time::advance(window / 2).await;
        let recent = tokio::time::Instant::now() - window / 4;
        assert_eq!(next_commit(Some(recent)), recent + window);
    }

    #[test]
    fn the_mcp_server_leaves_preview_tools_out_without_a_window() {
        let cap = std::path::Path::new("/data/ipc-capabilities/x.cap");
        let windowed =
            super::zeron_mcp_server("/bin/godspeed".into(), 27654, "chat-1", "dev-1", true, cap);
        assert_eq!(windowed.args, ["mcp"]);
        assert_eq!(windowed.env["GODSPEED_CHAT_ID"], "chat-1");
        assert_eq!(
            windowed.env[zeron_rpc::auth::CAPABILITY_FILE_ENV],
            "/data/ipc-capabilities/x.cap"
        );
        assert!(!windowed.env.contains_key(zeron_proto::MCP_PREVIEW_ENV));
        // The run never sees the install's IPC token itself.
        assert!(windowed.env.keys().all(|k| !k.contains("TOKEN")));
        let headless =
            super::zeron_mcp_server("/bin/godspeed".into(), 27654, "chat-1", "dev-1", false, cap);
        assert_eq!(headless.env[zeron_proto::MCP_PREVIEW_ENV], "0");
    }

    #[test]
    fn cursor_recovery_converts_rich_messages_before_json_encoding() {
        let doc = zeron_doc::SessionDoc::init("cursor-rich-recovery").unwrap();
        let skill = zeron_proto::invocation::Invocation::Skill {
            name: "review \"quoted\"".into(),
            path: "/repo/quoted \"path\"/SKILL.md".into(),
            command: None,
        }
        .link();
        let previous = format!("Previous {skill}\nSecond line with \\ and \"quotes\"");
        doc.push_message(&zeron_doc::SessionMessageEntry {
            id: "u1".into(),
            role: zeron_doc::MessageRole::User,
            parts: vec![zeron_doc::MessagePart::Text {
                id: "u1-text".into(),
                text: previous.clone(),
            }],
            created_at: 0,
            device_id: "test".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
            turn_stats: None,
        })
        .unwrap();
        let current = format!("Current {skill}\nKeep **Markdown**");
        let delivered = super::cursor_unstarted_history(&doc, "u2", &current, false).unwrap();
        let (_, json) = delivered.split_once('\n').unwrap();
        let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(
            parsed["currentUserMessage"],
            zeron_proto::invocation::harness_prompt(&current, zeron_proto::HarnessId::Cursor)
        );
        assert_eq!(
            parsed["previousUserMessages"][0],
            zeron_proto::invocation::harness_prompt(&previous, zeron_proto::HarnessId::Cursor)
        );
    }

    #[test]
    fn cursor_without_a_session_id_retains_only_preceding_user_messages() {
        let doc = zeron_doc::SessionDoc::init("cursor-unstarted").unwrap();
        for (id, role, text) in [
            (
                "u1",
                zeron_doc::MessageRole::User,
                "first interrupted request",
            ),
            ("a1", zeron_doc::MessageRole::Assistant, "partial output"),
            ("u2", zeron_doc::MessageRole::User, "current request"),
            ("u3", zeron_doc::MessageRole::User, "future pending request"),
        ] {
            doc.push_message(&zeron_doc::SessionMessageEntry {
                id: id.into(),
                role,
                parts: vec![zeron_doc::MessagePart::Text {
                    id: format!("{id}-text"),
                    text: text.into(),
                }],
                created_at: 0,
                device_id: "test".into(),
                status: None,
                continuation_of: None,
                duration_ms: None,
                turn_stats: None,
            })
            .unwrap();
        }
        assert_eq!(
            super::cursor_unstarted_history(&doc, "u1", "first interrupted request", false)
                .unwrap(),
            "first interrupted request"
        );
        let prompt = super::cursor_unstarted_history(&doc, "u2", "current request", false).unwrap();
        assert!(prompt.contains("first interrupted request"));
        assert!(prompt.contains("current request"));
        assert!(!prompt.contains("partial output"));
        assert!(!prompt.contains("future pending request"));
        assert!(prompt.contains("do not rerun prior tools or side effects"));
        assert_eq!(
            super::cursor_unstarted_history(&doc, "u2", "current request", true).unwrap(),
            "current request",
            "content from the preceding turn is already in the native session"
        );
        assert!(
            super::cursor_unstarted_history(&doc, "u3", "future pending request", true)
                .unwrap()
                .contains("current request"),
            "an unacknowledged prompt after an older checkpoint must survive"
        );
        assert_eq!(doc.read_entries().unwrap().len(), 4);
    }

    #[test]
    fn cursor_history_stops_at_a_fresh_session() {
        let doc = zeron_doc::SessionDoc::init("cursor-cleared").unwrap();
        let marker = format!("{}1", zeron_doc::FRESH_SESSION_ENTRY_PREFIX);
        for (id, role, text) in [
            ("u1", zeron_doc::MessageRole::User, "before the clear"),
            (
                marker.as_str(),
                zeron_doc::MessageRole::System,
                "New session",
            ),
            ("u2", zeron_doc::MessageRole::User, "after the clear"),
            ("u3", zeron_doc::MessageRole::User, "current request"),
        ] {
            doc.push_message(&zeron_doc::SessionMessageEntry {
                id: id.into(),
                role,
                parts: vec![zeron_doc::MessagePart::Text {
                    id: format!("{id}-text"),
                    text: text.into(),
                }],
                created_at: 0,
                device_id: "test".into(),
                status: None,
                continuation_of: None,
                duration_ms: None,
                turn_stats: None,
            })
            .unwrap();
        }
        assert_eq!(
            super::cursor_unstarted_history(&doc, "u2", "after the clear", false).unwrap(),
            "after the clear"
        );
        let prompt = super::cursor_unstarted_history(&doc, "u3", "current request", false).unwrap();
        assert!(prompt.contains("after the clear"));
        assert!(!prompt.contains("before the clear"));
    }

    use zeron_proto::{HarnessId, RunRequest, SandboxLevel};

    #[tokio::test]
    async fn generated_image_failure_is_sanitized_even_inside_subagents() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionsEngine::new(
            "host".into(),
            Arc::new(RunJournal::open(dir.path().join("journals")).unwrap()),
            Arc::new(HarnessRegistry::new()),
        );
        let source = "/outside/private/source.png";
        let event = AgentEvent::Subagent {
            parent_tool_use_id: "child".into(),
            event: Box::new(AgentEvent::GeneratedImage {
                id: "i:image".into(),
                path: source.into(),
                name: "secret".into(),
                mime_type: "bad".into(),
            }),
        };
        let events = sessions
            .inner
            .prepare_generated_image("chat", event, &mut std::collections::HashSet::new())
            .await;
        assert_eq!(events.len(), 2);
        let mut parts = vec![];
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "i".into(),
                call: zeron_proto::ToolCall::Unknown {
                    name: "Generate image".into(),
                    input: None,
                },
            },
        );
        for event in &events {
            sessions.inner.publish("chat", event);
            let AgentEvent::Subagent {
                parent_tool_use_id,
                event,
            } = event
            else {
                panic!("lost owner")
            };
            assert_eq!(parent_tool_use_id, "child");
            fold_event_into_parts(&mut parts, event);
        }
        assert!(matches!(
            parts[0],
            MessagePart::Tool {
                is_error: true,
                resolved: true,
                ..
            }
        ));
        assert!(matches!(parts[1], MessagePart::Error { .. }));
        let journal =
            serde_json::to_string(&sessions.inner.journal.replay("chat", 0).unwrap()).unwrap();
        assert!(!journal.contains(source));
        assert!(!journal.contains("secret"));
    }

    /// The backwards journal scan must answer exactly what the old full forward
    /// replay did: newest non-empty id, cwd from the governing `SessionStarted`.
    #[tokio::test]
    async fn journal_harness_session_matches_forward_scan() {
        fn started(id: &str, cwd: &str) -> AgentEvent {
            AgentEvent::SessionStarted {
                harness: zeron_proto::HarnessId::ClaudeCode,
                model: "m".into(),
                tools: Vec::new(),
                cwd: cwd.into(),
                session_id: id.into(),
                assistant_message_id: "a".into(),
            }
        }
        fn done(id: Option<&str>) -> AgentEvent {
            AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: id.map(Into::into),
            }
        }
        fn text() -> AgentEvent {
            AgentEvent::TextDelta { text: "t".into() }
        }
        /// The pre-change implementation, verbatim, over a forward replay.
        fn forward(events: Vec<(u64, AgentEvent)>) -> Option<(String, String)> {
            let mut current_cwd = String::new();
            let mut found: Option<(String, String)> = None;
            for (_, event) in events {
                match event {
                    AgentEvent::SessionStarted {
                        session_id, cwd, ..
                    } => {
                        current_cwd = cwd;
                        if !session_id.is_empty() {
                            found = Some((session_id, current_cwd.clone()));
                        }
                    }
                    AgentEvent::Done {
                        session_id: Some(session_id),
                        ..
                    } if !session_id.is_empty() => {
                        found = Some((session_id, current_cwd.clone()));
                    }
                    _ => {}
                }
            }
            found
        }

        /// (chat id, journaled events, expected `(session id, cwd)`).
        type Case = (
            &'static str,
            Vec<AgentEvent>,
            Option<(&'static str, &'static str)>,
        );
        let cases: Vec<Case> = vec![
            ("empty", vec![], None),
            ("no-ids", vec![text(), done(None), done(Some(""))], None),
            (
                "started-only",
                vec![started("s1", "/a"), text()],
                Some(("s1", "/a")),
            ),
            (
                "done-inherits-run-cwd",
                vec![started("s1", "/a"), text(), done(Some("s2"))],
                Some(("s2", "/a")),
            ),
            (
                "done-before-any-started",
                vec![text(), done(Some("s1"))],
                Some(("s1", "")),
            ),
            (
                "empty-started-sets-cwd-for-later-done",
                vec![started("s1", "/a"), started("", "/b"), done(Some("s2"))],
                Some(("s2", "/b")),
            ),
            (
                "later-empty-started-does-not-override",
                vec![
                    started("s1", "/a"),
                    done(Some("s2")),
                    started("", "/b"),
                    text(),
                ],
                Some(("s2", "/a")),
            ),
            (
                "newest-run-wins",
                vec![
                    started("s1", "/a"),
                    done(Some("s1")),
                    started("s3", "/c"),
                    text(),
                ],
                Some(("s3", "/c")),
            ),
            (
                "empty-done-ids-ignored",
                vec![started("s1", "/a"), done(Some("")), done(None)],
                Some(("s1", "/a")),
            ),
            (
                "only-empty-started-then-done-from-older-run",
                vec![
                    started("s1", "/a"),
                    done(Some("s9")),
                    started("", "/b"),
                    done(None),
                ],
                Some(("s9", "/a")),
            ),
        ];

        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionsEngine::new(
            "host".into(),
            Arc::new(RunJournal::open(dir.path().join("journals")).unwrap()),
            Arc::new(HarnessRegistry::new()),
        );
        for (chat, events, want) in cases {
            for event in &events {
                sessions.inner.journal.append(chat, event).unwrap();
            }
            let want = want.map(|(id, cwd)| (id.to_string(), cwd.to_string()));
            let replayed = sessions.inner.journal.replay(chat, 0).unwrap();
            assert_eq!(forward(replayed), want, "{chat}: reference");
            assert_eq!(sessions.inner.journal_harness_session(chat), want, "{chat}");
        }
        // Torn tail: the last complete SessionStarted still governs.
        let path = dir.path().join("journals").join("started-only.jsonl");
        let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        std::io::Write::write_all(&mut f, b"{\"seq\":3,\"event\":{\"type\":\"done\"").unwrap();
        assert_eq!(
            sessions.inner.journal_harness_session("started-only"),
            Some(("s1".into(), "/a".into()))
        );
    }

    fn request() -> RunRequest {
        RunRequest {
            instance: None,
            mcp: None,
            prompt: "first".into(),
            harness: None,
            model: Some("grok-4.6".into()),
            reasoning: Some(zeron_proto::ReasoningLevel::High),
            model_options: serde_json::Map::new(),
            cwd: "/tmp".into(),
            sandbox: SandboxLevel::WorkspaceWrite,
            auto_approve: true,
            resume: None,
            attachments: Vec::new(),
            worktree: None,
            access: None,
            env: Default::default(),
        }
    }

    #[test]
    fn folder_spellings_are_the_same_directory() {
        assert!(super::same_dir("/Users/dev", "/Users/dev/"));
        assert!(super::same_dir("/", "//"));
        assert!(!super::same_dir("/Users/dev", "/Users/dev2"));
        assert!(!super::same_dir("", "/"));
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().join("real");
            std::fs::create_dir(&real).unwrap();
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(super::same_dir(
                &real.to_string_lossy(),
                &link.to_string_lossy()
            ));
        }
    }

    #[test]
    fn a_remote_send_lines_up_with_the_live_runtime() {
        let mut live = request();
        live.cwd = "/Users/dev/project".into();
        live.access = Some(zeron_proto::RunAccess {
            mode: zeron_proto::AccessMode::AutoAcceptEdits,
            writable_roots: vec!["/Users/dev/.godspeed/agents/a1".into()],
        });
        // The phone: trailing slash, no roots, legacy access pair.
        let mut next = request();
        next.cwd = "/Users/dev/project/".into();
        super::align_with_live(&mut next, &live);
        assert_eq!(next.cwd, live.cwd);
        assert_eq!(next.writable_roots(), live.writable_roots());
        assert_eq!(
            next.access_mode(),
            zeron_proto::AccessMode::Auto,
            "mode untouched"
        );

        // Roots the sender did name are its own.
        let mut other = request();
        other.access = Some(zeron_proto::RunAccess {
            mode: zeron_proto::AccessMode::Auto,
            writable_roots: vec!["/elsewhere".into()],
        });
        super::align_with_live(&mut other, &live);
        assert_eq!(other.writable_roots(), ["/elsewhere".to_string()]);
    }

    #[test]
    fn config_changes_name_each_field_and_redact_env() {
        let live = request();
        let mut next = request();
        next.cwd = "/var".into();
        next.set_access_mode(zeron_proto::AccessMode::FullAccess);
        next.model = Some("grok-5".into());
        next.model_options
            .insert("fastMode".into(), serde_json::json!(true));
        next.env.insert("API_TOKEN".into(), "s3cret".into());
        let changes = super::config_changes(HarnessId::Mock, &live, HarnessId::Mock, &next);
        let joined = changes.join("; ");
        assert!(joined.contains(r#"cwd "/tmp" -> "/var""#), "{joined}");
        assert!(
            joined.contains("access mode Auto -> FullAccess"),
            "{joined}"
        );
        assert!(
            joined.contains("model Some(\"grok-4.6\") -> Some(\"grok-5\")"),
            "{joined}"
        );
        assert!(joined.contains("model option fastMode"), "{joined}");
        assert!(
            joined.contains("env API_TOKEN changed (value redacted)"),
            "{joined}"
        );
        assert!(!joined.contains("s3cret"), "{joined}");
        // Spellings of one option value are no change.
        let mut respelled = request();
        respelled
            .model_options
            .insert("fastMode".into(), serde_json::json!("true"));
        let mut base = request();
        base.model_options
            .insert("fastMode".into(), serde_json::json!(true));
        assert!(
            super::config_changes(HarnessId::Mock, &base, HarnessId::Mock, &respelled).is_empty()
        );
    }

    struct IdleStartupFixture {
        idle_calls: Arc<std::sync::atomic::AtomicUsize>,
        inference_calls: Arc<std::sync::atomic::AtomicUsize>,
        fail: bool,
    }
    #[async_trait::async_trait]
    impl zeron_harness::Harness for IdleStartupFixture {
        fn id(&self) -> HarnessId {
            HarnessId::Codex
        }
        fn display_name(&self) -> &str {
            "Offline idle fixture"
        }
        fn supports_steering(&self) -> bool {
            false
        }
        fn steering_mode(&self) -> zeron_proto::SteeringMode {
            zeron_proto::SteeringMode::TurnBoundary
        }
        fn reasoning_levels(&self) -> &[zeron_proto::ReasoningLevel] {
            &[]
        }
        async fn models(&self) -> Result<Vec<zeron_proto::Model>, zeron_harness::HarnessError> {
            Ok(vec![])
        }
        async fn start_idle(
            &self,
            request: RunRequest,
            _controls: zeron_harness::RunControls,
        ) -> Result<
            futures::stream::BoxStream<'static, Result<AgentEvent, zeron_harness::HarnessError>>,
            zeron_harness::HarnessError,
        > {
            use futures::StreamExt;
            self.idle_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert!(request.prompt.is_empty());
            assert_eq!(request.resume.as_deref(), Some("old-native-thread"));
            let event = if self.fail {
                AgentEvent::Done {
                    status: zeron_proto::DoneStatus::Errored,
                    result: None,
                    error: Some("offline startup failed".into()),
                    session_id: None,
                }
            } else {
                AgentEvent::SessionStarted {
                    harness: HarnessId::Codex,
                    model: "fixture".into(),
                    tools: vec![],
                    cwd: request.cwd,
                    session_id: "new-native-thread".into(),
                    assistant_message_id: "fixture-empty".into(),
                }
            };
            Ok(futures::stream::iter([Ok(event)])
                .chain(futures::stream::pending())
                .boxed())
        }
        async fn run(
            &self,
            _request: RunRequest,
            _controls: zeron_harness::RunControls,
        ) -> Result<
            futures::stream::BoxStream<'static, Result<AgentEvent, zeron_harness::HarnessError>>,
            zeron_harness::HarnessError,
        > {
            self.inference_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(zeron_harness::HarnessError::Protocol(
                "fixture forbids inference".into(),
            ))
        }
    }

    async fn idle_startup_case(fail: bool) {
        use super::*;
        let temp = tempfile::tempdir().unwrap();
        let idle_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let inference_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let registry = crate::HarnessRegistry::new();
        registry.register(Arc::new(IdleStartupFixture {
            idle_calls: idle_calls.clone(),
            inference_calls: inference_calls.clone(),
            fail,
        }));
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            Arc::new(registry),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        core.workspace
            .create_chat("idle", None, Some(&core.device_id), None, None)
            .unwrap();
        let mut request = request();
        request.prompt.clear();
        core.sessions
            .inner
            .remember_harness_session("idle", "old-native-thread", &request.cwd);
        core.sessions.start_idle("idle", request).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let completed = if fail {
                    core.sessions
                        .session_status("idle")
                        .is_some_and(|s| s.status == SessionStatus::Errored)
                } else {
                    core.sessions.inner.resume_for("idle", "/tmp").as_deref()
                        == Some("new-native-thread")
                };
                if completed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(idle_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(inference_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        let entries = core
            .doc_host
            .open("idle")
            .unwrap()
            .doc()
            .read_entries()
            .unwrap();
        assert!(
            !entries
                .iter()
                .any(|entry| entry.role == zeron_doc::MessageRole::User)
        );
        if !fail {
            assert!(entries.is_empty());
            assert_eq!(
                core.sessions.session_status("idle").unwrap().status,
                SessionStatus::Idle
            );
            assert_eq!(
                core.workspace.chat_harness_session("idle").unwrap().0,
                "new-native-thread"
            );
            let events = core.sessions.inner.journal.replay("idle", 0).unwrap();
            assert!(events.iter().any(|(_, event)| matches!(event, AgentEvent::SessionStarted { session_id, .. } if session_id == "new-native-thread")));
        }
        core.sessions.shutdown().await;
    }
    #[tokio::test]
    async fn voice_idle_startup_failure_never_retries_as_inference() {
        idle_startup_case(true).await;
    }
    #[tokio::test]
    async fn voice_idle_startup_remembers_thread_without_creating_messages() {
        idle_startup_case(false).await;
    }

    #[test]
    fn live_routing_requires_the_same_runtime_configuration() {
        let initial = request();
        let config = RuntimeConfig::new(
            HarnessId::Grok,
            &initial,
            Arc::new(zeron_harness::AcpHarness::grok()),
        );

        let mut follow_up = initial.clone();
        follow_up.prompt = "second".into();
        follow_up.resume = Some("session-1".into());
        assert!(config.can_route(HarnessId::Grok, &follow_up));
        assert!(!config.can_route(HarnessId::Devin, &follow_up));

        // Images ride the mailbox: they never force a replacement runtime.
        follow_up.attachments.push("/tmp/image.png".into());
        assert!(config.can_route(HarnessId::Grok, &follow_up));

        // Another client's spelling of the same option value is the same runtime.
        let mut spelled = initial.clone();
        spelled
            .model_options
            .insert("fastMode".into(), serde_json::json!(true));
        let config = RuntimeConfig::new(
            HarnessId::Grok,
            &spelled,
            Arc::new(zeron_harness::AcpHarness::grok()),
        );
        follow_up
            .model_options
            .insert("fastMode".into(), serde_json::json!("true"));
        assert!(config.can_route(HarnessId::Grok, &follow_up));

        follow_up.model = Some("grok-4.5".into());
        assert!(!config.can_route(HarnessId::Grok, &follow_up));
        follow_up.model = initial.model.clone();

        follow_up.reasoning = Some(zeron_proto::ReasoningLevel::Medium);
        assert!(!config.can_route(HarnessId::Grok, &follow_up));
    }

    #[test]
    fn claude_routing_compares_what_the_cli_launches_with() {
        let claude = || -> Arc<dyn Harness> { Arc::new(zeron_harness::ClaudeHarness::new()) };
        let mut initial = request();
        initial.model = Some("claude-opus-5-5".into());
        initial
            .model_options
            .insert("fastMode".into(), serde_json::json!(false));
        initial.set_access_mode(zeron_proto::AccessMode::AutoAcceptEdits);
        let config = RuntimeConfig::new(HarnessId::ClaudeCode, &initial, claude());

        // The CLI reads the sandbox level only through the access mode; an
        // option that launches no flag in either spelling is the same runtime.
        let mut follow_up = initial.clone();
        follow_up.sandbox = SandboxLevel::DangerFullAccess;
        follow_up.model_options.clear();
        follow_up.worktree = None;
        assert!(config.can_route(HarnessId::ClaudeCode, &follow_up));

        follow_up
            .model_options
            .insert("fastMode".into(), serde_json::json!("true"));
        assert!(!config.can_route(HarnessId::ClaudeCode, &follow_up));
        follow_up.model_options.clear();

        follow_up.cwd = "/elsewhere".into();
        assert!(!config.can_route(HarnessId::ClaudeCode, &follow_up));
    }

    #[test]
    fn clean_tool_ids_ride_verbatim_and_fit_id_re() {
        let id = subagent_doc_id("chat-abc123", "toolu_01EjFLnNhCiMR2PBNKcVvkT");
        assert_eq!(id, "chat-abc123--sub--toolu_01EjFLnNhCiMR2PBNKcVvkT");
        assert!(id.len() <= 128);
        assert!(
            id.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
    }

    #[test]
    fn unclean_or_oversized_ids_hash_deterministically() {
        let dirty = subagent_doc_id("chat", "call/with:odd chars");
        assert!(
            dirty
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "{dirty}"
        );
        assert_eq!(dirty, subagent_doc_id("chat", "call/with:odd chars"));
        let long_chat = "c".repeat(100);
        let long = subagent_doc_id(&long_chat, &"t".repeat(64));
        assert!(long.len() <= 128, "{}", long.len());
        // Distinct inputs stay distinct.
        assert_ne!(
            subagent_doc_id("chat", "a:b"),
            subagent_doc_id("chat", "a:c")
        );
    }

    #[tokio::test]
    async fn subagent_sink_flush_clears_dirty_when_nothing_folded() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(zeron_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            crate::doc_host::DocHostConfig {
                device_id: "dev-test".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("chat-sub-flush--sub--t1").unwrap();
        let mut sink = SubagentSink {
            doc_id: "chat-sub-flush--sub--t1".into(),
            doc: handle.writer(),
            entry_id: "entry-1".into(),
            started_at: 0,
            entry_index: None,
            written: Vec::new(),
            folded: Vec::new(),
            dirty: true,
        };
        // Nothing to write is still a completed flush — left set, the flag
        // holds the run loop's commit guard open on a past deadline.
        sink.flush("dev-test");
        assert!(!sink.dirty);
    }

    /// Feed-by-hand harness: the test pushes wire events through a channel
    /// and decides when the stream ends.
    struct FeedHarness {
        feed: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    }

    #[async_trait::async_trait]
    impl Harness for FeedHarness {
        fn id(&self) -> HarnessId {
            HarnessId::Mock
        }
        fn display_name(&self) -> &str {
            "Feed"
        }
        fn supports_steering(&self) -> bool {
            true
        }
        fn steering_mode(&self) -> zeron_proto::SteeringMode {
            zeron_proto::SteeringMode::StepBoundary
        }
        fn reasoning_levels(&self) -> &[zeron_proto::ReasoningLevel] {
            &[zeron_proto::ReasoningLevel::Medium]
        }
        async fn models(&self) -> Result<Vec<zeron_proto::Model>, zeron_harness::HarnessError> {
            Ok(vec![])
        }
        async fn run(
            &self,
            _request: RunRequest,
            _controls: RunControls,
        ) -> Result<
            futures::stream::BoxStream<'static, Result<AgentEvent, zeron_harness::HarnessError>>,
            zeron_harness::HarnessError,
        > {
            let mut feed = self
                .feed
                .lock()
                .unwrap()
                .take()
                .expect("FeedHarness serves one run per test");
            Ok(futures::stream::poll_fn(move |cx| feed.poll_recv(cx).map(|e| e.map(Ok))).boxed())
        }
    }

    #[test]
    fn turn_wait_counts_overlapping_requests_once() {
        let mut wait = super::TurnWait::default();
        assert_eq!(wait.finish(), None, "no question, no wait");
        wait.open();
        wait.open();
        std::thread::sleep(std::time::Duration::from_millis(15));
        wait.close();
        // Still one open: the clock keeps running until the last closes.
        assert!(wait.since.is_some());
        wait.close();
        let first = wait.total;
        assert!(first >= std::time::Duration::from_millis(15));
        // A request still open at turn end waited until the end.
        wait.open();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let ms = wait.finish().unwrap();
        assert!(ms as u128 >= first.as_millis() + 5, "{ms}");
        assert_eq!(wait.finish(), None, "finish resets");
    }

    #[test]
    fn receipt_model_prefers_a_concrete_pick_then_the_harness_report() {
        use super::receipt_model;
        assert_eq!(
            receipt_model(Some("claude-opus-5-5"), Some("claude-opus-4-8"), None).as_deref(),
            Some("claude-opus-5-5")
        );
        // An alias pick defers to what actually ran.
        assert_eq!(
            receipt_model(Some("opus"), Some("claude-opus-5-5"), None).as_deref(),
            Some("claude-opus-5-5")
        );
        assert_eq!(
            receipt_model(None, None, Some("gpt-5.5")).as_deref(),
            Some("gpt-5.5")
        );
        assert_eq!(receipt_model(Some("opus"), None, None).as_deref(), Some("opus"));
        assert_eq!(receipt_model(None, Some("  "), None), None);
        assert!(super::usage_covers_turn(HarnessId::ClaudeCode));
        assert!(super::usage_covers_turn(HarnessId::Codex));
        assert!(!super::usage_covers_turn(HarnessId::Pi));
        assert!(!super::usage_covers_turn(HarnessId::Opencode));
    }

    // A finished turn stamps its receipt numbers on its entry: the model the
    // harness reported, the run's effort, the turn's usage and its wait.
    #[tokio::test]
    async fn finished_turn_stamps_its_stats_on_the_entry() {
        use super::*;
        let (feed, rx) = mpsc::unbounded_channel();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(FeedHarness {
            feed: Mutex::new(Some(rx)),
        }));
        let dir = tempfile::tempdir().unwrap();
        let core =
            crate::EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock, None)
                .unwrap();
        let chat = "chat-turn-stats";
        core.sessions
            .dispatch(chat, HarnessId::Mock, request(), None)
            .await
            .unwrap();
        for event in [
            AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "mock-1".into(),
                tools: vec![],
                cwd: "/tmp".into(),
                session_id: "hs-1".into(),
                assistant_message_id: "a1".into(),
            },
            AgentEvent::TextDelta {
                text: "done".into(),
            },
            AgentEvent::Usage {
                input_tokens: 12,
                output_tokens: 34,
                cache_read_tokens: Some(5_000),
                cache_write_tokens: None,
            },
            AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: None,
            },
        ] {
            feed.send(event).unwrap();
        }
        let handle = core.doc_host.open(chat).unwrap();
        let mut stats = None;
        for _ in 0..100 {
            stats = handle
                .doc()
                .read_entries()
                .unwrap()
                .into_iter()
                .find_map(|entry| entry.turn_stats);
            if stats.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let stats = stats.expect("turn stats stamped");
        assert_eq!(stats.harness.as_deref(), Some("mock"));
        // No chat config row here: what the harness reported running beats
        // the bare request.
        assert_eq!(stats.model.as_deref(), Some("mock-1"));
        assert_eq!(stats.effort.as_deref(), Some("high"));
        assert_eq!(
            stats.usage,
            Some(zeron_doc::TurnUsage {
                input_tokens: 12,
                output_tokens: 34,
                cache_read_tokens: Some(5_000),
                cache_write_tokens: None,
            })
        );
        assert_eq!(stats.wait_ms, None);
        // The harness session rides along for the usage history's dedupe,
        // and the history hears about the turn.
        assert_eq!(stats.session_id.as_deref(), Some("hs-1"));
        assert!(core.usage_history.noted(chat));
        // An index over this engine's chats (no agent logs) reads the turn:
        // from the live doc when noted, and from the saved snapshot in a
        // backfill once the chat is a registry row.
        let index = |name: &str| {
            crate::UsageIndex::open(
                &dir.path().join(name),
                crate::UsageLogRoots::default(),
                Some(crate::UsageDeps {
                    store: core.doc_host.store(),
                    workspace: core.workspace.clone(),
                    doc_host: core.doc_host.clone(),
                }),
            )
        };
        let request = zeron_proto::UsageHistoryRequest {
            range: zeron_proto::UsageRange::Today,
            time_zone: Some("UTC".into()),
        };
        let live = index("usage-live");
        live.note_turn(chat);
        let history = live.history(request.clone()).await.unwrap();
        assert_eq!(history.total.turns, 1);
        assert_eq!(history.total.tokens.cache_read, 5_000);
        core.workspace.create_chat(chat, None, None, None, None).unwrap();
        core.doc_host.flush_all();
        let backfill = index("usage-backfill");
        let history = backfill.history(request).await.unwrap();
        assert_eq!(history.total.turns, 1);
        assert_eq!(history.by_provider[0].label, "Mock");
        core.sessions.shutdown().await;
    }

    // A tagged subagent event that folds to NO parts used to leave its sink
    // dirty forever: the commit branch's guard stayed true on a deadline in
    // the past and the run loop burned a core until real content arrived.
    #[tokio::test]
    async fn empty_subagent_events_commit_once_per_window_not_per_tick() {
        use super::*;
        FLUSH_TICKS.with(|t| t.set(0));
        let (feed, rx) = mpsc::unbounded_channel();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(FeedHarness {
            feed: Mutex::new(Some(rx)),
        }));
        let dir = tempfile::tempdir().unwrap();
        let core =
            crate::EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock, None)
                .unwrap();
        let chat = "chat-sink-spin";
        core.sessions
            .dispatch(chat, HarnessId::Mock, request(), None)
            .await
            .unwrap();
        feed.send(AgentEvent::SessionStarted {
            harness: HarnessId::Mock,
            model: "mock-1".into(),
            tools: vec![],
            cwd: "/tmp".into(),
            session_id: "hs-1".into(),
            assistant_message_id: "a1".into(),
        })
        .unwrap();
        // A background subagent's shape: its spawn's turn ends, and it speaks
        // after the parent's last commit window, so its sink wakes with the
        // parent clean, parked and past its deadline.
        feed.send(AgentEvent::ToolCall {
            id: "tool-1".into(),
            call: zeron_proto::ToolCall::Unknown {
                name: "Agent: probe".into(),
                input: None,
            },
        })
        .unwrap();
        feed.send(done(DoneStatus::Completed)).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(3 * STREAM_COMMIT_MS)).await;
        // Empty events trickling in inside one window: the first must arm it
        // rather than commit, and no later one commits on its own.
        for _ in 0..12 {
            feed.send(AgentEvent::Subagent {
                parent_tool_use_id: "tool-1".into(),
                event: Box::new(AgentEvent::ReasoningDelta {
                    text: String::new(),
                }),
            })
            .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // Well past several commit windows with the stream still open: the
        // loop must idle between commits, not spin on a past deadline.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let ticks = FLUSH_TICKS.with(|t| t.get());
        assert!(
            (1..=8).contains(&ticks),
            "commit branch fired {ticks} times in 1s for 12 empty subagent events"
        );
        assert_eq!(
            core.sessions
                .session_status(chat)
                .map(|s| (s.status, s.running_subagents)),
            Some((SessionStatus::Idle, 1)),
            "parked, with the subagent's sink open"
        );
        core.sessions.shutdown().await;
    }

    /// The badge counts what the lanes card lists: this chat's spawn chips.
    /// In the live claude 2.1.310 shape a forked skill streams under its
    /// Skill call, and each agent it spawns under that agent's own call, a
    /// chip of the skill's doc (#999: a chat badged "3" over an empty card).
    #[tokio::test]
    async fn running_subagents_count_only_this_chats_spawn_chips() {
        use super::*;
        let (feed, rx) = mpsc::unbounded_channel();
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(FeedHarness {
            feed: Mutex::new(Some(rx)),
        }));
        let dir = tempfile::tempdir().unwrap();
        let core =
            crate::EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Mock, None)
                .unwrap();
        let chat = "chat-lanes";
        core.sessions
            .dispatch(chat, HarnessId::Mock, request(), None)
            .await
            .unwrap();
        let call = |id: &str, name: &str| AgentEvent::ToolCall {
            id: id.into(),
            call: zeron_proto::ToolCall::Unknown {
                name: name.into(),
                input: None,
            },
        };
        let tagged = |parent: &str, event: AgentEvent| AgentEvent::Subagent {
            parent_tool_use_id: parent.into(),
            event: Box::new(event),
        };
        for event in [
            started(),
            // The Skill call, then its task start re-decoding it. A frame
            // tagged before the re-decode stays foreign until the spawn
            // folds, and the sink opens for the frames after it.
            call("skill-1", "Skill"),
            tagged("skill-1", text("early")),
            call("skill-1", "Agent: /fanout"),
            tagged(
                "skill-1",
                AgentEvent::UserMessage {
                    text: "Fan out two agents.".into(),
                },
            ),
            tagged("skill-1", call("nested-1", "Agent: alpha")),
            tagged("skill-1", call("nested-2", "Agent: bravo")),
            tagged("nested-1", text("sleeping")),
            tagged("nested-2", text("sleeping")),
            // A `forked-command-*` id no chip carries (a typed fork's, after its turn).
            tagged("forked-command-fanout", text("the fork, replayed")),
            text("fanned out"),
        ] {
            feed.send(event).unwrap();
        }
        let parts_of = |doc_id: &str| -> Vec<MessagePart> {
            core.doc_host
                .open(doc_id)
                .ok()
                .and_then(|h| h.doc().read_entries().ok())
                .unwrap_or_default()
                .into_iter()
                .flat_map(|e| e.parts)
                .collect()
        };
        let skill_doc = subagent_doc_id(chat, "skill-1");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        // The closing text commits after everything before it was routed, and
        // the skill's doc holds the agents it spawned, as chips.
        while !parts_of(chat)
            .iter()
            .any(|p| matches!(p, MessagePart::Text { text, .. } if text == "fanned out"))
            || parts_of(&skill_doc)
                .iter()
                .filter(|p| matches!(p, MessagePart::Tool { call, .. } if call.is_subagent_spawn()))
                .count()
                < 2
        {
            assert!(tokio::time::Instant::now() < deadline, "the script routed");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let listed: Vec<String> = parts_of(chat)
            .into_iter()
            .filter_map(|p| match p {
                MessagePart::Tool {
                    call,
                    subagent_ref: Some(doc),
                    ..
                } if call.is_subagent_spawn() => Some(doc),
                _ => None,
            })
            .collect();
        assert_eq!(listed, [skill_doc]);
        assert_eq!(
            core.sessions
                .session_status(chat)
                .map(|s| s.running_subagents),
            Some(1),
            "the badge counts what the lanes card lists"
        );
        feed.send(done(DoneStatus::Completed)).unwrap();
        core.sessions.shutdown().await;
    }

    fn done(status: DoneStatus) -> AgentEvent {
        AgentEvent::Done {
            status,
            result: None,
            error: None,
            session_id: None,
        }
    }

    fn started() -> AgentEvent {
        AgentEvent::SessionStarted {
            harness: HarnessId::Mock,
            model: "m".into(),
            tools: vec![],
            cwd: "/tmp".into(),
            session_id: "hs".into(),
            assistant_message_id: "a".into(),
        }
    }

    fn text(s: &str) -> AgentEvent {
        AgentEvent::TextDelta { text: s.into() }
    }
}
