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

use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use crate::hook::{age, unix_now};
use crate::store::{Store, worktree_key};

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

/// The longest summary `jot ls` prints per brief, in characters.
const SUMMARY_CHARS: usize = 60;

fn run(cli: &Cli, out: &mut impl Write) -> Result<()> {
    let now = unix_now();
    match &cli.command {
        Command::Hook => {
            if let Some(output) = hook::run(io::stdin().lock(), hook::Env::from_process) {
                writeln!(out, "{output}")?;
            }
            Ok(())
        }
        Command::Ls => {
            let cwd = std::env::current_dir().context("reading the current folder")?;
            ls(&default_store()?, &worktree_key(&cwd), now, out)
        }
        Command::Show { id } => show(&default_store()?, id, now, out),
        Command::Drop { id } => drop_brief(&default_store()?, id, out),
        Command::Meter | Command::Install | Command::Uninstall => {
            bail!("`jot {}` is not implemented yet", cli.command.name())
        }
    }
}

fn default_store() -> Result<Store> {
    Ok(Store::new(Store::default_root()?))
}

/// `jot ls`: the briefs written in `worktree`, newest first.
fn ls(store: &Store, worktree: &Path, now: u64, out: &mut impl Write) -> Result<()> {
    store.prune(now)?;
    let briefs = store.list(worktree, now)?;
    if briefs.is_empty() {
        writeln!(out, "No briefs for {}.", worktree.display())?;
        return Ok(());
    }
    let waiting = store.waiting_ids(now)?;
    let mut any_waiting = false;
    for brief in briefs {
        let is_waiting = waiting.contains(&brief.id);
        any_waiting |= is_waiting;
        let mark = if is_waiting { "*" } else { " " };
        writeln!(
            out,
            "{mark} {id}  {age:>4}  {level:<8}  {summary}",
            id = brief.id,
            age = age(brief.created, now),
            level = brief.level,
            summary = summary(&brief.text),
        )?;
    }
    if any_waiting {
        writeln!(
            out,
            "\n* waiting: the next /clear in its Claude session loads it."
        )?;
    }
    Ok(())
}

/// `jot show <id>`: the brief's text.
fn show(store: &Store, id: &str, now: u64, out: &mut impl Write) -> Result<()> {
    let Some(brief) = store.get(id, now)? else {
        bail!("no brief `{id}`; `jot ls` lists this folder's briefs");
    };
    writeln!(out, "{}", brief.text)?;
    Ok(())
}

/// `jot drop <id>`: delete the brief.
fn drop_brief(store: &Store, id: &str, out: &mut impl Write) -> Result<()> {
    if !store.remove(id)? {
        bail!("no brief `{id}`; `jot ls` lists this folder's briefs");
    }
    writeln!(out, "Dropped brief {id}.")?;
    Ok(())
}

/// The first line with words in it, without Markdown heading or emphasis
/// marks, cut to [`SUMMARY_CHARS`].
fn summary(text: &str) -> String {
    let line = text
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches('#')
                .trim()
                .trim_matches('*')
                .trim()
        })
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.chars().count() <= SUMMARY_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(SUMMARY_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

fn main() -> Result<()> {
    run(&Cli::parse(), &mut io::stdout().lock())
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
        let cli = Cli::try_parse_from(["jot", "meter"]).unwrap();
        let err = run(&cli, &mut Vec::new()).unwrap_err();
        assert_eq!(err.to_string(), "`jot meter` is not implemented yet");
    }

    #[test]
    fn ls_shows_the_waiting_legend_only_when_a_brief_waits() {
        use crate::level::Level;
        use crate::store::Draft;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let worktree = Path::new("/work/a");
        let now = 1_800_000_000;
        let brief = store
            .save(
                Draft {
                    worktree: worktree.to_owned(),
                    pid: 7,
                    session_id: "session".to_owned(),
                    level: Level::Light,
                    text: "# Fix the parser\nmore".to_owned(),
                },
                now,
            )
            .unwrap();

        let mut out = Vec::new();
        ls(&store, worktree, now, &mut out).unwrap();
        let listing = String::from_utf8(out).unwrap();
        assert_eq!(
            listing,
            format!("  {}   <1m  light     Fix the parser\n", brief.id)
        );

        store.set_waiting(7, worktree, &brief, now).unwrap();
        let mut out = Vec::new();
        ls(&store, worktree, now, &mut out).unwrap();
        let listing = String::from_utf8(out).unwrap();
        assert!(listing.starts_with(&format!("* {}", brief.id)), "{listing}");
        assert!(listing.ends_with("loads it.\n"), "{listing}");
    }

    #[test]
    fn summary_is_the_first_line_with_words() {
        assert_eq!(summary("\n## Goal\nFix it"), "Goal");
        assert_eq!(summary("**Core**"), "Core");
        assert_eq!(summary(""), "");
        let long = "word ".repeat(30);
        let cut = summary(&long);
        assert_eq!(cut.chars().count(), SUMMARY_CHARS);
        assert!(cut.ends_with('…'));
    }
}
