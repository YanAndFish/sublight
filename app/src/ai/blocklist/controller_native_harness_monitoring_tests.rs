//! The client around a command the harness monitors, driven through the controller: the footer that
//! gives a command the user took over back to the agent, the command ending in the user's hands
//! after the subagent handed it over, and the prompts typed while the agent watches the command.

use super::*;
use crate::terminal::model::ansi::{BootstrappedValue, Handler as _, InitShellValue};
use crate::terminal::view::queued_prompts_panel::{
    QueuedPromptsPanelAction, queue_row_position_id,
};
use crate::terminal::view::use_agent_footer::UseAgentToolbar;

/// A command the model expects to take two seconds, so the first read of its subtask ends at the
/// deadline and the subagent takes over.
const SHORT_RUN_ARGUMENTS: &str = r#"{"command": "npm run dev", "expected_duration_seconds": 2}"#;

const TYPED: &str = "then run the tests";

/// Bootstraps the pane's shell, as every pane in the app has before its first command. Below a
/// running command the input box gives way to the footer only in a bootstrapped pane.
fn bootstrap(app: &mut App, harness: &ControllerHarness) {
    harness.terminal.update(app, |view, _| {
        let mut model = view.model.lock();
        model.init_shell(InitShellValue {
            session_id: 0.into(),
            shell: "zsh".to_owned(),
            ..Default::default()
        });
        model.bootstrapped(BootstrappedValue {
            shell: "zsh".to_owned(),
            ..Default::default()
        });
    });
}

/// Whether the "Use Agent" footer is in the pane's block list.
fn footer_shown(app: &App, harness: &ControllerHarness) -> bool {
    let window_id = app.read(|ctx| harness.terminal.window_id(ctx));
    let footers = app
        .views_of_type::<UseAgentToolbar>(window_id)
        .unwrap_or_default();
    let terminal_model = harness.terminal.read(app, |view, _| view.model.clone());
    let terminal_model = terminal_model.lock();
    footers.iter().any(|footer| {
        terminal_model
            .block_list()
            .rich_content_row_range(footer.id())
            .is_some()
    })
}

/// Offline, taking over a command the harness watches shows the "Use Agent" footer with the button
/// that gives the command back. The button hands it back, the harness reads the command again in
/// the subtask, and the footer goes away.
#[test]
fn offline_taking_over_a_watched_command_shows_the_footer_that_gives_it_back() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let watched =
            Watched::start_prepared(&mut app, RUN_ARGUMENTS, vec![], |app, harness, _| {
                bootstrap(app, harness)
            })
            .await;
        let conversation_id = watched.conversation_id;
        let harness = &watched.pane.harness;
        assert!(!footer_shown(&app, harness), "the agent holds the command");

        watched.toggle_control(&mut app);
        watched.result_of(&mut app, &watched.read).await;

        assert!(footer_shown(&app, harness));
        assert!(
            watched
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_eligible_for_agent_handoff(),
            "the footer's button is the one that gives control back"
        );

        harness.terminal.update(&mut app, |view, ctx| {
            view.handle_action(&TerminalAction::SetInputModeAgent, ctx)
        });

        let first_read = watched.read.clone();
        settle_slowly(&mut app, |app| {
            subtask_read(app, conversation_id).is_some_and(|(_, read)| {
                read.id != first_read
                    && matches!(
                        action_status(app, harness, &read.id),
                        Some(AIActionStatus::RunningAsync)
                    )
            })
        })
        .await;
        assert!(
            watched
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_agent_in_control()
        );
        assert!(!footer_shown(&app, harness));
        assert_eq!(
            watched.pane.model_calls(),
            1,
            "the hand-back calls no model"
        );
    });
}

/// Turns on, for every thread, the flag under which the client offers the CLI agent the hand-over
/// to the user. The controller declares its tools from a background thread, where a test's
/// thread-local override does not reach.
struct HandOverOffered(bool);

