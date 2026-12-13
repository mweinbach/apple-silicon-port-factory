// Adapted from Wine 12.0-rc2 dlls/msvcp90/{exception.c,string.c} and
// dlls/msvcp60/string.c, Copyright 2010-2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! VC6 through VC9 implement logic_error and runtime_error with identical
//! storage but separate dynamic types. Embedded strings give catch-by-value
//! copies a distinct ownership obligation beyond that of std::exception.

use super::*;
use crt::locale::legacy::Old;

pub(in crate::misc) const LOGIC_ERROR: u8 = 0;
pub(in crate::misc) const LENGTH: u8 = 1;
pub(in crate::misc) const BOUNDS: u8 = 2;
const INVALID: u8 = 3;
pub(in crate::misc) const RUNTIME: u8 = 4;
pub(in crate::misc) const RANGE: u8 = 5;
pub(in crate::misc) const ALLOC: u8 = 6;
pub(in crate::misc) const CAST: u8 = 7;
pub(in crate::misc) const BAD_EXCEPTION: u8 = 8;
pub(in crate::misc) const BAD_TYPEID: u8 = 9;
pub(in crate::misc) const NON_RTTI: u8 = 10;
pub(in crate::misc) const DOMAIN: u8 = 11;
pub(in crate::misc) const OVERFLOW: u8 = 12;
pub(in crate::misc) const UNDERFLOW: u8 = 13;

const fn short_object(kind: u8) -> bool {
    matches!(kind, ALLOC | CAST | BAD_EXCEPTION | BAD_TYPEID | NON_RTTI)
}

const EXCEPTION60: &[u8] = b".?AVexception@@";

struct Strings<const N: usize> {
    logic: Table<N, 2>,
    length: Table<N, 3>,
    bounds: Table<N, 3>,
    invalid: Table<N, 3>,
}

const fn slots<const V: u32, const N: usize, const K: u8>() -> [Ptr; N] {
    assert!((V == 60 && N == 3) || (V != 60 && N == 2));
    let mut entries = [Ptr(base::raise_fallback60 as *const ()); N];
    if V == 60 && K != INVALID {
        entries[N - 1] = if K == NON_RTTI {
            // __non_rtti_object inherits bad_typeid::_Doraise.
            Ptr(doraise60::<BAD_TYPEID> as *const ())
        } else {
            Ptr(doraise60::<K> as *const ())
        };
    }
    if short_object(K) {
        entries[0] = Ptr(base::exception_deleting_dtor::<V> as *const ());
        entries[1] = Ptr(base::exception_what::<V> as *const ());
    } else {
        entries[0] = Ptr(base::runtime_error_deleting_dtor::<V> as *const ());
        entries[1] = Ptr(base::runtime_error_what::<V> as *const ());
    }
    entries
}

impl<const N: usize> Strings<N> {
    const fn new<const V: u32>(addr: *const Self) -> Self {
        let ptr = addr.cast::<u8>();
        let exception = if V == 60 { EXCEPTION60 } else { EXCEPTION };
        Self {
            logic: Table::new(
                ptr.wrapping_add(offset_of!(Self, logic)).cast(),
                [LOGIC, exception],
                slots::<V, N, LOGIC_ERROR>(),
            ),
            length: Table::new(
                ptr.wrapping_add(offset_of!(Self, length)).cast(),
                [b".?AVlength_error@std@@", LOGIC, exception],
                slots::<V, N, LENGTH>(),
            ),
            bounds: Table::new(
                ptr.wrapping_add(offset_of!(Self, bounds)).cast(),
                [b".?AVout_of_range@std@@", LOGIC, exception],
                slots::<V, N, BOUNDS>(),
            ),
            invalid: Table::new(
                ptr.wrapping_add(offset_of!(Self, invalid)).cast(),
                [b".?AVinvalid_argument@std@@", LOGIC, exception],
                slots::<V, N, INVALID>(),
            ),
        }
    }

    const fn derived(&self, kind: u8) -> &Table<N, 3> {
        match kind {
            LENGTH => &self.length,
            BOUNDS => &self.bounds,
            INVALID => &self.invalid,
            _ => panic!("invalid string exception kind"),
        }
    }

    const fn vtable(&self, kind: u8) -> *const Ptr {
        if kind == LOGIC_ERROR {
            self.logic.slots.as_ptr()
        } else {
            self.derived(kind).slots.as_ptr()
        }
    }

