//! Questions the user asks the harness about a command of their own while it runs, driven through
//! the controller: the footer's offer, the question's subtask, and how the subtask closes.

use std::cell::RefCell;
use std::rc::Rc;

use settings::Setting as _;

use super::*;
use crate::ai::native_harness::engine::AgentEngine;
use crate::settings::AISettings;
use crate::terminal::model::ansi::{
    CommandFinishedValue, CompletionMetadata, PrecmdValue, PromptMetadata,
};
use crate::terminal::model::block::Block;
use crate::workspace::{ToastStack, ToastStackEvent};

const QUESTION: &str = "what is it doing?";
const SECOND: &str = "which port does it use?";
const ANSWER: &str = "It serves the app.";
const WAITING: &str = "Let me wait for it to finish.";
const AFTER: &str = "did it work?";
const MAIN_ANSWER: &str = "It finished cleanly.";

const QUERY_TASK: &str = "Task: Answer the user's question below about this running command.";
const RECORD_OPENING: &str = "I was running this command in the terminal and asked a helper \
                              agent about it while it ran:\n\n<running_command>\nCommand: npm run \
                              dev\n</running_command>\n\nWhat I asked the helper, in order:\n\n";
const LAST_MESSAGE: &str = "The helper's last message to me:\n\n";
const ENDED_THERE: &str = "The helper's work ended there, before it could tell me how things \
                           turned out. Tell me now, briefly.";
const ALREADY_ANSWERED: &str =
    "The helper has already answered me. This is a record of what happened, not a request.";

/// The subagent's answer that waits up to 30 seconds for the command to change.
fn waits_for_the_command() -> Vec<u8> {
    chat_call(
        WAITING,
        "call_wait",
        "read_output",
        r#"{"wait_seconds": 30}"#,
    )
}

/// The record's result for the command `command_id` that the helper stopped watching before it was
/// seen to end.
fn unseen(command_id: &str) -> String {
    format!(
        "The command started, but the helper stopped watching it before it was seen to end, for \
         example because the user took the command over or stopped it, or the app restarted. The \
         command `{command_id}` may have ended, or it may still be running. Before you rely on \
         either, check with `read_command_output` with `command_id` `{command_id}` and \
         `wait_seconds` 0. After a restart, that read reports that no command has this id."
    )
}

/// The text of every toast shown from now on. Only the app registers the toast stack.
fn record_toasts(app: &mut App) -> Rc<RefCell<Vec<String>>> {
    let toasts = app.add_singleton_model(|_| ToastStack);
    let shown = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&shown);
    app.update(|ctx| {
        ctx.subscribe_to_model(&toasts, move |_, event, _| {
            if let ToastStackEvent::AddEphemeralToast { toast, .. }
            | ToastStackEvent::AddPersistentToast { toast, .. } = event
            {
                recorded.borrow_mut().push(toast.main_text().to_owned());
            }
        });
    });
    shown
}

/// A harness pane whose bootstrapped shell runs `npm run dev`, a command the user started.
struct UserCommand {
    pane: HarnessPane,
    terminal_model: Arc<FairMutex<TerminalModel>>,
    block_id: BlockId,
    toasts: Rc<RefCell<Vec<String>>>,
}

impl UserCommand {
    fn start(app: &mut App, script: Vec<Vec<u8>>) -> Self {
        let pane = HarnessPane::new(app, script);
        Self::in_pane(app, pane)
    }

    fn in_pane(app: &mut App, pane: HarnessPane) -> Self {
        let toasts = record_toasts(app);
        bootstrap(app, &pane.harness);
        let terminal_model = pane
            .harness
            .terminal
            .read(app, |view, _| view.model.clone());
        let block_id = {
            let mut model = terminal_model.lock();
            // Only a command started after the shell's first prompt can bring in the agent.
            let session_id = model
                .block_list()
                .active_block()
                .session_id()
                .map(|id| id.as_u64());
            model.command_finished(CommandFinishedValue {
                completion_metadata: CompletionMetadata::default(),
                session_id,
            });
            model.precmd_with_completion_metadata(PrecmdValue {
                completion_metadata: CompletionMetadata::default(),
                prompt_metadata: PromptMetadata {
                    session_id,
                    ..Default::default()
                },
            });
            model.simulate_long_running_block("npm run dev", "listening on 3000");
            model.active_block_id().clone()
        };
        Self {
            pane,
            terminal_model,
            block_id,
            toasts,
        }
    }

