//! How the client behaves around the CLI subtask a harness opens for a command that outlives its
//! snapshot: take-over and hand-back, prompts and queued prompts while the subtask waits, the
//! command ending on its own, Stop, restore, and writes into the command.
//!
//! A scripted server stands in for the harness on the route requests take online. It records each
//! request the controller sends, decoded, and holds it open until the test scripts the answer, so
//! a test sees exactly what the client sends and answers it the way a harness would.

use std::mem::discriminant;
use std::sync::mpsc::{Sender, channel};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE;
use warp_core::channel::ChannelState;
use warpui::TypedActionView as _;

use super::*;
use crate::ai::agent::TransferShellCommandControlToUserResult;
use crate::ai::blocklist::agent_view::AgentViewEntryOrigin;
use crate::ai::blocklist::block::cli_controller::{
    LongRunningCommandControlState, UserTakeOverReason,
};
use crate::ai::blocklist::queued_query::{
    QueuedQuery, QueuedQueryModel, QueuedQueryOrigin, is_lrc_auto_queue_active,
};
use crate::ai::execution_profiles::WriteToPtyPermission;
use crate::terminal::view::TerminalAction;

const RUN: &str = "call-1";
const SUBAGENT_CALL: &str = "sub-call-1";
const CLI: &str = "cli-1";
const READ: &str = "read-1";
const COMMAND: &str = "npm run dev";

/// How long the scripted server holds a request open for the test to script its answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(90);

/// Stands in for the harness: records every request the controller sends, decoded, and answers
/// each with the stream the test scripts for it, in order.
struct ScriptedServer {
    requests: Arc<Mutex<Vec<api::Request>>>,
    /// Dropped before the route is removed, so a request still waiting for its answer ends at once.
    answers: Option<Sender<Vec<ResponseEvent>>>,
    mock: mockito::Mock,
}

impl ScriptedServer {
    /// The request is recorded from a header callback because mockito holds its lock while header
    /// and plain body callbacks run; only a chunked body runs on its own thread, so only there can
    /// an answer wait without stalling the server.
    fn start() -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (answers, scripted) = channel::<Vec<ResponseEvent>>();
        let scripted = Mutex::new(scripted);
        let recorded = requests.clone();
        let mock = ChannelState::mock_server()
            .mock("POST", "/ai/multi-agent")
            .with_header("content-type", "text/event-stream")
            .with_header_from_request("x-scripted-request", move |request| {
                let body = request.body().expect("the request has a body");
                let decoded = api::Request::decode(body.as_slice()).expect("the request decodes");
                let mut recorded = recorded.lock().unwrap();
                recorded.push(decoded);
                recorded.len().to_string()
            })
            .with_chunked_body(move |writer| {
                let events = scripted
                    .lock()
                    .unwrap()
                    .recv_timeout(ANSWER_TIMEOUT)
                    .unwrap_or_default();
                for event in events {
                    write!(
                        writer,
                        "data: {}\n\n",
                        URL_SAFE.encode(event.encode_to_vec())
                    )?;
                }
                Ok(())
            })
            .create();
        Self {
            requests,
            answers: Some(answers),
            mock,
        }
    }

    /// Scripts the answer to the oldest request not answered yet, whether or not it has arrived.
    fn answer(&self, events: Vec<ResponseEvent>) {
        self.answers
            .as_ref()
            .expect("the server listens")
            .send(events)
            .expect("the server listens");
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn recorded(&self, index: usize) -> api::Request {
        self.requests.lock().unwrap()[index].clone()
    }

    /// Waits for the request at `index`, counting from zero.
    async fn request(&self, app: &mut App, index: usize) -> api::Request {
        settle_slowly(app, |_| self.request_count() > index).await;
        self.recorded(index)
    }

    /// The inputs of every request from `index` on.
    fn inputs_from(&self, index: usize) -> Vec<Vec<String>> {
        self.requests.lock().unwrap()[index..]
            .iter()
            .map(sent_inputs)
            .collect()
    }
}

/// The route belongs to the process-wide mock server, so a test that starts a second server must
/// find only that one listening.
impl Drop for ScriptedServer {
    fn drop(&mut self) {
        self.answers.take();
        self.mock.remove();
    }
}

