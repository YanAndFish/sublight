use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use api::read_files_result::{AnyFilesSuccess, FailedRead, Result as Read};
use serde_json::{Value, json};
use warp_multi_agent_api as api;

use super::{MAX_RESULT_BYTES, TOOL};
use crate::test_support::FilesRead;

fn parsed(arguments: Value) -> Result<FilesRead, String> {
    let Value::Object(arguments) = arguments else {
        panic!("the test passes an object");
    };
    match (TOOL.parse)(&arguments)? {
        Action::ReadFiles(read) => Ok(read
            .files
            .into_iter()
            .map(|file| {
                (
                    file.name,
                    file.line_ranges
                        .into_iter()
                        .map(|range| (range.start, range.end))
                        .collect(),
                )
            })
            .collect()),
        other => panic!("expected ReadFiles, got {other:?}"),
    }
}

fn ranges_of(ranges: Value) -> Vec<(u32, u32)> {
    let mut files = parsed(json!({ "files": [{ "path": "/a", "ranges": ranges }] })).unwrap();
    files.remove(0).1
}

#[test]
fn the_model_sees_the_tool_as_specified() {
    assert_eq!(TOOL.name, "read_files");
    assert_eq!(
        TOOL.description,
        "Reads files from the local filesystem and returns their contents.\n\nUsage:\n- Paths must \
         be absolute.\n- Prefer reading a whole file. Pass line ranges only when you have reason \
         to believe what you need is in those lines, for example in a very long file.\n- When you \
         need several nearby parts of one file, ask for one range that covers them: 50-65 rather \
         than 50-55 and 60-65.\n- Each returned line is prefixed with its line number and a bar, \
         like `12|`.\n- A result may be cut short. It then says how far it got, and you can read \
         the rest with a line range.\n- If the user gives you a path, assume it is valid. Reading \
         a file that does not exist is fine: you get an error back.\n- Only files can be read, \
         not directories.\n- Images and other binary files are not shown: the result gives their \
         type and size.\n- You can read several files in one call. Reading the files that are \
         likely to be useful in one batch is better than one call per file."
    );
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["files"]));
    let files = &schema["properties"]["files"];
    assert_eq!(files["type"], "array");
    assert_eq!(files["minItems"], 1);
    assert_eq!(files["items"]["required"], json!(["path"]));
    assert_eq!(
        files["items"]["properties"]["path"],
        json!({ "type": "string", "description": "Absolute path to the file." })
    );
    assert_eq!(
        files["items"]["properties"]["ranges"],
        json!({
            "type": "array",
            "items": { "type": "string" },
            "description": "Optional line ranges, each written \"start-end\", 1-based and \
                            inclusive, not overlapping. Leave out to read the whole file."
        })
    );
}

#[test]
fn inclusive_ranges_become_the_protocols_end_exclusive_ones() {
    assert_eq!(ranges_of(json!(["10-20"])), [(10, 21)]);
    assert_eq!(ranges_of(json!(["7-7"])), [(7, 8)], "a single line");
    assert_eq!(ranges_of(json!(["7"])), [(7, 8)], "a bare line number");
    assert_eq!(
        ranges_of(json!(["40-"])),
        [(40, u32::MAX)],
        "a range open to the end of the file"
    );
    assert_eq!(ranges_of(json!([" 3 - 5 "])), [(3, 6)]);
}

#[test]
fn a_file_without_ranges_is_read_whole() {
    assert_eq!(
        parsed(json!({ "files": [{ "path": "/a" }, { "path": "/b", "ranges": [] }, "/c"] })),
        Ok(vec![
            ("/a".to_owned(), Vec::new()),
            ("/b".to_owned(), Vec::new()),
            ("/c".to_owned(), Vec::new()),
        ])
    );
}

