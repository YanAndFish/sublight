use ai::api_keys::{
    CustomEndpointDefinition, CustomEndpointDefinitions, CustomEndpointId, CustomEndpointModel,
    CustomEndpointSchema,
};
use settings::Setting as _;
use warpui_extras::user_preferences::toml_backed::TomlBackedUserPreferences;

use crate::settings::CustomEndpoints;

#[test]
fn a_context_window_reaches_the_settings_file_only_when_set_and_reads_back() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("settings.toml");
    let (preferences, _) = TomlBackedUserPreferences::new(path.clone());
    let model = |name: &str, context_window| CustomEndpointModel {
        name: name.to_owned(),
        alias: None,
        config_key: format!("config-{name}"),
        context_window,
    };
    let mut definitions = CustomEndpointDefinitions::default();
    definitions
        .insert(
            CustomEndpointId::parse("endpoint").expect("a valid id"),
            CustomEndpointDefinition {
                name: "Endpoint".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                schema: CustomEndpointSchema::default(),
                models: vec![model("set", Some(400_000)), model("unset", None)],
            },
        )
        .expect("the definition is valid");

    CustomEndpoints::write_to_preferences(&definitions, &preferences)
        .expect("the setting is written");

    let file = std::fs::read_to_string(&path).expect("the settings file exists");
    assert_eq!(file.matches("context_window").count(), 1, "{file}");
    assert!(file.contains("context_window = 400000"), "{file}");
    assert_eq!(
        CustomEndpoints::read_from_preferences(&preferences),
        Some(definitions)
    );
}
