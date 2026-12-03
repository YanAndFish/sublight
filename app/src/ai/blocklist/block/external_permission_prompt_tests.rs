use super::*;
use crate::ai::agent_sdk::driver::harness::acp::local::PermissionChoice;

fn choice(id: &str, kind: PermissionChoiceKind) -> PermissionChoice {
    PermissionChoice {
        id: id.to_owned(),
        label: id.to_owned(),
        kind,
    }
}

fn prompt(
    title: &str,
    subject: PermissionSubject,
    options: Vec<PermissionChoice>,
) -> PermissionPrompt {
    PermissionPrompt {
        title: title.to_owned(),
        subject,
        options,
    }
}

fn edit(path: &str, old_text: Option<&str>, new_text: &str) -> FileEdit {
    FileEdit {
        path: path.to_owned(),
        old_text: old_text.map(str::to_owned),
        new_text: new_text.to_owned(),
    }
}

/// OpenCode's options, in its order.
fn opencode_options() -> Vec<PermissionChoice> {
    vec![
        choice("once", PermissionChoiceKind::AllowOnce),
        choice("always", PermissionChoiceKind::AllowAlways),
        choice("reject", PermissionChoiceKind::RejectOnce),
    ]
}

fn chosen(
    prompt: &PermissionPrompt,
    action: ExternalPermissionPromptAction,
) -> Option<Option<String>> {
    match chosen_option(prompt, action) {
        Choice::Option(id) => Some(Some(id)),
        Choice::Cancel => Some(None),
        Choice::Nothing => None,
    }
}

#[test]
fn a_command_titled_by_itself_shows_only_the_command() {
    let text = PromptText::of(&prompt(
        "echo probe",
        PermissionSubject::Command("echo probe".to_owned()),
        opencode_options(),
    ));

    assert_eq!(
        text,
        PromptText {
            question: "OK to run this command?".to_owned(),
            detail: None,
        }
    );
}

#[test]
fn a_title_that_says_more_than_the_command_is_shown_with_it() {
    let text = PromptText::of(&prompt(
        "Run the tests",
        PermissionSubject::Command("cargo test".to_owned()),
        opencode_options(),
    ));

    assert_eq!(text.detail.as_deref(), Some("Run the tests"));
}

#[test]
fn an_edit_titled_by_its_file_shows_only_the_file() {
    let text = PromptText::of(&prompt(
        "notes.txt",
        PermissionSubject::Edits(vec![edit("/work/notes.txt", Some("a\n"), "b\n")]),
        opencode_options(),
    ));

    assert_eq!(
        text,
        PromptText {
            question: "OK to make this edit?".to_owned(),
            detail: None,
        }
    );
}

#[test]
fn edits_to_several_files_are_counted_and_keep_a_title_naming_none_of_them() {
    let text = PromptText::of(&prompt(
        "Rename",
        PermissionSubject::Edits(vec![
            edit("/work/a.txt", Some("a\n"), "b\n"),
            edit("/work/b.txt", None, "b\n"),
        ]),
        opencode_options(),
    ));

    assert_eq!(
        text,
        PromptText {
            question: "OK to edit 2 files?".to_owned(),
            detail: Some("Rename".to_owned()),
        }
    );
}

#[test]
fn any_other_request_is_described_by_its_title() {
    let text = PromptText::of(&prompt(
        "webfetch https://example.com",
        PermissionSubject::Other,
        opencode_options(),
    ));

    assert_eq!(
        text,
        PromptText {
            question: "OK to continue?".to_owned(),
            detail: Some("webfetch https://example.com".to_owned()),
        }
    );
}

#[test]
fn an_edit_counts_the_lines_it_adds_and_removes() {
    assert_eq!(
        LineCounts::of(&edit(
            "/work/notes.txt",
            Some("line one\nline two\nline three\n"),
            "line one\nline 2\nline three\nline four\n"
        )),
        LineCounts {
            added: 2,
            removed: 1
        }
    );
    assert_eq!(
        LineCounts::of(&edit("/work/new.txt", None, "a\nb\n")),
        LineCounts {
            added: 2,
            removed: 0
        }
    );
}

#[test]
fn number_keys_pick_options_by_position() {
    let prompt = prompt("x", PermissionSubject::Other, opencode_options());

    assert_eq!(
        chosen(&prompt, ExternalPermissionPromptAction::Choose(1)),
        Some(Some("always".to_owned()))
    );
    assert_eq!(
        chosen(&prompt, ExternalPermissionPromptAction::Choose(3)),
        None
    );
}

/// A prompt offering only standing decisions.
fn standing_only() -> PermissionPrompt {
    prompt(
        "x",
        PermissionSubject::Other,
        vec![
            choice("always", PermissionChoiceKind::AllowAlways),
            choice("never", PermissionChoiceKind::RejectAlways),
        ],
    )
}

#[test]
fn enter_allows_once_and_does_nothing_without_an_allow_once_option() {
    let opencode = prompt("x", PermissionSubject::Other, opencode_options());

    assert_eq!(
        chosen(&opencode, ExternalPermissionPromptAction::AllowOnce),
        Some(Some("once".to_owned()))
    );
    assert_eq!(
        chosen(&standing_only(), ExternalPermissionPromptAction::AllowOnce),
        None
    );
}

#[test]
fn ctrl_c_rejects_once_and_cancels_without_a_reject_once_option() {
    let opencode = prompt("x", PermissionSubject::Other, opencode_options());

    assert_eq!(
        chosen(&opencode, ExternalPermissionPromptAction::RejectOnce),
        Some(Some("reject".to_owned()))
    );
    assert_eq!(
        chosen(&standing_only(), ExternalPermissionPromptAction::RejectOnce),
        Some(None)
    );
}
