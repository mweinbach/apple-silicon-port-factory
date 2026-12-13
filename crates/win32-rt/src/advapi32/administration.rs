//! Administrative calls use the standard guest token and the standalone
//! guest service model. They never authenticate, start a process, or change
//! the power state of the machine hosting the guest.
//! Win64 layouts from winbase.h, winreg.h and Wine 12.0-rc2
//! dlls/advapi32/{security.c,advapi.c,advapi32.spec}.

use super::{guest_io as io, is_local_machine, TokenObj};
use crate::types::{err::*, BOOL, HANDLE, LPCSTR, LPCWSTR, LPVOID, LPWSTR};

const ERROR_NO_SHUTDOWN_IN_PROGRESS: u32 = 1116;
const ERROR_LOGON_FAILURE: u32 = 1326;
const ERROR_BAD_TOKEN_TYPE: u32 = 1349;
const ERROR_INVALID_LOGON_TYPE: u32 = 1367;
const SE_SHUTDOWN_PRIVILEGE: u32 = 19;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const MAX_SHUTDOWN_TIMEOUT: u32 = 10 * 365 * 24 * 60 * 60;

unsafe fn local(machine: *const u8, wide: bool) -> Result<(), u32> {
    if !machine.is_null() {
        let name = io::name(machine, wide, 257)?;
        if !is_local_machine(Some(&name)) {
            return Err(ERROR_NOT_SUPPORTED);
        }
    }
    Ok(())
}

unsafe fn abort(machine: *const u8, wide: bool) -> Result<(), u32> {
    local(machine, wide)?;
    // No pending guest shutdown can be created by this token.
    Err(ERROR_NO_SHUTDOWN_IN_PROGRESS)
}

pub unsafe extern "win64" fn AbortSystemShutdownA(machine: LPCSTR) -> BOOL {
    io::boolean(abort(machine, false))
}

pub unsafe extern "win64" fn AbortSystemShutdownW(machine: LPCWSTR) -> BOOL {
    io::boolean(abort(machine.cast(), true))
}

