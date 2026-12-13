//! Local, process-contained NTDLL helpers whose Win64 ABIs are independently
//! verifiable without CSRSS LPC connections or cross-process access:
//! - CSR client capture-buffer allocation, reservation, copying, release and
//!   timeout conversion (`CsrAllocateCaptureBuffer`, `CsrAllocateMessagePointer`,
//!   `CsrCaptureMessageBuffer`, `CsrCaptureMessageString`,
//!   `CsrFreeCaptureBuffer`, `CsrCaptureTimeout`).
//!   ABI and behavior follow System Informer `phnt/include/ntcsr.h`, ReactOS
//!   `subsystems/csr/csrlib/capture.c`, and Geoff Chappell's `CSR_CAPTURE_HEADER`
//!   / `CsrAllocateCaptureBuffer` notes.
//! - In-place counted-Unicode obfuscation (`RtlRunEncodeUnicodeString`,
//!   `RtlRunDecodeUnicodeString`).
//!   ABI and byte-level transform follow System Informer `phnt/include/ntrtl.h`
//!   and ReactOS `sdk/lib/rtl/encode.c`.
//! - Process-wide local heap validation (`RtlValidateProcessHeaps`).
//!   ABI follows System Informer `phnt/include/ntrtl.h` and ReactOS
//!   `sdk/lib/rtl/heap.c`.

use super::{
    registry::{read, writable, write},
    RtlValidateHeap, ANSI_STRING, STATUS_SUCCESS, STATUS_UNSUCCESSFUL, UNICODE_STRING,
};
use crate::heap;
use crate::kernel32::memory;
use crate::types::now_filetime;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

/// Win64 `CSR_CAPTURE_BUFFER` / `CSR_CAPTURE_HEADER` fixed header.
/// Followed immediately at offset `0x20` by `ULONG_PTR PointerOffsetsArray[ArgumentCount]`.
#[repr(C)]
#[allow(dead_code)]
struct CsrCaptureHeader {
    size: u32,
    _pad0: u32,
    previous_capture_buffer: *mut c_void,
    pointer_count: u32,
    _pad1: u32,
    buffer_end: *mut u8,
}

const HEADER_SIZE: usize = size_of::<CsrCaptureHeader>();
const PTR_SIZE: usize = size_of::<usize>();
const _: () = assert!(HEADER_SIZE == 32);
const _: () = assert!(offset_of!(CsrCaptureHeader, previous_capture_buffer) == 8);
const _: () = assert!(offset_of!(CsrCaptureHeader, pointer_count) == 16);
const _: () = assert!(offset_of!(CsrCaptureHeader, buffer_end) == 24);
const _: () = assert!(size_of::<ANSI_STRING>() == 16);
const _: () = assert!(size_of::<UNICODE_STRING>() == 16);

const MAX_LONG: u64 = i32::MAX as u64;
const MAX_ALIGNED_STRING_LEN: u32 = 0xfffc;

#[derive(Clone, Copy)]
struct CaptureMeta {
    max_pointers: u32,
    total_size: usize,
}

fn capture_buffers() -> &'static Mutex<HashMap<usize, CaptureMeta>> {
    static MAP: OnceLock<Mutex<HashMap<usize, CaptureMeta>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn capture_meta(base: usize) -> Option<CaptureMeta> {
    capture_buffers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&base)
        .copied()
}

