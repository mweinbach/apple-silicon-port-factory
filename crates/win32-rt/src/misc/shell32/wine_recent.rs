//! Current-user RecentDocs MRU. The binary value and 15-item ordering
//! follow Wine 12.0-rc2 dlls/shell32/shellord.c, SHAddToRecentDocs and
//! SHADD_create_add_mru_data (Marcus Meissner, LGPL-2.1-or-later).
//! File names in the registry are data, never deletion instructions.
use super::wine_dialog::read_text;
use super::wine_inspect::FileInfo;
use super::wine_paths::local_component;
use super::wine_settings::{get_value, set_value};
use super::{
    decode_pidl_bytes_to_path, hresult_from_win32, notify, read_pidl_bytes, wine_legacy, wine_link,
};
use crate::advapi32;
use crate::strings::to_wide_z;
use crate::types::*;
use std::path::PathBuf;
use std::sync::Mutex;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const POLICIES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const RECENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs";
const ORDER: &str = "MRUList";
const MAX_ITEMS: usize = 15;
const MALFORMED: HRESULT = hresult_from_win32(err::ERROR_INVALID_DATA);
static SERIAL: Mutex<()> = Mutex::new(());

fn policy(name: &str) -> Result<Option<DWORD>, HRESULT> {
    for root in [HKLM, HKCU] {
        let mut bytes = [0; 4];
        match get_value(root, POLICIES, name, 8 | 16, &mut bytes) {
            Ok(4) => return Ok(Some(u32::from_le_bytes(bytes))),
            Ok(_) => return Err(MALFORMED),
            Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => {}
            Err(e) => return Err(hresult_from_win32(e)),
        }
    }
    Ok(None)
}

fn get(name: &str, types: DWORD) -> Result<Option<Vec<u8>>, HRESULT> {
    let mut data = vec![0u8; 2048];
    match get_value(HKCU, RECENT, name, types, &mut data) {
        Ok(n) if n <= data.len() => {
            data.truncate(n);
            Ok(Some(data))
        }
        Ok(_) => Err(MALFORMED),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => Ok(None),
        Err(e) => Err(hresult_from_win32(e)),
    }
}

fn delete(name: &str) -> Result<(), HRESULT> {
    match unsafe {
        advapi32::RegDeleteKeyValueW(HKCU, to_wide_z(RECENT).as_ptr(), to_wide_z(name).as_ptr())
    } {
        0 | err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => Ok(()),
        code => Err(hresult_from_win32(code)),
    }
}

fn record(document: &str, shortcut: &str) -> Result<Vec<u8>, HRESULT> {
    let len = u16::try_from(13 + shortcut.len()).map_err(|_| E_INVALIDARG)?;
    let mut data = document.as_bytes().to_vec();
    data.push(0);
    data.extend(len.to_le_bytes());
    data.extend([0x30, 0]);
    data.extend([0; 10]);
    data.extend_from_slice(shortcut.as_bytes());
    data.extend([0; 4]);
    if data.len() > 2048 {
        return Err(E_INVALIDARG);
    }
    Ok(data)
}

fn decode(data: &[u8]) -> Option<(&str, &str)> {
    let end = data.iter().position(|b| *b == 0)?;
    let document = std::str::from_utf8(&data[..end]).ok()?;
    let tail = data.get(end + 1..)?;
    let size = u16::from_le_bytes(tail.get(..2)?.try_into().ok()?) as usize;
    if size < 14
        || tail.len() != 2 + size + 3
        || tail.get(2) != Some(&0x30)
        || !tail.ends_with(&[0; 4])
    {
        return None;
    }
    let shortcut = std::str::from_utf8(&tail[14..tail.len() - 4]).ok()?;
    (local_component(document)
        && local_component(shortcut)
        && shortcut.to_ascii_lowercase().ends_with(".lnk"))
    .then_some((document, shortcut))
}

