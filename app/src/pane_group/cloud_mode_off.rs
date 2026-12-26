//! What opens in place of a cloud agent pane while cloud mode is off: a terminal pane. A cloud pane
//! has no shell, and its agent would never start.

use warp_features::FeatureFlag;

use crate::app_state::{LeafContents, LeafSnapshot, TerminalPaneSnapshot};
use crate::launch_configs::launch_config::PaneMode;

pub(super) fn available_pane_mode(pane_mode: PaneMode) -> PaneMode {
    match pane_mode {
        PaneMode::Cloud if !FeatureFlag::CloudMode.is_enabled() => PaneMode::Terminal,
        PaneMode::Terminal | PaneMode::Agent | PaneMode::Cloud => pane_mode,
    }
}

pub(super) fn available_leaf(mut leaf: LeafSnapshot) -> LeafSnapshot {
    if let LeafContents::AmbientAgent(cloud_pane) = &leaf.contents
        && !FeatureFlag::CloudMode.is_enabled()
    {
        leaf.contents = LeafContents::Terminal(TerminalPaneSnapshot {
            uuid: cloud_pane.uuid.clone(),
            cwd: None,
            shell_launch_data: None,
            is_active: leaf.is_focused,
            is_read_only: false,
            input_config: None,
            llm_model_override: None,
            active_profile_id: None,
            conversation_ids_to_restore: Vec::new(),
            active_conversation_id: None,
        });
    }
    leaf
}
