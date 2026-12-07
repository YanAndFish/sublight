//! The response-event contract an in-process harness has to follow to drive a
//! `ConversationDriver::Native` conversation, pinned by streaming canned events through the
//! controller the way a server response arrives, then reading back what the next request would
//! carry, what is persisted and what a restore rebuilds.
//!
//! Streams are test doubles, and every tool call the canned responses queue waits for approval
//! instead of running and reporting back. The one test without doubles,
//! `harness_answers_persist_restore_and_extend_the_same_model_input`, sends its requests through
//! the harness to a scripted endpoint on loopback.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use ai::api_keys::{CustomEndpointParams, CustomEndpointSchema};
use ai::skills::SkillPathOrigin;
use chrono::{Local, Utc};
use futures::StreamExt as _;
use futures::channel::oneshot;
use prost::Message as _;
use prost_types::FieldMask;
use warp_core::command::ExitCode;
use warp_core::offline::override_offline;
use warp_multi_agent_api as api;
use warp_multi_agent_api::client_action::{
    Action, AddMessagesToTask, AppendToMessageContent, CreateTask, UpdateTaskServerData,
};
use warp_multi_agent_api::message::Message as Kind;
use warp_multi_agent_api::message::tool_call::Tool;
use warp_multi_agent_api::response_event::{self, StreamFinished, StreamInit, stream_finished};
use warp_multi_agent_api::{ClientAction, ResponseEvent};
use warpui::{App, Entity, ModelContext, ModelHandle, SingletonEntity};

use super::native_harness_custom_endpoint_tests::{logged_out_pane, select_model};
use crate::GlobalResourceHandlesProvider;
use crate::ai::agent::api::generate_multi_agent_output;
use crate::ai::agent::conversation::{AIConversation, AIConversationId, ConversationStatus};
use crate::ai::agent::task::TaskId;
use crate::ai::agent::{
    AIAgentActionId, AIAgentActionResult, AIAgentActionResultType, AIAgentActionType, AIAgentInput,
    AIAgentOutputStatus, FinishedAIAgentOutput, PassiveSuggestionTrigger,
    RequestCommandOutputResult, RunningCommand, UserQueryMode,
};
use crate::ai::blocklist::history_model::convert_persisted_conversation_to_ai_conversation_with_metadata;
use crate::ai::blocklist::hooks::test_utils::{
    ControllerHarness, controller_harness, conversation_status, has_unfinished_actions,
    let_background_work_settle, settle,
};
use crate::ai::blocklist::{
    BlocklistAIHistoryEvent, BlocklistAIHistoryModel, RequestInput, ResponseStream,
    ResponseStreamId,
};
use crate::ai::custom_endpoints;
use crate::ai::llms::LLMId;
use crate::persistence::ModelEvent;
use crate::persistence::model::{
    AgentConversation, AgentConversationData, AgentConversationRecord, AgentConversationSummary,
};
use crate::server::server_api::ServerApiProvider;
use crate::server::team_scope::RequestTeamScope;
use crate::terminal::model::block::BlockId;
use crate::workspaces::user_workspaces::TeamlessScopeForTest;

const SERVER_CONVERSATION: &str = "harness-conversation";
const ROOT: &str = "root-1";

fn new_conversation(app: &mut App, harness: &ControllerHarness) -> AIConversationId {
    let terminal_id = harness.terminal_id();
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.start_new_conversation(terminal_id, false, false, false, ctx)
        })
    })
}

fn with_conversation<T>(
    app: &App,
    conversation_id: AIConversationId,
    read: impl FnOnce(&AIConversation) -> T,
) -> T {
    BlocklistAIHistoryModel::handle(app).read(app, |history, _| {
        read(
            history
                .conversation(&conversation_id)
                .expect("conversation exists"),
        )
    })
}

fn optimistic_root_id(app: &App, conversation_id: AIConversationId) -> TaskId {
    with_conversation(app, conversation_id, |conversation| {
        conversation.get_root_task_id().clone()
    })
}

/// Puts a request carrying `input_messages` in flight on a stream the test drives by hand, as
/// `send_request_input` would once it has built the request.
fn start_request(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    input_messages: Vec<(TaskId, Vec<AIAgentInput>)>,
) -> (ResponseStreamId, ModelHandle<ResponseStream>) {
    harness.terminal.update(app, |view, ctx| {
        let terminal_surface_id = view.id();
        let stream_id = ResponseStreamId::new_for_test();
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history
                .update_conversation_for_new_request_input_for_test(
                    RequestInput {
                        conversation_id,
                        input_messages,
                        working_directory: None,
                        model_id: LLMId::from("test-model"),
                        coding_model_id: LLMId::from("test-coding-model"),
                        cli_agent_model_id: LLMId::from("test-cli-agent-model"),
                        computer_use_model_id: LLMId::from("test-computer-use-model"),
                        shared_session_response_initiator: None,
                        request_start_ts: Local::now(),
                        supported_tools_override: None,
                    },
                    stream_id.clone(),
                    terminal_surface_id,
                    ctx,
                )
                .expect("the request is recorded on the conversation");
            history.update_conversation_status(
                terminal_surface_id,
                conversation_id,
                ConversationStatus::InProgress,
                ctx,
            );
            history.mark_active_conversation_id(conversation_id, terminal_surface_id, ctx);
        });
        let stream = ctx.add_model(|_| ResponseStream::new_for_test(stream_id.clone()));
        view.ai_controller().update(ctx, |controller, ctx| {
            controller.register_mock_stream_for_test(
                stream_id.clone(),
                conversation_id,
                stream.clone(),
                ctx,
            );
        });
        (stream_id, stream)
    })
}

/// Delivers `events` through the stream, so the controller handles them as it handles a
/// server response.
fn emit(app: &mut App, stream: &ModelHandle<ResponseStream>, events: Vec<ResponseEvent>) {
    stream.update(app, |stream, ctx| {
        for event in events {
            stream.emit_response_event_for_test(event, ctx);
        }
    });
}

/// Ends the stream the way the transport does once the last event has arrived.
fn end_stream(app: &mut App, stream: &ModelHandle<ResponseStream>) {
    stream.update(app, |stream, ctx| {
        stream.emit_after_stream_finished_for_test(ctx)
    });
}

/// Applies a batch the way the controller does for a `ClientActions` event, returning the
/// error the controller would only log.
fn apply(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    stream_id: &ResponseStreamId,
    batch: Vec<Action>,
) -> Result<(), String> {
    let terminal_surface_id = harness.terminal_id();
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history
                .apply_client_actions(
                    stream_id,
                    client_actions(batch),
                    conversation_id,
                    terminal_surface_id,
                    &SkillPathOrigin::Local,
                    ctx,
                )
                .map_err(|error| format!("{error:?}"))
        })
    })
}

fn client_actions(batch: Vec<Action>) -> Vec<ClientAction> {
    batch
        .into_iter()
        .map(|action| ClientAction {
            action: Some(action),
        })
        .collect()
}

