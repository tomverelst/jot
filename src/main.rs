//! The `jot` binary, and the composition root: it builds the store, the clock,
//! the Claude Code pid and start time and the plugin's version from the process environment,
//! wires them into a [`Jot`], runs the operation the command line names, and
//! prints the result. Which environment variables name which folders, in
//! which order, is wired here as [`jot_proto::dirs`] candidates.

mod cli;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use jot::{ClaudeProcess, Clock, Jot, SettingsReport};
use jot_claude_hooks::{PLUGIN_MANIFEST, PluginManifest};
use jot_proto::dirs::{self, Candidate, Env};
use jot_store::Store;

/// Environment variable that overrides the store root, for tests and trials.
const ROOT_ENV: &str = "JOT_DIR";

/// Environment variable that moves Claude Code's configuration folder from
/// `~/.claude`; the store lives inside it.
const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Where the brief store may live, most specific first.
struct StoreRootCandidates;

impl StoreRootCandidates {
    const CANDIDATES: &[Candidate] = &[
        // An explicit override.
        Candidate::var(ROOT_ENV),
        // Claude Code's configuration folder, when moved.
        Candidate::joined(CLAUDE_CONFIG_DIR_ENV, "jot"),
        // Claude Code's default configuration folder.
        Candidate::joined("HOME", ".claude/jot"),
    ];

    /// The first of [`Self::CANDIDATES`] `env` sets.
    fn resolve(env: &impl Env) -> Result<PathBuf> {
        let found = dirs::resolve(env, Self::CANDIDATES).context("the brief store has no place")?;
        Ok(found.path)
    }
}

/// Where Claude Code's user settings are: `jot install` writes the status
/// line there. Project settings are left alone, as they are shared.
struct SettingsCandidates;

impl SettingsCandidates {
    const CANDIDATES: &[Candidate] = &[
        // Claude Code's configuration folder, when moved.
        Candidate::joined(CLAUDE_CONFIG_DIR_ENV, "settings.json"),
        // Claude Code's default configuration folder.
        Candidate::joined("HOME", ".claude/settings.json"),
    ];

    /// The first of [`Self::CANDIDATES`] `env` sets.
    fn resolve(env: &impl Env) -> Result<PathBuf> {
        let found = dirs::resolve(env, Self::CANDIDATES)
            .context("Claude Code's settings file has no place")?;
        Ok(found.path)
    }
}

/// Environment variable Claude Code sets for its hooks to the pid of the
/// Claude Code process.
const CLAUDE_PID_ENV: &str = "CLAUDE_PID";

/// Environment variable Claude Code sets for a plugin's hooks to the
/// plugin's folder.
const PLUGIN_ROOT_ENV: &str = "CLAUDE_PLUGIN_ROOT";

/// The manifest of the plugin running this hook: one place, so one candidate.
const PLUGIN_MANIFEST_CANDIDATE: Candidate = Candidate::joined(PLUGIN_ROOT_ENV, PLUGIN_MANIFEST);

/// Environment variable that, set and non-empty, turns colour off
/// (<https://no-color.org>).
const NO_COLOR_ENV: &str = "NO_COLOR";

/// The process environment.
struct ProcessEnv;

impl Env for ProcessEnv {
    fn var(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }
}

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
    /// Set `jot meter` as `statusLine` in the Claude Code user settings, and
    /// allow Claude to read recalls without asking.
    Install {
        /// Replace a status line that runs something else; the old one is
        /// printed, so it can be put back.
        #[arg(long)]
        force: bool,
    },
    /// Remove both from the Claude Code user settings; a `statusLine` only
    /// when it is `jot meter`.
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

fn main() -> Result<()> {
    let mut out = io::stdout().lock();
    match Cli::parse().command {
        Command::Hook => {
            let jot = || Ok(build()?.with_plugin_version(plugin_version()));
            let claude = ClaudeProcess::of(claude_pid());
            if let Some(output) = jot::run_hook(io::stdin().lock(), claude, jot) {
                writeln!(out, "{output}")?;
            }
        }
        Command::Ls => {
            let cwd = std::env::current_dir().context("reading the current folder")?;
            let listing = build()?.list(&cwd)?;
            cli::write_listing(&mut out, &listing)?;
            warn(listing.notice.as_deref());
        }
        Command::Show { id } => writeln!(out, "{}", build()?.show(&id)?.text)?,
        Command::Drop { id } => {
            let notice = build()?.discard(&id)?;
            writeln!(out, "Dropped brief {id}.")?;
            warn(notice.as_deref());
        }
        Command::Meter => {
            let colours = meter_colours(std::env::var_os(NO_COLOR_ENV).as_deref());
            let shown = jot::read_context_use(io::stdin().lock()).and_then(|context| {
                cli::write_meter(&mut out, context.as_ref(), colours)
                    .context("writing the status line")
            });
            // An empty status line, with the reason in `claude --debug`: a
            // status line never shows an error, and exits 0, even when
            // stderr is closed too.
            if let Err(err) = shown {
                writeln!(io::stderr(), "jot meter: {err:#}").ok();
            }
        }
        Command::Install { force } => {
            let settings = SettingsCandidates::resolve(&ProcessEnv)?;
            report(&mut out, &jot::install(&settings, &store()?, force)?)?;
        }
        Command::Uninstall => {
            let settings = SettingsCandidates::resolve(&ProcessEnv)?;
            report(&mut out, &jot::uninstall(&settings, &store()?)?)?;
        }
    }
    Ok(())
}

/// Tell the user on stderr what went wrong beside the command, which did what
/// it was asked.
fn warn(notice: Option<&str>) {
    if let Some(notice) = notice {
        writeln!(io::stderr(), "{notice}").ok();
    }
}

