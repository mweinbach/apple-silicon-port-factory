// ABI reference: Wine 12.0-rc2 dlls/icu/icu.spec (Wine project authors,
// LGPL-2.1-or-later), include/icu.h (© 2016–2025 Unicode, Inc., Unicode-3.0).
// Semantics checked in libs/icucommon/{uscript,uscript_props,uchar,
// filterednormalizer2,normalizer2,loadednormalizer2impl}.cpp (Ram, Markus
// W. Scherer, Alan Liu and contributors, © 1996–2016 IBM and others,
// © 2016 and later Unicode, Inc. and others, Unicode-DFS-2016, see NOTICE.txt).
//! Script metadata and ownership for filtered normalizers.

use super::*;
use std::ptr::{null, null_mut};
use std::sync::Arc;

pub unsafe extern "win64" fn uscript_breaksBetweenLetters(script: i32) -> i8 {
    icu_sym!(
        "uscript_breaksBetweenLetters",
        unsafe extern "C" fn(i32) -> i8
    )
    .map_or(0, |get| get(script))
}

pub unsafe extern "win64" fn uscript_isCased(script: i32) -> i8 {
    icu_sym!("uscript_isCased", unsafe extern "C" fn(i32) -> i8).map_or(0, |get| get(script))
}

pub unsafe extern "win64" fn uscript_getUsage(script: i32) -> i32 {
    icu_sym!("uscript_getUsage", unsafe extern "C" fn(i32) -> i32).map_or(0, |get| get(script))
}

pub unsafe extern "win64" fn uscript_hasScript(codepoint: i32, script: i32) -> i8 {
    icu_sym!("uscript_hasScript", unsafe extern "C" fn(i32, i32) -> i8)
        .map_or(0, |has| has(codepoint, script))
}

pub unsafe extern "win64" fn uscript_getSampleString(
    script: i32,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let get = icu_sym!(
            "uscript_getSampleString",
            unsafe extern "C" fn(i32, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(checked_wide_output(
            dest,
            cap,
            &[],
            err,
            0,
            |out, n, local| get(script, out, n, local),
        ))
    })
}

// getCode returns a required length without copying a truncated list.
// getScriptExtensions, by contrast, fills as many UScriptCodes as fit.
// Stage a small array, then grow only to the number of actual script codes.
unsafe fn script_list(
    dest: *mut i32,
    capacity: i32,
    partial: bool,
    err: &mut i32,
    get: impl Fn(*mut i32, i32, &mut i32) -> i32,
) -> Result<i32, i32> {
    output(dest, capacity)?;
    let mut small = [0i32; 16];
    let mut extended = Vec::new();
    let mut buffer = &mut small[..];
    let incoming = *err;
    let mut count = get(buffer.as_mut_ptr(), capacity.min(buffer.len() as i32), err);
    if *err == U_BUFFER_OVERFLOW_ERROR
        && count > buffer.len() as i32
        && capacity > buffer.len() as i32
    {
        let need = count.min(capacity) as usize;
        extended
            .try_reserve_exact(need)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        extended.resize(need, 0);
        buffer = &mut extended;
        *err = incoming;
        count = get(buffer.as_mut_ptr(), need as i32, err);
    }
    if count > 0 && (!u_failure(*err) || (partial && *err == U_BUFFER_OVERFLOW_ERROR)) {
        for (i, &code) in buffer.iter().take(count.min(capacity) as usize).enumerate() {
            dest.add(i).write_unaligned(code);
        }
    }
    Ok(count)
}

pub unsafe extern "win64" fn uscript_getCode(
    name: *const c_char,
    dest: *mut i32,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let name = required_name(name)?;
        let get = icu_sym!(
            "uscript_getCode",
            unsafe extern "C" fn(*const c_char, *mut i32, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        script_list(dest, capacity, false, err, |out, cap, e| {
            get(name, out, cap, e)
        })
    })
}

pub unsafe extern "win64" fn uscript_getScriptExtensions(
    codepoint: i32,
    dest: *mut i32,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let get = icu_sym!(
            "uscript_getScriptExtensions",
            unsafe extern "C" fn(i32, *mut i32, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        script_list(dest, capacity, true, err, |out, cap, e| {
            get(codepoint, out, cap, e)
        })
    })
}

