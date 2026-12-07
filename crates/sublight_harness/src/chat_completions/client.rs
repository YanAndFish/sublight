//! One streamed model call.

use std::collections::HashSet;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use async_stream::stream;
use bytes::Bytes;
use futures::future::{Either, select};
use futures::stream::BoxStream;
use futures::{Stream, StreamExt as _};

use super::error::{self, Failure};
use super::sse::{DataLines, LineTooLong};
use super::wire::{
    ChatMessage, ChatRequest, FinishReason, Payload, ReasoningField, StreamOptions, ToolCallKey,
    Usage, parse_payload,
};
use crate::transport::{HeaderValue, HttpRequest, HttpResponse, Transport, TransportError};
use crate::{Clock, ResolvedEndpoint, Secret};

/// How long the endpoint may take to send response headers.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long the endpoint may stay silent between two body chunks.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(900);
const ERROR_BODY_LIMIT: usize = 64 * 1024;
/// How long reading an error response's body may take. A body that is slower loses the rest of its
/// text, not the turn.
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) enum Step {
    /// The endpoint answered with a status, success or not.
    Responded,
    Delta(Delta),
    Finished {
        usage: Option<Usage>,
    },
    Failed(Failure),
}

pub(crate) enum Delta {
    Text(String),
    Reasoning(ReasoningField, String),
}

pub(crate) fn chat_request(
    endpoint: &ResolvedEndpoint,
    messages: &[ChatMessage],
    user_agent: &str,
) -> HttpRequest {
    let body = serde_json::to_vec(&ChatRequest {
        model: endpoint.model(),
        messages,
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
    })
    .expect("the request body holds only strings and booleans");
    let mut headers = vec![
        (
            "Content-Type",
            HeaderValue::Plain("application/json".to_owned()),
        ),
        ("Accept", HeaderValue::Plain("text/event-stream".to_owned())),
        ("User-Agent", HeaderValue::Plain(user_agent.to_owned())),
    ];
    if let Some(key) = endpoint.api_key() {
        headers.push((
            "Authorization",
            HeaderValue::Sensitive(Secret::new(format!("Bearer {}", key.expose()))),
        ));
    }
    HttpRequest {
        url: endpoint.chat_completions_url(),
        headers,
        body: Bytes::from(body),
    }
}

/// Sends `request` and streams what the model produces, after [`Step::Responded`] when the
/// endpoint answers, ending with exactly one [`Step::Finished`] or [`Step::Failed`]. `key` is the
/// key `request` carries, which a failure's reason must not repeat.
pub(crate) fn attempt(
    transport: Arc<dyn Transport>,
    clock: Arc<dyn Clock>,
    request: HttpRequest,
    key: Option<Secret>,
) -> impl Stream<Item = Step> + Send + 'static {
    stream! {
        let response = match within(&*clock, RESPONSE_TIMEOUT, transport.post(request)).await {
            None => {
                yield Step::Failed(Failure::Timeout);
                return;
            }
            Some(Err(error)) => {
                yield Step::Failed(error.into());
                return;
            }
            Some(Ok(response)) => response,
        };
        yield Step::Responded;
        let HttpResponse { status, headers, mut body } = response;
        if !(200..300).contains(&status) {
            let retry_after = error::retry_after(&headers, clock.now());
            let error_body = read_error_body(&*clock, &mut body).await;
            yield Step::Failed(error::from_status(
                status,
                retry_after,
                &error::parse_error_body(&error_body),
                key.as_ref(),
            ));
            return;
        }
        let mut lines = DataLines::default();
        let mut reading = Reading::default();
        loop {
            let (payloads, body_end) = match within(&*clock, CHUNK_TIMEOUT, body.next()).await {
                None => (Vec::new(), Some(End::Broken(Failure::Timeout))),
                Some(None) => (lines.finish().into_iter().collect(), Some(End::BodyEnded)),
                Some(Some(Err(error))) => (Vec::new(), Some(End::Broken(error.into()))),
                Some(Some(Ok(bytes))) => match lines.push(&bytes) {
                    Ok(payloads) => (payloads, None),
                    Err(LineTooLong) => (Vec::new(), Some(End::Broken(Failure::NotAStream))),
                },
            };
            for payload in payloads {
                let (deltas, end) = reading.accept(&payload, key.as_ref());
                for delta in deltas {
                    yield Step::Delta(delta);
                }
                if let Some(end) = end {
                    yield reading.finish(end);
                    return;
                }
            }
            if let Some(end) = body_end {
                yield reading.finish(end);
                return;
            }
        }
    }
}

