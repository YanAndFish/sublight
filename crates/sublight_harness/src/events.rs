//! Builds the response events. Each event carries one action, so an action the client rejects never
//! takes later actions down with it.

use std::mem;
use std::sync::Arc;

use api::attachment::Value as AttachmentValue;
use api::client_action::{
    Action, AddMessagesToTask, AppendToMessageContent, BeginTransaction, CommitTransaction,
    CreateTask, RollbackTransaction, UpdateTaskMessage,
};
use api::message::Message as Kind;
use api::message::tool_call::subagent::{CliSubagent, Metadata};
use api::message::tool_call::{ReadShellCommandOutput, Subagent, Tool};
use api::response_event::stream_finished::chat_gpt_subscription_error::action::{
    Kind as ActionKind, OpenUrl, Retry,
};
use api::response_event::stream_finished::{self, Reason, chat_gpt_subscription_error};
use api::response_event::{ClientActions, StreamFinished, StreamInit, Type};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use instant::Instant;
use prost_types::FieldMask;
use warp_multi_agent_api as api;

use crate::cards::{Card, CardAction};
use crate::chat_completions::client::Delta;
use crate::chat_completions::wire::Usage;
use crate::command_session::{ASKED_ABOUT, CommandSession, Payload};
use crate::server_data::{InputUsage, ModelCall, ServerData};
use crate::tool_results::Unanswered;
use crate::turn::{CommandQuestion, NewInput};
use crate::wait::Hop;
use crate::{Clock, IdSource};

const OUTPUT_TEXT_PATH: &str = "agent_output.text";
const REASONING_TEXT_PATH: &str = "agent_reasoning.reasoning";
const REASONING_DURATION_PATH: &str = "agent_reasoning.finished_duration";
const SERVER_DATA_PATH: &str = "server_message_data";

pub(crate) enum Finish {
    Done,
    Card(Card),
}

pub(crate) fn stream_init(conversation_id: String, request_id: String) -> api::ResponseEvent {
    event(Type::Init(StreamInit {
        conversation_id,
        request_id,
        run_id: String::new(),
    }))
}

pub(crate) fn action(action: Action) -> api::ResponseEvent {
    event(Type::ClientActions(ClientActions {
        actions: vec![api::ClientAction {
            action: Some(action),
        }],
    }))
}

pub(crate) fn create_root_task(task_id: &str) -> Action {
    Action::CreateTask(CreateTask {
        task: Some(api::Task {
            id: task_id.to_owned(),
            ..Default::default()
        }),
    })
}

pub(crate) fn add_messages(task_id: &str, messages: Vec<api::Message>) -> Action {
    Action::AddMessagesToTask(AddMessagesToTask {
        task_id: task_id.to_owned(),
        messages,
    })
}

/// The stream's last event. `conversation` is what the conversation's usage is now; the client
/// keeps the value it had when a finish carries none.
pub(crate) fn finished(
    finish: Finish,
    token_usage: Vec<stream_finished::TokenUsage>,
    conversation: Option<stream_finished::ConversationUsageMetadata>,
) -> api::ResponseEvent {
    let reason = match finish {
        Finish::Done => Reason::Done(stream_finished::Done {}),
        Finish::Card(card) => Reason::ChatgptSubscriptionError(card_proto(card)),
    };
    event(Type::Finished(StreamFinished {
        reason: Some(reason),
        token_usage,
        conversation_usage_metadata: conversation,
        ..Default::default()
    }))
}

pub(crate) fn token_usage(model: &str, usage: Usage) -> stream_finished::TokenUsage {
    let saturate = |count| u32::try_from(count).unwrap_or(u32::MAX);
    stream_finished::TokenUsage {
        model_id: model.to_owned(),
        total_input: saturate(usage.input),
        output: saturate(usage.output),
        input_cache_read: saturate(usage.cached_input),
        ..Default::default()
    }
}

fn card_proto(card: Card) -> stream_finished::ChatGptSubscriptionError {
    stream_finished::ChatGptSubscriptionError {
        code: card.code,
        title: card.title,
        message: card.message,
        actions: card
            .actions
            .into_iter()
            .map(|action| match action {
                CardAction::Retry => chat_gpt_subscription_error::Action {
                    label: "Retry".to_owned(),
                    kind: Some(ActionKind::Retry(Retry {})),
                },
                CardAction::OpenSettings(url) => chat_gpt_subscription_error::Action {
                    label: "Open settings".to_owned(),
                    kind: Some(ActionKind::OpenUrl(OpenUrl { url })),
                },
            })
            .collect(),
    }
}

fn event(r#type: Type) -> api::ResponseEvent {
    api::ResponseEvent {
        r#type: Some(r#type),
    }
}

