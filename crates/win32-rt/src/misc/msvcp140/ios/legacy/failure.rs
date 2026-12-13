// Adapted from Wine 12.0-rc2 dlls/msvcp90/{cxx.h,exception.c,misc.c}.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later
//! Legacy MSVC exception objects and ios_base::failure.
//!
//! Before VC10 a runtime_error owns a trailing basic_string<char>. VC10
//! adds error_code to failure and VC12 inserts _System_error in the chain.
//! A catch by value must update both object size and dynamic type.

use super::{crt, old, Old, Table};
use crate::misc::vcruntime140;
use crate::ucrt::{cxx::ThrowSlab, heap};
use crate::Ptr;
use crt::legacy::exceptions::{equivalent_code, equivalent_condition};
use crt::{StdErrorCategory, StdErrorCode};
use std::ffi::{c_char, c_void, CStr};
use std::mem::{offset_of, size_of};
use std::ptr;

#[repr(C)]
struct Header {
    vtable: *const Ptr,
    message: *const c_char,
    // Wine msvcp90/cxx.h uses int for these pre-UCRT objects.
    owned: i32,
}

const HEADER: usize = size_of::<Header>();
const CODE_SIZE: usize = HEADER + size_of::<StdErrorCode>();
const _: () = {
    assert!(HEADER == 24 && offset_of!(Header, owned) == 16);
    assert!(CODE_SIZE == 40);
};

pub(in crate::misc) const fn runtime_error_size(version: u32) -> usize {
    match version {
        60 => HEADER + Old::V60.string_size(),
        80 => HEADER + Old::V80.string_size(),
        90 => HEADER + Old::V90.string_size(),
        100 | 110 | 120 => HEADER,
        _ => panic!("invalid exception ABI"),
    }
}

const FAILURE: &[u8] = b".?AVfailure@ios_base@std@@";
const SYSTEM: &[u8] = b".?AVsystem_error@std@@";
const SYSTEM_BASE: &[u8] = b".?AV_System_error@std@@";
const RUNTIME: &[u8] = b".?AVruntime_error@std@@";
const EXCEPTION: &[u8] = b".?AVexception@std@@";
const EXCEPTION60: &[u8] = b".?AVexception@@";

struct StandardTables<const N: usize> {
    exception: Table<N, 1>,
    runtime: Table<N, 2>,
}

impl<const N: usize> StandardTables<N> {
    const fn new<const V: u32>(storage: *const Self) -> Self {
        assert!((V == 60 && N == 3) || (V != 60 && N == 2));
        let start = storage.cast::<u8>();
        let mut exception_slots = [Ptr(raise_fallback60 as *const ()); N];
        exception_slots[0] = Ptr(exception_deleting_dtor::<V> as *const ());
        exception_slots[1] = Ptr(exception_what::<V> as *const ());
        let mut runtime_slots = [Ptr(raise_fallback60 as *const ()); N];
        runtime_slots[0] = Ptr(runtime_error_deleting_dtor::<V> as *const ());
        runtime_slots[1] = Ptr(runtime_error_what::<V> as *const ());
        let exception = if V == 60 { EXCEPTION60 } else { EXCEPTION };
        Self {
            exception: Table::new(
                start.wrapping_add(offset_of!(Self, exception)).cast(),
                [exception],
                exception_slots,
            ),
            runtime: Table::new(
                start.wrapping_add(offset_of!(Self, runtime)).cast(),
                [RUNTIME, exception],
                runtime_slots,
            ),
        }
    }
}

static VC6: StandardTables<3> = StandardTables::new::<60>(&raw const VC6);
static VC8: StandardTables<2> = StandardTables::new::<80>(&raw const VC8);
static VC9: StandardTables<2> = StandardTables::new::<90>(&raw const VC9);
static VC10: StandardTables<2> = StandardTables::new::<100>(&raw const VC10);
static VC11: StandardTables<2> = StandardTables::new::<110>(&raw const VC11);
static VC12: StandardTables<2> = StandardTables::new::<120>(&raw const VC12);

const fn standard(version: u32) -> &'static StandardTables<2> {
    match version {
        80 => &VC8,
        90 => &VC9,
        100 => &VC10,
        110 => &VC11,
        120 => &VC12,
        _ => panic!("invalid two-slot exception ABI"),
    }
}

pub(in crate::misc) const fn descriptor(version: u32, runtime_error: bool) -> *const u8 {
    match (version, runtime_error) {
        (60, true) => VC6.runtime.descriptor(0),
        (60, false) => VC6.exception.descriptor(0),
        (_, true) => standard(version).runtime.descriptor(0),
        (_, false) => standard(version).exception.descriptor(0),
    }
}

