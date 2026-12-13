//! Action and usage registration. Adapted from Wine 12.0-rc2
//! dlls/wintrust/{register.c,wintrust_main.c}, dlls/crypt32/sip.c and
//! include/{softpub,wintrust}.h. Copyright 2001 Rein Klazes, 2004 Francois
//! Gouget, 2006 Paul Vriens, 2002 Mike McCormack for CodeWeavers,
//! 2006 Mike McCormack and 2005-2008 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Registry metadata lives in the guest registry. Registration does not
//! grant trust, load arbitrary host libraries, or change signature policy.

use super::guest::{boolean, Guest, Result, INVALID};
use super::{
    provider, DRIVER_ACTION_VERIFY, HTTPSPROV_ACTION, OFFICESIGN_ACTION_VERIFY,
    WINTRUST_ACTION_GENERIC_CERT_VERIFY, WINTRUST_ACTION_GENERIC_CHAIN_VERIFY,
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_ACTION_TRUSTPROVIDER_TEST,
};
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::{err, HANDLE, S_FALSE, S_OK};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;

mod usages;
pub use usages::{
    SoftpubFreeDefUsageCallData, SoftpubLoadDefUsageCallData, WintrustAddDefaultForUsage,
    WintrustGetDefaultForUsage,
};

type Guid = [u8; 16];
const HKLM: usize = 0x8000_0002;
const HKCU: usize = 0x8000_0001;
const TRUST: &str = r"Software\Microsoft\Cryptography\Providers\Trust";
const PUBLISHING: &str =
    r"Software\Microsoft\Windows\CurrentVersion\WinTrust\Trust Providers\Software Publishing";
const DEFAULT_FLAGS: u32 = 0x23c00;
const PUBLISHED: Guid = [
    0x80, 0xd1, 0xb9, 0x64, 0xa2, 0x8d, 0xcf, 0x11, 0x87, 0x36, 0, 0xaa, 0, 0xa4, 0x85, 0xeb,
];
const PUBLISHED_NO_BAD_UI: Guid = [
    0xd0, 0xe8, 0xb2, 0xc6, 0x05, 0xe0, 0xcf, 0x11, 0xa1, 0x34, 0, 0xc0, 0x4f, 0xd7, 0xbf, 0x43,
];
const ACTIONS: [Guid; 9] = [
    WINTRUST_ACTION_GENERIC_VERIFY_V2,
    PUBLISHED,
    PUBLISHED_NO_BAD_UI,
    WINTRUST_ACTION_GENERIC_CERT_VERIFY,
    WINTRUST_ACTION_TRUSTPROVIDER_TEST,
    HTTPSPROV_ACTION,
    OFFICESIGN_ACTION_VERIFY,
    DRIVER_ACTION_VERIFY,
    WINTRUST_ACTION_GENERIC_CHAIN_VERIFY,
];
const PROVIDERS: [(&str, usize); 8] = [
    ("Initialization", 56),
    ("Message", 64),
    ("Signature", 72),
    ("Certificate", 80),
    ("CertCheck", 96),
    ("FinalPolicy", 88),
    ("DiagnosticPolicy", 104),
    ("Cleanup", 120),
];
const TRUST_DLL: &str = "WINTRUST.DLL";

fn guid(id: &Guid) -> String {
    unsafe { crate::misc::guid_string(id.as_ptr()) }
}

fn status(rc: u32) -> Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(rc)
    }
}

