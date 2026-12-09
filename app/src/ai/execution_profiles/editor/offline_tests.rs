//! The profile editor offline leaves out the rows the local agent never reads.

use std::collections::HashMap;

use warp_core::features::FeatureFlag;
use warp_core::offline::override_offline;
use warpui::platform::WindowStyle;
use warpui::{App, SingletonEntity as _, TypedActionView as _, ViewHandle};

use super::ui_helpers::{render_models_section, render_permissions_section};
use super::{ExecutionProfileEditorView, ExecutionProfileEditorViewAction};
use crate::Appearance;
use crate::ai::blocklist::BlocklistAIPermissions;
use crate::ai::execution_profiles::ActionPermission;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::llms::{
    AvailableLLMs, LLMContextWindow, LLMInfo, LLMPreferences, LLMProvider, LLMUsageMetadata,
    ModelsByFeature,
};
use crate::workspace::view::tests::initialize_app;

const HIDDEN_ROWS: &[&str] = &[
    "Full terminal use model",
    "Context window",
    "Interact with running commands",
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

fn add_editor(app: &mut App) -> ViewHandle<ExecutionProfileEditorView> {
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
fn offline_the_editor_leaves_out_the_rows_the_local_agent_never_reads() {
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
