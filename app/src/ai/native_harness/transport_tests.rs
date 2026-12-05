use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

use bytes::Bytes;
use futures::executor::block_on;
use reqwest::dns::{Name, Resolve, Resolving};
use sublight_harness::Secret;
use url::Url;

use super::*;

/// The production client, reaching loopback servers directly whatever proxy the environment
/// names.
fn transport() -> HttpTransport {
    HttpTransport {
        client: client_builder().no_proxy().build().unwrap(),
    }
}

fn request(url: &str) -> HttpRequest {
    HttpRequest {
        url: Url::parse(url).unwrap(),
        headers: vec![(
            "Authorization",
            HeaderValue::Sensitive(Secret::new("Bearer sk-fake-transport-test-key")),
        )],
        body: Bytes::from_static(b"{}"),
    }
}

fn post_error(transport: HttpTransport, url: &str) -> Option<TransportError> {
    block_on(transport.post(request(url))).err()
}

#[test]
fn a_closed_port_refuses_the_connection() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_eq!(
        post_error(transport(), &format!("http://127.0.0.1:{port}/v1")),
        Some(TransportError::ConnectionRefused)
    );
}

struct NoSuchHost;

impl Resolve for NoSuchHost {
    fn resolve(&self, _: Name) -> Resolving {
        Box::pin(async { Err(io::Error::other("no such host").into()) })
    }
}

/// Resolution goes through a stand-in resolver: some networks answer every name.
#[test]
fn a_name_that_does_not_resolve_is_a_host_not_found() {
    let transport = HttpTransport {
        client: client_builder()
            .no_proxy()
            .dns_resolver(NoSuchHost)
            .build()
            .unwrap(),
    };
    assert_eq!(
        post_error(transport, "http://models.example.invalid/v1"),
        Some(TransportError::HostNotFound)
    );
}

#[test]
fn a_redirect_is_returned_instead_of_followed() {
    let mut elsewhere = mockito::Server::new();
    let followed = elsewhere
        .mock("POST", mockito::Matcher::Any)
        .expect(0)
        .create();
    let mut endpoint = mockito::Server::new();
    endpoint
        .mock("POST", "/v1")
        .with_status(307)
        .with_header("location", &format!("{}/v1", elsewhere.url()))
        .create();

    let response = block_on(transport().post(request(&format!("{}/v1", endpoint.url()))))
        .expect("the redirect is a response");
    assert_eq!(response.status, 307);
    followed.assert();
}

/// Reads one request's head from `connection`.
fn read_request_head(connection: &mut TcpStream) {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        connection.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
}

#[test]
fn dropping_the_body_closes_the_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (closed_sender, closed) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        read_request_head(&mut connection);
        let mut body = [0; 2];
        connection.read_exact(&mut body).unwrap();
        // A stream that would never end on its own.
        connection
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                  transfer-encoding: chunked\r\n\r\n6\r\ndata: \r\n",
            )
            .unwrap();
        let mut rest = [0; 16];
        let _ = closed_sender.send(matches!(connection.read(&mut rest), Ok(0) | Err(_)));
    });

    let mut response = block_on(transport().post(request(&format!("http://127.0.0.1:{port}/v1"))))
        .expect("the headers arrive");
    assert_eq!(response.status, 200);
    assert_eq!(
        block_on(response.body.next()),
        Some(Ok(Bytes::from_static(b"data: ")))
    );
    drop(response);
    assert_eq!(closed.recv_timeout(Duration::from_secs(10)), Ok(true));
}
