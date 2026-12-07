//! The settings the local agent offers for its sessions (model, reasoning effort, mode and others)
//! as it announces them, and the user's choices among them.
//!
//! The agent announces a session's settings, each time as the whole list, when it opens the
//! session, when it answers a change, and on its own (`config_option_update`). It keeps each
//! session's values itself, across its processes, and starts every new session from its own
//! defaults (see docs/fork/opencode-acp.md). So the app keeps no values of its own: a choice goes
//! to the conversation's running session, or waits for the conversation's next session when none
//! runs.

use std::collections::HashMap;
use std::sync::Arc;

use futures::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use futures::stream::TryStreamExt as _;
use parking_lot::Mutex;
use serde_json::Value;
use warpui::{AppContext, Entity, EntityId, ModelContext, ModelHandle, SingletonEntity};

use crate::ai::agent::conversation::AIConversationId;
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::native_harness::engine::{AgentEngine, engine_for_pane};

/// What a setting controls.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OptionCategory {
    Model,
    ThoughtLevel,
    Mode,
    /// A category this client does not know, as the agent names it.
    Other(String),
}

impl From<&str> for OptionCategory {
    fn from(category: &str) -> Self {
        match category {
            "model" => Self::Model,
            "thought_level" => Self::ThoughtLevel,
            "mode" => Self::Mode,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// A value a setting can take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionValue {
    pub value: String,
    /// The agent's name for the value.
    pub name: String,
}

/// A setting the agent offers for its session: a selection among values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionOption {
    /// Names the setting in `session/set_config_option`.
    pub id: String,
    pub category: Option<OptionCategory>,
    pub current: String,
    /// In the agent's order, groups flattened.
    pub values: Vec<OptionValue>,
}

impl SessionOption {
    /// The current value, with the agent's name for it when it lists it.
    pub fn current_value(&self) -> OptionValue {
        self.values
            .iter()
            .find(|value| value.value == self.current)
            .cloned()
            .unwrap_or_else(|| OptionValue {
                value: self.current.clone(),
                name: self.current.clone(),
            })
    }
}

/// The settings of an agent session, as the agent last announced them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SessionOptions(Vec<SessionOption>);

impl SessionOptions {
    /// Reads the `configOptions` of an agent message. A setting that is not a selection among
    /// values is left out.
    pub fn parse(config_options: &Value) -> Option<Self> {
        let options = config_options
            .as_array()?
            .iter()
            .filter_map(parse_option)
            .collect();
        Some(Self(options))
    }

    /// The settings an agent message announces: those of an answer that carries `configOptions`,
    /// or of a `config_option_update`.
    pub fn announced_in(message: &Value) -> Option<Self> {
        let config_options = match message.get("method").and_then(Value::as_str) {
            None => message.get("result")?.get("configOptions")?,
            Some("session/update") => {
                let update = message.get("params")?.get("update")?;
                if update.get("sessionUpdate")?.as_str()? != "config_option_update" {
                    return None;
                }
                update.get("configOptions")?
            }
            Some(_) => return None,
        };
        Self::parse(config_options)
    }

    pub fn get(&self, category: &OptionCategory) -> Option<&SessionOption> {
        self.0
            .iter()
            .find(|option| option.category.as_ref() == Some(category))
    }

