use api::request::settings::custom_model_providers::CustomEndpointSchema;
use warp_multi_agent_api as api;

use super::{ResolveError, UnsupportedProtocol, take_selected};
use crate::test_support::{provider, settings};

fn request_with(settings: api::request::Settings) -> api::Request {
    let mut settings = settings;
    settings.api_keys = Some(api::request::settings::ApiKeys {
        openai: "sk-provider-key".to_owned(),
        anthropic: "sk-ant-key".to_owned(),
        ..Default::default()
    });
    api::Request {
        settings: Some(settings),
        ..Default::default()
    }
}

fn holds_no_credential(request: &api::Request) -> bool {
    let settings = request.settings.as_ref().unwrap();
    settings.api_keys.is_none() && settings.custom_model_providers.is_none()
}

#[test]
fn picks_the_model_whose_config_key_is_selected_and_strips_every_key() {
    let mut request = request_with(settings(
        vec![
            provider(
                "https://one.example.com/v1",
                "key-one",
                CustomEndpointSchema::OpenaiChatCompletions,
                &[("alpha", "k-alpha")],
            ),
            provider(
                "https://two.example.com/v1",
                "key-two",
                CustomEndpointSchema::OpenaiChatCompletions,
                &[("beta", "k-beta"), ("gamma", "k-gamma")],
            ),
        ],
        "k-gamma",
    ));

    let endpoint = take_selected(&mut request).unwrap().main;

    assert_eq!(endpoint.model(), "gamma");
    assert_eq!(endpoint.host(), "two.example.com");
    assert_eq!(endpoint.api_key().map(|key| key.expose()), Some("key-two"));
    assert!(holds_no_credential(&request));
    let debug = format!("{request:?}");
    for key in ["key-one", "key-two", "sk-provider-key", "sk-ant-key"] {
        assert!(!debug.contains(key));
    }
}

fn with_context_window_limit(
    mut settings: api::request::Settings,
    limit: u32,
) -> api::request::Settings {
    settings
        .model_config
        .as_mut()
        .expect("the settings select a model")
        .base_model_context_window_limit = limit;
    settings
}

#[test]
fn the_selected_model_has_the_context_window_the_request_carries_and_256k_without_one() {
    let two_models = || {
        vec![provider(
            "https://one.example.com/v1",
            "key-one",
            CustomEndpointSchema::OpenaiChatCompletions,
            &[("alpha", "k-alpha"), ("beta", "k-beta")],
        )]
    };
    for (selected, limit, model, context_window) in [
        ("k-alpha", 400_000, "alpha", 400_000),
        ("k-beta", 32_000, "beta", 32_000),
        ("k-beta", 0, "beta", 256_000),
    ] {
        let mut request = request_with(with_context_window_limit(
            settings(two_models(), selected),
            limit,
        ));

        let endpoint = take_selected(&mut request).unwrap().main;

        assert_eq!(endpoint.model(), model);
        assert_eq!(
            endpoint.context_window(),
            context_window,
            "{selected} {limit}"
        );
    }
}

fn two_endpoints(base: &str, cli_agent: &str) -> api::Request {
    let mut settings = settings(
        vec![
            provider(
                "https://one.example.com/v1",
                "key-one",
                CustomEndpointSchema::OpenaiChatCompletions,
                &[("alpha", "k-alpha")],
            ),
            provider(
                "https://two.example.com/v1",
                "key-two",
                CustomEndpointSchema::OpenaiChatCompletions,
                &[("beta", "k-beta")],
            ),
            provider(
                "https://three.example.com/v1",
                "key-three",
                CustomEndpointSchema::AnthropicMessages,
                &[("gamma", "k-gamma")],
            ),
        ],
        base,
    );
    settings.model_config.as_mut().unwrap().cli_agent = cli_agent.to_owned();
    request_with(settings)
}

#[test]
fn the_cli_agent_slot_picks_its_own_endpoint_and_model() {
    let mut request = two_endpoints("k-alpha", "k-beta");

    let endpoints = take_selected(&mut request).unwrap();

    assert_eq!(endpoints.main.model(), "alpha");
    assert_eq!(endpoints.cli_agent.model(), "beta");
    assert_eq!(endpoints.cli_agent.host(), "two.example.com");
    assert_eq!(
        endpoints.cli_agent.api_key().map(|key| key.expose()),
        Some("key-two")
    );
    assert!(holds_no_credential(&request));
}

