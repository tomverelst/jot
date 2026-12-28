//! The conversation in a transcript as plain text, made to be searched.
//!
//! ```text
//! === user 2026-12-01T10:00:00.100Z ===
//! Fix the parser
//!
//! === assistant 2026-12-01T10:00:03.000Z ===
//! Reading the parser.
//! [tool] Read /work/a/src/parser.rs
//!
//! === conversation compacted 2026-12-01T10:01:00.000Z ===
//! ```
//!
//! A prompt is kept only when the transcript marks it as typed by the user:
//! `origin.kind` is `human`, or there is no `origin` and the text is a slash
//! command in the tags Claude Code wraps one in, which is how it writes the
//! commands it runs itself, such as `/clear`. Any other `user` line is left
//! out, whatever it holds. A slash command reads as it was typed, without the
//! tags; a typed prompt that holds such tags and more is kept whole.
//!
//! It holds what the user typed and what the assistant wrote in the main
//! conversation, and one line per tool call. Left out are tool results,
//! subagents' lines and reports, messages from other sessions, thinking,
//! images, and the text Claude Code writes itself; so are the parts of a tool
//! call that can be large or sensitive, such as a shell command or the new
//! content of a file.

use serde::Deserialize;
use serde_json::Value;

use crate::SystemSubtype;

/// The longest line of [`conversation_text`], in characters. A longer one
/// continues on the next line, so one search hit stays small.
pub const MAX_LINE_CHARS: usize = 2_000;

/// The first line of a text that does not go back to the conversation's
/// start.
const OLDER_LEFT_OUT: &str =
    "[The oldest part of this conversation is left out; only the newest part follows.]";

/// `origin.kind` of a message the user typed. Transcripts of Claude Code
/// 2.1.322 and later were seen to mark each one with it. A prompt without an
/// `origin`, as in an older transcript, is left out: nothing tells it from a
/// line the user did not type, such as another agent's message.
const HUMAN: &str = "human";

/// The model name on a message Claude Code made up itself, such as an API
/// error.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// The conversation in `transcript`, oldest first, as the module describes.
/// `None` when it holds none.
///
/// The text keeps the newest `max_bytes` bytes at most. When that leaves
/// something out, or `transcript` is itself only the tail of a longer one
/// (`is_tail`), a first line on top of that says so. Lines that cannot be
/// parsed are skipped.
#[must_use]
pub fn conversation_text(transcript: &str, is_tail: bool, max_bytes: usize) -> Option<String> {
    let mut older_left_out = is_tail;
    let mut left = max_bytes;
    let mut newest_first = Vec::new();
    // From the end, so that nothing older than what fits is parsed.
    for part in transcript.lines().rev().filter_map(Part::parse) {
        if let Some(rest) = left.checked_sub(part.size()) {
            left = rest;
            newest_first.push(part);
        } else {
            older_left_out = true;
            newest_first.extend(part.newest_within(left));
            break;
        }
    }
    if newest_first.is_empty() {
        return None;
    }

    let mut text = String::new();
    if older_left_out {
        text.push_str(OLDER_LEFT_OUT);
        text.push('\n');
    }
    let mut message_before = None;
    for part in newest_first.iter().rev() {
        // One response is often several lines; they share one heading.
        if part.message_id.is_none() || part.message_id != message_before {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&part.heading);
        }
        text.push_str(&part.body);
        message_before.clone_from(&part.message_id);
    }
    Some(text)
}

/// What one transcript line adds to the text.
struct Part {
    /// The API response it is part of, for an assistant's.
    message_id: Option<String>,
    /// Who or what, and when; ends in a newline.
    heading: String,
    /// Whole lines, each ending in a newline and at most
    /// [`MAX_LINE_CHARS`] long.
    body: String,
}

