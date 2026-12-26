use std::collections::HashMap;

use warp_core::offline::override_offline;

use super::*;
use crate::app_state::{AmbientAgentPaneSnapshot, LeafContents, LeafSnapshot, PaneNodeSnapshot};
use crate::tab_configs::{TabConfig, render_tab_config};

fn cloud_tab_config() -> PanesLayout {
    let config: TabConfig = toml::from_str(
        r#"
        name = "Cloud"

        [[panes]]
        id = "main"
        type = "cloud"
        "#,
    )
    .expect("the tab config parses");
    let (_, layout) = render_tab_config(&config, &HashMap::new(), None);
    PanesLayout::Template(layout)
}

fn cloud_pane_snapshot(task_id: Option<AmbientAgentTaskId>) -> PanesLayout {
    PanesLayout::Snapshot(Box::new(PaneNodeSnapshot::Leaf(LeafSnapshot {
        is_focused: true,
        custom_vertical_tabs_title: None,
        contents: LeafContents::AmbientAgent(AmbientAgentPaneSnapshot {
            uuid: Uuid::new_v4().as_bytes().to_vec(),
            task_id,
        }),
    })))
}

/// What the only pane of a pane group opened with `layout` is saved as, which is what it shows.
fn opened_pane(app: &mut App, layout: PanesLayout) -> LeafContents {
    let panes = mock_pane_group(
        app,
        MockOptions {
            layout,
            ..Default::default()
        },
    );
    panes.read(app, |panes, ctx| match panes.snapshot(ctx) {
        PaneNodeSnapshot::Leaf(leaf) => leaf.contents,
        PaneNodeSnapshot::Branch(_) => panic!("the layout has one pane"),
    })
}

/// Whether a pane saved as `contents` runs a shell. Viewers and loading screens are saved as
/// terminals too, but without an input mode.
fn is_a_shell(contents: LeafContents) -> bool {
    matches!(contents, LeafContents::Terminal(terminal) if terminal.input_config.is_some())
}

#[test]
fn offline_a_cloud_tab_config_opens_a_terminal() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);
        FeatureFlag::AgentView.set_enabled(true);
        FeatureFlag::CloudMode.set_enabled(true);
        for offline in [false, true] {
            let _mode = override_offline(offline);
            let opened = opened_pane(&mut app, cloud_tab_config());
            assert_eq!(is_a_shell(opened), offline);
        }
    });
}

#[test]
fn offline_a_saved_cloud_pane_is_restored_as_a_terminal() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);
        FeatureFlag::AgentView.set_enabled(true);
        FeatureFlag::CloudMode.set_enabled(true);
        let task_id = new_ambient_agent_task_id();
        AgentConversationsModel::handle(&app).update(&mut app, |model, _| {
            model.insert_task_for_test(ambient_agent_task_for_current_user(task_id));
        });
        for offline in [false, true] {
            let _mode = override_offline(offline);
            for task_id in [None, Some(task_id)] {
                let restored = opened_pane(&mut app, cloud_pane_snapshot(task_id));
                assert_eq!(is_a_shell(restored), offline, "task: {task_id:?}");
            }
        }
    });
}

/// Whether the only pane of a tab config with a pane of `pane_type` has commands waiting to run.
fn queues_commands(app: &mut App, pane_type: &str) -> bool {
    let config: TabConfig = toml::from_str(&format!(
        r#"
        name = "With commands"

        [[panes]]
        id = "main"
        type = "{pane_type}"
        commands = ["echo written-for-this-pane-type"]
        "#
    ))
    .expect("the tab config parses");
    let (_, layout) = render_tab_config(&config, &HashMap::new(), None);
    let panes = mock_pane_group(
        app,
        MockOptions {
            layout: PanesLayout::Template(layout),
            ..Default::default()
        },
    );
    panes.read(app, |panes, ctx| {
        panes.terminal_views(ctx)[0]
            .as_ref(ctx)
            .has_pending_command_or_awaiting_completion(ctx)
    })
}

/// A cloud pane has no local shell, so whoever wrote its commands did not mean them to run on this
/// machine. The terminal that stands in for it opens idle.
#[test]
fn offline_the_commands_of_a_cloud_pane_do_not_run_locally() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);
        FeatureFlag::AgentView.set_enabled(true);
        FeatureFlag::CloudMode.set_enabled(true);
        let _offline = override_offline(true);
        assert!(queues_commands(&mut app, "terminal"));
        assert!(!queues_commands(&mut app, "cloud"));
    });
}
