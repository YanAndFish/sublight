//! What the client does with a conversation summary an in-process harness writes into the root
//! task, and with the context-window usage it reports, pinned by streaming canned events through the
//! controller the way a server response arrives, then reading back what the screen shows, what the
//! next request would carry, what is persisted and what a restore rebuilds.
//!
//! Streams are test doubles. Where a test needs the controller to send a request on its own (a
//! queued prompt, `/compact` typed as a prompt), it goes offline and the harness answers that
//! request from a scripted endpoint on loopback.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ai::agent::action_result::{AIAgentActionResultType, RequestCommandOutputResult};
use ai::api_keys::{CustomEndpointParams, CustomEndpointSchema};
use ai::llm_id::LLMId;
use ai_types::{AIAgentActionId, AIConversationId, TaskId};
use chrono::{Local, Utc};
use instant::Instant;
use persistence::model::{AgentConversation, AgentConversationData, AgentConversationRecord};
use prost::Message as _;
use prost_types::FieldMask;
use warp_core::command::ExitCode;
use warp_core::offline::override_offline_on_all_threads;
use warp_core::ui::Icon;
use warp_features::FeatureFlag;
use warp_multi_agent_api as api;
use warp_multi_agent_api::client_action::{
    Action, AddMessagesToTask, AppendToMessageContent, BeginTransaction, CreateTask,
    UpdateTaskMessage,
};
use warp_multi_agent_api::message::Message as Kind;
use warp_multi_agent_api::message::summarization::{ConversationSummary, SummaryType};
use warp_multi_agent_api::message::tool_call::Tool;
use warp_multi_agent_api::response_event::{self, StreamFinished, StreamInit, stream_finished};
use warp_multi_agent_api::{ClientAction, ResponseEvent};
use warp_terminal::model::BlockId;
use warpui::r#async::Timer;
use warpui::{App, Entity, ModelContext, ModelHandle, SingletonEntity};

use super::native_harness_custom_endpoint_tests::{logged_out_pane, select_model};
use crate::GlobalResourceHandlesProvider;
use crate::ai::agent::conversation::{AIConversation, ConversationStatus};
use crate::ai::agent::{
    AIAgentActionResult, AIAgentExchangeId, AIAgentInput, AIAgentOutputMessageType, AIAgentText,
    AIAgentTextSection, CancellationReason, PassiveSuggestionTrigger, SummarizationType,
    UserQueryMode,
};
use crate::ai::blocklist::agent_view::AgentViewEntryOrigin;
use crate::ai::blocklist::history_model::convert_persisted_conversation_to_ai_conversation_with_metadata;
use crate::ai::blocklist::hooks::test_utils::{
    ControllerHarness, controller_harness, conversation_status, has_unfinished_actions,
    let_background_work_settle, settle,
};
use crate::ai::blocklist::queued_query::{QueuedQueryModel, QueuedQueryOrigin};
use crate::ai::blocklist::usage::icon_for_context_window_usage;
use crate::ai::blocklist::{
    BlocklistAIHistoryEvent, BlocklistAIHistoryModel, RequestInput, ResponseStream,
    ResponseStreamId,
};
use crate::ai::custom_endpoints;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::llms::{LLMContextWindow, LLMPreferences};
use crate::persistence::ModelEvent;
use crate::workspaces::user_workspaces::UserWorkspaces;
use crate::workspaces::workspace::ChargeUnit;

const SERVER_CONVERSATION: &str = "harness-conversation";
const ROOT: &str = "root-1";
/// The opaque value the harness keeps on its summary message.
const SUMMARY_MARKER: &str = "compaction-point:v1";
const SUMMARY: &str = "The user said hello.";
const LOCAL_MODEL: &str = "local-model";
const LOCAL_MODEL_ID: &str = "00000000-0000-4000-8000-0000000010ca";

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

fn root() -> TaskId {
    TaskId::new(ROOT.to_owned())
}

/// Puts a request carrying `input_messages` in flight on a stream the test drives by hand, as
/// `send_request_input` would once it has built the request.
fn start_request(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    input_messages: Vec<(TaskId, Vec<AIAgentInput>)>,
) -> ModelHandle<ResponseStream> {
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
        stream
    })
}

fn emit(app: &mut App, stream: &ModelHandle<ResponseStream>, events: Vec<ResponseEvent>) {
    stream.update(app, |stream, ctx| {
        for event in events {
            stream.emit_response_event_for_test(event, ctx);
        }
    });
}

fn end_stream(app: &mut App, stream: &ModelHandle<ResponseStream>) {
    stream.update(app, |stream, ctx| {
        stream.emit_after_stream_finished_for_test(ctx)
    });
}

fn init(request_id: &str) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Init(StreamInit {
            request_id: request_id.to_owned(),
            conversation_id: SERVER_CONVERSATION.to_owned(),
            run_id: String::new(),
        })),
    }
}

fn actions(batch: Vec<Action>) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::ClientActions(
            response_event::ClientActions {
                actions: batch
                    .into_iter()
                    .map(|action| ClientAction {
                        action: Some(action),
                    })
                    .collect(),
            },
        )),
    }
}

fn finished(
    reason: stream_finished::Reason,
    usage: Option<stream_finished::ConversationUsageMetadata>,
) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Finished(StreamFinished {
            reason: Some(reason),
            conversation_usage_metadata: usage,
            ..Default::default()
        })),
    }
}

fn done() -> ResponseEvent {
    finished(
        stream_finished::Reason::Done(stream_finished::Done {}),
        None,
    )
}

fn done_with_usage(context_window_usage: f32, summarized: bool) -> ResponseEvent {
    finished(
        stream_finished::Reason::Done(stream_finished::Done {}),
        Some(stream_finished::ConversationUsageMetadata {
            context_window_usage,
            summarized,
            ..Default::default()
        }),
    )
}

/// The end the harness gives a request it fails: a card, carried in the subscription-error reason.
fn failure_card() -> ResponseEvent {
    finished(
        stream_finished::Reason::ChatgptSubscriptionError(
            stream_finished::ChatGptSubscriptionError {
                code: "model_request_failed".to_owned(),
                title: "The model request failed".to_owned(),
                message: "The endpoint answered 500.".to_owned(),
                actions: Vec::new(),
            },
        ),
        None,
    )
}

fn create_root() -> Action {
    Action::CreateTask(CreateTask {
        task: Some(api::Task {
            id: ROOT.to_owned(),
            ..Default::default()
        }),
    })
}

fn add(messages: Vec<api::Message>) -> Action {
    Action::AddMessagesToTask(AddMessagesToTask {
        task_id: ROOT.to_owned(),
        messages,
    })
}