    fn harness(&self) -> &ControllerHarness {
        &self.pane.harness
    }

    /// Shows the footer below the command if it may show, as the view does once the command has
    /// run for a second.
    fn show_footer(&self, app: &mut App) {
        self.harness().terminal.update(app, |view, ctx| {
            view.apply_cli_agent_footer_visibility(true, ctx)
        });
    }

    /// Takes the footer's offer, as its "Use agent" button does.
    fn tag_in(&self, app: &mut App) {
        self.harness().terminal.update(app, |view, ctx| {
            view.handle_action(&TerminalAction::SetInputModeAgent, ctx)
        });
    }

    fn block<T>(&self, read: impl FnOnce(&Block) -> T) -> T {
        read(self.terminal_model.lock().block_list().active_block())
    }

    /// Types `text` into the input and waits for the turn that brings the model calls to
    /// `model_calls` to succeed.
    async fn ask(&self, app: &mut App, text: &str, model_calls: usize) -> AIConversationId {
        type_prompt(app, self.harness(), text);
        self.answered(app, model_calls).await
    }

    async fn answered(&self, app: &mut App, model_calls: usize) -> AIConversationId {
        let harness = self.harness();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let conversation = active_conversation(app, harness);
            let status = conversation.and_then(|id| conversation_status(app, id));
            if self.pane.model_calls() == model_calls && status == Some(ConversationStatus::Success)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "no answer: {} model calls, status {status:?}, exchanges {:?}, toasts {:?}",
                self.pane.model_calls(),
                conversation.map(|id| with_conversation(app, id, exchange_lines)),
                self.toasts.borrow()
            );
            Timer::after(Duration::from_millis(5)).await;
        }
        let_requests_arrive(app).await;
        active_conversation(app, harness).expect("the question opened a conversation")
    }

    /// Waits until the subagent's read of the command waits, after `model_calls` model calls.
    async fn until_the_subagent_waits(
        &self,
        app: &mut App,
        conversation_id: AIConversationId,
        model_calls: usize,
    ) -> AIAgentActionId {
        let harness = self.harness();
        settle_slowly(app, |app| {
            self.pane.model_calls() == model_calls
                && subtask_read(app, conversation_id).is_some_and(|(_, read)| {
                    matches!(
                        action_status(app, harness, &read.id),
                        Some(AIActionStatus::RunningAsync)
                    )
                })
        })
        .await;
        subtask_read(app, conversation_id)
            .expect("the subtask reads")
            .1
            .id
    }

    fn finish_command(&self, app: &mut App) {
        self.terminal_model.lock().finish_block();
        report_precmd(app, self.harness());
    }

    fn tool_names(&self, model_call: usize) -> Vec<String> {
        self.pane.bodies.lock().unwrap()[model_call]["tools"]
            .as_array()
            .map(|tools| {
                tools
                    .iter()
                    .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn active_conversation(app: &App, harness: &ControllerHarness) -> Option<AIConversationId> {
    app.read(|ctx| {
        BlocklistAIHistoryModel::as_ref(ctx).active_conversation_id(harness.terminal_id())
    })
}

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

fn cli_subtasks(app: &App, conversation_id: AIConversationId) -> Vec<TaskId> {
    with_conversation(app, conversation_id, |conversation| {
        conversation
            .all_tasks()
            .filter(|task| task.is_cli_subagent())
            .map(|task| task.id().clone())
            .collect()
    })
}

/// Whether the client sent `text` as a question about a running command, naming the model's call
/// `for_call` that ran it, if any.
fn asked_about_the_command(
    inputs: &[AIAgentInput],
    text: &str,
    for_call: Option<&AIAgentActionId>,
) -> bool {
    inputs.iter().any(|input| {
        matches!(
            input,
            AIAgentInput::UserQuery {
                query,
                running_command: Some(running),
                ..
            } if query == text && running.requested_command_id.as_ref() == for_call
        )
    })
}

fn user_texts(input: &[serde_json::Value]) -> Vec<String> {
    input
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| message["content"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// How many times a record of questions appears in a model input.
fn records_in(input: &[serde_json::Value]) -> usize {
    user_texts(input)
        .iter()
        .map(|text| text.matches(RECORD_OPENING).count())
        .sum()
}

fn in_inline_agent_view(app: &App, harness: &ControllerHarness) -> bool {
    harness.terminal.read(app, |view, ctx| {
        view.agent_view_controller().as_ref(ctx).is_inline()
    })
}

/// Offline, the footer offers the agent for a command the user started where the harness answers
/// the pane's next prompt, and not where the external agent does.
#[test]
fn offline_the_footer_offers_the_agent_for_a_command_the_user_started_where_the_harness_answers() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let command = UserCommand::start(&mut app, vec![]);
        assert!(command.block(Block::is_eligible_to_tag_in_agent));

        set_engine(&mut app, AgentEngine::DirectModel);
        command.show_footer(&mut app);
        assert!(footer_shown(&app, command.harness()));

        set_engine(&mut app, AgentEngine::ExternalAgent);
        command.show_footer(&mut app);
        assert!(!footer_shown(&app, command.harness()));
    });
}

/// Taking the footer's offer and asking sends the question about the command: the harness opens a
/// subtask for it that upgrades the client's own, the block shows the agent monitoring the command,
/// and the subagent answers in the subtask. A second question goes to the subagent, whose read of
/// the command then sees it end: the subtask closes and the main model answers once, reading the
/// questions as the user's message. A prompt after that goes to the root, whose model input holds
/// that record once and extends the main model's earlier input.
#[test]
fn a_question_about_a_command_of_the_user_s_goes_to_the_subagent_until_the_command_ends() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let command = UserCommand::start(
            &mut app,
            vec![
                chat_answer(&[ANSWER]),
                waits_for_the_command(),
                chat_answer(&[MAIN_ANSWER]),
                chat_answer(&["Yes."]),
            ],
        );
        let harness = command.harness();
        let (_recorder, task_events) = record_task_events(&mut app);
        command.show_footer(&mut app);
        assert!(footer_shown(&app, harness));

        command.tag_in(&mut app);
        assert!(command.block(Block::is_agent_tagged_in));
        assert!(!footer_shown(&app, harness));
        let conversation_id = command.ask(&mut app, QUESTION, 1).await;
        // Measured: the toasts the tag-in and the question show.
        assert_eq!(*command.toasts.borrow(), Vec::<String>::new());

        let [subtask] = cli_subtasks(&app, conversation_id)
            .try_into()
            .expect("one CLI subtask");
        let events = task_events.lock().unwrap().clone();
        assert!(
            events
                .iter()
                .any(|line| line.starts_with("upgraded:") && line.ends_with(&subtask.to_string())),
            "the harness's subtask upgrades the client's: {events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|line| line.starts_with("created_subtask:"))
                .count(),
            1,
            "{events:?}"
        );
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| {
                asked_about_the_command(inputs, QUESTION, None)
            }),
            Some(subtask.clone())
        );
        with_conversation(&app, conversation_id, |conversation| {
            let task = conversation.get_task(&subtask).expect("the subtask");
            assert_eq!(task.cli_subagent_block_id(), Some(command.block_id.clone()));
        });
        assert!(command.block(Block::is_agent_monitoring));
        assert_eq!(
            command.block(|block| block.cli_subagent_task_id().cloned()),
            Some(subtask.clone())
        );
        assert_eq!(
            lines(&next_request_task(
                &app,
                conversation_id,
                &subtask.to_string()
            )),
            [format!("user_query:{QUESTION}"), format!("output:{ANSWER}")]
        );
        let tools = command.tool_names(0);
        assert!(
            tools.iter().any(|tool| tool == "read_output")
                && !tools.iter().any(|tool| tool == "run_shell_command"),
            "the subagent answers: {tools:?}"
        );
        let first = user_texts(&command.pane.model_input(0));
        let first = first.last().expect("the subagent's input");
        assert!(
            first.starts_with(&format!(
                "{QUERY_TASK}\n\nCommand:\nnpm run dev\n\n{QUESTION}\n\nThe command is still \
                 running."
            )) && first.contains("listening on 3000"),
            "{first}"
        );
        // Measured: what the pane shows once the subagent answered and the command runs on.
        assert_eq!(
            (
                footer_shown(&app, harness),
                command.block(Block::is_agent_in_control),
                command.block(Block::is_agent_tagged_in),
            ),
            (false, true, false)
        );

        harness.send_prompt_in(&mut app, conversation_id, SECOND);
        command
            .until_the_subagent_waits(&mut app, conversation_id, 2)
            .await;
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(inputs, SECOND)),
            Some(subtask.clone())
        );
        let second = command.pane.model_input(1);
        assert!(
            user_texts(&second).iter().any(|text| text.contains(SECOND)),
            "{second:#?}"
        );

        command.finish_command(&mut app);
        command.answered(&mut app, 3).await;

        let root = optimistic_root_id(&app, conversation_id);
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()],
            "the subtask closed"
        );
        let root_lines = lines(&next_request_task(&app, conversation_id, &root.to_string()));
        assert_eq!(
            root_lines
                .iter()
                .filter(|line| **line == format!("output:{MAIN_ANSWER}"))
                .count(),
            1,
            "the main model answers once: {root_lines:#?}"
        );
        let main = command.pane.model_input(2);
        assert_eq!(records_in(&main), 1, "{main:#?}");
        let record = user_texts(&main).pop().expect("the record");
        assert!(
            record.starts_with(&format!(
                "{RECORD_OPENING}{QUESTION}\n\n{SECOND}\n\nExit code: 0\nOutput:\n"
            )) && record.ends_with(&format!("\n\n{LAST_MESSAGE}{WAITING}\n\n{ENDED_THERE}")),
            "{record}"
        );

        harness.send_prompt_in(&mut app, conversation_id, AFTER);
        command.answered(&mut app, 4).await;
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(inputs, AFTER)),
            Some(root)
        );
        let after = command.pane.model_input(3);
        assert_eq!(
            after[..main.len()],
            main[..],
            "the earlier input is a prefix"
        );
        assert_eq!(records_in(&after), 1);
    });
}

