//! The response-event contract an in-process harness has to follow to drive a
//! `ConversationDriver::Native` conversation, pinned by streaming canned events through the
//! controller the way a server response arrives, then reading back what the next request would
//! carry, what is persisted and what a restore rebuilds.
//!
//! Streams are test doubles, and every command the canned responses queue waits for approval
//! instead of running and reporting back. Reads of a command's output need no approval, so they
//! run against the pane's terminal model, where a test can start and finish a command by hand.
//! The tests that drive the harness itself have no doubles: they send their requests through it to
//! a scripted endpoint on loopback.

use std::collections::HashMap;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ai::agent::{AskUserQuestionAction, AskUserQuestionEffect, AskUserQuestionSession};
use ai::api_keys::{CustomEndpointParams, CustomEndpointSchema};
use ai::diff_validation::{
    AIRequestedCodeDiff, DiffType, ParsedDiff, SearchAndReplace, parse_line_numbers,
};
use ai::hooks::test_util::{test_binding, test_source_id};
use ai::hooks::{HookBoundary, HookPayload};
use ai::project_context::model::ProjectContextModel;
use ai::skills::SkillPathOrigin;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{Local, Utc};
use futures::StreamExt as _;
use futures::channel::oneshot;
use instant::Instant;
use parking_lot::FairMutex;
use prost::Message as _;
use prost_types::FieldMask;
use warp_core::command::ExitCode;
use warp_core::offline::{override_offline, override_offline_on_all_threads};
use warp_files::FileModel;
use warp_multi_agent_api as api;
use warp_multi_agent_api::client_action::{
    Action, AddMessagesToTask, AppendToMessageContent, BeginTransaction, CommitTransaction,
    CreateTask, RollbackTransaction, UpdateTaskMessage, UpdateTaskServerData,
};
use warp_multi_agent_api::message::Message as Kind;
use warp_multi_agent_api::message::tool_call::Tool;
use warp_multi_agent_api::message::tool_call::read_shell_command_output::Delay;
use warp_multi_agent_api::message::tool_call::run_shell_command::WaitUntilCompleteValue;
use warp_multi_agent_api::read_shell_command_output_result::Result as ReadOutcome;
use warp_multi_agent_api::request::input::tool_call_result::Result as SentResult;
use warp_multi_agent_api::request::input::user_inputs::user_input::Input as SentInput;
use warp_multi_agent_api::response_event::{self, StreamFinished, StreamInit, stream_finished};
use warp_multi_agent_api::{ClientAction, ResponseEvent};
use warpui::r#async::Timer;
use warpui::{App, Entity, ModelContext, ModelHandle, SingletonEntity};

use super::native_harness_custom_endpoint_tests::{logged_out_pane, select_model};
use crate::GlobalResourceHandlesProvider;
use crate::ai::agent::api::{ConvertToAPITypeError, generate_multi_agent_output};
use crate::ai::agent::conversation::{AIConversation, AIConversationId, ConversationStatus};
use crate::ai::agent::task::TaskId;
use crate::ai::agent::{
    AIAgentActionId, AIAgentActionResult, AIAgentActionResultType, AIAgentActionType,
    AIAgentContext, AIAgentInput, AIAgentOutputStatus, AIIdentifiers, AnyFileContent,
    AskUserQuestionAnswerItem, AskUserQuestionItem, AskUserQuestionResult, AskUserQuestionType,
    CancellationReason, FileContext, FileEdit, FileGlobV2Result, FinishedAIAgentOutput,
    GrepFileMatch, GrepLineMatch, GrepResult, ImageContext, PassiveSuggestionTrigger,
    ReadFilesRequest, ReadFilesResult, ReadShellCommandOutputResult, RequestCommandOutputResult,
    RequestFileEditsResult, RunningCommand, ShellCommandDelay, UserQueryMode,
};
use crate::ai::blocklist::block::model::{AIBlockModel, AIBlockModelImpl};
use crate::ai::blocklist::history_model::convert_persisted_conversation_to_ai_conversation_with_metadata;
use crate::ai::blocklist::hooks::test_utils::{
    ControllerHarness, controller_harness, conversation_status, exchange_count,
    has_unfinished_actions, let_background_work_settle, record_statuses, settle,
};
use crate::ai::blocklist::{
    AIActionStatus, AIBlock, BlocklistAIHistoryEvent, BlocklistAIHistoryModel, FileReadResult,
    PendingAttachment, PendingFile, RecordingController, RequestInput, ResponseStream,
    ResponseStreamId, SessionContext, ShellCommandExecutor, ShellCommandExecutorEvent, apply_edits,
};
use crate::ai::custom_endpoints;
use crate::ai::execution_profiles::ActionPermission;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::llms::LLMId;
use crate::auth::auth_state::AuthState;
use crate::features::FeatureFlag;
use crate::persistence::ModelEvent;
use crate::persistence::model::{
    AgentConversation, AgentConversationData, AgentConversationRecord, AgentConversationSummary,
};
use crate::server::server_api::ServerApiProvider;
use crate::server::team_scope::RequestTeamScope;
use crate::terminal::event::BlockMetadataReceivedEvent;
use crate::terminal::model::block::{BlockId, BlockMetadata};
use crate::terminal::model::session::command_executor::LocalCommandExecutor;
use crate::terminal::model::session::{SessionInfo, Sessions};
use crate::terminal::model::terminal_model::{BlockIndex, TerminalModel};
use crate::terminal::model_events::ModelEvent as TerminalModelEvent;
use crate::terminal::shell::ShellType;
use crate::vim_registers::VimRegisters;
use crate::workspace::ToastStack;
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
            Some(Kind::AgentReasoning(reasoning)) => format!("reasoning:{}", reasoning.reasoning),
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

/// Records the task lifecycle and exchange update events the UI reacts to.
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
            } else if matches!(
                event,
                BlocklistAIHistoryEvent::UpdatedStreamingExchange { .. }
            ) {
                "updated_exchange".to_owned()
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

/// Sends `input` on the conversation through the agent request path while offline, and applies the
/// events the harness answers with the way the controller applies a server response.
async fn harness_request(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    input: Vec<AIAgentInput>,
) {
    let events = harness_events(app, harness, conversation_id, input.clone()).await;
    let root = optimistic_root_id(app, conversation_id);
    let (_, stream) = start_request(app, harness, conversation_id, vec![(root, input)]);
    emit(app, &stream, events);
    end_stream(app, &stream);
}

/// The events the harness answers `input` on the conversation with, sent through the agent request
/// path while offline.
async fn harness_events(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    input: Vec<AIAgentInput>,
) -> Vec<ResponseEvent> {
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
    params.input = input;
    // The request declares the tools the pane supports, as the controller's own requests do.
    params.supported_tools_override = None;
    let (_cancel, cancellation_rx) = oneshot::channel();
    generate_multi_agent_output(
        ServerApiProvider::new_for_test().get(),
        params,
        RequestTeamScope::from_scope(&TeamlessScopeForTest),
        cancellation_rx,
    )
    .await
    .expect("the request converts")
    .map(|event| event.expect("the harness reports failures in its events"))
    .collect::<Vec<_>>()
    .await
}

/// Sends `query` through [`harness_request`] and waits for the turn to succeed.
async fn harness_turn(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    query: &str,
) {
    harness_request(app, harness, conversation_id, vec![user_query_input(query)]).await;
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

/// A Chat Completions stream that says `text`, then calls `read_files` with `arguments`, sent in
/// two pieces.
fn chat_read_files_call(text: &str, arguments: &str) -> Vec<u8> {
    let (head, tail) = arguments.split_at(arguments.floor_char_boundary(arguments.len() / 2));
    [
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": text } }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{
            "index": 0, "id": "call_read", "type": "function",
            "function": { "name": "read_files", "arguments": head }
        }] } }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{
            "index": 0, "function": { "arguments": tail }
        }] } }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
    ]
    .iter()
    .map(|payload| format!("data: {payload}\n\n"))
    .collect::<String>()
    .into_bytes()
}

/// The harness's real events for a `read_files` round go through the controller: the call becomes
/// a ReadFiles action that runs against the file, its result goes out as the next request's input
/// and reaches the model as a tool message, and a restored conversation sends the same history and
/// rebuilds the same model input.
#[test]
fn a_harness_read_files_round_runs_and_its_result_reaches_the_model() {
    App::test((), |mut app| async move {
        // The controller sends the follow-up with the result from a background thread.
        let _offline = override_offline_on_all_threads(true);
        let file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("a temporary file");
        std::fs::write(file.path(), "hello\nworld\n").expect("the file is written");
        let path = file.path().to_str().expect("a UTF-8 path").to_owned();
        let arguments = serde_json::json!({ "files": [{ "path": path }] }).to_string();
        let mut endpoint = mockito::Server::new();
        let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let recorded = bodies.clone();
        let call_arguments = arguments.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let body: serde_json::Value =
                    serde_json::from_slice(request.body().unwrap()).unwrap();
                let after_results = body["messages"]
                    .as_array()
                    .and_then(|messages| messages.last())
                    .is_some_and(|last| last["role"] == "tool");
                let mut bodies = recorded.lock().unwrap();
                bodies.push(body);
                match (bodies.len(), after_results) {
                    (1, _) => chat_read_files_call("Let me look.", &call_arguments),
                    (_, true) => chat_answer(&["It says hello."]),
                    (_, false) => chat_answer(&["You are welcome."]),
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
        move_pane_to(
            &mut app,
            &harness,
            file.path().parent().expect("the file has a directory"),
        )
        .await;
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);

        harness_turn(&mut app, &harness, conversation_id, "what is in the file?").await;
        settle_slowly(&mut app, |app| {
            with_conversation(app, conversation_id, |conversation| {
                conversation.root_task_exchanges().count() == 2
            }) && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        let (call_id, read_result) = with_conversation(&app, conversation_id, |conversation| {
            let exchanges: Vec<_> = conversation.root_task_exchanges().collect();
            let output = exchanges[0].output_status.output().expect("output").get();
            let action = output.actions().next().expect("the call is an action");
            let AIAgentActionType::ReadFiles(ReadFilesRequest { locations }) = &action.action
            else {
                panic!("expected a ReadFiles action, got {:?}", action.action);
            };
            assert_eq!(
                locations
                    .iter()
                    .map(|location| (location.name.as_str(), location.lines.is_empty()))
                    .collect::<Vec<_>>(),
                [(path.as_str(), true)]
            );
            let sent = exchanges[1].input[0]
                .action_result()
                .expect("the follow-up carries the call's result");
            assert_eq!(sent.id, action.id);
            (action.id.clone(), sent.result.clone())
        });
        assert!(
            matches!(
                &read_result,
                AIAgentActionResultType::ReadFiles(ReadFilesResult::Success { files, .. })
                    if files.len() == 1
            ),
            "{read_result:?}"
        );
        let root = optimistic_root_id(&app, conversation_id).to_string();
        let call_id = call_id.to_string();
        let history: Vec<_> = lines(&next_request_task(&app, conversation_id, &root))
            .into_iter()
            .map(|line| line.replace(&call_id, "<call>"))
            .collect();
        assert_eq!(
            history,
            [
                "user_query:what is in the file?",
                "output:Let me look.",
                "tool_call:<call>",
                "tool_result:<call>",
                "output:It says hello."
            ]
        );

        {
            let bodies = bodies.lock().unwrap();
            let [first, second] = bodies.as_slice() else {
                panic!("expected two model calls, got {}", bodies.len());
            };
            assert_eq!(first["tools"][0]["function"]["name"], "read_files");
            let first = first["messages"].as_array().unwrap();
            let second = second["messages"].as_array().unwrap();
            assert!(second.starts_with(first), "{second:#?}");
            assert_eq!(
                second[first.len()..],
                [
                    serde_json::json!({
                        "role": "assistant",
                        "content": "Let me look.",
                        "tool_calls": [{
                            "id": "call_read",
                            "type": "function",
                            "function": { "name": "read_files", "arguments": arguments }
                        }]
                    }),
                    serde_json::json!({
                        "role": "tool",
                        "tool_call_id": "call_read",
                        "content": format!("File: {path}\n1|hello\n2|world")
                    }),
                ]
            );
        }

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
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
        harness_turn(&mut app, &harness, conversation_id, "thanks").await;

        let bodies = bodies.lock().unwrap();
        let [_, second, third] = bodies.as_slice() else {
            panic!("expected three model calls, got {}", bodies.len());
        };
        let second = second["messages"].as_array().unwrap();
        let third = third["messages"].as_array().unwrap();
        assert!(
            third.starts_with(second),
            "the restored conversation extends the model input:\n{second:#?}\n{third:#?}"
        );
        assert_eq!(third.len(), second.len() + 2, "{third:#?}");
    });
}

/// A Chat Completions stream that says `text`, then makes the call `id` to `name` with
/// `arguments`, in one piece.
fn chat_call(text: &str, id: &str, name: &str, arguments: &str) -> Vec<u8> {
    [
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": text } }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "tool_calls": [{
            "index": 0, "id": id, "type": "function",
            "function": { "name": name, "arguments": arguments }
        }] } }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
    ]
    .iter()
    .map(|payload| format!("data: {payload}\n\n"))
    .collect::<String>()
    .into_bytes()
}

/// Gives the pane a local bash session whose commands really run. The test pane has no shell, and
/// the search actions run their commands through the session.
fn give_pane_a_local_bash_session(app: &mut App, harness: &ControllerHarness) {
    let session_info = SessionInfo::new_for_test();
    let session_id = session_info.session_id;
    harness.terminal.update(app, |terminal, ctx| {
        terminal.sessions_model().update(ctx, |sessions, ctx| {
            *sessions = Sessions::new_for_test().with_command_executor(Arc::new(
                LocalCommandExecutor::new(Some("/bin/bash".into()), ShellType::Bash),
            ));
            sessions.initialize_bootstrapped_session(
                session_info,
                "bash".to_owned(),
                Vec::new(),
                None,
                ctx,
            );
        });
        terminal
            .model_event_dispatcher()
            .update(ctx, |dispatcher, _| {
                dispatcher.set_active_session_id(session_id)
            });
    });
}

/// Moves the pane's session to `dir`, the way a shell's prompt would report it. Offline, the
/// default profile reads and searches without approval only inside the working directory. It waits
/// for the pane's own first prompt, which reports no working directory and would otherwise
/// overwrite this one. A request from a session with a working directory looks up the project's
/// rules, which only the app registers.
async fn move_pane_to(app: &mut App, harness: &ControllerHarness, dir: &Path) {
    settle(app, |app| {
        harness
            .terminal
            .read(app, |view, _| view.active_block_session_id().is_some())
    })
    .await;
    if !app.read(|ctx| ctx.has_singleton_model::<ProjectContextModel>()) {
        app.add_singleton_model(|_| ProjectContextModel::default());
    }
    let dispatcher = harness
        .terminal
        .read(app, |view, _| view.model_event_dispatcher().clone());
    dispatcher.update(app, |_, ctx| {
        ctx.emit(TerminalModelEvent::BlockMetadataReceived(
            BlockMetadataReceivedEvent {
                block_metadata: BlockMetadata::new(None, Some(dir.display().to_string())),
                block_index: BlockIndex::zero(),
                is_after_in_band_command: false,
                is_done_bootstrapping: true,
            },
        ));
    });
}

