use std::future::Future;

use event_listener::Event;
use futures::executor::block_on;
use warp_multi_agent_api::client_action::Action;
use warp_multi_agent_api::message::Message as MessageKind;
use warp_multi_agent_api::message::tool_call::Tool;
use warp_multi_agent_api::message::tool_call_result::Result as ToolResult;
use warp_multi_agent_api::response_event::{StreamInit, stream_finished};
use warp_multi_agent_api::{
    apply_file_diffs_result, call_mcp_tool_result, read_files_result, run_shell_command_result,
};

use super::link::{FreshReason, SessionChange};
use super::options::{OptionCategory, OptionValue};
use super::*;
use crate::server::server_api::ai::MockAIClient;

const FAKE_AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/ai/agent_sdk/driver/harness/acp/testdata/local_fake_agent.mjs"
);

const PROMPT: &str = "tidy the notes";

/// Bounds every wait on the agent, so a session that goes wrong fails its test instead of hanging.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Runs `future` to completion, failing the test if it takes longer than [`TIMEOUT`].
fn within<T>(future: impl Future<Output = T>) -> T {
    block_on(async {
        let future = future.fuse();
        let timeout = Timer::after(TIMEOUT).fuse();
        pin_mut!(future, timeout);
        select! {
            output = future => output,
            _ = timeout => panic!("the local agent session did not get there within {TIMEOUT:?}"),
        }
    })
}

/// The fake agent run with `flags`, launched the way OpenCode is.
fn fake_agent(flags: &[&str]) -> LocalAgentLaunch {
    assert!(
        resolve_executable("node").is_some(),
        "the local agent tests run their fake agent with Node.js; install it and put `node` on PATH"
    );
    LocalAgentLaunch {
        kind: AgentKind::OPENCODE,
        program: "node".to_owned(),
        args: std::iter::once(FAKE_AGENT)
            .chain(flags.iter().copied())
            .map(str::to_owned)
            .collect(),
        cwd: std::env::temp_dir(),
        path_env: None,
        cancels_on_reject: true,
    }
}

/// Where a fake agent logs its wire, through `--log`.
struct WireLog(PathBuf);

impl WireLog {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("local-agent-wire-{}.jsonl", Uuid::new_v4())))
    }

    fn flag(&self) -> String {
        self.0.display().to_string()
    }

    /// Every message the agent received (`"in"`) or sent (`"out"`), in order.
    fn messages(&self) -> Vec<(String, serde_json::Value)> {
        std::fs::read_to_string(&self.0)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let mut entry: serde_json::Value = serde_json::from_str(line).unwrap();
                let dir = entry["dir"].as_str().unwrap().to_owned();
                (dir, entry["msg"].take())
            })
            .collect()
    }

    /// Where the agent received a `session/cancel`.
    fn cancel_received(&self) -> Option<usize> {
        self.messages()
            .iter()
            .position(|(dir, msg)| dir == "in" && msg["method"] == "session/cancel")
    }

    /// Where the agent answered its `session/prompt`, and the stop reason it gave.
    fn prompt_answered(&self) -> Option<(usize, String)> {
        let messages = self.messages();
        let prompt_id = messages
            .iter()
            .find(|(dir, msg)| dir == "in" && msg["method"] == "session/prompt")
            .map(|(_, msg)| msg["id"].clone())?;
        messages.iter().enumerate().find_map(|(index, (dir, msg))| {
            (dir == "out" && msg["id"] == prompt_id && msg.get("method").is_none()).then(|| {
                let stop_reason = msg["result"]["stopReason"].as_str().unwrap_or_default();
                (index, stop_reason.to_owned())
            })
        })
    }
}

impl Drop for WireLog {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn is_running(pid: u32) -> bool {
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap());
    nix::sys::signal::kill(pid, None).is_ok()
}

#[cfg(unix)]
async fn exited(pid: u32) {
    while is_running(pid) {
        Timer::after(Duration::from_millis(20)).await;
    }
}

#[derive(Debug, Clone, PartialEq)]
enum HostEvent {
    BeginTurn(ResponseStreamId),
    Actions(Vec<ClientAction>),
    Finished(&'static str),
    Cancelled(TurnCancellation),
    MarkedCancelled,
    InterruptedTerminal,
    Stopped,
}

/// Records what the session asks of the conversation.
#[derive(Default)]
struct RecordingHost {
    events: Mutex<Vec<HostEvent>>,
    changed: Event,
    turns_begun: Mutex<usize>,
}

impl RecordingHost {
    fn events(&self) -> Vec<HostEvent> {
        self.events.lock().clone()
    }

    fn record(&self, event: HostEvent) {
        self.events.lock().push(event);
        self.changed.notify(usize::MAX);
    }

    async fn wait_for(&self, predicate: impl Fn(&[HostEvent]) -> bool) {
        loop {
            let changed = self.changed.listen();
            if predicate(&self.events.lock()) {
                return;
            }
            changed.await;
        }
    }

    fn transcript(&self) -> Vec<String> {
        transcript(&self.events())
    }
}

#[async_trait]
impl TurnHost for RecordingHost {
    async fn begin_turn(&self, _: Option<ParticipantId>) -> Result<ExternalHarnessTurn> {
        let request_id = {
            let mut begun = self.turns_begun.lock();
            *begun += 1;
            format!("req-{}", *begun)
        };
        let stream_id = ResponseStreamId::for_shared_session(&StreamInit {
            conversation_id: "conversation".to_owned(),
            request_id: request_id.clone(),
            run_id: String::new(),
        });
        self.record(HostEvent::BeginTurn(stream_id.clone()));
        Ok(ExternalHarnessTurn {
            stream_id,
            request_id,
        })
    }

    async fn on_prompt_submitted(&self) {}

    async fn apply_actions(&self, _: &ResponseStreamId, actions: Vec<ClientAction>) -> Result<()> {
        self.record(HostEvent::Actions(actions));
        Ok(())
    }

    async fn finish_turn(&self, _: ResponseStreamId, finished: StreamFinished) -> Result<()> {
        self.record(HostEvent::Finished(match finished.reason {
            Some(stream_finished::Reason::Done(_)) => "done",
            Some(stream_finished::Reason::InternalError(_)) => "internal_error",
            _ => "other",
        }));
        Ok(())
    }

