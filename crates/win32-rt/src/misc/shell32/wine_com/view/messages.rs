//! Messages for an in-process default shell view. The Wine 12.0-rc2
//! shell32.spec entry at 73 has no implementation. Message numbers and
//! Win64 signature follow shlobj.h. Operations and returned PIDL ownership
//! follow Microsoft Learn's SHShellFolderView_Message and SFVM_* pages.
//!
//! These are messages *to* DefView. They are distinct from the overlapping
//! SFVM_* callback numbers sent to IShellFolderViewCB by DefView.

use super::*;
use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::misc::shell32::{accessible, ILFree};

const REARRANGE: u32 = 1;
const ADD_OBJECT: u32 = 3;
const REMOVE_OBJECT: u32 = 6;
const UPDATE_OBJECT: u32 = 7;
const GET_SELECTED_OBJECTS: u32 = 9;

// Accept either the DefView HWND or its unambiguous browser window.
// Cloning a foreign-thread view could release its COM pointers on this
// thread after a concurrent DestroyWindow, so check ownership first.
unsafe fn target(hwnd: HWND) -> Option<Arc<ComPtr>> {
    let tid = crate::teb::thread_id();
    if hwnd.is_null() || window::GetWindowThreadProcessId(hwnd, null_mut()) != tid {
        return None;
    }
    let key = hwnd as usize;
    let handles = {
        let views = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(view) = views.get(&key) {
            return Some(view.clone());
        }
        views.keys().copied().collect::<Vec<_>>()
    };
    let mut found = None;
    for h in handles {
        if window::GetWindowThreadProcessId(h as HWND, null_mut()) != tid {
            continue;
        }
        let Some(view) = WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&h)
            .cloned()
        else {
            continue;
        };
        let matches = {
            let m = ComObj::inner(view.as_ptr().cast::<View>()).lock();
            m.hwnd == h && m.browser.as_ref().is_some_and(|b| b.parent == key)
        };
        if matches && found.replace(view).is_some() {
            return None;
        }
    }
    found
}

unsafe fn child(raw: *const u8) -> Option<Vec<u8>> {
    let id = read_pidl_bytes(raw)?;
    let cb = u16::from_le_bytes([id[0], id[1]]) as usize;
    (cb >= 3 && cb + 2 == id.len()).then_some(id)
}

// The SFVM message returns independent ILFree-able PIDLs, unlike the
// borrowed child pointers from IShellFolderView::GetSelectedObjects.
// The containing array follows the latter's LocalFree convention.
unsafe fn selected(state: &ViewState, out: *mut *mut *mut u8) -> LRESULT {
    if !accessible(out, 1, true) {
        return 0;
    }
    out.write_unaligned(null_mut());
    let (list, rows) = {
        let m = state.lock();
        if m.hwnd == 0 || m.creating || m.selected.is_empty() {
            return 0;
        }
        (
            m.listing.clone(),
            m.selected.iter().copied().collect::<Vec<_>>(),
        )
    };
    if rows.len() > MAX_SELECTION_ITEMS {
        return 0;
    }
    let table = LocalAlloc(0, rows.len() * std::mem::size_of::<*mut u8>()).cast::<*mut u8>();
    if table.is_null() {
        return 0;
    }
    // IMallocSpy can reenter or release the view during allocation.
    let mut initialized = 0;
    for &index in &rows {
        let Some(row) = list.rows.get(index) else {
            break;
        };
        if return_pidl(&row.id, table.add(initialized)) < 0 {
            break;
        }
        initialized += 1;
    }
    if initialized == rows.len() && accessible(out, 1, true) {
        out.write_unaligned(table);
        return initialized as LRESULT;
    }
    for index in 0..initialized {
        ILFree(table.add(index).read_unaligned());
    }
    LocalFree(table.cast());
    0
}