pub(in crate::misc) const fn vtable(version: u32, runtime_error: bool) -> *const Ptr {
    match (version, runtime_error) {
        (60, true) => VC6.runtime.slots.as_ptr(),
        (60, false) => VC6.exception.slots.as_ptr(),
        (_, true) => standard(version).runtime.slots.as_ptr(),
        (_, false) => standard(version).exception.slots.as_ptr(),
    }
}

// VC6 reserves slot 2 for the class-specific hook called by _Raise.
// The base hook returns control to the enclosing raise operation. See
// Dinkumware's C++ Library Overview, "Exceptions", and microsoft/STL
// stl/inc/exception. Wine's VC6 vtables use the base hook for all types.
// Keep this fallback until there is VC6-specific evidence for a derived
// override. The normal masked-stream path below throws directly with
// class-specific ThrowInfo and never uses this compatibility hook.
pub(in crate::misc::msvcp140) unsafe extern "win64" fn raise_fallback60(this: *const c_void) {
    if this.is_null() {
        log::warn!("msvcp60: invalid null object in exception::_Doraise");
        return;
    }
    let table = this.cast::<*const Ptr>().read_unaligned();
    if table == VC6.exception.slots.as_ptr() {
        return;
    }
    let class = if table == VC6.runtime.slots.as_ptr() {
        "runtime_error"
    } else if table == FAILURE60.slots.as_ptr() {
        "ios_base::failure"
    } else {
        "derived exception"
    };
    log::warn!("msvcp60: {class}::_Doraise has no verified class override, returning to _Raise");
}

// The init helpers take the already-decoded const char pointer. Exported
// constructors in later DLLs supply a reference to that pointer instead.
pub(in crate::misc) unsafe fn exception_init<const V: u32>(
    dst: *mut c_void,
    message: *const c_char,
) -> *mut c_void {
    if dst.is_null() {
        return dst;
    }
    crt::ensure_vtables_registered();
    let message = if message.is_null() {
        ptr::null()
    } else {
        let n = CStr::from_ptr(message).to_bytes_with_nul().len();
        let owned = heap::malloc(n).cast::<c_char>();
        if owned.is_null() {
            super::allocation_failure(V);
        }
        ptr::copy_nonoverlapping(message, owned, n);
        owned.cast_const()
    };
    dst.cast::<Header>().write_unaligned(Header {
        vtable: vtable(V, false),
        message,
        owned: (!message.is_null()) as i32,
    });
    dst
}

pub(in crate::misc) unsafe extern "win64" fn exception_copy_ctor<const V: u32>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    let from = src.cast::<Header>().read_unaligned();
    if from.owned != 0 {
        exception_init::<V>(dst, from.message)
    } else {
        crt::ensure_vtables_registered();
        dst.cast::<Header>().write_unaligned(Header {
            vtable: vtable(V, false),
            message: from.message,
            owned: 0,
        });
        dst
    }
}

pub(in crate::misc) unsafe extern "win64" fn exception_what<const V: u32>(
    this: *const c_void,
) -> *const c_char {
    if !this.is_null() {
        let p = ptr::addr_of!((*this.cast::<Header>()).message).read_unaligned();
        if !p.is_null() {
            return p;
        }
    }
    c"Unknown exception".as_ptr()
}

pub(in crate::misc) unsafe extern "win64" fn exception_dtor<const V: u32>(this: *mut c_void) {
    if this.is_null() {
        return;
    }
    let obj = this.cast::<Header>();
    let data = obj.read_unaligned();
    obj.write_unaligned(Header {
        vtable: vtable(V, false),
        message: ptr::null(),
        owned: 0,
    });
    if data.owned != 0 && !data.message.is_null() {
        heap::free(data.message.cast_mut().cast());
    }
}

pub(in crate::misc) unsafe extern "win64" fn exception_deleting_dtor<const V: u32>(
    this: *mut c_void,
    flags: u32,
) -> *mut c_void {
    crt::rtti::deleting_dtor(this.cast::<Header>(), flags, |p| {
        exception_dtor::<V>(p.cast())
    })
    .cast()
}

pub(in crate::misc) unsafe fn runtime_error_init<const V: u32>(
    dst: *mut c_void,
    message: *const c_char,
) -> *mut c_void {
    if dst.is_null() {
        return dst;
    }
    let base_message = match V {
        60 => c"".as_ptr(),
        80 | 90 => ptr::null(),
        _ => message,
    };
    if exception_init::<V>(dst, base_message).is_null() {
        return ptr::null_mut();
    }
    if V <= 90 {
        let string = dst.cast::<u8>().add(HEADER);
        let msg = if message.is_null() {
            c""
        } else {
            CStr::from_ptr(message)
        };
        if old(V)
            .string_write(string, msg.as_ptr().cast(), msg.to_bytes().len())
            .is_null()
        {
            exception_dtor::<V>(dst);
            super::allocation_failure(V);
        }
    }
    dst.cast::<*const Ptr>().write_unaligned(vtable(V, true));
    dst
}

