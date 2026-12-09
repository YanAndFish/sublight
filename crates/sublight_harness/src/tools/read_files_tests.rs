use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use api::read_files_result::{AnyFilesSuccess, FailedRead, Result as Read};
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{MAX_RESULT_BYTES, TOOL, images};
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
fn the_model_sees_a_files_array_of_paths_with_optional_ranges() {
    assert_eq!(TOOL.name, "read_files");
    assert!(!TOOL.description.is_empty());
    let schema = (TOOL.parameters)();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["required"], json!(["files"]));
    let files = &schema["properties"]["files"];
    assert_eq!(files["type"], "array");
    assert_eq!(files["minItems"], 1);
    let item = &files["items"];
    assert_eq!(item["required"], json!(["path"]));
    assert_eq!(item["properties"]["path"]["type"], "string");
    assert_eq!(item["properties"]["ranges"]["type"], "array");
    assert_eq!(item["properties"]["ranges"]["items"]["type"], "string");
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
fn line_numbers_go_up_to_the_last_line_a_protocol_range_can_hold() {
    assert_eq!(
        ranges_of(json!(["4294967294"])),
        [(4_294_967_294, u32::MAX)]
    );
    assert_eq!(
        ranges_of(json!(["4294967294-"])),
        [(4_294_967_294, u32::MAX)]
    );
    assert_eq!(ranges_of(json!(["1-4294967294"])), [(1, u32::MAX)]);
    for range in [
        "4294967295",
        "4294967295-",
        "1-4294967295",
        "4294967296",
        "1-4294967296",
    ] {
        let error =
            parsed(json!({ "files": [{ "path": "/a", "ranges": [range] }] })).expect_err(range);
        assert!(
            error.contains("line numbers go up to 4294967294"),
            "{range}: {error}"
        );
    }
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
        (
            json!({ "files": [{ "path": "/a" }], "file": "/b" }),
            "`file` is not an argument",
        ),
        (
            json!({ "files": [{ "path": "/a", "range": ["1-2"] }] }),
            "`files[0].range` is not a member",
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
    (TOOL.render)(
        &Outcome::ReadFiles(api::ReadFilesResult {
            result: Some(result),
        }),
        &Map::new(),
    )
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
         \n\nFile: /repo/b.rs\nNo text in the requested range: it is past the end of the file, \
         or it holds a single blank line.\n\nFile: /repo/empty.txt\nThe file is empty."
    );
}

#[test]
fn a_blank_last_line_of_a_range_is_shown_and_a_whole_files_last_newline_is_not_a_line() {
    assert_eq!(
        rendered(
            vec![
                text_file("/repo/a.rs", "fn main() {\n", Some((1, 3))),
                text_file("/repo/a.rs", "fn main() {\n", None),
            ],
            &[]
        ),
        "File: /repo/a.rs\n1|fn main() {\n2|\n\nFile: /repo/a.rs\n1|fn main() {"
    );
}

/// The client's size limit counts every line of a file read so far, so the line after the last one
/// shown is usually an ordinary line and the model reads on from it.
#[test]
fn a_read_the_client_cut_short_after_some_lines_reads_on_from_the_next_line() {
    assert_eq!(
        rendered(
            vec![
                text_file("/repo/big.log", "a\nb", Some((1, 2))),
                text_file("/repo/big.log", "x\ny", Some((40, 41))),
            ],
            &[]
        ),
        "File: /repo/big.log\n1|a\n2|b\nThe read stopped after line 2, at the size limit of one \
         read. Read on with a line range that starts at line 3.\n\nFile: /repo/big.log\n40|x\n41|y\n\
         The read stopped after line 41, at the size limit of one read. Read on with a line range \
         that starts at line 42."
    );
}

#[test]
fn a_read_the_client_cut_short_before_any_line_steps_past_the_first_line() {
    assert_eq!(
        rendered(
            vec![
                text_file("/repo/min.js", "", Some((1, 1))),
                text_file("/repo/min.js", "", Some((40, 40))),
            ],
            &[]
        ),
        "File: /repo/min.js\nNothing in the requested range could be shown, most likely because \
         line 1 alone is over the size limit of one read (or line 1 is blank and the line after \
         it is). To get past it, use a line range that starts at line 2.\n\nFile: /repo/min.js\n\
         Nothing in the requested range could be shown, most likely because line 40 alone is over \
         the size limit of one read (or line 40 is blank and the line after it is). To get past it, \
         use a line range that starts at line 41."
    );
}

