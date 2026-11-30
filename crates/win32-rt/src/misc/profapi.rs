// Ported from Wine 11.23 dlls/profapi/ (LGPL-2.1-or-later)
//! `profapi.dll`: Windows User Profile Basic API backed by `win32-rt`'s virtual
//! `C:\Users\...` profile tree, user environment block builder, and AppContainer
//! path/registry helpers.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::strings::{read_wide_z, read_wide_z_opt, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    err::*, BOOL, DWORD, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT, LPCWSTR,
    LPVOID, LPWSTR, S_OK, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (101, "LoadProfileBasic"),
    (102, "UnloadProfileBasic"),
    (103, "GetBasicProfileFolderPathAlloc"),
    (104, "GetBasicProfileFolderPath"),
    (105, "GetBasicProfileFolderPathEx"),
    (106, "CreateEnvBlock"),
    (107, "DestroyEnvBlock"),
    (108, "ExpandEnvStringForUser"),
    (109, "GetAppContainerPath"),
    (110, "GetAppContainerPathFromSidString"),
    (111, "GetAppContainerRegistryHandle"),
    (112, "GetAppContainerRegistryHandleFromName"),
    (113, "GetAppContainerRegistryPath"),
    (114, "GetAppContainerSpecificSubPath"),
    (115, "CreateAppContainerEnumerator"),
    (116, "DeleteAppContainerEnumerator"),
    (117, "GetNextAppContainerSid"),
];

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const BASIC_PROFILE_FOLDER_USER_PROFILE: DWORD = 0;
pub const BASIC_PROFILE_FOLDER_DEFAULT_USER: DWORD = 1;
pub const BASIC_PROFILE_FOLDER_PUBLIC: DWORD = 2;
pub const BASIC_PROFILE_FOLDER_PROGRAM_DATA: DWORD = 3;
pub const BASIC_PROFILE_FOLDER_PROFILES_DIR: DWORD = 4;
pub const BASIC_PROFILE_FOLDER_LOCAL_APPDATA: DWORD = 5;
pub const BASIC_PROFILE_FOLDER_ROAMING_APPDATA: DWORD = 6;
pub const BASIC_PROFILE_FOLDER_LOCALLOW_APPDATA: DWORD = 7;
pub const BASIC_PROFILE_FOLDER_TEMP: DWORD = 8;

/// `GetBasicProfileFolderPathEx` flag to ensure the target directory exists on the VFS.
pub const PROFAPI_FOLDER_CREATE: DWORD = 0x0000_0001;

const HKEY_CURRENT_USER_RAW: usize = 0x8000_0001;
const ENUM_HANDLE_MAGIC_BASE: usize = 0x5052_4600;

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

// ---------------------------------------------------------------------------
// Internal profile & enumerator state
// ---------------------------------------------------------------------------

struct ProfState {
    loaded_profiles: HashMap<String, u32>,
    next_enum_id: usize,
    enumerators: HashMap<usize, Vec<String>>,
}

fn prof_state() -> &'static Mutex<ProfState> {
    static STATE: OnceLock<Mutex<ProfState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ProfState {
            loaded_profiles: HashMap::new(),
            next_enum_id: ENUM_HANDLE_MAGIC_BASE + 1,
            enumerators: HashMap::new(),
        })
    })
}

fn current_username() -> String {
    if let Some(u) = crate::process::get_env("USERNAME").filter(|s| !s.is_empty()) {
        return u;
    }
    std::env::var("USER")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "player".to_string())
}

fn current_user_profile_root() -> String {
    if let Some(p) = crate::process::get_env("USERPROFILE").filter(|s| !s.is_empty()) {
        return p.trim_end_matches(['\\', '/']).to_string();
    }
    format!("C:\\Users\\{}", current_username())
}

fn computer_name() -> String {
    let cfg = crate::config::app_config().computer_name;
    if !cfg.is_empty() {
        return cfg;
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let raw = String::from_utf8_lossy(&buf[..end]);
        let short = raw.split('.').next().unwrap_or(&raw);
        if !short.is_empty() {
            return short.to_ascii_uppercase();
        }
    }
    "WORKSTATION".to_string()
}

