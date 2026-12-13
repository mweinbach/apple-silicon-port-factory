//! Shared shell menu operations on the USER32 menu registry.
//! Adapted from Wine 12.0-rc2 dlls/shlwapi/ordinal.c and dlls/shell32/shlmenu.c.
//! Copyright 1997 Marcus Meissner, 1998–2000 Juergen Schmied,
//! 2001–2003 Jon Griffiths, 2011 Jay Yang.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::types::{BOOL, FALSE, TRUE};
use crate::user32::misc as user;

const BY_POSITION: u32 = 0x400;
const SEPARATOR: u32 = 0x800;
const MIIM_ID: u32 = 2;
const MIIM_SUBMENU: u32 = 4;
const MIIM_TYPE: u32 = 0x10;
const MM_ADDSEPARATOR: u32 = 1;
const MM_SUBMENUSHAVEIDS: u32 = 2;

#[derive(Default)]
#[repr(C)]
struct MenuItem {
    size: u32,
    mask: u32,
    kind: u32,
    state: u32,
    id: u32,
    submenu: usize,
    checked: usize,
    unchecked: usize,
    data: usize,
    text: usize,
    count: u32,
    bitmap: usize,
}

const _: () = assert!(std::mem::size_of::<MenuItem>() == 80);

impl MenuItem {
    fn new(mask: u32) -> Self {
        Self {
            size: 80,
            mask,
            ..Self::default()
        }
    }

    unsafe fn query(&mut self, menu: usize, id: u32, by_pos: BOOL) -> bool {
        user::GetMenuItemInfoW(menu, id, by_pos, (self as *mut Self).cast()) != 0
    }
}

pub unsafe extern "win64" fn GetMenuPosFromID(menu: usize, id: u32) -> i32 {
    let mut row = MenuItem::new(MIIM_ID);
    for i in 0..user::GetMenuItemCount(menu) {
        if row.query(menu, i as u32, TRUE) && row.id == id {
            return i;
        }
    }
    -1
}

pub(super) unsafe extern "win64" fn SHGetMenuFromID(menu: usize, id: u32) -> usize {
    let mut row = MenuItem::new(MIIM_SUBMENU);
    if row.query(menu, id, FALSE) {
        row.submenu
    } else {
        0
    }
}

pub(super) unsafe extern "win64" fn SHEnableMenuItem(menu: usize, id: u32, enable: BOOL) -> u32 {
    user::EnableMenuItem(menu, id, if enable == 0 { 1 } else { 0 }) as u32
}

pub(super) unsafe extern "win64" fn SHCheckMenuItem(menu: usize, id: u32, check: BOOL) -> u32 {
    user::CheckMenuItem(menu, id, if check == 0 { 0 } else { 8 })
}

pub(super) unsafe extern "win64" fn SHRemoveAllSubMenus(menu: usize) -> u32 {
    // Wine returns the final reverse cursor. RemoveMenu detaches these
    // handles, whereas DeleteMenu would destroy them.
    let mut i = user::GetMenuItemCount(menu) - 1;
    while i >= 0 {
        if user::GetSubMenu(menu, i) != 0 {
            user::RemoveMenu(menu, i as u32, BY_POSITION);
        }
        i -= 1;
    }
    i as u32
}

unsafe fn separator(menu: usize, pos: u32) -> bool {
    let mut item = MenuItem::new(MIIM_TYPE);
    item.query(menu, pos, TRUE) && item.kind & SEPARATOR != 0
}

unsafe fn insert_separator(menu: usize, pos: u32) -> bool {
    user::InsertMenuW(menu, pos, BY_POSITION | SEPARATOR, 0, std::ptr::null()) != 0
}

// Never attach the source submenu directly. Both menu trees have
// independent ownership after a merge, including failure cleanup.
unsafe fn merge(
    dst: usize,
    src: usize,
    insert: u32,
    adjust: u32,
    limit: u32,
    flags: u32,
    depth: usize,
) -> u32 {
    let mut next = adjust;
    if src == 0 || dst == 0 || src == dst || depth >= 30 {
        return next;
    }
    let dst_count = user::GetMenuItemCount(dst);
    let src_count = user::GetMenuItemCount(src);
    if dst_count < 0 || src_count <= 0 {
        return next;
    }
    let insert = insert.min(dst_count as u32);
    let mut separated = insert == dst_count as u32 || separator(dst, insert);
    if flags & MM_ADDSEPARATOR != 0 && !separated {
        separated = insert_separator(dst, insert);
    }
    for position in (0..src_count).rev() {
        let mut text = [0u16; 256];
        // MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_CHECKMARKS |
        // MIIM_TYPE | MIIM_DATA, matching the legacy string/bitmap ABI.
        let mut item = MenuItem::new(0x3f);
        item.text = text.as_mut_ptr() as usize;
        item.count = text.len() as u32;
        if !item.query(src, position as u32, TRUE) {
            continue;
        }
        let is_separator = item.kind & SEPARATOR != 0;
        if is_separator && separated {
            continue;
        }
        if !is_separator {
            if item.submenu == 0 || flags & MM_SUBMENUSHAVEIDS != 0 {
                let Some(id) = item.id.checked_add(adjust).filter(|&id| id <= limit) else {
                    continue;
                };
                item.id = id;
                next = next.max(id.saturating_add(1));
            } else {
                item.mask &= !MIIM_ID;
            }
        }
        if item.submenu != 0 {
            let source = item.submenu;
            item.submenu = user::CreatePopupMenu();
            if item.submenu == 0 {
                return next;
            }
            next = next.max(merge(
                item.submenu,
                source,
                0,
                adjust,
                limit,
                flags & MM_SUBMENUSHAVEIDS,
                depth + 1,
            ));
        }
        if user::InsertMenuItemW(dst, insert, TRUE, (&item as *const MenuItem).cast()) == 0 {
            if item.submenu != 0 {
                user::DestroyMenu(item.submenu);
            }
            return next;
        }
        separated = is_separator;
    }
    if insert == 0 || separator(dst, insert - 1) {
        if separated && separator(dst, insert) {
            user::DeleteMenu(dst, insert, BY_POSITION);
        }
    } else if flags & MM_ADDSEPARATOR != 0 && !separated {
        insert_separator(dst, insert);
    }
    next
}

