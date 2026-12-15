//! Handle accounting for GetGuiResources. The handle families match the
//! Microsoft Learn “User Objects” and “GDI Objects” tables. Count handles at
//! publication and removal, not references to a window, selected bitmap,
//! cursor shape or shared accelerator table. No caller takes every UI lock
//! to obtain a snapshot.

use std::collections::{HashMap, TryReserveError};
use std::hash::Hash;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};

// Low 32 bits = live USER handles. High 32 bits = high-water mark.
// Publish both at once so a transient object between queries is counted.
static USER: AtomicU64 = AtomicU64::new(0);

pub(super) fn live_user_handles() -> u32 {
    USER.load(Ordering::Acquire) as u32
}

pub(super) fn acquired(count: u32) {
    let _ = USER.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        let current = (value as u32).saturating_add(count) as u64;
        Some(((value >> 32).max(current) << 32) | current)
    });
}

pub(super) fn released(count: u32) {
    if count != 0 {
        let _ = USER.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            (value as u32 >= count).then(|| value - count as u64)
        });
    }
}

/// Read-only dereferencing makes accidental unmetered insertions a type
/// error. Changing an object's metadata or replacing its payload in place
/// leaves the number of published handles unchanged.
pub(super) struct UserMap<K, V>(HashMap<K, V>);

impl<K, V> Default for UserMap<K, V> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K, V> Deref for UserMap<K, V> {
    type Target = HashMap<K, V>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<K: Hash + Eq, V> UserMap<K, V> {
    pub(super) fn insert(&mut self, key: K, value: V) -> Option<V> {
        let old = self.0.insert(key, value);
        if old.is_none() {
            acquired(1);
        }
        old
    }

    pub(super) fn remove(&mut self, key: &K) -> Option<V> {
        let old = self.0.remove(key);
        if old.is_some() {
            released(1);
        }
        old
    }

    pub(super) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.0.get_mut(key)
    }

    pub(super) fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.0.try_reserve(additional)
    }
}

impl<K, V> Drop for UserMap<K, V> {
    fn drop(&mut self) {
        released(self.0.len() as u32);
    }
}

// ABI: Wine 12.0-rc2 dlls/user32/user32.spec. GR_GLOBAL requests a
// session-wide measurement, which this process-local runtime cannot give.
pub unsafe extern "win64" fn GetGuiResources(process: crate::types::HANDLE, flags: u32) -> u32 {
    use crate::kernel32::process::{GetCurrentProcessId, GetProcessId};
    use crate::types::err;
    if !matches!(flags, 0 | 1 | 2 | 4) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if process as isize == -2 {
        log::warn!("GetGuiResources: no shared session counters for GR_GLOBAL");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let pid = GetProcessId(process);
    if pid == 0 {
        return 0;
    }
    if pid != GetCurrentProcessId() {
        log::warn!("GetGuiResources: child process counters are not shared");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let result = match flags {
        1 => live_user_handles(),
        4 => (USER.load(Ordering::Relaxed) >> 32) as u32,
        _ => {
            let (live, peak) = crate::misc::gdi32::gui_resource_counts();
            if flags == 0 {
                live
            } else {
                peak
            }
        }
    };
    if result == 0 {
        crate::teb::set_last_error(0);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::misc::gdi32::{CreateSolidBrush, DeleteObject};
    use crate::types::{err, HANDLE, TRUE};
    use crate::user32::misc::{CreateMenu, CreatePopupMenu, DestroyMenu};
    use crate::user32::window::{BeginDeferWindowPos, EndDeferWindowPos};

    #[test]
    fn count_and_peak_follow_published_handles_across_distinct_tables() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let api: unsafe extern "win64" fn(HANDLE, u32) -> u32 = GetGuiResources;
        assert_eq!(
            crate::lookup("user32.dll", "GetGuiResources"),
            Some(api as *const ())
        );
        unsafe {
            let user = api(CURRENT_PROCESS, 1);
            let first = CreateMenu();
            let second = CreatePopupMenu();
            let batch = BeginDeferWindowPos(2);
            assert_ne!(first, 0);
            assert_ne!(second, 0);
            assert!(!batch.is_null());
            assert_eq!(api(CURRENT_PROCESS, 1), user + 3);
            assert_eq!(EndDeferWindowPos(batch), TRUE);
            assert_eq!(api(CURRENT_PROCESS, 1), user + 2);
            assert_eq!(DestroyMenu(first), TRUE);
            assert_eq!(DestroyMenu(second), TRUE);
            assert_eq!(api(CURRENT_PROCESS, 1), user);
            assert!(api(CURRENT_PROCESS, 4) >= user + 3);
            let gdi = api(CURRENT_PROCESS, 0);
            let brush = CreateSolidBrush(0x123456);
            assert_ne!(brush, 0);
            assert_eq!(api(CURRENT_PROCESS, 0), gdi + 1);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(api(CURRENT_PROCESS, 0), gdi);
            assert!(api(CURRENT_PROCESS, 2) > gdi);
            assert_eq!(api(std::ptr::null_mut(), 0), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(api(CURRENT_PROCESS, 3), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(api(-2isize as HANDLE, 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn replacing_a_handle_does_not_inflate_usage() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let before = USER.load(Ordering::Relaxed) as u32;
        {
            let mut map = UserMap::default();
            assert_eq!(map.insert(42u32, 1), None);
            assert_eq!(map.insert(42, 2), Some(1));
            assert_eq!(map.remove(&0), None);
            assert_eq!(USER.load(Ordering::Relaxed) as u32, before + 1);
        }
        assert_eq!(USER.load(Ordering::Relaxed) as u32, before);
    }
}
