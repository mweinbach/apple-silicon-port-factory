//! `IMFMediaBuffer`, `IMF2DBuffer`, `IMF2DBuffer2`, and `MFCopyImage` helpers
//! for `mfplat.dll`.
//!
//! Planar 2D buffer packing/unpacking (`NV12`, `P010`, `YV12`, `I420`, `IYUV`, `IMC1..4`, `NV11`)
//! and 1D/2D lock interaction are based on Wine 11.23 `dlls/mfplat/buffer.c` (`LGPL-2.1-or-later`).
//! Media-type sizing and 2D alignment adapted from Wine 12.0-rc2 `dlls/mfplat/buffer.c`,
//! Copyright 2018 Alistair Leslie-Hughes, LGPL-2.1-or-later.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{com_call_slot, read_guid, register_vtable, write_null_out, Guid, IID_IUnknown};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};

use super::format_helpers::{
    checked_stride_for_format, lookup_video_format, make_fourcc, mediatype_guid,
};
use super::{
    IID_IMF2DBuffer, IID_IMF2DBuffer2, IID_IMFGetService, IID_IMFMediaBuffer, MF_E_INVALIDMEDIATYPE,
    MF_E_INVALIDREQUEST, MF_E_UNSUPPORTED_SERVICE, MR_BUFFER_SERVICE,
};

/// Planar chroma layout for multi-plane YUV 2D buffers (Wine 11.23 `dlls/mfplat/buffer.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanarLayout {
    /// Single packed plane (`row_bytes` x `height`).
    Packed,
    /// Interleaved UV plane (`NV12`, `P010`) with the same stride as Y,
    /// including half a final row for an odd height.
    Nv12,
    /// Full-stride half-width U+V planes (`IMC1`, `IMC3`): `height` chroma rows of `row_bytes / 2`
    /// with full stride `stride`.
    Imc1,
    /// Half-stride half-width U+V planes (`YV12`, `I420`, `IYUV`, `IMC2`, `IMC4`, `NV11`):
    /// `height` chroma rows of `row_bytes / 2` with stride `stride / 2`.
    Imc2,
}

impl PlanarLayout {
    fn row_alignment(self) -> u32 {
        match self {
            Self::Packed | Self::Nv12 => 64,
            Self::Imc1 | Self::Imc2 => 128,
        }
    }

    fn total_bytes(self, stride: u32, height: u32) -> Option<u32> {
        let y = stride.checked_mul(height)?;
        match self {
            PlanarLayout::Packed => Some(y),
            PlanarLayout::Imc1 => y.checked_mul(2),
            PlanarLayout::Nv12 | PlanarLayout::Imc2 => y.checked_add(y / 2),
        }
    }

    fn contiguous_bytes(self, row_bytes: u32, height: u32) -> u32 {
        let y = row_bytes.saturating_mul(height);
        match self {
            PlanarLayout::Packed => y,
            // IMC1/IMC3 chroma planes keep full luma stride across `height` chroma rows
            // (matching Wine 11.23 dlls/mfplat/buffer.c `plane_size = stride * height * 2`).
            PlanarLayout::Imc1 => y.saturating_mul(2),
            PlanarLayout::Nv12 => y.saturating_add(y / 2),
            PlanarLayout::Imc2 => y.saturating_add((row_bytes / 2).saturating_mul(height)),
        }
    }
}

/// Copy a packed or planar 2D image across luma and chroma planes (Wine 11.23 `copy_image*`).
unsafe fn copy_planar_image(
    planar: PlanarLayout,
    dst: *mut u8,
    dst_stride: i32,
    src: *const u8,
    src_stride: i32,
    row_bytes: u32,
    height: u32,
) -> HRESULT {
    let hr = copy_image_rows(dst, dst_stride, src, src_stride, row_bytes, height);
    if hr < 0 || planar == PlanarLayout::Packed {
        return hr;
    }
    let dst_next = dst.offset((dst_stride as isize) * (height as isize));
    let src_next = src.offset((src_stride as isize) * (height as isize));
    match planar {
        PlanarLayout::Packed => S_OK,
        PlanarLayout::Nv12 => {
            let rows = height / 2;
            let hr = copy_image_rows(dst_next, dst_stride, src_next, src_stride, row_bytes, rows);
            if hr < 0 || height % 2 == 0 || row_bytes < 2 {
                return hr;
            }
            // Wine's contiguous size is floor(luma_size * 3 / 2). An
            // odd height leaves a final half row after all full UV rows.
            copy_image_rows(
                dst_next.offset(dst_stride as isize * rows as isize),
                dst_stride,
                src_next.offset(src_stride as isize * rows as isize),
                src_stride,
                row_bytes / 2,
                1,
            )
        }
        PlanarLayout::Imc1 => {
            copy_image_rows(dst_next, dst_stride, src_next, src_stride, row_bytes / 2, height)
        }
        PlanarLayout::Imc2 => copy_image_rows(
            dst_next,
            dst_stride / 2,
            src_next,
            src_stride / 2,
            row_bytes / 2,
            height,
        ),
    }
}