// Use a stable merge pass on indices. IShellFolder::CompareIDs can fail,
// call back into the view or return an inconsistent ordering. Passing a
// guest comparator to slice::sort_by could panic on the latter.
fn order_by(
    count: usize,
    mut compare: impl FnMut(usize, usize) -> Result<HRESULT, HRESULT>,
) -> Result<Vec<usize>, HRESULT> {
    let mut order: Vec<_> = (0..count).collect();
    let mut scratch = vec![0; count];
    let mut width = 1;
    while width < count {
        for first in (0..count).step_by(2 * width) {
            let mid = (first + width).min(count);
            let end = (mid + width).min(count);
            let (mut left, mut right) = (first, mid);
            for dst in &mut scratch[first..end] {
                if right == end || (left < mid && (compare(order[left], order[right])? as i16) <= 0)
                {
                    *dst = order[left];
                    left += 1;
                } else {
                    *dst = order[right];
                    right += 1;
                }
            }
        }
        std::mem::swap(&mut order, &mut scratch);
        width *= 2;
    }
    // A permutation in old -> new order also remaps focus, checkboxes,
    // selection and anchor without depending on PIDL byte uniqueness.
    for (new, old) in order.into_iter().enumerate() {
        scratch[old] = new;
    }
    Ok(scratch)
}

fn remap(m: &mut Model, index: impl Fn(usize) -> Option<usize>) {
    m.selected = m.selected.iter().copied().filter_map(&index).collect();
    m.checks = m
        .checks
        .iter()
        .filter_map(|(&old, &check)| Some((index(old)?, check)))
        .collect();
    m.focus = m.focus.and_then(&index);
    m.mark = m.mark.and_then(index);
}

enum Change {
    Append(Row),
    Remove(usize),
    Replace(usize, Row, *mut u8),
    Sort(Vec<usize>),
}

impl Change {
    fn apply(self, m: &mut Model) -> (LRESULT, *mut u8) {
        let mut consumed = null_mut();
        let result = match self {
            Self::Append(row) => {
                let list = Arc::make_mut(&mut m.listing);
                if list.rows.try_reserve(1).is_err() {
                    return (-1, null_mut());
                }
                let index = list.rows.len();
                list.rows.push(row);
                index as LRESULT
            }
            Self::Remove(index) => {
                Arc::make_mut(&mut m.listing).rows.remove(index);
                remap(m, |old| {
                    if old == index {
                        None
                    } else {
                        Some(old - usize::from(old > index))
                    }
                });
                index as LRESULT
            }
            Self::Replace(index, row, owned) => {
                Arc::make_mut(&mut m.listing).rows[index] = row;
                consumed = owned;
                index as LRESULT
            }
            Self::Sort(mut positions) => {
                remap(m, |index| positions.get(index).copied());
                let rows = &mut Arc::make_mut(&mut m.listing).rows;
                for i in 0..positions.len() {
                    while positions[i] != i {
                        let j = positions[i];
                        rows.swap(i, j);
                        positions.swap(i, j);
                    }
                }
                0
            }
        };
        m.clamp_scroll();
        (result, consumed)
    }
}

// Include the existing snapshot in the same budget used by enumeration.
// A series of single-item messages must not evade the normal view limit.
fn remaining(list: &Listing, replace: Option<usize>) -> Option<usize> {
    let mut budget = MAX_SELECTION_BYTES;
    for column in &list.columns {
        budget = budget.checked_sub(column.heading.len() * 2)?;
    }
    for (i, row) in list.rows.iter().enumerate() {
        if Some(i) == replace {
            continue;
        }
        budget = budget.checked_sub(row.id.len())?;
        for (n, text) in row.cells.iter().enumerate() {
            budget = budget.checked_sub(text.len() * 2)?;
            if n > 0 {
                budget = budget.checked_sub(std::mem::size_of::<Vec<u16>>())?;
            }
        }
    }
    Some(budget)
}

