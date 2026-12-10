//! The workspace's crates keep the sans-io split.
//!
//! From `cargo metadata` and the crates' `clippy.toml` files:
//!
//! 1. Dependencies between workspace crates point one way, as
//!    [`WORKSPACE_DEPS`] lists; nothing depends on the `jot` binary package,
//!    and a new workspace crate needs an entry there first.
//! 2. The pure crates ([`PURE_CRATES`]) depend on nothing outside the
//!    workspace but [`PURE_ALLOWED`]; no package in the dependency graph is an
//!    async runtime ([`ASYNC_RUNTIMES`]).
//! 3. Each pure crate has a `clippy.toml` that repeats the root one's
//!    settings (clippy reads only the nearest file) and disallows at least
//!    the entries in [`REQUIRED_METHODS`], [`REQUIRED_TYPES`] and
//!    [`REQUIRED_MACROS`].
//! 4. Every workspace package name starts with `jot` and uses underscores,
//!    `xtask` aside.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// The package holding the binary; nothing may depend on it.
const BINARY: &str = "jot";

/// The workspace crates each workspace package may depend on, in any
/// dependency kind.
const WORKSPACE_DEPS: &[(&str, &[&str])] = &[
    ("jot_claude_hooks", &[]),
    ("jot_claude_transcript", &[]),
    ("jot_proto", &["jot_claude_hooks", "jot_claude_transcript"]),
    ("jot_store", &["jot_proto"]),
    (BINARY, &["jot_claude_hooks", "jot_proto", "jot_store"]),
    ("xtask", &[]),
];

/// The crates that do no I/O.
const PURE_CRATES: &[&str] = &["jot_claude_hooks", "jot_claude_transcript", "jot_proto"];

/// The only dependencies from outside the workspace a pure crate may have, in
/// any dependency kind.
const PURE_ALLOWED: &[&str] = &["anyhow", "serde", "serde_json"];

/// Async runtimes: the code is blocking `std`.
const ASYNC_RUNTIMES: &[&str] = &[
    "async-executor",
    "async-std",
    "futures",
    "futures-executor",
    "smol",
    "tokio",
];

/// The one package name that need not start with `jot`.
const TOOLING: &str = "xtask";

/// `disallowed-methods` paths a pure crate's `clippy.toml` must hold.
const REQUIRED_METHODS: &[&str] = &[
    "std::fs::canonicalize",
    "std::fs::copy",
    "std::fs::create_dir",
    "std::fs::create_dir_all",
    "std::fs::metadata",
    "std::fs::read",
    "std::fs::read_dir",
    "std::fs::read_to_string",
    "std::fs::remove_dir",
    "std::fs::remove_dir_all",
    "std::fs::remove_file",
    "std::fs::rename",
    "std::fs::write",
    "std::path::Path::canonicalize",
    "std::path::Path::exists",
    "std::path::Path::is_dir",
    "std::path::Path::is_file",
    "std::path::Path::metadata",
    "std::path::Path::read_dir",
    "std::path::Path::try_exists",
    "std::env::args",
    "std::env::args_os",
    "std::env::current_dir",
    "std::env::home_dir",
    "std::env::set_current_dir",
    "std::env::temp_dir",
    "std::env::var",
    "std::env::var_os",
    "std::env::vars",
    "std::env::vars_os",
    "std::process::abort",
    "std::process::exit",
    "std::process::id",
    "std::os::unix::process::parent_id",
    "std::time::SystemTime::now",
    "std::time::Instant::now",
    "std::io::stdin",
    "std::io::stdout",
    "std::io::stderr",
];

/// `disallowed-types` paths a pure crate's `clippy.toml` must hold.
const REQUIRED_TYPES: &[&str] = &[
    "std::fs::File",
    "std::fs::OpenOptions",
    "std::fs::ReadDir",
    "std::process::Command",
    "std::process::Child",
    "std::net::TcpListener",
    "std::net::TcpStream",
    "std::net::UdpSocket",
    "std::io::Stdin",
    "std::io::Stdout",
    "std::io::Stderr",
];

/// `disallowed-macros` paths a pure crate's `clippy.toml` must hold.
const REQUIRED_MACROS: &[&str] = &["std::print", "std::println", "std::eprint", "std::eprintln"];