impl Part {
    /// The part `line` adds, or `None` when it adds nothing or cannot be
    /// parsed.
    fn parse(line: &str) -> Option<Self> {
        let line: Line = serde_json::from_str(line).ok()?;
        if line.is_sidechain == Some(true) {
            return None;
        }
        let (speaker, message_id, body) = match line.kind {
            LineKind::User => ("user", None, line.prompt()?),
            LineKind::Attachment => ("user", None, line.queued_prompt()?),
            LineKind::Assistant => {
                let message = line.message.as_ref()?;
                ("assistant", message.id.clone(), message.reply()?)
            }
            LineKind::System if line.subtype == Some(SystemSubtype::CompactBoundary) => {
                ("conversation compacted", None, String::new())
            }
            LineKind::System | LineKind::Other => return None,
        };
        let heading = match line.timestamp {
            Some(timestamp) => format!("=== {speaker} {timestamp} ===\n"),
            None => format!("=== {speaker} ===\n"),
        };
        Some(Self {
            message_id,
            heading,
            body,
        })
    }

    /// The most bytes it takes: the heading, the body and a blank line.
    fn size(&self) -> usize {
        self.heading.len() + self.body.len() + 1
    }

    /// The same part with only the newest lines of its body, so that it
    /// takes at most `max_bytes`; `None` when not one line fits.
    fn newest_within(self, max_bytes: usize) -> Option<Self> {
        let for_body = max_bytes.checked_sub(self.heading.len() + 1)?;
        let start = self.body.len().checked_sub(for_body)?;
        // From the byte before `start`, so that a line starting there stays.
        let line_start = self
            .body
            .bytes()
            .enumerate()
            .skip(start.saturating_sub(1))
            .find_map(|(at, byte)| (byte == b'\n').then_some(at + 1))?;
        let body = self.body.get(line_start..)?.to_owned();
        (!body.is_empty()).then_some(Self { body, ..self })
    }
}

/// One line of a transcript, as far as the conversation needs it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    #[serde(rename = "type")]
    kind: LineKind,
    timestamp: Option<String>,
    is_sidechain: Option<bool>,
    /// Whether Claude Code wrote it for the model, unseen by the user.
    is_meta: Option<bool>,
    is_compact_summary: Option<bool>,
    origin: Option<Value>,
    /// What a tool returned, on the line that holds its result.
    tool_use_result: Option<Value>,
    subtype: Option<SystemSubtype>,
    message: Option<Message>,
    attachment: Option<Attachment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum LineKind {
    User,
    Assistant,
    System,
    Attachment,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    content: Option<Content>,
}

/// An attachment. One of type `queued_command` holds a prompt the user typed
/// while the assistant was working.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attachment {
    #[serde(rename = "type")]
    kind: String,
    command_mode: Option<String>,
    is_meta: Option<bool>,
    origin: Option<Value>,
    prompt: Option<Content>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    ToolUse {
        name: String,
        #[serde(default)]
        input: Value,
    },
    /// Thinking, images, tool results and the rest.
    #[serde(other)]
    Other,
}

impl Line {
    /// What the user typed, on a `user` line.
    fn prompt(&self) -> Option<String> {
        let is_other = self.is_meta == Some(true)
            || self.is_compact_summary == Some(true)
            || self.tool_use_result.is_some();
        if is_other {
            return None;
        }
        let content = self.message.as_ref()?.content.as_ref()?;
        if is_from_user(self.origin.as_ref()) {
            return content.prompt();
        }
        match content {
            // Only the command: nothing marks the rest as typed.
            Content::Text(text) if self.origin.is_none() => {
                let mut body = String::new();
                push_lines(&mut body, &typed_command(text)?);
                (!body.is_empty()).then_some(body)
            }
            Content::Text(_) | Content::Blocks(_) => None,
        }
    }

    /// What the user typed while the assistant was working, on an
    /// `attachment` line.
    fn queued_prompt(&self) -> Option<String> {
        let attachment = self.attachment.as_ref()?;
        let is_prompt = attachment.kind == "queued_command"
            && attachment.command_mode.as_deref() == Some("prompt")
            && attachment.is_meta != Some(true)
            && self.is_meta != Some(true)
            && is_from_user(attachment.origin.as_ref());
        if !is_prompt {
            return None;
        }
        attachment.prompt.as_ref()?.prompt()
    }
}

/// Whether `origin` marks a message as typed by the user.
fn is_from_user(origin: Option<&Value>) -> bool {
    origin
        .and_then(|origin| origin.get("kind"))
        .is_some_and(|kind| kind == HUMAN)
}

