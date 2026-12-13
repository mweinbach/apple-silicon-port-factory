//! Native child-process enumeration, spawn, and process-level suspend/resume
//! strictly over guest-owned `ChildProcessObj` instances.
//!
//! Never enumerates or signals host processes. Spawned children reuse the
//! verified `port-runner` `posix_spawn(POSIX_SPAWN_START_SUSPENDED)` pipeline
//! from `super` and fail closed on iOS or whenever no trusted runner is pinned.

#[cfg(not(target_os = "ios"))]
use super::{
    build_child_runner_command, check_parent_jobs_for_child_spawn, dup_handle_to_child_stdio,
    is_inheritable_handle, spawn_and_verify_suspended_child, ChildStdioPlan, ChildStdioTarget,
    ChildThreadObj, OwnedFd, CREATE_BREAKAWAY_FROM_JOB,
};
use super::{child_processes, ChildProcessObj};
#[cfg(not(target_os = "ios"))]
use crate::handles;
#[cfg(not(target_os = "ios"))]
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::ntdll::STATUS_NOT_SUPPORTED;
#[cfg(not(target_os = "ios"))]
use crate::process as pr;
#[cfg(not(target_os = "ios"))]
use crate::types::{err, errno_to_win32, last_errno, INVALID_HANDLE_VALUE};
use crate::types::{HANDLE, NTSTATUS};
#[cfg(not(target_os = "ios"))]
use std::collections::HashMap;
#[cfg(not(target_os = "ios"))]
use std::ffi::c_void;
use std::path::Path;
#[cfg(not(target_os = "ios"))]
use std::sync::atomic::Ordering;
#[cfg(not(target_os = "ios"))]
use std::sync::{Arc, Mutex, OnceLock};
#[cfg(target_os = "ios")]
use std::sync::Arc;

#[cfg(not(target_os = "ios"))]
const STATUS_QUOTA_EXCEEDED: NTSTATUS = 0xC000_0044u32 as i32;
#[cfg(not(target_os = "ios"))]
const STATUS_SUSPEND_COUNT_EXCEEDED: NTSTATUS = 0xC000_004Au32 as i32;
const STATUS_PROCESS_IS_TERMINATING: NTSTATUS = 0xC000_010Au32 as i32;
#[cfg(not(target_os = "ios"))]
const STATUS_TOO_MANY_OPENED_FILES: NTSTATUS = 0xC000_011Fu32 as i32;
#[cfg(not(target_os = "ios"))]
const MAXIMUM_SUSPEND_COUNT: u32 = 127;

#[cfg(not(target_os = "ios"))]
fn child_suspends() -> &'static Mutex<HashMap<(usize, u32), u32>> {
    static MAP: OnceLock<Mutex<HashMap<(usize, u32), u32>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(not(target_os = "ios"))]
fn child_suspend_key(child: &ChildProcessObj) -> (usize, u32) {
    (handles::obj_key(child), child.pid)
}

#[cfg(not(target_os = "ios"))]
fn win32_spawn_error_to_ntstatus(code: u32) -> NTSTATUS {
    match code {
        err::ERROR_TOO_MANY_OPEN_FILES => STATUS_TOO_MANY_OPENED_FILES,
        err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => STATUS_NO_MEMORY,
        err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
        err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
        err::ERROR_NOT_ENOUGH_QUOTA => STATUS_QUOTA_EXCEEDED,
        _ => STATUS_UNSUCCESSFUL,
    }
}

/// Snapshot all live guest child processes owned by this runtime, sorted by PID.
pub(crate) fn snapshot_live_children() -> Vec<Arc<ChildProcessObj>> {
    let children: Vec<_> = {
        let registry = crate::thread::defer_lock(child_processes());
        registry
            .values()
            .filter_map(std::sync::Weak::upgrade)
            .collect()
    };
    let mut live: Vec<_> = children
        .into_iter()
        .filter(|child| child.current_exit_code().is_none())
        .collect();
    live.sort_unstable_by_key(|child| child.pid);
    live
}

/// Suspend a live guest child process with nested suspend counting.
pub(crate) fn suspend_child_process(child: &Arc<ChildProcessObj>) -> NTSTATUS {
    if child.current_exit_code().is_some() {
        return STATUS_PROCESS_IS_TERMINATING;
    }
    #[cfg(target_os = "ios")]
    {
        let _ = child;
        STATUS_NOT_SUPPORTED
    }
    #[cfg(not(target_os = "ios"))]
    {
        let os_pid = child.os_pid.load(Ordering::Acquire);
        if os_pid <= 0 {
            return if child.current_exit_code().is_some() {
                STATUS_PROCESS_IS_TERMINATING
            } else {
                STATUS_NOT_SUPPORTED
            };
        }
        let key = child_suspend_key(child);
        let mut map = crate::thread::defer_lock(child_suspends());
        if child.current_exit_code().is_some() || child.os_pid.load(Ordering::Acquire) <= 0 {
            map.remove(&key);
            return STATUS_PROCESS_IS_TERMINATING;
        }
        let count = map.get(&key).copied().unwrap_or(0);
        if count >= MAXIMUM_SUSPEND_COUNT {
            return STATUS_SUSPEND_COUNT_EXCEEDED;
        }
        if count == 0 && unsafe { libc::kill(os_pid, libc::SIGSTOP) } != 0 {
            if last_errno() == libc::ESRCH {
                map.remove(&key);
                return STATUS_PROCESS_IS_TERMINATING;
            }
            return STATUS_ACCESS_DENIED;
        }
        map.insert(key, count + 1);
        STATUS_SUCCESS
    }
}

