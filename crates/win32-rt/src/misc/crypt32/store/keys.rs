//! Key references are scoped to a registered guest certificate. An implicit
//! self-signing provider is ephemeral and released with the final context.
//! No system keychain import or provider/container enumeration is performed.
//! API layout and defaults adapted from Wine 12.0-rc2 dlls/crypt32/cert.c
//! and tests/cert.c, Juan Lang 2004–2006. SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{
    asn1, crypt_error, guest_readable, guest_writable,
    headers::read_name,
    oid,
    signing::{self, Algorithm, PublicKey},
};
use super::*;
use crate::{advapi32 as capi, kernel32::time, misc::ncrypt, strings::to_wide_z};
use std::{
    ptr::{null, null_mut},
    sync::Arc,
};

const INVALID: u32 = err::ERROR_INVALID_PARAMETER;
const BAD_FLAGS: u32 = 0x8009_0009;
const NO_KEY: u32 = 0x8009_000d;
const NO_KEY_PROPERTY: u32 = 0x8009_200b;
const BAD_PUBLIC_KEY: u32 = 0x8009_0015;
const BAD_KEYSET: u32 = 0x8009_0016;
const CNG: u32 = u32::MAX;
const MACHINE: u32 = 0x20;
const SILENT: u32 = 0x40;
const KSP: &str = "Microsoft Software Key Storage Provider";

fn checked(result: BOOL) -> Result<(), u32> {
    if result == FALSE {
        Err(crate::teb::last_error())
    } else {
        Ok(())
    }
}
fn ptr(w: &Option<Vec<u16>>) -> LPCWSTR {
    w.as_ref().map_or(null(), |s| s.as_ptr())
}

unsafe fn copied_info(input: *const c_void) -> Result<StoredKeyProvInfo, u32> {
    let raw = input.cast::<CryptKeyProvInfo>();
    if !guest_readable(raw, 1) {
        return Err(INVALID);
    }
    let raw = raw.read_unaligned();
    let string = |s: *mut u16| -> Result<Option<Vec<u16>>, u32> {
        if s.is_null() {
            return Ok(None);
        }
        let value = read_name(s.cast())?;
        if value.len() > 4096 {
            return Err(INVALID);
        }
        Ok(Some(to_wide_z(&value)))
    };
    let count = raw.c_prov_param as usize;
    let list = raw.rg_prov_param.cast::<CryptKeyProvParam>();
    if count > 64 || !guest_readable(list, count) {
        return Err(INVALID);
    }
    let mut params = Vec::new();
    let mut budget = 1usize << 20;
    for i in 0..count {
        let p = list.add(i).read_unaligned();
        budget = budget.checked_sub(p.cb_data as usize).ok_or(INVALID)?;
        // Hardware PIN data does not belong in software provider metadata.
        if matches!(p.dw_param, 32 | 33) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        params.push(StoredKeyProvParam {
            dw_param: p.dw_param,
            dw_flags: p.dw_flags,
            data: signing::input(p.pb_data, p.cb_data)?.to_vec(),
        });
    }
    Ok(StoredKeyProvInfo {
        container_name: string(raw.pwsz_container_name)?,
        prov_name: string(raw.pwsz_prov_name)?,
        dw_prov_type: raw.dw_prov_type,
        dw_flags: raw.dw_flags,
        params,
        dw_key_spec: raw.dw_key_spec,
    })
}

#[derive(Debug)]
pub(in crate::misc::crypt32) struct Provider {
    pub(in crate::misc::crypt32) handle: usize,
    pub(in crate::misc::crypt32) spec: u32,
}
impl Drop for Provider {
    fn drop(&mut self) {
        unsafe {
            if self.spec == CNG {
                ncrypt::NCryptFreeObject(self.handle);
            } else {
                capi::CryptReleaseContext(self.handle, 0);
            }
        }
    }
}

