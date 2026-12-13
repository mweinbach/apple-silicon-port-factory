//! Compatibility entry points from Wine 12.0-rc2 dlls/gdi32/{dc,objects,text}.c.
//! Copyright 1993, 1994 Alexandre Julliard, 1997 Bertho A. Stultiens,
//! 1997 Alex Korobka, 1999 Huw D M Davies, 2002, 2003 Shachar Shemesh,
//! 2007 Maarten Lankhorst, 2010 CodeWeavers, Aric Stewart, 2021 Jacek
//! Caban for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::macos::display::{self, Monitor};

/// This obsolete API stopped setting the origin at Windows 2000. It
/// always returns FALSE and leaves the old position and LastError intact.
pub unsafe extern "win64" fn FixBrushOrgEx(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _old: *mut POINT,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SetObjectOwner(handle: usize, owner: HANDLE) {
    // Win32 GDI objects here are process-local. Win16 task ownership is
    // not transferable. The compatibility call is void even for a dead
    // handle, and must not change today's DC selection or object lifetime.
    let last = crate::teb::last_error();
    if GetObjectType(handle) == 0 {
        log::debug!("SetObjectOwner: unknown GDI object for owner {owner:p}");
    }
    crate::teb::set_last_error(last);
}

pub unsafe extern "win64" fn GdiDllInitialize(
    _instance: HINSTANCE,
    reason: u32,
    _reserved: LPVOID,
) -> BOOL {
    match reason {
        1 | 2 => {
            // GDI process state and thread-local batching are lazy. Initialize
            // them for callers invoking the compatibility DLL entry directly.
            let _ = objs();
            (GdiGetBatchLimit() != 0) as BOOL
        }
        0 | 3 => GdiFlush(),
        _ => {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

#[derive(Default)]
struct Stamp {
    generation: u32,
    monitors: Vec<Monitor>,
}
impl Stamp {
    fn observe(&mut self, next: Vec<Monitor>) -> u32 {
        if self.generation == 0 || display::display_topology_changed(&self.monitors, &next) {
            self.generation = self.generation.wrapping_add(1).max(1);
            self.monitors = next;
        }
        self.generation
    }
}

/// DdQueryDisplaySettingsUniqueness. Track observable mode changes rather
/// than poll counts. Window work-area changes alone are not mode switches.
pub unsafe extern "win64" fn GdiEntry13() -> u32 {
    static STAMP: OnceLock<Mutex<Stamp>> = OnceLock::new();
    STAMP
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .observe(display::get().monitors)
}

pub unsafe extern "win64" fn EnableEUDC(enable: BOOL) -> BOOL {
    log::debug!("EnableEUDC({enable}): no session EUDC font overlay is registered");
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn GdiInitializeLanguagePack(flags: u32) -> u32 {
    log::debug!(
        "GdiInitializeLanguagePack({flags:#x}): external GDI language modules are unavailable"
    );
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_uniqueness_tracks_resolution_but_ignores_work_area() {
        let mut stamp = Stamp::default();
        let mut monitors = display::get().monitors;
        let first = stamp.observe(monitors.clone());
        monitors[0].work.left = monitors[0].work.left.wrapping_add(1);
        assert_eq!(stamp.observe(monitors.clone()), first);
        monitors[0].rect.right = monitors[0].rect.right.wrapping_add(1);
        assert_eq!(stamp.observe(monitors), first + 1);
    }

    #[test]
    fn obsolete_brush_and_owner_calls_do_not_modify_the_dc() {
        unsafe {
            assert_ne!(
                GdiDllInitialize(std::ptr::null_mut(), 2, std::ptr::null_mut()),
                0
            );
            let dc = CreateCompatibleDC(0);
            SetBrushOrgEx(dc, 3, 4, std::ptr::null_mut());
            let mut p = POINT { x: 5, y: 6 };
            crate::teb::set_last_error(123);
            assert_eq!(FixBrushOrgEx(dc, 7, 8, &mut p), FALSE);
            assert_eq!(p, POINT { x: 5, y: 6 });
            SetObjectOwner(dc, std::ptr::null_mut());
            assert_eq!(crate::teb::last_error(), 123);
            assert_eq!(GetBrushOrgEx(dc, &mut p), TRUE);
            assert_eq!(p, POINT { x: 3, y: 4 });
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(
                GdiDllInitialize(std::ptr::null_mut(), 3, std::ptr::null_mut()),
                TRUE
            );
        }
    }
}
