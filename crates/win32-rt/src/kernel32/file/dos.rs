//! Guest DOS drive stacks and volume mount points. Win32 ABI and
//! conversion rules from Wine 12.0-rc2 dlls/{kernel32,kernelbase}/volume.c,
//! Copyright 1993 Erik Bos, 1996, 2004 Alexandre Julliard, 1999 Petr Tomasek,
//! 2000 Andreas Mohr, 2003 Eric Pouech and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Only guest-rooted DOS paths are accepted. No new native mount, symlink,
//! volume, UNC share or device object is created. Resolution is a single
//! substitution before the usual VFS policy checks and cache lookup.
use super::{configured_drives, volume};
use crate::handles::{self, KObject};
use crate::kernel32::{guest, string};
use crate::path;
use crate::thread::defer_lock;
use crate::types::{err, BOOL, HANDLE, INVALID_HANDLE_VALUE, TRUE};
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

const RAW: u32 = 1;
const REMOVE: u32 = 2;
const EXACT: u32 = 4;
const NO_BROADCAST: u32 = 8;
const ERROR_NOT_A_REPARSE_POINT: u32 = 4390;

struct Link {
    name: String,
    target: String,
    nt: String,
    volume: bool,
}

type Links = BTreeMap<String, Vec<Link>>;
static LINKS: Mutex<Links> = Mutex::new(BTreeMap::new());
static COUNT: AtomicUsize = AtomicUsize::new(0);

fn letter(s: &str) -> Option<u32> {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    Some(1u32 << (bytes[0].to_ascii_uppercase() - b'A'))
}

fn contains(parent: &str, child: &str) -> bool {
    child
        .get(..parent.len())
        .is_some_and(|v| v.eq_ignore_ascii_case(parent))
        && (parent.len() == child.len() || child.as_bytes().get(parent.len()) == Some(&b'\\'))
}

fn matching<'a>(links: &'a Links, full: &str) -> Option<&'a Link> {
    links.iter().find_map(|(key, links)| {
        if contains(key, full) {
            links.last()
        } else {
            None
        }
    })
}

pub(crate) fn guest_dos_target(full: String) -> String {
    if COUNT.load(Ordering::Acquire) == 0 {
        return full;
    }
    let Some(bit) = letter(&full) else {
        return full;
    };
    let links = defer_lock(&LINKS);
    let Some(link) = matching(&links, &full) else {
        return full;
    };
    let start = link.name.len();
    // A configured drive always takes precedence over a dynamic alias.
    if start == 2 && configured_drives() & bit != 0 {
        return full;
    }
    let rest = full[start..].trim_start_matches('\\');
    if rest.is_empty() {
        return link.target.clone();
    }
    format!("{}\\{rest}", link.target.trim_end_matches('\\'))
}

pub(super) fn drive_mask() -> u32 {
    if COUNT.load(Ordering::Acquire) == 0 {
        return 0;
    }
    defer_lock(&LINKS)
        .keys()
        .filter(|k| k.len() == 2)
        .filter_map(|key| letter(key))
        .fold(0, |a, b| a | b)
}

pub(super) fn mount_status(name: &str) -> Option<bool> {
    let key = name.trim_end_matches('\\').to_ascii_uppercase();
    defer_lock(&LINKS).get(&key)?.last().map(|link| link.volume)
}

pub(super) fn folder_root(full: &str) -> Option<String> {
    let links = defer_lock(&LINKS);
    let link = matching(&links, full)?;
    (link.volume && link.name.len() > 2).then(|| format!("{}\\", link.name))
}

pub(super) fn folders() -> Vec<String> {
    defer_lock(&LINKS)
        .values()
        .filter_map(|m| m.last())
        .filter(|e| e.volume && e.name.len() > 2)
        .map(|e| format!("{}\\", e.name))
        .collect()
}

pub(super) struct LinkSnapshot {
    pub(super) name: String,
    pub(super) nt: String,
    pub(super) volume: bool,
}

pub(super) fn snapshot_links() -> Vec<LinkSnapshot> {
    defer_lock(&LINKS)
        .values()
        .filter_map(|m| m.last())
        .map(|link| LinkSnapshot {
            name: link.name.clone(),
            nt: link.nt.clone(),
            volume: link.volume,
        })
        .collect()
}

unsafe fn read(p: *const u8, wide: bool) -> Result<String, u32> {
    String::from_utf16(&guest::text(p, wide, 32768)?).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
}