unsafe fn read_guest_vec(src: *const u8, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if !memory::guest_io_accessible(src as usize, len, false) {
        return None;
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(len).is_err() {
        return None;
    }
    bytes.resize(len, 0);
    memory::read_guest_io_bytes(src, &mut bytes).ok()?;
    Some(bytes)
}

unsafe fn zero_ansi_string(dst: *mut ANSI_STRING) {
    let _ = write(dst.cast(), &[0u8; 16]);
}

pub unsafe extern "win64" fn CsrAllocateCaptureBuffer(
    argument_count: u32,
    buffer_size: u32,
) -> *mut c_void {
    let ptr_size = PTR_SIZE as u64;
    if u64::from(argument_count) > MAX_LONG / ptr_size {
        return null_mut();
    }
    let offsets_bytes = u64::from(argument_count) * ptr_size;
    let max_size = (MAX_LONG & !3) - HEADER_SIZE as u64;
    if offsets_bytes >= max_size {
        return null_mut();
    }
    let rem = max_size - offsets_bytes;
    if u64::from(buffer_size) >= rem {
        return null_mut();
    }
    let rem = rem - u64::from(buffer_size);
    let pad = u64::from(argument_count) * 3 + 3;
    if pad >= rem {
        return null_mut();
    }
    let total_size =
        ((HEADER_SIZE as u64 + offsets_bytes + u64::from(buffer_size) + pad) & !3) as usize;

    let raw = heap::alloc(total_size, true).cast::<u8>();
    if raw.is_null() {
        return null_mut();
    }
    let buffer_end = raw.wrapping_add(HEADER_SIZE + offsets_bytes as usize);
    let header = CsrCaptureHeader {
        size: total_size as u32,
        _pad0: 0,
        previous_capture_buffer: null_mut(),
        pointer_count: 0,
        _pad1: 0,
        buffer_end,
    };
    raw.cast::<CsrCaptureHeader>().write_unaligned(header);

    capture_buffers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            raw as usize,
            CaptureMeta {
                max_pointers: argument_count,
                total_size,
            },
        );
    raw.cast()
}

pub unsafe extern "win64" fn CsrFreeCaptureBuffer(capture_buffer: *mut c_void) {
    if capture_buffer.is_null() {
        return;
    }
    let owned = capture_buffers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(capture_buffer as usize))
        .is_some();
    if owned {
        heap::free(capture_buffer);
    }
}

pub unsafe extern "win64" fn CsrAllocateMessagePointer(
    capture_buffer: *mut c_void,
    message_length: u32,
    captured_data: *mut *mut c_void,
) -> u32 {
    if writable(captured_data.cast(), PTR_SIZE).is_err() {
        return 0;
    }
    if message_length == 0 {
        let _ = write(captured_data.cast(), &0usize.to_le_bytes());
        return 0;
    }
    let fail = || {
        unsafe {
            let _ = write(captured_data.cast(), &0usize.to_le_bytes());
        }
        0
    };
    if capture_buffer.is_null() || writable(capture_buffer.cast(), HEADER_SIZE).is_err() {
        return fail();
    }
    let Ok(hdr) = read::<HEADER_SIZE>(capture_buffer.cast()) else {
        return fail();
    };
    let header_size = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
    let pointer_count = u32::from_le_bytes(hdr[16..20].try_into().unwrap());
    let buffer_end = usize::from_le_bytes(hdr[24..32].try_into().unwrap());

    let Some(aligned) = message_length.checked_add(3).map(|v| v & !3) else {
        return fail();
    };
    let base = capture_buffer as usize;
    if let Some(meta) = capture_meta(base) {
        let min_data = match (meta.max_pointers as usize)
            .checked_mul(PTR_SIZE)
            .and_then(|v| HEADER_SIZE.checked_add(v))
            .and_then(|v| base.checked_add(v))
        {
            Some(v) => v,
            None => return fail(),
        };
        if pointer_count >= meta.max_pointers
            || header_size > meta.total_size
            || buffer_end < min_data
        {
            return fail();
        }
    }
    let Some(slot_offset) = (pointer_count as usize)
        .checked_mul(PTR_SIZE)
        .and_then(|v| HEADER_SIZE.checked_add(v))
    else {
        return fail();
    };
    let Some(slot_addr) = base.checked_add(slot_offset) else {
        return fail();
    };
    let Some(slot_end) = slot_addr.checked_add(PTR_SIZE) else {
        return fail();
    };
    let Some(end_limit) = base.checked_add(header_size) else {
        return fail();
    };
    let Some(new_end) = buffer_end.checked_add(aligned as usize) else {
        return fail();
    };
    if header_size < HEADER_SIZE
        || buffer_end < base + HEADER_SIZE
        || slot_end > buffer_end
        || new_end > end_limit
    {
        return fail();
    }
    if writable(slot_addr as *mut u8, PTR_SIZE).is_err()
        || writable(buffer_end as *mut u8, aligned as usize).is_err()
    {
        return fail();
    }

    if write(captured_data.cast(), &buffer_end.to_le_bytes()).is_err()
        || write(slot_addr as *mut u8, &(captured_data as usize).to_le_bytes()).is_err()
        || write(
            (base + 16) as *mut u8,
            &pointer_count.wrapping_add(1).to_le_bytes(),
        )
        .is_err()
        || write((base + 24) as *mut u8, &new_end.to_le_bytes()).is_err()
    {
        return fail();
    }
    aligned
}