#[test]
fn results_at_the_highest_line_numbers_render() {
    assert_eq!(
        rendered(
            vec![text_file("/a", "x", Some((4_294_967_294, u32::MAX)))],
            &[]
        ),
        "File: /a\n4294967294|x"
    );
    let stored_by_an_older_version =
        rendered(vec![text_file("/a", "", Some((u32::MAX, u32::MAX)))], &[]);
    assert!(
        stored_by_an_older_version.starts_with("File: /a\n"),
        "{stored_by_an_older_version}"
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
fn binary_files_give_their_type_and_size_and_images_point_to_where_they_are_shown() {
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
    let text = rendered(
        vec![
            binary_file("/repo/logo.png", &png),
            binary_file("/repo/app.bin", &[0, 1, 2]),
            binary_file("/repo/doc.pdf", b"%PDF-1.7"),
        ],
        &[],
    );
    assert_eq!(
        text,
        "File: /repo/logo.png\nPNG image, 10 bytes. The image is shown in the message after the \
         results.\n\nFile: /repo/app.bin\nBinary file (.bin), 3 bytes. The contents are not \
         shown.\n\nFile: /repo/doc.pdf\nPDF document, 8 bytes. The contents are not shown."
    );
}

/// The data URL of each image the model is shown for `files`.
fn shown_images(files: Vec<api::AnyFileContent>) -> Vec<(String, String)> {
    let outcome = Outcome::ReadFiles(api::ReadFilesResult {
        result: Some(Read::AnyFilesSuccess(AnyFilesSuccess {
            files,
            failed_reads: Vec::new(),
        })),
    });
    images(&outcome)
        .into_iter()
        .map(|(path, image)| {
            let url = serde_json::to_value(image).unwrap()["url"]
                .as_str()
                .unwrap()
                .to_owned();
            (path, url)
        })
        .collect()
}

#[test]
fn jpeg_gif_and_webp_files_are_shown_as_images() {
    let files = vec![
        binary_file("/repo/a.jpg", &[0xFF, 0xD8, 0xFF, 0xE0]),
        binary_file("/repo/b.gif", b"GIF87a"),
        binary_file("/repo/c.gif", b"GIF89a"),
        binary_file("/repo/d.webp", b"RIFF\x10\0\0\0WEBPVP8 "),
    ];

    assert_eq!(
        shown_images(files.clone()),
        [
            (
                "/repo/a.jpg".to_owned(),
                "data:image/jpeg;base64,/9j/4A==".to_owned()
            ),
            (
                "/repo/b.gif".to_owned(),
                "data:image/gif;base64,R0lGODdh".to_owned()
            ),
            (
                "/repo/c.gif".to_owned(),
                "data:image/gif;base64,R0lGODlh".to_owned()
            ),
            (
                "/repo/d.webp".to_owned(),
                "data:image/webp;base64,UklGRhAAAABXRUJQVlA4IA==".to_owned()
            ),
        ]
    );
    assert_eq!(
        rendered(files, &[]),
        "File: /repo/a.jpg\nJPEG image, 4 bytes. The image is shown in the message after the \
         results.\n\nFile: /repo/b.gif\nGIF image, 6 bytes. The image is shown in the message \
         after the results.\n\nFile: /repo/c.gif\nGIF image, 6 bytes. The image is shown in the \
         message after the results.\n\nFile: /repo/d.webp\nWebP image, 16 bytes. The image is \
         shown in the message after the results."
    );
}

#[test]
fn data_that_only_starts_like_an_image_is_not_shown() {
    let files = vec![
        binary_file("/repo/a.png", b"\x89PNG-not"),
        binary_file("/repo/b.gif", b"GIF8-not"),
        binary_file("/repo/c.wav", b"RIFF\x10\0\0\0WAVEfmt "),
    ];

    assert!(shown_images(files.clone()).is_empty());
    assert_eq!(
        rendered(files, &[]),
        "File: /repo/a.png\nBinary file (.png), 8 bytes. The contents are not shown.\n\nFile: \
         /repo/b.gif\nBinary file (.gif), 8 bytes. The contents are not shown.\n\nFile: \
         /repo/c.wav\nBinary file (.wav), 16 bytes. The contents are not shown."
    );
}

/// 1000 lines of 99 `x`s. Under a 19-byte header, lines 1 to 481 fill 49,935 bytes and line 482
/// would take the result past [`MAX_RESULT_BYTES`].
fn long_lines() -> String {
    vec!["x".repeat(99); 1000].join("\n")
}

#[test]
fn a_long_result_is_cut_at_a_line_and_says_where_it_stopped() {
    let text = rendered(
        vec![
            text_file("/repo/big.txt", &long_lines(), None),
            text_file("/repo/next.txt", "next", None),
        ],
        &[("/repo/missing.rs", "File does not exist")],
    );

    let (shown, note) = text.rsplit_once("\n\n").unwrap();
    assert_eq!(shown.len(), 49_935);
    assert!(shown.ends_with(&format!("\n481|{}", "x".repeat(99))));
    assert_eq!(
        note,
        "[Cut short at 50000 bytes: /repo/big.txt stops before line 482. Read on with a line range \
         that starts at line 482. Not shown: /repo/next.txt, /repo/missing.rs.]"
    );
}

#[test]
fn a_cut_result_does_not_name_an_image_it_shows_after_the_results_as_not_shown() {
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let text = rendered(
        vec![
            text_file("/repo/big.txt", &long_lines(), None),
            binary_file("/repo/logo.png", &png),
            text_file("/repo/next.txt", "next", None),
        ],
        &[],
    );

    let (_, note) = text.rsplit_once("\n\n").unwrap();
    assert_eq!(
        note,
        "[Cut short at 50000 bytes: /repo/big.txt stops before line 482. Read on with a line range \
         that starts at line 482. Not shown: /repo/next.txt.]"
    );
}

#[test]
fn a_whole_file_read_the_client_cut_short_is_cut_again_where_the_result_is_full() {
    let content = vec!["x".repeat(99); 10_000].join("\n");
    let text = rendered(
        vec![text_file("/repo/big.txt", &content, Some((1, 10_000)))],
        &[],
    );

    let (shown, note) = text.rsplit_once("\n\n").unwrap();
    assert!(shown.ends_with(&format!("\n481|{}", "x".repeat(99))));
    assert_eq!(
        note,
        "[Cut short at 50000 bytes: /repo/big.txt stops before line 482. Read on with a line range \
         that starts at line 482.]"
    );
}

#[test]
fn a_line_longer_than_a_result_can_hold_is_named_and_skipped() {
    let fits_alone = format!("a\n{}", "x".repeat(49_989));
    let too_long = format!("a\n{}\nb", "x".repeat(49_990));
    let first_too_long = "x".repeat(60_000);

    assert_eq!(
        rendered(vec![text_file("/a", &fits_alone, None)], &[]),
        "File: /a\n1|a\n\n[Cut short at 50000 bytes: /a stops before line 2. Read on with a line \
         range that starts at line 2.]"
    );
    assert_eq!(
        rendered(vec![text_file("/a", &too_long, None)], &[]),
        "File: /a\n1|a\n\n[Cut short at 50000 bytes: line 2 of /a is longer than that on its \
         own, so it is not shown. Read on with a line range that starts at line 3.]"
    );
    assert_eq!(
        rendered(vec![text_file("/a", &first_too_long, None)], &[]),
        "File: /a\n\n[Cut short at 50000 bytes: line 1 of /a is longer than that on its own, so \
         it is not shown.]"
    );
}

#[test]
fn a_cut_between_two_reads_of_one_file_names_the_read_left_out() {
    let fills_the_result = format!("1|{}", "x".repeat(49_981));
    assert_eq!(
        "File: /repo/b.rs\n".len() + fills_the_result.len(),
        MAX_RESULT_BYTES
    );

    let text = rendered(
        vec![
            text_file("/repo/b.rs", &fills_the_result[2..], Some((1, 501))),
            text_file("/repo/b.rs", "fn b() {}", Some((900, 951))),
        ],
        &[],
    );

    assert_eq!(
        text,
        format!(
            "File: /repo/b.rs\n{fills_the_result}\n\n[Cut short at 50000 bytes. Not shown: \
             /repo/b.rs from line 900.]"
        )
    );
}

#[test]
fn results_of_other_tools_are_not_this_tools_to_render() {
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &Map::new()), None);
    assert_eq!(
        (TOOL.render)(
            &Outcome::ReadFiles(api::ReadFilesResult { result: None }),
            &Map::new()
        ),
        Some("Error: the read returned no result.".to_owned())
    );
}
