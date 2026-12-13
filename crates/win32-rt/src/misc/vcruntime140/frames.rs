//! Win64 C++ exception registrations adapted from Wine 12.0-rc2
//! dlls/msvcrt/{except.c,msvcrt.h,cppexcept.h,cxx.h}.
//! Copyright 2000-2001 Jon Griffiths, 2002 Alexandre Julliard,
//! 2004 Dimitrie O. Paun, 2005 Juan Lang, 2012 Piotr Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{__current_exception, __current_exception_context, __processing_throw, ptd_ptr};
use crate::kernel32::memory::inaccessible;
use crate::unwind::{ExceptionRecord, CXX_EXCEPTION};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{self, addr_of, addr_of_mut};

#[repr(C)]
struct FrameInfo {
    object: *const c_void,
    next: *mut FrameInfo,
}

#[repr(C)]
pub(crate) struct CxxFrameInfo {
    frame: FrameInfo,
    saved_record: *mut c_void,
    saved_context: *mut c_void,
}

#[repr(C)]
struct ThrowInfo {
    flags: u32,
    destructor: i32,
    custom_handler: i32,
    type_table: i32,
}

const _: () = assert!(size_of::<FrameInfo>() == 16);
const _: () = assert!(size_of::<CxxFrameInfo>() == 32);
const _: () = assert!(size_of::<ThrowInfo>() == 16);
const TYPE_FLAG_WINRT: u32 = 0x10;
const NO_RECORD: *mut c_void = usize::MAX as *mut c_void;
const RECORD_HEADER: usize = offset_of!(ExceptionRecord, information);

fn accessible<T>(p: *const T, write: bool) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), write).is_none()
}

// MSVC 14.16 risctrnsctrl.cpp and vcruntime_internal.h define separate
// image bases for HandlerType and CatchableType RVAs. These four accessors
// are UCRT/legacy exports, while the VCRT handlers set the same PTD fields.
pub unsafe extern "win64" fn _GetImageBase() -> usize {
    ptd_ptr().add(0x60).cast::<usize>().read_unaligned()
}

pub unsafe extern "win64" fn _SetImageBase(base: usize) {
    ptd_ptr().add(0x60).cast::<usize>().write_unaligned(base);
}

pub unsafe extern "win64" fn _GetThrowImageBase() -> usize {
    ptd_ptr().add(0x68).cast::<usize>().read_unaligned()
}

pub unsafe extern "win64" fn _SetThrowImageBase(base: usize) {
    ptd_ptr().add(0x68).cast::<usize>().write_unaligned(base);
}

pub(crate) unsafe fn set_handler_bases(image: u64, record: *const ExceptionRecord) {
    _SetImageBase(image as usize);
    _SetThrowImageBase(exception_args(record).map_or(0, |args| args[3] as usize));
}

/// The head is part of the VCRT per-thread data. Each node is supplied by
/// the caller and remains live until unlinked, including across guest calls.
unsafe fn head_link() -> *mut *mut FrameInfo {
    ptd_ptr().add(0x58).cast()
}

/// Return the link pointing at a matching node. Remember a node at each
/// power of two to detect a cycle without allocating during exception cleanup.
unsafe fn find_link(
    matches: impl Fn(*mut FrameInfo) -> bool,
) -> Result<Option<*mut *mut FrameInfo>, ()> {
    let mut link = head_link();
    let mut checkpoint = ptr::null_mut();
    let mut visited = 0usize;
    loop {
        let node = link.read_unaligned();
        if node.is_null() {
            return Ok(None);
        }
        if !accessible(node, false) {
            return Err(());
        }
        if node == checkpoint {
            log::warn!("cycle in C++ exception frame chain");
            return Err(());
        }
        if matches(node) {
            return Ok(Some(link));
        }
        visited += 1;
        if visited.is_power_of_two() {
            checkpoint = node;
        }
        link = addr_of_mut!((*node).next);
    }
}

pub unsafe extern "win64" fn _CreateFrameInfo(
    frame: *mut c_void,
    object: *const c_void,
) -> *mut c_void {
    let node = frame.cast::<FrameInfo>();
    if !accessible(node, true) || !matches!(find_link(|p| p == node), Ok(None)) {
        return ptr::null_mut();
    }
    let head = head_link();
    node.write_unaligned(FrameInfo {
        object,
        next: head.read_unaligned(),
    });
    head.write_unaligned(node);
    frame
}

