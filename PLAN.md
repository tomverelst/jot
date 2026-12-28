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
| `jot install` / `jot uninstall` | Add or remove `jot meter` in `statusLine` and the permission rule for recalls |
| `jot ls` | Briefs waiting for this folder |
| `jot show <id>` | Print a brief |
| `jot drop <id>` | Discard a brief and its recall |

## Repo layout

```
jot/
├── Cargo.toml                 # workspace, and the `jot` package
├── src/                       # `jot`: the driver and the binary
│   ├── main.rs                # composition root: store, clock, and the Claude pid and its start time from the environment; one command; print
│   ├── jot.rs                 # `Jot`, the driver: read every record, plan, apply, return the output
│   ├── clock.rs
│   ├── process.rs             # `ClaudeProcess`: the Claude pid and when it started (`/proc` on Linux, `proc_pidinfo` on macOS)
│   ├── tail.rs                # the last whole lines of a transcript
│   ├── meter.rs               # `jot meter`: read the status line input, and the transcript when needed
│   ├── install.rs             # `jot install` / `jot uninstall`: read and write Claude Code's settings
│   ├── cli.rs                 # the `jot ls` table and the `jot meter` line
│   └── lib.rs
├── tests/
│   ├── core_loop.rs           # the binary's stdin/stdout contract
│   ├── jot.rs                 # the loop through the driver, over a temporary store
│   ├── meter.rs               # `jot meter` through the binary
│   └── install.rs             # `jot install` / `jot uninstall` through the binary
├── crates/
│   ├── jot_claude_hooks/      # Claude Code's hook payloads and replies, and status line input, as serde types; knows nothing of jot
│   │   └── tests/fixtures/    # captured hook payloads, and status line input shaped as the docs show (JSON)
│   ├── jot_claude_transcript/ # Claude Code's session transcripts (JSONL) as serde types, and the conversation in one as text; knows nothing of jot
│   │   └── tests/fixtures/    # a hand-written transcript in the current format
│   ├── jot_proto/             # sans-io: every decision, from event or command to a plan of effects
│   └── jot_store/             # the file adapter: records under the store root, by kind and id
├── .claude-plugin/
│   └── marketplace.json       # points at ./plugin
├── plugin/
│   ├── .claude-plugin/
│   │   └── plugin.json
│   ├── skills/
│   │   └── jot/SKILL.md
│   └── hooks/
│       └── hooks.json         # each event runs `jot hook`
├── README.md
├── LICENSE
├── xtask/
└── Justfile
```

Dependencies point one way: `jot` uses `jot_claude_hooks`, `jot_proto` and `jot_store`, `jot_store` uses `jot_proto` for the record types, and `jot_proto` uses `jot_claude_hooks` and `jot_claude_transcript`.

The plugin is config only (skill and hook wiring).
All logic lives in the Rust crates; the `jot` binary must be on `PATH`.

### Sans-io

`jot_proto`, `jot_claude_hooks` and `jot_claude_transcript` do no I/O: no files, environment, processes, network, clock or terminal.
`jot_proto` takes what was read and the time as values, and returns a plan: the effects to apply and the output to print.
Only the root package and `jot_store` touch the outside world.
Each of the pure crates has a `clippy.toml` that disallows the I/O APIs, so a call to one fails `just clippy`.
`just crate-rules` checks the rest from `cargo metadata`: dependencies point one way, the pure crates use only `serde`, `serde_json` and `anyhow` from outside, no async runtime is in the graph, the disallow lists keep their entries, and package names start with `jot` and use underscores.
Clippy reads only the nearest `clippy.toml`, so those files repeat the root one's settings.
The code is blocking `std`; there is no async runtime.

## Install

Download a release archive (see README.md), or build it:

```sh
cargo install --locked --git https://github.com/tomverelst/jot jot
claude plugin marketplace add tomverelst/jot
claude plugin install jot@jot
jot install   # once: the meter, and reading recalls without a prompt
```

## v0.1: the core loop

