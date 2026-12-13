// Wine 12.0-rc2 dlls/icu/icu.spec (Wine project authors, LGPL-2.1-or-later)
// and include/icu.h (Copyright © 2016-2025 Unicode, Inc., Unicode-3.0).
// ABI, file formats and behavior cross-checked with Wine's ICU sources,
// libs/icui18n/{ucol,ucoleitr,usearch,sortkey,uspoof,uspoof_build,uspoof_impl}.cpp,
// libs/icui18n/uspoof_impl.h and libs/icucommon/{usprep,ustring}.cpp, copyright
// 1996–2016 IBM and others, © 2016 and later Unicode, Inc. and others
// (Unicode license, https://www.unicode.org/copyright.html).
// Wine links ICU itself. These adapters use the host's Unicode data, while
// keeping guest handles, unaligned memory and callback ABIs separate.
use super::*;
use std::ptr::{null, null_mut};
use std::sync::Arc;

type Close = unsafe extern "C" fn(*mut c_void);
type Open = unsafe extern "C" fn(*mut i32) -> *mut c_void;
type CloneHandle = unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void;
type GetInt = unsafe extern "C" fn(*const c_void) -> i32;
type Advance = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type SetText = unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32);
type SetInt = unsafe extern "C" fn(*mut c_void, i32, *mut i32);
type SetVersion = unsafe extern "C" fn(*const c_void, *mut u8);
type SafeClone =
    unsafe extern "C" fn(*const c_void, *mut c_void, *mut i32, *mut i32) -> *mut c_void;

// Resolve a typed function only when ICU is available on the target.
macro_rules! require_icu {
    ($name:literal, $ty:ty) => {
        icu_sym!($name, $ty).ok_or(U_UNSUPPORTED_ERROR)?
    };
}

// Search and element iterators borrow the original collator. Hold a reference
// across every call and release it only after the native dependent is closed.
pub(super) struct Collator {
    raw: usize,
    close: Close,
    backing: Option<Arc<CollatorBacking>>,
}

impl Drop for Collator {
    fn drop(&mut self) {
        unsafe { (self.close)(self.raw as *mut c_void) }
    }
}

fn collators() -> &'static Mutex<HashMap<usize, Arc<Collator>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, Arc<Collator>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

pub(super) fn register_collator(coll: *mut c_void) -> *mut c_void {
    let Some(close) = icu_sym!("ucol_close", Close) else {
        return null_mut();
    };
    own_collator(coll, close, None)
}

fn own_collator(
    coll: *mut c_void,
    close: Close,
    backing: Option<Arc<CollatorBacking>>,
) -> *mut c_void {
    if !coll.is_null() {
        let owner = Arc::new(Collator {
            raw: coll as usize,
            close,
            backing,
        });
        collators()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(coll as usize, owner);
    }
    coll
}

pub(super) fn close_collator(coll: *mut c_void) {
    collators()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(coll as usize));
}

pub(super) fn pin_collator(coll: *const c_void) -> Option<Arc<Collator>> {
    if coll.is_null() {
        return None;
    }
    if let Some(owner) = collators()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(coll as usize))
        .cloned()
    {
        return Some(owner);
    }
    searches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .find(|search| search.collator.raw == coll as usize)
        .map(|search| Arc::clone(&search.collator))
}

fn pin(coll: *const c_void) -> Result<Arc<Collator>, i32> {
    pin_collator(coll).ok_or(U_ILLEGAL_ARGUMENT_ERROR)
}

unsafe fn finish_open(raw: *mut c_void, err: i32, close: Close) -> Result<*mut c_void, i32> {
    if u_failure(err) {
        if !raw.is_null() {
            close(raw);
        }
        return Err(err);
    }
    if raw.is_null() {
        return Err(U_MEMORY_ALLOCATION_ERROR);
    }
    Ok(raw)
}

// For explicit zero-length inputs these APIs accept NULL. Do not expose
// the dangling pointer of an empty Vec to native code, even transiently.
pub(super) fn input_ptr<T>(text: &[T]) -> *const T {
    if text.is_empty() {
        null()
    } else {
        text.as_ptr()
    }
}

pub unsafe extern "win64" fn ucol_openRules(
    rules: *const u16,
    length: i32,
    normalization: i32,
    strength: i32,
    parse_error: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        optional_output(parse_error)?;
        let input = checked_wide_input(rules, length)?;
        let open = require_icu!(
            "ucol_openRules",
            unsafe extern "C" fn(
                *const u16,
                i32,
                i32,
                i32,
                *mut UParseError,
                *mut i32,
            ) -> *mut c_void
        );
        let close = require_icu!("ucol_close", Close);
        let mut parse = UParseError::default();
        let raw = open(
            input_ptr(&input),
            input.len() as i32,
            normalization,
            strength,
            &mut parse,
            err,
        );
        if !parse_error.is_null() && u_failure(*err) {
            parse_error.write_unaligned(parse);
        }
        Ok(register_collator(finish_open(raw, *err, close)?))
    })
}

pub unsafe extern "win64" fn ucol_clone(coll: *const c_void, status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let owner = pin(coll)?;
        let close = require_icu!("ucol_close", Close);
        let raw = if let Some(clone) = icu_sym!("ucol_clone", CloneHandle) {
            clone(coll, err)
        } else {
            // ucol_clone was added in ICU 71. Wine's implementation uses
            // safeClone with neither stack storage nor size preflighting.
            require_icu!("ucol_safeClone", SafeClone)(coll, null_mut(), null_mut(), err)
        };
        Ok(own_collator(
            finish_open(raw, *err, close)?,
            close,
            owner.backing.clone(),
        ))
    })
}

pub unsafe extern "win64" fn ucol_safeClone(
    coll: *const c_void,
    _stack: *mut c_void,
    buffer_size: *mut i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let owner = pin(coll)?;
        optional_output(buffer_size)?;
        let mut size = if buffer_size.is_null() {
            0
        } else {
            buffer_size.read_unaligned()
        };
        let preflight = !buffer_size.is_null() && size == 0;
        let close = require_icu!("ucol_close", Close);
        let clone = require_icu!("ucol_safeClone", SafeClone);
        // Since ICU 52 stack storage is deprecated. Always let ICU allocate
        // its own aligned storage, including for a non-null guest stack.
        let raw = clone(
            coll,
            null_mut(),
            if buffer_size.is_null() {
                null_mut()
            } else {
                &mut size
            },
            err,
        );
        if !buffer_size.is_null() {
            buffer_size.write_unaligned(size);
        }
        if preflight && raw.is_null() {
            return Ok(null_mut());
        }
        Ok(own_collator(
            finish_open(raw, *err, close)?,
            close,
            owner.backing.clone(),
        ))
    })
}

pub unsafe extern "win64" fn ucol_getRules(coll: *const c_void, length: *mut i32) -> *const u16 {
    let Some(_owner) = pin_collator(coll) else {
        return null();
    };
    if optional_output(length).is_err() {
        return null();
    }
    let Some(get) = icu_sym!(
        "ucol_getRules",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *const u16
    ) else {
        return null();
    };
    let mut n = 0;
    let raw = get(coll, &mut n);
    if !length.is_null() {
        length.write_unaligned(n);
    }
    raw
}

pub unsafe extern "win64" fn ucol_getRulesEx(
    coll: *const c_void,
    option: i32,
    dest: *mut u16,
    capacity: i32,
) -> i32 {
    let Some(_owner) = pin_collator(coll) else {
        return 0;
    };
    if output(dest, capacity).is_err() {
        return 0;
    }
    let Some(get) = icu_sym!(
        "ucol_getRulesEx",
        unsafe extern "C" fn(*const c_void, i32, *mut u16, i32) -> i32
    ) else {
        return 0;
    };
    let n = get(coll, option, null_mut(), 0);
    // UnicodeString::extract leaves a short buffer untouched.
    if n < 0 || n > capacity || capacity == 0 {
        return n;
    }
    let cap = capacity.min(n.saturating_add(1));
    let mut data = Vec::new();
    if data.try_reserve_exact(cap as usize).is_err() {
        return 0;
    }
    data.resize(cap as usize, 0u16);
    let written = get(coll, option, data.as_mut_ptr(), cap);
    if (0..=cap).contains(&written) {
        copy_host_u16_to_guest(dest, cap, &data, written);
    }
    written
}

pub unsafe extern "win64" fn ucol_countAvailable() -> i32 {
    icu_sym!("ucol_countAvailable", unsafe extern "C" fn() -> i32).map_or(0, |count| count())
}

pub unsafe extern "win64" fn ucol_getAvailable(index: i32) -> *const c_char {
    if index < 0 || index >= ucol_countAvailable() {
        return null();
    }
    icu_sym!(
        "ucol_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(null(), |get| get(index))
}

pub unsafe extern "win64" fn ucol_openAvailableLocales(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        if let Some(open) = icu_sym!("ucol_openAvailableLocales", Open) {
            let en = open(err);
            return Ok(register_enum(en, *err));
        }
        // Apple's ICU can omit the service API. Enumerate its collation
        // locale inventory through the same owned string-array adapter.
        let count = require_icu!("ucol_countAvailable", unsafe extern "C" fn() -> i32)();
        let get = require_icu!(
            "ucol_getAvailable",
            unsafe extern "C" fn(i32) -> *const c_char
        );
        if count < 0 {
            return Err(U_INTERNAL_PROGRAM_ERROR);
        }
        let strings: Vec<_> = (0..count).map(|i| get(i)).collect();
        Ok(super::locale::uenum_openCharStringsEnumeration(
            strings.as_ptr(),
            count,
            err,
        ))
    })
}

pub unsafe extern "win64" fn ucol_getKeywords(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let en = require_icu!("ucol_getKeywords", Open)(err);
        Ok(register_enum(en, *err))
    })
}

pub unsafe extern "win64" fn ucol_getKeywordValues(
    keyword: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = require_icu!(
            "ucol_getKeywordValues",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        );
        let en = open(required_name(keyword)?, err);
        Ok(register_enum(en, *err))
    })
}

pub unsafe extern "win64" fn ucol_getKeywordValuesForLocale(
    keyword: *const c_char,
    locale: *const c_char,
    commonly_used: i8,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = require_icu!(
            "ucol_getKeywordValuesForLocale",
            unsafe extern "C" fn(*const c_char, *const c_char, i8, *mut i32) -> *mut c_void
        );
        let en = open(
            required_name(keyword)?,
            locale::optional_locale(locale)?,
            commonly_used,
            err,
        );
        Ok(register_enum(en, *err))
    })
}

pub unsafe extern "win64" fn ucol_getLocaleByType(
    coll: *const c_void,
    kind: i32,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        let _owner = pin(coll)?;
        let get = require_icu!(
            "ucol_getLocaleByType",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const c_char
        );
        Ok(get(coll, kind, err))
    })
}

pub unsafe extern "win64" fn ucol_getDisplayName(
    object: *const c_char,
    display: *const c_char,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let object = locale::optional_locale(object)?;
        let display = locale::optional_locale(display)?;
        let get = require_icu!(
            "ucol_getDisplayName",
            unsafe extern "C" fn(*const c_char, *const c_char, *mut u16, i32, *mut i32) -> i32
        );
        Ok(checked_wide_output(
            dest,
            capacity,
            &[],
            err,
            0,
            |out, cap, status| get(object, display, out, cap, status),
        ))
    })
}

pub unsafe extern "win64" fn ucol_getFunctionalEquivalent(
    dest: *mut c_char,
    capacity: i32,
    keyword: *const c_char,
    locale: *const c_char,
    is_available: *mut i8,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        output(dest, capacity)?;
        optional_output(is_available)?;
        let get = require_icu!(
            "ucol_getFunctionalEquivalent",
            unsafe extern "C" fn(
                *mut c_char,
                i32,
                *const c_char,
                *const c_char,
                *mut i8,
                *mut i32,
            ) -> i32
        );
        Ok(get(
            dest,
            capacity,
            required_name(keyword)?,
            locale::optional_locale(locale)?,
            is_available,
            err,
        ))
    })
}

// UVersionInfo is a four-byte C array. Like nextSortKeyPart's state[2],
// its parameter decays to a pointer despite "long" in the generated spec.
pub unsafe extern "win64" fn ucol_getVersion(coll: *const c_void, info: *mut u8) {
    let Some(_owner) = pin_collator(coll) else {
        return;
    };
    if let Some(get) = icu_sym!("ucol_getVersion", SetVersion) {
        if text_span(info, 4, true) {
            get(coll, info);
        }
    }
}

pub unsafe extern "win64" fn ucol_getUCAVersion(coll: *const c_void, info: *mut u8) {
    let Some(_owner) = pin_collator(coll) else {
        return;
    };
    if let Some(get) = icu_sym!("ucol_getUCAVersion", SetVersion) {
        if text_span(info, 4, true) {
            get(coll, info);
        }
    }
}

pub unsafe extern "win64" fn ucol_getVariableTop(coll: *const c_void, status: *mut i32) -> u32 {
    with_status(status, 0, |err| {
        let _owner = pin(coll)?;
        Ok(require_icu!(
            "ucol_getVariableTop",
            unsafe extern "C" fn(*const c_void, *mut i32) -> u32
        )(coll, err))
    })
}

pub unsafe extern "win64" fn ucol_getMaxVariable(coll: *const c_void) -> i32 {
    let Some(_owner) = pin_collator(coll) else {
        return -1;
    };
    icu_sym!("ucol_getMaxVariable", GetInt).map_or(-1, |get| get(coll))
}

pub unsafe extern "win64" fn ucol_setMaxVariable(coll: *mut c_void, group: i32, status: *mut i32) {
    with_status(status, (), |err| {
        let _owner = pin(coll)?;
        require_icu!("ucol_setMaxVariable", SetInt)(coll, group, err);
        Ok(())
    })
}

unsafe fn reorder_codes(
    dest: *mut i32,
    capacity: i32,
    err: &mut i32,
    get: impl Fn(*mut i32, i32, *mut i32) -> i32,
) -> Result<i32, i32> {
    output(dest, capacity)?;
    let mut probe = *err;
    let n = get(null_mut(), 0, &mut probe);
    if n > capacity || n <= 0 || (u_failure(probe) && probe != U_BUFFER_OVERFLOW_ERROR) {
        *err = probe;
        return Ok(n);
    }
    let mut codes = vec![0i32; n as usize];
    let written = get(codes.as_mut_ptr(), n, err);
    if !u_failure(*err) {
        for (i, &code) in codes.iter().take(written.max(0) as usize).enumerate() {
            dest.add(i).write_unaligned(code);
        }
    }
    Ok(written)
}

pub unsafe extern "win64" fn ucol_getReorderCodes(
    coll: *const c_void,
    dest: *mut i32,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let _owner = pin(coll)?;
        let get = require_icu!(
            "ucol_getReorderCodes",
            unsafe extern "C" fn(*const c_void, *mut i32, i32, *mut i32) -> i32
        );
        reorder_codes(dest, capacity, err, |out, cap, code| {
            get(coll, out, cap, code)
        })
    })
}

pub unsafe extern "win64" fn ucol_getEquivalentReorderCodes(
    code: i32,
    dest: *mut i32,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let get = require_icu!(
            "ucol_getEquivalentReorderCodes",
            unsafe extern "C" fn(i32, *mut i32, i32, *mut i32) -> i32
        );
        reorder_codes(dest, capacity, err, |out, cap, error| {
            get(code, out, cap, error)
        })
    })
}

