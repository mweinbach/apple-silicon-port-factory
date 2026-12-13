//! `vcruntime140.dll` — MSVC C/C++ runtime primitives, RTTI (`__RTDynamicCast`,
//! `__std_type_info_*`), `std::exception` copy/destroy, `_CxxThrowException`,
//! `__C_specific_handler`, and `__CxxFrameHandler3`.
//!
//! CRT helpers adapted from Wine 12.0-rc2 dlls/vcruntime140/{vcruntime140.spec,misc.c}
//! and dlls/msvcrt/{cpp.c,except.c,exit.c,handler4.c,msvcrt.h,undname.c}.
//! Copyright 2000-2001 Jon Griffiths, 1999, 2002-2005 Alexandre Julliard, 2004 Dimitrie O. Paun,
//! 2004 Eric Pouech, 2005 Juan Lang, 2015 Martin Storsjo, 2020 Piotr Caban.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::Export;
use crate::ucrt::cxx::{
    InvalidException, RttiFailure, displacement, read_record, same_descriptor, throw_rtti_failure,
};
use crate::unwind::{
    CXX_EXCEPTION, Context, DispatcherContext, EXCEPTION_EXIT_UNWIND, EXCEPTION_NONCONTINUABLE,
    EXCEPTION_TARGET_UNWIND, EXCEPTION_UNWINDING, ExceptionRecord, RaiseException, RtlPcToFileHeader,
    RtlUnwindEx,
};
use std::ffi::{CStr, c_char, c_void};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

pub static EXTRA_EXPORTS: &[Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// The VC14 hooks have void return and take the module instance by value.
// Report the real entry and return events only to the local trace sink.
pub unsafe extern "win64" fn __telemetry_main_invoke_trigger(instance: *mut c_void) {
    log::trace!(target: "vcruntime", "main entered in {instance:p}");
}

pub unsafe extern "win64" fn __telemetry_main_return_trigger(instance: *mut c_void) {
    log::trace!(target: "vcruntime", "main returned in {instance:p}");
}

// VC 14.16 crt/src/vcruntime/undname.cxx declares unsigned short flags
// for the six-argument form and unsigned long for the extended form.
// @exports __unDName __unDNameEx
pub use crate::ucrt::undname::{__unDName, __unDNameEx};

// The Win64 /GS entry receives the failing cookie in RCX. The shared
// fast-fail path looks up the guest caller by the export address.
// @exports __report_gsfailure
pub use crate::msvcrt::startup::__report_gsfailure;

// The MSVC 14.16 vcruntime_internal.h desktop API declarations match
// Kernel32 exactly on Win64, including the reserved LoadLibraryEx handle.
// @exports __vcrt_GetModuleFileNameW __vcrt_GetModuleHandleW __vcrt_LoadLibraryExW
pub use crate::kernel32::module::{
    GetModuleFileNameW as __vcrt_GetModuleFileNameW, GetModuleHandleW as __vcrt_GetModuleHandleW,
    LoadLibraryExW as __vcrt_LoadLibraryExW,
};

pub unsafe extern "win64" fn __vcrt_InitializeCriticalSectionEx(
    cs: *mut crate::sync::CriticalSection,
    spin_count: u32,
    flags: u32,
) -> i32 {
    if cs.is_null() {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    crate::sync::InitializeCriticalSectionEx(cs, spin_count, flags)
}

// ---------------------------------------------------------------------------
// Memory and string primitives (`0x180001270..0x18000cb90`)
// ---------------------------------------------------------------------------

#[inline(never)]
pub unsafe extern "win64" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    // MSVC x64 vcruntime140!memcpy aliases memmove and tolerates overlapping and unaligned ranges;
    // using `ptr::copy` avoids Rust debug-mode `ub_checks` panics on overlapping guest copies.
    if n != 0 && !dst.is_null() && !src.is_null() {
        std::ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), n);
    }
    dst
}

#[inline(never)]
pub unsafe extern "win64" fn memmove(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    if n != 0 && !dst.is_null() && !src.is_null() {
        std::ptr::copy(src.cast::<u8>(), dst.cast::<u8>(), n);
    }
    dst
}

#[inline(never)]
pub unsafe extern "win64" fn memset(dst: *mut c_void, c: i32, n: usize) -> *mut c_void {
    if n != 0 && !dst.is_null() {
        std::ptr::write_bytes(dst.cast::<u8>(), c as u8, n);
    }
    dst
}

#[inline(never)]
pub unsafe extern "win64" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    if n == 0 || a == b {
        return 0;
    }
    libc::memcmp(a, b, n)
}

#[inline(never)]
pub unsafe extern "win64" fn memchr(s: *const c_void, c: i32, n: usize) -> *mut c_void {
    if n == 0 || s.is_null() {
        return std::ptr::null_mut();
    }
    libc::memchr(s, c, n)
}

pub unsafe extern "win64" fn strchr(s: *const c_char, c: i32) -> *mut c_char {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    libc::strchr(s, c)
}

pub unsafe extern "win64" fn strrchr(s: *const c_char, c: i32) -> *mut c_char {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    libc::strrchr(s, c)
}

pub unsafe extern "win64" fn strstr(haystack: *const c_char, needle: *const c_char) -> *mut c_char {
    if haystack.is_null() || needle.is_null() {
        return std::ptr::null_mut();
    }
    libc::strstr(haystack, needle)
}

pub unsafe extern "win64" fn wcsrchr(s: *const u16, c: u16) -> *mut u16 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    let mut last: *mut u16 = std::ptr::null_mut();
    let mut p = s;
    loop {
        let ch = std::ptr::read_unaligned(p);
        if ch == c {
            last = p as *mut u16;
        }
        if ch == 0 {
            return last;
        }
        p = p.add(1);
    }
}

pub unsafe extern "win64" fn wcschr(s: *const u16, c: u16) -> *mut u16 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    let mut p = s;
    loop {
        let ch = std::ptr::read_unaligned(p);
        if ch == c {
            return p as *mut u16;
        }
        if ch == 0 {
            return std::ptr::null_mut();
        }
        p = p.add(1);
    }
}

pub unsafe extern "win64" fn wcsstr(haystack: *const u16, needle: *const u16) -> *mut u16 {
    if haystack.is_null() || needle.is_null() {
        return std::ptr::null_mut();
    }
    if std::ptr::read_unaligned(needle) == 0 {
        return haystack as *mut u16;
    }
    let mut n_len = 0usize;
    while std::ptr::read_unaligned(needle.add(n_len)) != 0 {
        n_len += 1;
    }
    let mut h = haystack;
    while std::ptr::read_unaligned(h) != 0 {
        let mut matched = true;
        for i in 0..n_len {
            let hc = std::ptr::read_unaligned(h.add(i));
            let nc = std::ptr::read_unaligned(needle.add(i));
            if hc != nc {
                matched = false;
                break;
            }
        }
        if matched {
            return h as *mut u16;
        }
        h = h.add(1);
    }
    std::ptr::null_mut()
}

// ---------------------------------------------------------------------------
// RTTI & std::type_info (`0x1800060dc..0x18000c200`)
// ---------------------------------------------------------------------------

pub(crate) mod legacy_rtti;

/// `__std_type_info_compare` (`0x18000c0b0`): pointer equality fast-path, else
/// compares the decorated names starting at `+9` (after the leading `.` of
/// `_TypeDescriptor.name` at `+8`).
pub unsafe extern "win64" fn __std_type_info_compare(lhs: *const u8, rhs: *const u8) -> i32 {
    if lhs == rhs {
        return 0;
    }
    if lhs.is_null() || rhs.is_null() {
        return if lhs < rhs { -1 } else { 1 };
    }
    libc::strcmp(lhs.add(9) as *const c_char, rhs.add(9) as *const c_char)
}