pub fn check(root: &Path) -> Result<Vec<String>> {
    let output = Command::new("cargo")
        .current_dir(root)
        .args(["metadata", "--format-version", "1", "--locked"])
        .output()
        .context("running cargo metadata")?;
    if !output.status.success() {
        bail!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let metadata: Value =
        serde_json::from_slice(&output.stdout).context("parsing cargo metadata")?;
    let mut problems = check_metadata(&metadata);
    let root_clippy =
        fs::read_to_string(root.join("clippy.toml")).context("reading clippy.toml")?;
    for package in workspace_packages(&metadata) {
        let name = name_of(package);
        if !PURE_CRATES.contains(&name) {
            continue;
        }
        let Some(dir) = package
            .get("manifest_path")
            .and_then(Value::as_str)
            .and_then(|manifest| Path::new(manifest).parent())
        else {
            problems.push(format!("`{name}`: cargo metadata gives no manifest path"));
            continue;
        };
        match fs::read_to_string(dir.join("clippy.toml")) {
            Ok(text) => problems.extend(check_clippy_toml(name, &text, &root_clippy)?),
            Err(_) => problems.push(format!(
                "`{name}` is a pure crate but has no clippy.toml disallowing I/O"
            )),
        }
    }
    Ok(problems)
}

/// Rules 1, 2 and 4, over `cargo metadata` output.
fn check_metadata(metadata: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let members = workspace_packages(metadata);
    let member_names: BTreeSet<&str> = members.iter().map(|package| name_of(package)).collect();

    for package in &members {
        let name = name_of(package);
        let well_named = name.starts_with("jot") && !name.contains('-');
        if name != TOOLING && !well_named {
            problems.push(format!(
                "package `{name}`: workspace package names start with `jot` and use \
                 underscores, not hyphens"
            ));
        }
        let allowed = WORKSPACE_DEPS
            .iter()
            .find(|(crate_name, _)| *crate_name == name)
            .map(|(_, deps)| *deps);
        let Some(allowed) = allowed else {
            problems.push(format!(
                "package `{name}` is not in crate-rules' WORKSPACE_DEPS; add the workspace \
                 crates it may depend on there"
            ));
            continue;
        };
        for dep in dependency_names(package) {
            if member_names.contains(dep) {
                if dep == BINARY {
                    problems.push(format!(
                        "`{name}` depends on `{BINARY}`: nothing depends on the binary package"
                    ));
                } else if !allowed.contains(&dep) {
                    problems.push(format!(
                        "`{name}` depends on `{dep}`, against the dependency direction; it may \
                         use only {allowed:?}"
                    ));
                }
            } else if PURE_CRATES.contains(&name) && !PURE_ALLOWED.contains(&dep) {
                problems.push(format!(
                    "`{name}` is a pure crate and depends on `{dep}`; it may use only \
                     {PURE_ALLOWED:?} from outside the workspace"
                ));
            }
        }
    }

    let graph = metadata
        .get("packages")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let in_graph: BTreeSet<&str> = graph.iter().map(name_of).collect();
    for runtime in ASYNC_RUNTIMES {
        if in_graph.contains(runtime) {
            problems.push(format!(
                "`{runtime}` is in the dependency graph: jot is blocking `std`, with no async \
                 runtime"
            ));
        }
    }
    problems
}

/// Rule 3: a pure crate's `clippy.toml` repeats the root settings and keeps
/// every required disallow entry.
fn check_clippy_toml(name: &str, text: &str, root_text: &str) -> Result<Vec<String>> {
    let table: toml::Table = text
        .parse()
        .with_context(|| format!("parsing {name}/clippy.toml"))?;
    let root: toml::Table = root_text.parse().context("parsing clippy.toml")?;
    let mut problems = Vec::new();
    for (key, value) in &root {
        if table.get(key) != Some(value) {
            problems.push(format!(
                "{name}/clippy.toml: `{key}` must be `{value}` as in the root clippy.toml; \
                 clippy reads only the nearest file"
            ));
        }
    }
    for (list, required) in [
        ("disallowed-methods", REQUIRED_METHODS),
        ("disallowed-types", REQUIRED_TYPES),
        ("disallowed-macros", REQUIRED_MACROS),
    ] {
        let present: BTreeSet<&str> = table
            .get(list)
            .and_then(toml::Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|entry| match entry {
                toml::Value::String(path) => Some(path.as_str()),
                entry => entry.get("path").and_then(toml::Value::as_str),
            })
            .collect();
        for path in required {
            if !present.contains(path) {
                problems.push(format!(
                    "{name}/clippy.toml: `{list}` lacks `{path}`, so the crate could do I/O \
                     through it"
                ));
            }
        }
    }
    Ok(problems)
}

/// The workspace's own packages.
fn workspace_packages(metadata: &Value) -> Vec<&Value> {
    let members: BTreeSet<&str> = metadata
        .get("workspace_members")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    metadata
        .get("packages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|package| {
            package
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| members.contains(id))
        })
        .collect()
}

fn name_of(package: &Value) -> &str {
    package.get("name").and_then(Value::as_str).unwrap_or("?")
}

