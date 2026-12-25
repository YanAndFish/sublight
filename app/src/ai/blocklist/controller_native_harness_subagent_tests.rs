//! The subagent the harness calls for a command it stopped waiting on, driven through the
//! controller: its calls run as actions of the command's subtask, and the command's end closes it.

use std::sync::atomic::{AtomicUsize, Ordering};

use ai::agent::action::AIAgentPtyWriteMode;
use settings::Setting as _;

use super::*;
use crate::ai::native_harness::engine::AgentEngine;
use crate::settings::AISettings;

/// A command the model expects to take two seconds, so the first read of its subtask ends at the
/// deadline and the subagent takes over.
const SHORT_RUN_ARGUMENTS: &str = r#"{"command": "npm run dev", "expected_duration_seconds": 2}"#;

const SUMMARY: &str = "Confirmed the prompt; the server listens on 3000.";

/// The names of the tools the model call at `index` offered.
fn offered_tools(pane: &HarnessPane, index: usize) -> Vec<String> {
    pane.bodies.lock().unwrap()[index]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The content of the `tool` message for `call_id` in a model input.
fn tool_text(input: &[serde_json::Value], call_id: &str) -> String {
    input
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == call_id)
        .and_then(|message| message["content"].as_str())
        .unwrap_or_else(|| panic!("no result for {call_id} in {input:#?}"))
        .to_owned()
}

/// The subagent's latest read of the command is waiting for it to end.
fn subagent_read_waits(
    app: &App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    write: &AIAgentActionId,
) -> bool {
    subtask_read(app, conversation_id).is_some_and(|(_, action)| {
        action.id != *write
            && matches!(
                action.action,
                AIAgentActionType::ReadShellCommandOutput { .. }
            )
            && matches!(
                action_status(app, harness, &action.id),
                Some(AIActionStatus::RunningAsync)
            )
    })
}

#[test]
fn past_its_time_the_subagent_writes_to_the_command_and_the_command_s_end_closes_the_subtask() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut watched = Watched::start_with(
            &mut app,
            SHORT_RUN_ARGUMENTS,
            vec![
                chat_call(
                    "It asks to confirm.",
                    "call_write",
                    "write_line",
                    r#"{"text": "y"}"#,
                ),
                chat_call(SUMMARY, "call_read", "read_output", "{}"),
                chat_answer(&["The server stopped."]),
            ],
        )
        .await;
        let conversation_id = watched.conversation_id;
        let root = optimistic_root_id(&app, conversation_id);
        let harness = &watched.pane.harness;

        settle_slowly(&mut app, |app| {
            subtask_read(app, conversation_id).is_some_and(|(_, action)| {
                action.action.is_write_to_shell_command()
                    && matches!(
                        action_status(app, harness, &action.id),
                        Some(AIActionStatus::Blocked)
                    )
            })
        })
        .await;
        let (task, write) = subtask_read(&app, conversation_id).unwrap();
        assert_eq!(task, watched.subtask);
        assert_eq!(write.task_id, watched.subtask);
        assert!(
            matches!(
                &write.action,
                AIAgentActionType::WriteToLongRunningShellCommand { block_id, input, mode }
                    if *block_id == watched.block_id
                        && input.as_ref() == b"y\r"
                        && *mode == AIAgentPtyWriteMode::Raw
            ),
            "{:?}",
            write.action
        );
        assert_eq!(watched.pane.model_calls(), 2);
        // The client declares the hand-over for the CLI agent only with this flag, which tests leave
        // off.
        let hand_over = FeatureFlag::TransferControlTool
            .is_enabled()
            .then_some("hand_over_to_user");
        let expected: Vec<_> = ["write_line", "write_text", "press_keys", "read_output"]
            .into_iter()
            .chain(hand_over)
            .collect();
        assert_eq!(offered_tools(&watched.pane, 1), expected);
        let first = watched.pane.model_input(1);
        assert!(
            first[1]["content"]
                .as_str()
                .unwrap()
                .starts_with("Task: Wait for this command to end.\n\nCommand:\nnpm run dev\n\n"),
            "{first:#?}"
        );

        approve(&mut app, harness, conversation_id, &write.id);
        settle_slowly(&mut app, |app| {
            subagent_read_waits(app, harness, conversation_id, &write.id)
        })
        .await;
        assert_eq!(
            watched.pane.model_calls(),
            3,
            "the subtask stays open while the command runs"
        );
        watched.finish_command(&mut app);
        watched
            .until_status(&mut app, ConversationStatus::Success)
            .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(
            watched.pane.model_calls(),
            4,
            "the subagent twice, then the main model"
        );
        let second = watched.pane.model_input(2);
        assert!(second.starts_with(&first[..2]), "{second:#?}");
        assert!(
            tool_text(&second, "call_write").starts_with("The command is still running.\n"),
            "{second:#?}"
        );
        let main = watched.pane.model_input(3);
        let closed = tool_text(&main, "call_run");
        assert!(
            closed.starts_with("Exit code: 0\nOutput:\n")
                && closed.contains(
                    "\n\nInput sent to the command while it ran, in order:\n- write_line \"y\""
                )
                && closed.ends_with(&format!("\n\n{SUMMARY}")),
            "{closed}"
        );
        assert!(main.starts_with(&watched.pane.model_input(0)));
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()],
            "a closed subtask no longer travels"
        );
        let root_lines = lines(&next_request_task(&app, conversation_id, &root.to_string()));
        assert_eq!(
            root_lines.last().map(String::as_str),
            Some("output:The server stopped.")
        );
        assert_eq!(
            with_conversation(&app, conversation_id, |conversation| conversation
                .is_subagent_task_finished(&watched.subtask)
                .ok()),
            Some(true)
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
    });
}

