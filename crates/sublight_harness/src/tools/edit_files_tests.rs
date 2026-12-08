use api::message::tool_call::Tool as Action;
use api::message::tool_call::apply_file_diffs::FileDiff;
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::TOOL;

fn parsed(arguments: Value) -> Result<api::message::tool_call::ApplyFileDiffs, String> {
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
    let untitled = parsed(json!({
        "title": null,
        "diffs": [{ "file_path": "/a", "search": "a", "replace": "b" }]
    }))
    .unwrap();
    assert_eq!(untitled.summary, "");
}

/// The client reads a range only from the first and the last line of a search text, so every
/// line carries a number.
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
    assert_eq!(
        sent_search("fn a() {\n}\n", None),
        "fn a() {\n}\n",
        "without a start line the text goes as it is"
    );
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
        "7|a|b\n8|",
        "only the first bar ends a number"
    );
}

#[test]
fn a_search_numbered_on_some_lines_only_is_not_taken_for_copied_numbers() {
    let partly = "1|first\nsecond\n3|third";
    assert_eq!(sent_search(partly, None), partly);
    assert_eq!(
        sent_search(partly, Some(5)),
        "5|1|first\n6|second\n7|3|third",
        "with a start line every line is numbered, and the client strips one number each"
    );
    assert_eq!(
        sent_search("4294967296|a\n4294967297|b", None),
        "4294967296|a\n4294967297|b",
        "numbers past the last line number are text"
    );
    assert_eq!(sent_search("+1|a\n2|b", None), "+1|a\n2|b");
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

/// The client strips `digits|` from every line of a replace text, so such a line would not be
/// written as sent.
#[test]
fn a_replace_line_that_starts_with_digits_and_a_bar_is_refused() {
    let refused = |replace: &str| {
        parsed(json!({ "diffs": [
            { "file_path": "/a", "search": "s", "replace": "fine" },
            { "file_path": "/a", "search": "s", "replace": replace },
        ] }))
        .expect_err(replace)
    };

    let error = refused("first\n12|second");
    assert!(
        error.starts_with("line 2 of `diffs[1].replace` starts with `12|`"),
        "{error}"
    );
    assert!(error.contains("delete them"), "{error}");
    assert!(error.contains("write that line another way"), "{error}");
    assert!(refused("0|x").contains("starts with `0|`"));
    assert!(
        refused("١٢|x").contains("starts with `١٢|`"),
        "the client's pattern takes any Unicode digit"
    );
    for kept in ["| a | b |", " 12|x", "x 12|y", "12 | x", "12"] {
        assert!(
            parsed(json!({ "diffs": [{ "file_path": "/a", "search": "s", "replace": kept }] }))
                .is_ok(),
            "{kept:?}"
        );
    }
}

fn result(result: Option<api::apply_file_diffs_result::Result>) -> Outcome {
    Outcome::ApplyFileDiffs(api::ApplyFileDiffsResult { result })
}

#[test]
fn a_saved_edit_reads_as_applied_with_its_changed_parts() {
    let success = api::apply_file_diffs_result::Success {
        updated_files_v2: vec![api::apply_file_diffs_result::success::UpdatedFileContent {
            file: Some(api::FileContent {
                file_path: "/repo/a.rs".to_owned(),
                content: "fn a() {\n    b();\n}".to_owned(),
                line_range: Some(api::FileContentLineRange { start: 1, end: 14 }),
            }),
            was_edited_by_user: false,
        }],
        ..Default::default()
    };

    assert_eq!(
        (TOOL.render)(
            &result(Some(api::apply_file_diffs_result::Result::Success(success))),
            &Map::new()
        )
        .unwrap(),
        "The edit was applied.\n\nFile: /repo/a.rs\n1|fn a() {\n2|    b();\n3|}"
    );
}

#[test]
fn results_of_other_tools_are_not_this_tools_to_render() {
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &Map::new()), None);
}