/// Resume a live guest child process with nested suspend counting.
pub(crate) fn resume_child_process(child: &Arc<ChildProcessObj>) -> NTSTATUS {
    if child.current_exit_code().is_some() {
        return STATUS_PROCESS_IS_TERMINATING;
    }
    #[cfg(target_os = "ios")]
    {
        let _ = child;
        STATUS_NOT_SUPPORTED
    }
    #[cfg(not(target_os = "ios"))]
    {
        let os_pid = child.os_pid.load(Ordering::Acquire);
        if os_pid <= 0 {
            return if child.current_exit_code().is_some() {
                STATUS_PROCESS_IS_TERMINATING
            } else {
                STATUS_NOT_SUPPORTED
            };
        }
        let key = child_suspend_key(child);
        let mut map = crate::thread::defer_lock(child_suspends());
        if child.current_exit_code().is_some() || child.os_pid.load(Ordering::Acquire) <= 0 {
            map.remove(&key);
            return STATUS_PROCESS_IS_TERMINATING;
        }
        let count = map.get(&key).copied().unwrap_or(0);
        if count == 0 {
            return STATUS_SUCCESS;
        }
        if count == 1 {
            if unsafe { libc::kill(os_pid, libc::SIGCONT) } != 0 {
                if last_errno() == libc::ESRCH {
                    map.remove(&key);
                    return STATUS_PROCESS_IS_TERMINATING;
                }
                return STATUS_ACCESS_DENIED;
            }
            map.remove(&key);
        } else {
            map.insert(key, count - 1);
        }
        STATUS_SUCCESS
    }
}

#[cfg_attr(target_os = "ios", allow(dead_code))]
pub(crate) struct NativeChildSpawnRequest<'a> {
    pub exe_host: &'a Path,
    pub exe_win: &'a str,
    pub cmdline: &'a str,
    pub cwd_win: &'a str,
    pub env_vars: &'a [(String, String)],
    pub inherit_handles: bool,
    pub breakaway_from_job: bool,
    pub initial_suspend_count: u32,
    pub use_std_handles: bool,
    pub h_stdin: HANDLE,
    pub h_stdout: HANDLE,
    pub h_stderr: HANDLE,
    pub handle_list: Option<&'a [HANDLE]>,
    pub process_handle_flags: u32,
    pub thread_handle_flags: u32,
}

pub(crate) struct NativeChildSpawnResult {
    pub process_handle: HANDLE,
    pub thread_handle: HANDLE,
    pub pid: u32,
    pub tid: u32,
}