pub unsafe extern "win64" fn ucol_setReorderCodes(
    coll: *mut c_void,
    codes: *const i32,
    length: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let _owner = pin(coll)?;
        if length < 0 {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let codes = checked_text_input(codes, length)?;
        let set = require_icu!(
            "ucol_setReorderCodes",
            unsafe extern "C" fn(*mut c_void, *const i32, i32, *mut i32)
        );
        set(coll, input_ptr(&codes), length, err);
        Ok(())
    })
}

pub unsafe extern "win64" fn ucol_getTailoredSet(
    coll: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let _owner = pin(coll)?;
        let close = require_icu!("uset_close", CloseUnicodeSet);
        let get = require_icu!("ucol_getTailoredSet", CloneHandle);
        let raw = get(coll, err);
        let set = TemporaryUnicodeSet {
            raw: finish_open(raw, *err, close)?,
            close,
        };
        Ok(register_unicode_set(
            snapshot_unicode_set(set.raw)?,
            false,
            None,
        ))
    })
}

pub unsafe extern "win64" fn ucol_getContractionsAndExpansions(
    coll: *const c_void,
    contractions: *mut c_void,
    expansions: *mut c_void,
    add_prefixes: i8,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let _owner = pin(coll)?;
        let get = require_icu!(
            "ucol_getContractionsAndExpansions",
            unsafe extern "C" fn(*const c_void, *mut c_void, *mut c_void, i8, *mut i32)
        );
        let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        for dest in [contractions, expansions] {
            if !dest.is_null() {
                let entry = sets.get(&(dest as usize)).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
                if entry.frozen {
                    return Err(U_NO_WRITE_PERMISSION);
                }
            }
        }
        let cont = (!contractions.is_null())
            .then(|| TemporaryUnicodeSet::empty())
            .transpose()?;
        let exp = (!expansions.is_null() && expansions != contractions)
            .then(|| TemporaryUnicodeSet::empty())
            .transpose()?;
        let first = cont.as_ref().map_or(null_mut(), |s| s.raw);
        let second = if expansions == contractions {
            first
        } else {
            exp.as_ref().map_or(null_mut(), |s| s.raw)
        };
        get(coll, first, second, add_prefixes, err);
        if u_failure(*err) {
            return Err(*err);
        }
        let a = cont
            .as_ref()
            .map(|s| snapshot_unicode_set(s.raw))
            .transpose()?;
        let b = exp
            .as_ref()
            .map(|s| snapshot_unicode_set(s.raw))
            .transpose()?;
        for (dest, contents) in [(contractions, a), (expansions, b)] {
            if let (Some(entry), Some(contents)) = (sets.get_mut(&(dest as usize)), contents) {
                entry.elements = contents;
                entry.pattern = None;
            }
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ucol_keyHashCode(key: *const u8, length: i32) -> i32 {
    if length < 0 {
        return 0;
    }
    if key.is_null() || length == 0 {
        return 1;
    }
    let n = length as usize;
    if !text_span(key, n, false) {
        return 0;
    }
    // ICU uses ustr_hashCharsN's sparse polynomial over unsigned bytes.
    // 0 and 2 are reserved for invalid and bogus CollationKey instances.
    let mut hash = 0u32;
    for offset in (0..n).step_by((n / 32).max(1)) {
        hash = hash
            .wrapping_mul(37)
            .wrapping_add(key.add(offset).read() as u32);
    }
    match hash {
        0 | 2 => 1,
        _ => hash as i32,
    }
}

const U_SORT_KEY_TOO_SHORT_WARNING: i32 = -123;

pub unsafe extern "win64" fn ucol_getBound(
    source: *const u8,
    length: i32,
    mode: i32,
    levels: u32,
    dest: *mut u8,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        output(dest, capacity)?;
        require(!source.is_null())?;
        let suffix: &[u8] = match mode {
            0 => &[0],
            1 => &[2, 0],
            2 => &[0xff, 0xff, 0],
            _ => return Err(U_ILLEGAL_ARGUMENT_ERROR),
        };
        let n = checked_text_len(source, length)?;
        // The ICU bound scan starts at byte 1, counts 01 separators,
        // and includes embedded zero bytes with an explicit source length.
        // Treat the end of the supplied span as a synthetic terminator.
        let mut end = 1usize;
        let mut remaining = levels;
        while end < n {
            if source.add(end).read() == 1 {
                remaining = remaining.wrapping_sub(1);
            }
            if remaining == 0 {
                break;
            }
            end += 1;
        }
        if remaining != 0 {
            *err = U_SORT_KEY_TOO_SHORT_WARNING;
        }
        let required = i32::try_from(end + suffix.len()).map_err(|_| U_INDEX_OUTOFBOUNDS_ERROR)?;
        // Some ICU releases write the NUL even if exactly one byte short.
        // Count it in both the preflight length and the capacity check.
        if capacity >= required {
            if n == 0 {
                dest.write(0);
            } else {
                std::ptr::copy(source, dest, end);
            }
            std::ptr::copy_nonoverlapping(suffix.as_ptr(), dest.add(end), suffix.len());
        }
        Ok(required)
    })
}

unsafe fn key_size(key: *const u8, length: i32) -> Option<i32> {
    let n = checked_text_len(key, length).ok()?;
    if length == -1 {
        return (n as i32).checked_add(1);
    }
    (n != 0 && key.add(n - 1).read() == 0).then_some(length)
}

unsafe fn key_contents(key: *const u8, length: i32) -> Option<Vec<u8>> {
    // Pin both inputs before writing. ICU stops at the first zero even if
    // an explicit length includes more data. The returned size then differs
    // from the conservative preflight length.
    let mut bytes = checked_text_input(key, length).ok()?;
    let end = bytes.iter().position(|&b| b == 0)?;
    bytes.truncate(end);
    Some(bytes)
}

pub unsafe extern "win64" fn ucol_mergeSortkeys(
    first: *const u8,
    first_length: i32,
    second: *const u8,
    second_length: i32,
    dest: *mut u8,
    capacity: i32,
) -> i32 {
    if output(dest, capacity).is_err() {
        return 0;
    }
    let Some((a, b)) = key_size(first, first_length).zip(key_size(second, second_length)) else {
        if capacity > 0 {
            dest.write(0);
        }
        return 0;
    };
    let Some(required) = a.checked_add(b) else {
        return 0;
    };
    if required > capacity {
        return required;
    }
    let Some((a, b)) = key_contents(first, a).zip(key_contents(second, b)) else {
        return 0;
    };
    // Each paired level consumes a terminator/separator in each input and
    // emits a merge byte plus one terminator/separator. Unpaired levels
    // retain just their own separator, so a.len() + b.len() + 2 suffices.
    let mut left = a.split(|&byte| byte == 1);
    let mut right = b.split(|&byte| byte == 1);
    let mut written = 0usize;
    let mut append = |part: &[u8]| {
        std::ptr::copy_nonoverlapping(part.as_ptr(), dest.add(written), part.len());
        written += part.len();
    };
    let mut initial = true;
    loop {
        let (l, r) = (left.next(), right.next());
        if l.is_none() && r.is_none() {
            break;
        }
        if !initial {
            append(&[1]);
        }
        initial = false;
        append(l.unwrap_or_default());
        if l.is_some() && r.is_some() {
            append(&[2]);
        }
        append(r.unwrap_or_default());
    }
    append(&[0]);
    written as i32
}

// ICU retains both the source text and the collator for collation elements.
struct Elements {
    _collator: Arc<Collator>,
    text: Vec<u16>,
    close: Close,
}

fn elements() -> &'static Mutex<HashMap<usize, Elements>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, Elements>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn with_elements<T>(
    raw: *const c_void,
    use_it: impl FnOnce(&mut Elements) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut registry = elements().lock().unwrap_or_else(|e| e.into_inner());
    use_it(
        registry
            .get_mut(&(raw as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?,
    )
}

pub unsafe extern "win64" fn ucol_openElements(
    coll: *const c_void,
    text: *const u16,
    length: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let owner = pin(coll)?;
        let input = checked_wide_input(text, length)?;
        let open = require_icu!(
            "ucol_openElements",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> *mut c_void
        );
        let close = require_icu!("ucol_closeElements", Close);
        let raw = open(coll, input_ptr(&input), input.len() as i32, err);
        finish_open(raw, *err, close)?;
        elements().lock().unwrap_or_else(|e| e.into_inner()).insert(
            raw as usize,
            Elements {
                _collator: owner,
                text: input,
                close,
            },
        );
        Ok(raw)
    })
}

pub unsafe extern "win64" fn ucol_closeElements(elems: *mut c_void) {
    let entry = elements()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(elems as usize));
    if let Some(entry) = entry {
        (entry.close)(elems);
    }
}

