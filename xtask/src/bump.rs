//! The release version, kept in one step in the places that carry it.
//!
//! `cargo xtask bump <version>` sets it in Cargo.toml (`[workspace.package]`
//! and the `version` of each workspace crate in `[workspace.dependencies]`)
//! and in the plugin's `plugin.json`, then refreshes Cargo.lock's entries for
//! the workspace's own packages. `cargo xtask plugin-check` fails when the
//! two drift; this makes them move together. `cargo xtask version` prints the
//! version.

use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::cargo::run;
use crate::plugin::crate_version;

/// The plugin manifest, relative to the workspace root.
pub const PLUGIN_JSON: &str = "plugin/.claude-plugin/plugin.json";

/// The version in Cargo.toml's `[workspace.package]`.
pub fn cargo_version(root: &Path) -> Result<String> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).context("reading Cargo.toml")?;
    crate_version(&manifest)
        .map(str::to_owned)
        .context("no `version` in Cargo.toml's [workspace.package]")
}

/// The `version` in the plugin's `plugin.json`, if it has one.
pub fn plugin_version(root: &Path) -> Result<Option<String>> {
    let text = fs::read_to_string(root.join(PLUGIN_JSON))
        .with_context(|| format!("reading {PLUGIN_JSON}"))?;
    plugin_json_version(&text)
}

/// Sets the release version everywhere it is kept.
pub fn bump(root: &Path, version: &str) -> Result<()> {
    if !is_semver(version) {
        bail!("`{version}` is not a version like 1.2.3 or 1.2.3-rc.1");
    }
    let old = cargo_version(root)?;
    if old == version {
        bail!("the version is already {version}");
    }
    let cargo_toml = root.join("Cargo.toml");
    let plugin_json = root.join(PLUGIN_JSON);
    let manifest = fs::read_to_string(&cargo_toml).context("reading Cargo.toml")?;
    let plugin =
        fs::read_to_string(&plugin_json).with_context(|| format!("reading {PLUGIN_JSON}"))?;
    let manifest = bump_cargo_toml(&manifest, version)?;
    let plugin = bump_plugin_json(&plugin, version)?;
    fs::write(&cargo_toml, manifest).context("writing Cargo.toml")?;
    fs::write(&plugin_json, plugin).with_context(|| format!("writing {PLUGIN_JSON}"))?;
    // Only the workspace's own packages: their lock entries carry the version.
    run(Command::new("cargo")
        .current_dir(root)
        .args(["update", "--workspace"]))?;
    println!("✓ version {old} → {version} in Cargo.toml, {PLUGIN_JSON} and Cargo.lock");
    Ok(())
}

/// Cargo.toml with `version` as the `[workspace.package]` version and as the
/// `version` of every path dependency in `[workspace.dependencies]`; the rest
/// of the text as it was.
fn bump_cargo_toml(manifest: &str, version: &str) -> Result<String> {
    let mut section = "";
    let mut package_versions = 0;
    let mut path_deps = 0;
    let mut out = String::with_capacity(manifest.len());
    for line in manifest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
        }
        let bumped = match section {
            "[workspace.package]" if is_key(trimmed, "version") => {
                package_versions += 1;
                set_version(line, version)
            }
            "[workspace.dependencies]" if trimmed.contains("path = ") => {
                path_deps += 1;
                let dep = trimmed.split('=').next().unwrap_or(trimmed).trim();
                Some(set_version(line, version).with_context(|| {
                    format!("workspace dependency `{dep}` has a path but no `version = \"...\"`")
                })?)
            }
            _ => None,
        };
        out.push_str(bumped.as_deref().unwrap_or(line));
    }
    if package_versions != 1 {
        bail!("expected one `version` in [workspace.package], found {package_versions}");
    }
    if path_deps == 0 {
        bail!("no path dependencies in [workspace.dependencies]");
    }
    Ok(out)
}

/// plugin.json with its `version` set, formatting kept.
fn bump_plugin_json(text: &str, version: &str) -> Result<String> {
    let old = plugin_json_version(text)?.context("plugin.json has no `version`")?;
    let field = format!("\"version\": \"{old}\"");
    if text.matches(&field).count() != 1 {
        bail!("expected `{field}` once in plugin.json");
    }
    Ok(text.replacen(&field, &format!("\"version\": \"{version}\""), 1))
}

fn plugin_json_version(text: &str) -> Result<Option<String>> {
    let json: Value = serde_json::from_str(text).context("parsing plugin.json")?;
    match json.get("version") {
        None => Ok(None),
        Some(Value::String(version)) => Ok(Some(version.clone())),
        Some(_) => bail!("plugin.json's `version` is not a string"),
    }
}

