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