    async fn cancel_turn(&self, _: ResponseStreamId, by: TurnCancellation) {
        self.record(HostEvent::Cancelled(by));
    }

    async fn mark_conversation_cancelled(&self) {
        self.record(HostEvent::MarkedCancelled);
    }

    async fn capture_snapshot(&self) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    async fn interrupt_terminal(&self) {
        self.record(HostEvent::InterruptedTerminal);
    }

    async fn show_queued_prompt(&self, _: &ExternalHarnessPrompt) -> Option<QueuedQueryId> {
        None
    }

    async fn hide_queued_prompt(&self, _: QueuedQueryId) {}

    async fn turn_driver_stopped(&self) {
        self.record(HostEvent::Stopped);
    }

    fn unsolicited_update_quiet_timeout(&self) -> Option<Duration> {
        Some(Duration::from_millis(150))
    }
}

/// Answers every permission request with `answer`'s choice and records what it was asked.
struct RecordingPrompter {
    answer: fn(&PermissionPrompt) -> Option<String>,
    asked: Mutex<Vec<(AIConversationId, PermissionPrompt)>>,
}

impl RecordingPrompter {
    fn answering(answer: fn(&PermissionPrompt) -> Option<String>) -> Arc<Self> {
        Arc::new(Self {
            answer,
            asked: Mutex::default(),
        })
    }
}

impl PermissionPrompter for RecordingPrompter {
    fn ask(
        &self,
        conversation_id: AIConversationId,
        prompt: PermissionPrompt,
    ) -> BoxFuture<'static, Option<String>> {
        let answer = (self.answer)(&prompt);
        self.asked.lock().push((conversation_id, prompt));
        future::ready(answer).boxed()
    }
}

/// A session on the fake agent whose opening turn the test began on a [`RecordingHost`].
struct TestSession {
    session: LocalAgentSession,
    host: Arc<RecordingHost>,
    conversation_id: AIConversationId,
    follow_ups: async_channel::Sender<ExternalHarnessPrompt>,
    cancels: async_channel::Sender<ExternalHarnessCancel>,
    choices: async_channel::Sender<OptionChoice>,
    /// Runs the session's tasks, which stop when it is dropped.
    executor: Arc<Background>,
}

impl TestSession {
    fn start(
        launch: LocalAgentLaunch,
        link: Option<SessionLink>,
        permissions: Arc<dyn PermissionPrompter>,
    ) -> Self {
        Self::start_choosing(launch, link, permissions, Vec::new())
    }

    /// Starts a session with `chosen` sent before it opens.
    fn start_choosing(
        launch: LocalAgentLaunch,
        link: Option<SessionLink>,
        permissions: Arc<dyn PermissionPrompter>,
        chosen: Vec<OptionChoice>,
    ) -> Self {
        let executor = Arc::new(Background::new(1, |_| "local-agent-test".to_owned()));
        let host = Arc::new(RecordingHost::default());
        let turn = block_on(host.begin_turn(None)).unwrap();
        let mcp = ResolvedMCPServers::default();
        let opening = LocalAgentOpening::new(None, &turn.request_id, PROMPT, &mcp);
        let conversation_id = AIConversationId::new();
        let (follow_ups, follow_up_rx) = async_channel::unbounded();
        let (cancels, cancel_rx) = async_channel::unbounded();
        let (choices, choice_rx) = async_channel::unbounded();
        for choice in chosen {
            choices.try_send(choice).unwrap();
        }
        let start = LocalAgentStart {
            launch,
            conversation_id,
            opening,
            link,
            prompt_text: PROMPT.to_owned(),
            turn,
            follow_ups: follow_up_rx,
            cancels: cancel_rx,
            mcp,
            choices: choice_rx,
            permissions,
        };
        let attachments = AttachmentResolver::new(
            Arc::new(MockAIClient::new()),
            Arc::new(http_client::Client::new()),
            None,
            std::env::temp_dir().join("local-agent-test"),
        );
        let turn_host = host.clone();
        let session = run_session(start, attachments, &executor, move |_, _| {
            turn_host as Arc<dyn TurnHost>
        });
        Self {
            session,
            host,
            conversation_id,
            follow_ups,
            cancels,
            choices,
            executor,
        }
    }

    fn next_event(&self) -> LocalAgentEvent {
        within(self.session.events.recv()).expect("the session reports nothing more")
    }

    fn expect_opened(&self) {
        let event = self.next_event();
        assert!(
            matches!(event, LocalAgentEvent::SessionOpened { .. }),
            "{event:?}"
        );
    }

    /// Waits for the opening turn to end after the agent's closing message.
    fn wait_for_turn_end(&self) -> Vec<String> {
        within(self.host.wait_for(|events| {
            matches!(events.last(), Some(HostEvent::Finished(_)))
                && transcript(events).iter().any(|line| line == "agent: Done.")
        }));
        self.host.transcript()
    }

    fn wait_for_line(&self, wanted: &str) {
        within(
            self.host
                .wait_for(|events| transcript(events).iter().any(|line| line == wanted)),
        );
    }
}

fn answering_nothing() -> Arc<RecordingPrompter> {
    RecordingPrompter::answering(|_| None)
}

/// What the conversation was told, one line per message or update, with tool call ids numbered
/// in order of appearance.
fn transcript(events: &[HostEvent]) -> Vec<String> {
    let mut tool_ids: Vec<String> = Vec::new();
    let mut number = |id: &str| match tool_ids.iter().position(|known| known == id) {
        Some(index) => index + 1,
        None => {
            tool_ids.push(id.to_owned());
            tool_ids.len()
        }
    };
    let mut lines = Vec::new();
    for event in events {
        let HostEvent::Actions(actions) = event else {
            continue;
        };
        for action in actions {
            let (prefix, messages) = match &action.action {
                Some(Action::AddMessagesToTask(add)) => ("", add.messages.iter().collect()),
                Some(Action::AppendToMessageContent(append)) => {
                    ("appended ", append.message.iter().collect())
                }
                Some(Action::UpdateTaskMessage(update)) => {
                    ("updated ", update.message.iter().collect())
                }
                _ => ("", Vec::new()),
            };
            for message in messages {
                let line = match &message.message {
                    Some(MessageKind::UserQuery(query)) => format!("user: {}", query.query),
                    Some(MessageKind::AgentOutput(output)) => format!("agent: {}", output.text),
                    Some(MessageKind::ToolCall(call)) => format!(
                        "call #{}: {}",
                        number(&call.tool_call_id),
                        describe_tool(call.tool.as_ref())
                    ),
                    Some(MessageKind::ToolCallResult(result)) => format!(
                        "result #{}: {}",
                        number(&result.tool_call_id),
                        describe_result(result.result.as_ref())
                    ),
                    other => format!("{other:?}"),
                };
                lines.push(format!("{prefix}{line}"));
            }
        }
    }
    lines
}

