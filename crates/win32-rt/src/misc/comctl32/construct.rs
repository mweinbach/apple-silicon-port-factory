//! Constructor and message handling from Wine 12.0-rc2
//! dlls/comctl32/{commctrl.c,toolbar.c,updown.c,imagelist.c}.
//! Copyright 1997, 2002 Dimitrie O. Paun, 1998 Juergen Schmied,
//! 1998-2000 Eric Kohl, 2000 Jason Mawdsley, 2001 and 2004 Michael Stefaniuc,
//! 2001 Charles Loep, 2004 Robert Shearman, 2009 Owen Rudge,
//! 2014-2015 Michael Müller. LGPL-2.1-or-later.

use super::{DefSubclassProc, RegisterClassNameW, RemoveWindowSubclass, SetWindowSubclass};
use crate::kernel32::memory::{IsBadReadPtr, IsBadWritePtr};
use crate::misc::{comctl32_v6 as v6, gdi32};
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::{cursor, message::SendMessageW, window, wm, ws, LPARAM, LRESULT, WPARAM};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::rc::Rc;

pub unsafe extern "win64" fn ImageList_DrawEx(
    himl: *mut c_void,
    i: i32,
    hdc_dst: usize,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    rgb_bk: u32,
    rgb_fg: u32,
    f_style: u32,
) -> BOOL {
    let mut params = v6::ImageListDrawParams {
        cb_size: std::mem::size_of::<v6::ImageListDrawParams>() as u32,
        himl,
        i,
        hdc_dst,
        x,
        y,
        cx: dx,
        cy: dy,
        x_bitmap: 0,
        y_bitmap: 0,
        rgb_bk,
        rgb_fg,
        f_style,
        dw_rop: 0x00cc_0020,
        f_state: 0,
        frame: 0,
        cr_effect: 0,
    };
    v6::ImageList_DrawIndirect(&mut params)
}

fn pack(lo: i32, hi: i32) -> isize {
    (lo as u16 as u32 | ((hi as u16 as u32) << 16)) as isize
}

// Window messages execute on the owning thread. Keep an Rc while dispatching
// because a buddy or a parent can destroy the control from a nested message.
thread_local! {
    static CONTROLS: RefCell<HashMap<usize, Rc<Control>>> = RefCell::new(HashMap::new());
}

enum Control {
    Toolbar(Toolbar),
    UpDown(UpDown),
}

