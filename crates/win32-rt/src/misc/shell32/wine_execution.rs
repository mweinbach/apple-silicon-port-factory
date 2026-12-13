//! Legacy shell execution and environment entry points. The command splitter,
//! ANSI thunk and caller-buffer mutation follow Wine 12.0-rc2
//! dlls/shell32/shlexec.c (Copyright 1998 Marcus Meissner, 2002 Eric Pouech).
//! Also see dlls/shell32/{control,shellord,shell32_main}.c. The executable
//! boundary is the same guest ShellExecuteW used by the rest of this DLL.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_dialog::{self as ui, read_text};
use super::wine_paths::{checked_host, local_component, writable};
use super::{hresult_from_win32, ShellExecuteW, ERROR_NO_ASSOCIATION, SE_ERR_NOASSOC};
use crate::kernel32::{file, process, sysinfo};
use crate::strings::{from_wide, to_wide_z};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use crate::user32::misc;
use std::ptr::null;
use std::sync::Mutex;

pub(super) unsafe fn optional(ptr: *const u8, wide: bool) -> Result<Option<String>, DWORD> {
    if ptr.is_null() {
        Ok(None)
    } else {
        read_text(ptr, wide, 32768).map(Some)
    }
}

pub(super) unsafe extern "win64" fn SHWinHelp(
    hwnd: HWND,
    file: LPCWSTR,
    command: UINT,
    data: usize,
) -> HRESULT {
    // Only a registered guest help viewer can receive the WinHelp packet.
    // The legacy wrapper returns its integer BOOL in the HRESULT-sized slot.
    if !ui::valid_owner(hwnd) {
        return FALSE;
    }
    misc::WinHelpW(hwnd, file, command, data)
}

// The environment block remains caller owned. SetEnvironmentStringsW copies
// it into the virtual process store without modifying the host environment.
pub unsafe extern "win64" fn RegenerateUserEnvironment(
    out: *mut LPVOID,
    update_self: BOOL,
) -> BOOL {
    use crate::{advapi32, handles, misc::userenv};
    if !writable(out, 1) {
        set_last_error(if out.is_null() {
            err::ERROR_INVALID_PARAMETER
        } else {
            err::ERROR_NOACCESS
        });
        return FALSE;
    }
    let mut token = NULL;
    if advapi32::OpenProcessToken(handles::CURRENT_PROCESS, 0x000a, &mut token) == FALSE {
        return FALSE;
    }
    let mut block = NULL;
    let result = userenv::CreateEnvironmentBlock(&mut block, token, TRUE);
    let error = last_error();
    handles::close(token);
    if result == FALSE {
        set_last_error(error);
        return FALSE;
    }
    if update_self != FALSE && process::SetEnvironmentStringsW(block.cast()) == FALSE {
        let error = last_error();
        userenv::DestroyEnvironmentBlock(block);
        set_last_error(error);
        return FALSE;
    }
    out.write_unaligned(block);
    TRUE
}

fn separator(cmd: &[u16]) -> Option<usize> {
    let mut quote = 0;
    let mut escaped = false;
    for (i, &u) in cmd.iter().enumerate() {
        if escaped {
            escaped = false;
        } else if u == 0x5c {
            escaped = true;
        } else if matches!(u, 0x22 | 0x27) {
            if quote == 0 {
                quote = u;
            } else if quote == u {
                quote = 0;
            }
        } else if matches!(u, 0x20 | 9) && quote == 0 {
            return Some(i);
        }
    }
    None
}

// A trailing backslash only escapes an actual next unit. Never walk past NUL.
pub unsafe extern "win64" fn ShellExec_RunDLLW(
    hwnd: HWND,
    _instance: HINSTANCE,
    command: LPWSTR,
    show: i32,
) {
    if !ui::valid_owner(hwnd) {
        return;
    }
    let mut snapshot = match read_text(command.cast(), true, 32768) {
        Ok(s) => to_wide_z(&s),
        Err(e) => {
            set_last_error(e);
            return;
        }
    };
    let mut args = snapshot.len() - 1;
    if let Some(i) = separator(&snapshot[..args]) {
        let at = command.wrapping_add(i);
        if !writable(at, 1) {
            set_last_error(err::ERROR_NOACCESS);
            return;
        }
        at.write_unaligned(0);
        snapshot[i] = 0;
        args = i + 1;
    }
    let start = snapshot.as_ptr();
    ShellExecuteW(hwnd, null(), start, start.add(args), null(), show);
}

pub unsafe extern "win64" fn ShellExec_RunDLLA(
    hwnd: HWND,
    instance: HINSTANCE,
    command: LPSTR,
    show: i32,
) {
    match read_text(command, false, 32768) {
        Ok(s) => ShellExec_RunDLLW(hwnd, instance, to_wide_z(&s).as_mut_ptr(), show),
        Err(e) => set_last_error(e),
    }
}

