//! windows.storage 10.0.26100.863 x64: RVA 51ea00 -> 517588 dispatches
//! CDOPT flags and accumulates per-file failures. 51735c deletes an empty
//! custom list or persists the surviving categories. No AppID is supplied.
//! Only version 2 lists containing known categories and no removed objects
//! are supported. Never interpret an unknown object stream as an empty list.
use crate::kernel32::file::staging::Slot;
use crate::misc::shell32::{checked_host, prepare_directory, SHGetFolderPathAndSubDirW};
use crate::path::fixed_mount_root;
use crate::strings::to_wide_z;
use crate::types::{E_INVALIDARG, E_NOTIMPL, HRESULT, S_OK};
use std::fs;
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::ptr::null_mut;

const FAILED_LIST: HRESULT = 0x8004_0f05u32 as i32;
const MAX_CATEGORIES: usize = 50;
const MAX_ENTRIES: usize = 4096;
const SUFFIX: &str = ".customDestinations-ms";

// _CheckVersionAndGetCounts (1b0a04), CDestinationCategory::Load
// (1b0bbc) and _LoadKnownCategory (337698). Reject trailing data too.
fn known_list(bytes: &[u8]) -> bool {
    let word = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().unwrap());
    if bytes.len() < 12 || word(bytes) != 2 || word(&bytes[8..]) != 0 {
        return false;
    }
    let count = word(&bytes[4..]) as usize;
    count <= MAX_CATEGORIES
        && bytes.len() == 12 + count * 12
        && bytes[12..].chunks_exact(12).all(|c| {
            word(c) == 1
                && matches!(word(&c[4..]), 1 | 2 | u32::MAX)
                && word(&c[8..]) == 0xbabf_fbab
        })
}

fn apply(slot: Slot, flags: u32) -> Result<(), u32> {
    let bytes = slot.read_all(12 + MAX_CATEGORIES * 12)?;
    if !known_list(&bytes) {
        return Err(crate::types::err::ERROR_INVALID_DATA);
    }
    if flags & 0x100 != 0 || bytes.len() == 12 {
        return slot.remove();
    }
    // A tasks-only clear leaves known categories intact. Retail still
    // replaces the list from a same-directory temporary (RVA 1af3d0).
    let temp = slot.temporary("cdl")?;
    temp.write_all(&bytes)?;
    slot.install(temp)
}

fn clear(dir: &str, flags: u32) -> Result<(), ()> {
    let root = fixed_mount_root(dir).ok_or(())?;
    let host = checked_host(dir, true).map_err(|_| ())?;
    let parent = host.symlink_metadata().map_err(|_| ())?;
    if !parent.is_dir() || !host.starts_with(&root) {
        return Err(());
    }
    // Snapshot before modifying the directory. Bind each name to the exact
    // enumerated file and parent, including through more specific mounts.
    let mut pending = Vec::new();
    let mut failed = false;
    for (i, entry) in fs::read_dir(&host).map_err(|_| ())?.enumerate() {
        if i >= MAX_ENTRIES {
            return Err(());
        }
        let entry = entry.map_err(|_| ())?;
        let leaf = entry.file_name().into_string().map_err(|_| ())?;
        if !leaf
            .as_bytes()
            .last_chunk::<{ SUFFIX.len() }>()
            .is_some_and(|tail| tail.eq_ignore_ascii_case(SUFFIX.as_bytes()))
            || entry.file_type().map_err(|_| ())?.is_dir()
        {
            continue;
        }
        pending.push((entry, leaf));
    }
    for (entry, leaf) in pending {
        let name = format!(r"{dir}\{leaf}");
        let slot = (|| {
            if leaf.contains(['\\', '%'])
                || name.encode_utf16().count() >= 260
                || fixed_mount_root(&name).as_ref() != Some(&root)
                || checked_host(&name, true).ok()? != entry.path()
            {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() || meta.nlink() != 1 || meta.ino() != entry.ino() {
                return None;
            }
            let slot = Slot::destination(&name).ok()?;
            let (dev, ino) = slot
                .inspect(|file, _| {
                    let m = file
                        .metadata()
                        .map_err(|_| crate::types::err::ERROR_ACCESS_DENIED)?;
                    Ok((m.dev(), m.ino()))
                })
                .ok()?;
            let live = host.symlink_metadata().ok()?;
            (live.is_dir()
                && (live.dev(), live.ino()) == (parent.dev(), parent.ino())
                && (dev, ino) == (meta.dev(), meta.ino()))
                .then_some(slot)
        })();
        failed |= slot.is_none_or(|slot| apply(slot, flags).is_err());
    }
    if failed {
        Err(())
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn STORAGE_ClearDestinationsForAllApps(flags: u32) -> HRESULT {
    if flags & 0x703 == 0 {
        return E_INVALIDARG;
    }
    if !matches!(flags, 0x100 | 0x200 | 0x300) {
        return E_NOTIMPL;
    }
    // Resolve the redirected Recent folder without creating anything on
    // removable media. Then use the shell's checked subdirectory creator.
    let sub = to_wide_z("CustomDestinations");
    let mut location = [0u16; 260];
    let hr = SHGetFolderPathAndSubDirW(
        null_mut(),
        0x4008,
        null_mut(),
        0,
        sub.as_ptr(),
        location.as_mut_ptr(),
    );
    let Some(n) = location.iter().position(|&u| u == 0) else {
        return FAILED_LIST;
    };
    let Ok(dir) = String::from_utf16(&location[..n]) else {
        return FAILED_LIST;
    };
    let Some((recent, _)) = dir.rsplit_once('\\') else {
        return FAILED_LIST;
    };
    if hr < 0
        || fixed_mount_root(&dir).is_none()
        || fixed_mount_root(&dir) != fixed_mount_root(recent)
        || prepare_directory(&dir).is_err()
        || clear(&dir, flags).is_err()
    {
        return FAILED_LIST;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn known_categories_rewrite_then_delete_only_pinned_regular_files() {
        let dir = r"Q:\Dest411";
        let mount = crate::path::tests::temp_mount(dir);
        let good = mount.root.join(format!("abc{SUFFIX}"));
        let data: Vec<u8> = [2u32, 1, 0, 1, 2, 0xbabf_fbab]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        fs::write(&good, &data).unwrap();
        let old = fs::File::open(&good).unwrap();
        assert_eq!(clear(dir, 0x200), Ok(()));
        assert_ne!(
            old.metadata().unwrap().ino(),
            good.metadata().unwrap().ino()
        );
        assert_eq!(fs::read(&good).unwrap(), data);

        let stale = Slot::destination(&format!(r"{dir}\abc{SUFFIX}")).unwrap();
        fs::rename(&good, mount.root.join("saved")).unwrap();
        fs::write(&good, &data).unwrap();
        assert!(apply(stale, 0x100).is_err());
        assert_eq!(fs::read(&good).unwrap(), data);

        let sibling = mount.root.join("saved");
        let link = mount.root.join(format!("symbolic{SUFFIX}"));
        symlink(&sibling, &link).unwrap();
        let hard = mount.root.join(format!("hard{SUFFIX}"));
        fs::hard_link(&sibling, &hard).unwrap();
        let bad = mount.root.join("unknown.CUSTOMDESTINATIONS-MS");
        fs::write(&bad, [&data[..], &[0]].concat()).unwrap();
        assert!(clear(dir, 0x100).is_err());
        assert!(!good.exists());
        assert!(link.is_symlink() && hard.exists() && bad.exists());
        assert_eq!(fs::read(sibling).unwrap(), data);
    }
}
