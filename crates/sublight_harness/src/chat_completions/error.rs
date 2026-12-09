//! Classifies a failed model call once, so retrying and reporting branch on one enum.

use std::time::{Duration, SystemTime};

use chrono::DateTime;
use serde_json::Value;

use super::wire::{WireError, wire_error};
use crate::reason::EndpointReason;
use crate::{Secret, TransportError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    ConnectionRefused,
    HostNotFound,
    ConnectFailed,
    /// 401 or 403, or another client error or an error inside the stream whose code or message
    /// rejects the credentials. Never carries a reason: endpoints echo parts of the key in these.
    Unauthorized {
        /// `None` for an error inside the stream.
        status: Option<u16>,
    },
    ModelNotFound {
        reason: Option<EndpointReason>,
    },
    /// A 404 that names neither the model nor image input: usually a wrong address.
    EndpointNotFound {
        reason: Option<EndpointReason>,
    },
    ContextOverflow {
        reason: Option<EndpointReason>,
    },
    /// Any other unsuccessful status: a client error, or a redirect, which is not followed. A 404,
    /// or a 400 or 422 that names the model, is one when its text names image input.
    Rejected {
        status: u16,
        reason: Option<EndpointReason>,
    },
    ContentFiltered,
    /// A successful response whose body held no stream chunk.
    NotAStream,
    Timeout,
    /// 408, 409, 429, 5xx, or an error inside the stream that names no client error.
    Unavailable {
        status: Option<u16>,
        retry_after: Option<Duration>,
        reason: Option<EndpointReason>,
    },
    /// The body ended before the model finished.
    Incomplete,
    ReadFailed,
}

impl Failure {
    pub(crate) fn is_transient(&self) -> bool {
        match self {
            Self::Timeout | Self::Unavailable { .. } | Self::Incomplete | Self::ReadFailed => true,
            Self::ConnectionRefused
            | Self::HostNotFound
            | Self::ConnectFailed
            | Self::Unauthorized { .. }
            | Self::ModelNotFound { .. }
            | Self::EndpointNotFound { .. }
            | Self::ContextOverflow { .. }
            | Self::Rejected { .. }
            | Self::ContentFiltered
            | Self::NotAStream => false,
        }
    }

    /// Whether the endpoint may have refused the images the model input holds, as one that takes
    /// none does: a request rejected as malformed (400), too large (413), of a media type it does
    /// not take (415) or unprocessable (422), a rejected 404, which names image input, or a server
    /// error that is internal (500) or names a feature it lacks (501). Gateway, overload, billing
    /// and rate limit failures, and errors inside the stream without a status, are about something
    /// else.
    pub(crate) fn may_refuse_input(&self) -> bool {
        match self {
            Self::Rejected { status, .. } => matches!(status, 400 | 404 | 413 | 415 | 422),
            Self::Unavailable { status, .. } => matches!(status, Some(500 | 501)),
            Self::ConnectionRefused
            | Self::HostNotFound
            | Self::ConnectFailed
            | Self::Unauthorized { .. }
            | Self::ModelNotFound { .. }
            | Self::EndpointNotFound { .. }
            | Self::ContextOverflow { .. }
            | Self::ContentFiltered
            | Self::NotAStream
            | Self::Timeout
            | Self::Incomplete
            | Self::ReadFailed => false,
        }
    }

    pub(crate) fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Unavailable { retry_after, .. } => *retry_after,
            Self::ConnectionRefused
            | Self::HostNotFound
            | Self::ConnectFailed
            | Self::Unauthorized { .. }
            | Self::ModelNotFound { .. }
            | Self::EndpointNotFound { .. }
            | Self::ContextOverflow { .. }
            | Self::Rejected { .. }
            | Self::ContentFiltered
            | Self::NotAStream
            | Self::Timeout
            | Self::Incomplete
            | Self::ReadFailed => None,
        }
    }
}

impl From<TransportError> for Failure {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::ConnectionRefused => Self::ConnectionRefused,
            TransportError::HostNotFound => Self::HostNotFound,
            TransportError::ConnectFailed => Self::ConnectFailed,
            TransportError::Timeout => Self::Timeout,
            TransportError::Read => Self::ReadFailed,
        }
    }
}

/// Classifies a response with a non-success status. `key` is the endpoint's key, which a reason
/// must not repeat.
pub(crate) fn from_status(
    status: u16,
    retry_after: Option<Duration>,
    error: &WireError,
    key: Option<&Secret>,
) -> Failure {
    let reason = stated_reason(error, key);
    match status {
        401 | 403 => Failure::Unauthorized {
            status: Some(status),
        },
        408 | 409 | 429 | 500..=599 => Failure::Unavailable {
            status: Some(status),
            retry_after,
            reason,
        },
        400..=499 if says_unauthorized(error) => Failure::Unauthorized {
            status: Some(status),
        },
        400 | 413 if says_context_overflow(error) => Failure::ContextOverflow { reason },
        // Some gateways answer this way for a model that takes no images.
        400 | 404 | 422 if says_image_input(error) => Failure::Rejected { status, reason },
        404 if says_model_not_found(error) => Failure::ModelNotFound { reason },
        404 => Failure::EndpointNotFound { reason },
        400 | 422 if says_model_not_found(error) => Failure::ModelNotFound { reason },
        _ => Failure::Rejected { status, reason },
    }
}

