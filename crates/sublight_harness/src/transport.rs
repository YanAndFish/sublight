//! The HTTP boundary. The app supplies the implementation; the harness decides what to send and how
//! to read the answer.

use std::fmt;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;
use url::Url;

use crate::Secret;

#[async_trait]
pub trait Transport: Send + Sync {
    /// Sends a POST request and resolves once the response headers have arrived. Dropping the
    /// returned body must cancel the response: close an HTTP/1 connection, or reset an HTTP/2
    /// stream.
    async fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError>;
}

#[derive(Clone)]
pub struct HttpRequest {
    pub url: Url,
    pub headers: Vec<(&'static str, HeaderValue)>,
    pub body: Bytes,
}

#[derive(Clone)]
pub enum HeaderValue {
    Plain(String),
    /// A credential; transports should mark it sensitive so their own logging redacts it.
    Sensitive(Secret),
}

impl HeaderValue {
    pub fn expose(&self) -> &str {
        match self {
            Self::Plain(value) => value,
            Self::Sensitive(secret) => secret.expose(),
        }
    }
}

impl fmt::Debug for HeaderValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plain(value) => fmt::Debug::fmt(value, f),
            Self::Sensitive(secret) => fmt::Debug::fmt(secret, f),
        }
    }
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("host", &self.url.host_str())
            .field("headers", &self.headers)
            .field("body_len", &self.body.len())
            .finish()
    }
}

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: BoxStream<'static, Result<Bytes, TransportError>>,
}

/// Why a request or a body read failed. Carries no free text, so a transport's error message (which
/// often embeds the URL) cannot reach events or logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    #[error("connection refused")]
    ConnectionRefused,
    #[error("host name could not be resolved")]
    HostNotFound,
    #[error("connection could not be established")]
    ConnectFailed,
    #[error("timed out")]
    Timeout,
    #[error("connection failed while reading the response")]
    Read,
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
