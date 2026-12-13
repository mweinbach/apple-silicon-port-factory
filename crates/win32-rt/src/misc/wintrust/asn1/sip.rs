//! PE SIP indirect data. Based on Wine 12.0-rc2 include/mssip.h,
//! dlls/wintrust/tests/softpub.c (test_sip_create_indirect_data and the
//! SelfSignedFile32, SelfSignedFile64 and self_signed_3certs PE fixtures).
//! Copyright 2002 Patrik Stridvall, 2007,2010 Juan Lang, 2010 Andrey Turkin,
//! 2016 Mark Jansen. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! Only default, unkeyed PE file metadata is supported. No page hashes,
//! provider activation or trust decisions. Message storage is separate.

mod provider;
pub use provider::{
    CryptSIPPutSignedDataMsg, CryptSIPRemoveSignedDataMsg, CryptSIPVerifyIndirectData,
};

use super::super::{admin, Digest, OID_SHA1, OID_SHA256};
use super::{
    c_void, err, guest_io_accessible, write, Decoded, Guest, Output, Result, ACCESS_VIOLATION,
};
use crate::misc::crypt32::sip_with_image;
use crate::misc::mssip32::{SipIndirectData, SipSubjectInfo};
use std::mem::offset_of;

const _: () = {
    assert!(size_of::<SipSubjectInfo>() == 128);
    assert!(offset_of!(SipSubjectInfo, dw_int_version) == 44);
    assert!(offset_of!(SipSubjectInfo, h_prov) == 48);
    assert!(offset_of!(SipSubjectInfo, digest_algorithm) == 56);
    assert!(offset_of!(SipSubjectInfo, fdw_capi_settings) == 92);
    assert!(offset_of!(SipSubjectInfo, fdw_security_settings) == 96);
    assert!(offset_of!(SipSubjectInfo, dw_index) == 100);
    assert!(offset_of!(SipSubjectInfo, p_client_data) == 120);
    assert!(size_of::<SipIndirectData>() == 64);
    assert!(offset_of!(SipIndirectData, digest_algorithm) == 24);
    assert!(offset_of!(SipIndirectData, digest) == 48);
};

pub(in crate::misc::wintrust) const PE_IMAGE_OID: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 15];
// All five SHA-1 and SHA-256 indirect records in the PE fixtures above
// encode a present empty BIT STRING and an explicit empty file link.
pub(in crate::misc::wintrust) const PE_IMAGE_DATA: &[u8] =
    &[0x30, 9, 3, 1, 0, 0xa0, 4, 0xa2, 2, 0x80, 0];

unsafe fn algorithm(info: Guest) -> Result<(Digest, &'static [u8])> {
    if info.dword(0)? as usize != size_of::<SipSubjectInfo>()
        || !guest_io_accessible(info.0 as usize, size_of::<SipSubjectInfo>(), false)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // sip_with_image checks the PE subject GUID, reserved DWORDs, flags,
    // encoding, union choice, and the local file handle or file name.
    if info.dword(44)? != 0
        || !info.pointer(48)?.0.is_null()
        || info.dword(92)? != 0
        || info.dword(96)? != 0
        || info.dword(100)? != 0
        || !info.pointer(120)?.0.is_null()
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let name = info.pointer(56)?;
    if name.0.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    match info.dword(64)? {
        0 => (),
        2 if info.pointer(72)?.field::<2>(0)? == [5, 0] => (),
        _ => return Err(admin::NTE_BAD_ALGID),
    }
    match name.string::<1>()?.as_slice() {
        b"1.3.14.3.2.26" => Ok((Digest::Sha1, OID_SHA1)),
        b"2.16.840.1.101.3.4.2.1" => Ok((Digest::Sha256, OID_SHA256)),
        _ => Err(admin::NTE_BAD_ALGID),
    }
}