/// A new directory under the system's temporary directory, by its real path: the search commands
/// report real paths, and `/var` is a link on macOS.
fn real_temp_dir() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = std::fs::canonicalize(dir.path())
        .expect("the directory has a real path")
        .to_str()
        .expect("a UTF-8 path")
        .to_owned();
    (dir, path)
}

/// The harness's `grep` and `file_glob` calls become the client's real `Grep` and `FileGlobV2`
/// actions, run without approval in the default profile inside the session's working directory,
/// and their results reach the model as tool messages. The search runs in a git repository, where
/// the client uses `git grep`: outside one a local search spawns the app's own binary, which in a
/// test is the test binary. The file glob runs outside a repository, where the client uses `find`,
/// and a second pattern matches a directory.
#[test]
fn harness_search_rounds_run_the_real_actions_and_their_results_reach_the_model() {
    App::test((), |mut app| async move {
        // The controller sends the follow-ups with the results from a background thread.
        let _offline = override_offline_on_all_threads(true);
        let (_workspace_dir, workspace) = real_temp_dir();
        let repo = format!("{workspace}/repo");
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(format!("{repo}/notes.txt"), "hay\nneedle here\nhay\n").unwrap();
        std::fs::write(format!("{repo}/other.txt"), "hay\n").unwrap();
        let init = command::blocking::Command::new("git")
            .args(["init", "--quiet", &repo])
            .status()
            .expect("git runs");
        assert!(init.success());
        let plain = format!("{workspace}/plain");
        std::fs::create_dir(&plain).unwrap();
        std::fs::create_dir(format!("{plain}/data_dir")).unwrap();
        std::fs::write(format!("{plain}/data_dir/inner.txt"), "").unwrap();
        std::fs::write(format!("{plain}/a.txt"), "").unwrap();
        std::fs::write(format!("{plain}/data.bin"), "").unwrap();
        let grep_arguments = serde_json::json!({ "queries": ["needle"], "path": repo }).to_string();
        let glob_arguments =
            serde_json::json!({ "patterns": ["*.txt", "data*"], "search_dir": plain }).to_string();

        let mut endpoint = mockito::Server::new();
        let bodies = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let recorded = bodies.clone();
        let (grep_call, glob_call) = (grep_arguments.clone(), glob_arguments.clone());
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let mut bodies = recorded.lock().unwrap();
                bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                match bodies.len() {
                    1 => chat_call("Let me search.", "call_grep", "grep", &grep_call),
                    2 => chat_call("Now the files.", "call_glob", "file_glob", &glob_call),
                    _ => chat_answer(&["Found it."]),
                }
            })
            .create();
        let harness = logged_out_pane(&mut app);
        give_pane_a_local_bash_session(&mut app, &harness);
        move_pane_to(&mut app, &harness, Path::new(&workspace)).await;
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
        let conversation_id = new_conversation(&mut app, &harness);

        harness_turn(&mut app, &harness, conversation_id, "where is the needle?").await;
        settle_slowly(&mut app, |app| {
            with_conversation(app, conversation_id, |conversation| {
                conversation.root_task_exchanges().count() == 3
            }) && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        let (grep_result, glob_result) = with_conversation(&app, conversation_id, |conversation| {
            let exchanges: Vec<_> = conversation.root_task_exchanges().collect();
            let result = |index: usize| {
                exchanges[index].input[0]
                    .action_result()
                    .expect("the follow-up carries the call's result")
                    .result
                    .clone()
            };
            (result(1), result(2))
        });
        assert_eq!(
            grep_result,
            AIAgentActionResultType::Grep(GrepResult::Success {
                matched_files: vec![GrepFileMatch {
                    file_path: format!("{repo}/notes.txt"),
                    matched_lines: vec![GrepLineMatch { line_number: 2 }],
                }],
            })
        );
        let AIAgentActionResultType::FileGlobV2(FileGlobV2Result::Success {
            matched_files,
            warnings: None,
        }) = &glob_result
        else {
            panic!("expected a FileGlobV2 success, got {glob_result:?}");
        };
        let mut found: Vec<_> = matched_files
            .iter()
            .map(|matched| matched.file_path.as_str())
            .collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [
                format!("{plain}/a.txt"),
                format!("{plain}/data.bin"),
                format!("{plain}/data_dir"),
                format!("{plain}/data_dir/inner.txt"),
            ],
            "the directory matches the second pattern"
        );

        let bodies = bodies.lock().unwrap();
        let [first, _, third] = bodies.as_slice() else {
            panic!("expected three model calls, got {}", bodies.len());
        };
        let offered: Vec<_> = first["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            offered,
            [
                "read_files",
                "grep",
                "file_glob",
                "run_shell_command",
                "read_command_output",
                "edit_files",
                "create_file"
            ]
        );
        let tool_messages: Vec<_> = third["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .collect();
        assert_eq!(
            tool_messages,
            [
                &serde_json::json!({
                    "role": "tool",
                    "tool_call_id": "call_grep",
                    "content": format!("{repo}/notes.txt: 2")
                }),
                &serde_json::json!({
                    "role": "tool",
                    "tool_call_id": "call_glob",
                    "content": format!(
                        "{plain}/a.txt\n{plain}/data.bin\n{plain}/data_dir\n\
                         {plain}/data_dir/inner.txt\n\nOutside a git repository this list may \
                         also hold directories whose names match the second or a later pattern."
                    )
                }),
            ]
        );
    });
}

/// How long a wait that spans requests the controller sends on its own may take. Those go out from
/// a background thread to a server on loopback, which a loaded machine can hold up for seconds.
const SLOW_SETTLE: Duration = Duration::from_secs(60);

/// Polls `done` until it returns true, for up to [`SLOW_SETTLE`].
async fn settle_slowly(app: &mut App, mut done: impl FnMut(&mut App) -> bool) {
    let deadline = Instant::now() + SLOW_SETTLE;
    while !done(app) {
        assert!(
            Instant::now() < deadline,
            "condition was not met within {SLOW_SETTLE:?}"
        );
        Timer::after(Duration::from_millis(5)).await;
    }
}

/// A Chat Completions stream that calls `read_files` once for each of `paths`, each call in one
/// piece.
fn chat_read_files_calls(paths: &[&str]) -> Vec<u8> {
    let calls: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            serde_json::json!({
                "index": index, "id": format!("call_{index}"), "type": "function",
                "function": {
                    "name": "read_files",
                    "arguments": serde_json::json!({ "files": [{ "path": path }] }).to_string()
                }
            })
        })
        .collect();
    [
        serde_json::json!({ "choices": [{ "index": 0, "delta": { "tool_calls": calls } }] }),
        serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
    ]
    .iter()
    .map(|payload| format!("data: {payload}\n\n"))
    .collect::<String>()
    .into_bytes()
}

/// The result of a `read_files` call that read `path` whole.
fn file_read_input(
    action_id: &AIAgentActionId,
    task_id: &TaskId,
    path: &str,
    content: &str,
) -> AIAgentInput {
    AIAgentInput::ActionResult {
        result: AIAgentActionResult {
            id: action_id.clone(),
            task_id: task_id.clone(),
            result: AIAgentActionResultType::ReadFiles(ReadFilesResult::Success {
                files: vec![FileContext::new(
                    path.to_owned(),
                    AnyFileContent::StringContent(content.to_owned()),
                    None,
                    None,
                )],
                failed_files: Vec::new(),
            }),
        },
        context: Arc::new([]),
    }
}

/// A follow-up that answers one call of a round and leaves the other without a result, as when the
/// user rejects one of two reads, is restored as an answered turn rather than a cancelled one. A
/// third turn follows it, because the restore judges an exchange by its last input only when a
/// later exchange follows.
#[test]
fn a_restored_turn_that_answers_one_of_two_calls_is_not_cancelled() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let calls = Arc::new(Mutex::new(0));
        let counted = calls.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |_| {
                let mut calls = counted.lock().unwrap();
                *calls += 1;
                match *calls {
                    1 => chat_read_files_calls(&["/repo/a.txt", "/repo/b.txt"]),
                    2 => chat_answer(&["Only a.txt was read."]),
                    _ => chat_answer(&["You are welcome."]),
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
        // Reads then wait for approval, so the test decides which call gets a result.
        let terminal_view_id = harness.terminal_id();
        app.update(|ctx| {
            AIExecutionProfilesModel::handle(ctx).update(ctx, |profiles, ctx| {
                profiles.set_read_files(
                    profiles.active_profile(Some(terminal_view_id), ctx).id(),
                    &ActionPermission::AlwaysAsk,
                    ctx,
                );
            });
        });
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);

        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("read a.txt and b.txt")],
        )
        .await;
        let (read, unanswered) = with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation
                .root_task_exchanges()
                .next()
                .expect("the first exchange");
            let output = exchange.output_status.output().expect("output").get();
            let ids: Vec<_> = output.actions().map(|action| action.id.clone()).collect();
            let [read, unanswered] = ids.as_slice() else {
                panic!("expected two calls, got {ids:?}");
            };
            (read.clone(), unanswered.clone())
        });
        let root = optimistic_root_id(&app, conversation_id);
        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![file_read_input(&read, &root, "/repo/a.txt", "alpha\n")],
        )
        .await;
        settle_slowly(&mut app, |app| {
            with_conversation(app, conversation_id, |conversation| {
                conversation
                    .root_task_exchanges()
                    .nth(1)
                    .is_some_and(|exchange| {
                        matches!(exchange.output_status, AIAgentOutputStatus::Finished { .. })
                    })
            })
        })
        .await;

        let history: Vec<_> = lines(&next_request_task(&app, conversation_id, &root.to_string()))
            .into_iter()
            .map(|line| {
                line.replace(&read.to_string(), "<read>")
                    .replace(&unanswered.to_string(), "<unanswered>")
            })
            .collect();
        assert_eq!(
            history[history.len() - 3..],
            [
                "tool_result:<unanswered>",
                "tool_result:<read>",
                "output:Only a.txt was read."
            ]
        );
        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("thanks")],
        )
        .await;
        settle_slowly(&mut app, |app| {
            with_conversation(app, conversation_id, |conversation| {
                conversation
                    .root_task_exchanges()
                    .nth(2)
                    .is_some_and(|exchange| {
                        matches!(exchange.output_status, AIAgentOutputStatus::Finished { .. })
                    })
            })
        })
        .await;

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        let exchanges: Vec<_> = restored.root_task_exchanges().collect();
        let [_, answered_one, _] = exchanges.as_slice() else {
            panic!("expected three exchanges, got {}", exchanges.len());
        };
        assert!(
            matches!(
                &answered_one.output_status,
                AIAgentOutputStatus::Finished {
                    finished_output: FinishedAIAgentOutput::Success { .. }
                }
            ),
            "{:?}",
            answered_one.output_status
        );
    });
}

fn begin() -> Action {
    Action::BeginTransaction(BeginTransaction {})
}

fn commit() -> Action {
    Action::CommitTransaction(CommitTransaction {})
}

fn rollback() -> Action {
    Action::RollbackTransaction(RollbackTransaction {})
}

fn reasoning(text: &str) -> Kind {
    Kind::AgentReasoning(api::message::AgentReasoning {
        reasoning: text.to_owned(),
        finished_duration: None,
    })
}

fn append_text(task_id: &str, message_id: &str, text: &str) -> Action {
    append(
        task_id,
        message_id,
        api::Message {
            message: Some(output(text)),
            ..Default::default()
        },
        "agent_output.text",
    )
}

fn append_reasoning(task_id: &str, message_id: &str, text: &str) -> Action {
    append(
        task_id,
        message_id,
        api::Message {
            message: Some(reasoning(text)),
            ..Default::default()
        },
        "agent_reasoning.reasoning",
    )
}

/// Replaces the whole text of the output message `message_id`.
fn replace_text(task_id: &str, message_id: &str, text: &str) -> Action {
    Action::UpdateTaskMessage(UpdateTaskMessage {
        task_id: task_id.to_owned(),
        message: Some(api::Message {
            id: message_id.to_owned(),
            task_id: task_id.to_owned(),
            message: Some(output(text)),
            ..Default::default()
        }),
        mask: Some(FieldMask {
            paths: vec!["agent_output.text".to_owned()],
        }),
    })
}

/// The output the AI block of the conversation's `index`th root exchange renders.
fn rendered_output(app: &App, conversation_id: AIConversationId, index: usize) -> String {
    let exchange_id = with_conversation(app, conversation_id, |conversation| {
        conversation
            .root_task_exchanges()
            .nth(index)
            .expect("the exchange exists")
            .id
    });
    app.read(|ctx| {
        AIBlockModelImpl::<AIBlock>::new(exchange_id, conversation_id, false, false, ctx)
            .expect("the block's model")
            .status(ctx)
            .output_to_render()
            .map(|output| format!("{:?}", output.get().messages))
            .unwrap_or_default()
    })
}

fn restored_output(conversation: &AIConversation, index: usize) -> String {
    let exchange = conversation
        .root_task_exchanges()
        .nth(index)
        .expect("the exchange exists");
    format!(
        "{:?}",
        exchange
            .output_status
            .output()
            .expect("output")
            .get()
            .messages
    )
}

fn pending_action_ids(
    app: &App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
) -> Vec<AIAgentActionId> {
    harness.terminal.read(app, |view, ctx| {
        view.ai_action_model()
            .as_ref(ctx)
            .get_pending_actions_for_conversation(&conversation_id)
            .map(|action| action.id.clone())
            .collect()
    })
}

/// The harness wraps each model round in a transaction so that it can withdraw a round whose
/// command it decides not to send, then call the model again in the same request.
#[test]
fn a_rollback_withdraws_the_round_from_the_task_the_block_the_snapshot_and_the_next_request() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("clean up")])],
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
                        vec![message("m-uq-1", ROOT, "req-1", user_query("clean up"))],
                    ),
                ]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message(
                        "m-think-1",
                        ROOT,
                        "req-1",
                        reasoning("WITHDRAWN thought"),
                    )],
                )]),
                actions(vec![append_reasoning(ROOT, "m-think-1", " goes on")]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-1", ROOT, "req-1", output("WITHDRAWN text"))],
                )]),
                actions(vec![append_text(ROOT, "m-out-1", " goes on")]),
            ],
        );
        let before = rendered_output(&app, conversation_id, 0);
        assert!(before.contains("WITHDRAWN thought goes on"), "{before}");
        assert!(before.contains("WITHDRAWN text goes on"), "{before}");

        emit(&mut app, &stream, vec![actions(vec![rollback()])]);
        let after = rendered_output(&app, conversation_id, 0);
        assert!(!after.contains("WITHDRAWN"), "{after}");
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:clean up"]
        );

        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-1", output("KEPT text"))],
                )]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(rendered.contains("KEPT text"), "{rendered}");
        assert!(!rendered.contains("WITHDRAWN"), "{rendered}");
        with_conversation(&app, conversation_id, |conversation| {
            let exchanges = conversation.root_task_exchanges().collect::<Vec<_>>();
            assert_eq!(exchanges.len(), 1);
            let output = exchanges[0].output_status.output().expect("output").get();
            assert_eq!(output.text_from_agent_reasoning().count(), 0);
            assert_eq!(output.text_from_agent_output().count(), 1);
        });
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:clean up", "output:KEPT text"]
        );

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id)
        );
        let restored_rendered = restored_output(&restored, 0);
        assert!(
            restored_rendered.contains("KEPT text"),
            "{restored_rendered}"
        );
        assert!(
            !restored_rendered.contains("WITHDRAWN"),
            "{restored_rendered}"
        );

        // The conversation goes on, and a later request withdraws only its own round.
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
                    vec![message("m-uq-2", ROOT, "req-2", user_query("again"))],
                )]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-3", ROOT, "req-2", output("WITHDRAWN again"))],
                )]),
                actions(vec![rollback()]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-4", ROOT, "req-2", output("KEPT again"))],
                )]),
                actions(vec![commit()]),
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
                "user_query:clean up",
                "output:KEPT text",
                "user_query:again",
                "output:KEPT again"
            ]
        );
        let rendered = rendered_output(&app, conversation_id, 1);
        assert!(rendered.contains("KEPT again"), "{rendered}");
        assert!(!rendered.contains("WITHDRAWN"), "{rendered}");
    });
}