fn message(id: &str, request_id: &str, kind: Kind) -> api::Message {
    api::Message {
        id: id.to_owned(),
        task_id: ROOT.to_owned(),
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

fn summary(text: &str, finished_after_seconds: Option<i64>, token_count: i32) -> Kind {
    Kind::Summarization(api::message::Summarization {
        finished_duration: finished_after_seconds
            .map(|seconds| prost_types::Duration { seconds, nanos: 0 }),
        summary_type: Some(SummaryType::ConversationSummary(ConversationSummary {
            summary: text.to_owned(),
            token_count,
        })),
    })
}

/// The summary message a harness opens before the model has produced any of it.
fn opening_summary(id: &str, request_id: &str) -> api::Message {
    api::Message {
        server_message_data: SUMMARY_MARKER.to_owned(),
        ..message(id, request_id, summary("", None, 0))
    }
}

/// Appends `text` to the summary of the summary message `message_id`.
fn append_summary(message_id: &str, text: &str) -> Action {
    Action::AppendToMessageContent(AppendToMessageContent {
        task_id: ROOT.to_owned(),
        message: Some(api::Message {
            id: message_id.to_owned(),
            task_id: ROOT.to_owned(),
            message: Some(summary(text, None, 0)),
            ..Default::default()
        }),
        mask: Some(FieldMask {
            paths: vec!["summarization.conversation_summary.summary".to_owned()],
        }),
    })
}

/// Marks the summary message `message_id` finished and sets its token count, leaving its text.
fn finish_summary(message_id: &str, token_count: i32) -> Action {
    Action::UpdateTaskMessage(UpdateTaskMessage {
        task_id: ROOT.to_owned(),
        message: Some(api::Message {
            id: message_id.to_owned(),
            task_id: ROOT.to_owned(),
            message: Some(summary("", Some(3), token_count)),
            ..Default::default()
        }),
        mask: Some(FieldMask {
            paths: vec![
                "summarization.finished_duration".to_owned(),
                "summarization.conversation_summary.token_count".to_owned(),
            ],
        }),
    })
}

/// The events that write a whole summary into the root task: opened empty, streamed in two parts,
/// then finished.
fn summary_events(message_id: &str, request_id: &str) -> Vec<ResponseEvent> {
    vec![
        actions(vec![add(vec![opening_summary(message_id, request_id)])]),
        actions(vec![append_summary(message_id, "The user ")]),
        actions(vec![append_summary(message_id, "said hello.")]),
        actions(vec![finish_summary(message_id, 42)]),
    ]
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

/// The input `/compact` sends.
fn summarize_input() -> AIAgentInput {
    AIAgentInput::SummarizeConversation {
        prompt: None,
        context: Arc::new([]),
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
            Some(Kind::Summarization(api::message::Summarization {
                finished_duration,
                summary_type: Some(SummaryType::ConversationSummary(summary)),
            })) => format!(
                "summary:{}:{}",
                summary.summary,
                if finished_duration.is_some() {
                    "finished"
                } else {
                    "running"
                }
            ),
            other => format!("{other:?}"),
        })
        .collect()
}

fn next_request_tasks(app: &App, conversation_id: AIConversationId) -> Vec<api::Task> {
    with_conversation(app, conversation_id, AIConversation::compute_active_tasks)
}

fn next_request_root(app: &App, conversation_id: AIConversationId) -> api::Task {
    let tasks = next_request_tasks(app, conversation_id);
    assert_eq!(
        tasks.len(),
        1,
        "the next request carries the root task only"
    );
    tasks.into_iter().next().unwrap()
}

fn next_request_lines(app: &App, conversation_id: AIConversationId) -> Vec<String> {
    lines(&next_request_root(app, conversation_id))
}

fn is_summarizing(app: &App, conversation_id: AIConversationId) -> bool {
    with_conversation(app, conversation_id, AIConversation::is_summarizing)
}

fn plain_text(text: &AIAgentText) -> String {
    text.sections
        .iter()
        .map(|section| match section {
            AIAgentTextSection::PlainText { text } => text.text().to_owned(),
            other => format!("{other:?}"),
        })
        .collect()
}

/// A rendered output message, one line each: the conversation summary with its state, text, or the
/// message kind.
fn output_line(message: &AIAgentOutputMessageType) -> String {
    match message {
        AIAgentOutputMessageType::Summarization {
            text,
            finished_duration,
            summarization_type: SummarizationType::ConversationSummary,
            token_count,
        } => format!(
            "summary:{}:{finished_duration:?}:{token_count:?}",
            plain_text(text)
        ),
        AIAgentOutputMessageType::Text(text) => format!("text:{}", plain_text(text)),
        AIAgentOutputMessageType::Action(action) => format!("action:{}", action.id),
        other => format!("{other:?}"),
    }
}

/// What the conversation's exchanges show, one entry per exchange: its inputs and its output
/// messages.
fn shown_exchanges(conversation: &AIConversation) -> Vec<(Vec<String>, Vec<String>)> {
    conversation
        .root_task_exchanges()
        .map(|exchange| {
            let inputs = exchange.input.iter().map(input_line).collect();
            let outputs = exchange
                .output_status
                .output()
                .map(|output| {
                    output
                        .get()
                        .messages
                        .iter()
                        .map(|message| output_line(&message.message))
                        .collect()
                })
                .unwrap_or_default();
            (inputs, outputs)
        })
        .collect()
}

fn input_line(input: &AIAgentInput) -> String {
    match input {
        AIAgentInput::UserQuery { query, .. } => format!("user_query:{query}"),
        AIAgentInput::SummarizeConversation { prompt, .. } => format!("summarize:{prompt:?}"),
        AIAgentInput::ActionResult { result, .. } => format!("result:{}", result.id),
        other => format!("{other:?}"),
    }
}

fn shown(app: &App, conversation_id: AIConversationId) -> Vec<(Vec<String>, Vec<String>)> {
    with_conversation(app, conversation_id, shown_exchanges)
}

fn status(app: &App, conversation_id: AIConversationId) -> Option<ConversationStatus> {
    conversation_status(app, conversation_id)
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

    /// The conversation as restore reads it from the last snapshot written for it, with every task
    /// passed through its protobuf encoding as the database stores it.
    async fn restored(
        &mut self,
        app: &mut App,
        conversation_id: AIConversationId,
    ) -> AIConversation {
        // Each write is sent from a spawned future, so wait until this conversation has a write
        // and no further one has arrived for a few periods.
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
        convert_persisted_conversation_to_ai_conversation_with_metadata(AgentConversation {
            conversation: AgentConversationRecord {
                id: 0,
                conversation_id: key,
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
        })
        .expect("the persisted conversation restores")
    }
}

/// Replaces the conversation in memory with `restored`, as a restart does.
fn reopen(app: &mut App, harness: &ControllerHarness, restored: AIConversation) {
    let terminal_id = harness.terminal_id();
    app.update(|ctx| {
        BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
            history.restore_conversations(terminal_id, vec![restored], ctx);
        });
    });
}

/// Counts the exchange updates the AI block redraws on.
struct RedrawCounter {
    count: Arc<Mutex<usize>>,
}

impl Entity for RedrawCounter {
    type Event = ();
}

fn count_redraws(app: &mut App) -> (ModelHandle<RedrawCounter>, Arc<Mutex<usize>>) {
    let count = Arc::new(Mutex::new(0));
    let counter = app.add_model(|ctx: &mut ModelContext<RedrawCounter>| {
        ctx.subscribe_to_model(&BlocklistAIHistoryModel::handle(ctx), |me, _, event, _| {
            if matches!(
                event,
                BlocklistAIHistoryEvent::UpdatedStreamingExchange { .. }
            ) {
                *me.count.lock().unwrap() += 1;
            }
        });
        RedrawCounter {
            count: count.clone(),
        }
    });
    (counter, count)
}

/// Counts the reports that the usage of `conversation_id` changed, which its views redraw on.
fn count_usage_updates(
    app: &mut App,
    conversation_id: AIConversationId,
) -> (ModelHandle<UsageUpdates>, Rc<Cell<usize>>) {
    let count = Rc::new(Cell::new(0));
    let counted = count.clone();
    let updates = app.add_model(|ctx: &mut ModelContext<UsageUpdates>| {
        ctx.subscribe_to_model(
            &BlocklistAIHistoryModel::handle(ctx),
            move |_, _, event, _| {
                if matches!(
                    event,
                    BlocklistAIHistoryEvent::ConversationUsageMetadataUpdated { conversation_id: id }
                        if *id == conversation_id
                ) {
                    counted.set(counted.get() + 1);
                }
            },
        );
        UsageUpdates
    });
    (updates, count)
}

struct UsageUpdates;

impl Entity for UsageUpdates {
    type Event = ();
}

/// The first turn, which creates the root task: the user asks, the harness echoes the query and
/// answers in text.
async fn first_turn(app: &mut App, harness: &ControllerHarness, conversation_id: AIConversationId) {
    let optimistic_root = with_conversation(app, conversation_id, |conversation| {
        conversation.get_root_task_id().clone()
    });
    let stream = start_request(
        app,
        harness,
        conversation_id,
        vec![(optimistic_root, vec![user_query_input("say hello")])],
    );
    emit(
        app,
        &stream,
        vec![
            init("req-1"),
            actions(vec![
                create_root(),
                add(vec![
                    message("m-uq-1", "req-1", user_query("say hello")),
                    message("m-out-1", "req-1", output("Hello")),
                ]),
            ]),
            done(),
        ],
    );
    end_stream(app, &stream);
    settle(app, |app| {
        status(app, conversation_id) == Some(ConversationStatus::Success)
    })
    .await;
}

/// A later turn on the root task: the user asks `query`, the harness echoes it and answers
/// `answer`, and the stream ends with `end`.
async fn query_turn(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    request_id: &str,
    query: &str,
    answer: &str,
    end: ResponseEvent,
) {
    let stream = start_request(
        app,
        harness,
        conversation_id,
        vec![(root(), vec![user_query_input(query)])],
    );
    emit(
        app,
        &stream,
        vec![
            init(request_id),
            actions(vec![add(vec![
                message(&format!("m-uq-{request_id}"), request_id, user_query(query)),
                message(&format!("m-out-{request_id}"), request_id, output(answer)),
            ])]),
            end,
        ],
    );
    end_stream(app, &stream);
    settle(app, |app| {
        status(app, conversation_id) == Some(ConversationStatus::Success)
    })
    .await;
}

/// A `/compact` request answered with a whole summary.
async fn compact_turn(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    request_id: &str,
) {
    let stream = start_request(
        app,
        harness,
        conversation_id,
        vec![(root(), vec![summarize_input()])],
    );
    let mut events = vec![init(request_id)];
    events.extend(summary_events(&format!("m-sum-{request_id}"), request_id));
    events.push(done());
    emit(app, &stream, events);
    end_stream(app, &stream);
    settle(app, |app| {
        status(app, conversation_id) == Some(ConversationStatus::Success)
    })
    .await;
}

fn summary_line(state: &str) -> String {
    format!("summary:{SUMMARY}:{state}")
}

/// The output line of the summary once [`summary_events`] has finished it.
fn finished_summary_output() -> String {
    format!(
        "summary:{SUMMARY}:{:?}:{:?}",
        Some(Duration::from_secs(3)),
        Some(42u32)
    )
}

/// An opened summary is in progress until it is finished: the conversation reports summarizing and
/// the block redraws on every step. The text streams with `AppendToMessageContent` on
/// `summarization.conversation_summary.summary`, and an `UpdateTaskMessage` on
/// `summarization.finished_duration` finishes it without touching the text. The finished summary,
/// with its opaque `server_message_data`, is the output of the `/compact` exchange, goes out with
/// the next request, survives persistence and restore, and goes out again after the restore with
/// every message before it. Its token count is kept on the message and leaves the context usage
/// alone. The summarize input is not written into the task, so the restored exchange has no
/// input.
#[test]
fn a_streamed_summary_finishes_and_is_sent_persisted_and_restored_with_the_history_before_it() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;
        let (_counter, redraws) = count_redraws(&mut app);

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![summarize_input()])],
        );
        let redraws_on = |app: &mut App, events: Vec<ResponseEvent>| {
            let before = *redraws.lock().unwrap();
            emit(app, &stream, events);
            *redraws.lock().unwrap() > before
        };
        let mut steps = summary_events("m-sum", "req-2").into_iter();
        emit(&mut app, &stream, vec![init("req-2")]);
        assert!(redraws_on(&mut app, vec![steps.next().unwrap()]));
        assert!(is_summarizing(&app, conversation_id));
        assert_eq!(
            shown(&app, conversation_id)[1],
            (
                vec!["summarize:None".to_owned()],
                vec!["summary::None:None".to_owned()]
            )
        );

        assert!(redraws_on(&mut app, vec![steps.next().unwrap()]));
        assert!(redraws_on(&mut app, vec![steps.next().unwrap()]));
        assert!(is_summarizing(&app, conversation_id));
        assert_eq!(
            shown(&app, conversation_id)[1].1,
            vec![format!("summary:{SUMMARY}:None:None")]
        );

        assert!(redraws_on(&mut app, vec![steps.next().unwrap()]));
        assert!(
            !is_summarizing(&app, conversation_id),
            "the finished duration ends the summary before the stream ends"
        );
        assert_eq!(
            shown(&app, conversation_id)[1].1,
            vec![finished_summary_output()]
        );

        emit(&mut app, &stream, vec![done()]);
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        assert_eq!(
            shown(&app, conversation_id),
            vec![
                (
                    vec!["user_query:say hello".to_owned()],
                    vec!["text:Hello".to_owned()]
                ),
                (
                    vec!["summarize:None".to_owned()],
                    vec![finished_summary_output()]
                ),
            ]
        );
        assert_eq!(
            with_conversation(&app, conversation_id, AIConversation::context_window_usage),
            0.0,
            "the summary's token count is not a usage figure"
        );
        let root_task = next_request_root(&app, conversation_id);
        assert_eq!(
            lines(&root_task),
            vec![
                "user_query:say hello".to_owned(),
                "output:Hello".to_owned(),
                summary_line("finished"),
            ]
        );
        assert_eq!(root_task.messages[2].server_message_data, SUMMARY_MARKER);
        assert!(matches!(
            &root_task.messages[2].message,
            Some(Kind::Summarization(api::message::Summarization {
                summary_type: Some(SummaryType::ConversationSummary(ConversationSummary {
                    token_count: 42,
                    ..
                })),
                ..
            }))
        ));

        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id),
            "the restored conversation sends the same history, the marker included"
        );
        assert!(!restored.is_summarizing());
        assert_eq!(
            shown_exchanges(&restored),
            vec![
                (
                    vec!["user_query:say hello".to_owned()],
                    vec!["text:Hello".to_owned()]
                ),
                (Vec::new(), vec![finished_summary_output()]),
            ]
        );

        reopen(&mut app, &harness, restored);
        query_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-3",
            "again",
            "Again",
            done(),
        )
        .await;
        let root_task = next_request_root(&app, conversation_id);
        assert_eq!(
            lines(&root_task),
            vec![
                "user_query:say hello".to_owned(),
                "output:Hello".to_owned(),
                summary_line("finished"),
                "user_query:again".to_owned(),
                "output:Again".to_owned(),
            ]
        );
        assert_eq!(root_task.messages[2].server_message_data, SUMMARY_MARKER);
    });
}