    fn register(&self) {
        for slots in [
            &self.logic.slots,
            &self.length.slots,
            &self.bounds.slots,
            &self.invalid.slots,
        ] {
            crt::rtti::register_slots(slots);
        }
    }
}

static VC6: Strings<3> = Strings::new::<60>(&raw const VC6);
static VC8: Strings<2> = Strings::new::<80>(&raw const VC8);
static VC9: Strings<2> = Strings::new::<90>(&raw const VC9);
static RANGE60: Table<3, 3> = Table::new(
    &raw const RANGE60,
    [
        b".?AVrange_error@std@@",
        b".?AVruntime_error@std@@",
        EXCEPTION60,
    ],
    slots::<60, 3, RANGE>(),
);
static ALLOC60: Table<3, 2> = Table::new(
    &raw const ALLOC60,
    [b".?AVbad_alloc@std@@", EXCEPTION60],
    slots::<60, 3, ALLOC>(),
);
static CAST60: Table<3, 2> = Table::new(
    &raw const CAST60,
    [b".?AVbad_cast@std@@", EXCEPTION60],
    slots::<60, 3, CAST>(),
);

// Win64 msvcp60 7.0.10240.16384, constructors, RTTI and ThrowInfo.
// The VC6 exception base lives in the global namespace. Standard error
// classes have either a 24-byte header or an additional 32-byte string.
static BAD_EXCEPTION60: Table<3, 2> = Table::new(
    &raw const BAD_EXCEPTION60,
    [b".?AVbad_exception@std@@", EXCEPTION60],
    slots::<60, 3, BAD_EXCEPTION>(),
);
static TYPEID60: Table<3, 2> = Table::new(
    &raw const TYPEID60,
    [b".?AVbad_typeid@std@@", EXCEPTION60],
    slots::<60, 3, BAD_TYPEID>(),
);
static NON_RTTI60: Table<3, 3> = Table::new(
    &raw const NON_RTTI60,
    [
        b".?AV__non_rtti_object@std@@",
        b".?AVbad_typeid@std@@",
        EXCEPTION60,
    ],
    slots::<60, 3, NON_RTTI>(),
);
static DOMAIN60: Table<3, 3> = Table::new(
    &raw const DOMAIN60,
    [b".?AVdomain_error@std@@", LOGIC, EXCEPTION60],
    slots::<60, 3, DOMAIN>(),
);
static OVERFLOW60: Table<3, 3> = Table::new(
    &raw const OVERFLOW60,
    [
        b".?AVoverflow_error@std@@",
        b".?AVruntime_error@std@@",
        EXCEPTION60,
    ],
    slots::<60, 3, OVERFLOW>(),
);
static UNDERFLOW60: Table<3, 3> = Table::new(
    &raw const UNDERFLOW60,
    [
        b".?AVunderflow_error@std@@",
        b".?AVruntime_error@std@@",
        EXCEPTION60,
    ],
    slots::<60, 3, UNDERFLOW>(),
);

pub(super) fn register_static_vtables() {
    VC6.register();
    VC8.register();
    VC9.register();
    for table in [
        &RANGE60.slots,
        &ALLOC60.slots,
        &CAST60.slots,
        &BAD_EXCEPTION60.slots,
        &TYPEID60.slots,
        &NON_RTTI60.slots,
        &DOMAIN60.slots,
        &OVERFLOW60.slots,
        &UNDERFLOW60.slots,
    ] {
        crt::rtti::register_slots(table);
    }
}

pub(in crate::misc) const fn vtable(version: u32, kind: u8) -> *const Ptr {
    match (version, kind) {
        (60, ALLOC) => ALLOC60.slots.as_ptr(),
        (60, CAST) => CAST60.slots.as_ptr(),
        (60, RUNTIME) => base::vtable(60, true),
        (60, RANGE) => RANGE60.slots.as_ptr(),
        (60, BAD_EXCEPTION) => BAD_EXCEPTION60.slots.as_ptr(),
        (60, BAD_TYPEID) => TYPEID60.slots.as_ptr(),
        (60, NON_RTTI) => NON_RTTI60.slots.as_ptr(),
        (60, DOMAIN) => DOMAIN60.slots.as_ptr(),
        (60, OVERFLOW) => OVERFLOW60.slots.as_ptr(),
        (60, UNDERFLOW) => UNDERFLOW60.slots.as_ptr(),
        (60, _) => VC6.vtable(kind),
        (80, _) => VC8.vtable(kind),
        (90, _) => VC9.vtable(kind),
        _ => panic!("unknown string exception ABI"),
    }
}