struct Entry {
    slot: char,
    data: Vec<u8>,
}

fn load() -> Result<Vec<Entry>, HRESULT> {
    let Some(order) = get(ORDER, 2)? else {
        return Ok(Vec::new());
    };
    if order.len() % 2 != 0 || !order.ends_with(&[0, 0]) || order.len() > 54 {
        return Err(MALFORMED);
    }
    let mut entries = Vec::<Entry>::new();
    for pair in order[..order.len() - 2].chunks_exact(2) {
        let slot = pair[0] as char;
        if !slot.is_ascii_lowercase() || pair[1] != 0 || entries.iter().any(|e| e.slot == slot) {
            return Err(MALFORMED);
        }
        let data = get(&slot.to_string(), 8)?.ok_or(MALFORMED)?;
        decode(&data).ok_or(MALFORMED)?;
        entries.push(Entry { slot, data });
    }
    Ok(entries)
}

fn clear(entries: &[Entry]) -> Result<(), HRESULT> {
    delete(ORDER)?;
    for item in entries {
        delete(&item.slot.to_string())?;
    }
    // The caller can clear the guest's MRU. Never let mutable registry
    // values select files for removal from a mounted directory.
    Ok(())
}

fn publish(entries: &[Entry], leaf: &str, link: &str, limit: usize) -> Result<(), HRESULT> {
    let duplicate = entries
        .iter()
        .find(|e| decode(&e.data).is_some_and(|(name, _)| name.eq_ignore_ascii_case(leaf)));
    let prior = duplicate.or_else(|| {
        if entries.len() >= limit {
            entries.last()
        } else {
            None
        }
    });
    let slot = if let Some(old) = prior {
        old.slot
    } else {
        let mut free = None;
        for slot in 'a'..='z' {
            if !entries.iter().any(|e| e.slot == slot) && get(&slot.to_string(), 8)?.is_none() {
                free = Some(slot);
                break;
            }
        }
        free.ok_or(E_FAIL)?
    };
    let order = std::iter::once(slot)
        .chain(entries.iter().map(|e| e.slot).filter(|s| *s != slot))
        .take(limit)
        .collect::<String>();
    let wide = to_wide_z(&order)
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let key = slot.to_string();
    set_value(HKCU, RECENT, &key, 3, &record(leaf, link)?).map_err(hresult_from_win32)?;
    if let Err(e) = set_value(HKCU, RECENT, ORDER, 1, &wide) {
        if let Some(old) = prior {
            let _ = set_value(HKCU, RECENT, &key, 3, &old.data);
        } else {
            let _ = delete(&key);
        }
        return Err(hresult_from_win32(e));
    }
    for item in entries.iter().filter(|item| !order.contains(item.slot)) {
        delete(&item.slot.to_string())?;
    }
    Ok(())
}

unsafe fn document(kind: UINT, payload: *const u8) -> Result<String, HRESULT> {
    let object = match kind {
        // SHARDAPPIDINFO, SHARDAPPIDINFOIDLIST and SHARDAPPIDINFOLINK
        // start with an item pointer and an explicit AppUserModelID.
        4 | 5 | 7 => {
            if !super::wine_paths::readable(payload, 16) {
                return Err(E_INVALIDARG);
            }
            let app = payload.add(8).cast::<*const u8>().read_unaligned();
            let value = read_text(app, true, 129).map_err(hresult_from_win32)?;
            if value.is_empty() || value.chars().any(char::is_whitespace) {
                return Err(E_INVALIDARG);
            }
            payload.cast::<*const u8>().read_unaligned()
        }
        _ => payload,
    };
    let path_from = |pidl: *const u8| {
        decode_pidl_bytes_to_path(&read_pidl_bytes(pidl).ok_or(E_INVALIDARG)?).ok_or(E_INVALIDARG)
    };
    match kind {
        1 | 5 => path_from(object),
        2 | 3 => read_text(object, kind == 3, 260).map_err(hresult_from_win32),
        4 | 6 | 7 | 8 => {
            let item = object.cast_mut().cast();
            if !super::wine_storage::interface(item, 3) {
                return Err(E_INVALIDARG);
            }
            if kind == 6 || kind == 7 {
                // IShellLink records are exclusively application Jump List
                // entries. Adding them to Recent would create a link to a
                // link. There is no application destination-list provider.
                return Err(hresult_from_win32(err::ERROR_NOT_SUPPORTED));
            }
            let mut pidl = std::ptr::null_mut();
            let hr = super::SHGetIDListFromObject(item, &mut pidl);
            if hr < 0 {
                return Err(hr);
            }
            let path = path_from(pidl);
            super::ILFree(pidl);
            path
        }
        _ => Err(hresult_from_win32(err::ERROR_INVALID_FLAGS)),
    }
}

