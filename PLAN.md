# jot

Compress a long Claude Code session into a short handoff brief, `/clear`, and carry on in a fresh session.

## Commands

In Claude Code:

| Command | What it does |
|---|---|
| `/jot` | Write a `mid` brief |
| `/jot light` | Goal, current state, next step |
| `/jot mid` | Adds constraints, decisions, state detail, pitfalls |
| `/jot detailed` | Adds rationale, history, test results, risks, a step checklist |
| `/jot keep the exact error` | `mid` brief that also keeps what you name, never trimmed |
| `/jot drop` | Discard the waiting brief; `/clear` is a normal clear again |
| `/jot load <id>` | Make a waiting brief the one the next `/clear` uses |

CLI:

| Command | What it does |
|---|---|
| `jot meter` | Status line: context size and bar |
| `jot hook` | Called by Claude Code hooks, not by hand |
| `jot install` / `jot uninstall` | Add or remove `jot meter` in `statusLine` |
| `jot ls` | Briefs waiting for this folder |
| `jot show <id>` | Print a brief |
| `jot drop <id>` | Discard a brief |

## Repo layout

```
jot/
├── Cargo.toml               # workspace, and the `jot` package
├── src/                     # `jot`: the driver and the binary
│   ├── main.rs              # composition root: store, clock and pid from the environment; one command; print
│   ├── jot.rs               # `Jot`, the driver: read every record, plan, apply, return the output
│   ├── clock.rs
│   ├── cli.rs               # the `jot ls` table
│   └── lib.rs
├── tests/
│   ├── core_loop.rs         # the binary's stdin/stdout contract
│   └── jot.rs               # the loop through the driver, over a temporary store
├── crates/
│   ├── jot_claude_hooks/    # Claude Code's hook payloads and replies as serde types; knows nothing of jot
│   │   └── tests/fixtures/  # captured hook payloads (JSON)
│   ├── jot_proto/           # sans-io: every decision, from event or command to a plan of effects
│   └── jot_store/           # the file adapter: records under the store root, by kind and id
├── .claude-plugin/
│   └── marketplace.json     # points at ./plugin
├── plugin/
│   ├── .claude-plugin/
│   │   └── plugin.json
│   ├── skills/
│   │   └── jot/SKILL.md
│   └── hooks/
│       └── hooks.json       # each event runs `jot hook`
├── README.md
├── LICENSE
├── xtask/
└── Justfile
```

Dependencies point one way: `jot` uses all three crates, `jot_store` uses `jot_proto` for the record types, and `jot_proto` uses `jot_claude_hooks`.
Planned: `jot_claude_transcript`, the transcript as typed values, for the v0.2 meter and recall.

The plugin is config only (skill and hook wiring).
All logic lives in the Rust crates; the `jot` binary must be on `PATH`.

### Sans-io

`jot_proto` and `jot_claude_hooks` do no I/O: no files, environment, processes, network, clock or terminal.
`jot_proto` takes what was read and the time as values, and returns a plan: the effects to apply and the output to print.
Only the root package and `jot_store` touch the outside world.
Each of the two pure crates has a `clippy.toml` that disallows the I/O APIs, so a call to one fails `just clippy`.
`just crate-rules` checks the rest from `cargo metadata`: dependencies point one way, the pure crates use only `serde`, `serde_json` and `anyhow` from outside, no async runtime is in the graph, the disallow lists keep their entries, and package names start with `jot` and use underscores.
Clippy reads only the nearest `clippy.toml`, so those files repeat the root one's settings.
The code is blocking `std`; there is no async runtime.

## Install

Download a release archive (see README.md), or build it:

```sh
cargo install --locked --git https://github.com/tomverelst/jot jot
claude plugin marketplace add tomverelst/jot
claude plugin install jot@jot
jot install   # optional, for the meter
```

## v0.1: the core loop

- [x] Scaffold: Cargo crate, plugin folder, `marketplace.json`, xtask, Justfile, toolchain.toml, rustfmt, pedantic clippy
- [x] `/jot` skill: brief format (Core, Kept on request, level sections) and rules
- [x] `jot hook` on `UserPromptExpansion`: parse level and note, pass the size limit to the model
- [x] `jot hook` on `Stop`: save `last_assistant_message` as the brief
- [x] `jot hook` on `SessionStart` (`source: clear`): inject the brief as `additionalContext`
- [x] Store: `~/.claude/jot`, briefs keyed by id; pending turns, waiting pointers and version warnings keyed by Claude pid; 48h expiry (see `crates/jot_proto/src/record.rs`)
- [x] Store root: `$JOT_DIR`, else `$CLAUDE_CONFIG_DIR/jot`, else `$HOME/.claude/jot`; the order is wired in `src/main.rs` as `jot_proto::dirs` candidates
- [x] `/jot drop` and `/jot load <id>` handled in the hook, no model turn
- [x] CLI: `jot ls`, `jot show <id>`, `jot drop <id>`

## v0.2: quality of life

- [ ] `jot meter`: context size and bar in the status line
- [ ] `jot install`: add `jot meter` to `statusLine` (check first whether a plugin can set it)
- [ ] Recall: text copy of the transcript plus a read-only permission, so the next session can grep it
- [ ] Pick up a waiting brief on a fresh `claude` start in the same folder

## Backlog

- [ ] Cache timer in `jot meter`
- [ ] Ask for a shorter brief when one comes back over the size limit
- [x] Prebuilt binaries: a hand-written, tag-driven release workflow (not `cargo-dist`), see below
- [x] `jot hook` warns once per session when the binary and the plugin versions differ

## Releases

`just bump <version>` sets the version in `Cargo.toml`, `plugin.json` and `Cargo.lock`; `just plugin-check` fails when they drift.
Pushing a `v<version>` tag on `main` runs `.github/workflows/release.yml`:

1. `gate`: `just release-gate` stops unless the tag matches Cargo.toml and `plugin.json`, the commit is on `main`, and the latest `CI` check run on it succeeded.
2. `deny`: cargo-deny again, for advisories published after CI.
3. `build`: `jot` for `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`, on native runners with the pinned toolchain, as `jot-<target>.tar.gz` (no version in the name, so `releases/latest/download/` links stay put).
4. `package`: `SHA256SUMS` over the archives.
5. `attest`: build provenance attestations for the archives.
6. `release`: the GitHub Release with the archives, `SHA256SUMS` and generated notes.

A manual dispatch is a dry run: the gate only reports, and nothing is attested or published.
Hand-written rather than `cargo-dist`: the gate, the second cargo-deny run, least privilege per job and the zizmor and pinning rules of `just workflow-lint` all fit a short workflow, where `cargo-dist` generates its own workflow and would need patching to keep them.
