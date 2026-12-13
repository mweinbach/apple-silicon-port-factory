// Windows ABI checked against Wine 12.0-rc2 dlls/icu/icu.spec (Wine project
// authors, LGPL-2.1-or-later) and include/icu.h (© 2016–2025 Unicode, Inc.,
// Unicode-3.0). Semantics checked in libs/icucommon/{ubidi,ubidiln,ubidiwrt,
// ubiditransform}.cpp (Markus W. Scherer, Matitiahu Allouche, Lina Kemmel,
// IBM and others © 1999–2015, Unicode, Inc. and others © 2016+, Unicode-DFS-2016,
// see NOTICE.txt).
//! Bidirectional text, line views, guest character classifiers and transforms.

use super::*;
use std::collections::HashSet;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

const MAX_UNITS: usize = 32 * 1024 * 1024;
const DEFAULT_CLASS: i32 = 23;
const OTHER_NEUTRAL: i32 = 10;
type Close = unsafe extern "C" fn(*mut c_void);
type Classifier = unsafe extern "C" fn(*const c_void, i32) -> i32;

#[derive(Default)]
struct GuestClass {
    owner: usize,
    address: usize,
    context: usize,
}

// ubidi_setLine borrows storage in the paragraph. Pin that object through
// subsequent use of the line, even when the guest closes the paragraph.
struct Parent(Arc<Object>);

impl Parent {
    fn new(obj: &Arc<Object>) -> Self {
        obj.children.fetch_add(1, Ordering::AcqRel);
        Self(obj.clone())
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        self.0.children.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
struct Content {
    // Guest-visible identity from ubidi_getText. ICU uses the aligned copy.
    guest: usize,
    length: usize,
    text: Vec<u16>,
    levels: Vec<u8>,
    guest_levels: usize,
    parent: Option<Parent>,
}

#[derive(Default)]
struct Backing {
    content: Content,
    context: Option<(Vec<u16>, Vec<u16>)>,
    class: Arc<GuestClass>,
}

struct Object {
    raw: usize,
    close: Close,
    busy: AtomicBool,
    children: AtomicUsize,
    backing: Mutex<Backing>,
}

impl Drop for Object {
    fn drop(&mut self) {
        // Close before releasing any borrowed paragraph, callback or buffer.
        unsafe { (self.close)(self.raw as *mut c_void) };
    }
}

fn objects() -> &'static Mutex<HashMap<usize, Arc<Object>>> {
    static LIVE: OnceLock<Mutex<HashMap<usize, Arc<Object>>>> = OnceLock::new();
    LIVE.get_or_init(Mutex::default)
}

fn lookup_object(ptr: *const c_void) -> Option<Arc<Object>> {
    objects()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(ptr as usize))
        .cloned()
}

// Native operations can lazily create runs or levels, even on a const
// argument. Acquire a nonblocking lease, including the parent for views.
// Never hold a registry or backing mutex while ICU can call guest code.
struct Exclusive(Arc<Object>);

impl Exclusive {
    fn acquire(obj: Arc<Object>) -> Result<Self, i32> {
        obj.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| U_INVALID_STATE_ERROR)?;
        Ok(Self(obj))
    }
}

impl Drop for Exclusive {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

struct Lease {
    object: Exclusive,
    _parent: Option<Exclusive>,
}

impl Lease {
    fn acquire(ptr: *const c_void) -> Result<Self, i32> {
        Self::except(ptr, null())
    }

    fn except(ptr: *const c_void, held: *const c_void) -> Result<Self, i32> {
        let object = Exclusive::acquire(lookup_object(ptr).ok_or(U_ILLEGAL_ARGUMENT_ERROR)?)?;
        let parent = object
            .0
            .backing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .content
            .parent
            .as_ref()
            .map(|p| p.0.clone());
        let _parent = parent
            .filter(|p| p.raw != held as usize)
            .map(Exclusive::acquire)
            .transpose()?;
        Ok(Self { object, _parent })
    }

    fn backing(&self) -> std::sync::MutexGuard<'_, Backing> {
        self.object
            .0
            .backing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn can_replace(&self) -> Result<(), i32> {
        if self.object.0.children.load(Ordering::Acquire) == 0 {
            Ok(())
        } else {
            Err(U_INVALID_STATE_ERROR)
        }
    }
}

fn publish(ptr: *mut c_void, close: Close) -> *mut c_void {
    if !ptr.is_null() {
        let raw = ptr as usize;
        let obj = Object {
            raw,
            close,
            busy: AtomicBool::new(false),
            children: AtomicUsize::new(0),
            backing: Mutex::default(),
        };
        objects()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(raw, Arc::new(obj));
    }
    ptr
}

pub unsafe extern "win64" fn ubidi_open() -> *mut c_void {
    let Some(close) = icu_sym!("ubidi_close", Close) else {
        return null_mut();
    };
    let Some(open) = icu_sym!("ubidi_open", unsafe extern "C" fn() -> *mut c_void) else {
        return null_mut();
    };
    publish(open(), close)
}

pub unsafe extern "win64" fn ubidi_openSized(
    max_length: i32,
    max_runs: i32,
    status: *mut i32,
) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        require(max_length >= 0 && max_runs >= 0)?;
        // Bound signed internal byte counts for levels and runs.
        if max_length as usize > MAX_UNITS || max_runs as usize > MAX_UNITS {
            return Err(U_MEMORY_ALLOCATION_ERROR);
        }
        let close = icu_sym!("ubidi_close", Close).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "ubidi_openSized",
            unsafe extern "C" fn(i32, i32, *mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(publish(open(max_length, max_runs, err), close))
    })
}

pub unsafe extern "win64" fn ubidi_close(ptr: *mut c_void) {
    let object = objects()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(ptr as usize));
    drop(object);
}

unsafe fn text_copy(text: *const u16, len: i32) -> Result<Vec<u16>, i32> {
    let n = checked_text_len(text, len)?;
    if n > MAX_UNITS {
        return Err(U_MEMORY_ALLOCATION_ERROR);
    }
    let mut aligned = checked_wide_input(text, n as i32)?;
    aligned
        .try_reserve(1)
        .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
    aligned.push(0);
    Ok(aligned)
}

