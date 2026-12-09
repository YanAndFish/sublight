//! Recognizes commands that would end or break the interactive shell session they are sent to.
//!
//! The session's shell may be bash, zsh or fish, so a command is flagged when bash or zsh would
//! lose the session. The one exception keeps fish's `set -e NAME` usable; see
//! [`set_exits_on_error`].

mod lexer;

use std::iter::{self, Peekable};
use std::slice;

use lexer::{Command, Comments, Part, Scope, Word};

/// Why a command must not be sent to the user's interactive shell session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hazard {
    /// Ends the shell: `exit`, `logout`, zsh's `bye`.
    Exits,
    /// Replaces the shell, or redirects its own streams, with `exec`.
    ReplacesShell,
    /// Makes the shell exit, or its prompt hooks fail, when a later command fails or expands an
    /// unset variable.
    ExitsOnError,
    /// Kills or stops the shell's process, its parent, or every process the user owns.
    KillsShell,
}

/// A command that would end or break the shell session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub hazard: Hazard,
    /// The simple command that does it, as written, e.g. `set -euo pipefail`.
    pub culprit: String,
}

/// How many `eval` or `trap` actions deep a command is examined.
const MAX_NESTING: u8 = 8;

/// Parameters that expand to the shell's process id, or its parent's. A subshell keeps the values
/// of the shell it was forked from.
const SHELL_PIDS: [&str; 3] = ["$", "PPID", "BASHPID"];

const SHELLS: [&str; 8] = ["zsh", "bash", "sh", "fish", "dash", "ksh", "tcsh", "csh"];

/// Commands that run their arguments as a program, after the session has expanded `$$` in them.
const WRAPPERS: [&str; 8] = [
    "sudo", "doas", "env", "nohup", "nice", "timeout", "xargs", "exec",
];

/// Options of `pkill` that take a value, in the macOS and procps versions.
const PKILL_VALUE_OPTIONS: &str = "FGgPstUu";
/// Options of `killall` that take a value, in the macOS and psmisc versions.
const KILLALL_VALUE_OPTIONS: &str = "cnostuyZ";

/// The first simple command in `command` that would end or break the shell session it runs in.
pub(crate) fn hazard(command: &str) -> Option<Found> {
    find(command, Scope::Current, 0)
}

/// Reads `source` with `#` starting a comment, as bash does, and when it holds a `#`, again with
/// `#` as an ordinary character, as interactive zsh does by default.
fn find(source: &str, scope: Scope, nesting: u8) -> Option<Found> {
    let readings: &[Comments] = if source.contains('#') {
        &[Comments::On, Comments::Off]
    } else {
        &[Comments::On]
    };
    readings.iter().find_map(|&comments| {
        lexer::simple_commands(source, comments, scope)
            .into_iter()
            .find_map(|command| {
                classify(&command, nesting).map(|hazard| Found {
                    hazard,
                    culprit: command.text,
                })
            })
    })
}

fn classify(command: &Command, nesting: u8) -> Option<Hazard> {
    let words = command_words(&command.words)?;
    let (name, args) = words.split_first()?;
    let in_session = command.scope == Scope::Current;
    match name.literal()? {
        "exit" | "logout" | "bye" if in_session => Some(Hazard::Exits),
        "exec" if in_session => Some(Hazard::ReplacesShell),
        "set" if in_session && set_exits_on_error(args) => Some(Hazard::ExitsOnError),
        "setopt" if in_session && setopt_exits_on_error(args, false) => Some(Hazard::ExitsOnError),
        "unsetopt" if in_session && setopt_exits_on_error(args, true) => Some(Hazard::ExitsOnError),
        "emulate" => emulate(args, command.scope, nesting),
        "shopt" if in_session && shopt_exits_on_error(args) => Some(Hazard::ExitsOnError),
        "trap" if in_session => trap(args, nesting),
        "suspend" if in_session => Some(Hazard::KillsShell),
        "eval" => eval(args, command.scope, nesting),
        _ => kills_shell(words).then_some(Hazard::KillsShell),
    }
}

/// The words from the command word on, past assignments and precommand modifiers. None for a
/// `command -v` lookup, which runs nothing.
fn command_words(words: &[Word]) -> Option<&[Word]> {
    let mut rest = skip_assignments(words);
    // zsh's `nocorrect` may stand between assignments.
    if let Some((first, tail)) = rest.split_first()
        && first.literal() == Some("nocorrect")
    {
        rest = skip_assignments(tail);
    }
    loop {
        let (first, tail) = rest.split_first()?;
        match first.literal() {
            Some("noglob" | "-") => rest = tail,
            // bash's `builtin` takes `--`; zsh's does not.
            Some("builtin") => match tail.split_first() {
                Some((dashes, after)) if dashes.literal() == Some("--") => rest = after,
                _ => rest = tail,
            },
            Some("command") => {
                rest = tail;
                while let Some((option, tail)) = rest.split_first()
                    && let Some(option) = option.literal()
                    && option.len() > 1
                    && option.starts_with('-')
                {
                    if option.contains(['v', 'V']) {
                        return None;
                    }
                    rest = tail;
                    if option == "--" {
                        break;
                    }
                }
            }
            _ => return Some(rest),
        }
    }
}

