// Ported from Wine 11.23 dlls/loadperf/ (LGPL-2.1-or-later)
//! `loadperf.dll`: Windows Performance Counter Text Strings & Registry Management APIs.
//!
//! Maintains an in-memory performance counter text registry (counter/help indices and per-service
//! registrations), parses `.ini` counter definitions when present on the virtual filesystem,
//! tracks trusted performance counter services (`SetServiceAsTrustedA/W`), and supports real
//! backup/restore snapshots (`BackupPerfRegistryToFileW`, `RestorePerfRegistryFromFileW`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const RPC_S_SERVER_UNAVAILABLE: DWORD = 1722;

// ---------------------------------------------------------------------------
// Internal performance counter registry state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ServiceCounters {
    driver_name: String,
    first_counter: u32,
    last_counter: u32,
    counter_indices: Vec<u32>,
}

struct PerfRegistry {
    next_index: u32,
    /// Counter/help index -> text string (matches Windows Perflib `Counter`/`Help` tables).
    counter_text: BTreeMap<u32, String>,
    help_text: BTreeMap<u32, String>,
    /// Lowercase driver/service name -> installed counters.
    services: HashMap<String, ServiceCounters>,
    /// Lowercase service names marked trusted via `SetServiceAsTrustedA/W`.
    trusted_services: HashSet<String>,
}

impl PerfRegistry {
    fn new() -> Self {
        let mut counter_text = BTreeMap::new();
        let mut help_text = BTreeMap::new();
        counter_text.insert(2, "System".to_string());
        help_text.insert(3, "The System performance object consists of counters that apply to more than one instance of a component processor on the computer.".to_string());
        counter_text.insert(4, "Memory".to_string());
        help_text.insert(5, "The Memory performance object consists of counters that describe the behavior of physical and virtual memory on the computer.".to_string());
        counter_text.insert(230, "Process".to_string());
        help_text.insert(231, "The Process performance object consists of counters that monitor running application program and system processes.".to_string());
        counter_text.insert(238, "Processor".to_string());
        help_text.insert(239, "The Processor performance object consists of counters that measure aspects of processor activity.".to_string());

        Self {
            next_index: 1848,
            counter_text,
            help_text,
            services: HashMap::new(),
            trusted_services: HashSet::new(),
        }
    }

    /// Allocate a `(counter_idx, help_idx)` pair using checked arithmetic so a saturated
    /// `next_index` (e.g. `u32::MAX` after restoring a high-index backup) can never panic.
    fn alloc_counter_pair(&mut self) -> Option<(u32, u32)> {
        let idx = self.next_index;
        let help_idx = idx.checked_add(1)?;
        self.next_index = idx.checked_add(2).unwrap_or(u32::MAX);
        Some((idx, help_idx))
    }

    fn install_from_ini_or_name(&mut self, ini_or_name: &str) -> DWORD {
        let trimmed = ini_or_name.trim().trim_matches('"');
        if trimmed.is_empty() {
            return ERROR_SUCCESS;
        }
        // Try reading an actual INI file if present via VFS path translation.
        if let Some(host_path) = crate::path::to_host(trimmed) {
            if let Ok(content) = std::fs::read_to_string(&host_path) {
                return self.parse_and_register_ini(trimmed, &content);
            }
        }
        // Otherwise register a placeholder counter block for the service/file stem.
        let key = service_stem(trimmed);
        let lower = key.to_ascii_lowercase();
        self.unload_service(&lower);
        let Some((first, help_idx)) = self.alloc_counter_pair() else {
            return ERROR_OUTOFMEMORY;
        };
        self.counter_text.insert(first, key.clone());
        self.help_text.insert(help_idx, format!("{key} performance counters"));
        self.services.insert(
            lower,
            ServiceCounters {
                driver_name: key,
                first_counter: first,
                last_counter: first,
                counter_indices: vec![first],
            },
        );
        ERROR_SUCCESS
    }

