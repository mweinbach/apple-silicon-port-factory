// Adapted from Wine 12.0-rc2 dlls/msvcp90/{exception.c,cxx.h}.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Pre-UCRT C++ exception objects. The old headers keep a four-byte
//! ownership flag. Up to VC9, runtime_error and logic_error additionally
//! own a trailing, version-specific basic_string<char>.

use crate::misc::{msvcp140 as crt, vcruntime140};
use crate::ucrt::{cxx::ThrowSlab, heap, runtime::terminate};
use crt::ios::legacy::failure as base;
use std::ffi::{c_char, c_void};

pub(in crate::misc) mod derived;
pub(in crate::misc) mod early;
pub(in crate::misc) use early::{throw_bad_alloc, throw_length_error, throw_out_of_range};

const HEADER: usize = 24;
type CatchType = (*const u8, usize, *const ());

fn exception<const V: u32>() -> CatchType {
    (
        base::descriptor(V, false),
        HEADER,
        base::exception_copy_ctor::<V> as *const (),
    )
}

fn runtime_error<const V: u32>() -> CatchType {
    (
        base::descriptor(V, true),
        base::runtime_error_size(V),
        base::runtime_error_copy_ctor::<V> as *const (),
    )
}

// Register the exact pointers embedded in this particular static slab.
// Generic Rust functions can have multiple addresses across codegen units.
fn metadata<const N: usize>(
    slab: &'static ThrowSlab<N>,
    entries: [CatchType; N],
    dtor: *const (),
) -> (*const u8, usize) {
    for addr in entries.iter().map(|entry| entry.2).chain([dtor]) {
        crate::register_native_va(addr as u64, addr as usize);
    }
    slab.metadata(entries, dtor).unwrap_or_else(|| unsafe {
        log::error!("invalid legacy C++ throw metadata");
        terminate()
    })
}

unsafe extern "win64" fn unwind_error<const V: u32>(obj: *mut c_void) {
    if !obj.is_null() {
        base::runtime_error_dtor::<V>(obj);
        heap::free(obj);
    }
}

unsafe fn raise(obj: *mut c_void, (info, image): (*const u8, usize)) -> ! {
    vcruntime140::throw_cxx_exception_with_base(obj, info, image);
    terminate()
}

unsafe fn storage(size: usize) -> *mut c_void {
    let obj = heap::malloc(size);
    if obj.is_null() {
        crate::ucrt::cxx::throw_bad_alloc();
    }
    obj
}

pub(in crate::misc::msvcp140) fn runtime_metadata<const V: u32>() -> (*const u8, usize) {
    static SLABS: [ThrowSlab<2>; 6] = [const { ThrowSlab::new() }; 6];
    let slot = match V {
        60 => 0,
        80 => 1,
        90 => 2,
        100 => 3,
        110 => 4,
        120 => 5,
        _ => unreachable!("unknown runtime_error ABI"),
    };
    metadata(
        &SLABS[slot],
        [runtime_error::<V>(), exception::<V>()],
        unwind_error::<V> as *const (),
    )
}

pub(in crate::misc) unsafe extern "win64" fn xruntime_error<const V: u32>(msg: *const c_char) -> ! {
    crt::ensure_vtables_registered();
    let info = runtime_metadata::<V>();
    let obj = storage(base::runtime_error_size(V));
    if base::runtime_error_init::<V>(obj, msg).is_null() {
        heap::free(obj);
        crate::ucrt::cxx::throw_bad_alloc();
    }
    raise(obj, info)
}

pub(in crate::misc) unsafe fn throw_runtime_error(version: u32, msg: *const c_char) -> ! {
    match version {
        60 => xruntime_error::<60>(msg),
        80 => xruntime_error::<80>(msg),
        90 => xruntime_error::<90>(msg),
        100 => xruntime_error::<100>(msg),
        110 => xruntime_error::<110>(msg),
        120 => xruntime_error::<120>(msg),
        _ => unreachable!("unknown runtime_error ABI"),
    }
}

use crate::Ptr;
use crt::{rtti::Table, StdErrorCode};
use std::mem::{offset_of, size_of};
use std::ptr;