fn init(request_id: &str) -> ResponseEvent {
    init_with_token(request_id, SERVER_CONVERSATION)
}

fn init_with_token(request_id: &str, conversation_id: &str) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Init(StreamInit {
            request_id: request_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            run_id: String::new(),
        })),
    }
}

fn actions(batch: Vec<Action>) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::ClientActions(
            response_event::ClientActions {
                actions: client_actions(batch),
            },
        )),
    }
}

fn done() -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Finished(StreamFinished {
            reason: Some(stream_finished::Reason::Done(stream_finished::Done {})),
            ..Default::default()
        })),
    }
}

fn create_root(task_id: &str) -> Action {
    Action::CreateTask(CreateTask {
        task: Some(api::Task {
            id: task_id.to_owned(),
            ..Default::default()
        }),
    })
}

fn create_subtask(task_id: &str, parent_task_id: &str) -> Action {
    Action::CreateTask(CreateTask {
        task: Some(api::Task {
            id: task_id.to_owned(),
            dependencies: Some(api::task::Dependencies {
                parent_task_id: parent_task_id.to_owned(),
            }),
            ..Default::default()
        }),
    })
}

fn add(task_id: &str, messages: Vec<api::Message>) -> Action {
    Action::AddMessagesToTask(AddMessagesToTask {
        task_id: task_id.to_owned(),
        messages,
    })
}

/// Appends `delta` to the field at `path` of an existing message.
fn append(task_id: &str, message_id: &str, delta: api::Message, path: &str) -> Action {
    Action::AppendToMessageContent(AppendToMessageContent {
        task_id: task_id.to_owned(),
        message: Some(api::Message {
            id: message_id.to_owned(),
            task_id: task_id.to_owned(),
            ..delta
        }),
        mask: Some(FieldMask {
            paths: vec![path.to_owned()],
        }),
    })
}

fn message(id: &str, task_id: &str, request_id: &str, kind: Kind) -> api::Message {
    api::Message {
        id: id.to_owned(),
        task_id: task_id.to_owned(),
        request_id: request_id.to_owned(),
        timestamp: Some(prost_types::Timestamp::from(SystemTime::now())),
        message: Some(kind),
        ..Default::default()
    }
}

fn user_query(query: &str) -> Kind {
    Kind::UserQuery(api::message::UserQuery {
        query: query.to_owned(),
        ..Default::default()
    })
}

fn output(text: &str) -> Kind {
    Kind::AgentOutput(api::message::AgentOutput {
        text: text.to_owned(),
    })
}

fn shell_call(tool_call_id: &str, command: &str) -> Kind {
    Kind::ToolCall(api::message::ToolCall {
        tool_call_id: tool_call_id.to_owned(),
        tool: Some(Tool::RunShellCommand(
            api::message::tool_call::RunShellCommand {
                command: command.to_owned(),
                ..Default::default()
            },
        )),
    })
}

fn shell_finished(tool_call_id: &str, command: &str, output: &str) -> Kind {
    shell_result(
        tool_call_id,
        command,
        api::run_shell_command_result::Result::CommandFinished(api::ShellCommandFinished {
            output: output.to_owned(),
            exit_code: 0,
            command_id: "block-1".to_owned(),
            start_ts: None,
            finish_ts: None,
        }),
    )
}

fn shell_snapshot(tool_call_id: &str, command: &str, command_id: &str) -> Kind {
    shell_result(
        tool_call_id,
        command,
        api::run_shell_command_result::Result::LongRunningCommandSnapshot(
            api::LongRunningShellCommandSnapshot {
                output: "listening on 3000".to_owned(),
                command_id: command_id.to_owned(),
                ..Default::default()
            },
        ),
    )
}

fn shell_result(
    tool_call_id: &str,
    command: &str,
    result: api::run_shell_command_result::Result,
) -> Kind {
    Kind::ToolCallResult(api::message::ToolCallResult {
        tool_call_id: tool_call_id.to_owned(),
        context: None,
        result: Some(api::message::tool_call_result::Result::RunShellCommand(
            api::RunShellCommandResult {
                command: command.to_owned(),
                result: Some(result),
                ..Default::default()
            },
        )),
    })
}

fn cli_subagent_call(tool_call_id: &str, subtask_id: &str, command_id: &str) -> Kind {
    Kind::ToolCall(api::message::ToolCall {
        tool_call_id: tool_call_id.to_owned(),
        tool: Some(Tool::Subagent(api::message::tool_call::Subagent {
            task_id: subtask_id.to_owned(),
            payload: String::new(),
            metadata: Some(api::message::tool_call::subagent::Metadata::Cli(
                api::message::tool_call::subagent::CliSubagent {
                    command_id: command_id.to_owned(),
                },
            )),
        })),
    })
}

fn subagent_result(tool_call_id: &str) -> Kind {
    Kind::ToolCallResult(api::message::ToolCallResult {
        tool_call_id: tool_call_id.to_owned(),
        context: None,
        result: Some(api::message::tool_call_result::Result::Subagent(
            api::message::tool_call_result::SubagentResult {
                payload: "the command is serving".to_owned(),
            },
        )),
    })
}

/// A tool call that waits for the user, so a test that ends its stream never makes the
/// controller report a result back in a new request.
fn hand_back_call(tool_call_id: &str) -> Kind {
    Kind::ToolCall(api::message::ToolCall {
        tool_call_id: tool_call_id.to_owned(),
        tool: Some(Tool::TransferShellCommandControlToUser(
            api::message::tool_call::TransferShellCommandControlToUser {
                reason: "needs a password".to_owned(),
            },
        )),
    })
}

fn user_query_input(query: &str) -> AIAgentInput {
    AIAgentInput::UserQuery {
        query: query.to_owned(),
        context: Default::default(),
        static_query_type: None,
        referenced_attachments: HashMap::new(),
        user_query_mode: UserQueryMode::default(),
        running_command: None,
        intended_agent: None,
        base: None,
    }
}

fn command_result_input(
    tool_call_id: &str,
    task_id: &str,
    result: RequestCommandOutputResult,
) -> AIAgentInput {
    AIAgentInput::ActionResult {
        result: AIAgentActionResult {
            id: AIAgentActionId::from(tool_call_id.to_owned()),
            task_id: TaskId::new(task_id.to_owned()),
            result: AIAgentActionResultType::RequestCommandOutput(result),
        },
        context: Arc::new([]),
    }
}

fn completed(command: &str, output: &str) -> RequestCommandOutputResult {
    RequestCommandOutputResult::Completed {
        block_id: BlockId::from("block-1".to_owned()),
        command: command.to_owned(),
        output: output.to_owned(),
        exit_code: ExitCode::from(0),
        start_ts: None,
        completed_ts: None,
    }
}

