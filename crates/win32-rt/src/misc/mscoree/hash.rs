//! StrongName.h hash helpers for ordinary blobs and local files. The exports
//! are listed in Wine 12.0-rc2 mscoree.spec. Their signatures come from
//! Microsoft Learn's unmanaged Strong Naming reference. Algorithm identifiers
//! follow Wine include/wincrypt.h. GetHashFromAssemblyFile hashes just the
//! CLR metadata directory, as in coreclr src/strongname/api/strongname.cpp.

use super::runtime::{file_error, ReadHandle};
use crate::kernel32::{
    file::{CreateFileMappingW, GetFileSizeEx, GetFileType, MapViewOfFile, UnmapViewOfFile},
    memory::{inaccessible, read_terminated_bytes, PAGE_READONLY},
    string::MultiByteToWideChar,
};
use crate::misc::bcrypt::{Digest, IncrementalDigest};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HANDLE, HRESULT, S_OK};
use std::cell::Cell;
use std::ptr::{null, null_mut};

const NTE_BAD_ALGID: HRESULT = 0x8009_0008u32 as i32;
const BUFFER_TOO_SMALL: HRESULT = 0x8007_007au32 as i32;
const CALG_SHA1: u32 = 0x8004;
type Hr<T> = Result<T, HRESULT>;

thread_local! {
    static LAST_FAILURE: Cell<HRESULT> = const { Cell::new(S_OK) };
}

pub(super) fn record_failure(hr: HRESULT) {
    LAST_FAILURE.with(|slot| slot.set(hr));
}

pub(super) fn algorithm(id: u32) -> Hr<Digest> {
    match id {
        0 | CALG_SHA1 => Ok(Digest::Sha1),
        0x8001 => Ok(Digest::Md2),
        0x8002 => Ok(Digest::Md4),
        0x8003 => Ok(Digest::Md5),
        0x800c => Ok(Digest::Sha256),
        0x800d => Ok(Digest::Sha384),
        0x800e => Ok(Digest::Sha512),
        _ => Err(NTE_BAD_ALGID),
    }
}

fn writable(word: *mut u32) -> bool {
    !word.is_null() && inaccessible(word as usize, 4, true).is_none()
}

pub unsafe extern "win64" fn StrongNameErrorInfo() -> HRESULT {
    LAST_FAILURE.with(Cell::get)
}

pub unsafe extern "win64" fn StrongNameHashSize(id: u32, bytes: *mut u32) -> u8 {
    let result = if writable(bytes) {
        algorithm(id)
    } else {
        Err(E_POINTER)
    };
    match result {
        Ok(digest) => {
            bytes.write_unaligned(digest.len() as u32);
            1
        }
        Err(hr) => {
            record_failure(hr);
            0
        }
    }
}

unsafe fn hash(
    id: *mut u32,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
    compute: impl FnOnce(Digest) -> Hr<Vec<u8>>,
) -> Hr<()> {
    if !writable(id) || !writable(written) || inaccessible(id as usize, 4, false).is_some() {
        return Err(E_POINTER);
    }
    let requested = id.read_unaligned();
    let digest = algorithm(requested)?;
    let length = digest.len();
    if requested == 0 {
        id.write_unaligned(CALG_SHA1);
    }
    if capacity < length as u32 {
        written.write_unaligned(length as u32);
        return Err(BUFFER_TOO_SMALL);
    }
    if out.is_null() || inaccessible(out as usize, length, true).is_some() {
        return Err(E_POINTER);
    }
    let bytes = compute(digest)?;
    if bytes.len() != length {
        return Err(E_FAIL);
    }
    if !writable(written) || inaccessible(out as usize, length, true).is_some() {
        return Err(E_POINTER);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, length);
    written.write_unaligned(length as u32);
    Ok(())
}

fn result(value: Hr<()>) -> HRESULT {
    match value {
        Ok(()) => S_OK,
        Err(hr) => {
            record_failure(hr);
            hr
        }
    }
}

pub unsafe extern "win64" fn GetHashFromBlob(
    blob: *const u8,
    size: u32,
    id: *mut u32,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    result(hash(id, out, capacity, written, |digest| {
        if size == 0 {
            return Ok(digest.hash(&[]));
        }
        if blob.is_null() || inaccessible(blob as usize, size as usize, false).is_some() {
            return Err(E_POINTER);
        }
        Ok(digest.hash(std::slice::from_raw_parts(blob, size as usize)))
    }))
}