impl Content {
    /// The lines of a prompt, or `None` when there is no typed text.
    fn prompt(&self) -> Option<String> {
        let mut body = String::new();
        match self {
            Self::Text(text) => push_prompt(&mut body, text),
            Self::Blocks(blocks) => {
                for block in blocks {
                    if let Block::Text { text } = block {
                        push_prompt(&mut body, text);
                    }
                }
            }
        }
        (!body.is_empty()).then_some(body)
    }
}

impl Message {
    /// The lines of an assistant's message: its text and one line per tool
    /// call. `None` when it holds neither, or Claude Code made it up.
    fn reply(&self) -> Option<String> {
        if self.model.as_deref() == Some(SYNTHETIC_MODEL) {
            return None;
        }
        let mut body = String::new();
        match self.content.as_ref()? {
            Content::Text(text) => push_lines(&mut body, text),
            Content::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        Block::Text { text } => push_lines(&mut body, text),
                        Block::ToolUse { name, input } => {
                            push_lines(&mut body, &tool_line(name, input));
                        }
                        Block::Other => {}
                    }
                }
            }
        }
        (!body.is_empty()).then_some(body)
    }
}

/// Add a prompt to `body`; one that is a slash command and nothing else as it
/// was typed.
fn push_prompt(body: &mut String, text: &str) {
    match typed_command(text) {
        Some(command) if is_only_a_command(text) => push_lines(body, &command),
        _ => push_lines(body, text),
    }
}

/// The tags Claude Code wraps a slash command in, each with its closing one.
const COMMAND_NAME: (&str, &str) = ("<command-name>", "</command-name>");
const COMMAND_MESSAGE: (&str, &str) = ("<command-message>", "</command-message>");
const COMMAND_ARGS: (&str, &str) = ("<command-args>", "</command-args>");

/// The slash command in the tags Claude Code wraps it in, as typed, when
/// `text` starts with one, whatever follows it.
fn typed_command(text: &str) -> Option<String> {
    let text = text.trim_start();
    if !text.starts_with(COMMAND_NAME.0) && !text.starts_with(COMMAND_MESSAGE.0) {
        return None;
    }
    let (_, name, _) = split_at_tag(text, COMMAND_NAME)?;
    let args = split_at_tag(text, COMMAND_ARGS).map_or("", |(_, args, _)| args);
    Some(format!("{name} {args}").trim_end().to_owned())
}

/// Whether `text` holds nothing but one slash command in its tags.
fn is_only_a_command(text: &str) -> bool {
    let mut rest = text.to_owned();
    // The arguments first: the user typed them, so they may hold a tag too.
    for tag in [COMMAND_ARGS, COMMAND_NAME, COMMAND_MESSAGE] {
        if let Some((before, _, after)) = split_at_tag(&rest, tag) {
            rest = format!("{before}{after}");
        }
    }
    rest.trim().is_empty()
}

/// What is before, inside and after the first such tag in `text`.
fn split_at_tag<'a>(
    text: &'a str,
    (open, close): (&str, &str),
) -> Option<(&'a str, &'a str, &'a str)> {
    let (before, rest) = text.split_once(open)?;
    let (inside, after) = rest.split_once(close)?;
    Some((before, inside, after))
}

/// A tool call on one line: the tool's name and, for the tools below, the
/// input that says what it was about. A shell command, the text of an edit
/// and the inputs of any other tool are left out.
fn tool_line(name: &str, input: &Value) -> String {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let about = match name {
        "Read" | "Edit" | "Write" => field("file_path").map(str::to_owned),
        "Grep" | "Glob" => field("pattern").map(|pattern| match field("path") {
            Some(path) => format!("{pattern} in {path}"),
            None => pattern.to_owned(),
        }),
        "Bash" | "Agent" => field("description").map(str::to_owned),
        _ => None,
    };
    let line = match about {
        Some(about) => format!("[tool] {name} {about}"),
        None => format!("[tool] {name}"),
    };
    line.replace(['\r', '\n'], " ")
}

