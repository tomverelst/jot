//! A release may proceed only from a green, tagged commit on `main`.
//!
//! `cargo xtask release-gate` refuses unless all hold:
//!
//! - the ref (`GITHUB_REF`) is a tag `v<version>`, and `<version>` is the
//!   `[workspace.package]` version in Cargo.toml;
//! - the plugin's `plugin.json` carries that version too;
//! - the commit (`GITHUB_SHA`) is reachable from `origin/main`;
//! - the most recent `CI` check run on that commit concluded `success`.
//!
//! It fails closed: a `CI` run that is queued, in progress, failed,
//! cancelled, skipped, timed out or absent stops the release, and the output
//! says which. Re-running the release once `CI` is green proceeds; nothing
//! polls. The check runs come from `gh api` (`GH_TOKEN` in the environment),
//! or from `--check-runs <file>`, a saved answer of the same API.
//!
//! `--report-only` prints the verdicts and exits 0: the release workflow's
//! manual dry run.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::bump::{cargo_version, plugin_version};

/// The `ci-success` job's name: the single required check.
const CHECK_NAME: &str = "CI";

/// The branch a release must come from.
const MAIN: &str = "origin/main";

/// One rule's outcome and why.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Verdict {
    proceed: bool,
    why: String,
}

impl Verdict {
    fn proceed(why: String) -> Self {
        Self { proceed: true, why }
    }

    fn stop(why: String) -> Self {
        Self {
            proceed: false,
            why,
        }
    }
}

/// Runs the gate over the environment GitHub Actions sets.
pub fn check(root: &Path, report_only: bool, check_runs: Option<&Path>) -> Result<()> {
    let git_ref = env("GITHUB_REF")?;
    let sha = env("GITHUB_SHA")?;
    let runs = match check_runs {
        Some(path) => {
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
        }
        None => fetch_check_runs(&env("GITHUB_REPOSITORY")?, &sha),
    }
    .and_then(|runs| serde_json::from_str(&runs).context("parsing the check runs"));
    let version = cargo_version(root)?;
    let verdicts = [
        tag_verdict(&git_ref, &version),
        plugin_verdict(&version, plugin_version(root)?.as_deref()),
        on_main_verdict(&sha, is_ancestor(root, &sha)?),
        runs.map_or_else(
            |err| {
                Verdict::stop(format!(
                    "could not read the `{CHECK_NAME}` check runs: {err:#}"
                ))
            },
            |runs| ci_verdict(&runs),
        ),
    ];
    for verdict in &verdicts {
        let mark = if verdict.proceed { "✓" } else { "✗" };
        println!("{mark} {}", verdict.why);
    }
    if verdicts.iter().all(|verdict| verdict.proceed) {
        println!("✓ release gate: proceed");
        return Ok(());
    }
    if report_only {
        println!("⊘ report only: the gate above would stop a release");
        return Ok(());
    }
    bail!("release gate: stop before building")
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set"))
}

/// The ref is the tag `v<version>`.
fn tag_verdict(git_ref: &str, version: &str) -> Verdict {
    let Some(tagged) = git_ref.strip_prefix("refs/tags/v") else {
        return Verdict::stop(format!("`{git_ref}` is not a `v*` tag"));
    };
    if tagged == version {
        Verdict::proceed(format!("tag v{version} matches Cargo.toml"))
    } else {
        Verdict::stop(format!(
            "tag v{tagged} differs from Cargo.toml's version {version}"
        ))
    }
}

/// The plugin ships at the binary's version.
fn plugin_verdict(version: &str, plugin: Option<&str>) -> Verdict {
    match plugin {
        Some(plugin) if plugin == version => {
            Verdict::proceed(format!("plugin.json is at {version} too"))
        }
        Some(plugin) => Verdict::stop(format!(
            "plugin.json is at {plugin} but Cargo.toml at {version}; run `just bump {version}`"
        )),
        None => Verdict::stop("plugin.json has no `version`".to_owned()),
    }
}