/// Stamps the messages one request adds to one task.
#[derive(Clone)]
pub(crate) struct Stamp {
    pub(crate) task_id: String,
    pub(crate) request_id: String,
    pub(crate) ids: Arc<dyn IdSource>,
    pub(crate) clock: Arc<dyn Clock>,
}

impl Stamp {
    /// This stamp for the messages the request adds to the task `task_id`.
    pub(crate) fn for_task(&self, task_id: String) -> Self {
        Self {
            task_id,
            ..self.clone()
        }
    }

    pub(crate) fn message(&self, kind: Kind) -> api::Message {
        api::Message {
            id: self.ids.new_id(),
            task_id: self.task_id.clone(),
            request_id: self.request_id.clone(),
            timestamp: Some(prost_types::Timestamp::from(self.clock.now())),
            message: Some(kind),
            ..Default::default()
        }
    }

    /// A patch to the message `id`, for `AppendToMessageContent` or `UpdateTaskMessage`.
    fn patch(&self, id: &str, kind: Kind) -> api::Message {
        api::Message {
            id: id.to_owned(),
            task_id: self.task_id.clone(),
            request_id: self.request_id.clone(),
            message: Some(kind),
            ..Default::default()
        }
    }
}

/// The messages that record the new inputs, each sharing the request's input context. Only the last
/// query keeps the context's images. A question about a command holds the command as the client
/// saw it among its attachments, under [`ASKED_ABOUT`].
pub(crate) fn written_back(
    items: Vec<NewInput>,
    context: Option<&api::InputContext>,
    stamp: &Stamp,
) -> Vec<api::Message> {
    let last_query = items
        .iter()
        .rposition(|item| matches!(item, NewInput::UserQuery(_) | NewInput::CommandQuestion(_)));
    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let stored_context = || {
                context.map(|context| {
                    if Some(index) == last_query {
                        query_context(context)
                    } else {
                        without_images(context)
                    }
                })
            };
            match item {
                NewInput::UserQuery(query) => {
                    stamp.message(Kind::UserQuery(user_query(*query, stored_context())))
                }
                NewInput::CommandQuestion(question) => {
                    let CommandQuestion {
                        mut query,
                        command,
                        snapshot,
                        ..
                    } = *question;
                    query.referenced_attachments.insert(
                        ASKED_ABOUT.to_owned(),
                        api::Attachment {
                            value: Some(AttachmentValue::RunningShellCommand(
                                api::RunningShellCommand {
                                    command,
                                    snapshot: Some(snapshot),
                                },
                            )),
                        },
                    );
                    stamp.message(Kind::UserQuery(user_query(query, stored_context())))
                }
                NewInput::ToolCallResult {
                    tool_call_id,
                    result,
                } => stamp.message(Kind::ToolCallResult(api::message::ToolCallResult {
                    tool_call_id,
                    context: context.map(without_images),
                    result: Some(*result),
                })),
            }
        })
        .collect()
}

fn user_query(
    query: api::request::input::UserQuery,
    context: Option<api::InputContext>,
) -> api::message::UserQuery {
    api::message::UserQuery {
        query: query.query,
        context,
        referenced_attachments: query.referenced_attachments,
        mode: query.mode,
        intended_agent: query.intended_agent,
        origin: query.origin,
        author: query.author,
        source_message: query.source_message,
    }
}

/// `context` with each image stored as its bytes: the client sends an image as its base64 text, and
/// encodes a stored one when it restores a conversation. Data that is no base64 text is stored as it
/// came.
fn query_context(context: &api::InputContext) -> api::InputContext {
    let mut context = context.clone();
    for image in &mut context.images {
        if let Ok(bytes) = STANDARD.decode(&image.data) {
            image.data = bytes;
        }
    }
    context
}

fn without_images(context: &api::InputContext) -> api::InputContext {
    api::InputContext {
        images: Vec::new(),
        ..context.clone()
    }
}

/// Cancel results for `calls`. A cancel for a read the harness sent itself joins the exchange that
/// sent the read, the turn the cancel cut short: the client restores an exchange whose last input
/// is a cancel result as cancelled, and the turn that fills the cancel goes on to answer.
pub(crate) fn cancelled(calls: Vec<Unanswered>, stamp: &Stamp) -> Vec<api::Message> {
    calls
        .into_iter()
        .map(|call| {
            let mut message = stamp.message(Kind::ToolCallResult(api::message::ToolCallResult {
                tool_call_id: call.tool_call_id,
                context: None,
                result: Some(api::message::tool_call_result::Result::Cancel(())),
            }));
            if let Some(request_id) = call.wait_request_id {
                message.request_id = request_id;
            }
            message
        })
        .collect()
}

