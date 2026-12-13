// Adapted from Wine 12.0-rc2 dlls/mfplat/buffer.c and tests/mfplat.c.
// Copyright 2018 Alistair Leslie-Hughes, LGPL-2.1-or-later.
//! DMO IMediaBuffer over an IMFMediaBuffer. The optional IMFSample and 2D
//! interfaces forward calls while preserving the wrapper's IUnknown identity.
//! Offset semantics follow the SDK, including nonzero byte offsets.
//! https://learn.microsoft.com/windows/win32/api/mfapi/nf-mfapi-mfcreatelegacymediabufferonmfmediabuffer

use super::buffer::{
    buf_get_current_length, buf_get_max_length, buf_set_current_length, buf_unlock,
};
use super::{IID_IMF2DBuffer, IID_IMF2DBuffer2, IID_IMFSample, E_UNEXPECTED, MF_E_NOT_INITIALIZED};
use crate::com::{
    com_call_slot, com_call_slot_raw, read_guid, register_vtable, write_null_out, ComPtr, Guid,
    IID_IUnknown,
};
use crate::misc::msdmo::IID_IMediaBuffer;
use crate::types::{BOOL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::OnceLock;

#[repr(C)]
struct LegacyBuffer {
    vtable: *const usize,
    sample_vtable: *const usize,
    plane_vtable: *const usize,
    refs: AtomicU32,
    offset: u32,
    locked: AtomicPtr<u8>,
    sample: Option<ComPtr>,
    plane: Option<ComPtr>,
    plane2: bool,
    media: ComPtr,
}

impl Drop for LegacyBuffer {
    fn drop(&mut self) {
        if !self.locked.get_mut().is_null() {
            unsafe { buf_unlock(self.media.as_ptr()) };
        }
    }
}

const MEDIA: usize = 0;
const SAMPLE: usize = std::mem::offset_of!(LegacyBuffer, sample_vtable);
const PLANE: usize = std::mem::offset_of!(LegacyBuffer, plane_vtable);

unsafe extern "win64" fn query<const OFFSET: usize>(
    this: usize,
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
    let base = this - OFFSET;
    let buffer = &*(base as *const LegacyBuffer);
    let view = if iid == IID_IUnknown || iid == IID_IMediaBuffer {
        MEDIA
    } else if buffer.sample.is_some() && iid == IID_IMFSample {
        SAMPLE
    } else if buffer.plane.is_some()
        && (iid == IID_IMF2DBuffer || (iid == IID_IMF2DBuffer2 && buffer.plane2))
    {
        PLANE
    } else {
        return E_NOINTERFACE;
    };
    add_ref::<MEDIA>(base);
    out.write_unaligned((base + view) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn add_ref<const OFFSET: usize>(this: usize) -> u32 {
    let buffer = &*((this - OFFSET) as *const LegacyBuffer);
    buffer.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn release<const OFFSET: usize>(this: usize) -> u32 {
    let buffer = (this - OFFSET) as *mut LegacyBuffer;
    let count = (*buffer).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if count == 0 {
        drop(Box::from_raw(buffer));
    }
    count
}

unsafe extern "win64" fn set_length(this: *mut LegacyBuffer, len: u32) -> HRESULT {
    let buffer = &*this;
    let Some(len) = len.checked_add(buffer.offset) else {
        return E_INVALIDARG;
    };
    buf_set_current_length(buffer.media.as_ptr(), len)
}

unsafe extern "win64" fn max_length(this: *mut LegacyBuffer, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let buffer = &*this;
    let size = match buf_get_max_length(buffer.media.as_ptr()) {
        Ok(size) => size,
        Err(hr) => return hr,
    };
    let Some(length) = size.checked_sub(buffer.offset) else {
        return E_INVALIDARG;
    };
    out.write_unaligned(length);
    S_OK
}

unsafe extern "win64" fn get_buffer(
    this: *mut LegacyBuffer,
    data: *mut *mut u8,
    length: *mut u32,
) -> HRESULT {
    if data.is_null() && length.is_null() {
        return E_POINTER;
    }
    let buffer = &*this;
    let media = buffer.media.as_ptr();
    if !data.is_null() {
        write_null_out(data);
        let mut address = buffer.locked.load(Ordering::Acquire);
        if address.is_null() {
            let mut ptr = std::ptr::null_mut::<u8>();
            // Native DMO clients obtain a stable address. A single lock is
            // retained until the last interface is released, even across
            // repeated GetBufferAndLength calls. Never hold a lock over COM.
            let hr = com_call_slot(media, 3, (&mut ptr as *mut *mut u8) as u64, 0, 0);
            if hr < 0 {
                return hr;
            }
            if ptr.is_null() {
                buf_unlock(media);
                return E_UNEXPECTED;
            }
            address = match buffer.locked.compare_exchange(
                std::ptr::null_mut(),
                ptr,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => ptr,
                Err(existing) => {
                    buf_unlock(media);
                    existing
                }
            };
        }
        data.write_unaligned(address.wrapping_add(buffer.offset as usize));
    }
    if !length.is_null() {
        let len = match buf_get_current_length(media) {
            Ok(len) => len,
            Err(hr) => return hr,
        };
        length.write_unaligned(len.saturating_sub(buffer.offset));
    }
    S_OK
}

// Only integer/pointer slots can use this forwarding path. Keep each wrapper's
// declared signature in sync with mfobjects.idl, including 64-bit MFTIMEs.
macro_rules! forward {
    ($view:ident, $member:ident, $slot:literal, $name:ident($($arg:ident: $ty:ty),*)) => {
        unsafe extern "win64" fn $name(this: usize, $($arg: $ty),*) -> HRESULT {
            let buffer = &*((this - $view) as *const LegacyBuffer);
            let Some(target) = &buffer.$member else { return MF_E_NOT_INITIALIZED; };
            com_call_slot_raw(target.as_ptr(), $slot, &[$($arg as u64),*])
                .map_or(E_POINTER, |hr| hr as HRESULT)
        }
    };
}

forward!(PLANE, plane, 3, lock_2d(data: *mut *mut u8, pitch: *mut i32));
forward!(PLANE, plane, 4, unlock_2d());
forward!(PLANE, plane, 5, scanline(data: *mut *mut u8, pitch: *mut i32));
forward!(PLANE, plane, 6, contiguous(result: *mut BOOL));
forward!(PLANE, plane, 7, contiguous_length(length: *mut u32));
forward!(PLANE, plane, 8, copy_to(dest: *mut u8, len: u32));
forward!(PLANE, plane, 9, copy_from(src: *const u8, len: u32));
forward!(PLANE, plane, 10, lock_2d_size(flags: u32, data: *mut *mut u8, pitch: *mut i32, start: *mut *mut u8, len: *mut u32));
forward!(PLANE, plane, 11, copy_2d_to(dest: *mut c_void));

forward!(SAMPLE, sample, 3, get_item(key: *const Guid, pv: *mut u8));
forward!(SAMPLE, sample, 4, get_type(key: *const Guid, ty: *mut u32));
forward!(SAMPLE, sample, 5, compare_item(key: *const Guid, pv: *const u8, result: *mut BOOL));
forward!(SAMPLE, sample, 6, compare(other: *mut c_void, mode: u32, result: *mut BOOL));
forward!(SAMPLE, sample, 7, get_u32(key: *const Guid, value: *mut u32));
forward!(SAMPLE, sample, 8, get_u64(key: *const Guid, value: *mut u64));
forward!(SAMPLE, sample, 9, get_double(key: *const Guid, value: *mut f64));
forward!(SAMPLE, sample, 10, get_guid(key: *const Guid, value: *mut Guid));
forward!(SAMPLE, sample, 11, string_len(key: *const Guid, count: *mut u32));
forward!(SAMPLE, sample, 12, get_string(key: *const Guid, text: *mut u16, cap: u32, count: *mut u32));
forward!(SAMPLE, sample, 13, allocated_string(key: *const Guid, text: *mut *mut u16, count: *mut u32));
forward!(SAMPLE, sample, 14, blob_size(key: *const Guid, count: *mut u32));
forward!(SAMPLE, sample, 15, get_blob(key: *const Guid, data: *mut u8, cap: u32, count: *mut u32));
forward!(SAMPLE, sample, 16, allocated_blob(key: *const Guid, data: *mut *mut u8, count: *mut u32));
forward!(SAMPLE, sample, 17, get_unknown(key: *const Guid, iid: *const Guid, out: *mut *mut c_void));
forward!(SAMPLE, sample, 18, set_item(key: *const Guid, pv: *const u8));
forward!(SAMPLE, sample, 19, delete(key: *const Guid));
forward!(SAMPLE, sample, 20, clear());
forward!(SAMPLE, sample, 21, set_u32(key: *const Guid, value: u32));
forward!(SAMPLE, sample, 22, set_u64(key: *const Guid, value: u64));
forward!(SAMPLE, sample, 24, set_guid(key: *const Guid, value: *const Guid));
forward!(SAMPLE, sample, 25, set_string(key: *const Guid, value: *const u16));
forward!(SAMPLE, sample, 26, set_blob(key: *const Guid, data: *const u8, len: u32));
forward!(SAMPLE, sample, 27, set_unknown(key: *const Guid, value: *mut c_void));
forward!(SAMPLE, sample, 28, lock_store());
forward!(SAMPLE, sample, 29, unlock_store());
forward!(SAMPLE, sample, 30, get_count(count: *mut u32));
forward!(SAMPLE, sample, 31, get_by_index(index: u32, key: *mut Guid, pv: *mut u8));
forward!(SAMPLE, sample, 32, copy_all(dest: *mut c_void));
forward!(SAMPLE, sample, 33, get_flags(flags: *mut u32));
forward!(SAMPLE, sample, 34, set_flags(flags: u32));
forward!(SAMPLE, sample, 35, get_time(value: *mut i64));
forward!(SAMPLE, sample, 36, set_time(value: i64));
forward!(SAMPLE, sample, 37, get_duration(value: *mut i64));
forward!(SAMPLE, sample, 38, set_duration(value: i64));
forward!(SAMPLE, sample, 39, get_count_buffers(count: *mut u32));
forward!(SAMPLE, sample, 40, get_by_index_buffer(index: u32, out: *mut *mut c_void));
forward!(SAMPLE, sample, 41, contiguous_buffer(out: *mut *mut c_void));
forward!(SAMPLE, sample, 42, add_buffer(buffer: *mut c_void));
forward!(SAMPLE, sample, 43, remove_buffer(index: u32));
forward!(SAMPLE, sample, 44, remove_all_buffers());
forward!(SAMPLE, sample, 45, total_length(value: *mut u32));
forward!(SAMPLE, sample, 46, copy_to_buffer(buffer: *mut c_void));

unsafe extern "win64" fn legacy_sample_set_double(
    this: usize,
    key: *const Guid,
    value: f64,
) -> HRESULT {
    let buffer = &*((this - SAMPLE) as *const LegacyBuffer);
    let Some(sample) = &buffer.sample else {
        return MF_E_NOT_INITIALIZED;
    };
    let target = sample.as_ptr();
    let table = target.cast::<*const usize>().read_unaligned();
    if table.is_null() {
        return E_POINTER;
    }
    let method = table.add(23).read_unaligned();
    if method == 0 {
        return E_POINTER;
    }
    let bits = value.to_bits();
    crate::call_guest8_xmm(
        method,
        target as u64,
        key as u64,
        bits,
        0,
        0,
        0,
        0,
        0,
        [0, 0, bits as u128, 0],
    )
    .0 as HRESULT
}
crate::win64_bridge!(fn legacy_sample_set_double(usize, *const Guid, f64) -> HRESULT);

fn sample_table() -> *const usize {
    static TABLE: OnceLock<[usize; 47]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            register_vtable([
                query::<SAMPLE> as *const () as usize,
                add_ref::<SAMPLE> as *const () as usize,
                release::<SAMPLE> as *const () as usize,
                get_item as *const () as usize,
                get_type as *const () as usize,
                compare_item as *const () as usize,
                compare as *const () as usize,
                get_u32 as *const () as usize,
                get_u64 as *const () as usize,
                get_double as *const () as usize,
                get_guid as *const () as usize,
                string_len as *const () as usize,
                get_string as *const () as usize,
                allocated_string as *const () as usize,
                blob_size as *const () as usize,
                get_blob as *const () as usize,
                allocated_blob as *const () as usize,
                get_unknown as *const () as usize,
                set_item as *const () as usize,
                delete as *const () as usize,
                clear as *const () as usize,
                set_u32 as *const () as usize,
                set_u64 as *const () as usize,
                crate::bridge_entry!(legacy_sample_set_double) as usize,
                set_guid as *const () as usize,
                set_string as *const () as usize,
                set_blob as *const () as usize,
                set_unknown as *const () as usize,
                lock_store as *const () as usize,
                unlock_store as *const () as usize,
                get_count as *const () as usize,
                get_by_index as *const () as usize,
                copy_all as *const () as usize,
                get_flags as *const () as usize,
                set_flags as *const () as usize,
                get_time as *const () as usize,
                set_time as *const () as usize,
                get_duration as *const () as usize,
                set_duration as *const () as usize,
                get_count_buffers as *const () as usize,
                get_by_index_buffer as *const () as usize,
                contiguous_buffer as *const () as usize,
                add_buffer as *const () as usize,
                remove_buffer as *const () as usize,
                remove_all_buffers as *const () as usize,
                total_length as *const () as usize,
                copy_to_buffer as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(super) unsafe fn create(
    sample: *mut c_void,
    media: *mut c_void,
    offset: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let Some(media) = ComPtr::retain(media) else {
        return E_INVALIDARG;
    };
    if offset != 0 {
        match buf_get_max_length(media.as_ptr()) {
            Ok(max) if offset > max => return E_INVALIDARG,
            Ok(_) => {}
            Err(hr) => return hr,
        }
    }
    let (plane, plane2) = match media.query_interface(&IID_IMF2DBuffer2) {
        Ok(plane) => (Some(plane), true),
        Err(_) => (media.query_interface(&IID_IMF2DBuffer).ok(), false),
    };
    static MEDIA_TABLE: OnceLock<[usize; 6]> = OnceLock::new();
    static PLANE_TABLE: OnceLock<[usize; 12]> = OnceLock::new();
    let vtable = MEDIA_TABLE.get_or_init(|| {
        register_vtable([
            query::<MEDIA> as *const () as usize,
            add_ref::<MEDIA> as *const () as usize,
            release::<MEDIA> as *const () as usize,
            set_length as *const () as usize,
            max_length as *const () as usize,
            get_buffer as *const () as usize,
        ])
    });
    let plane_vtable = PLANE_TABLE.get_or_init(|| {
        register_vtable([
            query::<PLANE> as *const () as usize,
            add_ref::<PLANE> as *const () as usize,
            release::<PLANE> as *const () as usize,
            lock_2d as *const () as usize,
            unlock_2d as *const () as usize,
            scanline as *const () as usize,
            contiguous as *const () as usize,
            contiguous_length as *const () as usize,
            copy_to as *const () as usize,
            copy_from as *const () as usize,
            lock_2d_size as *const () as usize,
            copy_2d_to as *const () as usize,
        ])
    });
    let buffer = Box::new(LegacyBuffer {
        vtable: vtable.as_ptr(),
        sample_vtable: sample_table(),
        plane_vtable: plane_vtable.as_ptr(),
        refs: AtomicU32::new(1),
        offset,
        locked: AtomicPtr::new(std::ptr::null_mut()),
        sample: ComPtr::retain(sample),
        plane,
        plane2,
        media,
    });
    out.write_unaligned(Box::into_raw(buffer).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        IID_IMFMediaBuffer, MFCreate2DMediaBuffer, MFCreateLegacyMediaBufferOnMFMediaBuffer,
        MFCreateMemoryBuffer, MFCreateSample, MF_MT_MAJOR_TYPE,
    };
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use std::ptr::null_mut;

    #[test]
    fn dmo_view_shares_storage_and_applies_offsets_to_lengths() {
        unsafe {
            let mut media = null_mut();
            let mut wrapper = null_mut();
            assert_eq!(
                MFCreateLegacyMediaBufferOnMFMediaBuffer(null_mut(), null_mut(), 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(MFCreateMemoryBuffer(16, &mut media), S_OK);
            assert_eq!(
                MFCreateLegacyMediaBufferOnMFMediaBuffer(null_mut(), media, 17, &mut wrapper),
                E_INVALIDARG
            );
            assert!(wrapper.is_null());
            assert_eq!(buf_set_current_length(media, 9), S_OK);
            let mut output = [0xa5u8; 10];
            let guest_out = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                MFCreateLegacyMediaBufferOnMFMediaBuffer(null_mut(), media, 3, guest_out),
                S_OK
            );
            wrapper = guest_out.read_unaligned();
            assert_eq!((output[0], output[9]), (0xa5, 0xa5));
            let mut view = null_mut();
            for iid in [IID_IMFMediaBuffer, IID_IMFSample] {
                assert_eq!(com_call_qi(wrapper, &iid, &mut view), E_NOINTERFACE);
                assert!(view.is_null());
            }
            // The runtime deliberately exposes a one-row 2D interface on
            // MFCreateMemoryBuffer. Propagate it exactly as for any other source.
            assert_eq!(com_call_qi(wrapper, &IID_IMF2DBuffer, &mut view), S_OK);
            com_call_release(view);
            let mut bytes = [0xeeu8; 6];
            let length = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(com_call_slot(wrapper, 4, length as u64, 0, 0), S_OK);
            assert_eq!(length.read_unaligned(), 13);
            assert_eq!(com_call_slot(wrapper, 5, 0, length as u64, 0), S_OK);
            assert_eq!(length.read_unaligned(), 6);
            let mut ptr = null_mut::<u8>();
            assert_eq!(
                com_call_slot(wrapper, 5, (&mut ptr as *mut _) as u64, length as u64, 0),
                S_OK
            );
            assert_eq!(length.read_unaligned(), 6);
            ptr.write(0xa7);
            let address = ptr;
            ptr = null_mut();
            assert_eq!(com_call_slot(wrapper, 3, 13, 0, 0), S_OK);
            assert_eq!(buf_get_current_length(media), Ok(16));
            assert_eq!(
                com_call_slot(wrapper, 3, u32::MAX as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(wrapper, 5, (&mut ptr as *mut _) as u64, length as u64, 0),
                S_OK
            );
            assert_eq!(ptr, address);
            assert_eq!(length.read_unaligned(), 13);
            assert_eq!((bytes[0], bytes[5]), (0xee, 0xee));
            assert_eq!(com_call_release(wrapper), 0);
            let mut original = null_mut::<u8>();
            assert_eq!(
                com_call_slot(media, 3, (&mut original as *mut _) as u64, 0, 0),
                S_OK
            );
            assert_eq!(original.add(3).read(), 0xa7);
            assert_eq!(buf_unlock(media), S_OK);
            assert_eq!(com_call_release(media), 0);
        }
    }

    #[test]
    fn sample_and_2d_views_share_identity_and_forward_calls() {
        unsafe {
            let mut media = null_mut();
            let mut sample = null_mut();
            let mut wrapper = null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            assert_eq!(
                MFCreate2DMediaBuffer(4, 4, u32::from_le_bytes(*b"NV12"), 0, &mut media),
                S_OK
            );
            assert_eq!(
                MFCreateLegacyMediaBufferOnMFMediaBuffer(sample, media, 0, &mut wrapper),
                S_OK
            );
            let mut sample_view = null_mut();
            let mut plane_view = null_mut();
            assert_eq!(com_call_qi(wrapper, &IID_IMFSample, &mut sample_view), S_OK);
            assert_eq!(
                com_call_qi(wrapper, &IID_IMF2DBuffer2, &mut plane_view),
                S_OK
            );
            for view in [sample_view, plane_view] {
                let mut identity = null_mut();
                assert_eq!(com_call_qi(view, &IID_IUnknown, &mut identity), S_OK);
                assert_eq!(identity, wrapper);
                com_call_release(identity);
            }
            let time = -0x1_0000_007bi64;
            assert_eq!(com_call_slot(sample_view, 36, time as u64, 0, 0), S_OK);
            let mut actual = 0i64;
            assert_eq!(
                com_call_slot(sample, 35, (&mut actual as *mut _) as u64, 0, 0),
                S_OK
            );
            assert_eq!(actual, time);
            let key = &MF_MT_MAJOR_TYPE as *const Guid;
            assert_eq!(com_call_slot(sample_view, 21, key as u64, 0x1234, 0), S_OK);
            let mut value = 0u32;
            assert_eq!(
                com_call_slot(sample, 7, key as u64, (&mut value as *mut _) as u64, 0),
                S_OK
            );
            assert_eq!(value, 0x1234);
            let val = -1.25f64;
            let bits = val.to_bits();
            let method = sample_view
                .cast::<*const usize>()
                .read_unaligned()
                .add(23)
                .read_unaligned();
            assert_eq!(
                crate::call_guest8_xmm(
                    method,
                    sample_view as u64,
                    key as u64,
                    bits,
                    0,
                    0,
                    0,
                    0,
                    0,
                    [0, 0, bits as u128, 0]
                )
                .0 as HRESULT,
                S_OK
            );
            let mut number = 0.0f64;
            assert_eq!(
                com_call_slot(sample, 9, key as u64, (&mut number as *mut _) as u64, 0),
                S_OK
            );
            assert_eq!(number, val);
            com_call_release(media);
            com_call_release(sample);
            com_call_release(wrapper);
            let mut len = 0u32;
            assert_eq!(
                com_call_slot(plane_view, 7, (&mut len as *mut _) as u64, 0, 0),
                S_OK
            );
            assert_eq!(len, 24);
            assert_eq!(com_call_release(plane_view), 1);
            assert_eq!(com_call_release(sample_view), 0);
        }
    }
}