unsafe fn stage(
    this: *mut View,
    list: &Listing,
    browser: Option<&Browser>,
    msg: u32,
    param: LPARAM,
    descending: bool,
) -> Option<Change> {
    let state = ComObj::inner(this);
    let folder = state.folder.as_ptr();
    if msg == REARRANGE {
        let map = order_by(list.rows.len(), |a, b| {
            let (a, b) = if descending { (b, a) } else { (a, b) };
            let hr = com_call_slot(
                folder,
                7,
                param as u64,
                list.rows[a].id.as_ptr() as u64,
                list.rows[b].id.as_ptr() as u64,
            );
            if hr < 0 {
                Err(hr)
            } else {
                Ok(hr)
            }
        })
        .ok()?;
        return Some(Change::Sort(map));
    }
    if msg == REMOVE_OBJECT {
        let id = child(param as *const u8)?;
        let row = row_for_id(state, list, id.as_ptr()).ok()?;
        return Some(Change::Remove(row));
    }
    let (index, id, owned) = if msg == UPDATE_OBJECT {
        let pair = param as *const *mut u8;
        if !accessible(pair, 2, false) {
            return None;
        }
        let old = pair.read_unaligned();
        let owned = pair.add(1).read_unaligned();
        if old == owned {
            return None;
        }
        let before = child(old)?;
        let after = child(owned)?;
        let index = row_for_id(state, list, before.as_ptr()).ok()?;
        (Some(index), after, owned)
    } else {
        if list.rows.len() >= MAX_SELECTION_ITEMS {
            return None;
        }
        (None, child(param as *const u8)?, null_mut())
    };
    if let Ok(match_index) = row_for_id(state, list, id.as_ptr()) {
        if Some(match_index) != index {
            return None;
        }
    }
    if let Some(dialog) = browser.and_then(|b| b.dialog.as_ref()) {
        if com_call_slot(dialog.as_ptr(), 5, this as u64, id.as_ptr() as u64, 0) != S_OK {
            return None;
        }
    }
    let mut budget = remaining(list, index)?.checked_sub(id.len())?;
    let details = if list.columns.is_empty() {
        None
    } else {
        Some(interface(folder, &IID_FOLDER2).ok()?)
    };
    let row = prepare_row(
        folder,
        details.as_ref(),
        list.columns.len(),
        id,
        &mut budget,
    )
    .ok()?;
    drop(details);
    if let Some(index) = index {
        Some(Change::Replace(index, row, owned))
    } else {
        Some(Change::Append(row))
    }
}

pub unsafe extern "win64" fn SHShellFolderView_Message(
    hwnd: HWND,
    message: u32,
    param: LPARAM,
) -> LRESULT {
    let failure = match message {
        ADD_OBJECT | REMOVE_OBJECT | UPDATE_OBJECT => -1,
        REARRANGE | GET_SELECTED_OBJECTS => 0,
        _ => {
            log::warn!("SHShellFolderView_Message unsupported DefView message {message:#x}");
            return 0;
        }
    };
    dispatch(hwnd, message, param, false).unwrap_or(failure)
}

pub(super) unsafe fn arrange(hwnd: HWND, column: u32, descending: bool) -> bool {
    dispatch(hwnd, REARRANGE, column as LPARAM, descending).is_some()
}