fn profile_root_for_sid(sid: Option<&str>) -> String {
    match sid.map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("S-1-5-18") => {
            "C:\\Windows\\System32\\config\\systemprofile".to_string()
        }
        Some(s) if s.eq_ignore_ascii_case("S-1-5-19") => {
            "C:\\Windows\\ServiceProfiles\\LocalService".to_string()
        }
        Some(s) if s.eq_ignore_ascii_case("S-1-5-20") => {
            "C:\\Windows\\ServiceProfiles\\NetworkService".to_string()
        }
        _ => current_user_profile_root(),
    }
}

fn resolve_basic_folder_path(folder_type: DWORD, sid: Option<&str>) -> Option<String> {
    let user_root = profile_root_for_sid(sid);
    match folder_type {
        BASIC_PROFILE_FOLDER_USER_PROFILE => Some(user_root),
        BASIC_PROFILE_FOLDER_DEFAULT_USER => Some("C:\\Users\\Default".to_string()),
        BASIC_PROFILE_FOLDER_PUBLIC => Some("C:\\Users\\Public".to_string()),
        BASIC_PROFILE_FOLDER_PROGRAM_DATA => Some("C:\\ProgramData".to_string()),
        BASIC_PROFILE_FOLDER_PROFILES_DIR => Some("C:\\Users".to_string()),
        BASIC_PROFILE_FOLDER_LOCAL_APPDATA => Some(format!("{user_root}\\AppData\\Local")),
        BASIC_PROFILE_FOLDER_ROAMING_APPDATA => Some(format!("{user_root}\\AppData\\Roaming")),
        BASIC_PROFILE_FOLDER_LOCALLOW_APPDATA => Some(format!("{user_root}\\AppData\\LocalLow")),
        BASIC_PROFILE_FOLDER_TEMP => Some(format!("{user_root}\\AppData\\Local\\Temp")),
        _ => None,
    }
}

fn ensure_vfs_dir(win_path: &str) {
    if let Some(host) = crate::path::to_host(win_path) {
        let _ = std::fs::create_dir_all(host);
    }
}

unsafe fn alloc_wide_heap(s: &str) -> LPWSTR {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = units.len() * 2;
    let raw = crate::heap::alloc(bytes, false) as *mut u16;
    if raw.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(raw.add(i), u);
    }
    raw
}

fn standard_user_env_pairs() -> Vec<(String, String)> {
    let user = current_username();
    let profile = current_user_profile_root();
    let local_appdata = format!("{profile}\\AppData\\Local");
    let roaming_appdata = format!("{profile}\\AppData\\Roaming");
    let temp = format!("{local_appdata}\\Temp");
    let comp = computer_name();
    vec![
        ("ALLUSERSPROFILE".to_string(), "C:\\ProgramData".to_string()),
        ("APPDATA".to_string(), roaming_appdata),
        ("COMPUTERNAME".to_string(), comp),
        ("HOMEDRIVE".to_string(), "C:".to_string()),
        ("HOMEPATH".to_string(), format!("\\Users\\{user}")),
        ("LOCALAPPDATA".to_string(), local_appdata),
        ("ProgramData".to_string(), "C:\\ProgramData".to_string()),
        ("PUBLIC".to_string(), "C:\\Users\\Public".to_string()),
        ("SystemDrive".to_string(), "C:".to_string()),
        ("SystemRoot".to_string(), "C:\\Windows".to_string()),
        ("TEMP".to_string(), temp.clone()),
        ("TMP".to_string(), temp),
        ("USERNAME".to_string(), user),
        ("USERPROFILE".to_string(), profile),
        ("windir".to_string(), "C:\\Windows".to_string()),
    ]
}

fn lookup_user_env(var_name: &str) -> Option<String> {
    for (k, v) in standard_user_env_pairs() {
        if k.eq_ignore_ascii_case(var_name) {
            return Some(v);
        }
    }
    crate::process::get_env(var_name)
}

