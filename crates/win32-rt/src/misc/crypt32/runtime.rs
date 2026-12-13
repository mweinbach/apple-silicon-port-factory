//! Crypt32 asynchronous parameter bags and private module lifetimes.
//! ABI and observed limits from Wine 12.0-rc2 dlls/crypt32/{main,tests/main}.c,
//! Copyright 2002 Mike McCormack for CodeWeavers, 2005 Juan Lang,
//! LGPL-2.1-or-later, and MinGW-w64 i_cryptasn1tls.h / wincrypt.h.
//! The SDK declares a DWORD module ID for I_CryptInstallAsn1Module.

use super::{crypt_error, guest_readable, guest_writable, headers::valid_callback, oid};
use crate::handles::HandleTable;
use crate::misc::msasn1;
use crate::types::{err, BOOL, FALSE, HANDLE, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;

#[derive(Eq, PartialEq, Hash)]
enum ParamId {
    Resource(u16),
    Oid(Vec<u8>),
}

impl ParamId {
    unsafe fn read(id: *const u8) -> Result<Self, u32> {
        if id.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if let Ok(id) = u16::try_from(id as usize) {
            return Ok(Self::Resource(id));
        }
        let mut oid = oid::text_bounded(id, 4096)?;
        if oid.is_empty() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        oid.push(0);
        Ok(Self::Oid(oid))
    }

    unsafe fn release(&self, value: Param) {
        if value.free != 0 && valid_callback(value.free) {
            let id = match self {
                Self::Resource(id) => *id as usize,
                Self::Oid(bytes) => bytes.as_ptr() as usize,
            };
            crate::call_guest8(value.free, id as u64, value.value as u64, 0, 0, 0, 0, 0, 0);
        }
    }
}

#[derive(Clone, Copy)]
struct Param {
    value: usize,
    free: usize,
}

static ASYNC: HandleTable<HashMap<ParamId, Param>> = HandleTable::new(0x4352_4100, 4);

pub unsafe extern "win64" fn CryptCreateAsyncHandle(flags: u32, out: *mut HANDLE) -> BOOL {
    if flags != 0 || !guest_writable(out, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    out.write_unaligned(ASYNC.insert(HashMap::new()) as HANDLE);
    TRUE
}

pub unsafe extern "win64" fn CryptSetAsyncParam(
    handle: HANDLE,
    id: *const u8,
    value: *mut c_void,
    free: usize,
) -> BOOL {
    if !ASYNC.contains(handle as usize) {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    }
    if free != 0 && !valid_callback(free) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let id = match ParamId::read(id) {
        Ok(id) => id,
        Err(error) => return crypt_error(error),
    };
    let Some(previous) = ASYNC.with_mut(handle as usize, |map| {
        if map.try_reserve(1).is_err() {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let previous = map.remove_entry(&id);
        map.insert(
            id,
            Param {
                value: value as usize,
                free,
            },
        );
        Ok(previous)
    }) else {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    };
    // Removal and replacement become visible before invoking guest code.
    // A free callback may query, replace another value, or close this bag.
    match previous {
        Err(error) => return crypt_error(error),
        Ok(Some((key, old))) if old.value != value as usize => key.release(old),
        _ => {}
    }
    TRUE
}

pub unsafe extern "win64" fn CryptGetAsyncParam(
    handle: HANDLE,
    id: *const u8,
    value: *mut *mut c_void,
    free: *mut usize,
) -> BOOL {
    if !guest_writable(value, 1) || (!free.is_null() && !guest_writable(free, 1)) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let id = match ParamId::read(id) {
        Ok(id) => id,
        Err(error) => return crypt_error(error),
    };
    match ASYNC.with(handle as usize, |map| map.get(&id).copied()) {
        None => crypt_error(err::ERROR_INVALID_HANDLE),
        Some(None) => crypt_error(err::ERROR_NOT_FOUND),
        Some(Some(param)) => {
            value.write_unaligned(param.value as *mut c_void);
            if !free.is_null() {
                free.write_unaligned(param.free);
            }
            TRUE
        }
    }
}

pub unsafe extern "win64" fn CryptCloseAsyncHandle(handle: HANDLE) -> BOOL {
    let Some(params) = ASYNC.remove(handle as usize) else {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    };
    for (key, old) in params {
        key.release(old);
    }
    TRUE
}

#[derive(Default)]
struct Codecs {
    encoder: usize,
    decoder: usize,
}

impl Drop for Codecs {
    fn drop(&mut self) {
        unsafe {
            if self.encoder != 0 {
                msasn1::ASN1_CloseEncoder(self.encoder as *mut _);
            }
            if self.decoder != 0 {
                msasn1::ASN1_CloseDecoder(self.decoder as *mut _);
            }
        }
    }
}

struct Registration {
    module: usize,
    codecs: HashMap<(std::thread::ThreadId, u32), Codecs>,
}

static MODULES: HandleTable<Registration> = HandleTable::new(0x4353_0001, 1);

pub unsafe extern "win64" fn I_CryptInstallAsn1Module(
    module: *mut c_void,
    flags: u32,
    reserved: *mut c_void,
) -> u32 {
    let ptr = module.cast::<msasn1::Asn1Module>();
    if flags != 0
        || !reserved.is_null()
        || !guest_readable(ptr, 1)
        || crate::heap::size(module) != Some(size_of::<msasn1::Asn1Module>())
    {
        crypt_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let m = ptr.read_unaligned();
    let pdus = m.c_pdus as usize;
    if pdus == 0
        || pdus > 65536
        || !guest_readable(m.apfn_encoder, pdus)
        || !guest_readable(m.apfn_decoder, pdus)
        || !guest_readable(m.apfn_free_memory, pdus)
        || !guest_readable(m.acb_struct_size, pdus)
    {
        crypt_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let handle = MODULES.insert(Registration {
        module: module as usize,
        codecs: HashMap::new(),
    });
    if let Ok(id) = u32::try_from(handle) {
        id
    } else {
        MODULES.remove(handle);
        crypt_error(err::ERROR_NOT_ENOUGH_MEMORY);
        0
    }
}

pub unsafe extern "win64" fn I_CryptUninstallAsn1Module(id: u32) -> BOOL {
    // The caller still owns the ASN1module_t. Only release the encoders
    // and decoders created by this registration.
    if MODULES.remove(id as usize).is_some() {
        TRUE
    } else {
        crypt_error(err::ERROR_INVALID_HANDLE)
    }
}

unsafe fn codec(id: u32, encoder: bool) -> *mut c_void {
    let key = (std::thread::current().id(), crate::teb::current_tid());
    let result = MODULES.with_mut(id as usize, |entry| {
        let module = entry.module as *mut msasn1::Asn1Module;
        if crate::heap::size(module.cast()) != Some(size_of::<msasn1::Asn1Module>()) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        let pair = entry.codecs.entry(key).or_default();
        if encoder {
            if pair.encoder == 0 {
                let mut ptr = null_mut();
                if msasn1::ASN1_CreateEncoder(module, &mut ptr, null_mut(), 0, null_mut())
                    != msasn1::ASN1_SUCCESS
                {
                    return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                }
                pair.encoder = ptr as usize;
            }
            Ok(pair.encoder)
        } else {
            if pair.decoder == 0 {
                let mut ptr = null_mut();
                if msasn1::ASN1_CreateDecoder(module, &mut ptr, null_mut(), 0, null_mut())
                    != msasn1::ASN1_SUCCESS
                {
                    return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                }
                pair.decoder = ptr as usize;
            }
            Ok(pair.decoder)
        }
    });
    match result.unwrap_or(Err(err::ERROR_INVALID_HANDLE)) {
        Ok(address) => address as *mut c_void,
        Err(error) => {
            crypt_error(error);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn I_CryptGetAsn1Encoder(id: u32) -> *mut c_void {
    codec(id, true)
}

pub unsafe extern "win64" fn I_CryptGetAsn1Decoder(id: u32) -> *mut c_void {
    codec(id, false)
}

// Legacy OSS is separate from MSASN1. Wine's tests/main.c also accepts
// Vista's zero result. Do not give a caller a nonfunctional OSS global.
pub unsafe extern "win64" fn I_CryptInstallOssGlobal(_x: u32, _y: u32, _z: u32) -> u32 {
    log::warn!("I_CryptInstallOssGlobal: no legacy OSS provider, returning zero");
    crypt_error(err::ERROR_NOT_SUPPORTED);
    0
}

pub unsafe extern "win64" fn I_CryptGetOssGlobal(id: u32) -> BOOL {
    log::warn!("I_CryptGetOssGlobal: no installed legacy OSS provider");
    crypt_error(if id == 0 {
        err::ERROR_INVALID_HANDLE
    } else {
        err::ERROR_NOT_SUPPORTED
    })
}

// Wine documents only the first 20 readable bytes of the private descriptor,
// cache ownership and the miss result. Keep an owned descriptor for a real
// empty cache. No pointer or key layout is inferred from the opaque DWORDs.
static CACHES: HandleTable<[u8; 20]> = HandleTable::new(0x4352_4c00, 4);

pub unsafe extern "win64" fn I_CryptCreateLruCache(desc: *const u8, out: *mut HANDLE) -> BOOL {
    if !guest_readable(desc, 20) || !guest_writable(out, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let cache = CACHES.insert(desc.cast::<[u8; 20]>().read_unaligned());
    out.write_unaligned(cache as HANDLE);
    TRUE
}

pub unsafe extern "win64" fn I_CryptCreateLruEntry(cache: HANDLE, _a: u32, _b: u32) -> BOOL {
    if !CACHES.contains(cache as usize) {
        return crypt_error(err::ERROR_INVALID_HANDLE);
    }
    log::warn!("I_CryptCreateLruEntry: no entry codec for private cache descriptors");
    crypt_error(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn I_CryptFindLruEntry(_a: u32, _b: u32) -> BOOL {
    // Wine main.c declares two DWORDs, neither is a Win64 cache handle.
    // The empty cache has no insertion path. A miss preserves LastError.
    log::debug!("I_CryptFindLruEntry: empty cache miss");
    FALSE
}

pub unsafe extern "win64" fn I_CryptFindLruEntryData(_a: u32, _b: u32, _c: u32) -> BOOL {
    log::debug!("I_CryptFindLruEntryData: empty cache miss");
    FALSE
}

pub unsafe extern "win64" fn I_CryptFlushLruCache(cache: HANDLE, _a: u32, _b: u32) -> u32 {
    if !CACHES.contains(cache as usize) {
        crypt_error(err::ERROR_INVALID_HANDLE);
    }
    0
}

pub unsafe extern "win64" fn I_CryptFreeLruCache(cache: HANDLE, _a: u32, _b: u32) -> HANDLE {
    if CACHES.remove(cache as usize).is_none() {
        crypt_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    cache
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn asynchronous_parameter_bag_retains_oid_and_expires_at_close() {
        unsafe {
            let mut handle = null_mut();
            assert_eq!(CryptCreateAsyncHandle(1, &mut handle), FALSE);
            assert!(handle.is_null());
            assert_eq!(CryptCreateAsyncHandle(0, &mut handle), TRUE);
            let mut oid = *b"1.2.3\0";
            let mut data = 5u32;
            let ptr = (&mut data as *mut u32).cast();
            assert_eq!(CryptSetAsyncParam(handle, oid.as_ptr(), ptr, 0), TRUE);
            oid.fill(0);
            let mut output = [0xabu8; 10];
            let slot = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut free = usize::MAX;
            assert_eq!(
                CryptGetAsyncParam(handle, 1usize as *const u8, slot, &mut free),
                FALSE
            );
            assert_eq!(output, [0xab; 10]);
            assert_eq!(free, usize::MAX);
            assert_eq!(
                CryptGetAsyncParam(handle, b"1.2.3\0".as_ptr(), slot, &mut free),
                TRUE
            );
            assert_eq!(free, 0);
            assert_eq!(slot.read_unaligned(), ptr);
            assert_eq!(CryptCloseAsyncHandle(handle), TRUE);
            assert_eq!(CryptCloseAsyncHandle(handle), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn msasn1_codecs_are_per_thread_and_borrow_the_installed_module() {
        unsafe {
            let callbacks = [0usize];
            let size = [4u32];
            let module = msasn1::ASN1_CreateModule(
                0,
                0x100,
                0,
                1,
                callbacks.as_ptr(),
                callbacks.as_ptr(),
                callbacks.as_ptr(),
                size.as_ptr(),
                0x1234,
            );
            assert!(!module.is_null());
            assert_eq!(I_CryptInstallAsn1Module(module.cast(), 1, null_mut()), 0);
            let id = I_CryptInstallAsn1Module(module.cast(), 0, null_mut());
            assert_ne!(id, 0);
            let enc = I_CryptGetAsn1Encoder(id);
            let dec = I_CryptGetAsn1Decoder(id);
            assert!(!enc.is_null() && !dec.is_null());
            assert_eq!(enc, I_CryptGetAsn1Encoder(id));
            assert_eq!(
                enc.cast::<msasn1::Asn1Encoding>().read_unaligned().module,
                module
            );
            let other = std::thread::spawn(move || I_CryptGetAsn1Encoder(id) as usize)
                .join()
                .unwrap();
            assert_ne!(other, 0);
            assert_ne!(other, enc as usize);
            assert_eq!(I_CryptUninstallAsn1Module(id), TRUE);
            assert!(!crate::heap::is_ours(enc) && !crate::heap::is_ours(dec));
            assert!(I_CryptGetAsn1Decoder(id).is_null());
            assert!(crate::heap::is_ours(module.cast()));
            msasn1::ASN1_CloseModule(module);
        }
    }

    #[test]
    fn absent_legacy_provider_never_issues_an_oss_identifier() {
        unsafe {
            assert_eq!(I_CryptInstallOssGlobal(1, 2, 3), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(I_CryptGetOssGlobal(0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(I_CryptGetOssGlobal(9), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn lru_cache_has_a_checked_lifetime_and_no_invented_hits() {
        unsafe {
            let mut handle = null_mut();
            assert_eq!(I_CryptCreateLruCache(null(), &mut handle), FALSE);
            assert_eq!(I_CryptCreateLruCache([0u8; 20].as_ptr(), &mut handle), TRUE);
            assert_ne!(handle, null_mut());
            assert_eq!(I_CryptCreateLruEntry(handle, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            crate::teb::set_last_error(0x1234);
            assert_eq!(I_CryptFindLruEntry(0, 0), FALSE);
            assert_eq!(I_CryptFindLruEntryData(1, 2, 3), FALSE);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(I_CryptFlushLruCache(handle, 0, 0), 0);
            assert_eq!(I_CryptFreeLruCache(handle, 0, 0), handle);
            assert_eq!(I_CryptCreateLruEntry(handle, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(I_CryptFreeLruCache(handle, 0, 0), null_mut());
        }
    }
}