/// Spawn a verified guest child process through the pinned `port-runner` host
/// runner, optionally keeping it stopped at kernel entry (`initial_suspend_count > 0`).
pub(crate) fn spawn_native_child(
    req: NativeChildSpawnRequest<'_>,
) -> Result<NativeChildSpawnResult, NTSTATUS> {
    #[cfg(target_os = "ios")]
    {
        let _ = req;
        Err(STATUS_NOT_SUPPORTED)
    }
    #[cfg(not(target_os = "ios"))]
    unsafe {
        if let Some(list) = req.handle_list {
            if !req.inherit_handles {
                return Err(STATUS_INVALID_PARAMETER);
            }
            for &h in list {
                if h.is_null() || h == INVALID_HANDLE_VALUE || handles::get(h).is_none() {
                    return Err(STATUS_INVALID_HANDLE);
                }
                if !is_inheritable_handle(h) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let is_redirected_std = req.use_std_handles
                    && (h == req.h_stdin || h == req.h_stdout || h == req.h_stderr)
                    && crate::kernel32::file::file_fd_and_kind(h).is_some();
                if !is_redirected_std {
                    log::warn!(
                        "NtCreateUserProcess: PS_ATTRIBUTE_HANDLE_LIST entry {h:p} cannot be transferred (only redirected stdio handles are supported)"
                    );
                    return Err(STATUS_NOT_SUPPORTED);
                }
            }
        }

        let Some(trusted_runner) = pr::trusted_runner() else {
            log::warn!("NtCreateUserProcess: failing closed — no verified trusted host runner pinned");
            return Err(STATUS_ACCESS_DENIED);
        };

        let headless = req.use_std_handles || pr::trusted_host_headless();
        let command = build_child_runner_command(
            &trusted_runner.exe_path,
            req.exe_host,
            req.exe_win,
            req.cmdline,
            req.cwd_win,
            req.env_vars,
            headless,
        );

        let stdio_plan = if req.use_std_handles && req.inherit_handles {
            let stdin = dup_handle_to_child_stdio(req.h_stdin, req.handle_list)
                .map_err(win32_spawn_error_to_ntstatus)?;
            let stdout = dup_handle_to_child_stdio(req.h_stdout, req.handle_list)
                .map_err(win32_spawn_error_to_ntstatus)?;
            let stderr = dup_handle_to_child_stdio(req.h_stderr, req.handle_list)
                .map_err(win32_spawn_error_to_ntstatus)?;
            ChildStdioPlan {
                stdin,
                stdout,
                stderr,
            }
        } else {
            ChildStdioPlan {
                stdin: ChildStdioTarget::Inherit,
                stdout: ChildStdioTarget::Inherit,
                stderr: ChildStdioTarget::Inherit,
            }
        };

        let mut exit_pipe = [-1i32; 2];
        if libc::pipe(exit_pipe.as_mut_ptr()) != 0 {
            return Err(win32_spawn_error_to_ntstatus(errno_to_win32(last_errno())));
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
                return Err(win32_spawn_error_to_ntstatus(errno_to_win32(last_errno())));
            }
            exit_write_fd = OwnedFd(moved);
        }
        let child_exit_wfd = exit_write_fd.0;

        let args: Vec<std::ffi::OsString> = command.get_args().map(|a| a.to_os_string()).collect();
        let mut envs: Vec<(std::ffi::OsString, std::ffi::OsString)> = command
            .get_envs()
            .filter_map(|(k, v)| v.map(|val| (k.to_os_string(), val.to_os_string())))
            .collect();
        envs.push((
            std::ffi::OsString::from("PORT_EXIT_CODE_FD"),
            std::ffi::OsString::from(child_exit_wfd.to_string()),
        ));

        let job_flags = if req.breakaway_from_job {
            CREATE_BREAKAWAY_FROM_JOB
        } else {
            0
        };
        check_parent_jobs_for_child_spawn(job_flags).map_err(win32_spawn_error_to_ntstatus)?;

        let raw_pid = spawn_and_verify_suspended_child(
            &trusted_runner.exe_path,
            &trusted_runner.identity,
            &args,
            &envs,
            &stdio_plan,
            Some(child_exit_wfd),
            false,
        )
        .map_err(win32_spawn_error_to_ntstatus)?;

        drop(exit_write_fd);
        drop(stdio_plan);

        if let Err(e) = check_parent_jobs_for_child_spawn(job_flags) {
            pr::kill_and_reap_pid(raw_pid);
            drop(exit_read_fd);
            return Err(win32_spawn_error_to_ntstatus(e));
        }

        let pid = raw_pid as u32;
        let proc_obj = Arc::new(ChildProcessObj {
            pid,
            exe_win: req.exe_win.to_string(),
            exit_code: handles::Guarded::new(None),
            terminated_code: handles::Guarded::new(None),
            os_pid: std::sync::atomic::AtomicI32::new(raw_pid),
        });
        let suspend_key = child_suspend_key(&proc_obj);
        if req.initial_suspend_count > 0 {
            crate::thread::defer_lock(child_suspends())
                .insert(suspend_key, req.initial_suspend_count);
        }
        crate::thread::defer_lock(child_processes()).insert(pid, Arc::downgrade(&proc_obj));

        if req.initial_suspend_count == 0 && libc::kill(raw_pid, libc::SIGCONT) != 0 {
            let e = last_errno();
            crate::thread::defer_lock(child_processes()).remove(&pid);
            pr::kill_and_reap_pid(raw_pid);
            drop(exit_read_fd);
            return Err(win32_spawn_error_to_ntstatus(errno_to_win32(e)));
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
                crate::thread::defer_lock(child_suspends()).remove(&suspend_key);
                proc_for_reaper.finish_reaped(guest_code, fallback_code);
            });

        let process_handle = handles::insert_with_flags(proc_obj, req.process_handle_flags);
        let thread_handle = handles::insert_with_flags(thread_obj, req.thread_handle_flags);
        Ok(NativeChildSpawnResult {
            process_handle,
            thread_handle,
            pid,
            tid: pid,
        })
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::{child_processes, ChildProcessObj};
    use crate::handles;
    use crate::types::HANDLE;
    use std::sync::Arc;

    pub(crate) struct TestChildGuard {
        pub handle: HANDLE,
        pub pid: u32,
    }

    impl Drop for TestChildGuard {
        fn drop(&mut self) {
            handles::close(self.handle);
            crate::thread::defer_lock(child_processes()).remove(&self.pid);
        }
    }

    pub(crate) fn register_test_child(
        pid: u32,
        exe_win: &str,
        exited: Option<u32>,
    ) -> TestChildGuard {
        let obj = Arc::new(ChildProcessObj {
            pid,
            exe_win: exe_win.to_string(),
            exit_code: handles::Guarded::new(exited),
            #[cfg(not(target_os = "ios"))]
            terminated_code: handles::Guarded::new(None),
            #[cfg(not(target_os = "ios"))]
            os_pid: std::sync::atomic::AtomicI32::new(0),
        });
        crate::thread::defer_lock(child_processes()).insert(pid, Arc::downgrade(&obj));
        let handle = handles::insert(obj);
        TestChildGuard { handle, pid }
    }
}