/// With the agent view on, as in the app, taking the offer opens the inline agent view, where the
/// questions go to the subagent as they do without it. When the command ends while the subagent
/// waits on it, the read ends cancelled, nothing reaches the harness, and the inline view closes;
/// the next prompt in the conversation goes to the root and closes the subtask as not having seen
/// the command end.
#[test]
fn in_the_inline_agent_view_the_next_prompt_after_the_command_ends_closes_the_question_unseen() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let command = UserCommand::start(
            &mut app,
            vec![
                chat_answer(&[ANSWER]),
                waits_for_the_command(),
                chat_answer(&[MAIN_ANSWER]),
            ],
        );
        let harness = command.harness();
        command.show_footer(&mut app);
        assert!(footer_shown(&app, harness));

        command.tag_in(&mut app);
        assert!(in_inline_agent_view(&app, harness));
        let conversation_id = command.ask(&mut app, QUESTION, 1).await;
        let [subtask] = cli_subtasks(&app, conversation_id)
            .try_into()
            .expect("one CLI subtask");
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| {
                asked_about_the_command(inputs, QUESTION, None)
            }),
            Some(subtask.clone())
        );
        type_prompt(&mut app, harness, SECOND);
        let read = command
            .until_the_subagent_waits(&mut app, conversation_id, 2)
            .await;
        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(inputs, SECOND)),
            Some(subtask)
        );

        command.finish_command(&mut app);
        let_requests_arrive(&mut app).await;
        // Measured: the read's result, the model calls, and whether the inline view stays open.
        assert_eq!(
            (
                action_result(&app, harness, &read).map(|result| result.result.clone()),
                command.pane.model_calls(),
                in_inline_agent_view(&app, harness),
            ),
            (
                Some(AIAgentActionResultType::ReadShellCommandOutput(
                    ReadShellCommandOutputResult::Cancelled
                )),
                2,
                false
            )
        );

        harness.send_prompt_in(&mut app, conversation_id, AFTER);
        command.answered(&mut app, 3).await;
        let root = optimistic_root_id(&app, conversation_id);
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()]
        );
        let main = command.pane.model_input(2);
        assert_eq!(records_in(&main), 1, "{main:#?}");
        let last = user_texts(&main).pop().expect("the record and the prompt");
        let record = format!(
            "{RECORD_OPENING}{QUESTION}\n\n{SECOND}\n\n{}\n\n{LAST_MESSAGE}{WAITING}\n\n\
             {ALREADY_ANSWERED}",
            unseen(&command.block_id.to_string())
        );
        assert!(
            last.starts_with(&format!("{record}\n\n")) && last.ends_with(AFTER),
            "{last}"
        );
    });
}

