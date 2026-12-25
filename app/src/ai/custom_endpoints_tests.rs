use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use ai::api_keys::{ApiKeys, CustomEndpoint, CustomEndpointSchema};
use settings::Setting as _;
use settings_value::SettingsValue as _;
use warp_core::offline::{is_offline, override_offline};
use warpui::{App, SingletonEntity as _};
use warpui_extras::secure_storage;

use super::*;
use crate::GlobalResourceHandles;
use crate::auth::AuthStateProvider;
use crate::auth::auth_manager::AuthManager;
use crate::cloud_object::model::persistence::CloudModel;
use crate::network::NetworkStatus;
use crate::server::cloud_objects::update_manager::UpdateManager;
use crate::server::server_api::ServerApiProvider;
use crate::server::sync_queue::SyncQueue;
use crate::settings::manager::SettingsManager;
use crate::settings::{CloudPreferencesSettings, init_and_register_user_preferences};
use crate::workspaces::team_tester::TeamTesterStatus;
use crate::workspaces::user_workspaces::UserWorkspaces;

const PUBLIC_URL: &str = "https://models.example.invalid/v1";

/// A keychain kept in memory, whose writes can be made to fail.
#[derive(Clone, Default)]
struct MemoryKeychain {
    values: Rc<RefCell<HashMap<String, String>>>,
    fail_writes: Rc<Cell<bool>>,
}

impl MemoryKeychain {
    fn with_endpoint_keys(keys: &[(&str, &str)]) -> Self {
        let keychain = Self::default();
        let keys: HashMap<_, _> = keys.iter().copied().collect();
        keychain.values.borrow_mut().insert(
            "AiCustomEndpointKeys".to_owned(),
            serde_json::to_string(&keys).unwrap(),
        );
        keychain
    }

    /// The stored endpoint key of each id.
    fn endpoint_keys(&self) -> HashMap<String, String> {
        self.values
            .borrow()
            .get("AiCustomEndpointKeys")
            .map(|json| serde_json::from_str(json).unwrap())
            .unwrap_or_default()
    }
}

impl secure_storage::SecureStorage for MemoryKeychain {
    fn write_value(&self, key: &str, value: &str) -> Result<(), secure_storage::Error> {
        if self.fail_writes.get() {
            return Err(secure_storage::Error::Unknown(anyhow::anyhow!(
                "deliberate test failure"
            )));
        }
        self.values
            .borrow_mut()
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn read_value(&self, key: &str) -> Result<String, secure_storage::Error> {
        self.values
            .borrow()
            .get(key)
            .cloned()
            .ok_or(secure_storage::Error::NotFound)
    }

    fn remove_value(&self, key: &str) -> Result<(), secure_storage::Error> {
        self.values.borrow_mut().remove(key);
        Ok(())
    }
}

/// Starts the endpoint settings model the way the app does, on top of `keychain`.
fn start_app(app: &mut App, keychain: MemoryKeychain) {
    app.update(init_and_register_user_preferences);
    app.add_singleton_model(|_| SettingsManager::default());
    app.add_singleton_model(WarpConfig::mock);
    app.add_singleton_model(AISettings::new_with_defaults);
    CloudPreferencesSettings::register(app);
    let handles = GlobalResourceHandles::mock(app);
    app.add_singleton_model(|_| GlobalResourceHandlesProvider::new(handles));
    app.add_singleton_model(|_| ServerApiProvider::new_for_test());
    app.add_singleton_model(|_| AuthStateProvider::new_for_test());
    app.add_singleton_model(AuthManager::new_for_test);
    app.add_singleton_model(|_| NetworkStatus::new());
    app.add_singleton_model(UserWorkspaces::default_mock);
    app.add_singleton_model(CloudModel::mock);
    app.add_singleton_model(TeamTesterStatus::mock);
    app.add_singleton_model(SyncQueue::mock);
    app.add_singleton_model(UpdateManager::mock);
    app.add_singleton_model(|ctx| {
        CloudPreferencesSyncer::new(false, PathBuf::new(), !is_offline(), ctx)
    });
    app.add_singleton_model(move |_| -> secure_storage::Model { Box::new(keychain) });
    app.add_singleton_model(ApiKeyManager::new);
    app.update(|ctx| init(&LaunchMode::new_for_unit_test(), ctx));
}

#[test]
fn offline_legacy_endpoints_move_to_the_settings_file_at_startup() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let legacy = CustomEndpoint {
            name: "Hosted".to_owned(),
            url: "https://models.example.invalid/v1".to_owned(),
            api_key: "sk-fake-legacy-endpoint-key".to_owned(),
            models: vec![CustomEndpointModel {
                name: "model".to_owned(),
                alias: None,
                config_key: "legacy-config-key".to_owned(),
                context_window: None,
            }],
            schema: CustomEndpointSchema::OpenaiChatCompletions,
        };
        let keychain = MemoryKeychain::default();
        keychain.values.borrow_mut().insert(
            "AiApiKeys".to_owned(),
            serde_json::to_string(&ApiKeys {
                custom_endpoints: vec![legacy.clone()],
                ..Default::default()
            })
            .unwrap(),
        );

