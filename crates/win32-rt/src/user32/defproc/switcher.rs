//! The Alt+Tab list is a transient USER window. Only an instance created by
//! the switch command has ALTTABINFO. A client creating the same class, or
//! passing the shell's task manager, cannot request another window's list.
//! See Microsoft Learn, GetAltTabInfo and Switch Window (MSAA), and Wine
//! 12.0-rc2 win32u/ntuser_private.h, WINSWITCH_CLASS_ATOM.

use super::*;
use std::sync::{Arc, Mutex};

pub(in crate::user32) const CLASS: u16 = 32771;
const EDGE: i32 = 10;
const SLOT: i32 = 40;
const LABEL: i32 = 24;

#[derive(Clone)]
struct Switcher {
    hwnd: usize,
    tid: u32,
    entries: Arc<[usize]>,
    selected: usize,
    columns: usize,
}

impl Switcher {
    fn rows(&self) -> usize {
        self.entries.len().div_ceil(self.columns)
    }
    fn width(&self) -> i32 {
        self.columns as i32 * SLOT + 2 * EDGE
    }
    fn height(&self) -> i32 {
        self.rows() as i32 * SLOT + 2 * EDGE + LABEL
    }
    fn label(&self, index: usize) -> Vec<u16> {
        window::get(self.entries[index])
            .map(|w| {
                let text = w.data().text.clone();
                if text.is_empty() {
                    w.class.name.encode_utf16().collect()
                } else {
                    text
                }
            })
            .unwrap_or_default()
    }
}

static LISTS: Mutex<Vec<Switcher>> = Mutex::new(Vec::new());

fn by_handle(h: usize) -> Option<Switcher> {
    LISTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|v| v.hwnd == h)
        .cloned()
}

pub(in crate::user32) fn destroyed(h: usize) {
    LISTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|v| v.hwnd != h);
}

fn candidates() -> Vec<usize> {
    window::top_level_windows()
        .into_iter()
        .filter(|&h| {
            let Some(w) = window::get(h) else {
                return false;
            };
            let d = w.data();
            d.visible
                && !d.destroying
                && d.parent == 0
                && !d.message_only
                && d.style & ws::CHILD == 0
                && w.class.atom != CLASS
                && (d.exstyle & 0x40000 != 0 // WS_EX_APPWINDOW
            || (d.owner == 0 && d.exstyle & (ws::EX_TOOLWINDOW|ws::EX_NOACTIVATE)==0))
        })
        .collect()
}

fn step(list: &mut Switcher, reverse: bool) {
    let count = list.entries.len();
    for _ in 0..count {
        list.selected = (list.selected + if reverse { count - 1 } else { 1 }) % count;
        if window::exists(list.entries[list.selected]) {
            break;
        }
    }
}

pub(super) unsafe fn advance(origin: usize, reverse: bool) {
    let tid = crate::teb::thread_id();
    let active = LISTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|v| v.tid == tid)
        .cloned();
    if let Some(mut list) = active {
        step(&mut list, reverse);
        {
            let mut all = LISTS.lock().unwrap_or_else(|e| e.into_inner());
            let Some(old) = all.iter_mut().find(|v| v.hwnd == list.hwnd) else {
                return;
            };
            old.selected = list.selected;
        }
        window::InvalidateRect(list.hwnd as HWND, std::ptr::null(), FALSE);
        window::UpdateWindow(list.hwnd as HWND);
        return;
    }
    let entries = candidates();
    if entries.len() < 2 {
        return;
    }
    let selected = entries.iter().position(|&h| h == origin).unwrap_or(0);
    let screen_w = misc::GetSystemMetrics(0).max(160);
    let screen_h = misc::GetSystemMetrics(1).max(160);
    let columns = entries
        .len()
        .min(((screen_w - 2 * EDGE) / SLOT).clamp(2, 12) as usize);
    let mut list = Switcher {
        hwnd: 0,
        tid,
        entries: entries.into(),
        selected,
        columns,
    };
    step(&mut list, reverse);
    let hwnd = window::CreateWindowExW(
        ws::EX_TOOLWINDOW | ws::EX_NOACTIVATE | ws::EX_TOPMOST,
        CLASS as LPCWSTR,
        std::ptr::null(),
        ws::POPUP,
        (screen_w - list.width()) / 2,
        (screen_h - list.height()) / 2,
        list.width(),
        list.height(),
        std::ptr::null_mut(),
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    if hwnd.is_null() {
        return;
    }
    list.hwnd = hwnd as usize;
    {
        let mut all = LISTS.lock().unwrap_or_else(|e| e.into_inner());
        if all.iter().any(|v| v.tid == tid) {
            drop(all);
            window::DestroyWindow(hwnd);
            return;
        }
        all.push(list);
    }
    window::ShowWindow(hwnd, window::SW_SHOWNOACTIVATE);
    window::UpdateWindow(hwnd);
}

