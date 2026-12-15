//! Workstation Fusion 2.0, AMD64 mscorwks.dll 06e118566b348194...
//! DeleteShadowCache (6bead0), GetAppCacheDirectory (27b054) and the
//! ASM_CACHE_DOWNLOAD enumerator (5eda80, 5ebc20). Only self-contained,
//! two-file entries on a fixed guest mount are eligible. Never sweep an
//! existing temp directory or follow the metadata's codebase URL.

mod metadata;
pub(super) use metadata::{parse_custom_display_name, validate_simple_name};

use crate::kernel32::file::{guest_dos_target, staging::FixedDirectory};
use crate::kernel32::guest::RecordInput;
use crate::path;
use crate::types::{err, E_INVALIDARG, E_NOTIMPL, HRESULT, S_FALSE, S_OK};
use std::sync::Mutex;

const INFO: &str = "__AssemblyInfo__.ini";
const TOO_LONG: HRESULT = 0x8007007au32 as i32;
const BAD_FORMAT: HRESULT = 0x8007000bu32 as i32;
static SWEEP: Mutex<()> = Mutex::new(());

fn hr(code: u32) -> HRESULT {
    (0x80070000 | code) as i32
}

pub(super) unsafe fn argument(ptr: *const u16) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let bytes = RecordInput::wide_bytes(ptr, 260).map_err(|e| {
        if e == err::ERROR_INVALID_PARAMETER {
            TOO_LONG
        } else {
            E_INVALIDARG
        }
    })?;
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    if units.is_empty() {
        return Err(E_INVALIDARG);
    }
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

fn component(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && name
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || b". _-()".contains(&x))
        && path::device_name(name).is_none()
}

fn app_directory(base: &str, app: &str) -> Result<String, HRESULT> {
    let trimmed = base.strip_suffix('\\').unwrap_or(base);
    if !matches!(trimmed.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() && !drive.eq_ignore_ascii_case(&b'Z'))
        || !trimmed[3..].split('\\').all(component)
        || !component(app)
    {
        return Err(E_INVALIDARG);
    }
    let dir = crate::misc::mscoree::fusion_ctx::cache_directory(base, app)?;
    if !guest_dos_target(dir.clone()).eq_ignore_ascii_case(&dir) {
        return Err(E_INVALIDARG);
    }
    Ok(dir)
}

fn sweep_entry(
    app: &str,
    hash: &str,
    parent: &FixedDirectory,
    leaf: &str,
    budget: &mut usize,
) -> Result<bool, HRESULT> {
    let dir = parent.child(leaf).map_err(hr)?;
    let files = dir.entries(budget).map_err(hr)?;
    let Some(info) = files.iter().find(|f| f.eq_ignore_ascii_case(INFO)) else {
        return Ok(false);
    };
    let metadata = dir.pin_child(info).map_err(hr)?;
    let bytes = match metadata.read_all(metadata::MAX_METADATA_BYTES) {
        Err(err::ERROR_NOT_ENOUGH_MEMORY) => return Ok(false),
        result => result.map_err(hr)?,
    };
    let (name, matches_hash) = match metadata::entry(app, hash, leaf, &bytes) {
        Err(BAD_FORMAT) => return Ok(false),
        result => result?,
    };
    let Some(file) = files.iter().find(|f| {
        f.rsplit_once('.').is_some_and(|(stem, ext)| {
            stem.eq_ignore_ascii_case(&name)
                && (ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("exe"))
        })
    }) else {
        return Ok(false);
    };
    // GetNextAssemblyDir skips incomplete entries before the scavenger
    // recomputes their parent hash in RetrieveTransCacheEntry.
    if !matches_hash {
        return Err(S_FALSE);
    }
    if files.len() != 2 || !component(file) {
        return Err(E_NOTIMPL);
    }
    if app.len()
        + r"\assembly\dl3\".len()
        + hash.len()
        + leaf.len()
        + file.len().max(INFO.len())
        + 2
        >= 260
    {
        return Err(TOO_LONG);
    }
    let payload = dir.pin_child(file).map_err(hr)?;
    parent.retire_pair(dir, [payload, metadata]).map_err(hr)?;
    Ok(true)
}

