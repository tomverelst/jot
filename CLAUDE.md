# jot

Rust CLI (`src/`, crates in `crates/`) plus a config-only Claude Code plugin (`plugin/`).
`jot_proto`, `jot_claude_hooks` and `jot_claude_transcript` are sans-io: their `clippy.toml` disallows I/O, so keep reading, writing and the clock in `src/` or `jot_store`.
`just crate-rules` checks the dependency direction between the crates; a new crate needs an entry in `xtask/src/crate_rules.rs`.
See PLAN.md.

## Before committing

Run `just pre-commit` (fmt, plugin manifests, clippy, tests).
Before pushing, run `just ci`: it runs every check CI runs.
`just install-hooks` installs `just pre-commit` as the git pre-commit hook.

## Checks

- Every check is a `cargo xtask <name>` subcommand in `xtask/`; the justfile calls them and each CI job runs one recipe.
  `just` lists them.
- A new check: add the xtask subcommand, a recipe, add it to `ci:`, and a job in `.github/workflows/ci.yml` listed in `ci-success`'s `needs:`.
  `just ci-job-parity` fails until all four are done.

## Lints

- Clippy `pedantic` plus restriction lints, all denied (`[workspace.lints]` in Cargo.toml).
  No `unwrap`/`expect`/`panic`/indexing outside tests.
- An exception is `#[expect(clippy::lint, reason = "...")]` at the site, never `#[allow]` and never a workspace-wide allow.
- Errors: `anyhow` by default.
  A typed error only where a caller matches on it or its message lists data: `jot_proto::InvalidId` (`BriefId` is a `FromStr` and a serde `try_from` type) and `jot_proto::dirs::NotFound` (lists the candidates it tried).
- The toolchain is pinned in `rust-toolchain.toml`; bump it in its own commit.

## Docs

- Markdown: one line per sentence, no hard wrapping.
