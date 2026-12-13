//! IME soft keyboards are guest popup windows with ordinary BUTTON
//! controls. Only layouts advertising UI_CAP_SOFTKBD (immdev.h) admit
//! creation. Key labels come from IMC_SETSOFTKBDDATA. No host keyboard
//! state is edited and no key events leave the owning guest thread.

use super::*;
use crate::user32::{self, class, defproc, guest, input, wm, ws, RECT};

const SHIFT: u8 = 0x10;
const KEYS: &[&[u8]] = &[
    &[0xc0, 49, 50, 51, 52, 53, 54, 55, 56, 57, 48, 0xbd, 0xbb, 8],
    &[9, 81, 87, 69, 82, 84, 89, 85, 73, 79, 80, 0xdb, 0xdd, 0xdc],
    &[65, 83, 68, 70, 71, 72, 74, 75, 76, 0xba, 0xde, 13],
    &[SHIFT, 90, 88, 67, 86, 66, 78, 77, 0xbc, 0xbe, 0xbf, 0x20],
];

const DEFAULT_GUI_FONT: i32 = 17;
const LOGFONTW_SIZE: usize = 92;

#[derive(Clone)]
struct Keyboard {
    owner: usize,
    pages: usize,
    page: usize,
    subtype: isize,
    font: [u8; LOGFONTW_SIZE],
    hfont: usize,
    labels: [[u16; 256]; 2],
    buttons: Vec<(usize, u8)>,
}

unsafe fn default_logfont() -> [u8; LOGFONTW_SIZE] {
    let mut font = [0u8; LOGFONTW_SIZE];
    let stock = crate::misc::gdi32::GetStockObject(DEFAULT_GUI_FONT);
    if stock != 0 {
        crate::misc::gdi32::GetObjectW(stock, LOGFONTW_SIZE as i32, font.as_mut_ptr());
    }
    font
}

fn boards() -> &'static Mutex<HashMap<usize, Keyboard>> {
    static BOARDS: OnceLock<Mutex<HashMap<usize, Keyboard>>> = OnceLock::new();
    BOARDS.get_or_init(Default::default)
}

unsafe fn refresh(keyboard: &Keyboard) {
    for &(id, key) in &keyboard.buttons {
        let text = match key {
            8 => "⌫".into(),
            9 => "Tab".into(),
            13 => "↵".into(),
            SHIFT => if keyboard.page == 1 { "⇧" } else { "Shift" }.into(),
            32 => "Space".into(),
            _ => char::from_u32(keyboard.labels[keyboard.page][key as usize] as u32)
                .filter(|c| !c.is_control())
                .map(|c| c.to_string())
                .unwrap_or_default(),
        };
        window::SetWindowTextW(id as HWND, crate::strings::to_wide_z(&text).as_ptr());
        let enabled = !text.is_empty() && (key != SHIFT || keyboard.pages == 2);
        window::EnableWindow(id as HWND, enabled as BOOL);
    }
}

