//! Shared CLR error resources for the legacy hosting entries and ICLRRuntimeInfo.
//! ABI and failure output follow Wine 12.0-rc2 dlls/mscoree/mscoree_main.c
//! (Copyright 2006 Paul Chitescu, LGPL-2.1-or-later), include/corerror.h
//! and Microsoft Learn's LoadStringRC, LoadStringRCEx and LoadErrorString.
//! These messages describe errors in the local runtime. Unknown HRESULTs
//! must not yield a fabricated string or a successful lookup.

use crate::kernel32::{memory::inaccessible, process::system_message, string::GetThreadLocale};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, LPWSTR, S_OK};
use std::ptr::{copy_nonoverlapping, null_mut};

const SHORT: HRESULT = 0x8007_007au32 as i32;

// The embedded runtime has neutral English resources and a small set of
// localized hosting messages. Resolve the primary language before falling
// back to the neutral resource, as for a missing satellite.
fn message(locale: u32, id: u32) -> Result<&'static str, HRESULT> {
    if id == 0 {
        return Err(E_FAIL);
    }
    let locale = if locale == u32::MAX {
        unsafe { GetThreadLocale() }
    } else {
        locale
    };
    let language = locale & 0x3ff;
    Ok(match (language, id) {
        (7, 0x8013_1700) => "Die Common Language Runtime konnte nicht geladen werden.",
        (7, 0x8013_1701) => "Die Runtime exportiert die angeforderte Funktion nicht.",
        (7, 0x8013_1522) => "Der angeforderte Typ konnte nicht geladen werden.",
        (12, 0x8013_1700) => "Impossible de charger le Common Language Runtime.",
        (12, 0x8013_1701) => "Le runtime n’exporte pas la fonction demandée.",
        (12, 0x8013_1522) => "Impossible de charger le type demandé.",
        (_, 0x8000_4001) => "The requested operation is not implemented.",
        (_, 0x8000_4002) => "The requested interface is unavailable.",
        (_, 0x8000_4003) => "An invalid pointer was supplied.",
        (_, 0x8000_4005) => "The operation failed.",
        (_, 0x8007_000b) => "The file is not a valid executable image.",
        (_, 0x8013_1014) => "The application domain has been unloaded.",
        (_, 0x8013_1018) => "The module does not contain an assembly manifest.",
        (_, 0x8013_101b) => "The assembly requires a newer version of the runtime.",
        (_, 0x8013_1040) => "The assembly manifest does not match the requested identity.",
        (_, 0x8013_1045) => "The assembly signature could not be verified.",
        (_, 0x8013_1047) => "The assembly name is invalid.",
        (_, 0x8013_141a) => "The strong name is invalid.",
        (_, 0x8013_141b) => "The assembly has no strong name.",
        (_, 0x8013_141d) => "The assembly image is invalid.",
        (_, 0x8013_141e) => "The public key is invalid.",
        (_, 0x8013_1420) => "The signature does not match the assembly.",
        (_, 0x8013_1500) => "A managed exception was thrown.",
        (_, 0x8013_1502) => "An argument is outside the permitted range.",
        (_, 0x8013_1508) => "An index is outside the array bounds.",
        (_, 0x8013_1509) => "The operation is invalid in the current state.",
        (_, 0x8013_1511) => "The requested field was not found.",
        (_, 0x8013_1512) => "The requested member was not found.",
        (_, 0x8013_1513) => "The requested method was not found.",
        (_, 0x8013_1515) => "The operation is not supported.",
        (_, 0x8013_1522) => "The requested type could not be loaded.",
        (_, 0x8013_1523) => "The entry point was not found.",
        (_, 0x8013_1524) => "The requested library could not be loaded.",
        (_, 0x8013_153a) => "The program contains invalid managed code.",
        (_, 0x8013_1604) => "The invoked method threw an exception.",
        (_, 0x8013_1621) => "The file or assembly could not be loaded.",
        (_, 0x8013_1700) => "The common language runtime could not be loaded.",
        (_, 0x8013_1701) => "The runtime does not export the requested function.",
        (_, 0x8013_1702) => "The runtime installation directory could not be found.",
        (_, 0x8013_1703) => "The runtime installation is incomplete.",
        (_, 0x8013_1704) => "The legacy runtime has already been bound.",
        (_, 0x8013_1705) => "The runtime is shutting down.",
        (_, code) if code & 0xffff_0000 == 0x8007_0000 => system_message(code).ok_or(E_NOTIMPL)?,
        _ => return Err(E_NOTIMPL),
    })
}

