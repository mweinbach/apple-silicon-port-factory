//! `MFCreateDXGISurfaceBuffer` (`IMFMediaBuffer` + `IMF2DBuffer2` + `IMFDXGIBuffer`)
//! COM implementation for `mfplat.dll`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_release, com_call_slot, read_guid, register_vtable, write_null_out,
    ComPtr, Guid, IID_IUnknown,
};
use crate::types::{BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HRESULT, S_OK, TRUE};

use super::buffer::copy_image_rows;
use super::video_formats::{copy_to_2d_destination, WAS_UNLOCKED};
use super::{
    IID_IMF2DBuffer, IID_IMF2DBuffer2, IID_IMFDXGIBuffer, IID_IMFGetService, IID_IMFMediaBuffer,
    MF_E_INVALIDREQUEST, MF_E_NOT_FOUND, MF_E_UNSUPPORTED_SERVICE, MR_BUFFER_SERVICE,
};

struct DxgiSurfBufState {
    resource: usize,     // AddRef'd surface/resource COM pointer
    dxgi_surface: usize, // Optional AddRef'd IDXGISurface* for live Map/Unmap
    subresource_index: u32,
    bottom_up: bool,
    height: u32,
    row_bytes: u32,
    max_len: u32,
    cur_len: u32,
    locked_ptr: usize,
    locked_base: usize,
    locked_pitch: i32,
    mapped_dxgi: bool,
    lock_count: u32,
    fallback_buf: Vec<u8>,
    unknowns: HashMap<Guid, Arc<ComPtr>>,
}

impl Drop for DxgiSurfBufState {
    fn drop(&mut self) {
        if self.mapped_dxgi && self.dxgi_surface != 0 {
            unsafe { dxgi_surface_unmap(self.dxgi_surface as *mut c_void) };
            self.mapped_dxgi = false;
        }
        if self.dxgi_surface != 0 {
            unsafe { com_call_release(self.dxgi_surface as *mut c_void) };
            self.dxgi_surface = 0;
        }
        if self.resource != 0 {
            unsafe { com_call_release(self.resource as *mut c_void) };
            self.resource = 0;
        }
    }
}

#[repr(C)]
struct DxgiSurfBufObj {
    vtbl_media: *const usize,   // offset 0: IMFMediaBuffer (canonical IUnknown)
    vtbl_2d: *const usize,      // offset 8: IMF2DBuffer2
    vtbl_dxgi: *const usize,    // offset 16: IMFDXGIBuffer
    vtbl_service: *const usize, // offset 24: IMFGetService (MR_BUFFER_SERVICE)
    refs: AtomicU32,
    busy: AtomicBool,
    state: Mutex<DxgiSurfBufState>,
}

