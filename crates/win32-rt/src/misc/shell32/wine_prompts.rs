//! Run, About, Open With and session prompts using guest USER32 controls.
//! Based on Wine 12.0-rc2 dlls/shell32/dialogs.c (Copyright 2000 Juergen
//! Schmied) and shell32_main.c (Copyright 1998 Marcus Meissner and Juergen
//! Schmied), and the OPENASINFO and ShellAboutW SDK contracts.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::wine_dialog::{
    self as ui, get_text, read_text, set_text, Handler, Layout, IDCANCEL, IDOK,
};
use super::wine_execution::optional;
use super::wine_paths::{readable, registry_string};
use super::{
    hresult_from_win32, ILFree, SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW,
    ERROR_NO_ASSOCIATION, MAX_PATH_CHARS,
};
use crate::kernel32::sysinfo;
use crate::strings::{from_wide, to_wide_z};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use crate::user32::{controls, cursor, dialog, message::SendMessageW, window, wm, LPARAM, WPARAM};
use std::cell::Cell;
use std::ptr::null;
use std::rc::Rc;

struct Notice(usize);

impl Handler for Notice {
    unsafe fn message(&self, hwnd: HWND, msg: UINT, wp: WPARAM, _lp: LPARAM) -> bool {
        match msg {
            wm::INITDIALOG => {
                if self.0 != 0 {
                    SendMessageW(hwnd, wm::SETICON, 1, self.0 as LPARAM);
                    SendMessageW(dialog::GetDlgItem(hwnd, 100), wm::STM_SETICON, self.0, 0);
                }
            }
            wm::CLOSE => {
                dialog::EndDialog(hwnd, IDCANCEL as isize);
            }
            wm::COMMAND if wp == IDOK as usize || wp == IDCANCEL as usize => {
                dialog::EndDialog(hwnd, wp as isize);
            }
            _ => return false,
        }
        true
    }
}

pub(super) unsafe fn notice(owner: HWND, title: &str, text: &str, icon: usize) -> bool {
    let mut layout = Layout::new(title, 300, 158);
    let indent = if icon != 0 {
        layout.control(0x82, 100, controls::SS_ICON, [10, 10, 30, 30], "");
        48
    } else {
        10
    };
    layout.label(
        101,
        [indent, 10, 290 - indent, 110],
        &text.replace('&', "&&"),
    );
    layout.button(IDOK, [232, 130, 58, 18], "OK");
    ui::run(owner, layout, Rc::new(Notice(icon)), false) > 0
}

fn about_text(app: &str, more: Option<&str>, version: u32) -> (String, String) {
    let (name, product) = app.split_once('#').unwrap_or((app, app));
    let title = if name.is_empty() {
        "About".to_owned()
    } else {
        format!("About {name}")
    };
    let mut body = format!(
        "{product}\r\n\r\nWindows {}.{} (Build {})",
        version & 0xff,
        (version >> 8) & 0xff,
        version >> 16,
    );
    if let Some(extra) = more.filter(|v| !v.is_empty()) {
        body.push_str("\r\n\r\n");
        body.push_str(extra);
    }
    (title, body)
}

