//! Shell folder selection, adapted from Wine 12.0-rc2
//! dlls/shell32/shlfolder.c, Copyright 1997 Marcus Meissner,
//! 1998–1999, 2002 Juergen Schmied.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A shell browser in this process can own a live folder view. Pass the
//! complete selection to that view in a single IFolderView call. Never
//! ask the host desktop to open the same path.

use super::{
    accessible, read_pidl_bytes, same_shell_id, wine_com::view_for_folder, MAX_SELECTION_BYTES,
    MAX_SELECTION_ITEMS,
};
use crate::com::{com_call_slot_raw, guid, Guid};
use crate::types::*;

const IID_FOLDER_VIEW: Guid = guid("cde725b0-ccc9-4519-917e-325d72fab4ce");
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const OFASI_EDIT: u32 = 1;
const OFASI_OPENDESKTOP: u32 = 2;
const SVSI_SELECT: u32 = 1;
const SVSI_EDIT: u32 = 3;
const SVSI_DESELECTOTHERS: u32 = 4;
const SVSI_ENSUREVISIBLE: u32 = 8;
const SVSI_FOCUSED: u32 = 0x10;
const SVSI_SELECTIONMARK: u32 = 0x40;

struct Selection {
    parent: Vec<u8>,
    children: Vec<Vec<u8>>,
}

// A shell child is exactly one SHITEMID and a terminator. Accept both
// the documented relative form and the absolute form used by Wine, but
// never a sibling's child or a descendant several levels below the view.
fn relative<'a>(parent: &[u8], mut child: &'a [u8]) -> Option<&'a [u8]> {
    let item = |s: &[u8]| -> Option<usize> {
        let len = u16::from_le_bytes(s.get(..2)?.try_into().ok()?) as usize;
        (len >= 3 && len + 2 <= s.len()).then_some(len)
    };
    if item(child)? + 2 == child.len() {
        return Some(child);
    }
    let mut folder = parent;
    while folder.len() > 2 {
        let a = item(folder)?;
        let b = item(child)?;
        if !same_shell_id(&folder[..a], &child[..b]) {
            return None;
        }
        folder = &folder[a..];
        child = &child[b..];
    }
    (item(child)? + 2 == child.len()).then_some(child)
}

unsafe fn snapshot(
    folder: *const u8,
    count: u32,
    array: *const *const u8,
) -> Result<Selection, HRESULT> {
    // Snapshot all guest inputs before any call to a folder interface can
    // run guest code, release a PIDL or change its source pointer array.
    let mut parent = read_pidl_bytes(folder).ok_or(E_INVALIDARG)?;
    let n = count as usize;
    if n == 0 {
        let mut offset = 0;
        loop {
            let size = u16::from_le_bytes([parent[offset], parent[offset + 1]]) as usize;
            if size < 3 {
                return Err(E_INVALIDARG);
            }
            if offset + size + 2 == parent.len() {
                break;
            }
            offset += size;
        }
        let child = parent.split_off(offset);
        parent.extend_from_slice(&[0, 0]);
        return Ok(Selection {
            parent,
            children: vec![child],
        });
    }
    if n > MAX_SELECTION_ITEMS {
        return Err(E_OUTOFMEMORY);
    }
    if !accessible(array, n, false) {
        return Err(E_INVALIDARG);
    }
    let mut budget = MAX_SELECTION_BYTES - parent.len();
    let mut children = Vec::new();
    children.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
    for i in 0..n {
        let child = read_pidl_bytes(array.add(i).read_unaligned()).ok_or(E_INVALIDARG)?;
        budget = budget.checked_sub(child.len()).ok_or(E_OUTOFMEMORY)?;
        children.push(relative(&parent, &child).ok_or(E_INVALIDARG)?.to_vec());
    }
    Ok(Selection { parent, children })
}