/// SHELL32 ordinal 67.
pub unsafe extern "win64" fn Shell_MergeMenus(
    dst: usize,
    src: usize,
    insert: u32,
    adjust: u32,
    limit: u32,
    flags: u32,
) -> u32 {
    merge(dst, src, insert, adjust, limit, flags, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn menu_merge_clones_submenus_and_filters_ids_without_sharing_ownership() {
        unsafe {
            let (src, dst, sub) = (
                user::CreateMenu(),
                user::CreateMenu(),
                user::CreatePopupMenu(),
            );
            let text = to_wide_z("Test");
            let name = text.as_ptr();
            assert_ne!(user::AppendMenuW(dst, 0, 10, name), 0);
            assert_ne!(user::AppendMenuW(dst, 0, 20, name), 0);
            assert_ne!(user::AppendMenuW(src, 0, 1, name), 0);
            assert_ne!(user::AppendMenuW(src, 0, 1000, name), 0);
            assert_ne!(user::AppendMenuW(src, SEPARATOR, 0, std::ptr::null()), 0);
            assert_ne!(user::AppendMenuW(src, SEPARATOR, 0, std::ptr::null()), 0);
            assert_ne!(user::AppendMenuW(sub, 0, 6, name), 0);
            assert_ne!(user::AppendMenuW(src, 0x10, sub, name), 0);
            assert_eq!(
                Shell_MergeMenus(dst, src, 1, 200, 250, MM_ADDSEPARATOR),
                207
            );
            assert_eq!(user::GetMenuItemCount(dst), 7);
            assert_eq!(GetMenuPosFromID(dst, 201), 2);
            assert_eq!(GetMenuPosFromID(dst, 1200), -1);
            for pos in [1, 3, 5] {
                assert!(separator(dst, pos));
            }
            let copy = user::GetSubMenu(dst, 4);
            assert_ne!(copy, 0);
            assert_ne!(copy, sub);
            assert_ne!(user::DestroyMenu(src), 0);
            assert_eq!(user::GetMenuItemID(copy, 0), 206);
            assert_eq!(SHCheckMenuItem(dst, 201, TRUE), 0);
            assert_eq!(SHCheckMenuItem(dst, 201, FALSE), 8);
            assert_eq!(SHEnableMenuItem(dst, 201, FALSE), 0);
            assert_ne!(SHEnableMenuItem(dst, 201, TRUE), 0);
            assert_eq!(SHEnableMenuItem(dst, 999, TRUE), u32::MAX);
            assert_eq!(SHGetMenuFromID(dst, 999), 0);
            SHRemoveAllSubMenus(dst);
            assert_eq!(user::GetMenuItemCount(dst), 6);
            assert_ne!(user::DestroyMenu(dst), 0);
            assert_ne!(user::DestroyMenu(copy), 0);
        }
    }

    #[test]
    fn menu_submenu_id_and_empty_boundaries() {
        unsafe {
            let text = to_wide_z("Linked");
            let src = user::CreateMenu();
            let dst = user::CreateMenu();
            let mut row = MenuItem::new(MIIM_ID | MIIM_SUBMENU | MIIM_TYPE);
            row.id = 42;
            row.text = text.as_ptr() as usize;
            row.submenu = user::CreatePopupMenu();
            assert_ne!(
                user::InsertMenuItemW(src, 0, TRUE, (&row as *const MenuItem).cast()),
                0
            );
            assert_eq!(SHGetMenuFromID(src, 42), row.submenu);
            assert_eq!(
                Shell_MergeMenus(dst, src, u32::MAX, 50, 92, MM_SUBMENUSHAVEIDS),
                93
            );
            assert_eq!(GetMenuPosFromID(dst, 92), 0);
            let copy = SHGetMenuFromID(dst, 92);
            assert_ne!(copy, 0);
            assert_ne!(copy, row.submenu);
            assert_eq!(Shell_MergeMenus(dst, 0, 0, 2, 99, 0), 2);
            assert_eq!(user::GetMenuItemCount(dst), 1);
            assert_ne!(user::DestroyMenu(src), 0);
            assert_ne!(user::DestroyMenu(dst), 0);
        }
    }
}
