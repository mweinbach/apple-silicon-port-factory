// Wine 12.0-rc2, dlls/icu/icu.spec (Wine project authors, LGPL-2.1-or-later)
// and include/icu.h (© 2016–2025 Unicode, Inc., Unicode-3.0).
//! Shared ownership checks for native ICU handles crossing API families.
//!
//! ICU's direct pointers allow the guest to pass a borrowed object to any
//! compatible reader. Closing a borrowed object must never delete its owner.
//! As in ICU, the caller must not mutate or close while a handle is in use.

use super::*;
use std::any::Any;

type EnumStorage = HashMap<usize, Box<dyn Any + Send>>;

fn enumerations() -> &'static Mutex<EnumStorage> {
    static ENUMERATIONS: OnceLock<Mutex<EnumStorage>> = OnceLock::new();
    ENUMERATIONS.get_or_init(Mutex::default)
}

// A string enumeration aliases its argument array, the individual strings,
// or both. Keep its aligned storage alive until after uenum_close returns.
pub(super) fn register_pinned_enum(en: *mut c_void, err: i32, pin: impl Any + Send) -> *mut c_void {
    if en.is_null() || u_failure(err) {
        return std::ptr::null_mut();
    }
    enumerations()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(en as usize, Box::new(pin));
    en
}

pub(super) fn register_enum(en: *mut c_void, err: i32) -> *mut c_void {
    register_pinned_enum(en, err, ())
}

// No custom guest enumerators are installed. These closures only call ICU.
pub(super) fn with_enum<T>(en: *mut c_void, call: impl FnOnce(*mut c_void) -> T) -> Option<T> {
    let entries = enumerations().lock().unwrap_or_else(|e| e.into_inner());
    entries.get(&(en as usize)).map(|_| call(en))
}

pub(super) unsafe fn close_enum(en: *mut c_void) {
    let removed = enumerations()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(en as usize));
    if let Some(_pin) = removed {
        if let Some(close) = icu_sym!("uenum_close", unsafe extern "C" fn(*mut c_void)) {
            close(en);
        }
    }
}

#[derive(PartialEq, Eq, Copy, Clone)]
enum Kind {
    Calendar,
    Date,
    Number,
}

struct Format {
    kind: Kind,
    // Zero denotes an independently owned formatter or calendar.
    owner: usize,
}

fn formats() -> &'static Mutex<HashMap<usize, Format>> {
    static FORMATS: OnceLock<Mutex<HashMap<usize, Format>>> = OnceLock::new();
    FORMATS.get_or_init(Mutex::default)
}

fn register(fmt: *mut c_void, kind: Kind, err: i32) -> *mut c_void {
    if fmt.is_null() || u_failure(err) {
        return std::ptr::null_mut();
    }
    formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(fmt as usize, Format { kind, owner: 0 });
    fmt
}

fn valid(fmt: *const c_void, kind: Kind) -> bool {
    formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(fmt as usize))
        .is_some_and(|item| item.kind == kind)
}

// Only independent (non-borrowed) handles may be used where ICU
// takes a mutable pointer. Date formatter getters return const borrows.
fn owned(fmt: *const c_void, kind: Kind) -> bool {
    formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(fmt as usize))
        .is_some_and(|item| item.kind == kind && item.owner == 0)
}

pub(super) fn owned_number(fmt: *const c_void) -> bool {
    owned(fmt, Kind::Number)
}

pub(super) fn owned_calendar(cal: *const c_void) -> bool {
    owned(cal, Kind::Calendar)
}

fn take(fmt: *mut c_void, kind: Kind) -> bool {
    let mut entries = formats().lock().unwrap_or_else(|e| e.into_inner());
    let key = fmt as usize;
    if !entries
        .get(&key)
        .is_some_and(|entry| entry.kind == kind && entry.owner == 0)
    {
        return false;
    }
    entries.remove(&key);
    if kind == Kind::Date {
        entries.retain(|_, item| item.owner != key);
    }
    true
}

