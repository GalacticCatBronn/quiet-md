//! Where Feishu's app secret and sign-in are kept: the system keychain (`md.quiet.feishu`), or
//! a file of this app's data when `QUIET_CLOUD_HOME` points cloud sync at a folder of its own
//! (the local preview, test runs: they never ask the keychain, as cloud sync doesn't there).

use fdl_core::remote::feishu::auth::Secrets;
use fdl_core::remote::feishu::{Error, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct FileSecrets { path: PathBuf, lock: Mutex<()> }

impl FileSecrets {
    pub fn new(path: PathBuf) -> Self { FileSecrets { path, lock: Mutex::new(()) } }
    fn read(&self) -> BTreeMap<String, String> { std::fs::read(&self.path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() }
    fn write(&self, m: &BTreeMap<String, String>) -> Result<()> {
        let local = |e: std::io::Error| Error::Local(format!("{}: {e}", self.path.display()));
        if let Some(d) = self.path.parent() { std::fs::create_dir_all(d).map_err(local)? }
        let tmp = self.path.with_extension("part");
        std::fs::write(&tmp, serde_json::to_vec(m).unwrap_or_default()).map_err(local)?;
        #[cfg(unix)]
        { use std::os::unix::fs::PermissionsExt; let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)); }
        std::fs::rename(&tmp, &self.path).map_err(local)
    }
}

impl Secrets for FileSecrets {
    fn get(&self, key: &str) -> Option<String> { let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner()); self.read().get(key).cloned() }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.read();
        m.insert(key.into(), value.into());
        self.write(&m)
    }
    fn delete(&self, key: &str) {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = self.read();
        if m.remove(key).is_some() { let _ = self.write(&m); }
    }
}