const DXGI_SURF_2D_OFFSET: usize = std::mem::offset_of!(DxgiSurfBufObj, vtbl_2d);
const DXGI_SURF_DXGI_OFFSET: usize = std::mem::offset_of!(DxgiSurfBufObj, vtbl_dxgi);
const DXGI_SURF_SERVICE_OFFSET: usize = std::mem::offset_of!(DxgiSurfBufObj, vtbl_service);

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct DxgiSurfaceDescRaw {
    width: u32,
    height: u32,
    format: u32,
    sample_count: u32,
    sample_quality: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DxgiMappedRectRaw {
    pitch: i32,
    bits: *mut u8,
}

impl DxgiMappedRectRaw {
    fn layout(
        self,
        row_bytes: u32,
        height: u32,
        bottom_up: bool,
    ) -> Option<(*mut u8, i32, *mut u8, u32)> {
        let stride = self.pitch.unsigned_abs();
        if row_bytes == 0 || stride < row_bytes || self.pitch == i32::MIN {
            return None;
        }
        let total = stride.checked_mul(height.max(1))?;
        // A signed pitch describes the offset between successive rows. The
        // lowest address is the buffer start, even for a negative stride.
        let offset = (total - stride) as usize;
        let base = (self.bits as usize).checked_sub(if self.pitch < 0 { offset } else { 0 })?;
        if base == 0 {
            return None;
        }
        base.checked_add(total as usize)?;
        let (first, pitch) = if bottom_up && height > 1 {
            ((base + offset) as *mut u8, -(stride as i32))
        } else {
            (self.bits, self.pitch)
        };
        Some((first, pitch, base as *mut u8, total))
    }
}

unsafe fn dxgi_surface_get_desc(surf: *mut c_void) -> Result<DxgiSurfaceDescRaw, HRESULT> {
    // Device managers can return guest-provided textures and surfaces. Route
    // even the small pointer-only signatures through the Win64 dispatcher.
    let mut desc = DxgiSurfaceDescRaw::default();
    let hr = com_call_slot(surf, 8, (&mut desc as *mut DxgiSurfaceDescRaw) as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    Ok(desc)
}

unsafe fn dxgi_surface_map(surf: *mut c_void, flags: u32) -> Result<DxgiMappedRectRaw, HRESULT> {
    let mut rect = DxgiMappedRectRaw {
        pitch: 0,
        bits: std::ptr::null_mut(),
    };
    let hr = com_call_slot(
        surf,
        9,
        (&mut rect as *mut DxgiMappedRectRaw) as u64,
        u64::from(flags),
        0,
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok(rect)
    }
}

unsafe fn dxgi_surface_unmap(surf: *mut c_void) -> HRESULT {
    com_call_slot(surf, 10, 0, 0, 0)
}

#[inline]
unsafe fn dxgibuf_from_offset<'a>(this: usize, off: usize) -> Option<&'a DxgiSurfBufObj> {
    if this < off {
        None
    } else {
        Some(&*((this - off) as *const DxgiSurfBufObj))
    }
}

unsafe fn dxgibuf_qi_inner(
    obj: &DxgiSurfBufObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const DxgiSurfBufObj as usize;
    if iid == IID_IUnknown || iid == IID_IMFMediaBuffer {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IMF2DBuffer || iid == IID_IMF2DBuffer2 {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + DXGI_SURF_2D_OFFSET) as *mut c_void);
        S_OK
    } else if iid == IID_IMFDXGIBuffer {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + DXGI_SURF_DXGI_OFFSET) as *mut c_void);
        S_OK
    } else if iid == IID_IMFGetService {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + DXGI_SURF_SERVICE_OFFSET) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe fn dxgibuf_release_inner(obj: *mut DxgiSurfBufObj) -> u32 {
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    let next = prev.saturating_sub(1);
    if next == 0 {
        drop(Box::from_raw(obj));
    }
    next
}

// Map, Unmap and destination locks may call back into this buffer. Reserve
// the operation while calling guest code, but never retain the state mutex.
// Length queries remain valid, while recursive or concurrent lock transitions
// fail immediately. Dropping the reservation covers all early returns.
struct SurfaceAccess<'a>(&'a DxgiSurfBufObj);

impl Drop for SurfaceAccess<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl DxgiSurfBufObj {
    fn reserve(&self) -> Result<SurfaceAccess<'_>, HRESULT> {
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| MF_E_INVALIDREQUEST)?;
        Ok(SurfaceAccess(self))
    }

    unsafe fn query_resource(
        &self,
        iid: &Guid,
        out: *mut *mut c_void,
        require_unlocked: bool,
    ) -> HRESULT {
        let resource = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.resource == 0 {
                return E_FAIL;
            }
            // IMFDXGIBuffer::GetResource excludes locked D3D11 surfaces.
            // Include Map/Unmap callbacks before the new state is published.
            if require_unlocked
                && st.dxgi_surface != 0
                && (st.lock_count != 0 || self.busy.load(Ordering::Acquire))
            {
                return MF_E_INVALIDREQUEST;
            }
            st.resource as *mut c_void
        };
        // The resource is immutable and retained for the buffer's lifetime.
        // QI and AddRef can run guest code that calls back into this buffer.
        com_call_qi(resource, iid, out)
    }
}

