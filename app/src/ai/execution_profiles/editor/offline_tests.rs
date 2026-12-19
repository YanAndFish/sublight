//! The profile editor offline leaves out the rows it cannot offer and describes the rest as the
//! harness applies them.

use std::collections::HashMap;

use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::platform::WindowStyle;
use warpui::{App, EntityId, SingletonEntity as _, TypedActionView as _, ViewHandle};

use super::ui_helpers::{render_models_section, render_permissions_section};
use super::{ExecutionProfileEditorView, ExecutionProfileEditorViewAction};
use crate::ai::blocklist::BlocklistAIPermissions;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::execution_profiles::{
    ActionPermission, AskUserQuestionPermission, WriteToPtyPermission,
};
use crate::ai::llms::{
    AvailableLLMs, LLMContextWindow, LLMInfo, LLMPreferences, LLMProvider, LLMUsageMetadata,
    ModelsByFeature,
};
use crate::settings::AISettings;
use crate::workspace::view::tests::initialize_app;
use crate::workspaces::user_workspaces::TeamlessScopeForTest;
use crate::{Appearance, offline_ui};

const HIDDEN_ROWS: &[&str] = &[
    "Full terminal use model",
    "Context window",
    "Run orchestrated agents",
    "MCP",
    "Call web tools",
    "Plan auto-sync",
];

const KEPT_ROWS: &[&str] = &[
    "Base model",
    "Apply code diffs",
    "Read files",
    "Execute commands",
    "Interact with running commands",
    "Ask questions",
];

/// A base model whose context window the editor offers to resize.
fn model_with_configurable_context_window() -> LLMInfo {
    LLMInfo {
        display_name: "test model".to_string(),
        base_model_name: "test model".to_string(),
        id: "test-model".into(),
        reasoning_level: None,
        usage_metadata: LLMUsageMetadata {
            request_multiplier: 1,
            credit_multiplier: None,
        },
        description: None,
        disable_reason: None,
        vision_supported: false,
        spec: None,
        provider: LLMProvider::Anthropic,
        host_configs: HashMap::new(),
        discount_percentage: None,
        context_window: LLMContextWindow {
            is_configurable: true,
            min: 200_000,
            max: 1_000_000,
            default_max: 272_000,
        },
    }
}

fn initialize_app_with_a_model(app: &mut App) {
    initialize_app(app);
    LLMPreferences::handle(app).update(app, |preferences, ctx| {
        let model = model_with_configurable_context_window();
        preferences.update_feature_model_choices(
            Ok(ModelsByFeature {
                agent_mode: AvailableLLMs::new(model.id.clone(), [model], None)
                    .expect("one model makes a list"),
                ..Default::default()
            }),
            ctx,
        );
    });
}

/// Opens the editor on the default profile.
fn open_editor(app: &mut App) -> ViewHandle<ExecutionProfileEditorView> {
    let profile_id = app.read(|ctx| {
        AIExecutionProfilesModel::as_ref(ctx)
            .default_profile(ctx)
            .id()
            .clone()
    });
    app.add_window(WindowStyle::NotStealFocus, |ctx| {
        ExecutionProfileEditorView::new(profile_id, ctx)
    })
    .1
}

fn add_editor(app: &mut App) -> ViewHandle<ExecutionProfileEditorView> {
    initialize_app_with_a_model(app);
    open_editor(app)
}

/// The text of the editor's models and permissions sections.
fn sections_text(app: &App, editor: &ViewHandle<ExecutionProfileEditorView>) -> String {
    editor.read(app, |view, ctx| {
        let appearance = Appearance::as_ref(ctx);
        let profile = BlocklistAIPermissions::as_ref(ctx).permissions_profile_for_id(
            view.profile_id(),
            &view.team_context(ctx),
            ctx,
        );
        [
            render_models_section(appearance, view, ctx),
            render_permissions_section(appearance, view, &profile, ctx),
        ]
        .iter()
        .filter_map(|section| section.debug_text_content())
        .collect::<Vec<_>>()
        .join("\n")
    })
}

fn set_read_files(
    app: &mut App,
    editor: &ViewHandle<ExecutionProfileEditorView>,
    permission: ActionPermission,
) {
    editor.update(app, |editor, ctx| {
        editor.handle_action(
            &ExecutionProfileEditorViewAction::SetReadFiles { permission },
            ctx,
        );
    });
}

#[test]
fn offline_the_editor_leaves_out_the_rows_it_cannot_offer() {
    App::test((), |mut app| async move {
        let _web_tools = FeatureFlag::WebSearchUI.override_enabled(true);
        let _offline = override_offline(true);
        let editor = add_editor(&mut app);

        let text = sections_text(&app, &editor);
        for row in HIDDEN_ROWS {
            assert!(!text.contains(row), "{row} is shown offline:\n{text}");
        }
        for row in KEPT_ROWS {
            assert!(text.contains(row), "{row} is missing offline:\n{text}");
        }
    })
}

