//! C++ run-time support shared by ucrtbase and the versioned MSVC runtimes.
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{cpp.c,except.c,cppexcept.h,cxx.h}
//! and dlls/ucrtbase/ucrtbase.spec. ConcRT exceptions follow dlls/msvcrt/concurrency.c
//! and dlls/concrt140/{details.c,concrt140.c}. Exception-pointer copies follow
//! dlls/msvcrt/exception_ptr.c.
//! Copyright 2000 Jon Griffiths, 2002-2004 Alexandre Julliard, 2005 Juan Lang,
//! 2010, 2012, 2021 Piotr Caban for CodeWeavers, 2017 Piotr Caban and
//! 2022 Torge Matthies for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::memory::inaccessible;
use crate::misc::vcruntime140::exception_args;
use crate::sync::{InterlockedFlushSList, InterlockedPushEntrySList, SListHeader};
use crate::unwind::ExceptionRecord;
use std::borrow::Cow;
use std::cell::UnsafeCell;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr};
use std::mem::{offset_of, size_of, MaybeUninit};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};

// Keep the CRT's exception state and the C++ library's view of it identical.
// @exports __std_type_info_compare __std_type_info_hash __std_exception_copy __std_exception_destroy
// @exports __current_exception __current_exception_context __processing_throw __uncaught_exception
// @exports __AdjustPointer __RTCastToVoid __RTDynamicCast __RTtypeid
// @exports _CreateFrameInfo _FindAndUnlinkFrame _IsExceptionObjectToBeDestroyed
// @exports __CxxDetectRethrow __CxxQueryExceptionSize __DestructExceptionObject
// @exports __CxxRegisterExceptionObject __CxxUnregisterExceptionObject
// @exports __GetPlatformExceptionInfo __FrameUnwindFilter
// @exports _GetImageBase _SetImageBase _GetThrowImageBase _SetThrowImageBase
pub use crate::misc::vcruntime140::{
    _CreateFrameInfo, _FindAndUnlinkFrame, _GetImageBase, _GetThrowImageBase,
    _IsExceptionObjectToBeDestroyed, _SetImageBase, _SetThrowImageBase, __AdjustPointer,
    __CxxDetectRethrow, __CxxQueryExceptionSize, __CxxRegisterExceptionObject,
    __CxxUnregisterExceptionObject, __DestructExceptionObject, __FrameUnwindFilter,
    __GetPlatformExceptionInfo, __RTCastToVoid, __RTDynamicCast, __RTtypeid, __current_exception,
    __current_exception_context, __processing_throw, __std_exception_copy, __std_exception_destroy,
    __std_type_info_compare, __std_type_info_hash, __uncaught_exception,
};

// The first three x64 entry points share the uncompressed FuncInfo ABI.
// @exports __CxxFrameHandler __CxxFrameHandler2 __CxxFrameHandler4
pub use super::runtime::{
    __CxxFrameHandler3 as __CxxFrameHandler, __CxxFrameHandler3 as __CxxFrameHandler2,
};
pub use crate::misc::vcruntime140_1::__CxxFrameHandler4;

// A type_info data pointer starts at the cache field, after the vftable. The
// following decorated string has a one-byte prefix which __unDName skips.
const TYPE_NAME_OFFSET: usize = size_of::<*const c_char>() + 1;
const UNDNAME_NO_ARGUMENTS: u32 = 0x2000;
const UNDNAME_32_BIT_DECODE: u32 = 0x0800;
const SLIST_ENTRY_SIZE: usize = 16; // Win64 SLIST_ENTRY has DECLSPEC_ALIGN(16).

// Serialize all publishers with unaligned and read-only readers. Aligned
// writable cache hits use only the atomic load. No name allocation, callback or
// SLIST operation runs while the lock is held.
static TYPE_NAME_LOCK: Mutex<()> = Mutex::new(());

/// Return the previous value, installing a non-null candidate only if empty.
unsafe fn cached_name(slot: *mut *const c_char, candidate: *const c_char) -> *const c_char {
    let _guard = (!slot.is_aligned() || !candidate.is_null())
        .then(|| crate::thread::defer_lock(&TYPE_NAME_LOCK));
    if slot.is_aligned() {
        let cache = AtomicPtr::<c_char>::from_ptr(slot.cast());
        if candidate.is_null() {
            return cache.load(Ordering::Acquire);
        }
        return match cache.compare_exchange(
            ptr::null_mut(),
            candidate.cast_mut(),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(old) | Err(old) => old,
        };
    }
    let old = slot.read_unaligned();
    if old.is_null() && !candidate.is_null() {
        slot.write_unaligned(candidate);
    }
    old
}

unsafe fn read_only_name(slot: *mut *const c_char) -> *const c_char {
    use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
    // A populated descriptor can be read after its page has been made
    // read-only. AtomicPtr::from_ptr requires writable storage even for a
    // load. Exclude logically writable subpages requiring staged access.
    let _guard = crate::thread::defer_lock(&TYPE_NAME_LOCK);
    let mut bytes = [0; size_of::<usize>()];
    if guest_io_accessible(slot as usize, bytes.len(), true)
        || !guest_io_accessible(slot as usize, bytes.len(), false)
        || read_guest_io_bytes(slot.cast(), &mut bytes).is_err()
    {
        return ptr::null();
    }
    usize::from_ne_bytes(bytes) as *const c_char
}

unsafe fn type_info_name(data: *mut *const c_char, list: Option<*mut c_void>) -> *const c_char {
    if data.is_null() {
        return ptr::null();
    }
    if inaccessible(data as usize, size_of::<*const c_char>(), true).is_some() {
        return read_only_name(data);
    }
    let cached = cached_name(data, ptr::null());
    if !cached.is_null() {
        return cached;
    }
    if list.is_some_and(|head| {
        head.is_null() || inaccessible(head as usize, size_of::<SListHeader>(), true).is_some()
    }) {
        return ptr::null();
    }

    let Some(address) = (data as usize).checked_add(TYPE_NAME_OFFSET) else {
        return ptr::null();
    };
    let Ok(raw) = crate::kernel32::memory::read_terminated_bytes::<1>(
        address,
        crate::strings::DEFAULT_MAX_STR_LEN,
    ) else {
        return ptr::null();
    };
    let demangled = match std::str::from_utf8(&raw) {
        Ok(text) => Cow::Owned(
            super::undname::demangle_msvc(text, UNDNAME_NO_ARGUMENTS | UNDNAME_32_BIT_DECODE)
                .into_bytes(),
        ),
        Err(_) => Cow::Borrowed(raw.as_slice()),
    };
    let len = demangled
        .iter()
        .rposition(|&byte| byte != b' ')
        .map_or(0, |i| i + 1);
    let prefix = if list.is_some() { SLIST_ENTRY_SIZE } else { 0 };
    let Some(size) = len.checked_add(prefix + 1) else {
        return ptr::null();
    };
    // This is also a plain VCRUNTIME builtin. Allocate on the CRT's process
    // heap without calling a guest new-handler from a plain builtin.
    let block = crate::heap::alloc(size, false);
    if block.is_null() {
        return cached_name(data, ptr::null());
    }
    let name = block.cast::<u8>().add(prefix);
    ptr::copy_nonoverlapping(demangled.as_ptr(), name, len);
    name.add(len).write(0);
    let previous = cached_name(data, name.cast());
    if !previous.is_null() {
        super::heap::free(block);
        return previous;
    }
    if let Some(head) = list {
        InterlockedPushEntrySList(head.cast(), block.cast());
    }
    name.cast()
}

/// The pre-140 type_info destructor frees the name directly and has no SLIST.
pub(crate) unsafe fn legacy_type_info_name(data: *mut *const c_char) -> *const c_char {
    type_info_name(data, None)
}

pub unsafe extern "win64" fn __std_type_info_name(
    data: *mut *const c_char,
    root_node: *mut c_void,
) -> *const c_char {
    type_info_name(data, Some(root_node))
}

pub unsafe extern "win64" fn __std_type_info_destroy_list(root_node: *mut c_void) {
    if root_node.is_null()
        || inaccessible(root_node as usize, size_of::<SListHeader>(), true).is_some()
    {
        return;
    }
    // Module teardown frees the entries, leaving the descriptor fields alone.
    let mut entry = InterlockedFlushSList(root_node.cast());
    while !entry.is_null() {
        if crate::heap::size(entry).is_none_or(|size| size < size_of::<usize>()) {
            log::warn!("invalid CRT type_info list entry");
            break;
        }
        let next = entry.cast::<*mut c_void>().read_unaligned();
        super::heap::free(entry);
        entry = next;
    }
}

// MSVC x64 ThrowInfo and CatchableType use 32-bit displacements even for
// function pointers. CatchableTypeArray has a count followed by N RVAs.
#[repr(C)]
#[derive(Clone, Copy)]
struct ThrowInfo {
    attributes: u32,
    destructor: i32,
    forward_compat: i32,
    table: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CatchableType {
    properties: u32,
    descriptor: i32,
    offsets: [i32; 3],
    size: i32,
    copy_ctor: i32,
}

const _: () = assert!(size_of::<ThrowInfo>() == 16 && size_of::<CatchableType>() == 28);

#[repr(C)]
struct ThrowData<const N: usize> {
    info: ThrowInfo,
    count: u32,
    rows: [i32; N],
    types: [CatchableType; N],
}

// Static ThrowInfo addresses are outside PE images, and RtlPcToFileHeader
// cannot recover the image-relative base chosen by a native ThrowSlab.
static NATIVE_BASES: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

pub(crate) fn native_throw_base(info: *const u8) -> Option<usize> {
    crate::thread::defer_lock(&NATIVE_BASES)
        .get(&(info as usize))
        .copied()
}

/// Static native exception metadata for a public, nonvirtual hierarchy at
/// offset zero. The data and its callbacks must be in the same 2 GiB span.
pub(crate) struct ThrowSlab<const N: usize> {
    data: UnsafeCell<MaybeUninit<ThrowData<N>>>,
    base: OnceLock<Option<usize>>,
}

// Only the OnceLock initializer writes the data, before publishing the base.
// The slab must be static so the image-relative offsets remain valid.
unsafe impl<const N: usize> Sync for ThrowSlab<N> {}

impl<const N: usize> ThrowSlab<N> {
    pub(crate) const fn new() -> Self {
        Self {
            data: UnsafeCell::new(MaybeUninit::uninit()),
            base: OnceLock::new(),
        }
    }

    /// Supply one (type descriptor, size, copy constructor) per catch type,
    /// most derived first. Use a distinct static per hierarchy and destructor
    /// policy. A non-null native unwind destructor must release the object
    /// allocation itself. Register native functions with VA_DISPATCH.
    pub(crate) fn metadata(
        &'static self,
        entries: [(*const u8, usize, *const ()); N],
        destructor: *const (),
    ) -> Option<(*const u8, usize)> {
        self.metadata_with_properties(entries, destructor, 0)
    }

