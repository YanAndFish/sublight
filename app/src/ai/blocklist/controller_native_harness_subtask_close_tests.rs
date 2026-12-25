//! Closing a CLI subtask whose command no longer runs: which part of a request tells the harness
//! whether the open subtask's command still runs, and what the client shows when the harness
//! closes the subtask in the root before it handles the input there.

use prost_types::Duration as ProtoDuration;

use super::*;

const PROMPT: &str = "is it still running?";
const ROOT_READ: &str = "read-root";
const PROBE: &str = "read-probe";

/// The agent each prompt of a request names: `primary`, `cli` or `unknown`.
fn sent_agents(request: &api::Request) -> Vec<&'static str> {
    use api::request::input::Type;
    let Some(Type::UserInputs(inputs)) = request
        .input
        .as_ref()
        .and_then(|input| input.r#type.as_ref())
    else {
        return Vec::new();
    };
    inputs
        .inputs
        .iter()
        .filter_map(|input| match &input.input {
            Some(SentInput::UserQuery(query)) => Some(query.intended_agent),
            _ => None,
        })
        .map(|agent| match api::AgentType::try_from(agent) {
            Ok(api::AgentType::Primary) => "primary",
            Ok(api::AgentType::Cli) => "cli",
            Ok(api::AgentType::Unknown) | Err(_) => "unknown",
        })
        .collect()
}

