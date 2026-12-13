//! Win64 scalar value inputs. See Wine 12.0-rc2's bundled public-domain
//! SQLite 3.54.1 libs/sqlite3/sqlite3.c (bindText, sqlite3VdbeMemSetStr,
//! sqlite3_result_text64 and sqlite3_result_blob64) and the SQLite C API
//! documentation for bind_blob, result_blob and set_errmsg.
//!
//! SQLite counts bytes, even for UTF-16. A signed negative count requests a
//! terminated string. An unsigned 64-bit count never does. The guest owns
//! static bytes. Unaligned wide text or guest-only mappings are staged and
//! copied by SQLite before the temporary backing is dropped. A guest-supplied
//! destructor is called only after SQLite has taken its own copy.

use super::*;
use crate::kernel32::memory::{guest_io_accessible, inaccessible, read_guest_io_bytes};
use std::ptr::null;

const UTF8_ZT: c_int = 16;
pub(super) const BLOB: c_int = -1;
const LIMIT_LENGTH: c_int = 0;

#[derive(Clone, Copy)]
pub(super) enum Length {
    Bytes(u64),
    Terminated,
}
impl From<c_int> for Length {
    fn from(n: c_int) -> Self {
        if n < 0 {
            Self::Terminated
        } else {
            Self::Bytes(n as u64)
        }
    }
}

fn limit(db: *mut c_void) -> usize {
    if db.is_null() {
        return c_int::MAX as usize;
    }
    let n = unsafe { sqlite3_limit(db, LIMIT_LENGTH, -1) };
    usize::try_from(n).unwrap_or(c_int::MAX as usize)
}

// Check each guest page once, including an odd two-byte unit split over a
// page boundary. Never scan through the first terminator or a protected page.
unsafe fn terminated<const UNIT: usize>(ptr: *const u8, max: usize) -> Result<usize, c_int> {
    let mut n = 0usize;
    while n <= max {
        let addr = (ptr as usize).checked_add(n).ok_or(SQLITE_MISUSE)?;
        let mut span = (4096 - addr % 4096).min(max - n + UNIT).max(UNIT);
        let direct = if let Some(blocked) = inaccessible(addr, span, false) {
            // A denied suffix may follow an otherwise complete string.
            let prefix = blocked.saturating_sub(addr);
            if prefix >= UNIT {
                span = prefix.min(span);
                true
            } else {
                if !guest_io_accessible(addr, span, false) {
                    span = UNIT;
                    if !guest_io_accessible(addr, span, false) {
                        return Err(SQLITE_MISUSE);
                    }
                }
                false
            }
        } else {
            true
        };
        let bytes = (span / UNIT) * UNIT;
        let end = n + bytes;
        while n < end {
            let mut unit = [0u8; UNIT];
            if direct {
                unit = ptr.add(n).cast::<[u8; UNIT]>().read_unaligned();
            } else {
                read_guest_io_bytes(ptr.add(n), &mut unit).map_err(|_| SQLITE_MISUSE)?;
            }
            if unit == [0u8; UNIT] {
                return Ok(n);
            }
            n += UNIT;
        }
    }
    Err(SQLITE_TOOBIG)
}

pub(super) struct Input {
    pub(super) ptr: *const c_void,
    pub(super) len: c_int,
    encoding: c_int,
    staged: Option<Vec<u16>>,
}

impl Input {
    /// A positive nByte in a prepare API is a ceiling, unlike a binding's
    /// counted byte string. Include a discovered NUL in the native length so
    /// SQLite can parse the first statement without copying or measuring the
    /// rest of a terminated batch against the per-statement SQL limit.
    pub(super) unsafe fn sql(
        ptr: *const c_void,
        bytes: c_int,
        encoding: c_int,
    ) -> Result<Self, c_int> {
        if ptr.is_null() {
            return Err(SQLITE_MISUSE);
        }
        let unit = if encoding == SQLITE_UTF16 { 2 } else { 1 };
        let ceiling = if bytes < 0 {
            c_int::MAX as usize
        } else {
            bytes as usize
        } & !(unit - 1);
        let len = if ceiling == 0 {
            0
        } else {
            let scan = if encoding == SQLITE_UTF16 {
                terminated::<2>(ptr.cast(), ceiling - unit)
            } else {
                terminated::<1>(ptr.cast(), ceiling - unit)
            };
            match scan {
                Ok(n) => n + unit,
                Err(SQLITE_TOOBIG) if bytes >= 0 => ceiling,
                Err(code) => return Err(code),
            }
        };
        Self::read(
            ptr,
            Length::Bytes(len as u64),
            encoding,
            c_int::MAX as usize,
        )
    }

