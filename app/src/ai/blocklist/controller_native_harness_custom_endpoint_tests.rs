//! What a user-configured custom endpoint reaches while offline and logged out: the model list,
//! the model a pane resolves to, and the endpoint registry a request carries. Also pins where
//! that registry can and cannot leave the process: agent requests to the server stop at
//! `send_request_input`, and passive suggestions are off offline.
//!
//! No test here sends a request. Keys are obviously fake, and the keychain is a test double.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ai::api_keys::{
    ApiKeyManager, CustomEndpointDefinitions, CustomEndpointParams, CustomEndpointSchema,
};
use ai::llm_id::LLMId;
use settings::Setting as _;
use settings_value::SettingsValue as _;
use uuid::Uuid;
use warp_core::offline::override_offline;
use warp_multi_agent_api::request::settings::custom_model_providers::CustomEndpointSchema as WireSchema;
use warp_server_auth::auth_state::AuthStateProvider;
use warpui::{App, SingletonEntity as _};
use warpui_extras::secure_storage;

use crate::ai::agent::PassiveSuggestionTrigger;
use crate::ai::agent::api::RequestParams;
use crate::ai::blocklist::hooks::test_utils::{ControllerHarness, controller_harness};
use crate::ai::custom_endpoints;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::llms::LLMPreferences;
use crate::ai::native_harness::engine::AgentEngine;
use crate::settings::{AISettings, CustomEndpoints, init_and_register_user_preferences};
use crate::workspaces::user_workspaces::{TeamlessScopeForTest, UserWorkspaces};

const FAKE_KEY: &str = "sk-fake-native-harness-test-key";
const ENDPOINT_URL: &str = "https://models.example.invalid/v1";
const MODEL_NAME: &str = "fake-model";
const CONFIG_KEY: &str = "00000000-0000-4000-8000-00000000c0de";
const LOCAL_URL: &str = "http://localhost:11434/v1";
const LOCAL_CONFIG_KEY: &str = "00000000-0000-4000-8000-0000000010ca";
const PUBLIC_HTTP_URL: &str = "http://models.example.invalid/v1";

fn endpoint_params(url: &str, config_key: &str) -> CustomEndpointParams {
    CustomEndpointParams {
        name: "Fake endpoint".to_owned(),
        url: url.to_owned(),
        api_key: FAKE_KEY.to_owned(),
        models: vec![(
            MODEL_NAME.to_owned(),
            None,
            Some(config_key.to_owned()),
            None,
        )],
        schema: CustomEndpointSchema::AnthropicMessages,
    }
}

/// A pane whose user has no account, as in Sublight.
pub(super) fn logged_out_pane(app: &mut App) -> ControllerHarness {
    let harness = controller_harness(app);
    app.read(|ctx| {
        let auth = AuthStateProvider::as_ref(ctx).get();
        auth.set_user(None);
        auth.set_credentials(None);
        assert!(auth.is_anonymous_or_logged_out());
    });
    harness
}

fn add_endpoint(app: &mut App, url: &str, config_key: &str) -> anyhow::Result<usize> {
    add_endpoint_with_key(app, url, config_key, FAKE_KEY)
}

fn add_endpoint_with_key(
    app: &mut App,
    url: &str,
    config_key: &str,
    api_key: &str,
) -> anyhow::Result<usize> {
    let params = CustomEndpointParams {
        api_key: api_key.to_owned(),
        ..endpoint_params(url, config_key)
    };
    app.update(|ctx| custom_endpoints::add(params, ctx))
}

fn agent_mode_choices(app: &App) -> Vec<String> {
    app.read(|ctx| {
        LLMPreferences::as_ref(ctx)
            .get_base_llm_choices_for_agent_mode(&TeamlessScopeForTest, ctx)
            .map(|llm| llm.id.to_string())
            .collect()
    })
}

pub(super) fn select_model(app: &mut App, harness: &ControllerHarness, id: &str) {
    let terminal_id = harness.terminal_id();
    LLMPreferences::handle(&*app).update(app, |prefs, ctx| {
        prefs.update_preferred_agent_mode_llm(
            &TeamlessScopeForTest,
            &LLMId::from(id),
            terminal_id,
            ctx,
        );
    });
}

