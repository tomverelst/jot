//! `jot`'s store: each record a file under one root folder, JSON but for the recalls.
//!
//! ```text
//! briefs/<id>.json    Kind::Brief, by brief id
//! pending/<pid>.json  Kind::Pending, by Claude Code pid
//! waiting/<pid>.json  Kind::Waiting, by Claude Code pid
//! warned/<pid>.json   Kind::VersionWarning, by Claude Code pid
//! recall/<id>.txt     Kind::Recall, by brief id
//! recall/<id>.tmp-<pid>  one being written by process <pid>, or left when it was killed
//! ```
//!
//! What each record holds, who writes, reads and deletes it, and when it expires are described once, in the module doc of `crates/jot_proto/src/record.rs`.
//!
//! This is the file adapter only. It lists, writes and removes the records
//! `jot_proto` defines, by their kind and id; what has expired, what a
//! corrupt record means and which ids are valid are `jot_proto`'s calls.
//! The records are their user's only: each is written with mode 0600, and the
//! folders are created with mode 0700; see [`Store::write`] for those that
//! were there already.
//! Every write goes to a temporary file first and is renamed into place, so
//! a reader never sees half a record; [`replace_file`] does that for any
//! file, such as Claude Code's settings for `jot install`.

use std::ffi::OsStr;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{self, Path, PathBuf};
use std::str::FromStr;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use jot_proto::{BriefId, Kind, Recall, Record, Stored, UnfinishedRecall};

/// The extension of a record file.
const EXTENSION: &str = "json";

/// The extension of a recall, which is plain text.
const RECALL_EXTENSION: &str = "txt";

/// The mode of the folders the store creates: what a session was about is its
/// user's only.
const PRIVATE_FOLDER: u32 = 0o700;

/// The bits of a folder's mode that let anyone but its owner in.
const OPEN_TO_OTHERS: u32 = 0o077;

/// The extension of a temporary file, ahead of the pid that writes it.
const TEMPORARY: &str = "tmp-";

/// The mode of every record.
const PRIVATE_FILE: u32 = 0o600;

