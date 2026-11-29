// Ported from Wine 11.23 dlls/windowscodecs/ (LGPL-2.1-or-later)
//! Core WIC COM objects: IWICStream, IWICPalette, IWICColorContext, IWICBitmap,
//! IWICBitmapLock, IWICFormatConverter, IWICBitmapScaler, IWICBitmapFlipRotator,
//! IWICBitmapClipper, IWICColorTransform, IPropertyBag2, IWICMetadataQueryReader.

#![allow(non_snake_case, dead_code)]

use super::abi::*;
use super::convert::{can_convert, convert_buffer, scale_image, KnownFormat};
use crate::com::{
    com_add_ref, com_call_slot, com_release, qi_helper, read_guid, register_vtable_once,
    write_guid, write_null_out, ComObj, ComPtr, Guid, IID_ISequentialStream, IID_IStream,
};
use crate::strings::from_wide;
use crate::types::*;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ============================================================================
// IWICStream (18 vtable slots)
// ============================================================================

enum StreamBacking {
    Uninitialized,
    Memory {
        ptr: *mut u8,
        len: usize,
        pos: usize,
    },
    OwnedVec {
        data: Vec<u8>,
        pos: usize,
        writable: bool,
    },
    File {
        file: File,
        writable: bool,
    },
    SubStream {
        inner: Arc<ComPtr>,
        base_offset: u64,
        max_size: u64,
        pos: u64,
    },
}

unsafe impl Send for StreamBacking {}

pub struct StreamInner {
    backing: Mutex<StreamBacking>,
}

type PStream = *mut ComObj<StreamInner>;

fn resolve_host_path(win_path: &str) -> PathBuf {
    if std::path::Path::new(win_path).exists() {
        PathBuf::from(win_path)
    } else if let Some(p) = crate::path::to_host(win_path) {
        p
    } else {
        PathBuf::from(win_path)
    }
}

unsafe extern "win64" fn wic_stream_qi(
    this: PStream,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISequentialStream, IID_IStream, IID_IWICStream])
}

unsafe extern "win64" fn wic_stream_read(
    this: PStream,
    pv: *mut u8,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return E_INVALIDARG;
    }
    if !pcb_read.is_null() {
        std::ptr::write_unaligned(pcb_read, 0);
    }
    let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *guard {
        StreamBacking::Uninitialized => WINCODEC_ERR_NOTINITIALIZED,
        StreamBacking::Memory { ptr, len, pos } => {
            let avail = len.saturating_sub(*pos);
            let n = (cb as usize).min(avail);
            if n > 0 {
                std::ptr::copy_nonoverlapping(ptr.add(*pos), pv, n);
                *pos += n;
            }
            if !pcb_read.is_null() {
                std::ptr::write_unaligned(pcb_read, n as u32);
            }
            S_OK
        }
        StreamBacking::OwnedVec { data, pos, .. } => {
            let avail = data.len().saturating_sub(*pos);
            let n = (cb as usize).min(avail);
            if n > 0 {
                std::ptr::copy_nonoverlapping(data.as_ptr().add(*pos), pv, n);
                *pos += n;
            }
            if !pcb_read.is_null() {
                std::ptr::write_unaligned(pcb_read, n as u32);
            }
            S_OK
        }
        StreamBacking::File { file, .. } => {
            const CHUNK: usize = 64 * 1024;
            let mut tmp = [0u8; CHUNK];
            let mut total = 0usize;
            let want = cb as usize;
            while total < want {
                let step = (want - total).min(CHUNK);
                match file.read(&mut tmp[..step]) {
                    Ok(0) => break,
                    Ok(n) => {
                        std::ptr::copy_nonoverlapping(tmp.as_ptr(), pv.add(total), n);
                        total += n;
                    }
                    Err(_) => return WINCODEC_ERR_STREAMREAD,
                }
            }
            if !pcb_read.is_null() {
                std::ptr::write_unaligned(pcb_read, total as u32);
            }
            S_OK
        }
        StreamBacking::SubStream {
            inner,
            base_offset,
            max_size,
            pos,
        } => {
            let inner = Arc::clone(inner);
            let remain = max_size.saturating_sub(*pos);
            let to_read = (cb as u64).min(remain) as usize;
            let seek_pos = base_offset.saturating_add(*pos);
            drop(guard);
            if to_read == 0 {
                return S_OK;
            }
            let hr = istream_seek(inner.as_ptr(), seek_pos as i64, STREAM_SEEK_SET, None);
            if hr < 0 {
                return hr;
            }
            const CHUNK: usize = 64 * 1024;
            let mut tmp = [0u8; CHUNK];
            let mut total = 0usize;
            while total < to_read {
                let step = (to_read - total).min(CHUNK);
                let n = match istream_read(inner.as_ptr(), &mut tmp[..step]) {
                    Ok(n) => n,
                    Err(e) => return e,
                };
                if n == 0 {
                    break;
                }
                std::ptr::copy_nonoverlapping(tmp.as_ptr(), pv.add(total), n);
                total += n;
            }
            {
                let mut guard2 = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
                if let StreamBacking::SubStream { pos, .. } = &mut *guard2 {
                    *pos = pos.saturating_add(total as u64);
                }
            }
            if !pcb_read.is_null() {
                std::ptr::write_unaligned(pcb_read, total as u32);
            }
            S_OK
        }
    }
}

unsafe extern "win64" fn wic_stream_write(
    this: PStream,
    pv: *const u8,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if this.is_null() || (cb > 0 && pv.is_null()) {
        return E_INVALIDARG;
    }
    if !pcb_written.is_null() {
        std::ptr::write_unaligned(pcb_written, 0);
    }
    let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *guard {
        StreamBacking::Uninitialized => WINCODEC_ERR_NOTINITIALIZED,
        StreamBacking::Memory { ptr, len, pos } => {
            let n = cb as usize;
            if n > len.saturating_sub(*pos) {
                return STG_E_MEDIUMFULL;
            }
            if n > 0 {
                std::ptr::copy_nonoverlapping(pv, ptr.add(*pos), n);
                *pos += n;
            }
            if !pcb_written.is_null() {
                std::ptr::write_unaligned(pcb_written, n as u32);
            }
            S_OK
        }
        StreamBacking::OwnedVec { data, pos, writable } => {
            if !*writable {
                return hresult_from_win32(crate::types::err::ERROR_ACCESS_DENIED);
            }
            let n = cb as usize;
            let end = pos.saturating_add(n);
            if end > data.len() {
                data.resize(end, 0);
            }
            if n > 0 {
                std::ptr::copy_nonoverlapping(pv, data.as_mut_ptr().add(*pos), n);
                *pos = end;
            }
            if !pcb_written.is_null() {
                std::ptr::write_unaligned(pcb_written, n as u32);
            }
            S_OK
        }
        StreamBacking::File { file, writable } => {
            if !*writable {
                return hresult_from_win32(crate::types::err::ERROR_ACCESS_DENIED);
            }
            let slice = if cb > 0 {
                std::slice::from_raw_parts(pv, cb as usize)
            } else {
                &[]
            };
            match file.write(slice) {
                Ok(n) => {
                    if !pcb_written.is_null() {
                        std::ptr::write_unaligned(pcb_written, n as u32);
                    }
                    S_OK
                }
                Err(_) => WINCODEC_ERR_STREAMWRITE,
            }
        }
        StreamBacking::SubStream { inner, base_offset, max_size, pos } => {
            let inner = Arc::clone(inner);
            let remain = max_size.saturating_sub(*pos);
            if (cb as u64) > remain {
                drop(guard);
                return STG_E_MEDIUMFULL;
            }
            let seek_pos = base_offset.saturating_add(*pos);
            drop(guard);
            let hr = istream_seek(inner.as_ptr(), seek_pos as i64, STREAM_SEEK_SET, None);
            if hr < 0 {
                return hr;
            }
            let mut written = 0u32;
            let hr = com_call_slot(
                inner.as_ptr(),
                4,
                pv as u64,
                cb as u64,
                &mut written as *mut u32 as u64,
            );
            if hr < 0 {
                return hr;
            }
            {
                let mut guard2 = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
                if let StreamBacking::SubStream { pos, .. } = &mut *guard2 {
                    *pos = pos.saturating_add(written as u64);
                }
            }
            if !pcb_written.is_null() {
                std::ptr::write_unaligned(pcb_written, written);
            }
            S_OK
        }
    }
}

unsafe extern "win64" fn wic_stream_seek(
    this: PStream,
    dlib_move: i64,
    dw_origin: u32,
    plib_new_pos: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *guard {
        StreamBacking::Uninitialized => WINCODEC_ERR_NOTINITIALIZED,
        StreamBacking::Memory { len, pos, .. } => {
            let base: i128 = match dw_origin {
                STREAM_SEEK_SET => 0,
                STREAM_SEEK_CUR => *pos as i128,
                STREAM_SEEK_END => *len as i128,
                _ => return E_INVALIDARG,
            };
            let next = base + dlib_move as i128;
            if next < 0 || next > *len as i128 {
                return E_INVALIDARG;
            }
            *pos = next as usize;
            if !plib_new_pos.is_null() {
                std::ptr::write_unaligned(plib_new_pos, *pos as u64);
            }
            S_OK
        }
        StreamBacking::OwnedVec { data, pos, .. } => {
            let base: i128 = match dw_origin {
                STREAM_SEEK_SET => 0,
                STREAM_SEEK_CUR => *pos as i128,
                STREAM_SEEK_END => data.len() as i128,
                _ => return E_INVALIDARG,
            };
            let next = base + dlib_move as i128;
            if next < 0 || next > data.len() as i128 {
                return E_INVALIDARG;
            }
            *pos = next as usize;
            if !plib_new_pos.is_null() {
                std::ptr::write_unaligned(plib_new_pos, *pos as u64);
            }
            S_OK
        }
        StreamBacking::File { file, .. } => {
            let sf = match dw_origin {
                STREAM_SEEK_SET => {
                    if dlib_move < 0 {
                        return E_INVALIDARG;
                    }
                    SeekFrom::Start(dlib_move as u64)
                }
                STREAM_SEEK_CUR => SeekFrom::Current(dlib_move),
                STREAM_SEEK_END => SeekFrom::End(dlib_move),
                _ => return E_INVALIDARG,
            };
            match file.seek(sf) {
                Ok(p) => {
                    if !plib_new_pos.is_null() {
                        std::ptr::write_unaligned(plib_new_pos, p);
                    }
                    S_OK
                }
                Err(_) => E_INVALIDARG,
            }
        }
        StreamBacking::SubStream { max_size, pos, .. } => {
            let base: i128 = match dw_origin {
                STREAM_SEEK_SET => 0,
                STREAM_SEEK_CUR => *pos as i128,
                STREAM_SEEK_END => *max_size as i128,
                _ => return E_INVALIDARG,
            };
            let next = base + dlib_move as i128;
            if next < 0 || next > *max_size as i128 {
                return E_INVALIDARG;
            }
            *pos = next as u64;
            if !plib_new_pos.is_null() {
                std::ptr::write_unaligned(plib_new_pos, *pos);
            }
            S_OK
        }
    }
}

