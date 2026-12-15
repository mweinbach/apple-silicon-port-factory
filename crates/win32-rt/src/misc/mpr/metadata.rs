//! Local WNet drive-restoration and File Manager metadata queries for `mpr.dll`
//! (`WNetRestoreConnection`, `WNetGetPropertyTextA`, `WNetFMXGetPermCaps`).
//!
//! Contracts cross-referenced against:
//! - mingw-w64 `lib32/mpr.def` (`WNetRestoreConnection@8`,
//!   `WNetGetPropertyTextA@24`, `WNetFMXGetPermCaps@4`)
//! - mingw-w64 `npapi.h` (`WNTYPE_FILE`, `WNPS_FILE`, `WNPS_DIR`, `WNPS_MULT`,
//!   `NPGetPropertyText`, `NPPropertyDialog`, `NPFMXGetPermCaps`)
//! - Microsoft Learn (`WNetRestoreConnectionW`, `NPGetPropertyText`,
//!   `NPPropertyDialog`, `NPFMXGetPermCaps`) and Microsoft `winfile` `src/mpr.h`
//!
//! All connection state is strictly guest-local in `mpr_state()`: no credentials,
//! host filesystem queries, or network traffic. `WNetGetPropertyTextA` advertises
//! the single read-only `"Network..."` property button (`iButton == 1` for
//! `WNPS_FILE`/`WNPS_DIR` and `iButton == 11` for `WNPS_MULT`) handled by
//! `WNetPropertyDialogA`, and empty text for higher valid File Manager slots.

use super::*;
use crate::kernel32::memory::{read_terminated_bytes, read_terminated_text};
use crate::kernel32::string::MultiByteToWideChar;
use crate::misc::mswsock::storage::writable;
use crate::types::err;

pub(super) const WNTYPE_FILE: DWORD = 2;
pub(super) const WNPS_FILE: DWORD = 0;
pub(super) const WNPS_DIR: DWORD = 1;
pub(super) const WNPS_MULT: DWORD = 2;
pub(super) const PROPERTY_BUTTON_TEXT: &str = "Network...";
pub(super) const MAX_PROPERTY_MULT_ITEMS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedNetworkDisk {
    pub lifetime: std::sync::Arc<()>,
    pub input_path: String,
    pub canonical_key: String,
    pub local_name: Option<String>,
    pub remote_name: String,
    pub provider: String,
    pub comment: String,
}

fn restore_one_or_all(device: Option<&str>) -> DWORD {
    let mut state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    match device {
        None => {
            let saved: Vec<(String, NetConnection)> = state
                .remembered
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (key, mut conn) in saved {
                conn.lifetime = std::sync::Arc::new(());
                state.active.entry(key).or_insert(conn);
            }
            WN_SUCCESS
        }
        Some(name) => {
            if name.is_empty() {
                return WN_BAD_LOCALNAME;
            }
            let key = canonical_key(name);
            if let Some(mut conn) = state.remembered.get(&key).cloned() {
                conn.lifetime = std::sync::Arc::new(());
                state.active.entry(key).or_insert(conn);
                WN_SUCCESS
            } else {
                WN_NOT_CONNECTED
            }
        }
    }
}

pub(super) unsafe fn restore_connection_ansi(_hwnd_owner: HWND, lpsz_device: LPCSTR) -> DWORD {
    if lpsz_device.is_null() {
        return finish_wnet(restore_one_or_all(None));
    }
    let Ok(name) = read_terminated_text(lpsz_device as usize, false, DEFAULT_MAX_STR_LEN) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    finish_wnet(restore_one_or_all(Some(&name)))
}

pub(super) unsafe fn restore_connection_wide(_hwnd_owner: HWND, lpsz_device: LPCWSTR) -> DWORD {
    if lpsz_device.is_null() {
        return finish_wnet(restore_one_or_all(None));
    }
    let Ok(name) = read_terminated_text(lpsz_device as usize, true, DEFAULT_MAX_STR_LEN) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    finish_wnet(restore_one_or_all(Some(&name)))
}

