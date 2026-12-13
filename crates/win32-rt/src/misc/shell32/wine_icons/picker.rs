//! PickIconDlg (SHELL32.62). Wine 12.0-rc2 dlls/shell32/dialogs.c
//! (Copyright 2000 Juergen Schmied, LGPL-2.1-or-later) supplies the
//! signature only. This implementation uses USER32 dialog controls and
//! icon extraction, with no host file panel or DLL loading.
//! https://learn.microsoft.com/windows/win32/api/shlobj_core/nf-shlobj_core-pickicondlg

use super::{accessible, cursor, icon_path, optional_out, shell_dll, write_path, Icon};
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::{controls, dialog, message::SendMessageW, window, wm, ws, LPARAM, WPARAM};
use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use std::rc::Rc;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const FILE: i32 = 100;
const LOAD: i32 = 101;
const PREVIOUS: i32 = 102;
const NEXT: i32 = 103;
const RANGE: i32 = 104;
const SELECTED: i32 = 105;
const INDEX: i32 = 106;
const SHOW: i32 = 107;
const STATUS: i32 = 108;
const PREVIEW: i32 = 200;
const CHOOSE: i32 = 300;
const PAGE: usize = 12;
const MAX_UNITS: usize = 32768;

fn template() -> Vec<u8> {
    const BUTTON: u16 = 0x80;
    const EDIT: u16 = 0x81;
    const STATIC: u16 = 0x82;
    const DS_MODALFRAME: u32 = 0x80;
    const FIELD: u32 = ws::TABSTOP | ws::BORDER | controls::ES_AUTOHSCROLL;
    const PUSH: u32 = ws::TABSTOP;
    const ICON: u32 = controls::SS_ICON | controls::SS_CENTERIMAGE;

    fn words(data: &mut Vec<u8>, values: &[u16]) {
        data.extend(values.iter().flat_map(|v| v.to_le_bytes()));
    }

    // Standard DLGTEMPLATE, coordinates in dialog units. Every item starts
    // on a DWORD boundary. A numbered button gives each preview a keyboard
    // target even on hosts where image views don't send click notifications.
    let mut data = Vec::new();
    data.extend((ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME).to_le_bytes());
    data.extend(0u32.to_le_bytes());
    words(&mut data, &[0, 36, 30, 318, 207, 0, 0]);
    words(&mut data, &to_wide_z("Choose an icon"));
    let mut count = 0u16;
    let mut add = |class: u16, id: i32, style: u32, rect: [u16; 4], text: &str| {
        data.resize(data.len().next_multiple_of(4), 0);
        data.extend((ws::CHILD | ws::VISIBLE | style).to_le_bytes());
        data.extend(0u32.to_le_bytes());
        words(&mut data, &rect);
        words(&mut data, &[id as u16, 0xffff, class]);
        words(&mut data, &to_wide_z(text));
        words(&mut data, &[0]);
        count += 1;
    };
    add(
        STATIC,
        400,
        0,
        [10, 7, 296, 12],
        "Icon file (ICO, EXE or DLL)",
    );
    add(EDIT, FILE, FIELD, [10, 21, 249, 16], "");
    add(BUTTON, LOAD, PUSH, [264, 20, 44, 18], "&Load");
    add(BUTTON, PREVIOUS, PUSH, [10, 43, 58, 17], "&Previous");
    add(STATIC, RANGE, controls::SS_CENTER, [71, 46, 175, 13], "");
    add(BUTTON, NEXT, PUSH, [250, 43, 58, 17], "&Next");
    for i in 0..PAGE as u16 {
        let x = 10 + 50 * (i % 6);
        let y = 65 + 46 * (i / 6);
        add(
            STATIC,
            PREVIEW + i as i32,
            ICON | controls::SS_NOTIFY,
            [x + 10, y, 26, 24],
            "",
        );
        add(BUTTON, CHOOSE + i as i32, PUSH, [x, y + 24, 46, 16], "");
    }
    add(STATIC, SELECTED, ICON, [10, 160, 31, 28], "");
    add(STATIC, 401, 0, [46, 166, 51, 13], "Icon index");
    add(
        EDIT,
        INDEX,
        FIELD | controls::ES_NUMBER,
        [98, 164, 44, 16],
        "",
    );
    add(BUTTON, SHOW, PUSH, [146, 163, 43, 18], "&Show");
    add(
        BUTTON,
        IDOK,
        PUSH | controls::BS_DEFPUSHBUTTON,
        [204, 163, 49, 18],
        "OK",
    );
    add(BUTTON, IDCANCEL, PUSH, [258, 163, 50, 18], "Cancel");
    add(STATIC, STATUS, 0, [46, 186, 262, 15], "");
    data[8..10].copy_from_slice(&count.to_le_bytes());
    data
}

