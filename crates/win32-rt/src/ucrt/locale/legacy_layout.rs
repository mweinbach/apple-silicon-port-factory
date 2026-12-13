//! Win64 _locale_t public views for the pre-UCRT CRTs. Field order, category
//! ownership and time layout follow Wine 12.0-rc2 include/msvcrt/corecrt.h,
//! dlls/msvcrt/{msvcrt.h,locale.c,mbcs.c} and dlls/msvcr90/tests/msvcr90.c.
//! Copyright 2000 Francois Gouget, 1999 Alexandre Julliard, 2000, 2001
//! Jon Griffiths, 2004 Dimitrie O. Paun, 2010 Detlef Riekenberg and the
//! Wine project authors.
//! LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

use super::{Lconv, LocaleEntry, LC_COLLATE, LC_CTYPE, LC_MONETARY, LC_NUMERIC, LC_TIME};
use crate::kernel32::string as nls;
use crate::thread::defer_lock;
use crate::ucrt::{mbcs, string};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{self, null, null_mut};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[repr(C)]
pub(super) struct MbcInfo {
    pub(super) refs: AtomicI32,
    pub(super) mbcodepage: u32,
    pub(super) ismbcodepage: i32,
    pub(super) mblcid: u32,
    mbulinfo: [u16; 6],
    pub(super) mbctype: [u8; 257],
    pub(super) mbcasemap: [u8; 256],
    padding: [u8; 3],
}

// Each group holds the first and last packed fullwidth Latin capital and
// the offset to its lowercase form. Big5 splits the range at a trail gap.
fn fullwidth_ranges(cp: u32) -> [u16; 6] {
    if nls::cp_max_char_size(cp) != 2 {
        return [0; 6];
    }
    let units: [u16; 52] =
        std::array::from_fn(|i| (if i < 26 { 0xff21 } else { 0xff41 }) + (i % 26) as u16);
    let Ok((bytes, false)) = nls::encode_utf16_to_cp(cp, &units, None) else {
        return [0; 6];
    };
    if bytes.len() != 104 {
        return [0; 6];
    }
    let packed = |i: usize| u16::from_be_bytes([bytes[2 * i], bytes[2 * i + 1]]);
    let mut out = [0; 6];
    let mut group = 0;
    for i in 0..26 {
        let upper = packed(i);
        let delta = packed(i + 26).wrapping_sub(upper);
        if i != 0 && (out[group + 1] != upper - 1 || out[group + 2] != delta) {
            group += 3;
            if group >= out.len() {
                return [0; 6];
            }
        }
        if out[group] == 0 {
            out[group] = upper;
            out[group + 2] = delta;
        }
        out[group + 1] = upper;
    }
    out
}

fn locale_id(entry: &LocaleEntry) -> u32 {
    if entry.is_c {
        0
    } else {
        nls::resolve_locale_tag(&entry.bcp47).map_or(0, |t| t.lcid)
    }
}

#[derive(Clone, Copy)]
struct MbDefaults {
    lcid: u32,
    dbcs: i32,
    ranges: [u16; 6],
}

// These values depend only on the resolved page. A different LC_CTYPE
// can override the default LCID, but never its fullwidth encoding.
fn mb_defaults(cp: u32) -> MbDefaults {
    static CACHE: OnceLock<Mutex<HashMap<u32, MbDefaults>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&defaults) = defer_lock(cache).get(&cp) {
        return defaults;
    }
    let defaults = MbDefaults {
        lcid: super::parse_single_locale(&format!(".{cp}"))
            .as_ref()
            .map_or(0, locale_id),
        dbcs: i32::from(cp != 0 && nls::cp_max_char_size(cp) == 2),
        ranges: fullwidth_ranges(cp),
    };
    defer_lock(cache).insert(cp, defaults);
    defaults
}

