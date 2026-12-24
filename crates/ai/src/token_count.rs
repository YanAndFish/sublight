//! Token counts as a person writes them, in the interface and in the settings file.

use serde::{Deserialize, Deserializer};

/// Reads a token count the user typed: digits with an optional `k` (thousand) or `m` (million)
/// suffix in either case, such as `256000`, `400k` or `1M`. After a suffix the digits may have a
/// fraction, such as `1.5m`, as long as the count comes out whole. `None` for anything else, zero
/// and counts beyond `u32` included.
pub fn parse_token_count(text: &str) -> Option<u32> {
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
    let fraction = fraction.trim_end_matches('0');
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

/// Reads an optional token count from the settings file, where it may have been edited by hand: as a
/// number, or as text that [`parse_token_count`] takes. Anything else reads as unset instead of
/// failing, because an endpoint entry that fails to load is dropped with its API key the next time
/// another endpoint is saved.
pub(crate) fn deserialize_token_count<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let stored = serde_json::Value::deserialize(deserializer)?;
    let count = match &stored {
        serde_json::Value::Number(number) => parse_token_count(&number.to_string()),
        serde_json::Value::String(text) => parse_token_count(text),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_) => None,
    };
    if count.is_none() && !stored.is_null() {
        log::warn!("Ignoring a stored value that is not a token count");
    }
    Ok(count)
}

#[cfg(test)]
#[path = "token_count_tests.rs"]
mod tests;