impl HandOverOffered {
    fn on() -> Self {
        let before = FeatureFlag::TransferControlTool.is_enabled();
        FeatureFlag::TransferControlTool.set_enabled(true);
        Self(before)
    }
}

impl Drop for HandOverOffered {
    fn drop(&mut self) {
        FeatureFlag::TransferControlTool.set_enabled(self.0);
    }
}

/// A command the harness watches, which its subagent handed over to the user, with the hand-over's
/// id. The user holds the command.
async fn handed_over(app: &mut App) -> (Watched, AIAgentActionId) {
    let watched = Watched::start_with(
        app,
        SHORT_RUN_ARGUMENTS,
        vec![
            chat_call(
                "It asks for a password.",
                "call_hand",
                "hand_over_to_user",
                r#"{"reason": "Enter your password."}"#,
            ),
            chat_answer(&["The command ended."]),
        ],
    )
    .await;
    let hand_over = hand_over_offered(app, &watched.pane.harness, watched.conversation_id).await;
    take_hand_over(
        app,
        &watched.pane.harness,
        watched.conversation_id,
        &watched.terminal_model,
        &hand_over,
    )
    .await;
    (watched, hand_over)
}

/// Waits for the subagent's hand-over to ask for the user's approval.
async fn hand_over_offered(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
) -> AIAgentActionId {
    settle_slowly(app, |app| {
        subtask_read(app, conversation_id).is_some_and(|(_, action)| {
            matches!(
                action.action,
                AIAgentActionType::TransferShellCommandControlToUser { .. }
            ) && matches!(
                action_status(app, harness, &action.id),
                Some(AIActionStatus::Blocked)
            )
        })
    })
    .await;
    let (_, hand_over) = subtask_read(app, conversation_id).expect("the hand-over");
    hand_over.id
}

/// Approves the `hand_over` and waits until the user holds the command.
async fn take_hand_over(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    terminal_model: &FairMutex<TerminalModel>,
    hand_over: &AIAgentActionId,
) {
    approve(app, harness, conversation_id, hand_over);
    settle_slowly(app, |_| {
        matches!(
            terminal_model
                .lock()
                .block_list()
                .active_block()
                .long_running_control_state(),
            Some(LongRunningCommandControlState::User {
                reason: UserTakeOverReason::TransferFromAgent { .. }
            })
        )
    })
    .await;
}

/// How the harness heard that a handed-over command ended, and how it answered.
#[derive(Debug, PartialEq)]
struct EndTold {
    /// The task whose request carried the client's resume.
    resume_in: Option<TaskId>,
    model_calls: usize,
    next_request_tasks: Vec<String>,
    last_root_line: Option<String>,
    in_flight_assertions: Vec<String>,
}

impl EndTold {
    /// The main model answered once, in the root, with the subtask closed, after the client's
    /// resume if `resumed`.
    fn answered_once(watched: &Watched, app: &App, resumed: bool) -> Self {
        let root = optimistic_root_id(app, watched.conversation_id);
        Self {
            resume_in: resumed.then(|| root.clone()),
            model_calls: 3,
            next_request_tasks: vec![root.to_string()],
            last_root_line: Some("output:The command ended.".to_owned()),
            in_flight_assertions: vec![],
        }
    }

