//! The CLI subtask the harness itself opens for a command that outlives its snapshot, driven
//! through the controller: every request the controller sends goes, offline, to the harness, which
//! calls a scripted model endpoint on loopback.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::ai::agent::AIAgentAction;

const PROMPT: &str = "is it still running?";
const RUN_ARGUMENTS: &str = r#"{"command": "npm run dev", "expected_duration_seconds": 300}"#;

/// The model's first answer: it runs the command with `arguments`.
fn runs_the_command(arguments: &str) -> Vec<u8> {
    chat_call(
        "Let me start it.",
        "call_run",
        "run_shell_command",
        arguments,
    )
}

/// A pane whose agent runs on the harness, against a model endpoint on loopback that answers its
/// calls with `script` in order.
struct HarnessPane {
    endpoint: mockito::ServerGuard,
    _chat: mockito::Mock,
    bodies: Arc<Mutex<Vec<serde_json::Value>>>,
    answers_held: Arc<AtomicBool>,
    harness: ControllerHarness,
    persistence: PersistenceLog,
}

/// Keeps the model endpoint from answering the calls it receives until dropped.
struct HeldAnswers(Arc<AtomicBool>);

impl Drop for HeldAnswers {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl HarnessPane {
    fn new(app: &mut App, script: Vec<Vec<u8>>) -> Self {
        let pane = Self::without_endpoint(app, script);
        pane.use_endpoint(app);
        pane
    }

    /// As [`Self::new`], with no model endpoint configured until [`Self::use_endpoint`].
    fn without_endpoint(app: &mut App, script: Vec<Vec<u8>>) -> Self {
        let mut endpoint = mockito::Server::new();
        let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let recorded = bodies.clone();
        let answers_held = Arc::new(AtomicBool::new(false));
        let held = answers_held.clone();
        let chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let call = {
                    let mut bodies = recorded.lock().unwrap();
                    bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                    bodies.len() - 1
                };
                while held.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                script
                    .get(call)
                    .cloned()
                    .unwrap_or_else(|| chat_answer(&["Nothing more."]))
            })
            .create();
        let harness = logged_out_pane(app);
        let persistence = PersistenceLog::install(app);
        register_recording_controller(app);
        // Once the command ends, the shell reports a working directory, and a request from a
        // session with one looks up the project's rules, which only the app registers.
        if !app.read(|ctx| ctx.has_singleton_model::<ProjectContextModel>()) {
            app.add_singleton_model(|_| ProjectContextModel::default());
        }
        Self {
            endpoint,
            _chat: chat,
            bodies,
            answers_held,
            harness,
            persistence,
        }
    }

    /// Points the pane's agent at the scripted endpoint.
    fn use_endpoint(&self, app: &mut App) {
        use_local_endpoint(app, &self.harness, &self.endpoint.url());
    }

    fn hold_answers(&self) -> HeldAnswers {
        self.answers_held.store(true, Ordering::SeqCst);
        HeldAnswers(self.answers_held.clone())
    }

    fn model_calls(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    /// The messages of the model call at `index`.
    fn model_input(&self, index: usize) -> Vec<serde_json::Value> {
        self.bodies.lock().unwrap()[index]["messages"]
            .as_array()
            .unwrap()
            .clone()
    }
}

/// The subtask's id and its latest call, a read the client runs.
fn subtask_read(app: &App, conversation_id: AIConversationId) -> Option<(TaskId, AIAgentAction)> {
    let root = optimistic_root_id(app, conversation_id);
    with_conversation(app, conversation_id, |conversation| {
        conversation
            .all_exchanges_by_task()
            .into_iter()
            .filter(|(task_id, _)| *task_id != root)
            .flat_map(|(task_id, exchanges)| {
                exchanges.into_iter().filter_map(move |exchange| {
                    let action = exchange
                        .output_status
                        .output()?
                        .get()
                        .actions()
                        .last()?
                        .clone();
                    Some((task_id.clone(), action))
                })
            })
            .last()
    })
}

