// Windows declarations checked against Wine 12.0-rc2 dlls/icu/icu.spec
// (Wine project authors, LGPL-2.1-or-later) and include/icu.h (Copyright
// © 2016-2025 Unicode, Inc., Unicode-3.0). Native ICU adapters for number,
// currency, list, plural and fixed-signature message formatting.
//
// UDate is a double and UBool is an int8_t, even when the .spec says long.
// The host's ICU release determines locale data, symbols and warnings.

use super::*;
use super::{
    locale::optional_locale as locale, optional_output as optional_out, required_name as ascii_z,
    with_status as checked,
};
use std::ptr::{null, null_mut};

type Handle = *mut c_void;
type View = *const c_void;
type Status = *mut i32;
type NativeClose = unsafe extern "C" fn(Handle);

macro_rules! native {
    ($name:literal, ($($t:ty),* $(,)?) $(-> $out:ty)?) => {
        icu_sym!($name, unsafe extern "C" fn($($t),*) $(-> $out)?)
            .ok_or(U_UNSUPPORTED_ERROR)?
    };
}

fn wide_ptr(units: &[u16]) -> *const u16 {
    static EMPTY: u16 = 0;
    if units.is_empty() {
        &EMPTY
    } else {
        units.as_ptr()
    }
}

unsafe fn pattern<T>(
    text: *const u16,
    length: i32,
    parse: *mut UParseError,
    apply: impl FnOnce(*const u16, i32, *mut UParseError) -> T,
) -> Result<T, i32> {
    let units = checked_wide_input(text, length)?;
    with_parse_error(parse, |p| apply(wide_ptr(&units), units.len() as i32, p))
}

pub(super) unsafe fn with_parse_error<T>(
    parse: *mut UParseError,
    apply: impl FnOnce(*mut UParseError) -> T,
) -> Result<T, i32> {
    optional_out(parse)?;
    // Depending on the API and parse outcome ICU may write only offset,
    // all fields, or nothing. Preserve untouched bytes without reading an
    // uninitialized guest UParseError as a typed Rust value.
    let mut local = std::mem::MaybeUninit::new(UParseError::default());
    let size = std::mem::size_of::<UParseError>();
    if !parse.is_null() {
        std::ptr::copy_nonoverlapping(parse.cast::<u8>(), local.as_mut_ptr().cast::<u8>(), size);
    }
    let result = apply(local.as_mut_ptr());
    if !parse.is_null() {
        std::ptr::copy_nonoverlapping(local.as_ptr().cast::<u8>(), parse.cast::<u8>(), size);
    }
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fields,
    Position,
    Formattable,
    NumberSystem,
    Plural,
    Number,
    NumberResult,
    Range,
    RangeResult,
    List,
    ListResult,
    Message,
}

impl Kind {
    fn close_fn(self) -> Option<NativeClose> {
        match self {
            Self::Fields => icu_sym!("ufieldpositer_close", NativeClose),
            Self::Position => icu_sym!("ucfpos_close", NativeClose),
            Self::Formattable => icu_sym!("ufmt_close", NativeClose),
            Self::NumberSystem => icu_sym!("unumsys_close", NativeClose),
            Self::Plural => icu_sym!("uplrules_close", NativeClose),
            Self::Number => icu_sym!("unumf_close", NativeClose),
            Self::NumberResult => icu_sym!("unumf_closeResult", NativeClose),
            Self::Range => icu_sym!("unumrf_close", NativeClose),
            Self::RangeResult => icu_sym!("unumrf_closeResult", NativeClose),
            Self::List => icu_sym!("ulistfmt_close", NativeClose),
            Self::ListResult => icu_sym!("ulistfmt_closeResult", NativeClose),
            Self::Message => icu_sym!("umsg_close", NativeClose),
        }
    }
}

#[derive(Default)]
struct Formats {
    owned: HashMap<usize, Kind>,
    messages: HashMap<usize, MessageState>,
    // Native UFormattedValue views may share the address of their owner.
    // They have no close operation and expire on owner mutation or close.
    values: HashMap<usize, usize>,
    // Native iteration contexts index private span arrays. Only resume a
    // cursor on the exact unchanged value that initialized it. A manually
    // populated cursor remains readable but requires reset before native use.
    cursors: HashMap<usize, Option<usize>>,
    // Array items borrow their root UFormattable and cannot be closed separately.
    items: HashMap<usize, usize>,
}

impl Formats {
    fn check(&self, ptr: View, kind: Kind) -> Result<(), i32> {
        let id = ptr as usize;
        require(
            self.owned.get(&id) == Some(&kind)
                || (kind == Kind::Formattable && self.items.contains_key(&id)),
        )
    }

    fn check_value(&self, ptr: View) -> Result<(), i32> {
        require(self.values.values().any(|&v| v == ptr as usize))
    }

    fn invalidate(&mut self, ptr: View) {
        if let Some(view) = self.values.remove(&(ptr as usize)) {
            for bound in self.cursors.values_mut() {
                if *bound == Some(view) {
                    *bound = None;
                }
            }
        }
        self.cursors.remove(&(ptr as usize));
        self.messages.remove(&(ptr as usize));
        self.items.retain(|_, root| *root != ptr as usize);
    }
}

// The native formatting routines here make no guest callbacks. Keep the
// registry guard across use of native objects to exclude concurrent close.
fn formats() -> std::sync::MutexGuard<'static, Formats> {
    static OBJECTS: OnceLock<Mutex<Formats>> = OnceLock::new();
    OBJECTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

unsafe fn open(
    kind: Kind,
    status: Status,
    make: impl FnOnce(&mut i32) -> Result<Handle, i32>,
) -> Handle {
    checked(status, null_mut(), |err| {
        let destroy = kind.close_fn().ok_or(U_UNSUPPORTED_ERROR)?;
        let obj = make(err)?;
        if u_failure(*err) {
            // ICU can allocate a formatter even for a malformed skeleton.
            if !obj.is_null() {
                destroy(obj);
            }
            return Ok(null_mut());
        }
        if obj.is_null() {
            return Err(U_MEMORY_ALLOCATION_ERROR);
        }
        formats().owned.insert(obj as usize, kind);
        Ok(obj)
    })
}

unsafe fn close(ptr: Handle, kind: Kind) {
    let mut registry = formats();
    if registry.owned.get(&(ptr as usize)) == Some(&kind) {
        registry.owned.remove(&(ptr as usize));
        registry.invalidate(ptr);
        if let Some(destroy) = kind.close_fn() {
            destroy(ptr);
        }
    }
}

unsafe fn with_object<T>(
    ptr: View,
    kind: Kind,
    status: Status,
    fallback: T,
    call: impl FnOnce(&mut Formats, &mut i32) -> Result<T, i32>,
) -> T {
    checked(status, fallback, |err| {
        let mut registry = formats();
        registry.check(ptr, kind)?;
        call(&mut registry, err)
    })
}

// The date-format adapters use these same native iterators and value views.
pub(super) fn with_field_iterator<T>(iter: Handle, call: impl FnOnce() -> T) -> Option<T> {
    if iter.is_null() {
        return Some(call());
    }
    let registry = formats();
    registry.check(iter, Kind::Fields).ok()?;
    Some(call())
}

pub(super) fn register_value(owner: View, value: View) {
    if !owner.is_null() && !value.is_null() {
        formats().values.insert(owner as usize, value as usize);
    }
}

pub(super) fn forget_value(owner: View) {
    formats().invalidate(owner);
}

pub unsafe extern "win64" fn ufieldpositer_open(status: Status) -> Handle {
    open(Kind::Fields, status, |err| {
        Ok(native!("ufieldpositer_open", (Status) -> Handle)(err))
    })
}

pub unsafe extern "win64" fn ufieldpositer_close(iter: Handle) {
    close(iter, Kind::Fields);
}