impl Provider {
    unsafe fn retain(handle: usize, spec: u32) -> Result<Self, u32> {
        if handle == 0 {
            return Err(NO_KEY);
        }
        if ncrypt::NCryptIsKeyHandle(handle) != FALSE {
            if !ncrypt::retain_certificate_key(handle) {
                return Err(NO_KEY);
            }
            return Ok(Self { handle, spec: CNG });
        }
        if !matches!(spec, 1 | 2) {
            return Err(NO_KEY);
        }
        checked(capi::CryptContextAddRef(handle, null(), 0))?;
        Ok(Self { handle, spec })
    }
    unsafe fn ephemeral(serial: &[u8]) -> Result<Self, u32> {
        let mut handle = 0;
        let name: String = serial.iter().map(|b| format!("{b:02X}")).collect();
        checked(capi::CryptAcquireContextW(
            &mut handle,
            to_wide_z(&name).as_ptr(),
            to_wide_z("Microsoft Strong Cryptographic Provider").as_ptr(),
            1,
            0xf000_0000,
        ))?;
        let prov = Self { handle, spec: 2 };
        let mut key = 0;
        checked(capi::CryptGenKey(handle, 2, 2048 << 16, &mut key))?;
        capi::CryptDestroyKey(key);
        Ok(prov)
    }

    unsafe fn open(info: &StoredKeyProvInfo, flags: u32) -> Result<Self, u32> {
        if info.dw_flags & !(1 | MACHINE | SILENT) != 0 {
            return Err(BAD_FLAGS);
        }
        if !info.params.is_empty() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let open_flags = (info.dw_flags & (MACHINE | SILENT)) | (flags & SILENT);
        if info.dw_prov_type == 0 {
            if flags & 0x70000 == 0 || info.container_name.is_none() {
                return Err(NO_KEY);
            }
            let mut ksp = 0;
            let status = ncrypt::NCryptOpenStorageProvider(&mut ksp, ptr(&info.prov_name), 0);
            if status != 0 {
                return Err(status as u32);
            }
            let mut handle = 0;
            let status =
                ncrypt::NCryptOpenKey(ksp, &mut handle, ptr(&info.container_name), 0, open_flags);
            ncrypt::NCryptFreeObject(ksp);
            if status != 0 {
                return Err(status as u32);
            }
            Ok(Self { handle, spec: CNG })
        } else {
            if flags & 0x40000 != 0 || !matches!(info.dw_key_spec, 1 | 2) {
                return Err(NO_KEY);
            }
            let mut handle = 0;
            checked(capi::CryptAcquireContextW(
                &mut handle,
                ptr(&info.container_name),
                ptr(&info.prov_name),
                info.dw_prov_type,
                open_flags,
            ))?;
            Ok(Self {
                handle,
                spec: info.dw_key_spec,
            })
        }
    }

    unsafe fn metadata(&self) -> Result<StoredKeyProvInfo, u32> {
        if self.spec == CNG {
            let (name, machine) = ncrypt::certificate_key_name(self.handle).ok_or(NO_KEY)?;
            return Ok(StoredKeyProvInfo {
                container_name: name.map(|n| to_wide_z(&n)),
                prov_name: Some(to_wide_z(KSP)),
                dw_prov_type: 0,
                dw_key_spec: CNG,
                dw_flags: if machine { MACHINE } else { 0 },
                params: Vec::new(),
            });
        }
        let parameter = |id: u32| -> Result<Vec<u8>, u32> {
            let mut value = vec![0u8; 8192];
            let mut len = value.len() as u32;
            checked(capi::CryptGetProvParam(
                self.handle,
                id,
                value.as_mut_ptr(),
                &mut len,
                0,
            ))?;
            value.truncate(len as usize);
            Ok(value)
        };
        let number = |id| -> Result<u32, u32> {
            Ok(u32::from_le_bytes(
                parameter(id)?.try_into().map_err(|_| INVALID)?,
            ))
        };
        let text = |id| -> Result<Vec<u16>, u32> {
            let bytes = parameter(id)?;
            let s = std::str::from_utf8(bytes.strip_suffix(&[0]).ok_or(INVALID)?)
                .map_err(|_| INVALID)?;
            Ok(to_wide_z(s))
        };
        Ok(StoredKeyProvInfo {
            container_name: Some(text(6)?),
            prov_name: Some(text(4)?),
            dw_prov_type: number(16)?,
            dw_flags: number(27)?,
            dw_key_spec: self.spec,
            params: Vec::new(),
        })
    }
}

