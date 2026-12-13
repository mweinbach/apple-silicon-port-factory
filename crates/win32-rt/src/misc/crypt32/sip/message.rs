//! Read-only signed-message extraction for the local PE, cabinet and catalog
//! subjects. The returned payload is opaque. No signature checking, writing,
//! provider loading or caller algorithm invocation occurs here.
//!
//! Adapted from Wine 12.0-rc2 dlls/crypt32/sip.c, dlls/wintrust/{crypt.c,
//! tests/crypt.c}, include/{mssip,wintrust}.h. Copyright 2002 Mike McCormack
//! for CodeWeavers, 2005-2008 Juan Lang, 2006-2007 Paul Vriens,
//! 2006 James Hawkins, 2000-2002 Stuart Caie, 2002 Patrik Stridvall,
//! 2003 Greg Turner, 2008 Hans Leidekker for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::guest_readable;
use super::{
    classify, crypt_error, guest_writable, read_at, with_file, Subject, LARGE, MAX_CATALOG, UNKNOWN,
};
use crate::kernel32::file;
use crate::misc::{imagehlp, mssip32::SipSubjectInfo};
use crate::types::{err, BOOL, FALSE, GUID, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, TRUE};
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr::{addr_of, null_mut};

const NO_MATCH: u32 = 0x8009_2009; // CRYPT_E_NO_MATCH
const BAD_FORMAT: u32 = 11;
const PKCS7: u32 = 0x1_0001; // PKCS_7_ASN_ENCODING | X509_ASN_ENCODING

const _: () = {
    assert!(size_of::<SipSubjectInfo>() == 128);
    assert!(offset_of!(SipSubjectInfo, pg_subject_type) == 8);
    assert!(offset_of!(SipSubjectInfo, h_file) == 16);
    assert!(offset_of!(SipSubjectInfo, pws_file_name) == 24);
    assert!(offset_of!(SipSubjectInfo, dw_flags) == 80);
    assert!(offset_of!(SipSubjectInfo, dw_union_choice) == 104);
};

unsafe fn subject(ptr: *const c_void) -> Result<(Subject, HANDLE, LPCWSTR), u32> {
    let input = ptr.cast::<SipSubjectInfo>();
    if !guest_readable(ptr.cast::<u32>(), 1)
        || addr_of!((*input).cb_size).read_unaligned() as usize != size_of::<SipSubjectInfo>()
        || !guest_readable(input, 1)
        || addr_of!((*input).dw_reserved1).read_unaligned() != 0
        || addr_of!((*input).dw_reserved2).read_unaligned() != 0
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if addr_of!((*input).dw_flags).read_unaligned() != 0
        || addr_of!((*input).dw_union_choice).read_unaligned() != 0
        || addr_of!((*input).dw_encoding_type).read_unaligned() & !PKCS7 != 0
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let guid = addr_of!((*input).pg_subject_type)
        .read_unaligned()
        .cast::<GUID>();
    if !guest_readable(guid, 1) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let guid = guid.read_unaligned();
    let kind = [Subject::Image, Subject::Cabinet, Subject::Catalog]
        .into_iter()
        .find(|kind| {
            let known = kind.guid();
            guid.data1 == known.data1
                && guid.data2 == known.data2
                && guid.data3 == known.data3
                && guid.data4 == known.data4
        })
        .ok_or(UNKNOWN)?;
    let handle = addr_of!((*input).h_file).read_unaligned();
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Ok((
            kind,
            null_mut(),
            addr_of!((*input).pws_file_name).read_unaligned(),
        ))
    } else {
        Ok((kind, handle, std::ptr::null()))
    }
}

// The PE size query counts the eight-byte WIN_CERTIFICATE header, but a
// successful fill and the insufficient-buffer reply count only bCertificate.
// Neither a size query nor a failed copy changes the encoding type.
struct Output {
    encoding: *mut u32,
    size: *mut u32,
    data: *mut u8,
}

