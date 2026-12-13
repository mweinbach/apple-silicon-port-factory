//! Local CRL/CTL contexts, metadata and store membership. Adapted from Wine
//! 12.0-rc2 dlls/crypt32/{crl,ctl,context,store,proplist}.c, Copyright 2002
//! Mike McCormack for CodeWeavers and 2004-2008 Juan Lang, LGPL-2.1-or-later.
//! No signature, revocation or chain decision is made by these lookups.

use super::super::{asn1, crypt_error, guest_readable, guest_writable};
use super::*;
use crate::misc::bcrypt::Digest;
use std::sync::Arc;

pub(in super::super) mod crl;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Kind {
    Crl,
    Ctl,
}

enum Payload {
    Crl { issuer: Vec<u8>, scope: crl::Scope },
    Ctl { content: Box<[u8]>, message: usize },
}

#[derive(Default, Clone)]
pub(super) struct Properties(Vec<(u32, Vec<u8>)>);

impl Properties {
    fn get(&self, id: u32) -> Option<&[u8]> {
        self.0.iter().find(|p| p.0 == id).map(|p| p.1.as_slice())
    }

    fn set(&mut self, id: u32, bytes: Vec<u8>) {
        if let Some(p) = self.0.iter_mut().find(|p| p.0 == id) {
            p.1 = bytes;
        } else {
            self.0.push((id, bytes));
        }
    }

    fn next(&self, id: u32) -> u32 {
        let pos = if id == 0 {
            0
        } else if let Some(i) = self.0.iter().position(|p| p.0 == id) {
            i + 1
        } else {
            return 0;
        };
        self.0.get(pos).map_or(0, |p| p.0)
    }
}

// CTL store links have their own CTL_CONTEXT but share the original DER,
// decoded info, PKCS#7 handle and properties. CRLs are copied on insertion.
// Ownership addresses are never recovered from guest-writable fields.
pub(super) struct Data {
    pub(super) der: Box<[u8]>,
    encoding: u32,
    info: usize,
    updated: u64,
    payload: Payload,
    properties: Mutex<Properties>,
}

impl Drop for Data {
    fn drop(&mut self) {
        unsafe {
            crate::kernel32::memory::LocalFree(self.info as *mut c_void);
        }
        if let Payload::Ctl { message, .. } = self.payload {
            crypt_msg_close_impl(message as *mut c_void);
        }
    }
}

impl Data {
    pub(super) fn properties(&self) -> Vec<(u32, Vec<u8>)> {
        self.properties.lock().unwrap().0.clone()
    }

    pub(super) fn kind(&self) -> Kind {
        match self.payload {
            Payload::Crl { .. } => Kind::Crl,
            Payload::Ctl { .. } => Kind::Ctl,
        }
    }

