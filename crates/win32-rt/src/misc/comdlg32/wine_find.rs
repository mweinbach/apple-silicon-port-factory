//! Modeless Find and Replace dialogs adapted from Wine 12.0-rc2.
//! dlls/comdlg32/finddlg.c — Copyright 1998, 1999 Bertho A. Stultiens.
//! dlls/comdlg32/comdlg32.rc — Copyright 1999 Bertho Stultiens,
//! 1999 Klaas van Gend.
//! dlls/comdlg32/tests/finddlg.c — Copyright 2010 Dylan Smith.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The owner performs the actual search or replacement. Microsoft Learn's
//! FINDREPLACE, FINDMSGSTRING and FRHookProc contracts require the caller's
//! structure to remain live until the terminal notification.

use crate::kernel32::{memory, module};
use crate::misc::shell32::accessible;
use crate::strings::{read_ansi_z, read_wide_units_z, to_wide_z};
use crate::types::*;
use crate::user32::{
    self, dialog, message::SendMessageW, misc::RegisterWindowMessageW, window, wm, ws, LPARAM,
    LRESULT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};
use std::rc::Rc;

const CDERR_DIALOGFAILURE: u32 = 0xffff;
const CDERR_STRUCTSIZE: u32 = 1;
const CDERR_INITIALIZATION: u32 = 2;
const CDERR_NOHINSTANCE: u32 = 4;
const CDERR_FINDRESFAILURE: u32 = 6;
const CDERR_LOADRESFAILURE: u32 = 7;
const CDERR_LOCKRESFAILURE: u32 = 8;
const CDERR_NOHOOK: u32 = 11;
const CDERR_REGISTERMSGFAIL: u32 = 12;
const FRERR_BUFFERLENGTHZERO: u32 = 0x4001;

const FR_DOWN: u32 = 1;
const FR_WHOLEWORD: u32 = 2;
const FR_MATCHCASE: u32 = 4;
const FR_FINDNEXT: u32 = 8;
const FR_REPLACE: u32 = 0x10;
const FR_REPLACEALL: u32 = 0x20;
const FR_DIALOGTERM: u32 = 0x40;
const FR_MASK: u32 = 0x7f;
const FR_SHOWHELP: u32 = 0x80;
const FR_ENABLEHOOK: u32 = 0x100;
const FR_ENABLETEMPLATE: u32 = 0x200;
const FR_NOUPDOWN: u32 = 0x400;
const FR_NOMATCHCASE: u32 = 0x800;
const FR_NOWHOLEWORD: u32 = 0x1000;
const FR_ENABLETEMPLATEHANDLE: u32 = 0x2000;
const FR_HIDEUPDOWN: u32 = 0x4000;
const FR_HIDEMATCHCASE: u32 = 0x8000;
const FR_HIDEWHOLEWORD: u32 = 0x10000;

// Dialog control IDs in dlgs.h.
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const PSH1: i32 = 0x400;
const PSH2: i32 = 0x401;
const HELP: i32 = 0x40e;
const CHX1: i32 = 0x410;
const CHX2: i32 = 0x411;
const RAD1: i32 = 0x420;
const RAD2: i32 = 0x421;
const GRP1: i32 = 0x430;
const EDT1: i32 = 0x480;
const EDT2: i32 = 0x481;
const EN_CHANGE: u16 = 0x300;

#[repr(C)]
#[derive(Clone, Copy)]
struct FindReplace {
    size: u32,
    owner: HWND,
    instance: HINSTANCE,
    flags: u32,
    find: *mut u8,
    replace: *mut u8,
    find_len: u16,
    replace_len: u16,
    custom_data: LPARAM,
    hook: usize,
    template: *const u8,
}

const _: () = assert!(size_of::<FindReplace>() == 80);

// Build a standard DLGTEMPLATE using little-endian WORDs. Class ordinals
// and DWORD-aligned DLGITEMTEMPLATEs are parsed by USER32 just like a PE
// resource. Do not set WS_VISIBLE until WM_INITDIALOG has run the FR hook.
pub(super) fn dialog_template(
    caption: &str,
    width: u16,
    height: u16,
    controls: impl FnOnce(&mut dyn FnMut(i32, u16, u32, [u16; 4], &str)),
) -> Vec<u16> {
    let style = ws::POPUP | ws::CAPTION | ws::SYSMENU | 0xc0; // DS_MODALFRAME | DS_SETFONT
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0,
        36,
        24,
        width,
        height,
        0,
        0,
    ];
    words.extend(to_wide_z(caption));
    words.push(8);
    words.extend(to_wide_z("MS Shell Dlg"));
    let mut add = |id: i32, class: u16, style: u32, rect: [u16; 4], caption: &str| {
        if words.len() % 2 != 0 {
            words.push(0);
        }
        words[4] += 1;
        let style = style | ws::CHILD | ws::VISIBLE;
        words.extend([style as u16, (style >> 16) as u16, 0, 0]);
        words.extend(rect);
        words.extend([id as u16, 0xffff, class]);
        words.extend(to_wide_z(caption));
        words.push(0); // no creation data
    };
    controls(&mut add);
    words
}