fn skip_assignments(words: &[Word]) -> &[Word] {
    let start = words
        .iter()
        .position(|word| !is_assignment(word))
        .unwrap_or(words.len());
    &words[start..]
}

fn is_assignment(word: &Word) -> bool {
    let Some(Part::Literal(text)) = word.parts.first() else {
        return false;
    };
    let Some((name, _)) = text.split_once('=') else {
        return false;
    };
    is_name(name.strip_suffix('+').unwrap_or(name))
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// The shell options that make an interactive shell exit, or its hooks fail, on a later error.
#[derive(Default)]
struct OnError {
    errexit: bool,
    nounset: bool,
    /// zsh's `ERR_RETURN`: a function, a prompt hook included, returns at its first failure.
    errreturn: bool,
}

impl OnError {
    fn any(&self) -> bool {
        self.errexit || self.nounset || self.errreturn
    }

    fn set_letter(&mut self, letter: char, on: bool) {
        match letter {
            'e' => self.errexit = on,
            'u' => self.nounset = on,
            _ => {}
        }
    }

    /// Sets an option by name as zsh reads it: case and underscores ignored, a leading `no`
    /// inverting it. Bash's names are among these spellings.
    fn set_named(&mut self, name: &str, on: bool) {
        let name = name.replace('_', "").to_ascii_lowercase();
        let (name, on) = match name.strip_prefix("no") {
            Some(base @ ("errexit" | "errreturn" | "unset")) => (base, !on),
            _ => (name.as_str(), on),
        };
        match name {
            "errexit" => self.errexit = on,
            "errreturn" => self.errreturn = on,
            "unset" => self.nounset = !on,
            _ => {}
        }
    }

    /// Applies a cluster of option letters that followed `-` (`on`) or `+`, taking the name of `o`
    /// as `dialect` does, from the cluster or from `words`.
    fn set_letters<'a>(
        &mut self,
        letters: &'a str,
        on: bool,
        dialect: Dialect,
        words: &mut Peekable<slice::Iter<'a, Word>>,
    ) {
        for (index, letter) in letters.char_indices() {
            if letter != 'o' {
                self.set_letter(letter, on);
                continue;
            }
            let glued = &letters[index + 1..];
            let name = match dialect {
                Dialect::Zsh if !glued.is_empty() => {
                    self.set_named(glued, on);
                    return;
                }
                Dialect::Zsh => words.next(),
                Dialect::Bash => words.next_if(|word| {
                    !word
                        .literal()
                        .is_some_and(|text| text.starts_with(['-', '+']))
                }),
            };
            if let Some(name) = name.and_then(Word::literal) {
                self.set_named(name, on);
            }
        }
    }
}

/// How a shell reads the name of `o` in a cluster of option letters.
#[derive(Clone, Copy)]
enum Dialect {
    /// From the next word, unless it starts with `-` or `+`; the letters after `o` go on.
    Bash,
    /// From the rest of the cluster, or the next word when nothing follows `o`.
    Zsh,
}

/// Whether `set` turns on an option of [`OnError`] in bash or zsh. Fish's `set -e NAME`, which
/// erases a variable, is let through, though bash and zsh would turn on errexit for it.
fn set_exits_on_error(args: &[Word]) -> bool {
    [Dialect::Bash, Dialect::Zsh].into_iter().any(|dialect| {
        let (options, operands) = set_options(args, dialect);
        options.any() && !(operands && erases_fish_variables(args))
    })
}

/// What `set` does to the options of [`OnError`] as `dialect` reads it, and whether operands
/// follow its options.
fn set_options(args: &[Word], dialect: Dialect) -> (OnError, bool) {
    let mut options = OnError::default();
    let mut words = args.iter().peekable();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            return (options, true);
        };
        if text == "--" || text == "-" {
            return (options, words.next().is_some());
        }
        let on = match text.chars().next() {
            Some('-') => true,
            Some('+') => false,
            _ => return (options, true),
        };
        options.set_letters(&text[1..], on, dialect, &mut words);
    }
    (options, false)
}

