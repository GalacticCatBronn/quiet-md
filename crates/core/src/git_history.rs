//! A folder's history in Git (docs/design/agent-safety-net.md): each round of
//! an agent's changes, and each stretch of the user's own editing, is one
//! commit whose author says who (`provenance::Actor`); undoing one is a revert
//! (`revert`), itself a commit. Pure Rust (gix, no `git` on the system, no
//! network), so the phones build it too.
//!
//! Our commits go on `refs/quiet/history/<library id>` only: never the user's
//! branches, HEAD, index or working tree, so a folder that is the user's own
//! repository keeps its state; the user's own commits are read beside ours as
//! history (`log`). A folder in iCloud, Dropbox, OneDrive, Google Drive or
//! synced by Quiet's cloud gets no `.git` inside it: its repository lives in the
//! app's local data (`external_dir`), history on this computer only. What goes
//! in: the folder's files except `.git`, `.quiet/`, what the scan never goes into
//! (`shown::skips_dir`), what `.gitignore` leaves out, and files over `MAX_FILE`.

use crate::vfs::PathExt as _;
use anyhow::{Context, Result, anyhow};
use gix::bstr::{BStr, BString, ByteSlice};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Files larger than this (pictures, PDFs, videos) stay out of the history.
pub const MAX_FILE: u64 = 20 << 20;
/// The address our commits are written under (no mail is ever sent).
const EMAIL: &str = "history@quiet.local";

/// Where a folder's repository is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// The user's own repository, at or above the folder (`prefix`: the folder inside it).
    Theirs { git_dir: PathBuf, root: PathBuf, prefix: String },
    /// One we made in the folder (`<folder>/.git`).
    Inside(PathBuf),
    /// One we made in the app's local data, for a folder a cloud service syncs.
    Outside(PathBuf),
}

/// Whether a cloud service (or Quiet's own sync, `synced`) keeps this folder:
/// then a `.git` inside it would be uploaded, conflicted and mangled.
pub fn cloud_kept(folder: &Path, synced: bool) -> bool {
    if synced { return true }
    let p = folder.to_string_lossy().replace('\\', "/");
    const MARKS: &[&str] = &["/Library/Mobile Documents/", "/Library/CloudStorage/", "/iCloudDrive/", "/iCloud Drive/", "/Dropbox/", "/Dropbox (", "/OneDrive/", "/OneDrive - ", "/Google Drive/", "/GoogleDrive/", "/My Drive/", "/Box/", "/Box Sync/", "/pCloud Drive/", "/MEGA/", "/Nextcloud/", "/ownCloud/", "/Seafile/", "/SynologyDrive/", "/Yandex.Disk/", "/坚果云/", "/百度网盘/", "/BaiduNetdisk/"];
    MARKS.iter().any(|m| p.contains(m)) || p.ends_with("/Dropbox") || p.ends_with("/OneDrive")
}

/// The repository kept outside a cloud-synced folder.
pub fn external_dir(library_id: &str) -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(crate::vfs::temp_dir).join("quiet-md").join("git").join(format!("{library_id}.git"))
}

/// Where `folder`'s history is, if it has one yet: the user's repository at or
/// above it first, then ours inside it, then ours outside.
pub fn find(folder: &Path, library_id: &str) -> Option<Place> {
    let mut dir = Some(folder);
    while let Some(d) = dir {
        let dot = d.join(".git");
        if dot.exists() {
            let ours = dot.join("quiet-made").fs_is_file();
            if ours && d == folder { return Some(Place::Inside(dot)) }
            let prefix = folder.strip_prefix(d).ok()?.to_string_lossy().replace('\\', "/");
            return Some(Place::Theirs { git_dir: dot, root: d.to_path_buf(), prefix });
        }
        dir = d.parent();
    }
    let out = external_dir(library_id);
    out.join("HEAD").fs_is_file().then_some(Place::Outside(out))
}

/// Whether this computer records history for folders: each folder's answer to
/// 「用 Git 记录这个文件夹的改动？」 (by library id) and 总是初始化, kept with the
/// app's other settings so the app, the CLI and MCP agree (`git-history.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Choices {
    /// 总是初始化: every folder an agent edits gets a history without asking.
    #[serde(default)]
    pub always: bool,
    /// A folder's answer: true 初始化, false 不用 (never asked again).
    #[serde(default)]
    pub folders: BTreeMap<String, bool>,
    /// Folders an agent wrote to before anyone answered, by library id: the
    /// agent's name and when (seconds). The app asks 「用 Git 记录这个文件夹的改动？」
    /// for these only: a write it cannot attribute (a sync, iCloud, an import)
    /// never asks.
    #[serde(default)]
    pub asks: BTreeMap<String, (String, u64)>,
}

