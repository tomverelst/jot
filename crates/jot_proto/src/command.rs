//! `jot ls`, `jot show <id>` and `jot drop <id>`: what each returns or
//! changes, given what the caller read from the store.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::brief::{Brief, BriefId, is_expired};
use crate::recall;
use crate::record::{Effect, Records};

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
    /// What went wrong with the recalls, which leaves the listing whole.
    pub notice: Option<String>,
}

/// One brief in a [`Listing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedBrief {
    /// The brief.
    pub brief: Brief,
    /// Whether an unexpired waiting pointer points at it. The process that
    /// set the pointer may have exited, and a `/clear` loads it only in that
    /// process, so this does not promise that any `/clear` will.
    pub waiting: bool,
}

/// `jot ls`: the unexpired briefs written in `worktree` (as the caller
/// resolved it), newest first, each marked when an unexpired pointer waits on
/// it. A corrupt record never hides the others. Listing prunes, so this also
/// returns the removals to apply.
#[must_use]
pub fn list(worktree: &Path, records: &Records, now: u64) -> (Vec<Effect>, Listing) {
    let waiting: Vec<&BriefId> = records
        .waiting
        .iter()
        .filter_map(|stored| stored.record.as_ref().ok())
        .filter(|waiting| !is_expired(waiting.created, now))
        .map(|waiting| &waiting.id)
        .collect();
    let mut briefs: Vec<ListedBrief> = records
        .briefs
        .iter()
        .filter_map(|stored| stored.record.as_ref().ok())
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
    let listing = Listing {
        worktree: worktree.to_owned(),
        listed_at: now,
        briefs,
        notice: records.recalls_unread.as_deref().map(recall::not_listed),
    };
    (records.prune(now), listing)
}

/// `jot show <id>`: the brief, unless it is missing or expired.
///
/// # Errors
///
/// When `id` is not a brief id, or there is no such unexpired brief, or it
/// cannot be read.
pub fn show(id: &str, records: &Records, now: u64) -> Result<Brief> {
    let id: BriefId = id.parse()?;
    match records.brief(&id) {
        Some(Err(why)) => bail!("{why}"),
        Some(Ok(brief)) if !is_expired(brief.created, now) => Ok(brief.clone()),
        Some(Ok(_)) | None => bail!(no_brief(&id)),
    }
}

/// `jot drop <id>`: delete the brief, expired, corrupt or not, if the store
/// holds it, its recall and every live waiting pointer to it, as `/jot drop`
/// does.
///
/// # Errors
///
/// When `id` is not a brief id, or the store holds no brief `id`.
pub fn discard(id: &str, records: &Records, now: u64) -> Result<Vec<Effect>> {
    let id: BriefId = id.parse()?;
    if records.brief(&id).is_none() {
        bail!(no_brief(&id));
    }
    Ok(records.drop_brief(&id, now))
}