    fn metadata_with_properties(
        &'static self,
        entries: [(*const u8, usize, *const ()); N],
        destructor: *const (),
        most_derived: u32,
    ) -> Option<(*const u8, usize)> {
        let raw = self.data.get().cast::<ThrowData<N>>();
        let base = *self.base.get_or_init(|| {
            if N == 0 {
                return None;
            }
            // Choose a common lower bound so both signed MSVC offsets and
            // unsigned PE RVAs resolve correctly, reserving zero for null.
            let start = raw as usize;
            let lowest = entries
                .iter()
                .flat_map(|&(descriptor, _, ctor)| [descriptor as usize, ctor as usize])
                .chain([start, destructor as usize])
                .filter(|&addr| addr != 0)
                .min()?;
            let base = lowest.checked_sub(1)? & !0xffff;
            let rva = |addr: usize| -> Option<i32> {
                if addr == 0 {
                    Some(0)
                } else {
                    i32::try_from(addr.checked_sub(base)?).ok()
                }
            };
            let mut data = ThrowData {
                info: ThrowInfo {
                    attributes: 0,
                    destructor: rva(destructor as usize)?,
                    forward_compat: 0,
                    table: rva(start + offset_of!(ThrowData<N>, count))?,
                },
                count: u32::try_from(N).ok()?,
                rows: [0; N],
                types: [CatchableType {
                    properties: 0,
                    descriptor: 0,
                    offsets: [0, -1, 0],
                    size: 0,
                    copy_ctor: 0,
                }; N],
            };
            let types = start + offset_of!(ThrowData<N>, types);
            data.types[0].properties = most_derived;
            for (i, (descriptor, size, ctor)) in entries.into_iter().enumerate() {
                if descriptor.is_null() || size == 0 {
                    return None;
                }
                data.rows[i] = rva(types + i * size_of::<CatchableType>())?;
                data.types[i].descriptor = rva(descriptor as usize)?;
                data.types[i].size = i32::try_from(size).ok()?;
                data.types[i].copy_ctor = rva(ctor as usize)?;
            }
            unsafe { raw.write(data) };
            crate::thread::defer_lock(&NATIVE_BASES).insert(start, base);
            Some(base)
        });
        Some((raw.cast(), base?))
    }
}

const TYPE_CONST: u32 = 1;
const TYPE_VOLATILE: u32 = 2;
const TYPE_UNALIGNED: u32 = 4;
const TYPE_REFERENCE: u32 = 8;
const TYPE_BAD_ALLOC_COMPAT: u32 = 0x80;
const TYPE_COMPLUS: u32 = 0x8000_0000;
const CLASS_SIMPLE: u32 = 1;
const CLASS_BY_REFERENCE_ONLY: u32 = 2;
const CLASS_VIRTUAL_BASE: u32 = 4;
const CLASS_WINRT: u32 = 8;
const CLASS_STD_BAD_ALLOC: u32 = 0x10;
const THROW_WINRT: u32 = 0x10;

#[derive(Debug)]
pub(crate) struct InvalidException;

pub(crate) fn displacement(base: usize, delta: i32) -> Result<usize, InvalidException> {
    base.checked_add_signed(delta as isize)
        .ok_or(InvalidException)
}

/// Read ABI metadata containing only integers and raw pointers. The caller
/// must ensure all bit patterns are valid for T and the mapping stays live.
pub(crate) unsafe fn read_record<T: Copy>(addr: usize) -> Result<T, InvalidException> {
    if addr == 0 || inaccessible(addr, size_of::<T>(), false).is_some() {
        return Err(InvalidException);
    }
    Ok((addr as *const T).read_unaligned())
}

// Different DLLs can describe the same type. A TypeDescriptor (unlike
// __std_type_info_data) includes the vftable as well as the cache field.
pub(crate) unsafe fn same_descriptor(left: usize, right: usize) -> Result<bool, InvalidException> {
    if left == 0 || right == 0 {
        return Err(InvalidException);
    }
    if left == right {
        return Ok(true);
    }
    let mut a = left.checked_add(16).ok_or(InvalidException)?;
    let mut b = right.checked_add(16).ok_or(InvalidException)?;
    loop {
        // A PE section can end in the middle of a page. Compare only the
        // readable prefix shared by both descriptors, stopping at NUL.
        let mut bytes = 4096 - (a & 4095).max(b & 4095);
        for address in [a, b] {
            if let Some(stop) = inaccessible(address, bytes, false) {
                bytes = stop.checked_sub(address).ok_or(InvalidException)?;
            }
        }
        if bytes == 0 {
            return Err(InvalidException);
        }
        for i in 0..bytes {
            let byte = ((a + i) as *const u8).read();
            if byte != ((b + i) as *const u8).read() {
                return Ok(false);
            }
            if byte == 0 {
                return Ok(true);
            }
        }
        a = a.checked_add(bytes).ok_or(InvalidException)?;
        b = b.checked_add(bytes).ok_or(InvalidException)?;
    }
}

struct Caught {
    object: usize,
    base: usize,
    ty: CatchableType,
}

#[derive(Clone, Copy, PartialEq)]
enum CopyMode {
    Filter,
    DeferConstructor,
    Construct,
}

/// A filter checks cv-qualification and resolves a rethrow through the
/// thread's current record. _is_exception_typeof only tests type membership.
unsafe fn find_caught_type(
    pointers: *mut c_void,
    wanted: *const u8,
    filter: Option<u32>,
) -> Result<Option<Caught>, InvalidException> {
    let record = read_record(pointers as usize)?;
    let mut args = exception_args(record).ok_or(InvalidException)?;
    if filter.is_some() && args[1] == 0 && args[2] == 0 {
        let current = __current_exception().read_unaligned();
        args = exception_args(current.cast()).ok_or(InvalidException)?;
    }
    let info: ThrowInfo = read_record(args[2] as usize)?;
    if let Some(flags) = filter {
        if info.attributes & (TYPE_CONST | TYPE_VOLATILE) & !flags != 0 {
            return Ok(None);
        }
    }
    let base = args[3] as usize;
    select_conversion(info, base, |conversion| {
        let ty: CatchableType = read_record(conversion as usize)?;
        let matches = same_descriptor(wanted as usize, displacement(base, ty.descriptor)?)?;
        Ok(matches.then_some(Caught {
            object: args[1] as usize,
            base,
            ty,
        }))
    })
}

/// Walk a CatchableTypeArray once, checking the entire RVA array before
/// indexing. Individual CatchableType records need not be adjacent.
unsafe fn select_conversion<T>(
    info: ThrowInfo,
    base: usize,
    mut select: impl FnMut(*const u8) -> Result<Option<T>, InvalidException>,
) -> Result<Option<T>, InvalidException> {
    if info.table == 0 {
        // The untyped native WinRT payload in vccorlib140 carries only
        // a WinRT tag. It can still reach a later catch (...).
        if info.attributes & THROW_WINRT != 0 {
            return Ok(None);
        }
        return Err(InvalidException);
    }
    let table = displacement(base, info.table)?;
    let count = usize::try_from(read_record::<i32>(table)?).map_err(|_| InvalidException)?;
    let rows = table
        .checked_add(size_of::<u32>())
        .ok_or(InvalidException)?;
    let bytes = count
        .checked_mul(size_of::<i32>())
        .ok_or(InvalidException)?;
    if inaccessible(rows, bytes, false).is_some() {
        return Err(InvalidException);
    }
    for i in 0..count {
        let offset = (rows as *const i32).add(i).read_unaligned();
        if offset == 0 {
            return Err(InvalidException);
        }
        if let Some(result) = select(displacement(base, offset)? as *const u8)? {
            return Ok(Some(result));
        }
    }
    Ok(None)
}

/// FH3 and FH4 retain the matching row address to build the catch object.
pub(crate) unsafe fn find_conversion(
    info: *const u8,
    throw_image: usize,
    mut accepts: impl FnMut(*const u8) -> Result<bool, InvalidException>,
) -> Result<Option<*const u8>, InvalidException> {
    select_conversion(read_record(info as usize)?, throw_image, |row| {
        Ok(accepts(row)?.then_some(row))
    })
}

// A normal guest destructor releases fields but does not free the throw
// object's storage. Track only separately allocated copies, keyed by both
// address and metadata so an unrelated exception cannot claim ownership.
// The map is process-wide because an exception_ptr may cross threads.
static EXCEPTION_COPIES: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

pub(crate) fn take_exception_copy(object: usize, info: usize) -> bool {
    let mut copies = crate::thread::defer_lock(&EXCEPTION_COPIES);
    if copies.get(&object) != Some(&info) {
        return false;
    }
    copies.remove(&object);
    true
}

/// Duplicate the most-derived catchable type for exception_ptr capture or
/// rethrow. On success, substitute this pointer into a copy of the record and
/// pass that record to destruct_exception_object exactly once.
pub(crate) unsafe fn copy_exception_object(
    record: *const ExceptionRecord,
) -> Result<*mut c_void, InvalidException> {
    let [_, object, info, base] = exception_args(record).ok_or(InvalidException)?;
    let object = object as usize;
    let info = info as usize;
    let base = base as usize;
    let native = native_throw_base(info as *const u8);
    if object == 0 || native.is_some_and(|registered| base != registered) {
        return Err(InvalidException);
    }
    let metadata: ThrowInfo = read_record(info)?;
    let ty: CatchableType =
        select_conversion(metadata, base, |row| Ok(Some(read_record(row as usize)?)))?
            .ok_or(InvalidException)?;
    let size = usize::try_from(ty.size).map_err(|_| InvalidException)?;
    if size == 0 || inaccessible(object, size, false).is_some() {
        return Err(InvalidException);
    }
    let copy = crate::heap::alloc(size, false);
    if copy.is_null() {
        return Err(InvalidException);
    }
    let caught = Caught { object, base, ty };
    if caught.copy(copy.cast(), 0, CopyMode::Filter).is_err() {
        super::heap::free(copy);
        return Err(InvalidException);
    }
    if native.is_none() || metadata.destructor == 0 {
        crate::thread::defer_lock(&EXCEPTION_COPIES).insert(copy as usize, info);
    }
    Ok(copy)
}

/// Resolve an MSVC PMD shared by RTTI base descriptors and EH catchable types.
/// A virtual base offset is relative to the field containing the vbtable pointer.
pub(crate) unsafe fn adjust_pointer(
    mut object: usize,
    offsets: [i32; 3],
) -> Result<usize, InvalidException> {
    if object == 0 {
        return Ok(0);
    }
    let [member, vbptr, vbslot] = offsets;
    if vbptr >= 0 {
        object = displacement(object, vbptr)?;
        let table = read_record::<usize>(object)?;
        if table == 0 {
            return Err(InvalidException);
        }
        let offset = read_record::<i32>(displacement(table, vbslot)?)?;
        object = displacement(object, offset)?;
    }
    displacement(object, member)
}

impl Caught {
    unsafe fn copy(
        &self,
        dest: *mut *mut c_void,
        flags: u32,
        mode: CopyMode,
    ) -> Result<i32, InvalidException> {
        if flags & TYPE_REFERENCE != 0 {
            let address = adjust_pointer(self.object, self.ty.offsets)?;
            if inaccessible(address, 1, false).is_some()
                || inaccessible(dest as usize, size_of::<usize>(), true).is_some()
            {
                return Err(InvalidException);
            }
            dest.write_unaligned(address as *mut c_void);
            return Ok(0);
        }

        let size = usize::try_from(self.ty.size).map_err(|_| InvalidException)?;
        let simple = self.ty.properties & CLASS_SIMPLE != 0;
        let source = if simple {
            self.object
        } else {
            adjust_pointer(self.object, self.ty.offsets)?
        };
        if size == 0
            || source == 0
            || inaccessible(source, size, false).is_some()
            || inaccessible(dest as usize, size, true).is_some()
        {
            return Err(InvalidException);
        }
        if !simple && self.ty.copy_ctor != 0 {
            let ctor = displacement(self.base, self.ty.copy_ctor)?;
            if inaccessible(ctor, 1, false).is_some() || crate::is_unregistered_host_text(ctor) {
                return Err(InvalidException);
            }
            let with_vbases = u64::from(self.ty.properties & CLASS_VIRTUAL_BASE != 0);
            if mode == CopyMode::DeferConstructor {
                return Ok(1 + with_vbases as i32);
            }
            crate::call_guest8(ctor, dest as u64, source as u64, with_vbases, 0, 0, 0, 0, 0);
            return Ok(0);
        }

        // A simple pointer needs the pointee adjusted, not the address of
        // the thrown pointer. Compute it before touching overlapping buffers.
        let adjusted = if simple && size == size_of::<usize>() {
            Some(adjust_pointer(
                (source as *const usize).read_unaligned(),
                self.ty.offsets,
            )?)
        } else {
            None
        };
        if mode == CopyMode::Filter && simple && self.ty.properties & CLASS_WINRT != 0 {
            // A WinRT handle is a single IUnknown pointer. Do not fetch a
            // full pointer or change ownership for a truncated value.
            if size != size_of::<usize>() {
                return Err(InvalidException);
            }
            let unknown = read_record::<*mut c_void>(self.object)?;
            if !unknown.is_null() {
                let table = read_record::<usize>(unknown as usize)?;
                let add_ref = read_record::<usize>(displacement(table, 8)?)?;
                if inaccessible(add_ref, 1, false).is_some()
                    || crate::is_unregistered_host_text(add_ref)
                {
                    return Err(InvalidException);
                }
                crate::com::com_call_add_ref(unknown);
            }
        }
        if let Some(value) = adjusted {
            dest.write_unaligned(value as *mut c_void);
        } else {
            ptr::copy(source as *const u8, dest.cast::<u8>(), size);
        }
        Ok(0)
    }
}

pub unsafe extern "win64" fn __CxxExceptionFilter(
    pointers: *mut c_void,
    ty: *const u8,
    flags: u32,
    copy: *mut *mut c_void,
) -> i32 {
    const CONTINUE_SEARCH: i32 = 0;
    const EXECUTE_HANDLER: i32 = 1;
    if pointers.is_null() {
        return CONTINUE_SEARCH;
    }
    if ty.is_null() {
        return EXECUTE_HANDLER; // catch (...)
    }
    let Ok(Some(caught)) = find_caught_type(pointers, ty, Some(flags)) else {
        return CONTINUE_SEARCH;
    };
    if !copy.is_null() && caught.copy(copy, flags, CopyMode::Filter).is_err() {
        return CONTINUE_SEARCH;
    }
    EXECUTE_HANDLER
}

// The 140 .spec declares this as a stub. MinGW-w64 eh.h and the 140 import
// definitions confirm the two pointer arguments of the MSVCR120 entry point.
pub unsafe extern "win64" fn _is_exception_typeof(ty: *const u8, pointers: *mut c_void) -> i32 {
    match find_caught_type(pointers, ty, None) {
        Ok(found) => i32::from(found.is_some()),
        Err(_) => super::runtime::terminate(),
    }
}

pub(crate) unsafe fn is_bad_alloc(pointers: *mut c_void) -> bool {
    matches!(
        find_caught_type(pointers, bad_alloc_table().descriptor(0), None),
        Ok(Some(_))
    )
}

// Wine lists these three names as stubs. The Win64 ABI is documented by
// MSVC 14.16 include/ehdata.h and crt/src/vcruntime/{frame.cpp,ehhelpers.h}.
// HandlerType RVAs refer to the catching image. CatchableType RVAs refer to
// the throwing image, which may belong to a different DLL.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct HandlerType {
    pub(crate) flags: u32,
    pub(crate) descriptor: i32,
    pub(crate) offset: i32,
    pub(crate) handler: i32,
    pub(crate) frame: i32,
}

