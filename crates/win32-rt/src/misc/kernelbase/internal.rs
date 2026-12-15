//! Wine 12.0-rc2 dlls/kernelbase/memory.c, Copyright 1997 Alexandre
//! Julliard. SPDX-License-Identifier: LGPL-2.1-or-later.

use crate::kernel32::memory;
use std::sync::{atomic::AtomicUsize, OnceLock};

// Wine's private global data has two words spanning its array of movable
// handles. Return the same slots used by GlobalAlloc and LocalLock. No
// allocator operation may consume guest edits to these advertised bounds.
pub unsafe extern "win64" fn KernelBaseGetGlobalData() -> *mut usize {
    // Preserve Wine's first two words. Win11 calendar callers read the
    // WCHAR pool from +0x58, outside those slots. Never trust it on input.
    static DATA: OnceLock<[AtomicUsize; 0xd8 / 8]> = OnceLock::new();
    let data = DATA.get_or_init(|| {
        let bounds = memory::global_handle_bounds();
        std::array::from_fn(|i| AtomicUsize::new(bounds.get(i).copied().unwrap_or(0)))
    });
    let pool = super::calendar507::string_pool().unwrap_or(0);
    data[0x58 / 8].store(pool, std::sync::atomic::Ordering::Release);
    data[0].as_ptr()
}

use crate::types::{E_FAIL, E_INVALIDARG, E_POINTER, HRESULT, S_OK};

#[cfg(any(target_os = "macos", test))]
fn inches(width: f64, height: f64) -> Option<f64> {
    let value = width.hypot(height) / 25.4;
    (width > 0.0 && height > 0.0 && value.is_finite()).then_some(value)
}

#[cfg(target_os = "macos")]
fn integrated_diagonal() -> Option<f64> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGDisplayIsBuiltin(display: u32) -> u32;
        fn CGDisplayIsActive(display: u32) -> u32;
        fn CGDisplayScreenSize(display: u32) -> objc2_core_foundation::CGSize;
    }
    crate::macos::display::monitors()
        .iter()
        .find_map(|m| unsafe {
            if m.id == 0 || CGDisplayIsBuiltin(m.id) == 0 || CGDisplayIsActive(m.id) == 0 {
                return None;
            }
            let mm = CGDisplayScreenSize(m.id);
            inches(mm.width, mm.height)
        })
}

#[cfg(not(target_os = "macos"))]
fn integrated_diagonal() -> Option<f64> {
    None
}

// Microsoft Learn GetIntegratedDisplaySize. A primary external monitor,
// logical screen resolution or a default DPI cannot supply panel size.
pub unsafe extern "win64" fn GetIntegratedDisplaySize(size: *mut f64) -> HRESULT {
    if size.is_null() {
        return E_INVALIDARG;
    }
    if !crate::kernel32::guest::writable(size, 8) {
        return E_POINTER;
    }
    let Some(value) = integrated_diagonal() else {
        return E_FAIL;
    };
    if crate::kernel32::guest::write(size, &value.to_le_bytes()).is_err() {
        return E_POINTER;
    }
    S_OK
}

// Wine 12.0-rc2 dlls/kernelbase/loader.c (Robert J. Amstadt, Mike
// McCormack, Alexandre Julliard) and main.c (Michael Müller, Andrey
// Gusev). These private compatibility calls must not activate host DLLs
// or enable a named application-specific workaround. The Wine loader
// intentionally performs no operation here.
pub unsafe extern "win64" fn LoadAppInitDlls() {
    log::trace!("AppInit libraries are disabled in the guest loader");
}

// No application quirk database is installed. The two opaque inputs in
// Wine's private ABI are never dereferenced or treated as string pointers.
pub unsafe extern "win64" fn QuirkIsEnabled3(_name: *const u8, _context: *const u8) -> i32 {
    crate::types::FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_policy_queries_do_not_activate_libraries_or_change_last_error() {
        unsafe {
            crate::teb::set_last_error(0x8123);
            LoadAppInitDlls();
            assert_eq!(
                QuirkIsEnabled3(std::ptr::null(), std::ptr::null()),
                crate::types::FALSE
            );
            assert_eq!(crate::teb::last_error(), 0x8123);
        }
    }

    #[test]
    fn diagonal_is_in_inches_and_invalid_readings_are_rejected() {
        assert!((inches(76.2, 101.6).unwrap() - 5.).abs() < 1e-10);
        assert_eq!(inches(0., 101.), None);
        assert_eq!(inches(76., f64::NAN), None);
        unsafe {
            assert_eq!(GetIntegratedDisplaySize(std::ptr::null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn global_handle_bounds_cover_real_movable_entries() {
        unsafe {
            let bounds = KernelBaseGetGlobalData();
            assert_eq!(bounds, KernelBaseGetGlobalData());
            let start = bounds.read_unaligned();
            let end = bounds.add(1).read_unaligned();
            assert_eq!(end - start, 65536 * 16);
            let h = memory::GlobalAlloc(2, 19);
            assert!((start..end).contains(&(h as usize)));
            assert_eq!((h as usize - start) % 16, 8);
            let flags = h.cast::<usize>().sub(1).read_unaligned();
            assert_eq!(flags & 3, 3);
            assert!(memory::GlobalFree(h).is_null());
        }
    }
}