/// Legacy Windows NT unsuffixed Unicode entry point for `WNetRestoreConnectionW`.
pub unsafe extern "win64" fn WNetRestoreConnection(
    hwnd_owner: HWND,
    lpsz_device: LPCWSTR,
) -> DWORD {
    restore_connection_wide(hwnd_owner, lpsz_device)
}

pub(super) unsafe fn read_guest_ansi_name(ptr: LPCSTR) -> Result<String, DWORD> {
    if ptr.is_null() {
        return Err(WN_BAD_POINTER);
    }
    let bytes = match read_terminated_bytes::<1>(ptr as usize, DEFAULT_MAX_STR_LEN) {
        Ok(b) => b,
        Err(code) if code == err::ERROR_INSUFFICIENT_BUFFER => return Err(WN_BAD_VALUE),
        Err(_) => return Err(WN_BAD_POINTER),
    };
    if bytes.is_empty() {
        return Ok(String::new());
    }
    if bytes.is_ascii() {
        return Ok(String::from_utf8(bytes).unwrap_or_default());
    }
    let needed = MultiByteToWideChar(
        0, // CP_ACP
        0,
        bytes.as_ptr(),
        bytes.len() as i32,
        std::ptr::null_mut(),
        0,
    );
    if needed > 0 {
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            0,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written > 0 {
            return Ok(String::from_utf16_lossy(
                &wide[..(written as usize).min(wide.len())],
            ));
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn split_mult_paths(input: &str) -> Result<Vec<String>, DWORD> {
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut saw_token = false;
    for ch in input.chars() {
        match ch {
            '"' => {
                if in_quotes {
                    if current.is_empty() {
                        return Err(WN_BAD_VALUE);
                    }
                    in_quotes = false;
                } else {
                    in_quotes = true;
                    saw_token = true;
                }
            }
            c if c.is_ascii_whitespace() && !in_quotes => {
                if saw_token {
                    if current.is_empty() || paths.len() >= MAX_PROPERTY_MULT_ITEMS {
                        return Err(WN_BAD_VALUE);
                    }
                    paths.push(std::mem::take(&mut current));
                    saw_token = false;
                }
            }
            c => {
                saw_token = true;
                current.push(c);
            }
        }
    }
    if in_quotes {
        return Err(WN_BAD_VALUE);
    }
    if saw_token {
        if current.is_empty() || paths.len() >= MAX_PROPERTY_MULT_ITEMS {
            return Err(WN_BAD_VALUE);
        }
        paths.push(current);
    }
    if paths.is_empty() {
        return Err(WN_BAD_VALUE);
    }
    Ok(paths)
}

fn suffix_stays_within_root(suffix: &str) -> bool {
    let mut depth: isize = 0;
    for seg in suffix.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => depth += 1,
        }
    }
    true
}

fn unc_matches_connection(unc_clean: &str, conn_remote: &str) -> Option<usize> {
    let conn_norm_owned = conn_remote.replace('/', "\\");
    let conn_norm = conn_norm_owned.trim_end_matches('\\');
    if conn_norm.is_empty() {
        return None;
    }
    let unc_trimmed = unc_clean.trim_end_matches('\\');
    if unc_trimmed.len() < conn_norm.len() {
        return None;
    }
    if !unc_trimmed
        .get(..conn_norm.len())?
        .eq_ignore_ascii_case(conn_norm)
    {
        return None;
    }
    let tail = &unc_trimmed[conn_norm.len()..];
    if !tail.is_empty() && !tail.starts_with('\\') {
        return None;
    }
    if !suffix_stays_within_root(tail.trim_start_matches('\\')) {
        return None;
    }
    Some(conn_norm.len())
}

pub(super) fn resolve_live_network_disk(
    raw: &str,
    bad_syntax_err: DWORD,
) -> Result<ResolvedNetworkDisk, DWORD> {
    if raw.is_empty() {
        return Err(bad_syntax_err);
    }
    let normalized = raw.replace('/', "\\");
    let path = normalized.as_str();
    let drive_path = if let Some(local) = path
        .strip_prefix(r"\\?\")
        .filter(|p| p.get(..2).is_some_and(is_valid_drive_device))
    {
        local
    } else if path.starts_with(r"\\") {
        let unc = UncPath::parse(path).ok_or(bad_syntax_err)?;
        let (share_root, _) = unc.share_parts().ok_or(bad_syntax_err)?;
        if !suffix_stays_within_root(unc.suffix) {
            return Err(bad_syntax_err);
        }
        let unc_clean = if path
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\UNC\"))
        {
            format!(r"\\{}", &path[8..])
        } else {
            normalized.clone()
        };
        let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
        let direct_keys = [
            canonical_key(unc_clean.trim_end_matches('\\')),
            canonical_key(&share_root),
        ];
        for key in &direct_keys {
            if let Some(conn) = state.active.get(key) {
                if conn.resource_type == RESOURCETYPE_DISK
                    && unc_matches_connection(&unc_clean, &conn.remote_name).is_some()
                {
                    return Ok(ResolvedNetworkDisk {
                        lifetime: conn.lifetime.clone(),
                        input_path: raw.to_string(),
                        canonical_key: key.clone(),
                        local_name: conn.local_name.clone(),
                        remote_name: conn.remote_name.clone(),
                        provider: conn.provider.clone(),
                        comment: conn.comment.clone(),
                    });
                }
            }
        }
        let mut best_active: Option<(usize, &String, &NetConnection)> = None;
        for (key, conn) in &state.active {
            if conn.resource_type != RESOURCETYPE_DISK {
                continue;
            }
            if let Some(match_len) = unc_matches_connection(&unc_clean, &conn.remote_name) {
                if best_active.is_none_or(|(best_len, _, _)| match_len > best_len) {
                    best_active = Some((match_len, key, conn));
                }
            }
        }
        if let Some((_, key, conn)) = best_active {
            return Ok(ResolvedNetworkDisk {
                lifetime: conn.lifetime.clone(),
                input_path: raw.to_string(),
                canonical_key: key.clone(),
                local_name: conn.local_name.clone(),
                remote_name: conn.remote_name.clone(),
                provider: conn.provider.clone(),
                comment: conn.comment.clone(),
            });
        }
        if state.remembered.values().any(|conn| {
            conn.resource_type == RESOURCETYPE_DISK
                && unc_matches_connection(&unc_clean, &conn.remote_name).is_some()
        }) {
            return Err(WN_CONNECTION_CLOSED);
        }
        return Err(WN_NOT_CONNECTED);
    } else {
        path
    };
    let Some(drive) = drive_path.get(..2).filter(|s| is_valid_drive_device(s)) else {
        return Err(bad_syntax_err);
    };
    if drive_path.len() > 2
        && (!drive_path[2..].starts_with('\\') || !suffix_stays_within_root(&drive_path[2..]))
    {
        return Err(bad_syntax_err);
    }
    let key = canonical_key(drive);
    let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    match state.active.get(&key) {
        Some(conn) if conn.resource_type == RESOURCETYPE_DISK => Ok(ResolvedNetworkDisk {
            lifetime: conn.lifetime.clone(),
            input_path: raw.to_string(),
            canonical_key: key.clone(),
            local_name: conn.local_name.clone().or(Some(key)),
            remote_name: conn.remote_name.clone(),
            provider: conn.provider.clone(),
            comment: conn.comment.clone(),
        }),
        _ if state
            .remembered
            .get(&key)
            .is_some_and(|conn| conn.resource_type == RESOURCETYPE_DISK) =>
        {
            Err(WN_CONNECTION_CLOSED)
        }
        _ => Err(WN_NOT_CONNECTED),
    }
}

pub(super) fn resolve_property_targets(
    n_prop_sel: DWORD,
    raw_name: &str,
) -> Result<Vec<ResolvedNetworkDisk>, DWORD> {
    match n_prop_sel {
        WNPS_FILE | WNPS_DIR => Ok(vec![resolve_live_network_disk(raw_name, WN_BAD_VALUE)?]),
        WNPS_MULT => {
            let paths = split_mult_paths(raw_name)?;
            let mut resolved = Vec::with_capacity(paths.len());
            for item in &paths {
                resolved.push(resolve_live_network_disk(item, WN_BAD_VALUE)?);
            }
            Ok(resolved)
        }
        _ => Err(WN_BAD_VALUE),
    }
}

/// Validates `(n_prop_sel, i_button)` per Microsoft Learn `NPGetPropertyText` /
/// `NPPropertyDialog`:
/// - `WNPS_FILE` / `WNPS_DIR`: `1..=6` (`1` is the active `"Network..."` button)
/// - `WNPS_MULT`: `11..=16` (`11` is the active `"Network..."` button)
pub(super) fn classify_property_button(n_prop_sel: DWORD, i_button: DWORD) -> Result<bool, DWORD> {
    match n_prop_sel {
        WNPS_FILE | WNPS_DIR => match i_button {
            1 => Ok(true),
            2..=6 => Ok(false),
            _ => Err(WN_BAD_VALUE),
        },
        WNPS_MULT => match i_button {
            11 => Ok(true),
            12..=16 => Ok(false),
            _ => Err(WN_BAD_VALUE),
        },
        _ => Err(WN_BAD_VALUE),
    }
}

pub unsafe extern "win64" fn WNetGetPropertyTextA(
    i_button: DWORD,
    n_prop_sel: DWORD,
    lpsz_name: LPSTR,
    lpsz_button_name: LPSTR,
    n_button_name_length: DWORD,
    n_type: DWORD,
) -> DWORD {
    if n_type != WNTYPE_FILE {
        return finish_wnet(WN_NOT_SUPPORTED);
    }
    let has_button = match classify_property_button(n_prop_sel, i_button) {
        Ok(has) => has,
        Err(code) => return finish_wnet(code),
    };
    if lpsz_name.is_null() || lpsz_button_name.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let raw_name = match read_guest_ansi_name(lpsz_name) {
        Ok(name) => name,
        Err(code) => return finish_wnet(code),
    };
    if let Err(code) = resolve_property_targets(n_prop_sel, &raw_name) {
        return finish_wnet(code);
    }
    let text_bytes: &[u8] = if has_button {
        PROPERTY_BUTTON_TEXT.as_bytes()
    } else {
        b""
    };
    let required_len = text_bytes.len() + 1;
    if (n_button_name_length as usize) < required_len {
        return finish_wnet(WN_MORE_DATA);
    }
    if writable(lpsz_button_name, n_button_name_length as usize).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    if !text_bytes.is_empty() {
        std::ptr::copy_nonoverlapping(text_bytes.as_ptr(), lpsz_button_name, text_bytes.len());
    }
    std::ptr::write_unaligned(lpsz_button_name.add(text_bytes.len()), 0u8);
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetFMXGetPermCaps(lp_drive_name: LPWSTR) -> DWORD {
    if lp_drive_name.is_null() {
        set_last_error(WN_BAD_POINTER);
        return 0;
    }
    let Ok(drive) = read_terminated_text(lp_drive_name as usize, true, DEFAULT_MAX_STR_LEN) else {
        set_last_error(WN_BAD_POINTER);
        return 0;
    };
    if let Err(code) = resolve_live_network_disk(&drive, WN_BAD_LOCALNAME) {
        set_last_error(code);
        return 0;
    }
    // The local built-in LanMan provider exposes no File Manager Security
    // permission-editor dialogs (consistent with WNetGetCapabilities(WNNC_DIALOG)
    // omitting WNNC_DLG_PERMISSIONEDITOR), so the valid capability bitmask is 0.
    set_last_error(WN_SUCCESS);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const WNNC_DLG_PROPERTYDIALOG_BIT: DWORD = 0x0000_0020;
    const WNNC_DLG_PERMISSIONEDITOR_BIT: DWORD = 0x0000_0100;

    static METADATA_TEST: Mutex<()> = Mutex::new(());

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct DriveGuard(&'static str);

    impl Drop for DriveGuard {
        fn drop(&mut self) {
            let w = wide(self.0);
            unsafe {
                let _ = WNetCancelConnection2W(w.as_ptr(), CONNECT_UPDATE_PROFILE, TRUE);
            }
        }
    }

    unsafe fn map_remembered_drive(drive: &str, remote: &str) {
        let mut local_w = wide(drive);
        let mut remote_w = wide(remote);
        let mut nr = NetResourceW {
            dw_scope: 0,
            dw_type: RESOURCETYPE_DISK,
            dw_display_type: 0,
            dw_usage: 0,
            lp_local_name: local_w.as_mut_ptr(),
            lp_remote_name: remote_w.as_mut_ptr(),
            lp_comment: std::ptr::null_mut(),
            lp_provider: std::ptr::null_mut(),
        };
        assert_eq!(
            WNetAddConnection2W(
                &mut nr,
                std::ptr::null(),
                std::ptr::null(),
                CONNECT_UPDATE_PROFILE,
            ),
            WN_SUCCESS
        );
    }

    unsafe fn map_deviceless_unc(remote: &str) {
        let mut remote_w = wide(remote);
        let mut nr = NetResourceW {
            dw_scope: 0,
            dw_type: RESOURCETYPE_DISK,
            dw_display_type: 0,
            dw_usage: 0,
            lp_local_name: std::ptr::null_mut(),
            lp_remote_name: remote_w.as_mut_ptr(),
            lp_comment: std::ptr::null_mut(),
            lp_provider: std::ptr::null_mut(),
        };
        assert_eq!(
            WNetAddConnection2W(&mut nr, std::ptr::null(), std::ptr::null(), 0),
            WN_SUCCESS
        );
    }

    #[test]
    fn restore_connection_restores_single_and_all_remembered_drives_with_unaligned_input() {
        let _lock = METADATA_TEST.lock().unwrap();
        let _g1 = DriveGuard("V:");
        let _g2 = DriveGuard("U:");

        unsafe {
            map_remembered_drive("V:", r"\\filesrv\alpha");
            map_remembered_drive("U:", r"\\filesrv\beta");

            let v_w = wide("V:");
            let u_w = wide("U:");
            let q_w = wide("Q:");
            let empty_w = wide("");

            // Cancel active mappings while keeping remembered profile entries.
            assert_eq!(WNetCancelConnectionW(v_w.as_ptr(), TRUE), WN_SUCCESS);
            assert_eq!(WNetCancelConnectionW(u_w.as_ptr(), TRUE), WN_SUCCESS);

            let mut out = [0u16; 64];
            let mut cap = out.len() as DWORD;
            assert_eq!(
                WNetGetConnectionW(v_w.as_ptr(), out.as_mut_ptr(), &mut cap),
                WN_CONNECTION_CLOSED
            );
            assert_eq!(
                WNetGetConnectionW(u_w.as_ptr(), out.as_mut_ptr(), &mut cap),
                WN_CONNECTION_CLOSED
            );

            // Error paths: empty name and unremembered drive.
            assert_eq!(
                WNetRestoreConnection(std::ptr::null_mut(), empty_w.as_ptr()),
                WN_BAD_LOCALNAME
            );
            assert_eq!(
                WNetRestoreConnection(std::ptr::null_mut(), q_w.as_ptr()),
                WN_NOT_CONNECTED
            );

            // Restore single drive via unaligned UTF-16 buffer (lowercase "v:").
            let lower_v = wide("v:");
            let mut unaligned = vec![0x5au8; 1 + lower_v.len() * 2 + 1];
            for (i, &unit) in lower_v.iter().enumerate() {
                let bytes = unit.to_le_bytes();
                unaligned[1 + i * 2] = bytes[0];
                unaligned[1 + i * 2 + 1] = bytes[1];
            }
            let unaligned_ptr = unaligned.as_ptr().add(1).cast::<u16>();
            assert_eq!(
                WNetRestoreConnection(std::ptr::null_mut(), unaligned_ptr),
                WN_SUCCESS
            );

            cap = out.len() as DWORD;
            assert_eq!(
                WNetGetConnectionW(v_w.as_ptr(), out.as_mut_ptr(), &mut cap),
                WN_SUCCESS
            );
            assert_eq!(read_wide_z(out.as_ptr(), out.len()), r"\\filesrv\alpha");
            // U: is still disconnected until NULL restores all remembered mappings.
            cap = out.len() as DWORD;
            assert_eq!(
                WNetGetConnectionW(u_w.as_ptr(), out.as_mut_ptr(), &mut cap),
                WN_CONNECTION_CLOSED
            );

            // NULL device restores all remaining remembered drives.
            assert_eq!(
                WNetRestoreConnection(std::ptr::null_mut(), std::ptr::null()),
                WN_SUCCESS
            );
            cap = out.len() as DWORD;
            assert_eq!(
                WNetGetConnectionW(u_w.as_ptr(), out.as_mut_ptr(), &mut cap),
                WN_SUCCESS
            );
            assert_eq!(read_wide_z(out.as_ptr(), out.len()), r"\\filesrv\beta");
        }
    }

    #[test]
    fn property_text_a_and_fmx_perm_caps_track_local_wnet_mappings() {
        let _lock = METADATA_TEST.lock().unwrap();
        let _guard = DriveGuard("V:");
        let _guard_unc = DriveGuard(r"\\filesrv\deviceless");

        unsafe {
            // Capabilities advertise property dialog support and omit permission editor.
            let dlg_caps = WNetGetCapabilities(WNNC_DIALOG);
            assert_eq!(WNetGetCaps(WNNC_DIALOG), dlg_caps);
            assert_ne!(dlg_caps & WNNC_DLG_PROPERTYDIALOG_BIT, 0);
            assert_eq!(dlg_caps & WNNC_DLG_PERMISSIONEDITOR_BIT, 0);

            map_remembered_drive("V:", r"\\filesrv\docs");
            map_deviceless_unc(r"\\filesrv\deviceless");

            // Unaligned output buffer with sentinel bytes around it.
            let mut raw = [0x5au8; 24];
            let btn = raw.as_mut_ptr().add(1);
            let mut path_v = *b"V:\\report.txt\0";
            let mut path_unc = *b"\\\\filesrv\\docs\\sub\0";
            let mut path_deviceless = *b"\\\\filesrv\\deviceless\\sub\0";
            let mut path_unc_unconn = *b"\\\\nosuchsrv\\unmapped\\file.txt\0";
            let mut path_mult = *b"\"V:\\a b.txt\" \\\\filesrv\\deviceless\\c.txt\0";
            let mut path_mult_bad = *b"V:\\a.txt Q:\\local.txt\0";
            let mut path_q = *b"Q:\\local.txt\0";
            let mut path_rel = *b"relative\\file.txt\0";

            // Validation errors leave caller buffer untouched.
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, 1),
                WN_NOT_SUPPORTED
            );
            assert_eq!(
                WNetGetPropertyTextA(0, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(7, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(11, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_MULT, path_mult.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(17, WNPS_MULT, path_mult.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(1, 9, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, std::ptr::null_mut(), btn, 16, WNTYPE_FILE),
                WN_BAD_POINTER
            );
            assert_eq!(
                WNetGetPropertyTextA(
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    std::ptr::null_mut(),
                    16,
                    WNTYPE_FILE
                ),
                WN_BAD_POINTER
            );
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_rel.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_q.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                WNetGetPropertyTextA(
                    1,
                    WNPS_FILE,
                    path_unc_unconn.as_mut_ptr(),
                    btn,
                    16,
                    WNTYPE_FILE
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                WNetGetPropertyTextA(
                    11,
                    WNPS_MULT,
                    path_mult_bad.as_mut_ptr(),
                    btn,
                    16,
                    WNTYPE_FILE
                ),
                WN_NOT_CONNECTED
            );
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_v.as_mut_ptr(), btn, 0, WNTYPE_FILE),
                WN_MORE_DATA
            );
            assert_eq!(
                WNetGetPropertyTextA(
                    1,
                    WNPS_FILE,
                    path_v.as_mut_ptr(),
                    btn,
                    PROPERTY_BUTTON_TEXT.len() as DWORD,
                    WNTYPE_FILE
                ),
                WN_MORE_DATA
            );
            assert_eq!(
                WNetGetPropertyTextA(2, WNPS_FILE, path_v.as_mut_ptr(), btn, 0, WNTYPE_FILE),
                WN_MORE_DATA
            );
            assert_eq!(raw, [0x5au8; 24]);

            // Positive routes: button 1 (single) and button 11 (multi) expose "Network...".
            let expected = b"Network...\0";
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(raw[0], 0x5a);
            assert_eq!(&raw[1..1 + expected.len()], expected);
            assert_eq!(raw[1 + expected.len()], 0x5a);

            raw.fill(0x5a);
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_DIR, path_unc.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(&raw[1..1 + expected.len()], expected);

            raw.fill(0x5a);
            assert_eq!(
                WNetGetPropertyTextA(
                    1,
                    WNPS_DIR,
                    path_deviceless.as_mut_ptr(),
                    btn,
                    16,
                    WNTYPE_FILE
                ),
                WN_SUCCESS
            );
            assert_eq!(&raw[1..1 + expected.len()], expected);

            raw.fill(0x5a);
            assert_eq!(
                WNetGetPropertyTextA(11, WNPS_MULT, path_mult.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(&raw[1..1 + expected.len()], expected);

            // Higher valid File Manager button indices return empty string (0 additional buttons).
            raw.fill(0x5a);
            assert_eq!(
                WNetGetPropertyTextA(2, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(raw[0], 0x5a);
            assert_eq!(raw[1], 0);
            assert_eq!(raw[2], 0x5a);

            raw.fill(0x5a);
            assert_eq!(
                WNetGetPropertyTextA(12, WNPS_MULT, path_mult.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(raw[1], 0);
            assert_eq!(raw[2], 0x5a);

            // WNetFMXGetPermCaps: active drive and live UNC share return 0 with WN_SUCCESS.
            let mut v_w = wide("V:\\");
            let mut unc_w = wide(r"\\filesrv\docs");
            let mut unc_unconn_w = wide(r"\\nosuchsrv\unmapped");
            let mut q_w = wide("Q:");
            let mut bad_w = wide("not-a-drive");

            set_last_error(999);
            assert_eq!(WNetFMXGetPermCaps(v_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_SUCCESS);

            set_last_error(999);
            assert_eq!(WNetFMXGetPermCaps(unc_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_SUCCESS);

            assert_eq!(WNetFMXGetPermCaps(unc_unconn_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_NOT_CONNECTED);

            assert_eq!(WNetFMXGetPermCaps(std::ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), WN_BAD_POINTER);

            assert_eq!(WNetFMXGetPermCaps(bad_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_BAD_LOCALNAME);

            assert_eq!(WNetFMXGetPermCaps(q_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_NOT_CONNECTED);

            // Disconnected remembered drive reports WN_CONNECTION_CLOSED in both APIs.
            let v_dev = wide("V:");
            assert_eq!(WNetCancelConnectionW(v_dev.as_ptr(), TRUE), WN_SUCCESS);

            raw.fill(0x5a);
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_CONNECTION_CLOSED
            );
            assert_eq!(raw[1], 0x5a);

            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_DIR, path_unc.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_CONNECTION_CLOSED
            );
            assert_eq!(raw[1], 0x5a);

            assert_eq!(WNetFMXGetPermCaps(v_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_CONNECTION_CLOSED);
        }
    }
}
