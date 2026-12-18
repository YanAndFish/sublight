use ai::api_keys::{
    CustomEndpointDefinition, CustomEndpointDefinitions, CustomEndpointId, CustomEndpointModel,
    CustomEndpointSchema,
};
use settings::Setting as _;
use warpui::{App, SingletonEntity as _};
use warpui_extras::user_preferences::toml_backed::TomlBackedUserPreferences;

use super::{auto_compact_tokens, parse_token_count};
use crate::settings::{AISettings, CustomEndpoints};
use crate::test_util::settings::initialize_settings_for_tests;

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

#[test]
fn the_auto_compact_count_reads_as_stored_and_a_stored_zero_as_unset() {
    App::test((), |mut app| async move {
        initialize_settings_for_tests(&mut app);
        let store = |app: &mut App, tokens: Option<u32>| {
            AISettings::handle(&*app).update(app, |settings, ctx| {
                settings
                    .auto_compact_tokens
                    .set_value(tokens, ctx)
                    .expect("the setting is written");
            });
        };

        assert_eq!(app.read(auto_compact_tokens), None);
        store(&mut app, Some(400_000));
        assert_eq!(app.read(auto_compact_tokens), Some(400_000));
        store(&mut app, Some(0));
        assert_eq!(app.read(auto_compact_tokens), None);
    });
}

#[test]
fn reads_digits_with_an_optional_thousand_or_million_suffix_in_either_case() {
    for (text, expected) in [
        ("256000", 256_000),
        ("400k", 400_000),
        ("400K", 400_000),
        ("1m", 1_000_000),
        ("1M", 1_000_000),
        (" 128k ", 128_000),
        ("4294967295", u32::MAX),
    ] {
        assert_eq!(parse_token_count(text), Some(expected), "{text:?}");
    }
}

#[test]
fn after_a_suffix_a_fraction_is_read_when_the_count_comes_out_whole() {
    for (text, expected) in [
        ("1.5m", 1_500_000),
        ("1.25M", 1_250_000),
        ("0.5k", 500),
        ("2.000k", 2_000),
    ] {
        assert_eq!(parse_token_count(text), Some(expected), "{text:?}");
    }
    for text in ["1.5", "1.2345k", "1.k", ".5m", "1..5m", "1.5.0m"] {
        assert_eq!(parse_token_count(text), None, "{text:?}");
    }
}

#[test]
fn refuses_anything_but_a_count_above_zero_that_fits() {
    for text in [
        "",
        "   ",
        "0",
        "0k",
        "0.0m",
        "-5",
        "+5",
        "12x",
        "k",
        "400 k",
        "256,000",
        "256_000",
        "1e6",
        "4294967296",
        "4295m",
        "99999999999999999999999999999999999999999",
        "1.00000000000000000000000000000000000000001m",
    ] {
        assert_eq!(parse_token_count(text), None, "{text:?}");
    }
}