/// The package names a package depends on, in every dependency kind.
fn dependency_names(package: &Value) -> Vec<&str> {
    package
        .get("dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(name_of)
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ROOT_CLIPPY: &str = include_str!("../../clippy.toml");
    const PROTO_CLIPPY: &str = include_str!("../../crates/jot_proto/clippy.toml");
    const HOOKS_CLIPPY: &str = include_str!("../../crates/jot_claude_hooks/clippy.toml");
    const TRANSCRIPT_CLIPPY: &str = include_str!("../../crates/jot_claude_transcript/clippy.toml");

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
    }

    fn real_metadata() -> Value {
        let output = Command::new("cargo")
            .current_dir(root())
            .args(["metadata", "--format-version", "1", "--locked"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// The package named `name` in `metadata`, to plant a violation in.
    fn package<'a>(metadata: &'a mut Value, name: &str) -> &'a mut Value {
        metadata["packages"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|package| package["name"] == name)
            .unwrap()
    }

    fn add_dependency(metadata: &mut Value, to: &str, dep: &str) {
        package(metadata, to)["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": dep, "kind": null }));
    }

    fn assert_problem(problems: &[String], expected: &str) {
        assert!(
            problems.iter().any(|problem| problem.contains(expected)),
            "no problem with {expected:?} in {problems:?}"
        );
    }

    #[test]
    fn real_tree_passes() {
        assert_eq!(check(root()).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn dependency_against_the_direction() {
        let mut metadata = real_metadata();
        add_dependency(&mut metadata, "jot_proto", "jot_store");
        assert_problem(
            &check_metadata(&metadata),
            "`jot_proto` depends on `jot_store`, against the dependency direction",
        );
    }

    #[test]
    fn dependency_on_the_binary() {
        let mut metadata = real_metadata();
        add_dependency(&mut metadata, "jot_store", BINARY);
        assert_problem(
            &check_metadata(&metadata),
            "`jot_store` depends on `jot`: nothing depends on the binary package",
        );
    }

    #[test]
    fn workspace_crate_without_rules() {
        let mut metadata = real_metadata();
        package(&mut metadata, "jot_store")["name"] = json!("jot_cache");
        assert_problem(
            &check_metadata(&metadata),
            "package `jot_cache` is not in crate-rules' WORKSPACE_DEPS",
        );
    }

    #[test]
    fn pure_crate_with_a_dependency_off_the_allowlist() {
        let mut metadata = real_metadata();
        add_dependency(&mut metadata, "jot_claude_hooks", "reqwest");
        assert_problem(
            &check_metadata(&metadata),
            "`jot_claude_hooks` is a pure crate and depends on `reqwest`",
        );
    }

    #[test]
    fn async_runtime_in_the_graph() {
        let mut metadata = real_metadata();
        metadata["packages"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": "tokio", "id": "tokio", "dependencies": [] }));
        assert_problem(
            &check_metadata(&metadata),
            "`tokio` is in the dependency graph",
        );
    }

    #[test]
    fn package_name_with_hyphens_or_another_prefix() {
        let mut metadata = real_metadata();
        package(&mut metadata, "jot_claude_hooks")["name"] = json!("jot-claude-hooks");
        package(&mut metadata, "jot_store")["name"] = json!("store");
        let problems = check_metadata(&metadata);
        assert_problem(
            &problems,
            "package `jot-claude-hooks`: workspace package names",
        );
        assert_problem(&problems, "package `store`: workspace package names");
    }

    #[test]
    fn real_clippy_tomls_pass() {
        for (name, text) in [
            ("jot_proto", PROTO_CLIPPY),
            ("jot_claude_hooks", HOOKS_CLIPPY),
            ("jot_claude_transcript", TRANSCRIPT_CLIPPY),
        ] {
            assert_eq!(
                check_clippy_toml(name, text, ROOT_CLIPPY).unwrap(),
                Vec::<String>::new(),
                "{name}"
            );
        }
    }

    #[test]
    fn clippy_toml_missing_a_disallowed_entry() {
        for (path, list) in [
            ("std::env::var", "disallowed-methods"),
            ("std::time::SystemTime::now", "disallowed-methods"),
            ("std::net::TcpStream", "disallowed-types"),
            ("std::println", "disallowed-macros"),
        ] {
            let quoted = format!("\"{path}\"");
            let planted = PROTO_CLIPPY
                .lines()
                .filter(|line| !line.contains(&quoted))
                .collect::<Vec<_>>()
                .join("\n");
            assert_ne!(planted, PROTO_CLIPPY, "{path} is not in the file");
            assert_problem(
                &check_clippy_toml("jot_proto", &planted, ROOT_CLIPPY).unwrap(),
                &format!("jot_proto/clippy.toml: `{list}` lacks `{path}`"),
            );
        }
    }

    #[test]
    fn clippy_toml_without_the_root_settings() {
        let planted = PROTO_CLIPPY.replace("allow-unwrap-in-tests = true\n", "");
        assert_ne!(planted, PROTO_CLIPPY);
        assert_problem(
            &check_clippy_toml("jot_proto", &planted, ROOT_CLIPPY).unwrap(),
            "jot_proto/clippy.toml: `allow-unwrap-in-tests` must be `true`",
        );
    }
}