/// Automatic compaction in a turn that answers a user query: the harness echoes the query, then
/// writes the summary and answers, or writes the summary before it echoes the query. The task keeps
/// the order the messages were added in; either way the turn is one exchange whose input is the
/// query, the summary shows as its first output, the turn ends normally, and a restore rebuilds the
/// same exchange.
fn compaction_inside_a_query_turn(summary_first: bool) {
    App::test((), move |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![user_query_input("next question")])],
        );
        let echo = actions(vec![add(vec![message(
            "m-uq-2",
            "req-2",
            user_query("next question"),
        )])]);
        let mut events = vec![init("req-2")];
        if !summary_first {
            events.push(echo.clone());
        }
        events.extend(summary_events("m-sum", "req-2"));
        emit(&mut app, &stream, events);
        assert!(!is_summarizing(&app, conversation_id));
        if summary_first {
            emit(&mut app, &stream, vec![echo]);
        }
        emit(
            &mut app,
            &stream,
            vec![
                actions(vec![add(vec![message(
                    "m-out-2",
                    "req-2",
                    output("The answer"),
                )])]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        let mut expected_root = vec![
            "user_query:say hello".to_owned(),
            "output:Hello".to_owned(),
            "user_query:next question".to_owned(),
            summary_line("finished"),
            "output:The answer".to_owned(),
        ];
        if summary_first {
            expected_root.swap(2, 3);
        }
        assert_eq!(next_request_lines(&app, conversation_id), expected_root);
        let expected_exchanges = vec![
            (
                vec!["user_query:say hello".to_owned()],
                vec!["text:Hello".to_owned()],
            ),
            (
                vec!["user_query:next question".to_owned()],
                vec![finished_summary_output(), "text:The answer".to_owned()],
            ),
        ];
        assert_eq!(shown(&app, conversation_id), expected_exchanges);
        assert!(!is_summarizing(&app, conversation_id));

        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(
            restored.compute_active_tasks(),
            next_request_tasks(&app, conversation_id)
        );
        assert_eq!(shown_exchanges(&restored), expected_exchanges);
    });
}

