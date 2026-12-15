//! Guest process NLS state and read-only section mappings. Based on Wine
//! 12.0-rc2 dlls/ntdll/{locale.c,unix/env.c}, include/winternl.h.
//! Copyright (C) Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

#[path = "language/charmaps.rs"]
mod charmaps;
#[path = "language/locale.rs"]
mod locale;
#[path = "language/pages.rs"]
mod pages;
#[path = "language/sections.rs"]
mod sections;
#[path = "language/translations.rs"]
mod translations;

use super::custom_cp::NlsTableInfo;
use super::registry::{writable, write};
use super::STATUS_SUCCESS;
use crate::types::NTSTATUS;
use sections::{Section, View};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::Mutex;

pub(super) use translations::{ansi_char, case_unit, Codec};

// The existing guest default is en-US. These three settings are independent
// in Wine. Neither the macOS process locale nor any persistent setting changes.
static USER_LCID: AtomicU32 = AtomicU32::new(0x0409);
static SYSTEM_LCID: AtomicU32 = AtomicU32::new(0x0409);
static USER_UI: AtomicU16 = AtomicU16::new(0x0409);

fn locale_slot(user: bool) -> &'static AtomicU32 {
    if user {
        &USER_LCID
    } else {
        &SYSTEM_LCID
    }
}

pub(crate) fn default_locale(user: bool) -> u32 {
    locale_slot(user).load(Ordering::Acquire)
}

pub(crate) fn default_ui_language() -> u16 {
    USER_UI.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn NtSetDefaultLocale(user: u8, lcid: u32) -> NTSTATUS {
    if locale_slot(user != 0).swap(lcid, Ordering::AcqRel) != lcid {
        crate::kernel32::nls_more::bump_cache_update_count();
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtSetDefaultUILanguage(language: u16) -> NTSTATUS {
    USER_UI.store(language, Ordering::Release);
    STATUS_SUCCESS
}

// File and NLS helpers internally use Win32 APIs. An NT caller observes
// only the returned NTSTATUS, even when one of those helpers fails.
struct PreserveLastError(u32);
impl Drop for PreserveLastError {
    fn drop(&mut self) {
        crate::teb::set_last_error(self.0);
    }
}

pub unsafe extern "win64" fn NtGetNlsSectionPtr(
    kind: u32,
    id: u32,
    _unknown: *mut c_void,
    out: *mut *mut c_void,
    size: *mut usize,
) -> NTSTATUS {
    let _error = PreserveLastError(crate::teb::last_error());
    let section = match Section::from_type(kind, id) {
        Ok(section) => section,
        Err(status) => return status,
    };
    if let Err(status) = writable(out.cast(), 8).and_then(|_| writable(size.cast(), 8)) {
        return status;
    }
    let view = match section.map() {
        Ok(view) => view,
        Err(status) => return status,
    };
    if let Err(status) = write(out.cast(), &view.base.to_le_bytes())
        .and_then(|_| write(size.cast(), &view.size.to_le_bytes()))
    {
        view.discard();
        return status;
    }
    STATUS_SUCCESS
}

static CACHED_LOCALE: Mutex<Option<(View, u32)>> = Mutex::new(None);

/// Return the guest address, mapping generation and private source of our locale.nls table.
/// A guest-supplied file may use a different layout, even at the same size.
pub(crate) unsafe fn generated_locale_table() -> Option<(usize, u64, &'static [u8])> {
    let _error = PreserveLastError(crate::teb::last_error());
    let mut base = std::ptr::null_mut();
    let mut id = 0;
    locale_view(&mut base, &mut id, true).ok()?;
    let (view, _) = (*crate::thread::defer_lock(&CACHED_LOCALE))?;
    if view.base != base as usize || !view.generated() || !view.live() {
        return None;
    }
    let data = locale::data().ok()?;
    let start = u32::from_le_bytes(data[16..20].try_into().ok()?) as usize;
    let end = u32::from_le_bytes(data[20..24].try_into().ok()?) as usize;
    let table = data.get(start..end)?;
    let addr = view.base.checked_add(start)?;
    (end <= view.size
        && crate::kernel32::memory::inaccessible(addr, table.len(), false).is_none()
        && view.live())
    .then_some((addr, view.generation, table))
}

unsafe fn locale_view(
    out: *mut *mut c_void,
    locale: *mut u32,
    cache: bool,
) -> Result<(), NTSTATUS> {
    let _error = PreserveLastError(crate::teb::last_error());
    writable(out.cast(), 8)?;
    writable(locale.cast(), 4)?;
    let mut pending = cache.then(|| crate::thread::defer_lock(&CACHED_LOCALE));
    if let Some((view, id)) = pending
        .as_deref()
        .copied()
        .flatten()
        .filter(|(v, _)| v.live())
    {
        write(out.cast(), &view.base.to_le_bytes())?;
        return write(locale.cast(), &id.to_le_bytes());
    }

    // NtInitializeNlsFiles publishes the current system LCID even on
    // mapping failure. The Rtl wrapper uses private storage for this step.
    let id = default_locale(false);
    let view = match Section::Locale.map() {
        Ok(view) => view,
        Err(status) => {
            if !cache {
                write(locale.cast(), &id.to_le_bytes())?;
            }
            return Err(status);
        }
    };
    if let Err(status) = write(out.cast(), &view.base.to_le_bytes())
        .and_then(|_| write(locale.cast(), &id.to_le_bytes()))
    {
        view.discard();
        return Err(status);
    }
    if let Some(slot) = pending.as_deref_mut() {
        *slot = Some((view, id));
    }
    Ok(())
}

// The LARGE_INTEGER argument is reserved. Wine does not write the mapping
// size there. NtInitializeNlsFiles gives the caller a new mapping while the
// Rtl entry point shares one mapping and the LCID of its first successful call.
pub unsafe extern "win64" fn NtInitializeNlsFiles(
    out: *mut *mut c_void,
    locale: *mut u32,
    _reserved: *mut i64,
) -> NTSTATUS {
    locale_view(out, locale, false)
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn RtlGetLocaleFileMappingAddress(
    out: *mut *mut c_void,
    locale: *mut u32,
    _reserved: *mut i64,
) -> NTSTATUS {
    locale_view(out, locale, true)
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn RtlResetRtlTranslations(info: *const NlsTableInfo) {
    let _error = PreserveLastError(crate::teb::last_error());
    if translations::reset(info).is_none() {
        log::warn!("RtlResetRtlTranslations: rejected malformed or inaccessible NLS tables");
    }
}

#[cfg(test)]
#[path = "language/tests.rs"]
mod tests;
