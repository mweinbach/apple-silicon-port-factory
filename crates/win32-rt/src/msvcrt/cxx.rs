//! Legacy Win64 exception classes and type_info. Adapted from Wine 12.0-rc2
//! dlls/msvcrt/{cpp.c,cppexcept.h}, copyright 2000 Jon Griffiths and
//! 2002–2004 Alexandre Julliard. Cases from dlls/msvcrt/tests/cpp.c.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Constructors use the same vftables as the C++ throw machinery. Before
//! VC8 these classes were in the global namespace. Their names, exception
//! descriptors and locator addresses must remain distinct from std::*.

use crate::misc::msvcp140::rtti::{deleting_dtor, register_slots, Table};
use crate::ucrt::{cxx, heap};
use crate::Ptr;
use std::ffi::CStr;
use std::ptr;

#[repr(C)]
pub(crate) struct MsvcException {
    pub(crate) vtable: *const *const (),
    pub(crate) what: *const u8,
    pub(crate) do_free: i32,
}

const _: () = {
    assert!(std::mem::size_of::<MsvcException>() == 24);
    assert!(std::mem::offset_of!(MsvcException, what) == 8);
    assert!(std::mem::offset_of!(MsvcException, do_free) == 16);
};

#[derive(Clone, Copy)]
pub(crate) enum Class {
    Exception,
    BadCast,
    BadTypeId,
    NonRtti,
    InvalidOperation,
    PrivateTaskCanceled,
    Interruption,
    TaskCanceled,
}

impl Class {
    pub(crate) const fn vtable(self, legacy: bool) -> *const *const () {
        match self {
            Self::Exception => cxx::exception_table(legacy).slots.as_ptr().cast(),
            Self::BadCast => cxx::bad_cast_table(legacy).slots.as_ptr().cast(),
            Self::BadTypeId => cxx::bad_typeid_table(legacy).slots.as_ptr().cast(),
            Self::NonRtti => cxx::non_rtti_table(legacy).slots.as_ptr().cast(),
            Self::InvalidOperation => INVALID_OPERATION.slots.as_ptr().cast(),
            Self::PrivateTaskCanceled => VC10_TASK_CANCELED.slots.as_ptr().cast(),
            Self::Interruption => INTERRUPTION.slots.as_ptr().cast(),
            Self::TaskCanceled => TASK_CANCELED.slots.as_ptr().cast(),
        }
    }
}

pub(crate) fn register_static_vtables() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        cxx::register_host_thunks();
        register_slots(&INVALID_OPERATION.slots);
        register_slots(&TASK_CANCELED.slots);
        register_slots(&VC10_TASK_CANCELED.slots);
        register_slots(&INTERRUPTION.slots);
        // Register the actual slot values, including any duplicates of a
        // generic destructor emitted into another LLVM codegen unit.
        for old in [true, false] {
            register_slots(&cxx::exception_table(old).slots);
            register_slots(&cxx::bad_cast_table(old).slots);
            register_slots(&cxx::bad_typeid_table(old).slots);
            register_slots(&cxx::non_rtti_table(old).slots);
        }
    });
}

unsafe fn indirect(message: *const *const u8) -> *const u8 {
    if message.is_null() {
        ptr::null()
    } else {
        message.read_unaligned()
    }
}

unsafe fn make_message(msg: *const u8, own: bool) -> (*const u8, i32) {
    if !own || msg.is_null() {
        return (msg, 0);
    }
    let len = CStr::from_ptr(msg.cast()).to_bytes_with_nul().len();
    let dst = heap::malloc(len).cast::<u8>();
    if dst.is_null() {
        return (ptr::null(), 0);
    }
    ptr::copy_nonoverlapping(msg, dst, len);
    (dst.cast_const(), 1)
}

unsafe fn set_message(this: *mut MsvcException, (message, owned): (*const u8, i32)) {
    // The high four bytes are padding. Do not read from or write to them.
    ptr::addr_of_mut!((*this).what).write_unaligned(message);
    ptr::addr_of_mut!((*this).do_free).write_unaligned(owned);
}

unsafe fn construct<const LEGACY: bool>(
    this: *mut MsvcException,
    class: Class,
    msg: *const u8,
    copy: bool,
) -> *mut MsvcException {
    if this.is_null() {
        return this;
    }
    register_static_vtables();
    let message = make_message(msg, copy);
    ptr::addr_of_mut!((*this).vtable).write_unaligned(class.vtable(LEGACY));
    set_message(this, message);
    this
}