/// A request whose stream has sent the query and then, inside a transaction, a round of output.
fn stream_a_round_in_a_transaction(
    app: &mut App,
    harness: &ControllerHarness,
) -> ModelHandle<ResponseStream> {
    let conversation_id = new_conversation(app, harness);
    let optimistic_root = optimistic_root_id(app, conversation_id);
    let (_, stream) = start_request(
        app,
        harness,
        conversation_id,
        vec![(optimistic_root, vec![user_query_input("clean up")])],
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
                    vec![message("m-uq-1", ROOT, "req-1", user_query("clean up"))],
                ),
            ]),
            actions(vec![begin()]),
            actions(vec![add(
                ROOT,
                vec![message("m-out-1", ROOT, "req-1", output("WITHDRAWN text"))],
            )]),
        ],
    );
    stream
}

/// The withdrawn text stays on screen until a later event redraws the block.
#[test]
fn a_rollback_does_not_redraw_the_block() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (_recorder, events) = record_task_events(&mut app);
        let stream = stream_a_round_in_a_transaction(&mut app, &harness);

        events.lock().unwrap().clear();
        emit(&mut app, &stream, vec![actions(vec![rollback()])]);
        let recorded = events.lock().unwrap().clone();
        assert!(
            recorded.is_empty(),
            "the rollback tells no view to redraw: {recorded:?}"
        );
    });
}

/// The events that take withdrawn text off the screen: the next message the stream adds, and the
/// end of the stream. Opening the next round's transaction is not one of them.
#[test]
fn after_a_rollback_the_next_message_and_the_stream_end_redraw_the_block() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (_recorder, events) = record_task_events(&mut app);
        let stream = stream_a_round_in_a_transaction(&mut app, &harness);
        emit(&mut app, &stream, vec![actions(vec![rollback()])]);

        events.lock().unwrap().clear();
        emit(&mut app, &stream, vec![actions(vec![begin()])]);
        let recorded = events.lock().unwrap().clone();
        assert!(
            recorded.is_empty(),
            "opening a transaction tells no view to redraw: {recorded:?}"
        );
        emit(
            &mut app,
            &stream,
            vec![actions(vec![add(
                ROOT,
                vec![message("m-out-2", ROOT, "req-1", output("KEPT text"))],
            )])],
        );
        let recorded = events.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec!["updated_exchange"],
            "the next message redraws the block"
        );

        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![commit()]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-3", ROOT, "req-1", output("WITHDRAWN again"))],
                )]),
                actions(vec![rollback()]),
            ],
        );
        events.lock().unwrap().clear();
        emit(&mut app, &stream, vec![done()]);
        let recorded = events.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec!["updated_exchange"],
            "the end of the stream redraws the block"
        );
    });
}

/// Why a rollback is enough to withdraw a command the harness decides not to send: nothing runs a
/// call until the transport ends the stream, after `StreamFinished`.
#[test]
fn calls_are_picked_up_when_the_stream_ends_so_a_rolled_back_call_never_runs() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, conversation_id);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(optimistic_root, vec![user_query_input("tidy up")])],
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
                        vec![message("m-uq-1", ROOT, "req-1", user_query("tidy up"))],
                    ),
                ]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![
                        message("m-out-1", ROOT, "req-1", output("WITHDRAWN")),
                        message(
                            "m-call-1",
                            ROOT,
                            "req-1",
                            harness_shell_call("call-withdrawn", "exit"),
                        ),
                    ],
                )]),
            ],
        );
        let_background_work_settle(&mut app).await;
        assert!(!has_unfinished_actions(&app, &harness, conversation_id));

        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![rollback()]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![
                        message("m-out-2", ROOT, "req-1", output("KEPT")),
                        message(
                            "m-call-2",
                            ROOT,
                            "req-1",
                            harness_shell_call("call-kept", "ls"),
                        ),
                    ],
                )]),
                actions(vec![commit()]),
                done(),
            ],
        );
        let_background_work_settle(&mut app).await;
        assert!(
            !has_unfinished_actions(&app, &harness, conversation_id),
            "not even StreamFinished picks the call up"
        );

        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            has_unfinished_actions(app, &harness, conversation_id)
        })
        .await;
        assert_eq!(
            pending_action_ids(&app, &harness, conversation_id),
            vec![AIAgentActionId::from("call-kept".to_owned())]
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:tidy up", "output:KEPT", "tool_call:call-kept"]
        );
    });
}

/// Why the harness writes the root task and the echoed query before its first transaction.
#[test]
fn a_rollback_also_withdraws_a_root_task_or_a_query_echo_written_inside_the_transaction() {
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
                actions(vec![begin()]),
                actions(vec![
                    create_root(ROOT),
                    add(
                        ROOT,
                        vec![message("m-uq-1", ROOT, "req-1", user_query("say hello"))],
                    ),
                ]),
                actions(vec![rollback()]),
            ],
        );
        with_conversation(&app, conversation_id, |conversation| {
            assert!(
                conversation.get_root_task().is_none(),
                "the new root is deleted, and the optimistic root it replaced is gone"
            );
            assert!(conversation.compute_active_tasks().is_empty());
        });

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
                actions(vec![create_root(ROOT)]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![
                        message("m-uq-1", ROOT, "req-1", user_query("say hello")),
                        message("m-out-1", ROOT, "req-1", output("WITHDRAWN")),
                    ],
                )]),
                actions(vec![rollback()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-1", output("KEPT"))],
                )]),
            ],
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["output:KEPT"],
            "the query is gone from the history"
        );
    });
}

/// A rollback puts each task back as it was when the transaction first saved it. Creating a task
/// and adding messages save it; appending to or replacing a message does not.
#[test]
fn a_rollback_restores_each_task_as_the_first_add_inside_the_transaction_found_it() {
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
                        ROOT,
                        vec![
                            message("m-uq-1", ROOT, "req-1", user_query("say hello")),
                            message("m-out-1", ROOT, "req-1", output("Hello")),
                        ],
                    ),
                ]),
                actions(vec![begin()]),
                actions(vec![append_text(ROOT, "m-out-1", ", appended")]),
                actions(vec![rollback()]),
            ],
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello", "output:Hello, appended"],
            "an append alone leaves nothing to restore"
        );
        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(rendered.contains("Hello, appended"), "{rendered}");

        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-1", output("ADDED"))],
                )]),
                actions(vec![append_text(ROOT, "m-out-1", " TWICE")]),
                actions(vec![rollback()]),
            ],
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello", "output:Hello, appended"],
            "after an add, a later append to an earlier message is undone too"
        );
        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(!rendered.contains("TWICE"), "{rendered}");
        assert!(!rendered.contains("ADDED"), "{rendered}");

        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![begin()]),
                actions(vec![replace_text(ROOT, "m-out-1", "Replaced")]),
                actions(vec![rollback()]),
            ],
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello", "output:Replaced"],
            "a replacement alone leaves nothing to restore"
        );
    });
}

/// The fallback for withdrawing text without a transaction: rewriting the sent message in place.
#[test]
fn replacing_a_streamed_message_redraws_the_block_and_changes_the_next_request_and_the_snapshot() {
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
                        ROOT,
                        vec![
                            message("m-uq-1", ROOT, "req-1", user_query("say hello")),
                            message("m-out-1", ROOT, "req-1", output("ORIGINAL text")),
                        ],
                    ),
                ]),
            ],
        );
        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(rendered.contains("ORIGINAL text"), "{rendered}");

        events.lock().unwrap().clear();
        emit(
            &mut app,
            &stream,
            vec![actions(vec![replace_text(
                ROOT,
                "m-out-1",
                "REWRITTEN text",
            )])],
        );
        let recorded = events.lock().unwrap().clone();
        assert!(
            recorded.contains(&"updated_exchange".to_owned()),
            "the block is told to redraw: {recorded:?}"
        );
        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(rendered.contains("REWRITTEN text"), "{rendered}");
        assert!(!rendered.contains("ORIGINAL"), "{rendered}");

        emit(&mut app, &stream, vec![done()]);
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello", "output:REWRITTEN text"]
        );
        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id)
        );
        let restored_rendered = restored_output(&restored, 0);
        assert!(
            restored_rendered.contains("REWRITTEN text"),
            "{restored_rendered}"
        );
        assert!(
            !restored_rendered.contains("ORIGINAL"),
            "{restored_rendered}"
        );
    });
}

/// The client keeps a transaction open across requests, so the harness has to close every
/// transaction it opens before `StreamFinished`.
#[test]
fn a_transaction_left_open_at_stream_end_rolls_back_into_the_previous_request() {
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
                        ROOT,
                        vec![message("m-uq-1", ROOT, "req-1", user_query("say hello"))],
                    ),
                ]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-1", ROOT, "req-1", output("Hello"))],
                )]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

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
                    vec![message("m-uq-2", ROOT, "req-2", user_query("again"))],
                )]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-2", output("Again"))],
                )]),
                actions(vec![rollback()]),
            ],
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello"],
            "the rollback goes back to where the first request opened the transaction"
        );
        with_conversation(&app, conversation_id, |conversation| {
            let exchanges = conversation.root_task_exchanges().collect::<Vec<_>>();
            assert_eq!(exchanges.len(), 1, "the second request's exchange is gone");
            assert!(
                !exchanges[0].output_status.is_finished(),
                "the first exchange is streaming again"
            );
        });
    });
}

/// What the user keeps when they stop a request in the middle of a round.
#[test]
fn stopping_mid_transaction_keeps_the_streamed_round_and_closes_the_transaction() {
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
                        ROOT,
                        vec![message("m-uq-1", ROOT, "req-1", user_query("say hello"))],
                    ),
                ]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-1", ROOT, "req-1", output("PARTIAL"))],
                )]),
            ],
        );
        harness.update_controller(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress(
                conversation_id,
                CancellationReason::ManuallyCancelled,
                ctx,
            )
        });
        settle(&mut app, |app| {
            conversation_status(app, conversation_id) == Some(ConversationStatus::Cancelled)
        })
        .await;
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello", "output:PARTIAL"]
        );
        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(rendered.contains("PARTIAL"), "{rendered}");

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
                    vec![message("m-uq-2", ROOT, "req-2", user_query("again"))],
                )]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-2", output("WITHDRAWN"))],
                )]),
                actions(vec![rollback()]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:say hello", "output:PARTIAL", "user_query:again"],
            "the next request's rollback stops at its own transaction"
        );
    });
}

/// A command call with the flags the harness always sends.
fn harness_shell_call(tool_call_id: &str, command: &str) -> Kind {
    Kind::ToolCall(api::message::ToolCall {
        tool_call_id: tool_call_id.to_owned(),
        tool: Some(Tool::RunShellCommand(
            api::message::tool_call::RunShellCommand {
                command: command.to_owned(),
                is_read_only: false,
                is_risky: true,
                wait_until_complete_value: Some(WaitUntilCompleteValue::WaitUntilComplete(true)),
                ..Default::default()
            },
        )),
    })
}

/// A read that waits for the command `command_id` to finish.
fn read_call(tool_call_id: &str, command_id: &str) -> Kind {
    Kind::ToolCall(api::message::ToolCall {
        tool_call_id: tool_call_id.to_owned(),
        tool: Some(Tool::ReadShellCommandOutput(
            api::message::tool_call::ReadShellCommandOutput {
                command_id: command_id.to_owned(),
                delay: Some(Delay::OnCompletion(())),
            },
        )),
    })
}

fn read_result(tool_call_id: &str, result: ReadOutcome) -> Kind {
    Kind::ToolCallResult(api::message::ToolCallResult {
        tool_call_id: tool_call_id.to_owned(),
        context: None,
        result: Some(
            api::message::tool_call_result::Result::ReadShellCommandOutput(
                api::ReadShellCommandOutputResult {
                    command: "npm run dev".to_owned(),
                    result: Some(result),
                },
            ),
        ),
    })
}

fn read_result_input(tool_call_id: &str, result: ReadShellCommandOutputResult) -> AIAgentInput {
    AIAgentInput::ActionResult {
        result: AIAgentActionResult {
            id: AIAgentActionId::from(tool_call_id.to_owned()),
            task_id: TaskId::new(ROOT.to_owned()),
            result: AIAgentActionResultType::ReadShellCommandOutput(result),
        },
        context: Arc::new([]),
    }
}

/// A later turn on the root task: the request carries `input` and the harness answers with
/// `messages`.
async fn root_turn(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    request_id: &str,
    input: AIAgentInput,
    messages: Vec<api::Message>,
) {
    let (_, stream) = start_request(
        app,
        harness,
        conversation_id,
        vec![(TaskId::new(ROOT.to_owned()), vec![input])],
    );
    emit(
        app,
        &stream,
        vec![init(request_id), actions(vec![add(ROOT, messages)]), done()],
    );
    end_stream(app, &stream);
    settle(app, |app| {
        with_conversation(app, conversation_id, |conversation| {
            conversation
                .root_task_exchanges()
                .all(|exchange| exchange.output_status.is_finished())
        })
    })
    .await;
}

