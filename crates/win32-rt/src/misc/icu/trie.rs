// Wine 12.0-rc2 dlls/icu/icu.spec (Wine project authors, LGPL-2.1-or-later)
// and include/icu.h (© 2016–2025 Unicode, Inc., Unicode-3.0).
// Tri3 format and macro contracts from libs/icucommon/{ucptrie_impl.h,
// unicode/ucptrie.h,ucptrie.cpp,umutablecptrie.cpp}, Markus W. Scherer,
// © 2017 and later Unicode, Inc. and others. See ICU permissions in NOTICE.txt.
use super::*;
use std::ptr::null_mut;
use std::sync::Arc;

type Outcome<T> = Result<T, i32>;
type Close = unsafe extern "C" fn(*mut c_void);
type ToBinary = unsafe extern "C" fn(*const c_void, *mut c_void, i32, *mut i32) -> i32;
type Filter = unsafe extern "C" fn(*const c_void, u32) -> u32;
type GetRange = unsafe extern "C" fn(
    *const c_void,
    i32,
    i32,
    u32,
    Option<Filter>,
    *const c_void,
    *mut u32,
) -> i32;

fn words<T: Clone + Default>(count: usize) -> Outcome<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(count)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    v.resize(count, T::default());
    Ok(v)
}

struct Native {
    ptr: usize,
    close: Close,
}

impl Native {
    fn new(ptr: *mut c_void, err: i32, close: Close) -> Outcome<Self> {
        if ptr.is_null() {
            return Err(if u_failure(err) {
                err
            } else {
                U_MEMORY_ALLOCATION_ERROR
            });
        }
        let owner = Self {
            ptr: ptr as usize,
            close,
        };
        if u_failure(err) {
            return Err(err);
        }
        Ok(owner)
    }

    fn ptr(&self) -> *mut c_void {
        self.ptr as *mut c_void
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        unsafe { (self.close)(self.ptr()) }
    }
}

fn close_builder() -> Outcome<Close> {
    icu_sym!("umutablecptrie_close", Close).ok_or(U_UNSUPPORTED_ERROR)
}

fn close_trie() -> Outcome<Close> {
    icu_sym!("ucptrie_close", Close).ok_or(U_UNSUPPORTED_ERROR)
}

// UMutableCPTrie is opaque. Serialize access to each builder independently.
// Only non-callback operations run while holding its lock.
type Builders = HashMap<usize, Arc<Mutex<Native>>>;

fn builders() -> &'static Mutex<Builders> {
    static TABLE: OnceLock<Mutex<Builders>> = OnceLock::new();
    TABLE.get_or_init(Mutex::default)
}

fn register_builder(native: Native) -> *mut c_void {
    let token = next_fallback_handle();
    builders()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token as usize, Arc::new(Mutex::new(native)));
    token
}

fn with_builder<T>(handle: *const c_void, call: impl FnOnce(*mut c_void) -> T) -> Outcome<T> {
    let entry = builders()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)?;
    let owner = entry.lock().unwrap_or_else(|e| e.into_inner());
    Ok(call(owner.ptr()))
}

unsafe fn clone_builder(handle: *const c_void, err: &mut i32) -> Outcome<Native> {
    let clone = icu_sym!(
        "umutablecptrie_clone",
        unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    let close = close_builder()?;
    let copy = with_builder(handle, |p| clone(p, err))?;
    Native::new(copy, *err, close)
}

pub unsafe extern "win64" fn umutablecptrie_open(
    initial_value: u32,
    error_value: u32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let open = icu_sym!(
            "umutablecptrie_open",
            unsafe extern "C" fn(u32, u32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = close_builder()?;
        let raw = open(initial_value, error_value, err);
        Ok(register_builder(Native::new(raw, *err, close)?))
    })
}

pub unsafe extern "win64" fn umutablecptrie_clone(
    other: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        // ICU permits a null source and leaves the status alone.
        if other.is_null() {
            return Ok(null_mut());
        }
        Ok(register_builder(clone_builder(other, err)?))
    })
}

pub unsafe extern "win64" fn umutablecptrie_close(handle: *mut c_void) {
    builders()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(handle as usize));
}

pub unsafe extern "win64" fn umutablecptrie_fromUCPMap(
    map: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        require(property_of_map(map).is_some())?;
        let copy = icu_sym!(
            "umutablecptrie_fromUCPMap",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = close_builder()?;
        let raw = copy(map, err);
        Ok(register_builder(Native::new(raw, *err, close)?))
    })
}

pub unsafe extern "win64" fn umutablecptrie_fromUCPTrie(
    handle: *const c_void,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        let trie = immutable(handle)?;
        let copy = icu_sym!(
            "umutablecptrie_fromUCPTrie",
            unsafe extern "C" fn(*const c_void, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = close_builder()?;
        let raw = copy(trie.native.ptr(), err);
        Ok(register_builder(Native::new(raw, *err, close)?))
    })
}

pub unsafe extern "win64" fn umutablecptrie_get(handle: *const c_void, c: i32) -> u32 {
    let Some(get) = icu_sym!(
        "umutablecptrie_get",
        unsafe extern "C" fn(*const c_void, i32) -> u32
    ) else {
        return 0;
    };
    // Out-of-range code points query the builder's configured error value.
    with_builder(handle, |p| get(p, c)).unwrap_or(0)
}

pub unsafe extern "win64" fn umutablecptrie_set(
    handle: *mut c_void,
    c: i32,
    value: u32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let set = icu_sym!(
            "umutablecptrie_set",
            unsafe extern "C" fn(*mut c_void, i32, u32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        with_builder(handle, |p| set(p, c, value, err))
    })
}