/// The commands a request's input context reports, as `<id>:running` or
/// `<id>:finished:<exit code>`, with `block_id` written as `block`.
#[allow(deprecated)]
fn sent_commands(request: &api::Request, block_id: &str) -> Vec<String> {
    request
        .input
        .as_ref()
        .and_then(|input| input.context.as_ref())
        .map(|context| {
            context
                .executed_shell_commands
                .iter()
                .map(|command| {
                    let id = if command.command_id == block_id {
                        "block"
                    } else {
                        command.command_id.as_str()
                    };
                    match command.finished_ts {
                        Some(_) => format!("{id}:finished:{}", command.exit_code),
                        None => format!("{id}:running"),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The result a request carries for the read `call`: `finished:<exit code>:<output>`,
/// `snapshot`, `error:<error>`, or `absent`.
fn sent_read(request: &api::Request, call: &str) -> String {
    use api::request::input::Type;
    let Some(Type::UserInputs(inputs)) = request
        .input
        .as_ref()
        .and_then(|input| input.r#type.as_ref())
    else {
        return "absent".to_owned();
    };
    inputs
        .inputs
        .iter()
        .find_map(|input| match &input.input {
            Some(SentInput::ToolCallResult(result)) if result.tool_call_id == call => {
                Some(match &result.result {
                    Some(SentResult::ReadShellCommandOutput(
                        api::ReadShellCommandOutputResult { result, .. },
                    )) => match result {
                        Some(ReadOutcome::CommandFinished(finished)) => {
                            format!("finished:{}:{}", finished.exit_code, finished.output)
                        }
                        Some(ReadOutcome::LongRunningCommandSnapshot(_)) => "snapshot".to_owned(),
                        Some(ReadOutcome::Error(error)) => format!("error:{error:?}"),
                        None => "none".to_owned(),
                    },
                    other => format!("{other:?}"),
                })
            }
            _ => None,
        })
        .unwrap_or_else(|| "absent".to_owned())
}

const BLOCK_NOT_FOUND: &str = "error:ShellCommandError { r#type: Some(CommandNotFound(())) }";

fn zero_delay_read_call(tool_call_id: &str, command_id: &str) -> Kind {
    Kind::ToolCall(api::message::ToolCall {
        tool_call_id: tool_call_id.to_owned(),
        tool: Some(Tool::ReadShellCommandOutput(
            api::message::tool_call::ReadShellCommandOutput {
                command_id: command_id.to_owned(),
                delay: Some(Delay::Duration(ProtoDuration {
                    seconds: 0,
                    nanos: 0,
                })),
            },
        )),
    })
}

fn finished_read_result(tool_call_id: &str, command_id: &str) -> Kind {
    read_result(
        tool_call_id,
        ReadOutcome::CommandFinished(api::ShellCommandFinished {
            output: "listening on 3000".to_owned(),
            exit_code: 0,
            command_id: command_id.to_owned(),
            start_ts: None,
            finish_ts: None,
        }),
    )
}

fn not_found_read_result(tool_call_id: &str) -> Kind {
    read_result(
        tool_call_id,
        ReadOutcome::Error(api::ShellCommandError {
            r#type: Some(api::shell_command_error::Type::CommandNotFound(())),
        }),
    )
}

/// The task under which the client recorded the exchange that sent `PROMPT`.
fn task_of_prompt(app: &App, conversation_id: AIConversationId) -> Option<TaskId> {
    task_of_exchange(app, conversation_id, |inputs| has_query(inputs, PROMPT))
}

/// The task under which the client recorded the exchange that sent the result of `call`.
fn task_of_result(app: &App, conversation_id: AIConversationId, call: &str) -> Option<TaskId> {
    let call = action_id(call);
    task_of_exchange(app, conversation_id, |inputs| {
        inputs.iter().any(
            |input| matches!(input, AIAgentInput::ActionResult { result, .. } if result.id == call),
        )
    })
}

fn task_of_resume(app: &App, conversation_id: AIConversationId) -> Option<TaskId> {
    task_of_exchange(app, conversation_id, |inputs| {
        inputs
            .iter()
            .any(|input| matches!(input, AIAgentInput::ResumeConversation { .. }))
    })
}

fn strings(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

/// The root's history from the first prompt up to its unanswered Subagent call.
fn root_until_the_subagent_call() -> Vec<String> {
    vec![
        "user_query:start the server".to_owned(),
        format!("tool_call:{RUN}"),
        format!("tool_result:{RUN}"),
        format!("tool_call:{SUBAGENT_CALL}"),
    ]
}

/// The next request's tasks once the subtask is closed: the root alone, its Subagent call
/// answered and followed by `rest`.
fn only_the_closed_root(rest: &[&str]) -> Vec<(String, Vec<String>)> {
    let mut root = root_until_the_subagent_call();
    root.push(format!("tool_result:{SUBAGENT_CALL}"));
    root.extend(strings(rest));
    vec![(ROOT.to_owned(), root)]
}

/// The exchanges every monitored conversation starts with: the prompt, the command's snapshot,
/// and the subtask's first read.
const OPENED: [&str; 3] = [
    "root-1:[user_query:start the server]:success",
    "root-1:[result:call-1]:success",
    "cli-1:[]:success",
];

fn opened_then(rest: &[&str]) -> Vec<String> {
    strings(&OPENED).into_iter().chain(strings(rest)).collect()
}

/// What the user and the next request see of a conversation, live and after a restore.
#[derive(Debug, PartialEq)]
struct Shown {
    blocks: usize,
    status: Option<ConversationStatus>,
    subtask_finished: Option<bool>,
    /// The tasks and history lines the next request would carry.
    next_request: Vec<(String, Vec<String>)>,
    restore_matches_next_request: bool,
    exchanges: Vec<String>,
    restored_exchanges: Vec<String>,
}

async fn shown(
    app: &mut App,
    harness: &ControllerHarness,
    persistence: &mut PersistenceLog,
    conversation_id: AIConversationId,
) -> Shown {
    let restored = restore(persistence.latest(app, conversation_id).await);
    let next_request = task_lines(next_request_tasks(app, conversation_id));
    Shown {
        blocks: ai_block_count(app, harness),
        status: conversation_status(app, conversation_id),
        subtask_finished: with_conversation(app, conversation_id, |conversation| {
            conversation.is_subagent_task_finished(&task_id(CLI)).ok()
        }),
        restore_matches_next_request: task_lines(restored.compute_active_tasks()) == next_request,
        next_request,
        exchanges: with_conversation(app, conversation_id, exchange_lines),
        restored_exchanges: exchange_lines(&restored),
    }
}

/// Which of the two root messages that close the subtask on a prompt the harness writes first.
#[derive(Clone, Copy)]
enum CloseOrder {
    SubagentResultFirst,
    PromptFirst,
}

/// The answer to `PROMPT` that closes the subtask in the root: the Subagent call's result and the
/// echoed prompt in `order`, then `root_tail` in the root.
fn closing_answer_to_the_prompt(
    request_id: &str,
    order: CloseOrder,
    root_tail: Vec<Kind>,
) -> Vec<ResponseEvent> {
    let result = message(
        &format!("{request_id}-sub-result"),
        ROOT,
        request_id,
        subagent_result(SUBAGENT_CALL),
    );
    let prompt = message(
        &format!("{request_id}-uq"),
        ROOT,
        request_id,
        user_query(PROMPT),
    );
    let mut root = match order {
        CloseOrder::SubagentResultFirst => vec![result, prompt],
        CloseOrder::PromptFirst => vec![prompt, result],
    };
    root.extend(root_tail.into_iter().enumerate().map(|(index, kind)| {
        message(
            &format!("{request_id}-root-{index}"),
            ROOT,
            request_id,
            kind,
        )
    }));
    vec![init(request_id), actions(vec![add(ROOT, root)]), done()]
}

/// An answer that writes `cli` to the subtask and `root` to the root, in that order.
fn answer_in(request_id: &str, cli: Vec<Kind>, root: Vec<Kind>) -> Vec<ResponseEvent> {
    let messages = |task: &str, kinds: Vec<Kind>| {
        kinds
            .into_iter()
            .enumerate()
            .map(|(index, kind)| {
                message(
                    &format!("{request_id}-{task}-{index}"),
                    task,
                    request_id,
                    kind,
                )
            })
            .collect::<Vec<_>>()
    };
    let mut batch = Vec::new();
    if !cli.is_empty() {
        batch.push(add(CLI, messages(CLI, cli)));
    }
    if !root.is_empty() {
        batch.push(add(ROOT, messages(ROOT, root)));
    }
    vec![init(request_id), actions(batch), done()]
}

async fn until_status(
    app: &mut App,
    conversation_id: AIConversationId,
    status: ConversationStatus,
) {
    settle_slowly(app, |app| {
        conversation_status(app, conversation_id).as_ref() == Some(&status)
    })
    .await;
}

/// A monitored command stopped twice and then ended by the ⌃C the second Stop sends: the
/// conversation is cancelled and the subtask's read stays unanswered.
async fn stopped_and_ended(app: &mut App) -> Monitored {
    let monitored = Monitored::reading(app).await;
    monitored.stop(app);
    monitored.result_of(app, READ).await;
    monitored.stop(app);
    let_requests_arrive(app).await;
    monitored.finish_command(app);
    let_requests_arrive(app).await;
    assert_eq!(monitored.server.request_count(), 2, "nothing is sent");
    monitored
}

fn enter_the_inline_view(app: &mut App, monitored: &Monitored) {
    let conversation_id = monitored.conversation_id;
    monitored.harness.terminal.update(app, |view, ctx| {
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
}

/// A monitored command that ended while the inline agent view showed its conversation; the
/// caller turns the `AgentView` flag on.
async fn ended_in_the_inline_view(app: &mut App) -> Monitored {
    let monitored = Monitored::reading(app).await;
    enter_the_inline_view(app, &monitored);
    monitored.finish_command(app);
    monitored.result_of(app, READ).await;
    let_requests_arrive(app).await;
    assert_eq!(monitored.server.request_count(), 2, "nothing is sent");
    assert!(
        !in_inline_agent_view(app, &monitored),
        "the command's end closes the inline view"
    );
    assert_eq!(monitored.status(app), Some(ConversationStatus::Success));
    monitored
}

/// A conversation persisted while its subtask's read waited, with the id of the command's block.
fn persisted_with_the_subtask_open() -> (AIConversationId, String, AgentConversation) {
    let persisted = Arc::new(Mutex::new(None));
    let saved = persisted.clone();
    App::test((), |mut app| async move {
        let mut monitored = Monitored::reading(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let snapshot = monitored
            .persistence
            .latest(&mut app, conversation_id)
            .await;
        *saved.lock().unwrap() = Some((conversation_id, monitored.block_id.to_string(), snapshot));
    });
    let persisted = persisted.lock().unwrap().take();
    persisted.expect("persisted")
}

/// A fresh pane that restored a conversation persisted with its subtask open. The command's
/// block did not survive the restart.
struct Restored {
    server: ScriptedServer,
    harness: ControllerHarness,
    persistence: PersistenceLog,
}

impl Restored {
    fn into_pane(app: &mut App, snapshot: AgentConversation) -> Self {
        let server = ScriptedServer::start();
        let harness = controller_harness(app);
        let persistence = PersistenceLog::install(app);
        register_recording_controller(app);
        let terminal_id = harness.terminal_id();
        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.restore_conversations(terminal_id, vec![restore(snapshot)], ctx)
            })
        });
        Self {
            server,
            harness,
            persistence,
        }
    }
}

// Which part of a request tells the harness whether the subtask's command still runs.

/// A prompt names the agent of the task the client records it under; a prompt carries no command.
#[test]
fn a_prompt_while_the_subtask_reads_names_the_cli_agent() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let block = monitored.block_id.to_string();

        monitored
            .harness
            .send_prompt_in(&mut app, monitored.conversation_id, PROMPT);

        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_agents(&prompt), ["cli"]);
        assert_eq!(sent_commands(&prompt, &block), Vec::<String>::new());
        assert_eq!(
            task_of_prompt(&app, monitored.conversation_id),
            Some(task_id(CLI))
        );
    });
}

#[test]
fn after_two_stops_a_prompt_while_the_command_runs_names_the_cli_agent() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        monitored.stop(&mut app);
        monitored.result_of(&mut app, READ).await;
        monitored.stop(&mut app);
        let_requests_arrive(&mut app).await;

        monitored
            .harness
            .send_prompt_in(&mut app, monitored.conversation_id, PROMPT);

        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_agents(&prompt), ["cli"]);
        assert_eq!(
            task_of_prompt(&app, monitored.conversation_id),
            Some(task_id(CLI))
        );
    });
}

