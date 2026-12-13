//! Chain construction, annotations and final policy. Step indices and
//! confidence/error mapping adapted from Wine 12.0-rc2 dlls/wintrust/softpub.c
//! (Copyright 2007 Juan Lang, 2016 Mark Jansen, LGPL-2.1-or-later).
//! The callback ABI uses the Windows SDK array of pointers to signer info.

use super::super::{map_wintrust_revocation_flags, WtdGenericChainPolicySignerInfo};
use super::*;

mod request;
pub(super) use request::Binding;
use request::Request;

const BASE: usize = 1;
const AUTHENTICODE: usize = 2;
const SSL: usize = 4;

struct Element {
    address: Guest,
    certificate: Guest,
    status: u32,
    info: u32,
}

unsafe fn elements(chain: Guest) -> Result<(u32, Vec<Element>)> {
    if chain.u32(0)? < (offset_of!(CertChainContext, rgp_chain) + 8) as u32
        || chain.u32(offset_of!(CertChainContext, c_chain))? != 1
    {
        return Err(CHAINING);
    }
    let simple = chain
        .pointer(offset_of!(CertChainContext, rgp_chain))?
        .pointer(0)?;
    if simple.u32(0)? < (offset_of!(CertSimpleChain, rgp_element) + 8) as u32 {
        return Err(INVALID);
    }
    let count = simple.u32(offset_of!(CertSimpleChain, c_element))? as usize;
    if !(1..=MAX_CMS_CERTS).contains(&count) {
        return Err(CHAINING);
    }
    let mut status = chain.u32(offset_of!(CertChainContext, trust_status))?
        | simple.u32(offset_of!(CertSimpleChain, trust_status))?;
    let array = simple.pointer(offset_of!(CertSimpleChain, rgp_element))?;
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let element = array.pointer(i * 8)?;
        if element.u32(0)? < (offset_of!(CertChainElement, trust_status) + 8) as u32 {
            return Err(INVALID);
        }
        let flags = element.u32(offset_of!(CertChainElement, trust_status))?;
        status |= flags;
        items.push(Element {
            address: element,
            certificate: element.pointer(offset_of!(CertChainElement, p_cert_context))?,
            status: flags,
            info: element.u32(offset_of!(CertChainElement, trust_status) + 4)?,
        });
    }
    Ok((status, items))
}

fn trust_error(flags: u32) -> u32 {
    // Do not map unknown trust bits to success.
    [
        (0x0000_0008, 0x8009_6004), // TRUST_E_CERT_SIGNATURE
        (0x0000_0020, 0x800b_0109), // CERT_E_UNTRUSTEDROOT
        (0x0000_0001, 0x800b_0101), // CERT_E_EXPIRED
        (0x0000_0002, 0x800b_0102), // CERT_E_VALIDITYPERIODNESTING
        (0x0000_0004, 0x800b_010c), // CERT_E_REVOKED
        (0x0100_0040, 0x800b_010e), // CERT_E_REVOCATION_FAILURE
        (0x0000_0010, 0x800b_0110), // CERT_E_WRONG_USAGE
        (0x0001_0080, CHAINING),
        (0x0800_0100, 0x800b_0105), // CERT_E_CRITICAL
        (0x0200_0200, 0x800b_0113), // CERT_E_INVALID_POLICY
        (0x0000_0400, 0x8009_6019), // TRUST_E_BASIC_CONSTRAINTS
        (0x0000_f800, 0x800b_0114), // CERT_E_INVALID_NAME
        (0x0400_0000, 0x800b_0111), // TRUST_E_EXPLICIT_DISTRUST
    ]
    .into_iter()
    .find_map(|(mask, error)| (flags & mask != 0).then_some(error))
    .unwrap_or(if flags == 0 { 0 } else { 0x8009_6001 })
}

fn confidence(status: u32) -> u32 {
    u32::from(status & 8 == 0) * 0x1000_0000
        | u32::from(status & 1 == 0) * 0x0100_0000
        | u32::from(status & 2 == 0) * 0x0010_0000
}