unsafe fn indirect(
    info: Guest,
    output: Output,
    load: impl FnOnce(Digest, &mut [u8]) -> Result<()>,
) -> Result<()> {
    let (algorithm, oid) = algorithm(info)?;
    // Use the same packed, self-contained layout as SpcIndirectDataContent
    // decoding. Only references to the caller's final buffer are published.
    let mut record = Decoded {
        base: output.dst as usize,
        capacity: usize::MAX,
        ..Default::default()
    };
    record.grow(size_of::<SipIndirectData>())?;
    record.oid(0, PE_IMAGE_OID)?;
    record.align()?;
    record.blob(8, PE_IMAGE_DATA, 0xff)?;
    record.oid(24, oid)?;
    record.align()?;
    record.blob(32, &[5, 0], 0xff)?;
    let start = record.required;
    record.dword(48, algorithm.len() as u32);
    record
        .tail(56, algorithm.len())?
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    record.align()?;
    if output.dst.is_null() || output.capacity < record.required {
        load(algorithm, &mut [])?;
        write(output.size.cast(), &(record.required as u32).to_le_bytes())?;
        return if output.dst.is_null() {
            Ok(())
        } else {
            Err(err::ERROR_INSUFFICIENT_BUFFER)
        };
    }
    if !guest_io_accessible(output.dst as usize, record.required, true) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    load(algorithm, &mut record.bytes[start..start + algorithm.len()])?;
    // The Windows test_sip_create_indirect_data preserves larger input sizes.
    write(output.dst, &record.bytes)
}

