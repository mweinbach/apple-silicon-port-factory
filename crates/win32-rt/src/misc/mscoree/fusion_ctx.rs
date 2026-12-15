//! Fusion application context (`mscorwks.dll!CreateApplicationContext`).
//!
//! Verified against Wine 12 `dlls/fusion/fusion.spec`, Windows 10 SDK `fusion.h`
//! (`IApplicationContext`, IID `{7c23ff90-33af-11d3-95da-00a024a85b51}`),
//! .NET Reference Source (`mscorlib/microsoft/win32/fusionwrap.cs` `IApplicationContext`),
//! and retail AMD64 `mscorwks.dll` (`mscorwks.pdb`):
//! - `??_7CApplicationContext@@6B@` (RVA `0x7a100`): slots 0..8
//!   (`QueryInterface`, `AddRef`, `Release`, `SetContextNameObject`, `GetContextNameObject`,
//!   `Set`, `Get`, `GetDynamicDirectory`, `GetAppCacheDirectory`).
//! - `CApplicationContext::GetAppCacheDirectory` (RVA `0x27b054`, cold `0x48e210`):
//!   null `pdwSize` -> `E_INVALIDARG`; checks cached `__FUSION_APP_CACHE_DIRECTORY__` first;
//!   otherwise combines `CACHE_BASE` (single trailing `\` removed via `PathRemoveBackslashW`
//!   semantics, preserving roots) + `\` + `APP_NAME` into a `MAX_PATH` (260 WCHAR) buffer,
//!   returning `ERROR_NOT_FOUND` (`0x80070490`) if either property is absent and
//!   `ERROR_INSUFFICIENT_BUFFER` (`0x8007007a`) on length overflow or undersized output;
//!   caches `__FUSION_APP_CACHE_DIRECTORY__` only after a successful copy into `wzDynamicDir`.

use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::heap::{OutputSpan, OutputWatch};
use crate::kernel32::{guest, memory};
use crate::misc::combase::interface::MethodWatch;
use crate::strings::to_wide_z;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::copy_nonoverlapping;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

const E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const E_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32; // HRESULT_FROM_WIN32(ERROR_NOT_FOUND)
const APP_CTX_FLAGS_INTERFACE: u32 = 0x1;
const MAX_CTX_VALUE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CTX_KEYS: usize = 1024;
const MAX_PATH_CHARS: usize = 260;
const MAX_LIVE_CONTEXTS: usize = 4096;

const KEY_APP_CACHE_DIR: &str = "__fusion_app_cache_directory__";
const KEY_CACHE_BASE: &str = "cache_base";
const KEY_APP_NAME: &str = "app_name";
const KEY_DYNAMIC_BASE: &str = "dynamic_base";

pub(super) const IID_IApplicationContext: Guid = guid("7c23ff90-33af-11d3-95da-00a024a85b51");

// ---------------------------------------------------------------------------
// Private COM ownership & guarded guest IO
// ---------------------------------------------------------------------------

struct AppContextState {
    name_obj: Option<Arc<ComRef>>,
    props: HashMap<String, CtxValue>,
}

struct AppContextInner {
    state: Mutex<AppContextState>,
}

static LIVE_CONTEXTS: LazyLock<PrivateComTable<AppContextInner>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_CONTEXTS));

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

fn writable_direct(addr: usize, len: usize) -> bool {
    addr != 0
        && addr
            .checked_add(len)
            .is_some_and(|end| end <= isize::MAX as usize)
        && !LIVE_CONTEXTS.overlaps_any(addr, len)
        && memory::inaccessible(addr, len, true).is_none()
}

/// Callback-safe guest output span supporting direct mappings, clean
/// `MEM_WRITE_WATCH` pages, and writable 4 KiB subpages sharing a 16 KiB host
/// page with protected siblings. Never overlaps any `LIVE_CONTEXTS` header.
enum GuardedOut {
    Span {
        addr: usize,
        len: usize,
        span: OutputSpan,
    },
    Staged {
        addr: usize,
        len: usize,
        watch: OutputWatch,
        generation: u64,
    },
}

impl GuardedOut {
    unsafe fn capture(addr: usize, len: usize) -> Option<Self> {
        if addr == 0 || len == 0 {
            return None;
        }
        let end = addr.checked_add(len)?;
        if end > isize::MAX as usize || LIVE_CONTEXTS.overlaps_any(addr, len) {
            return None;
        }
        if memory::needs_io_write_staging(addr, len)
            || memory::write_watch_allocation(addr)
            || memory::write_watch_allocation(end - 1)
        {
            let watch = OutputWatch::new(addr, len)?;
            let generation = memory::allocation_generation(addr)?;
            if memory::allocation_generation(end - 1) != Some(generation)
                || !memory::guest_io_accessible(addr, len, true)
            {
                return None;
            }
            return Some(Self::Staged {
                addr,
                len,
                watch,
                generation,
            });
        }
        let span = OutputSpan::capture(addr, len, writable_direct)?;
        Some(Self::Span { addr, len, span })
    }

    fn io_watch(&self, size: usize) -> Option<(&OutputWatch, usize, Option<u64>)> {
        match self {
            Self::Span { addr, len, span } if size == *len => {
                let (watch, generation) = span.io_watch()?;
                Some((watch, *addr, generation))
            }
            Self::Staged {
                addr,
                len,
                watch,
                generation,
            } if size == *len && !LIVE_CONTEXTS.overlaps_any(*addr, size) => {
                Some((watch, *addr, Some(*generation)))
            }
            _ => None,
        }
    }

    unsafe fn write(&self, bytes: &[u8]) -> bool {
        match self {
            Self::Span { addr, len, span } => {
                if bytes.len() != *len {
                    return false;
                }
                span.publish(None, || {
                    copy_nonoverlapping(bytes.as_ptr(), *addr as *mut u8, bytes.len());
                })
            }
            Self::Staged {
                addr,
                len,
                watch,
                generation,
            } => {
                if bytes.len() != *len || LIVE_CONTEXTS.overlaps_any(*addr, bytes.len()) {
                    return false;
                }
                watch
                    .with_live(|| {
                        memory::write_guest_io_generation(*addr as *mut u8, bytes, *generation)
                            .is_ok()
                    })
                    .unwrap_or(false)
            }
        }
    }

