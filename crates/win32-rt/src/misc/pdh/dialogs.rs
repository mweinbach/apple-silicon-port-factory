//! PDH interactive counter browser, data source selector, and Visual Basic
//! browse-list wrappers built on the runtime's real USER32 dialog path
//! (`DialogBoxIndirectParamW` interactively; `CreateDialogIndirectParamW` with
//! `WM_ENTERIDLE` / `WH_CALLWNDPROC` / `PeekMessageW` in headless sessions so
//! callers can drive real dialog controls without hanging or fabricating UI).
//!
//! Public C ABI and struct layouts follow Windows SDK `pdh.h` / `pdhmsg.h`
//! (`PDH_BROWSE_DLG_CONFIG_{A,W,HA,HW}`, `PdhBrowseCounters{A,W,HA,HW}`,
//! `PdhSelectDataSource{A,W}`) and Microsoft Learn Visual Basic PDH references
//! (`PdhVbCreateCounterPathList`, `PdhVbGetCounterPathFromList`,
//! `PdhVbGetOneCounterPath`, corroborated by mingw-w64 `lib32/pdh.def`).

use super::paths::{self, Unit};
use super::sources::{self, Source};
use super::*;
use crate::strings::to_wide_z;
use crate::user32::{
    self, controls, dialog, input,
    message::{self, SendMessageW},
    window, wm, ws, LPARAM, MSG, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const PDH_RETRY: i32 = 0x8000_07D4u32 as i32;
const PDH_DIALOG_CANCELLED: i32 = 0x8000_07D9u32 as i32;
const PDH_NO_DIALOG_DATA: i32 = 0xC000_0BC7u32 as i32;

const PDH_FLAGS_FILE_BROWSER_ONLY: u32 = 0x0000_0001;

// PDH_BROWSE_DLG_CONFIG bitfields (offset 0, u32)
const FLAG_INCLUDE_INSTANCE_INDEX: u32 = 1 << 0;
const FLAG_SINGLE_COUNTER_PER_DIALOG: u32 = 1 << 2;
const FLAG_LOCAL_COUNTERS_ONLY: u32 = 1 << 3;
const FLAG_WILDCARD_INSTANCES: u32 = 1 << 4;
const FLAG_INITIALIZE_PATH: u32 = 1 << 6;
const FLAG_DISABLE_MACHINE_SELECTION: u32 = 1 << 7;
const FLAG_SHOW_OBJECT_BROWSER: u32 = 1 << 9;

// Standard Win32 dialog control IDs & messages
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDC_PDH_MACHINE: i32 = 1001;
const IDC_PDH_OBJECTS: i32 = 1002;
const IDC_PDH_COUNTERS: i32 = 1003;
const IDC_PDH_INSTANCES: i32 = 1004;
const IDC_PDH_PATH: i32 = 1005;
const IDC_PDH_ADD: i32 = 1006;

const IDC_DS_REALTIME: i32 = 1101;
const IDC_DS_LOGFILE: i32 = 1102;
const IDC_DS_PATH: i32 = 1103;

const WM_ENTERIDLE: u32 = 0x0121;
const MSGF_DIALOGBOX: WPARAM = 0;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018A;
const LBN_SELCHANGE: u16 = 1;
const LBS_NOTIFY: u32 = 0x0001;

const DS_MODALFRAME: u32 = 0x0080;
const MAX_PATH_CHARS: usize = 2048;
const MAX_CALLBACK_RETRIES: usize = 16;

// Process-global list populated by PdhVbCreateCounterPathList and queried via
// PdhVbGetCounterPathFromList (matches Windows PDH VB session semantics).
fn vb_path_list() -> &'static Mutex<Vec<String>> {
    static LIST: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    LIST.get_or_init(|| Mutex::new(Vec::new()))
}

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

struct Layout {
    data: Vec<u8>,
    count: u16,
}

impl Layout {
    fn new(title: &str, width: u16, height: u16) -> Self {
        let mut layout = Self {
            data: Vec::new(),
            count: 0,
        };
        layout.data.extend(
            (ws::POPUP | ws::CAPTION | ws::SYSMENU | ws::VISIBLE | DS_MODALFRAME).to_le_bytes(),
        );
        layout.data.extend(0u32.to_le_bytes());
        layout.words(&[0, 32, 28, width, height, 0, 0]);
        layout.words(&to_wide_z(title));
        layout
    }

    fn words(&mut self, v: &[u16]) {
        self.data.extend(v.iter().flat_map(|u| u.to_le_bytes()));
    }

    fn control(&mut self, class: u16, id: i32, style: u32, rect: [u16; 4], text: &str) {
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        self.data
            .extend((ws::CHILD | ws::VISIBLE | style).to_le_bytes());
        self.data.extend(0u32.to_le_bytes());
        self.words(&rect);
        self.words(&[id as u16, 0xFFFF, class]);
        self.words(&to_wide_z(text));
        self.words(&[0]);
        self.count += 1;
        self.data[8..10].copy_from_slice(&self.count.to_le_bytes());
    }

    fn label(&mut self, id: i32, rect: [u16; 4], text: &str) {
        self.control(0x0082, id, 0, rect, text);
    }

    fn edit(&mut self, id: i32, rect: [u16; 4], text: &str) {
        self.control(
            0x0081,
            id,
            ws::TABSTOP | ws::BORDER | controls::ES_AUTOHSCROLL,
            rect,
            text,
        );
    }

    fn listbox(&mut self, id: i32, rect: [u16; 4]) {
        self.control(
            0x0083,
            id,
            ws::TABSTOP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY,
            rect,
            "",
        );
    }

    fn button(&mut self, id: i32, rect: [u16; 4], text: &str) {
        self.control(
            0x0080,
            id,
            ws::TABSTOP
                | if id == IDOK {
                    controls::BS_DEFPUSHBUTTON
                } else {
                    0
                },
            rect,
            text,
        );
    }

    fn radio(&mut self, id: i32, rect: [u16; 4], text: &str, group: bool) {
        self.control(
            0x0080,
            id,
            ws::TABSTOP
                | controls::BS_AUTORADIOBUTTON
                | if group { ws::GROUP } else { 0 },
            rect,
            text,
        );
    }
}

unsafe fn set_dlg_text(hwnd: HWND, id: i32, text: &str) {
    dialog::SetDlgItemTextW(hwnd, id, to_wide_z(text).as_ptr());
}

