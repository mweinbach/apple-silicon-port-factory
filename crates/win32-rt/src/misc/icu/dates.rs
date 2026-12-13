// Export surface and ABI checked against Wine 12.0-rc2 dlls/icu/icu.spec
// (Wine project authors, LGPL-2.1-or-later) and include/icu.h
// (Copyright © 2016-2025 Unicode, Inc., Unicode-3.0). Native ICU supplies
// the calendar arithmetic, locale rules, date patterns and time zone data.

use super::optional_output as optional_out;
use super::*;
use std::ptr::{null, null_mut};
use std::sync::MutexGuard;

// Follow the existing ICU string bound. Never pass a truncated input to ICU
// with the original, larger length.
pub(super) const MAX_UNITS: i32 = 32 * 1024 * 1024;
pub(super) const UCAL_FIELD_COUNT: i32 = 23;
const UDATPG_FIELD_COUNT: i32 = 16;

type DateResult<T> = Result<T, i32>;

macro_rules! date_sym {
    ($name:literal, $ty:ty) => {
        icu_sym!($name, $ty).ok_or(U_UNSUPPORTED_ERROR)?
    };
}

unsafe fn checked<T: Default>(status: *mut i32, call: impl FnOnce(&mut i32) -> DateResult<T>) -> T {
    with_status(status, T::default(), call)
}

pub(super) unsafe fn input(src: *const u16, len: i32) -> DateResult<Vec<u16>> {
    // A (NULL, 0) range is a valid empty pattern or skeleton, distinct
    // from a missing NUL-terminated string.
    let count = if len == -1 {
        let n = checked_terminated_len(src, MAX_UNITS as usize + 1)?;
        if n > MAX_UNITS as usize {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        n as i32
    } else {
        require((0..=MAX_UNITS).contains(&len))?;
        len
    };
    let mut units = checked_wide_input(src, count)?;
    units
        .try_reserve_exact(1)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    units.push(0);
    Ok(units)
}

// Date formatters may have written only complete fields when overflowing.
// Other ICU APIs (including time zone mapping) can leave the whole buffer
// untouched. Preserve those bytes, even for an odd guest address. Copy raw
// bytes into spare capacity so uninitialized output is never read as u16s.
pub(super) unsafe fn output(
    dest: *mut u16,
    cap: i32,
    call: impl FnOnce(*mut u16) -> i32,
) -> DateResult<i32> {
    require(cap <= MAX_UNITS)?;
    super::output(dest, cap)?;
    require(text_span(dest, cap as usize, false))?;
    if dest.is_null() {
        return Ok(call(null_mut()));
    }
    let mut buf = Vec::<u16>::new();
    buf.try_reserve_exact((cap as usize).max(1))
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    let guest = dest.cast::<u8>();
    let aligned = buf.as_mut_ptr();
    std::ptr::copy_nonoverlapping(guest, aligned.cast::<u8>(), cap as usize * 2);
    let n = call(aligned);
    let copied = (n.max(0) as usize + 1).min(cap as usize);
    std::ptr::copy_nonoverlapping(aligned.cast::<u8>(), guest, copied * 2);
    Ok(n)
}

// The caller checks optional_output(position) before invoking this helper.
pub(super) unsafe fn field_position(
    position: *mut UFieldPosition,
    call: impl FnOnce(*mut UFieldPosition) -> i32,
) -> i32 {
    if position.is_null() {
        return call(null_mut());
    }
    // Only the field number is initialized on entry.
    let mut local = UFieldPosition {
        field: position.cast::<i32>().read_unaligned(),
        ..UFieldPosition::default()
    };
    let n = call(&mut local);
    if n >= 0 {
        position
            .cast::<i32>()
            .add(1)
            .write_unaligned(local.begin_index);
        position
            .cast::<i32>()
            .add(2)
            .write_unaligned(local.end_index);
    }
    n
}

// Calendars, date formats, number formats and enumerations are shared with
// the parent module. These five ICU object types are local to this module.
// Keep the guard across a native operation to serialize close with use and
// prevent concurrent mutation of an individual generator's stateful parser.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Kind {
    Pattern,
    Interval,
    IntervalResult,
    Relative,
    RelativeResult,
}

type DateObjects = HashMap<usize, Kind>;

fn objects() -> MutexGuard<'static, DateObjects> {
    static LIVE: OnceLock<Mutex<DateObjects>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn acquire(required: &[(*const c_void, Kind)]) -> DateResult<MutexGuard<'static, DateObjects>> {
    let live = objects();
    for &(ptr, kind) in required {
        require(live.get(&(ptr as usize)) == Some(&kind))?;
    }
    Ok(live)
}

type Close = unsafe extern "C" fn(*mut c_void);

// Constructors must resolve their matching destructor first. Some ICU
// entry points can return an allocation and a failure at the same time.
pub(super) unsafe fn opened(ptr: *mut c_void, err: i32, close: Close) -> DateResult<*mut c_void> {
    if u_failure(err) {
        if !ptr.is_null() {
            close(ptr);
        }
        return Err(err);
    }
    if ptr.is_null() {
        return Err(U_MEMORY_ALLOCATION_ERROR);
    }
    Ok(ptr)
}

unsafe fn own(ptr: *mut c_void, kind: Kind, err: i32, close: Close) -> DateResult<*mut c_void> {
    let ptr = opened(ptr, err, close)?;
    objects().insert(ptr as usize, kind);
    Ok(ptr)
}

unsafe fn release(ptr: *mut c_void, kind: Kind, close: Option<Close>) {
    let Ok(mut live) = acquire(&[(ptr, kind)]) else {
        return;
    };
    live.remove(&(ptr as usize));
    drop(live);
    if matches!(kind, Kind::IntervalResult | Kind::RelativeResult) {
        numbers::forget_value(ptr);
    }
    // The matching close symbol is required at construction.
    if let Some(f) = close {
        f(ptr);
    }
}

// UDateTimeScale uses 64-bit integer ticks, despite the .spec's "long".
// ICU handles epoch offsets, rounding and the per-scale conversion limits.
pub unsafe extern "win64" fn utmscale_fromInt64(time: i64, scale: i32, status: *mut i32) -> i64 {
    checked(status, |err| {
        let f = date_sym!(
            "utmscale_fromInt64",
            unsafe extern "C" fn(i64, i32, *mut i32) -> i64
        );
        Ok(f(time, scale, err))
    })
}

pub unsafe extern "win64" fn utmscale_toInt64(time: i64, scale: i32, status: *mut i32) -> i64 {
    checked(status, |err| {
        let f = date_sym!(
            "utmscale_toInt64",
            unsafe extern "C" fn(i64, i32, *mut i32) -> i64
        );
        Ok(f(time, scale, err))
    })
}

pub unsafe extern "win64" fn utmscale_getTimeScaleValue(
    scale: i32,
    value: i32,
    status: *mut i32,
) -> i64 {
    checked(status, |err| {
        let f = date_sym!(
            "utmscale_getTimeScaleValue",
            unsafe extern "C" fn(i32, i32, *mut i32) -> i64
        );
        Ok(f(scale, value, err))
    })
}

// Calendar properties, enumerations and time zones.

pub unsafe extern "win64" fn ucal_countAvailable() -> i32 {
    icu_sym!("ucal_countAvailable", unsafe extern "C" fn() -> i32).map_or(0, |f| f())
}

pub unsafe extern "win64" fn ucal_getAvailable(index: i32) -> *const c_char {
    if !(0..ucal_countAvailable()).contains(&index) {
        return null();
    }
    icu_sym!(
        "ucal_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(null(), |f| f(index))
}

pub unsafe extern "win64" fn ucal_equivalentTo(a: *const c_void, b: *const c_void) -> i8 {
    if !valid_calendar(a) || !valid_calendar(b) {
        return 0;
    }
    icu_sym!(
        "ucal_equivalentTo",
        unsafe extern "C" fn(*const c_void, *const c_void) -> i8
    )
    .map_or(0, |f| f(a, b))
}

pub unsafe extern "win64" fn ucal_getType(cal: *const c_void, status: *mut i32) -> *const c_char {
    checked(status, |err| {
        require(valid_calendar(cal))?;
        let f = date_sym!(
            "ucal_getType",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *const c_char
        );
        Ok(f(cal, err))
    })
}

type LocaleByType = unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const c_char;

pub unsafe extern "win64" fn ucal_getLocaleByType(
    cal: *const c_void,
    kind: i32,
    status: *mut i32,
) -> *const c_char {
    checked(status, |err| {
        require(valid_calendar(cal) && matches!(kind, 0 | 1))?;
        Ok(date_sym!("ucal_getLocaleByType", LocaleByType)(
            cal, kind, err,
        ))
    })
}

pub unsafe extern "win64" fn ucal_getLimit(
    cal: *const c_void,
    field: i32,
    kind: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(
            valid_calendar(cal)
                && (0..UCAL_FIELD_COUNT).contains(&field)
                && (0..=5).contains(&kind),
        )?;
        let f = date_sym!(
            "ucal_getLimit",
            unsafe extern "C" fn(*const c_void, i32, i32, *mut i32) -> i32
        );
        Ok(f(cal, field, kind, err))
    })
}

pub unsafe extern "win64" fn ucal_getDayOfWeekType(
    cal: *const c_void,
    day: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        require(valid_calendar(cal) && (1..=7).contains(&day))?;
        let f = date_sym!(
            "ucal_getDayOfWeekType",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
        );
        Ok(f(cal, day, err))
    })
}

pub unsafe extern "win64" fn ucal_getWeekendTransition(
    cal: *const c_void,
    day: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        require(valid_calendar(cal) && (1..=7).contains(&day))?;
        let f = date_sym!(
            "ucal_getWeekendTransition",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32
        );
        Ok(f(cal, day, err))
    })
}

pub unsafe extern "win64" fn ucal_openTimeZones(status: *mut i32) -> *mut c_void {
    checked(status, |err| {
        let f = date_sym!(
            "ucal_openTimeZones",
            unsafe extern "C" fn(*mut i32) -> *mut c_void
        );
        Ok(register_enum(f(err), *err))
    })
}

pub unsafe extern "win64" fn ucal_openCountryTimeZones(
    country: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        // NULL selects zones not affiliated with a country.
        let f = date_sym!(
            "ucal_openCountryTimeZones",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        );
        Ok(register_enum(f(optional_name(country)?, err), *err))
    })
}

pub unsafe extern "win64" fn ucal_openTimeZoneIDEnumeration(
    zone_type: i32,
    region: *const c_char,
    raw_offset: *const i32,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        require((0..=2).contains(&zone_type))?;
        let f = date_sym!(
            "ucal_openTimeZoneIDEnumeration",
            unsafe extern "C" fn(i32, *const c_char, *const i32, *mut i32) -> *mut c_void
        );
        require(raw_offset.is_null() || text_span(raw_offset, 1, false))?;
        let offset = (!raw_offset.is_null()).then(|| raw_offset.read_unaligned());
        Ok(register_enum(
            f(
                zone_type,
                optional_name(region)?,
                offset.as_ref().map_or(null(), std::ptr::from_ref),
                err,
            ),
            *err,
        ))
    })
}