unsafe fn update(kind: UINT, payload: *const u8) -> Result<Option<PathBuf>, HRESULT> {
    if policy("NoRecentDocsHistory")?.unwrap_or(0) != 0 {
        return Ok(None);
    }
    if payload.is_null() {
        let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear(&load()?)?;
        return Ok(None);
    }
    // Resolve any guest COM object before taking the MRU lock. A callback
    // can reenter SHAddToRecentDocs or change the user's history policy.
    let name = document(kind, payload)?;
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if policy("NoRecentDocsHistory")?.unwrap_or(0) != 0 {
        return Ok(None);
    }
    let info = FileInfo::read(&name).map_err(hresult_from_win32)?;
    let leaf = info.name.rsplit('\\').next().ok_or(E_INVALIDARG)?;
    let ext = leaf
        .rsplit_once('.')
        .map(|(_, s)| s.to_ascii_lowercase())
        .unwrap_or_default();
    if info.is_dir()
        || matches!(
            ext.as_str(),
            "exe" | "dll" | "lnk" | "url" | "com" | "bat" | "cmd" | "scr" | "pif"
        )
    {
        return Ok(None);
    }
    let limit = policy("MaxRecentDocs")?.map_or(MAX_ITEMS, |n| (n as usize).min(MAX_ITEMS));
    if limit == 0 {
        return Ok(None);
    }
    let entries = load()?;
    let folder = wine_legacy::current_folder(8).ok_or(E_FAIL)?;
    let (link, created) = wine_link::recent_link(&folder, &info, leaf)?;
    publish(&entries, leaf, &link, limit)?;
    Ok(created)
}

