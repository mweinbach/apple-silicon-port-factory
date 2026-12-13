//! Combo boxes. Model each child as an actual HWND so direct edit/list
//! messages, dialog lookup and COMBOBOXINFO all observe the same state.
//! Adapted from Wine 12.0-rc2 dlls/user32/combo.c and controls.h,
//! Copyright 1997 Alex Korobka. SPDX-License-Identifier: LGPL-2.1-or-later

use super::list::*;
use super::*;
use crate::strings;

const SIMPLE: u32 = 1;
const DROPDOWNLIST: u32 = 3;
const CBS_SORT: u32 = 0x100;
const CBS_HASSTRINGS: u32 = 0x200;
const CBS_UPPERCASE: u32 = 0x2000;
const CBS_LOWERCASE: u32 = 0x4000;
const CB_ERR: LRESULT = -1;
const CB_GETEDITSEL: u32 = 0x140;
const CB_LIMITTEXT: u32 = 0x141;
const CB_SETEDITSEL: u32 = 0x142;
const CB_ADDSTRING: u32 = 0x143;
const CB_DELETESTRING: u32 = 0x144;
const CB_DIR: u32 = 0x145;
const CB_GETCOUNT: u32 = 0x146;
const CB_GETCURSEL: u32 = 0x147;
const CB_GETLBTEXT: u32 = 0x148;
const CB_GETLBTEXTLEN: u32 = 0x149;
const CB_INSERTSTRING: u32 = 0x14a;
const CB_RESETCONTENT: u32 = 0x14b;
const CB_FINDSTRING: u32 = 0x14c;
const CB_SELECTSTRING: u32 = 0x14d;
const CB_SETCURSEL: u32 = 0x14e;
const CB_SHOWDROPDOWN: u32 = 0x14f;
const CB_GETITEMDATA: u32 = 0x150;
const CB_SETITEMDATA: u32 = 0x151;
const CB_GETDROPPEDCONTROLRECT: u32 = 0x152;
const CB_SETITEMHEIGHT: u32 = 0x153;
const CB_GETITEMHEIGHT: u32 = 0x154;
const CB_SETEXTENDEDUI: u32 = 0x155;
const CB_GETEXTENDEDUI: u32 = 0x156;
const CB_GETDROPPEDSTATE: u32 = 0x157;
const CB_FINDSTRINGEXACT: u32 = 0x158;
const CB_SETLOCALE: u32 = 0x159;
const CB_GETLOCALE: u32 = 0x15a;
const CB_GETTOPINDEX: u32 = 0x15b;
const CB_SETTOPINDEX: u32 = 0x15c;
const CB_GETHORIZONTALEXTENT: u32 = 0x15d;
const CB_SETHORIZONTALEXTENT: u32 = 0x15e;
const CB_GETDROPPEDWIDTH: u32 = 0x15f;
const CB_SETDROPPEDWIDTH: u32 = 0x160;
const CB_INITSTORAGE: u32 = 0x161;
const CB_GETCOMBOBOXINFO: u32 = 0x164;

#[derive(Clone, Copy, Default)]
struct Combo {
    list: usize,
    edit: usize,
    style: u32,
    font: usize,
    item_height: i32,
    drop_height: i32,
    drop_width: i32,
    dropped: bool,
    drop_order: u64,
    hover_start: Option<i32>,
    pressed: bool,
    extended: bool,
    editing: u32,
    redraw: bool,
}

impl Combo {
    fn simple(self) -> bool {
        self.style & 3 == SIMPLE
    }

    fn editable(self) -> bool {
        self.style & 3 != DROPDOWNLIST
    }

    fn strings(self) -> bool {
        self.style & (FIXED | VARIABLE) == 0 || self.style & CBS_HASSTRINGS != 0
    }

    unsafe fn layout(self, width: i32, height: i32) -> (RECT, RECT, RECT) {
        let mut item = RECT::new(2, 2, (width - 2).max(2), self.item_height + 2);
        let button = if self.simple() {
            RECT::default()
        } else {
            let mut button = item;
            button.left = (button.right - misc::GetSystemMetrics(2)).max(2);
            item.right = button.left;
            button
        };
        if self.editable() {
            item.left += 1;
            item.top += 1;
            item.right = (item.right - 1).max(item.left);
            item.bottom = (item.bottom - 1).max(item.top);
        }
        let top = if self.simple() {
            item.bottom + 2
        } else {
            self.item_height + 4
        };
        let bottom = if self.simple() {
            height.max(top)
        } else {
            top.saturating_add(self.drop_height)
        };
        let list = RECT::new(0, top, width.max(self.drop_width), bottom);
        (item, button, list)
    }
}

fn combos() -> &'static Mutex<HashMap<usize, Combo>> {
    static COMBOS: OnceLock<Mutex<HashMap<usize, Combo>>> = OnceLock::new();
    COMBOS.get_or_init(Default::default)
}

fn with_combo<T>(h: usize, f: impl FnOnce(&mut Combo) -> T) -> Option<T> {
    combos().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h).map(f)
}

pub(super) fn list_handle(h: usize) -> Option<usize> {
    with_combo(h, |c| c.list)
}

/// Resolve only the edit HWND created by this combo. A caller may create
/// unrelated child controls whose own navigation must remain independent.
pub(super) fn edit_owner(edit: usize) -> Option<(usize, bool)> {
    let parent = window::get(edit)?.data().parent;
    if parent == 0 {
        return None;
    }
    with_combo(parent, |c| (c.edit == edit).then_some((parent, c.dropped))).flatten()
}

pub(super) fn floating_list(hwnd: usize) -> bool {
    combos()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|c| c.dropped && !c.simple() && c.list == hwnd)
}

/// The detached list is still a child for notifications and destruction.
/// Return only the HWND snapshot. Hit testing can look up the windows after
/// releasing the combo registry lock.
pub(super) fn floating_lists() -> Vec<usize> {
    let mut order = combos()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|c| c.dropped && !c.simple())
        .map(|c| (c.drop_order, c.list))
        .collect::<Vec<_>>();
    order.sort_unstable_by_key(|&(z, _)| std::cmp::Reverse(z));
    order.into_iter().map(|(_, h)| h).collect()
}

pub(super) fn forget(h: usize) {
    combos().lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
}