/// `__std_type_info_hash`: FNV-1a 64-bit hash of the decorated type name (`data + 9`).
pub unsafe extern "win64" fn __std_type_info_hash(data: *const u8) -> usize {
    if data.is_null() {
        return 0;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut p = data.add(9);
    while *p != 0 {
        hash ^= *p as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        p = p.add(1);
    }
    (hash ^ (hash >> 32)) as usize
}

// The demangled names and the module's SLIST must use the same allocation layout.
// @exports __std_type_info_name __std_type_info_destroy_list
pub use crate::ucrt::cxx::{__std_type_info_destroy_list, __std_type_info_name};

/// `__AdjustPointer` (`0x180007290`): applies a `PMD { mdisp, pdisp, vdisp }`
/// member/virtual-base displacement to `obj`.
pub unsafe extern "win64" fn __AdjustPointer(obj: *mut u8, pmd: *const [i32; 3]) -> *mut u8 {
    if obj.is_null() || pmd.is_null() {
        return obj;
    }
    // Use the same checked PMD walk as RTTI casts and C++ catch copies.
    read_record(pmd as usize)
        .and_then(|offsets| crate::ucrt::cxx::adjust_pointer(obj as usize, offsets))
        .map_or(ptr::null_mut(), |address| address as *mut u8)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RttiCompleteObjectLocator {
    signature: u32,
    offset: u32,
    cd_offset: u32,
    p_type_descriptor: i32,
    p_class_descriptor: i32,
    p_self: i32,
}

/// The complete object locator is stored immediately before the first vtable
/// slot. Check each indirection before reading the potentially unaligned data.
unsafe fn locator_address(object: usize) -> Result<usize, InvalidException> {
    let table = read_record::<usize>(object)?;
    let slot = table.checked_sub(size_of::<usize>()).ok_or(InvalidException)?;
    let locator = read_record::<usize>(slot)?;
    (locator != 0).then_some(locator).ok_or(InvalidException)
}

unsafe fn rtti_locator(object: usize) -> Result<(RttiCompleteObjectLocator, usize), InvalidException> {
    let address = locator_address(object)?;
    let [signature, offset, cd_offset, ty, hierarchy] = read_record::<[u32; 5]>(address)?;
    // Older complete object locators have no self-RVA after the first 20 bytes.
    let (p_self, base) = if signature == 0 {
        let mut module = ptr::null_mut();
        RtlPcToFileHeader(address as *const c_void, &mut module);
        (0, module as usize)
    } else {
        let rva = read_record::<i32>(displacement(address, 20)?)?;
        let base = address.checked_add_signed(-(rva as isize)).ok_or(InvalidException)?;
        (rva, base)
    };
    if base == 0 {
        return Err(InvalidException);
    }
    Ok((RttiCompleteObjectLocator {
        signature,
        offset,
        cd_offset,
        p_type_descriptor: ty as i32,
        p_class_descriptor: hierarchy as i32,
        p_self,
    }, base))
}

// The complete-object offset and construction displacement are relative
// to the input vfptr. A nonzero VfDelta locates the source subobject, and
// must not be subtracted a second time when finding the complete object.
unsafe fn complete_object(
    vfptr: usize,
    offset: u32,
    cd_offset: u32,
) -> Result<usize, InvalidException> {
    let object = vfptr.checked_sub(offset as usize).ok_or(InvalidException)?;
    let delta = if cd_offset == 0 {
        0
    } else {
        let slot = vfptr.checked_sub(cd_offset as usize).ok_or(InvalidException)?;
        read_record::<i32>(slot)?
    };
    object
        .checked_add_signed(-(delta as isize))
        .filter(|&address| address != 0)
        .ok_or(InvalidException)
}

pub unsafe extern "win64" fn __RTCastToVoid(object: *mut c_void) -> *mut c_void {
    cast_to_void(object, throw_rtti_failure)
}

type RaiseRttiFailure = unsafe fn(RttiFailure) -> !;

unsafe fn cast_to_void(object: *mut c_void, raise: RaiseRttiFailure) -> *mut c_void {
    if object.is_null() {
        return ptr::null_mut();
    }
    let complete = locator_address(object as usize)
        .and_then(|p| read_record::<[u32; 3]>(p))
        .and_then(|[_, offset, cd]| complete_object(object as usize, offset, cd));
    match complete {
        Ok(address) => address as *mut c_void,
        Err(_) => raise(RttiFailure::UnreadableCast),
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RttiClassHierarchyDescriptor {
    signature: u32,
    attributes: u32,
    num_base_classes: u32,
    p_base_class_array: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RttiBaseClassDescriptor {
    p_type_descriptor: i32,
    num_contained_bases: u32,
    where_pmd: [i32; 3],
    attributes: u32,
    // BCD_HASPCHD marks an optional hierarchy RVA immediately after this prefix.
}

mod rtti_cast;
use rtti_cast::dynamic_cast;

/// `__RTDynamicCast` (`0x1800060dc`).
pub unsafe extern "win64" fn __RTDynamicCast(
    inptr: *mut u8,
    vfdelta: i32,
    src_type: *const u8,
    dst_type: *const u8,
    is_reference: i32,
) -> *mut u8 {
    cast_to_type(inptr, vfdelta, src_type, dst_type, is_reference, throw_rtti_failure)
}

unsafe fn cast_to_type(
    inptr: *mut u8,
    vfdelta: i32,
    src_type: *const u8,
    dst_type: *const u8,
    is_reference: i32,
    raise: RaiseRttiFailure,
) -> *mut u8 {
    if inptr.is_null() {
        return ptr::null_mut();
    }
    match dynamic_cast(inptr as usize, vfdelta, src_type as usize, dst_type as usize) {
        Ok(Some(found)) => found as *mut u8,
        Ok(None) if is_reference == 0 => ptr::null_mut(),
        Ok(None) => raise(RttiFailure::BadCast),
        Err(_) => raise(RttiFailure::UnreadableCast),
    }
}

/// `__RTtypeid`: returns the TypeDescriptor for a polymorphic object.
pub unsafe extern "win64" fn __RTtypeid(inptr: *mut u8) -> *const u8 {
    object_type(inptr, throw_rtti_failure)
}

unsafe fn object_type(inptr: *mut u8, raise: RaiseRttiFailure) -> *const u8 {
    if inptr.is_null() {
        raise(RttiFailure::NullTypeId);
    }
    match rtti_locator(inptr as usize)
        .and_then(|(locator, image)| displacement(image, locator.p_type_descriptor))
    {
        Ok(address) => address as *const u8,
        Err(_) => raise(RttiFailure::UnreadableTypeId),
    }
}

#[repr(C)]
pub struct StdExceptionData {
    pub what: *const c_char,
    pub do_free: u8,
}

/// `__std_exception_copy` (`0x180006820`).
pub unsafe extern "win64" fn __std_exception_copy(
    from: *const StdExceptionData,
    to: *mut StdExceptionData,
) {
    if from.is_null() || to.is_null() || ptr::eq(from, to) {
        return;
    }
    let what = ptr::addr_of!((*from).what).read_unaligned();
    let owned = ptr::addr_of!((*from).do_free).read_unaligned() != 0;
    let (message, do_free) = if owned && !what.is_null() {
        let len = CStr::from_ptr(what).to_bytes_with_nul().len();
        let copy = crate::ucrt::heap::malloc(len).cast::<c_char>();
        if !copy.is_null() {
            ptr::copy_nonoverlapping(what, copy, len);
        }
        (copy.cast_const(), u8::from(!copy.is_null()))
    } else {
        (what, 0)
    };
    ptr::addr_of_mut!((*to).what).write_unaligned(message);
    ptr::addr_of_mut!((*to).do_free).write_unaligned(do_free);
}

/// `__std_exception_destroy` (`0x180006880`).
pub unsafe extern "win64" fn __std_exception_destroy(data: *mut StdExceptionData) {
    if data.is_null() {
        return;
    }
    let what = ptr::addr_of!((*data).what).read_unaligned();
    if ptr::addr_of!((*data).do_free).read_unaligned() != 0 && !what.is_null() {
        crate::ucrt::heap::free(what.cast_mut().cast());
    }
    ptr::addr_of_mut!((*data).what).write_unaligned(ptr::null());
    ptr::addr_of_mut!((*data).do_free).write_unaligned(0);
}

#[repr(C, align(16))]
pub struct VcrtPtd {
    pub raw: [u64; 16],
}

/// The legacy PTD embeds the VCRT exception fields starting at +0xd0.
/// The leading word holds the legacy terminate handler. VCRT consumes
/// +08/+10 (unexpected and translator), +20/+28 (exception and context),
/// +30 (processing), +58 (frame chain), +60/+68 (image bases) and +70
/// (foreign exception). The returned region remains aligned to 16 bytes.
#[inline]
pub(crate) fn ptd_ptr() -> *mut u8 {
    crate::msvcrt::ptd::PTD.with(|ptd| ptd.eh.get().cast())
}

pub(crate) fn inc_uncaught_exceptions() {
    unsafe {
        let p = __processing_throw();
        *p = (*p).wrapping_add(1);
    }
}

pub(crate) fn dec_uncaught_exceptions() {
    unsafe {
        let p = __processing_throw();
        *p = (*p).saturating_sub(1).max(0);
    }
}

pub unsafe extern "win64" fn __current_exception() -> *mut *mut c_void {
    ptd_ptr().add(0x20) as *mut *mut c_void
}

pub unsafe extern "win64" fn __current_exception_context() -> *mut *mut c_void {
    ptd_ptr().add(0x28) as *mut *mut c_void
}

pub unsafe extern "win64" fn __processing_throw() -> *mut i32 {
    ptd_ptr().add(0x30) as *mut i32
}

pub unsafe extern "win64" fn __uncaught_exceptions() -> i32 {
    *__processing_throw()
}

pub unsafe extern "win64" fn __uncaught_exception() -> u8 {
    u8::from(__uncaught_exceptions() != 0)
}

pub unsafe extern "win64" fn __std_terminate() -> ! {
    crate::ucrt::runtime::terminate()
}

pub unsafe extern "win64" fn set_unexpected(handler: usize) -> usize {
    let previous = _get_unexpected();
    __current_exception().sub(3).cast::<usize>().write_unaligned(handler);
    previous
}

pub unsafe extern "win64" fn _get_unexpected() -> usize {
    __current_exception().sub(3).cast::<usize>().read_unaligned()
}

/// Keep the translator visible to guest frame handlers. In particular Wine's
/// dlls/msvcrt/handler4.c reads this slot through `__current_exception()[-2]`.
pub unsafe extern "win64" fn _set_se_translator(handler: usize) -> usize {
    let slot = __current_exception().sub(2).cast::<usize>();
    let previous = slot.read_unaligned();
    slot.write_unaligned(handler);
    previous
}

pub unsafe extern "win64" fn unexpected() -> ! {
    let handler = _get_unexpected();
    if handler != 0 {
        crate::call_guest8(handler, 0, 0, 0, 0, 0, 0, 0, 0);
    }
    __std_terminate()
}

static PURECALL_HANDLER: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn _get_purecall_handler() -> usize {
    PURECALL_HANDLER.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn _set_purecall_handler(handler: usize) -> usize {
    PURECALL_HANDLER.swap(handler, Ordering::AcqRel)
}

pub unsafe extern "win64" fn _purecall() -> ! {
    let h = _get_purecall_handler();
    if h != 0 {
        let _ = crate::call_guest8(h, 0, 0, 0, 0, 0, 0, 0, 0);
    }
    crate::ucrt::runtime::abort()
}

// Win64 release CRT debugger labels. __NLG_Dispatch2 follows the
// non-local-goto notification and __NLG_Return2 follows a funclet call.
// Both are single RET instructions. A normal void bridge would lose
// the incoming RAX, in particular the return value of a catch funclet.
context_capturing_export!(__NLG_Dispatch2 => nlg_dispatch);
context_capturing_export!(__NLG_Return2 => nlg_return);

unsafe extern "win64" fn nlg_dispatch(input: *mut Context, _cursor: usize) -> u64 {
    let regs = ptr::addr_of!((*input).gpr).read_unaligned();
    log::trace!(
        "__NLG_Dispatch2 destination={:#x} frame={:#x} code={:#x}",
        regs[crate::unwind::RCX], regs[crate::unwind::RDX], regs[crate::unwind::R8] as u32,
    );
    regs[crate::unwind::RAX]
}

unsafe extern "win64" fn nlg_return(input: *mut Context, _cursor: usize) -> u64 {
    let result = ptr::addr_of!((*input).gpr).read_unaligned()[crate::unwind::RAX];
    log::trace!("__NLG_Return2 result={result:#x}");
    result
}

context_capturing_export!(__intrinsic_setjmp => crate::unwind::setjmp_impl);
// Both x64 spellings capture the caller frame in RDX at the same guest entry
// (Wine 12.0-rc2 dlls/ntdll/{ntdll.spec,signal_x86_64.c}).
// @exports __intrinsic_setjmpex
pub use self::__intrinsic_setjmp as __intrinsic_setjmpex;
context_capturing_export!(longjmp => crate::unwind::longjmp_impl);

// Wine 12.0-rc2 dlls/msvcrt/except_x86_64.c, Copyright 2011 Alexandre
// Julliard, LGPL-2.1-or-later. _local_unwind(frame, target) supplies a null
// record and zero return value to RtlUnwind. Capture the caller only once
// so the unwinder starts at the guest frame and retains its dispatch cursor.
context_capturing_export!(_local_unwind => local_unwind_impl);

unsafe fn prepare_local_unwind(ctx: *mut Context) {
    ptr::addr_of_mut!((*ctx).gpr[crate::unwind::R8]).write_unaligned(0);
    ptr::addr_of_mut!((*ctx).gpr[crate::unwind::R9]).write_unaligned(0);
}

unsafe extern "win64" fn local_unwind_impl(ctx: *mut Context, cur: usize) -> u64 {
    prepare_local_unwind(ctx);
    crate::unwind::rtl_unwind_impl(ctx, cur)
}

mod frames;
pub use frames::{_GetImageBase, _GetThrowImageBase, _SetImageBase, _SetThrowImageBase};
pub(super) use frames::set_handler_bases;
// @exports _CreateFrameInfo _FindAndUnlinkFrame _IsExceptionObjectToBeDestroyed
// @exports __CxxDetectRethrow __CxxQueryExceptionSize __DestructExceptionObject
// @exports __CxxRegisterExceptionObject __CxxUnregisterExceptionObject __GetPlatformExceptionInfo
// @exports __FrameUnwindFilter
pub use frames::{
    _CreateFrameInfo, _FindAndUnlinkFrame, _IsExceptionObjectToBeDestroyed, __CxxDetectRethrow,
    __CxxQueryExceptionSize, __CxxRegisterExceptionObject, __CxxUnregisterExceptionObject,
    __DestructExceptionObject, __FrameUnwindFilter, __GetPlatformExceptionInfo,
};
pub(crate) use frames::{CxxFrameInfo, destruct_exception_object, exception_args};
// Keep the WinRT callback and the x64 exception conversion helpers together.
// The HandlerType and CatchableType displacements use different PTD bases.
// @exports __CxxExceptionFilter _is_exception_typeof __TypeMatch
// @exports __BuildCatchObject __BuildCatchObjectHelper _SetWinRTOutOfMemoryExceptionCallback
pub use crate::ucrt::cxx::{
    __BuildCatchObject, __BuildCatchObjectHelper, __CxxExceptionFilter, __TypeMatch,
    _is_exception_typeof,
};
pub use crate::ucrt::runtime::_SetWinRTOutOfMemoryExceptionCallback;

/// An active Win64 C++ throw can come from a different PE image, or from
/// native exception metadata. Its signed RVAs use the throw image base.
#[derive(Clone, Copy)]
pub(super) struct ResolvedThrow {
    pub(super) record: *const ExceptionRecord,
    info: *const u8,
    base: usize,
}

impl ResolvedThrow {
    pub(super) unsafe fn resolve(mut record: *const ExceptionRecord) -> Option<Self> {
        let mut args = exception_args(record)?;
        if args[2] == 0 {
            record = __current_exception().read_unaligned().cast();
            args = exception_args(record)?;
        }
        (args[2] != 0).then_some(Self {
            record,
            info: args[2] as *const u8,
            base: args[3] as usize,
        })
    }

    /// Scan the CatchableTypeArray only for typed catches. Copy construction
    /// and PMD adjustment share the same checked code as the public helpers.
    pub(super) unsafe fn prepare_catch(
        self,
        handler: crate::ucrt::cxx::HandlerType,
        image: usize,
        establisher: usize,
    ) -> Result<bool, crate::ucrt::cxx::InvalidException> {
        if handler.descriptor == 0 {
            return Ok(true);
        }
        let matched = crate::ucrt::cxx::find_conversion(self.info, self.base, |ty| {
            handler.accepts_at(ty, self.info, image, self.base)
        })?;
        if let Some(ty) = matched {
            handler.construct_at(self.record, establisher, ty, image, self.base)?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Raise an MSVC x64 C++ exception with an explicit `throw_image_base` (used by
/// builtin runtime throw helpers whose `ThrowInfo` slab lives in `win32-rt` static data
/// rather than a loaded guest PE image).
pub(crate) unsafe fn throw_cxx_exception_with_base(
    exception_object: *mut c_void,
    throw_info: *const u8,
    image_base: usize,
) {
    let args: [u64; 4] = [
        0x1993_0520,
        exception_object as u64,
        throw_info as u64,
        image_base as u64,
    ];
    #[cfg(target_arch = "x86_64")]
    {
        type RaiseExceptionFn = unsafe extern "win64" fn(u32, u32, u32, *const u64);
        let raise: RaiseExceptionFn = std::mem::transmute(RaiseException as *const ());
        raise(CXX_EXCEPTION, EXCEPTION_NONCONTINUABLE, 4, args.as_ptr());
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = RaiseException(
            CXX_EXCEPTION as u64,
            EXCEPTION_NONCONTINUABLE as u64,
            4,
            args.as_ptr() as u64,
            0,
            0,
        );
    }
}

/// `_CxxThrowException` (`0x180006b10`).
pub unsafe extern "win64" fn _CxxThrowException(
    exception_object: *mut c_void,
    throw_info: *const u8,
) {
    let mut magic: u64 = 0x1993_0520;
    let mut image_base: *mut c_void = std::ptr::null_mut();
    if !throw_info.is_null() {
        RtlPcToFileHeader(throw_info.cast(), &mut image_base);
        let attrs = std::ptr::read_unaligned(throw_info as *const u32);
        if (attrs & 0x08) != 0 || image_base.is_null() {
            magic = 0x0199_4000;
        }
    }
    let args: [u64; 4] = [
        magic,
        exception_object as u64,
        throw_info as u64,
        image_base as u64,
    ];
    #[cfg(target_arch = "x86_64")]
    {
        type RaiseExceptionFn = unsafe extern "win64" fn(u32, u32, u32, *const u64);
        let raise: RaiseExceptionFn = std::mem::transmute(RaiseException as *const ());
        raise(CXX_EXCEPTION, EXCEPTION_NONCONTINUABLE, 4, args.as_ptr());
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = RaiseException(
            CXX_EXCEPTION as u64,
            EXCEPTION_NONCONTINUABLE as u64,
            4,
            args.as_ptr() as u64,
            0,
            0,
        );
    }
}

// ---------------------------------------------------------------------------
// `__C_specific_handler` (`0x18000f6a0`) and `__CxxFrameHandler3`
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct ScopeRecord {
    begin_addr: u32,
    end_addr: u32,
    handler_addr: u32,
    jump_target: u32,
}

const UNWIND_MASK: u32 = EXCEPTION_UNWINDING
    | EXCEPTION_EXIT_UNWIND
    | EXCEPTION_TARGET_UNWIND
    | crate::unwind::EXCEPTION_COLLIDED_UNWIND;

thread_local! {
    // The frontend handles a normal __finally inline. Only the unwind
    // branch below enters a language-handler termination funclet.
    static ABNORMAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) unsafe extern "win64" fn abnormal_termination() -> i32 {
    i32::from(ABNORMAL.get())
}

struct TerminationScope(bool);
impl Drop for TerminationScope {
    fn drop(&mut self) {
        ABNORMAL.set(self.0);
    }
}

/// `__C_specific_handler` (`0x18000f6a0`).
pub unsafe extern "win64" fn __C_specific_handler(
    exc_record: *mut ExceptionRecord,
    establisher_frame: u64,
    context_record: *mut Context,
    dispatcher_context: *mut DispatcherContext,
) -> u32 {
    if exc_record.is_null() || dispatcher_context.is_null() {
        return 1;
    }
    let flags = ptr::addr_of!((*exc_record).flags).read_unaligned();
    let dc = dispatcher_context.read_unaligned();
    let scope_table = dc.handler_data as *const u32;
    if scope_table.is_null() {
        return 1;
    }
    let count = std::ptr::read_unaligned(scope_table) as usize;
    let records = scope_table.add(1) as *const ScopeRecord;
    let image_base = dc.image_base;
    let control_rva = dc.control_pc.wrapping_sub(image_base);

    if (flags & UNWIND_MASK) == 0 {
        let mut exc_ptrs: [*mut c_void; 2] = [exc_record.cast(), context_record.cast()];
        let mut idx = dc.scope_index as usize;
        while idx < count {
            let sr = std::ptr::read_unaligned(records.add(idx));
            if control_rva >= sr.begin_addr as u64
                && control_rva < sr.end_addr as u64
                && sr.jump_target != 0
            {
                let disp = if sr.handler_addr == 1 {
                    1
                } else {
                    let filter_va = (image_base + sr.handler_addr as u64) as usize;
                    crate::call_guest8(
                        filter_va,
                        &mut exc_ptrs as *mut _ as u64,
                        establisher_frame,
                        0, 0, 0, 0, 0, 0,
                    ) as i32
                };
                if disp < 0 {
                    return 0; // ExceptionContinueExecution
                }
                if disp > 0 {
                    let code = ptr::addr_of!((*exc_record).code).read_unaligned();
                    if code == CXX_EXCEPTION {
                        destruct_exception_object(exc_record);
                    }
                    #[cfg(target_arch = "x86_64")]
                    {
                        type RtlUnwindExFn = unsafe extern "win64" fn(
                            u64,
                            u64,
                            *mut ExceptionRecord,
                            u64,
                            *mut Context,
                            *mut c_void,
                        );
                        let unwind: RtlUnwindExFn = std::mem::transmute(RtlUnwindEx as *const ());
                        unwind(
                            establisher_frame,
                            image_base + sr.jump_target as u64,
                            exc_record,
                            code as u64,
                            dc.context_record,
                            dc.history_table,
                        );
                    }
                    #[cfg(not(target_arch = "x86_64"))]
                    {
                        let _ = RtlUnwindEx(
                            establisher_frame,
                            image_base + sr.jump_target as u64,
                            exc_record as u64,
                            code as u64,
                            dc.context_record as u64,
                            dc.history_table as u64,
                        );
                    }
                    unreachable!("RtlUnwindEx returned");
                }
            }
            idx += 1;
        }
    } else {
        let target_rva = dc.target_ip.wrapping_sub(image_base);
        let mut idx = dc.scope_index as usize;
        while idx < count {
            let sr = std::ptr::read_unaligned(records.add(idx));
            if control_rva >= sr.begin_addr as u64 && control_rva < sr.end_addr as u64 {
                if (flags & EXCEPTION_TARGET_UNWIND) != 0 {
                    for k in 0..count {
                        let inner = std::ptr::read_unaligned(records.add(k));
                        if target_rva >= inner.begin_addr as u64
                            && target_rva < inner.end_addr as u64
                            && inner.jump_target == sr.jump_target
                            && inner.handler_addr == sr.handler_addr
                        {
                            return 1;
                        }
                    }
                }
                if sr.jump_target != 0 {
                    if target_rva == sr.jump_target as u64
                        && (flags & EXCEPTION_TARGET_UNWIND) != 0
                    {
                        return 1;
                    }
                } else {
                    // A collided unwind resumes from this index. Publish it
                    // in the original dispatcher before the guest callback.
                    ptr::addr_of_mut!((*dispatcher_context).scope_index)
                        .write_unaligned((idx + 1) as u32);
                    let term_va = (image_base + sr.handler_addr as u64) as usize;
                    let _scope = TerminationScope(ABNORMAL.replace(true));
                    let _ = crate::call_guest8(term_va, 1, establisher_frame, 0, 0, 0, 0, 0, 0);
                }
            }
            idx += 1;
        }
    }
    1
}

// MSVC x64 __C_specific_handler_noexcept first performs the ordinary C
// scope-table dispatch. Terminate only if an escaping C++ exception is
// still searching for a handler, never during one of the unwind passes.
fn noexcept_escapes(code: u32, flags: u32, disposition: u32) -> bool {
    code == CXX_EXCEPTION && flags & UNWIND_MASK == 0 && disposition == 1
}

pub unsafe extern "win64" fn __C_specific_handler_noexcept(
    exc_record: *mut ExceptionRecord,
    establisher_frame: u64,
    context_record: *mut Context,
    dispatcher_context: *mut DispatcherContext,
) -> u32 {
    let result = __C_specific_handler(exc_record, establisher_frame, context_record, dispatcher_context);
    if !exc_record.is_null() {
        let code = ptr::addr_of!((*exc_record).code).read_unaligned();
        let flags = ptr::addr_of!((*exc_record).flags).read_unaligned();
        if noexcept_escapes(code, flags, result) {
            __current_exception().write_unaligned(exc_record.cast());
            __current_exception_context().write_unaligned(context_record.cast());
            __std_terminate();
        }
    }
    result
}

mod fh3;

/// `__CxxFrameHandler3`: Win64 image-relative FuncInfo and catch funclets.
pub unsafe extern "win64" fn __CxxFrameHandler3(
    exc_record: *mut ExceptionRecord,
    establisher_frame: u64,
    context_record: *mut Context,
    dispatcher_context: *mut DispatcherContext,
) -> u32 {
    if exc_record.is_null() || dispatcher_context.is_null() {
        return 1;
    }
    if fh3::dispatch(exc_record, establisher_frame, context_record, dispatcher_context).is_err() {
        log::warn!("invalid or unsupported C++ metadata in FH3 handler");
    }
    1 // ExceptionContinueSearch
}

// Wine 12's vcruntime140 -> ucrtbase x64 mapping uses the same FuncInfo
// dispatch entry point for all three names (ucrtbase.spec and except.c).
// @exports __CxxFrameHandler __CxxFrameHandler2
pub use self::{
    __CxxFrameHandler3 as __CxxFrameHandler, __CxxFrameHandler3 as __CxxFrameHandler2,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(16))]
    struct Aligned<const N: usize>([u8; N]);

    #[test]
    fn noexcept_only_terminates_an_escaping_cpp_exception() {
        assert!(noexcept_escapes(CXX_EXCEPTION, EXCEPTION_NONCONTINUABLE, 1));
        assert!(!noexcept_escapes(CXX_EXCEPTION, 0, 0));
        assert!(!noexcept_escapes(crate::unwind::STATUS_ACCESS_VIOLATION, 0, 1));
        for flags in [EXCEPTION_UNWINDING, EXCEPTION_EXIT_UNWIND, EXCEPTION_TARGET_UNWIND,
                      crate::unwind::EXCEPTION_COLLIDED_UNWIND] {
            assert!(!noexcept_escapes(CXX_EXCEPTION, flags, 1));
        }
        unsafe {
            let mut record_bytes = Aligned([0; size_of::<ExceptionRecord>() + 1]);
            let record = record_bytes.0.as_mut_ptr().add(1).cast::<ExceptionRecord>();
            let mut dc: DispatcherContext = std::mem::zeroed();
            ptr::addr_of_mut!((*record).flags).write_unaligned(EXCEPTION_UNWINDING);
            ptr::addr_of_mut!((*record).code).write_unaligned(CXX_EXCEPTION);
            assert_eq!(__C_specific_handler_noexcept(record, 0, ptr::null_mut(), &mut dc), 1);
            let mut ctx = Context::zeroed();
            ctx.gpr[crate::unwind::RAX] = 0x7654_3210_89ab_cdef;
            assert_eq!(nlg_dispatch(&mut ctx, 0), 0x7654_3210_89ab_cdef);
            assert_eq!(nlg_return(&mut ctx, 0), 0x7654_3210_89ab_cdef);
        }
    }

    #[test]
    fn c_specific_uses_original_odd_record_and_publishes_scope_before_finally() {
        unsafe {
            let mut record_bytes = Aligned([0; size_of::<ExceptionRecord>() + 1]);
            let mut dc_bytes = Aligned([0; size_of::<DispatcherContext>() + 1]);
            let mut table_bytes = Aligned([0; size_of::<[u32; 9]>() + 1]);
            let record = record_bytes.0.as_mut_ptr().add(1).cast::<ExceptionRecord>();
            let dc = dc_bytes.0.as_mut_ptr().add(1).cast::<DispatcherContext>();
            let table = table_bytes.0.as_mut_ptr().add(1).cast::<[u32; 9]>();
            table.write_unaligned([2, 2, 8, 0x40, 0, 2, 8, 0x60, 0x70]);
            ptr::addr_of_mut!((*dc).image_base).write_unaligned(0x10000);
            ptr::addr_of_mut!((*dc).control_pc).write_unaligned(0x10004);
            ptr::addr_of_mut!((*dc).handler_data).write_unaligned(table.cast());
            ptr::addr_of_mut!((*dc).establisher_frame).write_unaligned(record as u64);
            let _guard = crate::tests::install_test_guest_dispatcher(Some(
                |target, arg, frame, _, _, _, _, _, _| {
                    let dc = frame as *const DispatcherContext;
                    let index = ptr::addr_of!((*dc).scope_index).read_unaligned();
                    match target {
                        0x10060 => {
                            assert_eq!(abnormal_termination(), 0);
                            assert_eq!(index, 0);
                            let [rec, ctx] = (arg as *const [u64; 2]).read_unaligned();
                            assert_eq!(rec, ptr::addr_of!((*dc).establisher_frame).read_unaligned());
                            assert_eq!(ctx, 0x20000);
                            u32::MAX as u64 // EXCEPTION_CONTINUE_EXECUTION
                        }
                        0x10040 => {
                            assert_eq!(abnormal_termination(), 1);
                            assert_eq!(arg, 1);
                            assert_eq!(index, 1);
                            0
                        }
                        _ => panic!("unexpected callback {target:#x}"),
                    }
                },
            ));
            let call = move || __C_specific_handler(record, dc as u64, 0x20000 as *mut Context, dc);
            assert_eq!(call(), 0);
            ptr::addr_of_mut!((*record).flags).write_unaligned(EXCEPTION_UNWINDING);
            assert_eq!(call(), 1);
            assert_eq!(ptr::addr_of!((*dc).scope_index).read_unaligned(), 1);
            // A second pass must skip the already-run termination handler.
            assert_eq!(abnormal_termination(), 0);
            let _guard = crate::tests::install_test_guest_dispatcher(Some(
                |_, _, _, _, _, _, _, _, _| panic!("repeated termination handler"),
            ));
            assert_eq!(call(), 1);
        }
    }

    #[test]
    fn local_unwind_preserves_the_caller_and_supplies_the_missing_slots() {
        let mut ctx = Context::zeroed();
        ctx.gpr = std::array::from_fn(|i| 0x1234_5678_0000 + i as u64);
        ctx.rip = 0x1000_5678;
        let mut expected = ctx.gpr;
        expected[crate::unwind::R8] = 0;
        expected[crate::unwind::R9] = 0;
        unsafe { prepare_local_unwind(&mut ctx) };
        assert_eq!(ctx.gpr, expected);
        assert_eq!(ctx.rip, 0x1000_5678);
        assert_eq!(
            crate::lookup("vcruntime140.dll", "_local_unwind"),
            Some(_local_unwind as *const ()),
        );
        assert_ne!(_local_unwind as *const (), crate::unwind::RtlUnwind as *const ());
    }

    #[test]
    fn vcrt_bindings_preserve_win64_signatures_and_entry_points() {
        macro_rules! binding {
            ($name:ident, $signature:ty) => {{
                let typed: $signature = $name;
                let actual = crate::lookup("vcruntime140.dll", stringify!($name));
                assert_eq!(actual, Some(typed as *const ()), "{}", stringify!($name));
            }};
        }

        type GetHandler = unsafe extern "win64" fn() -> usize;
        type SetHandler = unsafe extern "win64" fn(usize) -> usize;
        type FrameHandler = unsafe extern "win64" fn(
            *mut ExceptionRecord, u64, *mut Context, *mut DispatcherContext,
        ) -> u32;
        binding!(__C_specific_handler, FrameHandler);
        binding!(__CxxFrameHandler, FrameHandler);
        binding!(__CxxFrameHandler2, FrameHandler);
        binding!(__CxxFrameHandler3, FrameHandler);
        let fh4: FrameHandler = super::super::vcruntime140_1::__CxxFrameHandler4;
        assert_eq!(
            crate::lookup("vcruntime140_1.dll", "__CxxFrameHandler4"),
            Some(fh4 as *const ()),
        );
        type Demangle = unsafe extern "win64" fn(*mut u8, *const u8, i32, usize, usize, u16) -> *mut u8;
        type DemangleEx = unsafe extern "win64" fn(
            *mut u8, *const u8, i32, usize, usize, *const c_void, u32,
        ) -> *mut u8;
        binding!(__unDName, Demangle);
        binding!(__unDNameEx, DemangleEx);
        binding!(__report_gsfailure, unsafe extern "win64" fn(usize) -> !);
        binding!(_get_purecall_handler, GetHandler);
        binding!(_get_unexpected, GetHandler);
        binding!(set_unexpected, SetHandler);
        binding!(_set_se_translator, SetHandler);
        binding!(unexpected, unsafe extern "win64" fn() -> !);
        binding!(__uncaught_exception, unsafe extern "win64" fn() -> u8);
        binding!(__std_type_info_name,
            unsafe extern "win64" fn(*mut *const c_char, *mut c_void) -> *const c_char);
        binding!(__std_type_info_destroy_list, unsafe extern "win64" fn(*mut c_void));
        binding!(__std_exception_copy,
            unsafe extern "win64" fn(*const StdExceptionData, *mut StdExceptionData));
        binding!(__std_exception_destroy, unsafe extern "win64" fn(*mut StdExceptionData));
        binding!(__AdjustPointer, unsafe extern "win64" fn(*mut u8, *const [i32; 3]) -> *mut u8);
        binding!(__RTCastToVoid, unsafe extern "win64" fn(*mut c_void) -> *mut c_void);
        binding!(__vcrt_InitializeCriticalSectionEx,
            unsafe extern "win64" fn(*mut crate::sync::CriticalSection, u32, u32) -> i32);
        binding!(__vcrt_GetModuleFileNameW,
            unsafe extern "win64" fn(*mut c_void, *mut u16, u32) -> u32);
        binding!(__vcrt_GetModuleHandleW, unsafe extern "win64" fn(*const u16) -> *mut c_void);
        binding!(__vcrt_LoadLibraryExW,
            unsafe extern "win64" fn(*const u16, *mut c_void, u32) -> *mut c_void);
        binding!(_CreateFrameInfo,
            unsafe extern "win64" fn(*mut c_void, *const c_void) -> *mut c_void);
        binding!(_FindAndUnlinkFrame, unsafe extern "win64" fn(*mut c_void));
        binding!(_IsExceptionObjectToBeDestroyed, unsafe extern "win64" fn(*const c_void) -> i32);
        binding!(__CxxQueryExceptionSize, unsafe extern "win64" fn() -> u32);
        binding!(__CxxRegisterExceptionObject,
            unsafe extern "win64" fn(*mut c_void, *mut c_void) -> i32);
        binding!(__CxxUnregisterExceptionObject, unsafe extern "win64" fn(*mut c_void, i32));
        binding!(__CxxDetectRethrow, unsafe extern "win64" fn(*mut c_void) -> i32);
        binding!(__DestructExceptionObject, unsafe extern "win64" fn(*mut ExceptionRecord, u8));
        binding!(__GetPlatformExceptionInfo, unsafe extern "win64" fn(*mut i32) -> *mut c_void);
        binding!(__FrameUnwindFilter, unsafe extern "win64" fn(*mut c_void) -> i32);
        binding!(__CxxExceptionFilter,
            unsafe extern "win64" fn(*mut c_void, *const u8, u32, *mut *mut c_void) -> i32);
        binding!(_is_exception_typeof, unsafe extern "win64" fn(*const u8, *mut c_void) -> i32);
        binding!(__TypeMatch, unsafe extern "win64" fn(*const u8, *const u8, *const u8) -> i32);
        binding!(__BuildCatchObject, unsafe extern "win64" fn(
            *const ExceptionRecord, *mut c_void, *const u8, *const u8,
        ));
        binding!(__BuildCatchObjectHelper, unsafe extern "win64" fn(
            *const ExceptionRecord, *mut c_void, *const u8, *const u8,
        ) -> i32);
        binding!(_SetWinRTOutOfMemoryExceptionCallback, unsafe extern "win64" fn(usize));
        assert_eq!(
            crate::lookup("vcruntime140.dll", "__intrinsic_setjmpex"),
            Some(__intrinsic_setjmp as *const ()),
        );
    }

    #[test]
    fn vcrt_module_thunks_preserve_loader_and_last_error_semantics() {
        for name in ["GetModuleFileNameW", "GetModuleHandleW", "LoadLibraryExW"] {
            let direct = crate::lookup("kernel32.dll", name).unwrap();
            assert_eq!(crate::lookup("vcruntime140.dll", &format!("__vcrt_{name}")), Some(direct));
        }
        let previous = crate::teb::last_error();
        let name = crate::strings::to_wide_z("kernel32.dll");
        unsafe {
            assert!(__vcrt_LoadLibraryExW(name.as_ptr(), 1usize as *mut c_void, 0).is_null());
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);
            assert!(__vcrt_LoadLibraryExW(ptr::null(), ptr::null_mut(), 0).is_null());
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);
        }
        crate::teb::set_last_error(previous);
    }

    #[test]
    fn vcrt_handlers_share_the_process_purecall_slot_and_isolate_thread_handlers() {
        unsafe {
            let pure = _set_purecall_handler(0x1234_5678_9ABC);
            let unexpected = set_unexpected(0x8888);
            let translator = _set_se_translator(0x9999);
            assert_eq!(__current_exception().sub(3).read_unaligned() as usize, 0x8888);
            assert_eq!(__current_exception().sub(2).read_unaligned() as usize, 0x9999);
            let values = std::thread::spawn(|| {
                (_get_purecall_handler(), set_unexpected(1), _set_se_translator(2))
            }).join().unwrap();
            assert_eq!(_get_unexpected(), 0x8888);
            assert_eq!(_set_se_translator(translator), 0x9999);
            assert_eq!(set_unexpected(unexpected), 0x8888);
            assert_eq!(_set_purecall_handler(pure), 0x1234_5678_9ABC);
            assert_eq!(values, (0x1234_5678_9ABC, 0, 0));
            assert_eq!(_get_purecall_handler(), pure);
        }
    }

    #[test]
    fn vcrt_demangler_flags_and_critical_section_outputs() {
        unsafe {
            let decorated = c"?foo@ns@@YAXH@Z".as_ptr().cast();
            let mut buffer = [0xCDu8; 40];
            let out = buffer.as_mut_ptr().add(1);
            assert_eq!(__unDName(out, decorated, 38, 0, 0, 0), out);
            assert_eq!(CStr::from_ptr(out.cast()).to_bytes(), b"void __cdecl ns::foo(int)");
            assert_eq!(__unDNameEx(out, decorated, 38, 0, 0, ptr::null(), 0x1000), out);
            assert_eq!(CStr::from_ptr(out.cast()).to_bytes(), b"ns::foo");
            assert!(__unDNameEx(out, ptr::null(), 38, 0, 0, ptr::null(), 0).is_null());
            assert_eq!((buffer[0], buffer[39]), (0xCD, 0xCD));

            let mut raw = Aligned([0xCC; 42]);
            let cs = raw.0.as_mut_ptr().add(1);
            let previous = crate::teb::last_error();
            assert_eq!(__vcrt_InitializeCriticalSectionEx(cs.cast(), 0x8000_0123, 0), 1);
            assert_eq!(cs.add(8).cast::<i32>().read_unaligned(), -1);
            assert_eq!(cs.add(32).cast::<usize>().read_unaligned(), 0x123);
            assert_eq!((raw.0[0], raw.0[41]), (0xCC, 0xCC));
            crate::sync::DeleteCriticalSection(cs.cast());
            assert_eq!(__vcrt_InitializeCriticalSectionEx(ptr::null_mut(), 0, 0), 0);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);
            crate::teb::set_last_error(previous);
        }
    }

    #[test]
    fn vcrt_void_cast_handles_secondary_bases_and_unaligned_locator() {
        unsafe {
            let mut data = Aligned([0u8; 80]);
            let image = data.0.as_mut_ptr();
            let col = image.add(1).cast::<RttiCompleteObjectLocator>();
            col.write_unaligned(RttiCompleteObjectLocator {
                signature: 1,
                offset: 8,
                cd_offset: 0,
                p_type_descriptor: 0,
                p_class_descriptor: 0,
                p_self: 1,
            });
            let vtable = image.add(27).cast::<*mut RttiCompleteObjectLocator>();
            vtable.write_unaligned(col);
            let complete = image.add(51);
            let subobject = complete.add(8);
            subobject.cast::<*mut *mut RttiCompleteObjectLocator>().write_unaligned(vtable.add(1));
            assert_eq!(__RTCastToVoid(subobject.cast()), complete.cast());
            assert!(__RTCastToVoid(ptr::null_mut()).is_null());
            assert!(complete_object(0x200, 0x200, 0).is_err());
            assert!(complete_object(0x100, 0x200, 0).is_err());
        }
    }

    #[test]
    fn vcrt_rtti_checks_signed_displacements_across_odd_virtual_base_tables() {
        unsafe {
            let mut image = Aligned([0u8; 272]);
            let bytes = image.0.as_mut_ptr();
            // Descriptors may sit below the base of a native metadata slab.
            let base = bytes.add(64);
            let descriptor = bytes.add(1);
            let name = b".?AVExample@@\0";
            ptr::copy_nonoverlapping(name.as_ptr(), descriptor.add(16), name.len());
            let mut same_name = [0u8; 32];
            same_name[16..16 + name.len()].copy_from_slice(name);
            let locator = base.add(1).cast::<RttiCompleteObjectLocator>();
            locator.write_unaligned(RttiCompleteObjectLocator {
                signature: 1, offset: 8, cd_offset: 0, p_type_descriptor: -63,
                p_class_descriptor: 27, p_self: 1,
            });
            base.add(27).cast::<RttiClassHierarchyDescriptor>().write_unaligned(
                RttiClassHierarchyDescriptor {
                    signature: 0, attributes: 2, num_base_classes: 1, p_base_class_array: 45,
                },
            );
            base.add(45).cast::<i32>().write_unaligned(51);
            let entry = base.add(51).cast::<RttiBaseClassDescriptor>();
            entry.write_unaligned(RttiBaseClassDescriptor {
                p_type_descriptor: -63, num_contained_bases: 0, where_pmd: [3, 16, 4],
                attributes: 0,
            });
            let vtable = base.add(81).cast::<*mut RttiCompleteObjectLocator>();
            vtable.write_unaligned(locator);
            let vbtable = base.add(101).cast::<i32>();
            vbtable.add(1).write_unaligned(24);
            let complete = base.add(113);
            let vfptr = complete.add(8);
            vfptr.cast::<*mut *mut RttiCompleteObjectLocator>().write_unaligned(vtable.add(1));
            complete.add(16).cast::<*mut i32>().write_unaligned(vbtable);
            let pmd = ptr::addr_of!((*entry).where_pmd);
            assert_eq!(__AdjustPointer(complete, pmd), complete.add(43));
            assert_eq!(__AdjustPointer(vfptr, &[-8, -1, 0]), complete);
            assert!(__AdjustPointer(ptr::null_mut(), pmd).is_null());
            assert!(__AdjustPointer(complete, 1usize as *const _).is_null());
            assert_eq!(__RTtypeid(vfptr), descriptor.cast_const());
            assert_eq!(
                __RTDynamicCast(vfptr, 0, descriptor, same_name.as_ptr(), 0),
                complete.add(43),
            );
            ptr::addr_of_mut!((*locator).offset).write_unaligned(12);
            ptr::addr_of_mut!((*locator).cd_offset).write_unaligned(4);
            vfptr.sub(4).cast::<i32>().write_unaligned(-4);
            assert_eq!(__RTCastToVoid(vfptr.cast()), complete.cast());
            assert_eq!(
                __RTDynamicCast(vfptr, 8, descriptor, same_name.as_ptr(), 0),
                complete.add(43),
            );
            assert!(__RTDynamicCast(ptr::null_mut(), 0, descriptor, descriptor, 1).is_null());
            ptr::addr_of_mut!((*entry).attributes).write_unaligned(2);
            assert!(__RTDynamicCast(vfptr, 0, descriptor, descriptor, 0).is_null());
            ptr::addr_of_mut!((*entry).attributes).write_unaligned(0);
            complete.add(16).cast::<usize>().write_unaligned(usize::MAX);
            assert!(__AdjustPointer(complete, pmd).is_null());
            assert!(dynamic_cast(vfptr as usize, 0, descriptor as usize, descriptor as usize).is_err());
            vfptr.cast::<usize>().write_unaligned(0);
            assert!(locator_address(vfptr as usize).is_err());
        }
    }

    #[test]
    fn vcrt_exception_messages_preserve_ownership_on_odd_addresses() {
        unsafe {
            let mut source = Aligned([0xCC; 18]);
            let mut destination = Aligned([0xCC; 18]);
            let src = source.0.as_mut_ptr().add(1).cast::<StdExceptionData>();
            let dst = destination.0.as_mut_ptr().add(1).cast::<StdExceptionData>();
            let text = c"message";
            ptr::addr_of_mut!((*src).what).write_unaligned(text.as_ptr());
            ptr::addr_of_mut!((*src).do_free).write_unaligned(0);
            __std_exception_copy(src, dst);
            assert_eq!(ptr::addr_of!((*dst).what).read_unaligned(), text.as_ptr());
            assert_eq!(ptr::addr_of!((*dst).do_free).read_unaligned(), 0);
            __std_exception_destroy(dst);

            let owned = crate::ucrt::heap::malloc(8).cast::<c_char>();
            assert!(!owned.is_null());
            ptr::copy_nonoverlapping(text.as_ptr(), owned, 8);
            ptr::addr_of_mut!((*src).what).write_unaligned(owned);
            ptr::addr_of_mut!((*src).do_free).write_unaligned(1);
            __std_exception_copy(src, dst);
            let copy = ptr::addr_of!((*dst).what).read_unaligned();
            assert!(!copy.is_null() && copy != owned);
            assert_eq!(ptr::addr_of!((*dst).do_free).read_unaligned(), 1);
            __std_exception_destroy(src);
            assert_eq!(CStr::from_ptr(copy), text);
            __std_exception_destroy(dst);
            assert!(ptr::addr_of!((*dst).what).read_unaligned().is_null());
            assert_eq!(ptr::addr_of!((*dst).do_free).read_unaligned(), 0);
            assert_eq!(destination.0[0], 0xCC);
            assert_eq!(&destination.0[10..], &[0xCC; 8]);
        }
    }

    #[test]
    fn vcruntime_strrchr_purecall_rtti_and_setjmp_exports() {
        for sym in [
            "strrchr",
            "_set_purecall_handler",
            "__RTtypeid",
            "__intrinsic_setjmp",
            "longjmp",
        ] {
            assert!(
                crate::lookup("vcruntime140.dll", sym).is_some(),
                "missing vcruntime140!{sym}"
            );
        }

        unsafe {
            // strrchr
            let s = c"ab/cd/ef";
            let hit = strrchr(s.as_ptr(), b'/' as i32);
            assert_eq!(hit, s.as_ptr().add(5) as *mut c_char);
            assert!(strrchr(s.as_ptr(), b'z' as i32).is_null());
            assert!(strrchr(std::ptr::null(), b'a' as i32).is_null());

            // _set_purecall_handler swaps atomically
            let prev = _set_purecall_handler(0x1234_5678);
            assert_eq!(_set_purecall_handler(prev), 0x1234_5678);

            // __RTtypeid resolves TypeDescriptor from vtable[-1] CompleteObjectLocator (signature=1)
            #[repr(C)]
            struct FakeRttiModule {
                td: [u8; 32],
                col: RttiCompleteObjectLocator,
                vtable_with_meta: [usize; 2],
            }
            let mut m = FakeRttiModule {
                td: [0; 32],
                col: RttiCompleteObjectLocator {
                    signature: 1,
                    offset: 0,
                    cd_offset: 0,
                    p_type_descriptor: 0,
                    p_class_descriptor: 0,
                    p_self: 32,
                },
                vtable_with_meta: [0, 0],
            };
            m.vtable_with_meta[0] = &m.col as *const RttiCompleteObjectLocator as usize;
            let mut obj_vptr = &m.vtable_with_meta[1] as *const usize;
            let got = __RTtypeid(&mut obj_vptr as *mut *const usize as *mut u8);
            assert_eq!(got, m.td.as_ptr());

            // setjmp_impl populates _JUMP_BUFFER fields faithfully from Context
            let mut ctx = Context::zeroed();
            let mut jb = [0u8; 256];
            ctx.gpr[crate::unwind::RCX] = jb.as_mut_ptr() as u64;
            ctx.gpr[crate::unwind::RDX] = 0x7000_0000;
            ctx.gpr[crate::unwind::RBX] = 0x1111;
            ctx.gpr[crate::unwind::RSP] = 0x2222;
            ctx.gpr[crate::unwind::RBP] = 0x3333;
            ctx.gpr[crate::unwind::RSI] = 0x4444;
            ctx.gpr[crate::unwind::RDI] = 0x5555;
            ctx.gpr[12] = 0x6666;
            ctx.gpr[13] = 0x7777;
            ctx.gpr[14] = 0x8888;
            ctx.gpr[15] = 0x9999;
            ctx.rip = 0x1400_1234;
            ctx.mx_csr = 0x1F80;
            *ctx.xmm_mut(6) = [6u8; 16];
            *ctx.xmm_mut(15) = [15u8; 16];
            assert_eq!(crate::unwind::setjmp_impl(&mut ctx, 0), 0);
            assert_eq!(std::ptr::read_unaligned(jb.as_ptr() as *const u64), 0x7000_0000);
            assert_eq!(std::ptr::read_unaligned(jb.as_ptr().add(0x08) as *const u64), 0x1111);
            assert_eq!(std::ptr::read_unaligned(jb.as_ptr().add(0x10) as *const u64), 0x2222);
            assert_eq!(std::ptr::read_unaligned(jb.as_ptr().add(0x50) as *const u64), 0x1400_1234);
            assert_eq!(std::ptr::read_unaligned(jb.as_ptr().add(0x58) as *const u32), 0x1F80);
            assert_eq!(&jb[0x60..0x70], &[6u8; 16]);
            assert_eq!(&jb[0xF0..0x100], &[15u8; 16]);

            // memcpy must tolerate overlapping (forward, backward, self) and unaligned guest pointers.
            let mut ov = *b"0123456789ABCDEF";
            assert_eq!(memcpy(ov.as_mut_ptr().add(3).cast(), ov.as_ptr().add(1).cast(), 8), ov.as_mut_ptr().add(3).cast());
            assert_eq!(&ov, b"01212345678BCDEF");
            assert_eq!(memcpy(ov.as_mut_ptr().add(1).cast(), ov.as_ptr().add(3).cast(), 8), ov.as_mut_ptr().add(1).cast());
            assert_eq!(&ov, b"01234567878BCDEF");
            assert_eq!(memcpy(ov.as_mut_ptr().add(1).cast(), ov.as_ptr().add(1).cast(), 6), ov.as_mut_ptr().add(1).cast());
            assert_eq!(&ov, b"01234567878BCDEF");
        }
    }
}