#[test]
fn overlapping_ranges_are_merged_and_sorted() {
    assert_eq!(
        ranges_of(json!(["30-40", "1-5", "35-50", "6-8"])),
        [(1, 6), (6, 9), (30, 51)]
    );
    assert_eq!(ranges_of(json!(["10-", "20-30"])), [(10, u32::MAX)]);
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let cases = [
        (json!({}), "`files` is missing"),
        (json!({ "files": [] }), "`files` must be an array"),
        (json!({ "files": "/a" }), "`files` must be an array"),
        (
            json!({ "files": [{ "ranges": ["1-2"] }] }),
            "`files[0].path`",
        ),
        (json!({ "files": [{ "path": "  " }] }), "`files[0].path`"),
        (json!({ "files": [7] }), "`files[0]`"),
        (
            json!({ "files": [{ "path": "/a" }, { "path": "/b", "ranges": "1-2" }] }),
            "`files[1].ranges` must be an array",
        ),
        (
            json!({ "files": [{ "path": "/a", "ranges": ["one-two"] }] }),
            "not a line range",
        ),
        (
            json!({ "files": [{ "path": "/a", "ranges": [12] }] }),
            "not a line range",
        ),
        (
            json!({ "files": [{ "path": "/a", "ranges": ["0-3"] }] }),
            "start at 1",
        ),
        (
            json!({ "files": [{ "path": "/a", "ranges": ["9-3"] }] }),
            "ends before it starts",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
}

fn text_file(path: &str, content: &str, range: Option<(u32, u32)>) -> api::AnyFileContent {
    api::AnyFileContent {
        content: Some(api::any_file_content::Content::TextContent(
            api::FileContent {
                file_path: path.to_owned(),
                content: content.to_owned(),
                line_range: range.map(|(start, end)| api::FileContentLineRange { start, end }),
            },
        )),
    }
}

fn binary_file(path: &str, data: &[u8]) -> api::AnyFileContent {
    api::AnyFileContent {
        content: Some(api::any_file_content::Content::BinaryContent(
            api::BinaryFileContent {
                file_path: path.to_owned(),
                data: data.to_vec(),
            },
        )),
    }
}

fn rendered(files: Vec<api::AnyFileContent>, failed: &[(&str, &str)]) -> String {
    rendered_result(Read::AnyFilesSuccess(AnyFilesSuccess {
        files,
        failed_reads: failed
            .iter()
            .map(|(path, message)| FailedRead {
                path: (*path).to_owned(),
                message: (*message).to_owned(),
            })
            .collect(),
    }))
}

fn rendered_result(result: Read) -> String {
    (TOOL.render)(&Outcome::ReadFiles(api::ReadFilesResult {
        result: Some(result),
    }))
    .expect("a ReadFiles result renders")
}

#[test]
fn each_file_reads_as_its_path_and_numbered_lines_from_where_the_read_started() {
    assert_eq!(
        rendered(
            vec![
                text_file("/repo/a.rs", "fn main() {\n}\n", None),
                text_file("/repo/b.rs", "let x = 1;\nlet y = 2;", Some((40, 42))),
                text_file("/repo/b.rs", "", Some((900, 910))),
                text_file("/repo/empty.txt", "", None),
            ],
            &[]
        ),
        "File: /repo/a.rs\n1|fn main() {\n2|}\n\nFile: /repo/b.rs\n40|let x = 1;\n41|let y = 2;\
         \n\nFile: /repo/b.rs\nThere are no lines in the requested range.\n\nFile: \
         /repo/empty.txt\nThe file is empty."
    );
}

#[test]
fn failures_read_as_the_client_reports_them() {
    assert_eq!(
        rendered(
            vec![text_file("/repo/a.rs", "a", None)],
            &[("/repo/missing.rs", "File does not exist")]
        ),
        "File: /repo/a.rs\n1|a\n\nFile: /repo/missing.rs\nError: File does not exist"
    );
    assert_eq!(
        rendered_result(Read::Error(api::read_files_result::Error {
            message: "Failed to read files: /x (File does not exist)".to_owned(),
        })),
        "Error: Failed to read files: /x (File does not exist)"
    );
}

#[test]
fn binary_files_give_their_type_and_size_only() {
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
    let text = rendered(
        vec![
            binary_file("/repo/logo.png", &png),
            binary_file("/repo/app.bin", &[0, 1, 2]),
        ],
        &[],
    );
    assert_eq!(
        text,
        "File: /repo/logo.png\nPNG image, 10 bytes. The contents are not shown.\n\nFile: \
         /repo/app.bin\nBinary file (.bin), 3 bytes. The contents are not shown."
    );
}

#[test]
fn a_long_result_is_cut_at_a_line_and_says_where_it_stopped() {
    let line = "x".repeat(99);
    let content = vec![line.as_str(); 1000].join("\n");

    let text = rendered(
        vec![
            text_file("/repo/big.txt", &content, None),
            text_file("/repo/next.txt", "next", None),
        ],
        &[("/repo/missing.rs", "File does not exist")],
    );

    let (shown, note) = text.rsplit_once("\n\n").unwrap();
    assert!(shown.len() <= MAX_RESULT_BYTES, "{}", shown.len());
    let last = shown.lines().last().unwrap();
    let (number, rest) = last.split_once('|').unwrap();
    assert_eq!(rest, line, "the cut falls between lines");
    assert_eq!(
        note,
        format!(
            "[Cut short at {MAX_RESULT_BYTES} bytes: /repo/big.txt stopped after line {number}. \
             Read the rest with a line range that starts at line {}. Not shown: /repo/next.txt, \
             /repo/missing.rs.]",
            number.parse::<u32>().unwrap() + 1
        )
    );
    assert!(number.parse::<u32>().unwrap() < 1000);
}

#[test]
fn results_of_other_tools_are_not_this_tools_to_render() {
    assert_eq!((TOOL.render)(&Outcome::Cancel(())), None);
    assert_eq!(
        (TOOL.render)(&Outcome::ReadFiles(api::ReadFilesResult { result: None })),
        Some("Error: the read returned no result.".to_owned())
    );
}
