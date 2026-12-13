//! Process-local installation source lists. Signatures from Wine 12.0-rc2
//! include/setupapi.h (Copyright 2000 James Hatheway, 2007 Juan Lang).
//! Temporary-list priority, path ordering and snapshot
//! ownership follow Microsoft Learn's Using the MRU Source List and the
//! SetupSet/AddTo/RemoveFrom/Query/Free/CancelTemporarySourceList functions.
//! No registry-backed source is changed by these entry points.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::cfgmgr::Unit;
use super::set_err;
use crate::types::err::*;
use crate::types::*;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};

mod prompt;
pub use prompt::*;

const TEMPORARY: u32 = 0x01;
const NOBROWSE: u32 = 0x02;
const SYSTEM: u32 = 0x10;
const USER: u32 = 0x20;
const SYSIFADMIN: u32 = 0x40;
const SUBDIRS: u32 = 0x100;
const APPEND: u32 = 0x200;
const NOSTRIPPLATFORM: u32 = 0x400;

struct Source {
    display: String,
    key: String,
}

impl Source {
    unsafe fn read<T: Unit>(value: *const T) -> Result<Self, u32> {
        let display = T::input(value)
            .filter(|p| !p.is_empty())
            .ok_or(ERROR_INVALID_PARAMETER)?;
        let key = display
            .trim_end_matches(['/', '\\'])
            .replace('/', "\\")
            .to_lowercase();
        Ok(Self { display, key })
    }

    fn path(&self, flags: u32) -> &str {
        if flags & NOSTRIPPLATFORM == 0 {
            let path = self.display.trim_end_matches(['/', '\\']);
            if let Some((base, suffix)) = path.rsplit_once(['/', '\\']) {
                // SetupAPI media can also use the legacy platform names
                // documented by SetupSetPlatformPathOverride.
                if [
                    "i386", "x86", "amd64", "ia64", "arm", "arm64", "alpha", "mips", "ppc",
                ]
                .iter()
                .any(|arch| suffix.eq_ignore_ascii_case(arch))
                {
                    return base;
                }
            }
        }
        &self.display
    }
}

struct SourceList {
    entries: Vec<Source>,
    // No interactive source browser is provided. Keep this setting scoped
    // to the list so replacement and cancellation also reset it.
    no_browse: bool,
}

static CURRENT: Mutex<Option<SourceList>> = Mutex::new(None);

fn result(status: Result<(), u32>) -> BOOL {
    match status {
        Ok(()) => TRUE,
        Err(code) => {
            set_err(code);
            FALSE
        }
    }
}

// Only the process-local list is owned here. In particular, a failed
// persistent replacement leaves any active temporary list intact.
fn list_result(api: &str, flags: u32, status: Result<(), u32>) -> BOOL {
    if status == Err(ERROR_NOT_SUPPORTED) {
        log::warn!("{api} requires a persistent installation source list (flags={flags:#x})");
    }
    result(status)
}

unsafe fn replace<T: Unit>(flags: u32, list: *const *const T, count: u32) -> Result<(), u32> {
    if flags & !(TEMPORARY | NOBROWSE | SYSTEM | USER) != 0
        || flags & (SYSTEM | USER | TEMPORARY) == 0
        || (flags & TEMPORARY != 0 && flags & (SYSTEM | USER) != 0)
    {
        return Err(ERROR_INVALID_FLAGS);
    }
    if count != 0 && list.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & TEMPORARY == 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    // Bound the guest pointer table including its trailing null. A failed
    // capture never replaces the active list or its browsing setting.
    if count as usize >= u32::MAX as usize / std::mem::size_of::<usize>() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut entries = Vec::new();
    for i in 0..count as usize {
        let source = Source::read(list.add(i).read_unaligned())?;
        entries
            .try_reserve(1)
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        entries.push(source);
    }
    *CURRENT.lock().unwrap() = Some(SourceList {
        entries,
        no_browse: flags & NOBROWSE != 0,
    });
    Ok(())
}