/// The hand-back's resume carries the command, still running, as block context.
#[test]
fn a_hand_back_resumes_with_the_command_reported_running() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let block = monitored.block_id.to_string();
        monitored.toggle_control(&mut app);
        monitored.result_of(&mut app, READ).await;

        monitored.toggle_control(&mut app);

        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_commands(&resume, &block), ["block:running"]);
        assert_eq!(
            task_of_resume(&app, monitored.conversation_id),
            Some(task_id(CLI))
        );
    });
}

/// What the Retry action on a harness error card dispatches: a resume with no added context.
fn retry(app: &mut App, monitored: &Monitored) {
    let conversation_id = monitored.conversation_id;
    monitored.harness.update_controller(app, |controller, ctx| {
        controller.resume_conversation(conversation_id, vec![], ctx)
    });
}

/// A retry while the command runs and one after it ended send the same request; only where the
/// client records the turn differs.
#[test]
fn a_retry_while_the_command_runs_resumes_without_naming_the_command() {
    App::test((), |mut app| async move {
        let monitored = Monitored::reading(&mut app).await;
        let block = monitored.block_id.to_string();

        retry(&mut app, &monitored);

        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_task_ids(&resume), [CLI, ROOT]);
        assert_eq!(sent_commands(&resume, &block), Vec::<String>::new());
        assert_eq!(
            task_of_resume(&app, monitored.conversation_id),
            Some(task_id(CLI))
        );
    });
}

#[test]
fn a_retry_after_the_command_ended_resumes_without_naming_the_command() {
    App::test((), |mut app| async move {
        let monitored = stopped_and_ended(&mut app).await;
        let block = monitored.block_id.to_string();

        retry(&mut app, &monitored);

        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_task_ids(&resume), [CLI, ROOT]);
        assert_eq!(sent_commands(&resume, &block), Vec::<String>::new());
        assert_eq!(
            task_of_resume(&app, monitored.conversation_id),
            Some(task_id(ROOT))
        );
    });
}

// Closing the subtask on a prompt the client recorded under the root.

/// After two Stops and the command's end, the prompt names the primary agent, and the answer that
/// closes the subtask in the root adds no AI block. Returns what the conversation shows then.
fn closing_on_a_prompt_after_two_stops_and_the_end(order: CloseOrder) -> Shown {
    App::test((), move |mut app| async move {
        let mut monitored = stopped_and_ended(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();
        monitored
            .harness
            .send_prompt_in(&mut app, conversation_id, PROMPT);
        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&prompt), [format!("user_query:{PROMPT}")]);
        assert_eq!(sent_agents(&prompt), ["primary"]);
        assert_eq!(sent_commands(&prompt, &block), Vec::<String>::new());
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(task_of_prompt(&app, conversation_id), Some(task_id(ROOT)));
        assert_eq!(ai_block_count(&app, &monitored.harness), 4);

        monitored.server.answer(closing_answer_to_the_prompt(
            "req-3",
            order,
            vec![output("It was stopped.")],
        ));

        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3);
        let shown = shown(
            &mut app,
            &monitored.harness,
            &mut monitored.persistence,
            conversation_id,
        )
        .await;

        monitored
            .harness
            .send_prompt_in(&mut app, conversation_id, "and now?");
        let next = monitored.server.request(&mut app, 3).await;
        assert_eq!(
            sent_inputs(&next),
            ["user_query:and now?"],
            "the unanswered read leaves nothing behind"
        );
        assert_eq!(sent_task_ids(&next), [ROOT]);
        shown
    })
}