fn standard_template(replace: bool) -> Vec<u16> {
    const BUTTON: u16 = 0x80;
    const EDIT: u16 = 0x81;
    const STATIC: u16 = 0x82;
    const TAB_GROUP: u32 = ws::GROUP | ws::TABSTOP;
    const EDIT_STYLE: u32 = TAB_GROUP | ws::BORDER | 0x80; // ES_AUTOHSCROLL
    dialog_template(
        if replace { "Replace" } else { "Find" },
        276,
        if replace { 94 } else { 62 },
        |add| {
            add(-1, STATIC, ws::GROUP, [4, 8, 52, 8], "Fi&nd What:");
            add(EDT1, EDIT, EDIT_STYLE, [57, 7, 148, 12], "");
            if replace {
                add(-1, STATIC, ws::GROUP, [4, 26, 52, 8], "Re&place With:");
                add(EDT2, EDIT, EDIT_STYLE, [57, 24, 148, 12], "");
            }
            let (x, y, w) = if replace { (5, 46, 120) } else { (4, 26, 140) };
            add(
                CHX1,
                BUTTON,
                TAB_GROUP | 3,
                [x, y, w, 12],
                "Match &Whole Word Only",
            );
            add(
                CHX2,
                BUTTON,
                ws::TABSTOP | 3,
                [x, y + 16, w, 12],
                "Match &Case",
            );
            if !replace {
                add(GRP1, BUTTON, 7, [147, 21, 58, 38], "Direction");
                add(RAD1, BUTTON, TAB_GROUP | 9, [151, 30, 48, 12], "&Up");
                add(RAD2, BUTTON, ws::TABSTOP | 9, [151, 44, 48, 12], "&Down");
            }
            add(IDOK, BUTTON, TAB_GROUP | 1, [212, 6, 60, 14], "&Find Next");
            if replace {
                add(PSH1, BUTTON, TAB_GROUP, [212, 24, 60, 14], "&Replace");
                add(PSH2, BUTTON, TAB_GROUP, [212, 42, 60, 14], "Replace &All");
            }
            let y = if replace { 60 } else { 24 };
            add(IDCANCEL, BUTTON, TAB_GROUP, [212, y, 60, 14], "Cancel");
            add(HELP, BUTTON, TAB_GROUP, [212, y + 18, 60, 14], "&Help");
        },
    )
}

// A modeless dialog outlives the API call. USER32 dispatches on the window's
// creating thread. Clone the Rc before invoking any hook, child, or owner
// since callbacks can create other dialogs or destroy this one synchronously.
struct State {
    original: *mut FindReplace,
    request: FindReplace,
    wide: bool,
    replace: bool,
    find_message: u32,
    help_message: u32,
    hwnd: Cell<HWND>,
    initial: Cell<Option<(Vec<u16>, Vec<u16>)>>,
    ready: Cell<bool>,
    closing: Cell<bool>,
}

thread_local! {
    static DIALOGS: RefCell<Vec<Rc<State>>> = const { RefCell::new(Vec::new()) };
}

fn forget(state: &State) {
    state.closing.set(true);
    DIALOGS.with(|dialogs| {
        dialogs
            .borrow_mut()
            .retain(|s| !std::ptr::eq(s.as_ref(), state))
    });
}

// A caller can replace DWLP_DLGPROC or subclass the entire window. USER32
// runs this teardown even when find_proc never sees the destroy messages.
fn cleanup(hwnd: usize) {
    let _ = DIALOGS.try_with(|dialogs| {
        dialogs.borrow_mut().retain(|s| {
            if s.hwnd.get() as usize == hwnd {
                s.closing.set(true);
                false
            } else {
                true
            }
        });
    });
}

unsafe fn read_field(ptr: *mut u8, cap: u16, wide: bool) -> Result<Vec<u16>, u32> {
    // Wine and Windows permit a zero wReplaceWithLen with a non-null buffer.
    // Do not read an unterminated string or write a terminator into zero bytes.
    let cap = usize::from(cap);
    let bytes = cap * if wide { 2 } else { 1 };
    if ptr.is_null()
        || (bytes != 0 && (!accessible(ptr, bytes, false) || !accessible(ptr, bytes, true)))
    {
        return Err(FRERR_BUFFERLENGTHZERO);
    }
    let mut units = if wide {
        read_wide_units_z(ptr.cast(), cap)
    } else {
        read_ansi_z(ptr, cap).encode_utf16().collect()
    };
    units.push(0);
    Ok(units)
}

// Return encoded bytes including the terminator. WM_SETTEXT can exceed
// EM_LIMITTEXT, and a UTF-8 character can need several ANSI buffer bytes.
unsafe fn encode_field(hwnd: HWND, id: i32, cap: u16, wide: bool) -> Vec<u8> {
    let cap = usize::from(cap);
    if cap == 0 {
        return Vec::new();
    }
    let mut units = vec![0u16; cap + 1];
    let n = dialog::GetDlgItemTextW(hwnd, id, units.as_mut_ptr(), units.len() as i32);
    units.truncate((n as usize).min(cap));
    if let Some(at) = units.iter().position(|&unit| unit == 0) {
        units.truncate(at);
    }
    if wide {
        if units.len() == cap {
            units.pop();
            if units.last().is_some_and(|c| (0xd800..=0xdbff).contains(c)) {
                units.pop();
            }
        }
        units.push(0);
        units.into_iter().flat_map(u16::to_le_bytes).collect()
    } else {
        let mut text = String::from_utf16_lossy(&units);
        let mut n = text.len().min(cap - 1);
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        text.truncate(n);
        text.push('\0');
        text.into_bytes()
    }
}

