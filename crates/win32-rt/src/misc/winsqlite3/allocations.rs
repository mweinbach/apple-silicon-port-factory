//! Ownership of buffers passed back to SQLite by guest virtual tables.
//!
//! Wine 12.0-rc2 include/winsqlite/winsqlite3.h and libs/sqlite3/sqlite3.c
//! (SQLite 3.54.1, public domain) require SQLite-allocated error messages
//! and owned idxStr. Neither readability nor sqlite3_msize can establish
//! ownership. A native free of a guest literal or stack address is invalid.

use super::*;

// Only guest-owned buffers cross this boundary. SQLite's internal
// allocations never enter this map. The lock never spans a native call.
fn buffers() -> &'static Mutex<HashMap<usize, usize>> {
    static LIVE: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn returned<T>(ptr: *mut T, bytes: usize) -> *mut T {
    if !ptr.is_null() {
        buffers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ptr as usize, bytes);
    }
    ptr
}

// Only for a fresh string returned by SQLite, never an untrusted guest
// address. Keep the terminating byte inside the validated range.
pub(super) unsafe fn returned_string(ptr: *mut c_char) -> *mut c_char {
    if ptr.is_null() {
        return ptr;
    }
    returned(ptr, CStr::from_ptr(ptr).to_bytes_with_nul().len())
}

fn remove<T>(ptr: *mut T) -> Option<usize> {
    if ptr.is_null() {
        return None;
    }
    buffers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(ptr as usize))
}

pub(super) fn relinquish<T>(ptr: *mut T) {
    remove(ptr);
}

pub(super) fn reallocate(
    old: *mut c_void,
    bytes: usize,
    native: impl FnOnce() -> *mut c_void,
) -> *mut c_void {
    let previous = remove(old);
    let new = native();
    // A failed resize with positive size preserves the original buffer.
    if new.is_null() && bytes > 0 {
        if let Some(size) = previous {
            returned(old, size);
        }
    }
    returned(new, bytes)
}

pub(super) unsafe fn take_string(text: *mut c_char) -> Result<*mut c_char, c_int> {
    if text.is_null() {
        return Ok(text);
    }
    // Claim exactly once and bound the NUL search to a known allocation.
    let bytes = remove(text).ok_or(SQLITE_MISUSE)?;
    if crate::kernel32::memory::inaccessible(text as usize, bytes, false).is_some() {
        return Err(SQLITE_MISUSE);
    }
    if libc::memchr(text.cast(), 0, bytes).is_null() {
        sqlite3_free(text.cast());
        return Err(SQLITE_MISUSE);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    unsafe fn transferred(text: *mut c_char, expected: &CStr) {
        assert!(!text.is_null());
        assert_eq!(take_string(text), Ok(text));
        assert_eq!(CStr::from_ptr(text), expected);
        assert_eq!(take_string(text), Err(SQLITE_MISUSE));
        sqlite3_free(text.cast());
    }

    #[test]
    fn sqlite3_guest_strings_survive_resize_and_transfer_once() {
        unsafe {
            let original = sqlite3_malloc64(6);
            assert!(!original.is_null());
            std::ptr::copy_nonoverlapping(c"owned".as_ptr(), original.cast(), 6);
            let grown = sqlite3_realloc(original, 24);
            assert!(!grown.is_null());
            assert!(sqlite3_realloc64(grown, u64::MAX).is_null());
            let shrunk = sqlite3_realloc64(grown, 6);
            assert!(!shrunk.is_null());
            assert_eq!(
                take_string(shrunk.cast::<c_char>().add(1)),
                Err(SQLITE_MISUSE)
            );
            transferred(shrunk.cast(), c"owned");

            let input = alloc_sqlite_cstring("quoted");
            let formatted = sqlite3_mprintf(c"[%z]".as_ptr(), input as u64, 0, 0, 0, 0, 0);
            if input != formatted {
                assert_eq!(take_string(input), Err(SQLITE_MISUSE));
            }
            transferred(formatted, c"[quoted]");
            let builder = sqlite3_str_new(null_mut());
            sqlite3_str_appendall(builder, c"assembled".as_ptr());
            let borrowed = sqlite3_str_value(builder);
            assert_eq!(take_string(borrowed), Err(SQLITE_MISUSE));
            transferred(sqlite3_str_finish(builder), c"assembled");
        }
    }

    #[test]
    fn sqlite3_guest_strings_reject_stale_foreign_and_unterminated_buffers() {
        unsafe {
            let mut local = [0u64; 4];
            let freed = alloc_sqlite_cstring("gone");
            sqlite3_free(freed.cast());
            for text in [
                local.as_mut_ptr().cast(),
                c"literal".as_ptr().cast_mut(),
                freed,
                usize::MAX as *mut c_char,
            ] {
                assert_eq!(take_string(text), Err(SQLITE_MISUSE));
            }
            let no_nul = sqlite3_malloc(3).cast::<c_char>();
            assert!(!no_nul.is_null());
            no_nul.write_bytes(b'x', 3);
            assert_eq!(take_string(no_nul), Err(SQLITE_MISUSE));
            let zero = alloc_sqlite_cstring("zero");
            assert!(sqlite3_realloc(zero.cast(), 0).is_null());
            assert_eq!(take_string(zero), Err(SQLITE_MISUSE));
        }
    }
}