impl SurfaceAccess<'_> {
    unsafe fn acquire_lock(&self) -> Result<(*mut u8, i32, *mut u8, u32), HRESULT> {
        let mut st = self.0.state.lock().unwrap();
        if st.lock_count > 0 && st.locked_ptr != 0 {
            st.lock_count = st.lock_count.checked_add(1).ok_or(MF_E_INVALIDREQUEST)?;
            return Ok((
                st.locked_ptr as *mut u8,
                st.locked_pitch,
                st.locked_base as *mut u8,
                st.max_len,
            ));
        }
        // Prefer live IDXGISurface::Map(READ | WRITE) when wrapping a real DXGI surface.
        if st.dxgi_surface != 0 {
            const DXGI_MAP_READ_WRITE: u32 = 1 | 2;
            let surface = st.dxgi_surface as *mut c_void;
            let (row_bytes, height, bottom_up) = (st.row_bytes, st.height, st.bottom_up);
            drop(st);
            // A real IDXGISurface owns its pixels and provides staging where
            // needed. Its Map error must reach the caller, including device
            // loss and a conflicting mapping of the same subresource.
            let rect = dxgi_surface_map(surface, DXGI_MAP_READ_WRITE)?;
            let Some((scan0, pitch, base, total)) = rect.layout(row_bytes, height, bottom_up)
            else {
                let _ = dxgi_surface_unmap(surface);
                return Err(E_INVALIDARG);
            };
            st = self.0.state.lock().unwrap();
            st.mapped_dxgi = true;
            st.lock_count = 1;
            // A driver may return a different pitch on the next map.
            // Do not publish a stale larger span from a previous lock.
            st.max_len = total;
            st.cur_len = st.cur_len.min(total);
            st.locked_ptr = scan0 as usize;
            st.locked_base = base as usize;
            st.locked_pitch = pitch;
            return Ok((scan0, pitch, base, total));
        }
        // Fallback: if resource is a CPU-mappable D3D12 buffer, lock directly.
        if let Some(d3d_res) = crate::d3d12::resource::from_ptr(st.resource as *mut c_void) {
            if let Some(p) = d3d_res.r.cpu_ptr() {
                let len = d3d_res.r.desc.Width.min(u32::MAX as u64) as u32;
                st.max_len = len;
                st.lock_count = 1;
                st.locked_ptr = p as usize;
                st.locked_base = p as usize;
                st.locked_pitch = st.row_bytes.max(len) as i32;
                return Ok((p, st.locked_pitch, p, len));
            }
        }
        // Fallback shadow linear buffer.
        let need = st
            .max_len
            .max(st.row_bytes.saturating_mul(st.height.max(1))) as usize;
        if st.fallback_buf.len() < need {
            st.fallback_buf.resize(need, 0);
        }
        let base = st.fallback_buf.as_mut_ptr();
        let stride = st.row_bytes.max(1);
        let (scan0, pitch) = if st.bottom_up && st.height > 1 {
            let off = (st.height as usize - 1) * (stride as usize);
            (base.add(off), -(stride as i32))
        } else {
            (base, stride as i32)
        };
        st.lock_count = 1;
        st.locked_ptr = scan0 as usize;
        st.locked_base = base as usize;
        st.locked_pitch = pitch;
        Ok((scan0, pitch, base, st.max_len))
    }

    unsafe fn release_lock(&self) -> HRESULT {
        let mut st = self.0.state.lock().unwrap();
        if st.lock_count == 0 {
            return WAS_UNLOCKED;
        }
        st.lock_count -= 1;
        if st.lock_count != 0 {
            return S_OK;
        }
        st.locked_ptr = 0;
        st.locked_base = 0;
        if st.mapped_dxgi {
            st.mapped_dxgi = false;
            let surface = st.dxgi_surface as *mut c_void;
            drop(st);
            return dxgi_surface_unmap(surface);
        }
        S_OK
    }

    unsafe fn finish_copy(&self, hr: HRESULT) -> HRESULT {
        let unlock = self.release_lock();
        if hr < 0 {
            hr
        } else {
            unlock
        }
    }
}