pub unsafe extern "win64" fn umutablecptrie_setRange(
    handle: *mut c_void,
    start: i32,
    end: i32,
    value: u32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let set = icu_sym!(
            "umutablecptrie_setRange",
            unsafe extern "C" fn(*mut c_void, i32, i32, u32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        with_builder(handle, |p| set(p, start, end, value, err))
    })
}

// ICU's Tri3 opener trusts most of the file, including all multistage
// offsets. Validate its entire reachable graph on an aligned private copy.
// The header is eight native-endian words on both Windows and Apple.
const HEADER_BYTES: usize = 16;
const FAST: i8 = 0;
const SMALL: i8 = 1;
const MAX_BYTES: usize = HEADER_BYTES + 2 * 0xffff + 4 * 0xfffff;
const NO_DATA_NULL: usize = 0xfffff;

fn format_ok(ok: bool) -> Outcome<()> {
    ok.then_some(()).ok_or(U_INVALID_FORMAT_ERROR)
}

// Public UCPTRIE_* macros in the guest read this layout directly. Do not
// expose Apple pointers or read metadata back from this writable shadow.
#[repr(C)]
#[derive(Clone, Copy)]
struct TrieView {
    index: usize,
    data: usize,
    index_length: i32,
    data_length: i32,
    high_start: i32,
    shifted_high_start: u16,
    kind: i8,
    width: i8,
    reserved32: u32,
    reserved16: u16,
    index3_null: u16,
    data_null: i32,
    null_value: u32,
}

const VIEW_BYTES: usize = std::mem::size_of::<TrieView>();
const _: () = assert!(VIEW_BYTES == 48);

// Four-stage lookups share 32-entry index-3 blocks. Bit 15 selects an
// encoding with two extra upper bits for each of eight consecutive offsets.
fn data_block(index: &[u16], block: usize, slot: usize) -> Outcome<usize> {
    let at = |i: usize| {
        index
            .get(i)
            .map(|&v| v as usize)
            .ok_or(U_INVALID_FORMAT_ERROR)
    };
    if block & 0x8000 == 0 {
        return at(block + slot);
    }
    let group = (block & 0x7fff) + 9 * (slot / 8);
    let high = (at(group)? >> (14 - 2 * (slot % 8))) & 3;
    Ok((high << 16) | at(group + 1 + slot % 8)?)
}

impl TrieView {
    fn decode(header: [u16; 8]) -> Outcome<Self> {
        let [lo, hi, options, indexes, data, index3_null, null_low, shifted] = header;
        let kind = ((options >> 6) & 3) as i8;
        let width = (options & 7) as i8;
        format_ok(lo == 0x6933 && hi == 0x5472 && options & 0x38 == 0)?;
        format_ok(kind <= SMALL && width <= 2)?;
        let high_start = (shifted as i32) << 9;
        let result = Self {
            index: 0,
            data: 0,
            index_length: indexes as i32,
            data_length: ((options as i32 & 0xf000) << 4) | data as i32,
            high_start,
            shifted_high_start: ((high_start + 0xfff) >> 12) as u16,
            kind,
            width,
            reserved32: 0,
            reserved16: 0,
            index3_null,
            data_null: ((options as i32 & 0x0f00) << 8) | null_low as i32,
            null_value: 0,
        };
        format_ok(high_start <= 0x110000 && result.data_length >= 128)?;
        format_ok(result.index_length >= result.fast_limit() >> 6)?;
        format_ok(result.byte_len() % 4 == 0 && (width != 1 || indexes % 2 == 0))?;
        Ok(result)
    }

    fn fast_limit(&self) -> i32 {
        if self.kind == FAST {
            0x10000
        } else {
            0x1000
        }
    }

    fn byte_len(&self) -> usize {
        // Lengths are bounded by the header's 16-bit index and 20-bit data fields.
        HEADER_BYTES
            + 2 * self.index_length as usize
            + [2, 4, 1][self.width as usize] * self.data_length as usize
    }