unsafe extern "win64" fn wic_stream_set_size(this: PStream, new_size: u64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *guard {
        StreamBacking::Uninitialized => WINCODEC_ERR_NOTINITIALIZED,
        StreamBacking::File { file, writable } => {
            if !*writable {
                return hresult_from_win32(crate::types::err::ERROR_ACCESS_DENIED);
            }
            if file.set_len(new_size).is_ok() { S_OK } else { E_FAIL }
        }
        StreamBacking::OwnedVec { data, writable, .. } => {
            if !*writable {
                return hresult_from_win32(crate::types::err::ERROR_ACCESS_DENIED);
            }
            if new_size > MAX_STREAM_BYTES as u64 {
                return E_OUTOFMEMORY;
            }
            data.resize(new_size as usize, 0);
            S_OK
        }
        _ => E_NOTIMPL,
    }
}

unsafe extern "win64" fn wic_stream_copy_to(
    _this: PStream,
    _pstm: *mut c_void,
    _cb: u64,
    _pcb_read: *mut u64,
    _pcb_written: *mut u64,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wic_stream_commit(this: PStream, _flags: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *guard {
        StreamBacking::Uninitialized => WINCODEC_ERR_NOTINITIALIZED,
        StreamBacking::File { file, writable } if *writable => {
            let _ = file.flush();
            S_OK
        }
        _ => S_OK,
    }
}

unsafe extern "win64" fn wic_stream_revert(_this: PStream) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wic_stream_lock_region(
    _this: PStream,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wic_stream_unlock_region(
    _this: PStream,
    _offset: u64,
    _cb: u64,
    _lock_type: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn wic_stream_stat(
    this: PStream,
    pstatstg: *mut STATSTG,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || pstatstg.is_null() {
        return E_INVALIDARG;
    }
    let guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    let size = match &*guard {
        StreamBacking::Uninitialized => return WINCODEC_ERR_NOTINITIALIZED,
        StreamBacking::Memory { len, .. } => *len as u64,
        StreamBacking::OwnedVec { data, .. } => data.len() as u64,
        StreamBacking::File { file, .. } => match file.metadata() {
            Ok(m) => m.len(),
            Err(_) => return E_FAIL,
        },
        StreamBacking::SubStream { max_size, .. } => *max_size,
    };
    let mut st = STATSTG::default();
    st.type_ = STGTY_STREAM;
    st.cbSize = size;
    std::ptr::write_unaligned(pstatstg, st);
    S_OK
}

unsafe extern "win64" fn wic_stream_clone(_this: PStream, ppstm: *mut *mut c_void) -> HRESULT {
    write_null_out(ppstm);
    E_NOTIMPL
}

unsafe extern "win64" fn wic_stream_init_from_istream(
    this: PStream,
    p_istream: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_istream.is_null() {
        return E_INVALIDARG;
    }
    let sz = istream_size(p_istream).unwrap_or(u64::MAX);
    wic_stream_init_from_istream_region(this, p_istream, 0, sz)
}

unsafe extern "win64" fn wic_stream_init_from_filename(
    this: PStream,
    wz_filename: LPCWSTR,
    dw_access_mode: u32,
) -> HRESULT {
    if this.is_null() || wz_filename.is_null() {
        return E_INVALIDARG;
    }
    let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*guard, StreamBacking::Uninitialized) {
        return WINCODEC_ERR_WRONGSTATE;
    }
    let win_path = from_wide(wz_filename);
    if win_path.is_empty() {
        return E_INVALIDARG;
    }
    let host_path = resolve_host_path(&win_path);
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    let writable = (dw_access_mode & GENERIC_WRITE) != 0;
    let readable = (dw_access_mode & GENERIC_READ) != 0 || !writable;

    let file_res = if writable {
        OpenOptions::new()
            .read(readable)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&host_path)
    } else {
        OpenOptions::new().read(true).open(&host_path)
    };
    match file_res {
        Ok(file) => {
            *guard = StreamBacking::File { file, writable };
            S_OK
        }
        Err(e) => {
            let code = e.raw_os_error().map(errno_to_win32).unwrap_or(crate::types::err::ERROR_FILE_NOT_FOUND);
            hresult_from_win32(code)
        }
    }
}

unsafe extern "win64" fn wic_stream_init_from_memory(
    this: PStream,
    pb_buffer: *mut u8,
    cb_buffer_size: u32,
) -> HRESULT {
    if this.is_null() || pb_buffer.is_null() {
        return E_INVALIDARG;
    }
    let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*guard, StreamBacking::Uninitialized) {
        return WINCODEC_ERR_WRONGSTATE;
    }
    *guard = StreamBacking::Memory {
        ptr: pb_buffer,
        len: cb_buffer_size as usize,
        pos: 0,
    };
    S_OK
}

unsafe extern "win64" fn wic_stream_init_from_istream_region(
    this: PStream,
    p_istream: *mut c_void,
    ul_offset: u64,
    ul_max_size: u64,
) -> HRESULT {
    if this.is_null() || p_istream.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_istream).map(Arc::new) else {
        return E_INVALIDARG;
    };
    {
        let mut guard = ComObj::inner(this).backing.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*guard, StreamBacking::Uninitialized) {
            drop(guard);
            drop(retained);
            return WINCODEC_ERR_WRONGSTATE;
        }
        *guard = StreamBacking::SubStream {
            inner: retained,
            base_offset: ul_offset,
            max_size: ul_max_size,
            pos: 0,
        };
    }
    S_OK
}

pub fn wic_stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wic_stream_qi as *const () as usize,
            com_add_ref::<StreamInner> as *const () as usize,
            com_release::<StreamInner> as *const () as usize,
            wic_stream_read as *const () as usize,
            wic_stream_write as *const () as usize,
            wic_stream_seek as *const () as usize,
            wic_stream_set_size as *const () as usize,
            wic_stream_copy_to as *const () as usize,
            wic_stream_commit as *const () as usize,
            wic_stream_revert as *const () as usize,
            wic_stream_lock_region as *const () as usize,
            wic_stream_unlock_region as *const () as usize,
            wic_stream_stat as *const () as usize,
            wic_stream_clone as *const () as usize,
            wic_stream_init_from_istream as *const () as usize,
            wic_stream_init_from_filename as *const () as usize,
            wic_stream_init_from_memory as *const () as usize,
            wic_stream_init_from_istream_region as *const () as usize,
        ]
    })
}

pub fn new_wic_stream() -> *mut c_void {
    ComObj::new(
        wic_stream_vtbl(),
        StreamInner {
            backing: Mutex::new(StreamBacking::Uninitialized),
        },
    ) as *mut c_void
}

