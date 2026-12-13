// Wine 12.0-rc2 dlls/icu/icu.spec (Wine project authors, LGPL-2.1-or-later)
// and include/icu.h (© 2016–2025 Unicode, Inc., Unicode-3.0).
// Catalog behavior follows libs/icucommon/ucat.cpp, Alan Liu, © 2003
// IBM and others, © 2016 and later Unicode, Inc. and others, Unicode-DFS-2016, see NOTICE.txt.
//! ICU catalog descriptors are resource bundles. Use the same lifetime and
//! package checks as ures_open, including the system-data-only restriction.

use super::*;

pub unsafe extern "win64" fn u_catopen(
    name: *const c_char,
    locale: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    ures_open(name, locale, status)
}

pub unsafe extern "win64" fn u_catclose(catalog: *mut c_void) {
    ures_close(catalog);
}

pub unsafe extern "win64" fn u_catgets(
    catalog: *mut c_void,
    set: i32,
    message: i32,
    fallback: *const u16,
    length: *mut i32,
    status: *mut i32,
) -> *const u16 {
    let key = format!("{set}%{message}\0");
    let found = ures_getStringByKey(catalog, key.as_ptr().cast(), length, status);
    if !found.is_null() {
        return found;
    }
    // u_catgets is unusual: even an incoming error returns the exact
    // fallback pointer and its UTF-16 length, without clearing the error.
    if text_span(length, 1, true) {
        let count = checked_text_len(fallback, -1).unwrap_or_default();
        length.write_unaligned(count as i32);
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn catalog_miss_retains_caller_text_and_reuses_bundle_lifetime() {
        unsafe {
            let mut err = 0;
            let cat = u_catopen(null(), c"root".as_ptr(), &mut err);
            assert!(!cat.is_null() && !u_failure(err));
            assert!(ures_getSize(cat) > 0);
            let mut raw = [0u64; 4];
            let fallback = raw.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            for (i, unit) in "missing".encode_utf16().enumerate() {
                fallback.add(i).write_unaligned(unit);
            }
            let len = raw.as_mut_ptr().cast::<u8>().add(21).cast::<i32>();
            assert_eq!(u_catgets(cat, 17, 29, fallback, len, &mut err), fallback);
            assert_eq!(err, U_MISSING_RESOURCE_ERROR);
            assert_eq!(len.read_unaligned(), 7);
            err = U_INVALID_FORMAT_ERROR;
            len.write_unaligned(-1);
            assert_eq!(u_catgets(cat, 0, 0, fallback, len, &mut err), fallback);
            assert_eq!(len.read_unaligned(), 7);
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            u_catclose(cat);
            assert_eq!(ures_getSize(cat), 0);
            assert_eq!(
                crate::lookup("icu.dll", "u_catgets"),
                Some(u_catgets as *const ())
            );
        }
    }
}