/// An agent's command that the user approved and whose block runs `command`, showing `output`.
struct Launched {
    pane: HarnessPane,
    conversation_id: AIConversationId,
    terminal_model: Arc<FairMutex<TerminalModel>>,
    block_id: BlockId,
    run: AIAgentActionId,
    executed: ModelHandle<ExecutedCommands>,
}

impl Launched {
    /// The test pane has no shell, so the command's block is simulated in the terminal model and
    /// tied to the call, as the terminal ties an agent's command to its block; the snapshot and
    /// what follows it are the executor's own.
    async fn start(
        app: &mut App,
        run_arguments: &str,
        shown: (&str, &str),
        later_answers: Vec<Vec<u8>>,
    ) -> Self {
        Self::start_prepared(app, run_arguments, shown, later_answers, |_, _, _| {}).await
    }

    /// As [`Self::start`], with `prepare` run on the pane and its new conversation before the
    /// user's first prompt.
    async fn start_prepared(
        app: &mut App,
        run_arguments: &str,
        (command, output): (&str, &str),
        later_answers: Vec<Vec<u8>>,
        prepare: impl FnOnce(&mut App, &ControllerHarness, AIConversationId),
    ) -> Self {
        let mut script = vec![runs_the_command(run_arguments)];
        script.extend(later_answers);
        let pane = HarnessPane::new(app, script);
        Self::start_in(app, pane, (command, output), prepare).await
    }

    /// As [`Self::start_prepared`], in `pane`, whose script begins with the call that runs the
    /// command.
    async fn start_in(
        app: &mut App,
        pane: HarnessPane,
        (command, output): (&str, &str),
        prepare: impl FnOnce(&mut App, &ControllerHarness, AIConversationId),
    ) -> Self {
        let conversation_id = new_conversation(app, &pane.harness);
        prepare(app, &pane.harness, conversation_id);
        let (executed_recorder, executed) = record_executed_commands(app, &pane.harness);

        harness_request(
            app,
            &pane.harness,
            conversation_id,
            vec![user_query_input("start the server")],
        )
        .await;
        settle(app, |app| {
            matches!(
                conversation_status(app, conversation_id),
                Some(ConversationStatus::Blocked { .. })
            )
        })
        .await;
        let run = with_conversation(app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            output
                .actions()
                .next()
                .expect("the call is an action")
                .id
                .clone()
        });
        approve(app, &pane.harness, conversation_id, &run);
        settle(app, |_| !executed.lock().unwrap().is_empty()).await;
        let terminal_model = pane
            .harness
            .terminal
            .read(app, |view, _| view.model.clone());
        let block_id = {
            let mut model = terminal_model.lock();
            model.simulate_long_running_block(command, output);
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
        Self {
            pane,
            conversation_id,
            terminal_model,
            block_id,
            run,
            executed: executed_recorder,
        }
    }
}

/// An agent's command that outlived its snapshot, waited for by the harness under a CLI subtask:
/// the subtask's first read runs.
struct Watched {
    pane: HarnessPane,
    conversation_id: AIConversationId,
    terminal_model: Arc<FairMutex<TerminalModel>>,
    block_id: BlockId,
    run: AIAgentActionId,
    subtask: TaskId,
    read: AIAgentActionId,
    _executed: ModelHandle<ExecutedCommands>,
}

impl Watched {
    async fn start(app: &mut App, later_answers: Vec<Vec<u8>>) -> Self {
        Self::start_with(app, RUN_ARGUMENTS, later_answers).await
    }

    /// As [`Self::start`], with the model running the command with `run_arguments`.
    async fn start_with(app: &mut App, run_arguments: &str, later_answers: Vec<Vec<u8>>) -> Self {
        Self::start_prepared(app, run_arguments, later_answers, |_, _, _| {}).await
    }

    /// As [`Self::start_with`], with `prepare` run on the pane and its new conversation before the
    /// user's first prompt.
    async fn start_prepared(
        app: &mut App,
        run_arguments: &str,
        later_answers: Vec<Vec<u8>>,
        prepare: impl FnOnce(&mut App, &ControllerHarness, AIConversationId),
    ) -> Self {
        let launched = Launched::start_prepared(
            app,
            run_arguments,
            ("npm run dev", "listening on 3000"),
            later_answers,
            prepare,
        )
        .await;
        Self::watching(app, launched).await
    }

