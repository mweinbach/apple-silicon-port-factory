//! Issuer selection per wincrypt.h CERT_CHAIN_FIND_BY_ISSUER_PARA and
//! Microsoft Learn CertFindChainInStore. Selection is separate from trust:
//! the ordinary chain builder supplies the original policy and error state.
//! The current chain engine emits one verified issuer path for each leaf.

use super::{
    cert_free_certificate_chain_impl, cert_get_certificate_chain_impl, effective_cert_eku_oids,
    lookup_cert_for_chain, wintrust, CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL, CHAINS,
};
use crate::misc::crypt32::{guest_readable, guest_writable, headers, oid, signing, store};
use crate::types::{err, BOOL, FALSE, LPCSTR};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const INVALID: u32 = err::ERROR_INVALID_PARAMETER;
const NOT_FOUND: u32 = 0x8009_2004;
const COMPARE: u32 = 1;
const LOCAL_MACHINE: u32 = 8;
const NO_KEY: u32 = 0x4000;
const CACHE_ONLY: u32 = 0x8000;

#[repr(C)]
struct FindParams {
    size: u32,
    usage: LPCSTR,
    spec: u32,
    acquire: u32,
    count: u32,
    issuers: *const wintrust::CryptDataBlob,
    callback: usize,
    argument: *mut c_void,
}

const _: () = assert!(size_of::<FindParams>() == 56);

struct Filter {
    params: FindParams,
    flags: u32,
    usage: Option<Vec<u8>>,
    issuers: Vec<Vec<u8>>,
    indices: [*mut u32; 2],
}

impl Filter {
    unsafe fn read(input: *const c_void, flags: u32) -> Result<Self, u32> {
        let input = input.cast::<FindParams>();
        if !guest_readable(input, 1)
            || flags & !0xc00f != 0
            || flags & (NO_KEY | COMPARE) == (NO_KEY | COMPARE)
        {
            return Err(INVALID);
        }
        let p = input.read_unaligned();
        if !matches!(p.size, 56 | 72)
            || p.count > 4096
            || !guest_readable(p.issuers, p.count as usize)
            || !matches!(p.spec, 0 | 1 | 2)
            || (p.callback != 0 && !headers::valid_callback(p.callback))
            || (flags & COMPARE != 0
                && (p.acquire & !0x7004f != 0 || (p.acquire & 0x70000).count_ones() > 1))
        {
            return Err(INVALID);
        }
        let usage = if p.usage.is_null() {
            None
        } else {
            let text = oid::text_bounded(p.usage, 256)?;
            Some(
                std::str::from_utf8(&text)
                    .ok()
                    .and_then(wintrust::encode_oid_str)
                    .ok_or(INVALID)?,
            )
        };
        let mut issuers = Vec::new();
        let mut remaining = 16usize << 20;
        for i in 0..p.count as usize {
            let name = p.issuers.add(i).read_unaligned();
            remaining = remaining
                .checked_sub(name.cb_data as usize)
                .ok_or(INVALID)?;
            issuers.push(signing::input(name.pb_data, name.cb_data)?.to_vec());
        }
        let mut indices = [null_mut(); 2];
        if p.size == 72 && p.count != 0 {
            let tail = input.add(1).cast::<[*mut u32; 2]>();
            if !guest_readable(tail, 1) {
                return Err(INVALID);
            }
            indices = tail.read_unaligned();
            for ptr in indices {
                if !ptr.is_null() && !guest_writable(ptr, 1) {
                    return Err(INVALID);
                }
            }
        }
        Ok(Self {
            params: p,
            flags,
            usage,
            issuers,
            indices,
        })
    }

    unsafe fn consider(&self, leaf: *mut c_void) -> bool {
        let p = &self.params;
        if let Some(oid) = &self.usage {
            let Some((certs, _, properties)) = lookup_cert_for_chain(leaf as usize) else {
                return false;
            };
            let Some(der) = certs.first() else {
                return false;
            };
            if let Some(oids) = effective_cert_eku_oids(der, &properties) {
                if !oids
                    .iter()
                    .any(|id| id == oid || id.as_slice() == [0x55, 0x1d, 0x25, 0])
                {
                    return false;
                }
            }
        }
        if (self.flags & NO_KEY == 0 || p.spec != 0)
            && !store::keys::matches_for_chain(leaf, p.spec, None)
        {
            return false;
        }
        p.callback == 0
            || crate::call_guest8(p.callback, leaf as u64, p.argument as u64, 0, 0, 0, 0, 0, 0)
                as BOOL
                != FALSE
    }

