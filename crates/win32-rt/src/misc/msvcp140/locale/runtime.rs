// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/locale.c,
// copyright 2010 Piotr Caban for CodeWeavers.

//! VC11, VC12 and VC14 have compatible _Locimp payloads but own distinct
//! DLL globals. Only msvcp_win forwards the VC14 objects. In particular,
//! transparent locales consult the globals of the DLL that created them.

use super::super::rtti::Table;
use super::{
    facet_incref, field_ptr, init_locimp, locimp_copy_with_table, locimp_deleting_dtor, read_field,
    write_field, yarn_char_set, yarn_char_str, ClassicLocale, Facet, LocaleLock, Locimp, CLASSIC,
    LOCIMP_NAME, LOCIMP_TABLE, MASK,
};
use crate::ucrt::{heap, locale::setlocale};
use crate::Ptr;
use std::mem::{offset_of, size_of};
use std::ptr::{self, null, null_mut, read_unaligned, write_unaligned};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

pub(in crate::misc) static CLASSIC110: ClassicLocale = ClassicLocale::new();
pub(in crate::misc) static CLASSIC120: ClassicLocale = ClassicLocale::new();

struct Runtime {
    classic: &'static ClassicLocale,
    table: &'static Table<3, 2>,
    global: AtomicPtr<Locimp>,
    initialized: AtomicBool,
}

static VC11: Runtime = Runtime::new(&CLASSIC110, &super::LOCIMP110);
static VC12: Runtime = Runtime::new(&CLASSIC120, &super::LOCIMP120);
static VC14: Runtime = Runtime::new(&CLASSIC, &LOCIMP_TABLE);

fn runtime(version: u32) -> &'static Runtime {
    match version {
        110 => &VC11,
        120 => &VC12,
        140 => &VC14,
        _ => unreachable!("expected VC11 or newer"),
    }
}

// Construct outside the locale lock: CRT allocation can run a guest
// new-handler. Only the winning reference becomes the classic locale.
pub(super) unsafe fn publish_classic(
    slot: &AtomicPtr<Locimp>,
    create: impl FnOnce() -> *mut Locimp,
    dispose: impl FnOnce(*mut Locimp),
) -> *mut Locimp {
    let current = slot.load(Ordering::Acquire);
    if !current.is_null() {
        return current;
    }
    let next = create();
    if next.is_null() {
        return slot.load(Ordering::Acquire);
    }
    write_field(next, MASK, 0x3fi32);
    match slot.compare_exchange(null_mut(), next, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => next,
        Err(winner) => {
            dispose(next);
            winner
        }
    }
}

// All supported versions exchange one _Locimp pointer. Pre-VC11 objects
// have a different reference count and string layout, and VC6 exposes
// the actual pointer by name. Keep the storage with its DLL.
pub(super) struct Global<'a> {
    pub(super) pointer: &'a AtomicPtr<Locimp>,
    pub(super) initialized: &'a AtomicBool,
    pub(super) incref: unsafe extern "win64" fn(*mut Facet),
}

impl Global<'_> {
    unsafe fn ensure(&self, _guard: &LocaleLock, classic: *mut Locimp) -> *mut Locimp {
        let mut current = self.pointer.load(Ordering::Acquire);
        if current.is_null() {
            if classic.is_null() {
                return null_mut();
            }
            current = classic;
            (self.incref)(current.cast());
            self.pointer.store(current, Ordering::Release);
            self.initialized.store(true, Ordering::Release);
        }
        current
    }

    pub(super) unsafe fn init(&self, classic: *mut Locimp, retain: bool) -> *mut Locimp {
        let guard = LocaleLock::enter();
        let current = self.ensure(&guard, classic);
        if retain && !current.is_null() {
            (self.incref)(current.cast());
        }
        current
    }

    pub(super) unsafe fn current(&self, classic: impl FnOnce() -> *mut Locimp) -> *mut Locimp {
        // Wine constructs file buffers during DllMain. Builtin streams
        // initialize lazily. A concurrent _Setgloballocale(nullptr) during
        // allocation must stay visible until the next explicit _Init.
        if !self.initialized.load(Ordering::Acquire) {
            let candidate = classic();
            let guard = LocaleLock::enter();
            if !self.initialized.load(Ordering::Acquire) {
                return self.ensure(&guard, candidate);
            }
        }
        self.pointer.load(Ordering::Acquire)
    }

    pub(super) unsafe fn set(&self, imp: *mut Locimp) {
        let _guard = LocaleLock::enter();
        self.pointer.store(imp, Ordering::Release);
        self.initialized.store(true, Ordering::Release);
    }

    pub(super) unsafe fn replace(
        &self,
        classic: *mut Locimp,
        next: *mut Locimp,
        aliases_input: bool,
        name: impl FnOnce(*const Locimp) -> *const u8,
    ) -> *mut Locimp {
        // Observe and replace the pointer under a single lock. A raw setter
        // cannot clear it between _Init and transfer of its reference.
        let guard = LocaleLock::enter();
        let previous = self.ensure(&guard, classic);
        if previous.is_null() {
            return null_mut();
        }
        // The global's old reference moves to the result. If the output
        // aliases the input, the latter's reference becomes the new global.
        if !aliases_input {
            (self.incref)(next.cast());
        }
        if previous != next {
            self.pointer.store(next, Ordering::Release);
            let mask: i32 = read_field(next, MASK);
            let text = name(next);
            for category in 1..=5 {
                if mask & (1 << (category - 1)) != 0 {
                    setlocale(category, text);
                }
            }
        }
        previous
    }
}

