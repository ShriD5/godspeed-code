//! Always-on agents against a real engine: each fire becomes a normal chat in
//! the agent's space, the run is followed to completion, and the inbox row
//! carries the reply excerpt. Covers run-now, interval and cron fires on a
//! controlled clock (misfire grace, backlog collapse, idempotent ticks),
//! skip-if-running with an approval that is never auto-denied, auto-pause,
//! and the webhook trigger with `{{body.*}}` templating over the IPC port.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};

use zeron_doc::{MessagePart, SessionCommandPayload};
use zeron_engine::agents::{Agents, Clock};
use zeron_engine::{EngineCore, HarnessRegistry};
use zeron_harness::{Harness, HarnessError, RunControls};
use zeron_proto::agents::{AgentRun, AgentRunFilter, AgentRunStatus, AgentSummary};
use zeron_proto::{
    AccessMode, AgentEvent, ApprovalKind, ApprovalRequest, DoneStatus, HarnessId, Model,
    ReasoningLevel, RunRequest, SessionStatus, SteeringMode, UserInputAnswer, UserInputQuestion,
};
use zeron_rpc::methods;

const SPACE: &str = "space-agents";

type PromptLog = Arc<Mutex<Vec<String>>>;
type RequestLog = Arc<Mutex<Vec<RunRequest>>>;

/// Answers by keyword in the instructions: `FAIL` errors out, `PARTIAL`
/// errors after some text, `ASK` waits on a question first, `APPROVE` on a
/// permission approval, anything else replies with a report.
struct ScriptedHarness {
    prompts: PromptLog,
    requests: RequestLog,
}