unsafe fn init<const V: u32, const K: u8>(dst: *mut c_void, msg: *const c_char) -> *mut c_void {
    let result = if short_object(K) {
        base::exception_init::<V>(dst, msg)
    } else {
        base::runtime_error_init::<V>(dst, msg)
    };
    if !result.is_null() {
        dst.cast::<*const Ptr>().write_unaligned(vtable(V, K));
    }
    result
}

pub(in crate::misc) unsafe extern "win64" fn copy<const V: u32, const K: u8>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    let result = if short_object(K) {
        base::exception_copy_ctor::<V>(dst, src)
    } else {
        base::runtime_error_copy_ctor::<V>(dst, src)
    };
    if !result.is_null() {
        dst.cast::<*const Ptr>().write_unaligned(vtable(V, K));
    }
    result
}

pub(in crate::misc) unsafe extern "win64" fn assign60<const K: u8>(
    dst: *mut c_void,
    src: *const c_void,
) -> *mut c_void {
    if dst.is_null() || src.is_null() || ptr::eq(dst, src) {
        return dst;
    }
    if short_object(K) {
        base::exception_dtor::<60>(dst);
    } else {
        base::runtime_error_dtor::<60>(dst);
    }
    copy::<60, K>(dst, src)
}

pub(in crate::misc) unsafe extern "win64" fn string_ctor60<const K: u8>(
    dst: *mut c_void,
    text: *const u8,
) -> *mut c_void {
    if text.is_null() || dst.is_null() {
        return ptr::null_mut();
    }
    // Copy the complete counted string, including any bytes following
    // an embedded NUL. Only what() exposes this as a C string.
    base::exception_init::<60>(dst, c"".as_ptr());
    if Old::V60
        .string_copy(dst.cast::<u8>().add(HEADER), text)
        .is_null()
    {
        base::exception_dtor::<60>(dst);
        throw_bad_alloc(60);
    }
    dst.cast::<*const Ptr>().write_unaligned(vtable(60, K));
    dst
}

pub(in crate::misc) unsafe extern "win64" fn name_ctor60<const K: u8>(
    dst: *mut c_void,
    msg: *const c_char,
) -> *mut c_void {
    init::<60, K>(dst, msg)
}

