// Adapted from Wine 12.0-rc2 include/vfw.h and
// dlls/avifil32/{avifile,editstream,tmpfile}.c.
// Copyright 1999 Marcus Meissner, 2002-2003 Michael Günnewig,
// LGPL-2.1-or-later.
//! VfW handles are COM interface pointers. Each registry entry owns stable
//! vtable pointers. No guest pointer is dereferenced to recover host state.
//! Secondary interfaces share the primary stream's reference count.

use super::*;
use crate::com::{register_vtable_once, IID_IUnknown};
use std::sync::OnceLock;

pub(super) const IID_AVI_STREAMING: Guid = guid("00020022-0000-0000-c000-000000000046");
const EDIT: usize = std::mem::size_of::<usize>();
const STREAMING: usize = 2 * EDIT;

pub(super) fn file() -> Box<[usize; 2]> {
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    let vtable = register_vtable_once(&TABLE, || {
        [
            query_file as *const () as usize,
            AVIFileAddRef as *const () as usize,
            AVIFileRelease as *const () as usize,
            AVIFileInfoW as *const () as usize,
            AVIFileGetStream as *const () as usize,
            AVIFileCreateStreamW as *const () as usize,
            AVIFileWriteData as *const () as usize,
            AVIFileReadData as *const () as usize,
            AVIFileEndRecord as *const () as usize,
            delete_stream as *const () as usize,
        ]
    });
    Box::new([vtable as usize, persist::vtable()])
}

pub(super) fn stream() -> Box<[usize; 3]> {
    static TABLE: OnceLock<[usize; 14]> = OnceLock::new();
    static EDIT_TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    static STREAMING_TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let base = register_vtable_once(&TABLE, || {
        [
            query_stream as *const () as usize,
            AVIStreamAddRef as *const () as usize,
            AVIStreamRelease as *const () as usize,
            create as *const () as usize,
            AVIStreamInfoW as *const () as usize,
            AVIStreamFindSample as *const () as usize,
            AVIStreamReadFormat as *const () as usize,
            AVIStreamSetFormat as *const () as usize,
            AVIStreamRead as *const () as usize,
            AVIStreamWrite as *const () as usize,
            delete_samples as *const () as usize,
            AVIStreamReadData as *const () as usize,
            AVIStreamWriteData as *const () as usize,
            stream_set_info as *const () as usize,
        ]
    });
    let edit = register_vtable_once(&EDIT_TABLE, || {
        [
            query_secondary::<EDIT> as *const () as usize,
            add_secondary::<EDIT> as *const () as usize,
            release_secondary::<EDIT> as *const () as usize,
            cut as *const () as usize,
            copy as *const () as usize,
            paste as *const () as usize,
            clone as *const () as usize,
            set_info as *const () as usize,
        ]
    });
    let streaming = register_vtable_once(&STREAMING_TABLE, || {
        [
            query_secondary::<STREAMING> as *const () as usize,
            add_secondary::<STREAMING> as *const () as usize,
            release_secondary::<STREAMING> as *const () as usize,
            begin as *const () as usize,
            end as *const () as usize,
        ]
    });
    Box::new([base as usize, edit as usize, streaming as usize])
}

pub(super) unsafe extern "win64" fn query_file(
    this: usize,
    iid: *const Guid,
    out: *mut usize,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    let Some(iid) = crate::com::read_guid(iid) else {
        return E_POINTER;
    };
    let offset = if iid == IID_IUnknown || iid == IID_AVI_FILE {
        0
    } else if persist::supported(this, iid) {
        persist::OFFSET
    } else {
        return E_NOINTERFACE;
    };
    if AVIFileAddRef(this) == 0 {
        return AVIERR_BADHANDLE;
    }
    out.write_unaligned(this + offset);
    S_OK
}

