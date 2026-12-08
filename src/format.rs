//! How `jot` shows things to people: the `jot ls` listing, a brief's summary
//! line, and short ages.

use std::fmt;
use std::path::PathBuf;

use crate::brief::Brief;

/// The longest summary `jot ls` prints per brief, in characters.
pub(crate) const SUMMARY_CHARS: usize = 60;

/// The legend `jot ls` adds when a brief in it is waiting.
const WAITING_LEGEND: &str = "* waiting: the next /clear in its Claude session loads it.";

/// What `jot ls` prints: the briefs written in one folder, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The folder listed.
    pub worktree: PathBuf,
    /// When it was listed, in seconds since the Unix epoch; ages count from
    /// here.
    pub now: u64,
    /// The folder's unexpired briefs, newest first.
    pub briefs: Vec<Listed>,
}

/// One brief in a [`Listing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The brief.
    pub brief: Brief,
    /// Whether some Claude process loads it on its next `/clear`.
    pub waiting: bool,
}

impl fmt::Display for Listing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.briefs.is_empty() {
            return writeln!(f, "No briefs for {}.", self.worktree.display());
        }
        for Listed { brief, waiting } in &self.briefs {
            writeln!(
                f,
                "{mark} {id}  {age:>4}  {level:<8}  {summary}",
                mark = if *waiting { "*" } else { " " },
                id = brief.id,
                age = age(brief.created, self.now),
                level = brief.level,
                summary = summary(&brief.text),
            )?;
        }
        if self.briefs.iter().any(|listed| listed.waiting) {
            writeln!(f, "\n{WAITING_LEGEND}")?;
        }
        Ok(())
    }
}

/// The first line with words in it, without Markdown heading or emphasis
/// marks, cut to [`SUMMARY_CHARS`].
pub(crate) fn summary(text: &str) -> String {
    let line = text
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches('#')
                .trim()
                .trim_matches('*')
                .trim()
        })
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.chars().count() <= SUMMARY_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(SUMMARY_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Short age for messages and `jot ls`: `<1m`, `42m`, `5h`, `2d`.
pub(crate) fn age(created: u64, now: u64) -> String {
    let secs = now.saturating_sub(created);
    match secs {
        0..60 => "<1m".to_owned(),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        _ => format!("{}d", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::level::Level;

    const NOW: u64 = 1_800_000_000;
    const WORKTREE: &str = "/work/a";
    const BRIEF_ID: &str = "abc123";

    fn listing(waiting: bool) -> Listing {
        Listing {
            worktree: PathBuf::from(WORKTREE),
            now: NOW,
            briefs: vec![Listed {
                brief: Brief {
                    id: BRIEF_ID.to_owned(),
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

    #[test]
    fn ls_line_shows_id_age_level_and_summary() {
        assert_eq!(
            listing(false).to_string(),
            format!("  {BRIEF_ID}   <1m  light     Fix the parser\n")
        );
    }

    #[test]
    fn ls_shows_the_waiting_legend_only_when_a_brief_waits() {
        let text = listing(true).to_string();
        assert!(text.starts_with(&format!("* {BRIEF_ID}")), "{text}");
        assert!(text.ends_with(&format!("\n\n{WAITING_LEGEND}\n")), "{text}");
        assert!(!listing(false).to_string().contains(WAITING_LEGEND));
    }

    #[test]
    fn empty_listing_names_the_folder() {
        let empty = Listing {
            worktree: Path::new(WORKTREE).to_owned(),
            now: NOW,
            briefs: Vec::new(),
        };
        assert_eq!(empty.to_string(), format!("No briefs for {WORKTREE}.\n"));
    }

    #[test]
    fn summary_is_the_first_line_with_words() {
        assert_eq!(summary("\n## Goal\nFix it"), "Goal");
        assert_eq!(summary("**Core**"), "Core");
        assert_eq!(summary(""), "");
        let long = "word ".repeat(30);
        let cut = summary(&long);
        assert_eq!(cut.chars().count(), SUMMARY_CHARS);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn ages_are_short() {
        assert_eq!(age(NOW, NOW + 59), "<1m");
        assert_eq!(age(NOW, NOW + 42 * 60), "42m");
        assert_eq!(age(NOW, NOW + 5 * 3_600), "5h");
        assert_eq!(age(NOW, NOW + 2 * 86_400), "2d");
        assert_eq!(
            age(NOW, NOW - 10),
            "<1m",
            "a clock step back is not negative"
        );
    }
}