fn request_params(app: &mut App, harness: &ControllerHarness) -> RequestParams {
    harness.update_controller(app, |controller, ctx| {
        controller
            .build_passive_suggestions_request_params(
                None,
                PassiveSuggestionTrigger::FilesChanged,
                vec![],
                ctx,
            )
            .expect("the request params build")
            .1
    })
}

fn byo_gates(app: &App) -> (bool, bool) {
    app.read(|ctx| {
        let workspaces = UserWorkspaces::as_ref(ctx);
        (
            workspaces.is_byo_endpoint_enabled(ctx),
            workspaces.is_byo_api_key_enabled(ctx),
        )
    })
}

/// The closed gate is the logged-out branch Sublight took before going offline opened it.
#[test]
fn logged_out_online_the_gate_hides_the_endpoint_and_strips_it_from_requests() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let pane = logged_out_pane(&mut app);
        assert_eq!(byo_gates(&app), (false, false));

        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");
        app.read(|ctx| {
            assert_eq!(
                ApiKeyManager::as_ref(ctx).custom_endpoints().len(),
                1,
                "the endpoint is stored even with the gate closed"
            );
        });

        assert_eq!(agent_mode_choices(&app), ["auto"]);
        select_model(&mut app, &pane, CONFIG_KEY);
        let params = request_params(&mut app, &pane);
        assert_eq!(
            params.model.as_str(),
            "auto",
            "a selected custom model falls back"
        );
        assert!(params.custom_model_providers.is_none());
        assert!(params.api_keys.is_none());
    });
}

#[test]
fn offline_the_gate_opens_for_endpoints_only() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _pane = logged_out_pane(&mut app);
        assert_eq!(byo_gates(&app), (true, false));
    });
}

#[test]
fn offline_an_added_endpoint_is_listed_selectable_and_carried_by_the_request() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);

        assert_eq!(
            agent_mode_choices(&app),
            ["auto"],
            "without a custom model the server default is the only choice"
        );
        let params = request_params(&mut app, &pane);
        assert_eq!(params.model.as_str(), "auto");
        assert!(params.custom_model_providers.is_none());

        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");
        assert_eq!(
            agent_mode_choices(&app),
            [CONFIG_KEY],
            "the server choices are left out once a custom model exists"
        );
        app.read(|ctx| {
            let info = LLMPreferences::as_ref(ctx)
                .custom_llm_info_for_id(&LLMId::from(CONFIG_KEY))
                .expect("the custom model resolves");
            assert_eq!(info.display_name, MODEL_NAME);
            assert_eq!(info.description.as_deref(), Some("Custom · Fake endpoint"));
        });

        let params = request_params(&mut app, &pane);
        assert_eq!(
            params.model.as_str(),
            CONFIG_KEY,
            "with nothing selected the first custom model is the base model"
        );
        assert!(
            params.custom_model_providers.is_some(),
            "the registry rides along with every request once the gate is open"
        );

        select_model(&mut app, &pane, CONFIG_KEY);
        let params = request_params(&mut app, &pane);
        assert_eq!(params.model.as_str(), CONFIG_KEY);
        assert_eq!(
            params.coding_model.as_str(),
            CONFIG_KEY,
            "no server model is usable offline, so the coding model falls back to the custom one"
        );
        assert_eq!(params.cli_agent_model.as_str(), CONFIG_KEY);
        assert!(
            params.api_keys.is_none(),
            "no provider keys are sent offline"
        );
        let providers = params
            .custom_model_providers
            .expect("the request carries the endpoint")
            .providers;
        let [provider] = providers.as_slice() else {
            panic!("expected one provider, got {}", providers.len());
        };
        assert_eq!(provider.base_url, ENDPOINT_URL);
        assert_eq!(provider.api_key, FAKE_KEY);
        assert_eq!(provider.schema, WireSchema::AnthropicMessages as i32);
        let [model] = provider.models.as_slice() else {
            panic!("expected one model, got {}", provider.models.len());
        };
        assert_eq!(model.slug, MODEL_NAME);
        assert_eq!(model.config_key, CONFIG_KEY);
    });
}