/// The cancelled read rides along as an unsent input of the prompt's exchange, and the restore
/// drops it.
fn closed_on_the_prompt(next_request: Vec<(String, Vec<String>)>) -> Shown {
    Shown {
        blocks: 4,
        status: Some(ConversationStatus::Success),
        subtask_finished: Some(true),
        next_request,
        restore_matches_next_request: true,
        exchanges: opened_then(&["root-1:[result:read-1,user_query:is it still running?]:success"]),
        restored_exchanges: strings(&[
            "root-1:[user_query:start the server]:success",
            "root-1:[result:call-1]:success",
            "cli-1:[]:cancelled",
            "root-1:[user_query:is it still running?]:success",
        ]),
    }
}

#[test]
fn closing_on_a_prompt_after_two_stops_and_the_end_with_the_subagent_result_first() {
    assert_eq!(
        closing_on_a_prompt_after_two_stops_and_the_end(CloseOrder::SubagentResultFirst),
        closed_on_the_prompt(only_the_closed_root(&[
            "user_query:is it still running?",
            "output:It was stopped.",
        ]))
    );
}

/// Written first, the prompt separates the Subagent call from its result in the root's history.
#[test]
fn closing_on_a_prompt_after_two_stops_and_the_end_with_the_prompt_first() {
    let mut root = root_until_the_subagent_call();
    root.extend(strings(&[
        "user_query:is it still running?",
        "tool_result:sub-call-1",
        "output:It was stopped.",
    ]));
    assert_eq!(
        closing_on_a_prompt_after_two_stops_and_the_end(CloseOrder::PromptFirst),
        closed_on_the_prompt(vec![(ROOT.to_owned(), root)])
    );
}

#[test]
fn closing_on_a_prompt_after_a_restore() {
    let (conversation_id, _, snapshot) = persisted_with_the_subtask_open();
    App::test((), |mut app| async move {
        let mut restored = Restored::into_pane(&mut app, snapshot);
        assert_eq!(ai_block_count(&app, &restored.harness), 0);

        restored
            .harness
            .send_prompt_in(&mut app, conversation_id, PROMPT);
        let prompt = restored.server.request(&mut app, 0).await;
        assert_eq!(sent_agents(&prompt), ["primary"]);
        assert_eq!(sent_commands(&prompt, ""), Vec::<String>::new());
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(task_of_prompt(&app, conversation_id), Some(task_id(ROOT)));

        restored.server.answer(closing_answer_to_the_prompt(
            "req-4",
            CloseOrder::SubagentResultFirst,
            vec![output("It was stopped by the restart.")],
        ));

        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(restored.server.request_count(), 1);
        assert_eq!(
            shown(
                &mut app,
                &restored.harness,
                &mut restored.persistence,
                conversation_id
            )
            .await,
            Shown {
                blocks: 1,
                status: Some(ConversationStatus::Success),
                subtask_finished: Some(true),
                next_request: only_the_closed_root(&[
                    "user_query:is it still running?",
                    "output:It was stopped by the restart.",
                ]),
                restore_matches_next_request: true,
                exchanges: strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:cancelled",
                    "cli-1:[]:cancelled",
                    "root-1:[user_query:is it still running?]:success",
                ]),
                restored_exchanges: strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:success",
                    "cli-1:[]:cancelled",
                    "root-1:[user_query:is it still running?]:success",
                ]),
            }
        );
    });
}

#[test]
fn closing_on_a_prompt_after_the_inline_view_ended_the_read() {
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let mut monitored = ended_in_the_inline_view(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();

        monitored
            .harness
            .send_prompt_in(&mut app, conversation_id, PROMPT);
        let prompt = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&prompt), [format!("user_query:{PROMPT}")]);
        assert_eq!(sent_agents(&prompt), ["primary"]);
        assert_eq!(sent_commands(&prompt, &block), Vec::<String>::new());
        assert_eq!(sent_task_ids(&prompt), [CLI, ROOT]);
        assert_eq!(task_of_prompt(&app, conversation_id), Some(task_id(ROOT)));
        assert_eq!(ai_block_count(&app, &monitored.harness), 4);

        monitored.server.answer(closing_answer_to_the_prompt(
            "req-3",
            CloseOrder::SubagentResultFirst,
            vec![output("It stopped.")],
        ));

        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3);
        assert_eq!(
            shown(
                &mut app,
                &monitored.harness,
                &mut monitored.persistence,
                conversation_id
            )
            .await,
            closed_on_the_prompt(only_the_closed_root(&[
                "user_query:is it still running?",
                "output:It stopped.",
            ]))
        );
    });
}

// Closing on the automatic resume after the command ended under the user, with and without a root
// read of the finished command.