fn sweep(base: &str, app: &str) -> Result<(), HRESULT> {
    let dir = app_directory(base, app)?;
    let root = path::fixed_mount_root(base).ok_or(E_INVALIDARG)?;
    let cache = format!(r"{dir}\assembly\dl3");
    let _guard = crate::thread::defer_lock(&SWEEP);
    let dl3 = match FixedDirectory::open(&cache, &root) {
        Ok(d) => d,
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => return Ok(()),
        Err(code) => return Err(hr(code)),
    };
    let mut budget = 4096;
    let mut pending = false;
    for hash in dl3.entries(&mut budget).map_err(hr)? {
        if hash.len() != 8 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let parent = dl3.child(&hash).map_err(hr)?;
        let mut removed = false;
        for leaf in parent.entries(&mut budget).map_err(hr)? {
            if !component(&leaf) || !(17..=23).contains(&leaf.len()) || leaf.as_bytes()[8] != b'_' {
                continue;
            }
            match sweep_entry(&dir, &hash, &parent, &leaf, &mut budget) {
                Ok(changed) => removed |= changed,
                Err(e)
                    if e == hr(err::ERROR_SHARING_VIOLATION)
                        || e == hr(err::ERROR_ACCESS_DENIED)
                        || e == hr(err::ERROR_WRITE_PROTECT) =>
                {
                    pending = true
                }
                Err(e) => return Err(e),
            }
        }
        if removed {
            let _ = parent.prune_empty();
        }
    }
    if pending {
        Err(S_FALSE)
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn DeleteShadowCache(base: *const u16, app: *const u16) -> HRESULT {
    if crate::shadow::heap_on() {
        return E_NOTIMPL;
    }
    let result = argument(base).and_then(|base| sweep(&base, &argument(app)?));
    result.err().unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sweep_retires_only_the_verified_pair_and_empty_parent() {
        let base = r"Q:\fusionok";
        let mount = path::tests::temp_mount(base);
        let dl3 = mount.root.join("Test/assembly/dl3");
        // First four bytes of SHA-1 over lowercased UTF-16LE app dir +
        // file URL, including the trailing NUL.
        let parent = dl3.join("b659a0d7");
        let dir = parent.join("01234567_01d00000");
        fs::create_dir_all(&dir).unwrap();
        let metadata: Vec<_> = "Sample,1.2.3.4,,\0file:///C:/App/Sample.dll\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(dir.join(INFO), metadata).unwrap();
        fs::write(dir.join("Sample.dll"), b"local payload").unwrap();
        fs::write(dl3.join("note"), b"keep").unwrap();
        assert_eq!(sweep(base, "Test"), Ok(()));
        assert!(!parent.exists());
        assert_eq!(fs::read(dl3.join("note")).unwrap(), b"keep");
        assert_eq!(sweep(base, "Test"), Ok(()));
    }

    #[test]
    fn traversal_aliases_and_linked_cache_directories_are_never_swept() {
        let mount = path::tests::temp_mount(r"Q:\fusion562");
        let base = r"Q:\fusion562";
        for bad in [
            "",
            ".",
            "..",
            r"sub\app",
            "more:streams",
            "trailing.",
            "NUL",
            "a/b",
        ] {
            assert!(app_directory(base, bad).is_err(), "{bad}");
        }
        assert_eq!(
            app_directory(r"Q:\fusion562\", "Test").unwrap(),
            r"Q:\fusion562\Test"
        );
        assert_eq!(sweep(base, "Test"), Ok(()));
        fs::create_dir_all(mount.root.join("Test/assembly")).unwrap();
        fs::create_dir(mount.root.join("other")).unwrap();
        std::os::unix::fs::symlink("../../other", mount.root.join("Test/assembly/dl3")).unwrap();
        assert!(sweep(base, "Test").is_err());
    }

    #[test]
    fn replacement_of_either_child_prevents_retirement() {
        let base = r"Q:\fusionpair";
        let mount = path::tests::temp_mount(base);
        let dir = mount.root.join("cache/item");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(INFO), b"original").unwrap();
        fs::write(dir.join("file.dll"), b"payload").unwrap();
        let parent = FixedDirectory::open(r"Q:\fusionpair\cache", &mount.root).unwrap();
        let item = parent.child("item").unwrap();
        let pair = [
            item.pin_child("file.dll").unwrap(),
            item.pin_child(INFO).unwrap(),
        ];
        fs::rename(dir.join(INFO), mount.root.join("moved")).unwrap();
        fs::write(dir.join(INFO), b"replacement").unwrap();
        assert!(parent.retire_pair(item, pair).is_err());
        assert_eq!(fs::read(dir.join(INFO)).unwrap(), b"replacement");
        assert_eq!(fs::read(dir.join("file.dll")).unwrap(), b"payload");
    }

    #[test]
    fn extra_file_and_replaced_directory_survive_cleanup() {
        let mount = path::tests::temp_mount(r"Q:\fusionextra");
        let dir = mount.root.join("cache/item");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(INFO), b"metadata").unwrap();
        fs::write(dir.join("file.dll"), b"original").unwrap();
        let parent = FixedDirectory::open(r"Q:\fusionextra\cache", &mount.root).unwrap();
        let pin = || {
            let item = parent.child("item").unwrap();
            let pair = [
                item.pin_child("file.dll").unwrap(),
                item.pin_child(INFO).unwrap(),
            ];
            (item, pair)
        };
        let (item, pair) = pin();
        fs::write(dir.join("note"), b"unrelated").unwrap();
        assert!(parent.retire_pair(item, pair).is_err());
        assert_eq!(fs::read(dir.join("note")).unwrap(), b"unrelated");
        fs::remove_file(dir.join("note")).unwrap();
        let (item, pair) = pin();
        fs::rename(&dir, mount.root.join("other")).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file.dll"), b"replacement").unwrap();
        assert!(parent.retire_pair(item, pair).is_err());
        assert_eq!(fs::read(dir.join("file.dll")).unwrap(), b"replacement");
        assert_eq!(
            fs::read(mount.root.join("other/file.dll")).unwrap(),
            b"original"
        );
    }
}
