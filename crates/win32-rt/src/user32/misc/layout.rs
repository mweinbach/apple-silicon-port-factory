//! Process layout default for new, parentless windows. Adapted from Wine
//! 12.0-rc2 dlls/user32/win.c, Copyright 1993-1994 Alexandre Julliard,
//! and dlls/win32u/sysparams.c, Copyright 1994 Alexandre Julliard, 2019
//! Zhiyi Zhang and 2021 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::types::{BOOL, FALSE, TRUE};
use crate::user32::resources::{Name, Resources};
use crate::user32::{e, guest, set_error};
use std::sync::atomic::{AtomicU32, Ordering};

const UNINITIALIZED: u32 = u32::MAX;
static LAYOUT: AtomicU32 = AtomicU32::new(UNINITIALIZED);

/// VerQueryValueW consumes the root's declared size. Verify the entire
/// version block is present before querying this untrusted resource.
fn version_value<'a>(data: &'a [u8], name: &str, width: usize) -> Option<&'a [u8]> {
    let total = u16::from_le_bytes(data.get(..2)?.try_into().ok()?) as usize;
    if !(6..=data.len()).contains(&total) {
        return None;
    }
    let mut value = std::ptr::null_mut();
    let mut length = 0u32;
    let key = crate::strings::to_wide_z(name);
    if unsafe {
        crate::misc::version::VerQueryValueW(data.as_ptr(), key.as_ptr(), &mut value, &mut length)
    } == FALSE
    {
        return None;
    }
    let offset = (value as usize).checked_sub(data.as_ptr() as usize)?;
    let size = (length as usize).checked_mul(width)?;
    data.get(..total)?.get(offset..offset.checked_add(size)?)
}

/// Honor the version resource's FileDescription direction marker, using the
/// user's language before a neutral or first available translation. Read
/// just the PE resource directory, never map or execute a second image.
fn image_default() -> Option<u32> {
    let filename = crate::try_loader()?.module_path(None)?;
    let resources = Resources::open(&filename).ok()?;
    let version = resources.get(Name::Id(16), Name::Id(1))?;
    let translations = version_value(version, r"\VarFileInfo\Translation", 1)?;
    let language = unsafe { crate::kernel32::string::GetUserDefaultLangID() };
    let (lang, cp) = translations
        .chunks_exact(4)
        .map(|t| {
            (
                u16::from_le_bytes([t[0], t[1]]),
                u16::from_le_bytes([t[2], t[3]]),
            )
        })
        .min_by_key(|&(id, _)| {
            if id == language {
                0
            } else if id == (language & 0x03ff) {
                1
            } else {
                2
            }
        })?;
    let key = format!(r"\StringFileInfo\{lang:04x}{cp:04x}\FileDescription");
    let desc = version_value(version, &key, 2)?;
    Some(desc.starts_with(&[0x0e, 0x20, 0x0e, 0x20]) as u32)
}

pub(crate) fn process_layout() -> u32 {
    let value = LAYOUT.load(Ordering::Acquire);
    if value != UNINITIALIZED {
        return value;
    }
    let last_error = crate::teb::last_error();
    let detected = image_default().unwrap_or(0);
    set_error(last_error);
    // Do not overwrite a concurrent explicit SetProcessDefaultLayout.
    match LAYOUT.compare_exchange(UNINITIALIZED, detected, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => detected,
        Err(current) => current,
    }
}

pub unsafe extern "win64" fn nt_get_process_default_layout(out: *mut u32) -> BOOL {
    if !guest::valid(out as usize, 4, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    out.write_unaligned(LAYOUT.load(Ordering::Acquire));
    TRUE
}

pub unsafe extern "win64" fn GetProcessDefaultLayout(out: *mut u32) -> BOOL {
    if !guest::valid(out as usize, 4, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    out.write_unaligned(process_layout());
    TRUE
}

pub unsafe extern "win64" fn SetProcessDefaultLayout(layout: u32) -> BOOL {
    // Preserve all bits. The low bit controls the WS_EX_LAYOUTRTL default.
    LAYOUT.store(layout, Ordering::Release);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_layout_explicit_flags_and_unaligned_output() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let saved = LAYOUT.load(Ordering::Relaxed);
        unsafe {
            assert_eq!(
                crate::lookup("user32.dll", "GetProcessDefaultLayout"),
                Some(GetProcessDefaultLayout as *const ())
            );
            assert_eq!(
                crate::lookup("user32.dll", "SetProcessDefaultLayout"),
                Some(SetProcessDefaultLayout as *const ())
            );
            assert_eq!(GetProcessDefaultLayout(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            let mut bytes = [0xccu8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(SetProcessDefaultLayout(UNINITIALIZED), TRUE);
            assert_eq!(nt_get_process_default_layout(out), TRUE);
            assert_eq!(out.read_unaligned(), UNINITIALIZED);
            assert_eq!(GetProcessDefaultLayout(out), TRUE);
            assert!(out.read_unaligned() < 2);
            for layout in [7, 1, 0] {
                assert_eq!(SetProcessDefaultLayout(layout), TRUE);
                assert_eq!(GetProcessDefaultLayout(out), TRUE);
                assert_eq!(out.read_unaligned(), layout);
                assert_eq!(process_layout(), layout);
            }
            assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
            SetProcessDefaultLayout(saved);
        }
        assert!(version_value(&[9, 0, 0, 0, 0, 0], "missing", 2).is_none());
    }
}