impl Output {
    unsafe fn copy(
        &self,
        encoding: u32,
        required: u32,
        header: u32,
        load: impl FnOnce() -> Result<Vec<u8>, u32>,
    ) -> Result<(), u32> {
        if required == 0 {
            return Err(NO_MATCH);
        }
        if u64::from(required) > MAX_CATALOG {
            return Err(LARGE);
        }
        if self.data.is_null() {
            self.size.write_unaligned(required + header);
            return Ok(());
        }
        if self.size.read_unaligned() < required {
            self.size.write_unaligned(required);
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let count = required as usize;
        let start = self.data as usize;
        if !guest_writable(self.data, count)
            || [self.size, self.encoding].iter().any(|&slot| {
                let slot = slot as usize;
                slot < start.saturating_add(count) && start < slot.saturating_add(size_of::<u32>())
            })
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let buffer = load()?;
        let bytes = buffer
            .get(header as usize..)
            .filter(|b| b.len() == count)
            .ok_or(BAD_FORMAT)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.data, count);
        self.encoding.write_unaligned(encoding);
        self.size.write_unaligned(required);
        Ok(())
    }
}

fn certificate(header: &[u8; 8]) -> Result<(u32, u32), u32> {
    let length = u32::from_le_bytes(header[..4].try_into().unwrap());
    let revision = u16::from_le_bytes([header[4], header[5]]);
    let kind = u16::from_le_bytes([header[6], header[7]]);
    if !matches!(revision, 0x100 | 0x200) || length < 8 {
        return Err(BAD_FORMAT);
    }
    match kind {
        1 => Ok((length, 1)), // WIN_CERT_TYPE_X509
        2 => Ok((length, PKCS7)),
        _ => Err(BAD_FORMAT),
    }
}

unsafe fn image_header(handle: HANDLE, index: u32) -> Result<([u8; 8], u32, u32), u32> {
    let mut header = [0u8; 8];
    if imagehlp::ImageGetCertificateHeader(handle, index, header.as_mut_ptr()) == FALSE {
        return Err(match crate::teb::last_error() {
            err::ERROR_INVALID_PARAMETER => NO_MATCH,
            other => other,
        });
    }
    let (len, encoding) = certificate(&header)?;
    if len == 8 {
        return Err(NO_MATCH);
    }
    if u64::from(len - 8) > MAX_CATALOG {
        return Err(LARGE);
    }
    Ok((header, len, encoding))
}

unsafe fn image_data(
    handle: HANDLE,
    index: u32,
    header: [u8; 8],
    len: u32,
) -> Result<Vec<u8>, u32> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(len as usize)
        .map_err(|_| err::ERROR_OUTOFMEMORY)?;
    buffer.resize(len as usize, 0);
    let mut actual = len;
    if imagehlp::ImageGetCertificateData(handle, index, buffer.as_mut_ptr(), &mut actual) == FALSE {
        return Err(crate::teb::last_error());
    }
    // The file can change between probing and retrieval. Never return
    // a payload with a stale length, revision or encoding.
    if actual != len || buffer[..8] != header {
        return Err(BAD_FORMAT);
    }
    Ok(buffer)
}

unsafe fn image(handle: HANDLE, index: u32, output: &Output) -> Result<(), u32> {
    let (header, len, encoding) = image_header(handle, index)?;
    output.copy(encoding, len - 8, 8, || {
        image_data(handle, index, header, len)
    })
}

// CryptQueryObject(FILE) selects the first embedded ContentInfo. Its caller
// has pinned the checked guest disk handle through sip::with_file.
pub(in crate::misc::crypt32) unsafe fn pe_message(handle: HANDLE) -> Result<Vec<u8>, u32> {
    let (header, len, encoding) = image_header(handle, 0)?;
    if encoding != PKCS7 {
        return Err(NO_MATCH);
    }
    let mut data = image_data(handle, 0, header, len)?;
    data.drain(..8);
    Ok(data)
}

// CFHEADER (36 bytes), reserve sizes (4), then CAB_SIGNINFO (12).
fn cabinet_location(header: &[u8; 52], file_len: u64) -> Result<(usize, u32), u32> {
    if &header[..4] != b"MSCF" || (header[25], header[24]) > (1, 3) {
        return Err(BAD_FORMAT);
    }
    let flags = u16::from_le_bytes([header[30], header[31]]);
    let reserved = u16::from_le_bytes([header[36], header[37]]);
    if flags & 4 == 0 || reserved < 12 {
        return Err(NO_MATCH);
    }
    let offset = u32::from_le_bytes(header[44..48].try_into().unwrap());
    let length = u32::from_le_bytes(header[48..52].try_into().unwrap());
    if offset < 40 + u32::from(reserved) || u64::from(offset) + u64::from(length) > file_len {
        return Err(BAD_FORMAT);
    }
    Ok((offset as usize, length))
}

