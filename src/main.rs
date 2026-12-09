//! The `jot` binary: parses the command line, runs the [`Jot`] operation it
//! names, and prints the result.

mod cli;

use std::io::{self, Write};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use jot::Jot;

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

fn main() -> Result<()> {
    let mut out = io::stdout().lock();
    match Cli::parse().command {
        Command::Hook => {
            if let Some(output) = jot::run_hook(io::stdin().lock(), Jot::from_env) {
                writeln!(out, "{output}")?;
            }
        }
        Command::Ls => {
            let cwd = std::env::current_dir().context("reading the current folder")?;
            cli::write_listing(&mut out, &Jot::from_env()?.list(&cwd)?)?;
        }
        Command::Show { id } => writeln!(out, "{}", Jot::from_env()?.show(&id)?.text)?,
        Command::Drop { id } => {
            Jot::from_env()?.discard(&id)?;
            writeln!(out, "Dropped brief {id}.")?;
        }
        stub @ (Command::Meter | Command::Install | Command::Uninstall) => {
            bail!("`jot {}` is not implemented yet", stub.name())
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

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
}