/// Adds the calls to run, in order, each recording the call as the model sent it; the first also
/// records `usage`.
pub(crate) fn tool_calls(
    calls: Vec<(ModelCall, Tool)>,
    mut usage: Option<InputUsage>,
    stamp: &Stamp,
) -> Action {
    let messages = calls
        .into_iter()
        .map(|(model_call, tool)| {
            let mut message = stamp.message(Kind::ToolCall(api::message::ToolCall {
                tool_call_id: stamp.ids.new_id(),
                tool: Some(tool),
            }));
            message.server_message_data = ServerData {
                model_call: Some(model_call),
                usage: usage.take(),
                ..Default::default()
            }
            .encode();
            message
        })
        .collect();
    add_messages(&stamp.task_id, messages)
}

/// Adds a read of the command `command_id` for the wait that `for_call` stands for, marked as the
/// harness's own.
pub(crate) fn wait_read(command_id: String, for_call: String, hop: Hop, stamp: &Stamp) -> Action {
    let wait = hop.marker(for_call);
    let mut message = stamp.message(Kind::ToolCall(api::message::ToolCall {
        tool_call_id: stamp.ids.new_id(),
        tool: Some(Tool::ReadShellCommandOutput(ReadShellCommandOutput {
            command_id,
            delay: Some(hop.delay),
        })),
    }));
    message.server_message_data = ServerData {
        wait: Some(wait),
        ..Default::default()
    }
    .encode();
    add_messages(&stamp.task_id, vec![message])
}

/// The Subagent call in the root that opens `session`'s subtask for a running command, and the
/// subtask's creation, to send in that order: the client makes a subtask a CLI subagent only when a
/// Subagent call names it as it is created.
pub(crate) fn open_subtask(session: &CommandSession, stamp: &Stamp) -> (api::Message, Action) {
    let mut call = stamp.message(Kind::ToolCall(api::message::ToolCall {
        tool_call_id: session.call_id.clone(),
        tool: Some(Tool::Subagent(Subagent {
            task_id: session.subtask_id.clone(),
            payload: String::new(),
            metadata: Some(Metadata::Cli(CliSubagent {
                command_id: session.command_id.clone(),
            })),
        })),
    }));
    call.server_message_data = ServerData {
        cli: Some(session.cli.clone()),
        ..Default::default()
    }
    .encode();
    let create = Action::CreateTask(CreateTask {
        task: Some(api::Task {
            id: session.subtask_id.clone(),
            dependencies: Some(api::task::Dependencies {
                parent_task_id: stamp.task_id.clone(),
            }),
            ..Default::default()
        }),
    });
    (call, create)
}

/// The result of the Subagent call `call_id`, which closes its subtask.
pub(crate) fn subagent_result(call_id: String, payload: &Payload, stamp: &Stamp) -> api::Message {
    stamp.message(Kind::ToolCallResult(api::message::ToolCallResult {
        tool_call_id: call_id,
        context: None,
        result: Some(api::message::tool_call_result::Result::Subagent(
            api::message::tool_call_result::SubagentResult {
                payload: payload.encode(),
            },
        )),
    }))
}

/// Turns streamed deltas into messages: the first delta of a run of text or reasoning adds a
/// message, the rest append to it. A round's messages go out inside a transaction, which opens
/// with the round's first message, so that a round can be withdrawn whole.
pub(crate) struct OutputWriter {
    stamp: Stamp,
    open: Option<OpenMessage>,
    /// The id and data of the round's last message.
    last: Option<(String, ServerData)>,
    in_transaction: bool,
}

struct OpenMessage {
    id: String,
    kind: OpenKind,
}

enum OpenKind {
    Text,
    Reasoning { started_at: Instant },
}

impl OutputWriter {
    pub(crate) fn new(stamp: Stamp) -> Self {
        Self {
            stamp,
            open: None,
            last: None,
            in_transaction: false,
        }
    }

    pub(crate) fn write(&mut self, delta: Delta) -> Vec<Action> {
        match delta {
            Delta::Text(text) => {
                let kind = Kind::AgentOutput(api::message::AgentOutput { text });
                if let Some(OpenMessage {
                    id,
                    kind: OpenKind::Text,
                }) = &self.open
                {
                    return vec![self.append(id, kind, OUTPUT_TEXT_PATH)];
                }
                let mut actions = self.close();
                let message = self.stamp.message(kind);
                self.open = Some(OpenMessage {
                    id: message.id.clone(),
                    kind: OpenKind::Text,
                });
                self.add(message, &mut actions);
                actions
            }
            Delta::Reasoning(field, reasoning) => {
                let kind = Kind::AgentReasoning(api::message::AgentReasoning {
                    reasoning,
                    finished_duration: None,
                });
                if let Some(OpenMessage {
                    id,
                    kind: OpenKind::Reasoning { .. },
                }) = &self.open
                {
                    return vec![self.append(id, kind, REASONING_TEXT_PATH)];
                }
                let mut actions = self.close();
                let mut message = self.stamp.message(kind);
                message.server_message_data = ServerData {
                    reasoning_field: Some(field.as_str().to_owned()),
                    ..Default::default()
                }
                .encode();
                self.open = Some(OpenMessage {
                    id: message.id.clone(),
                    kind: OpenKind::Reasoning {
                        started_at: self.stamp.clock.instant(),
                    },
                });
                self.add(message, &mut actions);
                actions
            }
        }
    }