        start_app(&mut app, keychain);

        app.read(|ctx| {
            let setting = &AISettings::as_ref(ctx).custom_endpoints;
            assert!(setting.is_value_explicitly_set());
            let [(id, definition)] = setting.value().definitions().collect::<Vec<_>>()[..] else {
                panic!("expected the legacy endpoint in the settings file");
            };
            assert_eq!(definition.base_url, legacy.url);
            let manager = ApiKeyManager::as_ref(ctx);
            assert_eq!(
                manager.custom_endpoint_key(id),
                Some(legacy.api_key.as_str())
            );
            assert_eq!(manager.custom_endpoints(), std::slice::from_ref(&legacy));
        });
    });
}

fn stored_entry(url: &str, config_key: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "Endpoint",
        "base_url": url,
        "models": [{ "name": "model", "config_key": config_key }],
    })
}

/// Loads `stored` the way a read of the settings file does.
fn load_stored_endpoints(app: &mut App, stored: serde_json::Value) {
    let loaded = CustomEndpointDefinitions::from_file_value(&stored).expect("entries load");
    AISettings::handle(app)
        .update(app, |settings, ctx| {
            settings.custom_endpoints.load_value(loaded, true, ctx)
        })
        .unwrap();
}

fn endpoint_params(url: &str, api_key: &str) -> CustomEndpointParams {
    CustomEndpointParams {
        name: "Endpoint".to_owned(),
        url: url.to_owned(),
        api_key: api_key.to_owned(),
        models: vec![("model".to_owned(), None, None, None)],
        schema: CustomEndpointSchema::OpenaiChatCompletions,
    }
}

/// The keychain after `write` runs on a settings file that holds a valid entry and one that is
/// ignored, each with a key.
fn endpoint_keys_after_write(
    write: impl FnOnce(&mut AppContext) -> anyhow::Result<()> + 'static,
) -> HashMap<String, String> {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let keychain = MemoryKeychain::with_endpoint_keys(&[
            ("endpoint-kept", "sk-fake-kept-key"),
            ("endpoint-ignored", "sk-fake-ignored-key"),
        ]);
        start_app(&mut app, keychain.clone());
        load_stored_endpoints(
            &mut app,
            serde_json::json!({
                "endpoint-kept": stored_entry(PUBLIC_URL, "config-kept"),
                "endpoint-ignored": stored_entry("http://models.example.invalid/v1", "config-ignored"),
            }),
        );

        app.update(write).expect("the write succeeds");
        keychain.endpoint_keys()
    })
}

#[test]
fn adding_an_endpoint_deletes_the_keys_of_the_entries_it_drops_from_the_file() {
    let keys = endpoint_keys_after_write(|ctx| {
        add(endpoint_params(PUBLIC_URL, "sk-fake-added-key"), ctx).map(drop)
    });
    assert_eq!(keys.get("endpoint-ignored"), None);
    assert_eq!(
        keys.get("endpoint-kept").map(String::as_str),
        Some("sk-fake-kept-key")
    );
    assert!(keys.values().any(|key| key == "sk-fake-added-key"));
}