/// A monitored command the user took over and that then ended: the automatic resume carries the
/// finished command and the client records it under the root.
async fn resumed_after_the_end_under_a_take_over(app: &mut App) -> Monitored {
    let monitored = Monitored::reading(app).await;
    let block = monitored.block_id.to_string();
    monitored.toggle_control(app);
    monitored.result_of(app, READ).await;
    monitored.finish_command(app);
    let resume = monitored.server.request(app, 2).await;
    assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
    assert_eq!(sent_commands(&resume, &block), ["block:finished:0"]);
    assert_eq!(sent_task_ids(&resume), [CLI, ROOT]);
    assert_eq!(
        task_of_resume(app, monitored.conversation_id),
        Some(task_id(ROOT))
    );
    assert_eq!(ai_block_count(app, &monitored.harness), 4);
    monitored
}

#[test]
fn closing_on_the_resume_after_the_command_ended_under_a_take_over() {
    App::test((), |mut app| async move {
        let mut monitored = resumed_after_the_end_under_a_take_over(&mut app).await;
        let conversation_id = monitored.conversation_id;

        monitored.server.answer(answer_in(
            "req-3",
            vec![],
            vec![
                subagent_result(SUBAGENT_CALL),
                output("The server stopped."),
            ],
        ));

        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3);
        assert_eq!(
            shown(
                &mut app,
                &monitored.harness,
                &mut monitored.persistence,
                conversation_id
            )
            .await,
            Shown {
                blocks: 4,
                status: Some(ConversationStatus::Success),
                subtask_finished: Some(true),
                next_request: only_the_closed_root(&["output:The server stopped."]),
                restore_matches_next_request: true,
                exchanges: opened_then(&["root-1:[resume]:success"]),
                restored_exchanges: strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:success",
                    "cli-1:[]:cancelled",
                    "root-1:[]:success",
                ]),
            }
        );
    });
}

/// The read's result request carries only the root; the cancelled subtask read, still among the
/// finished results, is recorded with it in an exchange of the closed subtask but not sent.
#[test]
fn a_root_read_in_the_closing_stream_returns_the_finished_output_under_the_root() {
    App::test((), |mut app| async move {
        let mut monitored = resumed_after_the_end_under_a_take_over(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();

        monitored.server.answer(answer_in(
            "req-3",
            vec![],
            vec![
                subagent_result(SUBAGENT_CALL),
                zero_delay_read_call(ROOT_READ, &block),
            ],
        ));

        let read = monitored.server.request(&mut app, 3).await;
        assert_eq!(sent_inputs(&read), ["tool_result:read-root:finished"]);
        assert_eq!(sent_read(&read, ROOT_READ), "finished:0:listening on 3000");
        assert_eq!(sent_task_ids(&read), [ROOT]);
        assert_eq!(
            task_of_result(&app, conversation_id, ROOT_READ),
            Some(task_id(ROOT))
        );
        assert_eq!(ai_block_count(&app, &monitored.harness), 5);
        monitored.server.answer(answer_in(
            "req-4",
            vec![],
            vec![
                finished_read_result(ROOT_READ, &block),
                output("The server stopped."),
            ],
        ));
        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 4);
        assert_eq!(
            shown(
                &mut app,
                &monitored.harness,
                &mut monitored.persistence,
                conversation_id
            )
            .await,
            Shown {
                blocks: 5,
                status: Some(ConversationStatus::Success),
                subtask_finished: Some(true),
                next_request: only_the_closed_root(&[
                    "tool_call:read-root",
                    "tool_result:read-root",
                    "output:The server stopped.",
                ]),
                restore_matches_next_request: true,
                exchanges: opened_then(&[
                    "cli-1:[result:read-1]:success",
                    "root-1:[resume]:success",
                    "root-1:[result:read-root]:success",
                ]),
                restored_exchanges: strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:success",
                    "cli-1:[]:cancelled",
                    "root-1:[]:success",
                    "root-1:[result:read-root]:success",
                ]),
            }
        );
    });
}

#[test]
fn after_a_restore_a_root_read_of_the_command_finds_no_block() {
    let (conversation_id, block, snapshot) = persisted_with_the_subtask_open();
    App::test((), |mut app| async move {
        let mut restored = Restored::into_pane(&mut app, snapshot);
        restored
            .harness
            .send_prompt_in(&mut app, conversation_id, PROMPT);
        restored.server.request(&mut app, 0).await;

        restored.server.answer(closing_answer_to_the_prompt(
            "req-4",
            CloseOrder::SubagentResultFirst,
            vec![zero_delay_read_call(ROOT_READ, &block)],
        ));

        let read = restored.server.request(&mut app, 1).await;
        assert_eq!(sent_inputs(&read), ["tool_result:read-root:other"]);
        assert_eq!(sent_read(&read, ROOT_READ), BLOCK_NOT_FOUND);
        assert_eq!(sent_task_ids(&read), [ROOT]);
        assert_eq!(
            task_of_result(&app, conversation_id, ROOT_READ),
            Some(task_id(ROOT))
        );
        restored.server.answer(answer_in(
            "req-5",
            vec![],
            vec![
                not_found_read_result(ROOT_READ),
                output("The command is gone."),
            ],
        ));
        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(restored.server.request_count(), 2);
        assert_eq!(
            shown(
                &mut app,
                &restored.harness,
                &mut restored.persistence,
                conversation_id
            )
            .await,
            Shown {
                blocks: 2,
                status: Some(ConversationStatus::Success),
                subtask_finished: Some(true),
                next_request: only_the_closed_root(&[
                    "user_query:is it still running?",
                    "tool_call:read-root",
                    "tool_result:read-root",
                    "output:The command is gone.",
                ]),
                restore_matches_next_request: true,
                exchanges: strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:cancelled",
                    "cli-1:[]:cancelled",
                    "root-1:[user_query:is it still running?]:success",
                    "root-1:[result:read-root]:success",
                ]),
                restored_exchanges: strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:success",
                    "cli-1:[]:cancelled",
                    "root-1:[user_query:is it still running?]:success",
                    "root-1:[result:read-root]:success",
                ]),
            }
        );
    });
}