impl Choices {
    pub fn path() -> PathBuf { crate::store::Store::settings_dir().join("git-history.json") }
    pub fn load() -> Choices { crate::vfs::read(Self::path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() }
    pub fn save(&self) -> Result<()> {
        let p = Self::path();
        if let Some(d) = p.parent() { crate::vfs::create_dir_all(d)?; }
        crate::store::write_atomic(&p, &serde_json::to_vec_pretty(self)?)
    }
    pub fn set_folder(library_id: &str, on: bool) -> Result<()> { let mut c = Self::load(); c.folders.insert(library_id.to_string(), on); c.asks.remove(library_id); c.save() }
    /// An agent (`who`) wrote to a folder nobody answered for.
    pub fn agent_wrote(library_id: &str, who: &str) -> Result<()> {
        let mut c = Self::load();
        if c.folders.contains_key(library_id) { return Ok(()) }
        c.asks.insert(library_id.to_string(), (who.to_string(), crate::time::now()));
        c.save()
    }
    pub fn set_always(on: bool) -> Result<()> { let mut c = Self::load(); c.always = on; c.save() }
}

/// What to do with a folder about to be written by an agent.
pub enum Decision {
    /// It has a history (its own repository, or one we made): record.
    Record(History),
    /// The user said 不用 for this folder.
    Skip,
    /// Nobody has said yet: the app asks; the CLI writes and says how to turn it on.
    Ask,
}

/// `folder`'s history if it has one, made now when 总是初始化 is on or the
/// folder said 初始化 before its repository went away.
pub fn decide(folder: &Path, library_id: &str, synced: bool) -> Result<Decision> {
    let choices = Choices::load();
    if choices.folders.get(library_id) == Some(&false) { return Ok(Decision::Skip) }
    if let Some(h) = History::open(folder, library_id)? { return Ok(Decision::Record(h)) }
    if choices.always || choices.folders.get(library_id) == Some(&true) { return Ok(Decision::Record(History::init(folder, library_id, synced)?)) }
    Ok(Decision::Ask)
}

/// The agents' last saves by file (`<data>/writers/<library id>.json`: path → name and time), kept for
/// folders with no history too, so a merge with a change made outside names who made it.
fn writers_path(library_id: &str) -> PathBuf { crate::store::local_data_dir().join("writers").join(format!("{library_id}.json")) }

/// Remembers `author` as the last to save `rel` in the library `library_id` (the newest 200 files kept).
pub fn note_writer(library_id: &str, rel: &str, author: &str) {
    if library_id.is_empty() { return }
    let path = writers_path(library_id);
    let mut all: BTreeMap<String, (String, u64)> = crate::vfs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    all.insert(rel.to_string(), (author.to_string(), now));
    while all.len() > 200 { let Some(oldest) = all.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| k.clone()) else { break }; all.remove(&oldest); }
    if let Some(dir) = path.parent() { let _ = crate::vfs::create_dir_all(dir); }
    if let Ok(b) = serde_json::to_vec(&all) { let _ = crate::store::write_atomic(&path, &b); }
}

/// Who last saved `rel` as an agent (`note_writer`), if anyone did.
pub fn last_writer(library_id: &str, rel: &str) -> Option<String> {
    let all: BTreeMap<String, (String, u64)> = serde_json::from_slice(&crate::vfs::read(writers_path(library_id)).ok()?).ok()?;
    all.get(rel).map(|(who, _)| who.clone())
}

/// What one of our commits did, from its message: English for Git's own tools (`git log`), with a
/// `Quiet: <kind>` line the app words in the interface's language, naming the commit's files by
/// their documents' titles (`timeline.rs`). Undo is told by `Revert: <id>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Start, Edit, Outside, Undo, Other }

impl Kind {
    pub fn of(message: &str) -> Kind {
        if message.lines().any(|l| l.starts_with("Revert: ")) { return Kind::Undo }
        match message.lines().find_map(|l| l.strip_prefix("Quiet: ")).map(str::trim) {
            Some("start") => Kind::Start,
            Some("edit") => Kind::Edit,
            Some("outside") => Kind::Outside,
            // before the line was written (the first builds of 改动记录)
            _ if message.starts_with("开始记录") => Kind::Start,
            _ if message.starts_with("Quiet 之外") => Kind::Outside,
            _ if message.starts_with("改了 ") || message.starts_with("编辑 ") => Kind::Edit,
            _ => Kind::Other,
        }
    }
    fn word(self) -> &'static str { match self { Kind::Start => "start", Kind::Edit => "edit", Kind::Outside => "outside", Kind::Undo => "undo", Kind::Other => "other" } }
}

/// The message of the commit that starts a history.
pub fn start_message() -> String { format!("Start recording changes\n\nQuiet: {}", Kind::Start.word()) }
/// The message of a commit of files changed outside Quiet, taken in before an agent's round or a revert.
pub fn outside_message() -> String { format!("Changes made outside Quiet\n\nQuiet: {}", Kind::Outside.word()) }
/// The message of an edit to `paths` (relative to the folder), each listed in the body.
pub fn edit_message(paths: &[String]) -> String {
    let subject = match paths { [] => "Edit the folder".to_string(), [one] => format!("Edit {one}"), [first, rest @ ..] => format!("Edit {first} and {} more", rest.len()) };
    let list = if paths.is_empty() { String::new() } else { format!("{}\n\n", paths.join("\n")) };
    format!("{subject}\n\n{list}Quiet: {}", Kind::Edit.word())
}

/// A commit's author for `actor`: the agent's name, 「命令行」 when the CLI runs on
/// its own, 「你」 for the user in Quiet.
pub fn author_of(actor: &crate::provenance::Actor) -> String {
    use crate::provenance::ActorKind::*;
    match actor.kind {
        App => "你".into(),
        _ if !actor.name.is_empty() => actor.name.clone(),
        Cli | Script => "命令行".into(),
        Mcp => "MCP".into(),
        Sync => "同步".into(),
        External => "其他程序".into(),
    }
}

/// One commit as the timeline shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub id: String,
    /// "Claude Code", "Codex", "命令行", "你", or the user's own name for their commits.
    pub author: String,
    pub message: String,
    /// Seconds since the epoch.
    pub time: i64,
    /// One of ours (`refs/quiet/history/…`), or the user's own.
    pub ours: bool,
    /// Our commit that this one reverts (`Revert: <id>` in its message).
    pub reverts: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change { Added, Modified, Deleted }

/// A file a commit changed, relative to the folder.
#[derive(Clone, Debug, PartialEq)]
pub struct FileChange {
    pub path: String,
    pub change: Change,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// What a revert did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reverted {
    /// The files put back as they were before the commit.
    pub restored: Vec<String>,
    /// Files changed again since the commit: left as they are now, for the user to choose.
    pub conflicts: Vec<String>,
    /// The revert's own commit (None when nothing changed).
    pub commit: Option<String>,
}

