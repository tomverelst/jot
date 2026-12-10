//! How the `jot` binary shows what `jot_proto` returns.

use std::io::{self, Write};

use jot_proto::command::{ListedBrief, Listing};
use jot_proto::meter::ContextUse;

/// The legend `jot ls` adds when a brief in it is waiting.
const WAITING_LEGEND: &str = "* waiting: the next /clear in its Claude session loads it.";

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

/// From this percentage of the window on, the bar is red: compaction is near.
const METER_RED_FROM: u64 = 80;

const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const RED: &str = "\x1b[31m";
const RESET: &str = "\x1b[0m";

/// What `jot meter` shows before anything says how full the context is,
/// as in a fresh session: an empty bar, uncoloured.
const METER_PLACEHOLDER: &str = "░░░░░░░░░░ --";

/// `jot meter`: a coloured bar, the percentage of the window in use, and
/// the tokens in use out of the window, on one line; or the placeholder
/// when that is not known.
pub fn write_meter(out: &mut impl Write, context: Option<&ContextUse>) -> io::Result<()> {
    let Some(context) = context else {
        return writeln!(out, "{METER_PLACEHOLDER}");
    };
    let percent = context.percent();
    let colour = match percent {
        _ if percent >= METER_RED_FROM => RED,
        _ if percent >= METER_YELLOW_FROM => YELLOW,
        _ => GREEN,
    };
    let filled = context.filled(METER_CELLS);
    let bar: String = (0..METER_CELLS)
        .map(|cell| if cell < filled { '█' } else { '░' })
        .collect();
    writeln!(
        out,
        "{colour}{bar}{RESET} {percent}% {used}/{window}",
        used = tokens(context.tokens),
        window = tokens(context.window),
    )
}

/// A token count, short: `850`, `124k`, `1M`, `1.2M`.
fn tokens(count: u64) -> String {
    const THOUSAND: u64 = 1_000;
    const MILLION: u64 = 1_000_000;
    let rounded = |unit: u64| count.saturating_add(unit / 2) / unit;
    if count < THOUSAND {
        count.to_string()
    } else if rounded(THOUSAND) < THOUSAND {
        format!("{}k", rounded(THOUSAND))
    } else {
        let tenths = rounded(MILLION / 10);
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

    fn meter(tokens: u64, window: u64) -> String {
        let mut out = Vec::new();
        write_meter(&mut out, Some(&ContextUse { tokens, window })).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn meter_shows_bar_percent_and_tokens() {
        assert_eq!(
            meter(124_000, DEFAULT_CONTEXT_WINDOW),
            format!("{YELLOW}██████░░░░{RESET} 62% 124k/200k\n")
        );
    }

    #[test]
    fn meter_turns_yellow_then_red_as_the_window_fills() {
        let colour_at = |percent: u64| {
            let line = meter(
                percent * DEFAULT_CONTEXT_WINDOW / 100,
                DEFAULT_CONTEXT_WINDOW,
            );
            [GREEN, YELLOW, RED]
                .into_iter()
                .find(|colour| line.starts_with(colour))
                .unwrap()
        };
        assert_eq!(colour_at(0), GREEN);
        assert_eq!(colour_at(METER_YELLOW_FROM - 1), GREEN);
        assert_eq!(colour_at(METER_YELLOW_FROM), YELLOW);
        assert_eq!(colour_at(METER_RED_FROM - 1), YELLOW);
        assert_eq!(colour_at(METER_RED_FROM), RED);
        assert_eq!(colour_at(150), RED);
    }

    #[test]
    fn meter_of_an_empty_context_in_a_large_window() {
        assert_eq!(
            meter(0, 1_000_000),
            format!("{GREEN}░░░░░░░░░░{RESET} 0% 0/1M\n")
        );
    }

    #[test]
    fn meter_without_a_reading_is_the_placeholder() {
        let mut out = Vec::new();
        write_meter(&mut out, None).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "░░░░░░░░░░ --\n");
    }

    #[test]
    fn token_counts_are_short() {
        for (count, short) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1k"),
            (5_305, "5k"),
            (124_500, "125k"),
            (999_499, "999k"),
            (999_500, "1M"),
            (1_000_000, "1M"),
            (1_240_000, "1.2M"),
        ] {
            assert_eq!(tokens(count), short, "{count}");
        }
    }
}