/// Past its time the subagent answers without a call. The harness reads the command on, the turn
/// waits for it, and once it ends the main model hears how it came out, with no prompt from the
/// user.
#[test]
fn an_answer_without_a_call_leaves_the_command_watched_until_its_end_reaches_the_main_model() {
    const STOPPED: &str = "The server is up; nothing to do.";
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut watched = Watched::start_with(
            &mut app,
            SHORT_RUN_ARGUMENTS,
            vec![
                chat_answer(&[STOPPED]),
                chat_answer(&["The server stopped."]),
            ],
        )
        .await;
        let conversation_id = watched.conversation_id;
        let root = optimistic_root_id(&app, conversation_id);
        let harness = &watched.pane.harness;
        let first_read = watched.read.clone();

        settle_slowly(&mut app, |app| {
            subtask_read(app, conversation_id).is_some_and(|(_, action)| {
                action.id != first_read
                    && matches!(
                        action.action,
                        AIAgentActionType::ReadShellCommandOutput {
                            delay: Some(ShellCommandDelay::OnCompletion),
                            ..
                        }
                    )
                    && matches!(
                        action_status(app, harness, &action.id),
                        Some(AIActionStatus::RunningAsync)
                    )
            })
        })
        .await;
        assert_eq!(watched.pane.model_calls(), 2);
        assert_eq!(
            conversation_status(&app, conversation_id),
            Some(ConversationStatus::InProgress),
            "the turn waits for the command"
        );

        watched.finish_command(&mut app);
        watched
            .until_status(&mut app, ConversationStatus::Success)
            .await;
        let_requests_arrive(&mut app).await;

        assert_eq!(
            watched.pane.model_calls(),
            3,
            "the subagent once, then the main model"
        );
        let main = watched.pane.model_input(2);
        let closed = tool_text(&main, "call_run");
        assert!(
            closed.starts_with("Exit code: 0\nOutput:\n")
                && closed.contains("listening on 3000")
                && closed.ends_with(&format!("\n\n{STOPPED}")),
            "{closed}"
        );
        assert!(main.starts_with(&watched.pane.model_input(0)));
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()],
            "a closed subtask no longer travels"
        );
        let root_lines = lines(&next_request_task(&app, conversation_id, &root.to_string()));
        assert_eq!(
            root_lines.last().map(String::as_str),
            Some("output:The server stopped.")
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
    });
}

