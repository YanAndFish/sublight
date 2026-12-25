use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches as _, Subcommand as _};
use clap_complete::aot::{Shell, generate};

use super::*;
use crate::{Args, CliCommand, Command, WorkerCommand};

#[test]
fn every_server_subcommand_exists_and_covers_cli_commands() {
    let command = <Args as CommandFactory>::command();
    for name in SERVER_SUBCOMMANDS {
        assert!(
            command.find_subcommand(name).is_some(),
            "unknown subcommand {name}"
        );
    }

    let cli_command = CliCommand::augment_subcommands(clap::Command::new("cli"));
    for subcommand in cli_command.get_subcommands() {
        assert!(
            SERVER_SUBCOMMANDS.contains(&subcommand.get_name()),
            "CliCommand '{}' missing from SERVER_SUBCOMMANDS",
            subcommand.get_name()
        );
        for alias in subcommand.get_all_aliases() {
            assert!(
                SERVER_SUBCOMMANDS.contains(&alias),
                "CliCommand alias '{alias}' missing from SERVER_SUBCOMMANDS"
            );
        }
    }
}

#[test]
fn customized_command_removes_server_subcommands() {
    let command = customize_command(<Args as CommandFactory>::command());
    command.clone().debug_assert();

    for name in SERVER_SUBCOMMANDS {
        assert!(
            command.find_subcommand(name).is_none(),
            "{name} should be removed"
        );
    }
    assert!(
        !command
            .find_subcommand("completions")
            .unwrap()
            .is_hide_set()
    );
    assert!(command.find_subcommand("dump-debug-info").is_some());
    assert!(command.find_subcommand("dump-settings-schema").is_some());
    assert!(command.find_subcommand("ripgrep-search").is_some());
}

/// Subcommands an offline build keeps. One that upstream adds fails the test below until it is
/// listed here or in `SERVER_SUBCOMMANDS`.
const LOCAL_SUBCOMMANDS: &[&str] = &[
    "acp-bridge",
    "completions",
    "computer-use-mcp",
    "dump-debug-info",
    "dump-settings-schema",
    "minidump-server",
    "print-telemetry-events",
    "remote-server-daemon",
    "remote-server-proxy",
    "ripgrep-search",
    "terminal-server",
];

#[test]
fn every_subcommand_left_in_the_customized_command_is_known_to_be_local() {
    let command = customize_command(<Args as CommandFactory>::command());
    let mut remaining: Vec<_> = command
        .get_subcommands()
        .map(clap::Command::get_name)
        .collect();
    remaining.sort_unstable();
    assert_eq!(remaining, LOCAL_SUBCOMMANDS);
}

fn args(tokens: &[&str]) -> Vec<String> {
    std::iter::once("sublight")
        .chain(tokens.iter().copied())
        .map(String::from)
        .collect()
}

#[test]
fn finds_server_subcommands_behind_global_options_urls_and_help() {
    let raw = <Args as CommandFactory>::command();
    let customized = customize_command(raw.clone());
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
        (&["https://example.com", "agent", "--help"], Some("agent")),
        (&["https://example.com", "help", "login"], Some("login")),
        (
            &[
                "https://example.com",
                "environment-checkout",
                "--requests-file",
                "req.json",
                "--report-file",
                "rep.json",
            ],
            Some("environment-checkout"),
        ),
        (&["https://example.com", "login"], Some("login")),
        (&["e", "--help"], Some("e")),
        (&["https://example.com", "i", "--help"], Some("i")),
        (
            &["https://a.example", "https://b.example", "task", "list"],
            Some("task"),
        ),
        (
            &["--debug", "https://example.com", "agent", "--help"],
            Some("agent"),
        ),
        (&["completions", "zsh"], None),
        (&["help", "completions"], None),
        (&["https://example.com", "completions", "zsh"], None),
        (&["https://example.com", "help", "completions"], None),
        (&["dump-settings-schema", "agent"], None),
        (&["ripgrep-search", "login", "/tmp"], None),
        (&["--", "agent"], None),
        (&["https://example.com", "--", "login"], None),
        (&["--", "https://example.com"], None),
        (&["--output-format", "json"], None),
        (&[], None),
    ];
    for command in [&raw, &customized] {
        for (tokens, expected) in cases {
            assert_eq!(
                find_server_subcommand(command, &args(tokens)),
                *expected,
                "args: {tokens:?}"
            );
        }
    }
}