pub fn new_wic_stream_from_vec(data: Vec<u8>, writable: bool) -> *mut c_void {
    ComObj::new(
        wic_stream_vtbl(),
        StreamInner {
            backing: Mutex::new(StreamBacking::OwnedVec {
                data,
                pos: 0,
                writable,
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICPalette (13 vtable slots)
// ============================================================================

struct PaletteState {
    palette_type: u32,
    colors: Vec<u32>,
}

pub struct PaletteInner {
    state: Mutex<PaletteState>,
}

type PPalette = *mut ComObj<PaletteInner>;

fn generate_predefined_palette(palette_type: u32, add_transparent: bool) -> Result<Vec<u32>, HRESULT> {
    const HALFTONE_EXTRA: [u32; 8] = [
        0x00C0_C0C0, 0x0080_8080, 0x0080_0000, 0x0000_8000,
        0x0000_0080, 0x0080_8000, 0x0080_0080, 0x0000_8080,
    ];
    let mut colors = Vec::new();
    match palette_type {
        WICBitmapPaletteTypeFixedBW => {
            colors.push(0xFF00_0000);
            colors.push(0xFFFF_FFFF);
        }
        WICBitmapPaletteTypeFixedGray4 => {
            colors.extend_from_slice(&[0xFF00_0000, 0xFF55_5555, 0xFFAA_AAAA, 0xFFFF_FFFF]);
        }
        WICBitmapPaletteTypeFixedGray16 => {
            for i in 0..16u32 {
                let v = i * 17;
                colors.push(0xFF00_0000 | (v << 16) | (v << 8) | v);
            }
        }
        WICBitmapPaletteTypeFixedGray256 => {
            for i in 0..256u32 {
                colors.push(0xFF00_0000 | (i << 16) | (i << 8) | i);
            }
        }
        WICBitmapPaletteTypeFixedHalftone8 => {
            for i in 0..8u32 {
                let mut c = 0xFF00_0000u32;
                if (i & 1) != 0 { c |= 0xFF; }
                if (i & 2) != 0 { c |= 0xFF00; }
                if (i & 4) != 0 { c |= 0xFF0000; }
                colors.push(c);
            }
            for &e in &HALFTONE_EXTRA {
                colors.push(0xFF00_0000 | e);
            }
            if add_transparent {
                colors.push(0);
            }
        }
        WICBitmapPaletteTypeFixedHalftone27 => {
            const V: [u32; 3] = [0x00, 0x80, 0xFF];
            for i in 0..27usize {
                colors.push(0xFF00_0000 | V[i % 3] | (V[(i / 3) % 3] << 8) | (V[(i / 9) % 3] << 16));
            }
            colors.push(0xFFC0_C0C0);
            if add_transparent {
                colors.push(0);
            }
        }
        WICBitmapPaletteTypeFixedHalftone64 => {
            const V: [u32; 4] = [0x00, 0x55, 0xAA, 0xFF];
            for i in 0..64usize {
                colors.push(0xFF00_0000 | V[i % 4] | (V[(i / 4) % 4] << 8) | (V[(i / 16) % 4] << 16));
            }
            for &e in &HALFTONE_EXTRA {
                colors.push(0xFF00_0000 | e);
            }
            if add_transparent {
                colors.push(0);
            }
        }
        WICBitmapPaletteTypeFixedHalftone125 => {
            const V: [u32; 5] = [0x00, 0x40, 0x80, 0xBF, 0xFF];
            for i in 0..125usize {
                colors.push(0xFF00_0000 | V[i % 5] | (V[(i / 5) % 5] << 8) | (V[(i / 25) % 5] << 16));
            }
            colors.push(0xFFC0_C0C0);
            if add_transparent {
                colors.push(0);
            }
        }
        WICBitmapPaletteTypeFixedHalftone216 => {
            const V: [u32; 6] = [0x00, 0x33, 0x66, 0x99, 0xCC, 0xFF];
            for i in 0..216usize {
                colors.push(0xFF00_0000 | V[i % 6] | (V[(i / 6) % 6] << 8) | (V[(i / 36) % 6] << 16));
            }
            for &e in &HALFTONE_EXTRA {
                colors.push(0xFF00_0000 | e);
            }
            if add_transparent {
                colors.push(0);
            }
        }
        WICBitmapPaletteTypeFixedHalftone252 => {
            const RB: [u32; 6] = [0x00, 0x33, 0x66, 0x99, 0xCC, 0xFF];
            const G: [u32; 7] = [0x00, 0x2B, 0x55, 0x80, 0xAA, 0xD5, 0xFF];
            for i in 0..252usize {
                colors.push(0xFF00_0000 | RB[i % 6] | (G[(i / 6) % 7] << 8) | (RB[(i / 42) % 6] << 16));
            }
            if add_transparent {
                colors.push(0);
            }
        }
        WICBitmapPaletteTypeFixedHalftone256 => {
            const B: [u32; 4] = [0x00, 0x55, 0xAA, 0xFF];
            const GR: [u32; 8] = [0x00, 0x24, 0x49, 0x6D, 0x92, 0xB6, 0xDB, 0xFF];
            for i in 0..256usize {
                colors.push(0xFF00_0000 | B[i % 4] | (GR[(i / 4) % 8] << 8) | (GR[(i / 32) % 8] << 16));
            }
            if add_transparent {
                colors[255] = 0;
            }
        }
        _ => return Err(E_INVALIDARG),
    }
    Ok(colors)
}

unsafe extern "win64" fn pal_qi(
    this: PPalette,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICPalette])
}

unsafe extern "win64" fn pal_init_predefined(
    this: PPalette,
    palette_type: u32,
    add_transparent: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let colors = match generate_predefined_palette(palette_type, add_transparent != 0) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.palette_type = palette_type;
    st.colors = colors;
    S_OK
}

unsafe extern "win64" fn pal_init_custom(
    this: PPalette,
    p_colors: *const u32,
    color_count: u32,
) -> HRESULT {
    if this.is_null() || (color_count > 0 && p_colors.is_null()) {
        return E_INVALIDARG;
    }
    let mut colors = Vec::with_capacity(color_count as usize);
    for i in 0..(color_count as usize) {
        colors.push(std::ptr::read_unaligned(p_colors.add(i)));
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.palette_type = WICBitmapPaletteTypeCustom;
    st.colors = colors;
    S_OK
}

unsafe extern "win64" fn pal_init_from_bitmap(
    this: PPalette,
    p_surface: *mut c_void,
    color_count: u32,
    add_transparent: BOOL,
) -> HRESULT {
    if this.is_null() || p_surface.is_null() || color_count == 0 || color_count > 256 {
        return E_INVALIDARG;
    }
    let (w, h) = match source_get_size(p_surface) {
        Ok(sz) => sz,
        Err(hr) => return hr,
    };
    if w == 0 || h == 0 {
        return E_INVALIDARG;
    }
    let src_fmt = match source_get_pixel_format(p_surface) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let Some(src_bpp) = pixel_format_bpp(&src_fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let src_stride = match packed_row_bytes(w, src_bpp) {
        Some(s) => s,
        None => return E_INVALIDARG,
    };
    let src_len = match checked_image_buf_len(src_stride as usize, h as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let src_len_u32 = match u32::try_from(src_len) {
        Ok(n) => n,
        Err(_) => return WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    };
    let mut src_buf = vec![0u8; src_len];
    let hr = source_copy_pixels(p_surface, std::ptr::null(), src_stride, src_len_u32, src_buf.as_mut_ptr());
    if hr < 0 {
        return hr;
    }
    let src_pal = extract_palette_from_source(p_surface);
    let Some(bgra_stride) = w.checked_mul(4) else {
        return WINCODEC_ERR_IMAGESIZEOUTOFRANGE;
    };
    let bgra_len = match checked_image_buf_len(bgra_stride as usize, h as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let mut bgra = vec![0u8; bgra_len];
    if let Err(hr) = convert_buffer(
        &src_fmt,
        &src_buf,
        src_stride,
        &src_pal,
        &GUID_WICPixelFormat32bppBGRA,
        &mut bgra,
        bgra_stride,
        &[],
        w,
        h,
        0.0,
    ) {
        return hr;
    }

    // Build quantized popularity/median palette up to color_count entries (reserving 1 if add_transparent).
    let target = if add_transparent != 0 {
        (color_count - 1) as usize
    } else {
        color_count as usize
    };
    let mut counts: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for px in bgra.chunks_exact(4) {
        let key = 0xFF00_0000u32 | ((px[2] as u32) << 16) | ((px[1] as u32) << 8) | (px[0] as u32);
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut entries: Vec<(u32, usize)> = counts.into_iter().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut colors: Vec<u32> = entries.into_iter().take(target).map(|(c, _)| c).collect();
    if add_transparent != 0 {
        colors.push(0);
    }

    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.palette_type = WICBitmapPaletteTypeMedianCut;
    st.colors = colors;
    S_OK
}

unsafe extern "win64" fn pal_init_from_palette(
    this: PPalette,
    p_palette: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_palette.is_null() {
        return E_INVALIDARG;
    }
    if this as *mut c_void == p_palette {
        return S_OK;
    }
    let mut count = 0u32;
    let hr = com_call_slot(p_palette, 8, &mut count as *mut u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let mut ptype = WICBitmapPaletteTypeCustom;
    let _ = com_call_slot(p_palette, 7, &mut ptype as *mut u32 as u64, 0, 0);
    let mut colors = vec![0u32; count as usize];
    if count > 0 {
        let mut actual = 0u32;
        let hr = com_call_slot(
            p_palette,
            9,
            count as u64,
            colors.as_mut_ptr() as u64,
            &mut actual as *mut u32 as u64,
        );
        if hr < 0 {
            return hr;
        }
        colors.truncate(actual as usize);
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.palette_type = ptype;
    st.colors = colors;
    S_OK
}

unsafe extern "win64" fn pal_get_type(this: PPalette, p_type: *mut u32) -> HRESULT {
    if this.is_null() || p_type.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_type, st.palette_type);
    S_OK
}

unsafe extern "win64" fn pal_get_color_count(this: PPalette, p_count: *mut u32) -> HRESULT {
    if this.is_null() || p_count.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_count, st.colors.len() as u32);
    S_OK
}

unsafe extern "win64" fn pal_get_colors(
    this: PPalette,
    color_count: u32,
    p_colors: *mut u32,
    pc_actual: *mut u32,
) -> HRESULT {
    if this.is_null() || p_colors.is_null() || pc_actual.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let n = (color_count as usize).min(st.colors.len());
    for i in 0..n {
        std::ptr::write_unaligned(p_colors.add(i), st.colors[i]);
    }
    std::ptr::write_unaligned(pc_actual, n as u32);
    S_OK
}

unsafe extern "win64" fn pal_is_black_white(this: PPalette, pf: *mut BOOL) -> HRESULT {
    if this.is_null() || pf.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let bw = st.colors.len() == 2
        && ((st.colors[0] == 0xFF00_0000 && st.colors[1] == 0xFFFF_FFFF)
            || (st.colors[0] == 0xFFFF_FFFF && st.colors[1] == 0xFF00_0000));
    std::ptr::write_unaligned(pf, if bw { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn pal_is_grayscale(this: PPalette, pf: *mut BOOL) -> HRESULT {
    if this.is_null() || pf.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let gray = !st.colors.is_empty()
        && st.colors.iter().all(|&c| {
            let r = (c >> 16) & 0xFF;
            let g = (c >> 8) & 0xFF;
            let b = c & 0xFF;
            r == g && g == b
        });
    std::ptr::write_unaligned(pf, if gray { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn pal_has_alpha(this: PPalette, pf: *mut BOOL) -> HRESULT {
    if this.is_null() || pf.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let alpha = st.colors.iter().any(|&c| (c >> 24) != 0xFF);
    std::ptr::write_unaligned(pf, if alpha { TRUE } else { FALSE });
    S_OK
}

pub fn wic_palette_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pal_qi as *const () as usize,
            com_add_ref::<PaletteInner> as *const () as usize,
            com_release::<PaletteInner> as *const () as usize,
            pal_init_predefined as *const () as usize,
            pal_init_custom as *const () as usize,
            pal_init_from_bitmap as *const () as usize,
            pal_init_from_palette as *const () as usize,
            pal_get_type as *const () as usize,
            pal_get_color_count as *const () as usize,
            pal_get_colors as *const () as usize,
            pal_is_black_white as *const () as usize,
            pal_is_grayscale as *const () as usize,
            pal_has_alpha as *const () as usize,
        ]
    })
}

pub fn new_wic_palette() -> *mut c_void {
    ComObj::new(
        wic_palette_vtbl(),
        PaletteInner {
            state: Mutex::new(PaletteState {
                palette_type: WICBitmapPaletteTypeCustom,
                colors: Vec::new(),
            }),
        },
    ) as *mut c_void
}

pub unsafe fn read_palette_colors(pal: *mut c_void) -> Vec<u32> {
    if pal.is_null() {
        return Vec::new();
    }
    let mut count = 0u32;
    if com_call_slot(pal, 8, &mut count as *mut u32 as u64, 0, 0) < 0 || count == 0 {
        return Vec::new();
    }
    let mut colors = vec![0u32; count.min(256) as usize];
    let mut actual = 0u32;
    if com_call_slot(
        pal,
        9,
        colors.len() as u64,
        colors.as_mut_ptr() as u64,
        &mut actual as *mut u32 as u64,
    ) >= 0
    {
        colors.truncate(actual as usize);
        colors
    } else {
        Vec::new()
    }
}

pub unsafe fn extract_palette_from_source(src: *mut c_void) -> Vec<u32> {
    let pal = new_wic_palette();
    let hr = source_copy_palette(src, pal);
    let colors = if hr >= 0 {
        read_palette_colors(pal)
    } else {
        Vec::new()
    };
    crate::com::com_call_release(pal);
    colors
}

// ============================================================================
// IWICColorContext (9 vtable slots)
// ============================================================================

struct ColorContextState {
    cc_type: u32,
    profile: Vec<u8>,
    exif_space: u32,
}

pub struct ColorContextInner {
    state: Mutex<ColorContextState>,
}

type PColorContext = *mut ComObj<ColorContextInner>;

unsafe extern "win64" fn cc_qi(
    this: PColorContext,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICColorContext])
}

unsafe extern "win64" fn cc_init_from_filename(
    this: PColorContext,
    wz_filename: LPCWSTR,
) -> HRESULT {
    if this.is_null() || wz_filename.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.cc_type != WICColorContextUninitialized && st.cc_type != WICColorContextProfile {
        return WINCODEC_ERR_WRONGSTATE;
    }
    let host_path = resolve_host_path(&from_wide(wz_filename));
    match std::fs::read(&host_path) {
        Ok(bytes) => {
            st.profile = bytes;
            st.cc_type = WICColorContextProfile;
            S_OK
        }
        Err(e) => {
            let code = e.raw_os_error().map(errno_to_win32).unwrap_or(crate::types::err::ERROR_FILE_NOT_FOUND);
            hresult_from_win32(code)
        }
    }
}

unsafe extern "win64" fn cc_init_from_memory(
    this: PColorContext,
    pb_buffer: *const u8,
    cb_buffer_size: u32,
) -> HRESULT {
    if this.is_null() || (cb_buffer_size > 0 && pb_buffer.is_null()) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.cc_type != WICColorContextUninitialized && st.cc_type != WICColorContextProfile {
        return WINCODEC_ERR_WRONGSTATE;
    }
    let mut prof = vec![0u8; cb_buffer_size as usize];
    if cb_buffer_size > 0 {
        std::ptr::copy_nonoverlapping(pb_buffer, prof.as_mut_ptr(), cb_buffer_size as usize);
    }
    st.profile = prof;
    st.cc_type = WICColorContextProfile;
    S_OK
}

unsafe extern "win64" fn cc_init_from_exif(this: PColorContext, value: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.cc_type != WICColorContextUninitialized && st.cc_type != WICColorContextExifColorSpace {
        return WINCODEC_ERR_WRONGSTATE;
    }
    st.exif_space = value;
    st.cc_type = WICColorContextExifColorSpace;
    S_OK
}

unsafe extern "win64" fn cc_get_type(this: PColorContext, p_type: *mut u32) -> HRESULT {
    if this.is_null() || p_type.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_type, st.cc_type);
    S_OK
}

unsafe extern "win64" fn cc_get_profile_bytes(
    this: PColorContext,
    cb_buffer: u32,
    pb_buffer: *mut u8,
    pcb_actual: *mut u32,
) -> HRESULT {
    if this.is_null() || pcb_actual.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.cc_type != WICColorContextProfile {
        return WINCODEC_ERR_NOTINITIALIZED;
    }
    let Ok(len) = u32::try_from(st.profile.len()) else {
        return E_FAIL;
    };
    std::ptr::write_unaligned(pcb_actual, len);
    if pb_buffer.is_null() {
        return S_OK;
    }
    if cb_buffer < len {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }
    if len > 0 {
        std::ptr::copy_nonoverlapping(st.profile.as_ptr(), pb_buffer, len as usize);
    }
    S_OK
}

unsafe extern "win64" fn cc_get_exif_color_space(this: PColorContext, p_value: *mut u32) -> HRESULT {
    if this.is_null() || p_value.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_value, st.exif_space);
    S_OK
}

pub fn wic_color_context_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cc_qi as *const () as usize,
            com_add_ref::<ColorContextInner> as *const () as usize,
            com_release::<ColorContextInner> as *const () as usize,
            cc_init_from_filename as *const () as usize,
            cc_init_from_memory as *const () as usize,
            cc_init_from_exif as *const () as usize,
            cc_get_type as *const () as usize,
            cc_get_profile_bytes as *const () as usize,
            cc_get_exif_color_space as *const () as usize,
        ]
    })
}

pub fn new_wic_color_context() -> *mut c_void {
    ComObj::new(
        wic_color_context_vtbl(),
        ColorContextInner {
            state: Mutex::new(ColorContextState {
                cc_type: WICColorContextUninitialized,
                profile: Vec::new(),
                exif_space: u32::MAX,
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICBitmap (11 slots) & IWICBitmapLock (7 slots)
// ============================================================================

enum BitmapStorage {
    Owned(Box<[u8]>),
    SectionView {
        view_base: *mut c_void,
        data_ptr: *mut u8,
        total_len: usize,
    },
}

unsafe impl Send for BitmapStorage {}
unsafe impl Sync for BitmapStorage {}

impl Drop for BitmapStorage {
    fn drop(&mut self) {
        if let BitmapStorage::SectionView { view_base, .. } = self {
            if !view_base.is_null() {
                unsafe {
                    crate::kernel32::file::UnmapViewOfFile(*view_base as *const c_void);
                }
            }
        }
    }
}

impl BitmapStorage {
    fn data_ptr(&self) -> *mut u8 {
        match self {
            BitmapStorage::Owned(b) => b.as_ptr() as *mut u8,
            BitmapStorage::SectionView { data_ptr, .. } => *data_ptr,
        }
    }
}

struct BitmapMeta {
    dpi_x: f64,
    dpi_y: f64,
    palette: Option<Vec<u32>>,
}

pub struct BitmapInner {
    storage: BitmapStorage,
    width: u32,
    height: u32,
    stride: u32,
    bpp: u32,
    pixel_format: Guid,
    /// 0 = unlocked, >0 = reader count, -1 = exclusive write lock
    lock_state: AtomicI32,
    meta: Mutex<BitmapMeta>,
}

type PBitmap = *mut ComObj<BitmapInner>;

impl BitmapInner {
    fn acquire_lock(&self, write: bool) -> bool {
        if write {
            self.lock_state
                .compare_exchange(0, -1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        } else {
            loop {
                let cur = self.lock_state.load(Ordering::Acquire);
                if cur < 0 {
                    return false;
                }
                if self
                    .lock_state
                    .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return true;
                }
            }
        }
    }

    fn release_lock(&self) {
        loop {
            let cur = self.lock_state.load(Ordering::Acquire);
            let next = if cur < 0 { 0 } else { cur.saturating_sub(1) };
            if self
                .lock_state
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
    }
}

pub struct BitmapLockInner {
    parent: PBitmap,
    width: u32,
    height: u32,
    stride: u32,
    bpp: u32,
    pixel_format: Guid,
    data_ptr: *mut u8,
}

unsafe impl Send for BitmapLockInner {}
unsafe impl Sync for BitmapLockInner {}

impl Drop for BitmapLockInner {
    fn drop(&mut self) {
        unsafe {
            ComObj::inner(self.parent).release_lock();
            ComObj::release(self.parent);
        }
    }
}

type PBitmapLock = *mut ComObj<BitmapLockInner>;

unsafe extern "win64" fn lock_qi(
    this: PBitmapLock,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapLock])
}

unsafe extern "win64" fn lock_get_size(
    this: PBitmapLock,
    pw: *mut u32,
    ph: *mut u32,
) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    std::ptr::write_unaligned(pw, inner.width);
    std::ptr::write_unaligned(ph, inner.height);
    S_OK
}

unsafe extern "win64" fn lock_get_stride(this: PBitmapLock, pstride: *mut u32) -> HRESULT {
    if this.is_null() || pstride.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pstride, ComObj::inner(this).stride);
    S_OK
}

unsafe extern "win64" fn lock_get_data_pointer(
    this: PBitmapLock,
    pcb_size: *mut u32,
    ppb_data: *mut *mut u8,
) -> HRESULT {
    if this.is_null() || pcb_size.is_null() || ppb_data.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let row_bytes = packed_row_bytes(inner.width, inner.bpp).unwrap_or(0);
    let size = if inner.height == 0 {
        0
    } else {
        inner.stride.saturating_mul(inner.height - 1).saturating_add(row_bytes)
    };
    std::ptr::write_unaligned(pcb_size, size);
    std::ptr::write_unaligned(ppb_data, inner.data_ptr);
    S_OK
}

unsafe extern "win64" fn lock_get_pixel_format(this: PBitmapLock, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    write_guid(pfmt, ComObj::inner(this).pixel_format);
    S_OK
}

pub fn wic_bitmap_lock_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            lock_qi as *const () as usize,
            com_add_ref::<BitmapLockInner> as *const () as usize,
            com_release::<BitmapLockInner> as *const () as usize,
            lock_get_size as *const () as usize,
            lock_get_stride as *const () as usize,
            lock_get_data_pointer as *const () as usize,
            lock_get_pixel_format as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn bmp_qi(
    this: PBitmap,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapSource, IID_IWICBitmap])
}

unsafe extern "win64" fn bmp_get_size(this: PBitmap, pw: *mut u32, ph: *mut u32) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    std::ptr::write_unaligned(pw, inner.width);
    std::ptr::write_unaligned(ph, inner.height);
    S_OK
}

unsafe extern "win64" fn bmp_get_pixel_format(this: PBitmap, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    write_guid(pfmt, ComObj::inner(this).pixel_format);
    S_OK
}

unsafe extern "win64" fn bmp_get_resolution(
    this: PBitmap,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() {
        return E_INVALIDARG;
    }
    let meta = ComObj::inner(this).meta.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pdx, meta.dpi_x);
    std::ptr::write_unaligned(pdy, meta.dpi_y);
    S_OK
}