fn describe_tool(tool: Option<&Tool>) -> String {
    match tool {
        Some(Tool::RunShellCommand(shell)) => format!("shell `{}`", shell.command),
        Some(Tool::ReadFiles(read)) => format!(
            "read {}",
            read.files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Some(Tool::ApplyFileDiffs(edits)) => edits
            .diffs
            .iter()
            .map(|diff| {
                format!(
                    "edit {}: {:?} -> {:?}",
                    diff.file_path, diff.search, diff.replace
                )
            })
            .chain(
                edits
                    .new_files
                    .iter()
                    .map(|file| format!("create {}: {:?}", file.file_path, file.content)),
            )
            .collect::<Vec<_>>()
            .join("; "),
        Some(Tool::CallMcpTool(call)) => {
            let args = call
                .args
                .iter()
                .flat_map(|args| &args.fields)
                .map(|(name, value)| match &value.kind {
                    Some(prost_types::value::Kind::StringValue(text)) => format!("{name}={text:?}"),
                    other => format!("{name}={other:?}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("tool `{}` {{{args}}}", call.name)
        }
        other => format!("{other:?}"),
    }
}

fn describe_result(result: Option<&ToolResult>) -> String {
    match result {
        Some(ToolResult::RunShellCommand(shell)) => match &shell.result {
            Some(run_shell_command_result::Result::CommandFinished(finished)) => {
                format!("shell output {:?}", finished.output)
            }
            other => format!("{other:?}"),
        },
        Some(ToolResult::ReadFiles(read)) => match &read.result {
            Some(read_files_result::Result::TextFilesSuccess(success)) => format!(
                "read {} lines",
                success
                    .files
                    .iter()
                    .map(|file| file.content.lines().count())
                    .sum::<usize>()
            ),
            other => format!("{other:?}"),
        },
        Some(ToolResult::ApplyFileDiffs(edits)) => match &edits.result {
            Some(apply_file_diffs_result::Result::Success(_)) => "edit applied".to_owned(),
            Some(apply_file_diffs_result::Result::Error(error)) => {
                format!("edit failed: {}", error.message)
            }
            None => "edit without a result".to_owned(),
        },
        Some(ToolResult::CallMcpTool(call)) => match &call.result {
            Some(call_mcp_tool_result::Result::Success(success)) => {
                let texts = success
                    .results
                    .iter()
                    .filter_map(|result| match &result.result {
                        Some(call_mcp_tool_result::success::result::Result::Text(text)) => {
                            Some(text.text.as_str())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                format!("tool output {:?}", texts.join(""))
            }
            Some(call_mcp_tool_result::Result::Error(error)) => {
                format!("tool failed: {}", error.message)
            }
            None => "tool without a result".to_owned(),
        },
        Some(ToolResult::Cancel(())) => "cancelled".to_owned(),
        other => format!("{other:?}"),
    }
}

fn lines_matching(transcript: &[String], wanted: impl Fn(&str) -> bool) -> Vec<&str> {
    transcript
        .iter()
        .map(String::as_str)
        .filter(|line| wanted(line))
        .collect()
}

fn notes_path() -> String {
    std::env::temp_dir().join("notes.txt").display().to_string()
}

fn probe_path() -> String {
    std::env::temp_dir().join("probe.txt").display().to_string()
}

#[test]
fn a_new_conversation_opens_by_creating_its_root_task_and_echoing_the_prompt() {
    let opening = LocalAgentOpening::new(None, "req-1", PROMPT, &ResolvedMCPServers::default());

    let [create, echo] = opening.actions.as_slice() else {
        panic!("{:?}", opening.actions);
    };
    let Some(Action::CreateTask(create)) = &create.action else {
        panic!("{create:?}");
    };
    let root_task_id = &create.task.as_ref().unwrap().id;
    let Some(Action::AddMessagesToTask(echo)) = &echo.action else {
        panic!("{echo:?}");
    };
    assert_eq!(&echo.task_id, root_task_id);
    assert_eq!(
        transcript(&[HostEvent::Actions(opening.actions.clone())]),
        vec![format!("user: {PROMPT}")]
    );
}

#[test]
fn an_existing_conversation_opens_by_echoing_the_prompt_into_its_root_task() {
    let opening = LocalAgentOpening::new(
        Some("root-task".to_owned()),
        "req-1",
        PROMPT,
        &ResolvedMCPServers::default(),
    );

    let [echo] = opening.actions.as_slice() else {
        panic!("{:?}", opening.actions);
    };
    let Some(Action::AddMessagesToTask(echo)) = &echo.action else {
        panic!("{echo:?}");
    };
    assert_eq!(echo.task_id, "root-task");
    assert_eq!(
        transcript(&[HostEvent::Actions(opening.actions.clone())]),
        vec![format!("user: {PROMPT}")]
    );
}

impl TestSession {
    /// The session's link and what became of the one it started from.
    fn expect_opened_with(&self) -> (SessionLink, AttachOutcome) {
        match self.next_event() {
            LocalAgentEvent::SessionOpened { link, outcome, .. } => (link, outcome),
            event => panic!("the session did not open: {event:?}"),
        }
    }
}

fn link_to(session_id: &str) -> SessionLink {
    SessionLink {
        agent: AgentKind::OPENCODE,
        session_id: session_id.to_owned(),
        cwd: std::env::temp_dir(),
        updated_at: None,
        turn_open: false,
    }
}

#[test]
fn a_session_without_one_to_resume_is_new() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());

    let (link, outcome) = session.expect_opened_with();
    assert!(link.session_id.starts_with("ses_new_"), "{link:?}");
    assert_eq!(link.agent, AgentKind::OPENCODE);
    assert_eq!(link.cwd, std::env::temp_dir());
    assert_eq!(outcome, AttachOutcome::Fresh(FreshReason::NoLink));
}

#[test]
fn a_session_the_agent_still_has_is_resumed() {
    let session = TestSession::start(
        fake_agent(&["--resume"]),
        Some(link_to("ses_earlier")),
        answering_nothing(),
    );

    let (link, outcome) = session.expect_opened_with();
    assert_eq!(link, link_to("ses_earlier"));
    // The agent lists no sessions, so whether the session changed cannot be told.
    assert_eq!(outcome, AttachOutcome::Resumed(SessionChange::Unknown));
}

#[test]
fn a_session_the_agent_refuses_to_resume_is_replaced_by_a_new_one() {
    let session = TestSession::start(
        fake_agent(&["--refuse-resume"]),
        Some(link_to("ses_earlier")),
        answering_nothing(),
    );

    let (link, outcome) = session.expect_opened_with();
    assert_ne!(link.session_id, "ses_earlier");
    assert_eq!(outcome, AttachOutcome::Fresh(FreshReason::Refused));
}

#[test]
fn a_session_of_another_kind_of_agent_is_not_offered_to_it() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--resume", "--log", &wire.flag()]),
        Some(SessionLink {
            agent: AgentKind::named("other-agent"),
            ..link_to("ses_earlier")
        }),
        answering_nothing(),
    );

    let (link, outcome) = session.expect_opened_with();
    assert_ne!(link.session_id, "ses_earlier");
    assert_eq!(outcome, AttachOutcome::Fresh(FreshReason::OtherAgent));
    assert!(
        !wire
            .messages()
            .iter()
            .any(|(dir, msg)| dir == "in" && msg.to_string().contains("ses_earlier")),
        "{:#?}",
        wire.messages()
    );
}

#[test]
fn an_agent_that_requires_signing_in_fails_the_start_with_auth_required() {
    let session = TestSession::start(fake_agent(&["--auth-required"]), None, answering_nothing());

    assert_eq!(
        session.next_event(),
        LocalAgentEvent::Failed(LocalAgentError::AuthRequired)
    );
}

#[test]
fn a_missing_program_fails_the_start_as_not_installed() {
    let launch = LocalAgentLaunch {
        kind: AgentKind::OPENCODE,
        program: "sublight-test-no-such-agent".to_owned(),
        args: Vec::new(),
        cwd: std::env::temp_dir(),
        path_env: Some("/nonexistent".to_owned()),
        cancels_on_reject: true,
    };
    let session = TestSession::start(launch, None, answering_nothing());

    assert_eq!(
        session.next_event(),
        LocalAgentEvent::Failed(LocalAgentError::NotInstalled {
            program: "sublight-test-no-such-agent".to_owned(),
        })
    );
    assert!(within(session.session.events.recv()).is_err());
}

#[test]
fn a_turn_streams_the_agent_reply_and_finishes() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());
    session.expect_opened();

    let transcript = session.wait_for_turn_end();

    // The caller echoes the opening prompt; the session only sends it to the agent.
    assert!(
        !transcript.contains(&format!("user: {PROMPT}")),
        "{transcript:#?}"
    );
    assert_eq!(
        lines_matching(&transcript, |line| line.starts_with("agent: ")
            || line.starts_with("appended agent: ")),
        [
            "agent: mcpServers: []",
            "agent: Working on: ",
            format!("appended agent: {PROMPT}").as_str(),
            "agent: Done.",
        ]
    );
    assert_eq!(
        session.host.events().last(),
        Some(&HostEvent::Finished("done"))
    );
}

#[test]
fn a_command_is_announced_once_with_the_command_it_runs() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());
    session.expect_opened();

    let transcript = session.wait_for_turn_end();

    // The agent announces the call before its command; the conversation sees it once, whole.
    assert_eq!(
        lines_matching(&transcript, |line| line.contains("#1:")),
        [
            "call #1: shell `echo probe`",
            "result #1: shell output \"probe\\n\"",
        ]
    );
}

