use warp_core::offline::override_offline;
use warp_server_auth::auth_state::AuthStateProvider;
use warpui::App;

use super::{ToolPanelAvailability, ToolPanelView};
use crate::test_util::settings::initialize_settings_for_tests;
use crate::workspaces::user_workspaces::UserWorkspaces;

#[test]
fn offline_the_conversation_list_opens_without_signing_in() {
    App::test((), |mut app| async move {
        initialize_settings_for_tests(&mut app);
        app.add_singleton_model(|_| AuthStateProvider::new_logged_out_for_test());
        app.add_singleton_model(UserWorkspaces::default_mock);
        let availability =
            |app: &App| app.read(|ctx| ToolPanelView::ConversationListView.availability(ctx));

        {
            let _online = override_offline(false);
            assert_eq!(availability(&app), ToolPanelAvailability::RequiresAccount);
        }
        let _offline = override_offline(true);
        assert_eq!(availability(&app), ToolPanelAvailability::Available);
    });
}
