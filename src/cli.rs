//! How the `jot` binary shows what `jot_proto` returns.

use std::io::{self, Write};

use jot_proto::command::{ListedBrief, Listing};
use jot_proto::meter::ContextUse;

/// The legend `jot ls` adds when a brief in it is waiting.
const WAITING_LEGEND: &str =
    "* waiting: the next /clear in the Claude Code that set it loads it, if that one still runs.";

/// `jot ls`: one line per brief (a `*` when it is waiting, id, age, level,
/// summary) and the legend when one waits, or a line saying there are none.
pub fn write_listing(out: &mut impl Write, listing: &Listing) -> io::Result<()> {
    if listing.briefs.is_empty() {
        return writeln!(out, "No briefs for {}.", listing.worktree.display());
    }
    for ListedBrief { brief, waiting } in &listing.briefs {
        writeln!(
            out,
            "{mark} {id}  {age:>4}  {level:<8}  {summary}",
            mark = if *waiting { "*" } else { " " },
            id = brief.id,
            age = brief.age(listing.listed_at),
            level = brief.level,
            summary = brief.summary(),
        )?;
    }
    if listing.briefs.iter().any(|listed| listed.waiting) {
        writeln!(out, "\n{WAITING_LEGEND}")?;
    }
    Ok(())
}

/// Cells in the `jot meter` bar.
const METER_CELLS: u64 = 10;

/// From this percentage of the window on, the bar is yellow: a good time
/// for `/jot`.
const METER_YELLOW_FROM: u64 = 50;

/// From this percentage of the window on, the bar is red and the line ends
/// in [`METER_NEARLY_FULL`]: compaction is near.
const METER_RED_FROM: u64 = 80;

/// The words that end the `jot meter` line from [`METER_RED_FROM`] on, with
/// or without colour, so the warning does not rest on colour alone. Words,
/// not a sign such as `!`: screen readers skip most punctuation by default.
const METER_NEARLY_FULL: &str = " nearly full";

const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const RED: &str = "\x1b[31m";
const RESET: &str = "\x1b[0m";

/// What `jot meter` shows before anything says how full the context is,
/// as in a fresh session: an empty bar, uncoloured.
const METER_PLACEHOLDER: &str = "░░░░░░░░░░ --";

/// Whether `jot meter` colours its bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colours {
    /// ANSI colour codes.
    Ansi,
    /// None, as `NO_COLOR` asks.
    Plain,
}

/// `jot meter`: a bar, coloured by how full it is unless `colours` is
/// [`Colours::Plain`], the percentage of the window in use, and the tokens
/// in use out of the window, on one line; or the placeholder when that is
/// not known.
pub fn write_meter(
    out: &mut impl Write,
    context: Option<&ContextUse>,
    colours: Colours,
) -> io::Result<()> {
    let Some(context) = context else {
        return writeln!(out, "{METER_PLACEHOLDER}");
    };
    let percent = context.percent();
    let (colour, reset) = match colours {
        Colours::Plain => ("", ""),
        Colours::Ansi if percent >= METER_RED_FROM => (RED, RESET),
        Colours::Ansi if percent >= METER_YELLOW_FROM => (YELLOW, RESET),
        Colours::Ansi => (GREEN, RESET),
    };
    let filled = context.filled(METER_CELLS);
    let bar: String = (0..METER_CELLS)
        .map(|cell| if cell < filled { '█' } else { '░' })
        .collect();
    let warning = if percent >= METER_RED_FROM {
        METER_NEARLY_FULL
    } else {
        ""
    };
    writeln!(
        out,
        "{colour}{bar}{reset} {percent}% {used}/{window}{warning}",
        used = tokens(context.tokens),
        window = tokens(context.window),
    )
}