/// Step 2 waits on a long-running command without a CLI subtask: after the command's snapshot,
/// the harness itself sends reads in the root task until the command finishes.
#[test]
fn reads_in_the_root_task_round_trip_their_snapshots_and_final_result() {
    const COMMAND_ID: &str = "blk-1";
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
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
                                harness_shell_call("call-1", "npm run dev"),
                            ),
                        ],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            let action = output.actions().next().expect("the command is an action");
            assert!(
                matches!(
                    &action.action,
                    AIAgentActionType::RequestCommandOutput {
                        is_risky: Some(true),
                        is_read_only: Some(false),
                        wait_until_completion: true,
                        ..
                    }
                ),
                "{:?}",
                action.action
            );
        });

        root_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-2",
            command_result_input(
                "call-1",
                ROOT,
                RequestCommandOutputResult::LongRunningCommandSnapshot {
                    block_id: BlockId::from(COMMAND_ID.to_owned()),
                    command: "npm run dev".to_owned(),
                    grid_contents: "listening on 3000".to_owned(),
                    cursor: String::new(),
                    is_alt_screen_active: false,
                    activity: None,
                },
            ),
            vec![
                message(
                    "m-result-1",
                    ROOT,
                    "req-2",
                    shell_snapshot("call-1", "npm run dev", COMMAND_ID),
                ),
                message("m-read-1", ROOT, "req-2", read_call("read-1", COMMAND_ID)),
            ],
        )
        .await;
        with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().nth(1).expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            let action = output.actions().next().expect("the read is an action");
            assert_eq!(action.task_id, TaskId::new(ROOT.to_owned()));
            assert!(
                matches!(
                    &action.action,
                    AIAgentActionType::ReadShellCommandOutput {
                        block_id,
                        delay: Some(ShellCommandDelay::OnCompletion),
                    } if *block_id == BlockId::from(COMMAND_ID.to_owned())
                ),
                "{:?}",
                action.action
            );
        });

        root_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-3",
            read_result_input(
                "read-1",
                ReadShellCommandOutputResult::LongRunningCommandSnapshot {
                    command: "npm run dev".to_owned(),
                    block_id: BlockId::from(COMMAND_ID.to_owned()),
                    grid_contents: "still listening".to_owned(),
                    cursor: String::new(),
                    is_alt_screen_active: false,
                    is_preempted: true,
                    activity: None,
                },
            ),
            vec![
                message(
                    "m-result-2",
                    ROOT,
                    "req-3",
                    read_result(
                        "read-1",
                        ReadOutcome::LongRunningCommandSnapshot(
                            api::LongRunningShellCommandSnapshot {
                                output: "still listening".to_owned(),
                                command_id: COMMAND_ID.to_owned(),
                                is_preempted: true,
                                ..Default::default()
                            },
                        ),
                    ),
                ),
                message("m-read-2", ROOT, "req-3", read_call("read-2", COMMAND_ID)),
            ],
        )
        .await;

        root_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-4",
            read_result_input(
                "read-2",
                ReadShellCommandOutputResult::CommandFinished {
                    command: "npm run dev".to_owned(),
                    block_id: BlockId::from(COMMAND_ID.to_owned()),
                    output: "bye\n".to_owned(),
                    exit_code: ExitCode::from(0),
                    start_ts: None,
                    completed_ts: None,
                },
            ),
            vec![
                message(
                    "m-result-3",
                    ROOT,
                    "req-4",
                    read_result(
                        "read-2",
                        ReadOutcome::CommandFinished(api::ShellCommandFinished {
                            output: "bye\n".to_owned(),
                            exit_code: 0,
                            command_id: COMMAND_ID.to_owned(),
                            start_ts: None,
                            finish_ts: None,
                        }),
                    ),
                ),
                message("m-out-4", ROOT, "req-4", output("The server stopped.")),
            ],
        )
        .await;

        assert_eq!(next_request_task_ids(&app, conversation_id), vec![ROOT]);
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec![
                "user_query:start the server",
                "tool_call:call-1",
                "tool_result:call-1",
                "tool_call:read-1",
                "tool_result:read-1",
                "tool_call:read-2",
                "tool_result:read-2",
                "output:The server stopped."
            ]
        );

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id),
            "the restored conversation sends the same history"
        );
        let exchanges = restored.root_task_exchanges().collect::<Vec<_>>();
        assert_eq!(exchanges.len(), 4);
        let restored_read = exchanges[1].output_status.output().expect("output").get();
        assert!(
            restored_read.actions().any(|action| matches!(
                action.action,
                AIAgentActionType::ReadShellCommandOutput {
                    delay: Some(ShellCommandDelay::OnCompletion),
                    ..
                }
            )),
            "the restored read still waits for completion: {:?}",
            restored_read.actions().collect::<Vec<_>>()
        );
        let snapshot = &exchanges[2].input[0]
            .action_result()
            .expect("a result")
            .result;
        assert!(
            matches!(
                snapshot,
                AIAgentActionResultType::ReadShellCommandOutput(
                    ReadShellCommandOutputResult::LongRunningCommandSnapshot {
                        is_preempted: true,
                        ..
                    }
                )
            ),
            "{snapshot:?}"
        );
        let finished = &exchanges[3].input[0]
            .action_result()
            .expect("a result")
            .result;
        assert!(
            matches!(
                finished,
                AIAgentActionResultType::ReadShellCommandOutput(
                    ReadShellCommandOutputResult::CommandFinished { output, .. }
                ) if output == "bye\n"
            ),
            "{finished:?}"
        );
    });
}

/// What the harness receives for a read: a snapshot or the final result arrives as the call's
/// result, while a cancelled read sends nothing, so its call reaches the harness unanswered.
#[test]
fn read_results_reach_the_harness_as_call_results_except_a_cancelled_read() {
    let sent_snapshot =
        SentResult::try_from(ReadShellCommandOutputResult::LongRunningCommandSnapshot {
            command: "npm run dev".to_owned(),
            block_id: BlockId::from("blk-1".to_owned()),
            grid_contents: "still listening".to_owned(),
            cursor: String::new(),
            is_alt_screen_active: false,
            is_preempted: true,
            activity: None,
        });
    assert!(
        matches!(
            &sent_snapshot,
            Ok(SentResult::ReadShellCommandOutput(api::ReadShellCommandOutputResult {
                result: Some(ReadOutcome::LongRunningCommandSnapshot(snapshot)),
                ..
            })) if snapshot.is_preempted && snapshot.command_id == "blk-1"
        ),
        "{sent_snapshot:?}"
    );

    let sent_finished = SentResult::try_from(ReadShellCommandOutputResult::CommandFinished {
        command: "npm run dev".to_owned(),
        block_id: BlockId::from("blk-1".to_owned()),
        output: "bye\n".to_owned(),
        exit_code: ExitCode::from(3),
        start_ts: None,
        completed_ts: None,
    });
    assert!(
        matches!(
            &sent_finished,
            Ok(SentResult::ReadShellCommandOutput(api::ReadShellCommandOutputResult {
                result: Some(ReadOutcome::CommandFinished(finished)),
                ..
            })) if finished.exit_code == 3 && finished.output == "bye\n"
        ),
        "{sent_finished:?}"
    );

    let sent_cancelled = SentResult::try_from(ReadShellCommandOutputResult::Cancelled);
    assert!(
        matches!(sent_cancelled, Err(ConvertToAPITypeError::Ignore)),
        "{sent_cancelled:?}"
    );
}

/// Starts a command in the pane's terminal that is still running, as an agent's command is once
/// its snapshot has gone back.
fn start_long_running_command(
    app: &mut App,
    harness: &ControllerHarness,
) -> (Arc<FairMutex<TerminalModel>>, BlockId) {
    register_recording_controller(app);
    let terminal_model = harness.terminal.read(app, |view, _| view.model.clone());
    let block_id = {
        let mut model = terminal_model.lock();
        model.simulate_long_running_block("npm run dev", "listening on 3000");
        model.active_block_id().clone()
    };
    (terminal_model, block_id)
}

/// Commands, and reads that see their command finish, report to this singleton, which only the app
/// registers.
fn register_recording_controller(app: &mut App) {
    if !app.read(|ctx| ctx.has_singleton_model::<RecordingController>()) {
        app.add_singleton_model(|_| RecordingController::new());
    }
}

/// A first turn whose only call is a read of the running command `block_id`.
fn read_turn(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    block_id: &BlockId,
) {
    call_turn(
        app,
        harness,
        conversation_id,
        "wait for the server",
        read_call("read-1", &block_id.to_string()),
    );
}

/// A first turn that asks `query` and whose only output is `call`.
fn call_turn(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    query: &str,
    call: Kind,
) {
    let optimistic_root = optimistic_root_id(app, conversation_id);
    let (_, stream) = start_request(
        app,
        harness,
        conversation_id,
        vec![(optimistic_root, vec![user_query_input(query)])],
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
                        message("m-uq-1", ROOT, "req-1", user_query(query)),
                        message("m-call-1", ROOT, "req-1", call),
                    ],
                ),
            ]),
            done(),
        ],
    );
    end_stream(app, &stream);
}

fn action_status(
    app: &App,
    harness: &ControllerHarness,
    id: &AIAgentActionId,
) -> Option<AIActionStatus> {
    harness.terminal.read(app, |view, ctx| {
        view.ai_action_model().as_ref(ctx).get_action_status(id)
    })
}

fn action_result(
    app: &App,
    harness: &ControllerHarness,
    id: &AIAgentActionId,
) -> Option<Arc<AIAgentActionResult>> {
    harness.terminal.read(app, |view, ctx| {
        view.ai_action_model()
            .as_ref(ctx)
            .get_action_result(id)
            .cloned()
    })
}

/// The shell's precmd once the command is over, which is what a waiting read listens for.
fn report_precmd(app: &mut App, harness: &ControllerHarness) {
    let dispatcher = harness
        .terminal
        .read(app, |view, _| view.model_event_dispatcher().clone());
    dispatcher.update(app, |_, ctx| {
        ctx.emit(TerminalModelEvent::BlockMetadataReceived(
            BlockMetadataReceivedEvent {
                block_metadata: BlockMetadata::new(None, Some("/tmp".to_owned())),
                block_index: BlockIndex::zero(),
                is_after_in_band_command: false,
                is_done_bootstrapping: true,
            },
        ));
    });
}

/// A conversation whose read of a running command has started waiting, which it does without
/// approval.
async fn read_waiting_on_a_running_command(
    app: &mut App,
    harness: &ControllerHarness,
) -> (
    Arc<FairMutex<TerminalModel>>,
    BlockId,
    AIConversationId,
    AIAgentActionId,
) {
    let (terminal_model, block_id) = start_long_running_command(app, harness);
    let conversation_id = new_conversation(app, harness);
    read_turn(app, harness, conversation_id, &block_id);
    let read = AIAgentActionId::from("read-1".to_owned());
    settle(app, |app| {
        matches!(
            action_status(app, harness, &read),
            Some(AIActionStatus::RunningAsync)
        )
    })
    .await;
    (terminal_model, block_id, conversation_id, read)
}

/// The read keeps waiting past the deadline at which a command call returns its snapshot.
#[test]
fn a_read_in_the_root_task_waits_for_the_running_command_and_reports_it_finished() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (terminal_model, block_id, conversation_id, read) =
            read_waiting_on_a_running_command(&mut app, &harness).await;

        Timer::after(ShellCommandExecutor::MAX_WAIT_DURATION + Duration::from_millis(500)).await;
        let_background_work_settle(&mut app).await;
        let status = action_status(&app, &harness, &read);
        assert!(
            matches!(status, Some(AIActionStatus::RunningAsync)),
            "{status:?}"
        );

        terminal_model.lock().finish_block();
        report_precmd(&mut app, &harness);
        settle(&mut app, |app| {
            action_result(app, &harness, &read).is_some()
        })
        .await;
        let result = action_result(&app, &harness, &read).expect("the read finished");
        assert_eq!(result.task_id, TaskId::new(ROOT.to_owned()));
        assert!(
            matches!(
                &result.result,
                AIAgentActionResultType::ReadShellCommandOutput(
                    ReadShellCommandOutputResult::CommandFinished {
                        block_id: finished,
                        output,
                        ..
                    }
                ) if *finished == block_id && output.contains("listening on 3000")
            ),
            "{:?}",
            result.result
        );

        settle(&mut app, |app| {
            with_conversation(app, conversation_id, |conversation| {
                conversation.root_task_exchanges().count() == 2
            })
        })
        .await;
        with_conversation(&app, conversation_id, |conversation| {
            let follow_up = conversation.root_task_exchanges().nth(1).expect("exchange");
            let sent = follow_up.input[0]
                .action_result()
                .expect("the follow-up carries the read's result");
            assert_eq!(sent.id, read);
            assert_eq!(sent.task_id, TaskId::new(ROOT.to_owned()));
        });
    });
}

/// While a read waits, the terminal's data layer still writes the user's bytes to the command. Only
/// the data layer: the view keeps keystrokes in the agent input while a read waits, so what the
/// user types does not reach the command.
#[test]
fn a_waiting_read_leaves_the_command_writable_at_the_data_layer() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        read_waiting_on_a_running_command(&mut app, &harness).await;

        assert!(
            harness.terminal.update(&mut app, |view, ctx| {
                view.write_user_bytes_to_pty(b"y".to_vec(), ctx)
            }),
            "the data layer writes the bytes to the command while the read waits"
        );
    });
}

/// A manual cancellation marks the conversation cancelled and leaves the read's call in the history
/// without a result, which the harness has to answer before the next model call.
#[test]
fn cancelling_the_conversation_during_a_read_leaves_the_command_running() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (terminal_model, block_id, conversation_id, read) =
            read_waiting_on_a_running_command(&mut app, &harness).await;

        harness.update_controller(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress(
                conversation_id,
                CancellationReason::ManuallyCancelled,
                ctx,
            )
        });
        settle(&mut app, |app| {
            action_result(app, &harness, &read).is_some()
        })
        .await;
        let ended = action_result(&app, &harness, &read).expect("the read ended");
        assert!(
            matches!(
                ended.result,
                AIAgentActionResultType::ReadShellCommandOutput(
                    ReadShellCommandOutputResult::Cancelled
                )
            ),
            "{:?}",
            ended.result
        );
        {
            let model = terminal_model.lock();
            assert_eq!(model.active_block_id(), &block_id);
            assert!(model.block_list().active_block().is_executing());
        }
        let_background_work_settle(&mut app).await;
        assert_eq!(
            conversation_status(&app, conversation_id),
            Some(ConversationStatus::Cancelled)
        );
        assert_eq!(
            with_conversation(&app, conversation_id, |c| c.root_task_exchanges().count()),
            1,
            "a cancelled read sends no follow-up"
        );
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:wait for the server", "tool_call:read-1"],
            "the next request carries the read without a result"
        );
    });
}

/// A follow-up ends the wait the way a cancellation does, but the conversation goes on, and the
/// follow-up's request does not answer the read's call either.
#[test]
fn a_follow_up_during_a_read_ends_the_wait_and_leaves_the_command_running() {
    App::test((), |mut app| async move {
        // Online, a prompt while a command runs becomes a question about it, in a CLI subtask.
        let _offline = override_offline_on_all_threads(true);
        let harness = controller_harness(&mut app);
        let (terminal_model, block_id, conversation_id, read) =
            read_waiting_on_a_running_command(&mut app, &harness).await;
        let (_recorder, statuses) = record_statuses(&mut app, conversation_id);

        harness.send_prompt_in(&mut app, conversation_id, "never mind");
        settle(&mut app, |app| {
            action_result(app, &harness, &read).is_some()
        })
        .await;
        let ended = action_result(&app, &harness, &read).expect("the read ended");
        assert!(
            matches!(
                ended.result,
                AIAgentActionResultType::ReadShellCommandOutput(
                    ReadShellCommandOutputResult::Cancelled
                )
            ),
            "{:?}",
            ended.result
        );
        {
            let model = terminal_model.lock();
            assert_eq!(model.active_block_id(), &block_id);
            assert!(model.block_list().active_block().is_executing());
        }
        let_background_work_settle(&mut app).await;
        let statuses = statuses.lock().unwrap().clone();
        assert!(
            !statuses.contains(&ConversationStatus::Cancelled),
            "{statuses:?}"
        );
        assert_eq!(
            exchange_count(&app, conversation_id),
            2,
            "the follow-up goes out, and no request answers the read"
        );
        with_conversation(&app, conversation_id, |conversation| {
            let follow_up = &conversation
                .root_task_exchanges()
                .nth(1)
                .expect("the follow-up's exchange")
                .input;
            assert!(
                follow_up.iter().any(|input| matches!(
                    input,
                    AIAgentInput::UserQuery { query, .. } if query == "never mind"
                )),
                "{follow_up:?}"
            );
            let sent_for_read = follow_up
                .iter()
                .filter_map(AIAgentInput::action_result)
                .filter(|result| result.id == read)
                .filter_map(|result| SentInput::try_from(result.clone()).ok())
                .collect::<Vec<_>>();
            assert!(
                sent_for_read.is_empty(),
                "the follow-up's request answers the read: {sent_for_read:?}"
            );
        });
    });
}

