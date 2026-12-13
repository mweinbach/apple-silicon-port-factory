//! Folder browser. The message ABI, ANSI thunk and selection contract follow
//! Wine 12.0-rc2 dlls/shell32/brsfolder.c (Copyright 1999 Juergen Schmied)
//! and include/shlobj.h. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Only mounted guest filesystem locations can be selected. The desktop
//! presents the guest drives. No host file chooser or network discovery.

use super::wine_dialog::{
    self as ui, enable, get_text, read_text, set_text, Handler, Layout, IDCANCEL, IDOK,
};
use super::wine_paths::{checked_host, readable, valid_mutation_path, writable};
use super::{
    alloc_cotask_bytes, build_pidl_bytes_for_path, decode_pidl_bytes_to_path, read_pidl_bytes,
    SHGetFileInfoW, MAX_PATH_CHARS, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES,
};
use crate::kernel32::file;
use crate::misc::ole32;
use crate::strings::{from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use crate::user32::{self, dialog, message::SendMessageW, window, wm, LPARAM, WPARAM};
use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use std::rc::Rc;

const RETURN_ONLY_FOLDERS: u32 = 1;
const VALIDATE: u32 = 0x20;
const INCLUDE_FILES: u32 = 0x4000;
const INITIALIZED: u32 = 1;
const SELCHANGED: u32 = 2;
const SETSTATUS_A: u32 = 0x464;
const ENABLE_OK: u32 = 0x465;
const SETSELECTION_A: u32 = 0x466;
const SETSELECTION_W: u32 = 0x467;
const SETSTATUS_W: u32 = 0x468;
const SETOKTEXT: u32 = 0x469;
const FIELD: i32 = 100;
const UP: i32 = 101;
const PREV: i32 = 102;
const NEXT: i32 = 103;
const STATUS: i32 = 104;
const FIRST: i32 = 110;
const PAGE: usize = 6;

fn layout(title: &str) -> Layout {
    let mut layout = Layout::new("Browse for Folder", 320, 232);
    layout.label(105, [10, 8, 300, 21], title);
    layout.edit(FIELD, [10, 32, 252, 17], "");
    layout.button(UP, [266, 32, 44, 17], "&Up");
    for i in 0..PAGE as i32 {
        layout.button(FIRST + i, [10, 55 + (i as u16) * 19, 300, 17], "");
    }
    layout.label(STATUS, [10, 171, 300, 25], "");
    layout.button(PREV, [10, 203, 56, 18], "&Previous");
    layout.button(NEXT, [70, 203, 56, 18], "&Next");
    layout.button(IDOK, [202, 203, 52, 18], "OK");
    layout.button(IDCANCEL, [258, 203, 52, 18], "Cancel");
    layout
}

#[derive(Clone)]
struct Selection {
    path: String,
    bytes: Vec<u8>,
    attrs: u32,
}

fn within_root(path: &str, root: &str) -> bool {
    let path = path.to_lowercase();
    let root = root.trim_end_matches('\\').to_lowercase();
    path.strip_prefix(&root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

impl Selection {
    fn load(input: &str, root: Option<&str>, flags: u32) -> Option<Self> {
        if input.is_empty() || input.contains('%') || crate::path::is_unc_path(input) {
            return None;
        }
        let path = crate::path::absolute(input);
        if path.encode_utf16().count() >= MAX_PATH_CHARS
            || !valid_mutation_path(&path)
            || root.is_some_and(|root| !within_root(&path, root))
        {
            return None;
        }
        let host = checked_host(&path, false).ok()?;
        let meta = host.symlink_metadata().ok()?;
        let attrs = if meta.is_dir() {
            file::FILE_ATTRIBUTE_DIRECTORY
        } else if meta.is_file() && flags & (INCLUDE_FILES | RETURN_ONLY_FOLDERS) == INCLUDE_FILES {
            file::FILE_ATTRIBUTE_ARCHIVE
        } else {
            return None;
        };
        let bytes = build_pidl_bytes_for_path(
            &path,
            meta.is_dir(),
            meta.len().min(u32::MAX.into()) as u32,
            attrs as u16,
        )?;
        Some(Self { path, bytes, attrs })
    }

    unsafe fn publish(&self, info: *mut u8, display: *mut u8, wide: bool) -> *mut u8 {
        // Resolve a real system image index. The caller retains ownership of
        // BROWSEINFO and its optional display buffer. Recheck after callbacks.
        let mut icon = [0u8; 696];
        let image = if SHGetFileInfoW(
            to_wide_z(&self.path).as_ptr(),
            self.attrs,
            icon.as_mut_ptr(),
            icon.len() as u32,
            SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES,
        ) == 0
        {
            -1
        } else {
            i32::from_le_bytes(icon[8..12].try_into().unwrap())
        };
        let label = if wide {
            to_wide_z(&self.path)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        } else {
            let mut raw = self.path.as_bytes().to_vec();
            raw.push(0);
            raw
        };
        let start = display as usize;
        if !writable(info.wrapping_add(56), 4)
            || (!display.is_null()
                && (label.len() > MAX_PATH_CHARS * if wide { 2 } else { 1 }
                    || !writable(display, label.len())
                    || (start.saturating_add(label.len()) > info as usize
                        && start < (info as usize).saturating_add(64))))
        {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return null_mut();
        }
        let result = alloc_cotask_bytes(&self.bytes);
        if result.is_null() {
            set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return result;
        }
        if !display.is_null() {
            std::ptr::copy_nonoverlapping(label.as_ptr(), display, label.len());
        }
        info.add(56).cast::<i32>().write_unaligned(image);
        result
    }
}

pub(super) unsafe fn list(path: Option<&str>, files: bool) -> Vec<(String, String)> {
    let Some(path) = path else {
        return (b'A'..=b'Z')
            .filter_map(|letter| {
                let drive = format!("{}:\\", letter as char);
                Selection::load(&drive, None, 0).map(|s| (drive, s.path))
            })
            .collect();
    };
    let mut names = Vec::new();
    let mut data = [0u8; 592];
    let base = path.trim_end_matches('\\');
    let pattern = to_wide_z(&format!(r"{base}\*"));
    let search = file::FindFirstFileW(pattern.as_ptr(), data.as_mut_ptr());
    if search == INVALID_HANDLE_VALUE {
        return names;
    }
    loop {
        let attributes = u32::from_le_bytes(data[..4].try_into().unwrap());
        if attributes & (file::FILE_ATTRIBUTE_HIDDEN | file::FILE_ATTRIBUTE_REPARSE_POINT) == 0
            && (files || attributes & file::FILE_ATTRIBUTE_DIRECTORY != 0)
        {
            let name = from_wide(data.as_ptr().add(44).cast());
            if super::wine_paths::local_component(&name) && !name.contains('%') {
                let full = format!(r"{base}\{name}");
                if full.encode_utf16().count() < MAX_PATH_CHARS {
                    names.push((name, full));
                }
            }
        }
        if names.len() == 4096 || file::FindNextFileW(search, data.as_mut_ptr()) == FALSE {
            break;
        }
    }
    file::FindClose(search);
    names
}

struct Browser {
    root: Option<String>,
    flags: u32,
    callback: usize,
    parameter: isize,
    wide: bool,
    entries: RefCell<Vec<(String, String)>>,
    first: Cell<usize>,
    selection: RefCell<Option<Selection>>,
    enabled: Cell<bool>,
    closed: Cell<bool>,
    notifying: Cell<bool>,
    result: RefCell<Option<Selection>>,
}

impl Browser {
    unsafe fn callback(&self, hwnd: HWND, msg: u32, value: LPARAM) -> i32 {
        if self.callback == 0
            || !crate::has_guest_dispatcher()
            || !user32::is_validated_guest_wndproc_target(self.callback)
            || !window::exists(hwnd as usize)
            || self.closed.get()
        {
            return 0;
        }
        crate::call_guest8(
            self.callback,
            hwnd as u64,
            msg.into(),
            value as u64,
            self.parameter as u64,
            0,
            0,
            0,
            0,
        ) as i32
    }

    unsafe fn page(&self, hwnd: HWND, start: usize) {
        let len = self.entries.borrow().len();
        let start = start.min((len.saturating_sub(1) / PAGE) * PAGE);
        self.first.set(start);
        // SetWindowText can reenter this procedure. Release each borrow first.
        for i in 0..PAGE {
            let label = self
                .entries
                .borrow()
                .get(start + i)
                .map(|item| item.0.replace('&', "&&"));
            enable(hwnd, FIRST + i as i32, label.is_some());
            set_text(hwnd, FIRST + i as i32, &label.unwrap_or_default());
        }
        enable(hwnd, PREV, start != 0);
        enable(hwnd, NEXT, start + PAGE < len);
    }

    unsafe fn show(&self, hwnd: HWND, selection: Option<Selection>, notify: bool) {
        let name = selection.as_ref().map(|s| s.path.as_str());
        let files = self.flags & (INCLUDE_FILES | RETURN_ONLY_FOLDERS) == INCLUDE_FILES;
        let mut data = selection.as_ref().map(|s| s.bytes.clone());
        let directory = selection
            .as_ref()
            .is_none_or(|s| s.attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0);
        if directory {
            self.entries.replace(list(name, files));
            self.page(hwnd, 0);
        }
        enable(
            hwnd,
            UP,
            name.is_some_and(|n| {
                !self
                    .root
                    .as_deref()
                    .is_some_and(|p| n.eq_ignore_ascii_case(p))
            }),
        );
        set_text(hwnd, FIELD, name.unwrap_or_default());
        set_text(hwnd, STATUS, "");
        self.selection.replace(selection);
        if notify && !self.notifying.replace(true) {
            if let Some(bytes) = data.as_mut() {
                self.callback(hwnd, SELCHANGED, bytes.as_mut_ptr() as LPARAM);
            }
            self.notifying.set(false);
        }
    }

    unsafe fn select(&self, hwnd: HWND, name: &str) -> bool {
        let Some(selection) = Selection::load(name, self.root.as_deref(), self.flags) else {
            return false;
        };
        self.show(hwnd, Some(selection), true);
        true
    }

    unsafe fn cancel(&self, hwnd: HWND) {
        self.closed.set(true);
        dialog::EndDialog(hwnd, 0);
    }

    unsafe fn accept(&self, hwnd: HWND) {
        if !self.enabled.get() || window::IsWindowEnabled(dialog::GetDlgItem(hwnd, IDOK)) == FALSE {
            return;
        }
        let name = get_text(hwnd, FIELD, MAX_PATH_CHARS).unwrap_or_default();
        let Some(choice) = Selection::load(&name, self.root.as_deref(), self.flags) else {
            if self.flags & VALIDATE != 0 && self.callback != 0 && !self.notifying.replace(true) {
                let result = if self.wide {
                    self.callback(hwnd, 4, to_wide_z(&name).as_ptr() as LPARAM)
                } else {
                    let mut bytes = name.into_bytes();
                    bytes.push(0);
                    self.callback(hwnd, 3, bytes.as_ptr() as LPARAM)
                };
                self.notifying.set(false);
                if result == 0 && !self.closed.get() {
                    self.cancel(hwnd);
                }
            } else {
                set_text(
                    hwnd,
                    STATUS,
                    "Select an existing location inside the requested folder.",
                );
            }
            return;
        };
        if !self.closed.replace(true) {
            self.result.replace(Some(choice));
            dialog::EndDialog(hwnd, 1);
        }
    }

    unsafe fn command(&self, hwnd: HWND, id: i32) -> bool {
        match id {
            IDOK => self.accept(hwnd),
            IDCANCEL => self.cancel(hwnd),
            PREV => self.page(hwnd, self.first.get().saturating_sub(PAGE)),
            NEXT => self.page(hwnd, self.first.get() + PAGE),
            UP => {
                let current = self.selection.borrow().as_ref().map(|v| v.path.clone());
                if let Some(n) = current {
                    if n.len() <= 3 && self.root.is_none() {
                        self.show(hwnd, None, false);
                    } else {
                        self.select(hwnd, &format!(r"{n}\.."));
                    }
                }
            }
            item if (FIRST..FIRST + PAGE as i32).contains(&item) => {
                let name = self
                    .entries
                    .borrow()
                    .get(self.first.get() + (item - FIRST) as usize)
                    .map(|v| v.1.clone());
                if let Some(name) = name {
                    self.select(hwnd, &name);
                }
            }
            _ => return false,
        }
        true
    }
}

unsafe fn path_from_idlist(pidl: *const u8) -> Option<String> {
    let bytes = read_pidl_bytes(pidl)?;
    decode_pidl_bytes_to_path(&bytes)
}

impl Handler for Browser {
    unsafe fn message(&self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
        if self.closed.get() {
            return false;
        }
        match msg {
            wm::INITDIALOG => {
                SendMessageW(
                    dialog::GetDlgItem(hwnd, FIELD),
                    wm::EM_LIMITTEXT,
                    MAX_PATH_CHARS - 1,
                    0,
                );
                let start = self
                    .root
                    .as_deref()
                    .and_then(|p| Selection::load(p, None, 0));
                self.show(hwnd, start, false);
                self.callback(hwnd, INITIALIZED, 0);
            }
            wm::CLOSE => self.cancel(hwnd),
            wm::COMMAND if wp >> 16 == 0 => return self.command(hwnd, (wp & 0xffff) as i32),
            SETSTATUS_A | SETSTATUS_W | SETOKTEXT => {
                if let Ok(text) = read_text(lp as *const u8, msg != SETSTATUS_A, 32768) {
                    set_text(hwnd, if msg == SETOKTEXT { IDOK } else { STATUS }, &text)
                }
            }
            ENABLE_OK => {
                self.enabled.set(lp != 0);
                enable(hwnd, IDOK, lp != 0);
            }
            SETSELECTION_A | SETSELECTION_W => {
                let path = if wp == 0 {
                    path_from_idlist(lp as *const u8)
                } else {
                    read_text(lp as *const u8, msg == SETSELECTION_W, MAX_PATH_CHARS).ok()
                };
                if let Some(path) = path {
                    self.select(hwnd, &path);
                }
            }
            _ => return false,
        }
        true
    }
}

unsafe fn browse(info: *mut u8, wide: bool) -> *mut u8 {
    let reject = |code| {
        set_last_error(code);
        null_mut()
    };
    // BROWSEINFOA and W are 64 bytes at pack(8). Read fields separately
    // so neither padding nor the caller's uninitialized iImage is read.
    if !readable(info, 64) || !writable(info.wrapping_add(56), 4) {
        return reject(err::ERROR_INVALID_PARAMETER);
    }
    let owner = info.cast::<HWND>().read_unaligned();
    let pidl = info.add(8).cast::<*const u8>().read_unaligned();
    let display = info.add(16).cast::<*mut u8>().read_unaligned();
    let title = info.add(24).cast::<*const u8>().read_unaligned();
    let flags = info.add(32).cast::<u32>().read_unaligned();
    let callback = info.add(40).cast::<usize>().read_unaligned();
    let parameter = info.add(48).cast::<LPARAM>().read_unaligned();
    if !ui::valid_owner(owner) {
        return null_mut();
    }
    if callback != 0
        && (!crate::has_guest_dispatcher() || !user32::is_validated_guest_wndproc_target(callback))
    {
        return reject(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !0x477f != 0 {
        log::warn!("SHBrowseForFolder: unsupported namespace or flags {flags:#x}");
        return reject(err::ERROR_NOT_SUPPORTED);
    }
    let root = if pidl.is_null()
        || (pidl as usize >= 0x10000
            && readable(pidl, 2)
            && pidl.cast::<u16>().read_unaligned() == 0)
    {
        None
    } else {
        let path = if (pidl as usize) < 0x10000 && flags & 0x40 == 0 {
            super::wine_legacy::current_folder(pidl as i32)
        } else {
            path_from_idlist(pidl)
        };
        let Some(selection) = path.as_deref().and_then(|s| Selection::load(s, None, 0)) else {
            return reject(err::ERROR_PATH_NOT_FOUND);
        };
        Some(selection.path)
    };
    let title = if title.is_null() {
        "Choose a folder".to_owned()
    } else {
        match read_text(title, wide, 4096) {
            Ok(v) => v,
            Err(e) => return reject(e),
        }
    };
    let state = Rc::new(Browser {
        flags,
        callback,
        parameter,
        wide,
        root,
        first: Cell::new(0),
        entries: RefCell::new(Vec::new()),
        selection: RefCell::new(None),
        enabled: Cell::new(true),
        closed: Cell::new(false),
        notifying: Cell::new(false),
        result: RefCell::new(None),
    });
    let hr = ole32::OleInitialize(NULL);
    let status = ui::run(owner, layout(&title), state.clone(), callback != 0);
    if hr >= 0 {
        ole32::OleUninitialize();
    }
    if status < 0 {
        return null_mut();
    }
    let selected = state.result.take();
    selected.map_or_else(null_mut, |v| v.publish(info, display, wide))
}

pub unsafe extern "win64" fn SHBrowseForFolderW(info: *mut u8) -> *mut u8 {
    browse(info, true)
}
pub unsafe extern "win64" fn SHBrowseForFolderA(info: *mut u8) -> *mut u8 {
    browse(info, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn boundaries_and_alignment_of_guest_browser() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = ui::testing::Mount::new();
        fs::create_dir(mount.root.join("Root")).unwrap();
        fs::create_dir(mount.root.join("Rooted")).unwrap();
        fs::create_dir(mount.root.join("Root/Child")).unwrap();
        fs::write(mount.root.join("Root/Note.txt"), "note").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(mount.root.join("Rooted"), mount.root.join("Root/Alias"))
            .unwrap();
        let root = Some(r"Q:\TestShell\Root");
        let child = r"Q:\TestShell\Root\Child";
        let note = r"Q:\TestShell\Root\Note.txt";
        for path in [
            r"Q:\TestShell\Rooted",
            r"Q:\TestShell\Root\..\Rooted",
            r"Q:\TestShell\Root\Alias",
            r"Q:\TestShell\Root\Missing",
            r"\\server\share",
            note,
        ] {
            assert!(Selection::load(path, root, 0).is_none(), "{path}");
        }
        assert!(Selection::load(note, root, INCLUDE_FILES | RETURN_ONLY_FOLDERS).is_none());
        assert!(Selection::load(note, root, INCLUDE_FILES).is_some());
        let selection = Selection::load(child, root, 0).unwrap();
        unsafe {
            let mut raw = [0x5au8; 66];
            let info = raw.as_mut_ptr().add(1);
            let mut buf = [0x5au8; 2 * MAX_PATH_CHARS + 2];
            let display = buf.as_mut_ptr().add(1);
            assert!(selection.publish(info, info.add(4), true).is_null());
            assert!(raw.iter().all(|&b| b == 0x5a));
            let pidl = selection.publish(info, display, true);
            assert_eq!(path_from_idlist(pidl).as_deref(), Some(child));
            ole32::CoTaskMemFree(pidl.cast());
            assert_eq!(from_wide(display.cast()), child);
            assert!(buf[0] == 0x5a && buf[1 + 2 * MAX_PATH_CHARS] == 0x5a);
            assert!(raw[..57].iter().chain(&raw[61..]).all(|&b| b == 0x5a));
            let pidl = selection.publish(info, display, false);
            assert_eq!(path_from_idlist(pidl).as_deref(), Some(child));
            ole32::CoTaskMemFree(pidl.cast());
            assert_eq!(read_text(display, false, MAX_PATH_CHARS).unwrap(), child);
            assert!(SHBrowseForFolderW(null_mut()).is_null());
            let mut info = [0u8; 64];
            info[32..36].copy_from_slice(&0x1000u32.to_le_bytes());
            info[56..60].fill(0x5a);
            let before = info;
            assert!(SHBrowseForFolderA(info.as_mut_ptr()).is_null());
            assert_eq!(info, before);
        }
    }

    #[test]
    fn browse_selection_and_enabled_state_use_the_live_dialog() {
        let _serial = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if crate::macos::active() {
            return;
        }
        let mount = ui::testing::Mount::new();
        fs::create_dir(mount.root.join("Child")).unwrap();
        const NAME: &str = r"Q:\TestShell\Child";
        struct Driver(Browser);
        impl Handler for Driver {
            unsafe fn message(&self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
                let handled = self.0.message(hwnd, msg, wp, lp);
                if msg == wm::INITDIALOG {
                    SendMessageW(hwnd, SETSELECTION_W, 1, to_wide_z(NAME).as_ptr() as LPARAM);
                    SendMessageW(hwnd, ENABLE_OK, 0, 0);
                    SendMessageW(hwnd, wm::COMMAND, IDOK as WPARAM, 0);
                    SendMessageW(hwnd, ENABLE_OK, 0, 1);
                    SendMessageW(hwnd, wm::COMMAND, IDOK as WPARAM, 0);
                }
                handled
            }
        }
        let driver = Rc::new(Driver(Browser {
            root: Some(r"Q:\TestShell".to_owned()),
            flags: RETURN_ONLY_FOLDERS,
            callback: 0,
            parameter: 0,
            wide: true,
            entries: RefCell::default(),
            first: Cell::new(0),
            selection: RefCell::default(),
            enabled: Cell::new(true),
            closed: Cell::new(false),
            notifying: Cell::new(false),
            result: RefCell::default(),
        }));
        unsafe {
            assert_eq!(ui::run(NULL, layout("Test"), driver.clone(), true), 0);
        }
        assert_eq!(driver.0.result.take().unwrap().path, NAME);
    }
}
