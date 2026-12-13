//! OID registrations from Wine 12 dlls/cryptnet/cryptnet_main.c, 2006
//! Maarten Lankhorst and 2007 Juan Lang (LGPL-2.1-or-later). These calls
//! modify only the guest registry. They never activate an arbitrary DLL.

use super::{crypt32, err, HRESULT, LPCSTR, S_OK};
use crate::strings::to_wide_z;
use crate::teb::last_error;
use std::sync::Mutex;

const STORE: LPCSTR = c"CertDllOpenStoreProv".as_ptr().cast();
const REVOCATION: LPCSTR = c"CertDllVerifyRevocation".as_ptr().cast();
const CALLBACK: LPCSTR = c"LdapProvOpenStore".as_ptr().cast();
const DLL: &str = "cryptnet.dll";
const IDS: [LPCSTR; 2] = [c"Ldap".as_ptr().cast(), 16 as LPCSTR];
static UPDATE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, PartialEq)]
enum Entry {
    Missing,
    Registered,
    Foreign,
}

unsafe fn value(id: LPCSTR, field: &str) -> Result<Option<String>, u32> {
    let mut buf = [0u16; 260];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    let mut kind = 0;
    if crypt32::CryptGetOIDFunctionValue(
        0,
        STORE,
        id,
        to_wide_z(field).as_ptr(),
        &mut kind,
        buf.as_mut_ptr().cast(),
        &mut bytes,
    ) == 0
    {
        return match last_error() {
            err::ERROR_FILE_NOT_FOUND => Ok(None),
            code => Err(code),
        };
    }
    if kind != 1 || bytes < 2 || bytes % 2 != 0 || bytes as usize > std::mem::size_of_val(&buf) {
        return Err(err::ERROR_INVALID_DATA);
    }
    let text = &buf[..(bytes / 2) as usize];
    if text.last() != Some(&0) {
        return Err(err::ERROR_INVALID_DATA);
    }
    String::from_utf16(&text[..text.len() - 1])
        .map(Some)
        .map_err(|_| err::ERROR_INVALID_DATA)
}

unsafe fn entry(id: LPCSTR) -> Result<Entry, u32> {
    Ok(match (value(id, "Dll")?, value(id, "FuncName")?) {
        (None, None) => Entry::Missing,
        (Some(dll), Some(name)) if dll.eq_ignore_ascii_case(DLL) && name == "LdapProvOpenStore" => {
            Entry::Registered
        }
        _ => Entry::Foreign,
    })
}

unsafe fn update(install: bool) -> Result<(), u32> {
    let _guard = UPDATE.lock().unwrap();
    let dll = to_wide_z(DLL);
    let entries = [entry(IDS[0])?, entry(IDS[1])?];
    if install && entries.contains(&Entry::Foreign) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let mut created = Vec::new();
    let result = (|| {
        for (id, state) in IDS.into_iter().zip(entries) {
            if install && state == Entry::Missing {
                if crypt32::CryptRegisterOIDFunction(0, STORE, id, dll.as_ptr(), CALLBACK) == 0 {
                    return Err(last_error());
                }
                created.push(id);
            } else if !install
                && state == Entry::Registered
                && crypt32::CryptUnregisterOIDFunction(0, STORE, id) == 0
            {
                return Err(last_error());
            }
        }
        if install {
            if crypt32::CryptRegisterDefaultOIDFunction(1, REVOCATION, 0, dll.as_ptr()) == 0
                && last_error() != err::ERROR_FILE_EXISTS
            {
                return Err(last_error());
            }
        } else if crypt32::CryptUnregisterDefaultOIDFunction(1, REVOCATION, dll.as_ptr()) == 0
            && last_error() != err::ERROR_FILE_NOT_FOUND
        {
            return Err(last_error());
        }
        Ok(())
    })();
    if result.is_err() {
        for id in created {
            if matches!(entry(id), Ok(Entry::Registered)) {
                crypt32::CryptUnregisterOIDFunction(0, STORE, id);
            }
        }
    }
    result
}

pub(super) unsafe fn change(install: bool) -> HRESULT {
    match update(install) {
        Ok(()) => S_OK,
        Err(0) => crate::types::E_FAIL,
        Err(code) if (code as i32) < 0 => code as i32,
        Err(code) => (0x8007_0000 | (code & 0xffff)) as i32,
    }
}
