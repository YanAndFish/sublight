//! The context window of an endpoint model: how the user types it and how it reaches the harness.

use std::sync::atomic::{AtomicU32, Ordering};

use ai::api_keys::ApiKeyManager;
use warpui::{AppContext, SingletonEntity as _};

use crate::ai::llms::LLMId;
use crate::settings::{AISettings, AISettingsChangedEvent};

/// The context window limit a request for `model` carries, which the harness reads as the model's
/// context window. For a model of a configured endpoint, the window set for it, if any:
/// `profile_limit` is for the profile's base model, which may be another one. For any other model,
/// `profile_limit`.
pub(crate) fn context_window_limit_for_model(
    model: &LLMId,
    profile_limit: Option<u32>,
    app: &AppContext,
) -> Option<u32> {
    let endpoint_model = ApiKeyManager::as_ref(app)
        .custom_endpoints()
        .iter()
        .flat_map(|endpoint| &endpoint.models)
        .find(|endpoint_model| endpoint_model.config_key == model.as_str());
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

/// Reads a token count the user typed: digits with an optional `k` (thousand) or `m` (million)
/// suffix in either case, such as `256000`, `400k` or `1M`. After a suffix the digits may have a
/// fraction, such as `1.5m`, as long as the count comes out whole. `None` for anything else, zero
/// and counts beyond `u32` included.
pub(crate) fn parse_token_count(text: &str) -> Option<u32> {
    let text = text.trim();
    let (number, multiplier): (&str, u128) = match text.char_indices().last()? {
        (at, 'k' | 'K') => (&text[..at], 1_000),
        (at, 'm' | 'M') => (&text[..at], 1_000_000),
        _ => (text, 1),
    };
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) if multiplier > 1 && !fraction.is_empty() => (whole, fraction),
        Some(_) => return None,
        None => (number, ""),
    };
    let all_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty() || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    let whole: u128 = whole.parse().ok()?;
    let fraction_scale = 10u128.checked_pow(u32::try_from(fraction.len()).ok()?)?;
    let scaled_fraction = match fraction {
        "" => 0,
        digits => digits.parse::<u128>().ok()?.checked_mul(multiplier)?,
    };
    if scaled_fraction % fraction_scale != 0 {
        return None;
    }
    let count = whole
        .checked_mul(multiplier)?
        .checked_add(scaled_fraction / fraction_scale)?;
    u32::try_from(count).ok().filter(|&count| count > 0)
}

#[cfg(test)]
#[path = "context_window_tests.rs"]
mod tests;