/// The records under one root folder.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// A store rooted at `root`. Nothing is created until the first write.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Every record of this kind, in no particular order. A file whose name
    /// is not an id is not a record and is left out; a record that cannot be
    /// read or parsed is listed with why.
    ///
    /// # Errors
    ///
    /// When the folder cannot be listed.
    pub fn list<R: Record>(&self) -> Result<Vec<Stored<R>>> {
        let mut records = Vec::new();
        for (id, path) in files::<R::Id>(&folder(&self.root, R::KIND), EXTENSION)? {
            match read_json::<R>(&path) {
                // Removed since the folder was listed.
                Ok(None) => {}
                Ok(Some(record)) => records.push(Stored {
                    id,
                    record: Ok(record),
                }),
                Err(err) => records.push(Stored {
                    id,
                    record: Err(format!("{err:#}")),
                }),
            }
        }
        Ok(records)
    }

    /// Write the record under this id, replacing any there, readable by the
    /// user only from the moment the file exists.
    ///
    /// Its folder, and the root when that is missing, are created private. A
    /// folder of records that others can open is closed to them, unless it is
    /// a symlink: what that leads to need not be `jot`'s. When it cannot be
    /// closed the record is written all the same, as the file is private by
    /// itself. A root that exists keeps its mode, since `$JOT_DIR` may name a
    /// folder the user shares.
    ///
    /// # Errors
    ///
    /// When the folder or the file cannot be written.
    pub fn write<R: Record>(&self, id: &R::Id, record: &R) -> Result<()> {
        let text = serde_json::to_string_pretty(record)?;
        let dir = self.create_folder(R::KIND)?;
        // Best effort: it must not cost the user the record.
        close_to_others(&dir).ok();
        replace(&self.path::<R>(id), &text, &Access::Private)
    }

    /// Delete the record with this id. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// When the file exists but cannot be removed.
    pub fn remove<R: Record>(&self, id: &R::Id) -> Result<bool> {
        remove_file(&self.path::<R>(id))
    }

    /// Delete the record with this id only if, read again now, it is
    /// readable and `still` holds for it. Returns whether it was removed. A
    /// missing record, or one that cannot be read or parsed, is left alone
    /// for a prune. There is no lock: a write that lands between this read
    /// and the removal is still lost.
    ///
    /// # Errors
    ///
    /// When the file was read and matches but cannot be removed.
    pub fn remove_if<R: Record>(&self, id: &R::Id, still: impl FnOnce(&R) -> bool) -> Result<bool> {
        let path = self.path::<R>(id);
        let Ok(text) = fs::read_to_string(&path) else {
            return Ok(false);
        };
        match serde_json::from_str::<R>(&text) {
            Ok(record) if still(&record) => self.remove::<R>(id),
            Ok(_) | Err(_) => Ok(false),
        }
    }

    /// Every recall, in no particular order, with its full path,
    /// the store's root resolved through symlinks.
    ///
    /// # Errors
    ///
    /// When the folder cannot be listed, or is not a folder but a symlink,
    /// say.
    pub fn list_recalls(&self) -> Result<Vec<Recall>> {
        // Resolved, as `jot install` writes the rule that allows reading it.
        let root = match fs::canonicalize(&self.root) {
            Ok(root) => root,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(err).with_context(|| format!("resolving {}", self.root.display()));
            }
        };
        let Some(dir) = recall_folder(&root)? else {
            return Ok(Vec::new());
        };
        Ok(files(&dir, RECALL_EXTENSION)?
            .into_iter()
            .map(|(id, path)| Recall { id, path })
            .collect())
    }

    /// Every temporary file of a recall, in no particular order: one a
    /// process is writing now, or one a killed process left.
    ///
    /// # Errors
    ///
    /// As [`Store::list_recalls`].
    pub fn list_unfinished_recalls(&self) -> Result<Vec<UnfinishedRecall>> {
        let Some(dir) = recall_folder(&self.root)? else {
            return Ok(Vec::new());
        };
        let mut unfinished = Vec::new();
        for entry in fs::read_dir(&dir).with_context(|| format!("listing {}", dir.display()))? {
            let entry = entry.with_context(|| format!("listing {}", dir.display()))?;
            let Some((id, pid)) = entry.file_name().to_str().and_then(unfinished_name) else {
                continue;
            };
            let written = match entry.metadata().and_then(|meta| meta.modified()) {
                Ok(written) => written,
                // Finished since the folder was listed.
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(err).with_context(|| format!("reading {}", entry.path().display()));
                }
            };
            unfinished.push(UnfinishedRecall {
                id,
                pid,
                written: written
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs()),
            });
        }
        Ok(unfinished)
    }

    /// Write the recall of brief `id`, readable by the user only from the
    /// moment the file exists. A folder others can open is closed to them
    /// first.
    ///
    /// # Errors
    ///
    /// When the folder or the file cannot be written, or `recall` is not a
    /// folder but a symlink, say, which is never followed.
    pub fn write_recall(&self, id: &BriefId, text: &str) -> Result<()> {
        // Something else in its place is an error; a missing one is not.
        recall_folder(&self.root)?;
        let dir = self.create_folder(Kind::Recall)?;
        close_to_others(&dir)?;
        replace(&self.recall_path(id), text, &Access::Private)
    }

    /// Delete the recall of brief `id`. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// When the file exists but cannot be removed, or `recall` is not a
    /// folder but a symlink, say, which is never followed.
    pub fn remove_recall(&self, id: &BriefId) -> Result<bool> {
        match recall_folder(&self.root)? {
            Some(_) => remove_file(&self.recall_path(id)),
            None => Ok(false),
        }
    }

    /// Delete the temporary file process `pid` left of the recall of brief
    /// `id`. Returns whether it existed.
    ///
    /// # Errors
    ///
    /// As [`Store::remove_recall`].
    pub fn remove_unfinished_recall(&self, id: &BriefId, pid: u32) -> Result<bool> {
        match recall_folder(&self.root)? {
            Some(_) => remove_file(&temporary(&self.recall_path(id), pid)),
            None => Ok(false),
        }
    }

    /// The full path of the folder of recalls, with the store's root resolved
    /// through symlinks. The folder need not exist, nor the root: `jot`
    /// creates what is missing as plain folders. `recall` itself is never
    /// followed: were it a symlink, what it leads to would not be `jot`'s.
    ///
    /// # Errors
    ///
    /// When the root cannot be resolved.
    pub fn resolved_recall_folder(&self) -> Result<PathBuf> {
        let root =
            resolve(&self.root).with_context(|| format!("resolving {}", self.root.display()))?;
        Ok(folder(&root, Kind::Recall))
    }

    /// The folder of the records of this kind, created when it is missing.
    /// It and the root are created private, the root's parents as usual.
    fn create_folder(&self, kind: Kind) -> Result<PathBuf> {
        if let Some(parent) = self.root.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let dir = folder(&self.root, kind);
        create_private_folder(&self.root)?;
        create_private_folder(&dir)?;
        Ok(dir)
    }

    fn path<R: Record>(&self, id: &R::Id) -> PathBuf {
        folder(&self.root, R::KIND).join(format!("{id}.{EXTENSION}"))
    }

    fn recall_path(&self, id: &BriefId) -> PathBuf {
        folder(&self.root, Kind::Recall).join(format!("{id}.{RECALL_EXTENSION}"))
    }
}