const _: () = assert!(size_of::<HandlerType>() == 20);

enum CatchFrame {
    Registration(*mut c_void),
    Establisher(usize),
}

impl HandlerType {
    unsafe fn descriptor(self, image: usize) -> Result<Option<usize>, InvalidException> {
        if self.descriptor == 0 {
            return Ok(None);
        }
        let addr = displacement(image, self.descriptor)?;
        let first = read_record::<u8>(displacement(addr, 16)?)?;
        Ok((first != 0).then_some(addr))
    }

    pub(crate) unsafe fn accepts_at(
        self,
        conversion: *const u8,
        thrown: *const u8,
        image: usize,
        throw_image: usize,
    ) -> Result<bool, InvalidException> {
        let Some(wanted) = self.descriptor(image)? else {
            return Ok(true);
        };
        let ty: CatchableType = read_record(conversion as usize)?;
        if self.flags & TYPE_BAD_ALLOC_COMPAT != 0 && ty.properties & CLASS_STD_BAD_ALLOC != 0 {
            return Ok(true);
        }
        if ty.properties & CLASS_BY_REFERENCE_ONLY != 0 && self.flags & TYPE_REFERENCE == 0 {
            return Ok(false);
        }
        let info: ThrowInfo = read_record(thrown as usize)?;
        if info.attributes & (TYPE_CONST | TYPE_VOLATILE | TYPE_UNALIGNED) & !self.flags != 0 {
            return Ok(false);
        }
        same_descriptor(wanted, displacement(throw_image, ty.descriptor)?)
    }

    pub(crate) unsafe fn construct_at(
        self,
        record: *const ExceptionRecord,
        establisher: usize,
        conversion: *const u8,
        image: usize,
        throw_image: usize,
    ) -> Result<(), InvalidException> {
        self.build(
            record,
            CatchFrame::Establisher(establisher),
            conversion,
            image,
            throw_image,
            CopyMode::Construct,
        )?;
        Ok(())
    }

    unsafe fn build(
        self,
        record: *const ExceptionRecord,
        frame: CatchFrame,
        conversion: *const u8,
        image: usize,
        throw_image: usize,
        mode: CopyMode,
    ) -> Result<i32, InvalidException> {
        let direct = self.flags & TYPE_COMPLUS != 0;
        if (!direct && self.offset == 0) || self.descriptor(image)?.is_none() {
            return Ok(0);
        }
        // Managed callers provide the destination itself. An x64 native
        // registration instead holds the address of the establisher frame.
        let base = match frame {
            CatchFrame::Registration(node) if !direct => read_record::<usize>(node as usize)?,
            CatchFrame::Registration(node) => node as usize,
            CatchFrame::Establisher(addr) => addr,
        };
        let dest = if direct {
            base as *mut *mut c_void
        } else {
            displacement(base, self.offset)? as *mut *mut c_void
        };
        let ty: CatchableType = read_record(conversion as usize)?;
        let mut caught = Caught {
            object: 0,
            base: throw_image,
            ty,
        };
        if self.flags & TYPE_BAD_ALLOC_COMPAT != 0 && ty.properties & CLASS_STD_BAD_ALLOC != 0 {
            let callback = super::runtime::winrt_oom_callback();
            if callback != 0 {
                if inaccessible(callback, 1, false).is_some()
                    || crate::is_unregistered_host_text(callback)
                {
                    return Err(InvalidException);
                }
                caught.object = crate::call_guest8(callback, 0, 0, 0, 0, 0, 0, 0, 0) as usize;
                if inaccessible(caught.object, 1, false).is_some() {
                    return Err(InvalidException);
                }
                return caught.copy(dest, TYPE_REFERENCE, mode);
            }
        }
        // The caller already selected the conversion. Only the thrown
        // object's address is required from the exception record.
        let object_offset = offset_of!(ExceptionRecord, information) + size_of::<u64>();
        caught.object = read_record(displacement(record as usize, object_offset as i32)?)?;
        if caught.object == 0 {
            return Err(InvalidException);
        }
        caught.copy(dest, self.flags, mode)
    }
}

pub unsafe extern "win64" fn __TypeMatch(
    handler: *const u8,
    conversion: *const u8,
    thrown: *const u8,
) -> i32 {
    let accepted = read_record::<HandlerType>(handler as usize)
        .and_then(|h| h.accepts_at(conversion, thrown, _GetImageBase(), _GetThrowImageBase()));
    i32::from(accepted.unwrap_or(false))
}

/// Nontrivial user-defined classes defer their copy constructor to the
/// caller. Return 1 for ordinary classes or 2 for a virtual-base constructor.
pub unsafe extern "win64" fn __BuildCatchObjectHelper(
    record: *const ExceptionRecord,
    frame: *mut c_void,
    handler: *const u8,
    conversion: *const u8,
) -> i32 {
    read_record::<HandlerType>(handler as usize)
        .and_then(|h| {
            h.build(
                record,
                CatchFrame::Registration(frame),
                conversion,
                _GetImageBase(),
                _GetThrowImageBase(),
                CopyMode::DeferConstructor,
            )
        })
        .unwrap_or_else(|_| super::runtime::terminate())
}

pub unsafe extern "win64" fn __BuildCatchObject(
    record: *const ExceptionRecord,
    frame: *mut c_void,
    handler: *const u8,
    conversion: *const u8,
) {
    read_record::<HandlerType>(handler as usize)
        .and_then(|h| {
            h.build(
                record,
                CatchFrame::Registration(frame),
                conversion,
                _GetImageBase(),
                _GetThrowImageBase(),
                CopyMode::Construct,
            )
        })
        .unwrap_or_else(|_| super::runtime::terminate());
}

// Exception objects and nonvirtual base chains from Wine 12.0-rc2
// dlls/msvcrt/{cpp.c,cppexcept.h} and dlls/msvcp90/exception.c (MSVCP 140).
// Copyright 2010 Piotr Caban for CodeWeavers. LGPL-2.1-or-later.
use crate::misc::msvcp140::rtti;
use crate::misc::vcruntime140::{throw_cxx_exception_with_base, StdExceptionData};
use crate::Ptr;
use std::cell::Cell;

#[repr(C)]
struct StdException {
    vtable: *const Ptr,
    data: StdExceptionData,
}

#[repr(C)]
struct RegexError {
    base: StdException,
    code: i32,
}

const _: () = assert!(size_of::<StdException>() == 24 && size_of::<RegexError>() == 32);

// VC120 and older runtimes store an int at offset 16 (Wine msvcrt/cxx.h).
// The modern bool occupies its low byte. Populate the complete field on
// construction so both versions can consume objects made by the same code.
unsafe fn set_exception_ownership(object: *mut StdException, owned: u8) {
    ptr::addr_of_mut!((*object).data.do_free)
        .cast::<u32>()
        .write_unaligned(u32::from(owned));
}

unsafe extern "win64" fn exception_what(this: *const StdException) -> *const c_char {
    let name = ptr::addr_of!((*this).data.what).read_unaligned();
    if name.is_null() {
        c"Unknown exception".as_ptr()
    } else {
        name
    }
}

unsafe extern "win64" fn deleting_dtor<T>(this: *mut T, flags: u32) -> *mut T {
    rtti::deleting_dtor(this, flags, |object| {
        __std_exception_destroy(ptr::addr_of_mut!((*object.cast::<StdException>()).data));
    })
}

thread_local! {
    // A failing allocator must still be able to throw std::bad_alloc. Keep
    // emergency storage alive across dispatch, never on the unwound stack.
    static EMERGENCY: (Cell<bool>, UnsafeCell<MaybeUninit<StdException>>) =
        const { (Cell::new(false), UnsafeCell::new(MaybeUninit::uninit())) };
}

unsafe extern "win64" fn exception_unwind(this: *mut StdException) {
    __std_exception_destroy(ptr::addr_of_mut!((*this).data));
    EMERGENCY.with(|(busy, slot)| {
        if this == slot.get().cast() {
            busy.set(false);
        } else {
            super::heap::free(this.cast());
        }
    });
}

struct Payload {
    object: *mut StdException,
    info: *const u8,
    base: usize,
}

impl Payload {
    unsafe fn raise(self) -> ! {
        throw_cxx_exception_with_base(self.object.cast(), self.info, self.base);
        // The exception is noncontinuable.
        super::runtime::terminate()
    }
}

#[repr(C)]
struct ExceptionClass<const N: usize> {
    table: rtti::Table<2, N>,
    copies: [Ptr; N],
    size: usize,
    slab: ThrowSlab<N>,
}

impl<const N: usize> ExceptionClass<N> {
    const fn new<T>(address: *const Self, names: [&[u8]; N], copies: [Ptr; N]) -> Self {
        // The RTTI table begins at the address of this static.
        assert!(offset_of!(Self, table) == 0);
        Self {
            table: rtti::Table::new(
                address.cast(),
                names,
                [
                    Ptr(deleting_dtor::<T> as *const ()),
                    Ptr(exception_what as *const ()),
                ],
            ),
            copies,
            size: size_of::<T>(),
            slab: ThrowSlab::new(),
        }
    }

