//! SIP registration and dispatch adapted from Wine 12.0-rc2
//! dlls/crypt32/{sip.c,tests/sip.c}, include/mssip.h.
//! Copyright 2002 Mike McCormack for CodeWeavers, 2005-2008 Juan Lang,
//! 2006 Paul Vriens. SPDX-License-Identifier: LGPL-2.1-or-later
//! Only the builtin WinTrust provider is callable. Guest registry values
//! never designate an address, trigger a module load or change file recognition.

use super::{done, encoded, read_name, subkey, Reg, UPDATE};
use crate::misc::crypt32::{
    self, crypt_error, guest_readable, guest_writable,
    sip::{Subject, UNKNOWN},
};
use crate::types::{err, BOOL, GUID, LPCWSTR, TRUE};
use std::ffi::c_void;

const INVALID: u32 = err::ERROR_INVALID_PARAMETER;
const GROUPS: [&str; 8] = [
    "CryptSIPDllGetSignedDataMsg",
    "CryptSIPDllPutSignedDataMsg",
    "CryptSIPDllCreateIndirectData",
    "CryptSIPDllVerifyIndirectData",
    "CryptSIPDllRemoveSignedDataMsg",
    "CryptSIPDllIsMyFileType",
    "CryptSIPDllIsMyFileType2",
    "CryptSIPDllGetCaps",
];
const METHODS: [&str; 5] = [
    "CryptSIPGetSignedDataMsg",
    "CryptSIPPutSignedDataMsg",
    "CryptSIPCreateIndirectData",
    "CryptSIPVerifyIndirectData",
    "CryptSIPRemoveSignedDataMsg",
];

#[repr(C)]
struct AddProvider {
    size: u32,
    subject: *const GUID,
    dll: LPCWSTR,
    magic: LPCWSTR,
    identify: LPCWSTR,
    methods: [LPCWSTR; 5],
    identify_name: LPCWSTR,
}

#[repr(C)]
struct Dispatch {
    size: u32,
    handle: usize,
    methods: [usize; 5],
}

const _: () = assert!(size_of::<AddProvider>() == 88 && size_of::<Dispatch>() == 56);

fn builtin(guid: GUID) -> bool {
    [Subject::Image, Subject::Cabinet, Subject::Catalog]
        .into_iter()
        .any(|s| {
            let id = s.guid();
            guid.data1 == id.data1
                && guid.data2 == id.data2
                && guid.data3 == id.data3
                && guid.data4 == id.data4
        })
}

unsafe fn subject(input: *const GUID) -> Result<GUID, u32> {
    if !guest_readable(input, 1) {
        return Err(INVALID);
    }
    Ok(input.read_unaligned())
}

unsafe fn mutable_subject(input: *const GUID) -> Result<String, u32> {
    let guid = subject(input)?;
    if builtin(guid) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(format!("{guid:?}"))
}

unsafe fn field(input: LPCWSTR) -> Result<String, u32> {
    let text = read_name(input.cast())?;
    if text.is_empty() || text.len() > 32767 {
        return Err(INVALID);
    }
    Ok(text)
}