/// Add `text` to `body`, trimmed, in lines of at most [`MAX_LINE_CHARS`]
/// characters. Control characters go: `grep` takes a file with a NUL in it
/// for a binary one and hides its matches.
fn push_lines(body: &mut String, text: &str) {
    for line in text.trim().lines() {
        let mut chars_on_line = 0;
        for char in line.chars().filter(|&c| c == '\t' || !c.is_control()) {
            if chars_on_line == MAX_LINE_CHARS {
                body.push('\n');
                chars_on_line = 0;
            }
            body.push(char);
            chars_on_line += 1;
        }
        body.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A hand-written session: see the tests of the crate root.
    const SESSION: &str = include_str!("../tests/fixtures/session.jsonl");

    /// More than any text here takes.
    const NO_LIMIT: usize = 1 << 20;
    const TIME: &str = "2026-12-01T10:00:00.000Z";
    /// What must never reach the text.
    const SECRET: &str = "left-out-text";

    /// The text of a whole transcript made of `lines`.
    fn text_of(lines: &[Value]) -> Option<String> {
        conversation_text(&jsonl(lines), false, NO_LIMIT)
    }

    fn jsonl(lines: &[Value]) -> String {
        let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
        lines.join("\n")
    }

    fn user(content: impl Into<Value>) -> Value {
        json!({"type": "user", "timestamp": TIME, "origin": {"kind": "human"}, "message": {"role": "user", "content": content.into()}})
    }

    /// A `user` line without an `origin`.
    fn unmarked(content: impl Into<Value>) -> Value {
        let mut line = user(content);
        line.as_object_mut().unwrap().remove("origin");
        line
    }

    fn assistant(id: &str, content: impl Into<Value>) -> Value {
        json!({"type": "assistant", "timestamp": TIME, "message": {"id": id, "content": content.into()}})
    }

    fn tool_use(name: &str, input: &Value) -> Value {
        json!([{"type": "tool_use", "id": "toolu_1", "name": name, "input": input}])
    }

    /// `line` with one more top-level field.
    fn with(mut line: Value, field: &str, value: impl Into<Value>) -> Value {
        line[field] = value.into();
        line
    }

    fn queued(origin: &str, prompt: &str) -> Value {
        json!({"type": "attachment", "timestamp": TIME, "attachment": {
            "type": "queued_command", "commandMode": "prompt", "origin": {"kind": origin}, "prompt": prompt}})
    }

    #[test]
    fn a_session_reads_as_prompts_replies_tool_names_and_compactions() {
        assert_eq!(
            conversation_text(SESSION, false, NO_LIMIT).unwrap(),
            "=== user 2026-12-01T10:00:00.100Z ===\n\
             Fix the parser\n\
             \n\
             === assistant 2026-12-01T10:00:03.000Z ===\n\
             Reading the parser.\n\
             [tool] Read /work/a/src/parser.rs\n\
             \n\
             === assistant 2026-12-01T10:00:05.000Z ===\n\
             The parser is fixed.\n\
             \n\
             === conversation compacted 2026-12-01T10:01:00.000Z ===\n\
             \n\
             === user 2026-12-01T10:02:00.000Z ===\n\
             Now add a test\n\
             \n\
             === assistant 2026-12-01T10:02:03.000Z ===\n\
             Added the test.\n",
            "no tool result, compact summary, thinking or API error"
        );
    }

    #[test]
    fn a_tool_call_is_its_name_and_one_input() {
        let cases = [
            ("Read", json!({"file_path": "/a.rs"}), "Read /a.rs"),
            (
                "Edit",
                json!({"file_path": "/a.rs", "old_string": SECRET, "new_string": SECRET}),
                "Edit /a.rs",
            ),
            (
                "Write",
                json!({"file_path": "/a.rs", "content": SECRET}),
                "Write /a.rs",
            ),
            (
                "Grep",
                json!({"pattern": "fn a", "path": "/src"}),
                "Grep fn a in /src",
            ),
            ("Glob", json!({"pattern": "*.rs"}), "Glob *.rs"),
            (
                "Bash",
                json!({"command": SECRET, "description": "Run\nthe tests"}),
                "Bash Run the tests",
            ),
            ("Bash", json!({"command": SECRET}), "Bash"),
            (
                "Agent",
                json!({"description": "Review it", "prompt": SECRET}),
                "Agent Review it",
            ),
            ("WebFetch", json!({"url": SECRET}), "WebFetch"),
        ];
        for (name, input, line) in cases {
            assert_eq!(
                text_of(&[assistant("msg_1", tool_use(name, &input))]).unwrap(),
                format!("=== assistant {TIME} ===\n[tool] {line}\n")
            );
        }
    }

    #[test]
    fn lines_the_user_did_not_type_are_left_out() {
        let report = format!("<task-notification>{SECRET}</task-notification>");
        let left_out = [
            with(user(SECRET), "isMeta", true),
            with(user(SECRET), "isSidechain", true),
            with(user(SECRET), "isCompactSummary", true),
            with(user(SECRET), "origin", json!({"kind": "task-notification"})),
            with(user(SECRET), "origin", json!({"kind": "peer"})),
            unmarked(report),
            unmarked(format!(
                "<local-command-stdout>{SECRET}</local-command-stdout>"
            )),
            unmarked(format!("<bash-input>{SECRET}</bash-input>")),
            unmarked(format!("<bash-stdout>{SECRET}</bash-stdout>")),
            user(
                json!([{"type": "tool_result", "content": SECRET}, {"type": "image", "source": {}}]),
            ),
            with(assistant("msg_1", SECRET), "isSidechain", true),
            assistant("msg_1", json!([{"type": "thinking", "thinking": SECRET}])),
            json!({"type": "assistant", "message": {"model": SYNTHETIC_MODEL, "content": SECRET}}),
            json!({"type": "system", "subtype": "local_command", "content": SECRET}),
            queued("peer", SECRET),
            queued("task-notification", SECRET),
        ];
        for line in left_out {
            assert_eq!(text_of(std::slice::from_ref(&line)), None, "{line}");
        }
    }

    #[test]
    fn a_line_without_the_mark_of_a_typed_prompt_is_left_out() {
        let texts = [
            SECRET.to_owned(),
            format!("<teammate-message teammate_id=\"lead\">{SECRET}</teammate-message>"),
            format!("<system-reminder>{SECRET}</system-reminder>"),
            format!("Notice: <task-notification>{SECRET}</task-notification>"),
        ];
        for text in texts {
            assert_eq!(text_of(&[unmarked(text.clone())]), None, "{text}");
            let blocks = json!([{"type": "text", "text": text}]);
            assert_eq!(text_of(&[unmarked(blocks)]), None, "{text}");
        }
        assert_eq!(
            text_of(&[with(
                user(SECRET),
                "toolUseResult",
                json!({"stdout": SECRET})
            )]),
            None,
            "a tool result, whatever its origin"
        );
    }

    #[test]
    fn a_prompt_that_mentions_a_tag_is_kept() {
        for prompt in [
            "Why does <system-reminder> show up here?",
            "<teammate-message> is what I mean",
            "<task-notification>pasted</task-notification>",
        ] {
            assert_eq!(
                text_of(&[user(prompt)]).unwrap(),
                format!("=== user {TIME} ===\n{prompt}\n")
            );
        }
    }

    #[test]
    fn a_prompt_typed_while_the_assistant_works_is_kept() {
        assert_eq!(
            text_of(&[queued(HUMAN, "Also the docs")]).unwrap(),
            format!("=== user {TIME} ===\nAlso the docs\n")
        );
    }

    #[test]
    fn a_slash_command_reads_as_typed() {
        for (wrapped, typed) in [
            (
                "<command-message>jot</command-message>\n<command-name>/jot</command-name>\n\
                 <command-args>light</command-args>",
                "/jot light",
            ),
            (
                "<command-name>/clear</command-name>\n<command-message>clear</command-message>\n\
                 <command-args></command-args>",
                "/clear",
            ),
        ] {
            for line in [user(wrapped), unmarked(wrapped)] {
                assert_eq!(
                    text_of(&[line]).unwrap(),
                    format!("=== user {TIME} ===\n{typed}\n")
                );
            }
        }
    }

    #[test]
    fn a_prompt_that_starts_with_a_command_in_its_tags_is_kept_whole() {
        for prompt in [
            "<command-name>/jot</command-name> shows up here, why?",
            "<command-name>/jot</command-name>\n<command-args>light</command-args>\nWhat is this?",
            "<command-message>jot</command-message> and <command-name>/jot</command-name>",
            "<command-name>/jot</command-name>\n<command-name>/clear</command-name>",
            // Arguments that hold the closing tag themselves.
            "<command-name>/jot</command-name>\n<command-args>why </command-args> here?</command-args>",
        ] {
            let whole = format!("=== user {TIME} ===\n{prompt}\n");
            let blocks = json!([{"type": "text", "text": prompt}]);
            for line in [user(prompt), user(blocks), queued(HUMAN, prompt)] {
                assert_eq!(text_of(&[line]).unwrap(), whole);
            }
        }
    }

    #[test]
    fn only_the_command_is_kept_of_a_line_not_marked_as_typed() {
        let text = format!("<command-name>/clear</command-name>\n{SECRET}");
        assert_eq!(
            text_of(&[unmarked(text)]).unwrap(),
            format!("=== user {TIME} ===\n/clear\n")
        );
    }

    #[test]
    fn the_lines_of_one_response_share_a_heading() {
        let text = text_of(&[
            assistant("msg_1", "One."),
            assistant("msg_1", "Two."),
            assistant("msg_2", "Three."),
        ]);
        let heading = format!("=== assistant {TIME} ===\n");
        assert_eq!(
            text.unwrap(),
            format!("{heading}One.\nTwo.\n\n{heading}Three.\n")
        );
    }

    #[test]
    fn long_lines_wrap_between_characters() {
        // Two bytes each, so a cut by bytes would land inside one.
        let long = "é".repeat(MAX_LINE_CHARS + 1);
        let text = text_of(&[user(long)]).unwrap();
        let lengths: Vec<usize> = text.lines().skip(1).map(|l| l.chars().count()).collect();
        assert_eq!(lengths, [MAX_LINE_CHARS, 1]);
        let exact = text_of(&[user("é".repeat(MAX_LINE_CHARS))]).unwrap();
        assert_eq!(
            exact.lines().count(),
            2,
            "a line of the maximum stays whole"
        );
    }

    #[test]
    fn control_characters_are_dropped() {
        let text = text_of(&[user("a\u{0}b\tc\u{1b}[0m")]).unwrap();
        assert!(text.ends_with("\nab\tc[0m\n"), "{text:?}");
    }

    #[test]
    fn past_the_limit_the_newest_parts_stay_and_the_first_line_says_so() {
        let newest = format!("=== user {TIME} ===\nnewest\n");
        let transcript = jsonl(&[user("oldest"), user("newest")]);
        // The blank line before a heading counts too.
        let limit = newest.len() + 1;
        assert_eq!(
            conversation_text(&transcript, false, limit).unwrap(),
            format!("{OLDER_LEFT_OUT}\n\n{newest}")
        );
    }

    #[test]
    fn a_part_past_the_limit_keeps_its_newest_whole_lines() {
        let transcript = jsonl(&[user("first\nsecond\nthird")]);
        let heading = format!("=== user {TIME} ===\n");
        let kept = |limit| conversation_text(&transcript, false, limit);
        let cut_to = |lines: &str| Some(format!("{OLDER_LEFT_OUT}\n\n{heading}{lines}"));
        let room_for = |lines: &str| heading.len() + 1 + lines.len();
        assert_eq!(kept(room_for("second\nthird\n")), cut_to("second\nthird\n"));
        assert_eq!(kept(room_for("cond\nthird\n")), cut_to("third\n"));
        assert_eq!(kept(room_for("ird\n")), None, "not one whole line fits");
        assert_eq!(kept(0), None);
    }

    #[test]
    fn the_text_of_a_tail_says_older_text_is_left_out() {
        let text = conversation_text(&jsonl(&[user("hi")]), true, NO_LIMIT).unwrap();
        assert!(text.starts_with(OLDER_LEFT_OUT), "{text}");
    }

    #[test]
    fn unparseable_and_unknown_lines_are_skipped() {
        let transcript = format!(
            "{{\"type\":\"us\nnot json\n{}\n{}",
            json!({"type": "from-the-future", "message": "text"}),
            user("hi")
        );
        assert_eq!(
            conversation_text(&transcript, false, NO_LIMIT),
            text_of(&[user("hi")])
        );
        assert_eq!(conversation_text("", false, NO_LIMIT), None);
    }
}