/// The request carries the window set for the model it selects as its base model's context window
/// limit, which the harness reads; a model with none leaves the limit unset, and the harness takes
/// its default.
#[test]
fn offline_a_request_carries_the_context_window_of_the_endpoint_model_it_selects() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let large = "00000000-0000-4000-8000-00000000001a";
        let small = "00000000-0000-4000-8000-00000000005a";
        let unset = "00000000-0000-4000-8000-00000000000a";
        let params = CustomEndpointParams {
            models: vec![
                (
                    "large".to_owned(),
                    None,
                    Some(large.to_owned()),
                    Some(400_000),
                ),
                (
                    "small".to_owned(),
                    None,
                    Some(small.to_owned()),
                    Some(32_000),
                ),
                ("unset".to_owned(), None, Some(unset.to_owned()), None),
            ],
            ..endpoint_params(ENDPOINT_URL, CONFIG_KEY)
        };
        app.update(|ctx| custom_endpoints::add(params, ctx))
            .expect("a valid endpoint is saved");

        for (selected, context_window) in
            [(small, Some(32_000)), (large, Some(400_000)), (unset, None)]
        {
            select_model(&mut app, &pane, selected);
            let params = request_params(&mut app, &pane);
            assert_eq!(params.model.as_str(), selected);
            assert_eq!(params.context_window_limit, context_window, "{selected}");
        }
    });
}

/// A hand-edited config key can equal a server model's id. While the request cannot use the
/// endpoint, the id means the server model, whose limit the profile sets.
#[test]
fn a_request_for_a_server_model_ignores_the_window_of_an_endpoint_it_cannot_use() {
    for (offline, api_key) in [(true, ""), (false, FAKE_KEY)] {
        App::test((), |mut app| async move {
            let _offline = override_offline(offline);
            let pane = logged_out_pane(&mut app);
            let params = CustomEndpointParams {
                api_key: api_key.to_owned(),
                models: vec![(
                    MODEL_NAME.to_owned(),
                    None,
                    Some("auto".to_owned()),
                    Some(32_000),
                )],
                ..endpoint_params(ENDPOINT_URL, CONFIG_KEY)
            };
            app.update(|ctx| custom_endpoints::add(params, ctx))
                .expect("a valid endpoint is saved");

            let params = request_params(&mut app, &pane);
            assert_eq!(params.model.as_str(), "auto");
            assert!(params.custom_model_providers.is_none());
            assert_eq!(params.context_window_limit, None, "offline: {offline}");
        });
    }
}

/// Endpoints kept in the keychain by older versions were never checked for repeated config keys.
#[test]
fn offline_a_request_carries_the_window_of_the_endpoint_it_reaches_when_a_config_key_repeats() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        for (api_key, context_window) in [("", 32_000), (FAKE_KEY, 400_000)] {
            let params = CustomEndpointParams {
                api_key: api_key.to_owned(),
                models: vec![(
                    MODEL_NAME.to_owned(),
                    None,
                    Some(CONFIG_KEY.to_owned()),
                    Some(context_window),
                )],
                ..endpoint_params(ENDPOINT_URL, CONFIG_KEY)
            };
            ApiKeyManager::handle(&app).update(&mut app, |manager, ctx| {
                manager.add_custom_endpoint(params, ctx);
            });
        }

        select_model(&mut app, &pane, CONFIG_KEY);
        let params = request_params(&mut app, &pane);
        let providers = params
            .custom_model_providers
            .expect("the request carries the endpoint with a key")
            .providers;
        assert_eq!(providers.len(), 1);
        assert_eq!(params.context_window_limit, Some(400_000));
    });
}

