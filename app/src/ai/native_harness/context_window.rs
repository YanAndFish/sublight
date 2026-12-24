//! The context window of an endpoint model: how the user types it and how it reaches the harness.

use ai::api_keys::{ApiKeyManager, custom_endpoint_is_usable};
use warpui::{AppContext, SingletonEntity as _};

use crate::ai::llms::LLMId;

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