pub unsafe extern "win64" fn WOWShellExecute(
    hwnd: HWND,
    verb: LPCSTR,
    target: LPCSTR,
    args: LPCSTR,
    dir: LPCSTR,
    show: i32,
    _callback: LPVOID,
) -> HINSTANCE {
    if !ui::valid_owner(hwnd) {
        return SE_ERR_NOASSOC as HINSTANCE;
    }
    let mut values = Vec::with_capacity(4);
    for ptr in [verb, target, args, dir] {
        match optional(ptr, false) {
            Ok(value) => values.push(value.map(|s| to_wide_z(&s))),
            Err(e) => {
                set_last_error(e);
                return SE_ERR_NOASSOC as HINSTANCE;
            }
        }
    }
    // A denied request must never call through to a guest process launcher.
    let get = |i: usize| values[i].as_ref().map_or(null(), |s| s.as_ptr());
    ShellExecuteW(hwnd, get(0), get(1), get(2), get(3), show)
}

// SHRunControlPanel has returned FALSE since Vista. Do not load arbitrary
// .cpl modules through a RunDLL path or delegate them to the host.
pub(super) unsafe extern "win64" fn SHRunControlPanel(command: LPCWSTR, owner: HWND) -> BOOL {
    if !ui::valid_owner(owner) {
        return FALSE;
    }
    match read_text(command.cast(), true, 32768) {
        Ok(s) if !s.trim().is_empty() => set_last_error(ERROR_NO_ASSOCIATION),
        Ok(_) => set_last_error(err::ERROR_INVALID_PARAMETER),
        Err(e) => set_last_error(e),
    }
    FALSE
}

// Cache only names read from the virtual System32 directory. Discovery does
// not load code, create applets or consult any OS preference panel.
static APPLETS: Mutex<Option<Vec<String>>> = Mutex::new(None);

unsafe fn guest_applets() -> Result<Vec<String>, DWORD> {
    let mut buffer = [0u16; 260];
    let length = sysinfo::GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) as usize;
    if length == 0 || length >= buffer.len() {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let dir = from_wide(buffer.as_ptr());
    let host = checked_host(&dir, false)?;
    if !host.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let pattern = to_wide_z(&format!(r"{dir}\*.cpl"));
    let mut data = [0u8; 592];
    let mut names = Vec::new();
    let h = file::FindFirstFileW(pattern.as_ptr(), data.as_mut_ptr());
    if h == INVALID_HANDLE_VALUE {
        return match last_error() {
            err::ERROR_FILE_NOT_FOUND | 18 => Ok(names),
            e => Err(e),
        };
    }
    let mut error = None;
    loop {
        let attrs = u32::from_le_bytes(data[..4].try_into().unwrap());
        if attrs & (file::FILE_ATTRIBUTE_REPARSE_POINT | file::FILE_ATTRIBUTE_DIRECTORY) == 0 {
            let name = from_wide(data.as_ptr().add(44).cast());
            if local_component(&name) && name.to_ascii_lowercase().ends_with(".cpl") {
                if names.len() >= 4096 {
                    error = Some(err::ERROR_NOT_ENOUGH_QUOTA);
                    break;
                }
                names.push(name);
            }
        }
        if file::FindNextFileW(h, data.as_mut_ptr()) == FALSE {
            let e = last_error();
            if e != 18 {
                // ERROR_NO_MORE_FILES
                error = Some(e);
            }
            break;
        }
    }
    file::FindClose(h);
    if let Some(e) = error {
        return Err(e);
    }
    names.sort_by_key(|s| s.to_lowercase());
    Ok(names)
}

pub unsafe extern "win64" fn Control_FillCache_RunDLLW(
    hwnd: HWND,
    _module: HANDLE,
    _command: DWORD,
    _show: DWORD,
) -> HRESULT {
    if !ui::valid_owner(hwnd) {
        return hresult_from_win32(last_error());
    }
    match guest_applets() {
        Ok(names) => {
            *APPLETS.lock().unwrap_or_else(|e| e.into_inner()) = Some(names);
            S_OK
        }
        Err(e) => hresult_from_win32(e),
    }
}

pub unsafe extern "win64" fn Control_FillCache_RunDLLA(
    hwnd: HWND,
    module: HANDLE,
    command: DWORD,
    show: DWORD,
) -> HRESULT {
    Control_FillCache_RunDLLW(hwnd, module, command, show)
}

