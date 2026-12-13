// Windows signatures and exports checked against Wine 12.0-rc2
// dlls/icu/icu.spec (Wine project authors, LGPL-2.1-or-later) and include/icu.h
// (Copyright © 2016-2025 Unicode, Inc., Unicode-3.0). Wine links ICU directly.
// UText ABI and behavior checked against libs/icucommon/{unicode/utext.h,
// utext.cpp,ubrk.cpp,rbbi.cpp,rbbidata.h} and libs/icui18n/uregex.cpp. UText by
// Markus W. Scherer. © 1996–2016 International Business Machines Corporation
// and others, © 2016 and later Unicode, Inc. and others. See NOTICE.txt.
// These independent adapters use Apple's ICU through the parent module loader.
use super::*;
use std::ptr::{null, null_mut};
use std::sync::Arc;

// UText shallow clones and matchers can outlive the C handle whose data they
// reference. Keep the backing allocation or the owning provider alive until
// the last user has released its native object.
pub(super) type TextPin = Arc<dyn Send + Sync>;

type Outcome<T> = Result<T, i32>;

// Preserve the original -1 length on the native call. In particular the
// pattern and subject getters can report it back to the caller.
unsafe fn terminated<T: Copy + Default + PartialEq>(p: *const T, n: i32) -> Outcome<Vec<T>> {
    if p.is_null() {
        return Err(U_ILLEGAL_ARGUMENT_ERROR);
    }
    let mut v = checked_text_input(p, n)?;
    v.try_reserve(1).map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    v.push(T::default());
    Ok(v)
}

fn allocated<T: Clone>(count: usize, initial: T) -> Outcome<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(count)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    v.resize(count, initial);
    Ok(v)
}

// The matcher can advance and run guest callbacks. Never issue a second
// native call to discover the output size, even on overflow.
unsafe fn wide_result(
    dest: *mut u16,
    cap: i32,
    err: &mut i32,
    op: impl FnOnce(*mut u16, *mut i32) -> i32,
) -> Outcome<i32> {
    output(dest, cap)?;
    let mut out = allocated(cap as usize, 0u16)?;
    let p = if cap == 0 {
        null_mut()
    } else {
        out.as_mut_ptr()
    };
    let n = op(p, err);
    if n >= 0 && (!u_failure(*err) || *err == U_BUFFER_OVERFLOW_ERROR) {
        // Replacement can run guest code and invalidate a caller's mapping.
        output(dest, cap)?;
        copy_host_u16_to_guest(dest, cap, &out, n);
    }
    Ok(n)
}

unsafe fn parse(
    detail: *mut UParseError,
    err: &mut i32,
    op: impl FnOnce(*mut UParseError, *mut i32) -> *mut c_void,
) -> Outcome<*mut c_void> {
    optional_output(detail)?;
    // A successful break-rule parse initializes the record, but a
    // successful regex compile and an invalid flag leave it untouched.
    let mut error = UParseError {
        line: i32::MIN,
        offset: i32::MIN,
        ..UParseError::default()
    };
    let result = op(&mut error, err);
    if !detail.is_null() && (error.line != i32::MIN || error.offset != i32::MIN) {
        detail.write_unaligned(error);
    }
    Ok(result)
}

// UBreakIterator ------------------------------------------------------------

unsafe fn clone_break(bi: *const c_void, size: *mut i32, status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        optional_output(size)?;
        let mut registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        let original = registry
            .get(&(bi as usize))
            .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        // ICU 52+ always heap-allocates. The deprecated stack buffer is
        // ignored, with 1 reported for a preflight and a warning on allocation.
        if !size.is_null() {
            let requested = size.read_unaligned();
            size.write_unaligned(1);
            if requested == 0 {
                return Ok(null_mut());
            }
        }
        let (key, cloned) = match original {
            BreakHandle::Native {
                ptr,
                _pinned_text,
                _pinned_binary,
                _pinned_utext,
                ..
            } => {
                let copy = if let Some(f) = icu_sym!(
                    "ubrk_clone",
                    unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
                ) {
                    f(*ptr, err)
                } else {
                    let f = icu_sym!(
                        "ubrk_safeClone",
                        unsafe extern "C" fn(
                            *const c_void,
                            *mut c_void,
                            *mut i32,
                            *mut i32,
                        ) -> *mut c_void
                    )
                    .ok_or(U_UNSUPPORTED_ERROR)?;
                    f(*ptr, null_mut(), null_mut(), err)
                };
                if copy.is_null() || u_failure(*err) {
                    return Ok(null_mut());
                }
                (
                    copy,
                    BreakHandle::Native {
                        ptr: copy,
                        _pinned_text: Arc::clone(_pinned_text),
                        _pinned_binary: _pinned_binary.clone(),
                        _pinned_utext: _pinned_utext.clone(),
                        adopted: false,
                    },
                )
            }
            BreakHandle::Fallback { kind, inner } => (
                next_fallback_handle(),
                BreakHandle::Fallback {
                    kind: *kind,
                    inner: FallbackBreakIter {
                        text: inner.text.clone(),
                        boundaries: inner.boundaries.clone(),
                        pos_idx: inner.pos_idx,
                    },
                },
            ),
        };
        registry.insert(key as usize, cloned);
        if !size.is_null() {
            *err = U_SAFECLONE_ALLOCATED_WARNING;
        }
        Ok(key)
    })
}

pub unsafe extern "win64" fn ubrk_clone(bi: *const c_void, status: *mut i32) -> *mut c_void {
    clone_break(bi, null_mut(), status)
}

pub unsafe extern "win64" fn ubrk_safeClone(
    bi: *const c_void,
    _stack: *mut c_void,
    size: *mut i32,
    status: *mut i32,
) -> *mut c_void {
    clone_break(bi, size, status)
}

unsafe fn open_break(
    text: *const u16,
    text_len: i32,
    binary: Option<Arc<Vec<u64>>>,
    err: &mut i32,
    op: impl FnOnce(*const u16, i32, &mut i32) -> Outcome<*mut c_void>,
) -> Outcome<*mut c_void> {
    let (pinned, n) = if text.is_null() {
        require(text_len == 0 || text_len == -1)?;
        (Vec::new(), 0)
    } else {
        let data = terminated(text, text_len)?;
        let n = (data.len() - 1) as i32;
        (data, n)
    };
    let source = if text.is_null() {
        null()
    } else {
        pinned.as_ptr()
    };
    let bi = op(source, n, err)?;
    if bi.is_null() || u_failure(*err) {
        return Ok(null_mut());
    }
    let entry = BreakHandle::Native {
        ptr: bi,
        _pinned_text: Arc::new(pinned),
        _pinned_binary: binary,
        _pinned_utext: None,
        adopted: false,
    };
    ubrk_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(bi as usize, entry);
    Ok(bi)
}

pub unsafe extern "win64" fn ubrk_openRules(
    rules: *const u16,
    rules_len: i32,
    text: *const u16,
    text_len: i32,
    detail: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let f = icu_sym!(
            "ubrk_openRules",
            unsafe extern "C" fn(
                *const u16,
                i32,
                *const u16,
                i32,
                *mut UParseError,
                *mut i32,
            ) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let rules = terminated(rules, rules_len)?;
        open_break(text, text_len, None, err, |source, n, err| {
            parse(detail, err, |pe, e| {
                f(rules.as_ptr(), rules_len, source, n, pe, e)
            })
        })
    })
}

fn native_break(handle: Option<&BreakHandle>) -> Outcome<*mut c_void> {
    match handle {
        Some(BreakHandle::Native { ptr, .. }) => Ok(*ptr),
        Some(BreakHandle::Fallback { .. }) => Err(U_UNSUPPORTED_ERROR),
        None => Err(U_ILLEGAL_ARGUMENT_ERROR),
    }
}

pub unsafe extern "win64" fn ubrk_getLocaleByType(
    bi: *const c_void,
    kind: i32,
    status: *mut i32,
) -> *const c_char {
    with_status(status, null(), |err| {
        let registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        let p = native_break(registry.get(&(bi as usize)))?;
        let f = icu_sym!(
            "ubrk_getLocaleByType",
            unsafe extern "C" fn(*const c_void, i32, *mut i32) -> *const c_char
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(p, kind, err))
    })
}

pub unsafe extern "win64" fn ubrk_getRuleStatusVec(
    bi: *mut c_void,
    dest: *mut i32,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        output(dest, capacity)?;
        let registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        let p = native_break(registry.get(&(bi as usize)))?;
        let f = icu_sym!(
            "ubrk_getRuleStatusVec",
            unsafe extern "C" fn(*mut c_void, *mut i32, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut values = allocated(capacity as usize, 0i32)?;
        let n = f(p, values.as_mut_ptr(), capacity, err);
        if !u_failure(*err) || *err == U_BUFFER_OVERFLOW_ERROR {
            for (i, value) in values.iter().take(n.max(0) as usize).enumerate() {
                dest.add(i).write_unaligned(*value);
            }
        }
        Ok(n)
    })
}

type GetBinary = unsafe extern "C" fn(*mut c_void, *mut u8, i32, *mut i32) -> i32;

pub unsafe extern "win64" fn ubrk_getBinaryRules(
    bi: *mut c_void,
    rules: *mut u8,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        output(rules, capacity)?;
        let registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
        let p = native_break(registry.get(&(bi as usize)))?;
        let f = icu_sym!("ubrk_getBinaryRules", GetBinary).ok_or(U_UNSUPPORTED_ERROR)?;
        let needed = f(p, null_mut(), 0, err);
        if u_failure(*err) || rules.is_null() || needed <= 0 {
            return Ok(needed);
        }
        if needed > capacity {
            *err = U_BUFFER_OVERFLOW_ERROR;
            return Ok(needed);
        }
        // Byte output has alignment one and ICU does not retain the buffer.
        Ok(f(p, rules, capacity, err))
    })
}

const RBBI_HEADER_BYTES: usize = 80;

