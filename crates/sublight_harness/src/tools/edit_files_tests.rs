use api::apply_file_diffs_result::Result as Applied;
use api::apply_file_diffs_result::Success;
use api::apply_file_diffs_result::success::UpdatedFileContent;
use api::message::tool_call::apply_file_diffs::FileDiff;
use api::message::tool_call::{ApplyFileDiffs, Tool as Action};
use api::message::tool_call_result::Result as Outcome;
use api::{ApplyFileDiffsResult, FileContent, FileContentLineRange};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::TOOL;

fn parsed(arguments: Value) -> Result<ApplyFileDiffs, String> {
    let Value::Object(arguments) = arguments else {
        panic!("the test passes an object");
    };
    match (TOOL.parse)(&arguments)? {
        Action::ApplyFileDiffs(apply) => Ok(apply),
        other => panic!("expected ApplyFileDiffs, got {other:?}"),
    }
}

/// The search text the client receives for one diff with `search` and the start line `start`.
fn sent_search(search: &str, start: Option<u64>) -> String {
    let mut diff = json!({ "file_path": "/repo/a.rs", "search": search, "replace": "new" });
    if let Some(start) = start {
        diff["search_start_line_number"] = json!(start);
    }
    let mut apply = parsed(json!({ "diffs": [diff] })).expect("the diff parses");
    apply.diffs.remove(0).search
}

#[test]
fn the_model_sees_a_title_and_diffs_of_search_and_replace() {
    assert_eq!(TOOL.name, "edit_files");
    assert_eq!(TOOL.declared_as, api::ToolType::ApplyFileDiffs);
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["diffs"]));
    assert_eq!(schema["properties"]["title"]["type"], "string");
    let diffs = &schema["properties"]["diffs"];
    assert_eq!(diffs["minItems"], 1);
    assert_eq!(
        diffs["items"]["required"],
        json!(["file_path", "search", "replace"])
    );
    assert_eq!(
        diffs["items"]["properties"]["search_start_line_number"]["type"],
        "integer"
    );
}

#[test]
fn a_call_becomes_search_and_replace_diffs_under_its_title() {
    let apply = parsed(json!({
        "title": "Rename x",
        "diffs": [
            { "file_path": "/repo/a.rs", "search": "let x = 1;\n", "replace": "let y = 1;\n" },
            { "file_path": "/repo/b.rs", "search": "x", "replace": "" },
        ]
    }))
    .unwrap();

    assert_eq!(apply.summary, "Rename x");
    assert_eq!(
        apply.diffs,
        [
            FileDiff {
                file_path: "/repo/a.rs".to_owned(),
                search: "let x = 1;\n".to_owned(),
                replace: "let y = 1;\n".to_owned(),
            },
            FileDiff {
                file_path: "/repo/b.rs".to_owned(),
                search: "x".to_owned(),
                replace: String::new(),
            },
        ]
    );
    assert!(apply.new_files.is_empty());
    assert!(apply.deleted_files.is_empty());
    assert!(apply.v4a_updates.is_empty());
}

#[test]
fn a_call_without_a_title_has_an_empty_summary() {
    let untitled = parsed(json!({
        "title": null,
        "diffs": [{ "file_path": "/a", "search": "a", "replace": "b" }]
    }))
    .unwrap();

    assert_eq!(untitled.summary, "");
}

#[test]
fn a_start_line_numbers_every_line_of_the_search_counting_up() {
    assert_eq!(
        sent_search("fn a() {\n    b();\n}\n", Some(12)),
        "12|fn a() {\n13|    b();\n14|}",
        "the newline that ends the text starts no line"
    );
    assert_eq!(
        sent_search("one line", Some(4_294_967_295)),
        "4294967295|one line"
    );
    assert_eq!(sent_search("a\n\nb", Some(1)), "1|a\n2|\n3|b");
}

#[test]
fn a_numbered_search_repeats_a_blank_last_line_under_its_number() {
    assert_eq!(sent_search("}\n\n", Some(5)), "5|}\n6|\n6|");
    assert_eq!(sent_search("}\n\n\n", Some(5)), "5|}\n6|\n7|\n7|");
    assert_eq!(sent_search("\n", Some(6)), "6|\n6|");
    assert_eq!(sent_search("\n\n", Some(6)), "6|\n7|\n7|");
    assert_eq!(sent_search("5|}\n6|", None), "5|}\n6|\n6|");
    assert_eq!(sent_search("5|}\n6|\n", None), "5|}\n6|\n6|");
}

