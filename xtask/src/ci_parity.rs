//! Every check runs in CI, and every CI job gates the single required check.
//!
//! The justfile is the single source of truth for what the checks are and
//! `.github/workflows/ci.yml` runs its recipes. This asserts the wiring:
//!
//! 1. Every recipe `just ci` depends on is run (`just <recipe>`) by a job.
//! 2. Every job is in `ci-success`'s `needs:`, and none of those has
//!    `continue-on-error: true`; `needs:` names no job that does not exist.
//! 3. `ci-success` is named `CI`, has `if: always()` (GitHub reads a skipped
//!    required check as success) and fails on any non-success in
//!    `needs.*.result`.
//! 4. `ci.yml` sets `RUSTFLAGS: -Dwarnings` for every job.
//! 5. No workflow other than `ci.yml` exists without being declared in
//!    [`OTHER_WORKFLOWS`] with a reason.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde_yaml_ng::Value;

use crate::workflow_lint::is_yaml;

const AGGREGATOR: &str = "ci-success";

/// Workflows besides `ci.yml`, each with why it is not part of `CI`.
const OTHER_WORKFLOWS: &[(&str, &str)] = &[(
    "release.yml",
    "not a check: publishes a tagged commit once `CI` passed on it",
)];

pub fn check(root: &Path) -> Result<Vec<String>> {
    let workflows = root.join(".github").join("workflows");
    let ci = fs::read_to_string(workflows.join("ci.yml")).context("reading ci.yml")?;
    let justfile = fs::read_to_string(root.join("justfile")).context("reading justfile")?;
    let mut others = Vec::new();
    for entry in fs::read_dir(&workflows).context("listing .github/workflows")? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name != "ci.yml" && is_yaml(&name) {
            others.push(name);
        }
    }
    check_texts(&ci, &justfile, &others)
}

/// The check over file contents, so tests can plant violations.
fn check_texts(ci: &str, justfile: &str, other_workflows: &[String]) -> Result<Vec<String>> {
    let yaml: Value = serde_yaml_ng::from_str(ci).context("parsing ci.yml")?;
    let mut problems = Vec::new();
    let Some(jobs) = yaml.get("jobs").and_then(Value::as_mapping) else {
        return Ok(vec!["ci.yml has no `jobs:` mapping".to_owned()]);
    };
    let job = |name: &str| jobs.get(name);
    let job_names: BTreeSet<&str> = jobs.keys().filter_map(Value::as_str).collect();

    // 1. Every `just ci` recipe has a job.
    let recipes = ci_recipes(justfile);
    if recipes.is_empty() {
        problems.push("no `ci:` recipe with dependencies found in the justfile".to_owned());
    }
    let run_recipes: BTreeSet<&str> = jobs.values().flat_map(just_recipes_run_by).collect();
    for recipe in recipes {
        if !run_recipes.contains(recipe) {
            problems.push(format!(
                "`just {recipe}` is in `just ci` but no job in ci.yml runs it"
            ));
        }
    }

    // 2. Every job gates `CI`.
    let Some(aggregator) = job(AGGREGATOR) else {
        problems.push(format!(
            "no `{AGGREGATOR}` job: there is no single required check"
        ));
        return Ok(problems);
    };
    let needed = needs_of(aggregator);
    for name in &job_names {
        if *name == AGGREGATOR {
            continue;
        }
        if !needed.contains(name) {
            problems.push(format!("job `{name}` is not in `{AGGREGATOR}`'s needs"));
        } else if job(name).and_then(|j| j.get("continue-on-error")) == Some(&Value::Bool(true)) {
            problems.push(format!(
                "job `{name}` has `continue-on-error: true`, so it cannot fail `CI`"
            ));
        }
    }
    for ghost in needed.difference(&job_names) {
        problems.push(format!(
            "`{AGGREGATOR}` needs `{ghost}`, which is not a job in ci.yml"
        ));
    }

    // 3. The aggregator itself.
    if aggregator.get("name").and_then(Value::as_str) != Some("CI") {
        problems.push(format!(
            "`{AGGREGATOR}` must be named `CI`: branch protection requires that name"
        ));
    }
    if aggregator.get("if").and_then(Value::as_str) != Some("always()") {
        problems.push(format!(
            "`{AGGREGATOR}` lacks `if: always()`: it is skipped when a dependency fails, \
             and GitHub reads a skipped required check as success"
        ));
    }
    if !serde_yaml_ng::to_string(aggregator)?.contains("needs.*.result") {
        problems.push(format!("`{AGGREGATOR}` does not inspect `needs.*.result`"));
    }

    // 4. Warnings are errors.
    let rustflags = yaml
        .get("env")
        .and_then(|env| env.get("RUSTFLAGS"))
        .and_then(Value::as_str);
    if !rustflags.is_some_and(|flags| flags.split_whitespace().any(|f| f == "-Dwarnings")) {
        problems.push("ci.yml does not set `RUSTFLAGS: -Dwarnings` at workflow level".to_owned());
    }

    // 5. Other workflows are declared.
    for name in other_workflows {
        if !OTHER_WORKFLOWS.iter().any(|(declared, _)| declared == name) {
            problems.push(format!(
                "workflow `{name}` is not declared in OTHER_WORKFLOWS"
            ));
        }
    }
    Ok(problems)
}

