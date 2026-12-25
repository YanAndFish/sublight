//! What a conversation's history says of its context window when no response reported it.

use persistence::model::ConversationUsageMetadata;
use sublight_harness::{conversation_usage, endpoint, is_harness_conversation};
use warp_multi_agent_api as api;
use warpui::{AppContext, EntityId, SingletonEntity as _};

use super::context_window::context_window_limit_for_model;
use crate::ai::agent::conversation::AIConversation;
use crate::ai::execution_profiles::AIExecutionProfileAppExt as _;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::llms::LLMPreferences;
use crate::workspaces::user_workspaces::UserWorkspaces;

/// Makes the context window figures of `usage` those the harness would report of `history`, the
/// root task's messages after a change that no response reported, against the context `window` that
/// [`window_for_conversation`] gives. Without one the share of the window is unknown.
pub(crate) fn follow_history(
    usage: &mut ConversationUsageMetadata,
    history: &[api::Message],
    window: Option<u32>,
) {
    let reported = conversation_usage(
        history,
        window.unwrap_or(endpoint::DEFAULT_CONTEXT_WINDOW_TOKENS),
    );
    usage.context_window_usage = window.map_or(0.0, |_| reported.context_window_usage);
    usage.context_window_segments.clear();
    usage.was_summarized = reported.summarized;
}

/// The context window the harness would measure the next request of `conversation` against, in the
/// pane `terminal_surface_id`. `None` for a conversation the harness has not answered: its history
/// records no usage.
pub(crate) fn window_for_conversation(
    conversation: &AIConversation,
    terminal_surface_id: Option<EntityId>,
    app: &AppContext,
) -> Option<u32> {
    let token = conversation.server_conversation_token()?;
    if !is_harness_conversation(token.as_str()) {
        return None;
    }
    let model = &LLMPreferences::as_ref(app)
        .get_active_base_model_for_team_uid(None, app, terminal_surface_id)
        .id;
    let profile_limit = AIExecutionProfilesModel::as_ref(app)
        .active_profile(terminal_surface_id, app)
        .data()
        .context_window_limit_for_request(app);
    let includes_endpoints = UserWorkspaces::as_ref(app).is_byo_endpoint_enabled_for_any_team(app);
    let limit = context_window_limit_for_model(model, profile_limit, includes_endpoints, app);
    Some(
        limit
            .filter(|&limit| limit > 0)
            .unwrap_or(endpoint::DEFAULT_CONTEXT_WINDOW_TOKENS),
    )
}