pub(in crate::misc) unsafe extern "win64" fn runtime_error_copy_ctor<const V: u32>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    if exception_copy_ctor::<V>(dst, src).is_null() {
        return ptr::null_mut();
    }
    if V <= 90
        && old(V)
            .string_copy(dst.cast::<u8>().add(HEADER), src.cast::<u8>().add(HEADER))
            .is_null()
    {
        exception_dtor::<V>(dst);
        super::allocation_failure(V);
    }
    dst.cast::<*const Ptr>().write_unaligned(vtable(V, true));
    dst
}

pub(in crate::misc) unsafe extern "win64" fn runtime_error_what<const V: u32>(
    this: *const c_void,
) -> *const c_char {
    if V <= 90 && !this.is_null() {
        return old(V).string_cstr(this.cast::<u8>().add(HEADER)).cast();
    }
    exception_what::<V>(this)
}

pub(in crate::misc) unsafe extern "win64" fn runtime_error_dtor<const V: u32>(this: *mut c_void) {
    if V <= 90 && !this.is_null() {
        old(V).string_dtor(this.cast::<u8>().add(HEADER));
    }
    exception_dtor::<V>(this);
}

unsafe fn delete_derived<const V: u32, const SIZE: usize>(
    this: *mut c_void,
    flags: u32,
) -> *mut c_void {
    crt::rtti::deleting_dtor(this.cast::<[u8; SIZE]>(), flags, |p| {
        runtime_error_dtor::<V>(p.cast())
    })
    .cast()
}

pub(in crate::misc) unsafe extern "win64" fn runtime_error_deleting_dtor<const V: u32>(
    this: *mut c_void,
    flags: u32,
) -> *mut c_void {
    match V {
        60 => delete_derived::<V, { runtime_error_size(60) }>(this, flags),
        80 | 90 => delete_derived::<V, { runtime_error_size(80) }>(this, flags),
        _ => delete_derived::<V, HEADER>(this, flags),
    }
}

pub(in crate::misc) unsafe extern "win64" fn system_error_deleting_dtor<const V: u32>(
    this: *mut c_void,
    flags: u32,
) -> *mut c_void {
    delete_derived::<V, CODE_SIZE>(this, flags)
}

// VC10's category has a trailing name pointer, a 40-byte basic_string
// result, and no _Generic_error_category intermediate base.
static CATEGORY100_TABLE: Table<6, 2> = Table::new(
    &raw const CATEGORY100_TABLE,
    [
        b".?AV_Iostream_error_category@std@@",
        b".?AVerror_category@std@@",
    ],
    [
        Ptr(crt::error_category_deleting_dtor as *const ()),
        Ptr(category_name100 as *const ()),
        Ptr(category_message::<100> as *const ()),
        Ptr(crt::generic_category_default_error_condition as *const ()),
        Ptr(equivalent_code as *const ()),
        Ptr(equivalent_condition as *const ()),
    ],
);

static CATEGORY100: [Ptr; 2] = [
    Ptr(CATEGORY100_TABLE.slots.as_ptr().cast()),
    Ptr(c"iostream".as_ptr().cast()),
];
// The VC11/12 error_category base still has only a vptr. The VC14
// comparator reads a category ID at +8, which is past a user-supplied
// legacy base object. Use the category object's own address as identity.
static CATEGORY11_TABLE: Table<6, 3> = Table::new(
    &raw const CATEGORY11_TABLE,
    [
        b".?AV_Iostream_error_category@std@@",
        b".?AV_Generic_error_category@std@@",
        b".?AVerror_category@std@@",
    ],
    [
        Ptr(crt::error_category_deleting_dtor as *const ()),
        Ptr(super::super::category_name as *const ()),
        Ptr(category_message::<110> as *const ()),
        Ptr(crt::generic_category_default_error_condition as *const ()),
        Ptr(equivalent_code as *const ()),
        Ptr(equivalent_condition as *const ()),
    ],
);
static CATEGORY110: [Ptr; 1] = [Ptr(CATEGORY11_TABLE.slots.as_ptr().cast())];
static CATEGORY120: [Ptr; 1] = [Ptr(CATEGORY11_TABLE.slots.as_ptr().cast())];

pub(in crate::misc) unsafe extern "win64" fn iostream_category100() -> *const c_void {
    crt::ensure_vtables_registered();
    CATEGORY100.as_ptr().cast()
}