const EXCEPTION: &[u8] = b".?AVexception@std@@";
const LOGIC: &[u8] = b".?AVlogic_error@std@@";
const CODE_SIZE: usize = HEADER + size_of::<StdErrorCode>();

// Every type has its own static ThrowInfo. Equal object sizes across
// versions do not imply equal copy ctors or equal descriptor addresses.
struct Class<const N: usize> {
    table: Table<2, N>,
    slab: ThrowSlab<N>,
}

impl<const N: usize> Class<N> {
    const fn new(addr: *const Self, chain: [&[u8]; N], slots: [Ptr; 2]) -> Self {
        Self {
            table: Table::new(
                addr.cast::<u8>()
                    .wrapping_add(offset_of!(Self, table))
                    .cast(),
                chain,
                slots,
            ),
            slab: ThrowSlab::new(),
        }
    }

    fn setup(&'static self, entries: [CatchType; N], dtor: *const ()) -> (*const u8, usize) {
        crt::rtti::register_slots(&self.table.slots);
        metadata(&self.slab, entries, dtor)
    }
}

unsafe extern "win64" fn delete<const V: u32, const SIZE: usize>(
    obj: *mut c_void,
    flags: u32,
) -> *mut c_void {
    crt::rtti::deleting_dtor(obj.cast::<[u8; SIZE]>(), flags, |p| {
        if V == 140 {
            crt::exception_deleting_dtor(p.cast(), 0);
        } else {
            base::exception_dtor::<V>(p.cast());
        }
    })
    .cast()
}

unsafe extern "win64" fn future_what<const V: u32>(obj: *const c_void) -> *const c_char {
    if obj.is_null() {
        return ptr::null();
    }
    let code = obj.cast::<u8>().add(HEADER).cast::<i32>().read_unaligned();
    future_map::<V>(code)
}

pub(in crate::misc) extern "win64" fn future_map<const V: u32>(code: i32) -> *const c_char {
    match code.wrapping_sub(i32::from(V != 110)) {
        0 => c"broken promise".as_ptr(),
        1 => c"future already retrieved".as_ptr(),
        2 => c"promise already satisfied".as_ptr(),
        3 => c"no state".as_ptr(),
        _ => ptr::null(),
    }
}

struct Logic {
    base: Table<2, 2>,
    future: Class<3>,
}

impl Logic {
    const fn new<const V: u32>(addr: *const Self) -> Self {
        let what = if V == 140 {
            crt::exception_what as *const ()
        } else {
            base::exception_what::<V> as *const ()
        };
        let ptr = addr.cast::<u8>();
        Self {
            base: Table::new(
                ptr.wrapping_add(offset_of!(Self, base)).cast(),
                [LOGIC, EXCEPTION],
                [Ptr(delete::<V, HEADER> as *const ()), Ptr(what)],
            ),
            future: Class::new(
                ptr.wrapping_add(offset_of!(Self, future)).cast(),
                [b".?AVfuture_error@std@@", LOGIC, EXCEPTION],
                [
                    Ptr(delete::<V, CODE_SIZE> as *const ()),
                    Ptr(future_what::<V> as *const ()),
                ],
            ),
        }
    }
}

static LOGIC110: Logic = Logic::new::<110>(&raw const LOGIC110);
static LOGIC120: Logic = Logic::new::<120>(&raw const LOGIC120);
static LOGIC140: Logic = Logic::new::<140>(&raw const LOGIC140);

fn logic(version: u32) -> &'static Logic {
    match version {
        110 => &LOGIC110,
        120 => &LOGIC120,
        140 => &LOGIC140,
        _ => unreachable!("unknown logic_error ABI"),
    }
}

unsafe extern "win64" fn logic_copy<const V: u32>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    let object = if V == 140 {
        crt::exception_copy_ctor(dst.cast(), src.cast()).cast::<c_void>()
    } else {
        base::exception_copy_ctor::<V>(dst, src)
    };
    if !object.is_null() {
        dst.cast::<*const Ptr>()
            .write_unaligned(logic(V).base.slots.as_ptr());
    }
    object
}

