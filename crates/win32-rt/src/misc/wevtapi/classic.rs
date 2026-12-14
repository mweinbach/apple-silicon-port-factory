//! `wevtapi.dll!EvtIntGetClassicLogDisplayName`: guest-only classic event log display names.
//!
//! Corroborated Win64 ABI and contract:
//! - Microsoft Open Specifications `[MS-EVEN6]` §3.1.4.29 `EvtRpcGetClassicLogDisplayName`
//!   (Opnum 28): `logName` (`1..=512`), `locale` (`LCID`, `0` -> thread locale), `flags`
//!   (`0x0` strict locale, `0x100` best-effort fallback), classic-log-only scope,
//!   `DisplayNameFile`/`DisplayNameID` lookup, and error codes (`ERROR_NOT_FOUND`,
//!   `ERROR_INVALID_DATA`, `ERROR_INVALID_PARAMETER`).
//! - MinGW-w64 `lib32/wevtapi.def`: `EvtIntGetClassicLogDisplayName@28` (7 arguments).
//! - Independent Windows `wevtapi.dll` client consumers (`BOOL WINAPI` with `WCHAR`
//!   `BufferSize`, `Buffer`, `BufferUsed`, and `ERROR_INSUFFICIENT_BUFFER` sizing).
//!
//! All registry lookups, environment expansions, PE datafile resource reads, and
//! classic channel metadata remain strictly inside the guest process and virtual drive.

use super::*;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory;
use crate::kernel32::process::{ExpandEnvironmentStringsW, FormatMessageW};
use crate::kernel32::string::GetThreadLocale;
use crate::teb::last_error;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const MAX_RPC_CHANNEL_NAME_LENGTH: usize = 512;
const EVT_CLASSIC_LOG_DISPLAY_NAME_FALLBACK: u32 = 0x100;
const EN_US_LCID: u32 = 0x0409;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

const LOAD_LIBRARY_AS_DATAFILE: u32 = 0x0000_0002;
const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0000_0200;
const FORMAT_MESSAGE_FROM_HMODULE: u32 = 0x0000_0800;

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

struct ModuleGuard {
    loader: &'static dyn crate::LoaderOps,
    hmod: usize,
}

impl Drop for ModuleGuard {
    fn drop(&mut self) {
        self.loader.free_library(self.hmod);
    }
}

fn read_log_name(log_name: LPCWSTR) -> Result<String, u32> {
    let raw = match memory::read_terminated_bytes::<2>(
        log_name as usize,
        MAX_RPC_CHANNEL_NAME_LENGTH + 1,
    ) {
        Ok(bytes) => bytes,
        Err(ERROR_INSUFFICIENT_BUFFER) => return Err(ERROR_INVALID_PARAMETER),
        Err(e) => return Err(e),
    };
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if units.is_empty() || units.len() > MAX_RPC_CHANNEL_NAME_LENGTH {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = String::from_utf16(&units).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if name.contains('\\') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(name)
}

unsafe fn query_reg_string(key: HANDLE, value_name: &str) -> Result<Option<(String, u32)>, u32> {
    let wide_name = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut byte_len = 0u32;
    let rc = RegQueryValueExW(
        key,
        wide_name.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut byte_len,
    );
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
        return Err(ERROR_INVALID_DATA);
    }
    if (ty != REG_SZ && ty != REG_EXPAND_SZ) || byte_len == 0 || byte_len > 65536 || byte_len % 2 != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut buf = vec![0u8; byte_len as usize];
    let mut actual_len = byte_len;
    let rc = RegQueryValueExW(
        key,
        wide_name.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut actual_len,
    );
    if rc != ERROR_SUCCESS || actual_len as usize > buf.len() || actual_len % 2 != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let units: Vec<u16> = buf[..actual_len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let text = String::from_utf16(&units[..end]).map_err(|_| ERROR_INVALID_DATA)?;
    Ok(Some((text, ty)))
}

unsafe fn query_reg_dword(key: HANDLE, value_name: &str) -> Result<Option<u32>, u32> {
    let wide_name = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut bytes = [0u8; 4];
    let mut len = 4u32;
    let rc = RegQueryValueExW(
        key,
        wide_name.as_ptr(),
        null_mut(),
        &mut ty,
        bytes.as_mut_ptr(),
        &mut len,
    );
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS || ty != REG_DWORD || len != 4 {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(Some(u32::from_le_bytes(bytes)))
}

unsafe fn expand_guest_env(raw: &str) -> Result<String, u32> {
    let src = to_wide_z(raw);
    let needed = ExpandEnvironmentStringsW(src.as_ptr(), null_mut(), 0);
    if needed == 0 || needed > 32767 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut buf = vec![0u16; needed as usize];
    let written = ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), needed);
    if written == 0 || written > needed {
        return Err(ERROR_INVALID_DATA);
    }
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..end]).map_err(|_| ERROR_INVALID_DATA)
}

