use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use ai::api_keys::{ApiKeys, CustomEndpoint, CustomEndpointSchema};
use settings::Setting as _;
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

/// A keychain kept in memory.
#[derive(Clone, Default)]
struct MemoryKeychain {
    values: Rc<RefCell<HashMap<String, String>>>,
}

impl secure_storage::SecureStorage for MemoryKeychain {
    fn write_value(&self, key: &str, value: &str) -> Result<(), secure_storage::Error> {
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
            assert_eq!(manager.custom_endpoint_key(id), Some(legacy.api_key.as_str()));
            assert_eq!(manager.custom_endpoints(), std::slice::from_ref(&legacy));
        });
    });
}

struct FailingSecureStorage {
    write_attempts: Rc<Cell<usize>>,
}

impl secure_storage::SecureStorage for FailingSecureStorage {
    fn write_value(&self, _key: &str, _value: &str) -> Result<(), secure_storage::Error> {
        self.write_attempts.set(self.write_attempts.get() + 1);
        Err(secure_storage::Error::Unknown(anyhow::anyhow!(
            "deliberate test failure"
        )))
    }

    fn read_value(&self, _key: &str) -> Result<String, secure_storage::Error> {
        Err(secure_storage::Error::NotFound)
    }

    fn remove_value(&self, _key: &str) -> Result<(), secure_storage::Error> {
        Ok(())
    }
}

#[test]
fn removal_succeeds_when_credential_cleanup_fails() {
    App::test((), |mut app| async move {
        app.update(init_and_register_user_preferences);
        app.add_singleton_model(AISettings::new_with_defaults);

        let write_attempts = Rc::new(Cell::new(0));
        let storage_write_attempts = write_attempts.clone();
        app.add_singleton_model(move |_| -> secure_storage::Model {
            Box::new(FailingSecureStorage {
                write_attempts: storage_write_attempts,
            })
        });
        app.add_singleton_model(ApiKeyManager::new);

        let mut definitions = CustomEndpointDefinitions::default();
        definitions
            .insert(
                CustomEndpointId::generated(),
                CustomEndpointDefinition {
                    name: "Test".to_owned(),
                    base_url: "https://example.com/v1".to_owned(),
                    schema: CustomEndpointSchema::default(),
                    models: vec![CustomEndpointModel {
                        name: "model".to_owned(),
                        alias: None,
                        config_key: "config-key".to_owned(),
                    }],
                },
            )
            .unwrap();
        AISettings::handle(&app)
            .update(&mut app, |settings, ctx| {
                settings
                    .custom_endpoints
                    .load_value(definitions.clone(), true, ctx)
            })
            .unwrap();
        ApiKeyManager::handle(&app).update(&mut app, |manager, ctx| {
            manager.set_custom_endpoint_definitions(definitions, ctx);
        });

        assert!(app.update(|ctx| remove(0, ctx)).is_ok());
        assert_eq!(write_attempts.get(), 1);
        AISettings::handle(&app).read(&app, |settings, _| {
            assert!(settings.custom_endpoints.value().is_empty());
        });
        ApiKeyManager::handle(&app).read(&app, |manager, _| {
            assert!(
                manager
                    .custom_endpoint_definitions()
                    .is_some_and(CustomEndpointDefinitions::is_empty)
            );
            assert!(manager.custom_endpoints().is_empty());
        });
    });
}