/// A conversation persisted after the subagent answered a question about a command of the user's,
/// with its id and the command's block id.
fn persisted_after_a_question() -> (AIConversationId, AgentConversation, String) {
    let persisted = Arc::new(Mutex::new(None));
    let saved = persisted.clone();
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let mut command = UserCommand::start(&mut app, vec![chat_answer(&[ANSWER])]);
        command.tag_in(&mut app);
        let conversation_id = command.ask(&mut app, QUESTION, 1).await;
        let snapshot = command
            .pane
            .persistence
            .latest(&mut app, conversation_id)
            .await;
        *saved.lock().unwrap() = Some((conversation_id, snapshot, command.block_id.to_string()));
    });
    let persisted = persisted.lock().unwrap().take();
    persisted.expect("persisted")
}

/// After a restart, the next prompt in a conversation whose subagent answered a question goes to the
/// root and closes the subtask as not having seen the command end; the main model reads the
/// question from the restored subtask.
#[test]
fn after_a_restore_the_next_prompt_closes_the_question_s_subtask_unseen() {
    let (conversation_id, snapshot, command_id) = persisted_after_a_question();
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let pane = restored_into(&mut app, snapshot, vec![chat_answer(&[MAIN_ANSWER])]);
        let root = optimistic_root_id(&app, conversation_id);

        pane.harness
            .send_prompt_in(&mut app, conversation_id, AFTER);
        settle_slowly(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(pane.model_calls(), 1);
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()]
        );
        let main = pane.model_input(0);
        assert_eq!(records_in(&main), 1, "{main:#?}");
        let last = user_texts(&main).pop().expect("the record and the prompt");
        let record = format!(
            "{RECORD_OPENING}{QUESTION}\n\n{}\n\n{LAST_MESSAGE}{ANSWER}\n\n{ALREADY_ANSWERED}",
            unseen(&command_id)
        );
        assert!(
            last.starts_with(&format!("{record}\n\n")) && last.ends_with(AFTER),
            "{last}"
        );
    });
}