/// One line per message, so a task's history reads as a list in assertions.
fn lines(task: &api::Task) -> Vec<String> {
    task.messages
        .iter()
        .map(|message| match &message.message {
            Some(Kind::UserQuery(query)) => format!("user_query:{}", query.query),
            Some(Kind::AgentOutput(output)) => format!("output:{}", output.text),
            Some(Kind::ToolCall(call)) => format!("tool_call:{}", call.tool_call_id),
            Some(Kind::ToolCallResult(result)) => format!("tool_result:{}", result.tool_call_id),
            other => format!("{other:?}"),
        })
        .collect()
}

/// The tasks the next request would carry as history.
fn next_request_tasks(app: &App, conversation_id: AIConversationId) -> Vec<api::Task> {
    with_conversation(app, conversation_id, AIConversation::compute_active_tasks)
}

fn next_request_task_ids(app: &App, conversation_id: AIConversationId) -> Vec<String> {
    let mut ids = next_request_tasks(app, conversation_id)
        .into_iter()
        .map(|task| task.id)
        .collect::<Vec<_>>();
    ids.sort();
    ids
}

fn next_request_task(app: &App, conversation_id: AIConversationId, task_id: &str) -> api::Task {
    next_request_tasks(app, conversation_id)
        .into_iter()
        .find(|task| task.id == task_id)
        .unwrap_or_else(|| panic!("the next request carries task {task_id}"))
}

/// Settle periods without a new write after which the persisted state is taken as final.
const PERSISTENCE_QUIET_ROUNDS: usize = 6;
/// Upper bound on settle periods spent waiting for the persisted state.
const PERSISTENCE_MAX_ROUNDS: usize = 200;

/// The local persistence writes, read back the way restore reads them.
struct PersistenceLog {
    receiver: Receiver<ModelEvent>,
    latest: HashMap<String, (Vec<api::Task>, AgentConversationData)>,
}

impl PersistenceLog {
    fn install(app: &mut App) -> Self {
        let (sender, receiver) = sync_channel(100_000);
        app.update(|ctx| {
            GlobalResourceHandlesProvider::handle(ctx).update(ctx, |provider, _| {
                provider.set_model_event_sender_for_test(sender);
            });
        });
        Self {
            receiver,
            latest: HashMap::new(),
        }
    }

    /// The last snapshot written for `conversation_id`, with every task passed through its
    /// protobuf encoding as the database stores it.
    async fn latest(
        &mut self,
        app: &mut App,
        conversation_id: AIConversationId,
    ) -> AgentConversation {
        // Each write is sent from a spawned future, so it lands only once the background executor
        // gets to it, which a loaded machine can delay well past one settle period. Wait until
        // this conversation has a write and no further one has arrived for a few periods.
        let key = conversation_id.to_string();
        let mut quiet_rounds = 0;
        for _ in 0..PERSISTENCE_MAX_ROUNDS {
            let_background_work_settle(app).await;
            let mut received = false;
            for event in self.receiver.try_iter() {
                if let ModelEvent::UpdateMultiAgentConversation {
                    conversation_id,
                    updated_tasks,
                    conversation_data,
                } = event
                {
                    received = true;
                    self.latest
                        .insert(conversation_id, (updated_tasks, conversation_data));
                }
            }
            quiet_rounds = if received { 0 } else { quiet_rounds + 1 };
            if quiet_rounds >= PERSISTENCE_QUIET_ROUNDS && self.latest.contains_key(&key) {
                break;
            }
        }
        let (tasks, data) = self
            .latest
            .get(&key)
            .cloned()
            .expect("the conversation was persisted");
        AgentConversation {
            conversation: AgentConversationRecord {
                id: 0,
                conversation_id: conversation_id.to_string(),
                conversation_data: serde_json::to_string(&data)
                    .expect("conversation data serializes"),
                last_modified_at: Utc::now().naive_utc(),
                summary: None,
            },
            tasks: tasks
                .iter()
                .map(|task| {
                    api::Task::decode(task.encode_to_vec().as_slice()).expect("task decodes")
                })
                .collect(),
        }
    }
}

fn restore(persisted: AgentConversation) -> AIConversation {
    convert_persisted_conversation_to_ai_conversation_with_metadata(persisted)
        .expect("the persisted conversation restores")
}

/// Records the task lifecycle events the UI reacts to.
struct TaskEventRecorder {
    events: Arc<Mutex<Vec<String>>>,
}

impl Entity for TaskEventRecorder {
    type Event = ();
}

fn record_task_events(app: &mut App) -> (ModelHandle<TaskEventRecorder>, Arc<Mutex<Vec<String>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorder = app.add_model(|ctx: &mut ModelContext<TaskEventRecorder>| {
        ctx.subscribe_to_model(&BlocklistAIHistoryModel::handle(ctx), |me, _, event, _| {
            let line = if let BlocklistAIHistoryEvent::CreatedSubtask { task_id, .. } = event {
                format!("created_subtask:{task_id}")
            } else if let BlocklistAIHistoryEvent::UpgradedTask {
                optimistic_id,
                server_id,
                ..
            } = event
            {
                format!("upgraded:{optimistic_id}->{server_id}")
            } else {
                return;
            };
            me.events.lock().unwrap().push(line);
        });
        TaskEventRecorder {
            events: events.clone(),
        }
    });
    (recorder, events)
}

/// A first turn that creates the root task: the user asks, the harness echoes the query and
/// answers in text.
fn text_turn(app: &mut App, harness: &ControllerHarness, conversation_id: AIConversationId) {
    let root = optimistic_root_id(app, conversation_id);
    let (_, stream) = start_request(
        app,
        harness,
        conversation_id,
        vec![(root, vec![user_query_input("say hello")])],
    );
    emit(
        app,
        &stream,
        vec![
            init("req-1"),
            actions(vec![
                create_root(ROOT),
                add(
                    ROOT,
                    vec![
                        message("m-uq-1", ROOT, "req-1", user_query("say hello")),
                        message("m-out-1", ROOT, "req-1", output("Hello")),
                    ],
                ),
            ]),
            done(),
        ],
    );
    end_stream(app, &stream);
}