#[repr(C)]
struct Extensions {
    count: u32,
    items: *const asn1::CertExtension,
}
unsafe fn extensions(input: *const c_void) -> Result<Vec<u8>, u32> {
    if input.is_null() {
        return Ok(Vec::new());
    }
    let raw = input.cast::<Extensions>();
    if !guest_readable(raw, 1) {
        return Err(INVALID);
    }
    let e = raw.read_unaligned();
    if e.count == 0 {
        return Ok(Vec::new());
    }
    if e.count > 1024 || !guest_readable(e.items, e.count as usize) {
        return Err(INVALID);
    }
    let mut total = 0;
    for i in 0..e.count as usize {
        let item = e.items.add(i).read_unaligned();
        oid::text_bounded(item.psz_obj_id, 256)?;
        total += signing::input(item.value.pb_data, item.value.cb_data)?.len();
        if total > 16 << 20 {
            return Err(INVALID);
        }
    }
    let encoded = asn1::encode_x509_object(asn1::X509_EXTENSIONS as LPCSTR, input)?;
    Ok(encode_der_tlv(0xa3, &encoded))
}

unsafe fn dates(start: *const SYSTEMTIME, end: *const SYSTEMTIME) -> Result<Vec<u8>, u32> {
    let mut from = SYSTEMTIME::default();
    if start.is_null() {
        time::GetSystemTime(&mut from);
    } else if guest_readable(start, 1) {
        from = start.read_unaligned();
    } else {
        return Err(INVALID);
    }
    let mut until = from;
    if end.is_null() {
        until.wYear = until.wYear.checked_add(1).ok_or(INVALID)?;
        if until.wMonth == 2 && until.wDay == 29 {
            until.wDay = 28;
        }
    } else if guest_readable(end, 1) {
        until = end.read_unaligned();
    } else {
        return Err(INVALID);
    }
    let first = time::systemtime_to_filetime(&from).ok_or(INVALID)?;
    let last = time::systemtime_to_filetime(&until).ok_or(INVALID)?;
    if last < first {
        return Err(INVALID);
    }
    let fields = [
        asn1::encode_der_filetime(first).ok_or(INVALID)?,
        asn1::encode_der_filetime(last).ok_or(INVALID)?,
    ];
    Ok(encode_der_tlv(0x30, &fields.concat()))
}

unsafe fn read_blob<'a>(raw: *const c_void) -> Result<&'a [u8], u32> {
    let ptr = raw.cast::<wintrust::CryptDataBlob>();
    if !guest_readable(ptr, 1) {
        return Err(INVALID);
    }
    let blob = ptr.read_unaligned();
    signing::input(blob.pb_data, blob.cb_data)
}