unsafe fn get_dlg_text(hwnd: HWND, id: i32, limit: usize) -> Option<String> {
    let child = dialog::GetDlgItem(hwnd, id);
    if child.is_null() {
        return None;
    }
    let len = usize::try_from(window::GetWindowTextLengthW(child)).ok()?;
    if len >= limit {
        return None;
    }
    let mut buf = vec![0u16; len + 1];
    let n = dialog::GetDlgItemTextW(hwnd, id, buf.as_mut_ptr(), buf.len() as i32);
    if n as usize != len {
        return None;
    }
    String::from_utf16(&buf[..len]).ok()
}

unsafe fn lb_populate(hwnd: HWND, id: i32, items: &[String]) {
    let lb = dialog::GetDlgItem(hwnd, id);
    if lb.is_null() {
        return;
    }
    SendMessageW(lb, LB_RESETCONTENT, 0, 0);
    for item in items {
        let w = to_wide_z(item);
        SendMessageW(lb, LB_ADDSTRING, 0, w.as_ptr() as LPARAM);
    }
    if !items.is_empty() {
        SendMessageW(lb, LB_SETCURSEL, 0, 0);
    }
}

unsafe fn lb_selected(hwnd: HWND, id: i32) -> Option<String> {
    let lb = dialog::GetDlgItem(hwnd, id);
    if lb.is_null() {
        return None;
    }
    let idx = SendMessageW(lb, LB_GETCURSEL, 0, 0);
    if idx < 0 {
        return None;
    }
    let len = SendMessageW(lb, LB_GETTEXTLEN, idx as WPARAM, 0);
    if len <= 0 || len as usize >= MAX_PATH_CHARS {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    let got = SendMessageW(lb, LB_GETTEXT, idx as WPARAM, buf.as_mut_ptr() as LPARAM);
    if got <= 0 {
        return None;
    }
    let count = (got as usize).min(len as usize);
    String::from_utf16(&buf[..count]).ok()
}

trait DialogHandler {
    unsafe fn message(&self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool;
    fn ended(&self) -> bool;
}

struct ActiveSession {
    hwnd: Cell<usize>,
    handler: Rc<dyn DialogHandler>,
}

thread_local! {
    static ACTIVE: RefCell<Vec<Rc<ActiveSession>>> = const { RefCell::new(Vec::new()) };
}

struct SessionGuard(Rc<ActiveSession>);
impl Drop for SessionGuard {
    fn drop(&mut self) {
        ACTIVE.with(|stack| stack.borrow_mut().retain(|s| !Rc::ptr_eq(s, &self.0)));
    }
}

unsafe extern "win64" fn pdh_dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    let session = ACTIVE.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            if lp <= 0 || lp as usize != list.len() {
                return None;
            }
            let last = list.last()?;
            if last.hwnd.get() != 0 {
                return None;
            }
            last.hwnd.set(hwnd as usize);
            Some(last.clone())
        } else {
            list.iter()
                .rev()
                .find(|s| s.hwnd.get() == hwnd as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };
    session.handler.message(hwnd, msg, wp, lp) as isize
}

/// Runs a real Win32 USER32 dialog. Interactively uses `DialogBoxIndirectParamW`.
/// Headless uses `CreateDialogIndirectParamW` (triggering `WM_INITDIALOG` and
/// `WM_SHOWWINDOW` for `WH_CALLWNDPROC`), sends standard `WM_ENTERIDLE` to any
/// owner window, drains posted dialog messages, and never strands the thread.
unsafe fn run_dialog(owner: HWND, layout: Layout, handler: Rc<dyn DialogHandler>) -> bool {
    let guard = SessionGuard(Rc::new(ActiveSession {
        hwnd: Cell::new(0),
        handler: handler.clone(),
    }));
    let token = ACTIVE.with(|stack| {
        let mut list = stack.borrow_mut();
        list.push(guard.0.clone());
        list.len() as LPARAM
    });
    let proc = user32::register_typed_host_wndproc(pdh_dialog_proc);
    if interactive() {
        return dialog::DialogBoxIndirectParamW(NULL, layout.data.as_ptr(), owner, proc, token)
            >= 0;
    }
    let previous = input::GetFocus();
    let hdlg = dialog::CreateDialogIndirectParamW(NULL, layout.data.as_ptr(), owner, proc, token);
    if hdlg.is_null() {
        return false;
    }
    if !handler.ended() && !owner.is_null() && window::exists(owner as usize) {
        SendMessageW(owner, WM_ENTERIDLE, MSGF_DIALOGBOX, hdlg as LPARAM);
    }
    let mut msg = MSG::default();
    for _ in 0..64 {
        if handler.ended() || !window::exists(hdlg as usize) {
            break;
        }
        if message::PeekMessageW(&mut msg, hdlg, 0, 0, 1) == FALSE {
            break;
        }
        if msg.message == wm::QUIT {
            message::PostQuitMessage(msg.wparam as i32);
            break;
        }
        if dialog::IsDialogMessageW(hdlg, &mut msg) == FALSE {
            message::DispatchMessageW(&msg);
        }
    }
    if window::exists(hdlg as usize) {
        window::DestroyWindow(hdlg);
    }
    if !previous.is_null() && window::exists(previous as usize) {
        input::SetFocus(previous);
    }
    true
}

fn browse_layout(title: &str) -> Layout {
    let mut layout = Layout::new(title, 340, 240);
    layout.label(1010, [10, 8, 60, 12], "Computer:");
    layout.edit(IDC_PDH_MACHINE, [74, 6, 256, 15], "");
    layout.label(1011, [10, 26, 150, 12], "Performance object:");
    layout.listbox(IDC_PDH_OBJECTS, [10, 40, 155, 68]);
    layout.label(1012, [175, 26, 155, 12], "Instances:");
    layout.listbox(IDC_PDH_INSTANCES, [175, 40, 155, 68]);
    layout.label(1013, [10, 112, 320, 12], "Counters:");
    layout.listbox(IDC_PDH_COUNTERS, [10, 126, 320, 52]);
    layout.label(1014, [10, 182, 320, 12], "Counter path:");
    layout.edit(IDC_PDH_PATH, [10, 196, 320, 15], "");
    layout.button(IDC_PDH_ADD, [154, 217, 54, 16], "&Add");
    layout.button(IDOK, [214, 217, 54, 16], "OK");
    layout.button(IDCANCEL, [274, 217, 56, 16], "Cancel");
    layout
}

fn format_path_units<T: Unit>(paths: &[String], single: bool) -> Vec<T> {
    let mut out = Vec::new();
    if single {
        if let Some(first) = paths.first() {
            out.extend(T::terminated(first));
        } else {
            out.extend(T::terminated(""));
        }
    } else {
        for p in paths {
            out.extend(T::terminated(p));
        }
        if out.is_empty() {
            out.extend(T::terminated(""));
        }
        out.extend(T::terminated(""));
    }
    out
}

unsafe fn write_browse_buffer<T: Unit>(
    buf: *mut u8,
    cap: u32,
    paths: &[String],
    single: bool,
) -> i32 {
    let units = format_path_units::<T>(paths, single);
    let cap_usize = cap as usize;
    if buf.is_null() && cap_usize != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    if buf.is_null() || cap_usize < units.len() {
        return PDH_MORE_DATA;
    }
    let byte_len = std::mem::size_of_val(units.as_slice());
    if !sources::out(buf as usize, byte_len) {
        return PDH_INVALID_ARGUMENT;
    }
    paths::copy_units(&units, buf);
    ERROR_SUCCESS
}

unsafe fn read_bounded_text(ptr: *const u8, max_units: usize, wide: bool) -> Option<String> {
    if ptr.is_null() || max_units == 0 {
        return None;
    }
    let cap = max_units.min(MAX_PATH_CHARS);
    if wide {
        if crate::kernel32::memory::inaccessible(ptr as usize, 2, false).is_some() {
            return None;
        }
        let mut units = Vec::new();
        for i in 0..cap {
            let p = ptr.add(i * 2);
            if crate::kernel32::memory::inaccessible(p as usize, 2, false).is_some() {
                return None;
            }
            let ch = p.cast::<u16>().read_unaligned();
            if ch == 0 {
                break;
            }
            units.push(ch);
        }
        String::from_utf16(&units).ok()
    } else {
        let mut bytes = Vec::new();
        for i in 0..cap {
            let p = ptr.add(i);
            if crate::kernel32::memory::inaccessible(p as usize, 1, false).is_some() {
                return None;
            }
            let b = p.read();
            if b == 0 {
                break;
            }
            bytes.push(b);
        }
        String::from_utf8(bytes).ok()
    }
}

type HostTestCallback = unsafe fn(usize) -> i32;

thread_local! {
    static TEST_CALLBACK: Cell<Option<HostTestCallback>> = const { Cell::new(None) };
}

unsafe fn invoke_counter_callback(callback: usize, arg: usize) -> Result<i32, i32> {
    if crate::has_guest_dispatcher() {
        if !user32::is_validated_guest_wndproc_target(callback) {
            return Err(PDH_INVALID_ARGUMENT);
        }
        Ok(crate::call_guest8(callback, arg as u64, 0, 0, 0, 0, 0, 0, 0) as i32)
    } else if callback != 0 {
        match TEST_CALLBACK.get() {
            Some(f) => Ok(f(arg)),
            None => Err(PDH_INVALID_ARGUMENT),
        }
    } else {
        Err(PDH_INVALID_ARGUMENT)
    }
}

struct BrowseSession {
    cfg_ptr: *mut u8,
    wide: bool,
    flags: u32,
    source: Source,
    callback: usize,
    callback_arg: usize,
    init_path: Option<String>,
    selected: RefCell<Vec<String>>,
    delivered_via_cb: Cell<bool>,
    ended: Cell<bool>,
    status: Cell<i32>,
}

impl BrowseSession {
    fn single_per_dialog(&self) -> bool {
        (self.flags & FLAG_SINGLE_COUNTER_PER_DIALOG) != 0
    }

    unsafe fn current_machine(&self, hwnd: HWND) -> Option<String> {
        get_dlg_text(hwnd, IDC_PDH_MACHINE, 260)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    unsafe fn refresh_items_for_selected_object(&self, hwnd: HWND) {
        let Some(obj) = lb_selected(hwnd, IDC_PDH_OBJECTS) else {
            return;
        };
        let machine = self.current_machine(hwnd);
        let Ok((counters, instances)) =
            paths::items_for_source(&self.source, machine.as_deref(), &obj)
        else {
            return;
        };
        lb_populate(hwnd, IDC_PDH_COUNTERS, &counters);
        let mut inst_list = instances.unwrap_or_default();
        if !inst_list.is_empty() && (self.flags & FLAG_WILDCARD_INSTANCES) != 0 {
            inst_list.insert(0, "*".to_owned());
        }
        lb_populate(hwnd, IDC_PDH_INSTANCES, &inst_list);
        self.sync_path_from_listboxes(hwnd);
    }

    unsafe fn sync_path_from_listboxes(&self, hwnd: HWND) {
        let Some(obj) = lb_selected(hwnd, IDC_PDH_OBJECTS) else {
            return;
        };
        let machine = self.current_machine(hwnd);
        let prefix = match machine {
            Some(m) => {
                let clean = m.trim_start_matches('\\');
                if clean.is_empty() {
                    String::new()
                } else {
                    format!(r"\\{clean}")
                }
            }
            None => String::new(),
        };
        if (self.flags & FLAG_SHOW_OBJECT_BROWSER) != 0 {
            set_dlg_text(hwnd, IDC_PDH_PATH, &format!(r"{prefix}\{obj}"));
            return;
        }
        let Some(ctr) = lb_selected(hwnd, IDC_PDH_COUNTERS) else {
            return;
        };
        let inst = lb_selected(hwnd, IDC_PDH_INSTANCES);
        let path = match inst {
            Some(mut i) if !i.is_empty() => {
                if (self.flags & FLAG_INCLUDE_INSTANCE_INDEX) != 0 && i != "*" && !i.contains('#') {
                    i.push_str("#0");
                }
                format!(r"{prefix}\{obj}({i})\{ctr}")
            }
            _ => format!(r"{prefix}\{obj}\{ctr}"),
        };
        set_dlg_text(hwnd, IDC_PDH_PATH, &path);
    }

    unsafe fn deliver_paths(&self, paths: &[String]) -> i32 {
        let single = self.single_per_dialog();
        if self.callback == 0 {
            if !sources::out(self.cfg_ptr as usize, 72) {
                return PDH_INVALID_ARGUMENT;
            }
            let buf = self.cfg_ptr.add(24).cast::<*mut u8>().read_unaligned();
            let cap = self.cfg_ptr.add(32).cast::<u32>().read_unaligned();
            let st = if self.wide {
                write_browse_buffer::<u16>(buf, cap, paths, single)
            } else {
                write_browse_buffer::<u8>(buf, cap, paths, single)
            };
            self.cfg_ptr.add(56).cast::<i32>().write_unaligned(st);
            return st;
        }

        // Callback mode: write into caller buffer, set CallBackStatus, invoke callback
        // with NO borrows held, and re-read buffer/capacity on PDH_RETRY.
        for _ in 0..MAX_CALLBACK_RETRIES {
            if !sources::out(self.cfg_ptr as usize, 72) {
                return PDH_INVALID_ARGUMENT;
            }
            let buf = self.cfg_ptr.add(24).cast::<*mut u8>().read_unaligned();
            let cap = self.cfg_ptr.add(32).cast::<u32>().read_unaligned();
            let write_st = if self.wide {
                write_browse_buffer::<u16>(buf, cap, paths, single)
            } else {
                write_browse_buffer::<u8>(buf, cap, paths, single)
            };
            self.cfg_ptr.add(56).cast::<i32>().write_unaligned(write_st);
            let cb_ret = match invoke_counter_callback(self.callback, self.callback_arg) {
                Ok(r) => r,
                Err(e) => return e,
            };
            self.delivered_via_cb.set(true);
            if cb_ret == PDH_RETRY {
                continue;
            }
            return if cb_ret == ERROR_SUCCESS {
                ERROR_SUCCESS
            } else {
                cb_ret
            };
        }
        PDH_MORE_DATA
    }

    unsafe fn current_valid_path(&self, hwnd: HWND) -> Option<String> {
        let text = get_dlg_text(hwnd, IDC_PDH_PATH, MAX_PATH_CHARS)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())?;
        if (self.flags & FLAG_SHOW_OBJECT_BROWSER) != 0 {
            if text.starts_with('\\') {
                return Some(text);
            }
            return None;
        }
        if paths::Path::parse(&text).is_some() {
            Some(text)
        } else {
            None
        }
    }

    unsafe fn finish(&self, hwnd: HWND, status: i32, ok: bool) {
        if !self.ended.replace(true) {
            self.status.set(status);
            dialog::EndDialog(hwnd, if ok { 1 } else { 0 });
        }
    }

    unsafe fn on_add(&self, hwnd: HWND) {
        let Some(path) = self.current_valid_path(hwnd) else {
            return;
        };
        if self.single_per_dialog() {
            let st = self.deliver_paths(&[path]);
            self.finish(hwnd, st, st == ERROR_SUCCESS);
            return;
        }
        if self.callback != 0 {
            let st = self.deliver_paths(&[path]);
            if st != ERROR_SUCCESS {
                self.finish(hwnd, st, false);
            }
        } else {
            self.selected.borrow_mut().push(path);
        }
    }

    unsafe fn on_ok(&self, hwnd: HWND) {
        if self.single_per_dialog() {
            let Some(path) = self.current_valid_path(hwnd) else {
                self.finish(hwnd, PDH_NO_DIALOG_DATA, false);
                return;
            };
            let st = self.deliver_paths(&[path]);
            self.finish(hwnd, st, st == ERROR_SUCCESS);
            return;
        }
        if self.callback != 0 {
            if !self.delivered_via_cb.get() {
                if let Some(path) = self.current_valid_path(hwnd) {
                    let st = self.deliver_paths(&[path]);
                    self.finish(hwnd, st, st == ERROR_SUCCESS);
                    return;
                }
            }
            self.finish(hwnd, ERROR_SUCCESS, true);
            return;
        }
        let mut list = self.selected.borrow().clone();
        if list.is_empty() {
            if let Some(path) = self.current_valid_path(hwnd) {
                list.push(path);
            }
        }
        if list.is_empty() {
            self.finish(hwnd, PDH_NO_DIALOG_DATA, false);
            return;
        }
        let st = self.deliver_paths(&list);
        self.finish(hwnd, st, st == ERROR_SUCCESS);
    }
}

impl DialogHandler for BrowseSession {
    fn ended(&self) -> bool {
        self.ended.get()
    }

    unsafe fn message(&self, hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> bool {
        match msg {
            wm::INITDIALOG => {
                let machines = paths::machines_for_source(&self.source).unwrap_or_default();
                let default_machine = machines.first().cloned().unwrap_or_else(|| {
                    format!(r"\\{}", crate::config::app_config().computer_name)
                });
                set_dlg_text(hwnd, IDC_PDH_MACHINE, &default_machine);
                if (self.flags & (FLAG_DISABLE_MACHINE_SELECTION | FLAG_LOCAL_COUNTERS_ONLY)) != 0 {
                    let ctrl = dialog::GetDlgItem(hwnd, IDC_PDH_MACHINE);
                    if !ctrl.is_null() {
                        window::EnableWindow(ctrl, FALSE);
                    }
                }
                let objects =
                    paths::objects_for_source(&self.source, Some(&default_machine)).unwrap_or_default();
                lb_populate(hwnd, IDC_PDH_OBJECTS, &objects);
                self.refresh_items_for_selected_object(hwnd);
                if let Some(init) = self.init_path.as_deref().filter(|s| !s.is_empty()) {
                    set_dlg_text(hwnd, IDC_PDH_PATH, init);
                }
                true
            }
            wm::CLOSE => {
                self.finish(hwnd, PDH_DIALOG_CANCELLED, false);
                true
            }
            wm::COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                let code = ((wp >> 16) & 0xFFFF) as u16;
                match (id, code) {
                    (IDC_PDH_OBJECTS, LBN_SELCHANGE) => {
                        self.refresh_items_for_selected_object(hwnd);
                        true
                    }
                    (IDC_PDH_COUNTERS | IDC_PDH_INSTANCES, LBN_SELCHANGE) => {
                        self.sync_path_from_listboxes(hwnd);
                        true
                    }
                    (IDC_PDH_ADD, 0) => {
                        self.on_add(hwnd);
                        true
                    }
                    (IDOK, 0) => {
                        self.on_ok(hwnd);
                        true
                    }
                    (IDCANCEL, 0) => {
                        self.finish(hwnd, PDH_DIALOG_CANCELLED, false);
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

unsafe fn browse_counters(cfg_ptr: *mut u8, wide: bool, by_handle: bool) -> i32 {
    if cfg_ptr.is_null() || !sources::out(cfg_ptr as usize, 72) {
        return PDH_INVALID_ARGUMENT;
    }
    let flags = cfg_ptr.cast::<u32>().read_unaligned();
    let owner = cfg_ptr.add(8).cast::<HWND>().read_unaligned();
    if !owner.is_null() && window::IsWindow(owner) == FALSE {
        return PDH_INVALID_ARGUMENT;
    }
    let src_raw = cfg_ptr.add(16).cast::<usize>().read_unaligned();
    let source = if by_handle {
        match Source::lookup(src_raw) {
            Ok(s) => s,
            Err(e) => return e,
        }
    } else {
        match Source::named(src_raw as *const u8, wide) {
            Ok(s) => s,
            Err(e) => return e,
        }
    };
    if matches!(source, Source::Write(_) | Source::SqlWrite(_)) {
        return sources::INVALID_SOURCE;
    }
    let return_buf = cfg_ptr.add(24).cast::<*mut u8>().read_unaligned();
    let return_cch = cfg_ptr.add(32).cast::<u32>().read_unaligned();
    let callback = cfg_ptr.add(40).cast::<usize>().read_unaligned();
    let callback_arg = cfg_ptr.add(48).cast::<usize>().read_unaligned();
    let detail_level = cfg_ptr.add(60).cast::<u32>().read_unaligned();
    let caption_ptr = cfg_ptr.add(64).cast::<*const u8>().read_unaligned();

    if detail_level != 0 && !matches!(detail_level, 100 | 200 | 300 | 400) {
        return PDH_INVALID_ARGUMENT;
    }
    if callback == 0 && (return_buf.is_null() || return_cch == 0) {
        return PDH_INVALID_ARGUMENT;
    }
    if return_buf.is_null() && return_cch != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    let caption = if !caption_ptr.is_null() {
        match sources::text(caption_ptr, wide) {
            Ok(s) if !s.is_empty() => s,
            Ok(_) => "Browse Performance Counters".to_owned(),
            Err(e) => return e,
        }
    } else {
        "Browse Performance Counters".to_owned()
    };
    let init_path = if (flags & FLAG_INITIALIZE_PATH) != 0 && !return_buf.is_null() && return_cch > 0 {
        read_bounded_text(return_buf, return_cch as usize, wide)
    } else {
        None
    };

    let session = Rc::new(BrowseSession {
        cfg_ptr,
        wide,
        flags,
        source,
        callback,
        callback_arg,
        init_path,
        selected: RefCell::new(Vec::new()),
        delivered_via_cb: Cell::new(false),
        ended: Cell::new(false),
        status: Cell::new(PDH_DIALOG_CANCELLED),
    });
    if !run_dialog(owner, browse_layout(&caption), session.clone()) {
        return PDH_DIALOG_CANCELLED;
    }
    session.status.get()
}

pub unsafe extern "win64" fn PdhBrowseCountersA(p_browse_dlg_data: *mut u8) -> i32 {
    browse_counters(p_browse_dlg_data, false, false)
}

pub unsafe extern "win64" fn PdhBrowseCountersW(p_browse_dlg_data: *mut u8) -> i32 {
    browse_counters(p_browse_dlg_data, true, false)
}

pub unsafe extern "win64" fn PdhBrowseCountersHA(p_browse_dlg_data: *mut u8) -> i32 {
    browse_counters(p_browse_dlg_data, false, true)
}

pub unsafe extern "win64" fn PdhBrowseCountersHW(p_browse_dlg_data: *mut u8) -> i32 {
    browse_counters(p_browse_dlg_data, true, true)
}

fn select_source_layout(file_only: bool) -> Layout {
    let title = if file_only {
        "Select Performance Log File"
    } else {
        "Select Data Source"
    };
    let mut layout = Layout::new(title, 300, 118);
    layout.radio(IDC_DS_REALTIME, [10, 10, 280, 14], "Use &real-time data", true);
    layout.radio(
        IDC_DS_LOGFILE,
        [10, 28, 280, 14],
        "Use data from a &log file:",
        false,
    );
    layout.edit(IDC_DS_PATH, [20, 46, 268, 16], "");
    layout.button(IDOK, [174, 88, 54, 18], "OK");
    layout.button(IDCANCEL, [234, 88, 54, 18], "Cancel");
    layout
}

struct SelectSourceSession {
    file_only: bool,
    initial: Option<String>,
    chosen: RefCell<Option<String>>,
    ended: Cell<bool>,
    status: Cell<i32>,
}

impl SelectSourceSession {
    unsafe fn finish(&self, hwnd: HWND, status: i32, ok: bool) {
        if !self.ended.replace(true) {
            self.status.set(status);
            dialog::EndDialog(hwnd, if ok { 1 } else { 0 });
        }
    }
}

impl DialogHandler for SelectSourceSession {
    fn ended(&self) -> bool {
        self.ended.get()
    }

    unsafe fn message(&self, hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> bool {
        match msg {
            wm::INITDIALOG => {
                let rt = dialog::GetDlgItem(hwnd, IDC_DS_REALTIME);
                let lf = dialog::GetDlgItem(hwnd, IDC_DS_LOGFILE);
                let has_initial = self.initial.as_deref().is_some_and(|s| !s.is_empty());
                if self.file_only {
                    if !rt.is_null() {
                        SendMessageW(rt, wm::BM_SETCHECK, controls::BST_UNCHECKED as WPARAM, 0);
                        window::EnableWindow(rt, FALSE);
                    }
                    if !lf.is_null() {
                        SendMessageW(lf, wm::BM_SETCHECK, controls::BST_CHECKED as WPARAM, 0);
                    }
                } else if has_initial {
                    if !lf.is_null() {
                        SendMessageW(lf, wm::BM_SETCHECK, controls::BST_CHECKED as WPARAM, 0);
                    }
                } else if !rt.is_null() {
                    SendMessageW(rt, wm::BM_SETCHECK, controls::BST_CHECKED as WPARAM, 0);
                }
                if let Some(init) = self.initial.as_deref() {
                    set_dlg_text(hwnd, IDC_DS_PATH, init);
                }
                true
            }
            wm::CLOSE => {
                self.finish(hwnd, PDH_DIALOG_CANCELLED, false);
                true
            }
            wm::COMMAND => {
                let id = (wp & 0xFFFF) as i32;
                let code = ((wp >> 16) & 0xFFFF) as u16;
                if code != 0 {
                    return false;
                }
                match id {
                    IDOK => {
                        let rt = dialog::GetDlgItem(hwnd, IDC_DS_REALTIME);
                        let path = get_dlg_text(hwnd, IDC_DS_PATH, MAX_PATH_CHARS)
                            .map(|s| s.trim().to_owned())
                            .unwrap_or_default();
                        let realtime_checked = !self.file_only
                            && !rt.is_null()
                            && SendMessageW(rt, wm::BM_GETCHECK, 0, 0)
                                == controls::BST_CHECKED as isize
                            && path.is_empty();
                        if realtime_checked {
                            *self.chosen.borrow_mut() = Some(String::new());
                            self.finish(hwnd, ERROR_SUCCESS, true);
                            return true;
                        }
                        if path.is_empty() {
                            if self.file_only {
                                self.finish(hwnd, PDH_NO_DIALOG_DATA, false);
                            } else {
                                *self.chosen.borrow_mut() = Some(String::new());
                                self.finish(hwnd, ERROR_SUCCESS, true);
                            }
                            return true;
                        }
                        // Verify the chosen log file / SQL log is actually readable.
                        match sources::Log::read(&path) {
                            Ok(_) => {
                                *self.chosen.borrow_mut() = Some(path);
                                self.finish(hwnd, ERROR_SUCCESS, true);
                            }
                            Err(e) => {
                                self.finish(hwnd, e, false);
                            }
                        }
                        true
                    }
                    IDCANCEL => {
                        self.finish(hwnd, PDH_DIALOG_CANCELLED, false);
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

unsafe fn select_data_source<T: Unit>(
    owner: HWND,
    flags: u32,
    out_buf: *mut T,
    buf_len: *mut u32,
) -> i32 {
    if (flags & !PDH_FLAGS_FILE_BROWSER_ONLY) != 0 || !sources::out(buf_len as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    if !owner.is_null() && window::IsWindow(owner) == FALSE {
        return PDH_INVALID_ARGUMENT;
    }
    let cap = buf_len.read_unaligned();
    if out_buf.is_null() && cap != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    let wide = std::mem::size_of::<T>() == 2;
    let initial = if !out_buf.is_null() && cap > 0 {
        read_bounded_text(out_buf.cast(), cap as usize, wide)
    } else {
        None
    };
    let file_only = (flags & PDH_FLAGS_FILE_BROWSER_ONLY) != 0;
    let session = Rc::new(SelectSourceSession {
        file_only,
        initial,
        chosen: RefCell::new(None),
        ended: Cell::new(false),
        status: Cell::new(PDH_DIALOG_CANCELLED),
    });
    if !run_dialog(owner, select_source_layout(file_only), session.clone()) {
        return PDH_DIALOG_CANCELLED;
    }
    let st = session.status.get();
    if st != ERROR_SUCCESS {
        return st;
    }
    let Some(chosen) = session.chosen.borrow().clone() else {
        return PDH_DIALOG_CANCELLED;
    };
    paths::write_string(&chosen, out_buf, buf_len)
}

pub unsafe extern "win64" fn PdhSelectDataSourceA(
    hwnd_owner: HWND,
    dw_flags: u32,
    sz_data_source: LPSTR,
    pcch_buffer_length: *mut u32,
) -> i32 {
    select_data_source(hwnd_owner, dw_flags, sz_data_source, pcch_buffer_length)
}

pub unsafe extern "win64" fn PdhSelectDataSourceW(
    hwnd_owner: HWND,
    dw_flags: u32,
    sz_data_source: LPWSTR,
    pcch_buffer_length: *mut u32,
) -> i32 {
    select_data_source(hwnd_owner, dw_flags, sz_data_source, pcch_buffer_length)
}

/// Visual Basic multi-counter browse dialog wrapper
/// (`pdhvbcreatecounterpathlist.md`, `lib32/pdh.def` `@8`).
/// Returns the count of selected counter paths stored for `PdhVbGetCounterPathFromList`.
pub unsafe extern "win64" fn PdhVbCreateCounterPathList(
    dw_detail_level: u32,
    sz_caption_string: LPCSTR,
) -> u32 {
    if dw_detail_level != 0 && !matches!(dw_detail_level, 100 | 200 | 300 | 400) {
        return 0;
    }
    if !sz_caption_string.is_null() && sources::text(sz_caption_string, false).is_err() {
        return 0;
    }
    let mut raw_buf = vec![0u8; 16384];
    let mut cfg = [0u8; 72];
    cfg[24..32].copy_from_slice(&(raw_buf.as_mut_ptr() as usize).to_le_bytes());
    cfg[32..36].copy_from_slice(&(raw_buf.len() as u32).to_le_bytes());
    cfg[60..64].copy_from_slice(&dw_detail_level.to_le_bytes());
    cfg[64..72].copy_from_slice(&(sz_caption_string as usize).to_le_bytes());

    let st = PdhBrowseCountersA(cfg.as_mut_ptr());
    let mut list = Vec::new();
    if st == ERROR_SUCCESS {
        let mut pos = 0usize;
        while pos < raw_buf.len() && raw_buf[pos] != 0 {
            let end = raw_buf[pos..]
                .iter()
                .position(|&b| b == 0)
                .map_or(raw_buf.len(), |n| pos + n);
            if let Ok(s) = std::str::from_utf8(&raw_buf[pos..end]) {
                if !s.is_empty() {
                    list.push(s.to_owned());
                }
            }
            pos = end + 1;
        }
    }
    let count = list.len() as u32;
    *vb_path_list().lock().unwrap() = list;
    count
}

/// Visual Basic counter-path list accessor
/// (`pdhvbgetcounterpathfromlist.md`, `lib32/pdh.def` `@12`).
/// `dw_index` is 1-based; returns the number of characters copied into `sz_buffer`.
pub unsafe extern "win64" fn PdhVbGetCounterPathFromList(
    dw_index: u32,
    sz_buffer: LPSTR,
    dw_buffer_length: u32,
) -> u32 {
    if dw_index == 0
        || sz_buffer.is_null()
        || dw_buffer_length == 0
        || !sources::out(sz_buffer as usize, dw_buffer_length as usize)
    {
        return 0;
    }
    let entry = {
        let list = vb_path_list().lock().unwrap();
        list.get((dw_index - 1) as usize).cloned()
    };
    let Some(path) = entry else {
        return 0;
    };
    let bytes = path.as_bytes();
    let max_copy = (dw_buffer_length as usize).saturating_sub(1);
    let n = bytes.len().min(max_copy);
    if n > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), sz_buffer, n);
    }
    sz_buffer.add(n).write(0);
    n as u32
}

/// Visual Basic single-counter browse dialog wrapper
/// (`pdhvbgetonecounterpath.md`, `lib32/pdh.def` `@16`).
/// Returns the number of characters written to `sz_path_buffer`.
pub unsafe extern "win64" fn PdhVbGetOneCounterPath(
    sz_path_buffer: LPSTR,
    dw_buffer_length: u32,
    dw_detail_level: u32,
    sz_caption_string: LPCSTR,
) -> u32 {
    if sz_path_buffer.is_null()
        || dw_buffer_length == 0
        || !sources::out(sz_path_buffer as usize, dw_buffer_length as usize)
    {
        return 0;
    }
    if dw_detail_level != 0 && !matches!(dw_detail_level, 100 | 200 | 300 | 400) {
        return 0;
    }
    if !sz_caption_string.is_null() && sources::text(sz_caption_string, false).is_err() {
        return 0;
    }
    let mut cfg = [0u8; 72];
    cfg[0..4].copy_from_slice(&FLAG_SINGLE_COUNTER_PER_DIALOG.to_le_bytes());
    cfg[24..32].copy_from_slice(&(sz_path_buffer as usize).to_le_bytes());
    cfg[32..36].copy_from_slice(&dw_buffer_length.to_le_bytes());
    cfg[60..64].copy_from_slice(&dw_detail_level.to_le_bytes());
    cfg[64..72].copy_from_slice(&(sz_caption_string as usize).to_le_bytes());

    if PdhBrowseCountersA(cfg.as_mut_ptr()) != ERROR_SUCCESS {
        return 0;
    }
    let cap = dw_buffer_length as usize;
    let mut len = 0usize;
    while len < cap && sz_path_buffer.add(len).read() != 0 {
        len += 1;
    }
    len as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{
        class::{self, WNDCLASSEX},
        message::PostMessageW,
    };
    use std::ptr::{null, null_mut};

    thread_local! {
        static OWNER_ACTION: Cell<u32> = const { Cell::new(0) };
        static OWNER_SEEN_OBJECTS: Cell<isize> = const { Cell::new(0) };
        static OWNER_DS_PATH: RefCell<String> = const { RefCell::new(String::new()) };
    }

    unsafe extern "win64" fn test_owner_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> isize {
        if msg == WM_ENTERIDLE && wp == MSGF_DIALOGBOX && lp != 0 {
            let hdlg = lp as HWND;
            let action = OWNER_ACTION.get();
            match action {
                1 => {
                    // Single counter selection via real ListBoxes + IDOK.
                    let lb = dialog::GetDlgItem(hdlg, IDC_PDH_OBJECTS);
                    OWNER_SEEN_OBJECTS.set(SendMessageW(lb, 0x018B /* LB_GETCOUNT */, 0, 0));
                    PostMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, 0);
                }
                2 => {
                    // Multi-counter selection: set two paths with IDC_PDH_ADD + IDOK.
                    set_dlg_text(hdlg, IDC_PDH_PATH, r"\Memory\Available MBytes");
                    SendMessageW(hdlg, wm::COMMAND, IDC_PDH_ADD as WPARAM, 0);
                    set_dlg_text(hdlg, IDC_PDH_PATH, r"\System\System Up Time");
                    SendMessageW(hdlg, wm::COMMAND, IDC_PDH_ADD as WPARAM, 0);
                    PostMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, 0);
                }
                3 => {
                    // Explicit cancel.
                    PostMessageW(hdlg, wm::COMMAND, IDCANCEL as WPARAM, 0);
                }
                4 => {
                    // Select Data Source: log file path.
                    let p = OWNER_DS_PATH.with(|s| s.borrow().clone());
                    set_dlg_text(hdlg, IDC_DS_PATH, &p);
                    PostMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, 0);
                }
                5 => {
                    // Select Data Source: real-time (empty path).
                    set_dlg_text(hdlg, IDC_DS_PATH, "");
                    PostMessageW(hdlg, wm::COMMAND, IDOK as WPARAM, 0);
                }
                _ => {}
            }
            return 0;
        }
        user32::defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    unsafe fn make_owner_window(name: &str) -> HWND {
        let cls = to_wide_z(name);
        let proc = user32::register_typed_host_wndproc(test_owner_proc);
        let wc = WNDCLASSEX {
            cb_size: std::mem::size_of::<WNDCLASSEX>() as u32,
            style: 0,
            wndproc: proc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            cls.as_ptr(),
            0,
            0,
            0,
            100,
            100,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn browse_counters_validates_drives_real_dialog_and_retries_callback() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if crate::macos::active() {
            return;
        }
        unsafe {
            assert_eq!(PdhBrowseCountersW(null_mut()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhBrowseCountersHA(null_mut()), PDH_INVALID_ARGUMENT);

            // Un-driven headless dialog must cancel honestly (never fabricate selection).
            let mut out_a = [0xAAu8; 256];
            let mut cfg = [0u8; 72];
            cfg[0..4].copy_from_slice(&FLAG_SINGLE_COUNTER_PER_DIALOG.to_le_bytes());
            cfg[24..32].copy_from_slice(&(out_a.as_mut_ptr() as usize).to_le_bytes());
            cfg[32..36].copy_from_slice(&(out_a.len() as u32).to_le_bytes());
            assert_eq!(PdhBrowseCountersA(cfg.as_mut_ptr()), PDH_DIALOG_CANCELLED);
            assert!(out_a.iter().all(|&b| b == 0xAA));

            // Invalid detail level rejected honestly.
            cfg[60..64].copy_from_slice(&999u32.to_le_bytes());
            assert_eq!(PdhBrowseCountersA(cfg.as_mut_ptr()), PDH_INVALID_ARGUMENT);
            cfg[60..64].copy_from_slice(&400u32.to_le_bytes());

            // Real owner window drives the live USER32 dialog via WM_ENTERIDLE.
            let owner = make_owner_window("PdhBrowseTestOwner");
            assert!(!owner.is_null());

            OWNER_ACTION.set(1);
            OWNER_SEEN_OBJECTS.set(0);
            let mut out_w = [0u16; 256];
            let mut cfg_w = [0u8; 72];
            let cap_w = to_wide_z("Test Browse W");
            cfg_w[0..4].copy_from_slice(&FLAG_SINGLE_COUNTER_PER_DIALOG.to_le_bytes());
            cfg_w[8..16].copy_from_slice(&(owner as usize).to_le_bytes());
            cfg_w[24..32].copy_from_slice(&(out_w.as_mut_ptr() as usize).to_le_bytes());
            cfg_w[32..36].copy_from_slice(&(out_w.len() as u32).to_le_bytes());
            cfg_w[64..72].copy_from_slice(&(cap_w.as_ptr() as usize).to_le_bytes());
            assert_eq!(PdhBrowseCountersW(cfg_w.as_mut_ptr()), ERROR_SUCCESS);
            assert!(OWNER_SEEN_OBJECTS.get() >= 5);
            let picked = crate::strings::from_wide(out_w.as_ptr());
            assert!(paths::Path::parse(&picked).is_some(), "picked={picked}");

            // Callback PDH_MORE_DATA -> resize -> PDH_RETRY path.
            struct RetryCtx {
                cfg: *mut u8,
                bigger: Vec<u16>,
                calls: usize,
            }
            unsafe fn retry_cb(arg: usize) -> i32 {
                let ctx = &mut *(arg as *mut RetryCtx);
                ctx.calls += 1;
                let st = ctx.cfg.add(56).cast::<i32>().read_unaligned();
                if st == PDH_MORE_DATA {
                    ctx.cfg
                        .add(24)
                        .cast::<*mut u16>()
                        .write_unaligned(ctx.bigger.as_mut_ptr());
                    ctx.cfg
                        .add(32)
                        .cast::<u32>()
                        .write_unaligned(ctx.bigger.len() as u32);
                    return PDH_RETRY;
                }
                ERROR_SUCCESS
            }
            TEST_CALLBACK.set(Some(retry_cb));
            OWNER_ACTION.set(2);
            let mut tiny = [0u16; 4];
            let mut cfg_cb = [0u8; 72];
            let mut ctx = RetryCtx {
                cfg: cfg_cb.as_mut_ptr(),
                bigger: vec![0u16; 256],
                calls: 0,
            };
            cfg_cb[8..16].copy_from_slice(&(owner as usize).to_le_bytes());
            cfg_cb[24..32].copy_from_slice(&(tiny.as_mut_ptr() as usize).to_le_bytes());
            cfg_cb[32..36].copy_from_slice(&(tiny.len() as u32).to_le_bytes());
            cfg_cb[40..48].copy_from_slice(&1usize.to_le_bytes());
            cfg_cb[48..56].copy_from_slice(&(&mut ctx as *mut RetryCtx as usize).to_le_bytes());
            assert_eq!(PdhBrowseCountersHW(cfg_cb.as_mut_ptr()), ERROR_SUCCESS);
            TEST_CALLBACK.set(None);
            assert!(ctx.calls >= 2);
            assert_eq!(
                crate::strings::from_wide(ctx.bigger.as_ptr()),
                r"\System\System Up Time"
            );

            // Explicit cancel returns PDH_DIALOG_CANCELLED.
            OWNER_ACTION.set(3);
            assert_eq!(PdhBrowseCountersW(cfg_w.as_mut_ptr()), PDH_DIALOG_CANCELLED);

            // PdhSelectDataSourceW: real-time + real CSV log + buffer sizing.
            let root = std::env::temp_dir().join(format!(
                "pdh-sel-{}-{}",
                std::process::id(),
                now_filetime()
            ));
            std::fs::create_dir(&root).unwrap();
            let csv = "\"(PDH-CSV 4.0) (UTC)(0)\",\"\\\\LOCAL\\Memory\\Available MBytes\"\r\n\
                       \"03/15/2026 10:05:00.000\",\"512\"\r\n";
            std::fs::write(root.join("sel.csv"), csv).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"T:\", &root);

            OWNER_ACTION.set(4);
            OWNER_DS_PATH.with(|s| *s.borrow_mut() = r"T:\sel.csv".to_owned());
            let mut ds_len = 4u32;
            let mut ds_buf = [0u16; 64];
            assert_eq!(
                PdhSelectDataSourceW(owner, PDH_FLAGS_FILE_BROWSER_ONLY, ds_buf.as_mut_ptr(), &mut ds_len),
                PDH_MORE_DATA
            );
            assert_eq!(ds_len as usize, r"T:\sel.csv".len() + 1);
            assert_eq!(
                PdhSelectDataSourceW(owner, PDH_FLAGS_FILE_BROWSER_ONLY, ds_buf.as_mut_ptr(), &mut ds_len),
                ERROR_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(ds_buf.as_ptr()), r"T:\sel.csv");

            OWNER_ACTION.set(5);
            let mut rt_buf = [0xAAu8; 16];
            let mut rt_len = 16u32;
            assert_eq!(
                PdhSelectDataSourceA(owner, 0, rt_buf.as_mut_ptr(), &mut rt_len),
                ERROR_SUCCESS
            );
            assert_eq!(rt_buf[0], 0);
            assert_eq!(rt_len, 1);

            // VB path list retrieval checks (1-based indexing + out-of-range = 0).
            *vb_path_list().lock().unwrap() = vec![
                r"\Memory\Available MBytes".to_owned(),
                r"\System\System Up Time".to_owned(),
            ];
            let mut vb_buf = [0xCCu8; 64];
            assert_eq!(PdhVbGetCounterPathFromList(0, vb_buf.as_mut_ptr(), 64), 0);
            assert_eq!(PdhVbGetCounterPathFromList(3, vb_buf.as_mut_ptr(), 64), 0);
            let n1 = PdhVbGetCounterPathFromList(1, vb_buf.as_mut_ptr(), 64);
            assert_eq!(n1 as usize, r"\Memory\Available MBytes".len());
            assert_eq!(crate::strings::from_ansi(vb_buf.as_ptr()), r"\Memory\Available MBytes");
            assert_eq!(PdhVbGetOneCounterPath(null_mut(), 64, 400, null()), 0);

            window::DestroyWindow(owner);
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