#[test]
fn a_read_is_announced_as_a_file_read_of_its_path() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());
    session.expect_opened();

    let transcript = session.wait_for_turn_end();

    assert_eq!(
        lines_matching(&transcript, |line| line.contains("#2:")),
        ["call #2: read notes.txt", "result #2: read 4 lines"]
    );
}

#[test]
fn an_edit_is_announced_once_as_a_file_edit() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());
    session.expect_opened();

    let transcript = session.wait_for_turn_end();

    assert_eq!(
        lines_matching(&transcript, |line| line.contains("#3:")),
        [
            format!(
                "call #3: edit {}: \"line one\\nline two\\nline three\\n\" -> \"line one\\nline 2\\nline three\\n\"",
                notes_path()
            )
            .as_str(),
            "result #3: edit applied",
        ]
    );
    assert!(
        !transcript.iter().any(|line| line.contains("cancelled")),
        "{transcript:#?}"
    );
}

#[test]
fn a_write_is_announced_as_creating_its_file() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());
    session.expect_opened();

    let transcript = session.wait_for_turn_end();

    assert_eq!(
        lines_matching(&transcript, |line| line.contains("#4:")),
        [
            format!("call #4: create {}: \"hi\"", probe_path()).as_str(),
            "result #4: edit applied",
        ]
    );
}