pub(in crate::misc::wintrust) unsafe fn saved_chain(
    chain: Guest,
    leaf_der: &[u8],
    result: u32,
    custom: bool,
) -> Result<Box<[CryptProviderCert]>> {
    let (status, items) = elements(chain)?;
    if cert_der(items[0].certificate)? != leaf_der {
        return Err(BAD_DIGEST);
    }
    // A caller's custom decision is not evidence of a trusted system root.
    let trusted = status == 0 && result == 0 && !custom && verify_policy(chain, BASE, None).is_ok();
    let mut certs = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let self_signed = item.info & 8 != 0;
        certs.push(CryptProviderCert {
            cb_struct: CERT_SIZE as u32,
            p_cert: item.certificate.ptr().cast(),
            f_commercial: 0,
            f_trusted_root: i32::from(trusted && self_signed && index + 1 == items.len()),
            f_self_signed: i32::from(self_signed),
            f_test_cert: 0,
            dw_revoked_reason: 0,
            dw_confidence: confidence(item.status),
            dw_error: trust_error(item.status),
            p_trust_list_context: null_mut(),
            f_trust_list_signer_cert: 0,
            p_ctl_context: null_mut(),
            dw_ctl_error: 0,
            f_is_cyclic: i32::from(item.status & 0x80 != 0),
            p_chain_element: item.address.ptr().cast(),
        });
    }
    Ok(certs.into_boxed_slice())
}

unsafe fn annotate(data: Guest, index: usize) -> Result<()> {
    provider(data)?;
    let current = signer(data, index)?;
    let chain = current.pointer(CHAIN)?;
    let (status, items) = elements(chain)?;
    let certs = current.pointer(CERTS)?;
    if current.u32(CERTS - 4)? as usize != items.len() {
        return Err(INVALID);
    }
    certs.span(items.len() * CERT_SIZE, true)?;
    let binding = storage::binding(data, certs, chain);
    if let Some(evidence) = &binding {
        evidence.check(data, index, status, &items)?;
    }
    let trusted = status == 0 && binding.is_some() && verify_policy(chain, BASE, None).is_ok();
    // Validate all records before changing even the first confidence field.
    for (i, item) in items.iter().enumerate() {
        let record = certs.add(i * CERT_SIZE)?;
        if record.u32(0)? as usize != CERT_SIZE || item.certificate.0 == 0 {
            return Err(INVALID);
        }
        let certificate = record.pointer(offset_of!(CryptProviderCert, p_cert))?;
        if certificate != item.certificate && cert_der(certificate)? != cert_der(item.certificate)?
        {
            return Err(BAD_DIGEST);
        }
    }
    for (i, item) in items.iter().enumerate() {
        let record = certs.add(i * CERT_SIZE)?;
        record.put_u32(
            offset_of!(CryptProviderCert, dw_confidence),
            if binding.is_some() {
                confidence(item.status)
            } else {
                0
            },
        )?;
        record.put_u32(
            offset_of!(CryptProviderCert, f_trusted_root),
            u32::from(trusted && i + 1 == items.len()),
        )?;
        record.put_u32(
            offset_of!(CryptProviderCert, f_self_signed),
            u32::from(item.info & 8 != 0),
        )?;
        record.put_u32(
            offset_of!(CryptProviderCert, f_is_cyclic),
            u32::from(item.status & 0x80 != 0),
        )?;
    }
    Ok(())
}

pub unsafe extern "win64" fn SoftpubCheckCert(
    data: *mut c_void,
    index: u32,
    counter: i32,
    _counter_index: u32,
) -> i32 {
    if counter != 0 {
        return boolean(Err(err::ERROR_NOT_SUPPORTED));
    }
    boolean(annotate(Guest::new(data), index as usize))
}

unsafe fn chain_flags(data: Guest, wtd: Guest, generic: bool) -> Result<u32> {
    let provider_flags = data.u32(offset_of!(CryptProviderData, dw_prov_flags))?;
    let flags = if wtd.u32(0)? >= 76 { wtd.u32(72)? } else { 0 };
    let mut result = map_wintrust_revocation_flags(wtd.u32(28)?, flags);
    // CPD_REVOCATION_CHECK_* is shifted by twelve bits from the equivalent
    // WTD_REVOCATION_CHECK_* set. Never discard an explicit revocation scope.
    result |= map_wintrust_revocation_flags(0, (provider_flags >> 12) & 0xe0);
    if data
        .pointer(offset_of!(CryptProviderData, p_request_usage))?
        .0
        != 0
        || (wtd.u32(0)? >= 88 && wtd.pointer(80)?.0 != 0)
        || (data.u32(0)? as usize >= PROVIDER_SIZE + 16 && data.pointer(PROVIDER_SIZE + 8)?.0 != 0)
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if generic {
        let policy = wtd.pointer(8)?;
        if policy.0 != 0 {
            if policy.u32(0)? != 40 {
                return Err(INVALID);
            }
            if policy.pointer(16)?.0 != 0 {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            let create = policy.pointer(8)?;
            if create.0 != 0 {
                if create.u32(0)? != 40 || create.pointer(32)?.0 != 0 {
                    return Err(INVALID);
                }
                if create.pointer(8)?.0 != 0 || create.pointer(16)?.0 != 0 {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                let extra = create.u32(24)?;
                if extra & !0xf000_0004 != 0 {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                result |= extra;
            }
        }
    }
    Ok(result)
}

struct Store(*mut c_void);

impl Drop for Store {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                crypt32::CertCloseStore(self.0, 0);
            }
        }
    }
}