    fn issuer(&self, chain: *mut c_void) -> Option<u32> {
        if self.issuers.is_empty() {
            return Some(0);
        }
        // Only compare the linked path. chain_der may also contain unrelated
        // intermediate candidates supplied by the caller's store.
        CHAINS
            .with(chain as usize, |registered| {
                registered
                    ._certs
                    .iter()
                    .enumerate()
                    .find_map(|(index, cert)| {
                        let parts = super::parse_cert_der_parts(cert.raw_der())?;
                        let issuer =
                            crate::misc::crypt32::asn1::encode_der_tlv(0x30, parts.issuer_inner);
                        self.issuers
                            .iter()
                            .any(|name| name == &issuer)
                            .then_some(index as u32 + 1)
                    })
            })
            .flatten()
    }

    unsafe fn build(&self, store: *mut c_void, leaf: *mut c_void) -> Option<*mut c_void> {
        if !self.consider(leaf) {
            return None;
        }
        let engine = usize::from(self.flags & LOCAL_MACHINE != 0) as *mut c_void;
        let extra = if self.flags & CACHE_ONLY != 0 {
            null_mut()
        } else {
            store
        };
        let mut chain = null_mut();
        if cert_get_certificate_chain_impl(
            engine,
            leaf,
            null(),
            extra,
            null(),
            CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL,
            &mut chain,
        ) == FALSE
        {
            return None;
        }
        if let Some(element) = self.issuer(chain) {
            if self.flags & COMPARE == 0
                || store::keys::matches_for_chain(leaf, self.params.spec, Some(self.params.acquire))
            {
                let position = (store as usize, leaf as usize);
                CHAINS.with_mut(chain as usize, |registered| {
                    registered.find_position = Some(position)
                });
                for (ptr, value) in self.indices.into_iter().zip([0, element]) {
                    if !ptr.is_null() {
                        ptr.write_unaligned(value);
                    }
                }
                return Some(chain);
            }
        }
        cert_free_certificate_chain_impl(chain);
        None
    }
}

unsafe fn find(
    store: *mut c_void,
    encoding: u32,
    flags: u32,
    kind: u32,
    params: *const c_void,
    previous: *mut c_void,
) -> Result<*mut c_void, u32> {
    // pPrevChainContext transfers one reference even on bad arguments.
    let mut skip = if previous.is_null() {
        None
    } else {
        let cursor = CHAINS
            .with(previous as usize, |c| c.find_position)
            .flatten();
        cert_free_certificate_chain_impl(previous);
        let (origin, id) = cursor.ok_or(INVALID)?;
        if origin != store as usize {
            return Err(INVALID);
        }
        Some(id)
    };
    if store.is_null() || encoding & 0xffff != 1 || kind != 1 {
        return Err(INVALID);
    }
    let filter = Filter::read(params, flags)?;
    let mut leaf = null_mut();
    loop {
        leaf = store::cert_enum_certificates_in_store_impl(store, leaf);
        if leaf.is_null() {
            return Err(NOT_FOUND);
        }
        if let Some(id) = skip {
            if id == leaf as usize {
                skip = None;
            }
            continue;
        }
        if let Some(chain) = filter.build(store, leaf) {
            store::cert_free_certificate_context_impl(leaf);
            return Ok(chain);
        }
    }
}

pub unsafe extern "win64" fn CertFindChainInStore(
    store: *mut c_void,
    encoding: u32,
    flags: u32,
    kind: u32,
    params: *const c_void,
    previous: *mut c_void,
) -> *mut c_void {
    find(store, encoding, flags, kind, params, previous).unwrap_or_else(|code| {
        crate::teb::set_last_error(code);
        null_mut()
    })
}
