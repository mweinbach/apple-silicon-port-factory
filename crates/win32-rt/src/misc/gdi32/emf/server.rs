//! In-process server storage for clipboard metafile conversions. The NT
//! API transports tagged bytes. Only the local-handle constructors parse
//! the image, using the same validated readers as Get/SetEnhMetaFileBits.
//! Tag values follow win32ss/include/ntgdityp.h GDITAG_TYPE_{EMF,MFP}.
//! ABI: ntgdi.h NtGdiCreateServerMetaFile / NtGdiGetServerMetaFileBits.

use super::super::{self as gdi, wmf};
use super::*;
use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock};
use crate::types::HANDLE;
use std::ptr::null_mut;

const EMF: u32 = u32::from_be_bytes(*b"XEFM");
const MFP: u32 = u32::from_be_bytes(*b"_PFM");
const PICTURE_SIZE: usize = 24;

#[derive(Debug, Clone)]
pub(in crate::misc::gdi32) struct ServerMetaFile {
    kind: u32,
    mapping: [u32; 3],
    stream: Arc<Vec<u8>>,
}

fn store(kind: u32, stream: Arc<Vec<u8>>, mapping: [u32; 3]) -> HANDLE {
    let mut objects = objs().lock().unwrap();
    if objects.try_reserve(1).is_err() {
        return fail(NO_MEMORY) as HANDLE;
    }
    let handle = gdi::reserve_object_handle();
    let data = ServerMetaFile {
        kind,
        mapping,
        stream,
    };
    objects.insert(handle, Obj::ServerMetaFile(data));
    handle as HANDLE
}

fn lookup(handle: HANDLE) -> Option<ServerMetaFile> {
    let objects = objs().lock().unwrap();
    match objects.get(&(handle as usize)) {
        Some(Obj::ServerMetaFile(data)) => Some(data.clone()),
        _ => {
            fail(err::ERROR_INVALID_HANDLE);
            None
        }
    }
}

fn capture(kind: u32, data: &[u8], mapping: [u32; 3]) -> HANDLE {
    let mut owned = Vec::new();
    if owned.try_reserve_exact(data.len()).is_err() {
        return fail(NO_MEMORY) as HANDLE;
    }
    owned.extend_from_slice(data);
    store(kind, Arc::new(owned), mapping)
}

pub(crate) unsafe fn create_server_metafile(
    kind: u32,
    size: u32,
    bytes: *const u8,
    mm: u32,
    x: u32,
    y: u32,
) -> HANDLE {
    if !matches!(kind, EMF | MFP) || !(1..=LIMIT).contains(&(size as usize)) {
        return fail(err::ERROR_INVALID_PARAMETER) as HANDLE;
    }
    if !guest::valid(bytes as usize, size as usize, false) {
        return fail(err::ERROR_NOACCESS) as HANDLE;
    }
    capture(
        kind,
        std::slice::from_raw_parts(bytes, size as usize),
        [mm, x, y],
    )
}

pub(crate) unsafe fn get_server_metafile_bits(
    handle: HANDLE,
    size: u32,
    output: *mut u8,
    kind: *mut u32,
    mm: *mut u32,
    x: *mut u32,
    y: *mut u32,
) -> u32 {
    let Some(data) = lookup(handle) else {
        return 0;
    };
    if size == 0 {
        return data.stream.len() as u32;
    }
    if size as usize != data.stream.len() {
        return fail(err::ERROR_INVALID_PARAMETER) as u32;
    }
    let metadata = [kind, mm, x, y];
    if !guest::valid(output as usize, size as usize, true)
        || metadata.iter().any(|&p| !guest::valid(p as usize, 4, true))
    {
        return fail(err::ERROR_NOACCESS) as u32;
    }
    let [mode, width, height] = data.mapping;
    for (dst, v) in metadata.into_iter().zip([data.kind, mode, width, height]) {
        dst.write_unaligned(v);
    }
    std::ptr::copy_nonoverlapping(data.stream.as_ptr(), output, size as usize);
    size
}