/// The ids of the tasks a request carries, sorted.
fn sent_task_ids(request: &api::Request) -> Vec<String> {
    let mut ids = sent_tasks(request)
        .iter()
        .map(|task| task.id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

fn sent_tasks(request: &api::Request) -> Vec<api::Task> {
    request
        .task_context
        .as_ref()
        .map(|context| context.tasks.clone())
        .unwrap_or_default()
}

fn sent_task(request: &api::Request, task_id: &str) -> api::Task {
    sent_tasks(request)
        .into_iter()
        .find(|task| task.id == task_id)
        .unwrap_or_else(|| panic!("the request carries task {task_id}"))
}

/// One line per input of a request: `user_query:<text>`, `cli_agent_user_query:<text>`,
/// `tool_result:<call>:<outcome>` or `resume_conversation`.
fn sent_inputs(request: &api::Request) -> Vec<String> {
    use api::request::input::Type;
    match request
        .input
        .as_ref()
        .and_then(|input| input.r#type.as_ref())
    {
        Some(Type::UserInputs(inputs)) => inputs
            .inputs
            .iter()
            .map(|input| match &input.input {
                Some(SentInput::UserQuery(query)) => format!("user_query:{}", query.query),
                Some(SentInput::CliAgentUserQuery(query)) => format!(
                    "cli_agent_user_query:{}",
                    query
                        .user_query
                        .as_ref()
                        .map_or("", |query| query.query.as_str())
                ),
                Some(SentInput::ToolCallResult(result)) => format!(
                    "tool_result:{}:{}",
                    result.tool_call_id,
                    result.result.as_ref().map_or("none", outcome)
                ),
                other => format!("{other:?}"),
            })
            .collect(),
        Some(Type::ResumeConversation(_)) => vec!["resume_conversation".to_owned()],
        other => vec![format!("{other:?}")],
    }
}

/// Whether a shell tool's result says the command is still running or finished.
fn outcome(result: &SentResult) -> &'static str {
    use api::run_shell_command_result::Result as Run;
    use api::transfer_shell_command_control_to_user_result::Result as Transfer;
    use api::write_to_long_running_shell_command_result::Result as Write;
    match result {
        SentResult::RunShellCommand(api::RunShellCommandResult { result, .. }) => match result {
            Some(Run::LongRunningCommandSnapshot(_)) => "snapshot",
            Some(Run::CommandFinished(_)) => "finished",
            _ => "other",
        },
        SentResult::ReadShellCommandOutput(api::ReadShellCommandOutputResult {
            result, ..
        }) => match result {
            Some(ReadOutcome::LongRunningCommandSnapshot(_)) => "snapshot",
            Some(ReadOutcome::CommandFinished(_)) => "finished",
            _ => "other",
        },
        SentResult::WriteToLongRunningShellCommand(api::WriteToLongRunningShellCommandResult {
            result,
        }) => match result {
            Some(Write::LongRunningCommandSnapshot(_)) => "snapshot",
            Some(Write::CommandFinished(_)) => "finished",
            _ => "other",
        },
        SentResult::TransferShellCommandControlToUser(
            api::TransferShellCommandControlToUserResult { result },
        ) => match result {
            Some(Transfer::LongRunningCommandSnapshot(_)) => "snapshot",
            Some(Transfer::CommandFinished(_)) => "finished",
            _ => "other",
        },
        _ => "other",
    }
}

fn task_id(id: &str) -> TaskId {
    TaskId::new(id.to_owned())
}

fn action_id(id: &str) -> AIAgentActionId {
    AIAgentActionId::from(id.to_owned())
}

/// The task under which the client recorded the exchange whose inputs `matches` accepts.
fn task_of_exchange(
    app: &App,
    conversation_id: AIConversationId,
    matches: impl Fn(&[AIAgentInput]) -> bool,
) -> Option<TaskId> {
    with_conversation(app, conversation_id, |conversation| {
        conversation
            .all_exchanges_by_task()
            .into_iter()
            .find(|(_, exchanges)| {
                exchanges
                    .iter()
                    .any(|exchange| matches(exchange.input.as_slice()))
            })
            .map(|(task_id, _)| task_id)
    })
}

fn has_query(inputs: &[AIAgentInput], text: &str) -> bool {
    inputs
        .iter()
        .any(|input| matches!(input, AIAgentInput::UserQuery { query, .. } if query == text))
}

/// A write of one line into the command `command_id`.
fn write_line_call(tool_call_id: &str, command_id: &str, line: &str) -> Kind {
    use api::message::tool_call::write_to_long_running_shell_command::{Mode, mode};
    Kind::ToolCall(api::message::ToolCall {
        tool_call_id: tool_call_id.to_owned(),
        tool: Some(Tool::WriteToLongRunningShellCommand(
            api::message::tool_call::WriteToLongRunningShellCommand {
                input: line.as_bytes().to_vec(),
                mode: Some(Mode {
                    mode: Some(mode::Mode::Line(())),
                }),
                command_id: command_id.to_owned(),
            },
        )),
    })
}

/// How the pane is set up before the conversation starts.
#[derive(Default)]
struct Setup {
    /// Runs the conversation in the full-screen agent view, which needs the `AgentView` flag on.
    full_screen_agent_view: bool,
    /// Overrides the active profile's permission to write into a running command.
    write_to_pty: Option<WriteToPtyPermission>,
}

/// The pane's state while an agent's command runs under a CLI subtask, as a step-3 harness leaves
/// it: the command outlived its snapshot, the root holds an unanswered Subagent call, and the
/// subtask's first call has been handed to the client.
struct Monitored {
    server: ScriptedServer,
    harness: ControllerHarness,
    persistence: PersistenceLog,
    conversation_id: AIConversationId,
    terminal_model: Arc<FairMutex<TerminalModel>>,
    block_id: BlockId,
    _executed: ModelHandle<ExecutedCommands>,
}

impl Monitored {
    /// Answers the user's prompt with a command call, approves it, ties the simulated command to
    /// it, and once the client sends the command's snapshot, opens the subtask with
    /// `first_subtask_call` in the same stream.
    async fn start(
        app: &mut App,
        setup: Setup,
        first_subtask_call: impl FnOnce(&str) -> Kind,
    ) -> Self {
        let server = ScriptedServer::start();
        let harness = controller_harness(app);
        let persistence = PersistenceLog::install(app);
        register_recording_controller(app);
        let (executed_recorder, executed) = record_executed_commands(app, &harness);
        let conversation_id = new_conversation(app, &harness);
        // Once the command ends, the shell reports a working directory, and a request from a
        // session with one looks up the project's rules, which only the app registers.
        if !app.read(|ctx| ctx.has_singleton_model::<ProjectContextModel>()) {
            app.add_singleton_model(|_| ProjectContextModel::default());
        }
        if let Some(permission) = setup.write_to_pty {
            let terminal_view_id = harness.terminal_id();
            app.update(|ctx| {
                AIExecutionProfilesModel::handle(ctx).update(ctx, |profiles, ctx| {
                    let profile_id = profiles
                        .active_profile(Some(terminal_view_id), ctx)
                        .id()
                        .clone();
                    profiles.set_write_to_pty(&profile_id, &permission, ctx);
                })
            });
        }
        if setup.full_screen_agent_view {
            harness.terminal.update(app, |view, ctx| {
                view.agent_view_controller().update(ctx, |controller, ctx| {
                    controller
                        .try_enter_agent_view(
                            Some(conversation_id),
                            AgentViewEntryOrigin::ConversationSelector,
                            ctx,
                        )
                        .expect("the agent view opens")
                })
            });
        }

        harness.send_prompt_in(app, conversation_id, "start the server");
        server.answer(vec![
            init("req-1"),
            actions(vec![
                create_root(ROOT),
                add(
                    ROOT,
                    vec![
                        message("m-uq-1", ROOT, "req-1", user_query("start the server")),
                        message("m-run", ROOT, "req-1", harness_shell_call(RUN, COMMAND)),
                    ],
                ),
            ]),
            done(),
        ]);
        let run = action_id(RUN);
        settle_slowly(app, |app| {
            matches!(
                action_status(app, &harness, &run),
                Some(AIActionStatus::Blocked)
            )
        })
        .await;
        approve(app, &harness, conversation_id, &run);
        settle_slowly(app, |_| !executed.lock().unwrap().is_empty()).await;
        let terminal_model = harness.terminal.read(app, |view, _| view.model.clone());
        let block_id = {
            let mut model = terminal_model.lock();
            model.simulate_long_running_block(COMMAND, "listening on 3000");
            model
                .block_list_mut()
                .active_block_mut()
                .set_agent_interaction_mode_for_requested_command(
                    run.clone(),
                    None,
                    conversation_id,
                );
            model.active_block_id().clone()
        };

        let snapshot = server.request(app, 1).await;
        assert_eq!(
            sent_inputs(&snapshot),
            [format!("tool_result:{RUN}:snapshot")]
        );
        let command_id = block_id.to_string();
        server.answer(vec![
            init("req-2"),
            actions(vec![
                add(
                    ROOT,
                    vec![
                        message(
                            "m-result-1",
                            ROOT,
                            "req-2",
                            shell_snapshot(RUN, COMMAND, &command_id),
                        ),
                        message(
                            "m-sub-call",
                            ROOT,
                            "req-2",
                            cli_subagent_call(SUBAGENT_CALL, CLI, &command_id),
                        ),
                    ],
                ),
                create_subtask(CLI, ROOT),
                add(
                    CLI,
                    vec![message(
                        "m-cli-1",
                        CLI,
                        "req-2",
                        first_subtask_call(&command_id),
                    )],
                ),
            ]),
            done(),
        ]);
        settle_slowly(app, |_| {
            terminal_model
                .lock()
                .block_list()
                .active_block()
                .cli_subagent_task_id()
                == Some(&task_id(CLI))
        })
        .await;
        Self {
            server,
            harness,
            persistence,
            conversation_id,
            terminal_model,
            block_id,
            _executed: executed_recorder,
        }
    }

    /// A monitored command whose subtask waits on a read until the command finishes.
    async fn reading(app: &mut App) -> Self {
        Self::reading_in(app, Setup::default()).await
    }

    async fn reading_in(app: &mut App, setup: Setup) -> Self {
        let monitored = Self::start(app, setup, |command_id| read_call(READ, command_id)).await;
        monitored
            .wait_for_status(app, READ, AIActionStatus::RunningAsync)
            .await;
        monitored
    }

    async fn wait_for_status(&self, app: &mut App, id: &str, status: AIActionStatus) {
        let id = action_id(id);
        settle_slowly(app, |app| {
            action_status(app, &self.harness, &id)
                .is_some_and(|current| discriminant(&current) == discriminant(&status))
        })
        .await;
    }

    async fn result_of(&self, app: &mut App, id: &str) -> AIAgentActionResultType {
        let id = action_id(id);
        settle_slowly(app, |app| action_result(app, &self.harness, &id).is_some()).await;
        action_result(app, &self.harness, &id)
            .expect("the action ended")
            .result
            .clone()
    }

    /// What the pane's "take control" and "give control back to agent" affordances dispatch.
    fn toggle_control(&self, app: &mut App) {
        self.harness.terminal.update(app, |view, ctx| {
            view.handle_action(&TerminalAction::ToggleLongRunningCommandControl, ctx)
        });
    }

    /// What the Stop button and ⌃C dispatch.
    fn stop(&self, app: &mut App) {
        self.harness.terminal.update(app, |view, ctx| {
            view.handle_action(&TerminalAction::CtrlC, ctx)
        });
    }

    fn control_state(&self) -> Option<LongRunningCommandControlState> {
        self.terminal_model
            .lock()
            .block_list()
            .block_with_id(&self.block_id)
            .and_then(|block| block.long_running_control_state().cloned())
    }

    /// Ends the command the way the shell reports it.
    fn finish_command(&self, app: &mut App) {
        self.terminal_model.lock().finish_block();
        report_precmd(app, &self.harness);
    }

    fn status(&self, app: &App) -> Option<ConversationStatus> {
        conversation_status(app, self.conversation_id)
    }
}

/// Waits long enough for any request the client would send on its own to reach the server.
async fn let_requests_arrive(app: &mut App) {
    Timer::after(Duration::from_millis(500)).await;
    let_background_work_settle(app).await;
}

/// Taking control from the agent cancels the subtask's waiting read without sending its result or
/// any request; the conversation stays in progress for the hand-back.
#[test]
fn taking_over_cancels_the_subtask_read_and_sends_nothing() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let (_recorder, statuses) = record_statuses(&mut app, monitored.conversation_id);

        monitored.toggle_control(&mut app);

        assert_eq!(
            monitored.result_of(&mut app, READ).await,
            AIAgentActionResultType::ReadShellCommandOutput(
                ReadShellCommandOutputResult::Cancelled
            )
        );
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 2, "nothing is sent");
        assert_eq!(monitored.status(&app), Some(ConversationStatus::InProgress));
        assert!(
            !statuses
                .lock()
                .unwrap()
                .contains(&ConversationStatus::Cancelled)
        );
        assert_eq!(
            monitored.control_state(),
            Some(LongRunningCommandControlState::User {
                reason: UserTakeOverReason::Manual
            })
        );
        assert!(
            monitored
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_executing(),
            "the command keeps running"
        );
        assert_eq!(
            next_request_task_ids(&app, monitored.conversation_id),
            vec![CLI, ROOT]
        );
        assert_eq!(
            lines(&next_request_task(&app, monitored.conversation_id, CLI)),
            vec![format!("tool_call:{READ}")],
            "the read stays without a result"
        );
    });
}