// Primary IMFMediaBuffer slots (0..7)
unsafe extern "win64" fn dxgisurf_media_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = dxgibuf_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    dxgibuf_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn dxgisurf_media_add_ref(this: usize) -> u32 {
    let Some(obj) = dxgibuf_from_offset(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn dxgisurf_media_release(this: usize) -> u32 {
    if this == 0 {
        return 0;
    }
    dxgibuf_release_inner(this as *mut DxgiSurfBufObj)
}

unsafe extern "win64" fn dxgisurf_media_lock(
    this: usize,
    ppb_buffer: *mut *mut u8,
    pcb_max_length: *mut u32,
    pcb_current_length: *mut u32,
) -> HRESULT {
    if ppb_buffer.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = dxgibuf_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let access = match obj.reserve() {
        Ok(access) => access,
        Err(hr) => return hr,
    };
    match access.acquire_lock() {
        Ok((_, _, base, max_len)) => {
            std::ptr::write_unaligned(ppb_buffer, base);
            if !pcb_max_length.is_null() {
                std::ptr::write_unaligned(pcb_max_length, max_len);
            }
            if !pcb_current_length.is_null() {
                std::ptr::write_unaligned(pcb_current_length, obj.state.lock().unwrap().cur_len);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn dxgisurf_media_unlock(this: usize) -> HRESULT {
    let Some(obj) = dxgibuf_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match obj.reserve() {
        Ok(access) => access.release_lock(),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn dxgisurf_media_get_current_length(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = dxgibuf_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, obj.state.lock().unwrap().cur_len);
    S_OK
}

unsafe extern "win64" fn dxgisurf_media_set_current_length(this: usize, len: u32) -> HRESULT {
    let Some(obj) = dxgibuf_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap();
    if st.max_len > 0 && len > st.max_len {
        return E_INVALIDARG;
    }
    st.cur_len = len;
    S_OK
}

unsafe extern "win64" fn dxgisurf_media_get_max_length(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = dxgibuf_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, obj.state.lock().unwrap().max_len);
    S_OK
}

// Secondary IMF2DBuffer2 slots (0..11)
unsafe extern "win64" fn dxgisurf_2d_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    dxgibuf_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn dxgisurf_2d_add_ref(this: usize) -> u32 {
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn dxgisurf_2d_release(this: usize) -> u32 {
    if this < DXGI_SURF_2D_OFFSET {
        return 0;
    }
    dxgibuf_release_inner((this - DXGI_SURF_2D_OFFSET) as *mut DxgiSurfBufObj)
}

unsafe extern "win64" fn dxgisurf_2d_lock2d(
    this: usize,
    ppb_scanline0: *mut *mut u8,
    pl_pitch: *mut i32,
) -> HRESULT {
    if ppb_scanline0.is_null() || pl_pitch.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let access = match obj.reserve() {
        Ok(access) => access,
        Err(hr) => return hr,
    };
    match access.acquire_lock() {
        Ok((scan0, pitch, _, _)) => {
            std::ptr::write_unaligned(ppb_scanline0, scan0);
            std::ptr::write_unaligned(pl_pitch, pitch);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn dxgisurf_2d_unlock2d(this: usize) -> HRESULT {
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    match obj.reserve() {
        Ok(access) => access.release_lock(),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn dxgisurf_2d_get_scanline0_and_pitch(
    this: usize,
    ppb_scanline0: *mut *mut u8,
    pl_pitch: *mut i32,
) -> HRESULT {
    if ppb_scanline0.is_null() || pl_pitch.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap();
    if obj.busy.load(Ordering::Acquire) {
        return MF_E_INVALIDREQUEST;
    }
    if st.lock_count == 0 || st.locked_ptr == 0 {
        return WAS_UNLOCKED;
    }
    std::ptr::write_unaligned(ppb_scanline0, st.locked_ptr as *mut u8);
    std::ptr::write_unaligned(pl_pitch, st.locked_pitch);
    S_OK
}

unsafe extern "win64" fn dxgisurf_2d_is_contiguous_format(this: usize, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap();
    let contig = !st.bottom_up && st.dxgi_surface == 0;
    std::ptr::write_unaligned(out, if contig { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn dxgisurf_2d_get_contiguous_length(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap();
    // IMF2DBuffer::GetContiguousLength describes ContiguousCopyTo/From.
    // Mapping a live surface can change its pitch and Lock2DSize span, but
    // the padding in that span never contributes to the packed image.
    let len = if st.dxgi_surface != 0 {
        let Some(packed) = st.row_bytes.checked_mul(st.height) else {
            return E_INVALIDARG;
        };
        packed
    } else {
        st.row_bytes
            .saturating_mul(st.height.max(1))
            .max(st.max_len)
    };
    std::ptr::write_unaligned(out, len);
    S_OK
}

unsafe extern "win64" fn dxgisurf_2d_contiguous_copy_to(
    this: usize,
    dest: *mut u8,
    dest_len: u32,
) -> HRESULT {
    if dest.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let access = match obj.reserve() {
        Ok(access) => access,
        Err(hr) => return hr,
    };
    let (row_bytes, height) = {
        let st = obj.state.lock().unwrap();
        (st.row_bytes, st.height.max(1))
    };
    let Some(needed) = row_bytes.checked_mul(height) else {
        return E_INVALIDARG;
    };
    if dest_len < needed {
        return E_INVALIDARG;
    }
    let (scan0, pitch, _, _) = match access.acquire_lock() {
        Ok(x) => x,
        Err(hr) => return hr,
    };
    let hr = copy_image_rows(
        dest,
        row_bytes as i32,
        scan0,
        pitch,
        row_bytes,
        height,
    );
    access.finish_copy(hr)
}

unsafe extern "win64" fn dxgisurf_2d_contiguous_copy_from(
    this: usize,
    src: *const u8,
    src_len: u32,
) -> HRESULT {
    if src.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let access = match obj.reserve() {
        Ok(access) => access,
        Err(hr) => return hr,
    };
    let (row_bytes, height) = {
        let st = obj.state.lock().unwrap();
        (st.row_bytes, st.height.max(1))
    };
    let Some(needed) = row_bytes.checked_mul(height) else {
        return E_INVALIDARG;
    };
    if src_len < needed {
        return E_INVALIDARG;
    }
    let (scan0, pitch, _, _) = match access.acquire_lock() {
        Ok(x) => x,
        Err(hr) => return hr,
    };
    let hr = copy_image_rows(
        scan0,
        pitch,
        src,
        row_bytes as i32,
        row_bytes,
        height,
    );
    let hr = access.finish_copy(hr);
    if hr >= 0 {
        obj.state.lock().unwrap().cur_len = needed;
    }
    hr
}

unsafe extern "win64" fn dxgisurf_2d_lock2d_size(
    this: usize,
    _flags: u32,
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
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let access = match obj.reserve() {
        Ok(access) => access,
        Err(hr) => return hr,
    };
    match access.acquire_lock() {
        Ok((scan0, pitch, base, max_len)) => {
            std::ptr::write_unaligned(ppb_scanline0, scan0);
            std::ptr::write_unaligned(pl_pitch, pitch);
            std::ptr::write_unaligned(ppb_buffer_start, base);
            std::ptr::write_unaligned(pcb_buffer_length, max_len);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn dxgisurf_2d_copy2d_to(this: usize, dest_2d: *mut c_void) -> HRESULT {
    if dest_2d.is_null() {
        return E_POINTER;
    }
    if dest_2d as usize == this {
        return S_OK;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_2D_OFFSET) else {
        return E_INVALIDARG;
    };
    let access = match obj.reserve() {
        Ok(access) => access,
        Err(hr) => return hr,
    };
    let (src_scan0, src_pitch, _, _) = match access.acquire_lock() {
        Ok(x) => x,
        Err(hr) => return hr,
    };
    let (row_bytes, height) = {
        let st = obj.state.lock().unwrap();
        (st.row_bytes, st.height.max(1))
    };
    let hr = copy_to_2d_destination(dest_2d, src_scan0, src_pitch, row_bytes, height);
    access.finish_copy(hr)
}

// Secondary IMFDXGIBuffer slots (0..6)
unsafe extern "win64" fn dxgisurf_dxgi_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_DXGI_OFFSET) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    dxgibuf_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn dxgisurf_dxgi_add_ref(this: usize) -> u32 {
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_DXGI_OFFSET) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn dxgisurf_dxgi_release(this: usize) -> u32 {
    if this < DXGI_SURF_DXGI_OFFSET {
        return 0;
    }
    dxgibuf_release_inner((this - DXGI_SURF_DXGI_OFFSET) as *mut DxgiSurfBufObj)
}

unsafe extern "win64" fn dxgisurf_get_resource(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let (Some(obj), Some(iid)) = (
        dxgibuf_from_offset(this, DXGI_SURF_DXGI_OFFSET),
        read_guid(riid),
    ) else {
        return E_INVALIDARG;
    };
    obj.query_resource(&iid, ppv, true)
}

unsafe extern "win64" fn dxgisurf_get_subresource_index(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_DXGI_OFFSET) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, obj.state.lock().unwrap().subresource_index);
    S_OK
}

unsafe extern "win64" fn dxgisurf_get_unknown(
    this: usize,
    guid_key: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let (Some(obj), Some(k), Some(iid)) = (
        dxgibuf_from_offset(this, DXGI_SURF_DXGI_OFFSET),
        read_guid(guid_key),
        read_guid(riid),
    ) else {
        return E_INVALIDARG;
    };
    // Keep the original alive if a reentrant QI clears this key.
    let value = obj.state.lock().unwrap().unknowns.get(&k).cloned();
    let Some(unk) = value else {
        return MF_E_NOT_FOUND;
    };
    com_call_qi(unk.as_ptr(), &iid, ppv)
}

unsafe extern "win64" fn dxgisurf_set_unknown(
    this: usize,
    guid_key: *const Guid,
    p_unk: *mut c_void,
) -> HRESULT {
    let (Some(obj), Some(k)) = (
        dxgibuf_from_offset(this, DXGI_SURF_DXGI_OFFSET),
        read_guid(guid_key),
    ) else {
        return E_INVALIDARG;
    };
    let value = ComPtr::retain(p_unk).map(Arc::new);
    let old = {
        let mut st = obj.state.lock().unwrap();
        // Wine 12.0-rc2 dlls/mfplat/tests/mfplat.c verifies that an
        // existing D3D11 association must be cleared before replacement.
        if st.dxgi_surface != 0 && value.is_some() && st.unknowns.contains_key(&k) {
            drop(st);
            return 0x8007_1392u32 as HRESULT; // HRESULT_FROM_WIN32(ERROR_OBJECT_ALREADY_EXISTS)
        }
        match value {
            Some(value) => st.unknowns.insert(k, value),
            None => st.unknowns.remove(&k),
        }
    };
    drop(old);
    S_OK
}

fn dxgisurf_media_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            dxgisurf_media_qi as *const () as usize,
            dxgisurf_media_add_ref as *const () as usize,
            dxgisurf_media_release as *const () as usize,
            dxgisurf_media_lock as *const () as usize,
            dxgisurf_media_unlock as *const () as usize,
            dxgisurf_media_get_current_length as *const () as usize,
            dxgisurf_media_set_current_length as *const () as usize,
            dxgisurf_media_get_max_length as *const () as usize,
        ])
    })
}

fn dxgisurf_2d_vtable() -> &'static [usize; 12] {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            dxgisurf_2d_qi as *const () as usize,
            dxgisurf_2d_add_ref as *const () as usize,
            dxgisurf_2d_release as *const () as usize,
            dxgisurf_2d_lock2d as *const () as usize,
            dxgisurf_2d_unlock2d as *const () as usize,
            dxgisurf_2d_get_scanline0_and_pitch as *const () as usize,
            dxgisurf_2d_is_contiguous_format as *const () as usize,
            dxgisurf_2d_get_contiguous_length as *const () as usize,
            dxgisurf_2d_contiguous_copy_to as *const () as usize,
            dxgisurf_2d_contiguous_copy_from as *const () as usize,
            dxgisurf_2d_lock2d_size as *const () as usize,
            dxgisurf_2d_copy2d_to as *const () as usize,
        ])
    })
}

fn dxgisurf_dxgi_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            dxgisurf_dxgi_qi as *const () as usize,
            dxgisurf_dxgi_add_ref as *const () as usize,
            dxgisurf_dxgi_release as *const () as usize,
            dxgisurf_get_resource as *const () as usize,
            dxgisurf_get_subresource_index as *const () as usize,
            dxgisurf_get_unknown as *const () as usize,
            dxgisurf_set_unknown as *const () as usize,
        ])
    })
}

