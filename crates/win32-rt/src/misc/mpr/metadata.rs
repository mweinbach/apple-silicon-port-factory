//! Local WNet drive-restoration and File Manager metadata queries for `mpr.dll`
//! (`WNetRestoreConnection`, `WNetGetPropertyTextA`, `WNetFMXGetPermCaps`).
//!
//! Contracts cross-referenced against:
//! - mingw-w64 `lib32/mpr.def` (`WNetRestoreConnection@8`,
//!   `WNetGetPropertyTextA@24`, `WNetFMXGetPermCaps@4`)
//! - mingw-w64 `npapi.h` (`WNTYPE_FILE`, `WNPS_FILE`, `WNPS_DIR`, `WNPS_MULT`,
//!   `NPGetPropertyText`, `NPFMXGetPermCaps`)
//! - Microsoft Learn (`WNetRestoreConnectionW`, `NPGetPropertyText`,
//!   `NPFMXGetPermCaps`) and Microsoft `winfile` `src/mpr.h`
//!
//! All state is strictly guest-local in `mpr_state()`: no credentials,
//! interactive dialogs, host filesystem queries, or network traffic.

use super::*;
use crate::kernel32::memory::read_terminated_text;
use crate::misc::mswsock::storage::writable;

const WNTYPE_FILE: DWORD = 2;
const WNPS_FILE: DWORD = 0;
const WNPS_DIR: DWORD = 1;
const WNPS_MULT: DWORD = 2;

fn restore_one_or_all(device: Option<&str>) -> DWORD {
    let mut state = mpr_state().lock().unwrap();
    match device {
        None => {
            let saved: Vec<(String, NetConnection)> = state
                .remembered
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (key, conn) in saved {
                state.active.entry(key).or_insert(conn);
            }
            WN_SUCCESS
        }
        Some(name) => {
            if name.is_empty() {
                return WN_BAD_LOCALNAME;
            }
            let key = canonical_key(name);
            if let Some(conn) = state.remembered.get(&key).cloned() {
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

fn split_mult_paths(input: &str) -> Result<Vec<String>, DWORD> {
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in input.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_ascii_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    paths.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if in_quotes {
        return Err(WN_BAD_VALUE);
    }
    if !current.is_empty() {
        paths.push(current);
    }
    if paths.is_empty() {
        return Err(WN_BAD_VALUE);
    }
    Ok(paths)
}

fn validate_network_disk_resource(raw: &str, bad_syntax_err: DWORD) -> Result<(), DWORD> {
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
        return UncPath::parse(path)
            .and_then(|unc| unc.share)
            .map(|_| ())
            .ok_or(bad_syntax_err);
    } else {
        path
    };
    let Some(drive) = drive_path.get(..2).filter(|s| is_valid_drive_device(s)) else {
        return Err(bad_syntax_err);
    };
    if drive_path.len() > 2 && !drive_path[2..].starts_with('\\') {
        return Err(bad_syntax_err);
    }
    let key = canonical_key(drive);
    let state = mpr_state().lock().unwrap();
    match state.active.get(&key) {
        Some(conn) if conn.resource_type == RESOURCETYPE_DISK => Ok(()),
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
    if !matches!(n_prop_sel, WNPS_FILE | WNPS_DIR | WNPS_MULT) || i_button == 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    if lpsz_name.is_null() || lpsz_button_name.is_null() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let Ok(raw_name) = read_terminated_text(lpsz_name as usize, false, DEFAULT_MAX_STR_LEN) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    if n_prop_sel == WNPS_MULT {
        let paths = match split_mult_paths(&raw_name) {
            Ok(paths) => paths,
            Err(code) => return finish_wnet(code),
        };
        for item in &paths {
            if let Err(code) = validate_network_disk_resource(item, WN_BAD_VALUE) {
                return finish_wnet(code);
            }
        }
    } else if let Err(code) = validate_network_disk_resource(&raw_name, WN_BAD_VALUE) {
        return finish_wnet(code);
    }
    if n_button_name_length == 0 {
        return finish_wnet(WN_MORE_DATA);
    }
    if writable(lpsz_button_name, n_button_name_length as usize).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    // Per Microsoft Learn NPGetPropertyText: returning WN_SUCCESS with an empty
    // string signals that the provider owns the network resource and exposes no
    // custom File Manager property buttons at or above iButton.
    std::ptr::write_unaligned(lpsz_button_name, 0u8);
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
    if let Err(code) = validate_network_disk_resource(&drive, WN_BAD_LOCALNAME) {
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

        unsafe {
            map_remembered_drive("V:", r"\\filesrv\docs");

            // Unaligned output buffer with sentinel bytes around it.
            let mut raw = [0x5au8; 20];
            let btn = raw.as_mut_ptr().add(1);
            let mut path_v = *b"V:\\report.txt\0";
            let mut path_unc = *b"\\\\filesrv\\docs\\sub\0";
            let mut path_mult = *b"\"V:\\a b.txt\" \\\\filesrv\\docs\\c.txt\0";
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
                WNetGetPropertyTextA(1, 9, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetGetPropertyTextA(
                    1,
                    WNPS_FILE,
                    std::ptr::null_mut(),
                    btn,
                    16,
                    WNTYPE_FILE
                ),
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
            assert_eq!(raw, [0x5au8; 20]);

            // Positive routes: mapped drive, UNC share, and multi-selection write empty string.
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(raw[0], 0x5a);
            assert_eq!(raw[1], 0);
            assert_eq!(raw[2], 0x5a);

            raw[1] = 0x5a;
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_DIR, path_unc.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_SUCCESS
            );
            assert_eq!(raw[1], 0);

            raw[1] = 0x5a;
            assert_eq!(
                WNetGetPropertyTextA(
                    11,
                    WNPS_MULT,
                    path_mult.as_mut_ptr(),
                    btn,
                    16,
                    WNTYPE_FILE
                ),
                WN_SUCCESS
            );
            assert_eq!(raw[1], 0);

            // WNetFMXGetPermCaps: active drive and UNC share return 0 with WN_SUCCESS.
            let mut v_w = wide("V:\\");
            let mut unc_w = wide(r"\\filesrv\docs");
            let mut q_w = wide("Q:");
            let mut bad_w = wide("not-a-drive");

            set_last_error(999);
            assert_eq!(WNetFMXGetPermCaps(v_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_SUCCESS);

            set_last_error(999);
            assert_eq!(WNetFMXGetPermCaps(unc_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_SUCCESS);

            assert_eq!(WNetFMXGetPermCaps(std::ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), WN_BAD_POINTER);

            assert_eq!(WNetFMXGetPermCaps(bad_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_BAD_LOCALNAME);

            assert_eq!(WNetFMXGetPermCaps(q_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_NOT_CONNECTED);

            // Disconnected remembered drive reports WN_CONNECTION_CLOSED in both APIs.
            let v_dev = wide("V:");
            assert_eq!(WNetCancelConnectionW(v_dev.as_ptr(), TRUE), WN_SUCCESS);

            raw[1] = 0x5a;
            assert_eq!(
                WNetGetPropertyTextA(1, WNPS_FILE, path_v.as_mut_ptr(), btn, 16, WNTYPE_FILE),
                WN_CONNECTION_CLOSED
            );
            assert_eq!(raw[1], 0x5a);

            assert_eq!(WNetFMXGetPermCaps(v_w.as_mut_ptr()), 0);
            assert_eq!(crate::teb::last_error(), WN_CONNECTION_CLOSED);
        }
    }
}