fn borrow(owner: *const c_void, value: *const c_void, kind: Kind) -> *const c_void {
    let mut entries = formats().lock().unwrap_or_else(|e| e.into_inner());
    let owner = owner as usize;
    if value.is_null()
        || !entries
            .get(&owner)
            .is_some_and(|item| item.kind == Kind::Date)
    {
        return std::ptr::null();
    }
    entries.insert(value as usize, Format { kind, owner });
    value
}

fn forget(owner: *const c_void, kind: Kind) {
    formats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, item| item.owner != owner as usize || item.kind != kind);
}

pub(super) fn borrow_calendar(owner: *const c_void, value: *const c_void) -> *const c_void {
    borrow(owner, value, Kind::Calendar)
}

pub(super) fn borrow_number(owner: *const c_void, value: *const c_void) -> *const c_void {
    borrow(owner, value, Kind::Number)
}

pub(super) fn forget_borrowed_numbers(owner: *const c_void) {
    forget(owner, Kind::Number);
}

pub(super) fn forget_borrowed_calendars(owner: *const c_void) {
    forget(owner, Kind::Calendar);
}

pub(super) fn register_calendar(cal: *mut c_void, err: i32) -> *mut c_void {
    register(cal, Kind::Calendar, err)
}

pub(super) fn register_date(fmt: *mut c_void, err: i32) -> *mut c_void {
    register(fmt, Kind::Date, err)
}

pub(super) fn register_number(fmt: *mut c_void, err: i32) -> *mut c_void {
    register(fmt, Kind::Number, err)
}

pub(super) fn valid_calendar(cal: *const c_void) -> bool {
    valid(cal, Kind::Calendar)
}

pub(super) fn valid_date(fmt: *const c_void) -> bool {
    valid(fmt, Kind::Date)
}

pub(super) fn valid_number(fmt: *const c_void) -> bool {
    valid(fmt, Kind::Number)
}

pub(super) fn take_calendar(cal: *mut c_void) -> bool {
    take(cal, Kind::Calendar)
}

pub(super) fn take_date(fmt: *mut c_void) -> bool {
    take(fmt, Kind::Date)
}

pub(super) fn take_number(fmt: *mut c_void) -> bool {
    take(fmt, Kind::Number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_views_follow_the_owner_and_are_not_closeable() {
        unsafe {
            let mut status = 0;
            let date = udat_open(
                2,
                2,
                c"en_US".as_ptr(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut status,
            );
            assert!(!date.is_null() && !u_failure(status));
            let calendar = udat_getCalendar(date);
            let number = udat_getNumberFormat(date);
            assert!(valid_calendar(calendar));
            assert!(!owned_calendar(calendar));
            assert!(valid_number(number));
            assert!(!owned_number(number));
            assert!(!valid_number(calendar));
            assert!(!valid_calendar(number));
            ucal_close(calendar.cast_mut());
            unum_close(number.cast_mut());
            assert!(valid_calendar(calendar) && valid_number(number));

            let copy = ucal_clone(calendar, &mut status);
            assert!(valid_calendar(copy) && owned_calendar(copy) && !u_failure(status));
            udat_setCalendar(date, copy);
            assert!(!valid_calendar(calendar));
            assert!(valid_number(number));
            udat_close(date);
            assert!(!valid_number(number));
            assert!(valid_calendar(copy));
            ucal_close(copy);
            assert!(!valid_calendar(copy));
            ucal_close(copy);
            status = 0;
            assert_eq!(ucal_get(copy, 1, &mut status), -1);
            assert_eq!(status, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn enumeration_rejects_unknown_handles_and_preserves_incoming_failure() {
        unsafe {
            let invalid = 1usize as *mut c_void;
            let mut status = U_INVALID_FORMAT_ERROR;
            assert_eq!(uenum_count(invalid, &mut status), -1);
            assert_eq!(status, U_INVALID_FORMAT_ERROR);
            status = 0;
            assert_eq!(uenum_count(invalid, &mut status), -1);
            assert_eq!(status, U_ILLEGAL_ARGUMENT_ERROR);
            uenum_close(invalid);
        }
    }
}
