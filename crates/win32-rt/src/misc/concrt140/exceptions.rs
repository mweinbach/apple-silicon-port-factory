//! ConcRT exception object construction. Based on Wine 12.0-rc2
//! dlls/msvcrt/{concurrency.c,cppexcept.h}, Copyright 2017 Piotr Caban,
//! LGPL-2.1-or-later. MSVC 14.16 include/concrt.h lines 1171–1807 declare
//! the public base classes and both constructor overloads. The worker
//! creation error inherits the HRESULT from the allocation error.

use crate::misc::msvcp140::rtti::{deleting_dtor, Table};
use crate::misc::vcruntime140::{__std_exception_copy, __std_exception_destroy, StdExceptionData};
use crate::ucrt::cxx::{concurrency_table, ConcurrencyFailure};
use crate::Ptr;
use std::ffi::c_char;
use std::ptr::{addr_of, addr_of_mut, null};

#[repr(C)]
pub(super) struct BasicException {
    vtable: *const Ptr,
    data: StdExceptionData,
}

#[repr(C)]
pub(super) struct ConcrtException {
    base: BasicException,
    hr: i32,
}

const _: () = {
    assert!(size_of::<BasicException>() == 24);
    assert!(size_of::<ConcrtException>() == 32);
    assert!(std::mem::offset_of!(ConcrtException, hr) == 24);
};

unsafe extern "win64" fn plain_dtor(this: *mut BasicException, flags: u32) -> *mut BasicException {
    deleting_dtor(this, flags, |object| {
        __std_exception_destroy(addr_of_mut!((*object).data));
    })
}

pub(super) unsafe extern "win64" fn concrt_exc_dtor(
    this: *mut ConcrtException,
    flags: u32,
) -> *mut ConcrtException {
    deleting_dtor(this, flags, |object| {
        __std_exception_destroy(addr_of_mut!((*object).base.data));
    })
}

pub(super) unsafe extern "win64" fn concrt_exc_what(this: *const ConcrtException) -> *const c_char {
    let base = this.cast::<BasicException>();
    if !base.is_null() {
        let message = addr_of!((*base).data.what).read_unaligned();
        if !message.is_null() {
            return message;
        }
    }
    c"Unknown exception".as_ptr()
}

pub(super) trait Class {
    fn table() -> &'static Table<2, 2>;
}

// Constructors and exception throws must agree on both type identity and
// destructor. Use the UCRT's registered table for the classes it throws.
macro_rules! class {
    ($ty:ident) => {
        pub(super) struct $ty;
        impl Class for $ty {
            fn table() -> &'static Table<2, 2> {
                concurrency_table(ConcurrencyFailure::$ty)
            }
        }
    };
    ($ty:ident, $name:literal) => {
        pub(super) struct $ty;
        impl Class for $ty {
            fn table() -> &'static Table<2, 2> {
                static TABLE: Table<2, 2> = Table::new(
                    &raw const TABLE,
                    [$name, b".?AVexception@std@@"],
                    [
                        Ptr(plain_dtor as *const ()),
                        Ptr(concrt_exc_what as *const ()),
                    ],
                );
                &TABLE
            }
        }
    };
}

class!(ImproperLock);
class!(InvalidMultipleScheduling);
class!(InvalidSchedulerPolicyKey);
class!(InvalidSchedulerPolicyThreadSpecification);
class!(InvalidSchedulerPolicyValue);
class!(MissingWait);
class!(BadTarget, b".?AVbad_target@Concurrency@@");
class!(ContextSelfUnblock);
class!(
    ContextUnblockUnbalanced,
    b".?AVcontext_unblock_unbalanced@Concurrency@@"
);
class!(DefaultSchedulerExists);
class!(ImproperSchedulerAttach);
class!(ImproperSchedulerDetach);
class!(
    ImproperSchedulerReference,
    b".?AVimproper_scheduler_reference@Concurrency@@"
);
class!(InvalidLinkTarget, b".?AVinvalid_link_target@Concurrency@@");
class!(InvalidOversubscribeOperation);
class!(MessageNotFound, b".?AVmessage_not_found@Concurrency@@");
class!(
    NestedSchedulerMissingDetach,
    b".?AVnested_scheduler_missing_detach@Concurrency@@"
);
class!(OperationTimedOut);
class!(
    SchedulerNotAttached,
    b".?AVscheduler_not_attached@Concurrency@@"
);
class!(UnsupportedOs, b".?AVunsupported_os@Concurrency@@");