// A read in the subtask in answer to the hand-back after a transfer.

/// The held-back transfer result goes out with the read's result, after it, and both are recorded
/// once, in one subtask exchange.
#[test]
fn handing_back_after_a_transfer_then_reading_in_the_subtask_sends_both_results_once() {
    App::test((), |mut app| async move {
        let monitored = transferred(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();
        monitored.toggle_control(&mut app);
        let resume = monitored.server.request(&mut app, 2).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);
        assert_eq!(sent_commands(&resume, &block), ["block:running"]);

        monitored.server.answer(answer_in(
            "req-3",
            vec![zero_delay_read_call("read-2", &block)],
            vec![],
        ));

        let read = monitored.server.request(&mut app, 3).await;
        assert_eq!(
            sent_inputs(&read),
            [
                "tool_result:read-2:snapshot".to_owned(),
                format!("tool_result:{TRANSFER}:snapshot"),
            ]
        );
        assert_eq!(sent_task_ids(&read), [CLI, ROOT]);
        assert_eq!(
            with_conversation(&app, conversation_id, exchange_lines),
            opened_then(&[
                "cli-1:[resume]:success",
                "cli-1:[result:read-2,result:call-2]:streaming",
            ])
        );
        monitored.server.answer(answer_in(
            "req-4",
            vec![output("It is waiting for a password.")],
            vec![],
        ));
        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 4);

        monitored
            .harness
            .send_prompt_in(&mut app, conversation_id, "what now?");
        let next = monitored.server.request(&mut app, 4).await;
        assert_eq!(sent_inputs(&next), ["user_query:what now?"]);
        assert_eq!(
            with_conversation(&app, conversation_id, exchange_lines),
            opened_then(&[
                "cli-1:[resume]:success",
                "cli-1:[result:read-2,result:call-2]:success",
                "cli-1:[user_query:what now?]:streaming",
            ])
        );
    });
}

// The prompt written back to the subtask although the client recorded it under the root.

/// No AI block is added and the subtask stays open; the client keeps the prompt as the input of a
/// root exchange while the next request carries it in the subtask, where a restore moves it.
#[test]
fn a_prompt_written_to_the_subtask_while_the_client_records_it_under_the_root() {
    App::test((), |mut app| async move {
        let mut monitored = stopped_and_ended(&mut app).await;
        let conversation_id = monitored.conversation_id;
        monitored
            .harness
            .send_prompt_in(&mut app, conversation_id, PROMPT);
        monitored.server.request(&mut app, 2).await;
        assert_eq!(task_of_prompt(&app, conversation_id), Some(task_id(ROOT)));
        assert_eq!(ai_block_count(&app, &monitored.harness), 4);

        monitored.server.answer(answer_in(
            "req-3",
            vec![user_query(PROMPT), output("It was stopped.")],
            vec![],
        ));

        until_status(&mut app, conversation_id, ConversationStatus::Success).await;
        let_requests_arrive(&mut app).await;
        assert_eq!(monitored.server.request_count(), 3);
        assert_eq!(
            shown(
                &mut app,
                &monitored.harness,
                &mut monitored.persistence,
                conversation_id
            )
            .await,
            Shown {
                blocks: 4,
                status: Some(ConversationStatus::Success),
                subtask_finished: Some(false),
                next_request: vec![
                    (
                        CLI.to_owned(),
                        strings(&[
                            "tool_call:read-1",
                            "user_query:is it still running?",
                            "output:It was stopped.",
                        ])
                    ),
                    (ROOT.to_owned(), root_until_the_subagent_call()),
                ],
                restore_matches_next_request: true,
                exchanges: opened_then(&[
                    "cli-1:[]:success",
                    "root-1:[result:read-1,user_query:is it still running?]:success",
                ]),
                restored_exchanges: strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:cancelled",
                    "cli-1:[]:success",
                    "cli-1:[user_query:is it still running?]:success",
                ]),
            }
        );
    });
}

// Asking by reading: the harness answers a prompt with the prompt and a zero-delay read in the
// subtask before it knows whether the command runs, then closes the subtask in the next stream.

/// What the probe round showed.
#[derive(Debug, PartialEq)]
struct Probe {
    prompt_agents: Vec<&'static str>,
    prompt_recorded: Option<TaskId>,
    /// AI blocks once the prompt went out, once the probe's result went out, and after the close.
    blocks: [usize; 3],
    result: String,
    result_tasks: Vec<String>,
    result_recorded: Option<TaskId>,
    requests: usize,
}

async fn ask_by_reading(
    app: &mut App,
    server: &ScriptedServer,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    command_id: &str,
    first_index: usize,
    probe_echo: Kind,
) -> Probe {
    harness.send_prompt_in(app, conversation_id, PROMPT);
    let prompt = server.request(app, first_index).await;
    let blocks_after_the_prompt = ai_block_count(app, harness);
    server.answer(answer_in(
        "req-probe",
        vec![user_query(PROMPT), zero_delay_read_call(PROBE, command_id)],
        vec![],
    ));
    let probe = server.request(app, first_index + 1).await;
    let blocks_after_the_probe = ai_block_count(app, harness);
    server.answer(answer_in(
        "req-close",
        vec![probe_echo],
        vec![subagent_result(SUBAGENT_CALL), output("It was stopped.")],
    ));
    until_status(app, conversation_id, ConversationStatus::Success).await;
    let_requests_arrive(app).await;
    Probe {
        prompt_agents: sent_agents(&prompt),
        prompt_recorded: task_of_prompt(app, conversation_id),
        blocks: [
            blocks_after_the_prompt,
            blocks_after_the_probe,
            ai_block_count(app, harness),
        ],
        result: sent_read(&probe, PROBE),
        result_tasks: sent_task_ids(&probe),
        result_recorded: task_of_result(app, conversation_id, PROBE),
        requests: server.request_count(),
    }
}