    /// Whether the round has written a message.
    pub(crate) fn wrote_message(&self) -> bool {
        self.last.is_some()
    }

    /// Keeps the round written so far and ends it, recording `usage` on its last message.
    pub(crate) fn commit(&mut self, usage: Option<InputUsage>) -> Vec<Action> {
        let mut actions = self.close();
        if let (Some(usage), Some((id, data))) = (usage, self.last.take()) {
            let patch = api::Message {
                id,
                task_id: self.stamp.task_id.clone(),
                request_id: self.stamp.request_id.clone(),
                server_message_data: ServerData {
                    usage: Some(usage),
                    ..data
                }
                .encode(),
                ..Default::default()
            };
            actions.push(Action::UpdateTaskMessage(UpdateTaskMessage {
                task_id: self.stamp.task_id.clone(),
                message: Some(patch),
                mask: Some(mask(SERVER_DATA_PATH)),
            }));
        }
        if mem::take(&mut self.in_transaction) {
            actions.push(Action::CommitTransaction(CommitTransaction {}));
        }
        actions
    }

    /// [`commit`](Self::commit) for the round that ends the answer to a question, which its text
    /// records. The subagent gives that answer, and its calls record no usage.
    pub(crate) fn commit_answer(&mut self) -> Vec<Action> {
        let mark = match &self.open {
            Some(OpenMessage {
                id,
                kind: OpenKind::Text,
            }) => Some(Action::UpdateTaskMessage(UpdateTaskMessage {
                task_id: self.stamp.task_id.clone(),
                message: Some(api::Message {
                    id: id.clone(),
                    server_message_data: ServerData {
                        answered: true,
                        ..Default::default()
                    }
                    .encode(),
                    ..Default::default()
                }),
                mask: Some(mask(SERVER_DATA_PATH)),
            })),
            Some(OpenMessage {
                kind: OpenKind::Reasoning { .. },
                ..
            })
            | None => None,
        };
        mark.into_iter().chain(self.commit(None)).collect()
    }

    /// Takes the round written so far out of the task and ends it.
    pub(crate) fn withdraw(&mut self) -> Vec<Action> {
        self.open = None;
        self.last = None;
        if !mem::take(&mut self.in_transaction) {
            return Vec::new();
        }
        vec![
            Action::RollbackTransaction(RollbackTransaction {}),
            // The client redraws nothing on a rollback, so the withdrawn text would stay on screen
            // until the next round streams. Adding no message redraws it and leaves nothing behind.
            add_messages(&self.stamp.task_id, Vec::new()),
        ]
    }

    fn add(&mut self, message: api::Message, actions: &mut Vec<Action>) {
        self.last = Some((
            message.id.clone(),
            ServerData::read(&message.server_message_data),
        ));
        if !mem::replace(&mut self.in_transaction, true) {
            actions.push(Action::BeginTransaction(BeginTransaction {}));
        }
        actions.push(add_messages(&self.stamp.task_id, vec![message]));
    }

    /// Ends the open message, so the next delta adds a message of its own; a reasoning message
    /// gets its duration, which the client shows in place of "Thinking".
    fn close(&mut self) -> Vec<Action> {
        let Some(OpenMessage {
            id,
            kind: OpenKind::Reasoning { started_at },
        }) = self.open.take()
        else {
            return Vec::new();
        };
        let elapsed = self.stamp.clock.instant().duration_since(started_at);
        let kind = Kind::AgentReasoning(api::message::AgentReasoning {
            reasoning: String::new(),
            finished_duration: prost_types::Duration::try_from(elapsed).ok(),
        });
        vec![Action::UpdateTaskMessage(UpdateTaskMessage {
            task_id: self.stamp.task_id.clone(),
            message: Some(self.stamp.patch(&id, kind)),
            mask: Some(mask(REASONING_DURATION_PATH)),
        })]
    }

    fn append(&self, id: &str, kind: Kind, path: &str) -> Action {
        Action::AppendToMessageContent(AppendToMessageContent {
            task_id: self.stamp.task_id.clone(),
            message: Some(self.stamp.patch(id, kind)),
            mask: Some(mask(path)),
        })
    }
}

fn mask(path: &str) -> FieldMask {
    FieldMask {
        paths: vec![path.to_owned()],
    }
}
