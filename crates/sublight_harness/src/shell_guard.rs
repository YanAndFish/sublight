//! Recognizes commands that would end or break the interactive shell session they are sent to.
//!
//! A command is flagged when bash or zsh would lose the session, whatever shell the session runs.
//! The one exception keeps fish's `set -e NAME` usable in a session known to run fish; see [`set`].

mod lexer;

use std::iter::{self, Peekable};
use std::slice;

use lexer::{Command, Comments, Part, Scope, Word};
use regex::{Regex, RegexBuilder};

/// Why a command must not be sent to the user's interactive shell session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hazard {
    /// Ends the shell: `exit`, `logout`, zsh's `bye`, bash's `set -t`.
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

/// Signal names, without `SIG`, of macOS and Linux.
const SIGNALS: [&str; 36] = [
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "IOT", "EMT", "FPE", "KILL", "BUS", "SEGV", "SYS",
    "PIPE", "ALRM", "TERM", "URG", "STOP", "TSTP", "CONT", "CHLD", "CLD", "TTIN", "TTOU", "IO",
    "POLL", "XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "INFO", "USR1", "USR2", "PWR", "STKFLT",
];

/// The shell a session runs, as the client names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellKind {
    Bash,
    Zsh,
    Fish,
    /// Another shell, or one the client did not name.
    Unknown,
}

impl ShellKind {
    pub(crate) fn from_name(name: &str) -> Self {
        match name {
            "bash" => Self::Bash,
            "zsh" => Self::Zsh,
            "fish" => Self::Fish,
            _ => Self::Unknown,
        }
    }
}

/// The first simple command in `command` that would end or break the shell session it runs in, a
/// session of `shell`.
pub(crate) fn hazard(command: &str, shell: ShellKind) -> Option<Found> {
    find(command, Scope::Current, shell, 0)
}

/// Reads `source` with `#` starting a comment, as bash does, and when it holds a `#`, again with
/// `#` as an ordinary character, as interactive zsh does by default.
fn find(source: &str, scope: Scope, shell: ShellKind, nesting: u8) -> Option<Found> {
    let readings: &[Comments] = if source.contains('#') {
        &[Comments::On, Comments::Off]
    } else {
        &[Comments::On]
    };
    readings.iter().find_map(|&comments| {
        lexer::simple_commands(source, comments, scope)
            .into_iter()
            .find_map(|command| {
                classify(&command, shell, nesting).map(|hazard| Found {
                    hazard,
                    culprit: command.text,
                })
            })
    })
}