    pub(super) unsafe fn read(
        ptr: *const c_void,
        length: Length,
        encoding: c_int,
        max: usize,
    ) -> Result<Self, c_int> {
        let wide = match encoding {
            SQLITE_UTF16 | SQLITE_UTF16LE | SQLITE_UTF16BE => true,
            SQLITE_UTF8 | UTF8_ZT | BLOB => false,
            _ => return Err(SQLITE_MISUSE),
        };
        if ptr.is_null() {
            return Ok(Self {
                ptr,
                len: 0,
                encoding,
                staged: None,
            });
        }
        let max = max.min(c_int::MAX as usize);
        let n = match length {
            Length::Terminated if encoding == BLOB => return Err(SQLITE_MISUSE),
            Length::Terminated if wide => terminated::<2>(ptr.cast(), max)?,
            Length::Terminated => terminated::<1>(ptr.cast(), max)?,
            Length::Bytes(n) => {
                // SQLite discards an incomplete final UTF-16 unit.
                let n = if wide { n & !1 } else { n };
                if n > max as u64 {
                    return Err(SQLITE_TOOBIG);
                }
                n as usize
            }
        };
        let address = ptr as usize;
        let encoding = if encoding == UTF8_ZT {
            let at = address.checked_add(n).ok_or(SQLITE_MISUSE)?;
            let mut byte = [1];
            if !guest_io_accessible(at, 1, false)
                || read_guest_io_bytes(at as *const u8, &mut byte).is_err()
                || byte != [0]
            {
                return Err(SQLITE_MISUSE);
            }
            // Preserve this SQLite 3.54 input contract with older backends too.
            SQLITE_UTF8
        } else {
            encoding
        };
        if n != 0
            && (!wide || ptr.cast::<u16>().is_aligned())
            && inaccessible(address, n, false).is_none()
        {
            return Ok(Self {
                ptr,
                len: n as c_int,
                encoding,
                staged: None,
            });
        }
        if !guest_io_accessible(address, n, false) {
            return Err(SQLITE_MISUSE);
        }
        let count = n.div_ceil(2) + 1;
        let mut staged = Vec::<u16>::new();
        staged.try_reserve_exact(count).map_err(|_| SQLITE_NOMEM)?;
        staged.resize(count, 0);
        if n != 0 {
            let out = std::slice::from_raw_parts_mut(staged.as_mut_ptr().cast::<u8>(), n);
            read_guest_io_bytes(ptr.cast(), out).map_err(|_| SQLITE_MISUSE)?;
        }
        Ok(Self {
            ptr: staged.as_ptr().cast(),
            len: n as c_int,
            encoding,
            staged: Some(staged),
        })
    }

    fn policy(&self, destructor: usize) -> usize {
        if self.staged.is_none() && destructor == SQLITE_STATIC {
            SQLITE_STATIC
        } else {
            SQLITE_TRANSIENT
        }
    }

    unsafe fn bind(&self, stmt: *mut c_void, idx: c_int, destructor: usize) -> c_int {
        type Bind = unsafe extern "C" fn(*mut c_void, c_int, *const c_void, c_int, usize) -> c_int;
        if self.ptr.is_null() {
            return sqlite3_bind_null(stmt, idx);
        }
        let policy = self.policy(destructor);
        let function = match self.encoding {
            BLOB => sql_sym!("sqlite3_bind_blob", Bind),
            SQLITE_UTF8 => sql_sym!("sqlite3_bind_text", Bind),
            SQLITE_UTF16LE | SQLITE_UTF16 => sql_sym!("sqlite3_bind_text16", Bind),
            SQLITE_UTF16BE => {
                let Some(bind) = sql_sym!(
                    "sqlite3_bind_text64",
                    unsafe extern "C" fn(
                        *mut c_void,
                        c_int,
                        *const c_char,
                        u64,
                        usize,
                        u8,
                    ) -> c_int
                ) else {
                    return SQLITE_ERROR;
                };
                return bind(
                    stmt,
                    idx,
                    self.ptr.cast(),
                    self.len as u64,
                    policy,
                    SQLITE_UTF16BE as u8,
                );
            }
            _ => return SQLITE_MISUSE,
        };
        let Some(bind) = function else {
            return SQLITE_ERROR;
        };
        bind(stmt, idx, self.ptr, self.len, policy)
    }