pub unsafe extern "win64" fn ubidi_setContext(
    ptr: *mut c_void,
    prologue: *const u16,
    pro_len: i32,
    epilogue: *const u16,
    epi_len: i32,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let lease = Lease::acquire(ptr)?;
        let set = icu_sym!(
            "ubidi_setContext",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, *const u16, i32, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let pro = text_copy(prologue, pro_len)?;
        let epi = text_copy(epilogue, epi_len)?;
        set(
            ptr,
            pro.as_ptr(),
            (pro.len() - 1) as i32,
            epi.as_ptr(),
            (epi.len() - 1) as i32,
            err,
        );
        if !u_failure(*err) {
            lease.backing().context = Some((pro, epi));
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ubidi_setPara(
    ptr: *mut c_void,
    text: *const u16,
    length: i32,
    para_level: u8,
    embedding_levels: *mut u8,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let lease = Lease::acquire(ptr)?;
        lease.can_replace()?;
        require(!text.is_null() && (para_level <= 125 || para_level >= 254))?;
        let set = icu_sym!(
            "ubidi_setPara",
            unsafe extern "C" fn(*mut c_void, *const u16, i32, u8, *mut u8, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let get = icu_sym!(
            "ubidi_getText",
            unsafe extern "C" fn(*const c_void) -> *const u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let aligned = text_copy(text, length)?;
        let n = aligned.len() - 1;
        let mut content = Content {
            guest: text as usize,
            text: aligned,
            length: n,
            ..Content::default()
        };
        let levels = if embedding_levels.is_null() || n == 0 {
            null_mut()
        } else {
            require(text_span(embedding_levels, n, true))?;
            content.levels = checked_text_input(embedding_levels, n as i32)?;
            content.guest_levels = embedding_levels as usize;
            content.levels.as_mut_ptr()
        };
        set(
            ptr,
            content.text.as_ptr(),
            n as i32,
            para_level,
            levels,
            err,
        );
        // ICU may adopt the new backing before discovering malformed levels.
        // An allocation error before adoption can instead retain the old text.
        let current = get(ptr);
        let mut backing = lease.backing();
        if current.is_null() || current == content.text.as_ptr() {
            backing.content = content;
        }
        if !u_failure(*err) {
            backing.context = None;
        }
        if !levels.is_null() {
            // A guest classifier can run during setPara. Recheck its buffer.
            require(text_span(embedding_levels, n, true))?;
            std::ptr::copy_nonoverlapping(levels, embedding_levels, n);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ubidi_setLine(
    para: *const c_void,
    start: i32,
    limit: i32,
    line: *mut c_void,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        require(para != line)?;
        let src = Lease::acquire(para).map_err(|_| U_INVALID_STATE_ERROR)?;
        let dst = Lease::except(line, para)?;
        dst.can_replace()?;
        let set = icu_sym!(
            "ubidi_setLine",
            unsafe extern "C" fn(*const c_void, i32, i32, *mut c_void, *mut i32)
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        set(para, start, limit, line, err);
        if !u_failure(*err) {
            let content = &src.backing().content;
            let offset = start as usize;
            let guest = (content.guest as *const u16).wrapping_add(offset) as usize;
            let guest_levels = if content.guest_levels == 0 {
                0
            } else {
                content.guest_levels + offset
            };
            dst.backing().content = Content {
                guest,
                guest_levels,
                length: (limit - start) as usize,
                parent: Some(Parent::new(&src.object.0)),
                ..Content::default()
            };
        }
        Ok(())
    })
}

unsafe extern "C" fn classify(state: *const c_void, code: i32) -> i32 {
    let callback = &*state.cast::<GuestClass>();
    if lookup_object(callback.owner as *const c_void).is_none() || !valid_callback(callback.address)
    {
        return DEFAULT_CLASS;
    }
    let class = crate::call_guest8(
        callback.address,
        callback.context as u64,
        code as u32 as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as i32;
    // A negative callback value must not reach ICU's direction bitsets.
    if (0..=DEFAULT_CLASS).contains(&class) {
        class
    } else {
        OTHER_NEUTRAL
    }
}

unsafe fn write_class(info: &GuestClass, address: *mut usize, context: *mut *const c_void) {
    if !address.is_null() {
        address.write_unaligned(info.address);
    }
    if !context.is_null() {
        context.write_unaligned(info.context as *const c_void);
    }
}

pub unsafe extern "win64" fn ubidi_getClassCallback(
    ptr: *mut c_void,
    address: *mut usize,
    context: *mut *const c_void,
) {
    if optional_output(address).is_err() || optional_output(context).is_err() {
        return;
    }
    if let Some(obj) = lookup_object(ptr) {
        let callback = obj
            .backing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .class
            .clone();
        write_class(&callback, address, context);
    }
}

pub unsafe extern "win64" fn ubidi_setClassCallback(
    ptr: *mut c_void,
    address: usize,
    context: *const c_void,
    old_address: *mut usize,
    old_context: *mut *const c_void,
    status: *mut i32,
) {
    with_status(status, (), |err| {
        let lease = Lease::acquire(ptr)?;
        require(address == 0 || valid_callback(address))?;
        optional_output(old_address)?;
        optional_output(old_context)?;
        let set = icu_sym!(
            "ubidi_setClassCallback",
            unsafe extern "C" fn(
                *mut c_void,
                Option<Classifier>,
                *const c_void,
                *mut Option<Classifier>,
                *mut *const c_void,
                *mut i32,
            )
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let info = Arc::new(GuestClass {
            owner: ptr as usize,
            address,
            context: context as usize,
        });
        let callback = (address != 0).then_some(classify as Classifier);
        set(
            ptr,
            callback,
            Arc::as_ptr(&info).cast(),
            null_mut(),
            null_mut(),
            err,
        );
        if !u_failure(*err) {
            let previous = std::mem::replace(&mut lease.backing().class, info);
            write_class(&previous, old_address, old_context);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ubidi_getCustomizedClass(ptr: *mut c_void, code: i32) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return OTHER_NEUTRAL;
    };
    icu_sym!(
        "ubidi_getCustomizedClass",
        unsafe extern "C" fn(*mut c_void, i32) -> i32
    )
    .map_or(OTHER_NEUTRAL, |get| get(ptr, code))
}

pub unsafe extern "win64" fn ubidi_setInverse(ptr: *mut c_void, inverse: i8) {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return;
    };
    if let Some(set) = icu_sym!("ubidi_setInverse", unsafe extern "C" fn(*mut c_void, i8)) {
        set(ptr, inverse);
    }
}

pub unsafe extern "win64" fn ubidi_isInverse(ptr: *mut c_void) -> i8 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!("ubidi_isInverse", unsafe extern "C" fn(*mut c_void) -> i8).map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_orderParagraphsLTR(ptr: *mut c_void, order: i8) {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return;
    };
    if let Some(set) = icu_sym!(
        "ubidi_orderParagraphsLTR",
        unsafe extern "C" fn(*mut c_void, i8)
    ) {
        set(ptr, order);
    }
}

pub unsafe extern "win64" fn ubidi_isOrderParagraphsLTR(ptr: *mut c_void) -> i8 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_isOrderParagraphsLTR",
        unsafe extern "C" fn(*mut c_void) -> i8
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_setReorderingMode(ptr: *mut c_void, mode: i32) {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return;
    };
    if (0..7).contains(&mode) {
        if let Some(set) = icu_sym!(
            "ubidi_setReorderingMode",
            unsafe extern "C" fn(*mut c_void, i32)
        ) {
            set(ptr, mode);
        }
    }
}

pub unsafe extern "win64" fn ubidi_getReorderingMode(ptr: *mut c_void) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getReorderingMode",
        unsafe extern "C" fn(*mut c_void) -> i32
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_setReorderingOptions(ptr: *mut c_void, options: u32) {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return;
    };
    if let Some(set) = icu_sym!(
        "ubidi_setReorderingOptions",
        unsafe extern "C" fn(*mut c_void, u32)
    ) {
        set(ptr, options);
    }
}

pub unsafe extern "win64" fn ubidi_getReorderingOptions(ptr: *mut c_void) -> u32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getReorderingOptions",
        unsafe extern "C" fn(*mut c_void) -> u32
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_getBaseDirection(text: *const u16, length: i32) -> i32 {
    let Ok(text) = text_copy(text, length) else {
        return 3;
    };
    icu_sym!(
        "ubidi_getBaseDirection",
        unsafe extern "C" fn(*const u16, i32) -> i32
    )
    .map_or(3, |get| get(text.as_ptr(), (text.len() - 1) as i32))
}

pub unsafe extern "win64" fn ubidi_getText(ptr: *const c_void) -> *const u16 {
    let Ok(lease) = Lease::acquire(ptr) else {
        return null();
    };
    let Some(get) = icu_sym!(
        "ubidi_getText",
        unsafe extern "C" fn(*const c_void) -> *const u16
    ) else {
        return null();
    };
    if get(ptr).is_null() {
        return null();
    }
    let guest = lease.backing().content.guest;
    guest as *const u16
}

pub unsafe extern "win64" fn ubidi_getDirection(ptr: *const c_void) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getDirection",
        unsafe extern "C" fn(*const c_void) -> i32
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_getLength(ptr: *const c_void) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getLength",
        unsafe extern "C" fn(*const c_void) -> i32
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_getProcessedLength(ptr: *const c_void) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getProcessedLength",
        unsafe extern "C" fn(*const c_void) -> i32
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_getResultLength(ptr: *const c_void) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getResultLength",
        unsafe extern "C" fn(*const c_void) -> i32
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_getParaLevel(ptr: *const c_void) -> u8 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getParaLevel",
        unsafe extern "C" fn(*const c_void) -> u8
    )
    .map_or(0, |get| get(ptr))
}

pub unsafe extern "win64" fn ubidi_getLevelAt(ptr: *const c_void, index: i32) -> u8 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_getLevelAt",
        unsafe extern "C" fn(*const c_void, i32) -> u8
    )
    .map_or(0, |get| get(ptr, index))
}

pub unsafe extern "win64" fn ubidi_getLevels(ptr: *mut c_void, status: *mut i32) -> *const u8 {
    with_status(status, null(), |err| {
        let lease = Lease::acquire(ptr).map_err(|_| U_INVALID_STATE_ERROR)?;
        let get = icu_sym!(
            "ubidi_getLevels",
            unsafe extern "C" fn(*mut c_void, *mut i32) -> *const u8
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let levels = get(ptr, err);
        if levels.is_null() || u_failure(*err) {
            return Ok(null());
        }
        // An explicit embedding array belongs to the caller. Map a borrowed
        // result back into that array, including a subview for a line.
        let c = &lease.backing().content;
        if c.guest_levels != 0 {
            let matches = if let Some(parent) = &c.parent {
                let source = parent.0.backing.lock().unwrap_or_else(|e| e.into_inner());
                let offset = (c.guest - source.content.guest) / 2;
                source.content.levels.as_ptr().wrapping_add(offset) == levels
            } else {
                c.levels.as_ptr() == levels
            };
            if matches {
                let guest = c.guest_levels as *mut u8;
                require(text_span(guest, c.length, true))?;
                std::ptr::copy_nonoverlapping(levels, guest, c.length);
                return Ok(guest.cast_const());
            }
        }
        Ok(levels)
    })
}

pub unsafe extern "win64" fn ubidi_countParagraphs(ptr: *mut c_void) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    icu_sym!(
        "ubidi_countParagraphs",
        unsafe extern "C" fn(*mut c_void) -> i32
    )
    .map_or(0, |count| count(ptr))
}

unsafe fn paragraph(
    ptr: *const c_void,
    index: i32,
    start: *mut i32,
    limit: *mut i32,
    level: *mut u8,
    status: *mut i32,
    by_index: bool,
) -> i32 {
    with_status(status, -1, |err| {
        let _lease = Lease::acquire(ptr).map_err(|_| U_INVALID_STATE_ERROR)?;
        optional_output(start)?;
        optional_output(limit)?;
        optional_output(level)?;
        let (mut a, mut b, mut l) = (0i32, 0i32, 0u8);
        let found = if by_index {
            let get = icu_sym!(
                "ubidi_getParagraphByIndex",
                unsafe extern "C" fn(*const c_void, i32, *mut i32, *mut i32, *mut u8, *mut i32)
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            get(ptr, index, &mut a, &mut b, &mut l, err);
            index
        } else {
            let get = icu_sym!(
                "ubidi_getParagraph",
                unsafe extern "C" fn(
                    *const c_void,
                    i32,
                    *mut i32,
                    *mut i32,
                    *mut u8,
                    *mut i32,
                ) -> i32
            )
            .ok_or(U_UNSUPPORTED_ERROR)?;
            get(ptr, index, &mut a, &mut b, &mut l, err)
        };
        if !u_failure(*err) {
            if !start.is_null() {
                start.write_unaligned(a);
            }
            if !limit.is_null() {
                limit.write_unaligned(b);
            }
            if !level.is_null() {
                level.write_unaligned(l);
            }
        }
        Ok(found)
    })
}

pub unsafe extern "win64" fn ubidi_getParagraph(
    ptr: *const c_void,
    index: i32,
    start: *mut i32,
    limit: *mut i32,
    level: *mut u8,
    status: *mut i32,
) -> i32 {
    paragraph(ptr, index, start, limit, level, status, false)
}

pub unsafe extern "win64" fn ubidi_getParagraphByIndex(
    ptr: *const c_void,
    index: i32,
    start: *mut i32,
    limit: *mut i32,
    level: *mut u8,
    status: *mut i32,
) {
    paragraph(ptr, index, start, limit, level, status, true);
}

pub unsafe extern "win64" fn ubidi_countRuns(ptr: *mut c_void, status: *mut i32) -> i32 {
    with_status(status, -1, |err| {
        let _lease = Lease::acquire(ptr).map_err(|_| U_INVALID_STATE_ERROR)?;
        let count = icu_sym!(
            "ubidi_countRuns",
            unsafe extern "C" fn(*mut c_void, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(count(ptr, err))
    })
}

pub unsafe extern "win64" fn ubidi_getLogicalRun(
    ptr: *const c_void,
    pos: i32,
    limit: *mut i32,
    level: *mut u8,
) {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return;
    };
    if optional_output(limit).is_err() || optional_output(level).is_err() {
        return;
    }
    let Some(get) = icu_sym!(
        "ubidi_getLogicalRun",
        unsafe extern "C" fn(*const c_void, i32, *mut i32, *mut u8)
    ) else {
        return;
    };
    let (mut end, mut l) = (-1i32, 0u8);
    get(ptr, pos, &mut end, &mut l);
    if end >= 0 {
        if !limit.is_null() {
            limit.write_unaligned(end);
        }
        if !level.is_null() {
            level.write_unaligned(l);
        }
    }
}

pub unsafe extern "win64" fn ubidi_getVisualRun(
    ptr: *mut c_void,
    index: i32,
    logical_start: *mut i32,
    length: *mut i32,
) -> i32 {
    let Ok(_lease) = Lease::acquire(ptr) else {
        return 0;
    };
    if optional_output(logical_start).is_err() || optional_output(length).is_err() {
        return 0;
    }
    let Some(get) = icu_sym!(
        "ubidi_getVisualRun",
        unsafe extern "C" fn(*mut c_void, i32, *mut i32, *mut i32) -> i32
    ) else {
        return 0;
    };
    let (mut start, mut n) = (-1i32, 0i32);
    let direction = get(ptr, index, &mut start, &mut n);
    if start >= 0 {
        if !logical_start.is_null() {
            logical_start.write_unaligned(start);
        }
        if !length.is_null() {
            length.write_unaligned(n);
        }
    }
    direction
}

pub unsafe extern "win64" fn ubidi_getVisualIndex(
    ptr: *mut c_void,
    logical: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        let _lease = Lease::acquire(ptr).map_err(|_| U_INVALID_STATE_ERROR)?;
        let get = icu_sym!(
            "ubidi_getVisualIndex",
            unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        Ok(get(ptr, logical, err))
    })
}

pub unsafe extern "win64" fn ubidi_getLogicalIndex(
    ptr: *mut c_void,
    visual: i32,
    status: *mut i32,
) -> i32 {
    with_status(status, -1, |err| {
        let _lease = Lease::acquire(ptr).map_err(|_| U_INVALID_STATE_ERROR)?;
        let get = icu_sym!(
            "ubidi_getLogicalIndex",
            unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let (_, _, count) = map_lengths(ptr)?;
        require((0..count).contains(&visual))?;
        Ok(get(ptr, visual, err))
    })
}

// Streaming input may include an unfinished suffix. Some ICU versions
// include it in getResultLength, even though no runs exist for those
// positions. Never hand such an index to ICU's unbounded run search.
unsafe fn map_lengths(ptr: *const c_void) -> Result<(i32, i32, i32), i32> {
    type Length = unsafe extern "C" fn(*const c_void) -> i32;
    let get = icu_sym!(
        "ubidi_getText",
        unsafe extern "C" fn(*const c_void) -> *const u16
    )
    .ok_or(U_UNSUPPORTED_ERROR)?;
    if get(ptr).is_null() {
        return Err(U_INVALID_STATE_ERROR);
    }
    let original = icu_sym!("ubidi_getLength", Length).ok_or(U_UNSUPPORTED_ERROR)?(ptr);
    let processed = icu_sym!("ubidi_getProcessedLength", Length).ok_or(U_UNSUPPORTED_ERROR)?(ptr);
    let result = icu_sym!("ubidi_getResultLength", Length).ok_or(U_UNSUPPORTED_ERROR)?(ptr);
    let suffix = original.saturating_sub(processed);
    let visual = result.saturating_sub(suffix).max(0);
    Ok((processed, result, visual))
}

unsafe fn index_map(ptr: *mut c_void, dest: *mut i32, status: *mut i32, visual: bool) {
    type GetMap = unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32);
    with_status(status, (), |err| {
        let _lease = Lease::acquire(ptr).map_err(|_| U_INVALID_STATE_ERROR)?;
        let get = if visual {
            icu_sym!("ubidi_getVisualMap", GetMap)
        } else {
            icu_sym!("ubidi_getLogicalMap", GetMap)
        }
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let (processed, result, visible) = map_lengths(ptr)?;
        let n = if visual { visible } else { processed };
        require(!dest.is_null())?;
        output(dest, n)?;
        if n == 0 {
            return Ok(());
        }
        // ICU writes intermediate entries before removing controls or
        // inserting marks. Only copy the final logical/visual length out.
        let capacity = result.max(processed).max(1) as usize;
        let mut map = Vec::<i32>::new();
        map.try_reserve_exact(capacity)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        map.resize(capacity, -1);
        get(ptr, map.as_mut_ptr(), err);
        if !u_failure(*err) {
            for (i, &value) in map[..n as usize].iter().enumerate() {
                dest.add(i).write_unaligned(value);
            }
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn ubidi_getLogicalMap(
    ptr: *mut c_void,
    dest: *mut i32,
    status: *mut i32,
) {
    index_map(ptr, dest, status, false);
}

pub unsafe extern "win64" fn ubidi_getVisualMap(
    ptr: *mut c_void,
    dest: *mut i32,
    status: *mut i32,
) {
    index_map(ptr, dest, status, true);
}

pub unsafe extern "win64" fn ubidi_writeReordered(
    ptr: *mut c_void,
    dest: *mut u16,
    capacity: i32,
    options: u16,
    status: *mut i32,
) -> i32 {
    with_status(status, 0, |err| {
        let lease = Lease::acquire(ptr)?;
        let write = icu_sym!(
            "ubidi_writeReordered",
            unsafe extern "C" fn(*mut c_void, *mut u16, i32, u16, *mut i32) -> i32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let get = icu_sym!(
            "ubidi_getText",
            unsafe extern "C" fn(*const c_void) -> *const u16
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!get(ptr).is_null())?;
        let (text, len) = {
            let state = lease.backing();
            (state.content.guest as *const u16, state.content.length)
        };
        require(capacity >= 0 && !overlapping_wide(text, len, dest, capacity as usize))?;
        // Even a zero-capacity non-null target inside the input is rejected.
        require(
            (dest as usize) < text as usize || (dest as usize) >= text.wrapping_add(len) as usize,
        )?;
        dates::output(dest, capacity, |out| {
            write(ptr, out, capacity, options, err)
        })
    })
}

fn transforms() -> &'static Mutex<HashSet<usize>> {
    static LIVE: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    LIVE.get_or_init(Mutex::default)
}

pub unsafe extern "win64" fn ubiditransform_open(status: *mut i32) -> *mut c_void {
    with_status(status, null_mut(), |err| {
        icu_sym!("ubiditransform_close", Close).ok_or(U_UNSUPPORTED_ERROR)?;
        let open = icu_sym!(
            "ubiditransform_open",
            unsafe extern "C" fn(*mut i32) -> *mut c_void
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        let ptr = open(err);
        if !ptr.is_null() {
            transforms()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(ptr as usize);
        }
        Ok(ptr)
    })
}

pub unsafe extern "win64" fn ubiditransform_close(ptr: *mut c_void) {
    if transforms()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(ptr as usize))
    {
        if let Some(close) = icu_sym!("ubiditransform_close", Close) {
            close(ptr);
        }
    }
}

// Slots nine through eleven are distinct 8-byte Win64 stack arguments.
// Darwin would pack consecutive 32-bit values. Read the complete slots then
// narrow each one before invoking the actual native transform.
pub unsafe extern "win64" fn ubiditransform_transform(
    ptr: *mut c_void,
    src: *const u16,
    src_len: i32,
    dest: *mut u16,
    dest_size: i32,
    in_level: u8,
    in_order: i32,
    out_level: u8,
    out_order_slot: u64,
    mirror_slot: u64,
    shaping_slot: u64,
    status: *mut i32,
) -> u32 {
    with_status(status, 0, |err| {
        let transform = icu_sym!(
            "ubiditransform_transform",
            unsafe extern "C" fn(
                *mut c_void,
                *const u16,
                i32,
                *mut u16,
                i32,
                u8,
                i32,
                u8,
                i32,
                i32,
                u32,
                *mut i32,
            ) -> u32
        )
        .ok_or(U_UNSUPPORTED_ERROR)?;
        require(!src.is_null() && !dest.is_null())?;
        if src_len == 0 {
            return Ok(0);
        }
        let source = text_copy(src, src_len)?;
        let length = source.len() - 1;
        if dest_size == 0 || length == 0 {
            return Ok(0);
        }
        let capacity = checked_text_len(dest, dest_size)?;
        if capacity > MAX_UNITS {
            return Err(U_MEMORY_ALLOCATION_ERROR);
        }
        require(text_span(dest, capacity, true))?;
        // ICU updates its working text from the output after each step,
        // including a reorder reporting overflow. Provide scratch space
        // for a full reorder and possible Arabic ligature expansion.
        let mut staged = Vec::new();
        let space = capacity.max(2 * length + 1);
        staged
            .try_reserve_exact(space)
            .map_err(|_| U_MEMORY_ALLOCATION_ERROR)?;
        staged.resize(space, 0u16);
        let guest = dest.cast::<u8>();
        std::ptr::copy_nonoverlapping(guest, staged.as_mut_ptr().cast::<u8>(), capacity * 2);
        // NULL selects an ICU-managed temporary instance. Transform handles
        // have no external callbacks and are serialized through close.
        let handles = transforms().lock().unwrap_or_else(|e| e.into_inner());
        require(ptr.is_null() || handles.contains(&(ptr as usize)))?;
        let n = transform(
            ptr,
            source.as_ptr(),
            length as i32,
            staged.as_mut_ptr(),
            capacity as i32,
            in_level,
            in_order,
            out_level,
            out_order_slot as i32,
            mirror_slot as i32,
            shaping_slot as u32,
            err,
        );
        drop(handles);
        std::ptr::copy_nonoverlapping(staged.as_ptr().cast::<u8>(), guest, capacity * 2);
        Ok(n)
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::misc::icu) fn pins_text(ptr: *const c_void) -> bool {
        lookup_object(ptr).is_some_and(|obj| {
            !obj.backing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .content
                .text
                .is_empty()
        })
    }

    #[repr(align(8))]
    struct Bytes([u8; 128]);

    unsafe fn put(addr: *mut u16, value: &str) {
        for (i, unit) in value.encode_utf16().chain([0]).enumerate() {
            addr.add(i).write_unaligned(unit);
        }
    }

    unsafe fn assert_text(addr: *const u16, expected: &str) {
        for (i, unit) in expected.encode_utf16().chain([0]).enumerate() {
            assert_eq!(addr.add(i).read_unaligned(), unit, "unit {i}");
        }
    }

    #[test]
    fn mixed_paragraph_runs_and_maps_respect_odd_output_boundaries() {
        unsafe {
            let mut bytes = Bytes([0xaa; 128]);
            let base = bytes.0.as_mut_ptr().add(1);
            let text = base.cast::<u16>();
            let status = base.add(20).cast::<i32>();
            let map = base.add(26).cast::<i32>();
            let dest = base.add(62).cast::<u16>();
            let start = base.add(82).cast::<i32>();
            let end = base.add(88).cast::<i32>();
            put(text, "abc אבג");
            status.write_unaligned(0);
            let obj = ubidi_openSized(16, 4, status);
            assert!(!obj.is_null());
            assert_eq!(ubidi_getBaseDirection(text, -1), 0);
            ubidi_setPara(obj, text, -1, 254, null_mut(), status);
            assert_eq!(status.read_unaligned(), 0);
            assert_eq!(ubidi_getText(obj), text.cast_const());
            assert_eq!(ubidi_getDirection(obj), 2);
            assert_eq!(ubidi_getLength(obj), 7);
            assert_eq!(ubidi_getProcessedLength(obj), 7);
            assert_eq!(ubidi_getResultLength(obj), 7);
            assert_eq!(ubidi_countRuns(obj, status), 2);
            let levels = ubidi_getLevels(obj, status);
            assert!(!levels.is_null());
            assert_eq!(
                std::slice::from_raw_parts(levels, 7),
                &[0, 0, 0, 0, 1, 1, 1]
            );
            assert_eq!(ubidi_getLevelAt(obj, 4), 1);
            assert_eq!(ubidi_getLevelAt(obj, 7), 0);
            assert_eq!(ubidi_getVisualRun(obj, 1, start, end), 1);
            assert_eq!((start.read_unaligned(), end.read_unaligned()), (4, 3));
            ubidi_getVisualRun(obj, 2, start, end);
            assert_eq!((start.read_unaligned(), end.read_unaligned()), (4, 3));
            let mut level = 0;
            ubidi_getLogicalRun(obj, 5, end, &mut level);
            assert_eq!((end.read_unaligned(), level), (7, 1));
            ubidi_getLogicalMap(obj, map, status);
            for (i, value) in [0, 1, 2, 3, 6, 5, 4].into_iter().enumerate() {
                assert_eq!(map.add(i).read_unaligned(), value);
                assert_eq!(ubidi_getVisualIndex(obj, i as i32, status), value);
                assert_eq!(ubidi_getLogicalIndex(obj, value, status), i as i32);
            }
            ubidi_getVisualMap(obj, map, status);
            assert_eq!(map.add(4).read_unaligned(), 6);
            assert_eq!(map.add(6).read_unaligned(), 4);
            assert_eq!(map.add(7).read_unaligned() as u32, 0xaaaa_aaaa);
            assert_eq!(ubidi_writeReordered(obj, null_mut(), 0, 0, status), 7);
            assert_eq!(status.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            status.write_unaligned(0);
            assert_eq!(ubidi_writeReordered(obj, dest, 7, 0, status), 7);
            assert_eq!(status.read_unaligned(), U_STRING_NOT_TERMINATED_WARNING);
            assert_eq!(dest.add(7).read_unaligned(), 0xaaaa);
            status.write_unaligned(0);
            assert_eq!(ubidi_writeReordered(obj, dest, 8, 0, status), 7);
            assert_text(dest, "abc גבא");
            assert_eq!(dest.add(8).read_unaligned(), 0xaaaa);
            assert_eq!(ubidi_writeReordered(obj, text.add(1), 3, 0, status), 0);
            assert_eq!(status.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            assert_text(text, "abc אבג");
            ubidi_close(obj);
        }
    }

    #[test]
    fn paragraph_views_keep_their_owner_alive_through_close_and_reuse() {
        unsafe {
            let mut bytes = Bytes([0; 128]);
            let text = bytes.0.as_mut_ptr().add(1).cast::<u16>();
            put(text, "abc\nאבג");
            let mut err = 0;
            let para = ubidi_open();
            let line = ubidi_open();
            ubidi_setPara(para, text, -1, 254, null_mut(), &mut err);
            assert_eq!(ubidi_countParagraphs(para), 2);
            let start = text.add(13).cast::<i32>();
            let limit = text.add(15).cast::<i32>();
            let mut level = 0;
            assert_eq!(
                ubidi_getParagraph(para, 5, start, limit, &mut level, &mut err),
                1
            );
            assert_eq!(
                (start.read_unaligned(), limit.read_unaligned(), level),
                (4, 7, 1)
            );
            ubidi_getParagraphByIndex(para, 0, start, limit, &mut level, &mut err);
            assert_eq!(
                (start.read_unaligned(), limit.read_unaligned(), level),
                (0, 4, 0)
            );
            ubidi_getParagraphByIndex(para, 2, start, limit, &mut level, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            assert_eq!(
                (start.read_unaligned(), limit.read_unaligned(), level),
                (0, 4, 0)
            );
            err = 0;
            ubidi_setLine(para, 2, 7, line, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            ubidi_setLine(para, 4, 6, line, &mut err);
            ubidi_setLine(para, 4, 7, line, &mut err);
            assert_eq!(err, 0);
            assert_eq!(ubidi_getParaLevel(line), 1);
            assert_eq!(ubidi_getText(line), text.add(4).cast_const());
            assert_eq!(ubidi_getLength(line), 3);
            ubidi_setPara(para, text, 3, 0, null_mut(), &mut err);
            assert_eq!(err, U_INVALID_STATE_ERROR);
            err = 0;
            let weak = Arc::downgrade(&lookup_object(para).unwrap());
            ubidi_close(para);
            assert!(weak.upgrade().is_some());
            assert_eq!(ubidi_getText(para), null());
            let dest = text.add(18);
            assert_eq!(ubidi_writeReordered(line, dest, 4, 0, &mut err), 3);
            assert_text(dest, "גבא");
            ubidi_setPara(line, text, 3, 0, null_mut(), &mut err);
            assert_eq!(err, 0);
            assert!(weak.upgrade().is_none());
            assert_eq!(ubidi_getText(line), text.cast_const());
            ubidi_close(line);
            ubidi_close(line);
        }
    }

    #[test]
    fn options_affect_control_removal_and_streaming_map_lengths() {
        unsafe {
            let mut err = 0;
            let obj = ubidi_open();
            ubidi_setInverse(obj, 1);
            assert_eq!(ubidi_isInverse(obj), 1);
            assert_eq!(ubidi_getReorderingMode(obj), 4);
            ubidi_setReorderingMode(obj, 2);
            ubidi_setReorderingMode(obj, 7);
            assert_eq!(ubidi_getReorderingMode(obj), 2);
            assert_eq!(ubidi_isInverse(obj), 0);
            ubidi_setReorderingMode(obj, 0);
            ubidi_orderParagraphsLTR(obj, 1);
            assert_eq!(ubidi_isOrderParagraphsLTR(obj), 1);
            ubidi_orderParagraphsLTR(obj, 0);
            ubidi_setReorderingOptions(obj, 3);
            assert_eq!(ubidi_getReorderingOptions(obj), 2);
            let text = [97u16, 0x200e, 98, 10, 116, 97, 105, 108];
            ubidi_setPara(obj, text.as_ptr(), 3, 0, null_mut(), &mut err);
            assert_eq!(ubidi_getResultLength(obj), 2);
            let mut map = [99; 9];
            ubidi_getLogicalMap(obj, map.as_mut_ptr(), &mut err);
            assert_eq!(&map[..4], &[0, -1, 1, 99]);
            map.fill(99);
            ubidi_getVisualMap(obj, map.as_mut_ptr(), &mut err);
            assert_eq!(&map[..3], &[0, 2, 99]);
            assert_eq!(ubidi_getVisualIndex(obj, 1, &mut err), -1);
            assert_eq!(ubidi_getLogicalIndex(obj, 1, &mut err), 2);
            assert_eq!(err, 0);
            ubidi_setReorderingOptions(obj, 6);
            ubidi_setPara(obj, text.as_ptr(), 8, 0, null_mut(), &mut err);
            assert_eq!(ubidi_getLength(obj), 8);
            assert_eq!(ubidi_getProcessedLength(obj), 4);
            map.fill(99);
            ubidi_getVisualMap(obj, map.as_mut_ptr(), &mut err);
            assert_eq!(&map[..5], &[0, 2, 3, 99, 99]);
            assert_eq!(ubidi_getLogicalIndex(obj, 3, &mut err), -1);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ubidi_close(obj);
        }
    }

    #[test]
    fn context_is_pinned_then_consumed_and_explicit_levels_are_writable() {
        unsafe {
            let mut err = 0;
            let obj = ubidi_open();
            let mut context = [0x5d0u16, 0];
            let text = [49u16, 50, 51, 0];
            ubidi_setContext(obj, context.as_ptr(), -1, null(), 0, &mut err);
            context[0] = 97;
            ubidi_setPara(obj, text.as_ptr(), -1, 254, null_mut(), &mut err);
            assert_eq!(ubidi_getParaLevel(obj), 1);
            assert_eq!(ubidi_getLevelAt(obj, 0), 2);
            ubidi_setPara(obj, text.as_ptr(), -1, 254, null_mut(), &mut err);
            assert_eq!(ubidi_getParaLevel(obj), 0);
            assert_eq!(context[0], 97);
            let mixed = [97u16, 0x5d0, 0x5d1];
            let mut levels = [0u8, 0, 0, 0xbb];
            ubidi_setPara(obj, mixed.as_ptr(), 3, 0, levels.as_mut_ptr(), &mut err);
            assert_eq!(err, 0);
            assert_eq!(levels, [0, 1, 1, 0xbb]);
            assert_eq!(ubidi_getLevels(obj, &mut err), levels.as_ptr());
            ubidi_setContext(obj, null(), 1, null(), 0, &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ubidi_close(obj);
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ClassState {
        obj: *mut c_void,
        calls: u32,
        matched: bool,
        close: bool,
    }

    unsafe extern "win64" fn custom_class(context: *const c_void, code: i32) -> i32 {
        let p = context.cast::<ClassState>().cast_mut();
        let mut state = p.read_unaligned();
        state.calls += 1;
        let mut addr = 0usize;
        let mut ctx = null();
        ubidi_getClassCallback(state.obj, &mut addr, &mut ctx);
        state.matched &= addr == custom_class as *const () as usize && ctx == context;
        if state.close {
            ubidi_close(state.obj);
        }
        p.write_unaligned(state);
        match code {
            97 => 1, // treat 'a' as right-to-left
            98 => -1,
            _ => DEFAULT_CLASS,
        }
    }

    #[test]
    fn guest_classifier_roundtrips_addresses_and_allows_reentrant_queries_and_close() {
        unsafe {
            let obj = ubidi_open();
            let mut bytes = Bytes([0; 128]);
            let base = bytes.0.as_mut_ptr().add(1);
            let state = base.cast::<ClassState>();
            state.write_unaligned(ClassState {
                obj,
                calls: 0,
                matched: true,
                close: false,
            });
            let addr = base.add(32).cast::<usize>();
            let context = base.add(42).cast::<*const c_void>();
            let callback = custom_class as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let mut err = 0;
            ubidi_setClassCallback(obj, callback, state.cast(), addr, context, &mut err);
            assert_eq!(err, 0);
            assert_eq!(addr.read_unaligned(), 0);
            assert_eq!(context.read_unaligned(), null());
            assert_eq!(ubidi_getCustomizedClass(obj, 97), 1);
            assert_eq!(ubidi_getCustomizedClass(obj, 98), OTHER_NEUTRAL);
            assert_eq!(ubidi_getCustomizedClass(obj, 99), 0);
            let text = [97u16, 97, 97];
            ubidi_setPara(obj, text.as_ptr(), 3, 254, null_mut(), &mut err);
            assert_eq!(ubidi_getParaLevel(obj), 1);
            assert!(state.read_unaligned().calls >= 6);
            assert!(state.read_unaligned().matched);
            if !crate::has_guest_dispatcher() {
                ubidi_setClassCallback(obj, state as usize, null(), addr, context, &mut err);
                assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
                err = 0;
            }
            ubidi_setClassCallback(obj, 0, null(), addr, context, &mut err);
            assert_eq!(addr.read_unaligned(), callback);
            assert_eq!(
                context.read_unaligned(),
                state.cast::<c_void>().cast_const()
            );
            assert_eq!(ubidi_getCustomizedClass(obj, 97), 0);
            let mut closing = state.read_unaligned();
            closing.close = true;
            closing.calls = 0;
            state.write_unaligned(closing);
            ubidi_setClassCallback(
                obj,
                callback,
                state.cast(),
                null_mut(),
                null_mut(),
                &mut err,
            );
            ubidi_setPara(obj, text.as_ptr(), 3, 254, null_mut(), &mut err);
            assert_eq!(err, 0);
            assert_eq!(state.read_unaligned().calls, 1);
            assert!(lookup_object(obj).is_none());
        }
    }

    #[test]
    fn transform_reads_distinct_stack_slots_and_uses_the_mirroring_option() {
        unsafe {
            let mut bytes = Bytes([0x5a; 128]);
            let text = bytes.0.as_mut_ptr().add(1).cast::<u16>();
            let out = text.add(14);
            let status = text.add(22).cast::<i32>();
            status.write_unaligned(0);
            put(text, "אב(ג)");
            let tx = ubiditransform_open(status);
            assert!(!tx.is_null());
            let high = 0xdead_beef_0000_0000u64;
            let run = |ptr, cap, mirror| {
                ubiditransform_transform(
                    ptr,
                    text,
                    -1,
                    out,
                    cap,
                    0,
                    0,
                    0,
                    high | 1,
                    high | mirror,
                    high,
                    status,
                )
            };
            assert_eq!(run(tx, 6, 0), 5);
            assert_text(out, ")ג(בא");
            assert_eq!(out.add(6).read_unaligned(), 0x5a5a);
            assert_eq!(run(tx, 6, 1), 5);
            assert_text(out, "(ג)בא");
            assert_eq!(run(null_mut(), 6, 1), 5);
            assert_text(out, "(ג)בא");
            assert_eq!(status.read_unaligned(), 0);
            assert_eq!(run(tx, 0, 0), 0);
            assert_eq!(status.read_unaligned(), 0);
            assert_eq!(run(tx, 2, 0), 0);
            assert_eq!(status.read_unaligned(), U_BUFFER_OVERFLOW_ERROR);
            status.write_unaligned(0);
            ubiditransform_close(tx);
            assert_eq!(run(tx, 6, 1), 0);
            assert_eq!(status.read_unaligned(), U_ILLEGAL_ARGUMENT_ERROR);
            ubiditransform_close(tx);
        }
    }

    #[test]
    fn invalid_text_bad_handles_and_sticky_failures_preserve_outputs() {
        unsafe {
            let mut err = 0;
            assert!(ubidi_openSized(-1, 0, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            let bad = 1usize as *mut c_void;
            let mut n = 77;
            assert_eq!(
                ubidi_getParagraph(bad, 0, &mut n, null_mut(), null_mut(), &mut err),
                -1
            );
            assert_eq!(n, 77);
            assert_eq!(ubidi_countRuns(bad, &mut err), -1);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            assert_eq!(ubidi_countRuns(bad, &mut err), -1);
            assert_eq!(err, U_INVALID_STATE_ERROR);
            assert_eq!(ubidi_countRuns(bad, bad.cast()), -1);
            ubidi_close(bad);
            err = 0;
            let obj = ubidi_open();
            ubidi_getLogicalMap(obj, &mut n, &mut err);
            assert_eq!((n, err), (77, U_INVALID_STATE_ERROR));
            err = 0;
            let text = [97u16, 0];
            ubidi_setPara(obj, text.as_ptr(), -1, 126, null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            ubidi_setPara(obj, bad.cast(), 1, 0, null_mut(), &mut err);
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            err = 0;
            ubidi_setPara(obj, text.as_ptr(), 0, 255, null_mut(), &mut err);
            assert_eq!(ubidi_getText(obj), text.as_ptr());
            assert_eq!(ubidi_getParaLevel(obj), 1);
            assert_eq!(ubidi_getLength(obj), 0);
            assert!(ubidi_getLevels(obj, &mut err).is_null());
            assert_eq!(err, U_ILLEGAL_ARGUMENT_ERROR);
            ubidi_close(obj);
        }
    }

    #[test]
    fn registrations_expose_typed_bidi_entry_points() {
        let para: unsafe extern "win64" fn(*mut c_void, *const u16, i32, u8, *mut u8, *mut i32) =
            ubidi_setPara;
        let line: unsafe extern "win64" fn(*const c_void, i32, i32, *mut c_void, *mut i32) =
            ubidi_setLine;
        let class: unsafe extern "win64" fn(
            *mut c_void,
            usize,
            *const c_void,
            *mut usize,
            *mut *const c_void,
            *mut i32,
        ) = ubidi_setClassCallback;
        let transform: unsafe extern "win64" fn(
            *mut c_void,
            *const u16,
            i32,
            *mut u16,
            i32,
            u8,
            i32,
            u8,
            u64,
            u64,
            u64,
            *mut i32,
        ) -> u32 = ubiditransform_transform;
        for (name, ptr) in [
            ("ubidi_setPara", para as *const ()),
            ("ubidi_setLine", line as *const ()),
            ("ubidi_setClassCallback", class as *const ()),
            ("ubiditransform_transform", transform as *const ()),
        ] {
            assert_eq!(crate::lookup("icu.dll", name), Some(ptr), "{name}");
        }
    }
}
