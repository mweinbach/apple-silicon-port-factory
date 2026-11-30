// Ported from Wine 11.23 dlls/pwrshplugin/ (LGPL-2.1-or-later)
//! `pwrshplugin.dll`: Windows PowerShell WS-Management (WinRM) Plugin.
//!
//! Manages WSMan plugin lifecycle (`WSManPluginStartup`, `WSManPluginShutdown`,
//! `PerformWSManPluginReportCompletion`), shell and command session state
//! (`WSManPluginShell`, `WSManPluginReleaseShellContext`, `WSManPluginCommand`,
//! `WSManPluginReleaseCommandContext`, `WSManPluginSend`, `WSManPluginReceive`,
//! `WSManPluginSignal`, `WSManPluginConnect`), and PowerShell-to-CLR version
//! resolution (`GetCLRVersionForPSVersion`).

use crate::strings::read_wide_z_opt;
use crate::teb::set_last_error;
use crate::types::{err::*, DWORD, E_INVALIDARG, HRESULT, LPCWSTR, LPVOID, LPWSTR, S_OK};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as HRESULT;

static NEXT_CTX: AtomicUsize = AtomicUsize::new(0x5053_0001);

fn alloc_ctx() -> usize {
    NEXT_CTX.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
struct PluginInstance {
    app_id: String,
    extra_info: String,
    shells: Vec<usize>,
}

#[derive(Clone, Debug)]
struct ShellSession {
    plugin_id: usize,
    extra_info: String,
    connected: bool,
    terminated: bool,
    commands: Vec<usize>,
    signals: Vec<String>,
}

#[derive(Clone, Debug)]
struct CommandSession {
    shell_id: usize,
    command_line: String,
    received_streams: Vec<String>,
    signals: Vec<String>,
    terminated: bool,
}

#[derive(Default)]
struct PluginState {
    plugins: HashMap<usize, PluginInstance>,
    shells: HashMap<usize, ShellSession>,
    commands: HashMap<usize, CommandSession>,
}

fn state() -> &'static Mutex<PluginState> {
    static STATE: OnceLock<Mutex<PluginState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(PluginState::default()))
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (pwrshplugin.spec — all 12 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WSManPluginStartup(
    _flags: DWORD,
    application_identification: LPCWSTR,
    extra_info: LPCWSTR,
    plugin_context: *mut LPVOID,
) -> DWORD {
    if plugin_context.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ERROR_INVALID_PARAMETER;
    }
    let app_id = read_wide_z_opt(application_identification, 512).unwrap_or_default();
    let extra = read_wide_z_opt(extra_info, 1024).unwrap_or_default();
    let id = alloc_ctx();
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.plugins.insert(
            id,
            PluginInstance {
                app_id,
                extra_info: extra,
                shells: Vec::new(),
            },
        );
    }
    std::ptr::write_unaligned(plugin_context, id as LPVOID);
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WSManPluginShutdown(
    plugin_context: LPVOID,
    _flags: DWORD,
    _reason: DWORD,
) -> DWORD {
    if plugin_context.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ERROR_INVALID_PARAMETER;
    }
    let id = plugin_context as usize;
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(plugin) = st.plugins.remove(&id) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return ERROR_INVALID_HANDLE;
    };
    let _ = (&plugin.app_id, &plugin.extra_info);
    for sh_id in plugin.shells {
        if let Some(sh) = st.shells.remove(&sh_id) {
            for cmd_id in sh.commands {
                st.commands.remove(&cmd_id);
            }
        }
    }
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WSManPluginShell(
    plugin_context: LPVOID,
    _request_details: LPVOID,
    _flags: DWORD,
    extra_info: LPCWSTR,
    _startup_info: LPVOID,
    _inbound_shell_information: LPVOID,
) {
    let pid = plugin_context as usize;
    let extra = read_wide_z_opt(extra_info, 1024).unwrap_or_default();
    let sh_id = alloc_ctx();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(plugin) = st.plugins.get_mut(&pid) {
        plugin.shells.push(sh_id);
        st.shells.insert(
            sh_id,
            ShellSession {
                plugin_id: pid,
                extra_info: extra,
                connected: true,
                terminated: false,
                commands: Vec::new(),
                signals: Vec::new(),
            },
        );
    }
}

pub unsafe extern "win64" fn WSManPluginReleaseShellContext(shell_context: LPVOID) {
    if shell_context.is_null() {
        return;
    }
    let sh_id = shell_context as usize;
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sh) = st.shells.remove(&sh_id) {
        let _ = (&sh.extra_info, sh.connected, sh.terminated, &sh.signals);
        for cmd_id in sh.commands {
            st.commands.remove(&cmd_id);
        }
        if let Some(plugin) = st.plugins.get_mut(&sh.plugin_id) {
            plugin.shells.retain(|&id| id != sh_id);
        }
    }
}

