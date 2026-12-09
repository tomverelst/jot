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
├── Cargo.toml
├── src/
│   ├── main.rs          # binary: clap, calls `Jot`, prints the result
│   ├── cli.rs           # binary: the `jot ls` table
│   ├── lib.rs           # library crate `jot`
│   ├── jot.rs           # `Jot`: wires store, hook core and clock
│   ├── hook.rs          # sans-io core: event + state + time -> plan
│   ├── store.rs         # edge: ~/.claude/jot, keyed by worktree + claude pid
│   ├── brief.rs         # brief, turn, waiting, listing; summary, age, expiry
│   ├── clock.rs
│   ├── level.rs
│   ├── meter.rs
│   └── recall.rs        # transcript -> searchable text copy
├── tests/
│   ├── core_loop.rs     # the binary's stdin/stdout contract
│   ├── jot.rs           # the loop through the library
│   └── fixtures/        # captured hook payloads (JSON)
├── .claude-plugin/
│   └── marketplace.json # points at ./plugin
├── plugin/
│   ├── .claude-plugin/
│   │   └── plugin.json
│   ├── skills/
│   │   └── jot/SKILL.md
│   └── hooks/
│       └── hooks.json   # each event runs `jot hook`
├── README.md
├── LICENSE
├── xtask/
└── Justfile

```

The plugin is config only (skill and hook wiring).
All logic lives in the `jot` crate; the binary must be on `PATH`.

## Install

```sh
cargo install --git https://github.com/tomverelst/jot jot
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
- [x] Store: `~/.claude/jot`, keyed by worktree and Claude pid, 48h expiry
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
- [ ] Prebuilt binaries via `cargo-dist`
