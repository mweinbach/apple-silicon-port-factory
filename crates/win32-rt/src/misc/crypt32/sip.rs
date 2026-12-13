//! Local subject format recognition. Adapted from Wine 12.0-rc2
//! dlls/crypt32/{sip.c,tests/sip.c}, include/mssip.h.
//! Copyright 2002 Mike McCormack for CodeWeavers, 2005-2008 Juan Lang,
//! 2006 Paul Vriens. Catalog members also use dlls/wintrust/{register.c,
//! tests/crypt.c}, Copyright 2006-2007 Paul Vriens, 2008 Hans Leidekker
//! for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Subject recognition uses only fixed built-in formats. The catalog
//! GUID requires an actual catalog and never implies a trust decision.

use super::{crypt_error, guest_writable};
use crate::kernel32::file;
use crate::misc::wintrust;
use crate::types::{err, errno_to_win32, BOOL, GUID, HANDLE, LPCWSTR, TRUE};
use std::os::unix::fs::FileExt;

pub(super) mod message;

pub(super) const UNKNOWN: u32 = 0x800b_0003; // TRUST_E_SUBJECT_FORM_UNKNOWN
const LARGE: u32 = 0x8009_3104; // CRYPT_E_ASN1_LARGE
const MAX_CATALOG: u64 = 16 * 1024 * 1024;
const GENERIC_READ: u32 = 0x8000_0000;
const SIGNED_DATA: &[u8] = &[6, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Subject {
    Image,
    Cabinet,
    Catalog,
}

impl Subject {
    pub(super) fn guid(self) -> GUID {
        let (data1, data2) = match self {
            Self::Image => (0xc689_aab8, 0x8e78),
            Self::Cabinet => (0xc689_aaba, 0x8e78),
            Self::Catalog => (0xde35_1a43, 0x8e59),
        };
        GUID {
            data1,
            data2,
            data3: 0x11d0,
            data4: [0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee],
        }
    }
}

fn magic(
    len: u64,
    read: &mut impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
) -> Result<[u8; 4], u32> {
    // SIP_MAX_MAGIC_NUMBER. PE files can exceed 4 GiB. Never materialize
    // an executable or cabinet in memory to inspect its signature bytes.
    if len < 4 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut header = [0; 4];
    read(0, &mut header)?;
    Ok(header)
}

fn classify(
    len: u64,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
) -> Result<(Subject, Vec<u8>), u32> {
    let header = magic(len, &mut read)?;
    from_magic(len, header, read)
}

fn from_magic(
    len: u64,
    header: [u8; 4],
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
) -> Result<(Subject, Vec<u8>), u32> {
    if header.starts_with(b"MZ") {
        return Ok((Subject::Image, Vec::new()));
    }
    if header == *b"MSCF" {
        return Ok((Subject::Cabinet, Vec::new()));
    }
    if header[0] != 0x30 {
        return Err(UNKNOWN);
    }
    let mut prefix = [0u8; 6 + SIGNED_DATA.len()];
    prefix[..4].copy_from_slice(&header);
    // Wine also guesses a catalog for arbitrary ASN.1 sequences. Check
    // the declared length and SignedData OID first, then reuse WinTrust's
    // bounded catalog parser to distinguish a CTL from other ContentInfo.
    let extra = match prefix[1] {
        0..=127 => 0,
        0x81..=0x84 => (prefix[1] & 0x7f) as usize,
        _ => return Err(UNKNOWN),
    };
    let header = 2 + extra;
    let required = header + SIGNED_DATA.len();
    if len < required as u64 {
        return Err(UNKNOWN);
    }
    read(4, &mut prefix[4..required])?;
    let declared = if extra == 0 {
        prefix[1] as u64
    } else {
        prefix[2..header]
            .iter()
            .fold(0u64, |n, &b| (n << 8) | b as u64)
    };
    if declared + header as u64 != len || &prefix[header..required] != SIGNED_DATA {
        return Err(UNKNOWN);
    }
    if len > MAX_CATALOG {
        return Err(LARGE);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(len as usize)
        .map_err(|_| err::ERROR_OUTOFMEMORY)?;
    data.extend_from_slice(&prefix[..required]);
    data.resize(len as usize, 0);
    read(required, &mut data[required..])?;
    if !wintrust::catalog_format(&data)? {
        return Err(UNKNOWN);
    }
    Ok((Subject::Catalog, data))
}

// CryptSIPRetrieveSubjectGuidForCatalogFile recognizes PE images, cabinets,
// and ordinary flat files. Wine's MakeCat test uses the .cdf text itself
// as a member and checks DE351A42 for its gSubjectType. In register.c that
// GUID is the no-magic provider. Keep it separate from DE351A43 (catalog).
fn member_guid(
    len: u64,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), u32>,
) -> Result<GUID, u32> {
    let header = magic(len, &mut read)?;
    if header == [0xca, 0xfe, 0xba, 0xbe] {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    match from_magic(len, header, read) {
        Ok((Subject::Catalog, _)) => Err(err::ERROR_NOT_SUPPORTED),
        Ok((subject, _)) => Ok(subject.guid()),
        Err(UNKNOWN) => Ok(GUID {
            data1: 0xde35_1a42,
            ..Subject::Catalog.guid()
        }),
        Err(error) => Err(error),
    }
}

fn io_error(error: std::io::Error) -> u32 {
    error
        .raw_os_error()
        .map(errno_to_win32)
        .unwrap_or(err::ERROR_INVALID_FUNCTION)
}

pub(super) fn readable_file(handle: HANDLE) -> Result<std::sync::Arc<file::FileObj>, u32> {
    const GENERIC_ALL: u32 = 0x1000_0000;
    const FILE_READ_DATA: u32 = 1;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    let source = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    if source.kind != file::FileKind::Disk || source.flags & FILE_FLAG_OVERLAPPED != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if source.access & (GENERIC_READ | GENERIC_ALL | FILE_READ_DATA) == 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if !source
        .win_path
        .get(..3)
        .is_some_and(|p| p.eq_ignore_ascii_case("C:\\"))
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    wintrust::catalog_guest_path(&source.win_path)?;
    Ok(source)
}

// Pin the open file and use positional reads. No seek, IOCP signal,
// or file offset restoration race on a caller-owned handle.
pub(super) fn read_at(source: &file::FileObj, offset: usize, buffer: &mut [u8]) -> Result<(), u32> {
    let mut pos = 0;
    while pos < buffer.len() {
        let at = offset
            .checked_add(pos)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        match source.file().read_at(&mut buffer[pos..], at as u64) {
            Ok(0) => return Err(err::ERROR_HANDLE_EOF),
            Ok(count) => pos += count,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_error(e)),
        }
    }
    Ok(())
}

pub(super) unsafe fn with_file<T>(
    handle: HANDLE,
    name: LPCWSTR,
    consume: impl FnOnce(HANDLE, &file::FileObj, u64) -> Result<T, u32>,
) -> Result<T, u32> {
    let inspect = |handle| {
        let source = readable_file(handle)?;
        let metadata = source.file().metadata().map_err(io_error)?;
        if !metadata.is_file() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        consume(handle, &source, metadata.len())
    };
    if !handle.is_null() {
        return inspect(handle);
    }
    if name.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let path = wintrust::catalog_guest_path(&wintrust::guest_wide_string(name)?)?;
    const OPEN_EXISTING: u32 = 3;
    let handle = file::create_file(&path, GENERIC_READ, OPEN_EXISTING, 0)?;
    // Match WinTrust catalog opens. Query the actual opened entry and
    // close the owned handle even if it is a directory or a reparse point.
    let result = wintrust::catalog_file_attributes(handle).and_then(|()| inspect(handle));
    crate::handles::close(handle);
    result
}

pub(super) unsafe fn identify(handle: HANDLE, name: LPCWSTR) -> Result<Subject, u32> {
    with_file(handle, name, |_, source, len| {
        classify(len, |position, data| read_at(source, position, data)).map(|(kind, _)| kind)
    })
}

pub(super) unsafe fn retrieve(
    name: LPCWSTR,
    handle: HANDLE,
    output: *mut GUID,
    member: bool,
) -> BOOL {
    if !guest_writable(output, 1) || (handle.is_null() && name.is_null()) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let result = if member {
        with_file(handle, name, |_, source, len| {
            member_guid(len, |offset, data| read_at(source, offset, data))
        })
    } else {
        identify(handle, name).map(|subject| subject.guid())
    };
    match result {
        Ok(guid) => {
            output.write_unaligned(guid);
            crate::teb::set_last_error(err::ERROR_SUCCESS);
            TRUE
        }
        Err(error) => {
            output.cast::<[u8; 16]>().write_unaligned([0; 16]);
            crypt_error(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::crypt32::{
        tests::test_vectors::CATALOG_CTL_SIGNED_DER, CryptSIPRetrieveSubjectGuid,
        CryptSIPRetrieveSubjectGuidForCatalogFile,
    };
    use crate::types::{FALSE, INVALID_HANDLE_VALUE};
    use std::ptr::{null, null_mut};

    fn inspect(bytes: &[u8]) -> Result<Subject, u32> {
        classify(bytes.len() as u64, |at, buffer| {
            buffer.copy_from_slice(&bytes[at..at + buffer.len()]);
            Ok(())
        })
        .map(|(kind, _)| kind)
    }

    #[test]
    fn magic_probe_is_bounded_and_validates_catalog_contents() {
        assert_eq!(inspect(b""), Err(err::ERROR_INVALID_PARAMETER));
        assert_eq!(inspect(b"MZ0"), Err(err::ERROR_INVALID_PARAMETER));
        assert_eq!(inspect(b"1234"), Err(UNKNOWN));
        for (header, expected) in [(b"MZ00", Subject::Image), (b"MSCF", Subject::Cabinet)] {
            let mut calls = 0;
            let result = classify(u64::from(u32::MAX) + 7, |offset, dest| {
                assert_eq!((offset, dest.len()), (0, 4));
                calls += 1;
                dest.copy_from_slice(header);
                Ok(())
            });
            assert_eq!(calls, 1);
            assert_eq!(result, Ok((expected, vec![])));
        }
        assert_eq!(inspect(&[0x30, 2, 5, 0]), Err(UNKNOWN));
        assert_eq!(inspect(&[0x30, 0x80, 0, 0]), Err(UNKNOWN));
        assert_eq!(inspect(CATALOG_CTL_SIGNED_DER), Ok(Subject::Catalog));
        let mut bad = CATALOG_CTL_SIGNED_DER.to_vec();
        bad[14] = 1; // ContentInfo Data
        assert_eq!(inspect(&bad), Err(UNKNOWN));
        bad[14] = 2;
        bad[54] ^= 1; // inner object is no longer a CTL
        assert_eq!(inspect(&bad), Err(UNKNOWN));
        assert_eq!(inspect(&bad[..15]), Err(UNKNOWN));
        let mut header = vec![0x30, 0x84, 1, 0, 0, 0];
        header.extend_from_slice(SIGNED_DATA);
        assert_eq!(
            classify(MAX_CATALOG + 6, |offset, dest| {
                dest.copy_from_slice(&header[offset..offset + dest.len()]);
                Ok(())
            }),
            Err(LARGE)
        );
    }

    #[test]
    fn catalog_members_use_the_flat_subject_only_for_ordinary_files() {
        let probe = |bytes: &[u8]| {
            member_guid(bytes.len() as u64, |at, output| {
                output.copy_from_slice(&bytes[at..at + output.len()]);
                Ok(())
            })
            .map(|g| (g.data1, g.data2, g.data3, g.data4))
        };
        let rest = [0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee];
        assert_eq!(
            probe(b"[CatalogHeader]\r\n"),
            Ok((0xde35_1a42, 0x8e59, 0x11d0, rest))
        );
        assert_eq!(probe(b"MZ00"), Ok((0xc689_aab8, 0x8e78, 0x11d0, rest)));
        assert_eq!(probe(b"MSCF"), Ok((0xc689_aaba, 0x8e78, 0x11d0, rest)));
        let mut probes = 0;
        let flat = member_guid(1u64 << 35, |offset, out| {
            assert_eq!((offset, out.len()), (0, 4));
            probes += 1;
            out.copy_from_slice(b"text");
            Ok(())
        });
        assert_eq!(flat.unwrap().data1, 0xde35_1a42);
        assert_eq!(probes, 1);
        let failed = member_guid(100, |offset, out| {
            if offset == 0 {
                out.copy_from_slice(&[0x30, 98, 6, 9]);
                Ok(())
            } else {
                Err(err::ERROR_HANDLE_EOF)
            }
        });
        assert_eq!(failed.err(), Some(err::ERROR_HANDLE_EOF));
        assert_eq!(probe(b"MZ"), Err(err::ERROR_INVALID_PARAMETER));
        assert_eq!(
            probe(&[0xca, 0xfe, 0xba, 0xbe]),
            Err(err::ERROR_NOT_SUPPORTED)
        );
        assert_eq!(probe(CATALOG_CTL_SIGNED_DER), Err(err::ERROR_NOT_SUPPORTED));
        let reader: unsafe extern "win64" fn(LPCWSTR, HANDLE, *mut GUID) -> BOOL =
            CryptSIPRetrieveSubjectGuidForCatalogFile;
        unsafe {
            let mut raw = [0xccu8; 18];
            let output = raw.as_mut_ptr().add(1).cast::<GUID>();
            assert_eq!(reader(null(), null_mut(), output), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(reader(1 as LPCWSTR, INVALID_HANDLE_VALUE, output), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(&raw[1..17], &[0; 16]);
            assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn win64_subject_ids_and_error_outputs_are_exact() {
        let signature: unsafe extern "win64" fn(LPCWSTR, HANDLE, *mut GUID) -> BOOL =
            CryptSIPRetrieveSubjectGuid;
        for (kind, id, group) in [
            (Subject::Image, 0xc689_aab8, 0x8e78),
            (Subject::Cabinet, 0xc689_aaba, 0x8e78),
            (Subject::Catalog, 0xde35_1a43, 0x8e59),
        ] {
            let guid = kind.guid();
            assert_eq!((guid.data1, guid.data2, guid.data3), (id, group, 0x11d0));
            assert_eq!(guid.data4, [0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee]);
        }
        unsafe {
            assert_eq!(signature(null(), null_mut(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut raw = [0xccu8; 18];
            let result = raw.as_mut_ptr().add(1).cast::<GUID>();
            // Ignore even an unreadable filename when a handle is supplied.
            assert_eq!(signature(1 as LPCWSTR, INVALID_HANDLE_VALUE, result), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(raw[1..17], [0; 16]);
            for name in [
                r"Z:\foo.exe",
                r"\\share\dir\foo.cat",
                r"C:\..\x.cab",
                r"C:\NUL",
                r"C:\folder\PRN.cat",
                r"C:\COM1.exe",
                r"C:\NUL .cat",
            ] {
                let path = crate::strings::to_wide_z(name);
                raw.fill(0xcc);
                assert_eq!(signature(path.as_ptr(), null_mut(), result), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
                assert_eq!(raw[1..17], [0; 16]);
                assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
            }
        }
    }
}
