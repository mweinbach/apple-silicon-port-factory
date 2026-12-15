//! Win11 26100.863 desktop-relative system menus. `xxxGetSysMenuPtr`
//! (win32kfull 32a50) returns the bar, not the popup from GetSystemMenu.
//! user32!xxxMNCanClose (71e98) walks that bar with MNLookUpItem (19260).
//! Only project the per-window system popup and a single level of commands.

use super::{registry, Item, Menu, Registry, DEFAULT};
use crate::types::HWND;
use crate::user32::{e, set_error, window, ws};
use window::projection516::{publish_menu, MENU_PAGE as SIZE};

// win32kbase!gahti[2], win32kfull!MNAllocMenuItems (368d2). Keep both
// menus, their items and all captions in the same bounded allocation.
const MENU: usize = 0x38;
const ITEM: usize = 0x70;
const POPUP: usize = MENU;
const BAR_ITEM: usize = 2 * MENU;
const COMMANDS: usize = BAR_ITEM + ITEM;

fn put64(buf: &mut [u8], at: usize, value: usize) {
    buf[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn put32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn header(buf: &mut [u8], handle: usize, menu: &Menu, offset: usize, items: usize, flags: u32) {
    put64(buf, 0, handle);
    put64(buf, 8, offset);
    put64(buf, 0x10, menu.data);
    put64(buf, 0x18, menu.background);
    if !menu.items.is_empty() {
        put64(buf, 0x20, items);
    }
    let default = menu.items.iter().any(|item| item.state & DEFAULT != 0);
    put32(
        buf,
        0x28,
        flags
            | (menu.style & 0xfc00_0000)
            | (u32::from(menu.rtl) << 5)
            | (u32::from(default) << 10),
    );
    put32(buf, 0x2c, menu.items.len() as u32);
    put32(buf, 0x30, menu.help_id);
    put32(buf, 0x34, menu.max_height);
}

// GetMenuItemInfoInternalW (18e03..18fc5). Never copy a host address or
// a string pointer from the caller. The count excludes the UTF-16 NUL.
fn item(buf: &mut [u8], base: usize, at: usize, entry: &Item, text: &mut usize) -> Option<()> {
    put32(buf, at, entry.kind);
    put32(buf, at + 4, entry.state);
    put32(buf, at + 8, entry.id);
    put64(buf, at + 0x18, entry.checked);
    put64(buf, at + 0x20, entry.unchecked);
    put64(buf, at + 0x38, entry.data);
    put32(buf, at + 0x54, i32::MAX as u32);
    put64(buf, at + 0x60, entry.bitmap);
    put32(buf, at + 0x68, u32::MAX);
    if let Some(label) = &entry.text {
        if label.len() >= (SIZE - *text) / 2 {
            return None;
        }
        put64(buf, at + 0x28, base + *text);
        put32(buf, at + 0x30, label.len() as u32);
        for unit in label {
            buf[*text..*text + 2].copy_from_slice(&unit.to_le_bytes());
            *text += 2;
        }
        *text += 2;
    }
    Some(())
}

#[derive(Clone, Copy)]
pub(super) struct Pair {
    pub(super) bar: usize,
    pub(super) popup: usize,
    offset: usize,
}

impl Pair {
    pub(super) fn create(r: &mut Registry, popup: usize) -> Self {
        // A v0 resource popup has the low DWORD of its HMENU as its ID
        // (user32!MenuLoadWinTemplates, 50aa3). The caption is not projected.
        let bar = r.create(Menu {
            items: vec![Item {
                id: popup as u32,
                submenu: popup,
                ..Item::default()
            }],
            style: 0x0400_0000,
            ..Menu::default()
        });
        Self {
            bar,
            popup,
            offset: 0,
        }
    }

    pub(super) fn image(self, registry: &Registry, base: usize) -> Option<[u8; SIZE]> {
        let bar = registry.menus.get(&self.bar)?;
        let popup = registry.menus.get(&self.popup)?;
        if bar.capability.is_some()
            || popup.capability.is_some()
            || bar.items.len() != 1
            || bar.items[0].submenu != self.popup
            || popup.items.len() > (SIZE - COMMANDS) / ITEM
            || popup.items.iter().any(|entry| entry.submenu != 0)
        {
            return None;
        }
        let mut buf = [0; SIZE];
        let mut text = COMMANDS + popup.items.len() * ITEM;
        // xxxGetSystemMenu (2cb35f) marks the popup, not the wrapper.
        // Bit 7 is reserved for the desktop-wide fallback.
        header(&mut buf, self.bar, bar, base, base + BAR_ITEM, 0);
        header(
            &mut buf[POPUP..],
            self.popup,
            popup,
            base + POPUP,
            base + COMMANDS,
            0x101,
        );
        item(&mut buf, base, BAR_ITEM, &bar.items[0], &mut text)?;
        put64(&mut buf, BAR_ITEM + 0x10, base + POPUP);
        for (i, entry) in popup.items.iter().enumerate() {
            item(&mut buf, base, COMMANDS + ITEM * i, entry, &mut text)?;
        }
        Some(buf)
    }
}

/// Publish changes before dropping the menu lock. The projection never
/// enters USER32, so no window or table locks are needed on this path.
pub(super) fn sync(r: &mut Registry) {
    let mut bars = std::mem::take(&mut r.bars);
    bars.retain(|&hwnd, pair| {
        let current = r.system.get(&hwnd) == Some(&pair.popup) && r.menus.contains_key(&pair.bar);
        if pair.offset != 0 {
            pair.offset = publish_menu(hwnd, pair.offset, |base| {
                if current {
                    pair.image(r, base)
                } else {
                    None
                }
            })
            .unwrap_or(0);
        }
        if !current {
            // An edited wrapper must not destroy another menu via a guest link.
            r.menus.remove(&pair.bar);
        }
        current
    });
    r.bars = bars;
}

/// win32kfull!NtUserGetSysMenuOffset (2a0290): only an existing per-window
/// system menu. The desktop-wide fallback needs separately owned resources.
pub unsafe extern "win64" fn NtUserGetSysMenuOffset(hwnd: HWND) -> usize {
    let h = hwnd as usize;
    let saved = crate::teb::last_error();
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    }
    let result = if window::NtUserMapDesktopObject(hwnd).is_null() {
        None
    } else {
        window::with_live_window(h, |w| {
            let d = w.data();
            if d.destroying || d.style & ws::SYSMENU == 0 {
                return None;
            }
            let mut guard = registry();
            let r = &mut *guard.registry;
            let pair = *r.bars.get(&h)?;
            let offset = publish_menu(h, pair.offset, |base| pair.image(r, base)).unwrap_or(0);
            r.bars.get_mut(&h)?.offset = offset;
            Some(offset)
        })
        .flatten()
    };
    crate::teb::set_last_error(saved);
    result.unwrap_or(0)
}
