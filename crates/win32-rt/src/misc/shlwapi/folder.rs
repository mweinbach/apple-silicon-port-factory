//! SHLWAPI's extended shell-folder helpers. Retry policy and ABI from
//! ReactOS dll/win32/shlwapi/utils.cpp (2023–24 Katayama Hirofumi MZ)
//! and sdk/include/reactos/ishellfolder_helpers.h. The latter intentionally
//! differs from shobjidl.h's same-named inline IShellFolder wrappers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::{query, valid_table};
use crate::com::{com_call_slot, com_call_slot_raw, guid, Guid};
use crate::misc::shell32::accessible;
use crate::types::*;
use std::ptr::null_mut;

const FOLDER2: Guid = guid("93f2f68c-1d1b-11d3-a30e-00c04f79abd1");

pub(super) unsafe extern "win64" fn IShellFolder_GetDisplayNameOf(
    folder: LPVOID,
    id: *const u8,
    mut flags: u32,
    name: *mut u8,
    retry: DWORD,
) -> HRESULT {
    const EDIT: u32 = 0x1000;
    const ADDRESS: u32 = 0x4000;
    const PARSE: u32 = 0x8000;
    const IN_FOLDER: u32 = 1;
    // A Win64 STRRET contains an 8-byte-aligned union including CHAR[260].
    if !accessible(name, 272, true) {
        return E_POINTER;
    }
    let drop_parsing = flags & PARSE == 0 || retry & 1 != 0;
    let get = |mask: u32| {
        if !valid_table(folder, 11) {
            return E_POINTER;
        }
        com_call_slot(folder, 11, id as u64, mask as u64, name as u64)
    };
    let mut hr = get(flags);
    // Each attempt starts from the preceding mask. Adding parsing, then
    // dropping it, can legitimately repeat an earlier call.
    for (remove, add) in [
        (EDIT, 0),
        (ADDRESS, 0),
        (0, PARSE),
        (if drop_parsing { PARSE } else { 0 }, 0),
        (IN_FOLDER, 0),
    ] {
        if !matches!(hr, E_FAIL | E_INVALIDARG | E_NOTIMPL) {
            break;
        }
        let changed = (flags & !remove) | add;
        if changed != flags {
            flags = changed;
            hr = get(flags);
        }
    }
    hr
}

pub(super) unsafe extern "win64" fn IShellFolder_ParseDisplayName(
    folder: LPVOID,
    owner: HWND,
    bind: LPVOID,
    name: LPWSTR,
    eaten: *mut u32,
    id: *mut *mut u8,
    attrs: *mut u32,
) -> HRESULT {
    if !id.is_null() {
        if !accessible(id, 1, true) {
            return E_POINTER;
        }
        id.write_unaligned(null_mut());
    }
    if !valid_table(folder, 3)
        || !accessible(name, 1, false)
        || (!eaten.is_null() && !accessible(eaten, 1, true))
        || (!attrs.is_null() && !accessible(attrs, 1, true))
    {
        return E_POINTER;
    }
    let mut used = 0u32;
    let mut mask = 0u32;
    let eaten = if eaten.is_null() {
        &raw mut used
    } else {
        eaten
    };
    let attrs = if attrs.is_null() {
        &raw mut mask
    } else {
        attrs
    };
    com_call_slot_raw(
        folder,
        3,
        &[
            owner as u64,
            bind as u64,
            name as u64,
            eaten as u64,
            id as u64,
            attrs as u64,
        ],
    )
    .map_or(E_NOTIMPL, |result| result as HRESULT)
}

