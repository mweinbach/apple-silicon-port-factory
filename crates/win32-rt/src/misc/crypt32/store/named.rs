//! Guest-local logical certificate stores and named memory siblings.
//! Adapted from Wine 12.0-rc2 dlls/crypt32/{cert,store}.c and tests/store.c,
//! Copyright 2002 Mike McCormack for CodeWeavers, 2004-2006 Juan Lang,
//! LGPL-2.1-or-later. ABI from wincrypt.h. This catalog never modifies
//! host keychains, trust anchors, enterprise policy or system registry keys.

use super::super::{crypt_error, guest_readable, headers};
use super::*;
use std::ptr::null_mut;

const USER: u32 = CERT_SYSTEM_STORE_CURRENT_USER;
const MACHINE: u32 = 0x20000;
const LOCATION: u32 = 0xff0000;
const CREATE_NEW: u32 = 0x2000;
const OPEN_EXISTING: u32 = 0x4000;
const DELETE: u32 = 0x10;
const READ_ONLY: u32 = headers::READ_ONLY;
const DEFAULT: &str = ".Default";
const ADD: u32 = 1;
const DISABLED: u32 = 2;
const NO_REMOTE: u32 = 4;
const CRYPT_E_EXISTS: u32 = 0x80092005;
const MAX_STORES: usize = 4096;
const MAX_PHYSICAL: usize = 256;

#[derive(Clone)]
pub(super) struct Logical {
    name: String,
    siblings: Vec<Physical>,
}

#[derive(Clone)]
struct Physical {
    name: String,
    handle: usize,
    priority: u32,
    flags: u32,
    open_flags: u32,
    encoding: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalInfo {
    size: u32,
    padding: u32,
    provider: *const u8,
    encoding: u32,
    open_flags: u32,
    bytes: u32,
    padding2: u32,
    params: *const u8,
    flags: u32,
    priority: u32,
}
const _: () = assert!(size_of::<PhysicalInfo>() == 48);

fn protected(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "ROOT"
            | "AUTHROOT"
            | "CA"
            | "TRUST"
            | "NTAUTH"
            | "USERDS"
            | "DISALLOWED"
            | "TRUSTEDPEOPLE"
            | "TRUSTEDPUBLISHER"
            | "SMARTCARDROOT"
    )
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name.contains(['/', '\\'])
        && name.encode_utf16().count() <= 255
}