unsafe fn dispatch(hwnd: HWND, message: u32, param: LPARAM, descending: bool) -> Option<LRESULT> {
    let view = target(hwnd)?;
    let this = view.as_ptr().cast::<View>();
    let state = ComObj::inner(this);
    if message == GET_SELECTED_OBJECTS {
        return Some(selected(state, param as *mut *mut *mut u8));
    }
    let (child_hwnd, list, browser) = {
        let mut m = state.lock();
        if m.hwnd == 0 || m.loading || m.creating || m.opening_editor {
            return None;
        }
        m.loading = true;
        (m.hwnd, m.listing.clone(), m.browser.clone())
    };
    let next = stage(this, &list, browser.as_deref(), message, param, descending);
    if next.is_some() {
        cancel_editor(this);
    }
    // Editor teardown and IMallocSpy may call back into guest code. Recheck
    // ownership and the exact bytes after the final potential callback.
    let next = next.filter(|change| match change {
        Change::Replace(_, row, owned) => {
            crate::misc::combase::malloc::did_alloc((*owned).cast()) == 1
                && child(*owned).as_deref() == Some(row.id.as_slice())
        }
        _ => true,
    });
    let (result, consumed, changed) = {
        let mut m = state.lock();
        m.loading = false;
        if m.hwnd != child_hwnd || !Arc::ptr_eq(&m.listing, &list) {
            return None;
        }
        let change = next?;
        drop(list);
        let before = m.selected.len();
        let (result, consumed) = change.apply(&mut m);
        if message == REARRANGE {
            m.sort = Some((param as u16 as u32, descending));
        } else if result >= 0 && matches!(message, ADD_OBJECT | UPDATE_OBJECT) {
            m.sort = None;
        }
        (result, consumed, before != m.selected.len())
    };
    window::InvalidateRect(child_hwnd as HWND, null(), TRUE);
    if !consumed.is_null() {
        // SFVM_UPDATEOBJECT transfers ownership of the second PIDL on
        // success only. The view stores an owned byte copy of the ID.
        ILFree(consumed);
    }
    if changed {
        notify_dialog(this, CDBOSC_SELCHANGE);
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::{
        wine_com::{computer_list, create_folder, CLSID_COMPUTER},
        ILClone,
    };

    #[test]
    fn stable_signed_compare_ids_orders_indices_and_stops_on_failure() {
        for n in 0..70 {
            let keys: Vec<_> = (0..n).map(|i| (i * 29 + n) % 9).collect();
            let mut expected: Vec<_> = (0..n).collect();
            expected.sort_by_key(|&i| keys[i]);
            let indices =
                order_by(n, |a, b| Ok(keys[a].cmp(&keys[b]) as i16 as u16 as HRESULT)).unwrap();
            for (new, &old) in expected.iter().enumerate() {
                assert_eq!(indices[old], new);
            }
        }
        let mut calls = 0;
        assert_eq!(
            order_by(8, |_, _| {
                calls += 1;
                Err(E_INVALIDARG)
            }),
            Err(E_INVALIDARG)
        );
        assert_eq!(calls, 1);
        // An inconsistent extension must still produce a bounded permutation.
        let mut map = order_by(103, |_, _| Ok(1)).unwrap();
        map.sort_unstable();
        assert_eq!(map, (0..103).collect::<Vec<_>>());
    }

    #[test]
    fn reorder_preserves_selection_focus_and_individual_checkbox_states() {
        unsafe {
            let folder = create_folder(CLSID_COMPUTER, Some(computer_list()));
            let view = new_view(ComPtr::from_raw(folder).unwrap(), None);
            let mut m = ComObj::inner(view).lock();
            let rows = (0..4)
                .map(|v| Row {
                    id: vec![3, 0, v, 0, 0],
                    cells: vec![vec![v as u16]],
                })
                .collect();
            m.replace_listing(Arc::new(Listing {
                rows,
                columns: vec![],
            }));
            m.selected.extend([1, 2]);
            m.mark = Some(0);
            m.focus = Some(2);
            m.checks.insert(2, SVSI_CHECK2);
            let before = m.listing.clone();
            Change::Sort(vec![1, 3, 0, 2]).apply(&mut m);
            assert_eq!(
                m.listing.rows.iter().map(|r| r.id[2]).collect::<Vec<_>>(),
                [2, 0, 3, 1]
            );
            assert_eq!(before.rows[0].id[2], 0);
            assert_eq!(m.selected, BTreeSet::from([0, 3]));
            assert_eq!((m.focus, m.mark), (Some(0), Some(1)));
            assert_eq!(m.checks, BTreeMap::from([(0, SVSI_CHECK2)]));
            Change::Remove(0).apply(&mut m);
            assert_eq!(m.selected, BTreeSet::from([2]));
            assert_eq!((m.focus, m.mark), (None, Some(0)));
            assert!(m.checks.is_empty());
            drop(m);
            assert_eq!(ComObj::release(view), 0);
        }
    }

    unsafe extern "win64" fn host_window(this: *mut ComObj<usize>, out: *mut HWND) -> HRESULT {
        out.write_unaligned(*ComObj::inner(this) as HWND);
        S_OK
    }

    #[test]
    fn live_view_messages_return_owned_snapshots_and_consume_only_successful_updates() {
        type Message = unsafe extern "win64" fn(HWND, u32, LPARAM) -> LRESULT;
        let send: Message = SHShellFolderView_Message;
        assert_eq!(
            crate::lookup("shell32.dll", "SHShellFolderView_Message"),
            Some(send as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("shell32", 73),
            Some(send as *const ())
        );
        let _guard = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(move || unsafe {
            let parent = window::CreateWindowExW(
                0,
                to_wide_z("STATIC").as_ptr(),
                null(),
                0,
                0,
                0,
                400,
                260,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null());
            static BROWSER: OnceLock<[usize; 18]> = OnceLock::new();
            let vt = register_vtable_once(&BROWSER, || {
                let mut table = [0; 18];
                table[1] = com_add_ref::<usize> as *const () as usize;
                table[2] = com_release::<usize> as *const () as usize;
                table[3] = host_window as *const () as usize;
                table
            });
            let browser = ComObj::new(vt, parent as usize);
            let folder = create_folder(CLSID_COMPUTER, Some(computer_list()));
            let view = new_view(ComPtr::from_raw(folder).unwrap(), None);
            let hwnd = open_view(
                view,
                browser.cast(),
                RECT::new(0, 0, 360, 240),
                FVM_DETAILS,
                FWF_NOBROWSERVIEWSTATE | FWF_NOVISIBLE,
                0,
            )
            .unwrap();
            let state = ComObj::inner(view);
            let list = state.lock().listing.clone();
            let id = &list.rows[0].id;
            assert_eq!(select(view, &list, &[0], SVSI_SELECT | SVSI_FOCUSED), S_OK);
            assert_eq!(send(hwnd, ADD_OBJECT, id.as_ptr() as LPARAM), -1);
            assert_eq!(send(hwnd, REMOVE_OBJECT, 1), -1);
            assert_eq!(send(hwnd, UPDATE_OBJECT, 1), -1);
            assert_eq!(send(hwnd, GET_SELECTED_OBJECTS, 1), 0);
            let foreign = hwnd as usize;
            assert_eq!(
                std::thread::spawn(move || send(foreign as HWND, REMOVE_OBJECT, 0))
                    .join()
                    .unwrap(),
                -1
            );

            let mut storage = [0xabu8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<*mut *mut u8>();
            assert_eq!(send(parent, GET_SELECTED_OBJECTS, out as LPARAM), 1);
            let table = out.read_unaligned();
            assert!(!table.is_null());
            let retained = table.read_unaligned();
            assert_eq!(read_pidl_bytes(retained).as_deref(), Some(id.as_slice()));
            assert_ne!(retained.cast_const(), id.as_ptr());
            let updated = ILClone(retained);
            let mut pair = [null_mut(), updated];
            assert_eq!(send(hwnd, UPDATE_OBJECT, pair.as_ptr() as LPARAM), -1);
            assert_eq!(read_pidl_bytes(updated).as_deref(), Some(id.as_slice()));
            pair[0] = retained;
            assert_eq!(send(hwnd, UPDATE_OBJECT, pair.as_ptr() as LPARAM), 0);
            assert_eq!(crate::heap::size(updated.cast()), None);
            assert_eq!(state.lock().selected, BTreeSet::from([0]));
            assert_eq!(send(hwnd, REMOVE_OBJECT, retained as LPARAM), 0);
            assert_eq!(send(hwnd, REMOVE_OBJECT, retained as LPARAM), -1);
            assert_eq!(send(hwnd, GET_SELECTED_OBJECTS, out as LPARAM), 0);
            assert!(out.read_unaligned().is_null());
            assert_eq!((storage[0], storage[9]), (0xab, 0xab));
            assert_eq!(
                send(hwnd, ADD_OBJECT, retained as LPARAM),
                (list.rows.len() - 1) as LRESULT
            );
            assert_eq!(send(hwnd, REARRANGE, 0), 0);
            assert_eq!(state.lock().sort, Some((0, false)));
            assert!(arrange(hwnd, 0, true));
            assert_eq!(state.lock().sort, Some((0, true)));
            assert_eq!(state.lock().listing.rows.len(), list.rows.len());
            assert_eq!(read_pidl_bytes(retained).as_deref(), Some(id.as_slice()));
            ILFree(retained);
            assert!(LocalFree(table.cast()).is_null());
            assert_eq!(destroy_window(view), S_OK);
            assert_eq!(send(hwnd, ADD_OBJECT, id.as_ptr() as LPARAM), -1);
            assert_eq!(ComObj::release(view), 0);
            assert_eq!(ComObj::release(browser), 0);
            assert_eq!(window::DestroyWindow(parent), TRUE);
        })
        .join()
        .unwrap();
    }
}