unsafe fn text(hwnd: HWND, control: i32, value: &str) {
    dialog::SetDlgItemTextW(hwnd, control, to_wide_z(value).as_ptr());
}

unsafe fn field(hwnd: HWND, control: i32, limit: usize) -> Option<String> {
    let child = dialog::GetDlgItem(hwnd, control);
    if child.is_null() {
        return None;
    }
    let n = usize::try_from(window::GetWindowTextLengthW(child)).ok()?;
    if n == 0 || n >= limit {
        return None;
    }
    let mut data = vec![0u16; n + 1];
    let read = dialog::GetDlgItemTextW(hwnd, control, data.as_mut_ptr(), data.len() as i32);
    if read as usize != n {
        return None;
    }
    String::from_utf16(&data[..n]).ok()
}

unsafe fn enable(hwnd: HWND, id: i32, enabled: bool) {
    let child = dialog::GetDlgItem(hwnd, id);
    if !child.is_null() {
        window::EnableWindow(child, i32::from(enabled));
    }
}

unsafe fn set_image(hwnd: HWND, id: i32, icon: usize) {
    let child = dialog::GetDlgItem(hwnd, id);
    if !child.is_null() {
        SendMessageW(child, wm::STM_SETICON, icon, 0);
    }
}

struct Picker {
    file: String,
    first: usize,
    count: usize,
    icons: [Icon; PAGE],
    selection: Option<usize>,
    result: Option<(String, i32)>,
    initial: i32,
    capacity: usize,
    require_native: bool,
}

impl Picker {
    fn new(file: String, initial: i32, capacity: usize, require_native: bool) -> Self {
        Self {
            file,
            initial,
            capacity,
            require_native,
            first: 0,
            count: 0,
            icons: Default::default(),
            selection: None,
            result: None,
        }
    }

    unsafe fn initialize(&mut self, hwnd: HWND) {
        // An input loop without a visible dialog cannot make progress.
        let usable = |id: i32| {
            let child = dialog::GetDlgItem(hwnd, id);
            !child.is_null()
                && (!self.require_native
                    || window::get(child as usize).is_some_and(|w| w.data().native_control))
        };
        if ![
            FILE, LOAD, PREVIOUS, NEXT, SELECTED, INDEX, SHOW, IDOK, IDCANCEL,
        ]
        .into_iter()
        .all(usable)
            || !(0..PAGE as i32).all(|i| usable(PREVIEW + i) && usable(CHOOSE + i))
        {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            dialog::EndDialog(hwnd, 0);
            return;
        }
        SendMessageW(
            dialog::GetDlgItem(hwnd, FILE),
            wm::EM_LIMITTEXT,
            MAX_UNITS - 1,
            0,
        );
        SendMessageW(dialog::GetDlgItem(hwnd, INDEX), wm::EM_LIMITTEXT, 10, 0);
        text(hwnd, FILE, &self.file);
        self.load(hwnd, self.initial);
    }

    unsafe fn load(&mut self, hwnd: HWND, initial: i32) {
        self.file = field(hwnd, FILE, MAX_UNITS).unwrap_or_default();
        self.count = 0;
        let path = to_wide_z(&self.file);
        if !self.file.is_empty() {
            let total =
                cursor::PrivateExtractIconsW(path.as_ptr(), 0, 0, 0, null_mut(), null_mut(), 0, 0);
            if total <= i32::MAX as u32 {
                self.count = total as usize;
            }
        }
        let choice = if initial < 0 {
            cursor::icon_group_index(path.as_ptr(), initial).unwrap_or(0)
        } else if initial as usize >= self.count {
            0
        } else {
            initial as usize
        };
        self.show_page(hwnd, choice);
    }

