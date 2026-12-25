use settings::Setting as _;
use warpui_extras::user_preferences::toml_backed::TomlBackedUserPreferences;

use super::AutoCompactTokens;

#[test]
fn a_settings_file_without_the_count_loads_with_it_unset() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("settings.toml");
    std::fs::write(&path, "[agents]\nengine = \"external_agent\"\n")
        .expect("the settings file is written");

    let (preferences, error) = TomlBackedUserPreferences::new(path);

    assert!(error.is_none(), "{error:?}");
    let loaded = AutoCompactTokens::new(AutoCompactTokens::read_from_preferences(&preferences));
    assert_eq!(*loaded, None);
}

#[test]
fn a_count_is_stored_under_agents_reads_back_from_the_file_and_clearing_removes_it() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("settings.toml");
    let (preferences, _) = TomlBackedUserPreferences::new(path.clone());

    AutoCompactTokens::write_to_preferences(&Some(400_000), &preferences)
        .expect("the setting is written");

    let file = std::fs::read_to_string(&path).expect("the settings file exists");
    assert!(file.contains("[agents]"), "{file}");
    assert!(file.contains("auto_compact_tokens = 400000"), "{file}");
    let (reopened, error) = TomlBackedUserPreferences::new(path.clone());
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        AutoCompactTokens::read_from_preferences(&reopened),
        Some(Some(400_000))
    );

    AutoCompactTokens::clear_from_preferences(&reopened).expect("the setting is cleared");

    let file = std::fs::read_to_string(&path).expect("the settings file exists");
    assert!(!file.contains("auto_compact_tokens"), "{file}");
    assert_eq!(AutoCompactTokens::read_from_preferences(&reopened), None);
}