fn check_name(name: &str, flags: u32, allowed: u32) -> Result<(u32, String), u32> {
    if !valid(name) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !(LOCATION | allowed) != 0 || !matches!(flags & LOCATION, USER | MACHINE) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if protected(name) {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok((flags & LOCATION, name.to_ascii_uppercase()))
}

fn new_store(state: &mut StoreState, read_only: bool, archived: bool, collection: bool) -> usize {
    let id = state.next_store_id;
    state.next_store_id += 1;
    state.stores.insert(
        id,
        RegisteredStore {
            file: None,
            accepts_links: !collection,
            transient_memory: false,
            properties: HashMap::new(),
            read_only,
            refcount: 1,
            certs: Vec::new(),
            lists: Vec::new(),
            siblings: Vec::new(),
            is_collection: collection,
            is_ntauth: false,
            enum_archived: archived,
        },
    );
    id
}

fn ensure(
    state: &mut StoreState,
    key: &(u32, String),
    display: &str,
    create_new: bool,
) -> Result<(), u32> {
    if state.named.contains_key(key) {
        return if create_new {
            Err(CRYPT_E_EXISTS)
        } else {
            Ok(())
        };
    }
    if state.named.len() >= MAX_STORES {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let default = Physical {
        name: DEFAULT.to_owned(),
        handle: new_store(state, false, false, false),
        priority: 0,
        flags: ADD | NO_REMOTE,
        open_flags: 0,
        encoding: 0,
    };
    state.named.insert(
        key.clone(),
        Logical {
            name: display.into(),
            siblings: vec![default],
        },
    );
    Ok(())
}

pub(in super::super) fn names(location: u32) -> Vec<String> {
    let state = STORE_STATE.lock().unwrap();
    let mut names: Vec<_> = state
        .named
        .iter()
        .filter(|((loc, _), _)| *loc == location)
        .map(|(_, logical)| logical.name.clone())
        .collect();
    names.sort_unstable();
    names
}

fn done(result: Result<(), u32>) -> BOOL {
    result.map_or_else(crypt_error, |()| TRUE)
}

unsafe fn read_system(system: *const c_void, flags: u32) -> Result<String, u32> {
    if flags & 0x8000_0000 != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    headers::read_name(system)
}

pub unsafe extern "win64" fn CertRegisterSystemStore(
    system: *const c_void,
    flags: u32,
    info: *const c_void,
    reserved: *const c_void,
) -> BOOL {
    if !info.is_null() || !reserved.is_null() {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    done((|| {
        let display = read_system(system, flags)?;
        let key = check_name(&display, flags, CREATE_NEW)?;
        if flags & CREATE_NEW != 0
            && headers::names(key.0)?
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&display))
        {
            return Err(CRYPT_E_EXISTS);
        }
        ensure(
            &mut STORE_STATE.lock().unwrap(),
            &key,
            &display,
            flags & CREATE_NEW != 0,
        )
    })())
}

fn remove(key: &(u32, String)) -> Result<(), u32> {
    let mut state = STORE_STATE.lock().unwrap();
    let logical = state.named.remove(key).ok_or(err::ERROR_FILE_NOT_FOUND)?;
    for item in logical.siblings {
        release_store_locked(&mut state, item.handle);
    }
    Ok(())
}

pub unsafe extern "win64" fn CertUnregisterSystemStore(system: *const c_void, flags: u32) -> BOOL {
    done((|| {
        let name = read_system(system, flags)?;
        remove(&check_name(&name, flags, DELETE)?)
    })())
}

pub unsafe extern "win64" fn CertRegisterPhysicalStore(
    system: *const c_void,
    flags: u32,
    sibling: *const u16,
    info: *const c_void,
    reserved: *const c_void,
) -> BOOL {
    let info = info.cast::<PhysicalInfo>();
    if !reserved.is_null() || !guest_readable(info, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let info = info.read_unaligned();
    done((|| {
        let display = read_system(system, flags)?;
        let key = check_name(&display, flags, CREATE_NEW)?;
        let name = headers::read_name(sibling.cast())?;
        if !valid(&name) || info.size != 48 || info.provider.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if name.starts_with('.') {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        if info.provider as usize != CERT_STORE_PROV_MEMORY
            && (info.provider as usize <= 0xffff
                || !control::ansi(info.provider)?.eq_ignore_ascii_case("memory"))
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if info.bytes != 0
            || info.flags & !(ADD | DISABLED | NO_REMOTE) != 0
            || info.open_flags & !(READ_ONLY | CERT_STORE_ENUM_ARCHIVED_FLAG) != 0
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let mut state = STORE_STATE.lock().unwrap();
        ensure(&mut state, &key, &display, false)?;
        let siblings = &state.named[&key].siblings;
        let existing = siblings
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&name));
        if existing.is_some() && flags & CREATE_NEW != 0 {
            return Err(CRYPT_E_EXISTS);
        }
        if existing.is_none() && siblings.len() >= MAX_PHYSICAL {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        // A change in policy must not grant access through an earlier handle.
        let read_only = info.open_flags & READ_ONLY != 0;
        let handle = if let Some(pos) = existing {
            let old = &siblings[pos];
            if (old.open_flags ^ info.open_flags) & (READ_ONLY | CERT_STORE_ENUM_ARCHIVED_FLAG) != 0
            {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            old.handle
        } else {
            new_store(
                &mut state,
                read_only,
                info.open_flags & CERT_STORE_ENUM_ARCHIVED_FLAG != 0,
                false,
            )
        };
        let item = Physical {
            name,
            handle,
            priority: info.priority,
            flags: info.flags,
            open_flags: info.open_flags,
            encoding: info.encoding,
        };
        let siblings = &mut state.named.get_mut(&key).unwrap().siblings;
        if let Some(pos) = existing {
            siblings[pos] = item;
        } else {
            siblings.push(item);
        }
        siblings.sort_by_key(|p| std::cmp::Reverse(p.priority));
        Ok(())
    })())
}

pub unsafe extern "win64" fn CertUnregisterPhysicalStore(
    system: *const c_void,
    flags: u32,
    sibling: *const u16,
) -> BOOL {
    done((|| {
        let display = read_system(system, flags)?;
        let key = check_name(&display, flags, DELETE)?;
        let name = headers::read_name(sibling.cast())?;
        if !valid(&name) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if name.starts_with('.') {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let mut state = STORE_STATE.lock().unwrap();
        let logical = state.named.get_mut(&key).ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let pos = logical
            .siblings
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&name))
            .ok_or(err::ERROR_FILE_NOT_FOUND)?;
        let item = logical.siblings.remove(pos);
        release_store_locked(&mut state, item.handle);
        Ok(())
    })())
}

pub(in super::super) unsafe fn enumerate(
    system: &str,
    input: *const c_void,
    location: u32,
    argument: *mut c_void,
    callback: usize,
) -> Option<BOOL> {
    let key = (location, system.to_ascii_uppercase());
    let snapshot = STORE_STATE.lock().unwrap().named.get(&key)?.clone();
    // Never lend names or parameters from the registry across guest calls.
    for item in snapshot.siblings {
        let mut provider = if item.name == DEFAULT {
            b"SystemRegistry\0".to_vec()
        } else {
            b"Memory\0".to_vec()
        };
        let mut params = crate::strings::to_wide_z(system);
        let mut name = crate::strings::to_wide_z(&item.name);
        let default = item.name == DEFAULT;
        let mut info = PhysicalInfo {
            size: 48,
            padding: 0,
            provider: provider.as_mut_ptr(),
            encoding: item.encoding,
            open_flags: if default { location } else { item.open_flags },
            bytes: if default {
                (params.len() * 2) as u32
            } else {
                0
            },
            padding2: 0,
            params: if default {
                params.as_mut_ptr().cast()
            } else {
                std::ptr::null()
            },
            flags: item.flags,
            priority: item.priority,
        };
        if crate::call_guest8(
            callback,
            input as u64,
            u64::from(location | u32::from(default)),
            name.as_mut_ptr() as u64,
            (&mut info as *mut PhysicalInfo) as u64,
            0,
            argument as u64,
            0,
            0,
        ) as BOOL
            == FALSE
        {
            return Some(FALSE);
        }
    }
    Some(TRUE)
}

// Each read-only open has distinct context headers. A returned certificate
// can therefore never be used to delete the writable sibling's copy.
fn copy_read_only(state: &mut StoreState, target: usize, source: usize) -> Result<(), u32> {
    let (certs, lists) = {
        let store = state.stores.get(&source).ok_or(err::ERROR_INVALID_HANDLE)?;
        (store.certs.clone(), store.lists.clone())
    };
    for handle in certs {
        let original = state.certs.get(&handle).ok_or(err::ERROR_INVALID_HANDLE)?;
        let der = original.owned.raw_der().to_vec();
        let meta = extract_copyable_cert_meta(original);
        let cert = wintrust::build_owned_cert_context(&der, target as *mut c_void)
            .ok_or(err::ERROR_INVALID_DATA)?;
        let id = insert_cert_locked(state, cert, vec![der], None, 0);
        let entry = state.certs.get_mut(&id).unwrap();
        entry.read_only = true;
        entry.properties.extend_missing(meta.properties);
        entry.key_prov_info = meta.key_prov_info;
        entry.private_key_pkcs8 = meta.private_key_pkcs8;
        state.stores.get_mut(&target).unwrap().certs.push(id);
    }
    for handle in lists {
        let data = state
            .lists
            .get(&handle)
            .ok_or(err::ERROR_INVALID_HANDLE)?
            .data
            .clone();
        let id = lists::RegisteredList::insert(state, data, target, 0);
        state.stores.get_mut(&target).unwrap().lists.push(id);
    }
    Ok(())
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Provider {
    System,
    Registry,
    Physical,
}

pub(super) fn open(
    input: &str,
    flags: u32,
    provider: Provider,
    create: bool,
) -> Result<Option<*mut c_void>, u32> {
    let location = match flags & LOCATION {
        0 => USER,
        loc => loc,
    };
    if !matches!(location, USER | MACHINE) {
        return Ok(None);
    }
    let (name, physical) = match provider {
        Provider::Physical => {
            let (n, p) = input.split_once('\\').ok_or(err::ERROR_INVALID_PARAMETER)?;
            (n, Some(p))
        }
        Provider::Registry => (input, Some(DEFAULT)),
        Provider::System => (input, None),
    };
    if flags & CREATE_NEW != 0 && flags & (OPEN_EXISTING | READ_ONLY | DELETE) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if protected(name) || name.eq_ignore_ascii_case("MY") {
        if flags & CREATE_NEW != 0 {
            return Err(CRYPT_E_EXISTS);
        }
        if flags & DELETE != 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    if !valid(name) || protected(name) {
        return Ok(None);
    }
    let key = (location, name.to_ascii_uppercase());
    if flags & DELETE != 0 {
        if provider == Provider::Physical {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        remove(&key)?;
        crate::teb::set_last_error(0);
        return Ok(Some(null_mut()));
    }
    let predefined = name.eq_ignore_ascii_case("MY");
    let mut state = STORE_STATE.lock().unwrap();
    if !state.named.contains_key(&key) {
        if provider == Provider::Physical {
            return Ok(None);
        }
        if !create && flags & OPEN_EXISTING != 0 {
            drop(state);
            return if headers::names(location)?
                .iter()
                .any(|s| s.eq_ignore_ascii_case(name))
            {
                Ok(None)
            } else {
                Err(err::ERROR_FILE_NOT_FOUND)
            };
        }
        if !create && (predefined || flags & READ_ONLY != 0) {
            return Ok(None);
        }
        ensure(&mut state, &key, name, false)?;
    } else if flags & CREATE_NEW != 0 {
        return Err(CRYPT_E_EXISTS);
    }
    let candidates: Vec<_> = state.named[&key]
        .siblings
        .iter()
        .filter(|p| physical.map_or(p.flags & DISABLED == 0, |s| s.eq_ignore_ascii_case(&p.name)))
        .cloned()
        .collect();
    if candidates.is_empty() {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    let read_only = flags & READ_ONLY != 0;
    let id = new_store(
        &mut state,
        read_only,
        flags & CERT_STORE_ENUM_ARCHIVED_FLAG != 0,
        !read_only,
    );
    for item in candidates {
        if read_only {
            if let Err(error) = copy_read_only(&mut state, id, item.handle) {
                release_store_locked(&mut state, id);
                return Err(error);
            }
        } else {
            let access = if physical.is_some() {
                ADD
            } else {
                item.flags & ADD
            };
            state.stores.get_mut(&item.handle).unwrap().refcount += 1;
            state
                .stores
                .get_mut(&id)
                .unwrap()
                .siblings
                .push((item.priority, access, item.handle));
        }
    }
    Ok(Some(id as *mut c_void))
}

unsafe fn add_system(name: Result<String, u32>, bytes: *const u8, len: u32) -> BOOL {
    done((|| {
        let name = name?;
        check_name(&name, USER, 0)?;
        if len == 0 || len > 16 * 1024 * 1024 || !guest_readable(bytes, len as usize) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let der = std::slice::from_raw_parts(bytes, len as usize);
        if wintrust::build_owned_cert_context(der, null_mut()).is_none() {
            return Err(err::ERROR_INVALID_DATA);
        }
        let store = open(&name, USER, Provider::System, true)?.ok_or(err::ERROR_ACCESS_DENIED)?;
        let added = add_der_to_store(store, der, CERT_STORE_ADD_USE_EXISTING, null_mut());
        let error = crate::teb::last_error();
        cert_close_store_impl(store);
        if added == FALSE {
            Err(error)
        } else {
            Ok(())
        }
    })())
}

pub unsafe extern "win64" fn CertAddEncodedCertificateToSystemStoreA(
    name: *const u8,
    encoded: *const u8,
    len: u32,
) -> BOOL {
    add_system(control::ansi(name), encoded, len)
}

pub unsafe extern "win64" fn CertAddEncodedCertificateToSystemStoreW(
    name: *const u16,
    encoded: *const u8,
    len: u32,
) -> BOOL {
    add_system(headers::read_name(name.cast()), encoded, len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{
        CertCloseStore, CertDeleteCertificateFromStore, CertEnumCertificatesInStore, CertOpenStore,
        CertOpenSystemStoreW,
    };
    use crate::misc::secur32::tests::TEST_LEAF_DER;
    use crate::strings::to_wide_z as w;
    use std::ptr::null;

    #[test]
    fn registered_memory_sibling_receives_additions_and_outlives_removal() {
        unsafe {
            let name = w("Crypt32.Local.Test");
            let system = name.as_ptr().cast();
            let sibling = w("MemoryOne");
            assert_eq!(
                CertRegisterSystemStore(system, USER | CREATE_NEW, null(), null()),
                TRUE
            );
            assert_eq!(
                CertRegisterSystemStore(system, USER | CREATE_NEW, null(), null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), CRYPT_E_EXISTS);
            assert!(names(USER).iter().any(|n| n == "Crypt32.Local.Test"));
            assert!(!names(MACHINE).iter().any(|n| n == "Crypt32.Local.Test"));
            let mut raw = [0u8; 50];
            let info = raw.as_mut_ptr().add(1).cast::<PhysicalInfo>();
            info.write_unaligned(PhysicalInfo {
                size: 48,
                padding: 0,
                provider: b"Memory\0".as_ptr(),
                encoding: 1,
                open_flags: 0,
                bytes: 0,
                padding2: 0,
                params: null(),
                flags: ADD,
                priority: 4,
            });
            assert_eq!(
                CertRegisterPhysicalStore(system, USER, sibling.as_ptr(), info.cast(), null()),
                TRUE
            );
            raw.fill(0);
            let bytes = TEST_LEAF_DER.as_ptr();
            let len = TEST_LEAF_DER.len() as u32;
            assert_eq!(
                CertAddEncodedCertificateToSystemStoreA(
                    b"crypt32.local.test\0".as_ptr(),
                    bytes,
                    len
                ),
                TRUE
            );
            assert_eq!(
                CertAddEncodedCertificateToSystemStoreW(name.as_ptr(), bytes, len),
                TRUE
            );
            let system_handle = CertOpenSystemStoreW(0, name.as_ptr());
            assert_eq!(store_certs_der(system_handle), vec![TEST_LEAF_DER.to_vec()]);
            let physical = CertOpenStore(
                14usize as *const u8,
                0,
                0,
                USER | READ_ONLY,
                w(r"Crypt32.Local.Test\MemoryOne").as_ptr().cast(),
            );
            assert!(!physical.is_null());
            let cert = CertEnumCertificatesInStore(physical, null_mut());
            assert!(!cert.is_null());
            assert_eq!(CertDeleteCertificateFromStore(cert), FALSE);
            assert_eq!(crate::teb::last_error(), E_ACCESSDENIED);
            assert_eq!(CertCloseStore(physical, 0), TRUE);
            assert_eq!(
                CertUnregisterPhysicalStore(system, USER, sibling.as_ptr()),
                TRUE
            );
            assert_eq!(
                CertUnregisterPhysicalStore(system, USER, sibling.as_ptr()),
                FALSE
            );
            let reopened = CertOpenSystemStoreW(0, name.as_ptr());
            assert!(!reopened.is_null());
            assert!(store_certs_der(reopened).is_empty());
            assert_eq!(CertUnregisterSystemStore(system, USER | DELETE), TRUE);
            assert_eq!(CertUnregisterSystemStore(system, USER), FALSE);
            assert!(
                CertOpenStore(10usize as *const u8, 0, 0, USER | OPEN_EXISTING, system).is_null()
            );
            assert_eq!(store_certs_der(system_handle), vec![TEST_LEAF_DER.to_vec()]);
            assert_eq!(CertCloseStore(system_handle, 0), TRUE);
            assert_eq!(CertCloseStore(reopened, 0), TRUE);
        }
    }

    #[test]
    fn registration_rejects_trust_targets_remote_names_and_malformed_certificates() {
        unsafe {
            for protected in ["Root", "CA", "NTAuth", "TrustedPeople"] {
                let name = w(protected);
                assert_eq!(
                    CertAddEncodedCertificateToSystemStoreW(
                        name.as_ptr(),
                        TEST_LEAF_DER.as_ptr(),
                        TEST_LEAF_DER.len() as u32
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            }
            assert_eq!(
                CertRegisterSystemStore(
                    w(r"\\machine\Other").as_ptr().cast(),
                    USER,
                    null(),
                    null()
                ),
                FALSE
            );
            assert_eq!(
                CertAddEncodedCertificateToSystemStoreW(
                    w("DoNotCreate").as_ptr(),
                    b"bad".as_ptr(),
                    3
                ),
                FALSE
            );
            assert!(!names(USER).iter().any(|n| n == "DoNotCreate"));
        }
    }
}
