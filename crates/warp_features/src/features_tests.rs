use std::thread;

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

/// Restores the process-wide state of `0` when dropped, so tests leave nothing behind for other
/// tests in the same process.
struct RestoreGlobalFlagState(FeatureFlag);

impl Drop for RestoreGlobalFlagState {
    fn drop(&mut self) {
        FLAG_STATES[self.0 as usize].store(false, Ordering::Relaxed);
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

#[test]
fn override_force_disable_true_disables_flag_and_restores_on_drop() {
    let flag = FeatureFlag::OpenWarpLaunchModal;
    let _restore = RestoreGlobalFlagState(flag);
    FLAG_STATES[flag as usize].store(true, Ordering::Relaxed);
    flag.set_user_preference(true);
    assert!(flag.is_enabled());

    {
        let _forced = FeatureFlag::override_force_disable(&[flag], true);
        assert!(!flag.is_enabled());

        let _enabled = flag.override_enabled(true);
        assert!(flag.is_enabled());
    }

    assert!(flag.is_enabled());
}

#[test]
fn override_force_disable_false_unforces_globally_forced_off_flag_on_current_thread_only() {
    let flag = FeatureFlag::OrchestrationLaunchModal;
    let _restore = RestoreGlobalFlagState(flag);
    FLAG_STATES[flag as usize].store(true, Ordering::Relaxed);
    FeatureFlag::force_disable(&[flag]);
    assert!(!flag.is_enabled());

    {
        let _unforced = FeatureFlag::override_force_disable(&[flag], false);
        assert!(flag.is_enabled());

        let other_thread_enabled = thread::spawn(move || flag.is_enabled()).join().unwrap();
        assert!(!other_thread_enabled);
    }

    assert!(!flag.is_enabled());
}

#[test]
fn nested_override_force_disable_restores_previous_state() {
    let flag = FeatureFlag::AgentCliLaunchModal;
    let _restore = RestoreGlobalFlagState(flag);
    FLAG_STATES[flag as usize].store(true, Ordering::Relaxed);
    assert!(flag.is_enabled());

    {
        let _outer = FeatureFlag::override_force_disable(&[flag], true);
        assert!(!flag.is_enabled());
        {
            let _inner = FeatureFlag::override_force_disable(&[flag], false);
            assert!(flag.is_enabled());
            {
                let _dup = FeatureFlag::override_force_disable(&[flag, flag], true);
                assert!(!flag.is_enabled());
            }
            assert!(flag.is_enabled());
        }
        assert!(!flag.is_enabled());
    }

    assert!(flag.is_enabled());
}
