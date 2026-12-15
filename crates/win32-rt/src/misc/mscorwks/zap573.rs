//! Workstation CLR 2.0 AMD64, mscorwks 06e118566b348194... .
//! Zapper::EnumerateFusionCache (6ebc60) uses the registry-backed
//! CNgenIndex, not the download cache or the CLR 4 GAC.
mod index;
mod lifetime;
pub(super) use lifetime::{default_zapper, Zapper};
pub use lifetime::{LegacyNGenCreateZapper, LegacyNGenFreeZapper};

use super::shadow562::{argument, parse_custom_display_name, validate_simple_name};
use crate::kernel32::{
    file::{staging::FixedDirectory, win_attrs},
    sysinfo::WINDOWS_DIR,
};
use crate::path;
use crate::types::{err, E_INVALIDARG, E_NOTIMPL, HANDLE, HRESULT, S_FALSE, S_OK};

const E_HANDLE: HRESULT = 0x80070006u32 as i32;

fn hr(code: u32) -> HRESULT {
    (0x80070000 | code) as i32
}

// Only simple names and complete, unescaped display names. Do not treat
// an existing file or directory as a display name: those use the CLR
// metadata reader or a recursive filesystem search.
struct Filter<'a> {
    name: &'a str,
    identity: Option<String>,
}

impl<'a> Filter<'a> {
    fn parse(text: &'a str) -> Result<Self, HRESULT> {
        let mut parts = text.split(',').map(str::trim);
        let name = parts.next().ok_or(E_INVALIDARG)?;
        validate_simple_name(name).map_err(|_| E_INVALIDARG)?;
        if !text.contains(',') {
            return Ok(Self {
                name,
                identity: None,
            });
        }
        let mut fields = [None; 3];
        for part in parts {
            let (key, value) = part.split_once('=').ok_or(E_INVALIDARG)?;
            let i = ["Version", "Culture", "PublicKeyToken"]
                .iter()
                .position(|k| key.trim().eq_ignore_ascii_case(k))
                .ok_or(E_NOTIMPL)?;
            if fields[i].replace(value.trim()).is_some() {
                return Err(E_INVALIDARG);
            }
        }
        let [Some(version), Some(culture), Some(token)] = fields else {
            return Err(E_NOTIMPL);
        };
        if culture.is_empty() || token.is_empty() {
            return Err(E_INVALIDARG);
        }
        let culture = if culture.eq_ignore_ascii_case("neutral") {
            ""
        } else {
            culture
        };
        let token = if token.eq_ignore_ascii_case("null") {
            ""
        } else {
            token
        };
        let identity = format!("{name},{version},{culture},{token}");
        parse_custom_display_name(&identity).map_err(|_| E_INVALIDARG)?;
        Ok(Self {
            name,
            identity: Some(identity),
        })
    }

    fn matches(&self, name: &str, display: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
            && self.identity.as_ref().is_none_or(|identity| {
                let end = display
                    .match_indices(',')
                    .nth(3)
                    .map_or(display.len(), |(i, _)| i);
                identity.eq_ignore_ascii_case(&display[..end])
            })
    }
}

fn optional<T>(value: Result<T, u32>) -> Result<Option<T>, HRESULT> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => Ok(None),
        Err(e) => Err(hr(e)),
    }
}

// CLR2 InitializeFusion (ee8e0), SetRootCachePath (227584). The marker
// belongs beside the runtime DLL, not the application. Restrict Zappers to
// the default store rather than search it when a different one was selected.
fn require_default_store() -> Result<(), HRESULT> {
    if crate::process::get_env("BindingConfiguration").is_some_and(|s| !s.is_empty()) {
        return Err(E_NOTIMPL);
    }
    let mut ifeo = None;
    if let Some(loader) = crate::try_loader() {
        let exe = loader.module_path(None).ok_or(E_NOTIMPL)?;
        let name = exe.rsplit(['\\', '/']).next().ok_or(E_NOTIMPL)?;
        ifeo = Some(format!(
            r"Software\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{name}"
        ));
        let runtime = loader
            .get_module_handle(Some("mscorwks.dll"))
            .and_then(|h| loader.module_path(Some(h)))
            .ok_or(E_NOTIMPL)?;
        let (parent, _) = runtime.rsplit_once('\\').ok_or(E_NOTIMPL)?;
        let root = path::fixed_mount_root(parent).ok_or(E_NOTIMPL)?;
        if let Some(dir) = optional(FixedDirectory::open(parent, &root))? {
            if dir.regular_child_exists("fusion.localgac").map_err(hr)? {
                return Err(E_NOTIMPL);
            }
        }
    }
    let overridden = crate::advapi32::with_machine_registry(|view| {
        view.value(r"Software\Microsoft\Fusion", "CacheLocation")
            .is_some()
            || ifeo
                .as_ref()
                .is_some_and(|k| view.value(k, "BindingConfiguration").is_some())
    })
    .map_err(hr)?;
    if overridden {
        Err(E_NOTIMPL)
    } else {
        Ok(())
    }
}

// GetZapDirFromName (13dc14), BinToUnicodeHex (133470), and
// QueryAssemblyNativeImageInfo (27b204). The filename is NOT abbreviated.
fn probe_manifest(root: &FixedDirectory, name: &str, mvid: &[u8; 16]) -> Result<(), HRESULT> {
    let leaf = if name.len() > 20 {
        format!("{}#", &name[..19])
    } else {
        name.to_owned()
    };
    let Some(dir) = optional(root.child(&leaf))? else {
        return Ok(());
    };
    let id = format!("{:032x}", u128::from_be_bytes(*mvid));
    let Some(dir) = optional(dir.child(&id))? else {
        return Ok(());
    };
    if !dir
        .regular_child_exists(&format!("{name}.ni.dll"))
        .map_err(hr)?
    {
        dir.regular_child_exists(&format!("{name}.ni.exe"))
            .map_err(hr)?;
    }
    Ok(())
}