    fn validate(image: &[u32]) -> Outcome<Self> {
        format_ok(image.len() >= HEADER_BYTES / 4)?;
        let mut layout =
            Self::decode(unsafe { image.as_ptr().cast::<[u16; 8]>().read_unaligned() })?;
        format_ok(layout.byte_len() == std::mem::size_of_val(image))?;
        let index_length = layout.index_length as usize;
        let data_length = layout.data_length as usize;
        // Both slices are entirely within image by the exact length and
        // data-width checks above. No reference to guest storage is created.
        let base = unsafe { image.as_ptr().add(HEADER_BYTES / 4).cast::<u16>() };
        let index = unsafe { std::slice::from_raw_parts(base, index_length) };
        let data = unsafe {
            std::slice::from_raw_parts(
                base.add(index_length).cast::<u8>(),
                layout.byte_len() - HEADER_BYTES - 2 * index_length,
            )
        };
        let value = |i: usize| match layout.width {
            0 => u16::from_le_bytes(data.as_chunks::<2>().0[i]) as u32,
            1 => u32::from_le_bytes(data.as_chunks::<4>().0[i]),
            _ => data[i] as u32,
        };
        let fast = layout.fast_limit() as usize / 64;
        format_ok(index[0] == 0 && index[1] == 64)?;
        let high = layout.high_start as usize;
        let high_value = value(data_length - 2);
        let data_null = layout.data_null as usize;
        if data_null == NO_DATA_NULL {
            layout.null_value = high_value;
        } else {
            format_ok(data_null + 16 <= data_length)?;
            layout.null_value = value(data_null);
            format_ok((data_null..data_null + 16).all(|i| value(i) == layout.null_value))?;
        }
        for (slot, &block) in index[..fast].iter().enumerate() {
            let start = block as usize;
            format_ok(start + 64 <= data_length)?;
            if start == data_null {
                format_ok((start..start + 64).all(|i| value(i) == layout.null_value))?;
            }
            if slot * 64 >= high {
                format_ok((start..start + 64).all(|i| value(i) == high_value))?;
            }
        }

        // Range traversal skips the designated null blocks without reading
        // their contents. Verify they agree with individual value lookups.
        if !matches!(layout.index3_null, 0x7fff | 0xffff) {
            for slot in 0..32 {
                format_ok(data_block(index, layout.index3_null as usize, slot)? == data_null)?;
            }
        }
        if high > layout.fast_limit() as usize {
            // Small tries also encode the prefix below U+1000, while fast
            // tries omit the four index-1 entries covering the BMP.
            let (first, bias) = if layout.kind == FAST {
                (0x10000, 1024 - 4)
            } else {
                (0, 64)
            };
            for cp in (first..high).step_by(512) {
                let i2 = *index.get(bias + (cp >> 14)).ok_or(U_INVALID_FORMAT_ERROR)? as usize;
                let i3 = *index
                    .get(i2 + ((cp >> 9) & 31))
                    .ok_or(U_INVALID_FORMAT_ERROR)? as usize;
                format_ok(!matches!(i3, 0x7fff | 0xffff))?;
                for slot in 0..32 {
                    format_ok(data_block(index, i3, slot)? + 16 <= data_length)?;
                }
            }
        }
        Ok(layout)
    }
}

// Arc keeps the native trie and its binary backing alive through reentrant
// range callbacks, even when the guest closes its handle. Drop the native
// object before the bytes it may still reference.
struct Immutable {
    native: Native,
    _image: Option<Vec<u32>>,
    _guest: Vec<u64>,
    layout: TrieView,
}

fn tries() -> &'static Mutex<HashMap<usize, Arc<Immutable>>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Arc<Immutable>>>> = OnceLock::new();
    TABLE.get_or_init(Mutex::default)
}

fn immutable(handle: *const c_void) -> Outcome<Arc<Immutable>> {
    tries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(handle as usize))
        .cloned()
        .ok_or(U_ILLEGAL_ARGUMENT_ERROR)
}

fn register_trie(
    native: Native,
    mut layout: TrieView,
    image: Vec<u32>,
    pin: bool,
) -> Outcome<*mut c_void> {
    let body = layout.byte_len() - HEADER_BYTES;
    let mut guest = words::<u64>((VIEW_BYTES + body).div_ceil(8))?;
    let view = guest.as_mut_ptr().cast::<u8>();
    let tables = view.wrapping_add(VIEW_BYTES);
    layout.index = tables as usize;
    layout.data = layout.index + layout.index_length as usize * 2;
    unsafe {
        view.cast::<TrieView>().write_unaligned(layout);
        std::ptr::copy_nonoverlapping(image.as_ptr().cast::<u8>().add(HEADER_BYTES), tables, body);
    }
    let trie = Immutable {
        native,
        _image: pin.then_some(image),
        _guest: guest,
        layout,
    };
    tries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(view as usize, Arc::new(trie));
    Ok(view.cast())
}

unsafe fn serialize(
    raw: *const c_void,
    write: ToBinary,
    length: usize,
    err: &mut i32,
) -> Outcome<Vec<u32>> {
    format_ok((HEADER_BYTES..=MAX_BYTES).contains(&length) && length % 4 == 0)?;
    let mut image = words::<u32>(length / 4)?;
    let actual = write(raw, image.as_mut_ptr().cast(), length as i32, err);
    if u_failure(*err) {
        return Err(*err);
    }
    format_ok(actual == length as i32)?;
    Ok(image)
}

pub unsafe extern "win64" fn umutablecptrie_buildImmutable(
    handle: *mut c_void,
    kind: i32,
    width: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        require((0..=1).contains(&kind) && (0..=2).contains(&width))?;
        let build = icu_sym!(
            "umutablecptrie_buildImmutable",
            unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let write = icu_sym!("ucptrie_toBinary", ToBinary).ok_or(U_UNSUPPORTED_ERROR)?;
        let close = close_trie()?;
        // A successful build clears the builder for reuse.
        let raw = with_builder(handle, |p| build(p, kind, width, err))?;
        let native = Native::new(raw, *err, close)?;
        let mut preflight = U_ZERO_ERROR;
        let length = write(raw, null_mut(), 0, &mut preflight);
        if preflight != U_BUFFER_OVERFLOW_ERROR {
            return Err(if u_failure(preflight) {
                preflight
            } else {
                U_INTERNAL_PROGRAM_ERROR
            });
        }
        let image = serialize(raw, write, length as usize, err)?;
        let layout = TrieView::validate(&image)?;
        register_trie(native, layout, image, false)
    })
}

