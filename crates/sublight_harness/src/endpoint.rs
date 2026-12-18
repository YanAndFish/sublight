//! Picks the endpoint the request selected and strips every credential from the request.

use std::fmt;

use api::request::settings::custom_model_providers::{CustomEndpointSchema, CustomModelProvider};
use url::Url;
use warp_multi_agent_api as api;

use crate::Secret;

/// The context window, in tokens, of a model the request carries none for.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: u32 = 256_000;

/// The endpoint and model one request talks to.
pub struct ResolvedEndpoint {
    base_url: Url,
    api_key: Option<Secret>,
    model: String,
    context_window: u32,
}

impl ResolvedEndpoint {
    /// The model slug sent to the endpoint.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The model's context window in tokens.
    pub fn context_window(&self) -> u32 {
        self.context_window
    }

    /// The host, with the port when the address names one. The only part of the address that may be
    /// shown to the user.
    pub(crate) fn host(&self) -> String {
        display_host(&self.base_url).unwrap_or_default()
    }

    pub(crate) fn api_key(&self) -> Option<&Secret> {
        self.api_key.as_ref()
    }

    pub(crate) fn chat_completions_url(&self) -> Url {
        let mut url = self.base_url.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.pop_if_empty().extend(["chat", "completions"]);
        }
        url
    }
}

impl fmt::Debug for ResolvedEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedEndpoint")
            .field("host", &self.host())
            .field("api_key", &self.api_key)
            .field("model", &self.model)
            .field("context_window", &self.context_window)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("no model endpoint is configured")]
    NoEndpointConfigured,
    #[error("the selected model is not configured on any endpoint")]
    ModelNotConfigured {
        /// The selected model id, which matches no configured endpoint model.
        config_key: String,
    },
    #[error("the endpoint speaks a protocol the harness does not support")]
    UnsupportedProtocol {
        protocol: UnsupportedProtocol,
        host: Option<String>,
        model: String,
    },
    #[error("the endpoint address is not a valid http or https URL")]
    InvalidBaseUrl,
    #[error("the API key has characters an HTTP header cannot carry")]
    InvalidApiKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsupportedProtocol {
    OpenAiResponses,
    AnthropicMessages,
    Unknown,
}

/// Takes `settings.custom_model_providers` out of `request`, clears `settings.api_keys`, and
/// returns the provider model whose `config_key` equals `settings.model_config.base`, with the
/// context window `settings.model_config.base_model_context_window_limit` gives, or
/// [`DEFAULT_CONTEXT_WINDOW_TOKENS`] when that is 0. Whatever the outcome, the request holds no
/// credential afterwards.
pub fn take_selected(request: &mut api::Request) -> Result<ResolvedEndpoint, ResolveError> {
    let Some(settings) = request.settings.as_mut() else {
        return Err(ResolveError::NoEndpointConfigured);
    };
    settings.api_keys = None;
    let providers = settings
        .custom_model_providers
        .take()
        .map(|providers| providers.providers)
        .unwrap_or_default();
    if providers.is_empty() {
        return Err(ResolveError::NoEndpointConfigured);
    }
    let (selected, context_window) = settings
        .model_config
        .as_ref()
        .map(|config| (config.base.clone(), config.base_model_context_window_limit))
        .unwrap_or_default();
    let context_window = match context_window {
        0 => DEFAULT_CONTEXT_WINDOW_TOKENS,
        window => window,
    };
    let (provider, model) = providers
        .into_iter()
        .find_map(|provider| {
            let model = provider
                .models
                .iter()
                .find(|model| model.config_key == selected)?
                .slug
                .clone();
            Some((provider, model))
        })
        .ok_or(ResolveError::ModelNotConfigured {
            config_key: selected,
        })?;
    resolve(provider, model, context_window)
}

fn resolve(
    provider: CustomModelProvider,
    model: String,
    context_window: u32,
) -> Result<ResolvedEndpoint, ResolveError> {
    let base_url = Url::parse(provider.base_url.trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
    let protocol = match CustomEndpointSchema::try_from(provider.schema) {
        Ok(CustomEndpointSchema::OpenaiChatCompletions) => None,
        Ok(CustomEndpointSchema::OpenaiResponses) => Some(UnsupportedProtocol::OpenAiResponses),
        Ok(CustomEndpointSchema::AnthropicMessages) => Some(UnsupportedProtocol::AnthropicMessages),
        Err(_) => Some(UnsupportedProtocol::Unknown),
    };
    if let Some(protocol) = protocol {
        return Err(ResolveError::UnsupportedProtocol {
            protocol,
            host: base_url.as_ref().and_then(display_host),
            model,
        });
    }
    let base_url = base_url.ok_or(ResolveError::InvalidBaseUrl)?;
    let api_key = Some(provider.api_key.trim()).filter(|key| !key.is_empty());
    // The key goes out in an HTTP header, which carries visible ASCII, spaces and tabs only.
    if api_key.is_some_and(|key| {
        !key.bytes()
            .all(|byte| byte == b'\t' || (b' '..=b'~').contains(&byte))
    }) {
        return Err(ResolveError::InvalidApiKey);
    }
    let api_key = api_key.map(Secret::new);
    Ok(ResolvedEndpoint {
        base_url,
        api_key,
        model,
        context_window,
    })
}

fn display_host(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

#[cfg(test)]
#[path = "endpoint_tests.rs"]
mod tests;
