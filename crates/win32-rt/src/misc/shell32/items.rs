//! IShellItemArray and IEnumShellItems, adapted from Wine 12.0-rc2
//! dlls/shell32/shellitem.c (Copyright 2008 Vincent Povirk for CodeWeavers).
//! Interfaces and flags follow include/shobjidl.idl.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::SHCreateShellItem;
use crate::com::{
    com_add_ref, com_call_qi_bytes, com_call_release, com_call_slot, com_call_slot_raw,
    com_release, guid, qi_helper, register_vtable_once, write_null_out, ComObj, ComPtr, Guid,
    IID_IShellItem2,
};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

const IID_ARRAY: Guid = guid("b63ea76d-1f85-456f-a19c-48159efa858b");
const IID_ENUM: Guid = guid("70629033-e363-4a28-a567-0db78006e6d7");

// An immutable collection keeps both the array and any live enumerators valid
// independently. ComPtr releases a partially assembled array on any error.
type Items = Arc<Vec<ComPtr>>;
type Array = ComObj<Items>;

struct Cursor {
    items: Items,
    position: Mutex<usize>,
}
type Enumerator = ComObj<Cursor>;

unsafe extern "win64" fn enum_qi(
    this: *mut Enumerator,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ENUM])
}

unsafe extern "win64" fn enum_next(
    this: *mut Enumerator,
    requested: u32,
    output: *mut *mut c_void,
    fetched: *mut u32,
) -> HRESULT {
    if fetched.is_null() && requested != 1 {
        return E_INVALIDARG;
    }
    if output.is_null() && requested != 0 {
        return E_POINTER;
    }
    let cursor = ComObj::inner(this);
    let entries = {
        let mut pos = cursor.position.lock().unwrap_or_else(|e| e.into_inner());
        let start = *pos;
        *pos = cursor
            .items
            .len()
            .min(start.saturating_add(requested as usize));
        &cursor.items[start..*pos]
    };
    // AddRef may run guest code. Never hold the cursor lock over that call.
    for (i, item) in entries.iter().enumerate() {
        output.add(i).write_unaligned(item.clone().into_raw());
    }
    if !fetched.is_null() {
        fetched.write_unaligned(entries.len() as u32);
    }
    // Shell returns S_OK for a non-empty partial batch.
    if entries.is_empty() {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn enum_skip(this: *mut Enumerator, count: u32) -> HRESULT {
    let cursor = ComObj::inner(this);
    let mut pos = cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    // Wine's shell enumerator stops at the final entry when skipping.
    *pos = pos
        .saturating_add(count as usize)
        .min(cursor.items.len().saturating_sub(1));
    S_OK
}

unsafe extern "win64" fn enum_reset(this: *mut Enumerator) -> HRESULT {
    *ComObj::inner(this)
        .position
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_clone(this: *mut Enumerator, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let cursor = ComObj::inner(this);
    let pos = *cursor.position.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(new_enumerator(Arc::clone(&cursor.items), pos));
    S_OK
}

fn new_enumerator(items: Items, position: usize) -> *mut c_void {
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vtbl = register_vtable_once(&VTABLE, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<Cursor> as *const () as usize,
            com_release::<Cursor> as *const () as usize,
            enum_next as *const () as usize,
            enum_skip as *const () as usize,
            enum_reset as *const () as usize,
            enum_clone as *const () as usize,
        ]
    });
    ComObj::new(
        vtbl,
        Cursor {
            items,
            position: Mutex::new(position),
        },
    )
    .cast()
}

unsafe extern "win64" fn array_qi(
    this: *mut Array,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ARRAY])
}

unsafe extern "win64" fn array_bind(
    this: *mut Array,
    context: *mut c_void,
    handler: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if handler.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let items = ComObj::inner(this);
    if items.len() != 1 {
        log::warn!("IShellItemArray::BindToHandler for a multiple selection is unsupported");
        return E_NOTIMPL;
    }
    com_call_slot_raw(
        items[0].as_ptr(),
        3,
        &[context as u64, handler as u64, iid as u64, out as u64],
    )
    .map_or(E_NOINTERFACE, |hr| hr as HRESULT)
}