#[test]
fn online_the_editor_shows_every_row() {
    App::test((), |mut app| async move {
        let _web_tools = FeatureFlag::WebSearchUI.override_enabled(true);
        let _online = override_offline(false);
        let editor = add_editor(&mut app);

        let text = sections_text(&app, &editor);
        for row in HIDDEN_ROWS.iter().chain(KEPT_ROWS) {
            assert!(text.contains(row), "{row} is missing online:\n{text}");
        }
    })
}

#[test]
fn offline_agent_decides_for_reads_describes_the_workspace_rule() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let editor = add_editor(&mut app);
        set_read_files(&mut app, &editor, ActionPermission::AgentDecides);

        let text = sections_text(&app, &editor);
        assert!(text.contains("session's workspace"), "{text}");

        set_read_files(&mut app, &editor, ActionPermission::AlwaysAsk);
        assert!(!sections_text(&app, &editor).contains("session's workspace"));
    })
}

#[test]
fn online_agent_decides_for_reads_keeps_its_description() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let editor = add_editor(&mut app);
        set_read_files(&mut app, &editor, ActionPermission::AgentDecides);

        assert!(!sections_text(&app, &editor).contains("session's workspace"));
    })
}

fn apply(
    app: &mut App,
    editor: &ViewHandle<ExecutionProfileEditorView>,
    action: ExecutionProfileEditorViewAction,
) {
    editor.update(app, |editor, ctx| editor.handle_action(&action, ctx));
}

/// The permission the client checks before the agent writes into a running command in any pane.
fn write_check(app: &App) -> WriteToPtyPermission {
    app.read(|ctx| {
        BlocklistAIPermissions::as_ref(ctx).get_write_to_pty_setting(
            Some(EntityId::new()),
            &TeamlessScopeForTest,
            ctx,
        )
    })
}

/// Offline the harness's subagent writes into running commands, and the client asks this row's
/// permission before each write, so the row offers its choices and a choice there is what the
/// check reads.
#[test]
fn offline_the_running_commands_row_sets_what_the_client_checks_before_a_write() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let editor = add_editor(&mut app);
        assert!(
            editor.read(&app, |editor, ctx| {
                AISettings::as_ref(ctx)
                    .is_write_to_pty_permissions_editable(&editor.team_context(ctx), ctx)
            }),
            "the row's choices can be picked"
        );
        assert_eq!(write_check(&app), WriteToPtyPermission::AlwaysAsk);

        apply(
            &mut app,
            &editor,
            ExecutionProfileEditorViewAction::SetWriteToPty {
                permission: WriteToPtyPermission::AlwaysAllow,
            },
        );

        assert_eq!(write_check(&app), WriteToPtyPermission::AlwaysAllow);
    })
}

fn leave_commands_and_diffs_to_the_agent(
    app: &mut App,
    editor: &ViewHandle<ExecutionProfileEditorView>,
) {
    let permission = ActionPermission::AgentDecides;
    apply(
        app,
        editor,
        ExecutionProfileEditorViewAction::SetExecuteCommands { permission },
    );
    apply(
        app,
        editor,
        ExecutionProfileEditorViewAction::SetApplyCodeDiffs { permission },
    );
}

#[test]
fn offline_agent_decides_for_commands_and_diffs_describes_the_rule() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let editor = add_editor(&mut app);
        leave_commands_and_diffs_to_the_agent(&mut app, &editor);

        let text = sections_text(&app, &editor);
        assert!(text.contains("matches the command allowlist"), "{text}");
        assert!(text.contains("waits for your review"), "{text}");
        assert!(
            !text.contains(ActionPermission::AgentDecides.description()),
            "{text}"
        );
    })
}

#[test]
fn online_agent_decides_for_commands_and_diffs_keeps_its_description() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let editor = add_editor(&mut app);
        leave_commands_and_diffs_to_the_agent(&mut app, &editor);

        let text = sections_text(&app, &editor);
        assert!(
            text.contains(ActionPermission::AgentDecides.description()),
            "{text}"
        );
        assert!(!text.contains("matches the command allowlist"), "{text}");
        assert!(!text.contains("waits for your review"), "{text}");
    })
}

#[test]
fn offline_the_base_model_is_described_as_taking_every_request() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let editor = add_editor(&mut app);

        let text = sections_text(&app, &editor);
        assert!(text.contains("sends every request to this model"), "{text}");
        assert!(!text.contains("invokes other models"), "{text}");
    })
}

#[test]
fn online_the_base_model_keeps_its_description() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let editor = add_editor(&mut app);

        let text = sections_text(&app, &editor);
        assert!(text.contains("invokes other models"), "{text}");
        assert!(
            !text.contains("sends every request to this model"),
            "{text}"
        );
    })
}

