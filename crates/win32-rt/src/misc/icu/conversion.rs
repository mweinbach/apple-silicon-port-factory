// ABI declarations follow Wine 12.0-rc2 dlls/icu/icu.spec (Copyright
// 1993-2026 the Wine project authors, LGPL-2.1-or-later) and include/icu.h
// (Copyright © 2016-2025 Unicode, Inc., Unicode-3.0). The native data and
// implementation here are Apple's installed libicucore.

use super::required_name as name;
use super::*;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// Unaligned stream arguments live in aligned storage during a host call.
// Translate a callback's cursors back to their original addresses. This lets
// guest callbacks compare cursors with saved pointers, inspect earlier output,
// or call a writer that advances the cursor. Nested writers get their own
// short-lived frame. No TLS borrow crosses the native or guest call.
struct Staged {
    host: *mut u8,
    guest: *mut u8,
    len: usize,
    offset_padding: usize,
    write: bool,
    published: usize,
}

thread_local! {
    static STAGED: std::cell::RefCell<Vec<Staged>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct StagedGuard;

impl Drop for StagedGuard {
    fn drop(&mut self) {
        STAGED.with_borrow_mut(|stack| {
            stack.pop();
        });
    }
}

unsafe fn guest_range<T>(
    start: *const T,
    end: *const T,
    output: bool,
) -> Result<(*const T, *const T), i32> {
    if start.is_null() || end < start {
        return Ok((start, end));
    }
    STAGED.with_borrow_mut(|stack| {
        for stage in stack.iter_mut().rev() {
            let host = stage.host as usize;
            if (start as usize) < host
                || (end as usize) > host + stage.len
                || (output && !stage.write)
            {
                continue;
            }
            let first = start as usize - host;
            let last = end as usize - host;
            if stage.write {
                // Publish only freshly converted units on a stream. A pivot
                // buffer may also become the source for the reverse direction.
                let (from, to) = if output {
                    let from = if stage.published > first {
                        0
                    } else {
                        stage.published
                    };
                    stage.published = first;
                    (from, first)
                } else {
                    (first, last)
                };
                require(text_span(stage.guest.wrapping_add(from), to - from, true))?;
                std::ptr::copy_nonoverlapping(
                    stage.host.add(from),
                    stage.guest.wrapping_add(from),
                    to - from,
                );
            }
            return Ok((
                stage.guest.wrapping_add(first).cast_const().cast(),
                stage.guest.wrapping_add(last).cast_const().cast(),
            ));
        }
        Ok((start, end))
    })
}

unsafe fn sync_writer<T>(host: *mut T, guest: *mut T, units: usize) -> bool {
    if host != guest && units != 0 {
        if !text_span(guest, units, false) {
            return false;
        }
        let bytes = units * std::mem::size_of::<T>();
        std::ptr::copy_nonoverlapping(guest.cast::<u8>(), host.cast::<u8>(), bytes);
    }
    true
}

// A bytewise round trip preserves untouched bytes on short output, partial
// conversions, and errors, including any uninitialized tail. The scratch
// allocation has length zero: no typed value is read from a guest out buffer.
// For aligned arguments including char data, validate the entire span and use
// it directly. The host must not retain a pointer supplied by this helper.
unsafe fn buffer<T, R>(
    guest: *mut T,
    count: usize,
    write: bool,
    call: impl FnOnce(*mut T) -> R,
) -> Result<R, i32> {
    padded_buffer(guest, count, write, 0, call)
}

unsafe fn padded_buffer<T, R>(
    guest: *mut T,
    count: usize,
    write: bool,
    offset_padding: usize,
    call: impl FnOnce(*mut T) -> R,
) -> Result<R, i32> {
    require(text_span(guest, count, write))?;
    if count == 0 || (guest.is_aligned() && offset_padding == 0) {
        return Ok(call(guest));
    }
    require(!write || text_span(guest, count, false))?;
    let mut staged = Vec::<T>::new();
    staged
        .try_reserve_exact(
            count
                .checked_add(offset_padding)
                .ok_or(U_MEMORY_ALLOCATION_ERROR)?,
        )
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    let local = staged.as_mut_ptr();
    let bytes = count * std::mem::size_of::<T>();
    std::ptr::copy_nonoverlapping(guest.cast::<u8>(), local.cast::<u8>(), bytes);
    STAGED.with_borrow_mut(|stack| {
        stack.push(Staged {
            host: local.cast(),
            guest: guest.cast(),
            len: bytes,
            offset_padding,
            write,
            published: 0,
        })
    });
    let guard = StagedGuard;
    let result = call(local);
    drop(guard);
    if write {
        require(text_span(guest, count, true))?;
        std::ptr::copy_nonoverlapping(local.cast::<u8>(), guest.cast::<u8>(), bytes);
    }
    Ok(result)
}

unsafe fn with_output<T, R>(
    dest: *mut T,
    cap: i32,
    call: impl FnOnce(*mut T) -> R,
) -> Result<R, i32> {
    require(cap >= 0)?;
    buffer(dest, cap as usize, true, call)
}

unsafe fn inout<T: Copy>(slot: *mut T) -> Result<T, i32> {
    require(text_span(slot, 1, true))?;
    Ok(slot.read_unaligned())
}

type NativeClose = unsafe extern "C" fn(*mut c_void);

// Resolve the matching destructor before opening an object. Keep ownership
// in the first field of each record so close runs before any callback pins
// or borrowed text and binary data are released.
struct NativeObject {
    addr: usize,
    close: NativeClose,
}

impl NativeObject {
    unsafe fn opened(raw: *mut c_void, err: i32, close: NativeClose) -> Result<Self, i32> {
        let ptr = dates::opened(raw, err, close)?;
        Ok(Self {
            addr: ptr as usize,
            close,
        })
    }
}

impl Drop for NativeObject {
    fn drop(&mut self) {
        unsafe { (self.close)(self.addr as *mut c_void) }
    }
}

// Converters are shared with the original ucnv_* entry points. Keep their
// native pointer identity, but only accept pointers from successful opens.
// A lease also defers close until an in-flight conversion returns. No registry
// lock is held across native code, which can run converter callbacks.
struct Converter {
    _native: NativeObject,
    actions: ActionPins,
    busy: AtomicBool,
}

fn close_converter_fn() -> Result<NativeClose, i32> {
    icu_sym!("ucnv_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)
}

fn converters() -> &'static Mutex<HashMap<usize, Arc<Converter>>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Arc<Converter>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub(super) struct ConverterLease(Arc<Converter>);

impl Drop for ConverterLease {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

unsafe fn track_converter(
    raw: *mut c_void,
    err: i32,
    close: NativeClose,
    actions: ActionPins,
) -> Result<*mut c_void, i32> {
    let converter = Arc::new(Converter {
        _native: NativeObject::opened(raw, err, close)?,
        actions,
        busy: AtomicBool::new(false),
    });
    converters()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw as usize, converter);
    Ok(raw)
}

pub(super) fn converter_lease(cnv: *const c_void) -> Option<ConverterLease> {
    let table = converters().lock().unwrap_or_else(|e| e.into_inner());
    let converter = table.get(&(cnv as usize))?;
    if converter.busy.swap(true, Ordering::Acquire) {
        return None;
    }
    Some(ConverterLease(converter.clone()))
}

pub(super) fn close_converter(cnv: *mut c_void) {
    let removed = converters()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(cnv as usize));
    drop(removed);
}

unsafe fn converter_call<T>(
    cnv: *const c_void,
    status: *mut i32,
    failure: T,
    op: impl FnOnce(&mut i32) -> Result<T, i32>,
) -> T {
    with_status(status, failure, |err| {
        let _lease = converter_lease(cnv).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        op(err)
    })
}

// Metadata is available to callbacks while the active converter is
// being initialized, reset, converted or closed. It must still be leased
// normally if a different thread or converter is involved.
unsafe fn converter_query<T>(
    cnv: *const c_void,
    status: *mut i32,
    failure: T,
    op: impl FnOnce(&mut i32) -> Result<T, i32>,
) -> T {
    with_status(status, failure, |err| {
        let _lease = callback_lease(cnv)?;
        op(err)
    })
}

// Windows permits a mutable ICU default converter. Darwin builds normally
// fix it to UTF-8, and in any case share their process default with the OS.
// Keep this override local to the guest APIs and own the canonical name.
#[derive(Default)]
struct ConverterDefaults {
    active: Option<Arc<CString>>,
    // ICU returns a borrowed library-owned pointer. Keep each distinct
    // installed canonical name alive even if the guest resets the default.
    names: std::collections::HashSet<Arc<CString>>,
}

fn default_converter() -> &'static Mutex<ConverterDefaults> {
    static OVERRIDE: OnceLock<Mutex<ConverterDefaults>> = OnceLock::new();
    OVERRIDE.get_or_init(Default::default)
}

fn default_snapshot() -> Option<Arc<CString>> {
    default_converter()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active
        .clone()
}

fn use_default(p: *const c_char, default: &Option<Arc<CString>>) -> *const c_char {
    if p.is_null() {
        default.as_ref().map_or(null(), |s| s.as_ptr())
    } else {
        p
    }
}

pub unsafe extern "win64" fn ucnv_setDefaultName(alias: *const c_char) {
    let replacement = if alias.is_null() {
        None
    } else {
        let mut err = 0;
        let cnv = ucnv_open(alias, &mut err);
        if cnv.is_null() {
            return;
        }
        let canonical = ucnv_getName(cnv, &mut err);
        let owned = (!canonical.is_null() && !u_failure(err))
            .then(|| Arc::new(std::ffi::CStr::from_ptr(canonical).to_owned()));
        close_converter(cnv);
        if owned.is_none() {
            return;
        }
        owned
    };
    let mut state = default_converter()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    state.active = match replacement {
        None => None,
        Some(name) => {
            if let Some(previous) = state.names.get(&name) {
                Some(previous.clone())
            } else {
                if state.names.try_reserve(1).is_err() {
                    return;
                }
                state.names.insert(name.clone());
                Some(name)
            }
        }
    };
}

pub(super) unsafe fn ucnv_getDefaultName() -> *const c_char {
    if let Some(name) = default_snapshot() {
        return name.as_ptr();
    }
    if let Some(get) = icu_sym!(
        "ucnv_getDefaultName",
        unsafe extern "C" fn() -> *const c_char
    ) {
        let p = get();
        if !p.is_null() {
            return p;
        }
    }
    c"UTF-8".as_ptr()
}

pub(super) unsafe fn ucnv_open(alias: *const c_char, status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucnv_open",
            unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let default = if alias.is_null() {
            default_snapshot()
        } else {
            None
        };
        let p = use_default(optional_name(alias)?, &default);
        let close = close_converter_fn()?;
        track_converter(open(p, err), *err, close, ActionPins::default())
    })
}

pub(super) unsafe fn ucnv_openU(alias: *const u16, status: *mut i32) -> *mut c_void {
    if alias.is_null() {
        return ucnv_open(null(), status);
    }
    with_status(status, null_mut(), |err| {
        // Wine's ucnv_openU in libs/icucommon/ucnv.cpp converts the ID
        // through the default converter before ucnv_open. Bound both its
        // UTF-16 length and its byte representation, including the NUL.
        const MAX_NAME: usize = 60; // UCNV_MAX_CONVERTER_NAME_LENGTH
        let n = checked_terminated_len(alias, MAX_NAME)?;
        require(n < MAX_NAME)?;
        let mut name = [0 as c_char; MAX_NAME];
        let mut local = U_ZERO_ERROR;
        let default = ucnv_open(null(), &mut local);
        if default.is_null() {
            return Err(if u_failure(local) {
                local
            } else {
                U_INTERNAL_PROGRAM_ERROR
            });
        }
        let len = ucnv_fromUChars(
            default,
            name.as_mut_ptr(),
            MAX_NAME as i32,
            alias,
            n as i32,
            &mut local,
        );
        close_converter(default);
        if u_failure(local) && local != U_BUFFER_OVERFLOW_ERROR {
            return Err(local);
        }
        require(local != U_BUFFER_OVERFLOW_ERROR && (0..MAX_NAME as i32).contains(&len))?;
        name[len as usize] = 0;
        Ok(ucnv_open(name.as_ptr(), err))
    })
}

pub(super) unsafe fn ucnv_toUChars(
    cnv: *mut c_void,
    dest: *mut u16,
    dest_cap: i32,
    src: *const c_char,
    src_len: i32,
    status: *mut i32,
) -> i32 {
    converter_call(cnv, status, 0, |err| {
        let convert = icu_sym!(
            "ucnv_toUChars",
            unsafe extern "C" fn(*mut c_void, *mut u16, i32, *const c_char, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let n = checked_text_len(src, src_len)?;
        with_output(dest, dest_cap, |out| {
            convert(cnv, out, dest_cap, src, n as i32, err)
        })
    })
}

pub(super) unsafe fn ucnv_fromUChars(
    cnv: *mut c_void,
    dest: *mut c_char,
    dest_cap: i32,
    src: *const u16,
    src_len: i32,
    status: *mut i32,
) -> i32 {
    converter_call(cnv, status, 0, |err| {
        let convert = icu_sym!(
            "ucnv_fromUChars",
            unsafe extern "C" fn(*mut c_void, *mut c_char, i32, *const u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let n = checked_text_len(src, src_len)?;
        output(dest, dest_cap)?;
        buffer(src.cast_mut(), n, false, |p| {
            convert(cnv, dest, dest_cap, p, n as i32, err)
        })
    })
}

pub(super) unsafe fn ucnv_convert(
    to_name: *const c_char,
    from_name: *const c_char,
    target: *mut c_char,
    target_cap: i32,
    source: *const c_char,
    source_len: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let convert = icu_sym!(
            "ucnv_convert",
            unsafe extern "C" fn(
                *const c_char,
                *const c_char,
                *mut c_char,
                i32,
                *const c_char,
                i32,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!source.is_null())?;
        output(target, target_cap)?;
        let n = checked_text_len(source, source_len)?;
        let default = if to_name.is_null() || from_name.is_null() {
            default_snapshot()
        } else {
            None
        };
        let to = use_default(optional_name(to_name)?, &default);
        let from = use_default(optional_name(from_name)?, &default);
        Ok(convert(to, from, target, target_cap, source, n as i32, err))
    })
}

pub unsafe extern "win64" fn ucnv_openCCSID(
    codepage: i32,
    platform: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucnv_openCCSID",
            unsafe extern "C" fn(i32, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = close_converter_fn()?;
        track_converter(
            open(codepage, platform, err),
            *err,
            close,
            ActionPins::default(),
        )
    })
}

// Multi-step lookups must operate on a single bounded snapshot. In
// particular, ICU's alias fill API carries no capacity parameter.
unsafe fn snapshot_name(p: *const c_char) -> Result<CString, i32> {
    let mut bytes = checked_text_input(p.cast::<u8>(), -1)?;
    bytes
        .try_reserve(1)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    CString::new(bytes).map_err(|_| U_ILLEGAL_ARGUMENT_ERROR)
}

pub unsafe extern "win64" fn ucnv_openPackage(
    package: *const c_char,
    converter: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucnv_openPackage",
            unsafe extern "C" fn(*const c_char, *const c_char, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        // ICU package names may otherwise be interpreted as host filesystem
        // paths. Only open data items in installed ICU packages.
        unsafe fn snapshot(p: *const c_char) -> Result<CString, i32> {
            let id = snapshot_name(p)?;
            if id
                .as_bytes()
                .iter()
                .any(|b| matches!(b, b'/' | b'\\' | b':'))
            {
                return Err(U_FILE_ACCESS_ERROR);
            }
            Ok(id)
        }
        let data = (!package.is_null())
            .then(|| snapshot(package))
            .transpose()?;
        let item = snapshot(converter)?;
        let close = close_converter_fn()?;
        let raw = open(
            data.as_ref().map_or(null(), |s| s.as_ptr()),
            item.as_ptr(),
            err,
        );
        track_converter(raw, *err, close, ActionPins::default())
    })
}

pub unsafe extern "win64" fn ucnv_clone(cnv: *const c_void, status: *mut i32) -> *mut c_void {
    let Some(clone) = icu_sym!(
        "ucnv_clone",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
    ) else {
        // ICU 71 introduced ucnv_clone as the heap-owned form of
        // ucnv_safeClone. Older hosts provide that same operation.
        return ucnv_safeClone(cnv, null_mut(), null_mut(), status);
    };
    converter_call(cnv, status, null_mut(), |err| {
        let close = close_converter_fn()?;
        let (raw, actions) = clone_scope(cnv, || clone(cnv, err))?;
        track_converter(raw, *err, close, actions)
    })
}

pub unsafe extern "win64" fn ucnv_safeClone(
    cnv: *const c_void,
    _stack: *mut c_void,
    size: *mut i32,
    status: *mut i32,
) -> *mut c_void {
    converter_call(cnv, status, null_mut(), |err| {
        let clone = icu_sym!(
            "ucnv_safeClone",
            unsafe extern "C" fn(*const c_void, *mut c_void, *mut i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        // The deprecated caller-buffer optimization is optional since ICU 52.
        // Request heap ownership so a guest stack address is never retained.
        let mut local_size = if size.is_null() { 0 } else { inout(size)? };
        let preflight = !size.is_null() && local_size <= 0;
        let close = close_converter_fn()?;
        let (result, actions) = clone_scope(cnv, || {
            clone(
                cnv,
                null_mut(),
                if size.is_null() {
                    null_mut()
                } else {
                    &mut local_size
                },
                err,
            )
        })?;
        if !size.is_null() {
            if !text_span(size, 1, true) {
                if !result.is_null() {
                    close(result);
                }
                return Err(U_ILLEGAL_ARGUMENT_ERROR);
            }
            size.write_unaligned(local_size);
        }
        if preflight && result.is_null() {
            return Ok(null_mut());
        }
        track_converter(result, *err, close, actions)
    })
}

pub unsafe extern "win64" fn ucnv_countAliases(alias: *const c_char, status: *mut i32) -> u16 {
    with_status(status, 0, |err| {
        let count = icu_sym!(
            "ucnv_countAliases",
            unsafe extern "C" fn(*const c_char, *mut i32) -> u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(count(name(alias)?, err))
    })
}

pub unsafe extern "win64" fn ucnv_getAlias(
    alias: *const c_char,
    n: u16,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        let get = icu_sym!(
            "ucnv_getAlias",
            unsafe extern "C" fn(*const c_char, u16, *mut i32) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(name(alias)?, n, err))
    })
}

pub unsafe extern "win64" fn ucnv_getAliases(
    alias: *const c_char,
    aliases: *mut *const c_char,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let count = icu_sym!(
            "ucnv_countAliases",
            unsafe extern "C" fn(*const c_char, *mut i32) -> u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let get = icu_sym!(
            "ucnv_getAliases",
            unsafe extern "C" fn(*const c_char, *mut *const c_char, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let alias = snapshot_name(alias)?;
        let n = count(alias.as_ptr(), err);
        if u_failure(*err) {
            return Ok(());
        }
        require(!aliases.is_null())?;
        buffer(aliases, n as usize, true, |out| {
            get(alias.as_ptr(), out, err)
        })
    })
}

pub unsafe extern "win64" fn ucnv_countStandards() -> u16 {
    icu_sym!("ucnv_countStandards", unsafe extern "C" fn() -> u16).map_or(0, |f| f())
}

pub unsafe extern "win64" fn ucnv_getStandard(n: u16, status: *mut i32) -> *const c_char {
    with_status(status, null(), |err| {
        let get = icu_sym!(
            "ucnv_getStandard",
            unsafe extern "C" fn(u16, *mut i32) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(n, err))
    })
}

type ConverterName = unsafe extern "C" fn(*const c_char, *const c_char, *mut i32) -> *const c_char;

pub unsafe extern "win64" fn ucnv_getCanonicalName(
    alias: *const c_char,
    standard: *const c_char,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        let get = icu_sym!("ucnv_getCanonicalName", ConverterName).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(name(alias)?, name(standard)?, err))
    })
}

pub unsafe extern "win64" fn ucnv_getStandardName(
    alias: *const c_char,
    standard: *const c_char,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        let get = icu_sym!("ucnv_getStandardName", ConverterName).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(name(alias)?, name(standard)?, err))
    })
}

pub unsafe extern "win64" fn ucnv_openAllNames(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucnv_openAllNames",
            unsafe extern "C" fn(*mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(open(err), *err))
    })
}

pub unsafe extern "win64" fn ucnv_openStandardNames(
    alias: *const c_char,
    standard: *const c_char,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucnv_openStandardNames",
            unsafe extern "C" fn(*const c_char, *const c_char, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(
            open(name(alias)?, name(standard)?, err),
            *err,
        ))
    })
}

pub unsafe extern "win64" fn ucnv_detectUnicodeSignature(
    source: *const c_char,
    length: i32,
    signature_length: *mut i32,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        let detect = icu_sym!(
            "ucnv_detectUnicodeSignature",
            unsafe extern "C" fn(*const c_char, i32, *mut i32, *mut i32) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!source.is_null())?;
        optional_output(signature_length)?;
        let n = checked_text_len(source, length)?;
        let mut size = 0;
        let result = detect(source, n as i32, &mut size, err);
        if !signature_length.is_null() && !u_failure(*err) {
            signature_length.write_unaligned(size);
        }
        Ok(result)
    })
}

pub unsafe extern "win64" fn ucnv_flushCache() -> i32 {
    icu_sym!("ucnv_flushCache", unsafe extern "C" fn() -> i32).map_or(0, |f| f())
}

type ConverterNumber = unsafe extern "C" fn(*const c_void, *mut i32) -> i32;

pub unsafe extern "win64" fn ucnv_getCCSID(cnv: *const c_void, status: *mut i32) -> i32 {
    converter_query(cnv, status, -1, |err| {
        let get = icu_sym!("ucnv_getCCSID", ConverterNumber).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(cnv, err))
    })
}

pub unsafe extern "win64" fn ucnv_getPlatform(cnv: *const c_void, status: *mut i32) -> i32 {
    converter_query(cnv, status, -1, |err| {
        let get = icu_sym!("ucnv_getPlatform", ConverterNumber).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(cnv, err))
    })
}

pub unsafe extern "win64" fn ucnv_fromUCountPending(cnv: *const c_void, status: *mut i32) -> i32 {
    converter_query(cnv, status, -1, |err| {
        let get = icu_sym!("ucnv_fromUCountPending", ConverterNumber).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(cnv, err))
    })
}

pub unsafe extern "win64" fn ucnv_toUCountPending(cnv: *const c_void, status: *mut i32) -> i32 {
    converter_query(cnv, status, -1, |err| {
        let get = icu_sym!("ucnv_toUCountPending", ConverterNumber).ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(cnv, err))
    })
}

pub unsafe extern "win64" fn ucnv_isAmbiguous(cnv: *const c_void) -> i8 {
    let Ok(_lease) = callback_lease(cnv) else {
        return 0;
    };
    icu_sym!(
        "ucnv_isAmbiguous",
        unsafe extern "C" fn(*const c_void) -> i8
    )
    .map_or(0, |f| f(cnv))
}

pub unsafe extern "win64" fn ucnv_isFixedWidth(cnv: *mut c_void, status: *mut i32) -> i8 {
    converter_query(cnv, status, 0, |err| {
        let get = icu_sym!(
            "ucnv_isFixedWidth",
            unsafe extern "C" fn(*mut c_void, *mut i32) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(cnv, err))
    })
}

pub unsafe extern "win64" fn ucnv_usesFallback(cnv: *const c_void) -> i8 {
    let Ok(_lease) = callback_lease(cnv) else {
        return 0;
    };
    icu_sym!(
        "ucnv_usesFallback",
        unsafe extern "C" fn(*const c_void) -> i8
    )
    .map_or(0, |f| f(cnv))
}

pub unsafe extern "win64" fn ucnv_setFallback(cnv: *mut c_void, enable: i8) {
    let Some(_lease) = converter_lease(cnv) else {
        return;
    };
    if let Some(set) = icu_sym!("ucnv_setFallback", unsafe extern "C" fn(*mut c_void, i8)) {
        set(cnv, enable);
    }
}