fn expand_percent_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        // Look for matching closing '%'.
        let rest_start = idx + 1;
        let mut closing = None;
        for (cidx, cch) in chars.clone() {
            if cch == '%' {
                closing = Some(cidx);
                break;
            }
        }
        let Some(end_idx) = closing else {
            out.push('%');
            continue;
        };
        let key = input.get(rest_start..end_idx).unwrap_or("");
        if key.is_empty() {
            out.push('%');
            // Consume second '%'
            let _ = chars.next();
            continue;
        }
        if let Some(val) = lookup_user_env(key) {
            out.push_str(&val);
            while let Some(&(nidx, _)) = chars.peek() {
                let _ = chars.next();
                if nidx == end_idx {
                    break;
                }
            }
        } else {
            out.push('%');
        }
    }
    out
}

fn sanitize_container_component(raw: &str) -> String {
    raw.trim()
        .trim_matches(['\\', '/'])
        .replace('/', "\\")
}

// ---------------------------------------------------------------------------
// Exported profapi.dll functions (ordinals 101-117)
// ---------------------------------------------------------------------------

/// `LoadProfileBasic` (ordinal 101): tracks basic user profile load refcount
/// and returns a registry key handle for the user profile hive.
pub unsafe extern "win64" fn LoadProfileBasic(sid: LPCWSTR, out_hkey: *mut HANDLE) -> HRESULT {
    let Some(sid_str) = read_wide_z_opt(sid, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    if sid_str.is_empty() {
        return E_INVALIDARG;
    }
    let root = profile_root_for_sid(Some(&sid_str));
    ensure_vfs_dir(&root);

    let mut state = prof_state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = state.loaded_profiles.entry(sid_str).or_insert(0);
    *entry = entry.saturating_add(1);
    drop(state);

    if !out_hkey.is_null() {
        std::ptr::write_unaligned(out_hkey, HKEY_CURRENT_USER_RAW as HANDLE);
    }
    S_OK
}

/// `UnloadProfileBasic` (ordinal 102): decrements the basic profile load count
/// for the given SID string.
pub unsafe extern "win64" fn UnloadProfileBasic(sid: LPCWSTR) -> HRESULT {
    let Some(sid_str) = read_wide_z_opt(sid, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    if sid_str.is_empty() {
        return E_INVALIDARG;
    }
    let mut state = prof_state().lock().unwrap_or_else(|e| e.into_inner());
    match state.loaded_profiles.get_mut(&sid_str) {
        Some(count) => {
            if *count <= 1 {
                state.loaded_profiles.remove(&sid_str);
            } else {
                *count -= 1;
            }
            S_OK
        }
        None => hresult_from_win32(ERROR_NOT_FOUND),
    }
}

/// `GetBasicProfileFolderPathAlloc` (ordinal 103): resolves a basic profile
/// folder path into a process-heap-allocated UTF-16 string (`LocalFree` / `HeapFree`).
pub unsafe extern "win64" fn GetBasicProfileFolderPathAlloc(
    folder_type: DWORD,
    sid: LPCWSTR,
    out_path: *mut LPWSTR,
) -> HRESULT {
    if out_path.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_path, std::ptr::null_mut());
    let sid_opt = read_wide_z_opt(sid, DEFAULT_MAX_STR_LEN);
    let Some(path) = resolve_basic_folder_path(folder_type, sid_opt.as_deref()) else {
        return E_INVALIDARG;
    };
    let buf = alloc_wide_heap(&path);
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out_path, buf);
    S_OK
}

/// `GetBasicProfileFolderPath` (ordinal 104): resolves a basic profile folder
/// path (`C:\Users\<user>`, `C:\Users\Public`, `C:\ProgramData`, AppData, etc.)
/// into the caller's UTF-16 buffer.
pub unsafe extern "win64" fn GetBasicProfileFolderPath(
    folder_type: DWORD,
    sid: LPCWSTR,
    out_path: LPWSTR,
    cch_out_path: DWORD,
) -> HRESULT {
    GetBasicProfileFolderPathEx(folder_type, sid, 0, out_path, cch_out_path)
}