/// Whether the options of `set` are fish's `-e`, with its scope letters, which erases the
/// variables named after them.
fn erases_fish_variables(args: &[Word]) -> bool {
    let mut erases = false;
    for word in args {
        let Some(letters) = word.literal().and_then(|text| text.strip_prefix('-')) else {
            break;
        };
        if letters == "-" {
            break;
        }
        if letters.is_empty() || !letters.chars().all(|letter| "eglUf".contains(letter)) {
            return false;
        }
        erases |= letters.contains('e');
    }
    erases
}

/// Whether zsh's `setopt`, or `unsetopt` when `unset` holds, turns on an option of [`OnError`].
fn setopt_exits_on_error(args: &[Word], unset: bool) -> bool {
    let mut options = OnError::default();
    let mut words = args.iter().peekable();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            continue;
        };
        match text.chars().next() {
            Some(sign @ ('-' | '+')) if text.len() > 1 => {
                options.set_letters(&text[1..], (sign == '-') != unset, Dialect::Zsh, &mut words);
            }
            _ => options.set_named(text, !unset),
        }
    }
    options.any()
}

/// The hazard of zsh's `emulate`: the options of [`OnError`] it leaves on, which `csh` emulation
/// starts with `nounset`, or what its `-c` code does, after which it restores every option.
fn emulate(args: &[Word], scope: Scope, nesting: u8) -> Option<Hazard> {
    let own_options = args
        .iter()
        .take_while(|word| {
            word.literal().is_some_and(|text| {
                text.len() > 1 && text.starts_with('-') && text[1..].chars().all(|c| "lLR".contains(c))
            })
        })
        .count();
    let mut words = args[own_options..].iter().peekable();
    let shell = words.next()?.literal()?;
    let mut options = OnError {
        nounset: shell.strip_prefix('r').unwrap_or(shell).starts_with('c'),
        ..OnError::default()
    };
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            continue;
        };
        let on = match text.chars().next() {
            Some('-') => true,
            Some('+') => false,
            _ => continue,
        };
        if &text[1..] == "c" {
            return eval(slice::from_ref(words.next()?), scope, nesting);
        }
        options.set_letters(&text[1..], on, Dialect::Zsh, &mut words);
    }
    (scope == Scope::Current && options.any()).then_some(Hazard::ExitsOnError)
}

/// Whether bash's `shopt -s -o` turns on an option of [`OnError`].
fn shopt_exits_on_error(args: &[Word]) -> bool {
    let mut set = false;
    let mut set_options = false;
    let mut options = OnError::default();
    for text in args.iter().filter_map(Word::literal) {
        match text.strip_prefix('-') {
            Some(letters) if !letters.is_empty() => {
                for letter in letters.chars() {
                    match letter {
                        's' => set = true,
                        'u' => set = false,
                        'o' => set_options = true,
                        _ => {}
                    }
                }
            }
            _ => options.set_named(text, true),
        }
    }
    set && set_options && options.any()
}

/// When a trap's action runs with nothing more from the user than the next command.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Trigger {
    /// After a command fails: bash's `ERR`, zsh's `ZERR`.
    Failure,
    /// Around every command: `DEBUG`.
    EveryCommand,
}

impl Trigger {
    fn of(condition: &str) -> Option<Self> {
        let condition = condition.to_ascii_uppercase();
        match condition.strip_prefix("SIG").unwrap_or(&condition) {
            "ERR" | "ZERR" => Some(Self::Failure),
            "DEBUG" => Some(Self::EveryCommand),
            _ => None,
        }
    }
}

/// The hazard of `trap` setting an action that would itself end or break the session on a
/// [`Trigger`]: on every command it does so at the next one; on failures, at the next that fails.
fn trap(args: &[Word], nesting: u8) -> Option<Hazard> {
    let operands = match args.first().and_then(Word::literal) {
        Some("--") => &args[1..],
        Some(option) if option.len() > 1 && option.starts_with('-') => return None,
        _ => args,
    };
    let (action, conditions) = operands.split_first()?;
    let trigger = conditions
        .iter()
        .filter_map(Word::literal)
        .filter_map(Trigger::of)
        .max()?;
    if nesting >= MAX_NESTING {
        return None;
    }
    let hazard = find(&action.source(), Scope::Current, nesting + 1)?.hazard;
    Some(match trigger {
        Trigger::EveryCommand => hazard,
        Trigger::Failure => Hazard::ExitsOnError,
    })
}

/// The hazard of what `eval` runs: its arguments joined, as written. What an expansion in them
/// holds is not known, so it stays an expansion.
fn eval(args: &[Word], scope: Scope, nesting: u8) -> Option<Hazard> {
    if nesting >= MAX_NESTING {
        return None;
    }
    let args = match args.split_first() {
        Some((dashes, rest)) if dashes.literal() == Some("--") => rest,
        _ => args,
    };
    let code = args.iter().map(Word::source).collect::<Vec<_>>().join(" ");
    find(&code, scope, nesting + 1).map(|found| found.hazard)
}