#[test]
fn an_empty_search_inserts_at_the_start_and_ignores_the_start_line() {
    assert_eq!(sent_search("", Some(30)), "");
    assert_eq!(sent_search("", None), "");
}

#[test]
fn line_numbers_copied_onto_every_line_are_replaced() {
    assert_eq!(
        sent_search("7|fn a() {\n8|}", None),
        "7|fn a() {\n8|}",
        "counted from the first copied number"
    );
    assert_eq!(
        sent_search("7|fn a() {\n9|}\n", None),
        "7|fn a() {\n8|}",
        "numbers that skip are counted again"
    );
    assert_eq!(
        sent_search("7|fn a() {\n8|}", Some(20)),
        "20|fn a() {\n21|}",
        "the start line wins over the copied numbers"
    );
    assert_eq!(
        sent_search("7|a|b\n8|", None),
        "7|a|b\n8|\n8|",
        "only the first bar ends a number"
    );
}

#[test]
fn a_copied_line_number_counts_from_1() {
    assert_eq!(
        sent_search("0|alpha\n1|beta", Some(1)),
        "1|0|alpha\n2|1|beta"
    );
    assert_eq!(sent_search("0|alpha", Some(3)), "3|0|alpha");
}

#[test]
fn with_a_start_line_text_that_starts_with_digits_and_a_bar_keeps_them() {
    assert_eq!(
        sent_search("1|first\nsecond\n3|third", Some(5)),
        "5|1|first\n6|second\n7|3|third"
    );
    assert_eq!(
        sent_search("4294967296|a\n4294967297|b", Some(5)),
        "5|4294967296|a\n6|4294967297|b"
    );
    assert_eq!(
        sent_search("18446744073709551615|a", Some(2)),
        "2|18446744073709551615|a"
    );
}

#[test]
fn without_a_line_number_text_the_client_would_strip_gets_0_on_every_line() {
    for (search, sent) in [
        ("1|first\nsecond\n3|third", "0|1|first\n0|second\n0|3|third"),
        ("0|alpha", "0|0|alpha"),
        ("0|alpha\n1|beta\n", "0|0|alpha\n0|1|beta"),
        (
            "4294967296|a\n4294967297|b",
            "0|4294967296|a\n0|4294967297|b",
        ),
        (
            "4294967295|a\n4294967296|b",
            "0|4294967295|a\n0|4294967296|b",
        ),
        ("18446744073709551615|a", "0|18446744073709551615|a"),
        (
            "1|a\n18446744073709551615|b",
            "0|1|a\n0|18446744073709551615|b",
        ),
        ("18446744073709551616|a", "0|18446744073709551616|a"),
    ] {
        assert_eq!(sent_search(search, None), sent, "{search:?}");
    }
}