unsafe fn format_module_message(hmod: usize, msg_id: u32, lang_id: u16) -> Option<String> {
    let flags = FORMAT_MESSAGE_FROM_HMODULE | FORMAT_MESSAGE_IGNORE_INSERTS;
    for cap in [1024u32, 4096u32] {
        let mut buf = vec![0u16; cap as usize];
        set_last_error(ERROR_SUCCESS);
        let len = FormatMessageW(
            flags,
            hmod as *const c_void,
            msg_id,
            lang_id as u32,
            buf.as_mut_ptr(),
            cap,
            null(),
        );
        if len > 0 {
            let text = String::from_utf16_lossy(&buf[..len as usize]);
            return Some(text.trim_end_matches("\r\n").to_string());
        }
        if last_error() != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
    }
    None
}

unsafe fn lookup_registry_classic_display_name(
    log_name: &str,
    effective_locale: u32,
    allow_fallback: bool,
) -> Result<Option<String>, u32> {
    let subkey = to_wide_z(&format!("SYSTEM\\CurrentControlSet\\Services\\EventLog\\{log_name}"));
    let mut hkey = null_mut();
    let rc = RegOpenKeyExW(HKLM, subkey.as_ptr(), 0, KEY_READ, &mut hkey);
    if rc == ERROR_FILE_NOT_FOUND || rc == ERROR_PATH_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let _guard = RegKeyGuard(hkey);

    let Some((raw_file, file_ty)) = query_reg_string(hkey, "DisplayNameFile")? else {
        return Err(ERROR_INVALID_DATA);
    };
    let Some(display_id) = query_reg_dword(hkey, "DisplayNameID")? else {
        return Err(ERROR_INVALID_DATA);
    };
    let path = if file_ty == REG_EXPAND_SZ {
        expand_guest_env(&raw_file)?
    } else {
        raw_file
    };
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with("\\\\")
        || crate::path::device_name(&path).is_some()
    {
        return Err(ERROR_INVALID_DATA);
    }

    let Some(loader) = crate::try_loader() else {
        return Err(ERROR_NOT_FOUND);
    };
    let hmod = loader
        .load_library(&path, LOAD_LIBRARY_AS_DATAFILE)
        .map_err(|_| ERROR_NOT_FOUND)?;
    let _mod_guard = ModuleGuard { loader, hmod };

    let lang_id = (effective_locale & 0xFFFF) as u16;
    if lang_id != 0 {
        if let Some(msg) = format_module_message(hmod, display_id, lang_id) {
            return Ok(Some(msg));
        }
    }
    if allow_fallback {
        let primary = lang_id & 0x03FF;
        if primary != 0 {
            let default_sub = (1u16 << 10) | primary;
            if default_sub != lang_id {
                if let Some(msg) = format_module_message(hmod, display_id, default_sub) {
                    return Ok(Some(msg));
                }
            }
        }
        if let Some(msg) = format_module_message(hmod, display_id, 0) {
            return Ok(Some(msg));
        }
    }
    Err(ERROR_NOT_FOUND)
}

