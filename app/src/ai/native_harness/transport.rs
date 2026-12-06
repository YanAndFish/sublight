//! The harness's HTTP client. It is its own, so no header, hook or credential of the client that
//! talks to the server can reach a model endpoint.

use std::error::Error;
use std::io;
use std::iter::successors;
use std::sync::OnceLock;

use ai::api_keys::is_local_url;
use async_compat::{Compat, CompatExt as _};
use async_trait::async_trait;
use futures::{StreamExt as _, stream};
use reqwest::redirect;
use sublight_harness::{HeaderValue, HttpRequest, HttpResponse, Transport, TransportError};

#[derive(Clone)]
pub(super) struct HttpTransport {
    /// For endpoints on this computer or a private network. reqwest ignores the exceptions list of
    /// the system proxy, so through it even a loopback request would go to the proxy.
    direct: reqwest::Client,
    /// For every other endpoint, through the proxy the system or the environment names: a cloud
    /// endpoint may be reachable only that way. HTTPS only, since the request carries the key off
    /// this computer and its network.
    proxied: reqwest::Client,
}

impl HttpTransport {
    pub(super) fn shared() -> Self {
        static SHARED: OnceLock<HttpTransport> = OnceLock::new();
        SHARED.get_or_init(|| Self::new(client_builder)).clone()
    }

    /// Builds both clients from `builder`; the direct one drops whatever proxy it names.
    fn new(builder: impl Fn() -> reqwest::ClientBuilder) -> Self {
        Self {
            direct: builder()
                .no_proxy()
                .build()
                .expect("the model endpoint client builds"),
            proxied: builder()
                .https_only(true)
                .build()
                .expect("the model endpoint client builds"),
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
        let client = if is_local_url(&url) {
            &self.direct
        } else {
            &self.proxied
        };
        let mut builder = client.post(url).body(body);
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

/// Why a request failed before its response headers arrived. reqwest's own message names the URL,
/// so only the error's kind is kept.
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
    } else if error.is_connect() || error.is_builder() {
        // A builder error is a request refused before it was sent, such as plain HTTP to a remote
        // endpoint.
        TransportError::ConnectFailed
    } else {
        // Connected, but the connection broke before a response came back.
        TransportError::Read
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