#[test]
fn a_follow_up_sent_mid_turn_is_steered_into_it() {
    let session = TestSession::start(
        fake_agent(&["--delay-ms", "100"]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_line("agent: Working on: ");

    session
        .follow_ups
        .try_send(ExternalHarnessPrompt {
            text: "and sort them".to_owned(),
            attachments: Vec::new(),
            participant_id: ParticipantId::new(),
            base: None,
            accepted: None,
        })
        .unwrap();
    let transcript = session.wait_for_turn_end();

    let echo = transcript
        .iter()
        .position(|line| line == "user: and sort them")
        .expect("the follow-up is echoed");
    let reply = transcript
        .iter()
        .position(|line| line == "agent: Steered: and sort them")
        .expect("the agent took the follow-up");
    assert!(echo < reply, "{transcript:#?}");
    assert!(
        !session
            .host
            .events()
            .iter()
            .any(|event| matches!(event, HostEvent::Cancelled(_))),
        "the turn carried on with the follow-up"
    );
}

#[test]
fn an_interrupt_cancels_the_turn() {
    let session = TestSession::start(
        fake_agent(&["--delay-ms", "100"]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_line("agent: Working on: ");

    session.cancels.try_send(ExternalHarnessCancel).unwrap();
    within(session.host.wait_for(|events| {
        events
            .iter()
            .any(|event| matches!(event, HostEvent::Cancelled(_)))
    }));

    let events = session.host.events();
    assert_eq!(
        events.last(),
        Some(&HostEvent::Cancelled(TurnCancellation::Interrupt))
    );
    assert!(!transcript(&events).contains(&"agent: Done.".to_owned()));
    assert!(!events.contains(&HostEvent::InterruptedTerminal));
}

#[test]
fn an_agent_that_crashes_mid_turn_fails_the_turn_and_stops_the_session() {
    // The sixth update gives the shell call its command, which announces it.
    let session = TestSession::start(
        fake_agent(&["--crash-after", "6"]),
        None,
        answering_nothing(),
    );
    session.expect_opened();

    assert_eq!(session.next_event(), LocalAgentEvent::Stopped);

    let events = session.host.events();
    let transcript = transcript(&events);
    assert_eq!(
        transcript.last().map(String::as_str),
        Some("result #1: cancelled"),
        "the announced call is settled"
    );
    assert_eq!(
        events[events.len() - 2..],
        [HostEvent::Finished("internal_error"), HostEvent::Stopped]
    );
}

/// Allows commands and rejects edits.
fn rejecting_edits() -> Arc<RecordingPrompter> {
    RecordingPrompter::answering(|prompt| match prompt.subject {
        PermissionSubject::Command(_) => Some("once".to_owned()),
        PermissionSubject::Edits(_) => Some("reject".to_owned()),
        PermissionSubject::Other => None,
    })
}

#[test]
fn permission_requests_are_put_to_the_user_and_their_choice_is_sent_back() {
    let permissions = rejecting_edits();
    let launch = LocalAgentLaunch {
        cancels_on_reject: false,
        ..fake_agent(&["--ask-permission"])
    };
    let session = TestSession::start(launch, None, permissions.clone());
    session.expect_opened();

    let transcript = session.wait_for_turn_end();

    let options = vec![
        PermissionChoice {
            id: "once".to_owned(),
            label: "Allow once".to_owned(),
            kind: PermissionChoiceKind::AllowOnce,
        },
        PermissionChoice {
            id: "always".to_owned(),
            label: "Always allow".to_owned(),
            kind: PermissionChoiceKind::AllowAlways,
        },
        PermissionChoice {
            id: "reject".to_owned(),
            label: "Reject".to_owned(),
            kind: PermissionChoiceKind::RejectOnce,
        },
    ];
    assert_eq!(
        *permissions.asked.lock(),
        [
            (
                session.conversation_id,
                PermissionPrompt {
                    title: "echo probe".to_owned(),
                    subject: PermissionSubject::Command("echo probe".to_owned()),
                    options: options.clone(),
                }
            ),
            (
                session.conversation_id,
                PermissionPrompt {
                    title: "notes.txt".to_owned(),
                    subject: PermissionSubject::Edits(vec![FileEdit {
                        path: "notes.txt".to_owned(),
                        old_text: Some("line one\nline two\nline three\n".to_owned()),
                        new_text: "line one\nline 2\nline three\n".to_owned(),
                    }]),
                    options,
                }
            ),
        ]
    );
    // The agent echoes each answer it received.
    assert!(transcript.contains(&"agent: permission call_1: once".to_owned()));
    assert!(transcript.contains(&"agent: permission call_2: reject".to_owned()));
    // The allowed command ran; the rejected edit did not.
    assert!(transcript.contains(&"result #1: shell output \"probe\\n\"".to_owned()));
    // The edit is shown with the diff the user was asked about, and as not applied.
    assert!(
        transcript.contains(&format!(
            "call #3: edit {}: \"line one\\nline two\\nline three\\n\" -> \"line one\\nline 2\\nline three\\n\"",
            notes_path()
        )),
        "{transcript:#?}"
    );
    assert!(
        transcript.contains(
            &"result #3: edit failed: The user rejected permission to use this tool call."
                .to_owned()
        ),
        "{transcript:#?}"
    );
}

#[test]
fn a_rejection_cancels_the_turn_of_an_agent_that_cancels_on_reject() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--ask-permission", "--log", &wire.flag()]),
        None,
        rejecting_edits(),
    );
    session.expect_opened();

    within(session.host.wait_for(|events| {
        events
            .iter()
            .any(|event| matches!(event, HostEvent::Cancelled(_)))
    }));

    let events = session.host.events();
    assert_eq!(
        events.last(),
        Some(&HostEvent::Cancelled(TurnCancellation::Interrupt))
    );
    let transcript = transcript(&events);
    assert!(
        transcript.contains(&"agent: permission call_1: once".to_owned()),
        "{transcript:#?}"
    );
    assert!(
        transcript.contains(&"agent: permission call_2: cancelled".to_owned()),
        "{transcript:#?}"
    );
    assert!(!transcript.contains(&"agent: Done.".to_owned()));
    let messages = wire.messages();
    let edit_request_id = messages
        .iter()
        .find(|(dir, msg)| {
            dir == "out"
                && msg["method"] == "session/request_permission"
                && msg["params"]["toolCall"]["toolCallId"] == "call_2"
        })
        .map(|(_, msg)| msg["id"].clone())
        .expect("the agent asked about the edit");
    let edit_answer = messages
        .iter()
        .position(|(dir, msg)| {
            dir == "in" && msg.get("method").is_none() && msg["id"] == edit_request_id
        })
        .expect("the edit's request was answered");
    let cancel = wire.cancel_received().expect("the turn was cancelled");
    assert!(cancel < edit_answer, "{messages:#?}");
    assert_eq!(
        messages[edit_answer].1["result"]["outcome"],
        serde_json::json!({"outcome": "cancelled"})
    );
    assert!(
        !messages
            .iter()
            .any(|(dir, msg)| dir == "in" && msg.to_string().contains("\"reject\"")),
        "the reject option never reaches the agent: {messages:#?}"
    );
    assert_eq!(
        wire.prompt_answered().map(|(_, reason)| reason).as_deref(),
        Some("cancelled")
    );
}

#[test]
fn an_edited_file_is_named_relative_to_the_working_directory_only_when_inside_it() {
    let cwd = Path::new("/work/project");
    for (path, shown) in [
        ("/work/project/notes.txt", Some("notes.txt")),
        ("/work/project/src/main.rs", Some("src/main.rs")),
        ("/work/project", None),
        ("/work/project-other/notes.txt", None),
        ("/etc/hosts", None),
    ] {
        assert_eq!(path_under(path, cwd).as_deref(), shown, "{path}");
    }
}

#[test]
fn a_decision_is_sent_as_chosen_unless_a_refusal_cancels_the_turn() {
    let options = [
        ("once", PermissionChoiceKind::AllowOnce),
        ("always", PermissionChoiceKind::AllowAlways),
        ("reject", PermissionChoiceKind::RejectOnce),
        ("never", PermissionChoiceKind::RejectAlways),
    ]
    .map(|(id, kind)| PermissionChoice {
        id: id.to_owned(),
        label: id.to_owned(),
        kind,
    });
    let selected = |id: &str| PermissionReply::Selected(id.to_owned());
    for (chosen, cancels_on_reject, reply) in [
        (Some("once"), false, selected("once")),
        (Some("reject"), false, selected("reject")),
        (Some("never"), false, selected("never")),
        (None, false, PermissionReply::Cancelled),
        (Some("once"), true, selected("once")),
        (Some("always"), true, selected("always")),
        (Some("reject"), true, PermissionReply::CancelTurn),
        (Some("never"), true, PermissionReply::CancelTurn),
        (None, true, PermissionReply::CancelTurn),
    ] {
        assert_eq!(
            permission_reply(chosen.map(str::to_owned), &options, cancels_on_reject),
            reply,
            "{chosen:?} with cancels_on_reject: {cancels_on_reject}"
        );
    }
}

#[cfg(unix)]
#[test]
fn dropping_the_session_mid_turn_cancels_the_turn_before_the_agent_is_killed() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--delay-ms", "200", "--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_line("agent: Working on: ");
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    drop(session);
    within(exited(pid));
    drop(executor);

    let cancel = wire.cancel_received().expect("the turn was cancelled");
    let (answer, stop_reason) = wire.prompt_answered().expect("the agent ended the turn");
    assert!(cancel < answer);
    assert_eq!(stop_reason, "cancelled");
}

#[cfg(unix)]
#[test]
fn an_agent_that_ignores_the_cancel_is_killed_after_the_deadline() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&[
            "--delay-ms",
            "1000",
            "--ignore-cancel",
            "--log",
            &wire.flag(),
        ]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_line("agent: Working on: ");
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    let dropped = instant::Instant::now();
    drop(session);
    within(exited(pid));
    let waited = dropped.elapsed();
    drop(executor);

    assert!(wire.cancel_received().is_some());
    assert_eq!(wire.prompt_answered(), None, "killed mid-turn");
    assert!(
        waited >= STOP_CANCEL_DEADLINE && waited < STOP_CANCEL_DEADLINE * 5,
        "killed after {waited:?}"
    );
}