pub unsafe extern "win64" fn ucol_setText(
    elems: *mut c_void,
    text: *const u16,
    length: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_elements(elems, |entry| {
            let input = checked_wide_input(text, length)?;
            let set = require_icu!("ucol_setText", SetText);
            set(elems, input_ptr(&input), input.len() as i32, err);
            if !u_failure(*err) {
                entry.text = input;
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucol_getOffset(elems: *const c_void) -> i32 {
    with_elements(elems, |_| Ok(require_icu!("ucol_getOffset", GetInt)(elems))).unwrap_or(-1)
}

pub unsafe extern "win64" fn ucol_setOffset(elems: *mut c_void, offset: i32, status: *mut i32) {
    with_status(status, (), |err| {
        with_elements(elems, |entry| {
            if offset < 0 || offset as usize > entry.text.len() {
                return Err(U_INDEX_OUTOFBOUNDS_ERROR);
            }
            require_icu!("ucol_setOffset", SetInt)(elems, offset, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucol_reset(elems: *mut c_void) {
    let _ = with_elements(elems, |_| {
        require_icu!("ucol_reset", Close)(elems);
        Ok(())
    });
}

pub unsafe extern "win64" fn ucol_next(elems: *mut c_void, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        with_elements(elems, |_| {
            Ok(require_icu!("ucol_next", Advance)(elems, err))
        })
    })
}

pub unsafe extern "win64" fn ucol_previous(elems: *mut c_void, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        with_elements(elems, |_| {
            Ok(require_icu!("ucol_previous", Advance)(elems, err))
        })
    })
}

pub unsafe extern "win64" fn ucol_getMaxExpansion(elems: *const c_void, order: i32) -> i32 {
    with_elements(elems, |_| {
        Ok(require_icu!(
            "ucol_getMaxExpansion",
            unsafe extern "C" fn(*const c_void, i32) -> i32
        )(elems, order))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn ucol_primaryOrder(order: i32) -> i32 {
    (order >> 16) & 0xffff
}

pub unsafe extern "win64" fn ucol_secondaryOrder(order: i32) -> i32 {
    (order >> 8) & 0xff
}

pub unsafe extern "win64" fn ucol_tertiaryOrder(order: i32) -> i32 {
    order & 0xff
}

// A search retains both buffers, a collator and an optional break iterator.
// ICU can retarget the break iterator to its own text. Work on a native clone
// so that text can never dangle after the search or caller's iterator closes.
// The guest getter preserves the identity passed by the caller.
struct SearchBreak {
    guest: usize,
    native: usize,
}

impl SearchBreak {
    unsafe fn new(guest: *mut c_void, err: &mut i32) -> Result<Self, i32> {
        if guest.is_null() {
            return Ok(Self {
                guest: 0,
                native: 0,
            });
        }
        let copy = super::regex::ubrk_clone(guest, err);
        if copy.is_null() {
            return Err(if u_failure(*err) {
                *err
            } else {
                U_MEMORY_ALLOCATION_ERROR
            });
        }
        let handle = Self {
            guest: guest as usize,
            native: copy as usize,
        };
        let registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        match registry.get(&handle.native) {
            Some(BreakHandle::Native { ptr, .. }) if *ptr == copy => Ok(handle),
            _ => Err(U_UNSUPPORTED_ERROR),
        }
    }
}

impl Drop for SearchBreak {
    fn drop(&mut self) {
        if self.native != 0 {
            unsafe { ubrk_close(self.native as *mut c_void) }
        }
    }
}

struct Search {
    collator: Arc<Collator>,
    boundaries: SearchBreak,
    pattern: Vec<u16>,
    text: Vec<u16>,
    close: Close,
}

fn searches() -> &'static Mutex<HashMap<usize, Search>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, Search>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn with_search<T>(
    raw: *const c_void,
    use_it: impl FnOnce(&mut Search) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut registry = searches().lock().unwrap_or_else(|e| e.into_inner());
    use_it(
        registry
            .get_mut(&(raw as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?,
    )
}

unsafe fn search_text(src: *const u16, length: i32) -> Result<Vec<u16>, i32> {
    let mut input = checked_wide_input(src, length)?;
    if input.is_empty() {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    input
        .try_reserve(1)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    input.push(0);
    Ok(input)
}

unsafe fn open_search(
    pattern: *const u16,
    pattern_length: i32,
    text: *const u16,
    text_length: i32,
    collator: Arc<Collator>,
    breaks: *mut c_void,
    err: &mut i32,
) -> Result<*mut c_void, i32> {
    let pattern = search_text(pattern, pattern_length)?;
    let text = search_text(text, text_length)?;
    let close = require_icu!("usearch_close", Close);
    let open = require_icu!(
        "usearch_openFromCollator",
        unsafe extern "C" fn(
            *const u16,
            i32,
            *const u16,
            i32,
            *const c_void,
            *mut c_void,
            *mut i32,
        ) -> *mut c_void
    );
    let boundaries = SearchBreak::new(breaks, err)?;
    let raw = open(
        pattern.as_ptr(),
        pattern_length,
        text.as_ptr(),
        text_length,
        collator.raw as *const c_void,
        boundaries.native as *mut c_void,
        err,
    );
    finish_open(raw, *err, close)?;
    searches().lock().unwrap_or_else(|e| e.into_inner()).insert(
        raw as usize,
        Search {
            collator,
            boundaries,
            pattern,
            text,
            close,
        },
    );
    Ok(raw)
}

pub unsafe extern "win64" fn usearch_open(
    pattern: *const u16,
    pattern_length: i32,
    text: *const u16,
    text_length: i32,
    locale: *const c_char,
    breaks: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        // Build the locale collator explicitly so it can also be borrowed
        // by another search through usearch_getCollator.
        let open = require_icu!(
            "ucol_open",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        );
        let close = require_icu!("ucol_close", Close);
        let raw = open(required_name(locale)?, err);
        let raw = finish_open(raw, *err, close)?;
        let owner = Arc::new(Collator {
            raw: raw as usize,
            close,
            backing: None,
        });
        open_search(
            pattern,
            pattern_length,
            text,
            text_length,
            owner,
            breaks,
            err,
        )
    })
}

pub unsafe extern "win64" fn usearch_openFromCollator(
    pattern: *const u16,
    pattern_length: i32,
    text: *const u16,
    text_length: i32,
    coll: *const c_void,
    breaks: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        open_search(
            pattern,
            pattern_length,
            text,
            text_length,
            pin(coll)?,
            breaks,
            err,
        )
    })
}

pub unsafe extern "win64" fn usearch_close(search: *mut c_void) {
    let entry = searches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(search as usize));
    if let Some(entry) = entry {
        (entry.close)(search);
    }
}

pub unsafe extern "win64" fn usearch_getBreakIterator(search: *const c_void) -> *const c_void {
    with_search(search, |entry| Ok(entry.boundaries.guest as *const c_void)).unwrap_or(null())
}

pub unsafe extern "win64" fn usearch_setBreakIterator(
    search: *mut c_void,
    breaks: *mut c_void,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let set = require_icu!(
            "usearch_setBreakIterator",
            unsafe extern "C" fn(*mut c_void, *mut c_void, *mut i32)
        );
        let get = require_icu!(
            "usearch_getBreakIterator",
            unsafe extern "C" fn(*const c_void) -> *const c_void
        );
        let new = SearchBreak::new(breaks, err)?;
        with_search(search, |entry| {
            set(search, new.native as *mut c_void, err);
            if get(search) as usize == new.native {
                entry.boundaries = new;
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn usearch_getCollator(search: *const c_void) -> *mut c_void {
    with_search(search, |entry| Ok(entry.collator.raw as *mut c_void)).unwrap_or(null_mut())
}

pub unsafe extern "win64" fn usearch_setCollator(
    search: *mut c_void,
    coll: *const c_void,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let new = pin(coll)?;
        let set = require_icu!(
            "usearch_setCollator",
            unsafe extern "C" fn(*mut c_void, *const c_void, *mut i32)
        );
        let get = require_icu!(
            "usearch_getCollator",
            unsafe extern "C" fn(*const c_void) -> *mut c_void
        );
        with_search(search, |entry| {
            set(search, coll, err);
            if get(search).cast_const() == coll {
                entry.collator = new;
            }
            Ok(())
        })
    })
}

type SearchString = unsafe extern "C" fn(*const c_void, *mut i32) -> *const u16;

unsafe fn change_search_string(
    search: *mut c_void,
    src: *const u16,
    length: i32,
    status: *mut i32,
    pattern: bool,
) {
    with_status(status, (), |err| {
        with_search(search, |entry| {
            let input = search_text(src, length)?;
            let (set, get, pin) = if pattern {
                (
                    require_icu!("usearch_setPattern", SetText),
                    require_icu!("usearch_getPattern", SearchString),
                    &mut entry.pattern,
                )
            } else {
                (
                    require_icu!("usearch_setText", SetText),
                    require_icu!("usearch_getText", SearchString),
                    &mut entry.text,
                )
            };
            set(search, input.as_ptr(), length, err);
            let mut n = 0;
            // ICU may have installed a new pointer before reporting errors
            // while rebuilding collation tables. Pin the actual selected one.
            if get(search, &mut n) == input.as_ptr() {
                *pin = input;
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn usearch_setPattern(
    search: *mut c_void,
    pattern: *const u16,
    length: i32,
    status: *mut i32,
) {
    change_search_string(search, pattern, length, status, true)
}

pub unsafe extern "win64" fn usearch_setText(
    search: *mut c_void,
    text: *const u16,
    length: i32,
    status: *mut i32,
) {
    change_search_string(search, text, length, status, false)
}

unsafe fn get_search_string(
    search: *const c_void,
    length: *mut i32,
    get: Option<SearchString>,
) -> *const u16 {
    with_search(search, |_| {
        optional_output(length)?;
        let mut n = 0;
        let text = get.ok_or(U_UNSUPPORTED_ERROR)?(search, &mut n);
        if !length.is_null() {
            length.write_unaligned(n);
        }
        Ok(text)
    })
    .unwrap_or(null())
}

pub unsafe extern "win64" fn usearch_getPattern(
    search: *const c_void,
    length: *mut i32,
) -> *const u16 {
    get_search_string(search, length, icu_sym!("usearch_getPattern", SearchString))
}

pub unsafe extern "win64" fn usearch_getText(
    search: *const c_void,
    length: *mut i32,
) -> *const u16 {
    get_search_string(search, length, icu_sym!("usearch_getText", SearchString))
}

pub unsafe extern "win64" fn usearch_getMatchedLength(search: *const c_void) -> i32 {
    with_search(search, |_| {
        Ok(require_icu!("usearch_getMatchedLength", GetInt)(search))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn usearch_getMatchedStart(search: *const c_void) -> i32 {
    with_search(search, |_| {
        Ok(require_icu!("usearch_getMatchedStart", GetInt)(search))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn usearch_getMatchedText(
    search: *const c_void,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        with_search(search, |entry| {
            output(dest, capacity)?;
            let matched = require_icu!("usearch_getMatchedLength", GetInt)(search);
            let get = require_icu!(
                "usearch_getMatchedText",
                unsafe extern "C" fn(*const c_void, *mut u16, i32, *mut i32) -> i32
            );
            let cap = capacity.min(matched.max(0).saturating_add(1));
            if cap as usize > entry.text.len() {
                return Err(U_INTERNAL_PROGRAM_ERROR);
            }
            let mut data = vec![0u16; cap as usize];
            let buffer = if cap == 0 {
                null_mut()
            } else {
                data.as_mut_ptr()
            };
            let written = get(search, buffer, cap, err);
            if !u_failure(*err) || *err == U_BUFFER_OVERFLOW_ERROR {
                copy_host_u16_to_guest(dest, cap, &data, written);
            }
            Ok(written)
        })
    })
}

pub unsafe extern "win64" fn usearch_getOffset(search: *const c_void) -> i32 {
    with_search(search, |_| {
        Ok(require_icu!("usearch_getOffset", GetInt)(search))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn usearch_setOffset(search: *mut c_void, offset: i32, status: *mut i32) {
    with_status(status, (), |err| {
        with_search(search, |_| {
            require_icu!("usearch_setOffset", SetInt)(search, offset, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn usearch_getAttribute(search: *const c_void, attr: i32) -> i32 {
    with_search(search, |_| {
        Ok(require_icu!(
            "usearch_getAttribute",
            unsafe extern "C" fn(*const c_void, i32) -> i32
        )(search, attr))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn usearch_setAttribute(
    search: *mut c_void,
    attr: i32,
    value: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_search(search, |_| {
            require_icu!(
                "usearch_setAttribute",
                unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32)
            )(search, attr, value, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn usearch_reset(search: *mut c_void) {
    let _ = with_search(search, |_| {
        require_icu!("usearch_reset", Close)(search);
        Ok(())
    });
}

pub unsafe extern "win64" fn usearch_first(search: *mut c_void, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        with_search(search, |_| {
            Ok(require_icu!("usearch_first", Advance)(search, err))
        })
    })
}

pub unsafe extern "win64" fn usearch_last(search: *mut c_void, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        with_search(search, |_| {
            Ok(require_icu!("usearch_last", Advance)(search, err))
        })
    })
}

pub unsafe extern "win64" fn usearch_next(search: *mut c_void, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        with_search(search, |_| {
            Ok(require_icu!("usearch_next", Advance)(search, err))
        })
    })
}

pub unsafe extern "win64" fn usearch_previous(search: *mut c_void, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        with_search(search, |_| {
            Ok(require_icu!("usearch_previous", Advance)(search, err))
        })
    })
}

type SearchAt = unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> i32;

pub unsafe extern "win64" fn usearch_following(
    search: *mut c_void,
    position: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        with_search(search, |_| {
            Ok(require_icu!("usearch_following", SearchAt)(
                search, position, err,
            ))
        })
    })
}

pub unsafe extern "win64" fn usearch_preceding(
    search: *mut c_void,
    position: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        with_search(search, |_| {
            Ok(require_icu!("usearch_preceding", SearchAt)(
                search, position, err,
            ))
        })
    })
}

// StringPrep profiles are cached by ICU. Two independent opens can return
// the same address and each must be paired with exactly one native close.
fn profiles() -> &'static Mutex<HashMap<usize, usize>> {
    static PROFILES: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    PROFILES.get_or_init(Default::default)
}

unsafe fn register_profile(raw: *mut c_void, err: i32, close: Close) -> Result<*mut c_void, i32> {
    finish_open(raw, err, close)?;
    let mut entries = profiles().lock().unwrap_or_else(|e| e.into_inner());
    *entries.entry(raw as usize).or_default() += 1;
    Ok(raw)
}

pub unsafe extern "win64" fn usprep_open(
    package: *const c_char,
    name: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        // ICU data packages named by Windows paths need VFS translation.
        // Never interpret an untrusted guest path as a host filesystem path.
        if !package.is_null() {
            return Err(U_UNSUPPORTED_ERROR);
        }
        // Pass the exact profile token that we validated, even if the
        // guest later modifies the original C string.
        let mut label = checked_text_input(name.cast::<u8>(), -1)?;
        require(
            !label.is_empty()
                && label
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')),
        )?;
        label
            .try_reserve(1)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        label.push(0);
        let close = require_icu!("usprep_close", Close);
        let open = require_icu!(
            "usprep_open",
            unsafe extern "C" fn(*const c_char, *const c_char, *mut i32) -> *mut c_void
        );
        let raw = open(null(), label.as_ptr().cast(), err);
        register_profile(raw, *err, close)
    })
}

pub unsafe extern "win64" fn usprep_openByType(kind: i32, status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        // USPREP_RFC3491_NAMEPREP through USPREP_RFC4518_LDAP_CI.
        require((0..=13).contains(&kind))?;
        let close = require_icu!("usprep_close", Close);
        let open = require_icu!(
            "usprep_openByType",
            unsafe extern "C" fn(i32, *mut i32) -> *mut c_void
        );
        let raw = open(kind, err);
        register_profile(raw, *err, close)
    })
}

pub unsafe extern "win64" fn usprep_close(profile: *mut c_void) {
    let mut entries = profiles().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(count) = entries.get_mut(&(profile as usize)) {
        *count -= 1;
        if *count == 0 {
            entries.remove(&(profile as usize));
        }
        if let Some(close) = icu_sym!("usprep_close", Close) {
            close(profile);
        }
    }
}

pub unsafe extern "win64" fn usprep_prepare(
    profile: *const c_void,
    source: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    options: i32,
    parse_error: *mut UParseError,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        optional_output(parse_error)?;
        let entries = profiles().lock().unwrap_or_else(|e| e.into_inner());
        require(entries.contains_key(&(profile as usize)))?;
        let input = checked_wide_input(source, length)?;
        let prepare = require_icu!(
            "usprep_prepare",
            unsafe extern "C" fn(
                *const c_void,
                *const u16,
                i32,
                *mut u16,
                i32,
                i32,
                *mut UParseError,
                *mut i32,
            ) -> i32
        );
        let mut parse = UParseError::default();
        let n = checked_wide_output(dest, capacity, &[], err, 0, |out, cap, status| {
            prepare(
                profile,
                input_ptr(&input),
                input.len() as i32,
                out,
                cap,
                options,
                &mut parse,
                status,
            )
        });
        if !parse_error.is_null() && (0x10400..=0x10402).contains(err) {
            parse_error.write_unaligned(parse);
        }
        Ok(n)
    })
}

// Spoof detection. The native checker and result are different opaque types.
// Their sets are views, so uset_close must not invalidate a borrowed handle.
// Keep a result's numeric set identity across repeated checks and refresh its
// contents in place. Reconfiguring a checker invalidates its old allowed set.
#[derive(Default)]
struct BorrowedSet(usize);

impl BorrowedSet {
    unsafe fn update(&mut self, raw: *const c_void, err: i32) -> Result<*const c_void, i32> {
        if u_failure(err) {
            return Err(err);
        }
        if raw.is_null() {
            return Err(U_MISSING_RESOURCE_ERROR);
        }
        let value = snapshot_unicode_set(raw)?;
        if self.0 == 0 {
            let key = register_unicode_set(value, true, None) as usize;
            if let Some(entry) = unicode_sets()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&key)
            {
                entry.borrowed = true;
            }
            self.0 = key;
        } else {
            let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
            let entry = sets.get_mut(&self.0).ok_or(U_INVALID_STATE_ERROR)?;
            entry.elements = value;
            entry.pattern = None;
        }
        Ok(self.0 as *const c_void)
    }
}

impl Drop for BorrowedSet {
    fn drop(&mut self) {
        if self.0 != 0 {
            unicode_sets()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.0);
        }
    }
}

struct Checker {
    close: Close,
    image: Option<Arc<BinaryImage>>,
    allowed: BorrowedSet,
}

struct CheckResult {
    close: Close,
    numerics: BorrowedSet,
}

fn checkers() -> &'static Mutex<HashMap<usize, Checker>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, Checker>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn check_results() -> &'static Mutex<HashMap<usize, CheckResult>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, CheckResult>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn with_checker<T>(
    sc: *const c_void,
    op: impl FnOnce(&mut Checker) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut entries = checkers().lock().unwrap_or_else(|e| e.into_inner());
    op(entries
        .get_mut(&(sc as usize))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?)
}

fn with_result<T>(
    result: *const c_void,
    op: impl FnOnce(&mut CheckResult) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut entries = check_results().lock().unwrap_or_else(|e| e.into_inner());
    op(entries
        .get_mut(&(result as usize))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?)
}

unsafe fn register_checker(
    raw: *mut c_void,
    err: i32,
    close: Close,
    image: Option<Arc<BinaryImage>>,
) -> Result<*mut c_void, i32> {
    finish_open(raw, err, close)?;
    checkers().lock().unwrap_or_else(|e| e.into_inner()).insert(
        raw as usize,
        Checker {
            close,
            image,
            allowed: BorrowedSet::default(),
        },
    );
    Ok(raw)
}

pub unsafe extern "win64" fn uspoof_open(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let close = require_icu!("uspoof_close", Close);
        let raw = require_icu!("uspoof_open", Open)(err);
        register_checker(raw, *err, close, None)
    })
}

pub unsafe extern "win64" fn uspoof_openFromSource(
    confusables: *const c_char,
    length: i32,
    _whole_script: *const c_char,
    _whole_script_length: i32,
    error_type: *mut i32,
    parse_error: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        require(!confusables.is_null())?;
        optional_output(error_type)?;
        optional_output(parse_error)?;
        let input = checked_text_input(confusables, length)?;
        if input.is_empty() {
            return Err(U_INVALID_FORMAT_ERROR);
        }
        let close = require_icu!("uspoof_close", Close);
        let open = require_icu!(
            "uspoof_openFromSource",
            unsafe extern "C" fn(
                *const c_char,
                i32,
                *const c_char,
                i32,
                *mut i32,
                *mut UParseError,
                *mut i32,
            ) -> *mut c_void
        );
        let mut parse = UParseError::default();
        let mut file = 0;
        // ICU 58 retired the second input. The Wine API retains the slots.
        let raw = open(
            input.as_ptr(),
            input.len() as i32,
            null(),
            0,
            &mut file,
            &mut parse,
            err,
        );
        if !error_type.is_null() {
            error_type.write_unaligned(file);
        }
        if !parse_error.is_null() {
            parse_error.write_unaligned(parse);
        }
        finish_open(raw, *err, close)?;
        if let Err(code) = validate_compiled_checker(raw) {
            close(raw);
            return Err(code);
        }
        register_checker(raw, *err, close, None)
    })
}

pub unsafe extern "win64" fn uspoof_clone(sc: *const c_void, status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let close = require_icu!("uspoof_close", Close);
        let clone = require_icu!("uspoof_clone", CloneHandle);
        let (raw, image) = with_checker(sc, |entry| Ok((clone(sc, err), entry.image.clone())))?;
        register_checker(raw, *err, close, image)
    })
}

pub unsafe extern "win64" fn uspoof_close(sc: *mut c_void) {
    let entry = checkers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(sc as usize));
    if let Some(entry) = entry {
        (entry.close)(sc);
    }
}

pub unsafe extern "win64" fn uspoof_openCheckResult(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let close = require_icu!("uspoof_closeCheckResult", Close);
        let raw = require_icu!("uspoof_openCheckResult", Open)(err);
        finish_open(raw, *err, close)?;
        check_results()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                raw as usize,
                CheckResult {
                    close,
                    numerics: BorrowedSet::default(),
                },
            );
        Ok(raw)
    })
}

pub unsafe extern "win64" fn uspoof_closeCheckResult(result: *mut c_void) {
    let entry = check_results()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(result as usize));
    if let Some(entry) = entry {
        (entry.close)(result);
    }
}

type GetIntWithStatus = unsafe extern "C" fn(*const c_void, *mut i32) -> i32;
type GetSet = unsafe extern "C" fn(*const c_void, *mut i32) -> *const c_void;

pub unsafe extern "win64" fn uspoof_getChecks(sc: *const c_void, status: *mut i32) -> i32 {
    with_status(status, 0, |err| {
        with_checker(sc, |_| {
            Ok(require_icu!("uspoof_getChecks", GetIntWithStatus)(sc, err))
        })
    })
}

pub unsafe extern "win64" fn uspoof_setChecks(sc: *mut c_void, checks: i32, status: *mut i32) {
    with_status(status, (), |err| {
        with_checker(sc, |_| {
            require_icu!("uspoof_setChecks", SetInt)(sc, checks, err);
            Ok(())
        })
    })
}

const USPOOF_UNRESTRICTIVE: i32 = 0x60000000;

pub unsafe extern "win64" fn uspoof_getRestrictionLevel(sc: *const c_void) -> i32 {
    with_checker(sc, |_| {
        Ok(require_icu!("uspoof_getRestrictionLevel", GetInt)(sc))
    })
    .unwrap_or(USPOOF_UNRESTRICTIVE)
}

pub unsafe extern "win64" fn uspoof_setRestrictionLevel(sc: *mut c_void, level: i32) {
    let _ = with_checker(sc, |_| {
        require_icu!(
            "uspoof_setRestrictionLevel",
            unsafe extern "C" fn(*mut c_void, i32)
        )(sc, level);
        Ok(())
    });
}

pub unsafe extern "win64" fn uspoof_getAllowedLocales(
    sc: *mut c_void,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        with_checker(sc, |_| {
            let get = require_icu!(
                "uspoof_getAllowedLocales",
                unsafe extern "C" fn(*mut c_void, *mut i32) -> *const c_char
            );
            Ok(get(sc, err))
        })
    })
}