pub unsafe extern "win64" fn CsrCaptureMessageBuffer(
    capture_buffer: *mut c_void,
    message_buffer: *const c_void,
    message_length: u32,
    captured_data: *mut *mut c_void,
) {
    let allocated = CsrAllocateMessagePointer(capture_buffer, message_length, captured_data);
    if message_buffer.is_null() || message_length == 0 || allocated < message_length {
        return;
    }
    let Ok(raw_ptr) = read::<PTR_SIZE>(captured_data.cast()) else {
        return;
    };
    let dst = usize::from_le_bytes(raw_ptr) as *mut u8;
    if dst.is_null() {
        return;
    }
    let Some(bytes) = read_guest_vec(message_buffer.cast(), message_length as usize) else {
        return;
    };
    let _ = write(dst, &bytes);
}

pub unsafe extern "win64" fn CsrCaptureMessageString(
    capture_buffer: *mut c_void,
    string: *const u8,
    string_length: u32,
    maximum_length: u32,
    captured_string: *mut ANSI_STRING,
) {
    if writable(captured_string.cast(), size_of::<ANSI_STRING>()).is_err() {
        return;
    }
    if maximum_length > MAX_ALIGNED_STRING_LEN {
        zero_ansi_string(captured_string);
        return;
    }
    let desc = captured_string.cast::<u8>();
    let buf_field = desc.wrapping_add(8).cast::<*mut c_void>();

    if string.is_null() {
        let allocated = CsrAllocateMessagePointer(capture_buffer, maximum_length, buf_field);
        let max_field = if maximum_length == 0 || allocated == 0 {
            0u16
        } else {
            maximum_length as u16
        };
        let _ = write(desc, &0u16.to_le_bytes());
        let _ = write(desc.wrapping_add(2), &max_field.to_le_bytes());
        return;
    }

    let copy_len = string_length.min(maximum_length);
    let allocated = CsrAllocateMessagePointer(capture_buffer, maximum_length, buf_field);
    let Ok(raw_ptr) = read::<PTR_SIZE>(buf_field.cast()) else {
        zero_ansi_string(captured_string);
        return;
    };
    let dst = usize::from_le_bytes(raw_ptr) as *mut u8;
    if maximum_length != 0 && (allocated < maximum_length || dst.is_null()) {
        zero_ansi_string(captured_string);
        return;
    }

    let mut actual_len = copy_len as u16;
    if copy_len > 0 {
        if let Some(bytes) = read_guest_vec(string, copy_len as usize) {
            if write(dst, &bytes).is_err() {
                actual_len = 0;
            }
        } else {
            actual_len = 0;
        }
    }
    let max_field = allocated as u16;
    let _ = write(desc, &actual_len.to_le_bytes());
    let _ = write(desc.wrapping_add(2), &max_field.to_le_bytes());
    if actual_len < max_field && !dst.is_null() {
        let _ = write(dst.wrapping_add(actual_len as usize), &[0u8]);
    }
}

pub unsafe extern "win64" fn CsrCaptureTimeout(
    milliseconds: u32,
    timeout: *mut i64,
) -> *mut i64 {
    if milliseconds == u32::MAX {
        return null_mut();
    }
    let relative = i64::from(milliseconds) * -10_000;
    if write(timeout.cast(), &relative.to_le_bytes()).is_err() {
        return null_mut();
    }
    timeout
}