/// Handing control back sends `ResumeConversation` with the open subtask, whose read is still
/// unanswered, and records the turn under the subtask.
#[test]
fn handing_back_resumes_with_the_subtask_and_its_unanswered_read() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        monitored.toggle_control(&mut app);
        monitored.result_of(&mut app, READ).await;

        monitored.toggle_control(&mut app);

        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_task_ids(&resume), [CLI, ROOT]);
        assert_eq!(
            lines(&sent_task(&resume, CLI)),
            [format!("tool_call:{READ}")]
        );
        assert_eq!(
            task_of_exchange(&app, monitored.conversation_id, |inputs| inputs
                .iter()
                .any(|input| matches!(input, AIAgentInput::ResumeConversation { .. }))),
            Some(task_id(CLI))
        );
        assert_eq!(
            monitored.control_state(),
            Some(LongRunningCommandControlState::Agent {
                is_blocked: false,
                should_hide_responses: false
            })
        );
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3, "one request");
    });
}

/// When the command ends while the user holds control after taking it over, the client resumes the
/// conversation on its own, and records that turn under the root because the agent is no longer in
/// control.
#[test]
fn the_command_ending_after_a_take_over_resumes_in_the_root_with_the_subtask_open() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        monitored.toggle_control(&mut app);
        monitored.result_of(&mut app, READ).await;

        monitored.finish_command(&mut app);

        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_task_ids(&resume), [CLI, ROOT]);
        assert_eq!(
            lines(&sent_task(&resume, CLI)),
            [format!("tool_call:{READ}")]
        );
        assert_eq!(
            task_of_exchange(&app, monitored.conversation_id, |inputs| inputs
                .iter()
                .any(|input| matches!(input, AIAgentInput::ResumeConversation { .. }))),
            Some(task_id(ROOT))
        );
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3, "one request");
    });
}

/// A prompt typed while the subtask's read waits ends the wait and goes out as a plain query, which
/// the client records under the subtask.
#[test]
fn a_prompt_while_the_subtask_reads_is_a_plain_query_under_the_subtask() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;

        monitored
            .harness
            .send_prompt_in(&mut app, monitored.conversation_id, "what is it doing");

        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&prompt), ["user_query:what is it doing"]);
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(
            lines(&sent_task(&prompt, CLI)),
            [format!("tool_call:{READ}")],
            "the cancelled read is not answered"
        );
        assert_eq!(
            task_of_exchange(&app, monitored.conversation_id, |inputs| has_query(
                inputs,
                "what is it doing"
            )),
            Some(task_id(CLI))
        );
        assert_eq!(
            monitored.result_of(&mut app, READ).await,
            AIAgentActionResultType::ReadShellCommandOutput(
                ReadShellCommandOutputResult::Cancelled
            )
        );
        assert!(
            monitored
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_agent_in_control(),
            "the agent keeps control"
        );
    });
}

/// Offline, where the fork keeps prompts from becoming questions about a running command, a
/// prompt while the subtask reads is the same plain query under the subtask.
#[test]
fn offline_a_prompt_while_the_subtask_reads_is_still_a_plain_query_under_the_subtask() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let _offline = override_offline_on_all_threads(true);

        monitored
            .harness
            .send_prompt_in(&mut app, monitored.conversation_id, "what is it doing");

        settle_slowly(&mut app, |app| {
            task_of_exchange(app, monitored.conversation_id, |inputs| {
                has_query(inputs, "what is it doing")
            })
            .is_some()
        })
        .await;
        let recorded = with_conversation(&app, monitored.conversation_id, |conversation| {
            conversation
                .all_exchanges()
                .into_iter()
                .flat_map(|exchange| exchange.input.clone())
                .find(|input| matches!(input, AIAgentInput::UserQuery { query, .. } if query == "what is it doing"))
                .expect("the prompt is recorded")
        });
        assert!(
            matches!(
                &recorded,
                AIAgentInput::UserQuery {
                    running_command: None,
                    ..
                }
            ),
            "{recorded:?}"
        );
        assert_eq!(
            task_of_exchange(&app, monitored.conversation_id, |inputs| has_query(
                inputs,
                "what is it doing"
            )),
            Some(task_id(CLI))
        );
    });
}