unsafe extern "win64" fn query_stream(this: usize, iid: *const Guid, out: *mut usize) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    let Some(iid) = crate::com::read_guid(iid) else {
        return E_POINTER;
    };
    let offset = if iid == IID_IUnknown || iid == IID_AVI_STREAM {
        0
    } else if iid == IID_AVI_STREAMING {
        if let Err(hr) = handler::check_streaming(this) {
            return hr;
        }
        STREAMING
    } else if iid == IID_AVI_EDIT_STREAM && with_stream(this, |f, _| f.editable()) == Some(true) {
        EDIT
    } else {
        return E_NOINTERFACE;
    };
    if AVIStreamAddRef(this) == 0 {
        return AVIERR_BADHANDLE;
    }
    out.write_unaligned(this + offset);
    S_OK
}

unsafe extern "win64" fn query_secondary<const OFFSET: usize>(
    this: usize,
    iid: *const Guid,
    out: *mut usize,
) -> i32 {
    query_stream(this.wrapping_sub(OFFSET), iid, out)
}

unsafe extern "win64" fn add_secondary<const OFFSET: usize>(this: usize) -> u32 {
    AVIStreamAddRef(this.wrapping_sub(OFFSET))
}

unsafe extern "win64" fn release_secondary<const OFFSET: usize>(this: usize) -> u32 {
    AVIStreamRelease(this.wrapping_sub(OFFSET))
}

unsafe extern "win64" fn begin(this: usize, first: i32, last: i32, rate: i32) -> i32 {
    AVIStreamBeginStreaming(this.wrapping_sub(STREAMING), first, last, rate)
}

unsafe extern "win64" fn end(this: usize) -> i32 {
    AVIStreamEndStreaming(this.wrapping_sub(STREAMING))
}

unsafe extern "win64" fn cut(this: usize, at: *mut i32, len: *mut i32, out: *mut usize) -> i32 {
    EditStreamCut(this.wrapping_sub(EDIT), at, len, out)
}

unsafe extern "win64" fn copy(this: usize, at: *mut i32, len: *mut i32, out: *mut usize) -> i32 {
    EditStreamCopy(this.wrapping_sub(EDIT), at, len, out)
}

unsafe extern "win64" fn paste(
    this: usize,
    at: *mut i32,
    len: *mut i32,
    src: usize,
    first: i32,
    count: i32,
) -> i32 {
    EditStreamPaste(this.wrapping_sub(EDIT), at, len, src, first, count)
}

unsafe extern "win64" fn clone(this: usize, out: *mut usize) -> i32 {
    EditStreamClone(this.wrapping_sub(EDIT), out)
}

unsafe extern "win64" fn set_info(this: usize, info: *const u8, size: i32) -> i32 {
    EditStreamSetInfoW(this.wrapping_sub(EDIT), info, size)
}

unsafe extern "win64" fn stream_set_info(this: usize, info: *const u8, size: i32) -> i32 {
    if stream_for(this).is_some() {
        EditStreamSetInfoW(this, info, size)
    } else {
        handler::invoke(this, 13, &[info as u64, size as u64])
    }
}

unsafe extern "win64" fn create(this: usize, one: isize, two: isize) -> i32 {
    // File-owned IAVIStreams do not support independent initialization.
    // The edit factory also initializes its objects before exposing them.
    if stream_for(this).is_some() {
        AVIERR_UNSUPPORTED
    } else {
        handler::invoke(this, 3, &[one as u64, two as u64])
    }
}