pub unsafe extern "win64" fn RtlRunEncodeUnicodeString(
    seed: *mut u8,
    string: *mut UNICODE_STRING,
) {
    let Ok([mut key]) = read::<1>(seed) else {
        return;
    };
    if writable(seed, 1).is_err() {
        return;
    }
    if key == 0 {
        let time = now_filetime().to_le_bytes();
        for &byte in &time[1..] {
            if key == 0 {
                key |= byte;
            }
        }
        if key == 0 {
            key = 1;
        }
        if write(seed, &[key]).is_err() {
            return;
        }
    }
    let Ok(desc) = read::<16>(string.cast()) else {
        return;
    };
    let len = u16::from_le_bytes(desc[0..2].try_into().unwrap()) as usize;
    let buf = usize::from_le_bytes(desc[8..16].try_into().unwrap()) as *mut u8;
    if len == 0 || buf.is_null() || writable(buf, len).is_err() {
        return;
    }
    let Some(mut bytes) = read_guest_vec(buf, len) else {
        return;
    };
    bytes[0] ^= key | 0x43;
    for i in 1..bytes.len() {
        bytes[i] ^= bytes[i - 1] ^ key;
    }
    let _ = write(buf, &bytes);
}

pub unsafe extern "win64" fn RtlRunDecodeUnicodeString(
    seed: u8,
    string: *mut UNICODE_STRING,
) {
    let Ok(desc) = read::<16>(string.cast()) else {
        return;
    };
    let len = u16::from_le_bytes(desc[0..2].try_into().unwrap()) as usize;
    let buf = usize::from_le_bytes(desc[8..16].try_into().unwrap()) as *mut u8;
    if len == 0 || buf.is_null() || writable(buf, len).is_err() {
        return;
    }
    let Some(mut bytes) = read_guest_vec(buf, len) else {
        return;
    };
    for i in (1..bytes.len()).rev() {
        bytes[i] ^= bytes[i - 1] ^ seed;
    }
    bytes[0] ^= seed | 0x43;
    let _ = write(buf, &bytes);
}

pub unsafe extern "win64" fn RtlValidateProcessHeaps() -> u8 {
    if crate::shadow::heap_on() {
        return 1;
    }
    let status = heap::enumerate_heaps(|handle| unsafe {
        if RtlValidateHeap(handle, 0, null()) != 0 {
            STATUS_SUCCESS
        } else {
            STATUS_UNSUCCESSFUL
        }
    });
    u8::from(status == STATUS_SUCCESS)
}

/// Reserve a 4-byte-aligned slice inside a `CSR_CAPTURE_BUFFER` without
/// consuming a `PointerOffsetsArray` slot (NT 4 / Geoff Chappell
/// `CsrAllocateCapturePointer`).
pub unsafe extern "win64" fn CsrAllocateCapturePointer(
    capture_buffer: *mut c_void,
    length: u32,
    pointer: *mut *mut c_void,
) -> *mut c_void {
    if !pointer.is_null() && writable(pointer.cast(), PTR_SIZE).is_ok() {
        let _ = write(pointer.cast(), &0usize.to_le_bytes());
    }
    if capture_buffer.is_null() || length == 0 || writable(capture_buffer.cast(), HEADER_SIZE).is_err()
    {
        return null_mut();
    }
    let Ok(hdr) = read::<HEADER_SIZE>(capture_buffer.cast()) else {
        return null_mut();
    };
    let header_size = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
    let buffer_end = usize::from_le_bytes(hdr[24..32].try_into().unwrap());
    let Some(aligned) = length.checked_add(3).map(|v| v & !3) else {
        return null_mut();
    };
    let base = capture_buffer as usize;
    if let Some(meta) = capture_meta(base) {
        let min_data = match (meta.max_pointers as usize)
            .checked_mul(PTR_SIZE)
            .and_then(|v| HEADER_SIZE.checked_add(v))
            .and_then(|v| base.checked_add(v))
        {
            Some(v) => v,
            None => return null_mut(),
        };
        if header_size > meta.total_size || buffer_end < min_data {
            return null_mut();
        }
    }
    let Some(end_limit) = base.checked_add(header_size) else {
        return null_mut();
    };
    let Some(new_end) = buffer_end.checked_add(aligned as usize) else {
        return null_mut();
    };
    if header_size < HEADER_SIZE
        || buffer_end < base + HEADER_SIZE
        || new_end > end_limit
        || writable(buffer_end as *mut u8, aligned as usize).is_err()
    {
        return null_mut();
    }
    if write((base + 24) as *mut u8, &new_end.to_le_bytes()).is_err() {
        return null_mut();
    }
    if !pointer.is_null() && writable(pointer.cast(), PTR_SIZE).is_ok() {
        let _ = write(pointer.cast(), &buffer_end.to_le_bytes());
    }
    buffer_end as *mut c_void
}

