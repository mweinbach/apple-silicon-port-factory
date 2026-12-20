//! Process-level kernel32 APIs: command line, environment, exit, startup
//! info, pointer encoding, error mode, debugging, FormatMessage, toolhelp,
//! job objects and misc.

use crate::handles::{self, KObject};
use crate::process as pr;
use crate::strings::*;
use crate::teb;
use crate::types::*;
use crate::unwind;
use std::any::Any;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

mod appmodel;
mod affinity_update;
mod binary_type;
pub(crate) mod child;
mod recovery;
pub(crate) use recovery::recover_submitted_application;
// @exports ApplicationRecoveryFinished ApplicationRecoveryInProgress
// @exports RegisterApplicationRecoveryCallback
pub use recovery::{
    ApplicationRecoveryFinished, ApplicationRecoveryInProgress,
    RegisterApplicationRecoveryCallback,
};

mod power;
// @exports PowerSetRequest PowerCreateRequest PowerClearRequest GetDevicePowerState
// @exports RequestDeviceWakeup CancelDeviceWakeupRequest RequestWakeupLatency
// @exports IsSystemResumeAutomatic SetSystemPowerState
pub use power::{
    PowerSetRequest, PowerCreateRequest, PowerClearRequest, GetDevicePowerState,
    RequestDeviceWakeup, CancelDeviceWakeupRequest, RequestWakeupLatency, IsSystemResumeAutomatic,
    SetSystemPowerState,
};

mod debug;
// @exports ContinueDebugEvent WaitForDebugEvent WaitForDebugEventEx DebugSetProcessKillOnExit
// @exports DebugBreakProcess
pub use debug::{
    ContinueDebugEvent, WaitForDebugEvent, WaitForDebugEventEx, DebugSetProcessKillOnExit,
    DebugBreakProcess,
};

mod fail_fast;
// @exports RaiseFailFastException
pub use fail_fast::RaiseFailFastException;
mod snapshot;
mod start;
// @exports CreateProcessInternalA CreateProcessInternalW CreateProcessAsUserA CreateProcessAsUserW
// @exports FatalExit RegisterWaitForInputIdle WinExec LoadModule Toolhelp32ReadProcessMemory
pub use start::{
    CreateProcessAsUserA, CreateProcessAsUserW, CreateProcessInternalA, CreateProcessInternalW,
    FatalExit, LoadModule, RegisterWaitForInputIdle, Toolhelp32ReadProcessMemory, WinExec,
};
mod toolhelp;
pub use appmodel::PackageId;

fn set_err(e: u32) {
    teb::set_last_error(e);
}

// ---------------------------------------------------------------------------
// Last error
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetLastError() -> u32 {
    teb::last_error()
}
pub unsafe extern "win64" fn SetLastError(e: u32) {
    teb::set_last_error(e)
}
pub unsafe extern "win64" fn SetLastErrorEx(e: u32, _t: u32) {
    teb::set_last_error(e)
}
pub unsafe extern "win64" fn RestoreLastError(e: u32) {
    teb::set_last_error(e)
}

// ---------------------------------------------------------------------------
// Command line / environment
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetCommandLineW() -> LPWSTR {
    pr::cmdline_w()
}
pub unsafe extern "win64" fn GetCommandLineA() -> LPSTR {
    pr::cmdline_a()
}

// Wine 12.0-rc2 dlls/kernelbase/process.c and kernel32/tests/environ.c,
// Copyright 1996, 1998 Alexandre Julliard and 2002 Dmitry Timoshkov.
// SPDX-License-Identifier: LGPL-2.1-or-later
// Each caller gets a process-heap snapshot distinct from the loader's PEB.
unsafe fn env_snapshot<T: Copy>(block: &[T]) -> *mut T {
    let ptr =
        super::memory::HeapAlloc(crate::heap::process_heap(), 0, std::mem::size_of_val(block))
            .cast::<T>();
    if !ptr.is_null() {
        std::ptr::copy_nonoverlapping(block.as_ptr(), ptr, block.len());
    }
    ptr
}

pub unsafe extern "win64" fn GetEnvironmentStringsW() -> LPWSTR {
    env_snapshot(&pr::environment_units())
}

// @exports GetEnvironmentStrings
pub use self::GetEnvironmentStringsA as GetEnvironmentStrings;

pub unsafe extern "win64" fn GetEnvironmentStringsA() -> LPSTR {
    env_snapshot(&pr::environment_bytes())
}

pub unsafe extern "win64" fn FreeEnvironmentStringsW(ptr: LPWSTR) -> BOOL {
    super::memory::HeapFree(crate::heap::process_heap(), 0, ptr.cast())
}

pub unsafe extern "win64" fn FreeEnvironmentStringsA(ptr: LPSTR) -> BOOL {
    super::memory::HeapFree(crate::heap::process_heap(), 0, ptr.cast())
}

// Each UNICODE_STRING passed to the native environment API has a 16-bit
// byte count. A UTF-16 code unit uses at most three bytes in the guest UTF-8 ACP.
const MAX_ENV_UNITS: usize = u16::MAX as usize / 2;
const MAX_ENV_UTF8: usize = MAX_ENV_UNITS * 3;

// SetEnvironmentStrings rejects any malformed row before replacing the
// environment. CreateProcess accepts a child block and skips invalid rows.
unsafe fn environment_rows(
    env: *const c_void,
    unicode: bool,
    strict: bool,
) -> Option<Vec<(String, String)>> {
    if env.is_null() {
        return None;
    }
    let mut vars = Vec::new();
    let mut p = env.cast::<u8>();
    loop {
        let row = if unicode {
            let units = wide_vec_unaligned(p.cast());
            if units.is_empty() {
                break;
            }
            p = p.add((units.len() + 1) * 2);
            if strict {
                String::from_utf16(&units).ok()?
            } else {
                String::from_utf16_lossy(&units)
            }
        } else {
            let bytes = cstr_slice(p);
            if bytes.is_empty() {
                break;
            }
            p = p.add(bytes.len() + 1);
            String::from_utf8_lossy(bytes).into_owned()
        };
        // The native store can carry hidden rows such as =C:=C:\cwd.
        // A leading '=' is part of that key and needs a second separator.
        let start = usize::from(row.starts_with('='));
        if let Some(separator) = row[start..].find('=').map(|offset| offset + start) {
            let (name, value) = (&row[..separator], &row[separator + 1..]);
            // RtlSetEnvironmentVariable uses byte-counted UNICODE_STRINGs.
            if strict
                && (name.encode_utf16().count() > MAX_ENV_UNITS
                    || value.encode_utf16().count() > MAX_ENV_UNITS)
            {
                return None;
            }
            vars.push((name.to_owned(), value.to_owned()));
        } else if strict {
            return None;
        }
    }
    Some(vars)
}