/// The folder under `root` that holds the records of this kind.
fn folder(root: &Path, kind: Kind) -> PathBuf {
    root.join(match kind {
        Kind::Brief => "briefs",
        Kind::Waiting => "waiting",
        Kind::Pending => "pending",
        Kind::VersionWarning => "warned",
        Kind::Recall => "recall",
    })
}

/// Create `dir`, open to its owner only, unless it is a folder already or a
/// symlink to one.
fn create_private_folder(dir: &Path) -> Result<()> {
    match DirBuilder::new().mode(PRIVATE_FOLDER).create(dir) {
        Err(err) if !dir.is_dir() => {
            Err(err).with_context(|| format!("creating {}", dir.display()))
        }
        _ => Ok(()),
    }
}

/// Take away what the mode of `dir` allows anyone but its owner. A symlink is
/// not followed.
fn close_to_others(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir).with_context(|| format!("reading {}", dir.display()))?;
    let mode = meta.permissions().mode();
    if meta.is_dir() && mode & OPEN_TO_OTHERS != 0 {
        fs::set_permissions(dir, Permissions::from_mode(mode & !OPEN_TO_OTHERS))
            .with_context(|| format!("closing {} to other users", dir.display()))?;
    }
    Ok(())
}

/// The folder of recalls under `root`, or `None` when there is none yet.
///
/// # Errors
///
/// When something else has its name. A symlink is not followed: what it leads
/// to is not `jot`'s to list, change or delete.
fn recall_folder(root: &Path) -> Result<Option<PathBuf>> {
    let dir = folder(root, Kind::Recall);
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() => Ok(Some(dir)),
        Ok(meta) if meta.is_symlink() => {
            bail!("{} is a symlink, which jot does not follow", dir.display())
        }
        Ok(_) => bail!("{} is not a folder", dir.display()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("reading {}", dir.display())),
    }
}

/// The file process `pid` writes the new text of `target` to before renaming
/// it to `target`.
fn temporary(target: &Path, pid: u32) -> PathBuf {
    target.with_extension(format!("{TEMPORARY}{pid}"))
}

/// The brief id and pid in the name [`temporary`] gives a recall's file.
fn unfinished_name(name: &str) -> Option<(BriefId, u32)> {
    let (id, extension) = name.split_once('.')?;
    let pid = extension.strip_prefix(TEMPORARY)?;
    Some((id.parse().ok()?, pid.parse().ok()?))
}

/// `path`, absolute and resolved through symlinks as far as it exists.
fn resolve(path: &Path) -> Result<PathBuf> {
    let path = path::absolute(path)?;
    let mut missing = Vec::new();
    for existing in path.ancestors() {
        match fs::canonicalize(existing) {
            Ok(resolved) => {
                return Ok(missing
                    .into_iter()
                    .rev()
                    .fold(resolved, |path, name| path.join(name)));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if fs::symlink_metadata(existing).is_ok() {
                    bail!("{} is a symlink that leads nowhere", existing.display());
                }
                let name = existing.file_name().with_context(|| {
                    format!("{} does not exist and ends in `..`", existing.display())
                })?;
                missing.push(name);
            }
            Err(err) => return Err(err.into()),
        }
    }
    bail!("no part of it exists")
}