const INTERACTIVE_RUN_ARGUMENTS: &str = r#"{"command": "python3", "interactive": true, "task": "Print 2 + 2, then leave the interpreter open."}"#;

#[test]
fn an_interactive_command_opens_its_subtask_straight_into_the_subagent_s_first_write() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut launched = Launched::start(
            &mut app,
            INTERACTIVE_RUN_ARGUMENTS,
            ("python3", ">>> "),
            vec![
                chat_call(
                    "The interpreter is ready.",
                    "call_write",
                    "write_line",
                    r#"{"text": "print(2 + 2)"}"#,
                ),
                chat_call("It printed 4.", "call_read", "read_output", "{}"),
                chat_answer(&["Python printed 4."]),
            ],
        )
        .await;
        let conversation_id = launched.conversation_id;
        let root = optimistic_root_id(&app, conversation_id);
        let harness = &launched.pane.harness;

        settle_slowly(&mut app, |app| {
            subtask_read(app, conversation_id).is_some_and(|(_, action)| {
                matches!(
                    action_status(app, harness, &action.id),
                    Some(AIActionStatus::Blocked)
                )
            })
        })
        .await;
        let (subtask, write) = subtask_read(&app, conversation_id).unwrap();
        assert!(
            matches!(
                &write.action,
                AIAgentActionType::WriteToLongRunningShellCommand { block_id, input, mode }
                    if *block_id == launched.block_id
                        && input.as_ref() == b"print(2 + 2)\r"
                        && *mode == AIAgentPtyWriteMode::Raw
            ),
            "{:?}",
            write.action
        );
        assert_eq!(write.task_id, subtask);
        with_conversation(&app, conversation_id, |conversation| {
            let task = conversation.get_task(&subtask).expect("the subtask");
            assert!(task.is_cli_subagent());
            assert_eq!(
                task.cli_subagent_block_id(),
                Some(launched.block_id.clone())
            );
        });
        assert_eq!(
            lines(&next_request_task(
                &app,
                conversation_id,
                &subtask.to_string()
            )),
            [
                "output:The interpreter is ready.".to_owned(),
                format!("tool_call:{}", write.id),
            ],
            "no read comes before the subagent's first write"
        );
        let named = |line: &String| {
            line.replace(&root.to_string(), "root")
                .replace(&subtask.to_string(), "cli")
                .replace(&launched.run.to_string(), "run")
        };
        assert_eq!(
            with_conversation(&app, conversation_id, exchange_lines)
                .iter()
                .map(named)
                .collect::<Vec<_>>(),
            [
                "root:[user_query:start the server]:success",
                "root:[result:run]:success",
                "cli:[]:success",
            ],
            "the subtask is made in the stream that answers the command's snapshot"
        );
        assert_eq!(launched.pane.model_calls(), 2);
        let first = launched.pane.model_input(1);
        assert!(
            first[1]["content"].as_str().unwrap().starts_with(
                "Task: Print 2 + 2, then leave the interpreter open.\n\nCommand:\npython3\n\n\
                 The command is still running.\n"
            ),
            "{first:#?}"
        );

        approve(&mut app, harness, conversation_id, &write.id);
        settle_slowly(&mut app, |app| {
            subagent_read_waits(app, harness, conversation_id, &write.id)
        })
        .await;
        assert_eq!(
            launched.pane.model_calls(),
            3,
            "the subtask stays open while the command runs"
        );
        launched.terminal_model.lock().finish_block();
        report_precmd(&mut app, harness);
        settle_slowly(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
                && launched.pane.model_calls() == 4
        })
        .await;
        let_requests_arrive(&mut app).await;

        let main = launched.pane.model_input(3);
        let closed = tool_text(&main, "call_run");
        assert!(
            closed.starts_with("Exit code: 0\nOutput:\n")
                && closed.contains(
                    "\n\nInput sent to the command while it ran, in order:\n- write_line \
                     \"print(2 + 2)\""
                )
                && closed.ends_with("\n\nIt printed 4."),
            "{closed}"
        );
        assert!(main.starts_with(&launched.pane.model_input(0)));
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            [root.to_string()],
            "a closed subtask no longer travels"
        );
        let restored = restore(
            launched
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
    });
}

