//! Checks that run cargo or a cargo plugin.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub fn fmt_check(root: &Path) -> Result<()> {
    cargo(root, &["fmt", "--all", "--", "--check"])
}

pub fn clippy(root: &Path) -> Result<()> {
    cargo(
        root,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        ],
    )
}

pub fn test(root: &Path) -> Result<()> {
    cargo(
        root,
        &["test", "--workspace", "--all-targets", "--all-features"],
    )
}

/// Rustdoc over private items too: most of `jot` is crate-private, so only
/// this pass checks the links in its docs.
pub fn doc(root: &Path) -> Result<()> {
    run(Command::new("cargo")
        .current_dir(root)
        .env("RUSTDOCFLAGS", "-Dwarnings")
        .args([
            "doc",
            "--no-deps",
            "--workspace",
            "--document-private-items",
        ]))
}

/// Builds `jot` with the toolchain named by `rust-version` in Cargo.toml. In
/// CI the toolchain is installed; locally a missing one is a skip.
pub fn msrv(root: &Path) -> Result<()> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).context("reading Cargo.toml")?;
    let version = rust_version(&manifest).context("no `rust-version` in Cargo.toml")?;
    let installed = Command::new("rustup")
        .args(["run", version, "cargo", "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !installed {
        if !in_ci() {
            println!("⊘ Rust {version} not installed, skipping the MSRV build.");
            println!("  Install with: rustup toolchain install {version} --profile minimal");
            return Ok(());
        }
        run(Command::new("rustup").args([
            "toolchain",
            "install",
            version,
            "--profile",
            "minimal",
        ]))?;
    }
    run(Command::new("rustup").current_dir(root).args([
        "run",
        version,
        "cargo",
        "check",
        "--package",
        "jot",
        "--locked",
    ]))
}

/// cargo-deny reads yanked status only from cargo's local index cache, and the
/// `cargo fetch` it runs leaves a cache that satisfies Cargo.lock untouched.
/// In CI that cache is restored from an earlier run, so a crate yanked since
/// then passes. A dry-run `cargo update` revalidates the index entry of every
/// locked registry crate without writing Cargo.lock.
pub fn deny(root: &Path) -> Result<()> {
    if !require_tool("cargo-deny", "cargo install --locked cargo-deny")? {
        return Ok(());
    }
    cargo(root, &["update", "--dry-run", "--quiet"])?;
    cargo(
        root,
        &["deny", "check", "advisories", "bans", "licenses", "sources"],
    )
}

/// The `rust-version` value in a Cargo.toml.
fn rust_version(manifest: &str) -> Option<&str> {
    manifest.lines().find_map(|line| {
        let value = line
            .trim()
            .strip_prefix("rust-version")?
            .trim_start()
            .strip_prefix('=')?;
        Some(value.trim().trim_matches('"'))
    })
}

/// Whether we run under CI, where a missing optional tool is a failure.
pub fn in_ci() -> bool {
    std::env::var_os("CI").is_some_and(|value| !value.is_empty())
}

/// `Ok(true)` if `tool` is on PATH. If not: an error in CI, else a skip
/// message and `Ok(false)`.
pub fn require_tool(tool: &str, install: &str) -> Result<bool> {
    if on_path(tool) {
        return Ok(true);
    }
    if in_ci() {
        bail!("{tool} is not installed (required in CI). Install with: {install}");
    }
    println!("⊘ {tool} not installed, skipping. Install with: {install}");
    Ok(false)
}

pub fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()))
}

fn cargo(root: &Path, args: &[&str]) -> Result<()> {
    run(Command::new("cargo").current_dir(root).args(args))
}

pub fn run(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("running {command:?}"))?;
    if !status.success() {
        bail!("{command:?} failed ({status})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::rust_version;

    #[test]
    fn reads_rust_version() {
        let manifest = "[workspace.package]\nedition = \"2024\"\nrust-version = \"1.85\"\n";
        assert_eq!(rust_version(manifest), Some("1.85"));
    }

    #[test]
    fn missing_rust_version() {
        assert_eq!(rust_version("[package]\nname = \"jot\"\n"), None);
    }
}