    /// Also returns the task whose request carried the hand-over's result.
    async fn after(
        watched: &Watched,
        hand_over: &AIAgentActionId,
        panics: &PanicLog,
        app: &mut App,
    ) -> (Self, Option<TaskId>) {
        watched.until_status(app, ConversationStatus::Success).await;
        let_requests_arrive(app).await;
        let_requests_arrive(app).await;
        watched.until_status(app, ConversationStatus::Success).await;
        assert!(matches!(
            watched.result_of(app, hand_over).await,
            AIAgentActionResultType::TransferShellCommandControlToUser(
                TransferShellCommandControlToUserResult::CommandFinished { .. }
            )
        ));
        let conversation_id = watched.conversation_id;
        let root = optimistic_root_id(app, conversation_id).to_string();
        let told = Self {
            resume_in: task_of_exchange(app, conversation_id, |inputs| {
                inputs
                    .iter()
                    .any(|input| matches!(input, AIAgentInput::ResumeConversation { .. }))
            }),
            model_calls: watched.pane.model_calls(),
            next_request_tasks: next_request_task_ids(app, conversation_id),
            last_root_line: lines(&next_request_task(app, conversation_id, &root))
                .last()
                .cloned(),
            in_flight_assertions: panics.in_flight_assertions(),
        };
        let hand_over_result_in = task_of_exchange(app, conversation_id, |inputs| {
            inputs.iter().any(|input| {
                matches!(input, AIAgentInput::ActionResult { result, .. } if result.id == *hand_over)
            })
        });
        (told, hand_over_result_in)
    }
}

/// When the command ends while the user holds it after the subagent handed it over, the harness
/// closes the subtask and the main model answers once. The hand-over's result and the client's
/// resume race. In this test the hand-over learns of the end first and usually wins: its result
/// tells the harness, and the resume is not sent while that request is in flight. When the resume
/// wins, the test goes as in the app's order. The client's in-flight assertion never fires.
#[test]
fn the_command_ending_after_the_subagent_handed_it_over_closes_the_subtask_once() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _hand_over = HandOverOffered::on();
        let (watched, hand_over) = handed_over(&mut app).await;
        let panics = PanicLog::install();

        watched.finish_command(&mut app);

        let (told, hand_over_result_in) =
            EndTold::after(&watched, &hand_over, &panics, &mut app).await;
        let resumed = told.resume_in.is_some();
        assert_eq!(told, EndTold::answered_once(&watched, &app, resumed));
        assert!(
            hand_over_result_in == Some(watched.subtask.clone())
                || (resumed && hand_over_result_in.is_none()),
            "{hand_over_result_in:?}"
        );
    });
}

/// The terminal reports a command's end before the prompt that follows it, and the hand-over learns
/// of the end only from that prompt, so in the app the client's resume goes out first, in the root:
/// the harness closes the subtask and the main model answers. The hand-over's result follows in the
/// subtask, calling no model, when the harness answered the resume before the hand-over had its
/// result; otherwise it waits.
#[test]
fn in_the_apps_order_the_resume_tells_the_harness_the_handed_over_command_ended() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _hand_over = HandOverOffered::on();
        let (watched, hand_over) = handed_over(&mut app).await;
        let panics = PanicLog::install();

        watched.terminal_model.lock().finish_block();

        let (told, hand_over_result_in) =
            EndTold::after(&watched, &hand_over, &panics, &mut app).await;
        assert_eq!(told, EndTold::answered_once(&watched, &app, true));
        assert!(
            hand_over_result_in.is_none() || hand_over_result_in == Some(watched.subtask.clone()),
            "{hand_over_result_in:?}"
        );
    });
}

/// A command the harness watches in the full-screen agent view, where the app runs conversations.
async fn watched_in_the_agent_view(app: &mut App, later_answers: Vec<Vec<u8>>) -> Watched {
    Watched::start_prepared(
        app,
        RUN_ARGUMENTS,
        later_answers,
        |app, harness, conversation_id| {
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
        },
    )
    .await
}

/// Types `text` into the pane's input and presses Enter.
fn type_prompt(app: &mut App, harness: &ControllerHarness, text: &str) {
    let input = harness.terminal.read(app, |view, _| view.input().clone());
    input.update(app, |input, ctx| {
        input.set_input_mode_agent(false, ctx);
        input.replace_buffer_content(text, ctx);
        input.input_enter(ctx);
    });
}

fn queued(app: &App, conversation_id: AIConversationId) -> Vec<(String, QueuedQueryOrigin)> {
    app.read(|ctx| {
        QueuedQueryModel::as_ref(ctx)
            .queue(conversation_id)
            .iter()
            .map(|query| (query.text().to_owned(), query.origin()))
            .collect()
    })
}

