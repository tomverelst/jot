---
name: jot
description: Write a handoff brief of this session so the next /clear starts a fresh session from it. Levels light, mid (default) and detailed; any other words name what the brief must keep verbatim.
argument-hint: "[light|mid|detailed|drop|load <id>] [what to keep]"
disable-model-invocation: true
---

# jot

Write a handoff brief of this session.
When this turn ends, `jot` saves your final message as the brief, and the next `/clear` starts a fresh session with the brief as its only memory of this one.
The reader is another agent starting from zero: it has not seen this conversation, does not know what you tried, and cannot ask you anything.
Whatever is not in the brief is lost.

Arguments: $ARGUMENTS

## Level, limit and note

A `jot:` line in your context names the level, its word limit, and what the user asked to keep.
Follow it.
The limit counts every section except "Kept on request".

The limit is a ceiling, not a target.
Write the smallest brief that lets a fresh session continue, and stop as soon as it is complete.
Most briefs should end well under the limit; never pad one to get closer to it.

If there is no `jot:` line, the `jot` binary did not run, and the brief will not be saved.
Write it anyway: read the level from the first argument (`light`, `mid` or `detailed`; `mid` when it is none of these), treat the remaining arguments as what to keep, treat about a page as the limit, and end the brief with one line saying that `jot` is not on PATH, so the brief was not saved.

## Before writing

Check the real state instead of relying on what you remember from earlier in the session.
Use read-only commands only:

- `git status`, the current branch, and unpushed commits in every repo or worktree touched this session
- whether the last test, build or lint run passed, and whether anything changed since
- open PRs and issue keys that are still relevant
- subagents, workflows and background commands started this session, and whether each has finished

Do not commit, push, stop anything, or otherwise change the state of the work.
Record uncommitted changes in the brief instead.

## Subagents and background work

The fresh session cannot receive results from agents this session started, and cannot message them.
Anything they have not written to disk reaches it only through the brief.

- For one still running, record what it was asked to do, where it works (worktree path and branch), what it has left on disk, and that its result will not arrive.
  Say whether the next session should rerun it.
- For one that finished, carry its conclusions into the brief.
  Mark findings you did not verify yourself as the subagent's claim, not as fact.
- Never write a result for an agent that has not reported.

## Format

Output only the brief: no preamble before it and no remarks after it.
Start with a one-line title, then these sections, in this order.
Drop a section that has nothing to say instead of padding it.

```markdown
# <what the work is, in a few words>

## Core
## Kept on request
## <level sections>
```

### Core (every level)

Keep Core under 150 words at every level.
A session that reads only Core must still start in the right place, so Core stands on its own; depth goes in the level sections, not here.

- **Goal**: what the user is trying to achieve and what it is for, what done looks like, and the issue key or PR if there is one.
- **Current state**: what is finished, in progress, and not started.
  Say which parts are verified and how, and which are written but untested.
  Do not round partial work up to done.
- **Next steps**: the concrete things to do next, in order.
  The first must be specific enough to start on at once.
  A `light` brief may give only that one.

### Kept on request

Only when the user named something to keep.
Put here the thing they named, not their request: for `/jot keep the exact error`, the error itself.
Make it complete and exact, quoting errors, commands, values and wording verbatim, and never shorten this section to meet the limit.
If the note asks for something this conversation does not contain, say so in one line here instead of guessing or reconstructing it.
Secrets stay out even when the note asks for them: say where they live instead.

### `mid` adds

- **Decisions and why**: choices made in the session and the reason for each, especially those the user made or approved, so the next session does not reopen them without cause.
- **Ruled out**: approaches tried that failed and why, with the error or symptom where it helps, so they are not tried again.
- **Where things are**: absolute paths to the worktree and key files (with line numbers where useful), the branch, and the commands to build, test and run.
- **Constraints and preferences**: what the user said about how to do the work, what must not be touched, and what needs their confirmation first.
  Include pitfalls the next session would otherwise walk into.
- **Open questions**: what is undecided or waiting on the user, with your recommendation for each.

### `detailed` adds

Everything in `mid`, with more depth where it pays off, plus:

- **Rationale**: the reasoning behind the main design choices, including the alternatives weighed.
- **History**: only the turns in the session that explain the current state, such as a reverted approach or a changed requirement.
- **Test results**: the last run of each relevant check, as the exact command and its outcome, with failing test names and errors.
- **Risks**: what could still go wrong and how to notice it.
- **Checklist**: the remaining steps as a `- [ ]` list a fresh session can work through.

## Writing rules

- Write in full sentences.
- Use absolute paths, exact branch names, exact commands and exact error messages.
  "The config file" means nothing to a reader who was not here.
- Define or replace any name you coined in this session.
  The reader has never seen it.
- Keep what you know apart from what you only suspect.
  A guess written as a fact will be built on.
- Leave out the story of the session (outside a `detailed` History).
  The reader needs the state and the reasons, not the order things happened in.
- Leave out what the fresh session gets anyway: CLAUDE.md and the project's other instruction files, memory, your standing instructions, the tool descriptions, and the git status and environment shown at session start.
  The state you checked under "Before writing" still belongs in the brief: what it means for the work, such as which uncommitted changes are unfinished and which other worktrees and branches hold work.
  Mention them only where the brief depends on one, as in "follow the commit rules in CLAUDE.md".
- Do not paste large file contents or diffs.
  Point to the file or commit.
- Never include secrets, tokens or credentials.
  Say where they live.

Before you output it, reread the brief once as the fresh session would: could you start the first next step with this alone?
Fix whatever is missing, cut whatever it would not need, and check that Core stays under 150 words and the whole brief within the limit.
