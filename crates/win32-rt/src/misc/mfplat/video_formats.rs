//! D3D9-backed Media Foundation video buffers and video sample allocators.
//! Adapted from Wine 12.0-rc2 dlls/mfplat/buffer.c (Copyright 2018
//! Alistair Leslie-Hughes), dlls/evr/sample.c (Copyright 2020 Nikolay
//! Sivov), and dlls/mfplat/sample.c (Copyright 2021 Nikolay Sivov for
//! CodeWeavers), LGPL-2.1-or-later. COM calls use the runtime's guest bridge.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, read_guid, register_vtable_once, write_null_out,
    ComPtr, Guid, IID_IUnknown,
};
use crate::misc::d3d9::{IID_IDirect3DSurface9, D3DLOCKED_RECT, D3DSURFACE_DESC};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK,
};

use super::buffer::{copy_image_rows, media_buffer_2d_size};
use super::format_helpers::{checked_stride_for_format, lookup_video_format, mediatype_guid};
use super::{
    IID_IMF2DBuffer, IID_IMF2DBuffer2, IID_IMFGetService, IID_IMFMediaBuffer,
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST, MR_BUFFER_SERVICE,
};

pub(super) const WAS_UNLOCKED: HRESULT = 0x8007_02cbu32 as HRESULT;
const WAS_LOCKED: HRESULT = 0x8007_02cdu32 as HRESULT;
const MF_E_UNEXPECTED: HRESULT = 0xc00d_36bbu32 as HRESULT;
const D3D9_BYTES_LIMIT: u32 = 64 * 1024 * 1024;
const LOCK_WRITE: u32 = 2;
const LOCK_READ_WRITE: u32 = 3;

#[derive(Clone, Copy)]
struct SurfaceMap {
    first: usize,
    pitch: i32,
    bytes: u32,
}

enum SurfaceLocks {
    Free,
    // A guest method is executing. Reentry must neither call LockRect
    // again nor observe a pointer still being mapped or unmapped.
    Busy,
    Linear {
        data: Vec<u8>,
        count: u32,
    },
    Direct {
        rect: SurfaceMap,
        flags: u32,
        count: u32,
    },
}

#[repr(C)]
struct SurfaceBuffer {
    media: *const usize,
    two_d: *const usize,
    service: *const usize,
    refs: AtomicU32,
    current: AtomicU32,
    surface: ComPtr,
    row: u32,
    active: u32,
    height: u32,
    length: u32,
    bottom_up: bool,
    locks: Mutex<SurfaceLocks>,
}

const BUF_2D: usize = std::mem::offset_of!(SurfaceBuffer, two_d);
const BUF_SERVICE: usize = std::mem::offset_of!(SurfaceBuffer, service);

impl SurfaceBuffer {
    unsafe fn from<'a>(this: usize, offset: usize) -> Option<&'a Self> {
        (this > offset).then(|| &*((this - offset) as *const Self))
    }

    unsafe fn map(&self) -> Result<SurfaceMap, HRESULT> {
        let mut rect = D3DLOCKED_RECT {
            pitch: 0,
            bits: null_mut(),
        };
        let hr = com_call_slot(
            self.surface.as_ptr(),
            13,
            (&mut rect as *mut D3DLOCKED_RECT) as u64,
            0,
            0,
        );
        if hr < 0 {
            return Err(hr);
        }
        // The native D3D9 backend limits the allocation in new_surface_raw
        // to 64 MiB even if GetDesc reports a larger logical surface.
        let first = rect.bits as usize;
        let pitch = rect.pitch.unsigned_abs();
        let Some(bytes) = pitch.checked_mul(self.height).filter(|&bytes| {
            if pitch < self.active || bytes > D3D9_BYTES_LIMIT {
                return false;
            }
            let offset = if rect.pitch < 0 { bytes - pitch } else { 0 };
            first
                .checked_sub(offset as usize)
                .filter(|&start| start != 0)
                .and_then(|start| start.checked_add(bytes as usize))
                .is_some()
        }) else {
            self.unmap();
            return Err(MF_E_INVALIDMEDIATYPE);
        };
        Ok(SurfaceMap {
            first,
            pitch: rect.pitch,
            bytes,
        })
    }

    unsafe fn unmap(&self) -> HRESULT {
        com_call_slot(self.surface.as_ptr(), 14, 0, 0, 0)
    }

    unsafe fn transfer(&self, linear: *mut u8, to_surface: bool) -> HRESULT {
        let rect = match self.map() {
            Ok(rect) => rect,
            Err(hr) => return hr,
        };
        let (line, stride) = if self.bottom_up {
            (
                linear.add((self.length - self.row) as usize),
                -(self.row as i32),
            )
        } else {
            (linear, self.row as i32)
        };
        let hr = if to_surface {
            copy_image_rows(
                rect.first as *mut u8,
                rect.pitch,
                line,
                stride,
                self.active,
                self.height,
            )
        } else {
            copy_image_rows(
                line,
                stride,
                rect.first as *const u8,
                rect.pitch,
                self.active,
                self.height,
            )
        };
        let unlock = self.unmap();
        if hr < 0 {
            hr
        } else {
            unlock
        }
    }

