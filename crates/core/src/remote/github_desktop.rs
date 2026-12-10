//! Windows GitHub binding. Only the repository and local sync preferences go to disk;
//! the fine-grained token stays in Windows Credential Manager.

use super::{Error, GitHub, Result, SyncRemote, UreqHttp, cloud::local::Home, engine::{self, Dir, Folder, Local, Outcome, State}};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap, fs, os::windows::fs::MetadataExt, path::{Component, Path, PathBuf}};

#[derive(Clone, Serialize, Deserialize)]
pub struct Binding { pub key: String, pub repo: String, id: u64, pub auto: bool }

const LIMIT: u64 = 25 * 1024 * 1024; // GitHub's base64 JSON responses must fit UreqHttp's 40 MB cap.
fn local(e: impl std::fmt::Display) -> Error { Error::Local(e.to_string()) }
fn config() -> PathBuf { crate::store::local_data_dir().join("github-desktop.json") }
fn state_dir(key: &str) -> PathBuf { crate::store::local_data_dir().join("sync").join(key) }
fn valid_key(key: &str) -> bool { !key.is_empty() && key.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)) }

pub fn repository(input: &str) -> Option<String> {
    let s = input.trim().trim_end_matches('/');
    let s = s.strip_prefix("https://github.com/").unwrap_or(s);
    let (owner, repo) = s.split_once('/')?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let chars = |s: &str, allowed: &[u8]| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || allowed.contains(&c));
    if owner.len() > 39 || repo.len() > 100 || !chars(owner, b"-") || !chars(repo, b"-_.") || matches!(repo, "." | "..") { return None }
    Some(format!("{owner}/{repo}").to_ascii_lowercase())
}

fn entry(repo: &str) -> Result<keyring::Entry> {
    // Scripted and cargo test runs must not touch the user's actual credential store.
    if cfg!(test) || std::env::var_os("QUIET_MD_HOME").is_some() {
        return Err(local("GitHub credentials are unavailable in temporary libraries"))
    }
    keyring::Entry::new("quiet-github-sync", repo).map_err(local)
}

impl Binding {
    pub fn load() -> Result<Option<Self>> {
        match fs::read(config()) {
            Ok(b) => {
                let v: Self = serde_json::from_slice(&b).map_err(local)?;
                if !valid_key(&v.key) || repository(&v.repo).as_deref() != Some(&v.repo) { return Err(local("invalid GitHub sync settings")) }
                Ok(Some(v))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(local(e)),
        }
    }

    pub fn save(&self) -> Result<()> {
        let p = config();
        fs::create_dir_all(p.parent().unwrap()).map_err(local)?;
        crate::store::write_atomic(&p, &serde_json::to_vec_pretty(self).map_err(local)?).map_err(local)
    }

    pub fn bind(key: &str, path: &Path, repo: &str, token: &str, binding: Option<&Self>) -> Result<Self> {
        if !valid_key(key) || repository(repo).as_deref() != Some(repo) { return Err(local("invalid folder or repository")) }
        if !token.starts_with("github_pat_") || token.len() > 256 || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(Error::Auth("fine-grained token required".into()))
        }
        let home = Home::new();
        let _lock = home.folder_lock(key, false)?.ok_or_else(|| local("folder sync is busy"))?;
        check_folder(&home, key, path)?;
        let dir = state_dir(key);
        let state = State::load(&dir)?;
        let remote = GitHub::github_com(UreqHttp::new(None), repo, token);
        let (id, branch) = remote.private_repository()?;
        remote.head(&branch)?;
        if let Some(b) = binding {
            if b.key != key || b.repo != repo || b.id != id || state.repo != repo || state.branch.is_empty() {
                return Err(local("the saved repository no longer matches this connection"))
            }
            entry(repo)?.set_password(token).map_err(local)?;
            return Ok(b.clone())
        }
        if home.other_sync(key) || !state.repo.is_empty() { return Err(local("this folder already has GitHub sync state")) }
        let b = Self { key: key.into(), repo: repo.into(), id, auto: false };
        let credential = entry(repo)?;
        credential.set_password(token).map_err(local)?;
        let r = State::new(repo, &branch).save(&dir).and_then(|()| b.save());
        if let Err(e) = r {
            let _ = fs::remove_file(dir.join("github.json"));
            let _ = credential.delete_credential();
            return Err(e)
        }
        Ok(b)
    }

    pub fn disconnect(&self) -> Result<()> {
        let home = Home::new();
        let _lock = home.folder_lock(&self.key, false)?.ok_or_else(|| local("folder sync is busy"))?;
        let p = state_dir(&self.key);
        let current = p.join("github.json");
        let backup = p.join(format!("github-disconnected-{}.json", uuid::Uuid::new_v4()));
        let credential = entry(&self.repo)?;
        match credential.delete_credential() { Ok(()) | Err(keyring::Error::NoEntry) => {}, Err(e) => return Err(local(e)) }
        let moved = current.is_file();
        if moved { fs::rename(&current, &backup).map_err(local)? }
        if let Err(e) = fs::remove_file(config()) {
            if moved { let _ = fs::rename(&backup, &current); }
            return Err(local(e))
        }
        Ok(())
    }