unsafe fn set_environment_strings(env: *const c_void, unicode: bool) -> BOOL {
    let Some(vars) = environment_rows(env, unicode, true) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if !pr::set_current_env(vars) {
        set_err(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn SetEnvironmentStringsW(env: LPWSTR) -> BOOL {
    set_environment_strings(env.cast(), true)
}

pub unsafe extern "win64" fn SetEnvironmentStringsA(env: LPSTR) -> BOOL {
    set_environment_strings(env.cast(), false)
}

pub unsafe extern "win64" fn GetEnvironmentVariableW(name: LPCWSTR, buf: LPWSTR, size: u32) -> u32 {
    let name = read_wide_units_z(name, MAX_ENV_UNITS + 1);
    let value = String::from_utf16(&name).ok().and_then(|key| pr::get_env(&key));
    let Some(value) = value else {
        set_err(err::ERROR_ENVVAR_NOT_FOUND);
        return 0;
    };
    // A successful empty read writes a terminator and preserves LastError.
    write_wide_buf(&value, buf, size as usize).1 as u32
}

pub unsafe extern "win64" fn GetEnvironmentVariableA(name: LPCSTR, buf: LPSTR, size: u32) -> u32 {
    let name = read_ansi_z(name, MAX_ENV_UTF8 + 1);
    let Some(value) = pr::get_env(&name) else {
        set_err(err::ERROR_ENVVAR_NOT_FOUND);
        return 0;
    };
    write_ansi_buf(&value, buf, size as usize).1 as u32
}

unsafe fn counted_environment_string(input: LPCWSTR) -> Option<crate::ntdll::UNICODE_STRING> {
    let units = (0..=MAX_ENV_UNITS).find(|&i| input.add(i).read_unaligned() == 0)?;
    let len = (units * 2) as u16;
    Some(crate::ntdll::UNICODE_STRING { len, max: len, buf: input.cast_mut() })
}

pub unsafe extern "win64" fn SetEnvironmentVariableW(name: LPCWSTR, value: LPCWSTR) -> BOOL {
    if name.is_null() {
        set_err(err::ERROR_ENVVAR_NOT_FOUND);
        return FALSE;
    }
    let Some(name) = counted_environment_string(name) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let value = if value.is_null() {
        None
    } else {
        let Some(value) = counted_environment_string(value) else {
            set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        Some(value)
    };
    // The native API distinguishes deletion from an empty assignment and
    // allows a leading '=' on the hidden per-drive entries (for example =C:).
    let status = crate::ntdll::RtlSetEnvironmentVariable(
        std::ptr::null_mut(),
        &name,
        value.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
    );
    if status != crate::ntdll::STATUS_SUCCESS {
        set_err(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn SetEnvironmentVariableA(name: LPCSTR, value: LPCSTR) -> BOOL {
    if name.is_null() {
        set_err(err::ERROR_ENVVAR_NOT_FOUND);
        return FALSE;
    }
    let name = to_wide_z(&read_ansi_z(name, MAX_ENV_UTF8 + 1));
    let value = read_ansi_z_opt(value, MAX_ENV_UTF8 + 1).map(|s| to_wide_z(&s));
    SetEnvironmentVariableW(name.as_ptr(), value.as_deref().map_or(std::ptr::null(), <[u16]>::as_ptr))
}

pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                let name = &after[..j];
                match pr::get_env(name) {
                    Some(v) if !name.is_empty() => {
                        out.push_str(&v);
                        rest = &after[j + 1..];
                    }
                    _ => {
                        out.push_str(&rest[i..i + j + 2]);
                        rest = &after[j + 1..];
                    }
                }
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

pub unsafe extern "win64" fn ExpandEnvironmentStringsW(src: LPCWSTR, dst: LPWSTR, size: u32) -> u32 {
    let mut required = 0usize;
    let status = crate::ntdll::RtlExpandEnvironmentStrings(
        std::ptr::null(), src, wcslen(src), dst, size.min(32767) as usize, &mut required,
    );
    if status != crate::ntdll::STATUS_SUCCESS && status != crate::ntdll::STATUS_BUFFER_TOO_SMALL {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    required as u32
}

// Wine 12.0-rc2 dlls/kernelbase/process.c and dlls/kernel32/tests/environ.c.
// Copyright 1996, 1998 Alexandre Julliard, 2002 Dmitry Timoshkov.
// LGPL-2.1-or-later. On the ANSI path, an exact fit including the NUL is
// still one byte too short. A successful return counts just the data and NUL.
pub unsafe extern "win64" fn ExpandEnvironmentStringsA(src: LPCSTR, dst: LPSTR, size: u32) -> u32 {
    let expanded = expand_env(&from_ansi(src));
    let Ok(needed) = u32::try_from(expanded.len() + 1) else {
        set_err(err::ERROR_MORE_DATA);
        return 0;
    };
    if size <= needed {
        if size != 0 && !dst.is_null() {
            dst.write(0);
        }
        return needed.checked_add(1).unwrap_or_else(|| {
            set_err(err::ERROR_MORE_DATA);
            0
        });
    }
    if !dst.is_null() {
        write_ansi_buf(&expanded, dst, size as usize);
    }
    needed
}

// ---------------------------------------------------------------------------
// Process identity / exit
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetCurrentProcess() -> HANDLE {
    handles::CURRENT_PROCESS
}
pub unsafe extern "win64" fn GetCurrentProcessId() -> u32 {
    std::process::id()
}
pub unsafe extern "win64" fn GetProcessId(h: HANDLE) -> u32 {
    if h == handles::CURRENT_PROCESS || handles::get_as::<ProcessObj>(h).is_some() {
        std::process::id()
    } else if let Some(c) = handles::get_as::<ChildProcessObj>(h) {
        c.pid
    } else if let Some(result) = crate::ntdll::passive582::process_info(h) {
        result.map(|(pid, _)| pid).unwrap_or_else(|_| {
            set_err(err::ERROR_ACCESS_DENIED);
            0
        })
    } else {
        set_err(err::ERROR_INVALID_HANDLE);
        0
    }
}

// Wine 12.0-rc2 dlls/kernel32/process.c GetProcessFlags, and
// dlls/kernelbase/debug.c IsDebuggerPresent. Copyright 1996, 1998,
// 1999 Alexandre Julliard, LGPL-2.1-or-later.
fn process_flags(subsystem: u32, oem: bool, debugged: bool) -> u32 {
    const IMAGE_SUBSYSTEM_WINDOWS_CUI: u32 = 3;
    const PDB32_DEBUGGED: u32 = 0x0001;
    const PDB32_CONSOLE_PROC: u32 = 0x0020;
    const PDB32_FILE_APIS_OEM: u32 = 0x0040;
    let mut flags = 0;
    if subsystem == IMAGE_SUBSYSTEM_WINDOWS_CUI {
        flags |= PDB32_CONSOLE_PROC;
    }
    if oem {
        flags |= PDB32_FILE_APIS_OEM;
    }
    if debugged {
        flags |= PDB32_DEBUGGED;
    }
    flags
}

pub unsafe extern "win64" fn GetProcessFlags(pid: u32) -> u32 {
    if pid != 0 && pid != GetCurrentProcessId() {
        return 0;
    }
    // The loader captures the PE subsystem in the guest PEB at image load.
    // These bits describe only the guest, independent of the host process.
    let peb = teb::peb();
    process_flags(
        teb::field(peb, teb::peb_off::IMAGE_SUBSYSTEM),
        super::file::AreFileApisANSI() == FALSE,
        teb::field::<u8>(peb, teb::peb_off::BEING_DEBUGGED) != 0,
    )
}

/// Handle to our own process obtained through OpenProcess / NtOpenProcess / DuplicateHandle.
pub struct ProcessObj;
impl KObject for ProcessObj {
    fn type_name(&self) -> &'static str {
        "Process"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn handles::Waitable> {
        Some(self)
    }
}

impl handles::Waitable for ProcessObj {
    fn is_signaled(&self, _g: &handles::WaitGuard, _tid: u32) -> bool {
        // The current process is never signaled while still executing.
        false
    }
    fn acquire(&self, _g: &handles::WaitGuard, _tid: u32) -> bool {
        false
    }
}

/// Shared singleton `ProcessObj` representing the current process so multiple real handles
/// to self (`OpenProcess`, `NtOpenProcess`, `DuplicateHandle(CURRENT_PROCESS)`) share object identity.
pub(crate) fn current_process_object() -> Arc<ProcessObj> {
    static SELF_PROC: OnceLock<Arc<ProcessObj>> = OnceLock::new();
    Arc::clone(SELF_PROC.get_or_init(|| Arc::new(ProcessObj)))
}

/// Handle to a real child guest process launched by `CreateProcessW` on macOS.
pub struct ChildProcessObj {
    pub pid: u32,
    pub exe_win: String,
    pub exit_code: handles::Guarded<Option<u32>>,
    #[cfg(not(target_os = "ios"))]
    terminated_code: handles::Guarded<Option<u32>>,
    #[cfg(not(target_os = "ios"))]
    os_pid: std::sync::atomic::AtomicI32,
}

impl ChildProcessObj {
    pub fn current_exit_code(&self) -> Option<u32> {
        let g = handles::wait_lock();
        *self.exit_code.get(&g)
    }

    #[cfg(not(target_os = "ios"))]
    fn finish_reaped(&self, guest_code: Option<u32>, fallback_code: u32) {
        self.os_pid.store(0, Ordering::Release);
        let newly_finished = {
            let g = handles::wait_lock();
            let slot = self.exit_code.get(&g);
            if slot.is_none() {
                let term_code = *self.terminated_code.get(&g);
                // Prefer an explicit 32-bit guest exit code if the child completed ExitProcess/return;
                // otherwise prefer the 32-bit code passed to TerminateProcess over POSIX signal fallback.
                let final_code = guest_code.or(term_code).unwrap_or(fallback_code);
                *slot = Some(final_code);
                Some(final_code)
            } else {
                None
            }
        };
        handles::notify_object_key(handles::obj_key(self), usize::MAX);
        if let Some(code) = newly_finished {
            notify_jobs_of_child_exit(self.pid, code);
        }
    }
}

impl KObject for ChildProcessObj {
    fn type_name(&self) -> &'static str {
        "ChildProcess"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn handles::Waitable> {
        Some(self)
    }
}

impl handles::Waitable for ChildProcessObj {
    fn is_signaled(&self, g: &handles::WaitGuard, _tid: u32) -> bool {
        self.exit_code.get(g).is_some()
    }
    fn acquire(&self, _g: &handles::WaitGuard, _tid: u32) -> bool {
        false
    }
}

/// Companion waitable thread handle returned in `PROCESS_INFORMATION.hThread` for a child process.
pub struct ChildThreadObj {
    pub tid: u32,
    pub process: Arc<ChildProcessObj>,
}

impl KObject for ChildThreadObj {
    fn type_name(&self) -> &'static str {
        "ChildThread"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn handles::Waitable> {
        Some(self)
    }
}

impl handles::Waitable for ChildThreadObj {
    fn is_signaled(&self, g: &handles::WaitGuard, _tid: u32) -> bool {
        self.process.exit_code.get(g).is_some()
    }
    fn acquire(&self, _g: &handles::WaitGuard, _tid: u32) -> bool {
        false
    }
    fn wait_key(&self) -> usize {
        handles::obj_key(&*self.process)
    }
}

fn child_processes() -> &'static std::sync::Mutex<std::collections::HashMap<u32, std::sync::Weak<ChildProcessObj>>> {
    static MAP: OnceLock<std::sync::Mutex<std::collections::HashMap<u32, std::sync::Weak<ChildProcessObj>>>> =
        OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(super) fn guest_process_ids() -> Vec<u32> {
    // current_exit_code takes the wait lock. Pin the children and release
    // the registry lock first, so concurrent exit notifications can proceed.
    let children: Vec<_> = {
        let registry = crate::thread::defer_lock(child_processes());
        registry.values().filter_map(std::sync::Weak::upgrade).collect()
    };
    let mut ids = vec![std::process::id()];
    ids.extend(
        children
            .into_iter()
            .filter(|child| child.current_exit_code().is_none())
            .map(|child| child.pid),
    );
    ids[1..].sort_unstable();
    ids
}

pub(crate) fn find_child_process(pid: u32) -> Option<Arc<ChildProcessObj>> {
    let mut m = crate::thread::defer_lock(child_processes());
    let obj = m.get(&pid).and_then(|w| w.upgrade());
    if obj.is_none() {
        m.remove(&pid);
    }
    obj
}

pub unsafe extern "win64" fn OpenProcess(access: u32, inherit: BOOL, pid: u32) -> HANDLE {
    let flags = if inherit != 0 { handles::HANDLE_FLAG_INHERIT } else { 0 };
    let grant = if access == 0 { 0 } else {
        match crate::ntdll::user_process::map_process_access(access) {
            Ok(grant) => grant,
            Err(status) => {
                set_err(crate::ntdll::RtlNtStatusToDosError(status));
                return std::ptr::null_mut();
            }
        }
    };
    let open = |obj: Arc<dyn KObject>| {
        let handle = handles::insert_with_flags(obj, flags);
        crate::ntdll::user_process::record_handle_access(handle, grant);
        handle
    };
    if pid == std::process::id() {
        return open(current_process_object());
    }
    if pid == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    if let Some(child) = find_child_process(pid) {
        return open(child);
    }
    if let Some((h, _)) = crate::ntdll::passive582::open(pid, grant, flags) {
        return h;
    }
    log::debug!("OpenProcess({pid}): not our process or known child");
    set_err(err::ERROR_ACCESS_DENIED);
    std::ptr::null_mut()
}

pub fn is_self(h: HANDLE) -> bool {
    h == handles::CURRENT_PROCESS || handles::get_as::<ProcessObj>(h).is_some()
}

pub unsafe extern "win64" fn ExitProcess(code: u32) -> ! {
    log::info!("ExitProcess({code}) called from {}", crate::symbolize(return_address()));
    pr::exit_process(code)
}

pub unsafe extern "win64" fn TerminateProcess(h: HANDLE, code: u32) -> BOOL {
    if let Some(status) = crate::ntdll::passive582::terminate(h, code) {
        if status == 0 { return TRUE; }
        set_err(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    if is_self(h) {
        log::info!("TerminateProcess(self, {code}) called from {}", crate::symbolize(return_address()));
        pr::exit_process(code)
    }
    if let Some(child) = handles::get_as::<ChildProcessObj>(h) {
        #[cfg(not(target_os = "ios"))]
        {
            // Record the requested full 32-bit exit code before sending SIGKILL so the reaper
            // cannot observe signal death before `terminated_code` is visible.
            let already_exited = {
                let g = handles::wait_lock();
                if child.exit_code.get(&g).is_some() {
                    true
                } else {
                    let tslot = child.terminated_code.get(&g);
                    if tslot.is_none() {
                        *tslot = Some(code);
                    }
                    false
                }
            };
            if already_exited {
                set_err(err::ERROR_ACCESS_DENIED);
                return FALSE;
            }
            let pid = child.os_pid.swap(0, Ordering::AcqRel);
            if pid > 0 {
                if libc::kill(pid, libc::SIGKILL) != 0 && last_errno() == libc::ESRCH {
                    set_err(err::ERROR_ACCESS_DENIED);
                    return FALSE;
                }
            }
            return TRUE;
        }
        #[cfg(target_os = "ios")]
        {
            let _ = (child, code);
            set_err(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
    }
    set_err(err::ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn GetExitCodeProcess(h: HANDLE, code: *mut u32) -> BOOL {
    if code.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Some(result) = crate::ntdll::passive582::process_info(h) {
        let Ok((_, exit)) = result else { return super::guest::fail(err::ERROR_ACCESS_DENIED) };
        return match super::guest::write(code, &exit.to_le_bytes()) {
            Ok(()) => TRUE,
            Err(e) => super::guest::fail(e),
        };
    }
    if is_self(h) {
        std::ptr::write_unaligned(code, crate::kernel32::threads::STILL_ACTIVE);
        return TRUE;
    }
    if let Some(child) = handles::get_as::<ChildProcessObj>(h) {
        let c = child
            .current_exit_code()
            .unwrap_or(crate::kernel32::threads::STILL_ACTIVE);
        std::ptr::write_unaligned(code, c);
        return TRUE;
    }
    set_err(err::ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn OpenProcessToken(proc_: HANDLE, access: u32, out: *mut HANDLE) -> BOOL {
    crate::advapi32::OpenProcessToken(proc_, access, out)
}

#[inline(always)]
fn return_address() -> usize {
    // Best effort: the caller of the import thunk is on the stack just above us;
    // the loader's trace mode logs precise call sites.
    0
}

pub unsafe extern "win64" fn GetStartupInfoW(si: *mut u8) {
    std::ptr::write_bytes(si, 0, 104);
    (si as *mut u32).write_unaligned(104);
    (si.add(80) as *mut HANDLE).write_unaligned(crate::kernel32::file::std_handle(0));
    (si.add(88) as *mut HANDLE).write_unaligned(crate::kernel32::file::std_handle(1));
    (si.add(96) as *mut HANDLE).write_unaligned(crate::kernel32::file::std_handle(2));
}
pub unsafe extern "win64" fn GetStartupInfoA(si: *mut u8) {
    GetStartupInfoW(si)
}

pub unsafe extern "win64" fn QueryFullProcessImageNameW(h: HANDLE, flags: u32, buf: LPWSTR, size: *mut u32) -> BOOL {
    super::psapi::query_process_image_w(h, flags, buf, size)
}

pub unsafe extern "win64" fn QueryFullProcessImageNameA(h: HANDLE, flags: u32, buf: LPSTR, size: *mut u32) -> BOOL {
    super::psapi::query_process_image_a(h, flags, buf, size)
}

pub unsafe extern "win64" fn K32GetProcessImageFileNameW(h: HANDLE, buf: LPWSTR, size: u32) -> u32 {
    super::psapi::process_image_name_w(h, buf, size)
}

// Wine 12.0-rc2 dlls/kernelbase/process.c ProcessIdToSessionId.
// Copyright 1996, 1998 Alexandre Julliard. LGPL-2.1-or-later.
pub unsafe extern "win64" fn ProcessIdToSessionId(pid: u32, out: *mut u32) -> BOOL {
    if out.is_null() || (pid != GetCurrentProcessId() && find_child_process(pid).is_none()) {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Guest children share the one session represented by the guest PEB.
    out.write_unaligned(teb::field(teb::peb(), teb::peb_off::SESSION_ID));
    TRUE
}
pub unsafe extern "win64" fn WTSGetActiveConsoleSessionId() -> u32 {
    1
}

static PROCESS_AFFINITY_MASK: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn affinity_update_mode() -> u32 {
    affinity_update::MODE.raw()
}

pub unsafe extern "win64" fn SetProcessAffinityUpdateMode(process: HANDLE, flags: u32) -> BOOL {
    affinity_update::MODE.set(process, flags)
}

pub fn system_affinity_mask() -> usize {
    let n = pr::num_cpus().min(64);
    if n == 64 { usize::MAX } else { (1usize << n) - 1 }
}

pub fn current_process_affinity_mask() -> usize {
    let v = PROCESS_AFFINITY_MASK.load(Ordering::Acquire);
    if v == 0 { system_affinity_mask() } else { v }
}

/// Extend guest scheduling resources without pushing a temporary policy to
/// host threads. The lock serializes this union with explicit affinity and
/// job updates. Existing narrower per-thread choices remain valid.
pub(crate) fn expand_process_affinity(requested: usize) -> bool {
    with_affinity_lock(|| {
        if requested == 0 || requested & !system_affinity_mask() != 0 {
            return false;
        }
        let old = current_process_affinity_mask();
        let next = old | requested;
        if let Some((allowed, subset)) = job_affinity_constraint() {
            if next & !allowed != 0 || (!subset && next != allowed) {
                return false;
            }
        }
        if next != old {
            PROCESS_AFFINITY_MASK.store(next, Ordering::Release);
        }
        true
    })
}

pub unsafe extern "win64" fn GetProcessAffinityMask(h: HANDLE, proc_mask: *mut usize, sys_mask: *mut usize) -> BOOL {
    if !is_self(h) {
        if handles::get_as::<ChildProcessObj>(h).is_some() {
            log::warn!("GetProcessAffinityMask: querying affinity mask of a child process is not supported");
            set_err(err::ERROR_NOT_SUPPORTED);
        } else {
            set_err(err::ERROR_INVALID_HANDLE);
        }
        return FALSE;
    }
    let sm = system_affinity_mask();
    let pm = current_process_affinity_mask() & sm;
    if !proc_mask.is_null() {
        std::ptr::write_unaligned(proc_mask, if pm == 0 { sm } else { pm });
    }
    if !sys_mask.is_null() {
        std::ptr::write_unaligned(sys_mask, sm);
    }
    TRUE
}

pub unsafe extern "win64" fn SetProcessAffinityMask(h: HANDLE, mask: usize) -> BOOL {
    match apply_process_affinity(h, mask) {
        Ok(_) => TRUE,
        Err(status) => super::guest::fail(status),
    }
}

// Return the previous mask while holding the same job lock used to
// validate and apply the change. KernelBase exposes it as GROUP_AFFINITY.
pub(crate) fn apply_process_affinity(h: HANDLE, mask: usize) -> Result<usize, u32> {
    if !is_self(h) {
        return Err(if handles::get_as::<ChildProcessObj>(h).is_some() {
            err::ERROR_ACCESS_DENIED
        } else {
            err::ERROR_INVALID_HANDLE
        });
    }
    let sm = system_affinity_mask();
    if mask == 0 || (mask & !sm) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let _aff_guard = crate::thread::defer_lock(job_affinity_lock());
    if let Some((job_mask, allow_subset)) = job_affinity_constraint() {
        if (mask & !job_mask) != 0 || (!allow_subset && mask != job_mask) {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    let previous = current_process_affinity_mask();
    PROCESS_AFFINITY_MASK.store(mask, Ordering::Release);
    clamp_live_thread_affinities(mask);
    Ok(previous)
}

static PRIORITY_CLASS: AtomicU32 = AtomicU32::new(0x20); // NORMAL_PRIORITY_CLASS

fn is_valid_priority_class(c: u32) -> bool {
    matches!(c, 0x20 | 0x40 | 0x80 | 0x100 | 0x4000 | 0x8000)
}

/// Windows NT base scheduling priority (`KPRIORITY`) corresponding to the current process priority class.
pub fn current_process_base_priority() -> i32 {
    base_priority_for_class(PRIORITY_CLASS.load(Ordering::Acquire))
}

fn base_priority_for_class(class: u32) -> i32 {
    match class {
        0x40 => 4,    // IDLE_PRIORITY_CLASS
        0x4000 => 6,  // BELOW_NORMAL_PRIORITY_CLASS
        0x20 => 8,    // NORMAL_PRIORITY_CLASS
        0x8000 => 10, // ABOVE_NORMAL_PRIORITY_CLASS
        0x80 => 13,   // HIGH_PRIORITY_CLASS
        0x100 => 24,  // REALTIME_PRIORITY_CLASS
        _ => 8,
    }
}

/// Convert a Win32 relative thread priority (`THREAD_PRIORITY_*`) into an absolute Windows NT
/// base scheduling priority (`KPRIORITY`) under the current process priority class.
pub fn thread_base_priority(rel_prio: i32) -> i32 {
    thread_priority_for_class(PRIORITY_CLASS.load(Ordering::Acquire), rel_prio)
}

fn thread_priority_for_class(class: u32, rel_prio: i32) -> i32 {
    if class == 0x100 {
        match rel_prio {
            -15 => 16,
            15 => 31,
            d => 24i32.saturating_add(d).clamp(16, 31),
        }
    } else {
        let base = base_priority_for_class(class);
        match rel_prio {
            -15 => 1,
            15 => 15,
            d => base.saturating_add(d).clamp(1, 15),
        }
    }
}

pub unsafe extern "win64" fn GetPriorityClass(h: HANDLE) -> u32 {
    if !is_self(h) {
        if handles::get_as::<ChildProcessObj>(h).is_some() {
            log::warn!("GetPriorityClass: querying priority class of a child process is not supported");
            set_err(err::ERROR_NOT_SUPPORTED);
        } else {
            set_err(err::ERROR_INVALID_HANDLE);
        }
        return 0;
    }
    PRIORITY_CLASS.load(Ordering::Acquire)
}
pub unsafe extern "win64" fn SetPriorityClass(h: HANDLE, c: u32) -> BOOL {
    if !is_self(h) {
        set_err(if handles::get_as::<ChildProcessObj>(h).is_some() {
            err::ERROR_ACCESS_DENIED
        } else {
            err::ERROR_INVALID_HANDLE
        });
        return FALSE;
    }
    const PROCESS_MODE_BACKGROUND_BEGIN: u32 = 0x0010_0000;
    const PROCESS_MODE_BACKGROUND_END: u32 = 0x0020_0000;
    if !is_valid_priority_class(c) && c != PROCESS_MODE_BACKGROUND_BEGIN && c != PROCESS_MODE_BACKGROUND_END {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let _aff_guard = crate::thread::defer_lock(job_affinity_lock());
    if let Some(job_prio) = job_priority_class_constraint() {
        if c != job_prio {
            set_err(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
    }
    if is_valid_priority_class(c) {
        PRIORITY_CLASS.store(c, Ordering::Release);
    }
    TRUE
}
pub(super) fn local_process_query(h: HANDLE) -> bool {
    if is_self(h) {
        true
    } else {
        let known = handles::get_as::<ChildProcessObj>(h).is_some();
        set_err(if known { err::ERROR_NOT_SUPPORTED } else { err::ERROR_INVALID_HANDLE });
        false
    }
}

// See Wine 12.0-rc2 dlls/kernel32/tests/thread.c. A process-wide
// change resets existing thread overrides as well as the creation default.
pub unsafe extern "win64" fn SetProcessPriorityBoost(h: HANDLE, disable: BOOL) -> BOOL {
    if !local_process_query(h) {
        return FALSE;
    }
    super::threads::reset_thread_priority_boosts(disable != 0);
    TRUE
}

pub unsafe extern "win64" fn GetProcessPriorityBoost(h: HANDLE, disabled: *mut BOOL) -> BOOL {
    if disabled.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !local_process_query(h) {
        return FALSE;
    }
    disabled.write_unaligned(super::threads::process_priority_boost_disabled() as BOOL);
    TRUE
}

pub unsafe extern "win64" fn SetProcessWorkingSetSize(h: HANDLE, min: usize, max: usize) -> BOOL {
    SetProcessWorkingSetSizeEx(h, min, max, 0)
}
pub unsafe extern "win64" fn SetProcessWorkingSetSizeEx(h: HANDLE, min: usize, max: usize, flags: u32) -> BOOL {
    super::psapi::set_limits(h, min, max, flags)
}
pub unsafe extern "win64" fn GetProcessWorkingSetSize(h: HANDLE, min: *mut usize, max: *mut usize) -> BOOL {
    super::psapi::get_limits(h, min, max, std::ptr::null_mut())
}
pub unsafe extern "win64" fn GetProcessWorkingSetSizeEx(
    h: HANDLE, min: *mut usize, max: *mut usize, flags: *mut u32,
) -> BOOL {
    if flags.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    super::psapi::get_limits(h, min, max, flags)
}
pub unsafe extern "win64" fn SetProcessDEPPolicy(_f: u32) -> BOOL {
    TRUE
}

// Wine 12.0-rc2 dlls/kernelbase/process.c, IsWow64Process[2].
// Copyright 1996, 1998 Alexandre Julliard. LGPL-2.1-or-later.
pub unsafe extern "win64" fn IsWow64Process(h: HANDLE, out: *mut BOOL) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if super::memory::inaccessible(out as usize, std::mem::size_of::<BOOL>(), true).is_some() {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    let mut peb32 = 0usize;
    let status = crate::ntdll::NtQueryInformationProcess(
        h,
        0x1a, // ProcessWow64Information
        std::ptr::addr_of_mut!(peb32).cast(),
        std::mem::size_of::<usize>() as u32,
        std::ptr::null_mut(),
    );
    if status != crate::ntdll::STATUS_SUCCESS {
        set_err(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    out.write_unaligned((peb32 != 0) as BOOL);
    TRUE
}

pub unsafe extern "win64" fn IsWow64Process2(h: HANDLE, proc_m: *mut u16, native: *mut u16) -> BOOL {
    if h.is_null() {
        // A null handle is meaningful to the underlying NT system query,
        // but the Win32 API requires an actual process.
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if proc_m.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let status = crate::ntdll::RtlWow64GetProcessMachines(h, proc_m, native);
    if status != crate::ntdll::STATUS_SUCCESS {
        set_err(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    TRUE
}

fn current_executable_info() -> Result<binary_type::ExecutableInfo, u32> {
    let loader = crate::try_loader().ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let base = loader.get_module_handle(None).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    let (size, _) = loader.module_image_info(base).ok_or(err::ERROR_MOD_NOT_FOUND)?;
    base.checked_add(size as usize).ok_or(err::ERROR_BAD_EXE_FORMAT)?;
    // Copy only the bounded header ranges from our own live executable.
    // A guest can remove read access to a header after load.
    let saved = teb::last_error();
    let result = binary_type::executable_info(size, |offset, bytes| unsafe {
        let mut read = 0;
        super::memory::ReadProcessMemory(
            handles::CURRENT_PROCESS,
            (base + offset) as *const c_void,
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            &mut read,
        ) != FALSE && read == bytes.len()
    });
    set_err(saved);
    result
}

// Wine 12.0-rc2 dlls/ntdll/threadpool.c. Copyright 2006 Robert
// Shearman and 2014-2016 Sebastian Lackner. LGPL-2.1-or-later.
pub(super) fn process_stack_sizes() -> Option<(usize, usize)> {
    let image = current_executable_info().ok()?;
    Some((image.stack_reserve, image.stack_commit))
}

// Wine 12.0-rc2 dlls/kernelbase/process.c, GetProcessVersion.
// Copyright 1996, 1998 Alexandre Julliard. LGPL-2.1-or-later.
pub unsafe extern "win64" fn GetProcessVersion(pid: u32) -> u32 {
    if pid != 0 && pid != GetCurrentProcessId() {
        set_err(if find_child_process(pid).is_some() {
            err::ERROR_NOT_SUPPORTED
        } else {
            err::ERROR_INVALID_PARAMETER
        });
        return 0;
    }
    match current_executable_info() {
        Ok(image) => image.subsystem_version,
        Err(error) => {
            set_err(error);
            0
        }
    }
}

pub unsafe extern "win64" fn GetProcessHandleCount(h: HANDLE, n: *mut u32) -> BOOL {
    if n.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !is_self(h) {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    std::ptr::write_unaligned(n, handles::live_count());
    TRUE
}
pub unsafe extern "win64" fn SetProcessInformation(_h: HANDLE, class: u32, _i: *const c_void, _n: u32) -> BOOL {
    log::debug!("SetProcessInformation(class={class}) ignored");
    TRUE
}

// Wine 12.0-rc2 dlls/kernelbase/process.c, GetProcessInformation and
// include/processthreadsapi.h. Copyright 1996, 1998 Alexandre Julliard,
// LGPL-2.1-or-later. Only write the exact supported selector layout.
pub unsafe extern "win64" fn GetProcessInformation(h: HANDLE, class: u32, info: *mut c_void, n: u32) -> BOOL {
    const PROCESS_MEMORY_PRIORITY: u32 = 0;
    const PROCESS_MACHINE_TYPE_INFO: u32 = 9;
    let size = match class {
        PROCESS_MEMORY_PRIORITY => 4,
        PROCESS_MACHINE_TYPE_INFO => 8,
        _ => {
            set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    if n != size {
        set_err(err::ERROR_BAD_LENGTH);
        return FALSE;
    }
    if info.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if super::memory::inaccessible(info as usize, size as usize, true).is_some() {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    if class == PROCESS_MEMORY_PRIORITY {
        if !local_process_query(h) {
            return FALSE;
        }
        // MEMORY_PRIORITY_NORMAL is the documented guest default.
        info.cast::<u32>().write_unaligned(5);
        return TRUE;
    }
    let mut machine = 0;
    let mut native = 0;
    if IsWow64Process2(h, &mut machine, &mut native) == FALSE {
        return FALSE;
    }
    if machine == 0 {
        machine = native;
    }
    let mut attributes = 0;
    if super::sysinfo::GetMachineTypeAttributes(machine, &mut attributes) != S_OK {
        set_err(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let words = info.cast::<u16>();
    words.write_unaligned(machine);
    words.add(1).write_unaligned(0); // Res0
    words.add(2).cast::<u32>().write_unaligned(attributes);
    TRUE
}

pub unsafe extern "win64" fn SetThreadInformation(_h: HANDLE, class: u32, _i: *const c_void, _n: u32) -> BOOL {
    log::debug!("SetThreadInformation(class={class}) ignored");
    TRUE
}
pub unsafe extern "win64" fn GetThreadInformation(_h: HANDLE, class: u32, info: *mut c_void, n: u32) -> BOOL {
    if info.is_null() || n == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_bytes(info as *mut u8, 0, n as usize);
    if class == 0 && n >= 4 {
        // ThreadMemoryPriority -> MEMORY_PRIORITY_NORMAL (5)
        *(info as *mut u32) = 5;
    }
    TRUE
}
pub unsafe extern "win64" fn SetProcessMitigationPolicy(_p: u32, _b: *const c_void, _n: usize) -> BOOL {
    TRUE
}
pub unsafe extern "win64" fn GetProcessMitigationPolicy(_h: HANDLE, _p: u32, b: *mut c_void, n: usize) -> BOOL {
    std::ptr::write_bytes(b as *mut u8, 0, n);
    TRUE
}
pub unsafe extern "win64" fn SetSearchPathMode(flags: u32) -> BOOL {
    super::file::set_search_path_mode(flags)
}

/// Return `(virtual_size, peak_virtual_size, resident_size, peak_resident_size)` in bytes
/// from Mach `MACH_TASK_BASIC_INFO` (using `phys_footprint` for resident memory on iOS).
pub(crate) fn task_vm_memory() -> (u64, u64, u64, u64) {
    static PEAK_VSIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
    }
    let (vsize, mach_rss, mach_peak_rss) = unsafe {
        let mut info: libc::mach_task_basic_info = std::mem::zeroed();
        let mut count = (std::mem::size_of::<libc::mach_task_basic_info>() / std::mem::size_of::<libc::natural_t>()) as u32;
        let r = libc::task_info(
            mach_task_self_,
            libc::MACH_TASK_BASIC_INFO,
            &mut info as *mut _ as libc::task_info_t,
            &mut count,
        );
        if r == 0 {
            (info.virtual_size, info.resident_size, info.resident_size_max)
        } else {
            (0, 0, 0)
        }
    };
    let peak_vsize = PEAK_VSIZE.fetch_max(vsize, Ordering::Relaxed).max(vsize);
    let (rss, peak_rss) = {
        // On iOS, Jetsam accounts against `task_vm_info.phys_footprint` (which includes Metal
        // GPU allocations and compressed pages), whereas `resident_size` under-reports by 1-2 GiB.
        #[cfg(target_os = "ios")]
        {
            let fp = crate::d3d12::mtl::process_phys_footprint();
            if fp != 0 {
                static PEAK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let peak = PEAK.fetch_max(fp, Ordering::Relaxed).max(fp);
                (fp, peak)
            } else {
                (mach_rss, mach_peak_rss)
            }
        }
        #[cfg(not(target_os = "ios"))]
        {
            (mach_rss, mach_peak_rss)
        }
    };
    (vsize, peak_vsize, rss, peak_rss)
}

pub(crate) fn task_memory() -> (u64, u64) {
    let (_, _, rss, peak) = task_vm_memory();
    (rss, peak)
}

// Wine 12.0-rc2 dlls/kernelbase/debug.c, GetProcessMemoryInfo.
// Copyright 1999 Alexandre Julliard, LGPL-2.1-or-later. Use the same
// ProcessVmCounters snapshot as ntdll, including its guest commit accounting.
pub unsafe extern "win64" fn K32GetProcessMemoryInfo(h: HANDLE, out: *mut u8, cb: u32) -> BOOL {
    const BASE_SIZE: u32 = 72;
    const EX_SIZE: u32 = 80;
    if cb < BASE_SIZE {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !local_process_query(h) {
        return FALSE;
    }
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    // Win64 VM_COUNTERS[_EX] has two SIZE_Ts before PageFaultCount
    // and four padding bytes afterwards. The remaining fields match
    // PROCESS_MEMORY_COUNTERS[_EX] starting at PeakWorkingSetSize.
    let size = if cb >= EX_SIZE { EX_SIZE } else { BASE_SIZE };
    if super::memory::inaccessible(out as usize, size as usize, true).is_some() {
        set_err(err::ERROR_NOACCESS);
        return FALSE;
    }
    let mut vm = [0u8; 96];
    let status = crate::ntdll::NtQueryInformationProcess(
        h, 3, vm.as_mut_ptr(), size + 16, std::ptr::null_mut(),
    );
    if status != 0 {
        set_err(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    if vm[32..40] == [0; 8] {
        // task_vm_memory reports zero resident bytes if the Mach query failed.
        set_err(err::ERROR_GEN_FAILURE);
        return FALSE;
    }
    out.cast::<u32>().write_unaligned(size);
    std::ptr::copy_nonoverlapping(vm.as_ptr().add(16), out.add(4), 4);
    std::ptr::copy_nonoverlapping(vm.as_ptr().add(24), out.add(8), (size - 8) as usize);
    TRUE
}

pub unsafe extern "win64" fn GetProcessIoCounters(_h: HANDLE, out: *mut u64) -> BOOL {
    std::ptr::write_bytes(out, 0, 6);
    TRUE
}

// ---------------------------------------------------------------------------
// ProcThreadAttributeList & CreateProcessW/A
// ---------------------------------------------------------------------------

const PROC_THREAD_ATTR_MAGIC: u32 = 0x5054_414C; // "PTAL"
const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_0002;
const PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY: usize = 0x0002_0007;

#[cfg(any(not(target_os = "ios"), test))]
const DEBUG_PROCESS: u32 = 0x0000_0001;
#[cfg(any(not(target_os = "ios"), test))]
const DEBUG_ONLY_THIS_PROCESS: u32 = 0x0000_0002;
#[cfg(any(not(target_os = "ios"), test))]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
#[cfg(any(not(target_os = "ios"), test))]
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
#[cfg(any(not(target_os = "ios"), test))]
const CREATE_SEPARATE_WOW_VDM: u32 = 0x0000_0800;
#[cfg(any(not(target_os = "ios"), test))]
const CREATE_SHARED_WOW_VDM: u32 = 0x0000_1000;
#[cfg(any(not(target_os = "ios"), test))]
const CREATE_PROTECTED_PROCESS: u32 = 0x0004_0000;
#[cfg(any(not(target_os = "ios"), test))]
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
#[cfg(any(not(target_os = "ios"), test))]
const CREATE_SECURE_PROCESS: u32 = 0x0040_0000;
#[cfg(any(not(target_os = "ios"), test))]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(any(not(target_os = "ios"), test))]
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
#[cfg(any(not(target_os = "ios"), test))]
const ERROR_BAD_EXE_FORMAT: u32 = 193;
#[cfg(any(not(target_os = "ios"), test))]
const ERROR_DIRECTORY: u32 = 267;

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcThreadAttrHeader {
    magic: u32,
    capacity: u32,
    count: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcThreadAttrEntry {
    attribute: usize,
    value_ptr: usize,
    value_size: usize,
}

fn attr_list_bytes(count: u32) -> Option<usize> {
    std::mem::size_of::<ProcThreadAttrHeader>()
        .checked_add((count as usize).checked_mul(std::mem::size_of::<ProcThreadAttrEntry>())?)
}

// Only empty process-attribute lists are interchangeable with the thread form.
// Never reinterpret process-only handle inheritance or mitigation attributes.
pub(super) unsafe fn validate_thread_attributes(list: *const c_void) -> Result<(), u32> {
    if list.is_null() {
        return Ok(());
    }
    let bytes = super::guest::read::<16>(list.cast())?;
    let header = std::ptr::read_unaligned(bytes.as_ptr().cast::<ProcThreadAttrHeader>());
    if header.magic != PROC_THREAD_ATTR_MAGIC || header.count > header.capacity {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if header.count != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

pub unsafe extern "win64" fn InitializeProcThreadAttributeList(
    attr_list: *mut c_void,
    attr_count: u32,
    flags: u32,
    size: *mut usize,
) -> BOOL {
    if flags != 0 || size.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(needed) = attr_list_bytes(attr_count) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let avail = std::ptr::read_unaligned(size);
    std::ptr::write_unaligned(size, needed);
    if attr_list.is_null() || avail < needed {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::write_bytes(attr_list as *mut u8, 0, needed);
    std::ptr::write_unaligned(
        attr_list as *mut ProcThreadAttrHeader,
        ProcThreadAttrHeader {
            magic: PROC_THREAD_ATTR_MAGIC,
            capacity: attr_count,
            count: 0,
            _pad: 0,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn UpdateProcThreadAttribute(
    attr_list: *mut c_void,
    flags: u32,
    attribute: usize,
    value: *mut c_void,
    cb_size: usize,
    previous_value: *mut c_void,
    return_size: *mut usize,
) -> BOOL {
    if flags != 0 || attr_list.is_null() || !previous_value.is_null() || !return_size.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut hdr = std::ptr::read_unaligned(attr_list as *const ProcThreadAttrHeader);
    if hdr.magic != PROC_THREAD_ATTR_MAGIC {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match attribute {
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST => {
            if value.is_null() || cb_size == 0 || (cb_size % std::mem::size_of::<HANDLE>()) != 0 {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
        PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY => {
            if value.is_null() || (cb_size != 8 && cb_size != 16) {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
        _ => {
            set_err(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
    }
    let entries_base = (attr_list as *mut u8).add(std::mem::size_of::<ProcThreadAttrHeader>())
        as *mut ProcThreadAttrEntry;
    for i in 0..hdr.count as usize {
        let mut ent = std::ptr::read_unaligned(entries_base.add(i));
        if ent.attribute == attribute {
            ent.value_ptr = value as usize;
            ent.value_size = cb_size;
            std::ptr::write_unaligned(entries_base.add(i), ent);
            return TRUE;
        }
    }
    if hdr.count >= hdr.capacity {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::write_unaligned(
        entries_base.add(hdr.count as usize),
        ProcThreadAttrEntry {
            attribute,
            value_ptr: value as usize,
            value_size: cb_size,
        },
    );
    hdr.count += 1;
    std::ptr::write_unaligned(attr_list as *mut ProcThreadAttrHeader, hdr);
    TRUE
}

pub unsafe extern "win64" fn DeleteProcThreadAttributeList(attr_list: *mut c_void) {
    if attr_list.is_null() {
        return;
    }
    let mut hdr = std::ptr::read_unaligned(attr_list as *const ProcThreadAttrHeader);
    if hdr.magic == PROC_THREAD_ATTR_MAGIC {
        hdr.magic = 0;
        hdr.count = 0;
        std::ptr::write_unaligned(attr_list as *mut ProcThreadAttrHeader, hdr);
    }
}

#[cfg(not(target_os = "ios"))]
unsafe fn extract_handle_list(attr_list: *const c_void) -> Result<Option<Vec<HANDLE>>, u32> {
    if attr_list.is_null() {
        return Ok(None);
    }
    let hdr = std::ptr::read_unaligned(attr_list as *const ProcThreadAttrHeader);
    if hdr.magic != PROC_THREAD_ATTR_MAGIC || hdr.count > hdr.capacity {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let entries_base = (attr_list as *const u8).add(std::mem::size_of::<ProcThreadAttrHeader>())
        as *const ProcThreadAttrEntry;
    let mut out = None;
    for i in 0..hdr.count as usize {
        let ent = std::ptr::read_unaligned(entries_base.add(i));
        match ent.attribute {
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST => {
                if ent.value_ptr == 0 || ent.value_size == 0 || (ent.value_size % std::mem::size_of::<HANDLE>()) != 0 {
                    return Err(err::ERROR_INVALID_PARAMETER);
                }
                let n = ent.value_size / std::mem::size_of::<HANDLE>();
                let ptr = ent.value_ptr as *const HANDLE;
                let mut hs = Vec::with_capacity(n);
                for j in 0..n {
                    hs.push(std::ptr::read_unaligned(ptr.add(j)));
                }
                out = Some(hs);
            }
            PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY => {}
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
    }
    Ok(out)
}

#[cfg(not(target_os = "ios"))]
fn win_parent_dir(win_path: &str) -> Option<String> {
    let norm = crate::path::normalize(win_path.trim());
    let trimmed = norm.trim_end_matches('\\');
    let sep = trimmed.rfind('\\')?;
    let dir = &trimmed[..sep];
    if dir.is_empty() {
        Some("\\".to_string())
    } else if dir.len() == 2 && dir.as_bytes()[1] == b':' {
        Some(format!("{dir}\\"))
    } else {
        Some(dir.to_string())
    }
}

#[cfg(not(target_os = "ios"))]
fn join_win_dir(dir: &str, name: &str) -> String {
    let cleaned = dir.trim().trim_matches('"').trim();
    if cleaned.is_empty() {
        return name.to_string();
    }
    let base = cleaned.trim_end_matches(['\\', '/']);
    if base.is_empty() {
        format!("\\{name}")
    } else {
        format!("{base}\\{name}")
    }
}

#[cfg(not(target_os = "ios"))]
fn resolve_guest_exe_with_dirs(
    raw_exe: &str,
    from_app_name: bool,
    parent_exe: Option<&str>,
    win_dirs: [&str; 3],
) -> Result<(String, std::path::PathBuf), u32> {
    let has_dir = raw_exe.contains('\\') || raw_exe.contains('/') || raw_exe.contains(':');
    if from_app_name || has_dir {
        let win = crate::path::absolute(raw_exe);
        if let Some(host) = crate::path::to_host(&win) {
            if host.is_file() {
                return Ok((crate::path::normalize(&win), host));
            }
        }
        return Err(err::ERROR_FILE_NOT_FOUND);
    }

    let file_name = if raw_exe.contains('.') {
        raw_exe.to_string()
    } else {
        format!("{raw_exe}.exe")
    };

    let mut dirs: Vec<String> = Vec::new();
    if let Some(app_dir) = parent_exe.and_then(win_parent_dir) {
        dirs.push(app_dir);
    }
    dirs.push(crate::path::cwd());
    for d in win_dirs {
        dirs.push(d.to_string());
    }
    if let Some(path_env) = pr::get_env("Path") {
        for raw_dir in path_env.split(';') {
            let dir = raw_dir.trim().trim_matches('"').trim();
            if !dir.is_empty() {
                dirs.push(dir.to_string());
            }
        }
    }

    for dir in dirs {
        let win = crate::path::absolute(&join_win_dir(&dir, &file_name));
        if let Some(host) = crate::path::to_host(&win) {
            if host.is_file() {
                return Ok((crate::path::normalize(&win), host));
            }
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

#[cfg(not(target_os = "ios"))]
fn resolve_guest_exe(
    raw_exe: &str,
    from_app_name: bool,
    parent_exe: Option<&str>,
) -> Result<(String, std::path::PathBuf), u32> {
    resolve_guest_exe_with_dirs(
        raw_exe,
        from_app_name,
        parent_exe,
        [
            crate::kernel32::sysinfo::SYSTEM_DIR,
            crate::kernel32::sysinfo::SYSTEM16_DIR,
            crate::kernel32::sysinfo::WINDOWS_DIR,
        ],
    )
}

// With no lpApplicationName, CreateProcess tries successively longer
// whitespace-delimited prefixes of an unquoted command. Quote a matched
// multi-word image for the child CRT, preserving the argument tail verbatim.
#[cfg(not(target_os = "ios"))]
fn resolve_process_command(
    app: Option<&str>,
    cmd: Option<&str>,
    parent_exe: Option<&str>,
) -> Result<(String, std::path::PathBuf, String), u32> {
    if let Some(app) = app {
        let (win, host) = resolve_guest_exe(app, true, parent_exe)?;
        let line = cmd.map(str::to_owned).unwrap_or_else(|| format!("\"{win}\""));
        return Ok((win, host, line));
    }
    let original = cmd.ok_or(err::ERROR_INVALID_PARAMETER)?;
    let line = original.trim_start_matches([' ', '\t']);
    let first = pr::split_cmdline(line)
        .into_iter()
        .next()
        .filter(|s| !s.is_empty())
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    match resolve_guest_exe(&first, false, parent_exe) {
        Ok((win, host)) => return Ok((win, host, original.to_owned())),
        Err(err::ERROR_FILE_NOT_FOUND) if !line.starts_with('"') => {}
        Err(e) => return Err(e),
    }
    let ends = line.match_indices([' ', '\t']).map(|(i, _)| i).chain([line.len()]);
    for end in ends.skip(1) {
        let candidate = &line[..end];
        if candidate.contains('"') || candidate.encode_utf16().count() >= 260 {
            break;
        }
        if candidate.ends_with([' ', '\t']) {
            continue;
        }
        if let Ok((win, host)) = resolve_guest_exe(candidate, false, parent_exe) {
            return Ok((win, host, format!("\"{candidate}\"{}", &line[end..])));
        }
    }
    Err(err::ERROR_FILE_NOT_FOUND)
}

#[cfg(not(target_os = "ios"))]
fn is_pe_file(host: &std::path::Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(host) else {
        return false;
    };
    let mut hdr = [0u8; 64];
    if f.read_exact(&mut hdr).is_err() || &hdr[0..2] != b"MZ" {
        return false;
    }
    let off = u32::from_le_bytes([hdr[0x3C], hdr[0x3D], hdr[0x3E], hdr[0x3F]]) as u64;
    use std::io::Seek;
    if f.seek(std::io::SeekFrom::Start(off)).is_err() {
        return false;
    }
    let mut sig = [0u8; 4];
    f.read_exact(&mut sig).is_ok() && &sig == b"PE\0\0"
}

#[cfg(not(target_os = "ios"))]
unsafe fn parse_env_block(env: *const c_void, unicode: bool) -> Vec<(String, String)> {
    environment_rows(env, unicode, false).unwrap_or_default()
}

#[cfg(not(target_os = "ios"))]
fn is_inheritable_handle(h: HANDLE) -> bool {
    let Some(flags) = handles::get_flags(h) else {
        return false;
    };
    if (flags & handles::HANDLE_FLAG_INHERIT) != 0 {
        return true;
    }
    // Standard handles default to inheritable unless a different handle is passed.
    (0..3).any(|i| crate::kernel32::file::std_handle(i) == h)
}

#[cfg(not(target_os = "ios"))]
fn build_child_runner_command(
    runner: &std::path::Path,
    exe_host: &std::path::Path,
    exe_win: &str,
    effective_cmdline: &str,
    child_cwd_win: &str,
    child_env_vars: &[(String, String)],
    headless: bool,
) -> std::process::Command {
    let mut command = std::process::Command::new(runner);
    // Start from an empty host environment and populate ONLY immutable minimal platform
    // necessities captured at startup, followed by explicit runtime-owned protocol values.
    // Guest variables travel strictly inside `PORT_CHILD_ENV` and can never inject host
    // loader/AOT/dyld variables into the native child runner.
    command.env_clear();
    for (k, v) in pr::trusted_child_host_env() {
        command.env(k, v);
    }
    let bundled_game = crate::path::detect_app_bundle_contents(runner)
        .map(|contents| contents.join("Resources/Game"))
        .filter(|game| exe_host.starts_with(game));
    if let Some(game) = bundled_game {
        command.arg("--game-dir").arg(game);
    } else {
        command.env("PORT_AOT", "0");
        command.env("AW2_DLL_AOT", "0");
    }
    command.arg("--pe").arg(exe_host);
    for (win_prefix, host_dir) in crate::path::list_mounts() {
        command.arg("--mount").arg(format!("{win_prefix}={}", host_dir.display()));
    }
    command.env("PORT_CHILD_PROCESS", "1");
    command.env("PORT_CHILD_STDIO", "1");
    command.env("PORT_CHILD_EXE_WIN", exe_win);
    command.env("PORT_CHILD_CMDLINE", effective_cmdline);
    command.env("PORT_CHILD_CWD", child_cwd_win);
    command.env("PORT_CHILD_ENV", pr::encode_env_list(child_env_vars));
    let protected_native = crate::path::encode_protected_native();
    if !protected_native.is_empty() {
        command.env("PORT_CHILD_PROTECTED_NATIVE", protected_native);
    }
    command.env("PORT_NO_BASE_RETRY", "1");
    if headless {
        command.env("PORT_HEADLESS", "1");
        command.env("AW2_HEADLESS", "1");
    }
    command
}

#[cfg(not(target_os = "ios"))]
const POSIX_SPAWN_START_SUSPENDED: libc::c_short = 0x0080;
#[cfg(not(target_os = "ios"))]
const POSIX_SPAWN_CLOEXEC_DEFAULT: libc::c_short = 0x4000;

#[cfg(not(target_os = "ios"))]
extern "C" {
    fn posix_spawn_file_actions_addinherit_np(
        file_actions: *mut libc::posix_spawn_file_actions_t,
        filedes: libc::c_int,
    ) -> libc::c_int;
}

#[cfg(not(target_os = "ios"))]
struct OwnedFd(i32);
#[cfg(not(target_os = "ios"))]
impl Drop for OwnedFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                let _ = libc::close(self.0);
            }
            self.0 = -1;
        }
    }
}

#[cfg(not(target_os = "ios"))]
enum ChildStdioTarget {
    Inherit,
    DevNull,
    DupFd(OwnedFd),
}

#[cfg(not(target_os = "ios"))]
struct ChildStdioPlan {
    stdin: ChildStdioTarget,
    stdout: ChildStdioTarget,
    stderr: ChildStdioTarget,
}

#[cfg(not(target_os = "ios"))]
fn dup_handle_to_child_stdio(h: HANDLE, allowed_list: Option<&[HANDLE]>) -> Result<ChildStdioTarget, u32> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return Ok(ChildStdioTarget::DevNull);
    }
    if let Some(list) = allowed_list {
        if !list.contains(&h) {
            return Ok(ChildStdioTarget::DevNull);
        }
    } else if !is_inheritable_handle(h) {
        return Ok(ChildStdioTarget::DevNull);
    }
    let Some((raw_fd, _kind)) = crate::kernel32::file::file_fd_and_kind(h) else {
        return Err(err::ERROR_INVALID_HANDLE);
    };
    let dup_fd = unsafe { libc::fcntl(raw_fd, libc::F_DUPFD_CLOEXEC, 3) };
    if dup_fd < 0 {
        return Err(errno_to_win32(last_errno()));
    }
    Ok(ChildStdioTarget::DupFd(OwnedFd(dup_fd)))
}

#[cfg(not(target_os = "ios"))]
fn spawn_and_verify_suspended_child(
    exe_path: &std::path::Path,
    expected_identity: &pr::RunnerCodeIdentity,
    args: &[std::ffi::OsString],
    envs: &[(std::ffi::OsString, std::ffi::OsString)],
    stdio: &ChildStdioPlan,
    inherit_fd: Option<i32>,
    resume_immediately: bool,
) -> Result<libc::pid_t, u32> {
    use std::ffi::CString;

    let c_exe = CString::new(exe_path.as_os_str().as_encoded_bytes())
        .map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let mut c_args: Vec<CString> = Vec::with_capacity(args.len() + 1);
    c_args.push(c_exe.clone());
    for a in args {
        c_args.push(
            CString::new(a.as_encoded_bytes()).map_err(|_| err::ERROR_INVALID_PARAMETER)?,
        );
    }
    let mut argv_ptrs: Vec<*mut libc::c_char> =
        c_args.iter().map(|s| s.as_ptr() as *mut libc::c_char).collect();
    argv_ptrs.push(std::ptr::null_mut());

    let mut c_envs: Vec<CString> = Vec::with_capacity(envs.len());
    for (k, v) in envs {
        let mut kv = Vec::with_capacity(k.len() + 1 + v.len());
        kv.extend_from_slice(k.as_encoded_bytes());
        kv.push(b'=');
        kv.extend_from_slice(v.as_encoded_bytes());
        c_envs.push(CString::new(kv).map_err(|_| err::ERROR_INVALID_PARAMETER)?);
    }
    let mut envp_ptrs: Vec<*mut libc::c_char> =
        c_envs.iter().map(|s| s.as_ptr() as *mut libc::c_char).collect();
    envp_ptrs.push(std::ptr::null_mut());

    unsafe {
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        let rc = libc::posix_spawnattr_init(&mut attr);
        if rc != 0 {
            return Err(errno_to_win32(rc));
        }
        let mut actions: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        let rc = libc::posix_spawn_file_actions_init(&mut actions);
        if rc != 0 {
            libc::posix_spawnattr_destroy(&mut attr);
            return Err(errno_to_win32(rc));
        }

        let wire_res = (|| -> Result<(), u32> {
            // Start suspended in the kernel BEFORE dyld/initializers execute, and close every
            // parent fd by default except explicitly wired stdio + exit-code channel fds.
            let rc = libc::posix_spawnattr_setflags(
                &mut attr,
                POSIX_SPAWN_START_SUSPENDED | POSIX_SPAWN_CLOEXEC_DEFAULT,
            );
            if rc != 0 {
                return Err(errno_to_win32(rc));
            }
            for (target_fd, target) in [
                (0, &stdio.stdin),
                (1, &stdio.stdout),
                (2, &stdio.stderr),
            ] {
                let open_mode = if target_fd == 0 { libc::O_RDONLY } else { libc::O_WRONLY };
                let rc = match target {
                    ChildStdioTarget::Inherit => {
                        if libc::fcntl(target_fd, libc::F_GETFD) >= 0 {
                            posix_spawn_file_actions_addinherit_np(&mut actions, target_fd)
                        } else {
                            libc::posix_spawn_file_actions_addopen(
                                &mut actions,
                                target_fd,
                                c"/dev/null".as_ptr(),
                                open_mode,
                                0,
                            )
                        }
                    }
                    ChildStdioTarget::DevNull => libc::posix_spawn_file_actions_addopen(
                        &mut actions,
                        target_fd,
                        c"/dev/null".as_ptr(),
                        open_mode,
                        0,
                    ),
                    ChildStdioTarget::DupFd(fd) => {
                        libc::posix_spawn_file_actions_adddup2(&mut actions, fd.0, target_fd)
                    }
                };
                if rc != 0 {
                    return Err(errno_to_win32(rc));
                }
            }
            if let Some(fd) = inherit_fd {
                let rc = posix_spawn_file_actions_addinherit_np(&mut actions, fd);
                if rc != 0 {
                    return Err(errno_to_win32(rc));
                }
            }
            Ok(())
        })();

        if let Err(e) = wire_res {
            libc::posix_spawn_file_actions_destroy(&mut actions);
            libc::posix_spawnattr_destroy(&mut attr);
            return Err(e);
        }

        let mut pid: libc::pid_t = 0;
        let rc = libc::posix_spawn(
            &mut pid,
            c_exe.as_ptr(),
            &actions,
            &attr,
            argv_ptrs.as_ptr(),
            envp_ptrs.as_ptr(),
        );
        libc::posix_spawn_file_actions_destroy(&mut actions);
        libc::posix_spawnattr_destroy(&mut attr);
        if rc != 0 {
            return Err(errno_to_win32(rc));
        }

        // Validate the kernel-backed signing status and CDHash of the exact mapped image
        // while the child is still suspended before dyld/userspace entry.
        if let Err(reason) = pr::verify_suspended_child_identity(pid, expected_identity) {
            log::error!(
                "CreateProcessW: rejecting spawned child pid={pid} before execution: {reason}"
            );
            pr::kill_and_reap_pid(pid);
            return Err(err::ERROR_ACCESS_DENIED);
        }

        if resume_immediately && libc::kill(pid, libc::SIGCONT) != 0 {
            let e = last_errno();
            pr::kill_and_reap_pid(pid);
            return Err(errno_to_win32(e));
        }

        Ok(pid)
    }
}

pub unsafe extern "win64" fn CreateProcessW(
    app: LPCWSTR,
    cmd: LPWSTR,
    _pa: *mut c_void,
    _ta: *mut c_void,
    inherit: BOOL,
    flags: u32,
    env: *mut c_void,
    cwd: LPCWSTR,
    si: *mut c_void,
    pi: *mut c_void,
) -> BOOL {
    #[cfg(target_os = "ios")]
    {
        // Native-unsupported on iOS: Apple's iOS App Sandbox and kernel policy prohibit
        // spawning child processes (`posix_spawn` / `execve` are blocked by entitlement).
        // Returning FALSE with ERROR_NOT_SUPPORTED matches Windows platforms without
        // child-process creation capability.
        let _ = (inherit, flags, env, cwd, si, pi);
        log::debug!(
            "CreateProcessW unavailable on iOS sandbox: app={:?} cmd={:?}",
            from_wide_opt(app),
            from_wide_opt(cmd)
        );
        set_err(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }

    #[cfg(not(target_os = "ios"))]
    {
        if si.is_null() || pi.is_null() {
            set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let app_s = from_wide_opt(app).filter(|s| !s.is_empty());
        let cmd_s = from_wide_opt(cmd).filter(|s| !s.is_empty());
        if app_s.is_none() && cmd_s.is_none() {
            set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }

        let unsupported_flags = DEBUG_PROCESS
            | DEBUG_ONLY_THIS_PROCESS
            | CREATE_SUSPENDED
            | CREATE_SEPARATE_WOW_VDM
            | CREATE_SHARED_WOW_VDM
            | CREATE_PROTECTED_PROCESS
            | CREATE_SECURE_PROCESS;
        if (flags & unsupported_flags) != 0 {
            log::warn!("CreateProcessW: unsupported creation flags {flags:#x}");
            set_err(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }

        let si_bytes = si as *const u8;
        let cb = (si_bytes as *const u32).read_unaligned();
        let extended = (flags & EXTENDED_STARTUPINFO_PRESENT) != 0;
        let min_cb = if extended { 112 } else { 104 };
        if cb < min_cb {
            set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let si_flags = (si_bytes.add(60) as *const u32).read_unaligned();
        let h_stdin = (si_bytes.add(80) as *const HANDLE).read_unaligned();
        let h_stdout = (si_bytes.add(88) as *const HANDLE).read_unaligned();
        let h_stderr = (si_bytes.add(96) as *const HANDLE).read_unaligned();

        let handle_list = if extended {
            let attr_ptr = (si_bytes.add(104) as *const *const c_void).read_unaligned();
            match extract_handle_list(attr_ptr) {
                Ok(list) => list,
                Err(e) => {
                    set_err(e);
                    return FALSE;
                }
            }
        } else {
            None
        };

        if let Some(ref list) = handle_list {
            if inherit == FALSE {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let use_std = (si_flags & STARTF_USESTDHANDLES) != 0;
            for &h in list {
                if h.is_null() || h == INVALID_HANDLE_VALUE || handles::get(h).is_none() {
                    set_err(err::ERROR_INVALID_HANDLE);
                    return FALSE;
                }
                if !is_inheritable_handle(h) {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                let is_redirected_std = use_std
                    && (h == h_stdin || h == h_stdout || h == h_stderr)
                    && crate::kernel32::file::file_fd_and_kind(h).is_some();
                if !is_redirected_std {
                    log::warn!(
                        "CreateProcessW: PROC_THREAD_ATTRIBUTE_HANDLE_LIST entry {h:p} cannot be transferred (only redirected stdio handles are supported)"
                    );
                    set_err(err::ERROR_NOT_SUPPORTED);
                    return FALSE;
                }
            }
        }

        let (exe_win, exe_host, effective_cmdline) = match resolve_process_command(
            app_s.as_deref(),
            cmd_s.as_deref(),
            pr::try_config().map(|c| c.exe_path.as_str()),
        ) {
            Ok(pair) => pair,
            Err(e) => {
                set_err(e);
                return FALSE;
            }
        };
        if !is_pe_file(&exe_host) {
            set_err(ERROR_BAD_EXE_FORMAT);
            return FALSE;
        }

        let child_cwd_win = if let Some(c) = from_wide_opt(cwd).filter(|s| !s.is_empty()) {
            let abs = crate::path::absolute(&c);
            let Some(host_cwd) = crate::path::to_host(&abs) else {
                set_err(ERROR_DIRECTORY);
                return FALSE;
            };
            if !host_cwd.is_dir() {
                set_err(ERROR_DIRECTORY);
                return FALSE;
            }
            abs
        } else {
            crate::path::cwd()
        };

        let Some(trusted_runner) = pr::trusted_runner() else {
            log::warn!("CreateProcessW: failing closed — no verified trusted host runner pinned");
            set_err(err::ERROR_ACCESS_DENIED);
            return FALSE;
        };

        let child_env_vars = if env.is_null() {
            pr::env_vars()
        } else {
            parse_env_block(env, (flags & CREATE_UNICODE_ENVIRONMENT) != 0)
        };

        let headless = (flags & CREATE_NO_WINDOW) != 0
            || (si_flags & STARTF_USESTDHANDLES) != 0
            || pr::trusted_host_headless();
        let command = build_child_runner_command(
            &trusted_runner.exe_path,
            &exe_host,
            &exe_win,
            &effective_cmdline,
            &child_cwd_win,
            &child_env_vars,
            headless,
        );

        let stdio_plan = if (si_flags & STARTF_USESTDHANDLES) != 0 && inherit != FALSE {
            let allowed = handle_list.as_deref();
            let stdin = match dup_handle_to_child_stdio(h_stdin, allowed) {
                Ok(s) => s,
                Err(e) => {
                    set_err(e);
                    return FALSE;
                }
            };
            let stdout = match dup_handle_to_child_stdio(h_stdout, allowed) {
                Ok(s) => s,
                Err(e) => {
                    set_err(e);
                    return FALSE;
                }
            };
            let stderr = match dup_handle_to_child_stdio(h_stderr, allowed) {
                Ok(s) => s,
                Err(e) => {
                    set_err(e);
                    return FALSE;
                }
            };
            ChildStdioPlan { stdin, stdout, stderr }
        } else {
            ChildStdioPlan {
                stdin: ChildStdioTarget::Inherit,
                stdout: ChildStdioTarget::Inherit,
                stderr: ChildStdioTarget::Inherit,
            }
        };

        // Dedicated parent-child pipe to report the full 32-bit guest Windows exit code.
        // Both ends start FD_CLOEXEC and the write end is kept >= 3 so it never collides
        // with child stdio (0/1/2); `POSIX_SPAWN_CLOEXEC_DEFAULT` + `addinherit_np` passes
        // only this write end to the child.
        let mut exit_pipe = [-1i32; 2];
        if libc::pipe(exit_pipe.as_mut_ptr()) != 0 {
            set_err(errno_to_win32(last_errno()));
            return FALSE;
        }
        for &fd in &exit_pipe {
            let fl = libc::fcntl(fd, libc::F_GETFD);
            if fl >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFD, fl | libc::FD_CLOEXEC);
            }
        }
        let exit_read_fd = OwnedFd(exit_pipe[0]);
        let mut exit_write_fd = OwnedFd(exit_pipe[1]);
        if exit_write_fd.0 < 3 {
            let moved = libc::fcntl(exit_write_fd.0, libc::F_DUPFD_CLOEXEC, 3);
            if moved < 0 {
                set_err(errno_to_win32(last_errno()));
                return FALSE;
            }
            exit_write_fd = OwnedFd(moved);
        }
        let child_exit_wfd = exit_write_fd.0;

        let args: Vec<std::ffi::OsString> =
            command.get_args().map(|a| a.to_os_string()).collect();
        let mut envs: Vec<(std::ffi::OsString, std::ffi::OsString)> = command
            .get_envs()
            .filter_map(|(k, v)| v.map(|val| (k.to_os_string(), val.to_os_string())))
            .collect();
        envs.push((
            std::ffi::OsString::from("PORT_EXIT_CODE_FD"),
            std::ffi::OsString::from(child_exit_wfd.to_string()),
        ));

        // Enforce parent job breakaway / quota / inheritance rules BEFORE spawning the child.
        if let Err(e) = check_parent_jobs_for_child_spawn(flags) {
            set_err(e);
            return FALSE;
        }

        // Keep the child suspended until post-spawn parent-job revalidation completes so a
        // rejected spawn can never execute guest instructions or cause side effects.
        let raw_pid = match spawn_and_verify_suspended_child(
            &trusted_runner.exe_path,
            &trusted_runner.identity,
            &args,
            &envs,
            &stdio_plan,
            Some(child_exit_wfd),
            false,
        ) {
            Ok(p) => p,
            Err(e) => {
                set_err(e);
                return FALSE;
            }
        };
        // Close parent's write end and temporary duped stdio fds immediately so EOF arrives
        // as soon as the child exits.
        drop(exit_write_fd);
        drop(stdio_plan);

        // Re-check parent job rules while the child is still suspended at dyld entry in case
        // another thread assigned the current process to a non-breakaway job concurrently.
        if let Err(e) = check_parent_jobs_for_child_spawn(flags) {
            pr::kill_and_reap_pid(raw_pid);
            drop(exit_read_fd);
            set_err(e);
            return FALSE;
        }

        let pid = raw_pid as u32;
        let proc_obj = Arc::new(ChildProcessObj {
            pid,
            exe_win,
            exit_code: handles::Guarded::new(None),
            terminated_code: handles::Guarded::new(None),
            os_pid: std::sync::atomic::AtomicI32::new(raw_pid),
        });
        crate::thread::defer_lock(child_processes())
            .insert(pid, Arc::downgrade(&proc_obj));
        if libc::kill(raw_pid, libc::SIGCONT) != 0 {
            let e = last_errno();
            crate::thread::defer_lock(child_processes()).remove(&pid);
            pr::kill_and_reap_pid(raw_pid);
            drop(exit_read_fd);
            set_err(errno_to_win32(e));
            return FALSE;
        }
        let thread_obj = Arc::new(ChildThreadObj {
            tid: pid,
            process: Arc::clone(&proc_obj),
        });

        let proc_for_reaper = Arc::clone(&proc_obj);
        let _ = std::thread::Builder::new()
            .name(format!("win32-child-reap-{pid}"))
            .spawn(move || {
                let mut status: libc::c_int = 0;
                let waited = loop {
                    let r = libc::waitpid(raw_pid, &mut status, 0);
                    if r < 0 && last_errno() == libc::EINTR {
                        continue;
                    }
                    break r;
                };
                let fallback_code = if waited == raw_pid {
                    if libc::WIFEXITED(status) {
                        libc::WEXITSTATUS(status) as u32
                    } else if libc::WIFSIGNALED(status) {
                        0xC000_0000u32 | (libc::WTERMSIG(status) as u32)
                    } else {
                        0
                    }
                } else {
                    1
                };
                // Read the full 32-bit Windows exit code written by `exit_process` (if any).
                let mut code_buf = [0u8; 4];
                let mut got = 0usize;
                while got < 4 {
                    let r = libc::read(
                        exit_read_fd.0,
                        code_buf.as_mut_ptr().add(got) as *mut c_void,
                        4 - got,
                    );
                    if r < 0 {
                        if last_errno() == libc::EINTR {
                            continue;
                        }
                        break;
                    }
                    if r == 0 {
                        break;
                    }
                    got += r as usize;
                }
                drop(exit_read_fd);
                let guest_code = (got == 4).then(|| u32::from_le_bytes(code_buf));
                proc_for_reaper.finish_reaped(guest_code, fallback_code);
            });

        let h_proc = handles::insert(proc_obj);
        let h_thread = handles::insert(thread_obj);
        let pi_bytes = pi as *mut u8;
        std::ptr::write_unaligned(pi_bytes as *mut HANDLE, h_proc);
        std::ptr::write_unaligned(pi_bytes.add(8) as *mut HANDLE, h_thread);
        std::ptr::write_unaligned(pi_bytes.add(16) as *mut u32, pid);
        std::ptr::write_unaligned(pi_bytes.add(20) as *mut u32, pid);
        TRUE
    }
}

pub unsafe extern "win64" fn CreateProcessA(
    app: LPCSTR,
    cmd: LPSTR,
    pa: *mut c_void,
    ta: *mut c_void,
    inherit: BOOL,
    flags: u32,
    env: *mut c_void,
    cwd: LPCSTR,
    si: *mut c_void,
    pi: *mut c_void,
) -> BOOL {
    let w_app = from_ansi_opt(app).map(|s| to_wide_z(&s));
    let mut w_cmd = from_ansi_opt(cmd).map(|s| to_wide_z(&s));
    let w_cwd = from_ansi_opt(cwd).map(|s| to_wide_z(&s));
    CreateProcessW(
        w_app.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        w_cmd.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pa,
        ta,
        inherit,
        flags,
        env,
        w_cwd.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        si,
        pi,
    )
}

// ---------------------------------------------------------------------------
// Job objects (limits tracking, process membership, query, kill-on-close)
// ---------------------------------------------------------------------------

const JOB_OBJECT_LIMIT_WORKINGSET: u32 = 0x0000_0001;
const JOB_OBJECT_LIMIT_PROCESS_TIME: u32 = 0x0000_0002;
const JOB_OBJECT_LIMIT_JOB_TIME: u32 = 0x0000_0004;
const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
const JOB_OBJECT_LIMIT_AFFINITY: u32 = 0x0000_0010;
const JOB_OBJECT_LIMIT_PRIORITY_CLASS: u32 = 0x0000_0020;
const JOB_OBJECT_LIMIT_SCHEDULING_CLASS: u32 = 0x0000_0080;
const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0100;
const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;
#[cfg(not(target_os = "ios"))]
const JOB_OBJECT_LIMIT_BREAKAWAY_OK: u32 = 0x0000_0800;
#[cfg(any(not(target_os = "ios"), test))]
const JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK: u32 = 0x0000_1000;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const JOB_OBJECT_LIMIT_SUBSET_AFFINITY: u32 = 0x0000_4000;
#[cfg(not(target_os = "ios"))]
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
const UNENFORCED_JOB_LIMIT_FLAGS: u32 = JOB_OBJECT_LIMIT_WORKINGSET
    | JOB_OBJECT_LIMIT_PROCESS_TIME
    | JOB_OBJECT_LIMIT_JOB_TIME
    | JOB_OBJECT_LIMIT_SCHEDULING_CLASS
    | JOB_OBJECT_LIMIT_PROCESS_MEMORY
    | JOB_OBJECT_LIMIT_JOB_MEMORY;

/// Check live parent jobs when spawning a child process under Windows job-inheritance rules.
///
/// Permits spawns that cleanly break away from every parent job (`JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`,
/// or `CREATE_BREAKAWAY_FROM_JOB` with `JOB_OBJECT_LIMIT_BREAKAWAY_OK`). Rejects unauthorized
/// breakaway with `ERROR_ACCESS_DENIED`, saturated `JOB_OBJECT_LIMIT_ACTIVE_PROCESS` quotas with
/// `ERROR_NOT_ENOUGH_QUOTA`, and non-breakaway cross-process job inheritance with
/// `ERROR_NOT_SUPPORTED` (child runner processes do not share parent `JobState`, so descendants
/// would otherwise escape `IsProcessInJob`, active-process quotas, and job termination).
#[cfg(not(target_os = "ios"))]
fn check_parent_jobs_for_child_spawn(creation_flags: u32) -> Result<(), u32> {
    let my_pid = std::process::id();
    let parent_jobs: Vec<Arc<JobObj>> = {
        let all = crate::thread::defer_lock(all_jobs());
        all.iter().filter_map(|w| w.upgrade()).collect()
    };
    let wants_breakaway = (creation_flags & CREATE_BREAKAWAY_FROM_JOB) != 0;
    for jo in parent_jobs {
        let st = crate::thread::defer_lock(&jo.state);
        if !st.contains_pid(my_pid) {
            continue;
        }
        let flags = st.limit_flags();
        if (flags & JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK) != 0 {
            continue;
        }
        if wants_breakaway {
            if (flags & JOB_OBJECT_LIMIT_BREAKAWAY_OK) != 0 {
                continue;
            }
            return Err(err::ERROR_ACCESS_DENIED);
        }
        if (flags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS) != 0 && st.active_count() >= st.active_process_limit() {
            return Err(err::ERROR_NOT_ENOUGH_QUOTA);
        }
        log::warn!(
            "CreateProcess: cross-process job inheritance into child/grandchild runtimes is not supported (configure JOB_OBJECT_LIMIT_BREAKAWAY_OK or JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK)"
        );
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

/// Serializes cross-job affinity/priority validation and updates with process and thread
/// affinity/priority setters so concurrent updates cannot violate active job limits.
/// Lock order: `job_affinity_lock() -> {all_jobs(), thread list} -> JobObj::state`.
fn job_affinity_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

pub(crate) fn with_affinity_lock<R>(f: impl FnOnce() -> R) -> R {
    let _guard = crate::thread::defer_lock(job_affinity_lock());
    f()
}

/// Intersect two optional job affinity constraints `(mask, allow_subset)`.
/// Returns `Err(())` when no non-empty process affinity mask can simultaneously satisfy both
/// constraints (either disjoint masks or a stricter mask conflicting with `!allow_subset`).
fn combine_affinity_constraints(
    a: Option<(usize, bool)>,
    b: Option<(usize, bool)>,
) -> Result<Option<(usize, bool)>, ()> {
    match (a, b) {
        (None, x) | (x, None) => Ok(x),
        (Some((m1, s1)), Some((m2, s2))) => {
            let inter = m1 & m2;
            if inter == 0 || (!s1 && inter != m1) || (!s2 && inter != m2) {
                Err(())
            } else {
                Ok(Some((inter, s1 && s2)))
            }
        }
    }
}

/// Combined affinity constraint of all live jobs containing the current process other than `exclude`.
/// Returns `Err(())` if existing memberships already conflict (fail closed).
fn other_self_jobs_affinity_constraint(exclude: &Arc<JobObj>) -> Result<Option<(usize, bool)>, ()> {
    let my_pid = std::process::id();
    let jobs: Vec<Arc<JobObj>> = {
        let all = crate::thread::defer_lock(all_jobs());
        all.iter().filter_map(|w| w.upgrade()).collect()
    };
    let mut combined: Option<(usize, bool)> = None;
    for jo in jobs {
        if Arc::ptr_eq(&jo, exclude) {
            continue;
        }
        let st = crate::thread::defer_lock(&jo.state);
        if !st.contains_pid(my_pid) {
            continue;
        }
        if let Some(aff) = st.effective_affinity() {
            combined = combine_affinity_constraints(combined, Some(aff))?;
        }
    }
    Ok(combined)
}

/// Return `Some(priority_class)` if the current process belongs to any live job with
/// `JOB_OBJECT_LIMIT_PRIORITY_CLASS` set (fail closed with `Some(0)` if two jobs conflict).
fn job_priority_class_constraint() -> Option<u32> {
    let my_pid = std::process::id();
    let jobs: Vec<Arc<JobObj>> = {
        let all = crate::thread::defer_lock(all_jobs());
        all.iter().filter_map(|w| w.upgrade()).collect()
    };
    let mut locked: Option<u32> = None;
    for jo in jobs {
        let st = crate::thread::defer_lock(&jo.state);
        if !st.contains_pid(my_pid) {
            continue;
        }
        if let Some(p) = st.priority_class_limit() {
            match locked {
                None => locked = Some(p),
                Some(cur) if cur == p => {}
                Some(_) => return Some(0),
            }
        }
    }
    locked
}

/// Priority class constraint of all live jobs containing the current process other than `exclude`.
fn other_self_jobs_priority_constraint(exclude: &Arc<JobObj>) -> Result<Option<u32>, ()> {
    let my_pid = std::process::id();
    let jobs: Vec<Arc<JobObj>> = {
        let all = crate::thread::defer_lock(all_jobs());
        all.iter().filter_map(|w| w.upgrade()).collect()
    };
    let mut locked: Option<u32> = None;
    for jo in jobs {
        if Arc::ptr_eq(&jo, exclude) {
            continue;
        }
        let st = crate::thread::defer_lock(&jo.state);
        if !st.contains_pid(my_pid) {
            continue;
        }
        if let Some(p) = st.priority_class_limit() {
            match locked {
                None => locked = Some(p),
                Some(cur) if cur == p => {}
                Some(_) => return Err(()),
            }
        }
    }
    Ok(locked)
}

fn combine_priority_constraints(a: Option<u32>, b: Option<u32>) -> Result<Option<u32>, ()> {
    match (a, b) {
        (None, x) | (x, None) => Ok(x),
        (Some(p1), Some(p2)) if p1 == p2 => Ok(Some(p1)),
        (Some(_), Some(_)) => Err(()),
    }
}

/// Return `Some((effective_mask, allow_subset))` if the current process belongs to any live
/// job with `JOB_OBJECT_LIMIT_AFFINITY` or `JobObjectGroupInformationEx` affinity set.
/// Never treats an empty intersection as unconstrained (fail closed with `Some((0, false))`).
fn job_affinity_constraint() -> Option<(usize, bool)> {
    let my_pid = std::process::id();
    let jobs: Vec<Arc<JobObj>> = {
        let all = crate::thread::defer_lock(all_jobs());
        all.iter().filter_map(|w| w.upgrade()).collect()
    };
    let mut combined: Option<(usize, bool)> = None;
    for jo in jobs {
        let st = crate::thread::defer_lock(&jo.state);
        if !st.contains_pid(my_pid) {
            continue;
        }
        if let Some(aff) = st.effective_affinity() {
            match combine_affinity_constraints(combined, Some(aff)) {
                Ok(next) => combined = next,
                Err(()) => return Some((0, false)),
            }
        }
    }
    combined
}

/// Clamp every live thread's non-zero affinity mask to `proc_mask` so threads cannot remain
/// bound to CPUs disallowed by the process or job affinity mask.
fn clamp_live_thread_affinities(proc_mask: usize) {
    for t in crate::thread::all_threads() {
        let cur = t.affinity_mask.load(Ordering::Acquire);
        if cur != 0 && (cur & !proc_mask) != 0 {
            let next = if (cur & proc_mask) != 0 { cur & proc_mask } else { proc_mask };
            t.affinity_mask.store(next, Ordering::Release);
        }
        // A process mask change can also change which CPU-set or ideal
        // processor preference is eligible on a thread that inherits it.
        crate::thread::sched::apply_affinity_mask(&t, t.affinity_mask.load(Ordering::Acquire), proc_mask);
    }
}

/// Apply a job's `JOB_OBJECT_LIMIT_AFFINITY` restriction to the current process and live threads.
fn apply_job_affinity_limit(aff: usize, allow_subset: bool) {
    let sm = system_affinity_mask();
    let eff = aff & sm;
    if eff == 0 {
        return;
    }
    let cur = current_process_affinity_mask();
    let next = if allow_subset && (cur & eff) != 0 { cur & eff } else { eff };
    PROCESS_AFFINITY_MASK.store(next, Ordering::Release);
    clamp_live_thread_affinities(next);
}

enum JobMember {
    SelfProc(u32),
    Child(Arc<ChildProcessObj>),
}

impl JobMember {
    fn pid(&self) -> u32 {
        match self {
            JobMember::SelfProc(pid) => *pid,
            JobMember::Child(c) => c.pid,
        }
    }
    fn is_active(&self) -> bool {
        match self {
            JobMember::SelfProc(_) => true,
            JobMember::Child(c) => c.current_exit_code().is_none(),
        }
    }
}

const JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO: u32 = 4;
const JOB_OBJECT_MSG_NEW_PROCESS: u32 = 6;
const JOB_OBJECT_MSG_EXIT_PROCESS: u32 = 7;
const JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS: u32 = 8;

fn post_job_iocp_msg(cp: &(usize, Arc<crate::kernel32::file::IoCompletionPort>), msg: u32, payload: usize) {
    cp.1.post(crate::kernel32::file::IocpPacket {
        bytes: msg,
        key: cp.0,
        overlapped: payload,
        internal_status: crate::ntdll::STATUS_SUCCESS as usize,
    });
}

#[cfg(not(target_os = "ios"))]
fn notify_jobs_of_child_exit(pid: u32, exit_code: u32) {
    let jobs: Vec<Arc<JobObj>> = {
        let mut all = crate::thread::defer_lock(all_jobs());
        all.retain(|w| w.strong_count() > 0);
        all.iter().filter_map(|w| w.upgrade()).collect()
    };
    let exit_msg = if (0x8000_0000..=0xCFFF_FFFF).contains(&exit_code) {
        JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS
    } else {
        JOB_OBJECT_MSG_EXIT_PROCESS
    };
    for jo in jobs {
        let st = crate::thread::defer_lock(&jo.state);
        if st.contains_pid(pid) {
            if let Some(ref cp) = st.completion_port {
                post_job_iocp_msg(cp, exit_msg, pid as usize);
                if st.active_count() == 0 {
                    post_job_iocp_msg(cp, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO, 0);
                }
            }
        }
    }
    release_inactive_jobs();
}

/// Current process `(user_100ns, kernel_100ns, page_faults)` from `getrusage(RUSAGE_SELF)`.
fn self_rusage_snapshot() -> (u64, u64, u64) {
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) == 0 {
            let user = (ru.ru_utime.tv_sec.max(0) as u64)
                .saturating_mul(10_000_000)
                .saturating_add((ru.ru_utime.tv_usec.max(0) as u64).saturating_mul(10));
            let kernel = (ru.ru_stime.tv_sec.max(0) as u64)
                .saturating_mul(10_000_000)
                .saturating_add((ru.ru_stime.tv_usec.max(0) as u64).saturating_mul(10));
            let faults = (ru.ru_minflt.max(0) as u64).saturating_add(ru.ru_majflt.max(0) as u64);
            (user, kernel, faults)
        } else {
            (0, 0, 0)
        }
    }
}

struct JobState {
    restrict_user_handles: bool,
    user_grants: std::collections::HashSet<usize>,
    basic_limits: [u8; 64],
    completion_port: Option<(usize, Arc<crate::kernel32::file::IoCompletionPort>)>,
    group_ids: Vec<u16>,
    group_affinities: Vec<[u8; 16]>,
    members: Vec<JobMember>,
    total_processes: u32,
    total_terminated: u32,
    /// `(user_100ns, kernel_100ns, page_faults)` captured when the current process joined.
    self_assign_rusage: Option<(u64, u64, u64)>,
    /// `(user_100ns, kernel_100ns)` captured at the start of the current job time-limit period.
    self_period_rusage: Option<(u64, u64)>,
    name: Option<String>,
}

impl JobState {
    fn new(name: Option<String>) -> Self {
        Self {
            restrict_user_handles: false,
            user_grants: std::collections::HashSet::new(),
            basic_limits: [0u8; 64],
            completion_port: None,
            group_ids: vec![0],
            group_affinities: Vec::new(),
            members: Vec::new(),
            total_processes: 0,
            total_terminated: 0,
            self_assign_rusage: None,
            self_period_rusage: None,
            name,
        }
    }

    fn limit_flags(&self) -> u32 {
        u32::from_le_bytes(self.basic_limits[16..20].try_into().unwrap())
    }

    fn active_process_limit(&self) -> u32 {
        u32::from_le_bytes(self.basic_limits[40..44].try_into().unwrap())
    }

    fn active_count(&self) -> u32 {
        self.members.iter().filter(|m| m.is_active()).count() as u32
    }

    fn contains_pid(&self, pid: u32) -> bool {
        self.members.iter().any(|m| m.pid() == pid)
    }

    /// Effective `(mask, allow_subset)` affinity constraint imposed by this job across both
    /// `JOB_OBJECT_LIMIT_AFFINITY` (class 2/9) and `JobObjectGroupInformationEx` (class 14).
    fn effective_affinity_from(basic_limits: &[u8; 64], group_affinities: &[[u8; 16]]) -> Option<(usize, bool)> {
        let flags = u32::from_le_bytes(basic_limits[16..20].try_into().unwrap());
        let mut mask: Option<usize> = None;
        let mut allow_subset = true;
        if (flags & JOB_OBJECT_LIMIT_AFFINITY) != 0 {
            let aff = usize::from_le_bytes(basic_limits[48..56].try_into().unwrap());
            if aff != 0 {
                mask = Some(aff);
                if (flags & JOB_OBJECT_LIMIT_SUBSET_AFFINITY) == 0 {
                    allow_subset = false;
                }
            }
        }
        if !group_affinities.is_empty() {
            let mut ga_mask = 0usize;
            for ga in group_affinities {
                ga_mask |= usize::from_le_bytes(ga[0..8].try_into().unwrap());
            }
            if ga_mask != 0 {
                mask = Some(match mask {
                    Some(m) => m & ga_mask,
                    None => ga_mask,
                });
            }
        }
        mask.filter(|&m| m != 0).map(|m| (m, allow_subset))
    }
    fn effective_affinity(&self) -> Option<(usize, bool)> {
        Self::effective_affinity_from(&self.basic_limits, &self.group_affinities)
    }
    fn priority_class_from(basic_limits: &[u8; 64]) -> Option<u32> {
        let flags = u32::from_le_bytes(basic_limits[16..20].try_into().unwrap());
        if (flags & JOB_OBJECT_LIMIT_PRIORITY_CLASS) != 0 {
            let prio = u32::from_le_bytes(basic_limits[56..60].try_into().unwrap());
            (prio != 0).then_some(prio)
        } else {
            None
        }
    }
    fn priority_class_limit(&self) -> Option<u32> {
        Self::priority_class_from(&self.basic_limits)
    }
    fn has_live_child(&self) -> bool {
        self.members.iter().any(|m| match m {
            JobMember::Child(c) => c.current_exit_code().is_none(),
            JobMember::SelfProc(_) => false,
        })
    }
    fn limits_require_child_enforcement(basic_limits: &[u8; 64], group_affinities: &[[u8; 16]]) -> bool {
        if let Some((aff, allow_subset)) = Self::effective_affinity_from(basic_limits, group_affinities) {
            if aff != system_affinity_mask() || !allow_subset {
                return true;
            }
        }
        let flags = u32::from_le_bytes(basic_limits[16..20].try_into().unwrap());
        if (flags & JOB_OBJECT_LIMIT_PRIORITY_CLASS) != 0 {
            let prio = u32::from_le_bytes(basic_limits[56..60].try_into().unwrap());
            if prio != 0 {
                return true;
            }
        }
        false
    }
    fn has_unenforced_child_limits(&self) -> bool {
        Self::limits_require_child_enforcement(&self.basic_limits, &self.group_affinities)
    }
    fn group_affinity_mask(&self) -> Option<usize> {
        if self.group_affinities.is_empty() {
            return None;
        }
        let mut ga_mask = 0usize;
        for ga in &self.group_affinities {
            ga_mask |= usize::from_le_bytes(ga[0..8].try_into().unwrap());
        }
        (ga_mask != 0).then_some(ga_mask)
    }
}

pub struct JobObj {
    state: std::sync::Mutex<JobState>,
    /// Number of open handle-table entries currently referencing this job object.
    /// Closing the last handle (`1 -> 0`) unlinks any object name and enforces
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, independently of whether live assigned
    /// processes retain the job object itself in [`active_jobs`].
    open_handles: AtomicUsize,
}

impl JobObj {
    fn new(name: Option<String>) -> Arc<Self> {
        let obj = Arc::new(Self {
            state: std::sync::Mutex::new(JobState::new(name)),
            open_handles: AtomicUsize::new(0),
        });
        let mut all = crate::thread::defer_lock(all_jobs());
        all.retain(|w| w.strong_count() > 0);
        all.push(Arc::downgrade(&obj));
        obj
    }

    pub(crate) fn nt_name(&self) -> Option<String> {
        let state = crate::thread::defer_lock(&self.state);
        state.name.as_ref().map(|name| format!(r"\BaseNamedObjects\{name}"))
    }

    /// Native job termination is scoped to the issuing guest. Snapshot
    /// membership without operating on any externally hosted children.
    pub(crate) fn local_termination_target(&self) -> Option<bool> {
        let state = crate::thread::defer_lock(&self.state);
        if state.members.iter().any(|member| {
            matches!(member, JobMember::Child(child) if child.current_exit_code().is_none())
        }) {
            return None;
        }
        Some(state.contains_pid(std::process::id()))
    }

    fn terminate_children(&self, exit_code: u32) -> bool {
        let children: Vec<Arc<ChildProcessObj>> = {
            let mut st = crate::thread::defer_lock(&self.state);
            let mut out = Vec::new();
            for m in &st.members {
                if let JobMember::Child(c) = m {
                    if c.current_exit_code().is_none() {
                        out.push(Arc::clone(c));
                    }
                }
            }
            st.total_terminated = st.total_terminated.saturating_add(out.len() as u32);
            out
        };
        #[cfg(not(target_os = "ios"))]
        for child in children {
            let already_exited = {
                let g = handles::wait_lock();
                if child.exit_code.get(&g).is_some() {
                    true
                } else {
                    let tslot = child.terminated_code.get(&g);
                    if tslot.is_none() {
                        *tslot = Some(exit_code);
                    }
                    false
                }
            };
            if !already_exited {
                let pid = child.os_pid.swap(0, Ordering::AcqRel);
                if pid > 0 {
                    unsafe {
                        let _ = libc::kill(pid, libc::SIGKILL);
                    }
                }
            }
        }
        #[cfg(target_os = "ios")]
        let _ = (children, exit_code);
        let st = crate::thread::defer_lock(&self.state);
        st.contains_pid(std::process::id())
    }
}

impl Drop for JobObj {
    fn drop(&mut self) {
        let name = self.state.get_mut().unwrap_or_else(|e| e.into_inner()).name.take();
        if let Some(n) = name {
            let mut jobs = crate::thread::defer_lock(named_jobs());
            if jobs.get(&n).is_some_and(|w| w.strong_count() == 0) {
                jobs.remove(&n);
            }
        }
    }
}

impl KObject for JobObj {
    fn type_name(&self) -> &'static str {
        "Job"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn on_handle_open(&self) {
        self.open_handles.fetch_add(1, Ordering::AcqRel);
    }
    fn on_handle_close(&self) {
        if self.open_handles.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        // Re-check under named_jobs() in case a concurrent Create/OpenJobObject just opened a handle.
        let mut jobs = crate::thread::defer_lock(named_jobs());
        if self.open_handles.load(Ordering::Acquire) != 0 {
            return;
        }
        let (kill_on_close, name) = {
            let st = crate::thread::defer_lock(&self.state);
            (
                (st.limit_flags() & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE) != 0,
                st.name.clone(),
            )
        };
        if let Some(n) = name {
            if jobs
                .get(&n)
                .and_then(|w| w.upgrade())
                .is_some_and(|cur| std::ptr::eq(Arc::as_ptr(&cur), self))
            {
                jobs.remove(&n);
            }
        }
        drop(jobs);
        if kill_on_close {
            // Terminate all processes associated with this job on last-handle close
            // (both assigned child processes and the current process if assigned).
            if self.terminate_children(1) {
                pr::exit_process(1);
            }
        }
    }
}

fn all_jobs() -> &'static std::sync::Mutex<Vec<std::sync::Weak<JobObj>>> {
    static JOBS: OnceLock<std::sync::Mutex<Vec<std::sync::Weak<JobObj>>>> = OnceLock::new();
    JOBS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Strong references retaining jobs while they have at least one live assigned process
/// (Windows keeps a job object alive until its last handle is closed AND all associated
/// processes have terminated).
fn active_jobs() -> &'static std::sync::Mutex<Vec<Arc<JobObj>>> {
    static ACTIVE: OnceLock<std::sync::Mutex<Vec<Arc<JobObj>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

// USER handles are scoped to the guest. All application windows, hooks and
// broadcasts currently belong to this process. The desktop HWND belongs to
// the session, outside every application job. Do not use host PIDs or host UI
// for access decisions about that window.
pub(crate) fn job_allows_session_handle(handle: usize) -> bool {
    let pid = std::process::id();
    let active = crate::thread::defer_lock(active_jobs());
    active.iter().all(|job| {
        let state = crate::thread::defer_lock(&job.state);
        !state.restrict_user_handles || !state.contains_pid(pid) || state.user_grants.contains(&handle)
    })
}

pub(crate) fn grant_user_handle(job: HANDLE, handle: usize, grant: bool) -> Result<(), u32> {
    let job = handles::get_as::<JobObj>(job).ok_or(err::ERROR_INVALID_HANDLE)?;
    let mut state = crate::thread::defer_lock(&job.state);
    if !state.restrict_user_handles {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if grant {
        if !state.user_grants.contains(&handle) {
            state.user_grants.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            state.user_grants.insert(handle);
        }
    } else {
        state.user_grants.remove(&handle);
    }
    Ok(())
}

fn retain_active_job(j: &Arc<JobObj>) {
    let mut active = crate::thread::defer_lock(active_jobs());
    if !active.iter().any(|x| Arc::ptr_eq(x, j)) {
        active.push(Arc::clone(j));
    }
}

#[cfg(not(target_os = "ios"))]
fn release_inactive_jobs() {
    let mut active = crate::thread::defer_lock(active_jobs());
    active.retain(|j| crate::thread::defer_lock(&j.state).active_count() > 0);
}

/// Weak namespace for named job objects; entries are unlinked when the last open handle
/// closes (matching Windows temporary kernel object namespace semantics).
fn named_jobs() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<JobObj>>> {
    static MAP: OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<JobObj>>>> =
        OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn create_job_object_impl(name: Option<String>) -> HANDLE {
    let Some(n) = name.filter(|s| !s.is_empty()) else {
        set_err(0);
        return handles::insert(JobObj::new(None));
    };
    {
        let mut other = crate::thread::defer_lock(handles::named_objects());
        if let Some(o) = other.get(&n) {
            if o.has_open_handles() {
                set_err(err::ERROR_INVALID_HANDLE);
                return std::ptr::null_mut();
            }
            other.remove(&n);
        }
    }
    let mut jobs = crate::thread::defer_lock(named_jobs());
    if let Some(existing) = jobs
        .get(&n)
        .and_then(|w| w.upgrade())
        .filter(|j| j.open_handles.load(Ordering::Acquire) > 0)
    {
        let h = handles::insert(existing);
        drop(jobs);
        set_err(err::ERROR_ALREADY_EXISTS);
        return h;
    }
    let obj = JobObj::new(Some(n.clone()));
    let h = handles::insert(Arc::clone(&obj) as Arc<dyn KObject>);
    jobs.insert(n, Arc::downgrade(&obj));
    drop(jobs);
    set_err(0);
    h
}

pub unsafe extern "win64" fn CreateJobObjectW(_sec: *mut c_void, name: LPCWSTR) -> HANDLE {
    create_job_object_impl(from_wide_opt(name))
}
pub unsafe extern "win64" fn CreateJobObjectA(_sec: *mut c_void, name: LPCSTR) -> HANDLE {
    create_job_object_impl(from_ansi_opt(name))
}

pub unsafe extern "win64" fn OpenJobObjectW(_access: u32, inherit: BOOL, name: LPCWSTR) -> HANDLE {
    let Some(n) = from_wide_opt(name).filter(|s| !s.is_empty()) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let flags = if inherit != 0 { handles::HANDLE_FLAG_INHERIT } else { 0 };
    let mut jobs = crate::thread::defer_lock(named_jobs());
    if let Some(existing) = jobs
        .get(&n)
        .and_then(|w| w.upgrade())
        .filter(|j| j.open_handles.load(Ordering::Acquire) > 0)
    {
        return handles::insert_with_flags(existing, flags);
    }
    jobs.remove(&n);
    set_err(err::ERROR_FILE_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn OpenJobObjectA(access: u32, inherit: BOOL, name: LPCSTR) -> HANDLE {
    let Some(s) = from_ansi_opt(name) else {
        set_err(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let w = to_wide_z(&s);
    OpenJobObjectW(access, inherit, w.as_ptr())
}

pub unsafe extern "win64" fn AssignProcessToJobObject(job: HANDLE, p: HANDLE) -> BOOL {
    let Some(j) = handles::get_as::<JobObj>(job) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let member = if is_self(p) {
        JobMember::SelfProc(std::process::id())
    } else if let Some(child) = handles::get_as::<ChildProcessObj>(p) {
        JobMember::Child(child)
    } else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let pid = member.pid();
    let is_self_member = matches!(member, JobMember::SelfProc(_));
    let _aff_guard = is_self_member.then(|| crate::thread::defer_lock(job_affinity_lock()));
    let (other_aff, other_prio) = if is_self_member {
        let a = match other_self_jobs_affinity_constraint(&j) {
            Ok(a) => a,
            Err(()) => {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        };
        let p = match other_self_jobs_priority_constraint(&j) {
            Ok(p) => p,
            Err(()) => {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        };
        (a, p)
    } else {
        (None, None)
    };
    let mut st = crate::thread::defer_lock(&j.state);
    if st.contains_pid(pid) {
        return TRUE;
    }
    if (st.limit_flags() & JOB_OBJECT_LIMIT_ACTIVE_PROCESS) != 0 && st.active_count() >= st.active_process_limit() {
        set_err(err::ERROR_NOT_ENOUGH_QUOTA);
        return FALSE;
    }
    if matches!(member, JobMember::Child(_)) && st.has_unenforced_child_limits() {
        log::warn!(
            "AssignProcessToJobObject: cannot assign child process to job with affinity/priority limits (cross-process enforcement is not supported)"
        );
        set_err(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let apply_aff = if is_self_member {
        match combine_affinity_constraints(other_aff, st.effective_affinity()) {
            Ok(combined) => combined,
            Err(()) => {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    } else {
        None
    };
    let apply_prio = if is_self_member {
        match combine_priority_constraints(other_prio, st.priority_class_limit()) {
            Ok(combined) => combined,
            Err(()) => {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    } else {
        None
    };
    if let Some(prio) = apply_prio {
        PRIORITY_CLASS.store(prio, Ordering::Release);
    }
    if matches!(member, JobMember::SelfProc(_)) {
        let snap = self_rusage_snapshot();
        st.self_assign_rusage = Some(snap);
        st.self_period_rusage = Some((snap.0, snap.1));
    }
    let exited_code = match &member {
        JobMember::Child(c) => c.current_exit_code(),
        JobMember::SelfProc(_) => None,
    };
    st.members.push(member);
    st.total_processes = st.total_processes.saturating_add(1);
    let keep_alive = exited_code.is_none();
    if let Some(ref cp) = st.completion_port {
        post_job_iocp_msg(cp, JOB_OBJECT_MSG_NEW_PROCESS, pid as usize);
        if let Some(code) = exited_code {
            let msg = if (0x8000_0000..=0xCFFF_FFFF).contains(&code) {
                JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS
            } else {
                JOB_OBJECT_MSG_EXIT_PROCESS
            };
            post_job_iocp_msg(cp, msg, pid as usize);
            if st.active_count() == 0 {
                post_job_iocp_msg(cp, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO, 0);
            }
        }
    }
    drop(st);
    if let Some((aff, allow_subset)) = apply_aff {
        apply_job_affinity_limit(aff, allow_subset);
    }
    if keep_alive {
        retain_active_job(&j);
    }
    TRUE
}

pub unsafe extern "win64" fn SetInformationJobObject(job: HANDLE, class: u32, info: *const c_void, len: u32) -> BOOL {
    let Some(j) = handles::get_as::<JobObj>(job) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if info.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Capture and validate all guest input buffers BEFORE acquiring `job_affinity_lock()`
    // or `j.state`, so a `PAGE_GUARD` fault whose VEH re-enters job APIs cannot deadlock
    // on either lock.
    let bytes = info as *const u8;
    enum SetJobInput {
        BasicLimits([u8; 64]),
        AssociateCompletionPort(usize, HANDLE),
        ExtendedLimits([u8; 64]),
        GroupIds(Vec<u16>),
        GroupAffinities(Vec<[u8; 16]>, usize),
    }
    let parsed = match class {
        2 => {
            // JobObjectBasicLimitInformation (64 bytes on x64)
            if len != 64 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let mut buf = [0u8; 64];
            std::ptr::copy_nonoverlapping(bytes, buf.as_mut_ptr(), 64);
            SetJobInput::BasicLimits(buf)
        }
        4 => {
            // JOB_OBJECT_UILIMIT_HANDLES. Reject unrelated masks atomically.
            if len != 4 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            if !crate::user32::guest::valid(bytes as usize, 4, false) {
                set_err(err::ERROR_NOACCESS);
                return FALSE;
            }
            let mask = std::ptr::read_unaligned(bytes as *const u32);
            if mask & !1 != 0 {
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            let mut state = crate::thread::defer_lock(&j.state);
            state.restrict_user_handles = mask != 0;
            if mask == 0 {
                state.user_grants.clear();
            }
            return TRUE;
        }
        6 => {
            // JobObjectEndOfJobTimeInformation (4 bytes): job time-limit expiry actions are not enforced.
            if len != 4 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            log::warn!("SetInformationJobObject(JobObjectEndOfJobTimeInformation): end-of-job-time actions are not enforced");
            set_err(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
        7 => {
            // JobObjectAssociateCompletionPortInformation (16 bytes on x64):
            // +0: PVOID CompletionKey, +8: HANDLE CompletionPort.
            if len != 16 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let key = std::ptr::read_unaligned(bytes as *const usize);
            let port = std::ptr::read_unaligned(bytes.add(8) as *const HANDLE);
            SetJobInput::AssociateCompletionPort(key, port)
        }
        9 => {
            // JobObjectExtendedLimitInformation (144 bytes on x64)
            if len != 144 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let mut full = [0u8; 144];
            std::ptr::copy_nonoverlapping(bytes, full.as_mut_ptr(), 144);
            let mut basic = [0u8; 64];
            basic.copy_from_slice(&full[..64]);
            SetJobInput::ExtendedLimits(basic)
        }
        11 => {
            // JobObjectGroupInformation (array of WORD group numbers)
            if len == 0 || (len % 2) != 0 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let count = (len / 2) as usize;
            let mut groups = Vec::with_capacity(count);
            for i in 0..count {
                let g = std::ptr::read_unaligned(bytes.add(i * 2) as *const u16);
                if g != 0 {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                groups.push(g);
            }
            SetJobInput::GroupIds(groups)
        }
        12 => {
            // JobObjectNotificationLimitInformation (72 bytes on x64): threshold notifications
            // are not enforced; return an honest unsupported failure rather than silently storing.
            if len != 72 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            log::warn!("SetInformationJobObject(JobObjectNotificationLimitInformation): notification limits are not enforced");
            set_err(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
        14 => {
            // JobObjectGroupInformationEx (array of GROUP_AFFINITY, 16 bytes each)
            if len == 0 || (len % 16) != 0 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let count = (len / 16) as usize;
            let sm = system_affinity_mask();
            let mut out = Vec::with_capacity(count);
            let mut combined_mask = 0usize;
            for i in 0..count {
                let mut ga = [0u8; 16];
                std::ptr::copy_nonoverlapping(bytes.add(i * 16), ga.as_mut_ptr(), 16);
                let mask = usize::from_le_bytes(ga[0..8].try_into().unwrap());
                let group = u16::from_le_bytes(ga[8..10].try_into().unwrap());
                if group != 0 || mask == 0 || (mask & !sm) != 0 {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
                combined_mask |= mask;
                out.push(ga);
            }
            SetJobInput::GroupAffinities(out, combined_mask)
        }
        15 => {
            // JobObjectCpuRateControlInformation (JOBOBJECT_CPU_RATE_CONTROL_INFORMATION: 8 bytes:
            // DWORD ControlFlags + 4-byte union CpuRate/Weight/{MinRate,MaxRate}).
            // Disabling (ControlFlags == 0) is truthful; enabling caps/weights is not enforced
            // by the host scheduler and must fail honestly rather than pretending to cap CPU.
            if len != 8 {
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let control_flags = std::ptr::read_unaligned(bytes as *const u32);
            if control_flags != 0 {
                log::warn!(
                    "SetInformationJobObject(JobObjectCpuRateControlInformation, flags=0x{control_flags:x}): CPU rate controls are not enforced on macOS/iOS"
                );
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            return TRUE;
        }
        _ => {
            set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };

    let updates_affinity = matches!(
        parsed,
        SetJobInput::BasicLimits(_) | SetJobInput::ExtendedLimits(_) | SetJobInput::GroupAffinities(_, _)
    );
    let _aff_guard = updates_affinity.then(|| crate::thread::defer_lock(job_affinity_lock()));
    let other_aff = if updates_affinity {
        other_self_jobs_affinity_constraint(&j)
    } else {
        Ok(None)
    };
    let other_prio = if matches!(parsed, SetJobInput::BasicLimits(_) | SetJobInput::ExtendedLimits(_)) {
        other_self_jobs_priority_constraint(&j)
    } else {
        Ok(None)
    };
    let mut st = crate::thread::defer_lock(&j.state);
    match parsed {
        SetJobInput::BasicLimits(buf) => {
            let flags = u32::from_le_bytes(buf[16..20].try_into().unwrap());
            if (flags & UNENFORCED_JOB_LIMIT_FLAGS) != 0 {
                log::warn!(
                    "SetInformationJobObject(JobObjectBasicLimitInformation, flags=0x{flags:x}): requested resource/time/memory limits are not enforced"
                );
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            if (flags & JOB_OBJECT_LIMIT_AFFINITY) != 0 {
                let aff = usize::from_le_bytes(buf[48..56].try_into().unwrap());
                let sm = system_affinity_mask();
                if aff == 0
                    || (aff & !sm) != 0
                    || st.group_affinity_mask().is_some_and(|gm| (aff & gm) == 0)
                {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
            }
            if (flags & JOB_OBJECT_LIMIT_PRIORITY_CLASS) != 0 {
                let prio = u32::from_le_bytes(buf[56..60].try_into().unwrap());
                if !is_valid_priority_class(prio) {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
            }
            if st.has_live_child() && JobState::limits_require_child_enforcement(&buf, &st.group_affinities) {
                log::warn!(
                    "SetInformationJobObject(JobObjectBasicLimitInformation): cannot apply affinity/priority limits to a job containing child processes"
                );
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            let contains_self = st.contains_pid(std::process::id());
            let (apply_aff, apply_prio) = if contains_self {
                let (Ok(other_a), Ok(other_p)) = (other_aff, other_prio) else {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                };
                let new_aff = JobState::effective_affinity_from(&buf, &st.group_affinities);
                let combined_aff = match combine_affinity_constraints(other_a, new_aff) {
                    Ok(combined) => combined,
                    Err(()) => {
                        set_err(err::ERROR_INVALID_PARAMETER);
                        return FALSE;
                    }
                };
                let new_prio = JobState::priority_class_from(&buf);
                let combined_prio = match combine_priority_constraints(other_p, new_prio) {
                    Ok(combined) => combined,
                    Err(()) => {
                        set_err(err::ERROR_INVALID_PARAMETER);
                        return FALSE;
                    }
                };
                (combined_aff, combined_prio)
            } else {
                (None, None)
            };
            st.basic_limits = buf;
            if let Some(prio) = apply_prio {
                PRIORITY_CLASS.store(prio, Ordering::Release);
            }
            drop(st);
            if let Some((aff, allow_subset)) = apply_aff {
                apply_job_affinity_limit(aff, allow_subset);
            }
            TRUE
        }
        SetJobInput::AssociateCompletionPort(key, port) => {
            if port.is_null() {
                st.completion_port = None;
                return TRUE;
            }
            if st.completion_port.is_some() {
                set_err(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let Some(iocp) = handles::get_as::<crate::kernel32::file::IoCompletionPort>(port) else {
                set_err(err::ERROR_INVALID_HANDLE);
                return FALSE;
            };
            let cp = (key, iocp);
            // Per Microsoft Learn (JOBOBJECT_ASSOCIATE_COMPLETION_PORT): associating a
            // completion port immediately posts JOB_OBJECT_MSG_NEW_PROCESS for every active
            // process already in the job (synchronized under `j.state` against concurrent
            // assignments and exits).
            for m in &st.members {
                if m.is_active() {
                    post_job_iocp_msg(&cp, JOB_OBJECT_MSG_NEW_PROCESS, m.pid() as usize);
                }
            }
            st.completion_port = Some(cp);
            TRUE
        }
        SetJobInput::ExtendedLimits(basic) => {
            let flags = u32::from_le_bytes(basic[16..20].try_into().unwrap());
            if (flags & UNENFORCED_JOB_LIMIT_FLAGS) != 0 {
                log::warn!(
                    "SetInformationJobObject(JobObjectExtendedLimitInformation, flags=0x{flags:x}): requested resource/time/memory limits are not enforced"
                );
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            if (flags & JOB_OBJECT_LIMIT_AFFINITY) != 0 {
                let aff = usize::from_le_bytes(basic[48..56].try_into().unwrap());
                let sm = system_affinity_mask();
                if aff == 0
                    || (aff & !sm) != 0
                    || st.group_affinity_mask().is_some_and(|gm| (aff & gm) == 0)
                {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
            }
            if (flags & JOB_OBJECT_LIMIT_PRIORITY_CLASS) != 0 {
                let prio = u32::from_le_bytes(basic[56..60].try_into().unwrap());
                if !is_valid_priority_class(prio) {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
            }
            if st.has_live_child() && JobState::limits_require_child_enforcement(&basic, &st.group_affinities) {
                log::warn!(
                    "SetInformationJobObject(JobObjectExtendedLimitInformation): cannot apply affinity/priority limits to a job containing child processes"
                );
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            let contains_self = st.contains_pid(std::process::id());
            let (apply_aff, apply_prio) = if contains_self {
                let (Ok(other_a), Ok(other_p)) = (other_aff, other_prio) else {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                };
                let new_aff = JobState::effective_affinity_from(&basic, &st.group_affinities);
                let combined_aff = match combine_affinity_constraints(other_a, new_aff) {
                    Ok(combined) => combined,
                    Err(()) => {
                        set_err(err::ERROR_INVALID_PARAMETER);
                        return FALSE;
                    }
                };
                let new_prio = JobState::priority_class_from(&basic);
                let combined_prio = match combine_priority_constraints(other_p, new_prio) {
                    Ok(combined) => combined,
                    Err(()) => {
                        set_err(err::ERROR_INVALID_PARAMETER);
                        return FALSE;
                    }
                };
                (combined_aff, combined_prio)
            } else {
                (None, None)
            };
            st.basic_limits = basic;
            if let Some(prio) = apply_prio {
                PRIORITY_CLASS.store(prio, Ordering::Release);
            }
            drop(st);
            if let Some((aff, allow_subset)) = apply_aff {
                apply_job_affinity_limit(aff, allow_subset);
            }
            TRUE
        }
        SetJobInput::GroupIds(groups) => {
            st.group_ids = groups;
            TRUE
        }
        SetJobInput::GroupAffinities(out, combined_mask) => {
            if (st.limit_flags() & JOB_OBJECT_LIMIT_AFFINITY) != 0 {
                let basic_aff = usize::from_le_bytes(st.basic_limits[48..56].try_into().unwrap());
                if basic_aff != 0 && (basic_aff & combined_mask) == 0 {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
            }
            if st.has_live_child() && JobState::limits_require_child_enforcement(&st.basic_limits, &out) {
                log::warn!(
                    "SetInformationJobObject(JobObjectGroupInformationEx): cannot apply restricted group affinity to a job containing child processes"
                );
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            let apply_aff = if st.contains_pid(std::process::id()) {
                let Ok(other) = other_aff else {
                    set_err(err::ERROR_INVALID_PARAMETER);
                    return FALSE;
                };
                let new_aff = JobState::effective_affinity_from(&st.basic_limits, &out);
                match combine_affinity_constraints(other, new_aff) {
                    Ok(combined) => combined,
                    Err(()) => {
                        set_err(err::ERROR_INVALID_PARAMETER);
                        return FALSE;
                    }
                }
            } else {
                None
            };
            st.group_affinities = out;
            drop(st);
            if let Some((aff, allow_subset)) = apply_aff {
                apply_job_affinity_limit(aff, allow_subset);
            }
            TRUE
        }
    }
}

pub unsafe extern "win64" fn QueryInformationJobObject(
    job: HANDLE,
    class: u32,
    info: *mut c_void,
    len: u32,
    ret_len: *mut u32,
) -> BOOL {
    if info.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let j: Arc<JobObj> = if job.is_null() {
        // Per Microsoft Learn: NULL queries the job associated with the current process.
        let my_pid = std::process::id();
        let found = {
            let jobs = crate::thread::defer_lock(all_jobs());
            jobs.iter()
                .filter_map(|w| w.upgrade())
                .find(|jo| crate::thread::defer_lock(&jo.state).contains_pid(my_pid))
        };
        match found {
            Some(jo) => jo,
            None => {
                set_err(err::ERROR_ACCESS_DENIED);
                return FALSE;
            }
        }
    } else {
        match handles::get_as::<JobObj>(job) {
            Some(jo) => jo,
            None => {
                set_err(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
        }
    };

    let put_ret = |n: u32| {
        if !ret_len.is_null() {
            std::ptr::write_unaligned(ret_len, n);
        }
    };
    let out = info as *mut u8;
    // Snapshot all required job state under `j.state`, then drop the lock BEFORE touching
    // guest pointers (`info` / `ret_len`) so a `PAGE_GUARD` fault whose VEH re-enters
    // `QueryInformationJobObject` / `SetInformationJobObject` cannot deadlock on `j.state`.
    match class {
        1 => {
            // JobObjectBasicAccountingInformation (48 bytes):
            // +0: TotalUserTime (u64), +8: TotalKernelTime (u64),
            // +16: ThisPeriodTotalUserTime (u64), +24: ThisPeriodTotalKernelTime (u64),
            // +32: TotalPageFaultCount (u32), +36: TotalProcesses (u32),
            // +40: ActiveProcesses (u32), +44: TotalTerminatedProcesses (u32).
            let (has_child, self_assign_rusage, self_period_rusage, total_processes, active_count, total_terminated) = {
                let st = crate::thread::defer_lock(&j.state);
                (
                    st.members.iter().any(|m| matches!(m, JobMember::Child(_))),
                    st.self_assign_rusage,
                    st.self_period_rusage,
                    st.total_processes,
                    st.active_count(),
                    st.total_terminated,
                )
            };
            if has_child {
                // Per-child CPU/fault accounting is not aggregated across waitpid; fail honestly
                // rather than omitting child resource usage.
                put_ret(0);
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            if len < 48 {
                put_ret(48);
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            std::ptr::write_bytes(out, 0, 48);
            if let Some((u0, k0, f0)) = self_assign_rusage {
                let (u_now, k_now, f_now) = self_rusage_snapshot();
                let (pu0, pk0) = self_period_rusage.unwrap_or((u0, k0));
                std::ptr::write_unaligned(out.add(0) as *mut u64, u_now.saturating_sub(u0));
                std::ptr::write_unaligned(out.add(8) as *mut u64, k_now.saturating_sub(k0));
                std::ptr::write_unaligned(out.add(16) as *mut u64, u_now.saturating_sub(pu0));
                std::ptr::write_unaligned(out.add(24) as *mut u64, k_now.saturating_sub(pk0));
                std::ptr::write_unaligned(
                    out.add(32) as *mut u32,
                    f_now.saturating_sub(f0).min(u32::MAX as u64) as u32,
                );
            }
            std::ptr::write_unaligned(out.add(36) as *mut u32, total_processes);
            std::ptr::write_unaligned(out.add(40) as *mut u32, active_count);
            std::ptr::write_unaligned(out.add(44) as *mut u32, total_terminated);
            put_ret(48);
            TRUE
        }
        2 => {
            // JobObjectBasicLimitInformation (64 bytes)
            let basic = crate::thread::defer_lock(&j.state).basic_limits;
            if len < 64 {
                put_ret(64);
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(basic.as_ptr(), out, 64);
            put_ret(64);
            TRUE
        }
        3 => {
            // JobObjectBasicProcessIdList: u32 assigned, u32 in_list, ULONG_PTR[in_list]
            if len < 8 {
                put_ret(8);
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let pids: Vec<usize> = {
                let st = crate::thread::defer_lock(&j.state);
                st.members.iter().filter(|m| m.is_active()).map(|m| m.pid() as usize).collect()
            };
            let cap = ((len as usize) - 8) / std::mem::size_of::<usize>();
            let copy_n = pids.len().min(cap);
            std::ptr::write_unaligned(out as *mut u32, pids.len() as u32);
            std::ptr::write_unaligned(out.add(4) as *mut u32, copy_n as u32);
            for (i, &pid) in pids.iter().take(copy_n).enumerate() {
                std::ptr::write_unaligned(out.add(8 + i * 8) as *mut usize, pid);
            }
            let written = (8 + copy_n * 8) as u32;
            put_ret(written);
            if copy_n < pids.len() {
                set_err(err::ERROR_MORE_DATA);
                return FALSE;
            }
            TRUE
        }
        4 => {
            if len < 4 {
                put_ret(4);
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            let mask = crate::thread::defer_lock(&j.state).restrict_user_handles as u32;
            std::ptr::write_unaligned(out as *mut u32, mask);
            put_ret(4);
            TRUE
        }
        6 => {
            // JobObjectEndOfJobTimeInformation: not enforced.
            put_ret(0);
            set_err(err::ERROR_NOT_SUPPORTED);
            FALSE
        }
        8 => {
            // JobObjectBasicAndIoAccountingInformation requires real per-job I/O counters
            // (ReadOperationCount/WriteOperationCount/TransferCount across all I/O subsystems).
            // Return an honest unsupported failure rather than fabricated zero I/O counters.
            put_ret(0);
            set_err(err::ERROR_NOT_SUPPORTED);
            FALSE
        }
        9 => {
            // JobObjectExtendedLimitInformation (144 bytes on x64).
            // Per Microsoft Learn, `IoInfo` (+64..112) is "Reserved for future use" and left zeroed.
            let (has_child, basic, contains_self) = {
                let st = crate::thread::defer_lock(&j.state);
                (
                    st.members.iter().any(|m| matches!(m, JobMember::Child(_))),
                    st.basic_limits,
                    st.contains_pid(std::process::id()),
                )
            };
            if has_child {
                // Per-child peak memory usage is not aggregated across child processes;
                // fail honestly rather than reporting incomplete job/process peaks.
                log::warn!("QueryInformationJobObject(JobObjectExtendedLimitInformation): child peak memory accounting is not available");
                put_ret(0);
                set_err(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            if len < 144 {
                put_ret(144);
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            std::ptr::write_bytes(out, 0, 144);
            std::ptr::copy_nonoverlapping(basic.as_ptr(), out, 64);
            let self_peak = if contains_self {
                task_memory().1 as usize
            } else {
                0
            };
            std::ptr::write_unaligned(out.add(128) as *mut usize, self_peak);
            std::ptr::write_unaligned(out.add(136) as *mut usize, self_peak);
            put_ret(144);
            TRUE
        }
        11 => {
            // JobObjectGroupInformation
            let group_ids = crate::thread::defer_lock(&j.state).group_ids.clone();
            let needed = (group_ids.len() * 2) as u32;
            put_ret(needed);
            if len < needed {
                set_err(err::ERROR_MORE_DATA);
                return FALSE;
            }
            for (i, &g) in group_ids.iter().enumerate() {
                std::ptr::write_unaligned(out.add(i * 2) as *mut u16, g);
            }
            TRUE
        }
        12 => {
            // JobObjectNotificationLimitInformation: not enforced.
            put_ret(0);
            set_err(err::ERROR_NOT_SUPPORTED);
            FALSE
        }
        14 => {
            // JobObjectGroupInformationEx
            let entries: Vec<[u8; 16]> = {
                let st = crate::thread::defer_lock(&j.state);
                if st.group_affinities.is_empty() {
                    let mut def = [0u8; 16];
                    def[0..8].copy_from_slice(&current_process_affinity_mask().to_le_bytes());
                    vec![def]
                } else {
                    st.group_affinities.clone()
                }
            };
            let needed = (entries.len() * 16) as u32;
            put_ret(needed);
            if len < needed {
                set_err(err::ERROR_MORE_DATA);
                return FALSE;
            }
            for (i, ga) in entries.iter().enumerate() {
                std::ptr::copy_nonoverlapping(ga.as_ptr(), out.add(i * 16), 16);
            }
            TRUE
        }
        15 => {
            // JobObjectCpuRateControlInformation (8 bytes): reports disabled (all zeros).
            if len < 8 {
                put_ret(8);
                set_err(err::ERROR_BAD_LENGTH);
                return FALSE;
            }
            std::ptr::write_bytes(out, 0, 8);
            put_ret(8);
            TRUE
        }
        _ => {
            set_err(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn IsProcessInJob(p: HANDLE, job: HANDLE, out: *mut BOOL) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let pid = if is_self(p) {
        std::process::id()
    } else if let Some(child) = handles::get_as::<ChildProcessObj>(p) {
        child.pid
    } else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let in_job = if job.is_null() {
        let jobs = crate::thread::defer_lock(all_jobs());
        jobs.iter()
            .filter_map(|w| w.upgrade())
            .any(|jo| crate::thread::defer_lock(&jo.state).contains_pid(pid))
    } else {
        let Some(jo) = handles::get_as::<JobObj>(job) else {
            set_err(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let found = crate::thread::defer_lock(&jo.state).contains_pid(pid);
        found
    };
    std::ptr::write_unaligned(out, if in_job { TRUE } else { FALSE });
    TRUE
}

pub unsafe extern "win64" fn TerminateJobObject(job: HANDLE, exit_code: u32) -> BOOL {
    let Some(j) = handles::get_as::<JobObj>(job) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let includes_self = j.terminate_children(exit_code);
    if includes_self {
        pr::exit_process(exit_code);
    }
    TRUE
}

// ---------------------------------------------------------------------------
// Toolhelp (our own process, live threads, and loaded modules)
// ---------------------------------------------------------------------------

// Process snapshot APIs return Win32 error codes directly. Context flags
// are used only with PSS_CAPTURE_THREAD_CONTEXT, which is unsupported.
pub unsafe extern "win64" fn PssCaptureSnapshot(
    process: HANDLE,
    flags: u32,
    _context_flags: u32,
    out: *mut HANDLE,
) -> u32 {
    snapshot::capture(process, flags, out)
}

pub unsafe extern "win64" fn PssQuerySnapshot(handle: HANDLE, class: u32, out: *mut c_void, len: u32) -> u32 {
    snapshot::query(handle, class, out, len)
}

pub unsafe extern "win64" fn PssFreeSnapshot(process: HANDLE, handle: HANDLE) -> u32 {
    snapshot::free(process, handle)
}

// Snapshot selection and independent cursors follow Wine 12.0-rc2
// dlls/kernel32/toolhelp.c, Copyright 1996 Marcus Meissner, 2005 Eric Pouech.
// SPDX-License-Identifier: LGPL-2.1-or-later
const TH32CS_SNAPHEAPLIST: u32 = 0x0000_0001;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
const TH32CS_SNAPMODULE32: u32 = 0x0000_0010;
const TH32CS_INHERIT: u32 = 0x8000_0000;

pub struct SnapshotObj {
    proc_pos: std::sync::Mutex<usize>,
    thread_pos: std::sync::Mutex<usize>,
    mod_pos: std::sync::Mutex<usize>,
    heap_pos: std::sync::Mutex<usize>,
    process: Option<(u32, i32, String)>,
    threads: Vec<(u32, i32)>,
    modules: Vec<(usize, u32, String)>,
    heaps: Vec<usize>,
}
impl KObject for SnapshotObj {
    fn type_name(&self) -> &'static str {
        "Snapshot"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub unsafe extern "win64" fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE {
    let targeted = TH32CS_SNAPHEAPLIST | TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32;
    if flags & (targeted | TH32CS_SNAPPROCESS | TH32CS_SNAPTHREAD) == 0 {
        set_err(err::ERROR_CALL_NOT_IMPLEMENTED);
        return INVALID_HANDLE_VALUE;
    }
    if flags & targeted != 0 && pid != 0 && pid != std::process::id() {
        set_err(err::ERROR_ACCESS_DENIED);
        return INVALID_HANDLE_VALUE;
    }
    let heaps = if flags & TH32CS_SNAPHEAPLIST != 0 {
        if crate::shadow::heap_on() {
            set_err(err::ERROR_NOT_SUPPORTED);
            return INVALID_HANDLE_VALUE;
        }
        crate::heap::all_heaps().into_iter().map(|h| h as usize).collect()
    } else {
        Vec::new()
    };
    // Freeze one priority class for both process and thread entries.
    let class = PRIORITY_CLASS.load(Ordering::Acquire);
    let mut threads: Vec<_> = if flags & (TH32CS_SNAPTHREAD | TH32CS_SNAPPROCESS) != 0 {
        crate::thread::all_threads()
            .into_iter()
            .filter_map(|t| {
                let tid = t.tid.load(Ordering::Relaxed) as u32;
                if tid != 0 && t.exit_code().is_none() {
                    Some((tid, thread_priority_for_class(class, t.priority.load(Ordering::Relaxed))))
                } else {
                    None
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    let process = (flags & TH32CS_SNAPPROCESS != 0).then(|| {
        let name = super::psapi::process_image(handles::CURRENT_PROCESS, 0)
            .map(|path| path.rsplit(['\\', '/']).next().unwrap_or_default().to_owned())
            .unwrap_or_default();
        (threads.len() as u32, base_priority_for_class(class), name)
    });
    if flags & TH32CS_SNAPTHREAD == 0 {
        threads.clear();
    }
    // SNAPMODULE32 alone does not request this runtime's 64-bit modules.
    let modules = if flags & TH32CS_SNAPMODULE != 0 {
        crate::try_loader().map(|loader| {
            // The loader may retain mappings after the last FreeLibrary.
            loader.loaded_modules().into_iter()
                .filter(|&(base, _, _)| loader.is_module_live(base))
                .collect()
        }).unwrap_or_default()
    } else {
        Vec::new()
    };

    let snapshot = Arc::new(SnapshotObj {
        proc_pos: std::sync::Mutex::new(0),
        thread_pos: std::sync::Mutex::new(0),
        mod_pos: std::sync::Mutex::new(0),
        heap_pos: std::sync::Mutex::new(0),
        process,
        threads,
        modules,
        heaps,
    });
    let inherit = if flags & TH32CS_INHERIT != 0 { handles::HANDLE_FLAG_INHERIT } else { 0 };
    handles::insert_with_flags(snapshot, inherit)
}

pub unsafe extern "win64" fn Heap32ListFirst(snapshot: HANDLE, out: *mut u8) -> BOOL {
    toolhelp::heap_list(snapshot, out, true)
}
pub unsafe extern "win64" fn Heap32ListNext(snapshot: HANDLE, out: *mut u8) -> BOOL {
    toolhelp::heap_list(snapshot, out, false)
}
pub unsafe extern "win64" fn Heap32First(out: *mut u8, pid: u32, heap_id: usize) -> BOOL {
    toolhelp::heap_entry(out, Some((pid, heap_id)))
}
pub unsafe extern "win64" fn Heap32Next(out: *mut u8) -> BOOL {
    toolhelp::heap_entry(out, None)
}

unsafe fn process_entry(h: HANDLE, out: *mut u8, first: bool, wide: bool) -> BOOL {
    let Some(s) = handles::get_as::<SnapshotObj>(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let size = if wide { 568 } else { 304 };
    if !toolhelp::output(out, size, false) {
        return FALSE;
    }
    let Some((thread_count, priority, basename)) = &s.process else {
        set_err(err::ERROR_NO_MORE_FILES);
        return FALSE;
    };
    {
        let mut pos = crate::thread::defer_lock(&s.proc_pos);
        if first {
            *pos = 0;
        }
        if *pos >= 1 {
            set_err(err::ERROR_NO_MORE_FILES);
            return FALSE;
        }
        *pos += 1;
    }
    let mut record = [0u8; 568];
    record[..4].copy_from_slice(&(size as u32).to_le_bytes());
    record[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    record[28..32].copy_from_slice(&thread_count.to_le_bytes());
    record[36..40].copy_from_slice(&priority.to_le_bytes());
    let name = record.as_mut_ptr().add(44);
    if wide {
        write_wide_trunc(basename, name.cast(), 260);
    } else {
        write_ansi_trunc(basename, name, 260);
    }
    toolhelp::write(out, &record[..size])
}

pub unsafe extern "win64" fn Process32FirstW(h: HANDLE, out: *mut u8) -> BOOL {
    process_entry(h, out, true, true)
}
pub unsafe extern "win64" fn Process32NextW(h: HANDLE, out: *mut u8) -> BOOL {
    process_entry(h, out, false, true)
}
pub unsafe extern "win64" fn Process32First(h: HANDLE, out: *mut u8) -> BOOL {
    process_entry(h, out, true, false)
}
pub unsafe extern "win64" fn Process32Next(h: HANDLE, out: *mut u8) -> BOOL {
    process_entry(h, out, false, false)
}

unsafe fn thread_entry(h: HANDLE, out: *mut u8, first: bool) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(s) = handles::get_as::<SnapshotObj>(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !toolhelp::output(out, 28, false) {
        return FALSE;
    }
    let (tid, base_pri) = {
        let mut pos = crate::thread::defer_lock(&s.thread_pos);
        if first {
            *pos = 0;
        }
        let Some(&entry) = s.threads.get(*pos) else {
            set_err(err::ERROR_NO_MORE_FILES);
            return FALSE;
        };
        *pos += 1;
        entry
    };
    // THREADENTRY32 (28 bytes):
    // +0x00 dwSize, +0x04 cntUsage, +0x08 th32ThreadID, +0x0C th32OwnerProcessID,
    // +0x10 tpBasePri, +0x14 tpDeltaPri, +0x18 dwFlags
    let mut record = [0u8; 28];
    record[..4].copy_from_slice(&28u32.to_le_bytes());
    record[8..12].copy_from_slice(&tid.to_le_bytes());
    record[12..16].copy_from_slice(&std::process::id().to_le_bytes());
    record[16..20].copy_from_slice(&base_pri.to_le_bytes());
    toolhelp::write(out, &record)
}

pub unsafe extern "win64" fn Thread32First(h: HANDLE, out: *mut u8) -> BOOL {
    thread_entry(h, out, true)
}
pub unsafe extern "win64" fn Thread32Next(h: HANDLE, out: *mut u8) -> BOOL {
    thread_entry(h, out, false)
}

unsafe fn module_entry(h: HANDLE, out: *mut u8, first: bool, wide: bool) -> BOOL {
    if out.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(s) = handles::get_as::<SnapshotObj>(h) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let expected: u32 = if wide { 1080 } else { 568 };
    if !toolhelp::output(out, expected as usize, false) {
        return FALSE;
    }
    let idx = {
        let mut pos = crate::thread::defer_lock(&s.mod_pos);
        if first {
            *pos = 0;
        }
        if *pos >= s.modules.len() {
            set_err(err::ERROR_NO_MORE_FILES);
            return FALSE;
        }
        let cur = *pos;
        *pos += 1;
        cur
    };
    let (base, size, path) = &s.modules[idx];
    let mut record = [0u8; 1080];
    let destination = out;
    let out = record.as_mut_ptr();
    // Win64 MODULEENTRY32 / MODULEENTRY32W:
    // +0x00 dwSize, +0x04 th32ModuleID, +0x08 th32ProcessID,
    // +0x0C GlblcntUsage, +0x10 ProccntUsage, +0x18 modBaseAddr,
    // +0x20 modBaseSize, +0x28 hModule, +0x30 szModule[256], +0x130/+0x230 szExePath[260]
    std::ptr::write_unaligned(out as *mut u32, expected);
    std::ptr::write_unaligned(out.add(0x04) as *mut u32, 1u32);
    std::ptr::write_unaligned(out.add(0x08) as *mut u32, std::process::id());
    std::ptr::write_unaligned(out.add(0x0C) as *mut u32, 0xFFFFu32);
    std::ptr::write_unaligned(out.add(0x10) as *mut u32, 0xFFFFu32);
    std::ptr::write_unaligned(out.add(0x18) as *mut usize, *base);
    std::ptr::write_unaligned(out.add(0x20) as *mut u32, *size);
    std::ptr::write_unaligned(out.add(0x28) as *mut usize, *base);
    let mod_name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    if wide {
        write_wide_trunc(mod_name, out.add(0x30) as *mut u16, 256);
        write_wide_trunc(path, out.add(0x230) as *mut u16, 260);
    } else {
        write_ansi_trunc(mod_name, out.add(0x30), 256);
        write_ansi_trunc(path, out.add(0x130), 260);
    }
    toolhelp::write(destination, &record[..expected as usize])
}

pub unsafe extern "win64" fn Module32FirstW(h: HANDLE, out: *mut u8) -> BOOL {
    module_entry(h, out, true, true)
}
pub unsafe extern "win64" fn Module32NextW(h: HANDLE, out: *mut u8) -> BOOL {
    module_entry(h, out, false, true)
}
pub unsafe extern "win64" fn Module32First(h: HANDLE, out: *mut u8) -> BOOL {
    module_entry(h, out, true, false)
}
pub unsafe extern "win64" fn Module32Next(h: HANDLE, out: *mut u8) -> BOOL {
    module_entry(h, out, false, false)
}

pub unsafe extern "win64" fn CorExitProcess(code: u32) -> ! {
    ExitProcess(code)
}

// Wine 12.0-rc2 dlls/kernelbase/main.c and include/appmodel.h. Copyright
// 2016 Michael Müller, 2017 Andrey Gusev and Alistair Leslie-Hughes,
// LGPL-2.1-or-later. Apply desktop policy only to a queryable desktop token.
unsafe fn desktop_policy(token: HANDLE, policy: *mut u32, value: u32) -> i32 {
    if token.is_null() || policy.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    let saved = teb::last_error();
    let mut app_container = 0u32;
    let mut returned = 0;
    let ok = crate::advapi32::GetTokenInformation(
        token,
        29, // TokenIsAppContainer
        std::ptr::addr_of_mut!(app_container).cast(),
        4,
        &mut returned,
    );
    let error = teb::last_error();
    set_err(saved);
    if ok == FALSE {
        return error as i32;
    }
    if app_container != 0 {
        return err::ERROR_NOT_SUPPORTED as i32;
    }
    policy.write_unaligned(value);
    0
}

pub unsafe extern "win64" fn AppPolicyGetMediaFoundationCodecLoading(
    token: HANDLE,
    policy: *mut u32,
) -> i32 {
    desktop_policy(token, policy, 0) // All
}

pub unsafe extern "win64" fn AppPolicyGetProcessTerminationMethod(token: HANDLE, policy: *mut u32) -> i32 {
    desktop_policy(token, policy, 0) // ExitProcess
}

pub unsafe extern "win64" fn AppPolicyGetThreadInitializationType(token: HANDLE, policy: *mut u32) -> i32 {
    desktop_policy(token, policy, 0) // None
}

pub unsafe extern "win64" fn AppPolicyGetShowDeveloperDiagnostic(token: HANDLE, policy: *mut u32) -> i32 {
    desktop_policy(token, policy, 1) // ShowUI
}

pub unsafe extern "win64" fn AppPolicyGetWindowingModel(token: HANDLE, policy: *mut u32) -> i32 {
    desktop_policy(token, policy, 2) // ClassicDesktop
}

// ---------------------------------------------------------------------------
// Pointer encoding
// ---------------------------------------------------------------------------

pub(crate) fn process_cookie() -> usize {
    static C: OnceLock<usize> = OnceLock::new();
    *C.get_or_init(|| {
        let mut v: u64 = 0;
        unsafe { libc::arc4random_buf(&mut v as *mut u64 as *mut c_void, 8) };
        v as usize
    })
}

pub fn encode_pointer(p: usize) -> usize {
    let c = process_cookie();
    (p ^ c).rotate_right((c & 0x3F) as u32)
}
pub fn decode_pointer(p: usize) -> usize {
    let c = process_cookie();
    p.rotate_left((c & 0x3F) as u32) ^ c
}

pub unsafe extern "win64" fn EncodePointer(p: *mut c_void) -> *mut c_void {
    encode_pointer(p as usize) as *mut c_void
}
pub unsafe extern "win64" fn DecodePointer(p: *mut c_void) -> *mut c_void {
    decode_pointer(p as usize) as *mut c_void
}
pub unsafe extern "win64" fn EncodeSystemPointer(p: *mut c_void) -> *mut c_void {
    encode_pointer(p as usize) as *mut c_void
}
pub unsafe extern "win64" fn DecodeSystemPointer(p: *mut c_void) -> *mut c_void {
    decode_pointer(p as usize) as *mut c_void
}

// ---------------------------------------------------------------------------
// Debugging / exceptions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OutputDebugStringA(s: LPCSTR) {
    if !s.is_null() {
        log::info!(target: "debugstr", "{}", from_ansi(s).trim_end());
    }
}
pub unsafe extern "win64" fn OutputDebugStringW(s: LPCWSTR) {
    if !s.is_null() {
        log::info!(target: "debugstr", "{}", from_wide(s).trim_end());
    }
}

pub unsafe extern "win64" fn IsDebuggerPresent() -> BOOL {
    BOOL::from(teb::field::<u8>(teb::peb(), teb::peb_off::BEING_DEBUGGED) != 0)
}
pub unsafe extern "win64" fn CheckRemoteDebuggerPresent(_h: HANDLE, out: *mut BOOL) -> BOOL {
    *out = FALSE;
    TRUE
}

pub unsafe extern "win64" fn DebugBreak() {
    log::error!("DebugBreak() called; raising SIGTRAP");
    #[cfg(target_arch = "x86_64")]
    std::arch::asm!("int3");
    #[cfg(target_arch = "aarch64")]
    std::arch::asm!("brk #0xf000");
}

pub unsafe extern "win64" fn SetUnhandledExceptionFilter(f: *mut c_void) -> *mut c_void {
    unwind::UNHANDLED_FILTER.swap(f as usize, Ordering::SeqCst) as *mut c_void
}

/// Called by CRT code (e.g. `__report_gsfailure`, `abort`) with exception pointers.
pub unsafe extern "win64" fn UnhandledExceptionFilter(ptrs: *mut [*mut c_void; 2]) -> i32 {
    if !ptrs.is_null() {
        // All three guest addresses can be unaligned, including the Win64
        // CONTEXT. Log aligned copies but pass the original table to the
        // filter so it can still inspect or update the caller's records.
        let [rec, ctx] = ptrs.read_unaligned();
        if !rec.is_null() {
            log::error!(
                "UnhandledExceptionFilter: {}",
                unwind::describe_exception(&rec.cast::<unwind::ExceptionRecord>().read_unaligned())
            );
        }
        if !ctx.is_null() {
            let context = ctx.cast::<unwind::Context>().read_unaligned();
            unwind::log_backtrace(&context);
        }
    }
    let f = unwind::UNHANDLED_FILTER.load(Ordering::SeqCst);
    if f != 0 && std::env::var_os("AW2_SKIP_UNHANDLED_FILTER").is_none() {
        let f: unsafe extern "win64" fn(*mut [*mut c_void; 2]) -> i32 = std::mem::transmute(f);
        return f(ptrs);
    }
    1 // EXCEPTION_EXECUTE_HANDLER
}

static ERROR_MODE: AtomicU32 = AtomicU32::new(0);

pub unsafe extern "win64" fn SetErrorMode(m: u32) -> u32 {
    ERROR_MODE.swap(m, Ordering::Relaxed)
}
pub unsafe extern "win64" fn GetErrorMode() -> u32 {
    ERROR_MODE.load(Ordering::Relaxed)
}
// Wine 12.0-rc2 dlls/kernelbase/thread.c. Copyright 1996, 2002,
// 2019 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
// SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX and SEM_NOOPENFILEERRORBOX
// correspond to bits 4, 5 and 6 in the guest TEB's HardErrorMode.
fn win32_thread_error_mode(native: u32) -> u32 {
    ((native & 0x30) >> 4) | ((native & 0x40) << 9)
}

pub unsafe extern "win64" fn SetThreadErrorMode(m: u32, old: *mut u32) -> BOOL {
    if m & !0x8003 != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let native = ((m & 3) << 4) | ((m & 0x8000) >> 9);
    let mut previous = 0;
    let status = crate::ntdll::RtlSetThreadErrorMode(native, &mut previous);
    if status != crate::ntdll::STATUS_SUCCESS {
        set_err(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    if !old.is_null() {
        old.write_unaligned(win32_thread_error_mode(previous));
    }
    TRUE
}

pub unsafe extern "win64" fn GetThreadErrorMode() -> u32 {
    win32_thread_error_mode(crate::ntdll::RtlGetThreadErrorMode())
}

pub unsafe extern "win64" fn FatalAppExitA(_a: u32, msg: LPCSTR) {
    log::error!("FatalAppExit: {}", from_ansi(msg));
    pr::exit_process(255)
}
pub unsafe extern "win64" fn FatalAppExitW(_a: u32, msg: LPCWSTR) {
    log::error!("FatalAppExit: {}", from_wide(msg));
    pr::exit_process(255)
}

mod beep;

pub unsafe extern "win64" fn Beep(frequency: u32, duration: u32) -> BOOL {
    beep::beep(frequency, duration)
}

pub unsafe extern "win64" fn MulDiv(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return -1;
    }
    let r = a as i64 * b as i64;
    // Round half away from zero, like Windows.
    let q = if (r < 0) != (c < 0) { (r - (c as i64).abs() / 2 * (c as i64).signum()) / c as i64 } else { (r + c as i64 / 2) / c as i64 };
    if q > i32::MAX as i64 || q < i32::MIN as i64 {
        -1
    } else {
        q as i32
    }
}

// ---------------------------------------------------------------------------
// FormatMessage
// ---------------------------------------------------------------------------

const FORMAT_MESSAGE_ALLOCATE_BUFFER: u32 = 0x100;
const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x200;
const FORMAT_MESSAGE_FROM_STRING: u32 = 0x400;
const FORMAT_MESSAGE_FROM_HMODULE: u32 = 0x800;
const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x1000;
const FORMAT_MESSAGE_ARGUMENT_ARRAY: u32 = 0x2000;

pub fn system_message(code: u32) -> Option<&'static str> {
    let code = if code & 0xFFFF_0000 == 0x8007_0000 { code & 0xFFFF } else { code };
    Some(match code {
        0 => "The operation completed successfully.",
        1 => "Incorrect function.",
        2 => "The system cannot find the file specified.",
        3 => "The system cannot find the path specified.",
        4 => "The system cannot open the file.",
        5 => "Access is denied.",
        6 => "The handle is invalid.",
        8 => "Not enough memory resources are available to process this command.",
        13 => "The data is invalid.",
        14 => "Not enough memory resources are available to complete this operation.",
        18 => "There are no more files.",
        32 => "The process cannot access the file because it is being used by another process.",
        38 => "Reached the end of the file.",
        50 => "The request is not supported.",
        80 => "The file exists.",
        87 => "The parameter is incorrect.",
        109 => "The pipe has been ended.",
        112 => "There is not enough space on the disk.",
        120 => "This function is not supported on this system.",
        122 => "The data area passed to a system call is too small.",
        123 => "The filename, directory name, or volume label syntax is incorrect.",
        126 => "The specified module could not be found.",
        127 => "The specified procedure could not be found.",
        183 => "Cannot create a file when that file already exists.",
        203 => "The system could not find the environment option that was entered.",
        234 => "More data is available.",
        259 => "No more data is available.",
        487 => "Attempt to access invalid address.",
        995 => "The I/O operation has been aborted because of either a thread exit or an application request.",
        996 => "Overlapped I/O event is not in a signaled state.",
        997 => "Overlapped I/O operation is in progress.",
        998 => "Invalid access to memory location.",
        1114 => "A dynamic link library (DLL) initialization routine failed.",
        1168 => "Element not found.",
        1460 => "This operation returned because the timeout period expired.",
        _ => return None,
    })
}

/// Expand `%1`..`%99`, `%n`, `%%`, `%0` etc. `arg(i)` returns argument *i* (1-based) as raw u64.
unsafe fn format_inserts(fmt: &str, ignore: bool, wide_args: bool, arg: &mut dyn FnMut(usize) -> u64) -> String {
    if ignore {
        return fmt.to_string();
    }
    let c: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] != '%' || i + 1 >= c.len() {
            out.push(c[i]);
            i += 1;
            continue;
        }
        let n = c[i + 1];
        match n {
            '0' => break,
            'n' => {
                out.push_str("\r\n");
                i += 2;
            }
            '%' | '.' | '!' | ' ' => {
                out.push(n);
                i += 2;
            }
            't' => {
                out.push('\t');
                i += 2;
            }
            d if d.is_ascii_digit() => {
                let mut j = i + 1;
                let mut idx = 0usize;
                while j < c.len() && c[j].is_ascii_digit() && j < i + 3 {
                    idx = idx * 10 + c[j].to_digit(10).unwrap() as usize;
                    j += 1;
                }
                let mut spec = String::from("s");
                if j < c.len() && c[j] == '!' {
                    if let Some(end) = c[j + 1..].iter().position(|&x| x == '!') {
                        spec = c[j + 1..j + 1 + end].iter().collect();
                        j += end + 2;
                    }
                }
                let v = arg(idx);
                let conv = spec.trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == '-' || ch == '.' || ch == '#');
                let conv = conv.trim_start_matches(['l', 'h', 'I', '6', '4', 'w']);
                match conv.chars().next().unwrap_or('s') {
                    's' if wide_args => out.push_str(&from_wide(v as *const u16)),
                    's' => out.push_str(&from_ansi(v as *const u8)),
                    'S' if wide_args => out.push_str(&from_ansi(v as *const u8)),
                    'S' => out.push_str(&from_wide(v as *const u16)),
                    'd' | 'i' => out.push_str(&(v as i32).to_string()),
                    'u' => out.push_str(&(v as u32).to_string()),
                    'x' => out.push_str(&format!("{:x}", v as u32)),
                    'X' => out.push_str(&format!("{:X}", v as u32)),
                    'p' => out.push_str(&format!("{:016X}", v)),
                    'c' => out.push(char::from_u32(v as u32).unwrap_or('?')),
                    _ => out.push_str(&format!("{v}")),
                }
                i = j;
            }
            other => {
                out.push(other);
                i += 2;
            }
        }
    }
    out
}

/// Search one `MESSAGE_RESOURCE_DATA` blob for message `id`.
///
/// Parses the Windows `MESSAGE_RESOURCE_DATA` / `MESSAGE_RESOURCE_BLOCK` /
/// `MESSAGE_RESOURCE_ENTRY` binary format (`winnt.h`), supporting both Unicode
/// (`MESSAGE_RESOURCE_UNICODE = 0x0001`) and ANSI entries.
unsafe fn search_message_table(data: *const u8, total_len: usize, id: u32) -> Option<String> {
    const MESSAGE_RESOURCE_UNICODE: u16 = 0x0001;
    if data.is_null() || total_len < 4 {
        return None;
    }
    let num_blocks = std::ptr::read_unaligned(data as *const u32) as usize;
    let header_end = 4usize.checked_add(num_blocks.checked_mul(12)?)?;
    if header_end > total_len {
        return None;
    }
    for b in 0..num_blocks {
        let blk = data.add(4 + b * 12);
        let low_id = std::ptr::read_unaligned(blk as *const u32);
        let high_id = std::ptr::read_unaligned(blk.add(4) as *const u32);
        let mut off = std::ptr::read_unaligned(blk.add(8) as *const u32) as usize;
        if id < low_id || id > high_id {
            continue;
        }
        let target_idx = id - low_id;
        for idx in 0..=target_idx {
            if off.checked_add(4).is_none_or(|e| e > total_len) {
                break;
            }
            let entry_len = std::ptr::read_unaligned(data.add(off) as *const u16) as usize;
            let entry_flags = std::ptr::read_unaligned(data.add(off + 2) as *const u16);
            if entry_len < 4 || off.checked_add(entry_len).is_none_or(|e| e > total_len) {
                break;
            }
            if idx == target_idx {
                let payload = data.add(off + 4);
                let payload_len = entry_len - 4;
                if (entry_flags & MESSAGE_RESOURCE_UNICODE) != 0 {
                    let max_units = payload_len / 2;
                    let mut units = Vec::with_capacity(max_units);
                    for k in 0..max_units {
                        let u = std::ptr::read_unaligned(payload.add(k * 2) as *const u16);
                        if u == 0 {
                            break;
                        }
                        units.push(u);
                    }
                    return Some(String::from_utf16_lossy(&units));
                } else {
                    let mut bytes = Vec::with_capacity(payload_len);
                    for k in 0..payload_len {
                        let ch = *payload.add(k);
                        if ch == 0 {
                            break;
                        }
                        bytes.push(ch);
                    }
                    return Some(bytes.into_iter().map(|c| c as char).collect());
                }
            }
            off += entry_len;
        }
    }
    None
}

/// Look up message `id` across all `RT_MESSAGETABLE` (resource type 11) resources in a loaded PE module.
unsafe fn lookup_module_message(source: *const c_void, id: u32, lang: u32) -> Result<String, u32> {
    const RT_MESSAGETABLE: u16 = 11;
    let hmod: HMODULE = if source.is_null() {
        match crate::try_loader().and_then(|l| l.get_module_handle(None)) {
            Some(base) if base != 0 => base as HMODULE,
            _ => return Err(err::ERROR_MR_MID_NOT_FOUND),
        }
    } else {
        source as HMODULE
    };
    crate::kernel32::module::visit_resources_of_type(hmod, RT_MESSAGETABLE, lang as u16, |data, total_len| {
        search_message_table(data, total_len, id)
    })?.ok_or(err::ERROR_MR_MID_NOT_FOUND)
}

unsafe fn format_message(flags: u32, source: *const c_void, id: u32, lang: u32, args: *const u64, wide: bool) -> Result<String, u32> {
    let fmt: String = if flags & FORMAT_MESSAGE_FROM_STRING != 0 {
        if source.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if wide {
            from_wide(source as *const u16)
        } else {
            from_ansi(source as *const u8)
        }
    } else if (flags & (FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_FROM_SYSTEM)) != 0 {
        // Per Microsoft Learn (FormatMessage): when both FROM_HMODULE and FROM_SYSTEM
        // are specified, search the module's RT_MESSAGETABLE first and fall back to the
        // system message table if not found.
        let from_mod = if (flags & FORMAT_MESSAGE_FROM_HMODULE) != 0 {
            Some(lookup_module_message(source, id, lang))
        } else {
            None
        };
        match from_mod {
            Some(Ok(m)) => m,
            _ if (flags & FORMAT_MESSAGE_FROM_SYSTEM) != 0 => match system_message(id) {
                Some(m) => format!("{m}\r\n"),
                None => {
                    log::debug!("FormatMessage: no system text for {id:#x}");
                    return Err(err::ERROR_MR_MID_NOT_FOUND);
                }
            },
            Some(Err(e)) => return Err(e),
            None => return Err(err::ERROR_MR_MID_NOT_FOUND),
        }
    } else {
        return Err(err::ERROR_INVALID_PARAMETER);
    };
    let array = flags & FORMAT_MESSAGE_ARGUMENT_ARRAY != 0;
    // Non-array args are a `va_list*`; on Win64 a va_list is a pointer to 8-byte slots.
    let base: *const u64 = if args.is_null() {
        std::ptr::null()
    } else if array {
        args
    } else {
        *(args as *const *const u64)
    };
    let mut get = |i: usize| -> u64 {
        if base.is_null() || i == 0 {
            0
        } else {
            *base.add(i - 1)
        }
    };
    let mut s = format_inserts(&fmt, flags & FORMAT_MESSAGE_IGNORE_INSERTS != 0 || base.is_null(), wide, &mut get);
    let width = flags & 0xFF;
    if width == 0xFF {
        s = s.replace("\r\n", " ");
    }
    Ok(s)
}

pub unsafe extern "win64" fn FormatMessageW(flags: u32, source: *const c_void, id: u32, lang: u32, buf: LPWSTR, size: u32, args: *const u64) -> u32 {
    let s = match format_message(flags, source, id, lang, args, true) {
        Ok(s) => s,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    let w = to_wide_z(&s);
    if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
        let p = crate::heap::alloc(w.len().max(size as usize) * 2, true) as *mut u16;
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        *(buf as *mut *mut u16) = p;
        return w.len() as u32 - 1;
    }
    if w.len() > size as usize {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len());
    w.len() as u32 - 1
}

pub unsafe extern "win64" fn FormatMessageA(flags: u32, source: *const c_void, id: u32, lang: u32, buf: LPSTR, size: u32, args: *const u64) -> u32 {
    let s = match format_message(flags, source, id, lang, args, false) {
        Ok(s) => s,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    let n = s.len();
    if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
        let p = crate::heap::alloc((n + 1).max(size as usize), true) as *mut u8;
        std::ptr::copy_nonoverlapping(s.as_ptr(), p, n);
        *(buf as *mut *mut u8) = p;
        return n as u32;
    }
    if n + 1 > size as usize {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    write_ansi_buf(&s, buf, size as usize);
    n as u32
}

// ---------------------------------------------------------------------------
// Misc
// ---------------------------------------------------------------------------

// Atom semantics adapted from Wine 12.0-rc2, dlls/kernel32/atom.c
// (Copyright 1993, 1994, 1995 Alexandre Julliard, LGPL-2.1-or-later).
// Keep local atoms separate from the global table shared with user32. As
// elsewhere in this runtime, "global" is scoped to one guest process.
const FIRST_STRING_ATOM: u16 = 0xc000;
const MAX_ATOM_LEN: usize = 255;

struct AtomTable {
    by_name: std::collections::HashMap<Vec<u16>, u16>,
    // Preserve the spelling supplied by the first caller, including raw WCHARs.
    by_atom: std::collections::HashMap<u16, (Vec<u16>, u32)>,
    next_atom: u16,
}

impl AtomTable {
    fn new(entries: u32) -> Self {
        // InitAtomTable's argument is a hash size hint, not a limit on atom IDs.
        let capacity = if (4..=511).contains(&entries) { entries as usize } else { 37 };
        Self {
            by_name: std::collections::HashMap::with_capacity(capacity),
            by_atom: std::collections::HashMap::with_capacity(capacity),
            next_atom: FIRST_STRING_ATOM,
        }
    }

    fn key(name: &[u16]) -> Vec<u16> {
        name.iter().copied().map(wupper).collect()
    }

    fn lookup(&mut self, name: &[u16], add: bool) -> Result<u16, u32> {
        if name.is_empty() || name.len() > MAX_ATOM_LEN {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if let Some(digits) = name.strip_prefix(&[b'#' as u16]) {
            if !digits.is_empty() && digits.iter().all(|u| (48..=57).contains(u)) {
                let mut number = 0u32;
                for &digit in digits {
                    number = number * 10 + u32::from(digit - 48);
                    if number >= u32::from(FIRST_STRING_ATOM) {
                        return Err(err::ERROR_INVALID_PARAMETER);
                    }
                }
                return if number == 0 { Err(err::ERROR_INVALID_PARAMETER) } else { Ok(number as u16) };
            }
        }
        let key = Self::key(name);
        if let Some(&atom) = self.by_name.get(&key) {
            if add {
                let (_, count) = self.by_atom.get_mut(&atom).unwrap();
                *count = count.checked_add(1).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
            }
            return Ok(atom);
        }
        if !add {
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        for _ in FIRST_STRING_ATOM..=u16::MAX {
            let atom = self.next_atom;
            self.next_atom = atom.checked_add(1).unwrap_or(FIRST_STRING_ATOM);
            if let std::collections::hash_map::Entry::Vacant(entry) = self.by_atom.entry(atom) {
                self.by_name.insert(key, atom);
                entry.insert((name.to_vec(), 1));
                return Ok(atom);
            }
        }
        Err(err::ERROR_NOT_ENOUGH_MEMORY)
    }
}

fn global_atom_table() -> &'static std::sync::Mutex<AtomTable> {
    static ATOMS: OnceLock<std::sync::Mutex<AtomTable>> = OnceLock::new();
    ATOMS.get_or_init(|| std::sync::Mutex::new(AtomTable::new(0)))
}

fn local_atom_table(entries: u32) -> &'static std::sync::Mutex<AtomTable> {
    static ATOMS: OnceLock<std::sync::Mutex<AtomTable>> = OnceLock::new();
    ATOMS.get_or_init(|| std::sync::Mutex::new(AtomTable::new(entries)))
}

fn atom_table(global: bool) -> &'static std::sync::Mutex<AtomTable> {
    if global { global_atom_table() } else { local_atom_table(0) }
}

// The native atom APIs take counted UTF-16 names. Share the Win32 global
// table without converting to UTF-8, appending a NUL or changing LastError.
pub(crate) fn global_lookup_units(name: &[u16], add: bool) -> Result<u16, u32> {
    crate::thread::defer_lock(global_atom_table()).lookup(name, add)
}

pub(crate) fn global_atom_info(atom: u16) -> Option<(Vec<u16>, u32)> {
    crate::thread::defer_lock(global_atom_table()).by_atom.get(&atom).cloned()
}

pub(crate) fn global_add_atom(s: &str) -> u16 {
    global_lookup_units(&to_wide(s), true).unwrap_or_else(|e| {
        set_err(e);
        0
    })
}

pub(crate) fn global_find_atom(s: &str) -> Option<u16> {
    global_lookup_units(&to_wide(s), false).ok()
}

unsafe fn atom_arg(input: usize, wide: bool, add: bool, global: bool) -> u16 {
    if input <= 0xffff {
        if input >= usize::from(FIRST_STRING_ATOM) {
            set_err(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
        return input as u16;
    }
    let name = if wide {
        read_wide_units_z(input as LPCWSTR, MAX_ATOM_LEN + 1)
    } else {
        // CP_ACP is UTF-8. The limit applies after converting to UTF-16.
        to_wide(&read_ansi_z(input as LPCSTR, 3 * MAX_ATOM_LEN + 1))
    };
    let result = crate::thread::defer_lock(atom_table(global)).lookup(&name, add);
    result.unwrap_or_else(|e| {
        set_err(e);
        0
    })
}

pub unsafe extern "win64" fn InitAtomTable(entries: u32) -> BOOL {
    local_atom_table(entries);
    TRUE
}
pub unsafe extern "win64" fn AddAtomW(s: LPCWSTR) -> u16 {
    atom_arg(s as usize, true, true, false)
}
pub unsafe extern "win64" fn AddAtomA(s: LPCSTR) -> u16 {
    atom_arg(s as usize, false, true, false)
}
pub unsafe extern "win64" fn FindAtomW(s: LPCWSTR) -> u16 {
    atom_arg(s as usize, true, false, false)
}
pub unsafe extern "win64" fn FindAtomA(s: LPCSTR) -> u16 {
    atom_arg(s as usize, false, false, false)
}
pub unsafe extern "win64" fn GlobalAddAtomW(s: LPCWSTR) -> u16 {
    atom_arg(s as usize, true, true, true)
}
pub unsafe extern "win64" fn GlobalAddAtomA(s: LPCSTR) -> u16 {
    atom_arg(s as usize, false, true, true)
}
pub unsafe extern "win64" fn GlobalFindAtomW(s: LPCWSTR) -> u16 {
    atom_arg(s as usize, true, false, true)
}
pub unsafe extern "win64" fn GlobalFindAtomA(s: LPCSTR) -> u16 {
    atom_arg(s as usize, false, false, true)
}

fn delete_atom(atom: u16, global: bool) -> u16 {
    if atom < FIRST_STRING_ATOM {
        return 0;
    }
    let mut table = crate::thread::defer_lock(atom_table(global));
    let Some((_, count)) = table.by_atom.get_mut(&atom) else {
        set_err(err::ERROR_INVALID_HANDLE);
        return atom;
    };
    *count -= 1;
    if *count == 0 {
        let (name, _) = table.by_atom.remove(&atom).unwrap();
        table.by_name.remove(&AtomTable::key(&name));
    }
    0
}

pub unsafe extern "win64" fn DeleteAtom(atom: u16) -> u16 {
    delete_atom(atom, false)
}
pub unsafe extern "win64" fn GlobalDeleteAtom(atom: u16) -> u16 {
    delete_atom(atom, true)
}

unsafe fn atom_name(atom: u16, buf: *mut u8, count: i32, wide: bool, global: bool) -> u32 {
    if count <= 0 {
        set_err(err::ERROR_MORE_DATA);
        return 0;
    }
    if atom == 0 || buf.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let name = if atom < FIRST_STRING_ATOM {
        to_wide(&format!("#{atom}"))
    } else {
        let table = crate::thread::defer_lock(atom_table(global));
        let Some((name, _)) = table.by_atom.get(&atom) else {
            set_err(err::ERROR_INVALID_HANDLE);
            return 0;
        };
        name.clone()
    };
    let count = count as usize;
    if !wide {
        let (truncated, n) = write_ansi_trunc(&String::from_utf16_lossy(&name), buf, count);
        if truncated {
            set_err(err::ERROR_MORE_DATA);
            if global {
                return 0;
            }
        }
        return n as u32;
    }
    // GlobalGetAtomNameW fills the entire buffer, omitting the terminator
    // for an exact fit. Local GetAtomNameW always reserves space for it.
    let n = name.len().min(if global { count } else { count - 1 });
    std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), buf, n * 2);
    if n < count {
        buf.cast::<u16>().add(n).write_unaligned(0);
    }
    if global && n < name.len() {
        set_err(err::ERROR_MORE_DATA);
    } else if !global && n == 0 {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    n as u32
}

pub unsafe extern "win64" fn GetAtomNameW(atom: u16, buf: LPWSTR, count: i32) -> u32 {
    atom_name(atom, buf.cast(), count, true, false)
}
pub unsafe extern "win64" fn GetAtomNameA(atom: u16, buf: LPSTR, count: i32) -> u32 {
    atom_name(atom, buf, count, false, false)
}
pub unsafe extern "win64" fn GlobalGetAtomNameW(atom: u16, buf: LPWSTR, count: i32) -> u32 {
    atom_name(atom, buf.cast(), count, true, true)
}
pub unsafe extern "win64" fn GlobalGetAtomNameA(atom: u16, buf: LPSTR, count: i32) -> u32 {
    atom_name(atom, buf, count, false, true)
}

// @exports GetProcessMemoryInfo
pub use self::K32GetProcessMemoryInfo as GetProcessMemoryInfo;

// Wine 12.0-rc2 dlls/kernelbase/loader.c, IsApiSetImplemented (LGPL-2.1-or-later).
// Copyright 1993 Robert J. Amstadt, 2006 Mike McCormack, 1995/2003/2019 Alexandre Julliard.
// Presence requires the exact extensionless contract and a nonempty host entry.
// Loader fallback aliases and ordinary DLL names have different semantics.
pub unsafe extern "win64" fn IsApiSetImplemented(contract: LPCSTR) -> BOOL {
    use crate::misc::apisetschema::{query_namespace_v6, schema_v6_bytes};
    let bytes = crate::strings::read_ansi_bytes_z(contract, 32768);
    if !bytes.is_ascii() || bytes.len() == 32768 {
        return FALSE;
    }
    let units: Vec<u16> = bytes.into_iter().map(u16::from).collect();
    matches!(query_namespace_v6(schema_v6_bytes(), &units, true), Ok((true, Some(_)))) as BOOL
}

pub unsafe extern "win64" fn QuirkIsEnabled(_quirk: *const c_void) -> BOOL {
    FALSE
}

// Wine 12.0-rc2 dlls/kernelbase/sync.c, GetSystemTimes.
// Copyright 1998 Alexandre Julliard. LGPL-2.1-or-later.
// Aggregate the same logical processors as the guest performance query.
// The per-CPU kernel counter already includes the idle interval.
fn system_times_totals(times: &[super::time::ProcessorTimes]) -> Option<(u64, u64, u64)> {
    let mut total = times.iter();
    let first = total.next()?;
    total.try_fold((first.idle, first.kernel, first.user), |(i, k, u), cpu| {
        Some((i.checked_add(cpu.idle)?, k.checked_add(cpu.kernel)?, u.checked_add(cpu.user)?))
    })
}

pub unsafe extern "win64" fn GetSystemTimes(idle: *mut FILETIME, kernel: *mut FILETIME, user: *mut FILETIME) -> BOOL {
    let Some((i, k, u)) = super::time::processor_times_100ns().as_deref().and_then(system_times_totals) else {
        set_err(err::ERROR_GEN_FAILURE);
        return FALSE;
    };
    for (p, v) in [(idle, i), (kernel, k), (user, u)] {
        if !p.is_null() {
            p.write_unaligned(FILETIME::from_u64(v));
        }
    }
    TRUE
}

// Wine 12.0-rc2 dlls/kernelbase/version.c, attribution in process/appmodel.rs.
// The loader runs unpackaged desktop PEs. Identity queries report that fact
// without changing the caller's buffers, sizes or last error.
pub(super) const APPMODEL_ERROR_NO_PACKAGE: i32 = 15700;
const APPMODEL_ERROR_NO_APPLICATION: i32 = 15703;

pub unsafe extern "win64" fn GetCurrentApplicationUserModelId(_len: *mut u32, _id: LPWSTR) -> i32 {
    APPMODEL_ERROR_NO_APPLICATION
}

pub unsafe extern "win64" fn GetCurrentPackageId(_len: *mut u32, _buf: *mut u8) -> i32 {
    APPMODEL_ERROR_NO_PACKAGE
}

pub unsafe extern "win64" fn GetCurrentPackageFullName(_len: *mut u32, _buf: LPWSTR) -> i32 {
    APPMODEL_ERROR_NO_PACKAGE
}

pub unsafe extern "win64" fn GetCurrentPackageFamilyName(_len: *mut u32, _buf: LPWSTR) -> i32 {
    APPMODEL_ERROR_NO_PACKAGE
}

pub unsafe extern "win64" fn GetCurrentPackageInfo(
    _flags: u32,
    _len: *mut u32,
    _buf: *mut u8,
    _count: *mut u32,
) -> i32 {
    APPMODEL_ERROR_NO_PACKAGE
}

pub unsafe extern "win64" fn GetCurrentPackagePath(_len: *mut u32, _path: LPWSTR) -> i32 {
    APPMODEL_ERROR_NO_PACKAGE
}

fn process_package_status(process: HANDLE) -> i32 {
    if is_self(process) || handles::get_as::<ChildProcessObj>(process).is_some() {
        APPMODEL_ERROR_NO_PACKAGE
    } else {
        err::ERROR_INVALID_HANDLE as i32
    }
}

pub unsafe extern "win64" fn GetPackageFamilyName(process: HANDLE, _len: *mut u32, _buf: LPWSTR) -> i32 {
    process_package_status(process)
}

pub unsafe extern "win64" fn GetPackageFullName(process: HANDLE, _len: *mut u32, _buf: LPWSTR) -> i32 {
    process_package_status(process)
}

pub unsafe extern "win64" fn GetPackagePathByFullName(name: LPCWSTR, len: *mut u32, _path: LPWSTR) -> i32 {
    if name.is_null() || len.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    APPMODEL_ERROR_NO_PACKAGE
}

pub unsafe extern "win64" fn GetPackagesByPackageFamily(
    family: LPCWSTR,
    count: *mut u32,
    _names: *mut LPWSTR,
    length: *mut u32,
    _buffer: LPWSTR,
) -> i32 {
    if count.is_null()
        || length.is_null()
        || !appmodel::valid_family(&read_wide_units_z(family, 65))
    {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    // No MSIX packages are registered in the guest. Neither output array has
    // any entries, and the backing buffer requires no terminator in this case.
    count.write_unaligned(0);
    length.write_unaligned(0);
    0
}

pub unsafe extern "win64" fn PackageIdFromFullName(
    full_name: LPCWSTR,
    flags: u32,
    length: *mut u32,
    output: *mut u8,
) -> i32 {
    appmodel::id_from_name(full_name, flags, length, output)
}

pub unsafe extern "win64" fn PackageFullNameFromId(
    id: *const PackageId,
    length: *mut u32,
    output: LPWSTR,
) -> i32 {
    appmodel::name_from_id(id, length, output)
}

// Wine 12.0-rc2 dlls/kernel32/kernel32.spec imports these from kernelbase.
// Use the same guest registry as wer.dll for registrations and reports.
pub unsafe extern "win64" fn WerGetFlags(process: HANDLE, flags: *mut u32) -> HRESULT {
    crate::misc::wer::WerGetFlags(process, flags)
}
pub unsafe extern "win64" fn WerSetFlags(flags: u32) -> HRESULT {
    crate::misc::wer::WerSetFlags(flags)
}
pub unsafe extern "win64" fn WerRegisterCustomMetadata(key: LPCWSTR, value: LPCWSTR) -> HRESULT {
    crate::misc::wer::WerRegisterCustomMetadata(key, value)
}
pub unsafe extern "win64" fn WerUnregisterCustomMetadata(key: LPCWSTR) -> HRESULT {
    crate::misc::wer::WerUnregisterCustomMetadata(key)
}
pub unsafe extern "win64" fn WerRegisterFile(file: LPCWSTR, kind: u32, flags: u32) -> HRESULT {
    crate::misc::wer::WerRegisterFile(file, kind, flags)
}
pub unsafe extern "win64" fn WerUnregisterFile(file: LPCWSTR) -> HRESULT {
    crate::misc::wer::WerUnregisterFile(file)
}
pub unsafe extern "win64" fn WerRegisterMemoryBlock(address: LPVOID, size: u32) -> HRESULT {
    crate::misc::wer::WerRegisterMemoryBlock(address, size)
}
pub unsafe extern "win64" fn WerUnregisterMemoryBlock(address: LPVOID) -> HRESULT {
    crate::misc::wer::WerUnregisterMemoryBlock(address)
}
pub unsafe extern "win64" fn WerRegisterRuntimeExceptionModule(file: LPCWSTR, context: LPVOID) -> HRESULT {
    crate::misc::wer::WerRegisterRuntimeExceptionModule(file, context)
}
pub unsafe extern "win64" fn WerUnregisterRuntimeExceptionModule(file: LPCWSTR, context: LPVOID) -> HRESULT {
    crate::misc::wer::WerUnregisterRuntimeExceptionModule(file, context)
}

// Wine 12.0-rc2 kernel32/kernelbase specs and include/winbase.h define
// the ABI. The registration and sizing rules follow Microsoft Learn's
// RegisterApplicationRestart and GetApplicationRestartSettings contracts.
// Store settings for the guest instance only. There is no host relaunch.
struct RestartRegistration {
    command: Vec<u16>, // Includes the NUL, even for a registration without arguments.
    flags: u32,
}

static RESTART_SETTINGS: std::sync::Mutex<Option<Arc<RestartRegistration>>> =
    std::sync::Mutex::new(None);

pub unsafe extern "win64" fn RegisterApplicationRestart(command: LPCWSTR, flags: u32) -> HRESULT {
    const RESTART_MAX_CMD_LINE: usize = 1024;
    const RESTART_FLAGS: u32 = 1 | 2 | 4 | 8; // NO_CRASH, NO_HANG, NO_PATCH, NO_REBOOT
    if flags & !RESTART_FLAGS != 0 {
        return E_INVALIDARG;
    }
    let mut command = read_wide_units_z(command, RESTART_MAX_CMD_LINE + 1);
    if command.len() > RESTART_MAX_CMD_LINE {
        return E_INVALIDARG;
    }
    command.push(0);
    let registration = Arc::new(RestartRegistration { command, flags });
    *crate::thread::defer_lock(&RESTART_SETTINGS) = Some(registration);
    S_OK
}

pub unsafe extern "win64" fn GetApplicationRestartSettings(
    process: HANDLE,
    command: LPWSTR,
    size: *mut u32,
    flags: *mut u32,
) -> HRESULT {
    if !is_self(process) || size.is_null() {
        return E_INVALIDARG;
    }
    let capacity = size.read_unaligned();
    if command.is_null() && capacity != 0 {
        return E_INVALIDARG;
    }
    // Keep one consistent snapshot and release the lock before any guest writes.
    let registration = crate::thread::defer_lock(&RESTART_SETTINGS).clone();
    let Some(registration) = registration else {
        return (0x8007_0000 | err::ERROR_NOT_FOUND) as HRESULT;
    };
    let required = registration.command.len() as u32;
    size.write_unaligned(required);
    // A NULL buffer and zero input length is a successful sizing query.
    if !command.is_null() {
        if capacity < required {
            return (0x8007_0000 | err::ERROR_INSUFFICIENT_BUFFER) as HRESULT;
        }
        std::ptr::copy_nonoverlapping(
            registration.command.as_ptr().cast::<u8>(),
            command.cast(),
            required as usize * 2,
        );
    }
    if !flags.is_null() {
        flags.write_unaligned(registration.flags);
    }
    S_OK
}

pub unsafe extern "win64" fn UnregisterApplicationRestart() -> HRESULT {
    *crate::thread::defer_lock(&RESTART_SETTINGS) = None;
    S_OK
}

const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
const ES_AWAYMODE_REQUIRED: u32 = 0x0000_0040;
const ES_CONTINUOUS: u32 = 0x8000_0000;
const ES_ACTIVE_MASK: u32 = ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED | ES_AWAYMODE_REQUIRED;
const ES_VALID_MASK: u32 = ES_ACTIVE_MASK | ES_CONTINUOUS;

fn thread_execution_states() -> &'static std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, u32>> {
    static STATES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, u32>>> =
        std::sync::OnceLock::new();
    STATES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

struct ExecStateThreadGuard(std::thread::ThreadId);

impl Drop for ExecStateThreadGuard {
    fn drop(&mut self) {
        thread_execution_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

thread_local! {
    static EXEC_STATE_THREAD_GUARD: std::cell::RefCell<Option<ExecStateThreadGuard>> =
        const { std::cell::RefCell::new(None) };
}

/// Remove the calling thread's continuous execution-state requirements on exit.
pub(crate) fn clear_current_thread_execution_state() {
    let tid = std::thread::current().id();
    thread_execution_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&tid);
}

/// Aggregate active continuous execution-state flags across all live threads
/// (used by `powrprof::CallNtPowerInformation(SystemExecutionState)`).
pub(crate) fn current_system_execution_state() -> u32 {
    thread_execution_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .fold(power::execution_state(), |acc, &v| acc | (v & ES_ACTIVE_MASK))
}

pub unsafe extern "win64" fn SetThreadExecutionState(f: u32) -> u32 {
    // SetThreadExecutionState rejects ES_USER_PRESENT and transient away
    // mode requests before touching any continuous thread requirements.
    if f & !ES_VALID_MASK != 0 || (f & ES_AWAYMODE_REQUIRED != 0 && f & ES_CONTINUOUS == 0) {
        return 0;
    }
    let tid = std::thread::current().id();
    let mut states = thread_execution_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = states.get(&tid).copied().unwrap_or(ES_CONTINUOUS);
    if (f & ES_CONTINUOUS) != 0 {
        let next = f & ES_VALID_MASK;
        if (next & ES_ACTIVE_MASK) == 0 {
            states.remove(&tid);
        } else {
            states.insert(tid, next);
            EXEC_STATE_THREAD_GUARD.with(|cell| {
                let mut g = cell.borrow_mut();
                if g.is_none() {
                    *g = Some(ExecStateThreadGuard(tid));
                }
            });
        }
    }
    prev
}

pub unsafe extern "win64" fn GetSystemPowerStatus(out: *mut u8) -> BOOL {
    // AC online, no battery info.
    *out = 1;
    *out.add(1) = 128;
    *out.add(2) = 255;
    *out.add(3) = 0;
    (out.add(4) as *mut u32).write_unaligned(u32::MAX);
    (out.add(8) as *mut u32).write_unaligned(u32::MAX);
    TRUE
}

pub unsafe extern "win64" fn DebugActiveProcess(_pid: u32) -> BOOL {
    set_err(err::ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn DebugActiveProcessStop(_pid: u32) -> BOOL {
    TRUE
}

unsafe fn get_binary_type(name: &str, binary_type: *mut u32) -> BOOL {
    match binary_type::for_name(name) {
        Ok(kind) => {
            binary_type.write_unaligned(kind);
            TRUE
        }
        Err(error) => {
            set_err(error);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetBinaryTypeW(app_name: LPCWSTR, binary_type: *mut u32) -> BOOL {
    if app_name.is_null() || binary_type.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name = read_wide_units_z(app_name, 32768);
    if name.len() == 32768 {
        set_err(206); // ERROR_FILENAME_EXCED_RANGE
        return FALSE;
    }
    let Ok(name) = String::from_utf16(&name) else {
        set_err(err::ERROR_NO_UNICODE_TRANSLATION);
        return FALSE;
    };
    get_binary_type(&name, binary_type)
}

// Wine 12.0-rc2 dlls/kernel32/kernel32.spec binds the unsuffixed name to A.
// @exports GetBinaryType
pub use self::GetBinaryTypeA as GetBinaryType;

pub unsafe extern "win64" fn GetBinaryTypeA(app_name: LPCSTR, binary_type: *mut u32) -> BOOL {
    if app_name.is_null() || binary_type.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // The ANSI variant converts through TEB.StaticUnicodeBuffer[261].
    // CP_UTF8 takes at most three input bytes per UTF-16 code unit.
    let bytes = read_ansi_bytes_z(app_name, 3 * 260 + 1);
    let name = String::from_utf8_lossy(&bytes);
    if name.encode_utf16().count() > 260 {
        set_err(err::ERROR_MORE_DATA);
        return FALSE;
    }
    get_binary_type(&name, binary_type)
}

const SHUTDOWN_NORETRY: u32 = 0x0000_0001;
/// Packed `(flags << 32) | level`; Windows default level is `0x280`, flags `0`.
static SHUTDOWN_PARAMS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0x0280);

// BaseSrvSetProcessShutdownParam, AMD64 26100.268 RVA 6770. Only the
// flag word is checked. The documented level ranges are conventions.
pub(crate) fn shutdown_parameters(level: u32, flags: u32) -> Result<u64, NTSTATUS> {
    if flags & !SHUTDOWN_NORETRY != 0 {
        return Err(0xc000_02ebu32 as NTSTATUS); // STATUS_SYSTEM_SHUTDOWN
    }
    Ok((u64::from(flags) << 32) | u64::from(level))
}

pub(crate) fn store_shutdown_parameters(packed: u64) {
    SHUTDOWN_PARAMS.store(packed, Ordering::Relaxed);
}

pub unsafe extern "win64" fn SetProcessShutdownParameters(level: u32, flags: u32) -> BOOL {
    match shutdown_parameters(level, flags) {
        Ok(packed) => {
            store_shutdown_parameters(packed);
            TRUE
        }
        Err(status) => {
            set_err(crate::ntdll::ntstatus_to_win32(status as u32));
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetProcessShutdownParameters(
    level: *mut u32,
    flags: *mut u32,
) -> BOOL {
    if level.is_null() || flags.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let packed = SHUTDOWN_PARAMS.load(Ordering::Relaxed);
    std::ptr::write_unaligned(level, (packed & 0xFFFF_FFFF) as u32);
    std::ptr::write_unaligned(flags, (packed >> 32) as u32);
    TRUE
}

/// `kernel32!AddVectoredExceptionHandler` Win64 export accepting nullable guest handler pointers.
pub unsafe extern "win64" fn AddVectoredExceptionHandler(
    first: u32,
    h: Option<crate::unwind::VectoredHandler>,
) -> *mut c_void {
    crate::unwind::add_vectored_exception_handler(first, h)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn unhandled_filter_reads_unaligned_guest_table_record_and_context() {
        use std::mem::size_of;
        type Pointers = [*mut c_void; 2];
        const LEN: usize = size_of::<Pointers>()
            + size_of::<unwind::ExceptionRecord>()
            + size_of::<unwind::Context>();
        #[repr(align(16))]
        struct Aligned([u8; LEN + 2]);
        // A zero RIP ends the diagnostic walk before any guest stack read.
        let mut bytes = Aligned([0; LEN + 2]);
        unsafe {
            let start = bytes.0.as_mut_ptr().add(1);
            let table = start.cast::<Pointers>();
            let record = start.add(size_of::<Pointers>());
            let context = record.add(size_of::<unwind::ExceptionRecord>());
            let pair = [record.cast::<c_void>(), context.cast::<c_void>()];
            table.write_unaligned(pair);

            let old = SetUnhandledExceptionFilter(std::ptr::null_mut());
            let result = UnhandledExceptionFilter(table);
            let replaced = SetUnhandledExceptionFilter(old);
            assert!(replaced.is_null());
            assert_eq!(result, 1);
            assert_eq!(table.read_unaligned(), pair);
            assert!(bytes.0[1 + size_of::<Pointers>()..].iter().all(|&v| v == 0));
        }
    }

    #[test]
    fn guest_process_flags_and_session_use_local_metadata() {
        let flags: unsafe extern "win64" fn(u32) -> u32 = GetProcessFlags;
        let session: unsafe extern "win64" fn(u32, *mut u32) -> BOOL = ProcessIdToSessionId;
        assert_eq!(crate::lookup("kernel32.dll", "GetProcessFlags"), Some(flags as *const ()));
        for dll in ["kernel32.dll", "kernelbase.dll"] {
            assert_eq!(crate::lookup(dll, "ProcessIdToSessionId"), Some(session as *const ()));
        }
        assert_eq!(process_flags(2, false, false), 0);
        assert_eq!(process_flags(3, false, false), 0x20);
        assert_eq!(process_flags(2, true, false), 0x40);
        assert_eq!(process_flags(2, false, true), 1);
        assert_eq!(process_flags(3, true, true), 0x61);
        unsafe {
            let saved = GetLastError();
            SetLastError(0x4567_abcd);
            let pid = GetCurrentProcessId();
            assert_eq!(flags(0), flags(pid));
            assert_eq!(flags(u32::MAX), 0);
            assert_eq!(flags(pid) & 0x40 != 0, crate::kernel32::file::AreFileApisANSI() == FALSE);
            let mut data = [0xa5u8; 6];
            let out = data.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(session(pid, out), TRUE);
            assert_eq!(out.read_unaligned(), teb::field::<u32>(teb::peb(), teb::peb_off::SESSION_ID));
            assert_eq!((data[0], data[5]), (0xa5, 0xa5));
            assert_eq!(GetLastError(), 0x4567_abcd);
            assert_eq!(session(pid, std::ptr::null_mut()), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            data.fill(0xa5);
            for invalid in [0, u32::MAX] {
                assert_eq!(session(invalid, out), FALSE);
                assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(data, [0xa5; 6]);
            }
            SetLastError(saved);
        }
    }

    // Wine 12.0-rc2 dlls/kernel32/tests/process.c.
    // Copyright 2002 Eric Pouech, 2006 Dmitry Timoshkov, 2014 Michael Müller.
    // SPDX-License-Identifier: LGPL-2.1-or-later
    #[test]
    fn process_machine_queries_share_guest_architecture_and_validate_outputs() {
        use std::ptr::null_mut;
        let wow: unsafe extern "win64" fn(HANDLE, *mut BOOL) -> BOOL = IsWow64Process;
        let machines: unsafe extern "win64" fn(HANDLE, *mut u16, *mut u16) -> BOOL = IsWow64Process2;
        let info: unsafe extern "win64" fn(HANDLE, u32, *mut c_void, u32) -> BOOL = GetProcessInformation;
        for dll in ["kernel32.dll", "kernelbase.dll"] {
            assert_eq!(crate::lookup(dll, "IsWow64Process"), Some(wow as *const ()));
            assert_eq!(crate::lookup(dll, "IsWow64Process2"), Some(machines as *const ()));
            assert_eq!(crate::lookup(dll, "GetProcessInformation"), Some(info as *const ()));
            assert_eq!(crate::lookup(dll, "GetProcessVersion"), Some(GetProcessVersion as *const ()));
        }
        unsafe {
            let saved = GetLastError();
            let process = GetCurrentProcess();
            let mut guard = [0xa5u8; 10];
            let out = guard.as_mut_ptr().add(1);
            let machine = out.cast::<u16>();
            let native = out.add(4).cast::<u16>();
            assert_eq!(wow(NULL, out.cast()), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_HANDLE);
            assert_eq!(wow(process, null_mut()), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(machines(NULL, machine, native), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_HANDLE);
            assert_eq!(machines(process, null_mut(), native), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(info(process, 9, null_mut(), 0), FALSE);
            assert_eq!(GetLastError(), err::ERROR_BAD_LENGTH);
            for size in [0, 7, 9, u32::MAX] {
                assert_eq!(info(process, 9, out.cast(), size), FALSE);
                assert_eq!(GetLastError(), err::ERROR_BAD_LENGTH);
            }
            assert_eq!(info(NULL, 9, out.cast(), 8), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_HANDLE);
            assert_eq!(info(process, 0, out.cast(), 8), FALSE);
            assert_eq!(GetLastError(), err::ERROR_BAD_LENGTH);
            assert_eq!(info(process, 10, out.cast(), 8), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetProcessVersion(u32::MAX), 0);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(guard, [0xa5; 10]);

            SetLastError(0x1234_abcd);
            assert_eq!(machines(process, machine, null_mut()), TRUE);
            assert_eq!(machine.read_unaligned(), 0);
            assert_eq!(native.read_unaligned(), 0xa5a5);
            assert_eq!(machines(process, machine, native), TRUE);
            assert_eq!(machine.read_unaligned(), 0);
            assert_eq!(native.read_unaligned(), 0x8664);
            assert_eq!(guard[3], 0xa5);
            assert_eq!(wow(process, out.cast()), TRUE);
            assert_eq!(out.cast::<BOOL>().read_unaligned(), FALSE);
            guard.fill(0xa5);
            assert_eq!(info(process, 0, out.cast(), 4), TRUE);
            assert_eq!(out.cast::<u32>().read_unaligned(), 5);
            assert!(guard[5..].iter().all(|&v| v == 0xa5));
            assert_eq!(info(process, 9, out.cast(), 8), TRUE);
            assert_eq!(guard, [0xa5, 0x64, 0x86, 0, 0, 3, 0, 0, 0, 0xa5]);
            assert_eq!(GetLastError(), 0x1234_abcd);
            SetLastError(saved);
        }
    }

    // Wine 12.0-rc2 dlls/psapi/tests/psapi_main.c, test_GetProcessMemoryInfo.
    // Copyright 2005 Felix Nawothnig, 2012 Dmitry Timoshkov, LGPL-2.1-or-later.
    #[test]
    fn process_memory_info_bounds_both_win64_layouts_and_rejects_foreign_handles() {
        let query: unsafe extern "win64" fn(HANDLE, *mut u8, u32) -> BOOL = K32GetProcessMemoryInfo;
        for (dll, name) in [
            ("kernel32.dll", "K32GetProcessMemoryInfo"),
            ("kernelbase.dll", "K32GetProcessMemoryInfo"),
            ("kernelbase.dll", "GetProcessMemoryInfo"),
            ("psapi.dll", "GetProcessMemoryInfo"),
        ] {
            assert_eq!(crate::lookup(dll, name), Some(query as *const ()), "{dll}!{name}");
        }
        unsafe {
            let saved = GetLastError();
            let process = GetCurrentProcess();
            let mut storage = [0xa5u8; 84];
            let out = storage.as_mut_ptr().add(1);
            assert_eq!(query(NULL, out, 72), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_HANDLE);
            assert_eq!(query(process, out, 71), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(query(process, std::ptr::null_mut(), 72), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            let child = make_test_child_handle(0x7fff_0113, "child.exe");
            assert_eq!(query(child, out, 80), FALSE);
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);
            assert!(handles::close(child));
            assert_eq!(storage, [0xa5; 84]);

            for (capacity, size) in [(72, 72), (79, 72), (80, 80), (u32::MAX, 80)] {
                storage.fill(0xa5);
                SetLastError(0x1357_2468);
                assert_eq!(query(process, out, capacity), TRUE);
                assert_eq!(GetLastError(), 0x1357_2468);
                assert_eq!(out.cast::<u32>().read_unaligned(), size);
                let counter = |off| out.add(off).cast::<u64>().read_unaligned();
                assert!(counter(16) > 0);
                assert!(counter(8) >= counter(16));
                assert!(counter(64) >= counter(56));
                if size == 80 {
                    assert_eq!(counter(72), counter(56));
                }
                assert_eq!(storage[0], 0xa5);
                assert!(storage[1 + size as usize..].iter().all(|&byte| byte == 0xa5));
            }
            SetLastError(saved);
        }
    }

    #[test]
    fn restart_settings_are_local_owned_and_queryable_until_removed() {
        use std::ptr::{null, null_mut};
        struct Restore(Option<Arc<RestartRegistration>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                *crate::thread::defer_lock(&RESTART_SETTINGS) = self.0.take();
            }
        }
        let _restore = Restore(crate::thread::defer_lock(&RESTART_SETTINGS).take());
        let query: unsafe extern "win64" fn(HANDLE, LPWSTR, *mut u32, *mut u32) -> HRESULT =
            GetApplicationRestartSettings;
        for dll in ["kernel32.dll", "kernelbase.dll"] {
            assert_eq!(
                crate::lookup(dll, "GetApplicationRestartSettings"),
                Some(query as *const ())
            );
        }
        assert_eq!(
            crate::lookup("kernel32.dll", "UnregisterApplicationRestart"),
            Some(UnregisterApplicationRestart as *const ())
        );
        unsafe {
            let saved = GetLastError();
            SetLastError(0x5678_abcd);
            let process = GetCurrentProcess();
            let mut words = [0xa5u8; 11];
            let size = words.as_mut_ptr().add(1).cast::<u32>();
            let flags = words.as_mut_ptr().add(6).cast::<u32>();
            size.write_unaligned(0);
            assert_eq!(
                query(process, null_mut(), size, flags),
                0x8007_0490u32 as i32
            );
            assert_eq!(size.read_unaligned(), 0);
            assert_eq!(query(NULL, null_mut(), size, flags), E_INVALIDARG);
            assert_eq!(query(process, null_mut(), null_mut(), flags), E_INVALIDARG);

            let expected = to_wide_z("--restore 雪");
            let mut source = [0x7eu8; 64];
            let command = source.as_mut_ptr().add(1).cast::<u16>();
            for (index, &unit) in expected.iter().enumerate() {
                command.add(index).write_unaligned(unit);
            }
            assert_eq!(RegisterApplicationRestart(command, 9), S_OK);
            source.fill(0);
            assert_eq!(RegisterApplicationRestart(null(), 0x10), E_INVALIDARG);
            assert_eq!(
                RegisterApplicationRestart(to_wide_z(&"x".repeat(1025)).as_ptr(), 0),
                E_INVALIDARG
            );
            assert_eq!(query(process, null_mut(), size, flags), S_OK);
            assert_eq!(size.read_unaligned() as usize, expected.len());
            assert_eq!(flags.read_unaligned(), 9);
            assert_eq!(query(process, null_mut(), size, flags), E_INVALIDARG);

            let mut dest = [0x7eu8; 64];
            let out = dest.as_mut_ptr().add(1).cast::<u16>();
            size.write_unaligned(expected.len() as u32 - 1);
            flags.write_unaligned(0x1234);
            assert_eq!(query(process, out, size, flags), 0x8007_007au32 as i32);
            assert_eq!(dest, [0x7e; 64]);
            assert_eq!(flags.read_unaligned(), 0x1234);
            assert_eq!(size.read_unaligned() as usize, expected.len());
            assert_eq!(query(process, out, size, null_mut()), S_OK);
            assert_eq!(read_wide_slice(out, expected.len()), expected);
            assert_eq!((dest[0], dest[expected.len() * 2 + 1]), (0x7e, 0x7e));
            assert_eq!((words[0], words[5], words[10]), (0xa5, 0xa5, 0xa5));

            assert_eq!(
                RegisterApplicationRestart(to_wide_z(&"x".repeat(1024)).as_ptr(), 15),
                S_OK
            );
            size.write_unaligned(0);
            assert_eq!(query(process, null_mut(), size, null_mut()), S_OK);
            assert_eq!(size.read_unaligned(), 1025);
            assert_eq!(RegisterApplicationRestart(null(), 2), S_OK);
            size.write_unaligned(1);
            assert_eq!(query(process, out, size, flags), S_OK);
            assert_eq!(size.read_unaligned(), 1);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(flags.read_unaligned(), 2);
            assert_eq!(UnregisterApplicationRestart(), S_OK);
            assert_eq!(query(process, out, size, flags), 0x8007_0490u32 as i32);
            assert_eq!(GetLastError(), 0x5678_abcd);
            SetLastError(saved);
        }
    }

    #[test]
    fn package_and_policy_exports_match_win64_signatures() {
        let parse: unsafe extern "win64" fn(LPCWSTR, u32, *mut u32, *mut u8) -> i32 =
            PackageIdFromFullName;
        let format: unsafe extern "win64" fn(*const PackageId, *mut u32, LPWSTR) -> i32 =
            PackageFullNameFromId;
        let list: unsafe extern "win64" fn(LPCWSTR, *mut u32, *mut LPWSTR, *mut u32, LPWSTR) -> i32 =
            GetPackagesByPackageFamily;
        let policy: unsafe extern "win64" fn(HANDLE, *mut u32) -> i32 =
            AppPolicyGetMediaFoundationCodecLoading;
        for dll in ["kernel32.dll", "kernelbase.dll"] {
            for (name, ptr) in [
                ("PackageIdFromFullName", parse as *const ()),
                ("PackageFullNameFromId", format as *const ()),
                ("GetPackagesByPackageFamily", list as *const ()),
                (
                    "AppPolicyGetMediaFoundationCodecLoading",
                    policy as *const (),
                ),
                ("GetPackageFullName", GetPackageFullName as *const ()),
                (
                    "GetPackagePathByFullName",
                    GetPackagePathByFullName as *const (),
                ),
            ] {
                assert_eq!(crate::lookup(dll, name), Some(ptr), "{dll}!{name}");
            }
            // A trivial unpackaged query may have a separate address in
            // each Rust codegen unit. Call both DLL registrations through
            // their Win64 signatures and check the caller-owned fields.
            type Query = unsafe extern "win64" fn(*mut u32, LPWSTR) -> i32;
            type Info = unsafe extern "win64" fn(u32, *mut u32, *mut u8, *mut u32) -> i32;
            let mut length = 2;
            let mut count = 1;
            let mut output = [0x1234u16; 2];
            let queries: [(&str, Query, i32); 4] = [
                ("GetCurrentPackageFamilyName", GetCurrentPackageFamilyName, 15700),
                ("GetCurrentPackageFullName", GetCurrentPackageFullName, 15700),
                ("GetCurrentPackagePath", GetCurrentPackagePath, 15700),
                ("GetCurrentApplicationUserModelId", GetCurrentApplicationUserModelId, 15703),
            ];
            for (name, _typed, expected) in queries {
                let address = crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"));
                let query: Query = unsafe { std::mem::transmute(address) };
                assert_eq!(
                    unsafe { query(&mut length, output.as_mut_ptr()) },
                    expected, "{dll}!{name}",
                );
                assert_eq!((length, output), (2, [0x1234; 2]));
            }
            let _: Info = GetCurrentPackageInfo;
            let address = crate::lookup(dll, "GetCurrentPackageInfo").unwrap();
            let query: Info = unsafe { std::mem::transmute(address) };
            assert_eq!(
                unsafe { query(0, &mut length, output.as_mut_ptr().cast(), &mut count) },
                15700, "{dll}!GetCurrentPackageInfo",
            );
            assert_eq!((length, count, output), (2, 1, [0x1234; 2]));
        }
    }

    #[test]
    fn unpackaged_identity_queries_and_desktop_policy_preserve_last_error() {
        unsafe {
            let mut data = [0x72u8; 12];
            let size = data.as_mut_ptr().add(1).cast::<u32>();
            let count = data.as_mut_ptr().add(6).cast::<u32>();
            let mut output = [0x1234u16; 2];
            let out = output.as_mut_ptr();
            let saved = GetLastError();
            SetLastError(0xaabb_ccdd);
            assert_eq!(GetCurrentApplicationUserModelId(size, out), 15703);
            assert_eq!(GetCurrentPackageFamilyName(size, out), 15700);
            assert_eq!(GetCurrentPackageFullName(size, out), 15700);
            assert_eq!(GetCurrentPackagePath(size, out), 15700);
            assert_eq!(GetCurrentPackageInfo(0, size, out.cast(), count), 15700);
            assert_eq!(GetPackageFullName(GetCurrentProcess(), size, out), 15700);
            assert_eq!(GetPackageFullName(NULL, size, out), 6);
            assert_eq!(GetPackagePathByFullName(std::ptr::null(), size, out), 87);
            let package = to_wide_z("TestPackage_1.2.3.4_x86__0abcdefghjkme");
            assert_eq!(GetPackagePathByFullName(package.as_ptr(), size, out), 15700);
            assert_eq!(data, [0x72; 12]);
            let family = to_wide_z("TestPackage_0abcdefghjkme");
            let mut name = out;
            size.write_unaligned(2);
            count.write_unaligned(1);
            assert_eq!(
                GetPackagesByPackageFamily(std::ptr::null(), count, std::ptr::null_mut(), size, out),
                87
            );
            assert_eq!((count.read_unaligned(), size.read_unaligned()), (1, 2));
            assert_eq!(
                GetPackagesByPackageFamily(family.as_ptr(), count, &mut name, size, out),
                0
            );
            assert_eq!((count.read_unaligned(), size.read_unaligned()), (0, 0));
            assert_eq!(name, out);
            assert_eq!(output, [0x1234; 2]);
            assert_eq!((data[0], data[5], data[10]), (0x72, 0x72, 0x72));

            let token = -4isize as HANDLE; // GetCurrentProcessToken
            assert_eq!(AppPolicyGetWindowingModel(token, size), 0);
            assert_eq!(size.read_unaligned(), 2);
            assert_eq!(AppPolicyGetShowDeveloperDiagnostic(token, size), 0);
            assert_eq!(size.read_unaligned(), 1);
            assert_eq!(AppPolicyGetMediaFoundationCodecLoading(token, size), 0);
            assert_eq!(size.read_unaligned(), 0);
            size.write_unaligned(0xdead_beef);
            assert_eq!(AppPolicyGetMediaFoundationCodecLoading(NULL, size), 87);
            assert_eq!(AppPolicyGetMediaFoundationCodecLoading(GetCurrentProcess(), size), 6);
            assert_eq!(size.read_unaligned(), 0xdead_beef);
            assert_eq!(AppPolicyGetWindowingModel(token, std::ptr::null_mut()), 87);
            assert_eq!(GetLastError(), 0xaabb_ccdd);
            SetLastError(saved);
        }
    }

    struct RestoreEnvironment(Vec<(String, String)>);
    impl Drop for RestoreEnvironment {
        fn drop(&mut self) {
            pr::set_current_env(std::mem::take(&mut self.0));
        }
    }

    #[test]
    fn ansi_expansion_counts_utf8_and_requires_one_spare_byte() {
        let _restore = RestoreEnvironment(pr::env_vars());
        pr::set_current_env(vec![
            ("TVar".into(), "雪".into()),
            ("Ref".into(), "%TVar%".into()),
        ]);
        unsafe {
            let saved = GetLastError();
            SetLastError(0x1234_5678);
            for (input, expected) in [
                ("abc", "abc"),
                ("%TVar%%tvar%", "雪雪"),
                ("%missing%%TVar%", "%missing%雪"),
                ("%Ref%", "%TVar%"),
                ("%open", "%open"),
                ("", ""),
            ] {
                let input = format!("{input}\0");
                let needed = (expected.len() + 1) as u32;
                let expand = |dst, size| ExpandEnvironmentStringsA(input.as_ptr(), dst, size);
                let mut data = [0x55u8; 24];
                let out = data.as_mut_ptr().add(1);
                assert_eq!(expand(std::ptr::null_mut(), 0), needed + 1);
                assert_eq!(expand(out, 0), needed + 1);
                assert_eq!(data, [0x55; 24]);
                for capacity in 1..=needed {
                    data.fill(0x55);
                    assert_eq!(expand(out, capacity), needed + 1);
                    assert_eq!(&data[..2], &[0x55, 0]);
                    assert!(data[2..].iter().all(|&v| v == 0x55));
                }
                assert_eq!(expand(out, needed + 1), needed);
                assert_eq!(&data[1..needed as usize], expected.as_bytes());
                assert_eq!(data[needed as usize], 0);
                assert_eq!(data[needed as usize + 1], 0x55);
                assert_eq!(GetLastError(), 0x1234_5678);
            }
            SetLastError(saved);
        }
    }

    #[test]
    fn environment_variables_preserve_empty_values_hidden_names_and_last_error() {
        use std::ptr::{null, null_mut};
        let _restore = RestoreEnvironment(pr::env_vars());
        let read_a: unsafe extern "win64" fn(LPCSTR, LPSTR, u32) -> u32 = GetEnvironmentVariableA;
        let read_w: unsafe extern "win64" fn(LPCWSTR, LPWSTR, u32) -> u32 = GetEnvironmentVariableW;
        for dll in ["kernel32.dll", "kernelbase.dll"] {
            assert_eq!(crate::lookup(dll, "GetEnvironmentStrings"), Some(GetEnvironmentStringsA as *const ()));
            assert_eq!(crate::lookup(dll, "GetEnvironmentVariableA"), Some(read_a as *const ()));
            assert_eq!(crate::lookup(dll, "GetEnvironmentVariableW"), Some(read_w as *const ()));
        }
        unsafe {
            let saved = GetLastError();
            SetLastError(0x1357_2468);
            let key = b"=q:\0";
            let mut wide_key = [0x55u8; 9];
            let name = wide_key.as_mut_ptr().add(1).cast::<u16>();
            for (index, unit) in "=Q:\0".encode_utf16().enumerate() {
                name.add(index).write_unaligned(unit);
            }
            assert_eq!(SetEnvironmentVariableA(key.as_ptr(), "雪\0".as_ptr()), TRUE);
            assert_eq!(read_w(name, null_mut(), 0), 2);
            assert_eq!(read_a(key.as_ptr(), null_mut(), 0), 4);
            let mut bytes = [0x5au8; 6];
            let output = bytes.as_mut_ptr().add(1);
            assert_eq!(read_w(name, output.cast(), 1), 2);
            assert_eq!(read_a(key.as_ptr(), output, 3), 4);
            assert_eq!(bytes, [0x5a; 6]);
            assert_eq!(read_a(key.as_ptr(), output, 4), 3);
            assert_eq!(&bytes[1..5], "雪\0".as_bytes());
            assert_eq!(read_w(name, output.cast(), 2), 1);
            assert_eq!(read_wide_slice(output.cast(), 2), to_wide_z("雪"));
            assert_eq!((bytes[0], bytes[5]), (0x5a, 0x5a));
            assert_eq!(GetLastError(), 0x1357_2468);

            assert_eq!(SetEnvironmentVariableW(name, [0u16].as_ptr()), TRUE);
            assert_eq!(read_w(name, null_mut(), 0), 1);
            assert_eq!(read_a(key.as_ptr(), null_mut(), 0), 1);
            bytes.fill(0x5a);
            assert_eq!(read_w(name, output.cast(), 1), 0);
            assert_eq!(bytes, [0x5a, 0, 0, 0x5a, 0x5a, 0x5a]);
            bytes.fill(0x5a);
            assert_eq!(read_a(key.as_ptr(), output, 1), 0);
            assert_eq!(bytes, [0x5a, 0, 0x5a, 0x5a, 0x5a, 0x5a]);
            assert_eq!(GetLastError(), 0x1357_2468);

            for bad in [b"\0".as_slice(), b"x=y\0", b"=q:=x\0"] {
                assert_eq!(SetEnvironmentVariableA(bad.as_ptr(), null()), FALSE);
                assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(SetEnvironmentVariableW(null(), null()), FALSE);
            assert_eq!(GetLastError(), err::ERROR_ENVVAR_NOT_FOUND);
            assert_eq!(SetEnvironmentVariableA(null(), null()), FALSE);
            assert_eq!(GetLastError(), err::ERROR_ENVVAR_NOT_FOUND);
            let too_long = vec![b'x' as u16; MAX_ENV_UNITS + 1];
            for value in [too_long.as_slice(), &[0xd800, 0]] {
                assert_eq!(SetEnvironmentVariableW(name, value.as_ptr()), FALSE);
                assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(read_w(name, null_mut(), 0), 1);
            assert_eq!(SetEnvironmentVariableA(key.as_ptr(), null()), TRUE);
            bytes.fill(0x5a);
            assert_eq!(read_w(name, output.cast(), 2), 0);
            assert_eq!(GetLastError(), err::ERROR_ENVVAR_NOT_FOUND);
            assert_eq!(bytes, [0x5a; 6]);
            SetLastError(saved);
        }
    }

    #[test]
    fn replace_environment_is_atomic_and_snapshots_remain_independent() {
        unsafe {
            let _restore = RestoreEnvironment(pr::env_vars());
            let initial = pr::initial_env_vars();
            let initial_generation = pr::env_init_gen();
            let mut ansi = "first=old\0SECOND=2\0\0".as_bytes().to_vec();
            assert_eq!(SetEnvironmentStringsA(ansi.as_mut_ptr()), TRUE);
            let old = GetEnvironmentStringsW();
            let old_ansi = GetEnvironmentStrings();
            assert!(!old.is_null() && !old_ansi.is_null());
            assert_eq!(crate::heap::size(old_ansi.cast()), Some(ansi.len()));
            assert_eq!(std::slice::from_raw_parts(old_ansi, ansi.len()), ansi);
            let mut bytes = vec![0xa5];
            for c in "Z=last\0First=ignored\0first=雪=x\0Empty=\0Ä=old\0ä=new\0=C:=C:\\cwd\0\0".encode_utf16() {
                bytes.extend(c.to_le_bytes());
            }
            let original = bytes.clone();
            let generation = pr::ENV_GEN.load(Ordering::Acquire);
            assert_eq!(
                SetEnvironmentStringsW(bytes.as_mut_ptr().add(1).cast()),
                TRUE
            );
            assert_eq!(
                pr::ENV_GEN.load(Ordering::Acquire),
                generation.wrapping_add(1)
            );
            assert_eq!(pr::env_init_gen(), initial_generation);
            assert_eq!(pr::initial_env_vars(), initial);
            assert_eq!(bytes, original);
            assert_eq!(pr::get_env("FIRST").as_deref(), Some("雪=x"));
            assert_eq!(pr::get_env("Ä").as_deref(), Some("new"));
            assert_eq!(pr::get_env("=C:").as_deref(), Some(r"C:\cwd"));
            let snapshot = GetEnvironmentStringsW();
            assert_eq!(SetEnvironmentStringsW(snapshot), TRUE);
            assert_eq!(pr::get_env("=C:").as_deref(), Some(r"C:\cwd"));
            assert_eq!(FreeEnvironmentStringsW(snapshot), TRUE);
            assert_eq!(pr::get_env("empty").as_deref(), Some(""));
            assert_eq!(pr::get_env("second"), None);
            let mut output = [0x5au8; 10];
            let out = output.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                GetEnvironmentVariableW(to_wide_z("First").as_ptr(), out, 3),
                4
            );
            assert_eq!(output, [0x5a; 10]);
            assert_eq!(
                GetEnvironmentVariableW(to_wide_z("First").as_ptr(), out, 4),
                3
            );
            assert_eq!(from_wide(out), "雪=x");
            assert_eq!((output[0], output[9]), (0x5a, 0x5a));
            assert_eq!(
                ExpandEnvironmentStringsW(to_wide_z("%First%").as_ptr(), out, 4),
                4
            );
            assert_eq!(from_wide(out), "雪=x");
            assert_eq!(expand_env("%missing%%first%"), "%missing%雪=x");
            let before_failure = pr::env_vars();
            for bad in ["one=two\0no_separator\0\0", "=missing_name\0\0"] {
                let mut invalid = to_wide(bad);
                assert_eq!(SetEnvironmentStringsW(invalid.as_mut_ptr()), FALSE);
                assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(pr::env_vars(), before_failure);
            }
            assert_eq!(SetEnvironmentStringsA(std::ptr::null_mut()), FALSE);
            assert_eq!(pr::env_vars(), before_failure);
            let mut empty = [0u16; 2];
            assert_eq!(SetEnvironmentStringsW(empty.as_mut_ptr()), TRUE);
            assert!(pr::env_vars().is_empty());
            assert_eq!(SetEnvironmentStringsW(old), TRUE);
            assert_eq!(pr::get_env("first").as_deref(), Some("old"));
            assert_eq!(pr::get_env("second").as_deref(), Some("2"));
            assert_eq!(FreeEnvironmentStringsA(old_ansi), TRUE);
            assert_eq!(FreeEnvironmentStringsW(old), TRUE);
        }
    }

    #[test]
    fn atoms_distinguish_local_global_and_integer_names() {
        unsafe {
            assert_eq!(InitAtomTable(7), TRUE);
            assert_eq!(AddAtomW(42 as LPCWSTR), 42);
            assert_eq!(FindAtomA(b"#42\0".as_ptr()), 42);
            assert_eq!(AddAtomA(0xbfff as LPCSTR), 0xbfff);
            assert_eq!(GlobalFindAtomW(0xc000 as LPCWSTR), 0);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(AddAtomA(b"#65535\0".as_ptr()), 0);
            assert_eq!(AddAtomW(to_wide_z(&"x".repeat(256)).as_ptr()), 0);
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);

            let original = to_wide_z("MixedCaseAtom");
            let alternate = b"mixedcaseatom\0".as_ptr();
            let local = AddAtomW(original.as_ptr());
            assert!(local >= FIRST_STRING_ATOM);
            assert_eq!(AddAtomA(alternate), local);
            assert_eq!(GlobalFindAtomA(alternate), 0);
            assert_eq!(GetLastError(), err::ERROR_FILE_NOT_FOUND);
            let global = GlobalAddAtomW(original.as_ptr());
            assert_eq!(GlobalFindAtomA(alternate), global);
            assert!(global >= FIRST_STRING_ATOM);
            let mut buf = [0xcdu8; 32];
            let wide = buf.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetAtomNameW(local, wide, 14), 13);
            assert_eq!(read_wide_units_z(wide, 14), &original[..13]);
            assert_eq!(wide.add(13).read_unaligned(), 0);
            assert_eq!(buf[29], 0xcd);
            assert_eq!(GetAtomNameW(local, wide, 3), 2);
            assert_eq!(wide.add(2).read_unaligned(), 0);
            assert_eq!(GlobalGetAtomNameW(global, wide, 3), 3);
            assert_eq!(wide.add(2).read_unaligned(), b'x' as u16);
            assert_eq!(GetLastError(), err::ERROR_MORE_DATA);
            assert_eq!(DeleteAtom(local), 0);
            assert_eq!(FindAtomA(alternate), local);
            assert_eq!(DeleteAtom(local), 0);
            assert_eq!(FindAtomA(alternate), 0);
            assert_eq!(GlobalFindAtomA(alternate), global);
            assert_eq!(GlobalDeleteAtom(global), 0);
            assert_eq!(GlobalFindAtomA(alternate), 0);
        }
    }

    #[test]
    fn wer_registrations_are_shared_across_dlls() {
        unsafe {
            let mut old = 0;
            assert_eq!(WerGetFlags(GetCurrentProcess(), &mut old), S_OK);
            assert_eq!(WerSetFlags(1), S_OK);
            let mut flags = 0;
            assert_eq!(crate::misc::wer::WerGetFlags(GetCurrentProcess(), &mut flags), S_OK);
            assert_eq!(WerSetFlags(old), S_OK);
            assert_eq!(flags, 1);
            let address = (&mut flags as *mut u32).cast();
            assert_eq!(WerRegisterMemoryBlock(address, 0), E_INVALIDARG);
            assert_eq!(WerRegisterMemoryBlock(address, 4), S_OK);
            assert_eq!(crate::misc::wer::WerUnregisterMemoryBlock(address), S_OK);
            assert_ne!(WerUnregisterMemoryBlock(address), S_OK);
            assert_eq!(WerRegisterCustomMetadata(std::ptr::null(), std::ptr::null()), E_INVALIDARG);
        }
    }

    #[test]
    fn pointer_codec() {
        let p = 0x1234_5678_9abc_usize;
        assert_eq!(decode_pointer(encode_pointer(p)), p);
    }
    #[test]
    fn muldiv() {
        unsafe {
            assert_eq!(MulDiv(10, 3, 4), 8); // 7.5 -> 8
            assert_eq!(MulDiv(-10, 3, 4), -8);
            assert_eq!(MulDiv(1, 1, 0), -1);
        }
    }
    #[test]
    fn inserts() {
        unsafe {
            let s = b"world\0";
            let mut get = |i: usize| if i == 1 { s.as_ptr() as u64 } else { 42 };
            assert_eq!(format_inserts("hello %1 %2!d!%n", false, false, &mut get), "hello world 42\r\n");
        }
    }

    #[test]
    fn toolhelp_snapshot_validates_thread_and_module_sizes() {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD | TH32CS_SNAPMODULE, 0);
            assert!(!snap.is_null());

            let mut tiny = [0u8; 28];
            (tiny.as_mut_ptr() as *mut u32).write_unaligned(16);
            assert_eq!(Thread32First(snap, tiny.as_mut_ptr()), FALSE);
            assert_eq!(GetLastError(), 24);

            let mut te = [0u8; 28];
            (te.as_mut_ptr() as *mut u32).write_unaligned(28);
            // No Win32 guest threads started in unit test context -> ERROR_NO_MORE_FILES cleanly.
            let got = Thread32First(snap, te.as_mut_ptr());
            if got == FALSE {
                assert_eq!(GetLastError(), err::ERROR_NO_MORE_FILES);
            } else {
                assert_eq!((te.as_ptr().add(0x0C) as *const u32).read_unaligned(), std::process::id());
            }

            let mut small_mod = [0u8; 568];
            (small_mod.as_mut_ptr() as *mut u32).write_unaligned(100);
            assert_eq!(Module32First(snap, small_mod.as_mut_ptr()), FALSE);
            assert_eq!(GetLastError(), 24);
            assert!(handles::close(snap));
        }
    }

    // Wine 12.0-rc2 dlls/kernel32/tests/time.c. Copyright 2004 Uwe
    // Bonnes, 2007 Dmitry Timoshkov. LGPL-2.1-or-later.
    #[test]
    fn get_system_times_handles_optional_outputs_and_counts_idle_once() {
        use crate::kernel32::time::ProcessorTimes;
        use std::ptr::null_mut;
        let sample = [
            ProcessorTimes { idle: 5, kernel: 8, user: 7 },
            ProcessorTimes { idle: 3, kernel: 5, user: 6 },
        ];
        assert_eq!(system_times_totals(&sample), Some((8, 13, 13)));
        assert_eq!(system_times_totals(&[]), None);
        let query: unsafe extern "win64" fn(*mut FILETIME, *mut FILETIME, *mut FILETIME) -> BOOL =
            GetSystemTimes;
        for dll in ["kernel32.dll", "kernelbase.dll"] {
            assert_eq!(crate::lookup(dll, "GetSystemTimes"), Some(query as *const ()));
        }
        unsafe {
            let saved = GetLastError();
            SetLastError(0x1234_abcd);
            assert_eq!(query(null_mut(), null_mut(), null_mut()), TRUE);
            let mut storage = [0xa5u8; 10];
            let kernel = storage.as_mut_ptr().add(1).cast::<FILETIME>();
            assert_eq!(query(null_mut(), kernel, null_mut()), TRUE);
            assert_ne!(kernel.read_unaligned().to_u64(), 0xa5a5_a5a5_a5a5_a5a5);
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
            assert_eq!(GetLastError(), 0x1234_abcd);
            SetLastError(saved);
        }
    }

    #[test]
    fn get_system_times_reads_host_cpu_ticks() {
        unsafe {
            let mut idle = FILETIME::from_u64(0);
            let mut kernel = FILETIME::from_u64(0);
            let mut user = FILETIME::from_u64(0);
            assert_eq!(GetSystemTimes(&mut idle, &mut kernel, &mut user), TRUE);
            let i = ((idle.dwHighDateTime as u64) << 32) | (idle.dwLowDateTime as u64);
            let k = ((kernel.dwHighDateTime as u64) << 32) | (kernel.dwLowDateTime as u64);
            let u = ((user.dwHighDateTime as u64) << 32) | (user.dwLowDateTime as u64);
            assert!(k >= i, "kernel time ({k}) must include idle time ({i})");
            assert!(k + u > 0, "total CPU ticks must be nonzero");
        }
    }

    #[test]
    fn proc_thread_attribute_list_and_create_process_validation() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, GetHandleInformation, SetHandleInformation};
        unsafe {
            // Query required size for 2 attributes.
            let mut sz = 0usize;
            assert_eq!(InitializeProcThreadAttributeList(std::ptr::null_mut(), 2, 0, &mut sz), FALSE);
            assert_eq!(GetLastError(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(sz >= std::mem::size_of::<ProcThreadAttrHeader>() + 2 * std::mem::size_of::<ProcThreadAttrEntry>());

            let mut buf = vec![0u8; sz];
            assert_eq!(InitializeProcThreadAttributeList(buf.as_mut_ptr() as *mut c_void, 2, 0, &mut sz), TRUE);

            // Update with HANDLE_LIST succeeds.
            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert_eq!(SetHandleInformation(ev, handles::HANDLE_FLAG_INHERIT, handles::HANDLE_FLAG_INHERIT), TRUE);
            let mut flags_out = 0u32;
            assert_eq!(GetHandleInformation(ev, &mut flags_out), TRUE);
            assert_eq!(flags_out, handles::HANDLE_FLAG_INHERIT);

            let mut hlist = [ev];
            assert_eq!(
                UpdateProcThreadAttribute(
                    buf.as_mut_ptr() as *mut c_void,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                    hlist.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(&hlist),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );

            // Unsupported attribute returns ERROR_NOT_SUPPORTED.
            let mut dummy = 0u64;
            assert_eq!(
                UpdateProcThreadAttribute(
                    buf.as_mut_ptr() as *mut c_void,
                    0,
                    0x0002_0016, // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE
                    &mut dummy as *mut u64 as *mut c_void,
                    8,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);

            // CreateProcessW rejects CREATE_SUSPENDED and invalid SI / handle-list without inherit.
            let app = to_wide_z("C:\\nonexistent.exe");
            let mut si = [0u8; 112];
            (si.as_mut_ptr() as *mut u32).write_unaligned(112);
            (si.as_mut_ptr().add(104) as *mut *mut c_void).write_unaligned(buf.as_mut_ptr() as *mut c_void);
            let mut pi = [0u8; 24];

            assert_eq!(
                CreateProcessW(
                    app.as_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    TRUE,
                    CREATE_SUSPENDED,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    si.as_mut_ptr() as *mut c_void,
                    pi.as_mut_ptr() as *mut c_void,
                ),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);

            #[cfg(not(target_os = "ios"))]
            {
                // HANDLE_LIST with inherit=FALSE -> ERROR_INVALID_PARAMETER.
                assert_eq!(
                    CreateProcessW(
                        app.as_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        FALSE,
                        EXTENDED_STARTUPINFO_PRESENT,
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        si.as_mut_ptr() as *mut c_void,
                        pi.as_mut_ptr() as *mut c_void,
                    ),
                    FALSE
                );
                assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);

                // HANDLE_LIST with non-stdio handle (Event) or without STARTF_USESTDHANDLES -> ERROR_NOT_SUPPORTED before spawn.
                assert_eq!(
                    CreateProcessW(
                        app.as_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        TRUE,
                        EXTENDED_STARTUPINFO_PRESENT,
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        si.as_mut_ptr() as *mut c_void,
                        pi.as_mut_ptr() as *mut c_void,
                    ),
                    FALSE
                );
                assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);

                // Even with STARTF_USESTDHANDLES set, a non-stdio handle in HANDLE_LIST -> ERROR_NOT_SUPPORTED.
                let mut si_std = si;
                (si_std.as_mut_ptr().add(60) as *mut u32).write_unaligned(STARTF_USESTDHANDLES);
                (si_std.as_mut_ptr().add(80) as *mut HANDLE).write_unaligned(ev);
                assert_eq!(
                    CreateProcessW(
                        app.as_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        TRUE,
                        EXTENDED_STARTUPINFO_PRESENT,
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        si_std.as_mut_ptr() as *mut c_void,
                        pi.as_mut_ptr() as *mut c_void,
                    ),
                    FALSE
                );
                assert_eq!(GetLastError(), err::ERROR_NOT_SUPPORTED);

                // Missing exe with standard STARTUPINFOW -> ERROR_FILE_NOT_FOUND.
                let mut si_basic = [0u8; 104];
                (si_basic.as_mut_ptr() as *mut u32).write_unaligned(104);
                assert_eq!(
                    CreateProcessW(
                        app.as_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        FALSE,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null(),
                        si_basic.as_mut_ptr() as *mut c_void,
                        pi.as_mut_ptr() as *mut c_void,
                    ),
                    FALSE
                );
                assert_eq!(GetLastError(), err::ERROR_FILE_NOT_FOUND);
            }

            DeleteProcThreadAttributeList(buf.as_mut_ptr() as *mut c_void);
            // Update after delete fails with ERROR_INVALID_PARAMETER.
            assert_eq!(
                UpdateProcThreadAttribute(
                    buf.as_mut_ptr() as *mut c_void,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                    hlist.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(&hlist),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(GetLastError(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CloseHandle(ev), TRUE);

            // Env codec roundtrip
            let orig = vec![
                ("FOO".to_string(), "bar=baz:1".to_string()),
                ("EMPTY".to_string(), "".to_string()),
            ];
            let enc = pr::encode_env_list(&orig);
            assert_eq!(pr::decode_env_list(&enc).as_deref(), Some(orig.as_slice()));
        }
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn child_runner_command_clears_host_env_and_isolates_protocol_vars() {
        pr::init_trusted_host_env();
        let marker_key = "HOST_ONLY_CHILD_ISOLATION_MARKER";
        let aot_key = "PORT_AOT_DYLIB";
        let prev_marker = std::env::var_os(marker_key);
        let prev_aot = std::env::var_os(aot_key);
        std::env::set_var(marker_key, "host-only-value");
        std::env::set_var(aot_key, "marker-value-must-not-propagate");

        let guest_vars = vec![
            ("GUEST_OVERRIDE".to_string(), "guest-value".to_string()),
            ("PORT_AOT_DYLIB".to_string(), "guest-var-stays-serialized".to_string()),
        ];
        let cmd = build_child_runner_command(
            std::path::Path::new("/usr/bin/true"),
            std::path::Path::new("/tmp/guest.exe"),
            "C:\\guest.exe",
            "\"C:\\guest.exe\"",
            "C:\\",
            &guest_vars,
            true,
        );

        match prev_marker {
            Some(v) => std::env::set_var(marker_key, v),
            None => std::env::remove_var(marker_key),
        }
        match prev_aot {
            Some(v) => std::env::set_var(aot_key, v),
            None => std::env::remove_var(aot_key),
        }

        let env_map: std::collections::HashMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|val| val.to_string_lossy().into_owned()),
                )
            })
            .collect();

        // Host-only / loader override vars must NOT leak into child host environment.
        assert!(!env_map.contains_key(marker_key));
        assert!(!env_map.contains_key(aot_key));
        assert!(!env_map.contains_key("DYLD_INSERT_LIBRARIES"));

        // Runtime-owned protocol controls and serialized guest environment are explicitly present.
        assert_eq!(env_map.get("PORT_CHILD_PROCESS").and_then(|v| v.as_deref()), Some("1"));
        assert_eq!(env_map.get("PORT_AOT").and_then(|v| v.as_deref()), Some("0"));
        assert_eq!(env_map.get("AW2_DLL_AOT").and_then(|v| v.as_deref()), Some("0"));
        assert_eq!(env_map.get("PORT_CHILD_STDIO").and_then(|v| v.as_deref()), Some("1"));
        assert_eq!(env_map.get("PORT_CHILD_EXE_WIN").and_then(|v| v.as_deref()), Some("C:\\guest.exe"));
        assert_eq!(env_map.get("PORT_CHILD_CWD").and_then(|v| v.as_deref()), Some("C:\\"));
        assert_eq!(env_map.get("PORT_NO_BASE_RETRY").and_then(|v| v.as_deref()), Some("1"));
        assert_eq!(env_map.get("PORT_HEADLESS").and_then(|v| v.as_deref()), Some("1"));
        let decoded = pr::decode_env_list(
            env_map.get("PORT_CHILD_ENV").and_then(|v| v.as_deref()).expect("PORT_CHILD_ENV"),
        )
        .expect("decode PORT_CHILD_ENV");
        assert_eq!(decoded, guest_vars);
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn child_runner_command_propagates_protected_native_files_and_subtrees() {
        let _prot_guard = crate::path::tests::snapshot_protected_native_for_test();
        let tmp = std::env::temp_dir().join(format!(
            "port-child-protected-native-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let game_dir = tmp.join("Game");
        let subtree_dir = tmp.join("HostSubtree");
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::create_dir_all(&subtree_dir).unwrap();
        let manifest_file = tmp.join("explicit_game.toml");
        let native_dylib = game_dir.join("libcustom_mod.dylib");
        std::fs::write(&manifest_file, "[app]\nid = \"t\"\n").unwrap();
        std::fs::write(&native_dylib, b"stub").unwrap();

        crate::path::protect_native_file(&manifest_file);
        crate::path::protect_native_file(&native_dylib);
        crate::path::protect_native_subtree(&subtree_dir);
        crate::mark_native_authoritative_dll("eossdk-win64-shipping.dll", true);
        crate::mark_native_authoritative_dll("xinput1_3.dll", true);
        crate::mark_native_authoritative_dll("d3dcompiler_46.dll", true);
        crate::mark_native_authoritative_dll("libzstd.dll", true);

        let cmd = build_child_runner_command(
            std::path::Path::new("/usr/bin/true"),
            std::path::Path::new("/tmp/guest.exe"),
            "C:\\guest.exe",
            "\"C:\\guest.exe\"",
            "C:\\",
            &[],
            true,
        );
        let encoded = cmd
            .get_envs()
            .find(|(k, _)| k.to_string_lossy() == "PORT_CHILD_PROTECTED_NATIVE")
            .and_then(|(_, v)| v.map(|s| s.to_string_lossy().into_owned()))
            .expect("build_child_runner_command must propagate PORT_CHILD_PROTECTED_NATIVE");

        // Drop parent protection set (simulating a fresh child process) and restore from env.
        drop(_prot_guard);
        let _child_guard = crate::path::tests::snapshot_protected_native_for_test();
        assert!(!crate::path::is_protected_host_write(&manifest_file));
        assert!(!crate::path::is_protected_host_write(&native_dylib));
        assert!(!crate::is_native_authoritative_dll("eossdk-win64-shipping.dll"));
        assert!(crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_some());

        let restored = crate::path::apply_encoded_protected_native(&encoded);
        assert!(restored >= 6);
        assert!(crate::path::is_protected_host_write(&manifest_file));
        assert!(crate::path::is_protected_host_write(&native_dylib));
        assert!(crate::path::is_protected_host_remove_or_rename(&native_dylib));
        assert!(crate::path::is_protected_host_write(&subtree_dir.join("any.bin")));
        assert!(!crate::path::is_protected_host_write(&game_dir.join("save.dat")));
        // Inherited native-authoritative DLL claims must fail closed in the child
        // (never falling back to compiled-in offline builtins).
        assert!(crate::is_native_authoritative_dll("eossdk-win64-shipping.dll"));
        assert!(crate::is_native_authoritative_dll("xinput1_3.dll"));
        // XInput has independent per-version export tables. Only a true
        // DLL alias inherits the native binding of its canonical target.
        assert!(!crate::is_native_authoritative_dll("xinput1_4.dll"));
        assert!(crate::DllRegistry::lookup("xinput1_3.dll", "XInputGetState").is_none());
        assert!(crate::DllRegistry::lookup("xinput1_4.dll", "XInputGetState").is_some());
        assert!(crate::is_native_authoritative_dll("d3dcompiler_46.dll"));
        assert!(!crate::is_native_authoritative_dll("d3dcompiler_47.dll"));
        assert!(crate::DllRegistry::lookup("d3dcompiler_46.dll", "D3DCompile").is_none());
        assert!(crate::DllRegistry::lookup("d3dcompiler_47.dll", "D3DCompile").is_some());
        assert!(crate::is_native_authoritative_dll("zstd.dll"));
        assert!(crate::DllRegistry::lookup("zstd.dll", "ZSTD_compress").is_none());
        assert!(crate::DllRegistry::find_builtin("eossdk-win64-shipping.dll").is_none());
        assert!(crate::DllRegistry::lookup("eossdk-win64-shipping.dll", "EOS_Initialize").is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn suspended_spawn_rejects_mismatched_cdhash_before_execution_and_accepts_verified_binary() {
        let self_id = pr::query_pid_code_identity(unsafe { libc::getpid() })
            .expect("current macOS binary must have kernel-backed CDHash");
        let echo_path = std::path::Path::new("/bin/echo");
        let echo_trusted = pr::capture_runner_identity(echo_path)
            .expect("/bin/echo must have kernel-backed CDHash");
        assert_ne!(
            self_id.cdhash, echo_trusted.identity.cdhash,
            "test runner and /bin/echo must have distinct kernel CDHashes"
        );

        let make_pipe = || -> (OwnedFd, OwnedFd) {
            let mut fds = [-1i32; 2];
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            for &fd in &fds {
                let fl = unsafe { libc::fcntl(fd, libc::F_GETFD) };
                if fl >= 0 {
                    unsafe {
                        let _ = libc::fcntl(fd, libc::F_SETFD, fl | libc::FD_CLOEXEC);
                    }
                }
            }
            (OwnedFd(fds[0]), OwnedFd(fds[1]))
        };

        let read_all = |rfd: &OwnedFd| -> Vec<u8> {
            let mut out = Vec::new();
            let mut buf = [0u8; 128];
            loop {
                let n = unsafe { libc::read(rfd.0, buf.as_mut_ptr() as *mut c_void, buf.len()) };
                if n <= 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n as usize]);
            }
            out
        };

        // 1. Mismatched expected identity: /bin/echo is spawned suspended, fails CDHash check,
        //    is SIGKILLed and reaped before userspace executes, and produces 0 bytes on stdout.
        let (r1, w1) = make_pipe();
        let stdio1 = ChildStdioPlan {
            stdin: ChildStdioTarget::DevNull,
            stdout: ChildStdioTarget::DupFd(w1),
            stderr: ChildStdioTarget::DevNull,
        };
        let res_mismatch = spawn_and_verify_suspended_child(
            echo_path,
            &self_id,
            &[std::ffi::OsString::from("MUST_NOT_EXECUTE")],
            &[],
            &stdio1,
            None,
            true,
        );
        drop(stdio1);
        assert_eq!(
            res_mismatch,
            Err(err::ERROR_ACCESS_DENIED),
            "mismatched CDHash must fail closed with ERROR_ACCESS_DENIED"
        );
        assert!(
            read_all(&r1).is_empty(),
            "rejected child must never execute userspace code or emit output"
        );

        // 2. Matching trusted identity: /bin/echo passes CDHash check, resumes via SIGCONT,
        //    writes expected stdout, and exits cleanly with status 0.
        let (r2, w2) = make_pipe();
        let stdio2 = ChildStdioPlan {
            stdin: ChildStdioTarget::DevNull,
            stdout: ChildStdioTarget::DupFd(w2),
            stderr: ChildStdioTarget::DevNull,
        };
        let pid = spawn_and_verify_suspended_child(
            echo_path,
            &echo_trusted.identity,
            &[std::ffi::OsString::from("verified-ok")],
            &[],
            &stdio2,
            None,
            true,
        )
        .expect("matching kernel CDHash must resume and succeed");
        drop(stdio2);
        let out = read_all(&r2);
        let mut status: libc::c_int = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        assert_eq!(waited, pid);
        assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0);
        assert_eq!(out, b"verified-ok\n");

        // 3. With resume_immediately=false, a verified child remains suspended until explicitly
        //    resumed or killed, producing zero side effects if aborted before SIGCONT.
        let (r3, w3) = make_pipe();
        let stdio3 = ChildStdioPlan {
            stdin: ChildStdioTarget::DevNull,
            stdout: ChildStdioTarget::DupFd(w3),
            stderr: ChildStdioTarget::DevNull,
        };
        let suspended_pid = spawn_and_verify_suspended_child(
            echo_path,
            &echo_trusted.identity,
            &[std::ffi::OsString::from("MUST_STAY_SUSPENDED")],
            &[],
            &stdio3,
            None,
            false,
        )
        .expect("matching kernel CDHash must return suspended pid");
        drop(stdio3);
        pr::kill_and_reap_pid(suspended_pid);
        assert!(
            read_all(&r3).is_empty(),
            "child killed while suspended before SIGCONT must never execute userspace code"
        );
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn capture_runner_identity_fails_closed_on_missing_or_inert_non_executable_file() {
        let dir = std::env::temp_dir().join(format!("port_factory_id_fail_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let inert = dir.join("not_a_binary.txt");
        std::fs::write(&inert, b"inert non-executable fixture").unwrap();

        assert!(pr::capture_runner_identity(&inert).is_err());
        assert!(pr::capture_runner_identity(&dir.join("missing_runner")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn resolve_guest_exe_follows_create_process_search_order_and_app_name_rules() {
        assert_eq!(win_parent_dir("R:\\app\\parent.exe").as_deref(), Some("R:\\app"));
        assert_eq!(win_parent_dir("R:/app/sub/parent.exe").as_deref(), Some("R:\\app\\sub"));
        assert_eq!(win_parent_dir("R:\\parent.exe").as_deref(), Some("R:\\"));
        assert_eq!(win_parent_dir("R:/parent.exe").as_deref(), Some("R:\\"));
        assert_eq!(win_parent_dir("R:\\"), None);
        assert_eq!(win_parent_dir("bare.exe"), None);

        let dir = std::env::temp_dir().join(format!("port_factory_resolve_exe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app_dir = dir.join("app");
        let cwd_dir = dir.join("cwd");
        let cwd_sub = cwd_dir.join("sub");
        let app_sub = app_dir.join("sub");
        let sys32_dir = dir.join("win").join("system32");
        let sys16_dir = dir.join("win").join("System");
        let win_dir = dir.join("win");
        let path_dir = dir.join("pathdir");
        for d in [&app_dir, &cwd_dir, &cwd_sub, &app_sub, &sys32_dir, &sys16_dir, &win_dir, &path_dir] {
            std::fs::create_dir_all(d).unwrap();
        }

        // Seed files across all 6 documented search locations to assert exact precedence.
        for f in [
            app_dir.join("tool.exe"),
            app_dir.join("app_only.exe"),
            app_sub.join("rel.exe"),
            dir.join("root_tool.exe"),
            cwd_dir.join("tool.exe"),
            cwd_dir.join("cwd_tool.exe"),
            cwd_dir.join("root_tool.exe"),
            cwd_dir.join("raw_bin"),
            cwd_sub.join("rel.exe"),
            cwd_sub.join("raw_sub"),
            sys32_dir.join("tool.exe"),
            sys32_dir.join("sys32_tool.exe"),
            sys16_dir.join("sys32_tool.exe"),
            sys16_dir.join("sys16_tool.exe"),
            win_dir.join("sys16_tool.exe"),
            win_dir.join("win_tool.exe"),
            path_dir.join("tool.exe"),
            path_dir.join("win_tool.exe"),
            path_dir.join("path_tool.exe"),
            path_dir.join("script.com"),
        ] {
            std::fs::write(&f, b"MZ").unwrap();
        }

        let prev_cwd = crate::path::cwd();
        let prev_path = pr::get_env("Path");
        crate::path::add_mount("R:\\", &dir);
        crate::path::set_cwd("R:\\cwd");
        pr::set_env("Path", Some("\"R:\\pathdir\""));

        let win_dirs = ["R:\\win\\system32", "R:\\win\\System", "R:\\win"];
        let parent_bs = Some("R:\\app\\parent.exe");
        let parent_fs = Some("R:/app/parent.exe");

        // 1. Bare command-line name precedence: app dir > cwd > system32 > System > Windows > PATH.
        assert_eq!(
            resolve_guest_exe_with_dirs("tool", false, parent_bs, win_dirs).unwrap().0,
            "R:\\app\\tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("tool", false, parent_fs, win_dirs).unwrap().0,
            "R:\\app\\tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("root_tool", false, Some("R:/parent.exe"), win_dirs).unwrap().0,
            "R:\\root_tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("cwd_tool", false, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\cwd_tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("sys32_tool", false, parent_bs, win_dirs).unwrap().0,
            "R:\\win\\system32\\sys32_tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("sys16_tool", false, parent_bs, win_dirs).unwrap().0,
            "R:\\win\\System\\sys16_tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("win_tool", false, parent_bs, win_dirs).unwrap().0,
            "R:\\win\\win_tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("path_tool", false, parent_bs, win_dirs).unwrap().0,
            "R:\\pathdir\\path_tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("script.com", false, parent_bs, win_dirs).unwrap().0,
            "R:\\pathdir\\script.com"
        );

        // 2. App-only helper resolves beside parent guest image even when cwd differs.
        assert_eq!(
            resolve_guest_exe_with_dirs("app_only", false, parent_bs, win_dirs).unwrap().0,
            "R:\\app\\app_only.exe"
        );
        // Trailing dot suppresses .exe inference on bare command-line names.
        assert_eq!(
            resolve_guest_exe_with_dirs("tool.", false, parent_bs, win_dirs),
            Err(err::ERROR_FILE_NOT_FOUND)
        );

        // 3. Explicit lpApplicationName resolves directly against cwd without probing search path or inferring .exe.
        assert_eq!(
            resolve_guest_exe_with_dirs("tool.exe", true, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\tool.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("app_only.exe", true, parent_bs, win_dirs),
            Err(err::ERROR_FILE_NOT_FOUND)
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("path_tool.exe", true, parent_bs, win_dirs),
            Err(err::ERROR_FILE_NOT_FOUND)
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("tool", true, parent_bs, win_dirs),
            Err(err::ERROR_FILE_NOT_FOUND)
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("raw_bin", true, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\raw_bin"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("sub\\rel.exe", true, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\sub\\rel.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("sub/rel.exe", true, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\sub\\rel.exe"
        );

        // 4. Command-line name containing a directory resolves directly relative to cwd/drive without search or .exe inference.
        assert_eq!(
            resolve_guest_exe_with_dirs("sub\\rel.exe", false, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\sub\\rel.exe"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("sub\\rel", false, parent_bs, win_dirs),
            Err(err::ERROR_FILE_NOT_FOUND)
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("sub\\raw_sub", false, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\sub\\raw_sub"
        );
        assert_eq!(
            resolve_guest_exe_with_dirs("R:tool.exe", false, parent_bs, win_dirs).unwrap().0,
            "R:\\cwd\\tool.exe"
        );

        // 5. A null application name may be followed by a full unquoted
        // image path with spaces. Preserve the tail and respect explicit quotes.
        let spaced = cwd_dir.join("Shared Runtime").join("Service Host.exe");
        std::fs::create_dir_all(spaced.parent().unwrap()).unwrap();
        std::fs::write(&spaced, b"fixture").unwrap();
        let image = r"R:\cwd\Shared Runtime\Service Host.exe";
        let tail = r#"  /option "two words""#;
        let quoted = format!("\"{image}\"{tail}");
        for line in [format!("{image}{tail}"), quoted.clone()] {
            let (win, host, effective) = resolve_process_command(None, Some(&line), parent_bs).unwrap();
            assert_eq!((win.as_str(), host), (image, spaced.clone()));
            assert_eq!(effective, quoted);
        }
        assert_eq!(
            resolve_process_command(None, Some(r#""R:\cwd\Shared" Runtime\Service Host.exe"#), parent_bs),
            Err(err::ERROR_FILE_NOT_FOUND)
        );
        assert_eq!(resolve_process_command(Some(image), Some("custom args"), parent_bs).unwrap().2, "custom args");
        let shorter = cwd_dir.join("Shared Runtime").join("Service");
        std::fs::write(&shorter, b"first match").unwrap();
        assert_eq!(resolve_process_command(None, Some(image), parent_bs).unwrap().1, shorter);

        crate::path::set_cwd(&prev_cwd);
        pr::set_env("Path", prev_path.as_deref());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn job_object_limits_membership_query_and_active_limit() {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            assert!(!job.is_null());

            // Initially current process is not in this job.
            let mut in_job: BOOL = TRUE;
            assert_eq!(IsProcessInJob(handles::CURRENT_PROCESS, job, &mut in_job), TRUE);
            assert_eq!(in_job, FALSE);

            // Unenforced process/job memory limits fail honestly with ERROR_NOT_SUPPORTED.
            let mut ext_mem = [0u8; 144];
            std::ptr::write_unaligned(ext_mem.as_mut_ptr().add(16) as *mut u32, JOB_OBJECT_LIMIT_PROCESS_MEMORY);
            std::ptr::write_unaligned(ext_mem.as_mut_ptr().add(112) as *mut usize, 64 * 1024 * 1024);
            assert_eq!(SetInformationJobObject(job, 9, ext_mem.as_ptr() as *const c_void, 144), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            std::ptr::write_unaligned(ext_mem.as_mut_ptr().add(16) as *mut u32, JOB_OBJECT_LIMIT_JOB_MEMORY);
            std::ptr::write_unaligned(ext_mem.as_mut_ptr().add(120) as *mut usize, 128 * 1024 * 1024);
            assert_eq!(SetInformationJobObject(job, 9, ext_mem.as_ptr() as *const c_void, 144), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // Set enforced extended limits (KILL_ON_JOB_CLOSE | ACTIVE_PROCESS=1).
            let mut ext = [0u8; 144];
            let flags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            std::ptr::write_unaligned(ext.as_mut_ptr().add(16) as *mut u32, flags);
            std::ptr::write_unaligned(ext.as_mut_ptr().add(40) as *mut u32, 1u32); // ActiveProcessLimit = 1
            assert_eq!(SetInformationJobObject(job, 9, ext.as_ptr() as *const c_void, 144), TRUE);

            // Assign current process.
            assert_eq!(AssignProcessToJobObject(job, handles::CURRENT_PROCESS), TRUE);
            assert_eq!(IsProcessInJob(handles::CURRENT_PROCESS, job, &mut in_job), TRUE);
            assert_eq!(in_job, TRUE);
            assert_eq!(IsProcessInJob(handles::CURRENT_PROCESS, std::ptr::null_mut(), &mut in_job), TRUE);
            assert_eq!(in_job, TRUE);

            // Query back JobObjectExtendedLimitInformation (class 9).
            let mut out_ext = [0u8; 144];
            let mut ret_len = 0u32;
            assert_eq!(QueryInformationJobObject(job, 9, out_ext.as_mut_ptr() as *mut c_void, 144, &mut ret_len), TRUE);
            assert_eq!(ret_len, 144);
            assert_eq!(std::ptr::read_unaligned(out_ext.as_ptr().add(16) as *const u32), flags);
            assert_eq!(std::ptr::read_unaligned(out_ext.as_ptr().add(40) as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned(out_ext.as_ptr().add(112) as *const usize), 0);
            assert_eq!(std::ptr::read_unaligned(out_ext.as_ptr().add(120) as *const usize), 0);
            assert!(std::ptr::read_unaligned(out_ext.as_ptr().add(128) as *const usize) > 0);
            assert!(std::ptr::read_unaligned(out_ext.as_ptr().add(136) as *const usize) > 0);

            // Burn a small amount of real CPU time so getrusage(RUSAGE_SELF) advances visibly.
            let mut spin: u64 = 1;
            let spin_start = std::time::Instant::now();
            while spin_start.elapsed() < std::time::Duration::from_millis(5) {
                spin = spin.wrapping_mul(6364136223846793005).wrapping_add(1);
                std::hint::black_box(spin);
            }

            // Query JobObjectBasicAccountingInformation (class 1) at the exact Windows ABI offsets:
            // +0 TotalUserTime, +8 TotalKernelTime, +16 ThisPeriodTotalUserTime, +24 ThisPeriodTotalKernelTime,
            // +32 TotalPageFaultCount, +36 TotalProcesses, +40 ActiveProcesses, +44 TotalTerminatedProcesses.
            let mut acct = [0u8; 48];
            assert_eq!(QueryInformationJobObject(job, 1, acct.as_mut_ptr() as *mut c_void, 48, &mut ret_len), TRUE);
            assert_eq!(ret_len, 48);
            let total_user = std::ptr::read_unaligned(acct.as_ptr().add(0) as *const u64);
            let total_kernel = std::ptr::read_unaligned(acct.as_ptr().add(8) as *const u64);
            let period_user = std::ptr::read_unaligned(acct.as_ptr().add(16) as *const u64);
            let period_kernel = std::ptr::read_unaligned(acct.as_ptr().add(24) as *const u64);
            assert!(total_user + total_kernel > 0, "expected real CPU time accounting after busy spin");
            assert_eq!(period_user, total_user);
            assert_eq!(period_kernel, total_kernel);
            assert_eq!(std::ptr::read_unaligned(acct.as_ptr().add(36) as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned(acct.as_ptr().add(40) as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned(acct.as_ptr().add(44) as *const u32), 0);

            // JobObjectBasicAndIoAccountingInformation (class 8) honestly fails with ERROR_NOT_SUPPORTED
            // until real per-job I/O accounting is wired.
            let mut acct_io = [0u8; 96];
            ret_len = 99;
            assert_eq!(QueryInformationJobObject(job, 8, acct_io.as_mut_ptr() as *mut c_void, 96, &mut ret_len), FALSE);
            assert_eq!(ret_len, 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // Query JobObjectBasicProcessIdList (class 3).
            let mut pid_list = [0u8; 32];
            assert_eq!(QueryInformationJobObject(job, 3, pid_list.as_mut_ptr() as *mut c_void, 32, &mut ret_len), TRUE);
            assert_eq!(std::ptr::read_unaligned(pid_list.as_ptr() as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned(pid_list.as_ptr().add(4) as *const u32), 1);
            assert_eq!(std::ptr::read_unaligned(pid_list.as_ptr().add(8) as *const usize), std::process::id() as usize);

            // JobObjectCpuRateControlInformation (class 15): validates 8-byte ABI, rejects enabled
            // CPU caps honestly with ERROR_NOT_SUPPORTED, and accepts disabled (0) cleanly.
            let mut cpu_rate = [0u8; 8];
            std::ptr::write_unaligned(cpu_rate.as_mut_ptr() as *mut u32, 0x05u32); // ENABLE | HARD_CAP
            std::ptr::write_unaligned(cpu_rate.as_mut_ptr().add(4) as *mut u32, 5000u32); // 50%
            assert_eq!(SetInformationJobObject(job, 15, cpu_rate.as_ptr() as *const c_void, 12), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_LENGTH);
            assert_eq!(SetInformationJobObject(job, 15, cpu_rate.as_ptr() as *const c_void, 8), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let zero_cpu = [0u8; 8];
            assert_eq!(SetInformationJobObject(job, 15, zero_cpu.as_ptr() as *const c_void, 8), TRUE);
            let mut out_cpu = [0xFFu8; 8];
            assert_eq!(QueryInformationJobObject(job, 15, out_cpu.as_mut_ptr() as *mut c_void, 8, &mut ret_len), TRUE);
            assert_eq!(ret_len, 8);
            assert_eq!(out_cpu, zero_cpu);

            // JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS and notification limits are unsupported.
            let ui_mask = 8u32;
            assert_eq!(SetInformationJobObject(job, 4, &ui_mask as *const u32 as *const c_void, 4), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let ui_zero = 0u32;
            assert_eq!(SetInformationJobObject(job, 4, &ui_zero as *const u32 as *const c_void, 4), TRUE);
            let notif = [0u8; 72];
            assert_eq!(SetInformationJobObject(job, 12, notif.as_ptr() as *const c_void, 72), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // Wrong struct size -> ERROR_BAD_LENGTH.
            assert_eq!(SetInformationJobObject(job, 2, ext.as_ptr() as *const c_void, 16), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_LENGTH);

            // Unknown info class -> ERROR_INVALID_PARAMETER.
            assert_eq!(SetInformationJobObject(job, 999, ext.as_ptr() as *const c_void, 4), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // JOB_OBJECT_LIMIT_AFFINITY restricts GetProcessAffinityMask, SetProcessAffinityMask,
            // and SetThreadAffinityMask for assigned processes.
            let mut orig_pm = 0usize;
            let mut orig_sm = 0usize;
            assert_eq!(GetProcessAffinityMask(handles::CURRENT_PROCESS, &mut orig_pm, &mut orig_sm), TRUE);
            if orig_sm >= 0x3 {
                let mut aff_basic = [0u8; 64];
                std::ptr::write_unaligned(
                    aff_basic.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_AFFINITY,
                );
                std::ptr::write_unaligned(aff_basic.as_mut_ptr().add(40) as *mut u32, 1u32);
                std::ptr::write_unaligned(aff_basic.as_mut_ptr().add(48) as *mut usize, 0x1usize);
                assert_eq!(SetInformationJobObject(job, 2, aff_basic.as_ptr() as *const c_void, 64), TRUE);

                let mut pm_now = 0usize;
                let mut sm_now = 0usize;
                assert_eq!(GetProcessAffinityMask(handles::CURRENT_PROCESS, &mut pm_now, &mut sm_now), TRUE);
                assert_eq!(pm_now, 0x1);
                // Disallowed CPU bit 1 rejected by both SetThreadAffinityMask and SetProcessAffinityMask.
                assert_eq!(crate::kernel32::threads::SetThreadAffinityMask(handles::CURRENT_THREAD, 0x2), 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(SetProcessAffinityMask(handles::CURRENT_PROCESS, orig_sm), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

                // Clear basic affinity limit and verify JobObjectGroupInformationEx (class 14)
                // enforces its restricted group-0 CPU mask identically.
                std::ptr::write_unaligned(aff_basic.as_mut_ptr().add(16) as *mut u32, JOB_OBJECT_LIMIT_ACTIVE_PROCESS);
                assert_eq!(SetInformationJobObject(job, 2, aff_basic.as_ptr() as *const c_void, 64), TRUE);
                assert_eq!(SetProcessAffinityMask(handles::CURRENT_PROCESS, orig_sm), TRUE);

                let mut ga = [0u8; 16];
                std::ptr::write_unaligned(ga.as_mut_ptr() as *mut usize, 0x1usize); // mask = CPU 0, group = 0
                assert_eq!(SetInformationJobObject(job, 14, ga.as_ptr() as *const c_void, 16), TRUE);
                assert_eq!(GetProcessAffinityMask(handles::CURRENT_PROCESS, &mut pm_now, &mut sm_now), TRUE);
                assert_eq!(pm_now, 0x1);
                assert_eq!(crate::kernel32::threads::SetThreadAffinityMask(handles::CURRENT_THREAD, 0x2), 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(SetProcessAffinityMask(handles::CURRENT_PROCESS, orig_sm), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

                // Setting JOB_OBJECT_LIMIT_AFFINITY (class 2 or class 9) to a mask disjoint from
                // the existing JobObjectGroupInformationEx mask (0x1) must be rejected instead of
                // clearing the effective affinity constraint.
                std::ptr::write_unaligned(
                    aff_basic.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_AFFINITY,
                );
                std::ptr::write_unaligned(aff_basic.as_mut_ptr().add(48) as *mut usize, 0x2usize);
                assert_eq!(SetInformationJobObject(job, 2, aff_basic.as_ptr() as *const c_void, 64), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                let mut disjoint_ext = [0u8; 144];
                disjoint_ext[..64].copy_from_slice(&aff_basic);
                assert_eq!(SetInformationJobObject(job, 9, disjoint_ext.as_ptr() as *const c_void, 144), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                // Existing group affinity restriction (0x1) remains intact after the rejected updates.
                assert_eq!(GetProcessAffinityMask(handles::CURRENT_PROCESS, &mut pm_now, &mut sm_now), TRUE);
                assert_eq!(pm_now, 0x1);
                assert_eq!(SetProcessAffinityMask(handles::CURRENT_PROCESS, orig_sm), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

                // Cross-job affinity compatibility: assigning self to a second job with a disjoint
                // mask (0x2 vs existing 0x1) must fail instead of clearing the combined constraint,
                // and updating a second assigned job to a disjoint mask must likewise be rejected.
                let job2 = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                assert!(!job2.is_null());
                let mut ga2 = [0u8; 16];
                std::ptr::write_unaligned(ga2.as_mut_ptr() as *mut usize, 0x2usize);
                assert_eq!(SetInformationJobObject(job2, 14, ga2.as_ptr() as *const c_void, 16), TRUE);
                assert_eq!(AssignProcessToJobObject(job2, handles::CURRENT_PROCESS), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                // Compatible wider mask (0x3) succeeds while preserving the intersected 0x1 restriction.
                std::ptr::write_unaligned(ga2.as_mut_ptr() as *mut usize, 0x3usize);
                assert_eq!(SetInformationJobObject(job2, 14, ga2.as_ptr() as *const c_void, 16), TRUE);
                assert_eq!(AssignProcessToJobObject(job2, handles::CURRENT_PROCESS), TRUE);
                assert_eq!(GetProcessAffinityMask(handles::CURRENT_PROCESS, &mut pm_now, &mut sm_now), TRUE);
                assert_eq!(pm_now, 0x1);
                // Updating job2 to disjoint mask 0x2 (via class 14 or class 2) must fail.
                std::ptr::write_unaligned(ga2.as_mut_ptr() as *mut usize, 0x2usize);
                assert_eq!(SetInformationJobObject(job2, 14, ga2.as_ptr() as *const c_void, 16), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(SetInformationJobObject(job2, 2, aff_basic.as_ptr() as *const c_void, 64), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                // Restore job2 to unrestricted full mask + SILENT_BREAKAWAY_OK before closing so it
                // never constrains subsequent tests in this binary.
                std::ptr::write_unaligned(ga2.as_mut_ptr() as *mut usize, orig_sm);
                assert_eq!(SetInformationJobObject(job2, 14, ga2.as_ptr() as *const c_void, 16), TRUE);
                let mut job2_clear = [0u8; 64];
                std::ptr::write_unaligned(
                    job2_clear.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
                );
                assert_eq!(SetInformationJobObject(job2, 2, job2_clear.as_ptr() as *const c_void, 64), TRUE);
                assert_eq!(crate::kernel32::threads::CloseHandle(job2), TRUE);

                // GetProcessAffinityMask on a child handle fails honestly with ERROR_NOT_SUPPORTED
                // rather than leaking the parent's restricted affinity mask.
                let child_probe = make_test_child_handle(99990, "C:\\Games\\AffinityProbe.exe");
                let mut child_pm = 0usize;
                let mut child_sm = 0usize;
                assert_eq!(GetProcessAffinityMask(child_probe, &mut child_pm, &mut child_sm), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(GetPriorityClass(child_probe), 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(SetPriorityClass(child_probe, 0x20), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(crate::kernel32::threads::CloseHandle(child_probe), TRUE);

                // Restore full group-0 affinity mask before continuing.
                std::ptr::write_unaligned(ga.as_mut_ptr() as *mut usize, orig_sm);
                assert_eq!(SetInformationJobObject(job, 14, ga.as_ptr() as *const c_void, 16), TRUE);
            }

            // JOB_OBJECT_LIMIT_PRIORITY_CLASS applies the priority class AND blocks subsequent
            // SetPriorityClass attempts from escaping it (both class 2 and class 9), as well as
            // rejecting conflicting priority classes across jobs.
            {
                let orig_prio = GetPriorityClass(handles::CURRENT_PROCESS);
                let mut prio_basic = [0u8; 64];
                std::ptr::write_unaligned(
                    prio_basic.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_PRIORITY_CLASS,
                );
                std::ptr::write_unaligned(prio_basic.as_mut_ptr().add(40) as *mut u32, 1u32);
                std::ptr::write_unaligned(prio_basic.as_mut_ptr().add(56) as *mut u32, 0x4000u32); // BELOW_NORMAL
                assert_eq!(SetInformationJobObject(job, 2, prio_basic.as_ptr() as *const c_void, 64), TRUE);
                assert_eq!(GetPriorityClass(handles::CURRENT_PROCESS), 0x4000);
                // Changing priority class to HIGH (0x80) is rejected with ERROR_ACCESS_DENIED.
                assert_eq!(SetPriorityClass(handles::CURRENT_PROCESS, 0x80), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
                assert_eq!(GetPriorityClass(handles::CURRENT_PROCESS), 0x4000);
                // Setting the exact job-locked class succeeds idempotently.
                assert_eq!(SetPriorityClass(handles::CURRENT_PROCESS, 0x4000), TRUE);
                // Assigning self to a second job with a conflicting priority class is rejected.
                let pjob2 = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                assert!(!pjob2.is_null());
                let mut p2_ext = [0u8; 144];
                std::ptr::write_unaligned(
                    p2_ext.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_PRIORITY_CLASS,
                );
                std::ptr::write_unaligned(p2_ext.as_mut_ptr().add(56) as *mut u32, 0x80u32); // HIGH
                assert_eq!(SetInformationJobObject(pjob2, 9, p2_ext.as_ptr() as *const c_void, 144), TRUE);
                assert_eq!(AssignProcessToJobObject(pjob2, handles::CURRENT_PROCESS), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(crate::kernel32::threads::CloseHandle(pjob2), TRUE);
                // Clearing JOB_OBJECT_LIMIT_PRIORITY_CLASS restores SetPriorityClass control.
                std::ptr::write_unaligned(
                    prio_basic.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                );
                assert_eq!(SetInformationJobObject(job, 2, prio_basic.as_ptr() as *const c_void, 64), TRUE);
                assert_eq!(SetPriorityClass(handles::CURRENT_PROCESS, orig_prio), TRUE);
                assert_eq!(GetPriorityClass(handles::CURRENT_PROCESS), orig_prio);
            }

            // JOB_OBJECT_LIMIT_ACTIVE_PROCESS with ActiveProcessLimit == 0 enforces a zero quota
            // rather than treating 0 as unlimited (both on direct assignment and child inheritance).
            {
                let zero_job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                assert!(!zero_job.is_null());
                let mut zero_basic = [0u8; 64];
                std::ptr::write_unaligned(
                    zero_basic.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                );
                // ActiveProcessLimit at offset +40 stays 0.
                assert_eq!(SetInformationJobObject(zero_job, 2, zero_basic.as_ptr() as *const c_void, 64), TRUE);
                assert_eq!(AssignProcessToJobObject(zero_job, handles::CURRENT_PROCESS), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_QUOTA);
                let zero_child_h = make_test_child_handle(99990, "C:\\Games\\ZeroQuota.exe");
                assert_eq!(AssignProcessToJobObject(zero_job, zero_child_h), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_QUOTA);
                assert_eq!(crate::kernel32::threads::CloseHandle(zero_child_h), TRUE);
                assert_eq!(crate::kernel32::threads::CloseHandle(zero_job), TRUE);
            }

            // Concurrent SetProcessAffinityMask vs job-limit updates never leave the process
            // with an affinity mask violating an active job restriction.
            if orig_sm >= 0x3 {
                let mut race_basic = [0u8; 64];
                std::ptr::write_unaligned(
                    race_basic.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_AFFINITY,
                );
                std::ptr::write_unaligned(race_basic.as_mut_ptr().add(40) as *mut u32, 1u32);
                std::ptr::write_unaligned(race_basic.as_mut_ptr().add(48) as *mut usize, 0x1usize);
                let job_raw = job as usize;
                let barrier = Arc::new(std::sync::Barrier::new(2));
                let b2 = Arc::clone(&barrier);
                let setter = std::thread::spawn(move || {
                    b2.wait();
                    for _ in 0..64 {
                        let _ = SetProcessAffinityMask(handles::CURRENT_PROCESS, orig_sm);
                    }
                });
                barrier.wait();
                assert_eq!(
                    SetInformationJobObject(job_raw as HANDLE, 2, race_basic.as_ptr() as *const c_void, 64),
                    TRUE
                );
                setter.join().unwrap();
                assert_eq!(current_process_affinity_mask(), 0x1);
                // Clear JOB_OBJECT_LIMIT_AFFINITY and restore full mask.
                std::ptr::write_unaligned(
                    race_basic.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                );
                assert_eq!(SetInformationJobObject(job, 2, race_basic.as_ptr() as *const c_void, 64), TRUE);
                assert_eq!(SetProcessAffinityMask(handles::CURRENT_PROCESS, orig_sm), TRUE);
            }

            // Child creation enforces ActiveProcessLimit, CREATE_BREAKAWAY_FROM_JOB /
            // SILENT_BREAKAWAY_OK, and honestly rejects unsupported cross-process job inheritance.
            #[cfg(not(target_os = "ios"))]
            {
                // ActiveProcessLimit == 0 on a job containing self rejects child spawn with ERROR_NOT_ENOUGH_QUOTA.
                let mut zero_inh = [0u8; 64];
                std::ptr::write_unaligned(
                    zero_inh.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                );
                assert_eq!(SetInformationJobObject(job, 2, zero_inh.as_ptr() as *const c_void, 64), TRUE);
                assert_eq!(check_parent_jobs_for_child_spawn(0), Err(err::ERROR_NOT_ENOUGH_QUOTA));
                std::ptr::write_unaligned(zero_inh.as_mut_ptr().add(40) as *mut u32, 1u32);
                assert_eq!(SetInformationJobObject(job, 2, zero_inh.as_ptr() as *const c_void, 64), TRUE);

                // ActiveProcessLimit == 1 is already saturated by CURRENT_PROCESS -> ERROR_NOT_ENOUGH_QUOTA.
                assert_eq!(check_parent_jobs_for_child_spawn(0), Err(err::ERROR_NOT_ENOUGH_QUOTA));
                // CREATE_BREAKAWAY_FROM_JOB without BREAKAWAY_OK -> ERROR_ACCESS_DENIED.
                assert_eq!(
                    check_parent_jobs_for_child_spawn(CREATE_BREAKAWAY_FROM_JOB),
                    Err(err::ERROR_ACCESS_DENIED)
                );

                // Allow 2 active processes + BREAKAWAY_OK: explicit breakaway succeeds, while
                // non-breakaway child inheritance fails honestly with ERROR_NOT_SUPPORTED.
                std::ptr::write_unaligned(
                    ext.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_BREAKAWAY_OK,
                );
                std::ptr::write_unaligned(ext.as_mut_ptr().add(40) as *mut u32, 2u32);
                assert_eq!(SetInformationJobObject(job, 9, ext.as_ptr() as *const c_void, 144), TRUE);

                assert_eq!(check_parent_jobs_for_child_spawn(CREATE_BREAKAWAY_FROM_JOB), Ok(()));
                assert_eq!(check_parent_jobs_for_child_spawn(0), Err(err::ERROR_NOT_SUPPORTED));

                // Direct AssignProcessToJobObject attaches a child to `job` for parent-side
                // quota/termination/IOCP tracking, enforces class-9/affinity child guards.
                let inh_child = Arc::new(ChildProcessObj {
                    pid: 99991,
                    exe_win: "C:\\Games\\AssignedChild.exe".to_string(),
                    exit_code: handles::Guarded::new(None),
                    terminated_code: handles::Guarded::new(None),
                    os_pid: std::sync::atomic::AtomicI32::new(0),
                });
                let inh_h = handles::insert(Arc::clone(&inh_child) as Arc<dyn KObject>);
                assert_eq!(AssignProcessToJobObject(job, inh_h), TRUE);
                let mut inh_in_job: BOOL = FALSE;
                assert_eq!(IsProcessInJob(inh_h, job, &mut inh_in_job), TRUE);
                assert_eq!(inh_in_job, TRUE);
                // With a child member present, JobObjectExtendedLimitInformation (class 9) fails
                // honestly with ERROR_NOT_SUPPORTED rather than omitting child memory peaks.
                let mut child_ext = [0u8; 144];
                assert_eq!(QueryInformationJobObject(job, 9, child_ext.as_mut_ptr() as *mut c_void, 144, &mut ret_len), FALSE);
                assert_eq!(ret_len, 0);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                // ActiveProcessLimit == 2 is now saturated (self + assigned child).
                assert_eq!(check_parent_jobs_for_child_spawn(0), Err(err::ERROR_NOT_ENOUGH_QUOTA));
                // While a live child belongs to the job, setting restricted affinity (class 2/9/14)
                // or priority class fails honestly with ERROR_NOT_SUPPORTED.
                if orig_sm >= 0x3 {
                    let mut child_aff = [0u8; 64];
                    std::ptr::write_unaligned(
                        child_aff.as_mut_ptr().add(16) as *mut u32,
                        JOB_OBJECT_LIMIT_AFFINITY,
                    );
                    std::ptr::write_unaligned(child_aff.as_mut_ptr().add(48) as *mut usize, 0x1usize);
                    assert_eq!(SetInformationJobObject(job, 2, child_aff.as_ptr() as *const c_void, 64), FALSE);
                    assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                    let mut child_ga = [0u8; 16];
                    std::ptr::write_unaligned(child_ga.as_mut_ptr() as *mut usize, 0x1usize);
                    assert_eq!(SetInformationJobObject(job, 14, child_ga.as_ptr() as *const c_void, 16), FALSE);
                    assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                }
                inh_child.finish_reaped(Some(0), 0);
                assert_eq!(crate::kernel32::threads::CloseHandle(inh_h), TRUE);

                // Assigning a child to a job that already has restricted affinity (class 2 or 14)
                // fails honestly with ERROR_NOT_SUPPORTED instead of leaving the child unrestricted.
                if orig_sm >= 0x3 {
                    let rjob = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                    assert!(!rjob.is_null());
                    let mut rga = [0u8; 16];
                    std::ptr::write_unaligned(rga.as_mut_ptr() as *mut usize, 0x1usize);
                    assert_eq!(SetInformationJobObject(rjob, 14, rga.as_ptr() as *const c_void, 16), TRUE);
                    let rej_child = make_test_child_handle(99992, "C:\\Games\\RejectedChild.exe");
                    assert_eq!(AssignProcessToJobObject(rjob, rej_child), FALSE);
                    assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                    assert_eq!(crate::kernel32::threads::CloseHandle(rej_child), TRUE);
                    assert_eq!(crate::kernel32::threads::CloseHandle(rjob), TRUE);
                }
            }

            // Switch to SILENT_BREAKAWAY_OK (clearing KILL_ON_JOB_CLOSE, ACTIVE_PROCESS, and AFFINITY)
            // before closing in-process so subsequent tests in this binary can still spawn children
            // freely and keep unrestricted affinity while this retained job remains queryable.
            std::ptr::write_unaligned(ext.as_mut_ptr().add(16) as *mut u32, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK);
            std::ptr::write_unaligned(ext.as_mut_ptr().add(40) as *mut u32, 0u32);
            assert_eq!(SetInformationJobObject(job, 9, ext.as_ptr() as *const c_void, 144), TRUE);
            assert_eq!(SetProcessAffinityMask(handles::CURRENT_PROCESS, orig_pm), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(job), TRUE);

            // Closing the last job handle without KILL_ON_JOB_CLOSE retains the job while
            // assigned processes remain alive: IsProcessInJob(self, NULL) and
            // QueryInformationJobObject(NULL, ...) must continue to see this job.
            in_job = FALSE;
            assert_eq!(IsProcessInJob(handles::CURRENT_PROCESS, std::ptr::null_mut(), &mut in_job), TRUE);
            assert_eq!(in_job, TRUE);
            let mut out_basic_after_close = [0u8; 64];
            assert_eq!(
                QueryInformationJobObject(
                    std::ptr::null_mut(),
                    2,
                    out_basic_after_close.as_mut_ptr() as *mut c_void,
                    64,
                    &mut ret_len,
                ),
                TRUE
            );
            assert_eq!(
                std::ptr::read_unaligned(out_basic_after_close.as_ptr().add(16) as *const u32),
                JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK
            );
            #[cfg(not(target_os = "ios"))]
            assert_eq!(check_parent_jobs_for_child_spawn(0), Ok(()));

            // Named job objects release namespace ownership when the last handle closes.
            let jname = to_wide_z("Local\\KernelCoreNamedJobTest");
            let nj1 = CreateJobObjectW(std::ptr::null_mut(), jname.as_ptr());
            assert!(!nj1.is_null());
            assert_eq!(crate::teb::last_error(), 0);
            let mut nj_basic = [0u8; 64];
            std::ptr::write_unaligned(nj_basic.as_mut_ptr().add(16) as *mut u32, JOB_OBJECT_LIMIT_ACTIVE_PROCESS);
            std::ptr::write_unaligned(nj_basic.as_mut_ptr().add(40) as *mut u32, 3u32);
            assert_eq!(SetInformationJobObject(nj1, 2, nj_basic.as_ptr() as *const c_void, 64), TRUE);
            let nj2 = CreateJobObjectW(std::ptr::null_mut(), jname.as_ptr());
            assert!(!nj2.is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(crate::kernel32::threads::CloseHandle(nj1), TRUE);
            assert_eq!(crate::kernel32::threads::CloseHandle(nj2), TRUE);
            // OpenJobObject fails once all handles have closed.
            assert!(OpenJobObjectW(0x1F001F, FALSE, jname.as_ptr()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            // Recreating with the same name yields a brand-new job with fresh zeroed state.
            let nj3 = CreateJobObjectW(std::ptr::null_mut(), jname.as_ptr());
            assert!(!nj3.is_null());
            assert_eq!(crate::teb::last_error(), 0);
            let mut fresh_basic = [0xFFu8; 64];
            assert_eq!(QueryInformationJobObject(nj3, 2, fresh_basic.as_mut_ptr() as *mut c_void, 64, &mut ret_len), TRUE);
            assert_eq!(fresh_basic, [0u8; 64]);
            assert_eq!(crate::kernel32::threads::CloseHandle(nj3), TRUE);

            // JobObjectAssociateCompletionPortInformation (class 7) delivers real IOCP
            // notifications on process assignment and child exit (including ACTIVE_PROCESS_ZERO).
            #[cfg(not(target_os = "ios"))]
            {
                let iocp = crate::kernel32::file::CreateIoCompletionPort(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null_mut(),
                    0,
                    0,
                );
                assert!(!iocp.is_null());
                let cjob = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                assert!(!cjob.is_null());

                // Bogus port handle -> ERROR_INVALID_HANDLE.
                let mut assoc = [0u8; 16];
                std::ptr::write_unaligned(assoc.as_mut_ptr() as *mut usize, 0xCAFE_1234usize);
                std::ptr::write_unaligned(assoc.as_mut_ptr().add(8) as *mut HANDLE, 0xDEADusize as HANDLE);
                assert_eq!(SetInformationJobObject(cjob, 7, assoc.as_ptr() as *const c_void, 16), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

                // Valid IOCP association succeeds; re-associating a non-null port fails with ERROR_INVALID_PARAMETER.
                std::ptr::write_unaligned(assoc.as_mut_ptr().add(8) as *mut HANDLE, iocp);
                assert_eq!(SetInformationJobObject(cjob, 7, assoc.as_ptr() as *const c_void, 16), TRUE);
                assert_eq!(SetInformationJobObject(cjob, 7, assoc.as_ptr() as *const c_void, 16), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

                let child_obj = Arc::new(ChildProcessObj {
                    pid: 77777,
                    exe_win: "C:\\Games\\Worker.exe".to_string(),
                    exit_code: handles::Guarded::new(None),
                    terminated_code: handles::Guarded::new(None),
                    os_pid: std::sync::atomic::AtomicI32::new(0),
                });
                let child_h = handles::insert(Arc::clone(&child_obj) as Arc<dyn KObject>);
                assert_eq!(AssignProcessToJobObject(cjob, child_h), TRUE);

                let mut msg: u32 = 0;
                let mut key: usize = 0;
                let mut ov: *mut crate::kernel32::file::OVERLAPPED = std::ptr::null_mut();
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!(msg, JOB_OBJECT_MSG_NEW_PROCESS);
                assert_eq!(key, 0xCAFE_1234);
                assert_eq!(ov as usize, 77777);

                // Child exit posts EXIT_PROCESS followed by ACTIVE_PROCESS_ZERO.
                child_obj.finish_reaped(Some(0), 0);
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!(msg, JOB_OBJECT_MSG_EXIT_PROCESS);
                assert_eq!(key, 0xCAFE_1234);
                assert_eq!(ov as usize, 77777);

                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!(msg, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO);
                assert_eq!(key, 0xCAFE_1234);
                assert_eq!(ov as usize, 0);

                // NULL completion port disassociates cleanly.
                std::ptr::write_unaligned(assoc.as_mut_ptr().add(8) as *mut HANDLE, std::ptr::null_mut());
                assert_eq!(SetInformationJobObject(cjob, 7, assoc.as_ptr() as *const c_void, 16), TRUE);

                assert_eq!(crate::kernel32::threads::CloseHandle(child_h), TRUE);
                assert_eq!(crate::kernel32::threads::CloseHandle(cjob), TRUE);

                // Associating a completion port AFTER processes are already assigned must
                // immediately post JOB_OBJECT_MSG_NEW_PROCESS for each existing active member.
                let cjob2 = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                assert!(!cjob2.is_null());
                let pre_child = Arc::new(ChildProcessObj {
                    pid: 77778,
                    exe_win: "C:\\Games\\PreAssigned.exe".to_string(),
                    exit_code: handles::Guarded::new(None),
                    terminated_code: handles::Guarded::new(None),
                    os_pid: std::sync::atomic::AtomicI32::new(0),
                });
                let pre_h = handles::insert(Arc::clone(&pre_child) as Arc<dyn KObject>);
                assert_eq!(AssignProcessToJobObject(cjob2, pre_h), TRUE);
                let mut assoc2 = [0u8; 16];
                std::ptr::write_unaligned(assoc2.as_mut_ptr() as *mut usize, 0xBEEF_5678usize);
                std::ptr::write_unaligned(assoc2.as_mut_ptr().add(8) as *mut HANDLE, iocp);
                assert_eq!(SetInformationJobObject(cjob2, 7, assoc2.as_ptr() as *const c_void, 16), TRUE);
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!(msg, JOB_OBJECT_MSG_NEW_PROCESS);
                assert_eq!(key, 0xBEEF_5678);
                assert_eq!(ov as usize, 77778);
                pre_child.finish_reaped(Some(0), 0);
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!(msg, JOB_OBJECT_MSG_EXIT_PROCESS);
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!(msg, JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO);
                assert_eq!(crate::kernel32::threads::CloseHandle(pre_h), TRUE);
                assert_eq!(crate::kernel32::threads::CloseHandle(cjob2), TRUE);

                // A job with a live child stays alive after its last handle closes until the child exits
                // (delivering IOCP exit/zero notifications and then releasing cleanly).
                let cjob2 = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                assert!(!cjob2.is_null());
                std::ptr::write_unaligned(assoc.as_mut_ptr() as *mut usize, 0xBEEF_5678usize);
                std::ptr::write_unaligned(assoc.as_mut_ptr().add(8) as *mut HANDLE, iocp);
                assert_eq!(SetInformationJobObject(cjob2, 7, assoc.as_ptr() as *const c_void, 16), TRUE);
                let child_obj2 = Arc::new(ChildProcessObj {
                    pid: 88888,
                    exe_win: "C:\\Games\\Worker2.exe".to_string(),
                    exit_code: handles::Guarded::new(None),
                    terminated_code: handles::Guarded::new(None),
                    os_pid: std::sync::atomic::AtomicI32::new(0),
                });
                let child_h2 = handles::insert(Arc::clone(&child_obj2) as Arc<dyn KObject>);
                assert_eq!(AssignProcessToJobObject(cjob2, child_h2), TRUE);
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!((msg, key, ov as usize), (JOB_OBJECT_MSG_NEW_PROCESS, 0xBEEF_5678, 88888));

                // Close the last job handle while child 2 is still running.
                assert_eq!(crate::kernel32::threads::CloseHandle(cjob2), TRUE);
                let mut child2_in_job: BOOL = FALSE;
                assert_eq!(IsProcessInJob(child_h2, std::ptr::null_mut(), &mut child2_in_job), TRUE);
                assert_eq!(child2_in_job, TRUE);

                // Once child 2 exits, the retained job still delivers EXIT_PROCESS + ACTIVE_PROCESS_ZERO
                // and is then destroyed so IsProcessInJob(child_h2, NULL) returns FALSE.
                child_obj2.finish_reaped(Some(0), 0);
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!((msg, key, ov as usize), (JOB_OBJECT_MSG_EXIT_PROCESS, 0xBEEF_5678, 88888));
                assert_eq!(crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut msg, &mut key, &mut ov, 1000), TRUE);
                assert_eq!((msg, key, ov as usize), (JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO, 0xBEEF_5678, 0));
                assert_eq!(IsProcessInJob(child_h2, std::ptr::null_mut(), &mut child2_in_job), TRUE);
                assert_eq!(child2_in_job, FALSE);

                assert_eq!(crate::kernel32::threads::CloseHandle(child_h2), TRUE);
                assert_eq!(crate::kernel32::threads::CloseHandle(iocp), TRUE);
            }
        }
    }

    pub(crate) fn make_test_child_handle(pid: u32, exe_win: &str) -> HANDLE {
        let obj = Arc::new(ChildProcessObj {
            pid,
            exe_win: exe_win.to_string(),
            exit_code: handles::Guarded::new(None),
            #[cfg(not(target_os = "ios"))]
            terminated_code: handles::Guarded::new(None),
            #[cfg(not(target_os = "ios"))]
            os_pid: std::sync::atomic::AtomicI32::new(0),
        });
        handles::insert(obj)
    }

    pub(crate) fn make_test_child_thread_handle(pid: u32, tid: u32) -> HANDLE {
        let proc_obj = Arc::new(ChildProcessObj {
            pid,
            exe_win: "C:\\Games\\Child.exe".to_string(),
            exit_code: handles::Guarded::new(None),
            #[cfg(not(target_os = "ios"))]
            terminated_code: handles::Guarded::new(None),
            #[cfg(not(target_os = "ios"))]
            os_pid: std::sync::atomic::AtomicI32::new(0),
        });
        handles::insert(Arc::new(ChildThreadObj { tid, process: proc_obj }))
    }

    #[test]
    fn job_object_kill_on_close_terminates_current_process_on_last_handle() {
        const ENV_KEY: &str = "WIN32_RT_TEST_JOB_KILL_SELF";
        if std::env::var_os(ENV_KEY).is_some() {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                assert!(!job.is_null());
                let mut ext = [0u8; 144];
                std::ptr::write_unaligned(
                    ext.as_mut_ptr().add(16) as *mut u32,
                    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                );
                assert_eq!(SetInformationJobObject(job, 9, ext.as_ptr() as *const c_void, 144), TRUE);
                assert_eq!(AssignProcessToJobObject(job, handles::CURRENT_PROCESS), TRUE);
                // Closing the last handle must terminate this process with code 1 and never return.
                let _ = crate::kernel32::threads::CloseHandle(job);
                std::process::exit(99);
            }
        }
        let exe = std::env::current_exe().expect("current_exe");
        let status = std::process::Command::new(exe)
            .env(ENV_KEY, "1")
            .arg("--exact")
            .arg("kernel32::process::tests::job_object_kill_on_close_terminates_current_process_on_last_handle")
            .arg("--nocapture")
            .status()
            .expect("spawn job kill-on-close child");
        assert_eq!(
            status.code(),
            Some(1),
            "closing last handle of KILL_ON_JOB_CLOSE job containing self must terminate process with code 1"
        );
    }

    #[test]
    fn format_message_from_module_rt_messagetable_unicode_and_ansi() {
        // Build a minimal in-memory PE32+ image containing an RT_MESSAGETABLE (type 11, id 1, lang 0x0409)
        // with two blocks: a Unicode block [0x1000..=0x1001] and an ANSI block [0x2000..=0x2000].
        let mut pe = vec![0u8; 0x2000];
        pe[0] = b'M';
        pe[1] = b'Z';
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes()); // e_lfanew = 0x80
        let nt = 0x80usize;
        pe[nt..nt + 4].copy_from_slice(b"PE\0\0");
        pe[nt + 4..nt + 6].copy_from_slice(&0x8664u16.to_le_bytes());
        pe[nt + 20..nt + 22].copy_from_slice(&0xF0u16.to_le_bytes()); // SizeOfOptionalHeader
        let opt = nt + 24;
        pe[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        pe[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        // DataDirectory[2] (Resource Table) at opt + 112 + 2*8 = opt + 128
        let rsrc_rva = 0x1000u32;
        pe[opt + 128..opt + 132].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[opt + 132..opt + 136].copy_from_slice(&0x1000u32.to_le_bytes());

        // 3-level resource directory at rsrc_rva with 3 RT_MESSAGETABLE resources:
        //   - Named resource "CUSTOM_MT" (id 0x4000)
        //   - Numeric ID 1 (ids 0x1000..=0x1001, 0x2000)
        //   - Numeric ID 7 (id 0x3000)
        // +0x00: root dir (1 ID entry: type 11 -> subdir at +0x20)
        // +0x20: type dir (1 named entry + 2 ID entries)
        // +0x60: name string "CUSTOM_MT" (IMAGE_RESOURCE_DIR_STRING_U)
        // +0x80: lang dir for "CUSTOM_MT" -> data entry at +0xE0 (rva 0x1400)
        // +0xA0: lang dir for ID 1        -> data entry at +0xF0 (rva 0x1200)
        // +0xC0: lang dir for ID 7        -> data entry at +0x100 (rva 0x1300)
        let r = rsrc_rva as usize;
        // Root dir
        pe[r + 14..r + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[r + 16..r + 20].copy_from_slice(&11u32.to_le_bytes()); // RT_MESSAGETABLE
        pe[r + 20..r + 24].copy_from_slice(&(0x8000_0000u32 | 0x20).to_le_bytes());
        // Type dir: 1 named entry, 2 ID entries
        pe[r + 0x20 + 12..r + 0x20 + 14].copy_from_slice(&1u16.to_le_bytes()); // NumberOfNamedEntries
        pe[r + 0x20 + 14..r + 0x20 + 16].copy_from_slice(&2u16.to_le_bytes()); // NumberOfIdEntries
        // Entry 0 (named "CUSTOM_MT" at +0x60) -> lang dir at +0x80
        pe[r + 0x20 + 16..r + 0x20 + 20].copy_from_slice(&(0x8000_0000u32 | 0x60).to_le_bytes());
        pe[r + 0x20 + 20..r + 0x20 + 24].copy_from_slice(&(0x8000_0000u32 | 0x80).to_le_bytes());
        // Entry 1 (ID 1) -> lang dir at +0xA0
        pe[r + 0x20 + 24..r + 0x20 + 28].copy_from_slice(&1u32.to_le_bytes());
        pe[r + 0x20 + 28..r + 0x20 + 32].copy_from_slice(&(0x8000_0000u32 | 0xA0).to_le_bytes());
        // Entry 2 (ID 7) -> lang dir at +0xC0
        pe[r + 0x20 + 32..r + 0x20 + 36].copy_from_slice(&7u32.to_le_bytes());
        pe[r + 0x20 + 36..r + 0x20 + 40].copy_from_slice(&(0x8000_0000u32 | 0xC0).to_le_bytes());
        // String "CUSTOM_MT" at +0x60
        let name_u16: Vec<u16> = "CUSTOM_MT".encode_utf16().collect();
        pe[r + 0x60..r + 0x62].copy_from_slice(&(name_u16.len() as u16).to_le_bytes());
        for (i, u) in name_u16.iter().enumerate() {
            pe[r + 0x62 + i * 2..r + 0x64 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        // Lang dir for "CUSTOM_MT" at +0x80 -> data entry at +0xE0
        pe[r + 0x80 + 14..r + 0x80 + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[r + 0x80 + 16..r + 0x80 + 20].copy_from_slice(&0x0409u32.to_le_bytes());
        pe[r + 0x80 + 20..r + 0x80 + 24].copy_from_slice(&0xE0u32.to_le_bytes());
        // Lang dir for ID 1 at +0xA0 -> data entry at +0xF0
        pe[r + 0xA0 + 14..r + 0xA0 + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[r + 0xA0 + 16..r + 0xA0 + 20].copy_from_slice(&0x0409u32.to_le_bytes());
        pe[r + 0xA0 + 20..r + 0xA0 + 24].copy_from_slice(&0xF0u32.to_le_bytes());
        // Lang dir for ID 7 at +0xC0 -> data entry at +0x100
        pe[r + 0xC0 + 14..r + 0xC0 + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[r + 0xC0 + 16..r + 0xC0 + 20].copy_from_slice(&0x0409u32.to_le_bytes());
        pe[r + 0xC0 + 20..r + 0xC0 + 24].copy_from_slice(&0x100u32.to_le_bytes());

        let build_single_unicode_mt = |msg_id: u32, text: &str| -> Vec<u8> {
            let mut tbl = Vec::<u8>::new();
            tbl.extend_from_slice(&1u32.to_le_bytes()); // NumberOfBlocks = 1
            tbl.extend_from_slice(&msg_id.to_le_bytes());
            tbl.extend_from_slice(&msg_id.to_le_bytes());
            tbl.extend_from_slice(&16u32.to_le_bytes()); // offset of entry 0
            let units: Vec<u16> = format!("{text}\0").encode_utf16().collect();
            let entry_len = ((4 + units.len() * 2 + 3) & !3) as u16;
            tbl.extend_from_slice(&entry_len.to_le_bytes());
            tbl.extend_from_slice(&1u16.to_le_bytes()); // MESSAGE_RESOURCE_UNICODE
            for u in &units {
                tbl.extend_from_slice(&u.to_le_bytes());
            }
            tbl.resize(16 + entry_len as usize, 0);
            tbl
        };

        // Construct MESSAGE_RESOURCE_DATA for ID 1
        let mut mt = Vec::<u8>::new();
        mt.extend_from_slice(&2u32.to_le_bytes()); // NumberOfBlocks = 2
        // Placeholder for 2 blocks (24 bytes), entries start at offset 28
        let blk0_off = 28u32;
        let msg_u0: Vec<u16> = "Hello %1!\0".encode_utf16().collect();
        let mut e0 = Vec::<u8>::new();
        let e0_len = ((4 + msg_u0.len() * 2 + 3) & !3) as u16;
        e0.extend_from_slice(&e0_len.to_le_bytes());
        e0.extend_from_slice(&1u16.to_le_bytes()); // MESSAGE_RESOURCE_UNICODE
        for u in &msg_u0 {
            e0.extend_from_slice(&u.to_le_bytes());
        }
        e0.resize(e0_len as usize, 0);

        let msg_u1: Vec<u16> = "Second=%1!u!\0".encode_utf16().collect();
        let mut e1 = Vec::<u8>::new();
        let e1_len = ((4 + msg_u1.len() * 2 + 3) & !3) as u16;
        e1.extend_from_slice(&e1_len.to_le_bytes());
        e1.extend_from_slice(&1u16.to_le_bytes());
        for u in &msg_u1 {
            e1.extend_from_slice(&u.to_le_bytes());
        }
        e1.resize(e1_len as usize, 0);

        let blk1_off = blk0_off + (e0.len() + e1.len()) as u32;
        let msg_a = b"Ansi code %1!x!\0";
        let mut e2 = Vec::<u8>::new();
        let e2_len = ((4 + msg_a.len() + 3) & !3) as u16;
        e2.extend_from_slice(&e2_len.to_le_bytes());
        e2.extend_from_slice(&0u16.to_le_bytes()); // ANSI
        e2.extend_from_slice(msg_a);
        e2.resize(e2_len as usize, 0);

        // Block 0: 0x1000..=0x1001
        mt.extend_from_slice(&0x1000u32.to_le_bytes());
        mt.extend_from_slice(&0x1001u32.to_le_bytes());
        mt.extend_from_slice(&blk0_off.to_le_bytes());
        // Block 1: 0x2000..=0x2000
        mt.extend_from_slice(&0x2000u32.to_le_bytes());
        mt.extend_from_slice(&0x2000u32.to_le_bytes());
        mt.extend_from_slice(&blk1_off.to_le_bytes());
        mt.extend_from_slice(&e0);
        mt.extend_from_slice(&e1);
        mt.extend_from_slice(&e2);

        let mt_id7 = build_single_unicode_mt(0x3000, "From id7: %1");
        let mt_named = build_single_unicode_mt(0x4000, "From named: %1");

        // Data entry for "CUSTOM_MT" at r + 0xE0 -> RVA 0x1400
        pe[r + 0xE0..r + 0xE4].copy_from_slice(&0x1400u32.to_le_bytes());
        pe[r + 0xE4..r + 0xE8].copy_from_slice(&(mt_named.len() as u32).to_le_bytes());
        pe[0x1400..0x1400 + mt_named.len()].copy_from_slice(&mt_named);
        // Data entry for ID 1 at r + 0xF0 -> RVA 0x1200
        pe[r + 0xF0..r + 0xF4].copy_from_slice(&0x1200u32.to_le_bytes());
        pe[r + 0xF4..r + 0xF8].copy_from_slice(&(mt.len() as u32).to_le_bytes());
        pe[0x1200..0x1200 + mt.len()].copy_from_slice(&mt);
        // Data entry for ID 7 at r + 0x100 -> RVA 0x1300
        pe[r + 0x100..r + 0x104].copy_from_slice(&0x1300u32.to_le_bytes());
        pe[r + 0x104..r + 0x108].copy_from_slice(&(mt_id7.len() as u32).to_le_bytes());
        pe[0x1300..0x1300 + mt_id7.len()].copy_from_slice(&mt_id7);

        unsafe {
            let hmod = pe.as_ptr() as *const c_void;
            let mut out = [0u16; 128];
            let arg_str = to_wide_z("World");
            let args1 = [arg_str.as_ptr() as u64];
            let n = FormatMessageW(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_ARGUMENT_ARRAY,
                hmod,
                0x1000,
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                args1.as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "Hello World!");
            assert_eq!(n, 12);

            // Non-1 numeric RT_MESSAGETABLE resource (ID 7).
            let n_id7 = FormatMessageW(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_ARGUMENT_ARRAY,
                hmod,
                0x3000,
                0x0409,
                out.as_mut_ptr(),
                out.len() as u32,
                args1.as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "From id7: World");
            assert_eq!(n_id7, 15);

            // Named RT_MESSAGETABLE resource ("CUSTOM_MT").
            let n_named = FormatMessageW(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_ARGUMENT_ARRAY,
                hmod,
                0x4000,
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                args1.as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "From named: World");
            assert_eq!(n_named, 17);

            // Module with ONLY a non-1 numeric RT_MESSAGETABLE resource (no ID 1 at all).
            let mut pe_no_id1 = pe.clone();
            pe_no_id1[r + 0x20 + 12..r + 0x20 + 14].copy_from_slice(&0u16.to_le_bytes()); // 0 named
            pe_no_id1[r + 0x20 + 14..r + 0x20 + 16].copy_from_slice(&1u16.to_le_bytes()); // 1 ID (ID 7 only)
            pe_no_id1[r + 0x20 + 16..r + 0x20 + 20].copy_from_slice(&7u32.to_le_bytes());
            pe_no_id1[r + 0x20 + 20..r + 0x20 + 24].copy_from_slice(&(0x8000_0000u32 | 0xC0).to_le_bytes());
            let hmod_no_id1 = pe_no_id1.as_ptr() as *const c_void;
            assert!(crate::kernel32::module::FindResourceExW(
                hmod_no_id1 as HMODULE,
                11usize as LPCWSTR,
                1usize as LPCWSTR,
                0,
            )
            .is_null());
            let n_only_id7 = FormatMessageW(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_ARGUMENT_ARRAY,
                hmod_no_id1,
                0x3000,
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                args1.as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "From id7: World");
            assert_eq!(n_only_id7, 15);

            let args2 = [42u64];
            let n2 = FormatMessageW(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_ARGUMENT_ARRAY,
                hmod,
                0x1001,
                0x0409,
                out.as_mut_ptr(),
                out.len() as u32,
                args2.as_ptr(),
            );
            assert_eq!(from_wide(out.as_ptr()), "Second=42");
            assert_eq!(n2, 9);

            // ANSI entry via FormatMessageA
            let mut out_a = [0u8; 128];
            let args3 = [0xABu64];
            let n3 = FormatMessageA(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_ARGUMENT_ARRAY,
                hmod,
                0x2000,
                0,
                out_a.as_mut_ptr(),
                out_a.len() as u32,
                args3.as_ptr(),
            );
            assert_eq!(from_ansi(out_a.as_ptr()), "Ansi code ab");
            assert_eq!(n3, 12);

            // Fallback FROM_HMODULE | FROM_SYSTEM falls back to system table for ERROR_FILE_NOT_FOUND (2).
            let n_sys = FormatMessageW(
                FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
                hmod,
                2,
                0,
                out.as_mut_ptr(),
                out.len() as u32,
                std::ptr::null(),
            );
            assert!(n_sys > 0);
            assert!(from_wide(out.as_ptr()).contains("file specified"));

            // Explicit unavailable LANGID (0x040C fr-FR on en-US-only module) must fail with
            // ERROR_RESOURCE_LANG_NOT_FOUND (1815) rather than silently falling back to English.
            assert_eq!(
                FormatMessageW(
                    FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_IGNORE_INSERTS,
                    hmod,
                    0x1000,
                    0x040C,
                    out.as_mut_ptr(),
                    out.len() as u32,
                    std::ptr::null(),
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), 1815);

            // Missing ID -> 0 and ERROR_MR_MID_NOT_FOUND (317).
            assert_eq!(
                FormatMessageW(
                    FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_IGNORE_INSERTS,
                    hmod,
                    0x9999,
                    0,
                    out.as_mut_ptr(),
                    out.len() as u32,
                    std::ptr::null(),
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_MR_MID_NOT_FOUND);
        }
    }

    #[test]
    fn process_shutdown_parameters_roundtrip_and_validation() {
        unsafe {
            assert!(crate::lookup("kernel32.dll", "SetProcessShutdownParameters").is_some());
            assert!(crate::lookup("kernel32.dll", "GetProcessShutdownParameters").is_some());

            let mut orig_lvl = 0u32;
            let mut orig_flg = 0u32;
            assert_eq!(GetProcessShutdownParameters(&mut orig_lvl, &mut orig_flg), TRUE);
            assert_eq!(SetProcessShutdownParameters(u32::MAX, 0), TRUE);
            assert_eq!(SetProcessShutdownParameters(0x0100, 0x0002), FALSE);
            assert_eq!(crate::teb::last_error(), 641);
            let mut current = 0;
            let mut flags = 1;
            assert_eq!(GetProcessShutdownParameters(&mut current, &mut flags), TRUE);
            assert_eq!((current, flags), (u32::MAX, 0));
            assert_eq!(GetProcessShutdownParameters(std::ptr::null_mut(), &mut orig_flg), FALSE);

            // Valid update + unaligned readback.
            assert_eq!(SetProcessShutdownParameters(0x0100, SHUTDOWN_NORETRY), TRUE);
            let mut raw = [0u8; 9];
            let lvl_ptr = raw.as_mut_ptr().add(1) as *mut u32;
            let flg_ptr = raw.as_mut_ptr().add(5) as *mut u32;
            assert_eq!(GetProcessShutdownParameters(lvl_ptr, flg_ptr), TRUE);
            assert_eq!(std::ptr::read_unaligned(lvl_ptr), 0x0100);
            assert_eq!(std::ptr::read_unaligned(flg_ptr), SHUTDOWN_NORETRY);

            // Restore prior process state.
            assert_eq!(SetProcessShutdownParameters(orig_lvl, orig_flg), TRUE);
        }
    }
}