    unsafe fn prepare(&'static self, message: Option<&[u8]>, code: i32) -> Option<Payload> {
        // Register the addresses actually stored in these tables. Separate
        // codegen units can emit distinct copies of a generic destructor.
        rtti::register_slots(&self.table.slots);
        rtti::register_slots(&self.copies);
        let unwind = exception_unwind as *const ();
        crate::register_native_va(unwind as u64, unwind as usize);
        let types = std::array::from_fn(|i| {
            let size = if i == 0 {
                self.size
            } else {
                size_of::<StdException>()
            };
            (self.table.descriptor(i), size, self.copies[i].0)
        });
        let emergency = ptr::eq(self.table.slots.as_ptr(), bad_alloc_table().slots.as_ptr());
        let (info, base) = if emergency {
            self.slab
                .metadata_with_properties(types, unwind, CLASS_STD_BAD_ALLOC)
        } else {
            self.slab.metadata(types, unwind)
        }?;
        let object = crate::heap::alloc(self.size, true).cast::<StdException>();
        let object = if !object.is_null() {
            object
        } else if emergency {
            EMERGENCY.with(|(busy, slot)| (!busy.replace(true)).then_some(slot.get().cast()))?
        } else {
            return None;
        };
        let mut what = ptr::null();
        let mut do_free = 0;
        if let Some(bytes) = message {
            let owned = crate::heap::alloc(bytes.len() + 1, false).cast::<u8>();
            if !owned.is_null() {
                ptr::copy_nonoverlapping(bytes.as_ptr(), owned, bytes.len());
                owned.add(bytes.len()).write(0);
                what = owned.cast();
                do_free = 1;
            } else if emergency {
                // bad_alloc's fallback must outlive any diagnostic snapshot.
                what = c"bad allocation".as_ptr();
            } else {
                super::heap::free(object.cast());
                return None;
            }
        }
        ptr::addr_of_mut!((*object).vtable).write_unaligned(self.table.slots.as_ptr());
        ptr::addr_of_mut!((*object).data.what).write_unaligned(what);
        set_exception_ownership(object, do_free);
        if self.size == size_of::<RegexError>() {
            ptr::addr_of_mut!((*object.cast::<RegexError>()).code).write_unaligned(code);
        }
        Some(Payload { object, info, base })
    }
}

// Each catchable base needs its own copy constructor so catching a derived
// exception by value slices the object and installs the base's vtable.
macro_rules! exception_classes {
    (@name global $name:ident) => { concat!(".?AV", stringify!($name), "@@").as_bytes() };
    (@name $scope:ident $name:ident) => {
        concat!(".?AV", stringify!($name), "@", stringify!($scope), "@@").as_bytes()
    };
    ($($scope:ident :: $name:ident : $storage:ty, $count:literal $(, $base:ident)*;)+) => {
        $(
            pub(in crate::ucrt::cxx) mod $name {
                use super::*;
                pub(super) const NAME: &[u8] = exception_classes!(@name $scope $name);
                pub(in crate::ucrt::cxx) static CLASS: ExceptionClass<$count> = ExceptionClass::new::<$storage>(
                    &raw const CLASS,
                    [NAME, $(super::$base::NAME,)*],
                    [Ptr(copy as *const ()), $(Ptr(super::$base::copy as *const ()),)*],
                );

                pub(super) unsafe extern "win64" fn copy(
                    dest: *mut StdException,
                    source: *const StdException,
                ) -> *mut StdException {
                    rtti::register_slots(&CLASS.table.slots);
                    ptr::addr_of_mut!((*dest).vtable).write_unaligned(CLASS.table.slots.as_ptr());
                    __std_exception_copy(
                        ptr::addr_of!((*source).data),
                        ptr::addr_of_mut!((*dest).data),
                    );
                    let owned = ptr::addr_of!((*dest).data.do_free).read_unaligned();
                    set_exception_ownership(dest, owned);
                    if size_of::<$storage>() == size_of::<RegexError>() {
                        let code = ptr::addr_of!((*source.cast::<RegexError>()).code).read_unaligned();
                        ptr::addr_of_mut!((*dest.cast::<RegexError>()).code).write_unaligned(code);
                    }
                    dest
                }
            }
        )+

        pub(in crate::ucrt::cxx) fn register_copies() {
            rtti::register_slots(&[$($name::CLASS.copies[0],)+]);
        }
    };
}

exception_classes! {
    std::exception: StdException, 1;
    std::bad_cast: StdException, 2, exception;
    std::bad_typeid: StdException, 2, exception;
    std::__non_rtti_object: StdException, 3, bad_typeid, exception;
    std::bad_alloc: StdException, 2, exception;
    std::bad_function_call: StdException, 2, exception;
    std::logic_error: StdException, 2, exception;
    std::invalid_argument: StdException, 3, logic_error, exception;
    std::length_error: StdException, 3, logic_error, exception;
    std::out_of_range: StdException, 3, logic_error, exception;
    std::runtime_error: StdException, 2, exception;
    std::range_error: StdException, 3, runtime_error, exception;
    // MS STL stl/inc/stdexcept and stl/src/xthrow.cpp confirm _Xoverflow_error.
    std::overflow_error: StdException, 3, runtime_error, exception;
    std::regex_error: RegexError, 3, runtime_error, exception;
    Concurrency::invalid_multiple_scheduling: StdException, 2, exception;
    Concurrency::missing_wait: StdException, 2, exception;
    Concurrency::invalid_scheduler_policy_key: StdException, 2, exception;
    Concurrency::invalid_scheduler_policy_value: StdException, 2, exception;
    Concurrency::invalid_scheduler_policy_thread_specification: StdException, 2, exception;
    Concurrency::improper_lock: StdException, 2, exception;
    Concurrency::improper_scheduler_attach: StdException, 2, exception;
    Concurrency::improper_scheduler_detach: StdException, 2, exception;
    // MSVC 14.16 include/concrt.h and include/agents.h, agent::wait.
    Concurrency::operation_timed_out: StdException, 2, exception;
    Concurrency::task_canceled: StdException, 2, exception;
    Concurrency::invalid_link_target: StdException, 2, exception;
    Concurrency::message_not_found: StdException, 2, exception;
    Concurrency::bad_target: StdException, 2, exception;
    // MSVC 14.16 include/pplinterface.h, set_task_execution_resources.
    Concurrency::invalid_operation: StdException, 2, exception;
    // MSVC 14.16 include/concrt.h and crt/src/concrt/{SchedulerBase,
    // ExternalContextBase}.cpp throw these default-constructed classes.
    Concurrency::default_scheduler_exists: StdException, 2, exception;
    Concurrency::invalid_oversubscribe_operation: StdException, 2, exception;
    Concurrency::context_self_unblock: StdException, 2, exception;
}

// Wine msvcrt/cpp.c distinguishes the global pre-VC80 names from the
// std namespace. A catch in one generation must not match the other.
mod legacy {
    use super::*;

    exception_classes! {
        global::exception: StdException, 1;
        global::bad_cast: StdException, 2, exception;
        global::bad_typeid: StdException, 2, exception;
        global::__non_rtti_object: StdException, 3, bad_typeid, exception;
    }
}

pub(crate) fn register_host_thunks() {
    rtti::register_slots(&exception_table(false).slots);
    rtti::register_slots(&regex_error::CLASS.table.slots);
    let unwind = exception_unwind as *const ();
    crate::register_native_va(unwind as u64, unwind as usize);
    register_copies();
    legacy::register_copies();
}

// Constructors, exported vftables and throw metadata use the same address.
macro_rules! exception_tables {
    ($($table:ident : $name:ident, $count:literal;)+) => {
        $(
            pub(crate) const fn $table(legacy: bool) -> &'static rtti::Table<2, $count> {
                if legacy { &legacy::$name::CLASS.table } else { &$name::CLASS.table }
            }
        )+
    };
}

exception_tables! {
    exception_table: exception, 1;
    bad_cast_table: bad_cast, 2;
    bad_typeid_table: bad_typeid, 2;
    non_rtti_table: __non_rtti_object, 3;
}

pub(crate) const fn task_canceled_table() -> &'static rtti::Table<2, 2> {
    &task_canceled::CLASS.table
}

pub(crate) const fn bad_alloc_table() -> &'static rtti::Table<2, 2> {
    &bad_alloc::CLASS.table
}

// VC120 and ConcRT140 use the same layout for these Concurrency exceptions.
// Each derives directly from std::exception and has no additional fields.
#[derive(Clone, Copy)]
pub(crate) enum ConcurrencyFailure {
    InvalidMultipleScheduling,
    MissingWait,
    InvalidSchedulerPolicyKey,
    InvalidSchedulerPolicyValue,
    InvalidSchedulerPolicyThreadSpecification,
    ImproperLock,
    ImproperSchedulerAttach,
    ImproperSchedulerDetach,
    OperationTimedOut,
    InvalidOperation,
    DefaultSchedulerExists,
    InvalidOversubscribeOperation,
    ContextSelfUnblock,
    TaskCanceled,
    InvalidLinkTarget,
    MessageNotFound,
    BadTarget,
}

impl ConcurrencyFailure {
    fn class(self) -> &'static ExceptionClass<2> {
        match self {
            Self::InvalidMultipleScheduling => &invalid_multiple_scheduling::CLASS,
            Self::MissingWait => &missing_wait::CLASS,
            Self::InvalidSchedulerPolicyKey => &invalid_scheduler_policy_key::CLASS,
            Self::InvalidSchedulerPolicyValue => &invalid_scheduler_policy_value::CLASS,
            Self::InvalidSchedulerPolicyThreadSpecification => {
                &invalid_scheduler_policy_thread_specification::CLASS
            }
            Self::ImproperLock => &improper_lock::CLASS,
            Self::ImproperSchedulerAttach => &improper_scheduler_attach::CLASS,
            Self::ImproperSchedulerDetach => &improper_scheduler_detach::CLASS,
            Self::OperationTimedOut => &operation_timed_out::CLASS,
            Self::InvalidOperation => &invalid_operation::CLASS,
            Self::DefaultSchedulerExists => &default_scheduler_exists::CLASS,
            Self::InvalidOversubscribeOperation => &invalid_oversubscribe_operation::CLASS,
            Self::ContextSelfUnblock => &context_self_unblock::CLASS,
            Self::TaskCanceled => &task_canceled::CLASS,
            Self::InvalidLinkTarget => &invalid_link_target::CLASS,
            Self::MessageNotFound => &message_not_found::CLASS,
            Self::BadTarget => &bad_target::CLASS,
        }
    }

    unsafe fn payload(self, message: Option<&CStr>) -> Option<Payload> {
        self.class().prepare(message.map(CStr::to_bytes), 0)
    }
}

pub(crate) fn concurrency_table(kind: ConcurrencyFailure) -> &'static rtti::Table<2, 2> {
    let table = &kind.class().table;
    rtti::register_slots(&table.slots);
    table
}

pub(crate) unsafe fn throw_concurrency_failure(
    kind: ConcurrencyFailure,
    message: Option<&'static CStr>,
) -> ! {
    kind.payload(message)
        .unwrap_or_else(|| throw_bad_alloc())
        .raise()
}

// Names, base chains and diagnostics follow Wine 12.0-rc2 dlls/msvcrt/cpp.c.
#[derive(Clone, Copy)]
pub(crate) enum RttiFailure {
    BadCast,
    NullTypeId,
    UnreadableTypeId,
    UnreadableCast,
}

unsafe fn rtti_payload(failure: RttiFailure, legacy: bool) -> Option<Payload> {
    let (cast, typeid, non_rtti) = if legacy {
        (
            &legacy::bad_cast::CLASS,
            &legacy::bad_typeid::CLASS,
            &legacy::__non_rtti_object::CLASS,
        )
    } else {
        (
            &bad_cast::CLASS,
            &bad_typeid::CLASS,
            &__non_rtti_object::CLASS,
        )
    };
    match failure {
        RttiFailure::BadCast => cast.prepare(Some(b"Bad dynamic_cast!"), 0),
        RttiFailure::NullTypeId => typeid.prepare(Some(b"Attempted a typeid of NULL pointer!"), 0),
        RttiFailure::UnreadableTypeId => {
            non_rtti.prepare(Some(b"Bad read pointer - no RTTI data!"), 0)
        }
        RttiFailure::UnreadableCast => {
            non_rtti.prepare(Some(b"Access violation - no RTTI data!"), 0)
        }
    }
}