/// Strided 2D image copy supporting both positive (top-down) and negative (bottom-up) strides.
pub(super) unsafe fn copy_image_rows(
    dst: *mut u8,
    dst_stride: i32,
    src: *const u8,
    src_stride: i32,
    width_bytes: u32,
    lines: u32,
) -> HRESULT {
    if width_bytes == 0 || lines == 0 {
        return S_OK;
    }
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    let w = width_bytes as usize;
    let ds = dst_stride as isize;
    let ss = src_stride as isize;
    for y in 0..lines as isize {
        let d_row = dst.offset(y * ds);
        let s_row = src.offset(y * ss);
        std::ptr::copy(s_row, d_row, w);
    }
    S_OK
}

struct MemBufState {
    /// Backing allocation; never reallocated after creation so `Lock` pointers stay stable.
    storage: Vec<u8>,
    data_offset: usize,
    max_len: u32,
    cur_len: u32,
    row_bytes: u32,
    height: u32,
    stride: u32, // positive magnitude per row
    bottom_up: bool,
    is_2d: bool,
    planar: PlanarLayout,
    locks_1d: u32,
    locks_2d: u32,
    /// Temporary contiguous shadow buffer allocated when 1D `Lock` is called on a non-contiguous 2D buffer.
    linear_shadow: Option<Vec<u8>>,
}

// Use a fallible zeroed allocation, including for guest-supplied buffer sizes.
// Even zero-length locks return a stable pointer while the buffer is alive.
fn storage_bytes(len: usize) -> Result<Vec<u8>, HRESULT> {
    let len = len.max(1);
    let layout = std::alloc::Layout::array::<u8>(len).map_err(|_| E_OUTOFMEMORY)?;
    // SAFETY: this is exactly Vec<u8>'s layout for a capacity of len, and
    // alloc_zeroed initializes every byte. The vector owns the allocation.
    unsafe {
        let data = std::alloc::alloc_zeroed(layout);
        if data.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        Ok(Vec::from_raw_parts(data, len, len))
    }
}

impl MemBufState {
    fn new_1d(max_len: u32, alignment: usize) -> Result<Self, HRESULT> {
        let align = alignment.max(16).checked_next_power_of_two().ok_or(E_INVALIDARG)?;
        let alloc_len = (max_len as usize).checked_add(align).ok_or(E_OUTOFMEMORY)?;
        let storage = storage_bytes(alloc_len)?;
        let base = storage.as_ptr() as usize;
        let aligned = (base + align - 1) & !(align - 1);
        let data_offset = aligned - base;
        Ok(Self {
            storage,
            data_offset,
            max_len,
            cur_len: 0,
            row_bytes: max_len,
            height: 1,
            stride: max_len,
            bottom_up: false,
            is_2d: false,
            planar: PlanarLayout::Packed,
            locks_1d: 0,
            locks_2d: 0,
            linear_shadow: None,
        })
    }

    fn new_2d(
        row_bytes: u32,
        height: u32,
        stride: u32,
        bottom_up: bool,
        planar: PlanarLayout,
    ) -> Result<Self, HRESULT> {
        let max_len = planar.total_bytes(stride, height).ok_or(E_INVALIDARG)?;
        let mut s = Self::new_1d(max_len, planar.row_alignment() as usize)?;
        s.row_bytes = row_bytes;
        s.height = height;
        s.stride = stride;
        s.bottom_up = bottom_up && planar == PlanarLayout::Packed;
        s.is_2d = true;
        s.planar = planar;
        Ok(s)
    }

    fn data_ptr(&mut self) -> *mut u8 {
        unsafe { self.storage.as_mut_ptr().add(self.data_offset) }
    }

    fn scanline0_and_pitch(&mut self) -> (*mut u8, i32) {
        let base = self.data_ptr();
        if self.bottom_up {
            let off = self.height.saturating_sub(1) as usize * self.stride as usize;
            (unsafe { base.add(off) }, -(self.stride as i32))
        } else {
            (base, self.stride as i32)
        }
    }

    fn contiguous_len(&self) -> u32 {
        self.planar.contiguous_bytes(self.row_bytes, self.height)
    }

    fn is_contiguous(&self) -> bool {
        // An IMF2DBuffer can have a tight pitch by coincidence. Its linear
        // Lock still has independent lengths and excludes active 2D locks.
        !self.is_2d
    }
}