/// Whether the last frame drawn in the pane's window holds the first row of the queued-prompts
/// panel.
fn queued_prompts_panel_shows(app: &App, harness: &ControllerHarness) -> bool {
    let window_id = app.read(|ctx| harness.terminal.window_id(ctx));
    let first_row = harness.terminal.read(app, |view, ctx| {
        view.input()
            .as_ref(ctx)
            .queued_prompts_panel()
            .map(|panel| queue_row_position_id(panel.id(), 0))
    });
    first_row.is_some_and(|first_row| {
        app.read(|ctx| ctx.element_position_by_id_at_last_frame(window_id, first_row))
            .is_some()
    })
}

/// The agent the client addressed the prompt `text` to.
fn intended_agent_of(
    app: &App,
    conversation_id: AIConversationId,
    text: &str,
) -> Option<api::AgentType> {
    with_conversation(app, conversation_id, |conversation| {
        conversation
            .all_exchanges()
            .into_iter()
            .flat_map(|exchange| exchange.input.clone())
            .find_map(|input| match input {
                AIAgentInput::UserQuery {
                    query,
                    intended_agent,
                    ..
                } if query == text => intended_agent,
                _ => None,
            })
    })
}

/// Presses "Send now" on the conversation's first queued prompt.
fn send_now(app: &mut App, harness: &ControllerHarness, conversation_id: AIConversationId) {
    let query_id = app.read(|ctx| QueuedQueryModel::as_ref(ctx).queue(conversation_id)[0].id());
    let panel = harness
        .terminal
        .read(app, |view, ctx| {
            view.input().as_ref(ctx).queued_prompts_panel().cloned()
        })
        .expect("the input has the panel");
    panel.update(app, |panel, ctx| {
        panel.handle_action(&QueuedPromptsPanelAction::SendNow(query_id), ctx)
    });
}

/// Types a prompt while the harness watches its command in the agent view, which the input queues.
async fn typed_while_watched(app: &mut App, later_answers: Vec<Vec<u8>>) -> Watched {
    let watched = watched_in_the_agent_view(app, later_answers).await;
    type_prompt(app, &watched.pane.harness, TYPED);
    let_requests_arrive(app).await;
    watched
}

/// A prompt typed while the harness watches its command is queued, not sent, and the queued-prompts
/// panel shows. Once the command ends, the stream that closes the subtask releases the prompt; the
/// release cancels that stream, so the main model's answer to the command's end never shows. The
/// prompt goes out under the root, and the main model reads the command's result and the prompt in
/// the same input.
#[test]
fn a_prompt_typed_while_the_harness_watches_is_queued_and_goes_out_once_the_subtask_closes() {
    const ANSWER: &str = "Done.";
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        // The harness may or may not call the model in the stream the release cancels, so the
        // prompt's answer is the second or the third call.
        let watched = typed_while_watched(
            &mut app,
            vec![chat_answer(&[ANSWER]), chat_answer(&[ANSWER])],
        )
        .await;
        let conversation_id = watched.conversation_id;
        let harness = &watched.pane.harness;

        assert_eq!(
            queued(&app, conversation_id),
            [(TYPED.to_owned(), QueuedQueryOrigin::LrcAutoQueue)]
        );
        assert!(queued_prompts_panel_shows(&app, harness));
        assert_eq!(watched.pane.model_calls(), 1, "nothing is sent");
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(inputs, TYPED)),
            None
        );
        assert!(
            matches!(
                action_status(&app, harness, &watched.read),
                Some(AIActionStatus::RunningAsync)
            ),
            "the subtask's read keeps waiting"
        );

        watched.finish_command(&mut app);
        settle_slowly(&mut app, |app| {
            queue_len(app, conversation_id) == 0
                && task_of_exchange(app, conversation_id, |inputs| has_query(inputs, TYPED))
                    .is_some()
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        let_requests_arrive(&mut app).await;

        let root = optimistic_root_id(&app, conversation_id);
        let live: Vec<_> = with_conversation(&app, conversation_id, exchange_lines)
            .iter()
            .map(|line| watched.named(&app, line))
            .collect();
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(inputs, TYPED)),
            Some(root.clone()),
            "{live:#?}"
        );
        assert_eq!(
            intended_agent_of(&app, conversation_id, TYPED),
            Some(api::AgentType::Primary)
        );
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()],
            "the subtask closed"
        );
        assert!(
            live.iter()
                .any(|line| line == "cli:[result:read-1]:cancelled"),
            "the release cancels the stream that closed the subtask: {live:#?}"
        );
        let root_lines = lines(&next_request_task(&app, conversation_id, &root.to_string()));
        assert_eq!(
            root_lines
                .iter()
                .filter(|line| **line == format!("output:{ANSWER}"))
                .count(),
            1,
            "only the prompt's answer shows: {root_lines:#?}"
        );
        let calls = watched.pane.model_calls();
        let (result, after) = tool_result_and_after(&watched.pane.model_input(calls - 1));
        assert!(
            result.starts_with("Exit code: 0\nOutput:\n") && result.contains("listening on 3000"),
            "{result}"
        );
        assert!(
            matches!(after.as_slice(), [prompt] if prompt.ends_with(TYPED)),
            "{after:?} after {calls} model calls"
        );
    });
}