unsafe fn property_interface(
    this: *mut Array,
    slot: usize,
    argument: u64,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_POINTER;
    }
    let items = ComObj::inner(this);
    if items.len() != 1 {
        log::warn!("IShellItemArray aggregate property interfaces are unsupported");
        return E_NOTIMPL;
    }
    match items[0].query_interface(&IID_IShellItem2) {
        Ok(item) => com_call_slot(item.as_ptr(), slot, argument, iid as u64, out as u64),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn array_property_store(
    this: *mut Array,
    flags: u32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    property_interface(this, 8, flags as u64, iid, out)
}

unsafe extern "win64" fn array_property_list(
    this: *mut Array,
    key: *const u8,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    property_interface(this, 11, key as u64, iid, out)
}

unsafe extern "win64" fn array_attributes(
    this: *mut Array,
    flags: u32,
    mask: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    let mut result = 0;
    for (i, item) in ComObj::inner(this).iter().enumerate() {
        let mut attr = 0u32;
        let hr = com_call_slot(item.as_ptr(), 6, mask as u64, &mut attr as *mut _ as u64, 0);
        if hr < 0 {
            return hr;
        }
        result = match (i, flags & 3) {
            (0, _) => attr,
            (_, 1) => result & attr,
            (_, 2) => result | attr,
            _ => result,
        };
    }
    out.write_unaligned(result);
    if result == mask {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn array_count(this: *mut Array, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(ComObj::inner(this).len() as u32);
    S_OK
}

unsafe extern "win64" fn array_item(
    this: *mut Array,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(item) = ComObj::inner(this).get(index as usize) else {
        return E_FAIL;
    };
    out.write_unaligned(item.clone().into_raw());
    S_OK
}

unsafe extern "win64" fn array_enum(this: *mut Array, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(new_enumerator(Arc::clone(ComObj::inner(this)), 0));
    S_OK
}

fn new_array(items: Vec<ComPtr>) -> *mut c_void {
    static VTABLE: OnceLock<[usize; 10]> = OnceLock::new();
    let vtbl = register_vtable_once(&VTABLE, || {
        [
            array_qi as *const () as usize,
            com_add_ref::<Items> as *const () as usize,
            com_release::<Items> as *const () as usize,
            array_bind as *const () as usize,
            array_property_store as *const () as usize,
            array_property_list as *const () as usize,
            array_attributes as *const () as usize,
            array_count as *const () as usize,
            array_item as *const () as usize,
            array_enum as *const () as usize,
        ]
    });
    ComObj::new(vtbl, Arc::new(items)).cast()
}

// Consume the constructor's initial reference even when the requested
// interface is unsupported.
pub(super) unsafe fn return_interface(
    object: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    let hr = com_call_qi_bytes(object, iid, out);
    com_call_release(object);
    hr
}

pub unsafe extern "win64" fn SHCreateItemWithParent(
    parent: *const u8,
    folder: *mut c_void,
    child: *const u8,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_POINTER;
    }
    let mut item = null_mut();
    let hr = SHCreateShellItem(parent, folder, child, &mut item);
    if hr < 0 {
        return hr;
    }
    return_interface(item, iid, out)
}

unsafe fn from_lists(
    parent: *const u8,
    count: u32,
    lists: *const *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    let n = count as usize;
    if n > super::MAX_SELECTION_ITEMS {
        return E_OUTOFMEMORY;
    }
    let size = n * std::mem::size_of::<*const u8>();
    if lists.is_null()
        || crate::kernel32::memory::inaccessible(lists as usize, size, false).is_some()
    {
        return E_INVALIDARG;
    }
    let mut items = Vec::new();
    if items.try_reserve_exact(n).is_err() {
        return E_OUTOFMEMORY;
    }
    let mut budget = super::MAX_SELECTION_BYTES;
    let parent_len = super::pidl_byte_len(parent);
    if !parent.is_null() && parent_len == 0 {
        return E_INVALIDARG;
    }
    let parent_size = parent_len.saturating_sub(2);
    for i in 0..n {
        let child = lists.add(i).read_unaligned();
        let child_size = super::pidl_byte_len(child);
        if child_size == 0 {
            return E_INVALIDARG;
        }
        let Some(remaining) = budget.checked_sub(parent_size + child_size) else {
            return E_OUTOFMEMORY;
        };
        budget = remaining;
        let mut item = null_mut();
        let hr = SHCreateShellItem(parent, null_mut(), child, &mut item);
        if hr < 0 {
            return hr;
        }
        let Some(item) = ComPtr::from_raw(item) else {
            return E_FAIL;
        };
        items.push(item);
    }
    out.write_unaligned(new_array(items));
    S_OK
}

pub unsafe extern "win64" fn SHCreateShellItemArray(
    parent: *const u8,
    folder: *mut c_void,
    count: u32,
    children: *const *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if parent.is_null() && folder.is_null() {
        return E_POINTER;
    }
    if children.is_null() {
        return E_INVALIDARG;
    }
    if count == 0 {
        return E_FAIL;
    }
    if parent.is_null() {
        // Resolve a folder once, before charging its bytes for each child.
        let mut owned = null_mut();
        let hr = super::get_persisted_pidl(folder, &super::IID_PERSIST_FOLDER2, &mut owned);
        if hr < 0 || owned.is_null() {
            return E_NOINTERFACE;
        }
        let result = from_lists(owned, count, children, out);
        super::ILFree(owned);
        return result;
    }
    from_lists(parent, count, children, out)
}

pub unsafe extern "win64" fn SHCreateShellItemArrayFromIDLists(
    count: u32,
    lists: *const *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if count == 0 {
        return E_INVALIDARG;
    }
    from_lists(null(), count, lists, out)
}

pub unsafe extern "win64" fn SHCreateShellItemArrayFromShellItem(
    item: *mut c_void,
    iid: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_POINTER;
    }
    let Some(item) = ComPtr::retain(item) else {
        return E_INVALIDARG;
    };
    return_interface(new_array(vec![item]), iid, out)
}

#[cfg(test)]
mod tests {
    use super::super::{
        build_pidl_bytes_for_path, ILFindChild, ILFree, ILIsEqual, SHGetIDListFromObject,
    };
    use super::*;
    use crate::com::IID_IShellItem;

    #[test]
    fn packed_list_array_and_independent_enumerators_retain_items() {
        unsafe {
            let first = build_pidl_bytes_for_path(r"C:\Alpha", true, 0, 0x10).unwrap();
            let second = build_pidl_bytes_for_path(r"C:\Alpha\Beta", true, 0, 0x10).unwrap();
            let mut buf = [0u8; 17];
            let lists = buf.as_mut_ptr().add(1).cast::<*const u8>();
            lists.write_unaligned(first.as_ptr());
            lists.add(1).write_unaligned(second.as_ptr());
            let mut array = null_mut();
            assert_eq!(
                SHCreateShellItemArrayFromIDLists(2, lists, &mut array),
                S_OK
            );
            let mut n = 0u32;
            assert_eq!(com_call_slot(array, 7, &mut n as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(n, 2);
            let mut result: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(array, 8, 2, &mut result as *mut _ as u64, 0),
                E_FAIL
            );
            assert!(result.is_null());
            let mut en = null_mut();
            assert_eq!(
                com_call_slot(array, 9, &mut en as *mut _ as u64, 0, 0),
                S_OK
            );
            com_call_release(array);
            let mut clone = null_mut();
            assert_eq!(
                com_call_slot(en, 6, &mut clone as *mut _ as u64, 0, 0),
                S_OK
            );
            let mut selected = [null_mut(); 3];
            assert_eq!(
                com_call_slot(en, 3, 3, selected.as_mut_ptr() as u64, 0),
                E_INVALIDARG
            );
            assert_eq!(
                com_call_slot(
                    en,
                    3,
                    3,
                    selected.as_mut_ptr() as u64,
                    &mut n as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!(n, 2);
            assert_eq!(
                com_call_slot(en, 3, 1, &mut result as *mut _ as u64, 0),
                S_FALSE
            );
            assert_eq!(
                com_call_slot(clone, 3, 1, &mut result as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!(result, selected[0]);
            com_call_release(en);
            com_call_release(clone);
            com_call_release(result);
            let mut pidl = null_mut();
            assert_eq!(SHGetIDListFromObject(selected[1], &mut pidl), S_OK);
            assert_eq!(ILIsEqual(pidl, second.as_ptr()), TRUE);
            ILFree(pidl);
            com_call_release(selected[0]);
            com_call_release(selected[1]);
        }
    }

    #[test]
    fn item_constructor_uses_parent_and_array_owns_exactly_one_reference() {
        unsafe {
            let first = build_pidl_bytes_for_path(r"C:\Alpha", true, 0, 0x10).unwrap();
            let second = build_pidl_bytes_for_path(r"C:\Alpha\Beta", true, 0, 0x10).unwrap();
            let child = ILFindChild(first.as_ptr(), second.as_ptr());
            let mut item = null_mut();
            assert_eq!(
                SHCreateItemWithParent(
                    first.as_ptr(),
                    null_mut(),
                    child,
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut item
                ),
                S_OK
            );
            let mut array = null_mut();
            assert_eq!(
                SHCreateShellItemArrayFromShellItem(
                    item,
                    IID_ARRAY.to_bytes().as_ptr(),
                    &mut array
                ),
                S_OK
            );
            assert_eq!(com_call_release(item), 1);
            assert_eq!(com_call_release(array), 0);
            assert_eq!(
                SHCreateShellItemArrayFromIDLists(0, null(), &mut array),
                E_INVALIDARG
            );
            assert!(array.is_null());
            assert_eq!(
                SHCreateShellItemArray(null(), null_mut(), 1, &child.cast_const(), &mut array),
                E_POINTER
            );
        }
    }
}