/// Stores `permission` as the default profile's, as a settings file holding it does.
fn store_ask_question(app: &mut App, permission: AskUserQuestionPermission) {
    AIExecutionProfilesModel::handle(app).update(app, |profiles, ctx| {
        let profile_id = profiles.default_profile_id();
        profiles.set_ask_user_question(&profile_id, permission, ctx);
    });
}

fn stored_ask_question(app: &App) -> AskUserQuestionPermission {
    app.read(|ctx| {
        AIExecutionProfilesModel::as_ref(ctx)
            .default_profile(ctx)
            .data()
            .ask_user_question
    })
}

fn shown_ask_question(
    app: &App,
    editor: &ViewHandle<ExecutionProfileEditorView>,
) -> Option<ExecutionProfileEditorViewAction> {
    editor.read(app, |editor, ctx| {
        editor
            .ask_user_question_dropdown
            .as_ref(ctx)
            .selected_action()
    })
}

/// Whether the editor's ask-questions dropdown has a choice for `permission`. The dropdown tells
/// only by selecting it, so the selection is put back afterwards.
fn offers_ask_question(
    app: &mut App,
    editor: &ViewHandle<ExecutionProfileEditorView>,
    permission: AskUserQuestionPermission,
) -> bool {
    let choice = ExecutionProfileEditorViewAction::SetAskUserQuestion { permission };
    let dropdown = editor.read(app, |editor, _| editor.ask_user_question_dropdown.clone());
    dropdown.update(app, |dropdown, ctx| {
        let shown = dropdown.selected_action();
        dropdown.set_selected_by_action(choice.clone(), ctx);
        let offered = dropdown.selected_action() == Some(choice);
        match shown {
            Some(shown) => dropdown.set_selected_by_action(shown, ctx),
            None => dropdown.set_selected_to_none(ctx),
        }
        offered
    })
}

#[test]
fn offline_the_editor_shows_asking_unless_auto_approve_as_always_asking() {
    use AskUserQuestionPermission::{AlwaysAsk, AskExceptInAutoApprove, Never};

    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let editor = add_editor(&mut app);
        store_ask_question(&mut app, AskExceptInAutoApprove);

        assert_eq!(
            shown_ask_question(&app, &editor),
            Some(ExecutionProfileEditorViewAction::SetAskUserQuestion {
                permission: AlwaysAsk
            })
        );
        let text = sections_text(&app, &editor);
        assert!(
            text.contains(offline_ui::ask_question_description(AlwaysAsk)),
            "{text}"
        );
        assert!(!text.contains("auto-approve"), "{text}");
        assert_eq!(stored_ask_question(&app), AskExceptInAutoApprove);

        assert!(!offers_ask_question(
            &mut app,
            &editor,
            AskExceptInAutoApprove
        ));
        assert!(offers_ask_question(&mut app, &editor, Never));
        assert!(offers_ask_question(&mut app, &editor, AlwaysAsk));
    })
}

#[test]
fn online_the_editor_offers_and_shows_asking_unless_auto_approve() {
    use AskUserQuestionPermission::AskExceptInAutoApprove;

    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let editor = add_editor(&mut app);
        store_ask_question(&mut app, AskExceptInAutoApprove);

        assert_eq!(
            shown_ask_question(&app, &editor),
            Some(ExecutionProfileEditorViewAction::SetAskUserQuestion {
                permission: AskExceptInAutoApprove
            })
        );
        let text = sections_text(&app, &editor);
        assert!(
            text.contains(AskExceptInAutoApprove.description()),
            "{text}"
        );
        assert!(offers_ask_question(
            &mut app,
            &editor,
            AskExceptInAutoApprove
        ));
    })
}

#[test]
fn offline_the_editor_opened_on_asking_unless_auto_approve_shows_always_asking() {
    use AskUserQuestionPermission::{AlwaysAsk, AskExceptInAutoApprove};

    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        initialize_app_with_a_model(&mut app);
        store_ask_question(&mut app, AskExceptInAutoApprove);
        let editor = open_editor(&mut app);

        assert_eq!(
            shown_ask_question(&app, &editor),
            Some(ExecutionProfileEditorViewAction::SetAskUserQuestion {
                permission: AlwaysAsk
            })
        );
        assert_eq!(stored_ask_question(&app), AskExceptInAutoApprove);
    })
}

#[test]
fn online_the_editor_opened_on_asking_unless_auto_approve_shows_it() {
    use AskUserQuestionPermission::AskExceptInAutoApprove;

    App::test((), |mut app| async move {
        let _online = override_offline(false);
        initialize_app_with_a_model(&mut app);
        store_ask_question(&mut app, AskExceptInAutoApprove);
        let editor = open_editor(&mut app);

        assert_eq!(
            shown_ask_question(&app, &editor),
            Some(ExecutionProfileEditorViewAction::SetAskUserQuestion {
                permission: AskExceptInAutoApprove
            })
        );
    })
}