unsafe fn transfer(s: &str, out: *mut u8, cap: u32, wide: bool) -> Result<u32, u32> {
    let units: Vec<_> = s.encode_utf16().chain([0]).collect();
    let data = if wide {
        units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    } else {
        string::wide_to_mb(0, 0, &units, None)?.0
    };
    let n = (data.len() / if wide { 2 } else { 1 }) as u32;
    if cap < n || out.is_null() {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    guest::write(out, &data)?;
    Ok(n)
}

pub(super) unsafe fn query(name: *const u8, out: *mut u8, cap: u32, wide: bool) -> u32 {
    let result = (|| {
        if cap == 0 || out.is_null() {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let mut text = String::new();
        if name.is_null() {
            for drive in super::mounted_drive_letters() {
                text.push(drive);
                text.push_str(":\0");
            }
        } else {
            let name = read(name, wide)?.to_ascii_uppercase();
            let bit = letter(&name)
                .filter(|_| name.len() == 2)
                .ok_or(err::ERROR_FILE_NOT_FOUND)?;
            if configured_drives() & bit != 0 {
                text.push_str(&path::dos_device_target(name.as_bytes()[0] as char));
                text.push('\0');
            } else if let Some(list) = defer_lock(&LINKS).get(&name) {
                for entry in list.iter().rev() {
                    text.push_str(&entry.nt);
                    text.push('\0');
                }
            } else {
                return Err(err::ERROR_FILE_NOT_FOUND);
            }
        }
        transfer(&text, out, cap, wide)
    })();
    match result {
        Ok(n) => {
            crate::teb::set_last_error(0);
            n
        }
        Err(e) => {
            guest::fail(e);
            0
        }
    }
}

fn local(value: &str) -> bool {
    letter(value).is_some()
        && value.as_bytes().get(2) == Some(&b'\\')
        && !value[2..].contains([':', '*', '?', '%', '<', '>', '"', '|'])
}

fn target(text: &str, raw: bool) -> Result<(String, String), u32> {
    let value = if raw {
        if let Some(dos) = text.strip_prefix(r"\??\") {
            dos.into()
        } else if text
            .get(..22)
            .is_some_and(|p| p.eq_ignore_ascii_case(r"\Device\HarddiskVolume"))
        {
            path::nt_device_path_to_win32(text).ok_or(err::ERROR_INVALID_NAME)?
        } else {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    } else {
        text.replace('/', "\\")
    };
    if !local(&value) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let dos = path::normalize(&value);
    let nt = if raw {
        text.into()
    } else if value.ends_with('\\') && !dos.ends_with('\\') {
        format!(r"\??\{dos}\")
    } else {
        format!(r"\??\{dos}")
    };
    Ok((dos, nt))
}

fn permitted(dos: &str) -> Result<(), u32> {
    if !local(dos) || letter(dos).unwrap() & configured_drives() == 0 {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let host = path::to_host(dos).ok_or(err::ERROR_PATH_NOT_FOUND)?;
    if path::is_protected_host_alias_target(&host) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

fn insert(link: Link) -> Result<(), u32> {
    permitted(&link.target)?;
    let key = link.name.to_ascii_uppercase();
    if key.len() == 2 && letter(&key).unwrap() & configured_drives() != 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut links = defer_lock(&LINKS);
    // Avoid aliases into another alias and overlapping guest folders.
    // A drive stack is the sole allowed repeated key.
    if matching(&links, &link.target).is_some()
        || links.iter().any(|(other, list)| {
            if *other == key {
                return link.volume || list.last().is_some_and(|item| item.volume);
            }
            contains(other, &key)
                || contains(&key, other)
                || list.iter().any(|item| contains(&key, &item.target))
        })
    {
        return Err(if key.len() > 2 {
            err::ERROR_DIR_NOT_EMPTY
        } else {
            err::ERROR_ALREADY_EXISTS
        });
    }
    links.entry(key).or_default().push(link);
    COUNT.store(links.len(), Ordering::Release);
    Ok(())
}

fn remove(name: &str, volume: bool, nt: &str, exact: bool) -> Result<(), u32> {
    let key = name.to_ascii_uppercase();
    if key.len() == 2 && letter(&key).unwrap() & configured_drives() != 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut links = defer_lock(&LINKS);
    let absent = if volume {
        ERROR_NOT_A_REPARSE_POINT
    } else {
        err::ERROR_FILE_NOT_FOUND
    };
    let list = links.get_mut(&key).ok_or(absent)?;
    let index = list
        .iter()
        .rposition(|link| {
            link.volume == volume
                && (nt.is_empty()
                    || if exact {
                        link.nt.eq_ignore_ascii_case(nt)
                    } else {
                        link.nt
                            .get(..nt.len())
                            .is_some_and(|v| v.eq_ignore_ascii_case(nt))
                    })
        })
        .ok_or(absent)?;
    list.remove(index);
    if list.is_empty() {
        links.remove(&key);
    }
    COUNT.store(links.len(), Ordering::Release);
    Ok(())
}

fn status(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

unsafe fn define(flags: u32, device: *const u8, destination: *const u8, wide: bool) -> BOOL {
    status((|| {
        if flags & !(RAW | REMOVE | EXACT | NO_BROADCAST) != 0
            || flags & EXACT != 0 && flags & REMOVE == 0
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let name = read(device, wide)?.to_ascii_uppercase();
        if name.len() != 2 || letter(&name).is_none() {
            return Err(err::ERROR_INVALID_NAME);
        }
        let value = if destination.is_null() {
            String::new()
        } else {
            read(destination, wide)?
        };
        if flags & REMOVE != 0 {
            let nt = if value.is_empty() {
                String::new()
            } else {
                target(&value, flags & RAW != 0)?.1
            };
            return remove(&name, false, &nt, flags & EXACT != 0);
        }
        if value.is_empty() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let (target, nt) = target(&value, flags & RAW != 0)?;
        insert(Link {
            name,
            target,
            nt,
            volume: false,
        })
    })())
}

pub unsafe extern "win64" fn DefineDosDeviceW(
    flags: u32,
    name: *const u16,
    target: *const u16,
) -> BOOL {
    define(flags, name.cast(), target.cast(), true)
}
pub unsafe extern "win64" fn DefineDosDeviceA(
    flags: u32,
    name: *const u8,
    target: *const u8,
) -> BOOL {
    define(flags, name, target, false)
}

unsafe fn mount_path(p: *const u8, wide: bool) -> Result<String, u32> {
    let value = read(p, wide)?;
    let value = value.strip_prefix(r"\\?\").unwrap_or(&value);
    if !local(value)
        || !value.ends_with('\\')
        || value.contains('/')
        || value.split('\\').any(|v| matches!(v, "." | ".."))
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(path::normalize(value).trim_end_matches('\\').to_owned())
}

unsafe fn set_mount(p: *const u8, volume_name: *const u8, wide: bool) -> BOOL {
    status((|| {
        let name = mount_path(p, wide)?;
        let volume = read(volume_name, wide)?;
        if !volume.eq_ignore_ascii_case(volume::ROOT) {
            return Err(err::ERROR_INVALID_NAME);
        }
        if name.len() > 2 {
            if mount_status(&name).is_some() {
                return Err(err::ERROR_DIR_NOT_EMPTY);
            }
            // Never replace the backing of a configured mount. Only
            // attach to an existing empty, non-reparse guest directory.
            if path::list_mounts()
                .iter()
                .any(|(key, _)| contains(&name, key))
            {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            permitted(&name)?;
            let host = path::to_host(&name).ok_or(err::ERROR_PATH_NOT_FOUND)?;
            let info = std::fs::symlink_metadata(&host).map_err(|_| err::ERROR_PATH_NOT_FOUND)?;
            if !info.is_dir() || info.file_type().is_symlink() {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            let mut entries = std::fs::read_dir(host).map_err(|_| err::ERROR_ACCESS_DENIED)?;
            if entries.next().is_some() {
                return Err(err::ERROR_DIR_NOT_EMPTY);
            }
        }
        let folder = (name.len() > 2).then(|| format!("{name}\\"));
        insert(Link {
            name,
            target: r"C:\".to_owned(),
            nt: path::dos_device_target('C'),
            volume: true,
        })?;
        if let Some(dir) = folder {
            super::mountmgr::notify_folder_mount(&dir, volume::ROOT, true);
        }
        Ok(())
    })())
}

pub unsafe extern "win64" fn SetVolumeMountPointW(name: *const u16, volume: *const u16) -> BOOL {
    set_mount(name.cast(), volume.cast(), true)
}
pub unsafe extern "win64" fn SetVolumeMountPointA(name: *const u8, volume: *const u8) -> BOOL {
    set_mount(name, volume, false)
}
unsafe fn delete_mount(p: *const u8, wide: bool) -> BOOL {
    status((|| {
        let name = mount_path(p, wide)?;
        let folder = (name.len() > 2).then(|| format!("{name}\\"));
        remove(&name, true, "", false)?;
        if let Some(dir) = folder {
            super::mountmgr::notify_folder_mount(&dir, volume::ROOT, false);
        }
        Ok(())
    })())
}
pub unsafe extern "win64" fn DeleteVolumeMountPointW(name: *const u16) -> BOOL {
    delete_mount(name.cast(), true)
}
pub unsafe extern "win64" fn DeleteVolumeMountPointA(name: *const u8) -> BOOL {
    delete_mount(name, false)
}

struct Search(Mutex<std::vec::IntoIter<String>>);
impl KObject for Search {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn type_name(&self) -> &'static str {
        "VolumeMountSearch"
    }
}

impl Search {
    unsafe fn advance(&self, out: *mut u8, cap: u32, wide: bool) -> Result<(), u32> {
        let mut it = defer_lock(&self.0);
        let item = it.as_slice().first().ok_or(err::ERROR_NO_MORE_FILES)?;
        transfer(item, out, cap, wide)?;
        it.next();
        Ok(())
    }
}

unsafe fn first(volume_name: *const u8, out: *mut u8, cap: u32, wide: bool) -> HANDLE {
    let result = (|| {
        if !read(volume_name, wide)?.eq_ignore_ascii_case(volume::ROOT) {
            return Err(err::ERROR_INVALID_NAME);
        }
        let relative: Vec<String> = folders().into_iter().map(|name| name[3..].into()).collect();
        let search = Search(Mutex::new(relative.into_iter()));
        search.advance(out, cap, wide)?;
        Ok(handles::insert(Arc::new(search)))
    })();
    result.unwrap_or_else(|error| {
        guest::fail(error);
        INVALID_HANDLE_VALUE
    })
}

pub unsafe extern "win64" fn FindFirstVolumeMountPointA(
    name: *const u8,
    out: *mut u8,
    cap: u32,
) -> HANDLE {
    first(name, out, cap, false)
}
pub unsafe extern "win64" fn FindFirstVolumeMountPointW(
    name: *const u16,
    out: *mut u16,
    cap: u32,
) -> HANDLE {
    first(name.cast(), out.cast(), cap, true)
}
unsafe fn next(h: HANDLE, out: *mut u8, cap: u32, wide: bool) -> BOOL {
    let Some(search) = handles::get_as::<Search>(h) else {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    };
    status(search.advance(out, cap, wide))
}

pub unsafe extern "win64" fn FindNextVolumeMountPointA(h: HANDLE, out: *mut u8, cap: u32) -> BOOL {
    next(h, out, cap, false)
}
pub unsafe extern "win64" fn FindNextVolumeMountPointW(h: HANDLE, out: *mut u16, cap: u32) -> BOOL {
    next(h, out.cast(), cap, true)
}
pub unsafe extern "win64" fn FindVolumeMountPointClose(h: HANDLE) -> BOOL {
    if handles::get_as::<Search>(h).is_none() || !handles::close(h) {
        return guest::fail(err::ERROR_INVALID_HANDLE);
    }
    TRUE
}

pub(super) fn protect_root(name: &str) -> Result<(), u32> {
    if COUNT.load(Ordering::Acquire) == 0 {
        return Ok(());
    }
    let full = path::absolute(name);
    let key = full.trim_end_matches('\\');
    if defer_lock(&LINKS).keys().any(|mount| contains(key, mount)) {
        Err(err::ERROR_ACCESS_DENIED)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{
        GetLogicalDrives, GetVolumeNameForVolumeMountPointA, QueryDosDeviceA,
    };
    use crate::strings::to_wide_z;
    use std::ptr::null;

    struct Fixture {
        root: std::path::PathBuf,
        drive: String,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "vfs-links-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            for dir in ["guest-one", "guest-two"] {
                std::fs::create_dir(root.join(dir)).unwrap();
            }
            let mask = unsafe { GetLogicalDrives() };
            let drive = (b'D'..=b'Y')
                .find(|d| mask & (1u32 << (d - b'A')) == 0)
                .unwrap();
            Self {
                root,
                drive: format!("{}:", drive as char),
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let mut links = defer_lock(&LINKS);
            for key in [self.drive.as_str(), r"C:\GUEST-ONE", r"C:\GUEST-TWO"] {
                links.remove(key);
            }
            COUNT.store(links.len(), Ordering::Release);
            drop(links);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    #[test]
    fn drive_precedence_shadow_stack_and_safe_removal() {
        let f = Fixture::new();
        let _c = path::tests::scoped_mount_for_test(r"C:\", &f.root);
        let drive = to_wide_z(&f.drive);
        let one = to_wide_z("C:/guest-one/");
        let two = to_wide_z(r"\??\C:\guest-two");
        let mut out = [0u8; 100];
        let mut name = f.drive.as_bytes().to_vec();
        name.push(0);
        unsafe {
            assert_eq!(DefineDosDeviceW(0, drive.as_ptr(), one.as_ptr()), TRUE);
            assert_eq!(
                path::to_host(&format!("{}\\data", f.drive)),
                Some(f.root.join("guest-one/data"))
            );

            assert_eq!(DefineDosDeviceW(RAW, drive.as_ptr(), two.as_ptr()), TRUE);
            assert_eq!(
                path::to_host(&format!("{}\\data", f.drive)),
                Some(f.root.join("guest-two/data"))
            );
            let n = QueryDosDeviceA(name.as_ptr(), out.as_mut_ptr(), 100);
            assert_eq!(
                &out[..n as usize],
                b"\\??\\C:\\guest-two\0\\??\\C:\\guest-one\\\0\0"
            );
            assert_eq!(
                DefineDosDeviceW(
                    REMOVE | EXACT,
                    drive.as_ptr(),
                    to_wide_z(r"C:\guest").as_ptr()
                ),
                0
            );
            let alias = to_wide_z(&format!("{}\\path", f.drive));
            assert_eq!(DefineDosDeviceW(0, drive.as_ptr(), alias.as_ptr()), 0);
            assert_eq!(
                DefineDosDeviceW(RAW, drive.as_ptr(), to_wide_z("/private").as_ptr()),
                0
            );
            assert_eq!(
                DefineDosDeviceW(0, to_wide_z("C:").as_ptr(), one.as_ptr()),
                0
            );
            let root = format!("{}\\\0", f.drive);
            assert_eq!(
                GetVolumeNameForVolumeMountPointA(root.as_ptr(), out.as_mut_ptr(), 100),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            {
                // Static drive bindings outrank dynamic definitions.
                let _guest = path::tests::scoped_mount_for_test(&f.drive, &f.root);
                assert_eq!(
                    path::to_host(&format!("{}\\data", f.drive)),
                    Some(f.root.join("data"))
                );
            }
            assert_eq!(DefineDosDeviceW(REMOVE, drive.as_ptr(), null()), TRUE);
            assert_eq!(
                path::to_host(&format!("{}\\data", f.drive)),
                Some(f.root.join("guest-one/data"))
            );
            assert_eq!(
                DefineDosDeviceW(REMOVE | EXACT, drive.as_ptr(), one.as_ptr()),
                TRUE
            );
            assert!(path::to_host(&format!("{}\\data", f.drive)).is_none());
            assert_eq!(QueryDosDeviceA(name.as_ptr(), out.as_mut_ptr(), 100), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn mounted_folder_search_is_a_snapshot_and_short_buffers_do_not_consume() {
        let f = Fixture::new();
        let _c = path::tests::scoped_mount_for_test(r"C:\", &f.root);
        let name = to_wide_z(volume::ROOT);
        let one = to_wide_z(r"C:\guest-one\");
        let two = to_wide_z(r"C:\guest-two\");
        let mut bytes = [0xadu8; 66];
        let odd = bytes.as_mut_ptr().wrapping_add(1).cast::<u16>();
        unsafe {
            assert_eq!(
                FindFirstVolumeMountPointW(name.as_ptr(), odd, 32),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(SetVolumeMountPointW(one.as_ptr(), name.as_ptr()), TRUE);
            assert_eq!(SetVolumeMountPointW(two.as_ptr(), name.as_ptr()), TRUE);
            assert_eq!(protect_root(r"C:\guest-one"), Err(err::ERROR_ACCESS_DENIED));
            assert_eq!(
                folder_root(r"C:\guest-one\data").as_deref(),
                Some(r"C:\guest-one\")
            );
            assert_eq!(
                path::to_host(r"C:\guest-one\data"),
                Some(f.root.join("data"))
            );
            let handle = FindFirstVolumeMountPointW(name.as_ptr(), odd, 32);
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            assert_eq!(crate::strings::from_wide(odd), r"guest-one\");
            assert_eq!(DeleteVolumeMountPointW(two.as_ptr()), TRUE);
            assert_eq!(FindNextVolumeMountPointW(handle, odd, 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(FindNextVolumeMountPointW(handle, odd, 32), TRUE);
            assert_eq!(crate::strings::from_wide(odd), r"guest-two\");
            assert_eq!(FindNextVolumeMountPointW(handle, odd, 32), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(FindVolumeMountPointClose(handle), TRUE);
            assert_eq!(FindVolumeMountPointClose(handle), 0);
            assert_eq!(DeleteVolumeMountPointW(one.as_ptr()), TRUE);
            assert_eq!(
                path::to_host(r"C:\guest-one\data"),
                Some(f.root.join("guest-one/data"))
            );
            assert_eq!((bytes[0], bytes[65]), (0xad, 0xad));
        }
    }
}