unsafe fn add(p: *const AddProvider) -> Result<(), u32> {
    if !guest_readable(p, 1) {
        return Err(INVALID);
    }
    let request = p.read_unaligned();
    if request.size < 88 || !guest_readable(p.cast::<u8>(), request.size.min(96) as usize) {
        return Err(INVALID);
    }
    let id = mutable_subject(request.subject)?;
    let dll = encoded(&field(request.dll)?);
    let mut fields = request.methods.to_vec();
    fields.extend([request.identify, request.identify_name]);
    if request.size >= 96 {
        fields.push(p.cast::<LPCWSTR>().add(11).read_unaligned());
    }
    // Validate every string before changing the first registry value.
    let mut records = Vec::new();
    for (i, ptr) in fields.into_iter().enumerate() {
        if i >= 5 && ptr.is_null() {
            continue;
        }
        records.push((subkey(0, GROUPS[i], &id)?, encoded(&field(ptr)?)));
    }
    let _locked = UPDATE.lock().unwrap();
    for (path, func) in records {
        let key = Reg::open(&path, true)?;
        key.write("FuncName", 1, &func)?;
        key.write("Dll", 1, &dll)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn CryptSIPAddProvider(input: *const c_void) -> BOOL {
    done(add(input.cast()))
}

pub unsafe extern "win64" fn CryptSIPRemoveProvider(guid: *const GUID) -> BOOL {
    done((|| {
        let id = mutable_subject(guid)?;
        let _locked = UPDATE.lock().unwrap();
        let mut status = Ok(());
        // Wine removes each legacy registration even if a previous one was
        // missing. Optional identification names therefore affect the result.
        for (i, group) in GROUPS.iter().enumerate() {
            let path = subkey(0, group, &id)?;
            if i == 7 && Reg::open(&path, false).is_err() {
                continue;
            }
            if let Err(e) = Reg::delete(&path) {
                status = Err(e);
            }
        }
        status
    })())
}

fn wintrust_methods(guid: GUID) -> bool {
    let id = format!("{guid:?}");
    let _locked = UPDATE.lock().unwrap();
    METHODS.iter().enumerate().all(|(i, name)| {
        let Ok(path) = subkey(0, GROUPS[i], &id) else {
            return false;
        };
        let Ok(key) = Reg::open(&path, false) else {
            return false;
        };
        key.label("Dll")
            .is_some_and(|dll| dll.eq_ignore_ascii_case("wintrust.dll"))
            && key.label("FuncName").as_deref() == Some(*name)
    })
}

pub unsafe extern "win64" fn CryptSIPLoad(
    guid: *const GUID,
    flags: u32,
    table: *mut c_void,
) -> BOOL {
    let table = table.cast::<Dispatch>();
    if flags != 0 || !guest_writable(table, 1) || !guest_readable(table.cast::<u32>(), 1) {
        return crypt_error(INVALID);
    }
    let Ok(guid) = subject(guid) else {
        return crypt_error(INVALID);
    };
    let size = table.cast::<u32>().read_unaligned();
    if size != 0 && size < size_of::<Dispatch>() as u32 {
        return crypt_error(INVALID);
    }
    if !builtin(guid) && !wintrust_methods(guid) {
        return crypt_error(UNKNOWN);
    }
    let methods = [
        crypt32::CryptSIPGetSignedDataMsg as *const () as usize,
        crypt32::CryptSIPPutSignedDataMsg as *const () as usize,
        crypt32::CryptSIPCreateIndirectData as *const () as usize,
        crypt32::CryptSIPVerifyIndirectData as *const () as usize,
        crypt32::CryptSIPRemoveSignedDataMsg as *const () as usize,
    ];
    for method in methods {
        crate::register_native_va(method as u64, method);
    }
    table.write_unaligned(Dispatch {
        size,
        handle: 0,
        methods,
    });
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::FALSE;
    use std::ptr::{addr_of, null};

    #[test]
    fn only_builtin_signatures_resolve_and_failed_lookups_leave_outputs_intact() {
        unsafe {
            let mut id = Subject::Image.guid();
            let mut bytes = [0x5au8; 58];
            let table = bytes.as_mut_ptr().add(1).cast::<c_void>();
            table.cast::<u32>().write_unaligned(56);
            assert_eq!(CryptSIPLoad(&id, 0, table), TRUE);
            assert_eq!(table.cast::<Dispatch>().read_unaligned().handle, 0);
            assert_eq!(CryptSIPRemoveProvider(&id), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            id.data1 ^= 0x82ec_125c;
            let saved = bytes;
            assert_eq!(CryptSIPLoad(&id, 0, table), FALSE);
            assert_eq!(crate::teb::last_error(), UNKNOWN);
            assert_eq!(saved, bytes);
            let methods = METHODS.map(to_wide_z);
            let dll = to_wide_z("wintrust.dll");
            let dummy = to_wide_z("unavailable.dll");
            let mut input = AddProvider {
                size: 88,
                subject: &id,
                dll: dummy.as_ptr(),
                magic: null(),
                identify: null(),
                methods: std::array::from_fn(|i| methods[i].as_ptr()),
                identify_name: null(),
            };
            assert_eq!(CryptSIPAddProvider(addr_of!(input).cast()), TRUE);
            assert_eq!(CryptSIPLoad(&id, 0, table), FALSE);
            assert_eq!(CryptSIPRemoveProvider(&id), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            input.dll = dll.as_ptr();
            let identify = to_wide_z("IsMyFileType");
            input.identify = identify.as_ptr();
            input.identify_name = identify.as_ptr();
            assert_eq!(CryptSIPAddProvider(addr_of!(input).cast()), TRUE);
            assert_eq!(CryptSIPLoad(&id, 0, table), TRUE);
            assert_eq!(CryptSIPRemoveProvider(&id), TRUE);
            assert_eq!(CryptSIPLoad(&id, 0, table), FALSE);
            assert_eq!((bytes[0], bytes[57]), (0x5a, 0x5a));
        }
    }
}