#[test]
fn text_turn_renders_is_sent_as_history_persists_and_restores() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);

        assert!(
            next_request_tasks(&app, conversation_id).is_empty(),
            "the first request carries no tasks: the root is optimistic"
        );

        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root.clone(), vec![user_query_input("say hello")])],
        );
        let mut streamed_output = message("m-out-1", ROOT, "req-1", output("Hello"));
        streamed_output.server_message_data = "opaque".to_owned();
        emit(
            &mut app,
            &stream,
            vec![
                init("req-1"),
                actions(vec![
                    create_root(ROOT),
                    add(
                        ROOT,
                        vec![
                            message("m-uq-1", ROOT, "req-1", user_query("say hello")),
                            streamed_output,
                        ],
                    ),
                ]),
                actions(vec![append(
                    ROOT,
                    "m-out-1",
                    api::Message {
                        message: Some(output(", world")),
                        ..Default::default()
                    },
                    "agent_output.text",
                )]),
                actions(vec![append(
                    ROOT,
                    "m-out-1",
                    api::Message {
                        message: Some(output("")),
                        server_message_data: "-signature".to_owned(),
                        ..Default::default()
                    },
                    "server_message_data",
                )]),
                actions(vec![Action::UpdateTaskServerData(UpdateTaskServerData {
                    task_id: ROOT.to_owned(),
                    server_data: "task-opaque".to_owned(),
                })]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        // What the user sees: one exchange, its input as sent, the streamed text concatenated.
        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(
                conversation.server_conversation_token().map(|t| t.as_str()),
                Some(SERVER_CONVERSATION)
            );
            assert_eq!(conversation.get_root_task_id().to_string(), ROOT);
            assert!(conversation.get_task(&optimistic_root).is_some());
            let exchanges = conversation.root_task_exchanges().collect::<Vec<_>>();
            assert_eq!(exchanges.len(), 1);
            assert_eq!(
                exchanges[0]
                    .input
                    .iter()
                    .map(AIAgentInput::user_query)
                    .collect::<Vec<_>>(),
                vec![Some("say hello".to_owned())],
                "the echoed query does not add a second input"
            );
            let output = exchanges[0].output_status.output().expect("output").get();
            assert_eq!(output.text_from_agent_output().count(), 1);
            assert!(format!("{:?}", output.messages).contains("Hello, world"));
            assert!(
                format!("{:?}", exchanges[0].output_status.server_output_id()).contains("req-1")
            );
        });

        let history = next_request_task(&app, conversation_id, ROOT);
        assert_eq!(
            lines(&history),
            vec!["user_query:say hello", "output:Hello, world"]
        );
        assert_eq!(history.messages[1].server_message_data, "opaque-signature");
        assert_eq!(history.server_data, "task-opaque");
        assert!(history.messages.iter().all(|m| m.request_id == "req-1"));

        let persisted = persistence.latest(&mut app, conversation_id).await;
        assert_eq!(
            AgentConversationSummary::from_tasks(persisted.tasks.iter()).initial_query,
            "say hello"
        );
        let restored = restore(persisted);
        assert_eq!(
            restored.server_conversation_token().map(|t| t.as_str()),
            Some(SERVER_CONVERSATION)
        );
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id),
            "the restored conversation sends the same history, opaque fields included"
        );
        {
            let restored_exchanges = restored.root_task_exchanges().collect::<Vec<_>>();
            assert_eq!(restored_exchanges.len(), 1);
            assert_eq!(
                restored_exchanges[0].input[0].user_query().as_deref(),
                Some("say hello")
            );
            let restored_output = restored_exchanges[0]
                .output_status
                .output()
                .expect("output")
                .get();
            assert!(format!("{:?}", restored_output.messages).contains("Hello, world"));
            assert!(
                format!(
                    "{:?}",
                    restored_exchanges[0].output_status.server_output_id()
                )
                .contains("req-1")
            );
        }

        // After a restart the conversation continues on the same root, with no CreateTask.
        let terminal_id = harness.terminal_id();
        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.restore_conversations(terminal_id, vec![restored], ctx);
            });
        });
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                TaskId::new(ROOT.to_owned()),
                vec![user_query_input("again")],
            )],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![add(
                    ROOT,
                    vec![
                        message("m-uq-2", ROOT, "req-2", user_query("again")),
                        message("m-out-2", ROOT, "req-2", output("Again")),
                    ],
                )]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec![
                "user_query:say hello",
                "output:Hello, world",
                "user_query:again",
                "output:Again"
            ]
        );
        assert_eq!(
            with_conversation(&app, conversation_id, |c| c.root_task_exchanges().count()),
            2
        );
    });
}

/// The harness opens a turn with the conversation's own token and, once the endpoint responds,
/// sends a second `StreamInit` with the token that pins the conversation: after the query is
/// written back, before any output.
#[test]
fn a_second_stream_init_replaces_the_token_and_keeps_the_turn() {
    const OPENING_TOKEN: &str = "opening-token";
    const PINNED_TOKEN: &str = "pinned-token";
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (stream_id, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("say hello")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init_with_token("req-1", OPENING_TOKEN),
                actions(vec![
                    create_root(ROOT),
                    add(
                        ROOT,
                        vec![message("m-uq-1", ROOT, "req-1", user_query("say hello"))],
                    ),
                ]),
            ],
        );
        assert_eq!(
            with_conversation(&app, conversation_id, |conversation| {
                conversation
                    .server_conversation_token()
                    .map(|token| token.as_str().to_owned())
            })
            .as_deref(),
            Some(OPENING_TOKEN)
        );

        emit(
            &mut app,
            &stream,
            vec![init_with_token("req-1", PINNED_TOKEN)],
        );

        assert_eq!(
            apply(
                &mut app,
                &harness,
                conversation_id,
                &stream_id,
                vec![add(
                    ROOT,
                    vec![message("m-out-1", ROOT, "req-1", output("Hello"))]
                )],
            ),
            Ok(()),
            "output after the second StreamInit applies"
        );
        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![append(
                    ROOT,
                    "m-out-1",
                    api::Message {
                        message: Some(output(", world")),
                        ..Default::default()
                    },
                    "agent_output.text",
                )]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(
                conversation.server_conversation_token().map(|t| t.as_str()),
                Some(PINNED_TOKEN)
            );
            assert_eq!(conversation.get_root_task_id().to_string(), ROOT);
            let exchanges = conversation.root_task_exchanges().collect::<Vec<_>>();
            assert_eq!(
                exchanges.len(),
                1,
                "the second StreamInit opens no exchange"
            );
            assert_eq!(
                exchanges[0].input[0].user_query().as_deref(),
                Some("say hello")
            );
            let output = exchanges[0].output_status.output().expect("output").get();
            assert!(format!("{:?}", output.messages).contains("Hello, world"));
            assert!(
                format!("{:?}", exchanges[0].output_status.server_output_id()).contains("req-1")
            );
        });
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello", "output:Hello, world"]
        );

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            restored.server_conversation_token().map(|t| t.as_str()),
            Some(PINNED_TOKEN)
        );
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id),
            "the restored conversation sends the same history"
        );
        assert_eq!(restored.root_task_exchanges().count(), 1);
    });
}