- [x] Scaffold: Cargo crate, plugin folder, `marketplace.json`, xtask, Justfile, toolchain.toml, rustfmt, pedantic clippy
- [x] `/jot` skill: brief format (Core, Kept on request, level sections) and rules
- [x] `jot hook` on `UserPromptExpansion`: parse level and note, pass the size limit to the model
- [x] `jot hook` on `Stop`: save `last_assistant_message` as the brief
- [x] `jot hook` on `SessionStart` (`source: clear`): inject the brief as `additionalContext`
- [x] Store: `~/.claude/jot`, briefs keyed by id; pending turns, waiting pointers and version warnings keyed by Claude pid; a waiting pointer also holds the Claude process's start time, so a later process that gets the same pid does not load it; 48h expiry (see `crates/jot_proto/src/record.rs`)
- [x] Store root: `$JOT_DIR`, else `$CLAUDE_CONFIG_DIR/jot`, else `$HOME/.claude/jot`; the order is wired in `src/main.rs` as `jot_proto::dirs` candidates
- [x] `/jot drop` and `/jot load <id>` handled in the hook, no model turn
- [x] CLI: `jot ls`, `jot show <id>`, `jot drop <id>`

## v0.2: quality of life

- [x] `jot meter`: context size and bar in the status line
- [x] `jot install`: add `jot meter` to `statusLine` (a plugin cannot set it, see below)
- [x] Recall: text copy of the transcript plus a read-only permission, so the next session can grep it
- [ ] Pick up a waiting brief on a fresh `claude` start in the same folder

### `jot meter`

Claude Code runs a `statusLine` command with JSON on stdin, after each assistant message and after `/compact`.
`jot meter` reads `context_window.current_usage` from it: the input tokens of the newest API response (`input_tokens + cache_creation_input_tokens + cache_read_input_tokens`), against `context_window_size`.
That usage is `null` before the first response and `null` or zeros right after `/compact`; only then does `jot meter` read the last 256 KiB of `transcript_path`, from the first line that starts in them, and pass that to `jot_claude_transcript::latest_context_tokens`; a half-written last line is one the parser skips.
That takes the newest main-conversation `assistant` line with input tokens, or a newer `compact_boundary`'s `postTokens`, and skips subagent lines, synthetic API errors and lines it cannot parse.
A manual `/compact` boundary carries `postTokens`, but an automatic compaction's does not, so after an automatic compaction the meter shows `--` until the next response; that is intended, as the size is not known until then.
The window is 200k when the input gives none, as in releases before `context_window`; a 1M-token session past 200k then shows a full red bar over 100%.
One API response may span several `assistant` lines with the same `message.id`, each with the same `usage`, so usage is never summed across lines.

The line is a 10-cell bar, the percentage of the window and the tokens, e.g. `██████░░░░ 62% 124k/200k`; the bar, the percentage and the token count all round down, so they read full only at 100%.
The bar is green, yellow from 50% (time to `/jot`) and red from 80% (compaction is near).
With `NO_COLOR` set and not empty, the bar has no colour codes.
From 80% the line also ends in ` nearly full`, so the warning does not rest on colour alone; words rather than `!`, which screen readers skip by default.
When neither the input nor the transcript's tail gives a number, as in a fresh session or when a tool result larger than the tail follows the newest response, it prints `░░░░░░░░░░ --`.
On an error `jot meter` prints nothing to stdout, the reason to stderr (`claude --debug` shows it) and exits 0, so the status line goes blank instead of showing a backtrace.

### Recall

The `Stop` that saves a brief also writes `recall/<id>.txt`: the conversation as text, made by `jot_claude_transcript::conversation_text` from the last 64 MiB of `transcript_path`, keeping the newest 2 MiB.
What it holds, when it is written and when it goes are in `crates/jot_proto/src/record.rs` and `crates/jot_claude_transcript/src/conversation.rs`.
The transcript is read when the plan is applied, not on every `Stop`; a failure there costs only the recall, and the user is told.
The same goes for recalls that cannot be listed or deleted: no problem with a recall stops a brief from being saved, loaded, listed or dropped.
The `/clear` that loads the brief adds the recall's path to the context, ahead of the brief, because Claude Code shows only the start of a context over 10,000 characters.

