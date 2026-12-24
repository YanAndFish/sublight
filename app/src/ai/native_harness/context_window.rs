//! How the context window of an endpoint model reaches the harness.

use ai::api_keys::{ApiKeyManager, custom_endpoint_is_usable};
use warpui::{AppContext, SingletonEntity as _};

use crate::ai::llms::LLMId;
use crate::settings::AISettings;

/// The context window limit a request for `model` carries, which the harness reads as the model's
/// context window. For a model the request reaches at a configured endpoint, the window set for it,
/// if any: `profile_limit` is for the profile's base model, which may be another one. For any other
/// model, `profile_limit`. `includes_endpoints` is whether the request carries the configured
/// endpoints at all; like the request, this passes over an endpoint that cannot be used.
pub(crate) fn context_window_limit_for_model(
    model: &LLMId,
    profile_limit: Option<u32>,
    includes_endpoints: bool,
    app: &AppContext,
) -> Option<u32> {
    let endpoint_model = ApiKeyManager::as_ref(app)
        .custom_endpoints()
        .iter()
        .filter(|endpoint| {
            includes_endpoints && custom_endpoint_is_usable(&endpoint.url, &endpoint.api_key)
        })
        .flat_map(|endpoint| &endpoint.models)
        .find(|endpoint_model| {
            endpoint_model.config_key == model.as_str() && !endpoint_model.name.trim().is_empty()
        });
    match endpoint_model {
        Some(endpoint_model) => endpoint_model.context_window,
        None => profile_limit,
    }
}

/// The token count set with `/auto-compact`: a conversation is compacted once a model call's input
/// reaches it, unless 90% of the model's context window is lower. `None` when unset; a zero in the
/// settings file counts as unset.
pub(crate) fn auto_compact_tokens(app: &AppContext) -> Option<u32> {
    AISettings::as_ref(app)
        .auto_compact_tokens
        .filter(|&tokens| tokens > 0)
}

#[cfg(test)]
#[path = "context_window_tests.rs"]
mod tests;
