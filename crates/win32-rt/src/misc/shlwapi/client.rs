//! Registry-backed command resolution. Adapted from ReactOS
//! dll/win32/shlwapi/utils.cpp, Copyright 2023–2024 Katayama Hirofumi MZ
//! (LGPL-2.0-or-later). Execution is subject to the runtime's standard
//! ShellExecuteExW policy. No host shell or filesystem launch fallback.

use crate::advapi32::RegGetValueW;
use crate::misc::shell32::{self, checked_units};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr::{null, null_mut};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const INSUFFICIENT_BUFFER: HRESULT = 0x8007_007au32 as HRESULT;

fn win32(status: u32) -> HRESULT {
    if status as i32 <= 0 {
        status as HRESULT
    } else {
        (0x8007_0000 | (status & 0xffff)) as HRESULT
    }
}

unsafe fn text(ptr: LPCWSTR) -> Result<String, HRESULT> {
    let s = checked_units(ptr, 260).map_err(win32)?;
    if s.len() == 260 {
        return Err(INSUFFICIENT_BUFFER);
    }
    String::from_utf16(&s).map_err(|_| E_INVALIDARG)
}

unsafe fn default_value<const N: usize>(root: HANDLE, key: LPCWSTR) -> Result<[u16; N], u32> {
    let mut data = [0u16; N];
    let mut bytes = (2 * N) as u32;
    let status = RegGetValueW(
        root,
        key,
        null(),
        2,
        null_mut(),
        data.as_mut_ptr().cast(),
        &mut bytes,
    );
    if status != 0 {
        return Err(status);
    }
    if bytes < 2 || bytes % 2 != 0 || bytes as usize > N * 2 || data[bytes as usize / 2 - 1] != 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(data)
}

unsafe fn execute(owner: HWND, command: &[u16; 520]) -> HRESULT {
    let mut executable = [0u16; 520];
    // Keep names containing spaces quoted until the argument split.
    if shell32::PathProcessCommand(command.as_ptr(), executable.as_mut_ptr(), 520, 0x43) <= 0 {
        executable = *command;
    }
    let arguments = super::PathGetArgsW(executable.as_ptr());
    super::PathRemoveArgsW(executable.as_mut_ptr());
    super::PathUnquoteSpacesW(executable.as_mut_ptr());
    if executable[0] == 0 {
        return E_INVALIDARG;
    }
    // Win64 SHELLEXECUTEINFOW is 112 bytes. The command and parameters
    // borrow disjoint parts of the same string for the duration of the call.
    let mut info = [0u64; 14];
    info[0] = 112 | (0x0400_0000u64 << 32); // SEE_MASK_FLAG_LOG_USAGE
    info[1] = owner as u64;
    info[3] = executable.as_ptr() as u64;
    info[4] = arguments as u64;
    info[6] = 5; // SW_SHOW
    if shell32::ShellExecuteExW(info.as_mut_ptr().cast()) != FALSE {
        return S_OK;
    }
    match crate::teb::last_error() {
        0 => E_FAIL,
        error => win32(error),
    }
}

pub(super) unsafe extern "win64" fn RunRegCommand(
    owner: HWND,
    root: HANDLE,
    path: LPCWSTR,
) -> HRESULT {
    if !path.is_null() && !matches!(checked_units(path, 32768), Ok(s) if s.len() < 32768) {
        return E_INVALIDARG;
    }
    match default_value::<520>(root, path) {
        Err(error) => win32(error),
        Ok(cmd) => execute(owner, &cmd),
    }
}

pub(super) unsafe extern "win64" fn RunIndirectRegCommand(
    owner: HWND,
    root: HANDLE,
    path: LPCWSTR,
    verb: LPCWSTR,
) -> HRESULT {
    let verb = match text(verb) {
        Ok(verb) => verb,
        Err(hr) => return hr,
    };
    let prefix = if path.is_null() {
        String::new()
    } else {
        match text(path) {
            Ok(mut subkey) => {
                subkey.push('\\');
                subkey
            }
            Err(hr) => return hr,
        }
    };
    let key = to_wide_z(&format!(r"{prefix}shell\{verb}\command"));
    if key.len() > 260 {
        return INSUFFICIENT_BUFFER;
    }
    RunRegCommand(owner, root, key.as_ptr())
}

pub unsafe extern "win64" fn SHRunIndirectRegClientCommand(
    owner: HWND,
    client_type: LPCWSTR,
) -> HRESULT {
    let kind = match text(client_type) {
        Ok(kind) => kind,
        Err(hr) => return hr,
    };
    let branch = format!(r"Software\Clients\{kind}");
    let key = to_wide_z(&branch);
    if key.len() > 260 {
        return INSUFFICIENT_BUFFER;
    }
    // Preference is per user, but the selected client's command lives
    // under HKLM. Never bypass an oversized user value by using HKLM.
    let selected = match default_value::<260>(HKCU, key.as_ptr()) {
        Err(error @ (111 | 234)) => return win32(error),
        Err(_) => default_value::<260>(HKLM, key.as_ptr()),
        Ok(value) => Ok(value),
    };
    let client = match selected {
        Ok(client) => client,
        Err(error) => return win32(error),
    };
    let end = client.iter().position(|&c| c == 0).unwrap_or(client.len());
    let Ok(name) = String::from_utf16(&client[..end]) else {
        return E_INVALIDARG;
    };
    let subkey = to_wide_z(&format!(r"{branch}\{name}"));
    if subkey.len() > 260 {
        return INSUFFICIENT_BUFFER;
    }
    RunIndirectRegCommand(owner, HKLM, subkey.as_ptr(), to_wide_z("open").as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_commands_follow_the_named_ordinal_and_reject_missing_or_too_long_keys() {
        unsafe {
            let target = Some(SHRunIndirectRegClientCommand as *const ());
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", 467), target);
            assert_eq!(
                crate::lookup("shlwapi.dll", "SHRunIndirectRegClientCommand"),
                target
            );
            let owner = null_mut();
            let name = to_wide_z("MissingShellClient-46520805");
            let oversized = to_wide_z(&"k".repeat(251));
            assert_eq!(SHRunIndirectRegClientCommand(owner, null()), E_INVALIDARG);
            assert_eq!(
                SHRunIndirectRegClientCommand(owner, name.as_ptr()),
                win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(
                SHRunIndirectRegClientCommand(owner, oversized.as_ptr()),
                INSUFFICIENT_BUFFER
            );
            assert_eq!(
                RunIndirectRegCommand(owner, HKCU, null(), oversized.as_ptr()),
                INSUFFICIENT_BUFFER
            );
            assert_eq!(
                RunRegCommand(owner, HKCU, name.as_ptr()),
                win32(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(execute(owner, &[0; 520]), E_INVALIDARG);
        }
    }
}