type CloseNormalizer = unsafe extern "C" fn(*mut c_void);

pub(super) struct Normalizer {
    raw: *mut c_void,
    close: Option<CloseNormalizer>,
    // ICU borrows both inputs. Freeze an independent snapshot of the guest
    // set and retain a reference to the underlying normalizer. Nesting
    // filtered normalizers remains valid after the caller closes a parent.
    _filter: Option<TemporaryUnicodeSet>,
    _base: Option<Arc<Normalizer>>,
}

// SAFETY: Normalizers are immutable. We freeze every native set before
// publication and the registry hands out shared Arc pins only.
unsafe impl Send for Normalizer {}
unsafe impl Sync for Normalizer {}

impl Drop for Normalizer {
    fn drop(&mut self) {
        if let Some(close) = self.close {
            unsafe { close(self.raw) }
        }
    }
}

fn normalizers() -> &'static Mutex<HashMap<usize, Arc<Normalizer>>> {
    static ENTRIES: OnceLock<Mutex<HashMap<usize, Arc<Normalizer>>>> = OnceLock::new();
    ENTRIES.get_or_init(Mutex::default)
}

pub(super) fn remember_singleton(raw: *const c_void, err: i32) -> *const c_void {
    if raw.is_null() || u_failure(err) {
        return null();
    }
    normalizers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(raw as usize)
        .or_insert_with(|| {
            Arc::new(Normalizer {
                raw: raw.cast_mut(),
                close: None,
                _filter: None,
                _base: None,
            })
        });
    raw
}

pub(super) fn pin_normalizer(raw: *const c_void) -> Option<Arc<Normalizer>> {
    normalizers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(raw as usize))
        .cloned()
}

pub unsafe extern "win64" fn unorm2_getInstance(
    package: *const c_char,
    name: *const c_char,
    mode: i32,
    status: *mut i32,
) -> *const c_void {
    with_status(status, null(), |err| {
        let name = required_name(name)?;
        let key = std::ffi::CStr::from_ptr(name).to_bytes();
        require(!key.is_empty() && (0..=3).contains(&mode))?;
        // Only system data is available. Never let a package or file name
        // from the guest select a host path through the native data loader.
        if !package.is_null() {
            return Err(U_UNSUPPORTED_ERROR);
        }
        if !matches!(key, b"nfc" | b"nfkc" | b"nfkc_cf" | b"nfkc_scf" | b"uts46") {
            return Err(U_FILE_ACCESS_ERROR);
        }
        let get = icu_sym!(
            "unorm2_getInstance",
            unsafe extern "C" fn(*const c_char, *const c_char, i32, *mut i32) -> *const c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(remember_singleton(get(null(), name, mode, err), *err))
    })
}

pub unsafe extern "win64" fn unorm2_openFiltered(
    base: *const c_void,
    filter_set: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let parent = pin_normalizer(base).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        let elements =
            read_set(filter_set, None, |set| Some(set.clone())).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        let filter = TemporaryUnicodeSet::from_elements(&elements)?;
        let freeze = icu_sym!("uset_freeze", unsafe extern "C" fn(*mut c_void))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = icu_sym!("unorm2_close", CloseNormalizer).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "unorm2_openFiltered",
            unsafe extern "C" fn(*const c_void, *const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        freeze(filter.raw);
        let raw = open(base, filter.raw, err);
        if raw.is_null() {
            return Err(if u_failure(*err) {
                *err
            } else {
                U_MEMORY_ALLOCATION_ERROR
            });
        }
        let normalizer = Arc::new(Normalizer {
            raw,
            close: Some(close),
            _filter: Some(filter),
            _base: Some(parent),
        });
        if u_failure(*err) {
            return Err(*err);
        }
        normalizers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(raw as usize, normalizer);
        Ok(raw)
    })
}

