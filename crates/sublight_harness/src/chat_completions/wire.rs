//! The OpenAI Chat Completions wire format: the request body, and the streamed chunks read
//! leniently, so a field of an unexpected type costs that field rather than the whole chunk.

use std::fmt;
use std::ops::Add;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::ser::SerializeMap as _;
use serde::{Serialize, Serializer};
use serde_json::Value;

/// What sets apart texts that one message joins: a blank line, as the client shows them apart.
pub(crate) const PART_SEPARATOR: &str = "\n\n";

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ChatMessage {
    System {
        content: String,
    },
    User {
        content: UserContent,
    },
    Assistant {
        content: String,
        /// Reasoning sent back with the message.
        reasoning: Option<Reasoning>,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
}

impl ChatMessage {
    pub(crate) fn assistant(content: String) -> Self {
        Self::Assistant {
            content,
            reasoning: None,
            tool_calls: Vec::new(),
        }
    }

    /// The texts the message sends, and how many images.
    pub(crate) fn contents(&self) -> (Vec<&str>, usize) {
        match self {
            Self::System { content } | Self::Tool { content, .. } => (vec![content], 0),
            Self::User { content } => {
                let mut texts = Vec::new();
                let mut images = 0;
                for part in &content.parts {
                    match part {
                        Part::Text(text) => texts.push(text.as_str()),
                        Part::Image(_) => images += 1,
                    }
                }
                (texts, images)
            }
            Self::Assistant {
                content,
                reasoning,
                tool_calls,
            } => {
                let mut texts = vec![content.as_str()];
                texts.extend(reasoning.as_ref().map(|reasoning| reasoning.text.as_str()));
                for call in tool_calls {
                    texts.extend([call.id.as_str(), &call.name, &call.arguments]);
                }
                (texts, 0)
            }
        }
    }
}

/// Reasoning goes back in the field it arrived in.
impl Serialize for ChatMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self {
            Self::System { content } => {
                map.serialize_entry("role", "system")?;
                map.serialize_entry("content", content)?;
            }
            Self::User { content } => {
                map.serialize_entry("role", "user")?;
                map.serialize_entry("content", content)?;
            }
            Self::Assistant {
                content,
                reasoning,
                tool_calls,
            } => {
                map.serialize_entry("role", "assistant")?;
                // An empty text part next to tool calls is refused by some proxies to providers
                // that reject empty text blocks; `null` is what the API documents.
                if content.is_empty() && !tool_calls.is_empty() {
                    map.serialize_entry("content", &None::<&str>)?;
                } else {
                    map.serialize_entry("content", content)?;
                }
                if let Some(Reasoning { field, text }) = reasoning {
                    map.serialize_entry(field.as_str(), text)?;
                }
                if !tool_calls.is_empty() {
                    map.serialize_entry("tool_calls", tool_calls)?;
                }
            }
            Self::Tool {
                tool_call_id,
                content,
            } => {
                map.serialize_entry("role", "tool")?;
                map.serialize_entry("tool_call_id", tool_call_id)?;
                map.serialize_entry("content", content)?;
            }
        }
        map.end()
    }
}

/// The content of a user message: text, with images in between. Text that follows text joins it
/// after [`PART_SEPARATOR`], so content without an image goes out as the plain string and content
/// with one as a list of parts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UserContent {
    parts: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    /// Never empty.
    Text(String),
    Image(Image),
}

impl UserContent {
    /// Adds `text` at the end; empty text adds nothing.
    pub(crate) fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        match self.parts.last_mut() {
            Some(Part::Text(last)) => {
                last.push_str(PART_SEPARATOR);
                last.push_str(text);
            }
            Some(Part::Image(_)) | None => self.parts.push(Part::Text(text.to_owned())),
        }
    }

    pub(crate) fn push_image(&mut self, image: Image) {
        self.parts.push(Part::Image(image));
    }

    pub(crate) fn append(&mut self, other: Self) {
        for part in other.parts {
            match part {
                Part::Text(text) => self.push_text(&text),
                Part::Image(image) => self.push_image(image),
            }
        }
    }

    pub(crate) fn has_images(&self) -> bool {
        self.parts.iter().any(|part| matches!(part, Part::Image(_)))
    }

    /// The text of the content, which leaves the images out.
    pub(crate) fn text(&self) -> String {
        let texts: Vec<_> = self
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                Part::Image(_) => None,
            })
            .collect();
        texts.join(PART_SEPARATOR)
    }

    /// The content with `text` in place of each image.
    pub(crate) fn with_images_as(&self, text: &str) -> Self {
        let mut replaced = Self::default();
        for part in &self.parts {
            match part {
                Part::Text(part) => replaced.push_text(part),
                Part::Image(_) => replaced.push_text(text),
            }
        }
        replaced
    }
}

impl From<String> for UserContent {
    fn from(text: String) -> Self {
        let parts = if text.is_empty() {
            Vec::new()
        } else {
            vec![Part::Text(text)]
        };
        Self { parts }
    }
}