struct Key(HANDLE);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(root: usize, path: &str, create: bool) -> Result<Self> {
        let path = to_wide_z(path);
        let mut key = null_mut();
        unsafe {
            status(if create {
                RegCreateKeyExW(
                    root as HANDLE,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    3,
                    null_mut(),
                    &mut key,
                    null_mut(),
                )
            } else {
                RegOpenKeyExW(root as HANDLE, path.as_ptr(), 0, 1, &mut key)
            })?;
        }
        Ok(Self(key))
    }

    fn set(&self, name: &str, ty: u32, value: &[u8]) -> Result<()> {
        status(unsafe {
            RegSetValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                0,
                ty,
                value.as_ptr(),
                value.len() as u32,
            )
        })
    }

    fn set_string(&self, name: &str, value: &str) -> Result<()> {
        let bytes: Vec<_> = to_wide_z(value)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        self.set(name, 1, &bytes)
    }

    fn get(&self, name: &str, ty: u32) -> Result<Vec<u8>> {
        let name = to_wide_z(name);
        let (mut kind, mut size) = (0, 0);
        unsafe {
            status(RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null_mut(),
                &mut kind,
                null_mut(),
                &mut size,
            ))?;
            if kind != ty || size == 0 || size > 65536 {
                return Err(err::ERROR_INVALID_DATA);
            }
            let mut bytes = vec![0; size as usize];
            status(RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null_mut(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut size,
            ))?;
            if kind != ty || size as usize != bytes.len() {
                return Err(err::ERROR_INVALID_DATA);
            }
            Ok(bytes)
        }
    }

    fn string(&self, name: &str) -> Result<String> {
        let bytes = self.get(name, 1)?;
        if bytes.len() % 2 != 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut units: Vec<_> = bytes
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        if units.pop() != Some(0) || units.contains(&0) {
            return Err(err::ERROR_INVALID_DATA);
        }
        String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_DATA)
    }

    fn delete(path: &str) -> Result<()> {
        match unsafe { RegDeleteKeyW(HKLM as HANDLE, to_wide_z(path).as_ptr()) } {
            err::ERROR_FILE_NOT_FOUND => Ok(()),
            rc => status(rc),
        }
    }
}

pub unsafe extern "win64" fn WintrustSetRegPolicyFlags(flags: u32) -> i32 {
    boolean(
        Key::open(HKCU, PUBLISHING, true).and_then(|key| key.set("State", 4, &flags.to_le_bytes())),
    )
}

pub unsafe extern "win64" fn WintrustGetRegPolicyFlags(flags: *mut u32) {
    let out = Guest::new(flags);
    if out.span(4, true).is_err() {
        set_last_error(INVALID);
        return;
    }
    let value = match Key::open(HKCU, PUBLISHING, true) {
        Err(_) => 0,
        Ok(key) => match key.get("State", 4).ok().and_then(|v| v.try_into().ok()) {
            Some(bytes) => u32::from_le_bytes(bytes),
            None => {
                let _ = key.set("State", 4, &DEFAULT_FLAGS.to_le_bytes());
                DEFAULT_FLAGS
            }
        },
    };
    if let Err(code) = out.put_u32(0, value) {
        set_last_error(code);
    }
}

pub(super) fn uses_policy(id: Guid, name: &str) -> bool {
    entries(id)[5] == name
}

fn entries(id: Guid) -> [&'static str; 8] {
    let mut names = [
        "SoftpubInitialize",
        "SoftpubLoadMessage",
        "SoftpubLoadSignature",
        "WintrustCertificateTrust",
        "SoftpubCheckCert",
        "SoftpubAuthenticode",
        "",
        "SoftpubCleanup",
    ];
    match id {
        WINTRUST_ACTION_GENERIC_CERT_VERIFY => names[0] = "SoftpubDefCertInit",
        WINTRUST_ACTION_TRUSTPROVIDER_TEST => names[6] = "SoftpubDumpStructure",
        HTTPSPROV_ACTION => {
            names[3] = "HTTPSCertificateTrust";
            names[5] = "HTTPSFinalProv";
        }
        WINTRUST_ACTION_GENERIC_CHAIN_VERIFY => {
            names[3] = "GenericChainCertificateTrust";
            names[5] = "GenericChainFinalProv";
        }
        DRIVER_ACTION_VERIFY => {
            names[0] = "DriverInitializePolicy";
            names[5] = "DriverFinalPolicy";
            names[7] = "DriverCleanupPolicy";
        }
        OFFICESIGN_ACTION_VERIFY => {
            names[0] = "OfficeInitializePolicy";
            names[7] = "OfficeCleanupPolicy";
        }
        WINTRUST_ACTION_GENERIC_VERIFY_V2 | PUBLISHED | PUBLISHED_NO_BAD_UI => {}
        _ => return [""; 8],
    }
    names
}

