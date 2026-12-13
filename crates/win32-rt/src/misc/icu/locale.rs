// Windows contracts from Wine 12.0-rc2 dlls/icu/icu.spec (Wine project
// authors, LGPL-2.1-or-later) and include/icu.h (Copyright © 2016-2025
// Unicode, Inc., Unicode-3.0). Default locale and bundle behavior follow
// libs/icucommon/{locid,locdispnames,uloc,uresbund}.cpp, Richard Gillam, Alan Liu and
// others. Copyright © 1997-2016 IBM and others, © 2016 and later Unicode,
// Inc. and others. Unicode-DFS-2016. See NOTICE.txt for the ICU licenses.
// These are native adapters to Apple ICU.
//
// A UVersionInfo parameter decays to a pointer despite the spec's "long".
// ICU's UBool is a signed byte. Its integer enums are 32 bits.
use super::*;
use std::ptr::{null, null_mut};

use super::{optional_name as optional, required_name as required, with_status as call};

// Wine's libs/icucommon/locid.cpp interns the normalized name of each
// default locale, keeping pointers returned by uloc_getDefault valid across
// subsequent changes. Keep that state here. Setting Apple's process default
// would affect other clients of libicucore, including the host UI.
#[derive(Default)]
struct LocaleDefaults {
    names: std::collections::HashSet<std::sync::Arc<CString>>,
    active: Option<std::sync::Arc<CString>>,
}

fn locale_defaults() -> &'static Mutex<LocaleDefaults> {
    static DEFAULTS: OnceLock<Mutex<LocaleDefaults>> = OnceLock::new();
    DEFAULTS.get_or_init(Mutex::default)
}

// Use only for arguments for which null means "the current default".
// An explicit empty string selects root. Preserve native null behavior
// until a guest changes its default.
pub(super) unsafe fn optional_locale(locale: *const c_char) -> Result<*const c_char, i32> {
    if !locale.is_null() {
        return required(locale);
    }
    let state = locale_defaults().lock().unwrap_or_else(|e| e.into_inner());
    Ok(state.active.as_ref().map_or(null(), |name| name.as_ptr()))
}

pub(super) unsafe fn set_default_locale(locale: *const c_char) -> Result<(), i32> {
    if locale.is_null() {
        // A null setter restores the system default, even after an override.
        locale_defaults()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active = None;
        return Ok(());
    }
    let get_name = icu_sym!("uloc_getName", Subtags).ok_or(U_UNSUPPORTED_ERROR)?;
    let mut input = checked_text_input(locale, -1)?;
    input
        .try_reserve(1)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    input.push(0);
    let mut err = 0;
    let n = get_name(input.as_ptr(), null_mut(), 0, &mut err);
    if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
        // uloc_setDefault discards the internal normalization status and
        // keeps the old default if locale_set_default_internal failed.
        return Ok(());
    }
    let cap = n
        .checked_add(1)
        .filter(|&n| n > 0)
        .ok_or(U_INDEX_OUTOFBOUNDS_ERROR)?;
    let mut buffer = Vec::<u8>::new();
    buffer
        .try_reserve_exact(cap as usize)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    buffer.resize(cap as usize, 0);
    err = 0;
    let len = get_name(input.as_ptr(), buffer.as_mut_ptr().cast(), cap, &mut err);
    if u_failure(err) || len != n {
        return Ok(());
    }
    let name = CString::from_vec_with_nul(buffer).map_err(|_| U_INVALID_FORMAT_ERROR)?;
    let mut state = locale_defaults().lock().unwrap_or_else(|e| e.into_inner());
    let retained = if let Some(known) = state.names.get(&name) {
        known.clone()
    } else {
        state
            .names
            .try_reserve(1)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        let retained = std::sync::Arc::new(name);
        state.names.insert(retained.clone());
        retained
    };
    state.active = Some(retained);
    Ok(())
}

// uloc_getDisplay* copies a prefix on overflow, uldn_* may leave all
// destination units untouched and ulocdata_* can truncate without an error.
// Preserve these differences even at odd guest addresses. Start small and
// retry only if the returned length needs more space in the caller's buffer.
unsafe fn display_output(
    dest: *mut u16,
    cap: i32,
    err: &mut i32,
    mut format: impl FnMut(*mut u16, i32, *mut i32) -> i32,
) -> Result<i32, i32> {
    use std::mem::MaybeUninit;
    output(dest, cap)?;
    if cap == 0 {
        return Ok(format(null_mut(), 0, err));
    }
    require(text_span(dest, cap as usize, false))?;
    let bytes = dest.cast::<MaybeUninit<u8>>();
    let mut size = cap.min(96);
    let incoming = *err;
    let mut tmp = Vec::<MaybeUninit<u16>>::new();
    loop {
        tmp.try_reserve_exact(size as usize)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        let buf = tmp.as_mut_ptr().cast::<MaybeUninit<u8>>();
        let len = size as usize * 2;
        std::ptr::copy_nonoverlapping(bytes, buf, len);
        *err = incoming;
        let n = format(buf.cast(), size, err);
        if size < cap && n >= size && (!u_failure(*err) || *err == U_BUFFER_OVERFLOW_ERROR) {
            size = cap.min(n.saturating_add(1));
            continue;
        }
        std::ptr::copy_nonoverlapping(buf, bytes, len);
        return Ok(n);
    }
}

// uenum_open*StringsEnumeration borrows both the array and its strings
// until close. Own aligned, terminated copies with stable allocations.
struct StringList<T> {
    strings: Vec<Vec<T>>,
    pointers: Vec<*const T>,
}

// SAFETY: Each pointer references one of the owned, immutable vectors.
// Moving this list does not move any of those allocations.
unsafe impl<T: Send> Send for StringList<T> {}

impl<T: Copy + Default + PartialEq> StringList<T> {
    unsafe fn read(src: *const *const T, count: i32) -> Result<Self, i32> {
        if count < 0 || !text_span(src, count as usize, false) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let mut list = Self {
            strings: Vec::new(),
            pointers: Vec::new(),
        };
        list.strings
            .try_reserve_exact(count as usize)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        list.pointers
            .try_reserve_exact(count as usize)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        for i in 0..count as usize {
            let mut string = checked_text_input(src.add(i).read_unaligned(), -1)?;
            string
                .try_reserve(1)
                .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
            string.push(T::default());
            list.pointers.push(string.as_ptr());
            list.strings.push(string);
        }
        Ok(list)
    }
}

pub unsafe extern "win64" fn uenum_openCharStringsEnumeration(
    strings: *const *const c_char,
    count: i32,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        // ICU's constructors return null without changing the
        // incoming status for a negative count or missing nonempty array.
        if count < 0 || (count > 0 && strings.is_null()) {
            return Ok(null_mut());
        }
        let open = icu_sym!(
            "uenum_openCharStringsEnumeration",
            unsafe extern "C" fn(*const *const c_char, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let list = StringList::read(strings, count)?;
        let en = open(list.pointers.as_ptr(), count, err);
        Ok(register_pinned_enum(en, *err, list))
    })
}

pub unsafe extern "win64" fn uenum_openUCharStringsEnumeration(
    strings: *const *const u16,
    count: i32,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        // ICU's constructors return null without changing the
        // incoming status for a negative count or missing nonempty array.
        if count < 0 || (count > 0 && strings.is_null()) {
            return Ok(null_mut());
        }
        let open = icu_sym!(
            "uenum_openUCharStringsEnumeration",
            unsafe extern "C" fn(*const *const u16, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let list = StringList::read(strings, count)?;
        let en = open(list.pointers.as_ptr(), count, err);
        Ok(register_pinned_enum(en, *err, list))
    })
}

pub unsafe extern "win64" fn uloc_openAvailableByType(kind: i32, status: *mut i32) -> *mut c_void {
    call(status, null_mut(), |err| {
        if !(0..=2).contains(&kind) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let open = icu_sym!(
            "uloc_openAvailableByType",
            unsafe extern "C" fn(i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(open(kind, err), *err))
    })
}

pub unsafe extern "win64" fn uloc_openKeywords(
    locale: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        let open = icu_sym!(
            "uloc_openKeywords",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        // No keywords is a successful null result.
        Ok(register_enum(open(optional_locale(locale)?, err), *err))
    })
}

unsafe fn negotiate(
    dest: *mut c_char,
    cap: i32,
    result: *mut i32,
    available: *mut c_void,
    err: &mut i32,
    select: impl FnOnce(*mut c_void, *mut i32, *mut i32) -> i32,
) -> Result<i32, i32> {
    output(dest, cap)?;
    optional_output(result)?;
    let mut found = -1;
    let len =
        with_enum(available, |en| select(en, &mut found, err)).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
    if found != -1 && !result.is_null() {
        result.write_unaligned(found);
    }
    Ok(len)
}

pub unsafe extern "win64" fn uloc_acceptLanguage(
    dest: *mut c_char,
    cap: i32,
    result: *mut i32,
    accept: *const *const c_char,
    count: i32,
    available: *mut c_void,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let select = icu_sym!(
            "uloc_acceptLanguage",
            unsafe extern "C" fn(
                *mut c_char,
                i32,
                *mut i32,
                *const *const c_char,
                i32,
                *mut c_void,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let list = StringList::read(accept, count)?;
        negotiate(dest, cap, result, available, err, |en, out, code| {
            select(dest, cap, out, list.pointers.as_ptr(), count, en, code)
        })
    })
}

pub unsafe extern "win64" fn uloc_acceptLanguageFromHTTP(
    dest: *mut c_char,
    cap: i32,
    result: *mut i32,
    header: *const c_char,
    available: *mut c_void,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let select = icu_sym!(
            "uloc_acceptLanguageFromHTTP",
            unsafe extern "C" fn(
                *mut c_char,
                i32,
                *mut i32,
                *const c_char,
                *mut c_void,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let header = required(header)?;
        negotiate(dest, cap, result, available, err, |en, out, code| {
            select(dest, cap, out, header, en, code)
        })
    })
}

type Subtags = unsafe extern "C" fn(*const c_char, *mut c_char, i32, *mut i32) -> i32;

unsafe fn subtags(
    transform: Option<Subtags>,
    locale: *const c_char,
    dest: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let transform = transform.ok_or(U_UNSUPPORTED_ERROR)?;
        output(dest, cap)?;
        let n = transform(optional_locale(locale)?, dest, cap, err);
        // The pinned loclikely.cpp returns -1 if the transform itself
        // fails, even on Apple versions that return zero for bad input.
        Ok(if u_failure(*err) && *err != U_BUFFER_OVERFLOW_ERROR {
            -1
        } else {
            n
        })
    })
}