pub unsafe extern "win64" fn ufieldpositer_next(
    iter: Handle,
    begin: *mut i32,
    end: *mut i32,
) -> i32 {
    if iter.is_null() || optional_out(begin).is_err() || optional_out(end).is_err() {
        return -1;
    }
    let Some(next) = icu_sym!(
        "ufieldpositer_next",
        unsafe extern "C" fn(Handle, *mut i32, *mut i32) -> i32
    ) else {
        return -1;
    };
    with_field_iterator(iter, || {
        let (mut first, mut last) = (0, 0);
        let field = next(iter, &mut first, &mut last);
        if field >= 0 {
            if !begin.is_null() {
                begin.write_unaligned(first);
            }
            if !end.is_null() {
                end.write_unaligned(last);
            }
        }
        field
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn ucfpos_open(status: Status) -> Handle {
    open(Kind::Position, status, |err| {
        Ok(native!("ucfpos_open", (Status) -> Handle)(err))
    })
}

pub unsafe extern "win64" fn ucfpos_close(pos: Handle) {
    close(pos, Kind::Position);
}

pub unsafe extern "win64" fn ucfpos_reset(pos: Handle, status: Status) {
    with_object(pos, Kind::Position, status, (), |registry, err| {
        native!("ucfpos_reset", (Handle, Status))(pos, err);
        if !u_failure(*err) {
            registry.cursors.remove(&(pos as usize));
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ucfpos_constrainCategory(pos: Handle, category: i32, status: Status) {
    with_object(pos, Kind::Position, status, (), |_, err| {
        Ok(native!("ucfpos_constrainCategory", (Handle, i32, Status))(
            pos, category, err,
        ))
    })
}

pub unsafe extern "win64" fn ucfpos_constrainField(
    pos: Handle,
    category: i32,
    field: i32,
    status: Status,
) {
    with_object(pos, Kind::Position, status, (), |_, err| {
        Ok(native!("ucfpos_constrainField", (Handle, i32, i32, Status))(pos, category, field, err))
    })
}

pub unsafe extern "win64" fn ucfpos_getCategory(pos: View, status: Status) -> i32 {
    with_object(pos, Kind::Position, status, 0, |_, err| {
        Ok(native!("ucfpos_getCategory", (View, Status) -> i32)(
            pos, err,
        ))
    })
}

pub unsafe extern "win64" fn ucfpos_getField(pos: View, status: Status) -> i32 {
    with_object(pos, Kind::Position, status, 0, |_, err| {
        Ok(native!("ucfpos_getField", (View, Status) -> i32)(pos, err))
    })
}

pub unsafe extern "win64" fn ucfpos_matchesField(
    pos: View,
    category: i32,
    field: i32,
    status: Status,
) -> i8 {
    with_object(pos, Kind::Position, status, 0, |_, err| {
        Ok(
            native!("ucfpos_matchesField", (View, i32, i32, Status) -> i8)(
                pos, category, field, err,
            ),
        )
    })
}

pub unsafe extern "win64" fn ucfpos_getIndexes(
    pos: View,
    start: *mut i32,
    limit: *mut i32,
    status: Status,
) {
    with_object(pos, Kind::Position, status, (), |_, err| {
        optional_out(start)?;
        optional_out(limit)?;
        let (mut first, mut last) = (0, 0);
        native!("ucfpos_getIndexes", (View, *mut i32, *mut i32, Status))(
            pos, &mut first, &mut last, err,
        );
        if !u_failure(*err) {
            if !start.is_null() {
                start.write_unaligned(first);
            }
            if !limit.is_null() {
                limit.write_unaligned(last);
            }
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ucfpos_getInt64IterationContext(pos: View, status: Status) -> i64 {
    with_object(pos, Kind::Position, status, 0, |_, err| {
        Ok(native!("ucfpos_getInt64IterationContext", (View, Status) -> i64)(pos, err))
    })
}

pub unsafe extern "win64" fn ucfpos_setInt64IterationContext(
    pos: Handle,
    context: i64,
    status: Status,
) {
    with_object(pos, Kind::Position, status, (), |registry, err| {
        registry.cursors.insert(pos as usize, None);
        Ok(native!(
            "ucfpos_setInt64IterationContext",
            (Handle, i64, Status)
        )(pos, context, err))
    })
}

pub unsafe extern "win64" fn ucfpos_setState(
    pos: Handle,
    category: i32,
    field: i32,
    start: i32,
    limit: i32,
    status: Status,
) {
    with_object(pos, Kind::Position, status, (), |registry, err| {
        registry.cursors.insert(pos as usize, None);
        Ok(native!(
            "ucfpos_setState",
            (Handle, i32, i32, i32, i32, Status)
        )(pos, category, field, start, limit, err))
    })
}

unsafe fn borrowed_string<T>(
    len: *mut i32,
    err: &mut i32,
    get: impl FnOnce(*mut i32, Status) -> *const T,
) -> Result<*const T, i32> {
    optional_out(len)?;
    let mut n = 0;
    let ptr = get(&mut n, err);
    if !len.is_null() && !u_failure(*err) {
        len.write_unaligned(n);
    }
    Ok(ptr)
}

pub unsafe extern "win64" fn ufmtval_getString(
    value: View,
    length: *mut i32,
    status: Status,
) -> *const u16 {
    checked(status, null(), |err| {
        let registry = formats();
        registry.check_value(value)?;
        let get = native!("ufmtval_getString", (View, *mut i32, Status) -> *const u16);
        borrowed_string(length, err, |n, e| get(value, n, e))
    })
}

pub unsafe extern "win64" fn ufmtval_nextPosition(value: View, pos: Handle, status: Status) -> i8 {
    with_object(pos, Kind::Position, status, 0, |registry, err| {
        registry.check_value(value)?;
        let next = native!("ufmtval_nextPosition", (View, Handle, Status) -> i8);
        let bound = registry
            .cursors
            .entry(pos as usize)
            .or_insert(Some(value as usize));
        if *bound != Some(value as usize) {
            return Err(U_INVALID_STATE_ERROR);
        }
        Ok(next(value, pos, err))
    })
}

// Numbering systems and plural selection. Returned enumerations are owned by
// the caller and consumed by the same uenum_* APIs as the locale adapters.

pub unsafe extern "win64" fn unumsys_open(loc: *const c_char, status: Status) -> Handle {
    open(Kind::NumberSystem, status, |err| {
        Ok(native!("unumsys_open", (*const c_char, Status) -> Handle)(
            locale(loc)?,
            err,
        ))
    })
}

pub unsafe extern "win64" fn unumsys_openByName(name: *const c_char, status: Status) -> Handle {
    open(Kind::NumberSystem, status, |err| {
        Ok(native!("unumsys_openByName", (*const c_char, Status) -> Handle)(ascii_z(name)?, err))
    })
}

pub unsafe extern "win64" fn unumsys_openAvailableNames(status: Status) -> Handle {
    checked(status, null_mut(), |err| {
        let names = native!("unumsys_openAvailableNames", (Status) -> Handle)(err);
        Ok(register_enum(names, *err))
    })
}

pub unsafe extern "win64" fn unumsys_close(system: Handle) {
    close(system, Kind::NumberSystem);
}

pub unsafe extern "win64" fn unumsys_getName(system: View) -> *const c_char {
    let registry = formats();
    if registry.check(system, Kind::NumberSystem).is_err() {
        return null();
    }
    icu_sym!(
        "unumsys_getName",
        unsafe extern "C" fn(View) -> *const c_char
    )
    .map_or(null(), |get| get(system))
}

pub unsafe extern "win64" fn unumsys_getRadix(system: View) -> i32 {
    let registry = formats();
    if registry.check(system, Kind::NumberSystem).is_err() {
        return 0;
    }
    icu_sym!("unumsys_getRadix", unsafe extern "C" fn(View) -> i32).map_or(0, |get| get(system))
}

pub unsafe extern "win64" fn unumsys_isAlgorithmic(system: View) -> i8 {
    let registry = formats();
    if registry.check(system, Kind::NumberSystem).is_err() {
        return 0;
    }
    icu_sym!("unumsys_isAlgorithmic", unsafe extern "C" fn(View) -> i8).map_or(0, |get| get(system))
}

pub unsafe extern "win64" fn unumsys_getDescription(
    system: View,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    with_object(system, Kind::NumberSystem, status, -1, |_, err| {
        let get = native!("unumsys_getDescription", (View, *mut u16, i32, Status) -> i32);
        Ok(checked_wide_output(out, cap, &[], err, -1, |p, n, e| {
            get(system, p, n, e)
        }))
    })
}

pub unsafe extern "win64" fn uplrules_open(loc: *const c_char, status: Status) -> Handle {
    open(Kind::Plural, status, |err| {
        Ok(native!("uplrules_open", (*const c_char, Status) -> Handle)(
            locale(loc)?,
            err,
        ))
    })
}

pub unsafe extern "win64" fn uplrules_openForType(
    loc: *const c_char,
    kind: i32,
    status: Status,
) -> Handle {
    open(Kind::Plural, status, |err| {
        require(matches!(kind, 0 | 1))?;
        Ok(
            native!("uplrules_openForType", (*const c_char, i32, Status) -> Handle)(
                locale(loc)?,
                kind,
                err,
            ),
        )
    })
}

pub unsafe extern "win64" fn uplrules_close(rules: Handle) {
    close(rules, Kind::Plural);
}

pub unsafe extern "win64" fn uplrules_getKeywords(rules: View, status: Status) -> Handle {
    with_object(rules, Kind::Plural, status, null_mut(), |_, err| {
        let keys = native!("uplrules_getKeywords", (View, Status) -> Handle)(rules, err);
        Ok(register_enum(keys, *err))
    })
}

pub(super) unsafe extern "win64" fn uplrules_select(
    rules: View,
    number: f64,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    with_object(rules, Kind::Plural, status, 0, |_, err| {
        let select = native!("uplrules_select", (View, f64, *mut u16, i32, Status) -> i32);
        Ok(checked_wide_output(out, cap, &[], err, 0, |p, n, e| {
            select(rules, number, p, n, e)
        }))
    })
}
crate::win64_bridge!(fn uplrules_select(View, f64, *mut u16, i32, Status) -> i32);

pub unsafe extern "win64" fn uplrules_selectFormatted(
    rules: View,
    number: View,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    with_object(rules, Kind::Plural, status, 0, |registry, err| {
        registry.check(number, Kind::NumberResult)?;
        let select =
            native!("uplrules_selectFormatted", (View, View, *mut u16, i32, Status) -> i32);
        Ok(checked_wide_output(out, cap, &[], err, 0, |p, n, e| {
            select(rules, number, p, n, e)
        }))
    })
}

// Decimal strings stay in the ICU decimal arithmetic representation. In
// particular, do not parse them through f64 or lose long significands.
unsafe fn decimal_length(value: *const c_char, len: i32) -> Result<i32, i32> {
    require(!value.is_null())?;
    Ok(checked_text_len(value, len)? as i32)
}

unsafe fn result_view(
    result: View,
    kind: Kind,
    status: Status,
    get: Option<unsafe extern "C" fn(View, Status) -> View>,
) -> View {
    with_object(result, kind, status, null(), |registry, err| {
        let value = get.ok_or(U_UNSUPPORTED_ERROR)?(result, err);
        if !value.is_null() && !u_failure(*err) {
            registry.values.insert(result as usize, value as usize);
        }
        Ok(value)
    })
}

type DecimalOutput = unsafe extern "C" fn(View, *mut c_char, i32, Status) -> i32;

unsafe fn decimal_output(
    result: View,
    kind: Kind,
    dest: *mut c_char,
    cap: i32,
    status: Status,
    get: Option<DecimalOutput>,
) -> i32 {
    with_object(result, kind, status, 0, |_, err| {
        output(dest, cap)?;
        // c_char has alignment 1, including for an odd guest address.
        Ok(get.ok_or(U_UNSUPPORTED_ERROR)?(result, dest, cap, err))
    })
}

pub unsafe extern "win64" fn unumf_openForSkeletonAndLocale(
    skeleton: *const u16,
    length: i32,
    loc: *const c_char,
    status: Status,
) -> Handle {
    open(Kind::Number, status, |err| {
        let make = native!("unumf_openForSkeletonAndLocale", (*const u16, i32, *const c_char, Status) -> Handle);
        let loc = locale(loc)?;
        let owned = number_locale(loc)?;
        let loc = owned.as_ref().map_or(loc, |s| s.as_ptr());
        pattern(skeleton, length, null_mut(), |s, n, _| make(s, n, loc, err))
    })
}

pub unsafe extern "win64" fn unumf_openForSkeletonAndLocaleWithError(
    skeleton: *const u16,
    length: i32,
    loc: *const c_char,
    parse: *mut UParseError,
    status: Status,
) -> Handle {
    open(Kind::Number, status, |err| {
        let make = native!("unumf_openForSkeletonAndLocaleWithError",
            (*const u16, i32, *const c_char, *mut UParseError, Status) -> Handle);
        let loc = locale(loc)?;
        let owned = number_locale(loc)?;
        let loc = owned.as_ref().map_or(loc, |s| s.as_ptr());
        pattern(skeleton, length, parse, |s, n, p| make(s, n, loc, p, err))
    })
}

pub unsafe extern "win64" fn unumf_close(fmt: Handle) {
    close(fmt, Kind::Number);
}

pub unsafe extern "win64" fn unumf_openResult(status: Status) -> Handle {
    open(Kind::NumberResult, status, |err| {
        Ok(native!("unumf_openResult", (Status) -> Handle)(err))
    })
}

pub unsafe extern "win64" fn unumf_closeResult(result: Handle) {
    close(result, Kind::NumberResult);
}

pub unsafe extern "win64" fn unumf_formatInt(
    fmt: View,
    value: i64,
    result: Handle,
    status: Status,
) {
    with_object(fmt, Kind::Number, status, (), |registry, err| {
        registry.check(result, Kind::NumberResult)?;
        let format = native!("unumf_formatInt", (View, i64, Handle, Status));
        registry.invalidate(result);
        Ok(format(fmt, value, result, err))
    })
}

pub(super) unsafe extern "win64" fn unumf_formatDouble(
    fmt: View,
    value: f64,
    result: Handle,
    status: Status,
) {
    with_object(fmt, Kind::Number, status, (), |registry, err| {
        registry.check(result, Kind::NumberResult)?;
        let format = native!("unumf_formatDouble", (View, f64, Handle, Status));
        registry.invalidate(result);
        Ok(format(fmt, value, result, err))
    })
}
crate::win64_bridge!(fn unumf_formatDouble(View, f64, Handle, Status) -> ());

pub unsafe extern "win64" fn unumf_formatDecimal(
    fmt: View,
    value: *const c_char,
    length: i32,
    result: Handle,
    status: Status,
) {
    with_object(fmt, Kind::Number, status, (), |registry, err| {
        registry.check(result, Kind::NumberResult)?;
        let format = native!(
            "unumf_formatDecimal",
            (View, *const c_char, i32, Handle, Status)
        );
        let n = decimal_length(value, length)?;
        registry.invalidate(result);
        Ok(format(fmt, value, n, result, err))
    })
}

pub unsafe extern "win64" fn unumf_resultAsValue(result: View, status: Status) -> View {
    result_view(
        result,
        Kind::NumberResult,
        status,
        icu_sym!(
            "unumf_resultAsValue",
            unsafe extern "C" fn(View, Status) -> View
        ),
    )
}

pub unsafe extern "win64" fn unumf_resultToString(
    result: View,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    with_object(result, Kind::NumberResult, status, 0, |_, err| {
        let get = native!("unumf_resultToString", (View, *mut u16, i32, Status) -> i32);
        Ok(checked_wide_output(out, cap, &[], err, 0, |p, n, e| {
            get(result, p, n, e)
        }))
    })
}

pub unsafe extern "win64" fn unumf_resultToDecimalNumber(
    result: View,
    out: *mut c_char,
    cap: i32,
    status: Status,
) -> i32 {
    decimal_output(
        result,
        Kind::NumberResult,
        out,
        cap,
        status,
        icu_sym!("unumf_resultToDecimalNumber", DecimalOutput),
    )
}

pub unsafe extern "win64" fn unumf_resultNextFieldPosition(
    result: View,
    pos: *mut UFieldPosition,
    status: Status,
) -> i8 {
    with_object(result, Kind::NumberResult, status, 0, |_, err| {
        require(text_span(pos, 1, true))?;
        let mut local = pos.read_unaligned();
        require(local.end_index >= 0)?;
        if local.end_index > 0 {
            // An arbitrary guest offset must not overflow the native
            // string builder's start index plus the requested offset.
            let length = native!("unumf_resultToString", (View, *mut u16, i32, Status) -> i32);
            let mut preflight = 0;
            let n = length(result, null_mut(), 0, &mut preflight);
            if u_failure(preflight) && preflight != U_BUFFER_OVERFLOW_ERROR {
                return Err(preflight);
            }
            if local.end_index > n {
                return Ok(0);
            }
        }
        let next =
            native!("unumf_resultNextFieldPosition", (View, *mut UFieldPosition, Status) -> i8);
        let found = next(result, &mut local, err);
        // For a missing fraction, ICU reports the insertion position
        // after the integer even though the return value is false.
        if !u_failure(*err) {
            pos.write_unaligned(local);
        }
        Ok(found)
    })
}

pub unsafe extern "win64" fn unumf_resultGetAllFieldPositions(
    result: View,
    iter: Handle,
    status: Status,
) {
    with_object(result, Kind::NumberResult, status, (), |registry, err| {
        registry.check(iter, Kind::Fields)?;
        Ok(native!(
            "unumf_resultGetAllFieldPositions",
            (View, Handle, Status)
        )(result, iter, err))
    })
}

// Number ranges use their own result type and an independent identity result.
pub unsafe extern "win64" fn unumrf_openForSkeletonWithCollapseAndIdentityFallback(
    skeleton: *const u16,
    length: i32,
    collapse: i32,
    identity: i32,
    loc: *const c_char,
    parse: *mut UParseError,
    status: Status,
) -> Handle {
    open(Kind::Range, status, |err| {
        require((0..=3).contains(&collapse) && (0..=3).contains(&identity))?;
        let make = native!("unumrf_openForSkeletonWithCollapseAndIdentityFallback",
            (*const u16, i32, i32, i32, *const c_char, *mut UParseError, Status) -> Handle);
        let loc = locale(loc)?;
        let owned = number_locale(loc)?;
        let loc = owned.as_ref().map_or(loc, |s| s.as_ptr());
        pattern(skeleton, length, parse, |s, n, p| {
            make(s, n, collapse, identity, loc, p, err)
        })
    })
}

pub unsafe extern "win64" fn unumrf_close(fmt: Handle) {
    close(fmt, Kind::Range);
}

pub unsafe extern "win64" fn unumrf_openResult(status: Status) -> Handle {
    open(Kind::RangeResult, status, |err| {
        Ok(native!("unumrf_openResult", (Status) -> Handle)(err))
    })
}

pub unsafe extern "win64" fn unumrf_closeResult(result: Handle) {
    close(result, Kind::RangeResult);
}

pub unsafe extern "win64" fn unumrf_formatDecimalRange(
    fmt: View,
    first: *const c_char,
    first_len: i32,
    second: *const c_char,
    second_len: i32,
    result: Handle,
    status: Status,
) {
    with_object(fmt, Kind::Range, status, (), |registry, err| {
        registry.check(result, Kind::RangeResult)?;
        let format = native!(
            "unumrf_formatDecimalRange",
            (View, *const c_char, i32, *const c_char, i32, Handle, Status)
        );
        let n = decimal_length(first, first_len)?;
        let m = decimal_length(second, second_len)?;
        registry.invalidate(result);
        Ok(format(fmt, first, n, second, m, result, err))
    })
}

pub(super) unsafe extern "win64" fn unumrf_formatDoubleRange(
    fmt: View,
    first: f64,
    second: f64,
    result: Handle,
    status: Status,
) {
    with_object(fmt, Kind::Range, status, (), |registry, err| {
        registry.check(result, Kind::RangeResult)?;
        let format = native!("unumrf_formatDoubleRange", (View, f64, f64, Handle, Status));
        registry.invalidate(result);
        Ok(format(fmt, first, second, result, err))
    })
}
crate::win64_bridge!(fn unumrf_formatDoubleRange(View, f64, f64, Handle, Status) -> ());

pub unsafe extern "win64" fn unumrf_resultAsValue(result: View, status: Status) -> View {
    result_view(
        result,
        Kind::RangeResult,
        status,
        icu_sym!(
            "unumrf_resultAsValue",
            unsafe extern "C" fn(View, Status) -> View
        ),
    )
}

pub unsafe extern "win64" fn unumrf_resultGetFirstDecimalNumber(
    result: View,
    out: *mut c_char,
    cap: i32,
    status: Status,
) -> i32 {
    decimal_output(
        result,
        Kind::RangeResult,
        out,
        cap,
        status,
        icu_sym!("unumrf_resultGetFirstDecimalNumber", DecimalOutput),
    )
}

pub unsafe extern "win64" fn unumrf_resultGetSecondDecimalNumber(
    result: View,
    out: *mut c_char,
    cap: i32,
    status: Status,
) -> i32 {
    decimal_output(
        result,
        Kind::RangeResult,
        out,
        cap,
        status,
        icu_sym!("unumrf_resultGetSecondDecimalNumber", DecimalOutput),
    )
}

pub unsafe extern "win64" fn unumrf_resultGetIdentityResult(result: View, status: Status) -> i32 {
    // UNUM_IDENTITY_RESULT_COUNT is the error sentinel, distinct from equality.
    with_object(result, Kind::RangeResult, status, 3, |_, err| {
        Ok(native!("unumrf_resultGetIdentityResult", (View, Status) -> i32)(result, err))
    })
}

// ICU consumes all three levels (pointers, lengths and UTF-16 strings)
// synchronously. Each can start at an odd address in a packed guest record.
type ListStrings = *const *const u16;

unsafe fn with_list<T>(
    strings: ListStrings,
    lengths: *const i32,
    count: i32,
    call: impl FnOnce(ListStrings, *const i32) -> T,
) -> Result<T, i32> {
    require(count >= 0)?;
    let n = count as usize;
    require(text_span(strings, n, false) && (lengths.is_null() || text_span(lengths, n, false)))?;
    if n == 0 {
        return Ok(call(null(), null()));
    }
    let mut owned = Vec::new();
    let mut ptrs = Vec::new();
    let mut sizes = Vec::new();
    owned
        .try_reserve_exact(n)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    ptrs.try_reserve_exact(n)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    sizes
        .try_reserve_exact(n)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    let mut total = 0i32;
    for i in 0..n {
        let src = strings.add(i).read_unaligned();
        let len = if lengths.is_null() {
            -1
        } else {
            lengths.add(i).read_unaligned().max(-1)
        };
        let text = checked_wide_input(src, len)?;
        let size = text.len() as i32;
        total = total.checked_add(size).ok_or(U_INDEX_OUTOFBOUNDS_ERROR)?;
        ptrs.push(wide_ptr(&text));
        sizes.push(size);
        owned.push(text);
    }
    Ok(call(ptrs.as_ptr(), sizes.as_ptr()))
}

pub unsafe extern "win64" fn ulistfmt_open(loc: *const c_char, status: Status) -> Handle {
    open(Kind::List, status, |err| {
        Ok(native!("ulistfmt_open", (*const c_char, Status) -> Handle)(
            locale(loc)?,
            err,
        ))
    })
}

pub unsafe extern "win64" fn ulistfmt_openForType(
    loc: *const c_char,
    kind: i32,
    width: i32,
    status: Status,
) -> Handle {
    open(Kind::List, status, |err| {
        require((0..=2).contains(&kind) && (0..=2).contains(&width))?;
        let make = native!("ulistfmt_openForType", (*const c_char, i32, i32, Status) -> Handle);
        Ok(make(locale(loc)?, kind, width, err))
    })
}

pub unsafe extern "win64" fn ulistfmt_close(fmt: Handle) {
    close(fmt, Kind::List);
}

pub unsafe extern "win64" fn ulistfmt_openResult(status: Status) -> Handle {
    open(Kind::ListResult, status, |err| {
        Ok(native!("ulistfmt_openResult", (Status) -> Handle)(err))
    })
}

pub unsafe extern "win64" fn ulistfmt_closeResult(result: Handle) {
    close(result, Kind::ListResult);
}

pub unsafe extern "win64" fn ulistfmt_format(
    fmt: View,
    strings: ListStrings,
    lengths: *const i32,
    count: i32,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    with_object(fmt, Kind::List, status, -1, |_, err| {
        let format = native!("ulistfmt_format", (View, ListStrings, *const i32, i32, *mut u16, i32, Status) -> i32);
        with_list(strings, lengths, count, |s, lens| {
            checked_wide_output(out, cap, &[], err, -1, |p, n, e| {
                format(fmt, s, lens, count, p, n, e)
            })
        })
    })
}

pub unsafe extern "win64" fn ulistfmt_formatStringsToResult(
    fmt: View,
    strings: ListStrings,
    lengths: *const i32,
    count: i32,
    result: Handle,
    status: Status,
) {
    with_object(fmt, Kind::List, status, (), |registry, err| {
        registry.check(result, Kind::ListResult)?;
        let format = native!(
            "ulistfmt_formatStringsToResult",
            (View, ListStrings, *const i32, i32, Handle, Status)
        );
        with_list(strings, lengths, count, |s, lens| {
            registry.invalidate(result);
            format(fmt, s, lens, count, result, err)
        })
    })
}

pub unsafe extern "win64" fn ulistfmt_resultAsValue(result: View, status: Status) -> View {
    result_view(
        result,
        Kind::ListResult,
        status,
        icu_sym!(
            "ulistfmt_resultAsValue",
            unsafe extern "C" fn(View, Status) -> View
        ),
    )
}

// The explicit field formatters in a MessageFormat retain the locale and
// zone selected when the pattern was applied, even after umsg_setLocale.
// Keep that snapshot for the typed Win64 adapters in messages.rs.
#[derive(Clone)]
struct MessageState {
    zone: Option<Vec<u16>>,
    field_locale: CString,
    // Hide any currency keyword we injected from the guest's locale getter.
    original: Option<CString>,
}

pub(super) fn with_message<T>(
    fmt: View,
    call: impl FnOnce(Option<&[u16]>, *const c_char) -> T,
) -> Option<T> {
    let registry = formats();
    let state = registry.messages.get(&(fmt as usize))?;
    Some(call(state.zone.as_deref(), state.field_locale.as_ptr()))
}

pub unsafe extern "win64" fn umsg_open(
    text: *const u16,
    length: i32,
    loc: *const c_char,
    parse: *mut UParseError,
    status: Status,
) -> Handle {
    let mut state = None;
    let fmt = open(Kind::Message, status, |err| {
        require(!text.is_null())?;
        let make = native!("umsg_open", (*const u16, i32, *const c_char, *mut UParseError, Status) -> Handle);
        let get = native!("umsg_getLocale", (View) -> *const c_char);
        let loc = locale(loc)?;
        let names = currency_locale(loc)?;
        let loc = names.as_ref().map_or(loc, |v| v.effective.as_ptr());
        let fmt = pattern(text, length, parse, |s, n, p| make(s, n, loc, p, err))?;
        if !fmt.is_null() && !u_failure(*err) {
            let actual = get(fmt);
            if actual.is_null() {
                *err = U_INTERNAL_PROGRAM_ERROR;
            } else {
                state = Some(MessageState {
                    zone: dates::default_zone(),
                    field_locale: std::ffi::CStr::from_ptr(actual).to_owned(),
                    original: names.map(|l| l.original),
                });
            }
        }
        Ok(fmt)
    });
    if let Some(state) = state {
        formats().messages.insert(fmt as usize, state);
    }
    fmt
}

pub unsafe extern "win64" fn umsg_close(fmt: Handle) {
    close(fmt, Kind::Message);
}

pub unsafe extern "win64" fn umsg_clone(fmt: View, status: Status) -> Handle {
    let mut state = None;
    let cloned = open(Kind::Message, status, |err| {
        let registry = formats();
        let original = registry
            .messages
            .get(&(fmt as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        let result = native!("umsg_clone", (View, Status) -> Handle)(fmt, err);
        if !result.is_null() && !u_failure(*err) {
            state = Some(original.clone());
        }
        Ok(result)
    });
    if let Some(state) = state {
        formats().messages.insert(cloned as usize, state);
    }
    cloned
}

pub unsafe extern "win64" fn umsg_getLocale(fmt: View) -> *const c_char {
    if fmt.is_null() {
        return c"".as_ptr();
    }
    let registry = formats();
    let Some(state) = registry.messages.get(&(fmt as usize)) else {
        return null();
    };
    if let Some(original) = &state.original {
        return original.as_ptr();
    }
    icu_sym!(
        "umsg_getLocale",
        unsafe extern "C" fn(View) -> *const c_char
    )
    .map_or(null(), |get| get(fmt))
}

pub unsafe extern "win64" fn umsg_setLocale(fmt: Handle, loc: *const c_char) {
    let mut registry = formats();
    let Some(state) = registry.messages.get_mut(&(fmt as usize)) else {
        return;
    };
    let Ok(loc) = locale(loc) else {
        return;
    };
    let Ok(names) = currency_locale(loc) else {
        return;
    };
    if let Some(set) = icu_sym!(
        "umsg_setLocale",
        unsafe extern "C" fn(Handle, *const c_char)
    ) {
        set(fmt, names.as_ref().map_or(loc, |l| l.effective.as_ptr()));
        state.original = names.map(|l| l.original);
    }
}

pub unsafe extern "win64" fn umsg_applyPattern(
    fmt: Handle,
    text: *const u16,
    length: i32,
    parse: *mut UParseError,
    status: Status,
) {
    with_object(fmt, Kind::Message, status, (), |registry, err| {
        let apply = native!(
            "umsg_applyPattern",
            (Handle, *const u16, i32, *mut UParseError, Status)
        );
        let get = native!("umsg_getLocale", (View) -> *const c_char);
        let state = registry
            .messages
            .get_mut(&(fmt as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        // Reapplying the pattern rebuilds explicit currency fields. A guest
        // registration may have changed since open or the last setLocale.
        let current = get(fmt);
        if current.is_null() {
            return Err(U_INTERNAL_PROGRAM_ERROR);
        }
        let visible = state.original.as_ref().map_or(current, |s| s.as_ptr());
        let names = currency_locale(visible)?;
        let replacement = names
            .as_ref()
            .map(|names| &names.effective)
            .or(state.original.as_ref());
        let set = native!("umsg_setLocale", (Handle, *const c_char));
        pattern(text, length, parse, |s, n, p| {
            if let Some(loc) = replacement {
                set(fmt, loc.as_ptr());
            }
            apply(fmt, s, n, p, err)
        })?;
        state.original = names.map(|names| names.original);
        if !u_failure(*err) {
            let actual = get(fmt);
            if actual.is_null() {
                return Err(U_INTERNAL_PROGRAM_ERROR);
            }
            state.field_locale = std::ffi::CStr::from_ptr(actual).to_owned();
            state.zone = dates::default_zone();
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn umsg_toPattern(
    fmt: View,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    with_object(fmt, Kind::Message, status, -1, |_, err| {
        let get = native!("umsg_toPattern", (View, *mut u16, i32, Status) -> i32);
        Ok(checked_wide_output(out, cap, &[], err, -1, |p, n, e| {
            get(fmt, p, n, e)
        }))
    })
}

pub unsafe extern "win64" fn umsg_autoQuoteApostrophe(
    text: *const u16,
    length: i32,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    checked(status, -1, |err| {
        require(!text.is_null())?;
        output(out, cap)?;
        let units = checked_wide_input(text, length)?;
        let quote =
            native!("umsg_autoQuoteApostrophe", (*const u16, i32, *mut u16, i32, Status) -> i32);
        // Unlike UnicodeString::extract, this API writes a prefix on overflow.
        // Each input unit can contribute at most two units plus the final NUL.
        let size = (cap as usize).min(units.len() * 2 + 1);
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(size)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        buffer.resize(size, 0);
        let dest = if size == 0 {
            null_mut()
        } else {
            buffer.as_mut_ptr()
        };
        let n = quote(wide_ptr(&units), units.len() as i32, dest, size as i32, err);
        if n >= 0 && (!u_failure(*err) || *err == U_BUFFER_OVERFLOW_ERROR) {
            copy_host_u16_to_guest(out, cap, &buffer, n);
        }
        Ok(n)
    })
}

// ICU currency helpers require a terminated three-unit ISO 4217 code. Keep
// it aligned even when a caller points into the middle of a packed record.
pub(super) unsafe fn iso_code(src: *const u16) -> Result<[u16; 4], i32> {
    require(checked_terminated_len(src, 4)? == 3)?;
    Ok([
        src.read_unaligned(),
        src.add(1).read_unaligned(),
        src.add(2).read_unaligned(),
        0,
    ])
}

// Currency service behavior and CLDR date boundaries follow Wine 12.0-rc2
// libs/icucommon/{ucurr.cpp,loclikely.cpp,ureslocs.h}, © 2016 and later
// Unicode, Inc. and others, © 1997–2016 IBM and others, Unicode-DFS-2016
// (libs/icucommon/LICENSE). Apple exposes no currency registration API.
// Keep overrides guest-only and inject a currency keyword in new formatters.
struct CurrencyRegistration {
    key: usize,
    region: [u8; 4],
    code: [u16; 4],
}

fn currency_registry() -> std::sync::MutexGuard<'static, Vec<CurrencyRegistration>> {
    static REGISTRY: OnceLock<Mutex<Vec<CurrencyRegistration>>> = OnceLock::new();
    REGISTRY
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

unsafe fn locale_keyword(loc: *const c_char, key: &std::ffi::CStr) -> Result<([u8; 8], i32), i32> {
    let get = native!("uloc_getKeywordValue",
        (*const c_char, *const c_char, *mut c_char, i32, Status) -> i32);
    let mut buf = [0u8; 8];
    let mut err = 0;
    let n = get(loc, key.as_ptr(), buf.as_mut_ptr().cast(), 8, &mut err);
    // ICU ignores malformed overrides when resolving a region or currency.
    Ok((buf, if u_failure(err) { 0 } else { n }))
}

unsafe fn currency_region(loc: *const c_char) -> Result<[u8; 4], i32> {
    let (mut rg, n) = locale_keyword(loc, c"rg")?;
    if n == 6 && rg[2..6].eq_ignore_ascii_case(b"zzzz") {
        rg[..2].make_ascii_uppercase();
        return Ok([rg[0], rg[1], 0, 0]);
    }
    // Currency lookup does not infer a missing country from the language.
    let country = native!("uloc_getCountry", (*const c_char, *mut c_char, i32, Status) -> i32);
    let mut region = [0u8; 4];
    let mut err = 0;
    let len = country(loc, region.as_mut_ptr().cast(), 4, &mut err);
    if u_failure(err) {
        return Err(err);
    }
    require((0..4).contains(&len))?;
    Ok(region)
}

unsafe fn registered_currency(loc: *const c_char) -> Result<Option<[u16; 4]>, i32> {
    let entries = currency_registry();
    if entries.is_empty() || locale_keyword(loc, c"currency")?.1 == 3 {
        return Ok(None);
    }
    let region = currency_region(loc)?;
    Ok(entries
        .iter()
        .rev()
        .find(|r| r.region == region)
        .map(|r| r.code))
}

pub unsafe extern "win64" fn ucurr_register(
    currency: *const u16,
    loc: *const c_char,
    status: Status,
) -> View {
    checked(status, null(), |_| {
        let code = iso_code(currency)?;
        require(
            code[..3]
                .iter()
                .all(|&u| u <= 0x7f && (u as u8).is_ascii_alphabetic()),
        )?;
        let region = currency_region(locale(loc)?)?;
        let key = next_fallback_handle() as usize;
        let mut entries = currency_registry();
        entries
            .try_reserve(1)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        entries.push(CurrencyRegistration { key, region, code });
        Ok(key as View)
    })
}

pub unsafe extern "win64" fn ucurr_unregister(key: View, status: Status) -> i8 {
    checked(status, 0, |_| {
        let mut entries = currency_registry();
        if let Some(i) = entries.iter().position(|entry| entry.key == key as usize) {
            entries.remove(i);
            Ok(1)
        } else {
            Ok(0)
        }
    })
}

struct CurrencyLocale {
    original: CString,
    effective: CString,
}

// Normalize BCP 47 extensions before adding a keyword, so that an override
// does not silently discard an existing numbering system or calendar.
unsafe fn currency_locale(loc: *const c_char) -> Result<Option<CurrencyLocale>, i32> {
    let Some(code) = registered_currency(loc)? else {
        return Ok(None);
    };
    let name = native!("uloc_getName", (*const c_char, *mut c_char, i32, Status) -> i32);
    let mut err = 0;
    let n = name(loc, null_mut(), 0, &mut err);
    if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
        return Err(err);
    }
    let cap = n
        .checked_add(b"@currency=USD\0".len() as i32)
        .ok_or(U_INDEX_OUTOFBOUNDS_ERROR)?;
    require(n >= 0)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(cap as usize)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    bytes.resize(cap as usize, 0u8);
    err = 0;
    let len = name(loc, bytes.as_mut_ptr().cast(), cap, &mut err);
    if u_failure(err) {
        return Err(err);
    }
    require((0..cap).contains(&len))?;
    let original = CString::new(&bytes[..len as usize]).map_err(|_| U_INVALID_FORMAT_ERROR)?;
    let value = code.map(|unit| unit as u8);
    let set = native!("uloc_setKeywordValue",
        (*const c_char, *const c_char, *mut c_char, i32, Status) -> i32);
    let len = set(
        c"currency".as_ptr(),
        value.as_ptr().cast(),
        bytes.as_mut_ptr().cast(),
        cap,
        &mut err,
    );
    if u_failure(err) {
        return Err(err);
    }
    require((0..cap).contains(&len))?;
    bytes.truncate(len as usize);
    let effective = CString::new(bytes).map_err(|_| U_INVALID_FORMAT_ERROR)?;
    Ok(Some(CurrencyLocale {
        original,
        effective,
    }))
}

pub(super) unsafe fn registered_locale(loc: Option<CString>) -> Result<Option<CString>, i32> {
    let ptr = loc.as_ref().map_or(null(), |s| s.as_ptr());
    match currency_locale(ptr)? {
        Some(names) => Ok(Some(names.effective)),
        None => Ok(loc),
    }
}

unsafe fn number_locale(loc: *const c_char) -> Result<Option<CString>, i32> {
    Ok(currency_locale(loc)?.map(|names| names.effective))
}

// Some installed ICU versions assume that every CurrencyMap item has a
// "from" vector and that every three-key item has a "to" vector. Neither
// holds for all non-tender records. Read the same system bundle through
// checked resource accessors, treating absent dates as open bounds as in
// ucurr_createCurrencyList. No guest-provided package or path is opened.
struct CurrencyResource {
    ptr: Handle,
    close: NativeClose,
}

impl Drop for CurrencyResource {
    fn drop(&mut self) {
        unsafe { (self.close)(self.ptr) }
    }
}

impl CurrencyResource {
    fn owned(ptr: Handle, close: NativeClose, err: i32) -> Result<Self, i32> {
        if ptr.is_null() {
            return Err(if u_failure(err) {
                err
            } else {
                U_MISSING_RESOURCE_ERROR
            });
        }
        let resource = Self { ptr, close };
        if u_failure(err) {
            Err(err)
        } else {
            Ok(resource)
        }
    }

    unsafe fn open() -> Result<Self, i32> {
        let mut version = [0u8; 4];
        native!("u_getVersion", (*mut u8))(version.as_mut_ptr());
        let letter = if cfg!(target_endian = "little") {
            "l"
        } else {
            "b"
        };
        let name = CString::new(format!("icudt{}{letter}-curr", version[0]))
            .map_err(|_| U_INTERNAL_PROGRAM_ERROR)?;
        let close = icu_sym!("ures_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = native!("ures_openDirect", (*const c_char, *const c_char, Status) -> Handle);
        let mut err = 0;
        let ptr = open(name.as_ptr(), c"supplementalData".as_ptr(), &mut err);
        Self::owned(ptr, close, err)
    }

    unsafe fn child(&self, key: &std::ffi::CStr) -> Result<Self, i32> {
        let get = native!("ures_getByKey", (View, *const c_char, Handle, Status) -> Handle);
        let mut err = 0;
        let ptr = get(self.ptr, key.as_ptr(), null_mut(), &mut err);
        Self::owned(ptr, self.close, err)
    }

    unsafe fn at(&self, index: i32) -> Result<Self, i32> {
        let get = native!("ures_getByIndex", (View, i32, Handle, Status) -> Handle);
        let mut err = 0;
        let ptr = get(self.ptr, index, null_mut(), &mut err);
        Self::owned(ptr, self.close, err)
    }

    unsafe fn date(&self, key: &std::ffi::CStr) -> Result<Option<f64>, i32> {
        let data = match self.child(key) {
            Err(U_MISSING_RESOURCE_ERROR) => return Ok(None),
            other => other?,
        };
        let get = native!("ures_getIntVector", (View, *mut i32, Status) -> *const i32);
        let (mut err, mut len) = (0, 0);
        let words = get(data.ptr, &mut len, &mut err);
        if u_failure(err) {
            return Err(err);
        }
        if words.is_null() || len != 2 {
            return Err(U_INVALID_FORMAT_ERROR);
        }
        let high = words.read_unaligned() as i64;
        let low = words.add(1).read_unaligned() as u32 as i64;
        Ok(Some(((high << 32) | low) as f64))
    }

    unsafe fn code(&self) -> Result<[u16; 4], i32> {
        let get =
            native!("ures_getStringByKey", (View, *const c_char, *mut i32, Status) -> *const u16);
        let (mut err, mut len) = (0, 0);
        let p = get(self.ptr, c"id".as_ptr(), &mut len, &mut err);
        if u_failure(err) {
            return Err(err);
        }
        if p.is_null() || len != 3 {
            return Err(U_INVALID_FORMAT_ERROR);
        }
        Ok([
            p.read_unaligned(),
            p.add(1).read_unaligned(),
            p.add(2).read_unaligned(),
            0,
        ])
    }
}

// The date APIs use a one-based index in the active records, in CLDR order.
// A requested index of zero means count all records for the internal caller.
unsafe fn currency_at_date(
    loc: *const c_char,
    date: f64,
    requested: i32,
) -> Result<(i32, Option<[u16; 4]>), i32> {
    let region = currency_region(locale(loc)?)?;
    let region =
        std::ffi::CStr::from_bytes_until_nul(&region).map_err(|_| U_INVALID_FORMAT_ERROR)?;
    if region.is_empty() {
        return Err(U_MISSING_RESOURCE_ERROR);
    }
    let root = CurrencyResource::open()?;
    let countries = root.child(c"CurrencyMap")?;
    let records = countries.child(region)?;
    let len = native!("ures_getSize", (View) -> i32)(records.ptr);
    let kind = native!("ures_getType", (View) -> i32);
    let mut count = 0;
    for i in 0..len {
        let item = records.at(i)?;
        // CLDR can include empty arrays alongside the currency tables.
        if kind(item.ptr) != 2 {
            continue;
        }
        let from = item.date(c"from")?.unwrap_or(f64::MIN);
        let to = item.date(c"to")?;
        if from <= date && to.is_none_or(|limit| date < limit) {
            count += 1;
            if count == requested {
                return Ok((count, Some(item.code()?)));
            }
        }
    }
    Ok((count, None))
}

pub(super) unsafe extern "win64" fn ucurr_countCurrencies(
    loc: *const c_char,
    date: f64,
    status: Status,
) -> i32 {
    checked(status, 0, |_| Ok(currency_at_date(loc, date, 0)?.0))
}
crate::win64_bridge!(fn ucurr_countCurrencies(*const c_char, f64, Status) -> i32);

pub(super) unsafe extern "win64" fn ucurr_forLocaleAndDate(
    loc: *const c_char,
    date: f64,
    index: i32,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    checked(status, 0, |err| {
        output(out, cap)?;
        if index <= 0 {
            return Ok(0);
        }
        let (_, found) = currency_at_date(loc, date, index)?;
        let Some(code) = found else {
            return Ok(0);
        };
        // This particular API returns zero for insufficient space, including
        // capacity zero. It differs from ucurr_forLocale's preflight contract.
        if cap <= 3 {
            return Ok(0);
        }
        copy_host_u16_to_guest(out, cap, &code, 3);
        if *err == U_STRING_NOT_TERMINATED_WARNING {
            *err = U_ZERO_ERROR;
        }
        Ok(3)
    })
}
crate::win64_bridge!(fn ucurr_forLocaleAndDate(*const c_char, f64, i32, *mut u16, i32, Status) -> i32);

pub unsafe extern "win64" fn ucurr_forLocale(
    loc: *const c_char,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    checked(status, 0, |err| {
        output(out, cap)?;
        let loc = locale(loc)?;
        if let Some(code) = registered_currency(loc)? {
            if cap < 3 {
                *err = U_BUFFER_OVERFLOW_ERROR;
            } else if cap == 3 {
                *err = U_STRING_NOT_TERMINATED_WARNING;
            } else {
                copy_host_u16_to_guest(out, cap, &code, 3);
                if *err == U_STRING_NOT_TERMINATED_WARNING {
                    *err = U_ZERO_ERROR;
                }
            }
            return Ok(3);
        }
        let get = native!("ucurr_forLocale", (*const c_char, *mut u16, i32, Status) -> i32);
        let mut buf = [0u16; 4];
        let n = get(loc, buf.as_mut_ptr(), cap.min(4), err);
        // ICU leaves the buffer alone even for capacity 3 (no terminator).
        if !u_failure(*err) && n > 0 && n < cap {
            copy_host_u16_to_guest(out, cap, &buf, n);
        }
        Ok(n)
    })
}

pub unsafe extern "win64" fn ucurr_getNumericCode(currency: *const u16) -> i32 {
    let Ok(code) = iso_code(currency) else {
        return 0;
    };
    icu_sym!(
        "ucurr_getNumericCode",
        unsafe extern "C" fn(*const u16) -> i32
    )
    .map_or(0, |get| get(code.as_ptr()))
}

pub unsafe extern "win64" fn ucurr_getDefaultFractionDigits(
    currency: *const u16,
    status: Status,
) -> i32 {
    checked(status, 0, |err| {
        let get = native!("ucurr_getDefaultFractionDigits", (*const u16, Status) -> i32);
        Ok(get(iso_code(currency)?.as_ptr(), err))
    })
}

pub unsafe extern "win64" fn ucurr_getDefaultFractionDigitsForUsage(
    currency: *const u16,
    usage: i32,
    status: Status,
) -> i32 {
    checked(status, 0, |err| {
        if !matches!(usage, 0 | 1) {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let get =
            native!("ucurr_getDefaultFractionDigitsForUsage", (*const u16, i32, Status) -> i32);
        Ok(get(iso_code(currency)?.as_ptr(), usage, err))
    })
}

pub(super) unsafe extern "win64" fn ucurr_getRoundingIncrement(
    currency: *const u16,
    status: Status,
) -> f64 {
    checked(status, 0.0, |err| {
        let get = native!("ucurr_getRoundingIncrement", (*const u16, Status) -> f64);
        Ok(get(iso_code(currency)?.as_ptr(), err))
    })
}
crate::win64_bridge!(fn ucurr_getRoundingIncrement(*const u16, Status) -> f64);

pub(super) unsafe extern "win64" fn ucurr_getRoundingIncrementForUsage(
    currency: *const u16,
    usage: i32,
    status: Status,
) -> f64 {
    checked(status, 0.0, |err| {
        if !matches!(usage, 0 | 1) {
            return Err(U_UNSUPPORTED_ERROR);
        }
        let get = native!("ucurr_getRoundingIncrementForUsage", (*const u16, i32, Status) -> f64);
        Ok(get(iso_code(currency)?.as_ptr(), usage, err))
    })
}
crate::win64_bridge!(fn ucurr_getRoundingIncrementForUsage(*const u16, i32, Status) -> f64);

pub(super) unsafe extern "win64" fn ucurr_isAvailable(
    currency: *const u16,
    from: f64,
    to: f64,
    status: Status,
) -> i8 {
    checked(status, 0, |err| {
        let get = native!("ucurr_isAvailable", (*const u16, f64, f64, Status) -> i8);
        Ok(get(iso_code(currency)?.as_ptr(), from, to, err))
    })
}
crate::win64_bridge!(fn ucurr_isAvailable(*const u16, f64, f64, Status) -> i8);

unsafe fn currency_name(
    src: *const u16,
    choice: *mut i8,
    len: *mut i32,
    err: &mut i32,
    get: impl FnOnce(*const u16, *mut i8, *mut i32, Status) -> *const u16,
) -> Result<*const u16, i32> {
    optional_out(choice)?;
    let code = iso_code(src)?;
    let mut is_choice = 0;
    let ptr = borrowed_string(len, err, |n, e| get(code.as_ptr(), &mut is_choice, n, e))?;
    if !choice.is_null() && !u_failure(*err) {
        choice.write_unaligned(is_choice);
    }
    // With no resource for the code, ICU returns the original input pointer.
    // Preserve that alias instead of returning a pointer to local storage.
    Ok(if ptr == code.as_ptr() { src } else { ptr })
}

pub unsafe extern "win64" fn ucurr_getName(
    currency: *const u16,
    loc: *const c_char,
    style: i32,
    choice: *mut i8,
    length: *mut i32,
    status: Status,
) -> *const u16 {
    checked(status, null(), |err| {
        let loc = locale(loc)?;
        let get = native!("ucurr_getName", (*const u16, *const c_char, i32, *mut i8, *mut i32, Status) -> *const u16);
        currency_name(currency, choice, length, err, |s, c, n, e| {
            get(s, loc, style, c, n, e)
        })
    })
}

pub unsafe extern "win64" fn ucurr_getPluralName(
    currency: *const u16,
    loc: *const c_char,
    choice: *mut i8,
    plural_count: *const c_char,
    length: *mut i32,
    status: Status,
) -> *const u16 {
    checked(status, null(), |err| {
        let loc = locale(loc)?;
        let plural = ascii_z(plural_count)?;
        let get = native!("ucurr_getPluralName",
            (*const u16, *const c_char, *mut i8, *const c_char, *mut i32, Status) -> *const u16);
        currency_name(currency, choice, length, err, |s, c, n, e| {
            get(s, loc, c, plural, n, e)
        })
    })
}

pub unsafe extern "win64" fn ucurr_openISOCurrencies(types: u32, status: Status) -> Handle {
    checked(status, null_mut(), |err| {
        let en = native!("ucurr_openISOCurrencies", (u32, Status) -> Handle)(types, err);
        Ok(register_enum(en, *err))
    })
}

pub unsafe extern "win64" fn ucurr_getKeywordValuesForLocale(
    key: *const c_char,
    loc: *const c_char,
    common: i8,
    status: Status,
) -> Handle {
    checked(status, null_mut(), |err| {
        let get = native!("ucurr_getKeywordValuesForLocale", (*const c_char, *const c_char, i8, Status) -> Handle);
        let en = get(ascii_z(key)?, locale(loc)?, common, err);
        Ok(register_enum(en, *err))
    })
}

// A UFormattable represented by a numeric parse can retain exact decimal
// digits beyond the precision of either its double or int64 representation.
pub unsafe extern "win64" fn ufmt_open(status: Status) -> Handle {
    open(Kind::Formattable, status, |err| {
        Ok(native!("ufmt_open", (Status) -> Handle)(err))
    })
}

pub unsafe extern "win64" fn ufmt_close(value: Handle) {
    close(value, Kind::Formattable);
}

pub unsafe extern "win64" fn ufmt_isNumeric(value: View) -> i8 {
    let registry = formats();
    if registry.check(value, Kind::Formattable).is_err() {
        return 0;
    }
    icu_sym!("ufmt_isNumeric", unsafe extern "C" fn(View) -> i8).map_or(0, |get| get(value))
}

pub unsafe extern "win64" fn ufmt_getType(value: View, status: Status) -> i32 {
    // UFMT_COUNT is returned for an incoming failure.
    with_object(value, Kind::Formattable, status, 7, |_, err| {
        Ok(native!("ufmt_getType", (View, Status) -> i32)(value, err))
    })
}

pub unsafe extern "win64" fn ufmt_getLong(value: Handle, status: Status) -> i32 {
    with_object(value, Kind::Formattable, status, 0, |_, err| {
        Ok(native!("ufmt_getLong", (Handle, Status) -> i32)(value, err))
    })
}

pub unsafe extern "win64" fn ufmt_getInt64(value: Handle, status: Status) -> i64 {
    with_object(value, Kind::Formattable, status, 0, |_, err| {
        Ok(native!("ufmt_getInt64", (Handle, Status) -> i64)(
            value, err,
        ))
    })
}

pub(super) unsafe extern "win64" fn ufmt_getDouble(value: Handle, status: Status) -> f64 {
    with_object(value, Kind::Formattable, status, 0.0, |_, err| {
        Ok(native!("ufmt_getDouble", (Handle, Status) -> f64)(
            value, err,
        ))
    })
}
crate::win64_bridge!(fn ufmt_getDouble(Handle, Status) -> f64);

pub(super) unsafe extern "win64" fn ufmt_getDate(value: View, status: Status) -> f64 {
    with_object(value, Kind::Formattable, status, 0.0, |_, err| {
        Ok(native!("ufmt_getDate", (View, Status) -> f64)(value, err))
    })
}
crate::win64_bridge!(fn ufmt_getDate(View, Status) -> f64);

pub unsafe extern "win64" fn ufmt_getDecNumChars(
    value: Handle,
    length: *mut i32,
    status: Status,
) -> *const c_char {
    with_object(value, Kind::Formattable, status, c"".as_ptr(), |_, err| {
        let get = native!("ufmt_getDecNumChars", (Handle, *mut i32, Status) -> *const c_char);
        borrowed_string(length, err, |n, e| get(value, n, e))
    })
}

pub unsafe extern "win64" fn ufmt_getUChars(
    value: Handle,
    length: *mut i32,
    status: Status,
) -> *const u16 {
    with_object(value, Kind::Formattable, status, null(), |_, err| {
        let get = native!("ufmt_getUChars", (Handle, *mut i32, Status) -> *const u16);
        borrowed_string(length, err, |n, e| get(value, n, e))
    })
}

pub unsafe extern "win64" fn ufmt_getObject(value: View, status: Status) -> View {
    with_object(value, Kind::Formattable, status, null(), |_, err| {
        Ok(native!("ufmt_getObject", (View, Status) -> View)(
            value, err,
        ))
    })
}

pub unsafe extern "win64" fn ufmt_getArrayLength(value: View, status: Status) -> i32 {
    with_object(value, Kind::Formattable, status, 0, |_, err| {
        Ok(native!("ufmt_getArrayLength", (View, Status) -> i32)(
            value, err,
        ))
    })
}

pub unsafe extern "win64" fn ufmt_getArrayItemByIndex(
    value: Handle,
    index: i32,
    status: Status,
) -> Handle {
    with_object(
        value,
        Kind::Formattable,
        status,
        null_mut(),
        |registry, err| {
            let len = native!("ufmt_getArrayLength", (View, Status) -> i32)(value, err);
            if u_failure(*err) {
                return Ok(null_mut());
            }
            if !(0..len).contains(&index) {
                return Err(U_INDEX_OUTOFBOUNDS_ERROR);
            }
            let item = native!("ufmt_getArrayItemByIndex", (Handle, i32, Status) -> Handle)(
                value, index, err,
            );
            if !item.is_null() && !u_failure(*err) {
                let owner = value as usize;
                let root = *registry.items.get(&owner).unwrap_or(&owner);
                registry.items.insert(item as usize, root);
            }
            Ok(item)
        },
    )
}

// Additional operations on the ordinary number formats managed by icu.rs.
pub unsafe extern "win64" fn unum_countAvailable() -> i32 {
    icu_sym!("unum_countAvailable", unsafe extern "C" fn() -> i32).map_or(0, |count| count())
}

pub unsafe extern "win64" fn unum_getAvailable(index: i32) -> *const c_char {
    if !(0..unum_countAvailable()).contains(&index) {
        return null();
    }
    icu_sym!(
        "unum_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(null(), |get| get(index))
}

pub unsafe extern "win64" fn unum_getLocaleByType(
    fmt: View,
    kind: i32,
    status: Status,
) -> *const c_char {
    checked(status, null(), |err| {
        require(valid_number(fmt) && matches!(kind, 0 | 1))?;
        Ok(native!("unum_getLocaleByType", (View, i32, Status) -> *const c_char)(fmt, kind, err))
    })
}

pub unsafe extern "win64" fn unum_getContext(fmt: View, kind: i32, status: Status) -> i32 {
    checked(status, 0, |err| {
        require(valid_number(fmt) && (0..=3).contains(&kind))?;
        Ok(native!("unum_getContext", (View, i32, Status) -> i32)(
            fmt, kind, err,
        ))
    })
}

pub unsafe extern "win64" fn unum_setContext(fmt: Handle, context: i32, status: Status) {
    checked(status, (), |err| {
        require(owned_number(fmt))?;
        Ok(native!("unum_setContext", (Handle, i32, Status))(
            fmt, context, err,
        ))
    })
}

pub unsafe extern "win64" fn unum_getTextAttribute(
    fmt: View,
    tag: i32,
    out: *mut u16,
    cap: i32,
    status: Status,
) -> i32 {
    checked(status, -1, |err| {
        require(valid_number(fmt))?;
        let get = native!("unum_getTextAttribute", (View, i32, *mut u16, i32, Status) -> i32);
        dates::output(out, cap, |p| get(fmt, tag, p, cap, err))
    })
}

pub unsafe extern "win64" fn unum_setTextAttribute(
    fmt: Handle,
    tag: i32,
    value: *const u16,
    length: i32,
    status: Status,
) {
    checked(status, (), |err| {
        require(owned_number(fmt))?;
        let mut units = checked_wide_input(value, length)?;
        let n = units.len() as i32;
        units
            .try_reserve(1)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        units.push(0);
        let set = native!(
            "unum_setTextAttribute",
            (Handle, i32, *const u16, i32, Status)
        );
        Ok(set(fmt, tag, units.as_ptr(), n, err))
    })
}

pub unsafe extern "win64" fn unum_applyPattern(
    fmt: Handle,
    localized: i8,
    text: *const u16,
    length: i32,
    parse: *mut UParseError,
    status: Status,
) {
    let mut local_status = 0;
    let status = if status.is_null() {
        &mut local_status
    } else {
        status
    };
    checked(status, (), |err| {
        require(owned_number(fmt))?;
        let apply = native!(
            "unum_applyPattern",
            (Handle, i8, *const u16, i32, *mut UParseError, Status)
        );
        pattern(text, length, parse, |s, n, p| {
            apply(fmt, localized, s, n, p, err)
        })
    })
}

// Rule-based number formats can emit an ordinal suffix before they
// prepend the integer. On overflow preserve the exact native partial
// writes, including any untouched bytes in the caller's buffer.
unsafe fn format_with_position(
    pos: *mut UFieldPosition,
    out: *mut u16,
    cap: i32,
    format: impl FnOnce(*mut u16, *mut UFieldPosition) -> i32,
) -> Result<i32, i32> {
    optional_out(pos)?;
    dates::output(out, cap, |p| dates::field_position(pos, |f| format(p, f)))
}

pub unsafe extern "win64" fn unum_formatDecimal(
    fmt: View,
    number: *const c_char,
    length: i32,
    out: *mut u16,
    cap: i32,
    pos: *mut UFieldPosition,
    status: Status,
) -> i32 {
    checked(status, -1, |err| {
        require(valid_number(fmt))?;
        // The legacy API treats any negative length as strlen(number).
        let len = decimal_length(number, length.max(-1))?;
        let format = native!("unum_formatDecimal",
            (View, *const c_char, i32, *mut u16, i32, *mut UFieldPosition, Status) -> i32);
        format_with_position(pos, out, cap, |p, f| {
            format(fmt, number, len, p, cap, f, err)
        })
    })
}

pub unsafe extern "win64" fn unum_formatUFormattable(
    fmt: View,
    value: View,
    out: *mut u16,
    cap: i32,
    pos: *mut UFieldPosition,
    status: Status,
) -> i32 {
    with_object(value, Kind::Formattable, status, 0, |_, err| {
        require(valid_number(fmt))?;
        let format = native!("unum_formatUFormattable",
            (View, View, *mut u16, i32, *mut UFieldPosition, Status) -> i32);
        format_with_position(pos, out, cap, |p, f| format(fmt, value, p, cap, f, err))
    })
}

pub(super) unsafe extern "win64" fn unum_formatDoubleForFields(
    fmt: View,
    number: f64,
    out: *mut u16,
    cap: i32,
    iter: Handle,
    status: Status,
) -> i32 {
    checked(status, -1, |err| {
        require(valid_number(fmt))?;
        let format = native!("unum_formatDoubleForFields", (View, f64, *mut u16, i32, Handle, Status) -> i32);
        with_field_iterator(iter, || {
            dates::output(out, cap, |p| format(fmt, number, p, cap, iter, err))
        })
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?
    })
}
crate::win64_bridge!(fn unum_formatDoubleForFields(View, f64, *mut u16, i32, Handle, Status) -> i32);

pub(super) unsafe fn parse_number<T>(
    text: *const u16,
    length: i32,
    pos: *mut i32,
    parse: impl FnOnce(*const u16, i32, *mut i32) -> T,
) -> Result<T, i32> {
    optional_out(pos)?;
    let units = checked_wide_input(text, length)?;
    let n = units.len() as i32;
    let mut offset = if pos.is_null() {
        0
    } else {
        pos.read_unaligned()
    };
    require((0..=n).contains(&offset))?;
    let value = parse(
        wide_ptr(&units),
        n,
        if pos.is_null() {
            null_mut()
        } else {
            &mut offset
        },
    );
    if !pos.is_null() {
        pos.write_unaligned(offset);
    }
    Ok(value)
}

pub unsafe extern "win64" fn unum_parseDecimal(
    fmt: View,
    text: *const u16,
    length: i32,
    pos: *mut i32,
    out: *mut c_char,
    cap: i32,
    status: Status,
) -> i32 {
    checked(status, -1, |err| {
        require(valid_number(fmt))?;
        output(out, cap)?;
        let parse = native!("unum_parseDecimal",
            (View, *const u16, i32, *mut i32, *mut c_char, i32, Status) -> i32);
        parse_number(text, length, pos, |s, n, p| {
            parse(fmt, s, n, p, out, cap, err)
        })
    })
}

pub unsafe extern "win64" fn unum_parseToUFormattable(
    fmt: View,
    result: Handle,
    text: *const u16,
    length: i32,
    pos: *mut i32,
    status: Status,
) -> Handle {
    // The caller's object remains theirs on a failed parse or sticky status.
    checked(status, result, |err| {
        require(valid_number(fmt))?;
        let parse = native!("unum_parseToUFormattable",
            (View, Handle, *const u16, i32, *mut i32, Status) -> Handle);
        let mut registry = formats();
        if !result.is_null() {
            registry.check(result, Kind::Formattable)?;
        }
        let destroy = Kind::Formattable.close_fn().ok_or(U_UNSUPPORTED_ERROR)?;
        let value = parse_number(text, length, pos, |s, n, p| {
            parse(fmt, result, s, n, p, err)
        })?;
        if result.is_null() && !value.is_null() {
            if u_failure(*err) {
                destroy(value);
                return Ok(null_mut());
            }
            registry.owned.insert(value as usize, Kind::Formattable);
        } else if !result.is_null() && !u_failure(*err) {
            registry.invalidate(result);
        }
        Ok(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[repr(align(8))]
    struct Odd([u8; 257]);

    impl Odd {
        fn new() -> Self {
            Self([0xa5; 257])
        }

        fn ptr<T>(&mut self) -> *mut T {
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }

        unsafe fn wide(&mut self, s: &str) -> *const u16 {
            let p = self.ptr::<u16>();
            for (i, u) in s.encode_utf16().chain([0]).enumerate() {
                assert!(i < 128);
                p.add(i).write_unaligned(u);
            }
            p
        }
    }

    unsafe fn units(p: *const u16, n: i32) -> String {
        assert!(!p.is_null() && (0..=128).contains(&n));
        let text: Vec<_> = (0..n as usize).map(|i| p.add(i).read_unaligned()).collect();
        String::from_utf16(&text).unwrap()
    }

    unsafe fn bytes(p: *const c_char) -> Vec<u8> {
        assert!(!p.is_null());
        CStr::from_ptr(p).to_bytes().to_vec()
    }

    #[test]
    fn constraints_round_trip_and_reject_wrong_or_closed_handles() {
        unsafe {
            let (mut status, mut indices) = (Odd::new(), Odd::new());
            let e = status.ptr::<i32>();
            e.write_unaligned(U_USING_FALLBACK_WARNING);
            let pos = ucfpos_open(e);
            assert!(!pos.is_null());
            ucfpos_constrainCategory(pos, 2, e);
            assert_eq!(ucfpos_matchesField(pos, 2, 1, e), 1);
            assert_eq!(ucfpos_matchesField(pos, 1, 1, e), 0);
            ucfpos_constrainField(pos, 2, 1, e);
            assert_eq!(ucfpos_matchesField(pos, 2, 0, e), 0);
            ucfpos_setState(pos, 2, 1, 7, 12, e);
            assert_eq!(
                (ucfpos_getCategory(pos, e), ucfpos_getField(pos, e)),
                (2, 1)
            );
            let start = indices.ptr::<i32>();
            ucfpos_getIndexes(pos, start, start.add(1), e);
            assert_eq!(
                (start.read_unaligned(), start.add(1).read_unaligned()),
                (7, 12)
            );
            let context = 0x1234_5678_abcd_1234;
            ucfpos_setInt64IterationContext(pos, context, e);
            assert_eq!(ucfpos_getInt64IterationContext(pos, e), context);
            ucfpos_reset(pos, e);
            assert_eq!(ucfpos_getInt64IterationContext(pos, e), 0);
            assert_eq!(e.read_unaligned(), U_USING_FALLBACK_WARNING);
            ufieldpositer_close(pos);
            assert_eq!(ufieldpositer_next(pos, null_mut(), null_mut()), -1);
            assert_eq!(ucfpos_matchesField(pos, 1, 0, e), 1);
            ucfpos_close(pos);
            ucfpos_close(pos);
            ucfpos_getCategory(pos, e);
            assert_eq!(e.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            e.write_unaligned(U_PARSE_ERROR);
            assert!(ucfpos_open(e).is_null());
            assert_eq!(e.read_unaligned(), U_PARSE_ERROR);
            assert!(ucfpos_open(null_mut()).is_null());
            assert_eq!(status.0[0], 0xa5);
            assert_eq!(status.0[5], 0xa5);
        }
    }

    #[test]
    fn number_result_preserves_precision_fields_and_view_lifetime() {
        unsafe {
            let mut e = 0;
            let (mut skeleton, mut parse) = (Odd::new(), Odd::new());
            let pe = parse.ptr::<UParseError>();
            let fmt = unumf_openForSkeletonAndLocaleWithError(
                skeleton.wide(".00 group-off"),
                -1,
                c"en_US".as_ptr(),
                pe,
                &mut e,
            );
            assert!(!fmt.is_null(), "status {e}");
            assert_eq!(pe.read_unaligned().offset, -1);
            let result = unumf_openResult(&mut e);
            assert!(!result.is_null());
            unumf_formatInt(fmt, 9_007_199_254_740_993, result, &mut e);
            let len = unumf_resultToString(result, null_mut(), 0, &mut e);
            assert_eq!((len, e), (19, U_BUFFER_OVERFLOW_ERROR));
            let mut buffer = Odd::new();
            let out = buffer.ptr::<u16>();
            e = 0;
            assert_eq!(unumf_resultToString(result, out, len, &mut e), len);
            assert_eq!(e, U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(units(out, len), "9007199254740993.00");
            assert_eq!(out.add(len as usize).read_unaligned(), 0xa5a5);
            e = 0;
            unumf_formatDecimal(fmt, c"987.125".as_ptr(), -1, result, &mut e);
            let mut decimal = [0i8; 32];
            let n = unumf_resultToDecimalNumber(result, decimal.as_mut_ptr(), 32, &mut e);
            assert_eq!(n, 6);
            assert_eq!(bytes(decimal.as_ptr()), b"987.12");
            let view = unumf_resultAsValue(result, &mut e);
            let mut n = 0;
            let s = ufmtval_getString(view, &mut n, &mut e);
            assert_eq!(units(s, n), "987.12");
            let cpos = ucfpos_open(&mut e);
            ucfpos_constrainField(cpos, 2, 1, &mut e);
            assert_eq!(ufmtval_nextPosition(view, cpos, &mut e), 1);
            let (mut begin, mut end) = (0, 0);
            ucfpos_getIndexes(cpos, &mut begin, &mut end, &mut e);
            assert_eq!((begin, end), (4, 6));
            assert_eq!(ufmtval_nextPosition(view, cpos, &mut e), 0);
            ucfpos_close(cpos);
            let mut field = Odd::new();
            let pos = field.ptr::<UFieldPosition>();
            pos.write_unaligned(UFieldPosition {
                field: 1,
                ..Default::default()
            });
            assert_eq!(unumf_resultNextFieldPosition(result, pos, &mut e), 1);
            let local = pos.read_unaligned();
            assert_eq!((local.begin_index, local.end_index), (4, 6));
            let iter = ufieldpositer_open(&mut e);
            unumf_resultGetAllFieldPositions(result, iter, &mut e);
            assert!(ufieldpositer_next(iter, null_mut(), null_mut()) >= 0);
            ufieldpositer_close(iter);
            unumf_formatDouble(fmt, 2.25, result, &mut e);
            assert!(ufmtval_getString(view, null_mut(), &mut e).is_null());
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            let view = unumf_resultAsValue(result, &mut e);
            assert_eq!(
                units(ufmtval_getString(view, null_mut(), &mut e), 4),
                "2.25"
            );
            unumf_closeResult(result);
            assert!(ufmtval_getString(view, null_mut(), &mut e).is_null());
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            unumf_close(fmt);
            e = 0;
            let bad = unumf_openForSkeletonAndLocaleWithError(
                skeleton.wide("bad-token"),
                -1,
                c"en".as_ptr(),
                pe,
                &mut e,
            );
            assert!(bad.is_null() && u_failure(e));
            assert_eq!(pe.read_unaligned().offset, 0);
        }
    }

    #[test]
    fn number_range_uses_both_xmm_inputs_and_the_stack_status_slot() {
        unsafe {
            let mut e = 0;
            let mut skeleton = Odd::new();
            let fmt = unumrf_openForSkeletonWithCollapseAndIdentityFallback(
                skeleton.wide("precision-unlimited"),
                -1,
                0,
                0,
                c"en".as_ptr(),
                null_mut(),
                &mut e,
            );
            let r = unumrf_openResult(&mut e);
            assert!(!fmt.is_null() && !r.is_null(), "status {e}");
            #[cfg(target_arch = "aarch64")]
            unumrf_formatDoubleRange::bridge(
                fmt as u64,
                0,
                0,
                r as u64,
                (&mut e as Status) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                f64::NAN,
                1.25,
                42.5,
                f64::NAN,
            );
            #[cfg(not(target_arch = "aarch64"))]
            unumrf_formatDoubleRange(fmt, 1.25, 42.5, r, &mut e);
            assert_eq!(unumrf_resultGetIdentityResult(r, &mut e), 2);
            let mut buf = [0i8; 32];
            assert_eq!(
                unumrf_resultGetFirstDecimalNumber(r, buf.as_mut_ptr(), 32, &mut e),
                4
            );
            assert_eq!(bytes(buf.as_ptr()), b"1.25");
            assert_eq!(
                unumrf_resultGetSecondDecimalNumber(r, buf.as_mut_ptr(), 32, &mut e),
                4
            );
            assert_eq!(bytes(buf.as_ptr()), b"42.5");
            let value = unumrf_resultAsValue(r, &mut e);
            let mut len = 0;
            let text = ufmtval_getString(value, &mut len, &mut e);
            let range = units(text, len);
            assert!(range.contains("1.25") && range.contains("42.5"));
            unumrf_formatDecimalRange(fmt, c"7.125".as_ptr(), -1, c"7.126!".as_ptr(), 5, r, &mut e);
            assert_eq!(unumrf_resultGetIdentityResult(r, &mut e), 2);
            assert_eq!(
                unumrf_resultGetSecondDecimalNumber(r, buf.as_mut_ptr(), 32, &mut e),
                5
            );
            assert_eq!(bytes(buf.as_ptr()), b"7.126");
            unumrf_formatDoubleRange(fmt, 7.125, 7.125, r, &mut e);
            assert_eq!(unumrf_resultGetIdentityResult(r, &mut e), 0);
            assert!(!u_failure(e));
            e = U_PARSE_ERROR;
            assert_eq!(unumrf_resultGetIdentityResult(r, &mut e), 3);
            unumrf_closeResult(r);
            unumrf_close(fmt);
        }
    }

    #[test]
    fn list_preserves_explicit_nuls_and_unaligned_pointer_and_length_arrays() {
        unsafe {
            let mut e = 0;
            let and = ulistfmt_open(c"en_US".as_ptr(), &mut e);
            let or = ulistfmt_openForType(c"en_US".as_ptr(), 1, 0, &mut e);
            let r = ulistfmt_openResult(&mut e);
            let (mut a, mut b, mut array, mut lengths) =
                (Odd::new(), Odd::new(), Odd::new(), Odd::new());
            let ptrs = array.ptr::<*const u16>();
            ptrs.write_unaligned(a.wide("A\0B"));
            ptrs.add(1).write_unaligned(b.wide("C"));
            let lens = lengths.ptr::<i32>();
            lens.write_unaligned(3);
            lens.add(1).write_unaligned(-2);
            let mut buf = Odd::new();
            let out = buf.ptr::<u16>();
            let n = ulistfmt_format(and, ptrs, lens, 2, out, 32, &mut e);
            assert_eq!(units(out, n), "A\0B and C");
            assert_eq!(out.add(n as usize).read_unaligned(), 0);
            ulistfmt_formatStringsToResult(or, ptrs, null(), 2, r, &mut e);
            let value = ulistfmt_resultAsValue(r, &mut e);
            let mut n = 0;
            let p = ufmtval_getString(value, &mut n, &mut e);
            assert_eq!(units(p, n), "A or C");
            ulistfmt_closeResult(r);
            assert!(!u_failure(e));
            assert_eq!(
                ulistfmt_format(and, null(), null(), -1, out, 32, &mut e),
                -1
            );
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            assert_eq!(ulistfmt_format(and, null(), null(), 2, out, 32, &mut e), -1);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            ulistfmt_close(and);
            ulistfmt_close(or);
        }
    }

    #[test]
    fn long_list_output_respects_preflight_exact_fit_and_terminator() {
        unsafe {
            let mut e = 0;
            let fmt = ulistfmt_open(c"en".as_ptr(), &mut e);
            let (mut a, mut b, mut result) = (Odd::new(), Odd::new(), Odd::new());
            let left = "A".repeat(60);
            let right = "B".repeat(39);
            let expected = format!("{left} and {right}");
            let strings = [a.wide(&left), b.wide(&right)];
            let render = |out, cap, e: &mut i32| {
                ulistfmt_format(fmt, strings.as_ptr(), null(), 2, out, cap, e)
            };
            let n = render(null_mut(), 0, &mut e);
            assert_eq!(n as usize, expected.len());
            assert_eq!(e, U_BUFFER_OVERFLOW_ERROR);
            let out = result.ptr::<u16>();
            e = 0;
            assert_eq!(render(out, n, &mut e), n);
            assert_eq!(e, U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(units(out, n), expected);
            assert_eq!(out.add(n as usize).read_unaligned(), 0xa5a5);
            assert_eq!(render(out, n + 1, &mut e), n);
            assert_eq!(e, U_ZERO_ERROR);
            assert_eq!(units(out, n), expected);
            assert_eq!(out.add(n as usize).read_unaligned(), 0);
            assert_eq!(out.add(n as usize + 1).read_unaligned(), 0xa5a5);
            assert_eq!(ulistfmt_format(fmt, null(), null(), 0, out, 1, &mut e), 0);
            assert_eq!(out.read_unaligned(), 0);
            assert!(!u_failure(e));
            ulistfmt_close(fmt);
        }
    }

    #[test]
    fn number_patterns_fields_and_large_decimal_input_round_trip() {
        unsafe {
            let mut e = 0;
            let available = unum_countAvailable();
            assert!(available > 0 && !unum_getAvailable(0).is_null());
            assert!(unum_getAvailable(-1).is_null() && unum_getAvailable(available).is_null());
            let fmt = unum_open(1, null(), 0, c"en_US".as_ptr(), null_mut(), &mut e);
            let name = unum_getLocaleByType(fmt, 1, &mut e);
            assert!(bytes(name).starts_with(b"en"));
            unum_setContext(fmt, 0x102, &mut e);
            assert_eq!(unum_getContext(fmt, 1, &mut e), 0x102);
            let mut pattern = Odd::new();
            unum_applyPattern(fmt, 0, pattern.wide("#,##0.00"), -1, null_mut(), &mut e);
            let mut buf = Odd::new();
            let out = buf.ptr::<u16>();
            let mut field = Odd::new();
            let pos = field.ptr::<UFieldPosition>();
            pos.cast::<i32>().write_unaligned(1);
            let decimal = c"9007199254740993.25";
            let n = unum_formatDecimal(fmt, decimal.as_ptr(), -1, out, 64, pos, &mut e);
            assert_eq!(units(out, n), "9,007,199,254,740,993.25");
            let fp = pos.read_unaligned();
            assert_eq!((fp.begin_index, fp.end_index), (n - 2, n));
            unum_setTextAttribute(fmt, 0, pattern.wide("+"), 1, &mut e);
            let n = unum_getTextAttribute(fmt, 0, out, 32, &mut e);
            assert_eq!(units(out, n), "+");
            let iter = ufieldpositer_open(&mut e);
            let n = unum_formatDoubleForFields(fmt, 1234.5, out, 32, iter, &mut e);
            assert_eq!(units(out, n), "+1,234.50");
            let mut indices = Odd::new();
            let p = indices.ptr::<i32>();
            let mut found = false;
            loop {
                let field = ufieldpositer_next(iter, p, p.add(1));
                if field < 0 {
                    break;
                }
                if field == 1 {
                    assert_eq!((p.read_unaligned(), p.add(1).read_unaligned()), (7, 9));
                    found = true;
                }
            }
            assert!(found && !u_failure(e));
            ufieldpositer_close(iter);
            unum_close(fmt);
            assert_eq!(unum_getTextAttribute(fmt, 0, out, 32, &mut e), -1);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn ordinal_overflow_preserves_native_rule_based_writes() {
        unsafe {
            let mut e = 0;
            let locale = c"en_US".as_ptr();
            let ordinal = unum_open(6, null(), 0, locale, null_mut(), &mut e);
            let decimal = unum_open(1, null(), 0, locale, null_mut(), &mut e);
            let (mut text, mut buf) = (Odd::new(), Odd::new());
            let parsed = unum_parseToUFormattable(
                decimal,
                null_mut(),
                text.wide("1234"),
                -1,
                null_mut(),
                &mut e,
            );
            assert!(!parsed.is_null() && !ordinal.is_null() && !u_failure(e));
            let raw = icu_sym!(
                "unum_formatDecimal",
                unsafe extern "C" fn(
                    View,
                    *const c_char,
                    i32,
                    *mut u16,
                    i32,
                    *mut UFieldPosition,
                    Status,
                ) -> i32
            )
            .unwrap();
            let mut expected = [0xa5a5; 4];
            let number = c"1234".as_ptr();
            let n = raw(
                ordinal,
                number,
                4,
                expected.as_mut_ptr(),
                3,
                null_mut(),
                &mut e,
            );
            assert!(n > 3 && e == U_BUFFER_OVERFLOW_ERROR);
            for direct in [true, false] {
                e = 0;
                buf.0.fill(0xa5);
                let out = buf.ptr::<u16>();
                let actual = if direct {
                    unum_formatDecimal(ordinal, number, -2, out, 3, null_mut(), &mut e)
                } else {
                    unum_formatUFormattable(ordinal, parsed, out, 3, null_mut(), &mut e)
                };
                assert_eq!((actual, e), (n, U_BUFFER_OVERFLOW_ERROR));
                assert_eq!(out.cast::<[u16; 4]>().read_unaligned(), expected);
                assert_eq!(buf.0[0], 0xa5);
            }
            unum_close(ordinal);
            unum_close(decimal);
            ufmt_close(parsed);
        }
    }

    #[test]
    fn formattable_parse_reuses_storage_and_distinguishes_type_errors() {
        unsafe {
            let mut e = 0;
            let fmt = unum_open(1, null(), 0, c"en_US".as_ptr(), null_mut(), &mut e);
            let mut buf = Odd::new();
            let mut indices = Odd::new();
            let pos = indices.ptr::<i32>();
            let text = buf.wide("x1,234.50 tail");
            pos.write_unaligned(1);
            assert_eq!(
                unum_parseDecimal(fmt, text, -1, pos, null_mut(), 0, &mut e),
                6
            );
            assert_eq!((e, pos.read_unaligned()), (U_BUFFER_OVERFLOW_ERROR, 9));
            e = 0;
            let mut decimal = [0i8; 32];
            pos.write_unaligned(1);
            assert_eq!(
                unum_parseDecimal(fmt, text, -1, pos, decimal.as_mut_ptr(), 32, &mut e),
                6
            );
            assert_eq!(bytes(decimal.as_ptr()), b"1234.5");
            pos.write_unaligned(1);
            let value = unum_parseToUFormattable(fmt, null_mut(), text, -1, pos, &mut e);
            assert!(!value.is_null() && !u_failure(e));
            assert_eq!(ufmt_isNumeric(value), 1);
            assert_eq!(ufmt_getDouble(value, &mut e), 1234.5);
            assert_eq!(bytes(ufmt_getDecNumChars(value, pos, &mut e)), b"1234.5");
            assert_eq!(pos.read_unaligned(), 6);
            let mut buf = Odd::new();
            let out = buf.ptr::<u16>();
            let n = unum_formatUFormattable(fmt, value, out, 32, null_mut(), &mut e);
            assert_eq!(units(out, n), "1,234.5");
            assert!(ufmt_getUChars(value, null_mut(), &mut e).is_null());
            assert_eq!(e, U_INVALID_FORMAT_ERROR);
            e = 0;
            assert_eq!(ufmt_getDate(value, &mut e), 0.0);
            assert_eq!(e, U_INVALID_FORMAT_ERROR);
            e = 0;
            assert!(ufmt_getObject(value, &mut e).is_null());
            assert_eq!(e, U_INVALID_FORMAT_ERROR);
            e = 0;
            assert_eq!(ufmt_getArrayLength(value, &mut e), 0);
            assert_eq!(e, U_INVALID_FORMAT_ERROR);
            e = 0;
            assert!(ufmt_getArrayItemByIndex(value, 0, &mut e).is_null());
            assert_eq!(e, U_INVALID_FORMAT_ERROR);
            ufmt_close(value);
            e = 0;
            let value = ufmt_open(&mut e);
            assert_eq!(
                (ufmt_getType(value, &mut e), ufmt_getLong(value, &mut e)),
                (2, 0)
            );
            let text = buf.wide("9007199254740993");
            let reused = unum_parseToUFormattable(fmt, value, text, -1, null_mut(), &mut e);
            assert_eq!(value, reused);
            assert_eq!(ufmt_getInt64(value, &mut e), 9_007_199_254_740_993);
            assert!(!u_failure(e));
            let bad = buf.wide("broken");
            assert_eq!(
                unum_parseToUFormattable(fmt, value, bad, -1, null_mut(), &mut e),
                value
            );
            assert_eq!(e, U_PARSE_ERROR);
            assert_eq!(ufmt_getType(value, &mut e), 7);
            ufmt_close(value);
            unum_close(fmt);
        }
    }

    #[test]
    fn aligned_parse_error_preserves_unwritten_guest_bytes() {
        unsafe {
            let mut record = Odd::new();
            let parse = record.ptr::<UParseError>();
            let mut expected = record.0;
            expected[5..9].copy_from_slice(&13i32.to_ne_bytes());
            with_parse_error(parse, |p| {
                assert!(p.is_aligned());
                std::ptr::addr_of_mut!((*p).offset).write(13);
            })
            .unwrap();
            assert_eq!(record.0, expected);
            let invalid = usize::MAX as *mut UParseError;
            assert_eq!(
                with_parse_error(invalid, |_| panic!("invalid output reached ICU")),
                Err::<(), _>(U_ILLEGAL_ARGUMENT_ERROR)
            );
        }
    }

    #[test]
    fn message_patterns_clone_locale_and_partial_quotation() {
        unsafe {
            let mut e = 0;
            let (mut text, mut buffer, mut parse) = (Odd::new(), Odd::new(), Odd::new());
            let out = buffer.ptr::<u16>();
            let pe = parse.ptr::<UParseError>();
            let original = umsg_open(text.wide("Hello {0}"), -1, c"en_US".as_ptr(), pe, &mut e);
            let copy = umsg_clone(original, &mut e);
            assert!(!copy.is_null() && original != copy);
            umsg_setLocale(copy, c"fr_FR".as_ptr());
            assert_eq!(bytes(umsg_getLocale(copy)), b"fr_FR");
            assert_eq!(bytes(umsg_getLocale(original)), b"en_US");
            umsg_applyPattern(copy, text.wide("Bonjour {0}"), -1, pe, &mut e);
            let n = umsg_toPattern(copy, out, 32, &mut e);
            assert_eq!(units(out, n), "Bonjour {0}");
            let n = umsg_toPattern(original, out, 32, &mut e);
            assert_eq!(units(out, n), "Hello {0}");
            let friendly = text.wide("I've");
            assert_eq!(umsg_autoQuoteApostrophe(friendly, -1, out, 3, &mut e), 5);
            assert_eq!(e, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(units(out, 3), "I''");
            e = 0;
            assert_eq!(umsg_autoQuoteApostrophe(friendly, -1, out, 6, &mut e), 5);
            assert_eq!(units(out, 6), "I''ve\0");
            umsg_applyPattern(copy, text.wide("oops {"), -1, pe, &mut e);
            assert!(u_failure(e));
            assert!(pe.read_unaligned().offset >= 0);
            umsg_close(copy);
            umsg_close(original);
        }
    }

    #[test]
    fn currency_codes_names_metadata_and_enumeration_ownership() {
        unsafe {
            let mut e = 0;
            let (mut buffer, mut len) = (Odd::new(), Odd::new());
            let n = len.ptr::<i32>();
            let target = buffer.ptr::<u16>();
            let loc = c"en_US".as_ptr();
            assert_eq!(ucurr_forLocale(loc, target, 3, &mut e), 3);
            assert_eq!(e, U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(target.read_unaligned(), 0xa5a5);
            e = 0;
            assert_eq!(ucurr_forLocale(loc, target, 4, &mut e), 3);
            assert_eq!(units(target, 4), "USD\0");
            assert_eq!(ucurr_getNumericCode(target), 840);
            assert_eq!(ucurr_getDefaultFractionDigits(target, &mut e), 2);
            assert_eq!(ucurr_getDefaultFractionDigitsForUsage(target, 1, &mut e), 2);
            assert_eq!(ucurr_getRoundingIncrement(target, &mut e), 0.0);
            let mut choice = 42;
            let name = ucurr_getName(target, loc, 0, &mut choice, n, &mut e);
            assert_eq!(units(name, n.read_unaligned()), "$");
            assert_eq!(choice, 0);
            let plural = ucurr_getPluralName(target, loc, null_mut(), c"other".as_ptr(), n, &mut e);
            assert_eq!(units(plural, n.read_unaligned()), "US dollars");
            assert_eq!(
                ucurr_isAvailable(target, 1_600_000_000_000., 1_600_000_000_000., &mut e),
                1
            );
            let chf = buffer.wide("CHF");
            assert_eq!(ucurr_getRoundingIncrementForUsage(chf, 1, &mut e), 0.05);
            assert_eq!(ucurr_getRoundingIncrementForUsage(chf, 2, &mut e), 0.0);
            assert_eq!(e, U_UNSUPPORTED_ERROR);
            e = 0;
            assert_eq!(ucurr_getDefaultFractionDigitsForUsage(chf, -1, &mut e), 0);
            assert_eq!(e, U_UNSUPPORTED_ERROR);
            e = 0;
            let unknown = buffer.wide("ZZZ");
            assert_eq!(
                ucurr_getName(unknown, loc, 1, null_mut(), n, &mut e),
                unknown
            );
            assert_eq!(n.read_unaligned(), 3);
            assert!(!u_failure(e));
            e = 0;
            let common = ucurr_openISOCurrencies(1 | 8, &mut e);
            assert!(uenum_count(common, &mut e) > 100);
            uenum_close(common);
            let current = ucurr_getKeywordValuesForLocale(c"currency".as_ptr(), loc, 1, &mut e);
            assert_eq!(bytes(uenum_next(current, n, &mut e)), b"USD");
            uenum_close(current);
            assert!(!u_failure(e));
            assert_eq!(ucurr_getDefaultFractionDigits(buffer.wide("US"), &mut e), 0);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn numbering_systems_and_plural_rules_use_visible_fraction_digits() {
        unsafe {
            let mut e = 0;
            let system = unumsys_openByName(c"latn".as_ptr(), &mut e);
            assert_eq!(bytes(unumsys_getName(system)), b"latn");
            assert_eq!(unumsys_getRadix(system), 10);
            assert_eq!(unumsys_isAlgorithmic(system), 0);
            let mut out = [0u16; 32];
            let n = unumsys_getDescription(system, out.as_mut_ptr(), 32, &mut e);
            assert_eq!(units(out.as_ptr(), n), "0123456789");
            unumsys_close(system);
            let system = unumsys_open(c"en@numbers=arab".as_ptr(), &mut e);
            assert_eq!(bytes(unumsys_getName(system)), b"arab");
            unumsys_close(system);
            let names = unumsys_openAvailableNames(&mut e);
            assert!(uenum_count(names, &mut e) > 10);
            uenum_close(names);
            let loc = c"en_US".as_ptr();
            let rules = uplrules_open(loc, &mut e);
            let n = uplrules_select(rules, 1., out.as_mut_ptr(), 32, &mut e);
            assert_eq!(units(out.as_ptr(), n), "one");
            let mut text = Odd::new();
            let fmt = unumf_openForSkeletonAndLocale(text.wide(".0"), -1, loc, &mut e);
            let r = unumf_openResult(&mut e);
            unumf_formatInt(fmt, 1, r, &mut e);
            let n = uplrules_selectFormatted(rules, r, out.as_mut_ptr(), 32, &mut e);
            assert_eq!(units(out.as_ptr(), n), "other");
            unumf_closeResult(r);
            unumf_close(fmt);
            let names = uplrules_getKeywords(rules, &mut e);
            assert_eq!(uenum_count(names, &mut e), 2);
            uenum_close(names);
            uplrules_close(rules);
            let ordinal = uplrules_openForType(loc, 1, &mut e);
            let n = uplrules_select(ordinal, 2., out.as_mut_ptr(), 32, &mut e);
            assert_eq!(units(out.as_ptr(), n), "two");
            uplrules_close(ordinal);
            assert!(!u_failure(e));
            assert!(unumsys_openByName(c"not-a-numbering-system".as_ptr(), &mut e).is_null());
            assert_eq!(e, U_UNSUPPORTED_ERROR);
        }
    }

    #[test]
    fn historical_currency_dates_check_bounds_and_missing_vectors() {
        unsafe {
            let mut e = 0;
            let mut buf = Odd::new();
            let out = buf.ptr::<u16>();
            let de = c"de_DE".as_ptr();
            assert_eq!(ucurr_countCurrencies(de, 0.0, &mut e), 1);
            assert_eq!(ucurr_forLocaleAndDate(de, 0.0, 1, out, 4, &mut e), 3);
            assert_eq!(units(out, 4), "DEM\0");
            let euro_start = 915_148_800_000.0;
            assert_eq!(ucurr_countCurrencies(de, euro_start - 1., &mut e), 1);
            assert_eq!(ucurr_countCurrencies(de, euro_start, &mut e), 2);
            assert_eq!(ucurr_forLocaleAndDate(de, euro_start, 1, out, 4, &mut e), 3);
            assert_eq!(units(out, 4), "EUR\0");
            assert_eq!(ucurr_forLocaleAndDate(de, euro_start, 2, out, 4, &mut e), 3);
            assert_eq!(units(out, 4), "DEM\0");
            assert_eq!(ucurr_forLocaleAndDate(de, euro_start, 1, out, 3, &mut e), 0);
            assert_eq!(units(out, 4), "DEM\0");
            assert_eq!(ucurr_forLocaleAndDate(de, euro_start, 3, out, 4, &mut e), 0);
            let date = 1_600_000_000_000.;
            // The US table includes non-tender records with no "from" vector.
            assert!(ucurr_countCurrencies(c"en_US".as_ptr(), date, &mut e) >= 1);
            assert_eq!(
                ucurr_forLocaleAndDate(c"en_US".as_ptr(), date, 1, out, 4, &mut e),
                3
            );
            assert_eq!(units(out, 4), "USD\0");
            assert_eq!(
                ucurr_forLocaleAndDate(c"en_US@rg=dezzzz".as_ptr(), date, 1, out, 4, &mut e),
                3
            );
            assert_eq!(units(out, 4), "EUR\0");
            assert!(!u_failure(e));
            assert_eq!(
                ucurr_forLocaleAndDate(de, date, 1, null_mut(), 4, &mut e),
                0
            );
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn registered_currencies_follow_region_precedence_and_formatter_lifetimes() {
        unsafe {
            let mut e = 0;
            let region = c"en_AU".as_ptr();
            let mut code = Odd::new();
            let mut buf = Odd::new();
            let out = buf.ptr::<u16>();
            let first = ucurr_register(code.wide("JPY"), region, &mut e);
            let second = ucurr_register(code.wide("EUR"), c"fr_AU".as_ptr(), &mut e);
            assert!(!first.is_null() && !second.is_null() && first != second);
            // Windows builds ICU as an OS component. User cleanup leaves
            // active currency registrations and their keys intact.
            u_cleanup();
            assert_eq!(ucurr_forLocale(region, out, 4, &mut e), 3);
            assert_eq!(units(out, 4), "EUR\0");
            assert_eq!(
                ucurr_forLocale(c"en_US@rg=auzzzz".as_ptr(), out, 4, &mut e),
                3
            );
            assert_eq!(units(out, 4), "EUR\0");
            assert_eq!(
                ucurr_forLocale(c"en_AU@currency=CAD".as_ptr(), out, 4, &mut e),
                3
            );
            assert_eq!(units(out, 4), "CAD\0");
            let fmt = unum_open(2, null(), 0, region, null_mut(), &mut e);
            assert_eq!(ucurr_unregister(second, &mut e), 1);
            assert_eq!(ucurr_unregister(second, &mut e), 0);
            assert_eq!(ucurr_forLocale(region, out, 4, &mut e), 3);
            assert_eq!(units(out, 4), "JPY\0");
            assert_eq!(ucurr_unregister(first, &mut e), 1);
            assert_eq!(ucurr_forLocale(region, out, 4, &mut e), 3);
            assert_eq!(units(out, 4), "AUD\0");
            let n = unum_getTextAttribute(fmt, 5, out, 4, &mut e);
            assert_eq!(units(out, n), "EUR");
            unum_close(fmt);
            assert!(!u_failure(e));
            assert!(ucurr_register(code.wide("1%3"), region, &mut e).is_null());
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn native_field_iteration_rejects_foreign_or_stale_contexts_until_reset() {
        unsafe {
            let mut err = 0;
            let fmt = ulistfmt_open(c"en".as_ptr(), &mut err);
            let r = ulistfmt_openResult(&mut err);
            let mut a = Odd::new();
            let mut b = Odd::new();
            let strings = [a.wide("red"), b.wide("green")];
            ulistfmt_formatStringsToResult(fmt, strings.as_ptr(), null(), 2, r, &mut err);
            let view = ulistfmt_resultAsValue(r, &mut err);
            let pos = ucfpos_open(&mut err);
            ucfpos_setInt64IterationContext(pos, i64::MAX, &mut err);
            assert_eq!(ucfpos_getInt64IterationContext(pos, &mut err), i64::MAX);
            assert_eq!(ufmtval_nextPosition(view, pos, &mut err), 0);
            assert_eq!(err, U_INVALID_STATE_ERROR);
            err = 0;
            ucfpos_reset(pos, &mut err);
            assert_eq!(ufmtval_nextPosition(view, pos, &mut err), 1);
            ulistfmt_formatStringsToResult(fmt, strings.as_ptr(), null(), 1, r, &mut err);
            let next = ulistfmt_resultAsValue(r, &mut err);
            assert_eq!(ufmtval_nextPosition(next, pos, &mut err), 0);
            assert_eq!(err, U_INVALID_STATE_ERROR);
            err = 0;
            ucfpos_reset(pos, &mut err);
            assert_eq!(ufmtval_nextPosition(next, pos, &mut err), 1);
            assert!(!u_failure(err));
            ucfpos_close(pos);
            ulistfmt_closeResult(r);
            ulistfmt_close(fmt);
        }
    }

    #[test]
    fn message_fields_retain_the_locale_and_registered_currency_used_at_pattern_time() {
        unsafe {
            let mut e = 0;
            let mut text = Odd::new();
            let key = ucurr_register(text.wide("EUR"), c"en_AU".as_ptr(), &mut e);
            let msg = umsg_open(
                text.wide("{0,number,currency}"),
                -1,
                c"en-AU-u-nu-latn".as_ptr(),
                null_mut(),
                &mut e,
            );
            assert_eq!(ucurr_unregister(key, &mut e), 1);
            assert_eq!(bytes(umsg_getLocale(msg)), b"en_AU@numbers=latn");
            let original = with_message(msg, |_, loc| bytes(loc)).unwrap();
            assert_eq!(original, b"en_AU@currency=EUR;numbers=latn");
            let reapplied = umsg_clone(msg, &mut e);
            let currency = text.wide("{0,number,currency}");
            umsg_applyPattern(reapplied, currency, -1, null_mut(), &mut e);
            assert_eq!(
                with_message(reapplied, |_, loc| bytes(loc)).unwrap(),
                b"en_AU@numbers=latn"
            );
            let mut code = Odd::new();
            let newer = ucurr_register(code.wide("JPY"), c"en_AU".as_ptr(), &mut e);
            umsg_applyPattern(reapplied, currency, -1, null_mut(), &mut e);
            assert_eq!(ucurr_unregister(newer, &mut e), 1);
            assert_eq!(
                with_message(reapplied, |_, loc| bytes(loc)).unwrap(),
                b"en_AU@currency=JPY;numbers=latn"
            );
            assert_eq!(bytes(umsg_getLocale(reapplied)), b"en_AU@numbers=latn");
            umsg_close(reapplied);
            umsg_setLocale(msg, c"fr_FR".as_ptr());
            assert_eq!(bytes(umsg_getLocale(msg)), b"fr_FR");
            let clone = umsg_clone(msg, &mut e);
            assert_eq!(with_message(clone, |_, loc| bytes(loc)).unwrap(), original);
            umsg_applyPattern(msg, text.wide("{0,number}"), -1, null_mut(), &mut e);
            assert_eq!(with_message(msg, |_, loc| bytes(loc)).unwrap(), b"fr_FR");
            assert_eq!(with_message(clone, |_, loc| bytes(loc)).unwrap(), original);
            umsg_close(clone);
            umsg_close(msg);
            assert!(with_message(msg, |_, _| ()).is_none());
            assert!(!u_failure(e));
        }
    }

    #[test]
    fn date_number_format_is_read_only_until_cloned() {
        unsafe {
            let mut e = 0;
            let date = udat_open(1, 1, c"en_US".as_ptr(), null(), 0, null(), 0, &mut e);
            let borrowed = udat_getNumberFormat(date);
            assert!(!borrowed.is_null());
            let (mut text, mut result) = (Odd::new(), Odd::new());
            let prefix = text.wide("amount ");
            let out = result.ptr::<u16>();
            let n = unum_getTextAttribute(borrowed, 0, out, 64, &mut e);
            let original = units(out, n);
            assert!(!u_failure(e));
            let writable = borrowed.cast_mut();
            unum_setContext(writable, 0x100, &mut e);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            unum_applyPattern(writable, 0, null(), 0, null_mut(), &mut e);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            unum_setTextAttribute(writable, 0, prefix, -1, &mut e);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            unum_close(writable);
            let n = unum_getTextAttribute(borrowed, 0, out, 64, &mut e);
            assert_eq!(units(out, n), original);
            let independent = unum_clone(borrowed, &mut e);
            assert!(!independent.is_null() && !u_failure(e));
            udat_close(date);
            assert_eq!(unum_getTextAttribute(borrowed, 0, out, 64, &mut e), -1);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            unum_setTextAttribute(independent, 0, prefix, -1, &mut e);
            let n = unum_getTextAttribute(independent, 0, out, 64, &mut e);
            assert_eq!(units(out, n), "amount ");
            assert!(!u_failure(e));
            unum_close(independent);
        }
    }

    #[test]
    fn sticky_errors_and_bad_arguments_leave_unrelated_outputs_alone() {
        unsafe {
            let mut e = 0;
            let value = ufmt_open(&mut e);
            let mut n = 123;
            e = U_PARSE_ERROR;
            let invalid = usize::MAX as *const u16;
            assert_eq!(
                unum_parseToUFormattable(null(), value, invalid, i32::MAX, &mut n, &mut e),
                value
            );
            assert_eq!(bytes(ufmt_getDecNumChars(value, &mut n, &mut e)), b"");
            assert_eq!((n, e), (123, U_PARSE_ERROR));
            ufmt_close(value);
            e = 0;
            assert!(umsg_open(null(), 0, null(), null_mut(), &mut e).is_null());
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            assert_eq!(
                umsg_autoQuoteApostrophe(null(), 0, null_mut(), 0, &mut e),
                -1
            );
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            assert!(unumf_openForSkeletonAndLocale(invalid, 4, null(), &mut e).is_null());
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            e = 0;
            let system = unumsys_openByName(c"latn".as_ptr(), &mut e);
            assert_eq!(unumsys_getDescription(system, null_mut(), 1, &mut e), -1);
            assert_eq!(e, U_ILLEGAL_ARGUMENT_ERROR);
            unumsys_close(system);
        }
    }

    #[test]
    fn registered_formatters_use_typed_functions_and_float_bridges() {
        let decimal: unsafe extern "win64" fn(
            View,
            *const c_char,
            i32,
            *mut u16,
            i32,
            *mut UFieldPosition,
            Status,
        ) -> i32 = unum_formatDecimal;
        let range: unsafe extern "win64" fn(
            View,
            *const c_char,
            i32,
            *const c_char,
            i32,
            Handle,
            Status,
        ) = unumrf_formatDecimalRange;
        let format_list: unsafe extern "win64" fn(
            View,
            ListStrings,
            *const i32,
            i32,
            *mut u16,
            i32,
            Status,
        ) -> i32 = ulistfmt_format;
        for (name, entry) in [
            ("unum_formatDecimal", decimal as *const ()),
            ("ucurr_register", ucurr_register as *const ()),
            ("ucurr_unregister", ucurr_unregister as *const ()),
            (
                "ucurr_countCurrencies",
                crate::bridge_entry!(ucurr_countCurrencies),
            ),
            (
                "ucurr_forLocaleAndDate",
                crate::bridge_entry!(ucurr_forLocaleAndDate),
            ),
            ("unumrf_formatDecimalRange", range as *const ()),
            ("ulistfmt_format", format_list as *const ()),
            ("ufieldpositer_open", ufieldpositer_open as *const ()),
            (
                "ucfpos_getInt64IterationContext",
                ucfpos_getInt64IterationContext as *const (),
            ),
            ("ufmtval_nextPosition", ufmtval_nextPosition as *const ()),
            ("umsg_clone", umsg_clone as *const ()),
            ("unumsys_openByName", unumsys_openByName as *const ()),
            (
                "ucurr_getRoundingIncrement",
                crate::bridge_entry!(ucurr_getRoundingIncrement),
            ),
            (
                "ucurr_getRoundingIncrementForUsage",
                crate::bridge_entry!(ucurr_getRoundingIncrementForUsage),
            ),
            ("ucurr_isAvailable", crate::bridge_entry!(ucurr_isAvailable)),
            ("ufmt_getDate", crate::bridge_entry!(ufmt_getDate)),
            ("ufmt_getDouble", crate::bridge_entry!(ufmt_getDouble)),
            (
                "unum_formatDoubleForFields",
                crate::bridge_entry!(unum_formatDoubleForFields),
            ),
            (
                "unumf_formatDouble",
                crate::bridge_entry!(unumf_formatDouble),
            ),
            (
                "unumrf_formatDoubleRange",
                crate::bridge_entry!(unumrf_formatDoubleRange),
            ),
            ("uplrules_select", crate::bridge_entry!(uplrules_select)),
        ] {
            assert_eq!(crate::lookup("icu.dll", name), Some(entry), "{name}");
        }
    }
}
