//! ABI from Wine 12.0-rc2 include/{mapidefs,mapiutil}.h and
//! dlls/{mapi32,mapistub}/*.spec. Copyright 1998 Justin Bradford,
//! 2004 Jon Griffiths, 2009 Owen Rudge for CodeWeavers.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//! Behavior follows Microsoft Learn's HrAddColumns and HrAddColumnsEx.
//! All provider calls run outside of locks and borrow no guest slices.

use super::validation::{readable, tag_type, writable};
use super::*;
use crate::misc::combase::interface::{method, validate_function};
use std::collections::HashSet;

const INVALID: HRESULT = MAPI_E_INVALID_PARAMETER;
const OOM: HRESULT = MAPI_E_NOT_ENOUGH_MEMORY;

fn check_callback(callback: LPVOID, builtin: *const ()) -> Result<(), HRESULT> {
    if callback as *const () != builtin && validate_function(callback as usize).is_err() {
        return Err(INVALID);
    }
    Ok(())
}

// QueryColumns and AllocateBuffer return independent caller-owned arrays.
// Keep both alive until the provider has finished SetColumns.
struct Columns {
    data: *mut ULONG,
    free: LPVOID,
}

impl Drop for Columns {
    fn drop(&mut self) {
        if !self.data.is_null() {
            if check_callback(self.free, MAPIFreeBuffer as *const ()).is_err() {
                log::warn!("MAPI HrAddColumns: release callback became unavailable");
                return;
            }
            unsafe { call_free_buffer(self.free, self.data.cast()) };
        }
    }
}

fn array_size(n: usize) -> Result<ULONG, HRESULT> {
    u32::try_from(n)
        .ok()
        .and_then(|n| n.checked_add(1))
        .and_then(|n| n.checked_mul(4))
        .ok_or(INVALID)
}

unsafe fn count(array: *const ULONG, limit: usize) -> Result<usize, HRESULT> {
    if !readable(array as usize, 4) {
        return Err(INVALID);
    }
    let n = array.read_unaligned() as usize;
    if n > limit || !readable(array as usize, array_size(n)? as usize) {
        return Err(INVALID);
    }
    Ok(n)
}

unsafe fn append(
    tags: &mut Vec<ULONG>,
    array: *const ULONG,
    n: usize,
    exclude: &HashSet<ULONG>,
) -> Result<(), HRESULT> {
    tags.try_reserve(n).map_err(|_| OOM)?;
    for i in 0..n {
        let tag = array.add(i + 1).read_unaligned();
        if matches!(tag_type(tag), None | Some(PT_ERROR)) {
            return Err(INVALID);
        }
        // Keep repeated tags in the same array, including PR_NULL placeholders.
        if !exclude.contains(&tag) {
            tags.push(tag);
        }
    }
    Ok(())
}