/// Print what was done. What was refused is the error: the command did not do
/// all it was asked, so it must not exit 0, even though the rest is done.
fn report(out: &mut impl Write, report: &SettingsReport) -> Result<()> {
    for done in &report.done {
        writeln!(out, "{done}")?;
    }
    if !report.refused.is_empty() {
        bail!(report.refused.join("\n"));
    }
    Ok(())
}

/// `jot` over the store the environment names and the system clock.
fn build() -> Result<Jot> {
    Ok(Jot::new(store()?, Clock::System))
}

/// The store the environment names.
fn store() -> Result<Store> {
    Ok(Store::new(StoreRootCandidates::resolve(&ProcessEnv)?))
}

/// The version in the manifest of the plugin running this hook. `None` when
/// the hook runs outside a plugin or the manifest cannot be read: the
/// version check is a courtesy, never a reason for a hook to fail.
fn plugin_version() -> Option<String> {
    let manifest = dirs::resolve(&ProcessEnv, &[PLUGIN_MANIFEST_CANDIDATE]).ok()?;
    let text = fs::read_to_string(manifest.path).ok()?;
    PluginManifest::parse(&text).ok()?.version
}

/// Whether `jot meter` colours its bar, given `$NO_COLOR`: plain when it is
/// set and not empty.
fn meter_colours(no_color: Option<&OsStr>) -> cli::Colours {
    match no_color {
        Some(value) if !value.is_empty() => cli::Colours::Plain,
        _ => cli::Colours::Ansi,
    }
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
    use std::collections::BTreeMap;

    use clap::CommandFactory;

    use super::*;

    const JOT_DIR: &str = "/jot-dir";
    const CONFIG_DIR: &str = "/claude-config";
    const HOME: &str = "/home/user";

    /// An environment from a map.
    struct MapEnv(BTreeMap<&'static str, &'static str>);

    impl Env for MapEnv {
        fn var(&self, name: &str) -> Option<OsString> {
            self.0.get(name).map(OsString::from)
        }
    }

    fn store_root_in(vars: &[(&'static str, &'static str)]) -> Result<PathBuf> {
        StoreRootCandidates::resolve(&MapEnv(vars.iter().copied().collect()))
    }

    #[test]
    fn the_store_is_jot_dir_first() {
        let all = [
            (ROOT_ENV, JOT_DIR),
            (CLAUDE_CONFIG_DIR_ENV, CONFIG_DIR),
            ("HOME", HOME),
        ];
        assert_eq!(store_root_in(&all).unwrap(), PathBuf::from(JOT_DIR));
    }

    #[test]
    fn the_store_is_in_claude_config_dir_without_jot_dir() {
        let vars = [
            (ROOT_ENV, ""),
            (CLAUDE_CONFIG_DIR_ENV, CONFIG_DIR),
            ("HOME", HOME),
        ];
        assert_eq!(
            store_root_in(&vars).unwrap(),
            PathBuf::from("/claude-config/jot")
        );
    }

    #[test]
    fn the_store_is_in_home_without_either() {
        let vars = [(CLAUDE_CONFIG_DIR_ENV, ""), ("HOME", HOME)];
        assert_eq!(
            store_root_in(&vars).unwrap(),
            PathBuf::from("/home/user/.claude/jot")
        );
    }

    #[test]
    fn the_store_without_any_says_what_it_tried() {
        let err = store_root_in(&[("HOME", "")]).unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "the brief store has no place: none of `$JOT_DIR`, `$CLAUDE_CONFIG_DIR/jot`, \
             `$HOME/.claude/jot` is set"
        );
    }

    fn settings_in(vars: &[(&'static str, &'static str)]) -> Result<PathBuf> {
        SettingsCandidates::resolve(&MapEnv(vars.iter().copied().collect()))
    }

    #[test]
    fn the_settings_are_in_claude_config_dir_first() {
        let all = [(CLAUDE_CONFIG_DIR_ENV, CONFIG_DIR), ("HOME", HOME)];
        assert_eq!(
            settings_in(&all).unwrap(),
            PathBuf::from("/claude-config/settings.json")
        );
    }

    #[test]
    fn the_settings_are_in_home_without_claude_config_dir() {
        let vars = [
            (CLAUDE_CONFIG_DIR_ENV, ""),
            (ROOT_ENV, JOT_DIR),
            ("HOME", HOME),
        ];
        assert_eq!(
            settings_in(&vars).unwrap(),
            PathBuf::from("/home/user/.claude/settings.json")
        );
    }

    #[test]
    fn the_settings_without_either_say_what_was_tried() {
        let err = settings_in(&[("HOME", "")]).unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "Claude Code's settings file has no place: none of \
             `$CLAUDE_CONFIG_DIR/settings.json`, `$HOME/.claude/settings.json` is set"
        );
    }

    #[test]
    fn no_color_set_and_not_empty_turns_colour_off() {
        assert_eq!(meter_colours(None), cli::Colours::Ansi);
        assert_eq!(meter_colours(Some(OsStr::new(""))), cli::Colours::Ansi);
        assert_eq!(meter_colours(Some(OsStr::new("1"))), cli::Colours::Plain);
    }

    /// The subcommand's name, as typed.
    fn name(command: &Command) -> &'static str {
        match command {
            Command::Meter => "meter",
            Command::Hook => "hook",
            Command::Install { .. } => "install",
            Command::Uninstall => "uninstall",
            Command::Ls => "ls",
            Command::Show { .. } => "show",
            Command::Drop { .. } => "drop",
        }
    }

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
            &["jot", "install", "--force"],
            &["jot", "uninstall"],
            &["jot", "ls"],
            &["jot", "show", "abc"],
            &["jot", "drop", "abc"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(name(&cli.command), args[1]);
        }
    }
}