/// A token count, short and rounded down like the percentage, so a context
/// short of the window never reads as the window: `850`, `124k`, `1M`,
/// `1.2M`.
fn tokens(count: u64) -> String {
    const THOUSAND: u64 = 1_000;
    const MILLION: u64 = 1_000_000;
    if count < THOUSAND {
        count.to_string()
    } else if count < MILLION {
        format!("{}k", count / THOUSAND)
    } else {
        let tenths = count / (MILLION / 10);
        match tenths % 10 {
            0 => format!("{}M", tenths / 10),
            tenth => format!("{}.{tenth}M", tenths / 10),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jot_proto::meter::DEFAULT_CONTEXT_WINDOW;
    use jot_proto::{Brief, Level};

    use super::*;

    const NOW: u64 = 1_800_000_000;
    const WORKTREE: &str = "/work/a";
    const BRIEF_ID: &str = "abc123";

    fn listing(waiting: bool) -> Listing {
        Listing {
            worktree: PathBuf::from(WORKTREE),
            listed_at: NOW,
            briefs: vec![ListedBrief {
                brief: Brief {
                    id: BRIEF_ID.parse().unwrap(),
                    worktree: PathBuf::from(WORKTREE),
                    pid: 7,
                    session_id: "session".to_owned(),
                    level: Level::Light,
                    created: NOW,
                    text: "# Fix the parser\nmore".to_owned(),
                },
                waiting,
            }],
            notice: None,
        }
    }

    fn render(listing: &Listing) -> String {
        let mut out = Vec::new();
        write_listing(&mut out, listing).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn ls_line_shows_id_age_level_and_summary() {
        assert_eq!(
            render(&listing(false)),
            format!("  {BRIEF_ID}   <1m  light     Fix the parser\n")
        );
    }

    #[test]
    fn ls_shows_the_waiting_legend_only_when_a_brief_waits() {
        let text = render(&listing(true));
        assert!(text.starts_with(&format!("* {BRIEF_ID}")), "{text}");
        assert!(text.ends_with(&format!("\n\n{WAITING_LEGEND}\n")), "{text}");
        assert!(!render(&listing(false)).contains(WAITING_LEGEND));
    }

    #[test]
    fn empty_listing_names_the_folder() {
        let empty = Listing {
            briefs: Vec::new(),
            ..listing(false)
        };
        assert_eq!(render(&empty), format!("No briefs for {WORKTREE}.\n"));
    }

    /// Mid-session: 124k of the default window, 62%.
    const MID_SESSION: ContextUse = ContextUse {
        tokens: 124_000,
        window: DEFAULT_CONTEXT_WINDOW,
    };

    /// A 1M-token window.
    const ONE_MILLION_WINDOW: u64 = 1_000_000;

    /// A context half again as large as the window assumed.
    const OVERFLOWING_PERCENT: u64 = 150;

    #[test]
    fn meter_shows_bar_percent_and_tokens() {
        let mut out = Vec::new();
        write_meter(&mut out, Some(&MID_SESSION), Colours::Ansi).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{YELLOW}██████░░░░{RESET} 62% 124k/200k\n")
        );
    }

    #[test]
    fn meter_without_colours_has_no_escape_codes() {
        let mut out = Vec::new();
        write_meter(&mut out, Some(&MID_SESSION), Colours::Plain).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "██████░░░░ 62% 124k/200k\n"
        );
    }

    #[test]
    fn meter_turns_yellow_then_red_as_the_window_fills() {
        for (percent, colour) in [
            (0, GREEN),
            (METER_YELLOW_FROM - 1, GREEN),
            (METER_YELLOW_FROM, YELLOW),
            (METER_RED_FROM - 1, YELLOW),
            (METER_RED_FROM, RED),
            (OVERFLOWING_PERCENT, RED),
        ] {
            let context = ContextUse {
                tokens: percent * DEFAULT_CONTEXT_WINDOW / 100,
                window: DEFAULT_CONTEXT_WINDOW,
            };
            let mut out = Vec::new();
            write_meter(&mut out, Some(&context), Colours::Ansi).unwrap();
            let line = String::from_utf8(out).unwrap();
            assert!(line.starts_with(colour), "{percent}%: {line:?}");
        }
    }

    #[test]
    fn meter_says_nearly_full_from_the_red_threshold_with_or_without_colour() {
        let at = |percent: u64| ContextUse {
            tokens: percent * DEFAULT_CONTEXT_WINDOW / 100,
            window: DEFAULT_CONTEXT_WINDOW,
        };
        for colours in [Colours::Ansi, Colours::Plain] {
            for (percent, warned) in [
                (METER_RED_FROM - 1, false),
                (METER_RED_FROM, true),
                (OVERFLOWING_PERCENT, true),
            ] {
                let mut out = Vec::new();
                write_meter(&mut out, Some(&at(percent)), colours).unwrap();
                let line = String::from_utf8(out).unwrap();
                assert_eq!(
                    line.ends_with(&format!("{METER_NEARLY_FULL}\n")),
                    warned,
                    "{colours:?} at {percent}%: {line:?}"
                );
            }
        }
        let mut out = Vec::new();
        write_meter(&mut out, Some(&at(METER_RED_FROM)), Colours::Plain).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "████████░░ 80% 160k/200k nearly full\n"
        );
    }

    #[test]
    fn meter_of_an_empty_context_in_a_large_window() {
        let empty = ContextUse {
            tokens: 0,
            window: ONE_MILLION_WINDOW,
        };
        let mut out = Vec::new();
        write_meter(&mut out, Some(&empty), Colours::Ansi).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{GREEN}░░░░░░░░░░{RESET} 0% 0/1M\n")
        );
    }

    #[test]
    fn meter_without_a_reading_is_the_uncoloured_placeholder() {
        for colours in [Colours::Ansi, Colours::Plain] {
            let mut out = Vec::new();
            write_meter(&mut out, None, colours).unwrap();
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!("{METER_PLACEHOLDER}\n")
            );
        }
    }

    #[test]
    fn meter_short_of_the_window_never_reads_as_the_window() {
        let nearly_full = ContextUse {
            tokens: DEFAULT_CONTEXT_WINDOW - 1,
            window: DEFAULT_CONTEXT_WINDOW,
        };
        let mut out = Vec::new();
        write_meter(&mut out, Some(&nearly_full), Colours::Plain).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("█████████░ 99% 199k/200k{METER_NEARLY_FULL}\n")
        );
    }

    #[test]
    fn token_counts_are_short() {
        for (count, short) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1k"),
            (5_305, "5k"),
            (124_999, "124k"),
            (999_999, "999k"),
            (1_000_000, "1M"),
            (1_299_999, "1.2M"),
        ] {
            assert_eq!(tokens(count), short, "{count}");
        }
    }
}