pub(in crate::misc) unsafe extern "win64" fn default_ctor60<const K: u8>(
    dst: *mut c_void,
) -> *mut c_void {
    let name = if K == ALLOC {
        c"bad allocation"
    } else {
        c"bad cast"
    };
    init::<60, K>(dst, name.as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn init_default60<const K: u8>(dst: *mut c_void) {
    let msg = if K == BAD_EXCEPTION {
        c"bad exception"
    } else {
        c"bad typeid"
    };
    init::<60, K>(dst, msg.as_ptr());
}

fn string_metadata<const V: u32, const K: u8>() -> (*const u8, usize) {
    static SLABS: [[ThrowSlab<3>; 3]; 3] = [const { [const { ThrowSlab::new() }; 3] }; 3];
    let (index, top, parent) = match V {
        60 => (0, VC6.derived(K).descriptor(0), VC6.logic.descriptor(0)),
        80 => (1, VC8.derived(K).descriptor(0), VC8.logic.descriptor(0)),
        90 => (2, VC9.derived(K).descriptor(0), VC9.logic.descriptor(0)),
        _ => unreachable!("unknown string exception ABI"),
    };
    let size = base::runtime_error_size(V);
    metadata(
        &SLABS[index][usize::from(K - LENGTH)],
        [
            (top, size, copy::<V, K> as *const ()),
            (parent, size, copy::<V, LOGIC_ERROR> as *const ()),
            exception::<V>(),
        ],
        unwind_error::<V> as *const (),
    )
}

unsafe fn raise_string<const V: u32, const K: u8>(msg: *const c_char) -> ! {
    crt::ensure_vtables_registered();
    let info = string_metadata::<V, K>();
    let obj = storage(base::runtime_error_size(V));
    if init::<V, K>(obj, msg).is_null() {
        heap::free(obj);
        crate::ucrt::cxx::throw_bad_alloc();
    }
    raise(obj, info)
}

pub(in crate::misc) unsafe extern "win64" fn tr1_invalid(msg: *const c_char) -> ! {
    raise_string::<90, INVALID>(msg)
}

pub(in crate::misc) unsafe extern "win64" fn tr1_out_of_range() -> ! {
    raise_string::<90, BOUNDS>(c"invalid array<T> subscript".as_ptr())
}

pub(in crate::misc) unsafe fn throw_length_error(version: u32, msg: *const c_char) -> ! {
    match version {
        60 => raise_string::<60, LENGTH>(msg),
        80 => raise_string::<80, LENGTH>(msg),
        90 => raise_string::<90, LENGTH>(msg),
        _ => unreachable!("unknown length_error ABI"),
    }
}

pub(in crate::misc) unsafe fn throw_out_of_range(version: u32, msg: *const c_char) -> ! {
    match version {
        60 => raise_string::<60, BOUNDS>(msg),
        80 => raise_string::<80, BOUNDS>(msg),
        90 => raise_string::<90, BOUNDS>(msg),
        _ => unreachable!("unknown out_of_range ABI"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn xlen<const V: u32>() -> ! {
    super::throw_length_error(V, c"string too long".as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn xran<const V: u32>() -> ! {
    super::throw_out_of_range(V, c"invalid string position".as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn xinvarg<const V: u32>() -> ! {
    raise_string::<V, INVALID>(c"invalid string argument".as_ptr())
}

// VC6's std::bad_alloc derives from the global exception and has a third
// virtual slot. The later 24-byte std::exception ABI uses two slots and
// is shared with the normalized UCRT throw payload.
#[repr(C)]
struct BadAlloc60 {
    table: *const Ptr,
    message: *const c_char,
    owned: i32,
}
const _: () = {
    assert!(size_of::<BadAlloc60>() == HEADER);
    assert!(offset_of!(BadAlloc60, owned) == 16);
};

thread_local! {
    static EMERGENCY: (std::cell::Cell<bool>, std::cell::UnsafeCell<std::mem::MaybeUninit<BadAlloc60>>) =
        const { (std::cell::Cell::new(false), std::cell::UnsafeCell::new(std::mem::MaybeUninit::uninit())) };
}

unsafe extern "win64" fn unwind_alloc60(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    base::exception_dtor::<60>(obj);
    EMERGENCY.with(|(busy, slot)| {
        if obj == slot.get().cast() {
            busy.set(false);
        } else {
            heap::free(obj);
        }
    });
}

fn alloc_metadata60() -> (*const u8, usize) {
    static SLAB: ThrowSlab<2> = ThrowSlab::new();
    metadata(
        &SLAB,
        [
            (
                ALLOC60.descriptor(0),
                HEADER,
                copy::<60, ALLOC> as *const (),
            ),
            exception::<60>(),
        ],
        unwind_alloc60 as *const (),
    )
}

unsafe fn alloc_object60() -> *mut c_void {
    // Avoid malloc's optional new-handler retry here. Dispatching allocation
    // failure must work even when the guest allocator already failed.
    let mut obj = crate::heap::alloc(HEADER, true).cast::<BadAlloc60>();
    if obj.is_null() {
        obj = EMERGENCY.with(|(busy, slot)| {
            if busy.replace(true) {
                terminate()
            }
            slot.get().cast()
        });
    }
    let text = c"bad allocation";
    let len = text.to_bytes_with_nul().len();
    let owned = crate::heap::alloc(len, false).cast::<c_char>();
    let message = if owned.is_null() {
        text.as_ptr()
    } else {
        ptr::copy_nonoverlapping(text.as_ptr(), owned, len);
        owned.cast_const()
    };
    obj.write_unaligned(BadAlloc60 {
        table: ALLOC60.slots.as_ptr(),
        message,
        owned: i32::from(!owned.is_null()),
    });
    obj.cast()
}

pub(in crate::misc) unsafe fn throw_bad_alloc(version: u32) -> ! {
    match version {
        60 => {
            crt::ensure_vtables_registered();
            let info = alloc_metadata60();
            raise(alloc_object60(), info)
        }
        80 | 90 | 100 => crate::ucrt::cxx::throw_bad_alloc(),
        _ => unreachable!("unknown pre-VC11 std::bad_alloc ABI"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn nomemory<const V: u32>() -> ! {
    super::throw_bad_alloc(V)
}

// Each of the twelve derived VC6 overrides copy-constructs a distinct
// throw object and uses its own catch list, unlike the empty base hook.
// See the official x64 C++ runtime _Doraise entries and their third
// virtual slots. The source remains owned by the caller.
fn raise_metadata60<const K: u8>() -> (*const u8, usize) {
    static SMALL: [ThrowSlab<2>; 3] = [const { ThrowSlab::new() }; 3];
    static LOGIC_SLAB: ThrowSlab<2> = ThrowSlab::new();
    static DERIVED: [ThrowSlab<3>; 4] = [const { ThrowSlab::new() }; 4];
    let size = base::runtime_error_size(60);
    let copier = copy::<60, K> as *const ();
    let logic = (
        VC6.logic.descriptor(0),
        size,
        copy::<60, LOGIC_ERROR> as *const (),
    );
    match K {
        ALLOC => alloc_metadata60(),
        LENGTH | BOUNDS => string_metadata::<60, K>(),
        RUNTIME => super::runtime_metadata::<60>(),
        LOGIC_ERROR => metadata(
            &LOGIC_SLAB,
            [logic, exception::<60>()],
            unwind_error::<60> as *const (),
        ),
        CAST | BAD_EXCEPTION | BAD_TYPEID => {
            let (i, table) = match K {
                CAST => (0, &CAST60),
                BAD_EXCEPTION => (1, &BAD_EXCEPTION60),
                _ => (2, &TYPEID60),
            };
            metadata(
                &SMALL[i],
                [(table.descriptor(0), HEADER, copier), exception::<60>()],
                unwind_header60 as *const (),
            )
        }
        RANGE | DOMAIN | OVERFLOW | UNDERFLOW => {
            let (i, table) = match K {
                RANGE => (0, &RANGE60),
                DOMAIN => (1, &DOMAIN60),
                OVERFLOW => (2, &OVERFLOW60),
                _ => (3, &UNDERFLOW60),
            };
            let parent = if K == DOMAIN {
                logic
            } else {
                runtime_error::<60>()
            };
            metadata(
                &DERIVED[i],
                [
                    (table.descriptor(0), size, copier),
                    parent,
                    exception::<60>(),
                ],
                unwind_error::<60> as *const (),
            )
        }
        _ => unreachable!("VC6 _Doraise specialization"),
    }
}

unsafe extern "win64" fn unwind_header60(obj: *mut c_void) {
    if !obj.is_null() {
        base::exception_dtor::<60>(obj);
        heap::free(obj);
    }
}

unsafe fn copied_exception60<const K: u8>(this: *const c_void) -> *mut c_void {
    let size = if short_object(K) {
        HEADER
    } else {
        base::runtime_error_size(60)
    };
    let obj = heap::malloc(size);
    if obj.is_null() {
        throw_bad_alloc(60);
    }
    if copy::<60, K>(obj, this).is_null() {
        heap::free(obj);
        throw_bad_alloc(60);
    }
    obj
}

pub(in crate::misc) unsafe extern "win64" fn doraise60<const K: u8>(this: *const c_void) {
    if this.is_null() {
        log::warn!("msvcp60: invalid null object in _Doraise");
        return;
    }
    crt::ensure_vtables_registered();
    let info = raise_metadata60::<K>();
    raise(copied_exception60::<K>(this), info);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn vc6_assignment_replaces_the_embedded_string_and_preserves_the_derived_vptr() {
        const SIZE: usize = base::runtime_error_size(60);
        let mut source = [0x6bu8; SIZE + 2];
        let mut destination = [0xa5u8; SIZE + 2];
        let long = c"length_error payload beyond internal storage";
        unsafe {
            let src = source.as_mut_ptr().add(1).cast::<c_void>();
            let dst = destination.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(init::<60, LENGTH>(src, long.as_ptr()), src);
            assert_eq!(
                init::<60, LENGTH>(dst, c"previous diagnostic".as_ptr()),
                dst
            );
            assert_eq!(assign60::<LENGTH>(dst, src), dst);
            assert_eq!(assign60::<LENGTH>(dst, dst), dst);
            base::runtime_error_dtor::<60>(src);
            let slots = dst.cast::<*const Ptr>().read_unaligned();
            assert_eq!(slots, VC6.length.slots.as_ptr());
            let what: unsafe extern "win64" fn(*const c_void) -> *const c_char =
                std::mem::transmute((*slots.add(1)).0);
            assert_eq!(CStr::from_ptr(what(dst)), long);
            assert_ne!(what(dst), long.as_ptr());
            base::runtime_error_dtor::<60>(dst);
            assert_eq!([source[0], source[SIZE + 1]], [0x6b; 2]);
            assert_eq!([destination[0], destination[SIZE + 1]], [0xa5; 2]);
        }
    }

    unsafe fn verify_throw60<const K: u8>(expected: &[&[u8]]) {
        let msg = c"VC6 exception with independent diagnostic storage";
        const SIZE: usize = base::runtime_error_size(60);
        let size = if short_object(K) { HEADER } else { SIZE };
        let mut owner = [0xadu8; SIZE + 2];
        let src = owner.as_mut_ptr().add(1).cast();
        assert_eq!(init::<60, K>(src, msg.as_ptr()), src);
        let thrown = copied_exception60::<K>(src);
        assert_ne!(src, thrown);
        if short_object(K) {
            base::exception_dtor::<60>(src);
        } else {
            base::runtime_error_dtor::<60>(src);
        }
        assert_eq!(owner[0], 0xad);
        assert!(owner[size + 1..].iter().all(|b| *b == 0xad));
        let slots = thrown.cast::<*const Ptr>().read_unaligned();
        assert_eq!(slots, vtable(60, K));
        let what: unsafe extern "win64" fn(*const c_void) -> *const c_char =
            std::mem::transmute((*slots.add(1)).0);
        assert_eq!(CStr::from_ptr(what(thrown)), msg);
        assert_ne!(what(thrown), msg.as_ptr());
        let (info, image) = raise_metadata60::<K>();
        let rva = |p: *const u8, offset| {
            (image + crt::read_field::<_, u32>(p, offset) as usize) as *const u8
        };
        let array = rva(info, 12);
        assert_eq!(crt::read_field::<_, u32>(array, 0) as usize, expected.len());
        for (idx, name) in expected.iter().enumerate() {
            let ty = rva(array, 4 * (idx + 1));
            assert_eq!(CStr::from_ptr(rva(ty, 4).add(16).cast()).to_bytes(), *name);
            let catch_size = if *name == EXCEPTION60 { HEADER } else { size };
            assert_eq!(crt::read_field::<_, u32>(ty, 20) as usize, catch_size);
            assert_ne!(crt::read_field::<_, u32>(ty, 24), 0);
        }
        let free: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(rva(info, 4));
        free(thrown);
    }

    #[test]
    fn vc6_doraise_copies_heap_diagnostics_and_uses_the_concrete_catch_hierarchy() {
        let runtime: &[u8] = b".?AVruntime_error@std@@";
        unsafe {
            verify_throw60::<ALLOC>(&[b".?AVbad_alloc@std@@", EXCEPTION60]);
            verify_throw60::<CAST>(&[b".?AVbad_cast@std@@", EXCEPTION60]);
            verify_throw60::<BAD_EXCEPTION>(&[b".?AVbad_exception@std@@", EXCEPTION60]);
            verify_throw60::<BAD_TYPEID>(&[b".?AVbad_typeid@std@@", EXCEPTION60]);
            verify_throw60::<LOGIC_ERROR>(&[LOGIC, EXCEPTION60]);
            verify_throw60::<LENGTH>(&[b".?AVlength_error@std@@", LOGIC, EXCEPTION60]);
            verify_throw60::<BOUNDS>(&[b".?AVout_of_range@std@@", LOGIC, EXCEPTION60]);
            verify_throw60::<DOMAIN>(&[b".?AVdomain_error@std@@", LOGIC, EXCEPTION60]);
            verify_throw60::<RUNTIME>(&[runtime, EXCEPTION60]);
            verify_throw60::<RANGE>(&[b".?AVrange_error@std@@", runtime, EXCEPTION60]);
            verify_throw60::<OVERFLOW>(&[b".?AVoverflow_error@std@@", runtime, EXCEPTION60]);
            verify_throw60::<UNDERFLOW>(&[b".?AVunderflow_error@std@@", runtime, EXCEPTION60]);
            assert!(string_ctor60::<DOMAIN>(ptr::null_mut(), ptr::null()).is_null());
        }
    }
}