pub unsafe extern "win64" fn ucptrie_openFromBinary(
    kind: i32,
    width: i32,
    data: *const c_void,
    length: i32,
    actual_length: *mut i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        // Both binary APIs require four-byte alignment, independently of
        // the Win64 caller's potentially unaligned scalar out parameters.
        require((-1..=1).contains(&kind) && (-1..=2).contains(&width))?;
        require(length > 0 && !data.is_null() && data as usize & 3 == 0)?;
        optional_output(actual_length)?;
        format_ok(length as usize >= HEADER_BYTES)?;
        require(text_span(data.cast::<u8>(), HEADER_BYTES, false))?;
        let header = data.cast::<[u16; 8]>().read_unaligned();
        let bytes = TrieView::decode(header)?.byte_len();
        format_ok(bytes <= length as usize)?;
        require(text_span(data.cast::<u8>(), bytes, false))?;
        // The input may contain additional records. Copy only this trie
        // and repeat the header checks on the immutable snapshot.
        let mut image = words::<u32>(bytes / 4)?;
        std::ptr::copy_nonoverlapping(data.cast::<u8>(), image.as_mut_ptr().cast(), bytes);
        let layout = TrieView::validate(&image)?;
        format_ok(
            (kind == -1 || kind == layout.kind as i32)
                && (width == -1 || width == layout.width as i32),
        )?;
        let open = icu_sym!(
            "ucptrie_openFromBinary",
            unsafe extern "C" fn(i32, i32, *const c_void, i32, *mut i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let close = close_trie()?;
        let mut actual = 0;
        let raw = open(
            kind,
            width,
            image.as_ptr().cast(),
            bytes as i32,
            &mut actual,
            err,
        );
        let native = Native::new(raw, *err, close)?;
        format_ok(actual == bytes as i32)?;
        let result = register_trie(native, layout, image, true)?;
        if !actual_length.is_null() {
            actual_length.write_unaligned(actual);
        }
        Ok(result)
    })
}

pub unsafe extern "win64" fn ucptrie_toBinary(
    handle: *const c_void,
    data: *mut c_void,
    capacity: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let trie = immutable(handle)?;
        require(capacity >= 0 && (capacity == 0 || (!data.is_null() && data as usize & 3 == 0)))?;
        let write = icu_sym!("ucptrie_toBinary", ToBinary).ok_or(U_UNSUPPORTED_ERROR)?;
        let n = trie.layout.byte_len();
        // A short buffer is untouched, even when nonempty.
        if (capacity as usize) < n {
            *err = U_BUFFER_OVERFLOW_ERROR;
            return Ok(n as i32);
        }
        output(data.cast::<u8>(), n as i32)?;
        let image = serialize(trie.native.ptr(), write, n, err)?;
        std::ptr::copy_nonoverlapping(image.as_ptr().cast::<u8>(), data.cast(), n);
        Ok(n as i32)
    })
}

pub unsafe extern "win64" fn ucptrie_close(handle: *mut c_void) {
    tries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(handle as usize));
}

pub unsafe extern "win64" fn ucptrie_get(handle: *const c_void, c: i32) -> u32 {
    let Ok(trie) = immutable(handle) else {
        return 0;
    };
    let Some(get) = icu_sym!(
        "ucptrie_get",
        unsafe extern "C" fn(*const c_void, i32) -> u32
    ) else {
        return 0;
    };
    get(trie.native.ptr(), c)
}

pub unsafe extern "win64" fn ucptrie_getType(handle: *const c_void) -> i32 {
    let Ok(trie) = immutable(handle) else {
        return -1;
    };
    let Some(get) = icu_sym!(
        "ucptrie_getType",
        unsafe extern "C" fn(*const c_void) -> i32
    ) else {
        return -1;
    };
    get(trie.native.ptr())
}

pub unsafe extern "win64" fn ucptrie_getValueWidth(handle: *const c_void) -> i32 {
    let Ok(trie) = immutable(handle) else {
        return -1;
    };
    let Some(get) = icu_sym!(
        "ucptrie_getValueWidth",
        unsafe extern "C" fn(*const c_void) -> i32
    ) else {
        return -1;
    };
    get(trie.native.ptr())
}

// These three functions are exported for inline guest macros. Their native
// implementations assume the macros have already checked these arguments.
pub unsafe extern "win64" fn ucptrie_internalSmallIndex(handle: *const c_void, c: i32) -> i32 {
    let Ok(trie) = immutable(handle) else {
        return -1;
    };
    let high = trie.layout.high_start;
    let first = if trie.layout.kind == FAST { 0x10000 } else { 0 };
    if high <= trie.layout.fast_limit() || !(first..high).contains(&c) {
        return -1;
    }
    let Some(index) = icu_sym!(
        "ucptrie_internalSmallIndex",
        unsafe extern "C" fn(*const c_void, i32) -> i32
    ) else {
        return -1;
    };
    index(trie.native.ptr(), c)
}

pub unsafe extern "win64" fn ucptrie_internalSmallU8Index(
    handle: *const c_void,
    lead_trail: i32,
    t2: u8,
    t3: u8,
) -> i32 {
    let Ok(trie) = immutable(handle) else {
        return -1;
    };
    if !(0x10..=0x10f).contains(&lead_trail) || t2 > 63 || t3 > 63 {
        return -1;
    }
    let Some(index) = icu_sym!(
        "ucptrie_internalSmallU8Index",
        unsafe extern "C" fn(*const c_void, i32, u8, u8) -> i32
    ) else {
        return -1;
    };
    index(trie.native.ptr(), lead_trail, t2, t3)
}