The permission is a rule, `Read(//<resolved store>/recall/**)`, that `jot install` adds to `permissions.allow` in the user settings.
Without it a recall works, but every read prompts.
Claude Code documents such a rule for `Read`, `Grep` and `Glob`; that it also covers shell commands that only read (`grep`, `rg`, `cat`, `head`, `sed -n`) was checked by running Claude Code 2.1.358 against a scripted stand-in for the API, which matters because on macOS and Linux it searches through `Bash`.
The path must be written out in the command, not held in a shell variable, and the rule must hold the resolved path; the context added on `/clear` gives that path and says so.
A `PermissionRequest` hook was built first and dropped: it cannot cover `Bash` without judging a shell command's text.

### `jot install`

A plugin cannot set the status line: `plugin.json` has no `statusLine` field and drops unknown keys, plugins are not a settings source, and a plugin's own `settings.json` applies only `agent` and `subagentStatusLine` (the agent panel's rows), both deprecated.
So `jot install` writes `statusLine`, and the rule for recalls (see above), into the user settings, `$CLAUDE_CONFIG_DIR/settings.json`, else `$HOME/.claude/settings.json`, wired in `src/main.rs` as `jot_proto::dirs` candidates; never project settings, which are shared.
`jot_proto::install` decides from the file's text and `src/install.rs` reads and writes it through `jot_store::replace_file` (a temporary file created with the original's permissions and flushed to disk, then renamed over it, removed on an error; symlinks followed; the folder is flushed after the rename where the platform allows, and a failure there is ignored).
A settings file without its owner's write bit is refused rather than replaced.
The command is `jot meter` from `PATH`, the same contract as the hooks.
A status line counts as jot's when it is a `command` one whose words are `jot meter`, `jot` by name or by a path ending in `/jot`; other fields such as `padding` are kept.

| Settings | `jot install` | `jot uninstall` |
|---|---|---|
| No file, or an empty one | creates it with the meter | nothing |
| No `statusLine` (or `null`) | adds it last | nothing |
| `jot meter` already | nothing, no write | removes it |
| Someone else's | refuses; `--force` replaces it in place and prints the old value | leaves it, exit 0 |
| Not a JSON object | refuses, touches nothing | refuses, touches nothing |

The rule is independent of the status line, and one write covers both.
When one of the two is refused the other is still done; the exit code is then 1, as the command did not do all it was asked, with what was done on stdout and what was not on stderr.
`--force` concerns only the status line.

| `permissions.allow` | `jot install` | `jot uninstall` |
|---|---|---|
| Absent, or without the rule | adds it last, creating the keys | nothing |
| Has the rule | nothing, no write | removes it; an `allow` left empty stays, as nothing tells who made it |
| Has a rule for another `recall` folder | leaves it, prints it | leaves it, prints it |
| `permissions` not an object, or `allow` not an array | refuses, touches nothing | refuses, touches nothing |

The recall folder need not exist: its nearest existing parent is resolved and the rest is added as it is, so that `jot install` creates nothing outside the settings, also when it goes on to fail or `$JOT_DIR` is wrong.
`jot` makes the missing folders as plain ones, so the path stays right.
A path with a gitignore pattern character gets no rule: Claude Code's documentation does not say how to escape one.

The settings folder is never created: a missing one more likely means a wrong `$CLAUDE_CONFIG_DIR`.
There is no backup: only one key changes, a no-op writes nothing, and someone else's value is only dropped with `--force`, which prints it.
`serde_json`'s `preserve_order` keeps the other keys in place; it unifies across the workspace, which is harmless, as every record and hook type is a struct and nothing compares serialised maps.
Later idea: a plugin "mod" (`$.ui.status`, internal for now) could pin the meter without touching settings.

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