#[cfg(unix)]
#[test]
fn dropping_a_session_between_turns_kills_the_agent_without_a_cancel() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_turn_end();
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    drop(session);
    within(exited(pid));
    drop(executor);

    assert_eq!(wire.cancel_received(), None);
}

#[cfg(unix)]
#[test]
fn quitting_cancels_running_turns_and_kills_the_agents_before_returning() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--delay-ms", "200", "--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_line("agent: Working on: ");
    let pid = session.session.pid().unwrap();

    session.session.stop_before_quit();

    assert!(!is_running(pid));
    let cancel = wire.cancel_received().expect("the turn was cancelled");
    let (answer, stop_reason) = wire.prompt_answered().expect("the agent ended the turn");
    assert!(cancel < answer);
    assert_eq!(stop_reason, "cancelled");
}

fn fake_value(model: &str) -> OptionValue {
    let name = match model {
        "provider/model-a" => "provider/Model A",
        "provider/model-b" => "provider/Model B",
        other => other,
    };
    OptionValue {
        value: model.to_owned(),
        name: name.to_owned(),
    }
}

fn choose_model(model: &str) -> OptionChoice {
    OptionChoice {
        category: OptionCategory::Model,
        value: fake_value(model),
    }
}

fn current_model(options: &SessionOptions) -> String {
    options
        .get(&OptionCategory::Model)
        .expect("the agent offers a model")
        .current
        .clone()
}

impl TestSession {
    /// The settings the session opened with.
    fn expect_opened_with_options(&self) -> Option<SessionOptions> {
        match self.next_event() {
            LocalAgentEvent::SessionOpened { options, .. } => options,
            event => panic!("the session did not open: {event:?}"),
        }
    }

    /// Reads events until one matches `wanted`, returning it and the events before it.
    fn events_until(
        &self,
        wanted: impl Fn(&LocalAgentEvent) -> bool,
    ) -> (LocalAgentEvent, Vec<LocalAgentEvent>) {
        let mut before = Vec::new();
        loop {
            let event = self.next_event();
            if wanted(&event) {
                return (event, before);
            }
            before.push(event);
        }
    }
}

