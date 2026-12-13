// IPropertyChange and IPropertyChangeArray, per the Windows propsys.h
// contracts and Wine 12.0-rc2 include/propsys.idl. PKA_DELETE and PKA_APPEND
// operate on multi-value properties, not on arbitrary scalar properties.
// Copyright 2009 Maarten Lankhorst (interface declarations).
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::serialization::{Packet, VT_CF};
use super::*;
use crate::com::{com_call_slot, ComPtr};
use crate::misc::combase::{current_apartment_id, ApartmentId};
use std::borrow::Cow;

const IID_KEY: Guid = guid("fc0ca0a7-c316-4fd2-9031-3e628e6d4f23");
const IID_CHANGE: Guid = guid("f917bc8a-1bba-4478-a245-1bde03eb9431");
const IID_ARRAY: Guid = guid("380f5cad-1b5e-42f2-805d-637fd392d31e");
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010eu32 as i32;
const ERROR_RETRY_HR: HRESULT = 0x8007_04d5u32 as i32;
const VT_BSTR_BLOB: u16 = 0x0fff;
const PKA_SET: i32 = 0;
const PKA_APPEND: i32 = 1;
const PKA_DELETE: i32 = 2;

struct Change {
    key: Mutex<PropertyKey>,
    operation: i32,
    value: OwnedPropVariant,
}

type ChangePtr = *mut ComObj<Change>;

unsafe extern "win64" fn change_qi(
    this: ChangePtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, out, &[IID_CHANGE, IID_KEY])
}

unsafe extern "win64" fn set_key(this: ChangePtr, key: *const u8) -> HRESULT {
    let Some(key) = read_pkey(key) else {
        return E_POINTER;
    };
    *ComObj::inner(this)
        .key
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = key;
    S_OK
}

unsafe extern "win64" fn get_key(this: ChangePtr, key: *mut u8) -> HRESULT {
    if key.is_null() {
        return E_POINTER;
    }
    let pk = *ComObj::inner(this)
        .key
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    write_pkey(key, pk);
    S_OK
}

// Read only supported packed vector representations. Keep string pointers
// borrowed until PropVariantCopy duplicates the assembled vector.
unsafe fn elements<'a>(pv: *const u8, base: u16, width: usize) -> Result<&'a [u8], HRESULT> {
    let vt = pv_vt(pv);
    let (count, p) = if vt == VT_EMPTY {
        return Ok(&[]);
    } else if vt == base | VT_VECTOR {
        (
            pv.add(8).cast::<u32>().read_unaligned(),
            pv.add(16).cast::<*const u8>().read_unaligned(),
        )
    } else if base == VT_VARIANT {
        if vt == VT_VARIANT || vt & (VT_BYREF | VT_VECTOR | VT_RESERVED) != 0 {
            return Err(DISP_E_TYPEMISMATCH);
        }
        (1, pv)
    } else if vt == base {
        (
            1,
            if matches!(base, VT_CLSID | VT_CF) {
                pv.add(8).cast::<*const u8>().read_unaligned()
            } else {
                pv.add(8)
            },
        )
    } else {
        return Err(DISP_E_TYPEMISMATCH);
    };
    if count == 0 {
        return Ok(&[]);
    }
    if p.is_null() {
        return Err(E_INVALIDARG);
    }
    let n = count
        .checked_mul(width as u32)
        .ok_or(HRESULT_ARITHMETIC_OVERFLOW)?;
    Ok(std::slice::from_raw_parts(p, n as usize))
}

// Comparing raw pointers would make an edited property unequal to a
// deep copy of itself. For a heterogeneous element compare the canonical
// typed packet, including its VARTYPE. A clip includes both format and data.
unsafe fn comparable(t: u16, entry: &[u8]) -> Result<Cow<'_, [u8]>, HRESULT> {
    if matches!(t, VT_VARIANT | VT_CF) {
        let mut packet = Packet::default();
        if t == VT_VARIANT {
            packet.property(entry.as_ptr())?;
        } else {
            packet.clipboard(entry.as_ptr())?;
        }
        return Ok(Cow::Owned(packet.0));
    }
    if t == VT_BSTR_BLOB {
        let n = entry.as_ptr().cast::<u32>().read_unaligned() as usize;
        if n == 0 {
            return Ok(Cow::Borrowed(&[]));
        }
        let p = entry.as_ptr().add(8).cast::<*const u8>().read_unaligned();
        if p.is_null() {
            return Err(E_INVALIDARG);
        }
        return Ok(Cow::Borrowed(std::slice::from_raw_parts(p, n)));
    }
    if !matches!(t, VT_LPWSTR | VT_LPSTR | VT_BSTR) {
        return Ok(Cow::Borrowed(entry));
    }
    let p = entry.as_ptr().cast::<*const u8>().read_unaligned();
    if p.is_null() {
        return Ok(Cow::Borrowed(&[]));
    }
    let bytes = match t {
        VT_BSTR => crate::misc::oleaut32::SysStringByteLen(p.cast()) as usize,
        VT_LPWSTR => strings::wcslen(p.cast()) * 2,
        _ => strings::strlen(p),
    };
    Ok(Cow::Borrowed(std::slice::from_raw_parts(p, bytes)))
}