unsafe fn control(hwnd: HWND, command: usize, lp: isize) -> isize {
    let id = hwnd as usize;
    match command {
        0x11 => {
            let address = lp as usize;
            if !guest::valid(address, LOGFONTW_SIZE, true) {
                return 1;
            }
            let font = {
                let list = crate::thread::defer_lock(boards());
                let Some(board) = list.get(&id) else {
                    return 1;
                };
                board.font
            };
            (address as *mut [u8; LOGFONTW_SIZE]).write_unaligned(font);
            0
        }
        0x12 => {
            let address = lp as usize;
            if !guest::valid(address, LOGFONTW_SIZE, false) {
                return 1;
            }
            let font = (address as *const [u8; LOGFONTW_SIZE]).read_unaligned();
            let new_hfont = crate::misc::gdi32::CreateFontIndirectW(font.as_ptr());
            if new_hfont == 0 {
                return 1;
            }
            let update = {
                let mut list = crate::thread::defer_lock(boards());
                let Some(board) = list.get_mut(&id) else {
                    drop(list);
                    crate::misc::gdi32::DeleteObject(new_hfont);
                    return 1;
                };
                board.font = font;
                let old = std::mem::replace(&mut board.hfont, new_hfont);
                (old, board.buttons.clone())
            };
            for (child, _) in update.1 {
                message::SendMessageW(child as HWND, wm::SETFONT, new_hfont, 1);
            }
            if update.0 != 0 {
                crate::misc::gdi32::DeleteObject(update.0);
            }
            0
        }
        0x13 => {
            let mut rect = RECT::new(0, 0, 0, 0);
            if window::GetWindowRect(hwnd, &mut rect) == FALSE {
                return -1;
            }
            ((rect.left as u16 as u32) | ((rect.top as u16 as u32) << 16)) as isize
        }
        0x14 => {
            (window::SetWindowPos(
                hwnd,
                ptr::null_mut(),
                lp as i16 as i32,
                (lp >> 16) as i16 as i32,
                0,
                0,
                window::SWP_NOSIZE | window::SWP_NOACTIVATE | window::SWP_NOZORDER,
            ) == FALSE) as isize
        }
        0x15 | 0x16 => {
            let mut list = crate::thread::defer_lock(boards());
            let Some(board) = list.get_mut(&id) else {
                return -1;
            };
            let old = board.subtype;
            if command == 0x16 {
                board.subtype = lp;
            }
            old
        }
        0x18 => {
            let address = lp as usize;
            if !guest::valid(address, 4, false) {
                return 1;
            }
            let n = (address as *const u32).read_unaligned() as usize;
            if !(1..=2).contains(&n) || !guest::valid(address, 4 + 512 * n, false) {
                return 1;
            }
            let snapshot = {
                let mut list = crate::thread::defer_lock(boards());
                let Some(board) = list.get_mut(&id) else {
                    return 1;
                };
                if n != board.pages {
                    return 1;
                }
                for i in 0..n {
                    board.labels[i] =
                        ((address + 4 + 512 * i) as *const [u16; 256]).read_unaligned();
                }
                board.page = 0;
                board.clone()
            };
            refresh(&snapshot);
            0
        }
        _ => {
            log::warn!("IMM soft keyboard: unrecognized WM_IME_CONTROL command {command:#x}");
            defproc::DefWindowProcW(hwnd, 0x283, command, lp)
        }
    }
}

unsafe fn command(hwnd: HWND, wp: usize, lp: isize) {
    if wp > 255 || lp == 0 {
        return;
    }
    let key = wp as u8;
    let snapshot = {
        let mut list = crate::thread::defer_lock(boards());
        let Some(board) = list.get_mut(&(hwnd as usize)) else {
            return;
        };
        if !board.buttons.contains(&(lp as usize, key)) {
            return;
        }
        if key == SHIFT && board.pages == 2 {
            board.page ^= 1;
        }
        board.clone()
    };
    if key == SHIFT {
        refresh(&snapshot);
        return;
    }
    if !matches!(key, 8 | 9 | 13 | 32) && snapshot.labels[snapshot.page][key as usize] == 0 {
        return;
    }
    let focus = input::GetFocus() as usize;
    let target =
        if focus != 0 && focus != hwnd as usize && !window::is_child_of(focus, hwnd as usize) {
            focus
        } else {
            snapshot.owner
        };
    if !window::get(target).is_some_and(|w| w.tid == crate::teb::thread_id()) {
        return;
    }
    let scan = input::MapVirtualKeyW(wp as u32, 0);
    let bits = 1 | ((scan as isize & 255) << 16);
    if input::soft_key_blocked() {
        return;
    }
    let q = message::current_queue();
    let post = |message, wparam, lparam| {
        q.post_input(message::InputMsg {
            msg: user32::MSG {
                hwnd: target,
                message,
                wparam,
                lparam,
                time: crate::kernel32::time::GetTickCount(),
                ..Default::default()
            },
            ..Default::default()
        });
    };
    if snapshot.page == 1 {
        post(wm::KEYDOWN, SHIFT as usize, 0x2a0001);
    }
    post(wm::KEYDOWN, wp, bits);
    post(wm::KEYUP, wp, bits | 0xc000_0000);
    if snapshot.page == 1 {
        post(wm::KEYUP, SHIFT as usize, 0xc02a0001);
    }
}