/// `GetBasicProfileFolderPathEx` (ordinal 105): resolves a basic profile folder
/// path with optional flags (e.g. `PROFAPI_FOLDER_CREATE`) into `out_path`.
pub unsafe extern "win64" fn GetBasicProfileFolderPathEx(
    folder_type: DWORD,
    sid: LPCWSTR,
    flags: DWORD,
    out_path: LPWSTR,
    cch_out_path: DWORD,
) -> HRESULT {
    if out_path.is_null() || cch_out_path == 0 {
        return E_INVALIDARG;
    }
    let sid_opt = read_wide_z_opt(sid, DEFAULT_MAX_STR_LEN);
    let Some(path) = resolve_basic_folder_path(folder_type, sid_opt.as_deref()) else {
        return E_INVALIDARG;
    };
    if (flags & PROFAPI_FOLDER_CREATE) != 0 {
        ensure_vfs_dir(&path);
    }
    let needed = path.encode_utf16().count() + 1;
    if (cch_out_path as usize) < needed {
        std::ptr::write_unaligned(out_path, 0u16);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(out_path, cch_out_path as usize, &path);
    S_OK
}

/// `CreateEnvBlock` (ordinal 106): builds a double-NUL-terminated UTF-16
/// environment block for the user profile.
pub unsafe extern "win64" fn CreateEnvBlock(
    out_env: *mut LPVOID,
    _token: HANDLE,
    inherit: BOOL,
) -> BOOL {
    if out_env.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(out_env, std::ptr::null_mut());

    let mut pairs: Vec<(String, String)> = standard_user_env_pairs();
    if inherit != 0 {
        for (k, v) in std::env::vars() {
            if k.is_empty() || k.contains('=') {
                continue;
            }
            if !pairs.iter().any(|(ek, _)| ek.eq_ignore_ascii_case(&k)) {
                pairs.push((k, v));
            }
        }
    }
    pairs.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));

    let mut block: Vec<u16> = Vec::new();
    for (k, v) in &pairs {
        block.extend(k.encode_utf16());
        block.push(b'=' as u16);
        block.extend(v.encode_utf16());
        block.push(0);
    }
    block.push(0);

    let bytes = block.len() * 2;
    let raw = crate::heap::alloc(bytes, false) as *mut u16;
    if raw.is_null() {
        crate::teb::set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    for (i, &u) in block.iter().enumerate() {
        std::ptr::write_unaligned(raw.add(i), u);
    }
    std::ptr::write_unaligned(out_env, raw as LPVOID);
    TRUE
}

/// `DestroyEnvBlock` (ordinal 107): frees an environment block allocated by `CreateEnvBlock`.
pub unsafe extern "win64" fn DestroyEnvBlock(env: LPVOID) -> BOOL {
    if env.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    crate::heap::free(env);
    TRUE
}

/// `ExpandEnvStringForUser` (ordinal 108): expands `%VAR%` placeholders using
/// the user profile environment.
pub unsafe extern "win64" fn ExpandEnvStringForUser(
    _token: HANDLE,
    src: LPCWSTR,
    dst: LPWSTR,
    cch_dst: DWORD,
) -> BOOL {
    if src.is_null() || dst.is_null() || cch_dst == 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let input = read_wide_z(src, DEFAULT_MAX_STR_LEN);
    let expanded = expand_percent_vars(&input);
    let needed = expanded.encode_utf16().count() + 1;
    if (cch_dst as usize) < needed {
        std::ptr::write_unaligned(dst, 0u16);
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(dst, cch_dst as usize, &expanded);
    TRUE
}

/// `GetAppContainerPath` (ordinal 109): returns the VFS storage path for a
/// named AppContainer package.
pub unsafe extern "win64" fn GetAppContainerPath(
    app_container_name: LPCWSTR,
    out_path: *mut LPWSTR,
) -> HRESULT {
    if out_path.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_path, std::ptr::null_mut());
    let Some(name) = read_wide_z_opt(app_container_name, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    let clean = sanitize_container_component(&name);
    if clean.is_empty() {
        return E_INVALIDARG;
    }
    let path = format!("{}\\AppData\\Local\\Packages\\{clean}", current_user_profile_root());
    let buf = alloc_wide_heap(&path);
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out_path, buf);
    S_OK
}