const FIRST_MODEL: &str = "first-model";
const FIRST_MODEL_ID: &str = "00000000-0000-4000-8000-00000000f125";

/// A second endpoint, added before the one the pane's agent uses and so first in the list, which
/// counts the calls it gets.
struct FirstEndpoint {
    _endpoint: mockito::ServerGuard,
    _chat: mockito::Mock,
    calls: Arc<AtomicUsize>,
}

impl FirstEndpoint {
    fn add(app: &mut App) -> Self {
        let mut endpoint = mockito::Server::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                chat_answer(&["The first endpoint answers."])
            })
            .create();
        app.update(|ctx| {
            custom_endpoints::add(
                CustomEndpointParams {
                    name: "First endpoint".to_owned(),
                    url: format!("{}/v1", endpoint.url()),
                    api_key: String::new(),
                    models: vec![(
                        FIRST_MODEL.to_owned(),
                        None,
                        Some(FIRST_MODEL_ID.to_owned()),
                        None,
                    )],
                    schema: CustomEndpointSchema::OpenaiChatCompletions,
                },
                ctx,
            )
        })
        .expect("a local endpoint without a key is saved");
        Self {
            _endpoint: endpoint,
            _chat: chat,
            calls,
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// A watched command of an agent on the second endpoint of the list, with no model chosen for the
/// subagent.
async fn watched_on_the_second_endpoint(app: &mut App) -> (Watched, FirstEndpoint) {
    let pane = HarnessPane::without_endpoint(
        app,
        vec![
            runs_the_command(SHORT_RUN_ARGUMENTS),
            chat_answer(&[SUMMARY]),
        ],
    );
    let first = FirstEndpoint::add(app);
    pane.use_endpoint(app);
    (Watched::start_in(app, pane).await, first)
}

/// The subagent's call, the second of the conversation, goes to the model the pane's agent uses.
async fn assert_the_subagent_calls_the_agent_s_model(
    watched: &Watched,
    first: &FirstEndpoint,
    app: &mut App,
) {
    settle_slowly(app, |_| watched.pane.model_calls() + first.calls() == 2).await;
    assert_eq!(first.calls(), 0);
    let models: Vec<_> = watched
        .pane
        .bodies
        .lock()
        .unwrap()
        .iter()
        .map(|body| body["model"].clone())
        .collect();
    assert_eq!(models, [LOCAL_MODEL, LOCAL_MODEL]);
}

/// Offline, with no model chosen for the subagent, it calls the model the pane's agent uses, not
/// the first model of the list.
#[test]
fn offline_the_subagent_calls_the_pane_s_model_when_none_was_chosen_for_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let (watched, first) = watched_on_the_second_endpoint(&mut app).await;

        assert_the_subagent_calls_the_agent_s_model(&watched, &first, &mut app).await;
    });
}

/// The harness goes on answering a conversation it answered when new ones go to the external
/// agent, and so does the model of its subagent.
#[test]
fn offline_the_subagent_keeps_the_agent_s_model_when_the_engine_setting_changes() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let (watched, first) = watched_on_the_second_endpoint(&mut app).await;

        AISettings::handle(&app).update(&mut app, |settings, ctx| {
            settings
                .agent_engine
                .set_value(AgentEngine::ExternalAgent, ctx)
                .expect("the setting is written");
        });

        assert_the_subagent_calls_the_agent_s_model(&watched, &first, &mut app).await;
    });
}
