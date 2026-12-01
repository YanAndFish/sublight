use super::*;

#[test]
fn nothing_is_hidden_when_online() {
    assert!(!hides_settings_section(SettingsSection::Account));
    assert_eq!(
        visible_settings_section(SettingsSection::Account),
        SettingsSection::Account
    );
    assert!(is_binding_allowed("workspace:log_out"));
    assert!(!hides_toggle_setting("Enable settings sync"));
}

#[test]
fn fallback_section_is_never_hidden() {
    assert!(!HIDDEN_SETTINGS_SECTIONS.contains(&FALLBACK_SETTINGS_SECTION));
}
