// CertAddCertificateLinkToStore, Wine 12.0-rc2 dlls/crypt32/{cert.c,tests/store.c},
// include/wincrypt.h. Copyright 2002 Travis Michielsen, 2004-2006 Juan Lang,
// 2007 Vijay Kiran Kamuju. SPDX-License-Identifier: LGPL-2.1-or-later
//! In-memory certificate links. Each store owns its own CERT_CONTEXT header.
//! The certificate bytes, decoded CERT_INFO and public extended properties
//! remain shared even when the original context is freed. No store is held
//! open by a link. No key or provider handle is shared or acquired.

use super::*;
use std::sync::Arc;

const CRYPT_E_EXISTS: u32 = 0x8009_2005;

pub(super) struct Certificate {
    pub(super) original: Arc<OwnedCertContext>,
    header: Option<Box<CertContext>>,
    // Retain the original membership separately. A guest may write its
    // CERT_CONTEXT. Its pointer fields are not ownership information.
    pub(super) store: usize,
}

// The raw header pointers address stable fields of the retained original.
// The store handle is a guest token. Header lifetime is protected by STORE_STATE.
unsafe impl Send for Certificate {}

impl Certificate {
    pub(super) fn new(owned: OwnedCertContext) -> Self {
        // Only called by the allocator, before publishing the new context.
        let store = unsafe { (*owned.as_ptr()).h_cert_store } as usize;
        Self {
            original: Arc::new(owned),
            header: None,
            store,
        }
    }

    fn linked(&self, store: usize) -> Self {
        let der = self.raw_der();
        Self {
            header: Some(Box::new(CertContext {
                dw_cert_encoding_type: X509_ASN_ENCODING,
                pb_cert_encoded: der.as_ptr(),
                cb_cert_encoded: der.len() as u32,
                p_cert_info: self.original.info_ptr(),
                h_cert_store: store as *mut c_void,
            })),
            original: self.original.clone(),
            store,
        }
    }

    pub(super) fn as_ptr(&self) -> *const CertContext {
        match &self.header {
            Some(header) => header.as_ref(),
            None => self.original.as_ptr(),
        }
    }

    pub(super) fn raw_der(&self) -> &[u8] {
        self.original.raw_der()
    }

    pub(super) fn spki_ptr(&self) -> usize {
        self.original.spki_ptr()
    }
}

type Values = HashMap<u32, Vec<u8>>;

#[derive(Default)]
pub(super) struct Properties {
    // Only data-only properties can follow a link. Keep handles, provider
    // state and unrecognized extensions local to their original context.
    public: Arc<Mutex<Values>>,
    local: Values,
}

fn shared(id: u32) -> bool {
    matches!(
        id,
        CERT_DATE_STAMP_PROP_ID | CERT_ARCHIVED_PROP_ID | CERT_SHA256_HASH_PROP_ID
    ) || (id != 12 && lists::is_blob_property(id))
}

impl Properties {
    fn linked(&self) -> Self {
        Self {
            public: self.public.clone(),
            local: Values::new(),
        }
    }

    pub(super) fn contains_key(&self, id: &u32) -> bool {
        self.local.contains_key(id) || self.public.lock().unwrap().contains_key(id)
    }

    pub(super) fn get(&self, id: &u32) -> Option<Vec<u8>> {
        if shared(*id) {
            self.public.lock().unwrap().get(id).cloned()
        } else {
            self.local.get(id).cloned()
        }
    }

    pub(super) fn insert(&mut self, id: u32, value: Vec<u8>) {
        if shared(id) {
            self.public.lock().unwrap().insert(id, value);
        } else {
            self.local.insert(id, value);
        }
    }

    pub(super) fn remove(&mut self, id: &u32) {
        if shared(*id) {
            self.public.lock().unwrap().remove(id);
        } else {
            self.local.remove(id);
        }
    }

    pub(super) fn next(&self, previous: u32, provider: Option<u32>) -> u32 {
        self.public
            .lock()
            .unwrap()
            .keys()
            .chain(self.local.keys())
            .copied()
            .chain(provider)
            .filter(|id| *id > previous)
            .min()
            .unwrap_or(0)
    }

