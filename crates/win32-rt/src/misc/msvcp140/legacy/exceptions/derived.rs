// Pre-UCRT exception classes used by the TR1 helpers, stdext threads and
// _Xoverflow_error. The VC9 regex_error has an embedded string in its
// runtime_error base. VC10 moves the error code to offset 24. The TR1
// bad_function_call and bad_weak_ptr classes have no runtime_error base.
// Layouts, catchable chains and messages follow the x64 DLLs' ThrowInfo.

use super::*;

const REGEX: u8 = 0;
const OVERFLOW: u8 = 1;
const LOCK: u8 = 2;
const RESOURCE: u8 = 3;

const fn size(version: u32, kind: u8) -> usize {
    base::runtime_error_size(version) + if kind == REGEX { 8 } else { 0 }
}

unsafe extern "win64" fn delete_runtime<const V: u32, const N: usize>(
    obj: *mut c_void,
    flags: u32,
) -> *mut c_void {
    crt::rtti::deleting_dtor(obj.cast::<[u8; N]>(), flags, |p| {
        base::runtime_error_dtor::<V>(p.cast())
    })
    .cast()
}

macro_rules! runtime_classes {
    ($(($name:ident, $v:literal, $kind:ident, $ty:literal)),+ $(,)?) => {
        $(static $name: Class<3> = Class::new(
            &raw const $name,
            [$ty, b".?AVruntime_error@std@@", EXCEPTION],
            [
                Ptr(delete_runtime::<$v, {size($v, $kind)}> as *const ()),
                Ptr(base::runtime_error_what::<$v> as *const ()),
            ],
        );)+

        fn class(version: u32, kind: u8) -> &'static Class<3> {
            match (version, kind) {
                $(($v, $kind) => &$name,)+
                _ => unreachable!("invalid runtime_error class"),
            }
        }
    };
}

runtime_classes!(
    (REGEX90, 90, REGEX, b".?AVregex_error@tr1@std@@"),
    (REGEX100, 100, REGEX, b".?AVregex_error@tr1@std@@"),
    (OVERFLOW100, 100, OVERFLOW, b".?AVoverflow_error@std@@"),
    (OVERFLOW110, 110, OVERFLOW, b".?AVoverflow_error@std@@"),
    (OVERFLOW120, 120, OVERFLOW, b".?AVoverflow_error@std@@"),
    (LOCK110, 110, LOCK, b".?AVlock_error@threads@stdext@@"),
    (LOCK120, 120, LOCK, b".?AVlock_error@threads@stdext@@"),
    (
        RESOURCE110,
        110,
        RESOURCE,
        b".?AVthread_resource_error@threads@stdext@@"
    ),
    (
        RESOURCE120,
        120,
        RESOURCE,
        b".?AVthread_resource_error@threads@stdext@@"
    ),
);

unsafe fn set_derived<const V: u32, const K: u8>(obj: *mut c_void, code: i32) {
    obj.cast::<*const Ptr>()
        .write_unaligned(class(V, K).table.slots.as_ptr());
    if K == REGEX {
        obj.cast::<u8>()
            .add(base::runtime_error_size(V))
            .cast::<i32>()
            .write_unaligned(code);
    }
}

unsafe extern "win64" fn copy_runtime<const V: u32, const K: u8>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    let obj = base::runtime_error_copy_ctor::<V>(dst, src);
    if !obj.is_null() {
        let code = if K == REGEX {
            src.cast::<u8>()
                .add(base::runtime_error_size(V))
                .cast::<i32>()
                .read_unaligned()
        } else {
            0
        };
        set_derived::<V, K>(obj, code);
    }
    obj
}

unsafe fn raise_runtime<const V: u32, const K: u8>(msg: *const c_char, code: i32) -> ! {
    crt::ensure_vtables_registered();
    let class = class(V, K);
    let info = class.setup(
        [
            (
                class.table.descriptor(0),
                size(V, K),
                copy_runtime::<V, K> as *const (),
            ),
            runtime_error::<V>(),
            exception::<V>(),
        ],
        unwind_error::<V> as *const (),
    );
    let obj = storage(size(V, K));
    base::runtime_error_init::<V>(obj, msg);
    set_derived::<V, K>(obj, code);
    raise(obj, info)
}

pub(in crate::misc) unsafe extern "win64" fn regex<const V: u32>(code: i32) -> ! {
    raise_runtime::<V, REGEX>(c"regular expression error".as_ptr(), code)
}

pub(in crate::misc) unsafe extern "win64" fn overflow<const V: u32>(msg: *const c_char) -> ! {
    raise_runtime::<V, OVERFLOW>(msg, 0)
}