pub(crate) unsafe fn throw_rtti_failure(failure: RttiFailure) -> ! {
    rtti_payload(failure, false)
        .unwrap_or_else(|| throw_bad_alloc())
        .raise()
}

pub(crate) unsafe fn throw_legacy_rtti_failure(failure: RttiFailure) -> ! {
    // Pre-VC80 has no std::bad_alloc fallback for a failed allocation.
    rtti_payload(failure, true)
        .unwrap_or_else(|| super::runtime::terminate())
        .raise()
}

pub(crate) unsafe fn throw_bad_alloc() -> ! {
    bad_alloc::CLASS
        .prepare(Some(b"bad allocation"), 0)
        .unwrap_or_else(|| super::runtime::terminate())
        .raise()
}

pub(crate) unsafe fn throw_bad_function_call() -> ! {
    bad_function_call::CLASS
        .prepare(Some(b"bad function call"), 0)
        .unwrap_or_else(|| throw_bad_alloc())
        .raise()
}

pub(crate) enum StdFailure {
    InvalidArgument,
    LengthError,
    OutOfRange,
    RuntimeError,
    RangeError,
    OverflowError,
}

// The _X* functions can receive guest memory. Keep its snapshot only until
// the throw object owns a separate copy. Dispatch need not return through
// this Rust frame, so no Vec may remain live at the call to raise().
fn std_failure_payload(kind: StdFailure, message: *const c_char) -> Option<Payload> {
    let bytes = if message.is_null() {
        None
    } else {
        match crate::kernel32::memory::read_terminated_bytes::<1>(
            message as usize,
            crate::strings::DEFAULT_MAX_STR_LEN,
        ) {
            Ok(text) => Some(text),
            Err(error) => {
                log::warn!("cannot copy C++ exception diagnostic (error {error})");
                return None;
            }
        }
    };
    let message = bytes.as_deref();
    unsafe {
        match kind {
            StdFailure::InvalidArgument => invalid_argument::CLASS.prepare(message, 0),
            StdFailure::LengthError => length_error::CLASS.prepare(message, 0),
            StdFailure::OutOfRange => out_of_range::CLASS.prepare(message, 0),
            StdFailure::RuntimeError => runtime_error::CLASS.prepare(message, 0),
            StdFailure::RangeError => range_error::CLASS.prepare(message, 0),
            StdFailure::OverflowError => overflow_error::CLASS.prepare(message, 0),
        }
    }
}

pub(crate) unsafe fn throw_std_failure(kind: StdFailure, message: *const c_char) -> ! {
    std_failure_payload(kind, message)
        .unwrap_or_else(|| throw_bad_alloc())
        .raise()
}

pub(crate) fn regex_message(code: i32) -> &'static CStr {
    match code {
        0 => c"regex_error(error_collate)",
        1 => c"regex_error(error_ctype)",
        2 => c"regex_error(error_escape)",
        3 => c"regex_error(error_backref)",
        4 => c"regex_error(error_brack)",
        5 => c"regex_error(error_paren)",
        6 => c"regex_error(error_brace)",
        7 => c"regex_error(error_badbrace)",
        8 => c"regex_error(error_range)",
        9 => c"regex_error(error_space)",
        10 => c"regex_error(error_badrepeat)",
        11 => c"regex_error(error_complexity)",
        12 => c"regex_error(error_stack)",
        13 => c"regex_error(error_parse)",
        14 => c"regex_error(error_syntax)",
        _ => c"regex_error",
    }
}

unsafe fn regex_payload(code: i32) -> Option<Payload> {
    regex_error::CLASS.prepare(Some(regex_message(code).to_bytes()), code)
}

