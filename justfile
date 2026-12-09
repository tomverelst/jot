# jot's checks. The justfile is the single source of truth: every CI job runs
# one recipe, so `just ci` locally runs what CI runs (`cargo xtask ci-job-parity`
# keeps the two in step). Each check is a `cargo xtask` subcommand, in Rust.
#
# Requires: just (https://just.systems). A check whose optional tool is missing
# (cargo-deny, zizmor, the MSRV toolchain) skips with an explanation locally
# and fails in CI (`CI` set).

set shell := ["bash", "-eu", "-o", "pipefail", "-c"]

# Show what is available.
default:
    @just --list --unsorted

# ── The umbrella recipes ────────────────────────────────────────────────────

# Everything CI runs, cheapest first so a formatting slip fails in seconds.
[doc("Everything CI runs")]
ci: fmt-check plugin-check crate-rules ci-job-parity workflow-lint clippy test doc msrv deny
    @echo ""
    @echo "✓ ci passed"

# The fast subset worth running before every commit.
pre-commit: fmt-check plugin-check crate-rules clippy test
    @echo ""
    @echo "✓ pre-commit passed"

# Install `just pre-commit` as the git pre-commit hook.
install-hooks:
    #!/usr/bin/env bash
    set -euo pipefail
    hook="$(git rev-parse --git-path hooks)/pre-commit"
    printf '#!/bin/sh\nexec just pre-commit\n' > "$hook"
    chmod +x "$hook"
    echo "✓ installed $hook"

# ── Individual checks (each runs in one CI job) ─────────────────────────────

# Formatting, check-only.
fmt-check:
    cargo xtask fmt-check

# Rewrite files to satisfy the formatter.
fmt:
    cargo fmt --all

# Pedantic clippy over every target and feature, warnings denied.
clippy:
    cargo xtask clippy

# The test suite, including the xtask checks' planted-violation tests.
test:
    cargo xtask test

# Rustdoc over private items, warnings denied.
doc:
    cargo xtask doc

# `jot` builds with the `rust-version` in Cargo.toml.
msrv:
    cargo xtask msrv

# Supply chain: advisories, licenses, bans, sources (cargo-deny).
deny:
    cargo xtask deny

# Marketplace, plugin, hooks and skill manifests are well-formed and agree.
plugin-check:
    cargo xtask plugin-check

# The crates keep the sans-io split: dependency direction and allowlist, the
# pure crates' clippy.toml disallow lists, package names.
crate-rules:
    cargo xtask crate-rules

# Every `just ci` recipe has a CI job, and every job gates the `CI` check.
ci-job-parity:
    cargo xtask ci-job-parity

# Workflows pin actions by SHA, hold read-only permissions, pass zizmor.
workflow-lint:
    cargo xtask workflow-lint

# ── Releasing (not checks: `just ci` does not run these) ────────────────────

# Set the release version in Cargo.toml, plugin.json and Cargo.lock at once.
bump version:
    cargo xtask bump {{version}}

# Print the release version.
version:
    cargo xtask version

# The release workflow's gate: a `v<version>` tag on a green commit on main.
# Reads GITHUB_REF, GITHUB_SHA and GITHUB_REPOSITORY; `--report-only` for a dry run.
release-gate *args:
    cargo xtask release-gate {{args}}