impl WireLog {
    /// The `session/set_config_option` requests the agent received, as (configId, value).
    fn settings_received(&self) -> Vec<(String, String)> {
        self.messages()
            .iter()
            .filter(|(dir, msg)| dir == "in" && msg["method"] == "session/set_config_option")
            .map(|(_, msg)| {
                let params = &msg["params"];
                (
                    params["configId"].as_str().unwrap().to_owned(),
                    params["value"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    fn position_received(&self, method: &str) -> Option<usize> {
        self.messages()
            .iter()
            .position(|(dir, msg)| dir == "in" && msg["method"] == method)
    }

    /// The session ids for which the agent received `session/close`, in order.
    fn closed_sessions(&self) -> Vec<String> {
        self.messages()
            .iter()
            .filter(|(dir, msg)| dir == "in" && msg["method"] == "session/close")
            .map(|(_, msg)| msg["params"]["sessionId"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn the_session_opens_with_the_settings_the_agent_announced() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());

    let options = session
        .expect_opened_with_options()
        .expect("the agent announced its settings");

    let model = options.get(&OptionCategory::Model).unwrap();
    assert_eq!(model.current, "provider/model-a");
    assert_eq!(
        model.values,
        [
            fake_value("provider/model-a"),
            fake_value("provider/model-b")
        ]
    );
    assert!(options.get(&OptionCategory::ThoughtLevel).is_some());
}

#[test]
fn a_choice_sent_before_the_session_opens_is_applied_before_the_opening_prompt() {
    let wire = WireLog::new();
    let session = TestSession::start_choosing(
        fake_agent(&["--echo-model", "--log", &wire.flag()]),
        None,
        answering_nothing(),
        vec![choose_model("provider/model-b")],
    );

    let options = session.expect_opened_with_options().unwrap();
    assert_eq!(current_model(&options), "provider/model-b");
    assert_eq!(
        session.next_event(),
        LocalAgentEvent::ChoiceSettled {
            choice: choose_model("provider/model-b"),
            outcome: ChoiceOutcome::Applied,
        }
    );
    let transcript = session.wait_for_turn_end();
    assert!(
        transcript.contains(&"agent: model: provider/model-b".to_owned()),
        "{transcript:#?}"
    );
    assert_eq!(
        wire.settings_received(),
        [("model".to_owned(), "provider/model-b".to_owned())]
    );
    assert!(
        wire.position_received("session/set_config_option")
            < wire.position_received("session/prompt")
    );
}

#[test]
fn a_choice_the_session_does_not_offer_is_not_sent_and_the_turn_says_so() {
    let wire = WireLog::new();
    let gone = choose_model("provider/gone");
    let session = TestSession::start_choosing(
        fake_agent(&["--log", &wire.flag()]),
        None,
        answering_nothing(),
        vec![gone.clone()],
    );

    let options = session.expect_opened_with_options().unwrap();
    assert_eq!(current_model(&options), "provider/model-a");
    assert_eq!(
        session.next_event(),
        LocalAgentEvent::ChoiceSettled {
            choice: gone,
            outcome: ChoiceOutcome::NotOffered,
        }
    );
    let transcript = session.wait_for_turn_end();
    let note = format!(
        "agent: Note from {PRODUCT_NAME}: the agent's session did not take \"provider/gone\", so \
         it uses \"provider/Model A\"."
    );
    assert!(transcript.contains(&note), "{transcript:#?}");
    assert_eq!(wire.settings_received(), []);
}

#[test]
fn a_choice_made_between_turns_reaches_the_agent_and_the_next_turn_runs_with_it() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--echo-model", "--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_turn_end();

    session
        .choices
        .try_send(choose_model("provider/model-b"))
        .unwrap();

    let (settled, before) =
        session.events_until(|event| matches!(event, LocalAgentEvent::ChoiceSettled { .. }));
    assert_eq!(
        settled,
        LocalAgentEvent::ChoiceSettled {
            choice: choose_model("provider/model-b"),
            outcome: ChoiceOutcome::Applied,
        }
    );
    let announced = match before.as_slice() {
        [LocalAgentEvent::Options(options)] => options.clone(),
        [] => match session.next_event() {
            LocalAgentEvent::Options(options) => options,
            event => panic!("the new setting was not announced: {event:?}"),
        },
        other => panic!("unexpected events: {other:?}"),
    };
    assert_eq!(current_model(&announced), "provider/model-b");
    assert_eq!(
        wire.settings_received(),
        [("model".to_owned(), "provider/model-b".to_owned())]
    );

    session.follow_ups.try_send(follow_up("again")).unwrap();
    session.wait_for_line("agent: model: provider/model-b");
    let transcript = session.host.transcript();
    let models = lines_matching(&transcript, |line| line.starts_with("agent: model: "));
    assert_eq!(
        models,
        [
            "agent: model: provider/model-a",
            "agent: model: provider/model-b"
        ]
    );
}

#[test]
fn a_choice_made_mid_turn_is_sent_at_once() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--delay-ms", "100", "--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_line("agent: Working on: ");

    session
        .choices
        .try_send(choose_model("provider/model-b"))
        .unwrap();
    let (settled, _) =
        session.events_until(|event| matches!(event, LocalAgentEvent::ChoiceSettled { .. }));

    assert!(matches!(
        settled,
        LocalAgentEvent::ChoiceSettled {
            outcome: ChoiceOutcome::Applied,
            ..
        }
    ));
    let (prompt_answered, _) = wire
        .prompt_answered()
        .unwrap_or((usize::MAX, String::new()));
    assert!(wire.position_received("session/set_config_option").unwrap() < prompt_answered);
}

#[test]
fn a_choice_the_agent_refuses_is_reported_and_changes_nothing() {
    let session = TestSession::start(fake_agent(&["--refuse-config"]), None, answering_nothing());
    session.expect_opened();
    session.wait_for_turn_end();

    session
        .choices
        .try_send(choose_model("provider/model-b"))
        .unwrap();
    let (settled, before) =
        session.events_until(|event| matches!(event, LocalAgentEvent::ChoiceSettled { .. }));

    assert!(
        matches!(
            &settled,
            LocalAgentEvent::ChoiceSettled {
                outcome: ChoiceOutcome::Refused(reason),
                ..
            } if reason.contains("model not found")
        ),
        "{settled:?}"
    );
    assert_eq!(before, []);
}

#[test]
fn a_setting_the_agent_changes_on_its_own_is_reported() {
    let session = TestSession::start(
        fake_agent(&["--switch-model", "provider/model-b"]),
        None,
        answering_nothing(),
    );
    let opened = session.expect_opened_with_options().unwrap();
    assert_eq!(current_model(&opened), "provider/model-a");

    let (announced, _) = session.events_until(|event| matches!(event, LocalAgentEvent::Options(_)));

    let LocalAgentEvent::Options(options) = announced else {
        unreachable!()
    };
    assert_eq!(current_model(&options), "provider/model-b");
}

#[test]
fn unsolicited_between_turn_updates_appear_and_settle() {
    let session = TestSession::start(
        fake_agent(&["--unsolicited-after-ms", "150"]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_turn_end();

    within(session.host.wait_for(|events| {
        let finished = events
            .iter()
            .filter(|event| matches!(event, HostEvent::Finished("done")))
            .count();
        finished >= 2
            && transcript(events)
                .iter()
                .any(|line| line == "agent: Subagent result: child-18")
    }));
    let lines = session.host.transcript();
    assert!(
        lines.iter().any(|line| line.contains("Subagent finished.")),
        "{lines:#?}"
    );
    assert!(
        lines.contains(&"agent: Subagent result: child-18".to_owned()),
        "{lines:#?}"
    );
}

#[cfg(unix)]
#[test]
fn dropping_the_session_during_unsolicited_updates_cancels_before_killing() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&[
            "--unsolicited-after-ms",
            "150",
            "--unsolicited-stream-ms",
            "50",
            "--log",
            &wire.flag(),
        ]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_turn_end();
    session.wait_for_line("agent: Subagent result: child-18");
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    let dropped = instant::Instant::now();
    drop(session);
    within(exited(pid));
    let waited = dropped.elapsed();
    drop(executor);

    assert!(
        wire.cancel_received().is_some(),
        "releasing during unsolicited activity sends session/cancel: {:#?}",
        wire.messages()
    );
    assert!(
        waited < STOP_CANCEL_DEADLINE,
        "settled cancel drain before STOP_CANCEL_DEADLINE, took {waited:?}"
    );
}

fn follow_up(text: &str) -> ExternalHarnessPrompt {
    ExternalHarnessPrompt {
        text: text.to_owned(),
        attachments: Vec::new(),
        participant_id: ParticipantId::new(),
        base: None,
        accepted: None,
    }
}

#[cfg(unix)]
#[test]
fn dropping_a_session_between_turns_closes_background_child_sessions() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--spawn-child", "ses_child_1", "--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    let (link, _) = session.expect_opened_with();
    session.wait_for_turn_end();
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    drop(session);
    within(exited(pid));
    drop(executor);

    assert_eq!(wire.cancel_received(), None);
    assert_eq!(
        wire.closed_sessions(),
        vec!["ses_child_1".to_owned(), link.session_id]
    );
}

#[cfg(unix)]
#[test]
fn dropping_a_session_between_turns_closes_child_sessions_seen_via_meta() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--child-meta", "ses_child_meta", "--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    let (link, _) = session.expect_opened_with();
    session.wait_for_turn_end();
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    drop(session);
    within(exited(pid));
    drop(executor);

    assert_eq!(wire.cancel_received(), None);
    assert_eq!(
        wire.closed_sessions(),
        vec!["ses_child_meta".to_owned(), link.session_id]
    );
}

#[cfg(unix)]
#[test]
fn dropping_a_session_mid_turn_cancels_the_turn_and_closes_child_sessions() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&[
            "--delay-ms",
            "200",
            "--spawn-child",
            "ses_child_1",
            "--log",
            &wire.flag(),
        ]),
        None,
        answering_nothing(),
    );
    let (link, _) = session.expect_opened_with();
    session.wait_for_line("agent: Working on: ");
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    drop(session);
    within(exited(pid));
    drop(executor);

    let cancel = wire.cancel_received().expect("the turn was cancelled");
    let (answer, stop_reason) = wire.prompt_answered().expect("the agent ended the turn");
    let close = wire
        .position_received("session/close")
        .expect("child sessions were closed");
    assert!(cancel < answer);
    assert!(answer < close);
    assert_eq!(stop_reason, "cancelled");
    assert_eq!(
        wire.closed_sessions(),
        vec!["ses_child_1".to_owned(), link.session_id]
    );
}

#[cfg(unix)]
#[test]
fn quitting_closes_background_child_sessions_before_returning() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&["--spawn-child", "ses_child_1", "--log", &wire.flag()]),
        None,
        answering_nothing(),
    );
    let (link, _) = session.expect_opened_with();
    session.wait_for_turn_end();
    let pid = session.session.pid().unwrap();

    session.session.stop_before_quit();

    assert!(!is_running(pid));
    assert_eq!(
        wire.closed_sessions(),
        vec!["ses_child_1".to_owned(), link.session_id]
    );
}

