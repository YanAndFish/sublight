//! Which engine answers an Agent conversation: the in-process harness calling the user's model
//! endpoint, or the external agent.

use serde::{Deserialize, Serialize};
use settings::{SupportedPlatforms, SyncToCloud};
use strum_macros::EnumIter;
use warpui::{AppContext, SingletonEntity as _};

use crate::ai::agent::conversation::{AIConversation, ConversationDriver};
use crate::ai::agent_sdk::driver::harness::acp::local::link::SessionLinks;
use crate::settings::{AISettings, AISettingsChangedEvent};

/// The engine that answers conversations no engine has answered yet.
#[derive(
    Default,
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    Copy,
    Clone,
    EnumIter,
    schemars::JsonSchema,
    settings_value::SettingsValue,
)]
#[schemars(
    description = "Which engine answers new agent conversations.",
    rename_all = "snake_case"
)]
pub enum AgentEngine {
    /// The model endpoint configured in settings, called directly (default).
    #[default]
    DirectModel,
    /// An external agent program that runs the conversation's turns.
    ExternalAgent,
}

settings::macros::implement_setting_for_enum!(
    AgentEngine,
    AISettings,
    SupportedPlatforms::DESKTOP,
    SyncToCloud::Never,
    surface: settings::SettingSurfaces::GUI,
    private: false,
    toml_path: "agents.engine",
    description: "Which engine answers new agent conversations: a configured model endpoint called directly, or an external agent.",
);

/// The engine that answers the next request of `conversation`, or of a new conversation when it
/// is `None`. A conversation stays with the engine that answered it; only one that no engine has
/// answered follows the setting.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the request entry points do not route by engine yet"
    )
)]
pub(in crate::ai) fn engine_for(
    conversation: Option<&AIConversation>,
    links: &SessionLinks,
    ctx: &AppContext,
) -> AgentEngine {
    let setting = AISettings::as_ref(ctx).agent_engine;
    let Some(conversation) = conversation else {
        return setting;
    };
    if conversation.driver() == ConversationDriver::ExternalHarness {
        return AgentEngine::ExternalAgent;
    }
    // The external agent also gives a conversation a token, before its link exists, so only the
    // harness's mark pins a conversation to the harness.
    if conversation
        .server_conversation_token()
        .is_some_and(|token| sublight_harness::is_harness_conversation(token.as_str()))
    {
        return AgentEngine::DirectModel;
    }
    if links.has_link(conversation.id()) {
        return AgentEngine::ExternalAgent;
    }
    setting
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