pub(in crate::misc) unsafe extern "win64" fn lock<const V: u32>() -> ! {
    raise_runtime::<V, LOCK>(c"lock error".as_ptr(), 0)
}

pub(in crate::misc) unsafe extern "win64" fn resource<const V: u32>() -> ! {
    raise_runtime::<V, RESOURCE>(c"thread resource error".as_ptr(), 0)
}

unsafe extern "win64" fn tr1_what<const WEAK: bool>(_: *const c_void) -> *const c_char {
    if WEAK {
        c"tr1::bad_weak_ptr".as_ptr()
    } else {
        c"bad function call".as_ptr()
    }
}

const fn tr1_class<const V: u32, const WEAK: bool>(addr: *const Class<2>) -> Class<2> {
    let ty: &[u8] = if WEAK {
        b".?AVbad_weak_ptr@tr1@std@@"
    } else {
        b".?AVbad_function_call@tr1@std@@"
    };
    Class::new(
        addr,
        [ty, EXCEPTION],
        [
            Ptr(base::exception_deleting_dtor::<V> as *const ()),
            Ptr(tr1_what::<WEAK> as *const ()),
        ],
    )
}

fn tr1(version: u32, weak: bool) -> &'static Class<2> {
    static WEAK90: Class<2> = tr1_class::<90, true>(&raw const WEAK90);
    static FUNC90: Class<2> = tr1_class::<90, false>(&raw const FUNC90);
    static FUNC100: Class<2> = tr1_class::<100, false>(&raw const FUNC100);
    match (version, weak) {
        (90, true) => &WEAK90,
        (90, false) => &FUNC90,
        (100, false) => &FUNC100,
        _ => unreachable!("invalid TR1 class"),
    }
}

unsafe extern "win64" fn copy_tr1<const V: u32, const WEAK: bool>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    let obj = base::exception_copy_ctor::<V>(dst, src);
    if !obj.is_null() && !src.is_null() && !ptr::eq(dst, src) {
        obj.cast::<*const Ptr>()
            .write_unaligned(tr1(V, WEAK).table.slots.as_ptr());
    }
    obj
}

unsafe extern "win64" fn unwind_tr1<const V: u32>(obj: *mut c_void) {
    if !obj.is_null() {
        base::exception_dtor::<V>(obj);
        heap::free(obj);
    }
}

pub(in crate::misc) unsafe extern "win64" fn throw_tr1<const V: u32, const WEAK: bool>() -> ! {
    crt::ensure_vtables_registered();
    let class = tr1(V, WEAK);
    let info = class.setup(
        [
            (
                class.table.descriptor(0),
                HEADER,
                copy_tr1::<V, WEAK> as *const (),
            ),
            exception::<V>(),
        ],
        unwind_tr1::<V> as *const (),
    );
    let obj = storage(HEADER);
    base::exception_init::<V>(obj, ptr::null());
    obj.cast::<*const Ptr>()
        .write_unaligned(class.table.slots.as_ptr());
    raise(obj, info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    unsafe fn check_regex<const V: u32>(bytes: usize) {
        let mut owner = [0x35u8; 74];
        let mut copy = [0xb5u8; 74];
        let src = owner.as_mut_ptr().add(1).cast::<c_void>();
        let dst = copy.as_mut_ptr().add(1).cast::<c_void>();
        let message = c"regular expression error";
        assert_eq!(size(V, REGEX), bytes);
        base::runtime_error_init::<V>(src, message.as_ptr());
        set_derived::<V, REGEX>(src, 17);
        assert_eq!(copy_runtime::<V, REGEX>(dst, src), dst);
        assert_eq!(copy_runtime::<V, REGEX>(dst, dst), dst);
        base::runtime_error_dtor::<V>(src);
        assert_eq!(CStr::from_ptr(base::runtime_error_what::<V>(dst)), message);
        assert_eq!(
            dst.cast::<u8>()
                .add(bytes - 8)
                .cast::<i32>()
                .read_unaligned(),
            17
        );
        let table = dst.cast::<*const Ptr>().read_unaligned();
        assert_eq!(table, class(V, REGEX).table.slots.as_ptr());
        let delete: unsafe extern "win64" fn(*mut c_void, u32) -> *mut c_void =
            std::mem::transmute(table.read_unaligned().0);
        assert_eq!(delete(dst, 0), dst);
        assert_eq!([owner[0], owner[bytes + 1]], [0x35; 2]);
        assert_eq!([copy[0], copy[bytes + 1]], [0xb5; 2]);
    }

    #[test]
    fn regex_error_copy_preserves_owned_what_and_the_versioned_code_offset() {
        unsafe {
            check_regex::<90>(72);
            check_regex::<100>(32);
        }
    }
}
