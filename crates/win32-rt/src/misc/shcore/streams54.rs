//! SHCore ordinal-only stream and managed file helpers (`#1`, `#100`, `#101`,
//! `#105`, `#111`, `#115`, `#116`, `#270`).
//!
//! Static Win64 ABI contracts verified against SHCore 10.0.26100.863
//! (`shcore26100.map`) and Wine 12.0-rc2 `dlls/shcore/shcore.spec`.
//! `#117` shares the managed handle implementation for already-complete files.

use crate::com::{
    self, com_call_qi, com_call_release, com_call_slot_raw, guid, register_vtable_once, ComObj,
    ComPtr, Guid, IID_IAgileObject, IID_IInspectable, IID_ISequentialStream, IID_IStream,
    IID_IUnknown,
};
use crate::kernel32::file::{
    CreateFileW, GetFileAttributesW, FILE_ATTRIBUTE_NORMAL, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{read_guest_io_bytes, write_guest_io_bytes};
use crate::kernel32::process::GetCurrentProcess;
use crate::kernel32::threads::{
    CloseHandle, CreateMutexW, DuplicateHandle, ReleaseMutex, WaitForSingleObject,
};
use crate::misc::combase::rust_to_hstring;
use crate::misc::coml2::STATSTG;
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::shell32::accessible;
use crate::misc::windows_storage::{
    create_buffer, create_completed_async_op, AsyncResultVal, IID_IAsyncInfo,
    IID_IAsyncOperationWithProgress_UINT64_UINT64, IID_IBufferByteAccess, IID_IClosable,
    IID_IInputStream, IID_IOutputStream, RO_E_CLOSED,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, INVALID_HANDLE_VALUE, S_FALSE, S_OK, TRUE,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

type Object = *mut c_void;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_PENDING: HRESULT = 0x8000_000au32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007au32 as i32;
const HRESULT_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;
const STG_E_INVALIDFUNCTION: HRESULT = 0x8003_0001u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001du32 as i32;
const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;

const STGTY_STREAM: u32 = 2;
const STGM_READ: u32 = 0;
const STGM_READWRITE: u32 = 2;
const STGM_SHARE_EXCLUSIVE: u32 = 0x10;
const STGM_SHARE_DENY_WRITE: u32 = 0x20;
const STGM_SHARE_DENY_NONE: u32 = 0x40;
const STGM_CREATE: u32 = 0x1000;
const STGM_TRANSACTED: u32 = 0x0001_0000;

const DUPLICATE_SAME_ACCESS: u32 = 0x2;
const MAX_PATH_UNITS: usize = u16::MAX as usize / 2;
const STRSAFE_MAX_CCH: usize = 0x7fff_ffff;
const MAX_SHARED_STREAM_BYTES: usize = 64 * 1024 * 1024;
const COPY_CHUNK_BYTES: usize = 64 * 1024;

// SHCore internal IFileHandle returned by #101 SHManagedCreateFile.
const IID_IFILE_HANDLE: Guid = guid("5e0ebc87-bece-4f2a-8d36-3673758f6c55");

fn win32_error(code: u32) -> HRESULT {
    match code as i32 {
        0 => E_FAIL,
        hr if hr < 0 => hr,
        _ => (0x8007_0000 | (code & 0xffff)) as HRESULT,
    }
}

unsafe fn readable_com(obj: Object, slots: usize) -> bool {
    if obj.is_null() {
        return false;
    }
    let table_ptr = obj.cast::<*const usize>();
    if !accessible(table_ptr, 1, false) {
        return false;
    }
    let table = table_ptr.read_unaligned();
    if table.is_null() || !accessible(table, slots, false) {
        return false;
    }
    for i in 0..slots {
        if table.add(i).read_unaligned() == 0 {
            return false;
        }
    }
    true
}

unsafe fn read_checked_wide_z(ptr: *const u16, max_units: usize) -> Option<Vec<u16>> {
    if ptr.is_null() || max_units == 0 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..max_units {
        let p = ptr.add(i);
        if !accessible(p, 1, false) {
            return None;
        }
        let ch = p.read_unaligned();
        if ch == 0 {
            return Some(out);
        }
        out.push(ch);
    }
    None
}

unsafe fn write_wide_bounded(dst: *mut u16, cap: usize, units: &[u16]) -> HRESULT {
    let copy_len = units.len().min(cap - 1);
    for (i, &u) in units.iter().take(copy_len).enumerate() {
        dst.add(i).write_unaligned(u);
    }
    dst.add(copy_len).write_unaligned(0);
    if units.len() >= cap {
        STRSAFE_E_INSUFFICIENT_BUFFER
    } else {
        S_OK
    }
}

fn is_qualified_path(units: &[u16]) -> bool {
    let slash = |c: u16| c == b'\\' as u16 || c == b'/' as u16;
    (units.len() >= 3
        && units[0] <= 127
        && (units[0] as u8).is_ascii_alphabetic()
        && units[1] == b':' as u16
        && slash(units[2]))
        || (units.len() >= 3 && slash(units[0]) && slash(units[1]))
}

unsafe fn write_inspectable_iids(
    iids: &[Guid],
    count: *mut u32,
    out: *mut *mut Guid,
) -> HRESULT {
    if !accessible(count, 1, true) || !accessible(out, 1, true) {
        return E_POINTER;
    }
    count.write_unaligned(0);
    out.write_unaligned(null_mut());
    let mem = CoTaskMemAlloc(std::mem::size_of_val(iids)).cast::<Guid>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (idx, g) in iids.iter().enumerate() {
        mem.add(idx).write_unaligned(*g);
    }
    count.write_unaligned(iids.len() as u32);
    out.write_unaligned(mem);
    S_OK
}

// ---------------------------------------------------------------------------
// #1 SHCreateReadOnlySharedMemoryStream & #111 CreateWritableSharedMemoryStream
// ---------------------------------------------------------------------------

struct SharedMemState {
    buf: Vec<u8>,
    len: usize,
}

struct SharedMemBacking {
    writable: bool,
    capacity: usize,
    state: Mutex<SharedMemState>,
}

#[repr(C)]
struct SharedMemoryStream {
    vtbl_inspectable: *const usize,
    vtbl_stream: *const usize,
    refs: AtomicU32,
    backing: Arc<SharedMemBacking>,
    pos: Mutex<usize>,
}

static SMS_INSPECTABLE_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static SMS_STREAM_VTBL: OnceLock<[usize; 14]> = OnceLock::new();

unsafe fn sms_from_stream(p: Object) -> *mut SharedMemoryStream {
    p.cast::<u8>()
        .sub(std::mem::offset_of!(SharedMemoryStream, vtbl_stream))
        .cast()
}

unsafe extern "win64" fn sms_qi(
    this: *mut SharedMemoryStream,
    riid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if this.is_null() || !accessible(riid, 1, false) {
        return E_POINTER;
    }
    let iid = riid.read_unaligned();
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject {
        sms_add_ref(this);
        out.write_unaligned(this.cast());
        S_OK
    } else if iid == IID_IStream || iid == IID_ISequentialStream {
        sms_add_ref(this);
        out.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_stream).cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn sms_add_ref(this: *mut SharedMemoryStream) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sms_release(this: *mut SharedMemoryStream) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn sms_get_iids(
    _this: *mut SharedMemoryStream,
    count: *mut u32,
    out: *mut *mut Guid,
) -> HRESULT {
    write_inspectable_iids(&[IID_IStream, IID_ISequentialStream], count, out)
}

unsafe extern "win64" fn sms_get_rcn(_this: *mut SharedMemoryStream, out: *mut usize) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match rust_to_hstring("") {
        Ok(hs) => {
            out.write_unaligned(hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sms_get_trust(_this: *mut SharedMemoryStream, out: *mut i32) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn sms_s_qi(p: Object, riid: *const Guid, out: *mut Object) -> HRESULT {
    if p.is_null() {
        if accessible(out, 1, true) {
            out.write_unaligned(null_mut());
        }
        return E_POINTER;
    }
    sms_qi(sms_from_stream(p), riid, out)
}

unsafe extern "win64" fn sms_s_add_ref(p: Object) -> u32 {
    sms_add_ref(sms_from_stream(p))
}

unsafe extern "win64" fn sms_s_release(p: Object) -> u32 {
    sms_release(sms_from_stream(p))
}

unsafe extern "win64" fn sms_read(
    p: Object,
    pv: *mut c_void,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        if !accessible(pcb_read, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_read.write_unaligned(0);
    }
    if cb != 0 && (pv.is_null() || !accessible(pv.cast::<u8>(), cb as usize, true)) {
        return STG_E_INVALIDPOINTER;
    }
    let this = &*sms_from_stream(p);
    let chunk: Vec<u8> = {
        let mut pos = this.pos.lock().unwrap_or_else(|e| e.into_inner());
        let state = this.backing.state.lock().unwrap_or_else(|e| e.into_inner());
        let avail = state.len.saturating_sub(*pos);
        let take = avail.min(cb as usize);
        let slice = state.buf[*pos..*pos + take].to_vec();
        *pos += take;
        slice
    };
    if !chunk.is_empty() && write_guest_io_bytes(pv.cast::<u8>(), &chunk).is_err() {
        return STG_E_INVALIDPOINTER;
    }
    if !pcb_read.is_null() {
        pcb_read.write_unaligned(chunk.len() as u32);
    }
    if chunk.len() == cb as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sms_write(
    p: Object,
    pv: *const c_void,
    cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        if !accessible(pcb_written, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_written.write_unaligned(0);
    }
    let this = &*sms_from_stream(p);
    if !this.backing.writable {
        return STG_E_ACCESSDENIED;
    }
    if cb != 0 && (pv.is_null() || !accessible(pv.cast::<u8>(), cb as usize, false)) {
        return STG_E_INVALIDPOINTER;
    }
    if cb as usize > this.backing.capacity {
        return STG_E_MEDIUMFULL;
    }
    let mut incoming = Vec::new();
    if cb != 0 {
        if incoming.try_reserve_exact(cb as usize).is_err() {
            return E_OUTOFMEMORY;
        }
        incoming.resize(cb as usize, 0);
        if read_guest_io_bytes(pv.cast::<u8>(), &mut incoming).is_err() {
            return STG_E_INVALIDPOINTER;
        }
    }
    let mut pos = this.pos.lock().unwrap_or_else(|e| e.into_inner());
    let Some(end) = (*pos).checked_add(cb as usize) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    if end > u32::MAX as usize {
        return HRESULT_ARITHMETIC_OVERFLOW;
    }
    if end > this.backing.capacity {
        return STG_E_MEDIUMFULL;
    }
    let mut state = this.backing.state.lock().unwrap_or_else(|e| e.into_inner());
    let old_len = state.len;
    if *pos > old_len {
        state.buf[old_len..*pos].fill(0);
    }
    if cb != 0 {
        state.buf[*pos..end].copy_from_slice(&incoming);
    }
    if end > state.len {
        state.len = end;
    }
    *pos = end;
    drop(state);
    drop(pos);
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(cb);
    }
    S_OK
}

unsafe extern "win64" fn sms_seek(
    p: Object,
    move_by: i64,
    origin: u32,
    new_pos_out: *mut u64,
) -> HRESULT {
    if !new_pos_out.is_null() && !accessible(new_pos_out, 1, true) {
        return STG_E_INVALIDPOINTER;
    }
    let this = &*sms_from_stream(p);
    let mut pos = this.pos.lock().unwrap_or_else(|e| e.into_inner());
    let base: i128 = match origin {
        0 => 0,
        1 => *pos as i128,
        2 => {
            let state = this.backing.state.lock().unwrap_or_else(|e| e.into_inner());
            state.len as i128
        }
        _ => return STG_E_INVALIDFUNCTION,
    };
    let target = base + move_by as i128;
    if target < 0 || target > u32::MAX as i128 {
        return STG_E_INVALIDFUNCTION;
    }
    *pos = target as usize;
    if !new_pos_out.is_null() {
        new_pos_out.write_unaligned(target as u64);
    }
    S_OK
}

unsafe extern "win64" fn sms_set_size(p: Object, new_size: u64) -> HRESULT {
    let this = &*sms_from_stream(p);
    if !this.backing.writable {
        return STG_E_ACCESSDENIED;
    }
    if new_size > this.backing.capacity as u64 {
        return STG_E_MEDIUMFULL;
    }
    let target = new_size as usize;
    let mut state = this.backing.state.lock().unwrap_or_else(|e| e.into_inner());
    let old_len = state.len;
    if target > old_len {
        state.buf[old_len..target].fill(0);
    }
    state.len = target;
    S_OK
}

unsafe extern "win64" fn sms_copy_to(
    p: Object,
    dest: Object,
    mut cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if !pcb_read.is_null() {
        if !accessible(pcb_read, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_read.write_unaligned(0);
    }
    if !pcb_written.is_null() {
        if !accessible(pcb_written, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_written.write_unaligned(0);
    }
    if !readable_com(dest, 5) {
        return STG_E_INVALIDPOINTER;
    }
    let this = &*sms_from_stream(p);
    let mut total_read = 0u64;
    let mut total_written = 0u64;
    let mut hr = S_OK;
    while cb > 0 {
        let want = cb.min(COPY_CHUNK_BYTES as u64) as usize;
        let chunk: Vec<u8> = {
            let mut pos = this.pos.lock().unwrap_or_else(|e| e.into_inner());
            let state = this.backing.state.lock().unwrap_or_else(|e| e.into_inner());
            let avail = state.len.saturating_sub(*pos);
            let take = avail.min(want);
            let slice = state.buf[*pos..*pos + take].to_vec();
            *pos += take;
            slice
        };
        if chunk.is_empty() {
            break;
        }
        total_read += chunk.len() as u64;
        let mut written = 0u32;
        hr = com_call_slot_raw(
            dest,
            4,
            &[
                chunk.as_ptr() as u64,
                chunk.len() as u64,
                std::ptr::addr_of_mut!(written) as u64,
            ],
        )
        .map_or(E_NOTIMPL, |r| r as HRESULT);
        total_written += u64::from(written);
        if hr < 0 || written as usize != chunk.len() {
            if hr >= 0 {
                hr = STG_E_WRITEFAULT;
            }
            break;
        }
        cb -= chunk.len() as u64;
    }
    if !pcb_read.is_null() {
        pcb_read.write_unaligned(total_read);
    }
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(total_written);
    }
    hr
}

unsafe extern "win64" fn sms_commit(_p: Object, _flags: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sms_revert(_p: Object) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sms_region(_p: Object, _off: u64, _cb: u64, _kind: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sms_stat(p: Object, out: *mut STATSTG, _flags: u32) -> HRESULT {
    if !accessible(out, 1, true) {
        return STG_E_INVALIDPOINTER;
    }
    let this = &*sms_from_stream(p);
    let len = this.backing.state.lock().unwrap_or_else(|e| e.into_inner()).len;
    out.write_unaligned(STATSTG {
        ty: STGTY_STREAM,
        cb_size: len as u64,
        grf_mode: if this.backing.writable {
            STGM_READWRITE
        } else {
            STGM_READ
        },
        ..STATSTG::default()
    });
    S_OK
}

unsafe extern "win64" fn sms_clone(p: Object, out: *mut Object) -> HRESULT {
    if !accessible(out, 1, true) {
        return STG_E_INVALIDPOINTER;
    }
    out.write_unaligned(null_mut());
    let this = &*sms_from_stream(p);
    let cur = *this.pos.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = alloc_shared_memory_stream(Arc::clone(&this.backing), cur);
    out.write_unaligned(std::ptr::addr_of_mut!((*cloned).vtbl_stream).cast());
    S_OK
}

fn sms_inspectable_vtable() -> *const usize {
    register_vtable_once(&SMS_INSPECTABLE_VTBL, || {
        [
            sms_qi as *const () as usize,
            sms_add_ref as *const () as usize,
            sms_release as *const () as usize,
            sms_get_iids as *const () as usize,
            sms_get_rcn as *const () as usize,
            sms_get_trust as *const () as usize,
        ]
    })
}

fn sms_stream_vtable() -> *const usize {
    let slots = SMS_STREAM_VTBL.get_or_init(|| {
        [
            sms_s_qi as *const () as usize,
            sms_s_add_ref as *const () as usize,
            sms_s_release as *const () as usize,
            sms_read as *const () as usize,
            sms_write as *const () as usize,
            sms_seek as *const () as usize,
            sms_set_size as *const () as usize,
            sms_copy_to as *const () as usize,
            sms_commit as *const () as usize,
            sms_revert as *const () as usize,
            sms_region as *const () as usize,
            sms_region as *const () as usize,
            sms_stat as *const () as usize,
            sms_clone as *const () as usize,
        ]
    });
    unsafe { com::register_host_vtable(IID_IStream, slots.as_ptr(), slots.len()) };
    slots.as_ptr()
}

fn alloc_shared_memory_stream(backing: Arc<SharedMemBacking>, pos: usize) -> *mut SharedMemoryStream {
    Box::into_raw(Box::new(SharedMemoryStream {
        vtbl_inspectable: sms_inspectable_vtable(),
        vtbl_stream: sms_stream_vtable(),
        refs: AtomicU32::new(1),
        backing,
        pos: Mutex::new(pos),
    }))
}

/// `shcore.dll!#1` (`SHCreateReadOnlySharedMemoryStream`).
/// Reads exactly `size` bytes from `source` (`IStream*`) into a fixed read-only
/// shared memory stream and queries it for `riid`.
pub(super) unsafe extern "win64" fn SHCreateReadOnlySharedMemoryStream(
    source: Object,
    size: u32,
    riid: *const Guid,
    ppv: *mut Object,
) -> HRESULT {
    if !accessible(ppv, 1, true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if !accessible(riid, 1, false) || !readable_com(source, 4) {
        return E_POINTER;
    }
    let total = size as usize;
    if total == 0 || total > MAX_SHARED_STREAM_BYTES {
        return E_OUTOFMEMORY;
    }
    let mut buf = Vec::new();
    if buf.try_reserve_exact(total).is_err() {
        return E_OUTOFMEMORY;
    }
    buf.resize(total, 0);

    let mut read_total = 0usize;
    while read_total < total {
        let rem = (total - read_total) as u32;
        let mut got = 0u32;
        let hr = com_call_slot_raw(
            source,
            3,
            &[
                buf.as_mut_ptr().add(read_total) as u64,
                rem as u64,
                std::ptr::addr_of_mut!(got) as u64,
            ],
        )
        .map_or(E_NOTIMPL, |r| r as HRESULT);
        if hr < 0 {
            return hr;
        }
        if got == 0 || got > rem {
            return E_FAIL;
        }
        read_total += got as usize;
    }

    let backing = Arc::new(SharedMemBacking {
        writable: false,
        capacity: total,
        state: Mutex::new(SharedMemState { buf, len: total }),
    });
    let obj = alloc_shared_memory_stream(backing, 0);
    let hr = sms_qi(obj, riid, ppv);
    sms_release(obj);
    hr
}

/// `shcore.dll!#111` (`CreateWritableSharedMemoryStream`).
/// Creates a fixed-capacity writable shared memory stream with initial logical
/// length 0 and queries it for `riid`.
pub(super) unsafe extern "win64" fn CreateWritableSharedMemoryStream(
    capacity: u32,
    riid: *const Guid,
    ppv: *mut Object,
) -> HRESULT {
    if !accessible(ppv, 1, true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if !accessible(riid, 1, false) {
        return E_POINTER;
    }
    let cap = capacity as usize;
    if cap == 0 {
        return E_INVALIDARG;
    }
    if cap > MAX_SHARED_STREAM_BYTES {
        return E_OUTOFMEMORY;
    }
    let mut buf = Vec::new();
    if buf.try_reserve_exact(cap).is_err() {
        return E_OUTOFMEMORY;
    }
    buf.resize(cap, 0);
    let backing = Arc::new(SharedMemBacking {
        writable: true,
        capacity: cap,
        state: Mutex::new(SharedMemState { buf, len: 0 }),
    });
    let obj = alloc_shared_memory_stream(backing, 0);
    let hr = sms_qi(obj, riid, ppv);
    sms_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// #270 SHCreateMemoryStreamOnSharedBuffer
// ---------------------------------------------------------------------------

struct SharedBufferStream {
    owner: ComPtr,
    data: *const u8,
    size: usize,
    pos: Mutex<usize>,
}

unsafe impl Send for SharedBufferStream {}
unsafe impl Sync for SharedBufferStream {}

type SbsObj = *mut ComObj<SharedBufferStream>;
static SBS_VTBL: OnceLock<[usize; 14]> = OnceLock::new();

unsafe extern "win64" fn sbs_qi(this: SbsObj, riid: *const Guid, out: *mut Object) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    if !accessible(riid, 1, false) {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    com::qi_helper(this, riid, out, &[IID_IStream, IID_ISequentialStream])
}

unsafe extern "win64" fn sbs_read(
    this: SbsObj,
    pv: *mut c_void,
    cb: u32,
    pcb_read: *mut u32,
) -> HRESULT {
    if !pcb_read.is_null() {
        if !accessible(pcb_read, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_read.write_unaligned(0);
    }
    if cb != 0 && (pv.is_null() || !accessible(pv.cast::<u8>(), cb as usize, true)) {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let (start, take) = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.size.saturating_sub(*pos);
        let take = avail.min(cb as usize);
        let start = *pos;
        *pos += take;
        (start, take)
    };
    if take != 0 {
        let mut tmp = Vec::new();
        if tmp.try_reserve_exact(take).is_err() {
            return E_OUTOFMEMORY;
        }
        tmp.resize(take, 0);
        if read_guest_io_bytes(inner.data.add(start), &mut tmp).is_err() {
            return STG_E_READFAULT;
        }
        if write_guest_io_bytes(pv.cast::<u8>(), &tmp).is_err() {
            return STG_E_INVALIDPOINTER;
        }
    }
    if !pcb_read.is_null() {
        pcb_read.write_unaligned(take as u32);
    }
    if take == cb as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sbs_write(
    _this: SbsObj,
    _pv: *const c_void,
    _cb: u32,
    pcb_written: *mut u32,
) -> HRESULT {
    if !pcb_written.is_null() {
        if !accessible(pcb_written, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_written.write_unaligned(0);
    }
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn sbs_seek(
    this: SbsObj,
    move_by: i64,
    origin: u32,
    new_pos_out: *mut u64,
) -> HRESULT {
    if !new_pos_out.is_null() && !accessible(new_pos_out, 1, true) {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let base: i128 = match origin {
        0 => 0,
        1 => *pos as i128,
        2 => inner.size as i128,
        _ => return STG_E_INVALIDFUNCTION,
    };
    let target = base + move_by as i128;
    if target < 0 || target > u32::MAX as i128 {
        return STG_E_INVALIDFUNCTION;
    }
    *pos = target as usize;
    if !new_pos_out.is_null() {
        new_pos_out.write_unaligned(target as u64);
    }
    S_OK
}

unsafe extern "win64" fn sbs_set_size(_this: SbsObj, _new_size: u64) -> HRESULT {
    STG_E_ACCESSDENIED
}

unsafe extern "win64" fn sbs_copy_to(
    this: SbsObj,
    dest: Object,
    mut cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if !pcb_read.is_null() {
        if !accessible(pcb_read, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_read.write_unaligned(0);
    }
    if !pcb_written.is_null() {
        if !accessible(pcb_written, 1, true) {
            return STG_E_INVALIDPOINTER;
        }
        pcb_written.write_unaligned(0);
    }
    if !readable_com(dest, 5) {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    let mut scratch = vec![0u8; COPY_CHUNK_BYTES];
    let mut total_read = 0u64;
    let mut total_written = 0u64;
    let mut hr = S_OK;
    while cb > 0 {
        let want = cb.min(scratch.len() as u64) as usize;
        let (start, take) = {
            let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
            let avail = inner.size.saturating_sub(*pos);
            let take = avail.min(want);
            let start = *pos;
            *pos += take;
            (start, take)
        };
        if take == 0 {
            break;
        }
        if read_guest_io_bytes(inner.data.add(start), &mut scratch[..take]).is_err() {
            hr = STG_E_READFAULT;
            break;
        }
        total_read += take as u64;
        let mut written = 0u32;
        hr = com_call_slot_raw(
            dest,
            4,
            &[
                scratch.as_ptr() as u64,
                take as u64,
                std::ptr::addr_of_mut!(written) as u64,
            ],
        )
        .map_or(E_NOTIMPL, |r| r as HRESULT);
        total_written += u64::from(written);
        if hr < 0 || written as usize != take {
            if hr >= 0 {
                hr = STG_E_WRITEFAULT;
            }
            break;
        }
        cb -= take as u64;
    }
    if !pcb_read.is_null() {
        pcb_read.write_unaligned(total_read);
    }
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(total_written);
    }
    hr
}

unsafe extern "win64" fn sbs_commit(_this: SbsObj, _flags: u32) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn sbs_revert(_this: SbsObj) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sbs_region(_this: SbsObj, _off: u64, _cb: u64, _kind: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sbs_stat(this: SbsObj, out: *mut STATSTG, _flags: u32) -> HRESULT {
    if !accessible(out, 1, true) {
        return STG_E_INVALIDPOINTER;
    }
    let inner = ComObj::inner(this);
    out.write_unaligned(STATSTG {
        ty: STGTY_STREAM,
        cb_size: inner.size as u64,
        grf_mode: STGM_READ,
        ..STATSTG::default()
    });
    S_OK
}

unsafe extern "win64" fn sbs_clone(this: SbsObj, out: *mut Object) -> HRESULT {
    if !accessible(out, 1, true) {
        return STG_E_INVALIDPOINTER;
    }
    out.write_unaligned(null_mut());
    let inner = ComObj::inner(this);
    let cur = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let clone = ComObj::new(
        sbs_vtable(),
        SharedBufferStream {
            owner: inner.owner.clone(),
            data: inner.data,
            size: inner.size,
            pos: Mutex::new(cur),
        },
    );
    out.write_unaligned(clone.cast());
    S_OK
}

fn sbs_vtable() -> *const usize {
    let slots = SBS_VTBL.get_or_init(|| {
        [
            sbs_qi as *const () as usize,
            com::com_add_ref::<SharedBufferStream> as *const () as usize,
            com::com_release::<SharedBufferStream> as *const () as usize,
            sbs_read as *const () as usize,
            sbs_write as *const () as usize,
            sbs_seek as *const () as usize,
            sbs_set_size as *const () as usize,
            sbs_copy_to as *const () as usize,
            sbs_commit as *const () as usize,
            sbs_revert as *const () as usize,
            sbs_region as *const () as usize,
            sbs_region as *const () as usize,
            sbs_stat as *const () as usize,
            sbs_clone as *const () as usize,
        ]
    });
    unsafe { com::register_host_vtable(IID_IStream, slots.as_ptr(), slots.len()) };
    slots.as_ptr()
}

/// `shcore.dll!#270` (`SHCreateMemoryStreamOnSharedBuffer`).
/// Wraps a COM shared buffer object (`IBufferByteAccess::Buffer` at slot 3) in
/// a read-only `IStream` that retains the buffer for the lifetime of the stream.
pub(super) unsafe extern "win64" fn SHCreateMemoryStreamOnSharedBuffer(
    buffer: Object,
    size: u32,
    ppstm: *mut Object,
) -> HRESULT {
    if !accessible(ppstm, 1, true) {
        return E_POINTER;
    }
    ppstm.write_unaligned(null_mut());
    if !readable_com(buffer, 4) {
        return E_POINTER;
    }
    let mut data_ptr: *mut u8 = null_mut();
    let hr = com_call_slot_raw(buffer, 3, &[std::ptr::addr_of_mut!(data_ptr) as u64])
        .map_or(E_NOINTERFACE, |r| r as HRESULT);
    if hr < 0 {
        return hr;
    }
    if size != 0 && (data_ptr.is_null() || !accessible(data_ptr, size as usize, false)) {
        return E_POINTER;
    }
    let Some(owner) = ComPtr::retain(buffer) else {
        return E_POINTER;
    };
    let obj = ComObj::new(
        sbs_vtable(),
        SharedBufferStream {
            owner,
            data: data_ptr.cast_const(),
            size: size as usize,
            pos: Mutex::new(0),
        },
    );
    ppstm.write_unaligned(obj.cast());
    S_OK
}

// ---------------------------------------------------------------------------
// #105 CreateTempStreamName
// ---------------------------------------------------------------------------

/// `shcore.dll!#105` (`CreateTempStreamName`).
/// Formats a temporary stream sibling filename (`*.~tmp` when `append_tilde_tmp`
/// is non-zero; otherwise replaces the first filename character with `~` and
/// replaces the extension with `.tmp`) and prepends `\\?\` when >= 259 chars.
pub(super) unsafe extern "win64" fn CreateTempStreamName(
    src: *const u16,
    append_tilde_tmp: BOOL,
    dst: *mut u16,
    dst_cch: u32,
) -> HRESULT {
    let cap = dst_cch as usize;
    if cap == 0 || cap > STRSAFE_MAX_CCH {
        if cap != 0 && accessible(dst, 1, true) {
            dst.write_unaligned(0);
        }
        return E_INVALIDARG;
    }
    if !accessible(dst, cap, true) {
        return E_POINTER;
    }
    let Some(src_units) = read_checked_wide_z(src, MAX_PATH_UNITS) else {
        dst.write_unaligned(0);
        return E_POINTER;
    };
    if src_units.len() >= cap {
        return write_wide_bounded(dst, cap, &src_units);
    }

    let mut out = src_units;
    if append_tilde_tmp != FALSE {
        for &b in b".~tmp" {
            out.push(u16::from(b));
        }
    } else {
        let fname_start = out
            .iter()
            .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
            .map_or(0, |idx| idx + 1);
        if fname_start < out.len() {
            out[fname_start] = u16::from(b'~');
        }
        if let Some(rel_dot) = out[fname_start..].iter().rposition(|&c| c == b'.' as u16) {
            out.truncate(fname_start + rel_dot);
        }
        for &b in b".tmp" {
            out.push(u16::from(b));
        }
    }

    if out.len() >= cap {
        return write_wide_bounded(dst, cap, &out);
    }

    const EXTENDED_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    if out.len() >= 259 && !out.starts_with(&EXTENDED_PREFIX) {
        let mut prefixed = Vec::with_capacity(out.len() + EXTENDED_PREFIX.len());
        prefixed.extend_from_slice(&EXTENDED_PREFIX);
        prefixed.extend_from_slice(&out);
        out = prefixed;
    }

    write_wide_bounded(dst, cap, &out)
}

// ---------------------------------------------------------------------------
// #101 SHManagedCreateFile & #100 SHManagedCreateStreamOnFile
// ---------------------------------------------------------------------------

#[repr(C)]
struct ManagedFileHandle {
    vtbl_inspectable: *const usize,
    vtbl_file_handle: *const usize,
    vtbl_closable: *const usize,
}

// A placeholder provider can retain IFileHandle past the update callback.
// Expose only the three interface pointers, never mutable handle ownership.
struct ManagedState {
    handle: AtomicUsize,
    mutex: usize,
    closed: AtomicBool,
}

fn managed_files() -> &'static crate::com::private::PrivateComTable<ManagedState, 3> {
    static FILES: OnceLock<crate::com::private::PrivateComTable<ManagedState, 3>> = OnceLock::new();
    FILES.get_or_init(|| crate::com::private::PrivateComTable::new(4096))
}

impl Drop for ManagedState {
    fn drop(&mut self) {
        let h = self
            .handle
            .swap(INVALID_HANDLE_VALUE as usize, Ordering::AcqRel) as HANDLE;
        if h != INVALID_HANDLE_VALUE && !h.is_null() {
            unsafe { CloseHandle(h) };
        }
        unsafe { CloseHandle(self.mutex as HANDLE) };
    }
}

static MFH_INSPECTABLE_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static MFH_FILE_HANDLE_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static MFH_CLOSABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe fn mfh_from_file_handle(p: Object) -> *mut ManagedFileHandle {
    p.cast::<u8>()
        .wrapping_sub(std::mem::offset_of!(ManagedFileHandle, vtbl_file_handle))
        .cast()
}

unsafe fn mfh_from_closable(p: Object) -> *mut ManagedFileHandle {
    p.cast::<u8>()
        .wrapping_sub(std::mem::offset_of!(ManagedFileHandle, vtbl_closable))
        .cast()
}

unsafe extern "win64" fn mfh_qi(
    this: *mut ManagedFileHandle,
    riid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if !managed_output(out as usize, size_of::<Object>()) {
        return E_POINTER;
    }
    if this.is_null() || !accessible(riid, 1, false) {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    let iid = riid.read_unaligned();
    out.write_unaligned(null_mut());
    let index = if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject {
        0
    } else if iid == IID_IFILE_HANDLE {
        1
    } else if iid == IID_IClosable {
        2
    } else {
        return E_NOINTERFACE;
    };
    if mfh_add_ref(this) == 0 {
        return E_POINTER;
    }
    out.write_unaligned(this.cast::<usize>().add(index).cast());
    S_OK
}

unsafe extern "win64" fn mfh_add_ref(this: *mut ManagedFileHandle) -> u32 {
    managed_files().add_ref(this.cast())
}

unsafe extern "win64" fn mfh_release(this: *mut ManagedFileHandle) -> u32 {
    managed_files().release(this.cast()).0
}

unsafe extern "win64" fn mfh_get_iids(
    _this: *mut ManagedFileHandle,
    count: *mut u32,
    out: *mut *mut Guid,
) -> HRESULT {
    write_inspectable_iids(&[IID_IFILE_HANDLE, IID_IClosable], count, out)
}

unsafe extern "win64" fn mfh_get_rcn(_this: *mut ManagedFileHandle, out: *mut usize) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match rust_to_hstring("Windows.Foundation.IClosable") {
        Ok(hs) => {
            out.write_unaligned(hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mfh_get_trust(_this: *mut ManagedFileHandle, out: *mut i32) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn mfh_fh_qi(p: Object, riid: *const Guid, out: *mut Object) -> HRESULT {
    if p.is_null() {
        if accessible(out, 1, true) {
            out.write_unaligned(null_mut());
        }
        return E_POINTER;
    }
    mfh_qi(mfh_from_file_handle(p), riid, out)
}

unsafe extern "win64" fn mfh_fh_add_ref(p: Object) -> u32 {
    mfh_add_ref(mfh_from_file_handle(p))
}

unsafe extern "win64" fn mfh_fh_release(p: Object) -> u32 {
    mfh_release(mfh_from_file_handle(p))
}

pub(super) struct ProviderFile(pub(super) Object, Arc<ManagedState>);

impl ProviderFile {
    pub(super) unsafe fn new(handle: HANDLE) -> Result<Self, HRESULT> {
        let (face, state) = allocate_managed_file(handle)?;
        Ok(Self(face, state))
    }

    pub(super) unsafe fn intact(&self) -> bool {
        managed_files()
            .pin(mfh_from_file_handle(self.0).cast())
            .is_some_and(|s| Arc::ptr_eq(&s, &self.1))
    }
}

impl Drop for ProviderFile {
    fn drop(&mut self) {
        // Release only the borrowed call's reference. A provider may retain
        // the interface or have a pending lock on another thread.
        unsafe { managed_files().release_pinned(mfh_from_file_handle(self.0).cast(), &self.1) };
    }
}

fn managed_output(addr: usize, len: usize) -> bool {
    !managed_files().overlaps_any(addr, len)
        && accessible(addr as *mut u8, len, true)
}

unsafe extern "win64" fn mfh_lock(p: Object, out_handle: *mut HANDLE) -> HRESULT {
    let Some(output) = crate::heap::OutputSpan::capture(
        out_handle as usize, size_of::<HANDLE>(), managed_output,
    ) else {
        return E_POINTER;
    };
    out_handle.write_unaligned(INVALID_HANDLE_VALUE);
    if p.is_null() {
        return E_POINTER;
    }
    let Some(this) = managed_files().pin(mfh_from_file_handle(p).cast()) else { return E_POINTER };
    let wait = WaitForSingleObject(this.mutex as HANDLE, u32::MAX);
    if wait != 0 && wait != 0x80 {
        return win32_error(crate::teb::last_error());
    }
    if this.closed.load(Ordering::Acquire) {
        ReleaseMutex(this.mutex as HANDLE);
        return RO_E_CLOSED;
    }
    let h = this.handle.load(Ordering::Acquire) as HANDLE;
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        ReleaseMutex(this.mutex as HANDLE);
        return E_ACCESSDENIED;
    }
    if !output.publish(None, || out_handle.write_unaligned(h)) {
        ReleaseMutex(this.mutex as HANDLE);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn mfh_unlock(p: Object) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(this) = managed_files().pin(mfh_from_file_handle(p).cast()) else { return E_POINTER };
    if this.closed.load(Ordering::Acquire) {
        return RO_E_CLOSED;
    }
    if ReleaseMutex(this.mutex as HANDLE) == FALSE {
        return win32_error(crate::teb::last_error());
    }
    S_OK
}

unsafe extern "win64" fn mfh_duplicate(p: Object, out: *mut Object) -> HRESULT {
    let Some(output) = crate::heap::OutputSpan::capture(
        out as usize, size_of::<Object>(), managed_output,
    ) else {
        return E_POINTER;
    };
    out.write_unaligned(null_mut());
    if p.is_null() {
        return E_POINTER;
    }
    let Some(this) = managed_files().pin(mfh_from_file_handle(p).cast()) else { return E_POINTER };
    let wait = WaitForSingleObject(this.mutex as HANDLE, u32::MAX);
    if wait != 0 && wait != 0x80 {
        return win32_error(crate::teb::last_error());
    }
    let res = if this.closed.load(Ordering::Acquire) {
        Err(RO_E_CLOSED)
    } else {
        let h = this.handle.load(Ordering::Acquire) as HANDLE;
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            Err(E_ACCESSDENIED)
        } else {
            let mut dup: HANDLE = INVALID_HANDLE_VALUE;
            let proc = GetCurrentProcess();
            if DuplicateHandle(proc, h, proc, &mut dup, 0, FALSE, DUPLICATE_SAME_ACCESS) == FALSE {
                Err(win32_error(crate::teb::last_error()))
            } else {
                Ok(dup)
            }
        }
    };
    ReleaseMutex(this.mutex as HANDLE);
    match res {
        Ok(dup) => match wrap_managed_file_handle(dup) {
            Ok(obj) if output.publish(None, || out.write_unaligned(obj)) => S_OK,
            Ok(obj) => {
                mfh_fh_release(obj);
                E_POINTER
            }
            Err(hr) => {
                CloseHandle(dup);
                hr
            }
        },
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mfh_cl_qi(p: Object, riid: *const Guid, out: *mut Object) -> HRESULT {
    if p.is_null() {
        if accessible(out, 1, true) {
            out.write_unaligned(null_mut());
        }
        return E_POINTER;
    }
    mfh_qi(mfh_from_closable(p), riid, out)
}

unsafe extern "win64" fn mfh_cl_add_ref(p: Object) -> u32 {
    mfh_add_ref(mfh_from_closable(p))
}

unsafe extern "win64" fn mfh_cl_release(p: Object) -> u32 {
    mfh_release(mfh_from_closable(p))
}

unsafe extern "win64" fn mfh_cl_get_iids(
    p: Object,
    count: *mut u32,
    out: *mut *mut Guid,
) -> HRESULT {
    mfh_get_iids(mfh_from_closable(p), count, out)
}

unsafe extern "win64" fn mfh_cl_get_rcn(p: Object, out: *mut usize) -> HRESULT {
    mfh_get_rcn(mfh_from_closable(p), out)
}

unsafe extern "win64" fn mfh_cl_get_trust(p: Object, out: *mut i32) -> HRESULT {
    mfh_get_trust(mfh_from_closable(p), out)
}

unsafe extern "win64" fn mfh_close(p: Object) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(this) = managed_files().pin(mfh_from_closable(p).cast()) else { return E_POINTER };
    let wait = WaitForSingleObject(this.mutex as HANDLE, u32::MAX);
    if wait != 0 && wait != 0x80 {
        return win32_error(crate::teb::last_error());
    }
    this.closed.store(true, Ordering::Release);
    let h = this
        .handle
        .swap(INVALID_HANDLE_VALUE as usize, Ordering::AcqRel) as HANDLE;
    if h != INVALID_HANDLE_VALUE && !h.is_null() {
        CloseHandle(h);
    }
    ReleaseMutex(this.mutex as HANDLE);
    S_OK
}

fn mfh_inspectable_vtable() -> *const usize {
    register_vtable_once(&MFH_INSPECTABLE_VTBL, || {
        [
            mfh_qi as *const () as usize,
            mfh_add_ref as *const () as usize,
            mfh_release as *const () as usize,
            mfh_get_iids as *const () as usize,
            mfh_get_rcn as *const () as usize,
            mfh_get_trust as *const () as usize,
        ]
    })
}

fn mfh_file_handle_vtable() -> *const usize {
    register_vtable_once(&MFH_FILE_HANDLE_VTBL, || {
        [
            mfh_fh_qi as *const () as usize,
            mfh_fh_add_ref as *const () as usize,
            mfh_fh_release as *const () as usize,
            mfh_lock as *const () as usize,
            mfh_unlock as *const () as usize,
            mfh_duplicate as *const () as usize,
        ]
    })
}

fn mfh_closable_vtable() -> *const usize {
    register_vtable_once(&MFH_CLOSABLE_VTBL, || {
        [
            mfh_cl_qi as *const () as usize,
            mfh_cl_add_ref as *const () as usize,
            mfh_cl_release as *const () as usize,
            mfh_cl_get_iids as *const () as usize,
            mfh_cl_get_rcn as *const () as usize,
            mfh_cl_get_trust as *const () as usize,
            mfh_close as *const () as usize,
        ]
    })
}

/// Takes ownership only on success. Returns the IFileHandle face.
unsafe fn wrap_managed_file_handle(handle: HANDLE) -> Result<Object, HRESULT> {
    allocate_managed_file(handle).map(|(face, _)| face)
}

unsafe fn allocate_managed_file(handle: HANDLE) -> Result<(Object, Arc<ManagedState>), HRESULT> {
    let mutex = CreateMutexW(null_mut(), FALSE, null());
    if mutex.is_null() {
        return Err(win32_error(crate::teb::last_error()));
    }
    let state = Arc::new(ManagedState {
        handle: AtomicUsize::new(INVALID_HANDLE_VALUE as usize),
        mutex: mutex as usize,
        closed: AtomicBool::new(false),
    });
    let base = managed_files().alloc_interfaces(
        [mfh_inspectable_vtable(), mfh_file_handle_vtable(), mfh_closable_vtable()],
        Arc::clone(&state),
    )?;
    state.handle.store(handle as usize, Ordering::Release);
    Ok((base.cast::<usize>().add(1).cast(), state))
}

/// `shcore.dll!#101` (`SHManagedCreateFile`).
/// Opens a Win32 file handle and wraps it in a managed `IFileHandle`
/// (`5e0ebc87-bece-4f2a-8d36-3673758f6c55`) + `IClosable` COM object.
pub(super) unsafe extern "win64" fn SHManagedCreateFile(
    path: *const u16,
    desired_access: u32,
    share_mode: u32,
    creation_disposition: u32,
    flags_and_attributes: u32,
    managed_flags: u32,
    out: *mut Object,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if (managed_flags & 0x11) == 0x10 {
        return E_INVALIDARG;
    }
    let Some(mut units) = read_checked_wide_z(path, MAX_PATH_UNITS) else {
        return E_INVALIDARG;
    };
    if units.is_empty() {
        return E_INVALIDARG;
    }
    units.push(0);
    let effective_share = if managed_flags & 0x80 != 0 {
        share_mode & !0x4
    } else {
        share_mode
    };
    let effective_disp = creation_disposition & 0x7fff_ffff;
    let handle = CreateFileW(
        units.as_ptr(),
        desired_access,
        effective_share,
        null_mut(),
        effective_disp,
        flags_and_attributes,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return win32_error(crate::teb::last_error());
    }
    match wrap_managed_file_handle(handle) {
        Ok(obj) => {
            out.write_unaligned(obj);
            S_OK
        }
        Err(hr) => {
            CloseHandle(handle);
            hr
        }
    }
}

/// `shcore.dll!#100` (`SHManagedCreateStreamOnFile`).
/// Validates managed file stream flags and delegates to SHCore's existing
/// `SHCreateStreamOnFileEx` file stream machinery.
pub(super) unsafe extern "win64" fn SHManagedCreateStreamOnFile(
    path: *const u16,
    mode: u32,
    attributes: u32,
    create: BOOL,
    template: Object,
    managed_flags: u32,
    out: *mut Object,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !template.is_null() {
        return E_INVALIDARG;
    }
    if (managed_flags & 0x11) == 0x10 {
        return E_INVALIDARG;
    }
    if (managed_flags & 0x1) != 0 && (mode & 0x70) == STGM_SHARE_EXCLUSIVE {
        return E_INVALIDARG;
    }
    if (mode & STGM_TRANSACTED) != 0 && (mode & 0x3) == STGM_READ {
        return E_INVALIDARG;
    }
    let Some(mut units) = read_checked_wide_z(path, MAX_PATH_UNITS) else {
        return E_INVALIDARG;
    };
    units.push(0);
    super::SHCreateStreamOnFileEx(units.as_ptr(), mode, attributes, create, null_mut(), out)
}

// ---------------------------------------------------------------------------
// #115 CreateRandomAccessStreamOnFileWithOptions
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CreateRasOptions {
    access_mode: u32,
    open_options: u32,
    open_flags: u32,
    _reserved0: u32,
    content_type: *const u16,
    share_mode: u32,
    _reserved1: u32,
    user_token: HANDLE,
}
const _: () = assert!(std::mem::size_of::<CreateRasOptions>() == 0x28);

/// `shcore.dll!#115` (`CreateRandomAccessStreamOnFileWithOptions`).
/// Opens a file with the supplied options structure and wraps it using SHCore's
/// existing `IRandomAccessStream` file/stream adapters.
pub(super) unsafe extern "win64" fn CreateRandomAccessStreamOnFileWithOptions(
    path: *const u16,
    options: *const CreateRasOptions,
    riid: *const Guid,
    ppv: *mut Object,
) -> HRESULT {
    if !accessible(ppv, 1, true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if !accessible(options, 1, false) || !accessible(riid, 1, false) {
        return E_POINTER;
    }
    let Some(mut units) = read_checked_wide_z(path, MAX_PATH_UNITS) else {
        return E_POINTER;
    };
    if !is_qualified_path(&units) {
        return E_INVALIDARG;
    }
    let opts = options.read_unaligned();
    if !opts.content_type.is_null() && read_checked_wide_z(opts.content_type, MAX_PATH_UNITS).is_none()
    {
        return E_POINTER;
    }
    if opts.access_mode > 1
        || opts.open_options > 2
        || opts.share_mode > 2
        || opts.user_token == INVALID_HANDLE_VALUE
    {
        return E_INVALIDARG;
    }
    let disp = (opts.open_flags >> 8) & 0xff;
    if !matches!(disp, 0 | 1 | 2 | 3 | 4) {
        return E_INVALIDARG;
    }
    units.push(0);

    let share_sel = if opts.share_mode != 0 {
        opts.share_mode
    } else {
        opts.open_options
    };
    if matches!(disp, 0 | 3) && share_sel <= 1 {
        return super::CreateRandomAccessStreamOnFile(units.as_ptr(), opts.access_mode, riid, ppv);
    }

    let access = if opts.access_mode == 0 {
        STGM_READ
    } else {
        STGM_READWRITE
    };
    let share = match share_sel {
        2 => STGM_SHARE_DENY_NONE,
        _ => STGM_SHARE_DENY_WRITE,
    };
    let (create_mode, create_flag) = match disp {
        0 | 3 => (0, FALSE),
        1 => (0, TRUE),
        2 => (STGM_CREATE, FALSE),
        4 => {
            let exists = GetFileAttributesW(units.as_ptr()) != INVALID_FILE_ATTRIBUTES;
            (0, if exists { FALSE } else { TRUE })
        }
        _ => return E_INVALIDARG,
    };

    let mut file_stream: Object = null_mut();
    let hr = super::SHCreateStreamOnFileEx(
        units.as_ptr(),
        access | share | create_mode,
        FILE_ATTRIBUTE_NORMAL,
        create_flag,
        null_mut(),
        &mut file_stream,
    );
    if hr < 0 {
        return hr;
    }
    let hr = super::CreateRandomAccessStreamOverStream(file_stream, 0, riid, ppv);
    com_call_release(file_stream);
    hr
}

// ---------------------------------------------------------------------------
// #116 RandomAccessStreamCopyAsync
// ---------------------------------------------------------------------------

unsafe fn completed_result<T: Default>(op: Object, with_progress: bool) -> Result<T, HRESULT> {
    let op = ComPtr::from_raw(op).ok_or(E_UNEXPECTED)?;
    let info = op.query_interface(&IID_IAsyncInfo)?;
    let mut status = 0i32;
    let hr = com_call_slot_raw(info.as_ptr(), 7, &[std::ptr::addr_of_mut!(status) as u64])
        .map_or(E_NOINTERFACE, |r| r as HRESULT);
    if hr < 0 {
        return Err(hr);
    }
    match status {
        0 => {
            let _ = com_call_slot_raw(info.as_ptr(), 9, &[]);
            Err(E_PENDING)
        }
        1 => {
            let mut value = T::default();
            let slot = if with_progress { 10 } else { 8 };
            let hr = com_call_slot_raw(
                op.as_ptr(),
                slot,
                &[std::ptr::addr_of_mut!(value) as u64],
            )
            .map_or(E_NOINTERFACE, |r| r as HRESULT);
            if hr < 0 {
                Err(hr)
            } else {
                Ok(value)
            }
        }
        2 => Err(0x8007_04c7u32 as i32),
        3 => {
            let mut code = E_FAIL;
            let _ = com_call_slot_raw(info.as_ptr(), 8, &[std::ptr::addr_of_mut!(code) as u64]);
            Err(if code < 0 { code } else { E_FAIL })
        }
        _ => Err(E_UNEXPECTED),
    }
}

unsafe fn copy_async_streams(
    input: Object,
    output: Object,
    bytes_to_copy: u64,
    flags: u32,
) -> Result<u64, HRESULT> {
    let mut total = 0u64;
    let mut scratch = vec![0u8; COPY_CHUNK_BYTES];
    while total < bytes_to_copy {
        let want = (bytes_to_copy - total).min(scratch.len() as u64) as u32;
        if want == 0 {
            break;
        }
        let read_buf = ComPtr::from_raw(create_buffer(want, &[])?).ok_or(E_UNEXPECTED)?;
        let mut read_op: Object = null_mut();
        let hr = com_call_slot_raw(
            input,
            6,
            &[
                read_buf.as_usize() as u64,
                want as u64,
                0,
                std::ptr::addr_of_mut!(read_op) as u64,
            ],
        )
        .map_or(E_NOINTERFACE, |r| r as HRESULT);
        if hr < 0 {
            return Err(hr);
        }
        let filled =
            ComPtr::from_raw(completed_result::<Object>(read_op, true)?).ok_or(E_UNEXPECTED)?;
        let mut got = 0u32;
        let hr = com_call_slot_raw(filled.as_ptr(), 7, &[std::ptr::addr_of_mut!(got) as u64])
            .map_or(E_NOINTERFACE, |r| r as HRESULT);
        if hr < 0 {
            return Err(hr);
        }
        if got > want {
            return Err(STG_E_READFAULT);
        }
        if got == 0 {
            break;
        }
        let bba = filled.query_interface(&IID_IBufferByteAccess)?;
        let mut ptr: *mut u8 = null_mut();
        let hr = com_call_slot_raw(bba.as_ptr(), 3, &[std::ptr::addr_of_mut!(ptr) as u64])
            .map_or(E_NOINTERFACE, |r| r as HRESULT);
        if hr < 0 {
            return Err(hr);
        }
        if ptr.is_null() || read_guest_io_bytes(ptr, &mut scratch[..got as usize]).is_err() {
            return Err(STG_E_READFAULT);
        }
        drop(bba);
        drop(filled);

        let mut sent = 0u32;
        while sent < got {
            let chunk = &scratch[sent as usize..got as usize];
            let write_buf =
                ComPtr::from_raw(create_buffer(chunk.len() as u32, chunk)?).ok_or(E_UNEXPECTED)?;
            let mut write_op: Object = null_mut();
            let hr = com_call_slot_raw(
                output,
                6,
                &[
                    write_buf.as_usize() as u64,
                    std::ptr::addr_of_mut!(write_op) as u64,
                ],
            )
            .map_or(E_NOINTERFACE, |r| r as HRESULT);
            if hr < 0 {
                return Err(hr);
            }
            let n: u32 = completed_result(write_op, true)?;
            if n == 0 || n > chunk.len() as u32 {
                return Err(STG_E_WRITEFAULT);
            }
            sent += n;
        }
        total = total.checked_add(u64::from(got)).ok_or(STG_E_MEDIUMFULL)?;
        if got < want {
            break;
        }
    }

    if flags & 0x1 != 0 {
        let mut flush_op: Object = null_mut();
        let hr = com_call_slot_raw(output, 7, &[std::ptr::addr_of_mut!(flush_op) as u64])
            .map_or(E_NOINTERFACE, |r| r as HRESULT);
        if hr < 0 {
            return Err(hr);
        }
        let flushed: u8 = completed_result(flush_op, false)?;
        if flushed == 0 {
            return Err(STG_E_WRITEFAULT);
        }
    }
    if flags & 0x2 != 0 {
        let mut closable_raw: Object = null_mut();
        if com_call_qi(output, &IID_IClosable, &mut closable_raw) >= 0 && !closable_raw.is_null() {
            let closable = ComPtr::from_raw(closable_raw).unwrap();
            let hr = com_call_slot_raw(closable.as_ptr(), 6, &[])
                .map_or(E_NOINTERFACE, |r| r as HRESULT);
            if hr < 0 {
                return Err(hr);
            }
        }
    }
    Ok(total)
}

/// `shcore.dll!#116` (`RandomAccessStreamCopyAsync`).
/// Queries `source` for `IInputStream` and `dest` for `IOutputStream`, copies
/// up to `bytes_to_copy` bytes (`flags & 1` flushes `dest`, `flags & 2` closes
/// `dest`), and returns the completed `IAsyncOperationWithProgress<UINT64, UINT64>`
/// queried for `riid`.
pub(super) unsafe extern "win64" fn RandomAccessStreamCopyAsync(
    source: Object,
    dest: Object,
    bytes_to_copy: u64,
    flags: u32,
    riid: *const Guid,
    ppv: *mut Object,
) -> HRESULT {
    if !accessible(ppv, 1, true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if !accessible(riid, 1, false) || !readable_com(source, 3) || !readable_com(dest, 3) {
        return E_POINTER;
    }
    let mut input_raw: Object = null_mut();
    let hr = com_call_qi(source, &IID_IInputStream, &mut input_raw);
    if hr < 0 {
        return hr;
    }
    let Some(input) = ComPtr::from_raw(input_raw) else {
        return E_NOINTERFACE;
    };
    let mut output_raw: Object = null_mut();
    let hr = com_call_qi(dest, &IID_IOutputStream, &mut output_raw);
    if hr < 0 {
        return hr;
    }
    let Some(output) = ComPtr::from_raw(output_raw) else {
        return E_NOINTERFACE;
    };
    if !readable_com(input.as_ptr(), 7) || !readable_com(output.as_ptr(), 8) {
        return E_INVALIDARG;
    }

    let (copy_hr, copied) = match copy_async_streams(input.as_ptr(), output.as_ptr(), bytes_to_copy, flags) {
        Ok(n) => (S_OK, n),
        Err(err_hr) => (err_hr, 0),
    };
    let op = create_completed_async_op(
        IID_IAsyncOperationWithProgress_UINT64_UINT64,
        true,
        copy_hr,
        AsyncResultVal::U64(copied),
    );
    let hr = com_call_qi(op, riid, ppv);
    com_call_release(op);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;
    use crate::kernel32::file::{ReadFile, WriteFile};
    use crate::misc::shlwapi::SHCreateMemStream;
    use crate::misc::windows_storage::IID_IRandomAccessStream;
    use crate::strings::{from_wide, to_wide_z};
    use std::path::PathBuf;

    struct Fixture {
        dir: PathBuf,
        mount: String,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let leaf = format!("shcore-s54-{tag}-{}-{now}", std::process::id());
            let dir = std::env::temp_dir().join(&leaf);
            std::fs::create_dir(&dir).unwrap();
            let mount = format!("S:\\{leaf}");
            crate::path::add_mount(&mount, &dir);
            Self { dir, mount }
        }

        fn guest(&self, name: &str) -> Vec<u16> {
            to_wide_z(&format!("{}\\{name}", self.mount))
        }

        fn host(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    unsafe fn invoke(obj: Object, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(obj, slot, args).expect("missing COM slot") as HRESULT
    }

    #[test]
    fn shared_memory_streams_readonly_and_writable() {
        unsafe {
            let payload = b"shared-mem-54-payload";
            let src = ComPtr::from_raw(SHCreateMemStream(payload.as_ptr(), payload.len() as u32))
                .unwrap();

            // #1 SHCreateReadOnlySharedMemoryStream: negative & positive cases
            let mut ro: Object = null_mut();
            assert_eq!(
                SHCreateReadOnlySharedMemoryStream(src.as_ptr(), 0, &IID_IStream, &mut ro),
                E_OUTOFMEMORY
            );
            assert_eq!(
                SHCreateReadOnlySharedMemoryStream(null_mut(), 4, &IID_IStream, &mut ro),
                E_POINTER
            );
            assert_eq!(
                SHCreateReadOnlySharedMemoryStream(
                    src.as_ptr(),
                    payload.len() as u32,
                    &IID_IStream,
                    &mut ro,
                ),
                S_OK
            );
            assert!(!ro.is_null());

            let mut out = [0u8; 32];
            let mut got = 0u32;
            assert_eq!(
                invoke(
                    ro,
                    3,
                    &[
                        out.as_mut_ptr() as u64,
                        payload.len() as u64,
                        std::ptr::addr_of_mut!(got) as u64,
                    ],
                ),
                S_OK
            );
            assert_eq!(got as usize, payload.len());
            assert_eq!(&out[..payload.len()], payload);

            let mut wrote = 99u32;
            assert_eq!(
                invoke(
                    ro,
                    4,
                    &[b"x".as_ptr() as u64, 1, std::ptr::addr_of_mut!(wrote) as u64],
                ),
                STG_E_ACCESSDENIED
            );
            assert_eq!(wrote, 0);
            assert_eq!(invoke(ro, 6, &[4]), STG_E_ACCESSDENIED);

            let mut st = STATSTG::default();
            assert_eq!(invoke(ro, 12, &[std::ptr::addr_of_mut!(st) as u64, 1]), S_OK);
            assert_eq!(st.ty, STGTY_STREAM);
            assert_eq!(st.cb_size, payload.len() as u64);
            assert_eq!(st.grf_mode, STGM_READ);
            assert_eq!(com_call_release(ro), 0);

            // #111 CreateWritableSharedMemoryStream: capacity, writes, clone sharing
            let mut wr: Object = null_mut();
            assert_eq!(
                CreateWritableSharedMemoryStream(0, &IID_IStream, &mut wr),
                E_INVALIDARG
            );
            assert_eq!(
                CreateWritableSharedMemoryStream(16, &IID_IStream, &mut wr),
                S_OK
            );
            let mut st2 = STATSTG::default();
            assert_eq!(
                invoke(wr, 12, &[std::ptr::addr_of_mut!(st2) as u64, 1]),
                S_OK
            );
            assert_eq!(st2.cb_size, 0);
            assert_eq!(st2.grf_mode, STGM_READWRITE);

            assert_eq!(
                invoke(
                    wr,
                    4,
                    &[b"hello-world".as_ptr() as u64, 11, std::ptr::addr_of_mut!(wrote) as u64],
                ),
                S_OK
            );
            assert_eq!(wrote, 11);
            assert_eq!(
                invoke(
                    wr,
                    4,
                    &[b"123456".as_ptr() as u64, 6, std::ptr::addr_of_mut!(wrote) as u64],
                ),
                STG_E_MEDIUMFULL
            );
            assert_eq!(invoke(wr, 6, &[17]), STG_E_MEDIUMFULL);
            assert_eq!(invoke(wr, 6, &[14]), S_OK);

            let mut cloned: Object = null_mut();
            assert_eq!(invoke(wr, 13, &[std::ptr::addr_of_mut!(cloned) as u64]), S_OK);
            assert_eq!(invoke(cloned, 5, &[0, 0, 0]), S_OK);
            let mut buf = [0u8; 14];
            assert_eq!(
                invoke(
                    cloned,
                    3,
                    &[buf.as_mut_ptr() as u64, 14, std::ptr::addr_of_mut!(got) as u64],
                ),
                S_OK
            );
            assert_eq!(got, 14);
            assert_eq!(&buf[..11], b"hello-world");
            assert_eq!(&buf[11..14], &[0, 0, 0]);
            assert_eq!(com_call_release(cloned), 0);
            assert_eq!(com_call_release(wr), 0);
        }
    }

    #[test]
    fn shared_buffer_stream_reads_and_blocks_writes() {
        unsafe {
            let bytes = b"buffer-backing-data";
            let ibuf = ComPtr::from_raw(create_buffer(bytes.len() as u32, bytes).unwrap()).unwrap();
            let bba = ibuf.query_interface(&IID_IBufferByteAccess).unwrap();

            let mut stm: Object = null_mut();
            assert_eq!(
                SHCreateMemoryStreamOnSharedBuffer(null_mut(), 4, &mut stm),
                E_POINTER
            );
            assert_eq!(
                SHCreateMemoryStreamOnSharedBuffer(bba.as_ptr(), bytes.len() as u32, &mut stm),
                S_OK
            );
            assert!(!stm.is_null());

            // Unaligned output buffer read
            let mut raw = [0xa5u8; 32];
            let dst = raw.as_mut_ptr().add(1);
            let mut got = 0u32;
            assert_eq!(
                invoke(
                    stm,
                    3,
                    &[dst as u64, bytes.len() as u64, std::ptr::addr_of_mut!(got) as u64],
                ),
                S_OK
            );
            assert_eq!(got as usize, bytes.len());
            assert_eq!(&raw[1..1 + bytes.len()], bytes);
            assert_eq!(raw[0], 0xa5);

            assert_eq!(invoke(stm, 4, &[b"z".as_ptr() as u64, 1, 0]), STG_E_ACCESSDENIED);
            assert_eq!(invoke(stm, 6, &[2]), STG_E_ACCESSDENIED);
            let mut st = STATSTG::default();
            assert_eq!(invoke(stm, 12, &[std::ptr::addr_of_mut!(st) as u64, 1]), S_OK);
            assert_eq!(st.ty, STGTY_STREAM);
            assert_eq!(st.cb_size, bytes.len() as u64);
            assert_eq!(st.grf_mode, STGM_READ);

            let mut clone: Object = null_mut();
            assert_eq!(invoke(stm, 13, &[std::ptr::addr_of_mut!(clone) as u64]), S_OK);
            assert_eq!(invoke(clone, 5, &[7, 0, 0]), S_OK);
            let mut tail = [0u8; 7];
            assert_eq!(
                invoke(
                    clone,
                    3,
                    &[tail.as_mut_ptr() as u64, 7, std::ptr::addr_of_mut!(got) as u64],
                ),
                S_OK
            );
            assert_eq!(&tail, b"backing");
            assert_eq!(com_call_release(clone), 0);
            assert_eq!(com_call_release(stm), 0);
        }
    }

    #[test]
    fn temp_stream_name_modes_and_long_paths() {
        unsafe {
            let src = to_wide_z("C:\\dir\\report.docx");
            let mut dst = [0u16; 64];
            assert_eq!(CreateTempStreamName(src.as_ptr(), TRUE, dst.as_mut_ptr(), 0), E_INVALIDARG);
            assert_eq!(
                CreateTempStreamName(src.as_ptr(), TRUE, dst.as_mut_ptr(), 8),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(CreateTempStreamName(src.as_ptr(), TRUE, dst.as_mut_ptr(), 64), S_OK);
            assert_eq!(from_wide(dst.as_ptr()), "C:\\dir\\report.docx.~tmp");

            assert_eq!(CreateTempStreamName(src.as_ptr(), FALSE, dst.as_mut_ptr(), 64), S_OK);
            assert_eq!(from_wide(dst.as_ptr()), "C:\\dir\\~eport.tmp");

            let long_path = format!("C:\\{}\\{}.txt", "a".repeat(250), "file");
            let long_src = to_wide_z(&long_path);
            let mut long_dst = vec![0u16; 320];
            assert_eq!(
                CreateTempStreamName(long_src.as_ptr(), TRUE, long_dst.as_mut_ptr(), 320),
                S_OK
            );
            let rendered = from_wide(long_dst.as_ptr());
            assert!(rendered.starts_with("\\\\?\\C:\\"));
            assert!(rendered.ends_with("file.txt.~tmp"));
        }
    }

    #[test]
    fn runtime_file_reference_is_bound_to_the_original_allocation() {
        unsafe {
            // The guest cannot turn a lock or a duplicate into a header write.
            let file = ProviderFile::new(CreateMutexW(null_mut(), FALSE, null())).unwrap();
            let base = mfh_from_file_handle(file.0);
            assert_eq!(mfh_lock(file.0, base.cast()), E_POINTER);
            assert_eq!(mfh_duplicate(file.0, file.0.cast()), E_POINTER);
            assert!(file.intact());

            let second = ProviderFile::new(CreateMutexW(null_mut(), FALSE, null())).unwrap();
            managed_files().release_pinned(base.cast(), &second.1);
            assert!(file.intact());
            assert!(second.intact());

            // Simulate a provider scribbling over the borrowed interface.
            // Guest methods must reject it; runtime cleanup must still work.
            let state = Arc::downgrade(&file.1);
            file.0.cast::<usize>().write_unaligned(0);
            assert!(!file.intact());
            assert_eq!(mfh_fh_add_ref(file.0), 0);
            drop(file);
            assert!(state.upgrade().is_none());
            assert!(!managed_files().contains(base as usize));
            assert!(second.intact());
        }
    }

    #[test]
    fn managed_file_and_stream_roundtrip() {
        unsafe {
            let f = Fixture::new("managed");
            let path = f.guest("managed.bin");

            let mut fh: Object = null_mut();
            assert_eq!(
                SHManagedCreateFile(
                    path.as_ptr(),
                    0xc000_0000,
                    3,
                    2,
                    FILE_ATTRIBUTE_NORMAL,
                    0x10,
                    &mut fh,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                SHManagedCreateFile(
                    path.as_ptr(),
                    0xc000_0000,
                    3,
                    2,
                    FILE_ATTRIBUTE_NORMAL,
                    0,
                    &mut fh,
                ),
                S_OK
            );
            assert!(!fh.is_null());

            let mut raw_h: HANDLE = INVALID_HANDLE_VALUE;
            assert_eq!(invoke(fh, 3, &[std::ptr::addr_of_mut!(raw_h) as u64]), S_OK);
            assert_ne!(raw_h, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            assert_ne!(
                WriteFile(raw_h, b"managed-io".as_ptr().cast(), 10, &mut written, null_mut()),
                FALSE
            );
            assert_eq!(written, 10);
            assert_eq!(invoke(fh, 4, &[]), S_OK);

            let mut dup_fh: Object = null_mut();
            assert_eq!(invoke(fh, 5, &[std::ptr::addr_of_mut!(dup_fh) as u64]), S_OK);
            assert!(!dup_fh.is_null());

            let mut closable: Object = null_mut();
            assert_eq!(com_call_qi(fh, &IID_IClosable, &mut closable), S_OK);
            assert_eq!(invoke(closable, 6, &[]), S_OK);
            assert_eq!(invoke(fh, 3, &[std::ptr::addr_of_mut!(raw_h) as u64]), RO_E_CLOSED);
            assert_eq!(invoke(fh, 4, &[]), RO_E_CLOSED);
            assert_eq!(com_call_release(closable), 1);
            assert_eq!(com_call_release(fh), 0);

            // Duplicate remains usable after original was closed
            let mut dup_h: HANDLE = INVALID_HANDLE_VALUE;
            assert_eq!(invoke(dup_fh, 3, &[std::ptr::addr_of_mut!(dup_h) as u64]), S_OK);
            let mut back = [0u8; 10];
            let mut got = 0u32;
            assert_ne!(
                crate::kernel32::file::SetFilePointerEx(dup_h, 0, null_mut(), 0),
                FALSE
            );
            assert_ne!(
                ReadFile(dup_h, back.as_mut_ptr().cast(), 10, &mut got, null_mut()),
                FALSE
            );
            assert_eq!(&back[..got as usize], b"managed-io");
            assert_eq!(invoke(dup_fh, 4, &[]), S_OK);
            assert_eq!(com_call_release(dup_fh), 0);

            // #100 SHManagedCreateStreamOnFile
            let mut stm: Object = null_mut();
            assert_eq!(
                SHManagedCreateStreamOnFile(
                    path.as_ptr(),
                    STGM_READ | STGM_SHARE_EXCLUSIVE,
                    0,
                    FALSE,
                    null_mut(),
                    1,
                    &mut stm,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                SHManagedCreateStreamOnFile(
                    path.as_ptr(),
                    STGM_READ | STGM_SHARE_DENY_NONE,
                    0,
                    FALSE,
                    null_mut(),
                    0,
                    &mut stm,
                ),
                S_OK
            );
            let mut read_back = [0u8; 10];
            assert_eq!(
                invoke(
                    stm,
                    3,
                    &[read_back.as_mut_ptr() as u64, 10, std::ptr::addr_of_mut!(got) as u64],
                ),
                S_OK
            );
            assert_eq!(&read_back, b"managed-io");
            assert_eq!(com_call_release(stm), 0);
        }
    }

    #[test]
    fn ras_with_options_and_copy_async() {
        unsafe {
            let f = Fixture::new("ras");
            let src_path = f.guest("src.bin");
            let dst_path = f.guest("dst.bin");
            std::fs::write(f.host("src.bin"), b"0123456789abcdef").unwrap();

            let src_opts = CreateRasOptions {
                access_mode: 0,
                open_options: 1,
                open_flags: 0,
                _reserved0: 0,
                content_type: null(),
                share_mode: 1,
                _reserved1: 0,
                user_token: null_mut(),
            };
            let mut src_ras: Object = null_mut();
            assert_eq!(
                CreateRandomAccessStreamOnFileWithOptions(
                    src_path.as_ptr(),
                    &src_opts,
                    &IID_IRandomAccessStream,
                    &mut src_ras,
                ),
                S_OK
            );

            // CREATE_ALWAYS (2 << 8) + ReadWrite (1) + AllowReadersAndWriters (2)
            let dst_opts = CreateRasOptions {
                access_mode: 1,
                open_options: 2,
                open_flags: 2 << 8,
                _reserved0: 0,
                content_type: null(),
                share_mode: 2,
                _reserved1: 0,
                user_token: null_mut(),
            };
            let mut dst_ras: Object = null_mut();
            assert_eq!(
                CreateRandomAccessStreamOnFileWithOptions(
                    dst_path.as_ptr(),
                    &dst_opts,
                    &IID_IRandomAccessStream,
                    &mut dst_ras,
                ),
                S_OK
            );

            // #116 RandomAccessStreamCopyAsync with byte limit + flush + close (flags = 3)
            let mut op: Object = null_mut();
            assert_eq!(
                RandomAccessStreamCopyAsync(
                    src_ras,
                    dst_ras,
                    10,
                    3,
                    &IID_IAsyncOperationWithProgress_UINT64_UINT64,
                    &mut op,
                ),
                S_OK
            );
            let mut copied = 0u64;
            assert_eq!(invoke(op, 10, &[std::ptr::addr_of_mut!(copied) as u64]), S_OK);
            assert_eq!(copied, 10);
            assert_eq!(com_call_release(op), 0);
            assert_eq!(com_call_release(src_ras), 0);
            assert_eq!(com_call_release(dst_ras), 0);
            assert_eq!(std::fs::read(f.host("dst.bin")).unwrap(), b"0123456789");
        }
    }
}