impl State {
    unsafe fn update_buttons(&self, hwnd: HWND) {
        let enabled = dialog::SendDlgItemMessageW(hwnd, EDT1, wm::GETTEXTLENGTH, 0, 0) > 0;
        for id in [IDOK, PSH1, PSH2] {
            if id == IDOK || self.replace {
                let item = dialog::GetDlgItem(hwnd, id);
                if !item.is_null() {
                    window::EnableWindow(item, enabled as BOOL);
                }
            }
        }
    }

    unsafe fn init(&self, hwnd: HWND, wp: WPARAM) {
        self.hwnd.set(hwnd);
        if !dialog::set_dialog_cleanup(hwnd as usize, cleanup) {
            self.closing.set(true);
            return;
        }
        let Some((find, replacement)) = self.initial.take() else {
            return;
        };
        let req = self.request;
        let field = |id, len: u16, text: &[u16]| {
            dialog::SendDlgItemMessageW(hwnd, id, wm::EM_LIMITTEXT, usize::from(len), 0);
            dialog::SetDlgItemTextW(hwnd, id, text.as_ptr());
        };
        field(EDT1, req.find_len, &find);
        if self.replace {
            field(EDT2, req.replace_len, &replacement);
        }
        self.update_buttons(hwnd);
        let flags = req.flags;
        let configure = |id, hide: u32, disable: u32| {
            let item = dialog::GetDlgItem(hwnd, id);
            if item.is_null() {
                return false;
            }
            if flags & hide != 0 {
                window::ShowWindow(item, 0); // SW_HIDE
            } else if flags & disable != 0 {
                window::EnableWindow(item, FALSE);
            } else {
                return true;
            }
            false
        };
        if flags & FR_SHOWHELP == 0 {
            let help = dialog::GetDlgItem(hwnd, HELP);
            if !help.is_null() {
                window::ShowWindow(help, 0);
            }
        }
        if !self.replace {
            for id in [RAD1, RAD2, GRP1] {
                if configure(id, FR_HIDEUPDOWN, FR_NOUPDOWN) && id != GRP1 {
                    let checked = (flags & FR_DOWN != 0) == (id == RAD2);
                    dialog::CheckDlgButton(hwnd, id, checked as u32);
                }
            }
        }
        for (id, hide, disable, check) in [
            (CHX1, FR_HIDEWHOLEWORD, FR_NOWHOLEWORD, FR_WHOLEWORD),
            (CHX2, FR_HIDEMATCHCASE, FR_NOMATCHCASE, FR_MATCHCASE),
        ] {
            if configure(id, hide, disable) {
                dialog::CheckDlgButton(hwnd, id, (flags & check != 0) as u32);
            }
        }
        if self.closing.get() {
            return;
        }
        self.ready.set(true);
        // Wine cites Microsoft Q96135 for the special WM_INITDIALOG case.
        // A hook that returns FALSE controls showing the dialog itself.
        if req.flags & FR_ENABLEHOOK != 0
            && user32::dispatch_wndproc(req.hook, hwnd, wm::INITDIALOG, wp, self.original as LPARAM)
                == 0
        {
            return;
        }
        if !self.closing.get() && window::IsWindow(hwnd) != FALSE {
            window::ShowWindow(hwnd, 1); // SW_SHOWNORMAL
            window::UpdateWindow(hwnd);
        }
    }

    unsafe fn choices(&self, hwnd: HWND) -> u32 {
        let mut choices = 0;
        if self.replace || dialog::IsDlgButtonChecked(hwnd, RAD2) == 1 {
            choices |= FR_DOWN;
        }
        if dialog::IsDlgButtonChecked(hwnd, CHX1) == 1 {
            choices |= FR_WHOLEWORD;
        }
        if dialog::IsDlgButtonChecked(hwnd, CHX2) == 1 {
            choices |= FR_MATCHCASE;
        }
        choices
    }