unsafe fn change<T: Unit>(flags: u32, value: *const T, add: bool) -> Result<(), u32> {
    let allowed = SYSTEM | USER | SYSIFADMIN | if add { APPEND } else { SUBDIRS };
    if flags & !allowed != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let source = Source::read(value)?;
    let mut guard = CURRENT.lock().unwrap();
    // A temporary list overrides even explicit SRCLIST_SYSTEM and
    // SRCLIST_USER requests. Do not fall through to a persistent write.
    let entries = &mut guard.as_mut().ok_or(ERROR_NOT_SUPPORTED)?.entries;
    if add {
        entries
            .try_reserve(1)
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    }
    entries.retain(|entry| {
        if entry.key == source.key {
            return false;
        }
        flags & SUBDIRS == 0
            || !entry
                .key
                .strip_prefix(&source.key)
                .is_some_and(|rest| rest.starts_with('\\'))
    });
    if add {
        let index = if flags & APPEND != 0 {
            entries.len()
        } else {
            0
        };
        entries.insert(index, source);
    }
    Ok(())
}

// SetupFreeSourceList must not walk a possibly modified guest array. Keep
// both the original allocations and the pointer array until the matching
// free, even across replacement and cancellation of the active list.
struct Snapshot<T> {
    pointers: Vec<usize>,
    strings: Vec<Vec<T>>,
}

type OpenLists<T> = LazyLock<Mutex<HashMap<usize, Snapshot<T>>>>;
static ANSI: OpenLists<u8> = LazyLock::new(Default::default);
static WIDE: OpenLists<u16> = LazyLock::new(Default::default);