unsafe fn run(
    session: HANDLE,
    log_name: LPCWSTR,
    locale: u32,
    flags: u32,
    buffer_size: u32,
    buffer: LPWSTR,
    buffer_used: *mut u32,
) -> Result<(), u32> {
    if log_name.is_null()
        || buffer_used.is_null()
        || (buffer_size > 0 && buffer.is_null())
        || (flags & !EVT_CLASSIC_LOG_DISPLAY_NAME_FALLBACK) != 0
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(buffer_used as usize, 4, true) {
        return Err(ERROR_NOACCESS);
    }
    if buffer_size > 0 {
        let buf_bytes = (buffer_size as usize)
            .checked_mul(2)
            .ok_or(ERROR_INVALID_PARAMETER)?;
        if !memory::guest_io_accessible(buffer as usize, buf_bytes, true) {
            return Err(ERROR_NOACCESS);
        }
    }

    let name = read_log_name(log_name)?;

    let builtin_classic_name = {
        let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        validate_session(&st, session)?;
        st.channels
            .get(&name.to_ascii_lowercase())
            .and_then(|cfg| cfg.classic_eventlog.then(|| cfg.name.clone()))
    };

    let effective_locale = if locale == 0 {
        GetThreadLocale()
    } else {
        locale
    };
    let allow_fallback = (flags & EVT_CLASSIC_LOG_DISPLAY_NAME_FALLBACK) != 0;

    let display_name = match lookup_registry_classic_display_name(
        &name,
        effective_locale,
        allow_fallback,
    )? {
        Some(resolved) => resolved,
        None => match builtin_classic_name {
            Some(classic_name) => {
                if effective_locale == EN_US_LCID || allow_fallback {
                    classic_name
                } else {
                    return Err(ERROR_NOT_FOUND);
                }
            }
            None => return Err(ERROR_NOT_FOUND),
        },
    };

    let wide = to_wide_z(&display_name);
    let needed = u32::try_from(wide.len()).map_err(|_| ERROR_INVALID_PARAMETER)?;
    memory::write_guest_io_bytes(buffer_used.cast(), &needed.to_le_bytes())
        .map_err(|_| ERROR_NOACCESS)?;
    if buffer.is_null() || buffer_size < needed {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    let mut out_bytes = Vec::with_capacity(wide.len() * 2);
    for unit in wide {
        out_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    memory::write_guest_io_bytes(buffer.cast(), &out_bytes).map_err(|_| ERROR_NOACCESS)?;
    Ok(())
}

pub unsafe extern "win64" fn EvtIntGetClassicLogDisplayName(
    Session: HANDLE,
    LogName: LPCWSTR,
    Locale: u32,
    Flags: u32,
    BufferSize: u32,
    Buffer: LPWSTR,
    BufferUsed: *mut u32,
) -> BOOL {
    match run(Session, LogName, Locale, Flags, BufferSize, Buffer, BufferUsed) {
        Ok(()) => TRUE,
        Err(e) => {
            set_last_error(e);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};

    const KEY_WRITE: u32 = 0x0002_0006;

    fn odd_wide(s: &str) -> Vec<u8> {
        let mut raw = vec![0x55u8];
        for unit in to_wide_z(s) {
            raw.extend_from_slice(&unit.to_le_bytes());
        }
        raw
    }

    fn decode_wide_bytes(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        String::from_utf16(&units[..end]).unwrap()
    }

    #[test]
    fn builtin_classic_logs_sizing_alignment_and_locale_fallback() {
        unsafe {
            let sess = EvtOpenSession(EVT_RPC_LOGIN, null_mut(), 0, 0);
            assert!(!sess.is_null());

            for &(query_name, expected) in &[
                ("Application", "Application"),
                ("system", "System"),
                ("SECURITY", "Security"),
            ] {
                let name_raw = odd_wide(query_name);
                let name_ptr = name_raw.as_ptr().add(1) as LPCWSTR;
                let mut used_raw = [0xAAu8; 6];
                let used_ptr = used_raw.as_mut_ptr().add(1) as *mut u32;

                assert_eq!(
                    EvtIntGetClassicLogDisplayName(
                        sess,
                        name_ptr,
                        0,
                        0,
                        0,
                        null_mut(),
                        used_ptr,
                    ),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
                let needed = u32::from_le_bytes(used_raw[1..5].try_into().unwrap());
                assert_eq!(needed, expected.encode_utf16().count() as u32 + 1);
                assert_eq!(used_raw[0], 0xAA);
                assert_eq!(used_raw[5], 0xAA);

                // Buffer one WCHAR short must fail without writing guard bytes.
                let mut short_buf = vec![0xCCu8; needed as usize * 2 + 2];
                assert_eq!(
                    EvtIntGetClassicLogDisplayName(
                        null_mut(),
                        name_ptr,
                        EN_US_LCID,
                        0,
                        needed - 1,
                        short_buf.as_mut_ptr().add(1) as LPWSTR,
                        used_ptr,
                    ),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
                assert!(short_buf.iter().all(|&b| b == 0xCC));

                // Exact fit at odd alignment preserves surrounding guard bytes.
                let mut out = vec![0x77u8; needed as usize * 2 + 2];
                assert_eq!(
                    EvtIntGetClassicLogDisplayName(
                        sess,
                        name_ptr,
                        0,
                        0,
                        needed,
                        out.as_mut_ptr().add(1) as LPWSTR,
                        used_ptr,
                    ),
                    TRUE
                );
                assert_eq!(out[0], 0x77);
                assert_eq!(out[needed as usize * 2 + 1], 0x77);
                assert_eq!(decode_wide_bytes(&out[1..1 + needed as usize * 2]), expected);
            }

            // Strict non-en-US locale fails with ERROR_NOT_FOUND; 0x100 fallback succeeds.
            let sys = to_wide_z("System");
            let mut buf = [0u16; 32];
            let mut used = 0u32;
            assert_eq!(
                EvtIntGetClassicLogDisplayName(
                    null_mut(),
                    sys.as_ptr(),
                    0x040C,
                    0,
                    buf.len() as u32,
                    buf.as_mut_ptr(),
                    &mut used,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOT_FOUND);

            assert_eq!(
                EvtIntGetClassicLogDisplayName(
                    null_mut(),
                    sys.as_ptr(),
                    0x040C,
                    EVT_CLASSIC_LOG_DISPLAY_NAME_FALLBACK,
                    buf.len() as u32,
                    buf.as_mut_ptr(),
                    &mut used,
                ),
                TRUE
            );
            assert_eq!(used, 7);
            assert_eq!(String::from_utf16_lossy(&buf[..6]), "System");

            assert_eq!(EvtClose(sess), TRUE);
        }
    }

    #[test]
    fn negative_validation_non_classic_channels_and_registry_errors() {
        unsafe {
            let mut buf = [0u16; 64];
            let mut used = 0u32;
            let sys = to_wide_z("System");

            // Invalid parameter cases.
            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), null(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), sys.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), sys.as_ptr(), 0, 0, 64, null_mut(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            for bad_flags in [1u32, 0x101, 0x200, u32::MAX] {
                assert_eq!(
                    EvtIntGetClassicLogDisplayName(
                        null_mut(),
                        sys.as_ptr(),
                        0,
                        bad_flags,
                        64,
                        buf.as_mut_ptr(),
                        &mut used,
                    ),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }

            let empty = to_wide_z("");
            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), empty.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let traversal = to_wide_z("System\\Sub");
            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), traversal.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let too_long = to_wide_z(&"A".repeat(MAX_RPC_CHANNEL_NAME_LENGTH + 1));
            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), too_long.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Invalid session handles: bogus handle and non-session EVT_HANDLE.
            assert_eq!(
                EvtIntGetClassicLogDisplayName(
                    0xDEAD_BEEFusize as HANDLE,
                    sys.as_ptr(),
                    0,
                    0,
                    64,
                    buf.as_mut_ptr(),
                    &mut used,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            let q = EvtQuery(null_mut(), sys.as_ptr(), null(), EVT_QUERY_CHANNEL_PATH);
            assert!(!q.is_null());
            assert_eq!(
                EvtIntGetClassicLogDisplayName(q, sys.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(EvtClose(q), TRUE);

            // Non-classic Crimson channels and missing logs must fail with ERROR_NOT_FOUND.
            for non_classic in [
                "Setup",
                "ForwardedEvents",
                "Microsoft-Windows-Eventlog/Operational",
                "WevtClassicMissingLog",
            ] {
                let w = to_wide_z(non_classic);
                assert_eq!(
                    EvtIntGetClassicLogDisplayName(null_mut(), w.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_NOT_FOUND);
            }

            // Custom guest registry classic log without DisplayNameFile/DisplayNameID -> ERROR_INVALID_DATA.
            let reg_sub = to_wide_z("SYSTEM\\CurrentControlSet\\Services\\EventLog\\WevtUnitClassicBad");
            let mut hkey = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    reg_sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let bad_name = to_wide_z("WevtUnitClassicBad");
            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), bad_name.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);

            // Host Unix path in DisplayNameFile must be rejected with ERROR_INVALID_DATA.
            let file_val = to_wide_z("DisplayNameFile");
            let id_val = to_wide_z("DisplayNameID");
            let unix_path = to_wide_z("/etc/passwd");
            let mut unix_bytes = Vec::with_capacity(unix_path.len() * 2);
            for u in unix_path {
                unix_bytes.extend_from_slice(&u.to_le_bytes());
            }
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    file_val.as_ptr(),
                    0,
                    REG_SZ,
                    unix_bytes.as_ptr(),
                    unix_bytes.len() as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    id_val.as_ptr(),
                    0,
                    REG_DWORD,
                    100u32.to_le_bytes().as_ptr(),
                    4,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), bad_name.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);

            // Missing guest DLL in DisplayNameFile must fail with ERROR_NOT_FOUND.
            let missing_dll = to_wide_z("C:\\Windows\\System32\\wevt_missing_unit.dll");
            let mut dll_bytes = Vec::with_capacity(missing_dll.len() * 2);
            for u in missing_dll {
                dll_bytes.extend_from_slice(&u.to_le_bytes());
            }
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    file_val.as_ptr(),
                    0,
                    REG_SZ,
                    dll_bytes.as_ptr(),
                    dll_bytes.len() as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                EvtIntGetClassicLogDisplayName(null_mut(), bad_name.as_ptr(), 0, 0, 64, buf.as_mut_ptr(), &mut used),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOT_FOUND);

            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(HKLM, reg_sub.as_ptr()), ERROR_SUCCESS);
        }
    }
}