impl Runtime {
    const fn new(classic: &'static ClassicLocale, table: &'static Table<3, 2>) -> Self {
        Self {
            classic,
            table,
            global: AtomicPtr::new(null_mut()),
            initialized: AtomicBool::new(false),
        }
    }

    unsafe fn construct(&self, this: *mut Locimp, transparent: u8) -> *mut Locimp {
        if this.is_null() {
            return null_mut();
        }
        init_locimp(this, transparent, self.table.slots.as_ptr());
        if yarn_char_set(field_ptr(this, LOCIMP_NAME), c"*".as_ptr().cast()).is_null() {
            return null_mut();
        }
        this
    }

    unsafe fn create(&self, transparent: u8) -> *mut Locimp {
        let p = heap::malloc(size_of::<Locimp>()).cast();
        if self.construct(p, transparent).is_null() {
            heap::free(p.cast());
            return null_mut();
        }
        p
    }

    fn globals(&self) -> Global<'_> {
        Global {
            pointer: &self.global,
            initialized: &self.initialized,
            incref: facet_incref,
        }
    }

    unsafe fn classic_imp(&self) -> *mut Locimp {
        publish_classic(
            &self.classic.imp,
            || {
                let next = self.create(0);
                if !next.is_null()
                    && yarn_char_set(field_ptr(next, LOCIMP_NAME), c"C".as_ptr().cast()).is_null()
                {
                    locimp_deleting_dtor(next, 1);
                    return null_mut();
                }
                next
            },
            |imp| {
                locimp_deleting_dtor(imp, 1);
            },
        )
    }

    unsafe fn init(&self, retain: bool) -> *mut Locimp {
        self.globals().init(self.classic_imp(), retain)
    }

    unsafe fn current(&self) -> *mut Locimp {
        self.globals().current(|| self.classic_imp())
    }

    unsafe fn replace(&self, next: *mut Locimp, aliases_input: bool) -> *mut Locimp {
        if next.is_null() {
            return null_mut();
        }
        self.globals()
            .replace(self.classic_imp(), next, aliases_input, |imp| {
                yarn_char_str(imp.cast::<u8>().add(LOCIMP_NAME))
            })
    }
}