unsafe extern "win64" fn bmp_copy_palette(this: PBitmap, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let colors = {
        let meta = ComObj::inner(this).meta.lock().unwrap_or_else(|e| e.into_inner());
        meta.palette.clone()
    };
    let Some(colors) = colors else {
        return WINCODEC_ERR_PALETTEUNAVAILABLE;
    };
    com_call_slot(p_pal, 4, colors.as_ptr() as u64, colors.len() as u64, 0)
}

unsafe extern "win64" fn bmp_copy_pixels(
    this: PBitmap,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    copy_pixels(
        inner.bpp,
        inner.storage.data_ptr(),
        inner.width,
        inner.height,
        inner.stride as usize,
        prc,
        cb_stride,
        cb_buf_size,
        pb_buffer,
    )
}

unsafe extern "win64" fn bmp_lock(
    this: PBitmap,
    prc_lock: *const WICRect,
    flags: u32,
    pp_lock: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_lock);
    if this.is_null() || pp_lock.is_null() || (flags & (WICBitmapLockRead | WICBitmapLockWrite)) == 0
    {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let rc = if prc_lock.is_null() {
        WICRect {
            X: 0,
            Y: 0,
            Width: inner.width as i32,
            Height: inner.height as i32,
        }
    } else {
        std::ptr::read_unaligned(prc_lock)
    };
    if rc.X < 0
        || rc.Y < 0
        || rc.Width <= 0
        || rc.Height <= 0
        || (rc.X as u32).checked_add(rc.Width as u32).is_none_or(|e| e > inner.width)
        || (rc.Y as u32).checked_add(rc.Height as u32).is_none_or(|e| e > inner.height)
    {
        return E_INVALIDARG;
    }
    if ((rc.X as u64) * (inner.bpp as u64)) % 8 != 0 {
        return E_FAIL;
    }
    let is_write = (flags & WICBitmapLockWrite) != 0;
    if !inner.acquire_lock(is_write) {
        return WINCODEC_ERR_ALREADYLOCKED;
    }
    let byte_off = (rc.Y as usize) * (inner.stride as usize) + ((rc.X as usize) * (inner.bpp as usize)) / 8;
    let data_ptr = inner.storage.data_ptr().add(byte_off);
    ComObj::add_ref(this);
    let lock_obj = ComObj::new(
        wic_bitmap_lock_vtbl(),
        BitmapLockInner {
            parent: this,
            width: rc.Width as u32,
            height: rc.Height as u32,
            stride: inner.stride,
            bpp: inner.bpp,
            pixel_format: inner.pixel_format,
            data_ptr,
        },
    );
    std::ptr::write_unaligned(pp_lock, lock_obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn bmp_set_palette(this: PBitmap, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let colors = read_palette_colors(p_pal);
    let mut meta = ComObj::inner(this).meta.lock().unwrap_or_else(|e| e.into_inner());
    meta.palette = Some(colors);
    S_OK
}

unsafe extern "win64" fn bmp_set_resolution_impl(
    this: PBitmap,
    dpi_x: f64,
    dpi_y: f64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut meta = ComObj::inner(this).meta.lock().unwrap_or_else(|e| e.into_inner());
    meta.dpi_x = dpi_x;
    meta.dpi_y = dpi_y;
    S_OK
}
crate::win64_bridge!(fn bmp_set_resolution_impl(PBitmap, f64, f64) -> HRESULT);

pub fn wic_bitmap_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            bmp_qi as *const () as usize,
            com_add_ref::<BitmapInner> as *const () as usize,
            com_release::<BitmapInner> as *const () as usize,
            bmp_get_size as *const () as usize,
            bmp_get_pixel_format as *const () as usize,
            bmp_get_resolution as *const () as usize,
            bmp_copy_palette as *const () as usize,
            bmp_copy_pixels as *const () as usize,
            bmp_lock as *const () as usize,
            bmp_set_palette as *const () as usize,
            crate::bridge_entry!(bmp_set_resolution_impl) as usize,
        ]
    })
}