/// One line per exchange, in task order: the task, what the exchange sent, and how it ended.
fn exchange_lines(conversation: &AIConversation) -> Vec<String> {
    conversation
        .all_exchanges_by_task()
        .into_iter()
        .flat_map(|(task_id, exchanges)| {
            exchanges.into_iter().map(move |exchange| {
                let inputs = exchange
                    .input
                    .iter()
                    .map(|input| match input {
                        AIAgentInput::UserQuery { query, .. } => format!("user_query:{query}"),
                        AIAgentInput::ActionResult { result, .. } => {
                            format!("result:{}", result.id)
                        }
                        AIAgentInput::ResumeConversation { .. } => "resume".to_owned(),
                        _ => "other".to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let ended = match &exchange.output_status {
                    AIAgentOutputStatus::Streaming { .. } => "streaming",
                    AIAgentOutputStatus::Finished {
                        finished_output: FinishedAIAgentOutput::Success { .. },
                    } => "success",
                    AIAgentOutputStatus::Finished {
                        finished_output: FinishedAIAgentOutput::Cancelled { .. },
                    } => "cancelled",
                    AIAgentOutputStatus::Finished {
                        finished_output: FinishedAIAgentOutput::Error { .. },
                    } => "error",
                };
                format!("{task_id}:[{inputs}]:{ended}")
            })
        })
        .collect()
}

fn ai_block_count(app: &App, harness: &ControllerHarness) -> usize {
    harness
        .terminal
        .read(app, |view, _| view.rich_content_view_count_for_test())
}

/// Each task's id and history lines, by id: the restored and the live conversation list tasks in
/// different orders.
fn task_lines(tasks: Vec<api::Task>) -> Vec<(String, Vec<String>)> {
    let mut lines_by_task = tasks
        .iter()
        .map(|task| (task.id.clone(), lines(task)))
        .collect::<Vec<_>>();
    lines_by_task.sort();
    lines_by_task
}

/// Sends a prompt while the subtask reads, then answers it with the prompt written back to
/// `echo_task` and a line of text in the subtask. Also returns the number of AI blocks before and
/// after the answer.
async fn prompt_written_back_to(app: &mut App, echo_task: &str) -> (Monitored, usize, usize) {
    let monitored = Monitored::reading(app).await;
    monitored
        .harness
        .send_prompt_in(app, monitored.conversation_id, "what is it doing");
    monitored.server.request(app, 2).await;
    let blocks_before = ai_block_count(app, &monitored.harness);
    monitored.server.answer(vec![
        init("req-3"),
        actions(vec![
            add(
                echo_task,
                vec![message(
                    "m-uq-3",
                    echo_task,
                    "req-3",
                    user_query("what is it doing"),
                )],
            ),
            add(
                CLI,
                vec![message("m-cli-3", CLI, "req-3", output("It is serving."))],
            ),
        ]),
        done(),
    ]);
    settle_slowly(app, |app| {
        monitored.status(app) != Some(ConversationStatus::InProgress)
    })
    .await;
    let blocks_after = ai_block_count(app, &monitored.harness);
    (monitored, blocks_before, blocks_after)
}

/// Writing the prompt back to the subtask keeps it where the client recorded it: once, in the
/// subtask, live, in the next request and after a restore.
#[test]
fn a_prompt_written_back_to_the_subtask_stays_in_the_subtask() {
    App::test((), |mut app| async move {
        let (mut monitored, blocks_before, blocks_after) =
            prompt_written_back_to(&mut app, CLI).await;
        let conversation_id = monitored.conversation_id;
        assert_eq!(
            (blocks_before, blocks_after),
            (1, 1),
            "the answer adds no AI block"
        );

        assert_eq!(
            lines(&next_request_task(&app, conversation_id, CLI)),
            [
                format!("tool_call:{READ}"),
                "user_query:what is it doing".to_owned(),
                "output:It is serving.".to_owned()
            ]
        );
        assert!(
            !lines(&next_request_task(&app, conversation_id, ROOT))
                .contains(&"user_query:what is it doing".to_owned())
        );
        let live = with_conversation(&app, conversation_id, exchange_lines);
        let restored = restore(
            monitored
                .persistence
                .latest(&mut app, conversation_id)
                .await,
        );
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id))
        );
        assert_eq!(
            live,
            [
                "root-1:[user_query:start the server]:success",
                "root-1:[result:call-1]:success",
                "cli-1:[]:success",
                "cli-1:[user_query:what is it doing]:success",
            ]
        );
        assert_eq!(
            exchange_lines(&restored),
            [
                "root-1:[user_query:start the server]:success",
                "root-1:[result:call-1]:cancelled",
                "cli-1:[]:success",
                "cli-1:[user_query:what is it doing]:success",
            ],
            "the turn holding the unanswered Subagent call restores as cancelled"
        );
    });
}

/// Writing the prompt back to the root instead puts it in the root's history while the client keeps
/// it as the input of the subtask's exchange; the root's new exchange opens a second AI block, and a
/// restore moves the prompt to that exchange, marked cancelled.
#[test]
fn a_prompt_written_back_to_the_root_opens_a_second_block_and_moves_to_the_root_on_restore() {
    App::test((), |mut app| async move {
        let (mut monitored, blocks_before, blocks_after) =
            prompt_written_back_to(&mut app, ROOT).await;
        let conversation_id = monitored.conversation_id;
        assert_eq!(
            (blocks_before, blocks_after),
            (1, 2),
            "the prompt written back to the root opens a second AI block"
        );

        assert_eq!(
            lines(&next_request_task(&app, conversation_id, CLI)),
            [
                format!("tool_call:{READ}"),
                "output:It is serving.".to_owned()
            ]
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT))
                .last()
                .map(String::as_str),
            Some("user_query:what is it doing")
        );
        let live = with_conversation(&app, conversation_id, exchange_lines);
        let restored = restore(
            monitored
                .persistence
                .latest(&mut app, conversation_id)
                .await,
        );
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id))
        );
        assert_eq!(
            live,
            [
                "root-1:[user_query:start the server]:success",
                "root-1:[result:call-1]:success",
                "cli-1:[]:success",
                "cli-1:[user_query:what is it doing]:success",
                "root-1:[]:success",
            ],
            "the written-back prompt opens a root exchange with no input of its own"
        );
        assert_eq!(
            exchange_lines(&restored),
            [
                "root-1:[user_query:start the server]:success",
                "root-1:[result:call-1]:success",
                "cli-1:[]:success",
                "cli-1:[]:success",
                "root-1:[user_query:what is it doing]:cancelled",
            ],
            "restored, the prompt becomes the root exchange's input, and that turn is cancelled"
        );
    });
}

const TRANSFER: &str = "call-2";

/// A monitored command whose subtask transferred control to the user, approved.
async fn transferred(app: &mut App) -> Monitored {
    let monitored = Monitored::start(app, Setup::default(), |_| hand_back_call(TRANSFER)).await;
    monitored
        .wait_for_status(app, TRANSFER, AIActionStatus::Blocked)
        .await;
    approve(
        app,
        &monitored.harness,
        monitored.conversation_id,
        &action_id(TRANSFER),
    );
    settle_slowly(app, |_| {
        matches!(
            monitored.control_state(),
            Some(LongRunningCommandControlState::User {
                reason: UserTakeOverReason::TransferFromAgent { .. }
            })
        )
    })
    .await;
    monitored
}