unsafe fn construct(this: *mut BasicException, slots: &'static [Ptr; 2], message: *const c_char) {
    if this.is_null() {
        return;
    }
    crate::com::register_static_ptr_slice(slots);
    addr_of_mut!((*this).vtable).write_unaligned(slots.as_ptr());
    let source = StdExceptionData {
        what: message,
        do_free: u8::from(!message.is_null()),
    };
    // VC12 declares an int where VC14 has a bool. Clear the upper three
    // bytes before the VCRT writes its low byte so both consumers agree.
    addr_of_mut!((*this).data.do_free)
        .cast::<u32>()
        .write_unaligned(0);
    __std_exception_copy(&source, addr_of_mut!((*this).data));
}

pub(super) unsafe extern "win64" fn default_ctor<K: Class>(
    this: *mut BasicException,
) -> *mut BasicException {
    message_ctor::<K>(this, null())
}

pub(super) unsafe extern "win64" fn message_ctor<K: Class>(
    this: *mut BasicException,
    message: *const c_char,
) -> *mut BasicException {
    construct(this, &K::table().slots, message);
    this
}

const RESOURCE_SLOTS: [Ptr; 2] = [
    Ptr(concrt_exc_dtor as *const ()),
    Ptr(concrt_exc_what as *const ()),
];

static ALLOCATION_TABLE: Table<2, 2> = Table::new(
    &raw const ALLOCATION_TABLE,
    [
        b".?AVscheduler_resource_allocation_error@Concurrency@@",
        b".?AVexception@std@@",
    ],
    RESOURCE_SLOTS,
);

static CREATION_TABLE: Table<2, 3> = Table::new(
    &raw const CREATION_TABLE,
    [
        b".?AVscheduler_worker_creation_error@Concurrency@@",
        b".?AVscheduler_resource_allocation_error@Concurrency@@",
        b".?AVexception@std@@",
    ],
    RESOURCE_SLOTS,
);

unsafe fn resource_ctor(
    this: *mut ConcrtException,
    slots: &'static [Ptr; 2],
    message: *const c_char,
    hr: i32,
) -> *mut ConcrtException {
    if !this.is_null() {
        construct(this.cast(), slots, message);
        addr_of_mut!((*this).hr).write_unaligned(hr);
    }
    this
}

pub(super) unsafe extern "win64" fn sched_alloc_err_ctor(
    this: *mut ConcrtException,
    hr: i32,
) -> *mut ConcrtException {
    resource_ctor(this, &ALLOCATION_TABLE.slots, null(), hr)
}

pub(super) unsafe extern "win64" fn sched_alloc_err_ctor_name(
    this: *mut ConcrtException,
    message: *const c_char,
    hr: i32,
) -> *mut ConcrtException {
    resource_ctor(this, &ALLOCATION_TABLE.slots, message, hr)
}

pub(super) unsafe extern "win64" fn worker_error_ctor(
    this: *mut ConcrtException,
    hr: i32,
) -> *mut ConcrtException {
    resource_ctor(this, &CREATION_TABLE.slots, null(), hr)
}

pub(super) unsafe extern "win64" fn worker_error_ctor_name(
    this: *mut ConcrtException,
    message: *const c_char,
    hr: i32,
) -> *mut ConcrtException {
    resource_ctor(this, &CREATION_TABLE.slots, message, hr)
}

