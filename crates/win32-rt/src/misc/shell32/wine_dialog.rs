//! Small shell dialogs built out of the runtime's USER32 controls. An active
//! dialog uses a thread-local identity for reentrant message dispatch. Init
//! parameters and writable window slots never hold Rust pointers.

use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::*;
use crate::user32::{self, controls, dialog, input, message, window, wm, ws, LPARAM, MSG, WPARAM};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(super) const IDOK: i32 = 1;
pub(super) const IDCANCEL: i32 = 2;
pub(super) const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

pub(super) fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

pub(super) unsafe fn valid_owner(hwnd: HWND) -> bool {
    if !hwnd.is_null() && window::IsWindow(hwnd) == FALSE {
        set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        false
    } else {
        true
    }
}

// Standard Win64 in-memory DLGTEMPLATE and DLGITEMTEMPLATE records.
// Both the Unicode and ANSI shell entry points use a Unicode template.
pub(super) struct Layout {
    data: Vec<u8>,
    count: u16,
}

impl Layout {
    pub(super) fn new(title: &str, width: u16, height: u16) -> Self {
        const DS_MODALFRAME: u32 = 0x80;
        let mut layout = Self {
            data: Vec::new(),
            count: 0,
        };
        layout
            .data
            .extend((ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME).to_le_bytes());
        layout.data.extend(0u32.to_le_bytes());
        layout.words(&[0, 32, 28, width, height, 0, 0]);
        layout.words(&to_wide_z(title));
        layout
    }
    fn words(&mut self, v: &[u16]) {
        self.data.extend(v.iter().flat_map(|u| u.to_le_bytes()));
    }
    pub(super) fn control(&mut self, class: u16, id: i32, style: u32, rect: [u16; 4], text: &str) {
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        self.data
            .extend((ws::CHILD | ws::VISIBLE | style).to_le_bytes());
        self.data.extend(0u32.to_le_bytes());
        self.words(&rect);
        self.words(&[id as u16, 0xffff, class]);
        self.words(&to_wide_z(text));
        self.words(&[0]);
        self.count += 1;
        self.data[8..10].copy_from_slice(&self.count.to_le_bytes());
    }
    pub(super) fn label(&mut self, id: i32, rect: [u16; 4], text: &str) {
        self.control(0x82, id, 0, rect, text);
    }
    pub(super) fn edit(&mut self, id: i32, rect: [u16; 4], text: &str) {
        self.control(
            0x81,
            id,
            ws::TABSTOP | ws::BORDER | controls::ES_AUTOHSCROLL,
            rect,
            text,
        );
    }
    pub(super) fn button(&mut self, id: i32, rect: [u16; 4], text: &str) {
        self.control(
            0x80,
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
}

pub(super) unsafe fn set_text(hwnd: HWND, id: i32, text: &str) {
    dialog::SetDlgItemTextW(hwnd, id, to_wide_z(text).as_ptr());
}

pub(super) unsafe fn get_text(hwnd: HWND, id: i32, limit: usize) -> Option<String> {
    let child = dialog::GetDlgItem(hwnd, id);
    if child.is_null() {
        return None;
    }
    let len = usize::try_from(window::GetWindowTextLengthW(child)).ok()?;
    if len >= limit {
        return None;
    }
    let mut text = vec![0u16; len + 1];
    let n = dialog::GetDlgItemTextW(hwnd, id, text.as_mut_ptr(), text.len() as i32);
    if n as usize != len {
        return None;
    }
    String::from_utf16(&text[..len]).ok()
}

pub(super) unsafe fn enable(hwnd: HWND, id: i32, enabled: bool) {
    let child = dialog::GetDlgItem(hwnd, id);
    if !child.is_null() {
        window::EnableWindow(child, enabled as BOOL);
    }
}

pub(super) trait Handler {
    unsafe fn message(&self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool;
}

struct Session {
    hwnd: Cell<usize>,
    handler: Rc<dyn Handler>,
}

thread_local! {
    static ACTIVE:RefCell<Vec<Rc<Session>>>=const{RefCell::new(Vec::new())};
}

struct Registration(Rc<Session>);
impl Drop for Registration {
    fn drop(&mut self) {
        ACTIVE.with(|v| v.borrow_mut().retain(|x| !Rc::ptr_eq(x, &self.0)));
    }
}

unsafe extern "win64" fn shell_dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    let session = ACTIVE.with(|list| {
        let list = list.borrow();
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
    let Some(session) = session else { return 0 };
    if msg == wm::INITDIALOG && interactive() {
        // A modal loop cannot make progress if no button is usable.
        let ok = dialog::GetDlgItem(hwnd, IDOK);
        if !window::get(ok as usize).is_some_and(|w| w.data().native_control) {
            set_last_error(err::ERROR_NOT_SUPPORTED);
            dialog::EndDialog(hwnd, 0);
            return 1;
        }
    }
    session.handler.message(hwnd, msg, wp, lp) as isize
}

/// In a headless process only a caller-supplied callback can make a choice.
/// Dispatch its synchronous and already posted messages to a hidden dialog,
/// and close on return. Never fabricate input or wait for a physical click.
pub(super) unsafe fn run(
    owner: HWND,
    layout: Layout,
    handler: Rc<dyn Handler>,
    callback_driven: bool,
) -> isize {
    if !valid_owner(owner) {
        return -1;
    }
    let modal = interactive();
    if !modal && (!callback_driven || crate::macos::active()) {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return -1;
    }
    let reg = Registration(Rc::new(Session {
        hwnd: Cell::new(0),
        handler,
    }));
    let token = ACTIVE.with(|v| {
        let mut list = v.borrow_mut();
        list.push(reg.0.clone());
        list.len() as LPARAM
    });
    let proc = user32::register_typed_host_wndproc(shell_dialog_proc);
    if modal {
        return dialog::DialogBoxIndirectParamW(NULL, layout.data.as_ptr(), owner, proc, token);
    }
    let previous = input::GetFocus();
    let hwnd = dialog::CreateDialogIndirectParamW(NULL, layout.data.as_ptr(), owner, proc, token);
    if hwnd.is_null() {
        return -1;
    }
    let mut msg = MSG::default();
    for _ in 0..64 {
        if !window::exists(hwnd as usize) || message::PeekMessageW(&mut msg, hwnd, 0, 0, 1) == FALSE
        {
            break;
        }
        if msg.message == wm::QUIT {
            message::PostQuitMessage(msg.wparam as i32);
            break;
        }
        message::DispatchMessageW(&msg);
    }
    if window::exists(hwnd as usize) {
        window::DestroyWindow(hwnd);
    }
    if !previous.is_null() && window::exists(previous as usize) {
        input::SetFocus(previous);
    }
    // The callback result is held by the handler in this mode.
    0
}

// The runtime ACP is UTF-8. Reject ill-formed input rather than mapping the
// replacement character to another path.
pub(super) unsafe fn read_text(ptr: *const u8, wide: bool, limit: usize) -> Result<String, DWORD> {
    let invalid = err::ERROR_NO_UNICODE_TRANSLATION;
    if wide {
        let units = super::wine_paths::checked_units::<u16>(ptr.cast(), limit)?;
        if units.len() == limit {
            return Err(super::ERROR_FILENAME_EXCED_RANGE);
        }
        String::from_utf16(&units).map_err(|_| invalid)
    } else {
        let bytes = super::wine_paths::checked_units(ptr, limit)?;
        if bytes.len() == limit {
            return Err(super::ERROR_FILENAME_EXCED_RANGE);
        }
        String::from_utf8(bytes).map_err(|_| invalid)
    }
}

#[cfg(test)]
pub(super) mod testing {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    pub(crate) struct Mount {
        pub(crate) root: PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl Mount {
        pub(crate) fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "pf_shell_{}_{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&root).unwrap();
            let mount = crate::path::tests::scoped_mount_for_test(r"Q:\TestShell", &root);
            Self {
                root,
                _mount: mount,
            }
        }
    }

    impl Drop for Mount {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}
