use super::*;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}
pub fn root() -> PathBuf {
    std::env::var_os("PORT_STORE_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("Library/Application Support/PortFactory/Stores"))
}
pub fn private(dir: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    ensure!(!dir.is_symlink(), "store directory cannot be a symlink");
    Ok(())
}
pub fn temp() -> Result<TempDirGuard> {
    let t = TempDirGuard::beside(&std::env::temp_dir().join("port-store"))?;
    fs::set_permissions(t.path(), fs::Permissions::from_mode(0o700))?;
    Ok(t)
}
pub fn read(file: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}
pub fn write(file: &Path, value: &Value) -> Result<()> {
    let t = TempDirGuard::beside(file)?;
    let p = t.path().join("data");
    let f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&p)?;
    serde_json::to_writer_pretty(f, value)?;
    fs::rename(p, file)?;
    Ok(())
}
pub fn remove(p: &Path) -> Result<()> {
    match fs::remove_file(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => Ok(r?),
    }
}
pub fn directories(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| d.file_type().is_ok_and(|f| f.is_dir()))
        .map(|d| d.path())
        .collect();
    dirs.sort();
    dirs
}
pub fn downloads(store: &str) -> Vec<PathBuf> {
    let parent = crate::runtime_sdk::env_path("PORT_GAMES_DIR").unwrap_or_else(|| home().join("Games/PortFactory"));
    let mut dirs = vec![parent.join(store)];
    if store == "steam" {
        let legacy = parent.join("Steam");
        if legacy.is_dir() && legacy.canonicalize().ok() != dirs[0].canonicalize().ok() {
            dirs.push(legacy)
        }
    }
    dirs
}
pub fn managed(store: &str) -> Vec<(PathBuf, Value)> {
    downloads(store)
        .iter()
        .flat_map(|d| directories(d))
        .filter_map(|d| {
            let m = read(&d.join(lib::ACQUIRE_MANIFEST_FILENAME)).ok()?;
            (m["store"] == store).then_some((d, m))
        })
        .collect()
}
pub struct Profile<'a> {
    pub r: &'a Request,
    pub name: String,
    pub dir: PathBuf,
}
impl<'a> Profile<'a> {
    pub fn new(r: &'a Request) -> Result<Self> {
        let base = root().join(&r.store);
        let active = read(&base.join("active.json")).unwrap_or_default();
        let name = r
            .user
            .clone()
            .or_else(|| {
                if r.store == "steam" {
                    steam_user()
                } else {
                    None
                }
            })
            .or_else(|| active["account"].as_str().map(String::from))
            .unwrap_or_else(|| "default".into());
        identifier(&name)?;
        let dir = base.join("profiles").join(&name);
        ensure!(!dir.is_symlink(), "invalid profile directory");
        Ok(Self { r, name, dir })
    }
    pub fn known(&self) -> Vec<String> {
        directories(&root().join(&self.r.store).join("profiles"))
            .iter()
            .filter(|d| d.join("session.json").is_file())
            .filter_map(|d| Some(d.file_name()?.to_str()?.into()))
            .collect()
    }
    pub fn activate(&self) -> Result<Value> {
        let data = json!({"store":self.r.store,"account":self.name});
        write(&root().join(&self.r.store).join("active.json"), &data)?;
        Ok(data)
    }
    pub fn save(&self, data: Value) -> Result<()> {
        private(&self.dir)?;
        write(&self.dir.join("session.json"), &data)?;
        self.activate()?;
        Ok(())
    }
    pub fn clear(&self) -> Result<Value> {
        remove(&self.dir.join("session.json"))?;
        let active = root().join(&self.r.store).join("active.json");
        if read(&active).is_ok_and(|v| v["account"] == self.name) {
            remove(&active)?;
        }
        Ok(json!({"store":self.r.store,"logged_in":false,"account":self.name}))
    }
}