/// What the client and the harness do with a question about a command the model ran, asked before
/// the command's snapshot came back.
#[derive(Debug, PartialEq)]
struct QuestionBeforeTheSnapshot {
    names_the_call: bool,
    cli_subtasks: usize,
    run_result: Option<String>,
    root_results: usize,
    model_calls: usize,
    exchanges: Vec<String>,
}

/// Measured: a prompt sent while the model's command runs before its snapshot asks about the command
/// and names the model's call. Sending it cancels the run, whose result reaches the harness with no
/// input; the harness gives the call one result, opens one subtask for the question, and the
/// subagent answers there.
#[test]
fn a_question_about_the_model_s_command_before_its_snapshot_names_the_call() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let Launched {
            pane,
            conversation_id,
            run,
            executed: _executed,
            ..
        } = Launched::start(
            &mut app,
            RUN_ARGUMENTS,
            ("npm run dev", "listening on 3000"),
            vec![chat_answer(&[ANSWER])],
        )
        .await;

        pane.harness
            .send_prompt_in(&mut app, conversation_id, QUESTION);
        // Long enough for the run's snapshot, which the executor takes two seconds after the
        // command starts.
        Timer::after(Duration::from_secs(3)).await;
        let_requests_arrive(&mut app).await;
        let_requests_arrive(&mut app).await;

        let root = optimistic_root_id(&app, conversation_id).to_string();
        let subtasks = cli_subtasks(&app, conversation_id);
        let subtask = subtasks
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        let observed = QuestionBeforeTheSnapshot {
            names_the_call: task_of_exchange(&app, conversation_id, |inputs| {
                asked_about_the_command(inputs, QUESTION, Some(&run))
            })
            .is_some(),
            cli_subtasks: subtasks.len(),
            run_result: action_result(&app, &pane.harness, &run)
                .map(|result| format!("{:?}", result.result)),
            root_results: lines(&next_request_task(&app, conversation_id, &root))
                .iter()
                .filter(|line| line.starts_with("tool_result:"))
                .count(),
            model_calls: pane.model_calls(),
            exchanges: with_conversation(&app, conversation_id, exchange_lines)
                .iter()
                .map(|line| line.replace(&root, "root").replace(&subtask, "cli"))
                .collect(),
        };
        assert_eq!(
            observed,
            QuestionBeforeTheSnapshot {
                names_the_call: true,
                cli_subtasks: 1,
                run_result: Some("RequestCommandOutput(CancelledBeforeExecution)".to_owned()),
                root_results: 1,
                model_calls: 2,
                exchanges: vec![
                    "root:[user_query:start the server]:success".to_owned(),
                    "root:[]:success".to_owned(),
                    format!("cli:[user_query:{QUESTION}]:success"),
                ],
            }
        );
    });
}