// A compiled rule image contains offsets and executable state transitions
// trusted by ICU. Verify it against its embedded rule text before passing it
// to the native binary loader. In RBBI format 6 words 10 and 11 identify the
// UTF-8 source. They are only hints, never proof of validity. The entire
// image must equal the one regenerated by the installed ICU version.
unsafe fn verified_rules(bytes: &[u8]) -> Outcome<Arc<Vec<u64>>> {
    if bytes.len() < RBBI_HEADER_BYTES {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    let word =
        |i| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
    let start = word(40);
    let len = word(44);
    if word(0) != 0xb1a0 || bytes[4] != 6 || word(8) != bytes.len() || start < RBBI_HEADER_BYTES {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    let source = bytes
        .get(start..start.saturating_add(len))
        .ok_or(U_INVALID_FORMAT_ERROR)?;
    let source = std::str::from_utf8(source).map_err(|_| U_INVALID_FORMAT_ERROR)?;
    let mut rules = Vec::new();
    rules
        .try_reserve_exact(source.len())
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    rules.extend(source.encode_utf16());
    if rules.is_empty() {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    let open = icu_sym!(
        "ubrk_openRules",
        unsafe extern "C" fn(
            *const u16,
            i32,
            *const u16,
            i32,
            *mut UParseError,
            *mut i32,
        ) -> *mut c_void
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    let get = icu_sym!("ubrk_getBinaryRules", GetBinary).ok_or(U_UNSUPPORTED_ERROR)?;
    let close =
        icu_sym!("ubrk_close", unsafe extern "C" fn(*mut c_void)).ok_or(U_UNSUPPORTED_ERROR)?;
    let mut aligned = allocated(bytes.len().div_ceil(8), 0u64)?;
    let mut err = U_ZERO_ERROR;
    let mut detail = UParseError::default();
    let bi = open(
        rules.as_ptr(),
        rules.len() as i32,
        null(),
        0,
        &mut detail,
        &mut err,
    );
    if bi.is_null() {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    let n = get(
        bi,
        aligned.as_mut_ptr().cast(),
        bytes.len() as i32,
        &mut err,
    );
    close(bi);
    if u_failure(err)
        || n != bytes.len() as i32
        || std::slice::from_raw_parts(aligned.as_ptr().cast::<u8>(), bytes.len()) != bytes
    {
        return Err(U_INVALID_FORMAT_ERROR);
    }
    Ok(Arc::new(aligned))
}

pub unsafe extern "win64" fn ubrk_openBinaryRules(
    rules: *const u8,
    rules_len: i32,
    text: *const u16,
    text_len: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        require(
            rules_len >= RBBI_HEADER_BYTES as i32 && text_span(rules, RBBI_HEADER_BYTES, false),
        )?;
        // ICU accepts extra bytes after the compiled rule set. Match its
        // length check before copying and verify the header again on the copy.
        let length = rules.add(8).cast::<u32>().read_unaligned();
        require(length <= rules_len as u32)?;
        let f = icu_sym!(
            "ubrk_openBinaryRules",
            unsafe extern "C" fn(*const u8, i32, *const u16, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let aligned = verified_rules(&checked_text_input(rules, length as i32)?)?;
        let data = aligned.as_ptr().cast::<u8>();
        open_break(text, text_len, Some(aligned), err, |source, n, err| {
            Ok(f(data, length as i32, source, n, err))
        })
    })
}

// UText ---------------------------------------------------------------------

// Take an object out for the duration of a native operation. A match can
// reenter the runtime via a guest callback. Holding a mutex across that call
// would deadlock even if it operated on a completely unrelated matcher.
// A reserved slot rejects a recursive call using the *same* object.
type Objects<T> = Mutex<HashMap<usize, Option<T>>>;

fn access<T, R>(
    objects: &Objects<T>,
    key: usize,
    op: impl FnOnce(&mut T) -> Outcome<R>,
) -> Outcome<R> {
    let mut value = {
        let mut map = objects.lock().unwrap_or_else(|e| e.into_inner());
        let slot = map.get_mut(&key).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
        slot.take().ok_or(U_INVALID_STATE_ERROR)?
    };
    let result = op(&mut value);
    let mut map = objects.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = map.get_mut(&key) {
        *slot = Some(value);
    }
    result
}

// Never share a native UText with the guest. Besides needing proper alignment,
// the structure contains a provider vtable. Guest writes to such an object
// must never change the code or pointers called by ICU. Expose an empty
// current chunk at the correct native index, so ICU's public inlined macros
// fall back to the exported functions for iteration and seeking.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TextView {
    magic: u32,
    flags: i32,
    properties: i32,
    size: i32,
    native_limit: i64,
    extra_size: i32,
    indexing_limit: i32,
    native_start: i64,
    chunk_offset: i32,
    chunk_length: i32,
    contents: usize,
    functions: usize,
    extra: usize,
    context: usize,
    private: [u64; 8],
}

const _: () = assert!(std::mem::size_of::<TextView>() == 144);
const _: () = assert!(std::mem::size_of::<UParseError>() == 72);
const UTEXT_MAGIC: u32 = 0x345a_d82c;

impl TextView {
    fn empty() -> Self {
        Self {
            magic: UTEXT_MAGIC,
            size: std::mem::size_of::<Self>() as i32,
            ..Self::default()
        }
    }
}

struct NativeText(usize);

impl NativeText {
    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for NativeText {
    fn drop(&mut self) {
        if let Some(close) = icu_sym!(
            "utext_close",
            unsafe extern "C" fn(*mut c_void) -> *mut c_void
        ) {
            unsafe { close(self.ptr()) };
        }
    }
}

// On some Apple ICU versions deep UChar clones own a new context but
// retain the *old* chunk pointer. splitUText can even point that chunk at
// a temporary conversion buffer. Identify the exact built-in UChar provider
// by opening a reference instance. Re-open an independent view over the
// owned context and pin the original object solely for its allocation.
// No private dispatch slots or guessed provider implementations are called.
type OpenUChars = unsafe extern "C" fn(*mut c_void, *const u16, i64, *mut i32) -> *mut c_void;

unsafe fn owned_uchar_view(owner: *mut c_void) -> Outcome<Option<NativeText>> {
    const OWNS_TEXT: i32 = 1 << 5;
    let p = owner.cast::<TextView>();
    if std::ptr::addr_of!((*p).properties).read_unaligned() & OWNS_TEXT == 0 {
        return Ok(None);
    }
    let open = icu_sym!("utext_openUChars", OpenUChars).ok_or(U_UNSUPPORTED_ERROR)?;
    static FUNCTIONS: OnceLock<Option<usize>> = OnceLock::new();
    let provider = FUNCTIONS
        .get_or_init(|| {
            let mut err = 0;
            let sample = [0x41u16];
            let probe = open(null_mut(), sample.as_ptr(), 1, &mut err);
            if probe.is_null() {
                return None;
            }
            let _guard = NativeText(probe as usize);
            let t = probe.cast::<TextView>();
            if u_failure(err)
                || std::ptr::addr_of!((*t).size).read_unaligned()
                    != std::mem::size_of::<TextView>() as i32
                || std::ptr::addr_of!((*t).context).read_unaligned() != sample.as_ptr() as usize
            {
                return None;
            }
            Some(std::ptr::addr_of!((*t).functions).read_unaligned())
        })
        .ok_or(U_UNSUPPORTED_ERROR)?;
    if std::ptr::addr_of!((*p).functions).read_unaligned() != provider {
        return Ok(None);
    }
    let owned = std::ptr::addr_of!((*p).context).read_unaligned();
    if std::ptr::addr_of!((*p).contents).read_unaligned() == owned {
        return Ok(None);
    }
    let len = std::ptr::addr_of!((*p).chunk_length).read_unaligned();
    let offset = std::ptr::addr_of!((*p).chunk_offset).read_unaligned();
    if owned == 0
        || !(0..=len).contains(&offset)
        || std::ptr::addr_of!((*p).native_start).read_unaligned() != 0
        || std::ptr::addr_of!((*p).native_limit).read_unaligned() != len as i64
        || std::ptr::addr_of!((*p).indexing_limit).read_unaligned() != len
    {
        return Err(U_UNSUPPORTED_ERROR);
    }
    let seek = icu_sym!(
        "utext_setNativeIndex",
        unsafe extern "C" fn(*mut c_void, i64)
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    let mut err = 0;
    let ptr = open(null_mut(), owned as *const u16, len as i64, &mut err);
    if ptr.is_null() {
        return Err(if u_failure(err) {
            err
        } else {
            U_MEMORY_ALLOCATION_ERROR
        });
    }
    let view = NativeText(ptr as usize);
    if u_failure(err) {
        return Err(err);
    }
    seek(ptr, offset as i64);
    Ok(Some(view))
}

struct Backing {
    _allocation: TextPin,
    // Reopening a single guest string produces distinct aligned buffers.
    // ICU equality still compares the original storage identity and position.
    source: Option<(usize, bool)>,
}

struct TextProvider {
    host: Arc<NativeText>,
    backing: Arc<Backing>,
}

impl TextProvider {
    unsafe fn new(ptr: *mut c_void, backing: Option<Arc<Backing>>, err: i32) -> Outcome<Self> {
        if ptr.is_null() {
            return Err(if u_failure(err) {
                err
            } else {
                U_MEMORY_ALLOCATION_ERROR
            });
        }
        let host = Arc::new(NativeText(ptr as usize));
        if u_failure(err) {
            return Err(err);
        }
        // Deep clones and regex-generated text own their data. A later
        // shallow clone must prolong the lifetime of this provider itself.
        if let Some(backing) = backing {
            return Ok(Self { host, backing });
        }
        let view = owned_uchar_view(ptr)?.map(Arc::new);
        let backing = Arc::new(Backing {
            _allocation: host.clone(),
            source: None,
        });
        Ok(Self {
            host: view.unwrap_or(host),
            backing,
        })
    }

    fn ptr(&self) -> *mut c_void {
        self.host.ptr()
    }

    unsafe fn position(&self) -> i64 {
        icu_sym!(
            "utext_getNativeIndex",
            unsafe extern "C" fn(*const c_void) -> i64
        )
        .map_or(0, |f| f(self.ptr()))
    }

    unsafe fn ensure_writable(&self) -> Outcome<()> {
        let writable = icu_sym!(
            "utext_isWritable",
            unsafe extern "C" fn(*const c_void) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        if writable(self.ptr()) == 0 {
            return Err(U_NO_WRITE_PERMISSION);
        }
        // ICU forbids mutations while shallow clones refer to this storage.
        if Arc::strong_count(&self.backing) > 1 {
            return Err(U_INVALID_STATE_ERROR);
        }
        Ok(())
    }

    unsafe fn duplicate(&self, deep: i8, read_only: i8, err: &mut i32) -> Outcome<Self> {
        let copy = icu_sym!(
            "utext_clone",
            unsafe extern "C" fn(*mut c_void, *const c_void, i8, i8, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let permissions = if deep != 0 { 0 } else { read_only };
        let ptr = copy(null_mut(), self.ptr(), deep, permissions, err);
        let result = Self::new(ptr, (deep == 0).then(|| self.backing.clone()), *err)?;
        if deep != 0 {
            let writable = icu_sym!(
                "utext_isWritable",
                unsafe extern "C" fn(*const c_void) -> i8
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            if writable(result.ptr()) != 0 {
                // Deep-cloned mutable UnicodeString providers can also
                // retain the previous object's active chunk. A zero-length
                // edit refreshes that view from the new owner. Restore the
                // source position and only then apply the read-only flag.
                let replace = icu_sym!(
                    "utext_replace",
                    unsafe extern "C" fn(*mut c_void, i64, i64, *const u16, i32, *mut i32) -> i32
                )
                .ok_or(U_UNSUPPORTED_ERROR)?;
                let seek = icu_sym!(
                    "utext_setNativeIndex",
                    unsafe extern "C" fn(*mut c_void, i64)
                )
                .ok_or(U_UNSUPPORTED_ERROR)?;
                replace(result.ptr(), 0, 0, &0, 0, err);
                if u_failure(*err) {
                    return Err(*err);
                }
                seek(result.ptr(), self.position());
                if read_only != 0 {
                    let freeze = icu_sym!("utext_freeze", unsafe extern "C" fn(*mut c_void))
                        .ok_or(U_UNSUPPORTED_ERROR)?;
                    freeze(result.ptr());
                }
            }
        }
        Ok(result)
    }
}

enum TextContent {
    Native(TextProvider),
    // Guest-created provider objects retain their own dispatch table. Only
    // their storage and close callback are managed here. Passing an unknown
    // provider into native ICU is never safe.
    Setup { extra: Vec<u128>, size: i32 },
}

struct TextSlot {
    content: TextContent,
    // None for a caller-supplied UTEXT_INITIALIZER, including an unaligned one.
    allocation: Option<Box<TextView>>,
    // uregex_patternUText returns a view owned by the expression.
    borrowed: bool,
}

impl TextSlot {
    fn native(&self) -> Outcome<&TextProvider> {
        match &self.content {
            TextContent::Native(t) => Ok(t),
            TextContent::Setup { .. } => Err(U_UNSUPPORTED_ERROR),
        }
    }

    unsafe fn refresh(&mut self, key: usize) -> Outcome<()> {
        let mut view = TextView::empty();
        view.flags = 4 | i32::from(self.allocation.is_some());
        match &mut self.content {
            TextContent::Native(t) => {
                let position = t.position();
                let host = t.ptr().cast::<TextView>();
                view.properties = std::ptr::addr_of!((*host).properties).read_unaligned();
                view.native_start = position;
                view.native_limit = position;
            }
            TextContent::Setup { extra, size } => {
                if *size != 0 {
                    view.flags |= 2; // separately allocated pExtra
                    view.extra = extra.as_mut_ptr() as usize;
                    view.extra_size = *size;
                }
            }
        }
        if let Some(owned) = &mut self.allocation {
            **owned = view;
        } else {
            // The caller may have supplied a stack object. A guest callback
            // may have removed its mapping while ICU was working.
            let target = key as *mut TextView;
            output(target, 1)?;
            target.write_unaligned(view);
        }
        Ok(())
    }

    unsafe fn close_provider(&self, key: usize) {
        if !matches!(self.content, TextContent::Setup { .. }) {
            return;
        }
        // UTextFuncs starts with four 32-bit words followed by clone,
        // nativeLength, access, extract, replace, copy, two maps, then close.
        const CLOSE: usize = 16 + 8 * std::mem::size_of::<usize>();
        const REQUIRED: usize = CLOSE + std::mem::size_of::<usize>();
        let view = key as *const TextView;
        if !text_span(view, 1, false) {
            return;
        }
        let table = std::ptr::addr_of!((*view).functions).read_unaligned() as *const u8;
        if !text_span(table, REQUIRED, false)
            || table.cast::<i32>().read_unaligned() < REQUIRED as i32
        {
            return;
        }
        let callback = table.add(CLOSE).cast::<usize>().read_unaligned();
        if valid_callback(callback) {
            crate::call_guest8(callback, key as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

fn texts() -> &'static Objects<TextSlot> {
    static MAP: OnceLock<Objects<TextSlot>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn with_text<R>(
    ut: *const c_void,
    op: impl FnOnce(&TextProvider) -> Outcome<R>,
) -> Outcome<R> {
    let key = ut as usize;
    access(texts(), key, |slot| {
        let result = op(slot.native()?);
        slot.refresh(key)?;
        result
    })
}

unsafe fn install_slot(
    dest: *mut c_void,
    mut content: TextContent,
    borrowed: bool,
) -> Outcome<*mut c_void> {
    let (key, allocation) = if dest.is_null() {
        let mut view = Box::new(TextView::empty());
        (std::ptr::from_mut(&mut *view) as usize, Some(view))
    } else {
        let key = dest as usize;
        let previous = {
            let mut map = texts().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get_mut(&key) {
                let slot = existing.as_ref().ok_or(U_INVALID_STATE_ERROR)?;
                if slot.borrowed {
                    return Err(U_NO_WRITE_PERMISSION);
                }
                existing.take()
            } else {
                let p = dest.cast::<TextView>();
                output(p, 1)?;
                require(
                    std::ptr::addr_of!((*p).magic).read_unaligned() == UTEXT_MAGIC
                        && std::ptr::addr_of!((*p).size).read_unaligned()
                            >= std::mem::size_of::<TextView>() as i32
                        && std::ptr::addr_of!((*p).flags).read_unaligned() == 0,
                )?;
                map.insert(key, None);
                None
            }
        };
        let allocation = if let Some(mut old) = previous {
            // The old provider and pExtra must remain live throughout
            // close, with no map lock held during a guest callback.
            old.close_provider(key);
            if let (
                TextContent::Setup { extra, size },
                TextContent::Setup {
                    size: requested, ..
                },
            ) = (&mut old.content, &content)
            {
                if *size >= *requested {
                    extra.fill(0);
                    content = old.content;
                }
            }
            old.allocation
        } else {
            None
        };
        (key, allocation)
    };
    let mut slot = TextSlot {
        content,
        allocation,
        borrowed,
    };
    if let Err(code) = slot.refresh(key) {
        texts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        return Err(code);
    }
    texts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, Some(slot));
    Ok(key as *mut c_void)
}

unsafe fn install_text(
    dest: *mut c_void,
    provider: TextProvider,
    borrowed: bool,
) -> Outcome<*mut c_void> {
    install_slot(dest, TextContent::Native(provider), borrowed)
}

// utext_setup propagates a caller-provided destination on a bad
// initializer. Never echo an inaccessible pointer or install it in the map.
unsafe fn setup_result(
    dest: *mut c_void,
    result: Outcome<*mut c_void>,
    err: &mut i32,
) -> Outcome<*mut c_void> {
    if matches!(result, Err(U_ILLEGAL_ARGUMENT_ERROR))
        && text_span(dest.cast::<TextView>(), 1, true)
    {
        *err = U_ILLEGAL_ARGUMENT_ERROR;
        return Ok(dest);
    }
    result
}

// Setup, clone and the regex text getters preserve the supplied object
// when the caller already has a failing status.
unsafe fn prior_destination(dest: *mut c_void, status: *mut i32) -> *mut c_void {
    if !dest.is_null() && text_span(status, 1, true) && u_failure(read_err(status)) {
        dest
    } else {
        null_mut()
    }
}

pub unsafe extern "win64" fn utext_setup(
    ut: *mut c_void,
    extra_space: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, prior_destination(ut, status), |err| {
        let size = extra_space.max(0);
        if !ut.is_null() {
            let view = ut.cast::<TextView>();
            output(view, 1)?;
            if std::ptr::addr_of!((*view).magic).read_unaligned() != UTEXT_MAGIC {
                *err = U_ILLEGAL_ARGUMENT_ERROR;
                return Ok(ut);
            }
        }
        if ut.is_null()
            && size
                .checked_add(std::mem::size_of::<TextView>() as i32)
                .is_none()
        {
            return Err(U_MEMORY_ALLOCATION_ERROR);
        }
        let extra = allocated((size as usize).div_ceil(16), 0u128)?;
        setup_result(
            ut,
            install_slot(ut, TextContent::Setup { extra, size }, false),
            err,
        )
    })
}

unsafe fn input64<T: Copy + PartialEq + Default>(s: *const T, length: i64) -> Outcome<Vec<T>> {
    // These two providers use signed 32-bit lengths despite the public
    // 64-bit API. They both accept a null source for an empty string.
    let n = i32::try_from(length).map_err(|_| U_ILLEGAL_ARGUMENT_ERROR)?;
    if n == 0 && s.is_null() {
        return Ok(vec![T::default()]);
    }
    terminated(s, n)
}

pub unsafe extern "win64" fn utext_openUTF8(
    ut: *mut c_void,
    s: *const c_char,
    length: i64,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let f = icu_sym!(
            "utext_openUTF8",
            unsafe extern "C" fn(*mut c_void, *const c_char, i64, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let data = Arc::new(input64(s, length)?);
        let ptr = f(null_mut(), data.as_ptr(), length, err);
        let backing = Arc::new(Backing {
            _allocation: data,
            source: Some((s as usize, false)),
        });
        let provider = TextProvider::new(ptr, Some(backing), *err)?;
        setup_result(ut, install_text(ut, provider, false), err)
    })
}

pub unsafe extern "win64" fn utext_openUChars(
    ut: *mut c_void,
    s: *const u16,
    length: i64,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let f = icu_sym!(
            "utext_openUChars",
            unsafe extern "C" fn(*mut c_void, *const u16, i64, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let data = Arc::new(input64(s, length)?);
        let ptr = f(null_mut(), data.as_ptr(), length, err);
        let backing = Arc::new(Backing {
            _allocation: data,
            source: Some((s as usize, true)),
        });
        let provider = TextProvider::new(ptr, Some(backing), *err)?;
        setup_result(ut, install_text(ut, provider, false), err)
    })
}

pub unsafe extern "win64" fn utext_close(ut: *mut c_void) -> *mut c_void {
    let key = ut as usize;
    let slot = {
        let mut map = texts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&key) else {
            return ut;
        };
        if entry.as_ref().is_none_or(|s| s.borrowed) {
            return ut;
        }
        entry.take()
    };
    let Some(slot) = slot else { return ut };
    slot.close_provider(key);
    let ret = if slot.allocation.is_none() {
        if text_span(ut.cast::<TextView>(), 1, true) {
            ut.cast::<TextView>().write_unaligned(TextView::empty());
        }
        ut
    } else {
        null_mut()
    };
    texts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    ret
}

pub unsafe extern "win64" fn utext_clone(
    dest: *mut c_void,
    src: *const c_void,
    deep: i8,
    read_only: i8,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, prior_destination(dest, status), |err| {
        if dest.cast_const() == src {
            return Err(U_ILLEGAL_ARGUMENT_ERROR);
        }
        let copy = with_text(src, |provider| provider.duplicate(deep, read_only, err))?;
        setup_result(dest, install_text(dest, copy, false), err)
    })
}

pub unsafe extern "win64" fn utext_equals(a: *const c_void, b: *const c_void) -> i8 {
    with_text(a, |lhs| {
        if a == b {
            return Ok(1);
        }
        with_text(b, |rhs| {
            if let Some(source) = lhs.backing.source {
                if rhs.backing.source == Some(source) {
                    return Ok(i8::from(lhs.position() == rhs.position()));
                }
            }
            let f = icu_sym!(
                "utext_equals",
                unsafe extern "C" fn(*const c_void, *const c_void) -> i8
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            Ok(f(lhs.ptr(), rhs.ptr()))
        })
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn utext_getNativeIndex(ut: *const c_void) -> i64 {
    with_text(ut, |t| Ok(t.position())).unwrap_or(0)
}

pub unsafe extern "win64" fn utext_setNativeIndex(ut: *mut c_void, index: i64) {
    let _ = with_text(ut, |t| {
        let f = icu_sym!(
            "utext_setNativeIndex",
            unsafe extern "C" fn(*mut c_void, i64)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr(), index))
    });
}

pub unsafe extern "win64" fn utext_getPreviousNativeIndex(ut: *mut c_void) -> i64 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_getPreviousNativeIndex",
            unsafe extern "C" fn(*mut c_void) -> i64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn utext_nativeLength(ut: *mut c_void) -> i64 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_nativeLength",
            unsafe extern "C" fn(*mut c_void) -> i64
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn utext_isLengthExpensive(ut: *const c_void) -> i8 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_isLengthExpensive",
            unsafe extern "C" fn(*const c_void) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn utext_isWritable(ut: *const c_void) -> i8 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_isWritable",
            unsafe extern "C" fn(*const c_void) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn utext_hasMetaData(ut: *const c_void) -> i8 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_hasMetaData",
            unsafe extern "C" fn(*const c_void) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn utext_moveIndex32(ut: *mut c_void, delta: i32) -> i8 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_moveIndex32",
            unsafe extern "C" fn(*mut c_void, i32) -> i8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr(), delta))
    })
    .unwrap_or(0)
}

pub unsafe extern "win64" fn utext_current32(ut: *mut c_void) -> i32 {
    with_text(ut, |t| {
        let f = icu_sym!("utext_current32", unsafe extern "C" fn(*mut c_void) -> i32)
            .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn utext_next32(ut: *mut c_void) -> i32 {
    with_text(ut, |t| {
        let f = icu_sym!("utext_next32", unsafe extern "C" fn(*mut c_void) -> i32)
            .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn utext_previous32(ut: *mut c_void) -> i32 {
    with_text(ut, |t| {
        let f = icu_sym!("utext_previous32", unsafe extern "C" fn(*mut c_void) -> i32)
            .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn utext_char32At(ut: *mut c_void, index: i64) -> i32 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_char32At",
            unsafe extern "C" fn(*mut c_void, i64) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr(), index))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn utext_next32From(ut: *mut c_void, index: i64) -> i32 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_next32From",
            unsafe extern "C" fn(*mut c_void, i64) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr(), index))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn utext_previous32From(ut: *mut c_void, index: i64) -> i32 {
    with_text(ut, |t| {
        let f = icu_sym!(
            "utext_previous32From",
            unsafe extern "C" fn(*mut c_void, i64) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr(), index))
    })
    .unwrap_or(-1)
}

pub unsafe extern "win64" fn utext_extract(
    ut: *mut c_void,
    start: i64,
    limit: i64,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        with_text(ut, |t| {
            let f = icu_sym!(
                "utext_extract",
                unsafe extern "C" fn(*mut c_void, i64, i64, *mut u16, i32, *mut i32) -> i32
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            // The UTF-8 provider can initially have an unknown native limit.
            // Resolve it before extracting into a short preflight buffer.
            let length = icu_sym!(
                "utext_nativeLength",
                unsafe extern "C" fn(*mut c_void) -> i64
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            length(t.ptr());
            wide_result(dest, capacity, err, |buf, e| {
                f(t.ptr(), start, limit, buf, capacity, e)
            })
        })
    })
}

pub unsafe extern "win64" fn utext_freeze(ut: *mut c_void) {
    let _ = with_text(ut, |t| {
        let f = icu_sym!("utext_freeze", unsafe extern "C" fn(*mut c_void))
            .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(f(t.ptr()))
    });
}

pub unsafe extern "win64" fn utext_replace(
    ut: *mut c_void,
    start: i64,
    limit: i64,
    replacement: *const u16,
    length: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        with_text(ut, |t| {
            t.ensure_writable()?;
            let f = icu_sym!(
                "utext_replace",
                unsafe extern "C" fn(*mut c_void, i64, i64, *const u16, i32, *mut i32) -> i32
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            let data = if length == 0 {
                vec![0]
            } else {
                terminated(replacement, length)?
            };
            Ok(f(t.ptr(), start, limit, data.as_ptr(), length, err))
        })
    })
}

pub unsafe extern "win64" fn utext_copy(
    ut: *mut c_void,
    start: i64,
    limit: i64,
    destination: i64,
    move_text: i8,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        with_text(ut, |t| {
            t.ensure_writable()?;
            let f = icu_sym!(
                "utext_copy",
                unsafe extern "C" fn(*mut c_void, i64, i64, i64, i8, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            Ok(f(t.ptr(), start, limit, destination, move_text, err))
        })
    })
}

type SetText = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut i32);

unsafe fn set_break_text(bi: *mut c_void, ut: *mut c_void, status: *mut i32, set: Option<SetText>) {
    with_status(status, (), |err| {
        with_text(ut, |text| {
            let f = set.ok_or(U_UNSUPPORTED_ERROR)?;
            let mut registry = ubrk_registry().lock().unwrap_or_else(|e| e.into_inner());
            let record = registry
                .get_mut(&(bi as usize))
                .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
            let BreakHandle::Native {
                ptr,
                _pinned_text,
                _pinned_utext,
                ..
            } = record
            else {
                return Err(U_UNSUPPORTED_ERROR);
            };
            f(*ptr, text.ptr(), err);
            if !u_failure(*err) {
                *_pinned_text = Arc::new(Vec::new());
                *_pinned_utext = Some(text.backing.clone());
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn ubrk_setUText(bi: *mut c_void, ut: *mut c_void, status: *mut i32) {
    set_break_text(bi, ut, status, icu_sym!("ubrk_setUText", SetText))
}

pub unsafe extern "win64" fn ubrk_refreshUText(bi: *mut c_void, ut: *mut c_void, status: *mut i32) {
    set_break_text(bi, ut, status, icu_sym!("ubrk_refreshUText", SetText))
}

// URegularExpression --------------------------------------------------------

#[derive(Default)]
struct Callback {
    guest: usize,
    context: usize,
}

struct Matcher {
    host: usize,
    subject: Option<Arc<Backing>>,
    original_text: Option<usize>,
    // The C facade caches its UTF-16 pointer even after refreshUText
    // switches the underlying matcher to a new provider.
    cached_text: Option<Arc<Backing>>,
    pattern_view: Option<usize>,
    progress: Arc<Callback>,
    on_match: Arc<Callback>,
}

impl Matcher {
    fn ptr(&self) -> *mut c_void {
        self.host as *mut c_void
    }
}

impl Drop for Matcher {
    fn drop(&mut self) {
        if let Some(key) = self.pattern_view {
            texts()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
        if let Some(close) = icu_sym!("uregex_close", unsafe extern "C" fn(*mut c_void)) {
            unsafe { close(self.ptr()) };
        }
    }
}

fn matchers() -> &'static Objects<Matcher> {
    static MAP: OnceLock<Objects<Matcher>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn add_matcher(p: *mut c_void, err: i32) -> Outcome<*mut c_void> {
    if p.is_null() {
        return Err(if u_failure(err) {
            err
        } else {
            U_MEMORY_ALLOCATION_ERROR
        });
    }
    let handle = Matcher {
        host: p as usize,
        subject: None,
        original_text: None,
        cached_text: None,
        pattern_view: None,
        progress: Arc::default(),
        on_match: Arc::default(),
    };
    if u_failure(err) {
        return Err(err);
    }
    let key = next_fallback_handle();
    matchers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key as usize, Some(handle));
    Ok(key)
}

unsafe fn with_matcher<R>(
    re: *const c_void,
    status: *mut i32,
    failure: R,
    op: impl FnOnce(&mut Matcher, &mut i32) -> Outcome<R>,
) -> R {
    with_status(status, failure, |err| {
        access(matchers(), re as usize, |m| op(m, err))
    })
}

pub unsafe extern "win64" fn uregex_open(
    pattern: *const u16,
    length: i32,
    flags: u32,
    detail: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let f = icu_sym!(
            "uregex_open",
            unsafe extern "C" fn(*const u16, i32, u32, *mut UParseError, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let data = terminated(pattern, length)?;
        let ptr = parse(detail, err, |pe, e| f(data.as_ptr(), length, flags, pe, e))?;
        add_matcher(ptr, *err)
    })
}

pub unsafe extern "win64" fn uregex_openC(
    pattern: *const c_char,
    flags: u32,
    detail: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let f = icu_sym!(
            "uregex_openC",
            unsafe extern "C" fn(*const c_char, u32, *mut UParseError, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let data = terminated(pattern, -1)?;
        let ptr = parse(detail, err, |pe, e| f(data.as_ptr(), flags, pe, e))?;
        add_matcher(ptr, *err)
    })
}

pub unsafe extern "win64" fn uregex_openUText(
    pattern: *mut c_void,
    flags: u32,
    detail: *mut UParseError,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let f = icu_sym!(
            "uregex_openUText",
            unsafe extern "C" fn(*mut c_void, u32, *mut UParseError, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let ptr = with_text(pattern, |t| {
            parse(detail, err, |pe, e| f(t.ptr(), flags, pe, e))
        })?;
        add_matcher(ptr, *err)
    })
}

pub unsafe extern "win64" fn uregex_close(re: *mut c_void) {
    let removed = matchers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(re as usize));
    drop(removed);
}

pub unsafe extern "win64" fn uregex_clone(re: *const c_void, status: *mut i32) -> *mut c_void {
    with_matcher(re, status, null_mut(), |m, err| {
        // ICU clones the compiled pattern and flags, not match state,
        // callbacks, or the subject string.
        let f = icu_sym!(
            "uregex_clone",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        add_matcher(f(m.ptr(), err), *err)
    })
}

pub unsafe extern "win64" fn uregex_pattern(
    re: *const c_void,
    length: *mut i32,
    status: *mut i32,
) -> *const u16 {
    with_matcher(re, status, null(), |m, err| {
        optional_output(length)?;
        let f = icu_sym!(
            "uregex_pattern",
            unsafe extern "C" fn(*const c_void, *mut i32, *mut i32) -> *const u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut n = 0;
        let pattern = f(m.ptr(), &mut n, err);
        if !u_failure(*err) && !length.is_null() {
            length.write_unaligned(n);
        }
        Ok(pattern)
    })
}

pub unsafe extern "win64" fn uregex_patternUText(
    re: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_matcher(re, status, null_mut(), |m, err| {
        if let Some(key) = m.pattern_view {
            return Ok(key as *mut c_void);
        }
        let get = icu_sym!(
            "uregex_patternUText",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let copy = icu_sym!(
            "utext_clone",
            unsafe extern "C" fn(*mut c_void, *const c_void, i8, i8, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let pattern = get(m.ptr(), err);
        if u_failure(*err) || pattern.is_null() {
            return Ok(null_mut());
        }
        // Keep an independent, read-only provider so a shallow clone made
        // by the guest can remain pinned beyond the expression's lifetime.
        let own = copy(null_mut(), pattern, 1, 1, err);
        let view = install_text(null_mut(), TextProvider::new(own, None, *err)?, true)?;
        m.pattern_view = Some(view as usize);
        Ok(view)
    })
}

pub unsafe extern "win64" fn uregex_setText(
    re: *mut c_void,
    text: *const u16,
    length: i32,
    status: *mut i32,
) {
    with_matcher(re, status, (), |m, err| {
        let f = icu_sym!(
            "uregex_setText",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let data = Arc::new(terminated(text, length)?);
        f(m.ptr(), data.as_ptr(), length, err);
        if !u_failure(*err) {
            m.subject = Some(Arc::new(Backing {
                _allocation: data,
                source: Some((text as usize, true)),
            }));
            m.original_text = Some(text as usize);
            m.cached_text = m.subject.clone();
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn uregex_getText(
    re: *mut c_void,
    length: *mut i32,
    status: *mut i32,
) -> *const u16 {
    with_matcher(re, status, null(), |m, err| {
        optional_output(length)?;
        let f = icu_sym!(
            "uregex_getText",
            unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> *const u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut n = 0;
        let text = f(m.ptr(), &mut n, err);
        if u_failure(*err) {
            return Ok(null());
        }
        if !length.is_null() {
            length.write_unaligned(n);
        }
        if m.cached_text.is_none() {
            m.cached_text = m.subject.clone();
        }
        // ICU returns the original pointer when setText, not setUText,
        // provided the subject. The matcher itself uses the aligned copy.
        Ok(m.original_text.map_or(text, |p| p as *const u16))
    })
}

unsafe fn set_subject(
    re: *mut c_void,
    ut: *mut c_void,
    status: *mut i32,
    set: Option<SetText>,
    refresh: bool,
) {
    with_matcher(re, status, (), |m, err| {
        let f = set.ok_or(U_UNSUPPORTED_ERROR)?;
        with_text(ut, |t| {
            f(m.ptr(), t.ptr(), err);
            if !u_failure(*err) {
                m.subject = Some(t.backing.clone());
                m.original_text = None;
                if !refresh {
                    m.cached_text = None;
                }
            }
            Ok(())
        })
    })
}

pub unsafe extern "win64" fn uregex_setUText(re: *mut c_void, ut: *mut c_void, status: *mut i32) {
    set_subject(re, ut, status, icu_sym!("uregex_setUText", SetText), false)
}

pub unsafe extern "win64" fn uregex_refreshUText(
    re: *mut c_void,
    ut: *mut c_void,
    status: *mut i32,
) {
    set_subject(
        re,
        ut,
        status,
        icu_sym!("uregex_refreshUText", SetText),
        true,
    )
}

// Keep the signed widths from include/icu.h. Wine's .spec uses "long"
// placeholders even for several int64_t parameters, including start indices.
// Each call site below names the exact native type, including constness.
macro_rules! re_op {
    ($name:literal, $re:expr, $status:expr, $fail:expr, $handle:ty $(, $arg:ident : $ty:ty)* => $ret:ty) => {
        with_matcher($re, $status, $fail, |m, err| {
            let f = icu_sym!(
                $name, unsafe extern "C" fn($handle, $($ty,)* *mut i32) -> $ret
            ).ok_or(U_UNSUPPORTED_ERROR)?;
            Ok(f(m.ptr(), $($arg,)* err))
        })
    };
}

pub unsafe extern "win64" fn uregex_flags(re: *const c_void, status: *mut i32) -> i32 {
    re_op!("uregex_flags", re, status, 0, *const c_void => i32)
}

pub unsafe extern "win64" fn uregex_matches(re: *mut c_void, start: i32, status: *mut i32) -> i8 {
    re_op!("uregex_matches", re, status, 0, *mut c_void, start: i32 => i8)
}

pub unsafe extern "win64" fn uregex_matches64(re: *mut c_void, start: i64, status: *mut i32) -> i8 {
    re_op!("uregex_matches64", re, status, 0, *mut c_void, start: i64 => i8)
}

pub unsafe extern "win64" fn uregex_lookingAt(re: *mut c_void, start: i32, status: *mut i32) -> i8 {
    re_op!("uregex_lookingAt", re, status, 0, *mut c_void, start: i32 => i8)
}

pub unsafe extern "win64" fn uregex_lookingAt64(
    re: *mut c_void,
    start: i64,
    status: *mut i32,
) -> i8 {
    re_op!("uregex_lookingAt64", re, status, 0, *mut c_void, start: i64 => i8)
}

pub unsafe extern "win64" fn uregex_find(re: *mut c_void, start: i32, status: *mut i32) -> i8 {
    re_op!("uregex_find", re, status, 0, *mut c_void, start: i32 => i8)
}

pub unsafe extern "win64" fn uregex_find64(re: *mut c_void, start: i64, status: *mut i32) -> i8 {
    re_op!("uregex_find64", re, status, 0, *mut c_void, start: i64 => i8)
}

pub unsafe extern "win64" fn uregex_findNext(re: *mut c_void, status: *mut i32) -> i8 {
    re_op!("uregex_findNext", re, status, 0, *mut c_void => i8)
}

pub unsafe extern "win64" fn uregex_groupCount(re: *mut c_void, status: *mut i32) -> i32 {
    re_op!("uregex_groupCount", re, status, 0, *mut c_void => i32)
}

pub unsafe extern "win64" fn uregex_start(re: *mut c_void, group: i32, status: *mut i32) -> i32 {
    re_op!("uregex_start", re, status, 0, *mut c_void, group: i32 => i32)
}

pub unsafe extern "win64" fn uregex_start64(re: *mut c_void, group: i32, status: *mut i32) -> i64 {
    re_op!("uregex_start64", re, status, 0, *mut c_void, group: i32 => i64)
}

pub unsafe extern "win64" fn uregex_end(re: *mut c_void, group: i32, status: *mut i32) -> i32 {
    re_op!("uregex_end", re, status, 0, *mut c_void, group: i32 => i32)
}

pub unsafe extern "win64" fn uregex_end64(re: *mut c_void, group: i32, status: *mut i32) -> i64 {
    re_op!("uregex_end64", re, status, 0, *mut c_void, group: i32 => i64)
}

pub unsafe extern "win64" fn uregex_reset(re: *mut c_void, index: i32, status: *mut i32) {
    re_op!("uregex_reset", re, status, (), *mut c_void, index: i32 => ())
}

pub unsafe extern "win64" fn uregex_reset64(re: *mut c_void, index: i64, status: *mut i32) {
    re_op!("uregex_reset64", re, status, (), *mut c_void, index: i64 => ())
}

pub unsafe extern "win64" fn uregex_setRegion(
    re: *mut c_void,
    start: i32,
    limit: i32,
    status: *mut i32,
) {
    re_op!("uregex_setRegion", re, status, (), *mut c_void, start: i32, limit: i32 => ())
}

pub unsafe extern "win64" fn uregex_setRegion64(
    re: *mut c_void,
    start: i64,
    limit: i64,
    status: *mut i32,
) {
    re_op!("uregex_setRegion64", re, status, (), *mut c_void, start: i64, limit: i64 => ())
}

pub unsafe extern "win64" fn uregex_setRegionAndStart(
    re: *mut c_void,
    start: i64,
    limit: i64,
    index: i64,
    status: *mut i32,
) {
    re_op!("uregex_setRegionAndStart", re, status, (), *mut c_void, start: i64, limit: i64, index: i64 => ())
}

pub unsafe extern "win64" fn uregex_regionStart(re: *const c_void, status: *mut i32) -> i32 {
    re_op!("uregex_regionStart", re, status, 0, *const c_void => i32)
}

pub unsafe extern "win64" fn uregex_regionEnd(re: *const c_void, status: *mut i32) -> i32 {
    re_op!("uregex_regionEnd", re, status, 0, *const c_void => i32)
}

pub unsafe extern "win64" fn uregex_regionStart64(re: *const c_void, status: *mut i32) -> i64 {
    re_op!("uregex_regionStart64", re, status, 0, *const c_void => i64)
}

pub unsafe extern "win64" fn uregex_regionEnd64(re: *const c_void, status: *mut i32) -> i64 {
    re_op!("uregex_regionEnd64", re, status, 0, *const c_void => i64)
}

pub unsafe extern "win64" fn uregex_hasTransparentBounds(
    re: *const c_void,
    status: *mut i32,
) -> i8 {
    re_op!("uregex_hasTransparentBounds", re, status, 0, *const c_void => i8)
}

pub unsafe extern "win64" fn uregex_hasAnchoringBounds(re: *const c_void, status: *mut i32) -> i8 {
    re_op!("uregex_hasAnchoringBounds", re, status, 0, *const c_void => i8)
}

pub unsafe extern "win64" fn uregex_useTransparentBounds(
    re: *mut c_void,
    value: i8,
    status: *mut i32,
) {
    re_op!("uregex_useTransparentBounds", re, status, (), *mut c_void, value: i8 => ())
}

pub unsafe extern "win64" fn uregex_useAnchoringBounds(
    re: *mut c_void,
    value: i8,
    status: *mut i32,
) {
    re_op!("uregex_useAnchoringBounds", re, status, (), *mut c_void, value: i8 => ())
}

pub unsafe extern "win64" fn uregex_hitEnd(re: *const c_void, status: *mut i32) -> i8 {
    re_op!("uregex_hitEnd", re, status, 0, *const c_void => i8)
}

pub unsafe extern "win64" fn uregex_requireEnd(re: *const c_void, status: *mut i32) -> i8 {
    re_op!("uregex_requireEnd", re, status, 0, *const c_void => i8)
}

pub unsafe extern "win64" fn uregex_setTimeLimit(re: *mut c_void, limit: i32, status: *mut i32) {
    re_op!("uregex_setTimeLimit", re, status, (), *mut c_void, limit: i32 => ())
}

pub unsafe extern "win64" fn uregex_getTimeLimit(re: *const c_void, status: *mut i32) -> i32 {
    re_op!("uregex_getTimeLimit", re, status, 0, *const c_void => i32)
}

pub unsafe extern "win64" fn uregex_setStackLimit(re: *mut c_void, limit: i32, status: *mut i32) {
    re_op!("uregex_setStackLimit", re, status, (), *mut c_void, limit: i32 => ())
}

pub unsafe extern "win64" fn uregex_getStackLimit(re: *const c_void, status: *mut i32) -> i32 {
    re_op!("uregex_getStackLimit", re, status, 0, *const c_void => i32)
}

pub unsafe extern "win64" fn uregex_groupNumberFromCName(
    re: *mut c_void,
    name: *const c_char,
    length: i32,
    status: *mut i32,
) -> i32 {
    with_matcher(re, status, 0, |m, err| {
        let f = icu_sym!(
            "uregex_groupNumberFromCName",
            unsafe extern "C" fn(*mut c_void, *const c_char, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let data = terminated(name, length)?;
        Ok(f(m.ptr(), data.as_ptr(), length, err))
    })
}

pub unsafe extern "win64" fn uregex_groupNumberFromName(
    re: *mut c_void,
    name: *const u16,
    length: i32,
    status: *mut i32,
) -> i32 {
    with_matcher(re, status, 0, |m, err| {
        let f = icu_sym!(
            "uregex_groupNumberFromName",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let data = terminated(name, length)?;
        Ok(f(m.ptr(), data.as_ptr(), length, err))
    })
}

pub unsafe extern "win64" fn uregex_group(
    re: *mut c_void,
    group: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_matcher(re, status, 0, |m, err| {
        let f = icu_sym!(
            "uregex_group",
            unsafe extern "C" fn(*mut c_void, i32, *mut u16, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        wide_result(dest, capacity, err, |buf, e| {
            f(m.ptr(), group, buf, capacity, e)
        })
    })
}

type Replace = unsafe extern "C" fn(*mut c_void, *const u16, i32, *mut u16, i32, *mut i32) -> i32;

unsafe fn replace(
    re: *mut c_void,
    replacement: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
    replace_fn: Option<Replace>,
) -> i32 {
    with_matcher(re, status, 0, |m, err| {
        let f = replace_fn.ok_or(U_UNSUPPORTED_ERROR)?;
        let data = terminated(replacement, length)?;
        wide_result(dest, capacity, err, |out, e| {
            f(m.ptr(), data.as_ptr(), length, out, capacity, e)
        })
    })
}

pub unsafe extern "win64" fn uregex_replaceAll(
    re: *mut c_void,
    replacement: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    replace(
        re,
        replacement,
        length,
        dest,
        capacity,
        status,
        icu_sym!("uregex_replaceAll", Replace),
    )
}

pub unsafe extern "win64" fn uregex_replaceFirst(
    re: *mut c_void,
    replacement: *const u16,
    length: i32,
    dest: *mut u16,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    replace(
        re,
        replacement,
        length,
        dest,
        capacity,
        status,
        icu_sym!("uregex_replaceFirst", Replace),
    )
}

// appendReplacement/appendTail are exceptional among ICU APIs. They keep
// computing the complete preflight length after an earlier buffer overflow.
unsafe fn append(
    re: *mut c_void,
    replacement: Option<(*const u16, i32)>,
    dest: *mut *mut u16,
    capacity: *mut i32,
    status: *mut i32,
) -> i32 {
    if !text_span(status, 1, true) {
        return 0;
    }
    let mut err = read_err(status);
    if u_failure(err) && err != U_BUFFER_OVERFLOW_ERROR {
        return 0;
    }
    let value = access(matchers(), re as usize, |m| {
        output(dest, 1)?;
        output(capacity, 1)?;
        let start = dest.read_unaligned();
        let cap = capacity.read_unaligned();
        let mut available = cap;
        let n = wide_result(start, cap, &mut err, |mut buf, e| {
            if let Some((src, len)) = replacement {
                let Some(f) = icu_sym!(
                    "uregex_appendReplacement",
                    unsafe extern "C" fn(
                        *mut c_void,
                        *const u16,
                        i32,
                        *mut *mut u16,
                        *mut i32,
                        *mut i32,
                    ) -> i32
                ) else {
                    e.write(U_UNSUPPORTED_ERROR);
                    return 0;
                };
                let data = match terminated(src, len) {
                    Ok(data) => data,
                    Err(code) => {
                        e.write(code);
                        return 0;
                    }
                };
                f(m.ptr(), data.as_ptr(), len, &mut buf, &mut available, e)
            } else {
                let Some(f) = icu_sym!(
                    "uregex_appendTail",
                    unsafe extern "C" fn(*mut c_void, *mut *mut u16, *mut i32, *mut i32) -> i32
                ) else {
                    e.write(U_UNSUPPORTED_ERROR);
                    return 0;
                };
                f(m.ptr(), &mut buf, &mut available, e)
            }
        })?;
        if !u_failure(err) || err == U_BUFFER_OVERFLOW_ERROR {
            if !(0..=cap).contains(&available) {
                return Err(U_INTERNAL_PROGRAM_ERROR);
            }
            dest.write_unaligned(start.wrapping_add((cap - available) as usize));
            capacity.write_unaligned(available);
        }
        Ok(n)
    })
    .unwrap_or_else(|code| {
        err = code;
        0
    });
    write_err(status, err);
    value
}

pub unsafe extern "win64" fn uregex_appendReplacement(
    re: *mut c_void,
    replacement: *const u16,
    length: i32,
    dest: *mut *mut u16,
    capacity: *mut i32,
    status: *mut i32,
) -> i32 {
    append(re, Some((replacement, length)), dest, capacity, status)
}

pub unsafe extern "win64" fn uregex_appendTail(
    re: *mut c_void,
    dest: *mut *mut u16,
    capacity: *mut i32,
    status: *mut i32,
) -> i32 {
    append(re, None, dest, capacity, status)
}

pub unsafe extern "win64" fn uregex_split(
    re: *mut c_void,
    dest: *mut u16,
    capacity: i32,
    required: *mut i32,
    fields: *mut *mut u16,
    field_count: i32,
    status: *mut i32,
) -> i32 {
    with_matcher(re, status, 0, |m, err| {
        require(field_count > 0)?;
        output(dest, capacity)?;
        output(fields, field_count)?;
        optional_output(required)?;
        let f = icu_sym!(
            "uregex_split",
            unsafe extern "C" fn(
                *mut c_void,
                *mut u16,
                i32,
                *mut i32,
                *mut *mut u16,
                i32,
                *mut i32,
            ) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let mut buffer = allocated(capacity as usize, 0u16)?;
        let mut pointers = allocated(field_count as usize, null_mut::<u16>())?;
        let mut needed = 0;
        let base = if capacity == 0 {
            null_mut()
        } else {
            buffer.as_mut_ptr()
        };
        let n = f(
            m.ptr(),
            base,
            capacity,
            &mut needed,
            pointers.as_mut_ptr(),
            field_count,
            err,
        );
        if !u_failure(*err) || *err == U_BUFFER_OVERFLOW_ERROR {
            output(dest, capacity)?;
            output(fields, field_count)?;
            optional_output(required)?;
            if !required.is_null() {
                required.write_unaligned(needed);
            }
            for (i, value) in buffer.iter().take(needed.max(0) as usize).enumerate() {
                dest.add(i).write_unaligned(*value);
            }
            for (i, p) in pointers.into_iter().enumerate() {
                // Native split can return positions past its staging buffer
                // on overflow. Only return guest pointers to actual output.
                let offset = (p as usize).wrapping_sub(base as usize);
                let translated = if !p.is_null() && offset < buffer.len() * 2 && offset % 2 == 0 {
                    dest.add(offset / 2)
                } else {
                    null_mut()
                };
                fields.add(i).write_unaligned(translated);
            }
        }
        Ok(n)
    })
}

// A NULL result destination requests a new provider. Other destinations
// must be live, writable objects from the registry. The guest's shadow
// address is never passed as a native UText.
unsafe fn result_text(
    dest: *mut c_void,
    backing: Option<Arc<Backing>>,
    err: &mut i32,
    op: impl FnOnce(*mut c_void, *mut i32) -> *mut c_void,
) -> Outcome<*mut c_void> {
    if dest.is_null() {
        let ptr = op(null_mut(), err);
        return install_text(null_mut(), TextProvider::new(ptr, backing, *err)?, false);
    }
    with_text(dest, |t| {
        // The regex APIs return a supplied destination even when it
        // cannot accept the result. Preserve its contents and the error.
        if let Err(code) = t.ensure_writable() {
            *err = code;
            return Ok(dest);
        }
        let ptr = op(t.ptr(), err);
        if ptr == t.ptr() {
            Ok(dest)
        } else if ptr.is_null() {
            Ok(null_mut())
        } else {
            Err(U_INTERNAL_PROGRAM_ERROR)
        }
    })
}

pub unsafe extern "win64" fn uregex_getUText(
    re: *mut c_void,
    dest: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    with_matcher(re, status, prior_destination(dest, status), |m, err| {
        let f = icu_sym!(
            "uregex_getUText",
            unsafe extern "C" fn(*mut c_void, *mut c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        result_text(dest, m.subject.clone(), err, |target, e| {
            f(m.ptr(), target, e)
        })
    })
}

pub unsafe extern "win64" fn uregex_groupUText(
    re: *mut c_void,
    group: i32,
    dest: *mut c_void,
    group_length: *mut i64,
    status: *mut i32,
) -> *mut c_void {
    with_matcher(re, status, prior_destination(dest, status), |m, err| {
        optional_output(group_length)?;
        let f = icu_sym!(
            "uregex_groupUText",
            unsafe extern "C" fn(*mut c_void, i32, *mut c_void, *mut i64, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        // Unlike getUText this operation replaces the entire provider with
        // a shallow, immutable clone positioned at the capture.
        let mut n = i64::MIN;
        let ptr = f(m.ptr(), group, null_mut(), &mut n, err);
        // A missing subject leaves the length untouched. An invalid
        // capture or a missing match sets it to zero before failing.
        if n != i64::MIN && !group_length.is_null() {
            group_length.write_unaligned(n);
        }
        if u_failure(*err) {
            if ptr.is_null() {
                return Ok(dest);
            }
            // On the no-subject path ICU supplies an owned empty text
            // when called without a destination.
            if !dest.is_null() {
                drop(NativeText(ptr as usize));
                return Ok(dest);
            }
            return install_text(dest, TextProvider::new(ptr, None, U_ZERO_ERROR)?, false);
        }
        let provider = TextProvider::new(ptr, m.subject.clone(), *err)?;
        setup_result(dest, install_text(dest, provider, false), err)
    })
}

type ReplaceText =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut i32) -> *mut c_void;

unsafe fn replace_text(
    re: *mut c_void,
    replacement: *mut c_void,
    dest: *mut c_void,
    status: *mut i32,
    function: Option<ReplaceText>,
) -> *mut c_void {
    with_matcher(re, status, null_mut(), |m, err| {
        let f = function.ok_or(U_UNSUPPORTED_ERROR)?;
        with_text(replacement, |t| {
            result_text(dest, None, err, |target, e| f(m.ptr(), t.ptr(), target, e))
        })
    })
}

pub unsafe extern "win64" fn uregex_replaceAllUText(
    re: *mut c_void,
    replacement: *mut c_void,
    dest: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    replace_text(
        re,
        replacement,
        dest,
        status,
        icu_sym!("uregex_replaceAllUText", ReplaceText),
    )
}

pub unsafe extern "win64" fn uregex_replaceFirstUText(
    re: *mut c_void,
    replacement: *mut c_void,
    dest: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    replace_text(
        re,
        replacement,
        dest,
        status,
        icu_sym!("uregex_replaceFirstUText", ReplaceText),
    )
}

pub unsafe extern "win64" fn uregex_appendReplacementUText(
    re: *mut c_void,
    replacement: *mut c_void,
    dest: *mut c_void,
    status: *mut i32,
) {
    with_matcher(re, status, (), |m, err| {
        let f = icu_sym!(
            "uregex_appendReplacementUText",
            unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        with_text(replacement, |t| {
            with_text(dest, |out| {
                out.ensure_writable()?;
                Ok(f(m.ptr(), t.ptr(), out.ptr(), err))
            })
        })
    })
}

pub unsafe extern "win64" fn uregex_appendTailUText(
    re: *mut c_void,
    dest: *mut c_void,
    status: *mut i32,
) -> *mut c_void {
    with_matcher(re, status, null_mut(), |m, err| {
        require(!dest.is_null())?;
        let f = icu_sym!(
            "uregex_appendTailUText",
            unsafe extern "C" fn(*mut c_void, *mut c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        result_text(dest, None, err, |target, e| f(m.ptr(), target, e))
    })
}

// Reserve every caller-provided output object before releasing the lock for
// splitUText, since the matcher may call the guest while filling the array.
struct SplitTexts(Vec<(usize, TextSlot)>);

impl Drop for SplitTexts {
    fn drop(&mut self) {
        let mut map = texts().lock().unwrap_or_else(|e| e.into_inner());
        for (key, mut slot) in self.0.drain(..) {
            if unsafe { slot.refresh(key) }.is_ok() {
                map.insert(key, Some(slot));
            } else {
                map.remove(&key);
            }
        }
    }
}

pub unsafe extern "win64" fn uregex_splitUText(
    re: *mut c_void,
    fields: *mut *mut c_void,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_matcher(re, status, 0, |m, err| {
        require(capacity > 0)?;
        output(fields, capacity)?;
        let f = icu_sym!(
            "uregex_splitUText",
            unsafe extern "C" fn(*mut c_void, *mut *mut c_void, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let guest = checked_text_input(fields.cast_const(), capacity)?;
        let mut native = allocated(capacity as usize, null_mut::<c_void>())?;
        let mut reserved = SplitTexts(Vec::new());
        reserved
            .0
            .try_reserve_exact(guest.iter().filter(|p| !p.is_null()).count())
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        {
            let mut map = texts().lock().unwrap_or_else(|e| e.into_inner());
            for (i, &key) in guest.iter().enumerate() {
                if !key.is_null() {
                    let slot = map
                        .get_mut(&(key as usize))
                        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
                    let provider = slot.as_ref().ok_or(U_INVALID_STATE_ERROR)?.native()?;
                    provider.ensure_writable()?;
                    native[i] = provider.ptr();
                    reserved
                        .0
                        .push((key as usize, slot.take().ok_or(U_INVALID_STATE_ERROR)?));
                }
            }
        }
        let n = f(m.ptr(), native.as_mut_ptr(), capacity, err);
        if output(fields, capacity).is_err() {
            *err = U_ILLEGAL_ARGUMENT_ERROR;
        }
        for (i, p) in native.into_iter().enumerate() {
            if guest[i].is_null() && !p.is_null() {
                // A partial split or a later provider error can still leave
                // native outputs to release. Visit every owned slot.
                if u_failure(*err) || i >= n.max(0) as usize {
                    drop(NativeText(p as usize));
                    continue;
                }
                match TextProvider::new(p, None, U_ZERO_ERROR)
                    .and_then(|text| install_text(null_mut(), text, false))
                {
                    Ok(view) => fields.add(i).write_unaligned(view),
                    Err(code) => *err = code,
                }
            }
        }
        Ok(n)
    })
}

// Never hand a guest PC to ICU or a native thunk to the guest. The two
// callbacks have different second-argument widths in the Windows ABI.
unsafe extern "C" fn match_callback(context: *const c_void, steps: i32) -> i8 {
    let state = &*context.cast::<Callback>();
    if !valid_callback(state.guest) {
        return 0;
    }
    crate::call_guest8(
        state.guest,
        state.context as u64,
        steps as u32 as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as i8
}

unsafe extern "C" fn progress_callback(context: *const c_void, index: i64) -> i8 {
    let state = &*context.cast::<Callback>();
    if !valid_callback(state.guest) {
        return 0;
    }
    crate::call_guest8(
        state.guest,
        state.context as u64,
        index as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as i8
}

pub unsafe extern "win64" fn uregex_setMatchCallback(
    re: *mut c_void,
    callback: usize,
    context: *const c_void,
    status: *mut i32,
) {
    with_matcher(re, status, (), |m, err| {
        require(callback == 0 || valid_callback(callback))?;
        type Match = unsafe extern "C" fn(*const c_void, i32) -> i8;
        let f = icu_sym!(
            "uregex_setMatchCallback",
            unsafe extern "C" fn(*mut c_void, Option<Match>, *const c_void, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let state = Arc::new(Callback {
            guest: callback,
            context: context as usize,
        });
        let thunk = (callback != 0).then_some(match_callback as Match);
        f(m.ptr(), thunk, Arc::as_ptr(&state).cast(), err);
        if !u_failure(*err) {
            m.on_match = state;
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn uregex_setFindProgressCallback(
    re: *mut c_void,
    callback: usize,
    context: *const c_void,
    status: *mut i32,
) {
    with_matcher(re, status, (), |m, err| {
        require(callback == 0 || valid_callback(callback))?;
        type Progress = unsafe extern "C" fn(*const c_void, i64) -> i8;
        let f = icu_sym!(
            "uregex_setFindProgressCallback",
            unsafe extern "C" fn(*mut c_void, Option<Progress>, *const c_void, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let state = Arc::new(Callback {
            guest: callback,
            context: context as usize,
        });
        let thunk = (callback != 0).then_some(progress_callback as Progress);
        f(m.ptr(), thunk, Arc::as_ptr(&state).cast(), err);
        if !u_failure(*err) {
            m.progress = state;
        }
        Ok(())
    })
}

unsafe fn get_callback(
    callback: *mut usize,
    context: *mut *const c_void,
    state: &Callback,
) -> Outcome<()> {
    output(callback, 1)?;
    output(context, 1)?;
    callback.write_unaligned(state.guest);
    context.write_unaligned(state.context as *const c_void);
    Ok(())
}

pub unsafe extern "win64" fn uregex_getMatchCallback(
    re: *const c_void,
    callback: *mut usize,
    context: *mut *const c_void,
    status: *mut i32,
) {
    with_matcher(re, status, (), |m, _| {
        get_callback(callback, context, &m.on_match)
    })
}

pub unsafe extern "win64" fn uregex_getFindProgressCallback(
    re: *const c_void,
    callback: *mut usize,
    context: *mut *const c_void,
    status: *mut i32,
) {
    with_matcher(re, status, (), |m, _| {
        get_callback(callback, context, &m.progress)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    #[repr(align(8))]
    struct Odd([u8; 257]);

    impl Odd {
        fn put<T: Copy>(&mut self, data: &[T]) -> *mut T {
            assert!(std::mem::size_of_val(data) < self.0.len());
            let out = self.0.as_mut_ptr().wrapping_add(1).cast::<T>();
            for (i, &value) in data.iter().enumerate() {
                unsafe { out.add(i).write_unaligned(value) };
            }
            out
        }
    }

    unsafe fn expect_text(t: *mut c_void, expected: &str) {
        let mut err = U_ZERO_ERROR;
        let mut out = [0xcccc; 64];
        let n = utext_extract(t, 0, utext_nativeLength(t), out.as_mut_ptr(), 64, &mut err);
        assert_eq!(err, U_ZERO_ERROR);
        assert_eq!(&out[..=n as usize], wide(expected));
        assert_eq!(out[n as usize + 1], 0xcccc);
    }

    #[test]
    fn captures_names_regions_and_errors_preserve_win64_widths() {
        unsafe {
            let mut status = Odd([0; 257]);
            let err = status.put(&[U_ZERO_ERROR]);
            let mut pattern = Odd([0; 257]);
            let mut subject = Odd([0; 257]);
            let mut lengths = Odd([0; 257]);
            let n = lengths.put(&[0i32]);
            let src = subject.put(&wide("a12b345c"));
            let pat = pattern.put(&wide("(?<num>[0-9]+)"));
            let open: unsafe extern "win64" fn(
                *const u16,
                i32,
                u32,
                *mut UParseError,
                *mut i32,
            ) -> *mut c_void = uregex_open;
            let find: unsafe extern "win64" fn(*mut c_void, i64, *mut i32) -> i8 = uregex_find64;
            let original = open(pat, -1, 2, null_mut(), err);
            assert!(!original.is_null());
            let re = uregex_clone(original, err);
            uregex_close(original);
            assert!(!re.is_null());
            assert_eq!(uregex_flags(re, err), 2);
            let source = uregex_pattern(re, n, err);
            assert_eq!(n.read_unaligned(), -1);
            assert_eq!(
                checked_wide_input(source, -1).unwrap(),
                checked_wide_input(pat, -1).unwrap()
            );
            uregex_setText(re, src, -1, err);
            assert_eq!(uregex_getText(re, n, err), src.cast_const());
            assert_eq!(n.read_unaligned(), -1);
            assert_eq!(uregex_groupCount(re, err), 1);
            assert_eq!(uregex_groupNumberFromCName(re, c"num".as_ptr(), -1, err), 1);
            assert_eq!(
                uregex_groupNumberFromName(re, wide("num").as_ptr(), 3, err),
                1
            );
            assert_eq!(find(re, 1i64 << 32, err), 0);
            assert_eq!(err.read_unaligned(), U_INDEX_OUTOFBOUNDS_ERROR);
            err.write_unaligned(0);
            assert_eq!(find(re, 0, err), 1);
            assert_eq!(uregex_start64(re, 1, err), 1);
            assert_eq!(uregex_end(re, 1, err), 3);
            assert_eq!(uregex_group(re, 1, null_mut(), 0, err), 2);
            assert_eq!(err.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            let mut out = Odd([0xcc; 257]);
            let result = out.put(&[0xcccc_u16; 4]);
            err.write_unaligned(0);
            assert_eq!(uregex_group(re, 1, result, 2, err), 2);
            assert_eq!(err.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(result.add(2).read_unaligned(), 0xcccc);
            err.write_unaligned(0);
            assert_eq!(uregex_group(re, 1, result, 4, err), 2);
            assert_eq!(checked_wide_input(result, 3).unwrap(), wide("12"));
            assert_eq!(result.add(3).read_unaligned(), 0xcccc);
            uregex_setRegionAndStart(re, 1, 7, 3, err);
            assert_eq!(uregex_regionStart64(re, err), 1);
            assert_eq!(uregex_regionEnd(re, err), 7);
            assert_eq!(uregex_findNext(re, err), 1);
            assert_eq!(uregex_start(re, 0, err), 4);
            assert_eq!(uregex_end64(re, 0, err), 7);
            uregex_setRegion64(re, 4, 7, err);
            assert_eq!(uregex_matches64(re, -1, err), 1);
            uregex_useAnchoringBounds(re, 0, err);
            uregex_useTransparentBounds(re, 1, err);
            assert_eq!(uregex_hasAnchoringBounds(re, err), 0);
            assert_eq!(uregex_hasTransparentBounds(re, err), 1);
            uregex_reset64(re, 0, err);
            assert_eq!(uregex_lookingAt(re, 1, err), 1);
            uregex_setTimeLimit(re, 25, err);
            uregex_setStackLimit(re, 90000, err);
            assert_eq!(uregex_getTimeLimit(re, err), 25);
            assert_eq!(uregex_getStackLimit(re, err), 90000);
            assert_eq!(err.read_unaligned(), 0);
            uregex_setTimeLimit(re, -1, err);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            err.write_unaligned(0);
            uregex_close(re);
            uregex_close(re);
            assert_eq!(uregex_find(re, 0, err), 0);
            assert_eq!(err.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn regex_parse_details_sticky_errors_and_unknown_handles() {
        unsafe {
            let mut output = Odd([0xcc; 257]);
            let detail = output.put(&[UParseError::default()]);
            let mut err = U_PARSE_ERROR;
            assert!(uregex_open(1usize as *const u16, -1, 0, detail, &mut err).is_null());
            assert_eq!(err, U_PARSE_ERROR);
            assert_eq!(detail.read_unaligned().line, 0);
            err = 0;
            assert!(uregex_openC(c"(".as_ptr(), 0, detail, &mut err).is_null());
            assert_eq!(err, 0x10306); // U_REGEX_MISMATCHED_PAREN
            assert_eq!(detail.read_unaligned().line, 1);
            assert_eq!(detail.read_unaligned().offset, 1);
            err = 0;
            assert!(uregex_openC(c"x".as_ptr(), 1 << 31, detail, &mut err).is_null());
            assert_eq!(err, 0x1030b); // U_REGEX_INVALID_FLAG
            assert_eq!(detail.read_unaligned().offset, 1);
            assert_eq!(uregex_end64(null_mut(), 0, &mut err), 0);
            assert_eq!(err, 0x1030b);
            assert!(uregex_openC(c"x".as_ptr(), 0, null_mut(), null_mut()).is_null());
            err = 0;
            assert!(uregex_openC(null(), 0, detail, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert!(uregex_openUText(1usize as *mut c_void, 0, detail, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(utext_current32(1usize as *mut c_void), -1);
            assert_eq!(utext_equals(null(), null()), 0);
        }
    }

    #[test]
    fn replace_append_preflight_and_split_rebase_guest_pointers() {
        unsafe {
            let mut err = 0;
            let re = uregex_openC(c"([0-9]+)".as_ptr(), 0, null_mut(), &mut err);
            let src = wide("a12b345c");
            let replacement = wide("[$1]");
            uregex_setText(re, src.as_ptr(), 8, &mut err);
            let mut out = Odd([0xcc; 257]);
            let base = out.put(&[0xcccc_u16; 32]);
            assert_eq!(
                uregex_replaceAll(re, replacement.as_ptr(), -1, null_mut(), 0, &mut err),
                12
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            assert_eq!(
                uregex_replaceAll(re, replacement.as_ptr(), -1, base, 32, &mut err),
                12
            );
            assert_eq!(checked_wide_input(base, 13).unwrap(), wide("a[12]b[345]c"));
            assert_eq!(base.add(13).read_unaligned(), 0xcccc);
            let mut pos = Odd([0; 257]);
            let mut size = Odd([0; 257]);
            let cursor = pos.put(&[base]);
            let remaining = size.put(&[32i32]);
            uregex_reset(re, 0, &mut err);
            assert_eq!(uregex_findNext(re, &mut err), 1);
            assert_eq!(
                uregex_appendReplacement(re, replacement.as_ptr(), -1, cursor, remaining, &mut err),
                5
            );
            assert_eq!(cursor.read_unaligned(), base.add(5));
            assert_eq!(remaining.read_unaligned(), 27);
            assert_eq!(uregex_appendTail(re, cursor, remaining, &mut err), 5);
            assert_eq!(checked_wide_input(base, 11).unwrap(), wide("a[12]b345c"));
            assert_eq!(cursor.read_unaligned(), base.add(10));
            assert_eq!(remaining.read_unaligned(), 22);
            assert_eq!(uregex_find(re, 0, &mut err), 1);
            cursor.write_unaligned(base);
            remaining.write_unaligned(2);
            assert_eq!(
                uregex_appendReplacement(re, replacement.as_ptr(), -1, cursor, remaining, &mut err),
                5
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(uregex_appendTail(re, cursor, remaining, &mut err), 5);
            assert_eq!(remaining.read_unaligned(), 0);
            assert_eq!(cursor.read_unaligned(), base.add(2));
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            let mut ptrs = Odd([0xcc; 257]);
            let fields = ptrs.put(&[null_mut::<u16>(); 6]);
            assert_eq!(
                uregex_split(re, base, 32, remaining, fields, 6, &mut err),
                5
            );
            assert_eq!(remaining.read_unaligned(), 13);
            for (i, (offset, word)) in [(0, "a"), (2, "12"), (5, "b"), (7, "345"), (11, "c")]
                .into_iter()
                .enumerate()
            {
                let field = fields.add(i).read_unaligned();
                assert_eq!(field, base.add(offset));
                assert_eq!(
                    checked_wide_input(field, word.len() as i32 + 1).unwrap(),
                    wide(word)
                );
            }
            assert!(fields.add(5).read_unaligned().is_null());
            assert_eq!(err, 0);
            assert_eq!(
                uregex_split(re, null_mut(), 0, remaining, fields, 6, &mut err),
                5
            );
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert_eq!(remaining.read_unaligned(), 13);
            for i in 0..6 {
                assert!(fields.add(i).read_unaligned().is_null());
            }
            uregex_close(re);
        }
    }

    #[test]
    fn text_stack_reopen_shallow_and_deep_clones_keep_native_indices() {
        unsafe {
            let mut err = 0;
            let mut storage = Odd([0xcc; 257]);
            let dest = storage.put(&[TextView::empty()]).cast();
            let t = utext_openUTF8(dest, c"a🤔b".as_ptr(), -1, &mut err);
            assert_eq!(t, dest);
            assert_eq!(utext_isLengthExpensive(t), 1);
            assert_eq!(utext_nativeLength(t), 6);
            assert_eq!(utext_isLengthExpensive(t), 0);
            assert_eq!(utext_next32(t), 'a' as i32);
            assert_eq!(utext_current32(t), '🤔' as i32);
            assert_eq!(utext_next32From(t, 2), '🤔' as i32);
            assert_eq!(utext_getNativeIndex(t), 5);
            assert_eq!(utext_getPreviousNativeIndex(t), 1);
            assert_eq!(t.cast::<TextView>().read_unaligned().native_start, 5);
            let clone = utext_clone(null_mut(), t, 0, 1, &mut err);
            let deep = utext_clone(null_mut(), t, 1, 1, &mut err);
            assert_eq!(utext_equals(t, clone), 1);
            assert_eq!(utext_equals(t, deep), 0);
            assert_eq!(utext_previous32(t), '🤔' as i32);
            assert_eq!(utext_equals(t, clone), 0);
            assert_eq!(utext_moveIndex32(t, 1), 1);
            assert_eq!(utext_equals(t, clone), 1);
            assert_eq!(utext_close(t), dest);
            assert_eq!(utext_next32(clone), 'b' as i32);
            assert_eq!(utext_char32At(deep, 1i64 << 32), -1);
            assert_eq!(utext_getNativeIndex(deep), 6);
            assert!(utext_close(clone).is_null());
            assert!(utext_close(deep).is_null());
            let mut data = Odd([0; 257]);
            let src = data.put(&wide("a🤔b"));
            assert_eq!(utext_openUChars(dest, src, 4, &mut err), dest);
            assert_eq!(utext_nativeLength(dest), 4);
            assert_eq!(utext_isWritable(dest), 0);
            assert_eq!(utext_hasMetaData(dest), 0);
            utext_setNativeIndex(dest, 2);
            assert_eq!(utext_getNativeIndex(dest), 1);
            assert_eq!(utext_previous32From(dest, 3), '🤔' as i32);
            assert_eq!(utext_extract(dest, 0, 4, null_mut(), 0, &mut err), 4);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            assert_eq!(utext_replace(dest, 0, 1, src, 1, &mut err), 0);
            assert_eq!(err, U_NO_WRITE_PERMISSION);
            assert_eq!(utext_close(dest), dest);
            assert_eq!(storage.0[0], 0xcc);
            assert_eq!(storage.0[145], 0xcc);
        }
    }

    #[test]
    fn utf8_subject_capture_views_survive_close_and_refresh() {
        unsafe {
            let mut err = 0;
            let pattern = utext_openUTF8(null_mut(), c"(🤔)".as_ptr(), -1, &mut err);
            let re = uregex_openUText(pattern, 0, null_mut(), &mut err);
            utext_close(pattern);
            let pattern_view = uregex_patternUText(re, &mut err);
            assert!(!pattern_view.is_null());
            assert_eq!(uregex_patternUText(re, &mut err), pattern_view);
            let saved = utext_clone(null_mut(), pattern_view, 0, 1, &mut err);
            let src = c"é🤔X🤔";
            let original = utext_openUTF8(null_mut(), src.as_ptr(), -1, &mut err);
            uregex_setUText(re, original, &mut err);
            utext_close(original);
            assert_eq!(uregex_findNext(re, &mut err), 1);
            assert_eq!(uregex_start64(re, 1, &mut err), 2);
            assert_eq!(uregex_end64(re, 1, &mut err), 6);
            let mut group_length = Odd([0xcc; 257]);
            let n = group_length.put(&[0i64]);
            let capture = uregex_groupUText(re, 1, null_mut(), n, &mut err);
            assert_eq!(n.read_unaligned(), 4);
            assert_eq!(utext_getNativeIndex(capture), 2);
            let moved = utext_openUTF8(null_mut(), src.as_ptr(), -1, &mut err);
            uregex_refreshUText(re, moved, &mut err);
            utext_close(moved);
            assert_eq!(uregex_findNext(re, &mut err), 1);
            assert_eq!(uregex_start(re, 0, &mut err), 7);
            let all = uregex_getUText(re, null_mut(), &mut err);
            assert_eq!(err, 0);
            uregex_close(re);
            assert_eq!(utext_next32(capture), '🤔' as i32);
            expect_text(all, "é🤔X🤔");
            expect_text(saved, "(🤔)");
            assert_eq!(utext_next32(pattern_view), -1);
            for text in [saved, capture, all] {
                utext_close(text);
            }
        }
    }

    #[test]
    fn mutable_results_replacement_copy_freeze_and_split() {
        unsafe {
            let mut err = 0;
            let re = uregex_openC(c",".as_ptr(), 0, null_mut(), &mut err);
            let src = wide("a,b,c");
            uregex_setText(re, src.as_ptr(), 5, &mut err);
            let repl = utext_openUTF8(null_mut(), c"=".as_ptr(), -1, &mut err);
            let result = uregex_replaceAllUText(re, repl, null_mut(), &mut err);
            assert_eq!(utext_isWritable(result), 1);
            expect_text(result, "a=b=c");
            assert_eq!(
                utext_replace(result, 1, 2, wide("--").as_ptr(), -1, &mut err),
                1
            );
            utext_copy(result, 0, 1, 6, 0, &mut err);
            expect_text(result, "a--b=ca");
            let clone = utext_clone(null_mut(), result, 0, 1, &mut err);
            utext_copy(result, 0, 1, 7, 0, &mut err);
            assert_eq!(err, U_INVALID_STATE_ERROR);
            err = 0;
            utext_close(result);
            expect_text(clone, "a--b=ca");
            utext_close(clone);
            let other = uregex_replaceFirstUText(re, repl, null_mut(), &mut err);
            expect_text(other, "a=b,c");
            let mut pointers = Odd([0xcc; 257]);
            let duplicate = pointers.put(&[other, other]);
            assert_eq!(uregex_splitUText(re, duplicate, 2, &mut err), 0);
            assert_eq!(err, U_INVALID_STATE_ERROR);
            expect_text(other, "a=b,c");
            err = 0;
            let fields = pointers.put(&[other, null_mut(), null_mut(), null_mut()]);
            assert_eq!(uregex_splitUText(re, fields, 4, &mut err), 3);
            assert_eq!(err, 0);
            assert_eq!(fields.read_unaligned(), other);
            utext_freeze(other);
            assert_eq!(utext_isWritable(other), 0);
            uregex_close(re);
            utext_close(repl);
            for (i, word) in ["a", "b", "c"].into_iter().enumerate() {
                let field = fields.add(i).read_unaligned();
                expect_text(field, word);
                utext_close(field);
            }
            assert!(fields.add(3).read_unaligned().is_null());
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CallbackState {
        busy: usize,
        other: usize,
        argument: u64,
        reentry_error: i32,
        independent_groups: i32,
    }

    unsafe extern "win64" fn stop(
        context: u64,
        argument: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = context as *mut CallbackState;
        let mut state = p.read_unaligned();
        state.argument = argument;
        let mut err = 0;
        state.independent_groups = uregex_groupCount(state.other as *mut c_void, &mut err);
        uregex_groupCount(state.busy as *mut c_void, &mut err);
        state.reentry_error = err;
        p.write_unaligned(state);
        0
    }

    #[test]
    fn callbacks_return_guest_addresses_release_locks_and_allow_cancellation() {
        unsafe {
            let mut err = 0;
            let progress = uregex_openC(c".Z".as_ptr(), 0, null_mut(), &mut err);
            let repeated = uregex_openC(c"(a+)+b".as_ptr(), 0, null_mut(), &mut err);
            let src = wide("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaz");
            uregex_setText(progress, src.as_ptr(), -1, &mut err);
            uregex_setText(repeated, src.as_ptr(), -1, &mut err);
            uregex_setTimeLimit(repeated, 10, &mut err);
            if !crate::has_guest_dispatcher() {
                uregex_setFindProgressCallback(progress, 1, null(), &mut err);
                assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
                err = 0;
                uregex_setMatchCallback(repeated, 1, null(), &mut err);
                assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
                err = 0;
            }
            let address = stop as *const () as usize;
            crate::register_native_va(address as u64, address);
            let mut state_mem = Odd([0; 257]);
            let state = state_mem.put(&[CallbackState {
                busy: progress as usize,
                other: repeated as usize,
                argument: 0,
                reentry_error: 0,
                independent_groups: -1,
            }]);
            let mut cb_mem = Odd([0xcc; 257]);
            let cb = cb_mem.put(&[0usize]);
            let mut context_mem = Odd([0xcc; 257]);
            let context = context_mem.put(&[null::<c_void>()]);
            uregex_setFindProgressCallback(progress, address, state.cast(), &mut err);
            uregex_getFindProgressCallback(progress, cb, context, &mut err);
            assert_eq!(cb.read_unaligned(), address);
            assert_eq!(context.read_unaligned(), state.cast_const().cast());
            let copy = uregex_clone(progress, &mut err);
            uregex_getFindProgressCallback(copy, cb, context, &mut err);
            assert_eq!(cb.read_unaligned(), 0);
            assert!(context.read_unaligned().is_null());
            uregex_close(copy);
            assert_eq!(uregex_find(progress, 0, &mut err), 0);
            assert_eq!(err, 0x10313); // U_REGEX_STOPPED_BY_CALLER
            let first = state.read_unaligned();
            assert_eq!(first.argument, 1);
            assert_eq!(first.independent_groups, 1);
            assert_eq!(first.reentry_error, U_INVALID_STATE_ERROR);
            state.write_unaligned(CallbackState {
                busy: repeated as usize,
                other: progress as usize,
                argument: 0,
                reentry_error: 0,
                independent_groups: -1,
            });
            err = 0;
            uregex_setMatchCallback(repeated, address, state.cast(), &mut err);
            uregex_getMatchCallback(repeated, cb, context, &mut err);
            assert_eq!(cb.read_unaligned(), address);
            assert_eq!(context.read_unaligned(), state.cast_const().cast());
            assert_eq!(uregex_matches(repeated, 0, &mut err), 0);
            assert_eq!(err, 0x10313);
            let second = state.read_unaligned();
            assert_eq!(second.argument, 1);
            assert_eq!(second.independent_groups, 0);
            assert_eq!(second.reentry_error, U_INVALID_STATE_ERROR);
            err = 0;
            uregex_setMatchCallback(repeated, 0, null(), &mut err);
            uregex_getMatchCallback(repeated, cb, context, &mut err);
            assert_eq!(cb.read_unaligned(), 0);
            assert!(context.read_unaligned().is_null());
            uregex_close(repeated);
            uregex_close(progress);
        }
    }

    #[test]
    fn break_rules_clone_and_round_trip_reject_tampered_binary() {
        unsafe {
            let mut err = 0;
            let mut rules = Odd([0; 257]);
            let pattern = rules.put(&wide("ab{42}; .{7};"));
            let source = wide("abc");
            let bi = ubrk_openRules(pattern, -1, source.as_ptr(), 3, null_mut(), &mut err);
            assert!(!bi.is_null());
            assert_eq!(ubrk_next(bi), 2);
            let mut status = Odd([0xcc; 257]);
            let marks = status.put(&[-1i32; 3]);
            assert_eq!(ubrk_getRuleStatusVec(bi, null_mut(), 0, &mut err), 1);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            err = 0;
            assert_eq!(ubrk_getRuleStatusVec(bi, marks, 3, &mut err), 1);
            assert_eq!(marks.read_unaligned(), 42);
            assert_eq!(marks.add(1).read_unaligned(), -1);
            let n = ubrk_getBinaryRules(bi, null_mut(), 0, &mut err);
            assert!(n > 48);
            let mut bytes = vec![0xcc; n as usize + 2];
            let image = bytes.as_mut_ptr().add(1);
            assert_eq!(ubrk_getBinaryRules(bi, image, n - 1, &mut err), n);
            assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
            assert!(bytes.iter().all(|b| *b == 0xcc));
            err = 0;
            assert_eq!(ubrk_getBinaryRules(bi, image, n, &mut err), n);
            for supplied in [0, 79, n - 1] {
                assert!(ubrk_openBinaryRules(image, supplied, null(), 0, &mut err).is_null());
                assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
                err = 0;
            }
            let rebuilt = ubrk_openBinaryRules(image, n + 1, source.as_ptr(), 3, &mut err);
            assert!(!rebuilt.is_null());
            assert_eq!(ubrk_getBinaryRules(rebuilt, null_mut(), 0, &mut err), n);
            assert_eq!(bytes[n as usize + 1], 0xcc);
            let mut size = 0;
            assert!(ubrk_safeClone(bi, null_mut(), &mut size, &mut err).is_null());
            assert_eq!(size, 1);
            size = 99;
            let clone = ubrk_safeClone(bi, null_mut(), &mut size, &mut err);
            assert_eq!(size, 1);
            assert_eq!(err, U_SAFECLONE_ALLOCATED_WARNING);
            err = 0;
            let replay = ubrk_clone(rebuilt, &mut err);
            ubrk_close(bi);
            ubrk_close(rebuilt);
            image.write_unaligned(image.read_unaligned() ^ 1);
            assert!(ubrk_openBinaryRules(image, n, null(), 0, &mut err).is_null());
            assert_eq!(err, U_INVALID_FORMAT_ERROR);
            assert_eq!(ubrk_current(clone), 2);
            assert_eq!(ubrk_next(clone), 3);
            assert_eq!(ubrk_next(replay), 2);
            assert_eq!(ubrk_next(replay), 3);
            ubrk_close(replay);
            ubrk_close(clone);
            err = 0;
            assert!(ubrk_clone(clone, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn break_utf8_clones_retain_the_provider_across_reset_and_close() {
        unsafe {
            let mut err = 0;
            let bi = ubrk_open(0, c"en".as_ptr(), null(), 0, &mut err);
            assert!(!bi.is_null());
            assert!(!ubrk_getLocaleByType(bi, 1, &mut err).is_null());
            let src = c"é🤔!";
            let text = utext_openUTF8(null_mut(), src.as_ptr(), -1, &mut err);
            ubrk_setUText(bi, text, &mut err);
            utext_close(text);
            assert_eq!(ubrk_next(bi), 2);
            let relocated = utext_openUTF8(null_mut(), src.as_ptr(), 7, &mut err);
            ubrk_refreshUText(bi, relocated, &mut err);
            utext_close(relocated);
            let clone = ubrk_clone(bi, &mut err);
            ubrk_setText(bi, wide("x").as_ptr(), 1, &mut err);
            assert!(!u_failure(err));
            assert_eq!(ubrk_next(bi), 1);
            ubrk_close(bi);
            assert_eq!(ubrk_next(clone), 6);
            assert_eq!(ubrk_next(clone), 7);
            assert_eq!(ubrk_next(clone), UBRK_DONE);
            ubrk_close(clone);
        }
    }

    unsafe extern "win64" fn close_test_provider(
        ut: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let view = (ut as *const TextView).read_unaligned();
        let mut err = 0;
        let nested = utext_openUTF8(null_mut(), c"abc".as_ptr(), 3, &mut err);
        let value = (view.extra as *const u64).read_unaligned();
        let result = [value, utext_nativeLength(nested) as u64];
        utext_close(nested);
        (view.context as *mut [u64; 2]).write_unaligned(result);
        0
    }

    #[test]
    fn provider_setup_reuses_storage_and_closes_outside_the_registry() {
        unsafe {
            let mut err = 0;
            let mut storage = Odd([0xcc; 257]);
            let view = storage.put(&[TextView::empty()]);
            let ut = utext_setup(view.cast(), 25, &mut err);
            assert_eq!(ut, view.cast());
            let first = view.read_unaligned();
            assert_eq!(first.extra_size, 25);
            assert_ne!(first.extra, 0);
            assert_eq!(first.extra % 8, 0);
            let mut out = [0u64; 2];
            let address = close_test_provider as *const () as usize;
            crate::register_native_va(address as u64, address);
            let mut dispatch = Odd([0; 257]);
            let table = dispatch.put(&[0usize; 14]);
            table.cast::<i32>().write_unaligned(112);
            table.add(10).write_unaligned(address);
            (first.extra as *mut u64).write_unaligned(0x12345678);
            std::ptr::addr_of_mut!((*view).functions).write_unaligned(table as usize);
            std::ptr::addr_of_mut!((*view).context).write_unaligned(out.as_mut_ptr() as usize);
            assert_eq!(utext_extract(ut, 0, 1, null_mut(), 0, &mut err), 0);
            assert_eq!(err, U_UNSUPPORTED_ERROR);
            assert_eq!(out, [0, 0]);
            err = 0;
            assert_eq!(utext_setup(ut, 3, &mut err), ut);
            assert_eq!(out, [0x12345678, 3]);
            let reused = view.read_unaligned();
            assert_eq!((reused.extra, reused.extra_size), (first.extra, 25));
            assert_eq!((reused.extra as *const u64).read_unaligned(), 0);
            assert_eq!(utext_setup(ut, 33, &mut err), ut);
            assert_eq!(view.read_unaligned().extra_size, 33);
            assert_eq!(utext_openUTF8(ut, c"x".as_ptr(), -1, &mut err), ut);
            assert_eq!(utext_next32(ut), 'x' as i32);
            assert_eq!(utext_close(ut), ut);
            assert_eq!(view.read_unaligned().extra, 0);
            assert_eq!(storage.0[145], 0xcc);
            let owned = utext_setup(null_mut(), 8, &mut err);
            assert!(!owned.is_null());
            if !crate::has_guest_dispatcher() {
                table.add(10).write_unaligned(1);
                std::ptr::addr_of_mut!((*owned.cast::<TextView>()).functions)
                    .write_unaligned(table as usize);
            }
            assert!(utext_close(owned).is_null());
            assert_eq!(err, 0);
            let mut invalid = [0u64; 18];
            let bad = invalid.as_mut_ptr().cast();
            assert_eq!(utext_setup(bad, 0, &mut err), bad);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
        }
    }

    #[test]
    fn typed_icu_text_and_matcher_exports_are_registered() {
        let text: unsafe extern "win64" fn(
            *mut c_void,
            *const c_char,
            i64,
            *mut i32,
        ) -> *mut c_void = utext_openUTF8;
        let rules: unsafe extern "win64" fn(
            *const u16,
            i32,
            *const u16,
            i32,
            *mut UParseError,
            *mut i32,
        ) -> *mut c_void = ubrk_openRules;
        let find: unsafe extern "win64" fn(*mut c_void, i64, *mut i32) -> i8 = uregex_find64;
        let start: unsafe extern "win64" fn(*mut c_void, i32, *mut i32) -> i64 = uregex_start64;
        let split: unsafe extern "win64" fn(
            *mut c_void,
            *mut u16,
            i32,
            *mut i32,
            *mut *mut u16,
            i32,
            *mut i32,
        ) -> i32 = uregex_split;
        let set: unsafe extern "win64" fn(*mut c_void, usize, *const c_void, *mut i32) =
            uregex_setFindProgressCallback;
        for (name, function) in [
            ("utext_openUTF8", text as *const ()),
            ("ubrk_openRules", rules as *const ()),
            ("uregex_find64", find as *const ()),
            ("uregex_start64", start as *const ()),
            ("uregex_split", split as *const ()),
            ("uregex_setFindProgressCallback", set as *const ()),
        ] {
            assert_eq!(crate::lookup("icu.dll", name), Some(function), "{name}");
        }
    }

    #[test]
    fn region_anchors_incremental_replacement_and_writable_deep_clones() {
        unsafe {
            let mut err = 0;
            let anchored = uregex_openC(c"abc$".as_ptr(), 0, null_mut(), &mut err);
            uregex_setText(anchored, wide("xabcZ").as_ptr(), -1, &mut err);
            uregex_setRegion(anchored, 1, 4, &mut err);
            assert_eq!(uregex_regionStart(anchored, &mut err), 1);
            assert_eq!(uregex_regionEnd64(anchored, &mut err), 4);
            assert_eq!(uregex_lookingAt64(anchored, -1, &mut err), 1);
            assert_eq!(uregex_hitEnd(anchored, &mut err), 1);
            assert_eq!(uregex_requireEnd(anchored, &mut err), 1);
            uregex_close(anchored);

            let re = uregex_openC(c"([0-9]+)".as_ptr(), 0, null_mut(), &mut err);
            let source = wide("x12abc3d");
            uregex_setText(re, source.as_ptr(), -1, &mut err);
            let replacement = utext_openUTF8(null_mut(), c"[$1]".as_ptr(), -1, &mut err);
            let dest = uregex_replaceAllUText(re, replacement, null_mut(), &mut err);
            utext_setNativeIndex(dest, 2);
            let deep = utext_clone(null_mut(), dest, 1, 0, &mut err);
            let frozen = utext_clone(null_mut(), dest, 1, 1, &mut err);
            assert_eq!(utext_isWritable(deep), 1);
            assert_eq!(utext_isWritable(frozen), 0);
            assert_eq!(utext_getNativeIndex(deep), 2);
            assert_eq!(utext_replace(dest, 0, 12, null(), 0, &mut err), -12);
            assert_eq!(uregex_find64(re, 0, &mut err), 1);
            uregex_appendReplacementUText(re, replacement, dest, &mut err);
            assert_eq!(uregex_appendTailUText(re, dest, &mut err), dest);
            expect_text(dest, "x[12]abc3d");
            let mut result = [0u16; 16];
            assert_eq!(
                uregex_replaceFirst(
                    re,
                    wide("[$1]").as_ptr(),
                    -1,
                    result.as_mut_ptr(),
                    16,
                    &mut err
                ),
                10
            );
            assert_eq!(&result[..11], wide("x[12]abc3d"));
            assert_eq!(err, 0);
            utext_close(dest);
            utext_close(replacement);
            uregex_close(re);
            assert_eq!(utext_char32At(deep, 9), '3' as i32);
            assert_eq!(utext_char32At(frozen, 8), '[' as i32);
            expect_text(deep, "x[12]abc[3]d");
            utext_close(deep);
            utext_close(frozen);
        }
    }

    #[test]
    fn utf8_split_outputs_are_independent_of_native_temporary_chunks() {
        unsafe {
            let mut err = 0;
            let re = uregex_openC(c",".as_ptr(), 0, null_mut(), &mut err);
            let source = utext_openUTF8(null_mut(), c"é,🤔,a".as_ptr(), -1, &mut err);
            uregex_setUText(re, source, &mut err);
            let mut fields = [null_mut::<c_void>(); 4];
            assert_eq!(uregex_splitUText(re, fields.as_mut_ptr(), 4, &mut err), 3);
            assert_eq!(err, 0);
            utext_close(source);
            uregex_close(re);
            for (text, piece) in fields.into_iter().zip(["é", "🤔", "a"]) {
                expect_text(text, piece);
                utext_close(text);
            }
        }
    }

    #[test]
    fn cached_subject_is_stable_when_a_refresh_moves_the_input() {
        unsafe {
            let mut err = 0;
            let re = uregex_openC(c"[a-z]+".as_ptr(), 0, null_mut(), &mut err);
            let subject = wide("final");
            let mut n = -9;
            for direct in [true, false] {
                if direct {
                    uregex_setText(re, subject.as_ptr(), 5, &mut err);
                } else {
                    let t = utext_openUChars(null_mut(), subject.as_ptr(), 5, &mut err);
                    uregex_setUText(re, t, &mut err);
                    utext_close(t);
                }
                let cached = uregex_getText(re, &mut n, &mut err);
                assert_eq!(n, 5);
                assert_eq!(checked_wide_input(cached, n).unwrap(), subject[..5]);
                for _ in 0..3 {
                    let moved = utext_openUChars(null_mut(), subject.as_ptr(), 5, &mut err);
                    uregex_refreshUText(re, moved, &mut err);
                    utext_close(moved);
                    let text = uregex_getText(re, &mut n, &mut err);
                    assert_eq!(n, 5);
                    assert_eq!(checked_wide_input(text, n).unwrap(), subject[..5]);
                }
                assert_eq!(uregex_matches(re, 0, &mut err), 1);
                assert_eq!(err, 0);
            }
            uregex_close(re);
        }
    }

    #[test]
    fn empty_providers_and_preallocated_destinations_preserve_icu_return_values() {
        unsafe {
            let mut err = 0;
            let mut storage = Odd([0xcc; 257]);
            let target = storage.put(&[TextView::empty()]).cast::<c_void>();
            assert_eq!(utext_close(target), target);
            let utf8 = utext_openUTF8(target, null(), 0, &mut err);
            let utf16 = utext_openUChars(null_mut(), null(), 0, &mut err);
            assert_eq!(err, 0);
            assert_eq!(utf8, target);
            assert!(!utf16.is_null());
            assert_eq!(utext_next32(utf8), -1);
            assert_eq!(utext_nativeLength(utf16), 0);
            assert_eq!(utext_equals(utf8, utf16), 0);
            err = U_PARSE_ERROR;
            assert_eq!(
                utext_clone(target, 1usize as *const c_void, 1, 1, &mut err),
                target
            );
            assert_eq!(utext_setup(target, 13, &mut err), target);
            assert_eq!(err, U_PARSE_ERROR);
            assert_eq!(utext_nativeLength(target), 0);
            err = 0;
            assert!(utext_openUTF8(target, c"x".as_ptr(), 1i64 << 32, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(utext_close(target), target);
            assert_eq!(utext_close(target), target);
            assert!(utext_close(utf16).is_null());
            err = 0;
            assert!(utext_setup(null_mut(), i32::MAX, &mut err).is_null());
            assert_eq!(err, U_MEMORY_ALLOCATION_ERROR);
        }
    }

    #[test]
    fn regex_text_results_preserve_supplied_storage_and_group_error_lengths() {
        unsafe {
            let mut err = 0;
            let re = uregex_openC(c"(ab)".as_ptr(), 0, null_mut(), &mut err);
            let dest = utext_openUTF8(null_mut(), c"text".as_ptr(), 4, &mut err);
            let replacement = utext_openUTF8(null_mut(), c"x".as_ptr(), 1, &mut err);
            let mut storage = Odd([0xcc; 257]);
            let n = storage.put(&[4321i64]);
            let empty = uregex_groupUText(re, 1, null_mut(), n, &mut err);
            assert_eq!(err, 0x10302); // U_REGEX_INVALID_STATE
            assert_eq!(n.read_unaligned(), 4321);
            assert!(!empty.is_null());
            assert_eq!(utext_nativeLength(empty), 0);
            utext_close(empty);
            assert_eq!(uregex_getUText(re, dest, &mut err), dest);
            assert_eq!(err, 0x10302);
            err = 0;
            let input = wide("abxy");
            uregex_setText(re, input.as_ptr(), 4, &mut err);
            assert_eq!(uregex_groupUText(re, 1, dest, n, &mut err), dest);
            assert_eq!(err, 0x10302);
            assert_eq!(n.read_unaligned(), 0);
            err = 0;
            assert_eq!(uregex_find(re, 0, &mut err), 1);
            n.write_unaligned(999);
            assert_eq!(uregex_groupUText(re, 2, dest, n, &mut err), dest);
            assert_eq!(err, U_INDEX_OUTOFBOUNDS_ERROR);
            assert_eq!(n.read_unaligned(), 0);
            err = 0;
            assert_eq!(uregex_getUText(re, dest, &mut err), dest);
            assert_eq!(err, U_NO_WRITE_PERMISSION);
            err = 0;
            assert_eq!(
                uregex_replaceFirstUText(re, replacement, dest, &mut err),
                dest
            );
            assert_eq!(err, U_NO_WRITE_PERMISSION);
            expect_text(dest, "text");
            err = 0;
            assert_eq!(uregex_groupUText(re, 1, dest, n, &mut err), dest);
            assert_eq!(err, 0);
            assert_eq!(n.read_unaligned(), 2);
            uregex_close(re);
            expect_text(dest, "abxy");
            utext_close(dest);
            utext_close(replacement);
        }
    }
}
