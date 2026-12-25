use ai::api_keys::{
    ApiKeyManager, CustomEndpointDefinition, CustomEndpointDefinitions, CustomEndpointId,
    CustomEndpointModel, CustomEndpointParams,
};
use settings::Setting;
use uuid::Uuid;
use warp_core::offline::is_offline;
use warpui::{AppContext, Entity, ModelContext, SingletonEntity};

use crate::LaunchMode;
use crate::global_resource_handles::GlobalResourceHandlesProvider;
use crate::settings::cloud_preferences_syncer::{
    CloudPreferencesSyncer, CloudPreferencesSyncerEvent,
};
use crate::settings::{AISettings, AISettingsChangedEvent, SettingsFileError};
use crate::user_config::{WarpConfig, WarpConfigUpdateEvent};

const CUSTOM_ENDPOINTS_TOML_KEY: &str = "custom_endpoints";

struct CustomEndpointSettingsModel {
    imports_legacy_endpoints: bool,
    settings_invalid: bool,
}

impl CustomEndpointSettingsModel {
    fn new(launch_mode: &LaunchMode, ctx: &mut ModelContext<Self>) -> Self {
        let settings_invalid = GlobalResourceHandlesProvider::as_ref(ctx)
            .get()
            .settings_file_error
            .as_ref()
            .is_some_and(settings_error_affects_custom_endpoints);
        ctx.subscribe_to_model(&AISettings::handle(ctx), |model, _, event, ctx| {
            if matches!(event, AISettingsChangedEvent::CustomEndpoints { .. }) {
                model.sync_or_migrate(ctx);
            }
        });
        ctx.subscribe_to_model(
            &WarpConfig::handle(ctx),
            |model, _, event, ctx| match event {
                WarpConfigUpdateEvent::SettingsErrors(error) => {
                    model.settings_invalid = settings_error_affects_custom_endpoints(error);
                    model.sync_or_migrate(ctx);
                }
                WarpConfigUpdateEvent::SettingsErrorsCleared => {
                    model.settings_invalid = false;
                    model.sync_or_migrate(ctx);
                }
                WarpConfigUpdateEvent::Themes
                | WarpConfigUpdateEvent::LocalUserWorkflows
                | WarpConfigUpdateEvent::LaunchConfigs
                | WarpConfigUpdateEvent::TabConfigs
                | WarpConfigUpdateEvent::TabConfigErrors(_)
                | WarpConfigUpdateEvent::ModelConfigs
                | WarpConfigUpdateEvent::ModelConfigErrors(_)
                | WarpConfigUpdateEvent::Settings => {}
            },
        );
        ctx.subscribe_to_model(
            &CloudPreferencesSyncer::handle(ctx),
            |model, _, event, ctx| {
                if matches!(event, CloudPreferencesSyncerEvent::InitialLoadCompleted) {
                    model.sync_or_migrate(ctx);
                }
            },
        );
        let mut model = Self {
            imports_legacy_endpoints: matches!(
                launch_mode,
                LaunchMode::App { .. } | LaunchMode::Test { .. }
            ),
            settings_invalid,
        };
        model.sync_or_migrate(ctx);
        model
    }

    fn sync_or_migrate(&mut self, ctx: &mut ModelContext<Self>) {
        if self.settings_invalid {
            ApiKeyManager::handle(ctx).update(ctx, |manager, ctx| {
                manager.invalidate_custom_endpoint_definitions(ctx);
            });
            return;
        }
        let setting = &AISettings::as_ref(ctx).custom_endpoints;
        if setting.is_value_explicitly_set() || !self.imports_legacy_endpoints {
            set_active_definitions(setting.value().clone(), ctx);
            return;
        }
        // Cloud sync may still bring the setting from another device. It never runs offline, so there
        // is nothing to wait for.
        if !is_offline() && !CloudPreferencesSyncer::as_ref(ctx).has_completed_initial_load() {
            return;
        }
        let legacy = ApiKeyManager::as_ref(ctx).keys().custom_endpoints.clone();
        if legacy.is_empty() {
            set_active_definitions(CustomEndpointDefinitions::default(), ctx);
            return;
        }
        let Ok((definitions, keys)) = CustomEndpointDefinitions::from_legacy(&legacy) else {
            log::warn!("Could not migrate invalid legacy custom endpoint definitions");
            set_active_definitions(CustomEndpointDefinitions::default(), ctx);
            return;
        };
        let keys_result = ApiKeyManager::handle(ctx).update(ctx, |manager, ctx| {
            manager.persist_custom_endpoint_keys(keys, ctx)
        });
        if let Err(error) = keys_result {
            log::warn!("Could not migrate custom endpoint keys: {error:#}");
            return;
        }
        if let Err(error) = write_definitions(definitions.clone(), ctx) {
            log::warn!("Could not migrate custom endpoint definitions: {error:#}");
            return;
        }
        set_active_definitions(definitions, ctx);
    }
}

impl Entity for CustomEndpointSettingsModel {
    type Event = ();
}

impl SingletonEntity for CustomEndpointSettingsModel {}

pub(crate) fn init(launch_mode: &LaunchMode, ctx: &mut AppContext) {
    ctx.add_singleton_model(|ctx| CustomEndpointSettingsModel::new(launch_mode, ctx));
}

pub(crate) fn add(params: CustomEndpointParams, ctx: &mut AppContext) -> anyhow::Result<usize> {
    let previous = AISettings::as_ref(ctx).custom_endpoints.value().clone();
    let mut definitions = previous.clone();
    let id = CustomEndpointId::generated();
    let key = params.api_key.clone();
    definitions.insert(id.clone(), definition_from_params(params))?;
    write(&previous, definitions, Some((id, key)), ctx)?;
    Ok(AISettings::as_ref(ctx).custom_endpoints.value().len() - 1)
}