/// Records the commands the pane's shell command executor hands to the terminal to run.
struct ExecutedCommands {
    commands: Arc<Mutex<Vec<String>>>,
}

impl Entity for ExecutedCommands {
    type Event = ();
}

fn record_executed_commands(
    app: &mut App,
    harness: &ControllerHarness,
) -> (ModelHandle<ExecutedCommands>, Arc<Mutex<Vec<String>>>) {
    let executor = harness.terminal.read(app, |view, ctx| {
        view.ai_action_model()
            .as_ref(ctx)
            .shell_command_executor(ctx)
    });
    let commands = Arc::new(Mutex::new(Vec::new()));
    let recorder = app.add_model(|ctx: &mut ModelContext<ExecutedCommands>| {
        ctx.subscribe_to_model(&executor, |me, _, event, _| {
            if let ShellCommandExecutorEvent::ExecuteCommand { command, .. } = event {
                me.commands.lock().unwrap().push(command.clone());
            }
        });
        ExecutedCommands {
            commands: commands.clone(),
        }
    });
    (recorder, commands)
}

/// Approves the pending action `id` the way the confirmation card's run button does.
fn approve(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    id: &AIAgentActionId,
) {
    harness.terminal.update(app, |view, ctx| {
        view.ai_action_model().update(ctx, |actions, ctx| {
            actions.execute_action(id, conversation_id, ctx)
        });
    });
}

#[test]
fn a_harness_command_waits_for_approval_in_the_default_profile_then_goes_to_the_terminal() {
    const COMMAND: &str = "ls /sublight-no-such-directory";
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let arguments = serde_json::json!({ "command": COMMAND, "uses_pager": true }).to_string();
        let mut endpoint = mockito::Server::new();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |_| {
                chat_call("Let me look.", "call_run", "run_shell_command", &arguments)
            })
            .create();
        let harness = logged_out_pane(&mut app);
        give_pane_a_local_bash_session(&mut app, &harness);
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
        let conversation_id = new_conversation(&mut app, &harness);
        let (_recorder, executed) = record_executed_commands(&mut app, &harness);

        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("what is in there?")],
        )
        .await;
        settle(&mut app, |app| {
            matches!(
                conversation_status(app, conversation_id),
                Some(ConversationStatus::Blocked { .. })
            )
        })
        .await;

        let id = with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            let action = output.actions().next().expect("the call is an action");
            assert!(
                matches!(
                    &action.action,
                    AIAgentActionType::RequestCommandOutput {
                        command,
                        is_risky: Some(true),
                        is_read_only: Some(false),
                        uses_pager: Some(true),
                        wait_until_completion: true,
                        ..
                    } if command == COMMAND
                ),
                "{:?}",
                action.action
            );
            action.id.clone()
        });
        Timer::after(ShellCommandExecutor::MAX_WAIT_DURATION).await;
        let_background_work_settle(&mut app).await;
        let status = action_status(&app, &harness, &id);
        assert!(
            matches!(status, Some(AIActionStatus::Blocked)),
            "{status:?}"
        );
        assert!(
            executed.lock().unwrap().is_empty(),
            "nothing reaches the terminal before the user approves"
        );

        register_recording_controller(&mut app);
        approve(&mut app, &harness, conversation_id, &id);
        settle(&mut app, |_| !executed.lock().unwrap().is_empty()).await;

        let wrapped = executed.lock().unwrap().clone();
        assert_eq!(wrapped, [format!("({COMMAND}) | command cat")]);
        // The test pane has no shell behind its terminal, so the command never runs there and no
        // result comes back; the wrapped command runs in real shells instead, to show which exit
        // code the terminal would report.
        for shell in [["/bin/bash", "-c"], ["/bin/zsh", "-fc"]] {
            let exit_code = |command: &str| {
                command::blocking::Command::new(shell[0])
                    .args([shell[1], command])
                    .output()
                    .expect("the shell runs")
                    .status
                    .code()
            };
            assert_ne!(exit_code(COMMAND), Some(0), "{shell:?}");
            assert_eq!(
                exit_code(&wrapped[0]),
                Some(0),
                "{shell:?}: the pipe's exit code is that of `cat`"
            );
        }
    });
}

#[test]
fn a_timed_read_returns_as_soon_as_the_command_ends() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (terminal_model, block_id) = start_long_running_command(&mut app, &harness);
        let conversation_id = new_conversation(&mut app, &harness);
        let timed_read = Kind::ToolCall(api::message::ToolCall {
            tool_call_id: "read-1".to_owned(),
            tool: Some(Tool::ReadShellCommandOutput(
                api::message::tool_call::ReadShellCommandOutput {
                    command_id: block_id.to_string(),
                    delay: Some(Delay::Duration(prost_types::Duration {
                        seconds: 60,
                        nanos: 0,
                    })),
                },
            )),
        });
        call_turn(
            &mut app,
            &harness,
            conversation_id,
            "wait a minute for the server",
            timed_read,
        );
        let read = AIAgentActionId::from("read-1".to_owned());
        settle(&mut app, |app| {
            matches!(
                action_status(app, &harness, &read),
                Some(AIActionStatus::RunningAsync)
            )
        })
        .await;
        Timer::after(ShellCommandExecutor::MAX_WAIT_DURATION).await;
        let_background_work_settle(&mut app).await;
        let status = action_status(&app, &harness, &read);
        assert!(
            matches!(status, Some(AIActionStatus::RunningAsync)),
            "{status:?}"
        );

        let ended = Instant::now();
        terminal_model.lock().finish_block();
        report_precmd(&mut app, &harness);
        settle(&mut app, |app| {
            action_result(app, &harness, &read).is_some()
        })
        .await;

        assert!(
            ended.elapsed() < Duration::from_secs(10),
            "{:?}",
            ended.elapsed()
        );
        let result = action_result(&app, &harness, &read).expect("the read returned");
        assert!(
            matches!(
                &result.result,
                AIAgentActionResultType::ReadShellCommandOutput(
                    ReadShellCommandOutputResult::CommandFinished { block_id: finished, .. }
                ) if *finished == block_id
            ),
            "{:?}",
            result.result
        );
    });
}

#[test]
fn a_command_approved_while_another_runs_comes_back_busy_naming_the_running_one() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let (_terminal_model, running) = start_long_running_command(&mut app, &harness);
        let conversation_id = new_conversation(&mut app, &harness);
        call_turn(
            &mut app,
            &harness,
            conversation_id,
            "list the files",
            harness_shell_call("call-1", "ls"),
        );
        let call = AIAgentActionId::from("call-1".to_owned());
        settle(&mut app, |app| {
            matches!(
                action_status(app, &harness, &call),
                Some(AIActionStatus::Blocked)
            )
        })
        .await;

        approve(&mut app, &harness, conversation_id, &call);
        settle(&mut app, |app| {
            action_result(app, &harness, &call).is_some()
        })
        .await;

        let result = action_result(&app, &harness, &call).expect("the command returned");
        assert_eq!(
            result.result,
            AIAgentActionResultType::RequestCommandOutput(
                RequestCommandOutputResult::TerminalBusy {
                    command: "ls".to_owned(),
                    block_id: running.clone(),
                }
            )
        );
        let sent = SentResult::try_from(RequestCommandOutputResult::TerminalBusy {
            command: "ls".to_owned(),
            block_id: running.clone(),
        });
        assert!(
            matches!(
                &sent,
                Ok(SentResult::RunShellCommand(api::RunShellCommandResult {
                    command,
                    result: Some(api::run_shell_command_result::Result::TerminalBusy(busy)),
                    ..
                })) if command == "ls" && busy.running_command_id == running.to_string()
            ),
            "{sent:?}"
        );
    });
}

/// A denylisted command only comes back as a result where no one is asked; the result says why.
#[test]
fn a_denylisted_result_reaches_the_harness_as_permission_denied() {
    let sent = SentResult::try_from(RequestCommandOutputResult::Denylisted {
        command: "curl example.com".to_owned(),
    });

    assert!(
        matches!(
            &sent,
            Ok(SentResult::RunShellCommand(api::RunShellCommandResult {
                command,
                result: Some(api::run_shell_command_result::Result::PermissionDenied(
                    api::PermissionDenied {
                        reason: Some(api::permission_denied::Reason::DenylistedCommand(())),
                    }
                )),
                ..
            })) if command == "curl example.com"
        ),
        "{sent:?}"
    );
}

/// The test pane has no shell, so the command's block is simulated in the terminal model and tied
/// to the call, as the terminal ties an agent's command to its block; the snapshot and the final
/// result are the executor's own.
#[test]
fn the_harness_waits_on_a_long_command_with_a_read_the_controller_runs() {
    App::test((), |mut app| async move {
        // The controller sends the follow-ups with the results from a background thread.
        let _offline = override_offline_on_all_threads(true);
        let arguments = serde_json::json!({ "command": "npm run dev" }).to_string();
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
                    1 => chat_call(
                        "Let me start it.",
                        "call_run",
                        "run_shell_command",
                        &arguments,
                    ),
                    _ => chat_answer(&["It stopped."]),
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
        register_recording_controller(&mut app);
        let (_recorder, executed) = record_executed_commands(&mut app, &harness);

        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("start the server")],
        )
        .await;
        settle(&mut app, |app| {
            matches!(
                conversation_status(app, conversation_id),
                Some(ConversationStatus::Blocked { .. })
            )
        })
        .await;
        let run = with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            output
                .actions()
                .next()
                .expect("the call is an action")
                .id
                .clone()
        });
        approve(&mut app, &harness, conversation_id, &run);
        settle(&mut app, |_| !executed.lock().unwrap().is_empty()).await;
        let terminal_model = harness.terminal.read(&app, |view, _| view.model.clone());
        let block_id = {
            let mut model = terminal_model.lock();
            model.simulate_long_running_block("npm run dev", "listening on 3000");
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
        let (_statuses_recorder, statuses) = record_statuses(&mut app, conversation_id);

        let read = |app: &App| {
            with_conversation(app, conversation_id, |conversation| {
                let exchange = conversation.root_task_exchanges().nth(1)?;
                let output = exchange.output_status.output()?;
                let action = output.get().actions().next()?.clone();
                Some(action)
            })
        };
        settle_slowly(&mut app, |app| {
            read(app).is_some_and(|read| {
                matches!(
                    action_status(app, &harness, &read.id),
                    Some(AIActionStatus::RunningAsync)
                )
            })
        })
        .await;

        let read = read(&app).expect("the harness answered with a read");
        assert!(
            matches!(
                &read.action,
                AIAgentActionType::ReadShellCommandOutput {
                    block_id: reads,
                    delay: Some(ShellCommandDelay::OnCompletion),
                } if *reads == block_id
            ),
            "{:?}",
            read.action
        );
        assert_eq!(read.task_id, optimistic_root_id(&app, conversation_id));
        assert_eq!(bodies.lock().unwrap().len(), 1, "the wait calls no model");
        with_conversation(&app, conversation_id, |conversation| {
            let sent = conversation
                .root_task_exchanges()
                .nth(1)
                .expect("the follow-up's exchange")
                .input[0]
                .action_result()
                .expect("the follow-up carries the command's result");
            assert_eq!(sent.id, run);
            assert!(
                matches!(
                    &sent.result,
                    AIAgentActionResultType::RequestCommandOutput(
                        RequestCommandOutputResult::LongRunningCommandSnapshot { block_id: ran, .. }
                    ) if *ran == block_id
                ),
                "{:?}",
                sent.result
            );
        });
        let status_while_waiting = conversation_status(&app, conversation_id);

        terminal_model.lock().finish_block();
        report_precmd(&mut app, &harness);
        settle_slowly(&mut app, |app| {
            exchange_count(app, conversation_id) == 3
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        assert_eq!(
            status_while_waiting,
            Some(ConversationStatus::InProgress),
            "statuses: {:?}",
            statuses.lock().unwrap()
        );
        let root = optimistic_root_id(&app, conversation_id).to_string();
        let (run, read) = (run.to_string(), read.id.to_string());
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, &root)),
            [
                "user_query:start the server".to_owned(),
                "output:Let me start it.".to_owned(),
                format!("tool_call:{run}"),
                format!("tool_result:{run}"),
                format!("tool_call:{read}"),
                format!("tool_result:{read}"),
                "output:It stopped.".to_owned(),
            ]
        );
        {
            let bodies = bodies.lock().unwrap();
            let [first, second] = bodies.as_slice() else {
                panic!("expected two model calls, got {}", bodies.len());
            };
            let first = first["messages"].as_array().unwrap();
            let second = second["messages"].as_array().unwrap();
            assert!(second.starts_with(first), "{second:#?}");
            let added = &second[first.len()..];
            assert_eq!(added.len(), 2, "one call and one result: {added:#?}");
            assert_eq!(added[0]["tool_calls"][0]["id"], "call_run");
            assert_eq!(
                added[0]["tool_calls"].as_array().map(Vec::len),
                Some(1),
                "{added:#?}"
            );
            assert_eq!(added[1]["tool_call_id"], "call_run");
            let result = added[1]["content"].as_str().unwrap();
            assert!(
                result.starts_with("Exit code: 0\nOutput:\n")
                    && result.contains("listening on 3000"),
                "{result}"
            );
        }

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id),
            "the restored conversation sends the same history"
        );
        let exchanges = restored.root_task_exchanges().collect::<Vec<_>>();
        assert_eq!(exchanges.len(), 3);
        assert!(
            exchanges[1]
                .output_status
                .output()
                .expect("output")
                .get()
                .actions()
                .any(|action| matches!(
                    action.action,
                    AIAgentActionType::ReadShellCommandOutput { .. }
                )),
            "the restored wait still holds its read"
        );
    });
}

