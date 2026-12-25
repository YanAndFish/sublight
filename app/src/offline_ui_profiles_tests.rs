//! Execution profiles offline: the profile editor opens, what it changes is what the permission
//! checks read, and every pane runs under the default profile.

use ai_types::AIConversationId;
use cloud_object_models::ActionPermission;
use warp_core::offline::override_offline;
use warp_util::path::EscapeChar;
use warpui::platform::WindowStyle;
use warpui::{App, EntityId, SingletonEntity as _, TypedActionView as _, ViewHandle};

use crate::ai::blocklist::block::AIBlockEvent;
use crate::ai::blocklist::{BlocklistAIHistoryModel, BlocklistAIPermissions};
use crate::ai::execution_profiles::ExecutionProfileId;
use crate::ai::execution_profiles::editor::{
    ExecutionProfileEditorManager, ExecutionProfileEditorView, ExecutionProfileEditorViewAction,
};
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::workspace::Workspace;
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

fn start_conversation(app: &mut App, pane: EntityId) -> AIConversationId {
    BlocklistAIHistoryModel::handle(app).update(app, |history, ctx| {
        history.start_new_conversation(pane, false, false, false, ctx)
    })
}

/// Whether the command permission check lets the agent run `cargo build` in `conversation_id`, a
/// conversation of `pane`.
fn runs_without_asking(app: &App, conversation_id: AIConversationId, pane: EntityId) -> bool {
    app.read(|ctx| {
        BlocklistAIPermissions::as_ref(ctx)
            .can_autoexecute_command(
                &conversation_id,
                "cargo build",
                EscapeChar::Backslash,
                false,
                Some(true),
                Some(pane),
                &TeamlessScopeForTest,
                ctx,
            )
            .is_allowed()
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
        let pane = EntityId::new();
        let conversation_id = start_conversation(&mut app, pane);
        assert!(
            !runs_without_asking(&app, conversation_id, pane),
            "the default profile asks"
        );

        editor.update(&mut app, |editor, ctx| {
            editor.handle_action(
                &ExecutionProfileEditorViewAction::SetExecuteCommands {
                    permission: ActionPermission::AlwaysAllow,
                },
                ctx,
            );
        });

        assert!(runs_without_asking(&app, conversation_id, pane));
    })
}

/// Sets `pane` to a second profile that runs every command without asking, as restoring the pane
/// from a snapshot or copying it from a pane that holds such a profile does, and returns that
/// profile.
fn set_pane_to_a_profile_that_always_allows_commands(
    app: &mut App,
    pane: EntityId,
) -> ExecutionProfileId {
    AIExecutionProfilesModel::handle(app).update(app, |profiles, ctx| {
        let second = profiles
            .create_profile(ctx)
            .expect("a second profile is created");
        profiles.set_execute_commands(&second, &ActionPermission::AlwaysAllow, ctx);
        profiles.set_active_profile(pane, second.clone(), ctx);
        second
    })
}

#[test]
fn offline_a_pane_set_to_another_profile_is_checked_against_the_default_profile() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app(&mut app);
        let pane = EntityId::new();
        let conversation_id = start_conversation(&mut app, pane);
        set_pane_to_a_profile_that_always_allows_commands(&mut app, pane);

        assert!(
            !runs_without_asking(&app, conversation_id, pane),
            "the default profile asks"
        );
    })
}

#[test]
fn online_a_pane_set_to_another_profile_is_checked_against_it() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app(&mut app);
        let pane = EntityId::new();
        let conversation_id = start_conversation(&mut app, pane);
        set_pane_to_a_profile_that_always_allows_commands(&mut app, pane);

        assert!(runs_without_asking(&app, conversation_id, pane));
    })
}

/// Follows the "Manage command execution setting" link of a command card in the active pane of a
/// new workspace whose pane is set to a second profile. Returns the window, the default profile
/// and the second profile.
fn follow_the_command_card_link(
    app: &mut App,
) -> (
    ViewHandle<Workspace>,
    ExecutionProfileId,
    ExecutionProfileId,
) {
    initialize_app(app);
    app.add_singleton_model(|_| ExecutionProfileEditorManager::default());
    let workspace = mock_workspace(app);
    let terminal = workspace.read(app, |workspace, ctx| {
        workspace
            .active_tab_pane_group()
            .as_ref(ctx)
            .active_session_view(ctx)
            .expect("the workspace has a terminal pane")
    });
    let second = set_pane_to_a_profile_that_always_allows_commands(app, terminal.id());
    let block = terminal.update(app, |terminal, ctx| {
        terminal.insert_dummy_ai_block("query".to_owned(), "response".to_owned(), ctx)
    });
    block.update(app, |_, ctx| {
        ctx.emit(AIBlockEvent::OpenActiveAgentProfileEditor)
    });
    (workspace, default_profile_id(app), second)
}

fn has_editor_open(
    app: &App,
    workspace: &ViewHandle<Workspace>,
    profile_id: &ExecutionProfileId,
) -> bool {
    app.read(|ctx| {
        ExecutionProfileEditorManager::as_ref(ctx)
            .find_pane(workspace.window_id(ctx), profile_id)
            .is_some()
    })
}

#[test]
fn offline_the_command_card_link_opens_the_default_profile() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let (workspace, default, second) = follow_the_command_card_link(&mut app);

        assert!(has_editor_open(&app, &workspace, &default));
        assert!(!has_editor_open(&app, &workspace, &second));
    })
}

#[test]
fn online_the_command_card_link_opens_the_pane_s_profile() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let (workspace, default, second) = follow_the_command_card_link(&mut app);

        assert!(has_editor_open(&app, &workspace, &second));
        assert!(!has_editor_open(&app, &workspace, &default));
    })
}