pub unsafe fn create_wic_bitmap(
    width: u32,
    height: u32,
    stride: u32,
    data_size: u32,
    pixel_format: &Guid,
    initial_data: Option<(*const u8, usize)>,
) -> Result<*mut c_void, HRESULT> {
    if width == 0 || height == 0 {
        return Err(E_INVALIDARG);
    }
    let Some(bpp) = pixel_format_bpp(pixel_format) else {
        return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
    };
    let min_stride = packed_row_bytes(width, bpp).ok_or(E_INVALIDARG)?;
    let eff_stride = if stride == 0 {
        aligned_stride(width, bpp).ok_or(E_INVALIDARG)?
    } else {
        if stride < min_stride {
            return Err(E_INVALIDARG);
        }
        stride
    };
    let needed = (eff_stride as usize)
        .checked_mul(height as usize)
        .ok_or(E_INVALIDARG)?;
    let alloc_size = if data_size == 0 {
        needed
    } else {
        let min_buf = (eff_stride as usize)
            .checked_mul((height - 1) as usize)
            .and_then(|v| v.checked_add(min_stride as usize))
            .ok_or(E_INVALIDARG)?;
        if (data_size as usize) < min_buf {
            return Err(WINCODEC_ERR_INSUFFICIENTBUFFER);
        }
        (data_size as usize).max(needed)
    };
    if alloc_size > MAX_IMAGE_BYTES || u32::try_from(alloc_size).is_err() {
        return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
    }
    let mut buf = vec![0u8; alloc_size].into_boxed_slice();
    if let Some((src_ptr, src_len)) = initial_data {
        if !src_ptr.is_null() {
            let copy_len = src_len.min(buf.len());
            std::ptr::copy_nonoverlapping(src_ptr, buf.as_mut_ptr(), copy_len);
        }
    }
    let obj = ComObj::new(
        wic_bitmap_vtbl(),
        BitmapInner {
            storage: BitmapStorage::Owned(buf),
            width,
            height,
            stride: eff_stride,
            bpp,
            pixel_format: *pixel_format,
            lock_state: AtomicI32::new(0),
            meta: Mutex::new(BitmapMeta {
                dpi_x: 96.0,
                dpi_y: 96.0,
                palette: None,
            }),
        },
    );
    Ok(obj as *mut c_void)
}

pub unsafe fn create_wic_bitmap_from_section_view(
    width: u32,
    height: u32,
    stride: u32,
    pixel_format: &Guid,
    view_base: *mut c_void,
    offset_in_view: usize,
    total_len: usize,
) -> Result<*mut c_void, HRESULT> {
    let Some(bpp) = pixel_format_bpp(pixel_format) else {
        return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
    };
    let data_ptr = (view_base as *mut u8).add(offset_in_view);
    let obj = ComObj::new(
        wic_bitmap_vtbl(),
        BitmapInner {
            storage: BitmapStorage::SectionView {
                view_base,
                data_ptr,
                total_len,
            },
            width,
            height,
            stride,
            bpp,
            pixel_format: *pixel_format,
            lock_state: AtomicI32::new(0),
            meta: Mutex::new(BitmapMeta {
                dpi_x: 96.0,
                dpi_y: 96.0,
                palette: None,
            }),
        },
    );
    Ok(obj as *mut c_void)
}

// ============================================================================
// IWICFormatConverter (10 slots; Initialize slot 8 bridged!)
// ============================================================================

struct ConverterState {
    source: Option<Arc<ComPtr>>,
    src_format: Guid,
    dst_format: Guid,
    dither: u32,
    alpha_threshold: f64,
    palette: Vec<u32>,
}

pub struct ConverterInner {
    state: Mutex<ConverterState>,
}

type PConverter = *mut ComObj<ConverterInner>;

unsafe extern "win64" fn conv_qi(
    this: PConverter,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapSource, IID_IWICFormatConverter])
}

unsafe extern "win64" fn conv_get_size(this: PConverter, pw: *mut u32, ph: *mut u32) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_NOTINITIALIZED;
    };
    match source_get_size(src.as_ptr()) {
        Ok((w, h)) => {
            std::ptr::write_unaligned(pw, w);
            std::ptr::write_unaligned(ph, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn conv_get_pixel_format(this: PConverter, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source.is_none() {
        return WINCODEC_ERR_NOTINITIALIZED;
    }
    write_guid(pfmt, st.dst_format);
    S_OK
}

unsafe extern "win64" fn conv_get_resolution(
    this: PConverter,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_NOTINITIALIZED;
    };
    match source_get_resolution(src.as_ptr()) {
        Ok((dx, dy)) => {
            std::ptr::write_unaligned(pdx, dx);
            std::ptr::write_unaligned(pdy, dy);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn conv_copy_palette(this: PConverter, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let (src, pal_colors) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_none() {
            return WINCODEC_ERR_NOTINITIALIZED;
        }
        (st.source.clone(), st.palette.clone())
    };
    if !pal_colors.is_empty() {
        return com_call_slot(p_pal, 4, pal_colors.as_ptr() as u64, pal_colors.len() as u64, 0);
    }
    if let Some(src) = src {
        source_copy_palette(src.as_ptr(), p_pal)
    } else {
        WINCODEC_ERR_PALETTEUNAVAILABLE
    }
}

unsafe extern "win64" fn conv_copy_pixels(
    this: PConverter,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if this.is_null() || pb_buffer.is_null() {
        return E_INVALIDARG;
    }
    let (src, src_fmt, dst_fmt, alpha_threshold, dst_pal) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref src) = st.source else {
            return WINCODEC_ERR_NOTINITIALIZED;
        };
        (
            src.clone(),
            st.src_format,
            st.dst_format,
            st.alpha_threshold,
            st.palette.clone(),
        )
    };

    let (full_w, full_h) = match source_get_size(src.as_ptr()) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let rc = if prc.is_null() {
        WICRect {
            X: 0,
            Y: 0,
            Width: full_w as i32,
            Height: full_h as i32,
        }
    } else {
        std::ptr::read_unaligned(prc)
    };
    if rc.X < 0
        || rc.Y < 0
        || rc.Width < 0
        || rc.Height < 0
        || (rc.X as u32).checked_add(rc.Width as u32).is_none_or(|e| e > full_w)
        || (rc.Y as u32).checked_add(rc.Height as u32).is_none_or(|e| e > full_h)
    {
        return E_INVALIDARG;
    }
    let w = rc.Width as u32;
    let h = rc.Height as u32;
    let Some(dst_bpp) = pixel_format_bpp(&dst_fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let Some(dst_row_bytes) = packed_row_bytes(w, dst_bpp) else {
        return E_INVALIDARG;
    };
    if cb_stride < dst_row_bytes {
        return E_INVALIDARG;
    }
    if w == 0 || h == 0 {
        return S_OK;
    }
    let Some(min_dst) = (cb_stride as u64)
        .checked_mul((h - 1) as u64)
        .and_then(|v| v.checked_add(dst_row_bytes as u64))
    else {
        return E_INVALIDARG;
    };
    if (cb_buf_size as u64) < min_dst {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }

    // Same-format fast pass-through directly into caller buffer!
    if src_fmt == dst_fmt && !KnownFormat::from_guid(&dst_fmt).is_some_and(|f| f.is_indexed()) {
        return source_copy_pixels(src.as_ptr(), &rc, cb_stride, cb_buf_size, pb_buffer);
    }

    let Some(src_bpp) = pixel_format_bpp(&src_fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let Some(src_stride) = packed_row_bytes(w, src_bpp) else {
        return E_INVALIDARG;
    };
    let src_len = match checked_image_buf_len(src_stride as usize, h as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let src_len_u32 = match u32::try_from(src_len) {
        Ok(n) => n,
        Err(_) => return WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    };
    let mut src_buf = vec![0u8; src_len];
    let hr = source_copy_pixels(
        src.as_ptr(),
        &rc,
        src_stride,
        src_len_u32,
        src_buf.as_mut_ptr(),
    );
    if hr < 0 {
        return hr;
    }

    let src_pal = if KnownFormat::from_guid(&src_fmt).is_some_and(|f| f.is_indexed()) {
        extract_palette_from_source(src.as_ptr())
    } else {
        Vec::new()
    };

    let dst_slice = std::slice::from_raw_parts_mut(pb_buffer, cb_buf_size as usize);
    match convert_buffer(
        &src_fmt,
        &src_buf,
        src_stride,
        &src_pal,
        &dst_fmt,
        dst_slice,
        cb_stride,
        &dst_pal,
        w,
        h,
        alpha_threshold,
    ) {
        Ok(()) => S_OK,
        Err(e) => e,
    }
}

unsafe extern "win64" fn conv_initialize_impl(
    this: PConverter,
    p_source: *mut c_void,
    dst_format: *const Guid,
    dither: u32,
    p_palette: *mut c_void,
    alpha_threshold: f64,
    palette_translate: u32,
) -> HRESULT {
    if this.is_null() || p_source.is_null() {
        return E_INVALIDARG;
    }
    let Some(dst_guid) = read_guid(dst_format) else {
        return E_INVALIDARG;
    };
    {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            return WINCODEC_ERR_WRONGSTATE;
        }
    }
    let src_guid = match source_get_pixel_format(p_source) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !can_convert(&src_guid, &dst_guid) {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    }
    let mut palette_colors = if !p_palette.is_null() {
        read_palette_colors(p_palette)
    } else {
        Vec::new()
    };
    if palette_colors.is_empty() && KnownFormat::from_guid(&dst_guid).is_some_and(|f| f.is_indexed()) {
        if let Ok(c) = generate_predefined_palette(palette_translate, false) {
            palette_colors = c;
        } else {
            palette_colors = extract_palette_from_source(p_source);
            if palette_colors.is_empty() {
                palette_colors = generate_predefined_palette(WICBitmapPaletteTypeFixedGray256, false)
                    .unwrap_or_default();
            }
        }
    }
    let Some(retained) = ComPtr::retain(p_source).map(Arc::new) else {
        return E_INVALIDARG;
    };
    {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            drop(st);
            drop(retained);
            return WINCODEC_ERR_WRONGSTATE;
        }
        st.source = Some(retained);
        st.src_format = src_guid;
        st.dst_format = dst_guid;
        st.dither = dither;
        st.alpha_threshold = alpha_threshold;
        st.palette = palette_colors;
    }
    S_OK
}
crate::win64_bridge!(fn conv_initialize_impl(PConverter, *mut c_void, *const Guid, u32, *mut c_void, f64, u32) -> HRESULT);

unsafe extern "win64" fn conv_can_convert(
    this: PConverter,
    src_fmt: *const Guid,
    dst_fmt: *const Guid,
    pf_can: *mut BOOL,
) -> HRESULT {
    if this.is_null() || pf_can.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pf_can, FALSE);
    let (Some(s), Some(d)) = (read_guid(src_fmt), read_guid(dst_fmt)) else {
        return E_INVALIDARG;
    };
    if can_convert(&s, &d) {
        std::ptr::write_unaligned(pf_can, TRUE);
        S_OK
    } else {
        WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT
    }
}

pub fn wic_format_converter_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            conv_qi as *const () as usize,
            com_add_ref::<ConverterInner> as *const () as usize,
            com_release::<ConverterInner> as *const () as usize,
            conv_get_size as *const () as usize,
            conv_get_pixel_format as *const () as usize,
            conv_get_resolution as *const () as usize,
            conv_copy_palette as *const () as usize,
            conv_copy_pixels as *const () as usize,
            crate::bridge_entry!(conv_initialize_impl) as usize,
            conv_can_convert as *const () as usize,
        ]
    })
}

