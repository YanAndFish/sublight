use std::io::{Read, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use std::{fs, thread};

use instant::Instant;

use super::Hazard::{Exits, ExitsOnError, KillsShell, ReplacesShell};
use super::{Found, Hazard, ShellKind, hazard};

#[derive(Clone, Copy)]
struct Row {
    command: &'static str,
    expected: Option<Hazard>,
    probe: Probe,
}

/// What the real shells are expected to do with a row's command.
#[derive(Clone, Copy, Debug)]
enum Probe {
    Run,
    /// The real shells keep the session where the row flags it, or lose it where the row lets the
    /// command through, for the reason given.
    Diverges(&'static str),
    /// Never run for real, for the reason given.
    Skip(&'static str),
}

const fn flags(command: &'static str, hazard: Hazard) -> Row {
    Row {
        command,
        expected: Some(hazard),
        probe: Probe::Run,
    }
}

const fn safe(command: &'static str) -> Row {
    Row {
        command,
        expected: None,
        probe: Probe::Run,
    }
}

impl Row {
    const fn diverges(self, reason: &'static str) -> Self {
        Self {
            probe: Probe::Diverges(reason),
            ..self
        }
    }

    const fn skip(self, reason: &'static str) -> Self {
        Self {
            probe: Probe::Skip(reason),
            ..self
        }
    }
}

const ONLY_OWN_PID: &str = "only `kill` of the probe's own shell runs for real";
const BY_NAME: &str = "would signal every matching process on the machine";
const STOPS: &str = "would stop the probe's shell";
const SUDO: &str = "runs sudo";
const NOT_CALLED: &str = "defining the function does not run it";
const PIPELINE: &str = "every element but the last runs in a subshell; all are flagged";
const BACKGROUND: &str = "runs in a background subshell; flagged all the same";
const STDERR: &str = "the probe watches stdout; zsh draws its prompt on stderr";
const HIGH_FD: &str = "a descriptor above 2 leaves the session alone; every `exec` is flagged";
const INTERACTIVE_BASH: &str = "only an interactive bash exits; the probe runs bash with -c";
const RESTORED: &str = "`emulate -c` restores the options its code sets; flagged all the same";
const NOEXEC: &str = "an interactive shell ignores it; a `-c` shell stops running commands";
const RETURN: &str = "an interactive shell stays; a `-c` shell exits on a top-level return";
const SWALLOWS: &str = "the unterminated body would swallow the probe's own lines";
const EXTERNAL: &str = "would reach outside the probe's directory";
const LONE_BRACE: &str = "zsh cannot parse a lone `}` here; bash takes it as an argument";

const ROWS: &[Row] = &[
    // Exits: the command words, however they are quoted.
    flags("exit", Exits),
    flags("exit 0", Exits),
    flags("exit 1", Exits),
    flags("exit;", Exits),
    flags("logout", Exits),
    flags("bye", Exits),
    flags("\\exit", Exits),
    flags("'exit'", Exits),
    flags("\"exit\"", Exits),
    flags("e\\xit", Exits),
    flags("e\"x\"it", Exits),
    flags("$'exit'", Exits),
    safe("echo exit"),
    safe("echo logout bye"),
    safe("man exit"),
    safe("which logout"),
    safe("type exit"),
    safe("command -v exit"),
    safe("command -V exit"),
    safe("sudo exit").skip(SUDO),
    safe("env exit"),
    safe("nohup exit"),
    // Exits: what may come before the command word.
    flags("2>/dev/null exit", Exits),
    flags("exit 2>/dev/null", Exits),
    flags("FOO=1 exit", Exits),
    flags("&>! /dev/null exit", Exits),
    flags("&>| /dev/null exit", Exits),
    flags("&>> /dev/null exit", Exits),
    flags("&>>! /dev/null exit", Exits),
    flags("&>>| /dev/null exit", Exits),
    flags(">! /dev/null exit", Exits),
    flags(">>! /dev/null exit", Exits),
    flags(">& /dev/null exit", Exits),
    flags(">&! /dev/null exit", Exits),
    flags(">&| /dev/null exit", Exits),
    flags(">>& /dev/null exit", Exits),
    flags(">>&! /dev/null exit", Exits),
    flags(">>&| /dev/null exit", Exits),
    flags("2>&- exit", Exits),
    flags("<&- exit", Exits),
    flags("<> /dev/null exit", Exits),
    flags("! exit", Exits),
    flags("time exit", Exits),
    flags("time -p exit", Exits),
    flags("builtin exit", Exits),
    flags("command exit", Exits),
    flags("command -p exit", Exits),
    flags("noglob exit", Exits),
    flags("nocorrect exit", Exits),
    flags("- exit", Exits),
    flags("builtin -- exit", Exits),
    flags("nocorrect FOO=1 exit", Exits),
    flags("FOO=1 nocorrect exit", Exits),
    flags("FOO=1 nocorrect BAR=2 exit", Exits),
    flags("nocorrect noglob exit", Exits),
    flags("coproc exit", Exits).diverges(BACKGROUND),
    safe("noglob -- exit"),
    safe("- -- exit"),
    safe("noglob FOO=1 exit"),
    safe("noglob nocorrect exit"),
    safe("builtin FOO=1 exit"),
    safe("command FOO=1 exit"),
    safe("'coproc' exit"),
    // Exits: lists, pipelines and compound commands.
    flags("true && exit", Exits),
    flags("false || exit 1", Exits),
    flags("cd /nonexistent || exit", Exits),
    flags("echo start; exit", Exits),
    flags("echo build\nexit", Exits),
    flags("echo hi | exit", Exits),
    flags("exit | cat", Exits).diverges(PIPELINE),
    flags("exit &", Exits).diverges(BACKGROUND),
    flags("{ exit; }", Exits),
    flags("{ echo hi; exit; }", Exits),
    flags("if true; then exit; fi", Exits),
    flags("if false; then :; elif true; then exit; fi", Exits),
    flags("if false; then :; else exit; fi", Exits),
    flags("if exit; then :; fi", Exits),
    flags("while true; do exit; done", Exits),
    flags("until false; do exit; done", Exits),
    flags("for x in a b; do exit; done", Exits),
    flags("for ((i = 0; i < 1; i++)); do exit; done", Exits),
    flags("select x in a; do exit; done", Exits),
    flags("case a in a) exit;; esac", Exits),
    flags("case a in (a) exit;; esac", Exits),
    flags("case a in b) ;; a) exit ;; esac", Exits),
    flags("f() { exit; }; f", Exits),
    // Exits: zsh's short forms run the command right after a test, a loop head or a count.
    flags("if (( 1 )) { exit }", Exits),
    flags("if (( 1 )) exit", Exits),
    flags("if [[ -n a ]] { exit }", Exits),
    flags("if [[ -n a ]] exit", Exits),
    flags("if ( true ) { exit }", Exits),
    flags("if ( true ) exit", Exits),
    flags("if { true } { exit }", Exits),
    flags("if [[ -n a ]] then exit; fi", Exits),
    flags("if [[ -z a ]] { :; } elif (( 1 )) exit", Exits),
    flags("if [[ -z a ]] { :; } else { exit }", Exits),
    flags("while (( 1 )) { exit }", Exits),
    flags("while [[ -n a ]] exit", Exits),
    flags("until (( 0 )) { exit }", Exits),
    flags("until [[ -z a ]] exit", Exits),
    flags("for x (a) exit", Exits),
    flags("for x (a) { exit }", Exits),
    flags("for x in a; exit", Exits),
    flags("for ((i = 0; i < 1; i++)) exit", Exits),
    flags("for ((i = 0; i < 1; i++)) { exit }", Exits),
    flags("foreach x (a) exit; end", Exits),
    flags("for k v (a 1) exit", Exits),
    flags("for k v in a 1; do exit; done", Exits),
    flags("foreach k v (a 1) exit; end", Exits),
    flags("select k v in a; exit", Exits),
    safe("for k v (exit 1) echo $k $v"),
    flags("select x in a; exit", Exits),
    flags("repeat 1 exit", Exits),
    flags("repeat 1 { exit }", Exits),
    flags("repeat 1 do exit; done", Exits),
    flags("repeat $((1)) exit", Exits),
    flags("case a { a) exit;; }", Exits),
    flags("case a { b) ;; }; exit", Exits),
    flags("if (( 1 )) { set -e }", ExitsOnError),
    flags("repeat 1 set -e", ExitsOnError),
    flags("repeat 1 exec ls", ReplacesShell),
    flags("repeat 1 kill -9 $$", KillsShell),
    safe("if (( 1 )) { (exit) }"),
    safe("repeat 0 echo exit"),
    safe("'repeat' 1 exit"),
    safe("foreach x (exit) echo $x; end"),
    safe("case a { a) echo exit;; }"),
    flags("f() { exit; }", Exits).diverges(NOT_CALLED),
    flags("function f { exit; }", Exits).diverges(NOT_CALLED),
    flags("() { exit }", Exits),
    flags("{ exit }", Exits),
    flags("f() { exit }; f", Exits),
    flags("{ true } always { exit }", Exits),
    flags("echo } exit", Exits).diverges(LONE_BRACE),
    safe("echo '}' exit"),
    safe("echo \\} exit"),
    safe("{ echo '}'; }"),
    flags("f g() { exit; }; f", Exits),
    flags("f g() { exit; }; g", Exits),
    flags("echo hi() { exit; }; hi", Exits),
    flags("function f g { exit; }; f", Exits),
    flags("function f g { exit; }; g", Exits),
    safe("function f g { echo exit; }; g"),
    safe("f() ( exit ); f"),
    safe("case $x in exit) echo bye;; esac"),
    safe("case exit in *) echo bye;; esac"),
    safe("for exit in a b; do echo $exit; done"),
    safe("for x in exit logout; do echo $x; done"),
    safe("select x in exit; do break; done </dev/null"),
    safe("exit() { echo bye; }"),
    safe("function exit { echo bye; }"),
    safe("[[ $x == exit ]]"),
    safe("[[ exit ]] && echo yes"),
    safe("test exit = exit"),
    safe("[ exit = exit ]"),
    safe("return").diverges(RETURN),
    // Exits: a quoted or escaped word is never a reserved word.
    flags("\"case\" || exit", Exits),
    flags("'case' || exit", Exits),
    flags("\"[[\" || exit", Exits),
    flags("'[[' || exit", Exits),
    flags("\"[[\" -n a \"]]\" || exit", Exits),
    safe("[[ x == ']]' && exit == exit ]]"),
    safe("'if' exit"),
    safe("'time' exit"),
    safe("time '-p' exit"),
    safe("\\{ exit"),
    safe("\"{\" exit"),
    // Exits: eval runs its literal arguments.
    flags("eval exit", Exits),
    flags("eval 'exit 1'", Exits),
    flags("eval \"exit\"", Exits),
    flags("eval eval exit", Exits),
    flags("eval 'echo hi; exit'", Exits),
    flags("eval -- exit", Exits),
    flags("eval -- 'set -e'", ExitsOnError),
    flags("eval \"kill -9 $$\"", KillsShell),
    flags("eval kill -9 $$", KillsShell),
    flags("eval \"echo $HOME; exit\"", Exits),
    flags("eval \"echo $(date); exit\"", Exits),
    safe("eval echo exit"),
    safe("eval \"$unset_variable\""),
    safe("eval '(exit)'"),
    safe("eval -- echo exit"),
    safe("eval \"echo $HOME\""),
    safe("eval \"$(echo echo hi)\""),
    // ReplacesShell.
    flags("exec zsh", ReplacesShell),
    flags("exec ls", ReplacesShell),
    flags("exec -a renamed ls", ReplacesShell),
    flags("exec >/dev/null", ReplacesShell),
    flags("exec </dev/null", ReplacesShell),
    flags("exec 2>/dev/null", ReplacesShell).diverges(STDERR),
    flags("exec 3>/dev/null", ReplacesShell).diverges(HIGH_FD),
    flags("command exec ls", ReplacesShell),
    flags("builtin exec ls", ReplacesShell),
    flags("cd . && exec ls", ReplacesShell),
    safe("(exec ls)"),
    safe("echo \"$(exec echo hi)\""),
    safe("echo exec"),
    safe("find . -name '*.rs' -exec grep -l exit {} +"),
    safe("docker exec -it web sh").skip(EXTERNAL),
    // ExitsOnError: set.
    flags("set -e", ExitsOnError),
    flags("set -u", ExitsOnError),
    flags("set -eu", ExitsOnError),
    flags("set -euo pipefail", ExitsOnError),
    flags("set -eo pipefail", ExitsOnError),
    flags("set -ex", ExitsOnError),
    flags("set -x -e", ExitsOnError),
    flags("set -o errexit", ExitsOnError),
    flags("set -o nounset", ExitsOnError),
    flags("set -o ERR_EXIT", ExitsOnError),
    flags("set -o errreturn", ExitsOnError),
    flags("set -e --", ExitsOnError),
    flags("set +ounset", ExitsOnError),
    flags("set -oe pipefail", ExitsOnError),
    flags("set -eo", ExitsOnError),
    flags("set -o -e", ExitsOnError),
    flags("set -o pipefail -e", ExitsOnError),
    flags("set +o unset", ExitsOnError),
    flags("set -o NO_UNSET", ExitsOnError),
    flags("set +o noerrexit", ExitsOnError),
    flags("set -u NAME", ExitsOnError),
    flags("set -eu NAME", ExitsOnError),
    flags("set -ex NAME", ExitsOnError),
    flags("set -o errexit NAME", ExitsOnError),
    flags("set -e -A arr", ExitsOnError),
    flags("set -e\ncd foo\nmake", ExitsOnError),
    flags("cd src || true\nset -e", ExitsOnError),
    flags("set \\\n  -e", ExitsOnError),
    flags("{ set -e }", ExitsOnError),
    flags("{ set -u }", ExitsOnError),
    flags("{ set -o errexit }", ExitsOnError),
    flags("() { set -e }", ExitsOnError),
    flags("() { set -euo pipefail }", ExitsOnError),
    flags("{ true } always { set -e }", ExitsOnError),
    safe("set +e"),
    safe("set -x"),
    safe("set -o pipefail"),
    safe("set -o vi"),
    safe("set -- a b"),
    safe("set -o"),
    safe("set -- -e"),
    safe("set - -e"),
    safe("set -A arr -e"),
    safe("set +o errexit"),
    safe("set -e +e"),
    safe("set -Ux EDITOR vim"),
    flags("set -e NAME", ExitsOnError),
    flags("set -e -- a b", ExitsOnError),
    flags("set -eg NAME", ExitsOnError),
    flags("set -eU NAME", ExitsOnError),
    flags("set -e --erase NAME", ExitsOnError),
    safe("set --erase NAME"),
    safe("set --errexit"),
    safe("set -n").diverges(NOEXEC),
    // Exits: an interactive bash exits after the command that turns on `onecmd`.
    flags("set -t", Exits),
    flags("set -o onecmd", Exits),
    flags("set -oerrexit", Exits),
    flags("set -xoerrexit", Exits),
    flags("set -xt", Exits),
    flags("shopt -so onecmd", Exits).skip(INTERACTIVE_BASH),
    safe("set +t"),
    safe("echo set -e"),
    safe("grep -rn \"set -e\" ."),
    // ExitsOnError: zsh's setopt and unsetopt.
    flags("setopt errexit", ExitsOnError),
    flags("setopt ERR_EXIT", ExitsOnError),
    flags("setopt err_exit", ExitsOnError),
    flags("setopt nounset", ExitsOnError),
    flags("setopt no_unset", ExitsOnError),
    flags("setopt NO_UNSET", ExitsOnError),
    flags("unsetopt unset", ExitsOnError),
    flags("unsetopt noerrexit", ExitsOnError),
    flags("unsetopt no_err_exit", ExitsOnError),
    flags("setopt err_return", ExitsOnError),
    flags("setopt -e", ExitsOnError),
    flags("unsetopt +e", ExitsOnError),
    flags("setopt extendedglob errexit", ExitsOnError),
    flags("setopt +ounset", ExitsOnError),
    flags("unsetopt -ounset", ExitsOnError),
    flags("setopt -oerr_exit", ExitsOnError),
    flags("setopt -o errexit", ExitsOnError),
    safe("setopt +e"),
    safe("unsetopt -e"),
    safe("unsetopt errexit"),
    safe("setopt noerrexit"),
    safe("setopt unset"),
    safe("unsetopt nounset"),
    safe("setopt extendedglob"),
    safe("setopt interactivecomments"),
    safe("setopt no_nomatch"),
    safe("setopt -o noerrexit"),
    safe("unsetopt -oerrexit"),
    flags("setopt -m 'err*'", ExitsOnError),
    flags("setopt -m 'ERR_E*'", ExitsOnError),
    flags("unsetopt -m 'unse?'", ExitsOnError),
    flags("unsetopt -m '[u]nset'", ExitsOnError),
    safe("setopt -m 'hist*'"),
    safe("setopt -m 'unse?'"),
    safe("setopt -t"),
    safe("setopt onecmd"),
    // ExitsOnError: zsh's emulate sets options like set, and csh emulation turns on nounset.
    flags("emulate zsh -o errexit", ExitsOnError),
    flags("emulate zsh -oerrexit", ExitsOnError),
    flags("emulate zsh -e", ExitsOnError),
    flags("emulate sh -e", ExitsOnError),
    flags("emulate zsh -xe", ExitsOnError),
    flags("emulate zsh -u", ExitsOnError),
    flags("emulate zsh -o err_return", ExitsOnError),
    flags("emulate zsh -o nounset", ExitsOnError),
    flags("emulate zsh +o unset", ExitsOnError),
    flags("emulate -L zsh -o errexit", ExitsOnError),
    flags("emulate -LR zsh -e", ExitsOnError),
    flags("emulate csh", ExitsOnError),
    flags("emulate -R csh", ExitsOnError),
    flags("emulate rcsh", ExitsOnError),
    flags("emulate zsh -c 'exit'", Exits),
    flags("emulate zsh -c \"trap 'exit' ZERR\"", ExitsOnError),
    flags("emulate zsh -c 'set -e'", ExitsOnError).diverges(RESTORED),
    safe("emulate"),
    safe("emulate zsh"),
    safe("emulate sh"),
    safe("emulate ksh"),
    safe("emulate bash"),
    safe("emulate -R zsh"),
    safe("emulate csh -o unset"),
    safe("emulate zsh -o errexit -c true"),
    // ExitsOnError: bash's shopt.
    flags("shopt -s -o errexit", ExitsOnError),
    flags("shopt -so nounset", ExitsOnError),
    flags("shopt -os errexit", ExitsOnError),
    safe("shopt -s nullglob"),
    safe("shopt -o errexit"),
    safe("shopt -u -o errexit"),
    safe("shopt -so pipefail"),
    // ExitsOnError: a trap that ends the shell when a command fails.
    flags("trap exit ERR", ExitsOnError),
    flags("trap 'exit 1' ERR", ExitsOnError),
    flags("trap 'echo failed; exit 1' ERR", ExitsOnError),
    flags("trap -- 'exit' ERR", ExitsOnError),
    flags("trap 'exit' ZERR", ExitsOnError),
    flags("trap 'kill -9 $$' ERR", ExitsOnError),
    flags("trap \"kill -9 $$\" ERR", ExitsOnError),
    flags("trap \"kill -9 $$\" ZERR", ExitsOnError),
    flags("trap \"echo $HOME; exit\" ERR", ExitsOnError),
    safe("trap \"echo $HOME\" ERR"),
    flags("trap 'exit' SIGZERR", ExitsOnError),
    // A trap on every command does what its action does, at the next command.
    flags("trap 'exit' DEBUG", Exits),
    flags("trap exit debug", Exits),
    flags("trap 'exit' SIGDEBUG", Exits),
    flags("trap 'kill -9 $$' DEBUG", KillsShell),
    flags("trap 'set -e' DEBUG", ExitsOnError),
    flags("trap -- exit ERR DEBUG", Exits),
    safe("trap 'echo hi' DEBUG"),
    safe("trap - DEBUG"),
    safe("trap 'exit' RETURN"),
    safe("trap 'exit' INT"),
    safe("trap 'exit' EXIT"),
    safe("trap 'echo failed' ERR"),
    safe("trap - ERR"),
    safe("trap '' ERR"),
    safe("trap -p ERR"),
    // KillsShell: kill by pid. `$$` keeps the shell's pid in subshells and wrapped programs.
    flags("kill $$", KillsShell),
    flags("kill -9 $$", KillsShell),
    flags("kill \"$$\"", KillsShell),
    flags("kill ${$}", KillsShell),
    flags("kill -KILL $$", KillsShell),
    flags("kill -SIGKILL $$", KillsShell),
    flags("kill -s KILL $$", KillsShell),
    flags("kill -n 9 $$", KillsShell),
    flags("kill -- -$$", KillsShell),
    flags("kill -9 -$$", KillsShell),
    flags("builtin kill -9 $$", KillsShell),
    flags("command kill -9 $$", KillsShell),
    flags("/bin/kill -9 $$", KillsShell),
    flags("/usr/bin/env kill -9 $$", KillsShell),
    flags("/usr/bin/nohup kill -9 $$", KillsShell),
    flags("kill -9 +$$", KillsShell),
    flags("kill -9 \" $$\"", KillsShell),
    flags("kill -9 \"$$ \"", KillsShell),
    flags("(kill -9 $$)", KillsShell),
    flags("echo $(kill -9 $$)", KillsShell),
    flags("echo \"$(kill -9 $$)\"", KillsShell),
    flags("echo `kill -9 $$`", KillsShell),
    flags("kill -9 $$ &", KillsShell),
    flags("coproc kill -9 $$", KillsShell),
    flags("eval 'kill -9 $$'", KillsShell),
    flags("sudo kill -9 $$", KillsShell).skip(SUDO),
    flags("/usr/bin/sudo kill -9 $$", KillsShell).skip(SUDO),
    flags("kill -STOP $$", KillsShell).skip(STOPS),
    flags("kill $PPID", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 ${PPID}", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 $BASHPID", KillsShell).skip(ONLY_OWN_PID),
    flags("kill 0", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 0", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -- -1", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 -1", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -s KILL -1", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 -0", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 00", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 -00", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 +0", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 -01", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 \" -1\"", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 4294967296", KillsShell).skip(ONLY_OWN_PID),
    flags("kill -9 4294967295", KillsShell).skip(ONLY_OWN_PID),
    safe("kill -0 $$"),
    safe("kill -s 0 $$"),
    safe("kill -0 -0"),
    safe("kill -9 0x0"),
    safe("bash -c 'kill $$'"),
    safe("echo kill -9 $$"),
    safe("trap 'kill $$' INT"),
    safe("kill -1").skip(ONLY_OWN_PID),
    safe("kill -l").skip(ONLY_OWN_PID),
    safe("kill -9 1234").skip(ONLY_OWN_PID),
    safe("kill %1").skip(ONLY_OWN_PID),
    safe("kill $(pgrep node)").skip(ONLY_OWN_PID),
    safe("xargs kill").skip(ONLY_OWN_PID),
    // KillsShell: kill by name.
    flags("pkill zsh", KillsShell).skip(BY_NAME),
    flags("pkill -9 zsh", KillsShell).skip(BY_NAME),
    flags("pkill -f zsh", KillsShell).skip(BY_NAME),
    flags("pkill -KILL bash", KillsShell).skip(BY_NAME),
    flags("pkill -TSTP zsh", KillsShell).skip(BY_NAME),
    flags("pkill -u me zsh", KillsShell).skip(BY_NAME),
    flags("pkill -- -zsh", KillsShell).skip(BY_NAME),
    flags("pkill -x fish", KillsShell).skip(BY_NAME),
    flags("pkill sh", KillsShell).skip(BY_NAME),
    flags("pkill '^zsh$'", KillsShell).skip(BY_NAME),
    flags("/usr/bin/pkill zsh", KillsShell).skip(BY_NAME),
    flags("killall zsh", KillsShell).skip(BY_NAME),
    flags("killall -9 bash", KillsShell).skip(BY_NAME),
    flags("killall -- -zsh", KillsShell).skip(BY_NAME),
    flags("sudo pkill -9 zsh", KillsShell).skip(BY_NAME),
    flags("pkill -int zsh", KillsShell).skip(BY_NAME),
    flags("pkill -abrt zsh", KillsShell).skip(BY_NAME),
    flags("pkill -cont zsh", KillsShell).skip(BY_NAME),
    flags("pkill -sigkill zsh", KillsShell).skip(BY_NAME),
    flags("pkill -f -int zsh", KillsShell).skip(BY_NAME),
    flags("pkill -i ZSH", KillsShell).skip(BY_NAME),
    flags("pkill 'z.h'", KillsShell).skip(BY_NAME),
    flags("pkill .", KillsShell).skip(BY_NAME),
    flags("pkill node -u zsh", KillsShell).skip(BY_NAME),
    flags("killall -abrt zsh", KillsShell).skip(BY_NAME),
    flags("killall -int zsh", KillsShell).skip(BY_NAME),
    flags("killall zsh -9", KillsShell).skip(BY_NAME),
    flags("killall -c zsh", KillsShell).skip(BY_NAME),
    flags("killall -m 'z.h'", KillsShell).skip(BY_NAME),
    flags("killall -u me", KillsShell).skip(BY_NAME),
    flags("killall -t ttys001", KillsShell).skip(BY_NAME),
    safe("pkill node").skip(BY_NAME),
    safe("pkill -f \"npm run dev\"").skip(BY_NAME),
    safe("pkill -f \"zsh-autosuggestions\"").skip(BY_NAME),
    safe("pkill -u zsh node").skip(BY_NAME),
    safe("pkill -x z").skip(BY_NAME),
    safe("pkill -i node").skip(BY_NAME),
    safe("pkill -x zs").skip(BY_NAME),
    safe("killall -m '^node$'").skip(BY_NAME),
    safe("killall -u me node").skip(BY_NAME),
    safe("killall -c node").skip(BY_NAME),
    safe("killall Finder").skip(BY_NAME),
    safe("killall ssh").skip(BY_NAME),
    safe("pgrep zsh"),
    // KillsShell: suspend.
    flags("suspend", KillsShell).skip(STOPS),
    flags("suspend -f", KillsShell).skip(STOPS),
    // Commands that run in a subshell.
    safe("(exit)"),
    safe("( exit 1 )"),
    safe("(set -e)"),
    safe("(cd /; exit)"),
    safe("x=$(exit)"),
    safe("echo $(exit)"),
    safe("echo \"$(exit)\""),
    safe("echo \"$(echo \"$(exit)\")\""),
    safe("echo `exit`"),
    safe("cat <(exit)"),
    safe("echo hi > >(exit)"),
    // Commands in a subshell: `((` is arithmetic only when it closes with `))`, otherwise a
    // subshell in a subshell.
    flags("((kill -9 $$); echo hi)", KillsShell),
    flags("((kill -9 $$) && true)", KillsShell),
    flags("echo $((kill -9 $$); true)", KillsShell),
    flags("echo $((kill -9 $$) )", KillsShell),
    flags("((exit)); exit", Exits),
    safe("((true) && exit)"),
    safe("((cd /tmp); set -e; echo hi)"),
    safe("((exit) )"),
    safe("((exit))"),
    safe("(( (exit) ))"),
    safe("x=$(( (1) + 2 ))"),
    safe("echo $(( (1) + (2) ))"),
    // Text that is not a command.
    safe("bash -c 'set -e; exit 1'"),
    safe("zsh -fc 'exit'"),
    safe("git commit -m \"exit\"").skip(EXTERNAL),
    safe("printf '%s\\n' exit"),
    safe("echo 'exit'"),
    safe("echo \"exit\""),
    safe("arr=(exit logout)"),
    safe("(( exit ))"),
    safe("(( x = 1 << 2 ))\necho ok"),
    safe("echo $(( 1 + 2 ))"),
    safe("echo ${unset_variable:-exit}"),
    safe("echo ${unset_variable:-$(exit)}"),
    safe("echo $'exit'"),
    // Heredocs.
    safe("cat > build.sh <<'EOF'\nset -e\nexit 1\nEOF\nchmod +x build.sh"),
    safe("cat <<EOF\nexit\nEOF"),
    safe("cat <<-EOF\n\texit\n\tEOF"),
    safe("cat <<\"EOF\"\nexit\nEOF"),
    safe("cat <<\\EOF\nexit\nEOF"),
    safe("cat <<E\"O\"F\nexit\nEOF"),
    safe("cat <<A; cat <<B\nexit\nA\nset -e\nB"),
    safe("cat <<A <<B\nexit\nA\nset -e\nB"),
    safe("cat <<EOF | grep x\nexit\nEOF"),
    safe("x=$(cat <<EOF\nexit\nEOF\n)"),
    safe("cat <<EOF\nexit").skip(SWALLOWS),
    flags("cat <<EOF\nbody\nEOF\nexit", Exits),
    flags("cat <<${EOF}\nbody\n${EOF}\nexit", Exits),
    flags("cat <<a$()b\nbody\na$()b\nexit", Exits),
    flags("cat <<$EOF\nbody\n$EOF\nexit", Exits),
    flags("cat <<a${b}c\nbody\na${b}c\nexit", Exits),
    flags("cat <<\"$x\"\nbody\n$x\nexit", Exits),
    // Heredocs: a body whose delimiter is unquoted runs its command substitutions.
    flags("cat <<EOF\n$(kill -9 $$)\nEOF", KillsShell),
    flags("cat <<EOF\n`kill -9 $$`\nEOF", KillsShell),
    flags("cat <<EOF\n${x:-$(kill -9 $$)}\nEOF", KillsShell),
    flags("cat <<EOF\n'$(kill -9 $$)'\nEOF", KillsShell),
    flags("cat <<EOF\n\"$(kill -9 $$)\"\nEOF", KillsShell),
    flags("cat <<-EOF\n\t$(kill -9 $$)\n\tEOF", KillsShell),
    safe("cat <<EOF\n$(exit)\nEOF"),
    safe("cat <<EOF\n\\$(kill -9 $$)\nEOF"),
    safe("cat <<'EOF'\n$(kill -9 $$)\nEOF"),
    safe("cat <<\"EOF\"\n$(kill -9 $$)\nEOF"),
    safe("cat <<\\EOF\n$(kill -9 $$)\nEOF"),
    safe("cat <<E\"O\"F\n$(kill -9 $$)\nEOF"),
    flags("cat <<EOF; exit\nbody\nEOF", Exits),
    flags("cat <<-EOF\n\tbody\n\tEOF\nexit", Exits),
    flags("cat <<<EOF\nexit", Exits),
    flags("(( x = 1 << 2 ))\nexit", Exits),
    safe("cat <<<'set -e'"),
    safe("cat <<< exit"),
    // Comments: bash reads `#` as a comment, interactive zsh as an ordinary character.
    safe("ls # exit"),
    safe("# exit"),
    safe("echo hi # exit"),
    flags("echo hi # note; exit", Exits),
    flags("# build it\nexit", Exits),
    flags("echo a#b; exit", Exits),
    flags("set -e # stop at the first error", ExitsOnError),
    safe("echo '#'; echo exit"),
    safe("echo $#"),
    // Backslash-newline joins lines.
    flags("ex\\\nit", Exits),
    flags("echo hi\\\n; exit", Exits),
    safe("echo hi \\\nexit"),
    // Hostile input.
    safe(""),
    safe("   "),
    safe("\n\n"),
    safe("\\"),
    flags("exit \\", Exits),
    safe("\""),
    safe("'"),
    safe("("),
    safe(")"),
    safe("(("),
    safe("$("),
    safe("${"),
    safe("`"),
    safe("<<"),
    safe("<<<"),
    safe(";;"),
    safe("|"),
    safe("&&"),
    safe("echo \"unterminated; exit"),
    safe("echo 'unterminated; exit"),
    safe("(exit"),
    safe("$(exit"),
    safe("echo `exit"),
    flags("exit)", Exits),
    flags(")exit", Exits),
    flags("{ exit", Exits),
    flags("echo 你好; exit", Exits),
    flags("exit # 退出", Exits),
    safe("echo 'été'"),
    safe("退出"),
];

/// The shells the table holds for: every session not known to run fish.
const NOT_FISH: [ShellKind; 3] = [ShellKind::Bash, ShellKind::Zsh, ShellKind::Unknown];

/// The hazard of `command` in a session whose shell the client did not name.
fn unnamed(command: &str) -> Option<Found> {
    hazard(command, ShellKind::Unknown)
}

#[test]
fn every_row_of_the_table_is_classified_as_expected() {
    let mismatches: Vec<String> = NOT_FISH
        .into_iter()
        .flat_map(|shell| ROWS.iter().map(move |row| (shell, row)))
        .filter_map(|(shell, row)| {
            let got = hazard(row.command, shell).map(|found| found.hazard);
            (got != row.expected).then(|| {
                format!(
                    "{:?} in {shell:?}: expected {:?}, got {got:?}",
                    row.command, row.expected
                )
            })
        })
        .collect();
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// Fish's `set -e NAME` erases a variable, where bash and zsh turn on errexit.
#[test]
fn only_a_session_known_to_run_fish_erases_variables_with_set_e() {
    const FLAGS: Option<Hazard> = Some(ExitsOnError);
    let shells = [
        ShellKind::Bash,
        ShellKind::Zsh,
        ShellKind::Fish,
        ShellKind::Unknown,
    ];
    let cases = [
        ("set -e NAME", [FLAGS, FLAGS, None, FLAGS]),
        ("set -eg NAME", [FLAGS, FLAGS, None, FLAGS]),
        ("set -e --global NAME", [FLAGS, FLAGS, None, FLAGS]),
        ("set -e -- NAME", [FLAGS, FLAGS, None, FLAGS]),
        ("set -e", [FLAGS; 4]),
        ("set -e --global --local", [FLAGS; 4]),
        ("set -e --global --", [FLAGS; 4]),
        ("set -e +x", [FLAGS; 4]),
        ("set -eu NAME", [FLAGS; 4]),
        ("set --erase NAME", [None; 4]),
        ("set -e NAME; exit", [FLAGS, FLAGS, Some(Exits), FLAGS]),
        // fish runs what `eval` is given as fish, while `emulate -c` runs its code in zsh.
        ("eval \"set -e NAME\"", [FLAGS, FLAGS, None, FLAGS]),
        ("emulate zsh -c 'set -e NAME'", [FLAGS; 4]),
    ];
    for (command, expected) in cases {
        let got = shells.map(|shell| hazard(command, shell).map(|found| found.hazard));
        assert_eq!(got, expected, "{command:?} in {shells:?}");
    }
}

#[test]
fn everyday_commands_are_let_through() {
    let commands = [
        "git --no-pager log --format='%H %s' -n 5 | head",
        "git stash drop stash@{0}",
        "git commit -m \"fix: close the } brace\"",
        "for f in *.rs; do echo \"$f\"; done",
        "if [[ -f Cargo.toml ]]; then cat Cargo.toml; fi",
        "while read -r line; do echo \"$line\"; done < notes.txt",
        "case \"$1\" in a) echo a ;; *) echo other ;; esac",
        "awk '{print $1}' notes.txt",
        "awk -F: '{ if ($3 > 500) print $1 }' /etc/passwd",
        "sed -e 's/}/{/' -e 's/exit/quit/' notes.txt",
        "find . -name '*.log' -exec rm {} \\;",
        "ls | xargs -I{} echo {}",
        "jq '.[] | {name, exit: .code}' out.json",
        "echo {a,b}.txt ${HOME} ${arr[@]} $((2 ** 10))",
        "x=$((1 + 2)); echo \"$x\"",
        "(cd crates && cargo build)",
        "{ echo a; echo b; } > out.txt",
        "cat <<EOF > notes.txt\nbuilt $(date)\nrun exit to leave\nEOF",
        "cat <<'EOF'\nset -e\nexit 1\nEOF",
        "python3 -c 'import sys; print({1: 2}); sys.exit(0)'",
        "node -e \"process.exit(1)\"",
        "bash -c 'set -euo pipefail; make'",
        "( set -e; make && make test )",
        "make -j\"$(nproc)\" || echo \"make failed with $?\"",
        "docker run --rm -e FOO=1 alpine sh -c 'exit 3'",
        "env FOO=1 BAR=2 cargo test -- --nocapture",
        "time cargo build 2>&1 | tail -n 20",
        "kill 12345",
        "kill -TERM \"$(cat server.pid)\"",
        "pkill -f \"node server.js\"",
        "killall node",
        "trap 'rm -f \"$tmp\"' EXIT",
        "grep -rn \"set -e\" script/",
        "echo \"exit\" && printf '%s\\n' logout",
        "ssh host 'exit 1'",
        "test -d build && rm -rf build",
        "curl -fsSL https://example.com/a.json | jq .",
        "ls -la && pwd; echo done &",
    ];
    for command in commands {
        assert_eq!(unnamed(command), None, "{command}");
    }
}

#[test]
fn the_culprit_is_the_simple_command_as_written() {
    let cases = [
        ("set -e\ncd foo\nmake", "set -e"),
        ("cd foo && 2>/dev/null exit 3 # done", "2>/dev/null exit 3"),
        ("echo hi # note; exit", "exit"),
        ("eval 'set -e'", "eval 'set -e'"),
        ("x=$(echo `kill -9 $$`)", "kill -9 $$"),
        ("trap 'exit 1' ERR\nmake", "trap 'exit 1' ERR"),
        ("set \\\n  -euo pipefail", "set \\\n  -euo pipefail"),
    ];
    for (command, culprit) in cases {
        let found = unnamed(command).map(|found| found.culprit);
        assert_eq!(found.as_deref(), Some(culprit), "{command:?}");
    }
}

#[test]
fn the_first_hazard_in_order_is_reported() {
    assert_eq!(
        unnamed("echo hi\nset -u\nexit"),
        Some(Found {
            hazard: ExitsOnError,
            culprit: "set -u".to_owned(),
        })
    );
}

#[test]
fn every_prefix_of_every_row_is_handled() {
    for row in ROWS {
        let chars: Vec<char> = row.command.chars().collect();
        for end in 0..=chars.len() {
            let prefix: String = chars[..end].iter().collect();
            unnamed(&prefix);
        }
    }
}

#[test]
fn generated_input_is_handled() {
    const ALPHABET: [char; 30] = [
        '(', ')', '{', '}', '[', ']', '$', '`', '"', '\'', '\\', '\n', ';', '&', '|', '<', '>',
        '#', ' ', '=', '-', '*', 'e', 'x', 'i', 't', '0', 'é', '你', '\0',
    ];
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..20_000 {
        let len = next() % 48;
        let input: String = (0..len)
            .map(|_| ALPHABET[(next() % ALPHABET.len() as u64) as usize])
            .collect();
        unnamed(&input);
    }
}

#[test]
fn deeply_nested_input_is_handled() {
    for unit in [
        "(",
        "$(",
        "${",
        "\"$(",
        "<(",
        "((",
        "$((",
        "{ ",
        "if a; then ",
        "a=(",
    ] {
        unnamed(&unit.repeat(100_000));
        unnamed(&format!("{}exit", unit.repeat(1_000)));
    }
}

#[test]
fn eval_is_followed_a_bounded_number_of_levels() {
    let command = format!("{}exit", "eval ".repeat(10_000));

    assert_eq!(unnamed(&command), None);
}

#[test]
fn braces_do_not_nest_the_lexer() {
    let command = format!("{}exit", "{ ".repeat(10_000));

    assert_eq!(unnamed(&command).map(|found| found.hazard), Some(Exits));
}

/// A row loses the session in a shell when `__alive__` never prints after it, a failing command
/// and an unset variable.
const ALIVE: &str = "__alive__";
const TIMEOUT: Duration = Duration::from_secs(10);

/// How a probe runs a command line.
#[derive(Clone, Copy, Debug)]
enum Shell {
    /// `bash -c`.
    Bash,
    /// `zsh -f -c`, where `#` always starts a comment, whatever `interactivecomments` says.
    Zsh,
    /// `zsh -f -i +m` reading the command line on stdin, where `#` is an ordinary character as in
    /// the user's session.
    ZshInteractive,
}

const PROBE_SHELLS: [Shell; 3] = [Shell::Bash, Shell::Zsh, Shell::ZshInteractive];

impl Shell {
    fn parses(self, command: &str, dir: &Path) -> bool {
        let ran = run(self, true, &format!("\n{command}\n"), dir);
        match self {
            Shell::Bash => ran.success,
            // `zsh -n` exits with 1 after any `!` pipeline, so only its diagnostics tell.
            Shell::Zsh | Shell::ZshInteractive => !ran.stderr.contains("zsh:"),
        }
    }

    fn survives(self, command: &str, dir: &Path) -> bool {
        let script = format!("\n{command}\nfalse\n: \"$__shell_guard_unset\"\necho {ALIVE}\n");
        run(self, false, &script, dir)
            .stdout
            .lines()
            .any(|line| line == ALIVE)
    }
}

struct Ran {
    success: bool,
    stdout: String,
    stderr: String,
}

fn read_all(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut output = String::new();
        let _ = pipe.read_to_string(&mut output);
        output
    })
}

/// Runs `script` in its own process group with `dir` as both working and home directory.
#[expect(
    clippy::disallowed_types,
    reason = "the probe runs on macOS only, where `std::process::Command` opens no window"
)]
fn run(shell: Shell, check_only: bool, script: &str, dir: &Path) -> Ran {
    let mut command = match shell {
        Shell::Bash => std::process::Command::new("/bin/bash"),
        Shell::Zsh | Shell::ZshInteractive => {
            let mut command = std::process::Command::new("/bin/zsh");
            command.arg("-f");
            command
        }
    };
    if let Shell::ZshInteractive = shell {
        command.args(["-i", "+m"]);
    }
    if check_only {
        command.arg("-n");
    }
    let interactive = matches!(shell, Shell::ZshInteractive);
    if !interactive {
        command.arg("-c").arg(script);
    }
    command
        .current_dir(dir)
        .env("HOME", dir)
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .stdin(if interactive {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = command.spawn().expect("the shell starts");
    if let Some(mut stdin) = child.stdin.take() {
        // A shell that exits before reading all of it closes the pipe; that is an outcome.
        let _ = stdin.write_all(script.as_bytes());
    }
    let stdout = read_all(child.stdout.take().expect("stdout is piped"));
    let stderr = read_all(child.stderr.take().expect("stderr is piped"));
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("the shell can be waited on") {
            break Some(status);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(5));
    };
    Ran {
        success: status.is_some_and(|status| status.success()),
        stdout: stdout.join().expect("the stdout reader finishes"),
        stderr: stderr.join().expect("the stderr reader finishes"),
    }
}

struct ProbeDir(PathBuf);

impl ProbeDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("shell-guard-probe-{}", std::process::id()));
        fs::create_dir_all(&path).expect("the probe directory is created");
        Self(path)
    }
}

