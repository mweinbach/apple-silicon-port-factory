// Ported from Wine 11.23 dlls/vccorlib140/ (LGPL-2.1-or-later)
//! `vccorlib140.dll` — Visual C++ Component Extensions (C++/CX) WinRT runtime.
//!
//! Implements:
//! - WinRT apartment init/uninit (`Platform::Details::InitializeData`, `UninitializeData`),
//!   activation (`GetActivationFactoryByPCWSTR`, `__getActivationFactoryByHSTRING`), and `GetIidsFn`
//! - C++/CX heap & exception allocators (`Platform::Details::Heap::Allocate`, `Free`,
//!   `AllocateException`, `FreeException`, `AlignedAllocate*`, `AlignedFree*`, tracking properties)
//! - Weak reference control blocks (`Platform::Details::ControlBlock`, `GetWeakReference`,
//!   `ResolveWeakReference`)
//! - `Platform::Exception`, `Platform::COMException`, all 14 standard WinRT exception subclasses,
//!   `CreateException`/`CreateExceptionWithMessage`, `__abi_WinRTraise*`, and
//!   `__abi_translateCurrentException`
//! - WinRT event source delegate arrays (`EventSourceInitialize`, `EventSourceUninitialize`,
//!   `EventSourceAdd`, `EventSourceRemove`, `EventSourceGetTargetArray*`)
//! - `Platform::Type` (`__abi_make_type_id`, `Equals`, `GetTypeCode`, `ToString`, `FullName`),
//!   `Platform::Object`, `Platform::Details::CreateValue`, `__abi_ObjectToString`,
//!   and primitive `ToString` / `GetHashCode` / `Equals` helpers.

use crate::com::{
    Guid, IID_IAgileObject, IID_IInspectable, IID_IMarshal, IID_IPropertyValue,
    IID_IPropertyValueStatics, IID_IUnknown, com_call_add_ref, com_call_qi, com_call_release,
    com_call_slot_raw, guid, read_guid, register_vtbl_struct, write_null_out,
};
use crate::misc::combase::{
    RoGetActivationFactory, RoGetAgileReference, RoInitialize, RoUninitialize,
    WindowsCreateString, WindowsCreateStringReference, WindowsGetStringRawBuffer,
    WindowsIsStringEmpty, WindowsStringHasEmbeddedNull,
};
use crate::misc::ole32::{CoCreateFreeThreadedMarshaler, CoTaskMemAlloc};
use crate::misc::oleaut32::{SysAllocString, SysAllocStringLen, SysFreeString};
use crate::misc::vcruntime140::{
    __current_exception, _purecall, throw_cxx_exception_with_base,
};
use crate::strings;
use crate::sync::{
    AcquireSRWLockExclusive, AcquireSRWLockShared, ReleaseSRWLockExclusive, ReleaseSRWLockShared,
};
use crate::types::*;
use crate::unwind::ExceptionRecord;
use crate::{Export, Ptr};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

mod geometry;
use geometry::{rect_bottom, rect_right, grid_length, repeat_count};

mod values;
use values::{init_float, init_double};

mod tracking;

mod projection;

mod boxing;

mod attributes;

mod context;

mod module;


pub static ORDINALS: &[(u16, &str)] = &[];

#[inline]
unsafe fn com_call_slot(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
) -> u64 {
    com_call_slot_raw(obj, slot, &[a1, a2, a3, a4, a5, a6, a7]).unwrap_or(E_POINTER as u32 as u64)
}

// ---------------------------------------------------------------------------
// WinRT / COM Constants & IIDs
// ---------------------------------------------------------------------------

const RO_INIT_SINGLETHREADED: u32 = 0;
const RO_INIT_MULTITHREADED: u32 = 1;
const AGILEREFERENCE_DEFAULT: u32 = 0;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_CHANGED_STATE: HRESULT = 0x8000_000Cu32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const RPC_E_DISCONNECTED: HRESULT = 0x8001_0108u32 as i32;
const RO_E_CLOSED: HRESULT = 0x8000_0013u32 as i32;
const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010Eu32 as i32;

const IID_IWeakReference: Guid = guid("00000037-0000-0000-c000-000000000046");
const IID_IWeakReferenceSource: Guid = guid("00000038-0000-0000-c000-000000000046");
const IID_IClosable: Guid = guid("30d5a829-7fa4-4026-83bb-d75bae4ea99e");
const IID_IStringable: Guid = guid("96369f54-8eb6-48f0-abce-c1b211e627c3");
const IID_IPrintable: Guid = guid("de0cbaeb-8065-4a45-96b1-c9d443f9bab3");

const TYPE_FLAG_WINRT: u32 = 0x10;

/// Minimal MSVC x64 `ThrowInfo` header tagged with `TYPE_FLAG_WINRT`.
#[repr(C)]
struct WinRtThrowInfo {
    flags: u32,
    dtor_rva: i32,
    fwd_compat_rva: i32,
    catchable_array_rva: i32,
}

static WINRT_EXCEPTION_THROW_INFO: WinRtThrowInfo = WinRtThrowInfo {
    flags: TYPE_FLAG_WINRT,
    dtor_rva: 0,
    fwd_compat_rva: 0,
    catchable_array_rva: 0,
};

// ---------------------------------------------------------------------------
// 1. Initialization, Activation & IIDs
// ---------------------------------------------------------------------------

unsafe extern "win64" fn initialize_data(init_type: i32) -> HRESULT {
    if init_type == 0 {
        return S_OK;
    }
    let hr = RoInitialize(if init_type == 1 {
        RO_INIT_SINGLETHREADED
    } else {
        RO_INIT_MULTITHREADED
    });
    if hr < 0 { hr } else { S_OK }
}

unsafe extern "win64" fn uninitialize_data(init_type: i32) {
    if init_type != 0 {
        RoUninitialize();
    }
}

unsafe extern "win64" fn get_activation_factory_by_pcwstr(
    name: LPCWSTR,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if name.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let mut len = 0u32;
    while std::ptr::read_unaligned(name.add(len as usize)) != 0 {
        len += 1;
    }
    let mut hdr = [0u8; 24];
    let mut hstr: usize = 0;
    let hr = WindowsCreateStringReference(name, len, hdr.as_mut_ptr(), &mut hstr);
    if hr < 0 {
        return hr;
    }
    RoGetActivationFactory(hstr, iid as *const u8, out)
}

unsafe extern "win64" fn get_activation_factory_by_hstring(
    name: usize,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_INVALIDARG;
    }
    RoGetActivationFactory(name, iid as *const u8, out)
}