unsafe fn hash_file(file: HANDLE, digest: Digest) -> Hr<Vec<u8>> {
    const FILE_MAP_READ: u32 = 4;
    const VIEW_SIZE: u64 = 1024 * 1024;
    match GetFileType(file) {
        0 => return Err(file_error(crate::teb::last_error())),
        1 => {}
        _ => {
            log::warn!("GetHashFromHandle supports local disk files only");
            return Err(E_NOTIMPL);
        }
    }
    let mut length = 0i64;
    if GetFileSizeEx(file, &mut length) == FALSE {
        return Err(file_error(crate::teb::last_error()));
    }
    let length = u64::try_from(length).map_err(|_| E_INVALIDARG)?;
    if length == 0 {
        return Ok(digest.hash(&[]));
    }
    // Keep borrowed handles and their file position unchanged. Each
    // mapping offset is a multiple of the allocation granularity.
    let mapping = CreateFileMappingW(file, null_mut(), PAGE_READONLY, 0, 0, null());
    if mapping.is_null() {
        return Err(file_error(crate::teb::last_error()));
    }
    let section = ReadHandle(mapping);
    let mut state = IncrementalDigest::new(digest);
    let mut offset = 0u64;
    while offset < length {
        let count = (length - offset).min(VIEW_SIZE) as usize;
        let view = MapViewOfFile(
            section.0,
            FILE_MAP_READ,
            (offset >> 32) as u32,
            offset as u32,
            count,
        );
        if view.is_null() {
            return Err(file_error(crate::teb::last_error()));
        }
        state.update(std::slice::from_raw_parts(view.cast::<u8>(), count));
        if UnmapViewOfFile(view) == FALSE {
            return Err(file_error(crate::teb::last_error()));
        }
        offset += count as u64;
    }
    Ok(state.finalize_clone())
}

pub unsafe extern "win64" fn GetHashFromHandle(
    file: HANDLE,
    id: *mut u32,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    result(hash(id, out, capacity, written, |digest| {
        hash_file(file, digest)
    }))
}

pub(super) unsafe fn local_path(name: usize, wide: bool) -> Hr<Vec<u16>> {
    if name == 0 {
        return Err(E_POINTER);
    }
    let mut path: Vec<u16> = if wide {
        read_terminated_bytes::<2>(name, 32768)
            .map_err(file_error)?
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    } else {
        let bytes = read_terminated_bytes::<1>(name, 32768).map_err(file_error)?;
        if bytes.is_empty() {
            return Err(E_INVALIDARG);
        }
        let mut words = vec![0u16; bytes.len()];
        let len = MultiByteToWideChar(
            0,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            words.as_mut_ptr(),
            words.len() as i32,
        );
        if len <= 0 {
            return Err(file_error(crate::teb::last_error()));
        }
        words.truncate(len as usize);
        words
    };
    if path.is_empty() {
        return Err(E_INVALIDARG);
    }
    if path.len() >= 2 && path[..2].iter().all(|&c| matches!(c, 47 | 92)) {
        log::warn!("CLR local file APIs do not support remote or device paths");
        return Err(E_NOTIMPL);
    }
    path.push(0);
    Ok(path)
}

unsafe fn path_hash(name: usize, wide: bool, digest: Digest) -> Hr<Vec<u8>> {
    let path = local_path(name, wide)?;
    let file = ReadHandle::open(path.as_ptr()).map_err(file_error)?;
    hash_file(file.0, digest)
}

pub unsafe extern "win64" fn GetHashFromFile(
    name: *const u8,
    id: *mut u32,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    result(hash(id, out, capacity, written, |digest| {
        path_hash(name as usize, false, digest)
    }))
}

pub unsafe extern "win64" fn GetHashFromFileW(
    name: *const u16,
    id: *mut u32,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    result(hash(id, out, capacity, written, |digest| {
        path_hash(name as usize, true, digest)
    }))
}

unsafe fn metadata_hash(name: *const u16, digest: Digest) -> Hr<Vec<u8>> {
    let (bytes, _) = super::read_image(name)?;
    let assembly =
        crate::misc::clr::metadata::AssemblyImage::parse(&bytes).map_err(|_| E_INVALIDARG)?;
    let root = assembly
        .bytes_at_rva(
            assembly.cor20.metadata_rva,
            assembly.cor20.metadata_size as usize,
        )
        .ok_or(E_INVALIDARG)?;
    Ok(digest.hash(root))
}

pub unsafe extern "win64" fn GetHashFromAssemblyFile(
    name: *const u8,
    id: *mut u32,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    result(hash(id, out, capacity, written, |digest| {
        metadata_hash(local_path(name as usize, false)?.as_ptr(), digest)
    }))
}