    pub(super) fn snapshot(&self) -> Values {
        let mut out = self.public.lock().unwrap().clone();
        out.extend(
            self.local
                .iter()
                .filter(|(&id, _)| !is_non_copyable_cert_prop(id))
                .map(|(&id, v)| (id, v.clone())),
        );
        out
    }

    pub(super) fn portable(&self) -> Result<Values, u32> {
        if self.local.is_empty() {
            Ok(self.public.lock().unwrap().clone())
        } else {
            Err(err::ERROR_NOT_SUPPORTED)
        }
    }

    pub(super) fn extend_missing(&mut self, values: Values) {
        for (id, value) in values {
            if !self.contains_key(&id) {
                self.insert(id, value);
            }
        }
    }
}

pub(super) fn public(entry: &RegisteredCert) -> bool {
    entry.key_prov_info.is_none()
        && entry.provider.is_none()
        && entry.private_key_pkcs8.is_none()
        && entry.properties.local.is_empty()
        && entry.peer_verify.is_none()
        && entry.owned_store == 0
}

fn add(
    state: &mut StoreState,
    target: usize,
    key: usize,
    disposition: u32,
    return_reference: bool,
) -> Result<usize, u32> {
    let store = state.stores.get(&target).ok_or(err::ERROR_INVALID_HANDLE)?;
    if !store.accepts_links
        || !matches!(
            disposition,
            CERT_STORE_ADD_NEW
                | CERT_STORE_ADD_USE_EXISTING
                | CERT_STORE_ADD_REPLACE_EXISTING
                | CERT_STORE_ADD_ALWAYS
        )
    {
        return Err(E_INVALIDARG as u32);
    }
    if store.read_only {
        return Err(E_ACCESSDENIED);
    }
    let source = state.certs.get(&key).ok_or(err::ERROR_INVALID_HANDLE)?;
    if !public(source) || source.read_only {
        return Err(err::ERROR_NOT_SUPPORTED);
    }

    // Wine's add_cert_to_store uses the SHA-1 certificate hash for duplicate
    // checks. Compare the actual DER so a hash collision cannot join contexts.
    let existing = if disposition == CERT_STORE_ADD_ALWAYS {
        None
    } else {
        store.certs.iter().copied().enumerate().find(|(_, h)| {
            state
                .certs
                .get(h)
                .is_some_and(|prior| prior.owned.raw_der() == source.owned.raw_der())
        })
    };
    if let Some((_, h)) = existing {
        if disposition == CERT_STORE_ADD_NEW {
            return Err(CRYPT_E_EXISTS);
        }
        if !public(&state.certs[&h]) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if disposition == CERT_STORE_ADD_USE_EXISTING {
            if return_reference {
                let found = state.certs.get_mut(&h).unwrap();
                found.refcount = found
                    .refcount
                    .checked_add(1)
                    .ok_or(err::ERROR_OUTOFMEMORY)?;
            }
            return Ok(h);
        }
    }

    let owned = source.owned.linked(target);
    let properties = source.properties.linked();
    let handle = owned.as_ptr() as usize;
    state.certs.insert(
        handle,
        RegisteredCert {
            owned,
            refcount: 1 + usize::from(return_reference),
            read_only: false,
            peer_chain_der: Vec::new(),
            peer_verify: None,
            owned_store: 0,
            properties,
            key_prov_info: None,
            provider: None,
            private_key_pkcs8: None,
        },
    );
    let store = state.stores.get_mut(&target).unwrap();
    if let Some((idx, old)) = existing {
        store.certs[idx] = handle;
        release_cert_locked(state, old);
    } else {
        store.certs.push(handle);
    }
    Ok(handle)
}

pub(in super::super) unsafe fn add_link(
    target: *mut c_void,
    source: *const c_void,
    disposition: u32,
    output: *mut *mut c_void,
) -> BOOL {
    if !output.is_null() && !super::super::guest_writable(output, 1) {
        return super::super::crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let result = add(
        &mut STORE_STATE.lock().unwrap(),
        target as usize,
        source as usize,
        disposition,
        !output.is_null(),
    );
    match result {
        Ok(handle) => {
            if !output.is_null() {
                output.write_unaligned(handle as *mut c_void);
            }
            TRUE
        }
        Err(code) => super::super::crypt_error(code),
    }
}

#[cfg(test)]
mod tests;