pub unsafe extern "win64" fn ucal_getKeywordValuesForLocale(
    keyword: *const c_char,
    locale: *const c_char,
    commonly_used: i8,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        checked_text_len(keyword, -1)?;
        let locale = locale::optional_locale(locale)?;
        let f = date_sym!(
            "ucal_getKeywordValuesForLocale",
            unsafe extern "C" fn(*const c_char, *const c_char, i8, *mut i32) -> *mut c_void
        );
        Ok(register_enum(f(keyword, locale, commonly_used, err), *err))
    })
}

pub unsafe extern "win64" fn ucal_getDSTSavings(id: *const u16, status: *mut i32) -> i32 {
    checked(status, |err| {
        let f = date_sym!(
            "ucal_getDSTSavings",
            unsafe extern "C" fn(*const u16, *mut i32) -> i32
        );
        let id = input(id, -1)?;
        Ok(f(id.as_ptr(), err))
    })
}

pub unsafe extern "win64" fn ucal_getHostTimeZone(
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let f = date_sym!(
            "ucal_getHostTimeZone",
            unsafe extern "C" fn(*mut u16, i32, *mut i32) -> i32
        );
        output(result, cap, |out| f(out, cap, err))
    })
}

type GetTimeZone = unsafe extern "C" fn(*const c_void, *mut u16, i32, *mut i32) -> i32;

pub unsafe extern "win64" fn ucal_getTimeZoneID(
    cal: *const c_void,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        require(valid_calendar(cal))?;
        let f = date_sym!("ucal_getTimeZoneID", GetTimeZone);
        output(result, cap, |out| f(cal, out, cap, err))
    })
}

pub unsafe extern "win64" fn ucal_getTimeZoneDisplayName(
    cal: *const c_void,
    kind: i32,
    locale: *const c_char,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_calendar(cal) && (0..=3).contains(&kind))?;
        let locale = locale::optional_locale(locale)?;
        let f = date_sym!(
            "ucal_getTimeZoneDisplayName",
            unsafe extern "C" fn(*const c_void, i32, *const c_char, *mut u16, i32, *mut i32) -> i32
        );
        output(result, cap, |out| f(cal, kind, locale, out, cap, err))
    })
}

pub unsafe extern "win64" fn ucal_getCanonicalTimeZoneID(
    id: *const u16,
    len: i32,
    result: *mut u16,
    cap: i32,
    is_system: *mut i8,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let f = date_sym!(
            "ucal_getCanonicalTimeZoneID",
            unsafe extern "C" fn(*const u16, i32, *mut u16, i32, *mut i8, *mut i32) -> i32
        );
        optional_out(is_system)?;
        // This API explicitly disallows a preflight and clears the
        // optional system-ID flag on an invalid input or destination.
        if id.is_null() || len == 0 || result.is_null() || cap <= 0 {
            if !is_system.is_null() {
                is_system.write_unaligned(0);
            }
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let id = input(id, len)?;
        let mut system = 0;
        let n = output(result, cap, |out| {
            f(id.as_ptr(), len, out, cap, &mut system, err)
        })?;
        if !is_system.is_null() {
            is_system.write_unaligned(system);
        }
        Ok(n)
    })
}

pub unsafe extern "win64" fn ucal_getWindowsTimeZoneID(
    id: *const u16,
    len: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let f = date_sym!(
            "ucal_getWindowsTimeZoneID",
            unsafe extern "C" fn(*const u16, i32, *mut u16, i32, *mut i32) -> i32
        );
        let id = input(id, len)?;
        output(result, cap, |out| f(id.as_ptr(), len, out, cap, err))
    })
}

pub unsafe extern "win64" fn ucal_getTimeZoneIDForWindowsID(
    windows_id: *const u16,
    len: i32,
    region: *const c_char,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let f = date_sym!(
            "ucal_getTimeZoneIDForWindowsID",
            unsafe extern "C" fn(*const u16, i32, *const c_char, *mut u16, i32, *mut i32) -> i32
        );
        let id = input(windows_id, len)?;
        let region = optional_name(region)?;
        output(result, cap, |out| {
            f(id.as_ptr(), len, region, out, cap, err)
        })
    })
}

pub unsafe extern "win64" fn ucal_getTimeZoneTransitionDate(
    cal: *const c_void,
    kind: i32,
    transition: *mut f64,
    status: *mut i32,
) -> i8 {
    checked(status, |err| {
        require(valid_calendar(cal) && (0..=3).contains(&kind) && text_span(transition, 1, true))?;
        let f = date_sym!(
            "ucal_getTimeZoneTransitionDate",
            unsafe extern "C" fn(*const c_void, i32, *mut f64, *mut i32) -> i8
        );
        let mut millis = 0.0;
        let found = f(cal, kind, &mut millis, err);
        if found != 0 && !u_failure(*err) {
            transition.write_unaligned(millis);
        }
        Ok(found)
    })
}

fn time_option(opt: i32) -> bool {
    matches!(opt, 0x04 | 0x05 | 0x07 | 0x0c | 0x0d | 0x0f)
}

pub unsafe extern "win64" fn ucal_getTimeZoneOffsetFromLocal(
    cal: *const c_void,
    non_existing: i32,
    duplicated: i32,
    raw_offset: *mut i32,
    dst_offset: *mut i32,
    status: *mut i32,
) {
    checked(status, |err| {
        require(
            valid_calendar(cal)
                && time_option(non_existing)
                && time_option(duplicated)
                && text_span(raw_offset, 1, true)
                && text_span(dst_offset, 1, true),
        )?;
        let f = date_sym!(
            "ucal_getTimeZoneOffsetFromLocal",
            unsafe extern "C" fn(*const c_void, i32, i32, *mut i32, *mut i32, *mut i32)
        );
        let (mut raw, mut dst) = (0, 0);
        f(cal, non_existing, duplicated, &mut raw, &mut dst, err);
        if !u_failure(*err) {
            raw_offset.write_unaligned(raw);
            dst_offset.write_unaligned(dst);
        }
        Ok(())
    })
}

// The Apple ICU default is shared with unrelated host frameworks. Keep the
// Windows ICU default inside the runtime and resolve it when opening a new
// calendar/formatter or explicitly resetting a calendar's zone. Existing
// objects keep their original time zone.
static DEFAULT_ZONE: Mutex<Option<Vec<u16>>> = Mutex::new(None);

pub(super) fn default_zone() -> Option<Vec<u16>> {
    DEFAULT_ZONE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

// Null selects the guest default, while a non-null empty ID must
// remain an explicit zero-length string in ICU.
pub(super) unsafe fn zone_input(id: *const u16, len: i32) -> DateResult<Option<Vec<u16>>> {
    if id.is_null() {
        Ok(default_zone())
    } else {
        let mut units = input(id, len)?;
        units.pop();
        Ok(Some(units))
    }
}

unsafe fn resolve_zone(zone: &[u16], err: &mut i32) -> DateResult<Vec<u16>> {
    let open = date_sym!(
        "ucal_open",
        unsafe extern "C" fn(*const u16, i32, *const c_char, i32, *mut i32) -> *mut c_void
    );
    let close = date_sym!("ucal_close", Close);
    let get = date_sym!("ucal_getTimeZoneID", GetTimeZone);

    // A temporary native calendar resolves custom offsets and unknown IDs
    // using exactly the same ICU rules as the calendars returned to guests.
    let cal = open(zone.as_ptr(), -1, null(), 1, err);
    if cal.is_null() {
        return Err(if u_failure(*err) {
            *err
        } else {
            U_MEMORY_ALLOCATION_ERROR
        });
    }
    let resolved = (|| {
        let mut probe = *err;
        let n = get(cal, null_mut(), 0, &mut probe);
        if u_failure(probe) && probe != U_BUFFER_OVERFLOW_ERROR {
            return Err(probe);
        }
        require((0..MAX_UNITS).contains(&n))?;
        let mut units = Vec::new();
        units
            .try_reserve_exact(n as usize + 1)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        units.resize(n as usize + 1, 0u16);
        let written = get(cal, units.as_mut_ptr(), n + 1, err);
        if u_failure(*err) {
            return Err(*err);
        }
        if written != n {
            return Err(U_INTERNAL_PROGRAM_ERROR);
        }
        units.truncate(n as usize);
        Ok(units)
    })();
    close(cal);
    resolved
}

pub unsafe extern "win64" fn ucal_setDefaultTimeZone(id: *const u16, status: *mut i32) {
    checked(status, |err| {
        let zone = input(id, -1)?;
        let resolved = resolve_zone(&zone, err)?;
        *DEFAULT_ZONE.lock().unwrap_or_else(|e| e.into_inner()) = Some(resolved);
        Ok(())
    })
}

pub unsafe extern "win64" fn ucal_setTimeZone(
    cal: *mut c_void,
    id: *const u16,
    len: i32,
    status: *mut i32,
) {
    checked(status, |err| {
        require(owned_calendar(cal))?;
        let f = date_sym!(
            "ucal_setTimeZone",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32)
        );
        if id.is_null() {
            if let Some(zone) = default_zone() {
                f(cal, zone.as_ptr(), zone.len() as i32, err);
            } else {
                f(cal, null(), 0, err);
            }
        } else {
            let zone = input(id, len)?;
            f(cal, zone.as_ptr(), len, err);
        }
        Ok(())
    })
}

// Date formats. The Win64 ABI shim narrows UBool and UChar arguments
// before they are forwarded to native ICU.

pub unsafe extern "win64" fn udat_countAvailable() -> i32 {
    icu_sym!("udat_countAvailable", unsafe extern "C" fn() -> i32).map_or(0, |f| f())
}

pub unsafe extern "win64" fn udat_getAvailable(index: i32) -> *const c_char {
    if !(0..udat_countAvailable()).contains(&index) {
        return null();
    }
    icu_sym!(
        "udat_getAvailable",
        unsafe extern "C" fn(i32) -> *const c_char
    )
    .map_or(null(), |f| f(index))
}

pub unsafe extern "win64" fn udat_getLocaleByType(
    fmt: *const c_void,
    kind: i32,
    status: *mut i32,
) -> *const c_char {
    checked(status, |err| {
        require(valid_date(fmt) && matches!(kind, 0 | 1))?;
        Ok(date_sym!("udat_getLocaleByType", LocaleByType)(
            fmt, kind, err,
        ))
    })
}

pub unsafe extern "win64" fn udat_toCalendarDateField(field: i32) -> i32 {
    // The error sentinel is UCAL_FIELD_COUNT, which has grown in newer ICU.
    // Report the value from the Windows header for unmapped fields.
    let Some(f) = icu_sym!("udat_toCalendarDateField", unsafe extern "C" fn(i32) -> i32) else {
        return UCAL_FIELD_COUNT;
    };
    let mapped = f(field);
    if (0..UCAL_FIELD_COUNT).contains(&mapped) {
        mapped
    } else {
        UCAL_FIELD_COUNT
    }
}

pub unsafe extern "win64" fn udat_isLenient(fmt: *const c_void) -> i8 {
    if !valid_date(fmt) {
        return 0;
    }
    icu_sym!("udat_isLenient", unsafe extern "C" fn(*const c_void) -> i8).map_or(0, |f| f(fmt))
}