/// Each probe that closes the subtask opens a root exchange with no input, one more AI block; the
/// prompt, written to the subtask, is left out of the root's history and moves into the subtask on
/// a restore.
fn closed_after_the_probe(blocks: usize, exchanges: Vec<String>) -> Shown {
    Shown {
        blocks,
        status: Some(ConversationStatus::Success),
        subtask_finished: Some(true),
        next_request: only_the_closed_root(&["output:It was stopped."]),
        restore_matches_next_request: true,
        exchanges,
        restored_exchanges: strings(&[
            "root-1:[user_query:start the server]:success",
            "root-1:[result:call-1]:success",
            "cli-1:[]:success",
            "cli-1:[user_query:is it still running?]:success",
            "cli-1:[result:read-probe]:success",
            "root-1:[]:success",
        ]),
    }
}

fn probe_of_an_ended_command(first_blocks: usize) -> Probe {
    Probe {
        prompt_agents: vec!["primary"],
        prompt_recorded: Some(task_id(ROOT)),
        blocks: [first_blocks, first_blocks, first_blocks + 1],
        result: "finished:0:listening on 3000".to_owned(),
        result_tasks: strings(&[CLI, ROOT]),
        result_recorded: Some(task_id(CLI)),
        requests: 4,
    }
}

#[test]
fn asking_by_reading_after_two_stops_and_the_end() {
    App::test((), |mut app| async move {
        let mut monitored = stopped_and_ended(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();

        let probe = ask_by_reading(
            &mut app,
            &monitored.server,
            &monitored.harness,
            conversation_id,
            &block,
            2,
            finished_read_result(PROBE, &block),
        )
        .await;

        assert_eq!(probe, probe_of_an_ended_command(4));
        assert_eq!(
            shown(
                &mut app,
                &monitored.harness,
                &mut monitored.persistence,
                conversation_id
            )
            .await,
            closed_after_the_probe(
                5,
                opened_then(&[
                    "cli-1:[]:success",
                    "cli-1:[result:read-probe]:success",
                    "root-1:[result:read-1,user_query:is it still running?]:success",
                    "root-1:[]:success",
                ])
            )
        );
    });
}

/// After a restore the probe still runs and reports the command's block as not found.
#[test]
fn asking_by_reading_after_a_restore() {
    let (conversation_id, block, snapshot) = persisted_with_the_subtask_open();
    App::test((), |mut app| async move {
        let mut restored = Restored::into_pane(&mut app, snapshot);

        let probe = ask_by_reading(
            &mut app,
            &restored.server,
            &restored.harness,
            conversation_id,
            &block,
            0,
            not_found_read_result(PROBE),
        )
        .await;

        assert_eq!(
            probe,
            Probe {
                blocks: [1, 1, 2],
                result: BLOCK_NOT_FOUND.to_owned(),
                requests: 2,
                ..probe_of_an_ended_command(1)
            }
        );
        assert_eq!(
            shown(
                &mut app,
                &restored.harness,
                &mut restored.persistence,
                conversation_id
            )
            .await,
            closed_after_the_probe(
                2,
                strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:cancelled",
                    "cli-1:[]:cancelled",
                    "cli-1:[]:success",
                    "cli-1:[result:read-probe]:success",
                    "root-1:[user_query:is it still running?]:success",
                    "root-1:[]:success",
                ])
            )
        );
    });
}

#[test]
fn asking_by_reading_after_the_inline_view_ended_the_read() {
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let mut monitored = ended_in_the_inline_view(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();

        let probe = ask_by_reading(
            &mut app,
            &monitored.server,
            &monitored.harness,
            conversation_id,
            &block,
            2,
            finished_read_result(PROBE, &block),
        )
        .await;

        assert_eq!(probe, probe_of_an_ended_command(4));
        assert_eq!(
            shown(
                &mut app,
                &monitored.harness,
                &mut monitored.persistence,
                conversation_id
            )
            .await,
            closed_after_the_probe(
                5,
                opened_then(&[
                    "cli-1:[]:success",
                    "cli-1:[result:read-probe]:success",
                    "root-1:[result:read-1,user_query:is it still running?]:success",
                    "root-1:[]:success",
                ])
            )
        );
    });
}

// Asking whether the command still runs on a resume: a resume carries nothing the user typed, and
// not every one says how the command ended, so the harness reads first and closes in the next stream.

/// Answers the resume in flight by reading the command in the subtask, and closes the subtask once
/// the read's result, the request at `index`, has arrived. Returns that result.
async fn close_the_resume_after_reading(
    app: &mut App,
    server: &ScriptedServer,
    conversation_id: AIConversationId,
    command_id: &str,
    index: usize,
    probe_echo: Kind,
) -> String {
    server.answer(answer_in(
        "req-probe",
        vec![zero_delay_read_call(PROBE, command_id)],
        vec![],
    ));
    let read = server.request(app, index).await;
    assert_eq!(sent_task_ids(&read), [CLI, ROOT]);
    assert_eq!(
        task_of_result(app, conversation_id, PROBE),
        Some(task_id(CLI))
    );
    server.answer(answer_in(
        "req-close",
        vec![probe_echo],
        vec![subagent_result(SUBAGENT_CALL), output("It was stopped.")],
    ));
    until_status(app, conversation_id, ConversationStatus::Success).await;
    let_requests_arrive(app).await;
    assert_eq!(server.request_count(), index + 1);
    sent_read(&read, PROBE)
}