unsafe extern "win64" fn control_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    if msg == wm::NCDESTROY {
        RemoveWindowSubclass(hwnd, control_proc as *const () as usize, id);
        CONTROLS.with_borrow_mut(|controls| controls.remove(&(hwnd as usize)));
    } else if msg >= wm::USER {
        let control = CONTROLS.with_borrow(|controls| controls.get(&(hwnd as usize)).cloned());
        if let Some(control) = control {
            let result = match control.as_ref() {
                Control::Toolbar(toolbar) => toolbar.message(msg - wm::USER, wp, lp),
                Control::UpDown(spin) => spin.message(msg - wm::USER, wp, lp),
            };
            if let Some(result) = result {
                return result;
            }
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe fn attach(hwnd: HWND, control: Control) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let proc = control_proc as *const () as usize;
    crate::register_native_va(proc as u64, proc);
    if SetWindowSubclass(hwnd, proc, 0, 0) == FALSE {
        window::DestroyWindow(hwnd);
        return false;
    }
    CONTROLS.with_borrow_mut(|controls| controls.insert(hwnd as usize, Rc::new(control)));
    true
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ToolbarButton {
    bitmap: i32,
    command: i32,
    state: u8,
    style: u8,
    reserved: [u8; 6],
    data: usize,
    string: isize,
}
const _: () = assert!(std::mem::size_of::<ToolbarButton>() == 32);

struct Button {
    raw: ToolbarButton,
    // A TBBUTTON may hold an integer string index or caller-owned text.
    text: Option<Rc<[u16]>>,
}

// Keep total control storage bounded even for overlapping guest strings and
// repeated TB_ADDBUTTONS messages. These are allocation limits in this host.
const BUTTON_LIMIT: usize = 65_536;
const LABEL_LIMIT: usize = 65_536;
const TEXT_BUDGET: usize = 8 * 1024 * 1024; // UTF-16 units, including terminators

unsafe fn read_label(src: *const u8, wide: bool, budget: usize) -> Option<Rc<[u16]>> {
    let unit = if wide { 2 } else { 1 };
    let limit = budget.min(LABEL_LIMIT);
    let mut len = 0;
    while len < limit {
        // Probe a page fragment before reading it. An unaligned UTF-16 unit
        // at the final byte of a page needs both pages to be readable.
        let p = src.wrapping_add(len * unit);
        let span = (4096 - (p as usize & 4095)) / unit;
        let units = span.max(1).min(limit - len);
        if IsBadReadPtr(p.cast(), units * unit) != FALSE {
            return None;
        }
        for i in 0..units {
            let zero = if wide {
                p.cast::<u16>().add(i).read_unaligned() == 0
            } else {
                p.add(i).read() == 0
            };
            if zero {
                let n = len + i;
                let text = if wide {
                    let mut copy = Vec::<u16>::new();
                    copy.try_reserve_exact(n + 1).ok()?;
                    for j in 0..=n {
                        copy.push(src.cast::<u16>().add(j).read_unaligned());
                    }
                    copy
                } else {
                    to_wide_z(&String::from_utf8_lossy(std::slice::from_raw_parts(src, n)))
                };
                return Some(text.into());
            }
        }
        len += units;
    }
    None
}

struct Toolbar {
    stride: Cell<usize>,
    bitmap: Cell<(i32, i32)>,
    size: Cell<(i32, i32)>,
    buttons: RefCell<Vec<Button>>,
    text_units: Cell<usize>,
    images: Cell<*mut c_void>,
}

impl Drop for Toolbar {
    fn drop(&mut self) {
        let list = self.images.get();
        if !list.is_null() {
            unsafe { v6::ImageList_Destroy(list) };
        }
    }
}

impl Toolbar {
    unsafe fn add_buttons(&self, count: usize, src: *const u8, wide: bool) -> LRESULT {
        let stride = self.stride.get();
        let Some(bytes) = count.checked_mul(stride) else {
            return 0;
        };
        if count == 0
            || src.is_null()
            || count > BUTTON_LIMIT - self.buttons.borrow().len()
            || IsBadReadPtr(src.cast(), bytes) != FALSE
        {
            return 0;
        }
        let mut staged = Vec::new();
        let mut labels = HashMap::<isize, Rc<[u16]>>::new();
        let mut text_units = self.text_units.get();
        if staged.try_reserve_exact(count).is_err() {
            return 0;
        }
        for i in 0..count {
            let mut raw = ToolbarButton::default();
            std::ptr::copy_nonoverlapping(
                src.add(i * stride),
                std::ptr::addr_of_mut!(raw).cast(),
                stride,
            );
            raw.reserved = [0; 6];
            let text = if raw.string > 0xffff {
                let text = if let Some(label) = labels.get(&raw.string) {
                    label.clone()
                } else {
                    let Some(label) =
                        read_label(raw.string as *const u8, wide, TEXT_BUDGET - text_units)
                    else {
                        return 0;
                    };
                    text_units += label.len();
                    labels.insert(raw.string, label.clone());
                    label
                };
                raw.string = text.as_ptr() as isize;
                Some(text)
            } else {
                None
            };
            staged.push(Button { raw, text });
        }
        let mut buttons = self.buttons.borrow_mut();
        if buttons.try_reserve(count).is_err() {
            return 0;
        }
        buttons.append(&mut staged);
        self.text_units.set(text_units);
        1
    }

    unsafe fn add_bitmap(&self, input: *const usize) -> LRESULT {
        if input.is_null() || IsBadReadPtr(input.cast(), std::mem::size_of::<[usize; 2]>()) != FALSE
        {
            return -1;
        }
        let [instance, id] = input.cast::<[usize; 2]>().read_unaligned();
        // HINST_COMMCTRL selects the common-control DLL's stock bitmap resources.
        // The built-in has no such resource section.
        if instance == usize::MAX {
            return -1;
        }
        let bitmap = if instance == 0 {
            id
        } else {
            cursor::LoadBitmapW(instance as HINSTANCE, id as LPCWSTR)
        };
        if bitmap == 0 || gdi32::GetObjectType(bitmap) != 7 {
            return -1;
        }
        let (width, height) = self.bitmap.get();
        if self.images.get().is_null() {
            self.images
                .set(v6::ImageList_Create(width, height, 0x20, 0, 4));
        }
        let index = v6::ImageList_Add(self.images.get(), bitmap, 0);
        if instance != 0 {
            gdi32::DeleteObject(bitmap);
        }
        index as LRESULT
    }

    unsafe fn message(&self, offset: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let index = || {
            self.buttons
                .borrow()
                .iter()
                .position(|b| b.raw.command == wp as i32)
        };
        Some(match offset {
            1 | 2 | 17 => {
                // TB_ENABLEBUTTON, TB_CHECKBUTTON, TB_SETSTATE
                let Some(i) = index() else { return Some(0) };
                let mut buttons = self.buttons.borrow_mut();
                let state = &mut buttons[i].raw.state;
                if offset == 17 {
                    *state = lp as u8;
                } else {
                    let mask = if offset == 1 { 4 } else { 1 };
                    *state = (*state & !mask) | if lp as u16 == 0 { 0 } else { mask };
                }
                1
            }
            9 | 10 | 18 | 25 | 44 => {
                let Some(i) = index() else {
                    return Some(if offset < 18 { 0 } else { -1 });
                };
                let button = self.buttons.borrow()[i].raw;
                match offset {
                    9 => (button.state & 4 != 0) as isize,
                    10 => (button.state & 1 != 0) as isize,
                    18 => button.state as isize,
                    25 => i as isize,
                    _ => button.bitmap as isize,
                }
            }
            19 => self.add_bitmap(lp as *const usize), // TB_ADDBITMAP
            20 | 68 => self.add_buttons(wp, lp as *const u8, offset == 68),
            22 => {
                let mut buttons = self.buttons.borrow_mut();
                if wp >= buttons.len() {
                    return Some(0);
                }
                if let Some(text) = buttons.remove(wp).text {
                    if Rc::strong_count(&text) == 1 {
                        self.text_units.set(self.text_units.get() - text.len());
                    }
                }
                1
            }
            23 => {
                // TB_GETBUTTON
                let buttons = self.buttons.borrow();
                let Some(button) = buttons.get(wp) else {
                    return Some(0);
                };
                if lp == 0
                    || IsBadWritePtr(lp as *mut c_void, std::mem::size_of::<ToolbarButton>())
                        != FALSE
                {
                    return Some(0);
                }
                (lp as *mut ToolbarButton).write_unaligned(button.raw);
                1
            }
            24 => self.buttons.borrow().len() as isize, // TB_BUTTONCOUNT
            30 => {
                // TB_BUTTONSTRUCTSIZE
                // CreateToolbar predates iString and passes CCSIZEOF_STRUCT(TBBUTTON,dwData).
                self.stride.set(if wp == 24 { 24 } else { 32 });
                0
            }
            31 | 32 => {
                // TB_SETBUTTONSIZE, TB_SETBITMAPSIZE
                let (mut x, mut y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
                if x < -1 || y < -1 {
                    return Some(0);
                }
                let (old_x, old_y) = self.bitmap.get();
                if x == -1 {
                    x = old_x;
                }
                if y == -1 {
                    y = old_y;
                }
                if offset == 32 {
                    self.bitmap.set((x.max(1), y.max(1)));
                    self.size.set((x.max(1) + 7, y.max(1) + 6));
                } else {
                    self.size.set((x.max(old_x + 7), y.max(old_y + 6)));
                }
                1
            }
            49 if wp == 0 => self.images.get() as isize, // TB_GETIMAGELIST
            58 => {
                let (x, y) = self.size.get();
                pack(x, y)
            }
            75 => {
                // TB_GETBUTTONTEXTW
                let Some(i) = index() else { return Some(-1) };
                let buttons = self.buttons.borrow();
                let Some(text) = &buttons[i].text else {
                    return Some(-1);
                };
                if lp != 0 {
                    if IsBadWritePtr(lp as *mut c_void, text.len() * 2) != FALSE {
                        return Some(-1);
                    }
                    std::ptr::copy(text.as_ptr().cast::<u8>(), lp as *mut u8, text.len() * 2);
                }
                (text.len() - 1) as isize
            }
            86 => pack(7, 6),
            _ => return None,
        })
    }
}

pub unsafe extern "win64" fn CreateToolbarEx(
    parent: HWND,
    style: u32,
    id: u32,
    n_bitmaps: i32,
    bitmap_instance: HINSTANCE,
    bitmap_id: usize,
    buttons: *const u8,
    button_count: i32,
    mut dx_button: i32,
    mut dy_button: i32,
    mut dx_bitmap: i32,
    mut dy_bitmap: i32,
    struct_size: u32,
) -> HWND {
    let class = to_wide_z("ToolbarWindow32");
    if !(0..=BUTTON_LIMIT as i32).contains(&button_count)
        || (button_count > 0 && buttons.is_null())
        || RegisterClassNameW(class.as_ptr()) == 0
    {
        return null_mut();
    }
    let hwnd = window::CreateWindowExW(
        0,
        class.as_ptr(),
        null(),
        style | ws::CHILD,
        0,
        0,
        100,
        30,
        parent,
        id as usize,
        null_mut(),
        null_mut(),
    );
    let state = Toolbar {
        stride: Cell::new(32),
        bitmap: Cell::new((16, 16)),
        size: Cell::new((23, 22)),
        buttons: RefCell::new(Vec::new()),
        text_units: Cell::new(0),
        images: Cell::new(null_mut()),
    };
    if !attach(hwnd, Control::Toolbar(state)) {
        return null_mut();
    }
    SendMessageW(hwnd, wm::USER + 30, struct_size as usize, 0);
    if dx_bitmap < 0 {
        dx_bitmap = 16;
    }
    if dy_bitmap < 0 {
        dy_bitmap = 16;
    }
    if dx_bitmap == 0 || dy_bitmap == 0 {
        (dx_bitmap, dy_bitmap) = (16, 16);
    }
    SendMessageW(hwnd, wm::USER + 32, 0, pack(dx_bitmap, dy_bitmap));
    if dx_button < 0 {
        dx_button = dx_bitmap;
    }
    if dy_button < 0 {
        dy_button = dy_bitmap;
    }
    // Wine matches Windows by sending TB_SETBITMAPSIZE a second time.
    if dx_button != 0 && dy_button != 0 {
        SendMessageW(hwnd, wm::USER + 32, 0, pack(dx_button, dy_button));
    }
    if n_bitmaps > 0 || bitmap_instance as usize == usize::MAX {
        let input = [bitmap_instance as usize, bitmap_id];
        if SendMessageW(
            hwnd,
            wm::USER + 19,
            n_bitmaps as usize,
            input.as_ptr() as isize,
        ) < 0
        {
            window::DestroyWindow(hwnd);
            return null_mut();
        }
    }
    if button_count > 0
        && SendMessageW(hwnd, wm::USER + 68, button_count as usize, buttons as isize) == 0
    {
        window::DestroyWindow(hwnd);
        return null_mut();
    }
    hwnd
}

struct UpDown {
    style: u32,
    buddy: Cell<HWND>,
    min: Cell<i32>,
    max: Cell<i32>,
    pos: Cell<i32>,
    base: Cell<u32>,
    unicode: Cell<bool>,
}

impl UpDown {
    fn clamp(&self, value: i32) -> i32 {
        let (a, b) = (self.min.get(), self.max.get());
        value.clamp(a.min(b), a.max(b))
    }

    unsafe fn integer_buddy(&self) -> Option<(HWND, bool)> {
        const UDS_SETBUDDYINT: u32 = 2;
        let buddy = self.buddy.get();
        if self.style & UDS_SETBUDDYINT == 0 || window::IsWindow(buddy) == FALSE {
            return None;
        }
        let mut name = [0u16; 40];
        let n = window::GetClassNameW(buddy, name.as_mut_ptr(), 40).max(0) as usize;
        Some((
            buddy,
            String::from_utf16_lossy(&name[..n]).eq_ignore_ascii_case("ListBox"),
        ))
    }

    unsafe fn separator() -> char {
        let mut chars = [0u16; 4];
        // LOCALE_USER_DEFAULT / LOCALE_STHOUSAND
        crate::kernel32::string::GetLocaleInfoW(0x400, 0x0f, chars.as_mut_ptr(), 4);
        char::from_u32(chars[0] as u32)
            .filter(|c| *c != '\0')
            .unwrap_or(',')
    }

    unsafe fn write_buddy(&self) {
        const UDS_NOTHOUSANDS: u32 = 0x80;
        let Some((buddy, list)) = self.integer_buddy() else {
            return;
        };
        let pos = self.pos.get();
        if list {
            SendMessageW(buddy, 0x0186, pos as WPARAM, 0); // LB_SETCURSEL
            return;
        }
        let text = if self.base.get() == 16 {
            format!("0x{:04X}", pos as u32)
        } else if self.style & UDS_NOTHOUSANDS == 0 && pos.unsigned_abs() >= 1000 {
            let digits = pos.unsigned_abs().to_string();
            let mut out = String::new();
            let sep = Self::separator();
            if pos < 0 {
                out.push('-');
            }
            for (i, ch) in digits.chars().enumerate() {
                if i != 0 && (digits.len() - i) % 3 == 0 {
                    out.push(sep);
                }
                out.push(ch);
            }
            out
        } else {
            pos.to_string()
        };
        let text = to_wide_z(&text);
        let mut old = [0u16; 20];
        window::GetWindowTextW(buddy, old.as_mut_ptr(), 20);
        if !old.starts_with(&text) {
            window::SetWindowTextW(buddy, text.as_ptr());
        }
    }

    unsafe fn read_buddy(&self) -> Option<i32> {
        let (buddy, list) = self.integer_buddy()?;
        let value = if list {
            let index = SendMessageW(buddy, 0x019f, 0, 0) as i32; // LB_GETCARETINDEX
            if index < 0 {
                return None;
            }
            index
        } else {
            let mut text = [0u16; 20];
            let n = window::GetWindowTextW(buddy, text.as_mut_ptr(), 20);
            if n < 0 {
                return None;
            }
            let text = String::from_utf16_lossy(&text[..n as usize]).replace(Self::separator(), "");
            let text = text.trim_start();
            if text.is_empty() {
                0
            } else if self.base.get() == 16 {
                let text = text
                    .strip_prefix("0x")
                    .or_else(|| text.strip_prefix("0X"))
                    .unwrap_or(text);
                u32::from_str_radix(text, 16).ok()? as i32
            } else {
                text.parse().ok()?
            }
        };
        (self.clamp(value) == value).then_some(value)
    }

    unsafe fn message(&self, offset: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        Some(match offset {
            101 | 111 => {
                // UDM_SETRANGE / UDM_SETRANGE32
                let (min, max) = if offset == 101 {
                    ((lp >> 16) as i16 as i32, lp as i16 as i32)
                } else {
                    (wp as i32, lp as i32)
                };
                self.min.set(min);
                self.max.set(max);
                0
            }
            102 => pack(self.max.get(), self.min.get()),
            112 => {
                if wp != 0 {
                    (wp as *mut i32).write_unaligned(self.min.get());
                }
                if lp != 0 {
                    (lp as *mut i32).write_unaligned(self.max.get());
                }
                0
            }
            103 | 113 => {
                // UDM_SETPOS / UDM_SETPOS32
                let next = if offset == 103 {
                    lp as i16 as i32
                } else {
                    lp as i32
                };
                let old = self.pos.replace(self.clamp(next));
                self.write_buddy();
                self.clamp(old) as isize
            }
            104 | 114 => {
                // UDM_GETPOS / UDM_GETPOS32
                let buddy = self.read_buddy();
                if let Some(pos) = buddy {
                    self.pos.set(pos);
                }
                let pos = self.clamp(self.pos.get());
                let error = (buddy.is_none() || pos != self.pos.get()) as BOOL;
                if offset == 104 {
                    pack(pos, error)
                } else {
                    if lp != 0 {
                        (lp as *mut BOOL).write_unaligned(error);
                    }
                    pos as isize
                }
            }
            105 => {
                let buddy = if window::IsWindow(wp as HWND) != FALSE {
                    wp as HWND
                } else {
                    null_mut()
                };
                self.buddy.replace(buddy) as isize
            }
            106 => self.buddy.get() as isize,
            109 if wp == 10 || wp == 16 => {
                let old = self.base.replace(wp as u32);
                self.write_buddy();
                old as isize
            }
            110 => self.base.get() as isize,
            0x1c05 => self.unicode.replace(wp != 0) as isize, // CCM_SETUNICODEFORMAT
            0x1c06 => self.unicode.get() as isize,
            _ => return None,
        })
    }
}

pub unsafe extern "win64" fn CreateUpDownControl(
    style: u32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    parent: HWND,
    id: i32,
    instance: HINSTANCE,
    buddy: HWND,
    upper: i32,
    lower: i32,
    pos: i32,
) -> HWND {
    let class = to_wide_z("msctls_updown32");
    if RegisterClassNameW(class.as_ptr()) == 0 {
        return null_mut();
    }
    let hwnd = window::CreateWindowExW(
        0,
        class.as_ptr(),
        null(),
        style,
        x,
        y,
        cx,
        cy,
        parent,
        id as usize,
        instance,
        null_mut(),
    );
    let state = UpDown {
        style,
        buddy: Cell::new(null_mut()),
        min: Cell::new(100),
        max: Cell::new(0),
        pos: Cell::new(0),
        base: Cell::new(10),
        unicode: Cell::new(true),
    };
    if !attach(hwnd, Control::UpDown(state)) {
        return null_mut();
    }
    SendMessageW(hwnd, wm::USER + 105, buddy as usize, 0);
    SendMessageW(hwnd, wm::USER + 101, 0, pack(upper, lower));
    SendMessageW(hwnd, wm::USER + 103, 0, pack(pos, 0));
    hwnd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_batches_share_owned_labels_and_reject_bad_spans_atomically() {
        let bar = Toolbar {
            stride: Cell::new(32),
            bitmap: Cell::new((16, 16)),
            size: Cell::new((23, 22)),
            buttons: RefCell::new(Vec::new()),
            text_units: Cell::new(0),
            images: Cell::new(null_mut()),
        };
        let mut text = vec![0x41u16; LABEL_LIMIT];
        text[LABEL_LIMIT - 1] = 0;
        let raw = ToolbarButton {
            string: text.as_ptr() as isize,
            ..Default::default()
        };
        let batch = vec![raw; 32768];
        unsafe {
            for count in [usize::MAX, BUTTON_LIMIT + 1, 2] {
                assert_eq!(
                    bar.add_buttons(count, (usize::MAX - 12) as *const u8, true),
                    0
                );
            }
            let mut bad = [raw; 2];
            bad[1].string = isize::MAX - 1;
            assert_eq!(bar.add_buttons(2, bad.as_ptr().cast(), true), 0);
            assert!(bar.buttons.borrow().is_empty());
            assert_eq!(bar.text_units.get(), 0);
            assert_eq!(bar.add_buttons(batch.len(), batch.as_ptr().cast(), true), 1);
            text[0] = 0;
            let buttons = bar.buttons.borrow();
            assert_eq!(buttons.len(), batch.len());
            assert_eq!(buttons[0].raw.string, buttons[32767].raw.string);
            assert_eq!(buttons[0].text.as_ref().unwrap()[0], 0x41);
            assert_eq!(bar.text_units.get(), LABEL_LIMIT);
            drop(buttons);
            assert_eq!(bar.message(22, 32767, 0), Some(1));
            assert_eq!(bar.text_units.get(), LABEL_LIMIT);
            text.fill(0x41);
            assert_eq!(bar.add_buttons(1, batch.as_ptr().cast(), true), 0);
            assert_eq!(bar.buttons.borrow().len(), 32767);
        }
    }
}