#[test]
fn without_a_line_number_text_the_client_reads_as_it_is_goes_as_it_is() {
    for search in [
        "fn a() {\n}\n",
        "fn a() {}\n\n",
        "\n",
        "1|first\nsecond",
        "first\n2|second",
        "1|a\n2|b\n\n",
        "\u{661}|a\n\u{662}|b",
        "+1|a\n2|b",
        "| a | b |",
    ] {
        assert_eq!(sent_search(search, None), search, "{search:?}");
    }
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let diff = |extra: Value| {
        let mut diff = json!({ "file_path": "/a", "search": "s", "replace": "r" });
        for (key, value) in extra.as_object().unwrap() {
            if value.is_null() {
                diff.as_object_mut().unwrap().remove(key);
            } else {
                diff[key] = value.clone();
            }
        }
        json!({ "diffs": [diff] })
    };
    let cases = [
        (json!({}), "`diffs` is missing"),
        (json!({ "diffs": [] }), "`diffs` must be an array"),
        (json!({ "diffs": {} }), "`diffs` must be an array"),
        (json!({ "diffs": ["/a"] }), "`diffs[0]` must be an object"),
        (
            json!({ "diffs": [], "patch": "x" }),
            "`patch` is not an argument of this tool, which takes only `title` and `diffs`",
        ),
        (
            json!({ "title": 3, "diffs": [{ "file_path": "/a", "search": "s", "replace": "r" }] }),
            "`title` must be a string",
        ),
        (
            diff(json!({ "file_path": null })),
            "`diffs[0].file_path` is missing",
        ),
        (
            diff(json!({ "file_path": " " })),
            "`diffs[0].file_path` must be a non-empty string",
        ),
        (
            diff(json!({ "search": null })),
            "`diffs[0].search` is missing",
        ),
        (
            diff(json!({ "replace": 1 })),
            "`diffs[0].replace` must be a string",
        ),
        (
            diff(json!({ "path": "/a" })),
            "`diffs[0].path` is not a member of an item",
        ),
        (
            diff(json!({ "search_start_line_number": 0 })),
            "`diffs[0].search_start_line_number` must be a line number",
        ),
        (
            diff(json!({ "search_start_line_number": -3 })),
            "must be a line number",
        ),
        (
            diff(json!({ "search_start_line_number": 2.5 })),
            "must be a line number",
        ),
        (
            diff(json!({ "search_start_line_number": "12" })),
            "must be a line number",
        ),
        (
            diff(json!({ "search_start_line_number": 4_294_967_296_u64 })),
            "a whole number from 1 to 4294967295",
        ),
        (
            diff(json!({ "search": "", "replace": "" })),
            "`diffs[0]` has an empty `search` and an empty `replace`",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
}

fn replace_error(replace: &str) -> Option<String> {
    parsed(json!({ "diffs": [
        { "file_path": "/a", "search": "s", "replace": "fine" },
        { "file_path": "/a", "search": "s", "replace": replace },
    ] }))
    .err()
}

#[test]
fn a_replace_line_that_starts_with_digits_and_a_bar_is_refused_with_what_to_do() {
    let error = replace_error("first\n12|second").expect("the call is refused");

    assert!(
        error.starts_with("line 2 of `diffs[1].replace` starts with `12|`"),
        "{error}"
    );
    assert!(error.contains("delete them"), "{error}");
    assert!(error.contains("write that line another way"), "{error}");
}

#[test]
fn a_replace_is_refused_for_exactly_the_prefixes_the_client_strips() {
    for (replace, prefix) in [
        ("0|x", "0|"),
        ("99999999999999999999999|x", "99999999999999999999999|"),
        ("\u{661}\u{662}|x", "\u{661}\u{662}|"),
    ] {
        let error = replace_error(replace).unwrap_or_else(|| panic!("{replace:?} is refused"));
        assert!(
            error.contains(&format!("starts with `{prefix}`")),
            "{error}"
        );
    }
    for kept in [
        "| a | b |",
        " 12|x",
        "x 12|y",
        "12 | x",
        "12",
        "\u{b2}|x",
        "\u{216b}|x",
    ] {
        assert_eq!(replace_error(kept), None, "{kept:?}");
    }
}

/// The replace text the client receives for one diff with `replace`.
fn sent_replace(replace: &str) -> String {
    let mut apply = parsed(json!({ "diffs": [
        { "file_path": "/repo/a.rs", "search": "s", "replace": replace },
    ] }))
    .expect("the diff parses");
    apply.diffs.remove(0).replace
}

#[test]
fn a_replace_that_ends_with_a_blank_line_gets_one_more_newline() {
    for (replace, sent) in [
        ("\n", "\n\n"),
        ("\n\n", "\n\n\n"),
        ("\r\n", "\r\n\n"),
        ("x\n\n", "x\n\n\n"),
    ] {
        assert_eq!(sent_replace(replace), sent, "{replace:?}");
    }
}

#[test]
fn a_replace_that_ends_with_text_goes_as_it_is() {
    for replace in ["", "x", "x\n", "x\r\n", "\nx"] {
        assert_eq!(sent_replace(replace), replace, "{replace:?}");
    }
}

fn result(result: Option<Applied>) -> Outcome {
    Outcome::ApplyFileDiffs(ApplyFileDiffsResult { result })
}

#[test]
fn a_saved_edit_reads_as_applied_with_its_changed_parts() {
    let success = Success {
        updated_files_v2: vec![UpdatedFileContent {
            file: Some(FileContent {
                file_path: "/repo/a.rs".to_owned(),
                content: "fn a() {\n    b();\n}".to_owned(),
                line_range: Some(FileContentLineRange { start: 1, end: 14 }),
            }),
            was_edited_by_user: false,
        }],
        ..Default::default()
    };

    assert_eq!(
        (TOOL.render)(&result(Some(Applied::Success(success))), &Map::new()).unwrap(),
        "The edit was applied.\n\nFile: /repo/a.rs\n1|fn a() {\n2|    b();\n3|}"
    );
}

#[test]
fn results_of_other_tools_are_not_this_tools_to_render() {
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &Map::new()), None);
}