pub unsafe extern "win64" fn udat_setLenient(fmt: *mut c_void, lenient: i8) {
    if !valid_date(fmt) {
        return;
    }
    if let Some(f) = icu_sym!("udat_setLenient", unsafe extern "C" fn(*mut c_void, i8)) {
        f(fmt, lenient);
    }
}

pub unsafe extern "win64" fn udat_getBooleanAttribute(
    fmt: *const c_void,
    attr: i32,
    status: *mut i32,
) -> i8 {
    checked(status, |err| {
        require(valid_date(fmt) && (0..4).contains(&attr))?;
        let f = date_sym!(
            "udat_getBooleanAttribute",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i8
        );
        Ok(f(fmt, attr, err))
    })
}

pub unsafe extern "win64" fn udat_setBooleanAttribute(
    fmt: *mut c_void,
    attr: i32,
    value: i8,
    status: *mut i32,
) {
    checked(status, |err| {
        require(valid_date(fmt) && (0..4).contains(&attr))?;
        let f = date_sym!(
            "udat_setBooleanAttribute",
            unsafe extern "C" fn(*mut c_void, i32, i8, *mut i32)
        );
        Ok(f(fmt, attr, value, err))
    })
}

type GetContext = unsafe extern "C" fn(*const c_void, i32, *mut i32) -> i32;
type SetContext = unsafe extern "C" fn(*mut c_void, i32, *mut i32);

pub unsafe extern "win64" fn udat_getContext(
    fmt: *const c_void,
    kind: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        require(valid_date(fmt))?;
        Ok(date_sym!("udat_getContext", GetContext)(fmt, kind, err))
    })
}

pub unsafe extern "win64" fn udat_setContext(fmt: *mut c_void, context: i32, status: *mut i32) {
    checked(status, |err| {
        require(valid_date(fmt))?;
        Ok(date_sym!("udat_setContext", SetContext)(fmt, context, err))
    })
}

// These operations are only supported for SimpleDateFormat. The
// two-digit-year getter performs the same native type check without
// mutating the formatter or transferring ownership of any arguments.
unsafe fn require_simple_date(fmt: *const c_void) -> DateResult<()> {
    require(valid_date(fmt))?;
    let check = date_sym!(
        "udat_get2DigitYearStart",
        unsafe extern "C" fn(*const c_void, *mut i32) -> f64
    );
    let mut status = 0;
    check(fmt, &mut status);
    if u_failure(status) {
        Err(status)
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn udat_setSymbols(
    fmt: *mut c_void,
    kind: i32,
    index: i32,
    value: *mut u16,
    len: i32,
    status: *mut i32,
) {
    checked(status, |err| {
        require_simple_date(fmt)?;
        require(!value.is_null())?;
        if !(0..=27).contains(&kind) || matches!(kind, 22 | 24 | 25 | 27) {
            // Only abbreviated cyclic years and zodiac names have setters.
            return Err(U_UNSUPPORTED_ERROR);
        }
        // UDAT_LOCALIZED_CHARS sets the entire character map.
        let index = if kind == 6 { 0 } else { index };
        let f = date_sym!(
            "udat_setSymbols",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut u16, i32, *mut i32)
        );
        let count = date_sym!(
            "udat_countSymbols",
            unsafe extern "C" fn(*const c_void, i32) -> i32
        );
        if !(0..count(fmt, kind)).contains(&index) {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        let mut value = input(value, len)?;
        Ok(f(fmt, kind, index, value.as_mut_ptr(), len, err))
    })
}

pub unsafe extern "win64" fn udat_getNumberFormatForField(
    fmt: *const c_void,
    field: u16,
) -> *const c_void {
    if !valid_date(fmt) {
        return null();
    }
    let Some(f) = icu_sym!(
        "udat_getNumberFormatForField",
        unsafe extern "C" fn(*const c_void, u16) -> *const c_void
    ) else {
        return null();
    };
    borrow_number(fmt, f(fmt, field))
}

pub unsafe extern "win64" fn udat_adoptNumberFormat(fmt: *mut c_void, number: *mut c_void) {
    if !valid_date(fmt) || !owned_number(number) {
        return;
    }
    let Some(f) = icu_sym!(
        "udat_adoptNumberFormat",
        unsafe extern "C" fn(*mut c_void, *mut c_void)
    ) else {
        // Keep ownership with the caller if the host lacks this API.
        return;
    };
    if take_number(number) {
        forget_borrowed_numbers(fmt);
        f(fmt, number);
    }
}

pub unsafe extern "win64" fn udat_adoptNumberFormatForFields(
    fmt: *mut c_void,
    fields: *const u16,
    number: *mut c_void,
    status: *mut i32,
) {
    checked(status, |err| {
        // ICU returns before it consumes the number on a relative
        // formatter. Check its type before removing guest ownership.
        require_simple_date(fmt)?;
        let f = date_sym!(
            "udat_adoptNumberFormatForFields",
            unsafe extern "C" fn(*mut c_void, *const u16, *mut c_void, *mut i32)
        );
        let fields = input(fields, -1)?;
        require(take_number(number))?;
        forget_borrowed_numbers(fmt);
        Ok(f(fmt, fields.as_ptr(), number, err))
    })
}

pub unsafe extern "win64" fn udat_formatCalendar(
    fmt: *const c_void,
    cal: *mut c_void,
    result: *mut u16,
    cap: i32,
    position: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_date(fmt) && owned_calendar(cal))?;
        optional_out(position)?;
        let f = date_sym!(
            "udat_formatCalendar",
            unsafe extern "C" fn(
                *const c_void,
                *mut c_void,
                *mut u16,
                i32,
                *mut UFieldPosition,
                *mut i32,
            ) -> i32
        );
        output(result, cap, |out| {
            field_position(position, |pos| f(fmt, cal, out, cap, pos, err))
        })
    })
}

pub unsafe extern "win64" fn udat_formatCalendarForFields(
    fmt: *const c_void,
    cal: *mut c_void,
    result: *mut u16,
    cap: i32,
    iter: *mut c_void,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_date(fmt) && owned_calendar(cal))?;
        let f = date_sym!(
            "udat_formatCalendarForFields",
            unsafe extern "C" fn(
                *const c_void,
                *mut c_void,
                *mut u16,
                i32,
                *mut c_void,
                *mut i32,
            ) -> i32
        );
        numbers::with_field_iterator(iter, || {
            output(result, cap, |out| f(fmt, cal, out, cap, iter, err))
        })
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?
    })
}

pub(super) unsafe extern "win64" fn udat_formatForFields(
    fmt: *const c_void,
    date: f64,
    result: *mut u16,
    cap: i32,
    iter: *mut c_void,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        require(valid_date(fmt))?;
        let f = date_sym!(
            "udat_formatForFields",
            unsafe extern "C" fn(*const c_void, f64, *mut u16, i32, *mut c_void, *mut i32) -> i32
        );
        numbers::with_field_iterator(iter, || {
            output(result, cap, |out| f(fmt, date, out, cap, iter, err))
        })
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?
    })
}
crate::win64_bridge!(fn udat_formatForFields(*const c_void, f64, *mut u16, i32, *mut c_void, *mut i32) -> i32);

// Both date parsers treat the parse offset as an optional in/out
// parameter. ICU writes the failure position even on a parse error.
pub(super) unsafe fn parse_text<T>(
    text: *const u16,
    len: i32,
    position: *mut i32,
    parse: impl FnOnce(*const u16, i32, *mut i32) -> T,
) -> DateResult<T> {
    optional_out(position)?;
    let text = input(text, len)?;
    if position.is_null() {
        return Ok(parse(text.as_ptr(), len, null_mut()));
    }
    let mut pos = position.read_unaligned();
    require((0..text.len() as i32).contains(&pos))?;
    let result = parse(text.as_ptr(), len, &mut pos);
    position.write_unaligned(pos);
    Ok(result)
}

pub unsafe extern "win64" fn udat_parseCalendar(
    fmt: *const c_void,
    cal: *mut c_void,
    text: *const u16,
    len: i32,
    position: *mut i32,
    status: *mut i32,
) {
    checked(status, |err| {
        require(valid_date(fmt) && owned_calendar(cal))?;
        let f = date_sym!(
            "udat_parseCalendar",
            unsafe extern "C" fn(*const c_void, *mut c_void, *const u16, i32, *mut i32, *mut i32)
        );
        parse_text(text, len, position, |units, n, pos| {
            f(fmt, cal, units, n, pos, err)
        })
    })
}

// Date/time pattern generation.

pub unsafe extern "win64" fn udatpg_open(locale: *const c_char, status: *mut i32) -> *mut c_void {
    checked(status, |err| {
        let f = date_sym!(
            "udatpg_open",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        );
        let close = date_sym!("udatpg_close", Close);
        own(
            f(locale::optional_locale(locale)?, err),
            Kind::Pattern,
            *err,
            close,
        )
    })
}

pub unsafe extern "win64" fn udatpg_openEmpty(status: *mut i32) -> *mut c_void {
    checked(status, |err| {
        let f = date_sym!(
            "udatpg_openEmpty",
            unsafe extern "C" fn(*mut i32) -> *mut c_void
        );
        let close = date_sym!("udatpg_close", Close);
        own(f(err), Kind::Pattern, *err, close)
    })
}

pub unsafe extern "win64" fn udatpg_clone(
    generator: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        let f = date_sym!(
            "udatpg_clone",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        );
        let close = date_sym!("udatpg_close", Close);
        let clone = {
            let _guard = acquire(&[(generator, Kind::Pattern)])?;
            f(generator, err)
        };
        own(clone, Kind::Pattern, *err, close)
    })
}

pub unsafe extern "win64" fn udatpg_close(generator: *mut c_void) {
    release(generator, Kind::Pattern, icu_sym!("udatpg_close", Close))
}

pub unsafe extern "win64" fn udatpg_getDefaultHourCycle(
    generator: *const c_void,
    status: *mut i32,
) -> i32 {
    // ICU returns UDAT_HOUR_CYCLE_23 when status was already an error.
    with_status(status, 2, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!(
            "udatpg_getDefaultHourCycle",
            unsafe extern "C" fn(*const c_void, *mut i32) -> i32
        );
        Ok(f(generator, err))
    })
}

pub unsafe extern "win64" fn udatpg_getFieldDisplayName(
    generator: *const c_void,
    field: i32,
    width: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        require((0..UDATPG_FIELD_COUNT).contains(&field) && (0..=2).contains(&width))?;
        let f = date_sym!(
            "udatpg_getFieldDisplayName",
            unsafe extern "C" fn(*const c_void, i32, i32, *mut u16, i32, *mut i32) -> i32
        );
        output(result, cap, |out| f(generator, field, width, out, cap, err))
    })
}

type PatternTransform =
    unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32;

pub unsafe extern "win64" fn udatpg_getSkeleton(
    generator: *mut c_void,
    pattern: *const u16,
    len: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        // ICU explicitly permits NULL for this unused generator parameter.
        let _guard = (!generator.is_null())
            .then(|| acquire(&[(generator, Kind::Pattern)]))
            .transpose()?;
        let f = date_sym!("udatpg_getSkeleton", PatternTransform);
        let pattern = input(pattern, len)?;
        output(result, cap, |out| {
            f(generator, pattern.as_ptr(), len, out, cap, err)
        })
    })
}

