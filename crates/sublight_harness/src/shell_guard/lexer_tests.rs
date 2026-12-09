use super::{Comments, Part, Scope, Word, simple_commands};

/// Each command as its words joined by spaces, wrapped in parentheses when it runs in a subshell.
/// A parameter shows as `${name}` and any other expansion as `…`.
fn lex_with(source: &str, comments: Comments) -> Vec<String> {
    simple_commands(source, comments, Scope::Current)
        .iter()
        .map(|command| {
            let words = command.words.iter().map(show).collect::<Vec<_>>().join(" ");
            match command.scope {
                Scope::Current => words,
                Scope::Subshell => format!("({words})"),
            }
        })
        .collect()
}

fn lex(source: &str) -> Vec<String> {
    lex_with(source, Comments::On)
}

fn show(word: &Word) -> String {
    word.parts
        .iter()
        .map(|part| match part {
            Part::Literal(text) => text.clone(),
            Part::Param(name) => format!("${{{name}}}"),
            Part::Other => "…".to_owned(),
        })
        .collect()
}

#[test]
fn separators_end_simple_commands() {
    assert_eq!(
        lex("a 1; b 2 && c || d | e |& f & g\nh &| i &! j"),
        ["a 1", "b 2", "c", "d", "e", "f", "g", "h", "i", "j"]
    );
}

#[test]
fn reserved_words_in_command_position_are_transparent() {
    assert_eq!(
        lex("if a; then b; elif c; then d; else e; fi"),
        ["a", "b", "c", "d", "e"]
    );
    assert_eq!(
        lex("while a; do b; done; until c; do d; done"),
        ["a", "b", "c", "d"]
    );
    assert_eq!(lex("{ a; b; } always { c; }"), ["a", "b", "c"]);
    assert_eq!(lex("! a | ! b"), ["a", "b"]);
    assert_eq!(lex("time a; time -p b"), ["a", "b"]);
    assert_eq!(lex("echo if then fi"), ["echo if then fi"]);
}

#[test]
fn loop_word_lists_are_not_commands() {
    assert_eq!(lex("for x in a b; do c; done"), ["c"]);
    assert_eq!(lex("for x\nin a b\ndo c\ndone"), ["c"]);
    assert_eq!(lex("for x; do c; done"), ["c"]);
    assert_eq!(lex("for ((i = 0; i < 3; i++)); do c; done"), ["c"]);
    assert_eq!(lex("select x in a b; do c; done"), ["c"]);
    assert_eq!(lex("for x (a b) c"), ["c"]);
    assert_eq!(lex("for x in $(a); do b; done"), ["(a)", "b"]);
}

#[test]
fn case_patterns_are_not_commands() {
    assert_eq!(
        lex("case $x in a|b) c;; (d) e ;& f) g ;;& h) i ;| esac; j"),
        ["c", "e", "g", "i", "j"]
    );
    assert_eq!(
        lex("case a in\n  a)\n    case b in b) c;; esac\n    d\n    ;;\nesac"),
        ["c", "d"]
    );
    assert_eq!(lex("case a in a) b\nesac\nc"), ["b", "c"]);
    assert_eq!(lex("(case a in a) b;; esac); c"), ["(b)", "c"]);
}

#[test]
fn function_bodies_are_commands_and_names_are_not() {
    assert_eq!(lex("f() { a; }"), ["a"]);
    assert_eq!(lex("f () { a; }"), ["a"]);
    assert_eq!(lex("function g { b; }"), ["b"]);
    assert_eq!(lex("function h() { c; }"), ["c"]);
    assert_eq!(lex("() { d; }"), ["d"]);
    assert_eq!(lex("f() ( e )"), ["(e)"]);
}

#[test]
fn subshells_and_substitutions_run_in_a_subshell() {
    assert_eq!(lex("(a; b) && c"), ["(a)", "(b)", "c"]);
    assert_eq!(lex("( (a) )"), ["(a)"]);
    assert_eq!(
        lex("c $(d) `e` <(f) >(g) =(h) \"$(i)\""),
        ["(d)", "(e)", "(f)", "(g)", "(h)", "(i)", "c … … … … … …"]
    );
    assert_eq!(
        lex("echo \"$(echo \"$(a)\")\""),
        ["(a)", "(echo …)", "echo …"]
    );
    assert_eq!(lex("echo `echo \\`a\\``"), ["(a)", "(echo …)", "echo …"]);
}