/// Points the pane's agent at a keyless Chat Completions endpoint on loopback at `url`.
fn use_local_endpoint(app: &mut App, harness: &ControllerHarness, url: &str) {
    app.update(|ctx| {
        custom_endpoints::add(
            CustomEndpointParams {
                name: "Local endpoint".to_owned(),
                url: format!("{url}/v1"),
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
    select_model(app, harness, LOCAL_MODEL_ID);
}

/// Registers what the diff review needs to save, as the app does at startup; the test pane leaves
/// them out.
fn register_file_saving(app: &mut App) {
    app.add_singleton_model(FileModel::new);
    app.add_singleton_model(|_| VimRegisters::new());
    app.add_singleton_model(|_| ToastStack);
}

/// The one `ApplyFileDiffs` call that `events` add.
fn file_diffs_call(events: &[ResponseEvent]) -> api::message::tool_call::ApplyFileDiffs {
    let calls: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.r#type {
            Some(response_event::Type::ClientActions(actions)) => Some(&actions.actions),
            _ => None,
        })
        .flatten()
        .filter_map(|action| match &action.action {
            Some(Action::AddMessagesToTask(add)) => Some(&add.messages),
            _ => None,
        })
        .flatten()
        .filter_map(|message| match &message.message {
            Some(Kind::ToolCall(api::message::ToolCall {
                tool: Some(Tool::ApplyFileDiffs(apply)),
                ..
            })) => Some(apply.clone()),
            _ => None,
        })
        .collect();
    let [call] = calls.as_slice() else {
        panic!("expected one ApplyFileDiffs call, got {calls:?}");
    };
    call.clone()
}

const SIX_LINES: &str =
    "fn main() {\n    let a = 1;\n    let b = 2;\n    let a = 1;\n    let b = 2;\n}\n";

/// What the client's diff application, the step before the user's review, makes of `edits` when
/// every file holds `content`, except those under `/missing/`, which do not exist.
async fn client_applies(
    app: &App,
    content: &str,
    edits: Vec<FileEdit>,
) -> Result<Vec<AIRequestedCodeDiff>, String> {
    let content = content.to_owned();
    apply_edits(
        edits,
        &SessionContext::new_for_test(),
        &AIIdentifiers::default(),
        app.background_executor(),
        Arc::new(AuthState::new_for_test()),
        false,
        move |path| {
            let content = content.clone();
            async move {
                if path.starts_with("/missing/") {
                    FileReadResult::NotFound
                } else {
                    FileReadResult::Found(content)
                }
            }
        },
    )
    .await
    .map_err(|errors| format!("{errors:?}"))
}

fn file_edits(apply: api::message::tool_call::ApplyFileDiffs) -> Vec<FileEdit> {
    let AIAgentActionType::RequestFileEdits { file_edits, .. } = AIAgentActionType::from(apply)
    else {
        unreachable!("an ApplyFileDiffs call is a file edit");
    };
    file_edits
}

/// The lines each of `diffs` replaces and what it puts in their place.
fn replacements(diffs: &[AIRequestedCodeDiff]) -> Vec<(Range<usize>, String)> {
    diffs
        .iter()
        .flat_map(|diff| match &diff.diff_type {
            DiffType::Update { deltas, .. } => deltas.iter().map(|delta| {
                (
                    delta.replacement_line_range.clone(),
                    delta.insertion.clone(),
                )
            }),
            other => panic!("expected an update, got {other:?}"),
        })
        .collect()
}

/// The rules of design section 5.10 on the line numbers of `edit_files`, pinned against the
/// client's own parsing: the harness's real search texts go through the client's conversion and
/// the diff application that runs before the review, against files that hold the same block of two
/// lines twice.
#[test]
fn the_client_reads_the_harness_edits_by_the_line_number_rules() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let twice = "    let a = 1;\n    let b = 2;\n";
        let arguments = serde_json::json!({
            "title": "Rules",
            "diffs": [
                { "file_path": "/v/start.rs", "search": twice, "replace": "    let c = 3;\n",
                  "search_start_line_number": 4 },
                { "file_path": "/v/no-start.rs", "search": twice, "replace": "    let c = 3;\n" },
                { "file_path": "/v/copied.rs", "search": "4|    let a = 1;\n9|    let b = 2;",
                  "replace": "    let c = 3;" },
                { "file_path": "/v/wrong-start.rs", "search": "fn main() {",
                  "replace": "fn start() {", "search_start_line_number": 5 },
                { "file_path": "/v/insert.rs", "search": "", "replace": "// head\n",
                  "search_start_line_number": 3 },
                { "file_path": "/v/partly.rs", "search": "    let a = 1;\n3|    let b = 2;",
                  "replace": "x" },
            ]
        })
        .to_string();
        let mut endpoint = mockito::Server::new();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |_| {
                chat_call("Editing.", "call_edit", "edit_files", &arguments)
            })
            .create();
        let harness = logged_out_pane(&mut app);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let conversation_id = new_conversation(&mut app, &harness);

        let apply = file_diffs_call(
            &harness_events(
                &mut app,
                &harness,
                conversation_id,
                vec![user_query_input("edit")],
            )
            .await,
        );

        let sent: Vec<&str> = apply
            .diffs
            .iter()
            .map(|diff| diff.search.as_str())
            .collect();
        assert_eq!(
            sent,
            [
                "4|    let a = 1;\n5|    let b = 2;",
                twice,
                "4|    let a = 1;\n5|    let b = 2;",
                "5|fn main() {",
                "",
                "    let a = 1;\n3|    let b = 2;",
            ]
        );
        assert_eq!(
            parse_line_numbers(sent[0]),
            (Some(4..6), "    let a = 1;\n    let b = 2;".to_owned()),
            "the client takes the range from the first and the last line and strips every number"
        );
        assert_eq!(
            parse_line_numbers("4|a\nb\n6|c"),
            (Some(4..7), "a\nb\nc".to_owned()),
            "lines in between need no number"
        );
        assert_eq!(
            parse_line_numbers(sent[5]),
            (None, sent[5].to_owned()),
            "without a number on the first line the range is void and the numbers stay in the text"
        );
        assert_eq!(parse_line_numbers(""), (Some(0..0), String::new()));
        assert_eq!(
            parse_line_numbers("3|"),
            (Some(3..4), String::new()),
            "a numbered empty search would no longer insert at the start"
        );

        let mut applied = Vec::new();
        for edit in file_edits(apply).into_iter().take(5) {
            let diffs = client_applies(&app, SIX_LINES, vec![edit])
                .await
                .expect("the edit applies");
            applied.push(replacements(&diffs));
        }
        let c = "    let c = 3;".to_owned();
        assert_eq!(
            applied,
            [
                vec![(4..6, c.clone())],
                vec![(2..4, c.clone())],
                vec![(4..6, c)],
                vec![(1..2, "fn start() {".to_owned())],
                vec![(0..0, "// head".to_owned())],
            ],
            "the start line picks the second block and copied numbers are counted again; a wrong \
             start line is only a hint; an empty search inserts at the start; a replace text loses \
             its last newline"
        );

        let copied_as_is = ParsedDiff::StrReplaceEdit {
            file: Some("/v/as-is.rs".to_owned()),
            search: Some("4|    let a = 1;\n9|    let b = 2;".to_owned()),
            replace: Some("    let c = 3;".to_owned()),
        };
        assert_eq!(
            replacements(
                &client_applies(&app, SIX_LINES, vec![FileEdit::Edit(copied_as_is)])
                    .await
                    .unwrap()
            ),
            [(2..4, "    let c = 3;".to_owned())],
            "copied numbers that skip, sent as they are, name a range past the end of the file, \
             which the client drops before matching the first block"
        );

        let replace = SearchAndReplace::try_from(ParsedDiff::StrReplaceEdit {
            file: Some("/v/a.rs".to_owned()),
            search: Some("fn main() {".to_owned()),
            replace: Some("12|fn start() {\n13|}\n".to_owned()),
        })
        .expect("a search and a replace");
        assert_eq!(
            replace.replace, "fn start() {\n}",
            "the client strips numbers from every line of a replace text"
        );
        let nothing = file_edits(api::message::tool_call::ApplyFileDiffs {
            diffs: vec![api::message::tool_call::apply_file_diffs::FileDiff {
                file_path: "/v/nothing.rs".to_owned(),
                search: String::new(),
                replace: String::new(),
            }],
            ..Default::default()
        });
        assert!(
            replacements(&client_applies(&app, SIX_LINES, nothing).await.unwrap()).is_empty(),
            "a block with an empty search and an empty replace is dropped without an error"
        );
        let empty_file = file_edits(api::message::tool_call::ApplyFileDiffs {
            new_files: vec![api::message::tool_call::apply_file_diffs::NewFile {
                file_path: "/missing/empty.txt".to_owned(),
                content: String::new(),
                allow_overwrite: false,
            }],
            ..Default::default()
        });
        assert!(
            client_applies(&app, SIX_LINES, empty_file)
                .await
                .unwrap()
                .is_empty(),
            "a new file without contents is skipped"
        );
        let one_bad_block = file_edits(api::message::tool_call::ApplyFileDiffs {
            diffs: vec![
                api::message::tool_call::apply_file_diffs::FileDiff {
                    file_path: "/v/good.rs".to_owned(),
                    search: "fn main() {".to_owned(),
                    replace: "fn start() {".to_owned(),
                },
                api::message::tool_call::apply_file_diffs::FileDiff {
                    file_path: "/v/bad.rs".to_owned(),
                    search: "zzzz qqqq xxxx wwww".to_owned(),
                    replace: "y".to_owned(),
                },
            ],
            ..Default::default()
        });
        let error = client_applies(&app, SIX_LINES, one_bad_block)
            .await
            .expect_err("one block that does not match fails the whole call");
        assert!(error.contains("/v/bad.rs"), "{error}");
    });
}

/// The rows of design section 5.10 where the client, given the model's text as it is, would strip
/// text of the file, lose a blank last line, or overflow. Each diff goes through the harness, then
/// through the client against a file that holds the lines the model meant. The review keeps an
/// insertion that ends with a newline as it is.
#[test]
fn the_client_matches_exactly_the_lines_of_the_harness_searches() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let blocks = "fn a() {\n}\n\nfn b() {\n}\n\nfn c() {}\n";
        let rows = [
            ("}\n\n", Some(5), "}\n", blocks, 5..7, "}"),
            ("5|}\n6|", None, "}", blocks, 5..7, "}"),
            ("\n", Some(6), "", blocks, 6..7, ""),
            ("b", Some(2), "\n", "a\nb\nc\n", 2..3, "\n"),
            (
                "1|first\nsecond\n3|third",
                None,
                "x",
                "first\nsecond\nthird\n1|first\nsecond\n3|third\n",
                4..7,
                "x",
            ),
            (
                "0|alpha\n1|beta",
                Some(1),
                "x",
                "0|alpha\n1|beta\nalpha\nbeta\n",
                1..3,
                "x",
            ),
            (
                "4294967296|a\n4294967297|b",
                None,
                "x",
                "4294967296|a\n4294967297|b\n",
                1..3,
                "x",
            ),
            (
                "18446744073709551615|a",
                None,
                "x",
                "18446744073709551615|a\n",
                1..2,
                "x",
            ),
        ];
        let diffs: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(index, (search, start, replace, ..))| {
                serde_json::json!({
                    "file_path": format!("/v/{index}.rs"),
                    "search": search,
                    "replace": replace,
                    "search_start_line_number": start,
                })
            })
            .collect();
        let arguments = serde_json::json!({ "diffs": diffs }).to_string();
        let mut endpoint = mockito::Server::new();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |_| {
                chat_call("Editing.", "call_edit", "edit_files", &arguments)
            })
            .create();
        let harness = logged_out_pane(&mut app);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let conversation_id = new_conversation(&mut app, &harness);

        let apply = file_diffs_call(
            &harness_events(
                &mut app,
                &harness,
                conversation_id,
                vec![user_query_input("edit")],
            )
            .await,
        );

        assert!(
            catch_unwind(|| parse_line_numbers("18446744073709551615|a")).is_err(),
            "sent as it is, the last row's number overflows the client's range"
        );
        for ((search, start, _, file, range, insertion), edit) in
            rows.into_iter().zip(file_edits(apply))
        {
            let applied = client_applies(&app, file, vec![edit])
                .await
                .unwrap_or_else(|error| panic!("{search:?} at {start:?}: {error}"));
            assert_eq!(
                replacements(&applied),
                [(range, insertion.to_owned())],
                "{search:?} at {start:?}"
            );
        }
    });
}

fn new_file_over_six_lines(allow_overwrite: bool) -> Vec<FileEdit> {
    file_edits(api::message::tool_call::ApplyFileDiffs {
        new_files: vec![api::message::tool_call::apply_file_diffs::NewFile {
            file_path: "/v/notes.md".to_owned(),
            content: "# Notes\n".to_owned(),
            allow_overwrite,
        }],
        ..Default::default()
    })
}

#[test]
fn the_client_refuses_a_new_file_that_exists_unless_it_may_overwrite() {
    App::test((), |app| async move {
        let error = client_applies(&app, SIX_LINES, new_file_over_six_lines(false))
            .await
            .expect_err("the file exists");

        assert!(error.contains("AlreadyExists"), "{error}");
        assert!(error.contains("/v/notes.md"), "{error}");
    });
}

#[test]
fn the_client_replaces_the_whole_file_when_a_new_file_may_overwrite() {
    App::test((), |app| async move {
        let applied = client_applies(&app, SIX_LINES, new_file_over_six_lines(true))
            .await
            .expect("the file is replaced");

        assert_eq!(replacements(&applied), [(1..7, "# Notes\n".to_owned())]);
    });
}

/// The bodies an endpoint on loopback received.
type Bodies = Arc<Mutex<Vec<serde_json::Value>>>;

/// The text of the last `tool` message in `body`.
fn last_tool_text(body: &serde_json::Value) -> Option<String> {
    body["messages"]
        .as_array()?
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .and_then(|message| message["content"].as_str())
        .map(str::to_owned)
}

/// The changes run through the real controller on files in a temporary directory, under the
/// default profile of a logged-out pane. `approve` runs what the review's Accept button runs.
#[test]
fn harness_file_changes_wait_for_review_and_once_accepted_reach_disk_and_the_model() {
    App::test((), |mut app| async move {
        // The controller sends the follow-ups with the results from a background thread.
        let _offline = override_offline_on_all_threads(true);
        let (_dir, root) = real_temp_dir();
        let edited = format!("{root}/greet.rs");
        std::fs::write(&edited, "fn main() {\n    hi();\n}\n").expect("the file is written");
        let created = format!("{root}/notes/new.md");
        let edit_arguments = serde_json::json!({
            "title": "Greet",
            "diffs": [{ "file_path": edited, "search": "    hi();", "replace": "    hello();",
                        "search_start_line_number": 2 }]
        })
        .to_string();
        let create_arguments =
            serde_json::json!({ "file_path": created, "contents": "# Notes\n" }).to_string();
        let mut endpoint = mockito::Server::new();
        let bodies = Bodies::default();
        let recorded = bodies.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let mut bodies = recorded.lock().unwrap();
                bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                match bodies.len() {
                    1 => chat_call("Let me greet.", "call_edit", "edit_files", &edit_arguments),
                    2 => chat_call("Now notes.", "call_new", "create_file", &create_arguments),
                    _ => chat_answer(&["Both done."]),
                }
            })
            .create();
        let harness = logged_out_pane(&mut app);
        register_file_saving(&mut app);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let conversation_id = new_conversation(&mut app, &harness);
        let pending_change = |app: &App, index: usize| {
            with_conversation(app, conversation_id, |conversation| {
                let exchange = conversation.root_task_exchanges().nth(index)?;
                let output = exchange.output_status.output()?.get();
                let action = output.actions().next()?;
                assert!(
                    matches!(&action.action, AIAgentActionType::RequestFileEdits { .. }),
                    "{:?}",
                    action.action
                );
                Some(action.id.clone())
            })
        };

        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("greet, then take notes")],
        )
        .await;
        settle(&mut app, |app| {
            pending_change(app, 0).is_some_and(|id| {
                matches!(
                    action_status(app, &harness, &id),
                    Some(AIActionStatus::Blocked)
                )
            })
        })
        .await;
        let edit_id = pending_change(&app, 0).unwrap();
        let_background_work_settle(&mut app).await;
        assert!(
            matches!(
                action_status(&app, &harness, &edit_id),
                Some(AIActionStatus::Blocked)
            ),
            "the edit waits for the review"
        );
        assert_eq!(
            std::fs::read_to_string(&edited).unwrap(),
            "fn main() {\n    hi();\n}\n"
        );

        approve(&mut app, &harness, conversation_id, &edit_id);
        settle_slowly(&mut app, |app| {
            pending_change(app, 1).is_some_and(|id| {
                matches!(
                    action_status(app, &harness, &id),
                    Some(AIActionStatus::Blocked)
                )
            })
        })
        .await;
        assert_eq!(
            std::fs::read_to_string(&edited).unwrap(),
            "fn main() {\n    hello();\n}\n"
        );
        assert!(
            !std::path::Path::new(&created).exists(),
            "the new file waits for the review"
        );
        let create_id = pending_change(&app, 1).unwrap();

        approve(&mut app, &harness, conversation_id, &create_id);
        settle_slowly(&mut app, |app| {
            bodies.lock().unwrap().len() == 3
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        assert_eq!(std::fs::read_to_string(&created).unwrap(), "# Notes\n");
        let bodies = bodies.lock().unwrap();
        assert_eq!(
            last_tool_text(&bodies[1]).as_deref(),
            Some(
                format!(
                    "The edit was applied.\n\nFile: {edited}\n1|fn main() {{\n2|    hello();\n3|}}"
                )
                .as_str()
            )
        );
        assert_eq!(
            last_tool_text(&bodies[2]).as_deref(),
            Some(format!("The file was written.\n\nFile: {created}\n1|# Notes").as_str())
        );
    });
}

