//! Command-line surface of offline builds: subcommands that need Warp's servers are removed and
//! rejected, and the remaining help text avoids naming the upstream product.

use warp_core::brand;

/// Top-level subcommands (and aliases) that talk to Warp's servers.
pub const SERVER_SUBCOMMANDS: &[&str] = &[
    "agent",
    "environment",
    "e",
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
    "i",
    "schedule",
    "secret",
    "federate",
    "harness-support",
    "artifact",
    "api-key",
    "runner",
    // Publishes commits to GitHub with a token that only Warp's hosted runs are given.
    "publish-verified-commit",
];

/// Exits like clap does for an unknown subcommand when `args` invokes a server subcommand, either
/// directly or through `help <subcommand>`.
pub fn reject_server_subcommand(command: &clap::Command, args: &[String]) {
    if let Some(subcommand) = find_server_subcommand(command, args) {
        eprintln!("error: unrecognized subcommand '{subcommand}'\n");
        eprintln!("For more information, try '--help'");
        std::process::exit(2);
    }
}

fn find_server_subcommand<'a>(command: &'a clap::Command, args: &'a [String]) -> Option<&'a str> {
    let mut positionals = positional_tokens(command, args);
    while let Some(token) = positionals.next() {
        if token == "help" {
            return positionals
                .next()
                .filter(|candidate| SERVER_SUBCOMMANDS.contains(candidate));
        }
        if SERVER_SUBCOMMANDS.contains(&token) {
            return Some(token);
        }
        // Once a non-server subcommand begins, subsequent tokens belong to that subcommand rather
        // than top-level parsing.
        if command.find_subcommand(token).is_some() {
            return None;
        }
    }
    None
}

/// Yields the tokens of `args` (after the binary name) before `--` that are not options or option
/// values, using `command`'s argument definitions to tell which options consume the next token.
fn positional_tokens<'a>(
    command: &'a clap::Command,
    args: &'a [String],
) -> impl Iterator<Item = &'a str> + 'a {
    let mut tokens = args.iter().skip(1).map(String::as_str);
    let mut ended = false;
    std::iter::from_fn(move || {
        if ended {
            return None;
        }
        while let Some(token) = tokens.next() {
            if token == "--" {
                ended = true;
                return None;
            }
            if let Some(long) = token.strip_prefix("--") {
                if !long.contains('=') && takes_value(command, |arg| arg.get_long() == Some(long)) {
                    tokens.next();
                }
                continue;
            }
            if let Some(shorts) = token.strip_prefix('-').filter(|shorts| !shorts.is_empty()) {
                let mut chars = shorts.chars();
                let first = chars.next();
                if chars.next().is_none() && takes_value(command, |arg| arg.get_short() == first) {
                    tokens.next();
                }
                continue;
            }
            return Some(token);
        }
        None
    })
}

fn takes_value(command: &clap::Command, is_match: impl Fn(&clap::Arg) -> bool) -> bool {
    command
        .get_arguments()
        .any(|arg| is_match(arg) && arg.get_action().takes_values())
}

pub fn customize_command(command: clap::Command) -> clap::Command {
    let mut command = strip_server_subcommands(command);
    command = mut_subcommand_if_present(command, "completions", |c| {
        c.about("Generate shell completions for your shell to stdout.")
            .long_about(completions_long_about())
    });
    command = mut_subcommand_if_present(command, "dump-settings-schema", |c| {
        c.about("Print the JSON schema for this build's settings and exit.")
    });
    command
        .mut_arg("api_key", |arg| arg.hide(true))
        .mut_arg("output_format", |arg| arg.hide(true))
}

fn strip_server_subcommands(command: clap::Command) -> clap::Command {
    let mut stripped = clap::Command::new(brand::PRODUCT_ID)
        .display_name(brand::PRODUCT_NAME)
        .about(format!(
            "Command-line interface for {}",
            brand::PRODUCT_NAME
        ))
        .subcommand_precedence_over_arg(command.is_subcommand_precedence_over_arg_set())
        .after_help(after_help());

    if command.get_version().is_some() {
        stripped = stripped.version(crate::version_string());
    }

    stripped
        .args(command.get_arguments().cloned())
        .groups(command.get_groups().cloned())
        .subcommands(
            command
                .get_subcommands()
                .filter(|subcommand| !is_server_subcommand(subcommand))
                .cloned(),
        )
}

fn is_server_subcommand(subcommand: &clap::Command) -> bool {
    SERVER_SUBCOMMANDS.contains(&subcommand.get_name())
        || subcommand
            .get_all_aliases()
            .any(|alias| SERVER_SUBCOMMANDS.contains(&alias))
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