/// A folder's history, opened.
pub struct History {
    repo: gix::Repository,
    /// The folder on disk.
    folder: PathBuf,
    /// The folder inside the repository's tree when it is the user's (`a/notes`), else empty.
    prefix: String,
    reference: String,
    place: Place,
}

impl History {
    /// Open `folder`'s history where `find` says it is.
    pub fn open(folder: &Path, library_id: &str) -> Result<Option<History>> {
        let Some(place) = find(folder, library_id) else { return Ok(None) };
        let (git_dir, prefix) = match &place {
            Place::Theirs { git_dir, prefix, .. } => (git_dir.clone(), prefix.clone()),
            Place::Inside(d) | Place::Outside(d) => (d.clone(), String::new()),
        };
        let repo = gix::open(&git_dir).with_context(|| format!("打开 Git 仓库 {} 失败", git_dir.display()))?;
        Ok(Some(History { repo, folder: folder.to_path_buf(), prefix, reference: reference(library_id), place }))
    }

    /// Make `folder` a history: inside it, or outside for a cloud-kept folder.
    /// A folder already in the user's repository just opens that.
    pub fn init(folder: &Path, library_id: &str, synced: bool) -> Result<History> {
        if let Some(h) = Self::open(folder, library_id)? { return Ok(h) }
        let git_dir = if cloud_kept(folder, synced) { external_dir(library_id) } else { folder.join(".git") };
        if let Some(p) = git_dir.parent() { crate::vfs::create_dir_all(p)?; }
        gix::init_bare(&git_dir).with_context(|| format!("初始化 Git 仓库 {} 失败", git_dir.display()))?;
        // Ours, so `find` tells it from the user's own (who may later take it over with `git`).
        crate::store::write_atomic(&git_dir.join("quiet-made"), folder.to_string_lossy().as_bytes())?;
        Self::open(folder, library_id)?.ok_or_else(|| anyhow!("初始化后找不到 Git 仓库"))
    }

    pub fn place(&self) -> &Place { &self.place }

    /// The tip of our history, if any commit is on it yet.
    fn tip(&self) -> Option<gix::ObjectId> {
        self.repo.find_reference(self.reference.as_str()).ok()?.into_fully_peeled_id().ok().map(|id| id.detach())
    }