#[test]
fn a_summary_written_after_the_echoed_query_stays_after_it() {
    compaction_inside_a_query_turn(false);
}

#[test]
fn a_summary_written_before_the_echoed_query_stays_before_it() {
    compaction_inside_a_query_turn(true);
}

/// While the summary of a query turn is the last thing written, the conversation reports
/// summarizing; text written after it ends that even though the summary is not finished.
#[test]
fn only_an_unfinished_summary_at_the_end_of_the_output_counts_as_summarizing() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![user_query_input("next question")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![add(vec![
                    message("m-uq-2", "req-2", user_query("next question")),
                    opening_summary("m-sum", "req-2"),
                ])]),
            ],
        );
        assert!(is_summarizing(&app, conversation_id));
        emit(
            &mut app,
            &stream,
            vec![actions(vec![add(vec![message(
                "m-out-2",
                "req-2",
                output("The answer"),
            )])])],
        );
        assert!(!is_summarizing(&app, conversation_id));
    });
}

/// Compaction after tool results: the request's input is the command's result, the harness echoes
/// it, writes the summary and answers. The call and its result stay in the task before the summary
/// and come back intact after a restore.
#[test]
fn a_summary_after_an_echoed_tool_result_keeps_the_call_and_the_result() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let optimistic_root = with_conversation(&app, conversation_id, |conversation| {
            conversation.get_root_task_id().clone()
        });
        let stream = start_request(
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
                    create_root(),
                    add(vec![
                        message("m-uq-1", "req-1", user_query("list files")),
                        message(
                            "m-call-1",
                            "req-1",
                            Kind::ToolCall(api::message::ToolCall {
                                tool_call_id: "call-1".to_owned(),
                                tool: Some(Tool::RunShellCommand(
                                    api::message::tool_call::RunShellCommand {
                                        command: "ls".to_owned(),
                                        ..Default::default()
                                    },
                                )),
                            }),
                        ),
                    ]),
                ]),
                done(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            has_unfinished_actions(app, &harness, conversation_id)
        })
        .await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(
                root(),
                vec![AIAgentInput::ActionResult {
                    result: AIAgentActionResult {
                        id: AIAgentActionId::from("call-1".to_owned()),
                        task_id: root(),
                        result: AIAgentActionResultType::RequestCommandOutput(
                            RequestCommandOutputResult::Completed {
                                block_id: BlockId::from("block-1".to_owned()),
                                command: "ls".to_owned(),
                                output: "a.txt\n".to_owned(),
                                exit_code: ExitCode::from(0),
                                start_ts: None,
                                completed_ts: None,
                            },
                        ),
                    },
                    context: Arc::new([]),
                }],
            )],
        );
        let mut events = vec![
            init("req-2"),
            actions(vec![add(vec![message(
                "m-result-1",
                "req-2",
                Kind::ToolCallResult(api::message::ToolCallResult {
                    tool_call_id: "call-1".to_owned(),
                    context: None,
                    result: Some(api::message::tool_call_result::Result::RunShellCommand(
                        api::RunShellCommandResult {
                            command: "ls".to_owned(),
                            result: Some(api::run_shell_command_result::Result::CommandFinished(
                                api::ShellCommandFinished {
                                    output: "a.txt\n".to_owned(),
                                    exit_code: 0,
                                    command_id: "block-1".to_owned(),
                                    start_ts: None,
                                    finish_ts: None,
                                },
                            )),
                            ..Default::default()
                        },
                    )),
                }),
            )])]),
        ];
        events.extend(summary_events("m-sum", "req-2"));
        events.push(actions(vec![add(vec![message(
            "m-out-2",
            "req-2",
            output("There is a.txt"),
        )])]));
        events.push(done());
        emit(&mut app, &stream, events);
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;

        let expected_root = vec![
            "user_query:list files".to_owned(),
            "tool_call:call-1".to_owned(),
            "tool_result:call-1".to_owned(),
            summary_line("finished"),
            "output:There is a.txt".to_owned(),
        ];
        assert_eq!(next_request_lines(&app, conversation_id), expected_root);
        let expected_exchanges = vec![
            (
                vec!["user_query:list files".to_owned()],
                vec!["action:call-1".to_owned()],
            ),
            (
                vec!["result:call-1".to_owned()],
                vec![finished_summary_output(), "text:There is a.txt".to_owned()],
            ),
        ];
        assert_eq!(shown(&app, conversation_id), expected_exchanges);

        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(lines(&restored.compute_active_tasks()[0]), expected_root);
        assert_eq!(shown_exchanges(&restored), expected_exchanges);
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
                    None,
                )],
                schema: CustomEndpointSchema::OpenaiChatCompletions,
            },
            ctx,
        )
    })
    .expect("a local endpoint without a key is saved");
    select_model(app, harness, LOCAL_MODEL_ID);
}