pub unsafe extern "win64" fn GetHashFromAssemblyFileW(
    name: *const u16,
    id: *mut u32,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> HRESULT {
    result(hash(id, out, capacity, written, |digest| {
        metadata_hash(name, digest)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::INVALID_HANDLE_VALUE;

    #[test]
    fn known_answers_and_unaligned_hash_outputs_remain_bounded() {
        type Blob =
            unsafe extern "win64" fn(*const u8, u32, *mut u32, *mut u8, u32, *mut u32) -> HRESULT;
        let blob: Blob = GetHashFromBlob;
        assert_eq!(
            crate::lookup("mscoree.dll", "GetHashFromBlob"),
            Some(blob as *const ())
        );
        unsafe {
            let mut fields = [0x55u8; 11];
            let id = fields.as_mut_ptr().add(1).cast::<u32>();
            let count = fields.as_mut_ptr().add(6).cast::<u32>();
            for (algorithm, expected) in [
                (0, "a9993e364706816aba3e25717850c26c9cd0d89d"),
                (0x8001, "da853b0d3f88d99b30283a69e6ded6bb"),
                (0x8002, "a448017aaf21d8525fc10ae87aa6729d"),
                (0x8003, "900150983cd24fb0d6963f7d28e17f72"),
                (
                    0x800c,
                    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                ),
                (
                    0x800d,
                    concat!(
                        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded163",
                        "1a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
                    ),
                ),
                (
                    0x800e,
                    concat!(
                        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a",
                        "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
                    ),
                ),
            ] {
                let mut bytes = [0xcdu8; 66];
                let out = bytes.as_mut_ptr().add(1);
                id.write_unaligned(algorithm);
                assert_eq!(StrongNameHashSize(algorithm, count), 1);
                let size = count.read_unaligned();
                assert_eq!(size as usize, expected.len() / 2);
                assert_eq!(
                    blob(b"abc".as_ptr(), 3, id, out, size - 1, count),
                    BUFFER_TOO_SMALL
                );
                assert_eq!(bytes, [0xcd; 66]);
                assert_eq!(count.read_unaligned(), size);
                assert_eq!(blob(b"abc".as_ptr(), 3, id, out, size, count), S_OK);
                let actual: String = bytes[1..1 + size as usize]
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                assert_eq!(actual, expected);
                assert_eq!(
                    id.read_unaligned(),
                    if algorithm == 0 { CALG_SHA1 } else { algorithm }
                );
                assert_eq!((bytes[0], bytes[1 + size as usize]), (0xcd, 0xcd));
                assert_eq!((fields[0], fields[5], fields[10]), (0x55, 0x55, 0x55));
            }
        }
    }

    #[test]
    fn error_info_is_thread_local_and_file_bindings_validate_inputs() {
        type Words = unsafe extern "win64" fn(u32, *mut u32) -> u8;
        type Error = unsafe extern "win64" fn() -> HRESULT;
        type Input<T> = unsafe extern "win64" fn(T, *mut u32, *mut u8, u32, *mut u32) -> HRESULT;
        let query: Words = StrongNameHashSize;
        let error: Error = StrongNameErrorInfo;
        let via_handle: Input<HANDLE> = GetHashFromHandle;
        let via_name: Input<*const u8> = GetHashFromFile;
        let via_wide: Input<*const u16> = GetHashFromFileW;
        for (name, address) in [
            ("StrongNameHashSize", query as *const ()),
            ("StrongNameErrorInfo", error as *const ()),
            ("GetHashFromHandle", via_handle as *const ()),
            ("GetHashFromFile", via_name as *const ()),
            ("GetHashFromFileW", via_wide as *const ()),
        ] {
            assert_eq!(crate::lookup("mscoree.dll", name), Some(address));
        }
        unsafe {
            let mut count = 0u32;
            assert_eq!(query(0xdead, &mut count), 0);
            assert_eq!(error(), NTE_BAD_ALGID);
            std::thread::spawn(move || {
                assert_eq!(error(), S_OK);
                assert_eq!(query(0, null_mut()), 0);
                assert_eq!(error(), E_POINTER);
            })
            .join()
            .unwrap();
            assert_eq!(error(), NTE_BAD_ALGID);
            let mut id = CALG_SHA1;
            let mut digest = [0x65u8; 20];
            let out = digest.as_mut_ptr();
            assert_eq!(
                GetHashFromBlob(1usize as *const u8, 20, &mut id, out, 20, &mut count),
                E_POINTER
            );
            assert_eq!(
                via_handle(INVALID_HANDLE_VALUE, &mut id, out, 20, &mut count),
                0x80070006u32 as i32
            );
            assert_eq!(
                via_name(
                    b"\\\\remote.invalid\\payload\0".as_ptr(),
                    &mut id,
                    out,
                    20,
                    &mut count
                ),
                E_NOTIMPL
            );
            assert_eq!(
                via_wide(
                    to_wide_z(r"\\remote.invalid\payload").as_ptr(),
                    &mut id,
                    out,
                    20,
                    &mut count
                ),
                E_NOTIMPL
            );
            assert_eq!(digest, [0x65; 20]);
        }
    }
}
