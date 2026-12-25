//! The model the harness calls for the subagent that looks after a running command.

use warp_core::offline::is_offline;
use warpui::{AppContext, EntityId, SingletonEntity as _};

use super::engine::{AgentEngine, engine_for_conversation, engine_for_pane};
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::blocklist::BlocklistAIHistoryModel;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::llms::{LLMInfo, LLMPreferences};
use crate::offline_ui;
use crate::server::ids::ServerId;
use crate::workspaces::user_workspaces::TeamScope;

impl LLMPreferences {
    /// The model the user chose for the CLI agent if the harness can call it, or else the base
    /// model of the pane `terminal_view_id`, which the harness falls back to.
    pub(in crate::ai) fn harness_cli_agent_model<'a>(
        &'a self,
        team_uid: Option<ServerId>,
        app: &'a AppContext,
        terminal_view_id: Option<EntityId>,
    ) -> &'a LLMInfo {
        let profile = AIExecutionProfilesModel::as_ref(app).active_profile(terminal_view_id, app);
        profile
            .data()
            .cli_agent_model
            .as_ref()
            .filter(|chosen| offline_ui::harness_can_call(chosen, app))
            .and_then(|chosen| self.custom_llm_choices(app).find(|llm| llm.id == *chosen))
            .unwrap_or_else(|| {
                self.get_active_base_model_for_team_uid(team_uid, app, terminal_view_id)
            })
    }

    /// As [`Self::get_active_cli_agent_model`], for a request on `conversation_id`: the engine that
    /// answers the conversation decides, which need not be the one that answers the pane's next
    /// prompt.
    pub(in crate::ai) fn cli_agent_model_for_request<'a>(
        &'a self,
        conversation_id: AIConversationId,
        scope: &(impl TeamScope + ?Sized),
        app: &'a AppContext,
        terminal_view_id: EntityId,
    ) -> &'a LLMInfo {
        // Online the engine changes nothing, and a shared session builds its request while the
        // history model is being updated, when it cannot be read.
        if !is_offline() {
            return self.get_active_cli_agent_model(scope, app, Some(terminal_view_id));
        }
        let engine = BlocklistAIHistoryModel::as_ref(app)
            .conversation(&conversation_id)
            .map_or_else(
                || engine_for_pane(Some(terminal_view_id), app),
                |conversation| engine_for_conversation(conversation, app),
            );
        match engine {
            AgentEngine::DirectModel => {
                self.harness_cli_agent_model(scope.team_uid(), app, Some(terminal_view_id))
            }
            AgentEngine::ExternalAgent => {
                self.get_active_cli_agent_model(scope, app, Some(terminal_view_id))
            }
        }
    }
}