/// After the agent transferred control and the user hands it back, the client sends
/// `ResumeConversation` with the transfer still unanswered in the subtask. The transfer finishes
/// with a snapshot at the same moment, but its result is not sent when the resume's stream ends;
/// it goes out with the next prompt.
#[test]
fn handing_back_after_a_transfer_resumes_and_holds_back_the_transfer_result() {
    App::test((), |mut app| async move {
        let monitored = transferred(&mut app).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 2, "the transfer waits");

        monitored.toggle_control(&mut app);

        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_task_ids(&resume), [CLI, ROOT]);
        assert_eq!(
            lines(&sent_task(&resume, CLI)),
            [format!("tool_call:{TRANSFER}")]
        );
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3);
        assert!(matches!(
            action_status(&app, &monitored.harness, &action_id(TRANSFER)),
            Some(AIActionStatus::Finished(_))
        ));
        assert!(matches!(
            monitored.result_of(&mut app, TRANSFER).await,
            AIAgentActionResultType::TransferShellCommandControlToUser(
                TransferShellCommandControlToUserResult::Snapshot { .. }
            )
        ));

        monitored
            .server
            .answer(vec![init("req-3"), actions(vec![]), done()]);
        let_requests_arrive(&mut app).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.inputs_from(3), Vec::<Vec<String>>::new());
        assert_eq!(monitored.status(&app), Some(ConversationStatus::Success));

        monitored
            .harness
            .send_prompt_in(&mut app, monitored.conversation_id, "did it work?");
        let prompt = monitored.server.request(&mut app, 3).await;
        assert_eq!(
            sent_inputs(&prompt),
            [
                format!("tool_result:{TRANSFER}:snapshot"),
                "user_query:did it work?".to_owned()
            ],
            "the transfer's result rides along with the next prompt"
        );
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(
            task_of_exchange(&app, monitored.conversation_id, |inputs| has_query(
                inputs,
                "did it work?"
            )),
            Some(task_id(CLI))
        );
    });
}

/// Every panic in the process while it is installed. A debug assertion on a path whose panic is
/// caught before it reaches the test leaves only this trace.
struct PanicLog(Arc<Mutex<Vec<String>>>);

impl PanicLog {
    fn install() -> Self {
        let panics = Arc::new(Mutex::new(Vec::new()));
        let recorded = panics.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            recorded.lock().unwrap().push(info.to_string());
            previous(info);
        }));
        Self(panics)
    }

    /// The panics of the controller's assertion that a conversation has one request in flight.
    fn in_flight_assertions(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|panic| panic.contains("there is an in-flight request"))
            .cloned()
            .collect()
    }
}

impl Drop for PanicLog {
    fn drop(&mut self) {
        // The hook cannot be changed from a panicking thread; the failing test ends the process.
        if !std::thread::panicking() {
            drop(std::panic::take_hook());
        }
    }
}

/// The inputs of the first request after a command ended under the user's control after a
/// transfer, and of every request after it. The first is answered only once the transfer has its
/// result.
async fn after_the_transfer_ended(
    monitored: &Monitored,
    app: &mut App,
) -> (Vec<String>, Vec<Vec<String>>) {
    let first = monitored.server.request(app, 2).await;
    assert!(matches!(
        monitored.result_of(app, TRANSFER).await,
        AIAgentActionResultType::TransferShellCommandControlToUser(
            TransferShellCommandControlToUserResult::CommandFinished { .. }
        )
    ));
    monitored
        .server
        .answer(vec![init("req-3"), actions(vec![]), done()]);
    let_requests_arrive(app).await;
    let_requests_arrive(app).await;
    (sent_inputs(&first), monitored.server.inputs_from(3))
}

/// When the command exits while the user holds control after a transfer, the transfer's result and
/// the client's resume race, and one request tells the agent. In this test the transfer learns of
/// the exit first and usually wins; the resume is then not sent while the transfer's request is in
/// flight. When the resume wins, the test goes as in the app's order. The in-flight assertion never
/// fires.
#[test]
fn the_command_exiting_under_user_control_after_a_transfer() {
    App::test((), |mut app| async move {
        let monitored = transferred(&mut app).await;
        let panics = PanicLog::install();
        let transfer_finished = format!("tool_result:{TRANSFER}:finished");

        monitored.finish_command(&mut app);

        let (told, followed) = after_the_transfer_ended(&monitored, &mut app).await;
        assert!(
            told == [transfer_finished] || told == ["resume_conversation"],
            "{told:?}"
        );
        assert_eq!(followed, Vec::<Vec<String>>::new());
        assert_eq!(panics.in_flight_assertions(), Vec::<String>::new());
        assert_eq!(monitored.status(&app), Some(ConversationStatus::Success));
    });
}

/// The terminal reports a command's end before the prompt that follows it, and the transfer learns
/// of the end only from that prompt, so in the app the client's resume goes out first. The
/// transfer's result, ready while the resume's request is in flight, does not follow once that
/// request ends. The in-flight assertion never fires.
#[test]
fn in_the_apps_order_the_transfers_result_does_not_follow_the_resume() {
    App::test((), |mut app| async move {
        let monitored = transferred(&mut app).await;
        let panics = PanicLog::install();

        monitored.terminal_model.lock().finish_block();

        assert_eq!(
            after_the_transfer_ended(&monitored, &mut app).await,
            (
                vec!["resume_conversation".to_owned()],
                Vec::<Vec<String>>::new(),
            )
        );
        assert_eq!(panics.in_flight_assertions(), Vec::<String>::new());
        assert_eq!(monitored.status(&app), Some(ConversationStatus::Success));
    });
}

/// A prompt typed while the user holds control after a transfer withdraws the transfer: the prompt
/// goes out alone, and the command ending later resumes the conversation without a result for the
/// transfer, then or afterwards.
#[test]
fn a_prompt_under_user_control_after_a_transfer_withdraws_the_transfer_for_good() {
    App::test((), |mut app| async move {
        let monitored = transferred(&mut app).await;

        monitored
            .harness
            .send_prompt_in(&mut app, monitored.conversation_id, "which password?");

        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&prompt), ["user_query:which password?"]);
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(
            task_of_exchange(&app, monitored.conversation_id, |inputs| has_query(
                inputs,
                "which password?"
            )),
            Some(task_id(CLI))
        );
        assert_eq!(
            monitored.result_of(&mut app, TRANSFER).await,
            AIAgentActionResultType::TransferShellCommandControlToUser(
                TransferShellCommandControlToUserResult::Cancelled
            )
        );
        monitored
            .server
            .answer(vec![init("req-3"), actions(vec![]), done()]);
        let_requests_arrive(&mut app).await;
        assert!(
            matches!(
                monitored.control_state(),
                Some(LongRunningCommandControlState::User { .. })
            ),
            "the user keeps control: {:?}",
            monitored.control_state()
        );

        monitored.finish_command(&mut app);

        let resume = monitored.server.request(&mut app, 3).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_task_ids(&resume), [CLI, ROOT]);
        monitored
            .server
            .answer(vec![init("req-4"), actions(vec![]), done()]);
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.inputs_from(4), Vec::<Vec<String>>::new());
    });
}

/// The command ending on its own while the subtask's read waits sends the read's result as a call
/// result the client records under the subtask.
#[test]
fn the_command_ending_while_the_subtask_reads_sends_the_read_result() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;

        monitored.finish_command(&mut app);

        let finished = monitored.server.request(&mut app, 2).await;
        assert_eq!(
            sent_inputs(&finished),
            [format!("tool_result:{READ}:finished")]
        );
        assert_eq!(sent_task_ids(&finished), [CLI, ROOT]);
        assert_eq!(
            task_of_exchange(&app, monitored.conversation_id, |inputs| {
                inputs
                .iter()
                .any(|input| matches!(input, AIAgentInput::ActionResult { result, .. } if result.id == action_id(READ)))
            }),
            Some(task_id(CLI))
        );
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3, "and nothing else");
    });
}

