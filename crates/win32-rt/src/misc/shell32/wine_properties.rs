// Adapted from Wine 12.0-rc2 dlls/shell32/{shellole.c,shell32_main.c,
// shellitem.c,tests/shellole.c,tests/appbar.c} and shell32.spec.
// Copyright 1997–1998 Marcus Meissner, 1998 Juergen Schmied,
// 2008 Vincent Povirk and 2010 Piotr Caban for CodeWeavers.
// FileDescription translation lookup follows Wine 12.0-rc2
// dlls/shell32/assoc.c (Copyright 2002 Jon Griffiths).
// IPropertyStoreFactory and IDelayedPropertyStoreFactory ABI from
// Wine 12.0-rc2 include/propsys.idl, Copyright 2009 Maarten Lankhorst.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, com_release,
    guid, qi_helper, register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IShellItem2,
};
use crate::misc::ole32::{PropVariantClear, PropVariantCopy};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

const IID_PROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as i32;
const INVALID_WINDOW: HRESULT = hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE);
const GPS_TEMPORARY: u32 = 4;

// Win64 PROPSPEC has a 32-bit discriminator followed by an aligned union.
// The first word is PRSPEC_PROPID, the second PID_CODEPAGE.
const CODEPAGE_SPEC: [u64; 2] = [1, 1];

unsafe fn property_codepage(storage: *mut c_void) -> Result<u32, HRESULT> {
    let mut data = [0u64; 3];
    let hr = com_call_slot(
        storage,
        3,
        1,
        CODEPAGE_SPEC.as_ptr() as u64,
        data.as_mut_ptr() as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    let page = (data[0] as u16 == 2).then_some(data[1] as u16 as u32);
    let _ = PropVariantClear(data.as_mut_ptr().cast());
    page.ok_or(E_FAIL)
}

/// SHELL32.685. Open first even for CREATE_ALWAYS. Deleting an existing
/// property set requires releasing the opened IPropertyStorage first.
pub unsafe extern "win64" fn SHPropStgCreate(
    sets: *mut c_void,
    format: *const u8,
    class: *const u8,
    flags: u32,
    mode: u32,
    disposition: u32,
    out: *mut *mut c_void,
    page: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if sets.is_null() || format.is_null() {
        return E_POINTER;
    }
    if !(1..=4).contains(&disposition) {
        return E_INVALIDARG;
    }
    let mut storage = null_mut::<c_void>();
    let mut hr = com_call_slot(
        sets,
        4,
        format as u64,
        mode as u64,
        (&raw mut storage) as u64,
    );
    if hr >= 0 && storage.is_null() {
        return E_FAIL;
    }
    if hr >= 0 && disposition == 2 {
        com_call_release(storage);
        hr = com_call_slot(sets, 5, format as u64, 0, 0);
        if hr < 0 {
            return hr;
        }
        hr = E_FAIL;
    }
    if hr < 0 && disposition != 3 {
        storage = null_mut();
        hr = com_call_slot_raw(
            sets,
            3,
            &[
                format as u64,
                class as u64,
                flags as u64,
                mode as u64,
                (&raw mut storage) as u64,
            ],
        )
        .map_or(E_NOTIMPL, |r| r as HRESULT);
    }
    if hr < 0 {
        return hr;
    }
    if storage.is_null() {
        return E_FAIL;
    }
    if !page.is_null() {
        page.write_unaligned(property_codepage(storage).unwrap_or(0));
    }
    out.write_unaligned(storage);
    S_OK
}

// Microsoft Learn, "The Summary Information Property Set", "The
// DocumentSummaryInformation and UserDefined Property Sets" and "Property
// Storage Considerations". Only those legacy fields specify ANSI strings.
// A custom property set may use the same property IDs with unrelated data.
const SUMMARY: Guid = guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9");
const DOC_SUMMARY: Guid = guid("d5cdd502-2e9c-101b-9397-08002b2cf9ae");
const LPSTR_TYPE: u16 = 30;
const LPWSTR_TYPE: u16 = 31;

// STATPROPSETSTG is two GUIDs, flags, three FILETIMEs and an OS version.
unsafe fn storage_stat(storage: *mut c_void) -> Result<Option<Guid>, HRESULT> {
    let mut stat = [0u64; 8];
    let hr = com_call_slot(storage, 14, stat.as_mut_ptr() as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    let fmt = stat.as_ptr().cast::<Guid>().read_unaligned();
    Ok((stat[4] & 2 != 0 && (fmt == SUMMARY || fmt == DOC_SUMMARY)).then_some(fmt))
}

// Refuse a lossy write. A failed conversion leaves the caller's input
// intact and prevents publication of a partial batch to IPropertyStorage.
unsafe fn convert_string(source: *const u8, page: u32, to_wide: bool) -> Result<*mut u8, HRESULT> {
    use crate::kernel32::string::{mb_to_wide, wide_to_mb};
    if source.is_null() {
        return Ok(null_mut());
    }
    let out = if to_wide {
        let flags = if page == 65000 { 0 } else { 8 }; // MB_ERR_INVALID_CHARS
        let bytes = std::slice::from_raw_parts(source, crate::strings::strlen(source));
        let mut units = mb_to_wide(page, flags, bytes).map_err(hresult_from_win32)?;
        units.push(0);
        super::alloc_cotask_bytes(std::slice::from_raw_parts(
            units.as_ptr().cast(),
            units.len() * 2,
        ))
    } else {
        let flags = match page {
            65000 => 0,
            65001 => 0x80, // WC_ERR_INVALID_CHARS
            _ => 0x400,    // WC_NO_BEST_FIT_CHARS
        };
        let units = crate::strings::wide_vec_unaligned(source.cast());
        let (mut bytes, replaced) =
            wide_to_mb(page, flags, &units, None).map_err(hresult_from_win32)?;
        if replaced {
            return Err(hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION));
        }
        bytes.push(0);
        super::alloc_cotask_bytes(&bytes)
    };
    if out.is_null() {
        Err(E_OUTOFMEMORY)
    } else {
        Ok(out)
    }
}

unsafe fn heading_pairs(pv: *const u8, page: u32, to_wide: bool) -> Result<Value, HRESULT> {
    let n = pv.add(8).cast::<u32>().read_unaligned();
    let input = pv.add(16).cast::<*const u8>().read_unaligned();
    if n % 2 != 0 || (n != 0 && input.is_null()) {
        return Err(E_INVALIDARG);
    }
    let mut value = Value([0; 24]);
    let dst = value.0.as_mut_ptr();
    dst.cast::<u16>().write_unaligned(0x100c); // VT_VECTOR | VT_VARIANT
    if n == 0 {
        return Ok(value);
    }
    let size = n.checked_mul(24).ok_or(E_INVALIDARG)? as usize;
    let pairs = crate::misc::ole32::CoTaskMemAlloc(size).cast::<u8>();
    if pairs.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    dst.add(16).cast::<*mut u8>().write_unaligned(pairs);
    let target = if to_wide { LPWSTR_TYPE } else { LPSTR_TYPE };
    for i in 0..n as usize {
        let src = input.add(i * 24);
        let out = pairs.add(i * 24);
        let vt = src.cast::<u16>().read_unaligned();
        if (i % 2 == 0 && !matches!(vt, LPSTR_TYPE | LPWSTR_TYPE)) || (i % 2 == 1 && vt != 3) {
            return Err(E_INVALIDARG);
        }
        std::ptr::write_bytes(out, 0, 24);
        if i % 2 == 0 && vt != target {
            let p = src.add(8).cast::<*const u8>().read_unaligned();
            let text = convert_string(p, page, to_wide)?;
            out.cast::<u16>().write_unaligned(target);
            out.add(8).cast::<*mut u8>().write_unaligned(text);
        } else {
            let hr = PropVariantCopy(out, src);
            if hr < 0 {
                return Err(hr);
            }
        }
        dst.add(8).cast::<u32>().write_unaligned(i as u32 + 1);
    }
    Ok(value)
}

unsafe fn convert_summary(
    fmt: Option<Guid>,
    page: u32,
    count: u32,
    specs: *const u8,
    values: *const u8,
    to_wide: bool,
) -> Result<Vec<(usize, Value)>, HRESULT> {
    let mut changed = Vec::new();
    let Some(fmt) = fmt else { return Ok(changed) };
    if page == 0 || page == 1200 {
        return Ok(changed);
    }
    let (from, to) = if to_wide {
        (LPSTR_TYPE, LPWSTR_TYPE)
    } else {
        (LPWSTR_TYPE, LPSTR_TYPE)
    };
    for i in 0..count as usize {
        let spec = specs.add(i * 16);
        if spec.cast::<u32>().read_unaligned() != 1 {
            continue;
        } // PRSPEC_PROPID
        let id = spec.add(8).cast::<u32>().read_unaligned();
        let pv = values.add(i * 24);
        let vt = pv.cast::<u16>().read_unaligned();
        let mut converted = Value([0; 24]);
        let dst = converted.0.as_mut_ptr();
        if ((fmt == SUMMARY && matches!(id, 2..=9 | 18))
            || (fmt == DOC_SUMMARY && matches!(id, 2 | 3 | 14 | 15)))
            && vt == from
        {
            let text = pv.add(8).cast::<*const u8>().read_unaligned();
            let converted_text = convert_string(text, page, to_wide)?;
            dst.cast::<u16>().write_unaligned(to);
            dst.add(8).cast::<*mut u8>().write_unaligned(converted_text);
        } else if fmt == DOC_SUMMARY && id == 12 && vt == 0x100c {
            // PIDDSI_HEADINGPAIR alternates a heading and a VT_I4 count.
            converted = heading_pairs(pv, page, to_wide)?;
        } else if fmt == DOC_SUMMARY && id == 13 && vt == (0x1000 | from) {
            // PIDDSI_DOCPARTS is a vector of strings. Publish its count
            // incrementally so PropVariantClear rolls back only owned data.
            let n = pv.add(8).cast::<u32>().read_unaligned();
            let input = pv.add(16).cast::<*const *const u8>().read_unaligned();
            if n > 0 && input.is_null() {
                return Err(E_INVALIDARG);
            }
            dst.cast::<u16>().write_unaligned(0x1000 | to);
            if n > 0 {
                let bytes = n.checked_mul(8).ok_or(E_INVALIDARG)?;
                let ptrs = crate::misc::ole32::CoTaskMemAlloc(bytes as usize).cast::<*mut u8>();
                if ptrs.is_null() {
                    return Err(E_OUTOFMEMORY);
                }
                dst.add(16).cast::<*mut *mut u8>().write_unaligned(ptrs);
                for j in 0..n {
                    let text = input.add(j as usize).read_unaligned();
                    ptrs.add(j as usize)
                        .write_unaligned(convert_string(text, page, to_wide)?);
                    dst.add(8).cast::<u32>().write_unaligned(j + 1);
                }
            }
        } else {
            continue;
        }
        changed.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        changed.push((i, converted));
    }
    Ok(changed)
}

/// SHELL32.688. Reading a missing code page or optional STATPROPSETSTG
/// doesn't undo a valid read. For legacy ANSI sets, convert the supported
/// string values only after the entire batch has been retrieved.
pub unsafe extern "win64" fn SHPropStgReadMultiple(
    storage: *mut c_void,
    page: u32,
    count: u32,
    specs: *const u8,
    values: *mut u8,
) -> HRESULT {
    if storage.is_null() || (count != 0 && (specs.is_null() || values.is_null())) {
        return E_POINTER;
    }
    if count != 0 {
        let Some(len) = count.checked_mul(24) else {
            return E_INVALIDARG;
        };
        std::ptr::write_bytes(values, 0, len as usize);
    }
    let hr = com_call_slot(storage, 3, count as u64, specs as u64, values as u64);
    if hr < 0 {
        return hr;
    }
    let cp = if page == 0 {
        let Ok(cp) = property_codepage(storage) else {
            return S_OK;
        };
        cp
    } else {
        page
    };
    let Ok(fmt) = storage_stat(storage) else {
        return S_OK;
    };
    let changed = match convert_summary(fmt, cp, count, specs, values, true) {
        Ok(changed) => changed,
        Err(hr) => {
            let _ = crate::misc::ole32::FreePropVariantArray(count, values);
            return hr;
        }
    };
    for (index, mut item) in changed {
        // Exchange ownership without assuming alignment. Drop frees the
        // original storage-provided ANSI string or vector.
        std::ptr::swap_nonoverlapping(values.add(index * 24), item.0.as_mut_ptr(), 24);
    }
    S_OK
}

/// SHELL32.689. Stat and discovery of PID_CODEPAGE precede WriteMultiple.
/// A caller-supplied code page suppresses the additional property read.
pub unsafe extern "win64" fn SHPropStgWriteMultiple(
    storage: *mut c_void,
    page: *mut u32,
    count: u32,
    specs: *const u8,
    values: *mut u8,
    first_id: u32,
) -> HRESULT {
    if storage.is_null() || (count != 0 && (specs.is_null() || values.is_null())) {
        return E_POINTER;
    }
    // Use the same checked byte bound as the read side before
    // invoking the provider or walking the paired arrays.
    if count.checked_mul(24).is_none() {
        return E_INVALIDARG;
    }
    let fmt = match storage_stat(storage) {
        Ok(fmt) => fmt,
        Err(hr) => return hr,
    };
    let cp = if page.is_null() || page.read_unaligned() == 0 {
        let cp = match property_codepage(storage) {
            Ok(0) => return E_FAIL,
            Ok(cp) => cp,
            Err(hr) => return hr,
        };
        if !page.is_null() {
            page.write_unaligned(cp);
        }
        cp
    } else {
        page.read_unaligned()
    };
    let changed = match convert_summary(fmt, cp, count, specs, values, false) {
        Ok(changed) => changed,
        Err(hr) => return hr,
    };
    let mut batch = Vec::<[u8; 24]>::new();
    let input = if changed.is_empty() {
        values
    } else {
        if batch.try_reserve_exact(count as usize).is_err() {
            return E_OUTOFMEMORY;
        }
        // Borrow unmodified values, including interfaces. Only the
        // replacement strings in changed are owned by this frame.
        for i in 0..count as usize {
            batch.push(values.add(i * 24).cast::<[u8; 24]>().read_unaligned());
        }
        for (i, item) in &changed {
            batch[*i] = item.0;
        }
        batch.as_mut_ptr().cast::<u8>()
    };
    com_call_slot_raw(
        storage,
        4,
        &[count as u64, specs as u64, input as u64, first_id as u64],
    )
    .map_or(E_NOTIMPL, |r| r as HRESULT)
}

// A window owns the values independently of the lifetime of individual
// IPropertyStore objects. VT_EMPTY removes the entry. Arc snapshots avoid
// calling guest AddRef or Release while holding a property-store lock.
type Key = [u8; 20];
struct Value([u8; 24]);

impl Drop for Value {
    fn drop(&mut self) {
        unsafe {
            let _ = PropVariantClear(self.0.as_mut_ptr());
        }
    }
}

#[derive(Clone)]
enum Content {
    Stored(Arc<Value>),
    Deferred(Arc<ComPtr>, bool),
}

type Entry = (Key, Content);
struct Store {
    entries: Mutex<Option<Vec<Entry>>>,
    writable: bool,
    versions: Option<VersionSource>,
}

impl Store {
    fn new(entries: Vec<Entry>, writable: bool) -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(Some(entries)),
            writable,
            versions: None,
        })
    }

    fn version_entries(&self) -> &[(Key, String)] {
        self.versions.as_ref().map_or(&[], VersionSource::entries)
    }
}