fn logic_error<const V: u32>() -> CatchType {
    let table = &logic(V).base;
    crt::rtti::register_slots(&table.slots);
    (table.descriptor(0), HEADER, logic_copy::<V> as *const ())
}

unsafe extern "win64" fn future_copy<const V: u32>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    let object = logic_copy::<V>(dst, src);
    if !object.is_null() {
        let code = src
            .cast::<u8>()
            .add(HEADER)
            .cast::<StdErrorCode>()
            .read_unaligned();
        dst.cast::<u8>()
            .add(HEADER)
            .cast::<StdErrorCode>()
            .write_unaligned(code);
        dst.cast::<*const Ptr>()
            .write_unaligned(logic(V).future.table.slots.as_ptr());
    }
    object
}

// The error_code carries a borrowed category pointer, even if it names a
// custom category. Only what() uses the VC11 zero-based future_errc table.
unsafe fn make_future<const V: u32>(dst: *mut c_void, code: StdErrorCode) {
    if V == 140 {
        dst.cast::<crt::StdException>()
            .write_unaligned(crt::StdException {
                vtable: logic(V).future.table.slots.as_ptr(),
                data: vcruntime140::StdExceptionData {
                    what: c"".as_ptr(),
                    do_free: 0,
                },
            });
    } else {
        base::exception_init::<V>(dst, c"".as_ptr());
        dst.cast::<*const Ptr>()
            .write_unaligned(logic(V).future.table.slots.as_ptr());
    }
    dst.cast::<u8>()
        .add(HEADER)
        .cast::<StdErrorCode>()
        .write_unaligned(code);
}

fn future_metadata<const V: u32>() -> (*const u8, usize) {
    let class = &logic(V).future;
    let (exc, dtor) = if V == 140 {
        (
            (
                crt::EXCEPTION_TABLE.descriptor(0),
                HEADER,
                crt::exception_copy_ctor as *const (),
            ),
            crt::system_error_unwind_dtor as *const (),
        )
    } else {
        (exception::<V>(), unwind_error::<V> as *const ())
    };
    class.setup(
        [
            (
                class.table.descriptor(0),
                CODE_SIZE,
                future_copy::<V> as *const (),
            ),
            logic_error::<V>(),
            exc,
        ],
        dtor,
    )
}

pub(in crate::misc) unsafe extern "win64" fn throw_future_error<const V: u32>(
    ec: *const c_void,
) -> ! {
    crt::ensure_vtables_registered();
    if ec.is_null() {
        terminate();
    }
    let code = ec.cast::<StdErrorCode>().read_unaligned();
    let info = future_metadata::<V>();
    let obj = storage(CODE_SIZE);
    make_future::<V>(obj, code);
    raise(obj, info)
}

// Wine dlls/msvcp90/misc.c, Copyright 2010 Piotr Caban for CodeWeavers.
// VC10 returns a 40-byte basic_string from category::message and stores
// category names in the object. Older categories compare by identity.
unsafe extern "win64" fn category_delete(this: *mut c_void, flags: u32) -> *mut c_void {
    crt::rtti::deleting_dtor(this.cast::<[usize; 2]>(), flags, |_| {}).cast()
}

unsafe extern "win64" fn category_name100(this: *const c_void) -> *const c_char {
    if this.is_null() {
        return ptr::null();
    }
    this.cast::<*const c_char>().add(1).read_unaligned()
}

pub(in crate::misc::msvcp140) unsafe extern "win64" fn category_message<const V: u32>(
    _this: *const c_void,
    dst: *mut u8,
    code: i32,
) -> *mut u8 {
    if dst.is_null() {
        return dst;
    }
    let message = std::ffi::CStr::from_ptr(crate::ucrt::errno::strerror(code).cast());
    if V == 100 {
        crt::locale::legacy::Old::V100.string_write(
            dst,
            message.as_ptr().cast(),
            message.to_bytes().len(),
        )
    } else {
        crt::write_msvc_string(dst.cast(), &message.to_string_lossy());
        dst
    }
}