// Secondary IMFGetService slots (0..4) answering MR_BUFFER_SERVICE -> QI underlying surface.
unsafe extern "win64" fn dxgisurf_service_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_SERVICE_OFFSET) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    dxgibuf_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn dxgisurf_service_add_ref(this: usize) -> u32 {
    let Some(obj) = dxgibuf_from_offset(this, DXGI_SURF_SERVICE_OFFSET) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn dxgisurf_service_release(this: usize) -> u32 {
    if this < DXGI_SURF_SERVICE_OFFSET {
        return 0;
    }
    dxgibuf_release_inner((this - DXGI_SURF_SERVICE_OFFSET) as *mut DxgiSurfBufObj)
}

unsafe extern "win64" fn dxgisurf_get_service(
    this: usize,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let (Some(obj), Some(svc), Some(iid)) = (
        dxgibuf_from_offset(this, DXGI_SURF_SERVICE_OFFSET),
        read_guid(guid_service),
        read_guid(riid),
    ) else {
        return E_INVALIDARG;
    };
    if svc != MR_BUFFER_SERVICE {
        return MF_E_UNSUPPORTED_SERVICE;
    }
    obj.query_resource(&iid, ppv, false)
}

fn dxgisurf_service_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            dxgisurf_service_qi as *const () as usize,
            dxgisurf_service_add_ref as *const () as usize,
            dxgisurf_service_release as *const () as usize,
            dxgisurf_get_service as *const () as usize,
        ])
    })
}