/// "Send now" on a prompt queued while the harness watches its command sends it at once to the
/// subtask: the client records it there for the CLI agent and cancels the subtask's waiting read,
/// and the harness reads the command again and hands the prompt to the subagent. The command keeps
/// running in the agent's hands.
#[test]
fn send_now_sends_a_prompt_queued_while_the_harness_watches_to_the_subagent() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let watched =
            typed_while_watched(&mut app, vec![chat_answer(&["It listens on 3000."])]).await;
        let conversation_id = watched.conversation_id;
        let harness = &watched.pane.harness;

        send_now(&mut app, harness, conversation_id);
        // The subagent answers with text alone, and the harness goes on reading the command.
        settle_slowly(&mut app, |app| {
            watched.pane.model_calls() == 2
                && subtask_read(app, conversation_id).is_some_and(|(_, read)| {
                    read.id != watched.read
                        && matches!(
                            action_status(app, harness, &read.id),
                            Some(AIActionStatus::RunningAsync)
                        )
                })
        })
        .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(queue_len(&app, conversation_id), 0);
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(inputs, TYPED)),
            Some(watched.subtask.clone())
        );
        assert_eq!(
            intended_agent_of(&app, conversation_id, TYPED),
            Some(api::AgentType::Cli)
        );
        assert_eq!(
            watched.result_of(&mut app, &watched.read).await,
            AIAgentActionResultType::ReadShellCommandOutput(
                ReadShellCommandOutputResult::Cancelled
            )
        );
        let tools: Vec<_> = watched.pane.bodies.lock().unwrap()[1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
            .collect();
        assert!(
            tools.iter().any(|tool| tool == "write_line"),
            "the subagent answers: {tools:?}"
        );
        let input = watched.pane.model_input(1);
        assert!(
            input.iter().any(|message| message["role"] == "user"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(TYPED))),
            "{input:#?}"
        );
        assert_eq!(watched.pane.model_calls(), 2);
        assert!(
            watched
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_agent_in_control(),
            "the command keeps running in the agent's hands"
        );
    });
}

/// A command the model runs for its subagent to interact with, whose answer without a call leaves
/// the command to the user.
const INTERACTIVE_RUN_ARGUMENTS: &str =
    r#"{"command": "npm run dev", "interactive": true, "task": "Start the server."}"#;

const COMMAND_ENDED: &str = "The command ended.";

