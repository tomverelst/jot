# jot

Compress a long Claude Code session into a short handoff brief, `/clear`, and carry on in a fresh session.

`/jot` asks Claude for a brief of the session: the goal, the current state, the next steps and, at higher levels, the decisions, dead ends and paths a fresh session needs.
`jot` saves it.
The next `/clear` in that Claude Code session starts the fresh session with the brief already in its context.

Linux and macOS only.

## Install

`jot` is a Rust binary plus a Claude Code plugin.
The plugin only wires the `/jot` skill and the hooks; every hook runs `jot hook`, so the binary must be on your `PATH`.

Get the binary in one of two ways.

Download a release: each [GitHub Release](https://github.com/tomverelst/jot/releases) has a `tar.gz` per platform (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`), a `SHA256SUMS` file, and build provenance attestations.

```sh
target=aarch64-apple-darwin
base=https://github.com/tomverelst/jot/releases/latest/download
curl -fL --remote-name-all "$base/jot-$target.tar.gz" "$base/SHA256SUMS"
shasum -a 256 --check --ignore-missing SHA256SUMS                  # sha256sum on Linux
gh attestation verify "jot-$target.tar.gz" --repo tomverelst/jot   # optional
tar -xzf "jot-$target.tar.gz"
install "jot-$target/jot" ~/.local/bin/                            # any folder on your PATH
```

Or build it with Cargo, from `main` or, with `--tag v<version>`, at a release:

```sh
cargo install --locked --git https://github.com/tomverelst/jot jot
```

Then add the plugin:

```sh
claude plugin marketplace add tomverelst/jot
claude plugin install jot@jot
```

Then run this once, for the [status line](#status-line) and to let Claude search the [recall](#recall) without asking:

```sh
jot install
```

The binary and the plugin ship together, at the same version.
When they differ, the first hook in each session says which versions it found and which to update; it never blocks anything.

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

1. `/jot` (Claude checks the state of the work and writes the brief; jot reports `saved brief <id>`)
2. `/clear` (the fresh session starts with the brief; jot reports `loaded brief <id>`)

The fresh session is also told where a text copy of the previous conversation is, to search when the brief is not enough (see [Recall](#recall)).
A brief is loaded once.
To load it again, `/jot load <id>` and `/clear`.
`/jot drop` and `/jot load` are handled by jot alone, without a model turn.

From a shell:

| Command | What it does |
|---|---|
| `jot ls` | The briefs written in this folder, newest first; `*` marks one waiting for a `/clear` |
| `jot show <id>` | Print a brief |
| `jot drop <id>` | Delete a brief and its recall |
| `jot meter` | The status line: how full the context window is |
| `jot install` | Set `jot meter` as the status line and allow reading recalls; `--force` replaces someone else's status line |
| `jot uninstall` | Remove the `jot meter` status line and the rule for recalls |

## Recall

With each brief, `jot` saves a recall: a plain text copy of the conversation the brief was written from.
It holds your prompts, Claude's replies and one line per tool call: the tool's name with the file, search pattern or description it was given.
It leaves out tool output, shell commands, the text of edits, thinking, images and subagents' work.
A very long conversation keeps its newest 2 MiB of text, and the first line then says that older text is left out.
Only prompts that Claude Code marks as typed by you are copied, so messages from other agents, hooks and scripts stay out; a transcript from an older Claude Code, without those marks, gives a recall without your prompts.
When the copy cannot be made, the brief is saved all the same and `jot` says why.

Your prompts and Claude's replies are copied as they are, so a secret in one of them is in the recall too, as it is in Claude Code's own transcript.
The recall is readable by your user only, and goes when its brief does: on `/jot drop`, `jot drop <id>`, or when the brief expires.
A drop also removes what a `jot` killed while writing the recall left of it.
`jot` does not follow a `recall` folder that is a symlink: it then says so and saves briefs without recalls.

The recall is outside the session's folder, so Claude Code asks before it reads it, unless a permission rule allows that.
`jot install` adds that rule to `permissions.allow` in Claude Code's user settings: `Read(//<path to the store>/recall/**)`.
It allows Claude, in every session, to read and search what is in the recall folder, with its file tools and with shell commands that only read, such as `grep`; it allows no writing, and nothing outside that folder.
Run `jot install` again after you move the store (`JOT_DIR` or `CLAUDE_CONFIG_DIR`), and once after upgrading if you ran it with a `jot` that did not add the rule yet.
Without the rule recalls work too, but Claude Code asks for each read.

A store whose path contains `*`, `?`, a bracket, a brace or a backslash gets no rule, because the rule could then allow more than the recall folder.
`jot uninstall` removes the rule for the store as it is now.
A rule for another folder called `recall` is left and printed, as it may be from before the store moved or not `jot`'s at all; remove it by hand if you no longer need it.
An empty `permissions.allow` is left too, as `jot` cannot tell whether it was there before.

## Status line

`jot meter` shows how full the context window is, so you can see when to `/jot`:

```
██████░░░░ 62% 124k/200k
```

The bar is green, yellow from 50% and red from 80%, where compaction is near; set `NO_COLOR` to leave colour out.
Before the first response it shows `░░░░░░░░░░ --`.
To show it, run:

```sh
jot install
```

It sets `jot meter` as the status line in Claude Code's user settings, `$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json`, and creates that file when there is none.
A plugin cannot set the status line itself, so this is a separate step.
The command is `jot meter` from your `PATH`, as the plugin's hooks run `jot hook`, so an upgraded or moved binary keeps working.
Running it again changes nothing.
When the status line already runs something else, `jot install` leaves it, says so and exits with an error, but still adds the rule for recalls; `jot install --force` replaces the status line and prints the old value, so you can put it back.
`jot uninstall` removes the status line only when it is `jot meter`, and leaves anything else as it is.

Both keep every other setting in its order, but write the file back with two-space indentation, as Claude Code does, so other whitespace and number spellings such as `1e3` come out normalised.
An integer beyond 64 bits, or a decimal with more digits than a 64-bit float holds, is rounded.
An empty file counts as no settings; a file that is not valid JSON, whose `permissions` are not of the shape Claude Code expects, or that you made read-only, is left alone.
Claude Code also writes this file, as when you change a setting with `/config`, and a change it makes while `jot install` runs is lost, so run it while no Claude Code session is changing settings.
The new file replaces the old in one rename, keeping its permissions; a symlinked `settings.json` keeps its link and the file it points to is updated.

It reads the token counts Claude Code passes the status line, and the session's transcript when those are missing, as right after `/compact`.
After an automatic compaction it shows `--` until the next response.

## Accessibility

`jot meter` honours [`NO_COLOR`](https://no-color.org): when it is set and not empty, the line has no colour codes.
Nothing depends on colour alone: the bar and the percentage say how full the context is, and from 80% the line ends in the words `nearly full`, as in `████████░░ 80% 160k/200k nearly full`.
The warning is words rather than a sign such as `!`, because screen readers skip most punctuation by default.

## Where briefs live

Briefs are kept in `jot` inside Claude Code's configuration folder (`~/.claude/jot`, or `$CLAUDE_CONFIG_DIR/jot` when you set `CLAUDE_CONFIG_DIR`) and removed by the first `/jot`, `/clear` or `jot ls` after they turn 48 hours old.
A `/clear` only loads a brief written in the same running Claude Code: `jot` tells it apart by its pid and when it started, so a later Claude Code that gets the same pid loads nothing.
Upgrading from `jot` 0.1.0 drops a brief waiting at that moment (the next `/clear` is a normal clear); `/jot load <id>` makes it the waiting one again.
Recalls are in its `recall` folder, one `<id>.txt` per brief.
Briefs, recalls and `jot`'s other records are readable by your user only, and so are the folders `jot` creates for them.
Folders of records left open to others by an earlier `jot` are closed the next time it writes to them; the `jot` folder itself, or the one `JOT_DIR` names, keeps its mode when it already exists, as you may share it on purpose.
Each brief also records the folder it was written in, which `jot ls` lists by.
Set `JOT_DIR` to keep them somewhere else; it wins over both.

## Development

See [CLAUDE.md](CLAUDE.md) for the checks (`just pre-commit`, `just ci`) and [PLAN.md](PLAN.md) for what is planned.

## Releasing

1. On a branch, `just bump 0.2.0`: it sets the version in `Cargo.toml`, `plugin.json` and `Cargo.lock` together.
2. Open a pull request and merge it once `CI` is green.
3. Tag the merge commit on `main` and push the tag:

   ```sh
   git switch main && git pull
   git tag v0.2.0
   git push origin v0.2.0
   ```

The tag runs the [release workflow](.github/workflows/release.yml).
Its gate stops the release unless the tag matches both versions, the commit is on `main`, and `CI` passed on it.
It then runs cargo-deny again, builds the four archives, writes `SHA256SUMS`, attests the archives, and creates the GitHub Release with generated notes.
If the gate stops it, fix the cause and re-run the workflow; nothing polls.
Tag soon after the merge: the plugin updates from `main`, so until the release exists its users are told to install a binary that is not there yet.

To try the workflow without releasing, run it by hand from the Actions tab: the gate only reports, the archives are built, and nothing is attested or published.