pub unsafe extern "win64" fn ucptrie_internalU8PrevIndex(
    handle: *const c_void,
    c: i32,
    start: *const u8,
    src: *const u8,
) -> i32 {
    let Ok(trie) = immutable(handle) else {
        return -1;
    };
    if trie.layout.kind != FAST || !(0x80..=0xff).contains(&c) || start.is_null() || src < start {
        return -1;
    }
    // src points at the final byte already consumed by FAST_U8_PREV.
    // ICU examines up to seven preceding bytes and packs the number of
    // additional bytes consumed into the low three bits of the result.
    let n = (src as usize - start as usize).min(7);
    let begin = src.wrapping_sub(n);
    if !text_span(begin, n + 1, false) {
        return -1;
    }
    let Some(index) = icu_sym!(
        "ucptrie_internalU8PrevIndex",
        unsafe extern "C" fn(*const c_void, i32, *const u8, *const u8) -> i32
    ) else {
        return -1;
    };
    let mut bytes = [0u8; 8];
    std::ptr::copy_nonoverlapping(begin, bytes.as_mut_ptr(), n + 1);
    index(trie.native.ptr(), c, bytes.as_ptr(), bytes.as_ptr().add(n))
}

struct Range {
    start: i32,
    option: i32,
    surrogate: u32,
    filter: PropertyFilter,
    value: *mut u32,
}

impl Range {
    unsafe fn valid(&self) -> bool {
        (0..=0x10ffff).contains(&self.start)
            && (0..=2).contains(&self.option)
            && (self.filter.callback == 0 || valid_callback(self.filter.callback))
            && optional_output(self.value).is_ok()
    }

    unsafe fn read(&self, raw: *const c_void, get_range: GetRange) -> i32 {
        let mut value = 0u32;
        let out = if self.value.is_null() {
            null_mut()
        } else {
            &mut value
        };
        let end = get_range(
            raw,
            self.start,
            self.option,
            self.surrogate,
            (self.filter.callback != 0).then_some(filter_property as Filter),
            std::ptr::addr_of!(self.filter).cast(),
            out,
        );
        if end >= self.start && !self.value.is_null() {
            // A guest filter can release the mapping during enumeration.
            if !text_span(self.value, 1, true) {
                return -1;
            }
            self.value.write_unaligned(value);
        }
        end
    }
}

pub unsafe extern "win64" fn ucptrie_getRange(
    handle: *const c_void,
    start: i32,
    option: i32,
    surrogate: u32,
    filter: usize,
    context: *const c_void,
    value: *mut u32,
) -> i32 {
    let range = Range {
        start,
        option,
        surrogate,
        filter: PropertyFilter {
            callback: filter,
            context,
        },
        value,
    };
    if !range.valid() {
        return -1;
    }
    let Ok(trie) = immutable(handle) else {
        return -1;
    };
    let Some(get) = icu_sym!("ucptrie_getRange", GetRange) else {
        return -1;
    };
    range.read(trie.native.ptr(), get)
}