#[test]
fn offline_an_endpoint_without_a_given_config_key_gets_a_generated_one_as_its_model_id() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _pane = logged_out_pane(&mut app);
        add_endpoint(&mut app, ENDPOINT_URL, "").expect("a valid endpoint is saved");
        let choices = agent_mode_choices(&app);
        let [generated] = choices.as_slice() else {
            panic!("expected only the custom model: {choices:?}");
        };
        assert!(Uuid::parse_str(generated).is_ok(), "{generated} is a UUID");
    });
}

#[test]
fn offline_an_explicit_server_model_selection_gives_way_to_the_first_custom_model() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");

        select_model(&mut app, &pane, "auto");
        assert_eq!(request_params(&mut app, &pane).model.as_str(), CONFIG_KEY);
    });
}

/// Reconciliation runs on every key or endpoint change and clears a stored choice that names a
/// server model, since none is usable offline.
#[test]
fn offline_a_profile_that_names_a_server_model_is_reset_when_the_endpoints_change() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let terminal_id = pane.terminal_id();
        let profile_base_model = |app: &App| {
            app.read(|ctx| {
                AIExecutionProfilesModel::as_ref(ctx)
                    .active_profile(Some(terminal_id), ctx)
                    .data()
                    .base_model
                    .clone()
            })
        };
        LLMPreferences::handle(&app).update(&mut app, |prefs, ctx| {
            prefs.update_active_profile_base_model(&LLMId::from("auto"), Some(terminal_id), ctx);
        });
        assert_eq!(profile_base_model(&app), Some(LLMId::from("auto")));

        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");
        assert_eq!(profile_base_model(&app), None);
        assert_eq!(request_params(&mut app, &pane).model.as_str(), CONFIG_KEY);
    });
}

const SECOND_URL: &str = "https://second.example.invalid/v1";
const SECOND_CONFIG_KEY: &str = "00000000-0000-4000-8000-00000000c0d2";
const THIRD_URL: &str = "https://third.example.invalid/v1";
const THIRD_CONFIG_KEY: &str = "00000000-0000-4000-8000-00000000c0d3";

/// A pane with two endpoints, the conversation's model on the second, and no model chosen for the
/// CLI agent.
fn pane_on_the_second_of_two_endpoints(app: &mut App) -> ControllerHarness {
    let pane = logged_out_pane(app);
    add_endpoint(app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");
    add_endpoint(app, SECOND_URL, SECOND_CONFIG_KEY).expect("a valid endpoint is saved");
    select_model(app, &pane, SECOND_CONFIG_KEY);
    pane
}

/// Adds an endpoint of the only protocol the harness speaks.
fn add_callable_endpoint(app: &mut App, url: &str, config_key: &str) {
    let params = CustomEndpointParams {
        schema: CustomEndpointSchema::OpenaiChatCompletions,
        ..endpoint_params(url, config_key)
    };
    app.update(|ctx| custom_endpoints::add(params, ctx))
        .expect("a valid endpoint is saved");
}

/// Chooses `id` for the CLI agent, as the model selector's "Full Terminal Use" tab does.
fn choose_cli_agent_model(app: &mut App, harness: &ControllerHarness, id: &str) {
    let terminal_id = harness.terminal_id();
    AIExecutionProfilesModel::handle(&*app).update(app, |profiles, ctx| {
        let profile_id = profiles.active_profile(Some(terminal_id), ctx).id().clone();
        profiles.set_cli_agent_model(&profile_id, Some(LLMId::from(id)), ctx);
    });
}

#[test]
fn offline_the_cli_agent_model_is_the_pane_s_base_model_when_none_was_chosen() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = pane_on_the_second_of_two_endpoints(&mut app);

        let params = request_params(&mut app, &pane);
        assert_eq!(params.model.as_str(), SECOND_CONFIG_KEY);
        assert_eq!(params.cli_agent_model.as_str(), SECOND_CONFIG_KEY);
    });
}

#[test]
fn offline_a_cli_agent_model_the_user_chose_is_kept() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = pane_on_the_second_of_two_endpoints(&mut app);
        add_callable_endpoint(&mut app, THIRD_URL, THIRD_CONFIG_KEY);

        choose_cli_agent_model(&mut app, &pane, THIRD_CONFIG_KEY);
        assert_eq!(
            request_params(&mut app, &pane).cli_agent_model.as_str(),
            THIRD_CONFIG_KEY
        );
    });
}

