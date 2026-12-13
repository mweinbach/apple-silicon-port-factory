// Adapted from Wine 12.0-rc2 dlls/crypt32/decode.c (Copyright 2005-2009
// Juan Lang), dlls/crypt32/store.c (Copyright 2002 Mike McCormack for
// CodeWeavers, 2004-2006 Juan Lang), and include/wincrypt.h.
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Public packet headers and local store metadata. No enumeration here
//! opens a certificate store or interprets any key material.

use super::{crypt_error, guest_readable};
use crate::misc::wintrust::CryptDataBlob;
use crate::types::{err, BOOL, FALSE, TRUE};
use std::ffi::c_void;

const CRYPT_E_ASN1_EOD: u32 = 0x8009_3102;
const CRYPT_E_ASN1_CORRUPT: u32 = 0x8009_3103;
const CRYPT_E_ASN1_LARGE: u32 = 0x8009_3104;

// Like Wine's PFXIsPFXBlob this reads just the BER envelope and version.
// The callback form lets file classification skip the body entirely.
pub(super) fn pfx_header(
    size: usize,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
) -> Result<bool, u32> {
    if size < 7 {
        return Ok(false);
    }
    let mut prefix = [0; 2];
    read(0, &mut prefix)?;
    if prefix[0] != 0x30 {
        return Ok(false);
    }
    let (header, length) = match prefix[1] {
        len @ 0..=127 => (2, len as usize),
        0x80 => {
            let mut end = [0; 2];
            read(size - 2, &mut end)?;
            if end != [0, 0] {
                return Err(CRYPT_E_ASN1_EOD);
            }
            (2, size - 4)
        }
        descriptor => {
            let bytes = (descriptor & 0x7f) as usize;
            if bytes > size_of::<u32>() {
                return Err(CRYPT_E_ASN1_LARGE);
            }
            let mut encoded = [0u8; 4];
            read(2, &mut encoded[4 - bytes..])?;
            (2 + bytes, u32::from_be_bytes(encoded) as usize)
        }
    };
    if length > size - header {
        return Err(CRYPT_E_ASN1_EOD);
    }
    if length < 5 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let mut version = [0; 3];
    read(header, &mut version)?;
    Ok(version == [2, 1, 3])
}