pub(super) unsafe extern "win64" fn sched_alloc_err_get_code(this: *const ConcrtException) -> i32 {
    if this.is_null() {
        0
    } else {
        addr_of!((*this).hr).read_unaligned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::vcruntime140::{__RTDynamicCast, __RTtypeid};
    use std::ffi::CStr;

    fn entry(name: &str, signature: &str) -> *const () {
        let symbol = format!("??0{name}@Concurrency@@QEAA@{signature}");
        crate::lookup("concrt140.dll", &symbol).unwrap_or_else(|| panic!("missing {symbol}"))
    }

    unsafe fn inspect(
        object: *mut BasicException,
        name: &str,
        text: &CStr,
        original: *const c_char,
    ) -> *const Ptr {
        let table = addr_of!((*object).vtable).read_unaligned();
        let what: unsafe extern "win64" fn(*const BasicException) -> *const c_char =
            std::mem::transmute(table.add(1).read_unaligned().0);
        let message = what(object);
        assert_eq!(CStr::from_ptr(message), text);
        assert_ne!(message, original);
        assert_eq!(
            addr_of!((*object).data.do_free)
                .cast::<u32>()
                .read_unaligned(),
            u32::from(!original.is_null())
        );
        let descriptor = __RTtypeid(object.cast());
        assert_eq!(
            CStr::from_ptr(descriptor.add(16).cast()).to_bytes(),
            format!(".?AV{name}@Concurrency@@").as_bytes()
        );
        assert_eq!(
            __RTDynamicCast(
                object.cast(),
                0,
                descriptor,
                ALLOCATION_TABLE.descriptor(1),
                0
            ),
            object.cast()
        );
        table
    }

    unsafe fn destroy(object: *mut BasicException) {
        let table = addr_of!((*object).vtable).read_unaligned();
        let delete: unsafe extern "win64" fn(*mut BasicException, u32) -> *mut BasicException =
            std::mem::transmute(table.read_unaligned().0);
        assert_eq!(delete(object, 0), object);
        assert!(addr_of!((*object).data.what).read_unaligned().is_null());
        assert_eq!(addr_of!((*object).data.do_free).read_unaligned(), 0);
    }

    #[test]
    fn exception_constructors_publish_specific_rtti_and_copy_messages() {
        for name in [
            "bad_target",
            "context_self_unblock",
            "context_unblock_unbalanced",
            "default_scheduler_exists",
            "improper_lock",
            "improper_scheduler_attach",
            "improper_scheduler_detach",
            "improper_scheduler_reference",
            "invalid_link_target",
            "invalid_multiple_scheduling",
            "invalid_oversubscribe_operation",
            "invalid_scheduler_policy_key",
            "invalid_scheduler_policy_thread_specification",
            "invalid_scheduler_policy_value",
            "message_not_found",
            "missing_wait",
            "nested_scheduler_missing_detach",
            "operation_timed_out",
            "scheduler_not_attached",
            "unsupported_os",
        ] {
            unsafe {
                let default: unsafe extern "win64" fn(*mut BasicException) -> *mut BasicException =
                    std::mem::transmute(entry(name, "XZ"));
                let named: unsafe extern "win64" fn(
                    *mut BasicException,
                    *const c_char,
                ) -> *mut BasicException = std::mem::transmute(entry(name, "PEBD@Z"));
                let mut storage = [0xadu8; 26];
                let obj = storage.as_mut_ptr().add(1).cast::<BasicException>();
                assert_eq!(default(obj), obj);
                let table = inspect(obj, name, c"Unknown exception", null());
                destroy(obj);
                let mut input = *b"mutable text\0";
                let source = input.as_mut_ptr().cast::<c_char>();
                assert_eq!(named(obj, source), obj);
                input.fill(0);
                assert_eq!(inspect(obj, name, c"mutable text", source), table);
                assert!(__RTDynamicCast(
                    obj.cast(),
                    0,
                    __RTtypeid(obj.cast()),
                    ALLOCATION_TABLE.descriptor(0),
                    0
                )
                .is_null());
                destroy(obj);
                assert_eq!((storage[0], storage[25]), (0xad, 0xad));
            }
        }
    }

    #[test]
    fn worker_error_inherits_the_allocation_error_code() {
        unsafe {
            let get: unsafe extern "win64" fn(*const ConcrtException) -> i32 = std::mem::transmute(
                crate::lookup(
                    "concrt140.dll",
                    "?get_error_code@scheduler_resource_allocation_error@Concurrency@@QEBAJXZ",
                )
                .unwrap(),
            );
            for name in [
                "scheduler_resource_allocation_error",
                "scheduler_worker_creation_error",
            ] {
                let default: unsafe extern "win64" fn(
                    *mut ConcrtException,
                    i32,
                ) -> *mut ConcrtException = std::mem::transmute(entry(name, "J@Z"));
                let named: unsafe extern "win64" fn(
                    *mut ConcrtException,
                    *const c_char,
                    i32,
                ) -> *mut ConcrtException = std::mem::transmute(entry(name, "PEBDJ@Z"));
                let mut storage = [0x42u8; 34];
                let obj = storage.as_mut_ptr().add(1).cast::<ConcrtException>();
                let failure = 0x8007_000eu32 as i32;
                assert_eq!(default(obj, failure), obj);
                assert_eq!(get(obj), failure);
                inspect(obj.cast(), name, c"Unknown exception", null());
                destroy(obj.cast());
                let message = c"thread creation";
                assert_eq!(named(obj, message.as_ptr(), -123), obj);
                assert_eq!(get(obj), -123);
                inspect(obj.cast(), name, message, message.as_ptr());
                assert_eq!(
                    __RTDynamicCast(
                        obj.cast(),
                        0,
                        __RTtypeid(obj.cast()),
                        ALLOCATION_TABLE.descriptor(0),
                        0
                    ),
                    obj.cast()
                );
                destroy(obj.cast());
                assert_eq!((storage[0], storage[33]), (0x42, 0x42));
            }
        }
    }
}