#[test]
fn tool_turn_round_trips_the_call_and_its_echoed_result() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);

        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("list files")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-1"),
                actions(vec![
                    create_root(ROOT),
                    add(
                        ROOT,
                        vec![
                            message("m-uq-1", ROOT, "req-1", user_query("list files")),
                            message("m-out-1", ROOT, "req-1", output("Let me look.")),
                            message("m-call-1", ROOT, "req-1", shell_call("call-1", "ls")),
                        ],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);

        // The client turns the call into a local action and queues it.
        settle(&mut app, |app| {
            has_unfinished_actions(app, &harness, conversation_id)
        })
        .await;
        with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            let action = output.actions().next().expect("the call is an action");
            assert_eq!(action.id, AIAgentActionId::from("call-1".to_owned()));
            assert_eq!(action.task_id, TaskId::new(ROOT.to_owned()));
            assert!(matches!(
                &action.action,
                AIAgentActionType::RequestCommandOutput { command, .. } if command == "ls"
            ));
        });
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec![
                "user_query:list files",
                "output:Let me look.",
                "tool_call:call-1"
            ]
        );

        // A restart while the call is unanswered restores it as cancelled.
        let restored_mid_call = restore(persistence.latest(&mut app, conversation_id).await);
        assert!(matches!(
            restored_mid_call
                .root_task_exchanges()
                .next()
                .expect("exchange")
                .output_status,
            AIAgentOutputStatus::Finished {
                finished_output: FinishedAIAgentOutput::Cancelled { .. }
            }
        ));

        // The result goes out as the next request's input; the harness echoes it, then answers.
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                TaskId::new(ROOT.to_owned()),
                vec![command_result_input(
                    "call-1",
                    ROOT,
                    completed("ls", "a.txt\n"),
                )],
            )],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![add(
                    ROOT,
                    vec![
                        message(
                            "m-result-1",
                            ROOT,
                            "req-2",
                            shell_finished("call-1", "ls", "a.txt\n"),
                        ),
                        message("m-out-2", ROOT, "req-2", output("There is a.txt")),
                    ],
                )]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            with_conversation(app, conversation_id, |c| {
                c.root_task_exchanges()
                    .all(|exchange| exchange.output_status.is_finished())
            })
        })
        .await;

        with_conversation(&app, conversation_id, |conversation| {
            let exchanges = conversation.root_task_exchanges().collect::<Vec<_>>();
            assert_eq!(exchanges.len(), 2);
            assert!(exchanges[1].input[0].action_result().is_some());
        });
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec![
                "user_query:list files",
                "output:Let me look.",
                "tool_call:call-1",
                "tool_result:call-1",
                "output:There is a.txt"
            ]
        );

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        let exchanges = restored.root_task_exchanges().collect::<Vec<_>>();
        assert_eq!(exchanges.len(), 2, "one exchange per request id");
        assert_eq!(
            exchanges[0].input[0].user_query().as_deref(),
            Some("list files")
        );
        assert!(matches!(
            exchanges[0].output_status,
            AIAgentOutputStatus::Finished {
                finished_output: FinishedAIAgentOutput::Success { .. }
            }
        ));
        assert!(
            exchanges[0]
                .output_status
                .output()
                .expect("output")
                .get()
                .actions()
                .any(|action| action.id == AIAgentActionId::from("call-1".to_owned()))
        );
        let result = exchanges[1].input[0]
            .action_result()
            .expect("the echoed result restores as the second exchange's input");
        assert_eq!(result.id, AIAgentActionId::from("call-1".to_owned()));
        assert!(matches!(
            &result.result,
            AIAgentActionResultType::RequestCommandOutput(RequestCommandOutputResult::Completed {
                output,
                ..
            }) if output == "a.txt\n"
        ));
    });
}

#[test]
fn without_echoes_the_query_and_the_result_exist_only_on_screen() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);

        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("list files")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-1"),
                actions(vec![
                    create_root(ROOT),
                    add(
                        ROOT,
                        vec![
                            message("m-out-1", ROOT, "req-1", output("Let me look.")),
                            message("m-call-1", ROOT, "req-1", shell_call("call-1", "ls")),
                        ],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                TaskId::new(ROOT.to_owned()),
                vec![command_result_input(
                    "call-1",
                    ROOT,
                    completed("ls", "a.txt\n"),
                )],
            )],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-2", output("There is a.txt"))],
                )]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);

        with_conversation(&app, conversation_id, |conversation| {
            let exchanges = conversation.root_task_exchanges().collect::<Vec<_>>();
            assert_eq!(
                exchanges[0].input[0].user_query().as_deref(),
                Some("list files"),
                "on screen, the exchange keeps the input the client sent"
            );
            assert!(exchanges[1].input[0].action_result().is_some());
        });
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec![
                "output:Let me look.",
                "tool_call:call-1",
                "output:There is a.txt"
            ],
            "the next request has neither the query nor the result"
        );

        let persisted = persistence.latest(&mut app, conversation_id).await;
        assert_eq!(
            AgentConversationSummary::from_tasks(persisted.tasks.iter()).initial_query,
            "",
            "with no query in the root task the history list skips the conversation"
        );
        let restored = restore(persisted);
        let exchanges = restored.root_task_exchanges().collect::<Vec<_>>();
        assert_eq!(exchanges.len(), 2);
        assert!(
            exchanges.iter().all(|exchange| exchange.input.is_empty()),
            "after a restart neither the query nor the result is shown"
        );
    });
}

#[test]
fn add_messages_without_stream_init_fails_and_drops_the_root_task() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (stream_id, _stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("say hello")])],
        );

        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![
                create_root(ROOT),
                add(
                    ROOT,
                    vec![message("m-out-1", ROOT, "req-1", output("Hello"))],
                ),
            ],
        )
        .expect_err("messages need an initialized output");
        assert!(error.contains("OutputNeverInitialized"), "{error}");
        with_conversation(&app, conversation_id, |conversation| {
            assert!(conversation.get_root_task().is_none());
            assert!(conversation.compute_active_tasks().is_empty());
        });
    });
}

#[test]
fn add_messages_before_create_task_fails() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);

        // The harness's own task id, before its CreateTask: nothing is lost, and the turn can
        // still create the task.
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (stream_id, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root.clone(), vec![user_query_input("say hello")])],
        );
        emit(&mut app, &stream, vec![init("req-1")]);
        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![add(
                ROOT,
                vec![message("m-out-1", ROOT, "req-1", output("Hello"))],
            )],
        )
        .expect_err("the task does not exist yet");
        assert!(error.contains("TaskNotFound"), "{error}");
        with_conversation(&app, conversation_id, |conversation| {
            assert!(
                conversation
                    .get_root_task()
                    .is_some_and(|root| root.source().is_none())
            );
        });
        apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![
                create_root(ROOT),
                add(
                    ROOT,
                    vec![message("m-out-1", ROOT, "req-1", output("Hello"))],
                ),
            ],
        )
        .expect("the turn recovers");

        // The optimistic root's own id (which no request carries): the root is dropped and no
        // later CreateTask brings it back.
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (stream_id, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root.clone(), vec![user_query_input("say hello")])],
        );
        emit(&mut app, &stream, vec![init("req-1")]);
        let optimistic_root = optimistic_root.to_string();
        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![add(
                &optimistic_root,
                vec![message(
                    "m-out-1",
                    &optimistic_root,
                    "req-1",
                    output("Hello"),
                )],
            )],
        )
        .expect_err("an optimistic task takes no messages");
        assert!(error.contains("TaskNotInitialized"), "{error}");
        with_conversation(&app, conversation_id, |conversation| {
            assert!(conversation.get_root_task().is_none());
        });
        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![
                create_root(ROOT),
                add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-1", output("Hello"))],
                ),
            ],
        )
        .expect_err("the root cannot be created any more");
        assert!(error.contains("TaskNotFound"), "{error}");
    });
}