pub(super) unsafe fn create_dxgi_surface_buffer(
    riid: *const Guid,
    punk_surface: *mut c_void,
    u_subresource_index: u32,
    f_bottom_up_when_linear: BOOL,
    pp_buffer: *mut *mut c_void,
) -> HRESULT {
    if pp_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_buffer);
    let Some(req_iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if punk_surface.is_null() {
        return E_INVALIDARG;
    }

    // Verify the surface supports the requested IID (e.g., ID3D11Texture2D, IDXGISurface, ID3D12Resource).
    let mut queried: *mut c_void = std::ptr::null_mut();
    let qhr = com_call_qi(punk_surface, &req_iid, &mut queried);
    if qhr < 0 || queried.is_null() {
        return if qhr < 0 { qhr } else { E_NOINTERFACE };
    }

    // Also probe IDXGISurface for live 2D dimensions & Map/Unmap support.
    let mut dxgi_surf: *mut c_void = std::ptr::null_mut();
    let _ = com_call_qi(punk_surface, &crate::d3d11::types::IID_IDXGISurface, &mut dxgi_surf);

    let (height, row_bytes, max_len) = if !dxgi_surf.is_null() {
        let d = match dxgi_surface_get_desc(dxgi_surf) {
            Ok(desc) => desc,
            Err(hr) => {
                // The resource and surface each own a QI reference, even
                // when the two queries returned the same interface pointer.
                com_call_release(dxgi_surf);
                com_call_release(queried);
                return hr;
            }
        };
        let fi = d3d12_metal::format::info(d.format);
        let bpp = if fi.bytes > 0 { fi.bytes as u32 } else { 4 };
        let rb = d.width.saturating_mul(bpp);
        let total = rb.saturating_mul(d.height.max(1));
        (d.height.max(1), rb, total)
    } else if let Some(d3d_res) = crate::d3d12::resource::from_ptr(queried) {
        let w = d3d_res.r.desc.Width.min(u32::MAX as u64) as u32;
        let h = d3d_res.r.desc.Height.max(1);
        (h, w, w.saturating_mul(h))
    } else {
        (1, 0, 0)
    };

    let obj = Box::new(DxgiSurfBufObj {
        vtbl_media: dxgisurf_media_vtable().as_ptr(),
        vtbl_2d: dxgisurf_2d_vtable().as_ptr(),
        vtbl_dxgi: dxgisurf_dxgi_vtable().as_ptr(),
        vtbl_service: dxgisurf_service_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        busy: AtomicBool::new(false),
        state: Mutex::new(DxgiSurfBufState {
            resource: queried as usize,
            dxgi_surface: dxgi_surf as usize,
            subresource_index: u_subresource_index,
            bottom_up: f_bottom_up_when_linear != 0,
            height,
            row_bytes,
            max_len,
            cur_len: max_len,
            locked_ptr: 0,
            locked_base: 0,
            locked_pitch: row_bytes as i32,
            mapped_dxgi: false,
            lock_count: 0,
            fallback_buf: Vec::new(),
            unknowns: HashMap::new(),
        }),
    });
    std::ptr::write_unaligned(pp_buffer, Box::into_raw(obj) as *mut c_void);
    S_OK
}