unsafe fn read_message(other: *const MsvcException) -> (*const u8, bool) {
    if other.is_null() {
        return (ptr::null(), false);
    }
    (
        ptr::addr_of!((*other).what).read_unaligned(),
        ptr::addr_of!((*other).do_free).read_unaligned() != 0,
    )
}

pub(crate) unsafe extern "win64" fn exception_default_ctor<const LEGACY: bool>(
    this: *mut MsvcException,
) -> *mut MsvcException {
    construct::<LEGACY>(this, Class::Exception, ptr::null(), false)
}

pub(crate) unsafe extern "win64" fn exception_ctor<const LEGACY: bool>(
    this: *mut MsvcException,
    msg: *const *const u8,
) -> *mut MsvcException {
    construct::<LEGACY>(this, Class::Exception, indirect(msg), true)
}

pub(crate) unsafe extern "win64" fn exception_ctor_noalloc<const LEGACY: bool>(
    this: *mut MsvcException,
    msg: *const *const u8,
    _tag: i32,
) -> *mut MsvcException {
    construct::<LEGACY>(this, Class::Exception, indirect(msg), false)
}

// VC10–12 std::exception uses _Copy_str while constructing its payload
// and _Tidy before reassigning it. Neither may change a derived vftable.
// In particular the copy helper must not inspect uninitialized old fields.
pub(crate) unsafe extern "win64" fn exception_copy_str(this: *mut MsvcException, text: *const u8) {
    if !this.is_null() {
        set_message(this, make_message(text, true));
    }
}

pub(crate) unsafe extern "win64" fn exception_dtor(this: *mut MsvcException) {
    if !this.is_null() {
        let (msg, owned) = read_message(this);
        set_message(this, (ptr::null(), 0));
        if owned && !msg.is_null() {
            heap::free(msg.cast_mut().cast());
        }
    }
}

pub(crate) unsafe extern "win64" fn exception_opequals(
    this: *mut MsvcException,
    other: *const MsvcException,
) -> *mut MsvcException {
    if !this.is_null() && !other.is_null() && !ptr::eq(this, other) {
        let (msg, owned) = read_message(other);
        let next = make_message(msg, owned);
        // Assignment changes the base payload. A derived object retains
        // its original virtual dispatch and complete-object locator.
        exception_dtor(this);
        set_message(this, next);
    }
    this
}

pub(crate) unsafe extern "win64" fn exception_what(this: *const MsvcException) -> *const u8 {
    let msg = if this.is_null() {
        ptr::null()
    } else {
        ptr::addr_of!((*this).what).read_unaligned()
    };
    if msg.is_null() {
        c"Unknown exception".as_ptr().cast()
    } else {
        msg
    }
}

// Microsoft Learn's Concurrency::invalid_operation and task_canceled
// constructor declarations both derive directly from std::exception.
// VC10's private details::task_canceled has a different identity. It is
// not one of the public task_canceled constructors in VC11 and VC12.
unsafe extern "win64" fn concurrency_deleting_dtor(
    this: *mut MsvcException,
    flags: u32,
) -> *mut MsvcException {
    deleting_dtor(this, flags, |obj| exception_dtor(obj))
}

macro_rules! concurrency_class {
    ($table:ident, $kind:ident, $name:literal, $ctor:ident, $default:ident) => {
        static $table: Table<2, 2> = Table::new(
            &raw const $table,
            [$name, b".?AVexception@std@@"],
            [
                Ptr(concurrency_deleting_dtor as *const ()),
                Ptr(exception_what as *const ()),
            ],
        );

        pub(crate) unsafe extern "win64" fn $ctor(
            this: *mut MsvcException,
            msg: *const u8,
        ) -> *mut MsvcException {
            construct::<false>(this, Class::$kind, msg, true)
        }

        pub(crate) unsafe extern "win64" fn $default(
            this: *mut MsvcException,
        ) -> *mut MsvcException {
            $ctor(this, ptr::null())
        }
    };
}

concurrency_class!(
    INVALID_OPERATION,
    InvalidOperation,
    b".?AVinvalid_operation@Concurrency@@",
    invalid_operation_ctor,
    invalid_operation_default
);
// Use the same metadata when cancel_current_task throws by value.
static TASK_CANCELED: &Table<2, 2> = cxx::task_canceled_table();

pub(crate) unsafe extern "win64" fn task_canceled_ctor(
    this: *mut MsvcException,
    msg: *const u8,
) -> *mut MsvcException {
    construct::<false>(this, Class::TaskCanceled, msg, true)
}