pub fn new_wic_format_converter() -> *mut c_void {
    ComObj::new(
        wic_format_converter_vtbl(),
        ConverterInner {
            state: Mutex::new(ConverterState {
                source: None,
                src_format: GUID_WICPixelFormatDontCare,
                dst_format: GUID_WICPixelFormatDontCare,
                dither: 0,
                alpha_threshold: 0.0,
                palette: Vec::new(),
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICBitmapScaler (9 slots)
// ============================================================================

struct ScalerState {
    source: Option<Arc<ComPtr>>,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    pixel_format: Guid,
    bpp: u32,
    mode: u32,
}

pub struct ScalerInner {
    state: Mutex<ScalerState>,
}

type PScaler = *mut ComObj<ScalerInner>;

unsafe extern "win64" fn scaler_qi(
    this: PScaler,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapSource, IID_IWICBitmapScaler])
}

unsafe extern "win64" fn scaler_get_size(this: PScaler, pw: *mut u32, ph: *mut u32) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source.is_none() {
        return WINCODEC_ERR_NOTINITIALIZED;
    }
    std::ptr::write_unaligned(pw, st.dst_w);
    std::ptr::write_unaligned(ph, st.dst_h);
    S_OK
}

unsafe extern "win64" fn scaler_get_pixel_format(this: PScaler, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source.is_none() {
        write_guid(pfmt, GUID_WICPixelFormatDontCare);
        return S_OK;
    }
    write_guid(pfmt, st.pixel_format);
    S_OK
}

unsafe extern "win64" fn scaler_get_resolution(
    this: PScaler,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_NOTINITIALIZED;
    };
    match source_get_resolution(src.as_ptr()) {
        Ok((dx, dy)) => {
            std::ptr::write_unaligned(pdx, dx);
            std::ptr::write_unaligned(pdy, dy);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn scaler_copy_palette(this: PScaler, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_PALETTEUNAVAILABLE;
    };
    source_copy_palette(src.as_ptr(), p_pal)
}

unsafe extern "win64" fn scaler_copy_pixels(
    this: PScaler,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if this.is_null() || pb_buffer.is_null() {
        return E_INVALIDARG;
    }
    let (src, src_w, src_h, dst_w, dst_h, fmt, bpp, mode) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref src) = st.source else {
            return WINCODEC_ERR_NOTINITIALIZED;
        };
        (
            src.clone(),
            st.src_w,
            st.src_h,
            st.dst_w,
            st.dst_h,
            st.pixel_format,
            st.bpp,
            st.mode,
        )
    };
    let rc = if prc.is_null() {
        WICRect {
            X: 0,
            Y: 0,
            Width: dst_w as i32,
            Height: dst_h as i32,
        }
    } else {
        std::ptr::read_unaligned(prc)
    };
    if rc.X < 0
        || rc.Y < 0
        || rc.Width < 0
        || rc.Height < 0
        || (rc.X as u32).checked_add(rc.Width as u32).is_none_or(|e| e > dst_w)
        || (rc.Y as u32).checked_add(rc.Height as u32).is_none_or(|e| e > dst_h)
    {
        return E_INVALIDARG;
    }
    let Some(row_bytes) = packed_row_bytes(rc.Width as u32, bpp) else {
        return E_INVALIDARG;
    };
    if cb_stride < row_bytes {
        return E_INVALIDARG;
    }
    if rc.Width == 0 || rc.Height == 0 {
        return S_OK;
    }
    let Some(min_buf) = (cb_stride as u64)
        .checked_mul((rc.Height as u32 - 1) as u64)
        .and_then(|v| v.checked_add(row_bytes as u64))
    else {
        return E_INVALIDARG;
    };
    if (cb_buf_size as u64) < min_buf {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }

    let Some(src_stride) = packed_row_bytes(src_w, bpp) else {
        return E_INVALIDARG;
    };
    let src_len = match checked_image_buf_len(src_stride as usize, src_h as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let src_len_u32 = match u32::try_from(src_len) {
        Ok(n) => n,
        Err(_) => return WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    };
    let mut src_buf = vec![0u8; src_len];
    let hr = source_copy_pixels(
        src.as_ptr(),
        std::ptr::null(),
        src_stride,
        src_len_u32,
        src_buf.as_mut_ptr(),
    );
    if hr < 0 {
        return hr;
    }
    let src_pal = if KnownFormat::from_guid(&fmt).is_some_and(|f| f.is_indexed()) {
        extract_palette_from_source(src.as_ptr())
    } else {
        Vec::new()
    };

    let dst_slice = std::slice::from_raw_parts_mut(pb_buffer, cb_buf_size as usize);
    match scale_image(
        &fmt,
        &src_buf,
        src_w,
        src_h,
        src_stride,
        &src_pal,
        dst_w,
        dst_h,
        rc,
        cb_stride,
        dst_slice,
        mode,
    ) {
        Ok(()) => S_OK,
        Err(e) => e,
    }
}

unsafe extern "win64" fn scaler_initialize(
    this: PScaler,
    p_source: *mut c_void,
    ui_width: u32,
    ui_height: u32,
    mode: u32,
) -> HRESULT {
    if this.is_null() || p_source.is_null() || ui_width == 0 || ui_height == 0 {
        return E_INVALIDARG;
    }
    {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            return WINCODEC_ERR_WRONGSTATE;
        }
    }
    let (src_w, src_h) = match source_get_size(p_source) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if src_w == 0 || src_h == 0 {
        return E_INVALIDARG;
    }
    let fmt = match source_get_pixel_format(p_source) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let Some(bpp) = pixel_format_bpp(&fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let Some(retained) = ComPtr::retain(p_source).map(Arc::new) else {
        return E_INVALIDARG;
    };
    {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            drop(st);
            drop(retained);
            return WINCODEC_ERR_WRONGSTATE;
        }
        st.source = Some(retained);
        st.src_w = src_w;
        st.src_h = src_h;
        st.dst_w = ui_width;
        st.dst_h = ui_height;
        st.pixel_format = fmt;
        st.bpp = bpp;
        st.mode = mode;
    }
    S_OK
}

pub fn wic_bitmap_scaler_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            scaler_qi as *const () as usize,
            com_add_ref::<ScalerInner> as *const () as usize,
            com_release::<ScalerInner> as *const () as usize,
            scaler_get_size as *const () as usize,
            scaler_get_pixel_format as *const () as usize,
            scaler_get_resolution as *const () as usize,
            scaler_copy_palette as *const () as usize,
            scaler_copy_pixels as *const () as usize,
            scaler_initialize as *const () as usize,
        ]
    })
}

