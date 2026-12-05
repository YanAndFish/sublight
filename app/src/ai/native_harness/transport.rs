//! The harness's HTTP client. It is its own, so no header, hook or credential of the client that
//! talks to the server can reach a model endpoint.

use std::error::Error;
use std::io;
use std::iter::successors;
use std::sync::OnceLock;

use async_compat::{Compat, CompatExt as _};
use async_trait::async_trait;
use futures::{StreamExt as _, stream};
use reqwest::redirect;
use sublight_harness::{HeaderValue, HttpRequest, HttpResponse, Transport, TransportError};

pub(super) struct HttpTransport {
    client: reqwest::Client,
}

impl HttpTransport {
    /// The transport on the client the process shares.
    pub(super) fn shared() -> Self {
        static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
        let client = CLIENT.get_or_init(|| {
            client_builder()
                .build()
                .expect("the model endpoint client builds")
        });
        Self {
            client: client.clone(),
        }
    }
}

fn client_builder() -> reqwest::ClientBuilder {
    // A redirect would take the prompt, and on the same host the key, to an address the user did
    // not configure; the harness reports the redirect status instead.
    reqwest::Client::builder().redirect(redirect::Policy::none())
}

#[async_trait]
impl Transport for HttpTransport {
    async fn post(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let HttpRequest { url, headers, body } = request;
        let mut builder = self.client.post(url).body(body);
        for (name, value) in &headers {
            builder = builder.header(*name, wire_header_value(name, value)?);
        }
        // reqwest needs a Tokio reactor, which the executor polling the harness may not provide.
        let response = Compat::new(async move { builder.send().await })
            .await
            .map_err(|error| classify(&error))?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect();
        let body = stream::unfold(response.bytes_stream().boxed(), |mut chunks| async move {
            let chunk = chunks.next().compat().await?;
            Some((chunk.map_err(|_| TransportError::Read), chunks))
        })
        .boxed();
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

fn wire_header_value(
    name: &str,
    value: &HeaderValue,
) -> Result<reqwest::header::HeaderValue, TransportError> {
    let mut wire = reqwest::header::HeaderValue::from_str(value.expose()).map_err(|_| {
        log::warn!("Not sending a model request whose {name} header is not a valid header value");
        TransportError::ConnectFailed
    })?;
    wire.set_sensitive(match value {
        HeaderValue::Plain(_) => false,
        HeaderValue::Sensitive(_) => true,
    });
    Ok(wire)
}

/// Why a request failed before its response headers arrived. reqwest's own message names the
/// URL, so only the error's kind is kept.
fn classify(error: &reqwest::Error) -> TransportError {
    let io_kind = successors(error.source(), |&error| error.source())
        .find_map(|error| error.downcast_ref::<io::Error>())
        .map(io::Error::kind);
    if error.is_dns() {
        TransportError::HostNotFound
    } else if io_kind == Some(io::ErrorKind::ConnectionRefused) {
        TransportError::ConnectionRefused
    } else if error.is_timeout() {
        TransportError::Timeout
    } else if error.is_connect() {
        TransportError::ConnectFailed
    } else {
        // Connected, but the connection broke before a response came back.
        TransportError::Read
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