/// A command the user holds after the subagent handed it over, while the subagent answers the
/// prompt the user had queued and then sent with "Send now". The third model call is the one that
/// answers the prompt, held until the returned guard is dropped; `then` answers the fourth.
async fn prompted_while_the_user_holds(
    app: &mut App,
    run_arguments: &str,
    then: &str,
) -> (Watched, HeldAnswers) {
    let Launched {
        pane,
        conversation_id,
        terminal_model,
        block_id,
        run,
        executed,
    } = Launched::start(
        app,
        run_arguments,
        ("npm run dev", "Password:"),
        vec![
            chat_call(
                "It asks for a password.",
                "call_hand",
                "hand_over_to_user",
                r#"{"reason": "Enter your password."}"#,
            ),
            chat_answer(&["It waits for your password."]),
            chat_answer(&[then]),
        ],
    )
    .await;
    let harness = &pane.harness;
    let hand_over = hand_over_offered(app, harness, conversation_id).await;
    app.update(|ctx| {
        QueuedQueryModel::handle(ctx).update(ctx, |queue, ctx| {
            queue.append(
                conversation_id,
                QueuedQuery::new(TYPED.to_owned(), QueuedQueryOrigin::LrcAutoQueue),
                ctx,
            )
        })
    });
    take_hand_over(app, harness, conversation_id, &terminal_model, &hand_over).await;
    assert_eq!(pane.model_calls(), 2);
    let held = pane.hold_answers();
    send_now(app, harness, conversation_id);
    settle_slowly(app, |_| pane.model_calls() == 3).await;
    let (subtask, _) = subtask_read(app, conversation_id).expect("the subtask");
    assert_eq!(
        task_of_exchange(app, conversation_id, |inputs| has_query(inputs, TYPED)),
        Some(subtask.clone())
    );
    let watched = Watched {
        pane,
        conversation_id,
        terminal_model,
        block_id,
        run,
        subtask,
        read: hand_over,
        _executed: executed,
    };
    (watched, held)
}

fn resumed_in(app: &App, conversation_id: AIConversationId) -> Option<TaskId> {
    task_of_exchange(app, conversation_id, |inputs| {
        inputs
            .iter()
            .any(|input| matches!(input, AIAgentInput::ResumeConversation { .. }))
    })
}

/// The main model heard of the command's end once, after the subagent answered the prompt, and the
/// subtask closed.
async fn assert_the_end_is_told_once(watched: &Watched, app: &mut App) {
    let conversation_id = watched.conversation_id;
    let root = optimistic_root_id(app, conversation_id);
    watched.until_status(app, ConversationStatus::Success).await;
    let_requests_arrive(app).await;
    let_requests_arrive(app).await;
    watched.until_status(app, ConversationStatus::Success).await;
    assert_eq!(
        next_request_task_ids(app, conversation_id),
        [root.to_string()],
        "the subtask closed"
    );
    assert_eq!(watched.pane.model_calls(), 4);
    assert_eq!(
        lines(&next_request_task(app, conversation_id, &root.to_string()))
            .last()
            .map(String::as_str),
        Some(format!("output:{COMMAND_ENDED}").as_str())
    );
}

/// The command ends while the subagent answers a prompt, and the answer leaves nothing that would
/// report the end: the client's resume waits for the answer and then reports it.
#[test]
fn a_held_command_ending_while_a_prompt_is_answered_is_reported_after_the_answer() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _hand_over = HandOverOffered::on();
        let (watched, answer) =
            prompted_while_the_user_holds(&mut app, INTERACTIVE_RUN_ARGUMENTS, COMMAND_ENDED).await;
        let panics = PanicLog::install();

        watched.finish_command(&mut app);
        let_requests_arrive(&mut app).await;
        assert_eq!(
            resumed_in(&app, watched.conversation_id),
            None,
            "one request at a time"
        );
        drop(answer);

        assert_the_end_is_told_once(&watched, &mut app).await;
        assert_eq!(
            resumed_in(&app, watched.conversation_id),
            Some(optimistic_root_id(&app, watched.conversation_id))
        );
        assert_eq!(panics.in_flight_assertions(), Vec::<String>::new());
    });
}