pub(crate) unsafe extern "win64" fn task_canceled_default(
    this: *mut MsvcException,
) -> *mut MsvcException {
    task_canceled_ctor(this, ptr::null())
}

concurrency_class!(
    INTERRUPTION,
    Interruption,
    b".?AV_Interruption_exception@details@Concurrency@@",
    interruption_ctor,
    interruption_default
);

static VC10_TASK_CANCELED: Table<2, 2> = Table::new(
    &raw const VC10_TASK_CANCELED,
    [
        b".?AVtask_canceled@details@Concurrency@@",
        b".?AVexception@std@@",
    ],
    [
        Ptr(concurrency_deleting_dtor as *const ()),
        Ptr(exception_what as *const ()),
    ],
);

pub(crate) unsafe extern "win64" fn vc10_task_canceled_ctor(
    this: *mut MsvcException,
    msg: *const u8,
) -> *mut MsvcException {
    construct::<false>(this, Class::PrivateTaskCanceled, msg, true)
}

pub(crate) unsafe extern "win64" fn vc10_task_canceled_default(
    this: *mut MsvcException,
) -> *mut MsvcException {
    // VC10 supplies an owned empty string instead of a null diagnostic.
    vc10_task_canceled_ctor(this, c"".as_ptr().cast())
}

macro_rules! copy_ctor {
    ($name:ident, $kind:ident) => {
        pub(crate) unsafe extern "win64" fn $name<const LEGACY: bool>(
            this: *mut MsvcException,
            other: *const MsvcException,
        ) -> *mut MsvcException {
            let (msg, owned) = read_message(other);
            construct::<LEGACY>(this, Class::$kind, msg, owned)
        }
    };
}

copy_ctor!(exception_copy_ctor, Exception);
copy_ctor!(bad_cast_copy_ctor, BadCast);
copy_ctor!(bad_typeid_copy_ctor, BadTypeId);
copy_ctor!(__non_rtti_object_copy_ctor, NonRtti);

pub(crate) unsafe extern "win64" fn bad_cast_ctor<const LEGACY: bool>(
    this: *mut MsvcException,
    msg: *const *const u8,
) -> *mut MsvcException {
    bad_cast_ctor_charptr::<LEGACY>(this, indirect(msg))
}

pub(crate) unsafe extern "win64" fn bad_cast_ctor_charptr<const LEGACY: bool>(
    this: *mut MsvcException,
    msg: *const u8,
) -> *mut MsvcException {
    construct::<LEGACY>(this, Class::BadCast, msg, true)
}

pub(crate) unsafe extern "win64" fn bad_cast_default_ctor<const LEGACY: bool>(
    this: *mut MsvcException,
) -> *mut MsvcException {
    bad_cast_ctor_charptr::<LEGACY>(this, c"bad cast".as_ptr().cast())
}

pub(crate) unsafe extern "win64" fn bad_typeid_ctor<const LEGACY: bool>(
    this: *mut MsvcException,
    msg: *const u8,
) -> *mut MsvcException {
    construct::<LEGACY>(this, Class::BadTypeId, msg, true)
}

pub(crate) unsafe extern "win64" fn bad_typeid_default_ctor<const LEGACY: bool>(
    this: *mut MsvcException,
) -> *mut MsvcException {
    bad_typeid_ctor::<LEGACY>(this, c"bad typeid".as_ptr().cast())
}

pub(crate) unsafe extern "win64" fn __non_rtti_object_ctor<const LEGACY: bool>(
    this: *mut MsvcException,
    msg: *const u8,
) -> *mut MsvcException {
    construct::<LEGACY>(this, Class::NonRtti, msg, true)
}

pub(crate) use super::typeinfo::{type_info_dtor, type_info_name, type_info_name_internal_method};

// type_info stores a variable-length decorated name after two pointers.
pub(crate) unsafe extern "win64" fn type_info_raw_name(this: *const u8) -> *const u8 {
    if this.is_null() {
        c"".as_ptr().cast()
    } else {
        this.add(16)
    }
}

unsafe fn compare_name(a: *const u8, b: *const u8) -> Option<i32> {
    if ptr::eq(a, b) {
        return Some(0);
    }
    if a.is_null() || b.is_null() {
        return None;
    }
    // The first byte is a decoration marker. Win64 type_info equality
    // and ordering both ignore it, even when it differs between the inputs.
    Some(crate::ucrt::string::strcmp(a.add(17), b.add(17)))
}

