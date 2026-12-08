# jot

Rust CLI (`src/`) plus a config-only Claude Code plugin (`plugin/`).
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
- Errors: `anyhow` everywhere, since no caller branches on the error type.
- The toolchain is pinned in `rust-toolchain.toml`; bump it in its own commit.

## Docs

- Markdown: one line per sentence, no hard wrapping.
