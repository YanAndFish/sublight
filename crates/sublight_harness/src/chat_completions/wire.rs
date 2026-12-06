//! The OpenAI Chat Completions wire format: the request body, and the streamed chunks read
//! leniently, so a field of an unexpected type costs that field rather than the whole chunk.

use std::fmt;

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub(crate) enum ChatMessage {
    System { content: String },
    User { content: String },
    Assistant { content: String },
}

#[derive(Serialize)]
pub(crate) struct ChatRequest<'a> {
    pub(crate) model: &'a str,
    pub(crate) messages: &'a [ChatMessage],
    pub(crate) stream: bool,
    pub(crate) stream_options: StreamOptions,
}

#[derive(Serialize)]
pub(crate) struct StreamOptions {
    pub(crate) include_usage: bool,
}

/// One `data:` payload.
pub(crate) enum Payload {
    Chunk(Chunk),
    /// The `[DONE]` sentinel.
    Done,
    /// `null`, or text that is not a JSON object.
    Ignored,
}

#[derive(Debug, Default)]
pub(crate) struct Chunk {
    pub(crate) text: Option<String>,
    pub(crate) reasoning: Option<(ReasoningField, String)>,
    /// The tool calls this chunk extends. Servers may stream them even when no tools were sent.
    pub(crate) tool_calls: Vec<ToolCallKey>,
    pub(crate) finish_reason: Option<FinishReason>,
    pub(crate) usage: Option<Usage>,
    pub(crate) error: Option<WireError>,
}

/// The non-standard delta field a server streams reasoning in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReasoningField {
    ReasoningContent,
    Reasoning,
    ReasoningText,
}

impl ReasoningField {
    const ALL: [Self; 3] = [Self::ReasoningContent, Self::Reasoning, Self::ReasoningText];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ReasoningContent => "reasoning_content",
            Self::Reasoning => "reasoning",
            Self::ReasoningText => "reasoning_text",
        }
    }
}

/// Identifies the tool call a delta belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ToolCallKey {
    Index(u64),
    /// For a server that omits the index.
    Id(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FinishReason {
    Stop,
    Length,
    ContentFilter,
    ToolCalls,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) cached_input: u64,
}

/// An error object, from an error response body or embedded in the stream. Its text reaches a card
/// only as an [`EndpointReason`](crate::reason::EndpointReason) and is never logged: servers echo
/// parts of the key in it.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct WireError {
    /// The HTTP status a numeric `code` carries.
    pub(crate) status: Option<u16>,
    pub(crate) code: Option<String>,
    pub(crate) message: String,
    /// Whether `message` is the raw text of a body that held no error object, such as an HTML page
    /// from a proxy. Classification reads it; a card never quotes it.
    pub(crate) unstructured: bool,
}

/// Leaves the message out.
impl fmt::Debug for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireError")
            .field("status", &self.status)
            .field("code", &self.code)
            .field("unstructured", &self.unstructured)
            .finish_non_exhaustive()
    }
}

pub(crate) fn parse_payload(data: &str) -> Payload {
    let data = data.trim();
    if data == "[DONE]" {
        return Payload::Done;
    }
    match serde_json::from_str::<Value>(data) {
        Ok(Value::Object(object)) => Payload::Chunk(chunk(&Value::Object(object))),
        Ok(_) | Err(_) => Payload::Ignored,
    }
}

fn chunk(value: &Value) -> Chunk {
    let choices = value["choices"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let choice = choices.first().unwrap_or(&Value::Null);
    let delta = &choice["delta"];
    let usage = usage(&value["usage"]).or_else(|| {
        choices
            .iter()
            .rev()
            .find_map(|choice| usage(&choice["usage"]))
    });
    Chunk {
        text: non_empty_str(&delta["content"]),
        reasoning: ReasoningField::ALL
            .into_iter()
            .find_map(|field| non_empty_str(&delta[field.as_str()]).map(|text| (field, text))),
        tool_calls: delta["tool_calls"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(tool_call_key)
            .collect(),
        finish_reason: non_empty_str(&choice["finish_reason"])
            .as_deref()
            .map(finish_reason),
        usage,
        error: wire_error(&value["error"]),
    }
}

fn non_empty_str(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn tool_call_key(delta: &Value) -> Option<ToolCallKey> {
    match delta["index"].as_u64() {
        Some(index) => Some(ToolCallKey::Index(index)),
        None => non_empty_str(&delta["id"]).map(ToolCallKey::Id),
    }
}

fn finish_reason(reason: &str) -> FinishReason {
    match reason {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "content_filter" => FinishReason::ContentFilter,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        _ => FinishReason::Other,
    }
}

fn usage(value: &Value) -> Option<Usage> {
    value.as_object().filter(|usage| !usage.is_empty())?;
    Some(Usage {
        input: count(&value["prompt_tokens"]),
        output: count(&value["completion_tokens"]),
        cached_input: count(&value["prompt_tokens_details"]["cached_tokens"]),
    })
}

fn count(value: &Value) -> u64 {
    value
        .as_u64()
        .or_else(|| value.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64))
        .unwrap_or_default()
}

/// Reads an `error` member: an object with `message`, `code` and `type`, or a bare string.
pub(crate) fn wire_error(value: &Value) -> Option<WireError> {
    match value {
        Value::String(message) => Some(WireError {
            message: message.clone(),
            ..Default::default()
        }),
        Value::Object(_) => {
            let numeric_code = value["code"]
                .as_u64()
                .or_else(|| value["code"].as_str().and_then(|code| code.parse().ok()));
            let code = non_empty_str(&value["code"])
                .filter(|_| numeric_code.is_none())
                .or_else(|| non_empty_str(&value["type"]));
            Some(WireError {
                status: numeric_code.and_then(|code| u16::try_from(code).ok()),
                code,
                message: value["message"].as_str().unwrap_or_default().to_owned(),
                unstructured: false,
            })
        }
        _ => None,
    }
}
