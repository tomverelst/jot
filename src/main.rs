//! `jot`: compress a long Claude Code session into a short handoff brief,
//! `/clear`, and carry on in a fresh session.
//!
//! The Claude Code plugin in `plugin/` is config only; every hook it wires runs
//! `jot hook`, and all logic lives in this binary.

mod hook;
mod level;
mod meter;
mod recall;
mod store;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

/// Compress a long Claude Code session into a short handoff brief.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Status line: context size and bar.
    Meter,
    /// Called by Claude Code hooks, not by hand. Reads the hook payload on stdin.
    Hook,
    /// Add `jot meter` to `statusLine` in the Claude Code settings.
    Install,
    /// Remove `jot meter` from `statusLine` in the Claude Code settings.
    Uninstall,
    /// List the briefs waiting for this folder.
    Ls,
    /// Print a brief.
    Show {
        /// The brief's id, as `jot ls` prints it.
        id: String,
    },
    /// Discard a brief.
    Drop {
        /// The brief's id, as `jot ls` prints it.
        id: String,
    },
}

impl Command {
    fn name(&self) -> &'static str {
        match self {
            Self::Meter => "meter",
            Self::Hook => "hook",
            Self::Install => "install",
            Self::Uninstall => "uninstall",
            Self::Ls => "ls",
            Self::Show { .. } => "show",
            Self::Drop { .. } => "drop",
        }
    }
}

fn run(cli: &Cli) -> Result<()> {
    bail!("`jot {}` is not implemented yet", cli.command.name())
}

fn main() -> Result<()> {
    run(&Cli::parse())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_subcommand_parses() {
        for args in [
            &["jot", "meter"][..],
            &["jot", "hook"],
            &["jot", "install"],
            &["jot", "uninstall"],
            &["jot", "ls"],
            &["jot", "show", "abc"],
            &["jot", "drop", "abc"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(cli.command.name(), args[1]);
        }
    }

    #[test]
    fn stub_commands_report_not_implemented() {
        let cli = Cli::try_parse_from(["jot", "ls"]).unwrap();
        let err = run(&cli).unwrap_err();
        assert_eq!(err.to_string(), "`jot ls` is not implemented yet");
    }
}