pub(super) unsafe fn finish(commit: bool) {
    let tid = crate::teb::thread_id();
    let list = {
        let mut all = LISTS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = all.iter().position(|v| v.tid == tid) else {
            return;
        };
        all.swap_remove(index)
    };
    window::DestroyWindow(list.hwnd as HWND);
    let target = list.entries[list.selected];
    if commit && window::exists(target) {
        if window::IsIconic(target as HWND) != FALSE {
            window::ShowWindow(target as HWND, window::SW_RESTORE);
        }
        input::SetForegroundWindow(target as HWND);
    }
}

unsafe fn draw(list: &Switcher, dc: usize) {
    let rect = RECT::new(0, 0, list.width(), list.height());
    misc::FillRect(dc, &rect, misc::GetSysColorBrush(15));
    misc::FrameRect(dc, &rect, misc::GetSysColorBrush(16));
    for (i, &h) in list.entries.iter().enumerate() {
        let left = EDGE + (i % list.columns) as i32 * SLOT;
        let top = EDGE + (i / list.columns) as i32 * SLOT;
        if list.selected == i {
            misc::FrameRect(
                dc,
                &RECT::new(left, top, left + SLOT, top + SLOT),
                misc::GetSysColorBrush(13),
            );
        }
        let mut icon = window::default_get_icon(h, 1) as usize;
        if icon == 0 {
            icon = cursor::LoadIconW(std::ptr::null_mut(), 32512usize as LPCWSTR);
        }
        if icon != 0 {
            cursor::DrawIconEx(dc, left + 4, top + 4, icon, 32, 32, 0, 0, 3);
        }
    }
    let label = list.label(list.selected);
    let mut caption = RECT::new(
        EDGE,
        list.height() - EDGE - LABEL,
        list.width() - EDGE,
        list.height() - EDGE,
    );
    misc::DrawTextW(dc, label.as_ptr(), label.len() as i32, &mut caption, 0x8825);
    // single line, centered, no prefix, end ellipsis
}

