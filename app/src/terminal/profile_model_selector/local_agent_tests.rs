use settings::Setting as _;
use warpui::{App, TypedActionView as _, ViewHandle};

use super::*;
use crate::ai::active_agent_views_model::ActiveAgentViewsModel;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::agent_sdk::driver::harness::acp::local::options::SessionOptions;
use crate::ai::blocklist::agent_view::AgentViewEntryOrigin;
use crate::ai::native_harness::engine::AgentEngine;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

/// A pane whose agent view shows a new conversation, with the external agent's models announced,
/// and the pane's model selectors.
fn pane_listing_the_external_agents_models(app: &mut App) -> Vec<ViewHandle<ProfileModelSelector>> {
    let pane = add_window_with_terminal(app, None);
    let (controller, session) = pane.read(app, |view, _| {
        (
            view.agent_view_controller().clone(),
            view.active_session().clone(),
        )
    });
    let surface = pane.id();
    ActiveAgentViewsModel::handle(&*app).update(app, |views, ctx| {
        views.register_agent_view_controller(&controller, &session, surface, ctx);
    });
    controller.update(app, |controller, ctx| {
        controller
            .try_enter_agent_view(None, AgentViewEntryOrigin::ConversationSelector, ctx)
            .expect("the agent view opens");
    });
    let announced = SessionOptions::parse(&serde_json::json!([{
        "id": "model", "name": "Model", "category": "model", "type": "select",
        "currentValue": "provider/model-a",
        "options": [{"value": "provider/model-a", "name": "provider/Model A"}]
    }]))
    .expect("the announcement parses");
    app.update(|ctx| {
        LocalAgentOptions::store(ctx).update(ctx, |store, ctx| {
            store.change(ctx, |state| {
                state.announce(AIConversationId::new(), announced)
            });
        });
    });
    app.read(|ctx| ctx.views_of_type::<ProfileModelSelector>(pane.window_id(ctx)))
        .expect("the pane's window")
}

#[test]
fn an_open_model_menu_closes_when_the_engine_stops_listing_the_external_agents_models() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let selectors = pane_listing_the_external_agents_models(&mut app);
        let selector = selectors.first().expect("a model selector");
        selector.update(&mut app, |selector, ctx| {
            assert_eq!(selector.model_menu_names(ctx), ["provider/Model A"]);
            selector.handle_action(&ProfileModelSelectorAction::ToggleModelMenu, ctx);
            assert!(selector.is_open());
        });

        set_engine(&mut app, AgentEngine::DirectModel);

        assert!(
            selector.read(&app, |selector, _| !selector.is_open()),
            "the direct engine lists its models in the inline selector"
        );
    });
}
