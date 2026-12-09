//! Every workflow pins what it runs and holds only what it uses.
//!
//! The repository's own rules, over every file in `.github/workflows/`:
//!
//! - every `uses:` names a full 40-character commit SHA with a `# v...`
//!   version comment beside it;
//! - the workflow declares a top-level `permissions:` that grants no write
//!   (a job that needs one grants it on the job);
//! - every `actions/checkout` step sets `persist-credentials: false`.
//!
//! Then zizmor, from PATH or through `uvx`, when either is available.

use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use serde_yaml_ng::Value;

use crate::cargo::{in_ci, on_path, run};

/// The zizmor run through `uvx` when it is not on PATH. CI installs this one.
const ZIZMOR_VERSION: &str = "1.30.1";

pub fn check(root: &Path) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    let dir = root.join(".github").join("workflows");
    let mut paths: Vec<_> = fs::read_dir(&dir)
        .context("listing .github/workflows")?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !is_yaml(&name) {
            continue;
        }
        let text = fs::read_to_string(&path).with_context(|| format!("reading {name}"))?;
        problems.extend(check_workflow(&name, &text)?);
    }
    Ok(problems)
}

fn check_workflow(name: &str, text: &str) -> Result<Vec<String>> {
    let mut problems = Vec::new();

    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start().trim_start_matches("- ");
        let Some(rest) = trimmed.strip_prefix("uses:") else {
            continue;
        };
        let (reference, comment) = rest.split_once('#').unwrap_or((rest, ""));
        let reference = reference.trim();
        if reference.starts_with("./") || reference.starts_with("docker://") {
            continue;
        }
        let line_no = index + 1;
        let pinned = reference
            .rsplit_once('@')
            .is_some_and(|(_, sha)| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()));
        if !pinned {
            problems.push(format!(
                "{name}:{line_no}: `{reference}` is not pinned to a commit SHA"
            ));
        } else if comment.trim().is_empty() {
            problems.push(format!(
                "{name}:{line_no}: `{reference}` has no `# v...` version comment"
            ));
        }
    }

    let yaml: Value = serde_yaml_ng::from_str(text).with_context(|| format!("parsing {name}"))?;
    match yaml.get("permissions") {
        None => problems.push(format!("{name}: no top-level `permissions:`")),
        Some(Value::String(all)) if all.as_str() != "read-all" => {
            problems.push(format!("{name}: top-level `permissions: {all}`"));
        }
        Some(Value::Mapping(scopes)) => {
            for (scope, level) in scopes {
                if level.as_str() == Some("write") {
                    let scope = scope.as_str().unwrap_or("?");
                    problems.push(format!(
                        "{name}: top-level `permissions:` grants `{scope}: write`; grant it on the job"
                    ));
                }
            }
        }
        Some(_) => {}
    }

    let jobs = yaml
        .get("jobs")
        .and_then(Value::as_mapping)
        .into_iter()
        .flatten();
    for (job_name, job) in jobs {
        let steps = job
            .get("steps")
            .and_then(Value::as_sequence)
            .into_iter()
            .flatten();
        for step in steps {
            let is_checkout = step
                .get("uses")
                .and_then(Value::as_str)
                .is_some_and(|uses| uses.starts_with("actions/checkout@"));
            let persists = step
                .get("with")
                .and_then(|with| with.get("persist-credentials"));
            if is_checkout && persists != Some(&Value::Bool(false)) {
                let job_name = job_name.as_str().unwrap_or("?");
                problems.push(format!(
                    "{name}: job `{job_name}` checks out without `persist-credentials: false`"
                ));
            }
        }
    }
    Ok(problems)
}

/// Whether a file name has a `.yml` or `.yaml` extension.
pub fn is_yaml(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"))
}

/// Runs zizmor over the workflows: from PATH, else through `uvx`. Missing
/// both, a skip locally and a failure in CI.
pub fn zizmor(root: &Path) -> Result<()> {
    let workflows = root.join(".github").join("workflows");
    let mut command = if on_path("zizmor") {
        Command::new("zizmor")
    } else if on_path("uvx") {
        let mut uvx = Command::new("uvx");
        uvx.arg(format!("zizmor@{ZIZMOR_VERSION}"));
        uvx
    } else if in_ci() {
        anyhow::bail!("zizmor is not installed (required in CI)");
    } else {
        println!("⊘ zizmor not installed, skipping. Install with: uv tool install zizmor");
        return Ok(());
    };
    run(command.args(["--offline", "--no-progress"]).arg(workflows))
}

#[cfg(test)]
mod tests {
    use super::check_workflow;

    const CI: &str = include_str!("../../.github/workflows/ci.yml");

    fn planted(from: &str, to: &str, expect: &str) {
        let ci = CI.replacen(from, to, 1);
        assert_ne!(ci, CI, "the plant did not apply");
        let problems = check_workflow("ci.yml", &ci).unwrap();
        assert!(
            problems.iter().any(|p| p.contains(expect)),
            "`{expect}` not in {problems:?}"
        );
    }

    #[test]
    fn real_ci_passes() {
        assert_eq!(check_workflow("ci.yml", CI).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn real_release_passes() {
        const RELEASE: &str = include_str!("../../.github/workflows/release.yml");
        assert_eq!(
            check_workflow("release.yml", RELEASE).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn action_pinned_to_a_tag() {
        planted(
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "actions/checkout@v7",
            "is not pinned",
        );
    }

    #[test]
    fn pin_without_version_comment() {
        planted(
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1",
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "no `# v...` version comment",
        );
    }

    #[test]
    fn workflow_level_write() {
        planted(
            "  contents: read\n",
            "  contents: write\n",
            "grants `contents: write`",
        );
    }

    #[test]
    fn no_permissions_block() {
        planted(
            "permissions:\n  contents: read\n",
            "",
            "no top-level `permissions:`",
        );
    }

    #[test]
    fn checkout_persists_credentials() {
        planted(
            "          persist-credentials: false\n",
            "          fetch-depth: 1\n",
            "persist-credentials",
        );
    }
}
