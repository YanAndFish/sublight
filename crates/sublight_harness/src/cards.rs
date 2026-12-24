//! The error cards a stream can end with. All user-facing copy lives here. Besides quoting the
//! endpoint through an [`EndpointReason`], a card names the model, the endpoint host and a command
//! the model sent at most: never the key, the address or a product name.

use crate::chat_completions::error::Failure;
use crate::endpoint::{ResolveError, UnsupportedProtocol};
use crate::reason::EndpointReason;
use crate::shell_guard::{Found, Hazard};
use crate::tools::{Cause, Refusal};

pub(crate) struct Card {
    /// A stable identifier for logs and telemetry; clients do not branch on it.
    pub(crate) code: String,
    pub(crate) title: String,
    pub(crate) message: String,
    pub(crate) actions: Vec<CardAction>,
}

pub(crate) enum CardAction {
    /// Asks the client to resume the conversation, which calls the model again.
    Retry,
    OpenSettings(String),
}

/// What a card may mention.
pub(crate) struct CardContext {
    pub(crate) host: String,
    pub(crate) model: String,
    pub(crate) has_key: bool,
    pub(crate) settings_url: Option<String>,
}

impl Card {
    fn new(code: impl Into<String>, title: &str, message: String) -> Self {
        Self {
            code: code.into(),
            title: title.to_owned(),
            message,
            actions: Vec::new(),
        }
    }

    fn retry(mut self) -> Self {
        self.actions.push(CardAction::Retry);
        self
    }

    /// The card without its Retry action, whose resume would answer the conversation rather than
    /// repeat what failed.
    pub(crate) fn without_retry(mut self) -> Self {
        self.actions
            .retain(|action| !matches!(action, CardAction::Retry));
        self
    }

    fn settings(mut self, settings_url: Option<&String>) -> Self {
        if let Some(url) = settings_url {
            self.actions.push(CardAction::OpenSettings(url.clone()));
        }
        self
    }

    fn quoting(mut self, host: &str, reason: Option<EndpointReason>) -> Self {
        if let Some(reason) = reason {
            self.message
                .push_str(&format!(" {host} said: \"{}\"", reason.as_str()));
        }
        self
    }
}

