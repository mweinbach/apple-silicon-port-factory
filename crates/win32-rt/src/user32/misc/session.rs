//! USER lifecycle and role checks. Win64 prototypes and USIG signal values
//! from Wine 12.0-rc2 dlls/user32/{misc,user_main}.c and include/winuser.h.
//! ExitWindowsEx queues a consent round inside the application's window
//! station. It must never shut down the host or terminate a host process.
//! See Microsoft Learn WM_QUERYENDSESSION, WM_ENDSESSION, ExitWindowsEx,
//! LockWorkStation and the WM_LOGONNOTIFY identifiers in undocuser.h.

use super::*;
use crate::{advapi32, handles};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

const ERROR_NOT_LOGGED_ON: u32 = 1245;
const ERROR_NOT_LOGON_PROCESS: u32 = 1362;
const ERROR_SHUTDOWN_IN_PROGRESS: u32 = 1115;
const WM_LOGONNOTIFY: u32 = 0x4c;
const LN_LOCK_WORKSTATION: usize = 5;
const EWX_FORCE: u32 = 4;
const EWX_FORCEIFHUNG: u32 = 16;
const ENDSESSION_LOGOFF: isize = 0x8000_0000;
static PENDING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Roles {
    logon: bool,
    services: bool,
    notify: usize,
}
static ROLES: Mutex<Roles> = Mutex::new(Roles {
    logon: false,
    services: false,
    notify: 0,
});

fn fail(error: u32) -> BOOL {
    set_error(error);
    FALSE
}

// Check the effective guest identity. A caller with an anonymous or
// inaccessible thread token must not fall back to the primary token.
unsafe fn trusted() -> bool {
    let saved = crate::teb::last_error();
    let mut token = std::ptr::null_mut();
    if advapi32::OpenThreadToken(handles::CURRENT_THREAD, 8, TRUE, &mut token) == FALSE
        && (crate::teb::last_error() != 1008
            || advapi32::OpenProcessToken(handles::CURRENT_PROCESS, 8, &mut token) == FALSE)
    {
        return false;
    }
    // PRIVILEGE_SET, one LUID_AND_ATTRIBUTES for SeTcbPrivilege.
    let mut request = [1u32, 1, 7, 0, 0];
    let mut enabled = FALSE;
    let success = advapi32::PrivilegeCheck(token, request.as_mut_ptr().cast(), &mut enabled);
    handles::close(token);
    if success != FALSE && enabled != FALSE {
        set_error(saved);
        true
    } else {
        set_error(err::ERROR_PRIVILEGE_NOT_HELD);
        false
    }
}

pub unsafe extern "win64" fn RegisterLogonProcess(process: HANDLE, _secure: BOOL) -> u32 {
    if process as usize != std::process::id() as usize
        && !crate::kernel32::process::is_self(process)
    {
        return fail(err::ERROR_INVALID_HANDLE) as u32;
    }
    if !trusted() {
        return 0;
    }
    let mut roles = ROLES.lock().unwrap_or_else(|e| e.into_inner());
    if roles.logon {
        return fail(err::ERROR_ACCESS_DENIED) as u32;
    }
    roles.logon = true;
    1
}

pub unsafe extern "win64" fn RegisterServicesProcess(pid: u32) -> i32 {
    if pid != std::process::id() {
        return fail(e::INVALID_PARAMETER);
    }
    if !trusted() {
        return 0;
    }
    let mut roles = ROLES.lock().unwrap_or_else(|e| e.into_inner());
    if roles.services {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    roles.services = true;
    TRUE
}

pub unsafe extern "win64" fn SetLogonNotifyWindow(station: HANDLE, hwnd: HWND) -> u32 {
    if !station::is_station(station as usize) {
        return fail(err::ERROR_INVALID_HANDLE) as u32;
    }
    if !hwnd.is_null() && !window::exists(hwnd as usize) {
        return fail(e::INVALID_WINDOW_HANDLE) as u32;
    }
    let mut roles = ROLES.lock().unwrap_or_else(|e| e.into_inner());
    if !roles.logon {
        return fail(ERROR_NOT_LOGON_PROCESS) as u32;
    }
    if station as usize != GetProcessWindowStation() || !station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED) as u32;
    }
    roles.notify = hwnd as usize;
    1
}