// Provide the installed defaults before any guest explicitly registers a
// provider. A removal suppresses those defaults even if the key was absent.
static REMOVED: Mutex<[bool; ACTIONS.len()]> = Mutex::new([false; ACTIONS.len()]);

fn action_path(id: Guid, position: usize) -> String {
    format!(r"{TRUST}\{}\{}", PROVIDERS[position].0, guid(&id))
}

fn set_entry(id: Guid, position: usize, dll: &str, name: &str) -> Result<()> {
    let key = Key::open(HKLM, &action_path(id, position), true)?;
    key.set_string("$DLL", dll)?;
    key.set_string("$Function", name)
}

pub unsafe extern "win64" fn WintrustAddActionID(
    action: *const u8,
    flags: u32,
    info: *const c_void,
) -> i32 {
    let info = Guest::new(info);
    let Ok(id) = Guest::new(action).read::<16>(0) else {
        return boolean(Err(INVALID));
    };
    if info.u32(0) != Ok(200) || info.span(200, false).is_err() {
        return boolean(Err(INVALID));
    }
    let mut error = None;
    for position in 0..8 {
        let base = 8 + position * 24;
        let written = (|| {
            let dll = info.pointer(base + 8)?.wide()?;
            let name = info.pointer(base + 16)?.wide()?;
            set_entry(id, position, &dll, &name)
        })();
        if let Err(code) = written {
            error = Some(code);
        }
    }
    // WT_ADD_ACTION_ID_RET_RESULT_FLAG only changes the return value.
    // All eight writes are attempted and the last error is preserved.
    if let Some(code) = error {
        set_last_error(code);
        return i32::from(flags != 1);
    }
    1
}

pub unsafe extern "win64" fn WintrustRemoveActionID(action: *const u8) -> i32 {
    match Guest::new(action).read::<16>(0) {
        Ok(id) => {
            if let Some(idx) = ACTIONS.iter().position(|a| a == &id) {
                REMOVED.lock().unwrap()[idx] = true;
            }
            for position in 0..8 {
                if let Err(code) = Key::delete(&action_path(id, position)) {
                    set_last_error(code);
                }
            }
        }
        Err(code) => set_last_error(code),
    }
    // The API reports errors exclusively through GetLastError.
    1
}

fn callback(id: Guid, position: usize) -> Option<usize> {
    let (dll, name) = match Key::open(HKLM, &action_path(id, position), false) {
        Ok(key) => (key.string("$DLL").ok()?, key.string("$Function").ok()?),
        Err(err::ERROR_FILE_NOT_FOUND) => {
            let idx = ACTIONS.iter().position(|a| a == &id)?;
            if REMOVED.lock().unwrap()[idx] {
                return None;
            }
            (TRUST_DLL.to_owned(), entries(id)[position].to_owned())
        }
        Err(_) => return None,
    };
    // Only hand out built-in callbacks with the ABI of this specific
    // slot. An unknown provider remains registered but cannot execute.
    if name.is_empty()
        || !(dll.eq_ignore_ascii_case(TRUST_DLL) || dll.eq_ignore_ascii_case("softpub.dll"))
        || !ACTIONS.iter().any(|a| entries(*a)[position] == name)
    {
        return None;
    }
    crate::lookup(&dll.to_ascii_lowercase(), &name).map(|p| p as usize)
}