/// What Stop does on a command of the user's after the subagent answered a question about it.
#[derive(Debug, PartialEq)]
struct Stopped {
    control: Option<String>,
    still_running: bool,
    footer_shown: bool,
    model_calls: usize,
    next_request_tasks: usize,
}

/// Measured: Stop on a command of the user's that the subagent answered a question about gives the
/// command to the user and sends nothing; the subtask stays open, and the footer offers the command
/// back to the agent.
#[test]
fn stop_after_the_subagent_answered_a_question() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_mode = FeatureFlag::AgentMode.override_enabled(true);
        let command = UserCommand::start(&mut app, vec![chat_answer(&[ANSWER])]);
        let harness = command.harness();
        command.tag_in(&mut app);
        let conversation_id = command.ask(&mut app, QUESTION, 1).await;

        harness.terminal.update(&mut app, |view, ctx| {
            view.handle_action(&TerminalAction::CtrlC, ctx)
        });
        let_requests_arrive(&mut app).await;
        command.show_footer(&mut app);

        let observed = Stopped {
            control: command.block(|block| {
                block
                    .long_running_control_state()
                    .map(|state| format!("{state:?}"))
            }),
            still_running: command.block(Block::is_active_and_long_running),
            footer_shown: footer_shown(&app, harness),
            model_calls: command.pane.model_calls(),
            next_request_tasks: next_request_task_ids(&app, conversation_id).len(),
        };
        assert_eq!(
            observed,
            Stopped {
                control: Some("User { reason: Stop { should_auto_resume: true } }".to_owned()),
                still_running: true,
                footer_shown: true,
                model_calls: 1,
                next_request_tasks: 2,
            }
        );
    });
}

#[path = "controller_native_harness_question_failure_tests.rs"]
mod failure_tests;