/// Whether the command signals the shell, its parent or every process, by pid or by name.
fn kills_shell(words: &[Word]) -> bool {
    let start = match words.first().and_then(Word::literal) {
        Some(wrapper) if WRAPPERS.contains(&wrapper) => {
            match words.iter().position(|word| kill_tool(word).is_some()) {
                Some(index) => index,
                None => return false,
            }
        }
        _ => 0,
    };
    let Some((tool, args)) = words[start..].split_first() else {
        return false;
    };
    match kill_tool(tool) {
        Some("kill") => kill_targets_shell(args),
        Some("pkill") => {
            let (patterns, exact) = name_patterns(args, PKILL_VALUE_OPTIONS);
            patterns.into_iter().any(|pattern| {
                if exact {
                    is_shell_name(pattern)
                } else {
                    pattern_matches_shell(pattern)
                }
            })
        }
        Some("killall") => name_patterns(args, KILLALL_VALUE_OPTIONS)
            .0
            .into_iter()
            .any(is_shell_name),
        _ => false,
    }
}

/// The name of the `kill`, `pkill` or `killall` program `word` runs, by path or by name.
fn kill_tool(word: &Word) -> Option<&str> {
    let name = word.literal()?;
    let name = name.rsplit('/').next().unwrap_or(name);
    matches!(name, "kill" | "pkill" | "killall").then_some(name)
}

/// Whether `kill` signals the shell, its parent, the shell's process group or every process.
/// Signal 0 only tests that a process exists.
fn kill_targets_shell(args: &[Word]) -> bool {
    let mut words = args.iter();
    let mut signal_given = false;
    while let Some(word) = words.next() {
        match word.literal() {
            Some("--") => break,
            Some("-l" | "-L") if !signal_given => return false,
            Some("-s" | "-n") if !signal_given => {
                signal_given = true;
                if words.next().and_then(Word::literal) == Some("0") {
                    return false;
                }
            }
            Some(option) if !signal_given && option.len() > 1 && option.starts_with('-') => {
                signal_given = true;
                if option == "-0" {
                    return false;
                }
            }
            _ => return iter::once(word).chain(words).any(is_shell_pid),
        }
    }
    words.any(is_shell_pid)
}

/// Whether a `kill` operand is the shell, its parent, the shell's process group (`0`, `-$$`) or
/// every process (`-1`).
fn is_shell_pid(word: &Word) -> bool {
    match word.parts.as_slice() {
        [Part::Param(name)] => SHELL_PIDS.contains(&name.as_str()),
        [Part::Literal(dash), Part::Param(name)] => {
            dash == "-" && SHELL_PIDS.contains(&name.as_str())
        }
        _ => matches!(word.literal(), Some("0" | "-1")),
    }
}

/// The process name patterns of a `pkill` or `killall` command line, and whether `-x` asks for
/// exact matches. A word that looks like an option but spells a login shell's name (`-zsh`)
/// counts as a pattern.
fn name_patterns<'a>(args: &'a [Word], value_options: &str) -> (Vec<&'a str>, bool) {
    let mut patterns = Vec::new();
    let mut exact = false;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            continue;
        };
        if text == "--" {
            patterns.extend(words.filter_map(Word::literal));
            break;
        }
        let Some(letters) = text
            .strip_prefix('-')
            .filter(|letters| !letters.is_empty() && !is_shell_name(letters))
        else {
            patterns.push(text);
            continue;
        };
        if letters == "-signal" {
            words.next();
            continue;
        }
        let is_signal = letters.len() > 1
            && letters
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        if letters.starts_with('-') || is_signal {
            continue;
        }
        for (index, letter) in letters.char_indices() {
            exact |= letter == 'x';
            if value_options.contains(letter) {
                if index + letter.len_utf8() == letters.len() {
                    words.next();
                }
                break;
            }
        }
    }
    (patterns, exact)
}

/// Whether `name` is a shell's process name, or a login shell's, which starts with `-`.
fn is_shell_name(name: &str) -> bool {
    SHELLS.contains(&name.strip_prefix('-').unwrap_or(name))
}

/// Whether an unanchored `pkill` pattern of plain characters matches a shell's process name.
fn pattern_matches_shell(pattern: &str) -> bool {
    let pattern = pattern.strip_prefix('^').unwrap_or(pattern);
    let pattern = pattern.strip_suffix('$').unwrap_or(pattern);
    !pattern.is_empty()
        && !pattern.contains(|c| "\\.[]()*+?{}|^$".contains(c))
        && SHELLS
            .iter()
            .any(|shell| format!("-{shell}").contains(pattern))
}

#[cfg(test)]
#[path = "shell_guard_tests.rs"]
mod tests;