unsafe fn initiate(
    machine: *const u8,
    message: *const u8,
    timeout: u32,
    flags: u32,
    wide: bool,
) -> Result<(), u32> {
    if timeout > MAX_SHUTDOWN_TIMEOUT
        || flags & !0x3fff != 0
        || (flags & 0x1c).count_ones() > 1
        || (flags & 0x20 != 0 && timeout != 0)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    local(machine, wide)?;
    if !message.is_null() {
        io::name(message, wide, 32768)?;
    }
    crate::kernel32::guest::require_privilege(SE_SHUTDOWN_PRIVILEGE)?;
    log::warn!(
        "advapi32!InitiateShutdown: guest power-state transitions are unavailable; host shutdown is refused"
    );
    Err(ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn InitiateShutdownA(
    machine: LPCSTR,
    message: LPCSTR,
    timeout: u32,
    flags: u32,
    _reason: u32,
) -> u32 {
    io::status(initiate(machine, message, timeout, flags, false))
}

pub unsafe extern "win64" fn InitiateShutdownW(
    machine: LPCWSTR,
    message: LPCWSTR,
    timeout: u32,
    flags: u32,
    _reason: u32,
) -> u32 {
    io::status(initiate(
        machine.cast(),
        message.cast(),
        timeout,
        flags,
        true,
    ))
}

fn flags(force: BOOL, reboot: BOOL) -> u32 {
    (if force != 0 { 3 } else { 0 }) | (if reboot != 0 { 4 } else { 0 })
}

pub unsafe extern "win64" fn InitiateSystemShutdownExA(
    machine: LPCSTR,
    message: LPCSTR,
    timeout: u32,
    force: BOOL,
    reboot: BOOL,
    _reason: u32,
) -> BOOL {
    io::boolean(initiate(
        machine,
        message,
        timeout,
        flags(force, reboot),
        false,
    ))
}

pub unsafe extern "win64" fn InitiateSystemShutdownExW(
    machine: LPCWSTR,
    message: LPCWSTR,
    timeout: u32,
    force: BOOL,
    reboot: BOOL,
    _reason: u32,
) -> BOOL {
    io::boolean(initiate(
        machine.cast(),
        message.cast(),
        timeout,
        flags(force, reboot),
        true,
    ))
}

pub unsafe extern "win64" fn InitiateSystemShutdownA(
    machine: LPCSTR,
    message: LPCSTR,
    timeout: u32,
    force: BOOL,
    reboot: BOOL,
) -> BOOL {
    InitiateSystemShutdownExA(machine, message, timeout, force, reboot, 0)
}

pub unsafe extern "win64" fn InitiateSystemShutdownW(
    machine: LPCWSTR,
    message: LPCWSTR,
    timeout: u32,
    force: BOOL,
    reboot: BOOL,
) -> BOOL {
    InitiateSystemShutdownExW(machine, message, timeout, force, reboot, 0)
}

pub unsafe extern "win64" fn NotifyBootConfigStatus(_acceptable: BOOL) -> BOOL {
    // Requires administrative SCM access. There is no guest boot sequence.
    super::err(ERROR_ACCESS_DENIED, 0)
}

// Wine specifies one DWORD but does not define a flag mask. Refuse the
// request without advertising a migration service or inventing flag values.
pub unsafe extern "win64" fn QueryWindows31FilesMigration(kind: u32) -> BOOL {
    log::warn!(
        "advapi32!QueryWindows31FilesMigration({kind:#x}): Win3.1 migration subsystem is absent on Win64"
    );
    super::err(ERROR_CALL_NOT_IMPLEMENTED, 0)
}
pub unsafe extern "win64" fn SynchronizeWindows31FilesAndWindowsNTRegistry(
    _a: u32,
    _b: u32,
    _c: u32,
    _d: u32,
) -> BOOL {
    log::warn!(
        "advapi32!SynchronizeWindows31FilesAndWindowsNTRegistry: Win3.1 migration subsystem is absent on Win64"
    );
    super::err(ERROR_CALL_NOT_IMPLEMENTED, 0)
}

// The process token represents a single pre-existing local guest identity.
// It cannot authenticate additional identities. Never read passwords or return
// a copy of the current token as a stand-in for a new logon.
unsafe fn logon(
    user: *const u8,
    domain: *const u8,
    kind: u32,
    provider: u32,
    out: *mut HANDLE,
    wide: bool,
) -> Result<(), u32> {
    io::output(out)?;
    let _ = io::name(user, wide, 257)?;
    if !matches!(kind, 2..=5 | 7..=9) {
        return Err(ERROR_INVALID_LOGON_TYPE);
    }
    if provider > 4 || (kind == 9 && !matches!(provider, 0 | 3)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !domain.is_null() {
        let _ = io::name(domain, wide, 257)?;
    }
    log::warn!(
        "advapi32!LogonUser(type={kind}, provider={provider}): standalone guest has no secondary logon authentication provider"
    );
    Err(ERROR_LOGON_FAILURE)
}

pub unsafe extern "win64" fn LogonUserA(
    user: LPCSTR,
    domain: LPCSTR,
    _password: LPCSTR,
    kind: u32,
    provider: u32,
    out: *mut HANDLE,
) -> BOOL {
    io::boolean(logon(user, domain, kind, provider, out, false))
}

pub unsafe extern "win64" fn LogonUserW(
    user: LPCWSTR,
    domain: LPCWSTR,
    _password: LPCWSTR,
    kind: u32,
    provider: u32,
    out: *mut HANDLE,
) -> BOOL {
    io::boolean(logon(user.cast(), domain.cast(), kind, provider, out, true))
}

unsafe fn process_args(
    logon_flags: u32,
    app: LPCWSTR,
    cmd: LPWSTR,
    creation_flags: u32,
    cwd: LPCWSTR,
    startup: LPVOID,
    info: LPVOID,
) -> Result<(), u32> {
    if logon_flags > 2
        || (app.is_null() && cmd.is_null())
        || (creation_flags & (CREATE_NEW_CONSOLE | DETACHED_PROCESS)
            == CREATE_NEW_CONSOLE | DETACHED_PROCESS)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !app.is_null() {
        let _ = io::name(app.cast(), true, 32768)?;
    }
    if !cmd.is_null() {
        let _ = io::name(cmd.cast(), true, 32768)?;
    }
    if !cwd.is_null() {
        let _ = io::name(cwd.cast(), true, 32768)?;
    }
    io::check(startup as usize, 104, false)?;
    io::check(info as usize, 24, true)
}

pub unsafe extern "win64" fn CreateProcessWithTokenW(
    token: HANDLE,
    logon_flags: u32,
    app: LPCWSTR,
    cmd: LPWSTR,
    flags: u32,
    _environment: LPVOID,
    cwd: LPCWSTR,
    startup: LPVOID,
    info: LPVOID,
) -> BOOL {
    io::boolean((|| {
        let object = TokenObj::resolve(token, 8)?;
        if object.token_type != super::TOKEN_PRIMARY {
            return Err(ERROR_BAD_TOKEN_TYPE);
        }
        process_args(logon_flags, app, cmd, flags, cwd, startup, info)?;
        // The caller does not hold SeImpersonatePrivilege.
        Err(ERROR_PRIVILEGE_NOT_HELD)
    })())
}

pub unsafe extern "win64" fn CreateProcessWithLogonW(
    user: LPCWSTR,
    domain: LPCWSTR,
    _password: LPCWSTR,
    logon_flags: u32,
    app: LPCWSTR,
    cmd: LPWSTR,
    flags: u32,
    _environment: LPVOID,
    cwd: LPCWSTR,
    startup: LPVOID,
    info: LPVOID,
) -> BOOL {
    io::boolean((|| {
        let _ = io::name(user.cast(), true, 257)?;
        if !domain.is_null() {
            let _ = io::name(domain.cast(), true, 257)?;
        }
        process_args(logon_flags, app, cmd, flags, cwd, startup, info)?;
        log::warn!(
            "advapi32!CreateProcessWithLogonW(logon_flags={logon_flags:#x}): standalone guest has no secondary logon service"
        );
        Err(ERROR_LOGON_FAILURE)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn status_and_boolean_conventions_and_no_side_effects() {
        unsafe {
            crate::teb::set_last_error(0x1234);
            assert_eq!(
                InitiateShutdownA(null(), null(), 0, 0xc, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                InitiateShutdownW(null(), null(), 0, 4, 0),
                ERROR_PRIVILEGE_NOT_HELD
            );
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(InitiateSystemShutdownW(null(), null(), u32::MAX, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(AbortSystemShutdownW(null()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_NO_SHUTDOWN_IN_PROGRESS);
            let mut output = 0x1122usize as HANDLE;
            assert_eq!(LogonUserA(null(), null(), null(), 2, 0, &mut output), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                LogonUserA(b"\0".as_ptr(), null(), null(), 0, 0, &mut output),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_LOGON_TYPE);
            assert_eq!(output as usize, 0x1122);
            let mut info = [0xcc; 24];
            assert_eq!(
                CreateProcessWithTokenW(
                    null_mut(),
                    0,
                    null(),
                    null_mut(),
                    0,
                    null_mut(),
                    null(),
                    null_mut(),
                    info.as_mut_ptr().cast()
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(info, [0xcc; 24]);

            // No supplied value can enable a legacy migration service.
            assert_eq!(QueryWindows31FilesMigration(4), 0);
            assert_eq!(crate::teb::last_error(), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(QueryWindows31FilesMigration(1), 0);
            assert_eq!(crate::teb::last_error(), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(SynchronizeWindows31FilesAndWindowsNTRegistry(1, 0, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_CALL_NOT_IMPLEMENTED);

            // LogonUserW and CreateProcessWithLogonW validate inputs and fail with
            // ERROR_LOGON_FAILURE without creating tokens or processes.
            let user_w = crate::strings::to_wide_z("guest");
            let app_w = crate::strings::to_wide_z(r"C:\Windows\notepad.exe");
            let startup = [0u8; 104];
            assert_eq!(
                LogonUserW(user_w.as_ptr(), null(), null(), 2, 0, &mut output),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_LOGON_FAILURE);
            assert_eq!(output as usize, 0x1122);
            assert_eq!(
                CreateProcessWithLogonW(
                    user_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    app_w.as_ptr(),
                    null_mut(),
                    CREATE_NEW_CONSOLE | DETACHED_PROCESS,
                    null_mut(),
                    null(),
                    startup.as_ptr() as LPVOID,
                    info.as_mut_ptr().cast(),
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CreateProcessWithLogonW(
                    user_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    app_w.as_ptr(),
                    null_mut(),
                    0,
                    null_mut(),
                    null(),
                    startup.as_ptr() as LPVOID,
                    info.as_mut_ptr().cast(),
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_LOGON_FAILURE);
            assert_eq!(info, [0xcc; 24]);
        }
    }
}
