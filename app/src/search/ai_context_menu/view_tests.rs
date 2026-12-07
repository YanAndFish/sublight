use std::sync::Arc;

use settings::Setting as _;
use warp_core::offline::override_offline;
use warpui::App;
use warpui::platform::WindowStyle;

use super::*;
use crate::ai::native_harness::engine::AgentEngine;
use crate::settings::AISettings;
use crate::test_util::terminal::initialize_app_for_terminal_view;

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

#[test]
fn every_listed_category_keeps_one_hover_state_after_the_engine_adds_blocks() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_for_terminal_view(&mut app);
        set_engine(&mut app, AgentEngine::ExternalAgent);
        let (_, menu) = app.add_window(WindowStyle::NotStealFocus, AIContextMenu::new);

        set_engine(&mut app, AgentEngine::DirectModel);

        menu.read(&app, |menu, ctx| {
            let listed = menu.get_filtered_categories(ctx);
            assert!(
                listed.contains(&AIContextMenuCategory::Blocks),
                "{listed:?}"
            );
            for category in listed {
                assert!(
                    Arc::ptr_eq(
                        &menu.category_hover_state(category),
                        &menu.category_hover_state(category)
                    ),
                    "{category:?} gets a new hover state on every render"
                );
            }
        });
    });
}