#[test]
fn a_second_root_create_task_is_rejected_and_drops_the_root_task() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        text_turn(&mut app, &harness, conversation_id);

        let (stream_id, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                TaskId::new(ROOT.to_owned()),
                vec![user_query_input("again")],
            )],
        );
        emit(&mut app, &stream, vec![init("req-2")]);
        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![create_root(ROOT)],
        )
        .expect_err("the root exists");
        assert!(error.contains("UnexpectedUpgrade"), "{error}");
        with_conversation(&app, conversation_id, |conversation| {
            assert!(conversation.get_root_task().is_none());
            assert!(conversation.compute_active_tasks().is_empty());
        });
    });
}

#[test]
fn a_failing_action_skips_the_rest_of_its_batch_only() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("say hello")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-1"),
                actions(vec![
                    create_root(ROOT),
                    add(
                        "no-such-task",
                        vec![message("m-a", "no-such-task", "req-1", output("A"))],
                    ),
                    add(ROOT, vec![message("m-b", ROOT, "req-1", output("B"))]),
                ]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-c", ROOT, "req-1", output("C"))],
                )]),
            ],
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["output:C"]
        );
    });
}

#[test]
fn message_ids_are_not_checked_and_request_ids_group_restored_exchanges() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);

        // A repeated message id is stored twice; an append goes to the first one.
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("say hello")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-1"),
                actions(vec![
                    create_root(ROOT),
                    add(ROOT, vec![message("m-1", ROOT, "req-1", output("A"))]),
                    add(ROOT, vec![message("m-1", ROOT, "req-1", output("B"))]),
                    append(
                        ROOT,
                        "m-1",
                        api::Message {
                            message: Some(output("+")),
                            ..Default::default()
                        },
                        "agent_output.text",
                    ),
                ]),
            ],
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["output:A+", "output:B"]
        );

        // Two turns whose messages share one request id are two exchanges on screen and one
        // after a restart.
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("first")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-same"),
                actions(vec![
                    create_root(ROOT),
                    add(
                        ROOT,
                        vec![
                            message("m-uq-1", ROOT, "req-same", user_query("first")),
                            message("m-out-1", ROOT, "req-same", output("One")),
                        ],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                TaskId::new(ROOT.to_owned()),
                vec![user_query_input("second")],
            )],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-same"),
                actions(vec![add(
                    ROOT,
                    vec![
                        message("m-uq-2", ROOT, "req-same", user_query("second")),
                        message("m-out-2", ROOT, "req-same", output("Two")),
                    ],
                )]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        assert_eq!(
            with_conversation(&app, conversation_id, |c| c.root_task_exchanges().count()),
            2
        );
        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        let exchanges = restored.root_task_exchanges().collect::<Vec<_>>();
        assert_eq!(exchanges.len(), 1);
        assert_eq!(
            exchanges[0]
                .input
                .iter()
                .map(AIAgentInput::user_query)
                .collect::<Vec<_>>(),
            vec![Some("first".to_owned()), Some("second".to_owned())]
        );
    });
}

#[test]
fn an_append_with_an_unknown_mask_path_is_silently_ignored() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (stream_id, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("say hello")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-1"),
                actions(vec![
                    create_root(ROOT),
                    add(ROOT, vec![message("m-1", ROOT, "req-1", output("A"))]),
                ]),
            ],
        );
        apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![append(
                ROOT,
                "m-1",
                api::Message {
                    message: Some(output("B")),
                    ..Default::default()
                },
                "agent_output.txt",
            )],
        )
        .expect("an unknown path is not an error");
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["output:A"]
        );
    });
}

/// The order a harness has to use to hand a long-running command to a CLI subtask: the
/// subagent call in the parent, then `CreateTask` with the parent, then the subtask's own
/// calls, and finally the subagent call's result in the parent.
#[test]
fn cli_subtask_sequence_creates_a_cli_subagent_until_its_result_arrives() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let (_recorder, events) = record_task_events(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("start the server")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-1"),
                actions(vec![
                    create_root(ROOT),
                    add(
                        ROOT,
                        vec![
                            message("m-uq-1", ROOT, "req-1", user_query("start the server")),
                            message(
                                "m-call-1",
                                ROOT,
                                "req-1",
                                shell_call("call-1", "npm run dev"),
                            ),
                        ],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);

        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                TaskId::new(ROOT.to_owned()),
                vec![command_result_input(
                    "call-1",
                    ROOT,
                    RequestCommandOutputResult::LongRunningCommandSnapshot {
                        block_id: BlockId::from("blk-1".to_owned()),
                        command: "npm run dev".to_owned(),
                        grid_contents: "listening on 3000".to_owned(),
                        cursor: String::new(),
                        is_alt_screen_active: false,
                        activity: None,
                    },
                )],
            )],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![
                    add(
                        ROOT,
                        vec![
                            message(
                                "m-result-1",
                                ROOT,
                                "req-2",
                                shell_snapshot("call-1", "npm run dev", "blk-1"),
                            ),
                            message(
                                "m-sub-call",
                                ROOT,
                                "req-2",
                                cli_subagent_call("sub-call-1", "cli-1", "blk-1"),
                            ),
                        ],
                    ),
                    create_subtask("cli-1", ROOT),
                    add(
                        "cli-1",
                        vec![message(
                            "m-cli-1",
                            "cli-1",
                            "req-2",
                            hand_back_call("call-2"),
                        )],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);

        assert!(
            events
                .lock()
                .unwrap()
                .contains(&"created_subtask:cli-1".to_owned())
        );
        let cli = TaskId::new("cli-1".to_owned());
        with_conversation(&app, conversation_id, |conversation| {
            let task = conversation.get_task(&cli).expect("the subtask exists");
            assert!(task.is_cli_subagent());
            assert_eq!(
                task.cli_subagent_block_id(),
                Some(BlockId::from("blk-1".to_owned()))
            );
            assert_eq!(task.parent_id(), Some(TaskId::new(ROOT.to_owned())));
            assert_eq!(
                conversation.is_subagent_task_finished(&cli).ok(),
                Some(false)
            );
            assert!(conversation.has_active_subagent());
            let exchange = task
                .exchanges()
                .next()
                .expect("the subtask has an exchange");
            let output = exchange.output_status.output().expect("output").get();
            let action = output.actions().next().expect("the subtask's call");
            assert_eq!(
                action.task_id, cli,
                "the subtask's results go to the subtask"
            );
        });
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            vec!["cli-1", ROOT]
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, "cli-1")),
            vec!["tool_call:call-2"]
        );

        // The subtask's next turn, then the result for the subagent call in the parent.
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(cli.clone(), vec![])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-3"),
                actions(vec![
                    add(
                        "cli-1",
                        vec![message(
                            "m-cli-2",
                            "cli-1",
                            "req-3",
                            output("It is serving."),
                        )],
                    ),
                    add(
                        ROOT,
                        vec![message(
                            "m-sub-result",
                            ROOT,
                            "req-3",
                            subagent_result("sub-call-1"),
                        )],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(
                conversation.is_subagent_task_finished(&cli).ok(),
                Some(true)
            );
            assert!(!conversation.has_active_subagent());
        });
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            vec![ROOT],
            "a finished subtask is no longer sent"
        );

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        let restored_cli = restored.get_task(&cli).expect("the subtask restores");
        assert!(restored_cli.is_cli_subagent());
        assert_eq!(restored.is_subagent_task_finished(&cli).ok(), Some(true));
    });
}

