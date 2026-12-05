use std::time::{Duration, SystemTime};

use super::{Failure, from_status, from_stream_error, parse_error_body, retry_after};
use crate::chat_completions::wire::WireError;

fn classify(status: u16, body: &str) -> Failure {
    from_status(status, None, &parse_error_body(body.as_bytes()))
}

#[test]
fn statuses_and_bodies_map_to_failures() {
    let cases = [
        (401, "", Failure::Unauthorized { status: 401 }),
        (403, "", Failure::Unauthorized { status: 403 }),
        (
            400,
            r#"{"error":{"message":"x","code":"context_length_exceeded"}}"#,
            Failure::ContextOverflow,
        ),
        (
            400,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens."}}"#,
            Failure::ContextOverflow,
        ),
        (
            413,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long"}}"#,
            Failure::ContextOverflow,
        ),
        (
            400,
            r#"{"error":"the request exceeds the available context size, try increasing it"}"#,
            Failure::ContextOverflow,
        ),
        (413, "Payload Too Large", Failure::Rejected { status: 413 }),
        (
            404,
            r#"{"error":"model \"llama9\" not found, try pulling it first"}"#,
            Failure::ModelNotFound,
        ),
        (404, r#"{"detail":"Not Found"}"#, Failure::EndpointNotFound),
        (
            400,
            r#"{"error":{"message":"invalid model ID","code":null}}"#,
            Failure::ModelNotFound,
        ),
        (
            422,
            r#"{"message":"The model gpt-9 does not exist"}"#,
            Failure::ModelNotFound,
        ),
        (400, "nope", Failure::Rejected { status: 400 }),
        (418, "", Failure::Rejected { status: 418 }),
        (
            429,
            r#"{"error":{"message":"context length rate"}}"#,
            Failure::Unavailable {
                status: Some(429),
                retry_after: None,
            },
        ),
        (
            502,
            "",
            Failure::Unavailable {
                status: Some(502),
                retry_after: None,
            },
        ),
    ];
    for (status, body, expected) in cases {
        assert_eq!(classify(status, body), expected, "{status} {body}");
    }
}

#[test]
fn stream_errors_use_a_numeric_code_as_the_status() {
    let error = |status: Option<u16>, message: &str| WireError {
        status,
        code: None,
        message: message.to_owned(),
    };

    assert_eq!(
        from_stream_error(&error(Some(401), "bad key")),
        Failure::Unauthorized { status: 401 }
    );
    assert_eq!(
        from_stream_error(&error(None, "prompt is too long")),
        Failure::ContextOverflow
    );
    assert_eq!(
        from_stream_error(&error(Some(1001), "provider error")),
        Failure::Unavailable {
            status: None,
            retry_after: None
        }
    );
    assert!(from_stream_error(&error(None, "overloaded")).is_transient());
}

#[test]
fn only_retryable_failures_are_transient() {
    assert!(Failure::Timeout.is_transient());
    assert!(Failure::Incomplete.is_transient());
    assert!(Failure::ReadFailed.is_transient());
    assert!(!Failure::ConnectionRefused.is_transient());
    assert!(!Failure::ContextOverflow.is_transient());
    assert!(!Failure::NotAStream.is_transient());
}

#[test]
fn retry_after_reads_milliseconds_seconds_and_dates() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let headers = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];

    assert_eq!(
        retry_after(&headers("Retry-After-Ms", "1500"), now),
        Some(Duration::from_millis(1500))
    );
    assert_eq!(
        retry_after(&headers("retry-after", "12"), now),
        Some(Duration::from_secs(12))
    );
    assert_eq!(
        retry_after(
            &headers("Retry-After", "Fri, 15 Jan 2027 08:00:30 GMT"),
            now
        ),
        Some(Duration::from_secs(30))
    );
    assert_eq!(
        retry_after(
            &headers("Retry-After", "Thu, 01 Jan 1970 00:00:00 GMT"),
            now
        ),
        None
    );
    assert_eq!(retry_after(&headers("retry-after", "soon"), now), None);
    assert_eq!(retry_after(&[], now), None);
}
