//! What opens in place of a cloud agent pane while cloud mode is off: a terminal pane. A cloud pane
//! has no shell, and its agent would never start.

use warp_features::FeatureFlag;

use crate::app_state::{LeafContents, LeafSnapshot, TerminalPaneSnapshot};
use crate::launch_configs::launch_config::{CommandTemplate, PaneMode};

/// The mode and start-up commands a templated pane opens with. The terminal that stands in for a
/// cloud pane gets none of its commands: they were not written to run on this machine.
pub(super) fn available_pane(
    pane_mode: PaneMode,
    commands: Vec<CommandTemplate>,
) -> (PaneMode, Vec<CommandTemplate>) {
    match pane_mode {
        PaneMode::Cloud if !FeatureFlag::CloudMode.is_enabled() => (PaneMode::Terminal, Vec::new()),
        PaneMode::Terminal | PaneMode::Agent | PaneMode::Cloud => (pane_mode, commands),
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