/// The resume leaves an exchange without output in the root and the close opens another, one more
/// AI block than closing on the resume itself. The next request is the same, and a restore drops
/// the resume's exchange.
fn closed_after_reading_on_the_resume(blocks: usize, exchanges: Vec<String>) -> Shown {
    Shown {
        blocks,
        status: Some(ConversationStatus::Success),
        subtask_finished: Some(true),
        next_request: only_the_closed_root(&["output:It was stopped."]),
        restore_matches_next_request: true,
        exchanges,
        restored_exchanges: strings(&[
            "root-1:[user_query:start the server]:success",
            "root-1:[result:call-1]:success",
            "cli-1:[]:success",
            "cli-1:[]:success",
            "cli-1:[result:read-probe]:success",
            "root-1:[]:success",
        ]),
    }
}

#[test]
fn asking_by_reading_on_the_resume_after_the_command_ended_under_a_take_over() {
    App::test((), |mut app| async move {
        let mut monitored = resumed_after_the_end_under_a_take_over(&mut app).await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();

        let result = close_the_resume_after_reading(
            &mut app,
            &monitored.server,
            conversation_id,
            &block,
            3,
            finished_read_result(PROBE, &block),
        )
        .await;

        assert_eq!(result, "finished:0:listening on 3000");
        assert_eq!(
            shown(
                &mut app,
                &monitored.harness,
                &mut monitored.persistence,
                conversation_id
            )
            .await,
            closed_after_reading_on_the_resume(
                5,
                opened_then(&[
                    "cli-1:[]:success",
                    "cli-1:[result:read-probe,result:read-1]:success",
                    "root-1:[resume]:success",
                    "root-1:[]:success",
                ])
            )
        );
    });
}

/// A retry after a restore: the command's block did not survive.
#[test]
fn asking_by_reading_on_a_retry_after_a_restore() {
    let (conversation_id, block, snapshot) = persisted_with_the_subtask_open();
    App::test((), |mut app| async move {
        let mut restored = Restored::into_pane(&mut app, snapshot);
        restored
            .harness
            .update_controller(&mut app, |controller, ctx| {
                controller.resume_conversation(conversation_id, vec![], ctx)
            });
        let resume = restored.server.request(&mut app, 0).await;
        assert_eq!(sent_inputs(&resume), ["resume_conversation"]);

        let result = close_the_resume_after_reading(
            &mut app,
            &restored.server,
            conversation_id,
            &block,
            1,
            not_found_read_result(PROBE),
        )
        .await;

        assert_eq!(result, BLOCK_NOT_FOUND);
        assert_eq!(
            shown(
                &mut app,
                &restored.harness,
                &mut restored.persistence,
                conversation_id
            )
            .await,
            closed_after_reading_on_the_resume(
                2,
                strings(&[
                    "root-1:[user_query:start the server]:success",
                    "root-1:[result:call-1]:cancelled",
                    "cli-1:[]:cancelled",
                    "cli-1:[]:success",
                    "cli-1:[result:read-probe]:success",
                    "root-1:[resume]:success",
                    "root-1:[]:success",
                ])
            )
        );
    });
}

/// How tall the pane's block list draws, in lines.
fn drawn_height(app: &mut App, monitored: &Monitored) -> f64 {
    monitored
        .harness
        .terminal
        .update(app, |_, ctx| ctx.notify());
    monitored
        .terminal_model
        .lock()
        .block_list()
        .block_heights()
        .summary()
        .height
        .as_f64()
}

/// How many lines the turn that closes the subtask on the resume adds to the pane, with a read
/// before the close if `reading`.
fn lines_added_by_closing_on_the_resume(agent_view: bool, reading: bool) -> f64 {
    let added = Arc::new(Mutex::new(None));
    let measured = added.clone();
    App::test((), move |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(agent_view);
        let monitored = Monitored::reading_in(
            &mut app,
            Setup {
                full_screen_agent_view: agent_view,
                ..Setup::default()
            },
        )
        .await;
        let conversation_id = monitored.conversation_id;
        let block = monitored.block_id.to_string();
        monitored.toggle_control(&mut app);
        monitored.result_of(&mut app, READ).await;
        let_requests_arrive(&mut app).await;
        monitored.finish_command(&mut app);
        monitored.server.request(&mut app, 2).await;
        let before = drawn_height(&mut app, &monitored);

        if reading {
            close_the_resume_after_reading(
                &mut app,
                &monitored.server,
                conversation_id,
                &block,
                3,
                finished_read_result(PROBE, &block),
            )
            .await;
        } else {
            monitored.server.answer(answer_in(
                "req-close",
                vec![],
                vec![subagent_result(SUBAGENT_CALL), output("It was stopped.")],
            ));
            until_status(&mut app, conversation_id, ConversationStatus::Success).await;
            let_requests_arrive(&mut app).await;
        }
        *measured.lock().unwrap() = Some(drawn_height(&mut app, &monitored) - before);
    });
    let added = added.lock().unwrap().take();
    added.expect("measured")
}

/// The extra AI block holds only the space above the answer, which the answer's own block then
/// leaves out.
#[test]
fn asking_by_reading_on_the_resume_draws_the_pane_no_taller() {
    for agent_view in [true, false] {
        let closed_at_once = lines_added_by_closing_on_the_resume(agent_view, false);
        let closed_after_reading = lines_added_by_closing_on_the_resume(agent_view, true);
        assert!(closed_at_once > 1., "the answer is drawn: {closed_at_once}");
        assert!(
            (closed_at_once - closed_after_reading).abs() < 0.01,
            "{closed_at_once} lines at once, {closed_after_reading} after reading"
        );
    }
}

#[path = "controller_native_harness_subtask_queue_tests.rs"]
mod queue_tests;