#[test]
fn offline_clap_command_rejects_server_subcommands_and_parses_local_commands() {
    warp_features::mark_initialized();
    let _guard = warp_core::offline::override_offline(true);

    let command = Args::clap_command();
    command.clone().debug_assert();

    let rejected: &[&[&str]] = &[
        &["https://example.com", "login"],
        &["https://example.com", "agent"],
        &["https://example.com", "help", "login"],
        &["help", "--", "login"],
        &["https://example.com", "help", "--", "login"],
        &[
            "https://example.com",
            "environment-checkout",
            "--requests-file",
            "req.json",
            "--report-file",
            "rep.json",
        ],
        &["--", "login"],
        &["--", "agent", "--help"],
    ];
    for tokens in rejected {
        let Err(err) = command.clone().try_get_matches_from(args(tokens)) else {
            panic!("expected clap to reject {tokens:?}");
        };
        assert_ne!(
            err.kind(),
            ErrorKind::DisplayHelp,
            "should not display help for {tokens:?}: {err}"
        );
        let rendered = err.to_string();
        assert!(!rendered.contains("Interact with Oz"), "{rendered}");
        assert!(!rendered.contains("Log in to Warp"), "{rendered}");
    }

    let parse = |tokens: &[&str]| {
        let matches = command
            .clone()
            .try_get_matches_from(args(tokens))
            .unwrap_or_else(|err| panic!("expected clap to accept {tokens:?}: {err}"));
        Args::from_arg_matches(&matches)
            .unwrap_or_else(|err| panic!("from_arg_matches failed for {tokens:?}: {err}"))
    };

    let empty = parse(&[]);
    assert!(empty.command().is_none());
    assert!(empty.app_args().urls.is_empty());

    let with_url = parse(&["--debug", "https://example.com/"]);
    assert!(with_url.debug());
    assert!(with_url.command().is_none());
    assert_eq!(with_url.app_args().urls.len(), 1);

    let completions = parse(&["completions", "zsh"]);
    assert!(matches!(
        completions.command(),
        Some(Command::Completions {
            shell: Some(Shell::Zsh)
        })
    ));

    let debug_info = parse(&["--dump-debug-info"]);
    assert!(matches!(debug_info.command(), Some(Command::DumpDebugInfo)));

    let schema = parse(&["dump-settings-schema", "agent"]);
    assert!(matches!(
        schema.command(),
        Some(Command::DumpSettingsSchema {
            output_path: Some(_)
        })
    ));

    let rg = parse(&["ripgrep-search", "login", "/tmp"]);
    assert!(matches!(
        rg.command(),
        Some(Command::Worker(WorkerCommand::RipgrepSearch { .. }))
    ));

    let version_err = command
        .clone()
        .try_get_matches_from(args(&["--version"]))
        .unwrap_err();
    assert_eq!(version_err.kind(), ErrorKind::DisplayVersion);
}

#[test]
fn offline_completions_omit_server_subcommands_and_upstream_copy() {
    warp_features::mark_initialized();
    let _guard = warp_core::offline::override_offline(true);

    for shell in [Shell::Zsh, Shell::Bash, Shell::Fish] {
        let mut command = Args::clap_command();
        let mut output = Vec::new();
        generate(shell, &mut command, brand::PRODUCT_ID, &mut output);
        let script = String::from_utf8(output).expect("valid utf-8 completion script");

        assert!(
            script.contains("completions"),
            "{shell:?} missing completions"
        );
        assert!(
            script.contains("dump-debug-info"),
            "{shell:?} missing dump-debug-info"
        );
        assert!(
            script.contains("dump-settings-schema"),
            "{shell:?} missing dump-settings-schema"
        );
        assert!(
            !script.contains("Interact with Oz"),
            "{shell:?} leaked upstream agent description"
        );
        assert!(
            !script.contains("Log in to Warp"),
            "{shell:?} leaked upstream login description"
        );
        assert!(
            !script.contains("Log out of Warp"),
            "{shell:?} leaked upstream logout description"
        );

        let bin = brand::PRODUCT_ID;
        for name in SERVER_SUBCOMMANDS {
            let bash_case = format!("{bin}__{})", name.replace('-', "__"));
            let zsh_fn = format!("_{bin}__{name}");
            let fish_entry = format!("-a \"{name}\"");
            assert!(
                !script.contains(&format!("'{name}:")),
                "{shell:?} leaked server subcommand '{name}'"
            );
            assert!(
                !script.contains(&format!(" {name})")),
                "{shell:?} leaked server subcommand case '{name}'"
            );
            assert!(
                !script.contains(&bash_case),
                "{shell:?} leaked server subcommand bash case '{bash_case}'"
            );
            assert!(
                !script.contains(&zsh_fn),
                "{shell:?} leaked server subcommand zsh function '{zsh_fn}'"
            );
            assert!(
                !script.contains(&fish_entry),
                "{shell:?} leaked server subcommand fish entry '{fish_entry}'"
            );
        }
    }
}