pub unsafe extern "win64" fn udatpg_getBaseSkeleton(
    generator: *mut c_void,
    pattern: *const u16,
    len: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = (!generator.is_null())
            .then(|| acquire(&[(generator, Kind::Pattern)]))
            .transpose()?;
        let f = date_sym!("udatpg_getBaseSkeleton", PatternTransform);
        let pattern = input(pattern, len)?;
        output(result, cap, |out| {
            f(generator, pattern.as_ptr(), len, out, cap, err)
        })
    })
}

pub unsafe extern "win64" fn udatpg_getBestPattern(
    generator: *mut c_void,
    skeleton: *const u16,
    len: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!("udatpg_getBestPattern", PatternTransform);
        let skeleton = input(skeleton, len)?;
        output(result, cap, |out| {
            f(generator, skeleton.as_ptr(), len, out, cap, err)
        })
    })
}

pub unsafe extern "win64" fn udatpg_getBestPatternWithOptions(
    generator: *mut c_void,
    skeleton: *const u16,
    len: i32,
    options: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!(
            "udatpg_getBestPatternWithOptions",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, i32, *mut u16, i32, *mut i32) -> i32
        );
        let skeleton = input(skeleton, len)?;
        output(result, cap, |out| {
            f(generator, skeleton.as_ptr(), len, options, out, cap, err)
        })
    })
}

pub unsafe extern "win64" fn udatpg_replaceFieldTypes(
    generator: *mut c_void,
    pattern: *const u16,
    pattern_len: i32,
    skeleton: *const u16,
    skeleton_len: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!(
            "udatpg_replaceFieldTypes",
            unsafe extern "C" fn(
                *mut c_void,
                *const u16,
                i32,
                *const u16,
                i32,
                *mut u16,
                i32,
                *mut i32,
            ) -> i32
        );
        let pattern = input(pattern, pattern_len)?;
        let skeleton = input(skeleton, skeleton_len)?;
        output(result, cap, |out| {
            f(
                generator,
                pattern.as_ptr(),
                pattern_len,
                skeleton.as_ptr(),
                skeleton_len,
                out,
                cap,
                err,
            )
        })
    })
}

pub unsafe extern "win64" fn udatpg_replaceFieldTypesWithOptions(
    generator: *mut c_void,
    pattern: *const u16,
    pattern_len: i32,
    skeleton: *const u16,
    skeleton_len: i32,
    options: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!(
            "udatpg_replaceFieldTypesWithOptions",
            unsafe extern "C" fn(
                *mut c_void,
                *const u16,
                i32,
                *const u16,
                i32,
                i32,
                *mut u16,
                i32,
                *mut i32,
            ) -> i32
        );
        let pattern = input(pattern, pattern_len)?;
        let skeleton = input(skeleton, skeleton_len)?;
        output(result, cap, |out| {
            f(
                generator,
                pattern.as_ptr(),
                pattern_len,
                skeleton.as_ptr(),
                skeleton_len,
                options,
                out,
                cap,
                err,
            )
        })
    })
}

pub unsafe extern "win64" fn udatpg_addPattern(
    generator: *mut c_void,
    pattern: *const u16,
    len: i32,
    replace: i8,
    conflict: *mut u16,
    cap: i32,
    conflict_len: *mut i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!(
            "udatpg_addPattern",
            unsafe extern "C" fn(
                *mut c_void,
                *const u16,
                i32,
                i8,
                *mut u16,
                i32,
                *mut i32,
                *mut i32,
            ) -> i32
        );
        let pattern = input(pattern, len)?;
        optional_out(conflict_len)?;
        let mut kind = 0;
        let n = output(conflict, cap, |out| {
            let mut n = 0;
            kind = f(
                generator,
                pattern.as_ptr(),
                len,
                replace,
                out,
                cap,
                &mut n,
                err,
            );
            n
        })?;
        if !conflict_len.is_null() && (!u_failure(*err) || *err == U_BUFFER_OVERFLOW_ERROR) {
            conflict_len.write_unaligned(n);
        }
        Ok(kind)
    })
}

type OpenSkeletons = unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void;

pub unsafe extern "win64" fn udatpg_openSkeletons(
    generator: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!("udatpg_openSkeletons", OpenSkeletons);
        Ok(register_enum(f(generator, err), *err))
    })
}

pub unsafe extern "win64" fn udatpg_openBaseSkeletons(
    generator: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        let _guard = acquire(&[(generator, Kind::Pattern)])?;
        let f = date_sym!("udatpg_openBaseSkeletons", OpenSkeletons);
        Ok(register_enum(f(generator, err), *err))
    })
}

// The returned UChar strings are borrowed directly from the generator.
// Only the length is an output value stored at a guest address.
unsafe fn borrowed_text(len: *mut i32, call: impl FnOnce(*mut i32) -> *const u16) -> *const u16 {
    if optional_out(len).is_err() {
        return null();
    }
    let mut n = 0;
    let ptr = call(&mut n);
    if !len.is_null() {
        len.write_unaligned(n);
    }
    ptr
}

pub unsafe extern "win64" fn udatpg_getPatternForSkeleton(
    generator: *const c_void,
    skeleton: *const u16,
    len: i32,
    pattern_len: *mut i32,
) -> *const u16 {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return null();
    };
    let Ok(skeleton) = input(skeleton, len) else {
        return null();
    };
    let Some(f) = icu_sym!(
        "udatpg_getPatternForSkeleton",
        unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> *const u16
    ) else {
        return null();
    };
    borrowed_text(pattern_len, |n| f(generator, skeleton.as_ptr(), len, n))
}

type GetAppend = unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const u16;
type SetAppend = unsafe extern "C" fn(*mut c_void, i32, *const u16, i32);
type GetPatternText = unsafe extern "C" fn(*const c_void, *mut i32) -> *const u16;

pub unsafe extern "win64" fn udatpg_getAppendItemFormat(
    generator: *const c_void,
    field: i32,
    len: *mut i32,
) -> *const u16 {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return null();
    };
    if !(0..UDATPG_FIELD_COUNT).contains(&field) {
        return null();
    }
    let Some(f) = icu_sym!("udatpg_getAppendItemFormat", GetAppend) else {
        return null();
    };
    borrowed_text(len, |n| f(generator, field, n))
}

pub unsafe extern "win64" fn udatpg_getAppendItemName(
    generator: *const c_void,
    field: i32,
    len: *mut i32,
) -> *const u16 {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return null();
    };
    if !(0..UDATPG_FIELD_COUNT).contains(&field) {
        return null();
    }
    let Some(f) = icu_sym!("udatpg_getAppendItemName", GetAppend) else {
        return null();
    };
    borrowed_text(len, |n| f(generator, field, n))
}

pub unsafe extern "win64" fn udatpg_setAppendItemFormat(
    generator: *mut c_void,
    field: i32,
    value: *const u16,
    len: i32,
) {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return;
    };
    if !(0..UDATPG_FIELD_COUNT).contains(&field) {
        return;
    }
    let Ok(value) = input(value, len) else { return };
    if let Some(f) = icu_sym!("udatpg_setAppendItemFormat", SetAppend) {
        f(generator, field, value.as_ptr(), len);
    }
}

pub unsafe extern "win64" fn udatpg_setAppendItemName(
    generator: *mut c_void,
    field: i32,
    value: *const u16,
    len: i32,
) {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return;
    };
    if !(0..UDATPG_FIELD_COUNT).contains(&field) {
        return;
    }
    let Ok(value) = input(value, len) else { return };
    if let Some(f) = icu_sym!("udatpg_setAppendItemName", SetAppend) {
        f(generator, field, value.as_ptr(), len);
    }
}

pub unsafe extern "win64" fn udatpg_getDateTimeFormat(
    generator: *const c_void,
    len: *mut i32,
) -> *const u16 {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return null();
    };
    let Some(f) = icu_sym!("udatpg_getDateTimeFormat", GetPatternText) else {
        return null();
    };
    borrowed_text(len, |n| f(generator, n))
}

pub unsafe extern "win64" fn udatpg_setDateTimeFormat(
    generator: *const c_void,
    value: *const u16,
    len: i32,
) {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return;
    };
    let Ok(value) = input(value, len) else { return };
    if let Some(f) = icu_sym!(
        "udatpg_setDateTimeFormat",
        unsafe extern "C" fn(*const c_void, *const u16, i32)
    ) {
        f(generator, value.as_ptr(), len);
    }
}

pub unsafe extern "win64" fn udatpg_getDecimal(
    generator: *const c_void,
    len: *mut i32,
) -> *const u16 {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return null();
    };
    let Some(f) = icu_sym!("udatpg_getDecimal", GetPatternText) else {
        return null();
    };
    borrowed_text(len, |n| f(generator, n))
}

pub unsafe extern "win64" fn udatpg_setDecimal(
    generator: *mut c_void,
    value: *const u16,
    len: i32,
) {
    let Ok(_guard) = acquire(&[(generator, Kind::Pattern)]) else {
        return;
    };
    let Ok(value) = input(value, len) else { return };
    if let Some(f) = icu_sym!(
        "udatpg_setDecimal",
        unsafe extern "C" fn(*mut c_void, *const u16, i32)
    ) {
        f(generator, value.as_ptr(), len);
    }
}

// Date intervals and relative dates. A UFormattedValue is an immutable
// view owned by its result. Remove the previous view before reformatting or
// closing, including when the next operation may fail.

type OpenResult = unsafe extern "C" fn(*mut i32) -> *mut c_void;
type AsValue = unsafe extern "C" fn(*const c_void, *mut i32) -> *const c_void;

unsafe fn result_view(
    result: *const c_void,
    kind: Kind,
    err: &mut i32,
    get: AsValue,
) -> DateResult<*const c_void> {
    let _guard = acquire(&[(result, kind)])?;
    let view = get(result, err);
    if u_failure(*err) {
        return Ok(null());
    }
    numbers::register_value(result, view);
    Ok(view)
}

pub unsafe extern "win64" fn udtitvfmt_open(
    locale: *const c_char,
    skeleton: *const u16,
    skeleton_len: i32,
    zone: *const u16,
    zone_len: i32,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        let f = date_sym!(
            "udtitvfmt_open",
            unsafe extern "C" fn(
                *const c_char,
                *const u16,
                i32,
                *const u16,
                i32,
                *mut i32,
            ) -> *mut c_void
        );
        let close = date_sym!("udtitvfmt_close", Close);
        let locale = locale::optional_locale(locale)?;
        let skeleton = input(skeleton, skeleton_len)?;
        require(!zone.is_null() || zone_len == 0)?;
        let zone = zone_input(zone, zone_len)?;
        let (id, n) = zone
            .as_ref()
            .map_or((null(), 0), |z| (z.as_ptr(), z.len() as i32));
        own(
            f(locale, skeleton.as_ptr(), skeleton_len, id, n, err),
            Kind::Interval,
            *err,
            close,
        )
    })
}

pub unsafe extern "win64" fn udtitvfmt_close(fmt: *mut c_void) {
    release(fmt, Kind::Interval, icu_sym!("udtitvfmt_close", Close))
}