    fn parse_and_register_ini(&mut self, fallback_name: &str, content: &str) -> DWORD {
        let mut section = String::new();
        let mut driver_name = String::new();
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        let mut helps: BTreeMap<String, String> = BTreeMap::new();

        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = inner.trim().to_ascii_lowercase();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            if section == "info" && k.eq_ignore_ascii_case("drivername") {
                driver_name = v.to_string();
            } else if section == "text" {
                let ku = k.to_ascii_uppercase();
                if let Some(sym) = ku.strip_suffix("_NAME") {
                    names.insert(sym.to_string(), v.to_string());
                } else if let Some(sym) = ku.strip_suffix("_HELP") {
                    helps.insert(sym.to_string(), v.to_string());
                }
            }
        }

        let drv = if driver_name.is_empty() {
            service_stem(fallback_name)
        } else {
            driver_name
        };
        let key = drv.to_ascii_lowercase();
        self.unload_service(&key);

        let mut indices = Vec::new();
        if names.is_empty() {
            let Some((idx, help_idx)) = self.alloc_counter_pair() else {
                return ERROR_OUTOFMEMORY;
            };
            self.counter_text.insert(idx, drv.clone());
            self.help_text.insert(help_idx, format!("{drv} performance counters"));
            indices.push(idx);
        } else {
            for (sym, display) in &names {
                let Some((idx, help_idx)) = self.alloc_counter_pair() else {
                    for prev in &indices {
                        self.counter_text.remove(prev);
                        if let Some(h) = prev.checked_add(1) {
                            self.help_text.remove(&h);
                        }
                    }
                    return ERROR_OUTOFMEMORY;
                };
                self.counter_text.insert(idx, display.clone());
                if let Some(help) = helps.get(sym) {
                    self.help_text.insert(help_idx, help.clone());
                }
                indices.push(idx);
            }
        }
        let first = indices[0];
        let last = *indices.last().unwrap_or(&first);
        self.services.insert(
            key,
            ServiceCounters {
                driver_name: drv,
                first_counter: first,
                last_counter: last,
                counter_indices: indices,
            },
        );
        ERROR_SUCCESS
    }

    fn unload_service(&mut self, name_or_path: &str) {
        let key = service_stem(name_or_path).to_ascii_lowercase();
        if let Some(svc) = self.services.remove(&key) {
            for idx in svc.counter_indices {
                self.counter_text.remove(&idx);
                if let Some(help_idx) = idx.checked_add(1) {
                    self.help_text.remove(&help_idx);
                }
            }
        }
    }

    fn serialize_backup(&self, comment: Option<&str>) -> String {
        let mut out = String::new();
        out.push_str("# Win32 Performance Counter Registry Backup\n");
        if let Some(c) = comment {
            if !c.is_empty() {
                out.push_str("# Comment: ");
                out.push_str(&c.replace('\n', " "));
                out.push('\n');
            }
        }
        out.push_str("[Counters]\n");
        for (idx, text) in &self.counter_text {
            out.push_str(&format!("{idx}={}\n", text.replace('\n', " ")));
        }
        out.push_str("[Help]\n");
        for (idx, text) in &self.help_text {
            out.push_str(&format!("{idx}={}\n", text.replace('\n', " ")));
        }
        out.push_str("[Trusted]\n");
        for svc in &self.trusted_services {
            out.push_str(svc);
            out.push('\n');
        }
        out.push_str("[Services]\n");
        for svc in self.services.values() {
            out.push_str(&format!(
                "{}={}..{}\n",
                svc.driver_name, svc.first_counter, svc.last_counter
            ));
        }
        out
    }

    fn restore_backup(&mut self, data: &str) {
        let mut section = "";
        let mut new_counters = BTreeMap::new();
        let mut new_help = BTreeMap::new();
        let mut new_trusted = HashSet::new();
        let mut max_idx = 1848u32;

        for raw in data.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(hdr) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = match hdr.trim() {
                    "Counters" => "counters",
                    "Help" => "help",
                    "Trusted" => "trusted",
                    "Services" => "services",
                    _ => "",
                };
                continue;
            }
            match section {
                "counters" => {
                    if let Some((k, v)) = line.split_once('=') {
                        if let Ok(idx) = k.trim().parse::<u32>() {
                            new_counters.insert(idx, v.to_string());
                            max_idx = max_idx.max(idx.saturating_add(2));
                        }
                    }
                }
                "help" => {
                    if let Some((k, v)) = line.split_once('=') {
                        if let Ok(idx) = k.trim().parse::<u32>() {
                            new_help.insert(idx, v.to_string());
                            max_idx = max_idx.max(idx.saturating_add(1));
                        }
                    }
                }
                "trusted" => {
                    new_trusted.insert(line.to_ascii_lowercase());
                }
                "services" | _ => {}
            }
        }

        if !new_counters.is_empty() {
            self.counter_text = new_counters;
            self.help_text = new_help;
            self.next_index = max_idx.saturating_add(max_idx % 2);
        }
        for t in new_trusted {
            self.trusted_services.insert(t);
        }
    }
}