impl Drop for ProbeDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs every row not marked [`Probe::Skip`] under the real `/bin/bash` and `/bin/zsh`. A row
/// that flags must lose the session in at least one shell; a row that lets the command through
/// must keep it in all. [`Probe::Diverges`] rows must do the opposite. A shell that cannot parse
/// a row is left out for that row.
#[test]
#[ignore = "runs commands under the real /bin/bash and /bin/zsh"]
fn the_real_shells_agree_with_the_table() {
    let dir = ProbeDir::new();
    let mut failures = Vec::new();
    let mut ran = 0;
    let mut skipped = 0;
    let mut unparsed_rows = 0;
    let mut unparsed_pairs = 0;
    for row in ROWS {
        let diverges = match row.probe {
            Probe::Run => false,
            Probe::Diverges(reason) => {
                eprintln!("diverges: {:?}: {reason}", row.command);
                true
            }
            Probe::Skip(reason) => {
                eprintln!("skipped: {:?}: {reason}", row.command);
                skipped += 1;
                continue;
            }
        };
        let (parsing, unparsed): (Vec<Shell>, Vec<Shell>) = PROBE_SHELLS
            .into_iter()
            .partition(|shell| shell.parses(row.command, &dir.0));
        if !unparsed.is_empty() {
            eprintln!("does not parse in {unparsed:?}: {:?}", row.command);
            unparsed_pairs += unparsed.len();
        }
        let outcomes: Vec<(Shell, bool)> = parsing
            .into_iter()
            .map(|shell| (shell, shell.survives(row.command, &dir.0)))
            .collect();
        if outcomes.is_empty() {
            unparsed_rows += 1;
            continue;
        }
        ran += 1;
        let lost = outcomes.iter().any(|&(_, alive)| !alive);
        if (lost == row.expected.is_some()) == diverges {
            failures.push(format!(
                "{:?} expected {:?} ({:?}), alive: {outcomes:?}",
                row.command, row.expected, row.probe
            ));
        }
    }
    eprintln!(
        "ran {ran} rows; skipped {skipped} marked rows and {unparsed_rows} rows no shell parses; \
         left out {unparsed_pairs} row-shell pairs that do not parse"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