    unsafe fn publish(&self, hwnd: HWND, action: u32) {
        // Guard against a nested WM_CLOSE while querying subclassed controls.
        if action == FR_DIALOGTERM && self.closing.replace(true) {
            return;
        }
        let req = self.request;
        let mut find = Vec::new();
        let mut replacement = Vec::new();
        if matches!(action, FR_FINDNEXT | FR_REPLACE | FR_REPLACEALL) {
            find = encode_field(hwnd, EDT1, req.find_len, self.wide);
            if find.len() <= if self.wide { 2 } else { 1 } {
                return;
            }
            if action != FR_FINDNEXT {
                replacement = encode_field(hwnd, EDT2, req.replace_len, self.wide);
            }
        }
        let choices = self.choices(hwnd);
        // A subclassed EDIT or BUTTON can close the dialog during the reads.
        // No guest callbacks between checking the destinations and publishing.
        if (self.closing.get() && action != FR_DIALOGTERM) || window::IsWindow(hwnd) == FALSE {
            return;
        }
        let flags = addr_of_mut!((*self.original).flags);
        if !accessible(self.original, 1, false)
            || !accessible(flags, 1, true)
            || (!find.is_empty() && !accessible(req.find, find.len(), true))
            || (!replacement.is_empty() && !accessible(req.replace, replacement.len(), true))
        {
            return;
        }
        if !find.is_empty() {
            std::ptr::copy_nonoverlapping(find.as_ptr(), req.find, find.len());
        }
        if !replacement.is_empty() {
            std::ptr::copy_nonoverlapping(replacement.as_ptr(), req.replace, replacement.len());
        }
        flags.write_unaligned((flags.read_unaligned() & !FR_MASK) | choices | action);
        let (message, wp) = if action == 0 {
            (self.help_message, hwnd as WPARAM)
        } else {
            (self.find_message, 0)
        };
        SendMessageW(req.owner, message, wp, self.original as LPARAM);
        // FR_DIALOGTERM allows the owner to free all three buffers immediately.
    }

    unsafe fn command(&self, hwnd: HWND, id: i32, notification: u16) {
        if notification == EN_CHANGE && id == EDT1 {
            self.update_buttons(hwnd);
            return;
        }
        if notification != 0 {
            // BN_CLICKED
            return;
        }
        let action = match id {
            IDOK => FR_FINDNEXT,
            PSH1 if self.replace => FR_REPLACE,
            PSH2 if self.replace => FR_REPLACEALL,
            IDCANCEL => FR_DIALOGTERM,
            HELP => 0,
            _ => return,
        };
        self.publish(hwnd, action);
        if action == FR_DIALOGTERM && window::IsWindow(hwnd) != FALSE {
            window::DestroyWindow(hwnd);
        }
    }
}

unsafe extern "win64" fn find_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if hwnd.is_null() || !user32::misc::can_invoke_guest_hooks_on_this_thread() {
        return 0;
    }
    let state = DIALOGS.with(|dialogs| {
        dialogs
            .borrow()
            .iter()
            .rev()
            .find(|s| {
                if msg == wm::INITDIALOG {
                    s.hwnd.get().is_null() && s.original as LPARAM == lp
                } else {
                    s.hwnd.get() == hwnd
                }
            })
            .cloned()
    });
    let Some(state) = state else { return 0 };
    if msg == wm::INITDIALOG {
        state.init(hwnd, wp);
        return 1;
    }
    let destroying = matches!(msg, wm::DESTROY | wm::NCDESTROY);
    if destroying {
        forget(&state);
    }
    if !state.ready.get() {
        return 0;
    }
    if state.closing.get() && matches!(msg, wm::COMMAND | wm::CLOSE) {
        return 1;
    }
    if state.request.flags & FR_ENABLEHOOK != 0 {
        let handled = user32::dispatch_wndproc(state.request.hook, hwnd, msg, wp, lp);
        if handled != 0 {
            return handled;
        }
    }
    if state.closing.get() {
        return 0;
    }
    match msg {
        wm::COMMAND => state.command(hwnd, wp as u16 as i32, (wp >> 16) as u16),
        wm::CLOSE => state.command(hwnd, IDCANCEL, 0),
        _ => return 0,
    }
    1
}

unsafe fn create_dialog(state: &State, proc: usize) -> Result<HWND, u32> {
    let req = state.request;
    let create = |instance, ptr, size| {
        dialog::create_modeless_dialog(
            instance,
            ptr,
            size,
            req.owner,
            proc,
            state.original as LPARAM,
        )
    };
    let module = crate::try_loader()
        .and_then(|loader| loader.get_module_handle(Some("comdlg32.dll")))
        .unwrap_or(0) as HINSTANCE;
    let hwnd = if req.flags & FR_ENABLETEMPLATEHANDLE != 0 {
        // A memory template takes priority over a named resource. Keep a
        // movable HGLOBAL locked until USER32 has consumed its creation data.
        let handle = req.instance;
        if memory::is_global_handle(handle) {
            let data = memory::GlobalLock(handle);
            if data.is_null() {
                return Err(CDERR_LOCKRESFAILURE);
            }
            let hwnd = create(module, data.cast(), memory::GlobalSize(handle));
            memory::GlobalUnlock(handle);
            hwnd
        } else {
            // LoadResource returns a fixed image pointer, not a heap object.
            // USER32's cursor checks every requested guest span as it parses.
            let data = module::LockResource(handle);
            let start = data as usize;
            let end = memory::accessible_host_end(start, false).ok_or(CDERR_LOCKRESFAILURE)?;
            create(module, data.cast(), end - start)
        }
    } else if req.flags & FR_ENABLETEMPLATE != 0 {
        if req.template.is_null() || (req.instance.is_null() && crate::try_loader().is_none()) {
            return Err(CDERR_FINDRESFAILURE);
        }
        let resource = if state.wide {
            module::FindResourceW(req.instance, req.template.cast(), 5usize as LPCWSTR)
        } else {
            module::FindResourceA(req.instance, req.template.cast(), 5usize as LPCSTR)
        };
        if resource.is_null() {
            return Err(CDERR_FINDRESFAILURE);
        }
        let size = module::SizeofResource(req.instance, resource) as usize;
        let loaded = module::LoadResource(req.instance, resource);
        if loaded.is_null() {
            return Err(CDERR_LOADRESFAILURE);
        }
        let data = module::LockResource(loaded);
        if data.is_null() {
            return Err(CDERR_LOCKRESFAILURE);
        }
        create(req.instance, data.cast(), size)
    } else {
        let template = standard_template(state.replace);
        create(module, template.as_ptr().cast(), template.len() * 2)
    };
    if hwnd.is_null() || state.hwnd.get() != hwnd || state.closing.get() {
        if !hwnd.is_null() && window::IsWindow(hwnd) != FALSE {
            window::DestroyWindow(hwnd);
        }
        return Err(CDERR_DIALOGFAILURE);
    }
    Ok(hwnd)
}

