//! The model chip of a pane whose prompts the local agent answers: it lists the models the agent
//! offers the pane's conversation, and a choice goes to the agent.

use warpui::{AppContext, SingletonEntity as _, ViewContext};

use super::{
    HARNESS_DEFAULT_MODEL_LABEL, MENU_WIDTH, ProfileModelSelector, ProfileModelSelectorAction,
};
use crate::ai::agent_sdk::driver::harness::acp::local::options::{
    LocalAgentOptions, OptionChoice, OptionMenu, model_menu,
};
use crate::ai::blocklist::{BlocklistAIHistoryEvent, BlocklistAIHistoryModel};
use crate::menu::{MenuItem, MenuItemFields, MenuVariant};
use crate::settings::{AISettings, AISettingsChangedEvent};
use crate::ui_components::icons::Icon;

/// The tallest the menu grows before it scrolls: an agent can offer a hundred models or more.
const MENU_MAX_HEIGHT: f32 = 360.;

impl ProfileModelSelector {
    /// Keeps the chip in step with the local agent's settings, the pane's active conversation and
    /// the engine that answers it.
    pub(super) fn observe_local_agent_options(ctx: &mut ViewContext<Self>) {
        let store = LocalAgentOptions::store(ctx);
        ctx.subscribe_to_model(&store, |me, _, _, ctx| me.refresh_state(ctx));
        ctx.subscribe_to_model(&AISettings::handle(ctx), |me, _, event, ctx| {
            if matches!(event, AISettingsChangedEvent::AgentEngine { .. }) {
                // Only the local agent's models are listed in this menu; the harness's are
                // listed in the inline model selector.
                if !me.shows_local_agent_models(ctx) {
                    me.set_model_menu_visibility(false, ctx);
                }
                me.refresh_state(ctx);
                ctx.notify();
            }
        });
        ctx.subscribe_to_model(
            &BlocklistAIHistoryModel::handle(ctx),
            |me, _, event, ctx| {
                let switched = matches!(
                    event,
                    BlocklistAIHistoryEvent::StartedNewConversation { .. }
                        | BlocklistAIHistoryEvent::SetActiveConversation { .. }
                        | BlocklistAIHistoryEvent::ClearedActiveConversation { .. }
                        | BlocklistAIHistoryEvent::AppendedExchange { .. }
                );
                if switched
                    && event.terminal_surface_id() == Some(me.terminal_view_id)
                    && !LocalAgentOptions::as_ref(ctx).state().is_empty()
                {
                    me.refresh_state(ctx);
                }
            },
        );
    }

    fn local_agent_menu(&self, ctx: &AppContext) -> Option<OptionMenu> {
        model_menu(self.terminal_view_id, ctx)
    }

    pub(super) fn shows_local_agent_models(&self, ctx: &AppContext) -> bool {
        self.local_agent_menu(ctx).is_some()
    }

    pub(super) fn local_agent_model_label(&self, ctx: &AppContext) -> Option<String> {
        let current = self.local_agent_menu(ctx)?.current;
        Some(current.map_or_else(
            || HARNESS_DEFAULT_MODEL_LABEL.to_owned(),
            |value| value.name,
        ))
    }

    /// Lists the local agent's models in the menu. Returns false, leaving the menu as it is, when
    /// the agent offers the pane's conversation none.
    pub(super) fn refresh_local_agent_model_menu(&mut self, ctx: &mut ViewContext<Self>) -> bool {
        let Some(menu) = self.local_agent_menu(ctx) else {
            return false;
        };
        let is_current = |value: &str| {
            menu.current
                .as_ref()
                .is_some_and(|current| current.value == value)
        };
        let items: Vec<_> = menu
            .values
            .iter()
            .map(|value| {
                let fields = MenuItemFields::new(value.name.clone()).with_on_select_action(
                    ProfileModelSelectorAction::SelectLocalAgentOption(OptionChoice {
                        category: menu.category.clone(),
                        value: value.clone(),
                    }),
                );
                MenuItem::Item(if is_current(&value.value) {
                    fields.with_icon(Icon::Check)
                } else {
                    fields.with_indent()
                })
            })
            .collect();
        let selected_index = menu
            .values
            .iter()
            .position(|value| is_current(&value.value))
            .unwrap_or(0);
        self.model_dropdown.update(ctx, |dropdown, ctx| {
            dropdown.set_width(MENU_WIDTH);
            dropdown.set_height(MENU_MAX_HEIGHT);
            dropdown.set_menu_variant(MenuVariant::scrollable());
            dropdown.set_items(items, ctx);
            dropdown.set_selected_by_index(selected_index, ctx);
            ctx.notify();
        });
        true
    }

    pub(super) fn select_local_agent_option(
        &mut self,
        choice: &OptionChoice,
        ctx: &mut ViewContext<Self>,
    ) {
        if let Some(conversation_id) =
            BlocklistAIHistoryModel::as_ref(ctx).active_conversation_id(self.terminal_view_id)
        {
            LocalAgentOptions::store(ctx).update(ctx, |store, ctx| {
                store.change(ctx, |state| state.choose(conversation_id, choice.clone()));
            });
        }
        self.set_model_menu_visibility(false, ctx);
    }

    /// The names the model menu lists, in order.
    #[cfg(test)]
    pub(crate) fn model_menu_names(&self, ctx: &AppContext) -> Vec<String> {
        self.model_dropdown
            .as_ref(ctx)
            .items()
            .iter()
            .filter_map(|item| match item {
                MenuItem::Item(fields) => Some(fields.label().to_owned()),
                MenuItem::Separator
                | MenuItem::ItemsRow { .. }
                | MenuItem::Submenu { .. }
                | MenuItem::Header { .. } => None,
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "local_agent_tests.rs"]
mod tests;
