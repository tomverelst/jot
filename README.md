# jot

Compress a long Claude Code session into a short handoff brief, `/clear`, and
carry on in a fresh session.

`/jot` asks Claude for a brief of the session: the goal, the current state, the
next steps and, at higher levels, the decisions, dead ends and paths a fresh
session needs. `jot` saves it. The next `/clear` in that Claude Code session
starts the fresh session with the brief already in its context.

Linux and macOS only.

## Install

`jot` is a Rust binary plus a Claude Code plugin. The plugin only wires the
`/jot` skill and the hooks; every hook runs `jot hook`, so the binary must be on
your `PATH`.

```sh
cargo install --git https://github.com/tomverelst/jot
claude plugin marketplace add tomverelst/jot
claude plugin install jot@jot
```

## Use

In Claude Code:

| Command | What it does |
|---|---|
| `/jot` | Write a `mid` brief |
| `/jot light` | Goal, current state, next step (up to 200 words) |
| `/jot mid` | Adds decisions, dead ends, paths, constraints, open questions (up to 500 words) |
| `/jot detailed` | Adds rationale, history, test results, risks, a step checklist (up to 1200 words) |
| `/jot keep the exact error` | A `mid` brief that also keeps what you name, verbatim and never trimmed |
| `/jot light keep the exact error` | The same at another level |
| `/jot drop` | Discard the waiting brief; the next `/clear` is a normal clear |
| `/jot load <id>` | Make an earlier brief the one the next `/clear` loads |

A typical round:

1. `/jot` (Claude checks the state of the work and writes the brief; jot
   reports `saved brief <id>`)
2. `/clear` (the fresh session starts with the brief; jot reports
   `loaded brief <id>`)

A brief is loaded once. To load it again, `/jot load <id>` and `/clear`.
`/jot drop` and `/jot load` are handled by jot alone, without a model turn.

From a shell:

| Command | What it does |
|---|---|
| `jot ls` | The briefs written in this folder, newest first; `*` marks one waiting for a `/clear` |
| `jot show <id>` | Print a brief |
| `jot drop <id>` | Delete a brief |

## Where briefs live

Briefs are kept in `~/.claude/jot` for 48 hours, then deleted. Each is tied to
the folder the session ran in and to the Claude Code process that wrote it, so
a `/clear` only loads a brief written in the same running Claude Code and folder. Set
`JOT_DIR` to keep them somewhere else.

## Development

See [CLAUDE.md](CLAUDE.md) for the checks (`just pre-commit`, `just ci`) and
[PLAN.md](PLAN.md) for what is planned.