/// `git merge-base --is-ancestor`'s exit code: 0 is on `main`, 1 is not,
/// anything else (or none, from a signal) means git could not tell.
fn on_main_verdict(sha: &str, exit: Option<i32>) -> Verdict {
    let short = sha.get(..12).unwrap_or(sha);
    match exit {
        Some(0) => Verdict::proceed(format!("{short} is reachable from {MAIN}")),
        Some(1) => Verdict::stop(format!("{short} is not reachable from {MAIN}")),
        Some(code) => Verdict::stop(format!(
            "could not tell whether {short} is on {MAIN} (git exit {code})"
        )),
        None => Verdict::stop(format!(
            "could not tell whether {short} is on {MAIN} (git was killed)"
        )),
    }
}

/// The most recent `CI` run in a check-runs answer concluded `success`.
fn ci_verdict(check_runs: &Value) -> Verdict {
    let latest = check_runs
        .get("check_runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|run| run.get("name").and_then(Value::as_str) == Some(CHECK_NAME))
        .max_by_key(|run| {
            (
                run.get("started_at")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                run.get("id").and_then(Value::as_u64).unwrap_or_default(),
            )
        });
    let Some(run) = latest else {
        return Verdict::stop(format!(
            "no `{CHECK_NAME}` check run on this commit: CI never ran"
        ));
    };
    let field = |name: &str| run.get(name).and_then(Value::as_str).unwrap_or("none");
    if field("status") != "completed" {
        return Verdict::stop(format!(
            "`{CHECK_NAME}` has not concluded (status `{}`); re-run the release once it is green",
            field("status")
        ));
    }
    if field("conclusion") != "success" {
        return Verdict::stop(format!(
            "`{CHECK_NAME}` concluded `{}`",
            field("conclusion")
        ));
    }
    Verdict::proceed(format!(
        "`{CHECK_NAME}` concluded `success` ({})",
        field("html_url")
    ))
}

/// Whether `sha` is an ancestor of `origin/main`, as git's exit code.
fn is_ancestor(root: &Path, sha: &str) -> Result<Option<i32>> {
    let status = Command::new("git")
        .current_dir(root)
        .args(["merge-base", "--is-ancestor", sha, MAIN])
        .stdout(Stdio::null())
        .status()
        .context("running git merge-base")?;
    Ok(status.code())
}

/// The commit's `CI` check runs, through `gh api`.
fn fetch_check_runs(repository: &str, sha: &str) -> Result<String> {
    let path = format!(
        "repos/{repository}/commits/{sha}/check-runs?check_name={CHECK_NAME}&filter=all&per_page=100"
    );
    let output = Command::new("gh")
        .args(["api", "-H", "Accept: application/vnd.github+json", &path])
        .stderr(Stdio::inherit())
        .output()
        .context("running gh api")?;
    if !output.status.success() {
        bail!("gh api {path} failed ({})", output.status);
    }
    String::from_utf8(output.stdout).context("gh api printed something other than UTF-8")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const VERSION: &str = "0.2.0";
    const SHA: &str = "3672fe4a1b2c3d4e5f60718293a4b5c6d7e8f901";
    const SHORT: &str = "3672fe4a1b2c";
    const EARLY: &str = "2026-12-09T10:00:00Z";
    const LATE: &str = "2026-12-09T11:00:00Z";
    const URL: &str = "https://github.com/tomverelst/jot/runs/1";

    fn run(status: &str, conclusion: Option<&str>, started: &str, id: u64) -> Value {
        json!({
            "name": CHECK_NAME,
            "status": status,
            "conclusion": conclusion,
            "started_at": started,
            "id": id,
            "html_url": URL,
        })
    }

    fn runs(runs: &[Value]) -> Value {
        json!({ "check_runs": runs })
    }

    fn stop(why: &str) -> Verdict {
        Verdict::stop(why.to_owned())
    }

    #[test]
    fn the_matching_tag_proceeds() {
        assert_eq!(
            tag_verdict("refs/tags/v0.2.0", VERSION),
            Verdict::proceed("tag v0.2.0 matches Cargo.toml".to_owned())
        );
    }

    #[test]
    fn a_branch_is_refused() {
        assert_eq!(
            tag_verdict("refs/heads/main", VERSION),
            stop("`refs/heads/main` is not a `v*` tag")
        );
    }

    #[test]
    fn a_tag_other_than_the_cargo_version_is_refused() {
        assert_eq!(
            tag_verdict("refs/tags/v0.3.0", VERSION),
            stop("tag v0.3.0 differs from Cargo.toml's version 0.2.0")
        );
    }

    #[test]
    fn a_plugin_at_the_same_version_proceeds() {
        assert_eq!(
            plugin_verdict(VERSION, Some(VERSION)),
            Verdict::proceed("plugin.json is at 0.2.0 too".to_owned())
        );
    }

    #[test]
    fn a_plugin_at_another_version_is_refused() {
        assert_eq!(
            plugin_verdict(VERSION, Some("0.1.0")),
            stop("plugin.json is at 0.1.0 but Cargo.toml at 0.2.0; run `just bump 0.2.0`")
        );
        assert_eq!(
            plugin_verdict(VERSION, None),
            stop("plugin.json has no `version`")
        );
    }

    #[test]
    fn a_commit_on_main_proceeds() {
        assert_eq!(
            on_main_verdict(SHA, Some(0)),
            Verdict::proceed(format!("{SHORT} is reachable from origin/main"))
        );
    }

    #[test]
    fn a_commit_off_main_is_refused() {
        assert_eq!(
            on_main_verdict(SHA, Some(1)),
            stop(&format!("{SHORT} is not reachable from origin/main"))
        );
    }

    #[test]
    fn a_commit_git_cannot_place_is_refused() {
        let unknown_commit = 128;
        assert_eq!(
            on_main_verdict(SHA, Some(unknown_commit)),
            stop(&format!(
                "could not tell whether {SHORT} is on origin/main (git exit 128)"
            ))
        );
        assert_eq!(
            on_main_verdict(SHA, None),
            stop(&format!(
                "could not tell whether {SHORT} is on origin/main (git was killed)"
            ))
        );
    }

    #[test]
    fn a_green_ci_proceeds() {
        assert_eq!(
            ci_verdict(&runs(&[run("completed", Some("success"), EARLY, 1)])),
            Verdict::proceed(format!("`CI` concluded `success` ({URL})"))
        );
    }

    #[test]
    fn a_red_ci_is_refused() {
        for conclusion in ["failure", "cancelled", "skipped", "timed_out"] {
            assert_eq!(
                ci_verdict(&runs(&[run("completed", Some(conclusion), EARLY, 1)])),
                stop(&format!("`CI` concluded `{conclusion}`")),
            );
        }
    }

    #[test]
    fn a_running_ci_is_refused() {
        assert_eq!(
            ci_verdict(&runs(&[run("in_progress", None, EARLY, 1)])),
            stop(
                "`CI` has not concluded (status `in_progress`); re-run the release once it is green"
            )
        );
    }

    #[test]
    fn no_ci_run_is_refused() {
        let other_check =
            json!({ "name": "Clippy", "status": "completed", "conclusion": "success" });
        for answer in [runs(&[]), runs(&[other_check]), json!({})] {
            assert_eq!(
                ci_verdict(&answer),
                stop("no `CI` check run on this commit: CI never ran")
            );
        }
    }

    #[test]
    fn the_latest_ci_run_decides() {
        let green_rerun = runs(&[
            run("completed", Some("failure"), EARLY, 1),
            run("completed", Some("success"), LATE, 2),
        ]);
        assert!(ci_verdict(&green_rerun).proceed);
        let red_rerun = runs(&[
            run("completed", Some("success"), EARLY, 1),
            run("completed", Some("failure"), LATE, 2),
        ]);
        assert_eq!(ci_verdict(&red_rerun), stop("`CI` concluded `failure`"));
    }
}