    unsafe fn publish_pair(&self, a: &[u8], other: &Self, b: &[u8]) -> bool {
        match (self, other) {
            (
                Self::Span {
                    addr: addr_a,
                    len: len_a,
                    span: span_a,
                },
                Self::Span {
                    addr: addr_b,
                    len: len_b,
                    span: span_b,
                },
            ) => {
                if a.len() != *len_a || b.len() != *len_b {
                    return false;
                }
                span_a.publish(Some(span_b), || {
                    copy_nonoverlapping(a.as_ptr(), *addr_a as *mut u8, a.len());
                    copy_nonoverlapping(b.as_ptr(), *addr_b as *mut u8, b.len());
                })
            }
            _ => {
                let Some((watch_a, addr_a, gen_a)) = self.io_watch(a.len()) else {
                    return false;
                };
                let Some((watch_b, addr_b, gen_b)) = other.io_watch(b.len()) else {
                    return false;
                };
                watch_a
                    .with_pair(watch_b, || {
                        memory::write_guest_io_batch([(addr_a, gen_a, a), (addr_b, gen_b, b)])
                            .is_some()
                    })
                    .unwrap_or(false)
            }
        }
    }
}

unsafe fn read_wide_name(ptr: LPCWSTR) -> Result<String, HRESULT> {
    let bytes = guest::RecordInput::wide_bytes(ptr, 4096).map_err(|_| E_POINTER)?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

fn wide_to_le_bytes(words: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(words.len() * 2);
    for &w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}

// ---------------------------------------------------------------------------
// Callback-safe guest COM interface reference holder
// ---------------------------------------------------------------------------

struct ComRef {
    ptr: usize,
    methods: MethodWatch<2>,
}

impl ComRef {
    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let methods = MethodWatch::capture(ptr, [1, 2])?;
        let add_ref = methods.target(1)?;
        crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self {
            ptr: ptr as usize,
            methods,
        })
    }

    unsafe fn add_ref_guard(self: &Arc<Self>) -> Result<AddRefGuard, HRESULT> {
        let add_ref = self.methods.target(1)?;
        crate::call_guest8(add_ref, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(AddRefGuard {
            owner: Arc::clone(self),
            committed: false,
        })
    }

    unsafe fn release_once(&self) {
        if let Ok(release) = self.methods.target(2) {
            crate::call_guest8(release, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

impl Drop for ComRef {
    fn drop(&mut self) {
        unsafe {
            self.release_once();
        }
    }
}

struct AddRefGuard {
    owner: Arc<ComRef>,
    committed: bool,
}

impl AddRefGuard {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for AddRefGuard {
    fn drop(&mut self) {
        if !self.committed {
            unsafe {
                self.owner.release_once();
            }
        }
    }
}

enum CtxValue {
    Bytes(Vec<u8>),
    Interface(Arc<ComRef>),
}

// ---------------------------------------------------------------------------
// Pure app cache directory combination (`mscorwks.dll` RVA `0x27b054`)
// ---------------------------------------------------------------------------

fn strip_trailing_backslash(path: &str) -> &str {
    let bytes = path.as_bytes();
    let is_root = bytes == b"\\"
        || (bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\');
    if !is_root {
        path.strip_suffix('\\').unwrap_or(path)
    } else {
        path
    }
}

/// Pure combination and `MAX_PATH` (260 UTF-16 code units including NUL) length
/// limit matching `CApplicationContext::GetAppCacheDirectory` (`PathRemoveBackslashW`
/// + `StringCchPrintfW(..., MAX_PATH, L"%ws\\%ws", base, app)`).
///
/// Callers performing filesystem deletion or traversal must enforce their own
/// path-safety checks separately before or after calling this helper.
pub(in crate::misc) fn cache_directory(base: &str, app: &str) -> Result<String, HRESULT> {
    let trimmed = strip_trailing_backslash(base);
    let combined_units = trimmed
        .encode_utf16()
        .count()
        .saturating_add(1)
        .saturating_add(app.encode_utf16().count());
    if combined_units >= MAX_PATH_CHARS {
        return Err(E_INSUFFICIENT_BUFFER);
    }
    let mut out = String::with_capacity(trimmed.len() + 1 + app.len());
    out.push_str(trimmed);
    out.push('\\');
    out.push_str(app);
    Ok(out)
}

fn decode_wide_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

// ---------------------------------------------------------------------------
// `IApplicationContext` COM methods (slots 0..8)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn ctx_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(ppv_out) = GuardedOut::capture(ppv as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    let Ok(raw_iid) = guest::read::<16>(riid.cast()) else {
        let _ = ppv_out.write(&0usize.to_ne_bytes());
        return E_POINTER;
    };
    let iid = Guid::from_bytes(raw_iid);
    if !ppv_out.write(&0usize.to_ne_bytes()) {
        return E_POINTER;
    }
    let Some(state) = LIVE_CONTEXTS.pin(this) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IApplicationContext {
        if LIVE_CONTEXTS.add_ref_pinned(this, &state) == 0 {
            return E_OUTOFMEMORY;
        }
        if !ppv_out.write(&(this as usize).to_ne_bytes()) {
            LIVE_CONTEXTS.release_pinned(this, &state);
            return E_POINTER;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ctx_add_ref(this: *mut c_void) -> u32 {
    LIVE_CONTEXTS.add_ref(this)
}

unsafe extern "win64" fn ctx_release(this: *mut c_void) -> u32 {
    let (refs, dropped) = LIVE_CONTEXTS.release(this);
    drop(dropped);
    refs
}

unsafe extern "win64" fn ctx_set_name_object(this: *mut c_void, p_name: *mut c_void) -> HRESULT {
    let Some(state) = LIVE_CONTEXTS.pin(this) else {
        return E_INVALIDARG;
    };
    let next = if p_name.is_null() {
        None
    } else {
        match ComRef::retain(p_name) {
            Ok(r) => Some(Arc::new(r)),
            Err(hr) => return hr,
        }
    };
    let prev = {
        let mut st = state.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.name_obj, next)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ctx_get_name_object(
    this: *mut c_void,
    pp_name: *mut *mut c_void,
) -> HRESULT {
    let Some(out) = GuardedOut::capture(pp_name as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !out.write(&0usize.to_ne_bytes()) {
        return E_POINTER;
    }
    let Some(state) = LIVE_CONTEXTS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(name_ref) = ({
        let st = state.state.lock().unwrap_or_else(|e| e.into_inner());
        st.name_obj.clone()
    }) else {
        return S_OK;
    };
    // Call AddRef outside the mutex with a rollback guard so guest callbacks
    // cannot deadlock, UAF, or leak references if output publication fails.
    let out_guard = match name_ref.add_ref_guard() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !out.write(&(name_ref.ptr).to_ne_bytes()) {
        drop(out_guard);
        return E_POINTER;
    }
    out_guard.commit();
    S_OK
}

unsafe extern "win64" fn ctx_set(
    this: *mut c_void,
    sz_name: LPCWSTR,
    pv_value: *const c_void,
    cb_value: u32,
    dw_flags: u32,
) -> HRESULT {
    let Some(state) = LIVE_CONTEXTS.pin(this) else {
        return E_INVALIDARG;
    };
    if sz_name.is_null() || (dw_flags & !APP_CTX_FLAGS_INTERFACE) != 0 {
        return E_INVALIDARG;
    }
    let name = match read_wide_name(sz_name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if name.is_empty() {
        return E_INVALIDARG;
    }
    let key = name.to_ascii_lowercase();

    let new_val = if (dw_flags & APP_CTX_FLAGS_INTERFACE) != 0 {
        if pv_value.is_null() {
            None
        } else {
            match ComRef::retain(pv_value.cast_mut()) {
                Ok(r) => Some(CtxValue::Interface(Arc::new(r))),
                Err(hr) => return hr,
            }
        }
    } else if cb_value == 0 {
        if pv_value.is_null() {
            None
        } else {
            Some(CtxValue::Bytes(Vec::new()))
        }
    } else {
        let len = cb_value as usize;
        if len > MAX_CTX_VALUE_BYTES {
            return E_OUTOFMEMORY;
        }
        if pv_value.is_null() {
            return E_POINTER;
        }
        let mut buf = Vec::new();
        if buf.try_reserve_exact(len).is_err() {
            return E_OUTOFMEMORY;
        }
        buf.resize(len, 0);
        if !guest::RecordInput::new(pv_value as usize, len)
            .is_some_and(|input| input.copy(pv_value.cast(), &mut buf))
        {
            return E_POINTER;
        }
        Some(CtxValue::Bytes(buf))
    };

    let prev = {
        let mut st = state.state.lock().unwrap_or_else(|e| e.into_inner());
        match new_val {
            Some(v) => {
                let value_bytes = |v: &CtxValue| match v {
                    CtxValue::Bytes(data) => data.len(),
                    CtxValue::Interface(_) => 0,
                };
                let retained: usize = st
                    .props
                    .iter()
                    .filter(|(k, _)| *k != &key)
                    .map(|(_, v)| value_bytes(v))
                    .sum();
                if retained + value_bytes(&v) > MAX_CTX_VALUE_BYTES
                    || (!st.props.contains_key(&key)
                        && (st.props.len() >= MAX_CTX_KEYS || st.props.try_reserve(1).is_err()))
                {
                    drop(st);
                    drop(v);
                    return E_OUTOFMEMORY;
                }
                st.props.insert(key, v)
            }
            None => st.props.remove(&key),
        }
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ctx_get(
    this: *mut c_void,
    sz_name: LPCWSTR,
    pv_value: *mut c_void,
    pcb_value: *mut u32,
    dw_flags: u32,
) -> HRESULT {
    let Some(cb_out) = GuardedOut::capture(pcb_value as usize, size_of::<u32>()) else {
        return E_POINTER;
    };
    let Ok(cap_bytes) = guest::read::<4>(pcb_value.cast()) else {
        return E_POINTER;
    };
    let cap = u32::from_le_bytes(cap_bytes) as usize;

    let Some(state) = LIVE_CONTEXTS.pin(this) else {
        return E_INVALIDARG;
    };
    if sz_name.is_null() || (dw_flags & !APP_CTX_FLAGS_INTERFACE) != 0 {
        return E_INVALIDARG;
    }
    let name = match read_wide_name(sz_name) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if name.is_empty() {
        return E_INVALIDARG;
    }
    let key = name.to_ascii_lowercase();

    enum Found {
        Missing,
        Bytes(Vec<u8>),
        Interface(Arc<ComRef>),
    }

    let found = {
        let st = state.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.props.get(&key) {
            None => Found::Missing,
            Some(CtxValue::Bytes(b)) => Found::Bytes(b.clone()),
            Some(CtxValue::Interface(r)) => Found::Interface(Arc::clone(r)),
        }
    };

    match found {
        Found::Missing => {
            if !cb_out.write(&0u32.to_le_bytes()) {
                return E_POINTER;
            }
            E_NOT_FOUND
        }
        Found::Interface(com_ref) => {
            let needed = size_of::<*mut c_void>();
            if pv_value.is_null() || cap < needed {
                if !cb_out.write(&(needed as u32).to_le_bytes()) {
                    return E_POINTER;
                }
                return E_INSUFFICIENT_BUFFER;
            }
            if spans_overlap(
                pv_value as usize,
                needed,
                pcb_value as usize,
                size_of::<u32>(),
            ) {
                return E_POINTER;
            }
            let Some(val_out) = GuardedOut::capture(pv_value as usize, needed) else {
                let _ = cb_out.write(&(needed as u32).to_le_bytes());
                return E_POINTER;
            };
            let out_guard = match com_ref.add_ref_guard() {
                Ok(g) => g,
                Err(hr) => return hr,
            };
            if !val_out.publish_pair(
                &(com_ref.ptr).to_ne_bytes(),
                &cb_out,
                &(needed as u32).to_le_bytes(),
            ) {
                drop(out_guard);
                return E_POINTER;
            }
            out_guard.commit();
            S_OK
        }
        Found::Bytes(bytes) => {
            if pv_value.is_null() || cap < bytes.len() {
                if !cb_out.write(&(bytes.len() as u32).to_le_bytes()) {
                    return E_POINTER;
                }
                return E_INSUFFICIENT_BUFFER;
            }
            if bytes.is_empty() {
                if !cb_out.write(&0u32.to_le_bytes()) {
                    return E_POINTER;
                }
                return S_OK;
            }
            if spans_overlap(
                pv_value as usize,
                bytes.len(),
                pcb_value as usize,
                size_of::<u32>(),
            ) {
                return E_POINTER;
            }
            let Some(val_out) = GuardedOut::capture(pv_value as usize, bytes.len()) else {
                let _ = cb_out.write(&(bytes.len() as u32).to_le_bytes());
                return E_POINTER;
            };
            if !val_out.publish_pair(&bytes, &cb_out, &(bytes.len() as u32).to_le_bytes()) {
                return E_POINTER;
            }
            S_OK
        }
    }
}

unsafe extern "win64" fn ctx_get_dynamic_directory(
    this: *mut c_void,
    wz_dir: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    let Some(size_out) = GuardedOut::capture(pdw_size as usize, size_of::<u32>()) else {
        return E_POINTER;
    };
    let Ok(cap_bytes) = guest::read::<4>(pdw_size.cast()) else {
        return E_POINTER;
    };
    let cap = u32::from_le_bytes(cap_bytes) as usize;

    let Some(state) = LIVE_CONTEXTS.pin(this) else {
        return E_INVALIDARG;
    };
    let dir_opt = {
        let st = state.state.lock().unwrap_or_else(|e| e.into_inner());
        let base = match st.props.get(KEY_DYNAMIC_BASE) {
            Some(CtxValue::Bytes(b)) => decode_wide_bytes(b).filter(|s| !s.is_empty()),
            _ => None,
        };
        base.map(|mut b| {
            let trimmed = b.trim_end_matches(['\\', '/']).to_string();
            b = trimmed;
            if let Some(CtxValue::Bytes(app_b)) = st.props.get(KEY_APP_NAME) {
                if let Some(app) = decode_wide_bytes(app_b).filter(|s| !s.is_empty()) {
                    b.push('\\');
                    b.push_str(app.trim_matches(['\\', '/']));
                }
            }
            b
        })
    };
    let Some(dir) = dir_opt else {
        if !size_out.write(&0u32.to_le_bytes()) {
            return E_POINTER;
        }
        return E_NOT_FOUND;
    };
    let words = to_wide_z(&dir);
    let needed = words.len();
    if needed > u32::MAX as usize {
        return E_OUTOFMEMORY;
    }
    if wz_dir.is_null() || cap < needed {
        if !size_out.write(&(needed as u32).to_le_bytes()) {
            return E_POINTER;
        }
        return E_INSUFFICIENT_BUFFER;
    }
    let bytes = wide_to_le_bytes(&words);
    if spans_overlap(
        wz_dir as usize,
        bytes.len(),
        pdw_size as usize,
        size_of::<u32>(),
    ) {
        return E_POINTER;
    }
    let Some(dir_out) = GuardedOut::capture(wz_dir as usize, bytes.len()) else {
        let _ = size_out.write(&(needed as u32).to_le_bytes());
        return E_POINTER;
    };
    if !dir_out.publish_pair(&bytes, &size_out, &(needed as u32).to_le_bytes()) {
        return E_POINTER;
    }
    S_OK
}

enum CacheLookup {
    Cached(String),
    Pair(String, String),
    Missing,
}

fn lookup_cache_base_and_app(st: &AppContextState) -> CacheLookup {
    let base = match st.props.get(KEY_CACHE_BASE) {
        Some(CtxValue::Bytes(b)) => decode_wide_bytes(b),
        _ => None,
    };
    let app = match st.props.get(KEY_APP_NAME) {
        Some(CtxValue::Bytes(b)) => decode_wide_bytes(b),
        _ => None,
    };
    match (base, app) {
        (Some(base), Some(app)) => CacheLookup::Pair(base, app),
        _ => CacheLookup::Missing,
    }
}

/// `IApplicationContext::GetAppCacheDirectory` (slot 8).
///
/// Matches `mscorwks.dll!CApplicationContext::GetAppCacheDirectory` (RVA `0x27b054`,
/// cold `0x48e210`).
unsafe extern "win64" fn ctx_get_app_cache_directory(
    this: *mut c_void,
    wz_dir: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    let Some(state) = LIVE_CONTEXTS.pin(this) else {
        return E_INVALIDARG;
    };
    if pdw_size.is_null() {
        return E_INVALIDARG;
    }
    let Some(size_out) = GuardedOut::capture(pdw_size as usize, size_of::<u32>()) else {
        return E_POINTER;
    };
    let Ok(cap_bytes) = guest::read::<4>(pdw_size.cast()) else {
        return E_POINTER;
    };
    let cap = u32::from_le_bytes(cap_bytes) as usize;

    let lookup = {
        let st = state.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.props.get(KEY_APP_CACHE_DIR) {
            Some(CtxValue::Bytes(b)) => match decode_wide_bytes(b) {
                Some(cached) => CacheLookup::Cached(cached),
                None => lookup_cache_base_and_app(&st),
            },
            _ => lookup_cache_base_and_app(&st),
        }
    };

    let (dir, source) = match lookup {
        CacheLookup::Cached(cached) => (cached, None),
        CacheLookup::Pair(base, app) => match cache_directory(&base, &app) {
            Ok(dir) => (dir, Some((base, app))),
            Err(hr) => return hr,
        },
        CacheLookup::Missing => return E_NOT_FOUND,
    };

    let words = to_wide_z(&dir);
    let needed = words.len();
    if needed > u32::MAX as usize {
        return E_OUTOFMEMORY;
    }
    if wz_dir.is_null() || cap < needed {
        if !size_out.write(&(needed as u32).to_le_bytes()) {
            return E_POINTER;
        }
        return E_INSUFFICIENT_BUFFER;
    }

    let bytes = wide_to_le_bytes(&words);
    if spans_overlap(
        wz_dir as usize,
        bytes.len(),
        pdw_size as usize,
        size_of::<u32>(),
    ) {
        return E_POINTER;
    }
    let Some(dir_out) = GuardedOut::capture(wz_dir as usize, bytes.len()) else {
        return E_POINTER;
    };
    if !dir_out.publish_pair(&bytes, &size_out, &(needed as u32).to_le_bytes()) {
        return E_POINTER;
    }

    if let Some((base, app)) = source {
        // A concurrent Set may have supplied an explicit directory or
        // changed the source properties while we published the output.
        let mut st = state.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.props.contains_key(KEY_APP_CACHE_DIR)
            && st.props.len() < MAX_CTX_KEYS
            && matches!(lookup_cache_base_and_app(&st), CacheLookup::Pair(b, a) if b == base && a == app)
            && st.props.try_reserve(1).is_ok()
        {
            st.props
                .insert(KEY_APP_CACHE_DIR.to_string(), CtxValue::Bytes(bytes));
        }
    }
    S_OK
}

fn app_ctx_vtable() -> *const usize {
    static VT: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ctx_qi as *const () as usize,
            ctx_add_ref as *const () as usize,
            ctx_release as *const () as usize,
            ctx_set_name_object as *const () as usize,
            ctx_get_name_object as *const () as usize,
            ctx_set as *const () as usize,
            ctx_get as *const () as usize,
            ctx_get_dynamic_directory as *const () as usize,
            ctx_get_app_cache_directory as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported entry points (`mscorwks.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateApplicationContext(
    p_name: *mut c_void,
    pp_ctx: *mut *mut c_void,
) -> HRESULT {
    let Some(out) = GuardedOut::capture(pp_ctx as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !out.write(&0usize.to_ne_bytes()) {
        return E_POINTER;
    }
    let name_obj = if p_name.is_null() {
        None
    } else {
        match ComRef::retain(p_name) {
            Ok(r) => Some(Arc::new(r)),
            Err(hr) => return hr,
        }
    };
    let state = Arc::new(AppContextInner {
        state: Mutex::new(AppContextState {
            name_obj,
            props: HashMap::new(),
        }),
    });
    let obj = match LIVE_CONTEXTS.alloc(app_ctx_vtable(), state) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    if !out.write(&(obj as usize).to_ne_bytes()) {
        let dropped = LIVE_CONTEXTS.revoke(obj);
        drop(dropped);
        return E_POINTER;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw};
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, MEM_WRITE_WATCH, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::fusion::{CreateAssemblyNameObject, CANOF_PARSE_DISPLAY_NAME};
    use crate::strings::from_wide;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    struct VmGuard(*mut c_void);

    impl Drop for VmGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
    }

    unsafe fn set_wide_prop(ctx: *mut c_void, name: &str, value: &str) -> HRESULT {
        let key = to_wide_z(name);
        let val = to_wide_z(value);
        com_call_slot_raw(
            ctx,
            5,
            &[
                key.as_ptr() as u64,
                val.as_ptr() as u64,
                (val.len() * 2) as u64,
                0,
            ],
        )
        .unwrap() as HRESULT
    }

    unsafe fn clear_prop(ctx: *mut c_void, name: &str) -> HRESULT {
        let key = to_wide_z(name);
        com_call_slot_raw(ctx, 5, &[key.as_ptr() as u64, 0, 0, 0]).unwrap() as HRESULT
    }

    #[test]
    fn application_context_stores_properties_interfaces_and_dynamic_dir() {
        let entry: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            CreateApplicationContext;
        assert_eq!(
            crate::lookup("mscorwks.dll", "CreateApplicationContext"),
            Some(entry as *const ())
        );

        unsafe {
            assert_eq!(CreateApplicationContext(null_mut(), null_mut()), E_POINTER);

            let mut name_obj = null_mut();
            assert_eq!(
                CreateAssemblyNameObject(
                    &raw mut name_obj,
                    to_wide_z("AppHost, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null")
                        .as_ptr(),
                    CANOF_PARSE_DISPLAY_NAME,
                    null_mut(),
                ),
                S_OK
            );

            let mut ctx = null_mut();
            assert_eq!(CreateApplicationContext(name_obj, &raw mut ctx), S_OK);
            assert!(!ctx.is_null());

            // QI check.
            let mut alias = null_mut();
            assert_eq!(
                com_call_qi(ctx, &IID_IApplicationContext, &raw mut alias),
                S_OK
            );
            assert_eq!(com_call_release(alias), 1);

            // GetContextNameObject returns retained IAssemblyName.
            let mut got_name = null_mut();
            assert_eq!(
                com_call_slot_raw(ctx, 4, &[(&raw mut got_name) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(got_name, name_obj);
            assert_eq!(com_call_release(got_name), 2);

            // Set and Get byte property with size probe.
            let key_base = to_wide_z("DYNAMIC_BASE");
            let val_base = to_wide_z(r"C:\ShadowRoot");
            let key_app = to_wide_z("APP_NAME");
            let val_app = to_wide_z("MyService");
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        key_base.as_ptr() as u64,
                        val_base.as_ptr() as u64,
                        (val_base.len() * 2) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        key_app.as_ptr() as u64,
                        val_app.as_ptr() as u64,
                        (val_app.len() * 2) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );

            let mut cb = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[key_base.as_ptr() as u64, 0, (&raw mut cb) as u64, 0],
                )
                .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            assert_eq!(cb as usize, val_base.len() * 2);
            let mut got_bytes = vec![0u8; cb as usize];
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[
                        key_base.as_ptr() as u64,
                        got_bytes.as_mut_ptr() as u64,
                        (&raw mut cb) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                decode_wide_bytes(&got_bytes).as_deref(),
                Some(r"C:\ShadowRoot")
            );

            // GetDynamicDirectory combines DYNAMIC_BASE + APP_NAME.
            let mut dir_buf = [0u16; 128];
            let mut dir_cch = dir_buf.len() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    7,
                    &[dir_buf.as_mut_ptr() as u64, (&raw mut dir_cch) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(from_wide(dir_buf.as_ptr()), r"C:\ShadowRoot\MyService");

            // Store and retrieve an interface property via APP_CTX_FLAGS_INTERFACE.
            let key_if = to_wide_z("CUSTOM_OBJ");
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        key_if.as_ptr() as u64,
                        name_obj as u64,
                        size_of::<*mut c_void>() as u64,
                        APP_CTX_FLAGS_INTERFACE as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut got_if: *mut c_void = null_mut();
            let mut if_cb = size_of::<*mut c_void>() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[
                        key_if.as_ptr() as u64,
                        (&raw mut got_if) as u64,
                        (&raw mut if_cb) as u64,
                        APP_CTX_FLAGS_INTERFACE as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(got_if, name_obj);
            assert_eq!(com_call_release(got_if), 3);

            // Releasing ctx releases both name_obj and CUSTOM_OBJ references.
            assert_eq!(com_call_release(ctx), 0);
            assert_eq!(com_call_release(name_obj), 0);
        }
    }

    #[test]
    fn cache_directory_matches_path_remove_backslash_and_max_path_limit() {
        assert_eq!(
            cache_directory(r"C:\Cache", "MyApp").unwrap(),
            r"C:\Cache\MyApp"
        );
        assert_eq!(
            cache_directory(r"C:\Cache\", "MyApp").unwrap(),
            r"C:\Cache\MyApp"
        );
        // PathRemoveBackslashW strips at most one trailing backslash and preserves roots.
        assert_eq!(
            cache_directory(r"C:\Cache\\", "MyApp").unwrap(),
            r"C:\Cache\\MyApp"
        );
        assert_eq!(cache_directory(r"C:\", "MyApp").unwrap(), r"C:\\MyApp");
        assert_eq!(cache_directory(r"\", "MyApp").unwrap(), r"\\MyApp");
        assert_eq!(
            cache_directory(r"C:\Cache/", "MyApp").unwrap(),
            r"C:\Cache/\MyApp"
        );

        // Exact MAX_PATH (260 WCHAR including NUL -> 259 non-NUL UTF-16 code units).
        let base_250 = format!(r"C:\{}\", "a".repeat(247));
        let app_8 = "b".repeat(8);
        let exact = cache_directory(&base_250, &app_8).unwrap();
        assert_eq!(exact.encode_utf16().count(), 259);
        assert_eq!(
            cache_directory(&base_250, &"b".repeat(9)),
            Err(E_INSUFFICIENT_BUFFER)
        );

        // Supplementary UTF-16 surrogate pairs count as 2 code units each.
        let app_surrogate_fit = format!("{}\u{1F600}", "b".repeat(6));
        assert_eq!(
            cache_directory(&base_250, &app_surrogate_fit)
                .unwrap()
                .encode_utf16()
                .count(),
            259
        );
        let app_surrogate_over = format!("{}\u{1F600}", "b".repeat(7));
        assert_eq!(
            cache_directory(&base_250, &app_surrogate_over),
            Err(E_INSUFFICIENT_BUFFER)
        );
    }

    #[test]
    fn get_app_cache_directory_matches_mscorwks_semantics_and_caching() {
        unsafe {
            let mut ctx = null_mut();
            assert_eq!(CreateApplicationContext(null_mut(), &raw mut ctx), S_OK);

            // Null pdwSize -> E_INVALIDARG (0x27b077 -> cold 0x48e210).
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[0, 0]).unwrap() as HRESULT,
                E_INVALIDARG
            );

            // Neither CACHE_BASE nor APP_NAME -> E_NOT_FOUND without mutating *pdwSize.
            let mut buf = [0u16; MAX_PATH_CHARS + 8];
            let mut cch = 77u32;
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[buf.as_mut_ptr() as u64, (&raw mut cch) as u64])
                    .unwrap() as HRESULT,
                E_NOT_FOUND
            );
            assert_eq!(cch, 77);

            // Only CACHE_BASE -> E_NOT_FOUND without mutating *pdwSize.
            assert_eq!(set_wide_prop(ctx, "CACHE_BASE", r"C:\AppCache\"), S_OK);
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[buf.as_mut_ptr() as u64, (&raw mut cch) as u64])
                    .unwrap() as HRESULT,
                E_NOT_FOUND
            );
            assert_eq!(cch, 77);

            // Overlong combination (>= 260 UTF-16 units) -> E_INSUFFICIENT_BUFFER, *pdwSize untouched.
            let long_app = "x".repeat(250);
            assert_eq!(set_wide_prop(ctx, "APP_NAME", &long_app), S_OK);
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[buf.as_mut_ptr() as u64, (&raw mut cch) as u64])
                    .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            assert_eq!(cch, 77);

            // Probe with NULL wzDir and short buffer returns needed cch + NUL without caching.
            assert_eq!(set_wide_prop(ctx, "APP_NAME", "FirstApp"), S_OK);
            let mut probe = 0u32;
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[0, (&raw mut probe) as u64]).unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            assert_eq!(probe as usize, r"C:\AppCache\FirstApp".len() + 1);

            let mut tiny = [0u16; 4];
            let mut tiny_cch = tiny.len() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    8,
                    &[tiny.as_mut_ptr() as u64, (&raw mut tiny_cch) as u64],
                )
                .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            assert_eq!(tiny_cch, probe);

            // Because probe did not cache __FUSION_APP_CACHE_DIRECTORY__, updating APP_NAME takes effect.
            assert_eq!(set_wide_prop(ctx, "APP_NAME", "SecondApp"), S_OK);
            let mut out_cch = buf.len() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    8,
                    &[buf.as_mut_ptr() as u64, (&raw mut out_cch) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let expected = r"C:\AppCache\SecondApp";
            assert_eq!(from_wide(buf.as_ptr()), expected);
            assert_eq!(out_cch as usize, expected.len() + 1);

            // Successful call cached __FUSION_APP_CACHE_DIRECTORY__ (including NUL terminator).
            let cache_key = to_wide_z("__FUSION_APP_CACHE_DIRECTORY__");
            let mut cached_cb = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[cache_key.as_ptr() as u64, 0, (&raw mut cached_cb) as u64, 0],
                )
                .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            assert_eq!(cached_cb as usize, (expected.len() + 1) * 2);
            let mut cached_bytes = vec![0u8; cached_cb as usize];
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[
                        cache_key.as_ptr() as u64,
                        cached_bytes.as_mut_ptr() as u64,
                        (&raw mut cached_cb) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(decode_wide_bytes(&cached_bytes).as_deref(), Some(expected));

            // Subsequent calls return the cached value even after CACHE_BASE / APP_NAME change.
            assert_eq!(clear_prop(ctx, "CACHE_BASE"), S_OK);
            assert_eq!(set_wide_prop(ctx, "APP_NAME", "Ignored"), S_OK);
            let mut cached_probe = 0u32;
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[0, (&raw mut cached_probe) as u64]).unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            assert_eq!(cached_probe as usize, expected.len() + 1);
            buf.fill(0);
            let mut cached_cch = buf.len() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    8,
                    &[buf.as_mut_ptr() as u64, (&raw mut cached_cch) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(from_wide(buf.as_ptr()), expected);
            assert_eq!(cached_cch as usize, expected.len() + 1);

            // Clearing __FUSION_APP_CACHE_DIRECTORY__ recomputes from current CACHE_BASE + APP_NAME.
            assert_eq!(clear_prop(ctx, "__FUSION_APP_CACHE_DIRECTORY__"), S_OK);
            assert_eq!(set_wide_prop(ctx, "CACHE_BASE", r"D:\Exact"), S_OK);
            let exact_app = "z".repeat(250);
            assert_eq!(set_wide_prop(ctx, "APP_NAME", &exact_app), S_OK);
            buf.fill(0);
            let mut exact_cch = MAX_PATH_CHARS as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    8,
                    &[buf.as_mut_ptr() as u64, (&raw mut exact_cch) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let expected_exact = format!(r"D:\Exact\{exact_app}");
            assert_eq!(expected_exact.len(), 259);
            assert_eq!(from_wide(buf.as_ptr()), expected_exact);
            assert_eq!(exact_cch, MAX_PATH_CHARS as u32);

            assert_eq!(com_call_release(ctx), 0);
        }
    }

    #[test]
    fn private_ownership_and_guarded_guest_io_reject_forgery_overlap_and_support_staged_pages() {
        unsafe {
            let mut ctx = null_mut();
            assert_eq!(CreateApplicationContext(null_mut(), &raw mut ctx), S_OK);
            assert!(LIVE_CONTEXTS.contains(ctx as usize));

            // Forged COM header carrying the real vtable pointer is rejected everywhere.
            let mut forged: [usize; 1] = [app_ctx_vtable() as usize];
            let forged_ptr = forged.as_mut_ptr().cast::<c_void>();
            let mut out_ptr = null_mut();
            assert_eq!(
                com_call_qi(forged_ptr, &IID_IApplicationContext, &raw mut out_ptr),
                E_INVALIDARG
            );
            assert!(out_ptr.is_null());
            assert_eq!(com_call_add_ref(forged_ptr), 0);
            assert_eq!(com_call_release(forged_ptr), 0);
            let mut dummy_cch = 16u32;
            assert_eq!(
                com_call_slot_raw(forged_ptr, 8, &[0, (&raw mut dummy_cch) as u64]).unwrap()
                    as HRESULT,
                E_INVALIDARG
            );

            // Outputs overlapping the private COM header are rejected without mutating it.
            let header_before = (ctx as *const usize).read_unaligned();
            assert_eq!(
                com_call_qi(ctx, &IID_IApplicationContext, ctx.cast()),
                E_POINTER
            );
            assert_eq!(
                com_call_slot_raw(ctx, 4, &[ctx as u64]).unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[0, ctx as u64]).unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(set_wide_prop(ctx, "CACHE_BASE", r"C:\Safe"), S_OK);
            assert_eq!(set_wide_prop(ctx, "APP_NAME", "App"), S_OK);
            let mut big_cch = 64u32;
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[ctx as u64, (&raw mut big_cch) as u64]).unwrap()
                    as HRESULT,
                E_POINTER
            );
            assert_eq!((ctx as *const usize).read_unaligned(), header_before);

            // Overlapping wzDir and pdwSize is rejected with E_POINTER.
            let mut overlap_buf = [0u16; 32];
            let overlap_size = overlap_buf.as_mut_ptr().cast::<u32>();
            overlap_size.write_unaligned(32);
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    8,
                    &[overlap_buf.as_mut_ptr() as u64, overlap_size as u64],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );

            // Writable 4 KiB subpage next to a PAGE_NOACCESS sibling works via guarded guest IO,
            // while a PAGE_READONLY output is rejected with E_POINTER.
            let vm = VmGuard(VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ));
            assert!(!vm.0.is_null());
            let base = vm.0.cast::<u8>();
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    base.add(0x1000).cast(),
                    0x1000,
                    PAGE_NOACCESS,
                    &raw mut old_prot
                ),
                0
            );
            assert_ne!(
                VirtualProtect(
                    base.add(0x2000).cast(),
                    0x1000,
                    PAGE_READONLY,
                    &raw mut old_prot
                ),
                0
            );

            // Read-only pdwSize and read-only wzDir both fail with E_POINTER.
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[base as u64, base.add(0x2000) as u64]).unwrap()
                    as HRESULT,
                E_POINTER
            );
            let staged_cch_ptr = base.add(0x200).cast::<u32>();
            assert_eq!(
                memory::write_guest_io_bytes(staged_cch_ptr.cast(), &64u32.to_le_bytes()),
                Ok(())
            );
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[base.add(0x2000) as u64, staged_cch_ptr as u64])
                    .unwrap() as HRESULT,
                E_POINTER
            );

            // Staged 4 KiB writable subpage succeeds for GetAppCacheDirectory.
            let staged_dir = base.add(0x10).cast::<u16>();
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[staged_dir as u64, staged_cch_ptr as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            let mut cch_raw = [0u8; 4];
            assert_eq!(
                memory::read_guest_io_bytes(staged_cch_ptr.cast(), &mut cch_raw),
                Ok(())
            );
            let got_cch = u32::from_le_bytes(cch_raw) as usize;
            assert_eq!(got_cch, r"C:\Safe\App".len() + 1);
            let mut dir_raw = vec![0u8; got_cch * 2];
            assert_eq!(
                memory::read_guest_io_bytes(staged_dir.cast(), &mut dir_raw),
                Ok(())
            );
            assert_eq!(decode_wide_bytes(&dir_raw).as_deref(), Some(r"C:\Safe\App"));

            // Clean MEM_WRITE_WATCH page succeeds for QI and GetAppCacheDirectory.
            let ww = VmGuard(VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            ));
            assert!(!ww.0.is_null());
            let ww_base = ww.0.cast::<u8>();
            let ww_ppv = ww_base.add(0x10).cast::<*mut c_void>();
            assert_eq!(com_call_qi(ctx, &IID_IApplicationContext, ww_ppv), S_OK);
            let mut qi_raw = [0u8; size_of::<*mut c_void>()];
            assert_eq!(
                memory::read_guest_io_bytes(ww_ppv.cast(), &mut qi_raw),
                Ok(())
            );
            assert_eq!(usize::from_ne_bytes(qi_raw), ctx as usize);
            assert_eq!(com_call_release(ctx), 1);

            let ww_cch = ww_base.add(0x100).cast::<u32>();
            let ww_dir = ww_base.add(0x200).cast::<u16>();
            assert_eq!(
                memory::write_guest_io_bytes(ww_cch.cast(), &64u32.to_le_bytes()),
                Ok(())
            );
            assert_eq!(
                com_call_slot_raw(ctx, 8, &[ww_dir as u64, ww_cch as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut ww_dir_raw = vec![0u8; got_cch * 2];
            assert_eq!(
                memory::read_guest_io_bytes(ww_dir.cast(), &mut ww_dir_raw),
                Ok(())
            );
            assert_eq!(
                decode_wide_bytes(&ww_dir_raw).as_deref(),
                Some(r"C:\Safe\App")
            );

            // A rearmed length slot can be paired with an ordinary stack
            // output. Revoking it must not publish the first result.
            let mut first = 9usize;
            let direct = GuardedOut::capture((&raw mut first) as usize, 8).unwrap();
            let count = GuardedOut::capture(ww_cch as usize, 4).unwrap();
            assert_eq!(memory::ResetWriteWatch(ww.0, 0x4000), 0);
            assert!(direct.publish_pair(&17usize.to_ne_bytes(), &count, &42u32.to_ne_bytes()));
            assert_eq!(first, 17);
            assert_eq!(ww_cch.read_unaligned(), 42);
            assert_ne!(
                VirtualProtect(ww.0, 0x4000, PAGE_READONLY, &raw mut old_prot),
                0
            );
            assert!(!direct.publish_pair(&99usize.to_ne_bytes(), &count, &53u32.to_ne_bytes()));
            assert_eq!(first, 17);
            assert_eq!(ww_cch.read_unaligned(), 42);

            assert_eq!(com_call_release(ctx), 0);
            assert!(!LIVE_CONTEXTS.contains(ctx as usize));
        }
    }

    #[repr(C)]
    struct CallbackMock {
        vtbl: *const usize,
        refs: AtomicU32,
        add_ref_hits: AtomicU32,
        release_hits: AtomicU32,
        free_on_add_ref: AtomicUsize,
        reenter_on_release: AtomicBool,
        reenter_ok: AtomicBool,
        tampered_hit: AtomicBool,
    }

    unsafe extern "win64" fn mock_qi(
        _this: *mut c_void,
        _riid: *const Guid,
        _ppv: *mut *mut c_void,
    ) -> HRESULT {
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut c_void) -> u32 {
        let m = &*(this.cast::<CallbackMock>());
        m.add_ref_hits.fetch_add(1, Ordering::SeqCst);
        let next = m.refs.fetch_add(1, Ordering::SeqCst) + 1;
        let to_free = m.free_on_add_ref.swap(0, Ordering::SeqCst);
        if to_free != 0 {
            HeapFree(GetProcessHeap(), 0, to_free as *mut c_void);
        }
        next
    }

    unsafe extern "win64" fn mock_release(this: *mut c_void) -> u32 {
        let m = &*(this.cast::<CallbackMock>());
        m.release_hits.fetch_add(1, Ordering::SeqCst);
        let prev = m.refs.fetch_sub(1, Ordering::SeqCst);
        if m.reenter_on_release.swap(false, Ordering::SeqCst) {
            let mut nested = null_mut();
            let hr = CreateApplicationContext(null_mut(), &raw mut nested);
            if hr == S_OK && !nested.is_null() {
                let _ = com_call_release(nested);
                m.reenter_ok.store(true, Ordering::SeqCst);
            }
        }
        prev.saturating_sub(1)
    }

    unsafe extern "win64" fn mock_tampered_ref(this: *mut c_void) -> u32 {
        let m = &*(this.cast::<CallbackMock>());
        m.tampered_hit.store(true, Ordering::SeqCst);
        0
    }

    fn mock_vtbl() -> *const usize {
        static VT: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VT, || {
            [
                mock_qi as *const () as usize,
                mock_add_ref as *const () as usize,
                mock_release as *const () as usize,
            ]
        })
    }

    fn tampered_vtbl() -> *const usize {
        static VT: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VT, || {
            [
                mock_qi as *const () as usize,
                mock_tampered_ref as *const () as usize,
                mock_tampered_ref as *const () as usize,
            ]
        })
    }

    #[test]
    fn callback_safe_outputs_release_and_method_watch_prevent_uaf_and_leaks() {
        unsafe {
            let mut mock = CallbackMock {
                vtbl: mock_vtbl(),
                refs: AtomicU32::new(1),
                add_ref_hits: AtomicU32::new(0),
                release_hits: AtomicU32::new(0),
                free_on_add_ref: AtomicUsize::new(0),
                reenter_on_release: AtomicBool::new(false),
                reenter_ok: AtomicBool::new(false),
                tampered_hit: AtomicBool::new(false),
            };
            let mock_ptr = (&raw mut mock).cast::<c_void>();

            // 1. AddRef freeing heap pp_ctx during CreateApplicationContext rolls back cleanly.
            let heap = GetProcessHeap();
            let pp_ctx = HeapAlloc(heap, 0, size_of::<*mut c_void>()).cast::<*mut c_void>();
            assert!(!pp_ctx.is_null());
            mock.free_on_add_ref
                .store(pp_ctx as usize, Ordering::SeqCst);
            assert_eq!(CreateApplicationContext(mock_ptr, pp_ctx), E_POINTER);
            assert_eq!(mock.refs.load(Ordering::SeqCst), 1);
            assert_eq!(mock.add_ref_hits.load(Ordering::SeqCst), 1);
            assert_eq!(mock.release_hits.load(Ordering::SeqCst), 1);

            // 2. AddRef freeing heap pp_name during GetContextNameObject rolls back the extra ref.
            let mut ctx = null_mut();
            assert_eq!(CreateApplicationContext(mock_ptr, &raw mut ctx), S_OK);
            assert_eq!(mock.refs.load(Ordering::SeqCst), 2);
            let pp_name = HeapAlloc(heap, 0, size_of::<*mut c_void>()).cast::<*mut c_void>();
            assert!(!pp_name.is_null());
            mock.free_on_add_ref
                .store(pp_name as usize, Ordering::SeqCst);
            assert_eq!(
                com_call_slot_raw(ctx, 4, &[pp_name as u64]).unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(mock.refs.load(Ordering::SeqCst), 2);

            // 3. AddRef freeing heap pv_value during Get(APP_CTX_FLAGS_INTERFACE) rolls back cleanly.
            let key_if = to_wide_z("CB_IFACE");
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        key_if.as_ptr() as u64,
                        mock_ptr as u64,
                        size_of::<*mut c_void>() as u64,
                        APP_CTX_FLAGS_INTERFACE as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(mock.refs.load(Ordering::SeqCst), 3);
            let pv_if = HeapAlloc(heap, 0, size_of::<*mut c_void>());
            assert!(!pv_if.is_null());
            let mut cb_if = size_of::<*mut c_void>() as u32;
            mock.free_on_add_ref.store(pv_if as usize, Ordering::SeqCst);
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[
                        key_if.as_ptr() as u64,
                        pv_if as u64,
                        (&raw mut cb_if) as u64,
                        APP_CTX_FLAGS_INTERFACE as u64,
                    ],
                )
                .unwrap() as HRESULT,
                E_POINTER
            );
            assert_eq!(mock.refs.load(Ordering::SeqCst), 3);

            // 4. Final Release drops stored interfaces outside LIVE_CONTEXTS lock (re-entry safe).
            mock.reenter_on_release.store(true, Ordering::SeqCst);
            assert_eq!(com_call_release(ctx), 0);
            assert!(mock.reenter_ok.load(Ordering::SeqCst));
            assert_eq!(mock.refs.load(Ordering::SeqCst), 1);

            // 5. Vtable swap after retain is caught by MethodWatch on both GetContextNameObject
            //    and Release without invoking the tampered vtable.
            let mut ctx2 = null_mut();
            assert_eq!(CreateApplicationContext(mock_ptr, &raw mut ctx2), S_OK);
            assert_eq!(mock.refs.load(Ordering::SeqCst), 2);
            mock.vtbl = tampered_vtbl();
            let mut out_name: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(ctx2, 4, &[(&raw mut out_name) as u64]).unwrap() as HRESULT,
                E_POINTER
            );
            assert!(out_name.is_null());
            assert!(!mock.tampered_hit.load(Ordering::SeqCst));
            assert_eq!(com_call_release(ctx2), 0);
            assert!(!mock.tampered_hit.load(Ordering::SeqCst));
        }
    }
}