pub unsafe extern "win64" fn GdiConvertEnhMetaFile(hemf: usize) -> HANDLE {
    let Some(stream) = enhanced_metafile_bits(hemf) else {
        return null_mut();
    };
    store(EMF, stream, [0; 3])
}

pub unsafe extern "win64" fn GdiConvertMetaFilePict(picture: HANDLE) -> HANDLE {
    if GlobalSize(picture) < PICTURE_SIZE {
        return fail(err::ERROR_INVALID_PARAMETER) as HANDLE;
    }
    let p = GlobalLock(picture).cast::<u8>();
    if p.is_null() {
        return null_mut();
    }
    if !guest::valid(p as usize, PICTURE_SIZE, false) {
        GlobalUnlock(picture);
        return fail(err::ERROR_NOACCESS) as HANDLE;
    }
    let mapping = p.cast::<[u32; 3]>().read_unaligned();
    let file = p.add(16).cast::<usize>().read_unaligned();
    GlobalUnlock(picture);
    let Some(stream) = wmf::metafile_bits(file) else {
        return null_mut();
    };
    capture(MFP, &stream, mapping)
}

pub unsafe extern "win64" fn GdiCreateLocalEnhMetaFile(handle: HANDLE) -> usize {
    let Some(data) = lookup(handle) else {
        return 0;
    };
    if data.kind == EMF {
        return create_enhanced_metafile(data.stream);
    }
    SetWinMetaFileBits(
        data.stream.len() as u32,
        data.stream.as_ptr(),
        0,
        data.mapping.as_ptr().cast(),
    )
}

fn picture_bytes(bits: &[u8]) -> Result<(Vec<u8>, [u32; 3]), u32> {
    if validated_emf_len(bits)? != bits.len() {
        return Err(BAD);
    }
    let px = [dword(bits, 72) as i32, dword(bits, 76) as i32];
    let mm = [dword(bits, 80) as i32, dword(bits, 84) as i32];
    let extent = |at| {
        (dword(bits, at + 8) as i32)
            .checked_sub(dword(bits, at) as i32)
            .map(|v| v as u32)
            .ok_or(BAD)
    };
    let mapping = [8, extent(24)?, extent(28)?];
    let stream = convert::serialize(bits, Some((8, px, mm)), 1)?;
    Ok((stream, mapping))
}

unsafe fn pack_picture(file: usize, mapping: [u32; 3]) -> HANDLE {
    let picture = GlobalAlloc(0x0042, PICTURE_SIZE); // GMEM_MOVEABLE | GMEM_ZEROINIT
    let p = if picture.is_null() {
        null_mut()
    } else {
        GlobalLock(picture).cast::<u8>()
    };
    if p.is_null() {
        if !picture.is_null() {
            GlobalFree(picture);
        }
        wmf::DeleteMetaFile(file);
        return fail(NO_MEMORY) as HANDLE;
    }
    p.cast::<[u32; 3]>().write_unaligned(mapping);
    p.add(16).cast::<usize>().write_unaligned(file);
    GlobalUnlock(picture);
    picture
}