#[async_trait]
impl Harness for ScriptedHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Scripted"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Medium]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        request: RunRequest,
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt.clone());
        self.requests.lock().unwrap().push(request.clone());
        let started = AgentEvent::SessionStarted {
            harness: HarnessId::Mock,
            model: "mock-1".into(),
            tools: vec![],
            cwd: request.cwd.clone(),
            session_id: "sess".into(),
            assistant_message_id: "a-1".into(),
        };
        let done = |status: DoneStatus, error: Option<&str>| AgentEvent::Done {
            status,
            result: None,
            error: error.map(str::to_owned),
            session_id: Some("sess".into()),
        };
        let instructions = request
            .prompt
            .split("## Instructions\n")
            .nth(1)
            .unwrap_or_default()
            .to_string();
        if instructions.contains("FAIL") {
            let events = vec![
                Ok(started),
                Ok(AgentEvent::Error {
                    message: "boom: the build is broken".into(),
                }),
                Ok(done(DoneStatus::Errored, Some("boom: the build is broken"))),
            ];
            return Ok(futures::stream::iter(events).boxed());
        }
        if instructions.contains("LIMIT") {
            // Refused for the plan's usage window, reset just past two hours
            // out (after the agent's two-hour interval slot).
            let events = vec![
                Ok(started),
                Ok(AgentEvent::UsageLimit {
                    reset_at: chrono::DateTime::from_timestamp(
                        (Utc::now() + chrono::TimeDelta::minutes(121)).timestamp(),
                        0,
                    ),
                    window: None,
                }),
                Ok(AgentEvent::Error {
                    message: "You've hit your usage limit".into(),
                }),
                Ok(done(DoneStatus::Errored, Some("You've hit your usage limit"))),
            ];
            return Ok(futures::stream::iter(events).boxed());
        }
        if instructions.contains("PARTIAL") {
            // Some text, then an error, on a turn the harness still closes
            // as completed: the transcript is the only failure signal.
            let events = vec![
                Ok(started),
                Ok(AgentEvent::TextDelta {
                    text: "Checked half the suites.".into(),
                }),
                Ok(AgentEvent::Error {
                    message: "stream cut: rate limited".into(),
                }),
                Ok(done(DoneStatus::Completed, None)),
            ];
            return Ok(futures::stream::iter(events).boxed());
        }
        if instructions.contains("APPROVE") {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let request_input = controls.request_input;
            tokio::spawn(async move {
                let _ = tx.send(started);
                let mut approval = ApprovalRequest::new(ApprovalKind::Command, "Clean the build");
                approval.command = Some("rm -rf build/".into());
                approval.cwd = Some("/project".into());
                let decision = zeron_harness::approval::ask(request_input.as_ref(), approval).await;
                let _ = tx.send(AgentEvent::TextDelta {
                    text: format!("Decision: {}.", decision.wire_name()),
                });
                let _ = tx.send(done(DoneStatus::Completed, None));
            });
            let stream = futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|event| (Ok(event), rx))
            });
            return Ok(stream.boxed());
        }
        if instructions.contains("ASK") {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let request_input = controls.request_input;
            tokio::spawn(async move {
                let _ = tx.send(started);
                let answers = request_input(vec![UserInputQuestion {
                    id: "q-approve".into(),
                    header: "Approval".into(),
                    question: "Run `rm -rf build/`?".into(),
                    options: vec!["Allow".into(), "Deny".into()],
                    prefill: None,
                    multiline: false,
                    multi_select: false,
                    approval: None,
                }])
                .await
                .unwrap_or_default();
                let picked = answers
                    .first()
                    .and_then(|a| a.labels.first().cloned())
                    .unwrap_or_else(|| "nothing".into());
                let _ = tx.send(AgentEvent::TextDelta {
                    text: format!("You picked {picked}; cleaned up."),
                });
                let _ = tx.send(done(DoneStatus::Completed, None));
            });
            let stream = futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|event| (Ok(event), rx))
            });
            return Ok(stream.boxed());
        }
        let events = vec![
            Ok(started),
            Ok(AgentEvent::TextDelta {
                text: "Report: all green.\nNothing else to do.".into(),
            }),
            Ok(done(DoneStatus::Completed, None)),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

struct ManualClock(Mutex<DateTime<Utc>>);

impl ManualClock {
    fn set(&self, at: DateTime<Utc>) {
        *self.0.lock().unwrap() = at;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct World {
    _tmp: tempfile::TempDir,
    core: EngineCore,
    client: zeron_rpc::RpcClient,
    prompts: PromptLog,
    requests: RequestLog,
    workspace_dir: std::path::PathBuf,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let prompts = PromptLog::default();
    let requests = RequestLog::default();
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(ScriptedHarness {
        prompts: prompts.clone(),
        requests: requests.clone(),
    }));
    let core = EngineCore::assemble(
        &tmp.path().join("data"),
        Arc::new(registry),
        HarnessId::Mock,
        None,
    )
    .expect("engine core assembles");
    let workspace_dir = tmp.path().join("project");
    std::fs::create_dir_all(&workspace_dir).unwrap();
    core.workspace
        .create_space(
            SPACE,
            &core.device_id,
            &workspace_dir.to_string_lossy(),
            None,
            false,
        )
        .unwrap();
    let client = zeron_rpc::memory_client(core.rpc_service());
    World {
        _tmp: tmp,
        core,
        client,
        prompts,
        requests,
        workspace_dir,
    }
}

fn draft(name: &str, instructions: &str, triggers: Value) -> Value {
    json!({
        "name": name,
        "harness": "mock",
        "spaceId": SPACE,
        "instructions": instructions,
        "triggers": triggers,
    })
}

async fn create(client: &zeron_rpc::RpcClient, draft: Value) -> AgentSummary {
    let value = client
        .call(methods::CREATE_AGENT, json!({ "draft": draft }))
        .await
        .expect("CreateAgent");
    serde_json::from_value(value).unwrap()
}

async fn runs(client: &zeron_rpc::RpcClient, filter: Value) -> Vec<AgentRun> {
    let value = client
        .call(methods::LIST_AGENT_RUNS, filter)
        .await
        .expect("ListAgentRuns");
    serde_json::from_value(value).unwrap()
}

fn runs_of(agents: &Agents, agent_id: &str) -> Vec<AgentRun> {
    agents
        .list_runs(&AgentRunFilter {
            agent_id: Some(agent_id.into()),
            include_archived: true,
            ..Default::default()
        })
        .unwrap()
}

async fn wait_for<F>(mut done: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_run(world: &World, run_id: &str, status: AgentRunStatus) -> AgentRun {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let found = world
            .core
            .agents
            .list_runs(&AgentRunFilter {
                include_archived: true,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id);
        if let Some(run) = found.filter(|r| r.status == status) {
            return run;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "run {run_id} never reached {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn run_now_and_interval_fires_become_chats_with_inbox_summaries() {
    let w = world();
    let agent = create(
        &w.client,
        draft(
            "Nightly",
            "Check the build and report.",
            json!([{ "kind": "interval", "everySecs": 3600 }]),
        ),
    )
    .await;
    assert!(agent.draft.enabled);
    assert_eq!(agent.workspace_path, w.workspace_dir.to_string_lossy());
    assert!(
        agent
            .memory_path
            .ends_with(&format!("agents/{}/MEMORY.md", agent.id))
    );
    assert!(
        agent.next_fire_at.is_some(),
        "interval agents have a next fire"
    );
    std::fs::write(&agent.memory_path, "- last run: build was flaky on macOS\n").unwrap();

    let run: AgentRun = serde_json::from_value(
        w.client
            .call(methods::RUN_AGENT_NOW, json!({ "id": agent.id }))
            .await
            .expect("RunAgentNow"),
    )
    .unwrap();
    let chat_id = run.chat_id.clone().expect("the run created a chat");
    let done = wait_for_run(&w, &run.id, AgentRunStatus::Succeeded).await;
    assert_eq!(
        done.summary.as_deref(),
        Some("Report: all green. Nothing else to do.")
    );
    assert!(done.started_at.is_some() && done.finished_at.is_some());
    assert!(!done.read);

    // A normal chat in the agent's space, titled for the agent and trigger.
    let chat = w.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(chat.title.as_deref(), Some("Nightly · Run now"));
    assert_eq!(chat.space_id.as_deref(), Some(SPACE));
    assert_eq!(chat.config.as_ref().unwrap().harness, HarnessId::Mock);

    // Memory is injected and the agent is told where to update it.
    let prompt = w.prompts.lock().unwrap().last().cloned().unwrap();
    assert!(
        prompt.contains("- last run: build was flaky on macOS"),
        "{prompt}"
    );
    assert!(prompt.contains(&agent.memory_path));
    assert!(prompt.ends_with("## Instructions\nCheck the build and report."));

    // The inbox links the chat back to the run; mark read + archive.
    let by_chat = runs(&w.client, json!({ "chatId": chat_id })).await;
    assert_eq!(by_chat.len(), 1);
    assert_eq!(by_chat[0].id, run.id);
    let changed = w
        .client
        .call(
            methods::MARK_AGENT_RUNS,
            json!({ "ids": [run.id], "read": true, "archived": true }),
        )
        .await
        .unwrap();
    assert_eq!(changed["changed"], 2);
    assert!(runs(&w.client, json!({})).await.is_empty());

    // An interval fire, driven through the scheduler's tick.
    let next = agent.next_fire_at.unwrap();
    w.core
        .agents
        .tick_at(next + chrono::TimeDelta::seconds(5))
        .await;
    let interval_runs: Vec<_> = runs_of(&w.core.agents, &agent.id)
        .into_iter()
        .filter(|r| r.trigger == zeron_proto::agents::AgentTriggerKind::Interval)
        .collect();
    assert_eq!(interval_runs.len(), 1);
    assert_eq!(interval_runs[0].scheduled_at, next);
    let fired = wait_for_run(&w, &interval_runs[0].id, AgentRunStatus::Succeeded).await;
    let chat = w
        .core
        .workspace
        .chat(fired.chat_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(chat.title.as_deref(), Some("Nightly · Interval"));
    // The same tick again is a no-op: the fire was recorded.
    w.core
        .agents
        .tick_at(next + chrono::TimeDelta::seconds(6))
        .await;
    assert_eq!(runs_of(&w.core.agents, &agent.id).len(), 2);

    let deleted = w
        .client
        .call(methods::DELETE_AGENT, json!({ "id": agent.id }))
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    assert!(!std::path::Path::new(&agent.memory_path).exists());
    assert!(
        w.core.workspace.chat(&chat_id).unwrap().is_some(),
        "chats stay"
    );
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cron_ticks_on_a_controlled_clock_honor_grace_backlog_and_restarts() {
    let w = world();
    let clock = Arc::new(ManualClock(Mutex::new(utc(2026, 6, 1, 8, 0))));
    let open = || {
        Agents::open_with_clock(
            &w._tmp.path().join("scheduled"),
            w.core.workspace.clone(),
            w.core.doc_host.clone(),
            w.core.sessions.clone(),
            w.core.registry.clone(),
            clock.clone(),
        )
        .unwrap()
    };
    let agents = open();
    let agent = agents
        .create(
            serde_json::from_value(draft(
                "Morning",
                "Summarize overnight changes.",
                json!([{ "kind": "cron", "expr": "0 9 * * *", "timezone": "Europe/Berlin" }]),
            ))
            .unwrap(),
        )
        .unwrap();
    // 09:00 Berlin (CEST) = 07:00 UTC; at 08:00 UTC today's slot has passed.
    assert_eq!(
        agents.tick_at(utc(2026, 6, 1, 8, 0)).await,
        Some(utc(2026, 6, 2, 7, 0))
    );
    assert!(runs_of(&agents, &agent.id).is_empty());

    // 10 minutes late: inside the 15 minute grace → runs for 07:00.
    clock.set(utc(2026, 6, 2, 7, 10));
    agents.tick_at(utc(2026, 6, 2, 7, 10)).await;
    let first = runs_of(&agents, &agent.id);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].scheduled_at, utc(2026, 6, 2, 7, 0));
    wait_for(
        || runs_of(&agents, &agent.id)[0].status == AgentRunStatus::Succeeded,
        "cron run to finish",
    )
    .await;

    // A restart recomputes from persisted state: same answer, no re-fire.
    drop(agents);
    let agents = open();
    assert_eq!(
        agents.tick_at(utc(2026, 6, 2, 7, 11)).await,
        Some(utc(2026, 6, 3, 7, 0))
    );
    assert_eq!(runs_of(&agents, &agent.id).len(), 1);

    // Missed by 5h → recorded as skipped, not run.
    clock.set(utc(2026, 6, 3, 12, 0));
    agents.tick_at(utc(2026, 6, 3, 12, 0)).await;
    let skipped = runs_of(&agents, &agent.id)[0].clone();
    assert_eq!(skipped.status, AgentRunStatus::Skipped);
    assert_eq!(skipped.scheduled_at, utc(2026, 6, 3, 7, 0));
    assert!(skipped.chat_id.is_none());
    assert!(
        skipped
            .summary
            .as_deref()
            .unwrap()
            .contains("missed by 5h 0m"),
        "{:?}",
        skipped.summary
    );

    // Down for two more days, back 5 minutes after a slot: one run that
    // stands in for the missed day.
    clock.set(utc(2026, 6, 5, 7, 5));
    agents.tick_at(utc(2026, 6, 5, 7, 5)).await;
    let latest = runs_of(&agents, &agent.id)[0].clone();
    assert_eq!(latest.scheduled_at, utc(2026, 6, 5, 7, 0));
    assert_eq!(latest.collapsed, 1, "06-04 folds into 06-05");
    assert_ne!(latest.status, AgentRunStatus::Skipped);
    assert_eq!(runs_of(&agents, &agent.id).len(), 3);
    wait_for(
        || runs_of(&agents, &agent.id)[0].status == AgentRunStatus::Succeeded,
        "backlog run to finish",
    )
    .await;
    agents.shutdown().await;
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_agents_skip_fires_and_approvals_wait_until_answered() {
    let w = world();
    let agent = create(
        &w.client,
        draft("Janitor", "ASK before cleaning.", json!([])),
    )
    .await;
    let run = w.core.agents.run_now(&agent.id).await.unwrap();
    let parked = wait_for_run(&w, &run.id, AgentRunStatus::NeedsApproval).await;
    let chat_id = parked.chat_id.clone().unwrap();

    // Further fires while it waits are skipped and fold into one row.
    let skip = w.core.agents.run_now(&agent.id).await.unwrap();
    assert_eq!(skip.status, AgentRunStatus::Skipped);
    assert!(skip.summary.as_deref().unwrap().contains("still active"));
    let again = w.core.agents.run_now(&agent.id).await.unwrap();
    assert_eq!(again.id, skip.id);
    assert_eq!(again.collapsed, 1);
    let snapshot = w.core.agents.snapshot().unwrap();
    assert_eq!(snapshot.needs_approval_runs, 1);
    assert_eq!(
        snapshot.agents[0].active_run_id.as_deref(),
        Some(run.id.as_str())
    );

    // Nobody answers on the user's behalf.
    tokio::time::sleep(Duration::from_millis(500)).await;
    wait_for_run(&w, &run.id, AgentRunStatus::NeedsApproval).await;

    let request_id = w
        .core
        .doc_host
        .open(&chat_id)
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .iter()
        .flat_map(|e| e.parts.iter())
        .find_map(|part| match part {
            MessagePart::Input { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("the question is in the transcript");
    w.core
        .doc_host
        .queue_command(
            &chat_id,
            SessionCommandPayload::RespondInput {
                request_id,
                answers: vec![UserInputAnswer {
                    question_id: "q-approve".into(),
                    labels: vec!["Allow".into()],
                }],
            },
        )
        .unwrap();
    let done = wait_for_run(&w, &run.id, AgentRunStatus::Succeeded).await;
    assert_eq!(
        done.summary.as_deref(),
        Some("You picked Allow; cleaned up.")
    );
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn approvals_round_trip_through_the_ledger_and_resume_a_parked_agent() {
    let w = world();
    let mut supervised = draft("Janitor", "APPROVE before cleaning.", json!([]));
    supervised["accessMode"] = json!("supervised");
    let agent = create(&w.client, supervised).await;
    // Saved in step: older engines read the legacy pair.
    assert_eq!(agent.draft.access_mode, Some(AccessMode::Supervised));
    assert_eq!(agent.draft.sandbox, zeron_proto::SandboxLevel::ReadOnly);
    assert!(!agent.draft.auto_approve);

    let run = w.core.agents.run_now(&agent.id).await.unwrap();
    let parked = wait_for_run(&w, &run.id, AgentRunStatus::NeedsApproval).await;
    let chat_id = parked.chat_id.clone().unwrap();

    // The run carried the agent's mode and its memory directory as an extra
    // writable root; the chat config syncs the mode.
    let request = w.requests.lock().unwrap().last().cloned().unwrap();
    assert_eq!(request.access_mode(), AccessMode::Supervised);
    let memory_dir = std::path::Path::new(&agent.memory_path)
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(request.writable_roots(), [memory_dir]);
    let chat = w.core.workspace.chat(&chat_id).unwrap().unwrap();
    assert_eq!(
        chat.config.unwrap().access_mode,
        Some(AccessMode::Supervised)
    );

    // The sidebar row says "needs approval" on every device.
    let session = w
        .core
        .workspace
        .read_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.chat_id == chat_id)
        .unwrap();
    assert_eq!(session.status, SessionStatus::AwaitingInput);
    assert!(session.awaiting_approval);
    assert_eq!(
        zeron_proto::chat_indicator(
            &w.core.workspace.chat(&chat_id).unwrap().unwrap(),
            Some(&session)
        ),
        zeron_proto::ChatIndicator::AwaitingApproval
    );

    // Never auto-denied: it waits until someone answers.
    tokio::time::sleep(Duration::from_millis(500)).await;
    wait_for_run(&w, &run.id, AgentRunStatus::NeedsApproval).await;

    // The approval is in the transcript with its command and decisions.
    let (request_id, question) = w
        .core
        .doc_host
        .open(&chat_id)
        .unwrap()
        .doc()
        .read_entries()
        .unwrap()
        .iter()
        .flat_map(|e| e.parts.iter())
        .find_map(|part| match part {
            MessagePart::Input {
                request_id,
                questions,
                ..
            } => Some((request_id.clone(), questions[0].clone())),
            _ => None,
        })
        .expect("the approval is in the transcript");
    let approval = question.approval.as_ref().expect("an approval request");
    assert_eq!(approval.command.as_deref(), Some("rm -rf build/"));
    assert_eq!(approval.kind, ApprovalKind::Command);

    // Any device answers through the command ledger.
    w.core
        .doc_host
        .queue_command(
            &chat_id,
            SessionCommandPayload::RespondInput {
                request_id,
                answers: vec![UserInputAnswer {
                    question_id: question.id.clone(),
                    labels: vec!["Approve for this session".into()],
                }],
            },
        )
        .unwrap();
    let done = wait_for_run(&w, &run.id, AgentRunStatus::Succeeded).await;
    assert_eq!(
        done.summary.as_deref(),
        Some("Decision: approveForSession.")
    );
    let session = w
        .core
        .workspace
        .read_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.chat_id == chat_id)
        .unwrap();
    assert!(!session.awaiting_approval, "the flag clears with the answer");
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn three_failures_in_a_row_pause_the_agent() {
    let w = world();
    let agent = create(
        &w.client,
        draft(
            "Flaky",
            "FAIL on purpose.",
            json!([{ "kind": "interval", "everySecs": 60 }, { "kind": "webhook" }]),
        ),
    )
    .await;
    for attempt in 1..=3 {
        let run = w.core.agents.run_now(&agent.id).await.unwrap();
        let failed = wait_for_run(&w, &run.id, AgentRunStatus::Failed).await;
        assert_eq!(
            failed.summary.as_deref(),
            Some("boom: the build is broken"),
            "attempt {attempt}"
        );
    }
    let paused = &w.core.agents.list().unwrap()[0];
    assert_eq!(paused.consecutive_failures, 3);
    let reason = paused.paused_reason.as_deref().expect("auto-paused");
    assert!(reason.contains("3 consecutive failures") && reason.contains("boom"));
    assert!(paused.next_fire_at.is_none());

    // The scheduler leaves a paused agent alone.
    let before = runs_of(&w.core.agents, &agent.id).len();
    w.core
        .agents
        .tick_at(Utc::now() + chrono::TimeDelta::hours(3))
        .await;
    assert_eq!(runs_of(&w.core.agents, &agent.id).len(), before);

    // Re-enabling lifts the pause and restarts the schedule.
    let resumed: AgentSummary = serde_json::from_value(
        w.client
            .call(
                methods::SET_AGENT_ENABLED,
                json!({ "id": agent.id, "enabled": true }),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(resumed.paused_reason.is_none());
    assert_eq!(resumed.consecutive_failures, 0);
    assert!(resumed.next_fire_at.is_some());
    w.core.shutdown().await;
}

/// A run stopped on a usage limit is Limited, never Failed: limited runs
/// don't pause the agent, and its fires wait for the reset — a slot that fell
/// due meanwhile runs at the reset instead of being skipped as a misfire.
#[tokio::test(flavor = "multi_thread")]
async fn usage_limited_runs_never_auto_pause_and_fires_wait_for_the_reset() {
    let w = world();
    let agent = create(
        &w.client,
        draft(
            "Hungry",
            "LIMIT on purpose.",
            json!([{ "kind": "interval", "everySecs": 3600 }]),
        ),
    )
    .await;
    let mut last = None;
    for attempt in 1..=3 {
        let run = w.core.agents.run_now(&agent.id).await.unwrap();
        let limited = wait_for_run(&w, &run.id, AgentRunStatus::Limited).await;
        assert!(
            limited
                .summary
                .as_deref()
                .is_some_and(|s| s.starts_with("Usage limit reached")),
            "attempt {attempt}: {:?}",
            limited.summary
        );
        last = Some(limited);
    }
    let summary = &w.core.agents.list().unwrap()[0];
    assert_eq!(summary.consecutive_failures, 0);
    assert!(summary.paused_reason.is_none());
    let chat_id = last.unwrap().chat_id.unwrap();
    let reset = w
        .core
        .workspace
        .chat(&chat_id)
        .unwrap()
        .unwrap()
        .limit
        .and_then(|l| l.reset_at)
        .expect("the run's chat names the reset");
    assert!(summary.next_fire_at.is_some_and(|next| next >= reset));

    // Slots inside the limit wait: nothing runs, nothing is skipped.
    let before = runs_of(&w.core.agents, &agent.id).len();
    assert_eq!(
        w.core
            .agents
            .tick_at(reset - chrono::TimeDelta::minutes(1))
            .await,
        Some(reset)
    );
    assert_eq!(runs_of(&w.core.agents, &agent.id).len(), before);

    // Half an hour past the reset the 2h slot is past its misfire grace,
    // but it was deferred by the limit, so it runs.
    w.core
        .agents
        .tick_at(reset + chrono::TimeDelta::minutes(30))
        .await;
    let latest = runs_of(&w.core.agents, &agent.id)[0].clone();
    assert_eq!(runs_of(&w.core.agents, &agent.id).len(), before + 1);
    assert_eq!(
        latest.trigger,
        zeron_proto::agents::AgentTriggerKind::Interval
    );
    assert_ne!(latest.status, AgentRunStatus::Skipped, "{:?}", latest.summary);
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_after_partial_text_fails_the_run() {
    let w = world();
    let agent = create(
        &w.client,
        draft("Half", "PARTIAL report.", json!([{ "kind": "webhook" }])),
    )
    .await;
    let run = w.core.agents.run_now(&agent.id).await.unwrap();
    let failed = wait_for_run(&w, &run.id, AgentRunStatus::Failed).await;
    assert_eq!(failed.summary.as_deref(), Some("stream cut: rate limited"));
    assert_eq!(w.core.agents.list().unwrap()[0].consecutive_failures, 1);
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_copied_from_another_install_pauses_its_agents() {
    let w = world();
    let dir = w._tmp.path().join("copied");
    let open = || {
        Agents::open(
            &dir,
            w.core.workspace.clone(),
            w.core.doc_host.clone(),
            w.core.sessions.clone(),
            w.core.registry.clone(),
        )
        .unwrap()
    };
    let agents = open();
    let agent = agents
        .create(
            serde_json::from_value(draft(
                "Hourly",
                "Check the build.",
                json!([{ "kind": "interval", "everySecs": 3600 }]),
            ))
            .unwrap(),
        )
        .unwrap();
    drop(agents);
    // The same install reopening its own database changes nothing.
    let agents = open();
    assert!(agents.list().unwrap()[0].paused_reason.is_none());
    drop(agents);

    // Another install wrote this database: its agents must not fire here.
    let conn = rusqlite::Connection::open(dir.join("agents.sqlite3")).unwrap();
    conn.execute(
        "UPDATE meta SET value = 'another-install' WHERE key = 'install_id'",
        [],
    )
    .unwrap();
    drop(conn);
    let agents = open();
    let paused = &agents.list().unwrap()[0];
    assert_eq!(
        paused.paused_reason.as_deref(),
        Some(zeron_engine::agents::COPIED_INSTALL_REASON)
    );
    assert!(paused.next_fire_at.is_none());
    agents
        .tick_at(Utc::now() + chrono::TimeDelta::hours(3))
        .await;
    assert!(runs_of(&agents, &agent.id).is_empty());

    // Resuming adopts the agent here, and it stays adopted across restarts.
    let resumed = agents.set_enabled(&agent.id, true).unwrap();
    assert!(resumed.paused_reason.is_none());
    drop(agents);
    assert!(open().list().unwrap()[0].paused_reason.is_none());
    w.core.shutdown().await;
}

/// `prompt` with its untrusted-data fence tags removed.
fn unfenced(prompt: &str) -> String {
    let Some(start) = prompt.find("<untrusted-") else {
        return prompt.to_string();
    };
    let nonce: String = prompt[start + "<untrusted-".len()..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    prompt
        .replace(&format!("<untrusted-{nonce}>"), "")
        .replace(&format!("</untrusted-{nonce}>"), "")
}

#[tokio::test(flavor = "multi_thread")]
async fn signed_webhooks_need_a_valid_signature() {
    let w = world();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ipc_dir = tempfile::tempdir().unwrap();
    let server = zeron_engine::serve_ipc_on(listener, 0, ipc_dir.path(), w.core.rpc_service())
        .await
        .unwrap();
    server.install(&w.core.sessions);
    let port = server.hooks_port.unwrap();

    let mut signed = draft("Signed", "Look at {{body.n}}", json!([{ "kind": "webhook" }]));
    signed["webhookSecret"] = json!("It's a Secret to Everybody");
    signed["accessMode"] = json!("auto-accept-edits");
    let agent = create(&w.client, signed).await;
    // The secret never comes back; the summary only says one is set.
    assert!(agent.webhook_signed);
    assert_eq!(agent.draft.webhook_secret, None);
    // An explicitly picked mode is kept.
    assert_eq!(
        agent.draft.access_mode,
        Some(zeron_proto::AccessMode::AutoAcceptEdits)
    );

    // GitHub's documented example signature for this secret and body.
    let body = "Hello, World!";
    let good = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
    let (status, _) = post(port, &agent.webhook_path, &[], body).await;
    assert_eq!(status, 401, "unsigned delivery is refused");
    let (status, _) = post(
        port,
        &agent.webhook_path,
        &[("X-Hub-Signature-256", "sha256=00")],
        body,
    )
    .await;
    assert_eq!(status, 401, "wrongly signed delivery is refused");
    assert!(runs_of(&w.core.agents, &agent.id).is_empty());
    let (status, reply) = post(
        port,
        &agent.webhook_path,
        &[("X-Hub-Signature-256", good), ("X-GitHub-Delivery", "s-1")],
        body,
    )
    .await;
    assert_eq!(status, 202, "{reply}");

    // Editing without naming a secret keeps it; an empty one removes it.
    let mut edit = draft("Signed", "Look again", json!([{ "kind": "webhook" }]));
    edit["accessMode"] = json!("auto-accept-edits");
    let kept: AgentSummary = serde_json::from_value(
        w.client
            .call(methods::UPDATE_AGENT, json!({ "id": agent.id, "draft": edit.clone() }))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(kept.webhook_signed);
    edit["webhookSecret"] = json!("");
    let cleared: AgentSummary = serde_json::from_value(
        w.client
            .call(methods::UPDATE_AGENT, json!({ "id": agent.id, "draft": edit }))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!cleared.webhook_signed);
    server.abort();
    w.core.shutdown().await;
}

async fn post(port: u16, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let status = response[9..12].parse().unwrap();
    let json = serde_json::from_str(response.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    (status, json)
}

#[tokio::test(flavor = "multi_thread")]
async fn webhook_fires_with_templated_payload_and_dedupes_deliveries() {
    let w = world();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ipc_port = listener.local_addr().unwrap().port();
    let ipc_dir = tempfile::tempdir().unwrap();
    let server = zeron_engine::serve_ipc_on(listener, 0, ipc_dir.path(), w.core.rpc_service())
        .await
        .unwrap();
    server.install(&w.core.sessions);
    // Webhooks have their own listener; it is what the URL names.
    let port = server.hooks_port.expect("webhook listener bound");
    assert_ne!(port, ipc_port);

    let agent = create(
        &w.client,
        draft(
            "Triage",
            "New {{headers.x-github-event}} on {{body.repository.full_name}}: #{{body.issue.number}} {{body.issue.title}}",
            json!([{ "kind": "webhook" }]),
        ),
    )
    .await;
    let url = agent.webhook_url.clone().expect("served IPC port → URL");
    assert_eq!(
        url,
        format!("http://127.0.0.1:{port}{}", agent.webhook_path)
    );

    let body =
        r#"{"repository":{"full_name":"acme/app"},"issue":{"number":42,"title":"Crash on save"}}"#;
    let headers = [("X-GitHub-Event", "issues"), ("X-GitHub-Delivery", "d-1")];
    let (status, reply) = post(port, &agent.webhook_path, &headers, body).await;
    assert_eq!(status, 202, "{reply}");
    let run_id = reply["runId"].as_str().unwrap().to_string();
    assert!(reply["chatId"].is_string());
    let done = wait_for_run(&w, &run_id, AgentRunStatus::Succeeded).await;
    assert_eq!(done.trigger, zeron_proto::agents::AgentTriggerKind::Webhook);
    let prompt = w.prompts.lock().unwrap().last().cloned().unwrap();
    // Every value from the request is fenced as untrusted data.
    assert!(
        prompt.contains("on <untrusted-") && prompt.contains("## Webhook data"),
        "{prompt}"
    );
    assert!(
        unfenced(&prompt).ends_with("## Instructions\nNew issues on acme/app: #42 Crash on save"),
        "{prompt}"
    );
    // A new webhook zoomie asks before acting unless a mode was picked.
    assert_eq!(agent.draft.access_mode, Some(zeron_proto::AccessMode::Supervised));

    // The webhook listener serves no RPC: a WebSocket dial is refused even
    // with the right token.
    let token = zeron_rpc::IpcSecret::load(ipc_dir.path()).unwrap();
    assert!(
        zeron_rpc::connect_ws(
            &format!("ws://127.0.0.1:{port}"),
            &zeron_rpc::IpcCredential::Owner(token.clone()),
        )
        .await
        .is_err()
    );
    // But nothing else on the IPC port answers without the token.
    assert_eq!(post(ipc_port, "/other", &[], "{}").await.0, 401);

    // A redelivery of the same delivery id is the same run.
    let (status, reply) = post(port, &agent.webhook_path, &headers, body).await;
    assert_eq!(status, 202);
    assert_eq!(reply["runId"], run_id.as_str());
    assert_eq!(runs_of(&w.core.agents, &agent.id).len(), 1);

    // URLs from before the split still reach the agent on the IPC port.
    let legacy_headers = [("X-GitHub-Event", "issues"), ("X-GitHub-Delivery", "d-legacy")];
    let (status, reply) = post(ipc_port, &agent.webhook_path, &legacy_headers, body).await;
    assert_eq!(status, 202, "{reply}");
    let legacy_run = reply["runId"].as_str().unwrap().to_string();
    wait_for_run(&w, &legacy_run, AgentRunStatus::Succeeded).await;

    // Wrong token and wrong method are refused; rotation kills the old URL.
    let wrong = format!("/hooks/agents/{}/nope", agent.id);
    assert_eq!(post(port, &wrong, &[], "{}").await.0, 404);
    let rotated: AgentSummary = serde_json::from_value(
        w.client
            .call(methods::ROTATE_AGENT_WEBHOOK, json!({ "id": agent.id }))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_ne!(rotated.webhook_path, agent.webhook_path);
    assert_eq!(post(port, &agent.webhook_path, &[], "{}").await.0, 404);

    // Disabled agents refuse deliveries instead of queueing them.
    w.core.agents.set_enabled(&agent.id, false).unwrap();
    let (status, reply) = post(port, &rotated.webhook_path, &[], "{}").await;
    assert_eq!(status, 409, "{reply}");

    // WatchAgents streams the snapshot.
    let mut watch = w
        .client
        .subscribe(methods::WATCH_AGENTS, json!({}))
        .await
        .unwrap();
    let first = watch.recv().await.unwrap();
    assert_eq!(first["agents"][0]["id"], agent.id.as_str());
    assert_eq!(first["unreadRuns"], 2);
    w.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn file_changes_fire_one_debounced_run() {
    let w = world();
    let src = w.workspace_dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    let agent = create(
        &w.client,
        draft(
            "Reviewer",
            "Review what changed.",
            // Wide enough that one burst cannot straddle two OS event batches
            // on a loaded runner (FSEvents delivers with latency).
            json!([{ "kind": "fileWatch", "paths": ["src"], "debounceMs": 1000 }]),
        ),
    )
    .await;
    // Write only once the watch is live: the hub installs it in a batch, and
    // a change made before the OS watch exists is never reported.
    wait_for(
        || w.core.agents.file_watches_live(&agent.id),
        "file watch live",
    )
    .await;
    std::fs::write(src.join("a.rs"), "fn a() {}").unwrap();
    std::fs::write(src.join("b.rs"), "fn b() {}").unwrap();
    // Outside the watched path: never a reason to run.
    std::fs::write(w.workspace_dir.join("README.md"), "hi").unwrap();

    wait_for(
        || {
            runs_of(&w.core.agents, &agent.id)
                .iter()
                .any(|r| r.status == AgentRunStatus::Succeeded)
        },
        "file-change run",
    )
    .await;
    let all = runs_of(&w.core.agents, &agent.id);
    assert_eq!(all.len(), 1, "one burst, one run: {all:?}");
    assert_eq!(
        all[0].trigger,
        zeron_proto::agents::AgentTriggerKind::FileWatch
    );
    let prompt = w.prompts.lock().unwrap().last().cloned().unwrap();
    assert!(prompt.contains("Changed paths:\n"), "{prompt}");
    assert!(
        prompt.contains("- src/a.rs") && prompt.contains("- src/b.rs"),
        "{prompt}"
    );
    assert!(!prompt.contains("README.md"));
    w.core.shutdown().await;
}