#[test]
fn saving_an_endpoint_deletes_the_keys_of_the_entries_it_drops_from_the_file() {
    let keys = endpoint_keys_after_write(|ctx| {
        save(0, endpoint_params(PUBLIC_URL, "sk-fake-new-key"), ctx)
    });
    assert_eq!(keys.get("endpoint-ignored"), None);
    assert_eq!(
        keys.get("endpoint-kept").map(String::as_str),
        Some("sk-fake-new-key")
    );
}

#[test]
fn removing_an_endpoint_deletes_its_key_and_the_keys_of_the_entries_it_drops_from_the_file() {
    let keys = endpoint_keys_after_write(|ctx| remove(0, ctx));
    assert_eq!(keys, HashMap::new());
}

#[test]
fn removal_succeeds_when_credential_cleanup_fails() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let keychain =
            MemoryKeychain::with_endpoint_keys(&[("endpoint-removed", "sk-fake-removed-key")]);
        start_app(&mut app, keychain.clone());
        load_stored_endpoints(
            &mut app,
            serde_json::json!({ "endpoint-removed": stored_entry(PUBLIC_URL, "config-removed") }),
        );
        keychain.fail_writes.set(true);

        app.update(|ctx| remove(0, ctx)).unwrap();

        app.read(|ctx| {
            assert!(AISettings::as_ref(ctx).custom_endpoints.value().is_empty());
            assert!(ApiKeyManager::as_ref(ctx).custom_endpoints().is_empty());
        });
        assert_eq!(
            keychain
                .endpoint_keys()
                .get("endpoint-removed")
                .map(String::as_str),
            Some("sk-fake-removed-key")
        );
    });
}

/// Taking an entry out of the file by hand, say by commenting it out, keeps its key, so putting the
/// entry back restores the endpoint whole.
#[test]
fn reading_the_settings_file_keeps_the_key_of_an_entry_taken_out_by_hand() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let keychain = MemoryKeychain::with_endpoint_keys(&[
            ("endpoint-kept", "sk-fake-kept-key"),
            ("endpoint-commented-out", "sk-fake-commented-out-key"),
        ]);
        start_app(&mut app, keychain.clone());
        load_stored_endpoints(
            &mut app,
            serde_json::json!({
                "endpoint-kept": stored_entry(PUBLIC_URL, "config-kept"),
                "endpoint-commented-out": stored_entry(PUBLIC_URL, "config-commented-out"),
            }),
        );

        load_stored_endpoints(
            &mut app,
            serde_json::json!({ "endpoint-kept": stored_entry(PUBLIC_URL, "config-kept") }),
        );

        assert_eq!(keychain.endpoint_keys().len(), 2);
    });
}

/// A hand-edited window in the shorthand the endpoint form takes, or one that is no count at all,
/// is no reason to lose the endpoint and its key.
#[test]
fn an_endpoint_with_a_mistyped_context_window_keeps_its_key_when_another_endpoint_is_added() {
    for (stored_window, read_window) in [("400k", Some(400_000)), ("lots", None)] {
        App::test((), |mut app| async move {
            let _offline = override_offline(true);
            let keychain =
                MemoryKeychain::with_endpoint_keys(&[("endpoint-edited", "sk-fake-edited-key")]);
            start_app(&mut app, keychain.clone());
            let mut edited = stored_entry(PUBLIC_URL, "config-edited");
            edited["models"][0]["context_window"] = stored_window.into();
            load_stored_endpoints(&mut app, serde_json::json!({ "endpoint-edited": edited }));

            app.update(|ctx| add(endpoint_params(PUBLIC_URL, "sk-fake-added-key"), ctx))
                .expect("the endpoint is added");

            assert_eq!(
                keychain
                    .endpoint_keys()
                    .get("endpoint-edited")
                    .map(String::as_str),
                Some("sk-fake-edited-key")
            );
            app.read(|ctx| {
                let id = CustomEndpointId::parse("endpoint-edited").expect("a valid id");
                let endpoint = AISettings::as_ref(ctx)
                    .custom_endpoints
                    .get(&id)
                    .expect("the endpoint is still in the settings");
                assert_eq!(endpoint.models[0].context_window, read_window);
            });
        });
    }
}