    /// The setting `choice` is made in, when it offers the chosen value.
    pub fn offering(&self, choice: &OptionChoice) -> Option<&SessionOption> {
        self.get(&choice.category).filter(|option| {
            option
                .values
                .iter()
                .any(|value| value.value == choice.value.value)
        })
    }
}

fn parse_option(option: &Value) -> Option<SessionOption> {
    if option.get("type")?.as_str()? != "select" {
        return None;
    }
    let mut values = Vec::new();
    flatten_values(option.get("options")?.as_array()?, &mut values);
    Some(SessionOption {
        id: option.get("id")?.as_str()?.to_owned(),
        category: option
            .get("category")
            .and_then(Value::as_str)
            .map(OptionCategory::from),
        current: option.get("currentValue")?.as_str()?.to_owned(),
        values,
    })
}

/// Appends the values listed in `options`, and those of the groups among them, to `values`.
fn flatten_values(options: &[Value], values: &mut Vec<OptionValue>) {
    for option in options {
        if let Some(value) = option.get("value").and_then(Value::as_str) {
            let name = option.get("name").and_then(Value::as_str).unwrap_or(value);
            values.push(OptionValue {
                value: value.to_owned(),
                name: name.to_owned(),
            });
        } else if let Some(group) = option.get("options").and_then(Value::as_array) {
            flatten_values(group, values);
        }
    }
}

/// The settings the agent announced for its session, taken from its stdout as they pass.
pub(super) struct Announcements {
    pub latest: Arc<Mutex<Option<SessionOptions>>>,
    /// Every announcement, in order.
    pub received: async_channel::Receiver<SessionOptions>,
}

/// `agent_stdout` unchanged, with the settings it announces also put in [`Announcements`] before
/// the message that announces them is delivered.
pub(super) fn observe_announcements(
    agent_stdout: impl AsyncRead + Send + Unpin + 'static,
) -> (impl AsyncRead + Send + Unpin + 'static, Announcements) {
    let latest = Arc::<Mutex<Option<SessionOptions>>>::default();
    let (announced, received) = async_channel::unbounded();
    let observed = latest.clone();
    let stdout = BufReader::new(agent_stdout)
        .lines()
        .map_ok(move |line| {
            let options = line
                .contains("configOptions")
                .then(|| serde_json::from_str::<Value>(&line).ok())
                .flatten()
                .and_then(|message| SessionOptions::announced_in(&message));
            if let Some(options) = options {
                *observed.lock() = Some(options.clone());
                let _ = announced.try_send(options);
            }
            let mut bytes = line.into_bytes();
            bytes.push(b'\n');
            bytes
        })
        .into_async_read();
    (stdout, Announcements { latest, received })
}

/// A value the user chose for a setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionChoice {
    pub category: OptionCategory,
    pub value: OptionValue,
}

/// What a setting's chip offers for a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OptionMenu {
    pub category: OptionCategory,
    pub values: Vec<OptionValue>,
    /// `None` when the agent's default for a new session applies.
    pub current: Option<OptionValue>,
}

#[derive(Debug, Default)]
struct ConversationOptions {
    /// As the conversation's session last announced them in this run of the app.
    announced: Option<SessionOptions>,
    /// Whether the conversation's latest session started without an earlier one to continue,
    /// from the agent's defaults.
    fresh: bool,
    /// The user's choices the agent has neither applied nor turned down yet, one per category.
    chosen: Vec<OptionChoice>,
    /// Takes choices to the conversation's session; `None` while none runs.
    session: Option<async_channel::Sender<OptionChoice>>,
}

/// The local agent's settings for every conversation it served in this run of the app.
#[derive(Debug, Default)]
pub(crate) struct OptionsState {
    conversations: HashMap<AIConversationId, ConversationOptions>,
    /// The latest announcement of any session: what a conversation's first session will offer.
    /// Every pane runs the same agent.
    latest: Option<SessionOptions>,
}