pub unsafe extern "win64" fn CryptSIPCreateIndirectData(
    info: *const c_void,
    size: *mut u32,
    data: *mut c_void,
) -> i32 {
    let result = Output::new(data.cast(), size).and_then(|output| {
        indirect(Guest(info.cast()), output, |algorithm, dst| {
            sip_with_image(info, |source, length| {
                admin::read_pe_digest(source, length, algorithm, dst)
            })
        })
    });
    match result {
        Ok(()) => 1,
        Err(error) => {
            crate::teb::set_last_error(if error == ACCESS_VIOLATION {
                err::ERROR_INVALID_PARAMETER
            } else {
                error
            });
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    // Complete SpcIndirectDataContent values from the Wine PE32 and
    // SHA-256 softpub fixtures. No certificate or signature is required.
    const SHA1: &[u8] = &[
        0x30, 0x3c, 0x30, 0x17, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01,
        0x0f, 0x30, 0x09, 0x03, 0x01, 0x00, 0xa0, 0x04, 0xa2, 0x02, 0x80, 0x00, 0x30, 0x21, 0x30,
        0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14, 0xa0, 0x95, 0xde,
        0xbd, 0x1a, 0xb7, 0x86, 0xaf, 0x50, 0x63, 0xd8, 0x8f, 0x90, 0xd5, 0x49, 0x96, 0x4e, 0x44,
        0xf0, 0x71,
    ];
    const SHA256: &[u8] = &[
        0x30, 0x4c, 0x30, 0x17, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01,
        0x0f, 0x30, 0x09, 0x03, 0x01, 0x00, 0xa0, 0x04, 0xa2, 0x02, 0x80, 0x00, 0x30, 0x31, 0x30,
        0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04,
        0x20, 0xdd, 0x8b, 0xd7, 0x29, 0x3b, 0xae, 0x16, 0xec, 0xbb, 0x81, 0x80, 0x55, 0x15, 0xd8,
        0x87, 0xa5, 0x3e, 0xeb, 0x0b, 0x74, 0x59, 0xb6, 0x56, 0xf1, 0x0b, 0x2e, 0xe1, 0xb4, 0x42,
        0x4d, 0x8b, 0x18,
    ];

    fn subject(oid: &[u8]) -> [u8; 129] {
        let mut info = [0; 129];
        info[1..5].copy_from_slice(&128u32.to_le_bytes());
        info[57..65].copy_from_slice(&(oid.as_ptr() as usize).to_le_bytes());
        info
    }

    #[test]
    fn registered_pe_subject_requires_an_explicit_unkeyed_algorithm() {
        type Create = unsafe extern "win64" fn(*const c_void, *mut u32, *mut c_void) -> i32;
        let _: Create = CryptSIPCreateIndirectData;
        let ptr = crate::lookup("wintrust.dll", "CryptSIPCreateIndirectData").unwrap();
        let create: Create = unsafe { std::mem::transmute(ptr) };
        let mut n = 0x1234;
        unsafe {
            assert_eq!(create(null(), null_mut(), null_mut()), 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let bad = subject(b"1.2.3\0");
            assert_eq!(create(bad.as_ptr().add(1).cast(), &mut n, null_mut()), 0);
            assert_eq!(last_error(), admin::NTE_BAD_ALGID);
            let original = subject(b"1.3.14.3.2.26\0");
            let unknown = [0u8; 17];
            for (field, error) in [
                (0, err::ERROR_INVALID_PARAMETER),
                (44, err::ERROR_NOT_SUPPORTED),
                (48, err::ERROR_NOT_SUPPORTED),
                (64, admin::NTE_BAD_ALGID),
                (80, err::ERROR_NOT_SUPPORTED),
                (92, err::ERROR_NOT_SUPPORTED),
                (96, err::ERROR_NOT_SUPPORTED),
                (100, err::ERROR_NOT_SUPPORTED),
                (104, err::ERROR_NOT_SUPPORTED),
                (120, err::ERROR_NOT_SUPPORTED),
            ] {
                let mut info = original;
                info[1 + field] = 1;
                assert_eq!(create(info.as_ptr().add(1).cast(), &mut n, null_mut()), 0);
                assert_eq!(last_error(), error, "offset {field}");
            }
            let mut info = original;
            info[9..17].copy_from_slice(&(unknown.as_ptr().add(1) as usize).to_le_bytes());
            assert_eq!(create(info.as_ptr().add(1).cast(), &mut n, null_mut()), 0);
            assert_eq!(last_error(), 0x800b_0003); // TRUST_E_SUBJECT_FORM_UNKNOWN
        }
        assert_eq!(n, 0x1234);
    }

    #[test]
    fn packed_indirect_data_round_trips_the_wine_pe_records() {
        for (oid, digest, expected) in [
            (b"1.3.14.3.2.26\0".as_slice(), Digest::Sha1, SHA1),
            (b"2.16.840.1.101.3.4.2.1\0", Digest::Sha256, SHA256),
        ] {
            let mut info = subject(oid);
            let params = [5u8, 0];
            if digest == Digest::Sha256 {
                info[65..69].copy_from_slice(&2u32.to_le_bytes());
                info[73..81].copy_from_slice(&(params.as_ptr() as usize).to_le_bytes());
            }
            let mut bytes = [0xa5; 258];
            let mut count = [0xcc; 6];
            unsafe {
                let size = count.as_mut_ptr().add(1).cast::<u32>();
                let data = bytes.as_mut_ptr().add(1);
                let source = Guest(info.as_ptr().add(1));
                indirect(
                    source,
                    Output::new(null_mut(), size).unwrap(),
                    |alg, dst| {
                        assert_eq!(alg, digest);
                        assert!(dst.is_empty());
                        Ok(())
                    },
                )
                .unwrap();
                let need = size.read_unaligned();
                assert!(need > 64 && need < 256);
                size.write_unaligned(need - 1);
                assert_eq!(
                    indirect(source, Output::new(data, size).unwrap(), |_, dst| {
                        assert!(dst.is_empty());
                        Ok(())
                    }),
                    Err(err::ERROR_INSUFFICIENT_BUFFER)
                );
                assert_eq!(size.read_unaligned(), need);
                assert_eq!(
                    indirect(source, Output::new(data, size).unwrap(), |_, _| Err(11)),
                    Err(11)
                );
                assert_eq!(bytes, [0xa5; 258]);
                size.write_unaligned(256);
                indirect(source, Output::new(data, size).unwrap(), |alg, dst| {
                    assert_eq!(alg, digest);
                    dst.copy_from_slice(&expected[expected.len() - alg.len()..]);
                    Ok(())
                })
                .unwrap();
                assert_eq!(size.read_unaligned(), 256);
                assert_eq!((count[0], count[5], bytes[0]), (0xcc, 0xcc, 0xa5));
                assert!(bytes[1 + need as usize..].iter().all(|&x| x == 0xa5));
                for offset in [0, 16, 24, 40, 56] {
                    let field = data.add(offset).cast::<usize>().read_unaligned();
                    assert!((64..need as usize).contains(&(field - data as usize)));
                }
                let mut encoded = [0u8; 128];
                let mut len = encoded.len() as u32;
                assert_eq!(
                    super::super::WVTAsn1SpcIndirectDataContentEncode(
                        1,
                        null(),
                        data.cast(),
                        encoded.as_mut_ptr(),
                        &mut len
                    ),
                    1
                );
                assert_eq!(&encoded[..len as usize], expected);
            }
        }
    }
}