#[derive(Clone, Copy)]
#[repr(C)]
struct ComboInfo {
    size: u32,
    item: RECT,
    button: RECT,
    state: u32,
    combo: usize,
    edit: usize,
    list: usize,
}
const _: () = assert!(std::mem::size_of::<ComboInfo>() == 64);

pub(super) unsafe fn info(hwnd: HWND, out: *mut u8) -> BOOL {
    let h = hwnd as usize;
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(out as usize, std::mem::size_of::<u32>(), false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let size = out.cast::<u32>().read_unaligned();
    if size < std::mem::size_of::<ComboInfo>() as u32 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(out as usize, std::mem::size_of::<ComboInfo>(), true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    // GetComboBoxInfo is explicitly cross-thread and does not send a
    // CB_GETCOMBOBOXINFO message to a subclassed window.
    let Some(c) = with_combo(h, |c| *c) else { return FALSE };
    let Some((width, height)) = window::client_size(h) else {
        return FALSE;
    };
    let (item, button, _) = c.layout(width, height);
    let mut state = if c.pressed {
        8 /* STATE_SYSTEM_PRESSED */
    } else {
        0
    };
    if button.width() <= 0 || button.height() <= 0 {
        state |= 0x8000;
    }
    out.cast::<ComboInfo>().write_unaligned(ComboInfo {
        size,
        item,
        button,
        state,
        combo: h,
        edit: if window::exists(c.edit) { c.edit } else { 0 },
        list: if window::exists(c.list) { c.list } else { 0 },
    });
    TRUE
}

unsafe fn place_children(h: usize, c: Combo) {
    let Some((width, height)) = window::client_size(h) else {
        return;
    };
    let (item, _, list) = c.layout(width, height);
    for (target, rect) in [(c.edit, item), (c.list, list)] {
        if target != 0 && window::exists(target) {
            window::MoveWindow(target as HWND, rect.left, rect.top, rect.width(), rect.height(), TRUE);
        }
    }
}

unsafe fn resize(h: usize, c: Combo) {
    let Some(w) = window::get(h) else { return };
    let (width, height) = {
        let d = w.data();
        (
            d.rect.width(),
            if c.simple() { d.rect.height() } else { c.item_height + 4 },
        )
    };
    window::SetWindowPos(
        h as HWND,
        std::ptr::null_mut(),
        0,
        0,
        width,
        height,
        window::SWP_NOMOVE | window::SWP_NOZORDER | window::SWP_NOACTIVATE | window::SWP_FRAMECHANGED,
    );
    place_children(h, c);
}

unsafe fn create(hwnd: HWND) -> LRESULT {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else { return -1 };
    if list_handle(h).is_some() {
        return -1;
    }
    let (mut style, width, height, instance) = {
        let mut d = w.data();
        let style = d.style;
        d.style &= !(ws::BORDER | ws::HSCROLL | ws::VSCROLL);
        d.exstyle &= !ws::EX_CLIENTEDGE;
        (style, d.rect.width(), d.rect.height(), d.instance)
    };
    if style & 3 == 0 {
        style |= SIMPLE;
    }
    let text_height = font_height(0) + 4;
    let mut c = Combo {
        style,
        item_height: text_height,
        redraw: true,
        ..Combo::default()
    };
    if style & (FIXED | VARIABLE) != 0 {
        c.item_height = owner::measure(h, owner::COMBOBOX, u32::MAX, text_height - 2, 0) + 2;
    }
    let fixed_height = if style & FIXED != 0 {
        Some(owner::measure(h, owner::COMBOBOX, 0, text_height, 0))
    } else {
        None
    };
    if !window::exists(h) {
        return -1;
    }
    c.drop_height = (height - c.item_height - 4).max(0);
    let (item, _, list) = c.layout(width, height);
    let child = |name: &str, id: usize, r: RECT, exstyle: u32, flags: u32| {
        let class = strings::to_wide_z(name);
        window::CreateWindowExW(
            exstyle,
            class.as_ptr(),
            std::ptr::null(),
            flags | ws::CHILD,
            r.left,
            r.top,
            r.width(),
            r.height(),
            hwnd,
            id,
            instance as HINSTANCE,
            std::ptr::null_mut(),
        ) as usize
    };
    let mut list_style = NOTIFY | COMBO_LIST | 0x0400_0000 /* WS_CLIPSIBLINGS */ | (style & (ws::VSCROLL | ws::DISABLED | FIXED | VARIABLE));
    if style & CBS_SORT != 0 {
        list_style |= SORT;
    }
    if c.strings() {
        list_style |= HAS_STRINGS;
    }
    if style & 0x800 != 0 {
        list_style |= DISABLE_NO_SCROLL;
    }
    let exstyle = if c.simple() {
        list_style |= ws::VISIBLE;
        ws::EX_CLIENTEDGE
    } else {
        list_style |= ws::BORDER;
        ws::EX_TOOLWINDOW
    };
    // The drop-down keeps a child HWND for notifications and lifetime.
    // The window DC and hit testing treat the open list as floating.
    c.list = child("ComboLBox", 1000, list, exstyle, list_style);
    if c.list == 0 {
        return -1;
    }
    if let Some(height) = fixed_height {
        send_message(c.list, LB_SETITEMHEIGHT, 0, height as LPARAM);
    }
    if c.editable() {
        let mut flags = ws::VISIBLE | ES_NOHIDESEL | (style & ws::DISABLED);
        if style & 0x40 != 0 {
            flags |= ES_AUTOHSCROLL;
        }
        if style & CBS_LOWERCASE != 0 {
            flags |= ES_LOWERCASE;
        } else if style & CBS_UPPERCASE != 0 {
            flags |= ES_UPPERCASE;
        }
        c.edit = child("Edit", 1001, item, 0, flags);
        if c.edit == 0 {
            return -1;
        }
    }
    if !window::exists(h) {
        return -1;
    }
    combos().lock().unwrap_or_else(|e| e.into_inner()).insert(h, c);
    window::set_internal_text(h, Vec::new());
    resize(h, c);
    0
}

fn set_edit(h: usize, c: Combo, ptr: LPARAM) -> LRESULT {
    if c.edit == 0 {
        return CB_ERR;
    }
    with_combo(h, |c| c.editing += 1);
    let result = send_message(c.edit, wm::SETTEXT, 0, ptr);
    with_combo(h, |c| c.editing = c.editing.saturating_sub(1));
    if let Some(text) = window::internal_text(c.edit) {
        window::set_internal_text(h, text);
    }
    result
}

/// Wine CBUpdateLBox. While typing in a closed combo, the first prefix
/// match moves the list caret but does not become the selection. An open
/// list also highlights the matching row.
fn sync_edit_selection(h: usize, c: Combo) -> LRESULT {
    if c.edit == 0 || !c.strings() {
        return CB_ERR;
    }
    let Some(mut text) = window::internal_text(c.edit) else {
        return CB_ERR;
    };
    let index = if text.is_empty() {
        CB_ERR
    } else {
        text.push(0);
        send_message(c.list, LB_FINDSTRING, usize::MAX, text.as_ptr() as LPARAM)
    };
    let Some(dropped) = with_combo(h, |state| {
        state.hover_start = None;
        state.dropped
    }) else {
        return CB_ERR;
    };
    send_message(
        c.list,
        LB_SETCURSEL,
        if dropped { index as WPARAM } else { usize::MAX },
        0,
    );
    let focus = index.max(0) as WPARAM;
    send_message(c.list, LB_SETCARETINDEX, focus, 0);
    send_message(c.list, LB_SETTOPINDEX, focus, 0);
    index
}

fn update_text(h: usize, c: Combo) {
    if !c.strings() {
        return;
    }
    let mut text = selected_text(c.list).unwrap_or_default();
    if c.edit != 0 {
        text.push(0);
        set_edit(h, c, text.as_ptr() as LPARAM);
        send_message(c.edit, wm::EM_SETSEL, 0, -1);
    } else {
        window::set_internal_text(h, text);
    }
}

unsafe fn position_dropdown(h: usize, c: Combo) -> bool {
    let Some(frame) = window::window_rect_screen(h) else {
        return false;
    };
    let Some(origin) = window::client_origin_screen(h) else {
        return false;
    };
    let Some(list) = window::get(c.list) else { return false };
    let mut height = c.drop_height.max(list.data().rect.height());
    if let Some(content) = list::combo_content_height(c.list) {
        height = height.min(content.saturating_add(2));
    }
    let work = monitor::work_area_for_window(h);
    let mut y = frame.bottom;
    if y.saturating_add(height) > work.bottom {
        y = frame.top.saturating_sub(height).max(work.top);
        height = height.min(work.bottom.saturating_sub(y).max(0));
    }
    if with_combo(h, |c| c.dropped) != Some(true) {
        return false;
    }
    list.data().exstyle |= ws::EX_TOPMOST;
    window::SetWindowPos(
        c.list as HWND,
        window::HWND_TOPMOST as HWND,
        frame.left.saturating_sub(origin.x),
        y.saturating_sub(origin.y),
        frame.width().max(c.drop_width),
        height,
        window::SWP_NOACTIVATE | window::SWP_SHOWWINDOW,
    ) != FALSE
}

unsafe fn close_dropdown(h: usize, accept: bool) -> LRESULT {
    let Some(c) = with_combo(h, |state| {
        let old = *state;
        state.dropped = false;
        state.pressed = false;
        state.hover_start = None;
        old
    }) else {
        return CB_ERR;
    };
    if c.simple() || !c.dropped {
        return 1;
    }
    let mut changed = false;
    if let Some(old) = c.hover_start {
        if accept {
            changed = send_message(c.list, LB_GETCURSEL, 0, 0) as i32 != old;
        } else {
            send_message(c.list, LB_SETCURSEL, old as WPARAM, 0);
        }
    }
    notify_parent_command(
        h,
        if accept {
            9 /* CBN_SELENDOK */
        } else {
            10 /* CBN_SELENDCANCEL */
        },
    );
    if with_combo(h, |c| c.dropped) != Some(false) {
        return 1;
    }
    if window::exists(c.list) {
        window::ShowWindow(c.list as HWND, window::SW_HIDE);
    }
    let capture = input::GetCapture() as usize;
    if capture == c.list || capture == h {
        input::ReleaseCapture();
    }
    if window::exists(h) {
        window::InvalidateRect(h as HWND, std::ptr::null(), FALSE);
        notify_parent_command(h, 8 /* CBN_CLOSEUP */);
    }
    if changed && with_combo(h, |c| c.dropped) == Some(false) {
        update_text(h, c);
        notify_parent_command(h, 1 /* CBN_SELCHANGE */);
    }
    1
}

unsafe fn show_dropdown(h: usize, show: bool) -> LRESULT {
    let Some(c) = with_combo(h, |c| *c) else { return CB_ERR };
    if c.simple() || c.dropped == show {
        return 1;
    }
    if !show {
        return close_dropdown(h, false);
    }
    if !window::exists(c.list) {
        return CB_ERR;
    }
    static ORDER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    with_combo(h, |c| {
        c.dropped = true;
        c.drop_order = ORDER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        c.hover_start = None;
    });
    notify_parent_command(h, 7 /* CBN_DROPDOWN */);
    // The notification may have populated, resized, closed or destroyed
    // the combo. Use current measurements after it returns.
    let Some(c) = with_combo(h, |c| *c).filter(|c| c.dropped) else {
        return 1;
    };
    if c.edit != 0 && c.strings() {
        if sync_edit_selection(h, c) >= 0 && input::GetCapture() as usize != h {
            update_text(h, c);
        }
    } else {
        let selected = send_message(c.list, LB_GETCURSEL, 0, 0);
        send_message(c.list, LB_SETTOPINDEX, selected.max(0) as WPARAM, 0);
    }
    let Some(c) = with_combo(h, |c| *c).filter(|c| c.dropped) else {
        return 1;
    };
    if !position_dropdown(h, c) {
        with_combo(h, |state| state.dropped = false);
        return CB_ERR;
    }
    if with_combo(h, |c| c.dropped) == Some(true) && input::GetCapture() as usize != h {
        input::SetCapture(c.list as HWND);
    }
    1
}

pub(super) unsafe fn list_pointer(list: usize, msg: u32, lp: LPARAM, width: i32, height: i32) -> Option<LRESULT> {
    let h = window::get(list)?.data().parent;
    with_combo(h, |c| c.list == list && c.dropped).filter(|dropped| *dropped)?;
    if msg == 0x001f
    /* WM_CANCELMODE */
    {
        close_dropdown(h, false);
        return Some(0);
    }
    if msg == wm::CAPTURECHANGED {
        if lp as usize != h {
            close_dropdown(h, false);
        }
        return Some(0);
    }
    if input::GetCapture() as usize != list {
        return None;
    }
    let Some(index) = list::combo_hit(list, lp, width, height) else {
        if matches!(msg, wm::LBUTTONDOWN | wm::LBUTTONDBLCLK | wm::LBUTTONUP) {
            close_dropdown(h, false);
        }
        return Some(0);
    };
    let prior = send_message(list, LB_GETCURSEL, 0, 0) as i32;
    if prior != index {
        with_combo(h, |c| {
            c.hover_start.get_or_insert(prior);
        });
        send_message(list, LB_SETCURSEL, index as WPARAM, 0);
    }
    if msg == wm::LBUTTONUP {
        close_dropdown(h, true);
    }
    Some(0)
}

unsafe fn command(h: usize, c: Combo, wp: WPARAM, lp: LPARAM) {
    let code = (wp >> 16) & 0xffff;
    if lp as usize == c.list {
        match code {
            1 => {
                with_combo(h, |state| state.hover_start = None);
                update_text(h, c);
                notify_parent_command(h, 1 /* CBN_SELCHANGE */);
            }
            2 => notify_parent_command(h, 2 /* CBN_DBLCLK */),
            _ => {}
        }
    } else if c.edit != 0 && lp as usize == c.edit && c.editing == 0 {
        match code {
            EN_SETFOCUS => notify_parent_command(h, 3),
            EN_KILLFOCUS => {
                if c.dropped && input::focus_window() != c.list {
                    close_dropdown(h, false);
                }
                notify_parent_command(h, 4);
            }
            EN_UPDATE => notify_parent_command(h, 6),
            EN_CHANGE => {
                if let Some(text) = window::internal_text(c.edit) {
                    window::set_internal_text(h, text);
                }
                sync_edit_selection(h, c);
                notify_parent_command(h, 5);
            }
            _ => {}
        }
    }
}

unsafe fn combo_message(hwnd: HWND, c: Combo, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let h = hwnd as usize;
    let (width, height) = window::client_size(h).unwrap_or_default();
    let list_msg = match msg {
        CB_ADDSTRING => LB_ADDSTRING,
        CB_INSERTSTRING => LB_INSERTSTRING,
        CB_DELETESTRING => LB_DELETESTRING,
        CB_DIR => LB_DIR,
        CB_GETCOUNT => LB_GETCOUNT,
        CB_GETCURSEL => LB_GETCURSEL,
        CB_GETLBTEXT => LB_GETTEXT,
        CB_GETLBTEXTLEN => LB_GETTEXTLEN,
        CB_FINDSTRING => LB_FINDSTRING,
        CB_FINDSTRINGEXACT => LB_FINDSTRINGEXACT,
        CB_SELECTSTRING => LB_SELECTSTRING,
        CB_SETCURSEL => LB_SETCURSEL,
        CB_RESETCONTENT => LB_RESETCONTENT,
        CB_GETITEMDATA => LB_GETITEMDATA,
        CB_SETITEMDATA => LB_SETITEMDATA,
        CB_GETTOPINDEX => LB_GETTOPINDEX,
        CB_SETTOPINDEX => LB_SETTOPINDEX,
        CB_GETLOCALE => LB_GETLOCALE,
        CB_SETLOCALE => LB_SETLOCALE,
        CB_INITSTORAGE => LB_INITSTORAGE,
        CB_GETHORIZONTALEXTENT => LB_GETHORIZONTALEXTENT,
        CB_SETHORIZONTALEXTENT => LB_SETHORIZONTALEXTENT,
        CB_GETITEMHEIGHT if wp as i32 >= 0 => LB_GETITEMHEIGHT,
        CB_SETITEMHEIGHT if wp as i32 >= 0 && c.style & (FIXED | VARIABLE) != 0 => LB_SETITEMHEIGHT,
        CB_GETITEMHEIGHT => return c.item_height as LRESULT,
        CB_SETITEMHEIGHT => {
            if wp as i32 != -1 || !(0..32768).contains(&(lp as i32)) {
                return CB_ERR;
            }
            let Some(c) = with_combo(h, |c| {
                c.item_height = lp as i32 + 2;
                *c
            }) else {
                return CB_ERR;
            };
            resize(h, c);
            return lp as i32 as LRESULT;
        }
        CB_GETCOMBOBOXINFO => return info(hwnd, lp as *mut u8) as LRESULT,
        CB_GETEDITSEL if c.edit != 0 => return send_message(c.edit, wm::EM_GETSEL, wp, lp),
        CB_SETEDITSEL if c.edit != 0 => {
            return send_message(c.edit, wm::EM_SETSEL, lp as i16 as WPARAM, (lp >> 16) as i16 as LPARAM);
        }
        CB_LIMITTEXT if c.edit != 0 => return send_message(c.edit, wm::EM_LIMITTEXT, wp, 0),
        CB_GETDROPPEDWIDTH => return width.max(c.drop_width) as LRESULT,
        CB_SETDROPPEDWIDTH => {
            if c.simple() || !(0..32768).contains(&(wp as i32)) {
                return CB_ERR;
            }
            let Some(c) = with_combo(h, |c| {
                if wp != 0 {
                    c.drop_width = if wp as i32 >= width { wp as i32 } else { 0 };
                }
                *c
            }) else {
                return CB_ERR;
            };
            place_children(h, c);
            return width.max(c.drop_width) as LRESULT;
        }
        CB_GETDROPPEDCONTROLRECT => {
            if lp == 0 {
                set_error(e::INVALID_PARAMETER);
                return CB_ERR;
            }
            if !guest::valid(lp as usize, std::mem::size_of::<RECT>(), true) {
                set_error(e::NOACCESS);
                return CB_ERR;
            }
            let Some(mut rc) = window::window_rect_screen(h) else {
                return CB_ERR;
            };
            let (_, _, list) = c.layout(width, height);
            rc.bottom = rc.top.saturating_add(list.bottom);
            rc.right = rc.left.saturating_add(list.right);
            (lp as *mut RECT).write_unaligned(rc);
            return 0;
        }
        CB_SHOWDROPDOWN => return show_dropdown(h, wp != 0),
        CB_GETDROPPEDSTATE => return c.dropped as LRESULT,
        CB_GETEXTENDEDUI => return c.extended as LRESULT,
        CB_SETEXTENDEDUI if !c.simple() => {
            with_combo(h, |c| c.extended = wp != 0);
            return 0;
        }
        _ => return CB_ERR,
    };
    if !window::exists(c.list) {
        return CB_ERR;
    }
    let mut text;
    let mut arg = lp;
    if matches!(msg, CB_ADDSTRING | CB_INSERTSTRING) && c.strings() && c.style & (CBS_UPPERCASE | CBS_LOWERCASE) != 0 {
        let Some(input) = input_text(lp) else { return CB_ERR };
        text = input;
        for unit in &mut text {
            *unit = if c.style & CBS_LOWERCASE != 0 {
                strings::wlower(*unit)
            } else {
                strings::wupper(*unit)
            };
        }
        text.push(0);
        arg = text.as_ptr() as LPARAM;
    }
    let result = send_message(c.list, list_msg, wp, arg);
    if msg == CB_SETCURSEL && result >= 0 {
        send_message(c.list, LB_SETTOPINDEX, wp, 0);
    }
    if matches!(msg, CB_SETCURSEL | CB_RESETCONTENT)
        || (msg == CB_SELECTSTRING && result >= 0)
        || (msg == CB_DELETESTRING && result >= 0)
    {
        with_combo(h, |state| state.hover_start = None);
        update_text(h, c);
    }
    if msg == CB_RESETCONTENT {
        1
    } else {
        result
    }
}

unsafe fn draw(h: usize, c: Combo, canvas: paint::Canvas) {
    if !c.redraw {
        return;
    }
    let dc = canvas.dc;
    let disabled = window::IsWindowEnabled(h as HWND) == FALSE;
    let brush = canvas.background(
        h,
        if disabled { wm::CTLCOLORSTATIC } else { 0x0133 },
        if disabled { 15 } else { 5 },
    );
    if !window::exists(h) {
        return;
    }
    if c.font != 0 {
        crate::misc::gdi32::SelectObject(dc, c.font);
    }
    let mut outer = canvas.client;
    outer.bottom = outer.bottom.min(c.item_height + 4);
    misc::FillRect(dc, &outer, brush);
    misc::DrawEdge(dc, &mut outer, 10 /* EDGE_SUNKEN */, 15 /* BF_RECT */);
    let (mut item, mut button, _) = c.layout(outer.width(), canvas.client.height());
    if !c.simple() && button.intersect(&canvas.clip).is_some() {
        let mut flags = 5; // DFCS_SCROLLCOMBOBOX
        if c.pressed {
            flags |= 0x200;
        }
        if disabled {
            flags |= 0x100;
        }
        misc::DrawFrameControl(dc, &mut button, 3, flags);
    }
    if c.edit == 0 {
        item.left += 1;
        item.top += 1;
        item.right = (item.right - 1).max(item.left);
        item.bottom = (item.bottom - 1).max(item.top);
        let mut state = paint::COMBOBOXEDIT;
        if disabled {
            state |= paint::DISABLED;
        } else if !c.dropped && input::focus_window() == h {
            state |= paint::SELECTED | paint::FOCUS;
        }
        if let Some(entry) = combo_item(c.list, item, state) {
            canvas.item(h, owner::COMBOBOX, &entry);
        }
    }
}

pub(super) unsafe fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let h = hwnd as usize;
    if msg == wm::CREATE {
        return create(hwnd);
    }
    let Some(c) = with_combo(h, |c| *c) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    if c.redraw
        && matches!(
            msg,
            wm::SETFOCUS
                | wm::KILLFOCUS
                | wm::ENABLE
                | wm::SIZE
                | wm::COMMAND
                | wm::LBUTTONDOWN
                | wm::LBUTTONUP
                | wm::CAPTURECHANGED
                | CB_SETCURSEL
                | CB_SETITEMDATA
                | CB_SELECTSTRING
                | CB_RESETCONTENT
                | CB_DELETESTRING
                | CB_SHOWDROPDOWN
        )
    {
        window::InvalidateRect(hwnd, std::ptr::null(), FALSE);
    }
    match msg {
        wm::PAINT | paint::PRINTCLIENT if wp != 0 || msg == wm::PAINT => {
            paint::dispatch(h, wp, |canvas| draw(h, c, canvas))
        }
        wm::ERASEBKGND => 1, // The combo repaints the whole field in WM_PAINT.
        0x000b /* WM_SETREDRAW */ => {
            with_combo(h, |c| c.redraw = wp != 0);
            if !c.redraw && wp != 0 {
                window::InvalidateRect(hwnd, std::ptr::null(), TRUE);
            }
            0
        }
        paint::CTLCOLORLISTBOX => {
            let parent = window::get(h).map_or(0, |w| w.data().parent);
            if parent == 0 { 0 } else { send_message(parent, msg, wp, lp) }
        }
        owner::DRAW | owner::MEASURE | owner::DELETE | owner::COMPARE => owner::forward(h, msg, lp),
        CB_GETEDITSEL..=CB_GETCOMBOBOXINFO => combo_message(hwnd, c, msg, wp, lp),
        wm::GETDLGCODE => {
            let mut code = DLGC_WANTARROWS | DLGC_WANTCHARS;
            if c.dropped && lp != 0 {
                if !guest::valid(lp as usize, std::mem::size_of::<MSG>(), false) {
                    set_error(e::NOACCESS);
                    return code;
                }
                let key = (lp as *const MSG).read_unaligned();
                if key.message == wm::KEYDOWN && matches!(key.wparam, 13 | 27) {
                    code |= DLGC_WANTMESSAGE;
                }
            }
            code
        }
        wm::WINDOWPOSCHANGING if !c.simple() && lp != 0 => {
            if !guest::valid(lp as usize, std::mem::size_of::<window::WINDOWPOS>(), true) {
                set_error(e::NOACCESS);
                return 0;
            }
            let out = lp as *mut window::WINDOWPOS;
            let mut pos = out.read_unaligned();
            if pos.flags & window::SWP_NOSIZE == 0 {
                let fixed = c.item_height + 4;
                if pos.cy > fixed {
                    with_combo(h, |c| c.drop_height = pos.cy - fixed);
                }
                pos.cy = fixed;
                out.write_unaligned(pos);
            }
            0
        }
        wm::SIZE => {
            place_children(h, c);
            1
        }
        wm::SETFONT => {
            let new_height = font_height(wp) + 4;
            let Some(c) = with_combo(h, |c| {
                c.font = wp;
                if c.style & (FIXED | VARIABLE) == 0 {
                    c.item_height = new_height;
                }
                *c
            }) else {
                return 0;
            };
            if c.edit != 0 {
                send_message(c.edit, msg, wp, lp);
            }
            send_message(c.list, msg, wp, lp);
            resize(h, c);
            1
        }
        wm::GETFONT => c.font as LRESULT,
        wm::SETTEXT => {
            let result = set_edit(h, c, lp);
            if result > 0 {
                sync_edit_selection(h, c);
            }
            result
        }
        0x0300..=0x0303 /* WM_CUT through WM_CLEAR */ => {
            if c.edit == 0 { CB_ERR } else { send_message(c.edit, msg, wp, lp) }
        }
        wm::GETTEXT | wm::GETTEXTLENGTH if c.edit != 0 => send_message(c.edit, msg, wp, lp),
        wm::ENABLE => {
            if c.edit != 0 {
                window::EnableWindow(c.edit as HWND, wp as BOOL);
            }
            window::EnableWindow(c.list as HWND, wp as BOOL);
            1
        }
        wm::COMMAND => {
            command(h, c, wp, lp);
            0
        }
        wm::SETFOCUS => {
            if c.edit != 0 {
                input::SetFocus(c.edit as HWND);
            } else {
                notify_parent_command(h, 3);
            }
            1
        }
        wm::KILLFOCUS => {
            if wp == 0 || (wp != c.edit && wp != c.list) {
                if c.dropped {
                    show_dropdown(h, false);
                }
                notify_parent_command(h, 4);
            }
            1
        }
        wm::LBUTTONDOWN if !c.simple() => {
            let (width, height) = window::client_size(h).unwrap_or_default();
            let (_, button, _) = c.layout(width, height);
            let hit = button.contains(lp as i16 as i32, (lp >> 16) as i16 as i32);
            if (hit || !c.editable()) && window::IsWindowEnabled(hwnd) != FALSE {
                input::SetFocus(if c.edit != 0 { c.edit as HWND } else { hwnd });
                if c.dropped {
                    close_dropdown(h, true);
                } else if window::exists(h) {
                    with_combo(h, |c| c.pressed = hit);
                    input::SetCapture(hwnd);
                    show_dropdown(h, true);
                }
            }
            0
        }
        wm::MOUSEMOVE if c.dropped && input::GetCapture() == hwnd => {
            let (width, height) = window::client_size(h).unwrap_or_default();
            let (_, button, _) = c.layout(width, height);
            let mut pt = POINT { x: lp as i16 as i32, y: (lp >> 16) as i16 as i32 };
            if c.pressed && !button.contains(pt.x, pt.y) {
                with_combo(h, |c| c.pressed = false);
                window::InvalidateRect(hwnd, &button, FALSE);
            }
            let (width, height) = window::client_size(c.list).unwrap_or_default();
            window::MapWindowPoints(hwnd, c.list as HWND, &mut pt, 1);
            if RECT::new(0, 0, width, height).contains(pt.x, pt.y) {
                input::SetCapture(c.list as HWND);
                if input::GetCapture() as usize == c.list && with_combo(h, |c| c.dropped) == Some(true) {
                    send_message(c.list, wm::LBUTTONDOWN, wp, make_long(pt.x, pt.y));
                }
            }
            1
        }
        wm::LBUTTONUP | wm::CAPTURECHANGED => {
            with_combo(h, |c| c.pressed = false);
            if msg == wm::LBUTTONUP && input::GetCapture() == hwnd {
                if c.dropped && window::exists(c.list) {
                    input::SetCapture(c.list as HWND);
                } else {
                    input::ReleaseCapture();
                }
            } else if msg == wm::CAPTURECHANGED && c.dropped && lp as usize != c.list {
                close_dropdown(h, false);
            }
            0
        }
        0x001f /* WM_CANCELMODE */ if c.dropped => close_dropdown(h, false),
        wm::SYSKEYDOWN if matches!(wp, 0x26 | 0x28) && lp & (1 << 29) != 0 => {
            show_dropdown(h, !c.dropped);
            0
        }
        wm::KEYDOWN if !c.dropped && c.extended && matches!(wp, 0x26 | 0x28) => show_dropdown(h, true),
        wm::KEYDOWN if wp == 0x73 && !c.extended => show_dropdown(h, !c.dropped),
        wm::MOUSEWHEEL if wp & 0x0c == 0 => match (wp >> 16) as i16 {
            0 => 1,
            delta => send_message(h, wm::KEYDOWN, if delta > 0 { 0x26 } else { 0x28 }, 0),
        },
        wm::KEYDOWN if c.dropped && matches!(wp, 13 | 27) => {
            close_dropdown(h, wp == 13)
        }
        wm::CHAR if c.edit != 0 => send_message(c.edit, msg, wp, lp),
        wm::CHAR | wm::KEYDOWN => send_message(c.list, msg, wp, lp),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{dialog::GetDlgItem, message::SendMessageA, window::*, EXPORTS, TEST_SERIAL};
    use std::ptr::{null, null_mut};

    unsafe fn make_combo(style: u32) -> (HWND, HWND) {
        let owner = CreateWindowExW(
            0,
            strings::to_wide_z("Static").as_ptr(),
            null(),
            ws::POPUP,
            0,
            0,
            400,
            400,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!owner.is_null());
        let combo = CreateWindowExW(
            0,
            strings::to_wide_z("ComboBox").as_ptr(),
            null(),
            ws::CHILD | style,
            12,
            14,
            180,
            120,
            owner,
            55,
            null_mut(),
            null_mut(),
        );
        assert!(!combo.is_null());
        (owner, combo)
    }

    #[test]
    fn dropped_list_escapes_owner_clip_hits_desktop_and_commits_or_cancels() {
        use crate::misc::gdi32;
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, combo) = make_combo(DROPDOWNLIST);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let h = combo as usize;
            let list = list_handle(h).unwrap();
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            let list_msg = |msg, wp, lp| send_message(list, msg, wp, lp);
            ShowWindow(owner, SW_SHOWNOACTIVATE);
            ShowWindow(combo, SW_SHOWNA);
            for (i, text) in ["first", "second", "third"].into_iter().enumerate() {
                assert_eq!(
                    send(CB_ADDSTRING, 0, strings::to_wide_z(text).as_ptr() as LPARAM),
                    i as LRESULT
                );
            }
            assert_eq!(send(CB_SETCURSEL, 0, 0), 0);
            assert_eq!(get(list).unwrap().data().exstyle & ws::EX_TOPMOST, 0);
            assert_eq!(send(CB_SHOWDROPDOWN, 1, 0), 1);
            assert_eq!(input::GetCapture(), list as HWND);
            assert!(floating_list(list));
            assert_eq!(floating_lists().first(), Some(&list));
            assert_ne!(get(list).unwrap().data().exstyle & ws::EX_TOPMOST, 0);
            let frame = window_rect_screen(h).unwrap();
            let origin = client_origin_screen(list).unwrap();
            let row = list_msg(LB_GETITEMHEIGHT, 0, 0) as i32;
            assert!(row > 4);
            let pt = POINT {
                x: origin.x + 10,
                y: origin.y + row + 4,
            };
            assert!(!frame.contains(pt.x, pt.y));
            assert_eq!(WindowFromPoint(pt), list as HWND);
            let (width, _) = client_size(list).unwrap();
            let dc = GetDC(list as HWND);
            assert_ne!(dc, 0);
            list_msg(paint::PRINTCLIENT, dc, 4);
            let first = gdi32::GetPixel(dc, width - 5, 4);
            let second = gdi32::GetPixel(dc, width - 5, row + 4);
            ReleaseDC(list as HWND, dc);
            assert_eq!(first, misc::GetSysColor(13));
            assert_eq!(second, misc::GetSysColor(5));

            let over_second = make_long(10, row + 4);
            list_msg(wm::MOUSEMOVE, 0, over_second);
            assert_eq!(send(CB_GETCURSEL, 0, 0), 1);
            list_msg(wm::LBUTTONDOWN, 1, make_long(-4, -4));
            assert_eq!(send(CB_GETCURSEL, 0, 0), 0);
            assert_eq!(send(CB_GETDROPPEDSTATE, 0, 0), 0);
            assert!(!floating_list(list));
            assert_ne!(WindowFromPoint(pt), list as HWND);
            assert!(input::GetCapture().is_null());

            assert_eq!(send(CB_SHOWDROPDOWN, 1, 0), 1);
            list_msg(wm::MOUSEMOVE, 0, over_second);
            assert_eq!(send(CB_GETCURSEL, 0, 0), 1);
            list_msg(0x001f /* WM_CANCELMODE */, 0, 0);
            assert_eq!(send(CB_GETCURSEL, 0, 0), 0);
            assert_eq!(send(CB_GETDROPPEDSTATE, 0, 0), 0);
            assert!(input::GetCapture().is_null());

            assert_eq!(send(CB_SHOWDROPDOWN, 1, 0), 1);
            list_msg(wm::LBUTTONDOWN, 1, over_second);
            list_msg(wm::LBUTTONUP, 0, over_second);
            assert_eq!(send(CB_GETCURSEL, 0, 0), 1);
            assert_eq!(send(CB_GETDROPPEDSTATE, 0, 0), 0);
            assert!(input::GetCapture().is_null());

            // Near the lower work-area edge the list opens above the field.
            let work = monitor::work_area_for_window(h);
            MoveWindow(owner, work.left, work.bottom - 60, 400, 200, FALSE);
            assert_eq!(send(CB_SHOWDROPDOWN, 1, 0), 1);
            let above = window_rect_screen(list).unwrap();
            assert_eq!(above.bottom, window_rect_screen(h).unwrap().top);
            assert!(above.top >= work.top);
            assert_eq!(send(CB_SHOWDROPDOWN, 0, 0), 1);
            assert_eq!(DestroyWindow(owner), TRUE);
            assert!(!floating_list(list));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn edit_prefix_keyboard_and_capture_transfer_keep_one_combo_selection() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, combo) = make_combo(2);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            ShowWindow(owner, SW_SHOWNOACTIVATE);
            ShowWindow(combo, SW_SHOWNA);
            let h = combo as usize;
            let list = list_handle(h).unwrap();
            let edit = GetDlgItem(combo, 1001) as usize;
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            let type_key = |msg, wp, lp| send_message(edit, msg, wp, lp);
            for text in ["Alpha", "Beta", "Gamma"] {
                assert!(send(CB_ADDSTRING, 0, strings::to_wide_z(text).as_ptr() as LPARAM) >= 0);
            }
            send(CB_SETCURSEL, 0, 0);
            type_key(wm::EM_SETSEL, 0, -1);
            type_key(wm::CHAR, b'b' as usize, 0);
            assert_eq!(send(CB_GETCURSEL, 0, 0), -1);
            type_key(wm::KEYDOWN, 0x73, 0);
            assert_eq!(send(CB_GETDROPPEDSTATE, 0, 0), 1);
            assert_eq!(send(CB_GETCURSEL, 0, 0), 1);
            assert_eq!(window::internal_text(edit).unwrap(), strings::to_wide("Beta"));
            let esc = MSG {
                hwnd: edit,
                message: wm::KEYDOWN,
                wparam: 0x1b,
                ..MSG::default()
            };
            let dlgcode = || type_key(wm::GETDLGCODE, 0x1b, &esc as *const _ as LPARAM);
            assert_ne!(dlgcode() & DLGC_WANTMESSAGE, 0);
            type_key(wm::KEYDOWN, 0x1b, 0);
            assert_eq!(dlgcode() & DLGC_WANTMESSAGE, 0);
            assert_eq!(send(CB_GETDROPPEDSTATE, 0, 0), 0);
            type_key(wm::SYSKEYDOWN, 0x28, 1 << 29);
            assert_eq!(send(CB_GETDROPPEDSTATE, 0, 0), 1);
            type_key(wm::KEYDOWN, 0x28, 0);
            type_key(wm::CHAR, VK_RETURN, 0);
            assert_eq!(send(CB_GETDROPPEDSTATE, 0, 0), 0);
            assert_eq!(send(CB_GETCURSEL, 0, 0), 2);
            assert_eq!(window::internal_text(edit).unwrap(), strings::to_wide("Gamma"));
            // Open by pressing the arrow, move into row zero, then release.
            let (width, height) = client_size(h).unwrap();
            send(wm::LBUTTONDOWN, 1, make_long(width - 8, height / 2));
            assert_eq!(input::GetCapture(), combo);
            let mut pt = POINT { x: 10, y: 4 };
            MapWindowPoints(list as HWND, combo, &mut pt, 1);
            send(wm::MOUSEMOVE, 1, make_long(pt.x, pt.y));
            assert_eq!(input::GetCapture(), list as HWND);
            send_message(list, wm::LBUTTONUP, 0, make_long(10, 4));
            assert_eq!(send(CB_GETCURSEL, 0, 0), 0);
            assert_eq!(window::internal_text(edit).unwrap(), strings::to_wide("Alpha"));
            assert!(input::GetCapture().is_null());
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn combo_info_returns_live_children_and_works_from_another_thread() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            for style in [SIMPLE, 2, DROPDOWNLIST] {
                let (owner, combo) = make_combo(style);
                let _owner_guard = super::super::tests::WindowGuard(owner);
                let h = combo as usize;
                let mut bytes = [0xadu8; 66];
                let p = bytes.as_mut_ptr().add(1);
                p.cast::<u32>().write_unaligned(63);
                assert_eq!(GetComboBoxInfo(combo, p), FALSE);
                assert_eq!(bytes[5], 0xad);
                assert_eq!(GetComboBoxInfo(combo, null_mut()), FALSE);
                assert_eq!(GetComboBoxInfo(combo, 1usize as *mut u8), FALSE);
                assert_eq!(crate::teb::last_error(), e::NOACCESS);
                assert_eq!(send_message(h, CB_GETDROPPEDCONTROLRECT, 0, 1), CB_ERR);
                p.cast::<u32>().write_unaligned(64);
                assert_eq!(GetComboBoxInfo(owner, p), FALSE);
                assert_eq!(GetComboBoxInfo(combo, p), TRUE);
                let info = p.cast::<ComboInfo>().read_unaligned();
                assert_eq!(info.combo, h);
                assert_eq!(info.list, GetDlgItem(combo, 1000) as usize);
                assert_eq!(window::get(info.list).unwrap().class.name, "ComboLBox");
                assert_eq!(info.edit == 0, style == DROPDOWNLIST);
                if info.edit != 0 {
                    assert_eq!(info.edit, GetDlgItem(combo, 1001) as usize);
                }
                assert_eq!(info.state & 0x8000 != 0, style == SIMPLE);
                if style != SIMPLE {
                    assert_eq!(info.button.width(), 17);
                }
                assert_eq!((bytes[0], bytes[65]), (0xad, 0xad));
                let other = std::thread::spawn(move || {
                    let mut data = [0u64; 8];
                    data[0] = 64;
                    let out = data.as_mut_ptr();
                    assert_eq!(GetComboBoxInfo(h as HWND, out.cast()), TRUE);
                    out.cast::<ComboInfo>().read_unaligned().list
                })
                .join()
                .unwrap();
                assert_eq!(other, info.list);
                assert_eq!(send_message(h, CB_GETCOMBOBOXINFO, 0, p as LPARAM), TRUE as isize);
                assert_eq!(DestroyWindow(owner), TRUE);
                assert!(!window::exists(info.list));
                assert!(!window::exists(info.edit));
                assert_eq!(GetComboBoxInfo(combo, p), FALSE);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn combo_messages_share_selection_text_and_dropdown_state_with_children() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let (owner, combo) = make_combo(2 | CBS_SORT | CBS_UPPERCASE);
            let _owner_guard = super::super::tests::WindowGuard(owner);
            let h = combo as usize;
            let list = list_handle(h).unwrap();
            let edit = GetDlgItem(combo, 1001);
            assert_eq!(SendMessageA(combo, CB_ADDSTRING, 0, b"beta\0".as_ptr() as LPARAM), 0);
            assert_eq!(
                send_message(h, CB_ADDSTRING, 0, strings::to_wide_z("alpha").as_ptr() as LPARAM),
                0
            );
            assert_eq!(send_message(list, LB_GETCOUNT, 0, 0), 2);
            assert_eq!(send_message(h, CB_GETCURSEL, 0, 0), -1);
            assert_eq!(send_message(h, CB_SETCURSEL, 1, 0), 1);
            assert_eq!(send_message(list, LB_GETCURSEL, 0, 0), 1);
            let mut buf = [0u8; 32];
            assert_eq!(SendMessageA(combo, CB_GETLBTEXTLEN, 1, 0), 4);
            assert_eq!(SendMessageA(combo, CB_GETLBTEXT, 1, buf.as_mut_ptr() as LPARAM), 4);
            assert_eq!(&buf[..5], b"BETA\0");
            assert_eq!(GetWindowTextW(edit, buf.as_mut_ptr().add(1).cast(), 12), 4);
            assert_eq!(strings::from_wide(buf.as_ptr().add(1).cast()), "BETA");
            assert_eq!(send_message(h, CB_SETDROPPEDWIDTH, 220, 0), 220);
            assert_eq!(send_message(h, CB_GETDROPPEDWIDTH, 0, 0), 220);
            assert_eq!(send_message(h, CB_SETDROPPEDWIDTH, 32768, 0), CB_ERR);
            assert_eq!(send_message(h, CB_SHOWDROPDOWN, 1, 0), 1);
            assert_eq!(send_message(h, CB_GETDROPPEDSTATE, 0, 0), 1);
            assert!(window::get(list).unwrap().data().visible);
            assert_eq!(send_message(h, CB_SHOWDROPDOWN, 0, 0), 1);
            assert!(!window::get(list).unwrap().data().visible);
            assert_eq!(send_message(h, CB_RESETCONTENT, 0, 0), 1);
            assert_eq!(send_message(h, CB_GETCOUNT, 0, 0), 0);
            assert_eq!(GetWindowTextLengthW(combo), 0);
            assert_eq!(DestroyWindow(owner), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn box_queries_are_registered_with_their_win64_signatures() {
        let _: unsafe extern "win64" fn(HWND) -> u32 = GetListBoxInfo;
        let _: unsafe extern "win64" fn(HWND, *mut u8) -> BOOL = GetComboBoxInfo;
        assert!(EXPORTS
            .iter()
            .any(|e| e.name == "GetListBoxInfo" && e.ptr.0 == GetListBoxInfo as *const ()));
        assert!(EXPORTS
            .iter()
            .any(|e| e.name == "GetComboBoxInfo" && e.ptr.0 == GetComboBoxInfo as *const ()));
    }
}
