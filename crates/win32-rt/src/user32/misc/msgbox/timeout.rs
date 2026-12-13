//! Finite message boxes use a real dialog on the caller's message queue.
//! Keep the timer on that window so cancellation, nested modality, WM_QUIT,
//! focus restoration, and guest button notifications use the ordinary pump.
//! See Wine 12.0-rc2 user32/msgbox.c and the six-argument Win64
//! MessageBoxTimeout[A/W] declarations, with a WORD language and DWORD delay.

use super::*;

const IDTIMEOUT: isize = 32000;
const IDICON: i32 = 20;
const IDTEXT: i32 = 0xffff;
const TIMER_ID: usize = 0x5342;

fn words(bytes: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
}
fn string(bytes: &mut Vec<u8>, text: &str) {
    for unit in text.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
}

fn template(text: &str, caption: &str, style: u32) -> (Vec<u8>, u32) {
    let buttons = box_buttons(style);
    let default = buttons
        .get(((style >> 8) & 3) as usize)
        .unwrap_or(&buttons[0])
        .1;
    let icon = match style & MB_ICONMASK {
        0x10 => 32513, // IDI_ERROR
        0x20 => 32514,
        0x30 => 32515,
        0x40 => 32516,
        _ => 0u32,
    };
    let (mut columns, mut rows) = (0, 0);
    for line in text.lines() {
        let units = line.encode_utf16().count();
        columns = columns.max(units.min(72) as u16);
        rows += units.max(1).div_ceil(72);
    }
    let inset = if icon != 0 { 32 } else { 8 };
    let width = (columns * 4 + inset + 10)
        .max(64 * buttons.len() as u16 + 12)
        .max(140);
    let height = (rows.clamp(2, 24) as u16 * 10 + 42).max(68);
    let mut bytes = Vec::new();
    // Standard DLGTEMPLATE, DS_CENTER | DS_MODALFRAME.
    let dialog_style = ws::POPUP | ws::CAPTION | ws::SYSMENU | 0x880;
    let mut ex = ws::EX_DLGMODALFRAME;
    if style & (0x40000 | 0x1000) != 0 {
        ex |= 8;
    } // WS_EX_TOPMOST
    if style & 0x100000 != 0 {
        ex |= 0x2000;
    } // WS_EX_RTLREADING
    bytes.extend_from_slice(&dialog_style.to_le_bytes());
    bytes.extend_from_slice(&ex.to_le_bytes());
    words(
        &mut bytes,
        &[
            buttons.len() as u16 + 1 + u16::from(icon != 0),
            0,
            0,
            width,
            height,
            0,
            0,
        ],
    );
    string(&mut bytes, caption);
    let mut item = |kind: u16, id: i32, extra: u32, [x, y, w, h]: [u16; 4], title: &str| {
        bytes.resize((bytes.len() + 3) & !3, 0);
        bytes.extend_from_slice(&(ws::VISIBLE | ws::CHILD | extra).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        words(&mut bytes, &[x, y, w, h, id as u16, 0xffff, kind]);
        // A leading 0xffff would turn the title into an ordinal field.
        if title.starts_with('\u{ffff}') {
            words(&mut bytes, &[0x200b]);
        }
        string(&mut bytes, title);
        words(&mut bytes, &[0]);
    };
    if icon != 0 {
        item(0x82, IDICON, controls::SS_ICON, [8, 10, 20, 20], "");
    }
    let align = if style & 0x80000 != 0 { 2 } else { 0 }; // MB_RIGHT
    item(
        0x82,
        IDTEXT,
        0x80 | align,
        [inset, 10, width - inset - 8, height - 38],
        text,
    );
    let mut left = (width - buttons.len() as u16 * 64) / 2;
    for &(label, id) in buttons {
        item(
            0x80,
            id,
            ws::TABSTOP | u32::from(id == default),
            [left + 2, height - 22, 60, 15],
            label,
        );
        left += 64;
    }
    (bytes, (icon << 16) | default as u32)
}

unsafe extern "win64" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let result = match msg {
        wm::INITDIALOG => {
            let delay = lp as u32;
            let default = ((lp as u64 >> 32) & 0xffff) as i32;
            let icon = lp as usize >> 48;
            if message::SetTimer(hwnd, TIMER_ID, delay, 0) == 0 {
                dialog::EndDialog(hwnd, 0);
                return 1;
            }
            if icon != 0 {
                let image = cursor::LoadIconW(std::ptr::null_mut(), icon as LPCWSTR);
                let target = dialog::GetDlgItem(hwnd, IDICON);
                if image != 0 && !target.is_null() {
                    message::send_message(target as usize, wm::STM_SETICON, image, 0);
                }
            }
            let button = dialog::GetDlgItem(hwnd, default);
            if !button.is_null() {
                input::SetFocus(button);
                return 0;
            }
            return 1;
        }
        wm::TIMER if wp == TIMER_ID => IDTIMEOUT,
        wm::COMMAND | wm::CLOSE => {
            let id = if msg == wm::CLOSE {
                IDCANCEL
            } else {
                (wp & 0xffff) as i32
            };
            if !(matches!(id, IDOK..=IDNO | IDTRYAGAIN | IDCONTINUE)) {
                return 1;
            }
            let target = dialog::GetDlgItem(hwnd, id);
            if target.is_null() {
                if id != IDCANCEL || dialog::GetDlgItem(hwnd, IDOK).is_null() {
                    return 1;
                }
                IDOK as isize
            } else {
                if msg == wm::COMMAND && ((wp >> 16) != 0 || (lp != 0 && lp as HWND != target)) {
                    return 1;
                }
                id as isize
            }
        }
        _ => return 0,
    };
    message::KillTimer(hwnd, TIMER_ID);
    dialog::EndDialog(hwnd, result);
    1
}