unsafe fn query<T: Unit>(
    flags: u32,
    out: *mut *mut *const T,
    count: *mut u32,
    open: &OpenLists<T>,
) -> Result<(), u32> {
    if flags & !(SYSTEM | USER | NOSTRIPPLATFORM) != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if out.is_null() || count.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut snapshot = Snapshot {
        pointers: Vec::new(),
        strings: Vec::new(),
    };
    {
        let guard = CURRENT.lock().unwrap();
        let entries = &guard.as_ref().ok_or(ERROR_NOT_SUPPORTED)?.entries;
        snapshot
            .pointers
            .try_reserve_exact(entries.len() + 1)
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        snapshot
            .strings
            .try_reserve_exact(entries.len())
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        for source in entries {
            let mut text = T::encode(source.path(flags));
            text.push(T::default());
            snapshot.pointers.push(text.as_mut_ptr() as usize);
            snapshot.strings.push(text);
        }
    }
    let length = u32::try_from(snapshot.strings.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    snapshot.pointers.push(0);
    let address = snapshot.pointers.as_mut_ptr();
    let mut guard = open.lock().unwrap();
    guard.try_reserve(1).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    guard.insert(address as usize, snapshot);
    count.write_unaligned(length);
    out.write_unaligned(address.cast());
    Ok(())
}

unsafe fn release<T>(out: *mut *mut *const T, count: u32, open: &OpenLists<T>) -> Result<(), u32> {
    if out.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let address = out.read_unaligned() as usize;
    let mut guard = open.lock().unwrap();
    match guard.get(&address) {
        Some(list) if list.strings.len() == count as usize => (),
        _ => return Err(ERROR_INVALID_PARAMETER),
    }
    out.write_unaligned(null_mut());
    guard.remove(&address);
    Ok(())
}

pub unsafe extern "win64" fn SetupSetSourceListA(
    flags: u32,
    list: *const LPCSTR,
    count: u32,
) -> BOOL {
    list_result("SetupSetSourceListA", flags, replace(flags, list, count))
}

pub unsafe extern "win64" fn SetupSetSourceListW(
    flags: u32,
    list: *const LPCWSTR,
    count: u32,
) -> BOOL {
    list_result("SetupSetSourceListW", flags, replace(flags, list, count))
}

pub unsafe extern "win64" fn SetupCancelTemporarySourceList() -> BOOL {
    result(
        CURRENT
            .lock()
            .unwrap()
            .take()
            .map(|_| ())
            .ok_or(ERROR_NOT_FOUND),
    )
}

pub unsafe extern "win64" fn SetupAddToSourceListA(flags: u32, source: LPCSTR) -> BOOL {
    list_result("SetupAddToSourceListA", flags, change(flags, source, true))
}

pub unsafe extern "win64" fn SetupAddToSourceListW(flags: u32, source: LPCWSTR) -> BOOL {
    list_result("SetupAddToSourceListW", flags, change(flags, source, true))
}

pub unsafe extern "win64" fn SetupRemoveFromSourceListA(flags: u32, source: LPCSTR) -> BOOL {
    list_result(
        "SetupRemoveFromSourceListA",
        flags,
        change(flags, source, false),
    )
}

pub unsafe extern "win64" fn SetupRemoveFromSourceListW(flags: u32, source: LPCWSTR) -> BOOL {
    list_result(
        "SetupRemoveFromSourceListW",
        flags,
        change(flags, source, false),
    )
}

pub unsafe extern "win64" fn SetupQuerySourceListA(
    flags: u32,
    out: *mut *mut LPCSTR,
    count: *mut u32,
) -> BOOL {
    list_result(
        "SetupQuerySourceListA",
        flags,
        query(flags, out, count, &ANSI),
    )
}

pub unsafe extern "win64" fn SetupQuerySourceListW(
    flags: u32,
    out: *mut *mut LPCWSTR,
    count: *mut u32,
) -> BOOL {
    list_result(
        "SetupQuerySourceListW",
        flags,
        query(flags, out, count, &WIDE),
    )
}

pub unsafe extern "win64" fn SetupFreeSourceListA(out: *mut *mut LPCSTR, count: u32) -> BOOL {
    result(release(out, count, &ANSI))
}

pub unsafe extern "win64" fn SetupFreeSourceListW(out: *mut *mut LPCWSTR, count: u32) -> BOOL {
    result(release(out, count, &WIDE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};
    use std::ptr::null;

    pub(super) struct Restore(pub(super) Option<SourceList>);
    impl Drop for Restore {
        fn drop(&mut self) {
            *CURRENT.lock().unwrap() = self.0.take();
        }
    }

    #[test]
    fn temporary_sources_override_permanent_requests_and_own_query_snapshots() {
        let _restore = Restore(CURRENT.lock().unwrap().take());
        unsafe {
            assert_eq!(SetupCancelTemporarySourceList(), FALSE);
            assert_eq!(SetupSetSourceListA(USER, null(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            let mut first = *b"F:\\x86\0";
            let mut raw = [0u8; 25];
            let entries = raw.as_mut_ptr().add(1).cast::<LPCSTR>();
            entries.write_unaligned(first.as_ptr());
            entries.add(1).write_unaligned(b"G:\\dir\\child\0".as_ptr());
            entries.add(2).write_unaligned(b"G:\\directory\0".as_ptr());
            assert_eq!(SetupSetSourceListA(TEMPORARY | NOBROWSE, entries, 3), TRUE);
            first.fill(0);

            let mut bytes = [0xaau8; 14];
            let wide = bytes.as_mut_ptr().add(1).cast::<*mut LPCWSTR>();
            let count = bytes.as_mut_ptr().add(9).cast::<u32>();
            assert_eq!(SetupQuerySourceListW(SYSTEM, wide, count), TRUE);
            assert_eq!(count.read_unaligned(), 3);
            let original = wide.read_unaligned();
            assert_eq!(from_wide(original.read_unaligned()), "F:");
            assert_eq!(from_wide(original.add(1).read_unaligned()), r"G:\dir\child");
            assert_eq!((bytes[0], bytes[13]), (0xaa, 0xaa));
            assert_eq!(SetupFreeSourceListW(wide, 4), FALSE);
            assert_eq!(SetupFreeSourceListA(wide.cast(), 3), FALSE);
            assert_eq!(wide.read_unaligned(), original);
            assert_eq!(
                SetupRemoveFromSourceListW(USER | SUBDIRS, to_wide_z(r"g:\DIR\").as_ptr()),
                TRUE
            );
            assert_eq!(SetupAddToSourceListA(SYSTEM, b"H:\\extra\0".as_ptr()), TRUE);
            assert_eq!(
                SetupAddToSourceListW(APPEND | SYSIFADMIN, to_wide_z(r"f:\X86").as_ptr()),
                TRUE
            );
            assert_eq!(SetupAddToSourceListA(SUBDIRS, b"I:\0".as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_FLAGS);

            // A malformed second element must not publish the first.
            let value = to_wide_z("ignored");
            let malformed = [value.as_ptr(), null()];
            assert_eq!(SetupSetSourceListW(TEMPORARY, malformed.as_ptr(), 2), FALSE);
            let mut ansi = null_mut();
            let mut len = 0;
            assert_eq!(
                SetupQuerySourceListA(USER | NOSTRIPPLATFORM, &mut ansi, &mut len),
                TRUE
            );
            assert_eq!(len, 3);
            let actual = (0..len as usize)
                .map(|n| from_ansi(ansi.add(n).read_unaligned()))
                .collect::<Vec<_>>();
            assert_eq!(actual, [r"H:\extra", r"G:\directory", r"f:\X86"]);
            // A caller overwriting an element cannot change what gets freed.
            ansi.add(1).write_unaligned(null());
            assert_eq!(SetupFreeSourceListA(&mut ansi, len), TRUE);
            assert!(ansi.is_null());
            assert_eq!(SetupFreeSourceListA(&mut ansi, len), FALSE);
            assert_eq!(SetupRemoveFromSourceListA(0, b"H:\\extra\0".as_ptr()), TRUE);
            assert_eq!(SetupSetSourceListW(TEMPORARY, null(), 0), TRUE);
            assert_eq!(SetupQuerySourceListA(0, &mut ansi, &mut len), TRUE);
            assert_eq!(len, 0);
            assert_eq!(SetupFreeSourceListA(&mut ansi, len), TRUE);
            assert_eq!(SetupCancelTemporarySourceList(), TRUE);
            assert_eq!(SetupQuerySourceListA(0, &mut ansi, &mut len), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(from_wide(original.add(1).read_unaligned()), r"G:\dir\child");
            assert_eq!(SetupFreeSourceListW(wide, 3), TRUE);
            assert!(wide.read_unaligned().is_null());
        }
    }

    #[test]
    fn unavailable_persistent_lists_leave_callers_and_current_sources_intact() {
        let _restore = Restore(CURRENT.lock().unwrap().take());
        let value = to_wide_z(r"V:\new");
        unsafe {
            let marker = value.as_ptr();
            let mut one = marker;
            let sentinel = std::ptr::from_mut(&mut one);
            let mut list = sentinel;
            let mut count = 24;
            assert_eq!(SetupQuerySourceListW(USER, &mut list, &mut count), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!((list, count), (sentinel, 24));
            assert_eq!(SetupAddToSourceListW(SYSTEM, value.as_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(
                SetupRemoveFromSourceListA(USER, b"V:\\new\0".as_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(SetupSetSourceListW(SYSTEM, null(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            let original = b"R:\\original\0".as_ptr();
            assert_eq!(SetupSetSourceListA(TEMPORARY, &original, 1), TRUE);
            assert_eq!(SetupSetSourceListW(USER, &marker, 1), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            list = null_mut();
            assert_eq!(SetupQuerySourceListW(0, &mut list, &mut count), TRUE);
            assert_eq!(count, 1);
            assert_eq!(from_wide(list.read_unaligned()), r"R:\original");
            assert_eq!(SetupFreeSourceListW(&mut list, count), TRUE);
        }
    }

    #[test]
    fn only_trailing_platform_components_are_removed_from_media_paths() {
        let _restore = Restore(CURRENT.lock().unwrap().take());
        unsafe {
            let entries = [
                b"R:\\Alpha\0".as_ptr(),
                b"S:\\pkg\\MIPS\\\0".as_ptr(),
                b"T:\\ppc\\tools\0".as_ptr(),
                b"U:\\ppc2\0".as_ptr(),
            ];
            assert_eq!(SetupSetSourceListA(TEMPORARY, entries.as_ptr(), 4), TRUE);
            let mut paths = null_mut();
            let mut count = 0;
            assert_eq!(SetupQuerySourceListW(0, &mut paths, &mut count), TRUE);
            assert_eq!(count, 4);
            let actual: Vec<_> = (0..count as usize)
                .map(|i| from_wide(paths.add(i).read_unaligned()))
                .collect();
            assert_eq!(actual, [r"R:", r"S:\pkg", r"T:\ppc\tools", r"U:\ppc2"]);
            assert_eq!(SetupFreeSourceListW(&mut paths, count), TRUE);
        }
    }

    #[test]
    fn source_list_bindings_preserve_pointer_indirection() {
        let query: unsafe extern "win64" fn(u32, *mut *mut LPCWSTR, *mut u32) -> BOOL =
            SetupQuerySourceListW;
        let free: unsafe extern "win64" fn(*mut *mut LPCSTR, u32) -> BOOL = SetupFreeSourceListA;
        for (name, expected) in [
            ("SetupQuerySourceListW", query as *const ()),
            ("SetupFreeSourceListA", free as *const ()),
            ("SetupSetSourceListA", SetupSetSourceListA as *const ()),
            (
                "SetupCancelTemporarySourceList",
                SetupCancelTemporarySourceList as *const (),
            ),
        ] {
            assert_eq!(
                crate::lookup("setupapi.dll", name),
                Some(expected),
                "{name}"
            );
        }
    }
}