pub unsafe extern "win64" fn GdiCreateLocalMetaFilePict(handle: HANDLE) -> HANDLE {
    let Some(data) = lookup(handle) else {
        return null_mut();
    };
    let (file, mapping) = if data.kind == EMF {
        let (stream, metadata) = match picture_bytes(&data.stream) {
            Ok(value) => value,
            Err(e) => return fail(e) as HANDLE,
        };
        (wmf::create_validated(stream), metadata)
    } else {
        let file = wmf::SetMetaFileBitsEx(data.stream.len() as u32, data.stream.as_ptr());
        (file, data.mapping)
    };
    if file == 0 {
        return null_mut();
    }
    pack_picture(file, mapping)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn immutable_server_payload_size_and_output_preflight() {
        unsafe {
            let mut data = [1u8, 2, 3];
            let h = create_server_metafile(EMF, 3, data.as_ptr(), 7, 900, 1200);
            assert!(!h.is_null());
            data.fill(0xcc);
            let mut out = [0xffu8; 5];
            let dst = out.as_mut_ptr().add(1);
            let mut args = [0xa5u8; 18];
            let p = args.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                get_server_metafile_bits(
                    h,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                3
            );
            assert_eq!(
                get_server_metafile_bits(h, 2, dst, p, p.add(1), p.add(2), p.add(3)),
                0
            );
            assert_eq!(
                get_server_metafile_bits(h, 3, dst, p, p.add(1), p.add(2), null_mut()),
                0
            );
            assert_eq!(out, [0xff; 5]);
            assert_eq!(args, [0xa5; 18]);
            assert_eq!(
                get_server_metafile_bits(h, 3, dst, p, p.add(1), p.add(2), p.add(3)),
                3
            );
            assert_eq!(out, [0xff, 1, 2, 3, 0xff]);
            assert_eq!(p.cast::<[u32; 4]>().read_unaligned(), [EMF, 7, 900, 1200]);
            assert_eq!([args[0], args[17]], [0xa5; 2]);
            // The transport stores bytes without interpreting them. Invalid
            // image data is never published as a parsed local metafile.
            assert_eq!(GdiCreateLocalEnhMetaFile(h), 0);
            assert!(GdiCreateLocalMetaFilePict(h).is_null());
            assert_eq!(gdi::DeleteObject(h as usize), TRUE);
            assert_eq!(
                get_server_metafile_bits(
                    h,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert!(create_server_metafile(0, 1, data.as_ptr(), 1, 0, 0).is_null());
            assert!(create_server_metafile(MFP, 1, null(), 1, 0, 0).is_null());
        }
    }

    #[test]
    fn enhanced_and_picture_handles_round_trip_independently() {
        unsafe {
            let frame = [0i32, 0, 2540, 1270];
            let dc = CreateEnhMetaFileW(0, null(), frame.as_ptr().cast(), null());
            assert_ne!(dc, 0);
            assert_eq!(gdi::Rectangle(dc, 2, 5, 13, 9), TRUE);
            let original = CloseEnhMetaFile(dc);
            let bytes = enhanced_metafile_bits(original).unwrap();
            let server = GdiConvertEnhMetaFile(original);
            assert!(!server.is_null());
            assert_eq!(DeleteEnhMetaFile(original), TRUE);
            let copy = GdiCreateLocalEnhMetaFile(server);
            assert_ne!(copy, original);
            let picture = GdiCreateLocalMetaFilePict(server);
            assert!(!picture.is_null());
            assert_eq!(gdi::DeleteObject(server as usize), TRUE);
            assert_eq!(enhanced_metafile_bits(copy).unwrap(), bytes);
            assert_eq!(DeleteEnhMetaFile(copy), TRUE);
            let p = GlobalLock(picture).cast::<u8>();
            assert_eq!(p.cast::<[i32; 3]>().read_unaligned(), [8, 2540, 1270]);
            let standard = p.add(16).cast::<usize>().read_unaligned();
            GlobalUnlock(picture);
            let other = GdiConvertMetaFilePict(picture);
            assert!(!other.is_null());
            assert!(GlobalFree(picture).is_null());
            assert_eq!(wmf::DeleteMetaFile(standard), TRUE);
            let enhanced = GdiCreateLocalEnhMetaFile(other);
            let local = GdiCreateLocalMetaFilePict(other);
            assert_eq!(gdi::DeleteObject(other as usize), TRUE);
            assert_eq!(enhanced_metafile_bits(enhanced).unwrap(), bytes);
            assert_eq!(DeleteEnhMetaFile(enhanced), TRUE);
            assert!(!local.is_null());
            let p = GlobalLock(local).cast::<u8>();
            assert_eq!(p.cast::<[i32; 3]>().read_unaligned(), [8, 2540, 1270]);
            let second = p.add(16).cast::<usize>().read_unaligned();
            assert_ne!(standard, second);
            GlobalUnlock(local);
            assert!(GlobalFree(local).is_null());
            assert_eq!(wmf::DeleteMetaFile(second), TRUE);
        }
    }
}