#[test]
fn a_cli_subtask_created_before_its_subagent_call_is_not_a_cli_subagent() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (_recorder, events) = record_task_events(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        text_turn(&mut app, &harness, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                TaskId::new(ROOT.to_owned()),
                vec![user_query_input("start it")],
            )],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![
                    create_subtask("cli-1", ROOT),
                    add(
                        ROOT,
                        vec![message(
                            "m-sub-call",
                            ROOT,
                            "req-2",
                            cli_subagent_call("sub-call-1", "cli-1", "blk-1"),
                        )],
                    ),
                ]),
            ],
        );

        assert!(
            events
                .lock()
                .unwrap()
                .contains(&"created_subtask:cli-1".to_owned())
        );
        let cli = TaskId::new("cli-1".to_owned());
        with_conversation(&app, conversation_id, |conversation| {
            let task = conversation.get_task(&cli).expect("the subtask exists");
            assert!(!task.is_cli_subagent());
            assert_eq!(task.cli_subagent_block_id(), None);
            assert_eq!(conversation.is_subagent_task_finished(&cli).ok(), None);
        });
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            vec!["cli-1", ROOT]
        );
    });
}

#[test]
fn a_subtask_without_a_subagent_call_is_left_out_of_the_next_request() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        text_turn(&mut app, &harness, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(TaskId::new(ROOT.to_owned()), vec![user_query_input("go")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![
                    create_subtask("orphan-1", ROOT),
                    add(
                        "orphan-1",
                        vec![message("m-orphan", "orphan-1", "req-2", output("lost"))],
                    ),
                ]),
            ],
        );
        with_conversation(&app, conversation_id, |conversation| {
            assert!(
                conversation
                    .get_task(&TaskId::new("orphan-1".to_owned()))
                    .is_some()
            );
        });
        assert_eq!(next_request_task_ids(&app, conversation_id), vec![ROOT]);
    });
}

#[test]
fn a_subtask_created_before_stream_init_panics() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (stream_id, _stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("say hello")])],
        );
        apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![create_root(ROOT)],
        )
        .expect("the root upgrades without an output");

        let terminal_surface_id = harness.terminal_id();
        let panic_message = app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                catch_unwind(AssertUnwindSafe(|| {
                    history.apply_client_actions(
                        &stream_id,
                        client_actions(vec![create_subtask("cli-1", ROOT)]),
                        conversation_id,
                        terminal_surface_id,
                        &SkillPathOrigin::Local,
                        ctx,
                    )
                }))
                .err()
                .map(|payload| {
                    payload
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                        .unwrap_or_default()
                })
            })
        });
        assert_eq!(panic_message.as_deref(), Some("exists"));
    });
}

/// What the client does when a user asks while a command runs: it creates the CLI subtask
/// itself, and the harness has to upgrade it with the same sequence it uses on its own.
#[test]
fn a_query_during_a_running_command_upgrades_the_optimistic_cli_subtask() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (_recorder, events) = record_task_events(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        text_turn(&mut app, &harness, conversation_id);

        let optimistic = create_optimistic_cli_subtask(&mut app, &harness, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic.clone(), vec![query_during_command()])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![
                    add(
                        ROOT,
                        vec![message(
                            "m-sub-call",
                            ROOT,
                            "req-2",
                            cli_subagent_call("sub-call-9", "cli-9", "blk-9"),
                        )],
                    ),
                    create_subtask("cli-9", ROOT),
                    add(
                        "cli-9",
                        vec![
                            message("m-cli-uq", "cli-9", "req-2", user_query("what is it doing")),
                            message("m-cli-out", "cli-9", "req-2", output("It is serving.")),
                        ],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);

        let recorded = events.lock().unwrap().clone();
        assert!(
            recorded.contains(&format!("upgraded:{optimistic}->cli-9")),
            "{recorded:?}"
        );
        assert_eq!(
            recorded
                .iter()
                .filter(|line| line.starts_with("created_subtask:"))
                .count(),
            1,
            "only the optimistic creation emits CreatedSubtask: {recorded:?}"
        );
        let cli = TaskId::new("cli-9".to_owned());
        with_conversation(&app, conversation_id, |conversation| {
            assert!(conversation.get_task(&optimistic).is_none());
            let task = conversation.get_task(&cli).expect("the upgraded subtask");
            assert!(task.is_cli_subagent());
            assert_eq!(
                task.cli_subagent_block_id(),
                Some(BlockId::from("blk-9".to_owned()))
            );
            let exchanges = task.exchanges().collect::<Vec<_>>();
            assert_eq!(exchanges.len(), 1, "the optimistic exchange is kept");
            assert!(matches!(
                &exchanges[0].input[0],
                AIAgentInput::UserQuery {
                    running_command: Some(_),
                    ..
                }
            ));
            let root_exchange = conversation
                .root_task_exchanges()
                .last()
                .expect("the exchange holding the subagent call");
            assert!(conversation.is_exchange_hidden(root_exchange.id));
            assert!(conversation.has_active_subagent());
            assert_eq!(
                conversation.is_subagent_task_finished(&cli).ok(),
                Some(false)
            );
        });
        assert_eq!(
            next_request_task_ids(&app, conversation_id),
            vec!["cli-9", ROOT]
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, "cli-9")),
            vec!["user_query:what is it doing", "output:It is serving."]
        );
    });
}

#[test]
fn upgrading_the_optimistic_cli_subtask_without_a_subagent_call_drops_it() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        text_turn(&mut app, &harness, conversation_id);
        let optimistic = create_optimistic_cli_subtask(&mut app, &harness, conversation_id);
        let (stream_id, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic.clone(), vec![query_during_command()])],
        );
        emit(&mut app, &stream, vec![init("req-2")]);

        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![create_subtask("cli-9", ROOT)],
        )
        .expect_err("the parent has no subagent call for the subtask");
        assert!(error.contains("CLISubagentMissingSubagentCall"), "{error}");
        with_conversation(&app, conversation_id, |conversation| {
            assert!(conversation.get_task(&optimistic).is_none());
            assert!(
                conversation
                    .get_task(&TaskId::new("cli-9".to_owned()))
                    .is_none()
            );
            assert!(
                !conversation.has_active_subagent(),
                "the optimistic marker is cleared before the upgrade fails"
            );
        });
    });
}

