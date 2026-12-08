//! The execution profile editor offline: it opens, and what it changes is what the permission
//! checks read.

use warp_core::offline::override_offline;
use warp_util::path::EscapeChar;
use warpui::platform::WindowStyle;
use warpui::{App, EntityId, SingletonEntity as _, TypedActionView as _};

use crate::ai::blocklist::{BlocklistAIHistoryModel, BlocklistAIPermissions};
use crate::ai::execution_profiles::editor::{
    ExecutionProfileEditorManager, ExecutionProfileEditorView, ExecutionProfileEditorViewAction,
};
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::execution_profiles::{ActionPermission, ExecutionProfileId};
use crate::workspace::view::tests::{initialize_app, mock_workspace};
use crate::workspaces::user_workspaces::TeamlessScopeForTest;

fn default_profile_id(app: &App) -> ExecutionProfileId {
    app.read(|ctx| {
        AIExecutionProfilesModel::as_ref(ctx)
            .default_profile(ctx)
            .id()
            .clone()
    })
}

#[test]
fn offline_the_profile_editor_opens() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        app.add_singleton_model(|_| ExecutionProfileEditorManager::default());
        let workspace = mock_workspace(&mut app);
        let profile_id = default_profile_id(&app);

        workspace.update(&mut app, |workspace, ctx| {
            workspace.open_execution_profile_editor_pane(None, profile_id.clone(), ctx);
        });

        let window_id = app.read(|ctx| workspace.window_id(ctx));
        app.read(|ctx| {
            assert!(
                ExecutionProfileEditorManager::as_ref(ctx)
                    .find_pane(window_id, &profile_id)
                    .is_some()
            );
        });
    })
}

#[test]
fn offline_an_edit_in_the_profile_editor_reaches_the_command_permission_check() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let profile_id = default_profile_id(&app);
        let (_, editor) = app.add_window(WindowStyle::NotStealFocus, |ctx| {
            ExecutionProfileEditorView::new(profile_id, ctx)
        });
        let conversation_id =
            BlocklistAIHistoryModel::handle(&app).update(&mut app, |history, ctx| {
                history.start_new_conversation(EntityId::new(), false, false, false, ctx)
            });
        let runs_without_asking = |app: &App| {
            app.read(|ctx| {
                BlocklistAIPermissions::as_ref(ctx)
                    .can_autoexecute_command(
                        &conversation_id,
                        "cargo build",
                        EscapeChar::Backslash,
                        false,
                        Some(true),
                        None,
                        &TeamlessScopeForTest,
                        ctx,
                    )
                    .is_allowed()
            })
        };
        assert!(!runs_without_asking(&app), "the default profile asks");

        editor.update(&mut app, |editor, ctx| {
            editor.handle_action(
                &ExecutionProfileEditorViewAction::SetExecuteCommands {
                    permission: ActionPermission::AlwaysAllow,
                },
                ctx,
            );
        });

        assert!(runs_without_asking(&app));
    })
}