type Bodies = Arc<Mutex<Vec<serde_json::Value>>>;

/// Answers every Chat Completions request on `endpoint` with `answer` as text, recording the
/// request bodies.
fn answer_every_request(
    endpoint: &mut mockito::Server,
    answer: &'static str,
) -> (Bodies, mockito::Mock) {
    let bodies = Bodies::default();
    let recorded = bodies.clone();
    let mock = endpoint
        .mock("POST", "/v1/chat/completions")
        .with_header("content-type", "text/event-stream")
        .with_body_from_request(move |request| {
            recorded
                .lock()
                .unwrap()
                .push(serde_json::from_slice(request.body().unwrap()).unwrap());
            [
                serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": answer } }] }),
                serde_json::json!({
                    "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
                }),
            ]
            .iter()
            .map(|payload| format!("data: {payload}\n\n"))
            .collect::<String>()
            .into_bytes()
        })
        .create();
    (bodies, mock)
}

fn last_user_text(body: &serde_json::Value) -> String {
    body["messages"]
        .as_array()
        .and_then(|messages| messages.iter().rev().find(|m| m["role"] == "user"))
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// How long a wait that spans requests the controller sends on its own may take. Those go out from
/// a background thread to a server on loopback, which a loaded machine can hold up for seconds.
const SLOW_SETTLE: Duration = Duration::from_secs(60);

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

/// Selects `conversation_id` for the pane's input, as the user does by entering it.
fn select_conversation(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
) {
    harness.terminal.update(app, |view, ctx| {
        view.ai_context_model().update(ctx, |context_model, ctx| {
            context_model.set_pending_query_state_for_existing_conversation(
                conversation_id,
                AgentViewEntryOrigin::Input {
                    was_prompt_autodetected: false,
                },
                ctx,
            );
        });
    });
}

/// Types `text` into the pane's agent input and presses enter.
fn type_prompt(app: &mut App, harness: &ControllerHarness, text: &str) {
    let input = harness.terminal.read(app, |view, _| view.input().clone());
    input.update(app, |input, ctx| {
        input.set_input_mode_agent(false, ctx);
        input.replace_buffer_content(text, ctx);
        input.input_enter(ctx);
    });
}

fn queue(app: &App, conversation_id: AIConversationId) -> Vec<(String, QueuedQueryOrigin)> {
    QueuedQueryModel::handle(app).read(app, |model, _| {
        model
            .queue(conversation_id)
            .iter()
            .map(|row| (row.text().to_owned(), row.origin()))
            .collect()
    })
}

/// A pane offline with the harness answering from a scripted endpoint, the input able to queue,
/// and a conversation that has had its first turn and is selected for the input.
async fn offline_pane_with_first_turn(
    app: &mut App,
    endpoint: &mut mockito::Server,
    answer: &'static str,
) -> (ControllerHarness, Bodies, mockito::Mock, AIConversationId) {
    let (bodies, mock) = answer_every_request(endpoint, answer);
    let harness = logged_out_pane(app);
    use_local_endpoint(app, &harness, &endpoint.url());
    let conversation_id = new_conversation(app, &harness);
    first_turn(app, &harness, conversation_id).await;
    select_conversation(app, &harness, conversation_id);
    (harness, bodies, mock, conversation_id)
}

/// Opens `conversation_id` in the pane's agent view, as the user does by entering it.
fn show_in_agent_view(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
) {
    let controller = harness
        .terminal
        .read(app, |view, _| view.agent_view_controller().clone());
    controller.update(app, |controller, ctx| {
        controller
            .try_enter_agent_view(
                Some(conversation_id),
                AgentViewEntryOrigin::ConversationSelector,
                ctx,
            )
            .expect("the agent view opens");
    });
}

fn input_text(app: &App, harness: &ControllerHarness) -> String {
    let input = harness.terminal.read(app, |view, _| view.input().clone());
    input.read(app, |input, ctx| input.buffer_text(ctx))
}

/// What the workspace does for `/compact-and now fix it`, up to a summary that has begun to stream.
fn compact_and_mid_summary(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
) -> ModelHandle<ResponseStream> {
    let stream = start_request(
        app,
        harness,
        conversation_id,
        vec![(root(), vec![summarize_input()])],
    );
    harness.terminal.update(app, |view, ctx| {
        view.enqueue_followup_prompt(
            "now fix it".to_owned(),
            QueuedQueryOrigin::CompactAndSlashCommand,
            conversation_id,
            ctx,
        );
    });
    emit(
        app,
        &stream,
        vec![
            init("req-2"),
            actions(vec![add(vec![opening_summary("m-sum", "req-2")])]),
            actions(vec![append_summary("m-sum", "Partial")]),
        ],
    );
    stream
}

/// How a summary ends without being written.
#[derive(Clone, Copy, Debug)]
enum Unfinished {
    Failed,
    Stopped,
}

async fn end_unfinished(
    app: &mut App,
    harness: &ControllerHarness,
    conversation_id: AIConversationId,
    stream: &ModelHandle<ResponseStream>,
    how: Unfinished,
) {
    let ended = match how {
        Unfinished::Failed => {
            emit(app, stream, vec![failure_card()]);
            end_stream(app, stream);
            ConversationStatus::Error
        }
        Unfinished::Stopped => {
            harness.update_controller(app, |controller, ctx| {
                controller.cancel_conversation_progress(
                    conversation_id,
                    CancellationReason::ManuallyCancelled,
                    ctx,
                )
            });
            ConversationStatus::Cancelled
        }
    };
    settle(app, |app| {
        status(app, conversation_id) == Some(ended.clone())
    })
    .await;
    let_background_work_settle(app).await;
}

/// The follow-up of a `/compact-and` whose summary fails or is stopped goes back into the input of
/// the pane that shows the conversation, for the user to send or drop. Nothing is left to go out
/// after a later turn.
#[test]
fn the_follow_up_of_a_summary_that_is_not_written_goes_back_into_the_input() {
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _queued_prompts_v2 = FeatureFlag::QueuedPromptsV2.override_enabled(true);
        let harness = controller_harness(&mut app);
        for how in [Unfinished::Failed, Unfinished::Stopped] {
            let conversation_id = new_conversation(&mut app, &harness);
            show_in_agent_view(&mut app, &harness, conversation_id);
            first_turn(&mut app, &harness, conversation_id).await;

            let stream = compact_and_mid_summary(&mut app, &harness, conversation_id);
            assert_eq!(queue(&app, conversation_id).len(), 1);
            end_unfinished(&mut app, &harness, conversation_id, &stream, how).await;

            assert_eq!(input_text(&app, &harness), "now fix it", "{how:?}");
            assert!(queue(&app, conversation_id).is_empty(), "{how:?}");

            harness.terminal.update(&mut app, |view, ctx| {
                view.input()
                    .clone()
                    .update(ctx, |input, ctx| input.replace_buffer_content("", ctx));
            });
        }
    });
}