    /// As [`Self::start`], in `pane`, whose script begins with the call that runs the command.
    async fn start_in(app: &mut App, pane: HarnessPane) -> Self {
        let launched = Launched::start_in(
            app,
            pane,
            ("npm run dev", "listening on 3000"),
            |_, _, _| {},
        )
        .await;
        Self::watching(app, launched).await
    }

    /// Waits for the subtask's first read of the `launched` command.
    async fn watching(app: &mut App, launched: Launched) -> Self {
        let Launched {
            pane,
            conversation_id,
            terminal_model,
            block_id,
            run,
            executed,
        } = launched;
        let harness = &pane.harness;
        settle_slowly(app, |app| {
            subtask_read(app, conversation_id).is_some_and(|(_, read)| {
                matches!(
                    action_status(app, harness, &read.id),
                    Some(AIActionStatus::RunningAsync)
                )
            })
        })
        .await;
        let (subtask, read) = subtask_read(app, conversation_id).expect("the subtask reads");
        Self {
            pane,
            conversation_id,
            terminal_model,
            block_id,
            run,
            subtask,
            read: read.id,
            _executed: executed,
        }
    }

    fn toggle_control(&self, app: &mut App) {
        self.pane.harness.terminal.update(app, |view, ctx| {
            view.handle_action(&TerminalAction::ToggleLongRunningCommandControl, ctx)
        });
    }

    fn stop(&self, app: &mut App) {
        self.pane.harness.terminal.update(app, |view, ctx| {
            view.handle_action(&TerminalAction::CtrlC, ctx)
        });
    }

    fn finish_command(&self, app: &mut App) {
        self.terminal_model.lock().finish_block();
        report_precmd(app, &self.pane.harness);
    }

    async fn result_of(&self, app: &mut App, id: &AIAgentActionId) -> AIAgentActionResultType {
        let harness = &self.pane.harness;
        settle_slowly(app, |app| action_result(app, harness, id).is_some()).await;
        action_result(app, harness, id)
            .expect("the action ended")
            .result
            .clone()
    }

    async fn until_status(&self, app: &mut App, status: ConversationStatus) {
        let conversation_id = self.conversation_id;
        settle_slowly(app, |app| {
            conversation_status(app, conversation_id).as_ref() == Some(&status)
        })
        .await;
    }

    /// `text` with the ids this conversation was given written as names: `root`, `cli`, `run` and
    /// `read-1`.
    fn named(&self, app: &App, text: &str) -> String {
        text.replace(
            &optimistic_root_id(app, self.conversation_id).to_string(),
            "root",
        )
        .replace(&self.subtask.to_string(), "cli")
        .replace(&self.run.to_string(), "run")
        .replace(&self.read.to_string(), "read-1")
    }
}

/// The last `tool` message of a model input and the text of the messages after it.
fn tool_result_and_after(input: &[serde_json::Value]) -> (String, Vec<String>) {
    let index = input
        .iter()
        .rposition(|message| message["role"] == "tool")
        .expect("the input holds a tool result");
    (
        input[index]["content"].as_str().unwrap().to_owned(),
        input[index + 1..]
            .iter()
            .map(|message| message["content"].as_str().unwrap_or_default().to_owned())
            .collect(),
    )
}