impl Serialize for UserContent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.parts.as_slice() {
            [] => serializer.serialize_str(""),
            [Part::Text(text)] => serializer.serialize_str(text),
            parts => parts.serialize(serializer),
        }
    }
}

impl Serialize for Part {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::Text(text) => {
                map.serialize_entry("type", "text")?;
                map.serialize_entry("text", text)?;
            }
            Self::Image(image) => {
                map.serialize_entry("type", "image_url")?;
                map.serialize_entry("image_url", image)?;
            }
        }
        map.end()
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Image {
    kind: ImageKind,
    /// The image's bytes in base64.
    data: String,
}

impl Image {
    pub(crate) fn new(kind: ImageKind, bytes: &[u8]) -> Self {
        Self {
            kind,
            data: STANDARD.encode(bytes),
        }
    }
}

/// Serializes as the `image_url` member of an image part, whose `url` is a data URL.
impl Serialize for Image {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct DataUrl<'a>(&'a Image);
        impl Serialize for DataUrl<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let Image { kind, data } = self.0;
                serializer.collect_str(&format_args!("data:{};base64,{data}", kind.mime_type()))
            }
        }
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("url", &DataUrl(self))?;
        map.end()
    }
}

/// Leaves the data out.
impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("kind", &self.kind)
            .field("base64_len", &self.data.len())
            .finish()
    }
}

/// The image formats the model input can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageKind {
    Png,
    Jpeg,
    Gif,
    WebP,
}

impl ImageKind {
    const ALL: [Self; 4] = [Self::Png, Self::Jpeg, Self::Gif, Self::WebP];

    pub(crate) fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::WebP => "image/webp",
        }
    }

    /// The kind of image `data` holds, told by its signature.
    pub(crate) fn sniff(data: &[u8]) -> Option<Self> {
        match data {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', ..] => Some(Self::Png),
            [0xFF, 0xD8, 0xFF, ..] => Some(Self::Jpeg),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Self::Gif),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::WebP),
            _ => None,
        }
    }

    /// The kind `mime_type` names, in any case. The client also sends `image/jpg` for JPEG.
    pub(crate) fn from_mime_type(mime_type: &str) -> Option<Self> {
        if mime_type.eq_ignore_ascii_case("image/jpg") {
            return Some(Self::Jpeg);
        }
        Self::ALL
            .into_iter()
            .find(|kind| kind.mime_type().eq_ignore_ascii_case(mime_type))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reasoning {
    pub(crate) field: ReasoningField,
    pub(crate) text: String,
}

/// A tool call in an assistant message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ToolCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) arguments: String,
}

impl Serialize for ToolCall {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Function<'a> {
            name: &'a str,
            arguments: &'a str,
        }
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("type", "function")?;
        map.serialize_entry(
            "function",
            &Function {
                name: &self.name,
                arguments: &self.arguments,
            },
        )?;
        map.end()
    }
}

#[derive(Serialize)]
pub(crate) struct ChatRequest<'a> {
    pub(crate) model: &'a str,
    pub(crate) messages: &'a [ChatMessage],
    pub(crate) stream: bool,
    pub(crate) stream_options: StreamOptions,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub(crate) tools: &'a [ToolDefinition],
}

#[derive(Serialize)]
pub(crate) struct StreamOptions {
    pub(crate) include_usage: bool,
}

/// A function tool offered to the model.
pub(crate) struct ToolDefinition {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    /// The JSON schema of the arguments.
    pub(crate) parameters: Value,
}

impl Serialize for ToolDefinition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Function<'a> {
            name: &'a str,
            description: &'a str,
            parameters: &'a Value,
        }
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("type", "function")?;
        map.serialize_entry(
            "function",
            &Function {
                name: self.name,
                description: self.description,
                parameters: &self.parameters,
            },
        )?;
        map.end()
    }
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
    /// Servers may stream tool calls even when no tools were sent.
    pub(crate) tool_calls: Vec<ToolCallDelta>,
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

    pub(crate) fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.as_str() == name)
    }
}

/// A piece of one streamed tool call. The first piece of a call usually carries its id and name,
/// later ones more of the argument string.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ToolCallDelta {
    pub(crate) index: Option<u64>,
    pub(crate) id: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) arguments: Option<String>,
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

impl Add for Usage {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cached_input: self.cached_input.saturating_add(other.cached_input),
        }
    }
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
            .filter_map(tool_call_delta)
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

/// The piece `delta` carries, or `None` for one with no id, name or arguments, which would
/// otherwise start a call of its own.
fn tool_call_delta(delta: &Value) -> Option<ToolCallDelta> {
    let function = &delta["function"];
    // Some servers send the arguments as an object rather than as its JSON text.
    let arguments = match &function["arguments"] {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        object @ Value::Object(_) => Some(object.to_string()),
        _ => None,
    };
    let id = non_empty_str(&delta["id"]);
    let name = non_empty_str(&function["name"]);
    (id.is_some() || name.is_some() || arguments.is_some()).then(|| ToolCallDelta {
        index: delta["index"].as_u64(),
        id,
        name,
        arguments,
    })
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
