//! A maximized MDI child contributes a system popup and three caption
//! commands to the frame bar. Adapted from Wine 12.0-rc2 dlls/user32/mdi.c.
//! Copyright 1993-1994 Alexandre Julliard, 1994 Bob Amstadt,
//! 1995-1996 Alex Korobka. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const BY_POSITION: u32 = 0x400;
const BITMAP: u32 = 4;
const POPUP: u32 = 0x10;
const RIGHT: u32 = 0x4000;
const SYSTEM: usize = 1; // HBMMENU_SYSTEM
const RESTORE: usize = 2;
const MINIMIZE: usize = 3;
const CLOSE: usize = 5;
const DISABLED_CLOSE: usize = 6;
const LOCKED: [usize; 3] = [SC_SIZE, SC_MOVE, SC_MAXIMIZE];

#[derive(Clone, Copy)]
pub(super) struct Decorations {
    menu: usize,
    system: usize,
    child: usize,
    buttons: [(usize, usize); 3],
    disabled: [i32; 3],
    default: u32,
}

unsafe fn bitmap(menu: usize, pos: i32) -> usize {
    let mut info = [0u8; 80]; // MENUITEMINFOW on Win64
    info[..4].copy_from_slice(&80u32.to_le_bytes());
    info[4..8].copy_from_slice(&0x80u32.to_le_bytes()); // MIIM_BITMAP
    if misc::GetMenuItemInfoW(menu, pos as u32, TRUE, info.as_mut_ptr()) == FALSE {
        return 0;
    }
    usize::from_le_bytes(info[72..80].try_into().unwrap())
}

unsafe fn add(menu: usize, child: usize, system: usize) -> Option<Decorations> {
    // Appending an MDI caption command inserts it before the existing
    // caption commands. Append close first for a minimize/restore/close
    // bar, then insert the system popup at the far left (even on an
    // otherwise empty menu).
    let mut start = misc::GetMenuItemCount(menu);
    if start < 0 {
        return None;
    }
    while start > 0 && (1..=6).contains(&bitmap(menu, start - 1)) {
        start -= 1;
    }
    let rollback = |count| {
        for _ in 0..count {
            misc::RemoveMenu(menu, start as u32, BY_POSITION);
        }
    };
    let close = if close_enabled(child) { CLOSE } else { DISABLED_CLOSE };
    let buttons = [(SC_CLOSE, close), (SC_RESTORE, RESTORE), (SC_MINIMIZE, MINIMIZE)];
    for (i, &(cmd, icon)) in buttons.iter().enumerate() {
        let state = if icon == DISABLED_CLOSE { 1 } else { 0 };
        if misc::AppendMenuW(menu, BITMAP | RIGHT | state, cmd, icon as LPCWSTR) == FALSE {
            rollback(i);
            return None;
        }
    }
    if misc::InsertMenuW(menu, 0, BY_POSITION | BITMAP | POPUP, system, SYSTEM as LPCWSTR) == FALSE {
        rollback(buttons.len());
        return None;
    }
    let disabled = LOCKED.map(|cmd| misc::EnableMenuItem(system, cmd as u32, 1));
    let default = misc::GetMenuDefaultItem(system, 0, 1);
    misc::SetMenuDefaultItem(system, SC_CLOSE as u32, 0);
    Some(Decorations {
        child,
        menu,
        system,
        buttons,
        disabled,
        default,
    })
}

pub(super) unsafe fn remove(d: Decorations) {
    if misc::IsMenu(d.menu) != FALSE {
        // A command ID also occurs inside the child system popup. Match
        // top-level items by position and bitmap so neither those commands
        // nor application-owned menu entries get deleted accidentally.
        let mut remaining = d.buttons;
        let mut popup = true;
        for pos in (0..misc::GetMenuItemCount(d.menu)).rev() {
            if popup && misc::GetSubMenu(d.menu, pos) == d.system && bitmap(d.menu, pos) == SYSTEM {
                misc::RemoveMenu(d.menu, pos as u32, BY_POSITION);
                popup = false;
                continue;
            }
            let cmd = misc::GetMenuItemID(d.menu, pos) as usize;
            if let Some(item) = remaining.iter_mut().find(|(id, _)| *id == cmd && cmd != 0) {
                if bitmap(d.menu, pos) == item.1 {
                    misc::RemoveMenu(d.menu, pos as u32, BY_POSITION);
                    item.0 = 0;
                }
            }
        }
    }
    if misc::IsMenu(d.system) != FALSE {
        for (cmd, original) in LOCKED.into_iter().zip(d.disabled) {
            if original >= 0 && misc::GetMenuState(d.system, cmd as u32, 0) & 3 == 1 {
                misc::EnableMenuItem(d.system, cmd as u32, original as u32);
            }
        }
        if misc::GetMenuDefaultItem(d.system, 0, 1) == SC_CLOSE as u32 {
            misc::SetMenuDefaultItem(d.system, d.default, 0);
        }
    }
}

/// Reconcile the menu when a different child is maximized, restored or
/// destroyed, or the frame switches to a different menu. A menu redraw may
/// deliver messages synchronously, so publish the new state before it.
pub(super) unsafe fn sync(h: usize) {
    let Some((frame, child, old)) = change(h, |c| (c.frame, c.zoomed, c.decorations)) else {
        return;
    };
    let menu = misc::GetMenu(frame as HWND);
    let system = if child != 0 && menu != 0 {
        misc::GetSystemMenu(child as HWND, FALSE)
    } else {
        0
    };
    if let Some(d) = old {
        if (d.menu, d.child, d.system) == (menu, child, system) {
            return;
        }
        change(h, |c| c.decorations = None);
        remove(d);
    }
    let next = if system != 0 { add(menu, child, system) } else { None };
    if let Some(d) = next {
        if change(h, |c| c.decorations = Some(d)).is_none() {
            remove(d);
            return;
        }
    }
    if (old.is_some() || next.is_some()) && window::exists(frame) {
        misc::DrawMenuBar(frame as HWND);
    }
}