pub unsafe extern "win64" fn uspoof_setAllowedLocales(
    sc: *mut c_void,
    locales: *const c_char,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_checker(sc, |entry| {
            let set = require_icu!(
                "uspoof_setAllowedLocales",
                unsafe extern "C" fn(*mut c_void, *const c_char, *mut i32)
            );
            set(sc, required_name(locales)?, err);
            if !u_failure(*err) {
                entry.allowed = BorrowedSet::default();
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn uspoof_getAllowedChars(
    sc: *const c_void,
    status: *mut i32,
) -> *const c_void {
    with_status(status, null(), |err| {
        with_checker(sc, |entry| {
            if entry.allowed.0 != 0 {
                return Ok(entry.allowed.0 as *const c_void);
            }
            let raw = require_icu!("uspoof_getAllowedChars", GetSet)(sc, err);
            entry.allowed.update(raw, *err)
        })
    })
}

pub unsafe extern "win64" fn uspoof_setAllowedChars(
    sc: *mut c_void,
    set: *const c_void,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_checker(sc, |entry| {
            let apply = require_icu!(
                "uspoof_setAllowedChars",
                unsafe extern "C" fn(*mut c_void, *const c_void, *mut i32)
            );
            let host = read_set(set, Err(U_ILLEGAL_ARGUMENT_ERROR), |s| {
                TemporaryUnicodeSet::from_elements(s)
            })?;
            apply(sc, host.raw, err);
            if !u_failure(*err) {
                entry.allowed = BorrowedSet::default();
            }
            Ok(())
        })
    })
}

type GlobalSet = unsafe extern "C" fn(*mut i32) -> *const c_void;

unsafe fn spoof_set(
    storage: &Mutex<BorrowedSet>,
    get: Option<GlobalSet>,
    status: *mut i32,
) -> *const c_void {
    with_status(status, null(), |err| {
        let mut cached = storage.lock().unwrap_or_else(|e| e.into_inner());
        if cached.0 != 0 {
            return Ok(cached.0 as *const c_void);
        }
        let raw = get.ok_or(U_UNSUPPORTED_ERROR)?(err);
        cached.update(raw, *err)
    })
}

pub unsafe extern "win64" fn uspoof_getInclusionSet(status: *mut i32) -> *const c_void {
    static SET: Mutex<BorrowedSet> = Mutex::new(BorrowedSet(0));
    spoof_set(&SET, icu_sym!("uspoof_getInclusionSet", GlobalSet), status)
}

pub unsafe extern "win64" fn uspoof_getRecommendedSet(status: *mut i32) -> *const c_void {
    static SET: Mutex<BorrowedSet> = Mutex::new(BorrowedSet(0));
    spoof_set(
        &SET,
        icu_sym!("uspoof_getRecommendedSet", GlobalSet),
        status,
    )
}

pub unsafe extern "win64" fn uspoof_getCheckResultChecks(
    result: *const c_void,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        with_result(result, |_| {
            Ok(require_icu!(
                "uspoof_getCheckResultChecks",
                GetIntWithStatus
            )(result, err))
        })
    })
}

pub unsafe extern "win64" fn uspoof_getCheckResultRestrictionLevel(
    result: *const c_void,
    status: *mut i32,
) -> i32 {
    with_status(status, USPOOF_UNRESTRICTIVE, |err| {
        with_result(result, |_| {
            Ok(require_icu!(
                "uspoof_getCheckResultRestrictionLevel",
                GetIntWithStatus
            )(result, err))
        })
    })
}

unsafe fn refresh_numbers(
    result: *const c_void,
    entry: &mut CheckResult,
    err: &mut i32,
) -> Result<*const c_void, i32> {
    let raw = require_icu!("uspoof_getCheckResultNumerics", GetSet)(result, err);
    entry.numerics.update(raw, *err)
}

pub unsafe extern "win64" fn uspoof_getCheckResultNumerics(
    result: *const c_void,
    status: *mut i32,
) -> *const c_void {
    with_status(status, null(), |err| {
        with_result(result, |entry| {
            if entry.numerics.0 != 0 {
                return Ok(entry.numerics.0 as *const c_void);
            }
            refresh_numbers(result, entry, err)
        })
    })
}

type Check<T> = unsafe extern "C" fn(*const c_void, *const T, i32, *mut i32, *mut i32) -> i32;
type Check2<T> = unsafe extern "C" fn(*const c_void, *const T, i32, *mut c_void, *mut i32) -> i32;
type Confusable<T> =
    unsafe extern "C" fn(*const c_void, *const T, i32, *const T, i32, *mut i32) -> i32;

unsafe fn check<T: Copy + Default + PartialEq>(
    sc: *const c_void,
    id: *const T,
    length: i32,
    position: *mut i32,
    status: *mut i32,
    check: Option<Check<T>>,
) -> i32 {
    with_status(status, 0, |err| {
        with_checker(sc, |_| {
            optional_output(position)?;
            let input = checked_text_input(id, length)?;
            let mut pos = 0;
            let flags = check.ok_or(U_UNSUPPORTED_ERROR)?(
                sc,
                input_ptr(&input),
                input.len() as i32,
                &mut pos,
                err,
            );
            if !position.is_null() {
                position.write_unaligned(pos);
            }
            Ok(flags)
        })
    })
}

pub unsafe extern "win64" fn uspoof_check(
    sc: *const c_void,
    id: *const u16,
    length: i32,
    position: *mut i32,
    status: *mut i32,
) -> i32 {
    check(
        sc,
        id,
        length,
        position,
        status,
        icu_sym!("uspoof_check", Check<u16>),
    )
}

pub unsafe extern "win64" fn uspoof_checkUTF8(
    sc: *const c_void,
    id: *const c_char,
    length: i32,
    position: *mut i32,
    status: *mut i32,
) -> i32 {
    check(
        sc,
        id,
        length,
        position,
        status,
        icu_sym!("uspoof_checkUTF8", Check<c_char>),
    )
}

unsafe fn check2<T: Copy + Default + PartialEq>(
    sc: *const c_void,
    id: *const T,
    length: i32,
    result: *mut c_void,
    status: *mut i32,
    check: Option<Check2<T>>,
) -> i32 {
    with_status(status, 0, |err| {
        with_checker(sc, |_| {
            let input = checked_text_input(id, length)?;
            let check = check.ok_or(U_UNSUPPORTED_ERROR)?;
            if result.is_null() {
                return Ok(check(
                    sc,
                    input_ptr(&input),
                    input.len() as i32,
                    result,
                    err,
                ));
            }
            with_result(result, |entry| {
                let flags = check(sc, input_ptr(&input), input.len() as i32, result, err);
                if !u_failure(*err) && entry.numerics.0 != 0 {
                    refresh_numbers(result, entry, err)?;
                }
                Ok(flags)
            })
        })
    })
}

pub unsafe extern "win64" fn uspoof_check2(
    sc: *const c_void,
    id: *const u16,
    length: i32,
    result: *mut c_void,
    status: *mut i32,
) -> i32 {
    check2(
        sc,
        id,
        length,
        result,
        status,
        icu_sym!("uspoof_check2", Check2<u16>),
    )
}

pub unsafe extern "win64" fn uspoof_check2UTF8(
    sc: *const c_void,
    id: *const c_char,
    length: i32,
    result: *mut c_void,
    status: *mut i32,
) -> i32 {
    check2(
        sc,
        id,
        length,
        result,
        status,
        icu_sym!("uspoof_check2UTF8", Check2<c_char>),
    )
}

unsafe fn confusable<T: Copy + Default + PartialEq>(
    sc: *const c_void,
    id1: *const T,
    length1: i32,
    id2: *const T,
    length2: i32,
    status: *mut i32,
    compare: Option<Confusable<T>>,
) -> i32 {
    with_status(status, 0, |err| {
        with_checker(sc, |_| {
            let a = checked_text_input(id1, length1)?;
            let b = checked_text_input(id2, length2)?;
            Ok(compare.ok_or(U_UNSUPPORTED_ERROR)?(
                sc,
                input_ptr(&a),
                a.len() as i32,
                input_ptr(&b),
                b.len() as i32,
                err,
            ))
        })
    })
}

pub unsafe extern "win64" fn uspoof_areConfusable(
    sc: *const c_void,
    id1: *const u16,
    length1: i32,
    id2: *const u16,
    length2: i32,
    status: *mut i32,
) -> i32 {
    confusable(
        sc,
        id1,
        length1,
        id2,
        length2,
        status,
        icu_sym!("uspoof_areConfusable", Confusable<u16>),
    )
}

pub unsafe extern "win64" fn uspoof_areConfusableUTF8(
    sc: *const c_void,
    id1: *const c_char,
    length1: i32,
    id2: *const c_char,
    length2: i32,
    status: *mut i32,
) -> i32 {
    confusable(
        sc,
        id1,
        length1,
        id2,
        length2,
        status,
        icu_sym!("uspoof_areConfusableUTF8", Confusable<c_char>),
    )
}

type Skeleton<T> =
    unsafe extern "C" fn(*const c_void, u32, *const T, i32, *mut T, i32, *mut i32) -> i32;

pub unsafe extern "win64" fn uspoof_getSkeleton(
    sc: *const c_void,
    kind: u32,
    id: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        with_checker(sc, |_| {
            let input = checked_wide_input(id, length)?;
            require(capacity != 0 || dest.is_null())?;
            let get = require_icu!("uspoof_getSkeleton", Skeleton<u16>);
            Ok(checked_wide_output(
                dest,
                capacity,
                &[],
                err,
                0,
                |out, cap, status| {
                    get(
                        sc,
                        kind,
                        input_ptr(&input),
                        input.len() as i32,
                        out,
                        cap,
                        status,
                    )
                },
            ))
        })
    })
}

pub unsafe extern "win64" fn uspoof_getSkeletonUTF8(
    sc: *const c_void,
    kind: u32,
    id: *const c_char,
    length: i32,
    dest: *mut c_char,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        with_checker(sc, |_| {
            output(dest, capacity)?;
            require(capacity != 0 || dest.is_null())?;
            let input = checked_text_input(id, length)?;
            let get = require_icu!("uspoof_getSkeletonUTF8", Skeleton<c_char>);
            Ok(get(
                sc,
                kind,
                input_ptr(&input),
                input.len() as i32,
                dest,
                capacity,
                err,
            ))
        })
    })
}

// Both ICU serializers produce platform-native data. Stage on a suitably
// aligned allocation. Neither an unaligned guest buffer nor a guest-owned
// mutable image becomes permanent storage for an ICU object.
struct BinaryImage {
    words: Vec<u64>,
    length: usize,
}

impl BinaryImage {
    fn new(length: usize) -> Result<Self, i32> {
        let slots = length.div_ceil(8);
        let mut words = vec![];
        words
            .try_reserve_exact(slots)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        words.resize(slots, 0);
        Ok(Self { words, length })
    }

    unsafe fn read(src: *const u8, length: usize) -> Result<Self, i32> {
        require(text_span(src, length, false))?;
        let mut data = Self::new(length)?;
        std::ptr::copy_nonoverlapping(src, data.words.as_mut_ptr().cast(), length);
        Ok(data)
    }

    fn bytes(&self) -> &[u8] {
        // The entire allocation is initialized, including any padding.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.length) }
    }
}

unsafe fn write_image(
    dest: *mut u8,
    capacity: i32,
    err: &mut i32,
    write: impl Fn(*mut u8, i32, *mut i32) -> i32,
    remember: impl FnOnce(BinaryImage),
) -> Result<i32, i32> {
    output(dest, capacity)?;
    let mut probe = *err;
    let n = write(null_mut(), 0, &mut probe);
    if n <= 0 || n > capacity || (u_failure(probe) && probe != U_BUFFER_OVERFLOW_ERROR) {
        *err = probe;
        return Ok(n);
    }
    let mut image = BinaryImage::new(n as usize)?;
    let written = write(image.words.as_mut_ptr().cast(), n, err);
    if !u_failure(*err) {
        if written != n {
            return Err(U_INTERNAL_PROGRAM_ERROR);
        }
        std::ptr::copy_nonoverlapping(image.bytes().as_ptr(), dest, n as usize);
        remember(image);
    }
    Ok(written)
}

type SerializeChecker = unsafe extern "C" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32;

// The ICU parser accepts input containing only comments. It produces a
// checker with no keys, yet SpoofData::confusableLookup reads key 0 even
// when its table is empty. Check compiled tables before exposing a handle.
unsafe fn validate_compiled_checker(raw: *mut c_void) -> Result<(), i32> {
    let serialize = require_icu!("uspoof_serialize", SerializeChecker);
    let mut err = U_ZERO_ERROR;
    let size = serialize(raw, null_mut(), 0, &mut err);
    if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
        return Err(err);
    }
    if size < SPOOF_HEADER as i32 || size as usize > SPOOF_MAX_IMAGE {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    let mut image = BinaryImage::new(size as usize)?;
    err = U_ZERO_ERROR;
    let written = serialize(raw, image.words.as_mut_ptr().cast(), size, &mut err);
    if u_failure(err) {
        return Err(err);
    }
    if written != size || !valid_spoof_image(image.bytes()) {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    Ok(())
}

pub unsafe extern "win64" fn uspoof_serialize(
    sc: *mut c_void,
    dest: *mut c_void,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        with_checker(sc, |_| {
            let serialize = require_icu!("uspoof_serialize", SerializeChecker);
            write_image(
                dest.cast(),
                capacity,
                err,
                |p, n, e| serialize(sc, p.cast(), n, e),
                |_| {},
            )
        })
    })
}