unsafe fn about(owner: HWND, app: *const u8, other: *const u8, icon: usize, wide: bool) -> BOOL {
    if !ui::valid_owner(owner) {
        return FALSE;
    }
    let app = match optional(app, wide) {
        Ok(s) => s.unwrap_or_else(|| "Windows".into()),
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let extra = match optional(other, wide) {
        Ok(s) => s,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let (title, body) = about_text(&app, extra.as_deref(), sysinfo::GetVersion());
    let icon = if icon == 0 {
        cursor::LoadIconW(NULL, 32517usize as LPCWSTR)
    } else {
        icon
    };
    notice(owner, &title, &body, icon) as BOOL
}

pub unsafe extern "win64" fn ShellAboutW(
    owner: HWND,
    app: LPCWSTR,
    other: LPCWSTR,
    icon: usize,
) -> BOOL {
    about(owner, app.cast(), other.cast(), icon, true)
}
pub unsafe extern "win64" fn ShellAboutA(
    owner: HWND,
    app: LPCSTR,
    other: LPCSTR,
    icon: usize,
) -> BOOL {
    about(owner, app, other, icon, false)
}

fn no_session(owner: HWND, action: &str) -> i32 {
    // Neither acquire a shutdown privilege nor offer a confirmation for an
    // operation the isolated process cannot perform. The Wine result is zero.
    if unsafe { ui::valid_owner(owner) } {
        log::warn!("Shell session request denied ({action})");
        set_last_error(err::ERROR_ACCESS_DENIED);
    }
    0
}

pub(super) unsafe extern "win64" fn RestartDialogEx(
    owner: HWND,
    prompt: LPCWSTR,
    _flags: u32,
    _reason: u32,
) -> i32 {
    if let Err(e) = optional(prompt.cast(), true) {
        set_last_error(e);
        return 0;
    }
    no_session(owner, "restart")
}
pub unsafe extern "win64" fn RestartDialog(owner: HWND, prompt: LPCWSTR, flags: DWORD) -> i32 {
    RestartDialogEx(owner, prompt, flags, 0)
}
pub(super) unsafe extern "win64" fn ExitWindowsDialog(owner: HWND) {
    no_session(owner, "shutdown");
}
pub unsafe extern "win64" fn LogoffWindowsDialog(owner: HWND) -> i32 {
    no_session(owner, "logoff")
}

// Win10 no longer lets OPENASINFO change associations. Its non-execute
// branch displays information only. A request to execute still has to
// cross the normal ShellExecute policy boundary.
unsafe fn open_with(owner: HWND, file: &str, description: Option<&str>, flags: u32) -> HRESULT {
    if !ui::valid_owner(owner) {
        return hresult_from_win32(last_error());
    }
    if file.is_empty() || flags & !0xef != 0 {
        return E_INVALIDARG;
    }
    if flags & 4 != 0 {
        let ret = ShellExecuteW(
            owner,
            to_wide_z("openas").as_ptr(),
            to_wide_z(file).as_ptr(),
            null(),
            null(),
            1,
        );
        return if ret as usize > 32 {
            S_OK
        } else {
            hresult_from_win32(ERROR_NO_ASSOCIATION)
        };
    }
    let target = description.filter(|s| !s.is_empty()).unwrap_or(file);
    let text = format!("Default applications\r\n\r\n{target}\r\n\r\nUse Settings to change the default application for this type of file. This session cannot change defaults from Open With.");
    if notice(owner, "Open With", &text, 0) {
        S_OK
    } else {
        hresult_from_win32(if ui::interactive() {
            1223
        } else {
            ui::ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
        })
    }
}

pub unsafe extern "win64" fn SHOpenWithDialog(owner: HWND, input: *const u8) -> HRESULT {
    if !readable(input, 24) {
        return E_INVALIDARG;
    }
    let name = input.cast::<LPCWSTR>().read_unaligned();
    let description = input.add(8).cast::<LPCWSTR>().read_unaligned();
    let flags = input.add(16).cast::<u32>().read_unaligned();
    let Ok(file) = read_text(name.cast(), true, 32768) else {
        return E_INVALIDARG;
    };
    let Ok(class) = optional(description.cast(), true) else {
        return E_INVALIDARG;
    };
    open_with(owner, &file, class.as_deref(), flags)
}

unsafe fn open_as(owner: HWND, command: *const u8, wide: bool) {
    let input = match read_text(command, wide, 32768) {
        Ok(s) => s,
        Err(e) => {
            set_last_error(e);
            return;
        }
    };
    let path = input.trim();
    let file = path
        .strip_prefix('"')
        .and_then(|p| p.strip_suffix('"'))
        .unwrap_or(path);
    let hr = open_with(owner, file, None, 4);
    if hr < 0 {
        set_last_error(hr as u32 & 0xffff);
    }
}
pub unsafe extern "win64" fn OpenAs_RunDLLW(
    owner: HWND,
    _instance: HINSTANCE,
    command: LPCWSTR,
    _show: i32,
) {
    open_as(owner, command.cast(), true)
}
pub unsafe extern "win64" fn OpenAs_RunDLLA(
    owner: HWND,
    _instance: HINSTANCE,
    command: LPCSTR,
    _show: i32,
) {
    open_as(owner, command, false)
}

const COMMAND_FIELD: i32 = 110;
const BROWSE: i32 = 111;
const MESSAGE: i32 = 112;
const NO_BROWSE: u32 = 0x01;
const NO_DEFAULT: u32 = 0x02;
const NO_LABEL: u32 = 0x08;
const RFN_VALIDATE: i32 = -510;
const WM_NOTIFY: u32 = 0x004e;

#[repr(C)]
struct RunNotification {
    source: HWND,
    id: usize,
    code: i32,
    padding: u32,
    file: LPCWSTR,
    dir: LPCWSTR,
    show: i32,
    unused: i32,
}
const _: () = assert!(std::mem::size_of::<RunNotification>() == 48);

fn last_command() -> Option<String> {
    let user = 0x80000001u32 as i32 as isize as HANDLE;
    let key = r"Software\Microsoft\Windows\CurrentVersion\Explorer\RunMRU";
    let index = registry_string(user, key, Some("MRUList"))?
        .chars()
        .next()?;
    if !index.is_ascii_lowercase() {
        return None;
    }
    let value = registry_string(user, key, Some(&index.to_string()))?;
    Some(value.strip_suffix(r"\1").unwrap_or(&value).to_owned())
}

fn parent_of_command(value: &str) -> Option<String> {
    let value = value.trim_start();
    let target = if let Some(start) = value.strip_prefix('"') {
        start.split('"').next()?
    } else {
        value.split_whitespace().next()?
    };
    let at = target.rfind(['\\', '/'])?;
    let end = if at == 2 && target.as_bytes().get(1) == Some(&b':') {
        3
    } else {
        at
    };
    Some(target[..end].to_owned())
}

struct Run {
    owner: HWND,
    directory: Option<String>,
    icon: usize,
    flags: u32,
    active: Cell<bool>,
}

impl Run {
    unsafe fn browse(&self, hwnd: HWND) {
        if self.flags & NO_BROWSE != 0 {
            return;
        }
        let mut info = [0u8; 64];
        info[..8].copy_from_slice(&(hwnd as usize).to_le_bytes());
        info[32..36].copy_from_slice(&0x4000u32.to_le_bytes()); // BIF_BROWSEINCLUDEFILES
        let selected = SHBrowseForFolderW(info.as_mut_ptr());
        if selected.is_null() {
            return;
        }
        let mut target = [0u16; MAX_PATH_CHARS];
        let ok = SHGetPathFromIDListW(selected, target.as_mut_ptr());
        ILFree(selected);
        if ok != FALSE {
            set_text(hwnd, COMMAND_FIELD, &from_wide(target.as_ptr()));
        }
    }

    unsafe fn submit(&self, hwnd: HWND) {
        let Some(input) = get_text(hwnd, COMMAND_FIELD, 32768).filter(|v| !v.trim().is_empty())
        else {
            set_text(hwnd, MESSAGE, "Enter a file or folder name.");
            return;
        };
        let directory = self.directory.clone().or_else(|| parent_of_command(&input));
        let command = to_wide_z(&input);
        let dir = directory.as_deref().map(to_wide_z);
        let data = RunNotification {
            source: hwnd,
            id: 0,
            code: RFN_VALIDATE,
            padding: 0,
            file: command.as_ptr(),
            dir: dir.as_ref().map_or(null(), |d| d.as_ptr()),
            show: 1,
            unused: 0,
        };
        // The notification references text with a synchronous lifetime. Do
        // not let an asynchronous cross-thread ReplyMessage outlive it.
        if !self.owner.is_null() {
            let Some(owner) = window::get(self.owner as usize) else {
                return;
            };
            if owner.tid != crate::teb::thread_id() {
                set_text(hwnd, MESSAGE, "The owner is on a different thread.");
                return;
            }
            match SendMessageW(self.owner, WM_NOTIFY, 0, &data as *const _ as LPARAM) {
                0 => {}
                1 => {
                    dialog::EndDialog(hwnd, 0);
                    return;
                }
                _ => return, // RF_RETRY
            }
        }
        if !window::exists(hwnd as usize) {
            return;
        }
        // Do not trust a pointer or terminator after handing it to guest code.
        let dir = directory.as_deref().map(to_wide_z);
        let result = ShellExecuteW(
            hwnd,
            null(),
            to_wide_z(&input).as_ptr(),
            null(),
            dir.as_ref().map_or(null(), |d| d.as_ptr()),
            1,
        );
        if result as usize <= 32 {
            set_text(
                hwnd,
                MESSAGE,
                "Starting a program is unavailable in this session.",
            );
        } else {
            dialog::EndDialog(hwnd, 1);
        }
    }
}

impl Handler for Run {
    unsafe fn message(&self, hwnd: HWND, msg: UINT, wp: WPARAM, _lp: LPARAM) -> bool {
        match msg {
            wm::INITDIALOG => {
                if self.icon != 0 {
                    SendMessageW(hwnd, wm::SETICON, 1, self.icon as LPARAM);
                }
                SendMessageW(
                    dialog::GetDlgItem(hwnd, COMMAND_FIELD),
                    wm::EM_LIMITTEXT,
                    32767,
                    0,
                );
            }
            wm::CLOSE => {
                dialog::EndDialog(hwnd, 0);
            }
            wm::COMMAND if wp == IDCANCEL as usize => {
                dialog::EndDialog(hwnd, 0);
            }
            wm::COMMAND if wp == IDOK as usize || wp == BROWSE as usize => {
                if !self.active.replace(true) {
                    if wp == IDOK as usize {
                        self.submit(hwnd);
                    } else {
                        self.browse(hwnd);
                    }
                    self.active.set(false);
                }
            }
            _ => return false,
        }
        true
    }
}

pub(super) unsafe extern "win64" fn RunFileDlgAW(
    owner: HWND,
    icon: usize,
    dir: LPCVOID,
    title: LPCVOID,
    description: LPCVOID,
    flags: u32,
) {
    if !ui::valid_owner(owner) {
        return;
    }
    if flags & !0x2f != 0 {
        set_last_error(err::ERROR_INVALID_FLAGS);
        return;
    }
    // The NT version of this unsuffixed entry accepts Unicode strings.
    let (Ok(directory), Ok(title), Ok(description)) = (
        optional(dir.cast(), true),
        optional(title.cast(), true),
        optional(description.cast(), true),
    ) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return;
    };
    let mut layout = Layout::new(title.as_deref().unwrap_or("Run"), 286, 126);
    layout.label(
        100,
        [10, 10, 266, 28],
        description
            .as_deref()
            .unwrap_or("Type the name of a program, folder, or document to open."),
    );
    if flags & NO_LABEL == 0 {
        layout.label(101, [10, 40, 36, 16], "&Open:");
    }
    let input = if flags & NO_DEFAULT == 0 {
        last_command().unwrap_or_default()
    } else {
        String::new()
    };
    layout.edit(COMMAND_FIELD, [48, 38, 228, 16], &input);
    layout.label(MESSAGE, [10, 60, 266, 26], "");
    layout.button(IDOK, [92, 98, 56, 18], "OK");
    layout.button(IDCANCEL, [152, 98, 56, 18], "Cancel");
    if flags & NO_BROWSE == 0 {
        layout.button(BROWSE, [212, 98, 64, 18], "Browse...");
    }
    ui::run(
        owner,
        layout,
        Rc::new(Run {
            owner,
            directory,
            icon,
            flags,
            active: Cell::new(false),
        }),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dialog_caption_and_quoted_command_directory() {
        let (title, body) = about_text("Title#Body", Some("Extra"), (19045 << 16) | 10);
        assert_eq!(title, "About Title");
        assert_eq!(body, "Body\r\n\r\nWindows 10.0 (Build 19045)\r\n\r\nExtra");
        for (input, expected) in [
            (r#""Q:\A B\app.exe" /q"#, Some(r"Q:\A B")),
            (r"Q:\app.exe", Some(r"Q:\")),
            (r"app.exe /help", None),
        ] {
            assert_eq!(parent_of_command(input).as_deref(), expected);
        }
    }

    #[test]
    fn no_external_process_or_shutdown_and_open_as_has_unaligned_input() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let source = to_wide_z(r"Q:\TestShell\missing.abc");
        let mut raw = [0u8; 26];
        raw[1..9].copy_from_slice(&(source.as_ptr() as usize).to_le_bytes());
        raw[17..21].copy_from_slice(&4u32.to_le_bytes());
        unsafe {
            let info = raw.as_ptr().add(1);
            let prior = raw;
            assert_eq!(
                SHOpenWithDialog(NULL, info),
                hresult_from_win32(ERROR_NO_ASSOCIATION)
            );
            assert_eq!(raw, prior);
            raw[17..21].copy_from_slice(&0x10u32.to_le_bytes());
            assert_eq!(SHOpenWithDialog(NULL, info), E_INVALIDARG);
            assert_eq!(SHOpenWithDialog(NULL, null()), E_INVALIDARG);
            assert_eq!(RestartDialog(NULL, null(), 0), 0);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            ExitWindowsDialog(NULL);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            RunFileDlgAW(NULL, 0, null(), null(), null(), u32::MAX);
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);
        }
    }
}