    fn locks(&self) -> std::sync::MutexGuard<'_, SurfaceLocks> {
        self.locks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for SurfaceBuffer {
    fn drop(&mut self) {
        let direct = matches!(
            self.locks.get_mut().unwrap_or_else(|e| e.into_inner()),
            SurfaceLocks::Direct { .. }
        );
        if direct {
            unsafe {
                self.unmap();
            }
        }
    }
}

unsafe extern "win64" fn buffer_qi<const OFFSET: usize>(
    this: usize,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let (Some(buffer), Some(iid)) = (SurfaceBuffer::from(this, OFFSET), read_guid(riid)) else {
        return E_INVALIDARG;
    };
    let offset = match iid {
        IID_IUnknown | IID_IMFMediaBuffer => 0,
        IID_IMF2DBuffer | IID_IMF2DBuffer2 => BUF_2D,
        IID_IMFGetService => BUF_SERVICE,
        _ => return E_NOINTERFACE,
    };
    buffer.refs.fetch_add(1, Ordering::Relaxed);
    out.write_unaligned((this - OFFSET + offset) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn buffer_add_ref<const OFFSET: usize>(this: usize) -> u32 {
    let Some(buffer) = SurfaceBuffer::from(this, OFFSET) else {
        return 0;
    };
    buffer.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn buffer_release<const OFFSET: usize>(this: usize) -> u32 {
    let Some(buffer) = SurfaceBuffer::from(this, OFFSET) else {
        return 0;
    };
    let old = buffer.refs.fetch_sub(1, Ordering::AcqRel);
    if old == 1 {
        drop(Box::from_raw((this - OFFSET) as *mut SurfaceBuffer));
    }
    old.saturating_sub(1)
}

unsafe extern "win64" fn buffer_service(
    this: usize,
    service: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let (Some(buffer), Some(service), Some(iid)) = (
        SurfaceBuffer::from(this, BUF_SERVICE),
        read_guid(service),
        read_guid(iid),
    ) else {
        return E_INVALIDARG;
    };
    if service != MR_BUFFER_SERVICE {
        return E_NOTIMPL;
    }
    com_call_qi(buffer.surface.as_ptr(), &iid, out)
}

unsafe extern "win64" fn buffer_lock(
    this: usize,
    data: *mut *mut u8,
    maximum: *mut u32,
    current: *mut u32,
) -> HRESULT {
    if data.is_null() {
        return E_POINTER;
    }
    let Some(buffer) = SurfaceBuffer::from(this, 0) else {
        return E_INVALIDARG;
    };
    let mut locks = buffer.locks();
    let address = match &mut *locks {
        SurfaceLocks::Linear { data, count } => {
            let Some(next) = count.checked_add(1) else {
                return WAS_LOCKED;
            };
            *count = next;
            data.as_mut_ptr()
        }
        SurfaceLocks::Free => {
            *locks = SurfaceLocks::Busy;
            drop(locks);
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(buffer.length as usize).is_err() {
                *buffer.locks() = SurfaceLocks::Free;
                return E_OUTOFMEMORY;
            }
            bytes.resize(buffer.length as usize, 0);
            let address = bytes.as_mut_ptr();
            let hr = buffer.transfer(address, false);
            if hr < 0 {
                *buffer.locks() = SurfaceLocks::Free;
                return hr;
            }
            *buffer.locks() = SurfaceLocks::Linear {
                data: bytes,
                count: 1,
            };
            address
        }
        _ => return MF_E_INVALIDREQUEST,
    };
    data.write_unaligned(address);
    if !maximum.is_null() {
        maximum.write_unaligned(buffer.length);
    }
    if !current.is_null() {
        current.write_unaligned(buffer.length);
    }
    S_OK
}

unsafe extern "win64" fn buffer_unlock(this: usize) -> HRESULT {
    let Some(buffer) = SurfaceBuffer::from(this, 0) else {
        return E_INVALIDARG;
    };
    let mut locks = buffer.locks();
    let SurfaceLocks::Linear { count, data } = &mut *locks else {
        return WAS_UNLOCKED;
    };
    *count -= 1;
    if *count != 0 {
        return S_OK;
    }
    let mut bytes = std::mem::take(data);
    *locks = SurfaceLocks::Busy;
    drop(locks);
    let hr = buffer.transfer(bytes.as_mut_ptr(), true);
    *buffer.locks() = SurfaceLocks::Free;
    hr
}

unsafe extern "win64" fn buffer_get_current(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(buffer) = SurfaceBuffer::from(this, 0) else {
        return E_INVALIDARG;
    };
    out.write_unaligned(buffer.current.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn buffer_set_current(this: usize, value: u32) -> HRESULT {
    let Some(buffer) = SurfaceBuffer::from(this, 0) else {
        return E_INVALIDARG;
    };
    // A D3D9 surface allows a logical length larger than its lock span.
    buffer.current.store(value, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn buffer_length<const OFFSET: usize>(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(buffer) = SurfaceBuffer::from(this, OFFSET) else {
        return E_INVALIDARG;
    };
    out.write_unaligned(buffer.length);
    S_OK
}

unsafe fn lock_surface_2d(this: usize, flags: u32) -> Result<SurfaceMap, HRESULT> {
    let buffer = SurfaceBuffer::from(this, BUF_2D).ok_or(E_INVALIDARG)?;
    let mut locks = buffer.locks();
    match &mut *locks {
        SurfaceLocks::Linear { .. } => Err(MF_E_UNEXPECTED),
        SurfaceLocks::Busy => Err(MF_E_INVALIDREQUEST),
        SurfaceLocks::Direct {
            flags: first,
            rect,
            count,
        } => {
            // Wine's D3D9 tests observe Windows enforcing exclusivity
            // only when the initial lock is write-only.
            if *first == LOCK_WRITE && flags != LOCK_WRITE {
                return Err(WAS_LOCKED);
            }
            *count = count.checked_add(1).ok_or(WAS_LOCKED)?;
            Ok(*rect)
        }
        SurfaceLocks::Free => {
            *locks = SurfaceLocks::Busy;
            drop(locks);
            let result = buffer.map();
            *buffer.locks() = match result {
                Ok(rect) => SurfaceLocks::Direct {
                    rect,
                    flags,
                    count: 1,
                },
                Err(_) => SurfaceLocks::Free,
            };
            result
        }
    }
}

unsafe extern "win64" fn lock_2d(this: usize, first: *mut *mut u8, pitch: *mut i32) -> HRESULT {
    if first.is_null() || pitch.is_null() {
        return E_POINTER;
    }
    match lock_surface_2d(this, LOCK_READ_WRITE) {
        Ok(rect) => {
            first.write_unaligned(rect.first as *mut u8);
            pitch.write_unaligned(rect.pitch);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn unlock_2d(this: usize) -> HRESULT {
    let Some(buffer) = SurfaceBuffer::from(this, BUF_2D) else {
        return E_INVALIDARG;
    };
    let mut locks = buffer.locks();
    let SurfaceLocks::Direct { count, .. } = &mut *locks else {
        return WAS_UNLOCKED;
    };
    *count -= 1;
    if *count != 0 {
        return S_OK;
    }
    *locks = SurfaceLocks::Busy;
    drop(locks);
    let hr = buffer.unmap();
    *buffer.locks() = SurfaceLocks::Free;
    hr
}

unsafe extern "win64" fn scanline_2d(this: usize, first: *mut *mut u8, pitch: *mut i32) -> HRESULT {
    if first.is_null() || pitch.is_null() {
        return E_POINTER;
    }
    let Some(buffer) = SurfaceBuffer::from(this, BUF_2D) else {
        return E_INVALIDARG;
    };
    let locks = buffer.locks();
    if let SurfaceLocks::Direct { rect, .. } = &*locks {
        first.write_unaligned(rect.first as *mut u8);
        pitch.write_unaligned(rect.pitch);
        S_OK
    } else {
        first.write_unaligned(null_mut());
        pitch.write_unaligned(0);
        WAS_UNLOCKED
    }
}

unsafe extern "win64" fn contiguous_2d(this: usize, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this <= BUF_2D {
        return E_INVALIDARG;
    }
    out.write_unaligned(FALSE);
    S_OK
}

unsafe extern "win64" fn copy_2d<const TO_SURFACE: bool>(
    this: usize,
    data: *mut u8,
    bytes: u32,
) -> HRESULT {
    if data.is_null() {
        return E_POINTER;
    }
    let Some(buffer) = SurfaceBuffer::from(this, BUF_2D) else {
        return E_INVALIDARG;
    };
    if bytes < buffer.length
        || (data as usize)
            .checked_add(buffer.length as usize)
            .is_none()
    {
        return E_INVALIDARG;
    }
    let mut locks = buffer.locks();
    if !matches!(*locks, SurfaceLocks::Free) {
        return MF_E_INVALIDREQUEST;
    }
    *locks = SurfaceLocks::Busy;
    drop(locks);
    let hr = buffer.transfer(data, TO_SURFACE);
    *buffer.locks() = SurfaceLocks::Free;
    hr
}

unsafe extern "win64" fn lock_2d_size(
    this: usize,
    flags: u32,
    first: *mut *mut u8,
    pitch: *mut i32,
    start: *mut *mut u8,
    length: *mut u32,
) -> HRESULT {
    if first.is_null() || pitch.is_null() || start.is_null() || length.is_null() {
        return E_POINTER;
    }
    match lock_surface_2d(this, flags) {
        Ok(rect) => {
            let base = if rect.pitch < 0 {
                rect.first - (rect.bytes - rect.pitch.unsigned_abs()) as usize
            } else {
                rect.first
            };
            first.write_unaligned(rect.first as *mut u8);
            pitch.write_unaligned(rect.pitch);
            start.write_unaligned(base as *mut u8);
            length.write_unaligned(rect.bytes);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn copy_2d_to(this: usize, destination: *mut c_void) -> HRESULT {
    if destination.is_null() {
        return E_POINTER;
    }
    let Some(buffer) = SurfaceBuffer::from(this, BUF_2D) else {
        return E_INVALIDARG;
    };
    let mut bytes = Vec::<u8>::new();
    if bytes.try_reserve_exact(buffer.length as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    bytes.resize(buffer.length as usize, 0);
    let hr = copy_2d::<false>(this, bytes.as_mut_ptr(), buffer.length);
    if hr < 0 {
        return hr;
    }
    // The destination can use a different pitch and memory orientation.
    // Snapshot first to handle aliases and avoid calling guest code while
    // holding a D3D9 lock. Verify both ends of the destination rectangle.
    let (src, stride) = if buffer.bottom_up {
        (
            bytes.as_ptr().add((buffer.length - buffer.row) as usize),
            -(buffer.row as i32),
        )
    } else {
        (bytes.as_ptr(), buffer.row as i32)
    };
    copy_to_2d_destination(destination, src, stride, buffer.active, buffer.height)
}

/// Lock the destination through IMF2DBuffer2::Lock2DSize so a guest-supplied
/// rectangle with the right pitch but insufficient height cannot overrun.
pub(super) unsafe fn copy_to_2d_destination(
    destination: *mut c_void,
    src: *const u8,
    stride: i32,
    active: u32,
    height: u32,
) -> HRESULT {
    if height == 0 {
        return E_INVALIDARG;
    }
    let mut line = null_mut::<u8>();
    let mut pitch = 0i32;
    let mut start = null_mut::<u8>();
    let mut length = 0u32;
    let args = [
        u64::from(LOCK_WRITE),
        (&mut line as *mut *mut u8) as u64,
        (&mut pitch as *mut i32) as u64,
        (&mut start as *mut *mut u8) as u64,
        (&mut length as *mut u32) as u64,
    ];
    let hr = com_call_slot_raw(destination, 10, &args).map_or(E_NOTIMPL, |v| v as HRESULT);
    if hr < 0 {
        return hr;
    }
    let first = line as usize;
    let last = first.checked_add_signed((height - 1) as isize * pitch as isize);
    let end = (start as usize).checked_add(length as usize);
    let valid = !start.is_null()
        && pitch.unsigned_abs() >= active
        && last.zip(end).is_some_and(|(last, end)| {
            first.min(last) >= start as usize
                && first
                    .max(last)
                    .checked_add(active as usize)
                    .is_some_and(|n| n <= end)
        });
    let hr = if valid {
        copy_image_rows(line, pitch, src, stride, active, height)
    } else {
        E_INVALIDARG
    };
    let unlock = com_call_slot(destination, 4, 0, 0, 0);
    if hr < 0 {
        hr
    } else {
        unlock
    }
}

fn surface_buffer_vtables() -> (*const usize, *const usize, *const usize) {
    static MEDIA: OnceLock<[usize; 8]> = OnceLock::new();
    static TWO_D: OnceLock<[usize; 12]> = OnceLock::new();
    static SERVICE: OnceLock<[usize; 4]> = OnceLock::new();
    let media = register_vtable_once(&MEDIA, || {
        [
            buffer_qi::<0> as *const () as usize,
            buffer_add_ref::<0> as *const () as usize,
            buffer_release::<0> as *const () as usize,
            buffer_lock as *const () as usize,
            buffer_unlock as *const () as usize,
            buffer_get_current as *const () as usize,
            buffer_set_current as *const () as usize,
            buffer_length::<0> as *const () as usize,
        ]
    });
    let two_d = register_vtable_once(&TWO_D, || {
        [
            buffer_qi::<BUF_2D> as *const () as usize,
            buffer_add_ref::<BUF_2D> as *const () as usize,
            buffer_release::<BUF_2D> as *const () as usize,
            lock_2d as *const () as usize,
            unlock_2d as *const () as usize,
            scanline_2d as *const () as usize,
            contiguous_2d as *const () as usize,
            buffer_length::<BUF_2D> as *const () as usize,
            copy_2d::<false> as *const () as usize,
            copy_2d::<true> as *const () as usize,
            lock_2d_size as *const () as usize,
            copy_2d_to as *const () as usize,
        ]
    });
    let service = register_vtable_once(&SERVICE, || {
        [
            buffer_qi::<BUF_SERVICE> as *const () as usize,
            buffer_add_ref::<BUF_SERVICE> as *const () as usize,
            buffer_release::<BUF_SERVICE> as *const () as usize,
            buffer_service as *const () as usize,
        ]
    });
    (media, two_d, service)
}

pub unsafe extern "win64" fn MFCreateDXSurfaceBuffer(
    riid: *const Guid,
    surface: *mut c_void,
    bottom_up: BOOL,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if read_guid(riid) != Some(IID_IDirect3DSurface9) || surface.is_null() {
        return E_INVALIDARG;
    }
    let mut ptr = null_mut();
    let hr = com_call_qi(surface, &IID_IDirect3DSurface9, &mut ptr);
    if hr < 0 {
        return hr;
    }
    let Some(surface) = ComPtr::from_raw(ptr) else {
        return E_NOINTERFACE;
    };
    let mut desc = D3DSURFACE_DESC::default();
    let hr = com_call_slot(ptr, 12, (&mut desc as *mut D3DSURFACE_DESC) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let subtype = mediatype_guid(desc.format);
    let Some(format) = lookup_video_format(&subtype) else {
        return MF_E_INVALIDMEDIATYPE;
    };
    // IDirect3DSurface9::LockRect exposes exactly one native allocation.
    // A planar surface requires a separately verified chroma plane extent.
    if matches!(
        &desc.format.to_le_bytes(),
        b"NV12"
            | b"P010"
            | b"NV11"
            | b"YV12"
            | b"I420"
            | b"IYUV"
            | b"IMC1"
            | b"IMC2"
            | b"IMC3"
            | b"IMC4"
    ) {
        log::warn!(
            target: "mfplat",
            "MFCreateDXSurfaceBuffer cannot verify chroma plane bounds for D3D9 format {:#x}",
            desc.format,
        );
        return MF_E_INVALIDMEDIATYPE;
    }
    let Some(row) = checked_stride_for_format(format, desc.width) else {
        return E_INVALIDARG;
    };
    let Some(length) = row.checked_mul(desc.height) else {
        return E_INVALIDARG;
    };
    let active = (u64::from(desc.width) * u64::from(format.bpp)).div_ceil(8);
    if length > D3D9_BYTES_LIMIT {
        log::warn!(
            target: "mfplat",
            "MFCreateDXSurfaceBuffer needs {length} bytes, exceeding the D3D9 allocation limit",
        );
        return E_INVALIDARG;
    }
    if length == 0 || active == 0 || active > u64::from(row) {
        return E_INVALIDARG;
    }
    let (media, two_d, service) = surface_buffer_vtables();
    let object = Box::new(SurfaceBuffer {
        media,
        two_d,
        service,
        refs: AtomicU32::new(1),
        current: AtomicU32::new(0),
        surface,
        row,
        active: active as u32,
        height: desc.height,
        length,
        bottom_up: bottom_up != 0,
        locks: Mutex::new(SurfaceLocks::Free),
    });
    out.write_unaligned(Box::into_raw(object).cast());
    S_OK
}

// IMFVideoSampleAllocator and IMFVideoSampleAllocatorEx share their first
// seven slots. The EVR factory exposes the classic, D3D9-only interface.
use super::format_helpers::{map_dx9_to_dxgi, mt_get_u32, MF_MEDIA_TYPE_VIDEO, MF_MT_FRAME_SIZE};
use super::{
    IID_IMFDXGIDeviceManager, MFCreate2DMediaBuffer, MFCreateDXGISurfaceBuffer,
    MF_E_NOT_INITIALIZED, MF_MT_SUBTYPE,
};
use crate::com::guid;
use crate::d3d11::types::{
    IID_ID3D11Device, IID_ID3D11Texture2D, D3D11_TEXTURE2D_DESC, DXGI_SAMPLE_DESC,
};
use crate::misc::dxva2::{IID_IDirect3DDeviceManager9, IID_IDirectXVideoProcessorService};
use crate::misc::evr::{attach_sample_lease, new_video_sample};
use std::collections::VecDeque;
use std::sync::Arc;

const IID_IMFVideoSampleAllocator: Guid = guid("86cbc910-e533-4751-8e3b-f19b5b806a03");
const IID_IMFVideoSampleAllocatorEx: Guid = guid("545b3a48-3283-4f62-866f-a62d8f598f9f");
const IID_IMFVideoSampleAllocatorCallback: Guid = guid("992388b4-3372-4f67-8b6f-c84c071f4751");
const MF_SA_BUFFERS_PER_SAMPLE: Guid = guid("873c5171-1e3d-4e25-988d-b433ce041983");
const MF_SA_D3D11_BINDFLAGS: Guid = guid("eacf97ad-065c-4408-bee3-fdcbfd128be2");
const MF_SA_D3D11_USAGE: Guid = guid("e85fe442-2ca3-486e-a9c7-109dda609880");
const MF_SA_D3D11_SHARED: Guid = guid("7b8f32c3-6d96-4b89-9203-dd38b61414f3");
const MF_SA_D3D11_SHARED_WITHOUT_MUTEX: Guid = guid("39dbd44d-2e44-4931-a4c8-352d3dc42115");
const MF_E_SAMPLEALLOCATOR_CANCELED: HRESULT = 0xc00d_4a3du32 as HRESULT;
const MF_E_SAMPLEALLOCATOR_EMPTY: HRESULT = 0xc00d_4a3eu32 as HRESULT;

enum Manager {
    D3d9(ComPtr),
    Dxgi(ComPtr),
}

struct DeviceHandle<'a> {
    manager: &'a Manager,
    handle: usize,
}

impl Drop for DeviceHandle<'_> {
    fn drop(&mut self) {
        let (manager, slot) = match self.manager {
            Manager::D3d9(ptr) => (ptr, 5),
            Manager::Dxgi(ptr) => (ptr, 3),
        };
        unsafe {
            com_call_slot(manager.as_ptr(), slot, self.handle as u64, 0, 0);
        }
    }
}

struct SurfaceService<'a> {
    device: ComPtr,
    handle: DeviceHandle<'a>,
}

impl Manager {
    // Keep the handle open for the whole batch. Failure to acquire the
    // service or to create a surface must reach the caller unchanged.
    unsafe fn open(&self) -> Result<SurfaceService<'_>, HRESULT> {
        let (manager, open, get_service, iid) = match self {
            Manager::D3d9(manager) => (manager, 4, 9, &IID_IDirectXVideoProcessorService),
            Manager::Dxgi(manager) => (manager, 6, 4, &IID_ID3D11Device),
        };
        let mut handle = 0usize;
        let hr = com_call_slot(
            manager.as_ptr(),
            open,
            (&mut handle as *mut usize) as u64,
            0,
            0,
        );
        if hr < 0 {
            return Err(hr);
        }
        let handle = DeviceHandle {
            manager: self,
            handle,
        };
        let mut out = null_mut::<c_void>();
        let hr = com_call_slot(
            manager.as_ptr(),
            get_service,
            handle.handle as u64,
            (iid as *const Guid) as u64,
            (&mut out as *mut *mut c_void) as u64,
        );
        if hr < 0 {
            return Err(hr);
        }
        let device = ComPtr::from_raw(out).ok_or(E_NOINTERFACE)?;
        Ok(SurfaceService { device, handle })
    }
}

#[derive(Clone, Copy)]
struct Frame {
    format: u32,
    texture: D3D11_TEXTURE2D_DESC,
    buffers: u32,
    extended: bool,
}

impl Frame {
    unsafe fn parse(
        media_type: *mut c_void,
        attrs: *mut c_void,
        extended: bool,
        initial: u32,
    ) -> Result<Self, HRESULT> {
        let check = |hr| {
            if hr >= 0 {
                Ok(())
            } else {
                Err(if extended { hr } else { MF_E_INVALIDMEDIATYPE })
            }
        };
        let mut major = Guid::ZERO;
        check(com_call_slot(
            media_type,
            33,
            (&mut major as *mut Guid) as u64,
            0,
            0,
        ))?;
        if major != MF_MEDIA_TYPE_VIDEO {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let mut size = 0u64;
        check(com_call_slot(
            media_type,
            8,
            (&MF_MT_FRAME_SIZE as *const Guid) as u64,
            (&mut size as *mut u64) as u64,
            0,
        ))?;
        let mut subtype = Guid::ZERO;
        check(com_call_slot(
            media_type,
            10,
            (&MF_MT_SUBTYPE as *const Guid) as u64,
            (&mut subtype as *mut Guid) as u64,
            0,
        ))?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        let format = subtype.d1;
        if width == 0 || height == 0 || subtype != mediatype_guid(format) {
            return Err(MF_E_INVALIDMEDIATYPE);
        }
        let get = |key| mt_get_u32(attrs, key);
        let buffers = get(&MF_SA_BUFFERS_PER_SAMPLE).unwrap_or(1).max(1);
        // Bound a single eager allocation batch to DWORD-sized storage.
        // Include row alignment, all planes and the minimum COM bookkeeping
        // so that tiny images cannot request billions of individual objects.
        // The dynamic maximum is deliberately not charged up front.
        media_buffer_2d_size(width, height, format)?
            .checked_add(std::mem::size_of::<ComPtr>() as u32)
            .and_then(|n| n.checked_mul(buffers))
            .and_then(|n| n.checked_add(std::mem::size_of::<super::sample::SampleObj>() as u32))
            .and_then(|n| n.checked_mul(initial))
            .ok_or(E_OUTOFMEMORY)?;
        let usage = get(&MF_SA_D3D11_USAGE).unwrap_or(0);
        if usage == 1 || usage > 3 {
            return Err(E_INVALIDARG);
        }
        let dxgi = map_dx9_to_dxgi(format);
        let bgra = matches!(dxgi, 87 | 88);
        let usage = if bgra { usage } else { 0 };
        let bind = match (bgra, usage) {
            (true, 0) => 0x08 | 0x20, // shader resource and render target
            (true, 2) => 0x08,        // dynamic shader resource
            _ => 0,
        };
        let mut misc = 0;
        if get(&MF_SA_D3D11_SHARED).unwrap_or(0) != 0 {
            misc |= 0x100; // D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX
        }
        if get(&MF_SA_D3D11_SHARED_WITHOUT_MUTEX).unwrap_or(0) != 0 {
            misc |= 2; // D3D11_RESOURCE_MISC_SHARED
        }
        let texture = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: dxgi,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: usage,
            BindFlags: get(&MF_SA_D3D11_BINDFLAGS).unwrap_or(bind),
            CPUAccessFlags: match usage {
                2 => 0x10000, // dynamic, writable
                3 => 0x30000, // staging, readable and writable
                _ => 0,
            },
            MiscFlags: misc,
        };
        Ok(Self {
            format,
            texture,
            buffers,
            extended,
        })
    }

    unsafe fn create_buffer(
        &self,
        service: Option<&SurfaceService<'_>>,
    ) -> Result<ComPtr, HRESULT> {
        let width = self.texture.Width;
        let height = self.texture.Height;
        let mut out = null_mut();
        let hr = if let Some(service) = service {
            let device = service.device.as_ptr();
            let mut resource = null_mut::<c_void>();
            let target = (&mut resource as *mut *mut c_void) as u64;
            match service.handle.manager {
                Manager::D3d9(_) => {
                    // IDirectXVideoProcessorService::CreateSurface, slot 3.
                    // The ninth argument is the mandatory output pointer.
                    let vtable = device.cast::<*const usize>().read_unaligned();
                    if vtable.is_null() {
                        return Err(E_NOINTERFACE);
                    }
                    let method = vtable.add(3).read_unaligned();
                    let args = [
                        device as u64,
                        u64::from(width),
                        u64::from(height),
                        0,
                        u64::from(self.format),
                        0,
                        0,
                        1,
                        target,
                        0,
                    ];
                    let hr = crate::call_guest10(method, args).ok_or(E_NOTIMPL)? as HRESULT;
                    if hr < 0 {
                        return Err(hr);
                    }
                    let surface = ComPtr::from_raw(resource).ok_or(E_NOINTERFACE)?;
                    MFCreateDXSurfaceBuffer(
                        &IID_IDirect3DSurface9,
                        surface.as_ptr(),
                        FALSE,
                        &mut out,
                    )
                }
                Manager::Dxgi(_) => {
                    if self.texture.Format == 0 {
                        return Err(MF_E_INVALIDMEDIATYPE);
                    }
                    // The keyed-mutex and legacy shared resource flags
                    // are mutually exclusive, including on a device whose
                    // CreateTexture2D does not validate the combination.
                    if self.texture.MiscFlags == (0x100 | 2) {
                        return Err(E_INVALIDARG);
                    }
                    // ID3D11Device::CreateTexture2D
                    let hr = com_call_slot(
                        device,
                        5,
                        (&self.texture as *const D3D11_TEXTURE2D_DESC) as u64,
                        0,
                        target,
                    );
                    if hr < 0 {
                        return Err(hr);
                    }
                    let texture = ComPtr::from_raw(resource).ok_or(E_NOINTERFACE)?;
                    MFCreateDXGISurfaceBuffer(
                        &IID_ID3D11Texture2D,
                        texture.as_ptr(),
                        0,
                        FALSE,
                        &mut out,
                    )
                }
            }
        } else {
            MFCreate2DMediaBuffer(width, height, self.format, FALSE, &mut out)
        };
        if hr < 0 {
            return Err(hr);
        }
        ComPtr::from_raw(out).ok_or(E_NOINTERFACE)
    }

    unsafe fn create_sample(
        &self,
        service: Option<&SurfaceService<'_>>,
    ) -> Result<ComPtr, HRESULT> {
        let sample = new_video_sample(!self.extended);
        for _ in 0..self.buffers {
            let buffer = self.create_buffer(service)?;
            let hr = com_call_slot(sample.as_ptr(), 42, buffer.as_usize() as u64, 0, 0);
            if hr < 0 {
                return Err(hr);
            }
        }
        Ok(sample)
    }
}

struct Pool {
    generation: Arc<()>,
    frame: Frame,
    free: VecDeque<ComPtr>,
    created: u32,
    max: u32,
    manager: Option<Arc<Manager>>,
    base_init: bool,
    _attributes: Option<ComPtr>,
}

struct AllocationFormat {
    // Snapshot the dimensions and subtype. The caller can subsequently
    // modify the retained media type through another interface.
    key: (u32, u32, u32),
    _media: ComPtr,
}

#[derive(Default)]
struct AllocatorState {
    manager: Option<Arc<Manager>>,
    callback: Option<Arc<ComPtr>>,
    pool: Option<Pool>,
    // The extended allocator keeps the last media type across Uninitialize.
    // Samples and initialization attributes are owned solely by the pool.
    format: Option<Arc<AllocationFormat>>,
    // A manager switch, reinit or uninit occurring during a guest call
    // invalidates a pending initialization, never an outstanding sample.
    revision: u64,
}

#[repr(C)]
struct Allocator {
    vtable: *const usize,
    callback_vtable: *const usize,
    refs: AtomicU32,
    extended: bool,
    state: Mutex<AllocatorState>,
}

const CALLBACK: usize = std::mem::offset_of!(Allocator, callback_vtable);

impl Allocator {
    unsafe fn from<'a>(this: usize, offset: usize) -> Option<&'a Self> {
        (this > offset).then(|| &*((this - offset) as *const Self))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, AllocatorState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn initialize(
        &self,
        initial: u32,
        max: u32,
        attrs: *mut c_void,
        ty: *mut c_void,
        base_init: bool,
    ) -> Result<(), HRESULT> {
        if ty.is_null() {
            return Err(E_POINTER);
        }
        if initial > max || max > i32::MAX as u32 {
            return Err(E_INVALIDARG);
        }
        let (initial, max) = (initial.max(1), max.max(1));
        let (revision, manager) = {
            let state = self.state();
            (state.revision, state.manager.clone())
        };
        let frame = Frame::parse(ty, attrs, self.extended, initial)?;
        let format = if self.extended {
            let key = (frame.format, frame.texture.Width, frame.texture.Height);
            let previous = {
                let state = self.state();
                if revision != state.revision {
                    return Err(MF_E_SAMPLEALLOCATOR_CANCELED);
                }
                let previous = state.format.as_ref().filter(|f| f.key == key);
                // Repeating InitializeSampleAllocator on an Ex object with
                // the same format does not replenish checked-out samples.
                // The classic EVR object and InitializeSampleAllocatorEx
                // both rebuild, including when the attributes changed.
                if base_init
                    && previous.is_some()
                    && state.pool.as_ref().is_some_and(|pool| {
                        pool.base_init
                            && match (&pool.manager, &manager) {
                                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                                (None, None) => true,
                                _ => false,
                            }
                    })
                {
                    return Ok(());
                }
                previous.cloned()
            };
            previous.or_else(|| {
                ComPtr::retain(ty).map(|media| Arc::new(AllocationFormat { key, _media: media }))
            })
        } else {
            None
        };
        let attributes = ComPtr::retain(attrs);
        let mut free = VecDeque::new();
        free.try_reserve_exact(initial as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        {
            let service = manager.as_deref().map(|m| m.open()).transpose()?;
            for _ in 0..initial {
                free.push_back(frame.create_sample(service.as_ref())?);
            }
        }
        let pool = Pool {
            generation: Arc::new(()),
            frame,
            free,
            created: initial,
            max,
            manager,
            base_init,
            _attributes: attributes,
        };
        let old = {
            let mut state = self.state();
            if revision != state.revision {
                return Err(MF_E_SAMPLEALLOCATOR_CANCELED);
            }
            state.revision = state.revision.wrapping_add(1);
            (
                state.pool.replace(pool),
                std::mem::replace(&mut state.format, format),
            )
        };
        // Guest Releases can synchronously reenter this allocator.
        drop(old);
        Ok(())
    }

    unsafe fn checkout(&self) -> Result<(ComPtr, Arc<()>), HRESULT> {
        let (revision, generation, frame, manager) = {
            let mut state = self.state();
            let pool = state.pool.as_mut().ok_or(MF_E_NOT_INITIALIZED)?;
            let generation = pool.generation.clone();
            if let Some(sample) = pool.free.pop_front() {
                return Ok((sample, generation));
            }
            if pool.created >= pool.max {
                return Err(MF_E_SAMPLEALLOCATOR_EMPTY);
            }
            // Reserve room for all outstanding samples to come home.
            // Final Release must never need to grow the queue.
            pool.free
                .try_reserve(pool.created as usize + 1)
                .map_err(|_| E_OUTOFMEMORY)?;
            pool.created += 1;
            let frame = pool.frame;
            // A lazy extension must allocate from the same device as the
            // eager batch, even if a different manager is staged for reinit.
            let manager = pool.manager.clone();
            (state.revision, generation, frame, manager)
        };
        let result = manager
            .as_deref()
            .map(|m| m.open())
            .transpose()
            .and_then(|service| frame.create_sample(service.as_ref()));
        let state_changed = {
            let mut state = self.state();
            let changed = state.revision != revision;
            if changed || result.is_err() {
                if let Some(pool) = &mut state.pool {
                    if Arc::ptr_eq(&generation, &pool.generation) {
                        pool.created -= 1;
                    }
                }
            }
            changed
        };
        if state_changed {
            return Err(MF_E_SAMPLEALLOCATOR_CANCELED);
        }
        Ok((result?, generation))
    }
}

// Only checked-out samples retain the allocator. Free samples own no
// allocator reference, and a lease from an earlier generation can never
// replenish a new pool or keep that generation's attributes alive.
pub(crate) struct SampleLease {
    owner: ComPtr,
    generation: Arc<()>,
}

impl SampleLease {
    pub(crate) unsafe fn recycle(self, sample: ComPtr) {
        let allocator = &*self.owner.as_ptr().cast::<Allocator>();
        let notify = {
            let mut state = allocator.state();
            let Some(pool) = &mut state.pool else {
                return;
            };
            if !Arc::ptr_eq(&pool.generation, &self.generation) {
                return;
            }
            pool.free.push_back(sample);
            state.callback.clone()
        };
        if let Some(callback) = notify {
            com_call_slot(callback.as_ptr(), 3, 0, 0, 0);
        }
    }
}

unsafe extern "win64" fn allocator_qi<const OFFSET: usize>(
    this: usize,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let (Some(obj), Some(iid)) = (Allocator::from(this, OFFSET), read_guid(riid)) else {
        return E_INVALIDARG;
    };
    let offset = match iid {
        IID_IUnknown | IID_IMFVideoSampleAllocator => 0,
        IID_IMFVideoSampleAllocatorEx if obj.extended => 0,
        IID_IMFVideoSampleAllocatorCallback => CALLBACK,
        _ => return E_NOINTERFACE,
    };
    obj.refs.fetch_add(1, Ordering::Relaxed);
    out.write_unaligned((this - OFFSET + offset) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn allocator_add_ref<const OFFSET: usize>(this: usize) -> u32 {
    let Some(obj) = Allocator::from(this, OFFSET) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn allocator_release<const OFFSET: usize>(this: usize) -> u32 {
    let Some(obj) = Allocator::from(this, OFFSET) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw((this - OFFSET) as *mut Allocator));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn allocator_set_manager(this: usize, manager: *mut c_void) -> HRESULT {
    let Some(obj) = Allocator::from(this, 0) else {
        return E_INVALIDARG;
    };
    let selected = if let Some(manager) = ComPtr::retain(manager) {
        let dxgi = if obj.extended {
            manager.query_interface(&IID_IMFDXGIDeviceManager).ok()
        } else {
            None
        };
        Some(Arc::new(if let Some(device_manager) = dxgi {
            Manager::Dxgi(device_manager)
        } else {
            match manager.query_interface(&IID_IDirect3DDeviceManager9) {
                Ok(device_manager) => Manager::D3d9(device_manager),
                Err(hr) => return hr,
            }
        }))
    } else {
        None
    };
    let old = {
        let mut state = obj.state();
        state.revision = state.revision.wrapping_add(1);
        std::mem::replace(&mut state.manager, selected)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn allocator_uninit(this: usize) -> HRESULT {
    let Some(obj) = Allocator::from(this, 0) else {
        return E_INVALIDARG;
    };
    let old = {
        let mut state = obj.state();
        state.revision = state.revision.wrapping_add(1);
        state.pool.take()
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn allocator_init(
    this: usize,
    count: u32,
    media_type: *mut c_void,
) -> HRESULT {
    let Some(obj) = Allocator::from(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.extended && count == 0 {
        return E_INVALIDARG;
    }
    obj.initialize(count, count, null_mut(), media_type, true)
        .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn allocator_init_ex(
    this: usize,
    initial: u32,
    maximum: u32,
    attrs: *mut c_void,
    media_type: *mut c_void,
) -> HRESULT {
    let Some(obj) = Allocator::from(this, 0) else {
        return E_INVALIDARG;
    };
    obj.initialize(initial, maximum, attrs, media_type, false)
        .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn allocator_allocate(this: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(obj) = Allocator::from(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(owner) = ComPtr::retain(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let (sample, generation) = match obj.checkout() {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    attach_sample_lease(sample.as_ptr(), SampleLease { owner, generation });
    out.write_unaligned(sample.into_raw());
    S_OK
}

unsafe extern "win64" fn allocator_callback(this: usize, notify: *mut c_void) -> HRESULT {
    let Some(obj) = Allocator::from(this, CALLBACK) else {
        return E_INVALIDARG;
    };
    let callback = ComPtr::retain(notify).map(Arc::new);
    let old = std::mem::replace(&mut obj.state().callback, callback);
    drop(old);
    S_OK
}

unsafe extern "win64" fn allocator_free_count(this: usize, out: *mut i32) -> HRESULT {
    let Some(obj) = Allocator::from(this, CALLBACK) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return if obj.extended { E_POINTER } else { S_OK };
    }
    let count = obj.state().pool.as_ref().map_or(0, |p| p.free.len());
    out.write_unaligned(count as i32);
    S_OK
}

fn allocator_vtables(extended: bool) -> (*const usize, *const usize) {
    static CLASSIC: OnceLock<[usize; 7]> = OnceLock::new();
    static EXTENDED: OnceLock<[usize; 8]> = OnceLock::new();
    static NOTIFY: OnceLock<[usize; 5]> = OnceLock::new();
    let base = || {
        [
            allocator_qi::<0> as *const () as usize,
            allocator_add_ref::<0> as *const () as usize,
            allocator_release::<0> as *const () as usize,
            allocator_set_manager as *const () as usize,
            allocator_uninit as *const () as usize,
            allocator_init as *const () as usize,
            allocator_allocate as *const () as usize,
        ]
    };
    let primary = if extended {
        register_vtable_once(&EXTENDED, || {
            let mut slots = [0usize; 8];
            slots[..7].copy_from_slice(&base());
            slots[7] = allocator_init_ex as *const () as usize;
            slots
        })
    } else {
        register_vtable_once(&CLASSIC, base)
    };
    let callback = register_vtable_once(&NOTIFY, || {
        [
            allocator_qi::<CALLBACK> as *const () as usize,
            allocator_add_ref::<CALLBACK> as *const () as usize,
            allocator_release::<CALLBACK> as *const () as usize,
            allocator_callback as *const () as usize,
            allocator_free_count as *const () as usize,
        ]
    });
    (primary, callback)
}

pub(crate) unsafe fn create_allocator(
    riid: *const Guid,
    out: *mut *mut c_void,
    extended: bool,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let (vtable, callback_vtable) = allocator_vtables(extended);
    let ptr = Box::into_raw(Box::new(Allocator {
        vtable,
        callback_vtable,
        refs: AtomicU32::new(1),
        extended,
        state: Mutex::new(AllocatorState::default()),
    })) as usize;
    let hr = allocator_qi::<0>(ptr, riid, out);
    allocator_release::<0>(ptr);
    hr
}

pub unsafe extern "win64" fn MFCreateVideoSampleAllocatorEx(
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    create_allocator(riid, out, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use std::cell::UnsafeCell;
    use std::sync::atomic::AtomicUsize;

    // A pitched, CPU-only D3D9 surface. The unused slots intentionally
    // have no method, so a wrong vtable index is detected immediately.
    #[repr(C)]
    struct TestSurface {
        vtable: *const usize,
        refs: AtomicU32,
        locks: AtomicU32,
        reenter: AtomicUsize,
        desc: D3DSURFACE_DESC,
        pitch: i32,
        pixels: UnsafeCell<[u8; 12]>,
    }

    impl TestSurface {
        fn new(pitch: i32, pixels: [u8; 12]) -> Self {
            static V: OnceLock<[usize; 15]> = OnceLock::new();
            let vtable = register_vtable_once(&V, || {
                let mut vt = [0; 15];
                vt[0] = surface_qi as *const () as usize;
                vt[1] = surface_addref as *const () as usize;
                vt[2] = surface_release as *const () as usize;
                vt[12] = surface_desc as *const () as usize;
                vt[13] = surface_lock as *const () as usize;
                vt[14] = surface_unlock as *const () as usize;
                vt
            });
            Self {
                vtable,
                refs: AtomicU32::new(1),
                locks: AtomicU32::new(0),
                reenter: AtomicUsize::new(0),
                desc: D3DSURFACE_DESC {
                    format: 22,
                    width: 1,
                    height: 2,
                    ..Default::default()
                },
                pitch,
                pixels: UnsafeCell::new(pixels),
            }
        }

        fn ptr(&self) -> *mut c_void {
            (self as *const Self).cast_mut().cast()
        }

        unsafe fn wrap(&self, bottom_up: bool) -> ComPtr {
            let mut storage = [0xa5; 10];
            let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateDXSurfaceBuffer(&IID_IDirect3DSurface9, self.ptr(), bottom_up as i32, out),
                S_OK
            );
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
            ComPtr::from_raw(out.read_unaligned()).unwrap()
        }
    }

    unsafe extern "win64" fn surface_qi(
        this: *const TestSurface,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        if !matches!(read_guid(iid), Some(IID_IUnknown | IID_IDirect3DSurface9)) {
            return E_NOINTERFACE;
        }
        surface_addref(this);
        out.write_unaligned(this.cast_mut().cast());
        S_OK
    }

    unsafe extern "win64" fn surface_addref(this: *const TestSurface) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn surface_release(this: *const TestSurface) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }

    unsafe extern "win64" fn surface_desc(
        this: *const TestSurface,
        out: *mut D3DSURFACE_DESC,
    ) -> HRESULT {
        out.write_unaligned((*this).desc);
        S_OK
    }

    unsafe extern "win64" fn surface_lock(
        this: *const TestSurface,
        out: *mut D3DLOCKED_RECT,
        _: *const c_void,
        _: u32,
    ) -> HRESULT {
        let surface = &*this;
        let reenter = surface.reenter.load(Ordering::Relaxed);
        if reenter != 0 {
            let mut data = null_mut();
            if com_call_slot(
                reenter as *mut c_void,
                3,
                (&mut data as *mut *mut u8) as u64,
                0,
                0,
            ) != MF_E_INVALIDREQUEST
            {
                return crate::types::E_FAIL;
            }
        }
        surface.locks.fetch_add(1, Ordering::Relaxed);
        let first = surface
            .pixels
            .get()
            .cast::<u8>()
            .add(if surface.pitch < 0 { 6 } else { 0 });
        out.write_unaligned(D3DLOCKED_RECT {
            pitch: surface.pitch,
            bits: first.cast(),
        });
        S_OK
    }

    unsafe extern "win64" fn surface_unlock(this: *const TestSurface) -> HRESULT {
        (*this).locks.fetch_sub(1, Ordering::Relaxed);
        S_OK
    }

    #[test]
    fn d3d9_surface_rejects_unverifiable_memory_before_locking() {
        unsafe {
            let mut surface = TestSurface::new(6, [0xcc; 12]);
            for (format, size, error) in [
                (u32::from_le_bytes(*b"NV12"), 2, MF_E_INVALIDMEDIATYPE),
                (22, 8192, E_INVALIDARG),
            ] {
                surface.desc.format = format;
                surface.desc.width = size;
                surface.desc.height = size;
                let mut out = std::ptr::dangling_mut::<c_void>();
                assert_eq!(
                    MFCreateDXSurfaceBuffer(&IID_IDirect3DSurface9, surface.ptr(), FALSE, &mut out),
                    error,
                );
                assert!(out.is_null());
                assert_eq!(surface.refs.load(Ordering::Relaxed), 1);
                assert_eq!(surface.locks.load(Ordering::Relaxed), 0);
                assert_eq!(*surface.pixels.get(), [0xcc; 12]);
            }
        }
    }

    #[test]
    fn d3d9_surface_linear_lock_flips_rows_and_flushes_the_last_unlock() {
        unsafe {
            let surface = TestSurface::new(6, [1, 2, 3, 4, 0xaa, 0xbb, 5, 6, 7, 8, 0xcc, 0xdd]);
            let mut out = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                MFCreateDXSurfaceBuffer(&IID_IUnknown, surface.ptr(), FALSE, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            let buffer = surface.wrap(true);
            assert_eq!(surface.refs.load(Ordering::Relaxed), 2);
            let two = buffer.query_interface(&IID_IMF2DBuffer2).unwrap();
            let svc = two.query_interface(&IID_IMFGetService).unwrap();
            let hr = com_call_slot(
                svc.as_ptr(),
                3,
                (&MR_BUFFER_SERVICE as *const Guid) as u64,
                (&IID_IDirect3DSurface9 as *const Guid) as u64,
                (&mut out as *mut *mut c_void) as u64,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(out, surface.ptr());
            com_call_release(out);
            let media = buffer.as_usize();
            surface.reenter.store(media, Ordering::Relaxed);
            let mut data = null_mut::<u8>();
            let mut max = 0u32;
            let mut len = 0u32;
            assert_eq!(buffer_get_current(media, &mut len), S_OK);
            assert_eq!(len, 0);
            assert_eq!(buffer_set_current(media, 13), S_OK);
            assert_eq!(buffer_get_current(media, &mut len), S_OK);
            assert_eq!(len, 13);
            assert_eq!(
                com_call_slot(
                    buffer.as_ptr(),
                    3,
                    (&mut data as *mut *mut u8) as u64,
                    (&mut max as *mut u32) as u64,
                    (&mut len as *mut u32) as u64
                ),
                S_OK
            );
            assert_eq!((max, len), (8, 8));
            assert_eq!(
                data.cast::<[u8; 8]>().read_unaligned(),
                [5, 6, 7, 8, 1, 2, 3, 4]
            );
            let mut nested = null_mut();
            assert_eq!(
                buffer_lock(media, &mut nested, null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(data, nested);
            assert_eq!(
                lock_2d(two.as_usize(), &mut nested, &mut 0),
                MF_E_UNEXPECTED
            );
            data.write(42);
            assert_eq!(buffer_unlock(media), S_OK);
            assert_eq!((*surface.pixels.get())[6], 5);
            assert_eq!(buffer_unlock(media), S_OK);
            assert_eq!(buffer_unlock(media), WAS_UNLOCKED);
            assert_eq!(
                *surface.pixels.get(),
                [1, 2, 3, 4, 0xaa, 0xbb, 42, 6, 7, 8, 0xcc, 0xdd]
            );
            drop((svc, two, buffer));
            assert_eq!(surface.refs.load(Ordering::Relaxed), 1);
            assert_eq!(surface.locks.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn d3d9_surface_2d_locks_validate_pitch_and_preserve_orientation_and_padding() {
        unsafe {
            let source = TestSurface::new(-6, [5, 6, 7, 8, 0xaa, 0xbb, 1, 2, 3, 4, 0xcc, 0xdd]);
            let dest = TestSurface::new(6, [0xee; 12]);
            let buffer = source.wrap(true);
            let two = buffer.query_interface(&IID_IMF2DBuffer2).unwrap();
            let target = dest.wrap(false).query_interface(&IID_IMF2DBuffer2).unwrap();
            let this = two.as_usize();
            let (mut first, mut pitch, mut start, mut length) = (null_mut(), 0, null_mut(), 0);
            assert_eq!(
                lock_2d_size(
                    this,
                    LOCK_WRITE,
                    &mut first,
                    &mut pitch,
                    &mut start,
                    &mut length
                ),
                S_OK
            );
            assert_eq!((pitch, length), (-6, 12));
            assert_eq!(first, start.add(6));
            assert_eq!(start, source.pixels.get().cast());
            assert_eq!(lock_2d(this, &mut first, &mut pitch), WAS_LOCKED);
            assert_eq!(
                buffer_lock(buffer.as_usize(), &mut first, null_mut(), null_mut()),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(unlock_2d(this), S_OK);
            assert_eq!(scanline_2d(this, &mut first, &mut pitch), WAS_UNLOCKED);
            assert!(first.is_null());
            assert_eq!(copy_2d_to(this, target.as_ptr()), S_OK);
            assert_eq!(
                *dest.pixels.get(),
                [1, 2, 3, 4, 0xee, 0xee, 5, 6, 7, 8, 0xee, 0xee]
            );
            let mut small = [0u8; 7];
            assert_eq!(copy_2d::<false>(this, small.as_mut_ptr(), 7), E_INVALIDARG);
            let bad = TestSurface::new(2, [0u8; 12]);
            let invalid = bad.wrap(false);
            assert_eq!(
                buffer_lock(invalid.as_usize(), &mut first, null_mut(), null_mut()),
                MF_E_INVALIDMEDIATYPE
            );
            assert_eq!(bad.locks.load(Ordering::Relaxed), 0);
            assert_eq!(lock_2d(this, &mut first, &mut pitch), S_OK);
            assert_eq!(source.locks.load(Ordering::Relaxed), 1);
            drop((two, buffer, target));
            assert_eq!(source.locks.load(Ordering::Relaxed), 0);
            assert_eq!(dest.locks.load(Ordering::Relaxed), 0);
        }
    }

    use crate::misc::evr::{
        IID_IMFDesiredSample, IID_IMFTrackedSample, MFCreateVideoSampleAllocator,
    };
    use crate::misc::mfplat::{
        MFCreateAttributes, MFCreateMediaType, MF_E_ATTRIBUTENOTFOUND, MF_E_NOTACCEPTING,
        MF_E_NO_SAMPLE_TIMESTAMP, MF_MT_MAJOR_TYPE,
    };

    unsafe fn video_type(width: u32, height: u32, format: u32) -> ComPtr {
        let mut media = null_mut();
        assert_eq!(MFCreateMediaType(&mut media), S_OK);
        for (key, val) in [
            (MF_MT_MAJOR_TYPE, MF_MEDIA_TYPE_VIDEO),
            (MF_MT_SUBTYPE, mediatype_guid(format)),
        ] {
            assert_eq!(
                com_call_slot(
                    media,
                    24,
                    (&key as *const Guid) as u64,
                    (&val as *const Guid) as u64,
                    0
                ),
                S_OK
            );
        }
        if width != 0 {
            let size = u64::from(width) << 32 | u64::from(height);
            assert_eq!(
                com_call_slot(
                    media,
                    22,
                    (&MF_MT_FRAME_SIZE as *const Guid) as u64,
                    size,
                    0
                ),
                S_OK
            );
        }
        ComPtr::from_raw(media).unwrap()
    }

    unsafe fn allocator_pair(extended: bool) -> (ComPtr, ComPtr) {
        let mut out = [0xabu8; 10];
        let ptr = out.as_mut_ptr().add(1).cast::<*mut c_void>();
        let factory = if extended {
            MFCreateVideoSampleAllocatorEx
        } else {
            MFCreateVideoSampleAllocator
        };
        assert_eq!(factory(&IID_IMFVideoSampleAllocatorCallback, ptr), S_OK);
        let callback = ComPtr::from_raw(ptr.read_unaligned()).unwrap();
        assert_eq!((out[0], out[9]), (0xab, 0xab));
        let primary = callback
            .query_interface(&IID_IMFVideoSampleAllocator)
            .unwrap();
        assert_eq!(
            callback.query_interface(&IID_IUnknown).unwrap().as_ptr(),
            primary.as_ptr()
        );
        assert_eq!(
            primary
                .query_interface(&IID_IMFVideoSampleAllocatorEx)
                .is_ok(),
            extended
        );
        (primary, callback)
    }

    unsafe fn free_count(callback: &ComPtr) -> i32 {
        let mut bytes = [0x55u8; 6];
        let count = bytes.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(
            com_call_slot(callback.as_ptr(), 4, count as u64, 0, 0),
            S_OK
        );
        assert_eq!((bytes[0], bytes[5]), (0x55, 0x55));
        count.read_unaligned()
    }

    unsafe fn get_sample(allocator: &ComPtr) -> Result<ComPtr, HRESULT> {
        let mut ptr = std::ptr::dangling_mut::<c_void>();
        let hr = com_call_slot(
            allocator.as_ptr(),
            6,
            (&mut ptr as *mut *mut c_void) as u64,
            0,
            0,
        );
        if hr < 0 {
            assert!(ptr.is_null());
            return Err(hr);
        }
        Ok(ComPtr::from_raw(ptr).unwrap())
    }

    unsafe fn sample_buffer(sample: &ComPtr, index: u32) -> ComPtr {
        let mut ptr = null_mut();
        assert_eq!(
            com_call_slot(
                sample.as_ptr(),
                40,
                index as u64,
                (&mut ptr as *mut *mut c_void) as u64,
                0
            ),
            S_OK
        );
        ComPtr::from_raw(ptr).unwrap()
    }

    #[test]
    fn allocator_factory_interfaces_and_errors_differ_for_classic_and_extended() {
        unsafe {
            let mut out = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                MFCreateVideoSampleAllocator(&IID_IMFVideoSampleAllocatorEx, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            assert_eq!(
                MFCreateVideoSampleAllocatorEx(&Guid::ZERO, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(
                MFCreateVideoSampleAllocatorEx(&IID_IUnknown, null_mut()),
                E_POINTER
            );
            let incomplete = video_type(0, 0, 22);
            let video = video_type(6, 4, u32::from_le_bytes(*b"NV12"));
            for extended in [false, true] {
                let (allocator, callback) = allocator_pair(extended);
                let primary = allocator.as_ptr();
                assert_eq!(free_count(&callback), 0);
                assert_eq!(
                    com_call_slot(callback.as_ptr(), 4, 0, 0, 0),
                    if extended { E_POINTER } else { S_OK }
                );
                assert_eq!(get_sample(&allocator).unwrap_err(), MF_E_NOT_INITIALIZED);
                assert_eq!(
                    com_call_slot(primary, 3, video.as_usize() as u64, 0, 0),
                    E_NOINTERFACE
                );
                assert_eq!(com_call_slot(primary, 3, 0, 0, 0), S_OK);
                assert_eq!(com_call_slot(primary, 5, 1, 0, 0), E_POINTER);
                assert_eq!(
                    com_call_slot(primary, 5, 1, incomplete.as_usize() as u64, 0),
                    if extended {
                        MF_E_ATTRIBUTENOTFOUND
                    } else {
                        MF_E_INVALIDMEDIATYPE
                    }
                );
                let init = |count| com_call_slot(primary, 5, count, video.as_usize() as u64, 0);
                if extended {
                    assert_eq!(init(0), E_INVALIDARG);
                    assert_eq!(init(1), S_OK);
                } else {
                    assert_eq!(init(0), S_OK);
                }
                assert_eq!(free_count(&callback), 1);
                let sample = get_sample(&allocator).unwrap();
                assert_eq!(
                    sample.query_interface(&IID_IMFDesiredSample).is_ok(),
                    !extended
                );
                let tracked = sample.query_interface(&IID_IMFTrackedSample).unwrap();
                assert_eq!(
                    com_call_slot(tracked.as_ptr(), 3, 0, 0, 0),
                    MF_E_NOTACCEPTING
                );
                let buffer = sample_buffer(&sample, 0);
                let two = buffer.query_interface(&IID_IMF2DBuffer2).unwrap();
                let mut length = 0u32;
                assert_eq!(
                    com_call_slot(two.as_ptr(), 7, (&mut length as *mut u32) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(length, 36);
                let svc = buffer.query_interface(&IID_IMFGetService).unwrap();
                assert_eq!(
                    com_call_slot(
                        svc.as_ptr(),
                        3,
                        (&MR_BUFFER_SERVICE as *const Guid) as u64,
                        (&IID_IDirect3DSurface9 as *const Guid) as u64,
                        (&mut out as *mut *mut c_void) as u64
                    ),
                    E_NOTIMPL
                );
                assert!(out.is_null());
                drop(sample);
                assert_eq!(free_count(&callback), 0);
                assert_eq!(
                    get_sample(&allocator).unwrap_err(),
                    MF_E_SAMPLEALLOCATOR_EMPTY
                );
                drop(tracked);
                assert_eq!(free_count(&callback), 1);
                assert_eq!(com_call_slot(primary, 4, 0, 0, 0), S_OK);
                assert_eq!(free_count(&callback), 0);
                assert_eq!(get_sample(&allocator).unwrap_err(), MF_E_NOT_INITIALIZED);
            }
        }
    }

    #[test]
    fn allocator_reinitialization_distinguishes_classic_and_extended_lifetimes() {
        unsafe {
            let refs = |obj: &ComPtr| {
                crate::com::com_call_add_ref(obj.as_ptr());
                com_call_release(obj.as_ptr())
            };
            let first = video_type(4, 4, 22);
            let equivalent = video_type(4, 4, 22);
            let changed = video_type(8, 4, 22);
            assert_eq!(
                com_call_slot(
                    equivalent.as_ptr(),
                    21,
                    (&IID_IUnknown as *const Guid) as u64,
                    9,
                    0
                ),
                S_OK
            );
            for extended in [false, true] {
                let (allocator, callback) = allocator_pair(extended);
                let init = |count, ty: &ComPtr| {
                    com_call_slot(allocator.as_ptr(), 5, count, ty.as_usize() as u64, 0)
                };
                assert_eq!(init(1, &first), S_OK);
                let active = get_sample(&allocator).unwrap();
                assert_eq!(init(2, &equivalent), S_OK);
                assert_eq!(refs(&first), if extended { 2 } else { 1 });
                assert_eq!(refs(&equivalent), 1);
                if extended {
                    assert_eq!(free_count(&callback), 0);
                    assert_eq!(
                        get_sample(&allocator).unwrap_err(),
                        MF_E_SAMPLEALLOCATOR_EMPTY
                    );
                } else {
                    assert_eq!(free_count(&callback), 2);
                }
                drop(active);
                assert_eq!(free_count(&callback), if extended { 1 } else { 2 });
                assert_eq!(com_call_slot(allocator.as_ptr(), 4, 0, 0, 0), S_OK);
                assert_eq!(get_sample(&allocator).unwrap_err(), MF_E_NOT_INITIALIZED);
                assert_eq!(refs(&first), if extended { 2 } else { 1 });
                assert_eq!(init(2, &changed), S_OK);
                assert_eq!(refs(&first), 1);
                assert_eq!(refs(&changed), if extended { 2 } else { 1 });
                assert_eq!(free_count(&callback), 2);
                drop((allocator, callback));
                assert_eq!(refs(&changed), 1);
            }
        }
    }

    #[test]
    fn allocator_ex_grows_a_bounded_pool_and_retires_stale_samples() {
        unsafe {
            let (allocator, callback) = allocator_pair(true);
            let video = video_type(4, 4, 22);
            let mut attrs = null_mut::<c_void>();
            assert_eq!(MFCreateAttributes(&mut attrs, 2), S_OK);
            let attrs = ComPtr::from_raw(attrs).unwrap();
            let set = |key: &Guid, val| {
                com_call_slot(attrs.as_ptr(), 21, (key as *const Guid) as u64, val, 0)
            };
            let init = |initial, maximum| {
                com_call_slot_raw(
                    allocator.as_ptr(),
                    7,
                    &[
                        initial,
                        maximum,
                        attrs.as_usize() as u64,
                        video.as_usize() as u64,
                    ],
                )
                .unwrap() as HRESULT
            };
            assert_eq!(init(2, 1), E_INVALIDARG);
            assert_eq!(set(&MF_SA_D3D11_USAGE, 1), S_OK);
            assert_eq!(init(0, 0), E_INVALIDARG);
            assert_eq!(set(&MF_SA_D3D11_USAGE, 0), S_OK);
            assert_eq!(set(&MF_SA_BUFFERS_PER_SAMPLE, u64::from(u32::MAX)), S_OK);
            assert_eq!(init(0, 0), E_OUTOFMEMORY);
            assert_eq!(set(&MF_SA_BUFFERS_PER_SAMPLE, 2), S_OK);
            let many = i32::MAX as u64;
            assert_eq!(init(many, many), E_OUTOFMEMORY);
            assert_eq!(free_count(&callback), 0);
            assert_eq!(init(1, many), S_OK);
            assert_eq!(free_count(&callback), 1);
            assert_eq!(init(many, many), E_OUTOFMEMORY);
            assert_eq!(free_count(&callback), 1);
            assert_eq!(init(1, 2), S_OK);
            assert_eq!(free_count(&callback), 1);
            let a = get_sample(&allocator).unwrap();
            let b = get_sample(&allocator).unwrap();
            assert_ne!(a.as_ptr(), b.as_ptr());
            assert_eq!(
                get_sample(&allocator).unwrap_err(),
                MF_E_SAMPLEALLOCATOR_EMPTY
            );
            let mut count = 0u32;
            assert_eq!(
                com_call_slot(b.as_ptr(), 39, (&mut count as *mut u32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);
            assert_ne!(sample_buffer(&b, 0).as_ptr(), sample_buffer(&b, 1).as_ptr());
            assert_eq!(com_call_slot(a.as_ptr(), 36, 12_345, 0, 0), S_OK);
            let expected = a.as_ptr();
            drop(a);
            let reused = get_sample(&allocator).unwrap();
            assert_eq!(reused.as_ptr(), expected);
            let mut timestamp = 0i64;
            assert_eq!(
                com_call_slot(
                    reused.as_ptr(),
                    35,
                    (&mut timestamp as *mut i64) as u64,
                    0,
                    0
                ),
                MF_E_NO_SAMPLE_TIMESTAMP
            );
            assert_eq!(init(0, 0), S_OK);
            assert_eq!(free_count(&callback), 1);
            drop((b, reused));
            assert_eq!(free_count(&callback), 1);
            let last = get_sample(&allocator).unwrap();
            assert_eq!(com_call_slot(allocator.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_release(attrs.into_raw()), 0);
            drop((allocator, callback));
            // The last outstanding sample still has valid buffers after
            // UninitializeSampleAllocator and the external allocator release.
            assert!(sample_buffer(&last, 0)
                .query_interface(&IID_IMF2DBuffer)
                .is_ok());
            drop(last);
        }
    }

    #[repr(C)]
    struct Notify {
        vtable: *const usize,
        refs: AtomicU32,
        callback: *mut c_void,
        free: AtomicU32,
    }

    unsafe extern "win64" fn notify_addref(this: *const Notify) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn notify_release(this: *const Notify) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }

    unsafe extern "win64" fn notify_sample(this: *const Notify) -> HRESULT {
        let this = &*this;
        let mut count = 0i32;
        if com_call_slot(this.callback, 4, (&mut count as *mut i32) as u64, 0, 0) == S_OK {
            this.free.store(count as u32, Ordering::Release);
        }
        // Clear the callback during NotifyRelease, exercising the lock
        // and retained COM reference lifetime on a reentrant call.
        com_call_slot(this.callback, 3, 0, 0, 0)
    }

    #[test]
    fn allocator_notifies_after_final_release_and_allows_reentrant_unsubscribe() {
        unsafe {
            let (allocator, callback) = allocator_pair(false);
            let video = video_type(8, 6, 22);
            assert_eq!(
                com_call_slot(allocator.as_ptr(), 5, 1, video.as_usize() as u64, 0),
                S_OK
            );
            static V: OnceLock<[usize; 4]> = OnceLock::new();
            let notify = Notify {
                vtable: register_vtable_once(&V, || {
                    [
                        0,
                        notify_addref as *const () as usize,
                        notify_release as *const () as usize,
                        notify_sample as *const () as usize,
                    ]
                }),
                refs: AtomicU32::new(1),
                callback: callback.as_ptr(),
                free: AtomicU32::new(0),
            };
            assert_eq!(
                com_call_slot(
                    callback.as_ptr(),
                    3,
                    (&notify as *const Notify) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(notify.refs.load(Ordering::Acquire), 2);
            let sample = get_sample(&allocator).unwrap();
            let held = sample.clone();
            drop(sample);
            assert_eq!(notify.free.load(Ordering::Acquire), 0);
            drop(held);
            assert_eq!(notify.free.load(Ordering::Acquire), 1);
            assert_eq!(notify.refs.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn evr_sample_uses_d3d9_locks_for_a_surface_without_dxgi() {
        unsafe {
            let surface = TestSurface::new(6, [1, 2, 3, 4, 0xee, 0xee, 5, 6, 7, 8, 0xdd, 0xdd]);
            let mut sample = null_mut();
            assert_eq!(
                crate::misc::evr::MFCreateVideoSampleFromSurface(surface.ptr(), &mut sample),
                S_OK
            );
            let sample = ComPtr::from_raw(sample).unwrap();
            let buffer = sample_buffer(&sample, 0);
            assert!(buffer
                .query_interface(&crate::misc::mfplat::IID_IMFDXGIBuffer)
                .is_err());
            let two = buffer.query_interface(&IID_IMF2DBuffer).unwrap();
            let mut data = [0u8; 8];
            assert_eq!(
                com_call_slot(two.as_ptr(), 8, data.as_mut_ptr() as u64, 8, 0),
                S_OK
            );
            assert_eq!(data, [1, 2, 3, 4, 5, 6, 7, 8]);
            drop((two, buffer, sample));
            assert_eq!(surface.refs.load(Ordering::Relaxed), 1);
        }
    }

    // A native processor service validates both stack arguments on the
    // ten-slot DXVA path. The DXGI device records the descriptor, then
    // returns an optional guest texture or fails creation.
    #[repr(C)]
    struct TestDevice {
        vtable: *const usize,
        refs: AtomicU32,
        surface: TestSurface,
        texture: Mutex<Option<D3D11_TEXTURE2D_DESC>>,
        texture_reply: Option<ComPtr>,
    }
    #[repr(C)]
    struct TestManager {
        vtable: *const usize,
        refs: AtomicU32,
        dxgi: bool,
        handles: AtomicU32,
        device: TestDevice,
    }

    unsafe extern "win64" fn manager_qi(
        this: *const TestManager,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        let manager = if (*this).dxgi {
            IID_IMFDXGIDeviceManager
        } else {
            IID_IDirect3DDeviceManager9
        };
        if !matches!(read_guid(iid),Some(g) if g==IID_IUnknown || g==manager) {
            return E_NOINTERFACE;
        }
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        out.write_unaligned(this.cast_mut().cast());
        S_OK
    }
    unsafe extern "win64" fn manager_addref(this: *const TestManager) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe extern "win64" fn manager_release(this: *const TestManager) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }
    unsafe extern "win64" fn manager_open(this: *const TestManager, out: *mut usize) -> HRESULT {
        (*this).handles.fetch_add(1, Ordering::Relaxed);
        out.write_unaligned(0x1234_5678_90ab_cdef);
        S_OK
    }
    unsafe extern "win64" fn manager_close(this: *const TestManager, handle: usize) -> HRESULT {
        if handle != 0x1234_5678_90ab_cdef {
            return E_INVALIDARG;
        }
        (*this).handles.fetch_sub(1, Ordering::Relaxed);
        S_OK
    }
    unsafe extern "win64" fn manager_service(
        this: *const TestManager,
        handle: usize,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let this = &*this;
        if handle != 0x1234_5678_90ab_cdef || this.handles.load(Ordering::Acquire) == 0 {
            return E_INVALIDARG;
        }
        let service = if this.dxgi {
            IID_ID3D11Device
        } else {
            IID_IDirectXVideoProcessorService
        };
        if read_guid(iid) != Some(service) {
            return E_NOINTERFACE;
        }
        this.device.refs.fetch_add(1, Ordering::Relaxed);
        out.write_unaligned((&this.device as *const TestDevice).cast_mut().cast());
        S_OK
    }
    unsafe extern "win64" fn device_release(this: *const TestDevice) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }
    unsafe extern "win64" fn device_create_surface(
        this: *const TestDevice,
        width: u32,
        height: u32,
        backbuffers: u32,
        format: u32,
        pool: u32,
        usage: u32,
        kind: u32,
        out: *mut *mut c_void,
        shared: *mut usize,
    ) -> HRESULT {
        if (width, height, backbuffers, format, pool, usage, kind) != (1, 2, 0, 22, 0, 0, 1)
            || out.is_null()
            || !shared.is_null()
        {
            return E_INVALIDARG;
        }
        let surface = &(*this).surface;
        surface_addref(surface);
        out.write_unaligned(surface.ptr());
        S_OK
    }
    unsafe extern "win64" fn device_create_texture(
        this: *const TestDevice,
        desc: *const D3D11_TEXTURE2D_DESC,
        initial: *const c_void,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if desc.is_null() || !initial.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        *(*this).texture.lock().unwrap() = Some(desc.read_unaligned());
        if let Some(texture) = &(*this).texture_reply {
            out.write_unaligned(texture.clone().into_raw());
            return S_OK;
        }
        crate::types::E_FAIL
    }

    impl TestManager {
        fn new(dxgi: bool) -> Self {
            static DX: OnceLock<[usize; 10]> = OnceLock::new();
            static DXGI: OnceLock<[usize; 10]> = OnceLock::new();
            static DEVICE: OnceLock<[usize; 6]> = OnceLock::new();
            let (manager, open, close, service) = if dxgi {
                (&DXGI, 6, 3, 4)
            } else {
                (&DX, 4, 5, 9)
            };
            let vtable = register_vtable_once(manager, || {
                let mut table = [0; 10];
                table[0] = manager_qi as *const () as usize;
                table[1] = manager_addref as *const () as usize;
                table[2] = manager_release as *const () as usize;
                table[open] = manager_open as *const () as usize;
                table[close] = manager_close as *const () as usize;
                table[service] = manager_service as *const () as usize;
                table
            });
            let device = TestDevice {
                vtable: register_vtable_once(&DEVICE, || {
                    [
                        0,
                        0,
                        device_release as *const () as usize,
                        device_create_surface as *const () as usize,
                        0,
                        device_create_texture as *const () as usize,
                    ]
                }),
                refs: AtomicU32::new(1),
                surface: TestSurface::new(6, [0x5a; 12]),
                texture: Mutex::new(None),
                texture_reply: None,
            };
            Self {
                vtable,
                refs: AtomicU32::new(1),
                dxgi,
                handles: AtomicU32::new(0),
                device,
            }
        }
    }

    #[test]
    fn dxgi_allocator_uses_live_pitched_surface_and_copies_active_rows() {
        use crate::com::{com_release, ComObj};
        use crate::d3d11::types::IID_IDXGISurface;
        use crate::misc::mfplat::{IID_IMFDXGIBuffer, MF_E_NOT_FOUND};
        use std::sync::atomic::AtomicI32;

        const DEVICE_REMOVED: HRESULT = 0x887a_0005u32 as HRESULT;

        #[repr(C)]
        struct Texture {
            surface_table: *const usize,
            pitch: AtomicI32,
            maps: AtomicU32,
            reenter: AtomicUsize,
            probes: AtomicU32,
            clear_key: AtomicUsize,
            ref_probes: AtomicU32,
            describe_error: AtomicI32,
            map_error: AtomicI32,
            unmap_error: AtomicI32,
            pixels: UnsafeCell<[u8; 12]>,
        }
        type Object = ComObj<Texture>;
        const SURFACE: usize = std::mem::offset_of!(Object, inner);
        unsafe extern "win64" fn query<const OFFSET: usize>(
            this: usize,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let base = this - OFFSET;
            let offset = match read_guid(iid) {
                Some(IID_IUnknown | IID_ID3D11Texture2D) => 0,
                Some(IID_IDXGISurface) => SURFACE,
                _ => {
                    write_null_out(out);
                    return E_NOINTERFACE;
                }
            };
            texture_add(base);
            out.write_unaligned((base + offset) as *mut c_void);
            S_OK
        }
        unsafe extern "win64" fn texture_add(this: usize) -> u32 {
            let obj = this as *mut Object;
            let texture = Object::inner(obj);
            let outer = texture.reenter.load(Ordering::Acquire) as *mut c_void;
            if !outer.is_null() {
                // A guest AddRef can query its outer buffer and even erase
                // the association through which it is being queried.
                let dxgi = texture.clear_key.swap(0, Ordering::AcqRel) as *mut c_void;
                let refs = Object::ref_count(obj);
                let key = (&IID_IMFDXGIBuffer as *const Guid) as u64;
                let mut len = 0u32;
                if (dxgi.is_null() || com_call_slot(dxgi, 6, key, 0, 0) == S_OK)
                    && Object::ref_count(obj) == refs
                    && com_call_slot(outer, 7, (&mut len as *mut u32) as u64, 0, 0) == S_OK
                    && len >= 8
                {
                    texture.ref_probes.fetch_add(1, Ordering::SeqCst);
                }
            }
            Object::add_ref(obj)
        }
        unsafe extern "win64" fn add(this: usize) -> u32 {
            texture_add(this - SURFACE)
        }
        unsafe extern "win64" fn release(this: usize) -> u32 {
            Object::release((this - SURFACE) as *mut Object)
        }
        unsafe extern "win64" fn describe(this: usize, out: *mut [u32; 5]) -> HRESULT {
            let texture = Object::inner((this - SURFACE) as *mut Object);
            let hr = texture.describe_error.swap(S_OK, Ordering::SeqCst);
            if hr < 0 {
                return hr;
            }
            // DXGI_SURFACE_DESC with sample count 1 and B8G8R8X8_UNORM.
            out.write_unaligned([1, 2, 88, 1, 0]);
            S_OK
        }
        // Both a guest Map and a guest Unmap can query the outer buffer.
        // They must not steal, release or discover a partially published lock.
        unsafe fn probe(texture: &Texture) {
            let buffer = texture.reenter.load(Ordering::Acquire) as *mut c_void;
            if buffer.is_null() {
                return;
            }
            let mut dxgi = null_mut();
            if com_call_qi(buffer, &IID_IMFDXGIBuffer, &mut dxgi) != S_OK {
                return;
            }
            let Some(dxgi) = ComPtr::from_raw(dxgi) else {
                return;
            };
            let mut resource = null_mut::<c_void>();
            let hr = com_call_slot(
                dxgi.as_ptr(),
                3,
                (&IID_ID3D11Texture2D as *const Guid) as u64,
                (&mut resource as *mut *mut c_void) as u64,
                0,
            );
            if hr != MF_E_INVALIDREQUEST || !resource.is_null() {
                drop(ComPtr::from_raw(resource));
                return;
            }
            let mut len = 0u32;
            let mut pixels = null_mut::<u8>();
            if com_call_slot(buffer, 7, (&mut len as *mut u32) as u64, 0, 0) == S_OK
                && len >= 8
                && com_call_slot(buffer, 3, (&mut pixels as *mut *mut u8) as u64, 0, 0)
                    == MF_E_INVALIDREQUEST
                && pixels.is_null()
                && com_call_slot(buffer, 4, 0, 0, 0) == MF_E_INVALIDREQUEST
            {
                texture.probes.fetch_add(1, Ordering::SeqCst);
            }
        }
        unsafe extern "win64" fn map(this: usize, out: *mut D3DLOCKED_RECT, flags: u32) -> HRESULT {
            let texture = Object::inner((this - SURFACE) as *mut Object);
            let error = texture.map_error.swap(S_OK, Ordering::SeqCst);
            if error < 0 {
                return error;
            }
            if flags != 3 || texture.maps.swap(1, Ordering::SeqCst) != 0 {
                return E_INVALIDARG;
            }
            probe(texture);
            // DXGI_MAPPED_RECT shares the Win64 pitch/pointer layout.
            let pitch = texture.pitch.load(Ordering::SeqCst);
            let offset = if pitch == -6 { 6 } else { 0 };
            out.write_unaligned(D3DLOCKED_RECT {
                pitch,
                bits: texture.pixels.get().cast::<u8>().add(offset).cast(),
            });
            S_OK
        }
        unsafe extern "win64" fn unmap(this: usize) -> HRESULT {
            let texture = Object::inner((this - SURFACE) as *mut Object);
            probe(texture);
            texture.maps.fetch_sub(1, Ordering::SeqCst);
            texture.unmap_error.swap(S_OK, Ordering::SeqCst)
        }
        static TEX: OnceLock<[usize; 3]> = OnceLock::new();
        static DXGI: OnceLock<[usize; 11]> = OnceLock::new();
        let texture = Object::new(
            register_vtable_once(&TEX, || {
                [
                    query::<0> as *const () as usize,
                    texture_add as *const () as usize,
                    com_release::<Texture> as *const () as usize,
                ]
            }),
            Texture {
                surface_table: register_vtable_once(&DXGI, || {
                    let mut v = [0; 11];
                    v[0] = query::<SURFACE> as *const () as usize;
                    v[1] = add as *const () as usize;
                    v[2] = release as *const () as usize;
                    v[8] = describe as *const () as usize;
                    v[9] = map as *const () as usize;
                    v[10] = unmap as *const () as usize;
                    v
                }),
                pitch: AtomicI32::new(6),
                maps: AtomicU32::new(0),
                reenter: AtomicUsize::new(0),
                probes: AtomicU32::new(0),
                clear_key: AtomicUsize::new(0),
                ref_probes: AtomicU32::new(0),
                describe_error: AtomicI32::new(DEVICE_REMOVED),
                map_error: AtomicI32::new(S_OK),
                unmap_error: AtomicI32::new(S_OK),
                pixels: UnsafeCell::new([1, 2, 3, 4, 0xff, 0xff, 5, 6, 7, 8, 0xff, 0xff]),
            },
        );
        unsafe {
            let mut manager = TestManager::new(true);
            manager.device.texture_reply = ComPtr::from_raw(texture.cast());
            // EVR must not hide a transient descriptor failure by probing
            // the same surface again through a second interface.
            let data = Object::inner(texture);
            let mut out = texture.cast::<c_void>();
            assert_eq!(
                crate::misc::evr::MFCreateVideoSampleFromSurface(texture.cast(), &mut out),
                DEVICE_REMOVED
            );
            assert!(out.is_null());
            assert_eq!(Object::ref_count(texture), 1);
            data.describe_error.store(DEVICE_REMOVED, Ordering::Release);
            let (allocator, callback) = allocator_pair(true);
            let video = video_type(1, 2, 22);
            assert_eq!(
                com_call_slot(
                    allocator.as_ptr(),
                    3,
                    (&manager as *const TestManager) as u64,
                    0,
                    0
                ),
                S_OK
            );
            // Failed GetDesc must release both QI references, close the
            // device handle and leave the allocator available for retry.
            let initialize = || com_call_slot(allocator.as_ptr(), 5, 1, video.as_usize() as u64, 0);
            assert_eq!(initialize(), DEVICE_REMOVED);
            assert_eq!(Object::ref_count(texture), 1);
            assert_eq!(manager.handles.load(Ordering::Acquire), 0);
            assert_eq!(get_sample(&allocator).err(), Some(MF_E_NOT_INITIALIZED));
            assert_eq!(initialize(), S_OK);
            let sample = get_sample(&allocator).unwrap();
            let buffer = sample_buffer(&sample, 0);
            let dxgi = buffer.query_interface(&IID_IMFDXGIBuffer).unwrap();
            data.reenter.store(buffer.as_usize(), Ordering::Release);
            let mut resource = null_mut::<c_void>();
            let iid = (&IID_ID3D11Texture2D as *const Guid) as u64;
            let out = (&mut resource as *mut *mut c_void) as u64;
            assert_eq!(com_call_slot(dxgi.as_ptr(), 3, iid, out, 0), S_OK);
            assert_eq!(resource, texture.cast());
            com_call_release(resource);
            let service = buffer.query_interface(&IID_IMFGetService).unwrap();
            let svc = (&MR_BUFFER_SERVICE as *const Guid) as u64;
            assert_eq!(com_call_slot(service.as_ptr(), 3, svc, iid, out), S_OK);
            assert_eq!(resource, texture.cast());
            com_call_release(resource);
            drop(service);

            let key = (&IID_IMFDXGIBuffer as *const Guid) as u64;
            let set = |p| com_call_slot(dxgi.as_ptr(), 6, key, p, 0);
            let get = || com_call_slot(dxgi.as_ptr(), 5, key, iid, out);
            let refs = Object::ref_count(texture);
            assert_eq!(set(0), S_OK);
            assert_eq!(set(texture as u64), S_OK);
            assert_eq!(Object::ref_count(texture), refs + 1);
            assert_eq!(set(video.as_usize() as u64), 0x8007_1392u32 as HRESULT);
            data.clear_key.store(dxgi.as_usize(), Ordering::Release);
            assert_eq!(get(), S_OK);
            assert_eq!(resource, texture.cast());
            com_call_release(resource);
            assert_eq!(get(), MF_E_NOT_FOUND);
            assert!(resource.is_null());
            assert_eq!(Object::ref_count(texture), refs);
            assert_eq!(data.ref_probes.load(Ordering::Acquire), 4);

            let image = buffer.query_interface(&IID_IMF2DBuffer2).unwrap();
            let packed_len = || {
                let mut len = 0u32;
                assert_eq!(
                    com_call_slot(image.as_ptr(), 7, (&mut len as *mut u32) as u64, 0, 0),
                    S_OK
                );
                len
            };
            assert_eq!(packed_len(), 8);
            let destination = TestSurface::new(6, [0xaa; 12]);
            destination
                .reenter
                .store(buffer.as_usize(), Ordering::Release);
            let dest = destination
                .wrap(false)
                .query_interface(&IID_IMF2DBuffer2)
                .unwrap();
            assert_eq!(
                com_call_slot(image.as_ptr(), 11, dest.as_usize() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                *destination.pixels.get(),
                [1, 2, 3, 4, 0xaa, 0xaa, 5, 6, 7, 8, 0xaa, 0xaa]
            );
            assert_eq!(data.probes.load(Ordering::SeqCst), 2);
            assert_eq!(data.maps.load(Ordering::SeqCst), 0);
            assert_eq!(packed_len(), 8);
            data.pitch.store(3, Ordering::SeqCst);
            assert_eq!(
                com_call_slot(image.as_ptr(), 11, dest.as_usize() as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(data.maps.load(Ordering::SeqCst), 0);
            assert_eq!(data.probes.load(Ordering::SeqCst), 4);
            data.pitch.store(4, Ordering::SeqCst);
            data.unmap_error
                .store(crate::types::E_FAIL, Ordering::SeqCst);
            let mut packed = [0u8; 8];
            assert_eq!(
                com_call_slot(image.as_ptr(), 8, packed.as_mut_ptr() as u64, 8, 0),
                crate::types::E_FAIL
            );
            // Neither invalid pitch nor failed Unmap can leave the operation reserved.
            assert_eq!(com_call_slot(image.as_ptr(), 4, 0, 0, 0), WAS_UNLOCKED);
            let mut line = null_mut::<u8>();
            let mut maximum = 0u32;
            for _ in 0..2 {
                assert_eq!(
                    com_call_slot(
                        buffer.as_ptr(),
                        3,
                        (&mut line as *mut *mut u8) as u64,
                        (&mut maximum as *mut u32) as u64,
                        0,
                    ),
                    S_OK
                );
                assert_eq!(line, data.pixels.get().cast());
                assert_eq!(maximum, 8);
            }
            assert_eq!(data.maps.load(Ordering::SeqCst), 1);
            assert_eq!(com_call_slot(buffer.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(data.maps.load(Ordering::SeqCst), 1);
            assert_eq!(com_call_slot(buffer.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(data.maps.load(Ordering::SeqCst), 0);
            assert_eq!(data.probes.load(Ordering::SeqCst), 8);
            // A failed IDXGISurface::Map must not expose unrelated fallback
            // storage. A successful retry can return a different orientation.
            data.map_error.store(DEVICE_REMOVED, Ordering::SeqCst);
            packed.fill(0x55);
            assert_eq!(
                com_call_slot(image.as_ptr(), 8, packed.as_mut_ptr() as u64, 8, 0),
                DEVICE_REMOVED
            );
            assert_eq!(packed, [0x55; 8]);
            assert_eq!(data.maps.load(Ordering::SeqCst), 0);
            data.pitch.store(-6, Ordering::SeqCst);
            assert_eq!(
                com_call_slot(image.as_ptr(), 8, packed.as_mut_ptr() as u64, 8, 0),
                S_OK
            );
            assert_eq!(packed, [5, 6, 7, 8, 1, 2, 3, 4]);
            let mut pitch = 0i32;
            let mut start = null_mut::<u8>();
            let args = [
                u64::from(LOCK_READ_WRITE),
                (&mut line as *mut *mut u8) as u64,
                (&mut pitch as *mut i32) as u64,
                (&mut start as *mut *mut u8) as u64,
                (&mut maximum as *mut u32) as u64,
            ];
            assert_eq!(com_call_slot_raw(image.as_ptr(), 10, &args), Some(0));
            assert_eq!(start, data.pixels.get().cast());
            assert_eq!((line, pitch, maximum), (start.add(6), -6, 12));
            assert_eq!(packed_len(), 8);
            assert_eq!(
                com_call_slot(dxgi.as_ptr(), 3, iid, out, 0),
                MF_E_INVALIDREQUEST
            );
            assert!(resource.is_null());
            assert_eq!(com_call_slot(image.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(packed_len(), 8);
            assert_eq!(com_call_slot(dxgi.as_ptr(), 3, iid, out, 0), S_OK);
            assert_eq!(resource, texture.cast());
            com_call_release(resource);
            assert_eq!(data.maps.load(Ordering::SeqCst), 0);
            assert_eq!(data.probes.load(Ordering::SeqCst), 12);
            data.reenter.store(0, Ordering::Release);
            drop((dest, image, dxgi, buffer, sample, allocator, callback));
            assert_eq!(Object::ref_count(texture), 1);
            assert_eq!(manager.handles.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn dxgi_allocator_rejects_conflicting_sharing_and_maps_cpu_access() {
        unsafe {
            let manager = TestManager::new(true);
            let (allocator, _callback) = allocator_pair(true);
            let video = video_type(1, 2, 22);
            assert_eq!(
                com_call_slot(
                    allocator.as_ptr(),
                    3,
                    (&manager as *const TestManager) as u64,
                    0,
                    0
                ),
                S_OK
            );
            let mut attrs = null_mut();
            assert_eq!(MFCreateAttributes(&mut attrs, 3), S_OK);
            let attrs = ComPtr::from_raw(attrs).unwrap();
            let set = |key: &Guid, value| {
                assert_eq!(
                    com_call_slot(attrs.as_ptr(), 21, (key as *const Guid) as u64, value, 0),
                    S_OK
                );
            };
            let init = || {
                com_call_slot_raw(
                    allocator.as_ptr(),
                    7,
                    &[0, 0, attrs.as_usize() as u64, video.as_usize() as u64],
                )
                .unwrap() as HRESULT
            };
            set(&MF_SA_D3D11_SHARED, 1);
            set(&MF_SA_D3D11_SHARED_WITHOUT_MUTEX, 1);
            assert_eq!(init(), E_INVALIDARG);
            assert!(manager.device.texture.lock().unwrap().is_none());
            assert_eq!(manager.handles.load(Ordering::Acquire), 0);
            // This test device captures the descriptor, then fails creation.
            // Verify that the guest failure and the exact flags survive.
            for (usage, misc, bind, access) in [
                (0, 0x100, 0x28, 0),
                (0, 2, 0x28, 0),
                (2, 0, 0x08, 0x10000),
                (3, 0, 0, 0x30000),
            ] {
                set(&MF_SA_D3D11_SHARED, u64::from(misc == 0x100));
                set(&MF_SA_D3D11_SHARED_WITHOUT_MUTEX, u64::from(misc == 2));
                set(&MF_SA_D3D11_USAGE, u64::from(usage));
                assert_eq!(init(), crate::types::E_FAIL);
                let desc = manager.device.texture.lock().unwrap().take().unwrap();
                assert_eq!(
                    (
                        desc.Usage,
                        desc.MiscFlags,
                        desc.BindFlags,
                        desc.CPUAccessFlags
                    ),
                    (usage, misc, bind, access)
                );
                assert_eq!(manager.handles.load(Ordering::Acquire), 0);
                assert_eq!(manager.device.refs.load(Ordering::Acquire), 1);
            }
        }
    }

    #[test]
    fn lazy_growth_keeps_the_original_manager_until_the_next_initialization() {
        unsafe {
            let manager = TestManager::new(false);
            let (allocator, callback) = allocator_pair(true);
            let video = video_type(1, 2, 22);
            assert_eq!(
                com_call_slot(
                    allocator.as_ptr(),
                    3,
                    (&manager as *const TestManager) as u64,
                    0,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(allocator.as_ptr(), 7, &[1, 2, 0, video.as_usize() as u64]),
                Some(0)
            );
            let first = get_sample(&allocator).unwrap();
            assert_eq!(com_call_slot(allocator.as_ptr(), 3, 0, 0, 0), S_OK);
            assert_eq!(manager.refs.load(Ordering::Acquire), 2);
            let second = get_sample(&allocator).unwrap();
            assert_eq!(manager.device.surface.refs.load(Ordering::Acquire), 3);
            assert_eq!(free_count(&callback), 0);
            assert_eq!(
                com_call_slot(allocator.as_ptr(), 5, 1, video.as_usize() as u64, 0),
                S_OK
            );
            assert_eq!(manager.refs.load(Ordering::Acquire), 1);
            assert_eq!(manager.handles.load(Ordering::Acquire), 0);
            drop((first, second));
            assert_eq!(manager.device.surface.refs.load(Ordering::Acquire), 1);
            assert_eq!(free_count(&callback), 1);
        }
    }

    #[test]
    fn managed_allocator_uses_dxva_or_dxgi_and_closes_handles_even_on_failure() {
        unsafe {
            let video = video_type(1, 2, 22);
            for dxgi in [false, true] {
                let manager = TestManager::new(dxgi);
                let (allocator, callback) = allocator_pair(true);
                assert_eq!(
                    com_call_slot(
                        allocator.as_ptr(),
                        3,
                        (&manager as *const TestManager) as u64,
                        0,
                        0
                    ),
                    S_OK
                );
                assert_eq!(manager.refs.load(Ordering::Acquire), 2);
                let hr = com_call_slot(allocator.as_ptr(), 5, 1, video.as_usize() as u64, 0);
                assert_eq!(manager.handles.load(Ordering::Acquire), 0);
                assert_eq!(manager.device.refs.load(Ordering::Acquire), 1);
                if dxgi {
                    assert_eq!(hr, crate::types::E_FAIL);
                    let desc = manager.device.texture.lock().unwrap().unwrap();
                    assert_eq!(
                        (
                            desc.Width,
                            desc.Height,
                            desc.Format,
                            desc.Usage,
                            desc.BindFlags
                        ),
                        (1, 2, 88, 0, 0x28)
                    );
                    assert_eq!(get_sample(&allocator).unwrap_err(), MF_E_NOT_INITIALIZED);
                } else {
                    assert_eq!(hr, S_OK);
                    let sample = get_sample(&allocator).unwrap();
                    let buffer = sample_buffer(&sample, 0);
                    let svc = buffer.query_interface(&IID_IMFGetService).unwrap();
                    let mut out = null_mut();
                    assert_eq!(
                        com_call_slot(
                            svc.as_ptr(),
                            3,
                            (&MR_BUFFER_SERVICE as *const Guid) as u64,
                            (&IID_IDirect3DSurface9 as *const Guid) as u64,
                            (&mut out as *mut *mut c_void) as u64
                        ),
                        S_OK
                    );
                    assert_eq!(out, manager.device.surface.ptr());
                    com_call_release(out);
                }
                drop((allocator, callback));
                assert_eq!(manager.refs.load(Ordering::Acquire), 1);
                assert_eq!(manager.device.surface.refs.load(Ordering::Acquire), 1);
            }
        }
    }
}