impl OptionsState {
    /// The chip for `category` in `conversation_id`, or `None` when there is nothing to offer.
    /// `is_new` is whether the conversation has no turns yet.
    pub fn menu(
        &self,
        conversation_id: AIConversationId,
        is_new: bool,
        category: &OptionCategory,
    ) -> Option<OptionMenu> {
        let conversation = self.conversations.get(&conversation_id);
        let chosen = conversation
            .and_then(|conversation| {
                conversation
                    .chosen
                    .iter()
                    .find(|choice| choice.category == *category)
            })
            .map(|choice| choice.value.clone());
        match conversation.and_then(|conversation| conversation.announced.as_ref()) {
            Some(announced) => {
                let option = announced.get(category)?;
                Some(OptionMenu {
                    category: category.clone(),
                    values: option.values.clone(),
                    current: Some(chosen.unwrap_or_else(|| option.current_value())),
                })
            }
            // An earlier session's values are unknown until the agent reopens it.
            None if is_new || conversation.is_some_and(|conversation| conversation.fresh) => {
                let option = self.latest.as_ref()?.get(category)?;
                Some(OptionMenu {
                    category: category.clone(),
                    values: option.values.clone(),
                    current: chosen,
                })
            }
            None => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.latest.is_none() && self.conversations.is_empty()
    }

    /// Records `choice` and sends it to the conversation's session if one runs.
    pub fn choose(&mut self, conversation_id: AIConversationId, choice: OptionChoice) {
        let conversation = self.conversations.entry(conversation_id).or_default();
        conversation
            .chosen
            .retain(|chosen| chosen.category != choice.category);
        if let Some(session) = &conversation.session {
            let _ = session.try_send(choice.clone());
        }
        conversation.chosen.push(choice);
    }

    /// Hands the choices not yet settled to the conversation's new session, then every later
    /// one. `fresh` is whether the session starts without an earlier one to continue.
    pub fn start_session(
        &mut self,
        conversation_id: AIConversationId,
        fresh: bool,
        session: async_channel::Sender<OptionChoice>,
    ) {
        let conversation = self.conversations.entry(conversation_id).or_default();
        for choice in &conversation.chosen {
            let _ = session.try_send(choice.clone());
        }
        conversation.fresh = fresh;
        conversation.session = Some(session);
    }

    /// Keeps later choices until the conversation's next session.
    pub fn end_session(&mut self, conversation_id: AIConversationId) {
        if let Some(conversation) = self.conversations.get_mut(&conversation_id) {
            conversation.session = None;
        }
    }

    pub fn announce(&mut self, conversation_id: AIConversationId, options: SessionOptions) {
        self.conversations
            .entry(conversation_id)
            .or_default()
            .announced = Some(options.clone());
        self.latest = Some(options);
    }

    /// Drops `choice` once the agent has applied or turned it down.
    pub fn settle(&mut self, conversation_id: AIConversationId, choice: &OptionChoice) {
        if let Some(conversation) = self.conversations.get_mut(&conversation_id) {
            conversation.chosen.retain(|chosen| chosen != choice);
        }
    }

    pub fn forget(&mut self, conversation_id: AIConversationId) {
        self.conversations.remove(&conversation_id);
    }

    /// Whether the conversation has a choice the agent has neither applied nor turned down.
    #[cfg(test)]
    pub fn has_unsettled_choice(&self, conversation_id: AIConversationId) -> bool {
        self.conversations
            .get(&conversation_id)
            .is_some_and(|conversation| !conversation.chosen.is_empty())
    }
}

/// The app's one [`OptionsState`], shared by every pane.
#[derive(Default)]
pub(crate) struct LocalAgentOptions {
    state: OptionsState,
}

pub(crate) enum LocalAgentOptionsEvent {
    Changed,
}

impl Entity for LocalAgentOptions {
    type Event = LocalAgentOptionsEvent;
}

impl SingletonEntity for LocalAgentOptions {}

impl LocalAgentOptions {
    /// The app's store, registered by whichever of its writers and readers comes first.
    pub fn store(ctx: &mut AppContext) -> ModelHandle<Self> {
        if ctx.has_singleton_model::<Self>() {
            Self::handle(ctx)
        } else {
            ctx.add_singleton_model(|_| Self::default())
        }
    }

    pub fn state(&self) -> &OptionsState {
        &self.state
    }

    pub fn change(&mut self, ctx: &mut ModelContext<Self>, change: impl FnOnce(&mut OptionsState)) {
        change(&mut self.state);
        ctx.emit(LocalAgentOptionsEvent::Changed);
    }
}

/// What the model chip of the pane `terminal_view_id` offers for the pane's active conversation,
/// or `None` when the local agent offers it no model or does not answer it.
pub(crate) fn model_menu(terminal_view_id: EntityId, ctx: &AppContext) -> Option<OptionMenu> {
    if !ctx.has_singleton_model::<LocalAgentOptions>()
        || engine_for_pane(Some(terminal_view_id), ctx) == AgentEngine::DirectModel
    {
        return None;
    }
    let conversation =
        BlocklistAIHistoryModel::as_ref(ctx).active_conversation(terminal_view_id)?;
    LocalAgentOptions::as_ref(ctx).state.menu(
        conversation.id(),
        conversation.exchange_count() == 0,
        &OptionCategory::Model,
    )
}

#[cfg(test)]
#[path = "local_options_tests.rs"]
mod tests;
