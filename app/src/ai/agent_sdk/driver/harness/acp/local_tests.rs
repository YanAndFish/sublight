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

fn fake_agent(flags: &[&str]) -> LocalAgentLaunch {
    assert!(
        resolve_executable("node").is_some(),
        "the local agent tests run their fake agent with Node.js; install it and put `node` on PATH"
    );
    LocalAgentLaunch {
        program: "node".to_owned(),
        args: std::iter::once(FAKE_AGENT)
            .chain(flags.iter().copied())
            .map(str::to_owned)
            .collect(),
        cwd: std::env::temp_dir(),
        path_env: None,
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

#[async_trait]
impl PermissionPrompter for RecordingPrompter {
    async fn ask(
        &self,
        conversation_id: AIConversationId,
        prompt: PermissionPrompt,
    ) -> Option<String> {
        let answer = (self.answer)(&prompt);
        self.asked.lock().push((conversation_id, prompt));
        answer
    }

    fn clear(&self, _: AIConversationId) {}
}

/// A session on the fake agent whose opening turn the test began on a [`RecordingHost`].
struct TestSession {
    session: LocalAgentSession,
    host: Arc<RecordingHost>,
    conversation_id: AIConversationId,
    follow_ups: async_channel::Sender<ExternalHarnessPrompt>,
    cancels: async_channel::Sender<ExternalHarnessCancel>,
    /// Runs the session's tasks, which stop when it is dropped.
    executor: Arc<Background>,
}

impl TestSession {
    fn start(
        launch: LocalAgentLaunch,
        resume_session_id: Option<&str>,
        permissions: Arc<dyn PermissionPrompter>,
    ) -> Self {
        let executor = Arc::new(Background::new(1, |_| "local-agent-test".to_owned()));
        let host = Arc::new(RecordingHost::default());
        let turn = block_on(host.begin_turn(None)).unwrap();
        let mcp = ResolvedMCPServers::default();
        let opening = LocalAgentOpening::new(None, &turn.request_id, PROMPT, &mcp);
        let conversation_id = AIConversationId::new();
        let (follow_ups, follow_up_rx) = async_channel::unbounded();
        let (cancels, cancel_rx) = async_channel::unbounded();
        let start = LocalAgentStart {
            launch,
            conversation_id,
            opening,
            resume_session_id: resume_session_id.map(str::to_owned),
            prompt_text: PROMPT.to_owned(),
            turn,
            follow_ups: follow_up_rx,
            cancels: cancel_rx,
            mcp,
            model_config: None,
            permissions,
        };
        let attachments = AttachmentResolver::new(
            Arc::new(MockAIClient::new()),
            Arc::new(http_client::Client::new()),
            None,
            std::env::temp_dir().join("local-agent-test"),
        );
        let turn_host = host.clone();
        let session = run_session(start, attachments, &executor, move |_| {
            turn_host as Arc<dyn TurnHost>
        });
        Self {
            session,
            host,
            conversation_id,
            follow_ups,
            cancels,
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

#[test]
fn a_session_without_one_to_resume_is_new() {
    let session = TestSession::start(fake_agent(&[]), None, answering_nothing());

    let LocalAgentEvent::SessionOpened {
        session_id,
        resumed,
    } = session.next_event()
    else {
        panic!("the session did not open");
    };
    assert!(session_id.starts_with("ses_new_"), "{session_id}");
    assert!(!resumed);
}

#[test]
fn a_session_the_agent_still_has_is_resumed() {
    let session = TestSession::start(
        fake_agent(&["--resume"]),
        Some("ses_earlier"),
        answering_nothing(),
    );

    assert_eq!(
        session.next_event(),
        LocalAgentEvent::SessionOpened {
            session_id: "ses_earlier".to_owned(),
            resumed: true,
        }
    );
}

#[test]
fn a_session_the_agent_refuses_to_resume_is_replaced_by_a_new_one() {
    let session = TestSession::start(
        fake_agent(&["--refuse-resume"]),
        Some("ses_earlier"),
        answering_nothing(),
    );

    let LocalAgentEvent::SessionOpened {
        session_id,
        resumed,
    } = session.next_event()
    else {
        panic!("the session did not open");
    };
    assert_ne!(session_id, "ses_earlier");
    assert!(!resumed);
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
        program: "sublight-test-no-such-agent".to_owned(),
        args: Vec::new(),
        cwd: std::env::temp_dir(),
        path_env: Some("/nonexistent".to_owned()),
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

#[test]
fn permission_requests_are_put_to_the_user_and_their_choice_is_sent_back() {
    let permissions = RecordingPrompter::answering(|prompt| match prompt.subject {
        PermissionSubject::Command(_) => Some("once".to_owned()),
        PermissionSubject::Edits(_) => Some("reject".to_owned()),
        PermissionSubject::Other => None,
    });
    let session = TestSession::start(fake_agent(&["--ask-permission"]), None, permissions.clone());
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
                        path: notes_path(),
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

#[cfg(unix)]
#[test]
fn dropping_the_session_kills_the_agent() {
    fn is_running(pid: u32) -> bool {
        let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap());
        nix::sys::signal::kill(pid, None).is_ok()
    }

    let session = TestSession::start(
        fake_agent(&["--delay-ms", "5000"]),
        None,
        answering_nothing(),
    );
    session.expect_opened();
    let pid = session.session.process.as_ref().unwrap().pid;
    assert!(is_running(pid));

    let TestSession {
        session, executor, ..
    } = session;
    drop(session);

    within(async {
        while is_running(pid) {
            Timer::after(Duration::from_millis(20)).await;
        }
    });
    drop(executor);
}