pub(crate) unsafe fn throw_regex_error(code: i32) -> ! {
    regex_payload(code)
        .unwrap_or_else(|| throw_bad_alloc())
        .raise()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{first_entry_slist, InitializeSListHead, QueryDepthSList};
    use crate::unwind::CXX_EXCEPTION;
    use std::sync::Barrier;

    // Wine 12.0-rc2 dlls/ucrtbase/tests/cpp.c, Copyright 2016 Daniel Lehman
    // (Esri), LGPL-2.1-or-later. Exercise both naturally aligned and odd
    // cache fields concurrently, with a single published allocation.
    #[test]
    fn cached_name_has_one_list_node_and_a_separate_legacy_owner() {
        unsafe {
            for offset in [0, 1] {
                let mut descriptor = [0_u64; 6];
                let data = descriptor.as_mut_ptr().cast::<u8>().add(offset);
                let mut header = [0_u64; 4];
                let root = header.as_mut_ptr().cast::<u8>().add(offset).cast();
                InitializeSListHead(root);
                let raw = c".?AVBuffer@io@@".to_bytes_with_nul();
                ptr::copy_nonoverlapping(raw.as_ptr(), data.add(8), raw.len());
                assert!(__std_type_info_name(data.cast(), ptr::null_mut()).is_null());
                assert!(__std_type_info_name(data.cast(), usize::MAX as _).is_null());
                assert!(__std_type_info_name(usize::MAX as _, root.cast()).is_null());
                assert_eq!(QueryDepthSList(root), 0);
                assert!(data.cast::<*const c_char>().read_unaligned().is_null());
                let barrier = Barrier::new(4);
                let data_addr = data as usize;
                let head_addr = root as usize;
                let names = std::thread::scope(|s| {
                    let workers = std::array::from_fn::<_, 4, _>(|_| {
                        s.spawn(|| {
                            barrier.wait();
                            __std_type_info_name(data_addr as _, head_addr as _) as usize
                        })
                    });
                    workers.map(|w| w.join().unwrap())
                });
                assert_ne!(names[0], 0);
                assert_eq!(names, [names[0]; 4]);
                let name = names[0] as *const c_char;
                assert_eq!(CStr::from_ptr(name), c"class io::Buffer");
                assert_eq!(data.cast::<*const c_char>().read_unaligned(), name);
                assert_eq!(__std_type_info_name(data.cast(), ptr::null_mut()), name);
                assert_eq!(QueryDepthSList(root), 1);
                let block = first_entry_slist(root);
                assert_eq!(
                    block.cast::<u8>().add(SLIST_ENTRY_SIZE),
                    name.cast_mut().cast()
                );
                let external = crate::ucrt::heap::malloc(SLIST_ENTRY_SIZE);
                InterlockedPushEntrySList(root, external.cast());
                __std_type_info_destroy_list(root.cast());
                assert_eq!(QueryDepthSList(root), 0);
                assert!(!crate::heap::is_ours(block));
                assert!(!crate::heap::is_ours(external));
                assert_eq!(data.cast::<*const c_char>().read_unaligned(), name);
                __std_type_info_destroy_list(root.cast());

                data.cast::<*const c_char>().write_unaligned(ptr::null());
                let legacy = legacy_type_info_name(data.cast());
                assert_eq!(CStr::from_ptr(legacy), c"class io::Buffer");
                assert_eq!(legacy_type_info_name(data.cast()), legacy);
                assert!(crate::heap::is_ours(legacy.cast_mut().cast()));
                crate::ucrt::heap::free(legacy.cast_mut().cast());
            }
            assert!(__std_type_info_name(ptr::null_mut(), ptr::null_mut()).is_null());
            __std_type_info_destroy_list(ptr::null_mut());
            __std_type_info_destroy_list(usize::MAX as _);
        }
    }

    #[test]
    fn type_identity_skips_the_prefix_and_exception_copy_tracks_ownership() {
        unsafe {
            let mut a = [0_u8; 14];
            let mut b = a;
            a[8] = b'.';
            b[8] = b'?';
            assert_eq!(__std_type_info_hash(a.as_ptr()), 0xcbf2_9ce4_4fd0_bfc1);
            assert_eq!(__std_type_info_compare(a.as_ptr(), b.as_ptr()), 0);
            b[9] = 1;
            assert_eq!(__std_type_info_hash(b.as_ptr()), 0xaf63_bc4c_2962_0a60);
            assert!(__std_type_info_compare(a.as_ptr(), b.as_ptr()) < 0);

            let mut raw = [0_u64; 6];
            let from = raw
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<StdExceptionData>();
            let to = from.add(1);
            let message = c"checked".as_ptr();
            for (what, do_free) in [(message, 0), (message, 0x42), (ptr::null(), 1)] {
                from.write_unaligned(StdExceptionData { what, do_free });
                __std_exception_copy(from, to);
                let copied = to.read_unaligned();
                if do_free != 0 && !what.is_null() {
                    assert_ne!(copied.what, what);
                    assert_eq!(CStr::from_ptr(copied.what), c"checked");
                    assert_eq!(copied.do_free, 1);
                } else {
                    assert_eq!(copied.what, what);
                    assert_eq!(copied.do_free, 0);
                }
                __std_exception_destroy(to);
                assert!(ptr::addr_of!((*to).what).read_unaligned().is_null());
                assert_eq!(ptr::addr_of!((*to).do_free).read_unaligned(), 0);
                __std_exception_destroy(to);
            }
        }
    }

    fn record(object: usize, info: usize, base: usize) -> ExceptionRecord {
        let mut record: ExceptionRecord = unsafe { std::mem::zeroed() };
        record.code = CXX_EXCEPTION;
        record.number_parameters = 4;
        record.information[..4].copy_from_slice(&[
            0x1993_0520,
            object as u64,
            info as u64,
            base as u64,
        ]);
        record
    }

    #[test]
    fn exception_ptr_copies_own_guest_storage_through_destructor_return() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static DESTROYED: AtomicUsize = AtomicUsize::new(0);
        static IMAGE: Mutex<[u8; 64]> = Mutex::new([0; 64]);

        unsafe extern "win64" fn copy(dst: *mut u32, src: *const u32) {
            dst.write_unaligned(src.read_unaligned() + 1);
        }
        unsafe extern "win64" fn destroy(dst: *mut u32) {
            if crate::heap::is_ours(dst.cast()) && dst.read_unaligned() == 42 {
                DESTROYED.fetch_add(1, Ordering::Relaxed);
            }
        }
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            let ctor = copy as *const () as usize;
            let dtor = destroy as *const () as usize;
            crate::register_native_va(ctor as u64, ctor);
            crate::register_native_va(dtor as u64, dtor);
            let mut storage = crate::thread::defer_lock(&IMAGE);
            let image = storage.as_mut_ptr();
            let base = image as usize;
            let offset = |p: usize| i32::try_from(p as isize - base as isize).unwrap();
            image.add(1).cast::<[i32; 2]>().write_unaligned([1, 9]);
            image
                .add(9)
                .cast::<CatchableType>()
                .write_unaligned(CatchableType {
                    properties: 0,
                    descriptor: 40,
                    offsets: [0, -1, 0],
                    size: 4,
                    copy_ctor: offset(ctor),
                });
            drop(storage);
            let mut info = ThrowInfo {
                attributes: 0,
                destructor: offset(dtor),
                forward_compat: 0,
                table: 1,
            };
            let info_ptr = ptr::addr_of_mut!(info) as usize;
            let source = 41_u32;
            let original = record(ptr::addr_of!(source) as usize, info_ptr, base);
            DESTROYED.store(0, Ordering::Relaxed);
            for destructor in [offset(dtor), 0, -2] {
                ptr::addr_of_mut!(info.destructor).write(destructor);
                let duplicate = copy_exception_object(&original).unwrap();
                assert_eq!(duplicate.cast::<u32>().read_unaligned(), 42);
                assert!(!take_exception_copy(duplicate as usize, info_ptr + 1));
                let object = duplicate as usize;
                if destructor == 0 {
                    std::thread::spawn(move || {
                        __DestructExceptionObject(&mut record(object, info_ptr, base), 1);
                    })
                    .join()
                    .unwrap();
                } else {
                    let image_base = if destructor == -2 { 1 } else { base };
                    __DestructExceptionObject(&mut record(object, info_ptr, image_base), 1);
                }
                assert!(!crate::heap::is_ours(duplicate));
                assert!(!take_exception_copy(object, info_ptr));
            }
            assert_eq!(source, 41);
            assert_eq!(DESTROYED.load(Ordering::Relaxed), 1);
            ptr::addr_of_mut!(info.table).write(0);
            assert!(copy_exception_object(&original).is_err());
        }
    }

    #[test]
    fn exception_ptr_native_copies_use_the_slab_base_and_owning_destructor() {
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            register_host_thunks();
            let original = regex_payload(7).unwrap();
            let info = original.info as usize;
            let base = original.base;
            let mut rec = record(original.object as usize, info, base);
            assert_eq!(native_throw_base(original.info), Some(base));
            rec.information[3] += 1;
            assert!(copy_exception_object(&rec).is_err());
            rec.information[3] -= 1;
            let duplicate = copy_exception_object(&rec).unwrap();
            assert!(!take_exception_copy(duplicate as usize, info));
            let message = exception_what(duplicate.cast());
            assert_ne!(message, exception_what(original.object));
            __DestructExceptionObject(&mut rec, 1);
            assert_eq!(CStr::from_ptr(message), c"regex_error(error_badbrace)");
            assert_eq!(
                ptr::addr_of!((*duplicate.cast::<RegexError>()).code).read_unaligned(),
                7
            );
            __DestructExceptionObject(&mut record(duplicate as usize, info, base), 1);
            assert!(!crate::heap::is_ours(message.cast_mut().cast()));
            assert!(!crate::heap::is_ours(duplicate));
        }
    }

    struct SavedBases(usize, usize);

    impl SavedBases {
        unsafe fn replace(catch: usize, throw: usize) -> Self {
            let saved = Self(_GetImageBase(), _GetThrowImageBase());
            _SetImageBase(catch);
            _SetThrowImageBase(throw);
            saved
        }
    }

    impl Drop for SavedBases {
        fn drop(&mut self) {
            unsafe {
                _SetImageBase(self.0);
                _SetThrowImageBase(self.1);
            }
        }
    }

    #[test]
    fn descriptor_comparison_crosses_independent_guest_pages() {
        let mut first = vec![b'a'; 3 * 4096 + 29];
        let mut second = vec![b'a'; first.len() + 35];
        let a = first.as_ptr() as usize + 1;
        let b = second.as_ptr() as usize + 36;
        let end = first.len() - 3;
        first[end] = 0;
        second[end + 35] = 0;
        second[end + 36] = b'x';
        unsafe {
            assert_eq!(same_descriptor(a, b).ok(), Some(true));
            second[end + 34] = 0;
            assert_eq!(same_descriptor(a, b).ok(), Some(false));
            assert_eq!(same_descriptor(b, a).ok(), Some(false));
            assert!(same_descriptor(a, usize::MAX).is_err());
            assert!(same_descriptor(1, b).is_err());
        }
    }

    #[test]
    fn matches_across_images_with_reference_and_alignment_qualifiers() {
        unsafe {
            let name = c".?AVWidget@@".to_bytes_with_nul();
            let mut a = [0_u8; 64];
            let mut b = a;
            a[17..17 + name.len()].copy_from_slice(name);
            b[21..21 + name.len()].copy_from_slice(name);
            let other = b.as_mut_ptr();
            let _saved = SavedBases::replace(a.as_ptr() as usize, other as usize);
            let mut handler = HandlerType {
                flags: 0,
                descriptor: 1,
                offset: -2,
                handler: 0,
                frame: 0,
            };
            let mut ty = CatchableType {
                properties: CLASS_BY_REFERENCE_ONLY,
                descriptor: 5,
                offsets: [0, -1, 0],
                size: 8,
                copy_ctor: 0,
            };
            let info = ThrowInfo {
                attributes: 7,
                destructor: 0,
                forward_compat: 0,
                table: 0,
            };
            let mut bytes = [0_u8; 24];
            let h = bytes.as_mut_ptr().add(1);
            let accepts = |handler: HandlerType, ty: &CatchableType| {
                h.cast::<HandlerType>().write_unaligned(handler);
                __TypeMatch(h, ptr::from_ref(ty).cast(), ptr::from_ref(&info).cast())
            };
            for flags in 0..=15 {
                handler.flags = flags;
                assert_eq!(accepts(handler, &ty), i32::from(flags == 15));
            }
            ty.properties = 0;
            handler.flags = 7;
            assert_eq!(accepts(handler, &ty), 1);
            other.add(25).write(b'X');
            assert_eq!(accepts(handler, &ty), 0);
            handler.flags = TYPE_BAD_ALLOC_COMPAT;
            assert_eq!(accepts(handler, &ty), 0);
            ty.properties = CLASS_STD_BAD_ALLOC;
            assert_eq!(accepts(handler, &ty), 1);
            handler.flags = 0;
            handler.descriptor = 2 + name.len() as i32;
            assert_eq!(accepts(handler, &ty), 1); // empty name
            handler.descriptor = 0;
            assert_eq!(accepts(handler, &ty), 1); // ellipsis
            assert_eq!(__TypeMatch(ptr::null(), ptr::null(), ptr::null()), 0);
        }
    }

    #[test]
    fn catch_builder_defers_constructors_and_adjusts_virtual_bases() {
        unsafe extern "win64" fn copy(dest: *mut u16, source: *const u16, vbases: u32) -> *mut u16 {
            dest.write_unaligned(source.read_unaligned() + 1 + vbases as u16);
            dest
        }
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            let ctor = copy as *const () as usize;
            crate::register_native_va(ctor as u64, ctor);
            let mut descriptor = [0_u8; 32];
            descriptor[17] = b'.';
            let _saved = SavedBases::replace(descriptor.as_ptr() as usize, ctor - 7);
            let mut object = [0_u8; 40];
            let mut vbt = [0_u8; 8];
            vbt.as_mut_ptr().add(1).cast::<i32>().write_unaligned(14);
            let source = object.as_mut_ptr();
            source
                .add(3)
                .cast::<*const u8>()
                .write_unaligned(vbt.as_ptr());
            source.add(19).cast::<u16>().write_unaligned(1337);
            let record = record(source as usize, 0, 0);
            let mut handler = HandlerType {
                flags: 0,
                descriptor: 1,
                offset: -3,
                handler: 0,
                frame: 0,
            };
            let mut ty = CatchableType {
                properties: 0,
                descriptor: 1,
                offsets: [2, 3, 1],
                size: 2,
                copy_ctor: 7,
            };
            let mut storage = [0xa5_u8; 10];
            let dest = storage.as_mut_ptr().add(1);
            let mut node = dest.add(3);
            let frame = ptr::addr_of_mut!(node).cast();
            let h = ptr::addr_of!(handler).cast();
            for vbases in [0, 1] {
                storage.fill(0xa5);
                ty.properties = CLASS_VIRTUAL_BASE * vbases;
                let t = ptr::addr_of!(ty).cast();
                assert_eq!(
                    __BuildCatchObjectHelper(&record, frame, h, t),
                    1 + vbases as i32
                );
                assert_eq!(storage, [0xa5; 10]);
                __BuildCatchObject(&record, frame, h, t);
                assert_eq!(dest.cast::<u16>().read_unaligned(), 1338 + vbases as u16);
                assert_eq!((storage[0], storage[3]), (0xa5, 0xa5));
            }
            ty.copy_ctor = 0;
            let t = ptr::addr_of!(ty).cast();
            assert_eq!(__BuildCatchObjectHelper(&record, frame, h, t), 0);
            assert_eq!(dest.cast::<u16>().read_unaligned(), 1337);
            handler.offset = 0;
            let h = ptr::addr_of!(handler).cast();
            storage.fill(0xa5);
            __BuildCatchObject(&record, ptr::null_mut(), h, t);
            assert_eq!(storage, [0xa5; 10]); // catch without a variable
            handler.flags = TYPE_COMPLUS | TYPE_REFERENCE;
            let h = ptr::addr_of!(handler).cast();
            __BuildCatchObject(&record, dest.cast(), h, t);
            assert_eq!(dest.cast::<*mut u8>().read_unaligned(), source.add(19));
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
            source.add(3).cast::<usize>().write_unaligned(0);
            assert!(adjust_pointer(source as usize, ty.offsets).is_err());
            assert!(adjust_pointer(usize::MAX, [1, -1, 0]).is_err());
            assert!(adjust_pointer(1, [-2, -1, 0]).is_err());
            assert_eq!(adjust_pointer(0, ty.offsets).unwrap(), 0);
        }
    }

    #[test]
    fn winrt_out_of_memory_callback_requires_compatible_handler_and_conversion() {
        use crate::ucrt::runtime::{_SetWinRTOutOfMemoryExceptionCallback, winrt_oom_callback};
        static SAMPLE: u32 = 0x8007_000e;
        unsafe extern "win64" fn callback() -> *const u32 {
            &SAMPLE
        }
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            register_host_thunks();
            let callback = callback as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let old = winrt_oom_callback();
            let payload = bad_alloc::CLASS
                .prepare(Some(b"bad allocation"), 0)
                .unwrap();
            let mut rec = record(payload.object as usize, payload.info as usize, payload.base);
            let mut ep = [ptr::addr_of_mut!(rec) as usize, 0];
            let mut saved = [0_u64; 4];
            let mut flag = -1;
            assert_eq!(
                __CxxRegisterExceptionObject(ep.as_mut_ptr().cast(), saved.as_mut_ptr().cast()),
                1
            );
            let extra = __GetPlatformExceptionInfo(&mut flag);
            __CxxUnregisterExceptionObject(saved.as_mut_ptr().cast(), 1);
            assert!(extra.is_null());
            assert_eq!(flag, 1);
            let _saved = SavedBases::replace(
                exception::CLASS.table.descriptor(0) as usize - 1,
                payload.base,
            );
            let info = payload.info.cast::<ThrowInfo>().read_unaligned();
            let table = (payload.base + info.table as usize) as *const i32;
            let derived = (payload.base + table.add(1).read_unaligned() as usize) as *const u8;
            let base = (payload.base + table.add(2).read_unaligned() as usize) as *const u8;
            let mut handler = HandlerType {
                flags: TYPE_REFERENCE | TYPE_COMPLUS,
                descriptor: 1,
                offset: 0,
                handler: 0,
                frame: 0,
            };
            let h = ptr::addr_of!(handler).cast();
            let mut result: *const u8 = ptr::null();
            let output = ptr::addr_of_mut!(result).cast();
            _SetWinRTOutOfMemoryExceptionCallback(callback);
            __BuildCatchObject(&rec, output, h, derived);
            let without_compat = result;
            handler.flags |= TYPE_BAD_ALLOC_COMPAT;
            let h = ptr::addr_of!(handler).cast();
            __BuildCatchObject(&rec, output, h, base);
            let without_flag = result;
            __BuildCatchObject(&rec, output, h, derived);
            let converted = result;
            _SetWinRTOutOfMemoryExceptionCallback(0);
            __BuildCatchObject(&rec, output, h, derived);
            _SetWinRTOutOfMemoryExceptionCallback(old);
            let original = payload.object.cast_const().cast::<u8>();
            __DestructExceptionObject(&mut rec, 1);
            assert_eq!([without_compat, without_flag, result], [original; 3]);
            assert_eq!(converted, ptr::addr_of!(SAMPLE).cast());
        }
    }

    #[test]
    fn winrt_filter_adds_a_reference_only_for_value_copies() {
        unsafe extern "win64" fn add_ref(object: *mut u8) -> u32 {
            let slot = object.add(8).cast::<u32>();
            let count = slot.read_unaligned() + 1;
            slot.write_unaligned(count);
            count
        }
        unsafe extern "win64" fn release(object: *mut u8) -> u32 {
            let slot = object.add(8).cast::<u32>();
            let count = slot.read_unaligned() - 1;
            slot.write_unaligned(count);
            count
        }
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            let add_ref = add_ref as *const () as usize;
            let release = release as *const () as usize;
            crate::register_native_va(add_ref as u64, add_ref);
            crate::register_native_va(release as u64, release);
            let slots = [0usize, add_ref, release];
            let mut object = [0u8; 14];
            let face = object.as_mut_ptr().add(1);
            face.cast::<*const usize>().write_unaligned(slots.as_ptr());
            let refs = face.add(8).cast::<u32>();
            refs.write_unaligned(1);
            let mut value = face;
            let mut data = [0u8; 96];
            let base = data.as_mut_ptr().add(1);
            let mut info = ThrowInfo {
                attributes: THROW_WINRT,
                destructor: 0,
                forward_compat: 0,
                table: 0,
            };
            base.cast::<ThrowInfo>().write_unaligned(info);
            let mut rec = record(
                ptr::addr_of_mut!(value) as usize,
                base as usize,
                base as usize,
            );
            let mut ep = [ptr::addr_of_mut!(rec) as usize, 0];
            let pointers = ep.as_mut_ptr().cast();
            let mut output = ptr::null_mut();
            let ty = base.add(56);
            assert!(copy_exception_object(&rec).is_err());
            assert_eq!(__CxxExceptionFilter(pointers, ty, 0, &mut output), 0);
            assert_eq!(
                __CxxExceptionFilter(pointers, ptr::null(), 0, &mut output),
                1
            );
            assert_eq!(refs.read_unaligned(), 1);
            info.table = 16;
            base.cast::<ThrowInfo>().write_unaligned(info);
            base.add(16).cast::<[i32; 2]>().write_unaligned([1, 24]);
            base.add(24)
                .cast::<CatchableType>()
                .write_unaligned(CatchableType {
                    properties: CLASS_WINRT | CLASS_SIMPLE,
                    descriptor: 56,
                    offsets: [0, -1, 0],
                    size: 8,
                    copy_ctor: 0,
                });
            assert_eq!(
                __CxxExceptionFilter(pointers, ty, TYPE_REFERENCE, &mut output),
                1
            );
            assert_eq!(output, ptr::addr_of_mut!(value).cast());
            assert_eq!(refs.read_unaligned(), 1);
            let size = ptr::addr_of_mut!((*base.add(24).cast::<CatchableType>()).size);
            size.write_unaligned(4);
            assert_eq!(__CxxExceptionFilter(pointers, ty, 0, &mut output), 0);
            assert_eq!(output, ptr::addr_of_mut!(value).cast());
            assert_eq!(refs.read_unaligned(), 1);
            size.write_unaligned(8);
            assert_eq!(__CxxExceptionFilter(pointers, ty, 0, &mut output), 1);
            assert_eq!(output, face.cast());
            assert_eq!(refs.read_unaligned(), 2);
            let copy = copy_exception_object(&rec).unwrap();
            assert_eq!(copy.cast::<*mut u8>().read_unaligned(), face);
            assert_eq!(refs.read_unaligned(), 3);
            let mut duplicate = record(copy as usize, base as usize, base as usize);
            __DestructExceptionObject(&mut duplicate, 1);
            assert_eq!(refs.read_unaligned(), 2);
            assert!(!crate::heap::is_ours(copy));
            crate::com::com_call_release(output);
            __DestructExceptionObject(&mut rec, 1);
            assert_eq!(refs.read_unaligned(), 0);
        }
    }

    #[test]
    fn filter_checks_qualifiers_rethrows_and_unaligned_pointers_before_copying() {
        unsafe {
            let mut raw = [0_u64; 16];
            let base = raw.as_mut_ptr().cast::<u8>().add(1);
            let info = ThrowInfo {
                attributes: TYPE_CONST | TYPE_VOLATILE,
                destructor: 0,
                forward_compat: 0,
                table: 16,
            };
            let ty = CatchableType {
                properties: CLASS_SIMPLE,
                descriptor: 56,
                offsets: [3, -1, 0],
                size: 8,
                copy_ctor: 0,
            };
            base.cast::<ThrowInfo>().write_unaligned(info);
            base.add(16).cast::<[i32; 2]>().write_unaligned([1, 24]);
            base.add(24).cast::<CatchableType>().write_unaligned(ty);
            let wanted = base.add(56);
            let name = c".PEAVWidget@@".to_bytes_with_nul();
            ptr::copy_nonoverlapping(name.as_ptr(), wanted.add(16), name.len());
            let mut alias = [0_u8; 48];
            alias[16..16 + name.len()].copy_from_slice(name);
            let mut object = [0_u8; 8];
            let mut value = object.as_mut_ptr();
            let mut rec = record(
                ptr::addr_of_mut!(value) as usize,
                base as usize,
                base as usize,
            );
            let mut ep = [ptr::addr_of_mut!(rec) as usize, 0];
            let pointers = ep.as_mut_ptr().cast();
            let mut dest = [0xa5_u8; 10];
            let output = dest.as_mut_ptr().add(1).cast::<*mut c_void>();
            let filter = |flags| __CxxExceptionFilter(pointers, alias.as_ptr(), flags, output);
            assert_eq!(
                __CxxExceptionFilter(ptr::null_mut(), ptr::null(), 0, output),
                0
            );
            assert_eq!(__CxxExceptionFilter(pointers, ptr::null(), 0, output), 1);
            assert_eq!(_is_exception_typeof(alias.as_ptr(), pointers), 1);
            for flags in [0, TYPE_CONST, TYPE_VOLATILE] {
                assert_eq!(filter(flags), 0);
                assert_eq!(dest, [0xa5; 10]);
            }
            assert_eq!(filter(3), 1);
            assert_eq!(output.read_unaligned(), object.as_mut_ptr().add(3).cast());
            assert_eq!(filter(3 | TYPE_REFERENCE), 1);
            assert_eq!(
                output.read_unaligned(),
                ptr::addr_of_mut!(value).cast::<u8>().add(3).cast()
            );
            assert_eq!((dest[0], dest[9]), (0xa5, 0xa5));

            let mut saved = [0_u64; 4];
            let mut marker = record(0, 0, 0);
            let mut retry = [ptr::addr_of_mut!(marker) as usize, 0];
            assert_eq!(
                __CxxRegisterExceptionObject(pointers, saved.as_mut_ptr().cast()),
                1
            );
            let matched = __CxxExceptionFilter(retry.as_mut_ptr().cast(), wanted, 3, output);
            __CxxUnregisterExceptionObject(saved.as_mut_ptr().cast(), 1);
            assert_eq!(matched, 1);
            assert_eq!(output.read_unaligned(), object.as_mut_ptr().add(3).cast());
            let saved_object = rec.information[1];
            rec.information[1] = 1;
            assert_eq!(filter(3 | TYPE_REFERENCE), 0);
            assert_eq!(output.read_unaligned(), object.as_mut_ptr().add(3).cast());
            rec.information[1] = saved_object;
            ptr::addr_of_mut!(rec.number_parameters).write(3);
            assert_eq!(filter(3), 0);
            ptr::addr_of_mut!(rec.number_parameters).write(4);
            base.add(16).cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(filter(3), 0);
        }
    }

    unsafe fn check_failure(
        payload: Payload,
        legacy: bool,
        class: &CStr,
        base: *const u8,
        diagnostic: &CStr,
    ) {
        let exception = exception_table(legacy).descriptor(0);
        let obj = payload.object.cast::<u8>();
        let ty = __RTtypeid(obj);
        assert_eq!(CStr::from_ptr(ty.add(16).cast()), class);
        assert_eq!(__RTCastToVoid(obj.cast()), obj.cast());
        assert_eq!(__RTDynamicCast(obj, 0, ty, base, 0), obj);
        assert_eq!(__RTDynamicCast(obj, 0, ty, exception, 0), obj);
        let message = exception_what(payload.object);
        assert_eq!(CStr::from_ptr(message), diagnostic);
        let mut rec = record(obj as usize, payload.info as usize, payload.base);
        let mut ep = [ptr::addr_of_mut!(rec) as usize, 0];
        assert_eq!(_is_exception_typeof(base, ep.as_mut_ptr().cast()), 1);
        assert!(!is_bad_alloc(ep.as_mut_ptr().cast()));
        let other = exception_table(!legacy).descriptor(0);
        assert_eq!(_is_exception_typeof(other, ep.as_mut_ptr().cast()), 0);

        // A sliced catch object may follow an odd frame displacement. Its
        // ownership is a full int on legacy CRTs and a bool on VC140.
        let owned = u32::from(crate::heap::is_ours(message.cast_mut().cast()));
        assert_eq!(obj.add(16).cast::<u32>().read_unaligned(), owned);
        let mut storage = [0xa5_u8; 26];
        let copy = storage.as_mut_ptr().add(1).cast::<StdException>();
        assert_eq!(
            __CxxExceptionFilter(ep.as_mut_ptr().cast(), exception, 0, copy.cast()),
            1
        );
        assert_eq!(
            ptr::addr_of!((*copy).vtable).read_unaligned(),
            exception_table(legacy).slots.as_ptr()
        );
        assert_eq!(
            ptr::addr_of!((*copy).data.do_free)
                .cast::<u32>()
                .read_unaligned(),
            owned
        );
        assert_eq!(CStr::from_ptr(exception_what(copy)), diagnostic);
        if owned != 0 {
            assert_ne!(exception_what(copy), message);
        }
        __std_exception_destroy(ptr::addr_of_mut!((*copy).data));
        assert_eq!((storage[0], storage[25]), (0xa5, 0xa5));
        __DestructExceptionObject(&mut rec, 1);
        assert!(!crate::heap::is_ours(message.cast_mut().cast()));
        assert!(!crate::heap::is_ours(obj.cast()));
    }

    #[test]
    fn concurrency_failures_use_the_constructor_table_and_std_exception_base() {
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            for (reason, class, diagnostic) in [
                (
                    ConcurrencyFailure::InvalidMultipleScheduling,
                    c".?AVinvalid_multiple_scheduling@Concurrency@@",
                    Some(c"Chore scheduled multiple times"),
                ),
                (
                    ConcurrencyFailure::MissingWait,
                    c".?AVmissing_wait@Concurrency@@",
                    Some(c"Missing call to _RunAndWait"),
                ),
                (
                    ConcurrencyFailure::InvalidSchedulerPolicyKey,
                    c".?AVinvalid_scheduler_policy_key@Concurrency@@",
                    Some(c"Invalid policy"),
                ),
                (
                    ConcurrencyFailure::InvalidSchedulerPolicyValue,
                    c".?AVinvalid_scheduler_policy_value@Concurrency@@",
                    Some(c"SchedulerKind"),
                ),
                (
                    ConcurrencyFailure::InvalidSchedulerPolicyThreadSpecification,
                    c".?AVinvalid_scheduler_policy_thread_specification@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::ImproperLock,
                    c".?AVimproper_lock@Concurrency@@",
                    Some(c"Already locked"),
                ),
                (
                    ConcurrencyFailure::ImproperSchedulerAttach,
                    c".?AVimproper_scheduler_attach@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::ImproperSchedulerDetach,
                    c".?AVimproper_scheduler_detach@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::OperationTimedOut,
                    c".?AVoperation_timed_out@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::InvalidOperation,
                    c".?AVinvalid_operation@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::DefaultSchedulerExists,
                    c".?AVdefault_scheduler_exists@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::InvalidOversubscribeOperation,
                    c".?AVinvalid_oversubscribe_operation@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::BadTarget,
                    c".?AVbad_target@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::MessageNotFound,
                    c".?AVmessage_not_found@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::InvalidLinkTarget,
                    c".?AVinvalid_link_target@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::TaskCanceled,
                    c".?AVtask_canceled@Concurrency@@",
                    None,
                ),
                (
                    ConcurrencyFailure::ContextSelfUnblock,
                    c".?AVcontext_self_unblock@Concurrency@@",
                    None,
                ),
            ] {
                let table = concurrency_table(reason);
                let payload = reason.payload(diagnostic).unwrap();
                assert_eq!(
                    ptr::addr_of!((*payload.object).vtable).read_unaligned(),
                    table.slots.as_ptr()
                );
                check_failure(
                    payload,
                    false,
                    class,
                    exception::CLASS.table.descriptor(0),
                    diagnostic.unwrap_or(c"Unknown exception"),
                );
            }
        }
    }

    #[test]
    fn rtti_failures_preserve_catch_hierarchy_and_owned_diagnostics() {
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            register_host_thunks();
            for (reason, class, old_class, diagnostic) in [
                (
                    RttiFailure::BadCast,
                    c".?AVbad_cast@std@@",
                    c".?AVbad_cast@@",
                    c"Bad dynamic_cast!",
                ),
                (
                    RttiFailure::NullTypeId,
                    c".?AVbad_typeid@std@@",
                    c".?AVbad_typeid@@",
                    c"Attempted a typeid of NULL pointer!",
                ),
                (
                    RttiFailure::UnreadableCast,
                    c".?AV__non_rtti_object@std@@",
                    c".?AV__non_rtti_object@@",
                    c"Access violation - no RTTI data!",
                ),
                (
                    RttiFailure::UnreadableTypeId,
                    c".?AV__non_rtti_object@std@@",
                    c".?AV__non_rtti_object@@",
                    c"Bad read pointer - no RTTI data!",
                ),
            ] {
                for (legacy, expected) in [(false, class), (true, old_class)] {
                    let payload = rtti_payload(reason, legacy).unwrap();
                    let table = match reason {
                        RttiFailure::BadCast => bad_cast_table(legacy).slots.as_ptr(),
                        RttiFailure::NullTypeId => bad_typeid_table(legacy).slots.as_ptr(),
                        _ => non_rtti_table(legacy).slots.as_ptr(),
                    };
                    assert_eq!(
                        ptr::addr_of!((*payload.object).vtable).read_unaligned(),
                        table
                    );
                    let base = match reason {
                        RttiFailure::UnreadableCast | RttiFailure::UnreadableTypeId => {
                            bad_typeid_table(legacy).descriptor(0)
                        }
                        _ => exception_table(legacy).descriptor(0),
                    };
                    check_failure(payload, legacy, expected, base, diagnostic);
                }
            }
        }
    }

    #[test]
    fn guest_diagnostics_are_snapshotted_before_dispatch() {
        unsafe {
            let mut source = [0x7e, 0xfe, b'E', 0, b'T'];
            let payload =
                std_failure_payload(StdFailure::InvalidArgument, source.as_ptr().add(1).cast())
                    .unwrap();
            source.fill(0x55);
            let owned = exception_what(payload.object);
            assert_eq!(CStr::from_ptr(owned).to_bytes(), &[0xfe, b'E']);
            assert!(crate::heap::is_ours(owned.cast_mut().cast()));
            exception_unwind(payload.object);
            assert!(!crate::heap::is_ours(owned.cast_mut().cast()));

            for (message, expected) in [(ptr::null(), c"Unknown exception"), (c"".as_ptr(), c"")] {
                let payload = std_failure_payload(StdFailure::RuntimeError, message).unwrap();
                assert_eq!(CStr::from_ptr(exception_what(payload.object)), expected);
                exception_unwind(payload.object);
            }
            let invalid = usize::MAX as *const c_char;
            assert!(std_failure_payload(StdFailure::OutOfRange, invalid).is_none());
        }
    }

    #[test]
    fn native_catch_tables_slice_and_destroy_owned_payloads() {
        unsafe {
            let _native = crate::tests::install_test_guest_dispatcher(None);
            register_host_thunks();
            let actual = regex_payload(7).unwrap();
            let mut rec = record(actual.object as usize, actual.info as usize, actual.base);
            let mut ep = [ptr::addr_of_mut!(rec) as usize, 0];
            let pointers = ep.as_mut_ptr().cast();
            let expected = c"regex_error(error_badbrace)";
            assert_eq!(CStr::from_ptr(exception_what(actual.object)), expected);
            assert_eq!(
                _is_exception_typeof(logic_error::CLASS.table.descriptor(0), pointers),
                0
            );
            let mut copy = [0xa5_u8; 34];
            let dest = copy.as_mut_ptr().add(1).cast::<StdException>();
            for (ty, size) in [
                (regex_error::CLASS.table.descriptor(0), 32),
                (runtime_error::CLASS.table.descriptor(0), 24),
                (exception::CLASS.table.descriptor(0), 24),
            ] {
                copy.fill(0xa5);
                assert_eq!(_is_exception_typeof(ty, pointers), 1);
                assert_eq!(__CxxExceptionFilter(pointers, ty, 0, dest.cast()), 1);
                assert_eq!(__RTtypeid(dest.cast()), ty);
                assert_eq!(copy[size + 1], 0xa5);
                if size == 32 {
                    assert_eq!(
                        ptr::addr_of!((*dest.cast::<RegexError>()).code).read_unaligned(),
                        7
                    );
                }
                let message = exception_what(dest);
                assert_ne!(message, exception_what(actual.object));
                assert_eq!(CStr::from_ptr(message), expected);
                assert_eq!(
                    crate::com::com_call_slot_raw(dest.cast(), 0, &[0]),
                    Some(dest as u64)
                );
                assert!(!crate::heap::is_ours(message.cast_mut().cast()));
            }
            let original = exception_what(actual.object);
            __DestructExceptionObject(&mut rec, 1);
            assert!(!crate::heap::is_ours(original.cast_mut().cast()));
            assert!(!crate::heap::is_ours(actual.object.cast()));
        }
    }

    #[test]
    fn typed_registrations() {
        macro_rules! bound {
            ($name:ident, $ty:ty) => {{
                let function: $ty = $name;
                assert_eq!(
                    crate::lookup("ucrtbase.dll", stringify!($name)),
                    Some(function as *const ())
                );
            }};
        }
        bound!(
            __std_type_info_name,
            unsafe extern "win64" fn(*mut *const c_char, *mut c_void) -> *const c_char
        );
        bound!(
            __std_type_info_destroy_list,
            unsafe extern "win64" fn(*mut c_void)
        );
        bound!(
            __std_type_info_hash,
            unsafe extern "win64" fn(*const u8) -> usize
        );
        bound!(
            __std_type_info_compare,
            unsafe extern "win64" fn(*const u8, *const u8) -> i32
        );
        bound!(
            __std_exception_copy,
            unsafe extern "win64" fn(*const StdExceptionData, *mut StdExceptionData)
        );
        bound!(
            __std_exception_destroy,
            unsafe extern "win64" fn(*mut StdExceptionData)
        );
        bound!(
            __CxxExceptionFilter,
            unsafe extern "win64" fn(*mut c_void, *const u8, u32, *mut *mut c_void) -> i32
        );
        bound!(
            _is_exception_typeof,
            unsafe extern "win64" fn(*const u8, *mut c_void) -> i32
        );
        bound!(
            __DestructExceptionObject,
            unsafe extern "win64" fn(*mut ExceptionRecord, u8)
        );
        bound!(__uncaught_exception, unsafe extern "win64" fn() -> u8);
        bound!(
            __RTCastToVoid,
            unsafe extern "win64" fn(*mut c_void) -> *mut c_void
        );
        bound!(__RTtypeid, unsafe extern "win64" fn(*mut u8) -> *const u8);
        bound!(
            __RTDynamicCast,
            unsafe extern "win64" fn(*mut u8, i32, *const u8, *const u8, i32) -> *mut u8
        );
        type FrameHandler = unsafe extern "win64" fn(
            *mut ExceptionRecord,
            u64,
            *mut crate::unwind::Context,
            *mut crate::unwind::DispatcherContext,
        ) -> u32;
        bound!(__CxxFrameHandler, FrameHandler);
        bound!(__CxxFrameHandler2, FrameHandler);
        bound!(__CxxFrameHandler4, FrameHandler);
        assert_eq!(
            crate::lookup("ucrtbase.dll", "__CxxFrameHandler3"),
            Some(__CxxFrameHandler as *const ())
        );
        bound!(
            __AdjustPointer,
            unsafe extern "win64" fn(*mut u8, *const [i32; 3]) -> *mut u8
        );
        bound!(
            __current_exception,
            unsafe extern "win64" fn() -> *mut *mut c_void
        );
        bound!(
            __current_exception_context,
            unsafe extern "win64" fn() -> *mut *mut c_void
        );
        bound!(__processing_throw, unsafe extern "win64" fn() -> *mut i32);
        bound!(
            _CreateFrameInfo,
            unsafe extern "win64" fn(*mut c_void, *const c_void) -> *mut c_void
        );
        bound!(_FindAndUnlinkFrame, unsafe extern "win64" fn(*mut c_void));
        bound!(
            _IsExceptionObjectToBeDestroyed,
            unsafe extern "win64" fn(*const c_void) -> i32
        );
        bound!(
            __CxxDetectRethrow,
            unsafe extern "win64" fn(*mut c_void) -> i32
        );
        bound!(__CxxQueryExceptionSize, unsafe extern "win64" fn() -> u32);
        bound!(
            __CxxRegisterExceptionObject,
            unsafe extern "win64" fn(*mut c_void, *mut c_void) -> i32
        );
        bound!(
            __CxxUnregisterExceptionObject,
            unsafe extern "win64" fn(*mut c_void, i32)
        );
        bound!(_GetImageBase, unsafe extern "win64" fn() -> usize);
        bound!(_SetImageBase, unsafe extern "win64" fn(usize));
        bound!(_GetThrowImageBase, unsafe extern "win64" fn() -> usize);
        bound!(_SetThrowImageBase, unsafe extern "win64" fn(usize));
        bound!(
            __FrameUnwindFilter,
            unsafe extern "win64" fn(*mut c_void) -> i32
        );
        bound!(
            __GetPlatformExceptionInfo,
            unsafe extern "win64" fn(*mut i32) -> *mut c_void
        );
        bound!(
            __TypeMatch,
            unsafe extern "win64" fn(*const u8, *const u8, *const u8) -> i32
        );
        bound!(
            __BuildCatchObject,
            unsafe extern "win64" fn(*const ExceptionRecord, *mut c_void, *const u8, *const u8)
        );
        bound!(
            __BuildCatchObjectHelper,
            unsafe extern "win64" fn(
                *const ExceptionRecord,
                *mut c_void,
                *const u8,
                *const u8,
            ) -> i32
        );
    }

    #[test]
    fn read_only_type_descriptors_expose_only_existing_names() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
        };
        let last_error = crate::teb::last_error();
        unsafe {
            let block = VirtualAlloc(
                ptr::null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!block.is_null());
            let cached = block.cast::<*const c_char>();
            let odd = block.cast::<u8>().add(33).cast::<*const c_char>();
            let empty = block.cast::<u8>().add(80).cast::<*const c_char>();
            let expected = c"cached type".as_ptr();
            cached.write_unaligned(expected);
            odd.write_unaligned(expected);
            ptr::copy_nonoverlapping(b".H\0".as_ptr(), empty.cast::<u8>().add(8), 3);
            let mut header = [0_u64; 4];
            let root = header.as_mut_ptr().cast::<SListHeader>();
            InitializeSListHead(root);
            assert!(read_only_name(cached).is_null());
            let mut old = 0;
            assert_ne!(VirtualProtect(block, 0x4000, PAGE_READONLY, &mut old), 0);
            assert_eq!(__std_type_info_name(cached, ptr::null_mut()), expected);
            assert_eq!(__std_type_info_name(odd, root.cast()), expected);
            assert!(__std_type_info_name(empty, root.cast()).is_null());
            assert!(empty.read_unaligned().is_null());
            assert_eq!(QueryDepthSList(root), 0);
            assert_ne!(VirtualProtect(block, 0x4000, PAGE_NOACCESS, &mut old), 0);
            assert!(__std_type_info_name(cached, root.cast()).is_null());
            assert_ne!(VirtualFree(block, 0, MEM_RELEASE), 0);
        }
        crate::teb::set_last_error(last_error);
    }
}