#[test]
fn addressing_a_cli_subtask_before_its_create_task_fails() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        text_turn(&mut app, &harness, conversation_id);
        let optimistic = create_optimistic_cli_subtask(&mut app, &harness, conversation_id);
        let (stream_id, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic.clone(), vec![query_during_command()])],
        );
        emit(&mut app, &stream, vec![init("req-2")]);

        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![add(
                "cli-9",
                vec![message("m-cli-out", "cli-9", "req-2", output("early"))],
            )],
        )
        .expect_err("the server id is unknown before CreateTask");
        assert!(error.contains("TaskNotFound"), "{error}");
        with_conversation(&app, conversation_id, |conversation| {
            assert!(conversation.get_task(&optimistic).is_some());
        });

        let optimistic_id = optimistic.to_string();
        let error = apply(
            &mut app,
            &harness,
            conversation_id,
            &stream_id,
            vec![add(
                &optimistic_id,
                vec![message(
                    "m-cli-out",
                    &optimistic_id,
                    "req-2",
                    output("early"),
                )],
            )],
        )
        .expect_err("an optimistic task takes no messages");
        assert!(error.contains("TaskNotInitialized"), "{error}");
        with_conversation(&app, conversation_id, |conversation| {
            assert!(conversation.get_task(&optimistic).is_none());
        });
    });
}

fn create_optimistic_cli_subtask(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
) -> TaskId {
    let terminal_surface_id = harness.terminal_id();
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history
                .create_cli_subagent_task_for_conversation(
                    BlockId::from("blk-9".to_owned()),
                    conversation_id,
                    terminal_surface_id,
                    ctx,
                )
                .expect("the optimistic subtask is created")
        })
    })
}

fn query_during_command() -> AIAgentInput {
    let mut input = user_query_input("what is it doing");
    if let AIAgentInput::UserQuery {
        running_command, ..
    } = &mut input
    {
        *running_command = Some(RunningCommand {
            command: "npm run dev".to_owned(),
            block_id: BlockId::from("blk-9".to_owned()),
            grid_contents: "listening on 3000".to_owned(),
            cursor: String::new(),
            requested_command_id: None,
            is_alt_screen_active: false,
        });
    }
    input
}

const LOCAL_MODEL: &str = "local-model";
const LOCAL_MODEL_ID: &str = "00000000-0000-4000-8000-0000000010ca";

/// A Chat Completions stream answering `parts` as text.
fn chat_answer(parts: &[&str]) -> Vec<u8> {
    parts
        .iter()
        .map(
            |part| serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": part } }] }),
        )
        .chain([serde_json::json!({
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
        })])
        .map(|payload| format!("data: {payload}\n\n"))
        .collect::<String>()
        .into_bytes()
}

/// Sends `query` on the conversation through the agent request path while offline, and applies the
/// events the harness answers with the way the controller applies a server response.
async fn harness_turn(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    query: &str,
) {
    let mut params = harness.update_controller(app, |controller, ctx| {
        controller
            .build_passive_suggestions_request_params(
                Some(conversation_id),
                PassiveSuggestionTrigger::FilesChanged,
                vec![],
                ctx,
            )
            .expect("the request params build")
            .1
    });
    params.input = vec![user_query_input(query)];
    let (_cancel, cancellation_rx) = oneshot::channel();
    let events = generate_multi_agent_output(
        ServerApiProvider::new_for_test().get(),
        params,
        RequestTeamScope::from_scope(&TeamlessScopeForTest),
        cancellation_rx,
    )
    .await
    .expect("the request converts")
    .map(|event| event.expect("the harness reports failures in its events"))
    .collect::<Vec<_>>()
    .await;

    let root = optimistic_root_id(app, conversation_id);
    let (_, stream) = start_request(
        app,
        harness,
        conversation_id,
        vec![(root, vec![user_query_input(query)])],
    );
    emit(app, &stream, events);
    end_stream(app, &stream);
    settle(app, |app| {
        conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
    })
    .await;
}

/// The requests are built with the controller's own request builder and sent through the request
/// path on the test thread, so the persisted conversation can be restored between the two turns.
#[test]
fn harness_answers_persist_restore_and_extend_the_same_model_input() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let mut endpoint = mockito::Server::new();
        let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let recorded = bodies.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let mut bodies = recorded.lock().unwrap();
                bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                match bodies.len() {
                    1 => chat_answer(&["Hello", ", world"]),
                    _ => chat_answer(&["Again"]),
                }
            })
            .create();
        let harness = logged_out_pane(&mut app);
        app.update(|ctx| {
            custom_endpoints::add(
                CustomEndpointParams {
                    name: "Local endpoint".to_owned(),
                    url: format!("{}/v1", endpoint.url()),
                    api_key: String::new(),
                    models: vec![(
                        LOCAL_MODEL.to_owned(),
                        None,
                        Some(LOCAL_MODEL_ID.to_owned()),
                    )],
                    schema: CustomEndpointSchema::OpenaiChatCompletions,
                },
                ctx,
            )
        })
        .expect("a local endpoint without a key is saved");
        select_model(&mut app, &harness, LOCAL_MODEL_ID);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);

        harness_turn(&mut app, &harness, conversation_id, "say hello").await;

        let token = with_conversation(&app, conversation_id, |conversation| {
            conversation.server_conversation_token().cloned()
        })
        .expect("the harness gave the conversation a token");
        assert!(sublight_harness::is_harness_conversation(token.as_str()));
        let root = optimistic_root_id(&app, conversation_id).to_string();
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, &root)),
            vec!["user_query:say hello", "output:Hello, world"]
        );
        let persisted = persistence.latest(&mut app, conversation_id).await;
        assert_eq!(
            AgentConversationSummary::from_tasks(persisted.tasks.iter()).initial_query,
            "say hello"
        );
        let restored = restore(persisted);
        assert_eq!(restored.server_conversation_token(), Some(&token));
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id),
            "the restored conversation sends the same history"
        );

        let terminal_id = harness.terminal_id();
        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.restore_conversations(terminal_id, vec![restored], ctx);
            });
        });
        harness_turn(&mut app, &harness, conversation_id, "again").await;

        assert_eq!(
            lines(&next_request_task(&app, conversation_id, &root)),
            vec![
                "user_query:say hello",
                "output:Hello, world",
                "user_query:again",
                "output:Again"
            ]
        );
        let bodies = bodies.lock().unwrap();
        let [first, second] = bodies.as_slice() else {
            panic!("expected two model calls, got {}", bodies.len());
        };
        let first = first["messages"]
            .as_array()
            .expect("the first call has messages");
        let second = second["messages"]
            .as_array()
            .expect("the second call has messages");
        assert!(
            second.starts_with(first),
            "the second model input extends the first:\n{first:#?}\n{second:#?}"
        );
        assert_eq!(second.len(), first.len() + 2, "{second:#?}");
    });
}
