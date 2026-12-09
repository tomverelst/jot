//! The repository's checks, run as `cargo xtask <check>`.
//!
//! The justfile is the single source of truth for which checks exist and CI
//! runs its recipes; each recipe calls one of these subcommands. Checks that
//! need an optional tool (`cargo-deny`, `zizmor`, an MSRV toolchain) skip with
//! an explanation locally and fail when `CI` is set.
//!
//! Besides the checks: `bump` and `version` keep the release version, and
//! `release-gate` is the release workflow's first job.

mod bump;
mod cargo;
mod ci_parity;
mod crate_rules;
mod plugin;
mod release_gate;
mod workflow_lint;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(about = "The jot repository's checks")]
struct Cli {
    #[command(subcommand)]
    check: Xtask,
}

#[derive(Debug, Subcommand)]
enum Xtask {
    /// `cargo fmt --check` over the workspace.
    FmtCheck,
    /// Clippy over every target and feature, warnings denied.
    Clippy,
    /// The test suite.
    Test,
    /// Rustdoc over private items, warnings denied.
    Doc,
    /// `jot` builds with the `rust-version` in Cargo.toml.
    Msrv,
    /// cargo-deny: advisories, licenses, bans, sources.
    Deny,
    /// The marketplace, plugin, hooks and skill manifests are well-formed and agree.
    PluginCheck,
    /// Every `just ci` recipe has a CI job, and every job gates the `CI` check.
    CiJobParity,
    /// Workflows pin actions by SHA, hold read-only permissions and pass zizmor.
    WorkflowLint,
    /// The crates keep the sans-io split: dependency direction and allowlist,
    /// the pure crates' disallow lists, package names.
    CrateRules,
    /// Set the release version in Cargo.toml, plugin.json and Cargo.lock.
    Bump {
        /// The new version, as `1.2.3` (no `v`).
        version: String,
    },
    /// Print the release version.
    Version,
    /// The release workflow's gate: a `v<version>` tag on a green commit on `main`.
    ReleaseGate {
        /// Print the verdicts and exit 0 whatever they are: the dry run.
        #[arg(long)]
        report_only: bool,
        /// Read the commit's check runs from this saved `gh api` answer.
        #[arg(long, value_name = "FILE")]
        check_runs: Option<PathBuf>,
    },
}

fn run(check: &Xtask, root: &Path) -> Result<()> {
    match check {
        Xtask::FmtCheck => cargo::fmt_check(root),
        Xtask::Clippy => cargo::clippy(root),
        Xtask::Test => cargo::test(root),
        Xtask::Doc => cargo::doc(root),
        Xtask::Msrv => cargo::msrv(root),
        Xtask::Deny => cargo::deny(root),
        Xtask::PluginCheck => {
            report("plugin manifests", plugin::check(root))?;
            plugin::claude_validate(root)
        }
        Xtask::CiJobParity => report("CI job parity", ci_parity::check(root)),
        Xtask::CrateRules => report("crate rules", crate_rules::check(root)),
        Xtask::WorkflowLint => {
            report("workflow lint", workflow_lint::check(root))?;
            workflow_lint::zizmor(root)
        }
        Xtask::Bump { version } => bump::bump(root, version),
        Xtask::Version => {
            println!("{}", bump::cargo_version(root)?);
            Ok(())
        }
        Xtask::ReleaseGate {
            report_only,
            check_runs,
        } => release_gate::check(root, *report_only, check_runs.as_deref()),
    }
}

/// Prints the problems a structural check found and fails if there are any.
fn report(name: &str, problems: Result<Vec<String>>) -> Result<()> {
    let problems = problems?;
    if problems.is_empty() {
        println!("✓ {name}");
        return Ok(());
    }
    eprintln!("✗ {name}");
    for problem in &problems {
        eprintln!("  {problem}");
    }
    anyhow::bail!("{name}: {} problem(s)", problems.len())
}

/// The workspace root: the parent of this crate's manifest directory.
fn workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.parent().unwrap_or(manifest_dir).to_path_buf()
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli.check, &workspace_root()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
