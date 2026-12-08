use api::grep_result::success::GrepFileMatch;
use api::grep_result::success::grep_file_match::GrepLineMatch;
use api::grep_result::{Error, Result as Found, Success};
use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{NO_MATCHES, TOOL};

/// The queries and the path of the action the arguments become.
fn parsed(arguments: Value) -> Result<(Vec<String>, String), String> {
    let Value::Object(arguments) = arguments else {
        panic!("the test passes an object");
    };
    match (TOOL.parse)(&arguments)? {
        Action::Grep(grep) => Ok((grep.queries, grep.path)),
        other => panic!("expected Grep, got {other:?}"),
    }
}

/// A successful result with each `(path, line numbers)` as the client sends it.
fn found(files: &[(&str, &[u32])]) -> Outcome {
    Outcome::Grep(api::GrepResult {
        result: Some(Found::Success(Success {
            matched_files: files
                .iter()
                .map(|(path, lines)| GrepFileMatch {
                    file_path: (*path).to_owned(),
                    matched_lines: lines
                        .iter()
                        .map(|line_number| GrepLineMatch {
                            line_number: *line_number,
                        })
                        .collect(),
                })
                .collect(),
        })),
    })
}

fn failed(message: &str) -> Outcome {
    Outcome::Grep(api::GrepResult {
        result: Some(Found::Error(Error {
            message: message.to_owned(),
        })),
    })
}

fn rendered(outcome: &Outcome) -> String {
    (TOOL.render)(outcome, &Map::new()).expect("a Grep result renders")
}

#[test]
fn the_model_sees_queries_and_an_optional_path() {
    assert_eq!(TOOL.name, "grep");
    assert_eq!(TOOL.declared_as, api::ToolType::Grep);
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["queries"]));
    assert_eq!(schema["properties"]["queries"]["type"], "array");
    assert_eq!(schema["properties"]["queries"]["minItems"], 1);
    assert_eq!(schema["properties"]["queries"]["items"]["type"], "string");
    assert_eq!(schema["properties"]["path"]["type"], "string");
}

#[test]
fn several_queries_go_out_as_one_pattern_that_matches_any_of_them() {
    assert_eq!(
        parsed(json!({ "queries": ["fn main", "^impl .* for", "x|y"] })),
        Ok((
            vec!["(fn main)|(^impl .* for)|(x|y)".to_owned()],
            ".".to_owned()
        ))
    );
}

#[test]
fn a_query_that_starts_with_a_dash_goes_out_in_a_group() {
    assert_eq!(
        parsed(json!({ "queries": ["-> Result"] })),
        Ok((vec!["(-> Result)".to_owned()], ".".to_owned()))
    );
}

#[test]
fn the_arguments_become_a_grep_action_searching_the_working_directory_by_default() {
    assert_eq!(
        parsed(json!({ "queries": ["fn main"], "path": "/repo/src/lib.rs" })),
        Ok((vec!["fn main".to_owned()], "/repo/src/lib.rs".to_owned()))
    );
    for left_out in [
        json!({ "queries": [" "] }),
        json!({ "queries": [" "], "path": null }),
        json!({ "queries": [" "], "path": "" }),
    ] {
        assert_eq!(
            parsed(left_out.clone()),
            Ok((vec![" ".to_owned()], ".".to_owned())),
            "{left_out}"
        );
    }
}

#[test]
fn a_path_that_starts_with_a_dash_goes_out_as_a_relative_path() {
    assert_eq!(
        parsed(json!({ "queries": ["main"], "path": "-v" })),
        Ok((vec!["main".to_owned()], "./-v".to_owned()))
    );
}

#[test]
fn a_query_with_a_line_break_is_refused_with_the_way_to_give_several() {
    assert_eq!(
        parsed(json!({ "queries": ["fn main", "alpha\nbeta"] })),
        Err(
            "`queries[1]` contains a line break. grep matches one line at a time, so a pattern \
             cannot span lines: give several patterns as separate elements of `queries`"
                .to_owned()
        )
    );
    let error = parsed(json!({ "queries": ["nomatch\n"] })).unwrap_err();
    assert!(
        error.starts_with("`queries[0]` contains a line break."),
        "{error}"
    );
}