/// The files in `dir` named `<id>.<extension>`, with their ids; none when
/// there is no such folder.
fn files<Id: FromStr>(dir: &Path, extension: &str) -> Result<Vec<(Id, PathBuf)>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("listing {}", dir.display())),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .with_context(|| format!("listing {}", dir.display()))?
            .path();
        if path.extension() != Some(OsStr::new(extension)) {
            continue;
        }
        let id = path
            .file_stem()
            .and_then(OsStr::to_str)
            .and_then(|stem| stem.parse().ok());
        if let Some(id) = id {
            files.push((id, path));
        }
    }
    Ok(files)
}

/// Delete the file. Returns whether it existed.
fn remove_file(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("removing {}", path.display())),
    }
}

/// The parsed file, or `None` when it does not exist.
fn read_json<R: Record>(path: &Path) -> Result<Option<R>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("parsing {}", path.display()))
}

/// Who may use a file that is written.
enum Access {
    /// Its owner only.
    Private,
    /// Whoever these permissions let.
    Exactly(Permissions),
    /// Whoever the umask lets.
    Default,
}

/// Replace the file at `path` with `text` all at once: write a sibling
/// temporary file, then rename it over `path`, so a reader sees the old text
/// or the new, never half of it. The file keeps its permissions, and the
/// temporary file has them from the moment it exists, so text in a private
/// file is never readable by others. When `path` is a symlink, the file it
/// points to is replaced and the link stays. The folder must exist. On an
/// error the temporary file is removed. The new text is flushed to disk
/// before the rename, and the folder after it, so a power loss never leaves
/// an empty file.
///
/// # Errors
///
/// When `path` is a symlink that leads nowhere, or the file cannot be
/// written or renamed.
pub fn replace_file(path: &Path, text: &str) -> Result<()> {
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => fs::canonicalize(path)
            .with_context(|| format!("following the symlink {}", path.display()))?,
        _ => path.to_owned(),
    };
    let access = match fs::metadata(&target) {
        Ok(meta) => Access::Exactly(meta.permissions()),
        Err(err) if err.kind() == ErrorKind::NotFound => Access::Default,
        Err(err) => return Err(err).with_context(|| format!("reading {}", target.display())),
    };
    replace(&target, text, &access)
}

/// Replace `target`, not a symlink, with `text`, as [`replace_file`]
/// describes, but with this access.
fn replace(target: &Path, text: &str, access: &Access) -> Result<()> {
    let tmp = temporary(target, std::process::id());
    let replaced = write_new(&tmp, text, access).and_then(|()| {
        fs::rename(&tmp, target).with_context(|| format!("writing {}", target.display()))
    });
    if replaced.is_err() {
        // Best effort: the error that matters is the one being returned.
        fs::remove_file(&tmp).ok();
    }
    replaced?;
    sync_folder_of(target);
    Ok(())
}

/// Flush the folder holding `path` to disk, so the rename survives a power
/// loss. Best effort: some platforms and file systems cannot open or sync a
/// folder, and the new text itself is already on disk by then.
fn sync_folder_of(path: &Path) {
    if let Some(folder) = path.parent() {
        fs::File::open(folder)
            .and_then(|folder| folder.sync_all())
            .ok();
    }
}

/// Create `path`, which must not exist, with this access, as far as the umask
/// allows, before any byte is written.
fn create_with(path: &Path, access: &Access) -> Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    match access {
        Access::Private => {
            options.mode(PRIVATE_FILE);
        }
        Access::Exactly(permissions) => {
            options.mode(permissions.mode());
        }
        Access::Default => {}
    }
    options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))
}