/// The same in the full-screen agent view, where Sublight runs its conversations.
#[test]
fn in_the_agent_view_the_command_ending_while_the_subtask_reads_sends_the_read_result() {
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let monitored = Monitored::reading_in(
            &mut app,
            Setup {
                full_screen_agent_view: true,
                ..Setup::default()
            },
        )
        .await;

        monitored.finish_command(&mut app);

        let finished = monitored.server.request(&mut app, 2).await;
        assert_eq!(
            sent_inputs(&finished),
            [format!("tool_result:{READ}:finished")]
        );
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3);
    });
}

/// In the inline agent view, the command's completion cancels the conversation's progress as a
/// success before the read's result goes out: the read ends cancelled, nothing reaches the harness,
/// and the Subagent call stays unanswered.
#[test]
fn in_the_inline_agent_view_the_command_ending_while_the_subtask_reads() {
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let monitored = Monitored::reading(&mut app).await;
        let conversation_id = monitored.conversation_id;
        monitored.harness.terminal.update(&mut app, |view, ctx| {
            view.agent_view_controller().update(ctx, |controller, ctx| {
                controller
                    .try_enter_inline_agent_view(
                        Some(conversation_id),
                        AgentViewEntryOrigin::LongRunningCommand,
                        ctx,
                    )
                    .expect("the inline agent view opens")
            })
        });

        monitored.finish_command(&mut app);

        let read = monitored.result_of(&mut app, READ).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(
            read,
            AIAgentActionResultType::ReadShellCommandOutput(
                ReadShellCommandOutputResult::Cancelled
            ),
            "the inline view's cancellation comes first"
        );
        assert_eq!(
            monitored.server.inputs_from(2),
            Vec::<Vec<String>>::new(),
            "nothing reaches the harness"
        );
        assert_eq!(monitored.status(&app), Some(ConversationStatus::Success));
        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(
                conversation.is_subagent_task_finished(&task_id(CLI)).ok(),
                Some(false),
                "the Subagent call stays unanswered"
            );
        });
    });
}

fn in_inline_agent_view(app: &App, monitored: &Monitored) -> bool {
    monitored.harness.terminal.read(app, |view, ctx| {
        view.agent_view_controller().as_ref(ctx).is_inline()
    })
}

/// With the agent view on, handing control back outside the full-screen agent view opens the
/// inline one, so when the command then ends under a new read, that read is cancelled as well.
#[test]
fn with_the_agent_view_on_a_hand_back_opens_the_inline_view_where_the_command_ending_sends_nothing()
{
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let monitored = Monitored::reading(&mut app).await;
        assert!(!in_inline_agent_view(&app, &monitored));
        monitored.toggle_control(&mut app);
        monitored.result_of(&mut app, READ).await;

        monitored.toggle_control(&mut app);

        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert!(in_inline_agent_view(&app, &monitored));
        let command_id = monitored.block_id.to_string();
        monitored.server.answer(vec![
            init("req-3"),
            actions(vec![add(
                CLI,
                vec![message(
                    "m-read-2",
                    CLI,
                    "req-3",
                    read_call("read-2", &command_id),
                )],
            )]),
            done(),
        ]);
        monitored
            .wait_for_status(&mut app, "read-2", AIActionStatus::RunningAsync)
            .await;

        monitored.finish_command(&mut app);

        let read = monitored.result_of(&mut app, "read-2").await;
        let_requests_arrive(&mut app).await;
        assert_eq!(
            read,
            AIAgentActionResultType::ReadShellCommandOutput(
                ReadShellCommandOutputResult::Cancelled
            )
        );
        assert_eq!(monitored.server.inputs_from(3), Vec::<Vec<String>>::new());
        assert_eq!(monitored.status(&app), Some(ConversationStatus::Success));
    });
}

/// The answer to the read's final result the way the step-3 harness closes a subtask, in one stream:
/// the result into the subtask, the Subagent call's result into the root, then text in the root.
fn closing_answer(monitored: &Monitored) -> Vec<ResponseEvent> {
    vec![
        init("req-3"),
        actions(vec![
            add(
                CLI,
                vec![message(
                    "m-read-result",
                    CLI,
                    "req-3",
                    read_result(
                        READ,
                        ReadOutcome::CommandFinished(api::ShellCommandFinished {
                            output: "listening on 3000".to_owned(),
                            exit_code: 0,
                            command_id: monitored.block_id.to_string(),
                            start_ts: None,
                            finish_ts: None,
                        }),
                    ),
                )],
            ),
            add(
                ROOT,
                vec![message(
                    "m-sub-result",
                    ROOT,
                    "req-3",
                    subagent_result(SUBAGENT_CALL),
                )],
            ),
            add(
                ROOT,
                vec![message(
                    "m-out-3",
                    ROOT,
                    "req-3",
                    output("The server stopped."),
                )],
            ),
        ]),
        done(),
    ]
}

/// A monitored command that ended, after the scripted harness closed its subtask.
async fn closed(app: &mut App) -> Monitored {
    let monitored = Monitored::reading(app).await;
    monitored.finish_command(app);
    monitored.server.request(app, 2).await;
    monitored.server.answer(closing_answer(&monitored));
    settle_slowly(app, |app| {
        monitored.status(app) == Some(ConversationStatus::Success)
    })
    .await;
    monitored
}

#[test]
fn closing_the_subtask_and_answering_in_the_root_in_one_stream_leaves_only_the_root() {
    App::test((), |mut app| async move {
        let mut monitored = closed(&mut app).await;
        let conversation_id = monitored.conversation_id;

        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(
                conversation.is_subagent_task_finished(&task_id(CLI)).ok(),
                Some(true)
            );
            assert!(!conversation.has_active_subagent());
        });
        assert_eq!(next_request_task_ids(&app, conversation_id), [ROOT]);
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            [
                "user_query:start the server".to_owned(),
                format!("tool_call:{RUN}"),
                format!("tool_result:{RUN}"),
                format!("tool_call:{SUBAGENT_CALL}"),
                format!("tool_result:{SUBAGENT_CALL}"),
                "output:The server stopped.".to_owned(),
            ]
        );
        let live = with_conversation(&app, conversation_id, exchange_lines);
        let restored = restore(
            monitored
                .persistence
                .latest(&mut app, conversation_id)
                .await,
        );
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id))
        );
        let expected = [
            "root-1:[user_query:start the server]:success",
            "root-1:[result:call-1]:success",
            "cli-1:[]:success",
            "cli-1:[result:read-1]:success",
            "root-1:[]:success",
        ];
        assert_eq!(
            live, expected,
            "the closing stream's root messages form an exchange of their own, with no input"
        );
        assert_eq!(exchange_lines(&restored), expected);
    });
}

