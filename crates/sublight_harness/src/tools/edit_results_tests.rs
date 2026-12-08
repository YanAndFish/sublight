use api::apply_file_diffs_result::success::{DeletedFile, UpdatedFileContent};
use api::apply_file_diffs_result::{Error, Result as Applied, Success};
use serde_json::Map;
use warp_multi_agent_api as api;

use super::super::read_files::MAX_RESULT_BYTES;
use super::{NOT_WRITTEN, no_result, text};

fn updated(
    path: &str,
    content: &str,
    range: Option<(u32, u32)>,
    was_edited_by_user: bool,
) -> UpdatedFileContent {
    UpdatedFileContent {
        file: Some(api::FileContent {
            file_path: path.to_owned(),
            content: content.to_owned(),
            line_range: range.map(|(start, end)| api::FileContentLineRange { start, end }),
        }),
        was_edited_by_user,
    }
}

fn saved(files: Vec<UpdatedFileContent>) -> String {
    text(
        &api::ApplyFileDiffsResult {
            result: Some(Applied::Success(Success {
                updated_files_v2: files,
                ..Default::default()
            })),
        },
        "Applied.",
    )
}

/// The client sends each changed part with ten lines around it and does not cut the range at the
/// end of the file, so the numbers count the lines received from where the range starts.
#[test]
fn each_changed_part_is_numbered_from_where_its_range_starts() {
    assert_eq!(
        saved(vec![
            updated("/repo/a.rs", "x\ny\nz", Some((40, 61)), false),
            updated("/repo/a.rs", "tail\n", Some((90, 111)), false),
            updated("/repo/b.rs", "only", Some((1, 12)), false),
        ]),
        "Applied.\n\nFile: /repo/a.rs\n40|x\n41|y\n42|z\n\nFile: /repo/a.rs\n90|tail\n91|\n\n\
         File: /repo/b.rs\n1|only"
    );
}

#[test]
fn a_whole_file_is_numbered_from_one_without_a_line_for_its_last_newline() {
    assert_eq!(
        saved(vec![updated("/repo/new.txt", "one\ntwo\n", None, false)]),
        "Applied.\n\nFile: /repo/new.txt\n1|one\n2|two"
    );
    assert_eq!(
        saved(vec![updated("/repo/empty.txt", "", None, false)]),
        "Applied.\n\nFile: /repo/empty.txt\nThe file is empty."
    );
}

#[test]
fn a_change_the_user_edited_says_so_once_for_its_file() {
    assert_eq!(
        saved(vec![
            updated("/repo/a.rs", "a", Some((1, 2)), true),
            updated("/repo/a.rs", "b", Some((30, 31)), true),
            updated("/repo/b.rs", "c", Some((1, 2)), false),
        ]),
        "Applied.\n\nFile: /repo/a.rs\nThe user changed this edit while reviewing it, and the \
         lines below are what was saved. The file as it is now is what counts: do not change it \
         back.\n1|a\n\nFile: /repo/a.rs\n30|b\n\nFile: /repo/b.rs\n1|c"
    );
}

#[test]
fn an_empty_part_and_parts_without_a_file_are_accounted_for() {
    assert_eq!(
        saved(vec![
            updated("/repo/a.rs", "", Some((1, 11)), false),
            UpdatedFileContent {
                file: None,
                was_edited_by_user: true,
            },
        ]),
        "Applied.\n\nFile: /repo/a.rs\nNothing to show here: the file is empty now, or this part \
         of it is a single blank line."
    );
    assert_eq!(saved(Vec::new()), "Applied.");
    let with_deletions = text(
        &api::ApplyFileDiffsResult {
            result: Some(Applied::Success(Success {
                deleted_files: vec![
                    DeletedFile {
                        file_path: "/repo/old.rs".to_owned(),
                    },
                    DeletedFile {
                        file_path: "/repo/older.rs".to_owned(),
                    },
                ],
                ..Default::default()
            })),
        },
        "Applied.",
    );
    assert_eq!(
        with_deletions,
        "Applied.\n\nDeleted: /repo/old.rs, /repo/older.rs"
    );
}

#[test]
fn a_long_result_is_cut_like_a_read_and_says_where_to_read_on() {
    let content = vec!["x".repeat(99); 1000].join("\n");
    let text = saved(vec![
        updated("/repo/big.txt", &content, None, false),
        updated("/repo/next.txt", "next", Some((3, 14)), false),
    ]);

    let (shown, note) = text.rsplit_once("\n\n").unwrap();
    assert!(shown.len() <= "Applied.\n\n".len() + MAX_RESULT_BYTES);
    assert!(shown.ends_with(&format!("\n481|{}", "x".repeat(99))));
    assert_eq!(
        note,
        "[Cut short at 50000 bytes: /repo/big.txt stops before line 482. Read on with a line range \
         that starts at line 482. Not shown: /repo/next.txt from line 3.]"
    );
}

#[test]
fn a_failure_passes_on_the_clients_message_and_what_was_written() {
    let failed = |message: &str| {
        text(
            &api::ApplyFileDiffsResult {
                result: Some(Applied::Error(Error {
                    message: message.to_owned(),
                })),
            },
            "Applied.",
        )
    };

    assert_eq!(
        failed(
            "Could not apply all diffs to /repo/a.rs. The following search blocks did not match \
             the current file contents:\nSearch block 2."
        ),
        format!(
            "Error: Could not apply all diffs to /repo/a.rs. The following search blocks did not \
             match the current file contents:\nSearch block 2.\n\n{NOT_WRITTEN}"
        )
    );
    assert!(NOT_WRITTEN.contains("nothing of the call is written"));
    assert!(NOT_WRITTEN.contains("may have been saved"));
    let long = failed(&"e".repeat(3_000));
    assert!(
        long.contains("[1000 more bytes not shown]"),
        "the message is quoted up to a limit"
    );
    assert_eq!(
        text(&api::ApplyFileDiffsResult { result: None }, "Applied."),
        "Error: the change returned no result."
    );
}

/// A change cancelled while its files were being saved loses its result like a rejected one.
#[test]
fn a_change_without_a_result_may_have_been_saved() {
    let text = no_result(&Map::new());
    assert!(
        text.contains("Most likely the user rejected or cancelled"),
        "{text}"
    );
    assert!(
        text.contains("may also have been accepted and saved"),
        "{text}"
    );
    assert!(
        text.contains("Read the file before you send the change again"),
        "{text}"
    );
}
