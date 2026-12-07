use serde_json::json;
use settings::Setting as _;
use warp_multi_agent_api::ResponseEvent;
use warp_multi_agent_api::response_event::{self, StreamInit};
use warpui::{App, TypedActionView as _, ViewHandle};

use super::*;
use crate::ai::active_agent_views_model::ActiveAgentViewsModel;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::agent_sdk::driver::harness::acp::local::options::SessionOptions;
use crate::ai::blocklist::agent_view::AgentViewEntryOrigin;
use crate::ai::blocklist::hooks::test_utils::controller_harness;
use crate::ai::native_harness::engine::AgentEngine;
use crate::terminal::TerminalView;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

fn enter_agent_view(
    app: &mut App,
    pane: &ViewHandle<TerminalView>,
) -> (AIConversationId, Vec<ViewHandle<ProfileModelSelector>>) {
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
    let conversation_id = app.read(|ctx| {
        BlocklistAIHistoryModel::as_ref(ctx)
            .active_conversation_id(surface)
            .expect("entering the agent view activates a conversation")
    });
    let selectors = app
        .read(|ctx| ctx.views_of_type::<ProfileModelSelector>(pane.window_id(ctx)))
        .expect("the pane's window");
    (conversation_id, selectors)
}

fn announce_model_options(app: &mut App, conversation_id: AIConversationId) {
    let announced = SessionOptions::parse(&json!([{
        "id": "model", "name": "Model", "category": "model", "type": "select",
        "currentValue": "provider/model-a",
        "options": [{"value": "provider/model-a", "name": "provider/Model A"}]
    }]))
    .expect("the announcement parses");
    app.update(|ctx| {
        LocalAgentOptions::store(ctx).update(ctx, |store, ctx| {
            store.change(ctx, |state| state.announce(conversation_id, announced));
        });
    });
}

fn stream_init(token: &str) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Init(StreamInit {
            request_id: "req-1".to_owned(),
            conversation_id: token.to_owned(),
            run_id: String::new(),
        })),
    }
}

#[test]
fn an_open_model_menu_closes_when_the_engine_stops_listing_the_external_agents_models() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let pane = add_window_with_terminal(&mut app, None);
        let (_, selectors) = enter_agent_view(&mut app, &pane);
        announce_model_options(&mut app, AIConversationId::new());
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

#[test]
fn an_open_model_menu_closes_and_refreshes_when_a_second_stream_init_pins_the_conversation() {
    App::test((), |mut app| async move {
        let harness = controller_harness(&mut app);
        set_engine(&mut app, AgentEngine::DirectModel);
        let (conversation_id, selectors) = enter_agent_view(&mut app, &harness.terminal);
        announce_model_options(&mut app, conversation_id);
        let selector = selectors.first().expect("a model selector");

        let stream = harness.mock_request(&mut app, conversation_id);
        stream.update(&mut app, |stream, ctx| {
            stream.emit_response_event_for_test(stream_init("opening-token"), ctx);
        });

        set_engine(&mut app, AgentEngine::ExternalAgent);
        selector.update(&mut app, |selector, ctx| {
            assert!(selector.shows_local_agent_models(ctx));
            assert_eq!(
                selector.local_agent_model_label(ctx).as_deref(),
                Some("provider/Model A")
            );
            assert_eq!(selector.model_menu_names(ctx), ["provider/Model A"]);
            selector.handle_action(&ProfileModelSelectorAction::ToggleModelMenu, ctx);
            assert!(selector.is_open());
        });

        stream.update(&mut app, |stream, ctx| {
            stream.emit_response_event_for_test(stream_init("native-harness:pinned"), ctx);
        });

        selector.read(&app, |selector, ctx| {
            assert!(!selector.is_open());
            assert!(!selector.shows_local_agent_models(ctx));
            assert_eq!(selector.local_agent_model_label(ctx), None);
            assert!(
                !selector
                    .model_menu_names(ctx)
                    .contains(&"provider/Model A".to_owned())
            );
        });
    });
}
