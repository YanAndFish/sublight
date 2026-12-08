use api::apply_file_diffs_result::success::{DeletedFile, UpdatedFileContent};
use api::apply_file_diffs_result::{Error, Result as Applied, Success};
use serde_json::Map;
use warp_multi_agent_api as api;

use super::super::read_files::MAX_RESULT_BYTES;
use super::{no_result, text};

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

fn failed(message: &str) -> String {
    text(
        &api::ApplyFileDiffsResult {
            result: Some(Applied::Error(Error {
                message: message.to_owned(),
            })),
        },
        "Applied.",
    )
}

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
fn a_part_whose_range_starts_at_0_is_numbered_from_1() {
    assert_eq!(
        saved(vec![updated("/repo/a.rs", "x\ny", Some((0, 2)), false)]),
        "Applied.\n\nFile: /repo/a.rs\n1|x\n2|y"
    );
}

#[test]
fn a_part_that_starts_at_the_last_line_number_shows_only_that_line() {
    assert_eq!(
        saved(vec![updated(
            "/repo/a.rs",
            "x\ny",
            Some((4_294_967_295, 4_294_967_295)),
            false
        )]),
        "Applied.\n\nFile: /repo/a.rs\n4294967295|x"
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
fn the_files_the_user_edited_are_named_once_after_the_first_line() {
    assert_eq!(
        saved(vec![
            updated("/repo/a.rs", "a", Some((1, 2)), true),
            updated("/repo/b.rs", "b", Some((1, 2)), false),
            updated("/repo/a.rs", "c", Some((30, 31)), true),
            updated("/repo/c.rs", "d", Some((1, 2)), true),
        ]),
        "Applied.\n\nThe user edited your change while reviewing it, in: /repo/a.rs, /repo/c.rs. \
         Those files as they are now are what counts, not what you sent: do not change them \
         back.\n\nFile: /repo/a.rs\n1|a\n\nFile: /repo/b.rs\n1|b\n\nFile: /repo/a.rs\n30|c\n\n\
         File: /repo/c.rs\n1|d"
    );
}

#[test]
fn a_file_the_user_edited_is_named_when_its_lines_are_cut() {
    let content = vec!["x".repeat(99); 1000].join("\n");
    let text = saved(vec![
        updated("/repo/big.txt", &content, None, false),
        updated("/repo/edited.txt", "kept", Some((3, 14)), true),
    ]);

    assert!(
        text.starts_with(
            "Applied.\n\nThe user edited your change while reviewing it, in: /repo/edited.txt. \
             Those files as they are now are what counts, not what you sent: do not change them \
             back.\n\nFile: /repo/big.txt\n1|"
        ),
        "{text}"
    );
    assert!(
        text.ends_with("Not shown: /repo/edited.txt from line 3.]"),
        "{text}"
    );
}

#[test]
fn an_empty_part_says_why_it_shows_no_line() {
    assert_eq!(
        saved(vec![updated("/repo/a.rs", "", Some((1, 11)), false)]),
        "Applied.\n\nFile: /repo/a.rs\nNothing to show here: the file is empty now, or this part \
         of it is a single blank line."
    );
}

#[test]
fn parts_without_a_file_are_left_out() {
    let without_file = UpdatedFileContent {
        file: None,
        was_edited_by_user: true,
    };

    assert_eq!(saved(vec![without_file]), "Applied.");
}

#[test]
fn deleted_files_are_listed_last() {
    let with_deletions = text(
        &api::ApplyFileDiffsResult {
            result: Some(Applied::Success(Success {
                updated_files_v2: vec![updated("/repo/a.rs", "a", Some((1, 2)), false)],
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
        "Applied.\n\nFile: /repo/a.rs\n1|a\n\nDeleted: /repo/old.rs, /repo/older.rs"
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
    assert_eq!(
        failed(
            "Could not apply all diffs to /repo/a.rs. The following search blocks did not match \
             the current file contents:\nSearch block 2."
        ),
        "Error: Could not apply all diffs to /repo/a.rs. The following search blocks did not \
         match the current file contents:\nSearch block 2.\n\nWhen a search text does not match, \
         or a file is missing, already exists or cannot be read, nothing of the call is written. \
         When a file fails to save, the other files of the call may have been saved: read them \
         before you try again."
    );
}

#[test]
fn a_long_failure_message_is_quoted_up_to_a_limit() {
    let long = failed(&"e".repeat(3_000));

    assert!(long.contains("[1000 more bytes not shown]"), "{long}");
}

#[test]
fn a_change_that_returned_no_result_says_so() {
    assert_eq!(
        text(&api::ApplyFileDiffsResult { result: None }, "Applied."),
        "Error: the change returned no result."
    );
}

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
