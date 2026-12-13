//! Shared safety checks and tail translation for the SQLite prepare family.
//! The C contract limits positive byte counts to the first NUL. Wine
//! 12.0-rc2 libs/sqlite3/sqlite3.c (public domain SQLite 3.54.1),
//! sqlite3Prepare and sqlite3Prepare16, also distinguish terminated from
//! unterminated SQL when enforcing SQLITE_LIMIT_SQL_LENGTH.

use super::*;
use crate::kernel32::memory::inaccessible;
use std::ptr::{null, null_mut};

pub(super) type Basic<T> =
    unsafe extern "C" fn(*mut c_void, *const T, c_int, *mut *mut c_void, *mut *const T) -> c_int;

pub(super) type Flagged<T> = unsafe extern "C" fn(
    *mut c_void,
    *const T,
    c_int,
    u32,
    *mut *mut c_void,
    *mut *const T,
) -> c_int;

pub(super) enum Parser<T> {
    Basic(Option<Basic<T>>),
    Flagged(Option<Flagged<T>>, u32),
}

fn writable(stmt: usize, tail: usize) -> bool {
    const WIDTH: usize = size_of::<usize>();
    stmt != 0
        && inaccessible(stmt, WIDTH, true).is_none()
        && (tail == 0
            || (tail.abs_diff(stmt) >= WIDTH && inaccessible(tail, WIDTH, true).is_none()))
}

impl<T> Parser<T> {
    pub(super) unsafe fn run(
        self,
        db: *mut c_void,
        encoding: c_int,
        sql: *const T,
        bytes: c_int,
        stmt_out: *mut *mut c_void,
        tail_out: *mut *const T,
    ) -> c_int {
        if !writable(stmt_out as usize, tail_out as usize) {
            return SQLITE_MISUSE;
        }
        let mut stmt = null_mut();
        let mut guest_tail = sql;
        let mut compile = || -> Result<c_int, c_int> {
            // Authorizers and virtual tables can call back during prepare.
            // Keep the connection alive with no map lock across the call.
            let _lease = connections().registration(db)?;
            let input = values::Input::sql(sql.cast(), bytes, encoding)?;
            let ptr = input.ptr.cast::<T>();
            let mut tail = null();
            let slot = if tail_out.is_null() {
                null_mut()
            } else {
                &mut tail
            };
            let rc = match self {
                Self::Basic(Some(f)) => f(db, ptr, input.len, &mut stmt, slot),
                Self::Flagged(Some(f), flags) => f(db, ptr, input.len, flags, &mut stmt, slot),
                _ => return Err(SQLITE_ERROR),
            };
            // SQLite reports a pointer into its input even when a statement
            // ends with a syntax error. Never expose an address in staged text.
            guest_tail = (tail as usize)
                .checked_sub(ptr as usize)
                .filter(|&n| n <= input.len as usize)
                .map_or(null(), |n| sql.cast::<u8>().wrapping_add(n).cast());
            Ok(rc)
        };
        let rc = compile().unwrap_or_else(|code| code);
        // A guest callback might have changed the output mappings.
        if !writable(stmt_out as usize, tail_out as usize) {
            if !stmt.is_null() {
                sqlite3_finalize(stmt);
            }
            return SQLITE_MISUSE;
        }
        stmt_out.write_unaligned(stmt);
        if !tail_out.is_null() {
            tail_out.write_unaligned(guest_tail);
        }
        rc
    }
}

#[cfg(test)]
mod tests;