unsafe fn apply_multi(change: &Change, input: *const u8, out: *mut u8) -> Result<(), HRESULT> {
    let pk = *change.key.lock().unwrap_or_else(|e| e.into_inner());
    let op = change.value.raw.as_ptr();
    let lhs = pv_vt(input);
    let rhs = pv_vt(op);
    let base = if let Some(desc) = find_system_prop_by_key(pk) {
        if desc.vt & VT_VECTOR == 0 {
            return Err(DISP_E_TYPEMISMATCH);
        }
        desc.vt & VT_TYPEMASK
    } else if lhs & VT_VECTOR != 0 || lhs == VT_EMPTY && rhs & VT_VECTOR != 0 {
        (if lhs == VT_EMPTY { rhs } else { lhs }) & VT_TYPEMASK
    } else {
        return Err(DISP_E_TYPEMISMATCH);
    };
    let width = match base {
        VT_UI1 | VT_I1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_R4 | 10 => 4,
        VT_I8 | VT_UI8 | VT_R8 | VT_FILETIME | VT_DATE | 6 | VT_LPSTR | VT_LPWSTR | VT_BSTR => 8,
        VT_CLSID | VT_CF | VT_BSTR_BLOB => 16,
        VT_VARIANT => 24,
        _ => return Err(DISP_E_BADVARTYPE),
    };
    let old = elements(input, base, width)?;
    let delta = elements(op, base, width)?;
    let mut combined = Vec::new();
    let bytes = old.len()
        + if change.operation == PKA_APPEND {
            delta.len()
        } else {
            0
        };
    if bytes > u32::MAX as usize {
        return Err(HRESULT_ARITHMETIC_OVERFLOW);
    }
    combined
        .try_reserve_exact(bytes)
        .map_err(|_| E_OUTOFMEMORY)?;
    if change.operation == PKA_APPEND {
        combined.extend_from_slice(old);
        combined.extend_from_slice(delta);
    } else {
        let mut remove = std::collections::HashSet::new();
        remove
            .try_reserve(delta.len() / width)
            .map_err(|_| E_OUTOFMEMORY)?;
        for entry in delta.chunks_exact(width) {
            remove.insert(comparable(base, entry)?);
        }
        for entry in old.chunks_exact(width) {
            if !remove.contains(&comparable(base, entry)?) {
                combined.extend_from_slice(entry);
            }
        }
    }
    if combined.is_empty() {
        return Ok(());
    }
    let mut borrowed = [0u8; 24];
    let pv = borrowed.as_mut_ptr();
    pv_set_vt(pv, base | VT_VECTOR);
    pv.add(8)
        .cast::<u32>()
        .write_unaligned((combined.len() / width) as u32);
    pv.add(16)
        .cast::<*const u8>()
        .write_unaligned(combined.as_ptr());
    let hr = PropVariantCopy(out, pv);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe extern "win64" fn apply(this: ChangePtr, input: *const u8, out: *mut u8) -> HRESULT {
    if input.is_null() || out.is_null() {
        return E_POINTER;
    }
    if std::ptr::eq(input, out) {
        return E_INVALIDARG;
    }
    pv_init(out);
    let change = ComObj::inner(this);
    if change.operation == PKA_SET {
        return PropVariantCopy(out, change.value.raw.as_ptr());
    }
    apply_multi(change, input, out).map_or_else(|hr| hr, |_| S_OK)
}

unsafe fn make_change(flags: i32, key: *const u8, value: *const u8) -> Result<ChangePtr, HRESULT> {
    if !matches!(flags, PKA_SET | PKA_APPEND | PKA_DELETE) {
        return Err(E_INVALIDARG);
    }
    let Some(pk) = read_pkey(key) else {
        return Err(E_POINTER);
    };
    if value.is_null() {
        return Err(E_POINTER);
    }
    if pv_vt(value) & VT_BYREF != 0 {
        return Err(E_INVALIDARG);
    }
    let mut raw = [0u8; 24];
    let hr = PropVariantCopy(raw.as_mut_ptr(), value);
    if hr < 0 {
        return Err(hr);
    }
    static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
    let vt = register_vtable_once(&TABLE, || {
        [
            change_qi as *const () as usize,
            com_add_ref::<Change> as *const () as usize,
            com_release::<Change> as *const () as usize,
            set_key as *const () as usize,
            get_key as *const () as usize,
            apply as *const () as usize,
        ]
    });
    Ok(ComObj::new(
        vt,
        Change {
            key: Mutex::new(pk),
            operation: flags,
            value: OwnedPropVariant { raw },
        },
    ))
}

pub unsafe extern "win64" fn PSCreateSimplePropertyChange(
    flags: i32,
    key: *const u8,
    value: *const u8,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let obj = match make_change(flags, key, value) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    let hr = change_qi(obj, riid.cast(), out);
    com_release(obj);
    hr
}

struct ChangeArray {
    apartment: ApartmentId,
    changes: Mutex<Vec<Arc<ComPtr>>>,
}
type ArrayPtr = *mut ComObj<ChangeArray>;

unsafe extern "win64" fn array_qi(
    this: ArrayPtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, out, &[IID_ARRAY])
}