/// `cancel_action_with_id` is what the review's Reject button runs.
#[test]
fn a_rejected_change_sends_nothing_and_reaches_the_model_without_a_result() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let (_dir, root) = real_temp_dir();
        let edited = format!("{root}/greet.rs");
        std::fs::write(&edited, "hi\n").expect("the file is written");
        let arguments = serde_json::json!({
            "diffs": [{ "file_path": edited, "search": "hi", "replace": "hello" }]
        })
        .to_string();
        let mut endpoint = mockito::Server::new();
        let bodies = Bodies::default();
        let recorded = bodies.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let mut bodies = recorded.lock().unwrap();
                bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                match bodies.len() {
                    1 => chat_call("Let me greet.", "call_edit", "edit_files", &arguments),
                    _ => chat_answer(&["Understood."]),
                }
            })
            .create();
        let harness = logged_out_pane(&mut app);
        register_file_saving(&mut app);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let conversation_id = new_conversation(&mut app, &harness);

        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("greet")],
        )
        .await;
        settle(&mut app, |app| {
            matches!(
                conversation_status(app, conversation_id),
                Some(ConversationStatus::Blocked { .. })
            )
        })
        .await;
        let edit_id = with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            output
                .actions()
                .next()
                .expect("the call is an action")
                .id
                .clone()
        });
        harness.terminal.update(&mut app, |view, ctx| {
            view.ai_action_model().update(ctx, |actions, ctx| {
                actions.cancel_action_with_id(
                    conversation_id,
                    &edit_id,
                    CancellationReason::ManuallyCancelled,
                    ctx,
                )
            });
        });
        let_background_work_settle(&mut app).await;

        assert!(
            matches!(
                action_result(&app, &harness, &edit_id).map(|result| result.result.clone()),
                Some(AIAgentActionResultType::RequestFileEdits(
                    RequestFileEditsResult::Cancelled
                ))
            ),
            "{:?}",
            action_result(&app, &harness, &edit_id)
        );
        assert_eq!(bodies.lock().unwrap().len(), 1, "no request goes out");
        assert_eq!(std::fs::read_to_string(&edited).unwrap(), "hi\n");

        harness_turn(&mut app, &harness, conversation_id, "why not?").await;
        let bodies = bodies.lock().unwrap();
        let text = last_tool_text(&bodies[1]).expect("the call has a tool message");
        assert!(
            text.starts_with("The call has no result. Most likely the user rejected"),
            "{text}"
        );
    });
}

fn two_questions_arguments() -> String {
    serde_json::json!({ "questions": [
        { "question": "Which database?", "options": ["PostgreSQL", "SQLite"],
          "recommended_option_index": 1 },
        { "question": "Which features?", "options": ["Search", "Export", "Audit log"],
          "multi_select": true }
    ] })
    .to_string()
}

/// The `AskUserQuestion` action of the first exchange of the conversation, once it has one.
fn pending_question(
    app: &App,
    conversation_id: AIConversationId,
) -> Option<(AIAgentActionId, Vec<AskUserQuestionItem>)> {
    with_conversation(app, conversation_id, |conversation| {
        let exchange = conversation.root_task_exchanges().next()?;
        let output = exchange.output_status.output()?.get();
        output.actions().find_map(|action| {
            let AIAgentActionType::AskUserQuestion { questions } = &action.action else {
                return None;
            };
            Some((action.id.clone(), questions.clone()))
        })
    })
}

/// Sends the harness's real `ask_user_question` round through the controller and waits until the
/// question is blocked on the user. Returns the endpoint's request bodies, the conversation, the
/// action and its questions as the client converted them.
async fn ask_through_the_controller(
    app: &mut App,
    harness: &ControllerHarness,
    endpoint: &mut mockito::Server,
    answer: &'static [&'static str],
) -> (
    Bodies,
    mockito::Mock,
    AIConversationId,
    AIAgentActionId,
    Vec<AskUserQuestionItem>,
) {
    let arguments = two_questions_arguments();
    let bodies = Bodies::default();
    let recorded = bodies.clone();
    let chat = endpoint
        .mock("POST", "/v1/chat/completions")
        .with_header("content-type", "text/event-stream")
        .with_body_from_request(move |request| {
            let mut bodies = recorded.lock().unwrap();
            bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
            match bodies.len() {
                1 => chat_call(
                    "Two questions first.",
                    "call_ask",
                    "ask_user_question",
                    &arguments,
                ),
                _ => chat_answer(answer),
            }
        })
        .create();
    use_local_endpoint(app, harness, &endpoint.url());
    let conversation_id = new_conversation(app, harness);

    harness_request(
        app,
        harness,
        conversation_id,
        vec![user_query_input("set up the service")],
    )
    .await;
    settle(app, |app| {
        pending_question(app, conversation_id).is_some_and(|(id, _)| {
            matches!(
                action_status(app, harness, &id),
                Some(AIActionStatus::Blocked)
            )
        })
    })
    .await;
    let (ask_id, questions) = pending_question(app, conversation_id).unwrap();
    (bodies, chat, conversation_id, ask_id, questions)
}

/// The harness's real `ask_user_question` round goes through the real controller. In the default
/// profile of a logged-out pane, with the feature flag on, the request declares the tool and the
/// question waits for the user without sending anything. The client's own questionnaire state,
/// which shows multi-select questions first, answers it, and the answers go to the executor and
/// the action model the way the question view submits them. The result goes back to the harness as
/// the next request and reaches the model in the order the model asked.
#[test]
fn a_harness_question_waits_for_the_user_and_the_answers_reach_the_model_in_the_order_asked() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _asking = FeatureFlag::AskUserQuestion.override_enabled(true);
        let mut endpoint = mockito::Server::new();
        let harness = logged_out_pane(&mut app);
        let (bodies, _chat, conversation_id, ask_id, questions) =
            ask_through_the_controller(&mut app, &harness, &mut endpoint, &["SQLite with search."])
                .await;

        let offered: Vec<_> = bodies.lock().unwrap()[0]["tools"]
            .as_array()
            .expect("the request offers tools")
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
            .collect();
        assert!(
            offered.contains(&"ask_user_question".to_owned()),
            "{offered:?}"
        );
        let shown: Vec<_> = questions
            .iter()
            .map(|question| {
                let recommended: Vec<_> = question
                    .multiple_choice_options()
                    .unwrap()
                    .iter()
                    .map(|option| option.recommended)
                    .collect();
                (
                    question.question_id.as_str(),
                    question.is_multiselect(),
                    question.supports_other(),
                    recommended,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("q1", false, true, vec![false, true]),
                ("q2", true, true, vec![false, false, false]),
            ],
            "the client reads -1 as no recommendation"
        );
        let_background_work_settle(&mut app).await;
        assert!(
            matches!(
                action_status(&app, &harness, &ask_id),
                Some(AIActionStatus::Blocked)
            ),
            "the question waits for the user"
        );
        assert!(matches!(
            conversation_status(&app, conversation_id),
            Some(ConversationStatus::Blocked { .. })
        ));
        assert_eq!(
            bodies.lock().unwrap().len(),
            1,
            "nothing goes out meanwhile"
        );

        let mut session = AskUserQuestionSession::new(questions);
        assert_eq!(
            session.current().unwrap().question.question_id,
            "q2",
            "the client shows the multi-select question first"
        );
        session.apply(AskUserQuestionAction::ToggleOption { option_index: 0 });
        session.apply(AskUserQuestionAction::ToggleOption { option_index: 2 });
        session.apply(AskUserQuestionAction::Confirm);
        session.apply(AskUserQuestionAction::ToggleOption { option_index: 1 });
        let AskUserQuestionEffect::Submit(answers) = session.apply(AskUserQuestionAction::Confirm)
        else {
            panic!("the last question submits the answers");
        };
        let answered: Vec<_> = answers
            .iter()
            .map(|answer| match answer {
                AskUserQuestionAnswerItem::Answered { question_id, .. }
                | AskUserQuestionAnswerItem::Skipped { question_id } => question_id.as_str(),
            })
            .collect();
        assert_eq!(answered, ["q2", "q1"]);
        harness.terminal.update(&mut app, |view, ctx| {
            view.ai_action_model().update(ctx, |actions, ctx| {
                actions
                    .ask_user_question_executor(ctx)
                    .update(ctx, |executor, _| executor.complete(answers));
                actions.execute_action(&ask_id, conversation_id, ctx);
            });
        });
        settle_slowly(&mut app, |app| {
            bodies.lock().unwrap().len() == 2
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        assert_eq!(
            last_tool_text(&bodies.lock().unwrap()[1]).as_deref(),
            Some(
                "The user's answers:\n\n1. Which database?\nChose: \"SQLite\"\n\n2. Which \
                 features?\nChose: \"Search\", \"Audit log\""
            )
        );
    });
}

/// A follow-up the user sends instead of answering goes through the controller's real query path:
/// it cancels the waiting question, whose result goes out ahead of the follow-up in the same
/// request, and the model reads that the questions were cancelled before the user answered.
#[test]
fn a_follow_up_instead_of_an_answer_cancels_the_question_and_reaches_the_model_with_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _asking = FeatureFlag::AskUserQuestion.override_enabled(true);
        let mut endpoint = mockito::Server::new();
        let harness = logged_out_pane(&mut app);
        let (bodies, _chat, conversation_id, ask_id, _) =
            ask_through_the_controller(&mut app, &harness, &mut endpoint, &["SQLite it is."]).await;

        harness.update_controller(&mut app, |controller, ctx| {
            controller.send_user_query_in_conversation(
                "never mind, use SQLite".to_owned(),
                conversation_id,
                None,
                ctx,
            );
        });
        settle_slowly(&mut app, |app| {
            bodies.lock().unwrap().len() == 2
                && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        assert!(
            matches!(
                action_result(&app, &harness, &ask_id).map(|result| result.result.clone()),
                Some(AIAgentActionResultType::AskUserQuestion(
                    AskUserQuestionResult::Cancelled
                ))
            ),
            "{:?}",
            action_result(&app, &harness, &ask_id)
        );
        let bodies = bodies.lock().unwrap();
        let text = last_tool_text(&bodies[1]).expect("the call has a tool message");
        assert!(
            text.starts_with("The questions were cancelled before the user answered"),
            "{text}"
        );
        let last = bodies[1]["messages"]
            .as_array()
            .and_then(|messages| messages.last())
            .expect("the request has messages");
        assert_eq!(last["role"], "user");
        assert!(
            last["content"]
                .as_str()
                .is_some_and(|content| content.contains("never mind, use SQLite")),
            "{last}"
        );
    });
}

/// The protocol result cannot tell a user who skipped every question from a profile that skips
/// them while the conversation approves actions on its own, and a cancelled question goes out as
/// an error with a fixed message: both pinned against the client's own conversion.
#[test]
fn skipping_all_reads_like_the_auto_approve_skip_and_a_cancel_is_a_fixed_error() {
    let questions = vec![
        AskUserQuestionItem {
            question_id: "q1".to_owned(),
            question: "Which?".to_owned(),
            question_type: AskUserQuestionType::MultipleChoice {
                is_multiselect: false,
                options: Vec::new(),
                supports_other: true,
            },
        },
        AskUserQuestionItem {
            question_id: "q2".to_owned(),
            question: "And?".to_owned(),
            question_type: AskUserQuestionType::MultipleChoice {
                is_multiselect: true,
                options: Vec::new(),
                supports_other: true,
            },
        },
    ];
    let AskUserQuestionEffect::Submit(answers) =
        AskUserQuestionSession::new(questions).apply(AskUserQuestionAction::SkipAll)
    else {
        panic!("skip all submits");
    };

    let skipped_by_the_user = SentResult::from(AskUserQuestionResult::Success { answers });
    let skipped_by_auto_approve = SentResult::from(AskUserQuestionResult::SkippedByAutoApprove {
        question_ids: vec!["q1".to_owned(), "q2".to_owned()],
    });
    let SentResult::AskUserQuestion(skipped) = &skipped_by_auto_approve else {
        panic!("an AskUserQuestion result");
    };
    assert!(matches!(
        skipped.result,
        Some(api::ask_user_question_result::Result::Success(_))
    ));
    let order_free = |result: SentResult| match result {
        SentResult::AskUserQuestion(api::AskUserQuestionResult {
            result: Some(api::ask_user_question_result::Result::Success(success)),
        }) => {
            let mut answers = success.answers;
            answers.sort_by(|a, b| a.question_id.cmp(&b.question_id));
            answers
        }
        other => panic!("expected answers, got {other:?}"),
    };
    assert_eq!(
        order_free(skipped_by_the_user),
        order_free(skipped_by_auto_approve)
    );
    assert_eq!(
        SentResult::from(AskUserQuestionResult::Cancelled),
        SentResult::AskUserQuestion(api::AskUserQuestionResult {
            result: Some(api::ask_user_question_result::Result::Error(
                api::ask_user_question_result::Error {
                    message: "Cancelled by user".to_owned(),
                }
            )),
        })
    );
}

/// What the harness sends right after a rollback: an `AddMessagesToTask` that adds nothing. It
/// takes the withdrawn text off the screen at once and leaves nothing in the task, the snapshot or
/// the next request.
#[test]
fn adding_no_messages_after_a_rollback_redraws_the_block_and_leaves_no_trace() {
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
            vec![(optimistic_root, vec![user_query_input("clean up")])],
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
                        vec![message("m-uq-1", ROOT, "req-1", user_query("clean up"))],
                    ),
                ]),
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-1", ROOT, "req-1", output("WITHDRAWN text"))],
                )]),
                actions(vec![append_text(ROOT, "m-out-1", " goes on")]),
                actions(vec![rollback()]),
            ],
        );

        events.lock().unwrap().clear();
        emit(
            &mut app,
            &stream,
            vec![actions(vec![add(ROOT, Vec::new())])],
        );
        let recorded = events.lock().unwrap().clone();
        assert_eq!(recorded, vec!["updated_exchange"], "the block is redrawn");
        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(!rendered.contains("WITHDRAWN"), "{rendered}");
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, ROOT)),
            vec!["user_query:clean up"]
        );

        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![begin()]),
                actions(vec![add(
                    ROOT,
                    vec![message("m-out-2", ROOT, "req-1", output("KEPT text"))],
                )]),
                actions(vec![commit()]),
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
            vec!["user_query:clean up", "output:KEPT text"]
        );
        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(conversation.root_task_exchanges().count(), 1);
        });
        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id)
        );
        let restored_rendered = restored_output(&restored, 0);
        assert!(
            restored_rendered.contains("KEPT text"),
            "{restored_rendered}"
        );
        assert!(
            !restored_rendered.contains("WITHDRAWN"),
            "{restored_rendered}"
        );
    });
}