pub unsafe extern "win64" fn umutablecptrie_getRange(
    handle: *const c_void,
    start: i32,
    option: i32,
    surrogate: u32,
    filter: usize,
    context: *const c_void,
    value: *mut u32,
) -> i32 {
    let range = Range {
        start,
        option,
        surrogate,
        filter: PropertyFilter {
            callback: filter,
            context,
        },
        value,
    };
    if !range.valid() {
        return -1;
    }
    let Some(get) = icu_sym!("umutablecptrie_getRange", GetRange) else {
        return -1;
    };
    if filter == 0 {
        return with_builder(handle, |p| range.read(p, get)).unwrap_or(-1);
    }
    // Enumerate an independent copy so the filter can reenter the original
    // builder, mutate it or close it without invalidating ICU's traversal.
    let mut err = U_ZERO_ERROR;
    let Ok(snapshot) = clone_builder(handle, &mut err) else {
        return -1;
    };
    range.read(snapshot.ptr(), get)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[repr(align(8))]
    struct Odd([u8; 16]);

    impl Odd {
        fn field<T>(&mut self, n: usize) -> *mut T {
            self.0.as_mut_ptr().wrapping_add(1 + 4 * n).cast()
        }
    }

    unsafe fn populated() -> *mut c_void {
        let mut err = 0;
        let b = umutablecptrie_open(7, 0xbad0_f00d, &mut err);
        umutablecptrie_setRange(b, 65, 90, 0x1234_5678, &mut err);
        umutablecptrie_set(b, 0x1f914, 0x9999_0077, &mut err);
        assert_eq!(err, 0);
        b
    }

    unsafe fn binary(trie: *const c_void) -> Vec<u32> {
        let mut err = 0;
        let n = ucptrie_toBinary(trie, null_mut(), 0, &mut err);
        assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
        assert!(n >= 16 && n % 4 == 0);
        let mut image = vec![0x8912_0001; n as usize / 4];
        err = 0;
        assert_eq!(
            ucptrie_toBinary(trie, image.as_mut_ptr().cast(), n - 1, &mut err),
            n
        );
        assert_eq!(err, U_BUFFER_OVERFLOW_ERROR);
        assert!(image.iter().all(|&x| x == 0x8912_0001));
        err = 0;
        assert_eq!(
            ucptrie_toBinary(trie, image.as_mut_ptr().cast(), n, &mut err),
            n
        );
        assert_eq!((err, image[0]), (0, 0x54726933));
        image
    }

    #[test]
    fn builder_clone_range_clear_and_widths() {
        unsafe {
            let mut odd = Odd([0; 16]);
            let status = odd.field::<i32>(0);
            for kind in 0..=1 {
                for (width, mask) in [(0, 0xffff), (1, u32::MAX), (2, 0xff)] {
                    let builder = populated();
                    status.write_unaligned(U_USING_DEFAULT_WARNING);
                    let copy = umutablecptrie_clone(builder, status);
                    assert_eq!(status.read_unaligned(), U_USING_DEFAULT_WARNING);
                    assert_eq!(umutablecptrie_get(copy, -1), 0xbad0_f00d);
                    assert_eq!(umutablecptrie_get(copy, 90), 0x1234_5678);
                    assert_eq!(umutablecptrie_get(copy, 91), 7);
                    umutablecptrie_set(copy, 65, 45, status);
                    assert_eq!(umutablecptrie_get(copy, 65), 45);
                    assert_eq!(umutablecptrie_get(builder, 65), 0x1234_5678);
                    umutablecptrie_close(copy);

                    assert!(umutablecptrie_buildImmutable(builder, -1, width, status).is_null());
                    assert_eq!(status.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
                    status.write_unaligned(0);
                    let trie = umutablecptrie_buildImmutable(builder, kind, width, status);
                    assert_eq!(status.read_unaligned(), 0);
                    assert_eq!(ucptrie_getType(trie), kind);
                    assert_eq!(ucptrie_getValueWidth(trie), width);
                    assert_eq!(umutablecptrie_get(builder, 65), 7);
                    umutablecptrie_close(builder);
                    assert_eq!(ucptrie_get(trie, 65), 0x1234_5678 & mask);
                    assert_eq!(ucptrie_get(trie, 0x1f914), 0x9999_0077 & mask);
                    assert_eq!(ucptrie_get(trie, 0x110000), 0xbad0_f00d & mask);
                    let mut image = binary(trie);
                    let size = (4 * image.len()) as i32;
                    image.push(0xf000_3456);
                    ucptrie_close(trie);
                    let actual = odd.field::<i32>(1);
                    let reopened = ucptrie_openFromBinary(
                        -1,
                        -1,
                        image.as_ptr().cast(),
                        size + 4,
                        actual,
                        status,
                    );
                    assert_eq!(status.read_unaligned(), 0);
                    assert_eq!(actual.read_unaligned(), size);
                    assert_eq!(ucptrie_getType(reopened), kind);
                    assert_eq!(ucptrie_getValueWidth(reopened), width);
                    assert_eq!(binary(reopened), image[..image.len() - 1]);
                    image.fill(0);
                    assert_eq!(ucptrie_get(reopened, 0x1f914), 0x9999_0077 & mask);
                    let thawed = umutablecptrie_fromUCPTrie(reopened, status);
                    ucptrie_close(reopened);
                    assert_eq!(status.read_unaligned(), 0);
                    assert_eq!(umutablecptrie_get(thawed, 65), 0x1234_5678 & mask);
                    assert_eq!(umutablecptrie_get(thawed, -1), 0xbad0_f00d & mask);
                    umutablecptrie_close(thawed);
                }
            }
        }
    }

    #[test]
    fn property_maps_status_and_handle_rejection() {
        unsafe {
            let mut err = 0;
            let map = u_getIntPropertyMap(0x1005, &mut err); // General_Category
            let copy = umutablecptrie_fromUCPMap(map, &mut err);
            assert_eq!(err, 0);
            assert_eq!(umutablecptrie_get(copy, 65), 1);
            assert_eq!(umutablecptrie_get(copy, 0x301), 6);
            assert_eq!(ucptrie_getType(copy), -1);
            assert!(umutablecptrie_fromUCPMap(copy, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            umutablecptrie_setRange(copy, 90, 65, 42, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            umutablecptrie_set(copy, 0x110000, 4, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = U_PARSE_ERROR;
            umutablecptrie_set(copy, 65, 5, &mut err);
            assert_eq!(umutablecptrie_get(copy, 65), 1);
            assert!(
                ucptrie_openFromBinary(0, 1, 1 as *const _, 128, 1 as *mut _, &mut err).is_null()
            );
            assert_eq!(err, U_PARSE_ERROR);
            ucptrie_close(copy);
            assert_eq!(umutablecptrie_get(copy, 65), 1);
            umutablecptrie_close(copy);
            umutablecptrie_close(copy);
            err = 0;
            assert!(umutablecptrie_clone(null(), &mut err).is_null());
            assert_eq!(err, 0);
            assert!(umutablecptrie_clone(copy, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(umutablecptrie_get(copy, 65), 0);
            assert!(umutablecptrie_open(2, 4, null_mut()).is_null());
        }
    }

    #[test]
    fn invalid_binary_headers_offsets_and_alignment_leave_outputs_alone() {
        unsafe {
            let mut err = 0;
            let builder = populated();
            let trie = umutablecptrie_buildImmutable(builder, 0, 1, &mut err);
            umutablecptrie_close(builder);
            let image = binary(trie);
            let size = (image.len() * 4) as i32;
            let mut short = Odd([0xfa; 16]);
            let unaligned = short.field(0);
            assert_eq!(ucptrie_toBinary(trie, unaligned, 4, &mut err), 0);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(short.0, [0xfa; 16]);
            ucptrie_close(trie);
            ucptrie_close(trie);
            let mut actual = 77;
            err = 0;
            assert!(ucptrie_openFromBinary(-1, -1, unaligned, 4, &mut actual, &mut err).is_null());
            assert_eq!((err, actual), (U_ILLEGAL_ARGUMENT_ERROR, 77));
            for (kind, width, n, expected) in [
                (-2, 1, size, U_ILLEGAL_ARGUMENT_ERROR),
                (0, 3, size, U_ILLEGAL_ARGUMENT_ERROR),
                (0, 1, 0, U_ILLEGAL_ARGUMENT_ERROR),
                (0, 1, 15, U_INVALID_FORMAT_ERROR),
                (0, 1, size - 1, U_INVALID_FORMAT_ERROR),
                (1, 1, size, U_INVALID_FORMAT_ERROR),
                (0, 2, size, U_INVALID_FORMAT_ERROR),
            ] {
                err = 0;
                assert!(ucptrie_openFromBinary(
                    kind,
                    width,
                    image.as_ptr().cast(),
                    n,
                    &mut actual,
                    &mut err
                )
                .is_null());
                assert_eq!((err, actual), (expected, 77));
            }
            let read = |i: usize| image.as_ptr().cast::<u16>().add(i).read_unaligned() as usize;
            let cp = 0x1f914usize;
            let first = 8 + 1024 - 4 + (cp >> 14);
            let second = 8 + read(first) + ((cp >> 9) & 31);
            let third = 8 + read(second) + ((cp >> 4) & 31);
            assert!(third < 8 + read(3));
            for (word, bad) in [
                (0, 0),
                (2, 9),
                (2, 3),
                (3, 8),
                (4, 0),
                (5, 0x7ffe),
                (6, 0x7fff),
                (7, 0xffff),
                (8, 1),
                (8 + 7, 0xffff),
                (first, 0xffff),
                (second, 0x7ffe),
                (second, 0xfffe),
                (third, 0xffff),
            ] {
                let mut corrupt = image.clone();
                corrupt
                    .as_mut_ptr()
                    .cast::<u16>()
                    .add(word)
                    .write_unaligned(bad);
                err = 0;
                assert!(
                    ucptrie_openFromBinary(
                        -1,
                        -1,
                        corrupt.as_ptr().cast(),
                        size,
                        &mut actual,
                        &mut err
                    )
                    .is_null(),
                    "word {word}"
                );
                assert_eq!((err, actual), (U_INVALID_FORMAT_ERROR, 77));
            }
        }
    }

    #[test]
    fn packed_index_uses_two_high_bits_per_slot_and_checks_every_group() {
        let mut index = [0u16; 36];
        for group in 0..4 {
            index[group * 9] = 0x1be4;
            for i in 0..8 {
                index[group * 9 + 1 + i] = (100 * group + i) as u16;
            }
        }
        for slot in 0..32 {
            let high = [0, 1, 2, 3, 3, 2, 1, 0][slot % 8];
            assert_eq!(
                data_block(&index, 0x8000, slot),
                Ok((high << 16) + 100 * (slot / 8) + slot % 8)
            );
        }
        assert_eq!(
            data_block(&index[..35], 0x8000, 31),
            Err(U_INVALID_FORMAT_ERROR)
        );
    }

    #[test]
    fn dense_supplementary_blocks_round_trip_with_packed_indexes() {
        unsafe {
            let mut err = 0;
            let b = umutablecptrie_open(0, 0xffff_1111, &mut err);
            // Each 16-code-point block has a unique value. The data table
            // must span more than 65536 cells before the first null block.
            for cp in (0..0x12000).step_by(16) {
                umutablecptrie_setRange(b, cp, cp + 15, 0x8000_0000 | cp as u32, &mut err);
            }
            umutablecptrie_set(b, 0x1f914, 42, &mut err);
            let trie = umutablecptrie_buildImmutable(b, 0, 1, &mut err);
            umutablecptrie_close(b);
            assert_eq!(err, 0);
            let view = trie.cast::<TrieView>().read_unaligned();
            assert!(view.data_length > 0x10000);
            let image = binary(trie);
            ucptrie_close(trie);
            let n = (image.len() * 4) as i32;
            let restored =
                ucptrie_openFromBinary(0, 1, image.as_ptr().cast(), n, null_mut(), &mut err);
            assert_eq!(err, 0);
            assert_eq!(ucptrie_get(restored, 0x11fff), 0x8001_1ff0);
            let mut value = 77;
            assert_eq!(
                ucptrie_getRange(restored, 0x12000, 0, 0, 0, null(), &mut value),
                0x1f913
            );
            assert_eq!(value, 0);
            assert_eq!(ucptrie_get(restored, 0x1f914), 42);
            ucptrie_close(restored);
        }
    }

    #[test]
    fn guest_macro_tables_and_utf8_internal_indexes() {
        unsafe {
            let mut err = 0;
            let builder = populated();
            let trie = umutablecptrie_buildImmutable(builder, 0, 1, &mut err);
            umutablecptrie_close(builder);
            assert_eq!(err, 0);
            let view = trie.cast::<TrieView>().read_unaligned();
            assert_eq!(std::mem::offset_of!(TrieView, index3_null), 38);
            assert_eq!((view.kind, view.width), (0, 1));
            let index = view.index as *const u16;
            let data = view.data as *const u32;
            let ascii = index.add(1).read_unaligned() as usize + 1;
            assert_eq!(data.add(ascii).read_unaligned(), 0x1234_5678);
            let offset = ucptrie_internalSmallIndex(trie, 0x1f914);
            assert!((0..view.data_length).contains(&offset));
            assert_eq!(data.add(offset as usize).read_unaligned(), 0x9999_0077);
            assert_eq!(ucptrie_internalSmallU8Index(trie, 0x1f, 0x24, 0x14), offset);
            assert_eq!(
                ucptrie_internalSmallU8Index(trie, 0x1f, 0x3f, 0x3f),
                view.data_length - 2
            );
            let s = b"long prefix \xf0\x9f\xa4\x94";
            let src = s.as_ptr().add(s.len() - 1);
            assert_eq!(
                ucptrie_internalU8PrevIndex(trie, 0x94, s.as_ptr(), src),
                (offset << 3) | 3
            );
            assert_eq!(
                ucptrie_internalU8PrevIndex(trie, 0x94, src, src),
                (view.data_length - 1) << 3
            );
            assert_eq!(ucptrie_internalU8PrevIndex(trie, 0x94, src, s.as_ptr()), -1);
            assert_eq!(ucptrie_internalSmallIndex(trie, 0xff), -1);
            assert_eq!(ucptrie_internalSmallIndex(trie, view.high_start), -1);
            assert_eq!(ucptrie_internalSmallU8Index(trie, 0x1f, 0x80, 1), -1);
            // Corrupt the guest view. It never supplies the native pointers.
            trie.cast::<usize>().write_unaligned(1);
            data.cast_mut().add(ascii).write_unaligned(77);
            assert_eq!(ucptrie_get(trie, 65), 0x1234_5678);
            ucptrie_close(trie);
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FilterState {
        handle: usize,
        mutable: u32,
        calls: u32,
        before: u32,
        err: i32,
    }

    unsafe extern "win64" fn coalesce(
        context: u64,
        value: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let state_ptr = context as *mut FilterState;
        let mut state = state_ptr.read_unaligned();
        if state.calls == 0 {
            let h = state.handle as *mut c_void;
            if state.mutable != 0 {
                state.before = umutablecptrie_get(h, 65);
                umutablecptrie_set(h, 65, 3, &mut state.err);
            } else {
                state.before = ucptrie_get(h, 65);
                ucptrie_close(h);
            }
        }
        state.calls += 1;
        state_ptr.write_unaligned(state);
        (value & 3) | 0x8000_0000
    }

    #[test]
    fn filtered_ranges_release_locks_pin_owners_and_honor_surrogate_overrides() {
        unsafe {
            let mut odd = Odd([0xaa; 16]);
            let value = odd.field::<u32>(0);
            let mut err = 0;
            let builder = umutablecptrie_open(0, 44, &mut err);
            umutablecptrie_setRange(builder, 65, 69, 5, &mut err);
            umutablecptrie_setRange(builder, 70, 72, 9, &mut err);
            let source = umutablecptrie_clone(builder, &mut err);
            let trie = umutablecptrie_buildImmutable(source, 0, 1, &mut err);
            umutablecptrie_close(source);
            assert_eq!(err, 0);
            assert_eq!(
                umutablecptrie_getRange(builder, 65, 0, 0, 0, null(), null_mut()),
                69
            );
            assert_eq!(
                umutablecptrie_getRange(builder, 0xd800, 1, 10, 0, null(), value),
                0xdbff
            );
            assert_eq!(value.read_unaligned(), 10);
            assert_eq!(
                ucptrie_getRange(trie, 0xd800, 2, 11, 0, null(), value),
                0xdfff
            );
            assert_eq!(value.read_unaligned(), 11);
            assert_eq!(ucptrie_getRange(trie, -1, 0, 0, 0, null(), value), -1);
            assert_eq!(ucptrie_getRange(trie, 0x110000, 0, 0, 0, null(), value), -1);
            assert_eq!(
                umutablecptrie_getRange(builder, 65, 3, 0, 0, null(), value),
                -1
            );
            if !crate::has_guest_dispatcher() {
                assert_eq!(ucptrie_getRange(trie, 65, 0, 0, 1, null(), value), -1);
            }
            assert_eq!(value.read_unaligned(), 11);
            let filter = coalesce as *const () as usize;
            crate::register_native_va(filter as u64, filter);
            for (h, mutable) in [(builder, 1), (trie, 0)] {
                let mut state = FilterState {
                    handle: h as usize,
                    mutable,
                    calls: 0,
                    before: 0,
                    err: 0,
                };
                let context = std::ptr::addr_of_mut!(state).cast();
                let end = if mutable == 1 {
                    umutablecptrie_getRange(h, 65, 0, 0, filter, context, value)
                } else {
                    ucptrie_getRange(h, 65, 0, 0, filter, context, value)
                };
                assert_eq!(end, 72);
                assert_eq!(value.read_unaligned(), 0x8000_0001);
                assert_eq!((state.before, state.err), (5, 0));
                assert!(state.calls > 0);
            }
            assert_eq!(umutablecptrie_get(builder, 65), 3);
            assert_eq!(ucptrie_getType(trie), -1);
            assert_eq!((odd.0[0], odd.0[5]), (0xaa, 0xaa));
            umutablecptrie_close(builder);
        }
    }

    #[test]
    fn typed_trie_registrations() {
        let binary: unsafe extern "win64" fn(
            i32,
            i32,
            *const c_void,
            i32,
            *mut i32,
            *mut i32,
        ) -> *mut c_void = ucptrie_openFromBinary;
        let small: unsafe extern "win64" fn(*const c_void, i32, u8, u8) -> i32 =
            ucptrie_internalSmallU8Index;
        let set: unsafe extern "win64" fn(*mut c_void, i32, i32, u32, *mut i32) =
            umutablecptrie_setRange;
        type GuestRange = unsafe extern "win64" fn(
            *const c_void,
            i32,
            i32,
            u32,
            usize,
            *const c_void,
            *mut u32,
        ) -> i32;
        let mutable: GuestRange = umutablecptrie_getRange;
        let immutable: GuestRange = ucptrie_getRange;
        for (name, ptr) in [
            ("ucptrie_openFromBinary", binary as *const ()),
            ("ucptrie_internalSmallU8Index", small as *const ()),
            ("umutablecptrie_setRange", set as *const ()),
            ("umutablecptrie_getRange", mutable as *const ()),
            ("ucptrie_getRange", immutable as *const ()),
        ] {
            assert_eq!(crate::lookup("icu.dll", name), Some(ptr), "{name}");
        }
    }
}