unsafe fn csr_probe_common(
    host: usize,
    name: &str,
    address: *mut c_void,
    length: u32,
    alignment: u32,
    for_write: bool,
) {
    const STATUS_DATATYPE_MISALIGNMENT: u32 = 0x8000_0002;
    const STATUS_ACCESS_VIOLATION_U32: u32 = 0xC000_0005;
    if length == 0 {
        return;
    }
    let addr = address as usize;
    let align = alignment as usize;
    if align == 0 || !align.is_power_of_two() || (addr & (align - 1)) != 0 {
        crate::unwind::raise_export_exception(
            host,
            "ntdll.dll",
            name,
            STATUS_DATATYPE_MISALIGNMENT,
            &[],
        );
        return;
    }
    if addr == 0 || !memory::guest_io_accessible(addr, length as usize, for_write) {
        crate::unwind::raise_export_exception(
            host,
            "ntdll.dll",
            name,
            STATUS_ACCESS_VIOLATION_U32,
            &[u64::from(for_write), addr as u64],
        );
    }
}

pub unsafe extern "win64" fn CsrProbeForRead(
    address: *mut c_void,
    length: u32,
    alignment: u32,
) {
    csr_probe_common(
        CsrProbeForRead as *const () as usize,
        "CsrProbeForRead",
        address,
        length,
        alignment,
        false,
    );
}