pub(super) fn make_mbcinfo(cp: u32, ctype: &LocaleEntry) -> Box<MbcInfo> {
    let (mbctype, mbcasemap) = mbcs::codepage_tables(cp);
    let defaults = mb_defaults(cp);
    let mblcid = if cp == ctype.cp {
        locale_id(ctype)
    } else {
        // _setmbcp does not change LC_CTYPE. Use the same standalone
        // .codepage resolution as setlocale when the code pages differ.
        defaults.lcid
    };
    Box::new(MbcInfo {
        refs: AtomicI32::new(1),
        mbcodepage: cp,
        ismbcodepage: defaults.dbcs,
        mblcid,
        mbulinfo: defaults.ranges,
        mbctype,
        mbcasemap,
        padding: [0; 3],
    })
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LocaleId {
    language: u16,
    country: u16,
    codepage: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Category {
    name: *const u8,
    wide: *const u16,
    refs: *mut i32,
    wide_refs: *mut i32,
}

#[repr(C)]
struct ThreadLocale {
    refs: AtomicI32,
    codepage: u32,
    collate_cp: u32,
    handles: [u32; 6],
    ids: [LocaleId; 6],
    categories: [Category; 6],
    clike: i32,
    max_char_size: i32,
    lconv_refs: *mut i32,
    numeric_refs: *mut i32,
    monetary_refs: *mut i32,
    lconv: *const Lconv,
    ctype_refs: *mut i32,
    ctype1: *const u16,
    pctype: *const u16,
    lower: *const u8,
    upper: *const u8,
    time: *mut c_void,
    // VC8 through VC10 use the prefix ending immediately before this field.
    locale_names: [*const u16; 6],
}

const _: () = {
    assert!(size_of::<MbcInfo>() == 544);
    assert!(offset_of!(MbcInfo, mbctype) == 28);
    assert!(offset_of!(MbcInfo, mbcasemap) == 285);
    assert!(offset_of!(ThreadLocale, categories) == 72);
    assert!(offset_of!(ThreadLocale, max_char_size) == 268);
    assert!(offset_of!(ThreadLocale, lconv) == 296);
    assert!(offset_of!(ThreadLocale, pctype) == 320);
    assert!(offset_of!(ThreadLocale, time) == 344);
    assert!(offset_of!(ThreadLocale, locale_names) == 352);
    assert!(size_of::<ThreadLocale>() == 400);
};

const COLLATE: usize = (LC_COLLATE - 1) as usize;
const CTYPE: usize = (LC_CTYPE - 1) as usize;
const MONEY: usize = (LC_MONETARY - 1) as usize;
const NUMERIC: usize = (LC_NUMERIC - 1) as usize;
const TIME: usize = (LC_TIME - 1) as usize;

struct Name {
    entry: LocaleEntry,
    text: Box<[u8]>,
    refs: AtomicI32,
    wide_refs: AtomicI32,
    data_refs: AtomicI32,
}

impl Name {
    fn new(entry: &LocaleEntry) -> Self {
        let mut text = super::encode_in_cp(&entry.crt_name, entry.cp);
        text.push(0);
        Self {
            entry: entry.clone(),
            text: text.into_boxed_slice(),
            refs: AtomicI32::new(0),
            wide_refs: AtomicI32::new(0),
            data_refs: AtomicI32::new(0),
        }
    }
}

// The snapshot owns a CRT heap block with a version-dependent header.
struct Calendar {
    block: *mut c_void,
    refs: *mut i32,
}

// The heap allocation stays alive for the lifetime of its Arc. It contains
// immutable string tables and one aligned, atomically updated reference count.
unsafe impl Send for Calendar {}
unsafe impl Sync for Calendar {}

impl Calendar {
    fn new(entry: &LocaleEntry, version: u16) -> Option<Arc<Self>> {
        // The C table is shared by every locale within a particular CRT.
        static C: Mutex<[Weak<Calendar>; 6]> = Mutex::new([const { Weak::new() }; 6]);
        if !entry.is_c {
            return Self::allocate(entry, version);
        }
        let mut tables = defer_lock(&C);
        let slot = &mut tables[profile_index(version)?];
        if let Some(existing) = slot.upgrade() {
            return Some(existing);
        }
        let table = Self::allocate(entry, version)?;
        *slot = Arc::downgrade(&table);
        Some(table)
    }

    fn allocate(entry: &LocaleEntry, version: u16) -> Option<Arc<Self>> {
        let names = super::time_names_for_entry(entry);
        unsafe {
            let (block, offset) = if version >= 110 {
                (crate::ucrt::time::time_snapshot(names), 348)
            } else {
                (crate::msvcrt::lctime::locale_snapshot(names, version), 352)
            };
            if block.is_null() {
                return None;
            }
            // Every locinfo owner increments even the shared C table, whose
            // initial counter is -1. Standalone _Gettnames copies are separate.
            let refs = block.cast::<u8>().add(offset).cast::<i32>();
            refs.write_unaligned(if entry.is_c { -1 } else { 0 });
            Some(Arc::new(Self { block, refs }))
        }
    }
}

impl Drop for Calendar {
    fn drop(&mut self) {
        unsafe { crate::heap::free(self.block) };
    }
}

// These fields reference either stable interned tables or storage owned by
// this snapshot. Only the reference counters change after publication.
struct LocaleData {
    view: ThreadLocale,
    names: [Arc<Name>; 5],
    lconv_refs: Arc<AtomicI32>,
    calendar: Arc<Calendar>,
}

unsafe impl Send for LocaleData {}
unsafe impl Sync for LocaleData {}

// A caller may release an intermediate _get_current_locale() while keeping a
// still earlier snapshot. Unchanged categories in that first snapshot stay
// shared across successive category changes, even once the intermediate
// locinfo is gone. Weak links let discarded fields be released immediately.
struct Previous {
    names: [Weak<Name>; 5],
    lconv_refs: Weak<AtomicI32>,
    calendar: Weak<Calendar>,
}

impl LocaleData {
    fn previous(&self) -> Previous {
        Previous {
            names: self.names.each_ref().map(Arc::downgrade),
            lconv_refs: Arc::downgrade(&self.lconv_refs),
            calendar: Arc::downgrade(&self.calendar),
        }
    }

    fn matches(&self, cats: &[LocaleEntry; 5]) -> bool {
        self.names
            .iter()
            .zip(cats)
            .all(|(name, entry)| name.entry == *entry)
    }

    fn build(cats: &[LocaleEntry; 5], version: u16, old: Option<&Previous>) -> Option<Self> {
        let names: [Arc<Name>; 5] = std::array::from_fn(|i| {
            old.and_then(|prior| prior.names[i].upgrade())
                .filter(|name| name.entry == cats[i])
                .unwrap_or_else(|| Arc::new(Name::new(&cats[i])))
        });
        let same = |i: usize| old.filter(|prior| prior.names[i].as_ptr() == Arc::as_ptr(&names[i]));
        let calendar = same(TIME)
            .and_then(|prior| prior.calendar.upgrade())
            .or_else(|| Calendar::new(&cats[TIME], version))?;
        let lconv_refs = same(MONEY)
            .and(same(NUMERIC))
            .and_then(|prior| prior.lconv_refs.upgrade())
            .unwrap_or_else(|| Arc::new(AtomicI32::new(0)));
        let ctype = &cats[CTYPE];
        let icu = if ctype.is_c {
            String::new()
        } else {
            nls::resolve_locale_tag(&ctype.bcp47)
                .map(|t| t.icu_id)
                .unwrap_or_default()
        };
        let (base, lower, upper) = string::locale_table_ptrs(ctype.cp, &icu);
        let data_refs = |i: usize| {
            if cats[i].is_c {
                null_mut()
            } else {
                names[i].data_refs.as_ptr()
            }
        };
        let mut view = ThreadLocale {
            refs: AtomicI32::new(0),
            codepage: ctype.cp,
            collate_cp: cats[COLLATE].cp,
            handles: [0; 6],
            ids: [LocaleId::default(); 6],
            categories: [Category {
                name: null(),
                wide: null(),
                refs: null_mut(),
                wide_refs: null_mut(),
            }; 6],
            clike: i32::from(!ctype.is_c),
            max_char_size: ctype.max_char_size(),
            lconv_refs: if cats[MONEY].is_c && cats[NUMERIC].is_c {
                null_mut()
            } else {
                lconv_refs.as_ptr()
            },
            numeric_refs: data_refs(NUMERIC),
            monetary_refs: data_refs(MONEY),
            lconv: super::build_lconv(&cats[NUMERIC], &cats[MONEY]),
            ctype_refs: data_refs(CTYPE),
            ctype1: if ctype.is_c { null() } else { base },
            pctype: base.wrapping_add(1),
            lower,
            upper,
            time: calendar.block,
            locale_names: [null(); 6],
        };
        for (i, cat) in cats.iter().enumerate() {
            let idx = i + 1;
            let lcid = locale_id(cat);
            view.handles[idx] = lcid;
            view.ids[idx] = LocaleId {
                language: lcid as u16,
                country: lcid as u16,
                codepage: cat.cp as u16,
            };
            view.categories[idx].name = names[i].text.as_ptr();
            view.categories[idx].refs = names[i].refs.as_ptr();
            if version >= 110 && !cat.is_c {
                view.locale_names[idx] = super::intern_wide_str(&cat.bcp47);
                view.categories[idx].wide_refs = names[i].wide_refs.as_ptr();
            }
        }
        Some(Self {
            view,
            names,
            lconv_refs,
            calendar,
        })
    }

    fn count(&self, delta: i32) {
        self.view.refs.fetch_add(delta, Ordering::Relaxed);
        for cat in &self.names {
            cat.refs.fetch_add(delta, Ordering::Relaxed);
            cat.wide_refs.fetch_add(delta, Ordering::Relaxed);
            cat.data_refs.fetch_add(delta, Ordering::Relaxed);
        }
        self.lconv_refs.fetch_add(delta, Ordering::Relaxed);
        // Both calendar builders return an aligned host allocation.
        // Their reference fields are 4-byte aligned at offsets 348/352.
        unsafe { AtomicI32::from_ptr(self.calendar.refs) }.fetch_add(delta, Ordering::Relaxed);
    }
}

struct LocRef(Arc<LocaleData>);
impl LocRef {
    fn acquire(data: Arc<LocaleData>) -> Self {
        data.count(1);
        Self(data)
    }
}
impl Clone for LocRef {
    fn clone(&self) -> Self {
        Self::acquire(self.0.clone())
    }
}
impl Drop for LocRef {
    fn drop(&mut self) {
        self.0.count(-1);
    }
}

struct MbcRef(Arc<MbcInfo>);
impl Clone for MbcRef {
    fn clone(&self) -> Self {
        self.0.refs.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone())
    }
}
impl Drop for MbcRef {
    fn drop(&mut self) {
        self.0.refs.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) struct LegacyLayout {
    locale: LocRef,
    mbc: MbcRef,
}

impl LegacyLayout {
    pub(super) fn borrow_locinfo(&mut self, source: &LegacyLayout) {
        self.locale = source.locale.clone();
    }

    pub(crate) fn pointers(&self) -> (*mut c_void, *mut c_void) {
        (
            ptr::from_ref(&self.locale.0.view).cast_mut().cast(),
            Arc::as_ptr(&self.mbc.0).cast_mut().cast(),
        )
    }
}

// A process locale has a global owner and one view for each thread that
// acquired it. Private modes keep only the thread view. A category change
// can retain shared fields through another live snapshot without pinning
// discarded locales in a process-wide map.
struct Current {
    locale: Option<LocRef>,
    mbc: Option<MbcRef>,
    previous: Option<Previous>,
}

impl Current {
    const fn empty() -> Self {
        Self {
            locale: None,
            mbc: None,
            previous: None,
        }
    }

    fn release(&mut self, locale: bool) {
        if locale {
            if let Some(old) = self.locale.take() {
                self.previous = Some(old.0.previous());
            }
        } else {
            self.mbc = None;
        }
    }

    fn snapshot(&mut self, cats: &[LocaleEntry; 5], cp: u32, version: u16) -> Option<LegacyLayout> {
        if self.locale.as_ref().is_none_or(|loc| !loc.0.matches(cats)) {
            self.release(true);
            let data = LocaleData::build(cats, version, self.previous.as_ref())?;
            self.locale = Some(LocRef::acquire(Arc::new(data)));
            self.previous = None;
        }
        if self.mbc.as_ref().is_none_or(|mb| mb.0.mbcodepage != cp) {
            self.mbc = Some(MbcRef(Arc::from(make_mbcinfo(cp, &cats[CTYPE]))));
        }
        Some(LegacyLayout {
            locale: self.locale.clone()?,
            mbc: self.mbc.clone()?,
        })
    }
}

static GLOBAL: Mutex<[Current; 6]> = Mutex::new([const { Current::empty() }; 6]);
thread_local! {
    static LOCAL: RefCell<[Current; 6]> = const { RefCell::new([const { Current::empty() }; 6]) };
}

pub(super) fn update_current(private: bool, locale: bool) {
    if !private {
        for current in defer_lock(&GLOBAL).iter_mut() {
            current.release(locale);
        }
    }
    LOCAL.with(|slots| {
        for current in slots.borrow_mut().iter_mut() {
            current.release(locale);
        }
    });
}

fn profile_index(version: u16) -> Option<usize> {
    Some(match version {
        0 => 0,
        80 => 1,
        90 => 2,
        100 => 3,
        110 => 4,
        120 => 5,
        _ => return None,
    })
}

pub(super) fn new(
    cats: &[LocaleEntry; 5],
    cp: u32,
    version: u16,
    current: bool,
) -> Option<LegacyLayout> {
    let idx = profile_index(version)?;
    if !current {
        let data = LocaleData::build(cats, version, None)?;
        return Some(LegacyLayout {
            locale: LocRef::acquire(Arc::new(data)),
            mbc: MbcRef(Arc::from(make_mbcinfo(cp, &cats[CTYPE]))),
        });
    }
    if super::per_thread_locale() {
        return LOCAL.with(|slots| slots.borrow_mut()[idx].snapshot(cats, cp, version));
    }
    let shared = defer_lock(&GLOBAL)[idx].snapshot(cats, cp, version)?;
    LOCAL.with(|slots| {
        let mut slots = slots.borrow_mut();
        let local = &mut slots[idx];
        local.locale = Some(shared.locale.clone());
        local.mbc = Some(shared.mbc.clone());
        local.previous = None;
    });
    Some(shared)
}

macro_rules! creators {
    ($module:ident, $version:literal $(, $wide:ident)?) => {
        pub(crate) mod $module {
            use std::ffi::c_void;

            pub(crate) unsafe extern "win64" fn _create_locale(cat: i32, name: *const u8) -> *mut c_void {
                super::super::create_locale_for(cat, name, $version)
            }
            pub(crate) unsafe extern "win64" fn _get_current_locale() -> *mut c_void {
                super::super::current_locale_for($version)
            }
            $(
                pub(crate) unsafe extern "win64" fn $wide(cat: i32, name: *const u16) -> *mut c_void {
                    super::super::wcreate_locale_for(cat, name, $version)
                }
            )?
        }
    };
}

creators!(msvcrt, 0);
creators!(msvcr80, 80);
creators!(msvcr90, 90);
creators!(msvcr100, 100);
creators!(msvcr110, 110, _wcreate_locale);
creators!(msvcr120, 120, _wcreate_locale);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};
    use crate::ucrt::locale::{self, LC_ALL};

    struct Handle(*mut c_void);
    impl Handle {
        fn pair(&self) -> [*const u8; 2] {
            assert!(!self.0.is_null());
            unsafe { self.0.cast::<[*const u8; 2]>().read_unaligned() }
        }
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { locale::_free_locale(self.0) };
        }
    }

    // Use byte offsets from the x64 C headers, independently of the Rust
    // field order, including for a view copied to an unaligned guest address.
    unsafe fn at<T: Copy>(base: *const u8, offset: usize) -> T {
        base.add(offset).cast::<T>().read_unaligned()
    }

    #[test]
    fn fullwidth_ranges_describe_both_big5_segments_and_locale_specific_ids() {
        for (name, cp, lcid, ranges) in [
            ("ja-JP.932", 932, 0x411, [0x8260, 0x8279, 0x21, 0, 0, 0]),
            ("zh-CN.936", 936, 0x804, [0xa3c1, 0xa3da, 0x20, 0, 0, 0]),
            ("ko-KR.949", 949, 0x412, [0xa3c1, 0xa3da, 0x20, 0, 0, 0]),
            (
                "zh-TW.950",
                950,
                0x404,
                [0xa2cf, 0xa2e4, 0x1a, 0xa2e5, 0xa2e8, 0x5b],
            ),
            ("de-DE.1252", 1252, 0x407, [0; 6]),
            ("en-US.1252", 1252, 0x409, [0; 6]),
        ] {
            let entry = locale::parse_single_locale(name).unwrap();
            let view = make_mbcinfo(cp, &entry);
            assert_eq!(view.mblcid, lcid, "{name}");
            assert_eq!(view.mbulinfo, ranges, "{name}");
        }
    }

    #[test]
    fn named_creators_expose_pre_ucrt_inline_tables_and_time_prefixes() {
        type Create = unsafe extern "win64" fn(i32, *const u8) -> *mut c_void;
        type Current = unsafe extern "win64" fn() -> *mut c_void;
        type Wide = unsafe extern "win64" fn(i32, *const u16) -> *mut c_void;
        macro_rules! profile {
            ($dll:ident, $version:literal) => {
                (
                    concat!(stringify!($dll), ".dll"),
                    $version,
                    $dll::_create_locale as Create,
                    $dll::_get_current_locale as Current,
                )
            };
        }
        unsafe {
            for (dll, ver, create, current) in [
                profile!(msvcrt, 0),
                profile!(msvcr80, 80),
                profile!(msvcr90, 90),
                profile!(msvcr100, 100),
                profile!(msvcr110, 110),
                profile!(msvcr120, 120),
            ] {
                let release = locale::_free_locale as *const ();
                assert_eq!(
                    crate::lookup(dll, "_create_locale"),
                    Some(create as *const ()),
                    "{dll}"
                );
                assert_eq!(
                    crate::lookup(dll, "_get_current_locale"),
                    Some(current as *const ())
                );
                assert_eq!(crate::lookup(dll, "_free_locale"), Some(release));
                if ver >= 80 {
                    assert_eq!(
                        crate::lookup(dll, "__create_locale"),
                        Some(create as *const ())
                    );
                    assert_eq!(
                        crate::lookup(dll, "__get_current_locale"),
                        Some(current as *const ())
                    );
                    assert_eq!(crate::lookup(dll, "__free_locale"), Some(release));
                }
                assert!(create(6, b"C\0".as_ptr()).is_null());
                assert!(create(2, null()).is_null());
                let japanese = Handle(create(LC_CTYPE, b"Japanese_Japan.932\0".as_ptr()));
                let [info, mbc] = japanese.pair();
                assert_eq!(at::<u32>(info, 0), 1);
                assert_eq!(at::<u32>(info, 4), 932);
                assert_eq!(at::<u32>(info, 8), 0);
                assert_eq!(at::<u32>(info, 20), 0x411);
                assert_eq!(at::<u16>(info, 52), 932);
                assert_eq!(at::<i32>(info, 268), 2);
                assert_eq!(from_ansi(at(info, 104)), "C");
                assert_eq!(
                    from_ansi(at::<*const *const u8>(info, 296).read_unaligned()),
                    "."
                );
                let ctype = at::<*const u16>(info, 320);
                assert_eq!(ctype, at::<*const u16>(info, 312).add(1));
                assert_eq!(ctype.sub(1).read_unaligned(), 0);
                assert_ne!(ctype.add(0x82).read_unaligned() & string::_LEADBYTE, 0);
                assert_eq!(at::<*const u8>(info, 328).add(65).read(), b'a');
                assert_eq!(at::<*const u8>(info, 336).add(98).read(), b'B');
                let time = at::<*const u8>(info, 344);
                let first = at::<*const u8>(time, 0);
                assert_eq!(
                    first,
                    time.add(if matches!(ver, 80 | 90) { 356 } else { 704 })
                );
                assert_eq!(from_ansi(first), "Sun");
                assert_eq!(at::<i32>(time, if ver >= 110 { 344 } else { 348 }), 1);
                if ver >= 110 {
                    assert_eq!(from_wide(at(info, 368)), "ja-JP");
                }
                assert_eq!(at::<[u32; 4]>(mbc, 0), [1, 932, 1, 0x411]);
                assert_eq!(at::<[u16; 3]>(mbc, 16), [0x8260, 0x8279, 0x21]);
                assert_ne!(at::<u8>(mbc, 28 + 0x83) & 4, 0);
                assert_eq!(at::<u8>(mbc, 285 + 65), b'a');
                let mut packed = [0xcdu8; 18];
                let view = packed.as_mut_ptr().add(1).cast::<c_void>();
                ptr::copy_nonoverlapping(japanese.0.cast::<u8>(), view.cast(), 16);
                assert_eq!(locale::___mb_cur_max_l_func(view), 2);
                assert_ne!(locale::_ismbbkana_l(0xa6, view), 0);
                assert_eq!((packed[0], packed[17]), (0xcd, 0xcd));
            }
            for (dll, create) in [
                ("msvcr110.dll", msvcr110::_wcreate_locale as Wide),
                ("msvcr120.dll", msvcr120::_wcreate_locale as Wide),
            ] {
                assert_eq!(
                    crate::lookup(dll, "_wcreate_locale"),
                    Some(create as *const ())
                );
                let name = to_wide_z("German_Germany.1252");
                let de = Handle(create(LC_NUMERIC, name.as_ptr()));
                let [info, _] = de.pair();
                assert_eq!(at::<u32>(info, 4), 0);
                assert_eq!(
                    from_ansi(at::<*const *const u8>(info, 296).read_unaligned()),
                    ","
                );
                assert_eq!(from_wide(at(info, 384)), "de-DE");
            }
        }
    }

    #[test]
    fn snapshots_share_unmodified_categories_and_detach_changed_code_pages() {
        struct Restore(String, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                locale::apply_setlocale(LC_ALL, Some(&self.0)).unwrap();
                unsafe { locale::_setmbcp(self.1) };
            }
        }
        unsafe {
            let _restore = Restore(
                locale::apply_setlocale(LC_ALL, None).unwrap(),
                locale::_getmbcp(),
            );
            locale::apply_setlocale(LC_ALL, Some("C")).unwrap();
            assert_eq!(locale::_setmbcp(1252), 0);
            let a = Handle(msvcr90::_get_current_locale());
            let b = Handle(msvcr90::_get_current_locale());
            let [info, mb] = a.pair();
            assert_eq!(a.pair(), b.pair());
            assert_eq!(at::<i32>(info, 0), 4);
            assert_eq!(at::<u32>(mb, 4), 1252);
            drop(a);
            assert_eq!(at::<i32>(info, 0), 3);
            assert_eq!(locale::_setmbcp(932), 0);
            let c = Handle(msvcr90::_get_current_locale());
            assert_eq!(c.pair()[0], info);
            assert_ne!(c.pair()[1], mb);
            assert_eq!(at::<i32>(mb, 0), 1);
            assert_eq!(at::<u32>(mb, 4), 1252);
            assert_eq!(locale::mbcs_cp(c.0), 932);
            locale::apply_setlocale(LC_ALL, Some("English_United States.1252")).unwrap();
            assert_eq!(at::<i32>(info, 0), 2);
            assert_eq!(from_ansi(at(info, 136)), "C");
            drop(b);
            drop(c);

            let english = Handle(msvcr90::_get_current_locale());
            let [one, _] = english.pair();
            locale::apply_setlocale(LC_COLLATE, Some("C")).unwrap();
            let changed = Handle(msvcr90::_get_current_locale());
            let [two, _] = changed.pair();
            assert_ne!(one, two);
            assert_eq!(at::<i32>(one, 0), 1);
            assert_eq!(at::<i32>(two, 0), 3);
            assert_eq!((at::<u32>(one, 8), at::<u32>(two, 8)), (1252, 0));
            assert_ne!(at::<usize>(one, 104), at::<usize>(two, 104));
            for i in 2..=5 {
                let name_offset = 72 + 32 * i;
                assert_eq!(at::<usize>(one, name_offset), at::<usize>(two, name_offset));
                let refs = at::<*const i32>(one, name_offset + 16);
                assert_eq!(refs, at(two, name_offset + 16));
                assert_eq!(refs.read_unaligned(), 4);
            }
            for offset in [272, 280, 288, 304] {
                let refs = at::<*const i32>(one, offset);
                assert_eq!(refs, at(two, offset));
                assert_eq!(refs.read_unaligned(), 4);
            }
            let calendar = at::<*const u8>(one, 344);
            assert_eq!(calendar, at(two, 344));
            assert_eq!(at::<i32>(calendar, 352), 4);
            drop(changed);
            assert_eq!(at::<i32>(calendar, 352), 3);

            // Keep the first handle only. Every intermediate locinfo can now
            // die before we make a new snapshot, but unchanged fields still
            // have to point into the first snapshot's shared categories.
            for cat in [LC_CTYPE, LC_MONETARY, LC_NUMERIC, LC_TIME] {
                locale::apply_setlocale(cat, Some("C")).unwrap();
                let next = Handle(msvcr90::_get_current_locale());
                let [now, _] = next.pair();
                for i in 1..=5 {
                    let offset = 72 + 32 * i;
                    let first_name = at::<*const u8>(one, offset);
                    let name = at::<*const u8>(now, offset);
                    let refs = at::<*const i32>(now, offset + 16);
                    if i <= cat as usize {
                        assert_ne!(first_name, name);
                        assert_eq!(from_ansi(name), "C");
                        assert_eq!(refs.read_unaligned(), 3);
                    } else {
                        assert_eq!(first_name, name);
                        assert_eq!(refs.read_unaligned(), 4);
                    }
                }
                assert_eq!(at::<i32>(now, 264), 0);
                assert!(at::<*const i32>(now, 304).is_null());
                assert_eq!(at::<*const i32>(now, 272).is_null(), cat >= LC_NUMERIC);
                assert_eq!(at::<*const i32>(now, 280).is_null(), cat >= LC_NUMERIC);
                assert_eq!(at::<*const i32>(now, 288).is_null(), cat >= LC_MONETARY);
                let time = at::<*const u8>(now, 344);
                if cat < LC_TIME {
                    assert_eq!(time, calendar);
                    assert_eq!(at::<i32>(calendar, 352), 4);
                } else {
                    assert_ne!(time, calendar);
                    assert_eq!(at::<i32>(calendar, 352), 1);
                    assert_eq!(at::<i32>(time, 352), 2);
                }
            }
        }
    }

    #[test]
    fn private_snapshots_outlive_the_thread_that_created_them() {
        let initial = locale::apply_setlocale(LC_ALL, None);
        let initial_cp = unsafe { locale::_getmbcp() };
        for disable in [false, true] {
            let raw = std::thread::spawn(move || unsafe {
                assert_eq!(locale::_configthreadlocale(1), 2);
                locale::apply_setlocale(LC_ALL, Some("Japanese_Japan.932")).unwrap();
                assert_eq!(locale::_setmbcp(932), 0);
                let owner = msvcr120::_get_current_locale();
                assert!(!owner.is_null());
                if disable {
                    assert_eq!(locale::_configthreadlocale(2), 1);
                }
                owner as usize
            })
            .join()
            .unwrap();
            let snapshot = Handle(raw as *mut c_void);
            let [info, mb] = snapshot.pair();
            unsafe {
                assert_eq!(at::<[u32; 3]>(info, 0), [1, 932, 932]);
                assert_eq!(at::<[u32; 4]>(mb, 0), [1, 932, 1, 0x411]);
                assert_eq!(at::<i32>(at(info, 344), 348), 1);
                assert_eq!(from_wide(at(info, 368)), "ja-JP");
                assert_ne!(locale::_ismbbkana_l(0xa6, snapshot.0), 0);
                assert_eq!(locale::_getmbcp(), initial_cp);
            }
            assert_eq!(locale::apply_setlocale(LC_ALL, None), initial);
        }
    }
}