/// A draft in the input is not overwritten: the follow-up of a summary that is not written stays
/// queued, like any queued prompt behind a turn that failed, and the queue above the input shows it.
#[test]
fn a_draft_keeps_the_follow_up_of_a_summary_that_is_not_written_in_the_shown_queue() {
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _queued_prompts_v2 = FeatureFlag::QueuedPromptsV2.override_enabled(true);
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        show_in_agent_view(&mut app, &harness, conversation_id);
        first_turn(&mut app, &harness, conversation_id).await;

        let stream = compact_and_mid_summary(&mut app, &harness, conversation_id);
        harness.terminal.update(&mut app, |view, ctx| {
            view.input().clone().update(ctx, |input, ctx| {
                input.replace_buffer_content("a draft", ctx)
            });
        });
        end_unfinished(
            &mut app,
            &harness,
            conversation_id,
            &stream,
            Unfinished::Failed,
        )
        .await;

        assert_eq!(input_text(&app, &harness), "a draft");
        assert_eq!(
            queue(&app, conversation_id),
            [(
                "now fix it".to_owned(),
                QueuedQueryOrigin::CompactAndSlashCommand
            )]
        );
        let queue_shown = harness.terminal.read(&app, |view, ctx| {
            view.input()
                .as_ref(ctx)
                .queued_prompts_panel()
                .is_some_and(|panel| panel.as_ref(ctx).should_render(ctx))
        });
        assert!(queue_shown);
    });
}

/// During a `/compact` stream the `/compact-and` follow-up waits in the queue, and a prompt the user
/// types while the summary is in progress is queued behind it rather than sent. Finishing the
/// summary releases neither; the end of the stream does. The follow-up then goes out as a plain
/// user query, and the typed prompt goes out when that turn ends.
#[test]
fn prompts_queued_during_a_summary_go_out_in_order_once_the_stream_ends() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        let _queue = FeatureFlag::QueueSlashCommand.override_enabled(true);
        let _queued_prompts_v2 = FeatureFlag::QueuedPromptsV2.override_enabled(true);
        let mut endpoint = mockito::Server::new();
        let (harness, bodies, _chat, conversation_id) =
            offline_pane_with_first_turn(&mut app, &mut endpoint, "Done.").await;

        // What the workspace's `/compact-and now fix it` handler does: send the summarize request,
        // then file the follow-up.
        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![summarize_input()])],
        );
        harness.terminal.update(&mut app, |view, ctx| {
            view.enqueue_followup_prompt(
                "now fix it".to_owned(),
                QueuedQueryOrigin::CompactAndSlashCommand,
                conversation_id,
                ctx,
            );
        });
        let mut steps = summary_events("m-sum", "req-2").into_iter();
        emit(
            &mut app,
            &stream,
            vec![init("req-2"), steps.next().unwrap()],
        );
        assert!(is_summarizing(&app, conversation_id));

        type_prompt(&mut app, &harness, "what next");
        assert_eq!(
            queue(&app, conversation_id),
            vec![
                (
                    "now fix it".to_owned(),
                    QueuedQueryOrigin::CompactAndSlashCommand
                ),
                ("what next".to_owned(), QueuedQueryOrigin::AutoQueueToggle),
            ]
        );

        emit(&mut app, &stream, steps.collect());
        let_background_work_settle(&mut app).await;
        assert!(!is_summarizing(&app, conversation_id));
        assert_eq!(queue(&app, conversation_id).len(), 2);
        assert_eq!(shown(&app, conversation_id).len(), 2);
        assert!(bodies.lock().unwrap().is_empty());

        emit(&mut app, &stream, vec![done()]);
        end_stream(&mut app, &stream);
        settle_slowly(&mut app, |app| {
            bodies.lock().unwrap().len() == 2
                && status(app, conversation_id) == Some(ConversationStatus::Success)
                && queue(app, conversation_id).is_empty()
        })
        .await;

        let sent: Vec<_> = bodies.lock().unwrap().iter().map(last_user_text).collect();
        assert!(sent[0].contains("now fix it"), "{sent:?}");
        assert!(sent[1].contains("what next"), "{sent:?}");
        let inputs: Vec<_> = shown(&app, conversation_id)
            .into_iter()
            .map(|(inputs, _)| inputs)
            .collect();
        assert_eq!(
            inputs,
            vec![
                vec!["user_query:say hello".to_owned()],
                vec!["summarize:None".to_owned()],
                vec!["user_query:now fix it".to_owned()],
                vec!["user_query:what next".to_owned()],
            ]
        );
        assert!(
            next_request_lines(&app, conversation_id).contains(&summary_line("finished")),
            "the summary stays in the task behind the later turns"
        );
    });
}