fn window_stores() -> &'static Mutex<HashMap<usize, Arc<Store>>> {
    static STORES: OnceLock<Mutex<HashMap<usize, Arc<Store>>>> = OnceLock::new();
    STORES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn forget_window_properties(hwnd: usize) {
    let store = window_stores()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
    if let Some(store) = store {
        let old = store
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(old);
    }
}

type StorePtr = *mut ComObj<Arc<Store>>;
unsafe extern "win64" fn store_qi(
    this: StorePtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, out, &[IID_PROPERTY_STORE])
}

unsafe extern "win64" fn store_count(this: StorePtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let store = ComObj::inner(this);
    let extra = store.version_entries().len();
    let entries = store.entries.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entries) = entries.as_ref() else {
        return INVALID_WINDOW;
    };
    out.write_unaligned((entries.len() + extra) as u32);
    S_OK
}

unsafe extern "win64" fn store_at(this: StorePtr, index: u32, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let store = ComObj::inner(this);
    let offset = {
        let entries = store.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entries) = entries.as_ref() else {
            return INVALID_WINDOW;
        };
        if let Some((key, _)) = entries.get(index as usize) {
            out.cast::<Key>().write_unaligned(*key);
            return S_OK;
        }
        index as usize - entries.len()
    };
    // A delayed file read must never run under the property store lock.
    let Some((key, _)) = store.version_entries().get(offset) else {
        return E_INVALIDARG;
    };
    out.cast::<Key>().write_unaligned(*key);
    S_OK
}

unsafe extern "win64" fn store_get(this: StorePtr, key: *const u8, out: *mut u8) -> HRESULT {
    if key.is_null() || out.is_null() {
        return E_POINTER;
    }
    let key = key.cast::<Key>().read_unaligned();
    std::ptr::write_bytes(out, 0, 24);
    let found = {
        let entries = ComObj::inner(this)
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(entries) = entries.as_ref() else {
            return INVALID_WINDOW;
        };
        entries.iter().find(|e| e.0 == key).map(|e| e.1.clone())
    };
    match found {
        Some(Content::Stored(value)) => PropVariantCopy(out, value.0.as_ptr()),
        Some(Content::Deferred(item, best_effort)) => {
            let hr = super::shell_item2_get_property(item.as_ptr().cast(), key.as_ptr(), out);
            if hr < 0 && best_effort {
                let _ = PropVariantClear(out);
                S_OK
            } else {
                hr
            }
        }
        None => {
            let Some(source) = &ComObj::inner(this).versions else {
                return S_OK;
            };
            if !source.fields.iter().any(|e| e.0 == key) {
                return S_OK;
            }
            let Some((_, text)) = source.entries().iter().find(|e| e.0 == key) else {
                return S_OK;
            };
            crate::misc::propsys::InitPropVariantFromString(
                crate::strings::to_wide_z(text).as_ptr(),
                out,
            )
        }
    }
}