#[test]
fn offline_a_chosen_cli_agent_model_whose_endpoint_is_removed_gives_way_to_the_base_model() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = pane_on_the_second_of_two_endpoints(&mut app);
        let third =
            add_endpoint(&mut app, THIRD_URL, THIRD_CONFIG_KEY).expect("a valid endpoint is saved");
        choose_cli_agent_model(&mut app, &pane, THIRD_CONFIG_KEY);

        app.update(|ctx| custom_endpoints::remove(third, ctx))
            .expect("the endpoint is removed");
        assert_eq!(
            request_params(&mut app, &pane).cli_agent_model.as_str(),
            SECOND_CONFIG_KEY
        );
    });
}

/// The harness calls the base model in place of a choice it cannot call, so the request and the
/// monitoring chip name the base model too.
#[test]
fn offline_a_chosen_cli_agent_model_the_harness_cannot_call_gives_way_to_the_base_model() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = pane_on_the_second_of_two_endpoints(&mut app);
        add_endpoint(&mut app, THIRD_URL, THIRD_CONFIG_KEY).expect("a valid endpoint is saved");

        for chosen in ["auto", "cli-agent-auto", THIRD_CONFIG_KEY] {
            choose_cli_agent_model(&mut app, &pane, chosen);

            assert_eq!(
                request_params(&mut app, &pane).cli_agent_model.as_str(),
                SECOND_CONFIG_KEY,
                "{chosen} in the request"
            );
            app.read(|ctx| {
                let shown = LLMPreferences::as_ref(ctx).get_active_cli_agent_model(
                    &TeamlessScopeForTest,
                    ctx,
                    Some(pane.terminal_id()),
                );
                assert_eq!(shown.id.as_str(), SECOND_CONFIG_KEY, "{chosen} on the chip");
            });
        }
    });
}

#[test]
fn offline_the_cli_agent_is_offered_only_the_models_the_harness_can_call() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        logged_out_pane(&mut app);
        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");
        add_callable_endpoint(&mut app, SECOND_URL, SECOND_CONFIG_KEY);

        let offered: Vec<_> = app.read(|ctx| {
            LLMPreferences::as_ref(ctx)
                .get_cli_agent_llm_choices(&TeamlessScopeForTest, ctx)
                .map(|llm| llm.id.to_string())
                .collect()
        });
        assert_eq!(offered, [SECOND_CONFIG_KEY]);
    });
}

/// The external agent picks its own models; the slot keeps the first model of the list, as
/// upstream does.
#[test]
fn offline_a_pane_the_external_agent_answers_keeps_the_first_model_for_the_cli_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = pane_on_the_second_of_two_endpoints(&mut app);
        AISettings::handle(&app).update(&mut app, |settings, ctx| {
            settings
                .agent_engine
                .set_value(AgentEngine::ExternalAgent, ctx)
                .expect("the setting is written");
        });

        assert_eq!(
            request_params(&mut app, &pane).cli_agent_model.as_str(),
            CONFIG_KEY
        );
    });
}

#[test]
fn offline_a_local_http_endpoint_without_a_key_is_listed_selectable_and_sent_with_an_empty_key() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        add_endpoint_with_key(&mut app, LOCAL_URL, LOCAL_CONFIG_KEY, "")
            .expect("a local http endpoint without a key is saved");
        assert!(
            agent_mode_choices(&app).contains(&LOCAL_CONFIG_KEY.to_owned()),
            "the local model is listed"
        );

        select_model(&mut app, &pane, LOCAL_CONFIG_KEY);
        let params = request_params(&mut app, &pane);
        assert_eq!(params.model.as_str(), LOCAL_CONFIG_KEY);
        let providers = params
            .custom_model_providers
            .expect("the request carries the local endpoint")
            .providers;
        let [provider] = providers.as_slice() else {
            panic!("expected one provider, got {}", providers.len());
        };
        assert_eq!(provider.base_url, LOCAL_URL);
        assert_eq!(provider.api_key, "");
        assert_eq!(provider.models[0].config_key, LOCAL_CONFIG_KEY);
    });
}

