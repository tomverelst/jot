//! The `jot` binary, and the composition root: it builds the store, the clock,
//! the Claude Code pid and the plugin's version from the process environment,
//! wires them into a [`Jot`], runs the operation the command line names, and
//! prints the result.

mod cli;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use jot::{Clock, Jot};
use jot_claude_hooks::{PLUGIN_MANIFEST, PluginManifest};
use jot_store::Store;

/// Environment variable that overrides the store root, for tests and trials.
const ROOT_ENV: &str = "JOT_DIR";

/// Environment variable Claude Code sets for its hooks to the pid of the
/// Claude Code process.
const CLAUDE_PID_ENV: &str = "CLAUDE_PID";

/// Environment variable Claude Code sets for a plugin's hooks to the
/// plugin's folder.
const PLUGIN_ROOT_ENV: &str = "CLAUDE_PLUGIN_ROOT";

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
            let jot = || Ok(build()?.with_plugin_version(plugin_version()));
            if let Some(output) = jot::run_hook(io::stdin().lock(), claude_pid(), jot) {
                writeln!(out, "{output}")?;
            }
        }
        Command::Ls => {
            let cwd = std::env::current_dir().context("reading the current folder")?;
            cli::write_listing(&mut out, &build()?.list(&cwd)?)?;
        }
        Command::Show { id } => writeln!(out, "{}", build()?.show(&id)?.text)?,
        Command::Drop { id } => {
            build()?.discard(&id)?;
            writeln!(out, "Dropped brief {id}.")?;
        }
        stub @ (Command::Meter | Command::Install | Command::Uninstall) => {
            bail!("`jot {}` is not implemented yet", stub.name())
        }
    }
    Ok(())
}

/// `jot` over the store the environment names and the system clock.
fn build() -> Result<Jot> {
    Ok(Jot::new(Store::new(store_root()?), Clock::System))
}

/// `$JOT_DIR` if set, else `~/.claude/jot`.
fn store_root() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(ROOT_ENV).filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .context("HOME is not set, so the brief store has no place")?;
    Ok(Path::new(&home).join(".claude").join("jot"))
}

/// The version in the manifest of the plugin running this hook. `None` when
/// the hook runs outside a plugin or the manifest cannot be read: the
/// version check is a courtesy, never a reason for a hook to fail.
fn plugin_version() -> Option<String> {
    let root = std::env::var_os(PLUGIN_ROOT_ENV).filter(|root| !root.is_empty())?;
    let text = fs::read_to_string(Path::new(&root).join(PLUGIN_MANIFEST)).ok()?;
    PluginManifest::parse(&text).ok()?.version
}

/// The Claude Code process this hook runs for: `$CLAUDE_PID`, which Claude
/// Code sets for its hooks, falling back to the parent process: the hook's
/// shell execs `jot hook`, so that is Claude Code too.
fn claude_pid() -> u32 {
    std::env::var(CLAUDE_PID_ENV)
        .ok()
        .and_then(|pid| pid.trim().parse().ok())
        .unwrap_or_else(std::os::unix::process::parent_id)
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