pub unsafe extern "win64" fn SHOpenFolderAndSelectItems(
    folder: *const u8,
    count: u32,
    array: *const *const u8,
    flags: u32,
) -> HRESULT {
    if folder.is_null() || flags & !(OFASI_EDIT | OFASI_OPENDESKTOP) != 0 {
        return E_INVALIDARG;
    }
    let (mut apartment, mut qualifier) = (0, 0);
    let hr = crate::misc::combase::CoGetApartmentType(&mut apartment, &mut qualifier);
    if hr < 0 {
        return hr;
    }
    // An implicit MTA on another thread does not initialize this caller.
    if qualifier == 1 {
        return CO_E_NOTINITIALIZED;
    }
    let request = match snapshot(folder, count, array) {
        Ok(request) => request,
        Err(hr) => return hr,
    };
    if flags & OFASI_OPENDESKTOP != 0 {
        log::warn!("SHOpenFolderAndSelectItems: desktop selection requires a desktop shell view");
        return E_NOTIMPL;
    }
    let Some(view) = view_for_folder(&request.parent) else {
        log::warn!("SHOpenFolderAndSelectItems: no local view and no out-of-process shell browser");
        return REGDB_E_CLASSNOTREG;
    };
    let fv = match view.query_interface(&IID_FOLDER_VIEW) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    let mut selection =
        SVSI_DESELECTOTHERS | SVSI_ENSUREVISIBLE | SVSI_FOCUSED | SVSI_SELECTIONMARK;
    selection |= if flags & OFASI_EDIT != 0 && request.children.len() == 1 {
        SVSI_EDIT
    } else {
        SVSI_SELECT
    };
    let children: Vec<_> = request.children.iter().map(|id| id.as_ptr()).collect();
    // IFolderView::SelectAndPositionItems validates every row before
    // changing any state. No positions are supplied for a selection.
    com_call_slot_raw(
        fv.as_ptr(),
        16,
        &[
            children.len() as u64,
            children.as_ptr() as u64,
            0,
            selection as u64,
        ],
    )
    .map_or(E_NOINTERFACE, |result| result as HRESULT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn zero_count_splits_the_parent_and_bulk_inputs_are_owned() {
        unsafe {
            let mut absolute = [3u8, 0, 0x64, 3, 0, 0x67, 0, 0];
            let parent = [3u8, 0, 0x64, 0, 0];
            let relative = [3u8, 0, 0x68, 0, 0];
            let split = snapshot(absolute.as_ptr(), 0, null()).unwrap();
            assert_eq!(split.parent, parent);
            assert_eq!(split.children, [[3, 0, 0x67, 0, 0]]);
            let mut packed = [0x9bu8; 18];
            let array = packed.as_mut_ptr().add(1).cast::<*const u8>();
            array.write_unaligned(absolute.as_ptr());
            array.add(1).write_unaligned(relative.as_ptr());
            let captured = snapshot(parent.as_ptr(), 2, array).unwrap();
            absolute[5] = 0x99;
            array.add(1).write_unaligned(null());
            assert_eq!(captured.children, [[3, 0, 0x67, 0, 0], relative]);
            assert_eq!(absolute[5], 0x99);
            assert_eq!((packed[0], packed[17]), (0x9b, 0x9b));
            assert!(matches!(
                snapshot(parent.as_ptr(), 2, array),
                Err(E_INVALIDARG)
            ));
            assert!(matches!(
                snapshot(parent.as_ptr(), u32::MAX, null()),
                Err(E_OUTOFMEMORY)
            ));
            let other = [3u8, 0, 0x43, 3, 0, 0x67, 0, 0];
            assert!(matches!(
                snapshot(parent.as_ptr(), 1, &other.as_ptr()),
                Err(E_INVALIDARG)
            ));
            let grandchild = [3u8, 0, 0x64, 3, 0, 0x67, 3, 0, 0x6a, 0, 0];
            assert!(matches!(
                snapshot(parent.as_ptr(), 1, &grandchild.as_ptr()),
                Err(E_INVALIDARG)
            ));
        }
    }

    #[test]
    fn registered_entry_points_require_com_and_a_live_folder_view() {
        let call: unsafe extern "win64" fn(*const u8, u32, *const *const u8, u32) -> HRESULT =
            SHOpenFolderAndSelectItems;
        for dll in ["shell32.dll", "windows_storage.dll"] {
            assert_eq!(
                crate::lookup(dll, "SHOpenFolderAndSelectItems"),
                Some(call as *const ())
            );
        }
        std::thread::spawn(move || unsafe {
            let item = [3u8, 0, 0x69, 3, 0, 0x6a, 0, 0];
            assert_eq!(call(null(), 0, null(), 0), E_INVALIDARG);
            assert_eq!(call(item.as_ptr(), 0, null(), 8), E_INVALIDARG);
            assert_eq!(call(item.as_ptr(), 0, null(), 0), CO_E_NOTINITIALIZED);
            assert!(crate::misc::ole32::CoInitializeEx(null_mut(), 2) >= 0);
            assert_eq!(call(item.as_ptr(), 0, null(), 0), REGDB_E_CLASSNOTREG);
            assert_eq!(call(item.as_ptr(), 0, null(), OFASI_OPENDESKTOP), E_NOTIMPL);
            assert_eq!(call(item.as_ptr(), 1, null(), 0), E_INVALIDARG);
            crate::misc::ole32::CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
