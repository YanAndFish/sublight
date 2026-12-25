//! The state a terminal input is in while the user asks the agent about a block or a selection.
//!
//! Outside the agent view upstream locks the input to the shell with prompt autodetection off, and
//! with it on lets the classifier pick the mode from the typed text. Asking offline needs a third
//! state, agent mode with autodetection off, and no upstream transition ends it. One rule does: the
//! input goes on asking for as long as it holds something for the agent, be it typed text or
//! attached context that the agent answering the pane takes. Deleting the text is therefore an edit
//! while the block stays attached. Esc and Ctrl+C give up, whatever the input holds.

use input_classifier::InputType;
use warp_core::offline::is_offline;
use warp_features::FeatureFlag;
use warpui::{AppContext, EntityId, ModelHandle, SingletonEntity as _, ViewContext};

use super::Input;
use crate::ai::blocklist::{
    BlocklistAIContextModel, BlocklistAIInputModel, InputConfig, InputTypeAutoDetectionSource,
};
use crate::editor::Event as EditorEvent;
use crate::offline_ui::agent_takes_text_only;
use crate::settings::AISettings;

/// Unlocked because upstream refuses a locked agent input outside the agent view.
const ASKING: InputConfig = InputConfig {
    input_type: InputType::AI,
    is_locked: false,
};

/// Makes the input of the pane `terminal_view_id` ask where it is locked to the shell, so that
/// Enter sends the next prompt to the agent with what was attached.
pub(crate) fn start_asking(
    terminal_view_id: EntityId,
    input_model: &ModelHandle<BlocklistAIInputModel>,
    ctx: &mut AppContext,
) {
    if !is_offline()
        || agent_takes_text_only(Some(terminal_view_id), ctx)
        || input_model.as_ref(ctx).is_ai_input_enabled()
    {
        return;
    }
    input_model.update(ctx, |input_model, ctx| {
        input_model.set_input_config(
            ASKING,
            false,
            Some(InputTypeAutoDetectionSource::AskAi),
            ctx,
        );
    });
}

/// Whether the input of the pane `terminal_view_id`, now `current`, goes on asking when prompt
/// autodetection is turned on or off, instead of being reset to the shell.
pub(crate) fn outlasts_autodetection_toggle(
    current: InputConfig,
    terminal_view_id: EntityId,
    context_model: &ModelHandle<BlocklistAIContextModel>,
    app: &AppContext,
) -> bool {
    is_offline()
        && current == ASKING
        && holds_context_for_the_agent(terminal_view_id, context_model, app)
}

fn holds_context_for_the_agent(
    terminal_view_id: EntityId,
    context_model: &ModelHandle<BlocklistAIContextModel>,
    app: &AppContext,
) -> bool {
    let context = context_model.as_ref(app);
    !agent_takes_text_only(Some(terminal_view_id), app)
        && (!context.pending_context_block_ids().is_empty()
            || context.pending_context_selected_text().is_some()
            || context.has_locking_attachment())
}

impl Input {
    /// Returns the input to the shell once it stops asking. That is checked right away as well: a
    /// pane is restored in the input state it was saved in, but without what was attached.
    pub(super) fn observe_asking(&mut self, ctx: &mut ViewContext<Self>) {
        ctx.subscribe_to_view(&self.editor, |me, _, event, ctx| {
            if matches!(event, EditorEvent::CtrlC { .. }) && me.is_asking(ctx) {
                me.set_input_mode_terminal(false, ctx);
            } else {
                me.stop_asking_about_nothing(ctx);
            }
        });
        ctx.subscribe_to_model(&self.ai_context_model, |me, _, _, ctx| {
            me.stop_asking_about_nothing(ctx);
        });
        ctx.subscribe_to_model(&self.ai_input_model, |me, _, _, ctx| {
            me.stop_asking_about_nothing(ctx);
        });
        ctx.subscribe_to_model(&AISettings::handle(ctx), |me, _, _, ctx| {
            me.stop_asking_about_nothing(ctx);
        });
        self.stop_asking_about_nothing(ctx);
    }

    /// Whether the input is asking and holds something to ask.
    pub(super) fn keeps_asking(&self, app: &AppContext) -> bool {
        self.is_asking(app) && self.holds_something_to_ask(app)
    }

    fn stop_asking_about_nothing(&mut self, ctx: &mut ViewContext<Self>) {
        if self.is_asking(ctx) && !self.holds_something_to_ask(ctx) {
            self.set_input_mode_terminal(false, ctx);
        }
    }

    /// With autodetection on, an unlocked agent input is the classifier's to change.
    fn is_asking(&self, app: &AppContext) -> bool {
        is_offline()
            && FeatureFlag::AgentView.is_enabled()
            && self.ai_input_model.as_ref(app).input_config() == ASKING
            && !self.agent_view_controller.as_ref(app).is_active()
            && !AISettings::as_ref(app).is_nld_in_terminal_enabled(app)
    }

    fn holds_something_to_ask(&self, app: &AppContext) -> bool {
        !self.editor.as_ref(app).is_empty(app)
            || holds_context_for_the_agent(self.terminal_view_id, &self.ai_context_model, app)
    }
}
