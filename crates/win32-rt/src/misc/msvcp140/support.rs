// Adapted from Wine 12.0-rc2 dlls/msvcp90/{details.c,misc.c,msvcp_main.c}.
// Copyright 2010 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Allocation callbacks, C++ synchronization objects and iterator proxies.

use super::{legacy::exceptions, locks, rtti};
use crate::sync::CriticalSection;
use crate::ucrt::runtime;
use crate::Ptr;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::Mutex;

// The old stream position origin is mutable beginning in VC8. The reference
// getter must refer to exactly the same storage as the respective data import.
pub(in crate::misc) static FPZ60: i64 = 0;
pub(in crate::misc) static FPZ80: AtomicI64 = AtomicI64::new(0);
pub(in crate::misc) static FPZ90: AtomicI64 = AtomicI64::new(0);

pub(in crate::misc) unsafe extern "win64" fn fpz<const V: u32>() -> *mut i64 {
    match V {
        80 => FPZ80.as_ptr(),
        90 => FPZ90.as_ptr(),
        _ => unreachable!("invalid file position version"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn winerror_message(
    error: u32,
    buffer: *mut u8,
    capacity: u32,
) -> u32 {
    use crate::kernel32::process::{FormatMessageA, SetLastError};
    if buffer.is_null() {
        SetLastError(87); // ERROR_INVALID_PARAMETER
        return 0;
    }
    const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x1000;
    const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0200;
    FormatMessageA(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        ptr::null(),
        error,
        0,
        buffer,
        capacity,
        ptr::null(),
    )
}

// There is a single sized CRT callback slot. std::set_new_handler accepts
// void (*)() and returns the previous C++ handler, not the sized wrapper.
// As in Wine, each C++ DLL owns its own callback. Inbox forwards to VC14.
// Microsoft <new> also specifies a synchronized, non-mutating getter.
static NEW_HANDLERS: Mutex<[usize; 6]> = Mutex::new([0; 6]);

const fn handler_index(version: u32) -> usize {
    match version {
        80 => 0,
        90 => 1,
        100 => 2,
        110 => 3,
        120 => 4,
        140 => 5,
        _ => panic!("unknown allocation handler ABI"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn get_new_handler<const V: u32>() -> usize {
    crate::thread::defer_lock(&NEW_HANDLERS)[handler_index(V)]
}

unsafe extern "win64" fn retry<const V: u32>(_size: usize) -> i32 {
    // Release the lock before entering guest code. A handler is allowed
    // to install its own successor or to remove itself from inside the call.
    let callback = get_new_handler::<V>();
    if callback == 0 {
        return 0;
    }
    crate::call_guest8(callback, 0, 0, 0, 0, 0, 0, 0, 0);
    1
}

pub(in crate::misc) unsafe extern "win64" fn set_new_handler<const V: u32>(new: usize) -> usize {
    let wrapper = if new == 0 {
        0
    } else {
        let addr = retry::<V> as *const () as usize;
        crate::register_native_va(addr as u64, addr);
        addr
    };
    let mut handlers = crate::thread::defer_lock(&NEW_HANDLERS);
    let old = std::mem::replace(&mut handlers[handler_index(V)], new);
    runtime::_set_new_handler(wrapper);
    old
}

pub(in crate::misc) unsafe extern "win64" fn reset_new_handler<const V: u32>(
    _unused: i32,
) -> usize {
    set_new_handler::<V>(0)
}

// VC8-10 std::_Mutex is a single pointer to an owned recursive critical
// section. The C++11 _Mtx_t form, introduced later, has another layout.
pub(in crate::misc) unsafe extern "win64" fn mutex_ctor<const V: u32>(
    this: *mut *mut CriticalSection,
) -> *mut *mut CriticalSection {
    if !this.is_null() {
        locks::threads_new(this);
        if this.read_unaligned().is_null() {
            exceptions::throw_bad_alloc(V);
        }
    }
    this
}

// The _Uninitialized overload defers allocation to _Mutex::_Mutex_init.
// It leaves the destination intact, including in an existing global object.
pub(in crate::misc) unsafe extern "win64" fn mutex_uninitialized(
    this: *mut *mut CriticalSection,
    _tag: i32,
) -> *mut *mut CriticalSection {
    this
}

// _Rng_abort and the VC11/12 _Thrd_abort report to stderr before
// terminating through the CRT matching the calling library.
pub(in crate::misc) unsafe extern "win64" fn diagnostic_abort<const V: u32>(msg: *const u8) -> ! {
    use crate::msvcrt::startup;
    use crate::ucrt::stdio::{__acrt_iob_func, fputc, fputs};
    if !msg.is_null() {
        fputs(msg, __acrt_iob_func(2));
        fputc(10, __acrt_iob_func(2));
    }
    match V {
        80 => startup::vc80::abort(),
        90 => startup::vc90::abort(),
        100 => startup::vc100::abort(),
        110 => startup::vc110::abort(),
        120 => startup::vc120::abort(),
        _ => runtime::abort_from(diagnostic_abort::<V> as *const ()),
    }
}

pub(in crate::misc) unsafe extern "win64" fn mutex_init<const V: u32>(
    this: *mut *mut CriticalSection,
) {
    mutex_ctor::<V>(this);
}

pub(in crate::misc) unsafe extern "win64" fn mutex_dtor(this: *mut *mut CriticalSection) {
    if !this.is_null() {
        locks::threads_delete(this.read_unaligned());
    }
}

pub(in crate::misc) unsafe extern "win64" fn mutex_lock(this: *mut *mut CriticalSection) {
    if !this.is_null() {
        locks::threads_lock(this.read_unaligned());
    }
}

pub(in crate::misc) unsafe extern "win64" fn mutex_unlock(this: *mut *mut CriticalSection) {
    if !this.is_null() {
        locks::threads_unlock(this.read_unaligned());
    }
}

#[repr(C)]
pub(in crate::misc) struct Container {
    proxy: *mut Proxy,
}

#[repr(C)]
struct Proxy {
    owner: *mut Container,
    head: *mut c_void,
}

pub(in crate::misc) unsafe extern "win64" fn container_ctor(
    this: *mut Container,
) -> *mut Container {
    if !this.is_null() {
        ptr::addr_of_mut!((*this).proxy).write_unaligned(ptr::null_mut());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn container_copy(
    this: *mut Container,
    _that: *const Container,
) -> *mut Container {
    container_ctor(this)
}

pub(in crate::misc) unsafe extern "win64" fn first(this: *const Container) -> *mut *mut c_void {
    if this.is_null() {
        return ptr::null_mut();
    }
    let proxy = ptr::addr_of!((*this).proxy).read_unaligned();
    if proxy.is_null() {
        ptr::null_mut()
    } else {
        ptr::addr_of_mut!((*proxy).head)
    }
}

pub(in crate::misc) unsafe extern "win64" fn swap(this: *mut Container, other: *mut Container) {
    if this.is_null() || other.is_null() || this == other {
        return;
    }
    let left = ptr::addr_of_mut!((*this).proxy);
    let right = ptr::addr_of_mut!((*other).proxy);
    let (a, b) = (left.read_unaligned(), right.read_unaligned());
    left.write_unaligned(b);
    right.write_unaligned(a);
    if !a.is_null() {
        ptr::addr_of_mut!((*a).owner).write_unaligned(other);
    }
    if !b.is_null() {
        ptr::addr_of_mut!((*b).owner).write_unaligned(this);
    }
}

// Release MSVCP DLLs have no checked-iterator list maintenance. Wine
// dlls/msvcp100/tests/misc.c:test__Container_base12 verifies that orphan
// and destruction leave the proxy, owner, head and iterator nodes intact.
// _Container_base0 has no fields, including no proxy to exchange.
pub(in crate::misc) unsafe extern "win64" fn preserve_proxy(_this: *mut c_void) {}

pub(in crate::misc) unsafe extern "win64" fn swap_empty(_this: *mut c_void, _other: *mut c_void) {}

pub(in crate::misc) unsafe extern "win64" fn assign(
    this: *mut c_void,
    _other: *const c_void,
) -> *mut c_void {
    this
}

#[repr(C)]
pub(in crate::misc) struct RuntimeObject {
    vtable: *const Ptr,
    id: i32,
}

static OBJECT_TABLE: rtti::Table<1, 1> = rtti::Table::new(
    &raw const OBJECT_TABLE,
    [b".?AV_Runtime_object@details@Concurrency@@"],
    [Ptr(runtime_id as *const ())],
);

unsafe extern "win64" fn runtime_id(this: *const RuntimeObject) -> i32 {
    ptr::addr_of!((*this).id).read_unaligned()
}

const fn runtime_index(version: u32) -> usize {
    match version {
        100 => 0,
        110 => 1,
        120 => 2,
        _ => panic!("invalid Concurrency DLL"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn runtime_ctor_id(
    this: *mut RuntimeObject,
    id: i32,
) -> *mut RuntimeObject {
    if !this.is_null() {
        rtti::register_slots(&OBJECT_TABLE.slots);
        ptr::addr_of_mut!((*this).vtable).write_unaligned(OBJECT_TABLE.slots.as_ptr());
        ptr::addr_of_mut!((*this).id).write_unaligned(id);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn runtime_ctor<const V: u32>(
    this: *mut RuntimeObject,
) -> *mut RuntimeObject {
    static IDS: [AtomicI32; 3] = [const { AtomicI32::new(0) }; 3];
    runtime_ctor_id(this, IDS[runtime_index(V)].fetch_add(2, Ordering::Relaxed))
}

pub(in crate::misc) unsafe extern "win64" fn next_async_id<const V: u32>() -> u32 {
    static IDS: [AtomicU32; 3] = [const { AtomicU32::new(1) }; 3];
    IDS[runtime_index(V)].fetch_add(1, Ordering::SeqCst)
}

pub(in crate::misc) unsafe extern "win64" fn canceling() -> u8 {
    crate::msvcrt::tasks::current_canceling()
}

// In VC8/9 the stdext exception path reports what() and aborts. The
// virtual call is to the second slot, even for a guest-derived class.
pub(in crate::misc) unsafe extern "win64" fn debug_message<const V: u32>(
    prefix: *const u8,
    detail: *const u8,
) -> ! {
    use crate::ucrt::stdio::{__acrt_iob_func, fflush, fputs};
    fflush(ptr::null_mut());
    if !prefix.is_null() {
        fputs(prefix, __acrt_iob_func(2));
    }
    diagnostic_abort::<V>(if detail.is_null() {
        b"unknown\0".as_ptr()
    } else {
        detail
    })
}

pub(in crate::misc) unsafe extern "win64" fn throw_stdext<const V: u32>(
    object: *const *const usize,
) -> ! {
    let mut detail = ptr::null();
    if !object.is_null() {
        let table = object.read_unaligned();
        if !table.is_null() {
            let what = table.add(1).read_unaligned();
            if what != 0 {
                detail = crate::call_guest8(what, object as u64, 0, 0, 0, 0, 0, 0, 0) as *const u8;
            }
        }
    }
    debug_message::<V>(b"exception: \0".as_ptr(), detail)
}

// On NT the legacy _Xfsopen helper passes the two wide strings and
// sharing mode directly to the matching legacy CRT open operation.
pub(in crate::misc) unsafe extern "win64" fn xfsopen(
    name: *const u16,
    mode: *const u16,
    share: i32,
) -> *mut crate::ucrt::stdio::FILE {
    crate::ucrt::stdio::wfsopen_impl(
        name,
        mode,
        share,
        crate::msvcrt::compat::msvcr120_invalid_parameter,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::transmute;

    fn addr(dll: &str, name: &str) -> *const () {
        crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"))
    }

    #[test]
    fn mutable_position_references_match_data_and_remain_private_to_their_dll() {
        unsafe {
            let vc6 = addr("msvcp60.dll", "?_Fpz@std@@3_JB").cast::<i64>();
            assert_eq!(vc6.read_unaligned(), 0);
            let mut previous = vc6;
            for dll in ["msvcp80.dll", "msvcp90.dll"] {
                let slot = addr(dll, "?_Fpz@std@@3_JA").cast::<i64>();
                let get: unsafe extern "win64" fn() -> *mut i64 =
                    transmute(addr(dll, "?_Fpz_func@std@@YAAEA_JXZ"));
                assert_ne!(slot, previous);
                assert_eq!(slot, get());
                let initial = get().read_unaligned();
                get().write_unaligned(0x1_0000_0002);
                let observed = slot.read_unaligned();
                get().write_unaligned(initial);
                assert_eq!(observed, 0x1_0000_0002);
                previous = slot;
            }
        }
    }

    #[test]
    fn format_message_returns_exact_length_or_reports_why_nothing_was_written() {
        use crate::kernel32::process::{GetLastError, SetLastError};
        unsafe {
            let saved = GetLastError();
            for dll in ["msvcp140.dll", "msvcp_win.dll"] {
                let message: unsafe extern "win64" fn(u32, *mut u8, u32) -> u32 =
                    transmute(addr(dll, "?_Winerror_message@std@@YAKKPEADK@Z"));
                let mut bytes = [0xcdu8; 48];
                let out = bytes.as_mut_ptr().add(1);
                let text = b"Access is denied.\r\n\0";
                let n = text.len() as u32;
                assert_eq!(message(5, out, n - 1), 0);
                assert_eq!(GetLastError(), 122);
                assert_eq!(message(0xfefe_dcba, out, n), 0);
                assert_eq!(GetLastError(), 317);
                assert_eq!(message(5, ptr::null_mut(), n), 0);
                assert_eq!(GetLastError(), 87);
                assert_eq!(bytes, [0xcd; 48]);
                assert_eq!(message(5, out, n), n - 1);
                assert_eq!(&bytes[1..=text.len()], text);
                assert_eq!((bytes[0], bytes[text.len() + 1]), (0xcd, 0xcd));
            }
            SetLastError(saved);
        }
    }

    #[test]
    fn standard_handler_can_uninstall_itself_consistently_with_the_sized_crt_slot() {
        static CALLS: AtomicI32 = AtomicI32::new(0);
        unsafe extern "win64" fn remove() {
            CALLS.fetch_add(1, Ordering::Relaxed);
            set_new_handler::<140>(0);
        }
        unsafe {
            type Set = unsafe extern "win64" fn(usize) -> usize;
            type Get = unsafe extern "win64" fn() -> usize;
            type Reset = unsafe extern "win64" fn(i32) -> usize;
            let previous = runtime::_query_new_handler();
            let handler = remove as *const () as usize;
            for version in [80, 90, 100, 110, 120, 140] {
                let dll = format!("msvcp{version}.dll");
                let set: Set = transmute(addr(&dll, "?set_new_handler@std@@YAP6AXXZP6AXXZ@Z"));
                let old = set(handler);
                assert_ne!(runtime::_query_new_handler(), 0);
                assert_ne!(runtime::_query_new_handler(), handler);
                if version <= 100 {
                    let reset: Reset = transmute(addr(&dll, "?set_new_handler@std@@YAP6AXXZH@Z"));
                    assert_eq!(reset(0), handler);
                } else {
                    let d = if version == 140 {
                        "msvcp_win.dll"
                    } else {
                        &dll
                    };
                    let get: Get = transmute(addr(d, "?get_new_handler@std@@YAP6AXXZXZ"));
                    assert_eq!(get(), handler);
                    if version == 140 {
                        CALLS.store(0, Ordering::Relaxed);
                        assert_eq!(runtime::_callnewh(11), 1);
                        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
                    } else {
                        assert_eq!(set(0), handler);
                    }
                    assert_eq!(get(), 0);
                }
                assert_eq!(runtime::_query_new_handler(), 0);
                assert_eq!(runtime::_callnewh(11), 0);
                assert_eq!(set(old), 0);
            }
            runtime::_set_new_handler(previous);
        }
    }

    #[test]
    fn mutex_members_and_static_helpers_share_the_same_recursive_section() {
        type Cell = *mut *mut CriticalSection;
        type Method = unsafe extern "win64" fn(Cell);
        unsafe {
            for v in [80, 90, 100] {
                let dll = format!("msvcp{v}.dll");
                let resolve = |n: &str| addr(&dll, n);
                let ctor: unsafe extern "win64" fn(Cell) -> Cell =
                    transmute(resolve("??0_Mutex@std@@QEAA@XZ"));
                let dtor: Method = transmute(resolve("??1_Mutex@std@@QEAA@XZ"));
                let make: Method = transmute(resolve("?_Mutex_ctor@_Mutex@std@@CAXPEAV12@@Z"));
                let drop: Method = transmute(resolve("?_Mutex_dtor@_Mutex@std@@CAXPEAV12@@Z"));
                let enter: Method = transmute(resolve("?_Lock@_Mutex@std@@QEAAXXZ"));
                let lock: Method = transmute(resolve("?_Mutex_Lock@_Mutex@std@@CAXPEAV12@@Z"));
                let unlock: Method = transmute(resolve("?_Mutex_Unlock@_Mutex@std@@CAXPEAV12@@Z"));
                let leave: Method = transmute(resolve("?_Unlock@_Mutex@std@@QEAAXXZ"));
                let mut bytes = [0xeeu8; 10];
                let cell = bytes.as_mut_ptr().add(1).cast::<*mut CriticalSection>();
                assert_eq!(ctor(cell), cell);
                let cs = cell.read_unaligned();
                assert!(!cs.is_null());
                enter(cell);
                lock(cell);
                leave(cell);
                let tid = crate::teb::thread_id() as usize;
                assert!(crate::sync::is_cs_locked_by_thread(cs, tid));
                unlock(cell);
                assert!(!crate::sync::is_cs_locked_by_thread(cs, tid));
                dtor(cell);
                make(cell);
                assert!(!cell.read_unaligned().is_null());
                drop(cell);
                assert_eq!((bytes[0], bytes[9]), (0xee, 0xee));
            }
        }
    }

    #[test]
    fn proxy_swap_repairs_both_owners_but_preserves_the_iterator_heads() {
        unsafe {
            for v in [100, 110, 120] {
                let dll = format!("msvcp{v}.dll");
                let resolve = |n: &str| addr(&dll, n);
                let init: unsafe extern "win64" fn(*mut Container) -> *mut Container =
                    transmute(resolve("??0_Container_base12@std@@QEAA@XZ"));
                let copy: unsafe extern "win64" fn(
                    *mut Container,
                    *const Container,
                ) -> *mut Container =
                    transmute(resolve("??0_Container_base12@std@@QEAA@AEBU01@@Z"));
                let first: unsafe extern "win64" fn(*const Container) -> *mut *mut c_void =
                    transmute(resolve(
                        "?_Getpfirst@_Container_base12@std@@QEBAPEAPEAU_Iterator_base12@2@XZ",
                    ));
                let exchange: unsafe extern "win64" fn(*mut Container, *mut Container) =
                    transmute(resolve("?_Swap_all@_Container_base12@std@@QEAAXAEAU12@@Z"));
                let mut a = [0xabu8; 10];
                let mut b = [0xcdu8; 10];
                let left = a.as_mut_ptr().add(1).cast::<Container>();
                let right = b.as_mut_ptr().add(1).cast::<Container>();
                let mut p = [0xa5u8; 18];
                let mut q = [0x5au8; 18];
                let pa = p.as_mut_ptr().add(1).cast::<Proxy>();
                let pb = q.as_mut_ptr().add(1).cast::<Proxy>();
                assert_eq!(init(left), left);
                assert!(first(left).is_null());
                pa.write_unaligned(Proxy {
                    owner: left,
                    head: left.cast(),
                });
                pb.write_unaligned(Proxy {
                    owner: right,
                    head: right.cast(),
                });
                left.write_unaligned(Container { proxy: pa });
                assert_eq!(copy(right, left), right);
                assert!(first(right).is_null());
                let head = first(left);
                assert_eq!(head, p.as_mut_ptr().add(9).cast());
                assert_eq!(head.read_unaligned(), left.cast());
                exchange(left, right);
                assert_eq!(pa.read_unaligned().owner, right);
                assert!(first(left).is_null());
                left.write_unaligned(Container { proxy: pb });
                exchange(left, right);
                exchange(left, left);
                assert_eq!(pa.read_unaligned().owner, left);
                assert_eq!(pb.read_unaligned().owner, right);
                assert_eq!(first(right).read_unaligned(), right.cast());
                for name in [
                    "?_Orphan_all@_Container_base12@std@@QEAAXXZ",
                    "??1_Container_base12@std@@QEAA@XZ",
                ] {
                    let method: unsafe extern "win64" fn(*mut c_void) = transmute(resolve(name));
                    method(left.cast());
                    assert_eq!(first(left), head);
                    assert_eq!(pa.read_unaligned().owner, left);
                    assert_eq!(head.read_unaligned(), left.cast());
                }
                assert_eq!((a[0], a[9], b[0], b[9]), (0xab, 0xab, 0xcd, 0xcd));
                assert_eq!((p[0], p[17], q[0], q[17]), (0xa5, 0xa5, 0x5a, 0x5a));
            }
        }
    }

    #[test]
    fn runtime_identity_uses_even_ids_and_independent_async_numbers() {
        unsafe {
            for v in [100, 110, 120] {
                let dll = format!("msvcp{v}.dll");
                let ctor: unsafe extern "win64" fn(*mut RuntimeObject) -> *mut RuntimeObject =
                    transmute(addr(
                        &dll,
                        "??0_Runtime_object@details@Concurrency@@QEAA@XZ",
                    ));
                let id_ctor: unsafe extern "win64" fn(
                    *mut RuntimeObject,
                    i32,
                ) -> *mut RuntimeObject = transmute(addr(
                    &dll,
                    "??0_Runtime_object@details@Concurrency@@QEAA@H@Z",
                ));
                let mut bytes = [0x99u8; 18];
                let object = bytes.as_mut_ptr().add(1).cast::<RuntimeObject>();
                assert_eq!(id_ctor(object, -42), object);
                let table = object.cast::<*const Ptr>().read_unaligned();
                let get: unsafe extern "win64" fn(*const RuntimeObject) -> i32 =
                    transmute(table.read_unaligned().0);
                assert_eq!(get(object), -42);
                assert_eq!(ctor(object), object);
                let old = get(object);
                assert_eq!(old & 1, 0);
                assert_eq!(ctor(object), object);
                assert_eq!(get(object), old.wrapping_add(2));
                assert_eq!((bytes[0], bytes[17]), (0x99, 0x99));
                let slots: unsafe extern "win64" fn() -> usize = transmute(addr(
                    &dll,
                    "?_GetCombinableSize@details@Concurrency@@YA_KXZ",
                ));
                assert!([11, 19, 37, 67, 73, 151, 281].contains(&slots()));
                let cancel: unsafe extern "win64" fn() -> u8 = transmute(addr(
                    &dll,
                    "?is_current_task_group_canceling@Concurrency@@YA_NXZ",
                ));
                assert_eq!(cancel(), crate::msvcrt::tasks::current_canceling());
                if v > 100 {
                    let name = if v == 110 {
                        "?_GetNextAsyncId@details@Concurrency@@YAIXZ"
                    } else {
                        "?GetNextAsyncId@platform@details@Concurrency@@YAIXZ"
                    };
                    let next: unsafe extern "win64" fn() -> u32 = transmute(addr(&dll, name));
                    let n = next();
                    assert_eq!(next(), n.wrapping_add(1));
                    let table =
                        addr(&dll, "?_Byte_reverse_table@details@Concurrency@@3QBEB").cast::<u8>();
                    for n in 0..=u8::MAX {
                        assert_eq!(table.add(n as usize).read(), n.reverse_bits());
                    }
                }
            }
        }
    }
}