/// The harness's failure card ending a stream whose summary was opened but never finished: the
/// unfinished summary stays in the task and goes out with the next request. On screen the card
/// replaces the exchange's output, so the conversation is not summarizing; a restore rebuilds the
/// exchange from the task, and then it is. The user can go on, which ends that.
#[test]
fn a_failure_card_mid_summary_leaves_the_unfinished_summary_in_the_task() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![summarize_input()])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![add(vec![opening_summary("m-sum", "req-2")])]),
                actions(vec![append_summary("m-sum", "Partial")]),
                failure_card(),
            ],
        );
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Error)
        })
        .await;

        let unfinished = vec![
            "user_query:say hello".to_owned(),
            "output:Hello".to_owned(),
            "summary:Partial:running".to_owned(),
        ];
        assert_eq!(next_request_lines(&app, conversation_id), unfinished);
        assert_eq!(
            shown(&app, conversation_id)[1],
            (vec!["summarize:None".to_owned()], Vec::new()),
            "the errored exchange shows the card in place of its output"
        );
        assert!(!is_summarizing(&app, conversation_id));
        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(lines(&restored.compute_active_tasks()[0]), unfinished);
        assert_eq!(
            shown_exchanges(&restored)[1],
            (Vec::new(), vec!["summary:Partial:None:None".to_owned()]),
            "a restore rebuilds the exchange from the task, unfinished summary included"
        );
        assert!(restored.is_summarizing());

        query_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-3",
            "again",
            "Again",
            done(),
        )
        .await;
        assert!(!is_summarizing(&app, conversation_id));
        assert_eq!(
            next_request_lines(&app, conversation_id)[2..],
            [
                "summary:Partial:running".to_owned(),
                "user_query:again".to_owned(),
                "output:Again".to_owned(),
            ]
        );
    });
}

/// Stop pressed while the summary streams: the unfinished summary stays in the task, on screen and
/// after a restore, and goes out with the next request. The conversation reports summarizing until
/// the next turn adds output after it.
#[test]
fn stopping_mid_summary_leaves_the_unfinished_summary_in_the_task() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![summarize_input()])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-2"),
                actions(vec![add(vec![opening_summary("m-sum", "req-2")])]),
                actions(vec![append_summary("m-sum", "Partial")]),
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
            status(app, conversation_id) == Some(ConversationStatus::Cancelled)
        })
        .await;

        let unfinished = vec![
            "user_query:say hello".to_owned(),
            "output:Hello".to_owned(),
            "summary:Partial:running".to_owned(),
        ];
        assert_eq!(next_request_lines(&app, conversation_id), unfinished);
        assert_eq!(
            shown(&app, conversation_id)[1].1,
            vec!["summary:Partial:None:None".to_owned()]
        );
        assert!(
            is_summarizing(&app, conversation_id),
            "the cancelled exchange still ends on the unfinished summary"
        );
        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(lines(&restored.compute_active_tasks()[0]), unfinished);
        assert!(restored.is_summarizing());

        query_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-3",
            "again",
            "Again",
            done(),
        )
        .await;
        assert!(!is_summarizing(&app, conversation_id));
        assert_eq!(
            next_request_lines(&app, conversation_id)[2..],
            [
                "summary:Partial:running".to_owned(),
                "user_query:again".to_owned(),
                "output:Again".to_owned(),
            ]
        );
    });
}

/// Stop in the middle of the summary that a prompt's request writes before the prompt is answered.
/// The client commits the transaction the summary opened, so `kept` is what the next request
/// carries and a restart reads back: the prompt is there only if the harness `echoed` it before the
/// summary.
fn stop_mid_summary_of_a_query_turn(echoed: bool, kept: &'static [&'static str]) {
    App::test((), move |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![user_query_input("next question")])],
        );
        let mut events = vec![init("req-2")];
        if echoed {
            events.push(actions(vec![add(vec![message(
                "m-uq-2",
                "req-2",
                user_query("next question"),
            )])]));
        }
        events.extend([
            actions(vec![Action::BeginTransaction(BeginTransaction {})]),
            actions(vec![add(vec![opening_summary("m-sum", "req-2")])]),
            actions(vec![append_summary("m-sum", "Partial")]),
        ]);
        emit(&mut app, &stream, events);
        harness.update_controller(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress(
                conversation_id,
                CancellationReason::ManuallyCancelled,
                ctx,
            )
        });
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Cancelled)
        })
        .await;

        assert_eq!(next_request_lines(&app, conversation_id), kept);
        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(lines(&restored.compute_active_tasks()[0]), kept);
    });
}

#[test]
fn a_stop_mid_summary_keeps_the_prompt_echoed_before_it() {
    stop_mid_summary_of_a_query_turn(
        true,
        &[
            "user_query:say hello",
            "output:Hello",
            "user_query:next question",
            "summary:Partial:running",
        ],
    );
}

/// Why the harness echoes a prompt before it compacts for it.
#[test]
fn a_stop_mid_summary_loses_a_prompt_not_echoed_yet() {
    stop_mid_summary_of_a_query_turn(
        false,
        &[
            "user_query:say hello",
            "output:Hello",
            "summary:Partial:running",
        ],
    );
}

/// The usage ratio in `StreamFinished` lands on the conversation, persists and restores. A finish
/// without usage leaves the last value; `summarized` latches once true.
#[test]
fn context_window_usage_is_the_last_reported_ratio_and_summarized_latches() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let usage = |app: &App| {
            with_conversation(app, conversation_id, |conversation| {
                (
                    conversation.context_window_usage(),
                    conversation.was_summarized(),
                )
            })
        };
        first_turn(&mut app, &harness, conversation_id).await;
        assert_eq!(usage(&app), (0.0, false));

        let turns = [
            ("req-2", done_with_usage(0.42, false), (0.42, false)),
            ("req-3", done(), (0.42, false)),
            ("req-4", done_with_usage(0.1, true), (0.1, true)),
            ("req-5", done_with_usage(0.2, false), (0.2, true)),
        ];
        for (request_id, end, expected) in turns {
            query_turn(
                &mut app,
                &harness,
                conversation_id,
                request_id,
                "more",
                "More",
                end,
            )
            .await;
            assert_eq!(usage(&app), expected, "after {request_id}");
            if request_id == "req-2" {
                // The usage chip shows 58% remaining.
                assert!(matches!(
                    icon_for_context_window_usage(usage(&app).0),
                    Icon::ContextRemaining60
                ));
                let restored = persistence.restored(&mut app, conversation_id).await;
                assert_eq!(restored.context_window_usage(), 0.42);
            }
        }
        let restored = persistence.restored(&mut app, conversation_id).await;
        assert_eq!(
            (restored.context_window_usage(), restored.was_summarized()),
            (0.2, true)
        );
    });
}

/// Only the harness records usage in the history. A conversation another agent answers keeps what
/// that agent last reported when an answer is stopped.
#[test]
fn stopping_an_answer_of_another_agent_keeps_the_usage_it_reported() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;
        query_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-2",
            "more",
            "More",
            done_with_usage(0.85, false),
        )
        .await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![user_query_input("again")])],
        );
        emit(
            &mut app,
            &stream,
            vec![
                init("req-3"),
                actions(vec![add(vec![
                    message("m-uq-3", "req-3", user_query("again")),
                    message("m-out-3", "req-3", output("Ag")),
                ])]),
            ],
        );
        harness.update_controller(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress(
                conversation_id,
                CancellationReason::ManuallyCancelled,
                ctx,
            );
        });
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Cancelled)
        })
        .await;

        assert_eq!(
            with_conversation(&app, conversation_id, |conversation| {
                conversation.context_window_usage()
            }),
            0.85
        );
    });
}

