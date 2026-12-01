//! Command-line surface of offline builds: subcommands that need Warp's servers are rejected and
//! hidden, and the remaining help text avoids naming the upstream product.

use warp_core::brand;

/// Top-level subcommands (and aliases) that talk to Warp's servers.
pub const SERVER_SUBCOMMANDS: &[&str] = &[
    "agent",
    "environment",
    "environment-checkout",
    "mcp",
    "run",
    "task",
    "model",
    "memory-store",
    "memory-stores",
    "memory",
    "login",
    "logout",
    "whoami",
    "provider",
    "integration",
    "schedule",
    "secret",
    "federate",
    "harness-support",
    "artifact",
    "api-key",
    "runner",
];

/// Exits like clap does for an unknown subcommand when `args` invokes a server subcommand.
pub fn reject_server_subcommand(args: &[String]) {
    let Some(subcommand) = args.get(1) else {
        return;
    };
    if SERVER_SUBCOMMANDS.contains(&subcommand.as_str()) {
        eprintln!("error: unrecognized subcommand '{subcommand}'\n");
        eprintln!("For more information, try '--help'");
        std::process::exit(2);
    }
}

pub fn customize_command(mut command: clap::Command) -> clap::Command {
    for subcommand in SERVER_SUBCOMMANDS {
        command = mut_subcommand_if_present(command, subcommand, |c| c.hide(true));
    }
    command = mut_subcommand_if_present(command, "completions", |c| {
        c.about("Generate shell completions for your shell to stdout.")
            .long_about(completions_long_about())
    });
    command = mut_subcommand_if_present(command, "dump-settings-schema", |c| {
        c.about("Print the JSON schema for this build's settings and exit.")
    });
    command
        .name(brand::PRODUCT_ID)
        .display_name(brand::PRODUCT_NAME)
        .about(format!(
            "Command-line interface for {}",
            brand::PRODUCT_NAME
        ))
        .mut_arg("api_key", |arg| arg.hide(true))
        .after_help(after_help())
}

/// Applies `f` to the subcommand matching `name` (or one of its aliases), if any. Clap panics when
/// asked to mutate a subcommand that doesn't exist.
fn mut_subcommand_if_present(
    command: clap::Command,
    name: &str,
    f: impl FnOnce(clap::Command) -> clap::Command,
) -> clap::Command {
    let Some(canonical_name) = command
        .find_subcommand(name)
        .map(|subcommand| subcommand.get_name().to_owned())
    else {
        return command;
    };
    command.mut_subcommand(canonical_name, f)
}

fn completions_long_about() -> String {
    let bin = brand::PRODUCT_ID;
    format!(
        "Generate shell completions for your shell to stdout.\n\n\
         For bash, add the following to ~/.bashrc:\n    source <({bin} completions bash)\n\n\
         For zsh, add the following to ~/.zshrc:\n    source <({bin} completions zsh)\n\n\
         For fish, add the following to ~/.config/fish/config.fish:\n    {bin} completions fish | source\n\n\
         If no shell is provided, this defaults to the shell this app was run from."
    )
}

/// Help footer for offline builds, which have no server-backed examples to show.
fn after_help() -> String {
    format!("Read the documentation at {}", brand::DOCS_URL)
}

#[cfg(test)]
#[path = "offline_tests.rs"]
mod tests;