// Wine 12.0-rc2 libs/icui18n/uspoof_impl.h, SpoofDataHeader, v2. Native
// ICU checks the magic and format but trusts the table references. Check
// every byte offset, count, lookup key and indirect string before opening.
const SPOOF_HEADER: usize = 96;
const SPOOF_MAGIC: u32 = 0x3845_fdef;
// In the v2 layout (libs/icui18n/uspoof_conf.cpp), each Unicode code
// point has at most one 4-byte key and 2-byte value. String offsets are
// u16 and mapping lengths are 1..=256, followed by a terminating unit.
// At these maxima all three table sizes already include 16-byte alignment.
const SPOOF_MAX_UNITS: usize = u16::MAX as usize + 256;
const SPOOF_MAX_IMAGE: usize = SPOOF_HEADER + 0x110000 * 6 + (SPOOF_MAX_UNITS + 1) * 2;

fn valid_spoof_image(bytes: &[u8]) -> bool {
    if !(SPOOF_HEADER..=SPOOF_MAX_IMAGE).contains(&bytes.len()) {
        return false;
    }
    let word = |offset: usize| {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize
    };
    if word(0) != SPOOF_MAGIC as usize || word(4) != 2 || word(8) != bytes.len() {
        return false;
    }
    let (keys, count, values, strings, units) = (word(12), word(16), word(20), word(28), word(32));
    // Each key occupies one code point, each value is one u16. Mappings
    // longer than one UTF-16 unit are indexed into the last table.
    if count == 0
        || count > 0x110000
        || word(24) != count
        || units > SPOOF_MAX_UNITS
        || keys < SPOOF_HEADER
        || keys % 4 != 0
        || values % 2 != 0
        || strings % 2 != 0
        || keys + count * 4 > values
        || values + count * 2 > strings
        || strings + units * 2 > bytes.len()
    {
        return false;
    }
    let mut previous = None;
    for i in 0..count {
        let key = word(keys + 4 * i);
        let point = key & 0x00ff_ffff;
        if point > 0x10ffff || previous.is_some_and(|prev| prev >= point) {
            return false;
        }
        previous = Some(point);
        let length = (key >> 24) + 1;
        if length > 1 {
            let at = values + 2 * i;
            let start = u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize;
            if start + length > units {
                return false;
            }
        }
    }
    true
}

pub unsafe extern "win64" fn uspoof_openFromSerialized(
    data: *const c_void,
    length: i32,
    actual_length: *mut i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        optional_output(actual_length)?;
        require(!data.is_null() && length >= 0)?;
        if length < SPOOF_HEADER as i32 {
            return Err(U_INVALID_FORMAT_ERROR);
        }
        let data = data.cast::<u8>();
        require(text_span(data, SPOOF_HEADER, false))?;
        let used = data.add(8).cast::<u32>().read_unaligned() as usize;
        // Reject impossible headers before allocating an aligned copy,
        // then recheck the complete snapshot to avoid trusting guest data.
        if data.cast::<u32>().read_unaligned() != SPOOF_MAGIC
            || data.add(4).cast::<u32>().read_unaligned() != 2
            || !(SPOOF_HEADER..=SPOOF_MAX_IMAGE).contains(&used)
            || used > length as usize
        {
            return Err(U_INVALID_FORMAT_ERROR);
        }
        let image = Arc::new(BinaryImage::read(data, used)?);
        if !valid_spoof_image(image.bytes()) {
            return Err(U_INVALID_FORMAT_ERROR);
        }
        let close = require_icu!("uspoof_close", Close);
        let open = require_icu!(
            "uspoof_openFromSerialized",
            unsafe extern "C" fn(*const c_void, i32, *mut i32, *mut i32) -> *mut c_void
        );
        let mut actual = 0;
        let raw = open(image.bytes().as_ptr().cast(), used as i32, &mut actual, err);
        let raw = register_checker(raw, *err, close, Some(image))?;
        if !actual_length.is_null() {
            actual_length.write_unaligned(actual);
        }
        Ok(raw)
    })
}

// ICU's collation loader accepts nested tries containing references it
// cannot validate against the outer image size. Accept plain settings and
// independently reconstruct reorder-only images. For full tailorings
// require byte equality to a recently emitted native image.
// Fresh-process, oversized or evicted complex images return
// U_UNSUPPORTED_ERROR. Pins owned by live collators survive cache eviction.
const IMAGE_CACHE_BYTES: usize = 8 * 1024 * 1024;
const IMAGE_CACHE_ENTRIES: usize = 64;

struct CollatorBacking {
    _image: Arc<BinaryImage>,
    _base: Arc<Collator>,
}

#[derive(Default)]
struct ImageCache {
    images: std::collections::VecDeque<Arc<BinaryImage>>,
    bytes: usize,
}

impl ImageCache {
    fn remember(&mut self, image: BinaryImage) {
        if image.length <= 36 || image.length > IMAGE_CACHE_BYTES {
            return;
        }
        // Reorder-only snapshots can be reconstructed independently.
        let bytes = image.bytes();
        let header = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if bytes.get(header..header + 4) == Some(&8u32.to_le_bytes()) {
            return;
        }
        if let Some(index) = self.images.iter().position(|entry| entry.bytes() == bytes) {
            if let Some(found) = self.images.remove(index) {
                self.images.push_back(found);
            }
            return;
        }
        while self.images.len() >= IMAGE_CACHE_ENTRIES
            || self.bytes + image.length > IMAGE_CACHE_BYTES
        {
            if let Some(oldest) = self.images.pop_front() {
                self.bytes -= oldest.length;
            } else {
                break;
            }
        }
        self.bytes += image.length;
        self.images.push_back(Arc::new(image));
    }
}

fn collation_images() -> &'static Mutex<ImageCache> {
    static CACHE: OnceLock<Mutex<ImageCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

type LoadCollation = unsafe extern "C" fn(*const u8, i32, *const c_void, *mut i32) -> *mut c_void;
type SaveCollation = unsafe extern "C" fn(*const c_void, *mut u8, i32, *mut i32) -> i32;

// An eight-index image has script order data but no tailored trie.
// Reconstruct it from its public reorder codes, ignoring all guest-supplied
// ranges and lookup entries. Only host-generated bytes which exactly match
// the complete image are ever passed to ICU's binary loader.
unsafe fn rebuild_reordered_image(
    image: &BinaryImage,
    header: usize,
    base: *const c_void,
) -> Result<Arc<BinaryImage>, i32> {
    let body = &image.bytes()[header..];
    let offset =
        |i: usize| u32::from_le_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]) as usize;
    let (codes, table) = (offset(20), offset(24));
    if codes != 32 || table <= codes || table % 4 != 0 || table + 256 != body.len() {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    let mut order = Vec::new();
    order
        .try_reserve_exact((table - codes) / 4)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    for at in (codes..table).step_by(4) {
        let code = offset(at);
        // The high half-word is zero for script codes and nonzero for
        // range limits in the optional suffix (CollationDataReader).
        if code > u16::MAX as usize {
            break;
        }
        order.push(code as i32);
    }
    if order.is_empty() {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    // Start with the validated two-index settings form. Retain the base
    // and this aligned image until the temporary collator has closed.
    let mut plain = BinaryImage::new(header + 8)?;
    let buffer = plain.words.as_mut_ptr().cast::<u8>();
    std::ptr::copy_nonoverlapping(image.bytes().as_ptr(), buffer, plain.length);
    buffer.add(header).cast::<u32>().write_unaligned(2);
    let open = require_icu!("ucol_openBinary", LoadCollation);
    let close = require_icu!("ucol_close", Close);
    let set = require_icu!(
        "ucol_setReorderCodes",
        unsafe extern "C" fn(*mut c_void, *const i32, i32, *mut i32)
    );
    let save = require_icu!("ucol_cloneBinary", SaveCollation);
    let mut err = U_ZERO_ERROR;
    let raw = open(buffer, plain.length as i32, base, &mut err);
    let _temporary = Collator {
        raw: finish_open(raw, err, close)? as usize,
        close,
        backing: None,
    };
    set(raw, order.as_ptr(), order.len() as i32, &mut err);
    if u_failure(err) {
        return Err(if err == U_ILLEGAL_ARGUMENT_ERROR {
            U_INVALID_FORMAT_ERROR
        } else {
            err
        });
    }
    let mut fresh = BinaryImage::new(image.length)?;
    let n = save(
        raw,
        fresh.words.as_mut_ptr().cast(),
        image.length as i32,
        &mut err,
    );
    if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
        return Err(err);
    }
    if u_failure(err) || n != image.length as i32 || fresh.bytes() != image.bytes() {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    Ok(Arc::new(fresh))
}

pub unsafe extern "win64" fn ucol_cloneBinary(
    coll: *const c_void,
    dest: *mut u8,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let _owner = pin(coll)?;
        let clone = require_icu!("ucol_cloneBinary", SaveCollation);
        write_image(
            dest,
            capacity,
            err,
            |p, n, e| clone(coll, p, n, e),
            |image| {
                collation_images()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remember(image);
            },
        )
    })
}

// Wine 12.0-rc2 libs/icui18n/collationdata{reader,writer}.cpp and
// collationsettings.h. Format 5 settings have four strengths plus IDENTICAL,
// four maxVariable groups, two alternate modes, and no lone UPPER_FIRST bit.
fn valid_settings(options: u16) -> bool {
    matches!(options >> 12, 0..=3 | 15)
        && (options & 0x70) <= 0x30
        && options & 0x88 == 0
        && options & 0x300 != 0x100
}