pub(super) unsafe fn pfx(blob: *const c_void) -> BOOL {
    if !guest_readable(blob.cast::<u32>(), 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let size = blob.cast::<u32>().read_unaligned() as usize;
    if size < 7 {
        return FALSE;
    }
    let blob = blob.cast::<CryptDataBlob>();
    if !guest_readable(blob, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let data = std::ptr::addr_of!((*blob).pb_data).read_unaligned();
    if !guest_readable(data, size) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    match pfx_header(size, |offset, target| {
        std::ptr::copy_nonoverlapping(data.add(offset), target.as_mut_ptr(), target.len());
        Ok(())
    }) {
        Ok(found) => BOOL::from(found),
        Err(error) => crypt_error(error),
    }
}

const CURRENT_USER: u32 = 0x0001_0000;
const LOCAL_MACHINE: u32 = 0x0002_0000;
const LOCATION_MASK: u32 = 0x00ff_0000;
const PREDEFINED: u32 = 1;
const DEFAULT_STORE: &str = ".Default";
pub(super) const READ_ONLY: u32 = 0x8000;

// Microsoft, System Store Locations: these predefined logical stores
// exist even before the guest creates a corresponding registry key.
// Keep the spelling of registered names and avoid duplicate callbacks.
fn logical_names(mut registered: Vec<String>, machine: bool) -> Vec<String> {
    for name in ["MY", "Root", "Trust", "CA", "UserDS"] {
        if machine && name == "UserDS" {
            continue;
        }
        if !registered.iter().any(|s| s.eq_ignore_ascii_case(name)) {
            registered.push(name.to_string());
        }
    }
    registered
}

pub(super) fn names(location: u32) -> Result<Vec<String>, u32> {
    let machine = match location {
        CURRENT_USER => false,
        LOCAL_MACHINE => true,
        _ => return Err(err::ERROR_FILE_NOT_FOUND),
    };
    let mut registered = crate::advapi32::system_certificate_store_names(machine)?;
    for name in super::store::named::names(location) {
        if !registered.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
            registered.push(name);
        }
    }
    Ok(logical_names(registered, machine))
}

pub(super) fn valid_callback(callback: usize) -> bool {
    guest_readable(callback as *const u8, 1)
        && !crate::is_unregistered_host_text(callback)
        && (crate::has_guest_dispatcher()
            || crate::kernel32::memory::query(callback)
                .is_some_and(|region| region.protect & 0xf0 != 0))
}

pub(super) unsafe fn stores(
    flags: u32,
    location: *mut c_void,
    argument: *mut c_void,
    callback: usize,
) -> BOOL {
    if !location.is_null() || flags & !LOCATION_MASK != 0 {
        return crypt_error(err::ERROR_NOT_SUPPORTED);
    }
    if !matches!(flags, CURRENT_USER | LOCAL_MACHINE) {
        return crypt_error(err::ERROR_FILE_NOT_FOUND);
    }
    if !valid_callback(callback) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    // Snapshot before dispatch. A callback may open a store, change the
    // guest registry or start another enumeration on this same thread.
    let logical = match names(flags) {
        Ok(names) => names,
        Err(error) => return crypt_error(error),
    };
    for name in logical {
        let mut wide = crate::strings::to_wide_z(&name);
        // CERT_SYSTEM_STORE_INFO consists solely of its DWORD cbSize.
        let mut info = size_of::<u32>() as u32;
        if crate::call_guest8(
            callback,
            wide.as_mut_ptr() as u64,
            u64::from(flags),
            std::ptr::addr_of_mut!(info) as u64,
            0,
            argument as u64,
            0,
            0,
            0,
        ) as BOOL
            == FALSE
        {
            return FALSE;
        }
    }
    TRUE
}

// CERT_PHYSICAL_STORE_INFO, including the nested CRYPT_DATA_BLOB. Spell
// out the padding so a guest copying the whole struct sees initialized bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalInfo {
    size: u32,
    _pad1: u32,
    provider: *mut u8,
    encoding: u32,
    open_flags: u32,
    parameter_size: u32,
    _pad2: u32,
    parameters: *mut u16,
    flags: u32,
    priority: u32,
}

const _: () = assert!(size_of::<PhysicalInfo>() == 48);