pub unsafe extern "win64" fn Control_RunDLLW(
    hwnd: HWND,
    instance: HINSTANCE,
    command: LPCWSTR,
    show: DWORD,
) {
    if !ui::valid_owner(hwnd) {
        return;
    }
    let input = match optional(command.cast(), true) {
        Ok(s) => s.unwrap_or_default(),
        Err(e) => {
            set_last_error(e);
            return;
        }
    };
    if !input.trim().is_empty() {
        SHRunControlPanel(to_wide_z(&input).as_ptr(), hwnd);
        return;
    }
    if !ui::interactive() {
        set_last_error(ui::ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return;
    }
    let status = Control_FillCache_RunDLLW(hwnd, instance, 0, show);
    if status < 0 {
        set_last_error(status as u32 & 0xffff);
        return;
    }
    let names = APPLETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default();
    let mut text = String::from("Installed Control Panel files\r\n");
    for name in names.iter().take(40) {
        text.push_str("\r\n");
        text.push_str(name);
    }
    if names.is_empty() {
        text.push_str("\r\nNo items found.");
    } else if names.len() > 40 {
        text.push_str(&format!("\r\n{} additional items", names.len() - 40));
    }
    text.push_str("\r\n\r\nOpening applets is unavailable in this session.");
    misc::MessageBoxW(
        hwnd,
        to_wide_z(&text).as_ptr(),
        to_wide_z("Control Panel").as_ptr(),
        0,
    );
}

pub unsafe extern "win64" fn Control_RunDLLA(
    hwnd: HWND,
    instance: HINSTANCE,
    command: LPCSTR,
    show: DWORD,
) {
    match optional(command, false) {
        Ok(input) => Control_RunDLLW(
            hwnd,
            instance,
            to_wide_z(&input.unwrap_or_default()).as_ptr(),
            show,
        ),
        Err(e) => set_last_error(e),
    }
}

// Win64 has no 16-bit WOW environment. Win16 procedure values are segmented
// addresses and cannot be used as guest Win64 function pointers.
pub(super) unsafe extern "win64" fn RunDLL_CallEntry16(
    proc16: DWORD,
    hwnd: HWND,
    _instance: HINSTANCE,
    _line: LPCSTR,
    _show: i32,
) {
    if !ui::valid_owner(hwnd) {
        return;
    }
    set_last_error(if proc16 == 0 {
        err::ERROR_INVALID_PARAMETER
    } else {
        err::ERROR_BAD_EXE_FORMAT
    });
}

pub(super) unsafe extern "win64" fn CallCPLEntry16(
    module: HINSTANCE,
    entry: LPVOID,
    _a: DWORD,
    _b: DWORD,
    _c: DWORD,
    _d: DWORD,
) -> DWORD {
    set_last_error(if module.is_null() || entry.is_null() {
        err::ERROR_INVALID_PARAMETER
    } else {
        err::ERROR_BAD_EXE_FORMAT
    });
    0x0dea_dbee // the legacy sentinel in Wine's control.c
}

pub unsafe extern "win64" fn ExtractVersionResource16W(file: LPWSTR, _data: DWORD) -> BOOL {
    match read_text(file.cast(), true, 32768) {
        Ok(s) if !s.is_empty() => set_last_error(err::ERROR_BAD_EXE_FORMAT),
        Ok(_) => set_last_error(err::ERROR_INVALID_PARAMETER),
        Err(e) => set_last_error(e),
    }
    FALSE
}

// Vista retired shell32 ordinals 5 and 146. The pinned Wine spec
// retains their ordinals for linking. Report the absence of a legacy
// provider on newer guest versions, independently of the host OS.
// https://www.geoffchappell.com/studies/windows/shell/shell32/history/ords400.htm
pub(super) unsafe fn retired_shell_error() -> DWORD {
    if sysinfo::GetVersion() & 0xff >= 6 {
        err::ERROR_PROC_NOT_FOUND
    } else {
        err::ERROR_NOT_SUPPORTED
    }
}

pub(super) unsafe extern "win64" fn RLBuildListOfPaths() -> DWORD {
    // The old ABI returns a DWORD HDPA. Check for availability of the
    // legacy shell before allocating. A Win64 pointer cannot be cast down
    // and exposing an empty modern DPA would discard the requested data.
    set_last_error(retired_shell_error());
    0
}

// Pinned Wine 12.0-rc2 declares DWORD inputs, even on Win64. Use only
// the zero-extended guest address delivered by that ABI. The provider
// validates both the window and the complete bounded string before use.
pub unsafe extern "win64" fn SHHelpShortcuts_RunDLLW(
    owner: DWORD,
    _instance: DWORD,
    command: DWORD,
    show: DWORD,
) -> DWORD {
    super::wine_print::help(
        owner as usize as HWND,
        command as usize as *const u8,
        true,
        show,
    )
}

pub unsafe extern "win64" fn SHHelpShortcuts_RunDLLA(
    owner: DWORD,
    _instance: DWORD,
    command: DWORD,
    show: DWORD,
) -> DWORD {
    super::wine_print::help(
        owner as usize as HWND,
        command as usize as *const u8,
        false,
        show,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modern_shell_rejects_retired_path_lists_and_invalid_shortcut_addresses() {
        unsafe {
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", 146),
                Some(RLBuildListOfPaths as *const ())
            );
            assert!(crate::lookup("shell32.dll", "RLBuildListOfPaths").is_none());
            assert_eq!(RLBuildListOfPaths(), 0);
            assert_eq!(last_error(), err::ERROR_PROC_NOT_FOUND);
            assert_eq!(SHHelpShortcuts_RunDLLW(0, 0, 0, 1), 0);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SHHelpShortcuts_RunDLLA(0, 0, 1, 1), 0);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn split_command_keeps_escaped_whitespace_and_mutates_wide_only() {
        for (source, first) in [
            (r#""Q:\A B\tool.exe" a b"#, r#""Q:\A B\tool.exe""#),
            ("'a b'\targ", "'a b'"),
            (r"ab\ c arg", r"ab\ c"),
            (r#"a"b"c\" d"#, r#"a"b"c\""#),
            ("abc\\", "abc\\"),
            ("工具 arg", "工具"),
        ] {
            let mut raw = vec![0xabu8];
            raw.extend(to_wide_z(source).into_iter().flat_map(u16::to_le_bytes));
            raw.push(0xab);
            let mut expected = raw.clone();
            if source != first {
                let at = 1 + first.encode_utf16().count() * 2;
                expected[at..at + 2].fill(0);
            }
            let mut narrow = source.as_bytes().to_vec();
            narrow.push(0);
            let original = narrow.clone();
            unsafe {
                ShellExec_RunDLLW(NULL, NULL, raw.as_mut_ptr().add(1).cast(), 1);
                assert_eq!(raw, expected, "{source}");
                assert_eq!(last_error(), ERROR_NO_ASSOCIATION);
                ShellExec_RunDLLA(NULL, NULL, narrow.as_mut_ptr(), 1);
                assert_eq!(narrow, original);
                assert_eq!(last_error(), ERROR_NO_ASSOCIATION);
            }
        }
    }

    #[test]
    fn regenerated_environment_is_a_caller_owned_double_terminated_guest_block() {
        use crate::misc::userenv;
        let mut raw = [0x5au8; 10];
        unsafe {
            assert_eq!(RegenerateUserEnvironment(std::ptr::null_mut(), TRUE), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let original = process::GetEnvironmentStringsW();
            assert!(!original.is_null());
            for update in [FALSE, TRUE] {
                let out = raw.as_mut_ptr().add(1).cast::<LPVOID>();
                let result = RegenerateUserEnvironment(out, update);
                if update == TRUE {
                    assert_eq!(process::SetEnvironmentStringsW(original), TRUE);
                }
                assert_eq!(result, TRUE);
                let block = out.read_unaligned();
                assert!(!block.is_null());
                let bytes = crate::heap::size(block).unwrap();
                let units = std::slice::from_raw_parts(block.cast::<u16>(), bytes / 2);
                let end = units.windows(2).position(|s| s == [0, 0]).unwrap();
                assert!(String::from_utf16_lossy(&units[..end])
                    .to_ascii_uppercase()
                    .contains("USERPROFILE="));
                assert_eq!(userenv::DestroyEnvironmentBlock(block), TRUE);
                assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));
            }
            assert_eq!(process::FreeEnvironmentStringsW(original), TRUE);
        }
    }

    #[test]
    fn cpl_cache_discovers_files_only_and_never_runs_them() {
        use std::fs;
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mount = ui::testing::Mount::new();
        let mut wide = [0u16; 260];
        unsafe {
            sysinfo::GetSystemDirectoryW(wide.as_mut_ptr(), 260);
        }
        let dir = unsafe { from_wide(wide.as_ptr()) };
        let _system = crate::path::tests::scoped_mount_for_test(&dir, &mount.root);
        fs::create_dir(mount.root.join("folder.cpl")).unwrap();
        fs::write(mount.root.join("example.cpl"), b"ordinary data").unwrap();
        fs::write(mount.root.join("example.txt"), b"other data").unwrap();
        unsafe {
            assert_eq!(Control_FillCache_RunDLLA(NULL, NULL, 0, 0), S_OK);
            let cached = APPLETS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .unwrap();
            assert_eq!(cached, ["example.cpl"]);
            assert_eq!(
                SHRunControlPanel(to_wide_z("example.cpl,2").as_ptr(), NULL),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NO_ASSOCIATION);
            assert_eq!(SHWinHelp(NULL, null(), 2, 0), TRUE); // HELP_QUIT
            assert_eq!(CallCPLEntry16(NULL, NULL, 0, 0, 0, 0), 0x0deadbee);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
