use api::file_glob_v2_result::success::FileGlobMatch;
use api::file_glob_v2_result::{Error, Result as Found, Success};
use api::message::tool_call::Tool as Action;
use api::message::tool_call_result::Result as Outcome;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::TOOL;

fn object(arguments: Value) -> Map<String, Value> {
    let Value::Object(arguments) = arguments else {
        panic!("the test passes an object");
    };
    arguments
}

/// The patterns and the directory of the action the arguments become.
fn parsed(arguments: Value) -> Result<(Vec<String>, String), String> {
    match (TOOL.parse)(&object(arguments))? {
        Action::FileGlobV2(glob) => {
            assert_eq!(
                (glob.max_matches, glob.max_depth, glob.min_depth),
                (0, 0, 0),
                "no limits: the client ignores them"
            );
            Ok((glob.patterns, glob.search_dir))
        }
        other => panic!("expected FileGlobV2, got {other:?}"),
    }
}

fn success(paths: &[&str], warnings: &str) -> Outcome {
    Outcome::FileGlobV2(api::FileGlobV2Result {
        result: Some(Found::Success(Success {
            matched_files: paths
                .iter()
                .map(|path| FileGlobMatch {
                    file_path: (*path).to_owned(),
                })
                .collect(),
            warnings: warnings.to_owned(),
        })),
    })
}

fn rendered(outcome: &Outcome, arguments: Value) -> String {
    (TOOL.render)(outcome, &object(arguments)).expect("a FileGlobV2 result renders")
}

fn one_pattern() -> Value {
    json!({ "patterns": ["*.rs"] })
}

#[test]
fn the_model_sees_patterns_and_an_optional_directory() {
    assert_eq!(TOOL.name, "file_glob");
    assert_eq!(TOOL.declared_as, api::ToolType::FileGlobV2);
    let schema = (TOOL.parameters)();
    assert_eq!(schema["required"], json!(["patterns"]));
    assert_eq!(schema["properties"]["patterns"]["type"], "array");
    assert_eq!(schema["properties"]["patterns"]["minItems"], 1);
    assert_eq!(schema["properties"]["patterns"]["items"]["type"], "string");
    assert_eq!(schema["properties"]["search_dir"]["type"], "string");
    assert_eq!(
        schema["properties"].as_object().unwrap().len(),
        2,
        "no depth or count limits"
    );
}

#[test]
fn the_arguments_become_a_file_glob_v2_action_searching_the_working_directory_by_default() {
    assert_eq!(
        parsed(json!({ "patterns": ["*.rs", "Cargo.toml"], "search_dir": "/repo/src" })),
        Ok((
            vec!["*.rs".to_owned(), "Cargo.toml".to_owned()],
            "/repo/src".to_owned()
        ))
    );
    for left_out in [
        json!({ "patterns": ["*.rs"] }),
        json!({ "patterns": ["*.rs"], "search_dir": null }),
        json!({ "patterns": ["*.rs"], "search_dir": " " }),
    ] {
        assert_eq!(
            parsed(left_out.clone()),
            Ok((vec!["*.rs".to_owned()], String::new())),
            "{left_out}"
        );
    }
}

#[test]
fn a_directory_that_starts_with_a_dash_goes_out_as_a_relative_path() {
    assert_eq!(
        parsed(json!({ "patterns": ["-*.rs"], "search_dir": "-build" })),
        Ok((vec!["-*.rs".to_owned()], "./-build".to_owned()))
    );
}

#[test]
fn malformed_arguments_say_what_is_wrong() {
    let cases = [
        (json!({}), "`patterns` is missing"),
        (json!({ "patterns": [] }), "`patterns` must be an array"),
        (json!({ "patterns": "*.rs" }), "`patterns` must be an array"),
        (
            json!({ "patterns": ["*.rs", ""] }),
            "`patterns[1]` must be a non-empty string",
        ),
        (
            json!({ "patterns": [7] }),
            "`patterns[0]` must be a non-empty string",
        ),
        (
            json!({ "patterns": ["*.rs"], "search_dir": 3 }),
            "`search_dir` must be a string",
        ),
        (
            json!({ "patterns": ["*.rs"], "path": "/repo" }),
            "`path` is not an argument of this tool, which takes only `patterns` and `search_dir`",
        ),
    ];
    for (arguments, expected) in cases {
        let error = parsed(arguments.clone()).expect_err(&arguments.to_string());
        assert!(error.contains(expected), "{arguments}: {error}");
    }
}

#[test]
fn a_pattern_with_a_directory_in_it_is_refused_with_the_way_to_write_it() {
    for pattern in ["src/*.rs", "**/*.rs", "/repo/Cargo.toml"] {
        let error = parsed(json!({ "patterns": ["*.md", pattern] })).expect_err(pattern);
        assert!(
            error.starts_with(&format!("`patterns[1]` is {pattern:?}, which contains `/`")),
            "{error}"
        );
        assert!(
            error.contains("put the directory in `search_dir`"),
            "{error}"
        );
        assert!(error.contains("`**/` is never needed"), "{error}");
    }
}

/// The client joins each pattern to the search directory without normalizing it, and `git ls-files`
/// reads `DIR/..` as the parent directory. A backslash separates directories where the client's
/// paths are Windows paths.
#[test]
fn a_pattern_that_names_the_parent_directory_is_refused_with_the_way_to_search_there() {
    for pattern in ["..", "..\\.ssh", "src\\..\\..\\secret"] {
        let error = parsed(json!({ "patterns": ["*.md", pattern] })).expect_err(pattern);
        assert_eq!(
            error,
            format!(
                "`patterns[1]` is {pattern:?}, which names the parent directory. Patterns match \
                 file names below `search_dir` only: to search a parent directory, put its \
                 absolute path in `search_dir`"
            )
        );
    }
}