pub(crate) fn from_stream_error(error: &WireError, key: Option<&Secret>) -> Failure {
    match error.status.filter(|status| (400..=599).contains(status)) {
        Some(status) => from_status(status, None, error, key),
        None if says_unauthorized(error) => Failure::Unauthorized { status: None },
        None if says_context_overflow(error) => Failure::ContextOverflow {
            reason: stated_reason(error, key),
        },
        None if says_model_not_found(error) => Failure::ModelNotFound {
            reason: stated_reason(error, key),
        },
        None => Failure::Unavailable {
            status: None,
            retry_after: None,
            reason: stated_reason(error, key),
        },
    }
}

fn stated_reason(error: &WireError, key: Option<&Secret>) -> Option<EndpointReason> {
    if error.unstructured {
        return None;
    }
    EndpointReason::new(&error.message, key)
}

/// Reads the error object of an error response body; any shape it cannot read becomes the message,
/// so classification still sees the text.
pub(crate) fn parse_error_body(body: &[u8]) -> WireError {
    let text = String::from_utf8_lossy(body);
    let parsed = serde_json::from_str::<Value>(&text).ok();
    let from_json = parsed.as_ref().and_then(|value| {
        wire_error(&value["error"])
            .or_else(|| wire_error(&value["detail"]))
            .or_else(|| value.get("message").and_then(|_| wire_error(value)))
    });
    from_json.unwrap_or_else(|| WireError {
        message: text.into_owned(),
        unstructured: true,
        ..Default::default()
    })
}

/// Error codes and types that reject the request's credentials.
const UNAUTHORIZED_CODES: &[&str] = &[
    "invalid_api_key",
    "authentication_error",
    "permission_error",
    "unauthorized",
    "unauthenticated",
    "permission_denied",
];

/// Phrases of a message that rejects the request's credentials. A rate limit or quota message that
/// only mentions the key must not match.
const UNAUTHORIZED_PHRASES: &[&str] = &[
    "invalid api key",
    "incorrect api key",
    "invalid_api_key",
    "api_key_invalid",
    "api key is invalid",
    "api key is not valid",
    "api key not valid",
    "api key expired",
    "invalid x-api-key",
    "authentication fail",
    "invalid authentication",
    "invalid credentials",
    "unauthenticated",
    "unauthorized",
];

fn says_unauthorized(error: &WireError) -> bool {
    let code_says = error.code.as_deref().is_some_and(|code| {
        UNAUTHORIZED_CODES
            .iter()
            .any(|known| code.eq_ignore_ascii_case(known))
    });
    let message = error.message.to_lowercase();
    code_says
        || UNAUTHORIZED_PHRASES
            .iter()
            .any(|phrase| message.contains(phrase))
}

const CONTEXT_OVERFLOW_PHRASES: &[&str] = &[
    "context_length_exceeded",
    "context length",
    "context window",
    "context size",
    "prompt is too long",
    "input is too long",
    "too many tokens",
    "maximum prompt length",
    "reduce the length of the messages",
    "exceeds the maximum number of tokens",
];

fn says_context_overflow(error: &WireError) -> bool {
    mentions_any(error, CONTEXT_OVERFLOW_PHRASES)
}

const MODEL_NOT_FOUND_PHRASES: &[&str] = &[
    "not found",
    "does not exist",
    "unknown model",
    "no such model",
    "invalid model",
];

fn says_model_not_found(error: &WireError) -> bool {
    if error.code.as_deref() == Some("model_not_found") {
        return true;
    }
    let message = error.message.to_lowercase();
    message.contains("model") && MODEL_NOT_FOUND_PHRASES.iter().any(|p| message.contains(p))
}

/// Phrases of a message that says the model input may not hold images. A model's name, which may
/// hold "image" or "multimodal", must not match.
const IMAGE_INPUT_PHRASES: &[&str] = &[
    "image input",
    "image_input",
    "image_url",
    "image url",
    "image content",
    "support image",
    "accept image",
    "not a multimodal",
    "not multimodal",
];

fn says_image_input(error: &WireError) -> bool {
    mentions_any(error, IMAGE_INPUT_PHRASES)
}

fn mentions_any(error: &WireError, phrases: &[&str]) -> bool {
    let code = error.code.as_deref().unwrap_or_default().to_lowercase();
    let message = error.message.to_lowercase();
    phrases
        .iter()
        .any(|phrase| code.contains(phrase) || message.contains(phrase))
}

/// The delay a response asks for through `retry-after-ms` or `retry-after` (seconds or an HTTP
/// date).
pub(crate) fn retry_after(headers: &[(String, String)], now: SystemTime) -> Option<Duration> {
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    };
    if let Some(delay) = header("retry-after-ms")
        .and_then(|value| value.parse::<f64>().ok())
        .and_then(|millis| Duration::try_from_secs_f64(millis / 1000.0).ok())
    {
        return Some(delay);
    }
    let value = header("retry-after")?;
    if let Ok(seconds) = value.parse::<f64>() {
        return Duration::try_from_secs_f64(seconds).ok();
    }
    let date = DateTime::parse_from_rfc2822(value).ok()?;
    SystemTime::from(date).duration_since(now).ok()
}

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