/// Whether `line` (trimmed) sets `key`: `key = ...`, not `other-key = ...`.
fn is_key(line: &str, key: &str) -> bool {
    line.strip_prefix(key)
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

/// `line` with the string after its `version = ` replaced, or `None` when it
/// has none. `rust-version = ` does not count.
fn set_version(line: &str, version: &str) -> Option<String> {
    const KEY: &str = "version = \"";
    let at = line.match_indices(KEY).map(|(at, _)| at).find(|&at| {
        line.get(..at)
            .and_then(|before| before.chars().next_back())
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    })?;
    let start = at + KEY.len();
    let end = start + line.get(start..)?.find('"')?;
    Some(format!(
        "{}{version}{}",
        line.get(..start)?,
        line.get(end..)?
    ))
}

/// `MAJOR.MINOR.PATCH`, optionally `-` and a pre-release of ASCII letters,
/// digits, dots and hyphens.
fn is_semver(version: &str) -> bool {
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(core, pre)| (core, Some(pre)));
    let parts: Vec<&str> = core.split('.').collect();
    let numeric = |part: &&str| {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_digit())
            && (part.len() == 1 || !part.starts_with('0'))
    };
    parts.len() == 3
        && parts.iter().all(numeric)
        && pre.is_none_or(|pre| {
            !pre.is_empty()
                && pre
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO_TOML: &str = include_str!("../../Cargo.toml");
    const PLUGIN: &str = include_str!("../../plugin/.claude-plugin/plugin.json");
    const NEXT: &str = "9.8.7";

    #[test]
    fn cargo_toml_bumps_the_package_and_every_path_dependency() {
        let bumped = bump_cargo_toml(CARGO_TOML, NEXT).unwrap();
        assert_eq!(crate_version(&bumped), Some(NEXT));
        for dep in [
            "jot_claude_hooks",
            "jot_claude_transcript",
            "jot_proto",
            "jot_store",
        ] {
            let expected = format!("{dep} = {{ path = \"crates/{dep}\", version = \"{NEXT}\" }}\n");
            assert!(bumped.contains(&expected), "{expected}");
        }
        assert!(
            bumped.contains("rust-version = \"1.85\"\n"),
            "rust-version stays"
        );
        assert!(
            bumped.contains("anyhow = \"1.0.100\"\n"),
            "other dependencies stay"
        );
        assert_eq!(
            bumped.lines().count(),
            CARGO_TOML.lines().count(),
            "nothing else moves"
        );
    }

    #[test]
    fn a_path_dependency_without_a_version_is_refused() {
        let manifest = "[workspace.package]\nversion = \"0.1.0\"\n\n\
                        [workspace.dependencies]\njot_proto = { path = \"crates/jot_proto\" }\n";
        let err = bump_cargo_toml(manifest, NEXT).unwrap_err().to_string();
        assert_eq!(
            err,
            "workspace dependency `jot_proto` has a path but no `version = \"...\"`"
        );
    }

    #[test]
    fn a_manifest_without_a_workspace_version_is_refused() {
        let manifest = "[package]\nversion = \"0.1.0\"\n";
        let err = bump_cargo_toml(manifest, NEXT).unwrap_err().to_string();
        assert_eq!(
            err,
            "expected one `version` in [workspace.package], found 0"
        );
    }

    #[test]
    fn plugin_json_bumps_its_version_and_keeps_its_formatting() {
        let bumped = bump_plugin_json(PLUGIN, NEXT).unwrap();
        assert_eq!(plugin_json_version(&bumped).unwrap().as_deref(), Some(NEXT));
        let old = plugin_json_version(PLUGIN).unwrap().unwrap();
        assert_eq!(
            bumped,
            PLUGIN.replace(&format!("\"version\": \"{old}\""), "\"version\": \"9.8.7\"")
        );
    }

    #[test]
    fn plugin_json_without_a_version_is_refused() {
        let err = bump_plugin_json("{\"name\": \"jot\"}", NEXT)
            .unwrap_err()
            .to_string();
        assert_eq!(err, "plugin.json has no `version`");
    }

    #[test]
    fn versions_must_be_semver() {
        for good in ["0.2.0", "1.0.0-rc.1", "10.20.30"] {
            assert!(is_semver(good), "{good}");
        }
        for bad in [
            "v0.2.0",
            "0.2",
            "0.2.0.1",
            "01.2.3",
            "1.2.3-",
            "1.2.3-rc_1",
            "",
        ] {
            assert!(!is_semver(bad), "{bad}");
        }
    }

    #[test]
    fn set_version_skips_rust_version() {
        assert_eq!(set_version("rust-version = \"1.85\"\n", NEXT), None);
        assert_eq!(
            set_version("version = \"0.1.0\"\n", NEXT).as_deref(),
            Some("version = \"9.8.7\"\n")
        );
    }
}