pub(super) unsafe extern "win64" fn IShellFolder_CompareIDs(
    folder: LPVOID,
    mut param: isize,
    left: *const u8,
    right: *const u8,
) -> HRESULT {
    const COLUMN_MASK: isize = 0xffff;
    if param & !COLUMN_MASK != 0 && query(folder, &FOLDER2).is_err() {
        param &= COLUMN_MASK;
    }
    if !valid_table(folder, 7) {
        return E_POINTER;
    }
    com_call_slot(folder, 7, param as u64, left as u64, right as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[repr(C)]
    struct Folder {
        vtable: *const usize,
        refs: u32,
        modern: bool,
        param: isize,
        tried: Vec<u32>,
        outcome: HRESULT,
    }

    unsafe extern "win64" fn qi(obj: *mut Folder, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
        out.write_unaligned(null_mut());
        if !(*obj).modern || iid.read_unaligned() != FOLDER2 {
            return E_NOINTERFACE;
        }
        (*obj).refs += 1;
        out.write_unaligned(obj.cast());
        S_OK
    }

    unsafe extern "win64" fn release(obj: *mut Folder) -> u32 {
        (*obj).refs -= 1;
        (*obj).refs
    }

    unsafe extern "win64" fn compare(obj: *mut Folder, param: isize) -> HRESULT {
        (*obj).param = param;
        0xffff
    }

    unsafe extern "win64" fn display(
        obj: *mut Folder,
        _: *const u8,
        flags: u32,
        out: *mut u8,
    ) -> HRESULT {
        (*obj).tried.push(flags);
        if flags == 0 {
            out.cast::<u32>().write_unaligned(2);
            return S_OK;
        }
        (*obj).outcome
    }

    unsafe extern "win64" fn parse(
        _: LPVOID,
        _: HWND,
        _: LPVOID,
        _: LPWSTR,
        eaten: *mut u32,
        out: *mut *mut u8,
        attrs: *mut u32,
    ) -> HRESULT {
        if eaten.is_null() || attrs.is_null() || out.is_null() || !out.read_unaligned().is_null() {
            return E_INVALIDARG;
        }
        eaten.write_unaligned(3);
        attrs.write_unaligned(attrs.read_unaligned() & 0xf);
        S_FALSE
    }

    fn fixture(table: &mut [usize; 12]) -> Folder {
        table[0] = qi as *const () as usize;
        table[2] = release as *const () as usize;
        table[3] = parse as *const () as usize;
        table[7] = compare as *const () as usize;
        table[11] = display as *const () as usize;
        Folder {
            vtable: table.as_ptr(),
            refs: 1,
            modern: false,
            param: 0,
            tried: vec![],
            outcome: E_FAIL,
        }
    }

    #[test]
    fn retries_only_legacy_failures_and_preserves_parsing_by_default() {
        unsafe {
            let mut table = [0usize; 12];
            let mut obj = fixture(&mut table);
            let handle = (&raw mut obj).cast();
            let mut bytes = [0xccu8; 274];
            let output = bytes.as_mut_ptr().add(1);
            let get =
                |flags, retry| IShellFolder_GetDisplayNameOf(handle, null(), flags, output, retry);
            assert_eq!(get(0x5001, 0), S_OK);
            assert_eq!(obj.tried, [0x5001, 0x4001, 1, 0x8001, 1, 0]);
            assert_eq!((bytes[0], bytes[1], bytes[273]), (0xcc, 2, 0xcc));
            obj.tried.clear();
            assert_eq!(get(0x8001, 0), E_FAIL);
            assert_eq!(obj.tried, [0x8001, 0x8000]);
            obj.tried.clear();
            assert_eq!(get(0x8001, 1), S_OK);
            assert_eq!(obj.tried, [0x8001, 1, 0]);
            obj.outcome = E_NOINTERFACE;
            obj.tried.clear();
            assert_eq!(get(0x5001, 1), E_NOINTERFACE);
            assert_eq!(obj.tried, [0x5001]);
        }
    }

    #[test]
    fn compares_with_full_flags_only_for_folder_two_and_balances_query() {
        unsafe {
            let mut table = [0usize; 12];
            let mut obj = fixture(&mut table);
            let handle = (&raw mut obj).cast();
            let flags = 0x1234_5678_8000_3456;
            assert_eq!(
                IShellFolder_CompareIDs(handle, flags, null(), null()),
                65535
            );
            assert_eq!(obj.param, 0x3456);
            obj.modern = true;
            assert_eq!(
                IShellFolder_CompareIDs(handle, flags, null(), null()),
                65535
            );
            assert_eq!(obj.param, flags);
            assert_eq!(obj.refs, 1);
        }
    }

    #[test]
    fn parse_initializes_the_pidl_and_supplies_missing_optional_outputs() {
        unsafe {
            let mut table = [0usize; 12];
            let mut obj = fixture(&mut table);
            let handle = (&raw mut obj).cast();
            let mut name = [65u16, 66, 67, 0];
            let mut id = 1usize as *mut u8;
            let mut eaten = 7;
            let mut attrs = 0x91;
            assert_eq!(
                IShellFolder_ParseDisplayName(
                    handle,
                    null_mut(),
                    null_mut(),
                    name.as_mut_ptr(),
                    &mut eaten,
                    &mut id,
                    &mut attrs
                ),
                S_FALSE
            );
            assert_eq!((eaten, attrs), (3, 1));
            assert!(id.is_null());
            assert_eq!(
                IShellFolder_ParseDisplayName(
                    handle,
                    null_mut(),
                    null_mut(),
                    name.as_mut_ptr(),
                    null_mut(),
                    &mut id,
                    null_mut()
                ),
                S_FALSE
            );
            assert_eq!(
                IShellFolder_ParseDisplayName(
                    handle,
                    null_mut(),
                    null_mut(),
                    name.as_mut_ptr(),
                    null_mut(),
                    1usize as _,
                    null_mut()
                ),
                E_POINTER
            );
        }
    }
}