pub unsafe extern "win64" fn WSManPluginCommand(
    _request_details: LPVOID,
    _flags: DWORD,
    shell_context: LPVOID,
    command_line: LPCWSTR,
    _arguments: LPVOID,
) {
    let sh_id = shell_context as usize;
    let cmd_line = read_wide_z_opt(command_line, 4096).unwrap_or_default();
    let cmd_id = alloc_ctx();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sh) = st.shells.get_mut(&sh_id) {
        sh.commands.push(cmd_id);
        st.commands.insert(
            cmd_id,
            CommandSession {
                shell_id: sh_id,
                command_line: cmd_line,
                received_streams: Vec::new(),
                signals: Vec::new(),
                terminated: false,
            },
        );
    }
}

pub unsafe extern "win64" fn WSManPluginReleaseCommandContext(
    shell_context: LPVOID,
    command_context: LPVOID,
) {
    if command_context.is_null() {
        return;
    }
    let cmd_id = command_context as usize;
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cmd) = st.commands.remove(&cmd_id) {
        let _ = (
            &cmd.command_line,
            &cmd.received_streams,
            &cmd.signals,
            cmd.terminated,
        );
        let sh_id = if shell_context.is_null() {
            cmd.shell_id
        } else {
            shell_context as usize
        };
        if let Some(sh) = st.shells.get_mut(&sh_id) {
            sh.commands.retain(|&id| id != cmd_id);
        }
    }
}

pub unsafe extern "win64" fn WSManPluginSend(
    _request_details: LPVOID,
    _flags: DWORD,
    _shell_context: LPVOID,
    command_context: LPVOID,
    stream: LPCWSTR,
    _inbound_data: LPVOID,
) {
    let stream_name = read_wide_z_opt(stream, 256).unwrap_or_else(|| "stdin".to_string());
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cmd) = st.commands.get_mut(&(command_context as usize)) {
        cmd.received_streams.push(stream_name);
    }
}

pub unsafe extern "win64" fn WSManPluginReceive(
    _request_details: LPVOID,
    _flags: DWORD,
    shell_context: LPVOID,
    command_context: LPVOID,
    _stream_set: LPVOID,
) {
    log::debug!(
        target: "pwrshplugin",
        "WSManPluginReceive(shell={:?}, cmd={:?})",
        shell_context,
        command_context
    );
}

pub unsafe extern "win64" fn WSManPluginSignal(
    _request_details: LPVOID,
    _flags: DWORD,
    shell_context: LPVOID,
    command_context: LPVOID,
    code: LPCWSTR,
) {
    let sig = read_wide_z_opt(code, 512).unwrap_or_default();
    let is_term = sig.to_ascii_lowercase().contains("terminate");
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !command_context.is_null() {
        if let Some(cmd) = st.commands.get_mut(&(command_context as usize)) {
            cmd.signals.push(sig);
            if is_term {
                cmd.terminated = true;
            }
        }
    } else if !shell_context.is_null() {
        if let Some(sh) = st.shells.get_mut(&(shell_context as usize)) {
            sh.signals.push(sig);
            if is_term {
                sh.terminated = true;
            }
        }
    }
}

pub unsafe extern "win64" fn WSManPluginConnect(
    _request_details: LPVOID,
    _flags: DWORD,
    shell_context: LPVOID,
    _command_context: LPVOID,
    _inbound_connect_information: LPVOID,
) {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sh) = st.shells.get_mut(&(shell_context as usize)) {
        sh.connected = true;
    }
}