pub unsafe extern "win64" fn CsrProbeForWrite(
    address: *mut c_void,
    length: u32,
    alignment: u32,
) {
    csr_probe_common(
        CsrProbeForWrite as *const () as usize,
        "CsrProbeForWrite",
        address,
        length,
        alignment,
        true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::{RtlCreateHeap, RtlDestroyHeap};
    use std::ptr::addr_of_mut;

    #[test]
    fn extra_local_exports_use_win64_signatures() {
        type P = *mut c_void;
        type C = *const c_void;
        macro_rules! check {
            ($name:ident, ($($ty:ty),*) -> $ret:ty) => {{
                let expected: unsafe extern "win64" fn($($ty),*) -> $ret = $name;
                assert_eq!(crate::lookup("ntdll.dll", stringify!($name)), Some(expected as *const ()));
            }};
        }
        check!(CsrAllocateCaptureBuffer, (u32, u32) -> P);
        check!(CsrFreeCaptureBuffer, (P) -> ());
        check!(CsrAllocateMessagePointer, (P, u32, *mut P) -> u32);
        check!(CsrCaptureMessageBuffer, (P, C, u32, *mut P) -> ());
        check!(CsrCaptureMessageString, (P, *const u8, u32, u32, *mut ANSI_STRING) -> ());
        check!(CsrCaptureTimeout, (u32, *mut i64) -> *mut i64);
        check!(RtlRunEncodeUnicodeString, (*mut u8, *mut UNICODE_STRING) -> ());
        check!(RtlRunDecodeUnicodeString, (u8, *mut UNICODE_STRING) -> ());
        check!(RtlValidateProcessHeaps, () -> u8);
    }

    #[test]
    fn csr_capture_buffer_allocation_reservation_copying_and_release() {
        unsafe {
            assert!(CsrAllocateCaptureBuffer(0x2000_0000, 0).is_null());
            assert!(CsrAllocateCaptureBuffer(1, 0x7fff_ffe0).is_null());
            assert!(CsrAllocateCaptureBuffer(1, 0x7fff_ffce).is_null());
            assert!(CsrAllocateCaptureBuffer(u32::MAX, 1).is_null());

            let empty = CsrAllocateCaptureBuffer(0, 0);
            assert!(!empty.is_null());
            let hdr = empty.cast::<CsrCaptureHeader>().read_unaligned();
            assert_eq!(hdr.size, 32);
            assert!(hdr.previous_capture_buffer.is_null());
            assert_eq!(hdr.pointer_count, 0);
            assert_eq!(hdr.buffer_end as usize, empty as usize + 32);
            let mut slot: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(CsrAllocateMessagePointer(empty, 0, &mut slot), 0);
            assert!(slot.is_null());
            assert_eq!(CsrAllocateMessagePointer(empty, 4, &mut slot), 0);
            assert!(slot.is_null());
            CsrFreeCaptureBuffer(empty);
            CsrFreeCaptureBuffer(empty); // double-free ignored safely
            CsrFreeCaptureBuffer(null_mut());

            let cap = CsrAllocateCaptureBuffer(6, 36);
            assert!(!cap.is_null());
            let hdr0 = cap.cast::<CsrCaptureHeader>().read_unaligned();
            let data_base = cap as usize + HEADER_SIZE + 6 * PTR_SIZE;
            // 32 (header) + 48 (6 ptrs) + 36 (payload) + 21 (6*3+3 pad) = 137 -> 136
            assert_eq!(hdr0.size, 136);
            assert_eq!(hdr0.buffer_end as usize, data_base);

            let mut p1: *mut c_void = null_mut();
            let got1 = CsrAllocateMessagePointer(cap, 5, &mut p1);
            assert_eq!(got1, 8);
            assert_eq!(p1 as usize, data_base);

            let mut p2_storage = [0xeeu8; 10];
            let p2 = p2_storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            let payload = [0x11u8, 0x22, 0x33, 0x44, 0x55];
            CsrCaptureMessageBuffer(cap, payload.as_ptr().cast(), payload.len() as u32, p2);
            let p2_val = p2.read_unaligned() as *const u8;
            assert_eq!(p2_val as usize, data_base + 8);
            assert_eq!(std::slice::from_raw_parts(p2_val, 5), &payload);
            assert_eq!(std::slice::from_raw_parts(p2_val.add(5), 3), &[0, 0, 0]);
            assert_eq!(p2_storage[0], 0xee);
            assert_eq!(p2_storage[9], 0xee);

            let mut p3: *mut c_void = null_mut();
            CsrCaptureMessageBuffer(cap, null(), 4, &mut p3);
            assert_eq!(p3 as usize, data_base + 16);
            assert_eq!(std::slice::from_raw_parts(p3.cast::<u8>(), 4), &[0, 0, 0, 0]);

            let mut s1_storage = [0xccu8; 18];
            let s1 = s1_storage.as_mut_ptr().add(1).cast::<ANSI_STRING>();
            CsrCaptureMessageString(cap, b"hello!".as_ptr(), 6, 5, s1);
            let s1_val = s1.read_unaligned();
            assert_eq!(s1_val.len, 5);
            assert_eq!(s1_val.max, 8);
            assert_eq!(s1_val.buf as usize, data_base + 20);
            assert_eq!(std::slice::from_raw_parts(s1_val.buf, 6), b"hello\0");
            assert_eq!(s1_storage[0], 0xcc);
            assert_eq!(s1_storage[17], 0xcc);

            let mut s2 = ANSI_STRING {
                len: 9,
                max: 9,
                buf: 0xdeadusize as *mut u8,
            };
            CsrCaptureMessageString(cap, null(), 0, 3, &mut s2);
            assert_eq!(s2.len, 0);
            assert_eq!(s2.max, 3);
            assert_eq!(s2.buf as usize, data_base + 28);
            assert_eq!(std::slice::from_raw_parts(s2.buf, 4), &[0, 0, 0, 0]);

            // Exact 4-byte multiple string fits with no trailing NUL overflow.
            let mut s3 = ANSI_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            CsrCaptureMessageString(cap, b"ABCD".as_ptr(), 4, 4, &mut s3);
            assert_eq!(s3.len, 4);
            assert_eq!(s3.max, 4);
            assert_eq!(s3.buf as usize, data_base + 32);
            assert_eq!(std::slice::from_raw_parts(s3.buf, 4), b"ABCD");

            // Pointer slots exhausted (6/6): next allocation must fail cleanly.
            let mut overflow_ptr: *mut c_void = 0x5555usize as *mut c_void;
            assert_eq!(CsrAllocateMessagePointer(cap, 4, &mut overflow_ptr), 0);
            assert!(overflow_ptr.is_null());

            let hdr_end = cap.cast::<CsrCaptureHeader>().read_unaligned();
            assert_eq!(hdr_end.pointer_count, 6);
            assert_eq!(hdr_end.buffer_end as usize, data_base + 36);
            let offsets = std::slice::from_raw_parts(
                cap.cast::<u8>().add(HEADER_SIZE).cast::<usize>(),
                6,
            );
            assert_eq!(offsets[0], addr_of_mut!(p1) as usize);
            assert_eq!(offsets[1], p2 as usize);
            assert_eq!(offsets[2], addr_of_mut!(p3) as usize);
            assert_eq!(offsets[3], (s1 as usize) + 8);
            assert_eq!(offsets[4], addr_of_mut!(s2.buf) as usize);
            assert_eq!(offsets[5], addr_of_mut!(s3.buf) as usize);

            // Zero-length and oversized string requests do not consume slots.
            let mut zero_ptr: *mut c_void = 0x9999usize as *mut c_void;
            assert_eq!(CsrAllocateMessagePointer(cap, 0, &mut zero_ptr), 0);
            assert!(zero_ptr.is_null());
            let mut empty_str = ANSI_STRING {
                len: 7,
                max: 7,
                buf: 0x7777usize as *mut u8,
            };
            CsrCaptureMessageString(cap, b"x".as_ptr(), 1, 0, &mut empty_str);
            assert_eq!((empty_str.len, empty_str.max), (0, 0));
            assert!(empty_str.buf.is_null());
            CsrCaptureMessageString(cap, b"x".as_ptr(), 1, 0xffff, &mut empty_str);
            assert_eq!((empty_str.len, empty_str.max), (0, 0));
            assert!(empty_str.buf.is_null());
            assert_eq!(cap.cast::<CsrCaptureHeader>().read_unaligned().pointer_count, 6);

            CsrFreeCaptureBuffer(cap);
        }
    }

    #[test]
    fn csr_capture_timeout_converts_relative_and_infinite() {
        unsafe {
            let mut raw = [0xabu8; 10];
            let odd = raw.as_mut_ptr().add(1).cast::<i64>();
            assert!(CsrCaptureTimeout(u32::MAX, odd).is_null());
            assert_eq!(raw, [0xab; 10]);
            assert!(CsrCaptureTimeout(u32::MAX, null_mut()).is_null());
            assert!(CsrCaptureTimeout(10, null_mut()).is_null());

            assert_eq!(CsrCaptureTimeout(0, odd), odd);
            assert_eq!(odd.read_unaligned(), 0);
            assert_eq!(CsrCaptureTimeout(250, odd), odd);
            assert_eq!(odd.read_unaligned(), -2_500_000);
            assert_eq!(CsrCaptureTimeout(u32::MAX - 1, odd), odd);
            assert_eq!(odd.read_unaligned(), -42_949_672_940_000);
            assert_eq!(raw[0], 0xab);
            assert_eq!(raw[9], 0xab);
        }
    }

    #[test]
    fn run_encode_and_decode_unicode_string_matches_nt_vector_and_roundtrips() {
        unsafe {
            // Known byte vector for UTF-16LE "AB" with seed 0x12.
            let mut buf_raw = [0xeeu8, 0x41, 0x00, 0x42, 0x00, 0xee];
            let mut us_raw = [0xddu8; 18];
            let us = us_raw.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            us.write_unaligned(UNICODE_STRING {
                len: 4,
                max: 4,
                buf: buf_raw.as_mut_ptr().add(1).cast::<u16>(),
            });
            let mut seed = 0x12u8;
            RtlRunEncodeUnicodeString(&mut seed, us);
            assert_eq!(seed, 0x12);
            assert_eq!(&buf_raw[1..5], &[0x12, 0x00, 0x50, 0x42]);
            assert_eq!((buf_raw[0], buf_raw[5]), (0xee, 0xee));
            RtlRunDecodeUnicodeString(seed, us);
            assert_eq!(&buf_raw[1..5], &[0x41, 0x00, 0x42, 0x00]);
            assert_eq!((us_raw[0], us_raw[17]), (0xdd, 0xdd));

            // Zero seed generates a non-zero seed and roundtrips.
            let mut text: Vec<u16> = "Secret123!".encode_utf16().collect();
            let orig = text.clone();
            let mut desc = UNICODE_STRING {
                len: (text.len() * 2) as u16,
                max: (text.len() * 2) as u16,
                buf: text.as_mut_ptr(),
            };
            let mut auto_seed = 0u8;
            RtlRunEncodeUnicodeString(&mut auto_seed, &mut desc);
            assert_ne!(auto_seed, 0);
            assert_ne!(text, orig);
            RtlRunDecodeUnicodeString(auto_seed, &mut desc);
            assert_eq!(text, orig);

            // Odd 1-byte length and 0-byte empty string edge cases.
            let mut one = [0x5au8];
            let mut one_desc = UNICODE_STRING {
                len: 1,
                max: 2,
                buf: one.as_mut_ptr().cast(),
            };
            let mut s = 0x20u8;
            RtlRunEncodeUnicodeString(&mut s, &mut one_desc);
            assert_eq!(one[0], 0x5a ^ (0x20 | 0x43));
            RtlRunDecodeUnicodeString(s, &mut one_desc);
            assert_eq!(one[0], 0x5a);

            let mut empty_seed = 0u8;
            let mut empty_desc = UNICODE_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            RtlRunEncodeUnicodeString(&mut empty_seed, &mut empty_desc);
            assert_ne!(empty_seed, 0);
            RtlRunDecodeUnicodeString(empty_seed, &mut empty_desc);
            RtlRunEncodeUnicodeString(null_mut(), &mut empty_desc);
            RtlRunDecodeUnicodeString(0x11, null_mut());
        }
    }

    #[test]
    fn validate_process_heaps_covers_process_and_private_heaps() {
        unsafe {
            assert_eq!(RtlValidateProcessHeaps(), 1);
            let h = RtlCreateHeap(0, null_mut(), 0, 0, null_mut(), null());
            assert!(!h.is_null());
            let block = heap::alloc_in(h, 64, true);
            assert!(!block.is_null());
            assert_eq!(RtlValidateProcessHeaps(), 1);
            assert!(heap::free(block));
            assert!(RtlDestroyHeap(h).is_null());
            assert_eq!(RtlValidateProcessHeaps(), 1);
        }
    }

    #[test]
    fn csr_allocate_capture_pointer_and_probes_behave_safely() {
        unsafe {
            let _: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> *mut c_void =
                CsrAllocateCapturePointer;
            let _: unsafe extern "win64" fn(*mut c_void, u32, u32) = CsrProbeForRead;
            let _: unsafe extern "win64" fn(*mut c_void, u32, u32) = CsrProbeForWrite;

            let cap = CsrAllocateCaptureBuffer(0, 16);
            assert!(!cap.is_null());
            let mut out: *mut c_void = null_mut();
            let p1 = CsrAllocateCapturePointer(cap, 5, &mut out);
            assert!(!p1.is_null());
            assert_eq!(p1, out);
            // 5 bytes rounds to 8, leaving 8 bytes in the 16-byte buffer.
            let p2 = CsrAllocateCapturePointer(cap, 8, null_mut());
            assert_eq!(p2 as usize, p1 as usize + 8);
            // Further allocation overflows and returns NULL.
            assert!(CsrAllocateCapturePointer(cap, 4, &mut out).is_null());
            assert!(out.is_null());
            CsrFreeCaptureBuffer(cap);

            // Aligned valid stack buffer probes succeed cleanly.
            let mut buf = [0u64; 2];
            CsrProbeForRead(buf.as_mut_ptr().cast(), 16, 8);
            CsrProbeForWrite(buf.as_mut_ptr().cast(), 16, 8);
            CsrProbeForRead(null_mut(), 0, 1);
        }
    }
}