pub(crate) fn for_failure(failure: Failure, context: &CardContext) -> Card {
    let CardContext {
        host,
        model,
        has_key,
        settings_url,
    } = context;
    let settings_url = settings_url.as_ref();
    match failure {
        Failure::ContextOverflow { reason } => Card::new(
            "context_overflow",
            "Conversation too long",
            format!(
                "This conversation is too long for {model}. Start a new conversation, or pick a \
                 model with a larger context window."
            ),
        )
        .quoting(host, reason),
        Failure::ConnectionRefused => Card::new(
            "connection_refused",
            "Could not reach the model endpoint",
            format!(
                "Nothing is accepting connections at {host}. If it is a local model server, start \
                 it, then retry."
            ),
        )
        .retry()
        .settings(settings_url),
        Failure::HostNotFound => Card::new(
            "host_not_found",
            "Could not find the model endpoint",
            format!("The host {host} could not be found. Check the endpoint address in settings."),
        )
        .settings(settings_url)
        .retry(),
        Failure::ConnectFailed => Card::new(
            "connect_failed",
            "Could not connect to the model endpoint",
            format!(
                "The connection to {host} could not be established. Check your network and the \
                 endpoint address, then retry."
            ),
        )
        .retry()
        .settings(settings_url),
        Failure::Unauthorized { status } if *has_key => Card::new(
            "unauthorized",
            "The API key was rejected",
            format!(
                "{host} rejected the API key{}. Check the key saved for this endpoint in \
                 settings.",
                http_status(status)
            ),
        )
        .settings(settings_url)
        .retry(),
        Failure::Unauthorized { status } => Card::new(
            "unauthorized",
            "The endpoint needs an API key",
            format!(
                "{host} refused the request without an API key{}. Add a key for this endpoint \
                 in settings.",
                http_status(status)
            ),
        )
        .settings(settings_url)
        .retry(),
        Failure::ModelNotFound { reason } => Card::new(
            "model_not_found",
            "Model not found",
            format!(
                "{host} does not serve a model named {model}. Check the model name in settings, \
                 or pick another model."
            ),
        )
        .quoting(host, reason)
        .settings(settings_url)
        .retry(),
        Failure::EndpointNotFound { reason } => Card::new(
            "endpoint_not_found",
            "Model endpoint not found",
            format!(
                "{host} has no chat completions API at the configured address. Check that the \
                 address points at an OpenAI-compatible API (it often ends in /v1) and that the \
                 model name {model} is right."
            ),
        )
        .quoting(host, reason)
        .settings(settings_url)
        .retry(),
        Failure::Rejected { status, reason } => Card::new(
            "rejected",
            "The request was rejected",
            format!(
                "{host} rejected the request for {model} (HTTP {status}). Check the endpoint \
                 settings, or pick another model."
            ),
        )
        .quoting(host, reason)
        .retry()
        .settings(settings_url),
        Failure::ContentFiltered => Card::new(
            "content_filtered",
            "The response was blocked",
            format!(
                "{model} stopped because the endpoint's content filter blocked the response. \
                 Rephrase the request, or pick another model."
            ),
        )
        .retry(),
        Failure::NotAStream => Card::new(
            "not_a_stream",
            "Unexpected response from the model endpoint",
            format!(
                "{host} did not answer with a chat completions stream. Check that the endpoint \
                 address points at an OpenAI-compatible API."
            ),
        )
        .settings(settings_url)
        .retry(),
        Failure::Timeout => Card::new(
            "timeout",
            "The model endpoint timed out",
            format!("{host} stopped responding. Check that the endpoint is running, then retry."),
        )
        .retry(),
        Failure::Unavailable {
            status: Some(429),
            reason,
            ..
        } => Card::new(
            "rate_limited",
            "Rate limited",
            format!("{host} is rate limiting requests for {model}. Wait a moment, then retry."),
        )
        .quoting(host, reason)
        .retry(),
        Failure::Unavailable {
            status: Some(status),
            reason,
            ..
        } => Card::new(
            "unavailable",
            "The model endpoint is unavailable",
            format!("{host} answered HTTP {status} for {model}. Retry in a moment."),
        )
        .quoting(host, reason)
        .retry(),
        Failure::Unavailable {
            status: None,
            reason,
            ..
        } => Card::new(
            "stream_error",
            "The model endpoint reported an error",
            format!("{host} reported an error while {model} was answering. Retry in a moment."),
        )
        .quoting(host, reason)
        .retry(),
        Failure::Incomplete => Card::new(
            "incomplete",
            "The response was cut off",
            format!("The response from {host} ended before {model} finished. Retry."),
        )
        .retry(),
        Failure::ReadFailed => Card::new(
            "read_failed",
            "The connection dropped",
            format!("The connection to {host} dropped while the response was streaming. Retry."),
        )
        .retry(),
    }
}

/// The status in parentheses, after a space; empty for a failure no HTTP status reported.
fn http_status(status: Option<u16>) -> String {
    status
        .map(|status| format!(" (HTTP {status})"))
        .unwrap_or_default()
}

pub(crate) fn for_resolve_error(error: &ResolveError, settings_url: Option<&String>) -> Card {
    match error {
        ResolveError::NoEndpointConfigured => Card::new(
            "no_endpoint",
            "No model endpoint",
            "Add a model endpoint in settings, or switch the agent engine to an external agent."
                .to_owned(),
        ),
        ResolveError::ModelNotConfigured { .. } => Card::new(
            "model_not_configured",
            "Model not available",
            "The selected model does not belong to any configured endpoint. Pick a model from \
             one of your endpoints."
                .to_owned(),
        ),
        ResolveError::UnsupportedProtocol { protocol, host, .. } => {
            let protocol = match protocol {
                UnsupportedProtocol::OpenAiResponses => "the OpenAI Responses protocol",
                UnsupportedProtocol::AnthropicMessages => "the Anthropic Messages protocol",
                UnsupportedProtocol::Unknown => "an unknown protocol",
            };
            let endpoint = host.as_deref().unwrap_or("This endpoint");
            Card::new(
                "unsupported_protocol",
                "Protocol not supported yet",
                format!(
                    "{endpoint} is set up for {protocol}. Only OpenAI Chat Completions endpoints \
                     are supported for now: change the endpoint's protocol, or pick another model."
                ),
            )
        }
        ResolveError::InvalidBaseUrl => Card::new(
            "invalid_base_url",
            "Invalid endpoint address",
            "The address of the selected endpoint is not a valid http or https URL. Fix it in \
             settings."
                .to_owned(),
        ),
        ResolveError::InvalidApiKey => Card::new(
            "invalid_api_key",
            "The API key cannot be sent",
            "The API key saved for the selected endpoint contains a line break, an invisible \
             character or a non-ASCII character. Enter the key again in settings."
                .to_owned(),
        ),
    }
    .settings(settings_url)
    .retry()
}