unsafe fn unlink_frame(frame: *mut FrameInfo) -> bool {
    let Ok(Some(link)) = find_link(|p| p == frame) else {
        return false;
    };
    if !accessible(link, true) {
        return false;
    }
    link.write_unaligned(addr_of!((*frame).next).read_unaligned());
    true
}

pub unsafe extern "win64" fn _FindAndUnlinkFrame(frame: *mut c_void) {
    if !frame.is_null() {
        unlink_frame(frame.cast());
    }
}

pub unsafe extern "win64" fn _IsExceptionObjectToBeDestroyed(object: *const c_void) -> i32 {
    let found = find_link(|node| addr_of!((*node).object).read_unaligned() == object);
    i32::from(matches!(found, Ok(None)))
}

/// Read only the four active parameters. The rest of a caller's
/// EXCEPTION_RECORD may be uninitialized.
pub(crate) unsafe fn exception_args(record: *const ExceptionRecord) -> Option<[u64; 4]> {
    if record.is_null()
        || inaccessible(
            record as usize,
            RECORD_HEADER + size_of::<[u64; 4]>(),
            false,
        )
        .is_some()
        || addr_of!((*record).code).read_unaligned() != CXX_EXCEPTION
        || addr_of!((*record).number_parameters).read_unaligned() != 4
    {
        return None;
    }
    let args = addr_of!((*record).information)
        .cast::<[u64; 4]>()
        .read_unaligned();
    (0x1993_0520..=0x1993_0522)
        .contains(&args[0])
        .then_some(args)
}

pub unsafe extern "win64" fn __CxxQueryExceptionSize() -> u32 {
    // Size of ThrowInfo, which uses 32-bit image-relative fields even on Win64.
    size_of::<ThrowInfo>() as u32
}

// MSVC 14.16 ehhelpers.cpp and ehhelpers.h. A C++ exception escaping a
// cleanup is fatal. Managed exceptions supersede one outstanding C++ throw.
unsafe fn fatal_during_unwind(code: u32) -> bool {
    const CLR_EXCEPTION: u32 = 0xE043_4F4D;
    const CLR_EXCEPTION_V4: u32 = 0xE043_4352;
    let count = __processing_throw();
    if code == CXX_EXCEPTION {
        count.write_unaligned(0);
        return true;
    }
    if matches!(code, CLR_EXCEPTION | CLR_EXCEPTION_V4) {
        let pending = count.read_unaligned();
        if pending > 0 {
            count.write_unaligned(pending - 1);
        }
    }
    false
}

pub unsafe extern "win64" fn __FrameUnwindFilter(pointers: *mut c_void) -> i32 {
    let slot = pointers.cast::<*const u32>();
    if accessible(slot, false) {
        let code = slot.read_unaligned(); // EXCEPTION_RECORD starts with ExceptionCode.
        if accessible(code, false) && fatal_during_unwind(code.read_unaligned()) {
            super::__std_terminate();
        }
    }
    0 // EXCEPTION_CONTINUE_SEARCH
}

/// The MSVC 14.16 ehhelpers.h interface distinguishes a WinRT payload from
/// an ordinary std::bad_alloc. Wine's cpp.c stores the WinRT metadata pointer
/// in the slot immediately preceding the thrown interface.
pub unsafe extern "win64" fn __GetPlatformExceptionInfo(is_bad_alloc: *mut i32) -> *mut c_void {
    if !accessible(is_bad_alloc, true) {
        return ptr::null_mut();
    }
    is_bad_alloc.write_unaligned(0);
    let record = __current_exception().read_unaligned();
    let Some([_, object, info, _]) = exception_args(record.cast()) else {
        return ptr::null_mut();
    };
    let info = info as *const ThrowInfo;
    if !accessible(info, false) {
        return ptr::null_mut();
    }
    if addr_of!((*info).flags).read_unaligned() & TYPE_FLAG_WINRT == 0 {
        let mut ep = [record, ptr::null_mut()];
        let found = crate::ucrt::cxx::is_bad_alloc(ep.as_mut_ptr().cast());
        is_bad_alloc.write_unaligned(i32::from(found));
        return ptr::null_mut();
    }
    let slot = object as *const usize;
    if !accessible(slot, false) {
        return ptr::null_mut();
    }
    let Some(prefix) = slot.read_unaligned().checked_sub(size_of::<usize>()) else {
        return ptr::null_mut();
    };
    let prefix = prefix as *const *mut c_void;
    if accessible(prefix, false) {
        prefix.read_unaligned()
    } else {
        ptr::null_mut()
    }
}