unsafe fn additional_stores(stores: &[Guest]) -> Result<Store> {
    if stores.is_empty() {
        return Ok(Store(null_mut()));
    }
    let result = Store(crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, null()));
    if result.0.is_null() {
        return Err(err::ERROR_OUTOFMEMORY);
    }
    for store in stores {
        let mut size = 0;
        if crypt32::CertGetStoreProperty(store.ptr(), 14, null_mut(), &mut size) == 0 {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        crypt32::copy_store_certs_with_properties(store.ptr(), result.0);
    }
    Ok(result)
}

unsafe fn build_one(data: Guest, index: usize, policy: usize) -> Result<()> {
    let current = signer(data, index)?;
    if current.u32(CERTS - 4)? != 1
        || current.pointer(CHAIN)?.0 != 0
        || current.u32(offset_of!(CryptProviderSgnr, cs_counter_signers))? != 0
    {
        return Err(CHAINING);
    }
    let certificates = current.pointer(CERTS)?;
    if !owned(data, certificates, Allocation::Certificates, CERT_SIZE) {
        return Err(INVALID);
    }
    current.span(SIGNER_SIZE, true)?;
    let request = Request::read(data, index, policy)?;
    let store = additional_stores(&request.stores)?;
    let leaf = request.leaf;
    let der = cert_der(leaf)?;
    let time = request
        .verify_time
        .as_ref()
        .map_or(null(), |time| std::ptr::from_ref(time).cast());
    let mut raw = null_mut();
    if crypt32::CertGetCertificateChain(
        null_mut(),
        leaf.ptr(),
        time,
        store.0,
        null(),
        request.flags,
        null_mut(),
        &mut raw,
    ) == 0
        || raw.is_null()
    {
        return Err(CHAINING);
    }
    let chain = Guest::new(raw);
    let new = (|| -> Result<(Guest, Binding)> {
        let (errors, items) = elements(chain)?;
        if cert_der(items[0].certificate)? != der {
            return Err(BAD_DIGEST);
        }
        let binding = Binding::capture(request, errors, &items)?;
        let mut records = vec![0; items.len() * CERT_SIZE];
        for (i, item) in items.iter().enumerate() {
            let record = &mut records[i * CERT_SIZE..][..CERT_SIZE];
            let cert = if i == 0 { leaf } else { item.certificate };
            record[0..4].copy_from_slice(&(CERT_SIZE as u32).to_le_bytes());
            record[8..16].copy_from_slice(&cert.0.to_le_bytes());
            record[80..88].copy_from_slice(&item.address.0.to_le_bytes());
            let error = if i + 1 == items.len() {
                errors
            } else {
                item.status
            };
            record[40..44].copy_from_slice(&trust_error(error).to_le_bytes());
        }
        let array = storage::replace(
            data,
            current,
            CERTS - 4,
            CERTS,
            Allocation::Certificates,
            CERT_SIZE,
            &records,
        )?;
        Ok((array, binding))
    })();
    let (array, binding) = match new {
        Ok(array) => array,
        Err(error) => {
            crypt32::CertFreeCertificateChain(raw);
            return Err(error);
        }
    };
    attach(data, array, Reference::Chain(chain, Arc::new(binding)))?;
    current.put_ptr(CHAIN, chain)?;
    annotate(data, index)?;
    // The built-in certificate check has just run. A custom callback may
    // reject the result, but cannot replace the final policy verification.
    let functions = data.pointer(offset_of!(CryptProviderData, ps_pfns))?;
    if functions.0 != 0 {
        if functions.u32(0)? != 128 {
            return Err(INVALID);
        }
        let callback = functions.pointer(96)?.0;
        if callback != 0
            && callback != SoftpubCheckCert as *const () as usize
            && Some(callback)
                != crate::lookup("wintrust.dll", "SoftpubCheckCert").map(|p| p as usize)
        {
            request::check_callback(Guest(callback))?;
            if crate::call_guest8(callback, data.0 as u64, index as u64, 0, 0, 0, 0, 0, 0) as i32
                == 0
            {
                return Err(CHAINING);
            }
        }
    }
    Ok(())
}