fn classify(command: &Command, shell: ShellKind, nesting: u8) -> Option<Hazard> {
    let words = command_words(&command.words)?;
    let (name, args) = words.split_first()?;
    let in_session = command.scope == Scope::Current;
    match name.literal()? {
        "exit" | "logout" | "bye" if in_session => Some(Hazard::Exits),
        "exec" if in_session => Some(Hazard::ReplacesShell),
        "set" if in_session => set(args, shell),
        "setopt" if in_session => setopt(args, false),
        "unsetopt" if in_session => setopt(args, true),
        "emulate" => emulate(args, command.scope, nesting),
        "shopt" if in_session => shopt(args),
        "trap" if in_session => trap(args, shell, nesting),
        "suspend" if in_session => Some(Hazard::KillsShell),
        "eval" => eval(args, command.scope, shell, nesting),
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

/// The shell options that end an interactive session, at once or at a later error.
#[derive(Default)]
struct Options {
    errexit: bool,
    nounset: bool,
    /// zsh's `ERR_RETURN`: a function, a prompt hook included, returns at its first failure.
    errreturn: bool,
    /// bash's `onecmd`: an interactive shell exits after the command that sets it.
    onecmd: bool,
}

impl Options {
    fn hazard(&self) -> Option<Hazard> {
        if self.onecmd {
            Some(Hazard::Exits)
        } else if self.errexit || self.nounset || self.errreturn {
            Some(Hazard::ExitsOnError)
        } else {
            None
        }
    }

    fn set_letter(&mut self, letter: char, on: bool, dialect: Dialect) {
        match (letter, dialect) {
            ('e', _) => self.errexit = on,
            ('u', _) => self.nounset = on,
            ('t', Dialect::Bash) => self.onecmd = on,
            _ => {}
        }
    }

    /// Sets an option by name as zsh reads it: case and underscores ignored, a leading `no`
    /// inverting it. Bash's names are among these spellings.
    fn set_named(&mut self, name: &str, on: bool, dialect: Dialect) {
        let name = name.replace('_', "").to_ascii_lowercase();
        let (name, on) = match name.strip_prefix("no") {
            Some(base @ ("errexit" | "errreturn" | "unset")) => (base, !on),
            _ => (name.as_str(), on),
        };
        match (name, dialect) {
            ("errexit", _) => self.errexit = on,
            ("errreturn", _) => self.errreturn = on,
            ("unset", _) => self.nounset = !on,
            ("onecmd", Dialect::Bash) => self.onecmd = on,
            _ => {}
        }
    }

    /// Sets every option whose name matches `pattern`, as zsh's `setopt -m` compares them: a glob
    /// against the names in lower case without underscores.
    fn set_matching(&mut self, pattern: &str, on: bool) {
        let pattern = pattern.replace('_', "").to_ascii_lowercase();
        let Ok(regex) = Regex::new(&format!("^(?:{})$", glob_to_regex(&pattern))) else {
            return;
        };
        for name in ["errexit", "errreturn", "unset"] {
            if regex.is_match(name) {
                self.set_named(name, on, Dialect::Zsh);
            }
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
                self.set_letter(letter, on, dialect);
                continue;
            }
            let glued = &letters[index + 1..];
            let name = match dialect {
                Dialect::Zsh if !glued.is_empty() => {
                    self.set_named(glued, on, dialect);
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
                self.set_named(name, on, dialect);
            }
        }
    }
}

/// A zsh glob of `*`, `?` and `[…]` as a regular expression.
fn glob_to_regex(glob: &str) -> String {
    let mut regex = String::new();
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => regex.push_str(".*"),
            '?' => regex.push('.'),
            '[' => {
                regex.push('[');
                if chars.next_if(|&c| c == '!' || c == '^').is_some() {
                    regex.push('^');
                }
                for c in chars.by_ref() {
                    match c {
                        ']' => break,
                        '\\' | '[' | '^' => {
                            regex.push('\\');
                            regex.push(c);
                        }
                        c => regex.push(c),
                    }
                }
                regex.push(']');
            }
            c => regex.push_str(&regex::escape(&c.to_string())),
        }
    }
    regex
}

/// How a shell reads its option letters and names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    /// Takes the name of `o` from the next word, unless it starts with `-` or `+`, and goes on
    /// with the letters after `o`.
    Bash,
    /// Takes the name of `o` from the rest of the cluster, or the next word when nothing follows
    /// `o`.
    Zsh,
}

/// The hazard of `set` in bash or zsh. In a fish session, fish's `set -e NAME`, which erases a
/// variable, is let through, though bash and zsh would turn on errexit for it.
fn set(args: &[Word], shell: ShellKind) -> Option<Hazard> {
    if shell == ShellKind::Fish && erases_fish_variables(args) {
        return None;
    }
    [Dialect::Bash, Dialect::Zsh]
        .into_iter()
        .find_map(|dialect| set_options(args, dialect).hazard())
}

/// What `set` does to the [`Options`] as `dialect` reads it.
fn set_options(args: &[Word], dialect: Dialect) -> Options {
    let mut options = Options::default();
    let mut words = args.iter().peekable();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            return options;
        };
        // zsh reads any word that starts with `--` as `--`; bash refuses one longer than that as
        // an invalid option and changes nothing.
        if text.starts_with("--") || text == "-" {
            return options;
        }
        let on = match text.chars().next() {
            Some('-') => true,
            Some('+') => false,
            _ => return options,
        };
        options.set_letters(&text[1..], on, dialect, &mut words);
    }
    options
}

/// Whether `set` is fish's `-e` or `--erase`, with its scope options, followed by the names of the
/// variables it erases.
fn erases_fish_variables(args: &[Word]) -> bool {
    let mut erases = false;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            return erases;
        };
        let option = match text.strip_prefix('-') {
            Some(option) => option,
            // An option of bash and zsh, not the name of a variable to erase.
            None if text.starts_with('+') => return false,
            None => return erases,
        };
        match option.strip_prefix('-') {
            Some("") => return erases && words.next().is_some(),
            Some("erase") => erases = true,
            Some("global" | "local" | "universal" | "function") => {}
            Some(_) => return false,
            None if !option.is_empty() && option.chars().all(|letter| "eglUf".contains(letter)) => {
                erases |= option.contains('e');
            }
            None => return false,
        }
    }
    false
}