unsafe fn cabinet(source: &file::FileObj, len: u64, output: &Output) -> Result<(), u32> {
    if len < 36 {
        return Err(BAD_FORMAT);
    }
    let mut header = [0u8; 52];
    read_at(source, 0, &mut header[..36])?;
    if header[30] & 4 == 0 {
        return Err(NO_MATCH);
    }
    if len < 52 {
        return Err(BAD_FORMAT);
    }
    read_at(source, 36, &mut header[36..])?;
    let (offset, size) = cabinet_location(&header, len)?;
    output.copy(PKCS7, size, 0, || {
        let mut bytes = vec![0u8; size as usize];
        read_at(source, offset, &mut bytes)?;
        Ok(bytes)
    })
}

// Only the PE subject is understood by the built-in indirect-data provider.
// It validates the PE headers before extracting any image metadata.
pub(in crate::misc) unsafe fn sip_with_image<T>(
    info: *const c_void,
    consume: impl FnOnce(&file::FileObj, u64) -> Result<T, u32>,
) -> Result<T, u32> {
    let (kind, handle, name) = subject(info)?;
    if kind != Subject::Image {
        return Err(UNKNOWN);
    }
    with_file(handle, name, |_, source, len| consume(source, len))
}

pub(in crate::misc::crypt32) unsafe fn get(
    info: *const c_void,
    encoding: *mut u32,
    index: u32,
    size: *mut u32,
    data: *mut u8,
) -> BOOL {
    if !guest_writable(size, 1)
        || (!data.is_null()
            && (!guest_writable(encoding, 1)
                || !guest_readable(size, 1)
                || (encoding as usize).abs_diff(size as usize) < 4))
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let (kind, handle, name) = match subject(info) {
        Ok(item) => item,
        Err(error) => return crypt_error(error),
    };
    let out = Output {
        encoding,
        size,
        data,
    };
    let result = with_file(handle, name, |h, source, len| {
        if kind != Subject::Image && index != 0 {
            return Err(NO_MATCH);
        }
        let (actual, catalog) = classify(len, |offset, buffer| read_at(source, offset, buffer))?;
        if actual != kind {
            return Err(BAD_FORMAT);
        }
        match kind {
            Subject::Image => image(h, index, &out),
            Subject::Cabinet => cabinet(source, len, &out),
            Subject::Catalog => out.copy(PKCS7, catalog.len() as u32, 0, || Ok(catalog)),
        }
    });
    match result {
        Ok(()) => TRUE,
        Err(error) => crypt_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::CryptSIPGetSignedDataMsg;

    #[test]
    fn header_sizes_match_the_wintrust_query_and_body_contract() {
        unsafe {
            let record = [16, 0, 0, 0, 0, 2, 2, 0, b't', b'e', b's', b't', 0, 0, 0, 0];
            let mut header: [u8; 8] = record[..8].try_into().unwrap();
            let (length, encoding) = certificate(&header).unwrap();
            assert_eq!((length, encoding), (16, PKCS7));
            header[6] = 1;
            assert_eq!(certificate(&header), Ok((16, 1)));
            header[6] = 3;
            assert_eq!(certificate(&header), Err(BAD_FORMAT));
            header[6] = 2;
            header[0] = 7;
            assert_eq!(certificate(&header), Err(BAD_FORMAT));
            let mut fields = [0xeeu8; 10];
            let mut out = Output {
                size: fields.as_mut_ptr().add(1).cast::<u32>(),
                encoding: fields.as_mut_ptr().add(5).cast::<u32>(),
                data: null_mut(),
            };
            assert_eq!(out.copy(encoding, length - 8, 8, || unreachable!()), Ok(()));
            assert_eq!(out.size.read_unaligned(), 16);
            assert_eq!(out.encoding.read_unaligned(), 0xeeee_eeee);
            let mut data = [0xccu8; 10];
            out.data = data.as_mut_ptr().add(1);
            out.size.write_unaligned(7);
            assert_eq!(
                out.copy(encoding, 8, 8, || unreachable!()),
                Err(err::ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(out.size.read_unaligned(), 8);
            assert_eq!(out.encoding.read_unaligned(), 0xeeee_eeee);
            assert_eq!(
                out.copy(encoding, 8, 8, || Ok(record[..15].to_vec())),
                Err(BAD_FORMAT)
            );
            assert_eq!(data, [0xcc; 10]);
            assert_eq!(out.copy(encoding, 8, 8, || Ok(record.to_vec())), Ok(()));
            assert_eq!(&data[1..9], b"test\0\0\0\0");
            assert_eq!((data[0], data[9]), (0xcc, 0xcc));
            assert_eq!((fields[0], fields[9]), (0xee, 0xee));
            assert_eq!(out.encoding.read_unaligned(), PKCS7);
            out.data = out.size.cast();
            assert_eq!(
                out.copy(encoding, 8, 8, || unreachable!()),
                Err(err::ERROR_INVALID_PARAMETER)
            );
        }
    }

    #[test]
    fn cabinet_reserved_region_precedes_the_complete_signature() {
        let mut header = [0u8; 52];
        header[..4].copy_from_slice(b"MSCF");
        header[24..26].copy_from_slice(&[3, 1]);
        header[30] = 4;
        header[36] = 12;
        header[44..48].copy_from_slice(&0x100u32.to_le_bytes());
        header[48..52].copy_from_slice(&0x20u32.to_le_bytes());
        assert_eq!(cabinet_location(&header, 0x120), Ok((0x100, 0x20)));
        assert_eq!(cabinet_location(&header, 0x11f), Err(BAD_FORMAT));
        header[24] = 4;
        assert_eq!(cabinet_location(&header, 0x120), Err(BAD_FORMAT));
        header[24] = 3;
        header[36] = 11;
        assert_eq!(cabinet_location(&header, 0x120), Err(NO_MATCH));
        header[36] = 12;
        header[44..48].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(cabinet_location(&header, 0x120), Err(BAD_FORMAT));
        header[44..48].copy_from_slice(&48u32.to_le_bytes());
        assert_eq!(cabinet_location(&header, 0x120), Err(BAD_FORMAT));
        header[30] = 0;
        assert_eq!(cabinet_location(&header, 0x120), Err(NO_MATCH));
    }

    #[test]
    fn reject_reserved_options_before_opening_a_file() {
        unsafe {
            let mut data = [0u8; 129];
            let ptr = data.as_mut_ptr().add(1);
            ptr.cast::<u32>().write_unaligned(128);
            let guid = Subject::Cabinet.guid();
            let mut bytes = [0u8; 17];
            let id = bytes.as_mut_ptr().add(1).cast::<GUID>();
            id.write_unaligned(guid);
            ptr.add(8).cast::<*const GUID>().write_unaligned(id);
            ptr.add(16).cast::<HANDLE>().write_unaligned(43 as HANDLE);
            assert_eq!(
                subject(ptr.cast()),
                Ok((Subject::Cabinet, 43 as HANDLE, std::ptr::null()))
            );
            assert_eq!(sip_with_image(ptr.cast(), |_, _| Ok(())), Err(UNKNOWN));
            let call = |size| CryptSIPGetSignedDataMsg(ptr.cast(), null_mut(), 0, size, null_mut());
            let mut size = 0xbeef;
            for (offset, error) in [
                (40, err::ERROR_INVALID_PARAMETER),
                (88, err::ERROR_INVALID_PARAMETER),
                (80, err::ERROR_NOT_SUPPORTED),
                (84, err::ERROR_NOT_SUPPORTED),
                (104, err::ERROR_NOT_SUPPORTED),
            ] {
                ptr.add(offset).write(4);
                assert_eq!(call(&mut size), FALSE);
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(size, 0xbeef);
                ptr.add(offset).write(0);
            }
            let last = id.cast::<u8>().add(15);
            last.write(last.read() ^ 1);
            assert_eq!(call(&mut size), FALSE);
            assert_eq!(crate::teb::last_error(), UNKNOWN);
            assert_eq!(call(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