unsafe fn add(
    table: LPVOID,
    requested: *const SPropTagArray,
    alloc: LPVOID,
    free: LPVOID,
    filter: LPVOID,
) -> Result<HRESULT, HRESULT> {
    check_callback(alloc, MAPIAllocateBuffer as *const ())?;
    check_callback(free, MAPIFreeBuffer as *const ())?;
    if !filter.is_null() {
        validate_function(filter as usize).map_err(|_| INVALID)?;
    }

    let requested = requested.cast::<ULONG>();
    let n = count(requested, usize::MAX)?;
    let mut tags = Vec::new();
    let mut moved = HashSet::new();
    append(&mut tags, requested, n, &moved)?;
    moved.try_reserve(n).map_err(|_| OOM)?;
    moved.extend(tags.iter().copied());

    // IMAPITable::QueryColumns(0) returns the current view.
    let query = method(table, 8)?;
    let mut data: *mut ULONG = ptr::null_mut();
    let result = crate::call_guest8(
        query,
        table as u64,
        0,
        ptr::addr_of_mut!(data) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if result < 0 {
        return Err(result);
    }
    let previous = Columns { data, free };
    let capacity = count(previous.data, usize::MAX)?;
    let original = if filter.is_null() {
        capacity
    } else {
        // The callback may replace or remove tags in the existing buffer.
        // Its contract does not permit increasing the count.
        if !writable(previous.data as usize, array_size(capacity)? as usize) {
            return Err(INVALID);
        }
        let filter = validate_function(filter as usize).map_err(|_| INVALID)?;
        crate::call_guest8(filter, previous.data as u64, 0, 0, 0, 0, 0, 0, 0);
        count(previous.data, capacity)?
    };
    append(&mut tags, previous.data, original, &moved)?;
    if tags.is_empty() {
        return Err(INVALID);
    }

    let bytes = array_size(tags.len())?;
    let mut result_data = ptr::null_mut();
    check_callback(alloc, MAPIAllocateBuffer as *const ())?;
    let result = call_allocate_buffer(alloc, bytes, &mut result_data);
    if result < 0 {
        return Err(result);
    }
    if result_data.is_null() {
        return Err(OOM);
    }
    if result_data == previous.data.cast() {
        return Err(INVALID);
    }
    let result = Columns {
        data: result_data.cast(),
        free,
    };
    if !writable(result_data as usize, bytes as usize) {
        return Err(INVALID);
    }
    result.data.write_unaligned(tags.len() as ULONG);
    ptr::copy_nonoverlapping(
        tags.as_ptr().cast::<u8>(),
        result.data.add(1).cast(),
        tags.len() * 4,
    );

    // Re-read the vtable after the callbacks, and request synchronous SetColumns.
    let set = method(table, 7)?;
    Ok(crate::call_guest8(set, table as u64, result.data as u64, 0, 0, 0, 0, 0, 0) as HRESULT)
}

pub(crate) unsafe extern "win64" fn HrAddColumns(
    table: LPVOID,
    requested: *const SPropTagArray,
    alloc: LPVOID,
    free: LPVOID,
) -> HRESULT {
    HrAddColumnsEx(table, requested, alloc, free, ptr::null_mut())
}

pub(crate) unsafe extern "win64" fn HrAddColumnsEx(
    table: LPVOID,
    requested: *const SPropTagArray,
    alloc: LPVOID,
    free: LPVOID,
    filter: LPVOID,
) -> HRESULT {
    add(table, requested, alloc, free, filter).unwrap_or_else(|hr| hr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    type Add = unsafe extern "win64" fn(LPVOID, *const SPropTagArray, LPVOID, LPVOID) -> HRESULT;
    type AddEx =
        unsafe extern "win64" fn(LPVOID, *const SPropTagArray, LPVOID, LPVOID, LPVOID) -> HRESULT;

    #[repr(C)]
    struct Table {
        vtable: *const usize,
        query_status: HRESULT,
        set_status: HRESULT,
        applied: [u32; 8],
    }

    const UNICODE: ULONG = 0x3001_001f;
    const ANSI: ULONG = 0x3001_001e;
    const NUMBER: ULONG = 0x3002_0003;
    const MULTI: ULONG = 0x3003_3003;
    const DATE: ULONG = 0x3004_0040;

    thread_local! {
        static FREES: Cell<usize> = const { Cell::new(0) };
    }

    fn register(f: *const ()) -> LPVOID {
        crate::register_native_va(f as u64, f as usize);
        f as LPVOID
    }

    unsafe extern "win64" fn query(table: *mut Table, flags: ULONG, out: *mut LPVOID) -> HRESULT {
        if flags != 0 || out.is_null() {
            return E_INVALIDARG;
        }
        let hr = ptr::addr_of!((*table).query_status).read_unaligned();
        if hr < 0 {
            return hr;
        }
        let columns = [4, UNICODE, NUMBER, MULTI, PT_NULL];
        let hr = MAPIAllocateBuffer(size_of_val(&columns) as ULONG, out);
        if hr >= 0 {
            out.read_unaligned()
                .cast::<[u32; 5]>()
                .write_unaligned(columns);
        }
        hr
    }

    unsafe extern "win64" fn set(table: *mut Table, input: *const ULONG, flags: ULONG) -> HRESULT {
        let hr = ptr::addr_of!((*table).set_status).read_unaligned();
        if hr < 0 {
            return hr;
        }
        if flags != 0 || input.is_null() || input.read_unaligned() >= 8 {
            return E_INVALIDARG;
        }
        let mut next = [0; 8];
        for (i, value) in next
            .iter_mut()
            .take(1 + input.read_unaligned() as usize)
            .enumerate()
        {
            *value = input.add(i).read_unaligned();
        }
        ptr::addr_of_mut!((*table).applied).write_unaligned(next);
        hr
    }

    unsafe extern "win64" fn free(block: LPVOID) -> ULONG {
        FREES.with(|n| n.set(n.get() + 1));
        MAPIFreeBuffer(block)
    }

    unsafe extern "win64" fn reject(_bytes: ULONG, _out: *mut LPVOID) -> SCODE {
        MAPI_E_NOT_ENOUGH_MEMORY
    }

    unsafe extern "win64" fn filter(previous: *mut ULONG) {
        if previous.read_unaligned() == 4 && previous.add(1).read_unaligned() == UNICODE {
            previous.add(1).write_unaligned(ANSI);
            previous.write_unaligned(3);
        }
    }

    unsafe extern "win64" fn grow(previous: *mut ULONG) {
        previous.write_unaligned(5);
    }

    fn vtable() -> [usize; 9] {
        let mut slots = [0; 9];
        slots[7] = register(set as *const ()) as usize;
        slots[8] = register(query as *const ()) as usize;
        slots
    }

    #[test]
    fn columns_move_to_front_and_filter_before_merging() {
        unsafe {
            let slots = vtable();
            let alloc = register(MAPIAllocateBuffer as *const ());
            let release = register(free as *const ());
            let callback = register(filter as *const ());
            let mut odd = [0u8; 17];
            let tags = odd.as_mut_ptr().add(1).cast::<SPropTagArray>();
            tags.cast::<[u32; 4]>()
                .write_unaligned([3, NUMBER, ANSI, DATE]);
            for dll in ["mapi32.dll", "mapistub.dll"] {
                let raw = crate::lookup(dll, "HrAddColumns@16").unwrap();
                let raw_ex = crate::lookup(dll, "HrAddColumnsEx@20").unwrap();
                assert_eq!(raw, HrAddColumns as Add as *const ());
                assert_eq!(raw_ex, HrAddColumnsEx as AddEx as *const ());
                assert_eq!(Some(raw), crate::lookup_ordinal(dll, 81));
                assert_eq!(Some(raw_ex), crate::lookup_ordinal(dll, 82));
                let add = std::mem::transmute::<*const (), Add>(raw);
                let extended = std::mem::transmute::<*const (), AddEx>(raw_ex);
                let mut table = Table {
                    vtable: slots.as_ptr(),
                    query_status: S_OK,
                    set_status: S_OK,
                    applied: [0; 8],
                };
                let t = ptr::addr_of_mut!(table).cast();
                FREES.with(|v| v.set(0));
                assert_eq!(add(t, tags, alloc, release), S_OK);
                assert_eq!(
                    table.applied,
                    [6, NUMBER, ANSI, DATE, UNICODE, MULTI, PT_NULL, 0]
                );
                assert_eq!(FREES.with(Cell::get), 2);
                table.set_status = S_FALSE;
                assert_eq!(extended(t, tags, alloc, release, callback), S_FALSE);
                assert_eq!(table.applied, [4, NUMBER, ANSI, DATE, MULTI, 0, 0, 0]);
                assert_eq!(FREES.with(Cell::get), 4);
                assert_eq!(
                    tags.cast::<[u32; 4]>().read_unaligned(),
                    [3, NUMBER, ANSI, DATE]
                );
            }
        }
    }

    #[test]
    fn columns_reject_invalid_callbacks_and_release_on_provider_failures() {
        unsafe {
            let slots = vtable();
            let alloc = register(MAPIAllocateBuffer as *const ());
            let release = register(free as *const ());
            let grow = register(grow as *const ());
            let reject = register(reject as *const ());
            let tags = [1, NUMBER];
            let input = tags.as_ptr().cast();
            let mut table = Table {
                vtable: slots.as_ptr(),
                query_status: E_ACCESSDENIED,
                set_status: E_FAIL,
                applied: [0; 8],
            };
            let t = ptr::addr_of_mut!(table).cast();
            FREES.with(|v| v.set(0));
            assert_eq!(HrAddColumns(t, ptr::null(), alloc, release), INVALID);
            assert_eq!(HrAddColumns(t, input, ptr::null_mut(), release), INVALID);
            assert_eq!(HrAddColumnsEx(t, input, alloc, release, t), INVALID);
            assert_eq!(HrAddColumns(t, input, alloc, release), E_ACCESSDENIED);
            assert_eq!(FREES.with(Cell::get), 0);
            table.query_status = S_OK;
            assert_eq!(HrAddColumnsEx(t, input, alloc, release, grow), INVALID);
            assert_eq!(FREES.with(Cell::get), 1);
            assert_eq!(HrAddColumns(t, input, reject, release), OOM);
            assert_eq!(FREES.with(Cell::get), 2);
            assert_eq!(HrAddColumns(t, input, alloc, release), E_FAIL);
            assert_eq!(FREES.with(Cell::get), 4);
            assert_eq!(table.applied, [0; 8]);
        }
    }
}