pub unsafe extern "win64" fn LockWorkStation() -> BOOL {
    if !station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    let window = ROLES.lock().unwrap_or_else(|e| e.into_inner()).notify;
    if window == 0 || !window::exists(window) {
        return fail(ERROR_NOT_LOGGED_ON);
    }
    message::PostMessageW(window as HWND, WM_LOGONNOTIFY, LN_LOCK_WORKSTATION, 0)
}

pub unsafe extern "win64" fn SetWindowStationUser(station: u32, _user: u32) -> u32 {
    // Wine 12 exports two DWORD arguments here. No SID pointer is
    // available in this ABI, and a desktop app cannot change the logon SID.
    if !station::is_station(station as usize) {
        return fail(err::ERROR_INVALID_HANDLE) as u32;
    }
    if !ROLES.lock().unwrap_or_else(|e| e.into_inner()).logon {
        return fail(ERROR_NOT_LOGON_PROCESS) as u32;
    }
    fail(e::NOT_SUPPORTED) as u32
}

thread_local! {
    static SYSTEM_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub unsafe extern "win64" fn RegisterSystemThread(_flags: u32, reserved: u32) {
    if reserved != 0 {
        set_error(e::INVALID_PARAMETER);
        return;
    }
    let is_service = {
        let roles = ROLES.lock().unwrap_or_else(|e| e.into_inner());
        roles.services || roles.logon
    };
    if !is_service {
        set_error(err::ERROR_ACCESS_DENIED);
        return;
    }
    if trusted() {
        SYSTEM_THREAD.set(true);
    }
}

pub unsafe extern "win64" fn RegisterTasklist(window: u32) -> u32 {
    if window == 0 {
        return fail(e::INVALID_WINDOW_HANDLE) as u32;
    }
    let Some(w) = window::get(window as usize) else {
        return fail(e::INVALID_WINDOW_HANDLE) as u32;
    };
    {
        let d = w.data();
        if d.message_only || d.style & ws::CHILD != 0 || d.destroying {
            return fail(e::INVALID_PARAMETER) as u32;
        }
    }
    (!window::SetTaskmanWindow(window as usize as HWND).is_null()) as u32
}

// The request itself is pending across vetoes, nested message loops and
// queue retirement. Dropping an undelivered request releases the reservation.
struct Logoff(u32);
impl Drop for Logoff {
    fn drop(&mut self) {
        PENDING.store(false, Ordering::Release);
    }
}

impl Logoff {
    unsafe fn run(self) {
        let mut contacted = Vec::new();
        let mut threads = std::collections::HashSet::new();
        let mut allowed = true;
        let forced = self.0 & EWX_FORCE != 0;
        for h in window::top_level_windows() {
            let Some(w) = window::get(h) else {
                continue;
            };
            if w.data().message_only {
                continue;
            }
            threads.insert(w.tid);
            if forced {
                continue;
            }
            let mut consent = 0usize;
            let ok = message::SendMessageTimeoutW(
                h as HWND,
                0x11,
                0,
                ENDSESSION_LOGOFF,
                2,
                5000,
                &mut consent,
            );
            if ok == 0 && (!window::exists(h) || self.0 & EWX_FORCEIFHUNG != 0) {
                continue;
            }
            contacted.push(h);
            if ok == 0 || consent == 0 {
                allowed = false;
                break;
            }
        }
        for h in contacted {
            if window::exists(h) {
                message::SendMessageTimeoutW(
                    h as HWND,
                    0x16,
                    allowed as usize,
                    ENDSESSION_LOGOFF,
                    2,
                    5000,
                    std::ptr::null_mut(),
                );
            }
        }
        if allowed {
            for tid in threads {
                if let Some(q) = message::queue_of(tid) {
                    q.post_quit(0);
                }
            }
        }
    }
}

pub unsafe extern "win64" fn ExitWindowsEx(flags: u32, reason: u32) -> BOOL {
    const SHUTDOWN: u32 = 1;
    const REBOOT: u32 = 2;
    const POWEROFF: u32 = 8;
    const RESTART_APPS: u32 = 0x40;
    const HYBRID: u32 = 0x400000;
    let operation = flags & (SHUTDOWN | REBOOT | POWEROFF);
    if flags & !(SHUTDOWN | REBOOT | POWEROFF | EWX_FORCE | EWX_FORCEIFHUNG | RESTART_APPS | HYBRID)
        != 0
        || operation.count_ones() > 1
        || (flags & HYBRID != 0 && operation != SHUTDOWN)
        || (flags & RESTART_APPS != 0 && operation != REBOOT)
    {
        return fail(e::INVALID_PARAMETER);
    }
    if operation != 0 {
        return advapi32::InitiateSystemShutdownExW(
            std::ptr::null(),
            std::ptr::null(),
            0,
            (flags & EWX_FORCE != 0) as BOOL,
            (operation == REBOOT) as BOOL,
            reason,
        );
    }
    if SYSTEM_THREAD.get() || !station::on_interactive_station() {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    if window::top_level_windows().is_empty() {
        return fail(ERROR_NOT_LOGGED_ON);
    }
    if PENDING.swap(true, Ordering::AcqRel) {
        return fail(ERROR_SHUTDOWN_IN_PROGRESS);
    }
    let request = Logoff(flags);
    message::current_queue().call(move || request.run());
    TRUE
}

pub unsafe extern "win64" fn UserSignalProc(code: u32, id: u32, flags: u32, _module: u16) -> u16 {
    const GUI: u32 = 2;
    let saved = crate::teb::last_error();
    match code {
        0x10 if id == crate::teb::thread_id() && flags & GUI != 0 => {
            let _ = message::current_queue();
        }
        0x20 if id == crate::teb::thread_id() => {
            forget_thread_hotkeys(id);
            SYSTEM_THREAD.set(false);
            message::detach_current_queue();
        }
        0x200 if id == std::process::id() && flags & GUI != 0 => {
            User32InitializeImmEntryTable(IMM_INIT_MAGIC);
        }
        0x300 if id == std::process::id() => {
            *ROLES.lock().unwrap_or_else(|e| e.into_inner()) = Roles::default();
        }
        // Win16 module signals and informational Win32 process events
        // have no additional owned state in this loader.
        _ => (),
    }
    set_error(saved);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_role_validation_and_shutdown_privileges() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(RegisterLogonProcess(handles::CURRENT_PROCESS, TRUE), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(RegisterServicesProcess(0), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(RegisterServicesProcess(std::process::id()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
            RegisterSystemThread(0, 1);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            RegisterSystemThread(0, 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(ExitWindowsEx(3, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(ExitWindowsEx(2, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
            let station = GetProcessWindowStation();
            assert_eq!(
                SetLogonNotifyWindow(station as HANDLE, std::ptr::null_mut()),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_LOGON_PROCESS);
            assert_eq!(SetWindowStationUser(0, 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(LockWorkStation(), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_LOGGED_ON);
        }
    }

    #[test]
    fn tasklist_is_validated_unique_and_freed_with_its_window() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let h = window::create_virtual_dialog_hwnd(
                "SwitchTasks",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert_eq!(RegisterTasklist(0), 0);
            assert_eq!(RegisterTasklist(h as u32), 1);
            assert_eq!(window::GetTaskmanWindow() as usize, h);
            assert_eq!(RegisterTasklist(h as u32), 0);
            window::DestroyWindow(h as HWND);
            assert!(window::GetTaskmanWindow().is_null());
        }
    }

    #[test]
    fn thread_signal_retains_last_error_and_separates_queues() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let tid = crate::teb::thread_id();
            if tid == 0 {
                return;
            }
            set_error(0x4567);
            assert_eq!(UserSignalProc(0x10, tid, 3, 0), 0);
            assert!(message::queue_of(tid).is_some());
            assert_eq!(UserSignalProc(0x20, tid.wrapping_add(1), 3, 0), 0);
            assert!(message::queue_of(tid).is_some());
            assert_eq!(UserSignalProc(0x20, tid, 3, 0), 0);
            assert!(message::queue_of(tid).is_none());
            assert_eq!(crate::teb::last_error(), 0x4567);
        }
    }
}