#[repr(C)]
struct MemBufObj {
    vtbl_media: *const usize, // offset 0: IMFMediaBuffer (canonical IUnknown)
    vtbl_2d: *const usize,    // offset 8: IMF2DBuffer2
    vtbl_service: *const usize, // offset 16: IMFGetService for 2D allocations
    refs: AtomicU32,
    state: Mutex<MemBufState>,
}

const MEMBUF_2D_OFFSET: usize = std::mem::offset_of!(MemBufObj, vtbl_2d);
const SERVICE_OFFSET: usize = std::mem::offset_of!(MemBufObj, vtbl_service);

#[inline]
unsafe fn membuf_from_primary<'a>(this: usize) -> Option<&'a MemBufObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const MemBufObj))
    }
}

#[inline]
unsafe fn membuf_from_2d<'a>(this: usize) -> Option<&'a MemBufObj> {
    if this < MEMBUF_2D_OFFSET {
        None
    } else {
        Some(&*((this - MEMBUF_2D_OFFSET) as *const MemBufObj))
    }
}

unsafe fn membuf_qi_inner(obj: &MemBufObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const MemBufObj as usize;
    if iid == IID_IUnknown || iid == IID_IMFMediaBuffer {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if !obj.vtbl_2d.is_null() && (iid == IID_IMF2DBuffer || iid == IID_IMF2DBuffer2) {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + MEMBUF_2D_OFFSET) as *mut c_void);
        S_OK
    } else if !obj.vtbl_service.is_null() && iid == IID_IMFGetService {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        ppv.write_unaligned((base + SERVICE_OFFSET) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe fn membuf_release_inner(obj: *mut MemBufObj) -> u32 {
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    let next = prev.saturating_sub(1);
    if next == 0 {
        drop(Box::from_raw(obj));
    }
    next
}

// Primary IMFMediaBuffer vtable methods (slots 0..7)
unsafe extern "win64" fn membuf_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = membuf_from_primary(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    membuf_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn membuf_add_ref(this: usize) -> u32 {
    let Some(obj) = membuf_from_primary(this) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn membuf_release(this: usize) -> u32 {
    if this == 0 {
        return 0;
    }
    membuf_release_inner(this as *mut MemBufObj)
}

unsafe extern "win64" fn membuf_lock(
    this: usize,
    ppb_buffer: *mut *mut u8,
    pcb_max_length: *mut u32,
    pcb_current_length: *mut u32,
) -> HRESULT {
    let Some(obj) = membuf_from_primary(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if ppb_buffer.is_null() {
        return if st.is_2d { E_POINTER } else { E_INVALIDARG };
    }
    if st.is_2d {
        // Based on Wine 11.23 dlls/mfplat/buffer.c (memory_1d_2d_buffer_Lock):
        // Mutual exclusion with active 2D locks; pack non-contiguous 2D planes into a linear buffer.
        if st.locks_2d > 0 {
            return MF_E_INVALIDREQUEST;
        }
        let contig = st.contiguous_len();
        if st.linear_shadow.is_none() {
            let mut shadow = match storage_bytes(contig as usize) {
                Ok(bytes) => bytes,
                Err(hr) => return hr,
            };
            let (scan0, pitch) = st.scanline0_and_pitch();
            let row_bytes = st.row_bytes;
            let height = st.height;
            let planar = st.planar;
            let hr = copy_planar_image(
                planar,
                shadow.as_mut_ptr(),
                row_bytes as i32,
                scan0,
                pitch,
                row_bytes,
                height,
            );
            if hr < 0 {
                return hr;
            }
            st.linear_shadow = Some(shadow);
        }
        st.locks_1d += 1;
        let ptr = st.linear_shadow.as_mut().unwrap().as_mut_ptr();
        std::ptr::write_unaligned(ppb_buffer, ptr);
        if !pcb_max_length.is_null() {
            std::ptr::write_unaligned(pcb_max_length, contig);
        }
        if !pcb_current_length.is_null() {
            std::ptr::write_unaligned(pcb_current_length, contig);
        }
        return S_OK;
    }
    let ptr = st.data_ptr();
    st.locks_1d += 1;
    std::ptr::write_unaligned(ppb_buffer, ptr);
    if !pcb_max_length.is_null() {
        std::ptr::write_unaligned(pcb_max_length, st.max_len);
    }
    if !pcb_current_length.is_null() {
        std::ptr::write_unaligned(pcb_current_length, st.cur_len);
    }
    S_OK
}

unsafe extern "win64" fn membuf_unlock(this: usize) -> HRESULT {
    let Some(obj) = membuf_from_primary(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.locks_1d > 0 {
        st.locks_1d -= 1;
        if st.locks_1d == 0 {
            if let Some(shadow) = st.linear_shadow.take() {
                let (scan0, pitch) = st.scanline0_and_pitch();
                let row_bytes = st.row_bytes;
                let height = st.height;
                let planar = st.planar;
                let _ = copy_planar_image(
                    planar,
                    scan0,
                    pitch,
                    shadow.as_ptr(),
                    row_bytes as i32,
                    row_bytes,
                    height,
                );
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn membuf_get_current_length(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = membuf_from_primary(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, obj.state.lock().unwrap().cur_len);
    S_OK
}

unsafe extern "win64" fn membuf_set_current_length(this: usize, len: u32) -> HRESULT {
    let Some(obj) = membuf_from_primary(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if len > st.max_len {
        return E_INVALIDARG;
    }
    st.cur_len = len;
    S_OK
}

unsafe extern "win64" fn membuf_get_max_length(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = membuf_from_primary(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, obj.state.lock().unwrap().max_len);
    S_OK
}

// Secondary IMF2DBuffer / IMF2DBuffer2 vtable methods (slots 0..11)
unsafe extern "win64" fn membuf2d_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = membuf_from_2d(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    membuf_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn membuf2d_add_ref(this: usize) -> u32 {
    let Some(obj) = membuf_from_2d(this) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn membuf2d_release(this: usize) -> u32 {
    if this < MEMBUF_2D_OFFSET {
        return 0;
    }
    membuf_release_inner((this - MEMBUF_2D_OFFSET) as *mut MemBufObj)
}

unsafe extern "win64" fn membuf2d_lock2d(
    this: usize,
    ppb_scanline0: *mut *mut u8,
    pl_pitch: *mut i32,
) -> HRESULT {
    if ppb_scanline0.is_null() || pl_pitch.is_null() {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.linear_shadow.is_some() {
        return MF_E_INVALIDREQUEST;
    }
    let (scan0, pitch) = st.scanline0_and_pitch();
    st.locks_2d += 1;
    std::ptr::write_unaligned(ppb_scanline0, scan0);
    std::ptr::write_unaligned(pl_pitch, pitch);
    S_OK
}

unsafe extern "win64" fn membuf2d_unlock2d(this: usize) -> HRESULT {
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.is_2d && st.locks_2d == 0 && st.linear_shadow.is_none() {
        return 0x8007_02cbu32 as HRESULT; // HRESULT_FROM_WIN32(ERROR_WAS_UNLOCKED)
    }
    st.locks_2d = st.locks_2d.saturating_sub(1);
    S_OK
}

unsafe extern "win64" fn membuf2d_get_scanline0_and_pitch(
    this: usize,
    ppb_scanline0: *mut *mut u8,
    pl_pitch: *mut i32,
) -> HRESULT {
    if ppb_scanline0.is_null() || pl_pitch.is_null() {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.locks_2d == 0 || st.linear_shadow.is_some() {
        return if st.is_2d {
            0x8007_02cbu32 as HRESULT // HRESULT_FROM_WIN32(ERROR_WAS_UNLOCKED)
        } else {
            MF_E_INVALIDREQUEST
        };
    }
    let (scan0, pitch) = st.scanline0_and_pitch();
    std::ptr::write_unaligned(ppb_scanline0, scan0);
    std::ptr::write_unaligned(pl_pitch, pitch);
    S_OK
}

unsafe extern "win64" fn membuf2d_is_contiguous_format(this: usize, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap();
    std::ptr::write_unaligned(out, if st.is_contiguous() { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn membuf2d_get_contiguous_length(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap();
    std::ptr::write_unaligned(out, st.contiguous_len());
    S_OK
}

unsafe extern "win64" fn membuf2d_contiguous_copy_to(
    this: usize,
    dest: *mut u8,
    dest_len: u32,
) -> HRESULT {
    if dest.is_null() {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.linear_shadow.is_some() {
        return MF_E_INVALIDREQUEST;
    }
    let needed = st.contiguous_len();
    if dest_len < needed {
        return E_INVALIDARG;
    }
    let (scan0, pitch) = st.scanline0_and_pitch();
    let row_bytes = st.row_bytes;
    let height = st.height;
    let planar = st.planar;
    copy_planar_image(planar, dest, row_bytes as i32, scan0, pitch, row_bytes, height)
}

unsafe extern "win64" fn membuf2d_contiguous_copy_from(
    this: usize,
    src: *const u8,
    src_len: u32,
) -> HRESULT {
    if src.is_null() {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.linear_shadow.is_some() {
        return MF_E_INVALIDREQUEST;
    }
    let needed = st.contiguous_len();
    if src_len < needed {
        return E_INVALIDARG;
    }
    let (scan0, pitch) = st.scanline0_and_pitch();
    let row_bytes = st.row_bytes;
    let height = st.height;
    let planar = st.planar;
    copy_planar_image(planar, scan0, pitch, src, row_bytes as i32, row_bytes, height)
}

unsafe extern "win64" fn membuf2d_lock2d_size(
    this: usize,
    _lock_flags: u32,
    ppb_scanline0: *mut *mut u8,
    pl_pitch: *mut i32,
    ppb_buffer_start: *mut *mut u8,
    pcb_buffer_length: *mut u32,
) -> HRESULT {
    if ppb_scanline0.is_null()
        || pl_pitch.is_null()
        || ppb_buffer_start.is_null()
        || pcb_buffer_length.is_null()
    {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.linear_shadow.is_some() {
        return MF_E_INVALIDREQUEST;
    }
    let base = st.data_ptr();
    let (scan0, pitch) = st.scanline0_and_pitch();
    let max_len = st.max_len;
    st.locks_2d += 1;
    std::ptr::write_unaligned(ppb_scanline0, scan0);
    std::ptr::write_unaligned(pl_pitch, pitch);
    std::ptr::write_unaligned(ppb_buffer_start, base);
    std::ptr::write_unaligned(pcb_buffer_length, max_len);
    S_OK
}

unsafe extern "win64" fn membuf2d_copy2d_to(this: usize, dest_2d: *mut c_void) -> HRESULT {
    if dest_2d.is_null() {
        return E_POINTER;
    }
    let Some(obj) = membuf_from_2d(this) else {
        return E_INVALIDARG;
    };
    // A foreign IMF2DBuffer can have a different pitch, size, or even the
    // same backing storage. Transfer one logical image through its COM
    // interface without guessing a guest allocation's layout.
    let len = obj.state.lock().unwrap().contiguous_len();
    let mut dest_len = 0u32;
    let hr = com_call_slot(dest_2d, 7, (&mut dest_len as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    if dest_len != len {
        return E_INVALIDARG;
    }
    let mut data = match storage_bytes(len as usize) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let hr = membuf2d_contiguous_copy_to(this, data.as_mut_ptr(), len);
    if hr < 0 {
        return hr;
    }
    com_call_slot(dest_2d, 9, data.as_ptr() as u64, len as u64, 0)
}

fn membuf_media_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            membuf_qi as *const () as usize,
            membuf_add_ref as *const () as usize,
            membuf_release as *const () as usize,
            membuf_lock as *const () as usize,
            membuf_unlock as *const () as usize,
            membuf_get_current_length as *const () as usize,
            membuf_set_current_length as *const () as usize,
            membuf_get_max_length as *const () as usize,
        ])
    })
}

fn membuf_2d_vtable() -> &'static [usize; 12] {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            membuf2d_qi as *const () as usize,
            membuf2d_add_ref as *const () as usize,
            membuf2d_release as *const () as usize,
            membuf2d_lock2d as *const () as usize,
            membuf2d_unlock2d as *const () as usize,
            membuf2d_get_scanline0_and_pitch as *const () as usize,
            membuf2d_is_contiguous_format as *const () as usize,
            membuf2d_get_contiguous_length as *const () as usize,
            membuf2d_contiguous_copy_to as *const () as usize,
            membuf2d_contiguous_copy_from as *const () as usize,
            membuf2d_lock2d_size as *const () as usize,
            membuf2d_copy2d_to as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn service_qi(
    this: usize,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    membuf_qi(this.saturating_sub(SERVICE_OFFSET), iid, out)
}

unsafe extern "win64" fn service_add_ref(this: usize) -> u32 {
    membuf_add_ref(this.saturating_sub(SERVICE_OFFSET))
}

unsafe extern "win64" fn service_release(this: usize) -> u32 {
    membuf_release(this.saturating_sub(SERVICE_OFFSET))
}

// A 2D system-memory allocation exposes the service interface but owns no
// device surface. Wine 12.0-rc2 dlls/evr/tests/evr.c checks the E_NOTIMPL
// result for MR_BUFFER_SERVICE on these buffers (Copyright 2018 Zebediah
// Figura, LGPL-2.1-or-later). D3D buffers have a separate service provider.
unsafe extern "win64" fn get_service(
    _this: usize,
    service: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() || service.is_null() {
        return E_POINTER;
    }
    if read_guid(service) == Some(MR_BUFFER_SERVICE) {
        crate::types::E_NOTIMPL
    } else {
        MF_E_UNSUPPORTED_SERVICE
    }
}

fn service_vtable() -> &'static [usize; 4] {
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    TABLE.get_or_init(|| {
        register_vtable([
            service_qi as *const () as usize,
            service_add_ref as *const () as usize,
            service_release as *const () as usize,
            get_service as *const () as usize,
        ])
    })
}

fn create_membuf_obj(state: MemBufState, expose_2d: bool) -> *mut c_void {
    let obj = Box::new(MemBufObj {
        vtbl_media: membuf_media_vtable().as_ptr(),
        vtbl_2d: if expose_2d {
            membuf_2d_vtable().as_ptr()
        } else {
            std::ptr::null()
        },
        vtbl_service: if state.is_2d {
            service_vtable().as_ptr()
        } else {
            std::ptr::null()
        },
        refs: AtomicU32::new(1),
        state: Mutex::new(state),
    });
    Box::into_raw(obj) as *mut c_void
}

pub(super) unsafe fn create_memory_buffer(
    cb_max_length: u32,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    create_aligned_memory_buffer(cb_max_length, 15, pp_buffer)
}

pub(super) unsafe fn create_aligned_memory_buffer(
    cb_max_length: u32,
    cb_alignment: u32,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    if pp_buffer.is_null() {
        return E_POINTER;
    }
    // Keep the existing one-row 2D view for general memory buffers.
    // Media-type fallback buffers below are explicitly linear.
    write_null_out(pp_buffer);
    let Some(align) = cb_alignment.checked_add(1) else {
        return E_INVALIDARG;
    };
    create_linear_buffer(cb_max_length, align, true, pp_buffer)
}

unsafe fn create_linear_buffer(
    length: u32,
    alignment: u32,
    expose_2d: bool,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(align) = alignment.checked_next_power_of_two() else {
        return E_INVALIDARG;
    };
    match MemBufState::new_1d(length, align as usize) {
        Ok(state) => {
            out.write_unaligned(create_membuf_obj(state, expose_2d));
            S_OK
        }
        Err(hr) => hr,
    }
}

// MFCreateMediaBufferFromMediaType takes an alignment in bytes. In contrast,
// MFCreateAlignedMemoryBuffer takes the mask (bytes minus one).
pub(super) unsafe fn create_buffer_from_media_type(
    media: *mut c_void,
    duration: i64,
    min_length: u32,
    min_alignment: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    use super::format_helpers::{
        mt_get_u32, MF_MEDIA_TYPE_AUDIO, MF_MEDIA_TYPE_VIDEO, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
        MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    };
    if media.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut major = Guid::ZERO;
    let hr = com_call_slot(media, 33, (&mut major as *mut Guid) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }

    let align = min_alignment.max(16);
    let mut length = min_length;
    if major == MF_MEDIA_TYPE_AUDIO {
        let block = mt_get_u32(media, &MF_MT_AUDIO_BLOCK_ALIGNMENT).unwrap_or(0);
        if block != 0 {
            if duration < 0 {
                return E_INVALIDARG;
            }
            let rate = if duration == 0 {
                0
            } else {
                mt_get_u32(media, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND).unwrap_or(0)
            };
            // Round to the *next* multiple at each stage, even when the
            // running size is already aligned. Compute in 128 bits so a
            // large duration cannot wrap into a short allocation.
            let next = |n: u128, a: u32| (n / a as u128 + 1) * a as u128;
            let average = duration as u128 * rate as u128 / 10_000_000;
            let Ok(rounded) = u32::try_from(next(next(average + 1, align), block)) else {
                return E_INVALIDARG;
            };
            length = length.max(rounded);
        }
    } else if major == MF_MEDIA_TYPE_VIDEO {
        let mut subtype = Guid::ZERO;
        let mut frame = 0u64;
        let mut hr = com_call_slot(
            media,
            10,
            (&super::MF_MT_SUBTYPE as *const Guid) as u64,
            (&mut subtype as *mut Guid) as u64,
            0,
        );
        if hr >= 0 {
            hr = com_call_slot(
                media,
                8,
                (&MF_MT_FRAME_SIZE as *const Guid) as u64,
                (&mut frame as *mut u64) as u64,
                0,
            );
        }
        if hr >= 0 {
            hr = E_INVALIDARG;
            if let Some(format) = lookup_video_format(&subtype) {
                let bottom_up = (mt_get_u32(media, &MF_MT_DEFAULT_STRIDE).unwrap_or(0) as i32) < 0;
                if format.yuv && bottom_up {
                    // A negative YUV pitch cannot describe a 2D YUV surface.
                    // Windows falls back to a linear image in this case.
                    let mut image_size = 0;
                    let size_hr = super::format_helpers::calculate_image_size(
                        &subtype,
                        (frame >> 32) as u32,
                        frame as u32,
                        &mut image_size,
                    );
                    if size_hr < 0 && min_length == 0 {
                        return size_hr;
                    }
                    return create_linear_buffer(min_length.max(image_size), align, false, out);
                }
                hr = create_2d_media_buffer(
                    (frame >> 32) as u32,
                    frame as u32,
                    subtype.d1,
                    bottom_up as BOOL,
                    out,
                );
                if hr >= 0 {
                    return hr;
                }
            }
        }
        if min_length == 0 {
            return hr;
        }
    } else if min_length == 0 {
        // Windows also accepts an explicit minimum for an unknown major
        // type (see the Wine mfplat test marked todo_wine).
        return E_INVALIDARG;
    }
    create_linear_buffer(length, align, false, out)
}

fn layout_2d_media_buffer(
    dw_width: u32,
    dw_fourcc: u32,
    f_bottom_up: BOOL,
) -> Result<(u32, u32, PlanarLayout), HRESULT> {
    if dw_width == 0 {
        return Err(E_INVALIDARG);
    }

    const FOURCC_NV12: u32 = make_fourcc(b'N', b'V', b'1', b'2');
    const FOURCC_P010: u32 = make_fourcc(b'P', b'0', b'1', b'0');
    const FOURCC_IMC1: u32 = make_fourcc(b'I', b'M', b'C', b'1');
    const FOURCC_IMC3: u32 = make_fourcc(b'I', b'M', b'C', b'3');
    const FOURCC_YV12: u32 = make_fourcc(b'Y', b'V', b'1', b'2');
    const FOURCC_I420: u32 = make_fourcc(b'I', b'4', b'2', b'0');
    const FOURCC_IYUV: u32 = make_fourcc(b'I', b'Y', b'U', b'V');
    const FOURCC_IMC2: u32 = make_fourcc(b'I', b'M', b'C', b'2');
    const FOURCC_IMC4: u32 = make_fourcc(b'I', b'M', b'C', b'4');
    const FOURCC_NV11: u32 = make_fourcc(b'N', b'V', b'1', b'1');

    let subtype = mediatype_guid(dw_fourcc);
    let Some(fmt) = lookup_video_format(&subtype) else {
        return Err(MF_E_INVALIDMEDIATYPE);
    };
    if fmt.yuv && f_bottom_up != 0 {
        return Err(MF_E_INVALIDMEDIATYPE);
    }
    let Some(row_bytes) = checked_stride_for_format(fmt, dw_width).filter(|&b| b > 0) else {
        return Err(E_INVALIDARG);
    };
    let planar = match dw_fourcc {
        FOURCC_NV12 | FOURCC_P010 => PlanarLayout::Nv12,
        FOURCC_IMC1 | FOURCC_IMC3 => PlanarLayout::Imc1,
        FOURCC_YV12 | FOURCC_I420 | FOURCC_IYUV | FOURCC_IMC2 | FOURCC_IMC4 | FOURCC_NV11 => {
            PlanarLayout::Imc2
        }
        _ => PlanarLayout::Packed,
    };
    let Some(stride) = row_bytes
        .checked_next_multiple_of(planar.row_alignment())
        .filter(|&pitch| pitch <= i32::MAX as u32)
    else {
        return Err(E_INVALIDARG);
    };
    Ok((row_bytes, stride, planar))
}

/// Check the same aligned pitch and plane sizes as the actual allocation.
pub(super) fn media_buffer_2d_size(width: u32, height: u32, fourcc: u32) -> Result<u32, HRESULT> {
    let (_, stride, planar) = layout_2d_media_buffer(width, fourcc, FALSE)?;
    planar.total_bytes(stride, height).ok_or(E_INVALIDARG)
}

pub(super) unsafe fn create_2d_media_buffer(
    dw_width: u32,
    dw_height: u32,
    dw_fourcc: u32,
    f_bottom_up: BOOL,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    if pp_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_buffer);
    let (row_bytes, stride, planar) = match layout_2d_media_buffer(dw_width, dw_fourcc, f_bottom_up) {
        Ok(layout) => layout,
        Err(hr) => return hr,
    };
    let state = match MemBufState::new_2d(row_bytes, dw_height, stride, f_bottom_up != 0, planar) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(pp_buffer, create_membuf_obj(state, true));
    S_OK
}

// ============================================================================
// IMFMediaBuffer COM vtable call helpers (shared by sample.rs & tests.rs)
// ============================================================================

/// Invoke `IMFMediaBuffer::Lock` through a buffer COM pointer's vtable.
pub(super) unsafe fn buf_lock(buf: *mut c_void) -> Result<(*mut u8, u32, u32), HRESULT> {
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let hr = com_call_slot(
        buf,
        3,
        (&mut ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok((ptr, max_len, cur_len))
    }
}

pub(super) unsafe fn buf_unlock(buf: *mut c_void) -> HRESULT {
    com_call_slot(buf, 4, 0, 0, 0)
}

pub(super) unsafe fn buf_get_current_length(buf: *mut c_void) -> Result<u32, HRESULT> {
    let mut len = 0u32;
    let hr = com_call_slot(buf, 5, (&mut len as *mut u32) as u64, 0, 0);
    if hr < 0 { Err(hr) } else { Ok(len) }
}

pub(super) unsafe fn buf_set_current_length(buf: *mut c_void, len: u32) -> HRESULT {
    com_call_slot(buf, 6, len as u64, 0, 0)
}

pub(super) unsafe fn buf_get_max_length(buf: *mut c_void) -> Result<u32, HRESULT> {
    let mut len = 0u32;
    let hr = com_call_slot(buf, 7, (&mut len as *mut u32) as u64, 0, 0);
    if hr < 0 { Err(hr) } else { Ok(len) }
}

// Wine 12.0-rc2 lists MFCreateMediaBufferWrapper as a stub. Implement the
// documented zero-copy view over valid data, including a separate length.
// https://learn.microsoft.com/windows/win32/api/mfapi/nf-mfapi-mfcreatemediabufferwrapper
#[repr(C)]
struct BufferView {
    vtable: *const usize,
    refs: AtomicU32,
    source: crate::com::ComPtr,
    offset: u32,
    capacity: u32,
    length: AtomicU32,
    locks: AtomicU32,
}

impl Drop for BufferView {
    fn drop(&mut self) {
        for _ in 0..*self.locks.get_mut() {
            unsafe { buf_unlock(self.source.as_ptr()) };
        }
    }
}

unsafe extern "win64" fn view_qi(
    this: *mut BufferView,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    if iid != IID_IUnknown && iid != IID_IMFMediaBuffer {
        return E_NOINTERFACE;
    }
    view_add_ref(this);
    out.write_unaligned(this.cast());
    S_OK
}

unsafe extern "win64" fn view_add_ref(this: *mut BufferView) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn view_release(this: *mut BufferView) -> u32 {
    let count = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if count == 0 {
        drop(Box::from_raw(this));
    }
    count
}

unsafe extern "win64" fn view_lock(
    this: *mut BufferView,
    data: *mut *mut u8,
    capacity: *mut u32,
    length: *mut u32,
) -> HRESULT {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let view = &*this;
    let (base, limit, _) = match buf_lock(view.source.as_ptr()) {
        Ok(lock) => lock,
        Err(hr) => return hr,
    };
    // A foreign or pitched source can expose less data at Lock than it
    // originally reported through GetCurrentLength.
    if base.is_null() || view.offset > limit || view.capacity > limit - view.offset {
        let _ = buf_unlock(view.source.as_ptr());
        return if base.is_null() {
            E_POINTER
        } else {
            MF_E_INVALIDREQUEST
        };
    }
    if view
        .locks
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
        .is_err()
    {
        let _ = buf_unlock(view.source.as_ptr());
        return MF_E_INVALIDREQUEST;
    }
    data.write_unaligned(base.add(view.offset as usize));
    if !capacity.is_null() {
        capacity.write_unaligned(view.capacity);
    }
    if !length.is_null() {
        length.write_unaligned(view.length.load(Ordering::Acquire));
    }
    S_OK
}

unsafe extern "win64" fn view_unlock(this: *mut BufferView) -> HRESULT {
    let view = &*this;
    if view
        .locks
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
        .is_err()
    {
        return MF_E_INVALIDREQUEST;
    }
    buf_unlock(view.source.as_ptr())
}

unsafe extern "win64" fn view_get_length(this: *mut BufferView, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned((*this).length.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn view_set_length(this: *mut BufferView, length: u32) -> HRESULT {
    if length > (*this).capacity {
        return E_INVALIDARG;
    }
    (*this).length.store(length, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn view_get_capacity(this: *mut BufferView, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned((*this).capacity);
    S_OK
}

pub(super) unsafe fn create_media_buffer_wrapper(
    source: *mut c_void,
    offset: u32,
    length: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if source.is_null() {
        return E_INVALIDARG;
    }
    let valid = match buf_get_current_length(source) {
        Ok(valid) => valid,
        Err(hr) => return hr,
    };
    if offset > valid || length > valid - offset {
        return E_INVALIDARG;
    }
    let Some(source) = crate::com::ComPtr::retain(source) else {
        return E_INVALIDARG;
    };
    static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
    let vtable = VTABLE.get_or_init(|| {
        register_vtable([
            view_qi as *const () as usize,
            view_add_ref as *const () as usize,
            view_release as *const () as usize,
            view_lock as *const () as usize,
            view_unlock as *const () as usize,
            view_get_length as *const () as usize,
            view_set_length as *const () as usize,
            view_get_capacity as *const () as usize,
        ])
    });
    let view = Box::new(BufferView {
        vtable: vtable.as_ptr(),
        refs: AtomicU32::new(1),
        source,
        offset,
        capacity: length,
        length: AtomicU32::new(length),
        locks: AtomicU32::new(0),
    });
    out.write_unaligned(Box::into_raw(view).cast());
    S_OK
}