pub(in crate::user32) unsafe extern "win64" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if msg == wm::PAINT {
        if let Some(list) = by_handle(hwnd as usize) {
            let mut ps: window::PAINTSTRUCT = std::mem::zeroed();
            let dc = window::BeginPaint(hwnd, &mut ps);
            if dc != 0 {
                draw(&list, dc);
                window::EndPaint(hwnd, &ps);
            }
            return 0;
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AltTabInfo {
    pub size: u32,
    pub items: i32,
    pub columns: i32,
    pub rows: i32,
    pub focus_col: i32,
    pub focus_row: i32,
    pub width: i32,
    pub height: i32,
    pub start: POINT,
}
const SIZE: usize = std::mem::size_of::<AltTabInfo>();
const _: () = assert!(SIZE == 40);

unsafe fn info(
    hwnd: HWND,
    index: i32,
    out: *mut AltTabInfo,
    text: *mut u8,
    capacity: u32,
    ansi: bool,
) -> BOOL {
    if !window::exists(hwnd as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let Some(list) = by_handle(hwnd as usize) else {
        return FALSE;
    };
    if !guest::valid(out as usize, SIZE, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    if out.cast::<u32>().read_unaligned() != SIZE as u32
        || index < -1
        || index >= list.entries.len() as i32
    {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if index != -1 && !text.is_null() && capacity > 0 {
        let label = list.label(index as usize);
        let room = capacity as usize - 1;
        if ansi {
            let (converted, _) = match crate::kernel32::string::wide_to_mb(0, 0, &label, None) {
                Ok(bytes) => bytes,
                Err(e) => {
                    set_error(e);
                    return FALSE;
                }
            };
            let n = converted.len().min(room);
            if !guest::valid(text as usize, n + 1, true) {
                set_error(e::NOACCESS);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(converted.as_ptr(), text, n);
            text.add(n).write(0);
        } else {
            let n = label.len().min(room);
            if !guest::valid(text as usize, (n + 1) * 2, true) {
                set_error(e::NOACCESS);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(label.as_ptr().cast::<u8>(), text, n * 2);
            text.add(n * 2).cast::<u16>().write_unaligned(0);
        }
    }
    out.write_unaligned(AltTabInfo {
        size: SIZE as u32,
        items: list.entries.len() as i32,
        columns: list.columns as i32,
        rows: list.rows() as i32,
        focus_col: (list.selected % list.columns) as i32,
        focus_row: (list.selected / list.columns) as i32,
        width: SLOT,
        height: SLOT,
        start: POINT { x: EDGE, y: EDGE },
    });
    TRUE
}

pub unsafe extern "win64" fn GetAltTabInfoW(
    hwnd: HWND,
    index: i32,
    out: *mut AltTabInfo,
    text: LPWSTR,
    capacity: u32,
) -> BOOL {
    info(hwnd, index, out, text.cast(), capacity, false)
}
pub unsafe extern "win64" fn GetAltTabInfoA(
    hwnd: HWND,
    index: i32,
    out: *mut AltTabInfo,
    text: LPSTR,
    capacity: u32,
) -> BOOL {
    info(hwnd, index, out, text.cast(), capacity, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_queries_require_a_live_list_and_respect_output_lengths() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(
                crate::lookup("user32.dll", "GetAltTabInfo"),
                Some(GetAltTabInfoA as *const ())
            );
            let one = window::create_virtual_dialog_hwnd(
                "AltOwner",
                "First",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let two = window::create_virtual_dialog_hwnd(
                "AltOwner",
                "Second",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let popup = window::create_virtual_dialog_hwnd(
                "#32771",
                "",
                0,
                register_typed_host_wndproc(window_proc),
            ) as HWND;
            let mut bytes = [0xefu8; 42];
            let p = bytes.as_mut_ptr().add(1).cast::<AltTabInfo>();
            p.cast::<u32>().write_unaligned(40);
            let mut label = [0x7fu8; 10];
            assert_eq!(GetAltTabInfoA(popup, 0, p, label.as_mut_ptr(), 4), FALSE);
            let mut list = Switcher {
                hwnd: popup as usize,
                tid: crate::teb::thread_id(),
                entries: vec![one, two].into(),
                columns: 2,
                selected: 0,
            };
            step(&mut list, true);
            LISTS.lock().unwrap().push(list);
            assert_eq!(GetAltTabInfoA(popup, 2, p, label.as_mut_ptr(), 4), FALSE);
            assert_eq!(GetAltTabInfoA(popup, -1, p, label.as_mut_ptr(), 4), TRUE);
            assert_eq!(p.read_unaligned().focus_col, 1);
            assert_eq!(label, [0x7f; 10]);
            assert_eq!(GetAltTabInfoA(popup, 1, p, label.as_mut_ptr(), 4), TRUE);
            assert_eq!(&label[..5], b"Sec\0\x7f");
            assert_eq!(
                GetAltTabInfoW(popup, 0, p, label.as_mut_ptr().add(1).cast(), 3),
                TRUE
            );
            assert_eq!(&label[1..8], b"F\0i\0\0\0\x7f");
            assert_eq!(bytes[0], 0xef);
            assert_eq!(bytes[41], 0xef);
            window::DestroyWindow(popup);
            assert!(by_handle(popup as usize).is_none());
            window::DestroyWindow(one as HWND);
            window::DestroyWindow(two as HWND);
        }
    }
}