unsafe extern "win64" fn store_set(this: StorePtr, key: *const u8, value: *const u8) -> HRESULT {
    if key.is_null() || value.is_null() {
        return E_POINTER;
    }
    let key = key.cast::<Key>().read_unaligned();
    let store = ComObj::inner(this);
    if !store.writable {
        return STG_E_ACCESSDENIED;
    }
    let new = match value.cast::<u16>().read_unaligned() {
        0 => None,
        vt if vt & 0x4000 != 0 => return E_INVALIDARG,
        _ => {
            let mut copied = [0u8; 24];
            let hr = PropVariantCopy(copied.as_mut_ptr(), value);
            if hr < 0 {
                return hr;
            }
            Some(Content::Stored(Arc::new(Value(copied))))
        }
    };
    let old = {
        let mut entries = store.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entries) = entries.as_mut() else {
            return INVALID_WINDOW;
        };
        match (entries.iter().position(|e| e.0 == key), new) {
            (Some(i), Some(value)) => Some(std::mem::replace(&mut entries[i].1, value)),
            (Some(i), None) => Some(entries.remove(i).1),
            (None, Some(value)) => {
                entries.push((key, value));
                None
            }
            (None, None) => None,
        }
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn store_commit(this: StorePtr) -> HRESULT {
    let store = ComObj::inner(this);
    if !store.writable {
        STG_E_ACCESSDENIED
    } else if store
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_none()
    {
        INVALID_WINDOW
    } else {
        // SHGetPropertyStoreForWindow stores changes immediately.
        S_OK
    }
}

unsafe fn new_store(data: Arc<Store>) -> StorePtr {
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    let vt = register_vtable_once(&TABLE, || {
        [
            store_qi as *const () as usize,
            com_add_ref::<Arc<Store>> as *const () as usize,
            com_release::<Arc<Store>> as *const () as usize,
            store_count as *const () as usize,
            store_at as *const () as usize,
            store_get as *const () as usize,
            store_set as *const () as usize,
            store_commit as *const () as usize,
        ]
    });
    ComObj::new(vt, data)
}

unsafe fn return_store(data: Arc<Store>, riid: *const u8, out: *mut *mut c_void) -> HRESULT {
    let obj = new_store(data);
    let hr = store_qi(obj, riid.cast(), out);
    com_release(obj);
    hr
}

pub unsafe extern "win64" fn SHGetPropertyStoreForWindow(
    hwnd: HWND,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let hwnd = hwnd as usize;
    let store = {
        let mut stores = window_stores().lock().unwrap_or_else(|e| e.into_inner());
        if hwnd != crate::user32::window::DESKTOP_HWND && !crate::user32::window::exists(hwnd) {
            return INVALID_WINDOW;
        }
        stores
            .entry(hwnd)
            .or_insert_with(|| Store::new(Vec::new(), true))
            .clone()
    };
    return_store(store, riid, out)
}

unsafe fn temporary_item_store(item: *mut c_void) -> Result<ComPtr, HRESULT> {
    if item.is_null() {
        return Err(E_POINTER);
    }
    let mut item2 = null_mut::<c_void>();
    let hr = com_call_qi(item, &IID_IShellItem2, &mut item2);
    if hr < 0 {
        return Err(hr);
    }
    let mut store = null_mut::<c_void>();
    let hr = com_call_slot(
        item2,
        8,
        GPS_TEMPORARY as u64,
        &IID_PROPERTY_STORE as *const Guid as u64,
        (&raw mut store) as u64,
    );
    com_call_release(item2);
    if hr < 0 {
        return Err(hr);
    }
    ComPtr::from_raw(store).ok_or(E_FAIL)
}

pub unsafe extern "win64" fn SHSetTemporaryPropertyForItem(
    item: *mut c_void,
    key: *const u8,
    value: *const u8,
) -> HRESULT {
    if key.is_null() || value.is_null() {
        return E_POINTER;
    }
    match temporary_item_store(item) {
        Ok(store) => com_call_slot(store.as_ptr(), 6, key as u64, value as u64, 0),
        Err(hr) => hr,
    }
}

pub(crate) unsafe fn get_temporary_property_for_item(
    item: *mut c_void,
    key: *const u8,
    value: *mut u8,
) -> HRESULT {
    if key.is_null() || value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_bytes(value, 0, 24);
    match temporary_item_store(item) {
        Ok(store) => com_call_slot(store.as_ptr(), 5, key as u64, value as u64, 0),
        Err(hr) => hr,
    }
}

const GPS_HANDLERPROPERTIESONLY: u32 = 1;
const GPS_READWRITE: u32 = 2;
const GPS_FASTPROPERTIESONLY: u32 = 8;
const GPS_OPENSLOWITEM: u32 = 0x10;
const GPS_DELAYCREATION: u32 = 0x20;
const GPS_BESTEFFORT: u32 = 0x40;
const GPS_EXTRINSICPROPERTIES: u32 = 0x200;
const GPS_EXTRINSICPROPERTIESONLY: u32 = 0x400;
const GPS_VOLATILEPROPERTIES: u32 = 0x800;
const GPS_VOLATILEPROPERTIESONLY: u32 = 0x1000;

fn validate_flags(flags: u32) -> Result<(), HRESULT> {
    let handler = flags & (GPS_HANDLERPROPERTIESONLY | GPS_READWRITE) != 0;
    if flags & !0x1fff != 0
        || flags & GPS_TEMPORARY != 0 && flags != GPS_TEMPORARY
        || handler && flags & (GPS_FASTPROPERTIESONLY | GPS_BESTEFFORT) != 0
        || flags & GPS_FASTPROPERTIESONLY != 0
            && flags & (GPS_DELAYCREATION | GPS_OPENSLOWITEM) != 0
        || flags & GPS_READWRITE != 0 && flags & GPS_DELAYCREATION != 0
    {
        return Err(E_INVALIDARG);
    }
    // The virtual volume exposes only its unnamed data stream. There
    // is no alternate stream or volatile property provider to query.
    // BESTEFFORT permits omission when a primary store is also requested.
    let only = flags & (GPS_EXTRINSICPROPERTIESONLY | GPS_VOLATILEPROPERTIESONLY);
    let include = flags & (GPS_EXTRINSICPROPERTIES | GPS_VOLATILEPROPERTIES);
    if only != 0 || include != 0 && flags & GPS_BESTEFFORT == 0 {
        log::warn!(
            "IShellItem2::GetPropertyStore cannot provide secondary or volatile properties for flags {flags:#x}"
        );
        return Err(E_NOTIMPL);
    }
    Ok(())
}

// FileVersion and company fields correspond to StringFileInfo entries in
// VERSIONINFO, with the names and keys specified by WinSDK propkey.h.
// Translation data is counted in bytes, strings in UTF-16 code units.
const VERSION_FMT: Guid = guid("0cef7d53-fa64-11d1-a203-0000f81fedee");
const MEDIA_SUMMARY: Guid = guid("64440492-4c8b-11d1-8b70-080036b11a03");
const VERSION_FIELDS: [(Guid, u32, &str); 8] = [
    (VERSION_FMT, 3, "FileDescription"),
    (VERSION_FMT, 4, "FileVersion"),
    (VERSION_FMT, 5, "InternalName"),
    (VERSION_FMT, 6, "OriginalFilename"),
    (VERSION_FMT, 7, "ProductName"),
    (VERSION_FMT, 9, "LegalTrademarks"),
    (DOC_SUMMARY, 15, "CompanyName"),
    (MEDIA_SUMMARY, 11, "LegalCopyright"),
];

pub(super) fn version_field(format: Guid, id: u32) -> Option<&'static str> {
    VERSION_FIELDS
        .iter()
        .find_map(|&(fmt, pid, name)| (fmt == format && pid == id).then_some(name))
}

fn version_query<'a>(block: &'a [u8], subkey: &str, text: bool) -> Option<&'a [u8]> {
    let (start, count, is_string) = crate::misc::version::query_ver_node(block, subkey)?;
    if is_string != text {
        return None;
    }
    let bytes = count.checked_mul(if is_string { 2 } else { 1 })?;
    block.get(start..start.checked_add(bytes)?)
}

struct VersionStrings<'a> {
    block: &'a [u8],
    languages: Vec<(u16, u16)>,
}