pub fn new_wic_bitmap_scaler() -> *mut c_void {
    ComObj::new(
        wic_bitmap_scaler_vtbl(),
        ScalerInner {
            state: Mutex::new(ScalerState {
                source: None,
                src_w: 0,
                src_h: 0,
                dst_w: 0,
                dst_h: 0,
                pixel_format: GUID_WICPixelFormatDontCare,
                bpp: 0,
                mode: WICBitmapInterpolationModeNearestNeighbor,
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICBitmapFlipRotator (9 slots)
// ============================================================================

struct FlipRotatorState {
    source: Option<Arc<ComPtr>>,
    flip_x: bool,
    flip_y: bool,
    swap_xy: bool,
    bpp: u32,
}

pub struct FlipRotatorInner {
    state: Mutex<FlipRotatorState>,
}

type PFlipRotator = *mut ComObj<FlipRotatorInner>;

unsafe extern "win64" fn fr_qi(
    this: PFlipRotator,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapSource, IID_IWICBitmapFlipRotator])
}

unsafe extern "win64" fn fr_get_size(this: PFlipRotator, pw: *mut u32, ph: *mut u32) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let (src, swap_xy) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.source.clone(), st.swap_xy)
    };
    let Some(src) = src else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    match source_get_size(src.as_ptr()) {
        Ok((w, h)) => {
            if swap_xy {
                std::ptr::write_unaligned(pw, h);
                std::ptr::write_unaligned(ph, w);
            } else {
                std::ptr::write_unaligned(pw, w);
                std::ptr::write_unaligned(ph, h);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fr_get_pixel_format(this: PFlipRotator, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    match source_get_pixel_format(src.as_ptr()) {
        Ok(g) => {
            write_guid(pfmt, g);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fr_get_resolution(
    this: PFlipRotator,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() {
        return E_INVALIDARG;
    }
    let (src, swap_xy) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.source.clone(), st.swap_xy)
    };
    let Some(src) = src else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    match source_get_resolution(src.as_ptr()) {
        Ok((dx, dy)) => {
            if swap_xy {
                std::ptr::write_unaligned(pdx, dy);
                std::ptr::write_unaligned(pdy, dx);
            } else {
                std::ptr::write_unaligned(pdx, dx);
                std::ptr::write_unaligned(pdy, dy);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fr_copy_palette(this: PFlipRotator, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    source_copy_palette(src.as_ptr(), p_pal)
}

unsafe extern "win64" fn fr_copy_pixels(
    this: PFlipRotator,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if this.is_null() || pb_buffer.is_null() {
        return E_INVALIDARG;
    }
    let (src, flip_x, flip_y, swap_xy, bpp) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref src) = st.source else {
            return WINCODEC_ERR_WRONGSTATE;
        };
        (src.clone(), st.flip_x, st.flip_y, st.swap_xy, st.bpp)
    };
    let (src_w, src_h) = match source_get_size(src.as_ptr()) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let (dst_w, dst_h) = if swap_xy { (src_h, src_w) } else { (src_w, src_h) };
    let rc = if prc.is_null() {
        WICRect {
            X: 0,
            Y: 0,
            Width: dst_w as i32,
            Height: dst_h as i32,
        }
    } else {
        std::ptr::read_unaligned(prc)
    };
    if rc.X < 0
        || rc.Y < 0
        || rc.Width < 0
        || rc.Height < 0
        || (rc.X as u32).checked_add(rc.Width as u32).is_none_or(|e| e > dst_w)
        || (rc.Y as u32).checked_add(rc.Height as u32).is_none_or(|e| e > dst_h)
    {
        return E_INVALIDARG;
    }
    let Some(row_bytes) = packed_row_bytes(rc.Width as u32, bpp) else {
        return E_INVALIDARG;
    };
    if cb_stride < row_bytes {
        return E_INVALIDARG;
    }
    if rc.Width == 0 || rc.Height == 0 {
        return S_OK;
    }
    let Some(min_buf) = (cb_stride as u64)
        .checked_mul((rc.Height as u32 - 1) as u64)
        .and_then(|v| v.checked_add(row_bytes as u64))
    else {
        return E_INVALIDARG;
    };
    if (cb_buf_size as u64) < min_buf {
        return WINCODEC_ERR_INSUFFICIENTBUFFER;
    }

    // Read full source buffer once (avoids per-pixel COM calls).
    let Some(src_stride) = packed_row_bytes(src_w, bpp) else {
        return E_INVALIDARG;
    };
    let src_len = match checked_image_buf_len(src_stride as usize, src_h as usize) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    let src_len_u32 = match u32::try_from(src_len) {
        Ok(n) => n,
        Err(_) => return WINCODEC_ERR_IMAGESIZEOUTOFRANGE,
    };
    let mut src_buf = vec![0u8; src_len];
    let hr = source_copy_pixels(
        src.as_ptr(),
        std::ptr::null(),
        src_stride,
        src_len_u32,
        src_buf.as_mut_ptr(),
    );
    if hr < 0 {
        return hr;
    }

    let rx = rc.X as usize;
    let ry = rc.Y as usize;
    let rw = rc.Width as usize;
    let rh = rc.Height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    if (bpp % 8) == 0 {
        let px_bytes = (bpp / 8) as usize;
        for y in 0..rh {
            let dy = ry + y;
            let ty = if flip_y { dh - 1 - dy } else { dy };
            let dst_row = pb_buffer.add(y * cb_stride as usize);
            for x in 0..rw {
                let dx = rx + x;
                let tx = if flip_x { dw - 1 - dx } else { dx };
                let (sx, sy) = if swap_xy { (ty, tx) } else { (tx, ty) };
                let s_off = sy * src_stride as usize + sx * px_bytes;
                std::ptr::copy_nonoverlapping(src_buf.as_ptr().add(s_off), dst_row.add(x * px_bytes), px_bytes);
            }
        }
    } else {
        // Sub-byte pixel formats (1, 2, 4 bpp)
        let bpp_u = bpp as usize;
        let mask = (1u8 << bpp_u) - 1;
        let ppb = 8 / bpp_u;
        for y in 0..rh {
            let dy = ry + y;
            let ty = if flip_y { dh - 1 - dy } else { dy };
            let dst_row = pb_buffer.add(y * cb_stride as usize);
            std::ptr::write_bytes(dst_row, 0, row_bytes as usize);
            for x in 0..rw {
                let dx = rx + x;
                let tx = if flip_x { dw - 1 - dx } else { dx };
                let (sx, sy) = if swap_xy { (ty, tx) } else { (tx, ty) };
                let sb = src_buf[sy * src_stride as usize + sx / ppb];
                let sshift = 8 - bpp_u * ((sx % ppb) + 1);
                let val = (sb >> sshift) & mask;
                let d_ptr = dst_row.add(x / ppb);
                let dshift = 8 - bpp_u * ((x % ppb) + 1);
                let cur = std::ptr::read_unaligned(d_ptr);
                std::ptr::write_unaligned(d_ptr, cur | (val << dshift));
            }
        }
    }

    S_OK
}

unsafe extern "win64" fn fr_initialize(
    this: PFlipRotator,
    p_source: *mut c_void,
    options: u32,
) -> HRESULT {
    if this.is_null() || p_source.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            return WINCODEC_ERR_WRONGSTATE;
        }
    }
    let fmt = match source_get_pixel_format(p_source) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let Some(bpp) = pixel_format_bpp(&fmt) else {
        return WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT;
    };
    let mut flip_x = false;
    let mut flip_y = false;
    let mut swap_xy = false;
    match options & 3 {
        WICBitmapTransformRotate0 => {}
        WICBitmapTransformRotate90 => {
            swap_xy = true;
            flip_x = true;
        }
        WICBitmapTransformRotate180 => {
            flip_x = true;
            flip_y = true;
        }
        WICBitmapTransformRotate270 => {
            swap_xy = true;
            flip_y = true;
        }
        _ => {}
    }
    if (options & WICBitmapTransformFlipHorizontal) != 0 {
        if swap_xy {
            flip_y = !flip_y;
        } else {
            flip_x = !flip_x;
        }
    }
    if (options & WICBitmapTransformFlipVertical) != 0 {
        if swap_xy {
            flip_x = !flip_x;
        } else {
            flip_y = !flip_y;
        }
    }
    let Some(retained) = ComPtr::retain(p_source).map(Arc::new) else {
        return E_INVALIDARG;
    };
    {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            drop(st);
            drop(retained);
            return WINCODEC_ERR_WRONGSTATE;
        }
        st.source = Some(retained);
        st.flip_x = flip_x;
        st.flip_y = flip_y;
        st.swap_xy = swap_xy;
        st.bpp = bpp;
    }
    S_OK
}

pub fn wic_bitmap_flip_rotator_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fr_qi as *const () as usize,
            com_add_ref::<FlipRotatorInner> as *const () as usize,
            com_release::<FlipRotatorInner> as *const () as usize,
            fr_get_size as *const () as usize,
            fr_get_pixel_format as *const () as usize,
            fr_get_resolution as *const () as usize,
            fr_copy_palette as *const () as usize,
            fr_copy_pixels as *const () as usize,
            fr_initialize as *const () as usize,
        ]
    })
}

pub fn new_wic_bitmap_flip_rotator() -> *mut c_void {
    ComObj::new(
        wic_bitmap_flip_rotator_vtbl(),
        FlipRotatorInner {
            state: Mutex::new(FlipRotatorState {
                source: None,
                flip_x: false,
                flip_y: false,
                swap_xy: false,
                bpp: 0,
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICBitmapClipper (9 slots)
// ============================================================================

struct ClipperState {
    source: Option<Arc<ComPtr>>,
    rect: WICRect,
}

pub struct ClipperInner {
    state: Mutex<ClipperState>,
}

type PClipper = *mut ComObj<ClipperInner>;

unsafe extern "win64" fn clip_qi(
    this: PClipper,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapSource, IID_IWICBitmapClipper])
}

unsafe extern "win64" fn clip_get_size(this: PClipper, pw: *mut u32, ph: *mut u32) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.source.is_none() {
        return WINCODEC_ERR_WRONGSTATE;
    }
    std::ptr::write_unaligned(pw, st.rect.Width as u32);
    std::ptr::write_unaligned(ph, st.rect.Height as u32);
    S_OK
}

unsafe extern "win64" fn clip_get_pixel_format(this: PClipper, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    match source_get_pixel_format(src.as_ptr()) {
        Ok(g) => {
            write_guid(pfmt, g);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn clip_get_resolution(
    this: PClipper,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    match source_get_resolution(src.as_ptr()) {
        Ok((dx, dy)) => {
            std::ptr::write_unaligned(pdx, dx);
            std::ptr::write_unaligned(pdy, dy);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn clip_copy_palette(this: PClipper, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .source
        .clone();
    let Some(src) = src else {
        return WINCODEC_ERR_WRONGSTATE;
    };
    source_copy_palette(src.as_ptr(), p_pal)
}

unsafe extern "win64" fn clip_copy_pixels(
    this: PClipper,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if this.is_null() || pb_buffer.is_null() {
        return E_INVALIDARG;
    }
    let (src, base) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref src) = st.source else {
            return WINCODEC_ERR_WRONGSTATE;
        };
        (src.clone(), st.rect)
    };
    let src_rc = if prc.is_null() {
        base
    } else {
        let sub = std::ptr::read_unaligned(prc);
        if sub.X < 0
            || sub.Y < 0
            || sub.Width < 0
            || sub.Height < 0
            || sub.X.checked_add(sub.Width).is_none_or(|e| e > base.Width)
            || sub.Y.checked_add(sub.Height).is_none_or(|e| e > base.Height)
        {
            return E_INVALIDARG;
        }
        WICRect {
            X: base.X + sub.X,
            Y: base.Y + sub.Y,
            Width: sub.Width,
            Height: sub.Height,
        }
    };
    source_copy_pixels(src.as_ptr(), &src_rc, cb_stride, cb_buf_size, pb_buffer)
}

unsafe extern "win64" fn clip_initialize(
    this: PClipper,
    p_source: *mut c_void,
    prc: *const WICRect,
) -> HRESULT {
    if this.is_null() || p_source.is_null() || prc.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            return WINCODEC_ERR_WRONGSTATE;
        }
    }
    let rc = std::ptr::read_unaligned(prc);
    let (w, h) = match source_get_size(p_source) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if rc.X < 0
        || rc.Y < 0
        || rc.Width < 0
        || rc.Height < 0
        || (rc.X as u32).checked_add(rc.Width as u32).is_none_or(|e| e > w)
        || (rc.Y as u32).checked_add(rc.Height as u32).is_none_or(|e| e > h)
    {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(p_source).map(Arc::new) else {
        return E_INVALIDARG;
    };
    {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.source.is_some() {
            drop(st);
            drop(retained);
            return WINCODEC_ERR_WRONGSTATE;
        }
        st.source = Some(retained);
        st.rect = rc;
    }
    S_OK
}

pub fn wic_bitmap_clipper_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            clip_qi as *const () as usize,
            com_add_ref::<ClipperInner> as *const () as usize,
            com_release::<ClipperInner> as *const () as usize,
            clip_get_size as *const () as usize,
            clip_get_pixel_format as *const () as usize,
            clip_get_resolution as *const () as usize,
            clip_copy_palette as *const () as usize,
            clip_copy_pixels as *const () as usize,
            clip_initialize as *const () as usize,
        ]
    })
}

pub fn new_wic_bitmap_clipper() -> *mut c_void {
    ComObj::new(
        wic_bitmap_clipper_vtbl(),
        ClipperInner {
            state: Mutex::new(ClipperState {
                source: None,
                rect: WICRect::default(),
            }),
        },
    ) as *mut c_void
}

// ============================================================================
// IWICColorTransform (9 slots, delegates through IWICFormatConverter)
// ============================================================================

pub struct ColorTransformInner {
    inner_source: Mutex<Option<Arc<ComPtr>>>,
}

type PColorTransform = *mut ComObj<ColorTransformInner>;

unsafe extern "win64" fn ct_qi(
    this: PColorTransform,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICBitmapSource, IID_IWICColorTransform])
}