pub unsafe extern "win64" fn __CxxDetectRethrow(pointers: *mut c_void) -> i32 {
    let slot = pointers.cast::<*mut c_void>();
    if !accessible(slot, false) {
        return 0;
    }
    let record = slot.read_unaligned();
    if record.is_null() {
        return 0;
    }
    let current = __current_exception().read_unaligned();
    // The exported Wine predicate substitutes the current record when the
    // incoming C++ record has ThrowInfo. Otherwise it compares identities.
    if exception_args(record.cast()).is_some_and(|args| args[2] != 0) {
        if !accessible(slot, true) {
            return 0;
        }
        slot.write_unaligned(current);
        return 1;
    }
    i32::from(record == current)
}

// The legacy msvcrt export takes just the record, as in Wine's except.c.
pub(crate) unsafe extern "win64" fn destruct_exception_object(record: *const ExceptionRecord) {
    let Some([_, object, info, base]) = exception_args(record) else {
        return;
    };
    if object == 0 || info == 0 {
        return;
    }
    // A guest exception_ptr copy has separate heap storage. Claim it
    // before any reentrant callback and release it even if the metadata
    // has become unreadable. A normal guest throw stays caller-owned.
    let copied = crate::ucrt::cxx::take_exception_copy(object as usize, info as usize);
    let info = info as *const ThrowInfo;
    if accessible(info, false) {
        destroy_exception_contents(object, info, base);
    }
    if copied {
        crate::ucrt::heap::free(object as *mut c_void);
    }
}

unsafe fn destroy_exception_contents(object: u64, info: *const ThrowInfo, base: u64) {
    let destructor = addr_of!((*info).destructor).read_unaligned();
    if destructor != 0 {
        // Builtin throw slabs can hold a negative text displacement.
        let Some(address) = base.checked_add_signed(i64::from(destructor)) else {
            log::warn!("invalid C++ exception destructor RVA");
            return;
        };
        if inaccessible(address as usize, 1, false).is_some()
            || crate::is_unregistered_host_text(address as usize)
        {
            log::warn!("inaccessible C++ exception destructor");
            return;
        }
        crate::call_guest8(address as usize, object, 0, 0, 0, 0, 0, 0, 0);
    } else if addr_of!((*info).flags).read_unaligned() & TYPE_FLAG_WINRT != 0 {
        // The thrown value is a pointer to the IUnknown pointer.
        let slot = object as *const *mut c_void;
        if accessible(slot, false) {
            let unknown = slot.read_unaligned();
            let vtable = unknown.cast::<*const [usize; 3]>();
            if accessible(vtable, false) && accessible(vtable.read_unaligned(), false) {
                crate::com::com_call_release(unknown);
            }
        }
    }
}

pub unsafe extern "win64" fn __DestructExceptionObject(
    record: *mut ExceptionRecord,
    _throw_not_allowed: u8,
) {
    // MSVC ehhelpers.h declares a second BOOLEAN parameter. Only normal
    // destructor returns are supported across the Rust call_guest8 barrier.
    destruct_exception_object(record);
}