pub(in crate::misc::msvcp140) unsafe extern "win64" fn equivalent_code(
    this: *const c_void,
    code: *const StdErrorCode,
    condition: i32,
) -> u8 {
    if this.is_null() || code.is_null() {
        return 0;
    }
    let code = code.read_unaligned();
    (code.val == condition && code.cat.cast::<c_void>() == this) as u8
}

pub(in crate::misc::msvcp140) unsafe extern "win64" fn equivalent_condition(
    this: *const c_void,
    value: i32,
    condition: *const StdErrorCode,
) -> u8 {
    if this.is_null() || condition.is_null() {
        return 0;
    }
    let table = this.cast::<*const Ptr>().read_unaligned();
    if table.is_null() {
        return 0;
    }
    let method = table.add(3).read_unaligned().0;
    if method.is_null() {
        return 0;
    }
    let mut actual = StdErrorCode {
        val: 0,
        _pad: 0,
        cat: ptr::null(),
    };
    crate::call_guest8(
        method as usize,
        this as u64,
        &mut actual as *mut _ as u64,
        value as u32 as u64,
        0,
        0,
        0,
        0,
        0,
    );
    equivalent_code(actual.cat.cast(), condition, actual.val)
}

unsafe extern "win64" fn system_condition100(
    this: *const c_void,
    dst: *mut StdErrorCode,
    value: i32,
) -> *mut StdErrorCode {
    if !dst.is_null() {
        let mapped = crt::winerror_map(value);
        let (val, cat) = if mapped == 0 {
            (value, this)
        } else {
            (mapped, generic_category100())
        };
        dst.write_unaligned(StdErrorCode {
            val,
            _pad: 0,
            cat: cat.cast(),
        });
    }
    dst
}

const fn category_slots<const V: u32>(system: bool) -> [Ptr; 6] {
    [
        Ptr(category_delete as *const ()),
        Ptr(if V == 100 {
            category_name100 as *const ()
        } else {
            crt::generic_category_name as *const ()
        }),
        Ptr(category_message::<V> as *const ()),
        Ptr(if system {
            system_condition100 as *const ()
        } else {
            crt::generic_category_default_error_condition as *const ()
        }),
        Ptr(equivalent_code as *const ()),
        Ptr(equivalent_condition as *const ()),
    ]
}

const GENERIC: &[u8] = b".?AV_Generic_error_category@std@@";
const CATEGORY: &[u8] = b".?AVerror_category@std@@";
static GENERIC100_TABLE: Table<6, 2> = Table::new(
    &raw const GENERIC100_TABLE,
    [GENERIC, CATEGORY],
    category_slots::<100>(false),
);
static SYSTEM100_TABLE: Table<6, 2> = Table::new(
    &raw const SYSTEM100_TABLE,
    [b".?AV_System_error_category@std@@", CATEGORY],
    category_slots::<100>(true),
);
static GENERIC110_TABLE: Table<6, 2> = Table::new(
    &raw const GENERIC110_TABLE,
    [GENERIC, CATEGORY],
    category_slots::<110>(false),
);
static GENERIC120_TABLE: Table<6, 2> = Table::new(
    &raw const GENERIC120_TABLE,
    [GENERIC, CATEGORY],
    category_slots::<120>(false),
);

static GENERIC100: [Ptr; 2] = [
    Ptr(GENERIC100_TABLE.slots.as_ptr().cast()),
    Ptr(c"generic".as_ptr().cast()),
];
static SYSTEM100: [Ptr; 2] = [
    Ptr(SYSTEM100_TABLE.slots.as_ptr().cast()),
    Ptr(c"system".as_ptr().cast()),
];
static GENERIC110: [Ptr; 2] = [
    Ptr(GENERIC110_TABLE.slots.as_ptr().cast()),
    Ptr(ptr::null()),
];
static GENERIC120: [Ptr; 2] = [
    Ptr(GENERIC120_TABLE.slots.as_ptr().cast()),
    Ptr(ptr::null()),
];

pub(in crate::misc) unsafe extern "win64" fn generic_category100() -> *const c_void {
    crt::ensure_vtables_registered();
    GENERIC100.as_ptr().cast()
}

pub(in crate::misc) unsafe extern "win64" fn system_category100() -> *const c_void {
    crt::ensure_vtables_registered();
    SYSTEM100.as_ptr().cast()
}