pub unsafe extern "win64" fn SHAddToRecentDocs(kind: UINT, payload: *const u8) {
    // Avoid holding the MRU lock across reentrant notification delivery.
    match update(kind, payload) {
        Ok(Some(created)) => notify::created(&created, false),
        Ok(None) => {}
        Err(hr) => {
            if (hr as u32) >> 16 == 0x8007 {
                crate::teb::set_last_error(hr as u32 & 0xffff);
            } else {
                crate::teb::set_last_error(err::ERROR_INVALID_DATA);
            }
            log::debug!("SHAddToRecentDocs rejected input type {kind}: {hr:#x}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{wine_dialog::testing::Mount, wine_redirect::tests::Hive};
    use super::*;
    use std::fs;
    use std::ptr::null;

    #[test]
    fn isolated_recent_folder_uses_guest_policy_and_preserves_unowned_files() {
        let m = Mount::new();
        let user = Hive::isolated(HKCU);
        let _machine = Hive::isolated(HKLM);
        let folder = m.root.join("Recent");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("one.txt.lnk"), b"unowned").unwrap();
        for doc in ["one.txt", "two.txt", "three.txt", "test.exe"] {
            fs::write(m.root.join(doc), doc).unwrap();
        }
        user.set("Recent", r"Q:\TestShell\Recent");
        let input = to_wide_z(r"Q:\TestShell\one.txt");
        unsafe {
            set_value(
                HKCU,
                POLICIES,
                "NoRecentDocsHistory",
                4,
                &1u32.to_le_bytes(),
            )
            .unwrap();
            SHAddToRecentDocs(3, input.as_ptr().cast());
            assert!(load().unwrap().is_empty());
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
            set_value(
                HKCU,
                POLICIES,
                "NoRecentDocsHistory",
                4,
                &0u32.to_le_bytes(),
            )
            .unwrap();
            set_value(HKCU, POLICIES, "MaxRecentDocs", 4, &2u32.to_le_bytes()).unwrap();
            SHAddToRecentDocs(3, input.as_ptr().cast());
            let entries = load().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(
                decode(&entries[0].data),
                Some(("one.txt", "one.txt (2).lnk"))
            );
            assert_eq!(fs::read(folder.join("one.txt.lnk")).unwrap(), b"unowned");
            let link = fs::read(folder.join("one.txt (2).lnk")).unwrap();
            assert_eq!(u32::from_le_bytes(link[..4].try_into().unwrap()), 0x4c);
            SHAddToRecentDocs(2, c"Q:\\TestShell\\two.txt".as_ptr().cast());
            let pidl = FileInfo::read(r"Q:\TestShell\one.txt")
                .unwrap()
                .idlist()
                .unwrap();
            SHAddToRecentDocs(1, pidl.as_ptr());
            let id = to_wide_z("Example.Shell");
            let mut pair = [0xddu8; 18];
            let info = pair.as_mut_ptr().add(1);
            info.cast::<*const u8>().write_unaligned(pidl.as_ptr());
            info.add(8).cast::<LPCWSTR>().write_unaligned(id.as_ptr());
            SHAddToRecentDocs(5, info);
            assert_eq!(document(5, info).unwrap(), r"Q:\TestShell\one.txt");
            let mut item = std::ptr::null_mut();
            assert_eq!(
                super::super::SHCreateItemFromParsingName(
                    input.as_ptr(),
                    NULL,
                    crate::com::IID_IShellItem.to_bytes().as_ptr(),
                    &mut item
                ),
                S_OK
            );
            info.cast::<*mut std::ffi::c_void>().write_unaligned(item);
            assert_eq!(document(4, info).unwrap(), r"Q:\TestShell\one.txt");
            assert_eq!(document(8, item.cast()).unwrap(), r"Q:\TestShell\one.txt");
            SHAddToRecentDocs(8, item.cast());
            crate::com::com_call_release(item);
            assert_eq!((pair[0], pair[17]), (0xdd, 0xdd));
            SHAddToRecentDocs(10, info);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(load().unwrap()[0].slot, entries[0].slot);
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);
            SHAddToRecentDocs(2, c"Q:\\TestShell\\three.txt".as_ptr().cast());
            SHAddToRecentDocs(2, c"Q:\\TestShell\\test.exe".as_ptr().cast());
            SHAddToRecentDocs(1, std::ptr::dangling());
            let entries = load().unwrap();
            assert_eq!(entries.len(), 2);
            assert_eq!(decode(&entries[0].data).unwrap().0, "three.txt");
            assert_eq!(decode(&entries[1].data).unwrap().0, "one.txt");
            SHAddToRecentDocs(0, null());
            assert!(load().unwrap().is_empty());
            assert_eq!(fs::read(folder.join("one.txt.lnk")).unwrap(), b"unowned");
        }
    }

    #[test]
    fn recent_registry_values_never_supply_a_relative_path() {
        assert_eq!(
            decode(&record("file.txt", r"..\file.txt.lnk").unwrap()),
            None
        );
        let bytes = record("report", "report.lnk").unwrap();
        assert_eq!(decode(&bytes), Some(("report", "report.lnk")));
        for n in 0..bytes.len() {
            assert_eq!(decode(&bytes[..n]), None);
        }
    }
}