pub unsafe extern "win64" fn udtitvfmt_setContext(
    fmt: *mut c_void,
    context: i32,
    status: *mut i32,
) {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Interval)])?;
        Ok(date_sym!("udtitvfmt_setContext", SetContext)(
            fmt, context, err,
        ))
    })
}

pub unsafe extern "win64" fn udtitvfmt_getContext(
    fmt: *const c_void,
    kind: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Interval)])?;
        Ok(date_sym!("udtitvfmt_getContext", GetContext)(
            fmt, kind, err,
        ))
    })
}

pub unsafe extern "win64" fn udtitvfmt_openResult(status: *mut i32) -> *mut c_void {
    checked(status, |err| {
        let f = date_sym!("udtitvfmt_openResult", OpenResult);
        let close = date_sym!("udtitvfmt_closeResult", Close);
        own(f(err), Kind::IntervalResult, *err, close)
    })
}

pub unsafe extern "win64" fn udtitvfmt_closeResult(result: *mut c_void) {
    release(
        result,
        Kind::IntervalResult,
        icu_sym!("udtitvfmt_closeResult", Close),
    )
}

pub unsafe extern "win64" fn udtitvfmt_resultAsValue(
    result: *const c_void,
    status: *mut i32,
) -> *const c_void {
    checked(status, |err| {
        result_view(
            result,
            Kind::IntervalResult,
            err,
            date_sym!("udtitvfmt_resultAsValue", AsValue),
        )
    })
}

pub(super) unsafe extern "win64" fn udtitvfmt_format(
    fmt: *const c_void,
    from: f64,
    to: f64,
    result: *mut u16,
    cap: i32,
    position: *mut UFieldPosition,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        let _guard = acquire(&[(fmt, Kind::Interval)])?;
        // Unlike udat_formatCalendar, the interval API returns zero on
        // an invalid output buffer, and -1 on an incoming failure.
        if cap < 0 || (result.is_null() && cap != 0) {
            *err = U_ILLEGAL_ARGUMENT_ERROR;
            return Ok(0);
        }
        optional_out(position)?;
        let f = date_sym!(
            "udtitvfmt_format",
            unsafe extern "C" fn(
                *const c_void,
                f64,
                f64,
                *mut u16,
                i32,
                *mut UFieldPosition,
                *mut i32,
            ) -> i32
        );
        output(result, cap, |out| {
            field_position(position, |pos| f(fmt, from, to, out, cap, pos, err))
        })
    })
}
crate::win64_bridge!(fn udtitvfmt_format(*const c_void, f64, f64, *mut u16, i32, *mut UFieldPosition, *mut i32) -> i32);

pub(super) unsafe extern "win64" fn udtitvfmt_formatToResult(
    fmt: *const c_void,
    from: f64,
    to: f64,
    result: *mut c_void,
    status: *mut i32,
) {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Interval), (result, Kind::IntervalResult)])?;
        let f = date_sym!(
            "udtitvfmt_formatToResult",
            unsafe extern "C" fn(*const c_void, f64, f64, *mut c_void, *mut i32)
        );
        numbers::forget_value(result);
        Ok(f(fmt, from, to, result, err))
    })
}
crate::win64_bridge!(fn udtitvfmt_formatToResult(*const c_void, f64, f64, *mut c_void, *mut i32) -> ());

pub unsafe extern "win64" fn ureldatefmt_open(
    locale: *const c_char,
    number: *mut c_void,
    width: i32,
    context: i32,
    status: *mut i32,
) -> *mut c_void {
    checked(status, |err| {
        require((0..=2).contains(&width))?;
        let f = date_sym!(
            "ureldatefmt_open",
            unsafe extern "C" fn(*const c_char, *mut c_void, i32, i32, *mut i32) -> *mut c_void
        );
        let close = date_sym!("ureldatefmt_close", Close);
        let locale = locale::optional_locale(locale)?;
        // If supplied, ownership of the number formatter passes to ICU.
        require(number.is_null() || take_number(number))?;
        own(
            f(locale, number, width, context, err),
            Kind::Relative,
            *err,
            close,
        )
    })
}

pub unsafe extern "win64" fn ureldatefmt_close(fmt: *mut c_void) {
    release(fmt, Kind::Relative, icu_sym!("ureldatefmt_close", Close))
}

pub unsafe extern "win64" fn ureldatefmt_openResult(status: *mut i32) -> *mut c_void {
    checked(status, |err| {
        let f = date_sym!("ureldatefmt_openResult", OpenResult);
        let close = date_sym!("ureldatefmt_closeResult", Close);
        own(f(err), Kind::RelativeResult, *err, close)
    })
}

pub unsafe extern "win64" fn ureldatefmt_closeResult(result: *mut c_void) {
    release(
        result,
        Kind::RelativeResult,
        icu_sym!("ureldatefmt_closeResult", Close),
    )
}

pub unsafe extern "win64" fn ureldatefmt_resultAsValue(
    result: *const c_void,
    status: *mut i32,
) -> *const c_void {
    checked(status, |err| {
        result_view(
            result,
            Kind::RelativeResult,
            err,
            date_sym!("ureldatefmt_resultAsValue", AsValue),
        )
    })
}

pub unsafe extern "win64" fn ureldatefmt_combineDateAndTime(
    fmt: *const c_void,
    date: *const u16,
    date_len: i32,
    time: *const u16,
    time_len: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Relative)])?;
        let f = date_sym!(
            "ureldatefmt_combineDateAndTime",
            unsafe extern "C" fn(
                *const c_void,
                *const u16,
                i32,
                *const u16,
                i32,
                *mut u16,
                i32,
                *mut i32,
            ) -> i32
        );
        let date = input(date, date_len)?;
        let time = input(time, time_len)?;
        output(result, cap, |out| {
            f(
                fmt,
                date.as_ptr(),
                date_len,
                time.as_ptr(),
                time_len,
                out,
                cap,
                err,
            )
        })
    })
}

type FormatRelative = unsafe extern "C" fn(*const c_void, f64, i32, *mut u16, i32, *mut i32) -> i32;
type FormatRelativeResult = unsafe extern "C" fn(*const c_void, f64, i32, *mut c_void, *mut i32);

pub(super) unsafe extern "win64" fn ureldatefmt_format(
    fmt: *const c_void,
    offset: f64,
    unit: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Relative)])?;
        require((0..=14).contains(&unit))?;
        let f = date_sym!("ureldatefmt_format", FormatRelative);
        output(result, cap, |out| f(fmt, offset, unit, out, cap, err))
    })
}
crate::win64_bridge!(fn ureldatefmt_format(*const c_void, f64, i32, *mut u16, i32, *mut i32) -> i32);

pub(super) unsafe extern "win64" fn ureldatefmt_formatNumeric(
    fmt: *const c_void,
    offset: f64,
    unit: i32,
    result: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Relative)])?;
        require((0..=14).contains(&unit))?;
        let f = date_sym!("ureldatefmt_formatNumeric", FormatRelative);
        output(result, cap, |out| f(fmt, offset, unit, out, cap, err))
    })
}
crate::win64_bridge!(fn ureldatefmt_formatNumeric(*const c_void, f64, i32, *mut u16, i32, *mut i32) -> i32);

pub(super) unsafe extern "win64" fn ureldatefmt_formatToResult(
    fmt: *const c_void,
    offset: f64,
    unit: i32,
    result: *mut c_void,
    status: *mut i32,
) {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Relative), (result, Kind::RelativeResult)])?;
        require((0..=14).contains(&unit))?;
        let f = date_sym!("ureldatefmt_formatToResult", FormatRelativeResult);
        numbers::forget_value(result);
        Ok(f(fmt, offset, unit, result, err))
    })
}
crate::win64_bridge!(fn ureldatefmt_formatToResult(*const c_void, f64, i32, *mut c_void, *mut i32) -> ());

