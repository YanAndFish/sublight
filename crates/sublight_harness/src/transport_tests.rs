use bytes::Bytes;
use url::Url;

use super::{HeaderValue, HttpRequest};
use crate::Secret;

#[test]
fn debug_output_shows_the_host_but_not_the_address_or_credentials() {
    let request = HttpRequest {
        url: Url::parse("https://api.example.com/v1/secret-path/chat/completions?key=q").unwrap(),
        headers: vec![
            ("User-Agent", HeaderValue::Plain("agent/1".to_owned())),
            (
                "Authorization",
                HeaderValue::Sensitive(Secret::new("Bearer sk-hidden")),
            ),
        ],
        body: Bytes::from_static(b"{\"messages\":[\"private words\"]}"),
    };

    let debug = format!("{request:?}");

    assert!(debug.contains("api.example.com"));
    assert!(debug.contains("agent/1"));
    for hidden in ["secret-path", "key=q", "sk-hidden", "private words"] {
        assert!(!debug.contains(hidden), "{hidden}");
    }
}