pub(crate) fn save(
    index: usize,
    params: CustomEndpointParams,
    ctx: &mut AppContext,
) -> anyhow::Result<()> {
    let id = id_at(index, ctx)?;
    save_endpoint(&id, params, ctx)
}

/// Fails, rather than adding the endpoint back, if `id` is no longer in the settings.
pub(crate) fn save_endpoint(
    id: &CustomEndpointId,
    params: CustomEndpointParams,
    ctx: &mut AppContext,
) -> anyhow::Result<()> {
    let previous = AISettings::as_ref(ctx).custom_endpoints.value().clone();
    anyhow::ensure!(
        previous.get(id).is_some(),
        "the custom endpoint is no longer in the settings"
    );
    let mut definitions = previous.clone();
    let key = params.api_key.clone();
    definitions.insert(id.clone(), definition_from_params(params))?;
    write(&previous, definitions, Some((id.clone(), key)), ctx)
}

pub(crate) fn remove(index: usize, ctx: &mut AppContext) -> anyhow::Result<()> {
    let id = id_at(index, ctx)?;
    remove_endpoint(&id, ctx)
}

pub(crate) fn remove_endpoint(id: &CustomEndpointId, ctx: &mut AppContext) -> anyhow::Result<()> {
    let previous = AISettings::as_ref(ctx).custom_endpoints.value().clone();
    let mut definitions = previous.clone();
    definitions
        .remove(id)
        .ok_or_else(|| anyhow::anyhow!("the custom endpoint is no longer in the settings"))?;
    write(&previous, definitions, None, ctx)
}

fn id_at(index: usize, ctx: &AppContext) -> anyhow::Result<CustomEndpointId> {
    AISettings::as_ref(ctx)
        .custom_endpoints
        .value()
        .id_at(index)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("custom endpoint index is out of bounds"))
}

/// Writes `definitions` over `previous`, with `key` as its endpoint's key. The keys of the entries
/// the write takes out of the file go too, ignored entries included, so no key is left for an
/// endpoint that later reuses the id. Keys are written first, so a failure there changes nothing,
/// except that a removal still goes ahead and leaves the keys behind; a failed settings write puts
/// the old keys back.
fn write(
    previous: &CustomEndpointDefinitions,
    definitions: CustomEndpointDefinitions,
    key: Option<(CustomEndpointId, String)>,
    ctx: &mut AppContext,
) -> anyhow::Result<()> {
    let is_removal = key.is_none();
    // A write to a settings file with errors is dropped without an error, which would lose the
    // endpoint and leave its key behind.
    anyhow::ensure!(
        ApiKeyManager::as_ref(ctx).custom_endpoint_settings_valid(),
        "the settings file has errors, so endpoints cannot be written to it"
    );
    let old_keys = ApiKeyManager::as_ref(ctx).custom_endpoint_keys().clone();
    let mut keys = old_keys.clone();
    for id in previous.stored_ids() {
        if definitions.get(id).is_none() {
            keys.remove(id);
        }
    }
    if let Some((id, key)) = key {
        if key.trim().is_empty() {
            keys.remove(&id);
        } else {
            keys.insert(id, key);
        }
    }
    let persisted = ApiKeyManager::handle(ctx).update(ctx, |manager, ctx| {
        manager.persist_custom_endpoint_keys(keys, ctx)
    });
    match persisted {
        Ok(()) => {}
        Err(error) if is_removal => {
            log::warn!("Could not delete the keys of removed custom endpoints: {error:#}");
        }
        Err(error) => return Err(error),
    }
    if let Err(error) = write_definitions(definitions.clone(), ctx) {
        let restored = ApiKeyManager::handle(ctx).update(ctx, |manager, ctx| {
            manager.persist_custom_endpoint_keys(old_keys, ctx)
        });
        if let Err(restore_error) = restored {
            log::warn!("Could not restore custom endpoint keys: {restore_error:#}");
        }
        return Err(error);
    }
    set_active_definitions(definitions, ctx);
    Ok(())
}

fn definition_from_params(params: CustomEndpointParams) -> CustomEndpointDefinition {
    CustomEndpointDefinition {
        name: params.name,
        base_url: params.url,
        schema: params.schema,
        models: params
            .models
            .into_iter()
            .map(|(name, alias, config_key, window)| CustomEndpointModel {
                name,
                alias,
                config_key: config_key
                    .filter(|key| !key.trim().is_empty())
                    .unwrap_or_else(|| Uuid::new_v4().to_string()),
                context_window: window,
            })
            .collect(),
    }
}

fn write_definitions(
    definitions: CustomEndpointDefinitions,
    ctx: &mut AppContext,
) -> anyhow::Result<()> {
    AISettings::handle(ctx).update(ctx, |settings, ctx| {
        settings.custom_endpoints.set_value(definitions, ctx)
    })
}

fn set_active_definitions(definitions: CustomEndpointDefinitions, ctx: &mut AppContext) {
    ApiKeyManager::handle(ctx).update(ctx, |manager, ctx| {
        manager.set_custom_endpoint_definitions(definitions, ctx);
    });
}

fn settings_error_affects_custom_endpoints(error: &SettingsFileError) -> bool {
    match error {
        SettingsFileError::FileParseFailed(_) => true,
        SettingsFileError::InvalidSettings(keys) => {
            keys.iter().any(|key| key == CUSTOM_ENDPOINTS_TOML_KEY)
        }
    }
}

#[cfg(test)]
#[path = "custom_endpoints_tests.rs"]
mod tests;