pub unsafe extern "win64" fn WintrustLoadFunctionPointers(
    action: *const u8,
    functions: *mut c_void,
) -> i32 {
    if functions.is_null() {
        return 0;
    }
    let Ok(id) = Guest::new(action).read::<16>(0) else {
        return boolean(Err(INVALID));
    };
    let output = Guest::new(functions);
    if output.u32(0) != Ok(128) || output.span(128, true).is_err() {
        return 0;
    }
    let mut bytes = [0; 120];
    let mut put = |offset: usize, address: usize| {
        if address != 0 {
            crate::register_native_va(address as u64, address);
        }
        bytes[offset - 8..offset].copy_from_slice(&address.to_le_bytes());
    };
    for (index, addr) in provider::utility_functions().into_iter().enumerate() {
        put(8 + 8 * index, addr);
    }
    for (i, (_, offset)) in PROVIDERS.iter().enumerate() {
        put(*offset, callback(id, i).unwrap_or_default());
    }
    boolean(output.write(8, &bytes))
}

fn server_result(result: Result<()>) -> i32 {
    match result {
        Ok(()) => S_OK,
        Err(error) => {
            set_last_error(error);
            S_FALSE
        }
    }
}

pub unsafe extern "win64" fn SoftpubDllRegisterServer() -> i32 {
    server_result((|| {
        for (idx, id) in ACTIONS.into_iter().enumerate() {
            for (i, name) in entries(id).into_iter().enumerate() {
                if !name.is_empty() {
                    set_entry(id, i, TRUST_DLL, name)?;
                }
            }
            REMOVED.lock().unwrap()[idx] = false;
        }
        usages::configure(true)
    })())
}

pub unsafe extern "win64" fn SoftpubDllUnregisterServer() -> i32 {
    server_result((|| {
        for (idx, id) in ACTIONS.into_iter().enumerate() {
            REMOVED.lock().unwrap()[idx] = true;
            for (i, name) in entries(id).into_iter().enumerate() {
                if !name.is_empty() {
                    remove_owned(&action_path(id, i), "$DLL", "$Function", name)?;
                }
            }
        }
        usages::configure(false)
    })())
}

fn remove_owned(path: &str, dll: &str, function: &str, name: &str) -> Result<()> {
    let key = match Key::open(HKLM, path, false) {
        Ok(key) => key,
        Err(err::ERROR_FILE_NOT_FOUND) => return Ok(()),
        Err(error) => return Err(error),
    };
    if key.string(dll)?.eq_ignore_ascii_case(TRUST_DLL) && key.string(function)? == name {
        drop(key);
        Key::delete(path)?;
    }
    Ok(())
}

fn sip_server(subject: &str, install: bool) -> Result<()> {
    for suffix in [
        "GetSignedDataMsg",
        "PutSignedDataMsg",
        "RemoveSignedDataMsg",
        "CreateIndirectData",
        "VerifyIndirectData",
    ] {
        let path = format!(
            r"Software\Microsoft\Cryptography\OID\EncodingType 0\CryptSIPDll{suffix}\{subject}"
        );
        let name = format!("CryptSIP{suffix}");
        if install {
            let key = Key::open(HKLM, &path, true)?;
            key.set_string("Dll", TRUST_DLL)?;
            key.set_string("FuncName", &name)?;
        } else {
            remove_owned(&path, "Dll", "FuncName", &name)?;
        }
    }
    Ok(())
}

const CATALOG: &str = "{DE351A43-8E59-11D0-8C47-00C04FC295EE}";
const PE_IMAGE: &str = "{C689AAB8-8E78-11D0-8C47-00C04FC295EE}";

pub unsafe extern "win64" fn mscat32DllRegisterServer() -> i32 {
    server_result(sip_server(CATALOG, true))
}

pub unsafe extern "win64" fn mscat32DllUnregisterServer() -> i32 {
    server_result(sip_server(CATALOG, false))
}

pub unsafe extern "win64" fn mssip32DllRegisterServer() -> i32 {
    server_result(sip_server(PE_IMAGE, true))
}

pub unsafe extern "win64" fn mssip32DllUnregisterServer() -> i32 {
    server_result(sip_server(PE_IMAGE, false))
}

#[cfg(test)]
mod tests;