pub(in crate::misc) fn register_static_vtables() {
    early::register_static_vtables();
    for table in [
        &GENERIC100_TABLE,
        &SYSTEM100_TABLE,
        &GENERIC110_TABLE,
        &GENERIC120_TABLE,
    ] {
        crt::rtti::register_slots(&table.slots);
    }
}

fn system_metadata<const V: u32>() -> (*const u8, usize) {
    static VC11: ThrowSlab<3> = ThrowSlab::new();
    static VC12: ThrowSlab<4> = ThrowSlab::new();
    let system = (
        base::system_descriptor(V, 0),
        CODE_SIZE,
        base::system_error_copy_ctor::<V> as *const (),
    );
    let parent = runtime_error::<V>();
    let exception = exception::<V>();
    let dtor = unwind_error::<V> as *const ();
    if V == 110 {
        metadata(&VC11, [system, parent, exception], dtor)
    } else {
        let intermediate = (
            base::system_descriptor(V, 1),
            CODE_SIZE,
            base::system_base_copy_ctor120 as *const (),
        );
        metadata(&VC12, [system, intermediate, parent, exception], dtor)
    }
}

unsafe fn make_system_error<const V: u32>(obj: *mut c_void, value: i32) {
    // VC11 stores the supplied diagnostic verbatim. VC12 constructs
    // _System_error, which appends the category's message after ": ".
    let message = std::ffi::CStr::from_ptr(crt::syserror_map(value));
    if V == 110 {
        base::runtime_error_init::<V>(obj, message.as_ptr());
    } else {
        let text = message.to_string_lossy();
        let combined = format!("{text}: {text}\0");
        base::runtime_error_init::<V>(obj, combined.as_ptr().cast());
    }
    obj.cast::<*const Ptr>()
        .write_unaligned(base::system_vtable(V));
    let category = if V == 110 { &GENERIC110 } else { &GENERIC120 };
    obj.cast::<u8>()
        .add(HEADER)
        .cast::<StdErrorCode>()
        .write_unaligned(StdErrorCode {
            val: value,
            _pad: 0,
            cat: category.as_ptr().cast(),
        });
}

pub(in crate::misc) unsafe extern "win64" fn throw_c_error<const V: u32>(code: i32) {
    match code {
        1 | 2 => throw_cpp_error::<V>(6),
        3 => throw_cpp_error::<V>(0),
        4 => throw_cpp_error::<V>(1),
        // Unlike VC14 the VC11/12 helper accepts an unmapped result.
        _ => (),
    }
}

pub(in crate::misc) unsafe extern "win64" fn throw_cpp_error<const V: u32>(code: i32) -> ! {
    let Some(&value) = crt::THREAD_ERRORS.get(code as usize) else {
        // Outside the private seven-entry enum the x64 implementation
        // would index beyond both arrays. Reject the invalid selector.
        crate::ucrt::runtime::abort_from(throw_cpp_error::<V> as *const ());
    };
    crt::ensure_vtables_registered();
    let info = system_metadata::<V>();
    let obj = storage(CODE_SIZE);
    make_system_error::<V>(obj, value);
    raise(obj, info)
}