pub unsafe extern "win64" fn __CxxRegisterExceptionObject(
    pointers: *mut c_void,
    storage: *mut c_void,
) -> i32 {
    let frame = storage.cast::<CxxFrameInfo>();
    if !accessible(frame, true)
        || (!pointers.is_null() && !accessible(pointers.cast::<[*mut c_void; 2]>(), false))
    {
        return 0;
    }
    let ep = pointers.cast::<*mut c_void>();
    let record = if ep.is_null() {
        ptr::null_mut()
    } else {
        ep.read_unaligned()
    };
    let saved_record = addr_of_mut!((*frame).saved_record);
    let saved_context = addr_of_mut!((*frame).saved_context);
    if record.is_null() {
        // A no-record registration touches only the two saved fields.
        saved_record.write_unaligned(NO_RECORD);
        saved_context.write_unaligned(NO_RECORD);
        return 1;
    }

    let context = ep.add(1).read_unaligned();
    let rec = record.cast::<ExceptionRecord>();
    if inaccessible(rec as usize, RECORD_HEADER + size_of::<[u64; 2]>(), false).is_some() {
        return 0;
    }
    let object = if addr_of!((*rec).number_parameters).read_unaligned() >= 2 {
        addr_of!((*rec).information)
            .cast::<*const c_void>()
            .add(1)
            .read_unaligned()
    } else {
        ptr::null()
    };
    if _CreateFrameInfo(storage, object).is_null() {
        return 0;
    }
    saved_record.write_unaligned(__current_exception().read_unaligned());
    saved_context.write_unaligned(__current_exception_context().read_unaligned());
    __current_exception().write_unaligned(record);
    __current_exception_context().write_unaligned(context);
    1
}

