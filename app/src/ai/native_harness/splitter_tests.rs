use super::*;

/// Lines the client finds no command in: only separators, redirections and empty substitutions.
/// The default profile runs each of them without asking. The first group is the list in the design
/// doc (section 5.10); the second, other spellings the doc names as creating or clearing a file.
const NOTHING_TO_RUN: &[&str] = &[
    ";", "&&", "()", "{}", "{ }", ">", ">|", "$()", "\"$()\"", "$(())", "<()", "\\\n", ">{}",
    "> {}", ">}", ">$(())", ">{}$(())", ">{$(())}", "&>{}", "<{}", ">\u{a0}", "\u{a0};", "``",
    ">|{}", ">{", ">{{}}",
];

const COMMANDS: &[&str] = &[
    "ls",
    "git status",
    "echo hi > out.txt",
    "cd /tmp && ls -la",
    "ls \\\n  -la",
    "$(which ls)",
    "> out.txt",
    "exit",
];

#[test]
fn a_line_of_separators_redirections_and_empty_substitutions_holds_no_command() {
    for line in NOTHING_TO_RUN {
        assert!(!ClientSplitter.finds_command(line), "{line:?}");
    }
}

#[test]
fn ordinary_command_lines_hold_a_command() {
    for line in COMMANDS {
        assert!(ClientSplitter.finds_command(line), "{line:?}");
    }
}

/// A backslash before a line break joins the lines in a POSIX shell, and the client joins them
/// before it splits; PowerShell reads the backslash as a word.
#[test]
fn a_line_that_holds_a_command_for_one_escape_character_only_holds_none() {
    let line = "\\\n";
    assert!(decompose_command(" ", EscapeChar::Backslash).0.is_empty());
    assert!(!decompose_command(line, EscapeChar::Backtick).0.is_empty());
    assert!(!ClientSplitter.finds_command(line));
}