unsafe fn create(
    handle: usize,
    name: *const c_void,
    flags: u32,
    prov_info: *const c_void,
    algorithm: *const c_void,
    start: *const SYSTEMTIME,
    end: *const SYSTEMTIME,
    ext: *const c_void,
) -> Result<*mut c_void, u32> {
    if flags & !3 != 0 {
        return Err(BAD_FLAGS);
    }
    let subject = read_blob(name)?.to_vec();
    let (dn, []) = asn1::parse_der_item(&subject).ok_or(INVALID)? else {
        return Err(INVALID);
    };
    if dn.tag != 0x30 || !asn1::minimal_der_length(&dn) || asn1::validate_der_name(dn.val).is_none()
    {
        return Err(INVALID);
    }
    let dates = dates(start, end)?;
    let extensions = extensions(ext)?;
    let info = if prov_info.is_null() {
        None
    } else {
        Some(copied_info(prov_info)?)
    };
    let alg = if algorithm.is_null() {
        Algorithm::new("1.2.840.113549.1.1.5", &[5, 0])?
    } else {
        Algorithm::read(algorithm)?
    };
    if !alg.asymmetric() {
        return Err(0x8009_0008);
    }
    let mut serial = [0; 16];
    checked(capi::CryptGenRandom(0, 16, serial.as_mut_ptr()))?;
    serial[0] &= 0x7f;
    if serial.iter().all(|&b| b == 0) {
        return Err(err::ERROR_INVALID_DATA);
    }
    let spec = info.as_ref().map_or(2, |i| i.dw_key_spec);
    let provider = if handle != 0 {
        Provider::retain(handle, spec)?
    } else if let Some(ref info) = info {
        Provider::open(info, 0x10000)?
    } else {
        Provider::ephemeral(&serial)?
    };
    let mut public = signing::public(provider.handle, provider.spec)?;
    if public.rsa() != alg.rsa() {
        return Err(0x8009_0008);
    }
    if public.rsa() {
        public.parameters = vec![5, 0];
    }
    let key = public.info();
    let spki = asn1::encode_spki_for_hash(std::ptr::addr_of!(key).cast()).ok_or(BAD_PUBLIC_KEY)?;
    let mut tbs = Vec::new();
    if !extensions.is_empty() {
        tbs.extend_from_slice(&[0xa0, 3, 2, 1, 2]);
    }
    tbs.extend(asn1::encode_der_uint_be(&serial));
    tbs.extend_from_slice(&alg.der);
    tbs.extend_from_slice(&subject);
    tbs.extend(dates);
    tbs.extend_from_slice(&subject);
    tbs.extend(spki);
    tbs.extend(extensions);
    let tbs = encode_der_tlv(0x30, &tbs);
    // An explicitly unsigned certificate has an empty BIT STRING and
    // cannot pass the signature verifier.
    let der = if flags & 1 == 0 {
        alg.wrap(provider.handle, provider.spec, &tbs)?
    } else {
        encode_der_tlv(0x30, &[tbs, alg.der, vec![3, 1, 0]].concat())
    };
    let metadata = if flags & 2 != 0 {
        None
    } else {
        Some(match info {
            Some(v) => v,
            None => provider.metadata()?,
        })
    };
    let cert = create_cert_context_from_der(&der);
    if cert.is_null() {
        return Err(err::ERROR_INVALID_DATA);
    }
    if let Some(metadata) = metadata {
        let mut state = STORE_STATE.lock().unwrap();
        let entry = state
            .certs
            .get_mut(&(cert as usize))
            .ok_or(err::ERROR_INVALID_HANDLE)?;
        entry.key_prov_info = Some(metadata);
        entry.provider = Some(Arc::new(provider));
    }
    Ok(cert)
}

pub unsafe extern "win64" fn CertCreateSelfSignCertificate(
    handle: usize,
    name: *const c_void,
    flags: u32,
    prov_info: *const c_void,
    algorithm: *const c_void,
    start: *const SYSTEMTIME,
    end: *const SYSTEMTIME,
    ext: *const c_void,
) -> *mut c_void {
    match create(handle, name, flags, prov_info, algorithm, start, end, ext) {
        Ok(cert) => cert,
        Err(e) => {
            crate::teb::set_last_error(e);
            null_mut()
        }
    }
}

pub(super) enum KeyValue {
    Info(StoredKeyProvInfo),
    Blob(Vec<u8>),
}
impl KeyValue {
    fn len(&self) -> usize {
        match self {
            Self::Blob(bytes) => bytes.len(),
            Self::Info(i) => {
                i.params.iter().map(|p| p.data.len()).sum::<usize>()
                    + i.container_name.as_ref().map_or(0, |s| s.len() * 2)
                    + i.prov_name.as_ref().map_or(0, |s| s.len() * 2)
                    + 48
            }
        }
    }
}