unsafe extern "win64" fn proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    match msg {
        wm::MOUSEACTIVATE => 3, // MA_NOACTIVATE
        0x283 => control(hwnd, wp, lp),
        wm::COMMAND => {
            command(hwnd, wp, lp);
            0
        }
        wm::NCDESTROY => {
            let removed = crate::thread::defer_lock(boards()).remove(&(hwnd as usize));
            if let Some(keyboard) = removed {
                if keyboard.hfont != 0 {
                    crate::misc::gdi32::DeleteObject(keyboard.hfont);
                }
                if window::exists(keyboard.owner) {
                    message::SendMessageW(keyboard.owner as HWND, WM_IME_NOTIFY, 0x11, 0);
                }
            }
            defproc::DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => defproc::DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn keyboard_class(name: &str) -> Option<u16> {
    let proc = user32::register_typed_host_wndproc(proc);
    let key = class::ClassName::Name(name.to_owned());
    if class::find(&key).is_none() {
        class::register(class::ClassDesc {
            name: name.to_owned(),
            style: 0,
            wndproc: proc,
            cls_extra: 0,
            wnd_extra: 8,
            instance: 0,
            icon: 0,
            icon_sm: 0,
            cursor: 0,
            background: 16,
            menu_name: 0,
            unicode: true,
        });
    }
    class::find(&key)
        .filter(|c| c.wndproc.load(Ordering::Acquire) == proc)
        .map(|c| c.atom)
}

unsafe fn create(pages: usize, owner: usize, x: i32, y: i32) -> HWND {
    let Some(class) = keyboard_class(if pages == 1 { "SoftKbdT1" } else { "SoftKbdC1" }) else {
        return ptr::null_mut();
    };
    let unit = (window::GetDpiForSystem() as i32).clamp(72, 480) / 3;
    let ex_style = ws::EX_TOOLWINDOW | ws::EX_TOPMOST | 0x0800_0000; // WS_EX_NOACTIVATE
    let h = window::CreateWindowExW(
        ex_style,
        class as usize as LPCWSTR,
        ptr::null(),
        ws::POPUP | ws::BORDER,
        x,
        y,
        14 * unit + 8,
        4 * unit + 8,
        owner as HWND,
        0,
        ptr::null_mut(),
        ptr::null_mut(),
    );
    if h.is_null() {
        return h;
    }
    let mut board = Keyboard {
        owner,
        pages,
        page: 0,
        subtype: 0,
        font: default_logfont(),
        hfont: 0,
        labels: [[0; 256]; 2],
        buttons: Vec::new(),
    };
    let button = crate::strings::to_wide_z("Button");
    for (row, keys) in KEYS.iter().enumerate() {
        let width = 14 * unit / keys.len() as i32;
        for (column, &key) in keys.iter().enumerate() {
            let child = window::CreateWindowExW(
                0,
                button.as_ptr(),
                ptr::null(),
                ws::CHILD | ws::VISIBLE,
                3 + column as i32 * width,
                3 + row as i32 * unit,
                width - 1,
                unit - 1,
                h,
                key as usize,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if child.is_null() {
                window::DestroyWindow(h);
                return ptr::null_mut();
            }
            board.buttons.push((child as usize, key));
        }
    }
    crate::thread::defer_lock(boards()).insert(h as usize, board.clone());
    refresh(&board);
    h
}

// immdev.h gives the second parameter as HWND, unlike Wine's older UINT.
pub unsafe extern "win64" fn ImmCreateSoftKeyboard(kind: u32, owner: HWND, x: i32, y: i32) -> HWND {
    if !matches!(kind, 1 | 2) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    if !owner.is_null()
        && !window::get(owner as usize).is_some_and(|w| w.tid == crate::teb::thread_id())
    {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return ptr::null_mut();
    }
    let layout = input::GetKeyboardLayout(0);
    if ImmGetProperty(layout, 16) & 0x10000 == 0 {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return ptr::null_mut();
    }
    create(kind as usize, owner as usize, x, y)
}

fn valid(hwnd: HWND) -> bool {
    if window::get(hwnd as usize).is_some_and(|w| w.tid == crate::teb::thread_id())
        && crate::thread::defer_lock(boards()).contains_key(&(hwnd as usize))
    {
        true
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        false
    }
}

pub unsafe extern "win64" fn ImmShowSoftKeyboard(hwnd: HWND, show: i32) -> BOOL {
    if !valid(hwnd) {
        return FALSE;
    }
    let how = if show == window::SW_SHOW {
        window::SW_SHOWNOACTIVATE
    } else {
        show
    };
    window::ShowWindow(hwnd, how)
}

pub unsafe extern "win64" fn ImmDestroySoftKeyboard(hwnd: HWND) -> BOOL {
    if !valid(hwnd) {
        return FALSE;
    }
    window::DestroyWindow(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_keyboard_requires_layout_support_and_owns_an_immutable_copy() {
        let _guard = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert!(ImmCreateSoftKeyboard(3, ptr::null_mut(), 0, 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(ImmCreateSoftKeyboard(1, ptr::null_mut(), 0, 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let id = window::create_virtual_dialog_hwnd(
                "rt_keyboard",
                "",
                0,
                user32::register_typed_host_wndproc(proc),
            );
            let h = id as HWND;
            assert_eq!(ImmDestroySoftKeyboard(h), FALSE);
            crate::thread::defer_lock(boards()).insert(
                id,
                Keyboard {
                    owner: 0,
                    pages: 2,
                    page: 0,
                    subtype: 0,
                    font: default_logfont(),
                    hfont: 0,
                    labels: [[0; 256]; 2],
                    buttons: Vec::new(),
                },
            );
            let mut font_raw = [0u8; LOGFONTW_SIZE + 2];
            let font_ptr = font_raw.as_mut_ptr().add(1);
            assert_eq!(control(h, 0x11, 0), 1);
            assert_eq!(control(h, 0x11, font_ptr as isize), 0);
            assert_eq!(
                font_ptr.cast::<[u8; LOGFONTW_SIZE]>().read_unaligned(),
                default_logfont()
            );
            let mut custom = [0u8; LOGFONTW_SIZE];
            custom[..4].copy_from_slice(&(-16i32).to_le_bytes());
            for (i, u) in "Consolas".encode_utf16().enumerate() {
                custom[28 + i * 2..30 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            font_ptr.cast::<[u8; LOGFONTW_SIZE]>().write_unaligned(custom);
            assert_eq!(control(h, 0x12, 0), 1);
            assert_eq!(control(h, 0x12, font_ptr as isize), 0);
            let hfont = crate::thread::defer_lock(boards())[&id].hfont;
            assert_ne!(hfont, 0);
            assert_eq!(crate::misc::gdi32::GetObjectType(hfont), 6);
            font_raw.fill(0);
            assert_eq!(control(h, 0x11, font_ptr as isize), 0);
            assert_eq!(
                font_ptr.cast::<[u8; LOGFONTW_SIZE]>().read_unaligned(),
                custom
            );
            assert_eq!(control(h, 0x99, 0), 0);
            let mut raw = [0u8; 1030];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(1);
            assert_eq!(control(h, 0x18, p as isize), 1);
            p.cast::<u32>().write_unaligned(2);
            p.add(4 + 512 + 130).cast::<u16>().write_unaligned(0x65e5);
            assert_eq!(control(h, 0x18, p as isize), 0);
            raw.fill(0);
            assert_eq!(
                crate::thread::defer_lock(boards())[&id].labels[1][65],
                0x65e5
            );
            assert_eq!(control(h, 0x16, 9), 0);
            assert_eq!(control(h, 0x15, 0), 9);
            assert_eq!(ImmDestroySoftKeyboard(h), TRUE);
            assert_eq!(crate::misc::gdi32::GetObjectType(hfont), 0);
            assert_eq!(ImmShowSoftKeyboard(h, window::SW_HIDE), FALSE);
            assert!(!crate::thread::defer_lock(boards()).contains_key(&id));
        }
    }
}