/// The subtask's read runs in the subtask, the command's block is monitored by it, and once the
/// command ends the subtask closes and the model hears of the command once, in the same turn.
#[test]
fn the_harness_waits_on_a_long_command_in_a_cli_subtask() {
    App::test((), |mut app| async move {
        // The controller sends the follow-ups with the results from a background thread.
        let _offline = override_offline_on_all_threads(true);
        let mut watched = Watched::start(&mut app, vec![chat_answer(&["It stopped."])]).await;
        let conversation_id = watched.conversation_id;
        let root = optimistic_root_id(&app, conversation_id);

        let read = subtask_read(&app, conversation_id).unwrap().1;
        assert!(
            matches!(
                &read.action,
                AIAgentActionType::ReadShellCommandOutput {
                    block_id: reads,
                    delay: Some(ShellCommandDelay::OnCompletion),
                } if *reads == watched.block_id
            ),
            "{:?}",
            read.action
        );
        assert_ne!(watched.subtask, root);
        assert_eq!(read.task_id, watched.subtask);
        with_conversation(&app, conversation_id, |conversation| {
            let task = conversation
                .get_task(&watched.subtask)
                .expect("the subtask");
            assert!(task.is_cli_subagent());
            assert_eq!(task.cli_subagent_block_id(), Some(watched.block_id.clone()));
        });
        assert_eq!(
            watched
                .terminal_model
                .lock()
                .block_list()
                .active_block()
                .cli_subagent_task_id(),
            Some(&watched.subtask),
            "the subtask monitors the command's block"
        );
        assert_eq!(watched.pane.model_calls(), 1, "the wait calls no model");
        assert_eq!(
            conversation_status(&app, conversation_id),
            Some(ConversationStatus::InProgress)
        );

        watched.finish_command(&mut app);
        watched
            .until_status(&mut app, ConversationStatus::Success)
            .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(watched.pane.model_calls(), 2);
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()],
            "a closed subtask no longer travels"
        );
        let root_lines: Vec<_> =
            lines(&next_request_task(&app, conversation_id, &root.to_string()))
                .iter()
                .map(|line| watched.named(&app, line))
                .collect();
        assert_eq!(
            root_lines[..4],
            [
                "user_query:start the server",
                "output:Let me start it.",
                "tool_call:run",
                "tool_result:run",
            ]
        );
        assert!(root_lines[4].starts_with("tool_call:"), "{root_lines:?}");
        assert_eq!(
            root_lines[5],
            root_lines[4].replace("tool_call:", "tool_result:")
        );
        assert_eq!(root_lines[6..], ["output:It stopped."]);
        assert_eq!(
            with_conversation(&app, conversation_id, |conversation| conversation
                .is_subagent_task_finished(&watched.subtask)
                .ok()),
            Some(true)
        );
        let first = watched.pane.model_input(0);
        let second = watched.pane.model_input(1);
        assert!(second.starts_with(&first), "{second:#?}");
        let added = &second[first.len()..];
        assert_eq!(added.len(), 2, "one call and one result: {added:#?}");
        assert_eq!(added[0]["tool_calls"][0]["id"], "call_run");
        assert_eq!(added[0]["tool_calls"].as_array().map(Vec::len), Some(1));
        assert_eq!(added[1]["tool_call_id"], "call_run");
        let result = added[1]["content"].as_str().unwrap();
        assert!(
            result.starts_with("Exit code: 0\nOutput:\n") && result.contains("listening on 3000"),
            "{result}"
        );

        let restored = restore(
            watched
                .pane
                .persistence
                .latest(&mut app, conversation_id)
                .await,
        );
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id)),
            "the restored conversation sends the same history"
        );
        assert_eq!(
            restored.is_subagent_task_finished(&watched.subtask).ok(),
            Some(true)
        );
    });
}