    pub(super) fn identity(&self) -> (u8, &[u8], Option<&crl::Scope>) {
        match &self.payload {
            Payload::Crl { issuer, scope } => (1, issuer, Some(scope)),
            Payload::Ctl { content, .. } => (2, content, None),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

enum Header {
    Crl(Box<CrlContext>),
    Ctl(Box<CtlContext>),
}

pub(super) struct RegisteredList {
    _header: Header,
    read_only: bool,
    pub(super) data: Arc<Data>,
    // The store's own reference is represented by membership, separate
    // from caller references returned by creation, duplication and enumeration.
    store: usize,
    refs: usize,
}

// The raw fields of the boxed headers only point into Data's owned buffers
// or contain opaque handles. All registry updates run under STORE_STATE.
unsafe impl Send for RegisteredList {}

impl RegisteredList {
    pub(super) fn insert(
        state: &mut StoreState,
        data: Arc<Data>,
        store: usize,
        refs: usize,
    ) -> usize {
        let read_only = state.stores.get(&store).is_some_and(|s| s.read_only);
        let header = match &data.payload {
            Payload::Crl { .. } => Header::Crl(Box::new(CrlContext {
                dw_cert_encoding_type: data.encoding,
                pb_crl_encoded: data.der.as_ptr(),
                cb_crl_encoded: data.der.len() as u32,
                p_crl_info: data.info as *mut c_void,
                h_cert_store: store as *mut c_void,
            })),
            Payload::Ctl { content, message } => Header::Ctl(Box::new(CtlContext {
                dw_msg_and_cert_encoding_type: data.encoding,
                pb_ctl_encoded: data.der.as_ptr(),
                cb_ctl_encoded: data.der.len() as u32,
                p_ctl_info: data.info as *mut c_void,
                h_cert_store: store as *mut c_void,
                h_crypt_msg: *message as *mut c_void,
                pb_ctl_content: content.as_ptr(),
                cb_ctl_content: content.len() as u32,
            })),
        };
        let key = match &header {
            Header::Crl(ctx) => &**ctx as *const CrlContext as usize,
            Header::Ctl(ctx) => &**ctx as *const CtlContext as usize,
        };
        state.lists.insert(
            key,
            Self {
                _header: header,
                read_only,
                data,
                store,
                refs,
            },
        );
        key
    }
}

pub(super) unsafe fn register_crl(encoding: u32, der: &[u8], info: *mut c_void) -> *mut c_void {
    // The decoder has just built the Win64 CRL_INFO arena and has not
    // exposed it to the caller. Cache its identity independently of edits.
    let issuer = info.byte_add(32).cast::<CryptDataBlob>().read_unaligned();
    let issuer = std::slice::from_raw_parts(issuer.pb_data, issuer.cb_data as usize).to_vec();
    let data = Arc::new(Data {
        der: der.into(),
        encoding,
        info: info as usize,
        updated: info.byte_add(48).cast::<u64>().read_unaligned(),
        payload: Payload::Crl {
            issuer,
            scope: crl::Scope::snapshot(info.cast()),
        },
        properties: Mutex::default(),
    });
    RegisteredList::insert(&mut STORE_STATE.lock().unwrap(), data, 0, 1) as *mut c_void
}

pub(super) unsafe fn register_ctl(
    encoding: u32,
    der: &[u8],
    info: *mut c_void,
    content: &[u8],
    message: *mut c_void,
) -> *mut c_void {
    let data = Arc::new(Data {
        der: der.into(),
        encoding,
        info: info as usize,
        updated: info.byte_add(56).cast::<u64>().read_unaligned(),
        payload: Payload::Ctl {
            content: content.into(),
            message: message as usize,
        },
        properties: Mutex::default(),
    });
    RegisteredList::insert(&mut STORE_STATE.lock().unwrap(), data, 0, 1) as *mut c_void
}

pub(super) fn lookup(kind: Kind, context: *const c_void) -> Result<Arc<Data>, u32> {
    checked_lookup(kind, context, false)
}

fn checked_lookup(kind: Kind, context: *const c_void, write: bool) -> Result<Arc<Data>, u32> {
    let state = STORE_STATE.lock().unwrap();
    let entry = state
        .lists
        .get(&(context as usize))
        .filter(|entry| entry.data.kind() == kind && entry.refs != 0)
        .ok_or(err::ERROR_INVALID_HANDLE)?;
    if write && entry.read_only {
        return Err(E_ACCESSDENIED);
    }
    Ok(entry.data.clone())
}

pub(super) fn duplicate(kind: Kind, context: *const c_void) -> *mut c_void {
    if context.is_null() {
        return std::ptr::null_mut();
    }
    let mut state = STORE_STATE.lock().unwrap();
    if let Some(entry) = state.lists.get_mut(&(context as usize)) {
        if entry.data.kind() == kind && entry.refs != 0 {
            entry.refs += 1;
            return context.cast_mut();
        }
    }
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    std::ptr::null_mut()
}

fn release(state: &mut StoreState, kind: Kind, key: usize) -> bool {
    let Some(entry) = state.lists.get_mut(&key) else {
        return false;
    };
    if entry.data.kind() != kind || entry.refs == 0 {
        return false;
    }
    entry.refs -= 1;
    if entry.refs == 0 && entry.store == 0 {
        state.lists.remove(&key);
    }
    true
}

pub(super) fn free(kind: Kind, context: *mut c_void) -> BOOL {
    if context.is_null() || release(&mut STORE_STATE.lock().unwrap(), kind, context as usize) {
        TRUE
    } else {
        crypt_error(err::ERROR_INVALID_HANDLE)
    }
}

pub(super) fn unlink(state: &mut StoreState, key: usize) {
    if let Some(entry) = state.lists.get_mut(&key) {
        entry.store = 0;
        if entry.refs == 0 {
            state.lists.remove(&key);
        }
    }
}

pub(in super::super) fn next_property(kind: Kind, context: *const c_void, previous: u32) -> u32 {
    match lookup(kind, context) {
        Ok(data) => data.properties.lock().unwrap().next(previous),
        Err(code) => {
            crate::teb::set_last_error(code);
            0
        }
    }
}

pub(super) fn is_blob_property(id: u32) -> bool {
    // wincrypt.h blob-valued list properties and the caller-defined range.
    matches!(id, 3 | 4 | 9..=13 | 15 | 20..=26 | 29 | 64 | 0x8000..=0xffff)
}

pub(in super::super) unsafe fn set_property(
    kind: Kind,
    context: *const c_void,
    id: u32,
    flags: u32,
    value: *const c_void,
) -> BOOL {
    if matches!(id, 0 | CERT_ACCESS_STATE_PROP_ID | 32..=34) || flags & !0xc000_0000 != 0 {
        return crypt_error(E_INVALIDARG as u32);
    }
    let data = match checked_lookup(kind, context, true) {
        Ok(data) => data,
        Err(code) => return crypt_error(code),
    };
    if value.is_null() {
        data.properties.lock().unwrap().0.retain(|p| p.0 != id);
        return TRUE;
    }
    let bytes = if is_blob_property(id) {
        let Some(bytes) = asn1::read_blob_slice(value) else {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        };
        bytes.to_vec()
    } else if id == CERT_DATE_STAMP_PROP_ID {
        if !guest_readable(value.cast::<u64>(), 1) {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        value.cast::<u64>().read_unaligned().to_le_bytes().to_vec()
    } else {
        return crypt_error(err::ERROR_NOT_SUPPORTED);
    };
    data.properties.lock().unwrap().set(id, bytes);
    TRUE
}

pub(in super::super) unsafe fn get_property(
    kind: Kind,
    context: *const c_void,
    id: u32,
    output: *mut c_void,
    size: *mut u32,
) -> BOOL {
    if matches!(id, 0 | 32..=34) {
        return crypt_error(E_INVALIDARG as u32);
    }
    let data = match lookup(kind, context) {
        Ok(data) => data,
        Err(code) => return crypt_error(code),
    };
    let mut props = data.properties.lock().unwrap();
    if let Some(bytes) = props.get(id) {
        return write_bytes(bytes, output.cast(), size);
    }
    let digest = match id {
        // Local in-memory stores have no persistent provider.
        CERT_ACCESS_STATE_PROP_ID => return write_bytes(&0u32.to_le_bytes(), output.cast(), size),
        CERT_SHA1_HASH_PROP_ID => Digest::Sha1,
        CERT_MD5_HASH_PROP_ID => Digest::Md5,
        _ => return crypt_error(CRYPT_E_NOT_FOUND),
    };
    let bytes = digest.hash(&data.der);
    let result = write_bytes(&bytes, output.cast(), size);
    if result != FALSE && !output.is_null() {
        props.set(id, bytes);
    }
    result
}

// Copy through a snapshot so that sharing a CTL never locks a property list twice.
fn copy_properties(to: &Data, from: &Data) {
    if std::ptr::eq(to, from) {
        return;
    }
    let properties = from.properties.lock().unwrap().clone();
    let mut target = to.properties.lock().unwrap();
    for (id, value) in properties.0 {
        target.set(id, value);
    }
}

// Store updates and CRL additions need independent information arenas. Decode
// the immutable source bytes instead of following caller-controlled fields.
pub(super) unsafe fn independent_copy(data: &Data) -> Result<Arc<Data>, u32> {
    let kind = data.kind();
    let encoded = data.der.as_ptr();
    let len = data.der.len() as u32;
    let copy = match kind {
        Kind::Crl => cert_create_crl_context_impl(data.encoding, encoded, len),
        Kind::Ctl => cert_create_ctl_context_impl(data.encoding, encoded, len),
    };
    if copy.is_null() {
        return Err(crate::teb::last_error());
    }
    let cloned = lookup(kind, copy);
    free(kind, copy);
    let cloned = cloned?;
    copy_properties(&cloned, data);
    Ok(cloned)
}

fn install(
    state: &mut StoreState,
    store: usize,
    data: Arc<Data>,
    disposition: u32,
    return_context: bool,
) -> Result<usize, u32> {
    const CRYPT_E_EXISTS: u32 = 0x8009_2005;
    const REPLACE_INHERIT: u32 = 5;
    const ADD_NEWER: u32 = 6;
    const NEWER_INHERIT: u32 = 7;
    let target = resolve_add_target_store_locked(state, store, &mut Default::default())?;
    if disposition != CERT_STORE_ADD_ALWAYS {
        let existing = state.stores[&target]
            .lists
            .iter()
            .copied()
            .enumerate()
            .find(|(_, key)| {
                state
                    .lists
                    .get(key)
                    .is_some_and(|old| old.data.matches(&data))
            });
        if let Some((pos, key)) = existing {
            let old = state.lists.get_mut(&key).unwrap();
            match disposition {
                CERT_STORE_ADD_NEW => return Err(CRYPT_E_EXISTS),
                CERT_STORE_ADD_USE_EXISTING => {
                    copy_properties(&old.data, &data);
                    old.refs += usize::from(return_context);
                    return Ok(key);
                }
                ADD_NEWER | NEWER_INHERIT if old.data.updated >= data.updated => {
                    return Err(CRYPT_E_EXISTS);
                }
                REPLACE_INHERIT | NEWER_INHERIT => copy_properties(&data, &old.data),
                _ => {}
            }
            let new = RegisteredList::insert(state, data, target, usize::from(return_context));
            state.stores.get_mut(&target).unwrap().lists[pos] = new;
            unlink(state, key);
            return Ok(new);
        }
    }
    let key = RegisteredList::insert(state, data, target, usize::from(return_context));
    state.stores.get_mut(&target).unwrap().lists.push(key);
    Ok(key)
}

pub(in super::super) unsafe fn add_context(
    kind: Kind,
    store: *mut c_void,
    context: *const c_void,
    disposition: u32,
    output: *mut *mut c_void,
) -> BOOL {
    if !output.is_null() && !guest_writable(output, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    if !(1..=7).contains(&disposition) {
        return crypt_error(if kind == Kind::Crl && disposition == 0 {
            0xc000_0005 // Wine store.c matches STATUS_ACCESS_VIOLATION here.
        } else {
            E_INVALIDARG as u32
        });
    }
    let data = match lookup(kind, context) {
        Ok(data) => data,
        Err(code) => return crypt_error(code),
    };
    if store.is_null() {
        // A NULL destination creates an independent caller reference.
        if !output.is_null() {
            let copy = duplicate(kind, context);
            if copy.is_null() {
                return FALSE;
            }
            output.write_unaligned(copy);
        }
        return TRUE;
    }
    let data = if kind == Kind::Crl {
        match independent_copy(&data) {
            Ok(copy) => copy,
            Err(error) => return crypt_error(error),
        }
    } else {
        data
    };
    let key = match install(
        &mut STORE_STATE.lock().unwrap(),
        store as usize,
        data,
        disposition,
        !output.is_null(),
    ) {
        Ok(key) => key,
        Err(code) => return crypt_error(code),
    };
    if !output.is_null() {
        output.write_unaligned(key as *mut c_void);
    }
    TRUE
}

pub(in super::super) unsafe fn add_encoded(
    kind: Kind,
    store: *mut c_void,
    encoding: u32,
    encoded: *const u8,
    len: u32,
    disposition: u32,
    output: *mut *mut c_void,
) -> BOOL {
    let context = match kind {
        Kind::Crl => cert_create_crl_context_impl(encoding, encoded, len),
        Kind::Ctl => cert_create_ctl_context_impl(encoding, encoded, len),
    };
    if context.is_null() {
        return FALSE;
    }
    let result = add_context(kind, store, context, disposition, output);
    let error = crate::teb::last_error();
    free(kind, context);
    crate::teb::set_last_error(error);
    result
}

pub(in super::super) fn delete(kind: Kind, context: *const c_void) -> BOOL {
    if context.is_null() {
        return TRUE;
    }
    let key = context as usize;
    let mut state = STORE_STATE.lock().unwrap();
    let Some(entry) = state.lists.get(&key) else {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    };
    if entry.data.kind() != kind || entry.refs == 0 {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    }
    if entry.read_only {
        release(&mut state, kind, key);
        return crypt_error(E_ACCESSDENIED);
    }
    let handle = entry.store;
    if let Some(store) = state.stores.get_mut(&handle) {
        store.lists.retain(|&h| h != key);
        unlink(&mut state, key);
    }
    release(&mut state, kind, key);
    TRUE
}

pub(super) fn store_handles(state: &StoreState, store: usize) -> Result<Vec<usize>, u32> {
    if !state.stores.contains_key(&store) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![store];
    let mut result = Vec::new();
    while let Some(handle) = pending.pop() {
        if seen.insert(handle) {
            if let Some(store) = state.stores.get(&handle) {
                result.extend_from_slice(&store.lists);
                pending.extend(store.siblings.iter().rev().map(|&(_, _, h)| h));
            }
        }
    }
    Ok(result)
}

enum Search {
    Any,
    Existing(Arc<Data>),
    Issuer(crl::Filter),
    Ctl(ctl::Filter),
    Hash(u32, Vec<u8>),
}

unsafe fn cert_info(context: *const c_void) -> Result<*const CertInfo, u32> {
    let cert = context.cast::<CertContext>();
    if !guest_readable(cert, 1) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let info = std::ptr::addr_of!((*cert).p_cert_info).read_unaligned();
    if !guest_readable(info, 1) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(info)
}

impl Search {
    unsafe fn parse(kind: Kind, ty: u32, flags: u32, param: *const c_void) -> Result<Self, u32> {
        if kind == Kind::Ctl && matches!(ty, 3 | 4) {
            return ctl::Filter::read(ty, flags, param).map(Self::Ctl);
        }
        if kind == Kind::Crl && matches!(ty, 1 | 3) {
            return crl::Filter::read(ty, flags, param).map(Self::Issuer);
        }
        if flags != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        match (kind, ty) {
            (_, 0) => Ok(Self::Any),
            (Kind::Crl, 2) if param.is_null() => Ok(Self::Any),
            (Kind::Crl, 2) | (Kind::Ctl, 5) => Ok(Self::Existing(lookup(kind, param)?)),
            (Kind::Ctl, 1 | 2) => {
                let hash = asn1::read_blob_slice(param).ok_or(err::ERROR_INVALID_PARAMETER)?;
                let id = if ty == 1 {
                    CERT_SHA1_HASH_PROP_ID
                } else {
                    CERT_MD5_HASH_PROP_ID
                };
                if hash.len() != if ty == 1 { 20 } else { 16 } {
                    return Err(CRYPT_E_NOT_FOUND);
                }
                Ok(Self::Hash(id, hash.to_vec()))
            }
            _ => Err(CRYPT_E_NOT_FOUND),
        }
    }

    fn matches(&self, data: &Data) -> bool {
        match self {
            Self::Any => true,
            Self::Existing(other) => data.matches(other),
            Self::Issuer(filter) => {
                matches!(&data.payload, Payload::Crl { issuer, scope } if filter.matches(issuer, scope))
            }
            // CTL_INFO is held by the same Arc as the immutable encoded
            // content for the complete comparison.
            Self::Ctl(filter) => unsafe { filter.matches(data.info as *const c_void, &data.der) },
            Self::Hash(id, hash) => {
                let mut props = data.properties.lock().unwrap();
                if let Some(bytes) = props.get(*id) {
                    return bytes == hash;
                }
                let digest = if *id == CERT_SHA1_HASH_PROP_ID {
                    Digest::Sha1
                } else {
                    Digest::Md5
                };
                let bytes = digest.hash(&data.der);
                let equal = bytes == *hash;
                props.set(*id, bytes);
                equal
            }
        }
    }
}

fn next(
    state: &mut StoreState,
    kind: Kind,
    store: usize,
    query: Result<Search, u32>,
    previous: usize,
) -> Result<usize, u32> {
    // The previous reference is consumed, including exhaustion or errors.
    if previous != 0 && !release(state, kind, previous) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let mut query = query?;
    let handles = store_handles(state, store)?;
    let start = if previous == 0 {
        0
    } else {
        handles
            .iter()
            .position(|&h| h == previous)
            .ok_or(CRYPT_E_NOT_FOUND)?
            + 1
    };
    loop {
        for &key in &handles[start..] {
            let Some(entry) = state.lists.get_mut(&key) else {
                continue;
            };
            if entry.data.kind() == kind && query.matches(&entry.data) {
                entry.refs += 1;
                return Ok(key);
            }
        }
        let Search::Issuer(ref mut filter) = query else {
            break;
        };
        if !filter.fallback() {
            break;
        }
    }
    Err(CRYPT_E_NOT_FOUND)
}

pub(in super::super) unsafe fn find(
    kind: Kind,
    store: *mut c_void,
    flags: u32,
    ty: u32,
    param: *const c_void,
    previous: *const c_void,
) -> *mut c_void {
    let query = Search::parse(kind, ty, flags, param);
    match next(
        &mut STORE_STATE.lock().unwrap(),
        kind,
        store as usize,
        query,
        previous as usize,
    ) {
        Ok(key) => key as *mut c_void,
        Err(code) => {
            crate::teb::set_last_error(code);
            std::ptr::null_mut()
        }
    }
}

#[repr(C)]
struct CrlInfo {
    version: u32,
    signature_algorithm: wintrust::CryptAlgId,
    issuer: CryptDataBlob,
    this_update: u64,
    next_update: u64,
    count: u32,
    entries: *mut CrlEntry,
    extension_count: u32,
    extensions: *mut c_void,
}

#[repr(C)]
struct CrlEntry {
    serial: CryptDataBlob,
    revocation_date: u64,
    extension_count: u32,
    extensions: *mut c_void,
}

const _: () = {
    assert!(size_of::<CrlEntry>() == 40);
    assert!(size_of::<CrlInfo>() == 96);
    assert!(std::mem::offset_of!(CrlInfo, entries) == 72);
    assert!(std::mem::offset_of!(CrlInfo, extension_count) == 80);
    assert!(std::mem::offset_of!(CrlInfo, extensions) == 88);
};

pub(in super::super) unsafe fn find_certificate(
    cert: *const c_void,
    crl: *const c_void,
    flags: u32,
    reserved: *const c_void,
    output: *mut *mut c_void,
) -> BOOL {
    if flags != 0
        || !reserved.is_null()
        || !guest_writable(output, 1)
        || !guest_readable(crl.cast::<CrlContext>(), 1)
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let cert = match cert_info(cert) {
        Ok(info) => info,
        Err(code) => return crypt_error(code),
    };
    let info = std::ptr::addr_of!((*crl.cast::<CrlContext>()).p_crl_info)
        .read_unaligned()
        .cast::<CrlInfo>();
    let found = match certificate_entry(cert, info.cast()) {
        Ok(entry) => entry,
        Err(code) => return crypt_error(code),
    };
    // No match is a successful scan with a NULL result. The returned entry
    // points into the caller's CRL_INFO and must not be freed separately.
    output.write_unaligned(found);
    TRUE
}


pub(in super::super) unsafe fn certificate_entry(
    cert: *const CertInfo, info: *const c_void,
) -> Result<*mut c_void, u32> {
    let info = info.cast::<CrlInfo>();
    if !guest_readable(cert, 1) || !guest_readable(info, 1) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let count = std::ptr::addr_of!((*info).count).read_unaligned() as usize;
    let entries = std::ptr::addr_of!((*info).entries).read_unaligned();
    let serial = std::ptr::addr_of!((*cert).serial_number).cast();
    if count > 1_000_000 || !guest_readable(entries, count) || asn1::read_blob_slice(serial).is_none() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut found = std::ptr::null_mut();
    for i in 0..count {
        let entry = entries.add(i);
        let number = std::ptr::addr_of!((*entry).serial).cast();
        if asn1::read_blob_slice(number).is_none() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if asn1::cert_compare_integer_blob_impl(serial, number) != FALSE {
            found = entry.cast();
            break;
        }
    }
    Ok(found)
}

// Revocation checks must operate on the signed bytes captured at insertion,
// never on the mutable decoded CRL_INFO or caller-owned store handles.
pub(in super::super) fn crl_bytes(store: usize) -> Result<Vec<Vec<u8>>,u32> {
    list_bytes(store, Kind::Crl)
}

pub(super) fn list_bytes(store: usize, kind: Kind) -> Result<Vec<Vec<u8>>,u32> {
    let state = STORE_STATE.lock().unwrap();
    let mut result = Vec::new();
    let mut total = 0usize;
    for key in store_handles(&state,store)? {
        let data = &state.lists[&key].data;
        if data.kind() != kind { continue; }
        total = total.saturating_add(data.der.len());
        if total > 32 * 1024 * 1024 || result.len() >= 1024 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        result.push(data.der.to_vec());
    }
    Ok(result)
}