    /// The folder's files as a tree: (path relative to the folder → blob), written to the object store.
    /// A file whose size and modification time match the last look keeps its blob
    /// without being read (`quiet-stat.json` beside the repository, one per folder).
    fn worktree(&self) -> Result<BTreeMap<String, gix::ObjectId>> {
        let stat_path = self.repo.path().join(format!("quiet-stat-{}.json", self.reference.rsplit('/').next().unwrap_or("x")));
        let old: Stats = crate::vfs::read(&stat_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut stats = Stats::default();
        let mut files = BTreeMap::new();
        let mut ignores = self.root_ignores();
        self.walk(&self.folder, "", &mut ignores, &mut files, &old, &mut stats)?;
        if stats != old { let _ = crate::store::write_atomic(&stat_path, &serde_json::to_vec(&stats).unwrap_or_default()); }
        Ok(files)
    }

    fn walk(&self, dir: &Path, rel: &str, ignores: &mut Vec<crate::shown::Ignore>, out: &mut BTreeMap<String, gix::ObjectId>, old: &Stats, stats: &mut Stats) -> Result<()> {
        let Ok(rd) = crate::vfs::read_dir(dir) else { return Ok(()) };
        let mut names: Vec<(String, PathBuf, bool, u64, u64)> = vec![];
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(meta) = e.path().fs_symlink_metadata() else { continue };
            if meta.file_type().is_symlink() { continue }
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64);
            names.push((name, e.path(), meta.is_dir(), meta.len(), mtime));
        }
        let beside: Vec<String> = names.iter().map(|n| n.0.clone()).collect();
        let pushed = ignores.len();
        ignores.extend(crate::shown::Ignore::read(dir, &self.in_repo(rel), false, beside.iter().any(|n| n == ".gitignore")));
        let parent = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        for (name, path, is_dir, len, mtime) in names {
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if is_dir {
                if name == ".git" || name == crate::store::INTERNAL || crate::shown::skips_dir(&name, &parent, &beside) { continue }
                if crate::shown::ignored(ignores, &self.in_repo(&r), true) { continue }
                self.walk(&path, &r, ignores, out, old, stats)?;
            } else {
                if len > MAX_FILE || name == ".DS_Store" || name.ends_with(".tmp") || name.starts_with("~$") { continue }
                if crate::shown::ignored(ignores, &self.in_repo(&r), false) { continue }
                // Seen as it is now last time (and not just now: a write within the clock's tick could hide).
                let fresh = crate::time::now().saturating_mul(1_000_000_000).saturating_sub(mtime) < 2_000_000_000;
                let known = old.0.get(&r).filter(|s| s.0 == len && s.1 == mtime && !fresh).and_then(|s| gix::ObjectId::from_hex(s.2.as_bytes()).ok()).filter(|id| self.repo.has_object(*id));
                let id = match known {
                    Some(id) => id,
                    None => { let Ok(bytes) = crate::vfs::read(&path) else { continue }; self.repo.write_blob(&bytes)?.detach() }
                };
                stats.0.insert(r.clone(), (len, mtime, id.to_string()));
                out.insert(r, id);
            }
        }
        ignores.truncate(pushed);
        Ok(())
    }

    /// `rel` (relative to the folder) relative to the repository's top, which `.gitignore` rules speak of.
    fn in_repo(&self, rel: &str) -> String {
        if self.prefix.is_empty() { rel.to_string() } else if rel.is_empty() { self.prefix.clone() } else { format!("{}/{rel}", self.prefix) }
    }

    /// The user's repository's `info/exclude` and the `.gitignore`s above the
    /// folder, outermost first (ours has neither: only the folder's own, read on the way).
    fn root_ignores(&self) -> Vec<crate::shown::Ignore> {
        let Place::Theirs { git_dir, root, prefix } = &self.place else { return vec![] };
        let mut out = vec![];
        if let Ok(t) = crate::vfs::read_to_string(git_dir.join("info").join("exclude")) { out.push(crate::shown::Ignore::parse("", &t)); }
        let parts: Vec<&str> = prefix.split('/').filter(|p| !p.is_empty()).collect();
        let mut dir = root.clone();
        let mut rel = String::new();
        for part in &parts {
            // The `.gitignore`s of the folders above ours (the folder's own is read by `walk`).
            if let Ok(t) = crate::vfs::read_to_string(dir.join(".gitignore")) { out.push(crate::shown::Ignore::parse(&rel, &t)); }
            dir = dir.join(part);
            rel = if rel.is_empty() { part.to_string() } else { format!("{rel}/{part}") };
        }
        out
    }

    /// Whether file `rel` belongs in the history: not in `.git`, `.quiet/` or a
    /// skipped folder, not ignored, not over `MAX_FILE`.
    fn belongs(&self, rel: &str, len: u64) -> bool {
        if len > MAX_FILE { return false }
        let parts: Vec<&str> = rel.split('/').collect();
        let name = parts[parts.len() - 1];
        if name == ".DS_Store" || name.ends_with(".tmp") || name.starts_with("~$") { return false }
        let mut stack = self.root_ignores();
        let mut dir = self.folder.clone();
        let mut sofar = String::new();
        for (i, part) in parts[..parts.len() - 1].iter().enumerate() {
            if let Ok(t) = crate::vfs::read_to_string(dir.join(".gitignore")) { stack.push(crate::shown::Ignore::parse(&self.in_repo(&sofar), &t)); }
            let parent = if i == 0 { self.folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() } else { parts[i - 1].to_string() };
            if *part == ".git" || *part == crate::store::INTERNAL || crate::shown::skips_dir(part, &parent, &[]) { return false }
            sofar = if sofar.is_empty() { part.to_string() } else { format!("{sofar}/{part}") };
            if crate::shown::ignored(&stack, &self.in_repo(&sofar), true) { return false }
            dir = dir.join(part);
        }
        if let Ok(t) = crate::vfs::read_to_string(dir.join(".gitignore")) { stack.push(crate::shown::Ignore::parse(&self.in_repo(&sofar), &t)); }
        !crate::shown::ignored(&stack, &self.in_repo(rel), false)
    }

    /// Commit the folder as it is now, by `author`, if anything changed since
    /// our last commit. Returns the commit's id. Reads the whole folder (each
    /// file's blob kept by size and time, so only changed files are read);
    /// `commit_paths` when the changed files are known.
    pub fn commit(&self, author: &str, message: &str) -> Result<Option<String>> {
        let files = self.worktree()?;
        let tree = write_tree(&self.repo, &files)?;
        self.finish(tree, author, message)
    }

    /// Commit only `paths` (relative to the folder: written, created or gone)
    /// on top of our last commit; the rest as it was there. What the CLI wrote,
    /// what the app's watcher saw change.
    pub fn commit_paths(&self, author: &str, message: &str, paths: &[String]) -> Result<Option<String>> {
        self.commit_written(author, message, paths, &BTreeMap::new())
    }

    /// `commit_paths`, the files in `written` as those bytes rather than as the disk has them
    /// now: what a writer itself wrote, when another (the app merging an edit of the user's in)
    /// may have written the file again since. Theirs goes into the next commit.
    pub fn commit_written(&self, author: &str, message: &str, paths: &[String], written: &BTreeMap<String, Vec<u8>>) -> Result<Option<String>> {
        let Some(parent) = self.tip() else { return self.commit(author, message) };
        let mut files = self.files_at(Some(parent))?;
        for p in paths {
            let p = p.trim_start_matches('/');
            if let Some(bytes) = written.get(p) {
                if self.belongs(p, bytes.len() as u64) { files.insert(p.to_string(), self.repo.write_blob(bytes)?.detach()); }
                continue
            }
            let disk = self.folder.join(p);
            match disk.fs_symlink_metadata() {
                Ok(m) if m.is_file() && self.belongs(p, m.len()) => { let bytes = crate::vfs::read(&disk)?; files.insert(p.to_string(), self.repo.write_blob(&bytes)?.detach()); }
                // A folder written whole (an import): what is under it.
                Ok(m) if m.is_dir() => {
                    files.retain(|k, _| !k.starts_with(&format!("{p}/")));
                    let mut sub = BTreeMap::new();
                    let mut ignores = self.root_ignores();
                    self.walk(&disk, p, &mut ignores, &mut sub, &Stats::default(), &mut Stats::default())?;
                    files.extend(sub);
                }
                _ => { files.remove(p); files.retain(|k, _| !k.starts_with(&format!("{p}/"))); }
            }
        }
        let tree = write_tree(&self.repo, &files)?;
        self.finish(tree, author, message)
    }

    /// Write the commit for `tree` on our reference (none when it is the last one's).
    /// The reference is updated through git's lock file against the tip we read:
    /// with the user's own `git` holding it, or another writer ahead, this fails
    /// and the change goes into the next commit.
    fn finish(&self, tree: gix::ObjectId, author: &str, message: &str) -> Result<Option<String>> {
        // In the user's repository the folder sits at its path from the top, as in their own commits.
        let tree = self.prefix.rsplit('/').filter(|p| !p.is_empty()).try_fold(tree, |inner, part| -> Result<gix::ObjectId> {
            use gix::objs::tree::{Entry, EntryKind};
            Ok(self.repo.write_object(&gix::objs::Tree { entries: vec![Entry { mode: EntryKind::Tree.into(), filename: BString::from(part), oid: inner }] })?.detach())
        })?;
        let parent = self.tip();
        if let Some(p) = parent && self.repo.find_commit(p)?.tree_id()?.detach() == tree { return Ok(None) }
        let time = gix::date::Time::new(crate::time::now() as i64, 0);
        let sig = gix::actor::Signature { name: author.into(), email: EMAIL.into(), time };
        let mut buf = gix::date::parse::TimeBuf::default();
        let mut buf2 = gix::date::parse::TimeBuf::default();
        let id = self.repo.commit_as(sig.to_ref(&mut buf), sig.to_ref(&mut buf2), self.reference.as_str(), message, tree, parent)?;
        Ok(Some(id.to_string()))
    }

    /// Newest first: our commits, and the user's own (HEAD's first parents, those
    /// that touch the folder), up to `limit`; only those touching `path` if given.
    pub fn log(&self, limit: usize, path: Option<&str>) -> Result<Vec<Commit>> {
        let mut out = vec![];
        if let Some(tip) = self.tip() { self.walk_log(tip, true, limit, path, &mut out)?; }
        if matches!(self.place, Place::Theirs { .. }) && let Ok(head) = self.repo.head_id() { self.walk_log(head.detach(), false, limit, path, &mut out)?; }
        out.sort_by_key(|c| std::cmp::Reverse(c.time));
        out.dedup_by(|a, b| a.id == b.id);
        out.truncate(limit);
        Ok(out)
    }

    fn walk_log(&self, from: gix::ObjectId, ours: bool, limit: usize, path: Option<&str>, out: &mut Vec<Commit>) -> Result<()> {
        let mut id = Some(from);
        let mut n = 0;
        while let Some(c) = id {
            if n >= limit * 4 || out.len() >= limit * 2 { break }
            n += 1;
            let commit = self.repo.find_commit(c)?;
            let parent = commit.parent_ids().next().map(|p| p.detach());
            // The user's commits that leave the folder alone are not its history.
            let touches = match path {
                Some(p) => self.diff(parent, c)?.iter().any(|f| f.path == p),
                None => ours || self.subtree(Some(c))? != self.subtree(parent)?,
            };
            if touches {
                let message = commit.message_raw_sloppy().to_str_lossy().trim().to_string();
                let author = commit.author()?;
                let reverts = message.lines().find_map(|l| l.strip_prefix("Revert: ")).map(|s| s.trim().to_string());
                out.push(Commit { id: c.to_string(), author: author.name.to_str_lossy().to_string(), message, time: author.seconds(), ours, reverts });
            }
            id = parent;
        }
        Ok(())
    }

    /// The folder's tree in commit `c` (the prefix's subtree for the user's repository).
    fn subtree(&self, c: Option<gix::ObjectId>) -> Result<Option<gix::ObjectId>> {
        let Some(c) = c else { return Ok(None) };
        let tree = self.repo.find_commit(c)?.tree()?;
        if self.prefix.is_empty() { return Ok(Some(tree.id)) }
        Ok(tree.lookup_entry_by_path(&self.prefix)?.map(|e| e.object_id()))
    }

    /// Path → blob of the folder in commit `c`.
    fn files_at(&self, c: Option<gix::ObjectId>) -> Result<BTreeMap<String, gix::ObjectId>> {
        let mut out = BTreeMap::new();
        if let Some(t) = self.subtree(c)? { flatten(&self.repo, t, "", &mut out)?; }
        Ok(out)
    }

    fn diff(&self, from: Option<gix::ObjectId>, to: gix::ObjectId) -> Result<Vec<FileChange>> {
        let (a, b) = (self.files_at(from)?, self.files_at(Some(to))?);
        let mut out = vec![];
        for (p, id) in &b {
            match a.get(p) {
                None => out.push(FileChange { path: p.clone(), change: Change::Added, before: None, after: Some(id.to_string()) }),
                Some(old) if old != id => out.push(FileChange { path: p.clone(), change: Change::Modified, before: Some(old.to_string()), after: Some(id.to_string()) }),
                _ => {}
            }
        }
        for (p, id) in &a { if !b.contains_key(p) { out.push(FileChange { path: p.clone(), change: Change::Deleted, before: Some(id.to_string()), after: None }); } }
        out.sort_by(|x, y| x.path.cmp(&y.path));
        Ok(out)
    }

    /// The files commit `id` changed against its first parent.
    pub fn changes(&self, id: &str) -> Result<Vec<FileChange>> {
        let c = self.resolve(id)?;
        let parent = self.repo.find_commit(c)?.parent_ids().next().map(|p| p.detach());
        self.diff(parent, c)
    }

    /// A blob's bytes (`FileChange::before` / `after`).
    pub fn blob(&self, id: &str) -> Result<Vec<u8>> {
        let oid = gix::ObjectId::from_hex(id.as_bytes())?;
        Ok(self.repo.find_object(oid)?.detach().data)
    }

    /// A commit by its id or a unique prefix of it.
    fn resolve(&self, id: &str) -> Result<gix::ObjectId> {
        if let Ok(oid) = gix::ObjectId::from_hex(id.as_bytes()) { return Ok(oid) }
        let spec = self.repo.rev_parse_single(BStr::new(id.as_bytes())).with_context(|| format!("找不到提交 {id}"))?;
        Ok(spec.detach())
    }

    /// Undo commit `id`: each file it changed goes back to how it was before,
    /// where the file has not changed since. A file changed again since is left
    /// as it is and named in `conflicts` (`conflict` gives the three texts, for
    /// the user to choose), unless it is in `take`: then it goes back too.
    /// Commits the result by `author` as "撤回 …".
    pub fn revert(&self, id: &str, author: &str, take: &[String]) -> Result<Reverted> {
        let c = self.resolve(id)?;
        let mut done = Reverted::default();
        for f in self.changes(&c.to_string())? {
            let disk = self.folder.join(&f.path);
            let now = crate::vfs::read(&disk).ok();
            let after = f.after.as_deref().map(|b| self.blob(b)).transpose()?;
            let before = f.before.as_deref().map(|b| self.blob(b)).transpose()?;
            if now == after {
                match &before {
                    Some(bytes) => { if let Some(p) = disk.parent() { crate::vfs::create_dir_all(p)?; } crate::store::write_atomic(&disk, bytes)?; }
                    None => { let _ = crate::vfs::remove_file(&disk); }
                }
                done.restored.push(f.path);
                continue;
            }
            // Changed again since: the user chooses (`take`), nothing is merged behind their back.
            let _ = now;
            if take.contains(&f.path) {
                match &before {
                    Some(bytes) => { if let Some(p) = disk.parent() { crate::vfs::create_dir_all(p)?; } crate::store::write_atomic(&disk, bytes)?; }
                    None => { let _ = crate::vfs::remove_file(&disk); }
                }
                done.restored.push(f.path);
            } else {
                done.conflicts.push(f.path);
            }
        }
        let subject = self.repo.find_commit(c)?.message_raw_sloppy().lines().next().map(|l| l.to_str_lossy().to_string()).unwrap_or_default();
        done.commit = self.commit(author, &format!("Undo \"{subject}\"\n\nRevert: {c}"))?;
        Ok(done)
    }
}