fn perf_registry() -> &'static Mutex<PerfRegistry> {
    static REG: OnceLock<Mutex<PerfRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(PerfRegistry::new()))
}

fn service_stem(s: &str) -> String {
    let base = s
        .trim()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(s);
    base.strip_suffix(".ini")
        .or_else(|| base.strip_suffix(".INI"))
        .unwrap_or(base)
        .to_string()
}

/// Extract the last command-line argument (handling quotes), matching `lodctr`/`unlodctr` syntax.
fn last_cmdline_token(cmdline: &str) -> String {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in cmdline.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens.pop().unwrap_or_default()
}

fn is_local_computer(name: &str) -> bool {
    let trimmed = name.trim().trim_start_matches('\\');
    if trimmed.is_empty() || trimmed == "." || trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    if unsafe { crate::kernel32::sysinfo::GetComputerNameW(buf.as_mut_ptr(), &mut len) } != FALSE {
        let local = String::from_utf16_lossy(&buf[..len as usize]);
        trimmed.eq_ignore_ascii_case(&local)
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn InstallPerfDllW(
    sz_computer_name: LPCWSTR,
    lp_ini_file: LPCWSTR,
    dw_flags: ULONG_PTR,
) -> DWORD {
    if !sz_computer_name.is_null() {
        let comp = from_wide(sz_computer_name);
        if !is_local_computer(&comp) {
            return RPC_S_SERVER_UNAVAILABLE;
        }
    }
    let ini = if lp_ini_file.is_null() {
        String::new()
    } else {
        from_wide(lp_ini_file)
    };
    log::debug!("loadperf!InstallPerfDllW(ini={ini:?}, flags={dw_flags:#x})");
    if !ini.is_empty() {
        let mut reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
        return reg.install_from_ini_or_name(&ini);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn InstallPerfDllA(
    sz_computer_name: LPCSTR,
    lp_ini_file: LPCSTR,
    dw_flags: ULONG_PTR,
) -> DWORD {
    let comp_w = (!sz_computer_name.is_null()).then(|| to_wide_z(&from_ansi(sz_computer_name)));
    let ini_w = (!lp_ini_file.is_null()).then(|| to_wide_z(&from_ansi(lp_ini_file)));
    InstallPerfDllW(
        comp_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        ini_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dw_flags,
    )
}

pub unsafe extern "win64" fn LoadPerfCounterTextStringsW(
    lp_command_line: LPCWSTR,
    b_quiet_mode_arg: BOOL,
) -> DWORD {
    if lp_command_line.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cmd = from_wide(lp_command_line);
    let target = last_cmdline_token(&cmd);
    log::debug!("loadperf!LoadPerfCounterTextStringsW(cmd={cmd:?}, target={target:?}, quiet={b_quiet_mode_arg})");
    if !target.is_empty() {
        let mut reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
        return reg.install_from_ini_or_name(&target);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn LoadPerfCounterTextStringsA(
    lp_command_line: LPCSTR,
    b_quiet_mode_arg: BOOL,
) -> DWORD {
    if lp_command_line.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cmd_w = to_wide_z(&from_ansi(lp_command_line));
    LoadPerfCounterTextStringsW(cmd_w.as_ptr(), b_quiet_mode_arg)
}

pub unsafe extern "win64" fn UnloadPerfCounterTextStringsW(
    lp_command_line: LPCWSTR,
    b_quiet_mode_arg: BOOL,
) -> DWORD {
    if lp_command_line.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cmd = from_wide(lp_command_line);
    let target = last_cmdline_token(&cmd);
    log::debug!("loadperf!UnloadPerfCounterTextStringsW(cmd={cmd:?}, target={target:?}, quiet={b_quiet_mode_arg})");
    if !target.is_empty() {
        let mut reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.unload_service(&target);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn UnloadPerfCounterTextStringsA(
    lp_command_line: LPCSTR,
    b_quiet_mode_arg: BOOL,
) -> DWORD {
    if lp_command_line.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cmd_w = to_wide_z(&from_ansi(lp_command_line));
    UnloadPerfCounterTextStringsW(cmd_w.as_ptr(), b_quiet_mode_arg)
}

pub unsafe extern "win64" fn BackupPerfRegistryToFileW(
    sz_file_name: LPCWSTR,
    sz_comment_string: LPCWSTR,
) -> DWORD {
    if sz_file_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let file_name = from_wide(sz_file_name);
    if file_name.trim().is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let comment = (!sz_comment_string.is_null()).then(|| from_wide(sz_comment_string));
    let Some(host_path) = crate::path::to_host(&file_name) else {
        return ERROR_PATH_NOT_FOUND;
    };
    let snapshot = {
        let reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.serialize_backup(comment.as_deref())
    };
    if let Some(parent) = host_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::write(&host_path, snapshot) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => e.raw_os_error().map_or(ERROR_GEN_FAILURE, errno_to_win32),
    }
}

pub unsafe extern "win64" fn RestorePerfRegistryFromFileW(
    sz_file_name: LPCWSTR,
    _sz_lang_id: LPCWSTR,
) -> DWORD {
    if sz_file_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let file_name = from_wide(sz_file_name);
    if file_name.trim().is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(host_path) = crate::path::to_host(&file_name) else {
        return ERROR_PATH_NOT_FOUND;
    };
    match std::fs::read_to_string(&host_path) {
        Ok(data) => {
            let mut reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
            reg.restore_backup(&data);
            ERROR_SUCCESS
        }
        Err(e) => e.raw_os_error().map_or(ERROR_FILE_NOT_FOUND, errno_to_win32),
    }
}

pub unsafe extern "win64" fn SetServiceAsTrustedW(
    _sz_reserved: LPCWSTR,
    sz_service_name: LPCWSTR,
) -> DWORD {
    if sz_service_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = from_wide(sz_service_name);
    if name.trim().is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.trusted_services.insert(name.trim().to_ascii_lowercase());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetServiceAsTrustedA(
    sz_reserved: LPCSTR,
    sz_service_name: LPCSTR,
) -> DWORD {
    if sz_service_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let res_w = (!sz_reserved.is_null()).then(|| to_wide_z(&from_ansi(sz_reserved)));
    let svc_w = to_wide_z(&from_ansi(sz_service_name));
    SetServiceAsTrustedW(
        res_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        svc_w.as_ptr(),
    )
}

pub unsafe extern "win64" fn UpdatePerfNameFilesW(
    sz_new_ctr_file_path: LPCWSTR,
    sz_new_hlp_file_path: LPCWSTR,
    _sz_language_id: LPWSTR,
    _dw_flags: ULONG_PTR,
) -> DWORD {
    if sz_new_ctr_file_path.is_null() && sz_new_hlp_file_path.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn UpdatePerfNameFilesA(
    sz_new_ctr_file_path: LPCSTR,
    sz_new_hlp_file_path: LPCSTR,
    sz_language_id: LPSTR,
    dw_flags: ULONG_PTR,
) -> DWORD {
    let ctr_w = (!sz_new_ctr_file_path.is_null()).then(|| to_wide_z(&from_ansi(sz_new_ctr_file_path)));
    let hlp_w = (!sz_new_hlp_file_path.is_null()).then(|| to_wide_z(&from_ansi(sz_new_hlp_file_path)));
    let mut lang_w = (!sz_language_id.is_null()).then(|| to_wide_z(&from_ansi(sz_language_id)));
    UpdatePerfNameFilesW(
        ctr_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        hlp_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        lang_w.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        dw_flags,
    )
}

pub unsafe extern "win64" fn LoadMofFromInstalledServiceW(
    sz_service_name: LPCWSTR,
    _sz_language_id: LPCWSTR,
    _dw_flags: ULONG_PTR,
) -> DWORD {
    if sz_service_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = from_wide(sz_service_name);
    if name.trim().is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn LoadMofFromInstalledServiceA(
    sz_service_name: LPCSTR,
    sz_language_id: LPCSTR,
    dw_flags: ULONG_PTR,
) -> DWORD {
    if sz_service_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let svc_w = to_wide_z(&from_ansi(sz_service_name));
    let lang_w = (!sz_language_id.is_null()).then(|| to_wide_z(&from_ansi(sz_language_id)));
    LoadMofFromInstalledServiceW(
        svc_w.as_ptr(),
        lang_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        dw_flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_loadperf_table() {
        for sym in [
            "LoadPerfCounterTextStringsA",
            "LoadPerfCounterTextStringsW",
            "UnloadPerfCounterTextStringsA",
            "UnloadPerfCounterTextStringsW",
            "InstallPerfDllA",
            "InstallPerfDllW",
            "BackupPerfRegistryToFileW",
            "RestorePerfRegistryFromFileW",
            "SetServiceAsTrustedA",
            "SetServiceAsTrustedW",
            "UpdatePerfNameFilesA",
            "UpdatePerfNameFilesW",
            "LoadMofFromInstalledServiceA",
            "LoadMofFromInstalledServiceW",
        ] {
            assert!(crate::lookup("loadperf.dll", sym).is_some(), "missing loadperf.dll!{sym}");
        }
    }

    #[test]
    fn load_unload_and_trust_services() {
        unsafe {
            assert_eq!(LoadPerfCounterTextStringsW(std::ptr::null(), TRUE), ERROR_INVALID_PARAMETER);
            assert_eq!(UnloadPerfCounterTextStringsA(std::ptr::null(), TRUE), ERROR_INVALID_PARAMETER);
            assert_eq!(SetServiceAsTrustedA(std::ptr::null(), std::ptr::null()), ERROR_INVALID_PARAMETER);

            assert_eq!(
                LoadPerfCounterTextStringsA(b"lodctr C:\\MyApp\\myperf.ini\0".as_ptr(), TRUE),
                ERROR_SUCCESS
            );
            {
                let reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
                let svc = reg.services.get("myperf").expect("myperf registered");
                assert_eq!(svc.driver_name, "myperf");
                assert!(svc.first_counter >= 1848);
                assert!(svc.last_counter >= svc.first_counter);
            }

            assert_eq!(
                SetServiceAsTrustedA(std::ptr::null(), b"MyPerfService\0".as_ptr()),
                ERROR_SUCCESS
            );
            {
                let reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
                assert!(reg.trusted_services.contains("myperfservice"));
            }

            assert_eq!(
                UnloadPerfCounterTextStringsA(b"unlodctr myperf\0".as_ptr(), TRUE),
                ERROR_SUCCESS
            );
            {
                let reg = perf_registry().lock().unwrap_or_else(|e| e.into_inner());
                assert!(!reg.services.contains_key("myperf"));
            }
        }
    }

    #[test]
    fn install_perf_dll_and_ini_parsing() {
        unsafe {
            // Remote host fails honestly
            let remote = to_wide_z("\\\\nonexistent-remote-host");
            let ini = to_wide_z("test.ini");
            assert_eq!(InstallPerfDllW(remote.as_ptr(), ini.as_ptr(), 0), RPC_S_SERVER_UNAVAILABLE);

            // Local install succeeds
            assert_eq!(InstallPerfDllA(b".\0".as_ptr(), b"LocalCounter.ini\0".as_ptr(), 0), ERROR_SUCCESS);

            // Direct INI parsing check
            let mut reg = PerfRegistry::new();
            reg.parse_and_register_ini(
                "fallback",
                "[info]\ndrivername=CustomSvc\n[text]\nOBJ_009_NAME=Custom Object\nOBJ_009_HELP=Measures custom ops\n",
            );
            let svc = reg.services.get("customsvc").unwrap();
            assert_eq!(reg.counter_text.get(&svc.first_counter).map(String::as_str), Some("Custom Object"));
            assert_eq!(
                reg.help_text.get(&(svc.first_counter + 1)).map(String::as_str),
                Some("Measures custom ops")
            );
        }
    }

    #[test]
    fn backup_and_restore_perf_registry_file() {
        unsafe {
            assert_eq!(BackupPerfRegistryToFileW(std::ptr::null(), std::ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(RestorePerfRegistryFromFileW(std::ptr::null(), std::ptr::null()), ERROR_INVALID_PARAMETER);

            let tmp_dir = std::env::temp_dir().join(format!(
                "port_factory_loadperf_test_{}",
                std::process::id()
            ));
            let _ = std::fs::create_dir_all(&tmp_dir);
            crate::path::add_mount("L:\\", &tmp_dir);

            let win_path = "L:\\loadperf_test_backup.ini";
            let w_path = to_wide_z(win_path);
            let w_comment = to_wide_z("unit test snapshot");

            assert_eq!(BackupPerfRegistryToFileW(w_path.as_ptr(), w_comment.as_ptr()), ERROR_SUCCESS);
            let backup_file = tmp_dir.join("loadperf_test_backup.ini");
            let contents = std::fs::read_to_string(&backup_file).expect("backup file written");
            assert!(contents.contains("unit test snapshot"));
            assert!(contents.contains("[Counters]"));
            assert_eq!(RestorePerfRegistryFromFileW(w_path.as_ptr(), std::ptr::null()), ERROR_SUCCESS);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }

    #[test]
    fn restore_backup_does_not_corrupt_trusted_services_or_overflow() {
        let mut reg = PerfRegistry::new();
        reg.trusted_services.insert("legitsvc".to_string());
        reg.install_from_ini_or_name("SampleDriver.ini");

        let backup = reg.serialize_backup(Some("roundtrip check"));
        assert!(backup.contains("[Trusted]"));
        assert!(backup.contains("[Services]"));

        let mut restored = PerfRegistry::new();
        restored.restore_backup(&backup);
        assert_eq!(restored.trusted_services.len(), 1);
        assert!(restored.trusted_services.contains("legitsvc"));
        assert!(!restored.trusted_services.contains("[services]"));
        assert!(restored
            .trusted_services
            .iter()
            .all(|s| !s.contains('=')));

        // Boundary check: u32::MAX counter index must saturate instead of panicking,
        // and subsequent installs/unloads must not overflow.
        let edge_backup = "[Counters]\n4294967295=MaxCounter\n[UnknownSection]\nShouldIgnore\n";
        restored.restore_backup(edge_backup);
        assert_eq!(restored.next_index, u32::MAX);
        assert!(!restored.trusted_services.contains("shouldignore"));

        // Installing after saturation fails cleanly with ERROR_OUTOFMEMORY instead of panicking
        assert_eq!(restored.install_from_ini_or_name("AfterMax.ini"), ERROR_OUTOFMEMORY);
        assert_eq!(
            restored.parse_and_register_ini(
                "fallback",
                "[info]\ndrivername=MaxIni\n[text]\nA_NAME=A\nA_HELP=HelpA\n"
            ),
            ERROR_OUTOFMEMORY
        );
        assert_eq!(
            restored.parse_and_register_ini("empty_ini", "[info]\ndrivername=EmptyMax\n"),
            ERROR_OUTOFMEMORY
        );

        // Edge case: unloading a service holding index u32::MAX or u32::MAX - 1 must not overflow
        restored.services.insert(
            "maxsvc".to_string(),
            ServiceCounters {
                driver_name: "maxsvc".to_string(),
                first_counter: u32::MAX,
                last_counter: u32::MAX,
                counter_indices: vec![u32::MAX - 1, u32::MAX],
            },
        );
        restored.unload_service("maxsvc");
        assert!(!restored.services.contains_key("maxsvc"));
    }
}
