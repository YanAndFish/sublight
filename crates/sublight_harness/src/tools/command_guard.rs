//! Refuses commands that must not reach the client: those that would end or break the user's shell
//! session, and those the client would run without asking because it finds no command in them.

use crate::CommandSplitter;
use crate::shell_guard::{self, Found, Hazard, ShellKind};

/// Why a command the model asked to run is not sent to the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    Hazard(Found),
    /// The client finds no command in it, so it would run it without asking the user.
    NothingToRun {
        command: String,
    },
}

impl Refusal {
    /// A stable name for logs and card codes.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Hazard(found) => match found.hazard {
                Hazard::Exits => "exits",
                Hazard::ReplacesShell => "replaces_shell",
                Hazard::ExitsOnError => "exits_on_error",
                Hazard::KillsShell => "kills_shell",
            },
            Self::NothingToRun { .. } => "nothing_to_run",
        }
    }
}

pub(crate) fn refusal(
    command: &str,
    shell: ShellKind,
    splitter: &dyn CommandSplitter,
) -> Option<Refusal> {
    if let Some(found) = shell_guard::hazard(command, shell) {
        return Some(Refusal::Hazard(found));
    }
    (!splitter.finds_command(command)).then(|| Refusal::NothingToRun {
        command: command.to_owned(),
    })
}

/// What the model reads in place of the result of a command refused in a session of `shell`.
pub(crate) fn text(refusal: &Refusal, shell: ShellKind) -> String {
    let (hazard, culprit) = match refusal {
        Refusal::Hazard(Found { hazard, culprit }) => (hazard, culprit),
        Refusal::NothingToRun { .. } => {
            return "Not run: this command line holds no command to run.".to_owned();
        }
    };
    let (effect, instead) = match hazard {
        Hazard::Exits => (
            "would end the user's shell session",
            "Leave out `exit` and `logout`: to stop early, end the command list there, and for an \
             exit status use a subshell, such as `( …; exit 1 )`.",
        ),
        Hazard::ReplacesShell => (
            "would replace the user's shell, or redirect its own input or output, with `exec`",
            "Run the program without `exec`, or put the `exec` in a subshell, such as `( exec … )`.",
        ),
        Hazard::ExitsOnError => (
            "would make the user's shell exit, or its prompt fail, when a later command fails or \
             uses an unset variable",
            "To stop at the first failure, put the option and the commands in a subshell, such as \
             `( set -e; … )` or `bash -c 'set -e; …'`, or join the commands with `&&`.",
        ),
        Hazard::KillsShell => (
            "would kill or stop the user's shell, its parent or all of the user's processes",
            "Signal only the processes you mean, such as by their process ids.",
        ),
    };
    // Fish's `set -e NAME` erases a variable, but it is refused unless the session is known to run
    // fish, and `set -e` without a name is refused in every session. `set --erase NAME` passes in
    // every session.
    let erase_in_fish = match shell {
        ShellKind::Fish | ShellKind::Unknown if *hazard == Hazard::ExitsOnError => {
            " In fish, erase a variable with `set --erase NAME`."
        }
        ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish | ShellKind::Unknown => "",
    };
    format!(
        "Not run: the command was not sent to the terminal, because `{culprit}` {effect}. Commands \
         run in the user's own interactive shell session, which has to stay open and usable for \
         the user. {instead}{erase_in_fish}"
    )
}

#[cfg(test)]
#[path = "command_guard_tests.rs"]
mod tests;
