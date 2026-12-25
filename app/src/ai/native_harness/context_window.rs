//! How the context window of an endpoint model reaches the harness.

use std::sync::atomic::{AtomicU32, Ordering};

use ai::api_keys::{ApiKeyManager, custom_endpoint_is_usable};
use warpui::{AppContext, SingletonEntity as _};

use crate::ai::llms::LLMId;
use crate::settings::{AISettings, AISettingsChangedEvent};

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

/// The count [`auto_compact_tokens`] returns, as last seen by [`mirror_auto_compact_tokens`]; zero
/// when unset.
static AUTO_COMPACT_TOKENS: AtomicU32 = AtomicU32::new(0);

/// The count [`auto_compact_tokens`] returns, for code that has no `AppContext` to read it from.
pub(crate) fn auto_compact_tokens_setting() -> Option<u32> {
    Some(AUTO_COMPACT_TOKENS.load(Ordering::Relaxed)).filter(|&tokens| tokens > 0)
}

/// Keeps [`auto_compact_tokens_setting`] in step with the setting from now on.
pub(crate) fn mirror_auto_compact_tokens(ctx: &mut AppContext) {
    fn store(ctx: &AppContext) {
        AUTO_COMPACT_TOKENS.store(auto_compact_tokens(ctx).unwrap_or(0), Ordering::Relaxed);
    }
    store(ctx);
    ctx.subscribe_to_model(&AISettings::handle(ctx), |_, event, ctx| {
        if matches!(event, AISettingsChangedEvent::AutoCompactTokens { .. }) {
            store(ctx);
        }
    });
}

#[cfg(test)]
#[path = "context_window_tests.rs"]
mod tests;