/// Each file's size, modification time (ns) and blob at the last look.
#[derive(Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Stats(BTreeMap<String, (u64, u64, String)>);

/// A folder's library id (`.quiet/format.json`), what its history's reference and choices go by.
pub fn library_id(folder: &Path) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Marker { #[serde(default)] id: String }
    let m: Marker = serde_json::from_slice(&crate::vfs::read(folder.join(crate::store::INTERNAL).join("format.json")).ok()?).ok()?;
    (!m.id.is_empty()).then_some(m.id)
}

impl History {
    /// After a revert left `path` alone (changed again since): put it back as it was before
    /// commit `id` all the same (the conflict bar's 还原到改动前), as a commit of its own.
    pub fn take_back(&self, id: &str, path: &str, author: &str) -> Result<Option<String>> {
        let c = self.conflict(id, path)?;
        let disk = self.folder.join(path);
        match &c.before {
            Some(bytes) => { if let Some(p) = disk.parent() { crate::vfs::create_dir_all(p)?; } crate::store::write_atomic(&disk, bytes)?; }
            None => { let _ = crate::vfs::remove_file(&disk); }
        }
        let c = self.resolve(id)?;
        self.commit_paths(author, &format!("Undo {path}\n\nRevert: {c}"), &[path.to_string()])
    }
}

