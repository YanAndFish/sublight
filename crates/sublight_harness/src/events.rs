//! Builds the response events. Each event carries one action, so an action the client rejects
//! never takes later actions down with it.

use std::sync::Arc;
use std::time::SystemTime;

use api::client_action::{
    Action, AddMessagesToTask, AppendToMessageContent, CreateTask, UpdateTaskMessage,
};
use api::message::Message as Kind;
use api::response_event::stream_finished::{self, Reason, chat_gpt_subscription_error};
use api::response_event::{ClientActions, StreamFinished, StreamInit, Type};
use prost_types::FieldMask;
use warp_multi_agent_api as api;

use crate::cards::{Card, CardAction};
use crate::chat_completions::client::Delta;
use crate::chat_completions::wire::Usage;
use crate::turn::NewInput;
use crate::{Clock, IdSource};

const OUTPUT_TEXT_PATH: &str = "agent_output.text";
const REASONING_TEXT_PATH: &str = "agent_reasoning.reasoning";
const REASONING_DURATION_PATH: &str = "agent_reasoning.finished_duration";

pub(crate) enum Finish {
    Done,
    Card(Card),
    ContextWindowExceeded,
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

pub(crate) fn finished(
    finish: Finish,
    token_usage: Vec<stream_finished::TokenUsage>,
) -> api::ResponseEvent {
    let reason = match finish {
        Finish::Done => Reason::Done(stream_finished::Done {}),
        Finish::Card(card) => Reason::ChatgptSubscriptionError(card_proto(card)),
        Finish::ContextWindowExceeded => {
            Reason::ContextWindowExceeded(stream_finished::ContextWindowExceeded {})
        }
    };
    event(Type::Finished(StreamFinished {
        reason: Some(reason),
        token_usage,
        ..Default::default()
    }))
}

pub(crate) fn token_usage(model: &str, usage: Usage) -> stream_finished::TokenUsage {
    let saturate = |count: u64| u32::try_from(count).unwrap_or(u32::MAX);
    stream_finished::TokenUsage {
        model_id: model.to_owned(),
        total_input: saturate(usage.input),
        output: saturate(usage.output),
        input_cache_read: saturate(usage.cached_input),
        ..Default::default()
    }
}

fn card_proto(card: Card) -> stream_finished::ChatGptSubscriptionError {
    use chat_gpt_subscription_error::action::{Kind as ActionKind, OpenUrl, Retry};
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

/// The messages that record the new inputs, each sharing the request's input context.
pub(crate) fn written_back(
    items: Vec<NewInput>,
    context: Option<Box<api::InputContext>>,
    stamp: &Stamp,
) -> Vec<api::Message> {
    items
        .into_iter()
        .map(|item| match item {
            NewInput::UserQuery(query) => stamp.message(Kind::UserQuery(api::message::UserQuery {
                query: query.query,
                context: context.as_deref().cloned(),
                referenced_attachments: query.referenced_attachments,
                mode: query.mode,
                intended_agent: query.intended_agent,
                origin: query.origin,
                author: query.author,
                source_message: query.source_message,
            })),
        })
        .collect()
}

/// Turns streamed deltas into messages: the first delta of a run of text or reasoning adds a
/// message, the rest append to it.
pub(crate) struct OutputWriter {
    stamp: Stamp,
    open: Option<OpenMessage>,
    wrote_output: bool,
}

struct OpenMessage {
    id: String,
    kind: OpenKind,
}

enum OpenKind {
    Text,
    Reasoning { started_at: SystemTime },
}

impl OutputWriter {
    pub(crate) fn new(stamp: Stamp) -> Self {
        Self {
            stamp,
            open: None,
            wrote_output: false,
        }
    }

    pub(crate) fn wrote_output(&self) -> bool {
        self.wrote_output
    }

    pub(crate) fn write(&mut self, delta: Delta) -> Vec<Action> {
        self.wrote_output = true;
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
                actions.push(add_messages(&self.stamp.task_id, vec![message]));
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
                message.server_message_data =
                    serde_json::json!({ "reasoning_field": field.as_str() }).to_string();
                self.open = Some(OpenMessage {
                    id: message.id.clone(),
                    kind: OpenKind::Reasoning {
                        started_at: self.stamp.clock.now(),
                    },
                });
                actions.push(add_messages(&self.stamp.task_id, vec![message]));
                actions
            }
        }
    }

    /// Ends the open message; a reasoning message gets its duration, which the client shows
    /// in place of "Thinking".
    pub(crate) fn close(&mut self) -> Vec<Action> {
        let Some(OpenMessage {
            id,
            kind: OpenKind::Reasoning { started_at },
        }) = self.open.take()
        else {
            return Vec::new();
        };
        let elapsed = self
            .stamp
            .clock
            .now()
            .duration_since(started_at)
            .unwrap_or_default();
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