pub(in crate::misc::msvcp140) unsafe fn throw_empty<const V: u32>() -> ! {
    static VC11: ThrowSlab<1> = ThrowSlab::new();
    static VC12: ThrowSlab<1> = ThrowSlab::new();
    static VC14: ThrowSlab<1> = ThrowSlab::new();
    crt::ensure_vtables_registered();
    let obj = storage(HEADER);
    let message = c"bad exception".as_ptr();
    let info = if V == 140 {
        obj.cast::<crt::StdException>()
            .write_unaligned(crt::StdException {
                vtable: crt::EXCEPTION_TABLE.slots.as_ptr(),
                data: vcruntime140::StdExceptionData {
                    what: message,
                    do_free: 0,
                },
            });
        metadata(
            &VC14,
            [(
                crt::EXCEPTION_TABLE.descriptor(0),
                HEADER,
                crt::exception_copy_ctor as *const (),
            )],
            crt::system_error_unwind_dtor as *const (),
        )
    } else {
        base::exception_init::<V>(obj, message);
        metadata(
            if V == 110 { &VC11 } else { &VC12 },
            [exception::<V>()],
            unwind_error::<V> as *const (),
        )
    };
    raise(obj, info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn thread_error_number_and_two_system_error_message_layouts() {
        unsafe {
            let mut raw = [0xc9u8; CODE_SIZE + 2];
            let obj = raw.as_mut_ptr().add(1).cast::<c_void>();
            make_system_error::<110>(obj, crt::THREAD_ERRORS[1]);
            assert_eq!(
                CStr::from_ptr(base::runtime_error_what::<110>(obj)),
                c"invalid argument"
            );
            let code = obj.cast::<u8>().add(HEADER).cast::<StdErrorCode>();
            assert_eq!(code.read_unaligned().val, 22);
            assert_eq!(code.read_unaligned().cat, GENERIC110.as_ptr().cast());
            base::runtime_error_dtor::<110>(obj);
            make_system_error::<120>(obj, crt::THREAD_ERRORS[0]);
            assert_eq!(
                CStr::from_ptr(base::runtime_error_what::<120>(obj)),
                c"device or resource busy: device or resource busy"
            );
            assert_eq!(code.read_unaligned().val, 16);
            assert_eq!(code.read_unaligned().cat, GENERIC120.as_ptr().cast());
            base::runtime_error_dtor::<120>(obj);
            assert_eq!([raw[0], raw[CODE_SIZE + 1]], [0xc9; 2]);
            throw_c_error::<110>(0);
            throw_c_error::<120>(-1);
        }
    }

    unsafe fn check_future<const V: u32>() {
        let mut source = [0xe5u8; CODE_SIZE + 2];
        let mut destination = [0xcdu8; CODE_SIZE + 2];
        let src = source.as_mut_ptr().add(1).cast::<c_void>();
        let dst = destination.as_mut_ptr().add(1).cast::<c_void>();
        let custom_category = 1234usize;
        let category = (&raw const custom_category).cast::<crt::StdErrorCategory>();
        let begin = i32::from(V != 110);
        make_future::<V>(
            src,
            StdErrorCode {
                val: begin,
                _pad: 0,
                cat: category,
            },
        );
        assert_eq!(future_copy::<V>(dst, src), dst);
        assert_eq!(future_copy::<V>(dst, dst), dst);
        let slot = dst.cast::<*const Ptr>().read_unaligned();
        assert_eq!(slot, logic(V).future.table.slots.as_ptr());
        let what: unsafe extern "win64" fn(*const c_void) -> *const c_char =
            std::mem::transmute((*slot.add(1)).0);
        let code = dst.cast::<u8>().add(HEADER).cast::<StdErrorCode>();
        assert_eq!(code.read_unaligned().cat, category);
        if V != 140 {
            let message = |obj: *const c_void| {
                obj.cast::<u8>()
                    .add(8)
                    .cast::<*const c_char>()
                    .read_unaligned()
            };
            assert_ne!(message(src), message(dst));
        }
        delete::<V, CODE_SIZE>(src, 0);
        for (i, expected) in [
            c"broken promise",
            c"future already retrieved",
            c"promise already satisfied",
            c"no state",
        ]
        .into_iter()
        .enumerate()
        {
            code.cast::<i32>().write_unaligned(begin + i as i32);
            assert_eq!(CStr::from_ptr(what(dst)), expected);
        }
        for invalid in [begin - 1, begin + 4, i32::MIN, i32::MAX] {
            code.cast::<i32>().write_unaligned(invalid);
            assert!(what(dst).is_null());
        }
        delete::<V, CODE_SIZE>(dst, 0);
        assert_eq!([source[0], source[CODE_SIZE + 1]], [0xe5; 2]);
        assert_eq!([destination[0], destination[CODE_SIZE + 1]], [0xcd; 2]);
    }

    #[test]
    fn future_error_uses_versioned_numbering_and_borrows_its_category() {
        unsafe {
            check_future::<110>();
            check_future::<120>();
            check_future::<140>();
        }
    }
}