#[test]
fn a_cli_agent_slot_that_names_no_usable_model_falls_back_to_the_base_slot() {
    for cli_agent in ["", "auto", "k-gamma"] {
        let mut request = two_endpoints("k-beta", cli_agent);

        let endpoints = take_selected(&mut request).unwrap();

        assert_eq!(endpoints.cli_agent.model(), "beta", "{cli_agent:?}");
        assert_eq!(endpoints.cli_agent.host(), "two.example.com");
        assert_eq!(
            endpoints.cli_agent.api_key().map(|key| key.expose()),
            Some("key-two")
        );
    }
}

#[test]
fn an_empty_key_means_no_key() {
    let mut request = request_with(settings(
        vec![provider(
            "http://localhost:11434/v1",
            "   ",
            CustomEndpointSchema::OpenaiChatCompletions,
            &[("llama", "k")],
        )],
        "k",
    ));

    let endpoint = take_selected(&mut request).unwrap().main;

    assert!(endpoint.api_key().is_none());
    assert_eq!(endpoint.host(), "localhost:11434");
}

#[test]
fn each_unusable_selection_has_its_own_error_and_still_strips_every_key() {
    let chat = CustomEndpointSchema::OpenaiChatCompletions;
    let cases = [
        (
            settings(Vec::new(), "k"),
            ResolveError::NoEndpointConfigured,
        ),
        (
            settings(
                vec![provider(
                    "https://a.example.com",
                    "key",
                    chat,
                    &[("m", "k")],
                )],
                "auto",
            ),
            ResolveError::ModelNotConfigured {
                config_key: "auto".to_owned(),
            },
        ),
        (
            settings(
                vec![provider(
                    "https://a.example.com/v1",
                    "key",
                    CustomEndpointSchema::OpenaiResponses,
                    &[("m", "k")],
                )],
                "k",
            ),
            ResolveError::UnsupportedProtocol {
                protocol: UnsupportedProtocol::OpenAiResponses,
                host: Some("a.example.com".to_owned()),
                model: "m".to_owned(),
            },
        ),
        (
            settings(
                vec![provider(
                    "not a url",
                    "key",
                    CustomEndpointSchema::AnthropicMessages,
                    &[("m", "k")],
                )],
                "k",
            ),
            ResolveError::UnsupportedProtocol {
                protocol: UnsupportedProtocol::AnthropicMessages,
                host: None,
                model: "m".to_owned(),
            },
        ),
        (
            settings(vec![provider("not a url", "key", chat, &[("m", "k")])], "k"),
            ResolveError::InvalidBaseUrl,
        ),
        (
            settings(
                vec![provider(
                    "ftp://files.example.com",
                    "key",
                    chat,
                    &[("m", "k")],
                )],
                "k",
            ),
            ResolveError::InvalidBaseUrl,
        ),
        (
            settings(
                vec![provider(
                    "https://a.example.com/v1",
                    "sk-fake-\u{200B}pasted-key",
                    chat,
                    &[("m", "k")],
                )],
                "k",
            ),
            ResolveError::InvalidApiKey,
        ),
        (
            settings(
                vec![provider(
                    "https://a.example.com/v1",
                    "sk-fake-pasted\nkey",
                    chat,
                    &[("m", "k")],
                )],
                "k",
            ),
            ResolveError::InvalidApiKey,
        ),
    ];
    for (settings, expected) in cases {
        let mut request = request_with(settings);

        let error = take_selected(&mut request).unwrap_err();

        assert_eq!(error, expected);
        assert!(holds_no_credential(&request), "{expected:?}");
    }

    let mut unknown_schema = provider("https://a.example.com", "key", chat, &[("m", "k")]);
    unknown_schema.schema = 42;
    let mut request = request_with(settings(vec![unknown_schema], "k"));
    assert!(matches!(
        take_selected(&mut request),
        Err(ResolveError::UnsupportedProtocol {
            protocol: UnsupportedProtocol::Unknown,
            ..
        })
    ));
}

#[test]
fn a_request_without_settings_has_no_endpoint() {
    let mut request = api::Request::default();

    assert_eq!(
        take_selected(&mut request).unwrap_err(),
        ResolveError::NoEndpointConfigured
    );
}