    unsafe fn show_page(&mut self, hwnd: HWND, choice: usize) {
        self.first = choice / PAGE * PAGE;
        let end = (self.first + PAGE).min(self.count);
        let mut handles = [0usize; PAGE];
        if self.first < end {
            let name = to_wide_z(&self.file);
            // Read the library once and leave a gap for each malformed
            // group. A later good group must keep its original ordinal.
            cursor::icon_previews(name.as_ptr(), self.first, &mut handles[..end - self.first]);
        }
        // Static controls borrow HICONs. Replace their references before
        // dropping the previous page, including on a failed resource load.
        set_image(hwnd, SELECTED, 0);
        self.selection = None;
        for (i, &handle) in handles.iter().enumerate() {
            let id = CHOOSE + i as i32;
            set_image(hwnd, PREVIEW + i as i32, handle);
            enable(hwnd, id, handle != 0);
            let label = if handle == 0 {
                String::new()
            } else {
                (self.first + i).to_string()
            };
            text(hwnd, id, &label);
        }
        self.icons = handles.map(Icon);
        enable(hwnd, PREVIOUS, self.first > 0);
        enable(hwnd, NEXT, end < self.count);
        enable(hwnd, SHOW, self.count > 0);
        let range = if self.count == 0 {
            "No icons".to_owned()
        } else {
            format!("Icons {}–{} of {}", self.first, end - 1, self.count)
        };
        text(hwnd, RANGE, &range);
        let selected = (choice..end)
            .chain(self.first..choice)
            .find(|&n| self.icons[n - self.first].0 != 0);
        if let Some(index) = selected {
            self.choose(hwnd, index);
        } else {
            text(hwnd, INDEX, "");
            text(
                hwnd,
                STATUS,
                "No readable icons here. Try a different file or page.",
            );
            enable(hwnd, IDOK, false);
        }
    }

    unsafe fn choose(&mut self, hwnd: HWND, index: usize) -> bool {
        if index >= self.count {
            text(hwnd, STATUS, "Enter an icon index in the available range.");
            return false;
        }
        if !(self.first..self.first + PAGE).contains(&index) {
            self.show_page(hwnd, index);
            return self.selection == Some(index)
                && self.file.encode_utf16().count() < self.capacity;
        }
        let handle = self.icons[index - self.first].0;
        if handle == 0 || cursor::icon_dimensions(handle).is_none() {
            text(hwnd, STATUS, "This icon could not be read.");
            return false;
        }
        self.selection = Some(index);
        text(hwnd, INDEX, &index.to_string());
        set_image(hwnd, SELECTED, handle);
        let fits = self.file.encode_utf16().count() < self.capacity;
        enable(hwnd, IDOK, fits);
        if fits {
            text(hwnd, STATUS, &format!("Selected icon {index}"));
        } else {
            text(
                hwnd,
                STATUS,
                "This path is too long for the calling application.",
            );
        }
        fits
    }

    unsafe fn command(&mut self, hwnd: HWND, id: i32) -> bool {
        if id == IDCANCEL {
            self.result = None;
            dialog::EndDialog(hwnd, 0);
            return true;
        }
        if id == LOAD || field(hwnd, FILE, MAX_UNITS).as_deref() != Some(self.file.as_str()) {
            self.load(hwnd, 0);
            return true;
        }
        match id {
            PREVIOUS if self.first > 0 => self.show_page(hwnd, self.first - PAGE),
            NEXT if self.first + PAGE < self.count => self.show_page(hwnd, self.first + PAGE),
            SHOW | IDOK => {
                let Some(index) = field(hwnd, INDEX, 11).and_then(|s| s.parse::<usize>().ok())
                else {
                    text(hwnd, STATUS, "Enter a valid icon index.");
                    return true;
                };
                if self.choose(hwnd, index) && id == IDOK {
                    self.result = Some((self.file.clone(), index as i32));
                    dialog::EndDialog(hwnd, 1);
                }
            }
            key if (CHOOSE..CHOOSE + PAGE as i32).contains(&key) => {
                self.choose(hwnd, self.first + (key - CHOOSE) as usize);
            }
            key if (PREVIEW..PREVIEW + PAGE as i32).contains(&key) => {
                self.choose(hwnd, self.first + (key - PREVIEW) as usize);
            }
            _ => return false,
        }
        true
    }
}