unsafe extern "win64" fn get_iids_fn(
    count: u32,
    copied: *mut u32,
    src: *const Guid,
    dest: *mut *mut Guid,
) -> HRESULT {
    if dest.is_null() || copied.is_null() {
        return E_POINTER;
    }
    let byte_len = (count as usize).saturating_mul(std::mem::size_of::<Guid>());
    let buf = CoTaskMemAlloc(byte_len) as *mut Guid;
    if buf.is_null() && byte_len > 0 {
        std::ptr::write_unaligned(copied, 0);
        std::ptr::write_unaligned(dest, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    if byte_len > 0 && !src.is_null() {
        std::ptr::copy_nonoverlapping(src as *const u8, buf as *mut u8, byte_len);
    }
    std::ptr::write_unaligned(copied, count);
    std::ptr::write_unaligned(dest, buf);
    S_OK
}

unsafe extern "win64" fn flush_factory_cache() {}
unsafe extern "win64" fn enable_factory_cache() {}

unsafe extern "win64" fn abi_fail_fast() -> ! {
    crate::ucrt::runtime::abort()
}

// ---------------------------------------------------------------------------
// 2. Heap, Exception Allocation & Tracking Properties
// ---------------------------------------------------------------------------

static HEAP_OBJECT_COUNT: AtomicI32 = AtomicI32::new(0);
static HEAP_ALLOC_ID: AtomicI32 = AtomicI32::new(0);
static HEAP_BREAK_ALLOC_ID: AtomicI32 = AtomicI32::new(0);
static HEAP_BREAK_FREE_ID: AtomicI32 = AtomicI32::new(0);
static HEAP_TRACKING_LEVEL: AtomicI32 = AtomicI32::new(0);

#[repr(C)]
struct ExceptionAllocHeader {
    unknown: usize,
    exception_inner: *mut ExceptionInner,
}
const EXCEPTION_HDR_SIZE: usize = std::mem::size_of::<ExceptionAllocHeader>();
const _: () = assert!(EXCEPTION_HDR_SIZE == 16);

unsafe fn try_allocate(size: usize) -> *mut c_void {
    let p = crate::ucrt::heap::malloc(size.max(1));
    if !p.is_null() {
        tracking::allocated(p, size.max(1));
    }
    p
}

unsafe extern "win64" fn heap_allocate(size: usize) -> *mut c_void {
    let p = try_allocate(size);
    if p.is_null() {
        winrt_raise_out_of_memory_exception();
    }
    p
}

unsafe extern "win64" fn heap_free(addr: *mut c_void) {
    if !addr.is_null() {
        tracking::freed(addr, false);
    }
}

unsafe fn try_allocate_exception(size: usize) -> *mut c_void {
    let Some(total) = EXCEPTION_HDR_SIZE.checked_add(size) else {
        return std::ptr::null_mut();
    };
    let base = try_allocate(total) as *mut u8;
    if base.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_bytes(base, 0, EXCEPTION_HDR_SIZE);
    base.add(EXCEPTION_HDR_SIZE) as *mut c_void
}

unsafe extern "win64" fn heap_allocate_exception(size: usize) -> *mut c_void {
    let p = try_allocate_exception(size);
    if p.is_null() {
        winrt_raise_out_of_memory_exception();
    }
    p
}

unsafe extern "win64" fn heap_free_exception(addr: *mut c_void) {
    if addr.is_null() {
        return;
    }
    let base = (addr as *mut u8).sub(EXCEPTION_HDR_SIZE) as *mut c_void;
    heap_free(base);
}

unsafe extern "win64" fn heap_aligned_allocate2(size: usize, alignment: usize) -> *mut c_void {
    let align = alignment.max(8);
    let p = crate::ucrt::heap::_aligned_malloc(size.max(1), align);
    if p.is_null() {
        winrt_raise_out_of_memory_exception();
    }
    tracking::allocated(p, size.max(1));
    p
}

unsafe extern "win64" fn heap_aligned_allocate3(
    offset: usize,
    size: usize,
    alignment: usize,
) -> *mut c_void {
    let obj = heap_aligned_allocate2(size, alignment);
    let cb = allocate_control_block(obj, false, false);
    std::ptr::write_unaligned((obj as *mut u8).add(offset) as *mut *mut ControlBlock, cb);
    obj
}

unsafe extern "win64" fn heap_aligned_allocate_exception2(
    size: usize,
    alignment: usize,
) -> *mut c_void {
    let align = alignment.max(16);
    let pad = align.max(EXCEPTION_HDR_SIZE);
    let total = pad.saturating_add(size.max(1));
    let raw = crate::ucrt::heap::_aligned_malloc(total, align) as *mut u8;
    if raw.is_null() {
        winrt_raise_out_of_memory_exception();
    }
    tracking::allocated(raw.cast(), total);
    // Store raw base pointer in ExceptionAllocHeader::unknown right before returned data
    let ret = raw.add(pad);
    std::ptr::write_unaligned(ret.sub(EXCEPTION_HDR_SIZE) as *mut usize, raw as usize);
    ret as *mut c_void
}

unsafe extern "win64" fn heap_aligned_allocate_exception3(
    offset: usize,
    size: usize,
    alignment: usize,
) -> *mut c_void {
    let obj = heap_aligned_allocate_exception2(size, alignment);
    let cb = allocate_control_block(obj, false, true);
    std::ptr::write_unaligned((obj as *mut u8).add(offset) as *mut *mut ControlBlock, cb);
    obj
}

unsafe extern "win64" fn heap_aligned_free(addr: *mut c_void) {
    if !addr.is_null() {
        tracking::freed(addr, true);
    }
}

unsafe extern "win64" fn heap_aligned_free_exception(addr: *mut c_void) {
    if addr.is_null() {
        return;
    }
    let raw = std::ptr::read_unaligned((addr as *const u8).sub(EXCEPTION_HDR_SIZE) as *const usize);
    let ptr = if raw != 0 {
        raw as *mut c_void
    } else {
        (addr as *mut u8).sub(EXCEPTION_HDR_SIZE) as *mut c_void
    };
    tracking::freed(ptr, true);
}

unsafe extern "win64" fn heap_get_object_count() -> i32 {
    HEAP_OBJECT_COUNT.load(Ordering::Relaxed)
}
unsafe extern "win64" fn heap_get_current_alloc_id() -> i32 {
    HEAP_ALLOC_ID.load(Ordering::Relaxed)
}
unsafe extern "win64" fn heap_get_break_alloc_id() -> i32 {
    HEAP_BREAK_ALLOC_ID.load(Ordering::Relaxed)
}
unsafe extern "win64" fn heap_set_break_alloc_id(v: i32) {
    HEAP_BREAK_ALLOC_ID.store(v, Ordering::Relaxed);
}
unsafe extern "win64" fn heap_get_break_free_id() -> i32 {
    HEAP_BREAK_FREE_ID.load(Ordering::Relaxed)
}
unsafe extern "win64" fn heap_set_break_free_id(v: i32) {
    HEAP_BREAK_FREE_ID.store(v, Ordering::Relaxed);
}
unsafe extern "win64" fn heap_get_tracking_level() -> i32 {
    HEAP_TRACKING_LEVEL.load(Ordering::Relaxed)
}
unsafe extern "win64" fn heap_set_tracking_level(v: i32) {
    HEAP_TRACKING_LEVEL.store(v, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// 3. ControlBlock (`IWeakReference`) & Weak Reference Allocation
// ---------------------------------------------------------------------------

#[repr(C)]
struct ControlBlockVtbl {
    qi: unsafe extern "win64" fn(*mut ControlBlock, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ControlBlock) -> u32,
    release: unsafe extern "win64" fn(*mut ControlBlock) -> u32,
    resolve: unsafe extern "win64" fn(*mut ControlBlock, *const Guid, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct ControlBlock {
    vtbl: *const ControlBlockVtbl,
    ref_weak: AtomicI32,
    ref_strong: AtomicI32,
    object: AtomicUsize,
    is_inline: u8,
    unknown: u8,
    is_exception: u8,
    _pad: [u8; 5],
}

const _: () = assert!(std::mem::size_of::<ControlBlock>() == 32);

unsafe extern "win64" fn control_block_qi(
    this: *mut ControlBlock,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IWeakReference {
        control_block_add_ref(this);
        std::ptr::write_unaligned(out, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn control_block_add_ref(this: *mut ControlBlock) -> u32 {
    if this.is_null() {
        return 0;
    }
    ((*this).ref_weak.fetch_add(1, Ordering::AcqRel) + 1) as u32
}

unsafe extern "win64" fn control_block_release(this: *mut ControlBlock) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).ref_weak.fetch_sub(1, Ordering::AcqRel);
    let next = prev - 1;
    if next <= 0 {
        heap_free(this as *mut c_void);
        0
    } else {
        next as u32
    }
}

unsafe extern "win64" fn control_block_resolve(
    this: *mut ControlBlock,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    loop {
        let cur = (*this).ref_strong.load(Ordering::Acquire);
        if cur <= 0 {
            return S_OK;
        }
        if (*this)
            .ref_strong
            .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            break;
        }
    }
    let obj = (*this).object.load(Ordering::Acquire) as *mut c_void;
    if obj.is_null() {
        (*this).ref_strong.fetch_sub(1, Ordering::AcqRel);
        return S_OK;
    }
    let hr = com_call_qi(obj, iid, out);
    com_call_release(obj);
    hr
}

static CONTROL_BLOCK_VTBL: ControlBlockVtbl = ControlBlockVtbl {
    qi: control_block_qi,
    add_ref: control_block_add_ref,
    release: control_block_release,
    resolve: control_block_resolve,
};

unsafe fn allocate_control_block(
    object: *mut c_void,
    is_inline: bool,
    is_exception: bool,
) -> *mut ControlBlock {
    register_vtbl_struct(&CONTROL_BLOCK_VTBL);
    let cb = heap_allocate(std::mem::size_of::<ControlBlock>()) as *mut ControlBlock;
    std::ptr::write_unaligned(
        cb,
        ControlBlock {
            vtbl: &CONTROL_BLOCK_VTBL,
            ref_weak: AtomicI32::new(1),
            ref_strong: AtomicI32::new(1),
            object: AtomicUsize::new(object as usize),
            is_inline: u8::from(is_inline),
            unknown: 0,
            is_exception: u8::from(is_exception),
            _pad: [0; 5],
        },
    );
    tracking::attach(cb, object);
    cb
}

unsafe extern "win64" fn control_block_init(
    this: *mut ControlBlock,
    object: *mut c_void,
    is_inline: u8,
    unknown: u8,
    is_exception: u8,
) {
    if this.is_null() {
        return;
    }
    register_vtbl_struct(&CONTROL_BLOCK_VTBL);
    std::ptr::write_unaligned(
        this,
        ControlBlock {
            vtbl: &CONTROL_BLOCK_VTBL,
            ref_weak: AtomicI32::new(1),
            ref_strong: AtomicI32::new(1),
            object: AtomicUsize::new(object as usize),
            is_inline,
            unknown,
            is_exception,
            _pad: [0; 5],
        },
    );
}

unsafe extern "win64" fn heap_allocate_with_weak_ref(offset: isize, size: usize) -> *mut c_void {
    try_allocate_with_weak_ref(offset, size).unwrap_or_else(|| winrt_raise_out_of_memory_exception())
}

unsafe extern "win64" fn heap_allocate_exception_with_weak_ref(
    offset: isize,
    size: usize,
) -> *mut c_void {
    register_vtbl_struct(&CONTROL_BLOCK_VTBL);
    let cb = heap_allocate(std::mem::size_of::<ControlBlock>()) as *mut ControlBlock;
    let excp = try_allocate_exception(size);
    if excp.is_null() {
        heap_free(cb as *mut c_void);
        winrt_raise_out_of_memory_exception();
    }
    std::ptr::write_unaligned(
        cb,
        ControlBlock {
            vtbl: &CONTROL_BLOCK_VTBL,
            ref_weak: AtomicI32::new(1),
            ref_strong: AtomicI32::new(1),
            object: AtomicUsize::new(excp as usize),
            is_inline: 0,
            unknown: 0,
            is_exception: 1,
            _pad: [0; 5],
        },
    );
    let slot = (excp as *mut u8).wrapping_offset(offset) as *mut *mut ControlBlock;
    std::ptr::write_unaligned(slot, cb);
    tracking::attach(cb, excp);
    excp
}

unsafe extern "win64" fn control_block_release_target(this: *mut ControlBlock) {
    if this.is_null() {
        return;
    }
    if (*this).ref_strong.load(Ordering::Acquire) >= 0 {
        return;
    }
    tracking::detach(this);
    if (*this).is_inline != 0 {
        return;
    }
    let obj = (*this).object.swap(0, Ordering::AcqRel);
    if obj != 0 {
        if (*this).is_exception != 0 {
            heap_free_exception(obj as *mut c_void);
        } else {
            heap_free(obj as *mut c_void);
        }
    }
}

unsafe extern "win64" fn get_weak_reference(obj: *mut c_void) -> *mut c_void {
    if obj.is_null() {
        winrt_raise_invalid_argument_exception();
    }
    let mut src: *mut c_void = std::ptr::null_mut();
    let mut hr = com_call_qi(obj, &IID_IWeakReferenceSource, &mut src);
    let mut weak: *mut c_void = std::ptr::null_mut();
    if hr >= 0 && !src.is_null() {
        // IWeakReferenceSource::GetWeakReference is slot 3
        hr = com_call_slot(
            src,
            3,
            (&mut weak as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        com_call_release(src);
    }
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    weak
}

unsafe extern "win64" fn resolve_weak_reference(
    iid: *const Guid,
    weakref: *mut *mut c_void,
) -> *mut c_void {
    if weakref.is_null() {
        return std::ptr::null_mut();
    }
    let wr = std::ptr::read_unaligned(weakref);
    if wr.is_null() {
        return std::ptr::null_mut();
    }
    let mut obj: *mut c_void = std::ptr::null_mut();
    // IWeakReference::Resolve is slot 3
    let hr = com_call_slot(
        wr,
        3,
        iid as u64,
        (&mut obj as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    obj
}

// ---------------------------------------------------------------------------
// 4. Platform::Exception & 14 Standard WinRT Exception Subclasses
// ---------------------------------------------------------------------------

#[repr(C)]
struct ExceptionInner {
    description: *mut u16,
    restricted_desc: *mut u16,
    unknown1: *mut c_void,
    unknown2: *mut c_void,
    hr: HRESULT,
    _pad_hr: u32,
    error_info: *mut c_void,
    exception_type: *const WinRtThrowInfo,
    unknown3: u32,
    _pad_u3: u32,
    set_exception_info: usize,
}

#[repr(C)]
struct IInspectableVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
    release: unsafe extern "win64" fn(*mut c_void) -> u32,
    get_iids: unsafe extern "win64" fn(*mut c_void, *mut u32, *mut *mut Guid) -> HRESULT,
    get_runtime_class_name: unsafe extern "win64" fn(*mut c_void, *mut usize) -> HRESULT,
    get_trust_level: unsafe extern "win64" fn(*mut c_void, *mut i32) -> HRESULT,
}

#[repr(C)]
struct IStringableVtbl {
    base: IInspectableVtbl,
    to_string: unsafe extern "win64" fn(*mut c_void, *mut usize) -> HRESULT,
}

#[repr(C)]
struct IClosableVtbl {
    base: IInspectableVtbl,
    close: unsafe extern "win64" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
pub struct PlatformException {
    inspectable_vtbl: *const IInspectableVtbl,
    printable_vtbl: *const IStringableVtbl,
    equatable_vtbl: *const c_void,
    closable_vtbl: *const IClosableVtbl,
    inner: ExceptionInner,
    control_block: *mut ControlBlock,
    marshal: AtomicUsize,
}

const EXCEPTION_PRINTABLE_OFF: usize = std::mem::offset_of!(PlatformException, printable_vtbl);
const EXCEPTION_CLOSABLE_OFF: usize = std::mem::offset_of!(PlatformException, closable_vtbl);
const EXCEPTION_CB_OFF: usize = std::mem::offset_of!(PlatformException, control_block);

fn exception_class_name_for_hr(hr: HRESULT) -> &'static str {
    match hr {
        E_ACCESSDENIED => "Platform.AccessDeniedException",
        E_CHANGED_STATE => "Platform.ChangedStateException",
        REGDB_E_CLASSNOTREG => "Platform.ClassNotRegisteredException",
        RPC_E_DISCONNECTED => "Platform.DisconnectedException",
        E_FAIL => "Platform.FailureException",
        E_INVALIDARG => "Platform.InvalidArgumentException",
        E_NOINTERFACE => "Platform.InvalidCastException",
        E_NOTIMPL => "Platform.NotImplementedException",
        E_POINTER => "Platform.NullReferenceException",
        RO_E_CLOSED => "Platform.ObjectDisposedException",
        E_ABORT => "Platform.OperationCanceledException",
        E_BOUNDS => "Platform.OutOfBoundsException",
        E_OUTOFMEMORY => "Platform.OutOfMemoryException",
        RPC_E_WRONG_THREAD => "Platform.WrongThreadException",
        _ => "Platform.COMException",
    }
}

unsafe fn hstring_from_str(s: &str) -> Result<usize, HRESULT> {
    if s.is_empty() {
        return Ok(0);
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out = 0usize;
    let hr = WindowsCreateString(units.as_ptr(), units.len() as u32, &mut out);
    if hr < 0 { Err(hr) } else { Ok(out) }
}

unsafe extern "win64" fn exception_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let this = iface as *mut PlatformException;
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject {
        exception_add_ref(iface);
        std::ptr::write_unaligned(out, iface);
        return S_OK;
    }
    if iid == IID_IPrintable || iid == IID_IStringable {
        exception_add_ref(iface);
        std::ptr::write_unaligned(out, (this as *mut u8).add(EXCEPTION_PRINTABLE_OFF) as *mut c_void);
        return S_OK;
    }
    if iid == IID_IClosable {
        exception_add_ref(iface);
        std::ptr::write_unaligned(out, (this as *mut u8).add(EXCEPTION_CLOSABLE_OFF) as *mut c_void);
        return S_OK;
    }
    if iid == IID_IMarshal {
        let cur = (*this).marshal.load(Ordering::Acquire);
        if cur != usize::MAX && cur != 0 {
            return com_call_qi(cur as *mut c_void, riid, out);
        }
        let mut ftm: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateFreeThreadedMarshaler(iface, &mut ftm);
        if hr < 0 {
            return hr;
        }
        if (*this)
            .marshal
            .compare_exchange(usize::MAX, ftm as usize, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            com_call_release(ftm);
        }
        let m = (*this).marshal.load(Ordering::Acquire) as *mut c_void;
        return com_call_qi(m, riid, out);
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn exception_add_ref(iface: *mut c_void) -> u32 {
    let this = iface as *mut PlatformException;
    let cb = (*this).control_block;
    if cb.is_null() {
        return 1;
    }
    ((*cb).ref_strong.fetch_add(1, Ordering::AcqRel) + 1) as u32
}

unsafe extern "win64" fn exception_release(iface: *mut c_void) -> u32 {
    let this = iface as *mut PlatformException;
    let cb = (*this).control_block;
    if cb.is_null() {
        return 0;
    }
    let prev = (*cb).ref_strong.fetch_sub(1, Ordering::AcqRel);
    let next = prev - 1;
    if next <= 0 {
        SysFreeString((*this).inner.description);
        SysFreeString((*this).inner.restricted_desc);
        let m = (*this).marshal.load(Ordering::Acquire);
        if m != usize::MAX && m != 0 {
            com_call_release(m as *mut c_void);
        }
        control_block_release(cb);
        heap_free_exception(this as *mut c_void);
        0
    } else {
        next as u32
    }
}

unsafe extern "win64" fn exception_get_iids(
    _iface: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if !count.is_null() {
        std::ptr::write_unaligned(count, 0);
    }
    write_null_out(iids);
    S_OK
}

unsafe extern "win64" fn exception_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    let this = iface as *mut PlatformException;
    let name = exception_class_name_for_hr((*this).inner.hr);
    match hstring_from_str(name) {
        Ok(h) => {
            std::ptr::write_unaligned(class_name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn exception_get_trust_level(
    _iface: *mut c_void,
    level: *mut i32,
) -> HRESULT {
    if !level.is_null() {
        std::ptr::write_unaligned(level, 0); // BaseTrust
    }
    S_OK
}

unsafe extern "win64" fn exception_printable_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_PRINTABLE_OFF) as *mut c_void;
    exception_qi(base, riid, out)
}

unsafe extern "win64" fn exception_printable_add_ref(iface: *mut c_void) -> u32 {
    let base = (iface as *mut u8).sub(EXCEPTION_PRINTABLE_OFF) as *mut c_void;
    exception_add_ref(base)
}

unsafe extern "win64" fn exception_printable_release(iface: *mut c_void) -> u32 {
    let base = (iface as *mut u8).sub(EXCEPTION_PRINTABLE_OFF) as *mut c_void;
    exception_release(base)
}

unsafe extern "win64" fn exception_printable_get_iids(
    iface: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_PRINTABLE_OFF) as *mut c_void;
    exception_get_iids(base, count, iids)
}

unsafe extern "win64" fn exception_printable_get_name(
    iface: *mut c_void,
    name: *mut usize,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_PRINTABLE_OFF) as *mut c_void;
    exception_get_runtime_class_name(base, name)
}

unsafe extern "win64" fn exception_printable_get_trust(
    iface: *mut c_void,
    level: *mut i32,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_PRINTABLE_OFF) as *mut c_void;
    exception_get_trust_level(base, level)
}

unsafe extern "win64" fn exception_printable_to_string(
    iface: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = (iface as *mut u8).sub(EXCEPTION_PRINTABLE_OFF) as *mut PlatformException;
    let desc = (*this).inner.restricted_desc;
    if !desc.is_null() {
        let mut len = 0u32;
        while std::ptr::read_unaligned(desc.add(len as usize)) != 0 {
            len += 1;
        }
        return WindowsCreateString(desc, len, out);
    }
    let fallback = format!("{} (0x{:08X})", exception_class_name_for_hr((*this).inner.hr), (*this).inner.hr as u32);
    match hstring_from_str(&fallback) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn exception_closable_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_CLOSABLE_OFF) as *mut c_void;
    exception_qi(base, riid, out)
}

unsafe extern "win64" fn exception_closable_add_ref(iface: *mut c_void) -> u32 {
    let base = (iface as *mut u8).sub(EXCEPTION_CLOSABLE_OFF) as *mut c_void;
    exception_add_ref(base)
}

unsafe extern "win64" fn exception_closable_release(iface: *mut c_void) -> u32 {
    let base = (iface as *mut u8).sub(EXCEPTION_CLOSABLE_OFF) as *mut c_void;
    exception_release(base)
}

unsafe extern "win64" fn exception_closable_get_iids(
    iface: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_CLOSABLE_OFF) as *mut c_void;
    exception_get_iids(base, count, iids)
}

unsafe extern "win64" fn exception_closable_get_name(
    iface: *mut c_void,
    name: *mut usize,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_CLOSABLE_OFF) as *mut c_void;
    exception_get_runtime_class_name(base, name)
}

unsafe extern "win64" fn exception_closable_get_trust(
    iface: *mut c_void,
    level: *mut i32,
) -> HRESULT {
    let base = (iface as *mut u8).sub(EXCEPTION_CLOSABLE_OFF) as *mut c_void;
    exception_get_trust_level(base, level)
}

unsafe extern "win64" fn exception_closable_close(_iface: *mut c_void) -> HRESULT {
    S_OK
}

static EXCEPTION_INSPECTABLE_VTBL: IInspectableVtbl = IInspectableVtbl {
    qi: exception_qi,
    add_ref: exception_add_ref,
    release: exception_release,
    get_iids: exception_get_iids,
    get_runtime_class_name: exception_get_runtime_class_name,
    get_trust_level: exception_get_trust_level,
};

static EXCEPTION_PRINTABLE_VTBL: IStringableVtbl = IStringableVtbl {
    base: IInspectableVtbl {
        qi: exception_printable_qi,
        add_ref: exception_printable_add_ref,
        release: exception_printable_release,
        get_iids: exception_printable_get_iids,
        get_runtime_class_name: exception_printable_get_name,
        get_trust_level: exception_printable_get_trust,
    },
    to_string: exception_printable_to_string,
};

static EXCEPTION_CLOSABLE_VTBL: IClosableVtbl = IClosableVtbl {
    base: IInspectableVtbl {
        qi: exception_closable_qi,
        add_ref: exception_closable_add_ref,
        release: exception_closable_release,
        get_iids: exception_closable_get_iids,
        get_runtime_class_name: exception_closable_get_name,
        get_trust_level: exception_closable_get_trust,
    },
    close: exception_closable_close,
};

unsafe extern "win64" fn set_exception_info_cb(inner_ptr: *mut *mut ExceptionInner) {
    if inner_ptr.is_null() {
        return;
    }
    let info = std::ptr::read_unaligned(inner_ptr);
    if info.is_null() {
        return;
    }
    if (*info).description.is_null() {
        let msg = strings::to_wide_z(exception_class_name_for_hr((*info).hr));
        (*info).description = SysAllocString(msg.as_ptr());
    }
    if (*info).restricted_desc.is_null() && !(*info).description.is_null() {
        (*info).restricted_desc = SysAllocString((*info).description);
    }
}

fn ensure_exception_vtbls_registered() {
    register_vtbl_struct(&EXCEPTION_INSPECTABLE_VTBL);
    register_vtbl_struct(&EXCEPTION_PRINTABLE_VTBL);
    register_vtbl_struct(&EXCEPTION_CLOSABLE_VTBL);
    let cb = set_exception_info_cb as *const () as usize;
    crate::register_native_va(cb as u64, cb);
}

unsafe fn exception_ctor_inner(this: *mut PlatformException, hr: HRESULT) -> *mut PlatformException {
    ensure_exception_vtbls_registered();
    (*this).inspectable_vtbl = &EXCEPTION_INSPECTABLE_VTBL;
    (*this).printable_vtbl = &EXCEPTION_PRINTABLE_VTBL;
    (*this).equatable_vtbl = std::ptr::null();
    (*this).closable_vtbl = &EXCEPTION_CLOSABLE_VTBL;
    (*this).inner = ExceptionInner {
        description: std::ptr::null_mut(),
        restricted_desc: std::ptr::null_mut(),
        unknown1: std::ptr::null_mut(),
        unknown2: std::ptr::null_mut(),
        hr,
        _pad_hr: 0,
        error_info: std::ptr::null_mut(),
        exception_type: &WINRT_EXCEPTION_THROW_INFO,
        unknown3: 64,
        _pad_u3: 0,
        set_exception_info: set_exception_info_cb as *const () as usize,
    };
    let hdr = (this as *mut u8).sub(EXCEPTION_HDR_SIZE) as *mut ExceptionAllocHeader;
    std::ptr::write_unaligned(
        std::ptr::addr_of_mut!((*hdr).exception_inner),
        std::ptr::addr_of_mut!((*this).inner),
    );
    (*this).marshal.store(usize::MAX, Ordering::Release);
    this
}

unsafe extern "win64" fn exception_ctor(
    this: *mut PlatformException,
    hr: HRESULT,
) -> *mut PlatformException {
    exception_ctor_inner(this, hr);
    if hr >= 0 {
        winrt_raise_invalid_argument_exception();
    }
    this
}

unsafe extern "win64" fn exception_hstring_ctor(
    this: *mut PlatformException,
    hr: HRESULT,
    msg: usize,
) -> *mut PlatformException {
    exception_ctor(this, hr);
    if WindowsIsStringEmpty(msg) != 0 {
        return this;
    }
    let mut has_null: BOOL = 0;
    let check_hr = WindowsStringHasEmbeddedNull(msg, &mut has_null);
    if check_hr < 0 {
        winrt_raise_com_exception(check_hr);
    }
    if has_null != 0 {
        winrt_raise_invalid_argument_exception();
    }
    let mut len: u32 = 0;
    let buf = WindowsGetStringRawBuffer(msg, &mut len);
    if len > 0 && !buf.is_null() {
        let bstr = SysAllocStringLen(buf, len);
        if bstr.is_null() {
            winrt_raise_out_of_memory_exception();
        }
        (*this).inner.restricted_desc = bstr;
    }
    this
}

unsafe extern "win64" fn exception_get_message(this: *mut PlatformException) -> usize {
    if this.is_null() {
        return 0;
    }
    let mut out = 0usize;
    let printable = (this as *mut u8).add(EXCEPTION_PRINTABLE_OFF) as *mut c_void;
    let hr = exception_printable_to_string(printable, &mut out);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    out
}

unsafe extern "win64" fn exception_to_string(this: *mut PlatformException) -> usize {
    exception_get_message(this)
}

unsafe extern "win64" fn exception_dispose(_this: *mut PlatformException) {}

unsafe extern "win64" fn create_exception_with_message(
    hr: HRESULT,
    msg: usize,
) -> *mut PlatformException {
    let excp = heap_allocate_exception_with_weak_ref(
        EXCEPTION_CB_OFF as isize,
        std::mem::size_of::<PlatformException>(),
    ) as *mut PlatformException;
    exception_hstring_ctor(excp, hr, msg)
}

unsafe extern "win64" fn create_exception(hr: HRESULT) -> *mut PlatformException {
    create_exception_with_message(hr, 0)
}

unsafe extern "win64" fn recreate_exception(hr: HRESULT) -> *mut PlatformException {
    create_exception(hr)
}

unsafe fn throw_winrt_exception(hr: HRESULT) -> ! {
    let mut excp = create_exception(hr);
    throw_cxx_exception_with_base(
        (&mut excp as *mut *mut PlatformException) as *mut c_void,
        (&WINRT_EXCEPTION_THROW_INFO as *const WinRtThrowInfo) as *const u8,
        0,
    );
    crate::ucrt::runtime::abort()
}

macro_rules! define_winrt_exception {
    ($ctor:ident, $hctor:ident, $raise:ident, $hr:expr) => {
        unsafe extern "win64" fn $ctor(this: *mut PlatformException) -> *mut PlatformException {
            exception_ctor(this, $hr)
        }
        unsafe extern "win64" fn $hctor(
            this: *mut PlatformException,
            msg: usize,
        ) -> *mut PlatformException {
            exception_hstring_ctor(this, $hr, msg)
        }
        unsafe extern "win64" fn $raise() -> ! {
            throw_winrt_exception($hr)
        }
    };
}

define_winrt_exception!(access_denied_ctor, access_denied_hstring_ctor, winrt_raise_access_denied_exception, E_ACCESSDENIED);
define_winrt_exception!(changed_state_ctor, changed_state_hstring_ctor, winrt_raise_changed_state_exception, E_CHANGED_STATE);
define_winrt_exception!(class_not_registered_ctor, class_not_registered_hstring_ctor, winrt_raise_class_not_registered_exception, REGDB_E_CLASSNOTREG);
define_winrt_exception!(disconnected_ctor, disconnected_hstring_ctor, winrt_raise_disconnected_exception, RPC_E_DISCONNECTED);
define_winrt_exception!(failure_ctor, failure_hstring_ctor, winrt_raise_failure_exception, E_FAIL);
define_winrt_exception!(invalid_argument_ctor, invalid_argument_hstring_ctor, winrt_raise_invalid_argument_exception, E_INVALIDARG);
define_winrt_exception!(invalid_cast_ctor, invalid_cast_hstring_ctor, winrt_raise_invalid_cast_exception, E_NOINTERFACE);
define_winrt_exception!(not_implemented_ctor, not_implemented_hstring_ctor, winrt_raise_not_implemented_exception, E_NOTIMPL);
define_winrt_exception!(null_reference_ctor, null_reference_hstring_ctor, winrt_raise_null_reference_exception, E_POINTER);
define_winrt_exception!(object_disposed_ctor, object_disposed_hstring_ctor, winrt_raise_object_disposed_exception, RO_E_CLOSED);
define_winrt_exception!(operation_canceled_ctor, operation_canceled_hstring_ctor, winrt_raise_operation_canceled_exception, E_ABORT);
define_winrt_exception!(out_of_bounds_ctor, out_of_bounds_hstring_ctor, winrt_raise_out_of_bounds_exception, E_BOUNDS);
define_winrt_exception!(out_of_memory_ctor, out_of_memory_hstring_ctor, winrt_raise_out_of_memory_exception, E_OUTOFMEMORY);
define_winrt_exception!(wrong_thread_ctor, wrong_thread_hstring_ctor, winrt_raise_wrong_thread_exception, RPC_E_WRONG_THREAD);

unsafe extern "win64" fn winrt_raise_com_exception(hr: HRESULT) -> ! {
    throw_winrt_exception(hr)
}

unsafe extern "win64" fn abi_translate_current_exception(_unknown: u8) -> HRESULT {
    let slot = __current_exception();
    if slot.is_null() {
        return E_FAIL;
    }
    let rec = std::ptr::read_unaligned(slot) as *const ExceptionRecord;
    if rec.is_null() {
        return E_FAIL;
    }
    let obj_ptr_ptr = (*rec).information[1] as *const *const PlatformException;
    let ti = (*rec).information[2] as *const WinRtThrowInfo;
    if obj_ptr_ptr.is_null() || ti.is_null() {
        return E_FAIL;
    }
    if (std::ptr::read_unaligned(ti).flags & TYPE_FLAG_WINRT) == 0 {
        return E_FAIL;
    }
    let excp = std::ptr::read_unaligned(obj_ptr_ptr);
    if excp.is_null() {
        return E_FAIL;
    }
    (*excp).inner.hr
}

// ---------------------------------------------------------------------------
// 5. Platform::Object, Platform::Type & Primitive ToString / Value Boxing
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct AbiTypeDescriptor {
    pub name: LPCWSTR,
    pub type_id: i32,
}

#[repr(C)]
struct PlatformType {
    inspectable_vtbl: *const IInspectableVtbl,
    closable_vtbl: *const IClosableVtbl,
    equatable_vtbl: *const usize,
    printable_vtbl: *const IStringableVtbl,
    desc: *const AbiTypeDescriptor,
    owns_desc: u8,
    block: *mut ControlBlock,
    marshal: usize,
    disposed: u8,
}

const PTYPE_PRINTABLE_OFF: usize = std::mem::offset_of!(PlatformType, printable_vtbl);
const PTYPE_CLOSABLE_OFF: usize = std::mem::offset_of!(PlatformType, closable_vtbl);

unsafe extern "win64" fn platform_type_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let this = iface as *mut PlatformType;
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject {
        platform_type_add_ref(iface);
        std::ptr::write_unaligned(out, iface);
        return S_OK;
    }
    if iid == IID_IPrintable || iid == IID_IStringable {
        platform_type_add_ref(iface);
        std::ptr::write_unaligned(out, (this as *mut u8).add(PTYPE_PRINTABLE_OFF) as *mut c_void);
        return S_OK;
    }
    if iid == IID_IClosable {
        platform_type_add_ref(iface);
        std::ptr::write_unaligned(out, (this as *mut u8).add(PTYPE_CLOSABLE_OFF) as *mut c_void);
        return S_OK;
    }
    if iid == projection::EQUATABLE {
        platform_type_add_ref(iface);
        out.write_unaligned(iface.byte_add(std::mem::offset_of!(PlatformType, equatable_vtbl)));
        return S_OK;
    }
    if iid == IID_IMarshal {
        return projection::query_marshal(iface, riid, out);
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn platform_type_add_ref(iface: *mut c_void) -> u32 {
    projection::add_ref(iface)
}

unsafe extern "win64" fn platform_type_release(iface: *mut c_void) -> u32 {
    projection::release(iface, true)
}

unsafe extern "win64" fn platform_type_get_iids(
    _iface: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if !count.is_null() {
        std::ptr::write_unaligned(count, 0);
    }
    write_null_out(iids);
    S_OK
}

unsafe extern "win64" fn platform_type_get_name(_iface: *mut c_void, name: *mut usize) -> HRESULT {
    if name.is_null() {
        return E_POINTER;
    }
    match hstring_from_str("Platform.Type") {
        Ok(h) => {
            std::ptr::write_unaligned(name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn platform_type_get_trust(_iface: *mut c_void, level: *mut i32) -> HRESULT {
    if !level.is_null() {
        std::ptr::write_unaligned(level, 0);
    }
    S_OK
}

unsafe extern "win64" fn platform_type_printable_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    platform_type_qi((iface as *mut u8).sub(PTYPE_PRINTABLE_OFF) as *mut c_void, riid, out)
}

unsafe extern "win64" fn platform_type_printable_add_ref(iface: *mut c_void) -> u32 {
    platform_type_add_ref((iface as *mut u8).sub(PTYPE_PRINTABLE_OFF) as *mut c_void)
}

unsafe extern "win64" fn platform_type_printable_release(iface: *mut c_void) -> u32 {
    platform_type_release((iface as *mut u8).sub(PTYPE_PRINTABLE_OFF) as *mut c_void)
}

unsafe extern "win64" fn platform_type_printable_get_iids(
    iface: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    platform_type_get_iids((iface as *mut u8).sub(PTYPE_PRINTABLE_OFF) as *mut c_void, c, i)
}

unsafe extern "win64" fn platform_type_printable_get_name(
    iface: *mut c_void,
    n: *mut usize,
) -> HRESULT {
    platform_type_get_name((iface as *mut u8).sub(PTYPE_PRINTABLE_OFF) as *mut c_void, n)
}

unsafe extern "win64" fn platform_type_printable_get_trust(
    iface: *mut c_void,
    l: *mut i32,
) -> HRESULT {
    platform_type_get_trust((iface as *mut u8).sub(PTYPE_PRINTABLE_OFF) as *mut c_void, l)
}

unsafe extern "win64" fn platform_type_printable_to_string(
    iface: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    projection::name(iface.byte_sub(PTYPE_PRINTABLE_OFF).cast(), out)
}

unsafe extern "win64" fn platform_type_closable_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    platform_type_qi((iface as *mut u8).sub(PTYPE_CLOSABLE_OFF) as *mut c_void, riid, out)
}

unsafe extern "win64" fn platform_type_closable_add_ref(iface: *mut c_void) -> u32 {
    platform_type_add_ref((iface as *mut u8).sub(PTYPE_CLOSABLE_OFF) as *mut c_void)
}

unsafe extern "win64" fn platform_type_closable_release(iface: *mut c_void) -> u32 {
    platform_type_release((iface as *mut u8).sub(PTYPE_CLOSABLE_OFF) as *mut c_void)
}

unsafe extern "win64" fn platform_type_closable_get_iids(
    iface: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    platform_type_get_iids((iface as *mut u8).sub(PTYPE_CLOSABLE_OFF) as *mut c_void, c, i)
}

unsafe extern "win64" fn platform_type_closable_get_name(
    iface: *mut c_void,
    n: *mut usize,
) -> HRESULT {
    platform_type_get_name((iface as *mut u8).sub(PTYPE_CLOSABLE_OFF) as *mut c_void, n)
}

unsafe extern "win64" fn platform_type_closable_get_trust(
    iface: *mut c_void,
    l: *mut i32,
) -> HRESULT {
    platform_type_get_trust((iface as *mut u8).sub(PTYPE_CLOSABLE_OFF) as *mut c_void, l)
}

unsafe extern "win64" fn platform_type_closable_close(iface: *mut c_void) -> HRESULT {
    projection::close(iface.byte_sub(PTYPE_CLOSABLE_OFF).cast())
}

static PTYPE_INSPECTABLE_VTBL: IInspectableVtbl = IInspectableVtbl {
    qi: platform_type_qi,
    add_ref: platform_type_add_ref,
    release: platform_type_release,
    get_iids: platform_type_get_iids,
    get_runtime_class_name: platform_type_get_name,
    get_trust_level: platform_type_get_trust,
};

static PTYPE_PRINTABLE_VTBL: IStringableVtbl = IStringableVtbl {
    base: IInspectableVtbl {
        qi: platform_type_printable_qi,
        add_ref: platform_type_printable_add_ref,
        release: platform_type_printable_release,
        get_iids: platform_type_printable_get_iids,
        get_runtime_class_name: platform_type_printable_get_name,
        get_trust_level: platform_type_printable_get_trust,
    },
    to_string: platform_type_printable_to_string,
};

static PTYPE_CLOSABLE_VTBL: IClosableVtbl = IClosableVtbl {
    base: IInspectableVtbl {
        qi: platform_type_closable_qi,
        add_ref: platform_type_closable_add_ref,
        release: platform_type_closable_release,
        get_iids: platform_type_closable_get_iids,
        get_runtime_class_name: platform_type_closable_get_name,
        get_trust_level: platform_type_closable_get_trust,
    },
    close: platform_type_closable_close,
};

unsafe extern "win64" fn platform_object_purecall_qi(
    _i: *mut c_void,
    _r: *const Guid,
    _o: *mut *mut c_void,
) -> HRESULT {
    _purecall()
}
unsafe extern "win64" fn platform_object_purecall_u32(_i: *mut c_void) -> u32 {
    _purecall()
}
unsafe extern "win64" fn platform_object_purecall_iids(
    _i: *mut c_void,
    _c: *mut u32,
    _g: *mut *mut Guid,
) -> HRESULT {
    _purecall()
}
unsafe extern "win64" fn platform_object_purecall_name(_i: *mut c_void, _n: *mut usize) -> HRESULT {
    _purecall()
}
unsafe extern "win64" fn platform_object_purecall_trust(_i: *mut c_void, _l: *mut i32) -> HRESULT {
    _purecall()
}

static PLATFORM_OBJECT_VTBL: IInspectableVtbl = IInspectableVtbl {
    qi: platform_object_purecall_qi,
    add_ref: platform_object_purecall_u32,
    release: platform_object_purecall_u32,
    get_iids: platform_object_purecall_iids,
    get_runtime_class_name: platform_object_purecall_name,
    get_trust_level: platform_object_purecall_trust,
};

unsafe extern "win64" fn platform_object_ctor(this: *mut *const IInspectableVtbl) -> *mut c_void {
    register_vtbl_struct(&PLATFORM_OBJECT_VTBL);
    if !this.is_null() {
        std::ptr::write_unaligned(this, &PLATFORM_OBJECT_VTBL);
    }
    this as *mut c_void
}

unsafe extern "win64" fn platform_object_reference_equals(a: *mut c_void, b: *mut c_void) -> u8 {
    u8::from(a == b)
}

unsafe extern "win64" fn platform_object_equals(this: *mut c_void, other: *mut c_void) -> u8 {
    u8::from(this == other)
}

unsafe extern "win64" fn platform_object_get_hash_code(this: *mut c_void) -> i32 {
    let v = this as usize;
    ((v >> 32) ^ v) as i32
}

unsafe extern "win64" fn abi_make_type_id(desc: *const AbiTypeDescriptor) -> *mut c_void {
    projection::borrowed_type(desc)
}

unsafe extern "win64" fn platform_type_equals_object(
    this: *const PlatformType,
    other: *const PlatformType,
) -> u8 {
    projection::equal(this, other)
}

unsafe extern "win64" fn platform_type_get_type_code(this: *const PlatformType) -> i32 {
    projection::code(this)
}

unsafe extern "win64" fn platform_type_to_string(this: *mut PlatformType) -> usize {
    if this.is_null() {
        return 0;
    }
    let mut out = 0usize;
    let printable = (this as *mut u8).add(PTYPE_PRINTABLE_OFF) as *mut c_void;
    let hr = platform_type_printable_to_string(printable, &mut out);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    out
}

unsafe extern "win64" fn platform_type_get_full_name(this: *mut PlatformType) -> usize {
    platform_type_to_string(this)
}

unsafe extern "win64" fn guid_to_string(this: *const Guid) -> usize {
    let Some(g) = read_guid(this) else {
        return 0;
    };
    let s = format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    );
    match hstring_from_str(&s) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn boolean_to_string(this: *const u8) -> usize {
    let v = !this.is_null() && std::ptr::read_unaligned(this) != 0;
    match hstring_from_str(if v { "true" } else { "false" }) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn char16_to_string(this: *const u16) -> usize {
    let unit = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    let mut out = 0usize;
    let hr = WindowsCreateString(&unit, 1, &mut out);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    out
}

unsafe extern "win64" fn float32_to_string(this: *const f32) -> usize {
    let v = if this.is_null() { 0.0f32 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&format!("{v}")) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn float64_to_string(this: *const f64) -> usize {
    let v = if this.is_null() { 0.0f64 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&format!("{v}")) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn int8_to_string(this: *const i8) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn int16_to_string(this: *const i16) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn int32_to_string(this: *const i32) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn int64_to_string(this: *const i64) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn uint8_to_string(this: *const u8) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn uint16_to_string(this: *const u16) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn uint32_to_string(this: *const u32) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn uint64_to_string(this: *const u64) -> usize {
    let v = if this.is_null() { 0 } else { std::ptr::read_unaligned(this) };
    match hstring_from_str(&v.to_string()) {
        Ok(h) => h,
        Err(hr) => winrt_raise_com_exception(hr),
    }
}

unsafe extern "win64" fn abi_object_to_string(obj: *mut c_void, try_stringable: u8) -> usize {
    if obj.is_null() {
        return 0;
    }
    let mut val = 0usize;
    let mut hr = S_OK;
    if try_stringable != 0 {
        let mut stringable: *mut c_void = std::ptr::null_mut();
        if com_call_qi(obj, &IID_IStringable, &mut stringable) >= 0
            || com_call_qi(obj, &IID_IPrintable, &mut stringable) >= 0
        {
            if !stringable.is_null() {
                // IStringable::ToString is slot 6
                hr = com_call_slot(
                    stringable,
                    6,
                    (&mut val as *mut usize) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                com_call_release(stringable);
                if hr < 0 {
                    winrt_raise_com_exception(hr);
                }
                return val;
            }
        }
    }
    let mut propval: *mut c_void = std::ptr::null_mut();
    if com_call_qi(obj, &IID_IPropertyValue, &mut propval) >= 0 && !propval.is_null() {
        // IPropertyValue::get_Type is slot 6
        let mut ptype: i32 = 0;
        hr = com_call_slot(
            propval,
            6,
            (&mut ptype as *mut i32) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr >= 0 {
            if ptype == 12 {
                // PropertyType_String -> GetString (slot 19)
                hr = com_call_slot(
                    propval,
                    19,
                    (&mut val as *mut usize) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
            } else {
                // Fall back to GetRuntimeClassName (slot 4)
                hr = com_call_slot(
                    propval,
                    4,
                    (&mut val as *mut usize) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
            }
        }
        com_call_release(propval);
    } else {
        let mut insp: *mut c_void = std::ptr::null_mut();
        if com_call_qi(obj, &IID_IInspectable, &mut insp) >= 0 && !insp.is_null() {
            // IInspectable::GetRuntimeClassName is slot 4
            hr = com_call_slot(insp, 4, (&mut val as *mut usize) as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
            com_call_release(insp);
        }
    }
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    val
}

unsafe extern "win64" fn create_value(typecode: i32, val: *const c_void) -> *mut c_void {
    if val.is_null() {
        return std::ptr::null_mut();
    }
    let class_w = strings::to_wide_z("Windows.Foundation.PropertyValue");
    let mut statics: *mut c_void = std::ptr::null_mut();
    let hr = get_activation_factory_by_pcwstr(
        class_w.as_ptr(),
        &IID_IPropertyValueStatics,
        &mut statics,
    );
    if hr < 0 || statics.is_null() {
        winrt_raise_com_exception(if hr < 0 { hr } else { E_FAIL });
    }
    let mut obj: *mut c_void = std::ptr::null_mut();
    // IPropertyValueStatics method slots (after 6 IInspectable slots):
    // 6: CreateEmpty, 7: CreateUInt8, 8: CreateInt16, 9: CreateUInt16, 10: CreateInt32,
    // 11: CreateUInt32, 12: CreateInt64, 13: CreateUInt64, 14: CreateSingle, 15: CreateDouble,
    // 16: CreateChar16, 17: CreateBoolean, 18: CreateString, 19: CreateInspectable, 20: CreateGuid
    let hr = match typecode {
        3 => com_call_slot(statics, 17, std::ptr::read_unaligned(val as *const u8) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        4 => com_call_slot(statics, 16, std::ptr::read_unaligned(val as *const u16) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        6 => com_call_slot(statics, 7, std::ptr::read_unaligned(val as *const u8) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        7 => com_call_slot(statics, 8, std::ptr::read_unaligned(val as *const i16) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        8 => com_call_slot(statics, 9, std::ptr::read_unaligned(val as *const u16) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        9 => com_call_slot(statics, 10, std::ptr::read_unaligned(val as *const i32) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        10 => com_call_slot(statics, 11, std::ptr::read_unaligned(val as *const u32) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        11 => com_call_slot(statics, 12, std::ptr::read_unaligned(val as *const i64) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        12 => com_call_slot(statics, 13, std::ptr::read_unaligned(val as *const u64) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        18 => com_call_slot(statics, 18, std::ptr::read_unaligned(val as *const usize) as u64, (&mut obj as *mut *mut c_void) as u64, 0, 0, 0, 0, 0) as HRESULT,
        _ => S_OK,
    };
    com_call_release(statics);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    obj
}

// ---------------------------------------------------------------------------
// 6. WinRT Event Sources & Delegates (`EventTargetArray`)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn delegate_ctor(this: *mut c_void) -> *mut c_void {
    this
}

#[repr(C)]
struct IWeakReferenceSourceVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
    release: unsafe extern "win64" fn(*mut c_void) -> u32,
    get_weak_reference: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct EventTargetArray {
    inspectable_vtbl: *const IInspectableVtbl,
    weakref_src_vtbl: *const IWeakReferenceSourceVtbl,
    block: *mut ControlBlock,
    marshal: *mut c_void,
    count: u32,
    _pad: u32,
    // Followed by `count` *mut c_void (IAgileReference*) pointers
}

const ETA_WEAKREF_OFF: usize = std::mem::offset_of!(EventTargetArray, weakref_src_vtbl);
const ETA_BLOCK_OFF: usize = std::mem::offset_of!(EventTargetArray, block);
const ETA_HEADER_SIZE: usize = std::mem::size_of::<EventTargetArray>();

#[inline]
unsafe fn eta_delegates_ptr(eta: *mut EventTargetArray) -> *mut *mut c_void {
    (eta as *mut u8).add(ETA_HEADER_SIZE) as *mut *mut c_void
}

unsafe extern "win64" fn eta_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let this = iface as *mut EventTargetArray;
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject {
        eta_add_ref(iface);
        std::ptr::write_unaligned(out, iface);
        return S_OK;
    }
    if iid == IID_IWeakReferenceSource {
        eta_add_ref(iface);
        std::ptr::write_unaligned(out, (this as *mut u8).add(ETA_WEAKREF_OFF) as *mut c_void);
        return S_OK;
    }
    if iid == IID_IMarshal && !(*this).marshal.is_null() {
        return com_call_qi((*this).marshal, riid, out);
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn eta_add_ref(iface: *mut c_void) -> u32 {
    let this = iface as *mut EventTargetArray;
    let cb = (*this).block;
    ((*cb).ref_strong.fetch_add(1, Ordering::AcqRel) + 1) as u32
}

unsafe extern "win64" fn eta_release(iface: *mut c_void) -> u32 {
    let this = iface as *mut EventTargetArray;
    let cb = (*this).block;
    let prev = (*cb).ref_strong.fetch_sub(1, Ordering::AcqRel);
    let next = prev - 1;
    if next <= 0 {
        let count = (*this).count as usize;
        let dels = eta_delegates_ptr(this);
        for i in 0..count {
            let d = std::ptr::read_unaligned(dels.add(i));
            if !d.is_null() {
                com_call_release(d);
            }
        }
        if !(*this).marshal.is_null() {
            com_call_release((*this).marshal);
        }
        (*cb).ref_strong.store(-1, Ordering::Release);
        control_block_release_target(cb);
        control_block_release(cb);
        0
    } else {
        next as u32
    }
}

unsafe extern "win64" fn eta_get_iids(
    _iface: *mut c_void,
    ret_count: *mut u32,
    ret_iids: *mut *mut Guid,
) -> HRESULT {
    if ret_count.is_null() || ret_iids.is_null() {
        return E_POINTER;
    }
    let buf = CoTaskMemAlloc(2 * std::mem::size_of::<Guid>()) as *mut Guid;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(buf, IID_IInspectable);
    std::ptr::write_unaligned(buf.add(1), IID_IWeakReferenceSource);
    std::ptr::write_unaligned(ret_count, 2);
    std::ptr::write_unaligned(ret_iids, buf);
    S_OK
}

unsafe extern "win64" fn eta_get_name(_iface: *mut c_void, name: *mut usize) -> HRESULT {
    if !name.is_null() {
        std::ptr::write_unaligned(name, 0);
    }
    S_OK
}

unsafe extern "win64" fn eta_get_trust(_iface: *mut c_void, level: *mut i32) -> HRESULT {
    if !level.is_null() {
        std::ptr::write_unaligned(level, 0);
    }
    S_OK
}

unsafe extern "win64" fn eta_wrs_qi(
    iface: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    eta_qi((iface as *mut u8).sub(ETA_WEAKREF_OFF) as *mut c_void, riid, out)
}

unsafe extern "win64" fn eta_wrs_add_ref(iface: *mut c_void) -> u32 {
    eta_add_ref((iface as *mut u8).sub(ETA_WEAKREF_OFF) as *mut c_void)
}

unsafe extern "win64" fn eta_wrs_release(iface: *mut c_void) -> u32 {
    eta_release((iface as *mut u8).sub(ETA_WEAKREF_OFF) as *mut c_void)
}

unsafe extern "win64" fn eta_wrs_get_weak_reference(
    iface: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let this = (iface as *mut u8).sub(ETA_WEAKREF_OFF) as *mut EventTargetArray;
    control_block_add_ref((*this).block);
    std::ptr::write_unaligned(out, (*this).block as *mut c_void);
    S_OK
}

static ETA_INSPECTABLE_VTBL: IInspectableVtbl = IInspectableVtbl {
    qi: eta_qi,
    add_ref: eta_add_ref,
    release: eta_release,
    get_iids: eta_get_iids,
    get_runtime_class_name: eta_get_name,
    get_trust_level: eta_get_trust,
};

static ETA_WRS_VTBL: IWeakReferenceSourceVtbl = IWeakReferenceSourceVtbl {
    qi: eta_wrs_qi,
    add_ref: eta_wrs_add_ref,
    release: eta_wrs_release,
    get_weak_reference: eta_wrs_get_weak_reference,
};

unsafe fn try_allocate_with_weak_ref(offset: isize, size: usize) -> Option<*mut c_void> {
    if usize::try_from(offset).ok()?.checked_add(8)? > size {
        return None;
    }
    register_vtbl_struct(&CONTROL_BLOCK_VTBL);
    const INLINE_MAX: usize = 128;
    let (cb, obj) = if size > INLINE_MAX {
        let cb = try_allocate(std::mem::size_of::<ControlBlock>()) as *mut ControlBlock;
        if cb.is_null() {
            return None;
        }
        let obj = try_allocate(size);
        if obj.is_null() {
            heap_free(cb as *mut c_void);
            return None;
        }
        std::ptr::write_unaligned(
            cb,
            ControlBlock {
                vtbl: &CONTROL_BLOCK_VTBL,
                ref_weak: AtomicI32::new(1),
                ref_strong: AtomicI32::new(1),
                object: AtomicUsize::new(obj as usize),
                is_inline: 0,
                unknown: 0,
                is_exception: 0,
                _pad: [0; 5],
            },
        );
        (cb, obj)
    } else {
        let cb = try_allocate(std::mem::size_of::<ControlBlock>() + size) as *mut ControlBlock;
        if cb.is_null() {
            return None;
        }
        let obj = (cb as *mut u8).add(std::mem::size_of::<ControlBlock>()) as *mut c_void;
        std::ptr::write_unaligned(
            cb,
            ControlBlock {
                vtbl: &CONTROL_BLOCK_VTBL,
                ref_weak: AtomicI32::new(1),
                ref_strong: AtomicI32::new(1),
                object: AtomicUsize::new(obj as usize),
                is_inline: 1,
                unknown: 0,
                is_exception: 0,
                _pad: [0; 5],
            },
        );
        (cb, obj)
    };
    let slot = (obj as *mut u8).wrapping_offset(offset) as *mut *mut ControlBlock;
    std::ptr::write_unaligned(slot, cb);
    tracking::attach(cb, obj);
    Some(obj)
}

unsafe fn try_create_event_target_array(count: u32) -> Result<*mut EventTargetArray, HRESULT> {
    register_vtbl_struct(&ETA_INSPECTABLE_VTBL);
    register_vtbl_struct(&ETA_WRS_VTBL);
    let delegates_bytes = (count as usize)
        .checked_mul(std::mem::size_of::<*mut c_void>())
        .ok_or(E_OUTOFMEMORY)?;
    let total = ETA_HEADER_SIZE.checked_add(delegates_bytes).ok_or(E_OUTOFMEMORY)?;
    let eta = try_allocate_with_weak_ref(ETA_BLOCK_OFF as isize, total)
        .ok_or(E_OUTOFMEMORY)? as *mut EventTargetArray;
    (*eta).inspectable_vtbl = &ETA_INSPECTABLE_VTBL;
    (*eta).weakref_src_vtbl = &ETA_WRS_VTBL;
    (*eta).marshal = std::ptr::null_mut();
    (*eta).count = count;
    let mut ftm: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateFreeThreadedMarshaler(eta as *mut c_void, &mut ftm);
    if hr < 0 {
        let cb = (*eta).block;
        (*cb).ref_strong.store(-1, Ordering::Release);
        control_block_release_target(cb);
        control_block_release(cb);
        return Err(hr);
    }
    (*eta).marshal = ftm;
    Ok(eta)
}

#[repr(C)]
pub struct EventLock {
    pub targets_ptr_lock: usize,
    pub add_remove_lock: usize,
}

unsafe extern "win64" fn event_source_initialize(source: *mut *mut c_void) {
    write_null_out(source);
}

unsafe extern "win64" fn event_source_uninitialize(source: *mut *mut c_void) {
    if source.is_null() {
        return;
    }
    let old = std::ptr::read_unaligned(source);
    std::ptr::write_unaligned(source, std::ptr::null_mut());
    if !old.is_null() {
        com_call_release(old);
    }
}

unsafe fn snapshot_event_targets(
    source: *mut *mut EventTargetArray,
    lock: *mut EventLock,
) -> *mut EventTargetArray {
    AcquireSRWLockShared(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
    let old = std::ptr::read_unaligned(source);
    if !old.is_null() {
        // Pure atomic increment on our own ControlBlock — zero COM calls under lock.
        eta_add_ref(old as *mut c_void);
    }
    ReleaseSRWLockShared(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
    old
}

unsafe extern "win64" fn event_source_add(
    source: *mut *mut EventTargetArray,
    lock: *mut EventLock,
    delegate: *mut c_void,
) -> i64 {
    if delegate.is_null() || source.is_null() || lock.is_null() {
        winrt_raise_invalid_argument_exception();
    }
    let mut agile: *mut c_void = std::ptr::null_mut();
    let hr = RoGetAgileReference(
        AGILEREFERENCE_DEFAULT,
        &IID_IUnknown as *const Guid as *const u8,
        delegate,
        &mut agile,
    );
    if hr < 0 || agile.is_null() {
        winrt_raise_com_exception(if hr < 0 { hr } else { E_FAIL });
    }

    let token = agile as usize as i64;
    loop {
        // Snapshot current targets under shared lock, then perform all allocation and COM
        // AddRef / FTM calls completely unlocked (no lock-held COM calls, no lock-held raises).
        let old = snapshot_event_targets(source, lock);
        let old_count = if old.is_null() { 0 } else { (*old).count };
        let new_eta = match old_count
            .checked_add(1)
            .ok_or(E_OUTOFMEMORY)
            .and_then(|n| try_create_event_target_array(n))
        {
            Ok(eta) => eta,
            Err(err_hr) => {
                if !old.is_null() {
                    eta_release(old as *mut c_void);
                }
                com_call_release(agile);
                if err_hr == E_OUTOFMEMORY {
                    winrt_raise_out_of_memory_exception();
                } else {
                    winrt_raise_com_exception(err_hr);
                }
            }
        };

        let new_dels = eta_delegates_ptr(new_eta);
        if !old.is_null() {
            let old_dels = eta_delegates_ptr(old);
            for i in 0..(old_count as usize) {
                let d = std::ptr::read_unaligned(old_dels.add(i));
                com_call_add_ref(d);
                std::ptr::write_unaligned(new_dels.add(i), d);
            }
        }
        com_call_add_ref(agile);
        std::ptr::write_unaligned(new_dels.add(old_count as usize), agile);

        // Commit pointer swap under exclusive locks without any COM calls or raises.
        AcquireSRWLockExclusive(std::ptr::addr_of_mut!((*lock).add_remove_lock) as *mut c_void);
        AcquireSRWLockExclusive(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
        let cur = std::ptr::read_unaligned(source);
        let swapped = cur == old;
        if swapped {
            std::ptr::write_unaligned(source, new_eta);
        }
        ReleaseSRWLockExclusive(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
        ReleaseSRWLockExclusive(std::ptr::addr_of_mut!((*lock).add_remove_lock) as *mut c_void);

        if swapped {
            if !old.is_null() {
                // Release both our snapshot reference and the source's replaced reference.
                eta_release(old as *mut c_void);
                eta_release(old as *mut c_void);
            }
            com_call_release(agile);
            return token;
        }
        // Another writer raced us; release our speculative array + snapshot and retry.
        eta_release(new_eta as *mut c_void);
        if !old.is_null() {
            eta_release(old as *mut c_void);
        }
    }
}

unsafe extern "win64" fn event_source_remove(
    source: *mut *mut EventTargetArray,
    lock: *mut EventLock,
    token: i64,
) {
    if source.is_null() || lock.is_null() {
        return;
    }
    loop {
        let old = snapshot_event_targets(source, lock);
        if old.is_null() {
            return;
        }
        let count = (*old).count as usize;
        let old_dels = eta_delegates_ptr(old);
        let mut found = None;
        for i in 0..count {
            if std::ptr::read_unaligned(old_dels.add(i)) as usize as i64 == token {
                found = Some(i);
                break;
            }
        }
        let Some(rm_idx) = found else {
            eta_release(old as *mut c_void);
            return;
        };
        let new_eta = if count > 1 {
            let eta = match try_create_event_target_array((count - 1) as u32) {
                Ok(eta) => eta,
                Err(err_hr) => {
                    eta_release(old as *mut c_void);
                    if err_hr == E_OUTOFMEMORY {
                        winrt_raise_out_of_memory_exception();
                    } else {
                        winrt_raise_com_exception(err_hr);
                    }
                }
            };
            let new_dels = eta_delegates_ptr(eta);
            let mut dst = 0usize;
            for i in 0..count {
                if i == rm_idx {
                    continue;
                }
                let d = std::ptr::read_unaligned(old_dels.add(i));
                com_call_add_ref(d);
                std::ptr::write_unaligned(new_dels.add(dst), d);
                dst += 1;
            }
            eta
        } else {
            std::ptr::null_mut()
        };

        AcquireSRWLockExclusive(std::ptr::addr_of_mut!((*lock).add_remove_lock) as *mut c_void);
        AcquireSRWLockExclusive(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
        let cur = std::ptr::read_unaligned(source);
        let swapped = cur == old;
        if swapped {
            std::ptr::write_unaligned(source, new_eta);
        }
        ReleaseSRWLockExclusive(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
        ReleaseSRWLockExclusive(std::ptr::addr_of_mut!((*lock).add_remove_lock) as *mut c_void);

        if swapped {
            eta_release(old as *mut c_void);
            eta_release(old as *mut c_void);
            return;
        }
        if !new_eta.is_null() {
            eta_release(new_eta as *mut c_void);
        }
        eta_release(old as *mut c_void);
    }
}

unsafe extern "win64" fn event_source_get_target_array(
    targets: *mut EventTargetArray,
    lock: *mut EventLock,
) -> *mut EventTargetArray {
    if !lock.is_null() {
        AcquireSRWLockShared(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
    }
    if !targets.is_null() {
        eta_add_ref(targets as *mut c_void);
    }
    if !lock.is_null() {
        ReleaseSRWLockShared(std::ptr::addr_of_mut!((*lock).targets_ptr_lock) as *mut c_void);
    }
    targets
}

unsafe extern "win64" fn event_source_get_target_array_size(targets: *const EventTargetArray) -> u32 {
    if targets.is_null() { 0 } else { (*targets).count }
}

unsafe extern "win64" fn event_source_get_target_array_event(
    targets: *mut EventTargetArray,
    idx: u32,
    iid: *const Guid,
    token: *mut i64,
) -> *mut c_void {
    if targets.is_null() || idx >= (*targets).count || iid.is_null() {
        winrt_raise_out_of_bounds_exception();
    }
    let agile = std::ptr::read_unaligned(eta_delegates_ptr(targets).add(idx as usize));
    let mut out: *mut c_void = std::ptr::null_mut();
    // IAgileReference::Resolve is slot 3
    let hr = com_call_slot(
        agile,
        3,
        iid as u64,
        (&mut out as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    if !token.is_null() {
        std::ptr::write_unaligned(token, agile as usize as i64);
    }
    out
}

// ---------------------------------------------------------------------------
// 7. IntPtr, SizeT & Console helpers
// ---------------------------------------------------------------------------

unsafe extern "win64" fn intptr_ctor_i32(this: *mut usize, v: i32) -> *mut usize {
    if !this.is_null() {
        std::ptr::write_unaligned(this, v as isize as usize);
    }
    this
}

unsafe extern "win64" fn intptr_ctor_ptr(this: *mut usize, p: *mut c_void) -> *mut usize {
    if !this.is_null() {
        std::ptr::write_unaligned(this, p as usize);
    }
    this
}

unsafe extern "win64" fn intptr_to_int32(this: *const usize) -> i32 {
    if this.is_null() { 0 } else { std::ptr::read_unaligned(this) as i32 }
}

unsafe extern "win64" fn intptr_op_from_i32(v: i32) -> usize {
    v as isize as usize
}

unsafe extern "win64" fn intptr_op_from_ptr(p: *mut c_void) -> usize {
    p as usize
}

unsafe extern "win64" fn intptr_op_to_ptr(v: usize) -> *mut c_void {
    v as *mut c_void
}

unsafe extern "win64" fn console_write_line_empty() {
    log::info!(target: "vccorlib140", "");
}

unsafe extern "win64" fn console_write_line_string(hstr: usize) {
    let s = crate::misc::combase::hstring_to_rust(hstr);
    log::info!(target: "vccorlib140", "{s}");
}

unsafe extern "win64" fn console_write_line_object(obj: *mut c_void) {
    let hstr = abi_object_to_string(obj, 1);
    let s = crate::misc::combase::hstring_to_rust(hstr);
    let _ = crate::misc::combase::WindowsDeleteString(hstr);
    log::info!(target: "vccorlib140", "{s}");
}

// ---------------------------------------------------------------------------
// 8. Export Table (`EXTRA_EXPORTS` matching Wine 11.23 `vccorlib140.spec`)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // Windows.Foundation and XAML values
    Export { name: "?get@Empty@Size@Foundation@Windows@@SA?AV234@XZ", ptr: Ptr(geometry::empty_size as *const ()) },
    Export { name: "?get@Empty@Rect@Foundation@Windows@@SA?AV234@XZ", ptr: Ptr(geometry::empty_rect as *const ()) },
    Export { name: "??0Rect@Foundation@Windows@@QEAA@VPoint@12@0@Z", ptr: Ptr(geometry::rect_points as *const ()) },
    Export { name: "??0Rect@Foundation@Windows@@QEAA@VPoint@12@VSize@12@@Z", ptr: Ptr(geometry::rect_size as *const ()) },
    Export { name: "?get@Bottom@Rect@Foundation@Windows@@QEAAMXZ", ptr: Ptr(crate::bridge_entry!(rect_bottom)) },
    Export { name: "?get@Right@Rect@Foundation@Windows@@QEAAMXZ", ptr: Ptr(crate::bridge_entry!(rect_right)) },
    Export { name: "?Contains@Rect@Foundation@Windows@@QEAA_NVPoint@23@@Z", ptr: Ptr(geometry::contains as *const ()) },
    Export { name: "?IntersectsWith@Rect@Foundation@Windows@@QEAA_NV123@@Z", ptr: Ptr(geometry::intersects as *const ()) },
    Export { name: "?Intersect@Rect@Foundation@Windows@@QEAAXV123@@Z", ptr: Ptr(geometry::intersect as *const ()) },
    Export { name: "?Union@Rect@Foundation@Windows@@QEAAXV123@@Z", ptr: Ptr(geometry::union_rect as *const ()) },
    Export { name: "?Union@Rect@Foundation@Windows@@QEAAXVPoint@23@@Z", ptr: Ptr(geometry::union_point as *const ()) },
    Export { name: "??0GridLength@Xaml@UI@Windows@@QEAA@NW4GridUnitType@123@@Z", ptr: Ptr(crate::bridge_entry!(grid_length)) },
    Export { name: "??0RepeatBehavior@Animation@Media@Xaml@UI@Windows@@QEAA@N@Z", ptr: Ptr(crate::bridge_entry!(repeat_count)) },
    Export { name: "??HDuration@Xaml@UI@Windows@@SA?AV0123@V0123@0@Z", ptr: Ptr(geometry::duration_add as *const ()) },
    Export { name: "??GDuration@Xaml@UI@Windows@@SA?AV0123@V0123@0@Z", ptr: Ptr(geometry::duration_sub as *const ()) },
    Export { name: "?Compare@Duration@Xaml@UI@Windows@@SAHV1234@0@Z", ptr: Ptr(geometry::duration_compare as *const ()) },
    Export { name: "??MDuration@Xaml@UI@Windows@@SA_NV0123@0@Z", ptr: Ptr(geometry::duration_relation::<false, false> as *const ()) },
    Export { name: "??NDuration@Xaml@UI@Windows@@SA_NV0123@0@Z", ptr: Ptr(geometry::duration_relation::<false, true> as *const ()) },
    Export { name: "??ODuration@Xaml@UI@Windows@@SA_NV0123@0@Z", ptr: Ptr(geometry::duration_relation::<true, false> as *const ()) },
    Export { name: "??PDuration@Xaml@UI@Windows@@SA_NV0123@0@Z", ptr: Ptr(geometry::duration_relation::<true, true> as *const ()) },
    Export { name: "??DMatrix3D@Media3D@Media@Xaml@UI@Windows@@SA?AV012345@V012345@0@Z", ptr: Ptr(geometry::multiply as *const ()) },
    Export { name: "?Invert@Matrix3D@Media3D@Media@Xaml@UI@Windows@@QEAAXXZ", ptr: Ptr(geometry::invert as *const ()) },
    Export { name: "?get@HasInverse@Matrix3D@Media3D@Media@Xaml@UI@Windows@@QEAA_NXZ", ptr: Ptr(geometry::has_inverse as *const ()) },

    // Scalar projection, type descriptors and argument strings
    Export { name: "??0Boolean@Platform@@QEAA@_N@Z", ptr: Ptr(values::init::<u8> as *const ()) },
    Export { name: "?GetType@Boolean@Platform@@QEAAPE$AAVType@2@XZ", ptr: Ptr(values::get_type::<0> as *const ()) },
    Export { name: "?GetHashCode@Boolean@Platform@@QEAAHXZ", ptr: Ptr(values::hash_boolean as *const ()) },
    Export { name: "?Equals@Boolean@Platform@@QEAA_NPE$AAVObject@2@@Z", ptr: Ptr(values::equals::<u8, 18> as *const ()) },
    Export { name: "??0char16@default@@QEAA@_W@Z", ptr: Ptr(values::init::<u16> as *const ()) },
    Export { name: "?GetType@char16@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<1> as *const ()) },
    Export { name: "?GetHashCode@char16@default@@QEAAHXZ", ptr: Ptr(values::hash_repeated as *const ()) },
    Export { name: "?Equals@char16@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<u16, 17> as *const ()) },
    Export { name: "??0int8@default@@QEAA@C@Z", ptr: Ptr(values::init::<i8> as *const ()) },
    Export { name: "?GetType@int8@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<2> as *const ()) },
    Export { name: "?GetHashCode@int8@default@@QEAAHXZ", ptr: Ptr(values::hash_number::<i8> as *const ()) },
    Export { name: "?Equals@int8@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals_i8 as *const ()) },
    Export { name: "??0uint8@default@@QEAA@E@Z", ptr: Ptr(values::init::<u8> as *const ()) },
    Export { name: "?GetType@uint8@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<3> as *const ()) },
    Export { name: "?GetHashCode@uint8@default@@QEAAHXZ", ptr: Ptr(values::hash_number::<u8> as *const ()) },
    Export { name: "?Equals@uint8@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<u8, 8> as *const ()) },
    Export { name: "??0int16@default@@QEAA@F@Z", ptr: Ptr(values::init::<i16> as *const ()) },
    Export { name: "?GetType@int16@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<4> as *const ()) },
    Export { name: "?GetHashCode@int16@default@@QEAAHXZ", ptr: Ptr(values::hash_repeated as *const ()) },
    Export { name: "?Equals@int16@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<i16, 9> as *const ()) },
    Export { name: "??0uint16@default@@QEAA@G@Z", ptr: Ptr(values::init::<u16> as *const ()) },
    Export { name: "?GetType@uint16@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<5> as *const ()) },
    Export { name: "?GetHashCode@uint16@default@@QEAAHXZ", ptr: Ptr(values::hash_number::<u16> as *const ()) },
    Export { name: "?Equals@uint16@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<u16, 10> as *const ()) },
    Export { name: "??0int32@default@@QEAA@H@Z", ptr: Ptr(values::init::<i32> as *const ()) },
    Export { name: "?GetType@int32@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<6> as *const ()) },
    Export { name: "?GetHashCode@int32@default@@QEAAHXZ", ptr: Ptr(values::hash_number::<i32> as *const ()) },
    Export { name: "?Equals@int32@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<i32, 11> as *const ()) },
    Export { name: "??0uint32@default@@QEAA@I@Z", ptr: Ptr(values::init::<u32> as *const ()) },
    Export { name: "?GetType@uint32@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<7> as *const ()) },
    Export { name: "?GetHashCode@uint32@default@@QEAAHXZ", ptr: Ptr(values::hash_number::<i32> as *const ()) },
    Export { name: "?Equals@uint32@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<u32, 12> as *const ()) },
    Export { name: "??0int64@default@@QEAA@_J@Z", ptr: Ptr(values::init::<i64> as *const ()) },
    Export { name: "?GetType@int64@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<8> as *const ()) },
    Export { name: "?GetHashCode@int64@default@@QEAAHXZ", ptr: Ptr(values::hash_long as *const ()) },
    Export { name: "?Equals@int64@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<i64, 13> as *const ()) },
    Export { name: "??0uint64@default@@QEAA@_K@Z", ptr: Ptr(values::init::<u64> as *const ()) },
    Export { name: "?GetType@uint64@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<9> as *const ()) },
    Export { name: "?GetHashCode@uint64@default@@QEAAHXZ", ptr: Ptr(values::hash_long as *const ()) },
    Export { name: "?Equals@uint64@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<u64, 14> as *const ()) },
    Export { name: "??0float32@default@@QEAA@M@Z", ptr: Ptr(crate::bridge_entry!(init_float)) },
    Export { name: "?GetType@float32@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<10> as *const ()) },
    Export { name: "?GetHashCode@float32@default@@QEAAHXZ", ptr: Ptr(values::hash_float as *const ()) },
    Export { name: "?Equals@float32@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<f32, 15> as *const ()) },
    Export { name: "??0float64@default@@QEAA@N@Z", ptr: Ptr(crate::bridge_entry!(init_double)) },
    Export { name: "?GetType@float64@default@@QEAAPE$AAVType@Platform@@XZ", ptr: Ptr(values::get_type::<11> as *const ()) },
    Export { name: "?GetHashCode@float64@default@@QEAAHXZ", ptr: Ptr(values::hash_double as *const ()) },
    Export { name: "?Equals@float64@default@@QEAA_NPE$AAVObject@Platform@@@Z", ptr: Ptr(values::equals::<f64, 16> as *const ()) },
    Export { name: "?GetType@Guid@Platform@@QEAAPE$AAVType@2@XZ", ptr: Ptr(values::get_type::<13> as *const ()) },
    Export { name: "?GetHashCode@Guid@Platform@@QEAAHXZ", ptr: Ptr(values::hash_number::<i32> as *const ()) },
    Export { name: "?GetCmdArguments@Details@Platform@@YAPEAPEA_WPEAH@Z", ptr: Ptr(values::cmd_arguments as *const ()) },
    Export { name: "?<Dispose>@String@Platform@@UE$AAAXXZ", ptr: Ptr(values::dispose_string as *const ()) },

    // Tracked C++/CX heap objects
    Export { name: "?EnumerateAllocatedObjects@Heap@Details@Platform@@SAXPE$AAVHeapEntryHandler@23@@Z", ptr: Ptr(tracking::enumerate as *const ()) },

    // Platform.Type and XAML TypeName
    Export { name: "?GetType@Object@Platform@@QE$AAAPE$AAVType@2@XZ", ptr: Ptr(projection::obj_type as *const ()) },
    Export { name: "?<Dispose>@Type@Platform@@UE$AAAXXZ", ptr: Ptr(projection::dispose as *const ()) },
    Export { name: "??0Type@Platform@@QE$AAA@VIntPtr@1@@Z", ptr: Ptr(projection::pointer_ctor as *const ()) },
    Export { name: "??0Type@Platform@@QE$AAA@VTypeName@Interop@Xaml@UI@Windows@@@Z", ptr: Ptr(projection::name_ctor as *const ()) },
    Export { name: "??0Type@Platform@@QE$AAA@PE$AAVObject@1@@Z", ptr: Ptr(projection::object_ctor as *const ()) },
    Export { name: "??BType@Platform@@SA?AVTypeName@Interop@Xaml@UI@Windows@@PE$AAV01@@Z", ptr: Ptr(projection::type_to_name as *const ()) },
    Export { name: "??BType@Platform@@SAPE$AAV01@VTypeName@Interop@Xaml@UI@Windows@@@Z", ptr: Ptr(projection::name_to_type as *const ()) },

    // C++/CX IBox secondary interfaces and HSTRING casts
    Export { name: "?__abi_cast_String_to_Object@__abi_details@@YAPE$AAVObject@Platform@@PE$AAVString@3@@Z", ptr: Ptr(boxing::to_object as *const ()) },
    Export { name: "?__abi_cast_Object_to_String@__abi_details@@YAPE$AAVString@Platform@@_NPE$AAVObject@3@@Z", ptr: Ptr(boxing::to_string as *const ()) },
    Export { name: "?GetIBoxVtable@Details@Platform@@YAPEAXPEAX@Z", ptr: Ptr(boxing::box_vtable as *const ()) },
    Export { name: "?GetIBoxArrayVtable@Details@Platform@@YAPEAXPEAX@Z", ptr: Ptr(boxing::array_vtable as *const ()) },

    // Metadata attributes and projected value semantics
    Export { name: "??0Attribute@Metadata@Platform@@QE$AAA@XZ", ptr: Ptr(attributes::base as *const ()) },
    Export { name: "?Equals@Attribute@Metadata@Platform@@QE$AAA_NPE$AAVObject@3@@Z", ptr: Ptr(attributes::marker_equal as *const ()) },
    Export { name: "?GetHashCode@Attribute@Metadata@Platform@@QE$AAAHXZ", ptr: Ptr(attributes::marker_hash::<0> as *const ()) },
    Export { name: "?ToString@Attribute@Metadata@Platform@@QE$AAAPE$AAVString@3@XZ", ptr: Ptr(attributes::display::<0> as *const ()) },
    Export { name: "??0STAThreadAttribute@Platform@@QE$AAA@XZ", ptr: Ptr(attributes::marker::<1> as *const ()) },
    Export { name: "?Equals@STAThreadAttribute@Platform@@QE$AAA_NPE$AAVObject@2@@Z", ptr: Ptr(attributes::marker_equal as *const ()) },
    Export { name: "?GetHashCode@STAThreadAttribute@Platform@@QE$AAAHXZ", ptr: Ptr(attributes::marker_hash::<0> as *const ()) },
    Export { name: "?ToString@STAThreadAttribute@Platform@@QE$AAAPE$AAVString@2@XZ", ptr: Ptr(attributes::display::<1> as *const ()) },
    Export { name: "??0MTAThreadAttribute@Platform@@QE$AAA@XZ", ptr: Ptr(attributes::marker::<2> as *const ()) },
    Export { name: "?Equals@MTAThreadAttribute@Platform@@QE$AAA_NPE$AAVObject@2@@Z", ptr: Ptr(attributes::marker_equal as *const ()) },
    Export { name: "?GetHashCode@MTAThreadAttribute@Platform@@QE$AAAHXZ", ptr: Ptr(attributes::marker_hash::<1> as *const ()) },
    Export { name: "?ToString@MTAThreadAttribute@Platform@@QE$AAAPE$AAVString@2@XZ", ptr: Ptr(attributes::display::<2> as *const ()) },
    Export { name: "??0OnePhaseConstructedAttribute@CompilerServices@Runtime@Platform@@QE$AAA@XZ", ptr: Ptr(attributes::marker::<3> as *const ()) },
    Export { name: "?Equals@OnePhaseConstructedAttribute@CompilerServices@Runtime@Platform@@QE$AAA_NPE$AAVObject@4@@Z", ptr: Ptr(attributes::marker_equal as *const ()) },
    Export { name: "?GetHashCode@OnePhaseConstructedAttribute@CompilerServices@Runtime@Platform@@QE$AAAHXZ", ptr: Ptr(attributes::marker_hash::<1> as *const ()) },
    Export { name: "?ToString@OnePhaseConstructedAttribute@CompilerServices@Runtime@Platform@@QE$AAAPE$AAVString@4@XZ", ptr: Ptr(attributes::display::<3> as *const ()) },
    Export { name: "?Equals@Delegate@Platform@@QE$AAA_NPE$AAVObject@2@@Z", ptr: Ptr(attributes::delegate_equal as *const ()) },
    Export { name: "?GetHashCode@Delegate@Platform@@QE$AAAHXZ", ptr: Ptr(attributes::delegate_hash as *const ()) },
    Export { name: "?ToString@Delegate@Platform@@QE$AAAPE$AAVString@2@XZ", ptr: Ptr(attributes::display::<4> as *const ()) },
    Export { name: "??0ValueType@Platform@@QE$AAA@XZ", ptr: Ptr(attributes::base as *const ()) },
    Export { name: "?Equals@ValueType@Platform@@QE$AAA_NPE$AAVObject@2@@Z", ptr: Ptr(attributes::value_equal as *const ()) },
    Export { name: "?GetHashCode@ValueType@Platform@@QE$AAAHXZ", ptr: Ptr(attributes::value_hash as *const ()) },
    Export { name: "?ToString@ValueType@Platform@@QE$AAAPE$AAVString@2@XZ", ptr: Ptr(attributes::value_display as *const ()) },
    Export { name: "??0Enum@Platform@@QE$AAA@XZ", ptr: Ptr(attributes::base as *const ()) },
    Export { name: "?Equals@Enum@Platform@@QE$AAA_NPE$AAVObject@2@@Z", ptr: Ptr(attributes::value_equal as *const ()) },
    Export { name: "?GetHashCode@Enum@Platform@@QE$AAAHXZ", ptr: Ptr(attributes::value_hash as *const ()) },
    Export { name: "?ToString@Enum@Platform@@QE$AAAPE$AAVString@2@XZ", ptr: Ptr(attributes::value_display as *const ()) },

    // WinRT apartment marshalling
    Export { name: "?GetObjectContext@Details@Platform@@YAPEAUIUnknown@@XZ", ptr: Ptr(context::context as *const ()) },
    Export { name: "?GetProxyImpl@Details@Platform@@YAJPEAUIUnknown@@AEBU_GUID@@0PEAPEAU3@@Z", ptr: Ptr(context::get_proxy as *const ()) },
    Export { name: "?ReleaseInContextImpl@Details@Platform@@YAJPEAUIUnknown@@0@Z", ptr: Ptr(context::release as *const ()) },

    // WRL module lookup and teardown
    Export { name: "?GetActivationFactory@Details@Platform@@YAJPEAVModuleBase@1WRL@Microsoft@@PEAUHSTRING__@@PEAPEAUIActivationFactory@@@Z", ptr: Ptr(module::factory as *const ()) },
    Export { name: "?TerminateModule@Details@Platform@@YA_NPEAVModuleBase@1WRL@Microsoft@@@Z", ptr: Ptr(module::terminate as *const ()) },
    Export { name: "?RunApplicationServer@Details@Platform@@YAXPEAPEAVModuleBase@1WRL@Microsoft@@PEAPEAU__abi_Module@@PEB_W@Z", ptr: Ptr(module::application as *const ()) },

    // Process-local WRL activation server
    Export { name: "?RegisterFactories@Details@Platform@@YAPE$AAVObject@2@PEAPEAVModuleBase@1WRL@Microsoft@@PEAPEAU__abi_Module@@P6AXXZ@Z", ptr: Ptr(module::server::register as *const ()) },
    Export { name: "?RunServer@Details@Platform@@YAXPEAPEAVModuleBase@1WRL@Microsoft@@PEAPEAU__abi_Module@@PEB_W@Z", ptr: Ptr(module::server::run as *const ()) },

    // Initialization, activation & IIDs
    Export { name: "?InitializeData@Details@Platform@@YAJH@Z", ptr: Ptr(initialize_data as *const ()) },
    Export { name: "?UninitializeData@Details@Platform@@YAXH@Z", ptr: Ptr(uninitialize_data as *const ()) },
    Export { name: "?GetActivationFactoryByPCWSTR@@YAJPEAXAEAVGuid@Platform@@PEAPEAX@Z", ptr: Ptr(get_activation_factory_by_pcwstr as *const ()) },
    Export { name: "?__getActivationFactoryByHSTRING@@YAJPEAUHSTRING__@@AEAVGuid@Platform@@PEAPEAX@Z", ptr: Ptr(get_activation_factory_by_hstring as *const ()) },
    Export { name: "?GetIidsFn@@YAJHPEAKPEBU__s_GUID@@PEAPEAVGuid@Platform@@@Z", ptr: Ptr(get_iids_fn as *const ()) },
    Export { name: "?FlushFactoryCache@@YAXXZ", ptr: Ptr(flush_factory_cache as *const ()) },
    Export { name: "?EnableFactoryCache@@YAXXZ", ptr: Ptr(enable_factory_cache as *const ()) },
    Export { name: "?__abi_FailFast@@YAXXZ", ptr: Ptr(abi_fail_fast as *const ()) },

    // Heap & exception allocation
    Export { name: "?Allocate@Heap@Details@Platform@@SAPEAX_K@Z", ptr: Ptr(heap_allocate as *const ()) },
    Export { name: "?Allocate@Heap@Details@Platform@@SAPEAX_K0@Z", ptr: Ptr(heap_allocate_with_weak_ref as *const ()) },
    Export { name: "?AllocateException@Heap@Details@Platform@@SAPEAX_K@Z", ptr: Ptr(heap_allocate_exception as *const ()) },
    Export { name: "?AllocateException@Heap@Details@Platform@@SAPEAX_K0@Z", ptr: Ptr(heap_allocate_exception_with_weak_ref as *const ()) },
    Export { name: "?Free@Heap@Details@Platform@@SAXPEAX@Z", ptr: Ptr(heap_free as *const ()) },
    Export { name: "?FreeException@Heap@Details@Platform@@SAXPEAX@Z", ptr: Ptr(heap_free_exception as *const ()) },
    Export { name: "?AlignedAllocate@Heap@Details@Platform@@SAPEAX_K0@Z", ptr: Ptr(heap_aligned_allocate2 as *const ()) },
    Export { name: "?AlignedAllocate@Heap@Details@Platform@@SAPEAX_K00@Z", ptr: Ptr(heap_aligned_allocate3 as *const ()) },
    Export { name: "?AlignedAllocateException@Heap@Details@Platform@@SAPEAX_K0@Z", ptr: Ptr(heap_aligned_allocate_exception2 as *const ()) },
    Export { name: "?AlignedAllocateException@Heap@Details@Platform@@SAPEAX_K00@Z", ptr: Ptr(heap_aligned_allocate_exception3 as *const ()) },
    Export { name: "?AlignedFree@Heap@Details@Platform@@SAXPEAX@Z", ptr: Ptr(heap_aligned_free as *const ()) },
    Export { name: "?AlignedFreeException@Heap@Details@Platform@@SAXPEAX@Z", ptr: Ptr(heap_aligned_free_exception as *const ()) },
    Export { name: "?get@ObjectCount@Heap@Details@Platform@@SAHXZ", ptr: Ptr(heap_get_object_count as *const ()) },
    Export { name: "?get@CurrentAllocationId@Heap@Details@Platform@@SAHXZ", ptr: Ptr(heap_get_current_alloc_id as *const ()) },
    Export { name: "?get@BreakOnAllocationId@Heap@Details@Platform@@SAHXZ", ptr: Ptr(heap_get_break_alloc_id as *const ()) },
    Export { name: "?set@BreakOnAllocationId@Heap@Details@Platform@@SAXH@Z", ptr: Ptr(heap_set_break_alloc_id as *const ()) },
    Export { name: "?get@BreakOnFreeId@Heap@Details@Platform@@SAHXZ", ptr: Ptr(heap_get_break_free_id as *const ()) },
    Export { name: "?set@BreakOnFreeId@Heap@Details@Platform@@SAXH@Z", ptr: Ptr(heap_set_break_free_id as *const ()) },
    Export { name: "?get@TrackingLevel@Heap@Details@Platform@@SA?AW4HeapAllocationTrackingLevel@34@XZ", ptr: Ptr(heap_get_tracking_level as *const ()) },
    Export { name: "?set@TrackingLevel@Heap@Details@Platform@@SAXW4HeapAllocationTrackingLevel@34@@Z", ptr: Ptr(heap_set_tracking_level as *const ()) },

    // ControlBlock & WeakReference
    Export { name: "?InitControlBlock@ControlBlock@Details@Platform@@AEAAXPEAX_N11@Z", ptr: Ptr(control_block_init as *const ()) },
    Export { name: "?ReleaseTarget@ControlBlock@Details@Platform@@AEAAXXZ", ptr: Ptr(control_block_release_target as *const ()) },
    Export { name: "?__abi_Resolve@ControlBlock@Details@Platform@@UEAAJAEAVGuid@3@PEAPEAU__abi_IInspectable@@@Z", ptr: Ptr(control_block_resolve as *const ()) },
    Export { name: "?GetWeakReference@Details@Platform@@YAPEAU__abi_IUnknown@@QE$ADVObject@2@@Z", ptr: Ptr(get_weak_reference as *const ()) },
    Export { name: "?ResolveWeakReference@Details@Platform@@YAPE$AAVObject@2@AEBU_GUID@@PEAPEAU__abi_IUnknown@@@Z", ptr: Ptr(resolve_weak_reference as *const ()) },

    // Exception factory, methods, translation & __abi_WinRTraise*
    Export { name: "??0Exception@Platform@@QE$AAA@H@Z", ptr: Ptr(exception_ctor as *const ()) },
    Export { name: "??0Exception@Platform@@QE$AAA@HPE$AAVString@1@@Z", ptr: Ptr(exception_hstring_ctor as *const ()) },
    Export { name: "??0COMException@Platform@@QE$AAA@H@Z", ptr: Ptr(exception_ctor as *const ()) },
    Export { name: "??0COMException@Platform@@QE$AAA@HPE$AAVString@1@@Z", ptr: Ptr(exception_hstring_ctor as *const ()) },
    Export { name: "?CreateException@Exception@Platform@@SAPE$AAV12@H@Z", ptr: Ptr(create_exception as *const ()) },
    Export { name: "?CreateException@Exception@Platform@@SAPE$AAV12@HPE$AAVString@2@@Z", ptr: Ptr(create_exception_with_message as *const ()) },
    Export { name: "?ReCreateException@Exception@Platform@@SAPE$AAV12@H@Z", ptr: Ptr(recreate_exception as *const ()) },
    Export { name: "?get@Message@Exception@Platform@@QE$AAAPE$AAVString@3@XZ", ptr: Ptr(exception_get_message as *const ()) },
    Export { name: "?ToString@Exception@Platform@@UE$AAAPE$AAVString@2@XZ", ptr: Ptr(exception_to_string as *const ()) },
    Export { name: "?<Dispose>@Exception@Platform@@UE$AAAXXZ", ptr: Ptr(exception_dispose as *const ()) },
    Export { name: "?Equals@Exception@Platform@@UE$AAA_NPE$AAVObject@2@@Z", ptr: Ptr(platform_object_equals as *const ()) },
    Export { name: "?GetHashCode@Exception@Platform@@UE$AAAHXZ", ptr: Ptr(platform_object_get_hash_code as *const ()) },
    Export { name: "?__abi_translateCurrentException@@YAJ_N@Z", ptr: Ptr(abi_translate_current_exception as *const ()) },

    // 14 standard WinRT exception constructors & raisers
    Export { name: "??0AccessDeniedException@Platform@@QE$AAA@XZ", ptr: Ptr(access_denied_ctor as *const ()) },
    Export { name: "??0AccessDeniedException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(access_denied_hstring_ctor as *const ()) },
    Export { name: "??0ChangedStateException@Platform@@QE$AAA@XZ", ptr: Ptr(changed_state_ctor as *const ()) },
    Export { name: "??0ChangedStateException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(changed_state_hstring_ctor as *const ()) },
    Export { name: "??0ClassNotRegisteredException@Platform@@QE$AAA@XZ", ptr: Ptr(class_not_registered_ctor as *const ()) },
    Export { name: "??0ClassNotRegisteredException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(class_not_registered_hstring_ctor as *const ()) },
    Export { name: "??0DisconnectedException@Platform@@QE$AAA@XZ", ptr: Ptr(disconnected_ctor as *const ()) },
    Export { name: "??0DisconnectedException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(disconnected_hstring_ctor as *const ()) },
    Export { name: "??0FailureException@Platform@@QE$AAA@XZ", ptr: Ptr(failure_ctor as *const ()) },
    Export { name: "??0FailureException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(failure_hstring_ctor as *const ()) },
    Export { name: "??0InvalidArgumentException@Platform@@QE$AAA@XZ", ptr: Ptr(invalid_argument_ctor as *const ()) },
    Export { name: "??0InvalidArgumentException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(invalid_argument_hstring_ctor as *const ()) },
    Export { name: "??0InvalidCastException@Platform@@QE$AAA@XZ", ptr: Ptr(invalid_cast_ctor as *const ()) },
    Export { name: "??0InvalidCastException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(invalid_cast_hstring_ctor as *const ()) },
    Export { name: "??0NotImplementedException@Platform@@QE$AAA@XZ", ptr: Ptr(not_implemented_ctor as *const ()) },
    Export { name: "??0NotImplementedException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(not_implemented_hstring_ctor as *const ()) },
    Export { name: "??0NullReferenceException@Platform@@QE$AAA@XZ", ptr: Ptr(null_reference_ctor as *const ()) },
    Export { name: "??0NullReferenceException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(null_reference_hstring_ctor as *const ()) },
    Export { name: "??0ObjectDisposedException@Platform@@QE$AAA@XZ", ptr: Ptr(object_disposed_ctor as *const ()) },
    Export { name: "??0ObjectDisposedException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(object_disposed_hstring_ctor as *const ()) },
    Export { name: "??0OperationCanceledException@Platform@@QE$AAA@XZ", ptr: Ptr(operation_canceled_ctor as *const ()) },
    Export { name: "??0OperationCanceledException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(operation_canceled_hstring_ctor as *const ()) },
    Export { name: "??0OutOfBoundsException@Platform@@QE$AAA@XZ", ptr: Ptr(out_of_bounds_ctor as *const ()) },
    Export { name: "??0OutOfBoundsException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(out_of_bounds_hstring_ctor as *const ()) },
    Export { name: "??0OutOfMemoryException@Platform@@QE$AAA@XZ", ptr: Ptr(out_of_memory_ctor as *const ()) },
    Export { name: "??0OutOfMemoryException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(out_of_memory_hstring_ctor as *const ()) },
    Export { name: "??0WrongThreadException@Platform@@QE$AAA@XZ", ptr: Ptr(wrong_thread_ctor as *const ()) },
    Export { name: "??0WrongThreadException@Platform@@QE$AAA@PE$AAVString@1@@Z", ptr: Ptr(wrong_thread_hstring_ctor as *const ()) },

    Export { name: "?__abi_WinRTraiseAccessDeniedException@@YAXXZ", ptr: Ptr(winrt_raise_access_denied_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseCOMException@@YAXJ@Z", ptr: Ptr(winrt_raise_com_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseChangedStateException@@YAXXZ", ptr: Ptr(winrt_raise_changed_state_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseClassNotRegisteredException@@YAXXZ", ptr: Ptr(winrt_raise_class_not_registered_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseDisconnectedException@@YAXXZ", ptr: Ptr(winrt_raise_disconnected_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseFailureException@@YAXXZ", ptr: Ptr(winrt_raise_failure_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseInvalidArgumentException@@YAXXZ", ptr: Ptr(winrt_raise_invalid_argument_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseInvalidCastException@@YAXXZ", ptr: Ptr(winrt_raise_invalid_cast_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseNotImplementedException@@YAXXZ", ptr: Ptr(winrt_raise_not_implemented_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseNullReferenceException@@YAXXZ", ptr: Ptr(winrt_raise_null_reference_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseObjectDisposedException@@YAXXZ", ptr: Ptr(winrt_raise_object_disposed_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseOperationCanceledException@@YAXXZ", ptr: Ptr(winrt_raise_operation_canceled_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseOutOfBoundsException@@YAXXZ", ptr: Ptr(winrt_raise_out_of_bounds_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseOutOfMemoryException@@YAXXZ", ptr: Ptr(winrt_raise_out_of_memory_exception as *const ()) },
    Export { name: "?__abi_WinRTraiseWrongThreadException@@YAXXZ", ptr: Ptr(winrt_raise_wrong_thread_exception as *const ()) },

    // Platform::Object & Platform::Type
    Export { name: "??0Object@Platform@@QE$AAA@XZ", ptr: Ptr(platform_object_ctor as *const ()) },
    Export { name: "?Equals@Object@Platform@@QE$AAA_NPE$AAV12@@Z", ptr: Ptr(platform_object_equals as *const ()) },
    Export { name: "?GetHashCode@Object@Platform@@QE$AAAHXZ", ptr: Ptr(platform_object_get_hash_code as *const ()) },
    Export { name: "?ReferenceEquals@Object@Platform@@SA_NPE$AAV12@0@Z", ptr: Ptr(platform_object_reference_equals as *const ()) },
    Export { name: "?ReferenceEquals@Object@Platform@@SA_NPE$AAVString@2@0@Z", ptr: Ptr(platform_object_reference_equals as *const ()) },
    Export { name: "?__abi_make_type_id@@YAPE$AAVType@Platform@@AEBU__abi_type_descriptor@@@Z", ptr: Ptr(abi_make_type_id as *const ()) },
    Export { name: "?Equals@Type@Platform@@UE$AAA_NPE$AAVObject@2@@Z", ptr: Ptr(platform_type_equals_object as *const ()) },
    Export { name: "?GetTypeCode@Type@Platform@@SA?AW4TypeCode@2@PE$AAV12@@Z", ptr: Ptr(platform_type_get_type_code as *const ()) },
    Export { name: "?ToString@Type@Platform@@UE$AAAPE$AAVString@2@XZ", ptr: Ptr(platform_type_to_string as *const ()) },
    Export { name: "?get@FullName@Type@Platform@@QE$AAAPE$AAVString@3@XZ", ptr: Ptr(platform_type_get_full_name as *const ()) },
    Export { name: "?GetHashCode@Type@Platform@@UE$AAAHXZ", ptr: Ptr(platform_object_get_hash_code as *const ()) },
    Export { name: "?CreateValue@Details@Platform@@YAPE$AAVObject@2@W4TypeCode@2@PEBX@Z", ptr: Ptr(create_value as *const ()) },
    Export { name: "?__abi_ObjectToString@__abi_details@@YAPE$AAVString@Platform@@PE$AAVObject@3@_N@Z", ptr: Ptr(abi_object_to_string as *const ()) },

    // Primitive ToString
    Export { name: "?ToString@Guid@Platform@@QEAAPE$AAVString@2@XZ", ptr: Ptr(guid_to_string as *const ()) },
    Export { name: "?ToString@Boolean@Platform@@QEAAPE$AAVString@2@XZ", ptr: Ptr(boolean_to_string as *const ()) },
    Export { name: "?ToString@char16@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(char16_to_string as *const ()) },
    Export { name: "?ToString@float32@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(float32_to_string as *const ()) },
    Export { name: "?ToString@float64@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(float64_to_string as *const ()) },
    Export { name: "?ToString@int8@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(int8_to_string as *const ()) },
    Export { name: "?ToString@int16@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(int16_to_string as *const ()) },
    Export { name: "?ToString@int32@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(int32_to_string as *const ()) },
    Export { name: "?ToString@int64@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(int64_to_string as *const ()) },
    Export { name: "?ToString@uint8@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(uint8_to_string as *const ()) },
    Export { name: "?ToString@uint16@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(uint16_to_string as *const ()) },
    Export { name: "?ToString@uint32@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(uint32_to_string as *const ()) },
    Export { name: "?ToString@uint64@default@@QEAAPE$AAVString@Platform@@XZ", ptr: Ptr(uint64_to_string as *const ()) },

    // EventSource & Delegate
    Export { name: "??0Delegate@Platform@@QE$AAA@XZ", ptr: Ptr(delegate_ctor as *const ()) },
    Export { name: "?EventSourceInitialize@Details@Platform@@YAXPEAPEAX@Z", ptr: Ptr(event_source_initialize as *const ()) },
    Export { name: "?EventSourceUninitialize@Details@Platform@@YAXPEAPEAX@Z", ptr: Ptr(event_source_uninitialize as *const ()) },
    Export { name: "?EventSourceAdd@Details@Platform@@YA?AVEventRegistrationToken@Foundation@Windows@@PEAPEAXPEAUEventLock@12@PE$AAVDelegate@2@@Z", ptr: Ptr(event_source_add as *const ()) },
    Export { name: "?EventSourceRemove@Details@Platform@@YAXPEAPEAXPEAUEventLock@12@VEventRegistrationToken@Foundation@Windows@@@Z", ptr: Ptr(event_source_remove as *const ()) },
    Export { name: "?EventSourceGetTargetArray@Details@Platform@@YAPEAXPEAXPEAUEventLock@12@@Z", ptr: Ptr(event_source_get_target_array as *const ()) },
    Export { name: "?EventSourceGetTargetArrayEvent@Details@Platform@@YAPEAXPEAXIPEBXPEA_J@Z", ptr: Ptr(event_source_get_target_array_event as *const ()) },
    Export { name: "?EventSourceGetTargetArraySize@Details@Platform@@YAIPEAX@Z", ptr: Ptr(event_source_get_target_array_size as *const ()) },

    // IntPtr, SizeT & Console
    Export { name: "??0IntPtr@Platform@@QEAA@H@Z", ptr: Ptr(intptr_ctor_i32 as *const ()) },
    Export { name: "??0IntPtr@Platform@@QEAA@PEAX@Z", ptr: Ptr(intptr_ctor_ptr as *const ()) },
    Export { name: "??0SizeT@Platform@@QEAA@H@Z", ptr: Ptr(intptr_ctor_i32 as *const ()) },
    Export { name: "??0SizeT@Platform@@QEAA@PEAX@Z", ptr: Ptr(intptr_ctor_ptr as *const ()) },
    Export { name: "?ToInt32@IntPtr@Platform@@QEAAHXZ", ptr: Ptr(intptr_to_int32 as *const ()) },
    Export { name: "??BIntPtr@Platform@@SA?AV01@H@Z", ptr: Ptr(intptr_op_from_i32 as *const ()) },
    Export { name: "??BIntPtr@Platform@@SA?AV01@PEAX@Z", ptr: Ptr(intptr_op_from_ptr as *const ()) },
    Export { name: "??BIntPtr@Platform@@SAPEAXV01@@Z", ptr: Ptr(intptr_op_to_ptr as *const ()) },
    Export { name: "?WriteLine@Console@Details@Platform@@SAXXZ", ptr: Ptr(console_write_line_empty as *const ()) },
    Export { name: "?WriteLine@Console@Details@Platform@@SAXPE$AAVString@3@@Z", ptr: Ptr(console_write_line_string as *const ()) },
    Export { name: "?WriteLine@Console@Details@Platform@@SAXPE$AAVObject@3@@Z", ptr: Ptr(console_write_line_object as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{WindowsDeleteString, hstring_to_rust, rust_to_hstring};

    #[test]
    fn vccorlib_heap_and_control_block_lifecycle() {
        unsafe {
            let p = heap_allocate(64);
            assert!(!p.is_null());
            heap_free(p);

            // Inline allocation (<= 128 bytes)
            let obj = heap_allocate_with_weak_ref(0, 64);
            assert!(!obj.is_null());
            let cb = std::ptr::read_unaligned(obj as *const *mut ControlBlock);
            assert!(!cb.is_null());
            assert_eq!((*cb).is_inline, 1);
            assert_eq!((*cb).ref_strong.load(Ordering::Acquire), 1);
            assert_eq!((*cb).ref_weak.load(Ordering::Acquire), 1);
            (*cb).ref_strong.store(-1, Ordering::Release);
            control_block_release_target(cb);
            assert_eq!(control_block_release(cb), 0);

            // Non-inline allocation (> 128 bytes)
            let big = heap_allocate_with_weak_ref(0, 256);
            let big_cb = std::ptr::read_unaligned(big as *const *mut ControlBlock);
            assert_eq!((*big_cb).is_inline, 0);
            (*big_cb).ref_strong.store(-1, Ordering::Release);
            control_block_release_target(big_cb);
            assert_eq!((*big_cb).object.load(Ordering::Acquire), 0);
            assert_eq!(control_block_release(big_cb), 0);
        }
    }

    #[test]
    fn vccorlib_exception_and_type_helpers() {
        unsafe {
            let msg = rust_to_hstring("boom message").unwrap();
            let excp = create_exception_with_message(E_ACCESSDENIED, msg);
            let _ = WindowsDeleteString(msg);
            assert!(!excp.is_null());
            assert_eq!((*excp).inner.hr, E_ACCESSDENIED);

            let got_msg = exception_get_message(excp);
            assert_eq!(hstring_to_rust(got_msg), "boom message");
            let _ = WindowsDeleteString(got_msg);

            let mut cls_name = 0usize;
            assert_eq!(exception_get_runtime_class_name(excp as *mut c_void, &mut cls_name), S_OK);
            assert_eq!(hstring_to_rust(cls_name), "Platform.AccessDeniedException");
            let _ = WindowsDeleteString(cls_name);

            assert_eq!(exception_release(excp as *mut c_void), 0);

            // Platform::Type
            let name_w = strings::to_wide_z("Windows.Foundation.Uri");
            let desc = AbiTypeDescriptor {
                name: name_w.as_ptr(),
                type_id: 1,
            };
            let ty = abi_make_type_id(&desc) as *mut PlatformType;
            assert!(!ty.is_null());
            assert_eq!(platform_type_get_type_code(ty), 1);
            let fn_hstr = platform_type_get_full_name(ty);
            assert_eq!(hstring_to_rust(fn_hstr), "Windows.Foundation.Uri");
            let _ = WindowsDeleteString(fn_hstr);
            assert_eq!(platform_type_equals_object(ty, ty), 1);
            assert_eq!(platform_type_release(ty as *mut c_void), 0);
        }
    }

    #[test]
    fn vccorlib_primitive_to_string_and_iids() {
        unsafe {
            let b: u8 = 1;
            let hs = boolean_to_string(&b);
            assert_eq!(hstring_to_rust(hs), "true");
            let _ = WindowsDeleteString(hs);

            let n: i32 = -42;
            let hs = int32_to_string(&n);
            assert_eq!(hstring_to_rust(hs), "-42");
            let _ = WindowsDeleteString(hs);

            let g = IID_IInspectable;
            let hs = guid_to_string(&g);
            assert_eq!(hstring_to_rust(hs), "{af86e2e0-b12d-4c6a-9c5a-d7aa65101e90}");
            let _ = WindowsDeleteString(hs);

            let src_iids = [IID_IInspectable, IID_IStringable];
            let mut copied = 0u32;
            let mut dest: *mut Guid = std::ptr::null_mut();
            assert_eq!(get_iids_fn(2, &mut copied, src_iids.as_ptr(), &mut dest), S_OK);
            assert_eq!(copied, 2);
            assert_eq!(std::ptr::read_unaligned(dest), IID_IInspectable);
            assert_eq!(std::ptr::read_unaligned(dest.add(1)), IID_IStringable);
            crate::misc::ole32::CoTaskMemFree(dest as *mut c_void);
        }
    }

    #[test]
    fn vccorlib_event_source_add_iterate_remove() {
        unsafe {
            // Use a Platform::Type object as a real agile IInspectable delegate target.
            let name_w = strings::to_wide_z("TestDelegate");
            let desc = AbiTypeDescriptor { name: name_w.as_ptr(), type_id: 1 };
            let delegate = abi_make_type_id(&desc);

            let mut src: *mut EventTargetArray = std::ptr::null_mut();
            let mut lock = EventLock { targets_ptr_lock: 0, add_remove_lock: 0 };
            event_source_initialize((&mut src as *mut *mut EventTargetArray) as *mut *mut c_void);
            assert!(src.is_null());

            let tok = event_source_add(&mut src, &mut lock, delegate);
            assert_ne!(tok, 0);
            assert!(!src.is_null());

            let snap = event_source_get_target_array(src, &mut lock);
            assert_eq!(event_source_get_target_array_size(snap), 1);
            let mut out_tok = 0i64;
            let resolved = event_source_get_target_array_event(snap, 0, &IID_IInspectable, &mut out_tok);
            assert!(!resolved.is_null());
            assert_eq!(out_tok, tok);
            com_call_release(resolved);
            com_call_release(snap as *mut c_void);

            event_source_remove(&mut src, &mut lock, tok);
            assert!(src.is_null());
            event_source_uninitialize((&mut src as *mut *mut EventTargetArray) as *mut *mut c_void);
            com_call_release(delegate);
        }
    }
}