#[test]
fn words_lose_their_quotes_and_escapes() {
    assert_eq!(
        lex(r#"\exit 'a b' "c d" e\xf g"h"i $'j' "" 'k'"l"m"#),
        ["exit a b c d exf ghi j  klm"]
    );
    assert_eq!(lex(r#"echo "a\"b" 'c\' d"#), [r#"echo a"b c\ d"#]);
    assert_eq!(lex(r"echo $'it\'s' x"), ["echo … x"]);
}

#[test]
fn expansions_keep_their_shape() {
    assert_eq!(
        lex(r#"kill $$ ${$} "$$" -$$ $PPID ${x:-y} $((1)) a$b"#),
        ["kill ${$} ${$} ${$} -${$} ${PPID} … … a${b}"]
    );
    assert_eq!(lex("echo ${x:-$(a)}"), ["(a)", "echo …"]);
    assert_eq!(lex("x=$(( $(a) + 1 ))"), ["(a)", "x=…"]);
}

#[test]
fn redirections_are_not_words() {
    assert_eq!(
        lex("2>/dev/null a >x b 2>&1 &>y c <z d 3<>w >|v >>u e"),
        ["a b c d e"]
    );
    assert_eq!(lex("&>|v a &>>!w b >&|x c >>&!y d >>&z e"), ["a b c d e"]);
    assert_eq!(lex("a > >(b)"), ["(b)", "a"]);
}

#[test]
fn heredoc_bodies_are_skipped() {
    assert_eq!(lex("cat <<EOF\na\nEOF\nb"), ["cat", "b"]);
    assert_eq!(lex("cat <<-EOF\n\ta\n\tEOF\nb"), ["cat", "b"]);
    assert_eq!(lex("cat <<'EOF'\na\nEOF\nb"), ["cat", "b"]);
    assert_eq!(lex("cat <<\"E\"OF\na\nEOF\nb"), ["cat", "b"]);
    assert_eq!(lex("cat <<\\EOF\na\nEOF\nb"), ["cat", "b"]);
    assert_eq!(lex("cat <<A; cat <<B\na\nA\nb\nB\nc"), ["cat", "cat", "c"]);
    assert_eq!(lex("cat <<EOF; a\nb\nEOF"), ["cat", "a"]);
    assert_eq!(lex("cat <<EOF\na\nb"), ["cat"]);
    assert_eq!(lex("x=$(cat <<EOF\na\nEOF\n)\nb"), ["(cat)", "x=…", "b"]);
}

#[test]
fn unquoted_heredoc_bodies_yield_their_substitutions() {
    assert_eq!(
        lex("cat <<EOF\n$(a) `b` 'c'\nEOF\nd"),
        ["(a)", "(b)", "cat", "d"]
    );
    assert_eq!(lex("cat <<EOF\n\\$(a)\nEOF"), ["cat"]);
    assert_eq!(lex("cat <<'EOF'\n$(a)\nEOF"), ["cat"]);
}

#[test]
fn a_heredoc_delimiter_is_its_word_as_written() {
    assert_eq!(lex("cat <<${E}\na\n${E}\nb"), ["cat", "b"]);
    assert_eq!(lex("cat <<a$()b\nc\na$()b\nd"), ["cat", "d"]);
    assert_eq!(lex("cat <<\"$x\"\na\n$x\nb"), ["cat", "b"]);
}

#[test]
fn a_here_string_is_not_a_heredoc() {
    assert_eq!(lex("cat <<<EOF\nb"), ["cat", "b"]);
    assert_eq!(lex("cat <<< 'a b' c"), ["cat c"]);
}

#[test]
fn arithmetic_and_conditionals_yield_no_commands() {
    assert_eq!(lex("(( a << 2 ))\nb"), ["b"]);
    assert_eq!(lex("((a)) && b"), ["b"]);
    assert_eq!(lex("[[ a && b ]] && c"), ["c"]);
    assert_eq!(lex("[[ $(a) == b ]]"), ["(a)"]);
}

#[test]
fn double_parentheses_that_do_not_close_together_are_nested_subshells() {
    assert_eq!(lex("((a); b) && c"), ["(a)", "(b)", "c"]);
    assert_eq!(lex("x=$((a); b)"), ["(a)", "(b)", "x=…"]);
    assert_eq!(lex("((a) )"), ["(a)"]);
    assert_eq!(lex("(( (a) ))"), Vec::<String>::new());
}

#[test]
fn array_values_and_glob_groups_are_not_commands() {
    assert_eq!(lex("a=(b c) d"), ["a=… d"]);
    assert_eq!(lex("ls *(.) @(x|y)"), ["ls *… @…"]);
}

#[test]
fn comments_depend_on_the_reading() {
    assert_eq!(lex_with("a # b; c\nd", Comments::On), ["a", "d"]);
    assert_eq!(lex_with("a # b; c\nd", Comments::Off), ["a # b", "c", "d"]);
    assert_eq!(lex_with("a#b; c", Comments::On), ["a#b", "c"]);
    assert_eq!(lex_with("echo $# ${#x}", Comments::On), ["echo ${#} …"]);
}

#[test]
fn line_continuations_join_lines() {
    assert_eq!(lex("a \\\nb"), ["a b"]);
    assert_eq!(lex("e\\\nxit"), ["exit"]);
    assert_eq!(lex("echo \"a\\\nb\""), ["echo ab"]);
    assert_eq!(lex("echo 'a\\\nb'"), ["echo a\\\nb"]);
}

#[test]
fn unbalanced_input_runs_to_the_end() {
    assert_eq!(lex("(a"), ["(a)"]);
    assert_eq!(lex("echo \"b; c"), ["echo b; c"]);
    assert_eq!(lex("a 'b"), ["a b"]);
    assert_eq!(lex("$(a"), ["(a)", "…"]);
    assert_eq!(lex("a)b"), ["a", "b"]);
    assert_eq!(lex("a \\"), ["a"]);
}

#[test]
fn the_text_spans_the_command_as_written() {
    let texts: Vec<String> = simple_commands(
        "FOO=1 2>/dev/null exit 3 >&2 # note\n  next  ;",
        Comments::On,
        Scope::Current,
    )
    .into_iter()
    .map(|command| command.text)
    .collect();
    assert_eq!(texts, ["FOO=1 2>/dev/null exit 3 >&2", "next"]);
}

#[test]
fn the_given_scope_applies_to_top_level_commands() {
    let scopes: Vec<Scope> = simple_commands("a; (b)", Comments::On, Scope::Subshell)
        .into_iter()
        .map(|command| command.scope)
        .collect();
    assert_eq!(scopes, [Scope::Subshell, Scope::Subshell]);
}