unsafe extern "win64" fn ct_get_size(this: PColorTransform, pw: *mut u32, ph: *mut u32) -> HRESULT {
    if this.is_null() || pw.is_null() || ph.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this).inner_source.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(src) = src else { return WINCODEC_ERR_NOTINITIALIZED; };
    match source_get_size(src.as_ptr()) {
        Ok((w, h)) => {
            std::ptr::write_unaligned(pw, w);
            std::ptr::write_unaligned(ph, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ct_get_pixel_format(this: PColorTransform, pfmt: *mut Guid) -> HRESULT {
    if this.is_null() || pfmt.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this).inner_source.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(src) = src else { return WINCODEC_ERR_NOTINITIALIZED; };
    match source_get_pixel_format(src.as_ptr()) {
        Ok(g) => {
            write_guid(pfmt, g);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ct_get_resolution(
    this: PColorTransform,
    pdx: *mut f64,
    pdy: *mut f64,
) -> HRESULT {
    if this.is_null() || pdx.is_null() || pdy.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this).inner_source.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(src) = src else { return WINCODEC_ERR_NOTINITIALIZED; };
    match source_get_resolution(src.as_ptr()) {
        Ok((dx, dy)) => {
            std::ptr::write_unaligned(pdx, dx);
            std::ptr::write_unaligned(pdy, dy);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ct_copy_palette(this: PColorTransform, p_pal: *mut c_void) -> HRESULT {
    if this.is_null() || p_pal.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this).inner_source.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(src) = src else { return WINCODEC_ERR_NOTINITIALIZED; };
    source_copy_palette(src.as_ptr(), p_pal)
}

unsafe extern "win64" fn ct_copy_pixels(
    this: PColorTransform,
    prc: *const WICRect,
    cb_stride: u32,
    cb_buf_size: u32,
    pb_buffer: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let src = ComObj::inner(this).inner_source.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(src) = src else { return WINCODEC_ERR_NOTINITIALIZED; };
    source_copy_pixels(src.as_ptr(), prc, cb_stride, cb_buf_size, pb_buffer)
}

unsafe extern "win64" fn ct_initialize(
    this: PColorTransform,
    p_source: *mut c_void,
    _p_ctx_src: *mut c_void,
    _p_ctx_dst: *mut c_void,
    pixel_fmt_dst: *const Guid,
) -> HRESULT {
    if this.is_null() || p_source.is_null() || pixel_fmt_dst.is_null() {
        return E_INVALIDARG;
    }
    {
        if ComObj::inner(this).inner_source.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            return WINCODEC_ERR_WRONGSTATE;
        }
    }
    let conv = new_wic_format_converter();
    let hr = com_call_format_converter_init(
        conv,
        p_source,
        pixel_fmt_dst,
        0,
        std::ptr::null_mut(),
        0.0,
        WICBitmapPaletteTypeMedianCut,
    );
    if hr < 0 {
        crate::com::com_call_release(conv);
        return hr;
    }
    let Some(new_src) = ComPtr::from_raw(conv).map(Arc::new) else {
        return E_FAIL;
    };
    {
        let mut g = ComObj::inner(this).inner_source.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_some() {
            drop(g);
            drop(new_src);
            return WINCODEC_ERR_WRONGSTATE;
        }
        *g = Some(new_src);
    }
    S_OK
}

pub fn wic_color_transform_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ct_qi as *const () as usize,
            com_add_ref::<ColorTransformInner> as *const () as usize,
            com_release::<ColorTransformInner> as *const () as usize,
            ct_get_size as *const () as usize,
            ct_get_pixel_format as *const () as usize,
            ct_get_resolution as *const () as usize,
            ct_copy_palette as *const () as usize,
            ct_copy_pixels as *const () as usize,
            ct_initialize as *const () as usize,
        ]
    })
}

pub fn new_wic_color_transform() -> *mut c_void {
    ComObj::new(
        wic_color_transform_vtbl(),
        ColorTransformInner {
            inner_source: Mutex::new(None),
        },
    ) as *mut c_void
}

// ============================================================================
// IPropertyBag2 (8 slots — for encoder options)
// ============================================================================

pub struct PropertyBagInner {
    _empty: (),
}

type PPropBag = *mut ComObj<PropertyBagInner>;

unsafe extern "win64" fn pb_qi(
    this: PPropBag,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPropertyBag2])
}

unsafe extern "win64" fn pb_read(
    _this: PPropBag,
    c_props: u32,
    _p_bag: *mut c_void,
    _p_err: *mut c_void,
    _p_val: *mut c_void,
    p_hr: *mut HRESULT,
) -> HRESULT {
    if !p_hr.is_null() {
        for i in 0..(c_props as usize) {
            std::ptr::write_unaligned(p_hr.add(i), E_FAIL);
        }
    }
    if c_props == 0 { S_OK } else { E_FAIL }
}

unsafe extern "win64" fn pb_write(
    _this: PPropBag,
    _c_props: u32,
    _p_bag: *mut c_void,
    _p_val: *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn pb_count(_this: PPropBag, pc: *mut u32) -> HRESULT {
    if pc.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc, 0);
    S_OK
}

unsafe extern "win64" fn pb_get_info(
    _this: PPropBag,
    _i_prop: u32,
    _c_props: u32,
    _p_bag: *mut c_void,
    pc: *mut u32,
) -> HRESULT {
    if !pc.is_null() {
        std::ptr::write_unaligned(pc, 0);
    }
    E_INVALIDARG
}

unsafe extern "win64" fn pb_load_object(
    _this: PPropBag,
    _name: LPCWSTR,
    _hint: u32,
    _unk: *mut c_void,
    _err: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub fn wic_property_bag_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pb_qi as *const () as usize,
            com_add_ref::<PropertyBagInner> as *const () as usize,
            com_release::<PropertyBagInner> as *const () as usize,
            pb_read as *const () as usize,
            pb_write as *const () as usize,
            pb_count as *const () as usize,
            pb_get_info as *const () as usize,
            pb_load_object as *const () as usize,
        ]
    })
}

pub fn new_wic_property_bag() -> *mut c_void {
    ComObj::new(wic_property_bag_vtbl(), PropertyBagInner { _empty: () }) as *mut c_void
}

// ============================================================================
// IWICMetadataQueryReader (7 slots) + Empty IEnumString (7 slots)
// ============================================================================

pub struct EmptyEnumStringInner;
type PEmptyEnumStr = *mut ComObj<EmptyEnumStringInner>;

unsafe extern "win64" fn es_qi(
    this: PEmptyEnumStr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumString])
}

unsafe extern "win64" fn es_next(
    _this: PEmptyEnumStr,
    _celt: u32,
    _rgelt: *mut *mut u16,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, 0);
    }
    S_FALSE
}

unsafe extern "win64" fn es_skip(_this: PEmptyEnumStr, celt: u32) -> HRESULT {
    if celt == 0 { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn es_reset(_this: PEmptyEnumStr) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn es_clone(_this: PEmptyEnumStr, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp, new_empty_enum_string());
    S_OK
}

fn empty_enum_string_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            es_qi as *const () as usize,
            com_add_ref::<EmptyEnumStringInner> as *const () as usize,
            com_release::<EmptyEnumStringInner> as *const () as usize,
            es_next as *const () as usize,
            es_skip as *const () as usize,
            es_reset as *const () as usize,
            es_clone as *const () as usize,
        ]
    })
}

pub fn new_empty_enum_string() -> *mut c_void {
    ComObj::new(empty_enum_string_vtbl(), EmptyEnumStringInner) as *mut c_void
}

pub struct MetadataQueryReaderInner {
    container_format: Guid,
}

type PMqr = *mut ComObj<MetadataQueryReaderInner>;

unsafe extern "win64" fn mqr_qi(
    this: PMqr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWICMetadataQueryReader])
}

unsafe extern "win64" fn mqr_get_container(this: PMqr, pguid: *mut Guid) -> HRESULT {
    if this.is_null() || pguid.is_null() {
        return E_INVALIDARG;
    }
    write_guid(pguid, ComObj::inner(this).container_format);
    S_OK
}

unsafe extern "win64" fn mqr_get_location(
    this: PMqr,
    cch: u32,
    wz: *mut u16,
    pcch: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_wic_string("/", cch, wz, pcch)
}

unsafe extern "win64" fn mqr_get_metadata_by_name(
    _this: PMqr,
    wz_name: LPCWSTR,
    _pvar: *mut c_void,
) -> HRESULT {
    if wz_name.is_null() {
        return E_INVALIDARG;
    }
    WINCODEC_ERR_PROPERTYNOTFOUND
}

unsafe extern "win64" fn mqr_get_enumerator(_this: PMqr, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp, new_empty_enum_string());
    S_OK
}

pub fn wic_metadata_query_reader_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mqr_qi as *const () as usize,
            com_add_ref::<MetadataQueryReaderInner> as *const () as usize,
            com_release::<MetadataQueryReaderInner> as *const () as usize,
            mqr_get_container as *const () as usize,
            mqr_get_location as *const () as usize,
            mqr_get_metadata_by_name as *const () as usize,
            mqr_get_enumerator as *const () as usize,
        ]
    })
}

pub fn new_wic_metadata_query_reader(container_format: Guid) -> *mut c_void {
    ComObj::new(
        wic_metadata_query_reader_vtbl(),
        MetadataQueryReaderInner { container_format },
    ) as *mut c_void
}
