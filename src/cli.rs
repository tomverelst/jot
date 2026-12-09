//! How the `jot` binary shows what `jot_proto` returns.

use std::io::{self, Write};

use jot_proto::command::{ListedBrief, Listing};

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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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
}