pub(super) unsafe extern "win64" fn ureldatefmt_formatNumericToResult(
    fmt: *const c_void,
    offset: f64,
    unit: i32,
    result: *mut c_void,
    status: *mut i32,
) {
    checked(status, |err| {
        let _guard = acquire(&[(fmt, Kind::Relative), (result, Kind::RelativeResult)])?;
        require((0..=14).contains(&unit))?;
        let f = date_sym!("ureldatefmt_formatNumericToResult", FormatRelativeResult);
        numbers::forget_value(result);
        Ok(f(fmt, offset, unit, result, err))
    })
}
crate::win64_bridge!(fn ureldatefmt_formatNumericToResult(*const c_void, f64, i32, *mut c_void, *mut i32) -> ());

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    // Deliberately offset all guest addresses by a byte. The backing array
    // alignment makes these odd addresses deterministic.
    #[repr(align(8))]
    struct Odd([u8; 260]);

    impl Odd {
        fn new() -> Self {
            Self([0xa5; 260])
        }

        fn ptr<T>(&mut self) -> *mut T {
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }

        fn text(s: &str) -> Self {
            let mut buf = Self::new();
            for (i, u) in s.encode_utf16().chain([0]).enumerate() {
                buf.0[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_ne_bytes());
            }
            buf
        }

        fn read(&mut self, n: i32) -> String {
            assert!((0..=128).contains(&n));
            unsafe { String::from_utf16(&read_u16_aligned(self.ptr(), n)).unwrap() }
        }
    }

    unsafe fn en_date(err: *mut i32) -> *mut c_void {
        let formatter = udat_open(
            -2,
            -2,
            c"en_US".as_ptr(),
            wide("UTC").as_ptr(),
            -1,
            wide("yyyy-MM-dd").as_ptr(),
            -1,
            err,
        );
        assert!(!formatter.is_null() && !u_failure(read_err(err)));
        formatter
    }

    #[test]
    fn date_bindings_resolve_to_direct_and_mixed_abi_entries() {
        for (name, expected) in [
            (
                "ucal_getTimeZoneIDForWindowsID",
                ucal_getTimeZoneIDForWindowsID as *const (),
            ),
            ("udat_setLenient", udat_setLenient as *const ()),
            (
                "udatpg_replaceFieldTypesWithOptions",
                udatpg_replaceFieldTypesWithOptions as *const (),
            ),
            ("utmscale_fromInt64", utmscale_fromInt64 as *const ()),
            (
                "udat_formatForFields",
                crate::bridge_entry!(udat_formatForFields),
            ),
            ("udtitvfmt_format", crate::bridge_entry!(udtitvfmt_format)),
            (
                "udtitvfmt_formatToResult",
                crate::bridge_entry!(udtitvfmt_formatToResult),
            ),
            (
                "ureldatefmt_format",
                crate::bridge_entry!(ureldatefmt_format),
            ),
            (
                "ureldatefmt_formatNumeric",
                crate::bridge_entry!(ureldatefmt_formatNumeric),
            ),
            (
                "ureldatefmt_formatToResult",
                crate::bridge_entry!(ureldatefmt_formatToResult),
            ),
            (
                "ureldatefmt_formatNumericToResult",
                crate::bridge_entry!(ureldatefmt_formatNumericToResult),
            ),
        ] {
            assert_eq!(crate::lookup("icu.dll", name), Some(expected), "{name}");
        }
    }

    #[test]
    fn time_scale_ticks_round_trip_without_truncation() {
        unsafe {
            let mut storage = Odd::new();
            let status = storage.ptr::<i32>();
            status.write_unaligned(0);
            let epoch = 621_355_968_000_000_000_i64;
            assert_eq!(utmscale_fromInt64(0, 1, status), epoch);
            assert_eq!(utmscale_toInt64(epoch, 3, status), 116_444_736_000_000_000);
            assert_eq!(utmscale_getTimeScaleValue(1, 0, status), 10_000_000);
            for scale in 0..10 {
                let min = utmscale_getTimeScaleValue(scale, 2, status);
                let max = utmscale_getTimeScaleValue(scale, 3, status);
                for time in [min, 0, max] {
                    let ticks = utmscale_fromInt64(time, scale, status);
                    assert_eq!(
                        utmscale_toInt64(ticks, scale, status),
                        time,
                        "scale {scale}"
                    );
                    assert_eq!(status.read_unaligned(), 0);
                }
            }
            assert_eq!(utmscale_fromInt64(i64::MAX, 1, status), 0);
            assert_eq!(status.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            status.write_unaligned(U_PARSE_ERROR);
            assert_eq!(utmscale_fromInt64(0, 1, status), 0);
            assert_eq!(status.read_unaligned(), U_PARSE_ERROR);
            assert_eq!(storage.0[0], 0xa5);
            assert_eq!(storage.0[5], 0xa5);
        }
    }

    #[test]
    fn windows_zone_mapping_and_calendar_offsets_preserve_odd_buffers() {
        unsafe {
            let mut err = 0;
            let mut input = Odd::text("US/Eastern");
            let mut out = Odd::new();
            let mut system = 0;
            let n =
                ucal_getCanonicalTimeZoneID(input.ptr(), -1, out.ptr(), 64, &mut system, &mut err);
            assert_eq!(system, 1);
            assert_eq!(out.read(n), "America/New_York");
            assert_eq!(out.0[0], 0xa5);
            assert_eq!(out.0[1 + 2 * n as usize..3 + 2 * n as usize], [0, 0]);
            let mut windows = Odd::new();
            let needed = ucal_getWindowsTimeZoneID(out.ptr(), n, null_mut(), 0, &mut err);
            assert_eq!((needed, err), (21, U_BUFFER_OVERFLOW_ERROR));
            err = 0;
            assert_eq!(
                ucal_getWindowsTimeZoneID(out.ptr(), n, windows.ptr(), needed, &mut err),
                needed
            );
            assert_eq!(err, U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(windows.read(needed), "Eastern Standard Time");
            assert_eq!(windows.0[1 + 2 * needed as usize], 0xa5);
            err = 0;
            let n = ucal_getTimeZoneIDForWindowsID(
                windows.ptr(),
                needed,
                c"US".as_ptr(),
                out.ptr(),
                64,
                &mut err,
            );
            assert_eq!(out.read(n), "America/New_York");
            assert_eq!(ucal_getDSTSavings(out.ptr(), &mut err), 3_600_000);

            let cal = ucal_open(out.ptr(), n, c"en_US".as_ptr(), 1, &mut err);
            assert!(!cal.is_null() && !u_failure(err));
            let copy = ucal_clone(cal, &mut err);
            assert_eq!(ucal_equivalentTo(cal, copy), 1);
            let calendar_type = ucal_getType(cal, &mut err);
            assert!(!calendar_type.is_null());
            assert_eq!(CStr::from_ptr(calendar_type), c"gregorian");
            assert!(!ucal_getLocaleByType(cal, 1, &mut err).is_null());
            assert_eq!(ucal_getDayOfWeekType(cal, 2, &mut err), 0);
            assert_eq!(ucal_getDayOfWeekType(cal, 1, &mut err), 1);
            assert_eq!(ucal_getWeekendTransition(cal, 1, &mut err), 86_400_000);
            assert_eq!(ucal_getLimit(cal, 2, 1, &mut err), 11);
            assert!(
                ucal_getTimeZoneDisplayName(cal, 0, c"en_US".as_ptr(), out.ptr(), 64, &mut err) > 0
            );

            ucal_set_millis_impl(cal, 0.0, &mut err);
            let (mut raw, mut dst, mut transition) = (Odd::new(), Odd::new(), Odd::new());
            ucal_getTimeZoneOffsetFromLocal(cal, 4, 12, raw.ptr(), dst.ptr(), &mut err);
            assert_eq!(raw.ptr::<i32>().read_unaligned(), -18_000_000);
            assert_eq!(dst.ptr::<i32>().read_unaligned(), 0);
            assert_eq!(
                ucal_getTimeZoneTransitionDate(cal, 0, transition.ptr(), &mut err),
                1
            );
            assert_eq!(transition.ptr::<f64>().read_unaligned(), 9_961_200_000.0);
            ucal_setTimeZone(copy, wide("UTC").as_ptr(), -1, &mut err);
            let n = ucal_getTimeZoneID(copy, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "UTC");
            assert_eq!(ucal_equivalentTo(cal, copy), 0);
            assert!(!u_failure(err));
            ucal_close(copy);
            ucal_close(cal);

            err = 0;
            assert_eq!(ucal_getTimeZoneID(cal, out.ptr(), 64, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(
                ucal_getCanonicalTimeZoneID(
                    wide("not a zone").as_ptr(),
                    -1,
                    out.ptr(),
                    64,
                    &mut system,
                    &mut err
                ),
                0
            );
            assert_eq!((system, err), (0, U_ILLEGAL_ARGUMENT_ERROR));
        }
    }

    #[test]
    fn local_time_offsets_distinguish_skipped_and_repeated_wall_times() {
        unsafe {
            let mut err = 0;
            let cal = ucal_open(
                wide("America/New_York").as_ptr(),
                -1,
                c"en_US".as_ptr(),
                1,
                &mut err,
            );
            let mut raw = Odd::new();
            let mut dst = Odd::new();
            // The input is a wall-clock millisecond count. In New York,
            // 2020-03-08 02:30 never occurred and 2020-11-01 01:30 occurred twice.
            let gap = 1_583_634_600_000.0;
            let fold = 1_604_194_200_000.0;
            for (time, skipped, repeated, daylight) in [
                (gap, 4, 12, 0),
                (gap, 12, 4, 3_600_000),
                (fold, 4, 12, 0),
                (fold, 12, 4, 3_600_000),
                (gap, 13, 15, 0),
                (fold, 5, 15, 3_600_000),
            ] {
                ucal_set_millis_impl(cal, time, &mut err);
                ucal_getTimeZoneOffsetFromLocal(
                    cal,
                    skipped,
                    repeated,
                    raw.ptr(),
                    dst.ptr(),
                    &mut err,
                );
                assert!(!u_failure(err));
                assert_eq!(raw.ptr::<i32>().read_unaligned(), -18_000_000);
                assert_eq!(dst.ptr::<i32>().read_unaligned(), daylight);
                assert_eq!(
                    (raw.0[0], raw.0[5], dst.0[0], dst.0[5]),
                    (0xa5, 0xa5, 0xa5, 0xa5)
                );
            }
            ucal_setTimeZone(cal, wide("UTC").as_ptr(), -1, &mut err);
            let mut transition = Odd::new();
            assert_eq!(
                ucal_getTimeZoneTransitionDate(cal, 0, transition.ptr(), &mut err),
                0
            );
            assert_eq!(transition.0, [0xa5; 260]);
            assert!(!u_failure(err));
            ucal_getTimeZoneOffsetFromLocal(cal, 0, 12, raw.ptr(), dst.ptr(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(dst.ptr::<i32>().read_unaligned(), 3_600_000);
            ucal_close(cal);
        }
    }

    #[test]
    fn date_locale_and_zone_enumerations_are_live_and_closable() {
        unsafe {
            assert!(ucal_countAvailable() > 0 && udat_countAvailable() > 0);
            assert!(!ucal_getAvailable(0).is_null() && !udat_getAvailable(0).is_null());
            assert!(ucal_getAvailable(-1).is_null());
            assert!(udat_getAvailable(udat_countAvailable()).is_null());
            let mut err = 0;
            let mut offset = Odd::new();
            offset.ptr::<i32>().write_unaligned(-18_000_000);
            for en in [
                ucal_openTimeZones(&mut err),
                ucal_openCountryTimeZones(c"US".as_ptr(), &mut err),
                ucal_openTimeZoneIDEnumeration(1, c"US".as_ptr(), offset.ptr(), &mut err),
                ucal_getKeywordValuesForLocale(
                    c"calendar".as_ptr(),
                    c"en_US".as_ptr(),
                    1,
                    &mut err,
                ),
            ] {
                assert!(!en.is_null() && !u_failure(err));
                assert!(uenum_count(en, &mut err) > 0);
                assert!(!uenum_next(en, null_mut(), &mut err).is_null());
                uenum_close(en);
            }
            assert!(!u_failure(err));
        }
    }

    struct RestoreZone(Option<Vec<u16>>);

    impl Drop for RestoreZone {
        fn drop(&mut self) {
            *DEFAULT_ZONE.lock().unwrap() = self.0.take();
        }
    }

    #[test]
    fn guest_default_zone_does_not_change_apple_default() {
        let host = icu_sym!(
            "ucal_getDefaultTimeZone",
            unsafe extern "C" fn(*mut u16, i32, *mut i32) -> i32
        )
        .unwrap();
        unsafe {
            let _restore = RestoreZone(default_zone());
            let mut err = 0;
            let mut before = [0u16; 128];
            let mut after = [0u16; 128];
            let mut out = Odd::new();
            assert!(host(before.as_mut_ptr(), 128, &mut err) > 0);
            assert!(ucal_getHostTimeZone(out.ptr(), 128, &mut err) > 0);

            let mut zone = Odd::text("Asia/Tokyo");
            ucal_setDefaultTimeZone(zone.ptr(), &mut err);
            assert!(!u_failure(err));
            let n = ucal_getDefaultTimeZone(out.ptr(), 128, &mut err);
            assert_eq!(out.read(n), "Asia/Tokyo");
            let cal = ucal_open(null(), 0, c"en_US".as_ptr(), 1, &mut err);
            let n = ucal_getTimeZoneID(cal, out.ptr(), 128, &mut err);
            assert_eq!(out.read(n), "Asia/Tokyo");
            let fmt = udat_open(
                -2,
                -2,
                c"en_US".as_ptr(),
                null(),
                0,
                wide("HH:mm").as_ptr(),
                -1,
                &mut err,
            );
            let n = udat_format_impl(fmt, 0.0, out.ptr(), 128, null_mut(), &mut err);
            assert_eq!(out.read(n), "09:00");
            assert!(host(after.as_mut_ptr(), 128, &mut err) > 0);
            assert_eq!(before, after);
            ucal_setDefaultTimeZone(wide("GMT+9").as_ptr(), &mut err);
            let n = ucal_getDefaultTimeZone(out.ptr(), 128, &mut err);
            assert_eq!(out.read(n), "GMT+09:00");

            // A null ID selects the guest zone. A non-null ID with zero
            // length is explicitly empty, which resolves to a UTC offset.
            let id = wide("UTC");
            for (zone, expected) in [(null(), "09:00"), (id.as_ptr(), "00:00")] {
                let interval = udtitvfmt_open(
                    c"en_US".as_ptr(),
                    wide("HHmm").as_ptr(),
                    -1,
                    zone,
                    0,
                    &mut err,
                );
                assert!(!interval.is_null() && !u_failure(err));
                let n = udtitvfmt_format(interval, 0.0, 0.0, out.ptr(), 64, null_mut(), &mut err);
                assert_eq!(out.read(n), expected);
                udtitvfmt_close(interval);
            }
            *DEFAULT_ZONE.lock().unwrap() = None;
            assert!(default_zone().is_none());
            let n = ucal_getTimeZoneID(cal, out.ptr(), 128, &mut err);
            assert_eq!(out.read(n), "Asia/Tokyo");
            udat_close(fmt);
            ucal_close(cal);
        }
    }

    #[test]
    fn message_date_fields_snapshot_the_guest_zone_when_applying_a_pattern() {
        unsafe {
            let _restore = RestoreZone(default_zone());
            let mut err = 0;
            let pattern = wide("{0,date,yyyy-MM-dd HH:mm}");
            let mut zone = Odd::text("Asia/Tokyo");
            ucal_setDefaultTimeZone(zone.ptr(), &mut err);
            let fmt = numbers::umsg_open(
                pattern.as_ptr(),
                -1,
                c"en_US".as_ptr(),
                null_mut(),
                &mut err,
            );
            assert!(!fmt.is_null() && !u_failure(err));
            ucal_setDefaultTimeZone(wide("UTC").as_ptr(), &mut err);
            let clone = numbers::umsg_clone(fmt, &mut err);
            numbers::umsg_applyPattern(fmt, pattern.as_ptr(), -1, null_mut(), &mut err);
            assert!(!clone.is_null() && !u_failure(err));
            let date = [0f64.to_bits()];
            let mut out = Odd::new();
            for (handle, expected) in [(clone, "1970-01-01 09:00"), (fmt, "1970-01-01 00:00")] {
                let n =
                    messages::umsg_vformat(handle, out.ptr(), 64, date.as_ptr().cast(), &mut err);
                assert_eq!(out.read(n), expected);
                let mut millis = Odd::new();
                let args = [millis.ptr::<f64>() as u64];
                let mut count = 0;
                messages::umsg_vparse(
                    handle,
                    out.ptr(),
                    n,
                    &mut count,
                    args.as_ptr().cast(),
                    &mut err,
                );
                assert!(!u_failure(err));
                assert_eq!(count, 1);
                assert_eq!(millis.ptr::<f64>().read_unaligned(), 0.0);
                numbers::umsg_close(handle);
            }

            // Both branches contain an explicit time. The outer plural
            // still receives its original double after zone substitution.
            let pattern = wide("{1,plural,one{{0,time,HH:mm}} other{# at {0,time,HH:mm}}}");
            let args = [0f64.to_bits(), 2f64.to_bits()];
            let n = messages::u_vformatMessage(
                c"en_US".as_ptr(),
                pattern.as_ptr(),
                -1,
                out.ptr(),
                64,
                args.as_ptr().cast(),
                &mut err,
            );
            assert_eq!(out.read(n), "2 at 00:00");
            assert!(!u_failure(err));
        }
    }

    #[test]
    fn borrowed_calendar_is_read_only_and_expires_with_its_formatter() {
        unsafe {
            let mut err = 0;
            let fmt = en_date(&mut err);
            let borrowed = udat_getCalendar(fmt);
            let mut out = Odd::new();
            let n = ucal_getTimeZoneID(borrowed, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "UTC");
            let owned = ucal_clone(borrowed, &mut err);
            assert!(!owned.is_null() && !u_failure(err));
            let invalid = borrowed.cast_mut();

            ucal_setTimeZone(invalid, wide("Asia/Tokyo").as_ptr(), -1, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            let mut pos = 0;
            let date = wide("2020-12-31");
            udat_parseCalendar(fmt, invalid, date.as_ptr(), -1, &mut pos, &mut err);
            assert_eq!((err, pos), (U_ILLEGAL_ARGUMENT_ERROR, 0));
            err = 0;
            udat_formatCalendar(fmt, invalid, out.ptr(), 64, null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            udat_formatCalendarForFields(fmt, invalid, out.ptr(), 64, null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(out.read(3), "UTC");

            err = 0;
            ucal_close(invalid);
            let n = ucal_getTimeZoneID(borrowed, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "UTC");
            udat_parseCalendar(fmt, owned, date.as_ptr(), -1, &mut pos, &mut err);
            assert_eq!(pos, 10);
            udat_close(fmt);
            assert_eq!(ucal_get(owned, 1, &mut err), 2020);
            assert!(!u_failure(err));
            ucal_close(owned);
            assert!(ucal_getType(borrowed, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn date_parse_format_field_iteration_and_symbol_updates() {
        unsafe {
            let mut err = 0;
            let fmt = en_date(&mut err);
            let cal = ucal_open(wide("UTC").as_ptr(), -1, c"en_US".as_ptr(), 1, &mut err);
            assert!(!udat_getLocaleByType(fmt, 1, &mut err).is_null());
            udat_setLenient(fmt, 0);
            assert_eq!(udat_isLenient(fmt), 0);
            udat_setBooleanAttribute(fmt, 0, 1, &mut err);
            assert_eq!(udat_getBooleanAttribute(fmt, 0, &mut err), 1);
            udat_setContext(fmt, 0x102, &mut err);
            assert_eq!(udat_getContext(fmt, 1, &mut err), 0x102);
            assert_eq!(udat_toCalendarDateField(3), 5);
            assert_eq!(udat_toCalendarDateField(-1), UCAL_FIELD_COUNT);

            let mut pos = Odd::new();
            pos.ptr::<i32>().write_unaligned(1);
            let mut text = Odd::text("~2000-02-29!");
            udat_parseCalendar(fmt, cal, text.ptr(), -1, pos.ptr(), &mut err);
            assert_eq!(pos.ptr::<i32>().read_unaligned(), 11);
            assert_eq!(ucal_get(cal, 1, &mut err), 2000);
            assert_eq!(ucal_get(cal, 2, &mut err), 1);
            assert_eq!(ucal_get(cal, 5, &mut err), 29);

            let mut out = Odd::new();
            pos.ptr::<i32>().write_unaligned(2);
            let n = udat_formatCalendar(fmt, cal, out.ptr(), 64, pos.ptr(), &mut err);
            assert_eq!(out.read(n), "2000-02-29");
            let field = pos.ptr::<UFieldPosition>().read_unaligned();
            assert_eq!((field.field, field.begin_index, field.end_index), (2, 5, 7));
            let iter = numbers::ufieldpositer_open(&mut err);
            assert!(!iter.is_null());
            let n = udat_formatCalendarForFields(fmt, cal, out.ptr(), 64, iter, &mut err);
            assert_eq!(out.read(n), "2000-02-29");
            let mut last = 0;
            assert_eq!(numbers::ufieldpositer_next(iter, pos.ptr(), &mut last), 1);
            assert_eq!((pos.ptr::<i32>().read_unaligned(), last), (0, 4));
            let n = udat_formatForFields(fmt, 0.0, out.ptr(), 64, iter, &mut err);
            assert_eq!(out.read(n), "1970-01-01");
            numbers::ufieldpositer_close(iter);

            let mut name = Odd::text("NewMonth");
            udat_setSymbols(fmt, 1, 1, name.ptr(), -1, &mut err);
            let n = udat_getSymbols(fmt, 1, 1, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "NewMonth");
            assert!(!u_failure(err));
            udat_setSymbols(fmt, 1, 999, name.ptr(), -1, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            udat_formatForFields(fmt, 1.0, out.ptr(), 64, iter, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            udat_close(fmt);
            ucal_close(cal);
        }
    }

    #[test]
    fn number_format_adoption_transfers_ownership_and_expires_borrows() {
        unsafe {
            let mut err = 0;
            let fmt = en_date(&mut err);
            let num = unum_open(1, null(), 0, c"en_US".as_ptr(), null_mut(), &mut err);
            let second = unum_clone(num, &mut err);
            assert!(!num.is_null() && !second.is_null());
            udat_adoptNumberFormat(fmt, num);
            assert!(!take_number(num));
            let first = udat_getNumberFormatForField(fmt, b'y' as u16);
            assert!(valid_number(first));
            assert!(!take_number(first.cast_mut()));
            udat_adoptNumberFormatForFields(fmt, wide("y").as_ptr(), second, &mut err);
            assert!(!u_failure(err));
            assert!(!take_number(second));
            let field = udat_getNumberFormatForField(fmt, b'y' as u16);
            assert!(valid_number(field));
            udat_close(fmt);
            assert!(!valid_number(field));
        }
    }

    #[test]
    fn non_simple_formatters_reject_field_overrides_before_adoption() {
        unsafe {
            let mut err = 0;
            let relative = udat_open(-1, 0x82, c"en_US".as_ptr(), null(), 0, null(), 0, &mut err);
            let number = unum_open(1, null(), 0, c"en_US".as_ptr(), null_mut(), &mut err);
            assert!(!relative.is_null() && !number.is_null() && !u_failure(err));
            udat_adoptNumberFormatForFields(relative, wide("y").as_ptr(), number, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert!(owned_number(number));
            unum_close(number);
            udat_close(relative);

            err = 0;
            let fmt = en_date(&mut err);
            udat_setSymbols(fmt, 1, 0, null_mut(), 0, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            udat_setSymbols(fmt, 22, 0, wide("x").as_mut_ptr(), -1, &mut err);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            udat_close(fmt);
        }
    }

    #[test]
    fn pattern_generation_skeletons_conflicts_and_clone_state() {
        unsafe {
            let mut err = 0;
            let mut out = Odd::new();
            let mut pattern = Odd::text("dd-MMM-yy");
            let n = udatpg_getSkeleton(null_mut(), pattern.ptr(), -1, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "yyMMMdd");
            let n = udatpg_getBaseSkeleton(null_mut(), pattern.ptr(), 9, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "yMMMd");
            let generator = udatpg_open(c"en_US".as_ptr(), &mut err);
            assert!(!generator.is_null() && !u_failure(err));
            assert_eq!(udatpg_getDefaultHourCycle(generator, &mut err), 1);
            let n = udatpg_getFieldDisplayName(generator, 1, 0, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "year");
            let skeleton = wide("yMd");
            let n =
                udatpg_getBestPattern(generator, skeleton.as_ptr(), -1, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "M/d/y");
            let n = udatpg_getBestPatternWithOptions(
                generator,
                skeleton.as_ptr(),
                3,
                0,
                out.ptr(),
                64,
                &mut err,
            );
            assert_eq!(out.read(n), "M/d/y");
            let source = wide("yyyy-MM-dd");
            let target = wide("yMMMMdd");
            let n = udatpg_replaceFieldTypes(
                generator,
                source.as_ptr(),
                -1,
                target.as_ptr(),
                -1,
                out.ptr(),
                64,
                &mut err,
            );
            assert_eq!(out.read(n), "y-MMMM-dd");
            let n = udatpg_replaceFieldTypesWithOptions(
                generator,
                source.as_ptr(),
                -1,
                target.as_ptr(),
                -1,
                0xffff,
                out.ptr(),
                64,
                &mut err,
            );
            assert_eq!(out.read(n), "y-MMMM-dd");
            for en in [
                udatpg_openSkeletons(generator, &mut err),
                udatpg_openBaseSkeletons(generator, &mut err),
            ] {
                assert!(uenum_count(en, &mut err) > 0);
                assert!(!uenum_unext(en, null_mut(), &mut err).is_null());
                uenum_close(en);
            }
            assert!(!u_failure(err));
            udatpg_close(generator);

            let custom = udatpg_openEmpty(&mut err);
            let mut length = Odd::new();
            let n = length.ptr::<i32>();
            assert_eq!(
                udatpg_addPattern(custom, source.as_ptr(), -1, 0, out.ptr(), 64, n, &mut err),
                0
            );
            assert_eq!(n.read_unaligned(), 0);
            let alternative = wide("yyyy/MM/dd");
            let conflict = udatpg_addPattern(
                custom,
                alternative.as_ptr(),
                -1,
                0,
                out.ptr(),
                64,
                n,
                &mut err,
            );
            assert_ne!(conflict, 0);
            assert_eq!(out.read(n.read_unaligned()), "yyyy-MM-dd");
            let lookup = udatpg_getPatternForSkeleton(custom, wide("yyyyMMdd").as_ptr(), -1, n);
            assert_eq!(read_u16_aligned(lookup, n.read_unaligned()), source[..10]);
            udatpg_setDecimal(custom, wide(",").as_ptr(), -1);
            udatpg_setAppendItemFormat(custom, 1, wide("{0} [{1}]").as_ptr(), -1);
            udatpg_setAppendItemName(custom, 1, wide("Year").as_ptr(), -1);
            udatpg_setDateTimeFormat(custom, wide("{1} {0}").as_ptr(), -1);
            let copy = udatpg_clone(custom, &mut err);
            assert!(!copy.is_null() && !u_failure(err));
            udatpg_setDecimal(custom, wide(".").as_ptr(), -1);
            udatpg_close(custom);
            let borrowed = |ptr: *const u16, expected: &str| {
                let size = n.read_unaligned();
                assert_eq!(
                    String::from_utf16(&read_u16_aligned(ptr, size)).unwrap(),
                    expected
                );
            };
            borrowed(udatpg_getDecimal(copy, n), ",");
            borrowed(udatpg_getAppendItemFormat(copy, 1, n), "{0} [{1}]");
            borrowed(udatpg_getAppendItemName(copy, 1, n), "Year");
            borrowed(udatpg_getDateTimeFormat(copy, n), "{1} {0}");
            assert!(udatpg_getAppendItemName(copy, -1, n).is_null());
            udatpg_close(copy);
            udatpg_close(copy);
            assert!(udatpg_clone(copy, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    unsafe fn as_string(view: *const c_void, err: *mut i32) -> String {
        let mut n = 0;
        let text = numbers::ufmtval_getString(view, &mut n, err);
        assert!(!text.is_null() && !u_failure(read_err(err)));
        String::from_utf16(&read_u16_aligned(text, n)).unwrap()
    }

    #[test]
    fn interval_fields_value_lifetime_and_win64_double_slots() {
        unsafe {
            let mut err = 0;
            let mut out = Odd::new();
            let mut pos = Odd::new();
            pos.ptr::<i32>().write_unaligned(2);
            let fmt = udtitvfmt_open(
                c"en_US".as_ptr(),
                wide("yMMMd").as_ptr(),
                -1,
                wide("UTC").as_ptr(),
                -1,
                &mut err,
            );
            assert!(!fmt.is_null() && !u_failure(err));
            udtitvfmt_setContext(fmt, 0x102, &mut err);
            assert_eq!(udtitvfmt_getContext(fmt, 1, &mut err), 0x102);
            let n = udtitvfmt_format(fmt, 0.0, 86_400_000.0, out.ptr(), 64, pos.ptr(), &mut err);
            let formatted = out.read(n);
            assert!(formatted.starts_with("Jan 1") && formatted.ends_with("2, 1970"));
            let field = pos.ptr::<UFieldPosition>().read_unaligned();
            assert_eq!((field.begin_index, field.end_index), (0, 3));
            let result = udtitvfmt_openResult(&mut err);
            assert!(!result.is_null());
            #[cfg(target_arch = "aarch64")]
            udtitvfmt_formatToResult::bridge(
                fmt as u64,
                100,
                200,
                result as u64,
                std::ptr::addr_of_mut!(err) as u64,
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
                1234.0,
                0.0,
                86_400_000.0,
                5678.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            udtitvfmt_formatToResult(fmt, 0.0, 86_400_000.0, result, &mut err);
            let value = udtitvfmt_resultAsValue(result, &mut err);
            assert_eq!(as_string(value, &mut err), formatted);
            udtitvfmt_closeResult(result);
            assert!(numbers::ufmtval_getString(value, null_mut(), &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            udtitvfmt_close(fmt);
        }
    }

    #[test]
    fn relative_text_numeric_combination_and_result_reuse() {
        unsafe {
            let mut err = 0;
            let mut out = Odd::new();
            let number = unum_open(1, null(), 0, c"en_US".as_ptr(), null_mut(), &mut err);
            assert!(!number.is_null());
            let fmt = ureldatefmt_open(c"en_US".as_ptr(), number, 0, 0x100, &mut err);
            assert!(!fmt.is_null() && !u_failure(err));
            assert!(!valid_number(number));

            let n = ureldatefmt_format(fmt, 1.0, 4, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "tomorrow");
            let n = ureldatefmt_formatNumeric(fmt, 1.5, 4, out.ptr(), 64, &mut err);
            assert_eq!(out.read(n), "in 1.5 days");
            let n = ureldatefmt_combineDateAndTime(
                fmt,
                wide("tomorrow").as_ptr(),
                -1,
                wide("08:00").as_ptr(),
                -1,
                out.ptr(),
                64,
                &mut err,
            );
            let combined = out.read(n);
            assert!(combined.starts_with("tomorrow") && combined.ends_with("08:00"));

            let result = ureldatefmt_openResult(&mut err);
            ureldatefmt_formatToResult(fmt, -1.0, 4, result, &mut err);
            let first = ureldatefmt_resultAsValue(result, &mut err);
            assert_eq!(as_string(first, &mut err), "yesterday");
            ureldatefmt_formatNumericToResult(fmt, 1.5, 4, result, &mut err);
            assert!(numbers::ufmtval_getString(first, null_mut(), &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            let second = ureldatefmt_resultAsValue(result, &mut err);
            assert_eq!(as_string(second, &mut err), "in 1.5 days");
            // A wrong-kind close must leave the actual object's lifetime intact.
            udtitvfmt_closeResult(result);
            assert_eq!(as_string(second, &mut err), "in 1.5 days");
            ureldatefmt_closeResult(result);
            assert!(ureldatefmt_resultAsValue(result, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ureldatefmt_close(fmt);
        }
    }

    #[test]
    fn empty_ranges_and_overflow_preserve_native_output_semantics() {
        unsafe {
            let mut err = 0;
            let mut out = Odd::new();
            assert_eq!(
                udatpg_getSkeleton(null_mut(), null(), 0, out.ptr(), 16, &mut err),
                0
            );
            assert_eq!(err, 0);
            assert_eq!(out.0[..4], [0xa5, 0, 0, 0xa5]);
            let empty = udatpg_openEmpty(&mut err);
            assert!(!empty.is_null());
            udatpg_getDefaultHourCycle(empty, &mut err);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            udatpg_close(empty);

            let mut err = 0;
            let mut out = Odd::new();
            let n = ucal_getWindowsTimeZoneID(
                wide("America/New_York").as_ptr(),
                -1,
                out.ptr(),
                3,
                &mut err,
            );
            assert_eq!((n, err), (21, U_BUFFER_OVERFLOW_ERROR));
            assert_eq!(out.0, [0xa5; 260]);
            err = 0;
            let fmt = en_date(&mut err);
            let n = udat_formatForFields(fmt, 0.0, out.ptr(), 4, null_mut(), &mut err);
            assert_eq!((n, err), (10, U_BUFFER_OVERFLOW_ERROR));
            assert_eq!(out.read(4), "1970");
            assert_eq!(out.0[9], 0xa5);
            udat_close(fmt);
        }
    }

    #[test]
    fn date_failure_sentinels_follow_the_individual_c_apis() {
        unsafe {
            let mut err = U_PARSE_ERROR;
            assert_eq!(ucal_getLimit(null(), 0, 0, &mut err), -1);
            assert_eq!(
                ucal_getTimeZoneDisplayName(null(), 0, null(), null_mut(), 0, &mut err),
                -1
            );
            assert_eq!(
                udat_formatCalendar(null(), null_mut(), null_mut(), 0, null_mut(), &mut err),
                -1
            );
            assert_eq!(
                udat_formatCalendarForFields(
                    null(),
                    null_mut(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut err
                ),
                -1
            );
            assert_eq!(
                udat_formatForFields(null(), 0.0, null_mut(), 0, null_mut(), &mut err),
                -1
            );
            assert_eq!(
                udtitvfmt_format(null(), 0.0, 0.0, null_mut(), 0, null_mut(), &mut err),
                -1
            );
            assert_eq!(
                udatpg_getFieldDisplayName(null(), 0, 0, null_mut(), 0, &mut err),
                -1
            );
            assert_eq!(udatpg_getDefaultHourCycle(null(), &mut err), 2);
            assert_eq!(err, U_PARSE_ERROR);

            let mut system = 1;
            err = 0;
            assert_eq!(
                ucal_getCanonicalTimeZoneID(
                    wide("UTC").as_ptr(),
                    -1,
                    null_mut(),
                    0,
                    &mut system,
                    &mut err
                ),
                0
            );
            assert_eq!((system, err), (0, U_ILLEGAL_ARGUMENT_ERROR));
            err = 0;
            assert!(udtitvfmt_open(
                c"en_US".as_ptr(),
                wide("y").as_ptr(),
                -1,
                null(),
                -1,
                &mut err
            )
            .is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn rejected_date_inputs_leave_unrelated_outputs_untouched() {
        unsafe fn missing_symbol(status: *mut i32) -> i32 {
            checked(status, |err| {
                let f = date_sym!(
                    "not_an_icu_date_function",
                    unsafe extern "C" fn(*mut i32) -> i32
                );
                Ok(f(err))
            })
        }
        unsafe {
            let mut err = U_PARSE_ERROR;
            let mut out = Odd::new();
            let invalid = std::ptr::dangling::<u16>();
            assert_eq!(
                udatpg_getSkeleton(null_mut(), invalid, -1, out.ptr(), 64, &mut err),
                0
            );
            assert_eq!(err, U_PARSE_ERROR);
            err = 0;
            assert_eq!(
                udatpg_getSkeleton(null_mut(), null(), -1, out.ptr(), 64, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(
                udatpg_getSkeleton(null_mut(), wide("x").as_ptr(), -2, out.ptr(), 64, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(
                ucal_getWindowsTimeZoneID(wide("UTC").as_ptr(), -1, null_mut(), 8, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(ucal_getHostTimeZone(out.ptr(), i32::MAX, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(out.0, [0xa5; 260]);
            assert!(udatpg_openEmpty(null_mut()).is_null());
            err = 0;
            assert_eq!(missing_symbol(&mut err), 0);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
        }
    }
}