#[test]
fn offline_a_public_endpoint_without_a_key_is_neither_listed_nor_sent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        add_endpoint_with_key(&mut app, ENDPOINT_URL, CONFIG_KEY, "")
            .expect("the definition is saved; only the dialog asks for a key");
        assert!(!agent_mode_choices(&app).contains(&CONFIG_KEY.to_owned()));
        assert!(
            request_params(&mut app, &pane)
                .custom_model_providers
                .is_none()
        );
    });
}

#[test]
fn a_public_http_endpoint_is_rejected_when_added_and_the_others_stay() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");
        add_endpoint_with_key(&mut app, LOCAL_URL, LOCAL_CONFIG_KEY, "")
            .expect("a local http endpoint is saved");
        add_endpoint(
            &mut app,
            PUBLIC_HTTP_URL,
            "00000000-0000-4000-8000-00000000b0b0",
        )
        .expect_err("a public http endpoint is refused");

        app.read(|ctx| {
            assert_eq!(AISettings::as_ref(ctx).custom_endpoints.value().len(), 2);
        });
        let providers = request_params(&mut app, &pane)
            .custom_model_providers
            .expect("the saved endpoints are still sent")
            .providers;
        let base_urls: Vec<_> = providers.iter().map(|p| p.base_url.as_str()).collect();
        assert_eq!(base_urls, [ENDPOINT_URL, LOCAL_URL]);
    });
}

fn definitions_file_value(urls: &[(&str, &str)]) -> serde_json::Value {
    let definitions: serde_json::Map<_, _> = urls
        .iter()
        .enumerate()
        .map(|(index, (url, config_key))| {
            (
                format!("endpoint-{index}"),
                serde_json::json!({
                    "name": format!("Endpoint {index}"),
                    "base_url": url,
                    "schema": "openai_chat_completions",
                    "models": [{ "name": MODEL_NAME, "config_key": config_key }],
                }),
            )
        })
        .collect();
    serde_json::Value::Object(definitions)
}

#[test]
fn an_invalid_endpoint_in_the_settings_file_is_dropped_and_the_others_load() {
    let file_value = definitions_file_value(&[
        (ENDPOINT_URL, CONFIG_KEY),
        (PUBLIC_HTTP_URL, "00000000-0000-4000-8000-00000000b0b0"),
        (LOCAL_URL, LOCAL_CONFIG_KEY),
    ]);
    let base_urls = |definitions: &CustomEndpointDefinitions| -> Vec<String> {
        definitions
            .definitions()
            .map(|(_, definition)| definition.base_url.clone())
            .collect()
    };

    let loaded =
        CustomEndpointDefinitions::from_file_value(&file_value).expect("the valid entries load");
    assert_eq!(base_urls(&loaded), [ENDPOINT_URL, LOCAL_URL]);
    let deserialized = serde_json::from_value::<CustomEndpointDefinitions>(file_value)
        .expect("the valid entries deserialize");
    assert_eq!(deserialized, loaded);
}

/// A settings file the loader rejects for `custom_endpoints` invalidates the definitions; this is
/// what the endpoint settings model does on that error.
#[test]
fn offline_invalidated_definitions_leave_no_custom_model_and_no_endpoint_in_requests() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");
        select_model(&mut app, &pane, CONFIG_KEY);

        ApiKeyManager::handle(&app).update(&mut app, |manager, ctx| {
            manager.invalidate_custom_endpoint_definitions(ctx);
        });

        app.read(|ctx| {
            let manager = ApiKeyManager::as_ref(ctx);
            assert!(!manager.custom_endpoint_settings_valid());
            assert!(manager.custom_endpoints().is_empty());
        });
        assert_eq!(agent_mode_choices(&app), ["auto"]);
        let params = request_params(&mut app, &pane);
        assert_eq!(params.model.as_str(), "auto");
        assert!(params.custom_model_providers.is_none());
    });
}

