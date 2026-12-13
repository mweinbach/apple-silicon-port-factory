//! Writable palette dispatch cells from Wine 12.0-rc2 dlls/gdi32/dc.c
//! (1993, 1994 Alexandre Julliard, 1997 Bertho A. Stultiens, 1999 Huw D M
//! Davies, 2021 Jacek Caban for CodeWeavers).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{wmf, RealizePalette, SelectPalette};
use std::cell::Cell;
use std::sync::atomic::{AtomicPtr, Ordering};

/// Native-only callers have direct Win64 entry points. The loader replaces
/// them with mapped x86-64 addresses before a guest can inspect the cells.
/// The writable cells are data, separate from the immutable code pages.
pub(in crate::misc::gdi32) static SELECT: AtomicPtr<()> = AtomicPtr::new(SelectPalette as *mut ());
pub(in crate::misc::gdi32) static REALIZE: AtomicPtr<()> =
    AtomicPtr::new(RealizePalette as *mut ());
static SELECT_ENTRY: AtomicPtr<()> = AtomicPtr::new(SelectPalette as *mut ());
static REALIZE_ENTRY: AtomicPtr<()> = AtomicPtr::new(RealizePalette as *mut ());

pub fn initialize_palette_exports(select: usize, realize: usize) {
    for (entry, cell, address) in [
        (&SELECT_ENTRY, &SELECT, select),
        (&REALIZE_ENTRY, &REALIZE, realize),
    ] {
        if address == 0 {
            continue;
        }
        let mapped = address as *mut ();
        let old = entry.swap(mapped, Ordering::AcqRel);
        let _ = cell.compare_exchange(old, mapped, Ordering::AcqRel, Ordering::Acquire);
    }
}

thread_local! {
    static ACTIVE:Cell<u8>=const{Cell::new(0)};
}

struct Dispatch(u8);
impl Drop for Dispatch {
    fn drop(&mut self) {
        ACTIVE.with(|a| a.set(a.get() & !self.0));
    }
}

/// A replacement may call the saved entry. That invocation uses the native
/// palette path while the other operation and other threads remain hookable.
pub(super) unsafe fn hook(select: bool, dc: usize, palette: usize, bg: u16) -> Option<usize> {
    let (entry, cell, mask) = if select {
        (&SELECT_ENTRY, &SELECT, 1)
    } else {
        (&REALIZE_ENTRY, &REALIZE, 2)
    };
    let ptr = cell.load(Ordering::Acquire);
    if ptr == entry.load(Ordering::Acquire) || ACTIVE.with(|a| a.get() & mask != 0) {
        return None;
    }
    if !wmf::valid_callback(ptr as usize) {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return Some(0);
    }
    ACTIVE.with(|a| a.set(a.get() | mask));
    let _guard = Dispatch(mask);
    Some(crate::call_guest8(
        ptr as usize,
        dc as u64,
        palette as u64,
        bg as u64,
        0,
        0,
        0,
        0,
        0,
    ) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn palette_data_exports_are_cells_not_code() {
        use crate::misc::gdi32::EXTRA_EXPORTS;
        for (name, cell) in [
            ("pfnSelectPalette", &SELECT),
            ("pfnRealizePalette", &REALIZE),
        ] {
            let data = EXTRA_EXPORTS.iter().find(|e| e.name == name).unwrap();
            assert_eq!(data.ptr.0 as usize, cell as *const AtomicPtr<()> as usize);
            let entry = cell.load(Ordering::Acquire);
            assert!(!entry.is_null());
            assert_ne!(entry as usize, data.ptr.0 as usize);
        }
    }
}