/// None of these leads out of the search directory: `git ls-files` and `find` never list a `..`
/// entry, and the client passes a pattern after `--` or as the value of `-name`, never as an option.
#[test]
fn a_pattern_that_only_looks_like_a_way_out_goes_out_unchanged() {
    for pattern in [".", ".*", "..*", "...", "a..b", "-*.rs", "-delete"] {
        assert_eq!(
            parsed(json!({ "patterns": [pattern] })),
            Ok((vec![pattern.to_owned()], String::new())),
            "{pattern}"
        );
    }
}

#[test]
fn a_pattern_with_a_line_break_is_refused_with_the_way_to_give_several() {
    assert_eq!(
        parsed(json!({ "patterns": ["*.md", "*.rs\n*.toml"] })),
        Err(
            "`patterns[1]` contains a line break, which no file name the search reports can \
             hold. Give several patterns as separate elements of `patterns`"
                .to_owned()
        )
    );
}

#[test]
fn the_paths_are_listed_sorted_once_each() {
    let text = rendered(
        &success(&["/repo/src/b.rs", "/repo/a.rs", "/repo/src/b.rs"], ""),
        one_pattern(),
    );
    assert_eq!(text, "/repo/a.rs\n/repo/src/b.rs");
}

#[test]
fn a_call_with_several_patterns_warns_that_directories_may_be_listed() {
    let outcome = success(&["/repo/a.rs", "/repo/tests"], "");
    let note = "\n\nOutside a git repository this list may also hold directories whose names match \
                the second or a later pattern.";

    assert_eq!(
        rendered(&outcome, json!({ "patterns": ["*.rs", "tests"] })),
        format!("/repo/a.rs\n/repo/tests{note}")
    );
    assert_eq!(
        rendered(&outcome, json!({ "patterns": ["*"] })),
        "/repo/a.rs\n/repo/tests"
    );
    assert_eq!(
        rendered(&outcome, json!({})),
        format!("/repo/a.rs\n/repo/tests{note}"),
        "arguments that no longer parse may have had several patterns"
    );
    assert_eq!(
        rendered(&success(&[], ""), json!({ "patterns": ["*.rs", "tests"] })),
        "No files match."
    );
}

#[test]
fn a_list_is_whole_up_to_five_hundred_paths() {
    let listed = |count: usize| {
        let paths: Vec<String> = (0..count)
            .map(|index| format!("/repo/{index:04}.rs"))
            .collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        rendered(&success(&paths, ""), one_pattern())
    };

    let five_hundred = listed(500);
    assert_eq!(five_hundred.lines().count(), 500);
    assert!(five_hundred.ends_with("/repo/0499.rs"), "{five_hundred}");
    assert!(listed(501).ends_with(
        "/repo/0499.rs\n\n[Cut short: 1 more not shown. Use narrower patterns or a smaller \
         directory.]"
    ));
    assert!(listed(507).ends_with(
        "/repo/0499.rs\n\n[Cut short: 7 more not shown. Use narrower patterns or a smaller \
         directory.]"
    ));
}

#[test]
fn a_first_path_too_long_to_show_leaves_only_the_count() {
    let long = format!("/{}", "a".repeat(50_000));

    assert_eq!(
        rendered(&success(&[long.as_str(), "/b.rs"], ""), one_pattern()),
        "[Cut short: 2 more not shown. Use narrower patterns or a smaller directory.]"
    );
}

#[test]
fn long_paths_are_cut_before_the_list_grows_past_its_byte_limit() {
    let paths: Vec<String> = (0..100)
        .map(|index| format!("/{}{index:03}", "x".repeat(995)))
        .collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();

    let text = rendered(&success(&paths, ""), one_pattern());

    let (listed, note) = text.split_once("\n\n").unwrap();
    assert_eq!(listed.lines().count(), 50, "{} bytes", listed.len());
    assert!(note.starts_with("[Cut short: 50 more not shown."), "{note}");
}

#[test]
fn a_failure_passes_on_the_clients_message_and_suggests_a_smaller_directory() {
    let failed = |message: &str| {
        Outcome::FileGlobV2(api::FileGlobV2Result {
            result: Some(Found::Error(Error {
                message: message.to_owned(),
            })),
        })
    };

    assert_eq!(
        rendered(
            &failed("find: /repo/private: Permission denied\n"),
            one_pattern()
        ),
        "Error: find: /repo/private: Permission denied\n\nThe search fails as a whole when it \
         takes longer than 10 seconds or, outside a git repository, when it meets a directory it \
         cannot read. Try a smaller directory."
    );
    let long = rendered(&failed(&"denied\n".repeat(1000)), one_pattern());
    assert!(
        long.contains("\n[4999 more bytes not shown]\n"),
        "{}",
        &long[1900..]
    );
}

#[test]
fn warnings_follow_the_list() {
    assert_eq!(
        rendered(
            &success(&["/repo/a.rs"], "find: /repo/x: Permission denied\n"),
            one_pattern()
        ),
        "/repo/a.rs\n\nWarnings: find: /repo/x: Permission denied"
    );
}

#[test]
fn results_of_other_tools_are_not_this_tools_to_render() {
    assert_eq!((TOOL.render)(&Outcome::Cancel(()), &Map::new()), None);
    assert_eq!(
        rendered(
            &Outcome::FileGlobV2(api::FileGlobV2Result { result: None }),
            one_pattern()
        ),
        "Error: the search returned no result."
    );
}