unsafe fn show_timeout(request: Result<Request, u32>, delay: u32) -> i32 {
    if delay == 0 || delay == u32::MAX {
        return show(request);
    }
    let request = match request {
        Ok(r) => r,
        Err(error) => {
            set_error(error);
            return 0;
        }
    };
    let owner = request.owner as HWND;
    request.present(|text, caption, style| {
        let (bytes, options) = template(
            text.as_deref().unwrap_or(""),
            caption.as_deref().unwrap_or("Error"),
            style,
        );
        let init = ((options as u64) << 32) | delay as u64;
        let result = dialog::run_modal_dialog(
            std::ptr::null_mut(),
            bytes.as_ptr(),
            Some(bytes.len()),
            owner,
            register_typed_host_wndproc(proc),
            init as isize,
            false,
        );
        result.max(0) as i32
    })
}

pub unsafe extern "win64" fn MessageBoxTimeoutA(
    owner: HWND,
    text: LPCSTR,
    caption: LPCSTR,
    style: u32,
    language: u16,
    delay: u32,
) -> i32 {
    show_timeout(
        Request::read(
            owner as usize,
            0,
            text as usize,
            caption as usize,
            style,
            language,
            true,
        ),
        delay,
    )
}

pub unsafe extern "win64" fn MessageBoxTimeoutW(
    owner: HWND,
    text: LPCWSTR,
    caption: LPCWSTR,
    style: u32,
    language: u16,
    delay: u32,
) -> i32 {
    show_timeout(
        Request::read(
            owner as usize,
            0,
            text as usize,
            caption as usize,
            style,
            language,
            false,
        ),
        delay,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timed_message_uses_dialog_queue_and_preserves_owner() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let owner = window::create_virtual_dialog_hwnd(
                "TimerOwner",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let start = std::time::Instant::now();
            assert_eq!(
                MessageBoxTimeoutA(
                    owner,
                    c"Timed".as_ptr().cast(),
                    c"Title".as_ptr().cast(),
                    0x124,
                    0x409,
                    16
                ),
                32000
            );
            assert!(start.elapsed().as_millis() >= 14);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(window::DestroyWindow(owner), TRUE);
            assert_eq!(
                MessageBoxTimeoutW(owner, std::ptr::null(), std::ptr::null(), 0, 0, 1),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(
                MessageBoxTimeoutW(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    7,
                    0,
                    1
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_FLAGS);
        }
    }
}