async fn within<T>(
    clock: &dyn Clock,
    limit: Duration,
    future: impl Future<Output = T>,
) -> Option<T> {
    let future = pin!(future);
    match select(future, clock.sleep(limit)).await {
        Either::Left((value, _)) => Some(value),
        Either::Right(((), _)) => None,
    }
}

async fn read_error_body(
    clock: &dyn Clock,
    body: &mut BoxStream<'static, Result<Bytes, TransportError>>,
) -> Vec<u8> {
    let mut read = Vec::new();
    let reading = async {
        while let Some(Ok(bytes)) = body.next().await {
            let room = ERROR_BODY_LIMIT - read.len();
            read.extend_from_slice(&bytes[..bytes.len().min(room)]);
            if read.len() == ERROR_BODY_LIMIT {
                break;
            }
        }
    };
    within(clock, ERROR_BODY_TIMEOUT, reading).await;
    read
}

/// How a body stopped being read.
enum End {
    /// The `[DONE]` sentinel.
    Done,
    BodyEnded,
    /// A read error, a timeout, or a line too long to be a chunk.
    Broken(Failure),
    /// An error object inside the stream.
    Error(Failure),
}

/// What the stream has told so far.
#[derive(Default)]
struct Reading {
    saw_chunk: bool,
    finish_reason: Option<FinishReason>,
    usage: Option<Usage>,
    ignored_tool_calls: HashSet<ToolCallKey>,
}

impl Reading {
    fn accept(&mut self, payload: &str, key: Option<&Secret>) -> (Vec<Delta>, Option<End>) {
        let chunk = match parse_payload(payload) {
            Payload::Chunk(chunk) => chunk,
            Payload::Done => return (Vec::new(), Some(End::Done)),
            Payload::Ignored => return (Vec::new(), None),
        };
        self.saw_chunk = true;
        self.usage = chunk.usage.or(self.usage);
        self.finish_reason = chunk.finish_reason.or(self.finish_reason);
        self.ignored_tool_calls.extend(chunk.tool_calls);
        let mut deltas = Vec::new();
        if let Some((field, text)) = chunk.reasoning {
            deltas.push(Delta::Reasoning(field, text));
        }
        if let Some(text) = chunk.text {
            deltas.push(Delta::Text(text));
        }
        let end = chunk
            .error
            .map(|error| End::Error(error::from_stream_error(&error, key)));
        (deltas, end)
    }

    fn finish(&self, end: End) -> Step {
        if !self.ignored_tool_calls.is_empty() {
            log::debug!(
                "Ignored {} tool call(s) the model streamed without being offered tools",
                self.ignored_tool_calls.len()
            );
        }
        let failure = match (end, self.finish_reason) {
            (End::Error(failure), _) => Some(failure),
            (_, Some(FinishReason::ContentFilter)) => Some(Failure::ContentFiltered),
            (End::Done | End::BodyEnded, None) if !self.saw_chunk => Some(Failure::NotAStream),
            (End::Done, None) => None,
            (
                End::Done | End::BodyEnded | End::Broken(_),
                Some(
                    FinishReason::Stop
                    | FinishReason::Length
                    | FinishReason::ToolCalls
                    | FinishReason::Other,
                ),
            ) => None,
            (End::BodyEnded, None) => Some(Failure::Incomplete),
            (End::Broken(failure), None) => Some(failure),
        };
        if self.finish_reason == Some(FinishReason::Length) {
            log::debug!("The model stopped at its output token limit");
        }
        match failure {
            Some(failure) => Step::Failed(failure),
            None => Step::Finished { usage: self.usage },
        }
    }
}
