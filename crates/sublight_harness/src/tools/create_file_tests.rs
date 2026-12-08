use api::message::tool_call::Tool as Action;
use api::message::tool_call::apply_file_diffs::NewFile;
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

#[test]
fn the_model_sees_a_path_and_contents_with_an_optional_summary_and_overwrite() {
    assert_eq!(TOOL.name, "create_file");
    assert_eq!(TOOL.declared_as, api::ToolType::ApplyFileDiffs);
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["file_path", "contents"]));
    assert_eq!(schema["properties"]["allow_overwrite"]["type"], "boolean");
    assert_eq!(schema["properties"]["summary"]["type"], "string");
}

#[test]
fn a_call_becomes_one_new_file_that_does_not_overwrite_unless_asked() {
    let apply = parsed(json!({ "file_path": "/repo/notes.md", "contents": "# Notes\n" })).unwrap();
    assert_eq!(apply.summary, "");
    assert_eq!(
        apply.new_files,
        [NewFile {
            file_path: "/repo/notes.md".to_owned(),
            content: "# Notes\n".to_owned(),
            allow_overwrite: false,
        }]
    );
    assert!(apply.diffs.is_empty());
    assert!(apply.deleted_files.is_empty());
    assert!(apply.v4a_updates.is_empty());

    let overwrite = parsed(json!({
        "file_path": "/repo/notes.md",
        "contents": "12|kept as it is",
        "summary": "Start the notes",
        "allow_overwrite": true
    }))
    .unwrap();
    assert_eq!(overwrite.summary, "Start the notes");
    assert_eq!(
        overwrite.new_files[0].content, "12|kept as it is",
        "the client writes a new file's contents as they are"
    );
    assert!(overwrite.new_files[0].allow_overwrite);
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let cases = [
        (json!({ "contents": "x" }), "`file_path` is missing"),
        (
            json!({ "file_path": "", "contents": "x" }),
            "`file_path` must be a non-empty string",
        ),
        (json!({ "file_path": "/a" }), "`contents` is missing"),
        (
            json!({ "file_path": "/a", "contents": ["x"] }),
            "`contents` must be a string",
        ),
        (
            json!({ "file_path": "/a", "contents": "x", "summary": 1 }),
            "`summary` must be a string",
        ),
        (
            json!({ "file_path": "/a", "contents": "x", "allow_overwrite": "yes" }),
            "`allow_overwrite` must be true or false",
        ),
        (
            json!({ "file_path": "/a", "content": "x" }),
            "`content` is not an argument of this tool, which takes only `file_path`, \
             `contents`, `summary` and `allow_overwrite`",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
}

/// The client skips a new file without contents, so the call would change nothing.
#[test]
fn empty_contents_are_refused_with_the_way_to_make_an_empty_file() {
    let error = parsed(json!({ "file_path": "/a", "contents": "" })).unwrap_err();
    assert!(error.contains("cannot create an empty file"), "{error}");
    assert!(error.contains("`touch`"), "{error}");
    assert!(parsed(json!({ "file_path": "/a", "contents": "\n" })).is_ok());
}

#[test]
fn a_written_file_reads_as_written_with_its_contents() {
    let outcome = Outcome::ApplyFileDiffs(api::ApplyFileDiffsResult {
        result: Some(api::apply_file_diffs_result::Result::Success(
            api::apply_file_diffs_result::Success {
                updated_files_v2: vec![api::apply_file_diffs_result::success::UpdatedFileContent {
                    file: Some(api::FileContent {
                        file_path: "/repo/notes.md".to_owned(),
                        content: "# Notes\n".to_owned(),
                        line_range: None,
                    }),
                    was_edited_by_user: false,
                }],
                ..Default::default()
            },
        )),
    });
    assert_eq!(
        (TOOL.render)(&outcome, &Map::new()).unwrap(),
        "The file was written.\n\nFile: /repo/notes.md\n1|# Notes"
    );
    let exists = Outcome::ApplyFileDiffs(api::ApplyFileDiffsResult {
        result: Some(api::apply_file_diffs_result::Result::Error(
            api::apply_file_diffs_result::Error {
                message: "Could not create /repo/notes.md because it already exists.".to_owned(),
            },
        )),
    });
    assert!(
        (TOOL.render)(&exists, &Map::new())
            .unwrap()
            .starts_with("Error: Could not create /repo/notes.md because it already exists.\n\n")
    );
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &Map::new()), None);
}