#[test]
fn a_carriage_return_goes_out_as_it_is() {
    assert_eq!(
        parsed(json!({ "queries": ["fn main\r$"] })),
        Ok((vec!["fn main\r$".to_owned()], ".".to_owned()))
    );
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let cases = [
        (json!({}), "`queries` is missing"),
        (json!({ "queries": [] }), "`queries` must be an array"),
        (json!({ "queries": "main" }), "`queries` must be an array"),
        (
            json!({ "queries": ["main", ""] }),
            "`queries[1]` must be a non-empty string",
        ),
        (
            json!({ "queries": [null] }),
            "`queries[0]` must be a non-empty string",
        ),
        (
            json!({ "queries": ["main"], "path": ["/repo"] }),
            "`path` must be a string",
        ),
        (
            json!({ "queries": ["main"], "include": "*.rs" }),
            "`include` is not an argument of this tool, which takes only `queries` and `path`",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
}

#[test]
fn each_file_is_one_line_of_line_numbers_sorted_by_path() {
    assert_eq!(
        rendered(&found(&[
            ("/repo/src/b.rs", &[77, 12, 40]),
            ("/repo/a.rs", &[3]),
            ("/repo/src/b.rs", &[12, 5]),
        ])),
        "/repo/a.rs: 3\n/repo/src/b.rs: 5, 12, 40, 77"
    );
    assert_eq!(rendered(&found(&[("/repo/a.rs", &[])])), "/repo/a.rs");
}

#[test]
fn no_matches_is_a_success_that_says_what_else_can_cause_it() {
    assert_eq!(rendered(&found(&[])), NO_MATCHES);
    assert!(NO_MATCHES.starts_with("No matches."));
}

#[test]
fn a_file_with_many_matches_lists_the_first_hundred_and_counts_the_rest() {
    let listed = |count: u32| {
        let lines: Vec<u32> = (1..=count).collect();
        rendered(&found(&[("/repo/a.rs", &lines)]))
    };

    let hundred = listed(100);
    assert!(hundred.starts_with("/repo/a.rs: 1, 2, 3, "), "{hundred}");
    assert!(hundred.ends_with(", 98, 99, 100"), "{hundred}");
    assert!(listed(101).ends_with(", 99, 100 and 1 more line"));
    assert!(listed(103).ends_with(", 99, 100 and 3 more lines"));
}

#[test]
fn a_long_result_is_cut_between_files_with_a_count_of_the_rest() {
    let paths: Vec<String> = (0..300)
        .map(|index| format!("/repo/{}{index:03}.rs", "x".repeat(87)))
        .collect();
    let files: Vec<(&str, &[u32])> = paths
        .iter()
        .map(|path| (path.as_str(), [1, 2].as_slice()))
        .collect();

    let text = rendered(&found(&files));

    let (shown, note) = text.split_once("\n\n").unwrap();
    // Each line is 99 bytes of path and ": 1, 2", 105 in all, so 188 lines and their newlines
    // fit in the limit.
    assert!(shown.len() <= 20_000);
    assert_eq!(shown.lines().count(), 188);
    assert!(shown.ends_with(&format!("{}187.rs: 1, 2", "x".repeat(87))));
    assert_eq!(
        note,
        "[Cut short: 112 more files with matches not shown. Narrow the path or the queries.]"
    );
}

#[test]
fn a_result_is_whole_up_to_twenty_thousand_bytes() {
    // Lines of 9,999 and 10,000 bytes: 20,000 with the newline between them.
    let first = format!("/{}", "a".repeat(9_995));
    let second = format!("/{}", "b".repeat(9_996));
    let one_byte_more = format!("/{}", "b".repeat(9_997));

    let whole = rendered(&found(&[(first.as_str(), &[1]), (second.as_str(), &[1])]));
    let cut = rendered(&found(&[
        (first.as_str(), &[1]),
        (one_byte_more.as_str(), &[1]),
    ]));

    assert_eq!(whole.len(), 20_000);
    assert!(whole.ends_with("bbb: 1"), "{}", &whole[19_900..]);
    assert_eq!(
        cut,
        format!(
            "{first}: 1\n\n[Cut short: 1 more file with matches not shown. Narrow the path or the \
             queries.]"
        )
    );
}

#[test]
fn a_first_file_too_long_to_show_leaves_only_the_count() {
    let long = format!("/{}", "a".repeat(20_000));

    assert_eq!(
        rendered(&found(&[(long.as_str(), &[1]), ("/b.rs", &[1])])),
        "[Cut short: 2 more files with matches not shown. Narrow the path or the queries.]"
    );
}

#[test]
fn a_failure_passes_on_the_clients_message_cut_when_long() {
    assert_eq!(
        rendered(&failed("Grep operation timed out")),
        "Error: Grep operation timed out"
    );
    assert_eq!(
        rendered(&failed(
            "Grep command exited with non-zero exit code, output:\nfatal: bad regex\n"
        )),
        "Error: Grep command exited with non-zero exit code, output:\nfatal: bad regex"
    );
    let long = rendered(&failed(&"x".repeat(5_000)));
    assert_eq!(
        long,
        format!("Error: {}\n[3000 more bytes not shown]", "x".repeat(2_000))
    );
}

#[test]
fn a_message_is_quoted_whole_up_to_two_thousand_bytes() {
    assert_eq!(
        rendered(&failed(&"x".repeat(2_000))),
        format!("Error: {}", "x".repeat(2_000))
    );
    assert_eq!(
        rendered(&failed(&"x".repeat(2_001))),
        format!("Error: {}\n[1 more byte not shown]", "x".repeat(2_000))
    );
}

#[test]
fn a_long_message_is_cut_before_the_character_that_crosses_the_limit() {
    // 3,001 bytes, in which byte 2,000 is the second byte of an `é`.
    let message = format!("x{}", "é".repeat(1_500));

    assert_eq!(
        rendered(&failed(&message)),
        format!("Error: x{}\n[1002 more bytes not shown]", "é".repeat(999))
    );
}

#[test]
fn results_of_other_tools_are_not_this_tools_to_render() {
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &Map::new()), None);
    assert_eq!(
        rendered(&Outcome::Grep(api::GrepResult { result: None })),
        "Error: the search returned no result."
    );
}