/// The hazard of zsh's `setopt`, or of `unsetopt` when `unset` holds.
fn setopt(args: &[Word], unset: bool) -> Option<Hazard> {
    let mut options = Options::default();
    let mut patterns = false;
    let mut words = args.iter().peekable();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            continue;
        };
        match text.chars().next() {
            Some(sign @ ('-' | '+')) if text.len() > 1 => {
                patterns |= text.contains('m');
                options.set_letters(&text[1..], (sign == '-') != unset, Dialect::Zsh, &mut words);
            }
            _ if patterns => options.set_matching(text, !unset),
            _ => options.set_named(text, !unset, Dialect::Zsh),
        }
    }
    options.hazard()
}

/// The hazard of zsh's `emulate`: the [`Options`] it leaves on, which `csh` emulation starts with
/// `nounset`, or what its `-c` code does in zsh, after which it restores every option.
fn emulate(args: &[Word], scope: Scope, nesting: u8) -> Option<Hazard> {
    let own_options = args
        .iter()
        .take_while(|word| {
            word.literal().is_some_and(|text| {
                text.len() > 1
                    && text.starts_with('-')
                    && text[1..].chars().all(|c| "lLR".contains(c))
            })
        })
        .count();
    let mut words = args[own_options..].iter().peekable();
    let shell = words.next()?.literal()?;
    let mut options = Options {
        nounset: shell.strip_prefix('r').unwrap_or(shell).starts_with('c'),
        ..Options::default()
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
            return eval(
                slice::from_ref(words.next()?),
                scope,
                ShellKind::Zsh,
                nesting,
            );
        }
        options.set_letters(&text[1..], on, Dialect::Zsh, &mut words);
    }
    if scope == Scope::Current {
        options.hazard()
    } else {
        None
    }
}

/// The hazard of bash's `shopt -s -o`.
fn shopt(args: &[Word]) -> Option<Hazard> {
    let mut set = false;
    let mut set_options = false;
    let mut options = Options::default();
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
            _ => options.set_named(text, true, Dialect::Bash),
        }
    }
    if set && set_options {
        options.hazard()
    } else {
        None
    }
}

/// When a trap's action runs with nothing more from the user than the next command, ordered from
/// the latest to the soonest.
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
fn trap(args: &[Word], shell: ShellKind, nesting: u8) -> Option<Hazard> {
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
    let hazard = find(&action.source(), Scope::Current, shell, nesting + 1)?.hazard;
    Some(match trigger {
        Trigger::EveryCommand => hazard,
        Trigger::Failure => Hazard::ExitsOnError,
    })
}

/// The hazard of what `eval` runs: its arguments joined, as written. What an expansion in them
/// holds is not known, so it stays an expansion.
fn eval(args: &[Word], scope: Scope, shell: ShellKind, nesting: u8) -> Option<Hazard> {
    if nesting >= MAX_NESTING {
        return None;
    }
    let args = match args.split_first() {
        Some((dashes, rest)) if dashes.literal() == Some("--") => rest,
        _ => args,
    };
    let code = args.iter().map(Word::source).collect::<Vec<_>>().join(" ");
    find(&code, scope, shell, nesting + 1).map(|found| found.hazard)
}

/// Whether the command signals the shell, its parent or every process, by pid or by name.
fn kills_shell(words: &[Word]) -> bool {
    let start = match words.first().and_then(program) {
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
        Some("pkill") => pkill_matches_shell(args),
        Some("killall") => killall_matches_shell(args),
        _ => false,
    }
}

/// The name of the program `word` runs, by path or by name.
fn program(word: &Word) -> Option<&str> {
    let path = word.literal()?;
    path.rsplit('/').next()
}