/// The first Stop takes control with auto-resume; the second stops the conversation and sends ⌃C.
/// The Subagent call stays unanswered, so the next prompt still carries the open subtask.
#[test]
fn stopping_twice_leaves_the_subagent_call_unanswered_and_the_next_prompt_carries_the_subtask() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let conversation_id = monitored.conversation_id;

        monitored.stop(&mut app);
        assert_eq!(
            monitored.result_of(&mut app, READ).await,
            AIAgentActionResultType::ReadShellCommandOutput(
                ReadShellCommandOutputResult::Cancelled
            )
        );
        assert_eq!(
            monitored.control_state(),
            Some(LongRunningCommandControlState::User {
                reason: UserTakeOverReason::Stop {
                    should_auto_resume: true
                }
            })
        );
        assert_eq!(monitored.status(&app), Some(ConversationStatus::InProgress));

        monitored.stop(&mut app);
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.status(&app), Some(ConversationStatus::Cancelled));
        assert_eq!(
            monitored.control_state(),
            Some(LongRunningCommandControlState::User {
                reason: UserTakeOverReason::Stop {
                    should_auto_resume: false
                }
            })
        );
        assert_eq!(monitored.server.request_count(), 2, "nothing is sent");
        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(
                conversation.is_subagent_task_finished(&task_id(CLI)).ok(),
                Some(false)
            );
        });

        // ⌃C ends the command.
        monitored.finish_command(&mut app);
        let_requests_arrive(&mut app).await;
        assert_eq!(
            monitored.server.request_count(),
            2,
            "no resume after the teardown"
        );

        monitored
            .harness
            .send_prompt_in(&mut app, conversation_id, "is it stopped?");
        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&prompt), ["user_query:is it stopped?"]);
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(
            lines(&sent_task(&prompt, CLI)),
            [format!("tool_call:{READ}")],
            "the same request as a prompt that belongs to the subtask"
        );
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(
                inputs,
                "is it stopped?"
            )),
            Some(task_id(ROOT))
        );
    });
}

/// A command that ignores ⌃C keeps running after the second Stop; a prompt then goes to the
/// subtask, since the block still counts as monitored.
#[test]
fn after_two_stops_a_prompt_while_the_command_still_runs() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let conversation_id = monitored.conversation_id;
        monitored.stop(&mut app);
        monitored.result_of(&mut app, READ).await;
        monitored.stop(&mut app);
        let_requests_arrive(&mut app).await;

        monitored
            .harness
            .send_prompt_in(&mut app, conversation_id, "is it stopped?");
        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&prompt), ["user_query:is it stopped?"]);
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(
                inputs,
                "is it stopped?"
            )),
            Some(task_id(CLI))
        );
    });
}

/// Restoring a conversation persisted while its subtask was open: what it holds, what the next
/// prompt sends, and which exchanges a second restore marks cancelled.
#[test]
fn restoring_while_the_subtask_is_open() {
    let persisted = Arc::new(Mutex::new(None));
    let saved = persisted.clone();
    App::test((), |mut app| async move {
        let mut monitored = Monitored::reading(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let snapshot = monitored
            .persistence
            .latest(&mut app, conversation_id)
            .await;
        let restored = restore(snapshot.clone());
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id))
        );
        let cli = restored
            .get_task(&task_id(CLI))
            .expect("the subtask restores");
        assert!(cli.is_cli_subagent());
        assert_eq!(
            cli.cli_subagent_block_id(),
            Some(monitored.block_id.clone())
        );
        assert_eq!(
            restored.is_subagent_task_finished(&task_id(CLI)).ok(),
            Some(false)
        );
        assert!(restored.has_active_subagent());
        assert_eq!(
            exchange_lines(&restored),
            [
                "root-1:[user_query:start the server]:success",
                "root-1:[result:call-1]:cancelled",
                "cli-1:[]:cancelled",
            ],
            "the turns that opened the subtask and its read restore as cancelled"
        );
        *saved.lock().unwrap() = Some((conversation_id, snapshot));
    });

    let (conversation_id, snapshot) = persisted.lock().unwrap().take().expect("persisted");
    App::test((), |mut app| async move {
        let server = ScriptedServer::start();
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let terminal_id = harness.terminal_id();
        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.restore_conversations(terminal_id, vec![restore(snapshot)], ctx)
            })
        });

        harness.send_prompt_in(&mut app, conversation_id, "is it still running?");
        let prompt = server.request(&mut app, 0).await;
        assert_eq!(sent_inputs(&prompt), ["user_query:is it still running?"]);
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(
            lines(&sent_task(&prompt, CLI)),
            [format!("tool_call:{READ}")]
        );
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(
                inputs,
                "is it still running?"
            )),
            Some(task_id(ROOT))
        );
        server.answer(vec![
            init("req-4"),
            actions(vec![add(
                ROOT,
                vec![
                    message("m-uq-4", ROOT, "req-4", user_query("is it still running?")),
                    message(
                        "m-out-4",
                        ROOT,
                        "req-4",
                        output("It was stopped by the restart."),
                    ),
                ],
            )]),
            done(),
        ]);
        settle_slowly(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        let restored_again = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            exchange_lines(&restored_again),
            [
                "root-1:[user_query:start the server]:success",
                "root-1:[result:call-1]:success",
                "cli-1:[]:cancelled",
                "root-1:[user_query:is it still running?]:success",
            ],
            "after a turn, only the subtask's read stays cancelled"
        );
    });
}

/// A monitored command with a prompt queued behind it, the way the input queues one while the agent
/// controls its command, after the command ended and the client sent the read's final result.
async fn queued_behind_the_command(app: &mut App) -> Monitored {
    let monitored = Monitored::reading(app).await;
    let conversation_id = monitored.conversation_id;
    assert!(app.read(|ctx| is_lrc_auto_queue_active(
        monitored.terminal_model.lock().block_list().active_block(),
        conversation_id,
        ctx
    )));
    app.update(|ctx| {
        QueuedQueryModel::handle(ctx).update(ctx, |queue, ctx| {
            queue.append(
                conversation_id,
                QueuedQuery::new(
                    "then run the tests".to_owned(),
                    QueuedQueryOrigin::LrcAutoQueue,
                ),
                ctx,
            )
        })
    });

    monitored.finish_command(app);
    let finished = monitored.server.request(app, 2).await;
    assert_eq!(
        sent_inputs(&finished),
        [format!("tool_result:{READ}:finished")],
        "the queued prompt does not ride along"
    );
    let_requests_arrive(app).await;
    assert_eq!(monitored.server.request_count(), 3);
    monitored
}

fn queue_len(app: &App, conversation_id: AIConversationId) -> usize {
    app.read(|ctx| QueuedQueryModel::as_ref(ctx).queue(conversation_id).len())
}

/// A prompt queued while the agent controls its command goes out once the stream that closes the
/// subtask ends, as a plain query in the root.
#[test]
fn a_prompt_queued_while_the_command_runs_goes_out_after_the_subtask_closes() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let monitored = queued_behind_the_command(&mut app).await;
        let conversation_id = monitored.conversation_id;

        monitored.server.answer(closing_answer(&monitored));

        let queued = monitored.server.request(&mut app, 3).await;
        assert_eq!(sent_inputs(&queued), ["user_query:then run the tests"]);
        assert_eq!(sent_task_ids(&queued), [ROOT]);
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(
                inputs,
                "then run the tests"
            )),
            Some(task_id(ROOT))
        );
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 4);
        assert_eq!(queue_len(&app, conversation_id), 0);
    });
}