pub unsafe extern "win64" fn unorm2_close(normalizer: *mut c_void) {
    let mut entries = normalizers().lock().unwrap_or_else(|e| e.into_inner());
    let key = normalizer as usize;
    if entries
        .get(&key)
        .is_some_and(|handle| handle.close.is_some())
    {
        let removed = entries.remove(&key);
        drop(entries);
        drop(removed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(8))]
    struct Odd([u8; 32]);

    #[test]
    fn locale_script_lists_distinguish_preflight_and_prefix_writes() {
        unsafe {
            let (mut bytes, mut code) = (Odd([0x5a; 32]), Odd([0; 32]));
            let dest = bytes.0.as_mut_ptr().add(1).cast::<i32>();
            let err = code.0.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(uscript_getCode(c"ja".as_ptr(), null_mut(), 0, err), 3);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(uscript_getCode(c"ja".as_ptr(), dest, 1, err), 3);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(dest.read_unaligned(), 0x5a5a5a5a);
            err.write_unaligned(0);
            assert_eq!(uscript_getCode(c"ja".as_ptr(), dest, 3, err), 3);
            assert_eq!(
                [
                    dest.read_unaligned(),
                    dest.add(1).read_unaligned(),
                    dest.add(2).read_unaligned()
                ],
                [22, 20, 17]
            );
            assert_eq!(uscript_getScriptExtensions(0x30fc, dest, 1, err), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(dest.read_unaligned(), 20);
            assert_eq!(dest.add(1).read_unaligned(), 20);
            assert_eq!(uscript_getCode(null(), null_mut(), 5, err), 0);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            err.write_unaligned(0);
            assert_eq!(uscript_getCode(null(), dest, 1, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(uscript_hasScript(0x30fc, 20), 1);
            assert_eq!(uscript_hasScript(0x30fc, 22), 1);
            assert_eq!(uscript_hasScript(0x30fc, 25), 0);
            assert_eq!(uscript_getUsage(25), 5);
            assert_eq!(uscript_isCased(25), 1);
            assert_eq!(uscript_breaksBetweenLetters(17), 1);
            err.write_unaligned(0);
            assert_eq!(uscript_getSampleString(25, dest.cast(), 1, err), 1);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(dest.cast::<u16>().read_unaligned(), b'L' as u16);
            assert_eq!(
                crate::lookup("icu.dll", "uscript_getCode"),
                Some(uscript_getCode as *const ())
            );
        }
    }

    #[test]
    fn filtered_normalizers_keep_frozen_sets_and_nested_owners() {
        unsafe {
            let mut err = 0;
            let nfd = unorm2_getInstance(null(), c"nfc".as_ptr(), 1, &mut err);
            assert_eq!(nfd, unorm2_getNFDInstance(&mut err));
            assert!(!nfd.is_null());
            let set = uset_open(0xe9, 0xe9);
            let inner = unorm2_openFiltered(nfd, set, &mut err);
            let outer = unorm2_openFiltered(inner, set, &mut err);
            assert!(!outer.is_null() && err == 0);
            uset_clear(set);
            uset_close(set);
            unorm2_close(nfd.cast_mut());
            unorm2_close(inner);
            let text = [0xe9, 0xf1];
            let mut buffer = Odd([0x55; 32]);
            let out = buffer.0.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                unorm2_normalize(outer, text.as_ptr(), 2, out, 8, &mut err),
                3
            );
            assert_eq!(
                [
                    out.read_unaligned(),
                    out.add(1).read_unaligned(),
                    out.add(2).read_unaligned()
                ],
                [0x65, 0x301, 0xf1]
            );
            assert_eq!(out.add(3).read_unaligned(), 0);
            assert_eq!(unorm2_getCombiningClass(nfd, 0x301), 230);
            unorm2_close(outer);
            unorm2_close(outer);
            assert_eq!(
                unorm2_normalize(outer, text.as_ptr(), 2, out, 8, &mut err),
                0
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(unorm2_getInstance(c"custom".as_ptr(), c"nfc".as_ptr(), 0, &mut err).is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            assert_eq!(
                crate::lookup("icu.dll", "unorm2_openFiltered"),
                Some(unorm2_openFiltered as *const ())
            );
        }
    }
}