unsafe fn collation_image(
    src: *const u8,
    length: i32,
    base: *const c_void,
) -> Result<Arc<BinaryImage>, i32> {
    // Negative lengths request size discovery from the header and indexes.
    let available = if length < 0 {
        i32::MAX as usize
    } else {
        length as usize
    };
    require(available >= 24 && text_span(src, 24, false))?;
    let header = src.cast::<u16>().read_unaligned() as usize;
    if !matches!(header, 24 | 28) {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    require(available >= header + 8 && text_span(src, header + 8, false))?;
    let table = src.add(header).cast::<u32>();
    let count = table.read_unaligned() as usize;
    if !matches!(count, 2 | 7 | 8 | 13..=20) || header + count * 4 > available {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    require(text_span(src, header + count * 4, false))?;
    let size = if count == 2 {
        8
    } else {
        table.add(count - 1).read_unaligned() as usize
    };
    if size < count * 4 || size > available - header {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    if size + header > IMAGE_CACHE_BYTES {
        return Err(U_UNSUPPORTED_ERROR);
    }
    let image = BinaryImage::read(src, header + size)?;
    let bytes = image.bytes();
    if bytes[..2] != (header as u16).to_le_bytes()
        || bytes[2..12] != [0xda, 0x27, 20, 0, 0, 0, 0, 0, 2, 0]
        || &bytes[12..16] != b"UCol"
        || bytes[16..20] != [5, 0, 0, 0]
        || bytes[header..header + 4] != (count as u32).to_le_bytes()
        || !valid_settings(u16::from_le_bytes([bytes[header + 4], bytes[header + 5]]))
    {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    if count == 2 {
        // The native reader additionally checks the base root identity,
        // numeric primary and encoded UCA version before applying settings.
        return Ok(Arc::new(image));
    }
    if count == 8 {
        return rebuild_reordered_image(&image, header, base);
    }
    let cache = collation_images().lock().unwrap_or_else(|e| e.into_inner());
    cache
        .images
        .iter()
        .find(|candidate| candidate.bytes() == bytes)
        .cloned()
        .ok_or(U_UNSUPPORTED_ERROR)
}

pub unsafe extern "win64" fn ucol_openBinary(
    data: *const u8,
    length: i32,
    base: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let owner = pin(base)?;
        let image = collation_image(data, length, base)?;
        let close = require_icu!("ucol_close", Close);
        let open = require_icu!("ucol_openBinary", LoadCollation);
        let raw = open(image.bytes().as_ptr(), image.length as i32, base, err);
        let raw = finish_open(raw, *err, close)?;
        let backing = Arc::new(CollatorBacking {
            _image: image,
            _base: owner,
        });
        Ok(own_collator(raw, close, Some(backing)))
    })
}

// Native ICU drives an aligned UCharIterator containing host callbacks only.
// Each callback dispatches the corresponding Win64 slot with the original
// (possibly unaligned) iterator address so providers retain their own state.
// ICU's collation algorithms use the public movement and code-unit callbacks
// in libs/icucommon/unicode/uiter.h. getState and setState are optional.
struct IterBridge {
    guest: *mut UCharIterator,
    callbacks: [usize; 7],
    invalid_unit: std::cell::Cell<bool>,
}

impl IterBridge {
    unsafe fn new(guest: *mut UCharIterator) -> Result<Self, i32> {
        require(text_span(guest, 1, true))?;
        let mut callbacks = [0; 7];
        for (slot, value) in callbacks.iter_mut().enumerate() {
            let addr = iterator_callback(guest, slot);
            if !super::valid_callback(addr) {
                return Err(U_UNSUPPORTED_ERROR);
            }
            *value = addr;
        }
        Ok(Self {
            guest,
            callbacks,
            invalid_unit: std::cell::Cell::new(false),
        })
    }

    fn native(&self) -> UCharIterator {
        UCharIterator {
            context: std::ptr::from_ref(self).cast(),
            length: 0,
            start: 0,
            index: 0,
            limit: 0,
            reserved: 0,
            padding: 0,
            callbacks: [
                Self::index as *const () as usize,
                Self::move_by as *const () as usize,
                Self::has::<2> as *const () as usize,
                Self::has::<3> as *const () as usize,
                Self::unit::<ITER_CURRENT> as *const () as usize,
                Self::unit::<ITER_NEXT> as *const () as usize,
                Self::unit::<ITER_PREVIOUS> as *const () as usize,
                0,
                0,
                0,
            ],
        }
    }

    unsafe fn from_native<'a>(iter: *const UCharIterator) -> &'a Self {
        // Only supplied to synchronous native ICU calls while self is live.
        &*std::ptr::addr_of!((*iter).context)
            .read_unaligned()
            .cast::<Self>()
    }

    unsafe fn call(&self, slot: usize, a: i32, b: i32) -> i32 {
        crate::call_guest8(
            self.callbacks[slot],
            self.guest as u64,
            a as u32 as u64,
            b as u32 as u64,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    }

    unsafe extern "C" fn index(iter: *mut UCharIterator, origin: i32) -> i32 {
        Self::from_native(iter).call(0, origin, 0)
    }

    unsafe extern "C" fn move_by(iter: *mut UCharIterator, delta: i32, origin: i32) -> i32 {
        Self::from_native(iter).call(ITER_MOVE, delta, origin)
    }

    unsafe extern "C" fn has<const SLOT: usize>(iter: *mut UCharIterator) -> i8 {
        Self::from_native(iter).call(SLOT, 0, 0) as i8
    }

    unsafe extern "C" fn unit<const SLOT: usize>(iter: *mut UCharIterator) -> i32 {
        let bridge = Self::from_native(iter);
        if bridge.invalid_unit.get() {
            return -1;
        }
        let unit = bridge.call(SLOT, 0, 0);
        if (-1..=0xffff).contains(&unit) {
            unit
        } else {
            // An invalid code unit must not reach ICU's fast UTF-16 lookup.
            bridge.invalid_unit.set(true);
            -1
        }
    }
}

pub unsafe extern "win64" fn ucol_strcollIter(
    coll: *const c_void,
    source: *mut UCharIterator,
    target: *mut UCharIterator,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        // Pinning does not hold a registry lock across guest callbacks.
        let _owner = pin(coll)?;
        let compare = require_icu!(
            "ucol_strcollIter",
            unsafe extern "C" fn(
                *const c_void,
                *mut UCharIterator,
                *mut UCharIterator,
                *mut i32,
            ) -> i32
        );
        let a = IterBridge::new(source)?;
        if source == target {
            return Ok(0);
        }
        let b = IterBridge::new(target)?;
        let order = compare(coll, &mut a.native(), &mut b.native(), err);
        if a.invalid_unit.get() || b.invalid_unit.get() {
            return Err(U_INVALID_CHAR_FOUND);
        }
        Ok(order)
    })
}

pub unsafe extern "win64" fn ucol_nextSortKeyPart(
    coll: *const c_void,
    source: *mut UCharIterator,
    state: *mut u32,
    dest: *mut u8,
    count: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let _owner = pin(coll)?;
        output(state, 2)?;
        output(dest, count)?;
        let iter = IterBridge::new(source)?;
        if count == 0 {
            return Ok(0);
        }
        let next = require_icu!(
            "ucol_nextSortKeyPart",
            unsafe extern "C" fn(
                *const c_void,
                *mut UCharIterator,
                *mut u32,
                *mut u8,
                i32,
                *mut i32,
            ) -> i32
        );
        let mut progress = state.cast::<[u32; 2]>().read_unaligned();
        // RuleBasedCollator::internalNextSortKeyPart encodes the level
        // (NO_LEVEL through ZERO_LEVEL) and a signed byte count within it.
        require(progress[0] <= 7 && progress[1] <= (i32::MAX - count) as u32)?;
        let mut out = Vec::<u8>::new();
        out.try_reserve_exact(count as usize)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        out.resize(count as usize, 0);
        let n = next(
            coll,
            &mut iter.native(),
            progress.as_mut_ptr(),
            out.as_mut_ptr(),
            count,
            err,
        );
        if iter.invalid_unit.get() {
            return Err(U_INVALID_CHAR_FOUND);
        }
        if !u_failure(*err) {
            // Final chunks are zero-padded through count, independent of n.
            std::ptr::copy_nonoverlapping(out.as_ptr(), dest, count as usize);
            state.cast::<[u32; 2]>().write_unaligned(progress);
        }
        Ok(n)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    // Always leave a leading sentinel, regardless of the allocator's alignment.
    fn odd<T>(bytes: &mut [u8]) -> *mut T {
        bytes
            .as_mut_ptr()
            .wrapping_add(1 + (bytes.as_ptr() as usize & 1))
            .cast()
    }

    #[test]
    fn sort_key_hash_and_order_fields_are_data_independent() {
        let bytes: [u8; 129] = std::array::from_fn(|i| ((i * 7) % 255) as u8);
        unsafe {
            assert_eq!(ucol_keyHashCode(null(), 0), 1);
            assert_eq!(ucol_keyHashCode([2].as_ptr(), 1), 1);
            assert_eq!(ucol_keyHashCode(bytes.as_ptr(), -1), 0);
            // Cover the stride changes at 64 and 96 bytes.
            for (n, expected) in [
                (3, 273),
                (63, -1496613527),
                (64, -387165499),
                (95, 419221660),
                (96, -1250930102),
                (129, 750255362),
            ] {
                assert_eq!(ucol_keyHashCode(bytes.as_ptr(), n), expected);
            }
            let order = 0xfedcba98u32 as i32;
            assert_eq!(ucol_primaryOrder(order), 0xfedc);
            assert_eq!(ucol_secondaryOrder(order), 0xba);
            assert_eq!(ucol_tertiaryOrder(order), 0x98);
        }
    }

    #[test]
    fn sort_key_bounds_and_level_merges_preserve_limits_and_aliases() {
        unsafe {
            let mut err = 0;
            let src = [3u8, 4, 1, 5, 1, 7, 0];
            let mut out = [0xaau8; 16];
            assert_eq!(
                ucol_getBound(src.as_ptr(), -1, 1, 1, out.as_mut_ptr(), 3, &mut err),
                4
            );
            assert_eq!(out, [0xaa; 16]);
            assert_eq!(
                ucol_getBound(src.as_ptr(), -1, 1, 1, out.as_mut_ptr(), 4, &mut err),
                4
            );
            assert_eq!(&out[..5], &[3, 4, 2, 0, 0xaa]);
            assert_eq!(
                ucol_getBound(src.as_ptr(), -1, 2, 2, out.as_mut_ptr(), 7, &mut err),
                7
            );
            assert_eq!(&out[..8], &[3, 4, 1, 5, 255, 255, 0, 0xaa]);
            assert_eq!(
                ucol_getBound(src.as_ptr(), -1, 0, 3, out.as_mut_ptr(), 7, &mut err),
                7
            );
            assert_eq!(&out[..7], &src);
            assert_eq!(err, U_SORT_KEY_TOO_SHORT_WARNING);
            err = 0;
            assert_eq!(
                ucol_getBound(src.as_ptr(), 2, 0, 1, out.as_mut_ptr(), 3, &mut err),
                3
            );
            assert_eq!(&out[..3], &[3, 4, 0]);
            assert_eq!(err, U_SORT_KEY_TOO_SHORT_WARNING);
            // On an empty NUL-terminated key, byte 1 belongs to unrelated
            // storage. Do not copy it even when more levels were requested.
            err = 0;
            let empty = [0, 17, 115, 159, 0];
            out.fill(0xaa);
            assert_eq!(
                ucol_getBound(empty.as_ptr(), -1, 0, 4, out.as_mut_ptr(), 16, &mut err),
                2
            );
            assert_eq!(err, U_SORT_KEY_TOO_SHORT_WARNING);
            assert_eq!(&out[..3], &[0, 0, 0xaa]);
            let other = [8u8, 1, 9, 0];
            assert_eq!(
                ucol_mergeSortkeys(src.as_ptr(), 7, other.as_ptr(), -1, null_mut(), 0),
                11
            );
            out[..7].copy_from_slice(&src);
            assert_eq!(
                ucol_mergeSortkeys(out.as_ptr(), 7, other.as_ptr(), -1, out.as_mut_ptr(), 11),
                11
            );
            assert_eq!(&out[..12], &[3, 4, 2, 8, 1, 5, 2, 9, 1, 7, 0, 0xaa]);
            let embedded = [8u8, 0, 9, 0];
            assert_eq!(
                ucol_mergeSortkeys(src.as_ptr(), -1, embedded.as_ptr(), 4, out.as_mut_ptr(), 11),
                9
            );
            assert_eq!(&out[..9], &[3, 4, 2, 8, 1, 5, 1, 7, 0]);
            assert_eq!(
                ucol_mergeSortkeys(src.as_ptr(), 3, embedded.as_ptr(), 4, out.as_mut_ptr(), 11),
                0
            );
            assert_eq!(out[0], 0);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn sort_keys_images_and_status_respect_the_last_accessible_byte() {
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let base = libc::mmap(
                null_mut(),
                2 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(base, libc::MAP_FAILED);
            let guard = base.cast::<u8>().add(page);
            assert_eq!(libc::mprotect(guard.cast(), page, libc::PROT_NONE), 0);
            let last = guard.sub(1);
            let mut err = 0;
            let mut out = [0xaau8; 4];
            last.write(0);
            assert_eq!(
                ucol_getBound(last, -1, 0, 1, out.as_mut_ptr(), 2, &mut err),
                2
            );
            assert_eq!(out, [0, 0, 0xaa, 0xaa]);
            assert_eq!(err, U_SORT_KEY_TOO_SHORT_WARNING);
            last.write(47);
            assert_eq!(ucol_keyHashCode(last, 1), 47);
            assert_eq!(ucol_keyHashCode(last, 2), 0);
            err = 0;
            assert_eq!(ucol_getBound(last, 1, 0, 1, last, 1, &mut err), 2);
            assert_eq!(last.read(), 47);
            assert_eq!(err, U_SORT_KEY_TOO_SHORT_WARNING);
            err = 0;
            assert_eq!(
                ucol_getBound(last, -1, 0, 1, out.as_mut_ptr(), 2, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(
                uspoof_openFromSerialized(guard.sub(95).cast(), 96, null_mut(), &mut err).is_null()
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            // Neither the first readable status byte nor the invalid tail
            // should be touched on a failed status probe.
            assert!(ucol_openRules(null(), 0, -1, 2, null_mut(), last.cast()).is_null());
            assert_eq!(last.read(), 47);
            assert_eq!(libc::munmap(base, 2 * page), 0);
        }
    }

    #[test]
    fn invalid_and_failed_inputs_do_not_reach_icu() {
        unsafe {
            let mut err = 0;
            let bad = 1usize as *mut c_void;
            assert!(ucol_clone(bad, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(usearch_next(bad, &mut err), -1);
            assert_eq!(ucol_next(bad, null_mut()), -1);
            ucol_closeElements(bad);
            usearch_close(bad);
            err = U_INVALID_FORMAT_ERROR;
            let mut untouched = 123;
            assert!(ucol_safeClone(bad, null_mut(), &mut untouched, &mut err).is_null());
            assert_eq!(untouched, 123);
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            assert!(ucol_openRules(null(), 0, -1, 2, null_mut(), null_mut()).is_null());
            assert!(ucol_getAvailable(-1).is_null());
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn rules_clones_versions_and_sets_preserve_the_tailoring() {
        unsafe {
            let mut err_bytes = [0u8; 8];
            let err = odd::<i32>(&mut err_bytes);
            let rules = wide("&z < a");
            let mut input = [0u8; 22];
            let unaligned = odd::<u16>(&mut input);
            for (i, &unit) in rules.iter().enumerate() {
                unaligned.add(i).write_unaligned(unit);
            }
            let coll = ucol_openRules(unaligned, -1, -1, 2, null_mut(), err);
            assert!(!coll.is_null(), "{}", err.read_unaligned());
            let clone = ucol_clone(coll, err);
            assert!(!clone.is_null());
            ucol_setStrength(coll, 0);
            assert_eq!(ucol_getStrength(clone), 2);
            ucol_close(coll);
            let mut fields = [0u8; 8];
            let n = odd::<i32>(&mut fields);
            let rule_data = ucol_getRules(clone, n);
            assert!(!rule_data.is_null());
            assert_eq!(n.read_unaligned(), 6);
            assert_eq!(std::slice::from_raw_parts(rule_data, 6), &rules[..6]);
            input.fill(0x55);
            assert_eq!(ucol_getRulesEx(clone, 0, unaligned, 5), 6);
            assert_eq!(input, [0x55; 22]);
            assert_eq!(ucol_getRulesEx(clone, 0, unaligned, 6), 6);
            assert_eq!(unaligned.add(5).read_unaligned(), b'a' as u16);
            assert_eq!(unaligned.add(6).read_unaligned(), 0x5555);
            assert_eq!(ucol_getRulesEx(clone, 0, unaligned, 7), 6);
            assert_eq!(unaligned.read_unaligned(), b'&' as u16);
            assert_eq!(unaligned.add(6).read_unaligned(), 0);
            assert_eq!(input[0], 0x55);
            assert!(ucol_strcoll(clone, wide("a").as_ptr(), -1, wide("z").as_ptr(), -1) > 0);
            let mut version = [0; 6];
            ucol_getVersion(clone, version.as_mut_ptr().add(1));
            assert_ne!(version[1], 0);
            version.fill(0);
            ucol_getUCAVersion(clone, version.as_mut_ptr().add(1));
            assert_ne!(version[1], 0);
            assert_eq!(version[5], 0);
            let tailored = ucol_getTailoredSet(clone, err);
            assert!(!tailored.is_null());
            assert_eq!(uset_contains(tailored, b'a' as i32), 1);
            let expansions = uset_openEmpty();
            ucol_getContractionsAndExpansions(clone, null_mut(), expansions, 0, err);
            assert!(err.read_unaligned() <= 0);
            assert!(uset_size(expansions) > 0);
            uset_freeze(expansions);
            ucol_getContractionsAndExpansions(clone, expansions, null_mut(), 0, err);
            assert_eq!(err.read_unaligned(), U_NO_WRITE_PERMISSION);
            uset_close(expansions);
            uset_close(tailored);
            err.write_unaligned(0);
            n.write_unaligned(0);
            assert!(ucol_safeClone(clone, null_mut(), n, err).is_null());
            assert_eq!(n.read_unaligned(), 1);
            let safe = ucol_safeClone(clone, null_mut(), n, err);
            assert!(!safe.is_null());
            assert_eq!(err.read_unaligned(), U_SAFECLONE_ALLOCATED_WARNING);
            ucol_close(safe);
            ucol_close(clone);
            err.write_unaligned(0);
            assert!(ucol_clone(clone, err).is_null());
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            err.write_unaligned(0);
            let mut detail = [0xaau8; 80];
            let parse = odd::<UParseError>(&mut detail);
            assert!(ucol_openRules(wide("&z <").as_ptr(), -1, -1, 2, parse, err).is_null());
            assert!(err.read_unaligned() > 0);
            assert!(parse.read_unaligned().offset >= 0);
            assert_eq!(detail[0], 0xaa);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn collation_locales_reordering_and_sortkey_bounds() {
        unsafe {
            let mut err = 0;
            let coll = ucol_open(c"root".as_ptr(), &mut err);
            assert!(!coll.is_null());
            assert!(!ucol_getLocaleByType(coll, 1, &mut err).is_null());
            let count = ucol_countAvailable();
            assert!(count > 0 && ucol_getAvailable(count).is_null());
            let locales = ucol_openAvailableLocales(&mut err);
            assert!(!locales.is_null());
            assert_eq!(uenum_count(locales, &mut err), count);
            assert!(!uenum_next(locales, null_mut(), &mut err).is_null());
            uenum_close(locales);
            let keywords = ucol_getKeywords(&mut err);
            let first = uenum_next(keywords, null_mut(), &mut err);
            assert!(!first.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(first), c"collation");
            let values = ucol_getKeywordValues(first, &mut err);
            let local = ucol_getKeywordValuesForLocale(first, c"de".as_ptr(), 0, &mut err);
            assert!(uenum_count(local, &mut err) > 0);
            assert!(uenum_count(values, &mut err) > 0);
            uenum_close(values);
            uenum_close(local);
            uenum_close(keywords);
            let mut name = [0u16; 32];
            let n = ucol_getDisplayName(
                c"de".as_ptr(),
                c"en".as_ptr(),
                name.as_mut_ptr(),
                32,
                &mut err,
            );
            assert!(n > 0);
            assert_eq!(name[n as usize], 0);
            let mut equivalent = [0i8; 64];
            let mut available = 0;
            assert!(
                ucol_getFunctionalEquivalent(
                    equivalent.as_mut_ptr(),
                    64,
                    c"collation".as_ptr(),
                    c"de".as_ptr(),
                    &mut available,
                    &mut err
                ) > 0
            );
            assert!(err <= 0);
            let mut buf = [0xaau8; 12];
            let codes = odd::<i32>(&mut buf);
            codes.write_unaligned(25);
            codes.add(1).write_unaligned(14);
            ucol_setReorderCodes(coll, codes, 2, &mut err);
            assert_eq!(ucol_getReorderCodes(coll, null_mut(), 0, &mut err), 2);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            buf.fill(0xaa);
            assert_eq!(ucol_getReorderCodes(coll, codes, 2, &mut err), 2);
            assert_eq!(codes.read_unaligned(), 25);
            assert_eq!(codes.add(1).read_unaligned(), 14);
            assert_eq!(buf[0], 0xaa);
            assert_eq!(ucol_getEquivalentReorderCodes(25, codes, 2, &mut err), 1);
            assert_eq!(codes.read_unaligned(), 25);
            ucol_setMaxVariable(coll, 0x1002, &mut err);
            assert_eq!(ucol_getMaxVariable(coll), 0x1002);
            assert_ne!(ucol_getVariableTop(coll, &mut err), 0);
            let mut key = [0u8; 64];
            let k = ucol_getSortKey(coll, wide("abc").as_ptr(), -1, key.as_mut_ptr(), 64);
            assert!(k > 1);
            let mut bound = [0xaau8; 64];
            let n = ucol_getBound(key.as_ptr(), k, 0, 1, null_mut(), 0, &mut err);
            assert!(n > 1);
            assert_eq!(
                ucol_getBound(key.as_ptr(), k, 0, 1, bound.as_mut_ptr(), n - 1, &mut err),
                n
            );
            assert_eq!(bound[(n - 1) as usize], 0xaa);
            assert_eq!(
                ucol_getBound(key.as_ptr(), -1, 0, 1, bound.as_mut_ptr(), n, &mut err),
                n
            );
            assert_eq!(bound[(n - 1) as usize], 0);
            assert_eq!(bound[n as usize], 0xaa);
            assert_eq!(
                ucol_mergeSortkeys(key.as_ptr(), k, key.as_ptr(), -1, bound.as_mut_ptr(), 64),
                k * 2
            );
            assert_eq!(bound[(2 * k - 1) as usize], 0);
            ucol_close(coll);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn element_iterators_hold_text_and_collator_through_close() {
        unsafe {
            let mut err = 0;
            let coll = ucol_open(c"root".as_ptr(), &mut err);
            let empty = ucol_openElements(coll, null(), 0, &mut err);
            assert!(!empty.is_null());
            assert_eq!(ucol_next(empty, &mut err), -1);
            assert!(err <= 0);
            ucol_closeElements(empty);
            let it = ucol_openElements(coll, wide("ab").as_ptr(), -1, &mut err);
            assert!(!it.is_null());
            ucol_close(coll);
            let order = ucol_next(it, &mut err);
            assert_ne!(order, -1);
            assert_eq!(ucol_primaryOrder(order), (order >> 16) & 0xffff);
            assert_eq!(ucol_secondaryOrder(order), (order >> 8) & 0xff);
            assert_eq!(ucol_tertiaryOrder(order), order & 0xff);
            assert!(ucol_getMaxExpansion(it, order) >= 1);
            assert_eq!(ucol_getOffset(it), 1);
            assert_ne!(ucol_next(it, &mut err), -1);
            assert_eq!(ucol_next(it, &mut err), -1);
            ucol_reset(it);
            assert_eq!(ucol_getOffset(it), 0);
            ucol_setText(it, wide("a").as_ptr(), 1, &mut err);
            ucol_setOffset(it, 1, &mut err);
            assert_eq!(ucol_previous(it, &mut err), order);
            ucol_setOffset(it, 2, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            ucol_closeElements(it);
            err = 0;
            assert_eq!(ucol_next(it, &mut err), -1);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn search_owns_text_supports_overlap_and_honors_word_boundaries() {
        unsafe {
            let mut err = 0;
            let search = usearch_open(
                wide("aba").as_ptr(),
                -1,
                wide("ababa").as_ptr(),
                -1,
                c"en".as_ptr(),
                null_mut(),
                &mut err,
            );
            assert!(!search.is_null(), "{err}");
            let coll = usearch_getCollator(search);
            assert!(!coll.is_null());
            assert_eq!(ucol_getStrength(coll), 2);
            let child = usearch_openFromCollator(
                wide("cat").as_ptr(),
                -1,
                wide("scatter cat").as_ptr(),
                -1,
                coll,
                null_mut(),
                &mut err,
            );
            assert!(!child.is_null());
            usearch_setAttribute(search, 0, 1, &mut err);
            assert_eq!(usearch_getAttribute(search, 0), 1);
            assert_eq!(usearch_first(search, &mut err), 0);
            assert_eq!(usearch_next(search, &mut err), 2);
            assert_eq!(usearch_getOffset(search), 2);
            assert_eq!(usearch_getMatchedStart(search), 2);
            assert_eq!(usearch_getMatchedLength(search), 3);
            let mut bytes = [0xaau8; 12];
            let out = odd::<u16>(&mut bytes);
            assert_eq!(usearch_getMatchedText(search, out, 2, &mut err), 3);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(out.read_unaligned(), b'a' as u16);
            assert_eq!(out.add(1).read_unaligned(), b'b' as u16);
            assert_eq!(out.add(2).read_unaligned(), 0xaaaa);
            err = 0;
            assert_eq!(usearch_getMatchedText(search, out, 3, &mut err), 3);
            assert_eq!(err, U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(out.add(3).read_unaligned(), 0xaaaa);
            err = 0;
            assert_eq!(usearch_getMatchedText(search, out, 4, &mut err), 3);
            assert_eq!(out.add(3).read_unaligned(), 0);
            usearch_setOffset(search, 99, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            usearch_setPattern(search, null(), 0, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            usearch_setPattern(search, wide("c").as_ptr(), 1, &mut err);
            usearch_setText(search, wide("cd c").as_ptr(), 4, &mut err);
            let mut n = -1;
            assert_eq!(
                usearch_getText(search, &mut n).read_unaligned(),
                b'c' as u16
            );
            assert_eq!(n, 4);
            assert_eq!(
                usearch_getPattern(search, &mut n).read_unaligned(),
                b'c' as u16
            );
            assert_eq!(n, 1);
            usearch_reset(search);
            assert_eq!(usearch_last(search, &mut err), 3);
            assert_eq!(usearch_previous(search, &mut err), 0);
            assert_eq!(usearch_following(search, 1, &mut err), 3);
            assert_eq!(usearch_preceding(search, 3, &mut err), 0);
            usearch_close(search);
            assert_eq!(usearch_getCollator(child), coll);
            assert_eq!(usearch_first(child, &mut err), 1);
            let breaks = ubrk_open(1, c"en".as_ptr(), null(), 0, &mut err);
            assert!(!breaks.is_null());
            usearch_setBreakIterator(child, breaks, &mut err);
            assert_eq!(usearch_getBreakIterator(child), breaks.cast_const());
            ubrk_close(breaks);
            assert_eq!(usearch_first(child, &mut err), 8);
            usearch_setBreakIterator(child, null_mut(), &mut err);
            assert!(usearch_getBreakIterator(child).is_null());
            let other = ucol_open(c"root".as_ptr(), &mut err);
            usearch_setCollator(child, other, &mut err);
            assert_eq!(usearch_getCollator(child), other);
            assert!(pin_collator(coll).is_none());
            usearch_close(child);
            ucol_close(other);
            assert_eq!(usearch_first(child, &mut err), -1);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn stringprep_keeps_cached_opens_and_reports_unaligned_parse_details() {
        unsafe {
            let mut err = 0;
            let first = usprep_openByType(0, &mut err);
            let named = usprep_open(null(), c"rfc3491".as_ptr(), &mut err);
            assert!(!first.is_null() && !named.is_null());
            usprep_close(first);
            let source = wide("A\u{ad}B");
            assert_eq!(
                usprep_prepare(
                    named,
                    source.as_ptr(),
                    -1,
                    null_mut(),
                    0,
                    0,
                    null_mut(),
                    &mut err
                ),
                2
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            let mut out = [0xaau8; 12];
            let dest = odd::<u16>(&mut out);
            assert_eq!(
                usprep_prepare(named, source.as_ptr(), -1, dest, 3, 0, null_mut(), &mut err),
                2
            );
            assert_eq!(dest.read_unaligned(), b'a' as u16);
            assert_eq!(dest.add(1).read_unaligned(), b'b' as u16);
            assert_eq!(dest.add(2).read_unaligned(), 0);
            let mut detail = [0xaau8; 80];
            let parse = odd::<UParseError>(&mut detail);
            let bad = wide("A\u{e123}B");
            assert_eq!(
                usprep_prepare(named, bad.as_ptr(), -1, dest, 3, 0, parse, &mut err),
                0
            );
            assert_eq!(err, 0x10400);
            assert_eq!(parse.read_unaligned().offset, 1);
            assert_eq!(detail[0], 0xaa);
            usprep_close(named);
            err = 0;
            assert!(usprep_open(null(), c"folder/rfc3491".as_ptr(), &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(usprep_openByType(14, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(usprep_open(c"Z:\\profiles".as_ptr(), c"rfc3491".as_ptr(), &mut err).is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
        }
    }

    #[test]
    fn typed_collation_exports_are_registered() {
        let open: unsafe extern "win64" fn(
            *const u16,
            i32,
            i32,
            i32,
            *mut UParseError,
            *mut i32,
        ) -> *mut c_void = ucol_openRules;
        let version: unsafe extern "win64" fn(*const c_void, *mut u8) = ucol_getVersion;
        let search: unsafe extern "win64" fn(
            *const u16,
            i32,
            *const u16,
            i32,
            *const c_void,
            *mut c_void,
            *mut i32,
        ) -> *mut c_void = usearch_openFromCollator;
        let prepare: unsafe extern "win64" fn(
            *const c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            i32,
            *mut UParseError,
            *mut i32,
        ) -> i32 = usprep_prepare;
        let check: unsafe extern "win64" fn(
            *const c_void,
            *const c_char,
            i32,
            *mut c_void,
            *mut i32,
        ) -> i32 = uspoof_check2UTF8;
        let part: unsafe extern "win64" fn(
            *const c_void,
            *mut UCharIterator,
            *mut u32,
            *mut u8,
            i32,
            *mut i32,
        ) -> i32 = ucol_nextSortKeyPart;
        let binary: unsafe extern "win64" fn(
            *const u8,
            i32,
            *const c_void,
            *mut i32,
        ) -> *mut c_void = ucol_openBinary;
        for (name, handler) in [
            ("ucol_openBinary", binary as *const ()),
            ("ucol_nextSortKeyPart", part as *const ()),
            ("uspoof_check2UTF8", check as *const ()),
            ("ucol_openRules", open as *const ()),
            ("ucol_getVersion", version as *const ()),
            ("usearch_openFromCollator", search as *const ()),
            ("usprep_prepare", prepare as *const ()),
        ] {
            assert_eq!(crate::lookup("icu.dll", name), Some(handler), "{name}");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn spoof_checks_report_confusables_and_refresh_borrowed_sets() {
        unsafe {
            let mut err = 0;
            let sc = uspoof_open(&mut err);
            assert!(!sc.is_null(), "{err}");
            let other = uspoof_clone(sc, &mut err);
            assert!(!other.is_null());
            let checks = uspoof_getChecks(sc, &mut err);
            assert_ne!(checks & 128, 0);
            uspoof_setChecks(other, 128, &mut err);
            assert_eq!(uspoof_getChecks(other, &mut err), 128);
            assert_eq!(uspoof_getChecks(sc, &mut err), checks);
            uspoof_setChecks(other, -1, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            uspoof_setRestrictionLevel(other, 0x10000000);
            assert_eq!(uspoof_getRestrictionLevel(other), 0x10000000);
            let result = uspoof_openCheckResult(&mut err);
            assert!(!result.is_null());
            let flags = uspoof_check2UTF8(sc, c"a1\u{661}".as_ptr(), -1, result, &mut err);
            assert_ne!(flags & 128, 0);
            assert_eq!(uspoof_getCheckResultChecks(result, &mut err), flags);
            assert_ne!(uspoof_getCheckResultRestrictionLevel(result, &mut err), 0);
            let nums = uspoof_getCheckResultNumerics(result, &mut err);
            assert_eq!(uset_size(nums), 2);
            assert_eq!(uset_contains(nums, 0x660), 1);
            assert_eq!(uset_contains(nums, 0x30), 1);
            uset_close(nums.cast_mut());
            assert_eq!(uset_size(nums), 2);
            assert_eq!(
                uspoof_check2(sc, wide("a1").as_ptr(), 2, result, &mut err),
                0
            );
            assert_eq!(uspoof_getCheckResultNumerics(result, &mut err), nums);
            assert_eq!(uset_size(nums), 1);
            assert_eq!(uset_contains(nums, 0x660), 0);
            let mut bytes = [0xaau8; 8];
            let position = odd::<i32>(&mut bytes);
            assert_eq!(
                uspoof_checkUTF8(sc, c"abc".as_ptr(), -1, position, &mut err),
                0
            );
            assert_eq!(position.read_unaligned(), 0);
            assert_eq!(bytes[0], 0xaa);
            assert_ne!(
                uspoof_areConfusableUTF8(
                    sc,
                    c"paypal".as_ptr(),
                    -1,
                    c"p\u{430}ypal".as_ptr(),
                    -1,
                    &mut err
                ),
                0
            );
            assert_ne!(
                uspoof_areConfusable(
                    sc,
                    wide("paypal").as_ptr(),
                    -1,
                    wide("p\u{430}ypal").as_ptr(),
                    -1,
                    &mut err
                ),
                0
            );
            assert_eq!(
                uspoof_areConfusableUTF8(sc, c"abc".as_ptr(), -1, c"xyz".as_ptr(), -1, &mut err),
                0
            );
            let mut out = [0xaau8; 10];
            let dest = odd::<u16>(&mut out);
            assert_eq!(
                uspoof_getSkeleton(sc, 0, wide("m").as_ptr(), -1, dest, 3, &mut err),
                2
            );
            assert_eq!(dest.read_unaligned(), b'r' as u16);
            assert_eq!(dest.add(1).read_unaligned(), b'n' as u16);
            assert_eq!(dest.add(2).read_unaligned(), 0);
            assert_eq!(
                uspoof_getSkeletonUTF8(sc, 0, c"m".as_ptr(), -1, null_mut(), 0, &mut err),
                2
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            assert_eq!(
                uspoof_check2(sc, wide("abc").as_ptr(), 3, other, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            uspoof_closeCheckResult(result);
            assert_eq!(uset_size(nums), 0);
            uspoof_close(sc);
            uspoof_close(other);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn spoof_allowed_sets_copy_guest_contents_and_follow_the_checker() {
        unsafe {
            let mut err = 0;
            let sc = uspoof_open(&mut err);
            let set = uset_open(97, 122);
            uspoof_setAllowedChars(sc, set, &mut err);
            uset_close(set);
            let view = uspoof_getAllowedChars(sc, &mut err);
            assert_eq!(uset_isFrozen(view), 1);
            assert_eq!(uset_size(view), 26);
            assert_eq!(
                uspoof_check(sc, wide("abc").as_ptr(), -1, null_mut(), &mut err) & 64,
                0
            );
            assert_eq!(
                uspoof_check(sc, wide("AB").as_ptr(), -1, null_mut(), &mut err) & 64,
                64
            );
            uspoof_setAllowedLocales(sc, c"en".as_ptr(), &mut err);
            assert_eq!(uset_size(view), 0);
            let locales = uspoof_getAllowedLocales(sc, &mut err);
            assert!(!locales.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(locales), c"en");
            let allowed = uspoof_getAllowedChars(sc, &mut err);
            assert_eq!(uset_contains(allowed, b'A' as i32), 1);
            let recommended = uspoof_getRecommendedSet(&mut err);
            let inclusion = uspoof_getInclusionSet(&mut err);
            assert_eq!(uset_isFrozen(recommended), 1);
            assert_eq!(uset_contains(recommended, b'A' as i32), 1);
            assert!(uset_size(inclusion) > 0);
            uset_close(recommended.cast_mut());
            assert_eq!(uspoof_getRecommendedSet(&mut err), recommended);
            assert!(err <= 0);
            uspoof_close(sc);
            assert_eq!(uset_size(allowed), 0);
        }
    }

    #[test]
    fn spoof_table_checks_cover_indirect_strings_and_ordered_keys() {
        // Two v2 mappings, 'a' to 'b' and 'm' to the string "rn".
        let mut image = [0u8; 144];
        for (offset, value) in [
            (0, SPOOF_MAGIC),
            (4, 2),
            (8, 144),
            (12, 96),
            (16, 2),
            (20, 112),
            (24, 2),
            (28, 128),
            (32, 2),
            (96, 97),
            (100, 0x0100_006d),
            (112, 98),
            (128, 0x006e_0072),
        ] {
            image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert!(valid_spoof_image(&image));
        for (offset, value) in [
            (4, 3u32),
            (8, 143),
            (12, 97),
            (16, 3),
            (20, 96),
            (24, 1),
            (28, 129),
            (32, 1),
            (100, 0x0100_0061),
            (100, 0x0111_0000),
            (100, 0xff00_006d),
            (112, 0x0001_0062),
        ] {
            let mut invalid = image;
            invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(!valid_spoof_image(&invalid), "field {offset}");
        }
        // Reject an impossible declared size without allocating or walking
        // beyond the small header supplied by the caller.
        image[8..12].copy_from_slice(&i32::MAX.to_le_bytes());
        let mut err = 0;
        let mut used = -1;
        unsafe {
            assert!(uspoof_openFromSerialized(
                image.as_ptr().cast(),
                i32::MAX,
                &mut used,
                &mut err
            )
            .is_null());
        }
        assert_eq!(err, U_INVALID_FORMAT_ERROR);
        assert_eq!(used, -1);
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn spoof_source_and_serialization_validate_tables_and_retain_clone_data() {
        unsafe {
            let mut err = 0;
            let mut detail = [0xaau8; 80];
            let parse = odd::<UParseError>(&mut detail);
            let mut field = [0xaau8; 8];
            let kind = odd::<i32>(&mut field);
            assert!(uspoof_openFromSource(
                c"bad input\n".as_ptr(),
                -1,
                null(),
                0,
                kind,
                parse,
                &mut err
            )
            .is_null());
            assert_eq!(err, U_PARSE_ERROR);
            assert_eq!(kind.read_unaligned(), 1);
            assert_eq!(parse.read_unaligned().line, 1);
            assert_eq!(detail[0], 0xaa);
            err = 0;
            for source in [c"", c"# no mappings\n"] {
                assert!(uspoof_openFromSource(
                    source.as_ptr(),
                    -1,
                    null(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut err
                )
                .is_null());
                assert_eq!(err, U_INVALID_FORMAT_ERROR);
                err = 0;
            }
            let custom = uspoof_openFromSource(
                c"0061 ; 0062 ; MA\n".as_ptr(),
                -1,
                null(),
                0,
                kind,
                parse,
                &mut err,
            );
            assert!(!custom.is_null(), "{err}");
            assert_eq!(kind.read_unaligned(), 0);
            for (checker, expected) in [(custom, b'b'), (uspoof_open(&mut err), b'a')] {
                let n = uspoof_serialize(checker, null_mut(), 0, &mut err);
                assert!(n >= SPOOF_HEADER as i32);
                assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
                err = 0;
                let mut bytes = vec![0xaau8; n as usize + 8];
                let raw = odd::<u8>(&mut bytes);
                assert_eq!(uspoof_serialize(checker, raw.cast(), n, &mut err), n);
                assert_eq!(raw.add(n as usize).read(), 0xaa);
                assert_eq!(bytes[0], 0xaa);
                uspoof_close(checker);
                let saved = raw.add(12).cast::<u32>().read_unaligned();
                raw.add(12).cast::<u32>().write_unaligned(u32::MAX);
                kind.write_unaligned(-5);
                assert!(uspoof_openFromSerialized(raw.cast(), n, kind, &mut err).is_null());
                assert_eq!(err, U_INVALID_FORMAT_ERROR);
                assert_eq!(kind.read_unaligned(), -5);
                err = 0;
                raw.add(12).cast::<u32>().write_unaligned(saved);
                assert!(uspoof_openFromSerialized(raw.cast(), n - 1, kind, &mut err).is_null());
                assert_eq!(err, U_INVALID_FORMAT_ERROR);
                err = 0;
                let opened = uspoof_openFromSerialized(raw.cast(), n + 1, kind, &mut err);
                assert!(!opened.is_null(), "{err}");
                assert_eq!(kind.read_unaligned(), n);
                let clone = uspoof_clone(opened, &mut err);
                uspoof_close(opened);
                bytes.fill(0);
                let mut key = [0i8; 8];
                assert_eq!(
                    uspoof_getSkeletonUTF8(
                        clone,
                        0,
                        c"a".as_ptr(),
                        -1,
                        key.as_mut_ptr(),
                        8,
                        &mut err
                    ),
                    1
                );
                assert_eq!(key[0] as u8, expected);
                uspoof_close(clone);
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn iterator_collation_bridges_guest_callbacks_and_continues_sort_keys() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLBACKS: AtomicUsize = AtomicUsize::new(0);
        static ACTIVE: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn provider(iter: *mut UCharIterator) -> i32 {
            // Reentrant close retires the handle but cannot release its
            // native storage until the outer comparison returns.
            let active = ACTIVE.swap(0, Ordering::Relaxed);
            if active != 0 {
                ucol_close(active as *mut c_void);
            }
            CALLBACKS.fetch_add(1, Ordering::Relaxed);
            iter_step::<ITER_UTF16, 1>(iter)
        }
        unsafe extern "win64" fn invalid_unit(_iter: *mut UCharIterator) -> i32 {
            0x10000
        }
        unsafe {
            let mut err = 0;
            let coll = ucol_open(c"root".as_ptr(), &mut err);
            let mut left = [0u8; 120];
            let mut right = [0u8; 120];
            let (left, right) = (
                odd::<UCharIterator>(&mut left),
                odd::<UCharIterator>(&mut right),
            );
            let source = wide("abc");
            uiter_setString(left, source.as_ptr(), -1);
            uiter_setUTF8(right, c"abd".as_ptr(), -1);
            let callback = provider as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let mut slots = left.read_unaligned();
            slots.callbacks[ITER_NEXT] = callback;
            left.write_unaligned(slots);
            CALLBACKS.store(0, Ordering::Relaxed);
            let active = ucol_clone(coll, &mut err);
            assert!(!active.is_null());
            ACTIVE.store(active as usize, Ordering::Relaxed);
            assert!(ucol_strcollIter(active, left, right, &mut err) < 0);
            assert!(CALLBACKS.load(Ordering::Relaxed) >= 3);
            assert!(pin_collator(active).is_none());
            let supplementary = wide("A\u{1f63a}B");
            uiter_setString(left, supplementary.as_ptr(), -1);
            uiter_setUTF8(right, c"A\u{1f63a}B".as_ptr(), -1);
            assert_eq!(ucol_strcollIter(coll, left, right, &mut err), 0);
            assert_eq!(uiter_next32(left), -1);
            assert_eq!(uiter_next32(right), -1);
            let mut expected = [0u8; 32];
            let size = ucol_getSortKey(coll, source.as_ptr(), 3, expected.as_mut_ptr(), 32);
            assert!(size > 1);
            uiter_setString(left, source.as_ptr(), 3);
            let mut memory = [0u8; 12];
            let state = odd::<u32>(&mut memory);
            let mut key = Vec::new();
            for _ in 0..16 {
                let mut chunk = [0xaau8; 4];
                let written =
                    ucol_nextSortKeyPart(coll, left, state, chunk.as_mut_ptr(), 3, &mut err);
                assert!(err <= 0);
                assert!((0..=3).contains(&written));
                key.extend_from_slice(&chunk[..written as usize]);
                assert_eq!(chunk[3], 0xaa);
                if written < 3 {
                    assert_eq!(chunk[written as usize], 0);
                    break;
                }
            }
            assert_eq!(key, &expected[..size as usize - 1]);
            assert_eq!(state.read_unaligned(), 7);
            state.write_unaligned(u32::MAX);
            let mut out = [0xaau8; 4];
            assert_eq!(
                ucol_nextSortKeyPart(coll, left, state, out.as_mut_ptr(), 3, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(out, [0xaa; 4]);
            err = 0;
            let mut slots = left.read_unaligned();
            slots.callbacks[ITER_NEXT] = 0;
            left.write_unaligned(slots);
            assert_eq!(ucol_strcollIter(coll, left, right, &mut err), 0);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            err = 0;
            if !crate::has_guest_dispatcher() {
                slots.callbacks[ITER_NEXT] = out.as_ptr() as usize;
                left.write_unaligned(slots);
                assert_eq!(ucol_strcollIter(coll, left, right, &mut err), 0);
                assert_eq!(err, U_UNSUPPORTED_ERROR);
                err = 0;
            }
            let invalid = invalid_unit as *const () as usize;
            crate::register_native_va(invalid as u64, invalid);
            slots.callbacks[ITER_NEXT] = invalid;
            left.write_unaligned(slots);
            assert_eq!(ucol_strcollIter(coll, left, right, &mut err), 0);
            assert_eq!(err, U_INVALID_CHAR_FOUND);
            ucol_close(coll);
        }
    }

    #[test]
    fn image_cache_is_bounded_and_checks_exact_contents() {
        let mut cache = ImageCache::default();
        for i in 0..=IMAGE_CACHE_ENTRIES {
            let mut image = BinaryImage::new(40).unwrap();
            image.words[1] = i as u64;
            cache.remember(image);
        }
        assert_eq!(cache.images.len(), IMAGE_CACHE_ENTRIES);
        assert_eq!(cache.images.front().unwrap().words[1], 1);
        assert_eq!(cache.bytes, IMAGE_CACHE_ENTRIES * 40);
        let mut duplicate = BinaryImage::new(40).unwrap();
        duplicate.words[1] = 1;
        cache.remember(duplicate);
        assert_eq!(cache.images.front().unwrap().words[1], 2);
        assert_eq!(cache.bytes, IMAGE_CACHE_ENTRIES * 40);
        assert!(!valid_settings(0x1018));
        assert!(!valid_settings(0x0150));
        assert!(!valid_settings(0xe010));
        assert!(!valid_settings(0x2110));
        assert!(valid_settings(0x2010));
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn uncached_script_reordering_requires_the_exact_reconstructed_table() {
        unsafe {
            let mut err = 0;
            let base = ucol_open(c"root".as_ptr(), &mut err);
            let coll = ucol_clone(base, &mut err);
            let scripts = [14, 25];
            ucol_setStrength(coll, 1);
            ucol_setReorderCodes(coll, scripts.as_ptr(), 2, &mut err);
            assert!(err <= 0);
            // Bypass the process-local image cache to model a saved file.
            let save = icu_sym!("ucol_cloneBinary", SaveCollation).unwrap();
            let n = save(coll, null_mut(), 0, &mut err);
            assert!(n > 256);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            let mut source = BinaryImage::new(n as usize).unwrap();
            let bytes = source.words.as_mut_ptr().cast::<u8>();
            err = 0;
            assert_eq!(save(coll, bytes, n, &mut err), n);
            ucol_close(coll);
            let header = bytes.cast::<u16>().read_unaligned() as usize;
            assert_eq!(bytes.add(header).cast::<u32>().read_unaligned(), 8);
            let restored = ucol_openBinary(bytes, n, base, &mut err);
            assert!(!restored.is_null(), "{err}");
            let last = bytes.add(n as usize - 1);
            let saved = last.read();
            last.write(saved ^ 1);
            assert!(ucol_openBinary(bytes, n, base, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            err = 0;
            last.write(saved);
            bytes.add(header + 24).cast::<u32>().write_unaligned(28);
            assert!(ucol_openBinary(bytes, n, base, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            err = 0;
            source.words.fill(0);
            ucol_close(base);
            let mut order = [0; 2];
            assert_eq!(ucol_getStrength(restored), 1);
            assert_eq!(
                ucol_getReorderCodes(restored, order.as_mut_ptr(), 2, &mut err),
                2
            );
            assert_eq!(order, scripts);
            ucol_close(restored);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn collation_binary_pins_dependencies_and_refuses_unknown_tables() {
        unsafe {
            let mut err = 0;
            let base = ucol_open(c"root".as_ptr(), &mut err);
            let n = ucol_cloneBinary(base, null_mut(), 0, &mut err);
            assert!(n >= 32);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            let mut bytes = vec![0xaau8; n as usize + 4];
            let blob = odd::<u8>(&mut bytes);
            assert_eq!(ucol_cloneBinary(base, blob, n, &mut err), n);
            let options_only = ucol_openBinary(blob, -1, base, &mut err);
            assert!(!options_only.is_null(), "{err}");
            assert_eq!(ucol_getStrength(options_only), ucol_getStrength(base));
            ucol_close(options_only);
            let version = blob.add(21);
            let saved = version.read();
            version.write(saved ^ 1);
            assert!(ucol_openBinary(blob, n, base, &mut err).is_null());
            assert_eq!(err, 28); // U_COLLATOR_VERSION_MISMATCH
            version.write(saved);
            err = 0;
            let header = blob.cast::<u16>().read_unaligned() as usize;
            blob.add(header + 5).write(0xe0);
            assert!(ucol_openBinary(blob, n, base, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            err = 0;
            blob.cast::<u16>().write_unaligned(0xffff);
            assert!(ucol_openBinary(blob, n, base, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            err = 0;
            let coll = ucol_openRules(wide("&z < a").as_ptr(), -1, -1, 2, null_mut(), &mut err);
            let n = ucol_cloneBinary(coll, null_mut(), 0, &mut err);
            assert!(n > 36);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            let mut bytes = vec![0xaau8; n as usize + 4];
            let blob = odd::<u8>(&mut bytes);
            assert_eq!(ucol_cloneBinary(coll, blob, n, &mut err), n);
            assert_eq!(blob.add(n as usize).read(), 0xaa);
            ucol_close(coll);
            assert!(ucol_openBinary(blob, n - 1, base, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            err = 0;
            let tail = blob.add(n as usize - 1);
            let saved = tail.read();
            tail.write(saved ^ 1);
            assert!(ucol_openBinary(blob, n, base, &mut err).is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            err = 0;
            tail.write(saved);
            let restored = ucol_openBinary(blob, n, base, &mut err);
            assert!(!restored.is_null(), "{err}");
            let clone = ucol_clone(restored, &mut err);
            let safe = ucol_safeClone(restored, null_mut(), null_mut(), &mut err);
            bytes.fill(0);
            ucol_close(restored);
            ucol_close(base);
            for c in [clone, safe] {
                assert!(ucol_strcoll(c, wide("a").as_ptr(), -1, wide("z").as_ptr(), -1) > 0);
                ucol_close(c);
            }
        }
    }
}