unsafe fn build(data: Guest, policy: usize) -> Result<()> {
    previous_errors(data, CERTIFICATE)?;
    let count = data.u32(SIGNERS - 8)? as usize;
    if count == 0 {
        return Err(NO_SIGNATURE);
    }
    if count > MAX_CMS_SIGNERS
        || !owned(
            data,
            data.pointer(SIGNERS)?,
            Allocation::Signers,
            count * SIGNER_SIZE,
        )
    {
        return Err(INVALID);
    }
    for i in 0..count {
        build_one(data, i, policy)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn WintrustCertificateTrust(data: *mut c_void) -> i32 {
    stage(data, CERTIFICATE, |data| build(data, AUTHENTICODE))
}

pub unsafe extern "win64" fn GenericChainCertificateTrust(data: *mut c_void) -> i32 {
    stage(data, CERTIFICATE, |data| build(data, BASE))
}

pub unsafe extern "win64" fn HTTPSCertificateTrust(data: *mut c_void) -> i32 {
    stage(data, CERTIFICATE, |data| build(data, SSL))
}

#[derive(PartialEq, Eq)]
struct SslPolicy {
    role: u32,
    name: Vec<u16>,
}

unsafe fn ssl_policy(wtd: Guest) -> Result<SslPolicy> {
    let info = wtd.pointer(8)?;
    if info.u32(0)? < 24 || !matches!(info.u32(4)?, 1 | 2) {
        return Err(INVALID);
    }
    if info.u32(8)? != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let role = info.u32(4)?;
    let name = info.pointer(16)?;
    let text = if name.0 == 0 {
        String::new()
    } else {
        name.wide()?
    };
    if role == 2 && text.is_empty() {
        return Err(0x800b_010f);
    } // CERT_E_CN_NO_MATCH
    Ok(SslPolicy {
        role,
        name: text.encode_utf16().chain([0]).collect(),
    })
}

unsafe fn verify_policy(chain: Guest, policy: usize, ssl: Option<&SslPolicy>) -> Result<()> {
    let mut params = [0u64; 2]; // CERT_CHAIN_POLICY_PARA
    params[0] = 16;
    let mut extra = [0u64; 3]; // SSL_EXTRA_CERT_CHAIN_POLICY_PARA
    if let Some(ssl) = ssl {
        extra[0] = 24 | ((ssl.role as u64) << 32);
        extra[2] = ssl.name.as_ptr() as u64;
        params[1] = extra.as_ptr() as u64;
    }
    let mut status = [24u32, CHAINING, u32::MAX, u32::MAX, 0, 0];
    if crypt32::CertVerifyCertificateChainPolicy(
        policy as *const u8,
        chain.ptr(),
        params.as_ptr().cast(),
        status.as_mut_ptr().cast(),
    ) == 0
    {
        return Err(CHAINING);
    }
    if status[1] != 0 {
        return Err(status[1]);
    }
    Ok(())
}

unsafe fn validate_final(data: Guest, policy: usize) -> Result<(Guest, Guest, Arc<Binding>)> {
    previous_errors(data, POLICY)?;
    let count = data.u32(SIGNERS - 8)? as usize;
    if count == 0 {
        return Err(NO_SIGNATURE);
    }
    if count != 1 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let current = signer(data, 0)?;
    let chain = current.pointer(CHAIN)?;
    let certs = current.pointer(CERTS)?;
    let binding = storage::binding(data, certs, chain).ok_or(CHAINING)?;
    if binding.request.policy != policy {
        return Err(NO_PROVIDER);
    }
    let signer_error = current.u32(offset_of!(CryptProviderSgnr, dw_error))?;
    if signer_error != 0 {
        return Err(signer_error);
    }
    let (status, items) = elements(chain)?;
    binding.check(data, 0, status, &items)?;
    if items.len() != current.u32(CERTS - 4)? as usize {
        return Err(BAD_DIGEST);
    }
    for (i, item) in items.iter().enumerate() {
        let record = certs.add(i * CERT_SIZE)?;
        if record.u32(0)? as usize != CERT_SIZE
            || cert_der(record.pointer(offset_of!(CryptProviderCert, p_cert))?)?
                != cert_der(item.certificate)?
        {
            return Err(BAD_DIGEST);
        }
        let error = record.u32(offset_of!(CryptProviderCert, dw_error))?;
        if error != 0 {
            return Err(error);
        }
    }
    if binding.request.choice != WTD_CHOICE_CERT {
        messages::valid_signature(data)?;
    }
    if status != 0 {
        return Err(trust_error(status));
    }
    verify_policy(chain, policy, binding.request.ssl.as_ref())?;

    // Re-evaluate current time, store properties and revocation with the
    // original certificate. A previously valid chain may have expired
    // since the certificate step or an application callback.
    let request = &binding.request;
    let store = additional_stores(&request.stores)?;
    let time = request
        .verify_time
        .as_ref()
        .map_or(null(), |ft| std::ptr::from_ref(ft).cast());
    let mut fresh = null_mut();
    if crypt32::CertGetCertificateChain(
        null_mut(),
        request.leaf.ptr(),
        time,
        store.0,
        null(),
        request.flags,
        null_mut(),
        &mut fresh,
    ) == 0
        || fresh.is_null()
    {
        return Err(CHAINING);
    }
    let verify = (|| -> Result<()> {
        let (status, items) = elements(Guest::new(fresh))?;
        if status != 0 {
            return Err(trust_error(status));
        }
        if cert_der(items[0].certificate)? != cert_der(request.leaf)? {
            return Err(BAD_DIGEST);
        }
        verify_policy(Guest::new(fresh), policy, request.ssl.as_ref())
    })();
    crypt32::CertFreeCertificateChain(fresh);
    verify?;
    Ok((current, chain, binding))
}

unsafe fn final_policy(data: Guest, policy: usize) -> Result<()> {
    let (signer, chain, binding) = validate_final(data, policy)?;
    if let Some((entry, argument)) = binding.request.callback {
        let record = WtdGenericChainPolicySignerInfo {
            cb_size: size_of::<WtdGenericChainPolicySignerInfo>() as u32,
            _pad0: 0,
            p_chain_context: chain.ptr(),
            dw_signer_type: signer.u32(offset_of!(CryptProviderSgnr, dw_signer_type))?,
            _pad1: 0,
            p_msg_signer_info: signer
                .pointer(offset_of!(CryptProviderSgnr, ps_signer))?
                .ptr(),
            dw_error: 0,
            c_counter_signer: 0,
            rgp_counter_signer: null(),
        };
        let signers = [std::ptr::from_ref(&record)];
        request::check_callback(entry)?;
        let result = crate::call_guest8(
            entry.0,
            data.0 as u64,
            POLICY as u64,
            data.u32(offset_of!(CryptProviderData, dw_reg_policy_settings))? as u64,
            1,
            signers.as_ptr() as u64,
            argument.0 as u64,
            0,
            0,
        ) as u32;
        if result != 0 {
            return Err(result);
        }
        let (_, _, after) = validate_final(data, policy)?;
        if !Arc::ptr_eq(&binding, &after) {
            return Err(BAD_DIGEST);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn SoftpubAuthenticode(data: *mut c_void) -> i32 {
    stage(data, POLICY, |data| final_policy(data, AUTHENTICODE))
}

pub unsafe extern "win64" fn GenericChainFinalProv(data: *mut c_void) -> i32 {
    stage(data, POLICY, |data| final_policy(data, BASE))
}

pub unsafe extern "win64" fn HTTPSFinalProv(data: *mut c_void) -> i32 {
    stage(data, POLICY, |data| final_policy(data, SSL))
}

pub unsafe extern "win64" fn DriverFinalPolicy(data: *mut c_void) -> i32 {
    stage(data, POLICY, |data| {
        previous_errors(data, POLICY)?;
        if data.u32(SIGNERS - 8)? == 0 {
            return Err(NO_SIGNATURE);
        }
        // An Authenticode result never establishes WHQL driver policy.
        log::warn!("DriverFinalPolicy: no WHQL provider, rejecting driver trust");
        Err(NO_PROVIDER)
    })
}