fn kill_tool(word: &Word) -> Option<&str> {
    program(word).filter(|name| matches!(*name, "kill" | "pkill" | "killall"))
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
/// every process (`-1`), in any spelling bash, zsh or `/bin/kill` takes for one: blanks around
/// it, a sign, leading zeros.
fn is_shell_pid(word: &Word) -> bool {
    const BLANKS: [char; 2] = [' ', '\t'];
    let (prefix, rest) = match word.parts.as_slice() {
        [Part::Literal(text)] => return is_group_or_every_process(text),
        [Part::Literal(prefix), rest @ ..] => (prefix.as_str(), rest),
        rest => ("", rest),
    };
    let (name, suffix) = match rest {
        [Part::Param(name)] => (name, ""),
        [Part::Param(name), Part::Literal(suffix)] => (name, suffix.as_str()),
        _ => return false,
    };
    SHELL_PIDS.contains(&name.as_str())
        && matches!(prefix.trim_start_matches(BLANKS), "" | "-" | "+")
        && suffix.trim_matches(BLANKS).is_empty()
}

/// Whether a literal pid is 0 or -1. bash and `/bin/kill` allow blanks and a sign around the
/// digits; zsh reads them with `atoi`, which keeps only the low 32 bits of a saturated value.
fn is_group_or_every_process(text: &str) -> bool {
    let text = text.trim_matches([' ', '\t']);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let magnitude = digits.parse::<i128>().unwrap_or(i128::MAX);
    let value = if negative { -magnitude } else { magnitude };
    let value = value.clamp(i64::MIN.into(), i64::MAX.into()) as i64;
    matches!(value as i32, 0 | -1)
}

/// Whether the letters after `-` name a signal: a number, or a name in any case, with or without
/// `SIG`.
fn is_signal(letters: &str) -> bool {
    let name = letters.to_ascii_uppercase();
    letters.bytes().all(|byte| byte.is_ascii_digit())
        || SIGNALS.contains(&name.strip_prefix("SIG").unwrap_or(&name))
}

/// Whether `pkill` would signal a shell by name. macOS reads a signal only as the first word and
/// stops reading options at the first pattern; procps reads a signal among the options anywhere.
/// What either would match counts.
fn pkill_matches_shell(args: &[Word]) -> bool {
    let mut exact = false;
    let mut ignore_case = false;
    let mut patterns = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            continue;
        };
        if text == "--" {
            patterns.extend(words.filter_map(Word::literal));
            break;
        }
        if text == "--signal" {
            words.next();
            continue;
        }
        if text.starts_with("--") {
            continue;
        }
        let Some(letters) = text.strip_prefix('-').filter(|letters| !letters.is_empty()) else {
            patterns.push(text);
            patterns.extend(words.filter_map(Word::literal));
            break;
        };
        if is_signal(letters) {
            continue;
        }
        for (index, letter) in letters.char_indices() {
            exact |= letter == 'x';
            ignore_case |= letter == 'i';
            if PKILL_VALUE_OPTIONS.contains(letter) {
                if index + letter.len_utf8() == letters.len() {
                    words.next();
                }
                break;
            }
        }
    }
    patterns
        .into_iter()
        .any(|pattern| pattern_matches_shell(pattern, exact, ignore_case))
}

/// Whether macOS's `killall` would signal a shell: by name, by a regular expression with `-m`, or
/// as one of every process of a user or terminal, which `-u` or `-t` without a name selects.
fn killall_matches_shell(args: &[Word]) -> bool {
    let mut names = Vec::new();
    let mut regex = false;
    let mut every_process = false;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let Some(text) = word.literal() else {
            continue;
        };
        if text == "--" {
            names.extend(words.filter_map(Word::literal));
            break;
        }
        let Some(letters) = text.strip_prefix('-').filter(|letters| !letters.is_empty()) else {
            names.push(text);
            continue;
        };
        if is_signal(letters) || letters == "help" {
            continue;
        }
        for (index, letter) in letters.char_indices() {
            match letter {
                'm' => regex = true,
                'c' | 't' | 'u' => {
                    let glued = &letters[index + 1..];
                    let value = match glued {
                        "" => words.next().and_then(Word::literal),
                        glued => Some(glued),
                    };
                    match letter {
                        'c' => names.extend(value),
                        _ => every_process = true,
                    }
                    break;
                }
                _ => {}
            }
        }
    }
    if names.is_empty() {
        return every_process;
    }
    names.into_iter().any(|name| {
        if regex {
            pattern_matches_shell(name, false, false)
        } else {
            is_shell_name(name)
        }
    })
}

/// Whether `name` is a shell's process name, or a login shell's, which starts with `-`.
fn is_shell_name(name: &str) -> bool {
    SHELLS.contains(&name.strip_prefix('-').unwrap_or(name))
}

/// Whether `pattern`, a regular expression, matches a shell's process name or a login shell's,
/// anywhere in it or, when `exact`, as a whole.
fn pattern_matches_shell(pattern: &str, exact: bool, ignore_case: bool) -> bool {
    let pattern = if exact {
        format!("^(?:{pattern})$")
    } else {
        pattern.to_owned()
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(ignore_case)
        .build()
        .is_ok_and(|regex| {
            SHELLS
                .iter()
                .any(|shell| regex.is_match(shell) || regex.is_match(&format!("-{shell}")))
        })
}

#[cfg(test)]
#[path = "shell_guard_tests.rs"]
mod tests;