unsafe extern "win64" fn category_name100(this: *const StdErrorCategory) -> *const c_char {
    if this.is_null() {
        return ptr::null();
    }
    this.cast::<*const c_char>().add(1).read_unaligned()
}

unsafe extern "win64" fn category_message<const V: u32>(
    this: *const StdErrorCategory,
    out: *mut u8,
    code: i32,
) -> *mut u8 {
    if code != 1 {
        return crt::legacy::exceptions::category_message::<V>(this.cast(), out, code);
    }
    if out.is_null() {
        return out;
    }
    if V == 100 {
        Old::V100.string_write(out, b"iostream error".as_ptr(), 14)
    } else {
        crt::write_msvc_string(out.cast(), "iostream error");
        out
    }
}

const fn system_slots<const V: u32>() -> [Ptr; 2] {
    [
        Ptr(system_error_deleting_dtor::<V> as *const ()),
        Ptr(runtime_error_what::<V> as *const ()),
    ]
}

static SYSTEM100: Table<2, 3> = Table::new(
    &raw const SYSTEM100,
    [SYSTEM, RUNTIME, EXCEPTION],
    system_slots::<100>(),
);
static SYSTEM110: Table<2, 3> = Table::new(
    &raw const SYSTEM110,
    [SYSTEM, RUNTIME, EXCEPTION],
    system_slots::<110>(),
);
static SYSTEM120: Table<2, 4> = Table::new(
    &raw const SYSTEM120,
    [SYSTEM, SYSTEM_BASE, RUNTIME, EXCEPTION],
    system_slots::<120>(),
);
static SYSTEM_BASE120: Table<2, 3> = Table::new(
    &raw const SYSTEM_BASE120,
    [SYSTEM_BASE, RUNTIME, EXCEPTION],
    system_slots::<120>(),
);

pub(in crate::misc) const fn system_descriptor(version: u32, index: usize) -> *const u8 {
    match (version, index) {
        (100, 0) => SYSTEM100.descriptor(0),
        (110, 0) => SYSTEM110.descriptor(0),
        (120, 0 | 1) => SYSTEM120.descriptor(index),
        _ => panic!("invalid system_error descriptor"),
    }
}

