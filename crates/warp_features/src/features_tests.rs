use super::*;

#[test]
#[ignore = "CORE-3768 - need to clean up PREVIEW_FLAGS, but this is a temporary fix for the cluttered changelog"]
fn test_all_preview_flags_have_a_description() {
    for flag in PREVIEW_FLAGS {
        assert!(
            flag.flag_description()
                .is_some_and(|description| !description.is_empty()),
            "Missing description for preview-enabled flag {flag:?}"
        );
    }
}

#[test]
fn local_child_harnesses_are_local_only_by_default() {
    assert!(LOCAL_FLAGS.contains(&FeatureFlag::LocalClaudeCodexChildHarnesses));
    assert!(!DEBUG_FLAGS.contains(&FeatureFlag::LocalClaudeCodexChildHarnesses));
    assert!(!DOGFOOD_FLAGS.contains(&FeatureFlag::LocalClaudeCodexChildHarnesses));
}

/// Restores the process-wide forced-off and user-preference state of `0` when dropped, so the
/// test below leaves nothing behind for other tests in the same process.
struct RestoreGlobalFlagState(FeatureFlag);

impl Drop for RestoreGlobalFlagState {
    fn drop(&mut self) {
        FORCED_OFF[self.0 as usize].store(false, Ordering::Relaxed);
        USER_PREFERENCE_MAP[self.0 as usize]
            .0
            .store(TriState::Unset as u8, Ordering::Relaxed);
    }
}

#[test]
fn forced_off_flags_ignore_user_preferences_but_not_test_overrides() {
    // A flag no other test in this crate reads.
    let flag = FeatureFlag::OzLaunchModal;
    let _restore = RestoreGlobalFlagState(flag);
    FeatureFlag::force_disable(&[flag]);
    flag.set_user_preference(true);
    assert!(!flag.is_enabled());

    let _override = flag.override_enabled(true);
    assert!(flag.is_enabled());
}