/// As above, with a command the subagent only waits for: the harness reads it again after the
/// answer, and that read reports the end without a resume.
#[test]
fn a_read_that_follows_the_answer_reports_the_end_in_place_of_the_resume() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _hand_over = HandOverOffered::on();
        let (watched, answer) =
            prompted_while_the_user_holds(&mut app, SHORT_RUN_ARGUMENTS, COMMAND_ENDED).await;

        watched.finish_command(&mut app);
        drop(answer);

        assert_the_end_is_told_once(&watched, &mut app).await;
        assert_eq!(resumed_in(&app, watched.conversation_id), None);
    });
}

/// Stopping the answer the resume waits for stops the turn: nothing is sent after it.
#[test]
fn stopping_the_answer_a_resume_waits_for_sends_no_resume() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _hand_over = HandOverOffered::on();
        let (watched, answer) =
            prompted_while_the_user_holds(&mut app, INTERACTIVE_RUN_ARGUMENTS, COMMAND_ENDED).await;
        let conversation_id = watched.conversation_id;

        watched.finish_command(&mut app);
        let_requests_arrive(&mut app).await;
        watched
            .pane
            .harness
            .update_controller(&mut app, |controller, ctx| {
                controller.cancel_conversation_progress(
                    conversation_id,
                    CancellationReason::ManuallyCancelled,
                    ctx,
                )
            });
        drop(answer);
        let_requests_arrive(&mut app).await;

        assert_eq!(resumed_in(&app, conversation_id), None);
        assert_eq!(watched.pane.model_calls(), 3);
        assert_eq!(
            conversation_status(&app, conversation_id),
            Some(ConversationStatus::Cancelled)
        );
    });
}

/// Giving the command back while the subagent answers a prompt takes effect at once, and the
/// subagent hears of it once it has answered.
#[test]
fn giving_a_command_back_while_a_prompt_is_answered_resumes_after_the_answer() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _hand_over = HandOverOffered::on();
        let (watched, answer) =
            prompted_while_the_user_holds(&mut app, INTERACTIVE_RUN_ARGUMENTS, "I see the prompt.")
                .await;
        let conversation_id = watched.conversation_id;
        let panics = PanicLog::install();

        watched.pane.harness.terminal.update(&mut app, |view, ctx| {
            view.handle_action(&TerminalAction::SetInputModeAgent, ctx)
        });

        let agent_in_control = || {
            watched
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .is_agent_in_control()
        };
        assert!(agent_in_control());
        let_requests_arrive(&mut app).await;
        assert_eq!(
            resumed_in(&app, conversation_id),
            None,
            "one request at a time"
        );
        drop(answer);
        settle_slowly(&mut app, |app| {
            watched.pane.model_calls() == 4
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(
            resumed_in(&app, conversation_id),
            Some(watched.subtask.clone())
        );
        assert_eq!(watched.pane.model_calls(), 4);
        assert!(agent_in_control());
        assert_eq!(panics.in_flight_assertions(), Vec::<String>::new());
    });
}

/// The conversation once the prompt typed while the harness watched its command has gone out on
/// its own: the harness closed the subtask in the prompt's answer, without having seen how the
/// command ended, and the main model read the prompt.
async fn assert_the_typed_prompt_closed_the_subtask(app: &mut App, watched: &Watched) {
    let conversation_id = watched.conversation_id;
    settle_slowly(app, |app| {
        queue_len(app, conversation_id) == 0
            && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
            && watched.pane.model_calls() == 2
    })
    .await;
    let_requests_arrive(app).await;

    let root = optimistic_root_id(app, conversation_id);
    assert_eq!(
        task_of_exchange(app, conversation_id, |inputs| has_query(inputs, TYPED)),
        Some(root.clone())
    );
    assert_eq!(
        intended_agent_of(app, conversation_id, TYPED),
        Some(api::AgentType::Primary)
    );
    assert_eq!(
        next_request_task_ids(app, conversation_id),
        [root.to_string()],
        "the subtask closed"
    );
    assert_eq!(watched.pane.model_calls(), 2, "one call answers the prompt");
    let (result, after) = tool_result_and_after(&watched.pane.model_input(1));
    assert!(
        result.contains("may have ended, or it may still be running"),
        "{result}"
    );
    assert!(
        matches!(after.as_slice(), [prompt] if prompt.ends_with(TYPED)),
        "{after:?}"
    );
}