    pub fn sync(&self, path: &Path, merge: bool) -> Result<Outcome> {
        let home = Home::new();
        let _lock = home.folder_lock(&self.key, false)?.ok_or_else(|| local("folder sync is busy"))?;
        check_folder(&home, &self.key, path)?;
        let dir = state_dir(&self.key);
        let state = State::load(&dir)?;
        if state.repo != self.repo || state.branch.is_empty() { return Err(local("GitHub sync state does not match the connection")) }
        let token = entry(&self.repo)?.get_password().map_err(|_| Error::Auth("missing GitHub token".into()))?;
        let remote = GitHub::github_com(UreqHttp::new(None), &self.repo, &token);
        let (id, _) = remote.private_repository()?;
        if id != self.id { return Err(Error::Auth("GitHub repository changed".into())) }
        let conflict = |s: &str| {
            let slash = s.rfind('/').map_or(0, |i| i + 1);
            let split = s[slash..].rfind('.').filter(|i| *i > 0).map_or(s.len(), |i| slash + i);
            format!("{} (GitHub 冲突){}", &s[..split], &s[split..])
        };
        let message = |paths: &[String]| format!("Quiet: sync {} files", paths.len());
        let mut opt = engine::Options::new(&conflict, &message);
        opt.merger = &engine::KeepBoth;
        opt.too_large = LIMIT;
        if merge { opt.first = engine::First::Merge }
        engine::sync(&Checked { dir: Dir(path.into()), seen: RefCell::default() }, &remote, &dir, &opt)
    }
}

fn check_folder(home: &Home, key: &str, path: &Path) -> Result<()> {
    if !path.is_dir() || path.join(".git").exists() { return Err(local("select a notebook folder, not a Git working tree")) }
    if home.load().folders.iter().any(|l| l.key == key || path.starts_with(&l.path) || l.path.starts_with(path)) {
        return Err(local("Quiet Cloud already syncs this folder"))
    }
    Ok(())
}

/// A disk scan must not let a slow network replace local edits made after the scan.
/// Take the same short write lock as Store only for a local mutation, never over HTTP.
struct Checked { dir: Dir, seen: RefCell<BTreeMap<String, (u64, u128)>> }
fn stamp(m: &fs::Metadata) -> (u64, u128) {
    (m.len(), m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos()))
}