unsafe fn open(original: *mut FindReplace, wide: bool, replace: bool) -> Result<HWND, u32> {
    if !accessible(original.cast::<u32>(), 1, false) {
        return Err(CDERR_INITIALIZATION);
    }
    if original.cast::<u32>().read_unaligned() as usize != size_of::<FindReplace>() {
        return Err(CDERR_STRUCTSIZE);
    }
    if !accessible(original, 1, false) || !accessible(addr_of_mut!((*original).flags), 1, true) {
        return Err(CDERR_INITIALIZATION);
    }
    let req = original.read_unaligned();
    if window::IsWindow(req.owner) == FALSE {
        return Err(CDERR_DIALOGFAILURE);
    }
    if req.find_len == 0 {
        return Err(FRERR_BUFFERLENGTHZERO);
    }
    let find = read_field(req.find, req.find_len, wide)?;
    let replacement = if replace {
        read_field(req.replace, req.replace_len, wide)?
    } else {
        Vec::new()
    };
    let find_message = RegisterWindowMessageW(to_wide_z("commdlg_FindReplace").as_ptr());
    let help_message = RegisterWindowMessageW(to_wide_z("commdlg_help").as_ptr());
    if find_message == 0 || help_message == 0 {
        return Err(CDERR_REGISTERMSGFAIL);
    }
    let proc = user32::register_typed_host_wndproc(find_proc);
    if req.flags & FR_ENABLEHOOK != 0
        && (req.hook == 0
            || req.hook == proc
            || !dialog::valid_dialog_proc(req.hook)
            || !user32::misc::can_invoke_guest_hooks_on_this_thread())
    {
        return Err(CDERR_NOHOOK);
    }
    if req.flags & FR_ENABLETEMPLATEHANDLE != 0 && req.instance.is_null() {
        return Err(CDERR_NOHINSTANCE);
    }
    let state = Rc::new(State {
        original,
        request: req,
        wide,
        replace,
        find_message,
        help_message,
        hwnd: Cell::new(null_mut()),
        initial: Cell::new(Some((find, replacement))),
        ready: Cell::new(false),
        closing: Cell::new(false),
    });
    DIALOGS.with(|dialogs| dialogs.borrow_mut().push(state.clone()));
    let result = create_dialog(&state, proc);
    if result.is_err() {
        forget(&state);
    }
    result
}