/// The card for a request that gave up after the model kept sending rounds whose calls could not
/// run, the last of them for `cause`.
pub(crate) fn rejected_rounds(cause: &Cause, context: &CardContext) -> Card {
    let model = &context.model;
    let refusal = match cause {
        Cause::UnusableCalls => {
            return Card::new(
                cause.kind(),
                "The model's tool calls could not be used",
                format!(
                    "{model} kept sending tool calls that could not be used, so nothing was run. \
                     Retry, or pick another model."
                ),
            )
            .retry();
        }
        Cause::Refused(refusal) => refusal,
    };
    let message = match refusal {
        Refusal::Hazard(Found { hazard, culprit }) => {
            let effect = match hazard {
                Hazard::Exits => "end your shell session",
                Hazard::ReplacesShell => "replace your shell, or redirect its input or output",
                Hazard::ExitsOnError => {
                    "make your shell exit, or its prompt fail, when a later command fails"
                }
                Hazard::KillsShell => "kill or stop your shell",
            };
            format!(
                "{model} kept sending a command that would {effect}, so it was not run: \"{}\". \
                 Retry, or ask for it another way.",
                shown(culprit)
            )
        }
        Refusal::NothingToRun { command } => format!(
            "{model} kept sending a command line with no command in it, which would have run \
             without asking you, so it was not run: \"{}\". Retry, or pick another model.",
            shown(command)
        ),
    };
    Card::new(
        format!("refused_command.{}", refusal.kind()),
        "The model's command was not run",
        message,
    )
    .retry()
}

/// The most characters of a command a card shows.
const MAX_SHOWN_CHARS: usize = 100;

/// `command` on one line, cut at [`MAX_SHOWN_CHARS`].
fn shown(command: &str) -> String {
    let line = command.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_SHOWN_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

pub(crate) fn tool_not_offered(context: &CardContext) -> Card {
    Card::new(
        "tool_not_offered",
        "The model tried to use a tool",
        format!(
            "{} tried to use a tool that is not available in this pane, so nothing was run. \
             Retry, or ask for something that needs no tools here.",
            context.model
        ),
    )
    .retry()
}

pub(crate) fn unsupported_input(kind: &str) -> Card {
    Card::new(
        format!("unsupported_input.{kind}"),
        "Not supported yet",
        "This kind of request is not supported when the agent talks to a model endpoint \
         directly."
            .to_owned(),
    )
}

pub(crate) fn nothing_to_resume() -> Card {
    Card::new(
        "nothing_to_resume",
        "Nothing to retry",
        "This conversation has no question for the model yet. Ask one to continue.".to_owned(),
    )
}

/// The card for a compaction whose model call answered without any text.
pub(crate) fn no_summary(context: &CardContext) -> Card {
    Card::new(
        "no_summary",
        "The conversation was not summarized",
        format!(
            "{} answered without a summary, so the conversation was not compacted. Try again, or \
             pick another model.",
            context.model
        ),
    )
    .retry()
}

pub(crate) fn nothing_to_compact() -> Card {
    Card::new(
        "nothing_to_compact",
        "Nothing to compact",
        "The model has answered nothing since the conversation started or was last compacted, so \
         there is nothing to summarize."
            .to_owned(),
    )
}

pub(crate) fn compact_while_command_runs() -> Card {
    Card::new(
        "compact_while_command_runs",
        "Cannot compact yet",
        "The agent is watching a command that is still running. Compact the conversation once the \
         command ends."
            .to_owned(),
    )
}

pub(crate) fn missing_root_task() -> Card {
    Card::new(
        "missing_root_task",
        "The conversation cannot be continued",
        "The conversation history has no root task. Start a new conversation.".to_owned(),
    )
}
