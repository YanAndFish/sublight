use std::time::{Duration, SystemTime};

use serde_json::json;

use super::{Failure, from_status, from_stream_error, parse_error_body, retry_after};
use crate::chat_completions::wire::WireError;
use crate::reason::EndpointReason;

fn classify(status: u16, body: &str) -> Failure {
    from_status(status, None, &parse_error_body(body.as_bytes()), None)
}

fn said(text: &str) -> Option<EndpointReason> {
    Some(EndpointReason::new(text, None).unwrap())
}

#[test]
fn statuses_and_bodies_map_to_failures() {
    let cases = [
        (401, "", Failure::Unauthorized { status: Some(401) }),
        (403, "", Failure::Unauthorized { status: Some(403) }),
        (
            400,
            r#"{"error":{"message":"x","code":"context_length_exceeded"}}"#,
            Failure::ContextOverflow { reason: said("x") },
        ),
        (
            400,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens."}}"#,
            Failure::ContextOverflow {
                reason: said("This model's maximum context length is 8192 tokens."),
            },
        ),
        (
            413,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long"}}"#,
            Failure::ContextOverflow {
                reason: said("prompt is too long"),
            },
        ),
        (
            400,
            r#"{"error":"the request exceeds the available context size, try increasing it"}"#,
            Failure::ContextOverflow {
                reason: said("the request exceeds the available context size, try increasing it"),
            },
        ),
        (
            413,
            "Payload Too Large",
            Failure::Rejected {
                status: 413,
                reason: None,
            },
        ),
        (
            404,
            r#"{"error":"model \"llama9\" not found, try pulling it first"}"#,
            Failure::ModelNotFound {
                reason: said(r#"model "llama9" not found, try pulling it first"#),
            },
        ),
        (
            404,
            r#"{"detail":"Not Found"}"#,
            Failure::EndpointNotFound {
                reason: said("Not Found"),
            },
        ),
        (
            404,
            "<html>Not Found</html>",
            Failure::EndpointNotFound { reason: None },
        ),
        (
            400,
            r#"{"error":{"message":"invalid model ID","code":null}}"#,
            Failure::ModelNotFound {
                reason: said("invalid model ID"),
            },
        ),
        (
            422,
            r#"{"message":"The model gpt-9 does not exist"}"#,
            Failure::ModelNotFound {
                reason: said("The model gpt-9 does not exist"),
            },
        ),
        (
            400,
            "nope",
            Failure::Rejected {
                status: 400,
                reason: None,
            },
        ),
        (
            402,
            r#"{"error":{"message":"Top up to continue.","code":"insufficient_balance"}}"#,
            Failure::Rejected {
                status: 402,
                reason: said("Top up to continue."),
            },
        ),
        (
            418,
            "",
            Failure::Rejected {
                status: 418,
                reason: None,
            },
        ),
        (
            429,
            r#"{"error":{"message":"context length rate"}}"#,
            Failure::Unavailable {
                status: Some(429),
                retry_after: None,
                reason: said("context length rate"),
            },
        ),
        (
            502,
            "",
            Failure::Unavailable {
                status: Some(502),
                retry_after: None,
                reason: None,
            },
        ),
    ];
    for (status, body, expected) in cases {
        assert_eq!(classify(status, body), expected, "{status} {body}");
    }
}

#[test]
fn stream_errors_use_a_numeric_code_as_the_status() {
    assert_eq!(
        from_stream_error(&stream_error(Some(401), "bad key"), None),
        Failure::Unauthorized { status: Some(401) }
    );
    assert_eq!(
        from_stream_error(&stream_error(None, "prompt is too long"), None),
        Failure::ContextOverflow {
            reason: said("prompt is too long"),
        }
    );
    assert_eq!(
        from_stream_error(&stream_error(Some(1001), "provider error"), None),
        Failure::Unavailable {
            status: None,
            retry_after: None,
            reason: said("provider error"),
        }
    );
    assert!(from_stream_error(&stream_error(None, "overloaded"), None).is_transient());
}

fn stream_error(status: Option<u16>, message: &str) -> WireError {
    WireError {
        status,
        message: message.to_owned(),
        ..Default::default()
    }
}

fn error_body(message: &str) -> String {
    json!({ "error": { "message": message } }).to_string()
}

#[test]
fn a_message_that_rejects_the_credentials_is_unauthorized() {
    let messages = [
        "Incorrect API key provided: sk-ab***wxyz",
        "Invalid API Key",
        "The API key is not valid. Check it and try again.",
        "API key expired. Please renew the API key.",
        "Request rejected: API_KEY_INVALID",
        "invalid x-api-key",
        "Authentication failed for this request",
        "Unauthorized",
    ];
    for message in messages {
        assert_eq!(
            from_stream_error(&stream_error(None, message), None),
            Failure::Unauthorized { status: None },
            "{message}"
        );
        for status in [400, 404, 413, 422] {
            assert_eq!(
                classify(status, &error_body(message)),
                Failure::Unauthorized {
                    status: Some(status),
                },
                "{status}: {message}"
            );
            assert_eq!(
                classify(status, message),
                Failure::Unauthorized {
                    status: Some(status),
                },
                "unstructured {status}: {message}"
            );
        }
    }

    let overlapping = [
        (
            400,
            r#"{"error":{"code":"invalid_api_key","message":"prompt is too long"}}"#,
        ),
        (
            413,
            r#"{"error":{"type":"authentication_error","message":"prompt is too long"}}"#,
        ),
        (
            404,
            r#"{"error":{"code":"invalid_api_key","message":"The model does not exist"}}"#,
        ),
        (
            422,
            r#"{"error":{"type":"permission_error","message":"The model does not exist"}}"#,
        ),
    ];
    for (status, body) in overlapping {
        assert_eq!(
            classify(status, body),
            Failure::Unauthorized {
                status: Some(status),
            },
            "{status}: {body}"
        );
    }
}

#[test]
fn a_retryable_status_keeps_its_class_whatever_the_message_says() {
    let message = "Invalid API key for the upstream provider; authentication failed";
    for status in [408, 409, 429, 500, 503] {
        let failure = classify(status, &error_body(message));
        assert!(failure.is_transient(), "{status}: {failure:?}");
        let failure = from_stream_error(&stream_error(Some(status), message), None);
        assert!(failure.is_transient(), "stream {status}: {failure:?}");
    }
}

#[test]
fn a_message_that_only_mentions_a_key_is_not_unauthorized() {
    let messages = [
        "Rate limit reached for API key sk-ab***wxyz: 3 requests per minute.",
        "Quota exceeded for this API key; it resets in an hour.",
        "The service is overloaded; requests with your key are queued.",
    ];
    for message in messages {
        assert_eq!(
            from_stream_error(&stream_error(None, message), None),
            Failure::Unavailable {
                status: None,
                retry_after: None,
                reason: said(message),
            },
            "{message}"
        );
    }
    assert_eq!(
        classify(402, &error_body("This API key has no credits left.")),
        Failure::Rejected {
            status: 402,
            reason: said("This API key has no credits left."),
        }
    );
}

#[test]
fn a_404_or_a_missing_model_whose_text_names_image_input_is_a_rejected_request() {
    let no_images = "this model does not support image input";
    let cases = [
        (404, error_body(no_images), said(no_images)),
        (404, no_images.to_owned(), None),
        (
            404,
            error_body("this route does not accept images"),
            said("this route does not accept images"),
        ),
        (
            400,
            error_body("model test-model not found for image_url parts"),
            said("model test-model not found for image_url parts"),
        ),
        (
            422,
            error_body("the model does not exist with image input"),
            said("the model does not exist with image input"),
        ),
    ];
    for (status, body, reason) in cases {
        assert_eq!(
            classify(status, &body),
            Failure::Rejected { status, reason },
            "{status} {body}"
        );
    }
}

#[test]
fn a_model_whose_name_holds_image_is_still_not_found() {
    let message = r#"model "gpt-image-9" not found"#;

    assert_eq!(
        classify(404, &error_body(message)),
        Failure::ModelNotFound {
            reason: said(message),
        }
    );
}

#[test]
fn debug_output_leaves_the_reason_out() {
    let failure = classify(400, r#"{"error":{"message":"detail-only-for-the-card"}}"#);

    assert!(matches!(
        failure,
        Failure::Rejected {
            reason: Some(_),
            ..
        }
    ));
    assert!(!format!("{failure:?}").contains("detail-only-for-the-card"));
    assert!(!format!("{failure:#?}").contains("detail-only-for-the-card"));
    let error = parse_error_body(br#"{"error":{"message":"detail-only-for-the-card"}}"#);
    assert!(!format!("{error:?}").contains("detail-only-for-the-card"));
}

#[test]
fn only_retryable_failures_are_transient() {
    assert!(Failure::Timeout.is_transient());
    assert!(Failure::Incomplete.is_transient());
    assert!(Failure::ReadFailed.is_transient());
    assert!(!Failure::ConnectionRefused.is_transient());
    assert!(!Failure::ContextOverflow { reason: None }.is_transient());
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