pub unsafe extern "win64" fn uloc_addLikelySubtags(
    locale: *const c_char,
    dest: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    subtags(
        icu_sym!("uloc_addLikelySubtags", Subtags),
        locale,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_minimizeSubtags(
    locale: *const c_char,
    dest: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    subtags(
        icu_sym!("uloc_minimizeSubtags", Subtags),
        locale,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getKeywordValue(
    locale: *const c_char,
    keyword: *const c_char,
    dest: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = icu_sym!(
            "uloc_getKeywordValue",
            unsafe extern "C" fn(*const c_char, *const c_char, *mut c_char, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        output(dest, cap)?;
        // A missing locale has no keyword data (uloc.cpp). More
        // recent ICU versions can reject a null locale instead.
        if locale.is_null() {
            return Ok(write_cstr_icu(dest, cap, &[], err));
        }
        Ok(f(required(locale)?, required(keyword)?, dest, cap, err))
    })
}

pub unsafe extern "win64" fn uloc_setKeywordValue(
    keyword: *const c_char,
    value: *const c_char,
    locale: *mut c_char,
    cap: i32,
    status: *mut i32,
) -> i32 {
    // uloc.cpp uses -1 only for a failure already present at entry.
    if text_span(status, 1, true) && u_failure(status.read_unaligned()) {
        return -1;
    }
    call(status, 0, |err| {
        let f = icu_sym!(
            "uloc_setKeywordValue",
            unsafe extern "C" fn(*const c_char, *const c_char, *mut c_char, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        output(locale, cap)?;
        // The input may have length exactly equal to the output capacity.
        // Validate the terminator too before letting ICU inspect the input.
        if cap <= 1 || checked_terminated_len(locale, cap as usize + 1)? > cap as usize {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        Ok(f(required(keyword)?, optional(value)?, locale, cap, err))
    })
}

pub unsafe extern "win64" fn uloc_getISOCountries() -> *const *const c_char {
    icu_sym!(
        "uloc_getISOCountries",
        unsafe extern "C" fn() -> *const *const c_char
    )
    .map_or(null(), |f| f())
}

pub unsafe extern "win64" fn uloc_getISOLanguages() -> *const *const c_char {
    icu_sym!(
        "uloc_getISOLanguages",
        unsafe extern "C" fn() -> *const *const c_char
    )
    .map_or(null(), |f| f())
}

type KeyMap = unsafe extern "C" fn(*const c_char) -> *const c_char;
type TypeMap = unsafe extern "C" fn(*const c_char, *const c_char) -> *const c_char;

pub unsafe extern "win64" fn uloc_toLegacyKey(keyword: *const c_char) -> *const c_char {
    let Ok(keyword) = required(keyword) else {
        return null();
    };
    icu_sym!("uloc_toLegacyKey", KeyMap).map_or(null(), |f| f(keyword))
}

pub unsafe extern "win64" fn uloc_toUnicodeLocaleKey(keyword: *const c_char) -> *const c_char {
    let Ok(keyword) = required(keyword) else {
        return null();
    };
    icu_sym!("uloc_toUnicodeLocaleKey", KeyMap).map_or(null(), |f| f(keyword))
}

pub unsafe extern "win64" fn uloc_toLegacyType(
    keyword: *const c_char,
    value: *const c_char,
) -> *const c_char {
    if required(keyword).is_err() || required(value).is_err() {
        return null();
    }
    icu_sym!("uloc_toLegacyType", TypeMap).map_or(null(), |f| f(keyword, value))
}

pub unsafe extern "win64" fn uloc_toUnicodeLocaleType(
    keyword: *const c_char,
    value: *const c_char,
) -> *const c_char {
    if required(keyword).is_err() || required(value).is_err() {
        return null();
    }
    icu_sym!("uloc_toUnicodeLocaleType", TypeMap).map_or(null(), |f| f(keyword, value))
}

type Orientation = unsafe extern "C" fn(*const c_char, *mut i32) -> i32;

pub unsafe extern "win64" fn uloc_getCharacterOrientation(
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    call(status, 4, |err| {
        let f = icu_sym!("uloc_getCharacterOrientation", Orientation).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(optional_locale(locale)?, err))
    })
}

pub unsafe extern "win64" fn uloc_getLineOrientation(
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    call(status, 4, |err| {
        let f = icu_sym!("uloc_getLineOrientation", Orientation).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(optional_locale(locale)?, err))
    })
}

type DisplayName =
    unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32;

unsafe fn display_name(
    func: Option<DisplayName>,
    locale: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = func.ok_or(U_UNSUPPORTED_ERROR)?;
        let locale = optional_locale(locale)?;
        let language = optional_locale(language)?;
        display_output(dest, cap, err, |d, n, e| f(locale, language, d, n, e))
    })
}

pub unsafe extern "win64" fn uloc_getDisplayLanguage(
    locale: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    display_name(
        icu_sym!("uloc_getDisplayLanguage", DisplayName),
        locale,
        language,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getDisplayCountry(
    locale: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let get = icu_sym!("uloc_getDisplayCountry", DisplayName).ok_or(U_UNSUPPORTED_ERROR)?;
        let locale = optional_locale(locale)?;
        let language = optional_locale(language)?;
        output(dest, cap)?;

        // Apple's region substitutions can dereference a null destination on
        // preflight (zh_Hant_TW displayed in ja) and omit the short prefix.
        // Ask for the full name in aligned storage, then follow the component
        // copy and termination contract in ICU's locdispnames.cpp.
        let incoming = *err;
        let mut buf = [0u16; 96];
        let n = get(locale, language, buf.as_mut_ptr(), buf.len() as i32, err);
        if u_failure(*err) && *err != U_BUFFER_OVERFLOW_ERROR {
            return Ok(n);
        }
        if let Some(text) = buf.get(..n as usize) {
            return Ok(write_u16_icu(dest, cap, text, err));
        }
        let size = n
            .checked_add(1)
            .filter(|&size| size > 0)
            .ok_or(U_INDEX_OUTOFBOUNDS_ERROR)?;
        let mut full = Vec::new();
        full.try_reserve_exact(size as usize)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        full.resize(size as usize, 0);
        *err = incoming;
        let count = get(locale, language, full.as_mut_ptr(), size, err);
        if u_failure(*err) {
            return Ok(count);
        }
        let text = full.get(..count as usize).ok_or(U_INTERNAL_PROGRAM_ERROR)?;
        Ok(write_u16_icu(dest, cap, text, err))
    })
}

pub unsafe extern "win64" fn uloc_getDisplayScript(
    locale: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    display_name(
        icu_sym!("uloc_getDisplayScript", DisplayName),
        locale,
        language,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getDisplayVariant(
    locale: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    display_name(
        icu_sym!("uloc_getDisplayVariant", DisplayName),
        locale,
        language,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getDisplayName(
    locale: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    display_name(
        icu_sym!("uloc_getDisplayName", DisplayName),
        locale,
        language,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uloc_getDisplayKeyword(
    keyword: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = icu_sym!("uloc_getDisplayKeyword", DisplayName).ok_or(U_UNSUPPORTED_ERROR)?;
        let keyword = required(keyword)?;
        let language = optional_locale(language)?;
        display_output(dest, cap, err, |d, n, e| f(keyword, language, d, n, e))
    })
}

pub unsafe extern "win64" fn uloc_getDisplayKeywordValue(
    locale: *const c_char,
    keyword: *const c_char,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = icu_sym!(
            "uloc_getDisplayKeywordValue",
            unsafe extern "C" fn(
                *const c_char,
                *const c_char,
                *const c_char,
                *mut u16,
                i32,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        // The keyword lookup treats a missing source as having no
        // keywords. Only the display language defaults to the active one.
        let locale = optional(locale)?;
        let keyword = required(keyword)?;
        let language = optional_locale(language)?;
        display_output(dest, cap, err, |d, n, e| {
            f(locale, keyword, language, d, n, e)
        })
    })
}

// Region and gender instances are immutable ICU singletons. Intern each
// native identity once so code and numeric region lookups compare equal.
// Guest handles are opaque, never raw addresses of the C++ objects.
#[derive(Copy, Clone, Eq, PartialEq)]
enum Singleton {
    Region,
    Gender,
}

type Singletons = HashMap<usize, (Singleton, usize)>;

fn singletons() -> &'static Mutex<Singletons> {
    static OBJECTS: OnceLock<Mutex<Singletons>> = OnceLock::new();
    OBJECTS.get_or_init(Mutex::default)
}

impl Singleton {
    fn intern(self, ptr: *const c_void) -> *const c_void {
        if ptr.is_null() {
            return null();
        }
        let mut objects = singletons().lock().unwrap_or_else(|e| e.into_inner());
        let object = (self, ptr as usize);
        if let Some((&key, _)) = objects.iter().find(|(_, entry)| **entry == object) {
            return key as *const c_void;
        }
        let handle = next_fallback_handle();
        objects.insert(handle as usize, object);
        handle
    }

    fn resolve(self, handle: *const c_void) -> Result<*const c_void, i32> {
        let objects = singletons().lock().unwrap_or_else(|e| e.into_inner());
        let &(kind, ptr) = objects
            .get(&(handle as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        if kind != self {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        Ok(ptr as *const c_void)
    }
}

pub unsafe extern "win64" fn ugender_getInstance(
    locale: *const c_char,
    status: *mut i32,
) -> *const c_void {
    call(status, null(), |err| {
        let f = icu_sym!(
            "ugender_getInstance",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *const c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(Singleton::Gender.intern(f(optional_locale(locale)?, err)))
    })
}

pub unsafe extern "win64" fn ugender_getListGender(
    info: *const c_void,
    genders: *const i32,
    size: i32,
    status: *mut i32,
) -> i32 {
    call(status, 2, |err| {
        let f = icu_sym!(
            "ugender_getListGender",
            unsafe extern "C" fn(*const c_void, *const i32, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let info = Singleton::Gender.resolve(info)?;
        if size < 0 {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let genders = checked_text_input(genders, size)?;
        if genders.iter().any(|g| !(0..=2).contains(g)) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        Ok(f(info, genders.as_ptr(), size, err))
    })
}

pub unsafe extern "win64" fn uregion_getRegionFromCode(
    code: *const c_char,
    status: *mut i32,
) -> *const c_void {
    call(status, null(), |err| {
        let f = icu_sym!(
            "uregion_getRegionFromCode",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *const c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(Singleton::Region.intern(f(required(code)?, err)))
    })
}

pub unsafe extern "win64" fn uregion_getRegionFromNumericCode(
    code: i32,
    status: *mut i32,
) -> *const c_void {
    call(status, null(), |err| {
        let f = icu_sym!(
            "uregion_getRegionFromNumericCode",
            unsafe extern "C" fn(i32, *mut i32) -> *const c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(Singleton::Region.intern(f(code, err)))
    })
}

pub unsafe extern "win64" fn uregion_getRegionCode(region: *const c_void) -> *const c_char {
    let Ok(region) = Singleton::Region.resolve(region) else {
        return null();
    };
    icu_sym!(
        "uregion_getRegionCode",
        unsafe extern "C" fn(*const c_void) -> *const c_char
    )
    .map_or(null(), |f| f(region))
}

pub unsafe extern "win64" fn uregion_getNumericCode(region: *const c_void) -> i32 {
    let Ok(region) = Singleton::Region.resolve(region) else {
        return -1;
    };
    icu_sym!(
        "uregion_getNumericCode",
        unsafe extern "C" fn(*const c_void) -> i32
    )
    .map_or(-1, |f| f(region))
}

pub unsafe extern "win64" fn uregion_getType(region: *const c_void) -> i32 {
    let Ok(region) = Singleton::Region.resolve(region) else {
        return 0;
    };
    icu_sym!(
        "uregion_getType",
        unsafe extern "C" fn(*const c_void) -> i32
    )
    .map_or(0, |f| f(region))
}

pub unsafe extern "win64" fn uregion_getContainingRegion(region: *const c_void) -> *const c_void {
    let Ok(region) = Singleton::Region.resolve(region) else {
        return null();
    };
    icu_sym!(
        "uregion_getContainingRegion",
        unsafe extern "C" fn(*const c_void) -> *const c_void
    )
    .map_or(null(), |f| Singleton::Region.intern(f(region)))
}

pub unsafe extern "win64" fn uregion_getContainingRegionOfType(
    region: *const c_void,
    kind: i32,
) -> *const c_void {
    let Ok(region) = Singleton::Region.resolve(region) else {
        return null();
    };
    if !(0..=6).contains(&kind) {
        return null();
    }
    icu_sym!(
        "uregion_getContainingRegionOfType",
        unsafe extern "C" fn(*const c_void, i32) -> *const c_void
    )
    .map_or(null(), |f| Singleton::Region.intern(f(region, kind)))
}

type RegionPredicate = unsafe extern "C" fn(*const c_void, *const c_void) -> i8;

pub unsafe extern "win64" fn uregion_areEqual(region: *const c_void, other: *const c_void) -> i8 {
    let Ok(region) = Singleton::Region.resolve(region) else {
        return 0;
    };
    let Ok(other) = Singleton::Region.resolve(other) else {
        return 0;
    };
    icu_sym!("uregion_areEqual", RegionPredicate).map_or(0, |f| f(region, other))
}

pub unsafe extern "win64" fn uregion_contains(region: *const c_void, other: *const c_void) -> i8 {
    let Ok(region) = Singleton::Region.resolve(region) else {
        return 0;
    };
    let Ok(other) = Singleton::Region.resolve(other) else {
        return 0;
    };
    icu_sym!("uregion_contains", RegionPredicate).map_or(0, |f| f(region, other))
}

pub unsafe extern "win64" fn uregion_getAvailable(kind: i32, status: *mut i32) -> *mut c_void {
    call(status, null_mut(), |err| {
        if !(0..=6).contains(&kind) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let f = icu_sym!(
            "uregion_getAvailable",
            unsafe extern "C" fn(i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(f(kind, err), *err))
    })
}

pub unsafe extern "win64" fn uregion_getContainedRegionsOfType(
    region: *const c_void,
    kind: i32,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        let region = Singleton::Region.resolve(region)?;
        if !(0..=6).contains(&kind) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let f = icu_sym!(
            "uregion_getContainedRegionsOfType",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(f(region, kind, err), *err))
    })
}

pub unsafe extern "win64" fn uregion_getContainedRegions(
    region: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        let region = Singleton::Region.resolve(region)?;
        let f = icu_sym!(
            "uregion_getContainedRegions",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(f(region, err), *err))
    })
}

pub unsafe extern "win64" fn uregion_getPreferredValues(
    region: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        let region = Singleton::Region.resolve(region)?;
        let f = icu_sym!(
            "uregion_getPreferredValues",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(f(region, err), *err))
    })
}

// Display names, locale data and resources are owned handles. Their
// operations never invoke guest code. Keep a guard until the host call
// returns so a concurrent close cannot free the object being accessed.
#[derive(Copy, Clone, Eq, PartialEq)]
enum Kind {
    Display,
    Data,
    Bundle,
}

type Close = unsafe extern "C" fn(*mut c_void);

struct Owned {
    kind: Kind,
    ptr: usize,
    close: Close,
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.close)(self.ptr as *mut c_void) }
    }
}

type Objects = HashMap<usize, Owned>;

fn objects() -> &'static Mutex<Objects> {
    static OBJECTS: OnceLock<Mutex<Objects>> = OnceLock::new();
    OBJECTS.get_or_init(Mutex::default)
}

impl Kind {
    fn lookup(self, entries: &Objects, handle: *const c_void) -> Result<*mut c_void, i32> {
        entries
            .get(&(handle as usize))
            .filter(|e| e.kind == self)
            .map(|e| e.ptr as *mut c_void)
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)
    }

    fn with<R>(self, handle: *const c_void, op: impl FnOnce(*mut c_void) -> R) -> Result<R, i32> {
        let entries = objects().lock().unwrap_or_else(|e| e.into_inner());
        Ok(op(self.lookup(&entries, handle)?))
    }

    fn adopt(self, ptr: *mut c_void, close: Close, err: i32) -> *mut c_void {
        if ptr.is_null() {
            return null_mut();
        }
        let owned = Owned {
            kind: self,
            ptr: ptr as usize,
            close,
        };
        if u_failure(err) {
            return null_mut();
        }
        let handle = next_fallback_handle();
        objects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(handle as usize, owned);
        handle
    }

    fn close(self, handle: *mut c_void) {
        let mut entries = objects().lock().unwrap_or_else(|e| e.into_inner());
        if self.lookup(&entries, handle).is_ok() {
            entries.remove(&(handle as usize));
        }
    }
}

pub unsafe extern "win64" fn uldn_open(
    locale: *const c_char,
    dialect: i32,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        if !matches!(dialect, 0 | 1) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let close = icu_sym!("uldn_close", Close).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "uldn_open",
            unsafe extern "C" fn(*const c_char, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(Kind::Display.adopt(open(optional_locale(locale)?, dialect, err), close, *err))
    })
}

pub unsafe extern "win64" fn uldn_openForContext(
    locale: *const c_char,
    contexts: *mut i32,
    length: i32,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        if length < 0 {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let mut contexts = checked_text_input(contexts, length)?;
        if contexts
            .iter()
            .any(|&c| !matches!(c, 0..=1 | 0x100..=0x104 | 0x200..=0x201 | 0x300..=0x301))
        {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let close = icu_sym!("uldn_close", Close).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "uldn_openForContext",
            unsafe extern "C" fn(*const c_char, *mut i32, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let ptr = open(optional_locale(locale)?, contexts.as_mut_ptr(), length, err);
        Ok(Kind::Display.adopt(ptr, close, *err))
    })
}

pub unsafe extern "win64" fn uldn_close(ldn: *mut c_void) {
    Kind::Display.close(ldn);
}

pub unsafe extern "win64" fn uldn_getLocale(ldn: *const c_void) -> *const c_char {
    let Some(f) = icu_sym!(
        "uldn_getLocale",
        unsafe extern "C" fn(*const c_void) -> *const c_char
    ) else {
        return null();
    };
    Kind::Display.with(ldn, |h| f(h)).unwrap_or(null())
}

pub unsafe extern "win64" fn uldn_getDialectHandling(ldn: *const c_void) -> i32 {
    let Some(f) = icu_sym!(
        "uldn_getDialectHandling",
        unsafe extern "C" fn(*const c_void) -> i32
    ) else {
        return 0;
    };
    Kind::Display.with(ldn, |h| f(h)).unwrap_or(0)
}

pub unsafe extern "win64" fn uldn_getContext(
    ldn: *const c_void,
    kind: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        if !(0..=3).contains(&kind) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let f = icu_sym!(
            "uldn_getContext",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Display.with(ldn, |h| f(h, kind, err))
    })
}

type ComponentName =
    unsafe extern "C" fn(*const c_void, *const c_char, *mut u16, i32, *mut i32) -> i32;

unsafe fn component(
    func: Option<ComponentName>,
    ldn: *const c_void,
    code: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = func.ok_or(U_UNSUPPORTED_ERROR)?;
        let code = required(code)?;
        Kind::Display.with(ldn, |h| {
            display_output(dest, cap, err, |d, n, e| f(h, code, d, n, e))
        })?
    })
}

pub unsafe extern "win64" fn uldn_keyDisplayName(
    ldn: *const c_void,
    key: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    component(
        icu_sym!("uldn_keyDisplayName", ComponentName),
        ldn,
        key,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uldn_languageDisplayName(
    ldn: *const c_void,
    language: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    component(
        icu_sym!("uldn_languageDisplayName", ComponentName),
        ldn,
        language,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uldn_localeDisplayName(
    ldn: *const c_void,
    locale: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    component(
        icu_sym!("uldn_localeDisplayName", ComponentName),
        ldn,
        locale,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uldn_regionDisplayName(
    ldn: *const c_void,
    region: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    component(
        icu_sym!("uldn_regionDisplayName", ComponentName),
        ldn,
        region,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uldn_scriptDisplayName(
    ldn: *const c_void,
    script: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    component(
        icu_sym!("uldn_scriptDisplayName", ComponentName),
        ldn,
        script,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uldn_variantDisplayName(
    ldn: *const c_void,
    variant: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    component(
        icu_sym!("uldn_variantDisplayName", ComponentName),
        ldn,
        variant,
        dest,
        cap,
        status,
    )
}

pub unsafe extern "win64" fn uldn_scriptCodeDisplayName(
    ldn: *const c_void,
    script: i32,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = icu_sym!(
            "uldn_scriptCodeDisplayName",
            unsafe extern "C" fn(*const c_void, i32, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Display.with(ldn, |h| {
            display_output(dest, cap, err, |d, n, e| f(h, script, d, n, e))
        })?
    })
}

pub unsafe extern "win64" fn uldn_keyValueDisplayName(
    ldn: *const c_void,
    key: *const c_char,
    value: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = icu_sym!(
            "uldn_keyValueDisplayName",
            unsafe extern "C" fn(
                *const c_void,
                *const c_char,
                *const c_char,
                *mut u16,
                i32,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let key = required(key)?;
        let value = required(value)?;
        Kind::Display.with(ldn, |h| {
            display_output(dest, cap, err, |d, n, e| f(h, key, value, d, n, e))
        })?
    })
}

pub unsafe extern "win64" fn ulocdata_open(locale: *const c_char, status: *mut i32) -> *mut c_void {
    call(status, null_mut(), |err| {
        let close = icu_sym!("ulocdata_close", Close).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "ulocdata_open",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(Kind::Data.adopt(open(optional_locale(locale)?, err), close, *err))
    })
}

pub unsafe extern "win64" fn ulocdata_close(data: *mut c_void) {
    Kind::Data.close(data);
}

pub unsafe extern "win64" fn ulocdata_getCLDRVersion(version: *mut u8, status: *mut i32) {
    call(status, (), |err| {
        let get = icu_sym!(
            "ulocdata_getCLDRVersion",
            unsafe extern "C" fn(*mut u8, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        output(version, 4)?;
        get(version, err);
        Ok(())
    })
}

pub unsafe extern "win64" fn ulocdata_getMeasurementSystem(
    locale: *const c_char,
    status: *mut i32,
) -> i32 {
    call(status, 3, |err| {
        let get = icu_sym!(
            "ulocdata_getMeasurementSystem",
            unsafe extern "C" fn(*const c_char, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(optional_locale(locale)?, err))
    })
}

pub unsafe extern "win64" fn ulocdata_getPaperSize(
    locale: *const c_char,
    height: *mut i32,
    width: *mut i32,
    status: *mut i32,
) {
    call(status, (), |err| {
        output(height, 1)?;
        output(width, 1)?;
        let get = icu_sym!(
            "ulocdata_getPaperSize",
            unsafe extern "C" fn(*const c_char, *mut i32, *mut i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let (mut h, mut w) = (0, 0);
        get(optional_locale(locale)?, &mut h, &mut w, err);
        if !u_failure(*err) {
            height.write_unaligned(h);
            width.write_unaligned(w);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ulocdata_setNoSubstitute(data: *mut c_void, setting: i8) {
    if let Some(f) = icu_sym!(
        "ulocdata_setNoSubstitute",
        unsafe extern "C" fn(*mut c_void, i8)
    ) {
        let _ = Kind::Data.with(data, |h| f(h, setting));
    }
}

pub unsafe extern "win64" fn ulocdata_getNoSubstitute(data: *mut c_void) -> i8 {
    let Some(f) = icu_sym!(
        "ulocdata_getNoSubstitute",
        unsafe extern "C" fn(*mut c_void) -> i8
    ) else {
        return 0;
    };
    Kind::Data.with(data, |h| f(h)).unwrap_or(0)
}

pub unsafe extern "win64" fn ulocdata_getExemplarSet(
    data: *mut c_void,
    fill: *mut c_void,
    options: u32,
    kind: i32,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        if !(0..=3).contains(&kind) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        // Guest USet handles belong to icu.rs. Convert a temporary native
        // set (including its string members), then atomically replace fill.
        let close = icu_sym!("uset_close", CloseUnicodeSet).ok_or(U_UNSUPPORTED_ERROR)?;
        let f = icu_sym!(
            "ulocdata_getExemplarSet",
            unsafe extern "C" fn(*mut c_void, *mut c_void, u32, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = Kind::Data.with(data, |h| f(h, null_mut(), options, kind, err))?;
        if raw.is_null() {
            return Err(if u_failure(*err) {
                *err
            } else {
                U_MISSING_RESOURCE_ERROR
            });
        }
        let host = TemporaryUnicodeSet { raw, close };
        if u_failure(*err) {
            return Err(*err);
        }
        let elements = snapshot_unicode_set(host.raw)?;
        if fill.is_null() {
            return Ok(register_unicode_set(elements, false, None));
        }
        let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        let entry = sets
            .get_mut(&(fill as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        if entry.frozen {
            return Err(U_NO_WRITE_PERMISSION);
        }
        entry.elements = elements;
        entry.pattern = None;
        Ok(fill)
    })
}

pub unsafe extern "win64" fn ulocdata_getDelimiter(
    data: *mut c_void,
    kind: i32,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        if !(0..=3).contains(&kind) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let f = icu_sym!(
            "ulocdata_getDelimiter",
            unsafe extern "C" fn(*mut c_void, i32, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Data.with(data, |h| {
            display_output(dest, cap, err, |d, n, e| f(h, kind, d, n, e))
        })?
    })
}

type DataFormat = unsafe extern "C" fn(*mut c_void, *mut u16, i32, *mut i32) -> i32;

pub unsafe extern "win64" fn ulocdata_getLocaleDisplayPattern(
    data: *mut c_void,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f =
            icu_sym!("ulocdata_getLocaleDisplayPattern", DataFormat).ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Data.with(data, |h| {
            display_output(dest, cap, err, |d, n, e| f(h, d, n, e))
        })?
    })
}

pub unsafe extern "win64" fn ulocdata_getLocaleSeparator(
    data: *mut c_void,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    call(status, 0, |err| {
        let f = icu_sym!("ulocdata_getLocaleSeparator", DataFormat).ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Data.with(data, |h| {
            display_output(dest, cap, err, |d, n, e| f(h, d, n, e))
        })?
    })
}

// A package name can also be a native filesystem path. Support only
// ICU's built-in (null) package. Take a snapshot of the resource name
// before checking it, since openDirect accepts raw, non-locale names.
unsafe fn bundle_open<T>(
    package: *const T,
    locale: *const c_char,
    status: *mut i32,
    open: Option<unsafe extern "C" fn(*const T, *const c_char, *mut i32) -> *mut c_void>,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        if !package.is_null() {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let close = icu_sym!("ures_close", Close).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = open.ok_or(U_UNSUPPORTED_ERROR)?;
        let locale = optional_locale(locale)?;
        let mut name;
        let id = if locale.is_null() {
            null()
        } else {
            name = checked_text_input(locale.cast::<u8>(), -1)?;
            if name.iter().any(|&b| matches!(b, b'/' | b'\\' | b':'))
                || name == b"."
                || name == b".."
            {
                return Err(U_ILLEGAL_ARGUMENT_ERROR);
            }
            name.try_reserve(1).map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
            name.push(0);
            name.as_ptr().cast()
        };
        let handle = open(null(), id, err);
        Ok(Kind::Bundle.adopt(handle, close, *err))
    })
}

type OpenBundle = unsafe extern "C" fn(*const c_char, *const c_char, *mut i32) -> *mut c_void;

pub unsafe extern "win64" fn ures_open(
    package: *const c_char,
    locale: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    bundle_open(package, locale, status, icu_sym!("ures_open", OpenBundle))
}

pub unsafe extern "win64" fn ures_openDirect(
    package: *const c_char,
    locale: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    bundle_open(
        package,
        locale,
        status,
        icu_sym!("ures_openDirect", OpenBundle),
    )
}

pub unsafe extern "win64" fn ures_openU(
    package: *const u16,
    locale: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    bundle_open(
        package,
        locale,
        status,
        icu_sym!(
            "ures_openU",
            unsafe extern "C" fn(*const u16, *const c_char, *mut i32) -> *mut c_void
        ),
    )
}

pub unsafe extern "win64" fn ures_openAvailableLocales(
    package: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    call(status, null_mut(), |err| {
        if !package.is_null() {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let open = icu_sym!(
            "ures_openAvailableLocales",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(open(null(), err), *err))
    })
}

pub unsafe extern "win64" fn ures_close(bundle: *mut c_void) {
    Kind::Bundle.close(bundle);
}

pub unsafe extern "win64" fn ures_getType(bundle: *const c_void) -> i32 {
    let Some(f) = icu_sym!("ures_getType", unsafe extern "C" fn(*const c_void) -> i32) else {
        return -1;
    };
    Kind::Bundle.with(bundle, |h| f(h)).unwrap_or(-1)
}

pub unsafe extern "win64" fn ures_getSize(bundle: *const c_void) -> i32 {
    let Some(f) = icu_sym!("ures_getSize", unsafe extern "C" fn(*const c_void) -> i32) else {
        return 0;
    };
    Kind::Bundle.with(bundle, |h| f(h)).unwrap_or(0)
}

pub unsafe extern "win64" fn ures_getKey(bundle: *const c_void) -> *const c_char {
    let Some(f) = icu_sym!(
        "ures_getKey",
        unsafe extern "C" fn(*const c_void) -> *const c_char
    ) else {
        return null();
    };
    Kind::Bundle.with(bundle, |h| f(h)).unwrap_or(null())
}

pub unsafe extern "win64" fn ures_getVersion(bundle: *const c_void, version: *mut u8) {
    if !text_span(version, 4, true) {
        return;
    }
    if let Some(f) = icu_sym!(
        "ures_getVersion",
        unsafe extern "C" fn(*const c_void, *mut u8)
    ) {
        let _ = Kind::Bundle.with(bundle, |h| f(h, version));
    }
}

pub unsafe extern "win64" fn ures_getLocaleByType(
    bundle: *const c_void,
    kind: i32,
    status: *mut i32,
) -> *const c_char {
    call(status, null(), |err| {
        if !matches!(kind, 0 | 1) {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let get = icu_sym!(
            "ures_getLocaleByType",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Bundle.with(bundle, |h| get(h, kind, err))
    })
}

pub unsafe extern "win64" fn ures_getInt(bundle: *const c_void, status: *mut i32) -> i32 {
    call(status, 0, |err| {
        let get = icu_sym!(
            "ures_getInt",
            unsafe extern "C" fn(*const c_void, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Bundle.with(bundle, |h| get(h, err))
    })
}

pub unsafe extern "win64" fn ures_getUInt(bundle: *const c_void, status: *mut i32) -> u32 {
    call(status, 0, |err| {
        let get = icu_sym!(
            "ures_getUInt",
            unsafe extern "C" fn(*const c_void, *mut i32) -> u32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Kind::Bundle.with(bundle, |h| get(h, err))
    })
}

pub unsafe extern "win64" fn ures_hasNext(bundle: *const c_void) -> i8 {
    let Some(f) = icu_sym!("ures_hasNext", unsafe extern "C" fn(*const c_void) -> i8) else {
        return 0;
    };
    Kind::Bundle.with(bundle, |h| f(h)).unwrap_or(0)
}

pub unsafe extern "win64" fn ures_resetIterator(bundle: *mut c_void) {
    if let Some(f) = icu_sym!("ures_resetIterator", unsafe extern "C" fn(*mut c_void)) {
        let _ = Kind::Bundle.with(bundle, |h| f(h));
    }
}

// Acquire the child in a fresh host bundle. Validate the destination
// *before* advancing the iterator and replace its native object only on
// success. This also works when the parent and fill handles are identical.
// uresbund.cpp returns fill unchanged on a missing resource, exhausted
// iterator or incoming failure. A stale or wrong-kind destination cannot
// be reused and is rejected before touching the parent.
unsafe fn child_bundle(
    bundle: *const c_void,
    fill: *mut c_void,
    err: &mut i32,
    get: impl FnOnce(*mut c_void, *mut i32) -> *mut c_void,
) -> Result<*mut c_void, i32> {
    let close = icu_sym!("ures_close", Close).ok_or(U_UNSUPPORTED_ERROR)?;
    let mut entries = objects().lock().unwrap_or_else(|e| e.into_inner());
    if !fill.is_null() && Kind::Bundle.lookup(&entries, fill).is_err() {
        *err = U_ILLEGAL_ARGUMENT_ERROR;
        return Ok(null_mut());
    }
    let parent = Kind::Bundle.lookup(&entries, bundle)?;
    let ptr = get(parent, err);
    if ptr.is_null() {
        return Ok(fill);
    }
    let child = Owned {
        kind: Kind::Bundle,
        ptr: ptr as usize,
        close,
    };
    if u_failure(*err) {
        return Err(*err);
    }
    let handle = if fill.is_null() {
        next_fallback_handle()
    } else {
        fill
    };
    entries.insert(handle as usize, child);
    Ok(handle)
}

pub unsafe extern "win64" fn ures_getByIndex(
    bundle: *const c_void,
    index: i32,
    fill: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    call(status, fill, |err| {
        let get = icu_sym!(
            "ures_getByIndex",
            unsafe extern "C" fn(*const c_void, i32, *mut c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        child_bundle(bundle, fill, err, |h, e| get(h, index, null_mut(), e))
    })
}

pub unsafe extern "win64" fn ures_getByKey(
    bundle: *const c_void,
    key: *const c_char,
    fill: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    call(status, fill, |err| {
        let get = icu_sym!(
            "ures_getByKey",
            unsafe extern "C" fn(
                *const c_void,
                *const c_char,
                *mut c_void,
                *mut i32,
            ) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let key = required(key)?;
        child_bundle(bundle, fill, err, |h, e| get(h, key, null_mut(), e))
    })
}

pub unsafe extern "win64" fn ures_getNextResource(
    bundle: *mut c_void,
    fill: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    call(status, fill, |err| {
        let get = icu_sym!(
            "ures_getNextResource",
            unsafe extern "C" fn(*mut c_void, *mut c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        child_bundle(bundle, fill, err, |h, e| get(h, null_mut(), e))
    })
}

// Pointers returned here refer to ICU resource data with the bundle's
// lifetime. Only scalar outputs are staged on the host stack.
unsafe fn resource_value<T>(
    bundle: *const c_void,
    length: *mut i32,
    err: &mut i32,
    get: impl FnOnce(*mut c_void, *mut i32, *mut i32) -> *const T,
) -> Result<*const T, i32> {
    optional_output(length)?;
    let mut n = -1;
    let value = Kind::Bundle.with(bundle, |h| get(h, &mut n, err))?;
    if !length.is_null() && n >= 0 {
        length.write_unaligned(n);
    }
    Ok(value)
}

type ResourceValue<T> = unsafe extern "C" fn(*const c_void, *mut i32, *mut i32) -> *const T;

pub unsafe extern "win64" fn ures_getBinary(
    bundle: *const c_void,
    length: *mut i32,
    status: *mut i32,
) -> *const u8 {
    call(status, null(), |err| {
        let get = icu_sym!("ures_getBinary", ResourceValue<u8>).ok_or(U_UNSUPPORTED_ERROR)?;
        resource_value(bundle, length, err, |h, n, e| get(h, n, e))
    })
}

pub unsafe extern "win64" fn ures_getIntVector(
    bundle: *const c_void,
    length: *mut i32,
    status: *mut i32,
) -> *const i32 {
    call(status, null(), |err| {
        let get = icu_sym!("ures_getIntVector", ResourceValue<i32>).ok_or(U_UNSUPPORTED_ERROR)?;
        resource_value(bundle, length, err, |h, n, e| get(h, n, e))
    })
}

pub unsafe extern "win64" fn ures_getString(
    bundle: *const c_void,
    length: *mut i32,
    status: *mut i32,
) -> *const u16 {
    call(status, null(), |err| {
        let get = icu_sym!("ures_getString", ResourceValue<u16>).ok_or(U_UNSUPPORTED_ERROR)?;
        resource_value(bundle, length, err, |h, n, e| get(h, n, e))
    })
}

pub unsafe extern "win64" fn ures_getStringByIndex(
    bundle: *const c_void,
    index: i32,
    length: *mut i32,
    status: *mut i32,
) -> *const u16 {
    call(status, null(), |err| {
        let get = icu_sym!(
            "ures_getStringByIndex",
            unsafe extern "C" fn(*const c_void, i32, *mut i32, *mut i32) -> *const u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        resource_value(bundle, length, err, |h, n, e| get(h, index, n, e))
    })
}

pub unsafe extern "win64" fn ures_getStringByKey(
    bundle: *const c_void,
    key: *const c_char,
    length: *mut i32,
    status: *mut i32,
) -> *const u16 {
    call(status, null(), |err| {
        let get = icu_sym!(
            "ures_getStringByKey",
            unsafe extern "C" fn(*const c_void, *const c_char, *mut i32, *mut i32) -> *const u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let key = required(key)?;
        resource_value(bundle, length, err, |h, n, e| get(h, key, n, e))
    })
}

pub unsafe extern "win64" fn ures_getNextString(
    bundle: *mut c_void,
    length: *mut i32,
    key: *mut *const c_char,
    status: *mut i32,
) -> *const u16 {
    call(status, null(), |err| {
        let get = icu_sym!(
            "ures_getNextString",
            unsafe extern "C" fn(*mut c_void, *mut i32, *mut *const c_char, *mut i32) -> *const u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        optional_output(key)?;
        // Only a table lookup writes a key. A string or array can
        // succeed without touching this output, and a table can supply
        // the key even when its value cannot be read as a string.
        let marker: c_char = 0;
        let mut name = std::ptr::from_ref(&marker);
        let value = resource_value(bundle, length, err, |h, n, e| get(h, n, &mut name, e))?;
        if !key.is_null() && !std::ptr::eq(name, &marker) {
            key.write_unaligned(name);
        }
        Ok(value)
    })
}

// pLength supplies capacity on input and required length on output. The
// UTF-8 address can be dest, an interior pointer, or immutable ICU data.
unsafe fn utf8_value(
    bundle: *const c_void,
    dest: *mut c_char,
    length: *mut i32,
    err: &mut i32,
    get: impl FnOnce(*const c_void, *mut i32, *mut i32) -> *const c_char,
) -> Result<*const c_char, i32> {
    optional_output(length)?;
    require(length.is_null() || text_span(length, 1, false))?;
    let mut n = if length.is_null() {
        0
    } else {
        length.read_unaligned()
    };
    output(dest, n)?;
    let size = if length.is_null() { null_mut() } else { &mut n };
    let value = Kind::Bundle.with(bundle, |h| get(h, size, err))?;
    if !length.is_null() {
        length.write_unaligned(n);
    }
    Ok(value)
}

pub unsafe extern "win64" fn ures_getUTF8String(
    bundle: *const c_void,
    dest: *mut c_char,
    length: *mut i32,
    force_copy: i8,
    status: *mut i32,
) -> *const c_char {
    call(status, null(), |err| {
        let get = icu_sym!(
            "ures_getUTF8String",
            unsafe extern "C" fn(
                *const c_void,
                *mut c_char,
                *mut i32,
                i8,
                *mut i32,
            ) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        utf8_value(bundle, dest, length, err, |h, n, e| {
            get(h, dest, n, force_copy, e)
        })
    })
}

pub unsafe extern "win64" fn ures_getUTF8StringByIndex(
    bundle: *const c_void,
    index: i32,
    dest: *mut c_char,
    length: *mut i32,
    force_copy: i8,
    status: *mut i32,
) -> *const c_char {
    call(status, null(), |err| {
        let get = icu_sym!(
            "ures_getUTF8StringByIndex",
            unsafe extern "C" fn(
                *const c_void,
                i32,
                *mut c_char,
                *mut i32,
                i8,
                *mut i32,
            ) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        utf8_value(bundle, dest, length, err, |h, n, e| {
            get(h, index, dest, n, force_copy, e)
        })
    })
}

pub unsafe extern "win64" fn ures_getUTF8StringByKey(
    bundle: *const c_void,
    key: *const c_char,
    dest: *mut c_char,
    length: *mut i32,
    force_copy: i8,
    status: *mut i32,
) -> *const c_char {
    call(status, null(), |err| {
        let get = icu_sym!(
            "ures_getUTF8StringByKey",
            unsafe extern "C" fn(
                *const c_void,
                *const c_char,
                *mut c_char,
                *mut i32,
                i8,
                *mut i32,
            ) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let key = required(key)?;
        utf8_value(bundle, dest, length, err, |h, n, e| {
            get(h, key, dest, n, force_copy, e)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    fn odd<T>(space: &mut [u64]) -> *mut T {
        space.as_mut_ptr().cast::<u8>().wrapping_add(1).cast()
    }

    unsafe fn bytes(p: *const c_char) -> Vec<u8> {
        assert!(!p.is_null());
        CStr::from_ptr(p).to_bytes().to_vec()
    }

    unsafe fn wide(p: *const u16, n: i32) -> String {
        assert!(!p.is_null() && n >= 0);
        let units: Vec<_> = (0..n as usize).map(|i| p.add(i).read_unaligned()).collect();
        String::from_utf16(&units).unwrap()
    }

    unsafe fn name(op: impl FnOnce(*mut u16, i32, *mut i32) -> i32) -> String {
        let mut buffer = [u64::MAX; 25];
        let dest = odd::<u16>(&mut buffer);
        let mut status = [0u64];
        let err = odd::<i32>(&mut status);
        let n = op(dest, 96, err);
        assert!(!u_failure(err.read_unaligned()) && (0..96).contains(&n));
        assert_eq!(dest.add(n as usize).read_unaligned(), 0);
        assert_eq!(dest.cast::<u8>().sub(1).read(), 0xff);
        assert_eq!(dest.add(96).cast::<u8>().read(), 0xff);
        wide(dest, n)
    }

    #[test]
    fn guest_default_applies_only_to_defaultable_locale_arguments() {
        struct Restore(Option<std::sync::Arc<CString>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                locale_defaults()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active = self.0.take();
            }
        }

        unsafe {
            let _restore = Restore(
                locale_defaults()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active
                    .clone(),
            );
            let mut err = 0;
            set_default_locale(c"de_DE@currency=EUR".as_ptr()).unwrap();
            let keywords = uloc_openKeywords(null(), &mut err);
            assert_eq!(
                bytes(uenum_next(keywords, null_mut(), &mut err)),
                b"currency"
            );
            uenum_close(keywords);
            // The similarly named single-key API has no default lookup.
            let mut text = [0x55i8; 32];
            assert_eq!(
                uloc_getKeywordValue(
                    null(),
                    c"currency".as_ptr(),
                    text.as_mut_ptr(),
                    32,
                    &mut err
                ),
                0
            );
            assert_eq!(&text[..2], &[0, 0x55]);
            assert!(!u_failure(err));

            set_default_locale(c"ar".as_ptr()).unwrap();
            assert_eq!(uloc_getCharacterOrientation(null(), &mut err), 1);
            assert_eq!(
                uloc_addLikelySubtags(null(), text.as_mut_ptr(), 32, &mut err),
                10
            );
            assert_eq!(bytes(text.as_ptr()), b"ar_Arab_EG");
            assert_eq!(uloc_getCharacterOrientation(c"en".as_ptr(), &mut err), 0);

            set_default_locale(c"fr".as_ptr()).unwrap();
            let display = uldn_open(null(), 0, &mut err);
            assert_eq!(bytes(uldn_getLocale(display)), b"fr");
            let bundle = ures_openDirect(null(), null(), &mut err);
            assert_eq!(bytes(ures_getLocaleByType(bundle, 0, &mut err)), b"fr");
            assert_eq!(
                name(|d, n, e| uloc_getDisplayLanguage(c"en".as_ptr(), null(), d, n, e)),
                "anglais"
            );
            assert_eq!(ulocdata_getMeasurementSystem(null(), &mut err), 0);
            set_default_locale(c"en_US".as_ptr()).unwrap();
            assert_eq!(ulocdata_getMeasurementSystem(null(), &mut err), 1);
            // Objects retain the locale they were created with.
            assert_eq!(bytes(uldn_getLocale(display)), b"fr");
            assert_eq!(bytes(ures_getLocaleByType(bundle, 0, &mut err)), b"fr");
            ures_close(bundle);
            uldn_close(display);
            assert!(!u_failure(err));
        }
    }

    #[test]
    fn likely_subtags_orientation_and_iso_tables() {
        unsafe {
            let mut status = [0u64];
            let err = odd::<i32>(&mut status);
            let mut loc = [0i8; 32];
            let n = uloc_addLikelySubtags(c"en".as_ptr(), null_mut(), 0, err);
            assert_eq!((n, err.read_unaligned()), (10, U_BUFFER_OVERFLOW_ERROR));
            err.write_unaligned(0);
            assert_eq!(
                uloc_addLikelySubtags(c"en".as_ptr(), loc.as_mut_ptr(), 10, err),
                n
            );
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(bytes(loc.as_ptr()), b"en_Latn_US");
            let mut short = [0i8; 8];
            err.write_unaligned(0);
            assert_eq!(
                uloc_minimizeSubtags(loc.as_ptr(), short.as_mut_ptr(), 8, err),
                2
            );
            assert_eq!(bytes(short.as_ptr()), b"en");
            assert_eq!(uloc_getCharacterOrientation(c"ar".as_ptr(), err), 1);
            assert_eq!(uloc_getLineOrientation(c"ar".as_ptr(), err), 2);
            assert!(!u_failure(err.read_unaligned()));
            for (table, expected) in [
                (uloc_getISOCountries(), b"US"),
                (uloc_getISOLanguages(), b"en"),
            ] {
                assert!(!table.is_null());
                let mut index = 0;
                let mut found = false;
                loop {
                    let entry = table.add(index).read_unaligned();
                    if entry.is_null() {
                        break;
                    }
                    found |= bytes(entry) == expected;
                    index += 1;
                    assert!(index < 2048);
                }
                assert!(found);
            }
            err.write_unaligned(U_PARSE_ERROR);
            assert_eq!(uloc_getLineOrientation(1usize as *const c_char, err), 4);
            assert_eq!(err.read_unaligned(), U_PARSE_ERROR);
            err.write_unaligned(0);
            assert_eq!(uloc_minimizeSubtags(loc.as_ptr(), null_mut(), 10, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            err.write_unaligned(0);
            let mut overlong = [b'a'; 300];
            overlong[299] = 0;
            assert_eq!(
                uloc_addLikelySubtags(overlong.as_ptr().cast(), loc.as_mut_ptr(), 32, err),
                -1
            );
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn keywords_preserve_borrowed_pointers_and_do_not_truncate_updates() {
        unsafe {
            assert_eq!(bytes(uloc_toLegacyKey(c"co".as_ptr())), b"collation");
            assert_eq!(bytes(uloc_toUnicodeLocaleKey(c"collation".as_ptr())), b"co");
            assert_eq!(
                bytes(uloc_toLegacyType(c"co".as_ptr(), c"phonebk".as_ptr())),
                b"phonebook"
            );
            assert_eq!(
                bytes(uloc_toUnicodeLocaleType(
                    c"collation".as_ptr(),
                    c"phonebook".as_ptr()
                )),
                b"phonebk"
            );
            let unknown = c"ZZ".as_ptr();
            assert_eq!(uloc_toUnicodeLocaleKey(unknown), unknown);
            let value = c"Bar".as_ptr();
            assert_eq!(uloc_toUnicodeLocaleType(c"Foo".as_ptr(), value), value);
            assert!(uloc_toLegacyKey(null()).is_null());
            let mut err = 0;
            let mut locale = [0u8; 64];
            locale[..5].copy_from_slice(b"en_US");
            let loc = locale.as_mut_ptr().cast();
            let currency = c"currency".as_ptr();
            assert_eq!(
                uloc_setKeywordValue(currency, c"JPY".as_ptr(), loc, 18, &mut err),
                18
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(bytes(loc), b"en_US");
            err = 0;
            assert_eq!(
                uloc_setKeywordValue(currency, c"JPY".as_ptr(), loc, 64, &mut err),
                18
            );
            assert_eq!(bytes(loc), b"en_US@currency=JPY");
            let mut val = [0i8; 4];
            assert_eq!(
                uloc_getKeywordValue(loc, currency, val.as_mut_ptr(), 4, &mut err),
                3
            );
            assert_eq!(bytes(val.as_ptr()), b"JPY");
            assert_eq!(
                uloc_getKeywordValue(null(), currency, val.as_mut_ptr(), 4, &mut err),
                0
            );
            assert_eq!(val[0], 0);
            let en = uloc_openKeywords(loc, &mut err);
            assert_eq!(uenum_count(en, &mut err), 1);
            assert_eq!(bytes(uenum_next(en, null_mut(), &mut err)), b"currency");
            uenum_close(en);
            assert_eq!(uloc_setKeywordValue(currency, null(), loc, 64, &mut err), 5);
            assert_eq!(bytes(loc), b"en_US");
            assert!(uloc_openKeywords(loc, &mut err).is_null());
            assert_eq!(err, 0);
            assert_eq!(
                uloc_setKeywordValue(currency, c"JPY".as_ptr(), loc, 5, &mut err),
                18
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(
                uloc_setKeywordValue(null(), null(), null_mut(), -1, &mut err),
                -1
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            assert_eq!(uloc_setKeywordValue(currency, null(), loc, 4, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn enumeration_pins_both_arrays_and_uses_the_registered_seven_argument_entry() {
        unsafe {
            let accept: unsafe extern "win64" fn(
                *mut c_char,
                i32,
                *mut i32,
                *const *const c_char,
                i32,
                *mut c_void,
                *mut i32,
            ) -> i32 = uloc_acceptLanguage;
            assert_eq!(
                crate::lookup("icu.dll", "uloc_acceptLanguage"),
                Some(accept as *const ())
            );
            let mut err = 0;
            let mut slots = [0u64; 3];
            let strings = odd::<*const c_char>(&mut slots);
            strings.write_unaligned(c"en".as_ptr());
            let mut second = *b"fr\0";
            strings.add(1).write_unaligned(second.as_ptr().cast());
            let en = uenum_openCharStringsEnumeration(strings, 2, &mut err);
            assert!(!en.is_null() && !u_failure(err));
            second[0] = b'x';
            assert_eq!(second[0], b'x');
            strings.write_unaligned(c"ja".as_ptr());
            strings.add(1).write_unaligned(c"fr".as_ptr());
            let mut matched = [0u64];
            let result = odd::<i32>(&mut matched);
            let mut out = [0i8; 32];
            assert_eq!(
                accept(out.as_mut_ptr(), 32, result, strings, 2, en, &mut err),
                2
            );
            assert_eq!(bytes(out.as_ptr()), b"fr");
            assert_eq!(result.read_unaligned(), 1);
            uenum_reset(en, &mut err);
            assert_eq!(
                uloc_acceptLanguageFromHTTP(
                    out.as_mut_ptr(),
                    32,
                    result,
                    c"en;q=0.6, fr;q=1.0".as_ptr(),
                    en,
                    &mut err
                ),
                2
            );
            assert_eq!(bytes(out.as_ptr()), b"fr");
            assert_eq!(result.read_unaligned(), 1);
            uenum_close(en);
            assert_eq!(
                accept(out.as_mut_ptr(), 32, result, strings, 2, en, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            let mut text = [0u64; 2];
            let raw = odd::<u16>(&mut text);
            raw.write_unaligned(0x03bb);
            let pointers = strings.cast::<*const u16>();
            pointers.write_unaligned(raw);
            let en = uenum_openUCharStringsEnumeration(pointers, 1, &mut err);
            assert!(!en.is_null());
            pointers.write_unaligned(null());
            raw.write_unaligned(0x42);
            let mut len = -1;
            let first = uenum_unext(en, &mut len, &mut err);
            assert_eq!(wide(first, len), "λ");
            uenum_close(en);
            assert!(uenum_openUCharStringsEnumeration(pointers, 1, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(uenum_openCharStringsEnumeration(null(), -1, &mut err).is_null());
            assert!(uenum_openUCharStringsEnumeration(null(), 1, &mut err).is_null());
            assert_eq!(err, 0);
            let empty = uenum_openCharStringsEnumeration(null(), 0, &mut err);
            assert_eq!(uenum_count(empty, &mut err), 0);
            uenum_close(empty);
            let all = uloc_openAvailableByType(0, &mut err);
            assert!(uenum_count(all, &mut err) > 100);
            uenum_close(all);
            assert!(uloc_openAvailableByType(3, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn country_name_preflight_and_short_prefix_match_the_full_result() {
        unsafe {
            let tw = c"zh_Hant_TW_POSIX@calendar=gregorian;currency=USD".as_ptr();
            for language in [c"ja", c"en", c"zh_Hant_TW"] {
                let get = |d, n, e| uloc_getDisplayCountry(tw, language.as_ptr(), d, n, e);
                let expected: Vec<u16> = name(get).encode_utf16().collect();
                let n = expected.len() as i32;
                assert!(n > 1);
                let mut err = 0;
                assert_eq!(get(null_mut(), 0, &mut err), n);
                assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
                let mut buf = [u64::MAX; 25];
                let dest = odd::<u16>(&mut buf);
                err = 0;
                assert_eq!(get(dest, 1, &mut err), n);
                assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
                assert_eq!(dest.read_unaligned(), expected[0]);
                assert_eq!(dest.add(1).read_unaligned(), 0xffff);
                err = 0;
                assert_eq!(get(dest, n, &mut err), n);
                assert_eq!(err, U_STRING_NOT_TERMINATED_WARNING);
                assert_eq!(dest.add(n as usize).read_unaligned(), 0xffff);
                assert_eq!(get(dest, n + 1, &mut err), n);
                assert!(!u_failure(err) && err != U_STRING_NOT_TERMINATED_WARNING);
                assert_eq!(dest.add(n as usize).read_unaligned(), 0);
                assert_eq!(dest.add(n as usize + 1).read_unaligned(), 0xffff);
            }
        }
    }

    #[test]
    fn display_names_keep_host_overflow_and_termination_contracts() {
        unsafe {
            let en = c"en".as_ptr();
            let us = c"en_US".as_ptr();
            let currency = c"currency".as_ptr();
            let mut dest = [u64::MAX; 2];
            let text = odd::<u16>(&mut dest);
            let mut err = 0;
            assert_eq!(uloc_getDisplayLanguage(us, en, text, 3, &mut err), 7);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(wide(text, 3), "Eng");
            assert_eq!(text.add(3).read_unaligned(), 0xffff);
            assert_eq!(
                name(|d, n, e| uloc_getDisplayCountry(us, en, d, n, e)),
                "United States"
            );
            assert_eq!(
                name(|d, n, e| uloc_getDisplayScript(c"en_Latn".as_ptr(), en, d, n, e)),
                "Latin"
            );
            assert_eq!(
                name(|d, n, e| uloc_getDisplayLanguage(us, en, d, n, e)),
                "English"
            );
            assert!(name(|d, n, e| uloc_getDisplayName(us, en, d, n, e)).contains("English"));
            assert!(
                !name(|d, n, e| uloc_getDisplayVariant(c"en_US_POSIX".as_ptr(), en, d, n, e))
                    .is_empty()
            );
            assert_eq!(
                name(|d, n, e| uloc_getDisplayKeyword(currency, en, d, n, e)),
                "Currency"
            );
            assert_eq!(
                name(|d, n, e| uloc_getDisplayKeywordValue(
                    c"es@currency=EUR".as_ptr(),
                    currency,
                    en,
                    d,
                    n,
                    e
                )),
                "Euro"
            );
            err = 0;
            let ldn = uldn_open(en, 0, &mut err);
            assert!(!ldn.is_null() && !u_failure(err));
            assert!(bytes(uldn_getLocale(ldn)).starts_with(b"en"));
            assert_eq!(uldn_getDialectHandling(ldn), 0);
            text.write_unaligned('!' as u16);
            assert_eq!(uldn_languageDisplayName(ldn, en, text, 3, &mut err), 7);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(wide(text, 3), "!ng");
            assert_eq!(
                name(|d, n, e| uldn_languageDisplayName(ldn, en, d, n, e)),
                "English"
            );
            assert_eq!(
                name(|d, n, e| uldn_regionDisplayName(ldn, c"US".as_ptr(), d, n, e)),
                "United States"
            );
            assert_eq!(
                name(|d, n, e| uldn_scriptDisplayName(ldn, c"Latn".as_ptr(), d, n, e)),
                "Latin"
            );
            assert_eq!(
                name(|d, n, e| uldn_scriptCodeDisplayName(ldn, 25, d, n, e)),
                "Latin"
            );
            assert!(name(|d, n, e| uldn_localeDisplayName(ldn, us, d, n, e)).contains("English"));
            assert!(
                !name(|d, n, e| uldn_variantDisplayName(ldn, c"POSIX".as_ptr(), d, n, e))
                    .is_empty()
            );
            assert_eq!(
                name(|d, n, e| uldn_keyDisplayName(ldn, currency, d, n, e)),
                "Currency"
            );
            assert_eq!(
                name(|d, n, e| uldn_keyValueDisplayName(ldn, currency, c"EUR".as_ptr(), d, n, e)),
                "Euro"
            );
            uldn_close(ldn);
            uldn_close(ldn);
            err = 0;
            assert_eq!(uldn_getContext(ldn, 0, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn long_display_name_retries_preserve_capacity_and_missing_symbols_fail_closed() {
        unsafe {
            let mut err = 0;
            let ldn = uldn_open(c"en".as_ptr(), 0, &mut err);
            assert!(!ldn.is_null());
            let input = CString::new("ABCD".repeat(40)).unwrap();
            let mut storage = [u64::MAX; 42];
            let dest = odd::<u16>(&mut storage);
            let n = uldn_variantDisplayName(ldn, input.as_ptr(), dest, 164, &mut err);
            uldn_close(ldn);
            assert_eq!(n, 160);
            assert!(!u_failure(err));
            assert_eq!(wide(dest, n), input.to_str().unwrap());
            assert_eq!(dest.add(160).read_unaligned(), 0);
            assert_eq!(dest.add(161).read_unaligned(), 0xffff);
            assert_eq!(display_name(None, null(), null(), dest, 164, &mut err), 0);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            assert_eq!(wide(dest, n), input.to_str().unwrap());
        }
    }

    #[test]
    fn unaligned_contexts_gender_lists_and_region_singletons() {
        unsafe {
            let mut values = [0u64; 2];
            let list = odd::<i32>(&mut values);
            list.write_unaligned(1);
            list.add(1).write_unaligned(0x201);
            let mut err = 0;
            let ldn = uldn_openForContext(c"en".as_ptr(), list, 2, &mut err);
            assert!(!ldn.is_null());
            assert_eq!(uldn_getDialectHandling(ldn), 1);
            assert_eq!(uldn_getContext(ldn, 2, &mut err), 0x201);
            ulocdata_close(ldn);
            assert_eq!(uldn_getContext(ldn, 0, &mut err), 1);
            uldn_close(ldn);
            let info = ugender_getInstance(c"fr".as_ptr(), &mut err);
            assert!(!info.is_null());
            list.add(1).write_unaligned(1);
            assert_eq!(ugender_getListGender(info, list, 2, &mut err), 1);
            list.write_unaligned(0);
            assert_eq!(ugender_getListGender(info, list, 2, &mut err), 0);
            assert_eq!(ugender_getListGender(info, null(), 0, &mut err), 2);
            let us = uregion_getRegionFromCode(c"US".as_ptr(), &mut err);
            assert_eq!(us, uregion_getRegionFromNumericCode(840, &mut err));
            assert_eq!(uregion_getNumericCode(us), 840);
            assert_eq!(bytes(uregion_getRegionCode(us)), b"US");
            assert_eq!(uregion_getType(us), 1);
            let sub = uregion_getContainingRegion(us);
            let world = uregion_getContainingRegionOfType(us, 2);
            assert_eq!(bytes(uregion_getRegionCode(world)), b"001");
            assert_eq!(uregion_contains(world, us), 1);
            assert_eq!(uregion_areEqual(world, us), 0);
            assert_eq!(uregion_areEqual(us, us), 1);
            let su = uregion_getRegionFromCode(c"SU".as_ptr(), &mut err);
            for en in [
                uregion_getAvailable(1, &mut err),
                uregion_getContainedRegions(sub, &mut err),
                uregion_getContainedRegionsOfType(world, 1, &mut err),
                uregion_getPreferredValues(su, &mut err),
            ] {
                assert!(uenum_count(en, &mut err) > 0);
                uenum_close(en);
            }
            assert!(uregion_getRegionCode(info).is_null());
            assert_eq!(ugender_getListGender(us, list, 2, &mut err), 2);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(uregion_getAvailable(99, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn locale_data_paper_version_delimiters_and_real_guest_sets() {
        unsafe {
            let us = c"en_US".as_ptr();
            let mut err = 0;
            let mut version = [0x55u8; 6];
            let cldr: unsafe extern "win64" fn(*mut u8, *mut i32) = ulocdata_getCLDRVersion;
            assert_eq!(
                crate::lookup("icu.dll", "ulocdata_getCLDRVersion"),
                Some(cldr as *const ())
            );
            cldr(version.as_mut_ptr().add(1), &mut err);
            assert_eq!((version[0], version[5]), (0x55, 0x55));
            assert!(version[1] > 0 && version[1] != 0x55 && !u_failure(err));
            assert_eq!(ulocdata_getMeasurementSystem(us, &mut err), 1);
            assert_eq!(
                ulocdata_getMeasurementSystem(c"de_DE".as_ptr(), &mut err),
                0
            );
            let mut sizes = [u64::MAX; 2];
            let height = odd::<i32>(&mut sizes);
            let width = height.add(1);
            ulocdata_getPaperSize(us, height, width, &mut err);
            assert_eq!(
                (height.read_unaligned(), width.read_unaligned()),
                (279, 216)
            );
            let data = ulocdata_open(c"en".as_ptr(), &mut err);
            assert!(!data.is_null() && !u_failure(err));
            assert_eq!(ulocdata_getNoSubstitute(data), 0);
            ulocdata_setNoSubstitute(data, 1);
            assert_eq!(ulocdata_getNoSubstitute(data), 1);
            ulocdata_setNoSubstitute(data, 0);
            assert!(!name(|d, n, e| ulocdata_getDelimiter(data, 0, d, n, e)).is_empty());
            assert!(
                name(|d, n, e| ulocdata_getLocaleDisplayPattern(data, d, n, e)).contains("{0}")
            );
            assert!(!name(|d, n, e| ulocdata_getLocaleSeparator(data, d, n, e)).is_empty());
            let set = ulocdata_getExemplarSet(data, null_mut(), 0, 0, &mut err);
            assert!(!set.is_null() && !u_failure(err));
            assert_eq!(uset_contains(set, 'a' as i32), 1);
            let fill = uset_open(0x2603, 0x2603);
            assert_eq!(ulocdata_getExemplarSet(data, fill, 2, 0, &mut err), fill);
            assert_eq!(uset_contains(fill, 0x2603), 0);
            assert_eq!(uset_contains(fill, 'A' as i32), 1);
            uset_freeze(fill);
            assert!(ulocdata_getExemplarSet(data, fill, 0, 0, &mut err).is_null());
            assert_eq!(err, U_NO_WRITE_PERMISSION);
            err = 0;
            assert_eq!(ulocdata_getDelimiter(data, 8, null_mut(), 0, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ulocdata_close(data);
            assert_eq!(uset_contains(set, 'z' as i32), 1);
            uset_close(fill);
            uset_close(set);
            err = 0;
            ulocdata_getPaperSize(us, height, null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(height.read_unaligned(), 279);
        }
    }

    #[test]
    fn resource_iterator_reuses_only_live_bundles_and_returns_unaligned_keys() {
        unsafe {
            let mut err = 0;
            let root = ures_open(null(), c"root".as_ptr(), &mut err);
            assert_eq!(ures_getType(root), 2);
            assert!(ures_getSize(root) > 0);
            let mut ver = [0x55u8; 6];
            ures_getVersion(root, ver.as_mut_ptr().add(1));
            assert!(ver[1] > 0 && ver[1] != 0x55);
            assert_eq!((ver[0], ver[5]), (0x55, 0x55));
            assert_eq!(bytes(ures_getLocaleByType(root, 0, &mut err)), b"root");
            let layout = ures_getByKey(root, c"layout".as_ptr(), null_mut(), &mut err);
            assert_eq!(bytes(ures_getKey(layout)), b"layout");
            ures_close(root);
            assert_eq!(ures_getType(root), -1);
            assert_eq!(ures_hasNext(layout), 1);
            assert!(ures_getNextResource(layout, root, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            let item = ures_getNextResource(layout, null_mut(), &mut err);
            assert_eq!(bytes(ures_getKey(item)), b"characters");
            let mut len_space = [0u64];
            let len = odd::<i32>(&mut len_space);
            let text = ures_getString(item, len, &mut err);
            assert_eq!(wide(text, len.read_unaligned()), "left-to-right");
            assert_eq!(ures_getNextResource(layout, item, &mut err), item);
            assert_eq!(bytes(ures_getKey(item)), b"lines");
            assert_eq!(ures_hasNext(layout), 0);
            ures_resetIterator(layout);
            let mut key_space = [0u64; 2];
            let key = odd::<*const c_char>(&mut key_space);
            let first = ures_getNextString(layout, len, key, &mut err);
            assert_eq!(bytes(key.read_unaligned()), b"characters");
            assert_eq!(wide(first, len.read_unaligned()), "left-to-right");
            let second = ures_getNextString(layout, len, key, &mut err);
            assert_eq!(bytes(key.read_unaligned()), b"lines");
            assert_eq!(wide(second, len.read_unaligned()), "top-to-bottom");
            assert!(ures_getNextString(layout, len, key, &mut err).is_null());
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            assert_eq!(ures_getByIndex(layout, 0, item, &mut err), item);
            assert_eq!(
                ures_getByKey(layout, c"absent".as_ptr(), item, &mut err),
                item
            );
            assert_eq!(err, U_MISSING_RESOURCE_ERROR);
            assert_eq!(ures_getByKey(null(), null(), item, &mut err), item);
            assert_eq!(err, U_MISSING_RESOURCE_ERROR);
            err = 0;
            assert_eq!(ures_getByIndex(layout, 9, item, &mut err), item);
            assert_eq!(err, U_MISSING_RESOURCE_ERROR);
            err = 0;
            assert_eq!(ures_getNextResource(layout, item, &mut err), item);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(bytes(ures_getKey(item)), b"characters");
            err = 0;
            let preserved = c"unchanged".as_ptr();
            key.write_unaligned(preserved);
            let text = ures_getNextString(item, len, key, &mut err);
            assert_eq!(wide(text, len.read_unaligned()), "left-to-right");
            assert_eq!(key.read_unaligned(), preserved);
            let text = ures_getStringByKey(layout, c"characters".as_ptr(), len, &mut err);
            assert_eq!(wide(text, len.read_unaligned()), "left-to-right");
            let text = ures_getStringByIndex(layout, 1, len, &mut err);
            assert_eq!(wide(text, len.read_unaligned()), "top-to-bottom");
            assert!(ures_getBinary(item, len, &mut err).is_null());
            assert_eq!(err, 17); // U_RESOURCE_TYPE_MISMATCH
            ures_close(item);
            ures_close(layout);
            ures_close(layout);
        }
    }

    #[test]
    fn resource_utf8_capacity_and_integer_data_survive_parent_replacement() {
        unsafe {
            let mut err = 0;
            let bundle = ures_openU(null(), c"root".as_ptr(), &mut err);
            assert!(!bundle.is_null());
            assert_eq!(
                ures_getByKey(bundle, c"layout".as_ptr(), bundle, &mut err),
                bundle
            );
            let key = c"characters".as_ptr();
            let mut storage = [0u64];
            let len = odd::<i32>(&mut storage);
            let by_key: unsafe extern "win64" fn(
                *const c_void,
                *const c_char,
                *mut c_char,
                *mut i32,
                i8,
                *mut i32,
            ) -> *const c_char = ures_getUTF8StringByKey;
            assert_eq!(
                crate::lookup("icu.dll", "ures_getUTF8StringByKey"),
                Some(by_key as *const ())
            );
            assert!(by_key(bundle, key, null_mut(), len, 1, &mut err).is_null());
            assert_eq!((len.read_unaligned(), err), (13, U_BUFFER_OVERFLOW_ERROR));
            let mut dest = [0x55i8; 24];
            let dst = dest.as_mut_ptr();
            err = 0;
            assert_eq!(by_key(bundle, key, dst, len, 1, &mut err), dst);
            assert_eq!(err, U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(dest[13], 0x55);
            len.write_unaligned(24);
            err = 0;
            assert_eq!(
                ures_getUTF8StringByIndex(bundle, 1, dst, len, 1, &mut err),
                dst
            );
            assert_eq!(bytes(dst), b"top-to-bottom");
            assert_eq!(ures_getByKey(bundle, key, bundle, &mut err), bundle);
            len.write_unaligned(24);
            assert_eq!(ures_getUTF8String(bundle, dst, len, 1, &mut err), dst);
            assert_eq!(bytes(dst), b"left-to-right");
            assert_eq!(len.read_unaligned(), 13);
            ures_close(bundle);

            let supplemental = ures_openDirect(null(), c"supplementalData".as_ptr(), &mut err);
            assert!(!supplemental.is_null());
            for entry in [c"measurementData", c"US"] {
                assert_eq!(
                    ures_getByKey(supplemental, entry.as_ptr(), supplemental, &mut err),
                    supplemental
                );
            }
            let system = ures_getByKey(
                supplemental,
                c"MeasurementSystem".as_ptr(),
                null_mut(),
                &mut err,
            );
            assert_eq!(ures_getInt(system, &mut err), 1);
            assert_eq!(ures_getUInt(system, &mut err), 1);
            let paper = ures_getByKey(supplemental, c"PaperSize".as_ptr(), system, &mut err);
            assert_eq!(paper, system);
            let vector = ures_getIntVector(paper, len, &mut err);
            assert!(!vector.is_null() && len.read_unaligned() == 2);
            assert_eq!(
                (vector.read_unaligned(), vector.add(1).read_unaligned()),
                (279, 216)
            );
            assert!(!u_failure(err));
            ures_close(paper);
            ures_close(supplemental);
        }
    }

    #[test]
    fn time_zone_binary_and_utf8_results_use_real_resource_storage() {
        unsafe {
            let mut err = 0;
            let zoneinfo = ures_openDirect(null(), c"zoneinfo64".as_ptr(), &mut err);
            let zones = ures_getByKey(zoneinfo, c"Zones".as_ptr(), null_mut(), &mut err);
            assert!(!zones.is_null() && !u_failure(err));
            ures_close(zoneinfo);
            // The ordering and values of the time zone database vary by
            // host release. Find a real transition table independent of index.
            let mut seen = false;
            let mut zone = null_mut();
            while ures_hasNext(zones) != 0 {
                zone = ures_getNextResource(zones, zone, &mut err);
                assert!(!zone.is_null() && !u_failure(err));
                if ures_getType(zone) != 2 {
                    continue;
                }
                let map = ures_getByKey(zone, c"typeMap".as_ptr(), null_mut(), &mut err);
                if err == U_MISSING_RESOURCE_ERROR {
                    err = 0;
                    continue;
                }
                assert_eq!(ures_getType(map), 1);
                let mut len = 0;
                let data = ures_getBinary(map, &mut len, &mut err);
                assert!(!data.is_null() && !u_failure(err));
                seen = len > 0;
                ures_close(map);
                if seen {
                    break;
                }
            }
            ures_close(zone);
            ures_close(zones);
            assert!(seen);

            let root = ures_open(null(), c"root".as_ptr(), &mut err);
            let layout = ures_getByKey(root, c"layout".as_ptr(), null_mut(), &mut err);
            let mut buf = [0x55i8; 96];
            let mut cap = buf.len() as i32;
            let p = ures_getUTF8StringByKey(
                layout,
                c"characters".as_ptr(),
                buf.as_mut_ptr(),
                &mut cap,
                0,
                &mut err,
            );
            // With forceCopy=false, ICU may return an interior pointer.
            assert_eq!(cap, 13);
            assert_eq!(bytes(p), b"left-to-right");
            assert!(!u_failure(err));
            ures_close(layout);
            ures_close(root);
        }
    }

    #[test]
    fn predefined_resources_only_and_failure_status_short_circuits_reads() {
        unsafe {
            let mut err = U_PARSE_ERROR;
            let bad = 1usize as *const c_char;
            assert!(ures_open(null(), bad, &mut err).is_null());
            assert_eq!(err, U_PARSE_ERROR);
            assert!(ures_open(null(), bad, null_mut()).is_null());
            err = 0;
            let locales = ures_openAvailableLocales(null(), &mut err);
            assert!(uenum_count(locales, &mut err) > 100);
            uenum_close(locales);
            assert!(ures_open(c"external.dat".as_ptr(), c"en".as_ptr(), &mut err).is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            err = 0;
            assert!(ures_openDirect(null(), c"../external".as_ptr(), &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(ures_openDirect(null(), c"nonexistent-bundle-zz".as_ptr(), &mut err).is_null());
            assert_eq!(err, U_MISSING_RESOURCE_ERROR);
            err = 0;
            assert!(ures_openAvailableLocales(c"other".as_ptr(), &mut err).is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
        }
    }
}