impl<'a> VersionStrings<'a> {
    fn parse(resource: &'a [u8]) -> Option<Self> {
        let count = u16::from_le_bytes(resource.get(..2)?.try_into().ok()?) as usize;
        if count < 6 {
            return None;
        }
        let block = resource.get(..count)?;
        let table = version_query(block, r"\VarFileInfo\Translation", false)?;
        if table.is_empty() || table.len() % 4 != 0 {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        let languages = table
            .chunks_exact(4)
            .map(|p| {
                (
                    u16::from_le_bytes([p[0], p[1]]),
                    u16::from_le_bytes([p[2], p[3]]),
                )
            })
            .filter(|pair| seen.insert(*pair))
            .collect();
        Some(Self { block, languages })
    }

    fn field(&self, name: &str) -> Option<String> {
        if name.is_empty() || name.contains(['\\', '\0']) {
            return None;
        }
        self.languages.iter().find_map(|&(lang, cp)| {
            let path = format!(r"\StringFileInfo\{lang:04x}{cp:04x}\{name}");
            let bytes = version_query(self.block, &path, true)?;
            if !bytes.ends_with(&[0, 0]) {
                return None;
            }
            let units: Vec<_> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            String::from_utf16(&units).ok().filter(|s| !s.is_empty())
        })
    }
}

pub(in crate::misc) fn version_string(path: &str, field: &str) -> Option<String> {
    let bytes = crate::misc::version::load_version_blob(path)?;
    VersionStrings::parse(&bytes)?.field(field)
}

// All fields in one property store come from a single bounded RT_VERSION
// snapshot. Missing strings do not add empty keys to GetAt/GetCount.
struct VersionSource {
    path: String,
    fields: Vec<(Key, &'static str)>,
    loaded: OnceLock<Vec<(Key, String)>>,
}

impl VersionSource {
    fn entries(&self) -> &[(Key, String)] {
        self.loaded.get_or_init(|| {
            let Some(bytes) = crate::misc::version::load_version_blob(&self.path) else {
                return Vec::new();
            };
            let Some(strings) = VersionStrings::parse(&bytes) else {
                return Vec::new();
            };
            self.fields
                .iter()
                .filter_map(|&(key, name)| Some((key, strings.field(name)?)))
                .collect()
        })
    }
}

fn raw_key(fmtid: Guid, pid: u32) -> Key {
    let mut bytes = [0; 20];
    bytes[..16].copy_from_slice(&fmtid.to_bytes());
    bytes[16..].copy_from_slice(&pid.to_le_bytes());
    bytes
}

fn file_keys() -> [Key; 10] {
    // Use the same PROPERTYKEYs and handlers as IShellItem2::GetProperty.
    [
        (FMTID_STORAGE, 10),
        (FMTID_STORAGE, 12),
        (FMTID_STORAGE, 13),
        (FMTID_STORAGE, 14),
        (FMTID_STORAGE, 15),
        (FMTID_STORAGE, 16),
        (FMTID_FILE_NAME, 100),
        (FMTID_ITEM_PATH_DISPLAY, 7),
        (FMTID_PARSING_NAME, 24),
        (FMTID_FILE_EXTENSION, 100),
    ]
    .map(|(fmtid, pid)| raw_key(fmtid, pid))
}

unsafe fn filesystem_store(
    this: *mut ShellItemObj,
    keys: &[Key],
    flags: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    let mut entries: Vec<Entry> = Vec::new();
    let best_effort = flags & GPS_BESTEFFORT != 0;
    let mut retained = None;
    let mut fields: Vec<(Key, &'static str)> = Vec::new();
    for &key in keys {
        let Some(prop) = super::match_property_key(key.as_ptr()) else {
            continue;
        };
        if let KnownProperty::Version(field) = prop {
            if flags & GPS_FASTPROPERTIESONLY == 0 && !fields.iter().any(|e| e.0 == key) {
                fields.push((key, field));
            }
            continue;
        }
        if entries.iter().any(|e| e.0 == key) {
            continue;
        }
        let reads_file = matches!(
            prop,
            KnownProperty::Size
                | KnownProperty::FileAttributes
                | KnownProperty::DateAccessed
                | KnownProperty::DateCreated
                | KnownProperty::DateModified
        );
        if reads_file && flags & GPS_FASTPROPERTIESONLY != 0 {
            continue;
        }
        if reads_file && flags & GPS_DELAYCREATION != 0 {
            if retained.is_none() {
                retained = ComPtr::retain(this.cast()).map(Arc::new);
            }
            let Some(item) = retained.as_ref() else {
                return E_POINTER;
            };
            entries.push((key, Content::Deferred(Arc::clone(item), best_effort)));
            continue;
        }
        let mut value = Value([0; 24]);
        let hr = super::shell_item2_get_property(this, key.as_ptr(), value.0.as_mut_ptr());
        if hr < 0 {
            if best_effort {
                continue;
            }
            return hr;
        }
        if value.0.as_ptr().cast::<u16>().read_unaligned() != 0 {
            entries.push((key, Content::Stored(Arc::new(value))));
        }
    }
    let versions = if fields.is_empty() {
        None
    } else {
        let Some(path) = (*this).snapshot_path() else {
            return E_FAIL;
        };
        let source = VersionSource {
            path,
            fields,
            loaded: OnceLock::new(),
        };
        if flags & GPS_DELAYCREATION == 0 {
            source.entries();
        }
        Some(source)
    };
    let store = Store {
        entries: Mutex::new(Some(entries)),
        writable: false,
        versions,
    };
    return_store(Arc::new(store), riid, out)
}

// GPS_DELAYCREATION keeps the shell item and any supplied ICreateObject
// alive. PSCreateDelayedMultiplexPropertyStore resolves source 0 on the
// first innate property query and activates source 1 only on a miss or
// enumeration. GetPropertyStoreForKeys may supply a packed key list that
// will no longer exist at first access, so the factory owns a copy.
struct DelayedSources {
    item: ComPtr,
    creator: Option<ComPtr>,
    name: String,
    class: Guid,
    keys: Vec<Key>,
}

type FactoryPtr = *mut ComObj<DelayedSources>;

unsafe extern "win64" fn factory_qi(
    this: FactoryPtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    const FACTORY: Guid = guid("bc110b6d-57e8-4148-a9c6-91015ab2f3a5");
    const DELAYED: Guid = guid("40d4577f-e237-4bdb-bd69-58f089431b6a");
    qi_helper(this, riid, out, &[FACTORY, DELAYED])
}

unsafe extern "win64" fn factory_store(
    this: FactoryPtr,
    flags: u32,
    creator: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    let item = ComObj::inner(this).item.as_ptr();
    item_properties(item.cast(), None, flags, creator, riid, out)
}

unsafe extern "win64" fn factory_keys(
    this: FactoryPtr,
    keys: *const u8,
    count: u32,
    flags: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    let item = ComObj::inner(this).item.as_ptr();
    shell_item2_get_property_store_for_keys(item.cast(), keys, count, flags, riid, out)
}

unsafe extern "win64" fn factory_delayed(
    this: FactoryPtr,
    flags: u32,
    source: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let factory = ComObj::inner(this);
    match source {
        0 => filesystem_store(
            factory.item.as_ptr().cast(),
            &factory.keys,
            flags,
            riid,
            out,
        ),
        1 => crate::misc::propsys::open_registered_property_handler(
            factory.item.as_ptr(),
            &factory.name,
            factory.class,
            false,
            factory.creator.as_ref().map_or(null_mut(), ComPtr::as_ptr),
            riid,
            out,
        ),
        _ => E_INVALIDARG,
    }
}

impl DelayedSources {
    unsafe fn open(self, flags: u32, riid: *const u8, out: *mut *mut c_void) -> HRESULT {
        static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
        let vt = register_vtable_once(&TABLE, || {
            [
                factory_qi as *const () as usize,
                com_add_ref::<DelayedSources> as *const () as usize,
                com_release::<DelayedSources> as *const () as usize,
                factory_store as *const () as usize,
                factory_keys as *const () as usize,
                factory_delayed as *const () as usize,
            ]
        });
        let factory = ComObj::new(vt, self);
        let sources = [0u32, 1];
        let sources = if flags & GPS_HANDLERPROPERTIESONLY != 0 {
            &sources[1..]
        } else {
            &sources[..]
        };
        let hr = crate::misc::propsys::PSCreateDelayedMultiplexPropertyStore(
            flags,
            factory.cast(),
            sources.as_ptr(),
            sources.len() as u32,
            riid,
            out,
        );
        com_release(factory);
        hr
    }
}

unsafe fn item_properties(
    this: *mut ShellItemObj,
    keys: Option<&[Key]>,
    flags: u32,
    creator: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() || riid.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = validate_flags(flags) {
        return hr;
    }
    if flags == GPS_TEMPORARY {
        // The item owns one reference. Each query returns another reference
        // to that same store, even if every earlier caller has released it.
        let store = (*this).temporary_store.get_or_init(|| {
            let ptr = new_store(Store::new(Vec::new(), true));
            ComPtr::from_raw(ptr.cast()).expect("Box::into_raw is nonnull")
        });
        return com_call_qi(store.as_ptr(), riid.cast(), out);
    }
    use crate::misc::propsys::{
        open_registered_property_handler, property_handler_registration,
        PSCreateMultiplexPropertyStore, NO_PROPERTY_HANDLER,
    };
    let all;
    let requested = if let Some(keys) = keys {
        keys
    } else {
        all = file_keys()
            .into_iter()
            .chain(VERSION_FIELDS.map(|(fmt, pid, _)| raw_key(fmt, pid)))
            .collect::<Vec<_>>();
        &all
    };
    if flags & GPS_FASTPROPERTIESONLY != 0 {
        return filesystem_store(this, requested, flags, riid, out);
    }
    let handler_only = flags & (GPS_HANDLERPROPERTIESONLY | GPS_READWRITE) != 0;
    let Some(name) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let clsid = match property_handler_registration(&name) {
        Ok(c) => c,
        Err(hr) if !handler_only && (hr == NO_PROPERTY_HANDLER || flags & GPS_BESTEFFORT != 0) => {
            return filesystem_store(this, requested, flags, riid, out);
        }
        Err(hr) => return hr,
    };
    if flags & GPS_DELAYCREATION != 0 {
        let Some(item) = ComPtr::retain(this.cast()) else {
            return E_POINTER;
        };
        let mut keys = Vec::new();
        if keys.try_reserve(requested.len()).is_err() {
            return E_OUTOFMEMORY;
        }
        keys.extend_from_slice(requested);
        return DelayedSources {
            item,
            creator: ComPtr::retain(creator),
            name,
            class: clsid,
            keys,
        }
        .open(flags, riid, out);
    }
    if handler_only {
        return open_registered_property_handler(
            this.cast(),
            &name,
            clsid,
            flags & GPS_READWRITE != 0,
            creator,
            riid,
            out,
        );
    }
    let iid = IID_PROPERTY_STORE.to_bytes();
    let mut base = null_mut::<c_void>();
    let hr = filesystem_store(this, requested, flags, iid.as_ptr(), &mut base);
    if hr < 0 {
        return hr;
    }
    let Some(base) = ComPtr::from_raw(base) else {
        return E_FAIL;
    };
    let mut handler = null_mut::<c_void>();
    let hr = open_registered_property_handler(
        this.cast(),
        &name,
        clsid,
        false,
        creator,
        iid.as_ptr(),
        &mut handler,
    );
    if hr < 0 {
        return if flags & GPS_BESTEFFORT != 0 {
            com_call_qi(base.as_ptr(), riid.cast(), out)
        } else {
            hr
        };
    }
    let Some(handler) = ComPtr::from_raw(handler) else {
        return E_FAIL;
    };
    let stores = [base.as_ptr(), handler.as_ptr()];
    PSCreateMultiplexPropertyStore(stores.as_ptr(), 2, riid, out)
}

pub(super) unsafe extern "win64" fn shell_item2_get_property_store(
    this: *mut ShellItemObj,
    flags: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    item_properties(this, None, flags, null_mut(), riid, out)
}

pub(super) unsafe extern "win64" fn shell_item2_get_property_store_with_create_object(
    this: *mut ShellItemObj,
    flags: u32,
    creator: *mut c_void,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    item_properties(this, None, flags, creator, riid, out)
}

pub(super) unsafe extern "win64" fn shell_item2_get_property_store_for_keys(
    this: *mut ShellItemObj,
    keys: *const u8,
    count: u32,
    flags: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if keys.is_null() || out.is_null() {
        return E_POINTER;
    }
    if count == 0 || count.checked_mul(20).is_none() {
        return E_INVALIDARG;
    }
    // [u8;20] has byte alignment, including for packed guest buffers.
    let keys = std::slice::from_raw_parts(keys.cast::<Key>(), count as usize);
    item_properties(this, Some(keys), flags, null_mut(), riid, out)
}

fn registered_property_list(path: &str, key: PropertyKey) -> Option<String> {
    use super::wine_paths::{registry_default, registry_string};
    const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
    let name = crate::misc::propsys::property_list_registration_name(key.fmtid, key.pid)?;
    let lookup = |class: &str| registry_string(HKCR, class, Some(name));
    let file = shell_item_leaf_name(path);
    if let Some(pos) = file.rfind('.') {
        let ext = &file[pos..];
        if let Some(s) = registry_default(HKCR, ext)
            .filter(|class| !class.is_empty())
            .and_then(|class| lookup(&class))
            .or_else(|| lookup(&format!(r"SystemFileAssociations\{ext}")))
            .or_else(|| {
                registry_string(HKCR, ext, Some("PerceivedType"))
                    .and_then(|ty| lookup(&format!(r"SystemFileAssociations\{ty}")))
            })
        {
            return Some(s);
        }
    }
    lookup("*").or_else(|| lookup("AllFilesystemObjects"))
}

pub(super) unsafe extern "win64" fn shell_item2_get_property_description_list(
    this: *mut ShellItemObj,
    key: *const u8,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || key.is_null() || riid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let Some(path) = (*this).snapshot_path() else {
        return E_FAIL;
    };
    let Some(text) = registered_property_list(&path, key.cast::<PropertyKey>().read_unaligned())
    else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    crate::misc::propsys::PSGetPropertyDescriptionListFromString(
        crate::strings::to_wide_z(&text).as_ptr(),
        riid,
        out,
    )
}

pub(super) unsafe fn store_from_parsing_name(
    name: LPCWSTR,
    context: *mut c_void,
    flags: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() || riid.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = validate_flags(flags) {
        return hr;
    }
    let mut item = null_mut::<c_void>();
    let hr = SHCreateItemFromParsingName(
        name,
        context,
        IID_IShellItem2.to_bytes().as_ptr(),
        &mut item,
    );
    if hr < 0 {
        return hr;
    }
    let hr = com_call_slot(item, 8, flags as u64, riid as u64, out as u64);
    com_call_release(item);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    // Synthetic data-only x64 resource fixture, with no executable section.
    fn version_image(title: &str) -> Vec<u8> {
        fn node(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
            let mut bytes = vec![0u8; 6];
            bytes[4] = u8::from(text);
            let count = value.len() / if text { 2 } else { 1 };
            bytes[2..4].copy_from_slice(&(count as u16).to_le_bytes());
            bytes.extend(to_wide_z(key).into_iter().flat_map(u16::to_le_bytes));
            bytes.resize(bytes.len().next_multiple_of(4), 0);
            bytes.extend_from_slice(value);
            for child in children {
                bytes.resize(bytes.len().next_multiple_of(4), 0);
                bytes.extend_from_slice(child);
            }
            let size = bytes.len() as u16;
            bytes[..2].copy_from_slice(&size.to_le_bytes());
            bytes
        }
        let field = |name: &str, value: &str| {
            let bytes: Vec<u8> = to_wide_z(value)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            node(name, true, &bytes, &[])
        };
        let properties = [
            field("FileDescription", title),
            field("FileVersion", "1.7.0.2"),
            field("CompanyName", "Example"),
        ];
        let strings = node(
            "StringFileInfo",
            true,
            &[],
            &[node("040904B0", true, &[], &properties)],
        );
        // The first advertised translation has no strings.
        let translation = node("Translation", false, &[12, 4, 176, 4, 9, 4, 176, 4], &[]);
        let vars = node("VarFileInfo", true, &[], &[translation]);
        let mut fixed = [0u8; 52];
        fixed[..4].copy_from_slice(&0xfeef_04bdu32.to_le_bytes());
        fixed[4..8].copy_from_slice(&0x10000u32.to_le_bytes());
        let block = node("VS_VERSION_INFO", false, &fixed, &[vars, strings]);
        let mut image = vec![0u8; 0x600];
        image[..2].copy_from_slice(b"MZ");
        image[0x80..0x82].copy_from_slice(b"PE");
        image[0x188..0x18d].copy_from_slice(b".rsrc");
        for (off, n) in [
            (0x84, 0x8664u16),
            (0x86, 1),
            (0x94, 0xf0),
            (0x96, 0x2022),
            (0x98, 0x20b),
            (0x20e, 1),
            (0x226, 1),
            (0x23e, 1),
        ] {
            image[off..off + 2].copy_from_slice(&n.to_le_bytes());
        }
        for (off, n) in [
            (0x3c, 0x80u32),
            (0xb8, 0x1000),
            (0xbc, 0x200),
            (0xd0, 0x2000),
            (0xd4, 0x200),
            (0x104, 16),
            (0x118, 0x1000),
            (0x11c, 0x400),
            (0x190, 0x400),
            (0x194, 0x1000),
            (0x198, 0x400),
            (0x19c, 0x200),
            (0x1ac, 0x4000_0040),
            (0x210, 16),
            (0x214, 0x8000_0018),
            (0x228, 1),
            (0x22c, 0x8000_0030),
            (0x240, 0x409),
            (0x244, 0x48),
            (0x248, 0x1080),
            (0x24c, block.len() as u32),
        ] {
            image[off..off + 4].copy_from_slice(&n.to_le_bytes());
        }
        image[0x280..0x280 + block.len()].copy_from_slice(&block);
        image
    }

    #[test]
    fn version_strings_reject_malformed_lengths_and_types() {
        let image = version_image("Sample");
        let mut block = image[0x280..].to_vec();
        let find = |tag: &str| {
            let name: Vec<_> = to_wide_z(tag)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            image[0x280..]
                .windows(name.len())
                .position(|v| v == name)
                .unwrap()
                - 6
        };
        let translation = find("Translation");
        let description = find("FileDescription");
        let length = u16::from_le_bytes([block[0], block[1]]) as usize;
        assert!(VersionStrings::parse(&block[..length - 1]).is_none());
        block[translation + 2] = 5;
        assert!(VersionStrings::parse(&block).is_none());
        block[translation + 2] = 8;
        block[description + 4] = 0;
        assert!(VersionStrings::parse(&block)
            .unwrap()
            .field("FileDescription")
            .is_none());
        block[description + 4] = 1;
        block[description + 2] = 255;
        assert!(VersionStrings::parse(&block)
            .unwrap()
            .field("FileDescription")
            .is_none());
    }

    #[test]
    fn version_properties_share_a_snapshot_and_skip_fast_only_reads() {
        unsafe {
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "shell-version-{}-{}",
                std::process::id(),
                unique
            ));
            std::fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"V:\ShellVersion", &dir);
            let file = dir.join("sample.propsys-version");
            let first = version_image("Éditeur Σ");
            std::fs::write(&file, &first).unwrap();
            let path = r"V:\ShellVersion\sample.propsys-version";
            let item = ShellItemObj::new_raw(Vec::new(), path.to_owned());
            let obj = item.cast::<c_void>();
            let mut packed = [0u8; 81];
            let keys = packed.as_mut_ptr().add(1).cast::<Key>();
            for (i, name) in [
                "System.FileDescription",
                "System.FileVersion",
                "System.Company",
                "System.Trademarks",
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(
                    crate::misc::propsys::PSGetPropertyKeyFromName(
                        to_wide_z(name).as_ptr(),
                        keys.add(i).cast()
                    ),
                    S_OK
                );
            }
            let mut raw = [0u8; 25];
            let pv = raw.as_mut_ptr().add(1);
            let mut text = null_mut::<u16>();
            assert_eq!(com_call_slot(obj, 13, keys as u64, pv as u64, 0), S_OK);
            assert_eq!(pv.cast::<u16>().read_unaligned(), LPWSTR_TYPE);
            assert_eq!(
                from_wide(pv.add(8).cast::<LPCWSTR>().read_unaligned()),
                "Éditeur Σ"
            );
            assert_eq!(PropVariantClear(pv), S_OK);
            assert_eq!(
                com_call_slot(obj, 17, keys.add(2) as u64, (&raw mut text) as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(text), "Example");
            crate::misc::ole32::CoTaskMemFree(text.cast());
            let open = |flags| {
                let mut store = null_mut::<c_void>();
                assert_eq!(
                    shell_item2_get_property_store_for_keys(
                        item,
                        keys.cast(),
                        4,
                        flags,
                        IID_PROPERTY_STORE.to_bytes().as_ptr(),
                        &mut store
                    ),
                    S_OK
                );
                ComPtr::from_raw(store).unwrap()
            };
            let eager = open(0);
            let delayed = open(GPS_DELAYCREATION);
            let fast = open(GPS_FASTPROPERTIESONLY);
            let count = |store: &ComPtr| {
                let mut n = u32::MAX;
                assert_eq!(
                    com_call_slot(store.as_ptr(), 3, (&raw mut n) as u64, 0, 0),
                    S_OK
                );
                n
            };
            assert_eq!(count(&eager), 3);
            assert_eq!(count(&fast), 0);
            let mut first_key = [0u8; 21];
            assert_eq!(
                com_call_slot(
                    eager.as_ptr(),
                    4,
                    0,
                    first_key.as_mut_ptr().add(1) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(first_key[1..], keys.read_unaligned());
            std::fs::write(&file, version_image("Later")).unwrap();
            for (store, expected) in [(&eager, "Éditeur Σ"), (&delayed, "Later")] {
                assert_eq!(
                    com_call_slot(store.as_ptr(), 5, keys as u64, pv as u64, 0),
                    S_OK
                );
                assert_eq!(
                    from_wide(pv.add(8).cast::<LPCWSTR>().read_unaligned()),
                    expected
                );
                assert_eq!(PropVariantClear(pv), S_OK);
            }
            std::fs::write(&file, &first[..32]).unwrap();
            assert_eq!(
                com_call_slot(obj, 13, keys as u64, pv as u64, 0),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert_eq!(pv.cast::<u16>().read_unaligned(), 0);
            assert_eq!(
                com_call_slot(obj, 17, keys as u64, (&raw mut text) as u64, 0),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert!(text.is_null());
            assert_eq!(count(&open(0)), 0);
            assert_eq!(count(&delayed), 3);
            assert_eq!(com_call_release(obj), 0);
            std::fs::remove_file(&file).unwrap();
            std::fs::remove_dir(&dir).unwrap();
        }
    }

    // Local interfaces with a call log verify slot order, ownership and
    // stack arguments without relying on a particular file format handler.
    #[repr(C)]
    struct TestStorage {
        methods: *const usize,
        calls: Vec<&'static str>,
        codepage: u16,
        stat_result: HRESULT,
        write: (u32, usize, usize, u32),
    }

    #[repr(C)]
    struct TestSet {
        methods: *const usize,
        storage: *mut TestStorage,
        open_result: HRESULT,
        create: (usize, usize, u32, u32),
    }

    unsafe extern "win64" fn release(this: *mut TestStorage) -> u32 {
        (*this).calls.push("release");
        1
    }

    unsafe extern "win64" fn read(
        this: *mut TestStorage,
        count: u32,
        specs: *const u64,
        values: *mut u8,
    ) -> HRESULT {
        if count == 1 && specs.cast::<[u64; 2]>().read_unaligned() == CODEPAGE_SPEC {
            (*this).calls.push("codepage");
            values.cast::<u16>().write_unaligned(2);
            values
                .add(8)
                .cast::<u16>()
                .write_unaligned((*this).codepage);
            S_OK
        } else if count == 2
            && std::slice::from_raw_parts(values, 48)
                .iter()
                .all(|b| *b == 0)
        {
            (*this).calls.push("read");
            values.cast::<u16>().write_unaligned(3);
            values.add(8).cast::<i32>().write_unaligned(-43);
            S_OK
        } else {
            E_INVALIDARG
        }
    }

    unsafe extern "win64" fn write(
        this: *mut TestStorage,
        count: u32,
        specs: *const u8,
        values: *const u8,
        first: u32,
    ) -> HRESULT {
        (*this).calls.push("write");
        (*this).write = (count, specs as usize, values as usize, first);
        S_OK
    }

    unsafe extern "win64" fn stat(this: *mut TestStorage, out: *mut u8) -> HRESULT {
        (*this).calls.push("stat");
        std::ptr::write_bytes(out, 0, 64);
        (*this).stat_result
    }

    unsafe extern "win64" fn open(
        this: *mut TestSet,
        _fmtid: *const u8,
        _mode: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let storage = (*this).storage;
        (*storage).calls.push("open");
        if (*this).open_result >= 0 {
            out.write_unaligned(storage.cast());
        }
        (*this).open_result
    }
    unsafe extern "win64" fn delete(this: *mut TestSet, _fmtid: *const u8) -> HRESULT {
        (*(*this).storage).calls.push("delete");
        S_OK
    }
    unsafe extern "win64" fn create(
        this: *mut TestSet,
        fmtid: *const u8,
        class: *const u8,
        flags: u32,
        mode: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        (*this).create = (fmtid as usize, class as usize, flags, mode);
        (*(*this).storage).calls.push("create");
        out.write_unaligned((*this).storage.cast());
        S_OK
    }

    #[test]
    fn structured_storage_recreates_in_order_and_forwards_caller_arrays() {
        unsafe {
            static STORAGE: OnceLock<[usize; 15]> = OnceLock::new();
            static SET: OnceLock<[usize; 7]> = OnceLock::new();
            let mut storage = TestStorage {
                methods: register_vtable_once(&STORAGE, || {
                    let mut table = [0usize; 15];
                    table[2] = release as *const () as usize;
                    table[3] = read as *const () as usize;
                    table[4] = write as *const () as usize;
                    table[14] = stat as *const () as usize;
                    table
                }),
                calls: Vec::new(),
                codepage: 65001,
                stat_result: S_OK,
                write: (0, 0, 0, 0),
            };
            let mut set = TestSet {
                methods: register_vtable_once(&SET, || {
                    [
                        0,
                        0,
                        0,
                        create as *const () as usize,
                        open as *const () as usize,
                        delete as *const () as usize,
                        0,
                    ]
                }),
                storage: &raw mut storage,
                open_result: S_OK,
                create: (0, 0, 0, 0),
            };
            let sets = (&raw mut set).cast::<c_void>();
            let fmtid = FMTID_STORAGE.to_bytes();
            let class = FMTID_FILE_NAME.to_bytes();
            let mut raw = [0xa5; 64];
            let pv = raw.as_mut_ptr().add(1);
            let out = pv.add(48).cast::<*mut c_void>();
            let page = pv.add(56).cast::<u32>();
            let specs = [1u64, 4, 1, 5];
            let ps = specs.as_ptr().cast::<u8>();
            assert_eq!(
                SHPropStgCreate(sets, fmtid.as_ptr(), class.as_ptr(), 2, 16, 2, out, page),
                S_OK
            );
            assert_eq!(
                set.create,
                (fmtid.as_ptr() as usize, class.as_ptr() as usize, 2, 16)
            );
            assert_eq!(
                storage.calls,
                ["open", "release", "delete", "create", "codepage"]
            );
            assert_eq!(page.read_unaligned(), 65001);
            let obj = out.read_unaligned();
            assert_eq!(obj, (&raw mut storage).cast::<c_void>());
            storage.calls.clear();
            let old = raw;
            assert_eq!(
                SHPropStgReadMultiple(obj, 0, u32::MAX, ps, pv),
                E_INVALIDARG
            );
            assert_eq!(
                SHPropStgWriteMultiple(obj, page, u32::MAX, ps, pv, 19),
                E_INVALIDARG
            );
            assert_eq!(raw, old);
            assert!(storage.calls.is_empty());
            assert_eq!(SHPropStgReadMultiple(obj, 0, 2, ps, pv), S_OK);
            assert_eq!(storage.calls, ["read", "codepage", "stat"]);
            assert_eq!(pv.add(8).cast::<i32>().read_unaligned(), -43);
            assert_eq!(raw[0], 0xa5);
            assert_eq!(raw[61], 0xa5);
            storage.calls.clear();
            assert_eq!(SHPropStgWriteMultiple(obj, page, 2, ps, pv, 19), S_OK);
            assert_eq!(storage.calls, ["stat", "write"]);
            assert_eq!(storage.write, (2, ps as usize, pv as usize, 19));
            storage.calls.clear();
            page.write_unaligned(0);
            storage.codepage = 1252;
            assert_eq!(SHPropStgWriteMultiple(obj, page, 2, ps, pv, 20), S_OK);
            assert_eq!(storage.calls, ["stat", "codepage", "write"]);
            assert_eq!(page.read_unaligned(), 1252);
            storage.calls.clear();
            storage.stat_result = STG_E_ACCESSDENIED;
            assert_eq!(
                SHPropStgWriteMultiple(obj, null_mut(), 2, ps, pv, 2),
                STG_E_ACCESSDENIED
            );
            assert_eq!(storage.calls, ["stat"]);
            storage.calls.clear();
            set.open_result = E_FAIL;
            let sets = (&raw mut set).cast::<c_void>();
            assert_eq!(
                SHPropStgCreate(sets, fmtid.as_ptr(), null(), 0, 0, 3, out, page),
                E_FAIL
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(storage.calls, ["open"]);
            storage.calls.clear();
            assert_eq!(
                SHPropStgCreate(sets, fmtid.as_ptr(), null(), 0, 0, 4, out, null_mut()),
                S_OK
            );
            assert_eq!(storage.calls, ["open", "create"]);
            assert_eq!(
                SHPropStgCreate(sets, fmtid.as_ptr(), null(), 0, 0, 5, out, page),
                E_INVALIDARG
            );
            assert!(out.read_unaligned().is_null());
        }
    }

    #[test]
    fn ansi_document_vectors_convert_in_pairs_and_roll_back_malformed_records() {
        unsafe {
            let left = b"Caf\xe9\0";
            let right = b"Price in \x80\0";
            let names = [left.as_ptr(), right.as_ptr()];
            let parts = [0x101eu64, 2, names.as_ptr() as u64];
            let pairs = [[30u64, left.as_ptr() as u64, 0], [3, 2, 0]];
            let headers = [0x100cu64, 2, pairs.as_ptr() as u64];
            let input = [headers, parts];
            let specs = [[1u64, 12], [1, 13]];
            let results = convert_summary(
                Some(DOC_SUMMARY),
                1252,
                2,
                specs.as_ptr().cast(),
                input.as_ptr().cast(),
                true,
            )
            .unwrap();
            assert_eq!(results.len(), 2);
            let (_, headers) = &results[0];
            let headers = headers.0.as_ptr();
            let values = headers.add(16).cast::<*const u8>().read_unaligned();
            assert_eq!(values.cast::<u16>().read_unaligned(), LPWSTR_TYPE);
            assert_eq!(
                crate::strings::from_wide(values.add(8).cast::<*const u16>().read_unaligned()),
                "Café"
            );
            assert_eq!(values.add(24).cast::<u16>().read_unaligned(), 3);
            assert_eq!(values.add(32).cast::<u32>().read_unaligned(), 2);
            let (_, parts) = &results[1];
            let parts = parts.0.as_ptr();
            assert_eq!(parts.cast::<u16>().read_unaligned(), 0x101f);
            let ptrs = parts.add(16).cast::<*const *const u16>().read_unaligned();
            assert_eq!(
                crate::strings::from_wide(ptrs.add(1).read_unaligned()),
                "Price in €"
            );
            let unpaired = [0x100cu64, 1, pairs.as_ptr() as u64];
            assert!(matches!(
                heading_pairs(unpaired.as_ptr().cast(), 1252, true),
                Err(E_INVALIDARG)
            ));
            let malformed = [
                [30u64, left.as_ptr() as u64, 0],
                [3, 2, 0],
                [30, right.as_ptr() as u64, 0],
                [8, 0, 0],
            ];
            let headers = [0x100cu64, 4, malformed.as_ptr() as u64];
            assert!(matches!(
                heading_pairs(headers.as_ptr().cast(), 1252, true),
                Err(E_INVALIDARG)
            ));
            assert!(
                matches!(convert_string(b"\xff\0".as_ptr(),65001,true),Err(hr)
                if hr == hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION))
            );
        }
    }

    #[test]
    fn window_values_are_shared_removed_and_revoked_on_destruction() {
        use crate::user32::{window, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = window::create_virtual_dialog_hwnd(
                "ShellWindowPropertyStoreTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let iid = IID_PROPERTY_STORE.to_bytes();
            let mut s = null_mut::<c_void>();
            assert_eq!(
                SHGetPropertyStoreForWindow(hwnd, Guid::default().to_bytes().as_ptr(), &mut s),
                E_NOINTERFACE
            );
            assert!(s.is_null());
            assert_eq!(
                SHGetPropertyStoreForWindow(hwnd, iid.as_ptr(), &mut s),
                S_OK
            );
            let key = file_keys()[0];
            let mut raw = [0u8; 25];
            let v = raw.as_mut_ptr().add(1);
            v.cast::<u16>().write_unaligned(3);
            v.add(8).cast::<u32>().write_unaligned(456);
            assert_eq!(com_call_slot(s, 6, key.as_ptr() as u64, v as u64, 0), S_OK);
            com_call_release(s);
            raw.fill(0);
            assert_eq!(
                SHGetPropertyStoreForWindow(hwnd, iid.as_ptr(), &mut s),
                S_OK
            );
            assert_eq!(com_call_slot(s, 5, key.as_ptr() as u64, v as u64, 0), S_OK);
            assert_eq!(v.add(8).cast::<u32>().read_unaligned(), 456);
            let mut count = 0u32;
            assert_eq!(com_call_slot(s, 3, (&raw mut count) as u64, 0, 0), S_OK);
            assert_eq!(count, 1);
            raw.fill(0);
            assert_eq!(com_call_slot(s, 6, key.as_ptr() as u64, v as u64, 0), S_OK);
            assert_eq!(com_call_slot(s, 3, (&raw mut count) as u64, 0, 0), S_OK);
            assert_eq!(count, 0);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(
                com_call_slot(s, 3, (&raw mut count) as u64, 0, 0),
                INVALID_WINDOW
            );
            com_call_release(s);
            assert_eq!(
                SHGetPropertyStoreForWindow(hwnd, iid.as_ptr(), &mut s),
                INVALID_WINDOW
            );
            assert!(s.is_null());
        }
    }

    #[test]
    fn temporary_properties_belong_to_the_item_and_fast_keys_avoid_file_io() {
        unsafe {
            let make = || {
                ShellItemObj::new_raw(vec![0, 0], r"C:\folder\report.txt".into()).cast::<c_void>()
            };
            let first = make();
            let other = make();
            let keys = file_keys();
            let key = keys[6].as_ptr();
            let mut value = [0u8; 24];
            let v = value.as_mut_ptr();
            v.cast::<u16>().write_unaligned(3);
            v.add(8).cast::<u32>().write_unaligned(81);
            assert_eq!(SHSetTemporaryPropertyForItem(first, key, v), S_OK);
            value.fill(0);
            assert_eq!(get_temporary_property_for_item(first, key, v), S_OK);
            assert_eq!(v.add(8).cast::<u32>().read_unaligned(), 81);
            assert_eq!(get_temporary_property_for_item(other, key, v), S_OK);
            assert_eq!(v.cast::<u16>().read_unaligned(), 0);
            let iid = IID_PROPERTY_STORE.to_bytes();
            let mut store = null_mut::<c_void>();
            let output = (&raw mut store) as u64;
            assert_eq!(
                com_call_slot(
                    first,
                    8,
                    (GPS_TEMPORARY | GPS_FASTPROPERTIESONLY) as u64,
                    iid.as_ptr() as u64,
                    output
                ),
                E_INVALIDARG
            );
            assert!(store.is_null());
            for flags in [
                GPS_EXTRINSICPROPERTIES,
                GPS_VOLATILEPROPERTIES,
                GPS_EXTRINSICPROPERTIESONLY | GPS_BESTEFFORT,
                GPS_VOLATILEPROPERTIESONLY | GPS_BESTEFFORT,
            ] {
                store = 1usize as *mut c_void;
                assert_eq!(
                    com_call_slot(
                        first,
                        8,
                        flags as u64,
                        iid.as_ptr() as u64,
                        (&raw mut store) as u64
                    ),
                    E_NOTIMPL
                );
                assert!(store.is_null());
            }
            let flags = GPS_EXTRINSICPROPERTIES | GPS_BESTEFFORT | GPS_FASTPROPERTIESONLY;
            assert_eq!(
                com_call_slot(first, 8, flags as u64, iid.as_ptr() as u64, output),
                S_OK
            );
            assert_eq!(com_call_slot(store, 5, key as u64, v as u64, 0), S_OK);
            assert_eq!(
                from_wide(v.add(8).cast::<LPCWSTR>().read_unaligned()),
                "report.txt"
            );
            PropVariantClear(v);
            com_call_release(store);
            let mut odd = [0u8; 41];
            odd[1..21].copy_from_slice(&keys[1]);
            odd[21..].copy_from_slice(&keys[6]);
            assert_eq!(
                com_call_slot_raw(
                    first,
                    10,
                    &[
                        odd.as_ptr().add(1) as u64,
                        2,
                        GPS_FASTPROPERTIESONLY as u64,
                        iid.as_ptr() as u64,
                        output
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut count = 0u32;
            assert_eq!(com_call_slot(store, 3, (&raw mut count) as u64, 0, 0), S_OK);
            assert_eq!(count, 1);
            assert_eq!(com_call_slot(store, 5, key as u64, v as u64, 0), S_OK);
            assert_eq!(v.cast::<u16>().read_unaligned(), 31);
            assert_eq!(
                from_wide(v.add(8).cast::<LPCWSTR>().read_unaligned()),
                "report.txt"
            );
            PropVariantClear(v);
            assert_eq!(
                com_call_slot(store, 6, key as u64, v as u64, 0),
                STG_E_ACCESSDENIED
            );
            com_call_release(store);
            com_call_release(first);
            com_call_release(other);
        }
    }

    mod handler_tests {
        use super::super::*;
        use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};
        use crate::misc::propsys::{
            PSGetItemPropertyHandler, PSGetItemPropertyHandlerWithCreateObject,
            PSLookupPropertyHandlerCLSID,
        };
        use crate::strings::to_wide_z;
        use std::ptr::null;
        use std::sync::atomic::{AtomicU32, Ordering};

        const CLASS: Guid = guid("30db0a78-1a7c-493b-a4f8-e34a36848a23");
        const INIT: Guid = guid("7f73be3f-fb79-493c-a6c7-7ee14e245841");
        const CREATE: Guid = guid("75121952-e0d0-43e5-9380-1d80483acf72");
        const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
        const PATH: &str = r"C:\folder\report.propsys-test-30db0a78";

        // The advapi32 guest registry is process-local. Only remove the leaf
        // this test creates. No native system registration is performed.
        struct Registration(Vec<u16>);
        impl Drop for Registration {
            fn drop(&mut self) {
                unsafe {
                    RegDeleteKeyW(HKLM, self.0.as_ptr());
                }
            }
        }

        struct Expected {
            item: usize,
            mode: AtomicU32,
        }
        type TestPtr = *mut ComObj<Arc<Expected>>;

        unsafe extern "win64" fn handler_qi(
            this: TestPtr,
            riid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if crate::com::read_guid(riid) == Some(IID_PROPERTY_STORE) {
                let mode = ComObj::inner(this).mode.load(Ordering::Relaxed);
                if mode != 0 && mode != 2 {
                    return E_FAIL;
                }
                return return_store(Store::new(Vec::new(), mode == 2), riid.cast(), out);
            }
            qi_helper(this, riid, out, &[INIT])
        }

        unsafe extern "win64" fn initialize(
            this: TestPtr,
            item: *mut c_void,
            mode: u32,
        ) -> HRESULT {
            let expected = ComObj::inner(this);
            if item as usize != expected.item {
                return E_INVALIDARG;
            }
            expected.mode.store(mode, Ordering::Relaxed);
            S_OK
        }

        unsafe extern "win64" fn creator_qi(
            this: TestPtr,
            riid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, out, &[CREATE])
        }

        unsafe extern "win64" fn create(
            this: TestPtr,
            clsid: *const Guid,
            outer: *mut c_void,
            riid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if crate::com::read_guid(clsid) != Some(CLASS) || !outer.is_null() {
                return E_INVALIDARG;
            }
            static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
            let vt = register_vtable_once(&TABLE, || {
                [
                    handler_qi as *const () as usize,
                    com_add_ref::<Arc<Expected>> as *const () as usize,
                    com_release::<Arc<Expected>> as *const () as usize,
                    initialize as *const () as usize,
                ]
            });
            let handler = ComObj::new(vt, Arc::clone(ComObj::inner(this)));
            let hr = handler_qi(handler, riid, out);
            com_release(handler);
            hr
        }

        #[test]
        fn registered_nonpersonal_list_uses_its_distinct_format_and_applies_view_flags() {
            unsafe {
                const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
                let sub = to_wide_z(r"SystemFileAssociations\.propsys-list-30db0a78");
                let mut key = null_mut();
                let mut disposition = 0;
                assert_eq!(
                    RegCreateKeyExW(
                        HKCR,
                        sub.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        2,
                        null_mut(),
                        &mut key,
                        &mut disposition
                    ),
                    0
                );
                assert_eq!(disposition, 1);
                struct Cleanup(Vec<u16>);
                impl Drop for Cleanup {
                    fn drop(&mut self) {
                        unsafe {
                            RegDeleteKeyW(HKCR, self.0.as_ptr());
                        }
                    }
                }
                let _cleanup = Cleanup(sub);
                let list = to_wide_z("prop:-System.Size;System.Title");
                assert_eq!(
                    RegSetValueExW(
                        key,
                        to_wide_z("NonPersonal").as_ptr(),
                        0,
                        1,
                        list.as_ptr().cast(),
                        (list.len() * 2) as u32
                    ),
                    0
                );
                assert_eq!(RegCloseKey(key), 0);
                let item =
                    ShellItemObj::new_raw(vec![0, 0], r"C:\test.propsys-list-30db0a78".into());
                let item = ComPtr::from_raw(item.cast()).unwrap();
                let mut key = [0xccu8; 21];
                let pk = key.as_mut_ptr().add(1);
                assert_eq!(
                    crate::misc::propsys::PSGetPropertyKeyFromName(
                        to_wide_z("System.PropList.NonPersonal").as_ptr(),
                        pk
                    ),
                    S_OK
                );
                let mut raw = null_mut::<c_void>();
                let iid = guid("1f9fc1d0-c39b-4b26-817f-011967d3440e");
                assert_eq!(
                    com_call_slot(
                        item.as_ptr(),
                        11,
                        pk as u64,
                        (&raw const iid) as u64,
                        (&raw mut raw) as u64
                    ),
                    S_OK
                );
                let result = ComPtr::from_raw(raw).unwrap();
                let desc = guid("6f79d558-3e96-4549-a1d1-7d75d2288814");
                assert_eq!(
                    com_call_slot(
                        result.as_ptr(),
                        4,
                        0,
                        (&raw const desc) as u64,
                        (&raw mut raw) as u64
                    ),
                    S_OK
                );
                let first = ComPtr::from_raw(raw).unwrap();
                let mut flags = 0u32;
                assert_eq!(
                    com_call_slot(first.as_ptr(), 9, (&raw mut flags) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(flags & 0x10, 0x10);
                pk.add(16).cast::<u32>().write_unaligned(2);
                assert_eq!(
                    com_call_slot(
                        item.as_ptr(),
                        11,
                        pk as u64,
                        (&raw const iid) as u64,
                        (&raw mut raw) as u64
                    ),
                    TYPE_E_ELEMENTNOTFOUND
                );
                assert!(raw.is_null());
            }
        }

        #[test]
        fn registered_handler_lookup_and_guest_creation_preserve_access_mode() {
            unsafe {
                assert!(crate::misc::ole32::CoInitialize(null_mut()) >= 0);
                let name = to_wide_z(PATH);
                let mut bytes = [0xa5u8; 17];
                let clsid = bytes.as_mut_ptr().add(1);
                assert!(PSLookupPropertyHandlerCLSID(name.as_ptr(), clsid) < 0);
                assert_eq!(bytes[0], 0xa5);
                assert_eq!(bytes[1..], [0; 16]);
                let sub = to_wide_z(
                    r"SOFTWARE\Microsoft\Windows\CurrentVersion\PropertySystem\PropertyHandlers\.propsys-test-30db0a78",
                );
                let mut key = null_mut();
                let mut disposition = 0;
                assert_eq!(
                    RegCreateKeyExW(
                        HKLM,
                        sub.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        2,
                        null_mut(),
                        &mut key,
                        &mut disposition
                    ),
                    0
                );
                assert_eq!(disposition, 1);
                let registration = Registration(sub);
                let class = to_wide_z("{30DB0A78-1A7C-493B-A4F8-E34A36848A23}");
                assert_eq!(
                    RegSetValueExW(
                        key,
                        null(),
                        0,
                        1,
                        class.as_ptr().cast(),
                        (class.len() * 2) as u32
                    ),
                    0
                );
                assert_eq!(RegCloseKey(key), 0);
                assert_eq!(PSLookupPropertyHandlerCLSID(name.as_ptr(), clsid), S_OK);
                assert_eq!(clsid.cast::<Guid>().read_unaligned(), CLASS);
                let item = ShellItemObj::new_raw(vec![0, 0], PATH.to_string()).cast::<c_void>();
                let expected = Arc::new(Expected {
                    item: item as usize,
                    mode: AtomicU32::new(u32::MAX),
                });
                static FACTORY: OnceLock<[usize; 4]> = OnceLock::new();
                let vt = register_vtable_once(&FACTORY, || {
                    [
                        creator_qi as *const () as usize,
                        com_add_ref::<Arc<Expected>> as *const () as usize,
                        com_release::<Arc<Expected>> as *const () as usize,
                        create as *const () as usize,
                    ]
                });
                let creator = ComObj::new(vt, expected.clone());
                let mut store = null_mut::<c_void>();
                let iid = IID_PROPERTY_STORE.to_bytes();
                for mode in [0u32, 2] {
                    expected.mode.store(u32::MAX, Ordering::Relaxed);
                    assert_eq!(
                        PSGetItemPropertyHandlerWithCreateObject(
                            item,
                            BOOL::from(mode != 0),
                            creator.cast(),
                            iid.as_ptr(),
                            &mut store,
                        ),
                        S_OK
                    );
                    assert_eq!(expected.mode.load(Ordering::Relaxed), mode);
                    assert_eq!(
                        com_call_slot(store, 7, 0, 0, 0),
                        if mode == 0 { STG_E_ACCESSDENIED } else { S_OK }
                    );
                    com_call_release(store);
                }
                expected.mode.store(u32::MAX, Ordering::Relaxed);
                assert_eq!(
                    com_call_slot_raw(
                        item,
                        9,
                        &[
                            GPS_DELAYCREATION as u64,
                            creator as u64,
                            iid.as_ptr() as u64,
                            (&raw mut store) as u64
                        ]
                    )
                    .unwrap() as HRESULT,
                    S_OK
                );
                assert_eq!(com_release(creator), 1);
                let mut value = [0u8; 24];
                let file = file_keys()[6];
                assert_eq!(
                    com_call_slot(store, 5, file.as_ptr() as u64, value.as_mut_ptr() as u64, 0),
                    S_OK
                );
                assert_eq!(value[0], 31);
                PropVariantClear(value.as_mut_ptr());
                // A filename is available without activating the handler.
                assert_eq!(expected.mode.load(Ordering::Relaxed), u32::MAX);
                let mut count = 0u32;
                assert_eq!(com_call_slot(store, 3, (&raw mut count) as u64, 0, 0), S_OK);
                assert_eq!(count, file_keys().len() as u32);
                assert_eq!(expected.mode.load(Ordering::Relaxed), 0);
                expected.mode.store(u32::MAX, Ordering::Relaxed);
                assert_eq!(com_call_slot(store, 3, (&raw mut count) as u64, 0, 0), S_OK);
                assert_eq!(expected.mode.load(Ordering::Relaxed), u32::MAX);
                assert_eq!(com_call_release(store), 0);
                drop(registration);
                assert!(PSGetItemPropertyHandler(item, FALSE, iid.as_ptr(), &mut store) < 0);
                assert!(store.is_null());
                com_call_release(item);
                crate::misc::ole32::CoUninitialize();
            }
        }
    }
}
