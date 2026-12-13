//! Windows SDK SHCREATEPROCESSINFOW and SHCreateProcessAsUserW.
//! Resolve the executable and its runas association in the guest. The
//! runtime cannot start a shell process in another security context.
//! Do not inherit the host identity, start a helper or invent a child.
use super::{
    wine_dialog::{read_text, valid_owner},
    wine_execution::optional,
    wine_inspect::FileInfo,
    wine_paths::{readable, writable},
    ERROR_NO_ASSOCIATION,
};
use crate::kernel32::process::expand_env;
use crate::misc::shlwapi::AssocQueryStringW;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::ptr::null_mut;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Process {
    size: u32,
    mask: u32,
    owner: HWND,
    file: LPCWSTR,
    parameters: LPCWSTR,
    cwd: LPCWSTR,
    token: HANDLE,
    process_security: *const u8,
    thread_security: *const u8,
    inherit: BOOL,
    flags: u32,
    startup: *const u8,
    information: *mut u8,
}
const _: () = assert!(std::mem::size_of::<Process>() == 88);

const ENV_SUBST: u32 = 0x200;
const MASKS: u32 = 3 | 0x40 | 0x80 | 0x100 | ENV_SUBST | 0x400 | 0x4000 | 0x8000 | 0x20_0000;

unsafe fn runas_target(request: Process) -> Result<String, DWORD> {
    if request.mask & !MASKS != 0 || request.mask & 3 == 2 {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    if !valid_owner(request.owner) {
        return Err(last_error());
    }
    if request.file.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let expand = |s: String| {
        if request.mask & ENV_SUBST != 0 {
            expand_env(&s)
        } else {
            s
        }
    };
    let mut file = expand(read_text(request.file.cast(), true, 32768)?);
    if file.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    let parameters = optional(request.parameters.cast(), true)?;
    if file.encode_utf16().count() + parameters.as_ref().map_or(0, |s| s.encode_utf16().count()) + 3
        >= 32768
    {
        return Err(super::ERROR_FILENAME_EXCED_RANGE);
    }
    if let Some(cwd) = optional(request.cwd.cast(), true)?.filter(|v| !v.is_empty()) {
        let folder = FileInfo::read(&expand(cwd))?;
        if !folder.is_dir() {
            return Err(267);
        } // ERROR_DIRECTORY
        if !file.contains(':') && !file.starts_with(['\\', '/']) {
            file = format!(r"{}\{file}", folder.name.trim_end_matches('\\'));
        }
    }
    let target = FileInfo::read(&file)?;
    if target.is_dir() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let leaf = target.name.rsplit('\\').next().unwrap_or_default();
    let dot = leaf.rfind('.').ok_or(ERROR_NO_ASSOCIATION)?;
    let suffix = &leaf[dot..];
    if !suffix.eq_ignore_ascii_case(".exe") {
        // The SDK explicitly gives .exe the runas verb. Other classes
        // require a command supplied by the user's association database.
        let mut units = 0;
        let hr = AssocQueryStringW(
            0,
            1,
            to_wide_z(suffix).as_ptr(),
            to_wide_z("runas").as_ptr(),
            null_mut(),
            &mut units,
        );
        if hr < 0 || units <= 1 {
            return Err(ERROR_NO_ASSOCIATION);
        }
    }
    Ok(target.name)
}

unsafe fn policy(request: Process) -> DWORD {
    if !request.information.is_null() && !writable(request.information, 24) {
        return err::ERROR_NOACCESS;
    }
    for attrs in [request.process_security, request.thread_security] {
        if !attrs.is_null() {
            if !readable(attrs, 24) {
                return err::ERROR_NOACCESS;
            }
            if attrs.cast::<u32>().read_unaligned() != 24 {
                return err::ERROR_INVALID_PARAMETER;
            }
        }
    }
    if !request.startup.is_null() {
        let required = if request.flags & 0x80000 == 0 {
            104
        } else {
            112
        };
        if !readable(request.startup, required) {
            return err::ERROR_NOACCESS;
        }
        if (request.startup.cast::<u32>().read_unaligned() as usize) < required {
            return err::ERROR_INVALID_PARAMETER;
        }
    }
    if let Err(code) = runas_target(request) {
        return code;
    }
    if request.token.is_null() {
        return err::ERROR_INVALID_HANDLE;
    }
    let mut kind = 0u32;
    let mut size = 0;
    if crate::advapi32::GetTokenInformation(
        request.token,
        8,
        (&mut kind as *mut u32).cast(),
        4,
        &mut size,
    ) == FALSE
    {
        return last_error();
    }
    if kind != 1 {
        return 1349;
    } // ERROR_BAD_TOKEN_TYPE
      // Same boundary as KERNEL32's explicit-primary-token process adapter.
    log::warn!("SHCreateProcessAsUserW: guest primary-token child creation unavailable");
    err::ERROR_PRIVILEGE_NOT_HELD
}

pub unsafe extern "win64" fn SHCreateProcessAsUserW(info: *const Process) -> BOOL {
    let code = if info.is_null() {
        err::ERROR_INVALID_PARAMETER
    } else if !readable(info.cast::<u32>(), 1) {
        err::ERROR_NOACCESS
    } else if info.cast::<u32>().read_unaligned() != 88 {
        err::ERROR_INVALID_PARAMETER
    } else if !readable(info, 1) {
        err::ERROR_NOACCESS
    } else {
        policy(info.read_unaligned())
    };
    set_last_error(code);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shell32::{wine_dialog::testing::Mount, wine_redirect::tests::Hive};

    #[test]
    fn startup_validation_and_runas_resolution_never_publish_process_handles() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = Mount::new();
        let _user = Hive::isolated(0x8000_0001usize as HANDLE);
        std::fs::write(dir.root.join("document.pfshellrunas"), b"").unwrap();
        std::fs::write(dir.root.join("test.exe"), b"").unwrap();
        unsafe {
            let mut info: Process = std::mem::zeroed();
            assert_eq!(SHCreateProcessAsUserW(&info), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            info.size = 88;
            info.mask = 0x40 | 0x400;
            let cwd = to_wide_z(r"Q:\TestShell");
            let executable = to_wide_z("test.exe");
            let other = to_wide_z("document.pfshellrunas");
            info.cwd = cwd.as_ptr();
            info.file = other.as_ptr();
            assert_eq!(runas_target(info), Err(ERROR_NO_ASSOCIATION));
            info.file = executable.as_ptr();
            assert_eq!(runas_target(info).unwrap(), r"Q:\TestShell\test.exe");
            let mut bytes = [0xaau8; 25];
            info.information = bytes.as_mut_ptr().add(1);
            let mut token = null_mut();
            assert_ne!(
                crate::advapi32::OpenProcessToken(crate::handles::CURRENT_PROCESS, 8, &mut token),
                FALSE
            );
            info.token = token;
            let mut raw = [0u8; 89];
            let ptr = raw.as_mut_ptr().add(1).cast::<Process>();
            ptr.write_unaligned(info);
            assert_eq!(SHCreateProcessAsUserW(ptr), FALSE);
            assert_eq!(last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(bytes, [0xaa; 25]);
            crate::handles::close(token);
            assert_eq!(SHCreateProcessAsUserW(ptr), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
        }
    }
}
