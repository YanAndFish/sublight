use super::*;
use crate::Args;

#[test]
fn every_server_subcommand_exists() {
    let command = <Args as clap::CommandFactory>::command();
    for name in SERVER_SUBCOMMANDS {
        assert!(
            command.find_subcommand(name).is_some(),
            "unknown subcommand {name}"
        );
    }
}

#[test]
fn customized_command_hides_server_subcommands() {
    let command = customize_command(<Args as clap::CommandFactory>::command());
    for name in SERVER_SUBCOMMANDS {
        let subcommand = command.find_subcommand(name).expect("subcommand exists");
        assert!(subcommand.is_hide_set(), "{name} should be hidden");
    }
    assert!(
        !command
            .find_subcommand("completions")
            .unwrap()
            .is_hide_set()
    );
}

fn args(tokens: &[&str]) -> Vec<String> {
    std::iter::once("sublight")
        .chain(tokens.iter().copied())
        .map(String::from)
        .collect()
}

#[test]
fn finds_server_subcommands_behind_global_options_and_help() {
    let command = <Args as clap::CommandFactory>::command();
    let cases: &[(&[&str], Option<&str>)] = &[
        (&["agent", "run"], Some("agent")),
        (&["help", "agent"], Some("agent")),
        (&["help", "login"], Some("login")),
        (&["--debug", "agent", "--help"], Some("agent")),
        (
            &["--output-format", "json", "login", "--help"],
            Some("login"),
        ),
        (&["--output-format=json", "whoami"], Some("whoami")),
        (&["--api-key", "secret", "task", "list"], Some("task")),
        (&["completions", "zsh"], None),
        (&["help", "completions"], None),
        (&["--output-format", "json"], None),
        (&[], None),
    ];
    for (tokens, expected) in cases {
        assert_eq!(
            find_server_subcommand(&command, &args(tokens)),
            *expected,
            "args: {tokens:?}"
        );
    }
}