#[test]
fn offline_agent_requests_to_the_server_stop_before_request_params_are_built() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");

        let result = pane.update_controller(&mut app, |controller, ctx| {
            controller.send_unit_test_suggestions_request(
                "block output".to_owned(),
                PassiveSuggestionTrigger::FilesChanged,
                ctx,
            )
        });
        let error = result.expect_err("the request is refused offline");
        assert_eq!(
            error.to_string(),
            "agent requests to the server are disabled while offline"
        );
    });
}

#[test]
fn offline_passive_suggestions_are_off() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _pane = logged_out_pane(&mut app);
        app.read(|ctx| {
            let settings = AISettings::as_ref(ctx);
            assert!(settings.is_any_ai_enabled(ctx));
            assert!(!settings.is_active_ai_enabled(ctx));
            assert!(!settings.is_prompt_suggestions_enabled(ctx));
            assert!(!settings.is_code_suggestions_enabled(ctx));
        });
    });
}

/// A keychain that keeps what is written, so a second manager can read it back.
#[derive(Clone, Default)]
struct InMemoryKeychain(Rc<RefCell<HashMap<String, String>>>);

impl secure_storage::SecureStorage for InMemoryKeychain {
    fn write_value(&self, key: &str, value: &str) -> Result<(), secure_storage::Error> {
        self.0.borrow_mut().insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn read_value(&self, key: &str) -> Result<String, secure_storage::Error> {
        self.0
            .borrow()
            .get(key)
            .cloned()
            .ok_or(secure_storage::Error::NotFound)
    }

    fn remove_value(&self, key: &str) -> Result<(), secure_storage::Error> {
        self.0.borrow_mut().remove(key);
        Ok(())
    }
}

#[test]
fn an_added_endpoint_round_trips_through_settings_and_keychain_without_its_key_in_settings() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        app.update(init_and_register_user_preferences);
        app.add_singleton_model(AISettings::new_with_defaults);
        let keychain = InMemoryKeychain::default();
        let registered = keychain.clone();
        app.add_singleton_model(move |_| -> secure_storage::Model { Box::new(registered) });
        app.add_singleton_model(ApiKeyManager::new);

        add_endpoint(&mut app, ENDPOINT_URL, CONFIG_KEY).expect("a valid endpoint is saved");

        let stored = app.read(|ctx| {
            let in_memory = AISettings::as_ref(ctx).custom_endpoints.value().clone();
            let stored = CustomEndpoints::read_from_preferences(
                CustomEndpoints::preferences_for_setting(ctx),
            )
            .expect("the definitions are written to the preferences store");
            assert_eq!(stored, in_memory);
            stored
        });
        let file_value = stored.to_file_value();
        assert!(
            !file_value.to_string().contains(FAKE_KEY),
            "the settings file holds no key: {file_value}"
        );
        assert!(file_value.to_string().contains(ENDPOINT_URL));
        let reloaded = CustomEndpointDefinitions::from_file_value(&file_value)
            .expect("the file value reads back");
        assert_eq!(reloaded, stored);
        assert!(
            keychain
                .0
                .borrow()
                .values()
                .any(|value| value.contains(FAKE_KEY)),
            "the key is in the keychain"
        );

        let restarted = app.add_model(ApiKeyManager::new);
        restarted.update(&mut app, |manager, ctx| {
            manager.set_custom_endpoint_definitions(reloaded, ctx);
        });
        restarted.read(&app, |manager, _| {
            let [endpoint] = manager.custom_endpoints() else {
                panic!("expected one endpoint");
            };
            assert_eq!(endpoint.url, ENDPOINT_URL);
            assert_eq!(endpoint.api_key, FAKE_KEY);
            assert_eq!(endpoint.schema, CustomEndpointSchema::AnthropicMessages);
            assert_eq!(endpoint.models[0].config_key, CONFIG_KEY);
            let providers = manager
                .custom_model_providers_for_request(true)
                .expect("the restarted manager builds the registry")
                .providers;
            assert_eq!(providers[0].api_key, FAKE_KEY);
        });
    });
}