// The implementation's table identifies the allocating runtime even
// when the caller passes a temporary, two-word view of a VC11/12 locale.
pub(super) unsafe fn fallback(imp: *const Locimp) -> *mut Locimp {
    let table: *const Ptr = read_field(imp, offset_of!(Locimp, vtable));
    let state = if table == VC11.table.slots.as_ptr() {
        &VC11
    } else if table == VC12.table.slots.as_ptr() {
        &VC12
    } else {
        &VC14
    };
    state.global.load(Ordering::Acquire)
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32>(
    this: *mut Locimp,
    transparent: u8,
) -> *mut Locimp {
    runtime(V).construct(this, transparent)
}

pub(in crate::misc) unsafe extern "win64" fn copy<const V: u32>(
    this: *mut Locimp,
    src: *const Locimp,
) -> *mut Locimp {
    locimp_copy_with_table(this, src, runtime(V).table.slots.as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn fresh<const V: u32>(transparent: u8) -> *mut Locimp {
    runtime(V).create(transparent)
}

pub(in crate::misc) unsafe extern "win64" fn clone_imp<const V: u32>(
    src: *const Locimp,
) -> *mut Locimp {
    let p = heap::malloc(size_of::<Locimp>()).cast();
    if copy::<V>(p, src).is_null() {
        heap::free(p.cast());
        return null_mut();
    }
    p
}

pub(in crate::misc) unsafe extern "win64" fn get_global<const V: u32>() -> *mut Locimp {
    runtime(V).current()
}

// _Setgloballocale transfers a raw pointer. locale::global manages the
// references and applies the CRT categories.
pub(in crate::misc) unsafe extern "win64" fn set_global<const V: u32>(imp: *mut Locimp) {
    runtime(V).globals().set(imp);
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32>(retain: u8) -> *mut Locimp {
    runtime(V).init(retain != 0)
}

pub(super) unsafe fn replace14(next: *mut Locimp, aliases_input: bool) -> *mut Locimp {
    VC14.replace(next, aliases_input)
}

// Only VC11 and VC12 use the single-word public locale layout below.
pub(in crate::misc) unsafe fn locale_ctor_for(version: u32, dst: *mut usize) -> *mut usize {
    if dst.is_null() || !matches!(version, 110 | 120) {
        return null_mut();
    }
    let imp = runtime(version).init(true);
    write_unaligned(dst, imp as usize);
    if imp.is_null() {
        return null_mut();
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn classic<const V: u32>() -> *const usize {
    let state = runtime(V);
    if state.init(false).is_null() {
        return null();
    }
    (&raw const state.classic.imp).cast()
}

pub(in crate::misc) unsafe extern "win64" fn empty<const V: u32>(dst: *mut usize) -> *mut usize {
    let state = runtime(V);
    if dst.is_null() || state.init(false).is_null() {
        return null_mut();
    }
    let imp = state.create(1);
    if imp.is_null() {
        return null_mut();
    }
    write_unaligned(dst, imp as usize);
    dst
}

pub(in crate::misc) unsafe extern "win64" fn global<const V: u32>(
    dst: *mut usize,
    src: *const usize,
) -> *mut usize {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    let next = read_unaligned(src) as *mut Locimp;
    let previous = runtime(V).replace(next, ptr::eq(dst, src));
    if previous.is_null() {
        return null_mut();
    }
    write_unaligned(dst, previous as usize);
    dst
}

#[cfg(test)]
mod tests {
    use super::super::{
        add_facet, facet_ctor, legacy, locimp_destroy, release_facet, tests::Storage, Facet,
    };
    use super::*;
    use std::mem::transmute;

    fn lookup(version: u32, name: &str) -> *const () {
        crate::lookup(&format!("msvcp{version}.dll"), name)
            .unwrap_or_else(|| panic!("msvcp{version}!{name}"))
    }

    unsafe fn verify_runtime(version: u32, other: u32) {
        let resolve = |name| lookup(version, name);
        let initialize: unsafe extern "win64" fn(u8) -> *mut Locimp =
            transmute(resolve("?_Init@locale@std@@CAPEAV_Locimp@12@_N@Z"));
        let get: unsafe extern "win64" fn() -> *mut Locimp =
            transmute(resolve("?_Getgloballocale@locale@std@@CAPEAV_Locimp@12@XZ"));
        let set: unsafe extern "win64" fn(*mut Locimp) =
            transmute(resolve("?_Setgloballocale@locale@std@@CAXPEAX@Z"));
        let classic: unsafe extern "win64" fn() -> *const usize =
            transmute(resolve("?classic@locale@std@@SAAEBV12@XZ"));
        let empty: unsafe extern "win64" fn(*mut usize) -> *mut usize =
            transmute(resolve("?empty@locale@std@@SA?AV12@XZ"));
        let swap: unsafe extern "win64" fn(*mut usize, *const usize) -> *mut usize =
            transmute(resolve("?global@locale@std@@SA?AV12@AEBV12@@Z"));
        let create: unsafe extern "win64" fn(u8) -> *mut Locimp =
            transmute(resolve("?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z"));
        let clone: unsafe extern "win64" fn(*const Locimp) -> *mut Locimp = transmute(resolve(
            "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@AEBV123@@Z",
        ));
        let ctor: unsafe extern "win64" fn(*mut Locimp, u8) -> *mut Locimp =
            transmute(resolve("??0_Locimp@locale@std@@AEAA@_N@Z"));
        let copy: unsafe extern "win64" fn(*mut Locimp, *const Locimp) -> *mut Locimp =
            transmute(resolve("??0_Locimp@locale@std@@AEAA@AEBV012@@Z"));
        let init_copy: unsafe extern "win64" fn(*mut Locimp, *const Locimp) = transmute(resolve(
            "?_Locimp_ctor@_Locimp@locale@std@@CAXPEAV123@AEBV123@@Z",
        ));
        let vtable = resolve("??_7_Locimp@locale@std@@6B@");
        let check = |imp: *const Locimp| assert_eq!(read_field::<_, *const ()>(imp, 0), vtable);
        let initial = initialize(0);
        let neighboring = runtime(other).init(false);
        let modern = VC14.init(false);
        assert_ne!(initial, neighboring);
        assert_ne!(initial, modern);
        assert_eq!(get(), initial);
        assert_eq!(
            classic().cast::<()>(),
            resolve("?_Clocptr@_Locimp@locale@std@@0PEAV123@EA")
        );
        check(read_unaligned(classic()) as *const Locimp);
        assert_ne!(vtable, lookup(other, "??_7_Locimp@locale@std@@6B@"));
        assert_ne!(vtable, lookup(140, "??_7_Locimp@locale@std@@6B@"));
        set(null_mut());
        let cleared = get();
        set(initial);
        assert!(cleared.is_null());
        let original_refs: u32 = read_field(initial, 8);
        assert_eq!(initialize(1), initial);
        assert_eq!(read_field::<_, u32>(initial, 8), original_refs + 1);
        release_facet(initial.cast());

        let replacement = create(0);
        check(replacement);
        let item = heap::malloc(size_of::<Facet>()).cast();
        assert_eq!(facet_ctor(item, 0), item);
        assert!(add_facet(replacement, item, 13));
        let mut inherited = 0;
        assert!(!empty(&mut inherited).is_null());
        let transparent = inherited as *mut Locimp;
        check(transparent);
        let cloned = clone(transparent);
        check(cloned);
        let mut storage = Storage::<58>::new();
        let inline = storage.guest();
        assert_eq!(ctor(inline, 1), inline);
        check(inline);
        locimp_destroy(inline);
        assert_eq!(copy(inline, transparent), inline);
        check(inline);
        locimp_destroy(inline);
        init_copy(inline, transparent);
        check(inline);

        let mut saved = 0;
        assert!(!swap(&mut saved, &(replacement as usize)).is_null());
        assert_eq!(saved, initial as usize);
        assert_eq!(get(), replacement);
        assert_eq!(runtime(other).current(), neighboring);
        assert_eq!(VC14.current(), modern);
        let mut local = Storage::<10>::new();
        let owned = local.guest();
        assert_eq!(legacy::locale_ctor_for(version, owned), owned);
        assert_eq!(read_unaligned(owned), replacement as usize);
        for imp in [transparent, cloned, inline] {
            assert_eq!(legacy::locale_getfacet(&(imp as usize), 13), item);
        }
        // Transfer saved's reference to its own global, using the same
        // word for the returned previous locale.
        let slot = &raw mut saved;
        assert_eq!(swap(slot, slot), slot);
        assert_eq!(get(), initial);
        assert_eq!(saved, replacement as usize);
        assert_eq!(read_field::<_, u32>(initial, 8), original_refs);
        assert_ne!(legacy::locale_getfacet(&inherited, 13), item);
        legacy::locale_dtor(&mut saved);
        legacy::locale_dtor(owned);
        assert_eq!(read_field::<_, u32>(replacement, 8), 1);
        release_facet(replacement.cast());
        release_facet(cloned.cast());
        legacy::locale_dtor(&mut inherited);
        locimp_destroy(inline);
        local.check();
        storage.check();
    }

    #[test]
    fn raw_clear_during_lazy_initialization_survives_until_explicit_init() {
        unsafe {
            let pointer = AtomicPtr::new(null_mut());
            let initialized = AtomicBool::new(false);
            let global = Global {
                pointer: &pointer,
                initialized: &initialized,
                incref: facet_incref,
            };
            let classic = VC14.create(0);
            let next = VC14.create(0);
            assert!(!classic.is_null() && !next.is_null());
            let get = global.current(|| {
                global.set(null_mut());
                classic
            });
            assert!(get.is_null());
            assert_eq!(read_field::<_, u32>(classic, 8), 1);
            assert!(global.current(|| unreachable!()).is_null());
            let old = global.replace(classic, next, false, |_| c"C".as_ptr().cast());
            assert_eq!(old, classic);
            assert_eq!(read_field::<_, u32>(classic, 8), 2);
            assert_eq!(global.current(|| unreachable!()), next);
            assert_eq!(read_field::<_, u32>(next, 8), 2);
            global.set(null_mut());
            for imp in [old, classic, next, next] {
                release_facet(imp.cast());
            }
        }
    }

    #[test]
    fn reentrant_classic_creation_keeps_the_first_published_implementation() {
        unsafe {
            let slot = AtomicPtr::new(null_mut());
            let winner = VC14.create(0);
            let loser = VC14.create(0);
            assert!(!winner.is_null() && !loser.is_null());
            let mut disposed = 0;
            let actual = publish_classic(
                &slot,
                || {
                    assert_eq!(
                        publish_classic(&slot, || winner, |_| unreachable!()),
                        winner
                    );
                    loser
                },
                |p| {
                    assert_eq!(p, loser);
                    release_facet(p.cast());
                    disposed += 1;
                },
            );
            assert_eq!(actual, winner);
            assert_eq!(read_field::<_, i32>(actual, MASK), 0x3f);
            assert_eq!(read_field::<_, u32>(actual, 8), 1);
            assert_eq!(disposed, 1);
            release_facet(actual.cast());
        }
    }

    #[test]
    fn vc11_and_vc12_keep_distinct_classic_and_transparent_locale_state() {
        unsafe {
            verify_runtime(110, 120);
            verify_runtime(120, 110);
        }
    }
}