pub unsafe extern "win64" fn CryptSetKeyIdentifierProperty(
    identifier: *const c_void,
    prop: u32,
    flags: u32,
    computer: LPCWSTR,
    reserved: *const c_void,
    value: *const c_void,
) -> BOOL {
    let result = (|| {
        if flags & !0x2030 != 0 || flags & 0x2010 == 0x2010 || !reserved.is_null() {
            return Err(INVALID);
        }
        if !computer.is_null() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let id = read_blob(identifier)?;
        if id.is_empty() || id.len() > 1024 {
            return Err(INVALID);
        }
        let key = (flags & MACHINE != 0, id.to_vec());
        if flags & 0x10 != 0 {
            return STORE_STATE
                .lock()
                .unwrap()
                .key_ids
                .remove(&key)
                .map(|_| ())
                .ok_or(CRYPT_E_NOT_FOUND);
        }
        if prop == 0 {
            return Err(INVALID);
        }
        let data = if value.is_null() {
            None
        } else if prop == CERT_KEY_PROV_INFO_PROP_ID {
            Some(KeyValue::Info(copied_info(value)?))
        } else {
            Some(KeyValue::Blob(read_blob(value)?.to_vec()))
        };
        let mut state = STORE_STATE.lock().unwrap();
        let previous = state.key_ids.get(&key).and_then(|values| values.get(&prop));
        if flags & 0x2000 != 0 && previous.is_some() {
            return Err(0x8009_2005);
        }
        if let Some(data) = data {
            let used = state
                .key_ids
                .values()
                .flat_map(|entries| entries.values())
                .map(|v| v.len() + 64)
                .sum::<usize>();
            if used + data.len() - previous.map_or(0, KeyValue::len) > 16 << 20
                || (state.key_ids.len() >= 4096 && !state.key_ids.contains_key(&key))
            {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            state.key_ids.entry(key).or_default().insert(prop, data);
        } else {
            let values = state.key_ids.get_mut(&key).ok_or(CRYPT_E_NOT_FOUND)?;
            values.remove(&prop).ok_or(CRYPT_E_NOT_FOUND)?;
            if values.is_empty() {
                state.key_ids.remove(&key);
            }
        }
        Ok(())
    })();
    result.map_or_else(crypt_error, |()| TRUE)
}

// Compare algorithm and public components. Absent and explicit RSA NULL
// parameters describe the same key. An EC curve identifier must match.
fn matches_key(der: &[u8], key: &PublicKey) -> bool {
    let Some(parts) = parse_cert_der_parts(der) else {
        return false;
    };
    let Some((alg, params)) = asn1::parse_der_item(parts.spki_alg_inner) else {
        return false;
    };
    if alg.tag != 6 || key.bits != parts.spki_key_bits {
        return false;
    }
    if key.rsa() {
        alg.val == [0x2a, 0x86, 0x48, 0x86, 0xf7, 0xd, 1, 1, 1] && matches!(params, [] | [5, 0])
    } else {
        alg.val == [0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1] && key.parameters == params
    }
}

unsafe fn acquire(cert: usize, flags: u32, search: u32) -> Result<(Provider, bool), u32> {
    let (der, provided, cached, info, discovered) = {
        let state = STORE_STATE.lock().unwrap();
        let entry = state.certs.get(&cert).ok_or(err::ERROR_INVALID_HANDLE)?;
        let selected = entry.key_prov_info.clone();
        let cached = entry
            .properties
            .get(&CERT_KEY_CONTEXT_PROP_ID)
            .and_then(|raw| {
                if raw.len() != size_of::<CertKeyContext>() {
                    return None;
                }
                Some(raw.as_ptr().cast::<CertKeyContext>().read_unaligned())
            });
        let mut discovered = Vec::new();
        if flags & 8 == 0 {
            if let Some(id) = cert_key_identifier_bytes(entry) {
                for machine in [false, true] {
                    if search != 0 && search & (1 << usize::from(machine)) == 0 {
                        continue;
                    }
                    if let Some(KeyValue::Info(info)) = state
                        .key_ids
                        .get(&(machine, id.clone()))
                        .and_then(|list| list.get(&CERT_KEY_PROV_INFO_PROP_ID))
                    {
                        discovered.push(info.clone());
                    }
                }
            }
        }
        (
            entry.owned.raw_der().to_vec(),
            entry.provider.clone(),
            cached,
            selected,
            discovered,
        )
    };
    let cache = if flags & 2 != 0 {
        info.as_ref().is_some_and(|i| i.dw_flags & 1 != 0)
    } else {
        flags & 1 != 0
    };
    let eligible = |spec: u32| {
        if spec == CNG {
            flags & 0x70000 != 0
        } else {
            flags & 0x40000 == 0
        }
    };
    if cache {
        if let Some(kc) = cached.filter(|k| eligible(k.dw_key_spec)) {
            let p = Provider::retain(kc.h_crypt_prov, kc.dw_key_spec)?;
            signing::public(p.handle, p.spec)?;
            return Ok((p, true));
        }
    }
    let mut last = NO_KEY_PROPERTY;
    let mut choices = Vec::new();
    if let Some(p) = provided.filter(|p| eligible(p.spec)) {
        choices.push((Some(p), None, false));
    } else if let Some(info) = info {
        choices.push((None, Some(info), false));
    }
    choices.extend(discovered.into_iter().map(|i| (None, Some(i), true)));
    for (provider, metadata, heal) in choices {
        let result = match provider {
            Some(p) => Provider::retain(p.handle, p.spec),
            None => Provider::open(metadata.as_ref().unwrap(), flags),
        };
        let p = match result {
            Ok(p) => p,
            Err(e) => {
                last = e;
                continue;
            }
        };
        let public = match signing::public(p.handle, p.spec) {
            Ok(k) => k,
            Err(e) => {
                last = e;
                continue;
            }
        };
        if (heal || flags & 4 != 0) && !matches_key(&der, &public) {
            last = BAD_PUBLIC_KEY;
            continue;
        }
        if heal {
            let mut state = STORE_STATE.lock().unwrap();
            if let Some(entry) = state.certs.get_mut(&cert).filter(|c| !c.read_only) {
                entry.key_prov_info = metadata;
            }
        }
        if cache {
            let mut state = STORE_STATE.lock().unwrap();
            let entry = state
                .certs
                .get_mut(&cert)
                .ok_or(err::ERROR_INVALID_HANDLE)?;
            if !entry.read_only {
                let retained = Provider::retain(p.handle, p.spec)?;
                let mut raw = vec![0u8; size_of::<CertKeyContext>()];
                raw[..4].copy_from_slice(&(size_of::<CertKeyContext>() as u32).to_le_bytes());
                raw[8..16].copy_from_slice(&p.handle.to_le_bytes());
                raw[16..20].copy_from_slice(&p.spec.to_le_bytes());
                entry.provider = Some(Arc::new(retained));
                entry.properties.insert(CERT_KEY_CONTEXT_PROP_ID, raw);
                let prop = if p.spec == CNG {
                    CERT_NCRYPT_KEY_HANDLE_PROP_ID
                } else {
                    CERT_KEY_PROV_HANDLE_PROP_ID
                };
                entry
                    .properties
                    .insert(prop, p.handle.to_le_bytes().to_vec());
                entry
                    .properties
                    .insert(CERT_KEY_SPEC_PROP_ID, p.spec.to_le_bytes().to_vec());
                return Ok((p, true));
            }
        }
        return Ok((p, false));
    }
    Err(last)
}

pub(in crate::misc::crypt32) unsafe fn matches_for_chain(
    cert: *const c_void,
    spec: u32,
    compare_flags: Option<u32>,
) -> bool {
    let flags = compare_flags.map_or(0x10008, |flags| flags | 4);
    let Ok((provider, _)) = acquire(cert as usize, flags, 0) else {
        return false;
    };
    if spec != 0 && provider.spec != spec {
        return false;
    }
    if compare_flags.is_some() {
        // Even cached contexts need the final comparison for this API.
        let Ok(public) = signing::public(provider.handle, provider.spec) else {
            return false;
        };
        let state = STORE_STATE.lock().unwrap();
        return state
            .certs
            .get(&(cert as usize))
            .is_some_and(|entry| matches_key(entry.owned.raw_der(), &public));
    }
    true
}

pub(in crate::misc::crypt32) unsafe fn for_signing(cert: *const c_void) -> Result<Provider, u32> {
    acquire(cert as usize, 0x10004, 0).map(|(p, _)| p)
}

pub unsafe extern "win64" fn CryptAcquireCertificatePrivateKey(
    cert: *const c_void,
    flags: u32,
    params: *const c_void,
    out: *mut usize,
    spec: *mut u32,
    free: *mut BOOL,
) -> BOOL {
    if !guest_writable(out, 1)
        || (!spec.is_null() && !guest_writable(spec, 1))
        || (!free.is_null() && !guest_writable(free, 1))
        || cert.is_null()
    {
        return crypt_error(INVALID);
    }
    out.write_unaligned(0);
    if flags & !0x700cf != 0 || (flags & 0x70000).count_ones() > 1 || flags & 0xc0 == 0xc0 {
        return crypt_error(BAD_FLAGS);
    }
    if (flags & 0x80 == 0 && !params.is_null())
        || (flags & 0x80 != 0 && !guest_readable(params.cast::<usize>(), 1))
    {
        return crypt_error(INVALID);
    }
    match acquire(cert as usize, flags, 0) {
        Err(e) => crypt_error(e),
        Ok((p, cached)) => {
            if flags & 0x80 != 0
                && p.spec != CNG
                && capi::CryptSetProvParam(p.handle, 1, params.cast(), 0) == FALSE
            {
                return FALSE;
            }
            out.write_unaligned(p.handle);
            if !spec.is_null() {
                spec.write_unaligned(p.spec);
            }
            if !free.is_null() {
                free.write_unaligned(i32::from(!cached));
            }
            if !cached {
                std::mem::forget(p);
            }
            TRUE
        }
    }
}

pub unsafe extern "win64" fn CryptFindCertificateKeyProvInfo(
    cert: *const c_void,
    flags: u32,
    reserved: *const c_void,
) -> BOOL {
    if cert.is_null() || !reserved.is_null() {
        return crypt_error(INVALID);
    }
    if flags & !0x70043 != 0 || (flags & 0x70000).count_ones() > 1 {
        return crypt_error(BAD_FLAGS);
    }
    match acquire(cert as usize, (flags & !3) | 4, flags & 3) {
        Ok(_) => TRUE,
        Err(NO_KEY_PROPERTY | NO_KEY | BAD_KEYSET) => crypt_error(CRYPT_E_NOT_FOUND),
        Err(e) => crypt_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::{crypt32::*, wintrust::CryptAlgId};
    use std::ptr::addr_of;

    #[test]
    fn certificate_lifetime_controls_borrowed_cng_key_and_preserves_owned_handle() {
        unsafe {
            let mut ksp = 0;
            assert_eq!(ncrypt::NCryptOpenStorageProvider(&mut ksp, null(), 0), 0);
            let mut key = 0;
            assert_eq!(
                ncrypt::NCryptCreatePersistedKey(
                    ksp,
                    &mut key,
                    to_wide_z("ECDSA_P256").as_ptr(),
                    null(),
                    0,
                    0
                ),
                0
            );
            assert_eq!(ncrypt::NCryptFinalizeKey(key, 0), 0);
            let name = signing::blob(&[0x30, 0]);
            let alg = CryptAlgId {
                psz_obj_id: c"1.2.840.10045.4.3.2".as_ptr().cast(),
                parameters: signing::blob(&[]),
            };
            let cert = CertCreateSelfSignCertificate(
                key,
                addr_of!(name).cast(),
                0,
                null(),
                addr_of!(alg).cast(),
                null(),
                null(),
                null(),
            );
            assert!(!cert.is_null(), "{:x}", crate::teb::last_error());
            assert_eq!(ncrypt::NCryptFreeObject(key), 0);
            assert_eq!(ncrypt::NCryptFreeObject(ksp), 0);
            assert_eq!(
                CryptVerifyCertificateSignatureEx(0, 1, 2, cert, 2, cert, 0, null_mut()),
                TRUE
            );
            let (mut got, mut spec, mut free) = (0, 0, TRUE);
            assert_eq!(
                CryptAcquireCertificatePrivateKey(
                    cert,
                    0x40005,
                    null(),
                    &mut got,
                    &mut spec,
                    &mut free
                ),
                TRUE
            );
            assert_eq!((got, spec, free), (key, CNG, FALSE));
            assert_eq!(
                CryptAcquireCertificatePrivateKey(
                    cert,
                    0x40004,
                    null(),
                    &mut got,
                    &mut spec,
                    &mut free
                ),
                TRUE
            );
            assert_eq!(free, TRUE);
            assert_eq!(CertFreeCertificateContext(cert), TRUE);
            assert_eq!(ncrypt::NCryptIsKeyHandle(got), TRUE);
            assert_eq!(ncrypt::NCryptFreeObject(got), 0);
            assert_eq!(ncrypt::NCryptIsKeyHandle(got), FALSE);
        }
    }

    #[test]
    fn ephemeral_rsa_x509_sign_export_and_tamper() {
        unsafe {
            let name = signing::blob(&[0x30, 0]);
            let alg = CryptAlgId {
                psz_obj_id: c"1.2.840.113549.1.1.11".as_ptr().cast(),
                parameters: signing::blob(&[5, 0]),
            };
            let cert = CertCreateSelfSignCertificate(
                0,
                addr_of!(name).cast(),
                0,
                null(),
                addr_of!(alg).cast(),
                null(),
                null(),
                null(),
            );
            assert!(!cert.is_null(), "{:x}", crate::teb::last_error());
            assert_eq!(
                CryptVerifyCertificateSignatureEx(0, 1, 2, cert, 2, cert, 0, null_mut()),
                TRUE
            );
            assert_eq!(CryptFindCertificateKeyProvInfo(cert, 0, null()), TRUE);
            let provider = for_signing(cert).unwrap();
            let mut size = 0;
            assert_eq!(
                CryptExportPublicKeyInfo(provider.handle, 2, 1, null_mut(), &mut size),
                TRUE
            );
            let mut key = vec![0xa5; size as usize + 2];
            let unaligned = key.as_mut_ptr().add(1).cast();
            size -= 1;
            assert_eq!(
                CryptExportPublicKeyInfo(provider.handle, 2, 1, unaligned, &mut size),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert!(key.iter().all(|b| *b == 0xa5));
            assert_eq!(
                CryptExportPublicKeyInfo(provider.handle, 2, 1, unaligned, &mut size),
                TRUE
            );
            assert_eq!(key[0], 0xa5);
            assert_eq!(key.last(), Some(&0xa5));
            let value = 42i32;
            let mut data = [0u8; 1024];
            size = data.len() as u32;
            assert_eq!(
                CryptSignAndEncodeCertificate(
                    provider.handle,
                    2,
                    1,
                    asn1::X509_INTEGER as LPCSTR,
                    addr_of!(value).cast(),
                    addr_of!(alg).cast(),
                    null(),
                    data.as_mut_ptr(),
                    &mut size
                ),
                TRUE
            );
            assert_eq!(
                CryptVerifyCertificateSignature(0, 1, data.as_ptr(), size, unaligned),
                TRUE
            );
            data[size as usize - 1] ^= 1;
            assert_eq!(
                CryptVerifyCertificateSignature(0, 1, data.as_ptr(), size, unaligned),
                FALSE
            );
            assert_eq!(CertFreeCertificateContext(cert), TRUE);
        }
    }

    #[test]
    fn identifier_properties_are_owned_per_scope_and_have_set_new_semantics() {
        unsafe {
            let id = signing::blob(b"isolated identifier");
            let mut bytes = [7, 8, 9];
            let value = signing::blob(&bytes);
            let set = |flags, value| {
                CryptSetKeyIdentifierProperty(addr_of!(id).cast(), 11, flags, null(), null(), value)
            };
            assert_eq!(set(0x2000, addr_of!(value).cast()), TRUE);
            bytes.fill(0);
            assert_eq!(set(0x2000, addr_of!(value).cast()), FALSE);
            assert_eq!(crate::teb::last_error(), 0x8009_2005);
            assert_eq!(set(0x2020, addr_of!(value).cast()), TRUE);
            assert_eq!(set(0x30, null()), TRUE);
            {
                let state = STORE_STATE.lock().unwrap();
                let row = &state.key_ids[&(false, b"isolated identifier".to_vec())];
                assert!(matches!(row.get(&11),Some(KeyValue::Blob(b)) if b==&[7,8,9]));
            }
            assert_eq!(set(0, null()), TRUE);
            assert_eq!(set(0, null()), FALSE);
            assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
        }
    }
}