/// Create `path` afresh with `text`, with this access from the start.
fn write_new(path: &Path, text: &str, access: &Access) -> Result<()> {
    // A leftover from an earlier run with the same pid.
    match fs::remove_file(path) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            return Err(err).with_context(|| format!("removing {}", path.display()));
        }
        _ => {}
    }
    let mut file = create_with(path, access)?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    // The umask narrowed the mode `open` set; this puts back the original. A
    // private file needs none of that, and is not lost where modes cannot be
    // set.
    if let Access::Exactly(permissions) = access {
        file.set_permissions(permissions.clone())
            .with_context(|| format!("setting the permissions of {}", path.display()))?;
    }
    // On disk before the rename, so a power loss leaves the old text or the
    // new, never an empty file.
    file.sync_all()
        .with_context(|| format!("flushing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jot_proto::{Brief, BriefId, Level, StartTime, Turn, VersionWarning, Waiting};

    use super::*;

    const PID: u32 = 4242;
    const OTHER_PID: u32 = 4343;
    const STARTED: StartTime = StartTime::new(1_700_000_000_000_000);
    const NOW: u64 = 1_800_000_000;
    const BRIEF_ID: &str = "abc123";
    const OTHER_BRIEF_ID: &str = "def456";

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        (dir, store)
    }

    fn id(id: &str) -> BriefId {
        id.parse().unwrap()
    }

    fn brief(id_text: &str) -> Brief {
        Brief {
            id: id(id_text),
            worktree: PathBuf::from("/work/a"),
            pid: PID,
            session_id: "session-a".to_owned(),
            level: Level::Mid,
            created: NOW,
            text: "the brief".to_owned(),
        }
    }

    fn turn() -> Turn {
        Turn {
            prompt_id: "prompt-1".to_owned(),
            session_id: "session-a".to_owned(),
            worktree: PathBuf::from("/work/a"),
            level: Level::Light,
            created: NOW,
        }
    }

    fn waiting() -> Waiting {
        Waiting {
            id: id(BRIEF_ID),
            process_started: STARTED,
            created: NOW,
        }
    }

    /// Whether a pointer points at `brief`.
    fn points_at(brief: &str) -> impl Fn(&Waiting) -> bool {
        let brief = id(brief);
        move |waiting| waiting.points_at(&brief)
    }

    /// The records of one kind, ordered by id.
    fn listed<R: Record>(store: &Store) -> Vec<Stored<R>>
    where
        R::Id: Ord,
    {
        let mut records = store.list::<R>().unwrap();
        records.sort_by(|a, b| a.id.cmp(&b.id));
        records
    }

    #[test]
    fn records_list_back_by_kind_and_id() {
        let (_dir, store) = store();
        let saved = brief(BRIEF_ID);
        store.write(&saved.id, &saved).unwrap();
        store.write(&PID, &waiting()).unwrap();
        store.write(&PID, &turn()).unwrap();
        store.write(&OTHER_PID, &turn()).unwrap();

        assert_eq!(
            listed::<Brief>(&store),
            [Stored {
                id: saved.id.clone(),
                record: Ok(saved),
            }]
        );
        assert_eq!(
            listed::<Waiting>(&store),
            [Stored {
                id: PID,
                record: Ok(waiting()),
            }]
        );
        assert_eq!(
            listed::<Turn>(&store),
            [PID, OTHER_PID].map(|pid| Stored {
                id: pid,
                record: Ok(turn()),
            })
        );
    }

    #[test]
    fn records_land_in_their_kinds_folder() {
        let (dir, store) = store();
        let saved = brief(BRIEF_ID);
        store.write(&saved.id, &saved).unwrap();
        store.write(&PID, &waiting()).unwrap();
        store.write(&PID, &turn()).unwrap();
        let warning = VersionWarning {
            session_id: "session-a".to_owned(),
            binary: "0.1.0".to_owned(),
            plugin: "0.2.0".to_owned(),
            created: NOW,
        };
        store.write(&PID, &warning).unwrap();
        for file in [
            format!("briefs/{BRIEF_ID}.json"),
            format!("waiting/{PID}.json"),
            format!("pending/{PID}.json"),
            format!("warned/{PID}.json"),
        ] {
            assert!(dir.path().join(&file).is_file(), "{file}");
        }
    }

    /// A folder, and a file, that every user can read.
    const OPEN_FOLDER: u32 = 0o755;
    const OPEN_FILE: u32 = 0o644;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & PERMISSION_BITS
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn records_and_the_folders_created_for_them_are_private() {
        let (dir, _) = store();
        let parent = dir.path().join("parent");
        let root = parent.join("jot");
        let store = Store::new(&root);
        store.write(&id(BRIEF_ID), &brief(BRIEF_ID)).unwrap();
        store.write(&PID, &waiting()).unwrap();
        store.write(&PID, &turn()).unwrap();
        for folder in ["", "briefs", "waiting", "pending"] {
            assert_eq!(mode(&root.join(folder)), PRIVATE_FOLDER, "{folder}");
        }
        for file in [
            format!("briefs/{BRIEF_ID}.json"),
            format!("waiting/{PID}.json"),
            format!("pending/{PID}.json"),
        ] {
            assert_eq!(mode(&root.join(&file)), PRIVATE_FILE, "{file}");
        }
        let usual = dir.path().join("usual");
        fs::create_dir(&usual).unwrap();
        assert_eq!(mode(&parent), mode(&usual), "a parent of the root");
    }

    #[test]
    fn a_write_closes_what_is_open_to_others_but_not_the_root() {
        let (dir, store) = store();
        store.write(&PID, &waiting()).unwrap();
        let folder = dir.path().join("waiting");
        let file = folder.join(format!("{PID}.json"));
        set_mode(dir.path(), OPEN_FOLDER);
        set_mode(&folder, OPEN_FOLDER);
        set_mode(&file, OPEN_FILE);
        store.write(&PID, &waiting()).unwrap();
        assert_eq!(mode(&file), PRIVATE_FILE);
        assert_eq!(mode(&folder), PRIVATE_FOLDER);
        assert_eq!(mode(dir.path()), OPEN_FOLDER);
    }

    #[test]
    fn a_symlinked_folder_of_records_is_used_and_keeps_its_mode() {
        let (dir, store) = store();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        set_mode(&elsewhere, OPEN_FOLDER);
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("briefs")).unwrap();
        store.write(&id(BRIEF_ID), &brief(BRIEF_ID)).unwrap();
        assert_eq!(listed::<Brief>(&store).len(), 1);
        assert_eq!(mode(&elsewhere), OPEN_FOLDER);
        let file = elsewhere.join(format!("{BRIEF_ID}.json"));
        assert_eq!(mode(&file), PRIVATE_FILE);
    }

    #[test]
    fn write_replaces_and_leaves_no_temporary_file() {
        let (dir, store) = store();
        store.write(&PID, &turn()).unwrap();
        let later = Turn {
            prompt_id: "prompt-2".to_owned(),
            ..turn()
        };
        store.write(&PID, &later).unwrap();
        assert_eq!(
            listed::<Turn>(&store),
            [Stored {
                id: PID,
                record: Ok(later),
            }]
        );
        let files = fs::read_dir(dir.path().join("pending")).unwrap().count();
        assert_eq!(files, 1);
    }

    #[test]
    fn remove_says_whether_the_record_existed() {
        let (_dir, store) = store();
        store.write(&PID, &waiting()).unwrap();
        assert!(store.remove::<Waiting>(&PID).unwrap());
        assert_eq!(listed::<Waiting>(&store), []);
        assert!(!store.remove::<Waiting>(&PID).unwrap());
    }

    #[test]
    fn remove_if_removes_only_a_record_that_still_matches() {
        let (dir, store) = store();
        store.write(&PID, &waiting()).unwrap();
        assert!(!store.remove_if(&PID, points_at(OTHER_BRIEF_ID)).unwrap());
        assert_eq!(
            listed::<Waiting>(&store).len(),
            1,
            "a changed pointer stays"
        );
        assert!(store.remove_if(&PID, points_at(BRIEF_ID)).unwrap());
        assert_eq!(listed::<Waiting>(&store), []);
        assert!(
            !store.remove_if(&PID, points_at(BRIEF_ID)).unwrap(),
            "a missing pointer is no error"
        );
        let corrupt = dir.path().join("waiting").join(format!("{OTHER_PID}.json"));
        fs::write(&corrupt, "{").unwrap();
        assert!(!store.remove_if(&OTHER_PID, |_: &Waiting| true).unwrap());
        assert!(corrupt.exists(), "an unparsable pointer is left to a prune");
    }

    #[test]
    fn remove_if_leaves_a_record_it_cannot_read() {
        let (dir, store) = store();
        let unreadable = dir.path().join("waiting").join(format!("{PID}.json"));
        fs::create_dir_all(&unreadable).unwrap();
        assert!(!store.remove_if(&PID, |_: &Waiting| true).unwrap());
        assert!(unreadable.exists());
    }

    #[test]
    fn a_corrupt_record_lists_with_why() {
        let (dir, store) = store();
        let saved = brief(BRIEF_ID);
        store.write(&saved.id, &saved).unwrap();
        let corrupt = dir.path().join(format!("briefs/{OTHER_BRIEF_ID}.json"));
        fs::write(&corrupt, "{not json").unwrap();

        let listed = listed::<Brief>(&store);
        assert_eq!(
            listed.first(),
            Some(&Stored {
                id: saved.id.clone(),
                record: Ok(saved),
            })
        );
        let second = listed.get(1).unwrap();
        assert_eq!(second.id, id(OTHER_BRIEF_ID));
        let why = second.record.as_ref().unwrap_err();
        assert!(
            why.starts_with(&format!("parsing {}: ", corrupt.display())),
            "{why}"
        );
    }

    #[test]
    fn files_that_are_not_records_are_not_listed() {
        let (dir, store) = store();
        store.write(&PID, &turn()).unwrap();
        let pending = dir.path().join("pending");
        fs::write(pending.join("notes.txt"), "").unwrap();
        fs::write(pending.join("not-a-pid.json"), "{}").unwrap();
        fs::write(pending.join(format!("{OTHER_PID}.tmp-1")), "{}").unwrap();
        assert_eq!(
            store.list::<Turn>().unwrap(),
            [Stored {
                id: PID,
                record: Ok(turn()),
            }]
        );
    }

    #[test]
    fn an_empty_store_lists_empty_and_creates_nothing() {
        let (dir, store) = store();
        assert_eq!(store.list::<Brief>().unwrap(), []);
        assert_eq!(store.list::<Waiting>().unwrap(), []);
        assert_eq!(store.list::<Turn>().unwrap(), []);
        assert!(!store.remove::<Turn>(&PID).unwrap());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// What a recall holds.
    const RECALL_TEXT: &str = "=== user ===\nFix the parser\n";

    #[test]
    fn a_recall_is_listed_by_its_brief_and_full_path_until_removed() {
        let (dir, store) = store();
        assert_eq!(store.list_recalls().unwrap(), []);
        store.write_recall(&id(BRIEF_ID), RECALL_TEXT).unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let path = root.join(format!("recall/{BRIEF_ID}.txt"));
        assert_eq!(fs::read_to_string(&path).unwrap(), RECALL_TEXT);
        fs::write(dir.path().join("recall/Not An Id.txt"), "").unwrap();
        assert_eq!(
            store.list_recalls().unwrap(),
            [Recall {
                id: id(BRIEF_ID),
                path,
            }]
        );
        assert!(store.remove_recall(&id(BRIEF_ID)).unwrap());
        assert!(!store.remove_recall(&id(BRIEF_ID)).unwrap());
        assert_eq!(store.list_recalls().unwrap(), []);
    }

    #[test]
    fn a_recall_and_its_folder_are_private() {
        let (dir, store) = store();
        store.write_recall(&id(BRIEF_ID), RECALL_TEXT).unwrap();
        let recall = dir.path().join("recall");
        assert_eq!(mode(&recall), PRIVATE_FOLDER);
        assert_eq!(mode(&recall.join(format!("{BRIEF_ID}.txt"))), PRIVATE_FILE);
    }

    #[test]
    fn a_recall_folder_open_to_others_is_closed_on_the_next_write() {
        let (dir, store) = store();
        let recall = dir.path().join("recall");
        fs::create_dir(&recall).unwrap();
        fs::set_permissions(&recall, Permissions::from_mode(0o777)).unwrap();
        store.write_recall(&id(BRIEF_ID), RECALL_TEXT).unwrap();
        let mode = fs::metadata(&recall).unwrap().permissions().mode();
        assert_eq!(mode & PERMISSION_BITS, PRIVATE_FOLDER);
    }

    #[test]
    fn a_recall_folder_that_is_a_symlink_is_left_alone() {
        let (dir, store) = store();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::set_permissions(&elsewhere, Permissions::from_mode(0o755)).unwrap();
        let theirs = elsewhere.join(format!("{BRIEF_ID}.txt"));
        fs::write(&theirs, "theirs").unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("recall")).unwrap();
        assert!(store.write_recall(&id(BRIEF_ID), RECALL_TEXT).is_err());
        assert!(store.remove_recall(&id(BRIEF_ID)).is_err());
        assert!(store.list_recalls().is_err());
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
        let mode = fs::metadata(&elsewhere).unwrap().permissions().mode();
        assert_eq!(mode & PERMISSION_BITS, 0o755);
    }

    #[test]
    fn the_recall_folder_resolves_what_exists_of_the_root_and_creates_nothing() {
        let (dir, _) = store();
        let base = fs::canonicalize(dir.path()).unwrap();
        let real = base.join("real");
        let link = base.join("link");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let resolved = |root: PathBuf| Store::new(root).resolved_recall_folder();
        assert_eq!(resolved(link.clone()).unwrap(), real.join("recall"));
        assert_eq!(resolved(link.join("a/b")).unwrap(), real.join("a/b/recall"));
        assert_eq!(fs::read_dir(&real).unwrap().count(), 0);

        std::os::unix::fs::symlink(&base, real.join("recall")).unwrap();
        assert_eq!(
            resolved(link).unwrap(),
            real.join("recall"),
            "a symlink for `recall` itself is not followed"
        );
        let dangling = base.join("dangling");
        std::os::unix::fs::symlink(base.join("gone"), &dangling).unwrap();
        for odd in [dangling, base.join("gone/../x")] {
            assert!(resolved(odd.clone()).is_err(), "{}", odd.display());
        }
    }

    /// Text a replaced file held.
    const OLD_TEXT: &str = "old";
    /// Text that replaces it.
    const NEW_TEXT: &str = "new";
    /// Read and write for the owner only.
    const OWNER_ONLY: u32 = 0o600;
    /// The permission bits of a mode.
    const PERMISSION_BITS: u32 = 0o777;

    #[test]
    fn replace_file_creates_a_missing_file_and_leaves_no_temporary_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        replace_file(&path, NEW_TEXT).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), NEW_TEXT);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn replace_file_keeps_the_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for kept in [OWNER_ONLY, OPEN_FILE] {
            fs::write(&path, OLD_TEXT).unwrap();
            set_mode(&path, kept);
            replace_file(&path, NEW_TEXT).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), NEW_TEXT);
            assert_eq!(mode(&path), kept);
        }
    }

    #[test]
    fn a_private_files_temporary_copy_is_private_before_it_holds_text() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("settings.tmp-1");
        let owner_only = Access::Exactly(Permissions::from_mode(OWNER_ONLY));
        for access in [Access::Private, owner_only] {
            let _file = create_with(&tmp, &access).unwrap();
            assert_eq!(fs::metadata(&tmp).unwrap().len(), 0);
            assert_eq!(mode(&tmp), OWNER_ONLY);
            fs::remove_file(&tmp).unwrap();
        }
    }

    #[test]
    fn replace_file_removes_its_temporary_file_when_the_rename_fails() {
        let dir = tempfile::tempdir().unwrap();
        // A folder in the way: a file cannot be renamed over it.
        let path = dir.path().join("settings.json");
        fs::create_dir(&path).unwrap();
        assert!(replace_file(&path, NEW_TEXT).is_err());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [path.file_name().unwrap()]);
    }

    #[test]
    fn replace_file_through_a_symlink_replaces_its_target_and_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dotfiles-settings.json");
        let link = dir.path().join("settings.json");
        fs::write(&target, OLD_TEXT).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        replace_file(&link, NEW_TEXT).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), NEW_TEXT);
    }

    #[test]
    fn replace_file_refuses_a_symlink_that_leads_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("settings.json");
        std::os::unix::fs::symlink(dir.path().join("gone.json"), &link).unwrap();
        assert!(replace_file(&link, NEW_TEXT).is_err());
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    }
}
