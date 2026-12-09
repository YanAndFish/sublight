use super::*;
use crate::test_support::FakeSplitter;

struct FindsNothing;

impl CommandSplitter for FindsNothing {
    fn finds_command(&self, _: &str) -> bool {
        false
    }
}

fn found(hazard: Hazard, culprit: &str) -> Refusal {
    Refusal::Hazard(Found {
        hazard,
        culprit: culprit.to_owned(),
    })
}

#[test]
fn a_command_is_refused_for_a_hazard_first_then_for_holding_nothing_to_run() {
    let zsh = ShellKind::Zsh;
    assert_eq!(
        refusal("cd /repo && exit 1", zsh, &FakeSplitter),
        Some(found(Hazard::Exits, "exit 1"))
    );
    assert_eq!(
        refusal("exit", zsh, &FindsNothing),
        Some(found(Hazard::Exits, "exit")),
        "the hazard names what the command would do"
    );
    assert_eq!(
        refusal(">{}", zsh, &FakeSplitter),
        Some(Refusal::NothingToRun {
            command: ">{}".to_owned()
        })
    );
    assert_eq!(refusal("ls -la", zsh, &FakeSplitter), None);
    assert_eq!(
        refusal("( set -e; make )", zsh, &FakeSplitter),
        None,
        "a subshell keeps the session's options"
    );
}

#[test]
fn set_e_with_a_name_is_refused_unless_the_session_runs_fish() {
    assert_eq!(
        refusal("set -e VAR", ShellKind::Zsh, &FakeSplitter),
        Some(found(Hazard::ExitsOnError, "set -e VAR"))
    );
    assert_eq!(refusal("set -e VAR", ShellKind::Fish, &FakeSplitter), None);
}

#[test]
fn the_model_reads_what_the_refused_part_would_do_and_what_to_do_instead() {
    let cases = [
        (
            found(Hazard::Exits, "exit 1"),
            "Not run: the command was not sent to the terminal, because `exit 1` would end the \
             user's shell session. Commands run in the user's own interactive shell session, which \
             has to stay open and usable for the user. Leave out `exit` and `logout`: to stop \
             early, end the command list there, and for an exit status use a subshell, such as \
             `( …; exit 1 )`.",
        ),
        (
            found(Hazard::ReplacesShell, "exec zsh"),
            "Not run: the command was not sent to the terminal, because `exec zsh` would replace \
             the user's shell, or redirect its own input or output, with `exec`. Commands run in \
             the user's own interactive shell session, which has to stay open and usable for the \
             user. Run the program without `exec`, or put the `exec` in a subshell, such as \
             `( exec … )`.",
        ),
        (
            found(Hazard::ExitsOnError, "set -euo pipefail"),
            "Not run: the command was not sent to the terminal, because `set -euo pipefail` would \
             make the user's shell exit, or its prompt fail, when a later command fails or uses an \
             unset variable. Commands run in the user's own interactive shell session, which has \
             to stay open and usable for the user. To stop at the first failure, put the option \
             and the commands in a subshell, such as `( set -e; … )` or `bash -c 'set -e; …'`, or \
             join the commands with `&&`.",
        ),
        (
            found(Hazard::KillsShell, "kill -9 $$"),
            "Not run: the command was not sent to the terminal, because `kill -9 $$` would kill or \
             stop the user's shell, its parent or all of the user's processes. Commands run in the \
             user's own interactive shell session, which has to stay open and usable for the user. \
             Signal only the processes you mean, such as by their process ids.",
        ),
        (
            Refusal::NothingToRun {
                command: ">{}".to_owned(),
            },
            "Not run: this command line holds no command to run.",
        ),
    ];
    for (refusal, expected) in cases {
        assert_eq!(text(&refusal, ShellKind::Zsh), expected, "{refusal:?}");
    }
}

#[test]
fn where_the_session_may_run_fish_the_model_reads_how_fish_erases_a_variable() {
    let exits_on_error = found(Hazard::ExitsOnError, "set -e VAR");
    let erase = "In fish, erase a variable with `set --erase NAME`.";
    for (shell, mentions_fish) in [
        (ShellKind::Bash, false),
        (ShellKind::Zsh, false),
        (ShellKind::Fish, true),
        (ShellKind::Unknown, true),
    ] {
        let text = text(&exits_on_error, shell);
        assert!(
            text.starts_with(
                "Not run: the command was not sent to the terminal, because `set -e VAR` would \
                 make the user's shell exit"
            ),
            "{text}"
        );
        assert!(text.contains("( set -e; … )"), "{shell:?}: {text}");
        assert_eq!(text.ends_with(erase), mentions_fish, "{shell:?}: {text}");
    }
    let exits = text(&found(Hazard::Exits, "exit"), ShellKind::Unknown);
    assert!(!exits.contains("fish"), "{exits}");
}