pub unsafe extern "win64" fn ucnv_getStarters(
    cnv: *const c_void,
    starters: *mut i8,
    status: *mut i32,
) {
    converter_query(cnv, status, (), |err| {
        let get = icu_sym!(
            "ucnv_getStarters",
            unsafe extern "C" fn(*const c_void, *mut i8, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(text_span(starters, 256, true))?;
        get(cnv, starters, err);
        Ok(())
    })
}

pub unsafe extern "win64" fn ucnv_getDisplayName(
    cnv: *const c_void,
    locale: *const c_char,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    converter_query(cnv, status, 0, |err| {
        let get = icu_sym!(
            "ucnv_getDisplayName",
            unsafe extern "C" fn(*const c_void, *const c_char, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let locale = locale::optional_locale(locale)?;
        with_output(dest, cap, |out| get(cnv, locale, out, cap, err))
    })
}

pub unsafe extern "win64" fn ucnv_fixFileSeparator(
    cnv: *const c_void,
    source: *mut u16,
    length: i32,
) {
    let Ok(_lease) = callback_lease(cnv) else {
        return;
    };
    let Some(fix) = icu_sym!(
        "ucnv_fixFileSeparator",
        unsafe extern "C" fn(*const c_void, *mut u16, i32)
    ) else {
        return;
    };
    if !source.is_null() && length > 0 {
        let _ = with_output(source, length, |text| fix(cnv, text, length));
    }
}

pub unsafe extern "win64" fn ucnv_setSubstChars(
    cnv: *mut c_void,
    chars: *const c_char,
    length: i8,
    status: *mut i32,
) {
    converter_call(cnv, status, (), |err| {
        let set = icu_sym!(
            "ucnv_setSubstChars",
            unsafe extern "C" fn(*mut c_void, *const c_char, i8, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        // UCNV_MAX_SUBCHAR_LEN is four bytes even on stateful encodings
        // whose maximum output sequence can be longer. Longer replacements
        // belong to ucnv_setSubstString, which allocates separate storage.
        if length > 4 {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        require(length > 0 && text_span(chars, length as usize, false))?;
        set(cnv, chars, length, err);
        Ok(())
    })
}

pub unsafe extern "win64" fn ucnv_setSubstString(
    cnv: *mut c_void,
    chars: *const u16,
    length: i32,
    status: *mut i32,
) {
    converter_call(cnv, status, (), |err| {
        let set = icu_sym!(
            "ucnv_setSubstString",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let n = checked_text_len(chars, length)?;
        // ICU validates the substitution using a temporary converter clone.
        let (result, _pins) = clone_scope(cnv, || {
            buffer(chars.cast_mut(), n, false, |src| {
                set(cnv, src, n as i32, err)
            })
        })?;
        result
    })
}

type GetUnits<T> = unsafe extern "C" fn(*const c_void, *mut T, *mut i8, *mut i32);

unsafe fn get_units<T>(
    cnv: *const c_void,
    dest: *mut T,
    length: *mut i8,
    status: *mut i32,
    get: Option<GetUnits<T>>,
) {
    converter_query(cnv, status, (), |err| {
        let get = get.ok_or(U_UNSUPPORTED_ERROR)?;
        let mut n = inout(length)?;
        // At zero capacity ICU can report an empty substitution. The
        // invalid-sequence readers instead reject a null destination.
        require(!dest.is_null() || n == 0)?;
        if n < 0 {
            return Err(U_INDEX_OUTOFBOUNDS_ERROR);
        }
        with_output(dest, n as i32, |out| get(cnv, out, &mut n, err))?;
        length.write_unaligned(n);
        Ok(())
    })
}

pub unsafe extern "win64" fn ucnv_getInvalidChars(
    cnv: *const c_void,
    dest: *mut c_char,
    length: *mut i8,
    status: *mut i32,
) {
    get_units(
        cnv,
        dest,
        length,
        status,
        icu_sym!("ucnv_getInvalidChars", GetUnits<c_char>),
    )
}

pub unsafe extern "win64" fn ucnv_getInvalidUChars(
    cnv: *const c_void,
    dest: *mut u16,
    length: *mut i8,
    status: *mut i32,
) {
    get_units(
        cnv,
        dest,
        length,
        status,
        icu_sym!("ucnv_getInvalidUChars", GetUnits<u16>),
    )
}

pub unsafe extern "win64" fn ucnv_getSubstChars(
    cnv: *const c_void,
    dest: *mut c_char,
    length: *mut i8,
    status: *mut i32,
) {
    get_units(
        cnv,
        dest,
        length,
        status,
        icu_sym!("ucnv_getSubstChars", GetUnits<c_char>),
    )
}

// Convert opaque native USet values into the same guest set representation
// used by uset_*. Preserve the destination on host failure.
unsafe fn fill_set(
    dest: *mut c_void,
    create: bool,
    op: impl FnOnce(*mut c_void) -> Result<(), i32>,
) -> Result<*mut c_void, i32> {
    if !dest.is_null() || !create {
        let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
        let set = sets.get(&(dest as usize)).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        if set.frozen {
            return Err(U_NO_WRITE_PERMISSION);
        }
    }
    let native = TemporaryUnicodeSet::empty()?;
    op(native.raw)?;
    let elements = snapshot_unicode_set(native.raw)?;
    if dest.is_null() {
        return Ok(register_unicode_set(elements, false, None));
    }
    let mut sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
    let set = sets
        .get_mut(&(dest as usize))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
    if set.frozen {
        return Err(U_NO_WRITE_PERMISSION);
    }
    set.elements = elements;
    set.pattern = None;
    Ok(dest)
}

pub unsafe extern "win64" fn ucnv_getUnicodeSet(
    cnv: *const c_void,
    set: *mut c_void,
    which: i32,
    status: *mut i32,
) {
    converter_query(cnv, status, (), |err| {
        let get = icu_sym!(
            "ucnv_getUnicodeSet",
            unsafe extern "C" fn(*const c_void, *mut c_void, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(matches!(which, 0 | 1))?;
        fill_set(set, false, |raw| {
            get(cnv, raw, which, err);
            if u_failure(*err) {
                Err(*err)
            } else {
                Ok(())
            }
        })?;
        Ok(())
    })
}

pub unsafe extern "win64" fn ucnv_toAlgorithmic(
    kind: i32,
    cnv: *mut c_void,
    target: *mut c_char,
    cap: i32,
    source: *const c_char,
    length: i32,
    status: *mut i32,
) -> i32 {
    converter_call(cnv, status, 0, |err| {
        let convert = icu_sym!(
            "ucnv_toAlgorithmic",
            unsafe extern "C" fn(
                i32,
                *mut c_void,
                *mut c_char,
                i32,
                *const c_char,
                i32,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!source.is_null())?;
        let n = checked_text_len(source, length)?;
        with_output(target, cap, |out| {
            convert(kind, cnv, out, cap, source, n as i32, err)
        })
    })
}

pub unsafe extern "win64" fn ucnv_fromAlgorithmic(
    cnv: *mut c_void,
    kind: i32,
    target: *mut c_char,
    cap: i32,
    source: *const c_char,
    length: i32,
    status: *mut i32,
) -> i32 {
    converter_call(cnv, status, 0, |err| {
        let convert = icu_sym!(
            "ucnv_fromAlgorithmic",
            unsafe extern "C" fn(
                *mut c_void,
                i32,
                *mut c_char,
                i32,
                *const c_char,
                i32,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!source.is_null())?;
        let n = checked_text_len(source, length)?;
        with_output(target, cap, |out| {
            convert(cnv, kind, out, cap, source, n as i32, err)
        })
    })
}

// Wine 12.0-rc2 libs/icucommon/ustr_cnv.cpp (Markus W. Scherer,
// Copyright 1998-2014 IBM and others, © 2016+ Unicode, Inc., Unicode-3.0)
// uses the default converter for the narrow/wide string-copy helpers.
// strncpy limits both input and output, emits partial sequences on overflow,
// and writes at most one terminator. strcpy has no explicit output bound, so
// preflight on the same converter before touching the destination.
enum DefaultCopy<S, D> {
    Full(unsafe fn(*mut c_void, *mut D, i32, *const S, i32, *mut i32) -> i32),
    Bounded(i32, Option<Stream<S, D>>),
}

unsafe fn copy_default<S: Copy + Default + PartialEq, D: Default>(
    dst: *mut D,
    src: *const S,
    operation: DefaultCopy<S, D>,
) -> *mut D {
    if src.is_null() || dst.is_null() || matches!(operation, DefaultCopy::Bounded(n, _) if n <= 0) {
        return dst;
    }
    if !text_span(dst, 1, true) {
        return dst;
    }
    let mut err = 0;
    let cnv = ucnv_open(null(), &mut err);
    if cnv.is_null() {
        dst.write_unaligned(D::default());
        return dst;
    }
    match operation {
        DefaultCopy::Full(convert) => {
            let required = convert(cnv, null_mut(), 0, src, -1, &mut err);
            const MAX_STRLEN: i32 = 0x0fff_ffff;
            if !(0..MAX_STRLEN).contains(&required) {
                err = U_INDEX_OUTOFBOUNDS_ERROR;
            } else if !u_failure(err) || err == U_BUFFER_OVERFLOW_ERROR {
                err = 0;
                convert(cnv, dst, required + 1, src, -1, &mut err);
            }
        }
        DefaultCopy::Bounded(n, convert) => match checked_terminated_len(src, n as usize) {
            Ok(length) => {
                let mut source = src;
                let mut target = dst;
                let limit = dst.wrapping_add(n as usize);
                stream(
                    cnv,
                    &mut target,
                    limit,
                    &mut source,
                    src.wrapping_add(length),
                    null_mut(),
                    1,
                    &mut err,
                    convert,
                );
                if err == U_BUFFER_OVERFLOW_ERROR {
                    err = 0;
                }
                if !u_failure(err) && target < limit {
                    target.write_unaligned(D::default());
                }
            }
            Err(error) => err = error,
        },
    }
    close_converter(cnv);
    if u_failure(err) {
        dst.write_unaligned(D::default());
    }
    dst
}

pub(super) unsafe fn u_uastrcpy(dst: *mut u16, src: *const c_char) -> *mut u16 {
    copy_default(dst, src, DefaultCopy::Full(ucnv_toUChars))
}

pub(super) unsafe fn u_austrcpy(dst: *mut c_char, src: *const u16) -> *mut c_char {
    copy_default(dst, src, DefaultCopy::Full(ucnv_fromUChars))
}

pub(super) unsafe fn u_uastrncpy(dst: *mut u16, src: *const c_char, n: i32) -> *mut u16 {
    let convert = icu_sym!("ucnv_toUnicode", Stream<c_char, u16>);
    copy_default(dst, src, DefaultCopy::Bounded(n, convert))
}

pub(super) unsafe fn u_austrncpy(dst: *mut c_char, src: *const u16, n: i32) -> *mut c_char {
    let convert = icu_sym!("ucnv_fromUnicode", Stream<u16, c_char>);
    copy_default(dst, src, DefaultCopy::Bounded(n, convert))
}

// Checked address arithmetic, without offset_from on arbitrary guest pairs.
// ICU limits stream buffer spans to INT32_MAX bytes, including UTF-16.
fn units<T>(first: *const T, end: *const T) -> Result<usize, i32> {
    let bytes = (end as usize)
        .checked_sub(first as usize)
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
    let width = std::mem::size_of::<T>();
    require(bytes <= i32::MAX as usize && bytes % width == 0)?;
    Ok(bytes / width)
}

fn advanced<T>(base: *const T, next: *const T, cap: usize) -> Result<usize, i32> {
    units(base, next)
        .ok()
        .filter(|&n| n <= cap)
        .ok_or(U_INTERNAL_PROGRAM_ERROR)
}

pub unsafe extern "win64" fn ucnv_getNextUChar(
    cnv: *mut c_void,
    source: *mut *const c_char,
    source_limit: *const c_char,
    status: *mut i32,
) -> i32 {
    converter_call(cnv, status, 0xffff, |err| {
        let next = icu_sym!(
            "ucnv_getNextUChar",
            unsafe extern "C" fn(*mut c_void, *mut *const c_char, *const c_char, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut src = inout(source)?;
        require(!src.is_null() && text_span(src, units(src, source_limit)?, false))?;
        let result = next(cnv, &mut src, source_limit, err);
        require(text_span(source, 1, true))?;
        source.write_unaligned(src);
        Ok(result)
    })
}

// Guest callbacks run inside a streaming conversion. Revalidate both
// cursor slots after dispatch before publishing either update.
unsafe fn publish_cursors<A, B>(left: *mut A, a: A, right: *mut B, b: B) -> Result<(), i32> {
    require(text_span(left, 1, true) && text_span(right, 1, true))?;
    left.write_unaligned(a);
    right.write_unaligned(b);
    Ok(())
}

type Stream<S, D> = unsafe extern "C" fn(
    *mut c_void,
    *mut *mut D,
    *const D,
    *mut *const S,
    *const S,
    *mut i32,
    i8,
    *mut i32,
);

unsafe fn stream<S, D>(
    cnv: *mut c_void,
    target: *mut *mut D,
    target_limit: *const D,
    source: *mut *const S,
    source_limit: *const S,
    offsets: *mut i32,
    flush: i8,
    status: *mut i32,
    convert: Option<Stream<S, D>>,
) {
    converter_call(cnv, status, (), |err| {
        let convert = convert.ok_or(U_UNSUPPORTED_ERROR)?;
        let dest = inout(target)?;
        let src = inout(source)?;
        let cap = units(dest, target_limit)?;
        let n = units(src, source_limit)?;
        let offsets_len = if offsets.is_null() { 0 } else { cap };
        // The single-byte fast path in ucnvmbcs.cpp can emit an offset
        // for an unpaired surrogate before its callback writes anything.
        // A skipping callback can leave the cursor ahead for each rejected
        // input unit. Allow for those and the converter's replay buffer,
        // and publish only offsets within the guest's target capacity.
        const UCNV_EXT_MAX_UCHARS: usize = 19;
        let padding = if offsets_len > 0 && std::mem::size_of::<S>() == 2 {
            n + UCNV_EXT_MAX_UCHARS
        } else {
            0
        };
        buffer(src.cast_mut(), n, false, |input| {
            buffer(dest, cap, true, |out| {
                padded_buffer(offsets, offsets_len, true, padding, |indexes| {
                    let mut read = input.cast_const();
                    let mut written = out;
                    convert(
                        cnv,
                        &mut written,
                        out.wrapping_add(cap),
                        &mut read,
                        input.wrapping_add(n),
                        indexes,
                        flush,
                        err,
                    );
                    // Preserve partial progress on overflow and errors. Guest
                    // cursors must never point into the staging allocations.
                    let consumed = advanced(input, read, n)?;
                    let produced = advanced(out, written, cap)?;
                    publish_cursors(
                        source,
                        src.wrapping_add(consumed),
                        target,
                        dest.wrapping_add(produced),
                    )
                })?
            })?
        })?
    })
}

pub unsafe extern "win64" fn ucnv_fromUnicode(
    cnv: *mut c_void,
    target: *mut *mut c_char,
    target_limit: *const c_char,
    source: *mut *const u16,
    source_limit: *const u16,
    offsets: *mut i32,
    flush: i8,
    status: *mut i32,
) {
    stream(
        cnv,
        target,
        target_limit,
        source,
        source_limit,
        offsets,
        flush,
        status,
        icu_sym!("ucnv_fromUnicode", Stream<u16, c_char>),
    )
}

pub unsafe extern "win64" fn ucnv_toUnicode(
    cnv: *mut c_void,
    target: *mut *mut u16,
    target_limit: *const u16,
    source: *mut *const c_char,
    source_limit: *const c_char,
    offsets: *mut i32,
    flush: i8,
    status: *mut i32,
) {
    stream(
        cnv,
        target,
        target_limit,
        source,
        source_limit,
        offsets,
        flush,
        status,
        icu_sym!("ucnv_toUnicode", Stream<c_char, u16>),
    )
}

// Win64 passes the two UBool arguments in separate 8-byte stack slots 11 and
// 12. Darwin would pack consecutive i8 parameters together. Accept whole
// slots, narrow each before calling the typed host function, and leave the
// status pointer in the thirteenth slot.
pub unsafe extern "win64" fn ucnv_convertEx(
    target_cnv: *mut c_void,
    source_cnv: *mut c_void,
    target: *mut *mut c_char,
    target_limit: *const c_char,
    source: *mut *const c_char,
    source_limit: *const c_char,
    pivot_start: *mut u16,
    pivot_source: *mut *mut u16,
    pivot_target: *mut *mut u16,
    pivot_limit: *const u16,
    raw_reset: u64,
    raw_flush: u64,
    status: *mut i32,
) {
    converter_call(target_cnv, status, (), |err| {
        let _reader = if source_cnv == target_cnv {
            None
        } else {
            Some(converter_lease(source_cnv).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?)
        };
        let convert = icu_sym!(
            "ucnv_convertEx",
            unsafe extern "C" fn(
                *mut c_void,
                *mut c_void,
                *mut *mut c_char,
                *const c_char,
                *mut *const c_char,
                *const c_char,
                *mut u16,
                *mut *mut u16,
                *mut *mut u16,
                *const u16,
                i8,
                i8,
                *mut i32,
            )
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let (reset, flush) = (raw_reset as i8, raw_flush as i8);
        let mut dest = inout(target)?;
        let mut src = inout(source)?;
        require(!dest.is_null() && !src.is_null())?;
        require(text_span(dest, units(dest, target_limit)?, true))?;
        let end = if source_limit.is_null() {
            src.wrapping_add(checked_text_len(src, -1)?)
        } else {
            require(text_span(src, units(src, source_limit)?, false))?;
            source_limit
        };
        if pivot_start.is_null() {
            require(flush != 0)?;
            convert(
                target_cnv,
                source_cnv,
                &mut dest,
                target_limit,
                &mut src,
                end,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
                reset,
                flush,
                err,
            );
        } else {
            let size = units(pivot_start, pivot_limit)?;
            let read = inout(pivot_source)?;
            let write = inout(pivot_target)?;
            require(size != 0 && !read.is_null() && !write.is_null())?;
            let (first, last) = if reset != 0 {
                (0, 0)
            } else {
                (units(pivot_start, read)?, units(pivot_start, write)?)
            };
            require(first <= last && last <= size)?;
            buffer(pivot_start, size, true, |pivot| {
                let mut begin = pivot.add(first);
                let mut tail = pivot.add(last);
                convert(
                    target_cnv,
                    source_cnv,
                    &mut dest,
                    target_limit,
                    &mut src,
                    end,
                    pivot,
                    &mut begin,
                    &mut tail,
                    pivot.add(size),
                    reset,
                    flush,
                    err,
                );
                let first = advanced(pivot, begin, size)?;
                let last = advanced(pivot, tail, size)?;
                publish_cursors(
                    pivot_source,
                    pivot_start.wrapping_add(first),
                    pivot_target,
                    pivot_start.wrapping_add(last),
                )
            })??;
        }
        publish_cursors(source, src, target, dest)
    })
}

// Titlecasing keeps a break iterator, including a lazily allocated default
// one. It adopts an iterator set by the caller. Store the native iterator
// address for each map and keep the iterator's own text and binary pins in
// ubrk_registry so its clones can share these pins.
type CaseMaps = HashMap<usize, (NativeObject, usize)>;

fn case_maps() -> &'static Mutex<CaseMaps> {
    static MAPS: OnceLock<Mutex<CaseMaps>> = OnceLock::new();
    MAPS.get_or_init(Default::default)
}

fn with_case<T>(
    map: *const c_void,
    call: impl FnOnce(&mut usize) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut maps = case_maps().lock().unwrap_or_else(|e| e.into_inner());
    let (_, iter) = maps
        .get_mut(&(map as usize))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
    call(iter)
}

pub unsafe extern "win64" fn ucasemap_open(
    locale: *const c_char,
    options: u32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucasemap_open",
            unsafe extern "C" fn(*const c_char, u32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = icu_sym!("ucasemap_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)?;
        let map = open(locale::optional_locale(locale)?, options, err);
        let native = NativeObject::opened(map, *err, close)?;
        case_maps()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(map as usize, (native, 0));
        Ok(map)
    })
}

pub unsafe extern "win64" fn ucasemap_close(map: *mut c_void) {
    let mut maps = case_maps().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((native, iter)) = maps.remove(&(map as usize)) {
        let mut registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        drop(native);
        registry.remove(&iter);
    }
}

pub unsafe extern "win64" fn ucasemap_getLocale(map: *const c_void) -> *const c_char {
    with_case(map, |_| {
        let get = icu_sym!(
            "ucasemap_getLocale",
            unsafe extern "C" fn(*const c_void) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(map))
    })
    .unwrap_or(null())
}

pub unsafe extern "win64" fn ucasemap_getOptions(map: *const c_void) -> u32 {
    with_case(map, |_| {
        let get = icu_sym!(
            "ucasemap_getOptions",
            unsafe extern "C" fn(*const c_void) -> u32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(map))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn ucasemap_setLocale(
    map: *mut c_void,
    locale: *const c_char,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_case(map, |_| {
            let set = icu_sym!(
                "ucasemap_setLocale",
                unsafe extern "C" fn(*mut c_void, *const c_char, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            set(map, locale::optional_locale(locale)?, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucasemap_setOptions(map: *mut c_void, options: u32, status: *mut i32) {
    with_status(status, (), |err| {
        with_case(map, |_| {
            let set = icu_sym!(
                "ucasemap_setOptions",
                unsafe extern "C" fn(*mut c_void, u32, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            set(map, options, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucasemap_getBreakIterator(map: *const c_void) -> *const c_void {
    with_case(map, |iter| Ok(*iter as *const c_void)).unwrap_or(null())
}

pub unsafe extern "win64" fn ucasemap_setBreakIterator(
    map: *mut c_void,
    iter: *mut c_void,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_case(map, |previous| {
            let set = icu_sym!(
                "ucasemap_setBreakIterator",
                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            let mut registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
            if !iter.is_null() {
                match registry.get(&(iter as usize)) {
                    Some(BreakHandle::Native {
                        ptr,
                        adopted: false,
                        ..
                    }) if *ptr == iter => {}
                    Some(BreakHandle::Fallback { .. }) => return Err(U_UNSUPPORTED_ERROR),
                    _ => return Err(U_ILLEGAL_ARGUMENT_ERROR),
                }
            }
            set(map, iter, err);
            if !u_failure(*err) {
                registry.remove(previous);
                if let Some(BreakHandle::Native { adopted, .. }) =
                    registry.get_mut(&(iter as usize))
                {
                    *adopted = true;
                }
                *previous = iter as usize;
            }
            Ok(())
        })
    })
}

type Utf8Case =
    unsafe extern "C" fn(*const c_void, *mut c_char, i32, *const c_char, i32, *mut i32) -> i32;

unsafe fn utf8_case(
    map: *const c_void,
    dest: *mut c_char,
    cap: i32,
    src: *const c_char,
    length: i32,
    status: *mut i32,
    transform: Option<Utf8Case>,
) -> i32 {
    with_status(status, 0, |err| {
        with_case(map, |_| {
            let transform = transform.ok_or(U_UNSUPPORTED_ERROR)?;
            let n = checked_text_len(src, length)?;
            with_output(dest, cap, |out| {
                transform(map, out, cap, src, n as i32, err)
            })
        })
    })
}

pub unsafe extern "win64" fn ucasemap_utf8ToLower(
    map: *const c_void,
    dest: *mut c_char,
    cap: i32,
    src: *const c_char,
    length: i32,
    status: *mut i32,
) -> i32 {
    utf8_case(
        map,
        dest,
        cap,
        src,
        length,
        status,
        icu_sym!("ucasemap_utf8ToLower", Utf8Case),
    )
}

pub unsafe extern "win64" fn ucasemap_utf8ToUpper(
    map: *const c_void,
    dest: *mut c_char,
    cap: i32,
    src: *const c_char,
    length: i32,
    status: *mut i32,
) -> i32 {
    utf8_case(
        map,
        dest,
        cap,
        src,
        length,
        status,
        icu_sym!("ucasemap_utf8ToUpper", Utf8Case),
    )
}

pub unsafe extern "win64" fn ucasemap_utf8FoldCase(
    map: *const c_void,
    dest: *mut c_char,
    cap: i32,
    src: *const c_char,
    length: i32,
    status: *mut i32,
) -> i32 {
    utf8_case(
        map,
        dest,
        cap,
        src,
        length,
        status,
        icu_sym!("ucasemap_utf8FoldCase", Utf8Case),
    )
}

type CaseTitle<T> = unsafe extern "C" fn(*mut c_void, *mut T, i32, *const T, i32, *mut i32) -> i32;

unsafe fn title<T: Copy + Default + PartialEq + Send + Sync + 'static>(
    map: *mut c_void,
    dest: *mut T,
    cap: i32,
    src: *const T,
    length: i32,
    status: *mut i32,
    transform: Option<CaseTitle<T>>,
) -> i32 {
    with_status(status, 0, |err| {
        with_case(map, |previous| {
            let transform = transform.ok_or(U_UNSUPPORTED_ERROR)?;
            let get = icu_sym!(
                "ucasemap_getBreakIterator",
                unsafe extern "C" fn(*const c_void) -> *const c_void
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            // The UTF-8 API permits a null empty string. The UTF-16 API
            // requires a source even for length zero.
            require(!src.is_null() || std::mem::size_of::<T>() == 1)?;
            let mut text = checked_text_input(src, length)?;
            let n = text.len();
            require(cap >= 0)?;
            if !dest.is_null() {
                require(
                    !(src >= dest && src < dest.wrapping_add(cap as usize))
                        && !(dest.cast_const() >= src && dest.cast_const() < src.wrapping_add(n)),
                )?;
            }
            text.try_reserve(1).map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
            text.push(T::default());
            let text = Arc::new(text);
            // ucasemap_toTitle passes a temporary UnicodeString by reference
            // to the iterator. Rebind it to our pinned UTF-16 units while the
            // iterator is still locked. UTF-8 uses a shallow-cloned UText
            // that already points into our retained byte allocation.
            let rebind = if std::mem::size_of::<T>() == 2 {
                Some(TitleBreak::resolve()?)
            } else {
                None
            };
            let mut registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
            with_output(dest, cap, |out| {
                let result = transform(map, out, cap, text.as_ptr(), n as i32, err);
                // The iterator's text is changed even on a preflight/overflow call.
                let iter = get(map).cast_mut();
                if !iter.is_null() {
                    if let Some(rebinder) = rebind {
                        rebinder.rebind(iter, text.as_ptr().cast::<u16>(), n as i32)?;
                    }
                    *previous = iter as usize;
                    let handle = registry
                        .entry(*previous)
                        .or_insert_with(|| BreakHandle::Native {
                            ptr: iter,
                            _pinned_text: Arc::default(),
                            _pinned_binary: None,
                            _pinned_utext: None,
                            adopted: true,
                        });
                    if let BreakHandle::Native {
                        _pinned_text,
                        _pinned_utext,
                        ..
                    } = handle
                    {
                        *_pinned_text = Arc::default();
                        *_pinned_utext = Some(text);
                    }
                }
                Ok(result)
            })?
        })
    })
}

pub unsafe extern "win64" fn ucasemap_utf8ToTitle(
    map: *mut c_void,
    dest: *mut c_char,
    cap: i32,
    src: *const c_char,
    length: i32,
    status: *mut i32,
) -> i32 {
    title(
        map,
        dest,
        cap,
        src,
        length,
        status,
        icu_sym!("ucasemap_utf8ToTitle", CaseTitle<c_char>),
    )
}

pub unsafe extern "win64" fn ucasemap_toTitle(
    map: *mut c_void,
    dest: *mut u16,
    cap: i32,
    src: *const u16,
    length: i32,
    status: *mut i32,
) -> i32 {
    title(
        map,
        dest,
        cap,
        src,
        length,
        status,
        icu_sym!("ucasemap_toTitle", CaseTitle<u16>),
    )
}

// Charset detector text is borrowed by ICU until the next setText or close.
// The raw ICU match array is private and can be reordered/reused on a reset.
// Give each match an opaque identity valid for exactly one input generation.
struct Detector {
    _native: NativeObject,
    text: Vec<c_char>,
    matches: HashMap<usize, usize>,
    ordered: Vec<usize>,
}

impl Detector {
    fn invalidate(&mut self) {
        self.matches.clear();
        self.ordered.clear();
    }

    fn identify(&mut self, raw: *const c_void) -> usize {
        if let Some((&id, _)) = self
            .matches
            .iter()
            .find(|(_, value)| **value == raw as usize)
        {
            return id;
        }
        let id = next_fallback_handle() as usize;
        self.matches.insert(id, raw as usize);
        id
    }
}

fn detectors() -> &'static Mutex<HashMap<usize, Detector>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Detector>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

fn with_detector<T>(
    detector: *const c_void,
    call: impl FnOnce(&mut Detector) -> Result<T, i32>,
) -> Result<T, i32> {
    let mut table = detectors().lock().unwrap_or_else(|e| e.into_inner());
    let item = table
        .get_mut(&(detector as usize))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
    call(item)
}

fn with_match<T>(
    handle: *const c_void,
    call: impl FnOnce(*const c_void) -> Result<T, i32>,
) -> Result<T, i32> {
    let table = detectors().lock().unwrap_or_else(|e| e.into_inner());
    let raw = table
        .values()
        .find_map(|d| d.matches.get(&(handle as usize)))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
    call(*raw as *const c_void)
}

pub unsafe extern "win64" fn ucsdet_open(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!("ucsdet_open", unsafe extern "C" fn(*mut i32) -> *mut c_void)
            .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = icu_sym!("ucsdet_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)?;
        let detector = open(err);
        let item = Detector {
            _native: NativeObject::opened(detector, *err, close)?,
            text: Vec::new(),
            matches: HashMap::new(),
            ordered: Vec::new(),
        };
        detectors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(detector as usize, item);
        Ok(detector)
    })
}

pub unsafe extern "win64" fn ucsdet_close(detector: *mut c_void) {
    let removed = detectors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(detector as usize));
    drop(removed);
}

type DetectorInput = unsafe extern "C" fn(*mut c_void, *const c_char, i32, *mut i32);

unsafe fn set_detector_input(
    set: DetectorInput,
    detector: *mut c_void,
    p: *const c_char,
    length: i32,
    err: &mut i32,
) -> Result<Vec<c_char>, i32> {
    // InputText distinguishes no input from a non-null empty input.
    if p.is_null() {
        require(length == 0)?;
        set(detector, null(), 0, err);
        return Ok(Vec::new());
    }
    require(length < i32::MAX)?;
    let mut bytes = checked_text_input(p, length)?;
    require(bytes.len() < i32::MAX as usize)?;
    // In particular setDeclaredEncoding copies the byte after its counted
    // input, expecting a terminator there even for an explicit length.
    bytes
        .try_reserve(1)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    bytes.push(0);
    set(detector, bytes.as_ptr(), bytes.len() as i32 - 1, err);
    Ok(bytes)
}

pub unsafe extern "win64" fn ucsdet_setText(
    detector: *mut c_void,
    text: *const c_char,
    length: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_detector(detector, |item| {
            let set = icu_sym!("ucsdet_setText", DetectorInput).ok_or(U_UNSUPPORTED_ERROR)?;
            let pin = set_detector_input(set, detector, text, length, err)?;
            if !u_failure(*err) {
                item.invalidate();
                item.text = pin;
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucsdet_setDeclaredEncoding(
    detector: *mut c_void,
    encoding: *const c_char,
    length: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_detector(detector, |item| {
            let set =
                icu_sym!("ucsdet_setDeclaredEncoding", DetectorInput).ok_or(U_UNSUPPORTED_ERROR)?;
            set_detector_input(set, detector, encoding, length, err)?;
            // The declared encoding setter ignores a null hint.
            if !encoding.is_null() && !u_failure(*err) {
                item.invalidate();
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucsdet_enableInputFilter(detector: *mut c_void, filter: i8) -> i8 {
    with_detector(detector, |item| {
        let set = icu_sym!(
            "ucsdet_enableInputFilter",
            unsafe extern "C" fn(*mut c_void, i8) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        item.invalidate();
        Ok(set(detector, filter))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn ucsdet_isInputFilterEnabled(detector: *const c_void) -> i8 {
    with_detector(detector, |_| {
        let get = icu_sym!(
            "ucsdet_isInputFilterEnabled",
            unsafe extern "C" fn(*const c_void) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(detector))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn ucsdet_getAllDetectableCharsets(
    detector: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        with_detector(detector, |_| {
            let open = icu_sym!(
                "ucsdet_getAllDetectableCharsets",
                unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            Ok(register_enum(open(detector, err), *err))
        })
    })
}

pub unsafe extern "win64" fn ucsdet_detect(
    detector: *mut c_void,
    status: *mut i32,
) -> *const c_void {
    with_status(status, null(), |err| {
        with_detector(detector, |item| {
            let detect = icu_sym!(
                "ucsdet_detect",
                unsafe extern "C" fn(*mut c_void, *mut i32) -> *const c_void
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            let raw = detect(detector, err);
            if raw.is_null() || u_failure(*err) {
                Ok(null())
            } else {
                Ok(item.identify(raw) as *const c_void)
            }
        })
    })
}

pub unsafe extern "win64" fn ucsdet_detectAll(
    detector: *mut c_void,
    count: *mut i32,
    status: *mut i32,
) -> *const *const c_void {
    with_status(status, null(), |err| {
        with_detector(detector, |item| {
            require(text_span(count, 1, true))?;
            let detect = icu_sym!(
                "ucsdet_detectAll",
                unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> *const *const c_void
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            let mut found = -1;
            let matches = detect(detector, &mut found, err);
            if found >= 0 {
                count.write_unaligned(found);
            }
            if matches.is_null() || u_failure(*err) || found <= 0 {
                return Ok(null());
            }
            item.ordered.clear();
            item.ordered
                .try_reserve_exact(found as usize)
                .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
            for i in 0..found as usize {
                let id = item.identify(matches.add(i).read());
                item.ordered.push(id);
            }
            Ok(item.ordered.as_ptr().cast())
        })
    })
}

type MatchString = unsafe extern "C" fn(*const c_void, *mut i32) -> *const c_char;

pub unsafe extern "win64" fn ucsdet_getName(
    handle: *const c_void,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        with_match(handle, |raw| {
            let get = icu_sym!("ucsdet_getName", MatchString).ok_or(U_UNSUPPORTED_ERROR)?;
            Ok(get(raw, err))
        })
    })
}

pub unsafe extern "win64" fn ucsdet_getLanguage(
    handle: *const c_void,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        with_match(handle, |raw| {
            let get = icu_sym!("ucsdet_getLanguage", MatchString).ok_or(U_UNSUPPORTED_ERROR)?;
            Ok(get(raw, err))
        })
    })
}

pub unsafe extern "win64" fn ucsdet_getConfidence(handle: *const c_void, status: *mut i32) -> i32 {
    with_status(status, 0, |err| {
        with_match(handle, |raw| {
            let get = icu_sym!(
                "ucsdet_getConfidence",
                unsafe extern "C" fn(*const c_void, *mut i32) -> i32
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            Ok(get(raw, err))
        })
    })
}

pub unsafe extern "win64" fn ucsdet_getUChars(
    handle: *const c_void,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        with_match(handle, |raw| {
            let get = icu_sym!(
                "ucsdet_getUChars",
                unsafe extern "C" fn(*const c_void, *mut u16, i32, *mut i32) -> i32
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            with_output(dest, cap, |out| get(raw, out, cap, err))
        })
    })
}

// A selector can borrow its serialized bytes. Its enumerations in turn
// borrow the selector's encoding names. Hold both until the last close.
struct Selector {
    _native: NativeObject,
    _serialized: Vec<u32>,
}

fn selectors() -> &'static Mutex<HashMap<usize, Arc<Selector>>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Arc<Selector>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

unsafe fn register_selector(
    raw: *mut c_void,
    serialized: Vec<u32>,
    err: i32,
    close: NativeClose,
) -> Result<*mut c_void, i32> {
    let item = Selector {
        _native: NativeObject::opened(raw, err, close)?,
        _serialized: serialized,
    };
    selectors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw as usize, Arc::new(item));
    Ok(raw)
}

fn selector(raw: *const c_void) -> Result<Arc<Selector>, i32> {
    selectors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(raw as usize))
        .cloned()
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)
}

// ICU's selector enumerator stores both the count and the number of set
// bits in a signed 16-bit field, including padding in the final 32-bit mask.
const MAX_ENCODINGS: usize = i16::MAX as usize & !31;

pub unsafe extern "win64" fn ucnvsel_open(
    list: *const *const c_char,
    count: i32,
    excluded: *const c_void,
    which: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucnvsel_open",
            unsafe extern "C" fn(
                *const *const c_char,
                i32,
                *const c_void,
                i32,
                *mut i32,
            ) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(count >= 0 && count as usize <= MAX_ENCODINGS && matches!(which, 0 | 1))?;
        require(text_span(list, count as usize, false))?;
        let mut names = Vec::with_capacity(count as usize);
        let mut total = 0;
        for i in 0..count as usize {
            let alias = list.wrapping_add(i).read_unaligned();
            let alias = snapshot_name(alias)?;
            total += alias.as_bytes_with_nul().len();
            require(total <= i32::MAX as usize - 3)?;
            names.push(alias);
        }
        let pointers: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
        let exclude = if excluded.is_null() {
            None
        } else {
            let sets = unicode_sets().lock().unwrap_or_else(|e| e.into_inner());
            let set = sets
                .get(&(excluded as usize))
                .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
            // The argument is a set of code points. ICU's selector expects
            // each item to be a range, never a string.
            if !set.elements.strings.is_empty() {
                return Err(U_UNSUPPORTED_ERROR);
            }
            Some(TemporaryUnicodeSet::from_elements(&set.elements)?)
        };
        let close = icu_sym!("ucnvsel_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = open(
            if count == 0 {
                null()
            } else {
                pointers.as_ptr()
            },
            count,
            exclude.as_ref().map_or(null(), |s| s.raw.cast_const()),
            which,
            err,
        );
        register_selector(raw, Vec::new(), *err, close)
    })
}

pub unsafe extern "win64" fn ucnvsel_close(sel: *mut c_void) {
    let removed = selectors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(sel as usize));
    drop(removed);
}

pub unsafe extern "win64" fn ucnvsel_selectForString(
    sel: *const c_void,
    text: *const u16,
    length: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let pin = selector(sel)?;
        let select = icu_sym!(
            "ucnvsel_selectForString",
            unsafe extern "C" fn(*const c_void, *const u16, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let n = checked_text_len(text, length)?;
        let en = buffer(text.cast_mut(), n, false, |src| {
            select(sel, src, n as i32, err)
        })?;
        Ok(register_pinned_enum(en, *err, pin))
    })
}

pub unsafe extern "win64" fn ucnvsel_selectForUTF8(
    sel: *const c_void,
    text: *const c_char,
    length: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let pin = selector(sel)?;
        let select = icu_sym!(
            "ucnvsel_selectForUTF8",
            unsafe extern "C" fn(*const c_void, *const c_char, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let n = checked_text_len(text, length)?;
        Ok(register_pinned_enum(
            select(sel, text, n as i32, err),
            *err,
            pin,
        ))
    })
}

fn selector_words(bytes: usize) -> Result<Vec<u32>, i32> {
    let count = bytes.div_ceil(4);
    let mut words = Vec::new();
    words
        .try_reserve_exact(count)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    words.resize(count, 0);
    Ok(words)
}

pub unsafe extern "win64" fn ucnvsel_serialize(
    sel: *const c_void,
    dest: *mut c_void,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let _pin = selector(sel)?;
        let serialize = icu_sym!(
            "ucnvsel_serialize",
            unsafe extern "C" fn(*const c_void, *mut c_void, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(cap >= 0 && (cap == 0 || !dest.is_null()))?;
        let mut probe = 0;
        let n = serialize(sel, null_mut(), 0, &mut probe);
        if n <= 0 || probe != U_BUFFER_OVERFLOW_ERROR {
            return Err(if u_failure(probe) {
                probe
            } else {
                U_INTERNAL_PROGRAM_ERROR
            });
        }
        if n > cap {
            *err = U_BUFFER_OVERFLOW_ERROR;
            return Ok(n);
        }
        require(text_span(dest.cast::<u8>(), n as usize, true))?;
        let mut data = selector_words(n as usize)?;
        let written = serialize(sel, data.as_mut_ptr().cast(), n, err);
        if !u_failure(*err) {
            if written != n {
                return Err(U_INTERNAL_PROGRAM_ERROR);
            }
            std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), dest.cast(), n as usize);
        }
        Ok(written)
    })
}

// Serialized CSel v1 layout documented by Wine 12.0-rc2
// libs/icucommon/{ucnvsel.cpp,utrie2.h,utrie2_impl.h} (Mohamed Eldawy,
// Markus W. Scherer, Copyright 2001-2014 IBM, Google and others,
// © 2016+ Unicode, Inc., Unicode-3.0). The native reader trusts the embedded table
// offsets and encoding name terminators. Check them on an owned snapshot,
// including trie paths used by the optimized UTF-8 and UTF-16 readers.
unsafe fn selector_snapshot(data: *const u8, length: usize) -> Result<(Vec<u32>, i32), i32> {
    let invalid = U_INVALID_FORMAT_ERROR;
    if length < 32 {
        return Err(U_INDEX_OUTOFBOUNDS_ERROR);
    }
    require(text_span(data, 24, false))?;
    let bytes = data.cast::<[u8; 24]>().read_unaligned();
    if bytes[2..4] != [0xda, 0x27]
        || &bytes[12..16] != b"CSel"
        || bytes[8] > 1
        || bytes[9] > 1
        || bytes[10] != 2
    {
        return Err(invalid);
    }
    if bytes[16] != 1 {
        return Err(U_UNSUPPORTED_ERROR);
    }
    let big = bytes[8] != 0;
    let short = |p: &[u8]| {
        let v = [p[0], p[1]];
        (if big {
            u16::from_be_bytes(v)
        } else {
            u16::from_le_bytes(v)
        }) as usize
    };
    let long = |p: &[u8]| {
        let v = [p[0], p[1], p[2], p[3]];
        (if big {
            u32::from_be_bytes(v)
        } else {
            u32::from_le_bytes(v)
        }) as usize
    };
    let header = short(&bytes);
    if header < 24 || header % 4 != 0 || short(&bytes[4..]) != 20 {
        return Err(invalid);
    }
    if length < header + 64 {
        return Err(U_INDEX_OUTOFBOUNDS_ERROR);
    }
    require(text_span(data, header + 64, false))?;
    let indexes = data
        .wrapping_add(header)
        .cast::<[u8; 64]>()
        .read_unaligned();
    let body = &indexes;
    let trie_bytes = long(body);
    let vector_count = long(&body[4..]);
    let names = long(&body[8..]);
    let string_bytes = long(&body[12..]);
    let total = long(&body[60..]);
    if total > length - header {
        return Err(U_INDEX_OUTOFBOUNDS_ERROR);
    }
    if trie_bytes < 16
        || trie_bytes > 16 + 10 * u16::MAX as usize
        || trie_bytes % 4 != 0
        || string_bytes < names
        || vector_count < names.div_ceil(32)
        || names == 0
        || names > MAX_ENCODINGS
        || total != 64 + trie_bytes + vector_count * 4 + string_bytes
    {
        return Err(invalid);
    }
    // The caller may provide a much larger capacity. Copy only the data
    // section described by this header and keep the validated indexes.
    let size = header + total;
    require(text_span(data, size, false))?;
    let mut words = selector_words(size)?;
    let snapshot = std::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), size);
    std::ptr::copy_nonoverlapping(data, snapshot.as_mut_ptr(), size);
    snapshot[..24].copy_from_slice(&bytes);
    let body = &mut snapshot[header..];
    body[..64].copy_from_slice(&indexes);
    let strings = &body[total - string_bytes..total];
    if strings.iter().filter(|&&b| b == 0).count() < names {
        return Err(invalid);
    }
    let trie = &body[64..64 + trie_bytes];
    let index = short(&trie[6..]);
    let data = short(&trie[8..]) * 4;
    let null_offset = short(&trie[12..]);
    let high = short(&trie[14..]);
    // The first 2080 entries index 32-unit BMP and lead surrogate blocks.
    // Next are 32 direct UTF-8 offsets, followed by one index-1 entry per
    // 2048 supplementary code points below highStart.
    let first_level_end = 2112 + high.saturating_sub(32);
    let end = index + data;
    if long(trie) != 0x5472_6932
        || short(&trie[4..]) != 0
        || 16 + end * 2 != trie_bytes
        || high > 0x110000 >> 11
        || index < first_level_end
        || data < 192
        || !(index..end).contains(&null_offset)
    {
        return Err(invalid);
    }
    let word = |i: usize| short(&trie[16 + i * 2..]);
    let valid_block = |i| (index..=end - 32).contains(&(word(i) * 4));
    if !(0..2080).all(valid_block) || !(2080..2112).all(|i| (index..=end - 64).contains(&word(i))) {
        return Err(invalid);
    }
    for i in 2112..first_level_end {
        let start = word(i);
        if start + 64 > index || !(start..start + 64).all(valid_block) {
            return Err(invalid);
        }
    }
    let columns = names.div_ceil(32);
    if !(index..end).all(|i| word(i) + columns <= vector_count) {
        return Err(invalid);
    }
    Ok((words, size as i32))
}

pub unsafe extern "win64" fn ucnvsel_openFromSerialized(
    data: *const c_void,
    length: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "ucnvsel_openFromSerialized",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(length > 0 && !data.is_null())?;
        let (words, size) = selector_snapshot(data.cast(), length as usize)?;
        let close = icu_sym!("ucnvsel_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = open(words.as_ptr().cast(), size, err);
        register_selector(raw, words, *err, close)
    })
}

// Transliteration. utrans_trans* may call back via a UReplaceable. Use an
// exclusive lease, never hold a registry mutex during guest dispatch, and
// defer close while a callback is still on the stack.
struct Transliterator {
    native: NativeObject,
    // A clone of a registered prototype takes the caller's spelling of the
    // ID. Keep its NUL-terminated form for utrans_getUnicodeID and clones.
    alias: Option<Arc<Vec<u16>>>,
    busy: AtomicBool,
}

struct TransLease(Arc<Transliterator>);

impl Drop for TransLease {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl Transliterator {
    fn lease(self: &Arc<Self>) -> Result<TransLease, i32> {
        if self.busy.swap(true, Ordering::Acquire) {
            return Err(U_INVALID_STATE_ERROR);
        }
        Ok(TransLease(self.clone()))
    }
}

#[derive(Default)]
struct TransRegistry {
    live: HashMap<usize, Arc<Transliterator>>,
    // Registration is local to the Windows guest. Never replace or remove
    // a process-wide transliterator used by Apple frameworks.
    overrides: Vec<TransRegistration>,
}

struct TransRegistration {
    id: Vec<u16>,
    prototype: Option<Arc<Transliterator>>,
}

fn transliterators() -> &'static Mutex<TransRegistry> {
    static REGISTRY: OnceLock<Mutex<TransRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

unsafe fn track_trans(
    raw: *mut c_void,
    err: &mut i32,
    alias: Option<Arc<Vec<u16>>>,
    inverse: bool,
    close: NativeClose,
) -> Result<*mut c_void, i32> {
    let item = Transliterator {
        native: NativeObject::opened(raw, *err, close)?,
        alias,
        busy: AtomicBool::new(false),
    };
    // ICU resolves special inverses such as Any-Lower to Any-Upper. Check
    // that resolved ID against the guest registry as well. Dropping item
    // releases the temporary native inverse if the guest replaced it.
    if inverse {
        if let Some(custom) = trans_override(item.id()?, false, err)? {
            return Ok(custom);
        }
    }
    transliterators()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .live
        .insert(raw as usize, Arc::new(item));
    Ok(raw)
}

fn trans_lease(raw: *const c_void) -> Result<TransLease, i32> {
    let entries = transliterators().lock().unwrap_or_else(|e| e.into_inner());
    entries
        .live
        .get(&(raw as usize))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?
        .lease()
}

type TransOpen = unsafe extern "C" fn(
    *const u16,
    i32,
    i32,
    *const u16,
    i32,
    *mut UParseError,
    *mut i32,
) -> *mut c_void;
type TransId = unsafe extern "C" fn(*const c_void, *mut i32) -> *const u16;
type TransCopy = unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void;

impl Transliterator {
    unsafe fn id(&self) -> Result<&[u16], i32> {
        if let Some(alias) = &self.alias {
            return Ok(&alias[..alias.len() - 1]);
        }
        Self::native_id(&self.native)
    }

    unsafe fn native_id(native: &NativeObject) -> Result<&[u16], i32> {
        let get = icu_sym!("utrans_getUnicodeID", TransId).ok_or(U_UNSUPPORTED_ERROR)?;
        let mut n = 0;
        let id = get(native.addr as *const c_void, &mut n);
        if id.is_null() || n < 0 {
            return Err(U_INTERNAL_PROGRAM_ERROR);
        }
        Ok(std::slice::from_raw_parts(id, n as usize))
    }
}

// ICU direct IDs accept both source-target/variant and source/variant-target.
// Source defaults to Any. See Wine 12.0-rc2 libs/icui18n/tridpars.cpp and
// transreg.cpp (aliu, Copyright 2001-2014 IBM and others, © 2016+ Unicode,
// Inc., Unicode-3.0). The native parser for compound rules cannot consult
// guest-only registrations.
struct DirectId<'a> {
    source: &'a [u16],
    target: &'a [u16],
    variant: &'a [u16],
}

const ANY_SOURCE: &[u16] = &[b'A' as u16, b'n' as u16, b'y' as u16];

impl<'a> DirectId<'a> {
    fn parse(id: &'a [u16]) -> Self {
        let dash = id.iter().position(|&u| u == b'-' as u16);
        let slash = id
            .iter()
            .position(|&u| u == b'/' as u16)
            .unwrap_or(id.len());
        let variant = id.get(slash + 1..).unwrap_or_default();
        match dash {
            None => Self {
                source: &[],
                target: &id[..slash],
                variant,
            },
            Some(i) if i < slash => Self {
                source: &id[..i],
                target: &id[i + 1..slash],
                variant,
            },
            Some(i) => Self {
                source: &id[..slash],
                target: &id[i + 1..],
                variant: &id[slash + 1..i],
            },
        }
    }

    fn name(&self, catalog: bool) -> Vec<u16> {
        let mut id = Vec::new();
        if !self.source.is_empty() || catalog {
            id.extend_from_slice(if self.source.is_empty() {
                ANY_SOURCE
            } else {
                self.source
            });
            id.push(b'-' as u16);
        }
        id.extend_from_slice(self.target);
        if !self.variant.is_empty() {
            id.push(b'/' as u16);
            id.extend_from_slice(self.variant);
        }
        id
    }
}

fn same_trans_id(a: &[u16], b: &[u16]) -> bool {
    if a.len() == b.len()
        && a.iter().zip(b).all(|(&x, &y)| {
            x == y || (x <= 127 && y <= 127 && (x as u8).eq_ignore_ascii_case(&(y as u8)))
        })
    {
        return true;
    }
    if a.iter().chain(b).all(|&u| u <= 127) {
        return false;
    }
    type Compare = unsafe extern "C" fn(*const u16, i32, *const u16, i32, u32, *mut i32) -> i32;
    let Some(compare) = icu_sym!("u_strCaseCompare", Compare) else {
        return false;
    };
    let mut err = 0;
    let result = unsafe {
        compare(
            a.as_ptr(),
            a.len() as i32,
            b.as_ptr(),
            b.len() as i32,
            0,
            &mut err,
        )
    };
    result == 0 && !u_failure(err)
}

const U_INVALID_ID: i32 = 0x10021;
const U_INVALID_FUNCTION: i32 = 0x10022;

// ICU trims Pattern_White_Space between ID components. This Unicode
// property deliberately excludes many conventional space separators.
fn trim_id(mut id: &[u16]) -> &[u16] {
    fn space(c: &u16) -> bool {
        matches!(*c, 9..=13 | 32 | 0x85 | 0x200e | 0x200f | 0x2028 | 0x2029)
    }
    while id.first().is_some_and(space) {
        id = &id[1..];
    }
    while id.last().is_some_and(space) {
        id = &id[..id.len() - 1];
    }
    id
}

// Let ICU consume a leading UnicodeSet, including nested sets, escaped
// brackets, properties and trailing pattern white space. Keep exactly that
// prefix for the display ID. Leave invalid patterns to the full ID parser.
unsafe fn split_trans_filter(id: &[u16]) -> Result<(&[u16], &[u16]), i32> {
    if !matches!(id.first().copied(), Some(0x5b | 0x5c)) {
        return Ok((&[], id));
    }
    let apply = icu_sym!(
        "uset_applyPattern",
        unsafe extern "C" fn(*mut c_void, *const u16, i32, u32, *mut i32) -> i32
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    let set = TemporaryUnicodeSet::empty()?;
    let mut err = 0;
    let n = apply(set.raw, id.as_ptr(), id.len() as i32, 1, &mut err);
    if u_failure(err) || !(1..id.len() as i32).contains(&n) {
        return Ok((&[], id));
    }
    Ok(id.split_at(n as usize))
}

struct FilterId<'a> {
    filter: &'a [u16],
    id: DirectId<'a>,
    omitted: bool,
}

impl<'a> FilterId<'a> {
    fn new(filter: &'a [u16], text: &'a [u16]) -> Self {
        let mut id = DirectId::parse(text);
        id.source = trim_id(id.source);
        id.target = trim_id(id.target);
        id.variant = trim_id(id.variant);
        if id.target.is_empty() {
            id.target = std::mem::take(&mut id.source);
        }
        Self {
            filter,
            id,
            omitted: filter.is_empty() && trim_id(text).is_empty(),
        }
    }

    // The inactive half of an explicit inverse must be well-formed even
    // though it need not resolve to a registered transliterator.
    unsafe fn valid(&self) -> bool {
        if self.id.target.is_empty() {
            return self.omitted;
        }
        for field in [self.id.source, self.id.target, self.id.variant] {
            for (i, item) in char::decode_utf16(field.iter().copied()).enumerate() {
                let Ok(ch) = item else { return false };
                let valid = if i == 0 {
                    u_isIDStart(ch as i32)
                } else {
                    u_isIDPart(ch as i32)
                };
                if valid == 0 {
                    return false;
                }
            }
        }
        true
    }

    fn append_to(&self, alias: &mut Vec<u16>) {
        alias.extend_from_slice(self.filter);
        alias.extend(self.id.name(false));
    }
}

type TransFilter = unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32);

unsafe fn direct_trans_id(
    id: &[u16],
    reverse: bool,
) -> Result<Option<(FilterId<'_>, Option<FilterId<'_>>)>, i32> {
    let id = trim_id(id);
    let id = id.strip_suffix(&[b';' as u16]).map_or(id, trim_id);
    let (filter, id) = split_trans_filter(id)?;
    // A(B) selects A forward and B in reverse. Empty halves are native
    // Null transliterators. Consume the first set before looking for '('
    // because a UnicodeSet may itself contain literal parentheses.
    let (mut active, other) = if let Some(at) = id.iter().position(|&u| u == b'(' as u16) {
        if id.last() != Some(&(b')' as u16)) {
            return Ok(None);
        }
        let before = FilterId::new(filter, &id[..at]);
        let (prefix, after) = split_trans_filter(trim_id(&id[at + 1..id.len() - 1]))?;
        let after = FilterId::new(prefix, after);
        if reverse {
            (after, Some(before))
        } else {
            (before, Some(after))
        }
    } else {
        (FilterId::new(filter, id), None)
    };
    if active.id.target.is_empty() {
        return Ok(None);
    }
    if reverse && other.is_none() {
        if active.id.source.is_empty() {
            active.id.source = ANY_SOURCE;
        }
        std::mem::swap(&mut active.id.source, &mut active.id.target);
    }
    Ok(Some((active, other)))
}

// The host parser resolves a compound ID, a ::ID; directive, or an
// &ID(text) function against its own registry. It cannot see a guest
// replacement or removal. Fail those references instead of executing a
// different installed transform. A plain ID still uses trans_override.
unsafe fn check_trans_reference(
    entries: &TransRegistry,
    id: &[u16],
    reverse: bool,
) -> Result<(), i32> {
    let id = trim_id(id);
    let Some((active, other)) = direct_trans_id(id, reverse)? else {
        return Ok(());
    };
    if !active.valid() || other.as_ref().is_some_and(|part| !part.valid()) {
        return Ok(());
    }
    let mut key = active.id.name(true);
    // A plain reverse normally swaps source and target. For an Any
    // source, ICU can instead map an installed pair such as Lower/Upper.
    // Ask the host which ID it would actually resolve before checking it.
    if reverse && other.is_none() && same_trans_id(active.id.target, ANY_SOURCE) {
        let open = icu_sym!("utrans_openU", TransOpen).ok_or(U_UNSUPPORTED_ERROR)?;
        let close = icu_sym!("utrans_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)?;
        let mut err = 0;
        let raw = open(
            id.as_ptr(),
            id.len() as i32,
            1,
            null(),
            0,
            null_mut(),
            &mut err,
        );
        if !raw.is_null() || err != U_INVALID_ID {
            let native = NativeObject::opened(raw, err, close)?;
            let resolved = Transliterator::native_id(&native)?;
            if let Some((resolved, _)) = direct_trans_id(resolved, false)? {
                key = resolved.id.name(true);
            }
        }
    }
    if let Some(entry) = entries
        .overrides
        .iter()
        .find(|r| same_trans_id(&r.id, &key))
    {
        if entry.prototype.is_some() {
            log::warn!(
                "icu.dll: nested reference to a guest-registered transliterator is unsupported"
            );
            return Err(U_UNSUPPORTED_ERROR);
        }
        log::warn!("icu.dll: nested reference to a transliterator removed by the guest");
        return Err(U_INVALID_ID);
    }
    Ok(())
}

// Only examine references. ICU remains responsible for parsing and
// executing rules. Skip quoted/escaped literals, comments and UnicodeSet
// contents, including nested sets and semicolons in local filters. See
// Wine 12.0-rc2 libs/icui18n/rbt_pars.cpp and tridpars.cpp (aliu,
// Copyright 1999-2016 IBM and others, © 2016+ Unicode, Inc., Unicode-3.0).
unsafe fn check_nested_transforms(text: &[u16], rules: bool, reverse: bool) -> Result<(), i32> {
    let text = if rules {
        text
    } else {
        let id = trim_id(text);
        let id = id.strip_suffix(&[b';' as u16]).unwrap_or(id);
        if !id.contains(&(b';' as u16)) {
            return Ok(());
        }
        id
    };
    let entries = transliterators().lock().unwrap_or_else(|e| e.into_inner());
    if entries.overrides.is_empty() {
        return Ok(());
    }
    let mut at = 0;
    let mut depth = 0;
    let mut quoted = false;
    let mut start = 0;
    let mut directive = None;
    let mut function = None;
    while at < text.len() {
        let i = at;
        let c = text[i];
        at += 1;
        match c {
            0x5c if !quoted => at += 1, // escaped code unit
            0x27 if depth == 0 && rules => quoted = !quoted,
            _ if quoted => {}
            0x5b => depth += 1,
            0x5d if depth != 0 => depth -= 1,
            _ if depth != 0 => {}
            0x23 if rules => {
                while at < text.len() && text[at] != 0x0a {
                    at += 1;
                }
            }
            0x3a if rules && text.get(at) == Some(&0x3a) => {
                at += 1;
                directive = Some(at);
            }
            0x26 | 0x2206 if rules => function = Some(at),
            0x28 if rules => {
                if let Some(begin) = function.take() {
                    // Functions call a single filter ID in the forward
                    // direction even when parsing reverse rules.
                    match check_trans_reference(&entries, &text[begin..i], false) {
                        Err(U_INVALID_ID) => return Err(U_INVALID_FUNCTION),
                        result => result?,
                    }
                }
            }
            0x3b if rules => {
                if let Some(begin) = directive.take() {
                    check_trans_reference(&entries, &text[begin..i], reverse)?;
                }
                function = None;
            }
            0x3b => {
                check_trans_reference(&entries, &text[start..i], reverse)?;
                start = at;
            }
            _ => {}
        }
    }
    if start != 0 {
        check_trans_reference(&entries, &text[start..], reverse)?;
    }
    Ok(())
}

unsafe fn trans_override(
    id: &[u16],
    reverse: bool,
    err: &mut i32,
) -> Result<Option<*mut c_void>, i32> {
    let entries = transliterators().lock().unwrap_or_else(|e| e.into_inner());
    if entries.overrides.is_empty() {
        return Ok(None);
    }
    let Some((active, other)) = direct_trans_id(id, reverse)? else {
        return Ok(None);
    };
    let filter = active.filter;
    let key = active.id.name(true);
    let Some(entry) = entries
        .overrides
        .iter()
        .find(|r| same_trans_id(&r.id, &key))
    else {
        return Ok(None);
    };
    if !active.valid() || other.as_ref().is_some_and(|id| !id.valid()) {
        return Ok(None);
    }
    let prototype = entry.prototype.as_ref().ok_or(U_INVALID_ID)?;
    // Native cloning does not invoke UReplaceable callbacks. Serialize
    // prototype access so two concurrent opens do not race or reject one another.
    let clone = icu_sym!("utrans_clone", TransCopy).ok_or(U_UNSUPPORTED_ERROR)?;
    let apply_filter = if filter.is_empty() {
        None
    } else {
        Some(icu_sym!("utrans_setFilter", TransFilter).ok_or(U_UNSUPPORTED_ERROR)?)
    };
    let close = prototype.native.close;
    let raw = clone(prototype.native.addr as *const c_void, err);
    drop(entries);
    if let Some(set) = apply_filter {
        if !raw.is_null() && !u_failure(*err) {
            set(raw, filter.as_ptr(), filter.len() as i32, err);
        }
    }
    let mut alias = Vec::new();
    active.append_to(&mut alias);
    if let Some(inverse) = other {
        alias.push(b'(' as u16);
        inverse.append_to(&mut alias);
        alias.push(b')' as u16);
    }
    alias.push(0);
    track_trans(raw, err, Some(Arc::new(alias)), false, close).map(Some)
}

unsafe fn finish_inverse(
    raw: *mut c_void,
    id: &[u16],
    prior_status: i32,
    err: &mut i32,
    close: NativeClose,
) -> Result<*mut c_void, i32> {
    // Native special inverses take precedence. A guest-only pair of
    // source-target registrations may have no matching native ID.
    if raw.is_null() && *err == U_INVALID_ID {
        let mut status = prior_status;
        if let Some(custom) = trans_override(id, true, &mut status)? {
            *err = status;
            return Ok(custom);
        }
    }
    track_trans(raw, err, None, true, close)
}

pub unsafe extern "win64" fn utrans_openU(
    id: *const u16,
    id_length: i32,
    direction: i32,
    rules: *const u16,
    rules_length: i32,
    parse_error: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!("utrans_openU", TransOpen).ok_or(U_UNSUPPORTED_ERROR)?;
        require(!id.is_null() && matches!(direction, 0 | 1))?;
        let id = checked_wide_input(id, id_length)?;
        let rules = if rules.is_null() {
            if direction == 0 {
                if let Some(custom) = trans_override(&id, false, err)? {
                    return Ok(custom);
                }
            }
            check_nested_transforms(&id, false, direction == 1)?;
            None
        } else {
            let body = checked_wide_input(rules, rules_length)?;
            check_nested_transforms(&body, true, direction == 1)?;
            Some(body)
        };
        let (p, n) = rules
            .as_ref()
            .map_or((null(), 0), |r| (r.as_ptr(), r.len() as i32));
        let prior = *err;
        let close = icu_sym!("utrans_close", NativeClose).ok_or(U_UNSUPPORTED_ERROR)?;
        let raw = buffer(
            parse_error,
            usize::from(!parse_error.is_null()),
            true,
            |parse| open(id.as_ptr(), id.len() as i32, direction, p, n, parse, err),
        )?;
        if direction == 1 && rules.is_none() {
            finish_inverse(raw, &id, prior, err, close)
        } else {
            track_trans(raw, err, None, false, close)
        }
    })
}

pub unsafe extern "win64" fn utrans_clone(trans: *const c_void, status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let lease = trans_lease(trans)?;
        let clone = icu_sym!("utrans_clone", TransCopy).ok_or(U_UNSUPPORTED_ERROR)?;
        track_trans(
            clone(trans, err),
            err,
            lease.0.alias.clone(),
            false,
            lease.0.native.close,
        )
    })
}

pub unsafe extern "win64" fn utrans_openInverse(
    trans: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let lease = trans_lease(trans)?;
        let id = lease.0.id()?;
        if lease.0.alias.is_some() {
            // The underlying clone still bears its prototype's ID. Resolve
            // the guest-visible spelling, including filters and A(B) forms.
            return Ok(utrans_openU(
                id.as_ptr(),
                id.len() as i32,
                1,
                null(),
                0,
                null_mut(),
                err,
            ));
        }
        check_nested_transforms(id, false, true)?;
        let open = icu_sym!("utrans_openInverse", TransCopy).ok_or(U_UNSUPPORTED_ERROR)?;
        let prior = *err;
        finish_inverse(open(trans, err), id, prior, err, lease.0.native.close)
    })
}

pub unsafe extern "win64" fn utrans_close(trans: *mut c_void) {
    let removed = transliterators()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .live
        .remove(&(trans as usize));
    drop(removed);
}

pub unsafe extern "win64" fn utrans_getUnicodeID(
    trans: *const c_void,
    length: *mut i32,
) -> *const u16 {
    let Ok(lease) = trans_lease(trans) else {
        return null();
    };
    let Ok(id) = lease.0.id() else {
        return null();
    };
    if optional_output(length).is_err() {
        return null();
    }
    if !length.is_null() {
        length.write_unaligned(id.len() as i32);
    }
    id.as_ptr()
}

pub unsafe extern "win64" fn utrans_register(trans: *mut c_void, status: *mut i32) {
    with_status(status, (), |_| {
        let lease = trans_lease(trans)?;
        let id = DirectId::parse(lease.0.id()?).name(true);
        let mut entries = transliterators().lock().unwrap_or_else(|e| e.into_inner());
        let prototype = entries
            .live
            .remove(&(trans as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        if let Some(entry) = entries
            .overrides
            .iter_mut()
            .find(|e| same_trans_id(&e.id, &id))
        {
            entry.prototype = Some(prototype);
        } else {
            entries.overrides.push(TransRegistration {
                id,
                prototype: Some(prototype),
            });
        }
        drop(lease);
        Ok(())
    })
}

pub unsafe extern "win64" fn utrans_unregisterID(id: *const u16, length: i32) {
    let Ok(id) = checked_wide_input(id, length) else {
        return;
    };
    if id.is_empty() {
        return;
    }
    let id = DirectId::parse(&id).name(true);
    // Unknown IDs are a no-op. Keep a tombstone only if an installed
    // transliterator would otherwise become visible again after removal.
    let mut installed = false;
    if native_trans_ids(&mut 0, |native| {
        installed = same_trans_id(native, &id);
        !installed
    })
    .is_err()
    {
        return;
    }
    let mut entries = transliterators().lock().unwrap_or_else(|e| e.into_inner());
    entries
        .overrides
        .retain(|entry| !same_trans_id(&entry.id, &id));
    if installed {
        entries.overrides.push(TransRegistration {
            id,
            prototype: None,
        });
    }
}

unsafe fn native_trans_ids(
    err: &mut i32,
    mut visit: impl FnMut(&[u16]) -> bool,
) -> Result<(), i32> {
    let open = icu_sym!(
        "utrans_openIDs",
        unsafe extern "C" fn(*mut i32) -> *mut c_void
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    let next = icu_sym!(
        "uenum_unext",
        unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> *const u16
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    let close =
        icu_sym!("uenum_close", unsafe extern "C" fn(*mut c_void)).ok_or(U_UNSUPPORTED_ERROR)?;
    let en = open(err);
    if en.is_null() {
        return Err(if u_failure(*err) {
            *err
        } else {
            U_MEMORY_ALLOCATION_ERROR
        });
    }
    loop {
        let mut n = 0;
        let raw = next(en, &mut n, err);
        if raw.is_null() || u_failure(*err) {
            break;
        }
        if n < 0 {
            *err = U_INTERNAL_PROGRAM_ERROR;
            break;
        }
        if !visit(std::slice::from_raw_parts(raw, n as usize)) {
            break;
        }
    }
    close(en);
    if u_failure(*err) {
        return Err(*err);
    }
    Ok(())
}

unsafe fn trans_ids(err: &mut i32) -> Result<Option<Vec<Vec<u16>>>, i32> {
    let entries = transliterators().lock().unwrap_or_else(|e| e.into_inner());
    if entries.overrides.is_empty() {
        return Ok(None);
    }
    let mut ids = Vec::new();
    let mut installed = vec![false; entries.overrides.len()];
    native_trans_ids(err, |id| {
        if let Some(i) = entries
            .overrides
            .iter()
            .position(|r| same_trans_id(&r.id, id))
        {
            installed[i] = true;
            if entries.overrides[i].prototype.is_none() {
                return true;
            }
        }
        ids.push(id.to_vec());
        true
    })?;
    for (entry, installed) in entries.overrides.iter().zip(installed) {
        if !installed && entry.prototype.is_some() {
            ids.push(entry.id.clone());
        }
    }
    Ok(Some(ids))
}

pub unsafe extern "win64" fn utrans_countAvailableIDs() -> i32 {
    match trans_ids(&mut 0) {
        Ok(Some(ids)) => ids.len() as i32,
        Ok(None) => icu_sym!("utrans_countAvailableIDs", unsafe extern "C" fn() -> i32)
            .map_or(0, |count| count()),
        Err(_) => 0,
    }
}

pub unsafe extern "win64" fn utrans_openIDs(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        if let Some(mut ids) = trans_ids(err)? {
            let pointers: Vec<_> = ids
                .iter_mut()
                .map(|s| {
                    s.push(0);
                    s.as_ptr()
                })
                .collect();
            return Ok(super::uenum_openUCharStringsEnumeration(
                pointers.as_ptr(),
                pointers.len() as i32,
                err,
            ));
        }
        let open = icu_sym!(
            "utrans_openIDs",
            unsafe extern "C" fn(*mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(register_enum(open(err), *err))
    })
}

pub unsafe extern "win64" fn utrans_setFilter(
    trans: *mut c_void,
    pattern: *const u16,
    length: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let _lease = trans_lease(trans)?;
        let set = icu_sym!("utrans_setFilter", TransFilter).ok_or(U_UNSUPPORTED_ERROR)?;
        if pattern.is_null() {
            set(trans, null(), 0, err);
        } else {
            let filter = checked_wide_input(pattern, length)?;
            let p = if filter.is_empty() {
                null()
            } else {
                filter.as_ptr()
            };
            set(trans, p, filter.len() as i32, err);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn utrans_getSourceSet(
    trans: *const c_void,
    ignore_filter: i8,
    fill_in: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, fill_in, |err| {
        let _lease = trans_lease(trans)?;
        let get = icu_sym!(
            "utrans_getSourceSet",
            unsafe extern "C" fn(*const c_void, i8, *mut c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        fill_set(fill_in, true, |raw| {
            let result = get(trans, ignore_filter, raw, err);
            if u_failure(*err) {
                return Err(*err);
            }
            if result != raw {
                return Err(U_INTERNAL_PROGRAM_ERROR);
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn utrans_toRules(
    trans: *const c_void,
    escape: i8,
    dest: *mut u16,
    cap: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let _lease = trans_lease(trans)?;
        let rules = icu_sym!(
            "utrans_toRules",
            unsafe extern "C" fn(*const c_void, i8, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        with_output(dest, cap, |out| rules(trans, escape, out, cap, err))
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UTransPosition {
    pub context_start: i32,
    pub context_limit: i32,
    pub start: i32,
    pub limit: i32,
}
const _: () = assert!(std::mem::size_of::<UTransPosition>() == 16);

unsafe fn transform_text(
    trans: *const c_void,
    text: *mut u16,
    length: *mut i32,
    cap: i32,
    status: *mut i32,
    transform: impl FnOnce(*mut u16, &mut i32, &mut i32) -> Result<(), i32>,
) {
    with_status(status, (), |err| {
        let _lease = trans_lease(trans)?;
        require(!text.is_null() && cap >= 0)?;
        let mut n = if length.is_null() { -1 } else { inout(length)? };
        if n < 0 {
            let terminated = checked_terminated_len(text, cap as usize)?;
            require(terminated < cap as usize)?;
            n = terminated as i32;
        }
        require(n <= cap)?;
        with_output(text, cap, |buf| transform(buf, &mut n, err))??;
        if !length.is_null() {
            length.write_unaligned(n);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn utrans_transUChars(
    trans: *const c_void,
    text: *mut u16,
    length: *mut i32,
    cap: i32,
    start: i32,
    limit: *mut i32,
    status: *mut i32,
) {
    transform_text(trans, text, length, cap, status, |buf, n, err| {
        let mut end = inout(limit)?;
        let apply = icu_sym!(
            "utrans_transUChars",
            unsafe extern "C" fn(*const c_void, *mut u16, *mut i32, i32, i32, *mut i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        apply(trans, buf, n, cap, start, &mut end, err);
        limit.write_unaligned(end);
        Ok(())
    })
}

pub unsafe extern "win64" fn utrans_transIncrementalUChars(
    trans: *const c_void,
    text: *mut u16,
    length: *mut i32,
    cap: i32,
    pos: *mut UTransPosition,
    status: *mut i32,
) {
    transform_text(trans, text, length, cap, status, |buf, n, err| {
        let mut local = inout(pos)?;
        let apply = icu_sym!(
            "utrans_transIncrementalUChars",
            unsafe extern "C" fn(
                *const c_void,
                *mut u16,
                *mut i32,
                i32,
                *mut UTransPosition,
                *mut i32,
            )
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        apply(trans, buf, n, cap, &mut local, err);
        pos.write_unaligned(local);
        Ok(())
    })
}

// UReplaceable is opaque to us. Copy the six Win64 dispatch addresses before
// entering ICU and keep its replacement callback table native throughout.
// In particular, ICU never branches to a guest address as an AArch64 function.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UReplaceableCallbacks {
    pub length: usize,
    pub char_at: usize,
    pub char32_at: usize,
    pub replace: usize,
    pub extract: usize,
    pub copy: usize,
}

const _: () = assert!(std::mem::size_of::<UReplaceableCallbacks>() == 48);

#[repr(C)]
struct Replaceable {
    guest: *mut c_void,
    functions: UReplaceableCallbacks,
}

impl Replaceable {
    unsafe fn read(
        guest: *mut c_void,
        callbacks: *const UReplaceableCallbacks,
    ) -> Result<Self, i32> {
        require(!guest.is_null() && text_span(callbacks, 1, false))?;
        let functions = callbacks.read_unaligned();
        require(
            [
                functions.length,
                functions.char_at,
                functions.char32_at,
                functions.replace,
                functions.extract,
                functions.copy,
            ]
            .into_iter()
            .all(valid_callback),
        )?;
        Ok(Self { guest, functions })
    }

    unsafe fn dispatch(&self, address: usize, a: i32, b: i32, c: u64, d: i32) -> u64 {
        crate::call_guest8(
            address,
            self.guest as u64,
            a as u32 as u64,
            b as u32 as u64,
            c,
            d as u32 as u64,
            0,
            0,
            0,
        )
    }
}

#[repr(C)]
struct ReplacementFunctions {
    length: unsafe extern "C" fn(*const Replaceable) -> i32,
    char_at: unsafe extern "C" fn(*const Replaceable, i32) -> u16,
    char32_at: unsafe extern "C" fn(*const Replaceable, i32) -> i32,
    replace: unsafe extern "C" fn(*mut Replaceable, i32, i32, *const u16, i32),
    extract: unsafe extern "C" fn(*mut Replaceable, i32, i32, *mut u16),
    copy: unsafe extern "C" fn(*mut Replaceable, i32, i32, i32),
}

unsafe extern "C" fn rep_length(rep: *const Replaceable) -> i32 {
    (*rep).dispatch((*rep).functions.length, 0, 0, 0, 0) as i32
}

unsafe extern "C" fn rep_char_at(rep: *const Replaceable, i: i32) -> u16 {
    (*rep).dispatch((*rep).functions.char_at, i, 0, 0, 0) as u16
}

unsafe extern "C" fn rep_char32_at(rep: *const Replaceable, i: i32) -> i32 {
    (*rep).dispatch((*rep).functions.char32_at, i, 0, 0, 0) as i32
}

unsafe extern "C" fn rep_replace(
    rep: *mut Replaceable,
    start: i32,
    limit: i32,
    text: *const u16,
    length: i32,
) {
    (*rep).dispatch((*rep).functions.replace, start, limit, text as u64, length);
}

unsafe extern "C" fn rep_extract(rep: *mut Replaceable, start: i32, limit: i32, dest: *mut u16) {
    (*rep).dispatch((*rep).functions.extract, start, limit, dest as u64, 0);
}

unsafe extern "C" fn rep_copy(rep: *mut Replaceable, start: i32, limit: i32, dest: i32) {
    (*rep).dispatch((*rep).functions.copy, start, limit, dest as u32 as u64, 0);
}

static REPLACEMENT: ReplacementFunctions = ReplacementFunctions {
    length: rep_length,
    char_at: rep_char_at,
    char32_at: rep_char32_at,
    replace: rep_replace,
    extract: rep_extract,
    copy: rep_copy,
};

pub unsafe extern "win64" fn utrans_trans(
    trans: *const c_void,
    rep: *mut c_void,
    callbacks: *const UReplaceableCallbacks,
    start: i32,
    limit: *mut i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let _lease = trans_lease(trans)?;
        let mut local = Replaceable::read(rep, callbacks)?;
        let mut end = inout(limit)?;
        let apply = icu_sym!(
            "utrans_trans",
            unsafe extern "C" fn(
                *const c_void,
                *mut Replaceable,
                *const ReplacementFunctions,
                i32,
                *mut i32,
                *mut i32,
            )
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        apply(trans, &mut local, &REPLACEMENT, start, &mut end, err);
        require(text_span(limit, 1, true))?;
        limit.write_unaligned(end);
        Ok(())
    })
}

pub unsafe extern "win64" fn utrans_transIncremental(
    trans: *const c_void,
    rep: *mut c_void,
    callbacks: *const UReplaceableCallbacks,
    pos: *mut UTransPosition,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let _lease = trans_lease(trans)?;
        let mut local = Replaceable::read(rep, callbacks)?;
        let mut position = inout(pos)?;
        let apply = icu_sym!(
            "utrans_transIncremental",
            unsafe extern "C" fn(
                *const c_void,
                *mut Replaceable,
                *const ReplacementFunctions,
                *mut UTransPosition,
                *mut i32,
            )
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        apply(trans, &mut local, &REPLACEMENT, &mut position, err);
        require(text_span(pos, 1, true))?;
        pos.write_unaligned(position);
        Ok(())
    })
}

// Converters can invoke two kinds of callbacks. The native library only
// receives our two C trampolines and immutable context records. Expose the
// original guest address and context when an action is queried/replaced.
#[derive(Clone, Copy)]
struct GuestAction {
    address: usize,
    context: usize,
}

type ActionPins = Arc<Mutex<[Option<Arc<GuestAction>>; 2]>>;

#[derive(Clone, Copy)]
enum Direction {
    To = 0,
    From = 1,
}

const UCNV_CLONE: i32 = 5;
const UCNV_CLOSE: i32 = 4;

thread_local! {
    static ACTIVE_CALLBACK: std::cell::Cell<(usize, i32)> = const { std::cell::Cell::new((0, -1)) };
    static CLONE_ACTIONS: std::cell::RefCell<Option<ActionPins>> = const { std::cell::RefCell::new(None) };
}

fn converter_actions(cnv: *const c_void) -> Result<ActionPins, i32> {
    if ACTIVE_CALLBACK.get() == (cnv as usize, UCNV_CLONE) {
        return CLONE_ACTIONS
            .with_borrow(Clone::clone)
            .ok_or(U_INVALID_STATE_ERROR);
    }
    let converters = converters().lock().unwrap_or_else(|e| e.into_inner());
    Ok(converters
        .get(&(cnv as usize))
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?
        .actions
        .clone())
}

// ucnv_clone/safeClone invoke both clone callbacks *before* returning the
// new handle. A callback may install its own context on the clone. Keep that
// state separate from its parent and from nested clones on this thread.
unsafe fn clone_scope<T>(
    cnv: *const c_void,
    call: impl FnOnce() -> T,
) -> Result<(T, ActionPins), i32> {
    // ucnv_ct.cpp allocates per-instance state but supplies no custom
    // safeClone. A shallow native copy makes both converters own it and
    // closing either invalidates the other. This also matters to the
    // temporary clone used by ucnv_setSubstString.
    const UCNV_COMPOUND_TEXT: i32 = 33;
    let converter_type = icu_sym!("ucnv_getType", unsafe extern "C" fn(*const c_void) -> i32)
        .ok_or(U_UNSUPPORTED_ERROR)?;
    if converter_type(cnv) == UCNV_COMPOUND_TEXT {
        return Err(U_UNSUPPORTED_ERROR);
    }
    let source = converter_actions(cnv)?;
    let actions = Arc::new(Mutex::new(
        source.lock().unwrap_or_else(|e| e.into_inner()).clone(),
    ));
    let previous = CLONE_ACTIONS.replace(Some(actions.clone()));
    let result = call();
    CLONE_ACTIONS.set(previous);
    Ok((result, actions))
}

// A callback may query/replace its action and use the callback writers on
// the already leased converter. It may not start a second conversion on it.
pub(super) fn callback_lease(cnv: *const c_void) -> Result<Option<ConverterLease>, i32> {
    if !cnv.is_null() && ACTIVE_CALLBACK.get().0 == cnv as usize {
        return Ok(None);
    }
    converter_lease(cnv)
        .map(Some)
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConverterArgs<S, D> {
    pub size: u16,
    pub flush: i8,
    pub converter: *mut c_void,
    pub source: *const S,
    pub source_limit: *const S,
    pub target: *mut D,
    pub target_limit: *const D,
    pub offsets: *mut i32,
}

pub type UConverterToUnicodeArgs = ConverterArgs<c_char, u16>;
pub type UConverterFromUnicodeArgs = ConverterArgs<u16, c_char>;
const _: () = assert!(std::mem::size_of::<UConverterToUnicodeArgs>() == 56);
const _: () = assert!(std::mem::size_of::<UConverterFromUnicodeArgs>() == 56);

type ToAction = unsafe extern "C" fn(
    *const c_void,
    *mut UConverterToUnicodeArgs,
    *const c_char,
    i32,
    i32,
    *mut i32,
);
type FromAction = unsafe extern "C" fn(
    *const c_void,
    *mut UConverterFromUnicodeArgs,
    *const u16,
    i32,
    i32,
    i32,
    *mut i32,
);

// A native fromUnicode converter can advance its offsets even if no
// output was produced. Restore one offset per target unit for the bridge.
// No guest callback should ever see a pointer into the private padding.
fn stream_offset_cursor(cursor: *mut i32, remaining: usize) -> *mut i32 {
    if cursor.is_null() {
        return cursor;
    }
    STAGED.with_borrow(|stack| {
        for stage in stack.iter().rev().filter(|stage| stage.offset_padding > 0) {
            let base = stage.host.cast::<i32>();
            let count = stage.len / std::mem::size_of::<i32>();
            if cursor >= base
                && cursor <= base.wrapping_add(count + stage.offset_padding)
                && remaining <= count
            {
                return base.wrapping_add(count - remaining);
            }
        }
        cursor
    })
}

unsafe fn guest_action<S: Copy, D: Copy>(
    context: *const c_void,
    args: *mut ConverterArgs<S, D>,
    code: *const S,
    length: i32,
    point: Option<i32>,
    reason: i32,
    status: *mut i32,
) {
    // Context is our pinned record, never a guest-provided pointer. Copy
    // before dispatch in case the guest changes its converter callback.
    let action = context.cast::<GuestAction>().read();
    let mut host = args.read();
    let remaining = units(host.target, host.target_limit).unwrap_or(0);
    host.offsets = stream_offset_cursor(host.offsets, remaining);
    let translate = || {
        let mut original = host;
        (original.source, original.source_limit) =
            guest_range(host.source, host.source_limit, false)?;
        let (target, limit) = guest_range(host.target, host.target_limit, true)?;
        original.target = target.cast_mut();
        original.target_limit = limit;
        original.offsets = guest_range(host.offsets, host.offsets.wrapping_add(remaining), true)?
            .0
            .cast_mut();
        let code = guest_range(code, code.wrapping_add(length.max(0) as usize), false)?.0;
        Ok::<_, i32>((original, code))
    };
    let Ok((original, code)) = translate() else {
        status.write(U_ILLEGAL_ARGUMENT_ERROR);
        return;
    };
    let mut local = original;
    let mut err = status.read();
    let p = std::ptr::addr_of_mut!(local) as u64;
    let e = std::ptr::addr_of_mut!(err) as u64;
    let parent = ACTIVE_CALLBACK.replace((local.converter as usize, reason));
    if let Some(point) = point {
        crate::call_guest8(
            action.address,
            action.context as u64,
            p,
            code as u64,
            length as u32 as u64,
            point as u32 as u64,
            reason as u32 as u64,
            e,
            0,
        );
    } else {
        crate::call_guest8(
            action.address,
            action.context as u64,
            p,
            code as u64,
            length as u32 as u64,
            reason as u32 as u64,
            e,
            0,
            0,
        );
    }
    ACTIVE_CALLBACK.set(parent);
    // Transfer cursor movement only. In particular, the guest cannot expand
    // the host writer's limit, redirect the converter, or smuggle out-of-range
    // offsets into the rest of this native conversion.
    let (Ok(read), Ok(written), Ok(offsets)) = (
        units(original.source, local.source),
        units(original.target, local.target),
        units(original.offsets, local.offsets),
    ) else {
        status.write(U_ILLEGAL_ARGUMENT_ERROR);
        return;
    };
    if original.converter != local.converter
        || original.source_limit != local.source_limit
        || original.target_limit != local.target_limit
        || local.source > original.source_limit
        || local.target.cast_const() > original.target_limit
        || (original.offsets.is_null() && !local.offsets.is_null())
        || offsets > written
        || !sync_writer(host.target, original.target, written)
        || !sync_writer(host.offsets, original.offsets, offsets)
    {
        status.write(U_ILLEGAL_ARGUMENT_ERROR);
        return;
    }
    (*args).source = host.source.wrapping_add(read);
    (*args).target = host.target.wrapping_add(written);
    (*args).offsets = host.offsets.wrapping_add(offsets);
    status.write(err);
}

unsafe extern "C" fn call_to_action(
    context: *const c_void,
    args: *mut UConverterToUnicodeArgs,
    code: *const c_char,
    length: i32,
    reason: i32,
    status: *mut i32,
) {
    guest_action(context, args, code, length, None, reason, status)
}

unsafe extern "C" fn call_from_action(
    context: *const c_void,
    args: *mut UConverterFromUnicodeArgs,
    code: *const u16,
    length: i32,
    point: i32,
    reason: i32,
    status: *mut i32,
) {
    guest_action(context, args, code, length, Some(point), reason, status)
}

type GetAction<F> = unsafe extern "C" fn(*const c_void, *mut Option<F>, *mut *const c_void);
type SetAction<F> = unsafe extern "C" fn(
    *mut c_void,
    F,
    *const c_void,
    *mut Option<F>,
    *mut *const c_void,
    *mut i32,
);

unsafe fn current_action(cnv: *const c_void, direction: Direction) -> Result<GuestAction, i32> {
    let mut ctx = null();
    // Fresh ICU converters have the default SUBSTITUTE callback. Every
    // guest-supplied callback, including a chained default, uses our bridge.
    let (actual, bridge, native_default, guest_default) = match direction {
        Direction::To => {
            let read =
                icu_sym!("ucnv_getToUCallBack", GetAction<ToAction>).ok_or(U_UNSUPPORTED_ERROR)?;
            let mut action = None;
            read(cnv, &mut action, &mut ctx);
            (
                action.ok_or(U_INVALID_STATE_ERROR)? as *const (),
                call_to_action as *const (),
                icu_sym!("UCNV_TO_U_CALLBACK_SUBSTITUTE", ToAction).ok_or(U_UNSUPPORTED_ERROR)?
                    as *const (),
                UCNV_TO_U_CALLBACK_SUBSTITUTE as *const () as usize,
            )
        }
        Direction::From => {
            let read = icu_sym!("ucnv_getFromUCallBack", GetAction<FromAction>)
                .ok_or(U_UNSUPPORTED_ERROR)?;
            let mut action = None;
            read(cnv, &mut action, &mut ctx);
            (
                action.ok_or(U_INVALID_STATE_ERROR)? as *const (),
                call_from_action as *const (),
                icu_sym!("UCNV_FROM_U_CALLBACK_SUBSTITUTE", FromAction)
                    .ok_or(U_UNSUPPORTED_ERROR)? as *const (),
                UCNV_FROM_U_CALLBACK_SUBSTITUTE as *const () as usize,
            )
        }
    };
    if actual == bridge && !ctx.is_null() {
        return Ok(ctx.cast::<GuestAction>().read());
    }
    if actual != native_default {
        return Err(U_UNSUPPORTED_ERROR);
    }
    crate::register_native_va(guest_default as u64, guest_default);
    Ok(GuestAction {
        address: guest_default,
        context: ctx as usize,
    })
}

unsafe fn write_action(action: GuestAction, address: *mut usize, context: *mut *const c_void) {
    if !address.is_null() {
        address.write_unaligned(action.address);
    }
    if !context.is_null() {
        context.write_unaligned(action.context as *const c_void);
    }
}

unsafe fn get_action(
    cnv: *const c_void,
    address: *mut usize,
    context: *mut *const c_void,
    direction: Direction,
) {
    let Ok(_lease) = callback_lease(cnv) else {
        return;
    };
    if optional_output(address).is_err() || optional_output(context).is_err() {
        return;
    }
    if let Ok(action) = current_action(cnv, direction) {
        write_action(action, address, context);
    }
}

pub unsafe extern "win64" fn ucnv_getToUCallBack(
    cnv: *const c_void,
    address: *mut usize,
    context: *mut *const c_void,
) {
    get_action(cnv, address, context, Direction::To);
}

pub unsafe extern "win64" fn ucnv_getFromUCallBack(
    cnv: *const c_void,
    address: *mut usize,
    context: *mut *const c_void,
) {
    get_action(cnv, address, context, Direction::From);
}

unsafe fn install_action(
    cnv: *mut c_void,
    address: usize,
    context: *const c_void,
    old_address: *mut usize,
    old_context: *mut *const c_void,
    status: *mut i32,
    direction: Direction,
) {
    with_status(status, (), |err| {
        let _lease = callback_lease(cnv)?;
        if ACTIVE_CALLBACK.get() == (cnv as usize, UCNV_CLOSE) {
            return Err(U_INVALID_STATE_ERROR);
        }
        require(valid_callback(address))?;
        optional_output(old_address)?;
        optional_output(old_context)?;
        let previous = current_action(cnv, direction)?;
        let actions = converter_actions(cnv)?;
        let next = Arc::new(GuestAction {
            address,
            context: context as usize,
        });
        let ctx = Arc::as_ptr(&next).cast();
        match direction {
            Direction::To => {
                let set = icu_sym!("ucnv_setToUCallBack", SetAction<ToAction>)
                    .ok_or(U_UNSUPPORTED_ERROR)?;
                set(cnv, call_to_action, ctx, null_mut(), null_mut(), err);
            }
            Direction::From => {
                let set = icu_sym!("ucnv_setFromUCallBack", SetAction<FromAction>)
                    .ok_or(U_UNSUPPORTED_ERROR)?;
                set(cnv, call_from_action, ctx, null_mut(), null_mut(), err);
            }
        }
        if !u_failure(*err) {
            actions.lock().unwrap_or_else(|e| e.into_inner())[direction as usize] = Some(next);
            write_action(previous, old_address, old_context);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ucnv_setToUCallBack(
    cnv: *mut c_void,
    address: usize,
    context: *const c_void,
    old_address: *mut usize,
    old_context: *mut *const c_void,
    status: *mut i32,
) {
    install_action(
        cnv,
        address,
        context,
        old_address,
        old_context,
        status,
        Direction::To,
    )
}

pub unsafe extern "win64" fn ucnv_setFromUCallBack(
    cnv: *mut c_void,
    address: usize,
    context: *const c_void,
    old_address: *mut usize,
    old_context: *mut *const c_void,
    status: *mut i32,
) {
    install_action(
        cnv,
        address,
        context,
        old_address,
        old_context,
        status,
        Direction::From,
    )
}

// Callback APIs use a struct containing cursors rather than pointer-to-pointer
// parameters. As in stream(), translate the advanced pointers back into the
// guest spans before returning. The two native callback overflow arrays are
// each 32 units (UCNV_ERROR_BUFFER_LENGTH in ICU's ucnv_bld.h).
const CALLBACK_OVERFLOW: usize = 32;

unsafe fn callback_frame<S: Copy, D: Copy>(
    args: *mut ConverterArgs<S, D>,
    call: impl FnOnce(&mut ConverterArgs<S, D>, usize) -> Result<(), i32>,
) -> Result<(), i32> {
    let original = inout(args)?;
    require(original.size as usize >= std::mem::size_of::<ConverterArgs<S, D>>())?;
    let _lease = callback_lease(original.converter)?;
    let cap = units(original.target, original.target_limit)?;
    let count = if original.offsets.is_null() { 0 } else { cap };
    buffer(original.target, cap, true, |target| {
        buffer(original.offsets, count, true, |offsets| {
            let mut local = ConverterArgs {
                target,
                target_limit: target.wrapping_add(cap),
                offsets,
                ..original
            };
            call(&mut local, cap)?;
            let n = advanced(target, local.target, cap)?;
            let off = advanced(offsets, local.offsets, count)?;
            require(text_span(args, 1, true))?;
            std::ptr::addr_of_mut!((*args).target).write_unaligned(original.target.wrapping_add(n));
            std::ptr::addr_of_mut!((*args).offsets)
                .write_unaligned(original.offsets.wrapping_add(off));
            Ok(())
        })?
    })?
}

#[derive(Clone, Copy, PartialEq)]
enum BuiltinAction {
    Stop,
    Skip,
    Substitute,
    Escape,
}

// In contrast to normal ICU entry points the incoming error is the reason
// to run a converter callback. A handler can clear it, preserve it or replace
// it with an overflow error. STOP/SKIP and lifecycle events need no output.
unsafe fn builtin_action<S: Copy, D: Copy>(
    action: BuiltinAction,
    context: *const c_void,
    args: *mut ConverterArgs<S, D>,
    code: *const S,
    length: i32,
    reason: i32,
    status: *mut i32,
    call: impl FnOnce(*const c_void, *mut ConverterArgs<S, D>, *const S, &mut i32) -> Result<(), i32>,
) {
    if !text_span(status, 1, true) {
        return;
    }
    let mut err = read_err(status);
    let run = || {
        require(reason >= 0)?;
        // Built-in actions inspect only the option byte. Snapshot it so
        // the native writer uses the same option as the size check below.
        let mut option = [0u8; 2];
        let context = if reason <= 2 && !context.is_null() && action != BuiltinAction::Stop {
            require(text_span(context.cast::<u8>(), 1, false))?;
            option[0] = context.cast::<u8>().read_unaligned();
            option.as_ptr().cast()
        } else {
            null()
        };
        if reason > 2 || matches!(action, BuiltinAction::Stop | BuiltinAction::Skip) {
            return call(context, null_mut(), null(), &mut err);
        }
        callback_frame(args, |local, cap| {
            if action != BuiltinAction::Escape {
                return call(context, local, null(), &mut err);
            }
            // Escape uses fixed temporary arrays. The possible error
            // sequences are at most eight bytes or two UTF-16 units.
            let byte_input = std::mem::size_of::<S>() == 1;
            let max_units = if byte_input { 8 } else { 2 };
            require((1..=max_units).contains(&length))?;
            if byte_input {
                let mut bytes = [0u8; 8];
                let n = length as usize;
                require(text_span(code, n, false))?;
                std::ptr::copy_nonoverlapping(code.cast(), bytes.as_mut_ptr(), n);
                // ucnv_err.cpp emits %XFF or backslash-xFF by default.
                // XML escapes have variable-width decimal or hex digits.
                let needed: usize = bytes[..n]
                    .iter()
                    .map(|&b| match option[0] {
                        b'D' => 4 + usize::from(b >= 10) + usize::from(b >= 100),
                        b'X' => 5 + usize::from(b >= 16),
                        _ => 4,
                    })
                    .sum();
                if needed > cap + CALLBACK_OVERFLOW {
                    return Err(U_INDEX_OUTOFBOUNDS_ERROR);
                }
                return call(context, local, bytes.as_ptr().cast(), &mut err);
            }
            buffer(code.cast_mut(), length as usize, false, |input| {
                call(context, local, input, &mut err)
            })?
        })
    };
    if let Err(code) = run() {
        err = code;
    }
    write_err(status, err);
}

unsafe fn builtin_to(
    action: BuiltinAction,
    context: *const c_void,
    args: *mut UConverterToUnicodeArgs,
    code: *const c_char,
    length: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_action(
        action,
        context,
        args,
        code,
        length,
        reason,
        status,
        |context, local, input, err| {
            let apply = match action {
                BuiltinAction::Stop => icu_sym!("UCNV_TO_U_CALLBACK_STOP", ToAction),
                BuiltinAction::Skip => icu_sym!("UCNV_TO_U_CALLBACK_SKIP", ToAction),
                BuiltinAction::Substitute => icu_sym!("UCNV_TO_U_CALLBACK_SUBSTITUTE", ToAction),
                BuiltinAction::Escape => icu_sym!("UCNV_TO_U_CALLBACK_ESCAPE", ToAction),
            }
            .ok_or(U_UNSUPPORTED_ERROR)?;
            apply(context, local, input, length, reason, err);
            Ok(())
        },
    )
}

unsafe fn builtin_from(
    action: BuiltinAction,
    context: *const c_void,
    args: *mut UConverterFromUnicodeArgs,
    code: *const u16,
    length: i32,
    point: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_action(
        action,
        context,
        args,
        code,
        length,
        reason,
        status,
        |context, local, input, err| {
            let apply = match action {
                BuiltinAction::Stop => icu_sym!("UCNV_FROM_U_CALLBACK_STOP", FromAction),
                BuiltinAction::Skip => icu_sym!("UCNV_FROM_U_CALLBACK_SKIP", FromAction),
                BuiltinAction::Substitute => {
                    icu_sym!("UCNV_FROM_U_CALLBACK_SUBSTITUTE", FromAction)
                }
                BuiltinAction::Escape => icu_sym!("UCNV_FROM_U_CALLBACK_ESCAPE", FromAction),
            }
            .ok_or(U_UNSUPPORTED_ERROR)?;
            apply(context, local, input, length, point, reason, err);
            Ok(())
        },
    )
}

pub unsafe extern "win64" fn UCNV_TO_U_CALLBACK_STOP(
    context: *const c_void,
    args: *mut UConverterToUnicodeArgs,
    code: *const c_char,
    length: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_to(
        BuiltinAction::Stop,
        context,
        args,
        code,
        length,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn UCNV_TO_U_CALLBACK_SKIP(
    context: *const c_void,
    args: *mut UConverterToUnicodeArgs,
    code: *const c_char,
    length: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_to(
        BuiltinAction::Skip,
        context,
        args,
        code,
        length,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn UCNV_TO_U_CALLBACK_SUBSTITUTE(
    context: *const c_void,
    args: *mut UConverterToUnicodeArgs,
    code: *const c_char,
    length: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_to(
        BuiltinAction::Substitute,
        context,
        args,
        code,
        length,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn UCNV_TO_U_CALLBACK_ESCAPE(
    context: *const c_void,
    args: *mut UConverterToUnicodeArgs,
    code: *const c_char,
    length: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_to(
        BuiltinAction::Escape,
        context,
        args,
        code,
        length,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn UCNV_FROM_U_CALLBACK_STOP(
    context: *const c_void,
    args: *mut UConverterFromUnicodeArgs,
    code: *const u16,
    length: i32,
    point: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_from(
        BuiltinAction::Stop,
        context,
        args,
        code,
        length,
        point,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn UCNV_FROM_U_CALLBACK_SKIP(
    context: *const c_void,
    args: *mut UConverterFromUnicodeArgs,
    code: *const u16,
    length: i32,
    point: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_from(
        BuiltinAction::Skip,
        context,
        args,
        code,
        length,
        point,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn UCNV_FROM_U_CALLBACK_SUBSTITUTE(
    context: *const c_void,
    args: *mut UConverterFromUnicodeArgs,
    code: *const u16,
    length: i32,
    point: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_from(
        BuiltinAction::Substitute,
        context,
        args,
        code,
        length,
        point,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn UCNV_FROM_U_CALLBACK_ESCAPE(
    context: *const c_void,
    args: *mut UConverterFromUnicodeArgs,
    code: *const u16,
    length: i32,
    point: i32,
    reason: i32,
    status: *mut i32,
) {
    builtin_from(
        BuiltinAction::Escape,
        context,
        args,
        code,
        length,
        point,
        reason,
        status,
    )
}

pub unsafe extern "win64" fn ucnv_cbToUWriteSub(
    args: *mut UConverterToUnicodeArgs,
    offset: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        callback_frame(args, |frame, _| {
            let write = icu_sym!(
                "ucnv_cbToUWriteSub",
                unsafe extern "C" fn(*mut UConverterToUnicodeArgs, i32, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            write(frame, offset, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucnv_cbFromUWriteSub(
    args: *mut UConverterFromUnicodeArgs,
    offset: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        callback_frame(args, |frame, _| {
            let write = icu_sym!(
                "ucnv_cbFromUWriteSub",
                unsafe extern "C" fn(*mut UConverterFromUnicodeArgs, i32, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            write(frame, offset, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucnv_cbToUWriteUChars(
    args: *mut UConverterToUnicodeArgs,
    source: *const u16,
    length: i32,
    offset: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        callback_frame(args, |frame, cap| {
            let write = icu_sym!(
                "ucnv_cbToUWriteUChars",
                unsafe extern "C" fn(*mut UConverterToUnicodeArgs, *const u16, i32, i32, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            require(length >= 0)?;
            if length as usize > cap + CALLBACK_OVERFLOW {
                return Err(U_INDEX_OUTOFBOUNDS_ERROR);
            }
            buffer(source.cast_mut(), length as usize, false, |src| {
                write(frame, src, length, offset, err)
            })
        })
    })
}

pub unsafe extern "win64" fn ucnv_cbFromUWriteBytes(
    args: *mut UConverterFromUnicodeArgs,
    source: *const c_char,
    length: i32,
    offset: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        callback_frame(args, |frame, cap| {
            let write = icu_sym!(
                "ucnv_cbFromUWriteBytes",
                unsafe extern "C" fn(
                    *mut UConverterFromUnicodeArgs,
                    *const c_char,
                    i32,
                    i32,
                    *mut i32,
                )
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            require(length >= 0 && text_span(source, length as usize, false))?;
            if length as usize > cap + CALLBACK_OVERFLOW {
                return Err(U_INDEX_OUTOFBOUNDS_ERROR);
            }
            write(frame, source, length, offset, err);
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ucnv_cbFromUWriteUChars(
    args: *mut UConverterFromUnicodeArgs,
    source: *mut *const u16,
    source_limit: *const u16,
    offset: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        callback_frame(args, |frame, _| {
            let write = icu_sym!(
                "ucnv_cbFromUWriteUChars",
                unsafe extern "C" fn(
                    *mut UConverterFromUnicodeArgs,
                    *mut *const u16,
                    *const u16,
                    i32,
                    *mut i32,
                )
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            let original = inout(source)?;
            let n = units(original, source_limit)?;
            buffer(original.cast_mut(), n, false, |src| {
                let mut local = src.cast_const();
                write(frame, &mut local, src.wrapping_add(n), offset, err);
                let used = advanced(src, local, n)?;
                require(text_span(source, 1, true))?;
                source.write_unaligned(original.wrapping_add(used));
                Ok::<_, i32>(())
            })?
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[repr(align(8))]
    struct Odd<const N: usize>([u8; N]);

    impl<const N: usize> Odd<N> {
        fn ptr<T>(&mut self) -> *mut T {
            assert!(N > std::mem::size_of::<T>());
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }
    }

    unsafe fn wide(p: *const u16, n: i32) -> String {
        String::from_utf16(&checked_wide_input(p, n).unwrap()).unwrap()
    }

    #[test]
    fn case_maps_distinguish_guest_default_locale_and_explicit_root() {
        unsafe {
            let saved = locale::optional_locale(null()).unwrap();
            locale::set_default_locale(c"tr".as_ptr()).unwrap();
            let mut err = 0;
            let default = ucasemap_open(null(), 0, &mut err);
            let root = ucasemap_open(c"".as_ptr(), 0, &mut err);
            let mut value = [0i8; 8];
            let mut unchanged = [0i8; 8];
            ucasemap_utf8ToUpper(default, value.as_mut_ptr(), 8, c"i".as_ptr(), 1, &mut err);
            ucasemap_utf8ToUpper(root, unchanged.as_mut_ptr(), 8, c"i".as_ptr(), 1, &mut err);
            ucasemap_setLocale(root, null(), &mut err);
            locale::set_default_locale(saved).unwrap();
            assert!(!u_failure(err) && !default.is_null() && !root.is_null());
            assert_eq!(CStr::from_ptr(value.as_ptr()), c"İ");
            assert_eq!(CStr::from_ptr(unchanged.as_ptr()), c"I");
            assert_eq!(CStr::from_ptr(ucasemap_getLocale(root)), c"tr");
            ucasemap_close(default);
            ucasemap_close(root);
        }
    }

    #[test]
    fn case_mapping_respects_locale_preflight_overlap_and_iterator_adoption() {
        unsafe {
            let mut err = 0;
            let map = ucasemap_open(c"tr".as_ptr(), 0, &mut err);
            assert!(!map.is_null() && !u_failure(err));
            assert_eq!(CStr::from_ptr(ucasemap_getLocale(map)), c"tr");
            assert!(ucasemap_getBreakIterator(map).is_null());
            let mut bytes = [0i8; 24];
            let dest = bytes.as_mut_ptr();
            assert_eq!(
                ucasemap_utf8ToUpper(map, null_mut(), 0, c"i".as_ptr(), -1, &mut err),
                2
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            assert_eq!(
                ucasemap_utf8ToUpper(map, dest, 24, c"i".as_ptr(), -1, &mut err),
                2
            );
            assert_eq!(CStr::from_ptr(dest), c"İ");
            assert_eq!(
                ucasemap_utf8ToLower(map, dest, 24, c"I".as_ptr(), 1, &mut err),
                2
            );
            assert_eq!(CStr::from_ptr(dest), c"ı");
            ucasemap_setOptions(map, 1, &mut err);
            assert_eq!(ucasemap_getOptions(map), 1);
            ucasemap_utf8FoldCase(map, dest, 24, c"I".as_ptr(), 1, &mut err);
            assert_eq!(CStr::from_ptr(dest), c"ı");
            ucasemap_setLocale(map, c"en".as_ptr(), &mut err);
            ucasemap_setOptions(map, 0, &mut err);
            ucasemap_utf8ToTitle(map, dest, 24, c"aBc deF".as_ptr(), -1, &mut err);
            assert!(!u_failure(err));
            assert_eq!(CStr::from_ptr(dest), c"Abc Def");
            let borrowed = ucasemap_getBreakIterator(map).cast_mut();
            assert!(!borrowed.is_null());
            ubrk_close(borrowed);
            assert_eq!(ubrk_first(borrowed), 0);
            assert_eq!(ubrk_next(borrowed), 3);
            let owned = ubrk_open(3, c"en".as_ptr(), null(), 0, &mut err);
            ucasemap_setBreakIterator(map, owned, &mut err);
            assert_eq!(ucasemap_getBreakIterator(map), owned);
            assert_eq!(ubrk_first(borrowed), UBRK_DONE);
            let mut src_buf = Odd([0u8; 24]);
            let src = src_buf.ptr::<u16>();
            for (i, u) in "aBc deF".encode_utf16().enumerate() {
                src.add(i).write_unaligned(u);
            }
            let mut out_buf = Odd([0xfeu8; 24]);
            let out = out_buf.ptr::<u16>();
            assert_eq!(ucasemap_toTitle(map, out, 10, src, -1, &mut err), 7);
            assert_eq!(wide(out, 7), "Abc def");
            assert_eq!(out.add(7).read_unaligned(), 0);
            assert_eq!(out.add(8).read_unaligned(), 0xfefe);
            assert_eq!(ucasemap_toTitle(map, src, 10, src, 7, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(ucasemap_toTitle(map, out, 10, null(), 0, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            ucasemap_setBreakIterator(map, owned, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ucasemap_close(map);
            assert_eq!(ubrk_first(owned), UBRK_DONE);
            assert!(ucasemap_getLocale(map).is_null());
            ucasemap_close(map);
        }
    }

    #[test]
    fn title_iterators_keep_the_input_and_native_index_units_after_return() {
        // An iterator retaining the host titlecasing function's temporary
        // UnicodeString can appear correct until the stack frame is reused.
        #[inline(never)]
        fn reuse_stack() {
            std::hint::black_box([0u8; 4096]);
        }

        unsafe {
            for adopt in [false, true] {
                let mut err = 0;
                let map = ucasemap_open(c"en".as_ptr(), 0, &mut err);
                if adopt {
                    let iter = ubrk_open(1, c"en".as_ptr(), null(), 0, &mut err);
                    ucasemap_setBreakIterator(map, iter, &mut err);
                }
                assert!(!u_failure(err));
                let mut copies = Vec::new();
                for cap in [0, 4, 16] {
                    for utf8 in [true, false] {
                        err = 0;
                        let mut output = Odd([0xcdu8; 34]);
                        let units = if utf8 {
                            ucasemap_utf8ToTitle(
                                map,
                                output.ptr(),
                                cap,
                                c"aBc déF".as_ptr(),
                                -1,
                                &mut err,
                            )
                        } else {
                            let text: Vec<_> = "aBc déF".encode_utf16().collect();
                            ucasemap_toTitle(map, output.ptr(), cap, text.as_ptr(), 7, &mut err)
                        };
                        reuse_stack();
                        let end = if utf8 { 8 } else { 7 };
                        assert_eq!(units, end);
                        if cap < end {
                            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
                        } else {
                            assert!(!u_failure(err));
                        }
                        let iter = ucasemap_getBreakIterator(map).cast_mut();
                        assert!(!iter.is_null());
                        assert_eq!(ubrk_current(iter), end);
                        assert_eq!(ubrk_first(iter), 0);
                        assert_eq!(ubrk_next(iter), 3);
                        assert_eq!(ubrk_last(iter), end);
                        err = 0;
                        let clone = ubrk_clone(iter, &mut err);
                        assert!(!clone.is_null() && !u_failure(err));
                        copies.push((clone, end));
                    }
                }
                ucasemap_close(map);
                for (clone, end) in copies {
                    reuse_stack();
                    assert_eq!(ubrk_first(clone), 0);
                    assert_eq!(ubrk_next(clone), 3);
                    assert_eq!(ubrk_last(clone), end);
                    ubrk_close(clone);
                }
            }
        }
    }

    #[test]
    fn detector_pins_input_and_expires_borrowed_match_handles() {
        unsafe {
            let mut err = 0;
            let detector = ucsdet_open(&mut err);
            assert!(!detector.is_null());
            assert!(ucsdet_detect(detector, &mut err).is_null());
            assert_eq!(err, U_MISSING_RESOURCE_ERROR);
            err = 0;
            let names = ucsdet_getAllDetectableCharsets(detector, &mut err);
            assert!(uenum_count(names, &mut err) > 1);
            uenum_close(names);
            let old = ucsdet_isInputFilterEnabled(detector);
            assert_eq!(ucsdet_enableInputFilter(detector, 1), old);
            assert_eq!(ucsdet_isInputFilterEnabled(detector), 1);
            assert_eq!(ucsdet_enableInputFilter(detector, 0), 1);
            ucsdet_setDeclaredEncoding(detector, b"UTF-8".as_ptr().cast(), 5, &mut err);
            let expected = "Résumé 東京 κόσμε";
            let mut input = expected.as_bytes().to_vec();
            ucsdet_setText(
                detector,
                input.as_ptr().cast(),
                input.len() as i32,
                &mut err,
            );
            input.fill(b'?');
            let best = ucsdet_detect(detector, &mut err);
            assert!(!best.is_null() && !u_failure(err));
            let mut count_storage = Odd([0u8; 6]);
            let count = count_storage.ptr::<i32>();
            let all = ucsdet_detectAll(detector, count, &mut err);
            assert!(!all.is_null() && count.read_unaligned() > 0);
            assert_eq!(all.read_unaligned(), best);
            assert_eq!(CStr::from_ptr(ucsdet_getName(best, &mut err)), c"UTF-8");
            assert!((50..=100).contains(&ucsdet_getConfidence(best, &mut err)));
            let language = ucsdet_getLanguage(best, &mut err);
            assert!(!language.is_null() && CStr::from_ptr(language).is_empty());
            let mut output = Odd([0u8; 130]);
            let p = output.ptr::<u16>();
            let n = ucsdet_getUChars(best, p, 64, &mut err);
            assert_eq!(wide(p, n), expected);
            assert!(!u_failure(err));
            ucsdet_setDeclaredEncoding(detector, null(), 0, &mut err);
            assert_eq!(CStr::from_ptr(ucsdet_getName(best, &mut err)), c"UTF-8");
            ucsdet_setText(detector, null(), -1, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(ucsdet_detect(detector, &mut err), best);
            ucsdet_setText(detector, null(), 0, &mut err);
            assert_eq!(err, 0);
            assert!(ucsdet_detect(detector, &mut err).is_null());
            assert_eq!(err, U_MISSING_RESOURCE_ERROR);
            err = 0;
            ucsdet_setText(detector, c"other input".as_ptr(), -1, &mut err);
            assert!(ucsdet_getName(best, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            let other = ucsdet_detect(detector, &mut err);
            assert!(!other.is_null() && other != best);
            ucsdet_close(detector);
            ucsdet_close(detector);
            assert_eq!(ucsdet_getConfidence(other, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn selector_copies_names_and_serialized_data_and_validates_trie_ranges() {
        unsafe {
            let mut err = 0;
            let mut names = Odd([0u8; 18]);
            let list = names.ptr::<*const c_char>();
            list.write_unaligned(c"US-ASCII".as_ptr());
            list.add(1).write_unaligned(c"UTF-8".as_ptr());
            let selector = ucnvsel_open(list, 2, null(), 0, &mut err);
            assert!(!selector.is_null() && !u_failure(err));
            let en = ucnvsel_selectForUTF8(selector, c"©".as_ptr(), -1, &mut err);
            assert_eq!(uenum_count(en, &mut err), 1);
            assert_eq!(
                CStr::from_ptr(uenum_next(en, null_mut(), &mut err)),
                c"UTF-8"
            );
            uenum_close(en);
            let n = ucnvsel_serialize(selector, null_mut(), 0, &mut err);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert!(n > 128);
            err = 0;
            let mut bytes = vec![0xfeu8; n as usize + 2];
            let blob = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(ucnvsel_serialize(selector, blob, n, &mut err), n);
            assert_eq!((bytes[0], bytes[n as usize + 1]), (0xfe, 0xfe));
            ucnvsel_close(selector);
            let copy = ucnvsel_openFromSerialized(blob, n, &mut err);
            assert!(!copy.is_null(), "deserialize status {err}");
            assert!(ucnvsel_openFromSerialized(blob, n - 1, &mut err).is_null());
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            // First BMP trie block cannot point outside its data section.
            bytes[113..115].fill(0xff);
            assert!(ucnvsel_openFromSerialized(blob, n, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            err = 0;
            bytes.fill(0);
            let mut text = Odd([0u8; 6]);
            let p = text.ptr::<u16>();
            p.write_unaligned(0x00a9);
            let en = ucnvsel_selectForString(copy, p, -1, &mut err);
            assert_eq!(uenum_count(en, &mut err), 1);
            assert_eq!(
                CStr::from_ptr(uenum_next(en, null_mut(), &mut err)),
                c"UTF-8"
            );
            ucnvsel_close(copy);
            uenum_close(en);
            let excluded = uset_open(0x00a9, 0x00a9);
            let selector = ucnvsel_open(list, 2, excluded, 0, &mut err);
            uset_close(excluded);
            let en = ucnvsel_selectForString(selector, p, 1, &mut err);
            assert_eq!(uenum_count(en, &mut err), 2);
            uenum_close(en);
            ucnvsel_close(selector);
            assert!(!u_failure(err));
            assert!(ucnvsel_open(null(), 1, null(), 0, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn selector_full_catalog_round_trips_opposite_endian_and_checks_supplementary_paths() {
        unsafe {
            let mut err = 0;
            let all = ucnvsel_open(null(), 0, null(), 0, &mut err);
            assert!(!all.is_null() && !u_failure(err));
            let n = ucnvsel_serialize(all, null_mut(), 0, &mut err);
            assert!(n > 0 && err == U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            let mut data = vec![0xddu8; n as usize + 512];
            let p = data.as_mut_ptr().cast();
            assert_eq!(ucnvsel_serialize(all, p, n, &mut err), n);
            ucnvsel_close(all);

            let header = u16::from_le_bytes(data[..2].try_into().unwrap()) as usize;
            let index = |i: usize| {
                u32::from_le_bytes(data[header + 4 * i..header + 4 * i + 4].try_into().unwrap())
                    as usize
            };
            let (trie, vectors, count, names) = (index(0), index(1), index(2), index(3));
            assert_eq!(count, ucnv_countAvailable() as usize);
            let trie_start = header + 64;
            let strings = trie_start + trie + 4 * vectors;
            assert_eq!(strings + names, n as usize);

            // The full ICU catalog requires supplementary trie blocks.
            let first = trie_start + 16 + 2 * 2112;
            let original = [data[first], data[first + 1]];
            data[first..first + 2].fill(0xff);
            assert!(ucnvsel_openFromSerialized(p, n, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            data[first..first + 2].copy_from_slice(&original);
            err = 0;
            let mut unterminated = data.clone();
            unterminated[strings..n as usize].fill(b'?');
            assert!(
                ucnvsel_openFromSerialized(unterminated.as_ptr().cast(), n, &mut err).is_null()
            );
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            err = 0;

            data[0..2].reverse();
            data[4..6].reverse();
            data[6..8].reverse();
            data[8] = 1;
            for field in data[header..trie_start + 4].chunks_exact_mut(4) {
                field.reverse();
            }
            for field in data[trie_start + 4..trie_start + trie].chunks_exact_mut(2) {
                field.reverse();
            }
            for field in data[trie_start + trie..strings].chunks_exact_mut(4) {
                field.reverse();
            }
            let copy = ucnvsel_openFromSerialized(p, data.len() as i32, &mut err);
            assert!(!copy.is_null() && !u_failure(err));
            data.fill(0);
            let en = ucnvsel_selectForUTF8(copy, c"A𐍈€".as_ptr(), -1, &mut err);
            ucnvsel_close(copy);
            let count = uenum_count(en, &mut err);
            assert!(count > 0 && count < ucnv_countAvailable());
            let mut found = false;
            for _ in 0..count {
                let item = uenum_next(en, null_mut(), &mut err);
                assert!(!item.is_null());
                found |= CStr::from_ptr(item) == c"UTF-8";
            }
            assert!(found && !u_failure(err));
            uenum_close(en);
        }
    }

    unsafe fn open_trans(id: &str, rules: Option<&str>, err: &mut i32) -> *mut c_void {
        let id: Vec<u16> = id.encode_utf16().collect();
        let rules = rules.map(|s| s.encode_utf16().collect::<Vec<_>>());
        let (p, n) = rules
            .as_ref()
            .map_or((null(), 0), |r| (r.as_ptr(), r.len() as i32));
        utrans_openU(id.as_ptr(), id.len() as i32, 0, p, n, null_mut(), err)
    }

    #[test]
    fn transliteration_pins_rule_ids_tracks_adoption_and_updates_limits() {
        unsafe {
            let mut err = 0;
            let before = utrans_countAvailableIDs();
            let custom = open_trans("Any-GuestTest", Some("a > xy; b > m;"), &mut err);
            assert!(!custom.is_null() && !u_failure(err), "{err}");
            let mut len_storage = Odd([0u8; 6]);
            let len = len_storage.ptr::<i32>();
            let id = utrans_getUnicodeID(custom, len);
            assert_eq!(wide(id, len.read_unaligned()), "Any-GuestTest");
            let src = utrans_getSourceSet(custom, 0, null_mut(), &mut err);
            assert_eq!(uset_contains(src, 97), 1);
            assert_eq!(uset_contains(src, 98), 1);
            uset_close(src);

            utrans_register(custom, &mut err);
            assert!(!u_failure(err));
            assert!(utrans_getUnicodeID(custom, null_mut()).is_null());
            u_cleanup();
            assert_eq!(utrans_countAvailableIDs(), before + 1);
            let names = utrans_openIDs(&mut err);
            assert_eq!(uenum_count(names, &mut err), before + 1);
            uenum_close(names);
            let trans = open_trans("Any-GuestTest", None, &mut err);
            assert!(!trans.is_null() && !u_failure(err));
            let id: Vec<u16> = "Any-GuestTest".encode_utf16().collect();
            utrans_unregisterID(id.as_ptr(), id.len() as i32);
            assert_eq!(utrans_countAvailableIDs(), before);
            assert!(open_trans("Any-GuestTest", None, &mut err).is_null());
            assert_eq!(err, 0x10021);
            err = 0;
            let mut text_storage = Odd([0u8; 66]);
            let text = text_storage.ptr::<u16>();
            let n = utrans_toRules(trans, 0, text, 32, &mut err);
            assert!(wide(text, n).contains("xy"));
            let clone = utrans_clone(trans, &mut err);
            utrans_close(trans);
            for (i, unit) in "ab".encode_utf16().enumerate() {
                text.add(i).write_unaligned(unit);
            }
            len.write_unaligned(2);
            let mut limit = 2;
            utrans_transUChars(clone, text, len, 32, 0, &mut limit, &mut err);
            assert_eq!(err, 0);
            assert_eq!((limit, len.read_unaligned()), (3, 3));
            assert_eq!(wide(text, 3), "xym");
            let filter: Vec<u16> = "[a]".encode_utf16().collect();
            utrans_setFilter(clone, filter.as_ptr(), 3, &mut err);
            text.write_unaligned(97);
            text.add(1).write_unaligned(98);
            len.write_unaligned(2);
            let mut pos_storage = Odd([0u8; 18]);
            let pos = pos_storage.ptr::<UTransPosition>();
            pos.write_unaligned(UTransPosition {
                context_start: 0,
                context_limit: 2,
                start: 0,
                limit: 2,
            });
            utrans_transIncrementalUChars(clone, text, len, 32, pos, &mut err);
            assert_eq!(err, 0);
            assert_eq!(wide(text, len.read_unaligned()), "xyb");
            assert_eq!(pos.read_unaligned().limit, 3);
            len.write_unaligned(33);
            utrans_transUChars(clone, text, len, 32, 0, &mut limit, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            utrans_close(clone);
            utrans_close(clone);
        }
    }

    struct RestoreRegistrations(Vec<TransRegistration>);

    impl Drop for RestoreRegistrations {
        fn drop(&mut self) {
            transliterators()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .overrides = std::mem::take(&mut self.0);
        }
    }

    fn isolate_registrations() -> RestoreRegistrations {
        RestoreRegistrations(std::mem::take(
            &mut transliterators()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .overrides,
        ))
    }

    #[test]
    fn transliterator_registry_preserves_variants_unicode_and_special_inverses() {
        let _restore = isolate_registrations();
        unsafe {
            let mut err = 0;
            let before = utrans_countAvailableIDs();
            let direct = open_trans("GuestCase", Some("a > g;"), &mut err);
            let variant = open_trans("Foo-Éxample/Test", Some("a > v;"), &mut err);
            let upper = open_trans("Any-Upper", Some("a > x;"), &mut err);
            utrans_register(direct, &mut err);
            utrans_register(variant, &mut err);
            utrans_register(upper, &mut err);
            assert!(!u_failure(err));
            assert_eq!(utrans_countAvailableIDs(), before + 2);
            let names = utrans_openIDs(&mut err);
            let mut found = false;
            let mut n = 0;
            loop {
                let name = uenum_unext(names, &mut n, &mut err);
                if name.is_null() {
                    break;
                }
                found |= wide(name, n) == "Any-GuestCase";
            }
            uenum_close(names);
            assert!(found && !u_failure(err));
            let alt = open_trans("Foo/Test-éxample", None, &mut err);
            assert!(!alt.is_null() && !u_failure(err));
            let clone = utrans_clone(alt, &mut err);
            utrans_close(alt);
            let name = utrans_getUnicodeID(clone, &mut n);
            assert_eq!(wide(name, n), "Foo-éxample/Test");
            assert_eq!(name.add(n as usize).read_unaligned(), 0);
            utrans_close(clone);

            for (query, display, mapped) in [
                (" \u{200e}Any  -  guestcase ;\t", "Any-guestcase", 'g'),
                ("GuestCase-", "GuestCase", 'g'),
                ("[a [c]]  GuestCase", "[a [c]]  GuestCase", 'g'),
                (r"\p{Lu} Any-GuestCase", r"\p{Lu} Any-GuestCase", 'a'),
                ("[b] GuestCase", "[b] GuestCase", 'a'),
                ("GuestCase", "GuestCase", 'g'),
            ] {
                let filtered = open_trans(query, None, &mut err);
                assert!(!filtered.is_null() && !u_failure(err), "{query} {err}");
                let id = utrans_getUnicodeID(filtered, &mut n);
                assert_eq!(wide(id, n), display);
                let mut text = [97u16, 0];
                let mut limit = 1;
                utrans_transUChars(
                    filtered,
                    text.as_mut_ptr(),
                    null_mut(),
                    2,
                    0,
                    &mut limit,
                    &mut err,
                );
                assert_eq!(text, [mapped as u16, 0], "{query}");
                utrans_close(filtered);
            }

            for (name, direct, reversed) in [
                (
                    "[a] GuestCase ( [A-Z] Lower )",
                    "[a] GuestCase([A-Z] Lower)",
                    "[A-Z] Lower([a] GuestCase)",
                ),
                ("GuestCase()", "GuestCase()", "(GuestCase)"),
                ("GuestCase(Upper)", "GuestCase(Upper)", "Upper(GuestCase)"),
            ] {
                let forward = open_trans(name, None, &mut err);
                let reverse = utrans_openInverse(forward, &mut err);
                let again = utrans_openInverse(reverse, &mut err);
                assert!(!u_failure(err), "{name} {err}");
                for (trans, expected) in [(forward, direct), (reverse, reversed), (again, direct)] {
                    let ptr = utrans_getUnicodeID(trans, &mut n);
                    assert!(!ptr.is_null());
                    assert_eq!(wide(ptr, n), expected, "{name}");
                    utrans_close(trans);
                }
            }
            assert!(open_trans("GuestCase(Invalid Name)", None, &mut err).is_null());
            assert_eq!(err, U_INVALID_ID);
            err = 0;

            let inverse_guest = open_trans("GuestCase-Any", Some("g > a;"), &mut err);
            utrans_register(inverse_guest, &mut err);
            let direct = open_trans("GuestCase", None, &mut err);
            let inverse = utrans_openInverse(direct, &mut err);
            assert!(!inverse.is_null() && !u_failure(err));
            let id = utrans_getUnicodeID(inverse, &mut n);
            assert_eq!(wide(id, n), "GuestCase-Any");
            utrans_close(inverse);
            utrans_close(direct);
            let id: Vec<u16> = "GuestCase-Any".encode_utf16().collect();
            utrans_unregisterID(id.as_ptr(), id.len() as i32);
            let reverse_id: Vec<u16> = "Éxample-Foo/Test".encode_utf16().collect();
            let other = utrans_openU(
                reverse_id.as_ptr(),
                reverse_id.len() as i32,
                1,
                null(),
                0,
                null_mut(),
                &mut err,
            );
            assert!(!other.is_null() && !u_failure(err));
            let id = utrans_getUnicodeID(other, &mut n);
            assert_eq!(wide(id, n), "Foo-Éxample/Test");
            utrans_close(other);

            let lower = open_trans("Any-Lower", None, &mut err);
            let reverse = utrans_openInverse(lower, &mut err);
            let mut text = [97u16, 0];
            let mut limit = 1;
            utrans_transUChars(
                reverse,
                text.as_mut_ptr(),
                null_mut(),
                2,
                0,
                &mut limit,
                &mut err,
            );
            assert_eq!(text, [120, 0]);
            utrans_close(reverse);

            let id: Vec<u16> = "Upper".encode_utf16().collect();
            utrans_unregisterID(id.as_ptr(), id.len() as i32);
            assert_eq!(utrans_countAvailableIDs(), before + 1);
            assert!(utrans_openInverse(lower, &mut err).is_null());
            assert_eq!(err, 0x10021);
            utrans_close(lower);
            let native_count =
                icu_sym!("utrans_countAvailableIDs", unsafe extern "C" fn() -> i32).unwrap();
            assert_eq!(native_count(), before);
        }
    }

    #[test]
    fn nested_transliterators_never_bypass_guest_registrations_or_removals() {
        let _restore = isolate_registrations();
        unsafe {
            let mut err = 0;
            let lower = open_trans("Lower;NFC", None, &mut err);
            assert!(!lower.is_null() && !u_failure(err));
            for id in ["Any-Upper", "Any-GuestOnly"] {
                let custom = open_trans(id, Some("a > x;"), &mut err);
                utrans_register(custom, &mut err);
                assert!(!u_failure(err), "{id}: {err}");
            }

            // The inverse of the installed Lower step now means the
            // guest's Upper. The host's compound parser sees only its own.
            assert!(utrans_openInverse(lower, &mut err).is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            utrans_close(lower);
            err = 0;
            let reverse: Vec<_> = "::Lower;".encode_utf16().collect();
            let id: Vec<_> = "Any-Test".encode_utf16().collect();
            assert!(utrans_openU(
                id.as_ptr(),
                id.len() as i32,
                1,
                reverse.as_ptr(),
                reverse.len() as i32,
                null_mut(),
                &mut err
            )
            .is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            for (id, rules) in [
                ("lower; Upper", None),
                ("NFD; [a;] Any-Upper", None),
                ("GuestOnly;NFC", None),
                ("NFD;Upper(Lower)", None),
                ("Any-Test", Some(":: Upper;")),
                ("Any-Test", Some("a > &GuestOnly(b);")),
                ("Any-Test", Some("a > ∆Any-Upper(b);")),
            ] {
                err = 0;
                assert!(open_trans(id, rules, &mut err).is_null());
                assert_eq!(err, U_UNSUPPORTED_ERROR, "{id} {rules:?}");
            }

            // The inactive inverse, quoted rule text, comments and local
            // filters are not nested references to the guest registration.
            for (id, rules) in [
                ("NFC;Lower", None),
                ("NFC;Lower(Upper)", None),
                ("[a;] Upper", None),
                ("Any-Test", Some("a > '::Upper;&GuestOnly(x)';")),
                ("Any-Test", Some("# ::Upper;\na > b;")),
            ] {
                err = 0;
                let t = open_trans(id, rules, &mut err);
                assert!(!t.is_null() && !u_failure(err), "{id} {rules:?}: {err}");
                utrans_close(t);
            }
            let id: Vec<_> = "Upper".encode_utf16().collect();
            utrans_unregisterID(id.as_ptr(), id.len() as i32);
            assert!(open_trans("Upper;NFC", None, &mut err).is_null());
            assert_eq!(err, U_INVALID_ID);
            err = 0;
            assert!(open_trans("Any-Test", Some("a > &Upper(b);"), &mut err).is_null());
            assert_eq!(err, U_INVALID_FUNCTION);
        }
    }

    #[test]
    fn transliteration_rejects_bad_rules_and_respects_short_output() {
        unsafe {
            let mut err = 0;
            let id = [88u16];
            let rules: Vec<u16> = "a > ; [".encode_utf16().collect();
            let mut parse = Odd([0u8; 74]);
            let parse = parse.ptr::<UParseError>();
            parse.write_unaligned(UParseError {
                offset: -9,
                ..Default::default()
            });
            assert!(utrans_openU(
                id.as_ptr(),
                1,
                0,
                rules.as_ptr(),
                rules.len() as i32,
                parse,
                &mut err
            )
            .is_null());
            assert!(u_failure(err));
            assert_ne!(parse.read_unaligned().offset, -9);
            err = 0;
            let trans = open_trans("Any-Upper", None, &mut err);
            let lower = utrans_openInverse(trans, &mut err);
            assert!(!lower.is_null() && !u_failure(err));
            let mut text = [0x00dfu16, 0xcccc];
            let mut limit = 1;
            let mut length = 1;
            utrans_transUChars(
                trans,
                text.as_mut_ptr(),
                &mut length,
                1,
                0,
                &mut limit,
                &mut err,
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!((limit, length, text[1]), (2, 2, 0xcccc));
            utrans_close(trans);
            utrans_close(lower);
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TestText {
        data: [u16; 64],
        len: i32,
        changes: i32,
        close_on_length: *mut c_void,
    }

    unsafe extern "win64" fn test_len(rep: *mut TestText) -> i32 {
        let mut record = rep.read_unaligned();
        if !record.close_on_length.is_null() {
            utrans_close(record.close_on_length);
            record.close_on_length = null_mut();
            rep.write_unaligned(record);
        }
        record.len
    }

    unsafe extern "win64" fn test_char(rep: *const TestText, i: i32) -> u16 {
        rep.read_unaligned()
            .data
            .get(i as usize)
            .copied()
            .unwrap_or(0xffff)
    }

    unsafe extern "win64" fn test_char32(rep: *const TestText, i: i32) -> i32 {
        test_char(rep, i) as i32
    }

    unsafe extern "win64" fn test_replace(
        rep: *mut TestText,
        start: i32,
        limit: i32,
        text: *const u16,
        n: i32,
    ) {
        let mut record = rep.read_unaligned();
        let mut next = record.data[..record.len as usize].to_vec();
        let replacement = (0..n as usize).map(|i| text.add(i).read_unaligned());
        next.splice(start as usize..limit as usize, replacement);
        record.data[..next.len()].copy_from_slice(&next);
        record.len = next.len() as i32;
        record.changes += 1;
        rep.write_unaligned(record);
    }

    unsafe extern "win64" fn test_extract(
        rep: *const TestText,
        start: i32,
        limit: i32,
        dest: *mut u16,
    ) {
        let record = rep.read_unaligned();
        for (i, v) in record.data[start as usize..limit as usize]
            .iter()
            .enumerate()
        {
            dest.add(i).write_unaligned(*v);
        }
    }

    unsafe extern "win64" fn test_copy(rep: *mut TestText, start: i32, limit: i32, dest: i32) {
        let record = rep.read_unaligned();
        test_replace(
            rep,
            dest,
            dest,
            record.data.as_ptr().add(start as usize),
            limit - start,
        );
    }

    #[test]
    fn replaceable_dispatches_win64_callbacks_and_defers_reentrant_close() {
        unsafe {
            let mut err = 0;
            let trans = open_trans("Any-Upper", None, &mut err);
            let functions = UReplaceableCallbacks {
                length: test_len as *const () as usize,
                char_at: test_char as *const () as usize,
                char32_at: test_char32 as *const () as usize,
                replace: test_replace as *const () as usize,
                extract: test_extract as *const () as usize,
                copy: test_copy as *const () as usize,
            };
            for p in [
                functions.length,
                functions.char_at,
                functions.char32_at,
                functions.replace,
                functions.extract,
                functions.copy,
            ] {
                crate::register_native_va(p as u64, p);
            }
            let mut table = Odd([0u8; 50]);
            let callbacks = table.ptr::<UReplaceableCallbacks>();
            callbacks.write_unaligned(functions);
            let mut value = TestText {
                data: [0; 64],
                len: 4,
                changes: 0,
                close_on_length: trans,
            };
            value.data[..4].copy_from_slice(&[97, 98, 99, 100]);
            let rep = std::ptr::addr_of_mut!(value).cast();
            let mut limit = 4;
            utrans_trans(trans, rep, callbacks, 0, &mut limit, &mut err);
            assert!(!u_failure(err));
            assert_eq!(&value.data[..4], &[65, 66, 67, 68]);
            assert!(value.changes > 0);
            assert!(utrans_getUnicodeID(trans, null_mut()).is_null());
            let lower = open_trans("Any-Lower", None, &mut err);
            let mut pos = UTransPosition {
                context_start: 0,
                context_limit: 4,
                start: 0,
                limit: 4,
            };
            utrans_transIncremental(lower, rep, callbacks, &mut pos, &mut err);
            assert!(!u_failure(err));
            assert_eq!(&value.data[..4], &[97, 98, 99, 100]);
            callbacks.write_unaligned(UReplaceableCallbacks {
                length: 0,
                ..functions
            });
            utrans_trans(lower, rep, callbacks, 0, &mut limit, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            utrans_close(lower);
        }
    }

    fn guest_address(p: *const ()) -> usize {
        let address = p as usize;
        crate::register_native_va(address as u64, address);
        address
    }

    #[test]
    fn builtin_converter_callbacks_preserve_action_identity_and_distinguish_bad_input() {
        unsafe {
            let mut err = 0;
            let cnv = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            let mut address_buf = Odd([0u8; 10]);
            let mut context_buf = Odd([0u8; 10]);
            let address = address_buf.ptr::<usize>();
            let context = context_buf.ptr::<*const c_void>();
            let stop = guest_address(UCNV_TO_U_CALLBACK_STOP as *const ());
            ucnv_setToUCallBack(cnv, stop, null(), address, context, &mut err);
            assert_eq!(err, 0);
            assert_eq!(
                address.read_unaligned(),
                UCNV_TO_U_CALLBACK_SUBSTITUTE as *const () as usize
            );
            assert!(context.read_unaligned().is_null());
            ucnv_getToUCallBack(cnv, address, context);
            assert_eq!(address.read_unaligned(), stop);
            let bad = b"A\xffB".as_ptr().cast::<c_char>();
            let mut text = [0u16; 32];
            let n = ucnv_toUChars(cnv, text.as_mut_ptr(), 32, bad, 3, &mut err);
            assert_eq!((n, err), (1, U_ILLEGAL_CHAR_FOUND));
            err = 0;
            let mut invalid = [0i8; 8];
            let mut size = 8;
            ucnv_getInvalidChars(cnv, invalid.as_mut_ptr(), &mut size, &mut err);
            assert_eq!((size, invalid[0] as u8), (1, 0xff));
            for (handler, expected) in [
                (UCNV_TO_U_CALLBACK_SKIP as *const (), "AB"),
                (UCNV_TO_U_CALLBACK_SUBSTITUTE as *const (), "A�B"),
                (UCNV_TO_U_CALLBACK_ESCAPE as *const (), "A%XFFB"),
            ] {
                ucnv_setToUCallBack(
                    cnv,
                    guest_address(handler),
                    null(),
                    address,
                    context,
                    &mut err,
                );
                let n = ucnv_toUChars(cnv, text.as_mut_ptr(), 32, bad, 3, &mut err);
                assert_eq!(err, 0);
                assert_eq!(wide(text.as_ptr(), n), expected);
            }
            let option = c"C".as_ptr().cast();
            ucnv_setToUCallBack(
                cnv,
                guest_address(UCNV_TO_U_CALLBACK_ESCAPE as *const ()),
                option,
                null_mut(),
                null_mut(),
                &mut err,
            );
            let n = ucnv_toUChars(cnv, text.as_mut_ptr(), 32, bad, 3, &mut err);
            assert_eq!(wide(text.as_ptr(), n), "A\\xFFB");
            ucnv_getToUCallBack(cnv, address, context);
            assert_eq!(context.read_unaligned(), option);
            ucnv_close(cnv);

            let ascii = ucnv_open(c"US-ASCII".as_ptr(), &mut err);
            ucnv_setSubstChars(ascii, c"?".as_ptr(), 1, &mut err);
            let stop = guest_address(UCNV_FROM_U_CALLBACK_STOP as *const ());
            ucnv_setFromUCallBack(ascii, stop, null(), address, context, &mut err);
            assert_eq!(
                address.read_unaligned(),
                UCNV_FROM_U_CALLBACK_SUBSTITUTE as *const () as usize
            );
            ucnv_getFromUCallBack(ascii, address, context);
            assert_eq!(address.read_unaligned(), stop);
            assert!(context.read_unaligned().is_null());
            let src = [65u16, 0x2603, 66];
            let mut bytes = [0i8; 32];
            let n = ucnv_fromUChars(ascii, bytes.as_mut_ptr(), 32, src.as_ptr(), 3, &mut err);
            assert_eq!((n, err), (1, U_INVALID_CHAR_FOUND));
            let mut invalid = Odd([0u8; 10]);
            let p = invalid.ptr::<u16>();
            err = 0;
            size = 4;
            ucnv_getInvalidUChars(ascii, p, &mut size, &mut err);
            assert_eq!((size, p.read_unaligned()), (1, 0x2603));
            for (handler, expected) in [
                (UCNV_FROM_U_CALLBACK_SKIP as *const (), c"AB"),
                (UCNV_FROM_U_CALLBACK_SUBSTITUTE as *const (), c"A?B"),
                (UCNV_FROM_U_CALLBACK_ESCAPE as *const (), c"A%U2603B"),
            ] {
                ucnv_setFromUCallBack(
                    ascii,
                    guest_address(handler),
                    null(),
                    address,
                    context,
                    &mut err,
                );
                ucnv_fromUChars(ascii, bytes.as_mut_ptr(), 32, src.as_ptr(), 3, &mut err);
                assert_eq!(err, 0);
                assert_eq!(CStr::from_ptr(bytes.as_ptr()), expected);
            }
            ucnv_setFromUCallBack(ascii, 0, null(), null_mut(), null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ucnv_close(ascii);
        }
    }

    #[test]
    fn escape_callbacks_account_for_actual_xml_and_default_output_lengths() {
        unsafe {
            let mut err = 0;
            let cnv = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            assert!(!cnv.is_null());
            let mut units = [0u16; 40];
            let mut frame = UConverterToUnicodeArgs {
                size: 56,
                flush: 1,
                converter: cnv,
                source: null(),
                source_limit: null(),
                target: units.as_mut_ptr(),
                target_limit: units.as_ptr(),
                offsets: null_mut(),
            };
            for (option, input, expected) in [
                (null(), 0xffu8, "%XFF"),
                (c"C".as_ptr().cast(), 0xff, "\\xFF"),
                (c"D".as_ptr().cast(), 1, "&#1;"),
            ] {
                let bytes = [input; 8];
                err = U_ILLEGAL_CHAR_FOUND;
                UCNV_TO_U_CALLBACK_ESCAPE(
                    option,
                    &mut frame,
                    bytes.as_ptr().cast(),
                    8,
                    1,
                    &mut err,
                );
                assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
                assert_eq!(frame.target, units.as_mut_ptr());
                err = 0;
                let mut out = units.as_mut_ptr();
                let mut source = c"".as_ptr();
                let end = source;
                ucnv_toUnicode(
                    cnv,
                    &mut out,
                    units.as_ptr().add(units.len()),
                    &mut source,
                    end,
                    null_mut(),
                    1,
                    &mut err,
                );
                assert_eq!(err, 0);
                assert_eq!(out, units.as_mut_ptr().add(32));
                assert_eq!(wide(units.as_ptr(), 32), expected.repeat(8));
            }
            let bytes = [0xffu8; 8];
            err = U_ILLEGAL_CHAR_FOUND;
            UCNV_TO_U_CALLBACK_ESCAPE(
                c"X".as_ptr().cast(),
                &mut frame,
                bytes.as_ptr().cast(),
                8,
                1,
                &mut err,
            );
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            ucnv_close(cnv);
        }
    }

    #[test]
    fn converter_writers_update_odd_frames_offsets_and_overflow_buffers() {
        unsafe {
            let mut err = 0;
            let utf = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            let mut frame_buf = Odd([0xfeu8; 58]);
            let mut target_buf = Odd([0xfeu8; 14]);
            let mut offsets_buf = Odd([0xfeu8; 26]);
            let frame = frame_buf.ptr::<UConverterToUnicodeArgs>();
            let dest = target_buf.ptr::<u16>();
            let offsets = offsets_buf.ptr::<i32>();
            frame.write_unaligned(ConverterArgs {
                size: 56,
                flush: 1,
                converter: utf,
                source: null(),
                source_limit: null(),
                target: dest,
                target_limit: dest.add(2),
                offsets,
            });
            ucnv_cbToUWriteSub(frame, 7, &mut err);
            let chars = [65u16, 66];
            ucnv_cbToUWriteUChars(frame, chars.as_ptr(), 2, 9, &mut err);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(frame.read_unaligned().target, dest.add(2));
            assert_eq!(frame.read_unaligned().offsets, offsets.add(2));
            assert_eq!(
                (offsets.read_unaligned(), offsets.add(1).read_unaligned()),
                (7, 9)
            );
            assert_eq!(wide(dest, 2), "�A");
            let mut write = dest.add(2);
            let mut src = c"".as_ptr();
            let end = src;
            err = 0;
            ucnv_toUnicode(
                utf,
                &mut write,
                dest.add(6),
                &mut src,
                end,
                null_mut(),
                1,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!(wide(dest, 3), "�AB");
            let excessive = [82u16; 33];
            ucnv_cbToUWriteUChars(frame, excessive.as_ptr(), 33, 0, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            let frame = frame_buf.ptr::<UConverterFromUnicodeArgs>();
            let mut bytes = [0i8; 6];
            frame.write_unaligned(ConverterArgs {
                size: 56,
                flush: 1,
                converter: utf,
                source: null(),
                source_limit: null(),
                target: bytes.as_mut_ptr(),
                target_limit: bytes.as_ptr().add(6),
                offsets,
            });
            ucnv_setSubstChars(utf, c"?".as_ptr(), 1, &mut err);
            ucnv_cbFromUWriteSub(frame, 3, &mut err);
            ucnv_cbFromUWriteBytes(frame, c"!".as_ptr(), 1, 4, &mut err);
            let mut char_slot = Odd([0u8; 10]);
            let cursor = char_slot.ptr::<*const u16>();
            cursor.write_unaligned(dest.add(1));
            ucnv_cbFromUWriteUChars(frame, cursor, dest.add(3), 5, &mut err);
            assert_eq!(err, 0);
            assert_eq!(CStr::from_ptr(bytes.as_ptr()), c"?!AB");
            assert_eq!(cursor.read_unaligned(), dest.add(3));
            assert_eq!(offsets.add(3).read_unaligned(), 5);
            assert_eq!(frame.read_unaligned().target, bytes.as_mut_ptr().add(4));
            assert_eq!((frame_buf.0[0], frame_buf.0[57]), (0xfe, 0xfe));
            ucnv_close(utf);
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CloneState {
        replacement: u16,
        clones: u16,
        closes: u16,
        errors: u16,
        clone_context: *mut CloneState,
    }

    unsafe extern "win64" fn test_action(
        context: *mut CloneState,
        args: *mut UConverterToUnicodeArgs,
        _code: *const c_char,
        _length: i32,
        reason: i32,
        status: *mut i32,
    ) {
        let mut state = context.read_unaligned();
        match reason {
            UCNV_CLONE => {
                state.clones += 1;
                if !state.clone_context.is_null() {
                    ucnv_setToUCallBack(
                        args.read_unaligned().converter,
                        test_action as *const () as usize,
                        state.clone_context.cast(),
                        null_mut(),
                        null_mut(),
                        status,
                    );
                    if u_failure(status.read_unaligned()) {
                        state.errors += 1;
                    }
                }
            }
            UCNV_CLOSE => state.closes += 1,
            0..=2 => {
                state.errors += 1;
                status.write_unaligned(U_ZERO_ERROR);
                ucnv_cbToUWriteUChars(args, &state.replacement, 1, 0, status);
            }
            _ => {}
        }
        context.write_unaligned(state);
    }

    #[test]
    fn custom_callback_can_rebind_clone_and_use_writer_without_deadlocking() {
        unsafe {
            let mut err = 0;
            let cnv = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            let action = guest_address(test_action as *const ());
            ucnv_setToUCallBack(cnv, 0, null(), null_mut(), null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            if !crate::has_guest_dispatcher() {
                let stack_address = std::ptr::addr_of!(err) as usize;
                ucnv_setToUCallBack(cnv, stack_address, null(), null_mut(), null_mut(), &mut err);
                assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
                err = 0;
            }
            let mut state = CloneState {
                replacement: 88,
                clones: 0,
                closes: 0,
                errors: 0,
                clone_context: null_mut(),
            };
            let mut child = CloneState {
                replacement: 89,
                ..state
            };
            state.clone_context = &mut child;
            let ctx = std::ptr::addr_of_mut!(state).cast();
            ucnv_setToUCallBack(cnv, action, ctx, null_mut(), null_mut(), &mut err);
            let clone = ucnv_clone(cnv, &mut err);
            assert_eq!(err, 0);
            assert_eq!((state.clones, state.errors), (1, 0));
            let (mut guest, mut context) = (0, null());
            ucnv_getToUCallBack(clone, &mut guest, &mut context);
            assert_eq!(guest, action);
            assert_eq!(context, std::ptr::addr_of!(child).cast());
            let mut text = [0u16; 4];
            let bad = [0xffu8, 65];
            let n = ucnv_toUChars(cnv, text.as_mut_ptr(), 4, bad.as_ptr().cast(), 2, &mut err);
            assert_eq!(wide(text.as_ptr(), n), "XA");
            ucnv_close(cnv);
            assert_eq!((state.errors, state.closes), (1, 1));
            let n = ucnv_toUChars(
                clone,
                text.as_mut_ptr(),
                4,
                bad.as_ptr().cast(),
                2,
                &mut err,
            );
            assert_eq!(wide(text.as_ptr(), n), "YA");
            ucnv_close(clone);
            assert_eq!((child.errors, child.closes), (1, 1));
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CallbackTrace {
        events: u32,
        queries: u32,
        blocked: u32,
        closed: u32,
        corrupt_cursor: bool,
    }

    unsafe extern "win64" fn inspect_action(
        context: *mut CallbackTrace,
        args: *mut UConverterToUnicodeArgs,
        _code: *const c_char,
        _length: i32,
        reason: i32,
        status: *mut i32,
    ) {
        let mut trace = context.read_unaligned();
        trace.events += 1;
        let mut frame = args.read_unaligned();
        let mut err = 0;
        let cnv = frame.converter;
        let id = ucnv_getName(cnv, &mut err);
        if frame.size == 56
            && !id.is_null()
            && CStr::from_ptr(id) == c"UTF-8"
            && ucnv_getCCSID(cnv, &mut err) == 1208
            && ucnv_getType(cnv) == 4
            && ucnv_getMinCharSize(cnv) == 1
            && ucnv_getMaxCharSize(cnv) == 3
            && !u_failure(err)
        {
            trace.queries += 1;
        }
        // A read-only query is valid during a notification. Recursing into
        // another conversion of this mutable converter is not.
        err = 0;
        let mut blocked = [0u16; 4];
        ucnv_toUChars(cnv, blocked.as_mut_ptr(), 4, c"Z".as_ptr(), 1, &mut err);
        if err == U_ILLEGAL_ARGUMENT_ERROR && blocked[0] == 0 {
            trace.blocked += 1;
        }
        match reason {
            UCNV_CLOSE => trace.closed += 1,
            0..=2 => {
                status.write_unaligned(U_ZERO_ERROR);
                if trace.corrupt_cursor {
                    frame.target = frame.target_limit.wrapping_add(1).cast_mut();
                    args.write_unaligned(frame);
                } else {
                    // Closing here must defer native destruction until ICU
                    // returns from this conversion, including the writer.
                    ucnv_close(cnv);
                    ucnv_cbToUWriteUChars(args, [88u16].as_ptr(), 1, 0, status);
                }
            }
            _ => {}
        }
        context.write_unaligned(trace);
    }

    #[test]
    fn converter_callback_can_query_metadata_but_cannot_expand_host_bounds() {
        unsafe {
            let mut err = 0;
            let cnv = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            let mut trace = CallbackTrace {
                corrupt_cursor: true,
                ..Default::default()
            };
            let callback = guest_address(inspect_action as *const ());
            ucnv_setToUCallBack(
                cnv,
                callback,
                std::ptr::addr_of_mut!(trace).cast(),
                null_mut(),
                null_mut(),
                &mut err,
            );
            let clone = ucnv_clone(cnv, &mut err);
            assert!(!clone.is_null() && !u_failure(err));
            ucnv_close(clone);
            let input = [0xffu8, 65];
            let mut src = input.as_ptr().cast::<c_char>();
            let end = src.add(input.len());
            let mut output = Odd([0xcdu8; 10]);
            let mut dest = output.ptr::<u16>();
            let limit = dest.add(4);
            ucnv_toUnicode(
                cnv,
                &mut dest,
                limit,
                &mut src,
                end,
                null_mut(),
                1,
                &mut err,
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(dest, output.ptr::<u16>());
            assert_eq!(output.0, [0xcd; 10]);
            err = 0;
            ucnv_resetToUnicode(cnv);
            trace.corrupt_cursor = false;
            src = input.as_ptr().cast();
            ucnv_toUnicode(
                cnv,
                &mut dest,
                limit,
                &mut src,
                end,
                null_mut(),
                1,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!(wide(output.ptr::<u16>(), 2), "XA");
            assert_eq!((output.0[0], output.0[5], output.0[9]), (0xcd, 0xcd, 0xcd));
            assert_eq!(trace.closed, 2);
            assert!(trace.events >= 6);
            assert_eq!(trace.queries, trace.events);
            assert_eq!(trace.blocked, trace.events);
            assert!(ucnv_getName(cnv, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct StreamCheck {
        bytes: *mut c_char,
        wide: *mut u16,
        offsets: *mut i32,
        callbacks: usize,
        observed: usize,
    }

    unsafe extern "win64" fn inspect_to_stream(
        context: *mut StreamCheck,
        args: *mut UConverterToUnicodeArgs,
        _code: *const c_char,
        _length: i32,
        reason: i32,
        status: *mut i32,
    ) {
        if reason > 2 {
            return;
        }
        let mut check = context.read_unaligned();
        let mut frame = args.read_unaligned();
        let i = 2 * check.callbacks + 1;
        if frame.source == check.bytes.add(i + 1)
            && frame.source_limit == check.bytes.add(5)
            && frame.target == check.wide.add(i)
            && frame.target_limit == check.wide.add(8)
            && frame.offsets == check.offsets.add(i)
            && check.wide.add(i - 1).read_unaligned() == 65 + check.callbacks as u16
            && check.offsets.add(i - 1).read_unaligned() == (i - 1) as i32
        {
            check.observed += 1;
        }
        status.write_unaligned(0);
        if check.callbacks == 0 {
            ucnv_cbToUWriteUChars(args, [0x2603].as_ptr(), 1, 0, status);
        } else {
            frame.target.write_unaligned(0x2602);
            frame.offsets.write_unaligned(0);
            frame.target = frame.target.add(1);
            frame.offsets = frame.offsets.add(1);
            args.write_unaligned(frame);
        }
        check.callbacks += 1;
        context.write_unaligned(check);
    }

    unsafe extern "win64" fn inspect_from_stream(
        context: *mut StreamCheck,
        args: *mut UConverterFromUnicodeArgs,
        _code: *const u16,
        _length: i32,
        point: i32,
        reason: i32,
        status: *mut i32,
    ) {
        if reason > 2 {
            return;
        }
        let mut check = context.read_unaligned();
        let frame = args.read_unaligned();
        let i = 2 * check.callbacks + 1;
        if frame.source == check.wide.add(i + 1)
            && frame.source_limit == check.wide.add(5)
            && frame.target == check.bytes.add(i)
            && frame.target_limit == check.bytes.add(8)
            && frame.offsets == check.offsets.add(i)
            && point == 0x2603 - check.callbacks as i32
            && check.offsets.add(i - 1).read_unaligned() == (i - 1) as i32
        {
            check.observed += 1;
        }
        status.write_unaligned(0);
        ucnv_cbFromUWriteBytes(args, c"?".as_ptr(), 1, 0, status);
        check.callbacks += 1;
        context.write_unaligned(check);
    }

    #[test]
    fn converter_callbacks_see_original_odd_cursors_and_preceding_output() {
        unsafe {
            let mut err = 0;
            let utf = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            let ascii = ucnv_open(c"US-ASCII".as_ptr(), &mut err);
            let mut bytes = [65i8, -1, 66, -1, 67, 0, 0, 0];
            let mut wide_storage = Odd([0xddu8; 18]);
            let mut index_storage = Odd([0xddu8; 34]);
            let mut check = StreamCheck {
                bytes: bytes.as_mut_ptr(),
                wide: wide_storage.ptr(),
                offsets: index_storage.ptr(),
                callbacks: 0,
                observed: 0,
            };
            let context = std::ptr::addr_of_mut!(check).cast();
            ucnv_setToUCallBack(
                utf,
                guest_address(inspect_to_stream as *const ()),
                context,
                null_mut(),
                null_mut(),
                &mut err,
            );
            let mut input = check.bytes.cast_const();
            let mut target = check.wide;
            ucnv_toUnicode(
                utf,
                &mut target,
                check.wide.add(8),
                &mut input,
                check.bytes.add(5),
                check.offsets,
                1,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!((check.callbacks, check.observed), (2, 2));
            assert_eq!(wide(check.wide, 5), "A☃B☂C");
            for i in 0..5 {
                assert_eq!(check.offsets.add(i).read_unaligned(), i as i32);
            }
            ucnv_close(utf);

            check.callbacks = 0;
            check.observed = 0;
            index_storage.0.fill(0xdd);
            bytes.fill(0);
            ucnv_setFromUCallBack(
                ascii,
                guest_address(inspect_from_stream as *const ()),
                context,
                null_mut(),
                null_mut(),
                &mut err,
            );
            let mut input = check.wide.cast_const();
            let mut target = check.bytes;
            ucnv_fromUnicode(
                ascii,
                &mut target,
                check.bytes.add(8),
                &mut input,
                check.wide.add(5),
                check.offsets,
                1,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!((check.callbacks, check.observed), (2, 2));
            assert_eq!(CStr::from_ptr(check.bytes), c"A?B?C");
            for i in 0..5 {
                assert_eq!(check.offsets.add(i).read_unaligned(), i as i32);
            }
            assert_eq!(
                (
                    wide_storage.0[0],
                    wide_storage.0[11],
                    index_storage.0[0],
                    index_storage.0[21]
                ),
                (0xdd, 0xdd, 0xdd, 0xdd)
            );
            ucnv_close(ascii);
        }
    }

    #[test]
    fn registrations_match_converter_and_text_abi() {
        macro_rules! check {
            ($f:ident, $ty:ty) => {{
                let typed: $ty = $f;
                assert_eq!(
                    crate::lookup("icu.dll", stringify!($f)),
                    Some(typed as *const ()),
                    "icu.dll!{}",
                    stringify!($f),
                );
            }};
        }
        check!(
            ucnv_convertEx,
            unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                *mut *mut c_char,
                *const c_char,
                *mut *const c_char,
                *const c_char,
                *mut u16,
                *mut *mut u16,
                *mut *mut u16,
                *const u16,
                u64,
                u64,
                *mut i32,
            )
        );
        check!(
            ucnv_setToUCallBack,
            unsafe extern "win64" fn(
                *mut c_void,
                usize,
                *const c_void,
                *mut usize,
                *mut *const c_void,
                *mut i32,
            )
        );
        check!(
            UCNV_TO_U_CALLBACK_STOP,
            unsafe extern "win64" fn(
                *const c_void,
                *mut UConverterToUnicodeArgs,
                *const c_char,
                i32,
                i32,
                *mut i32,
            )
        );
        check!(
            ucnvsel_open,
            unsafe extern "win64" fn(
                *const *const c_char,
                i32,
                *const c_void,
                i32,
                *mut i32,
            ) -> *mut c_void
        );
        check!(
            ucasemap_utf8ToUpper,
            unsafe extern "win64" fn(
                *const c_void,
                *mut c_char,
                i32,
                *const c_char,
                i32,
                *mut i32,
            ) -> i32
        );
        check!(
            ucsdet_setText,
            unsafe extern "win64" fn(*mut c_void, *const c_char, i32, *mut i32)
        );
        check!(
            utrans_openU,
            unsafe extern "win64" fn(
                *const u16,
                i32,
                i32,
                *const u16,
                i32,
                *mut UParseError,
                *mut i32,
            ) -> *mut c_void
        );
    }

    #[test]
    fn converter_installed_package_reports_starters_and_disambiguates_yen() {
        unsafe {
            let mut err = 0;
            let id = c"ibm-943_P130-1999";
            assert!(ucnv_openPackage(c"../bad".as_ptr(), id.as_ptr(), &mut err).is_null());
            assert_eq!(err, U_FILE_ACCESS_ERROR);
            err = 0;
            let cnv = ucnv_openPackage(null(), id.as_ptr(), &mut err);
            assert!(!cnv.is_null() && !u_failure(err));
            let mut starts = [0x55i8; 258];
            ucnv_getStarters(cnv, starts.as_mut_ptr().add(1), &mut err);
            assert_eq!((starts[0], starts[257]), (0x55, 0x55));
            assert_eq!((starts[1 + 0x41], starts[1 + 0x81]), (0, 1));
            assert!(ucnv_isAmbiguous(cnv) != 0);
            let mut data = Odd([0xddu8; 130]);
            let p = data.ptr::<u16>();
            p.write_unaligned(0xa5);
            p.add(1).write_unaligned(0x20a9);
            p.add(2).write_unaligned(0xa5);
            ucnv_fixFileSeparator(cnv, p, 2);
            assert_eq!(wide(p, 3), "\\₩¥");
            let n = ucnv_getDisplayName(cnv, c"en".as_ptr(), null_mut(), 0, &mut err);
            assert!(n > 0 && n < 64 && err == U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            assert_eq!(ucnv_getDisplayName(cnv, c"en".as_ptr(), p, 64, &mut err), n);
            assert_eq!(p.add(n as usize).read_unaligned(), 0);
            assert!(wide(p, n).contains("943"));
            assert_eq!((data.0[0], data.0[129]), (0xdd, 0xdd));
            assert!(!u_failure(err));
            ucnv_close(cnv);
            assert!(ucnv_flushCache() >= 0);
        }
    }

    #[test]
    fn wide_converter_names_are_bounded_after_default_encoding() {
        unsafe {
            let mut storage = Odd([0xddu8; 124]);
            let p = storage.ptr::<u16>();
            for (i, u) in "UTF-8\0".encode_utf16().enumerate() {
                p.add(i).write_unaligned(u);
            }
            let mut err = 0;
            let cnv = ucnv_openU(p, &mut err);
            assert!(!cnv.is_null() && !u_failure(err));
            assert_eq!(ucnv_getType(cnv), 4);
            ucnv_close(cnv);
            // One name exceeds the narrow buffer despite fitting as UChars.
            for (n, unit) in [(31, 0x4e2d), (60, 65)] {
                for i in 0..n {
                    p.add(i).write_unaligned(unit);
                }
                p.add(n).write_unaligned(0);
                err = 0;
                assert!(ucnv_openU(p, &mut err).is_null());
                assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            }
            assert_eq!((storage.0[0], storage.0[123]), (0xdd, 0xdd));
        }
    }

    #[test]
    fn compound_text_cloning_leaves_the_original_usable() {
        unsafe {
            let mut err = 0;
            let cnv = ucnv_open(c"x11-compound-text".as_ptr(), &mut err);
            // The host converter catalog varies with the installed ICU data.
            if cnv.is_null() {
                assert!(u_failure(err));
                return;
            }
            assert_eq!(ucnv_getType(cnv), 33);
            assert!(ucnv_clone(cnv, &mut err).is_null());
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            err = 0;
            let mut size = 1;
            assert!(ucnv_safeClone(cnv, null_mut(), &mut size, &mut err).is_null());
            assert_eq!((size, err), (1, U_UNSUPPORTED_ERROR));
            err = 0;
            let units = [b'A' as u16];
            ucnv_setSubstString(cnv, units.as_ptr(), 1, &mut err);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            err = 0;
            let mut bytes = [0i8; 2];
            assert_eq!(
                ucnv_fromUChars(cnv, bytes.as_mut_ptr(), 2, units.as_ptr(), 1, &mut err),
                1
            );
            assert_eq!((bytes, err), ([65, 0], 0));
            ucnv_close(cnv);
        }
    }

    #[test]
    fn malformed_single_byte_input_keeps_offsets_inside_target_capacity() {
        unsafe {
            let mut err = 0;
            let cnv = ucnv_open(c"windows-1252".as_ptr(), &mut err);
            assert!(!cnv.is_null() && !u_failure(err));
            let input = [0xd800, 0x43, 0xdfff];
            let mut source = input.as_ptr();
            let mut bytes = [-1i8; 2];
            let mut target = bytes.as_mut_ptr();
            let mut offsets = [-1i32; 4];
            err = 0;
            ucnv_fromUnicode(
                cnv,
                &mut target,
                bytes.as_ptr().add(1),
                &mut source,
                input.as_ptr().add(3),
                offsets.as_mut_ptr(),
                0,
                &mut err,
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(target, bytes.as_mut_ptr().add(1));
            assert_eq!(source, input.as_ptr().add(1));
            assert_eq!(bytes[1], -1);
            assert_eq!(offsets, [0, -1, -1, -1]);

            err = 0;
            ucnv_reset(cnv);
            ucnv_setFromUCallBack(
                cnv,
                guest_address(UCNV_FROM_U_CALLBACK_SKIP as *const ()),
                null(),
                null_mut(),
                null_mut(),
                &mut err,
            );
            let input = [0xdfff, 0xd800, 0x41];
            source = input.as_ptr();
            target = bytes.as_mut_ptr();
            offsets.fill(-1);
            ucnv_fromUnicode(
                cnv,
                &mut target,
                bytes.as_ptr().add(1),
                &mut source,
                input.as_ptr().add(3),
                offsets.as_mut_ptr(),
                1,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!(source, input.as_ptr().add(3));
            assert_eq!(bytes, [65, -1]);
            assert_eq!(offsets, [2, -1, -1, -1]);
            ucnv_close(cnv);
        }
    }

    #[test]
    fn failed_open_and_concurrent_close_each_release_the_native_handle_once() {
        unsafe extern "C" fn close(raw: *mut c_void) {
            let count = raw.cast::<u32>();
            count.write_unaligned(count.read_unaligned() + 1);
        }

        unsafe {
            let mut calls = 0u32;
            let raw = std::ptr::addr_of_mut!(calls).cast();
            let failed = track_converter(raw, U_INVALID_FORMAT_ERROR, close, ActionPins::default());
            assert_eq!(failed, Err(U_INVALID_FORMAT_ERROR));
            assert_eq!(calls, 1);
            assert!(converter_lease(raw).is_none());
            let absent = track_converter(null_mut(), U_ZERO_ERROR, close, ActionPins::default());
            assert_eq!(absent, Err(U_MEMORY_ALLOCATION_ERROR));
            assert_eq!(calls, 1);

            let created =
                track_converter(raw, U_USING_FALLBACK_WARNING, close, ActionPins::default());
            assert_eq!(created, Ok(raw));
            let lease = converter_lease(raw).unwrap();
            let address = raw as usize;
            std::thread::spawn(move || {
                let raw = address as *mut c_void;
                assert!(callback_lease(raw).is_err());
                close_converter(raw);
            })
            .join()
            .unwrap();
            assert!(converter_lease(raw).is_none());
            assert_eq!(calls, 1);
            drop(lease);
            assert_eq!(calls, 2);
        }
    }

    #[test]
    fn converter_names_enumerations_and_signatures_use_unaligned_slots() {
        unsafe {
            let mut storage = Odd([0u8; 6]);
            let err = storage.ptr::<i32>();
            let mut sig = Odd([0xffu8; 6]);
            let length = sig.ptr::<i32>();
            let name =
                ucnv_detectUnicodeSignature(b"\xef\xbb\xbfX".as_ptr().cast(), 4, length, err);
            assert_eq!(err.read_unaligned(), 0);
            assert_eq!(CStr::from_ptr(name), c"UTF-8");
            assert_eq!(length.read_unaligned(), 3);
            assert!(ucnv_detectUnicodeSignature(c"plain".as_ptr(), -1, length, err).is_null());
            assert_eq!(length.read_unaligned(), 0);
            assert_eq!((sig.0[0], sig.0[5]), (0xff, 0xff));

            let n = ucnv_countAliases(name, err);
            assert!(n > 1 && !u_failure(err.read_unaligned()));
            let mut list = vec![0u64; n as usize + 1];
            let aliases = list
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<*const c_char>();
            ucnv_getAliases(name, aliases, err);
            for i in 0..n {
                let from_list = CStr::from_ptr(aliases.add(i as usize).read_unaligned());
                assert_eq!(from_list, CStr::from_ptr(ucnv_getAlias(name, i, err)));
            }
            assert!(ucnv_countStandards() > 0);
            assert!(!ucnv_getStandard(0, err).is_null());
            assert_eq!(
                CStr::from_ptr(ucnv_getStandardName(name, c"MIME".as_ptr(), err)),
                c"UTF-8"
            );
            assert_eq!(
                CStr::from_ptr(ucnv_getCanonicalName(name, c"MIME".as_ptr(), err)),
                c"UTF-8"
            );
            let en = ucnv_openStandardNames(name, c"MIME".as_ptr(), err);
            assert!(uenum_count(en, err) > 0);
            assert_eq!(CStr::from_ptr(uenum_next(en, length, err)), c"UTF-8");
            assert_eq!(length.read_unaligned(), 5);
            uenum_close(en);
            let en = ucnv_openAllNames(err);
            assert!(uenum_count(en, err) > 0);
            uenum_close(en);
            assert!(!u_failure(err.read_unaligned()));
            err.write_unaligned(U_INVALID_FORMAT_ERROR);
            assert!(ucnv_detectUnicodeSignature(null(), -2, length, err).is_null());
            assert_eq!(err.read_unaligned(), U_INVALID_FORMAT_ERROR);
            assert_eq!(length.read_unaligned(), 5);
            err.write_unaligned(0);
            assert_eq!(ucnv_countAliases(null(), err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn default_string_copy_transcodes_without_padding_or_overwriting_short_buffers() {
        unsafe {
            let mut storage = Odd([0xcdu8; 26]);
            let text = storage.ptr::<u16>();
            let mut bytes = [0x55i8; 16];
            let p = bytes.as_mut_ptr();
            assert_eq!(u_uastrcpy(text, c"é中".as_ptr()), text);
            assert_eq!(wide(text, 2), "é中");
            assert_eq!(text.add(2).read_unaligned(), 0);
            assert_eq!(text.add(3).read_unaligned(), 0xcdcd);
            assert_eq!(u_austrcpy(p, text), p);
            assert_eq!(CStr::from_ptr(p), c"é中");
            assert_eq!(bytes[6], 0x55);

            bytes.fill(0x55);
            u_austrncpy(p, text, 1);
            assert_eq!((bytes[0] as u8, bytes[1]), (0xc3, 0x55));
            assert_eq!(u_austrncpy(p, text, 8), p);
            assert_eq!(CStr::from_ptr(p), c"é中");
            assert_eq!(bytes[6], 0x55);
            storage.0.fill(0xcd);
            u_uastrncpy(text, c"é".as_ptr(), 6);
            assert_eq!(text.read_unaligned(), 0xe9);
            assert_eq!(text.add(1).read_unaligned(), 0);
            assert_eq!(text.add(2).read_unaligned(), 0xcdcd);
            u_uastrncpy(text, c"Z".as_ptr(), 0);
            assert_eq!(text.read_unaligned(), 0xe9);

            ucnv_setDefaultName(c"ISO-8859-1".as_ptr());
            u_austrcpy(p, text);
            text.write_unaligned(0);
            u_uastrcpy(text, p);
            ucnv_setDefaultName(null());
            assert_eq!((bytes[0] as u8, bytes[1]), (0xe9, 0));
            assert_eq!(text.read_unaligned(), 0xe9);
            assert_eq!((storage.0[0], storage.0[25]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn converter_defaults_cloning_substitution_fallback_and_unicode_set() {
        unsafe {
            let mut err = 0;
            let original = CStr::from_ptr(ucnv_getDefaultName()).to_owned();
            ucnv_setDefaultName(c"ISO-8859-1".as_ptr());
            let borrowed_alias = ucnv_getDefaultName();
            let alias = CStr::from_ptr(borrowed_alias).to_owned();
            u_cleanup();
            ucnv_setDefaultName(c"not-a-converter".as_ptr());
            let name_after_invalid = CStr::from_ptr(ucnv_getDefaultName()).to_owned();
            let cnv = ucnv_openU(null(), &mut err);
            let mut converted = [0i8; 8];
            let n = ucnv_convert(
                null(),
                c"UTF-8".as_ptr(),
                converted.as_mut_ptr(),
                8,
                c"é".as_ptr(),
                -1,
                &mut err,
            );
            ucnv_setDefaultName(null());
            assert_eq!(original, CStr::from_ptr(ucnv_getDefaultName()));
            assert_eq!(alias, name_after_invalid);
            assert_eq!(alias, CStr::from_ptr(borrowed_alias));
            assert_eq!(
                CStr::from_ptr(ucnv_getName(cnv, &mut err)),
                alias.as_c_str()
            );
            assert_eq!((n, converted[0] as u8), (1, 0xe9));
            // ICU keeps the dedicated Latin-1 algorithm separate from UCNV_SBCS.
            assert_eq!(ucnv_isFixedWidth(cnv, &mut err), 0);
            assert_eq!(ucnv_getCCSID(cnv, &mut err), 819);
            let platform = ucnv_getPlatform(cnv, &mut err);
            let equivalent = ucnv_openCCSID(819, platform, &mut err);
            assert!(!equivalent.is_null());
            assert_eq!(ucnv_getCCSID(equivalent, &mut err), 819);
            ucnv_close(equivalent);
            ucnv_setFallback(cnv, 1);
            let clone = ucnv_clone(cnv, &mut err);
            assert_ne!(clone, cnv);
            assert_eq!(ucnv_usesFallback(clone), 1);
            ucnv_setFallback(clone, 0);
            assert_eq!(ucnv_usesFallback(cnv), 1);
            let mut size = Odd([0u8; 6]);
            let size_ptr = size.ptr::<i32>();
            assert!(ucnv_safeClone(cnv, null_mut(), size_ptr, &mut err).is_null());
            assert!(size_ptr.read_unaligned() > 0);
            let safe = ucnv_safeClone(cnv, null_mut(), size_ptr, &mut err);
            assert!(!safe.is_null() && err == U_SAFECLONE_ALLOCATED_WARNING);
            ucnv_close(safe);
            ucnv_close(cnv);
            ucnv_close(cnv);
            err = 0;
            assert_eq!(ucnv_getCCSID(cnv, &mut err), -1);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            ucnv_setSubstChars(clone, c"?".as_ptr(), 1, &mut err);
            let mut bytes = [0i8; 4];
            let mut available = 4;
            ucnv_getSubstChars(clone, bytes.as_mut_ptr(), &mut available, &mut err);
            assert_eq!((available, bytes[0]), (1, 63));
            available = 0;
            ucnv_getSubstChars(clone, null_mut(), &mut available, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            ucnv_setSubstChars(clone, c"12345".as_ptr(), 5, &mut err);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            ucnv_setSubstString(clone, null(), 0, &mut err);
            ucnv_getSubstChars(clone, null_mut(), &mut available, &mut err);
            assert_eq!((available, err), (0, 0));
            let unicode = [0x2603u16];
            assert_eq!(
                ucnv_fromUChars(clone, bytes.as_mut_ptr(), 4, unicode.as_ptr(), 1, &mut err),
                0
            );
            assert_eq!((bytes[0], err), (0, 0));
            let mut replacement = Odd([0xffu8; 4]);
            let p = replacement.ptr::<u16>();
            p.write_unaligned(33);
            ucnv_setSubstString(clone, p, 1, &mut err);
            assert_eq!(
                ucnv_fromUChars(clone, bytes.as_mut_ptr(), 4, unicode.as_ptr(), 1, &mut err),
                1
            );
            assert_eq!(bytes[0], 33);
            let set = uset_open(0x2603, 0x2603);
            ucnv_getUnicodeSet(clone, set, 0, &mut err);
            assert!(!u_failure(err));
            assert_eq!(uset_contains(set, 0xe9), 1);
            assert_eq!(uset_contains(set, 0x2603), 0);
            uset_freeze(set);
            ucnv_getUnicodeSet(clone, set, 0, &mut err);
            assert_eq!(err, U_NO_WRITE_PERMISSION);
            uset_close(set);
            ucnv_close(clone);
        }
    }

    #[test]
    fn utf8_stream_tracks_odd_source_target_offsets_and_partial_input() {
        unsafe {
            let mut err = 0;
            let cnv = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            let mut src_slot = Odd([0u8; 10]);
            let mut dest_slot = Odd([0u8; 10]);
            let src = src_slot.ptr::<*const c_char>();
            let dest = dest_slot.ptr::<*mut u16>();
            let mut output = Odd([0xcdu8; 18]);
            let mut offset_bytes = Odd([0xcdu8; 34]);
            let out = output.ptr::<u16>();
            let offsets = offset_bytes.ptr::<i32>();
            let input = "Aé中".as_bytes().as_ptr().cast::<c_char>();
            src.write_unaligned(input);
            dest.write_unaligned(out);
            ucnv_toUnicode(
                cnv,
                dest,
                out.add(8),
                src,
                input.add(2),
                offsets,
                0,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!(ucnv_toUCountPending(cnv, &mut err), 1);
            assert_eq!(src.read_unaligned(), input.add(2));
            assert_eq!(dest.read_unaligned(), out.add(1));
            assert_eq!(offsets.read_unaligned(), 0);
            ucnv_toUnicode(
                cnv,
                dest,
                out.add(8),
                src,
                input.add(6),
                offsets,
                1,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!(ucnv_toUCountPending(cnv, &mut err), 0);
            assert_eq!(src.read_unaligned(), input.add(6));
            assert_eq!(dest.read_unaligned(), out.add(3));
            assert_eq!(wide(out, 3), "Aé中");
            // ICU counts the whole resumed sequence in this chunk (ucnv_u8.cpp).
            assert_eq!(
                (offsets.read_unaligned(), offsets.add(1).read_unaligned()),
                (0, 2)
            );
            assert_eq!(out.add(3).read_unaligned(), 0xcdcd);
            let mut bytes = [0i8; 12];
            let mut written = bytes.as_mut_ptr();
            let mut read = out.cast_const();
            ucnv_fromUnicode(
                cnv,
                &mut written,
                bytes.as_ptr().add(3),
                &mut read,
                out.add(3),
                offsets,
                1,
                &mut err,
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(written, bytes.as_mut_ptr().add(3));
            assert_eq!(read, out.add(2));
            err = 0;
            ucnv_fromUnicode(
                cnv,
                &mut written,
                bytes.as_ptr().add(12),
                &mut read,
                out.add(3),
                null_mut(),
                1,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!(CStr::from_ptr(bytes.as_ptr()), c"Aé中");
            // A lead surrogate may span two fromUnicode calls.
            let pair = [0xd83d, 0xde00];
            read = pair.as_ptr();
            written = bytes.as_mut_ptr();
            let limit = bytes.as_ptr().add(bytes.len());
            ucnv_fromUnicode(
                cnv,
                &mut written,
                limit,
                &mut read,
                pair.as_ptr().add(1),
                null_mut(),
                0,
                &mut err,
            );
            assert_eq!(written, bytes.as_mut_ptr());
            assert_eq!(ucnv_fromUCountPending(cnv, &mut err), 1);
            ucnv_fromUnicode(
                cnv,
                &mut written,
                limit,
                &mut read,
                pair.as_ptr().add(2),
                null_mut(),
                1,
                &mut err,
            );
            assert_eq!(written, bytes.as_mut_ptr().add(4));
            assert_eq!(
                std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), 4),
                "😀".as_bytes()
            );
            assert_eq!(ucnv_fromUCountPending(cnv, &mut err), 0);
            assert_eq!(err, 0);
            let mut next = input;
            assert_eq!(
                ucnv_getNextUChar(cnv, &mut next, input.add(6), &mut err),
                65
            );
            assert_eq!(
                ucnv_getNextUChar(cnv, &mut next, input.add(6), &mut err),
                0xe9
            );
            assert_eq!(next, input.add(3));
            assert_eq!(
                ucnv_getNextUChar(cnv, &mut next, input.add(3), &mut err),
                0xffff
            );
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            err = 0;
            let end = out.cast::<u8>().add(7).cast::<u16>();
            ucnv_toUnicode(cnv, dest, end, src, input.add(6), null_mut(), 1, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(dest.read_unaligned(), out.add(3));
            ucnv_close(cnv);
        }
    }

    #[test]
    fn algorithmic_and_pivot_conversions_translate_odd_cursors_and_narrow_stack_flags() {
        unsafe {
            let mut err = 0;
            let latin = ucnv_open(c"ISO-8859-1".as_ptr(), &mut err);
            let utf8 = ucnv_open(c"UTF-8".as_ptr(), &mut err);
            let mut bytes = [0i8; 8];
            let source = b"\xe9Z\0".as_ptr().cast::<c_char>();
            assert_eq!(
                ucnv_toAlgorithmic(4, latin, bytes.as_mut_ptr(), 8, source, 2, &mut err),
                3
            );
            assert_eq!(CStr::from_ptr(bytes.as_ptr()), c"éZ");
            assert_eq!(
                ucnv_fromAlgorithmic(
                    latin,
                    4,
                    bytes.as_mut_ptr(),
                    8,
                    c"éZ".as_ptr(),
                    -1,
                    &mut err
                ),
                2
            );
            assert_eq!(bytes[0] as u8, 0xe9);
            let mut src = source;
            let mut dst = bytes.as_mut_ptr();
            let end = bytes.as_ptr().add(8);
            let mut pivot = Odd([0u8; 18]);
            let base = pivot.ptr::<u16>();
            let mut ps = base;
            let mut pt = base;
            ucnv_convertEx(
                utf8,
                latin,
                &mut dst,
                end,
                &mut src,
                null(),
                base,
                &mut ps,
                &mut pt,
                base.add(8),
                0x1234_0001,
                0x5678_0001,
                &mut err,
            );
            assert_eq!(err, 0);
            assert_eq!(dst, bytes.as_mut_ptr().add(3));
            assert_eq!(src, source.add(2));
            assert_eq!(CStr::from_ptr(bytes.as_ptr()), c"éZ");
            assert!((base..=base.add(8)).contains(&ps));
            assert!((ps..=base.add(8)).contains(&pt));
            ucnv_convertEx(
                utf8,
                latin,
                &mut dst,
                end,
                &mut src,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
                1,
                0x100,
                &mut err,
            );
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ucnv_close(utf8);
            ucnv_close(latin);
        }
    }
}