// Dialog procedures can run reentrantly, including during SetWindowTextW.
// Look up state on the owning thread by HWND. The init parameter is only
// a token and cannot be repurposed as a guest-supplied Rust pointer.
struct ActivePicker {
    hwnd: Cell<usize>,
    view: Cell<Option<Picker>>,
}

thread_local! {
    static ACTIVE: RefCell<Vec<Rc<ActivePicker>>> = const { RefCell::new(Vec::new()) };
}

struct Registration {
    active: Rc<ActivePicker>,
    token: LPARAM,
    proc: usize,
}

impl Registration {
    fn begin(view: Picker) -> Self {
        let proc = crate::user32::register_typed_host_wndproc(picker_proc);
        let active = Rc::new(ActivePicker {
            hwnd: Cell::new(0),
            view: Cell::new(Some(view)),
        });
        let token = ACTIVE.with(|stack| {
            let mut stack = stack.borrow_mut();
            stack.push(active.clone());
            stack.len() as LPARAM
        });
        Self {
            active,
            token,
            proc,
        }
    }

    fn finish(&self) -> Option<(String, i32)> {
        self.active.view.take()?.result
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        ACTIVE.with(|stack| stack.borrow_mut().retain(|v| !Rc::ptr_eq(v, &self.active)));
    }
}

unsafe extern "win64" fn picker_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    if hwnd.is_null() || !matches!(msg, wm::INITDIALOG | wm::COMMAND | wm::CLOSE) {
        return 0;
    }
    let active = ACTIVE.with(|stack| {
        let stack = stack.borrow();
        if msg == wm::INITDIALOG {
            if lparam <= 0 || lparam as usize != stack.len() {
                return None;
            }
            let state = stack.last()?;
            if state.hwnd.get() != 0 {
                return None;
            }
            state.hwnd.set(hwnd as usize);
            Some(state.clone())
        } else {
            stack
                .iter()
                .rev()
                .find(|s| s.hwnd.get() == hwnd as usize)
                .cloned()
        }
    });
    let Some(active) = active else { return 0 };
    // Do not hold a RefCell borrow across any USER32 operation. A recursive
    // notification must not commit a half-updated page or cancel twice.
    let Some(mut view) = active.view.take() else {
        return 1;
    };
    let handled = match msg {
        wm::INITDIALOG => {
            view.initialize(hwnd);
            true
        }
        wm::CLOSE => view.command(hwnd, IDCANCEL),
        wm::COMMAND if (wparam >> 16) & 0xffff == controls::BN_CLICKED => {
            view.command(hwnd, (wparam & 0xffff) as i32)
        }
        _ => false,
    };
    active.view.set(Some(view));
    handled as isize
}

unsafe fn publish(
    path: LPWSTR,
    capacity: usize,
    index: *mut i32,
    result: Option<(String, i32)>,
) -> i32 {
    let Some((file, ordinal)) = result else {
        return 0;
    };
    let bytes = super::path_bytes(&file, true);
    let overlaps = super::outputs_overlap(path.cast::<u8>(), bytes, index, 1);
    // The modal message loop can run arbitrary guest code. Recheck both
    // outputs before committing the first one.
    if overlaps || !optional_out(index) || !write_path(path.cast(), true, capacity, &file) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !index.is_null() {
        index.write_unaligned(ordinal);
    }
    1
}