/// A round whose command would end the user's shell never reaches the client: the harness withdraws
/// it, tells the model why and calls it again, and only the next round's command waits for the
/// user. The request starts on an unpinned conversation and still pins it.
#[test]
fn a_refused_round_is_withdrawn_and_only_the_next_rounds_command_waits_for_approval() {
    const COMMAND: &str = "ls /sublight-no-such-directory";
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let refused = serde_json::json!({ "command": "exit" }).to_string();
        let harmless = serde_json::json!({ "command": COMMAND }).to_string();
        let mut endpoint = mockito::Server::new();
        let bodies = Bodies::default();
        let recorded = bodies.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let mut bodies = recorded.lock().unwrap();
                bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                match bodies.len() {
                    1 => chat_call("WITHDRAWN text", "call_exit", "run_shell_command", &refused),
                    2 => chat_call("Let me look.", "call_ls", "run_shell_command", &harmless),
                    _ => chat_answer(&["Fine."]),
                }
            })
            .create();
        let harness = logged_out_pane(&mut app);
        give_pane_a_local_bash_session(&mut app, &harness);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let (_recorder, executed) = record_executed_commands(&mut app, &harness);

        harness_request(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("look around")],
        )
        .await;
        settle(&mut app, |app| {
            matches!(
                conversation_status(app, conversation_id),
                Some(ConversationStatus::Blocked { .. })
            )
        })
        .await;

        let token = with_conversation(&app, conversation_id, |conversation| {
            conversation.server_conversation_token().cloned()
        })
        .expect("the harness gave the conversation a token");
        assert!(sublight_harness::is_harness_conversation(token.as_str()));
        let pending = pending_action_ids(&app, &harness, conversation_id);
        let [id] = pending.as_slice() else {
            panic!("expected one pending action, got {pending:?}");
        };
        with_conversation(&app, conversation_id, |conversation| {
            let exchange = conversation.root_task_exchanges().next().expect("exchange");
            let output = exchange.output_status.output().expect("output").get();
            let actions: Vec<_> = output.actions().collect();
            let [action] = actions.as_slice() else {
                panic!("expected one action, got {actions:?}");
            };
            assert_eq!(&action.id, id);
            assert!(
                matches!(
                    &action.action,
                    AIAgentActionType::RequestCommandOutput { command, .. } if command == COMMAND
                ),
                "{:?}",
                action.action
            );
        });
        assert!(matches!(
            action_status(&app, &harness, id),
            Some(AIActionStatus::Blocked)
        ));
        let root = optimistic_root_id(&app, conversation_id).to_string();
        let history: Vec<_> = lines(&next_request_task(&app, conversation_id, &root))
            .into_iter()
            .map(|line| line.replace(&id.to_string(), "<call>"))
            .collect();
        assert_eq!(
            history,
            [
                "user_query:look around",
                "output:Let me look.",
                "tool_call:<call>"
            ]
        );
        let rendered = rendered_output(&app, conversation_id, 0);
        assert!(rendered.contains("Let me look."), "{rendered}");
        assert!(!rendered.contains("WITHDRAWN"), "{rendered}");
        Timer::after(ShellCommandExecutor::MAX_WAIT_DURATION).await;
        let_background_work_settle(&mut app).await;
        assert!(executed.lock().unwrap().is_empty());
        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 2);
            let reason = last_tool_text(&bodies[1]).expect("the second call hears why");
            assert!(
                reason.starts_with(
                    "Not run: the command was not sent to the terminal, because `exit` would end \
                     the user's shell session."
                ),
                "{reason}"
            );
        }

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id)
        );
        harness_events(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("go on")],
        )
        .await;
        let terminal_id = harness.terminal_id();
        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.restore_conversations(terminal_id, vec![restored], ctx);
            });
        });
        harness_events(
            &mut app,
            &harness,
            conversation_id,
            vec![user_query_input("go on")],
        )
        .await;
        let bodies = bodies.lock().unwrap();
        let [_, _, live, after_restore] = bodies.as_slice() else {
            panic!("expected four model calls, got {}", bodies.len());
        };
        assert_eq!(live["messages"], after_restore["messages"]);
        assert!(!live.to_string().contains("WITHDRAWN"), "{live:#}");
    });
}

/// The start of a Chat Completions stream that thinks `parts` before what follows it.
fn chat_reasoning(parts: &[&str]) -> Vec<u8> {
    parts
        .iter()
        .map(|part| {
            serde_json::json!({ "choices": [{ "index": 0, "delta": { "reasoning_content": part } }] })
        })
        .map(|payload| format!("data: {payload}\n\n"))
        .collect::<String>()
        .into_bytes()
}

/// The completion hooks get the reasoning and the text the user keeps, whole, and nothing of the
/// round the harness withdrew.
#[test]
fn the_completion_hooks_report_the_kept_round_and_not_the_withdrawn_one() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let refused = serde_json::json!({ "command": "exit" }).to_string();
        let mut endpoint = mockito::Server::new();
        let calls = Arc::new(Mutex::new(0));
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |_| {
                let mut calls = calls.lock().unwrap();
                *calls += 1;
                match *calls {
                    1 => [
                        chat_reasoning(&["WITHDRAWN plan"]),
                        chat_call("WITHDRAWN text", "call_exit", "run_shell_command", &refused),
                    ],
                    _ => [
                        chat_reasoning(&["Say", " so."]),
                        chat_answer(&["All ", "done."]),
                    ],
                }
                .concat()
            })
            .create();
        let harness = logged_out_pane(&mut app);
        give_pane_a_local_bash_session(&mut app, &harness);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let source = test_source_id("hooks");
        app.update(|ctx| {
            harness.hooks.install_bindings(
                [
                    HookBoundary::ReasoningComplete,
                    HookBoundary::ResponseComplete,
                ]
                .into_iter()
                .map(|boundary| test_binding(source.clone(), boundary, 0, None))
                .collect(),
                ctx,
            )
        });
        let conversation_id = new_conversation(&mut app, &harness);

        harness_turn(&mut app, &harness, conversation_id, "are we done?").await;
        settle(&mut app, |_| harness.hooks.adapter.encoded_count() >= 2).await;
        let_background_work_settle(&mut app).await;

        let envelopes = harness.hooks.adapter.encoded_envelopes();
        let mut reported = envelopes
            .iter()
            .map(|envelope| match &envelope.payload {
                HookPayload::ResponseComplete { text, .. } => format!("response:{text}"),
                HookPayload::ReasoningComplete {
                    text,
                    duration: Some(_),
                    ..
                } => format!("reasoning:{text}"),
                other => panic!("unexpected completion {other:?}"),
            })
            .collect::<Vec<_>>();
        reported.sort();
        assert_eq!(reported, ["reasoning:Say so.", "response:All done."]);
    });
}

/// The client runs a command line in which it finds no command without asking, under the default
/// profile too. The harness never sends one.
#[test]
fn a_command_line_with_nothing_to_run_never_reaches_the_terminal() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let arguments = serde_json::json!({ "command": ">{}" }).to_string();
        let mut endpoint = mockito::Server::new();
        let bodies = Bodies::default();
        let recorded = bodies.clone();
        let _chat = endpoint
            .mock("POST", "/v1/chat/completions")
            .with_header("content-type", "text/event-stream")
            .with_body_from_request(move |request| {
                let mut bodies = recorded.lock().unwrap();
                bodies.push(serde_json::from_slice(request.body().unwrap()).unwrap());
                match bodies.len() {
                    1 => chat_call(
                        "Let me clear it.",
                        "call_empty",
                        "run_shell_command",
                        &arguments,
                    ),
                    _ => chat_answer(&["Nothing to run."]),
                }
            })
            .create();
        let harness = logged_out_pane(&mut app);
        give_pane_a_local_bash_session(&mut app, &harness);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let conversation_id = new_conversation(&mut app, &harness);
        let (_recorder, executed) = record_executed_commands(&mut app, &harness);

        harness_turn(&mut app, &harness, conversation_id, "clear the braces file").await;
        Timer::after(ShellCommandExecutor::MAX_WAIT_DURATION).await;
        let_background_work_settle(&mut app).await;

        assert!(executed.lock().unwrap().is_empty());
        assert!(!has_unfinished_actions(&app, &harness, conversation_id));
        let root = optimistic_root_id(&app, conversation_id).to_string();
        assert_eq!(
            lines(&next_request_task(&app, conversation_id, &root)),
            ["user_query:clear the braces file", "output:Nothing to run."]
        );
        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 2);
            assert_eq!(
                last_tool_text(&bodies[1]).as_deref(),
                Some("Not run: this command line holds no command to run.")
            );
        }

        // The same command, sent as a call the way the harness sends calls, goes to the terminal
        // without asking.
        register_recording_controller(&mut app);
        let control = new_conversation(&mut app, &harness);
        let optimistic_root = optimistic_root_id(&app, control);
        let (_, stream) = start_request(
            &mut app,
            &harness,
            control,
            vec![(optimistic_root, vec![user_query_input("clear it")])],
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
                            message("m-uq-1", ROOT, "req-1", user_query("clear it")),
                            message(
                                "m-call-1",
                                ROOT,
                                "req-1",
                                harness_shell_call("call-empty", ">{}"),
                            ),
                        ],
                    ),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |_| !executed.lock().unwrap().is_empty()).await;
        assert_eq!(*executed.lock().unwrap(), [">{}"]);
    });
}

/// A one-pixel PNG in base64, as the client holds an attached image.
const PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// An endpoint on loopback that records every body it receives and answers each with `answer`.
fn recording_endpoint(
    endpoint: &mut mockito::Server,
    answer: &'static [&'static str],
) -> (Bodies, mockito::Mock) {
    let bodies = Bodies::default();
    let recorded = bodies.clone();
    let chat = endpoint
        .mock("POST", "/v1/chat/completions")
        .with_header("content-type", "text/event-stream")
        .with_body_from_request(move |request| {
            recorded
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body().unwrap()).unwrap());
            chat_answer(answer)
        })
        .create();
    (bodies, chat)
}

/// Stages `attachments` in the pane's input, where the attach button, a paste and a drop put them,
/// then sends `query` in a new conversation through the controller's own query path and waits for
/// the harness's answer.
async fn send_with_attachments(
    app: &mut App,
    harness: &ControllerHarness,
    bodies: &Bodies,
    attachments: Vec<PendingAttachment>,
    query: &str,
) -> AIConversationId {
    let context_model = harness
        .terminal
        .read(app, |view, _| view.ai_context_model().clone());
    context_model.update(app, |context_model, ctx| {
        context_model.append_pending_attachments(attachments, ctx);
    });
    let conversation_id = harness.send_prompt(app, query);
    settle_slowly(app, |app| {
        bodies.lock().unwrap().len() == 1
            && conversation_status(app, conversation_id) == Some(ConversationStatus::Success)
    })
    .await;
    conversation_id
}

/// The last message of the one model call `bodies` hold.
fn last_message(bodies: &Bodies) -> serde_json::Value {
    let bodies = bodies.lock().unwrap();
    let [body] = bodies.as_slice() else {
        panic!("expected one model call, got {}", bodies.len());
    };
    body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .cloned()
        .expect("the call has messages")
}

/// An image staged in the input goes out with the query through the controller and the harness,
/// and reaches the endpoint as an image part of the query's user message holding the same image.
/// The conversation is persisted with the image's bytes: restored, its query's image context
/// decodes to the bytes that were attached, and it sends the history the live one sends.
#[test]
fn an_attached_image_reaches_the_model_and_the_restored_query_holds_its_bytes() {
    App::test((), |mut app| async move {
        // The controller sends the request from a background thread.
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (bodies, _chat) = recording_endpoint(&mut endpoint, &["A dot."]);
        let harness = logged_out_pane(&mut app);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let mut persistence = PersistenceLog::install(&mut app);
        let image = ImageContext {
            data: PNG_BASE64.to_owned(),
            mime_type: "image/png".to_owned(),
            file_name: "dot.png".to_owned(),
            is_figma: false,
        };

        let conversation_id = send_with_attachments(
            &mut app,
            &harness,
            &bodies,
            vec![PendingAttachment::Image(image)],
            "what is in this picture?",
        )
        .await;

        let message = last_message(&bodies);
        assert_eq!(message["role"], "user", "{message:#}");
        let parts = message["content"]
            .as_array()
            .unwrap_or_else(|| panic!("the content is a list of parts: {message:#}"));
        let [text, image_part] = parts.as_slice() else {
            panic!("expected the text and the image: {message:#}");
        };
        assert!(
            text["text"]
                .as_str()
                .is_some_and(|text| text.ends_with("what is in this picture?")),
            "{message:#}"
        );
        assert_eq!(
            image_part,
            &serde_json::json!({
                "type": "image_url",
                "image_url": { "url": format!("data:image/png;base64,{PNG_BASE64}") }
            })
        );

        let restored = restore(persistence.latest(&mut app, conversation_id).await);
        let restored_images: Vec<_> = restored
            .get_root_task()
            .expect("the restored conversation has a root task")
            .all_contexts()
            .filter_map(|context| {
                let AIAgentContext::Image(image) = context else {
                    return None;
                };
                Some(
                    STANDARD
                        .decode(&image.data)
                        .expect("a restored image is base64"),
                )
            })
            .collect();
        let attached = STANDARD.decode(PNG_BASE64).expect("the constant is base64");
        assert_eq!(restored_images, [attached]);
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id),
            "the restored conversation sends the same history"
        );
    });
}

#[test]
fn an_attached_file_reaches_the_model_as_its_path_in_the_query_text() {
    App::test((), |mut app| async move {
        // The controller sends the request from a background thread.
        let _offline = override_offline_on_all_threads(true);
        let mut endpoint = mockito::Server::new();
        let (bodies, _chat) = recording_endpoint(&mut endpoint, &["Noted."]);
        let harness = logged_out_pane(&mut app);
        use_local_endpoint(&mut app, &harness, &endpoint.url());
        let path = "/Users/someone/project/notes.txt";
        let file = PendingFile {
            file_name: "notes.txt".to_owned(),
            file_path: path.into(),
            mime_type: "text/plain".to_owned(),
        };

        send_with_attachments(
            &mut app,
            &harness,
            &bodies,
            vec![PendingAttachment::File(file)],
            "summarize the attached notes",
        )
        .await;

        let message = last_message(&bodies);
        assert_eq!(message["role"], "user", "{message:#}");
        let text = message["content"]
            .as_str()
            .unwrap_or_else(|| panic!("without an image the content is text: {message:#}"));
        assert!(text.contains("summarize the attached notes"), "{text}");
        assert!(
            text.lines().any(|line| line == path),
            "the path is a line of the text: {text}"
        );
    });
}