unsafe fn copy_message(buffer: LPWSTR, cap: u32, words: &[u16]) -> HRESULT {
    if buffer.is_null() || cap == 0 {
        return E_INVALIDARG;
    }
    if inaccessible(buffer as usize, 2, true).is_some() {
        return E_POINTER;
    }
    buffer.write_unaligned(0);
    if (cap as usize) < words.len() {
        return SHORT;
    }
    let bytes = std::mem::size_of_val(words);
    if inaccessible(buffer as usize, bytes, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(words.as_ptr().cast::<u8>(), buffer.cast(), bytes);
    S_OK
}

pub unsafe extern "win64" fn LoadStringRC(
    id: u32,
    buffer: LPWSTR,
    cap: i32,
    quiet: i32,
) -> HRESULT {
    LoadStringRCEx(u32::MAX, id, buffer, cap, quiet, null_mut())
}

pub unsafe extern "win64" fn LoadStringRCEx(
    locale: u32,
    id: u32,
    buffer: LPWSTR,
    cap: i32,
    _quiet: i32,
    used: *mut i32,
) -> HRESULT {
    if buffer.is_null() || cap <= 0 {
        return E_INVALIDARG;
    }
    if inaccessible(buffer as usize, 2, true).is_some()
        || (!used.is_null() && inaccessible(used as usize, 4, true).is_some())
    {
        return E_POINTER;
    }
    buffer.write_unaligned(0);
    if !used.is_null() {
        used.write_unaligned(0);
    }
    let text = match message(locale, id) {
        Ok(text) => text,
        Err(hr) => return hr,
    };
    let words = crate::strings::to_wide_z(text);
    let hr = copy_message(buffer, cap as u32, &words);
    if hr == S_OK && !used.is_null() {
        used.write_unaligned((words.len() - 1) as i32);
    }
    hr
}

// The COM method's count is both input capacity and required size,
// including the terminator. The legacy Ex function reports only text.
pub(super) unsafe fn load_error_string(
    locale: i32,
    id: u32,
    buffer: LPWSTR,
    count: *mut u32,
) -> HRESULT {
    if count.is_null() || inaccessible(count as usize, 4, true).is_some() {
        return E_POINTER;
    }
    let cap = if buffer.is_null() {
        0
    } else if inaccessible(count as usize, 4, false).is_some() {
        return E_POINTER;
    } else {
        count.read_unaligned()
    };
    let text = match message(locale as u32, id) {
        Ok(text) => text,
        Err(hr) => {
            count.write_unaligned(0);
            if !buffer.is_null() && cap > 0 && inaccessible(buffer as usize, 2, true).is_none() {
                buffer.write_unaligned(0);
            }
            return hr;
        }
    };
    let words = crate::strings::to_wide_z(text);
    count.write_unaligned(words.len() as u32);
    copy_message(buffer, cap, &words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_and_numbered_message_lookups_share_one_entry() {
        let entry = Some(LoadStringRC as *const ());
        assert_eq!(crate::lookup_ordinal("mscoree.dll", 22), entry);
        assert_eq!(crate::lookup("mscoree.dll", "LoadStringRC"), entry);
        assert_eq!(crate::lookup("mscorwks.dll", "LoadStringRC"), entry);
        assert_eq!(crate::lookup("mscoree.dll", "#22"), None);
    }

    #[test]
    fn localized_utf16_and_exact_capacity_preserve_sentinels() {
        unsafe {
            let mut bytes = [0xeeu8; 259];
            let buf = bytes.as_mut_ptr().add(1).cast::<u16>();
            let mut storage = [0xadu8; 6];
            let used = storage.as_mut_ptr().add(1).cast::<i32>();
            let id = 0x8013_1701;
            let mut required = 0;
            assert_eq!(
                load_error_string(0x40c, id, null_mut(), &mut required),
                E_INVALIDARG
            );
            assert!(required > 1 && required < 128);
            assert_eq!(
                LoadStringRCEx(0x40c, id, buf, required as i32, 1, used),
                S_OK
            );
            assert_eq!(used.read_unaligned(), required as i32 - 1);
            assert_eq!((storage[0], storage[5]), (0xad, 0xad));
            assert_eq!(bytes[0], 0xee);
            assert_eq!(bytes[1 + required as usize * 2], 0xee);
            let words: Vec<u16> = (0..required as usize)
                .map(|i| buf.add(i).read_unaligned())
                .collect();
            assert_eq!(words.last(), Some(&0));
            assert_eq!(
                String::from_utf16(&words[..words.len() - 1]).unwrap(),
                message(0x40c, id).unwrap()
            );
            assert_ne!(message(0x409, id), message(0x40c, id));
            assert_eq!(
                LoadStringRCEx(0x40c, id, buf, required as i32 - 1, 0, used),
                SHORT
            );
            assert_eq!((used.read_unaligned(), buf.read_unaligned()), (0, 0));
            assert_eq!(buf.add(1).read_unaligned(), words[1]);
            assert_eq!(LoadStringRC(0x8007_0002, buf, 128, 0), S_OK);
        }
    }

    #[test]
    fn rejected_buffers_are_untouched_and_failed_lookups_empty_the_string() {
        unsafe {
            let mut buf = [0xdead; 3];
            let mut used = 41;
            for cap in [0, -1, i32::MIN] {
                assert_eq!(
                    LoadStringRCEx(0, 1, buf.as_mut_ptr(), cap, 1, &mut used),
                    E_INVALIDARG
                );
                assert_eq!(used, 41);
                assert_eq!(buf, [0xdead; 3]);
            }
            assert_eq!(LoadStringRC(1, null_mut(), 1, 0), E_INVALIDARG);
            for (id, expected) in [(0, E_FAIL), (0xdeaf_beef, E_NOTIMPL)] {
                assert_eq!(
                    LoadStringRCEx(0, id, buf.as_mut_ptr(), 2, 0, &mut used),
                    expected
                );
                assert_eq!(used, 0);
                assert_eq!(buf, [0, 0xdead, 0xdead]);
                buf[0] = 0xdead;
            }
        }
    }
}