/// After two Stops end the command, the prompt is recorded under the root; the harness closes the
/// subtask in the answer to it, which adds no AI block of its own.
#[test]
fn a_prompt_after_two_stops_closes_the_subtask_in_its_answer() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut watched = Watched::start(&mut app, vec![chat_answer(&["It was stopped."])]).await;
        let conversation_id = watched.conversation_id;
        let root = optimistic_root_id(&app, conversation_id);
        watched.stop(&mut app);
        watched.result_of(&mut app, &watched.read).await;
        watched.stop(&mut app);
        let_requests_arrive(&mut app).await;
        watched.finish_command(&mut app);
        let_requests_arrive(&mut app).await;
        assert_eq!(watched.pane.model_calls(), 1, "nothing is sent");
        let blocks_before = ai_block_count(&app, &watched.pane.harness);

        watched
            .pane
            .harness
            .send_prompt_in(&mut app, conversation_id, PROMPT);
        watched
            .until_status(&mut app, ConversationStatus::Success)
            .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(
            task_of_exchange(&app, conversation_id, |inputs| has_query(inputs, PROMPT)),
            Some(root.clone())
        );
        assert_eq!(
            watched.pane.model_calls(),
            2,
            "one model call answers the prompt"
        );
        assert_eq!(
            ai_block_count(&app, &watched.pane.harness),
            blocks_before + 1,
            "the prompt's own block, and none for the close"
        );
        let (result, after) = tool_result_and_after(&watched.pane.model_input(1));
        assert!(
            result.contains("may have ended, or it may still be running"),
            "{result}"
        );
        assert!(
            matches!(after.as_slice(), [prompt] if prompt.ends_with(PROMPT)),
            "{after:?}"
        );
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()]
        );
        let root_lines = lines(&next_request_task(&app, conversation_id, &root.to_string()));
        assert_eq!(
            root_lines[root_lines.len() - 2..],
            [
                format!("user_query:{PROMPT}"),
                "output:It was stopped.".to_owned()
            ]
        );
        let live: Vec<_> = with_conversation(&app, conversation_id, exchange_lines)
            .iter()
            .map(|line| watched.named(&app, line))
            .collect();
        let restored = restore(
            watched
                .pane
                .persistence
                .latest(&mut app, conversation_id)
                .await,
        );
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id))
        );
        let restored_lines: Vec<_> = exchange_lines(&restored)
            .iter()
            .map(|line| watched.named(&app, line))
            .collect();
        assert_eq!(
            live,
            [
                "root:[user_query:start the server]:success",
                "root:[result:run]:success",
                "cli:[]:success",
                &format!("root:[result:read-1,user_query:{PROMPT}]:success"),
            ]
        );
        assert_eq!(
            restored_lines,
            [
                "root:[user_query:start the server]:success",
                "root:[result:run]:success",
                "cli:[]:cancelled",
                &format!("root:[user_query:{PROMPT}]:success"),
            ]
        );
    });
}

/// A conversation persisted while the harness's subtask read the command, with the pane's
/// conversation id.
fn persisted_while_watched() -> (AIConversationId, AgentConversation) {
    let persisted = Arc::new(Mutex::new(None));
    let saved = persisted.clone();
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut watched = Watched::start(&mut app, vec![]).await;
        let conversation_id = watched.conversation_id;
        let snapshot = watched
            .pane
            .persistence
            .latest(&mut app, conversation_id)
            .await;
        *saved.lock().unwrap() = Some((conversation_id, snapshot));
    });
    let persisted = persisted.lock().unwrap().take();
    persisted.expect("persisted")
}

/// A fresh harness pane that restored `snapshot`. The command's block did not survive the restart.
fn restored_into(app: &mut App, snapshot: AgentConversation, script: Vec<Vec<u8>>) -> HarnessPane {
    let pane = HarnessPane::new(app, script);
    let terminal_id = pane.harness.terminal_id();
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.restore_conversations(terminal_id, vec![restore(snapshot)], ctx)
        })
    });
    pane
}

#[test]
fn a_prompt_after_a_restore_closes_the_subtask_in_its_answer() {
    let (conversation_id, snapshot) = persisted_while_watched();
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut pane = restored_into(
            &mut app,
            snapshot,
            vec![chat_answer(&["It was stopped by the restart."])],
        );
        let root = optimistic_root_id(&app, conversation_id);
        assert_eq!(ai_block_count(&app, &pane.harness), 0);

        pane.harness
            .send_prompt_in(&mut app, conversation_id, PROMPT);
        settle_slowly(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(pane.model_calls(), 1, "one model call answers the prompt");
        assert_eq!(ai_block_count(&app, &pane.harness), 1);
        let (result, after) = tool_result_and_after(&pane.model_input(0));
        assert!(
            result.contains("After a restart, that read reports that no command has this id."),
            "{result}"
        );
        assert!(
            matches!(after.as_slice(), [prompt] if prompt.ends_with(PROMPT)),
            "{after:?}"
        );
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()]
        );
        let restored = restore(pane.persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id))
        );
    });
}

