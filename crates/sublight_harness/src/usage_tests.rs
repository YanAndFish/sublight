use super::*;

#[test]
fn the_threshold_is_the_users_count_or_ninety_percent_of_the_window_whichever_is_lower() {
    assert_eq!(threshold(256_000, None), 230_400);
    assert_eq!(threshold(256_000, Some(100_000)), 100_000);
    assert_eq!(threshold(256_000, Some(230_399)), 230_399);
    assert_eq!(threshold(256_000, Some(230_401)), 230_400);
    assert_eq!(threshold(256_000, Some(1_000_000)), 230_400);
    assert_eq!(threshold(u32::MAX, None), u64::from(u32::MAX) * 9 / 10);
}

#[test]
fn an_estimate_counts_four_ascii_characters_a_token_and_any_other_character_as_one() {
    let user = |text: &str| ChatMessage::User {
        content: text.to_owned().into(),
    };
    assert_eq!(estimate(&[user("abcd")], &[]), 1);
    assert_eq!(estimate(&[user("abcde")], &[]), 2);
    assert_eq!(estimate(&[user("你好")], &[]), 2);
    assert_eq!(text_tokens("abcd你好"), 3);
    assert_eq!(
        estimate(
            &[
                ChatMessage::System {
                    content: "a".repeat(400),
                },
                ChatMessage::Tool {
                    tool_call_id: "c".to_owned(),
                    content: "b".repeat(400),
                },
            ],
            &[]
        ),
        200
    );
}

#[test]
fn a_record_keeps_the_reported_count_or_else_the_estimate_with_its_flag() {
    let reported = Usage {
        input: 900,
        output: 10,
        cached_input: 0,
    };
    assert_eq!(
        record(Some(reported), 700),
        InputUsage {
            tokens: 900,
            estimated: false,
            estimate: 700
        }
    );
    for none in [
        None,
        Some(Usage {
            input: 0,
            ..reported
        }),
    ] {
        assert_eq!(
            record(none, 700),
            InputUsage {
                tokens: 700,
                estimated: true,
                estimate: 700
            }
        );
    }
}

#[test]
fn the_reported_share_is_of_the_window_and_stops_at_the_whole_window() {
    let latest = |tokens| {
        Some(InputUsage {
            tokens,
            estimated: false,
            estimate: tokens,
        })
    };
    let share = |latest, window| metadata(latest, false, window).context_window_usage;
    assert_eq!(share(latest(64_000), 256_000), 0.25);
    assert_eq!(share(latest(300_000), 256_000), 1.0);
    assert_eq!(share(None, 256_000), 0.0);
    assert!(metadata(None, true, 256_000).summarized);
}