pub unsafe extern "win64" fn PickIconDlg(
    owner: HWND,
    path: LPWSTR,
    capacity: u32,
    index: *mut i32,
) -> i32 {
    let capacity = (capacity as usize).min(MAX_UNITS);
    let Some(mut file) = icon_path(path.cast(), true, capacity) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    if !accessible(path, 1, true)
        || !optional_out(index)
        || (!index.is_null() && !accessible(index, 1, false))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !owner.is_null() && window::IsWindow(owner) == FALSE {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    if !cfg!(target_os = "macos")
        || !crate::macos::active()
        || crate::macos::is_main_thread()
        || crate::macos::single_surface_mode()
    {
        log::warn!("PickIconDlg requires an interactive desktop on the Win32 thread");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if file.is_empty() {
        file = shell_dll();
    }
    let initial = if index.is_null() {
        0
    } else {
        index.read_unaligned()
    };
    let session = Registration::begin(Picker::new(file, initial, capacity, true));
    let layout = template();
    let status =
        dialog::DialogBoxIndirectParamW(NULL, layout.as_ptr(), owner, session.proc, session.token);
    if status != 1 {
        return 0;
    }
    publish(path, capacity, index, session.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::TEST_SERIAL;

    // Drive the same procedure with hidden controls. This exercises dialog
    // dispatch and HICON lifetime without a native window or modal wait.
    struct Modeless {
        hwnd: HWND,
        registration: Registration,
    }

    impl Modeless {
        unsafe fn open(file: &str, initial: i32, capacity: usize) -> Self {
            assert!(!crate::macos::active());
            let registration =
                Registration::begin(Picker::new(file.into(), initial, capacity, false));
            let layout = template();
            let hwnd = dialog::CreateDialogIndirectParamW(
                NULL,
                layout.as_ptr(),
                NULL,
                registration.proc,
                registration.token,
            );
            assert!(!hwnd.is_null());
            assert_eq!(registration.active.hwnd.get(), hwnd as usize);
            Self { hwnd, registration }
        }

        unsafe fn click(&self, id: i32) {
            let button = dialog::GetDlgItem(self.hwnd, id);
            assert!(!button.is_null());
            assert_ne!(window::IsWindowEnabled(button), FALSE);
            SendMessageW(button, wm::BM_CLICK, 0, 0);
        }

        unsafe fn icon(&self, id: i32) -> usize {
            dialog::SendDlgItemMessageW(self.hwnd, id, wm::STM_GETICON, 0, 0) as usize
        }

        unsafe fn finish(mut self) -> Option<(String, i32)> {
            assert_eq!(window::DestroyWindow(self.hwnd), TRUE);
            self.hwnd = NULL;
            self.registration.finish()
        }
    }

    impl Drop for Modeless {
        fn drop(&mut self) {
            if !self.hwnd.is_null() {
                unsafe {
                    window::DestroyWindow(self.hwnd);
                }
            }
        }
    }

    #[test]
    fn dialog_page_change_releases_previews_and_returns_the_chosen_group() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let dlg = Modeless::open("shell32.dll", -4, 260);
            assert_eq!(field(dlg.hwnd, INDEX, 11).as_deref(), Some("3"));
            let initial = dlg.icon(SELECTED);
            assert_eq!(cursor::icon_dimensions(initial), Some((48, 48)));
            assert_eq!(initial, dlg.icon(PREVIEW + 3));
            dlg.click(CHOOSE + 5);
            assert_eq!(field(dlg.hwnd, INDEX, 11).as_deref(), Some("5"));
            assert_eq!(dlg.icon(SELECTED), dlg.icon(PREVIEW + 5));
            dlg.click(NEXT);
            assert_eq!(field(dlg.hwnd, INDEX, 11).as_deref(), Some("12"));
            assert!(cursor::icon_dimensions(initial).is_none());
            dlg.click(PREVIOUS);
            assert_eq!(field(dlg.hwnd, INDEX, 11).as_deref(), Some("0"));
            text(dlg.hwnd, INDEX, "999999");
            dlg.click(SHOW);
            assert!(field(dlg.hwnd, STATUS, 128).unwrap().contains("range"));
            text(dlg.hwnd, INDEX, "77");
            dlg.click(SHOW);
            let selected = dlg.icon(SELECTED);
            assert_ne!(selected, 0);
            assert_eq!(selected, dlg.icon(PREVIEW + 5));
            dlg.click(IDOK);
            let result = dlg.finish();
            assert_eq!(result, Some(("shell32.dll".into(), 77)));
            assert!(cursor::icon_dimensions(selected).is_none());

            let mut bytes = [0xceu8; 32];
            let destination = bytes.as_mut_ptr().add(1).cast::<u16>();
            let index = bytes.as_mut_ptr().add(27).cast::<i32>();
            assert_eq!(publish(destination, 12, index, result), 1);
            assert_eq!(index.read_unaligned(), 77);
            assert_eq!(
                icon_path(destination.cast(), true, 12).as_deref(),
                Some("shell32.dll")
            );
            assert_eq!(
                (bytes[0], bytes[25], bytes[26], bytes[31]),
                (0xce, 0xce, 0xce, 0xce)
            );
            assert!(ACTIVE.with(|stack| stack.borrow().is_empty()));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn last_partial_page_keeps_its_exact_ordinal_and_rejects_blank_cells() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let file = "shell32.dll";
            let last = super::super::BUILTIN_ICONS.len() - 1;
            let slot = (last % PAGE) as i32;
            assert!(slot + 1 < PAGE as i32);
            let dlg = Modeless::open(file, -16747, 260);
            let shown = dlg.icon(SELECTED);
            assert_ne!(shown, 0);
            assert_eq!(dlg.icon(PREVIEW + slot), shown);
            assert_eq!(dlg.icon(PREVIEW + slot + 1), 0);
            assert_eq!(
                window::IsWindowEnabled(dialog::GetDlgItem(dlg.hwnd, CHOOSE + slot + 1)),
                FALSE
            );
            assert_eq!(
                window::IsWindowEnabled(dialog::GetDlgItem(dlg.hwnd, NEXT)),
                FALSE
            );
            SendMessageW(dlg.hwnd, wm::COMMAND, (PREVIEW + slot + 1) as usize, 0);
            assert_eq!(dlg.icon(SELECTED), shown);
            assert!(field(dlg.hwnd, STATUS, 128).unwrap().contains("range"));
            dlg.click(PREVIOUS);
            assert!(cursor::icon_dimensions(shown).is_none());
            assert_ne!(dlg.icon(PREVIEW + slot + 1), 0);
            dlg.click(NEXT);
            assert_eq!(dlg.icon(PREVIEW + slot + 1), 0);
            dlg.click(CHOOSE + slot);
            dlg.click(IDOK);
            assert_eq!(dlg.finish(), Some((file.into(), last as i32)));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn invalid_file_reload_and_nested_cancel_leave_both_outputs_untouched() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let first = Modeless::open("shell32.dll", 4, 260);
            let held = first.icon(SELECTED);
            let second = Modeless::open(r"Q:\missing-icon-probe-0213.dll", 1, 260);
            assert_eq!(second.icon(SELECTED), 0);
            assert_eq!(
                window::IsWindowEnabled(dialog::GetDlgItem(second.hwnd, IDOK)),
                FALSE
            );
            text(second.hwnd, FILE, "shell32.dll");
            second.click(LOAD);
            let shown = second.icon(SELECTED);
            assert_ne!(shown, 0);
            second.click(IDCANCEL);
            assert_eq!(second.finish(), None);
            assert!(cursor::icon_dimensions(shown).is_none());
            assert_eq!(first.icon(SELECTED), held);
            assert!(cursor::icon_dimensions(held).is_some());
            SendMessageW(first.hwnd, wm::CLOSE, 0, 0);
            assert_eq!(first.finish(), None);
            assert!(cursor::icon_dimensions(held).is_none());
            let mut index = 91;
            let mut file = [0xa123u16; 12];
            assert_eq!(publish(file.as_mut_ptr(), 12, &mut index, None), 0);
            assert_eq!(
                publish(
                    file.as_mut_ptr(),
                    11,
                    &mut index,
                    Some(("shell32.dll".into(), 1))
                ),
                0
            );
            assert_eq!(
                publish(
                    file.as_mut_ptr(),
                    12,
                    file.as_mut_ptr().cast(),
                    Some(("shell32.dll".into(), 1))
                ),
                0
            );
            assert_eq!(index, 91);
            assert_eq!(file, [0xa123; 12]);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn registered_picker_rejects_invalid_inputs_and_does_not_wait_when_headless() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        assert_eq!(
            crate::lookup_ordinal("shell32.dll", 62),
            Some(PickIconDlg as *const ())
        );
        assert_eq!(
            crate::lookup("shell32.dll", "PickIconDlg"),
            Some(PickIconDlg as *const ())
        );
        unsafe {
            let mut input = to_wide_z("shell32.dll");
            let mut index = 12;
            let saved = input.clone();
            assert_eq!(PickIconDlg(NULL, input.as_mut_ptr(), 11, &mut index), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(PickIconDlg(NULL, input.as_mut_ptr(), 12, &mut index), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(PickIconDlg(NULL, input.as_mut_ptr(), 12, null_mut()), 0);
            assert_eq!(input, saved);
            assert_eq!(index, 12);
        }
    }
}