pub(super) unsafe fn read_name(input: *const c_void) -> Result<String, u32> {
    let units = input.cast::<u16>();
    let mut name = Vec::new();
    let mut checked_through = 0;
    for i in 0..crate::strings::DEFAULT_MAX_STR_LEN {
        let next = units.wrapping_add(i);
        let start = next as usize;
        if start.saturating_add(2) > checked_through {
            // An odd UTF-16 input can straddle two guest pages.
            let bytes = (4096 - start % 4096).max(2);
            if !guest_readable(next.cast::<u8>(), bytes) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            checked_through = start
                .checked_add(bytes)
                .ok_or(err::ERROR_INVALID_PARAMETER)?;
        }
        let unit = next.read_unaligned();
        if unit == 0 {
            return String::from_utf16(&name).map_err(|_| err::ERROR_INVALID_PARAMETER);
        }
        name.push(unit);
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

fn has_default(system: &str, location: u32) -> Result<(), u32> {
    if system.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // UserDS is backed by .UserCertificate, not an implicit .Default.
    // This runtime has no directory-service or remote store providers.
    if system.contains(['/', '\\'])
        || system.trim() != system
        || system.eq_ignore_ascii_case("NTAuth")
        || (location == CURRENT_USER && system.eq_ignore_ascii_case("UserDS"))
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if !names(location)?
        .iter()
        .any(|s| s.eq_ignore_ascii_case(system))
    {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    Ok(())
}

// CertOpenStore(CERT_STORE_PROV_PHYSICAL_W) takes "system\physical".
// The full path is never a separate logical store name.
pub(super) unsafe fn physical_store_name(input: *const c_void, flags: u32) -> Result<String, u32> {
    const OPEN_EXISTING: u32 = 0x4000;
    let allowed =
        LOCATION_MASK | READ_ONLY | OPEN_EXISTING | super::store::CERT_STORE_ENUM_ARCHIVED_FLAG;
    if flags & !allowed != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let path = read_name(input)?;
    let (system, sibling) = path.split_once('\\').ok_or(err::ERROR_INVALID_PARAMETER)?;
    if !sibling.eq_ignore_ascii_case(DEFAULT_STORE) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    has_default(system, flags & LOCATION_MASK)?;
    Ok(system.to_owned())
}

pub(super) unsafe fn physical(
    input: *const c_void,
    flags: u32,
    argument: *mut c_void,
    callback: usize,
) -> BOOL {
    if flags & !(LOCATION_MASK | PREDEFINED) != 0 {
        return crypt_error(err::ERROR_NOT_SUPPORTED);
    }
    if !valid_callback(callback) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let location = flags & LOCATION_MASK;
    let system = match read_name(input) {
        Ok(name) => name,
        Err(code) => return crypt_error(code),
    };
    if let Err(code) = has_default(&system, location) {
        return crypt_error(code);
    }

    if let Some(result) = super::store::named::enumerate(&system, input, location, argument, callback) {
        return result;
    }

    // Microsoft wincrypt.h documents one implicit SystemRegistry provider
    // for each registry-backed system store. Report the runtime's only local
    // provider, without advertising writable, remote, or policy siblings.
    const REMOTE_OPEN_DISABLE: u32 = 4;
    let mut name = crate::strings::to_wide_z(DEFAULT_STORE);
    let mut parameters = crate::strings::to_wide_z(&system);
    let mut provider = *b"SystemRegistry\0";
    let mut info = PhysicalInfo {
        size: size_of::<PhysicalInfo>() as u32,
        _pad1: 0,
        provider: provider.as_mut_ptr(),
        encoding: 0,
        open_flags: location | READ_ONLY,
        parameter_size: (parameters.len() * size_of::<u16>()) as u32,
        _pad2: 0,
        parameters: parameters.as_mut_ptr(),
        flags: REMOTE_OPEN_DISABLE,
        priority: 0,
    };
    // All registry locks are gone before a caller opens the advertised store.
    BOOL::from(
        crate::call_guest8(
            callback,
            input as u64,
            u64::from(location | PREDEFINED),
            name.as_mut_ptr() as u64,
            std::ptr::addr_of_mut!(info) as u64,
            0,
            argument as u64,
            0,
            0,
        ) as BOOL
            != FALSE,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{CertEnumPhysicalStore, CertEnumSystemStore, PFXIsPFXBlob};
    use std::ptr::{null, null_mut};

    #[test]
    fn registry_names_override_predefined_casing_without_duplicate_callbacks() {
        let names = vec!["mY".into(), "Custom".into(), "ROOT".into()];
        assert_eq!(
            logical_names(names.clone(), true),
            ["mY", "Custom", "ROOT", "Trust", "CA"]
        );
        assert_eq!(
            logical_names(names, false),
            ["mY", "Custom", "ROOT", "Trust", "CA", "UserDS"]
        );
    }

    // Empty AuthenticatedSafe inside ContentInfo(Data). No keys or certificates.
    const EMPTY: &[u8] = &[
        0x30, 0x16, 2, 1, 3, 0x30, 0x11, 6, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 1, 0xa0,
        4, 4, 2, 0x30, 0,
    ];

    unsafe fn packet(data: &[u8]) -> BOOL {
        let mut storage = [0xa5u8; 18];
        let blob = storage.as_mut_ptr().add(1).cast::<CryptDataBlob>();
        blob.write_unaligned(CryptDataBlob {
            cb_data: data.len() as u32,
            pb_data: data.as_ptr(),
        });
        type Probe = unsafe extern "win64" fn(*const c_void) -> BOOL;
        let _: Probe = PFXIsPFXBlob;
        let probe: Probe = std::mem::transmute(crate::lookup("crypt32.dll", "PFXIsPFXBlob").unwrap());
        let rc = probe(blob.cast());
        assert_eq!((storage[0], storage[17]), (0xa5, 0xa5));
        rc
    }

    #[test]
    fn public_packet_version_handles_short_long_and_indefinite_ber() {
        unsafe {
            crate::teb::set_last_error(0x127);
            assert_eq!(packet(EMPTY), TRUE);
            assert_eq!(crate::teb::last_error(), 0x127);
            for len in 1..=4 {
                let mut bytes = vec![0x30, 0x80 | len];
                bytes.resize(1 + len as usize, 0);
                bytes.extend_from_slice(&EMPTY[1..]);
                assert_eq!(packet(&bytes), TRUE);
                bytes.pop();
                assert_eq!(packet(&bytes), FALSE);
                assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_EOD);
            }
            let mut indefinite = vec![0x30, 0x80];
            indefinite.extend_from_slice(&EMPTY[2..]);
            indefinite.extend_from_slice(&[0, 0]);
            assert_eq!(packet(&indefinite), TRUE);
            *indefinite.last_mut().unwrap() = 1;
            assert_eq!(packet(&indefinite), FALSE);
            for n in 0..EMPTY.len() {
                assert_eq!(packet(&EMPTY[..n]), FALSE);
            }
            for i in [0, 2, 3, 4] {
                let mut bad = EMPTY.to_vec();
                bad[i] ^= 1;
                assert_eq!(packet(&bad), FALSE);
            }
            assert_eq!(packet(&[0x30, 0x85, 1, 0, 0, 0, 0]), FALSE);
            assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_LARGE);
            assert_eq!(packet(&[0x30, 0x84, 255, 255, 255, 255, 0]), FALSE);
            assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_EOD);
            assert_eq!(packet(&[0x30, 1, 2, 1, 3, 0x30, 0]), FALSE);
            assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_CORRUPT);
            assert_eq!(PFXIsPFXBlob(null()), FALSE);
            let bad = CryptDataBlob {
                cb_data: 20,
                pb_data: usize::MAX as *const u8,
            };
            assert_eq!(PFXIsPFXBlob(std::ptr::addr_of!(bad).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn logical_store_callback_receives_local_names_and_can_stop() {
        unsafe extern "win64" fn visit(
            name: u64,
            flags: u64,
            info: u64,
            reserved: u64,
            arg: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            let seen = arg as *mut [u32; 4];
            let [expected, limit, n, mask] = seen.read_unaligned();
            let valid = flags == u64::from(expected)
                && reserved == 0
                && info != 0
                && (info as *const u32).read_unaligned() == 4;
            let name = crate::strings::from_wide(name as *const u16);
            let bit = match name.to_ascii_uppercase().as_str() {
                "MY" => 1,
                "ROOT" => 2,
                "TRUST" => 4,
                "CA" => 8,
                "USERDS" => 16,
                _ => 0,
            };
            seen.write_unaligned([
                expected,
                limit,
                n + 1,
                if valid { mask | bit } else { u32::MAX },
            ]);
            if n + 1 == limit {
                crate::teb::set_last_error(0x734);
                0
            } else {
                1
            }
        }
        unsafe {
            type Enum = unsafe extern "win64" fn(u32, *mut c_void, *mut c_void, usize) -> BOOL;
            let _: Enum = CertEnumSystemStore;
            let call: Enum = std::mem::transmute(
                crate::lookup("crypt32.dll", "CertEnumSystemStore").unwrap()
            );
            let callback = visit as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let mut storage = [0x7fu8; 18];
            let cursor = storage.as_mut_ptr().add(1).cast::<[u32; 4]>();
            for (flag, required) in [(LOCAL_MACHINE, 15), (CURRENT_USER, 31)] {
                cursor.write_unaligned([flag, 1, 0, 0]);
                assert_eq!(call(flag, null_mut(), cursor.cast(), callback), FALSE);
                assert_eq!(cursor.read_unaligned()[2], 1);
                assert_eq!(crate::teb::last_error(), 0x734);
                cursor.write_unaligned([flag, 0, 0, 0]);
                assert_eq!(call(flag, null_mut(), cursor.cast(), callback), TRUE);
                let seen = cursor.read_unaligned()[3];
                assert_ne!(seen, u32::MAX);
                assert_eq!(seen & required, required);
            }
            assert_eq!((storage[0], storage[17]), (0x7f, 0x7f));
            assert_eq!(call(0, null_mut(), null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(call(CURRENT_USER, null_mut(), null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(call(LOCAL_MACHINE, 1usize as *mut _, null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                call(CURRENT_USER | 0x8000_0000, null_mut(), null_mut(), 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn local_physical_store_reports_one_openable_provider_and_propagates_stop() {
        unsafe extern "win64" fn visit(
            system: u64,
            flags: u64,
            name: u64,
            info: u64,
            reserved: u64,
            arg: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            if [system, name, info, arg].contains(&0) {
                return 0;
            }
            let info = (info as *const PhysicalInfo).read_unaligned();
            let observed = arg as *mut [u32; 3];
            let [expected, result, count] = observed.read_unaligned();
            let valid = flags == u64::from(expected | PREDEFINED)
                && reserved == 0
                && crate::strings::from_wide(system as *const u16) == "MY"
                && crate::strings::from_wide(name as *const u16) == DEFAULT_STORE
                && info.size == 48
                && std::ffi::CStr::from_ptr(info.provider.cast()) == c"SystemRegistry"
                && info.encoding == 0
                && info.open_flags == expected | READ_ONLY
                && info.parameter_size == 6
                && crate::strings::from_wide(info.parameters) == "MY"
                && info.flags == 4
                && info.priority == 0;
            observed.write_unaligned([expected, result, if valid { count + 1 } else { u32::MAX }]);
            if result == 0 {
                crate::teb::set_last_error(0x746);
            }
            u64::from(result)
        }
        unsafe {
            type Enum = unsafe extern "win64" fn(*const c_void, u32, *mut c_void, usize) -> BOOL;
            let _: Enum = CertEnumPhysicalStore;
            let call: Enum = std::mem::transmute(
                crate::lookup("crypt32.dll", "CertEnumPhysicalStore").unwrap()
            );
            let callback = visit as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let raw = [0x7fu8, b'M', 0, b'Y', 0, 0, 0, 0x7f];
            let system = raw.as_ptr().add(1).cast();
            for location in [CURRENT_USER, LOCAL_MACHINE] {
                let mut observed = [location, 1, 0];
                let data = observed.as_mut_ptr().cast();
                assert_eq!(call(system, location, data, callback), TRUE);
                assert_eq!(observed, [location, 1, 1]);
                observed[1] = 0;
                assert_eq!(call(system, location | PREDEFINED, data, callback), FALSE);
                assert_eq!(crate::teb::last_error(), 0x746);
                assert_eq!(observed, [location, 0, 2]);
            }
            assert_eq!(call(system, CURRENT_USER, null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for (name, error) in [
                ("UserDS", err::ERROR_NOT_SUPPORTED),
                (r"\\server\MY", err::ERROR_NOT_SUPPORTED),
                ("Test.Missing.Physical", err::ERROR_FILE_NOT_FOUND),
            ] {
                let input = crate::strings::to_wide_z(name);
                assert_eq!(
                    call(input.as_ptr().cast(), CURRENT_USER, null_mut(), callback),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), error);
            }
        }
    }

    #[test]
    fn physical_names_require_the_local_implicit_sibling() {
        let parse = |name: &str, flags: u32| unsafe {
            let wide = crate::strings::to_wide_z(name);
            physical_store_name(wide.as_ptr().cast(), flags)
        };
        assert_eq!(
            parse(r"MY\.dEfAuLt", LOCAL_MACHINE | READ_ONLY),
            Ok("MY".to_string())
        );
        assert_eq!(parse("MY", CURRENT_USER), Err(err::ERROR_INVALID_PARAMETER));
        for (name, flags) in [
            (r"CA\.GroupPolicy", CURRENT_USER),
            (r"MY\.Default", CURRENT_USER | 0x10), // CERT_STORE_DELETE_FLAG
            (r"MY\.Default", CURRENT_USER | 0x8000_0000),
            (r"MY\.Default\extra", CURRENT_USER),
        ] {
            assert_eq!(parse(name, flags), Err(err::ERROR_NOT_SUPPORTED));
        }
    }
}