pub unsafe extern "win64" fn __CxxUnregisterExceptionObject(storage: *mut c_void, in_use: i32) {
    let frame = storage.cast::<CxxFrameInfo>();
    if !accessible(frame, false) {
        return;
    }
    let previous = addr_of!((*frame).saved_record).read_unaligned();
    if previous == NO_RECORD || !unlink_frame(addr_of_mut!((*frame).frame)) {
        return;
    }
    let context = addr_of!((*frame).saved_context).read_unaligned();
    if in_use == 0 {
        let current = __current_exception()
            .read_unaligned()
            .cast::<ExceptionRecord>();
        if let Some([_, object, _, _]) = exception_args(current) {
            if _IsExceptionObjectToBeDestroyed(object as *const c_void) != 0 {
                // The callback still sees this record as current, but its own
                // registration is gone. No Rust borrow spans the guest call.
                destruct_exception_object(current);
            }
        }
    }
    __current_exception().write_unaligned(previous);
    __current_exception_context().write_unaligned(context);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(16))]
    struct Bytes<const N: usize>([u8; N]);

    impl<const N: usize> Bytes<N> {
        fn odd<T>(&mut self) -> *mut T {
            assert!(N > size_of::<T>());
            unsafe { self.0.as_mut_ptr().add(1).cast() }
        }
    }

    thread_local! {
        static CALLBACK: std::cell::Cell<[u64; 4]> = const { std::cell::Cell::new([0; 4]) };
    }

    // Match the runtime's eight integer argument callback bridge exactly.
    unsafe extern "win64" fn observe(
        object: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        CALLBACK.set([
            CALLBACK.get()[0] + 1,
            object,
            __current_exception().read_unaligned() as u64,
            __current_exception_context().read_unaligned() as u64,
        ]);
        1
    }

    fn observer() -> usize {
        CALLBACK.set([0; 4]);
        let address = observe as *const () as usize;
        crate::register_native_va(address as u64, address);
        address
    }

    #[test]
    fn handler_and_throw_image_bases_are_independent_per_thread() {
        unsafe {
            let previous = (_GetImageBase(), _GetThrowImageBase());
            let mut rec: ExceptionRecord = std::mem::zeroed();
            rec.code = CXX_EXCEPTION;
            rec.number_parameters = 4;
            rec.information[0] = 0x1993_0520;
            rec.information[3] = 0x5678_90AB_CDEF;
            set_handler_bases(0x1234_5678_9012, &rec);
            assert_eq!(_GetImageBase(), 0x1234_5678_9012);
            assert_eq!(_GetThrowImageBase(), 0x5678_90AB_CDEF);
            let other = std::thread::spawn(|| {
                let before = (_GetImageBase(), _GetThrowImageBase());
                _SetImageBase(0xABCD);
                _SetThrowImageBase(0xEF01);
                before
            })
            .join()
            .unwrap();
            assert_eq!(other, (0, 0));
            assert_eq!(_GetImageBase(), 0x1234_5678_9012);
            assert_eq!(_GetThrowImageBase(), 0x5678_90AB_CDEF);
            set_handler_bases(0xABCF, ptr::null());
            assert_eq!((_GetImageBase(), _GetThrowImageBase()), (0xABCF, 0));
            _SetImageBase(previous.0);
            _SetThrowImageBase(previous.1);
        }
    }

    #[test]
    fn frame_links_are_thread_local_and_tolerate_non_lifo_removal() {
        unsafe {
            let mut nodes = Bytes([0xCC; 50]);
            let a = nodes.odd::<FrameInfo>();
            let b = a.add(1);
            let c = a.add(2);
            let object = a.cast::<c_void>();
            let other = b.cast::<c_void>();
            let previous = head_link().read_unaligned();
            assert!(_CreateFrameInfo(ptr::null_mut(), object).is_null());
            assert_eq!(_CreateFrameInfo(a.cast(), object), a.cast());
            assert_eq!(_CreateFrameInfo(b.cast(), other), b.cast());
            assert_eq!(_CreateFrameInfo(c.cast(), object), c.cast());
            assert!(_CreateFrameInfo(c.cast(), other).is_null());
            assert_eq!(head_link().read_unaligned(), c);
            assert_eq!(addr_of!((*c).next).read_unaligned(), b);
            assert_eq!(_IsExceptionObjectToBeDestroyed(object), 0);
            let addr = object as usize;
            assert_eq!(
                std::thread::spawn(move || _IsExceptionObjectToBeDestroyed(addr as *const c_void))
                    .join()
                    .unwrap(),
                1
            );
            _FindAndUnlinkFrame(b.cast());
            _FindAndUnlinkFrame(b.cast());
            assert_eq!(addr_of!((*c).next).read_unaligned(), a);
            assert_eq!(_IsExceptionObjectToBeDestroyed(other), 1);
            _FindAndUnlinkFrame(c.cast());
            assert_eq!(_IsExceptionObjectToBeDestroyed(object), 0);
            _FindAndUnlinkFrame(a.cast());
            assert_eq!(head_link().read_unaligned(), previous);
            assert_eq!(_IsExceptionObjectToBeDestroyed(object), 1);
            assert_eq!((nodes.0[0], nodes.0[49]), (0xCC, 0xCC));
        }
    }

    #[test]
    fn nested_registrations_restore_context_and_destroy_only_the_last_reference() {
        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(None);
            let previous = __current_exception().read_unaligned();
            let previous_context = __current_exception_context().read_unaligned();
            let mut info = Bytes([0; 17]);
            let ti = info.odd::<ThrowInfo>();
            assert_eq!(__CxxQueryExceptionSize(), 16);
            addr_of_mut!((*ti).destructor).write_unaligned(-8);
            let mut object = 42u32;
            let object_va = addr_of_mut!(object) as u64;
            let mut rec: ExceptionRecord = std::mem::zeroed();
            rec.code = CXX_EXCEPTION;
            rec.number_parameters = 4;
            rec.information[..4].copy_from_slice(&[
                0x1993_0520,
                object_va,
                ti as u64,
                observer() as u64 + 8,
            ]);
            let mut records = Bytes([0; 305]);
            let outer = records.odd::<ExceptionRecord>();
            let inner = outer.add(1);
            outer.write_unaligned(rec);
            inner.write_unaligned(rec);
            let mut ep = Bytes([0; 17]);
            let slots = ep.odd::<[*mut c_void; 2]>();
            let mut frames = Bytes([0xBB; 66]);
            let first = frames.odd::<CxxFrameInfo>();
            let second = first.add(1);
            let mut ctx = [0u8; 2];
            let ctx1 = ctx.as_mut_ptr().cast::<c_void>();
            let ctx2 = ctx.as_mut_ptr().add(1).cast::<c_void>();

            slots.write_unaligned([outer.cast(), ctx1]);
            assert_eq!(__CxxRegisterExceptionObject(slots.cast(), first.cast()), 1);
            slots.write_unaligned([inner.cast(), ctx2]);
            assert_eq!(__CxxRegisterExceptionObject(slots.cast(), second.cast()), 1);
            assert_eq!(
                addr_of!((*second).saved_record).read_unaligned(),
                outer.cast()
            );
            assert_eq!(addr_of!((*second).saved_context).read_unaligned(), ctx1);
            assert_eq!(__current_exception_context().read_unaligned(), ctx2);

            slots.write_unaligned([outer.cast(), ctx1]);
            assert_eq!(__CxxDetectRethrow(slots.cast()), 1);
            assert_eq!(slots.read_unaligned(), [inner.cast(), ctx1]);
            __CxxUnregisterExceptionObject(second.cast(), 0);
            assert_eq!(CALLBACK.get()[0], 0);
            assert_eq!(__current_exception().read_unaligned(), outer.cast());
            assert_eq!(__current_exception_context().read_unaligned(), ctx1);
            __CxxUnregisterExceptionObject(first.cast(), 0);
            assert_eq!(CALLBACK.get(), [1, object_va, outer as u64, ctx1 as u64]);
            assert_eq!(__current_exception().read_unaligned(), previous);
            assert_eq!(
                __current_exception_context().read_unaligned(),
                previous_context
            );

            // Re-throw retains ownership even if this was the final registration.
            assert_eq!(__CxxRegisterExceptionObject(slots.cast(), first.cast()), 1);
            __CxxUnregisterExceptionObject(first.cast(), 1);
            assert_eq!(CALLBACK.get()[0], 1);
            assert_eq!((frames.0[0], frames.0[65]), (0xBB, 0xBB));
        }
    }

    #[test]
    fn empty_or_invalid_registrations_leave_thread_state_alone() {
        unsafe {
            let previous = __current_exception().read_unaligned();
            let context = __current_exception_context().read_unaligned();
            let mut empty = Bytes([0xCC; 34]);
            let frame = empty.odd::<CxxFrameInfo>();
            assert_eq!(
                __CxxRegisterExceptionObject(ptr::null_mut(), frame.cast()),
                1
            );
            assert_eq!(addr_of!((*frame).saved_record).read_unaligned(), NO_RECORD);
            assert_eq!(addr_of!((*frame).saved_context).read_unaligned(), NO_RECORD);
            __CxxUnregisterExceptionObject(frame.cast(), 0);
            assert_eq!(&empty.0[..17], &[0xCC; 17]);
            assert_eq!(
                __CxxRegisterExceptionObject(ptr::null_mut(), ptr::null_mut()),
                0
            );
            assert_eq!(__CxxDetectRethrow(ptr::null_mut()), 0);
            let mut bad = [NO_RECORD, ptr::null_mut()];
            assert_eq!(
                __CxxRegisterExceptionObject(bad.as_mut_ptr().cast(), frame.cast()),
                0
            );
            assert_eq!(__CxxDetectRethrow(bad.as_mut_ptr().cast()), 0);
            assert_eq!(__current_exception().read_unaligned(), previous);
            assert_eq!(__current_exception_context().read_unaligned(), context);
        }
    }

    #[test]
    fn unwind_filter_preserves_seh_and_accounts_for_superseded_throws() {
        unsafe {
            let processing = __processing_throw();
            let saved = processing.read_unaligned();
            let mut record = Bytes([0u8; 5]);
            let code = record.odd::<u32>();
            let mut pair = Bytes([0u8; 17]);
            let slot = pair.odd::<*mut u32>();
            slot.write_unaligned(code);
            processing.write_unaligned(2);
            assert_eq!(__FrameUnwindFilter(ptr::null_mut()), 0);
            for (exception, expected) in [
                (0xC000_0005, 2),
                (0xE043_4F4D, 1),
                (0xE043_4352, 0),
                (0xE043_4352, 0),
            ] {
                code.write_unaligned(exception);
                assert_eq!(__FrameUnwindFilter(slot.cast()), 0);
                assert_eq!(processing.read_unaligned(), expected);
            }
            processing.write_unaligned(3);
            assert!(fatal_during_unwind(CXX_EXCEPTION));
            assert_eq!(processing.read_unaligned(), 0);
            processing.write_unaligned(saved);
        }
    }

    #[test]
    fn platform_exception_info_reports_winrt_or_bad_alloc_from_the_active_record() {
        #[repr(C)]
        struct Metadata {
            info: ThrowInfo,
            table: [i32; 2],
            catchable: [i32; 7],
            descriptor: [u8; 48],
        }
        unsafe {
            let mut metadata = Metadata {
                info: ThrowInfo {
                    flags: 0,
                    destructor: 0,
                    custom_handler: 0,
                    type_table: offset_of!(Metadata, table) as i32,
                },
                table: [1, offset_of!(Metadata, catchable) as i32],
                catchable: [0, offset_of!(Metadata, descriptor) as i32, 0, -1, 0, 8, 0],
                descriptor: [0; 48],
            };
            let name = b".?AVbad_alloc@std@@\0";
            metadata.descriptor[16..16 + name.len()].copy_from_slice(name);
            let mut payload = [0xAAu8; 8];
            let extra = payload.as_mut_ptr().cast::<c_void>();
            let mut interface = [extra, ptr::null_mut()];
            let mut value = interface.as_mut_ptr().add(1);
            let mut rec: ExceptionRecord = std::mem::zeroed();
            rec.code = CXX_EXCEPTION;
            rec.number_parameters = 4;
            rec.information[..4].copy_from_slice(&[
                0x1993_0520,
                addr_of_mut!(value) as u64,
                addr_of_mut!(metadata.info) as u64,
                addr_of_mut!(metadata) as u64,
            ]);
            let mut out = Bytes([0xCC; 6]);
            let flag = out.odd::<i32>();
            let mut ep = [addr_of_mut!(rec).cast::<c_void>(), ptr::null_mut()];
            let mut frame = std::mem::MaybeUninit::<CxxFrameInfo>::uninit();
            assert_eq!(
                __CxxRegisterExceptionObject(ep.as_mut_ptr().cast(), frame.as_mut_ptr().cast()),
                1
            );
            assert!(__GetPlatformExceptionInfo(ptr::null_mut()).is_null());
            assert!(__GetPlatformExceptionInfo(flag).is_null());
            assert_eq!(flag.read_unaligned(), 1);
            addr_of_mut!(metadata.descriptor[20]).write(b'X');
            assert!(__GetPlatformExceptionInfo(flag).is_null());
            assert_eq!(flag.read_unaligned(), 0);
            addr_of_mut!(metadata.info.flags).write(TYPE_FLAG_WINRT);
            flag.write_unaligned(-1);
            assert_eq!(__GetPlatformExceptionInfo(flag), extra);
            assert_eq!(flag.read_unaligned(), 0);
            addr_of_mut!(value).write(ptr::null_mut());
            assert!(__GetPlatformExceptionInfo(flag).is_null());
            assert_eq!((out.0[0], out.0[5]), (0xCC, 0xCC));
            __CxxUnregisterExceptionObject(frame.as_mut_ptr().cast(), 1);
        }
    }

    #[test]
    fn winrt_exception_releases_iunknown_only_for_valid_win64_records() {
        unsafe {
            let _guard = crate::tests::install_test_guest_dispatcher(None);
            let table = [0usize, 0, observer()];
            let mut unknown = table.as_ptr();
            let mut value = addr_of_mut!(unknown);
            let info = ThrowInfo {
                flags: TYPE_FLAG_WINRT,
                destructor: 0,
                custom_handler: 0,
                type_table: 0,
            };
            let mut rec: ExceptionRecord = std::mem::zeroed();
            rec.code = CXX_EXCEPTION;
            rec.number_parameters = 4;
            rec.information[..4].copy_from_slice(&[
                0x1993_0522,
                addr_of_mut!(value) as u64,
                addr_of!(info) as u64,
                0,
            ]);
            __DestructExceptionObject(ptr::null_mut(), 1);
            for (field, count) in [(0x1993_051F, 4), (0x1993_0520, 3), (0x1993_0522, 5)] {
                let mut invalid = rec;
                invalid.information[0] = field;
                invalid.number_parameters = count;
                __DestructExceptionObject(&mut invalid, 1);
            }
            assert_eq!(CALLBACK.get()[0], 0);
            __DestructExceptionObject(&mut rec, 0);
            assert_eq!(&CALLBACK.get()[..2], &[1, value as u64]);
        }
    }
}