fn no_brief(id: &BriefId) -> String {
    format!("no brief `{id}`; `jot ls` lists this folder's briefs")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brief::{EXPIRY, StartTime, Waiting};
    use crate::level::Level;
    use crate::record::{Key, Stored};

    const NOW: u64 = 1_800_000_000;
    const PID: u32 = 4242;
    const OTHER_PID: u32 = 4343;
    const THIRD_PID: u32 = 4444;
    const EXPIRED_PID: u32 = 4545;
    const STARTED: StartTime = StartTime::new(1_700_000_000_000_000);
    const WORKTREE: &str = "/work/a";
    const OTHER_WORKTREE: &str = "/work/b";
    const OLDER_ID: &str = "old123";
    const NEWER_ID: &str = "new123";
    const ELSEWHERE_ID: &str = "else12";
    const EXPIRED_ID: &str = "exp123";
    const CORRUPT_ID: &str = "zzzzzz";
    const CORRUPT: &str = "parsing zzzzzz.json: EOF";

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

    /// Removes `pid`'s pointer if it still points at `OLDER_ID`.
    fn remove_if_points_at(pid: u32) -> Effect {
        Effect::RemoveWaitingIfPointsAt {
            pid,
            brief: id(OLDER_ID),
        }
    }

    fn stored(brief: &Brief) -> Stored<Brief> {
        Stored {
            id: brief.id.clone(),
            record: Ok(brief.clone()),
        }
    }

    fn waiting_on(id_text: &str, created: u64) -> Stored<Waiting> {
        Stored {
            id: PID,
            record: Ok(Waiting {
                id: id(id_text),
                process_started: STARTED,
                created,
            }),
        }
    }

    #[test]
    fn list_holds_only_this_worktrees_unexpired_briefs_newest_first() {
        let older = brief(OLDER_ID, WORKTREE, NOW);
        let newer = brief(NEWER_ID, WORKTREE, NOW + 10);
        let records = Records {
            briefs: vec![
                stored(&older),
                Stored {
                    id: id(CORRUPT_ID),
                    record: Err(CORRUPT.to_owned()),
                },
                stored(&newer),
                stored(&brief(ELSEWHERE_ID, OTHER_WORKTREE, NOW)),
                stored(&brief(EXPIRED_ID, WORKTREE, NOW - EXPIRY.as_secs())),
            ],
            waiting: vec![
                waiting_on(OLDER_ID, NOW),
                Stored {
                    id: OTHER_PID,
                    ..waiting_on(NEWER_ID, NOW - EXPIRY.as_secs())
                },
            ],
            ..Records::default()
        };
        let (effects, listing) = list(Path::new(WORKTREE), &records, NOW + 20);
        assert_eq!(
            effects,
            [
                Effect::Remove(Key::Brief(id(CORRUPT_ID))),
                Effect::Remove(Key::Brief(id(EXPIRED_ID))),
                Effect::Remove(Key::Waiting(OTHER_PID)),
            ],
            "listing prunes"
        );
        assert_eq!(
            listing,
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
                notice: None,
            },
            "a corrupt brief hides nothing; an expired pointer marks nothing"
        );
    }

    #[test]
    fn show_returns_an_unexpired_brief_only() {
        let saved = brief(OLDER_ID, WORKTREE, NOW);
        let records = Records {
            briefs: vec![
                stored(&saved),
                Stored {
                    id: id(CORRUPT_ID),
                    record: Err(CORRUPT.to_owned()),
                },
            ],
            ..Records::default()
        };
        let hour = 60 * 60;
        assert_eq!(show(OLDER_ID, &records, NOW + 47 * hour).unwrap(), saved);
        for (id, now) in [(OLDER_ID, NOW + 48 * hour), (NEWER_ID, NOW)] {
            assert_eq!(
                show(id, &records, now).unwrap_err().to_string(),
                format!("no brief `{id}`; `jot ls` lists this folder's briefs")
            );
        }
        assert_eq!(
            show(CORRUPT_ID, &records, NOW).unwrap_err().to_string(),
            CORRUPT
        );
        assert_eq!(
            show("../etc", &records, NOW).unwrap_err().to_string(),
            "`../etc` is not a brief id; `jot ls` lists them"
        );
    }

    #[test]
    fn discard_removes_a_brief_the_store_holds_even_expired_or_corrupt() {
        let records = Records {
            briefs: vec![
                stored(&brief(EXPIRED_ID, WORKTREE, NOW - EXPIRY.as_secs())),
                Stored {
                    id: id(CORRUPT_ID),
                    record: Err(CORRUPT.to_owned()),
                },
            ],
            ..Records::default()
        };
        for held in [EXPIRED_ID, CORRUPT_ID] {
            assert_eq!(
                discard(held, &records, NOW).unwrap(),
                [
                    Effect::Remove(Key::Recall(id(held))),
                    Effect::Remove(Key::Brief(id(held)))
                ]
            );
        }
        let err = discard(OLDER_ID, &records, NOW).unwrap_err();
        assert!(err.to_string().starts_with("no brief"), "{err}");
        assert!(discard("../etc", &records, NOW).is_err());
    }

    #[test]
    fn discard_removes_every_live_waiting_pointer_to_the_brief() {
        let records = Records {
            briefs: vec![
                stored(&brief(OLDER_ID, WORKTREE, NOW)),
                stored(&brief(NEWER_ID, WORKTREE, NOW)),
            ],
            waiting: vec![
                waiting_on(OLDER_ID, NOW),
                Stored {
                    id: OTHER_PID,
                    ..waiting_on(OLDER_ID, NOW)
                },
                Stored {
                    id: THIRD_PID,
                    ..waiting_on(NEWER_ID, NOW)
                },
                Stored {
                    id: EXPIRED_PID,
                    ..waiting_on(OLDER_ID, NOW - EXPIRY.as_secs())
                },
            ],
            ..Records::default()
        };
        let effects = discard(OLDER_ID, &records, NOW).unwrap();
        assert_eq!(
            effects,
            [
                remove_if_points_at(PID),
                remove_if_points_at(OTHER_PID),
                Effect::Remove(Key::Recall(id(OLDER_ID))),
                Effect::Remove(Key::Brief(id(OLDER_ID))),
            ]
        );
        assert!(
            !effects.contains(&remove_if_points_at(THIRD_PID)),
            "a pointer to another brief stays"
        );
        assert!(
            !effects.contains(&remove_if_points_at(EXPIRED_PID)),
            "an expired pointer is already absent; a prune removes it"
        );
    }
}