impl Checked {
    fn inspect(&self, name: &str) -> Result<Option<fs::Metadata>> {
        let mut p = self.dir.0.clone();
        let mut current = fs::symlink_metadata(&p).map_err(local)?;
        if current.file_attributes() & 0x400 != 0 || !current.is_dir() { return Err(local("unsafe library path")) }
        for part in Path::new(name).components() {
            let Component::Normal(part) = part else { return Err(local("unsafe sync path")) };
            if part.to_string_lossy().contains(':') { return Err(local("unsafe sync path")) }
            p.push(part);
            current = match fs::symlink_metadata(&p) {
                Ok(m) if m.file_attributes() & 0x400 == 0 => m,
                Ok(_) => return Err(local("symlinks and junctions cannot receive synced files")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(local(e))
            };
        }
        Ok(Some(current))
    }

    fn edit(&self, p: &str, f: impl FnOnce() -> Result<()>) -> Result<()> {
        crate::store::Store::github_write_lock(&self.dir.0, || {
            let before = self.inspect(p)?.map(|m| stamp(&m));
            if engine::marked_folder(p).is_none() && before != self.seen.borrow().get(p).copied() {
                return Err(local("a local file changed during sync"))
            }
            f()?;
            if let Some(m) = self.inspect(p)? { self.seen.borrow_mut().insert(p.into(), stamp(&m)); }
            else { self.seen.borrow_mut().remove(p); }
            Ok(())
        })
    }
}

impl Folder for Checked {
    fn list(&self) -> Result<Vec<Local>> {
        self.inspect("")?;
        let files = self.dir.list()?;
        *self.seen.borrow_mut() = files.iter().map(|f| (f.path.clone(), (f.size, f.modified))).collect();
        Ok(files)
    }
    fn read(&self, p: &str) -> Result<Vec<u8>> { self.inspect(p)?; self.dir.read(p) }
    fn write(&self, p: &str, bytes: &[u8]) -> Result<()> { self.edit(p, || self.dir.write(p, bytes)) }
    fn remove(&self, p: &str) -> Result<()> { self.edit(p, || self.dir.remove(p)) }
    fn exists(&self, p: &str) -> bool { self.dir.exists(p) }
    fn write_parts(&self, p: &str, fill: &mut dyn FnMut(&mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()>) -> Result<()> {
        let mut bytes = vec![];
        fill(&mut |b| { bytes.extend_from_slice(b); Ok(()) })?;
        self.write(p, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("quiet-github-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

    #[test]
    fn repository_addresses() {
        assert_eq!(repository(" https://github.com/Mine/Notes.git/ ").as_deref(), Some("mine/notes"));
        assert_eq!(repository("mine/notes").as_deref(), Some("mine/notes"));
        for s in ["http://github.com/a/b", "https://github.com.evil/a/b", "git@github.com:a/b", "a/b?x=1", "a/..", "a/b/c", "a/%2e"] {
            assert_eq!(repository(s), None, "{s}");
        }
    }

    #[test]
    fn requires_a_private_writable_repository() {
        struct Meta(&'static str);
        impl super::super::Http for Meta {
            fn send(&self, r: super::super::Request) -> Result<super::super::Response> {
                assert_eq!(r.method, "GET");
                assert_eq!(r.url, "https://api.github.com/repos/example/notes");
                assert!(r.body.is_none());
                Ok(super::super::Response { status: 200, body: self.0.as_bytes().to_vec(), ..Default::default() })
            }
        }
        let check = |json| GitHub::github_com(Meta(json), "example/notes", "test-token").private_repository();
        assert_eq!(check(r#"{"id":42,"private":true,"visibility":"private","default_branch":"notes","permissions":{"push":true}}"#), Ok((42, "notes".into())));
        for (json, message) in [
            (r#"{"private":false,"visibility":"public"}"#, "repository is public"),
            (r#"{"private":true,"visibility":"internal"}"#, "repository is internal"),
            (r#"{"private":true}"#, "repository visibility unverified"),
            (r#"{"private":false,"visibility":"private"}"#, "repository visibility unverified"),
            (r#"{"private":true,"visibility":"private","archived":true}"#, "repository is archived"),
            (r#"{"private":true,"visibility":"private","permissions":{"push":false}}"#, "repository must allow writes"),
        ] {
            assert_eq!(check(json), Err(Error::Auth(message.into())));
        }
    }

    #[test]
    fn two_devices_transfer_attachments_and_keep_conflict_copies() {
        let temp = Temp::new();
        let root = &temp.0;
        let a = Checked { dir: Dir(root.join("a")), seen: RefCell::default() };
        let b = Checked { dir: Dir(root.join("b")), seen: RefCell::default() };
        for f in [&a, &b] { fs::create_dir_all(f.dir.0.join(".assets")).unwrap(); }
        fs::create_dir(b.dir.0.join(".quiet")).unwrap();
        fs::write(b.dir.0.join(".quiet/format.json"), br#"{"format":6,"id":"device-b"}"#).unwrap();
        fs::write(a.dir.0.join("note.md"), b"# note\n\n![test](.assets/test.png)\n").unwrap();
        fs::write(a.dir.0.join(".assets/test.png"), b"image bytes").unwrap();
        let ra = root.join("state-a");
        let rb = root.join("state-b");
        for d in [&ra, &rb] { State::new("example/notes", "main").save(d).unwrap(); }
        let remote = super::super::FakeRemote::new();
        let mut opt = engine::Options::new(&|_| "note (conflict).md".into(), &|_| "sync".into());
        opt.merger = &engine::KeepBoth;
        engine::sync(&a, &remote, &ra, &opt).unwrap();
        assert!(!engine::sync(&b, &remote, &rb, &opt).unwrap().needs_choice);
        assert_eq!(fs::read(b.dir.0.join(".assets/test.png")).unwrap(), b"image bytes");
        fs::write(a.dir.0.join("note.md"), b"from A").unwrap();
        fs::write(b.dir.0.join("note.md"), b"from B").unwrap();
        engine::sync(&a, &remote, &ra, &opt).unwrap();
        let out = engine::sync(&b, &remote, &rb, &opt).unwrap();
        assert_eq!(out.conflicts.len(), 1);
        assert_eq!(fs::read(b.dir.0.join("note.md")).unwrap(), b"from B");
        assert_eq!(fs::read(b.dir.0.join("note (conflict).md")).unwrap(), b"from A");
    }

    #[test]
    fn disk_edit_after_scan_is_not_overwritten() {
        let temp = Temp::new();
        let f = Checked { dir: Dir(temp.0.clone()), seen: RefCell::default() };
        let note = temp.0.join("note.md");
        fs::write(&note, b"before").unwrap();
        f.list().unwrap();
        fs::write(&note, b"new local edit").unwrap();
        assert!(f.write("note.md", b"remote").is_err());
        assert_eq!(fs::read(&note).unwrap(), b"new local edit");
    }
}