/// Rewinding takes back responses whose figures the conversation still shows, and no response reports
/// the shorter history: how much of the context window it takes is unknown, and it counts as
/// summarized only while a finished summary is left in it. The rewound conversation is stored that
/// way, and views of its usage are told.
#[test]
fn rewinding_leaves_the_usage_unknown_and_summarized_only_while_a_summary_is_left() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let mut persistence = PersistenceLog::install(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        let usage = |conversation: &AIConversation| {
            (
                conversation.context_window_usage(),
                conversation.was_summarized(),
            )
        };
        first_turn(&mut app, &harness, conversation_id).await;
        query_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-2",
            "more",
            "More",
            done_with_usage(0.85, false),
        )
        .await;
        compact_turn(&mut app, &harness, conversation_id, "req-3").await;
        query_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-4",
            "again",
            "Again",
            done_with_usage(0.12, true),
        )
        .await;
        assert_eq!(
            with_conversation(&app, conversation_id, usage),
            (0.12, true)
        );

        let exchanges = exchange_ids(&app, conversation_id);
        let (_updates, updated) = count_usage_updates(&mut app, conversation_id);
        for (from, expected) in [(3, (0.0, true)), (2, (0.0, false)), (0, (0.0, false))] {
            updated.set(0);
            rewind(&mut app, conversation_id, exchanges[from]);
            assert_eq!(
                with_conversation(&app, conversation_id, usage),
                expected,
                "after rewinding to before exchange {from}"
            );
            assert_eq!(updated.get(), 1);
            let restored = persistence.restored(&mut app, conversation_id).await;
            assert_eq!(usage(&restored), expected);
        }
    });
}

/// A custom endpoint's model has the default context window, which is not configurable, so the
/// request's context window limit stays unset (sent as 0) even when the profile holds one.
#[test]
fn a_custom_model_has_no_context_window_and_its_requests_carry_no_limit() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let harness = logged_out_pane(&mut app);
        use_local_endpoint(&mut app, &harness, "http://127.0.0.1:9");
        let terminal_id = harness.terminal_id();
        app.read(|ctx| {
            let info = LLMPreferences::as_ref(ctx)
                .custom_llm_info_for_id(&LLMId::from(LOCAL_MODEL_ID))
                .expect("the endpoint's model is listed");
            assert_eq!(info.context_window, LLMContextWindow::default());
        });
        AIExecutionProfilesModel::handle(&app).update(&mut app, |profiles, ctx| {
            let profile_id = profiles.active_profile(Some(terminal_id), ctx).id().clone();
            profiles.set_context_window_limit(&profile_id, Some(64_000), ctx);
        });

        let params = harness.update_controller(&mut app, |controller, ctx| {
            controller
                .build_passive_suggestions_request_params(
                    None,
                    PassiveSuggestionTrigger::FilesChanged,
                    vec![],
                    ctx,
                )
                .expect("the request params build")
                .1
        });
        assert_eq!(params.model, LLMId::from(LOCAL_MODEL_ID));
        assert_eq!(params.context_window_limit, None);
    });
}

fn exchange_ids(app: &App, conversation_id: AIConversationId) -> Vec<AIAgentExchangeId> {
    with_conversation(app, conversation_id, |conversation| {
        conversation
            .root_task_exchanges()
            .map(|exchange| exchange.id)
            .collect()
    })
}

fn rewind(app: &mut App, conversation_id: AIConversationId, from: AIAgentExchangeId) {
    BlocklistAIHistoryModel::handle(&*app)
        .update(app, |history, ctx| {
            history.truncate_conversation_from_exchange(conversation_id, from, ctx)
        })
        .expect("the conversation rewinds");
}

/// As in the server's own `/compact`, the exchange that wrote a summary asks nothing and so belongs to
/// the turn before it, whose end moves to it. The usage panel that a turn's last exchange offers is
/// the only thing drawn from that, and it needs an account billed by cost, which a user who is
/// logged out has not.
#[test]
fn a_compact_exchange_ends_the_turn_before_it_and_no_panel_shows_turns() {
    App::test((), |mut app| async move {
        let _offline = override_offline_on_all_threads(true);
        let harness = logged_out_pane(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;
        compact_turn(&mut app, &harness, conversation_id, "req-2").await;

        let exchanges = exchange_ids(&app, conversation_id);
        with_conversation(&app, conversation_id, |conversation| {
            assert_eq!(conversation.turn_exchange_ids(exchanges[0]), exchanges);
            assert!(conversation.is_last_exchange_in_turn(exchanges[1]));
        });
        app.read(|ctx| {
            assert_eq!(
                UserWorkspaces::as_ref(ctx).charge_unit(),
                ChargeUnit::Credits
            );
        });
    });
}

/// Rewinding removes a summary together with the exchange that wrote it: a `/compact` exchange and a
/// query turn that compacted on the way both go whole. A rewind to a later point keeps them.
#[test]
fn rewinding_removes_a_summary_only_with_the_exchange_that_wrote_it() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        let conversation_id = new_conversation(&mut app, &harness);
        first_turn(&mut app, &harness, conversation_id).await;
        compact_turn(&mut app, &harness, conversation_id, "req-2").await;

        let stream = start_request(
            &mut app,
            &harness,
            conversation_id,
            vec![(root(), vec![user_query_input("next question")])],
        );
        let mut events = vec![init("req-3")];
        events.extend(summary_events("m-sum-auto", "req-3"));
        events.push(actions(vec![add(vec![
            message("m-uq-3", "req-3", user_query("next question")),
            message("m-out-3", "req-3", output("The answer")),
        ])]));
        events.push(done());
        emit(&mut app, &stream, events);
        end_stream(&mut app, &stream);
        settle(&mut app, |app| {
            status(app, conversation_id) == Some(ConversationStatus::Success)
        })
        .await;
        query_turn(
            &mut app,
            &harness,
            conversation_id,
            "req-4",
            "again",
            "Again",
            done(),
        )
        .await;

        let exchanges = exchange_ids(&app, conversation_id);
        assert_eq!(exchanges.len(), 4);
        let after_first_turn = vec!["user_query:say hello".to_owned(), "output:Hello".to_owned()];
        let after_compact = [after_first_turn.clone(), vec![summary_line("finished")]].concat();
        let after_auto = [
            after_compact.clone(),
            vec![
                summary_line("finished"),
                "user_query:next question".to_owned(),
                "output:The answer".to_owned(),
            ],
        ]
        .concat();

        rewind(&mut app, conversation_id, exchanges[3]);
        assert_eq!(next_request_lines(&app, conversation_id), after_auto);
        rewind(&mut app, conversation_id, exchanges[2]);
        assert_eq!(next_request_lines(&app, conversation_id), after_compact);
        rewind(&mut app, conversation_id, exchanges[1]);
        assert_eq!(next_request_lines(&app, conversation_id), after_first_turn);
        assert_eq!(shown(&app, conversation_id).len(), 1);
    });
}

#[path = "controller_native_harness_compaction_run_tests.rs"]
mod harness_runs;