#[cfg(unix)]
#[test]
fn an_agent_that_ignores_close_is_killed_after_the_deadline() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&[
            "--spawn-child",
            "ses_child_1",
            "--ignore-close",
            "--log",
            &wire.flag(),
        ]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_turn_end();
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    let dropped = instant::Instant::now();
    drop(session);
    within(exited(pid));
    let waited = dropped.elapsed();
    drop(executor);

    assert_eq!(wire.closed_sessions(), vec!["ses_child_1".to_owned()]);
    assert!(
        waited >= STOP_CANCEL_DEADLINE && waited < STOP_CANCEL_DEADLINE * 5,
        "killed after {waited:?}"
    );
}

#[cfg(unix)]
#[test]
fn an_agent_without_close_capability_is_not_sent_session_close() {
    let wire = WireLog::new();
    let session = TestSession::start(
        fake_agent(&[
            "--spawn-child",
            "ses_child_1",
            "--no-close",
            "--log",
            &wire.flag(),
        ]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    session.wait_for_turn_end();
    let pid = session.session.pid().unwrap();

    let TestSession {
        session, executor, ..
    } = session;
    drop(session);
    within(exited(pid));
    drop(executor);

    assert_eq!(wire.closed_sessions(), Vec::<String>::new());
}

#[test]
fn child_session_ids_are_extracted_from_updates_and_deduplicated() {
    let from_raw_output = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "ses_parent",
            "update": {
                "sessionUpdate": "tool_call_update",
                "status": "completed",
                "rawOutput": { "metadata": { "sessionID": "ses_child_1", "status": "running" } }
            }
        }
    });
    assert_eq!(child_session_ids_in(&from_raw_output), vec!["ses_child_1"]);

    let from_update_meta = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "ses_parent",
            "update": {
                "sessionUpdate": "tool_call",
                "_meta": { "opencode/child-session": { "id": "ses_child_2", "parentID": "ses_parent" } }
            }
        }
    });
    assert_eq!(child_session_ids_in(&from_update_meta), vec!["ses_child_2"]);

    let duplicates_and_parent = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "ses_parent",
            "_meta": { "opencode/child-session": { "id": "ses_child_3" } },
            "update": {
                "_meta": { "opencode/child-session": { "id": "ses_parent" } },
                "rawOutput": { "metadata": { "sessionID": "ses_child_3" } }
            }
        }
    });
    assert_eq!(
        child_session_ids_in(&duplicates_and_parent),
        vec!["ses_child_3"]
    );

    let non_update = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": { "sessionId": "ses_child_1" }
    });
    assert!(child_session_ids_in(&non_update).is_empty());
}