pub(in crate::misc) const fn system_vtable(version: u32) -> *const Ptr {
    match version {
        100 => SYSTEM100.slots.as_ptr(),
        110 => SYSTEM110.slots.as_ptr(),
        120 => SYSTEM120.slots.as_ptr(),
        _ => panic!("invalid system_error ABI"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn system_error_copy_ctor<const V: u32>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    if runtime_error_copy_ctor::<V>(dst, src).is_null() {
        return ptr::null_mut();
    }
    let code = src
        .cast::<u8>()
        .add(HEADER)
        .cast::<StdErrorCode>()
        .read_unaligned();
    dst.cast::<u8>()
        .add(HEADER)
        .cast::<StdErrorCode>()
        .write_unaligned(code);
    dst.cast::<*const Ptr>().write_unaligned(system_vtable(V));
    dst
}

pub(in crate::misc) unsafe extern "win64" fn system_base_copy_ctor120(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    if system_error_copy_ctor::<120>(dst, src).is_null() {
        return ptr::null_mut();
    }
    dst.cast::<*const Ptr>()
        .write_unaligned(SYSTEM_BASE120.slots.as_ptr());
    dst
}

static FAILURE60: Table<3, 3> = Table::new(
    &raw const FAILURE60,
    [FAILURE, RUNTIME, EXCEPTION60],
    [
        Ptr(runtime_error_deleting_dtor::<60> as *const ()),
        Ptr(runtime_error_what::<60> as *const ()),
        Ptr(raise_fallback60 as *const ()),
    ],
);
static FAILURE80: Table<2, 3> = Table::new(
    &raw const FAILURE80,
    [FAILURE, RUNTIME, EXCEPTION],
    [
        Ptr(runtime_error_deleting_dtor::<80> as *const ()),
        Ptr(runtime_error_what::<80> as *const ()),
    ],
);
static FAILURE90: Table<2, 3> = Table::new(
    &raw const FAILURE90,
    [FAILURE, RUNTIME, EXCEPTION],
    [
        Ptr(runtime_error_deleting_dtor::<90> as *const ()),
        Ptr(runtime_error_what::<90> as *const ()),
    ],
);
static FAILURE100: Table<2, 4> = Table::new(
    &raw const FAILURE100,
    [FAILURE, SYSTEM, RUNTIME, EXCEPTION],
    system_slots::<100>(),
);
static FAILURE110: Table<2, 4> = Table::new(
    &raw const FAILURE110,
    [FAILURE, SYSTEM, RUNTIME, EXCEPTION],
    system_slots::<110>(),
);
static FAILURE120: Table<2, 5> = Table::new(
    &raw const FAILURE120,
    [FAILURE, SYSTEM, SYSTEM_BASE, RUNTIME, EXCEPTION],
    system_slots::<120>(),
);

const fn failure_vtable(version: u32) -> *const Ptr {
    match version {
        60 => FAILURE60.slots.as_ptr(),
        80 => FAILURE80.slots.as_ptr(),
        90 => FAILURE90.slots.as_ptr(),
        100 => FAILURE100.slots.as_ptr(),
        110 => FAILURE110.slots.as_ptr(),
        120 => FAILURE120.slots.as_ptr(),
        _ => panic!("invalid legacy failure ABI"),
    }
}

unsafe extern "win64" fn failure_copy_ctor<const V: u32>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    let ret = if V <= 90 {
        runtime_error_copy_ctor::<V>(dst, src)
    } else {
        system_error_copy_ctor::<V>(dst, src)
    };
    if !ret.is_null() {
        dst.cast::<*const Ptr>().write_unaligned(failure_vtable(V));
    }
    ret
}

fn metadata<const V: u32>() -> Option<(*const u8, usize)> {
    // Each callback uses its own version's constructors, so each DLL gets
    // separate catchable type storage even when the sizes agree.
    static SLAB60: ThrowSlab<3> = ThrowSlab::new();
    static SLAB80: ThrowSlab<3> = ThrowSlab::new();
    static SLAB90: ThrowSlab<3> = ThrowSlab::new();
    static SLAB100: ThrowSlab<4> = ThrowSlab::new();
    static SLAB110: ThrowSlab<4> = ThrowSlab::new();
    static SLAB120: ThrowSlab<5> = ThrowSlab::new();
    let runtime = (
        descriptor(V, true),
        runtime_error_size(V),
        runtime_error_copy_ctor::<V> as *const (),
    );
    let exception = (
        descriptor(V, false),
        HEADER,
        exception_copy_ctor::<V> as *const (),
    );
    let copy = failure_copy_ctor::<V> as *const ();
    let dtor = unwind::<V> as *const ();
    match V {
        60 | 80 | 90 => {
            let (slab, td) = match V {
                60 => (&SLAB60, FAILURE60.descriptor(0)),
                80 => (&SLAB80, FAILURE80.descriptor(0)),
                _ => (&SLAB90, FAILURE90.descriptor(0)),
            };
            super::super::registered_metadata(
                slab,
                [(td, runtime_error_size(V), copy), runtime, exception],
                dtor,
            )
        }
        100 | 110 => {
            let (slab, table) = if V == 100 {
                (&SLAB100, &FAILURE100)
            } else {
                (&SLAB110, &FAILURE110)
            };
            super::super::registered_metadata(
                slab,
                [
                    (table.descriptor(0), CODE_SIZE, copy),
                    (
                        system_descriptor(V, 0),
                        CODE_SIZE,
                        system_error_copy_ctor::<V> as *const (),
                    ),
                    runtime,
                    exception,
                ],
                dtor,
            )
        }
        120 => super::super::registered_metadata(
            &SLAB120,
            [
                (FAILURE120.descriptor(0), CODE_SIZE, copy),
                (
                    system_descriptor(V, 0),
                    CODE_SIZE,
                    system_error_copy_ctor::<120> as *const (),
                ),
                (
                    system_descriptor(V, 1),
                    CODE_SIZE,
                    system_base_copy_ctor120 as *const (),
                ),
                runtime,
                exception,
            ],
            dtor,
        ),
        _ => None,
    }
}

unsafe extern "win64" fn unwind<const V: u32>(obj: *mut c_void) {
    if !obj.is_null() {
        runtime_error_dtor::<V>(obj);
        heap::free(obj);
    }
}

unsafe fn make_failure<const V: u32>(obj: *mut c_void, masked: i32) -> *mut c_void {
    let message = super::super::failure_message(masked);
    if runtime_error_init::<V>(obj, message.as_ptr()).is_null() {
        return ptr::null_mut();
    }
    if V >= 100 {
        let category = match V {
            100 => CATEGORY100.as_ptr(),
            110 => CATEGORY110.as_ptr(),
            _ => CATEGORY120.as_ptr(),
        };
        let code = StdErrorCode {
            val: 1,
            _pad: 0,
            cat: category.cast(),
        };
        obj.cast::<u8>()
            .add(HEADER)
            .cast::<StdErrorCode>()
            .write_unaligned(code);
    }
    obj.cast::<*const Ptr>().write_unaligned(failure_vtable(V));
    obj
}

unsafe fn throw<const V: u32>(masked: i32) {
    crt::ensure_vtables_registered();
    let Some((info, base)) = metadata::<V>() else {
        log::error!("msvcp{V}: invalid ios_base::failure metadata");
        crate::ucrt::runtime::terminate();
    };
    let size = if V <= 90 {
        runtime_error_size(V)
    } else {
        CODE_SIZE
    };
    let obj = heap::malloc(size);
    if obj.is_null() {
        super::allocation_failure(V);
    }
    if make_failure::<V>(obj, masked).is_null() {
        heap::free(obj);
        return;
    }
    vcruntime140::throw_cxx_exception_with_base(obj, info, base);
}

pub(super) unsafe fn raise(version: u32, masked: i32) {
    match version {
        60 => throw::<60>(masked),
        80 => throw::<80>(masked),
        90 => throw::<90>(masked),
        100 => throw::<100>(masked),
        110 => throw::<110>(masked),
        120 => throw::<120>(masked),
        _ => unreachable!("invalid legacy failure ABI"),
    }
}

fn register(addr: *const ()) {
    crate::register_native_va(addr as u64, addr as usize);
}

fn register_version<const V: u32>() {
    for addr in [
        exception_deleting_dtor::<V> as *const (),
        exception_what::<V> as *const (),
        exception_copy_ctor::<V> as *const (),
        runtime_error_deleting_dtor::<V> as *const (),
        runtime_error_what::<V> as *const (),
        runtime_error_copy_ctor::<V> as *const (),
        failure_copy_ctor::<V> as *const (),
        unwind::<V> as *const (),
    ] {
        register(addr);
    }
}

pub(super) fn register_static_vtables() {
    register_version::<60>();
    register_version::<80>();
    register_version::<90>();
    register_version::<100>();
    register_version::<110>();
    register_version::<120>();
    for addr in [
        raise_fallback60 as *const (),
        system_error_deleting_dtor::<100> as *const (),
        system_error_deleting_dtor::<110> as *const (),
        system_error_deleting_dtor::<120> as *const (),
        system_error_copy_ctor::<100> as *const (),
        system_error_copy_ctor::<110> as *const (),
        system_error_copy_ctor::<120> as *const (),
        system_base_copy_ctor120 as *const (),
    ] {
        register(addr);
    }
    crt::rtti::register_slots(&VC6.exception.slots);
    crt::rtti::register_slots(&VC6.runtime.slots);
    crt::rtti::register_slots(&VC8.exception.slots);
    crt::rtti::register_slots(&VC8.runtime.slots);
    crt::rtti::register_slots(&VC9.exception.slots);
    crt::rtti::register_slots(&VC9.runtime.slots);
    crt::rtti::register_slots(&VC10.exception.slots);
    crt::rtti::register_slots(&VC10.runtime.slots);
    crt::rtti::register_slots(&VC11.exception.slots);
    crt::rtti::register_slots(&VC11.runtime.slots);
    crt::rtti::register_slots(&VC12.exception.slots);
    crt::rtti::register_slots(&VC12.runtime.slots);
    crt::rtti::register_slots(&CATEGORY100_TABLE.slots);
    crt::rtti::register_slots(&CATEGORY11_TABLE.slots);
    crt::rtti::register_slots(&SYSTEM100.slots);
    crt::rtti::register_slots(&SYSTEM110.slots);
    crt::rtti::register_slots(&SYSTEM120.slots);
    crt::rtti::register_slots(&SYSTEM_BASE120.slots);
    crt::rtti::register_slots(&FAILURE60.slots);
    crt::rtti::register_slots(&FAILURE80.slots);
    crt::rtti::register_slots(&FAILURE90.slots);
    crt::rtti::register_slots(&FAILURE100.slots);
    crt::rtti::register_slots(&FAILURE110.slots);
    crt::rtti::register_slots(&FAILURE120.slots);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crt::read_field;

    unsafe fn verify_catches<const V: u32>(expected: &[(&[u8], i32)]) {
        let (info, base) = metadata::<V>().expect("legacy exception metadata");
        let rva = |p: *const u8, off| (base + read_field::<_, u32>(p, off) as usize) as *const u8;
        assert_ne!(read_field::<_, u32>(info, 4), 0);
        let array = rva(info, 12);
        assert_eq!(read_field::<_, u32>(array, 0) as usize, expected.len());
        for (i, (name, size)) in expected.iter().enumerate() {
            let ty = rva(array, 4 * (i + 1));
            assert_eq!(CStr::from_ptr(rva(ty, 4).add(16).cast()).to_bytes(), *name);
            assert_eq!(read_field::<_, i32>(ty, 20), *size);
            assert_ne!(read_field::<_, u32>(ty, 24), 0);
        }
        let mut bytes = [0xadu8; 66];
        let mut copy = [0xa5u8; 66];
        let src = bytes.as_mut_ptr().add(1).cast::<c_void>();
        let dst = copy.as_mut_ptr().add(1).cast::<c_void>();
        assert_eq!(make_failure::<V>(src, 2), src);
        type Copy = unsafe extern "win64" fn(*mut c_void, *const c_void) -> *mut c_void;
        for (i, (_, size)) in expected.iter().enumerate().rev() {
            let ty = rva(array, 4 * (i + 1));
            let ctor: Copy = std::mem::transmute(rva(ty, 24));
            copy.fill(0xa5);
            assert_eq!(ctor(dst, src), dst);
            let table = if i == 0 {
                failure_vtable(V)
            } else if i + 1 == expected.len() {
                vtable(V, false)
            } else if i + 2 == expected.len() {
                vtable(V, true)
            } else if i == 1 {
                system_vtable(V)
            } else {
                SYSTEM_BASE120.slots.as_ptr()
            };
            assert_eq!(dst.cast::<*const Ptr>().read_unaligned(), table);
            assert_eq!(copy[0], 0xa5);
            assert!(copy[1 + *size as usize..].iter().all(|b| *b == 0xa5));
            // Keep the most-derived copy live after destroying the source.
            if i + 1 == expected.len() {
                exception_dtor::<V>(dst);
            } else if i != 0 {
                runtime_error_dtor::<V>(dst);
            }
        }
        assert_eq!(dst.cast::<*const Ptr>().read_unaligned(), failure_vtable(V));
        runtime_error_dtor::<V>(src);
        assert_eq!(
            CStr::from_ptr(runtime_error_what::<V>(dst)),
            c"failbit is set"
        );
        if V >= 100 {
            let code: StdErrorCode = read_field(dst, 24);
            assert_eq!(code.val, 1);
            assert!(!code.cat.is_null());
            if V == 100 {
                let cat = iostream_category100();
                assert_eq!(code.cat.cast::<c_void>(), cat);
                assert_eq!(CStr::from_ptr(category_name100(code.cat)), c"iostream");
                let mut result = [0xabu8; 42];
                let out = result.as_mut_ptr().add(1);
                assert_eq!(category_message::<100>(code.cat, out, 1), out);
                assert_eq!(
                    CStr::from_ptr(Old::V100.string_cstr(out).cast()),
                    c"iostream error"
                );
                Old::V100.string_dtor(out);
                assert_eq!((result[0], result[41]), (0xab, 0xab));
            }
        }
        runtime_error_dtor::<V>(dst);
        let end = 1 + expected[0].1 as usize;
        assert!(bytes[end..].iter().all(|b| *b == 0xad));
        assert!(copy[end..].iter().all(|b| *b == 0xa5));
    }

    #[test]
    fn legacy_throws_expose_versioned_dynamic_types_sizes_and_catch_copies() {
        unsafe {
            verify_catches::<60>(&[(FAILURE, 56), (RUNTIME, 56), (EXCEPTION60, 24)]);
            let vc8 = [(FAILURE, 64), (RUNTIME, 64), (EXCEPTION, 24)];
            verify_catches::<80>(&vc8);
            verify_catches::<90>(&vc8);
            let vc10 = [(FAILURE, 40), (SYSTEM, 40), (RUNTIME, 24), (EXCEPTION, 24)];
            verify_catches::<100>(&vc10);
            verify_catches::<110>(&vc10);
            verify_catches::<120>(&[
                (FAILURE, 40),
                (SYSTEM, 40),
                (SYSTEM_BASE, 40),
                (RUNTIME, 24),
                (EXCEPTION, 24),
            ]);
        }
    }

    unsafe fn verify_ownership<const V: u32>() {
        let message = c"long runtime error message outside small string storage";
        let mut a = [0xceu8; 66];
        let mut b = [0xcfu8; 66];
        let mut header = [0xcdu8; 26];
        let src = a.as_mut_ptr().add(1).cast::<c_void>();
        let dst = b.as_mut_ptr().add(1).cast::<c_void>();
        let base = header.as_mut_ptr().add(1).cast::<c_void>();
        assert_eq!(runtime_error_init::<V>(src, message.as_ptr()), src);
        assert_eq!(runtime_error_copy_ctor::<V>(dst, src), dst);
        assert_eq!(runtime_error_copy_ctor::<V>(dst, dst), dst);
        assert_eq!(exception_copy_ctor::<V>(base, src), base);
        assert_eq!(base.cast::<*const Ptr>().read_unaligned(), vtable(V, false));
        runtime_error_dtor::<V>(src);
        assert_eq!(CStr::from_ptr(runtime_error_what::<V>(dst)), message);
        assert_eq!(runtime_error_deleting_dtor::<V>(dst, 0), dst);
        let text = match V {
            60 => c"",
            80 | 90 => c"Unknown exception",
            _ => message,
        };
        assert_eq!(CStr::from_ptr(exception_what::<V>(base)), text);
        exception_dtor::<V>(base);
        assert_eq!((header[0], header[25]), (0xcd, 0xcd));
        assert!(a[1 + runtime_error_size(V)..].iter().all(|b| *b == 0xce));
        assert!(b[1 + runtime_error_size(V)..].iter().all(|b| *b == 0xcf));
    }

    #[test]
    fn runtime_error_and_sliced_exception_preserve_independent_message_lifetimes() {
        unsafe {
            verify_ownership::<60>();
            verify_ownership::<80>();
            verify_ownership::<90>();
            verify_ownership::<100>();
            verify_ownership::<110>();
            verify_ownership::<120>();
        }
    }

    #[test]
    fn legacy_category_comparisons_use_object_identity_not_the_next_word() {
        unsafe {
            crt::ensure_vtables_registered();
            type Code = unsafe extern "win64" fn(*const c_void, *const StdErrorCode, i32) -> u8;
            type Condition =
                unsafe extern "win64" fn(*const c_void, i32, *const StdErrorCode) -> u8;
            type Message =
                unsafe extern "win64" fn(*const StdErrorCategory, *mut u8, i32) -> *mut u8;
            for (category, n) in [
                (CATEGORY100.as_ptr(), 40usize),
                (CATEGORY110.as_ptr(), 32),
                (CATEGORY120.as_ptr(), 32),
            ] {
                let table = category.read().0.cast::<Ptr>();
                let code: Code = std::mem::transmute(table.add(4).read().0);
                let condition: Condition = std::mem::transmute(table.add(5).read().0);
                let message: Message = std::mem::transmute(table.add(2).read().0);
                let mut raw = [0xabu8; 18];
                let c = raw.as_mut_ptr().add(1).cast::<StdErrorCode>();
                let mut same = StdErrorCode {
                    val: 1,
                    _pad: 0,
                    cat: category.cast(),
                };
                c.write_unaligned(same);
                assert_eq!(code(category.cast(), c, 1), 1);
                assert_eq!(condition(category.cast(), 1, c), 1);
                assert_eq!(code(category.cast(), c, 2), 0);
                let other = [Ptr(table.cast())];
                same.cat = other.as_ptr().cast();
                c.write_unaligned(same);
                assert_eq!(code(category.cast(), c, 1), 0);
                assert_eq!(condition(category.cast(), 1, c), 0);
                assert_eq!(condition(category.cast(), 1, ptr::null()), 0);
                let mut text = [0xacu8; 42];
                let out = text.as_mut_ptr().add(1);
                assert_eq!(message(category.cast(), out, 1), out);
                let data = if n == 40 {
                    Old::V100.string_cstr(out)
                } else {
                    out.cast_const()
                };
                assert_eq!(CStr::from_ptr(data.cast()), c"iostream error");
                if n == 40 {
                    Old::V100.string_dtor(out);
                }
                assert_eq!((text[0], text[1 + n]), (0xac, 0xac));
            }
        }
    }

    #[test]
    fn vc6_private_raise_hook_returns_to_the_caller_without_consuming_the_object() {
        unsafe {
            type Hook = unsafe extern "win64" fn(*const c_void);
            let mut storage = [0xadu8; 58];
            let this = storage.as_mut_ptr().add(1).cast::<c_void>();
            for (table, message) in [
                (VC6.exception.slots.as_ptr(), c"base"),
                (VC6.runtime.slots.as_ptr(), c"runtime error"),
                (FAILURE60.slots.as_ptr(), c"failbit is set"),
            ] {
                if table == VC6.exception.slots.as_ptr() {
                    exception_init::<60>(this, message.as_ptr());
                } else if table == VC6.runtime.slots.as_ptr() {
                    runtime_error_init::<60>(this, message.as_ptr());
                } else {
                    make_failure::<60>(this, 2);
                }
                let actual = this.cast::<*const Ptr>().read_unaligned();
                assert_eq!(actual, table);
                let hook: Hook = std::mem::transmute(actual.add(2).read().0);
                hook(this);
                assert_eq!(this.cast::<*const Ptr>().read_unaligned(), table);
                if table == VC6.exception.slots.as_ptr() {
                    assert_eq!(CStr::from_ptr(exception_what::<60>(this)), message);
                    exception_dtor::<60>(this);
                } else {
                    assert_eq!(CStr::from_ptr(runtime_error_what::<60>(this)), message);
                    runtime_error_dtor::<60>(this);
                }
                assert_eq!((storage[0], storage[57]), (0xad, 0xad));
            }
        }
    }
}
