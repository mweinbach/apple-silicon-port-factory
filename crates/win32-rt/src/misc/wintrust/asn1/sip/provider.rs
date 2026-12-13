//! PE SIP message storage and digest verification. WIN_CERTIFICATE layout and
//! handle precedence adapted from Wine 12.0-rc2 dlls/wintrust/{crypt.c,
//! tests/crypt.c}, Copyright 2000-2002 Stuart Caie, 2002 Patrik Stridvall,
//! 2003 Greg Turner, 2004 Francois Gouget, 2006 James Hawkins, 2007 Paul
//! Vriens, 2008 Hans Leidekker for CodeWeavers and 2008 Juan Lang.
//! LGPL-2.1-or-later. Caller contracts follow mssip.h. Storing a message
//! never verifies it. Digest verification never establishes a signer.

use super::{admin, algorithm, sip_with_image, Digest, Guest as Input, PE_IMAGE_DATA};
use crate::kernel32::file;
use crate::misc::imagehlp;
use crate::misc::wintrust::guest::{boolean, Guest, Result, INVALID};
use crate::misc::wintrust::{
    catalog_file_attributes, catalog_guest_path, TRUST_E_BAD_DIGEST, TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use crate::teb::last_error;
use crate::types::{err, HANDLE};
use std::ffi::c_void;

const PE: [u8; 16] = [
    0xb8, 0xaa, 0x89, 0xc6, 0x78, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
];
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const BAD_FORMAT: u32 = 11;
const UNKNOWN: u32 = TRUST_E_SUBJECT_FORM_UNKNOWN as u32;
const BAD_DIGEST: u32 = TRUST_E_BAD_DIGEST as u32;

unsafe fn subject(info: Guest) -> Result<()> {
    if info.u32(0)? != 128 || info.u32(40)? != 0 || info.u32(88)? != 0 {
        return Err(INVALID);
    }
    info.span(128, false)?;
    if info.pointer(8)?.read::<16>(0)? != PE {
        return Err(UNKNOWN);
    }
    if info.u32(44)? != 0
        || info.pointer(48)?.0 != 0
        || info.u32(80)? != 0
        || info.u32(84)? & !0x10001 != 0
        || info.u32(92)? != 0
        || info.u32(96)? != 0
        || info.u32(100)? != 0
        || info.u32(104)? != 0
        || info.pointer(120)?.0 != 0
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

unsafe fn verify(
    info: Guest,
    data: Guest,
    mut compute: impl FnMut(Digest, &mut [u8]) -> Result<()>,
) -> Result<()> {
    subject(info)?;
    data.span(64, false)?;
    let (hash, _) = algorithm(Input(info.ptr().cast())).map_err(|e| {
        if e == super::ACCESS_VIOLATION {
            INVALID
        } else {
            e
        }
    })?;
    if data.pointer(0)?.ascii(128)? != "1.3.6.1.4.1.311.2.1.15" {
        return Err(UNKNOWN);
    }
    // Match the exact default PE metadata implemented by CreateIndirectData.
    // In particular, page hash, link and include/exclude variants must not
    // silently receive the digest for the default policy.
    if data.u32(8)? as usize != PE_IMAGE_DATA.len()
        || data.pointer(16)?.read::<11>(0)? != PE_IMAGE_DATA
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if data.pointer(24)?.ascii(128)? != info.pointer(56)?.ascii(128)? {
        return Err(admin::NTE_BAD_ALGID);
    }
    match data.u32(32)? {
        0 => {}
        2 if data.pointer(40)?.read::<2>(0)? == [5, 0] => {}
        _ => return Err(admin::NTE_BAD_ALGID),
    }
    if data.u32(48)? as usize != hash.len() {
        return Err(BAD_DIGEST);
    }
    let claimed = data.pointer(56)?.bytes(hash.len(), 64)?;
    let mut digest = vec![0; hash.len()];
    compute(hash, &mut digest)?;
    if digest == claimed {
        Ok(())
    } else {
        Err(BAD_DIGEST)
    }
}

pub unsafe extern "win64" fn CryptSIPVerifyIndirectData(
    info: *const c_void,
    data: *const c_void,
) -> i32 {
    boolean(verify(Guest::new(info), Guest::new(data), |hash, dst| {
        sip_with_image(info, |source, len| {
            admin::read_pe_digest(source, len, hash, dst)
        })
    }))
}

unsafe fn edit(info: Guest, update: impl FnOnce(HANDLE) -> Result<()>) -> Result<()> {
    subject(info)?;
    let handle = info.pointer(16)?;
    let open = matches!(handle.0, 0 | usize::MAX);
    let handle = if open {
        let name = info.pointer(24)?;
        if name.0 == 0 {
            return Err(err::ERROR_PATH_NOT_FOUND);
        }
        file::create_file(&catalog_guest_path(&name.wide()?)?, 0xc000_0000, 3, 0)?
    } else {
        handle.ptr()
    };
    let result = catalog_file_attributes(handle).and_then(|()| update(handle));
    if open {
        crate::handles::close(handle);
    }
    result
}

fn certificate(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.is_empty() {
        return Err(INVALID);
    }
    // WinTrust includes one through four padding bytes in dwLength.
    // ImageHlp separately aligns the table itself on an 8-byte boundary.
    let len = bytes.len().checked_add(12).ok_or(INVALID)? & !3;
    if len - 8 > MAX_MESSAGE {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut record = vec![0; len];
    record[..4].copy_from_slice(&(len as u32).to_le_bytes());
    record[4..8].copy_from_slice(&[0, 2, 2, 0]);
    record[8..8 + bytes.len()].copy_from_slice(bytes);
    Ok(record)
}

pub unsafe extern "win64" fn CryptSIPPutSignedDataMsg(
    info: *const c_void,
    encoding: u32,
    index: *mut u32,
    size: u32,
    message: *const u8,
) -> i32 {
    boolean((|| {
        let index = Guest::new(index);
        index.span(4, true)?;
        if !matches!(encoding, 1 | 0x10000 | 0x10001) || size == 0 || message.is_null() {
            return Err(INVALID);
        }
        let data = Guest::new(message).bytes(size as usize, MAX_MESSAGE)?;
        let cert = certificate(&data)?;
        edit(Guest::new(info), |handle| {
            let mut result = 0;
            if imagehlp::ImageAddCertificate(handle, cert.as_ptr(), &mut result) == 0 {
                return Err(last_error());
            }
            index.put_u32(0, result)
        })
    })())
}

pub unsafe extern "win64" fn CryptSIPRemoveSignedDataMsg(info: *const c_void, index: u32) -> i32 {
    // mssip.h reserves dwIndex. Do not remove an unrelated certificate
    // type or rewrite a table outside ImageHlp's checked file transaction.
    if index != 0 {
        return boolean(Err(INVALID));
    }
    boolean(edit(Guest::new(info), |handle| {
        let mut header = [0; 8];
        if imagehlp::ImageGetCertificateHeader(handle, 0, header.as_mut_ptr()) == 0 {
            return Err(last_error());
        }
        if header[4..8] != [0, 2, 2, 0] {
            return Err(BAD_FORMAT);
        }
        if imagehlp::ImageRemoveCertificate(handle, 0) == 0 {
            return Err(last_error());
        }
        Ok(())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn sip_data_binds_type_parameters_algorithm_and_digest() {
        unsafe {
            let mut info_buf = [0u8; 129];
            let info = Guest::new(info_buf.as_mut_ptr().add(1));
            info.put_u32(0, 128).unwrap();
            info.put_ptr(8, Guest::new(PE.as_ptr())).unwrap();
            let oid = Guest::new(b"2.16.840.1.101.3.4.2.1\0".as_ptr());
            info.put_ptr(56, oid).unwrap();
            let mut data_buf = [0u8; 65];
            let data = Guest::new(data_buf.as_mut_ptr().add(1));
            data.put_ptr(0, Guest::new(b"1.3.6.1.4.1.311.2.1.15\0".as_ptr()))
                .unwrap();
            data.put_u32(8, 11).unwrap();
            data.put_ptr(16, Guest::new(PE_IMAGE_DATA.as_ptr()))
                .unwrap();
            data.put_ptr(24, oid).unwrap();
            data.put_u32(48, 32).unwrap();
            let digest = Digest::Sha256.hash(b"reference");
            data.put_ptr(56, Guest::new(digest.as_ptr())).unwrap();
            let compute = |hash: Digest, out: &mut [u8]| {
                out.copy_from_slice(&hash.hash(b"reference"));
                Ok(())
            };
            assert_eq!(verify(info, data, compute), Ok(()));
            assert_eq!(
                verify(info, data, |_, b| {
                    b.fill(0x44);
                    Ok(())
                }),
                Err(BAD_DIGEST)
            );
            data.put_u32(48, 31).unwrap();
            assert_eq!(verify(info, data, compute), Err(BAD_DIGEST));
            data.put_u32(48, 32).unwrap();
            data.put_ptr(24, Guest::new(b"1.3.14.3.2.26\0".as_ptr()))
                .unwrap();
            assert_eq!(verify(info, data, compute), Err(admin::NTE_BAD_ALGID));
            data.put_ptr(24, oid).unwrap();
            data.put_u32(8, 10).unwrap();
            assert_eq!(verify(info, data, compute), Err(err::ERROR_NOT_SUPPORTED));
            assert_eq!(CryptSIPVerifyIndirectData(null(), null()), 0);
            assert_eq!(last_error(), INVALID);
        }
    }

    #[test]
    fn sip_message_boundaries_and_preflight_preserve_the_index() {
        assert_eq!(certificate(&[]), Err(INVALID));
        for count in 1..=12 {
            let payload = vec![0x44; count];
            let bytes = certificate(&payload).unwrap();
            assert_eq!(bytes.len(), (count + 12) & !3);
            assert_eq!(&bytes[4..8], &[0, 2, 2, 0]);
            assert_eq!(&bytes[8..8 + count], &payload);
            assert!(bytes[8 + count..].iter().all(|&n| n == 0));
        }
        unsafe {
            let mut value = 0x12ff_44cc;
            assert_eq!(
                CryptSIPPutSignedDataMsg(null(), 1, &mut value, 1, b"t".as_ptr()),
                0
            );
            assert_eq!(last_error(), INVALID);
            assert_eq!(value, 0x12ff_44cc);
            assert_eq!(CryptSIPRemoveSignedDataMsg(null(), 1), 0);
            assert_eq!(last_error(), INVALID);
        }
    }
}