/// If the answer to the read's final result leaves the subtask open, the queued prompt stays queued.
#[test]
fn a_prompt_queued_while_the_command_runs_waits_while_the_subtask_stays_open() {
    App::test((), |mut app| async move {
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let monitored = queued_behind_the_command(&mut app).await;
        let conversation_id = monitored.conversation_id;

        monitored.server.answer(vec![
            init("req-3"),
            actions(vec![add(
                CLI,
                vec![message("m-cli-3", CLI, "req-3", output("It stopped."))],
            )]),
            done(),
        ]);
        settle_slowly(&mut app, |app| {
            monitored.status(app) != Some(ConversationStatus::InProgress)
        })
        .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(monitored.server.inputs_from(3), Vec::<Vec<String>>::new());
        assert_eq!(queue_len(&app, conversation_id), 1);
        assert_eq!(monitored.status(&app), Some(ConversationStatus::Success));
    });
}

const WRITE: &str = "write-1";

/// A write into the command in the subtask waits for approval under the default profile, which
/// asks before every write; once approved, its result is a snapshot.
#[test]
fn a_write_in_the_subtask_waits_for_approval_then_returns_a_snapshot() {
    App::test((), |mut app| async move {
        let monitored = Monitored::start(&mut app, Setup::default(), |command_id| {
            write_line_call(WRITE, command_id, "y")
        })
        .await;
        monitored
            .wait_for_status(&mut app, WRITE, AIActionStatus::Blocked)
            .await;
        Timer::after(Duration::from_millis(500)).await;
        assert!(matches!(
            action_status(&app, &monitored.harness, &action_id(WRITE)),
            Some(AIActionStatus::Blocked)
        ));
        assert!(
            monitored
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_agent_blocked()
        );

        approve(
            &mut app,
            &monitored.harness,
            monitored.conversation_id,
            &action_id(WRITE),
        );

        let written = monitored.server.request(&mut app, 2).await;
        assert_eq!(
            sent_inputs(&written),
            [format!("tool_result:{WRITE}:snapshot")]
        );
        assert_eq!(sent_task_ids(&written), [CLI, ROOT]);
    });
}

/// With the profile set to always allow writes, the write runs at once.
#[test]
fn a_write_in_the_subtask_runs_at_once_when_the_profile_always_allows_writes() {
    App::test((), |mut app| async move {
        let monitored = Monitored::start(
            &mut app,
            Setup {
                write_to_pty: Some(WriteToPtyPermission::AlwaysAllow),
                ..Setup::default()
            },
            |command_id| write_line_call(WRITE, command_id, "y"),
        )
        .await;

        let written = monitored.server.request(&mut app, 2).await;
        assert_eq!(
            sent_inputs(&written),
            [format!("tool_result:{WRITE}:snapshot")]
        );
        assert_eq!(sent_task_ids(&written), [CLI, ROOT]);
    });
}

/// Opening the subtask in the same stream that writes back the snapshot, all in one batch: the
/// subtask's read runs in the subtask and the command is monitored by it.
#[test]
fn opening_the_subtask_in_the_snapshot_answer_runs_its_read_in_the_subtask() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let read = with_conversation(&app, conversation_id, |conversation| {
            conversation
                .get_task(&task_id(CLI))
                .and_then(|task| task.exchanges().next())
                .and_then(|exchange| exchange.output_status.output())
                .and_then(|output| output.get().actions().next().cloned())
                .expect("the subtask's read")
        });
        assert_eq!(read.task_id, task_id(CLI));
        assert!(
            monitored
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_agent_in_control()
        );
        with_conversation(&app, conversation_id, |conversation| {
            let task = conversation.get_task(&task_id(CLI)).expect("the subtask");
            assert!(task.is_cli_subagent());
            assert_eq!(
                task.cli_subagent_block_id(),
                Some(monitored.block_id.clone())
            );
            assert!(conversation.has_active_subagent());
        });
        assert_eq!(next_request_task_ids(&app, conversation_id), [CLI, ROOT]);
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            [
                "user_query:start the server".to_owned(),
                format!("tool_call:{RUN}"),
                format!("tool_result:{RUN}"),
                format!("tool_call:{SUBAGENT_CALL}"),
            ]
        );
    });
}

/// After a subtask closed, the next command that outlives its snapshot opens a second subtask in
/// the same conversation.
#[test]
fn a_second_command_after_the_subtask_closed_opens_a_second_subtask() {
    App::test((), |mut app| async move {
        let monitored = closed(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let harness = &monitored.harness;
        let server = &monitored.server;

        harness.send_prompt_in(&mut app, conversation_id, "run the tests");
        let prompt = server.request(&mut app, 3).await;
        assert_eq!(sent_task_ids(&prompt), [ROOT]);
        server.answer(vec![
            init("req-4"),
            actions(vec![add(
                ROOT,
                vec![
                    message("m-uq-4", ROOT, "req-4", user_query("run the tests")),
                    message(
                        "m-run-2",
                        ROOT,
                        "req-4",
                        harness_shell_call("call-3", "npm test"),
                    ),
                ],
            )]),
            done(),
        ]);
        let run = action_id("call-3");
        settle_slowly(&mut app, |app| {
            matches!(
                action_status(app, harness, &run),
                Some(AIActionStatus::Blocked)
            )
        })
        .await;
        approve(&mut app, harness, conversation_id, &run);
        let second_block = {
            let mut model = monitored.terminal_model.lock();
            model.simulate_long_running_block("npm test", "running 12 tests");
            model
                .block_list_mut()
                .active_block_mut()
                .set_agent_interaction_mode_for_requested_command(
                    run.clone(),
                    None,
                    conversation_id,
                );
            model.active_block_id().clone()
        };
        let snapshot = server.request(&mut app, 4).await;
        assert_eq!(sent_inputs(&snapshot), ["tool_result:call-3:snapshot"]);
        let command_id = second_block.to_string();
        server.answer(vec![
            init("req-5"),
            actions(vec![
                add(
                    ROOT,
                    vec![
                        message(
                            "m-result-3",
                            ROOT,
                            "req-5",
                            shell_snapshot("call-3", "npm test", &command_id),
                        ),
                        message(
                            "m-sub-call-2",
                            ROOT,
                            "req-5",
                            cli_subagent_call("sub-call-2", "cli-2", &command_id),
                        ),
                    ],
                ),
                create_subtask("cli-2", ROOT),
                add(
                    "cli-2",
                    vec![message(
                        "m-cli-2",
                        "cli-2",
                        "req-5",
                        read_call("read-2", &command_id),
                    )],
                ),
            ]),
            done(),
        ]);
        monitored
            .wait_for_status(&mut app, "read-2", AIActionStatus::RunningAsync)
            .await;

        assert_eq!(
            monitored
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .cli_subagent_task_id()
                .cloned(),
            Some(task_id("cli-2"))
        );
        with_conversation(&app, conversation_id, |conversation| {
            let second = conversation
                .get_task(&task_id("cli-2"))
                .expect("the second subtask");
            assert!(second.is_cli_subagent());
            assert_eq!(second.cli_subagent_block_id(), Some(second_block.clone()));
            assert_eq!(
                conversation.is_subagent_task_finished(&task_id(CLI)).ok(),
                Some(true)
            );
            assert_eq!(
                conversation
                    .is_subagent_task_finished(&task_id("cli-2"))
                    .ok(),
                Some(false)
            );
        });
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            ["cli-2", ROOT]
        );
    });
}

#[path = "controller_native_harness_subtask_close_tests.rs"]
mod close_tests;

#[path = "controller_native_harness_subtask_lifecycle_tests.rs"]
mod lifecycle_tests;