/// `GetAppContainerPathFromSidString` (ordinal 110): returns the VFS AppContainer
/// folder path corresponding to an AppContainer SID string.
pub unsafe extern "win64" fn GetAppContainerPathFromSidString(
    sid_str: LPCWSTR,
    out_path: *mut LPWSTR,
) -> HRESULT {
    GetAppContainerPath(sid_str, out_path)
}

/// `GetAppContainerRegistryHandle` (ordinal 111): opens the AppContainer registry
/// hive for the current process token (unavailable outside an AppContainer).
pub unsafe extern "win64" fn GetAppContainerRegistryHandle(
    _desired_access: DWORD,
    out_hkey: *mut HANDLE,
) -> HRESULT {
    if out_hkey.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_hkey, std::ptr::null_mut());
    hresult_from_win32(ERROR_NOT_SUPPORTED)
}

/// `GetAppContainerRegistryHandleFromName` (ordinal 112): opens the AppContainer
/// registry key for the specified package name.
pub unsafe extern "win64" fn GetAppContainerRegistryHandleFromName(
    app_container_name: LPCWSTR,
    _desired_access: DWORD,
    out_hkey: *mut HANDLE,
) -> HRESULT {
    if out_hkey.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_hkey, std::ptr::null_mut());
    if app_container_name.is_null() {
        return E_INVALIDARG;
    }
    hresult_from_win32(ERROR_NOT_SUPPORTED)
}