    unsafe fn send(&self, ctx: *mut c_void, destructor: usize) {
        type SendValue = unsafe extern "C" fn(*mut c_void, *const c_void, c_int, usize);
        if self.ptr.is_null() {
            sqlite3_result_null(ctx);
            return;
        }
        let function = match self.encoding {
            BLOB => sql_sym!("sqlite3_result_blob", SendValue),
            SQLITE_UTF8 => sql_sym!("sqlite3_result_text", SendValue),
            SQLITE_UTF16 => sql_sym!("sqlite3_result_text16", SendValue),
            SQLITE_UTF16LE => sql_sym!("sqlite3_result_text16le", SendValue),
            SQLITE_UTF16BE => sql_sym!("sqlite3_result_text16be", SendValue),
            _ => None,
        };
        if let Some(send) = function {
            send(ctx, self.ptr, self.len, self.policy(destructor));
        } else {
            sqlite3_result_error_code(ctx, SQLITE_ERROR);
        }
    }
}

fn valid_destructor(dtor: usize, ptr: *const c_void) -> bool {
    ptr.is_null() || matches!(dtor, SQLITE_STATIC | SQLITE_TRANSIENT) || callable(dtor)
}

pub(super) unsafe fn bind(
    stmt: *mut c_void,
    idx: c_int,
    ptr: *const c_void,
    length: Length,
    encoding: c_int,
    destructor: usize,
) -> c_int {
    if !valid_destructor(destructor, ptr) {
        return SQLITE_MISUSE;
    }
    let rc = if !mapped_sqlite_handle(stmt) {
        SQLITE_MISUSE
    } else {
        let db = sqlite3_db_handle(stmt);
        match Input::read(ptr, length, encoding, limit(db)) {
            Ok(value) => value.bind(stmt, idx, destructor),
            Err(code @ (SQLITE_TOOBIG | SQLITE_NOMEM)) => {
                // bindText releases the previous value before reporting a
                // size or allocation error. Preserve range and sequence errors.
                let unbind = sqlite3_bind_null(stmt, idx);
                if unbind != SQLITE_OK {
                    unbind
                } else {
                    sqlite3_set_errmsg(db, code, null());
                    code
                }
            }
            Err(code) => code,
        }
    };
    invoke_custom_destructor(destructor, ptr);
    rc
}

unsafe fn failure(ctx: *mut c_void, code: c_int) {
    match code {
        SQLITE_TOOBIG => sqlite3_result_error_toobig(ctx),
        SQLITE_NOMEM => sqlite3_result_error_nomem(ctx),
        _ => sqlite3_result_error_code(ctx, code),
    }
}

pub(super) unsafe fn send(
    ctx: *mut c_void,
    ptr: *const c_void,
    length: Length,
    encoding: c_int,
    destructor: usize,
) {
    let valid = mapped_sqlite_handle(ctx);
    if !valid_destructor(destructor, ptr) {
        if valid {
            failure(ctx, SQLITE_MISUSE);
        }
        return;
    }
    if valid {
        if matches!(length,Length::Bytes(n) if n>c_int::MAX as u64) {
            failure(ctx, SQLITE_TOOBIG);
        } else {
            let db = sqlite3_context_db_handle(ctx);
            match Input::read(ptr, length, encoding, limit(db)) {
                Ok(value) => value.send(ctx, destructor),
                Err(code) => failure(ctx, code),
            }
        }
    }
    invoke_custom_destructor(destructor, ptr);
}

pub(super) unsafe fn error(ctx: *mut c_void, ptr: *const c_void, length: c_int, encoding: c_int) {
    if !mapped_sqlite_handle(ctx) {
        return;
    }
    let db = sqlite3_context_db_handle(ctx);
    let value = match Input::read(ptr, length.into(), encoding, limit(db)) {
        Ok(v) => v,
        Err(code) => {
            failure(ctx, code);
            return;
        }
    };
    type Error = unsafe extern "C" fn(*mut c_void, *const c_void, c_int);
    let report = if encoding == SQLITE_UTF8 {
        sql_sym!("sqlite3_result_error", Error)
    } else {
        sql_sym!("sqlite3_result_error16", Error)
    };
    if let Some(report) = report {
        report(ctx, value.ptr, value.len);
    } else {
        failure(ctx, SQLITE_ERROR);
    }
}

#[cfg(test)]
mod tests;
