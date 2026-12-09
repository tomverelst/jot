//! `jot ls`, `jot show <id>` and `jot drop <id>`: what each returns or
//! changes, given what the caller read from the store.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::brief::{Brief, BriefId, is_expired};
use crate::record::{Effect, Key, Snapshot};

/// What `jot ls` returns: the briefs written in one folder, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The folder listed.
    pub worktree: PathBuf,
    /// When the listing was taken, in seconds since the Unix epoch. Ages are
    /// relative to it, so showing a listing needs no clock.
    pub listed_at: u64,
    /// The folder's unexpired briefs, newest first.
    pub briefs: Vec<ListedBrief>,
}

/// One brief in a [`Listing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedBrief {
    /// The brief.
    pub brief: Brief,
    /// Whether some Claude process loads it on its next `/clear`.
    pub waiting: bool,
}

/// `jot ls`: the unexpired briefs written in `worktree` (as the caller
/// resolved it), newest first, each marked when an unexpired pointer waits on
/// it. A corrupt record never hides the others.
#[must_use]
pub fn list(worktree: &Path, store: &Snapshot, now: u64) -> Listing {
    let waiting: Vec<&BriefId> = store
        .waiting
        .iter()
        .filter_map(|stored| stored.record.as_ref())
        .filter(|waiting| !is_expired(waiting.created, now))
        .map(|waiting| &waiting.id)
        .collect();
    let mut briefs: Vec<ListedBrief> = store
        .briefs
        .iter()
        .filter_map(|stored| stored.record.as_ref())
        .filter(|brief| brief.worktree == worktree && !is_expired(brief.created, now))
        .map(|brief| ListedBrief {
            waiting: waiting.contains(&&brief.id),
            brief: brief.clone(),
        })
        .collect();
    briefs.sort_by(|a, b| {
        b.brief
            .created
            .cmp(&a.brief.created)
            .then_with(|| a.brief.id.cmp(&b.brief.id))
    });
    Listing {
        worktree: worktree.to_owned(),
        listed_at: now,
        briefs,
    }
}

/// `jot show <id>`: the brief `found` under `id`, unless it is missing or
/// expired.
///
/// # Errors
///
/// When there is no such unexpired brief.
pub fn show(id: &BriefId, found: Option<Brief>, now: u64) -> Result<Brief> {
    match found.filter(|brief| !is_expired(brief.created, now)) {
        Some(brief) => Ok(brief),
        None => bail!(no_brief(id)),
    }
}

/// `jot drop <id>`: delete the brief, expired or not, if the store holds it.
///
/// # Errors
///
/// When the store holds no brief `id`.
pub fn discard(id: &BriefId, exists: bool) -> Result<Effect> {
    if !exists {
        bail!(no_brief(id));
    }
    Ok(Effect::Remove(Key::Brief(id.clone())))
}

fn no_brief(id: &BriefId) -> String {
    format!("no brief `{id}`; `jot ls` lists this folder's briefs")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brief::{EXPIRY, Waiting};
    use crate::level::Level;
    use crate::record::Stored;

    const NOW: u64 = 1_800_000_000;
    const PID: u32 = 4242;
    const WORKTREE: &str = "/work/a";
    const OTHER_WORKTREE: &str = "/work/b";
    const OLDER_ID: &str = "old123";
    const NEWER_ID: &str = "new123";
    const ELSEWHERE_ID: &str = "else12";
    const EXPIRED_ID: &str = "exp123";

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
    }

    fn brief(id_text: &str, worktree: &str, created: u64) -> Brief {
        Brief {
            id: id(id_text),
            worktree: PathBuf::from(worktree),
            pid: PID,
            session_id: "session-a".to_owned(),
            level: Level::Mid,
            created,
            text: "text".to_owned(),
        }
    }

    fn stored(brief: &Brief) -> Stored<Brief> {
        Stored {
            id: brief.id.clone(),
            record: Some(brief.clone()),
        }
    }

    fn waiting_on(id_text: &str, created: u64) -> Stored<Waiting> {
        Stored {
            id: PID,
            record: Some(Waiting {
                id: id(id_text),
                created,
            }),
        }
    }

    #[test]
    fn list_holds_only_this_worktrees_unexpired_briefs_newest_first() {
        let older = brief(OLDER_ID, WORKTREE, NOW);
        let newer = brief(NEWER_ID, WORKTREE, NOW + 10);
        let store = Snapshot {
            briefs: vec![
                stored(&older),
                Stored {
                    id: id("zzzzzz"),
                    record: None,
                },
                stored(&newer),
                stored(&brief(ELSEWHERE_ID, OTHER_WORKTREE, NOW)),
                stored(&brief(EXPIRED_ID, WORKTREE, NOW - EXPIRY.as_secs())),
            ],
            waiting: vec![
                waiting_on(OLDER_ID, NOW),
                waiting_on(NEWER_ID, NOW - EXPIRY.as_secs()),
            ],
            pending: Vec::new(),
        };
        assert_eq!(
            list(Path::new(WORKTREE), &store, NOW + 20),
            Listing {
                worktree: PathBuf::from(WORKTREE),
                listed_at: NOW + 20,
                briefs: vec![
                    ListedBrief {
                        brief: newer,
                        waiting: false,
                    },
                    ListedBrief {
                        brief: older,
                        waiting: true,
                    },
                ],
            },
            "a corrupt brief hides nothing; an expired pointer marks nothing"
        );
    }

    #[test]
    fn show_returns_an_unexpired_brief_only() {
        let saved = brief(OLDER_ID, WORKTREE, NOW);
        let older_id = id(OLDER_ID);
        let hour = 60 * 60;
        assert_eq!(
            show(&older_id, Some(saved.clone()), NOW + 47 * hour).unwrap(),
            saved
        );
        for found in [None, Some(saved)] {
            let err = show(&older_id, found, NOW + 48 * hour).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("no brief `{OLDER_ID}`; `jot ls` lists this folder's briefs")
            );
        }
    }

    #[test]
    fn discard_removes_a_brief_the_store_holds() {
        let older_id = id(OLDER_ID);
        assert_eq!(
            discard(&older_id, true).unwrap(),
            Effect::Remove(Key::Brief(older_id.clone()))
        );
        let err = discard(&older_id, false).unwrap_err();
        assert!(err.to_string().starts_with("no brief"), "{err}");
    }
}