/// The dependencies of the `ci` recipe: `ci: a b c`, possibly after attributes.
fn ci_recipes(justfile: &str) -> Vec<&str> {
    justfile
        .lines()
        .find_map(|line| line.strip_prefix("ci:"))
        .map(|deps| deps.split_whitespace().collect())
        .unwrap_or_default()
}

/// Recipes a job's steps run: `just <recipe>` at the start of a `run:` line.
fn just_recipes_run_by(job: &Value) -> Vec<&str> {
    let steps = job
        .get("steps")
        .and_then(Value::as_sequence)
        .map_or(&[][..], Vec::as_slice);
    steps
        .iter()
        .filter_map(|step| step.get("run").and_then(Value::as_str))
        .flat_map(str::lines)
        .filter_map(|line| line.trim().strip_prefix("just ")?.split_whitespace().next())
        .collect()
}

fn needs_of(job: &Value) -> BTreeSet<&str> {
    match job.get("needs") {
        Some(Value::String(one)) => BTreeSet::from([one.as_str()]),
        Some(Value::Sequence(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    //! Each plant edits the real ci.yml or justfile and must be caught.

    use super::check_texts;

    const CI: &str = include_str!("../../.github/workflows/ci.yml");
    const JUSTFILE: &str = include_str!("../../justfile");

    fn problems(ci: &str, justfile: &str, others: &[&str]) -> Vec<String> {
        let others: Vec<String> = others.iter().map(|s| (*s).to_owned()).collect();
        check_texts(ci, justfile, &others).unwrap()
    }

    /// Applies `edit` (which must change the text) and expects a problem containing `expect`.
    fn planted(ci_edit: (&str, &str), justfile_edit: (&str, &str), others: &[&str], expect: &str) {
        let ci = CI.replacen(ci_edit.0, ci_edit.1, 1);
        let justfile = JUSTFILE.replacen(justfile_edit.0, justfile_edit.1, 1);
        assert!(
            ci != CI || justfile != JUSTFILE || !others.is_empty(),
            "the plant did not apply"
        );
        let found = problems(&ci, &justfile, others);
        assert!(
            found.iter().any(|p| p.contains(expect)),
            "`{expect}` not in {found:?}"
        );
    }

    const NONE: (&str, &str) = ("", "");

    #[test]
    fn real_tree_passes() {
        assert_eq!(problems(CI, JUSTFILE, &[]), Vec::<String>::new());
    }

    #[test]
    fn job_missing_from_needs() {
        planted(
            ("      - clippy\n", ""),
            NONE,
            &[],
            "job `clippy` is not in",
        );
    }

    #[test]
    fn ghost_need() {
        planted(
            ("      - clippy\n", "      - clippy\n      - ghost\n"),
            NONE,
            &[],
            "`ghost`",
        );
    }

    #[test]
    fn recipe_without_job() {
        planted(
            ("      - run: just doc\n", ""),
            NONE,
            &[],
            "`just doc` is in `just ci`",
        );
    }

    #[test]
    fn gated_job_that_cannot_fail() {
        planted(
            (
                "  doc:\n    name: Documentation\n",
                "  doc:\n    name: Documentation\n    continue-on-error: true\n",
            ),
            NONE,
            &[],
            "`doc` has `continue-on-error: true`",
        );
    }

    #[test]
    fn aggregator_without_always() {
        planted(
            ("    if: always()\n", ""),
            NONE,
            &[],
            "lacks `if: always()`",
        );
    }

    #[test]
    fn aggregator_renamed() {
        planted(
            ("    name: CI\n", "    name: All checks\n"),
            NONE,
            &[],
            "must be named `CI`",
        );
    }

    #[test]
    fn warnings_allowed() {
        planted(("  RUSTFLAGS: -Dwarnings\n", ""), NONE, &[], "RUSTFLAGS");
    }

    #[test]
    fn undeclared_workflow() {
        planted(
            NONE,
            NONE,
            &["nightly.yml"],
            "`nightly.yml` is not declared",
        );
    }

    #[test]
    fn the_release_workflow_is_declared() {
        assert_eq!(
            problems(CI, JUSTFILE, &["release.yml"]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn missing_ci_recipe() {
        planted(NONE, ("\nci:", "\nnot-ci:"), &[], "no `ci:` recipe");
    }
}