/// A revert's file the user must choose for: as the commit left it (`after`),
/// as it is now, as it was before the commit (what 撤回 would put back).
#[derive(Clone, Debug, PartialEq)]
pub struct RevertConflict { pub path: String, pub before: Option<Vec<u8>>, pub after: Option<Vec<u8>>, pub now: Option<Vec<u8>> }

impl History {
    /// The three texts of `path` for reverting commit `id` (`Reverted::conflicts`).
    pub fn conflict(&self, id: &str, path: &str) -> Result<RevertConflict> {
        let c = self.resolve(id)?;
        let f = self.changes(&c.to_string())?.into_iter().find(|f| f.path == path).ok_or_else(|| anyhow!("{path} 不在这次提交里"))?;
        Ok(RevertConflict {
            path: path.to_string(),
            before: f.before.as_deref().map(|b| self.blob(b)).transpose()?,
            after: f.after.as_deref().map(|b| self.blob(b)).transpose()?,
            now: crate::vfs::read(self.folder.join(path)).ok(),
        })
    }
}

fn reference(library_id: &str) -> String { format!("refs/quiet/history/{library_id}") }

/// Write the nested trees for `files` (path → blob) and return the top one.
fn write_tree(repo: &gix::Repository, files: &BTreeMap<String, gix::ObjectId>) -> Result<gix::ObjectId> {
    #[derive(Default)]
    struct Dir { files: BTreeMap<String, gix::ObjectId>, dirs: BTreeMap<String, Dir> }
    let mut top = Dir::default();
    for (path, id) in files {
        let mut d = &mut top;
        let mut parts: Vec<&str> = path.split('/').collect();
        let name = parts.pop().unwrap_or_default();
        for p in parts { d = d.dirs.entry(p.to_string()).or_default(); }
        d.files.insert(name.to_string(), *id);
    }
    fn write(repo: &gix::Repository, d: &Dir) -> Result<gix::ObjectId> {
        use gix::objs::tree::{Entry, EntryKind};
        let mut entries: Vec<Entry> = vec![];
        for (n, id) in &d.files { entries.push(Entry { mode: EntryKind::Blob.into(), filename: BString::from(n.as_str()), oid: *id }); }
        for (n, sub) in &d.dirs { entries.push(Entry { mode: EntryKind::Tree.into(), filename: BString::from(n.as_str()), oid: write(repo, sub)? }); }
        // Git's order: names compared as if a tree's had a trailing '/'.
        entries.sort();
        Ok(repo.write_object(&gix::objs::Tree { entries })?.detach())
    }
    write(repo, &top)
}