macro_rules! compare {
    ($eq:ident, $ne:ident, $before:ident, $ret:ty) => {
        pub(crate) unsafe extern "win64" fn $eq(a: *const u8, b: *const u8) -> $ret {
            <$ret>::from(compare_name(a, b) == Some(0))
        }
        pub(crate) unsafe extern "win64" fn $ne(a: *const u8, b: *const u8) -> $ret {
            <$ret>::from(compare_name(a, b) != Some(0))
        }
        pub(crate) unsafe extern "win64" fn $before(a: *const u8, b: *const u8) -> $ret {
            <$ret>::from(compare_name(a, b).is_some_and(|r| r < 0))
        }
    };
}

compare!(type_info_eq, type_info_ne, type_info_before, i32);
compare!(vc_type_info_eq, vc_type_info_ne, vc_type_info_before, u8);

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn lookup<T: Copy>(dll: &str, name: &str) -> T {
        let ptr = crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"));
        assert_eq!(std::mem::size_of::<T>(), std::mem::size_of_val(&ptr));
        std::mem::transmute_copy(&ptr)
    }

    #[test]
    fn vc8_through_vc10_keep_both_exception_tables_and_return_a_full_int() {
        unsafe {
            type Before = unsafe extern "win64" fn(*const u8, *const u8) -> i32;
            type TypeId = unsafe extern "win64" fn(*mut u8) -> *const u8;
            for dll in ["msvcr80.dll", "msvcr90.dll", "msvcr100.dll"] {
                let original: *const *const () = lookup(dll, "??_7exception@@6B@");
                let standard: *const *const () = lookup(dll, "??_7exception@std@@6B@");
                assert_ne!(original, standard);
                let type_id: TypeId = lookup(dll, "__RTtypeid");
                let before: Before = lookup(dll, "?before@type_info@@QEBAHAEBV1@@Z");
                let mut bytes = [0xaau8; 26];
                let object = bytes.as_mut_ptr().add(1);
                object.cast::<*const *const ()>().write_unaligned(original);
                let old = type_id(object);
                assert_eq!(old, cxx::exception_table(true).descriptor(0));
                object.cast::<*const *const ()>().write_unaligned(standard);
                let new = type_id(object);
                assert_eq!(new, cxx::exception_table(false).descriptor(0));
                assert_eq!(before(old, old), 0);
                assert_eq!(before(old, new), 1);
                assert_eq!(before(new, old), 0);
                assert_eq!((bytes[0], bytes[25]), (0xaa, 0xaa));
            }
        }
    }

    #[test]
    fn concurrency_ctor_names_and_owned_payloads_match_each_crt() {
        unsafe {
            type DefaultCtor = unsafe extern "win64" fn(*mut MsvcException) -> *mut MsvcException;
            type Ctor =
                unsafe extern "win64" fn(*mut MsvcException, *const u8) -> *mut MsvcException;
            type TypeId = unsafe extern "win64" fn(*mut u8) -> *const u8;
            for dll in ["msvcr100.dll", "msvcr110.dll", "msvcr120.dll"] {
                let type_id: TypeId = lookup(dll, "__RTtypeid");
                for (name, metadata) in [
                    ("invalid_operation", &INVALID_OPERATION),
                    ("task_canceled", TASK_CANCELED),
                    ("task_canceled@details", &VC10_TASK_CANCELED),
                    ("_Interruption_exception@details", &INTERRUPTION),
                ] {
                    let stem = format!("??0{name}@Concurrency@@QEAA@");
                    let default_name = format!("{stem}XZ");
                    let named = format!("{stem}PEBD@Z");
                    if (dll == "msvcr100.dll"
                        && matches!(name, "task_canceled" | "_Interruption_exception@details"))
                        || (dll != "msvcr100.dll" && name == "task_canceled@details")
                    {
                        assert!(crate::lookup(dll, &default_name).is_none());
                        assert!(crate::lookup(dll, &named).is_none());
                        continue;
                    }
                    let default: DefaultCtor = lookup(dll, &default_name);
                    let ctor: Ctor = lookup(dll, &named);
                    let mut bytes = [0xacu8; 26];
                    let this = bytes.as_mut_ptr().add(1).cast::<MsvcException>();
                    assert_eq!(default(this), this);
                    if name == "task_canceled@details" {
                        let (text, owned) = read_message(this);
                        assert!(owned && !text.is_null());
                        assert_eq!(CStr::from_ptr(text.cast()), c"");
                    } else {
                        assert_eq!(read_message(this), (ptr::null(), false));
                    }
                    assert_eq!(type_id(this.cast()), metadata.descriptor(0));
                    assert_eq!(
                        crate::com::com_call_slot_raw(this.cast(), 0, &[0]),
                        Some(this as u64)
                    );
                    let mut msg = *b"operation moved\0";
                    assert_eq!(ctor(this, msg.as_ptr()), this);
                    msg[0] = b'!';
                    assert_eq!(type_id(this.cast()), metadata.descriptor(0));
                    assert_eq!(ptr::addr_of!((*this).do_free).read_unaligned(), 1);
                    let copied =
                        crate::com::com_call_slot_raw(this.cast(), 1, &[]).unwrap() as *const u8;
                    assert_ne!(copied, msg.as_ptr());
                    assert_eq!(CStr::from_ptr(copied.cast()), c"operation moved");
                    assert_eq!(
                        crate::com::com_call_slot_raw(this.cast(), 0, &[0]),
                        Some(this as u64)
                    );
                    assert_eq!(read_message(this), (ptr::null(), false));
                    assert_eq!((bytes[0], bytes[25]), (0xac, 0xac));
                }
            }
        }
    }

    #[test]
    fn exported_class_constructors_and_virtual_slots_share_throw_metadata() {
        unsafe {
            type DefaultCtor = unsafe extern "win64" fn(*mut MsvcException) -> *mut MsvcException;
            type TypeId = unsafe extern "win64" fn(*mut u8) -> *const u8;
            for (dll, old, scope) in [
                ("msvcrt.dll", true, ""),
                ("msvcr80.dll", false, "@std"),
                ("msvcr120.dll", false, "@std"),
            ] {
                let type_id: TypeId = lookup(dll, "__RTtypeid");
                for (class, diagnostic, descriptor) in [
                    (
                        "bad_cast",
                        c"bad cast",
                        cxx::bad_cast_table(old).descriptor(0),
                    ),
                    (
                        "bad_typeid",
                        c"bad typeid",
                        cxx::bad_typeid_table(old).descriptor(0),
                    ),
                ] {
                    let ctor: DefaultCtor = lookup(dll, &format!("??_F{class}{scope}@@QEAAXXZ"));
                    let vt: *const *const () = lookup(dll, &format!("??_7{class}{scope}@@6B@"));
                    let mut bytes = [0xacu8; 26];
                    let this = bytes.as_mut_ptr().add(1).cast::<MsvcException>();
                    assert_eq!(ctor(this), this);
                    assert_eq!(ptr::addr_of!((*this).vtable).read_unaligned(), vt);
                    assert_eq!(ptr::addr_of!((*this).do_free).read_unaligned(), 1);
                    assert_eq!(type_id(this.cast()), descriptor);
                    let msg =
                        crate::com::com_call_slot_raw(this.cast(), 1, &[]).unwrap() as *const u8;
                    assert_eq!(CStr::from_ptr(msg.cast()), diagnostic);
                    assert_eq!(
                        crate::com::com_call_slot_raw(this.cast(), 0, &[0]),
                        Some(this as u64)
                    );
                    assert_eq!(read_message(this), (ptr::null(), false));
                    assert_eq!((bytes[0], bytes[25]), (0xac, 0xac));
                }
            }
        }
    }

    #[test]
    fn copy_ctor_shares_borrowed_strings_but_duplicates_owned_strings() {
        unsafe {
            let mut bytes = [0xe7u8; 50];
            let a = bytes.as_mut_ptr().add(1).cast::<MsvcException>();
            let b = a.add(1);
            let message = c"stable".as_ptr().cast::<u8>();
            let mut input = [0x99u8; 10];
            let source = input.as_mut_ptr().add(1).cast::<*const u8>();
            source.write_unaligned(message);
            exception_ctor_noalloc::<true>(a, source, 0);
            exception_copy_ctor::<true>(b, a);
            assert_eq!(read_message(a), (message, false));
            assert_eq!(read_message(b), (message, false));
            exception_dtor(a);
            exception_ctor::<true>(a, source);
            assert_eq!(exception_opequals(b, a), b);
            let (first, owned) = read_message(a);
            assert!(owned && first != message);
            let (second, owned) = read_message(b);
            assert!(owned && second != message && second != first);
            assert_eq!(exception_opequals(b, b), b);
            assert_eq!(read_message(b), (second, true));
            exception_dtor(a);
            assert_eq!(CStr::from_ptr(exception_what(b).cast()), c"stable");
            exception_dtor(b);
            assert_eq!(
                CStr::from_ptr(exception_what(b).cast()),
                c"Unknown exception"
            );
            assert_eq!((bytes[0], bytes[49]), (0xe7, 0xe7));
            assert_eq!((input[0], input[9]), (0x99, 0x99));
        }
    }

    #[test]
    fn private_exception_payload_helpers_preserve_the_derived_vtable() {
        type CopyText = unsafe extern "win64" fn(*mut MsvcException, *const u8);
        type Tidy = unsafe extern "win64" fn(*mut MsvcException);
        unsafe {
            for dll in ["msvcr100.dll", "msvcr110.dll", "msvcr120.dll"] {
                let copy: CopyText = lookup(dll, "?_Copy_str@exception@std@@AEAAXPEBD@Z");
                let tidy: Tidy = lookup(dll, "?_Tidy@exception@std@@AEAAXXZ");
                let mut data = [0xaau8; 26];
                let object = data.as_mut_ptr().add(1).cast::<MsvcException>();
                let vt = Class::BadCast.vtable(false);
                ptr::addr_of_mut!((*object).vtable).write_unaligned(vt);
                let original = c"detail".as_ptr().cast();
                copy(object, original);
                let (msg, owned) = read_message(object);
                assert!(owned && !msg.is_null() && msg != original);
                assert_eq!(CStr::from_ptr(msg.cast()), c"detail");
                tidy(object);
                assert_eq!(read_message(object), (ptr::null(), false));
                set_message(object, (original, 0));
                tidy(object);
                assert_eq!(read_message(object), (ptr::null(), false));
                assert_eq!(ptr::addr_of!((*object).vtable).read_unaligned(), vt);
                assert_eq!((data[0], data[25]), (0xaa, 0xaa));
            }
        }
    }

    #[test]
    fn vector_dtor_validates_count_prior_to_destroying_the_array() {
        unsafe {
            let block = heap::malloc(8 + 2 * std::mem::size_of::<MsvcException>()).cast::<usize>();
            assert!(!block.is_null());
            let items = block.add(1).cast::<MsvcException>();
            for i in 0..2 {
                bad_cast_default_ctor::<true>(items.add(i));
            }
            block.write_unaligned(usize::MAX);
            assert_eq!(
                crate::com::com_call_slot_raw(items.cast(), 0, &[2]),
                Some(0)
            );
            assert!(read_message(items).1 && read_message(items.add(1)).1);
            block.write_unaligned(2);
            assert_eq!(
                crate::com::com_call_slot_raw(items.cast(), 0, &[2]),
                Some(items as u64)
            );
        }
    }

    #[test]
    fn legacy_type_info_compares_after_the_marker_and_owns_its_name() {
        unsafe {
            let mut a = [0u8; 37];
            let mut b = [0u8; 37];
            let left = a.as_mut_ptr().add(1);
            let right = b.as_mut_ptr().add(1);
            let text = c".?AVtest1@@".to_bytes_with_nul();
            ptr::copy_nonoverlapping(text.as_ptr(), left.add(16), text.len());
            ptr::copy_nonoverlapping(text.as_ptr(), right.add(16), text.len());
            right.add(16).write(b'?');
            assert_eq!(type_info_eq(left, right), 1);
            assert_eq!(type_info_ne(left, right), 0);
            assert_eq!(vc_type_info_eq(left, right), 1);
            assert_eq!(type_info_before(left, right), 0);
            right.add(24).write(b'2');
            assert_eq!(vc_type_info_ne(left, right), 1);
            assert_eq!(type_info_before(left, right), 1);
            assert_eq!(vc_type_info_before(right, left), 0);
            assert_eq!(type_info_raw_name(left), left.add(16));
            let name = type_info_name(left);
            assert!(!name.is_null());
            assert_eq!(CStr::from_ptr(name.cast()), c"class test1");
            assert_eq!(type_info_name_internal_method(left, ptr::null_mut()), name);
            assert_eq!(left.add(8).cast::<*const u8>().read_unaligned(), name);
            type_info_dtor(left);
            assert!(left.add(8).cast::<*const u8>().read_unaligned().is_null());
            assert_eq!(CStr::from_ptr(left.add(16).cast()), c".?AVtest1@@");
        }
    }
}