unsafe extern "win64" fn delete_samples(this: usize, mut at: i32, mut len: i32) -> i32 {
    if at < 0 || len < 0 {
        return AVIERR_BADPARAM;
    }
    let Some((file, index)) = stream_for(this) else {
        return handler::invoke(this, 10, &[at as u64, len as u64]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    if state.editable() {
        drop(state);
        return EditStreamCut(this, &mut at, &mut len, std::ptr::null_mut());
    }
    let Some(stream) = state.streams.get(index) else {
        return AVIERR_BADHANDLE;
    };
    let first = (at as u32)
        .saturating_sub(stream.dw_start)
        .min(stream.dw_length);
    let end = (at as u32 + len as u32)
        .saturating_sub(stream.dw_start)
        .min(stream.dw_length);
    if first == end {
        return S_OK;
    }
    if !state.can_write() {
        return AVIERR_READONLY;
    }
    if !state.wave() {
        log::warn!("avifil32!IAVIStream::Delete: use an editable stream for AVI samples");
        return AVIERR_UNSUPPORTED;
    }
    edit::replace_wave(&mut state, first..end, Vec::new())
        .err()
        .unwrap_or(S_OK)
}

unsafe extern "win64" fn delete_stream(this: usize, kind: u32, ordinal: i32) -> i32 {
    if ordinal < 0 {
        return AVIERR_BADPARAM;
    }
    let Some(file) = file_for(this) else {
        return custom_file::invoke(this, 9, &[kind as u64, ordinal as u64]);
    };
    let mut state = file.lock().unwrap_or_else(|e| e.into_inner());
    if state.collection() {
        return AVIERR_UNSUPPORTED;
    }
    if !state.can_write() {
        return AVIERR_READONLY;
    }
    let Some(index) = state
        .streams
        .iter()
        .enumerate()
        .filter(|(_, s)| kind == 0 || s.fcc_type == kind)
        .nth(ordinal as usize)
        .map(|(i, _)| i)
    else {
        return AVIERR_NODATA;
    };
    // Never renumber underneath a retained stream or an in-flight lookup.
    // The file entry and this call must be the only owners.
    if Arc::strong_count(&file) != 2 {
        return AVIERR_UNSUPPORTED;
    }
    let mut offsets = Vec::new();
    if offsets.try_reserve_exact(state.chunks.len() + 1).is_err() {
        return AVIERR_MEMORY;
    }
    let mut kept = 0;
    state.chunks.retain_mut(|chunk| {
        offsets.push(kept);
        if chunk.stream_idx == index {
            return false;
        }
        if chunk.stream_idx > index {
            chunk.stream_idx -= 1;
        }
        kept += 1;
        true
    });
    offsets.push(kept);
    state.streams.remove(index);
    for stream in &mut state.streams {
        for (slot, _) in &mut stream.index {
            *slot = offsets[*slot];
        }
        for change in &mut stream.changes {
            change.slot = offsets[change.slot];
        }
    }
    state.layout.records.retain_mut(|range| {
        *range = offsets[range.start]..offsets[range.end];
        range.start < range.end
    });
    state.layout.next_record = offsets[state.layout.next_record];
    state.dirty = true;
    AVIERR_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw,
    };
    use std::ptr::{null, null_mut};

    #[test]
    fn edit_and_streaming_interfaces_share_a_controlling_unknown_and_refcount() {
        unsafe {
            let mut handle = 0;
            assert_eq!(CreateEditableStream(&mut handle, 0), AVIERR_OK);
            let object = handle as *mut c_void;
            assert_eq!(com_call_add_ref(object), 2);
            let mut edit = null_mut();
            assert_eq!(com_call_qi(object, &IID_AVI_EDIT_STREAM, &mut edit), S_OK);
            assert_ne!(edit, object);
            assert_eq!(com_call_add_ref(edit), 4);
            assert_eq!(com_call_release(edit), 3);
            let mut raw = [0xaau8; 10];
            let result = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(com_call_qi(edit, &IID_IUnknown, result), S_OK);
            assert_eq!(result.read_unaligned(), object);
            assert_eq!(com_call_release(object), 3);
            assert_eq!(com_call_qi(edit, &IID_AVI_FILE, result), E_NOINTERFACE);
            assert!(result.read_unaligned().is_null());
            let mut active = null_mut();
            assert_eq!(com_call_qi(edit, &IID_AVI_STREAMING, &mut active), S_OK);
            assert_eq!(com_call_slot(active, 3, 0, u64::MAX, 1000), AVIERR_OK);
            assert_eq!(
                with_stream(handle, |_, s| s.streaming.is_some()),
                Some(true)
            );
            assert_eq!(com_call_slot(active, 4, 0, 0, 0), AVIERR_OK);
            assert_eq!(
                with_stream(handle, |_, s| s.streaming.is_some()),
                Some(false)
            );
            assert_eq!(com_call_release(active), 3);
            assert_eq!(com_call_slot(edit, 6, result as u64, 0, 0), AVIERR_OK);
            let clone = result.read_unaligned();
            assert_ne!(clone, object);
            assert_eq!(com_call_release(clone), 0);
            assert_eq!((raw[0], raw[9]), (0xaa, 0xaa));
            assert_eq!(AVIStreamRelease(handle), 2);
            assert_eq!(com_call_release(object), 1);
            assert_eq!(com_call_release(edit), 0);
            assert_eq!(AVIStreamAddRef(handle), 0);
        }
    }

    #[test]
    fn native_compressor_keeps_controlling_source_and_rejects_late_encoding_changes() {
        let root = std::env::temp_dir().join(format!("win32_avi_adapter_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviAdapter", &root);
        let file = open_avi_file(r"V:\AviAdapter\direct.avi", OF_CREATE, null()).unwrap();
        let mut fields = [0u8; 140];
        fields[..8].copy_from_slice(b"vidsDIB ");
        fields[20..24].copy_from_slice(&1u32.to_le_bytes());
        fields[24..28].copy_from_slice(&25u32.to_le_bytes());
        let mut raw = [0u8; 17];
        let mut bitmap = [0u8; 40];
        bitmap[..4].copy_from_slice(&40u32.to_le_bytes());
        bitmap[4..8].copy_from_slice(&1i32.to_le_bytes());
        bitmap[8..12].copy_from_slice(&1i32.to_le_bytes());
        bitmap[12..16].copy_from_slice(&[1, 0, 24, 0]);
        let (mut source, mut adapter, mut same) = (0, 0, 0);
        unsafe {
            let class = raw.as_mut_ptr().add(1);
            assert_eq!(
                AVIFileCreateStreamA(file, &mut source, fields.as_ptr()),
                S_OK
            );
            raw[1..].copy_from_slice(&CLSID_ACM_STREAM.to_bytes());
            assert_eq!(
                AVIMakeCompressedStream(&mut adapter, source, null(), class),
                AVIERR_NOCOMPRESSOR
            );
            assert_eq!(adapter, 0);
            raw[1..].copy_from_slice(&CLSID_ICM_STREAM.to_bytes());
            assert_eq!(
                AVIMakeCompressedStream(&mut adapter, source, null(), class),
                S_OK
            );
            assert_ne!(source, adapter);
            assert_eq!(AVIStreamRelease(source), 1);
            assert_eq!(AVIFileGetStream(file, &mut same, FCC_VIDS, 0), S_OK);
            assert_eq!(same, source);
            bitmap[16..20].copy_from_slice(b"TEST");
            assert_eq!(
                AVIStreamSetFormat(adapter, 0, bitmap.as_ptr(), 40),
                AVIERR_NOCOMPRESSOR
            );
            assert_eq!(AVIStreamSetFormat(same, 0, bitmap.as_ptr(), 40), S_OK);
            assert_eq!(
                AVIStreamWrite(
                    adapter,
                    0,
                    1,
                    b"shot".as_ptr(),
                    4,
                    AVIIF_KEYFRAME,
                    null_mut(),
                    null_mut()
                ),
                AVIERR_NOCOMPRESSOR
            );
            assert_eq!(AVIStreamLength(same), 0);
            let mut format = [0u8; 40];
            let mut size = 40;
            assert_eq!(
                AVIStreamReadFormat(same, 0, format.as_mut_ptr(), &mut size),
                S_OK
            );
            assert_eq!(format, bitmap);
            assert_eq!(AVIStreamRelease(same), 1);
            assert_eq!(AVIStreamRelease(adapter), 0);
            assert_eq!(AVIStreamAddRef(source), 0);
            assert_eq!(AVIFileRelease(file), 0);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn direct_file_and_stream_calls_rebuild_indices_after_stream_deletion() {
        let root = std::env::temp_dir().join(format!("win32_avi_com_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\AviCom", &root);
        let mut file = 0;
        let mut stream = 0usize;
        let mut fields = [0u8; 205];
        fields[1..5].copy_from_slice(b"vids");
        fields[5..9].copy_from_slice(b"DIB ");
        fields[21..25].copy_from_slice(&1u32.to_le_bytes());
        fields[25..29].copy_from_slice(&24u32.to_le_bytes());
        unsafe {
            assert_eq!(
                AVIFileOpenA(
                    &mut file,
                    b"V:\\AviCom\\direct.avi\0".as_ptr(),
                    OF_CREATE,
                    null()
                ),
                AVIERR_OK
            );
            let object = file as *mut c_void;
            let mut unk = null_mut();
            assert_eq!(com_call_qi(object, &IID_AVI_FILE, &mut unk), S_OK);
            assert_eq!(object, unk);
            assert_eq!(com_call_release(unk), 1);
            let out = std::ptr::addr_of_mut!(stream) as u64;
            for n in 0u8..2 {
                assert_eq!(
                    com_call_slot(object, 5, out, fields.as_ptr().add(1) as u64, 0),
                    AVIERR_OK
                );
                let s = stream as *mut c_void;
                assert_eq!(com_call_qi(s, &IID_AVI_STREAM, &mut unk), S_OK);
                assert_eq!(unk, s);
                assert_eq!(com_call_release(unk), 1);
                assert_eq!(
                    com_call_qi(s, &IID_AVI_EDIT_STREAM, &mut unk),
                    E_NOINTERFACE
                );
                assert_eq!(
                    com_call_slot(object, 9, FCC_VIDS as u64, 0, 0),
                    AVIERR_UNSUPPORTED
                );
                let mut header = [0u8; 40];
                header[..4].copy_from_slice(&40u32.to_le_bytes());
                header[4..8].copy_from_slice(&1u32.to_le_bytes());
                header[8..12].copy_from_slice(&1u32.to_le_bytes());
                header[12..16].copy_from_slice(&[1, 0, 24, 0]);
                let data = [n, n, n, 0];
                let write = [
                    u64::MAX,
                    1,
                    data.as_ptr() as u64,
                    4,
                    AVIIF_KEYFRAME as u64,
                    0,
                    0,
                ];
                assert_eq!(
                    com_call_slot_raw(s, 9, &write).unwrap() as i32,
                    AVIERR_BADFORMAT
                );
                assert_eq!(com_call_slot(s, 7, 0, header.as_ptr() as u64, 40), S_OK);
                let mut invalid = write;
                invalid[1] = 2;
                assert_eq!(
                    com_call_slot_raw(s, 9, &invalid).unwrap() as i32,
                    AVIERR_UNSUPPORTED
                );
                invalid = write;
                invalid[4] = 0x20;
                assert_eq!(
                    com_call_slot_raw(s, 9, &invalid).unwrap() as i32,
                    AVIERR_UNSUPPORTED
                );
                assert_eq!(AVIStreamLength(stream), 0);
                assert_eq!(com_call_slot_raw(s, 9, &write).unwrap() as i32, AVIERR_OK);
                assert_eq!(com_call_slot(s, 10, 0, 1, 0), AVIERR_UNSUPPORTED);
                assert_eq!(AVIStreamLength(stream), 1);
                assert_eq!(com_call_slot(object, 8, 0, 0, 0), AVIERR_OK);
                assert_eq!(com_call_release(s), 0);
            }
            assert_eq!(
                com_call_slot(object, 9, FCC_AUDS as u64, 0, 0),
                AVIERR_NODATA
            );
            assert_eq!(com_call_slot(object, 9, FCC_VIDS as u64, 0, 0), AVIERR_OK);
            assert_eq!(com_call_slot(object, 4, out, FCC_VIDS as u64, 0), AVIERR_OK);
            let s = stream as *mut c_void;
            let mut data = [0xccu8; 6];
            let read = [0, 1, data.as_mut_ptr().add(1) as u64, 4, 0, 0];
            assert_eq!(com_call_slot_raw(s, 8, &read).unwrap() as i32, AVIERR_OK);
            assert_eq!(data, [0xcc, 1, 1, 1, 0, 0xcc]);
            assert_eq!(com_call_release(s), 0);
            assert_eq!(com_call_release(object), 0);
            let parsed = parse_riff_avi(&std::fs::read(root.join("direct.avi")).unwrap()).unwrap();
            assert_eq!(parsed.streams.len(), 1);
            assert_eq!(parsed.chunks[0].stream_idx, 0);
            assert_eq!(parsed.layout.records, [0..1]);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