/// Path → blob for every file under tree `t`.
fn flatten(repo: &gix::Repository, t: gix::ObjectId, rel: &str, out: &mut BTreeMap<String, gix::ObjectId>) -> Result<()> {
    let tree = repo.find_tree(t)?;
    for e in tree.decode()?.entries.iter() {
        let name = e.filename.to_str_lossy();
        let path = if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") };
        if e.mode.is_tree() { flatten(repo, e.oid.to_owned(), &path, out)?; } else if e.mode.is_blob() { out.insert(path, e.oid.to_owned()); }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_say_what_a_commit_did() {
        assert_eq!(Kind::of(&start_message()), Kind::Start);
        assert_eq!(Kind::of(&outside_message()), Kind::Outside);
        let m = edit_message(&["周报.xml".into(), "a/b.md".into()]);
        assert!(m.starts_with("Edit 周报.xml and 1 more\n\n周报.xml\na/b.md\n\n"));
        assert_eq!(Kind::of(&m), Kind::Edit);
        assert_eq!(Kind::of("Undo \"Edit a.md\"\n\nRevert: abc"), Kind::Undo);
        // the first builds' Chinese subjects, and the user's own commits
        assert_eq!(Kind::of("改了 周报.xml\n\n周报.xml"), Kind::Edit);
        assert_eq!(Kind::of("开始记录这个文件夹的改动"), Kind::Start);
        assert_eq!(Kind::of("fix typo"), Kind::Other);
    }

    fn folder(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("quiet-git-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn commits_record_who_and_a_revert_undoes_one_round() {
        let f = folder("revert");
        std::fs::write(f.join("周报.md"), "# 周报\n\n第一段\n").unwrap();
        std::fs::create_dir_all(f.join(".quiet")).unwrap();
        std::fs::write(f.join(".quiet/meta.json"), "{}").unwrap();
        let h = History::init(&f, "lib1", false).unwrap();
        assert!(matches!(h.place(), Place::Inside(_)));
        assert!(h.commit("你", "我的编辑").unwrap().is_some());
        assert!(h.commit("你", "没变").unwrap().is_none(), "nothing changed, no commit");
        // An agent's round: edits one file, adds another.
        std::fs::write(f.join("周报.md"), "# 周报\n\n第一段\n\nAgent 加的一段\n").unwrap();
        std::fs::write(f.join("新建.md"), "new").unwrap();
        let agent = h.commit("Claude Code", "整理周报").unwrap().unwrap();
        let log = h.log(10, None).unwrap();
        assert_eq!(log[0].author, "Claude Code");
        assert_eq!(log[1].author, "你");
        let changes = h.changes(&agent).unwrap();
        assert_eq!(changes.iter().map(|c| (c.path.as_str(), c.change)).collect::<Vec<_>>(), [("周报.md", Change::Modified), ("新建.md", Change::Added)]);
        assert!(changes.iter().all(|c| !c.path.starts_with(".quiet")), ".quiet stays out");
        let r = h.revert(&agent, "你", &[]).unwrap();
        assert_eq!(r.restored.len(), 2);
        assert_eq!(std::fs::read_to_string(f.join("周报.md")).unwrap(), "# 周报\n\n第一段\n");
        assert!(!f.join("新建.md").exists());
        let log = h.log(10, None).unwrap();
        assert_eq!(log[0].reverts.as_deref(), Some(agent.as_str()));
        std::fs::remove_dir_all(&f).unwrap();
    }

    #[test]
    fn a_users_own_repository_keeps_its_branches_and_index() {
        let f = folder("theirs");
        let repo = gix::init(&f).unwrap();
        let head_before = std::fs::read_to_string(f.join(".git/HEAD")).unwrap();
        std::fs::write(f.join("a.md"), "a").unwrap();
        let h = History::open(&f, "lib2").unwrap().unwrap();
        assert!(matches!(h.place(), Place::Theirs { .. }));
        h.commit("Codex", "改 a").unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(f.join(".git/HEAD")).unwrap(), head_before, "HEAD untouched");
        assert!(!f.join(".git/index").exists(), "index untouched");
        assert!(repo.find_reference("refs/quiet/history/lib2").is_ok());
        std::fs::remove_dir_all(&f).unwrap();
    }

    /// `cargo test --release -p fdl_core --lib -- git_history::tests::bench --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_twenty_thousand_files() {
        let f = folder("bench");
        for d in 0..200 { let dir = f.join(format!("d{d}")); std::fs::create_dir_all(&dir).unwrap(); for i in 0..100 { std::fs::write(dir.join(format!("n{i}.md")), format!("# note {d} {i}\n\nsome text here {i}\n")).unwrap(); } }
        let h = History::init(&f, "bench", false).unwrap();
        let t = std::time::Instant::now(); h.commit("你", "first").unwrap(); eprintln!("first commit: {:?}", t.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let t = std::time::Instant::now(); assert!(h.commit("你", "none").unwrap().is_none()); eprintln!("nothing changed (full scan): {:?}", t.elapsed());
        std::fs::write(f.join("d7/n3.md"), "changed").unwrap();
        let t = std::time::Instant::now(); h.commit("Codex", "one").unwrap().unwrap(); eprintln!("one file changed (full scan): {:?}", t.elapsed());
        std::fs::write(f.join("d9/n4.md"), "changed too").unwrap();
        let t = std::time::Instant::now(); h.commit_paths("Codex", "one", &["d9/n4.md".to_string()]).unwrap().unwrap(); eprintln!("one file changed (known path): {:?}", t.elapsed());
        std::fs::remove_dir_all(&f).unwrap();
    }

    #[test]
    fn a_file_changed_again_since_is_a_conflict_unless_taken() {
        let f = folder("conflict");
        std::fs::write(f.join("a.md"), "one\n").unwrap();
        std::fs::write(f.join("b.md"), "x\n").unwrap();
        let h = History::init(&f, "libc", false).unwrap();
        h.commit("你", "start").unwrap();
        std::fs::write(f.join("a.md"), "one\nagent\n").unwrap();
        std::fs::write(f.join("b.md"), "x\nagent\n").unwrap();
        let agent = h.commit_paths("Codex", "agent", &["a.md".into(), "b.md".into()]).unwrap().unwrap();
        // The user writes in a.md afterwards.
        std::fs::write(f.join("a.md"), "one\nagent\nmine\n").unwrap();
        let r = h.revert(&agent, "你", &[]).unwrap();
        assert_eq!((r.restored.clone(), r.conflicts.clone()), (vec!["b.md".to_string()], vec!["a.md".to_string()]));
        assert_eq!(std::fs::read_to_string(f.join("a.md")).unwrap(), "one\nagent\nmine\n", "nothing merged behind the user's back");
        let c = h.conflict(&agent, "a.md").unwrap();
        assert_eq!((c.before.as_deref(), c.now.as_deref()), (Some(&b"one\n"[..]), Some(&b"one\nagent\nmine\n"[..])));
        let r = h.revert(&agent, "你", &["a.md".into()]).unwrap();
        assert_eq!(r.restored, ["a.md"]);
        assert_eq!(std::fs::read_to_string(f.join("a.md")).unwrap(), "one\n");
        std::fs::remove_dir_all(&f).unwrap();
    }

    #[test]
    fn the_users_ignores_hold_and_known_paths_commit_the_same_tree() {
        let f = folder("ignores");
        gix::init(&f).unwrap();
        std::fs::write(f.join(".git/info/exclude"), "private.md\n").unwrap();
        std::fs::create_dir_all(f.join("notes")).unwrap();
        std::fs::write(f.join(".gitignore"), "build/\n").unwrap();
        std::fs::write(f.join("notes/.gitignore"), "draft-*\n").unwrap();
        for p in ["notes/a.md", "notes/draft-1.md", "notes/private.md"] { std::fs::write(f.join(p), p).unwrap(); }
        std::fs::create_dir_all(f.join("notes/build")).unwrap();
        std::fs::write(f.join("notes/build/x.md"), "x").unwrap();
        // The library is the repository's subfolder `notes`.
        let h = History::open(&f.join("notes"), "libi").unwrap().unwrap();
        let first = h.commit("你", "first").unwrap().unwrap();
        let paths: Vec<String> = h.changes(&first).unwrap().into_iter().map(|c| c.path).collect();
        assert_eq!(paths, [".gitignore", "a.md"]);
        std::fs::write(f.join("notes/a.md"), "changed").unwrap();
        std::fs::write(f.join("notes/draft-2.md"), "ignored").unwrap();
        let by_paths = h.commit_paths("Codex", "known", &["a.md".into(), "draft-2.md".into()]).unwrap().unwrap();
        assert_eq!(h.changes(&by_paths).unwrap().len(), 1, "draft-2 stays out");
        assert!(h.commit("你", "full").unwrap().is_none(), "a full look finds the same tree");
        std::fs::remove_dir_all(&f).unwrap();
    }

    #[test]
    fn a_folder_nobody_answered_for_gets_nothing() {
        let f = folder("nothing");
        std::fs::write(f.join("a.md"), "a").unwrap();
        let id = format!("never-{}", uuid::Uuid::new_v4());
        assert!(matches!(decide(&f, &id, false).unwrap(), Decision::Ask));
        assert!(!f.join(".git").exists() && !external_dir(&id).exists());
        std::fs::remove_dir_all(&f).unwrap();
    }

    #[test]
    fn the_scan_and_cloud_sync_leave_git_alone() {
        assert!(!crate::remote::engine::synced(".git/HEAD"));
        assert!(!crate::remote::engine::synced("notes/.git/objects/ab/cd"));
        assert!(crate::shown::skips_dir(".git", "", &[]));
    }

    #[test]
    fn cloud_folders_keep_their_repository_outside() {
        assert!(cloud_kept(Path::new("/Users/a/Library/Mobile Documents/com~apple~CloudDocs/Notes"), false));
        assert!(cloud_kept(Path::new("/Users/a/Dropbox/Notes"), false));
        assert!(cloud_kept(Path::new("C:\\Users\\a\\OneDrive\\Notes"), false));
        assert!(cloud_kept(Path::new("/Users/a/Documents/Notes"), true), "Quiet's own sync");
        assert!(!cloud_kept(Path::new("/Users/a/Documents/Notes"), false));
    }

    #[test]
    fn big_files_ignored_files_and_skipped_folders_stay_out() {
        let f = folder("out");
        std::fs::write(f.join(".gitignore"), "secret.md\n").unwrap();
        std::fs::write(f.join("secret.md"), "x").unwrap();
        std::fs::write(f.join("ok.md"), "x").unwrap();
        std::fs::create_dir_all(f.join("node_modules")).unwrap();
        std::fs::write(f.join("node_modules/x.js"), "x").unwrap();
        let big = std::fs::File::create(f.join("movie.mp4")).unwrap();
        big.set_len(MAX_FILE + 1).unwrap();
        let h = History::init(&f, "lib3", false).unwrap();
        let id = h.commit("你", "first").unwrap().unwrap();
        let paths: Vec<String> = h.changes(&id).unwrap().into_iter().map(|c| c.path).collect();
        assert_eq!(paths, [".gitignore", "ok.md"]);
        std::fs::remove_dir_all(&f).unwrap();
    }
}
