//! The client's command splitter, as the harness sees it.

use sublight_harness::CommandSplitter;
use warp_completer::parsers::simple::decompose_command;
use warp_util::path::EscapeChar;

/// Splits a command line the way `BlocklistAIPermissions::can_autoexecute_command` does before it
/// decides whether to ask the user.
pub(super) struct ClientSplitter;

impl CommandSplitter for ClientSplitter {
    fn finds_command(&self, command: &str) -> bool {
        // The harness does not know which shell the session runs, so a line holds a command only
        // when it does for both escape characters.
        [EscapeChar::Backslash, EscapeChar::Backtick]
            .into_iter()
            .all(|escape_char| {
                let joined = match escape_char {
                    EscapeChar::Backslash => command.replace("\\\n", " "),
                    EscapeChar::Backtick => command.replace("`\n", " "),
                };
                !decompose_command(&joined, escape_char).0.is_empty()
            })
    }
}

#[cfg(test)]
#[path = "splitter_tests.rs"]
mod tests;