pub unsafe extern "win64" fn PerformWSManPluginReportCompletion(
    plugin_context: LPVOID,
    _flags: DWORD,
) -> DWORD {
    if !plugin_context.is_null() {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.plugins.contains_key(&(plugin_context as usize)) {
            set_last_error(ERROR_INVALID_HANDLE);
            return ERROR_INVALID_HANDLE;
        }
    }
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetCLRVersionForPSVersion(
    ps_version: LPCWSTR,
    clr_version: LPWSTR,
    cch_clr_version: *mut DWORD,
) -> HRESULT {
    if cch_clr_version.is_null() {
        return E_INVALIDARG;
    }
    let ps = read_wide_z_opt(ps_version, 64).unwrap_or_default();
    let trimmed = ps.trim();
    let clr = if trimmed.starts_with("1.") || trimmed.starts_with("2.") || trimmed == "1" || trimmed == "2" {
        "v2.0.50727"
    } else {
        "v4.0.30319"
    };
    let units: Vec<u16> = clr.encode_utf16().collect();
    let needed = (units.len() + 1) as DWORD;
    let cap = std::ptr::read_unaligned(cch_clr_version);
    std::ptr::write_unaligned(cch_clr_version, needed);
    if clr_version.is_null() || cap < needed {
        return E_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(
        units.as_ptr() as *const u8,
        clr_version as *mut u8,
        units.len() * 2,
    );
    std::ptr::write_unaligned(clr_version.add(units.len()), 0u16);
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn exports_present_in_pwrshplugin_table() {
        for sym in [
            "GetCLRVersionForPSVersion",
            "PerformWSManPluginReportCompletion",
            "WSManPluginCommand",
            "WSManPluginConnect",
            "WSManPluginReceive",
            "WSManPluginReleaseCommandContext",
            "WSManPluginReleaseShellContext",
            "WSManPluginSend",
            "WSManPluginShell",
            "WSManPluginShutdown",
            "WSManPluginSignal",
            "WSManPluginStartup",
        ] {
            assert!(
                crate::lookup("pwrshplugin.dll", sym).is_some(),
                "missing pwrshplugin.dll!{sym}"
            );
        }
    }

    #[test]
    fn plugin_startup_shell_command_signal_shutdown_and_clr_version() {
        unsafe {
            assert_eq!(
                WSManPluginStartup(0, std::ptr::null(), std::ptr::null(), std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );

            let app = to_wide_z("microsoft.powershell");
            let mut ctx: LPVOID = std::ptr::null_mut();
            assert_eq!(
                WSManPluginStartup(0, app.as_ptr(), std::ptr::null(), &mut ctx),
                ERROR_SUCCESS
            );
            assert!(!ctx.is_null());
            assert_eq!(PerformWSManPluginReportCompletion(ctx, 0), ERROR_SUCCESS);

            // Create shell, command, send, receive, signal, connect, and release.
            WSManPluginShell(
                ctx,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let sh_id = {
                let st = state().lock().unwrap();
                *st.plugins.get(&(ctx as usize)).unwrap().shells.last().unwrap()
            };
            let sh_ctx = sh_id as LPVOID;
            let cmd_w = to_wide_z("Get-Process");
            WSManPluginCommand(std::ptr::null_mut(), 0, sh_ctx, cmd_w.as_ptr(), std::ptr::null_mut());
            let cmd_id = {
                let st = state().lock().unwrap();
                *st.shells.get(&sh_id).unwrap().commands.last().unwrap()
            };
            let cmd_ctx = cmd_id as LPVOID;
            let stdin_w = to_wide_z("stdin");
            WSManPluginSend(std::ptr::null_mut(), 0, sh_ctx, cmd_ctx, stdin_w.as_ptr(), std::ptr::null_mut());
            WSManPluginReceive(std::ptr::null_mut(), 0, sh_ctx, cmd_ctx, std::ptr::null_mut());
            let term_w = to_wide_z("http://schemas.microsoft.com/wbem/wsman/1/windows/shell/signal/terminate");
            WSManPluginSignal(std::ptr::null_mut(), 0, sh_ctx, cmd_ctx, term_w.as_ptr());
            assert!(state().lock().unwrap().commands.get(&cmd_id).unwrap().terminated);
            WSManPluginConnect(std::ptr::null_mut(), 0, sh_ctx, cmd_ctx, std::ptr::null_mut());
            WSManPluginReleaseCommandContext(sh_ctx, cmd_ctx);
            WSManPluginReleaseShellContext(sh_ctx);
            assert_eq!(WSManPluginShutdown(ctx, 0, 0), ERROR_SUCCESS);
            assert_eq!(WSManPluginShutdown(ctx, 0, 0), ERROR_INVALID_HANDLE);

            // GetCLRVersionForPSVersion probes and resolves PS 2.0 vs 5.1.
            let ps2 = to_wide_z("2.0");
            let mut cch = 0u32;
            assert_eq!(
                GetCLRVersionForPSVersion(ps2.as_ptr(), std::ptr::null_mut(), &mut cch),
                E_INSUFFICIENT_BUFFER
            );
            let mut buf = vec![0u16; cch as usize];
            assert_eq!(
                GetCLRVersionForPSVersion(ps2.as_ptr(), buf.as_mut_ptr(), &mut cch),
                S_OK
            );
            assert_eq!(from_wide(buf.as_ptr()), "v2.0.50727");

            let ps5 = to_wide_z("5.1");
            let mut buf5 = [0u16; 32];
            let mut cch5 = 32u32;
            assert_eq!(
                GetCLRVersionForPSVersion(ps5.as_ptr(), buf5.as_mut_ptr(), &mut cch5),
                S_OK
            );
            assert_eq!(from_wide(buf5.as_ptr()), "v4.0.30319");
        }
    }
}