impl ChangeArray {
    fn check(&self) -> Result<(), HRESULT> {
        let current = current_apartment_id().ok_or(CO_E_NOTINITIALIZED)?;
        if self.apartment == current {
            Ok(())
        } else {
            Err(RPC_E_WRONG_THREAD)
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Arc<ComPtr>>> {
        self.changes.lock().unwrap_or_else(|e| e.into_inner())
    }
}

unsafe extern "win64" fn count(this: ArrayPtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let array = ComObj::inner(this);
    if let Err(hr) = array.check() {
        return hr;
    }
    out.write_unaligned(array.lock().len() as u32);
    S_OK
}

unsafe extern "win64" fn get_at(
    this: ArrayPtr,
    index: u32,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if out.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let array = ComObj::inner(this);
    if let Err(hr) = array.check() {
        return hr;
    }
    let item = array.lock().get(index as usize).cloned();
    match item {
        Some(item) => com_call_qi(item.as_ptr(), riid, out),
        None => E_INVALIDARG,
    }
}

unsafe fn change_key(change: *mut c_void) -> Result<PropertyKey, HRESULT> {
    let mut pk = PropertyKey::default();
    let hr = com_call_slot(change, 4, (&raw mut pk) as u64, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(pk)
    }
}

unsafe fn insert(this: ArrayPtr, index: Option<usize>, item: *mut c_void) -> HRESULT {
    let array = ComObj::inner(this);
    if let Err(hr) = array.check() {
        return hr;
    }
    let Some(retained) = ComPtr::retain(item) else {
        return E_POINTER;
    };
    let mut entries = array.lock();
    let position = index.unwrap_or(entries.len());
    if position > entries.len() {
        return E_INVALIDARG;
    }
    if entries.len() >= u32::MAX as usize || entries.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    entries.insert(position, Arc::new(retained));
    S_OK
}

unsafe extern "win64" fn insert_at(this: ArrayPtr, index: u32, item: *mut c_void) -> HRESULT {
    insert(this, Some(index as usize), item)
}

unsafe extern "win64" fn append(this: ArrayPtr, item: *mut c_void) -> HRESULT {
    insert(this, None, item)
}

unsafe extern "win64" fn replace(this: ArrayPtr, item: *mut c_void) -> HRESULT {
    let array = ComObj::inner(this);
    if let Err(hr) = array.check() {
        return hr;
    }
    let Some(retained) = ComPtr::retain(item) else {
        return E_POINTER;
    };
    let target = match change_key(item) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    // GetPropertyKey can run guest code that edits the same array. Query
    // without a lock and verify identity before changing the first match.
    let snapshot = array.lock().clone();
    let mut index = None;
    for (i, entry) in snapshot.iter().enumerate() {
        match change_key(entry.as_ptr()) {
            Ok(k) if k == target => {
                index = Some(i);
                break;
            }
            Ok(_) => {}
            Err(hr) => return hr,
        }
    }
    let mut entries = array.lock();
    if snapshot.len() != entries.len()
        || !snapshot
            .iter()
            .zip(entries.iter())
            .all(|(a, b)| Arc::ptr_eq(a, b))
    {
        return ERROR_RETRY_HR;
    }
    if let Some(i) = index {
        // The snapshot keeps the previous entry alive through unlock.
        entries[i] = Arc::new(retained);
    } else {
        if entries.len() >= u32::MAX as usize || entries.try_reserve(1).is_err() {
            return E_OUTOFMEMORY;
        }
        entries.push(Arc::new(retained));
    }
    S_OK
}

unsafe extern "win64" fn remove(this: ArrayPtr, index: u32) -> HRESULT {
    let array = ComObj::inner(this);
    if let Err(hr) = array.check() {
        return hr;
    }
    let old = {
        let mut entries = array.lock();
        if index as usize >= entries.len() {
            return E_INVALIDARG;
        }
        entries.remove(index as usize)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn contains(this: ArrayPtr, key: *const u8) -> HRESULT {
    let array = ComObj::inner(this);
    if let Err(hr) = array.check() {
        return hr;
    }
    let Some(pk) = read_pkey(key) else {
        return E_POINTER;
    };
    let snapshot = array.lock().clone();
    for change in snapshot {
        match change_key(change.as_ptr()) {
            Ok(k) if k == pk => return S_OK,
            Ok(_) => {}
            Err(hr) => return hr,
        }
    }
    S_FALSE
}

pub unsafe extern "win64" fn PSCreatePropertyChangeArray(
    keys: *const u8,
    flags: *const i32,
    values: *const u8,
    n: u32,
    riid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if n != 0 && (keys.is_null() || flags.is_null() || values.is_null()) {
        return E_INVALIDARG;
    }
    if n.checked_mul(24).is_none() {
        return HRESULT_ARITHMETIC_OVERFLOW;
    }
    let Some(apartment) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let mut entries = Vec::new();
    if entries.try_reserve(n as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..n as usize {
        let change = match make_change(
            flags.add(i).read_unaligned(),
            keys.add(20 * i),
            values.add(24 * i),
        ) {
            Ok(change) => change,
            Err(hr) => return hr,
        };
        let Some(retained) = ComPtr::from_raw(change.cast()) else {
            return E_OUTOFMEMORY;
        };
        entries.push(Arc::new(retained));
    }
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    let vt = register_vtable_once(&TABLE, || {
        [
            array_qi as *const () as usize,
            com_add_ref::<ChangeArray> as *const () as usize,
            com_release::<ChangeArray> as *const () as usize,
            count as *const () as usize,
            get_at as *const () as usize,
            insert_at as *const () as usize,
            append as *const () as usize,
            replace as *const () as usize,
            remove as *const () as usize,
            contains as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        vt,
        ChangeArray {
            apartment,
            changes: Mutex::new(entries),
        },
    );
    let hr = array_qi(obj, riid.cast(), out);
    com_release(obj);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use std::ptr::{null, null_mut};

    #[test]
    fn simple_change_retains_operands_and_applies_multivalue_edits() {
        unsafe {
            assert!(crate::misc::ole32::CoInitialize(null_mut()) >= 0);
            let mut odd_key = [0u8; 21];
            let key = odd_key.as_mut_ptr().add(1);
            write_pkey(
                key,
                PropertyKey {
                    fmtid: FMTID_SUMMARY_INFO,
                    pid: 5,
                },
            );
            let iid = IID_CHANGE.to_bytes();
            let mut raw = [0u8; 73];
            let operand = raw.as_mut_ptr().add(1);
            let input = operand.add(24);
            let output = operand.add(48);
            assert_eq!(
                InitPropVariantFromString(strings::to_wide_z("two").as_ptr(), operand),
                S_OK
            );
            assert_eq!(
                InitPropVariantFromStringAsVector(
                    strings::to_wide_z("one; two; three").as_ptr(),
                    input
                ),
                S_OK
            );
            let mut add = null_mut::<c_void>();
            let mut del = null_mut::<c_void>();
            assert_eq!(
                PSCreateSimplePropertyChange(PKA_APPEND, key, operand, iid.as_ptr(), &mut add),
                S_OK
            );
            assert_eq!(
                PSCreateSimplePropertyChange(PKA_DELETE, key, operand, iid.as_ptr(), &mut del),
                S_OK
            );
            assert_eq!(PropVariantClear(operand), S_OK);
            assert_eq!(com_call_slot(add, 5, input as u64, output as u64, 0), S_OK);
            assert_eq!(PropVariantGetElementCount(output), 4);
            let mut tail = null_mut();
            assert_eq!(PropVariantGetStringElem(output, 3, &mut tail), S_OK);
            assert_eq!(strings::from_wide(tail), "two");
            CoTaskMemFree(tail.cast());
            PropVariantClear(output);
            assert_eq!(com_call_slot(del, 5, input as u64, output as u64, 0), S_OK);
            assert_eq!(PropVariantGetElementCount(input), 3);
            PropVariantClear(input);
            assert_eq!(PropVariantGetElementCount(output), 2);
            assert_eq!(PropVariantGetStringElem(output, 1, &mut tail), S_OK);
            assert_eq!(strings::from_wide(tail), "three");
            CoTaskMemFree(tail.cast());
            PropVariantClear(output);
            write_pkey(
                key,
                PropertyKey {
                    fmtid: FMTID_SUMMARY_INFO,
                    pid: 2,
                },
            );
            assert_eq!(com_call_slot(add, 3, key as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(add, 5, input as u64, output as u64, 0),
                DISP_E_TYPEMISMATCH
            );
            assert_eq!(pv_vt(output), VT_EMPTY);
            com_call_release(add);
            com_call_release(del);
            assert_eq!(
                PSCreateSimplePropertyChange(-1, key, operand, iid.as_ptr(), &mut add),
                E_INVALIDARG
            );
            assert!(add.is_null());
            crate::misc::ole32::CoUninitialize();
        }
    }

    #[test]
    fn heterogeneous_and_clipboard_edits_compare_the_contents_and_keep_typed_values() {
        unsafe {
            let key = PropertyKey {
                fmtid: Guid::default(),
                pid: 27,
            };
            let pk = (&raw const key).cast::<u8>();
            let iid = IID_CHANGE.to_bytes();
            let wide = strings::to_wide_z("55");
            let number = [VT_UI4 as u64, 55, 0];
            let string = [VT_LPWSTR as u64, wide.as_ptr() as u64, 0];
            let mixed = [number, string];
            let mut input = [(VT_VECTOR | VT_VARIANT) as u64, 2, mixed.as_ptr() as u64];
            let mut out = OwnedPropVariant { raw: [0; 24] };
            let value = out.raw.as_mut_ptr();
            let mut raw = null_mut::<c_void>();
            assert_eq!(
                PSCreateSimplePropertyChange(
                    PKA_DELETE,
                    pk,
                    string.as_ptr().cast(),
                    iid.as_ptr(),
                    &mut raw
                ),
                S_OK
            );
            let del = ComPtr::from_raw(raw).unwrap();
            assert_eq!(
                com_call_slot(del.as_ptr(), 5, input.as_ptr() as u64, value as u64, 0),
                S_OK
            );
            assert_eq!(PropVariantGetElementCount(value), 1);
            let inner = value.add(16).cast::<*const u8>().read_unaligned();
            assert_eq!(pv_vt(inner), VT_UI4);
            assert_eq!(inner.add(8).cast::<u32>().read_unaligned(), 55);
            assert_eq!(PropVariantClear(value), S_OK);
            let data = [1u8, 2, 3];
            let clips = [
                [7u64 | (20 << 32), data.as_ptr() as u64],
                [7u64 | (21 << 32), data.as_ptr() as u64],
            ];
            input = [(VT_VECTOR | VT_CF) as u64, 2, clips.as_ptr() as u64];
            let clip = [VT_CF as u64, clips.as_ptr() as u64, 0];
            assert_eq!(
                PSCreateSimplePropertyChange(
                    PKA_DELETE,
                    pk,
                    clip.as_ptr().cast(),
                    iid.as_ptr(),
                    &mut raw
                ),
                S_OK
            );
            let del = ComPtr::from_raw(raw).unwrap();
            assert_eq!(
                com_call_slot(del.as_ptr(), 5, input.as_ptr() as u64, value as u64, 0),
                S_OK
            );
            assert_eq!(PropVariantGetElementCount(value), 1);
            let inner = value.add(16).cast::<*const u8>().read_unaligned();
            assert_eq!(inner.add(4).cast::<u32>().read_unaligned(), 21);
            assert_ne!(
                inner.add(8).cast::<*const u8>().read_unaligned(),
                data.as_ptr()
            );
            assert_eq!(PropVariantClear(value), S_OK);
            let blobs = [[3u64, data.as_ptr() as u64], [2u64, data.as_ptr() as u64]];
            input = [(VT_VECTOR | VT_BSTR_BLOB) as u64, 2, blobs.as_ptr() as u64];
            let blob = [VT_BSTR_BLOB as u64, 3, data.as_ptr() as u64];
            assert_eq!(
                PSCreateSimplePropertyChange(
                    PKA_DELETE,
                    pk,
                    blob.as_ptr().cast(),
                    iid.as_ptr(),
                    &mut raw
                ),
                S_OK
            );
            let del = ComPtr::from_raw(raw).unwrap();
            assert_eq!(
                com_call_slot(del.as_ptr(), 5, input.as_ptr() as u64, value as u64, 0),
                S_OK
            );
            assert_eq!(PropVariantGetElementCount(value), 1);
            let inner = value.add(16).cast::<*const u8>().read_unaligned();
            assert_eq!(inner.cast::<u32>().read_unaligned(), 2);
            let retained = inner.add(8).cast::<*const u8>().read_unaligned();
            assert_ne!(retained, data.as_ptr());
            assert_eq!(std::slice::from_raw_parts(retained, 2), &data[..2]);
            assert_eq!(PropVariantClear(value), S_OK);
            // A vector of storage objects has no PROPVARIANT representation.
            input = [(VT_VECTOR | 67) as u64, 0, 0];
            assert_eq!(
                com_call_slot(del.as_ptr(), 5, input.as_ptr() as u64, value as u64, 0),
                DISP_E_BADVARTYPE
            );
            assert_eq!(pv_vt(value), VT_EMPTY);
        }
    }

    #[test]
    fn array_inserts_and_replaces_first_match_and_releases_on_removal() {
        unsafe {
            assert!(crate::misc::ole32::CoInitialize(null_mut()) >= 0);
            let mut keys = [0u8; 41];
            let mut flags = [0u8; 9];
            let mut values = [0u8; 49];
            let key = keys.as_mut_ptr().add(1);
            let op = flags.as_mut_ptr().add(1).cast::<i32>();
            let value = values.as_mut_ptr().add(1);
            for i in 0..2 {
                write_pkey(
                    key.add(i * 20),
                    PropertyKey {
                        fmtid: FMTID_STORAGE,
                        pid: 12,
                    },
                );
                op.add(i).write_unaligned(PKA_SET);
                assert_eq!(
                    InitPropVariantFromUInt32(10 + i as u32, value.add(i * 24)),
                    S_OK
                );
            }
            let mut array = null_mut::<c_void>();
            let list_iid = IID_ARRAY.to_bytes();
            let iid = IID_CHANGE.to_bytes();
            assert_eq!(
                PSCreatePropertyChangeArray(key, null(), value, 2, list_iid.as_ptr(), &mut array),
                E_INVALIDARG
            );
            assert!(array.is_null());
            assert_eq!(
                PSCreatePropertyChangeArray(key, op, value, 2, list_iid.as_ptr(), &mut array),
                S_OK
            );
            let mut replacement = null_mut::<c_void>();
            assert_eq!(InitPropVariantFromUInt32(42, value), S_OK);
            assert_eq!(
                PSCreateSimplePropertyChange(PKA_SET, key, value, iid.as_ptr(), &mut replacement),
                S_OK
            );
            assert_eq!(com_call_slot(array, 7, replacement as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(array, 9, key as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(array, 5, 3, replacement as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(com_call_slot(array, 5, 2, replacement as u64, 0), S_OK);
            assert_eq!(com_call_slot(array, 6, replacement as u64, 0, 0), S_OK);
            assert_eq!(com_call_release(replacement), 3);
            let mut n = 0u32;
            assert_eq!(com_call_slot(array, 3, (&raw mut n) as u64, 0, 0), S_OK);
            assert_eq!(n, 4);
            for want in [42u32, 11, 42, 42] {
                let mut object = null_mut::<c_void>();
                assert_eq!(
                    com_call_slot(array, 4, 0, iid.as_ptr() as u64, (&raw mut object) as u64),
                    S_OK
                );
                assert_eq!(com_call_slot(array, 8, 0, 0, 0), S_OK);
                assert_eq!(
                    com_call_slot(object, 5, value as u64, value.add(24) as u64, 0),
                    S_OK
                );
                assert_eq!(value.add(32).cast::<u32>().read_unaligned(), want);
                com_call_release(object);
            }
            assert_eq!(com_call_slot(array, 9, key as u64, 0, 0), S_FALSE);
            assert_eq!(com_call_slot(array, 8, 0, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_release(array), 0);
            crate::misc::ole32::CoUninitialize();
        }
    }
}