/// Handing control back resumes the conversation under the subtask, and the harness reads the
/// command again there instead of calling the model.
#[test]
fn handing_control_back_reads_the_command_again_in_the_subtask() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let watched = Watched::start(&mut app, vec![chat_answer(&["It stopped."])]).await;
        let conversation_id = watched.conversation_id;
        watched.toggle_control(&mut app);
        assert_eq!(
            watched.result_of(&mut app, &watched.read).await,
            AIAgentActionResultType::ReadShellCommandOutput(
                ReadShellCommandOutputResult::Cancelled
            )
        );

        watched.toggle_control(&mut app);
        let harness = &watched.pane.harness;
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

        let (task, read) = subtask_read(&app, conversation_id).unwrap();
        assert_eq!(task, watched.subtask);
        assert!(
            matches!(
                &read.action,
                AIAgentActionType::ReadShellCommandOutput { block_id, .. }
                    if *block_id == watched.block_id
            ),
            "{:?}",
            read.action
        );
        assert_eq!(
            watched.pane.model_calls(),
            1,
            "the hand-back calls no model"
        );
        let subtask_lines = lines(&next_request_task(
            &app,
            conversation_id,
            &watched.subtask.to_string(),
        ));
        assert_eq!(
            subtask_lines
                .iter()
                .filter(|line| **line == format!("tool_result:{first_read}"))
                .count(),
            1,
            "the cancelled read has one result: {subtask_lines:?}"
        );

        watched.finish_command(&mut app);
        watched
            .until_status(&mut app, ConversationStatus::Success)
            .await;
        assert_eq!(watched.pane.model_calls(), 2);
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [optimistic_root_id(&app, conversation_id).to_string()]
        );
    });
}

/// A wait the app's restart interrupted, then resumed: only the interrupted turn restores as
/// cancelled, and every turn from the resume on restores as it ended.
#[test]
fn a_wait_resumed_after_a_restart_restores_only_the_interrupted_turn_as_cancelled() {
    let (conversation_id, snapshot) = persisted_while_watched();
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut pane = restored_into(
            &mut app,
            snapshot,
            vec![
                chat_answer(&["The server is gone."]),
                chat_answer(&["Sure."]),
            ],
        );
        let root = optimistic_root_id(&app, conversation_id);
        let (subtask, first_read) = subtask_read(&app, conversation_id).expect("the subtask");
        let run = with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            output.actions().next().expect("the run call").id.clone()
        });

        pane.harness.update_controller(&mut app, |controller, ctx| {
            controller.resume_conversation(conversation_id, vec![], ctx)
        });
        settle_slowly(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        let_requests_arrive(&mut app).await;
        let (_, second_read) = subtask_read(&app, conversation_id).expect("the subtask");
        assert_ne!(second_read.id, first_read.id);
        assert_eq!(
            pane.model_calls(),
            1,
            "the read finds no command and the model hears of it"
        );
        let (result, _) = tool_result_and_after(&pane.model_input(0));
        assert!(
            result.starts_with(
                "Error: the command started, and then the terminal no longer had a command with \
                 the id"
            ),
            "{result}"
        );
        pane.harness
            .send_prompt_in(&mut app, conversation_id, "thanks");
        settle_slowly(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
                && pane.model_calls() == 2
        })
        .await;
        let_requests_arrive(&mut app).await;

        let restored = restore(pane.persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            task_lines(restored.compute_active_tasks()),
            task_lines(next_request_tasks(&app, conversation_id))
        );
        let named = |line: &String| {
            line.replace(&root.to_string(), "root")
                .replace(&subtask.to_string(), "cli")
                .replace(&run.to_string(), "run")
                .replace(&first_read.id.to_string(), "read-1")
                .replace(&second_read.id.to_string(), "read-2")
        };
        assert_eq!(
            exchange_lines(&restored)
                .iter()
                .map(named)
                .collect::<Vec<_>>(),
            [
                "root:[user_query:start the server]:success",
                "root:[result:run]:success",
                "cli:[result:read-1]:cancelled",
                "cli:[]:success",
                "cli:[result:read-2]:success",
                "root:[]:success",
                "root:[user_query:thanks]:success",
            ],
            "the cancel of the read the restart cut short restores with the turn that sent it"
        );
    });
}

#[path = "controller_native_harness_subagent_tests.rs"]
mod subagent_tests;

#[path = "controller_native_harness_monitoring_tests.rs"]
mod monitoring_tests;