fn enumerate(text: Option<&str>, zap_set: Option<&str>) -> Result<bool, HRESULT> {
    let filter = text.map(Filter::parse).transpose()?;
    // Workers retain their Zapper across calls. Refuse a changed store
    // even when there is no default index or sentinel to inspect.
    require_default_store()?;
    if let Some(text) = text {
        let full = path::absolute(text);
        if path::fixed_mount_root(&full).is_none() || optional(win_attrs(&full))?.is_some() {
            return Err(E_NOTIMPL);
        }
    }
    let Some(index) = index::latest()? else {
        return Ok(false);
    };
    let cache = format!(r"{WINDOWS_DIR}\assembly\NativeImages_v2.0.50727_64");
    let mount = path::fixed_mount_root(&cache).ok_or(E_NOTIMPL)?;
    let Some(dir) = optional(FixedDirectory::open(&cache, &mount))? else {
        return Ok(false);
    };
    let Some(pin) = optional(dir.lock_reader(&format!("index{index:x}.dat")))? else {
        return Ok(false);
    };
    let entries = index::entries(index, filter.as_ref().map(|f| f.name))?;
    let mut found = false;
    for entry in entries {
        let name = parse_custom_display_name(&entry.display)?;
        if filter
            .as_ref()
            .is_some_and(|f| !f.matches(&name, &entry.display))
            || zap_set.is_some_and(|prefix| !entry.config.starts_with(prefix))
        {
            continue;
        }
        // 6ec203 increments the count BEFORE GetManifestModulePathFromAssemblyName.
        // Missing paths are counted; other probe errors abort the enumeration.
        found = true;
        probe_manifest(&dir, &name, &entry.mvid)?;
    }
    dir.verify_reader(&pin).map_err(hr)?;
    Ok(found)
}

// CCorSvcWorker::DisplayNativeImages (77a340) treats zero matches as
// success. A match would require PrintFusionCacheEntry and a logger.
pub(super) unsafe fn display(zapper: &Zapper, name: *const u16) -> HRESULT {
    let text = if name.is_null() {
        None
    } else {
        match argument(name) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    match enumerate(text.as_deref(), zapper.zap_set.as_deref()) {
        Ok(false) => S_OK,
        Ok(true) => E_NOTIMPL,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn LegacyNGenTryEnumerateFusionCache(
    handle: HANDLE,
    name: *const u16,
    print: u8,
    delete: u8,
) -> HRESULT {
    let Some(zapper) = lifetime::acquire(handle) else {
        return E_HANDLE;
    };
    if print != 0 || delete != 0 {
        return E_NOTIMPL;
    }
    let text = if name.is_null() {
        None
    } else {
        match argument(name) {
            Ok(value) => Some(value),
            Err(e) => return e,
        }
    };
    match enumerate(text.as_deref(), zapper.zap_set.as_deref()) {
        Ok(true) => S_OK,
        Ok(false) => S_FALSE,
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_filters_include_identity_and_reject_paths() {
        let f =
            Filter::parse("Sample, Version=1.2.3.4, Culture=neutral, PublicKeyToken=null").unwrap();
        assert!(f.matches("sample", "sample,1.2.3.4,,,AMD64"));
        assert!(!f.matches("Sample", "Sample,1.2.3.4,,b77a5c561934e089"));
        assert!(!f.matches("Sample", "Sample,1.2.3.5,,"));
        assert!(Filter::parse("Sample")
            .unwrap()
            .matches("sample", "sample,2.3.4.5,,"));
        for bad in [
            "",
            "..",
            "a.dll",
            r"C:\a",
            "a, Version=1.2.3.4, Version=2.0.0.0",
        ] {
            assert!(Filter::parse(bad).is_err());
        }
    }

    #[test]
    fn sentinel_replacement_is_detected_and_manifest_links_are_rejected() {
        use std::fs;
        let mount = path::tests::temp_mount(r"Q:\zap573");
        let root = mount.root.join("cache");
        let name = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut id = [0; 16];
        id[0] = 0xab;
        id[15] = 0xcd;
        let dir = root.join("ABCDEFGHIJKLMNOPQRS#/ab0000000000000000000000000000cd");
        fs::create_dir_all(&dir).unwrap();
        fs::write(root.join("index1a.dat"), []).unwrap();
        let cache = FixedDirectory::open(r"Q:\zap573\cache", &mount.root).unwrap();
        let pin = cache.lock_reader("index1a.dat").unwrap();
        assert_eq!(probe_manifest(&cache, name, &id), Ok(()));
        std::os::unix::fs::symlink(root.join("index1a.dat"), dir.join(format!("{name}.ni.exe")))
            .unwrap();
        assert!(probe_manifest(&cache, name, &id).is_err());
        fs::write(dir.join(format!("{name}.ni.dll")), []).unwrap();
        assert_eq!(probe_manifest(&cache, name, &id), Ok(()));
        fs::rename(root.join("index1a.dat"), root.join("old")).unwrap();
        fs::write(root.join("index1a.dat"), []).unwrap();
        assert!(cache.verify_reader(&pin).is_err());
    }
}