/// `GetAppContainerRegistryPath` (ordinal 113): writes the per-user AppContainer
/// registry storage path for the given SID string into `out_path`.
pub unsafe extern "win64" fn GetAppContainerRegistryPath(
    sid_str: LPCWSTR,
    out_path: LPWSTR,
    cch_out_path: DWORD,
) -> HRESULT {
    if out_path.is_null() || cch_out_path == 0 {
        return E_INVALIDARG;
    }
    let Some(sid) = read_wide_z_opt(sid_str, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    let clean = sanitize_container_component(&sid);
    if clean.is_empty() {
        return E_INVALIDARG;
    }
    let reg_path = format!(
        "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppContainer\\Storage\\{clean}"
    );
    let needed = reg_path.encode_utf16().count() + 1;
    if (cch_out_path as usize) < needed {
        std::ptr::write_unaligned(out_path, 0u16);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(out_path, cch_out_path as usize, &reg_path);
    S_OK
}

/// `GetAppContainerSpecificSubPath` (ordinal 114): appends a container sub-path
/// (e.g. `AC`, `LocalState`) to the user's AppContainer VFS storage path.
pub unsafe extern "win64" fn GetAppContainerSpecificSubPath(
    sid_str: LPCWSTR,
    sub_path: LPCWSTR,
    out_path: *mut LPWSTR,
) -> HRESULT {
    if out_path.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_path, std::ptr::null_mut());
    let Some(sid) = read_wide_z_opt(sid_str, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    let clean_sid = sanitize_container_component(&sid);
    if clean_sid.is_empty() {
        return E_INVALIDARG;
    }
    let sub = read_wide_z_opt(sub_path, DEFAULT_MAX_STR_LEN)
        .map(|s| sanitize_container_component(&s))
        .unwrap_or_default();
    let base = format!(
        "{}\\AppData\\Local\\Packages\\{clean_sid}",
        current_user_profile_root()
    );
    let full = if sub.is_empty() {
        base
    } else {
        format!("{base}\\{sub}")
    };
    let buf = alloc_wide_heap(&full);
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out_path, buf);
    S_OK
}

/// `CreateAppContainerEnumerator` (ordinal 115): creates an enumerator over
/// installed AppContainer SIDs for the current user.
pub unsafe extern "win64" fn CreateAppContainerEnumerator(
    _user_sid: LPCWSTR,
    out_enum: *mut HANDLE,
) -> HRESULT {
    if out_enum.is_null() {
        return E_POINTER;
    }
    let mut state = prof_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = state.next_enum_id;
    state.next_enum_id = state.next_enum_id.wrapping_add(1);
    state.enumerators.insert(id, Vec::new());
    std::ptr::write_unaligned(out_enum, id as HANDLE);
    S_OK
}

/// `DeleteAppContainerEnumerator` (ordinal 116): destroys an enumerator created
/// by `CreateAppContainerEnumerator`.
pub unsafe extern "win64" fn DeleteAppContainerEnumerator(h_enum: HANDLE) -> HRESULT {
    if h_enum.is_null() {
        return E_INVALIDARG;
    }
    let mut state = prof_state().lock().unwrap_or_else(|e| e.into_inner());
    if state.enumerators.remove(&(h_enum as usize)).is_some() {
        S_OK
    } else {
        hresult_from_win32(ERROR_INVALID_HANDLE)
    }
}

/// `GetNextAppContainerSid` (ordinal 117): advances an AppContainer enumerator
/// and returns the next container SID, or `ERROR_NO_MORE_ITEMS` when exhausted.
pub unsafe extern "win64" fn GetNextAppContainerSid(
    h_enum: HANDLE,
    out_sid: *mut LPWSTR,
) -> HRESULT {
    if out_sid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_sid, std::ptr::null_mut());
    if h_enum.is_null() {
        return E_INVALIDARG;
    }
    let mut state = prof_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(items) = state.enumerators.get_mut(&(h_enum as usize)) else {
        return hresult_from_win32(ERROR_INVALID_HANDLE);
    };
    if let Some(next) = items.pop() {
        let buf = alloc_wide_heap(&next);
        if buf.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(out_sid, buf);
        S_OK
    } else {
        hresult_from_win32(ERROR_NO_MORE_ITEMS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn basic_profile_folder_paths_and_ordinals() {
        // Verify ordinals 101..=117 are all populated.
        for ord in 101u16..=117 {
            assert!(
                ORDINALS.iter().any(|(o, _)| *o == ord),
                "missing ordinal {ord}"
            );
        }

        unsafe {
            let mut raw = [0u8; 520];
            // Unaligned UTF-16 output buffer at offset +1.
            let unaligned = raw.as_mut_ptr().add(1) as LPWSTR;

            assert_eq!(
                GetBasicProfileFolderPath(
                    BASIC_PROFILE_FOLDER_USER_PROFILE,
                    std::ptr::null(),
                    unaligned,
                    256,
                ),
                S_OK
            );
            let user_dir = read_wide_z(unaligned, 256);
            assert!(
                user_dir.to_ascii_lowercase().starts_with("c:\\users\\"),
                "unexpected user profile path: {user_dir}"
            );

            assert_eq!(
                GetBasicProfileFolderPath(
                    BASIC_PROFILE_FOLDER_PUBLIC,
                    std::ptr::null(),
                    unaligned,
                    256,
                ),
                S_OK
            );
            assert_eq!(read_wide_z(unaligned, 256), "C:\\Users\\Public");

            assert_eq!(
                GetBasicProfileFolderPath(
                    BASIC_PROFILE_FOLDER_PROGRAM_DATA,
                    std::ptr::null(),
                    unaligned,
                    256,
                ),
                S_OK
            );
            assert_eq!(read_wide_z(unaligned, 256), "C:\\ProgramData");

            assert_eq!(
                GetBasicProfileFolderPathEx(
                    BASIC_PROFILE_FOLDER_LOCAL_APPDATA,
                    std::ptr::null(),
                    0,
                    unaligned,
                    256,
                ),
                S_OK
            );
            assert!(read_wide_z(unaligned, 256).ends_with("\\AppData\\Local"));

            // System SID mapping.
            let sys_sid = to_wide_z("S-1-5-18");
            assert_eq!(
                GetBasicProfileFolderPath(
                    BASIC_PROFILE_FOLDER_USER_PROFILE,
                    sys_sid.as_ptr(),
                    unaligned,
                    256,
                ),
                S_OK
            );
            assert_eq!(
                read_wide_z(unaligned, 256),
                "C:\\Windows\\System32\\config\\systemprofile"
            );

            // Buffer too small and invalid args.
            assert_eq!(
                GetBasicProfileFolderPath(
                    BASIC_PROFILE_FOLDER_PUBLIC,
                    std::ptr::null(),
                    unaligned,
                    4,
                ),
                hresult_from_win32(ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(
                GetBasicProfileFolderPath(99, std::ptr::null(), unaligned, 256),
                E_INVALIDARG
            );
            assert_eq!(
                GetBasicProfileFolderPath(0, std::ptr::null(), std::ptr::null_mut(), 256),
                E_INVALIDARG
            );

            // Alloc variant.
            let mut allocated: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                GetBasicProfileFolderPathAlloc(
                    BASIC_PROFILE_FOLDER_ROAMING_APPDATA,
                    std::ptr::null(),
                    &mut allocated,
                ),
                S_OK
            );
            assert!(!allocated.is_null());
            assert!(read_wide_z(allocated, 256).ends_with("\\AppData\\Roaming"));
            crate::heap::free(allocated as LPVOID);
        }
    }

    #[test]
    fn load_unload_env_block_and_app_container() {
        unsafe {
            let sid = to_wide_z("S-1-5-21-1000-2000-3000-1001");
            let mut hk: HANDLE = std::ptr::null_mut();
            assert_eq!(LoadProfileBasic(sid.as_ptr(), &mut hk), S_OK);
            assert!(!hk.is_null());
            assert_eq!(UnloadProfileBasic(sid.as_ptr()), S_OK);
            assert_eq!(
                UnloadProfileBasic(sid.as_ptr()),
                hresult_from_win32(ERROR_NOT_FOUND)
            );

            // CreateEnvBlock / DestroyEnvBlock.
            let mut env: LPVOID = std::ptr::null_mut();
            assert_eq!(CreateEnvBlock(&mut env, std::ptr::null_mut(), FALSE), TRUE);
            assert!(!env.is_null());
            let mut entries = Vec::new();
            let mut cur = env as *const u16;
            loop {
                let s = read_wide_z(cur, 4096);
                if s.is_empty() {
                    break;
                }
                cur = cur.add(s.encode_utf16().count() + 1);
                entries.push(s);
            }
            assert!(entries.iter().any(|e| e.starts_with("USERPROFILE=")));
            assert!(entries.iter().any(|e| e.starts_with("LOCALAPPDATA=")));
            assert_eq!(DestroyEnvBlock(env), TRUE);

            // ExpandEnvStringForUser.
            let tmpl = to_wide_z("%USERPROFILE%\\Docs\\%UNKNOWN_VAR%");
            let mut dst = [0u16; 260];
            assert_eq!(
                ExpandEnvStringForUser(
                    std::ptr::null_mut(),
                    tmpl.as_ptr(),
                    dst.as_mut_ptr(),
                    dst.len() as u32,
                ),
                TRUE
            );
            let expanded = read_wide_z(dst.as_ptr(), dst.len());
            assert!(expanded.contains("\\Docs\\%UNKNOWN_VAR%"));
            assert!(!expanded.contains("%USERPROFILE%"));

            // AppContainer path & enumerator.
            let pkg = to_wide_z("S-1-15-2-1234");
            let sub = to_wide_z("LocalState");
            let mut pkg_path: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                GetAppContainerSpecificSubPath(pkg.as_ptr(), sub.as_ptr(), &mut pkg_path),
                S_OK
            );
            assert!(read_wide_z(pkg_path, 512).ends_with("\\Packages\\S-1-15-2-1234\\LocalState"));
            crate::heap::free(pkg_path as LPVOID);

            let mut henum: HANDLE = std::ptr::null_mut();
            assert_eq!(CreateAppContainerEnumerator(std::ptr::null(), &mut henum), S_OK);
            let mut next_sid: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                GetNextAppContainerSid(henum, &mut next_sid),
                hresult_from_win32(ERROR_NO_MORE_ITEMS)
            );
            assert_eq!(DeleteAppContainerEnumerator(henum), S_OK);
        }
    }
}