unsafe fn show(ptr: *mut u8, wide: bool, replace: bool) -> HWND {
    super::LAST_COMMDLG_ERR.set(0);
    match open(ptr.cast(), wide, replace) {
        Ok(hwnd) => hwnd,
        Err(error) => {
            super::LAST_COMMDLG_ERR.set(error);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn FindTextA(ptr: *mut u8) -> HWND {
    show(ptr, false, false)
}

pub unsafe extern "win64" fn FindTextW(ptr: *mut u8) -> HWND {
    show(ptr, true, false)
}

pub unsafe extern "win64" fn ReplaceTextA(ptr: *mut u8) -> HWND {
    show(ptr, false, true)
}

pub unsafe extern "win64" fn ReplaceTextW(ptr: *mut u8) -> HWND {
    show(ptr, true, true)
}

#[cfg(test)]
mod tests {
    use super::super::CommDlgExtendedError;
    use super::*;
    use std::mem::offset_of;

    type Entry = unsafe extern "win64" fn(*mut u8) -> HWND;
    type Event = (u32, WPARAM, LPARAM, u32);

    thread_local! {
        static INIT: Cell<(usize, LPARAM)> = const { Cell::new((0, 0)) };
        static VETO_FIND: Cell<bool> = const { Cell::new(false) };
        static REENTER: Cell<usize> = const { Cell::new(0) };
        static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn hook(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if message == wm::INITDIALOG {
            INIT.set((hwnd as usize, lp));
            return 0; // Keep the modeless dialog invisible.
        }
        (message == wm::COMMAND && wp == IDOK as usize && VETO_FIND.replace(false)) as LRESULT
    }

    unsafe extern "win64" fn receiver(_: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if message >= 0xc000 && lp != 0 {
            let flags = (lp as *const FindReplace).read_unaligned().flags;
            EVENTS.with(|events| events.borrow_mut().push((message, wp, lp, flags)));
            if flags & FR_DIALOGTERM != 0 {
                let nested = REENTER.replace(0);
                if nested != 0 {
                    SendMessageW(nested as HWND, wm::CLOSE, 0, 0);
                }
            }
        }
        0
    }

    fn events() -> Vec<Event> {
        EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
    }

    struct Hidden(HWND);
    impl Drop for Hidden {
        fn drop(&mut self) {
            unsafe {
                if window::IsWindow(self.0) != FALSE {
                    window::DestroyWindow(self.0);
                }
            }
        }
    }

    fn run(test: impl FnOnce(HWND) + Send + 'static) {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(move || {
            let proc = user32::register_typed_host_wndproc(receiver);
            let owner =
                Hidden(
                    window::create_virtual_dialog_hwnd("FindDialogTestOwner", "", 0, proc) as HWND,
                );
            test(owner.0);
            DIALOGS.with(|dialogs| assert!(dialogs.borrow().is_empty()));
        })
        .join()
        .unwrap();
    }

    fn request(owner: HWND) -> FindReplace {
        FindReplace {
            size: size_of::<FindReplace>() as u32,
            owner,
            instance: null_mut(),
            flags: FR_ENABLEHOOK,
            find: null_mut(),
            replace: null_mut(),
            find_len: 0,
            replace_len: 0,
            custom_data: 0x1234_5678_9abc_def0,
            hook: user32::register_typed_host_wndproc(hook),
            template: std::ptr::null(),
        }
    }

    unsafe fn assert_hidden(hwnd: HWND, original: *mut FindReplace) -> Hidden {
        assert!(
            !hwnd.is_null(),
            "extended error {:#x}",
            CommDlgExtendedError()
        );
        assert_eq!(INIT.get(), (hwnd as usize, original as LPARAM));
        assert_eq!(window::IsWindowVisible(hwnd), FALSE);
        assert_eq!(CommDlgExtendedError(), 0);
        Hidden(hwnd)
    }

    #[test]
    fn wine_parameter_failures_preserve_the_thread_local_extended_error() {
        assert_eq!(offset_of!(FindReplace, flags), 24);
        assert_eq!(offset_of!(FindReplace, find), 32);
        assert_eq!(offset_of!(FindReplace, find_len), 48);
        assert_eq!(offset_of!(FindReplace, custom_data), 56);
        assert_eq!(offset_of!(FindReplace, hook), 64);
        assert_eq!(offset_of!(FindReplace, template), 72);
        let previous = unsafe { CommDlgExtendedError() };
        run(|owner| unsafe {
            for (name, entry) in [
                ("FindTextA", FindTextA as Entry),
                ("FindTextW", FindTextW),
                ("ReplaceTextA", ReplaceTextA),
                ("ReplaceTextW", ReplaceTextW),
            ] {
                let address = crate::lookup("comdlg32.dll", name).unwrap();
                assert_eq!(address, entry as *const ());
                let invoke: Entry = std::mem::transmute(address);
                assert!(invoke(null_mut()).is_null());
                assert_eq!(CommDlgExtendedError(), CDERR_INITIALIZATION);
                let short = crate::heap::alloc(4, false).cast::<u32>();
                assert!(!short.is_null());
                short.write_unaligned(size_of::<FindReplace>() as u32);
                assert!(invoke(short.cast()).is_null());
                assert_eq!(CommDlgExtendedError(), CDERR_INITIALIZATION);
                assert!(crate::heap::free(short.cast()));
                let fail = |req: FindReplace, error| {
                    let mut bytes = [0u8; 82];
                    let odd = bytes.as_mut_ptr().add(1).cast::<FindReplace>();
                    odd.write_unaligned(req);
                    assert!(invoke(odd.cast()).is_null());
                    assert_eq!(CommDlgExtendedError(), error);
                };
                let mut req = request(null_mut());
                fail(FindReplace { size: 78, ..req }, CDERR_STRUCTSIZE);
                fail(req, CDERR_DIALOGFAILURE);
                req.owner = owner;
                fail(req, FRERR_BUFFERLENGTHZERO);
                req.find_len = 4;
                fail(req, FRERR_BUFFERLENGTHZERO);
                let mut search = [0u16; 4];
                req.find = search.as_mut_ptr().cast();
                if name.starts_with("Replace") {
                    fail(req, FRERR_BUFFERLENGTHZERO);
                }
                let mut replacement = [0u16; 4];
                req.replace = replacement.as_mut_ptr().cast();
                fail(FindReplace { hook: 0, ..req }, CDERR_NOHOOK);
                fail(FindReplace { hook: 1, ..req }, CDERR_NOHOOK);
                req.flags |= FR_ENABLETEMPLATE;
                fail(req, CDERR_FINDRESFAILURE);
                req.flags |= FR_ENABLETEMPLATEHANDLE;
                fail(req, CDERR_NOHINSTANCE);
                req.instance = memory::GlobalAlloc(0x42, 8);
                assert!(!req.instance.is_null());
                fail(req, CDERR_DIALOGFAILURE);
                assert!(memory::GlobalFree(req.instance).is_null());
            }
        });
        assert_eq!(unsafe { CommDlgExtendedError() }, previous);
    }

    #[test]
    fn modeless_state_released_on_replaced_proc_and_destroy_during_init() {
        unsafe extern "win64" fn destroy_init(
            hwnd: HWND,
            msg: u32,
            _: WPARAM,
            _: LPARAM,
        ) -> LRESULT {
            if msg == wm::INITDIALOG {
                window::DestroyWindow(hwnd);
            }
            0
        }

        run(|owner| unsafe {
            let mut search = [0u16; 8];
            let mut req = request(owner);
            req.find_len = search.len() as u16;
            req.find = search.as_mut_ptr().cast();
            let p = &mut req as *mut FindReplace;
            let dlg = assert_hidden(FindTextW(p.cast()), p);
            assert_ne!(window::SetWindowLongPtrW(dlg.0, dialog::DWLP_DLGPROC, 0), 0);
            drop(dlg);
            DIALOGS.with(|dialogs| assert!(dialogs.borrow().is_empty()));
            req.hook = user32::register_typed_host_wndproc(destroy_init);
            assert!(FindTextW((&mut req as *mut FindReplace).cast()).is_null());
            assert_eq!(CommDlgExtendedError(), CDERR_DIALOGFAILURE);
            assert!(events().is_empty());
        });
    }

    #[test]
    fn ansi_find_hook_can_veto_a_command_and_owner_receives_the_original_pointer() {
        run(|owner| unsafe {
            let mut search = *b"~abc\0...~";
            let mut bytes = [0xa5u8; 82];
            let p = bytes.as_mut_ptr().add(1).cast::<FindReplace>();
            let mut req = request(owner);
            req.find = search.as_mut_ptr().add(1);
            req.find_len = 7;
            req.flags |= FR_SHOWHELP | FR_DOWN | FR_MATCHCASE;
            p.write_unaligned(req);
            let dlg = assert_hidden(FindTextA(p.cast()), p);
            let hwnd = dlg.0;
            let ok = dialog::GetDlgItem(hwnd, IDOK);
            assert!(!ok.is_null());
            assert!(dialog::GetDlgItem(hwnd, EDT2).is_null());
            assert_eq!(
                dialog::SendDlgItemMessageW(hwnd, EDT1, wm::EM_GETLIMITTEXT, 0, 0),
                7
            );
            assert_eq!(dialog::IsDlgButtonChecked(hwnd, RAD2), 1);
            assert_eq!(dialog::IsDlgButtonChecked(hwnd, CHX2), 1);
            assert_eq!(window::IsWindowEnabled(ok), TRUE);
            dialog::SetDlgItemTextW(hwnd, EDT1, to_wide_z("").as_ptr());
            assert_eq!(window::IsWindowEnabled(ok), FALSE);
            SendMessageW(hwnd, wm::COMMAND, IDOK as WPARAM, 0);
            assert!(events().is_empty());
            dialog::SetDlgItemTextW(hwnd, EDT1, to_wide_z("éééé").as_ptr());
            assert_eq!(window::IsWindowEnabled(ok), TRUE);
            dialog::CheckRadioButton(hwnd, RAD1, RAD2, RAD1);
            dialog::CheckDlgButton(hwnd, CHX1, 1);
            VETO_FIND.set(true);
            SendMessageW(hwnd, wm::COMMAND, IDOK as WPARAM, 0);
            assert!(events().is_empty());
            assert_eq!(search, *b"~abc\0...~");
            SendMessageW(hwnd, wm::COMMAND, IDOK as WPARAM, 0);
            assert_eq!(&search[1..7], "ééé".as_bytes());
            assert_eq!(search[7..], [0, b'~']);
            assert_eq!(search[0], b'~');
            SendMessageW(hwnd, wm::COMMAND, HELP as WPARAM, 0);
            REENTER.set(hwnd as usize);
            SendMessageW(hwnd, wm::CLOSE, 0, 0);
            assert_eq!(window::IsWindow(hwnd), FALSE);
            let find = RegisterWindowMessageW(to_wide_z("commdlg_FindReplace").as_ptr());
            let help = RegisterWindowMessageW(to_wide_z("commdlg_help").as_ptr());
            let flags = FR_ENABLEHOOK | FR_SHOWHELP | FR_WHOLEWORD | FR_MATCHCASE;
            assert_eq!(
                events(),
                vec![
                    (find, 0, p as LPARAM, flags | FR_FINDNEXT),
                    (help, hwnd as WPARAM, p as LPARAM, flags),
                    (find, 0, p as LPARAM, flags | FR_DIALOGTERM),
                ]
            );
            assert_eq!(p.read_unaligned().custom_data, req.custom_data);
            assert_eq!((bytes[0], bytes[81]), (0xa5, 0xa5));
        });
    }

    #[test]
    fn wide_replace_tracks_options_and_never_tears_an_unaligned_surrogate_pair() {
        run(|owner| unsafe {
            let mut search = [0xa5u8; 12];
            let mut replacement = [0xa5u8; 12];
            let mut req = request(owner);
            req.flags |= FR_HIDEWHOLEWORD | FR_NOMATCHCASE;
            req.find = search.as_mut_ptr().add(1);
            req.replace = replacement.as_mut_ptr().add(1);
            req.find_len = 5;
            req.replace_len = 5;
            req.find.cast::<u16>().write_unaligned(0);
            req.replace.cast::<u16>().write_unaligned(0);
            let p = &mut req as *mut FindReplace;
            let dlg = assert_hidden(ReplaceTextW(p.cast()), p);
            let hwnd = dlg.0;
            for id in [IDOK, PSH1, PSH2, CHX2] {
                assert_eq!(window::IsWindowEnabled(dialog::GetDlgItem(hwnd, id)), FALSE);
            }
            for id in [HELP, CHX1] {
                let child = dialog::GetDlgItem(hwnd, id);
                assert!(!window::get(child as usize).unwrap().data().visible);
            }
            dialog::SetDlgItemTextW(hwnd, EDT1, to_wide_z("abc😀z").as_ptr());
            dialog::SetDlgItemTextW(hwnd, EDT2, to_wide_z("漢字λ").as_ptr());
            assert_eq!(
                window::IsWindowEnabled(dialog::GetDlgItem(hwnd, PSH2)),
                TRUE
            );
            SendMessageW(hwnd, wm::COMMAND, IDOK as WPARAM, 0);
            assert_eq!(read_wide_units_z(req.find.cast(), 5), [97, 98, 99]);
            assert!(read_wide_units_z(req.replace.cast(), 5).is_empty());
            SendMessageW(hwnd, wm::COMMAND, PSH1 as WPARAM, 0);
            assert_eq!(
                String::from_utf16_lossy(&read_wide_units_z(req.replace.cast(), 5)),
                "漢字λ"
            );
            dialog::SetDlgItemTextW(hwnd, EDT2, to_wide_z("").as_ptr());
            SendMessageW(hwnd, wm::COMMAND, PSH2 as WPARAM, 0);
            assert!(read_wide_units_z(req.replace.cast(), 5).is_empty());
            SendMessageW(hwnd, wm::COMMAND, IDCANCEL as WPARAM, 0);
            assert_eq!(window::IsWindow(hwnd), FALSE);
            let messages = events();
            assert_eq!(messages.len(), 4);
            for ((_, wp, lp, flags), action) in
                messages
                    .into_iter()
                    .zip([FR_FINDNEXT, FR_REPLACE, FR_REPLACEALL, FR_DIALOGTERM])
            {
                assert_eq!(wp, 0);
                assert_eq!(lp, p as LPARAM);
                assert_eq!(
                    flags,
                    FR_ENABLEHOOK | FR_HIDEWHOLEWORD | FR_NOMATCHCASE | FR_DOWN | action
                );
            }
            assert_eq!(
                (search[0], search[11], replacement[0], replacement[11]),
                (0xa5, 0xa5, 0xa5, 0xa5)
            );
        });
    }

    #[test]
    fn movable_template_and_zero_length_replace_coexist_with_an_independent_find() {
        run(|owner| unsafe {
            let template = standard_template(true);
            let bytes = template.len() * 2;
            let handle = memory::GlobalAlloc(0x42, bytes);
            assert!(!handle.is_null());
            let data = memory::GlobalLock(handle);
            assert!(!data.is_null());
            std::ptr::copy_nonoverlapping(template.as_ptr().cast::<u8>(), data.cast(), bytes);
            memory::GlobalUnlock(handle);
            let mut search = *b"a\0";
            let mut untouched = 0x5au8;
            let mut req = request(owner);
            req.flags |= FR_ENABLETEMPLATEHANDLE | FR_ENABLETEMPLATE;
            req.instance = handle;
            req.find = search.as_mut_ptr();
            req.find_len = 2;
            req.replace = &mut untouched;
            req.replace_len = 0;
            let p = &mut req as *mut FindReplace;
            let first = assert_hidden(ReplaceTextA(p.cast()), p);
            assert!(memory::GlobalFree(handle).is_null());
            let mut wide = to_wide_z("second");
            let mut other = request(owner);
            other.find = wide.as_mut_ptr().cast();
            other.find_len = wide.len() as u16;
            let q = &mut other as *mut FindReplace;
            let second = assert_hidden(FindTextW(q.cast()), q);
            DIALOGS.with(|dialogs| assert_eq!(dialogs.borrow().len(), 2));
            window::DestroyWindow(second.0);
            assert!(events().is_empty());
            DIALOGS.with(|dialogs| assert_eq!(dialogs.borrow().len(), 1));
            dialog::SetDlgItemTextW(first.0, EDT2, to_wide_z("ignored").as_ptr());
            SendMessageW(first.0, wm::COMMAND, PSH2 as WPARAM, 0);
            assert_eq!(untouched, 0x5a);
            assert_eq!(req.flags & FR_MASK, FR_DOWN | FR_REPLACEALL);
            assert_eq!(events().len(), 1);
            SendMessageW(first.0, wm::CLOSE, 0, 0);
            assert_eq!(events().len(), 1);
        });
    }
}