async fn stop_twice(app: &mut App, watched: &Watched) {
    watched.stop(app);
    watched.result_of(app, &watched.read).await;
    watched.stop(app);
    let_requests_arrive(app).await;
}

/// After two Stops nothing more reaches the harness on its own, so the command's end sends the
/// queued prompt.
#[test]
fn a_prompt_queued_while_the_harness_watches_goes_out_when_the_command_ends_after_two_stops() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let watched = typed_while_watched(&mut app, vec![chat_answer(&["Running them."])]).await;
        stop_twice(&mut app, &watched).await;
        assert_eq!(queue_len(&app, watched.conversation_id), 1);
        assert_eq!(watched.pane.model_calls(), 1, "nothing is sent");

        watched.finish_command(&mut app);

        assert_the_typed_prompt_closed_the_subtask(&mut app, &watched).await;
    });
}

/// The inline agent view cancels the subtask's read when the command ends, so there too only the
/// command's end can send the queued prompt.
#[test]
fn a_prompt_queued_while_the_harness_watches_goes_out_when_the_command_ends_in_the_inline_view() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let watched = Watched::start(&mut app, vec![chat_answer(&["Running them."])]).await;
        let conversation_id = watched.conversation_id;
        watched.pane.harness.terminal.update(&mut app, |view, ctx| {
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
        type_prompt(&mut app, &watched.pane.harness, TYPED);
        assert_eq!(
            queued(&app, conversation_id),
            [(TYPED.to_owned(), QueuedQueryOrigin::LrcAutoQueue)]
        );

        watched.finish_command(&mut app);

        assert_the_typed_prompt_closed_the_subtask(&mut app, &watched).await;
    });
}

/// Every prompt queued behind the command reaches the model, however the command ended.
fn both_queued_prompts_reach_the_model(stopped: bool) {
    const SECOND: &str = "and commit the result";
    App::test((), move |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let watched = typed_while_watched(&mut app, vec![]).await;
        let conversation_id = watched.conversation_id;
        type_prompt(&mut app, &watched.pane.harness, SECOND);
        assert_eq!(queue_len(&app, conversation_id), 2);
        if stopped {
            stop_twice(&mut app, &watched).await;
        }

        watched.finish_command(&mut app);
        settle_slowly(&mut app, |app| {
            queue_len(app, conversation_id) == 0
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        let_requests_arrive(&mut app).await;

        let last = watched.pane.model_calls() - 1;
        let asked = watched
            .pane
            .model_input(last)
            .iter()
            .filter(|message| message["role"] == "user")
            .filter_map(|message| message["content"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let first = asked.find(TYPED);
        assert!(first.is_some(), "the model never reads {TYPED:?}: {asked}");
        assert!(
            first < asked.find(SECOND),
            "the model never reads {SECOND:?} after {TYPED:?}: {asked}"
        );
    });
}

#[test]
fn both_prompts_queued_while_the_harness_watches_reach_the_model_once_the_subtask_closes() {
    both_queued_prompts_reach_the_model(false);
}

#[test]
fn both_prompts_queued_while_the_harness_watches_reach_the_model_after_two_stops() {
    both_queued_prompts_reach_the_model(true);
}

#[path = "controller_native_harness_question_tests.rs"]
mod question_tests;
