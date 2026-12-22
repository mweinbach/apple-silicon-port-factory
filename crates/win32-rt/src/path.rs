//! Windows path <-> host path mapping.
//!
//! A small mount table maps Windows path prefixes to host directories, e.g.
//! `C:\Games\AlanWake2` -> the real game directory, `C:\` -> a per-user
//! "drive_c" directory. Longest prefix wins. Lookups are case-insensitive:
//! if the exact host path does not exist we resolve each component by a
//! case-insensitive directory scan.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

#[derive(Clone)]
struct Mount {
    /// Normalized, uppercase, no trailing backslash (e.g. `C:\GAMES\ALANWAKE2`).
    key: String,
    /// Original-case prefix used when mapping host -> Windows.
    display: String,
    host: PathBuf,
    removable: bool,
}

static MOUNTS: RwLock<Vec<Mount>> = RwLock::new(Vec::new());
static CWD: RwLock<String> = RwLock::new(String::new());

const MAX_PATH_CACHE_ENTRIES: usize = 16_384;

fn path_cache() -> &'static RwLock<HashMap<String, (PathBuf, PathBuf)>> {
    static CACHE: OnceLock<RwLock<HashMap<String, (PathBuf, PathBuf)>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn keystore_root_cache() -> &'static RwLock<Option<(PathBuf, PathBuf)>> {
    static KS_ROOT: OnceLock<RwLock<Option<(PathBuf, PathBuf)>>> = OnceLock::new();
    KS_ROOT.get_or_init(|| RwLock::new(None))
}

fn cached_canonical_keystore_root() -> PathBuf {
    let raw = capi_keystore_dir();
    let lock = keystore_root_cache();
    if let Some((cached_raw, cached_canon)) = lock.read().unwrap().as_ref() {
        if *cached_raw == raw {
            return cached_canon.clone();
        }
    }
    let canon = resolve_canonical_host(&raw);
    *lock.write().unwrap() = Some((raw, canon.clone()));
    canon
}

fn cache_insert(key: String, host: PathBuf, ks_root: PathBuf) {
    let mut cache = path_cache().write().unwrap();
    if cache.len() >= MAX_PATH_CACHE_ENTRIES && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.insert(key, (host, ks_root));
}

pub(crate) fn invalidate_path_cache() {
    path_cache().write().unwrap_or_else(|e| e.into_inner()).clear();
    *keystore_root_cache().write().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn add_mount(win_prefix: &str, host: &Path) {
    install_mount(win_prefix, host, false);
}

fn install_mount(win_prefix: &str, host: &Path, removable: bool) {
    let display = normalize(win_prefix).trim_end_matches('\\').to_string();
    let key = display.to_ascii_uppercase();
    let mut m = MOUNTS.write().unwrap();
    m.retain(|x| x.key != key);
    m.push(Mount { key, display, host: host.to_path_buf(), removable });
    m.sort_by(|a, b| b.key.len().cmp(&a.key.len()));
    drop(m);
    path_cache().write().unwrap().clear();
}

/// Parse `WIN_PREFIX=HOST_PATH` or `removable:R:\=HOST_PATH`. The latter
/// models a guest volume, independent of the host drive's hardware type.
pub fn add_mount_spec(spec: &str) -> Result<(String, PathBuf), String> {
    let Some((win, host)) = spec.split_once('=') else {
        return Err(format!("invalid mount spec {spec:?}: expected WIN_PATH=HOST_PATH"));
    };
    let win = win.trim();
    let removable = win.strip_prefix("removable:");
    let win = removable.unwrap_or(win);
    let host = PathBuf::from(host.trim());
    if win.is_empty() || host.as_os_str().is_empty() {
        return Err(format!("invalid mount spec {spec:?}: empty prefix or path"));
    }
    if removable.is_some()
        && (!matches!(win.as_bytes(), [letter, b':', b'\\' | b'/'] if letter.is_ascii_alphabetic())
            || !host.is_dir())
    {
        return Err(format!("invalid removable mount {spec:?}: expected a drive root and an existing directory"));
    }
    install_mount(win, &host, removable.is_some());
    Ok((normalize(win), host))
}

/// Use the same longest-prefix rule as file opens. A fixed folder mounted
/// inside a removable drive must not inherit its parent's media type.
pub(crate) fn is_removable(full: &str) -> bool {
    let upper = full.to_ascii_uppercase();
    MOUNTS.read().unwrap().iter().find(|m| m.matches(&upper)).is_some_and(|m| m.removable)
}

/// The mount that owns this absolute guest spelling, before following links.
pub(crate) fn fixed_mount_root(full: &str) -> Option<PathBuf> {
    let upper = full.to_ascii_uppercase();
    let mounts = MOUNTS.read().unwrap();
    let mount = mounts.iter().find(|m| m.matches(&upper))?;
    (!mount.removable && !mount.key.is_empty()).then(|| mount.host.clone())
}

/// Return a snapshot of all currently registered `(windows_prefix, host_path)` mounts.
pub fn list_mounts() -> Vec<(String, PathBuf)> {
    MOUNTS
        .read()
        .unwrap()
        .iter()
        .map(|m| (m.display.clone(), m.host.clone()))
        .collect()
}

/// Default standardized Translator root directory (`~/Translator` on macOS,
/// `~/Library/Application Support/Translator` on iOS where `$HOME` is read-only
/// and `Documents/` should stay untouched), overridable via `TRANSLATOR_HOME`
/// or `AW2_DRIVE_C`.
pub fn default_translator_root() -> PathBuf {
    if let Some(p) = std::env::var_os("TRANSLATOR_HOME").or_else(|| std::env::var_os("AW2_DRIVE_C")) {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    if cfg!(target_os = "ios") {
        home.join("Library").join("Application Support").join("Translator")
    } else {
        home.join("Translator")
    }
}

fn copy_dir_recursive_if_missing(src: &Path, dst: &Path) {
    let Ok(rd) = std::fs::read_dir(src) else {
        return;
    };
    let _ = std::fs::create_dir_all(dst);
    for entry in rd.filter_map(|e| e.ok()) {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_dir_recursive_if_missing(&sp, &dp);
        } else if ft.is_file() && !dp.exists() {
            let _ = std::fs::copy(&sp, &dp);
        }
    }
}

/// On iOS, preserve any existing user saves/settings from older installs that used
/// `~/Documents/Translator` by copying missing files into `root` (`~/Library/Application Support/Translator`).
pub fn migrate_legacy_ios_translator_root(root: &Path) {
    if !cfg!(target_os = "ios") {
        return;
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let legacy_docs = home.join("Documents").join("Translator");
        if legacy_docs.is_dir() && legacy_docs != root {
            for rel in ["AppData", "Saved Games", "Documents", "ProgramData"] {
                let src = legacy_docs.join(rel);
                if src.is_dir() {
                    copy_dir_recursive_if_missing(&src, &root.join(rel));
                }
            }
        }
    }
}

/// Create the standardized `~/Translator/{Documents,Desktop,Downloads,AppData,Saved Games,Pictures,Music,Videos,Temp,ProgramData,Program Files,Windows,Public,Profile,drive_c}`
/// hierarchy on disk and mount all standard Windows paths to their corresponding `~/Translator/*` folders.
pub fn init_translator_mounts(override_root: Option<&Path>) -> std::io::Result<PathBuf> {
    let root = override_root
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_translator_root);
    let user = std::env::var("USER").unwrap_or_else(|_| "player".into());

    // Create standardized top-level Translator folders and subdirectories.
    for rel in [
        "Documents",
        "Desktop",
        "Downloads",
        "Saved Games",
        "ShaderCache",
        "Pictures/Screenshots",
        "Music",
        "Videos/Captures",
        "AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup",
        "AppData/Roaming/Microsoft/Windows/Recent",
        "AppData/Roaming/Microsoft/Windows/Templates",
        "AppData/Local/Temp",
        "AppData/Local/Microsoft/Windows/INetCache",
        "AppData/Local/Microsoft/Windows/INetCookies",
        "AppData/LocalLow",
        "Temp",
        "ProgramData",
        "Program Files/Common Files",
        "Program Files/dotnet/host/fxr/8.0.0",
        "Program Files/dotnet/shared/Microsoft.NETCore.App/8.0.0",
        "Program Files/dotnet/shared/Microsoft.WindowsDesktop.App/8.0.0",
        "Program Files (x86)/Common Files",
        "Public/Documents",
        "Public/Desktop",
        "Public/Downloads",
        "Public/Pictures",
        "Public/Music",
        "Public/Videos",
        "Windows/System32",
        "Windows/SysWOW64",
        "Windows/Fonts",
        "Windows/Temp",
        "Windows/Microsoft.NET/Framework64/v4.0.30319",
        "Windows/Microsoft.NET/Framework/v4.0.30319",
        "Profile/Favorites",
        "drive_c",
    ] {
        std::fs::create_dir_all(root.join(rel))?;
    }

    if override_root.is_none() {
        migrate_legacy_ios_translator_root(&root);
    }

    // Optional legacy migration from `~/Library/Application Support/AW2Port/drive_c`
    // into `~/Translator` (enabled only by targets that opt into `legacy_remedy_migration`).
    if crate::config::app_config().legacy_remedy_migration {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let legacy_user = home
                .join("Library/Application Support/AW2Port/drive_c/users")
                .join(&user);
            if legacy_user.is_dir() {
                for (legacy_rel, new_rel) in [
                    ("AppData/Local/Remedy", "AppData/Local/Remedy"),
                    ("AppData/Roaming", "AppData/Roaming"),
                    ("Documents", "Documents"),
                    ("Saved Games", "Saved Games"),
                ] {
                    let src = legacy_user.join(legacy_rel);
                    if src.is_dir() {
                        copy_dir_recursive_if_missing(&src, &root.join(new_rel));
                    }
                }
            }
        }
    }

    // Register mounts from most-specific to root (add_mount sorts by longest prefix).
    add_mount("Z:\\", Path::new("/"));
    add_mount("C:\\", &root.join("drive_c"));
    add_mount("C:\\Windows", &root.join("Windows"));
    add_mount("C:\\Windows\\Temp", &root.join("Temp"));
    add_mount("C:\\Windows\\Microsoft.NET", &root.join("Windows/Microsoft.NET"));
    add_mount("C:\\ProgramData", &root.join("ProgramData"));
    add_mount("C:\\ProgramData\\ShaderCache", &root.join("ShaderCache"));
    add_mount("C:\\Program Files", &root.join("Program Files"));
    add_mount("C:\\Program Files\\dotnet", &root.join("Program Files/dotnet"));
    add_mount("C:\\Program Files (x86)", &root.join("Program Files (x86)"));
    add_mount("C:\\users\\Public", &root.join("Public"));

    let u_base = format!("C:\\users\\{user}");
    add_mount(&u_base, &root.join("Profile"));
    add_mount(&format!("{u_base}\\Documents"), &root.join("Documents"));
    add_mount(&format!("{u_base}\\Desktop"), &root.join("Desktop"));
    add_mount(&format!("{u_base}\\Downloads"), &root.join("Downloads"));
    add_mount(&format!("{u_base}\\Saved Games"), &root.join("Saved Games"));
    add_mount(&format!("{u_base}\\Pictures"), &root.join("Pictures"));
    add_mount(&format!("{u_base}\\Music"), &root.join("Music"));
    add_mount(&format!("{u_base}\\Videos"), &root.join("Videos"));
    add_mount(&format!("{u_base}\\AppData"), &root.join("AppData"));
    add_mount(&format!("{u_base}\\AppData\\Roaming"), &root.join("AppData/Roaming"));
    add_mount(&format!("{u_base}\\AppData\\Local"), &root.join("AppData/Local"));
    add_mount(&format!("{u_base}\\AppData\\LocalLow"), &root.join("AppData/LocalLow"));
    add_mount(&format!("{u_base}\\AppData\\Local\\Temp"), &root.join("Temp"));

    Ok(root)
}

pub fn set_cwd(win: &str) {
    *CWD.write().unwrap() = normalize(&absolute(win));
}

pub fn cwd() -> String {
    let c = CWD.read().unwrap();
    if c.is_empty() {
        "C:\\".into()
    } else {
        c.clone()
    }
}

/// Return the canonical NT device name for a drive letter (e.g. `'C'` -> `\Device\HarddiskVolume1`).
pub fn dos_device_target(drive: char) -> String {
    let up = drive.to_ascii_uppercase();
    let vol = match up {
        'C' => 1u32,
        'Z' => 2u32,
        'A'..='Z' => 3 + (up as u32 - 'A' as u32),
        _ => 1u32,
    };
    format!("\\Device\\HarddiskVolume{vol}")
}

/// Map a canonical NT device volume number back to its DOS drive letter.
fn drive_for_volume(vol: u32) -> Option<char> {
    match vol {
        1 => Some('C'),
        2 => Some('Z'),
        3..=28 => Some((b'A' + (vol - 3) as u8) as char),
        _ => None,
    }
}

fn dos_namespace_body(name: &str) -> Option<&str> {
    const DOS: &str = r"\DosDevices\";
    if !name.starts_with('\\') {
        return None;
    }
    if name.get(..DOS.len()).is_some_and(|p| p.eq_ignore_ascii_case(DOS)) {
        return Some(&name[DOS.len()..]);
    }
    name.strip_prefix(r"\\?\")
        .or_else(|| name.strip_prefix(r"\\.\"))
        .or_else(|| name.strip_prefix(r"\??\"))
}

fn volume_guid_body(name: &str) -> Option<&str> {
    let body = dos_namespace_body(name)?;
    body.get(..7)?.eq_ignore_ascii_case("Volume{").then_some(body)
}

/// A volume GUID is a device namespace, even if malformed. We have no
/// GUID-to-mount table. Do not silently resolve its suffix under the CWD.
pub(crate) fn is_volume_guid_path(name: &str) -> bool {
    if !name.starts_with(['\\', '/']) {
        false
    } else if name.contains('/') {
        volume_guid_body(&name.replace('/', "\\")).is_some()
    } else {
        volume_guid_body(name).is_some()
    }
}

// UNC roots stay separate from the current drive. As in Wine 12.0-rc2
// dlls/ntdll/path.c (skip_unc_prefix and collapse_path), ".." can remove
// components below the share, but never the server or share itself.
// Copyright 2002-2004 Alexandre Julliard, 2003 Eric Pouech.
// SPDX-License-Identifier: LGPL-2.1-or-later
//
// Input has already had forward slashes replaced. Check namespaces before
// stripping a DOS device prefix, which would turn an NT UNC name into a
// relative path beginning with the literal directory "UNC".
fn unc_body(name: &str) -> Option<&str> {
    if !name.starts_with('\\') {
        return None;
    }
    if let Some(body) = name.strip_prefix(r"\\") {
        if !matches!(body.split('\\').next(), Some("." | "?")) {
            return Some(body);
        }
    }
    let (name, prefixes): (&str, &[&str]) = match dos_namespace_body(name) {
        Some(body) => (
            body,
            &[r"UNC", r"GLOBALROOT\Device\Mup", r"GLOBALROOT\Device\LanmanRedirector"],
        ),
        None => (name, &[r"\Device\Mup", r"\Device\LanmanRedirector"]),
    };
    for prefix in prefixes {
        if name.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
            let tail = &name[prefix.len()..];
            if tail.is_empty() {
                return Some(tail);
            }
            if let Some(body) = tail.strip_prefix('\\') {
                return Some(body);
            }
        }
    }
    None
}

/// Includes incomplete network names, so callers can report ERROR_BAD_NETPATH
/// without mistaking local named pipes or extended drive names for shares.
pub(crate) fn is_unc_path(name: &str) -> bool {
    if !name.starts_with(['\\', '/']) {
        false
    } else if name.contains('/') {
        unc_body(&name.replace('/', "\\")).is_some()
    } else {
        unc_body(name).is_some()
    }
}

/// Split a UNC name after its namespace prefix into server, share, and
/// the remaining path (including its first backslash, when present).
pub(crate) fn unc_parts(body: &str) -> Option<(&str, &str, &str)> {
    let (server, rest) = body.split_once('\\')?;
    let rest = rest.trim_start_matches('\\');
    let (share, tail) = rest.split_at(rest.find('\\').unwrap_or(rest.len()));
    if [server, share]
        .iter()
        .any(|&s| matches!(s, "" | "." | ".." | "?") || s.contains(':'))
    {
        return None;
    }
    Some((server, share, tail))
}

/// Convert a Windows path (e.g. `C:\Windows\System32\kernel32.dll`) to its NT device
/// path (`\Device\HarddiskVolume1\Windows\System32\kernel32.dll`).
pub fn win32_to_nt_device_path(win: &str) -> String {
    let norm = normalize(win);
    if let Some(volume) = volume_guid_body(&norm) {
        return format!(r"\??\{volume}");
    }
    if let Some(body) = unc_body(&norm) {
        return format!(r"\Device\Mup\{body}");
    }
    let b = norm.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        let dev = dos_device_target(b[0] as char);
        let rest = &norm[2..];
        if rest.is_empty() {
            dev
        } else if rest.starts_with('\\') {
            format!("{dev}{rest}")
        } else {
            format!("{dev}\\{rest}")
        }
    } else if norm.starts_with('\\') {
        format!("\\Device\\HarddiskVolume1{norm}")
    } else {
        format!("\\Device\\HarddiskVolume1\\{norm}")
    }
}

/// Convert an NT device path (e.g. `\Device\HarddiskVolume1\Windows\System32\kernel32.dll`
/// or `\\?\GLOBALROOT\Device\HarddiskVolume1\...`) back to a Win32 drive path (`C:\...`).
pub fn nt_device_path_to_win32(nt: &str) -> Option<String> {
    let s = nt.replace('/', "\\");
    if let Some(volume) = volume_guid_body(&s) {
        return Some(format!(r"\\?\{volume}"));
    }
    if let Some(body) = unc_body(&s) {
        // Keep malformed UNC paths in their original namespace. In particular
        // a server called "." must never be reinterpreted as a local device.
        return Some(match unc_parts(body) {
            Some((server, share, tail)) => format!(r"\\{server}\{share}{tail}"),
            None => s,
        });
    }
    let up = s.to_ascii_uppercase();
    let body = if up.starts_with("\\\\?\\GLOBALROOT\\") || up.starts_with("\\\\.\\GLOBALROOT\\") {
        &s[14..]
    } else if up.starts_with("\\??\\GLOBALROOT\\") {
        &s[14..]
    } else {
        s.as_str()
    };
    let body_up = body.to_ascii_uppercase();
    const DEV_PREFIX: &str = "\\DEVICE\\HARDDISKVOLUME";
    if !body_up.starts_with(DEV_PREFIX) {
        return None;
    }
    let after = &body[DEV_PREFIX.len()..];
    let digits_len = after.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    let vol: u32 = after[..digits_len].parse().ok()?;
    let drive = drive_for_volume(vol)?;
    let rest = &after[digits_len..];
    if rest.is_empty() {
        Some(format!("{drive}:\\"))
    } else if rest.starts_with('\\') {
        Some(format!("{drive}:{rest}"))
    } else {
        None
    }
}

fn strip_win_nt_prefix(s: &str) -> String {
    if let Some(w) = nt_device_path_to_win32(s) {
        return w;
    }
    if let Some(rest) = dos_namespace_body(s) {
        return nt_device_path_to_win32(rest).unwrap_or_else(|| rest.to_string());
    }
    s.to_string()
}

/// Normalize separators, strip `\\?\` / `\??\` / `\DosDevices\` and map NT device
/// paths, then resolve `.`/`..` (lexically).
pub fn normalize(p: &str) -> String {
    let s = strip_win_nt_prefix(&p.replace('/', "\\"));
    if volume_guid_body(&s).is_some() {
        return s;
    }
    let (prefix, rest) = if let Some(body) = unc_body(&s) {
        let Some((server, share, tail)) = unc_parts(body) else {
            return s;
        };
        (format!(r"\\{server}\{share}"), tail)
    } else if s.len() >= 2 && s.as_bytes()[1] == b':' {
        (s[..2].to_ascii_uppercase(), &s[2..])
    } else {
        (String::new(), s.as_str())
    };
    let absolute = rest.starts_with('\\');
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split('\\') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    let mut out = prefix;
    if absolute {
        out.push('\\');
    }
    out.push_str(&parts.join("\\"));
    if out.len() == 2 && out.as_bytes()[1] == b':' && absolute {
        out.push('\\');
    }
    out
}

/// Make a Windows path absolute (GetFullPathName semantics, lexical).
pub fn absolute(p: &str) -> String {
    // A variable in the server position must not turn a UNC path into a
    // local device path. UNC names refer to the literal server and share.
    let expanded = if p.contains('%') && !is_unc_path(p) && !is_volume_guid_path(p) {
        crate::kernel32::process::expand_env(p)
    } else {
        p.to_string()
    };
    let p = strip_win_nt_prefix(&expanded.replace('/', "\\"));
    let b = p.as_bytes();
    let full = if unc_body(&p).is_some()
        || volume_guid_body(&p).is_some()
        || (b.len() >= 3 && b[1] == b':' && b[2] == b'\\')
    {
        p
    } else if b.len() >= 2 && b[1] == b':' {
        // Drive-relative "C:foo": relative to cwd if same drive, else root.
        let c = cwd();
        if c[..2].eq_ignore_ascii_case(&p[..2]) {
            format!("{}\\{}", c, &p[2..])
        } else {
            format!("{}\\{}", &p[..2], &p[2..])
        }
    } else if p.starts_with('\\') {
        let c = cwd();
        if let Some((server, share, _)) = unc_body(&c).and_then(unc_parts) {
            format!(r"\\{server}\{share}{p}")
        } else {
            format!("{}{}", &c[..2], p)
        }
    } else {
        format!("{}\\{}", cwd(), p)
    };
    normalize(&full)
}

fn is_case_insensitive_mount(base: &Path) -> bool {
    #[cfg(target_vendor = "apple")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        static CACHE: OnceLock<RwLock<HashMap<PathBuf, bool>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
        if let Some(&insensitive) = cache.read().unwrap().get(base) {
            return insensitive;
        }
        let Ok(c_dir) = CString::new(base.as_os_str().as_bytes()) else {
            return false;
        };
        let val = unsafe { libc::pathconf(c_dir.as_ptr(), libc::_PC_CASE_SENSITIVE) };
        if val < 0 {
            return false;
        }
        let insensitive = val == 0;
        let mut w = cache.write().unwrap();
        if w.len() >= 256 && !w.contains_key(base) {
            w.clear();
        }
        w.insert(base.to_path_buf(), insensitive);
        insensitive
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = base;
        false
    }
}

fn ci_resolve(base: &Path, rest: &[&str]) -> PathBuf {
    let mut cur = base.to_path_buf();
    if is_case_insensitive_mount(base) {
        for c in rest {
            cur.push(c);
        }
        return cur;
    }
    for (i, comp) in rest.iter().enumerate() {
        let direct = cur.join(comp);
        if direct.exists() {
            cur = direct;
            continue;
        }
        let found = std::fs::read_dir(&cur).ok().and_then(|rd| {
            rd.filter_map(|e| e.ok())
                .find(|e| e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(comp)))
                .map(|e| e.path())
        });
        match found {
            Some(p) => cur = p,
            None => {
                // Not found: keep the remaining components verbatim.
                for c in &rest[i..] {
                    cur.push(c);
                }
                return cur;
            }
        }
    }
    cur
}

/// Host-only directory for CAPI provider keystore files (secrets and persisted
/// key containers). Kept outside every guest `C:\` mount and excluded from
/// guest VFS path resolution (`to_host`) so guests cannot read or tamper with
/// non-exportable private keys.
pub fn capi_keystore_dir() -> PathBuf {
    default_translator_root().join(".capi-keystore")
}

fn is_host_private_keystore_path_with_root(host: &Path, ks_root: &Path) -> bool {
    let canon = resolve_canonical_host(host);
    if path_eq_or_under_ci(&canon, ks_root) {
        return true;
    }
    let parent_join = resolve_parent_canonical_host(host);
    path_eq_or_under_ci(&parent_join, ks_root)
}

/// True if `host` (canonically or via its canonical parent) refers to the
/// host-private CAPI keystore directory or anything inside it.
pub fn is_host_private_keystore_path(host: &Path) -> bool {
    let ks_root = cached_canonical_keystore_root();
    is_host_private_keystore_path_with_root(host, &ks_root)
}

/// True if `host` is an ancestor directory of the host-private CAPI keystore
/// (so a recursive traversal/copy rooted at `host` would descend into it).
pub fn is_host_private_keystore_ancestor(host: &Path) -> bool {
    let ks_root = cached_canonical_keystore_root();
    let canon = resolve_canonical_host(host);
    if path_is_ancestor_of_ci(&canon, &ks_root) {
        return true;
    }
    let parent_join = resolve_parent_canonical_host(host);
    path_is_ancestor_of_ci(&parent_join, &ks_root)
}

/// Map a Windows path to a host path. Returns `None` for paths outside every
/// mount (e.g. a drive letter we do not provide), for device paths, and for
/// host-private keystore paths.
pub fn to_host(win: &str) -> Option<PathBuf> {
    // Resolve guest links into guest DOS paths before all existing VFS checks.
    let full = crate::kernel32::file::guest_dos_target(absolute(win));
    let unc = unc_body(&full);
    if volume_guid_body(&full).is_some() || unc.is_some_and(|body| unc_parts(body).is_none()) {
        return None;
    }
    let up = full.to_ascii_uppercase();
    if let Some((cached, checked_ks)) = path_cache().read().unwrap().get(&up).cloned() {
        let ks_root = cached_canonical_keystore_root();
        if checked_ks == ks_root {
            return Some(cached);
        }
        if is_host_private_keystore_path_with_root(&cached, &ks_root) {
            return None;
        }
        return Some(cached);
    }
    let mounts = MOUNTS.read().unwrap();
    for m in mounts.iter() {
        // Only a mount configured for this particular UNC share can serve it.
        // A local drive, empty prefix or server-wide prefix must never match.
        if unc.is_some() && unc_body(&m.key).and_then(unc_parts).is_none() {
            continue;
        }
        if m.matches(&up) {
            let rest = full[m.key.len()..].trim_start_matches('\\');
            let comps: Vec<&str> = rest.split('\\').filter(|c| !c.is_empty()).collect();
            let direct = comps.iter().fold(m.host.clone(), |acc, c| acc.join(c));
            if direct.exists() {
                drop(mounts);
                let ks_root = cached_canonical_keystore_root();
                if is_host_private_keystore_path_with_root(&direct, &ks_root) {
                    return None;
                }
                cache_insert(up, direct.clone(), ks_root);
                return Some(direct);
            }
            let resolved = ci_resolve(&m.host, &comps);
            drop(mounts);
            let ks_root = cached_canonical_keystore_root();
            if is_host_private_keystore_path_with_root(&resolved, &ks_root) {
                return None;
            }
            if resolved.exists() {
                cache_insert(up, resolved.clone(), ks_root);
            }
            return Some(resolved);
        }
    }
    None
}

/// Map a host path back to Windows (inverse of the mount table).
pub fn to_win(host: &Path) -> Option<String> {
    let mounts = MOUNTS.read().unwrap();
    let mut best: Option<(usize, String)> = None;
    for m in mounts.iter() {
        if let Ok(rest) = host.strip_prefix(&m.host) {
            let depth = m.host.components().count();
            if best.as_ref().map_or(true, |(d, _)| depth > *d) {
                let mut s = m.key_display();
                for c in rest.components() {
                    s.push('\\');
                    s.push_str(&c.as_os_str().to_string_lossy());
                }
                best = Some((depth, s));
            }
        }
    }
    best.map(|(_, s)| s)
}

impl Mount {
    fn matches(&self, upper: &str) -> bool {
        upper == self.key
            || (upper.starts_with(&self.key) && upper.as_bytes().get(self.key.len()) == Some(&b'\\'))
    }

    fn key_display(&self) -> String {
        self.display.clone()
    }
}

/// Is this a well-known device name (`NUL`, `CONOUT$`, ...)?
pub fn device_name(win: &str) -> Option<&'static str> {
    // A network share can contain a file whose basename is a local device.
    if is_unc_path(win) || is_volume_guid_path(win) {
        return None;
    }
    let base = win.rsplit(['\\', '/']).next().unwrap_or(win).to_ascii_uppercase();
    let base = base.split('.').next().unwrap_or("").to_string();
    match base.as_str() {
        "NUL" => Some("NUL"),
        "CONOUT$" => Some("CONOUT$"),
        "CONIN$" => Some("CONIN$"),
        "CON" => Some("CON"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Native runner / bundle write-exclusion guardrails
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct ProtectedNativeSet {
    /// Exact canonicalized protected native files (runner binary, Info.plist, game.toml, etc.).
    files: Vec<PathBuf>,
    /// Protected native directory subtrees (e.g. `<App>.app/Contents/{MacOS,Frameworks,PlugIns,_CodeSignature,Resources/AotCache}`).
    subtrees: Vec<PathBuf>,
    /// Exact `(st_dev, st_ino)` pairs for protected native files (blocks hardlink & symlink aliases).
    inodes: Vec<(u64, u64)>,
}

fn protected_native() -> &'static RwLock<ProtectedNativeSet> {
    static SET: OnceLock<RwLock<ProtectedNativeSet>> = OnceLock::new();
    SET.get_or_init(|| RwLock::new(ProtectedNativeSet::default()))
}

fn lexical_normalize_host(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve existing symlink/case-insensitive prefixes via `canonicalize`, preserving any
/// non-existent tail components (lexically normalized).
fn resolve_canonical_host(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let norm = lexical_normalize_host(p);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = norm.as_path();
    loop {
        if let Ok(c) = std::fs::canonicalize(cur) {
            let mut out = c;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return lexical_normalize_host(&out);
        }
        let Some(name) = cur.file_name() else {
            return norm;
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return norm;
        };
        if parent == cur {
            return norm;
        }
        cur = parent;
    }
}

/// Resolve parent symlinks without following a leaf symlink (catches dangling symlinks placed
/// inside a protected subtree).
fn resolve_parent_canonical_host(p: &Path) -> PathBuf {
    let norm = lexical_normalize_host(p);
    if let (Some(parent), Some(name)) = (norm.parent(), norm.file_name()) {
        if !parent.as_os_str().is_empty() {
            return lexical_normalize_host(&resolve_canonical_host(parent).join(name));
        }
    }
    resolve_canonical_host(&norm)
}

fn path_components_lower(p: &Path) -> Vec<String> {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect()
}

fn path_eq_ci(a: &Path, b: &Path) -> bool {
    path_components_lower(a) == path_components_lower(b)
}

fn path_eq_or_under_ci(candidate: &Path, root: &Path) -> bool {
    let cc = path_components_lower(candidate);
    let rc = path_components_lower(root);
    cc.len() >= rc.len() && cc[..rc.len()] == rc[..]
}

fn path_is_ancestor_of_ci(candidate: &Path, target: &Path) -> bool {
    let cc = path_components_lower(candidate);
    let tc = path_components_lower(target);
    !cc.is_empty() && cc.len() <= tc.len() && tc[..cc.len()] == cc[..]
}

fn file_dev_ino(p: &Path, follow_symlinks: bool) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = if follow_symlinks {
        std::fs::metadata(p).ok()?
    } else {
        std::fs::symlink_metadata(p).ok()?
    };
    Some((meta.dev(), meta.ino()))
}

fn push_unique_path(vec: &mut Vec<PathBuf>, p: PathBuf) {
    if !vec.iter().any(|existing| path_eq_ci(existing, &p)) {
        vec.push(p);
    }
}

fn push_unique_inode(vec: &mut Vec<(u64, u64)>, dev_ino: (u64, u64)) {
    if !vec.contains(&dev_ino) {
        vec.push(dev_ino);
    }
}

fn record_dir_file_inodes(set: &mut ProtectedNativeSet, dir: &Path, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.filter_map(|e| e.ok()) {
        let p = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if meta.is_file() {
                if let Some(di) = file_dev_ino(&p, false) {
                    push_unique_inode(&mut set.inodes, di);
                }
            } else if meta.is_dir() {
                record_dir_file_inodes(set, &p, depth + 1);
            }
        }
    }
}

/// Detect `<Bundle>.app/Contents` when `exe_path` resides inside `<Bundle>.app/Contents/MacOS/...`.
pub fn detect_app_bundle_contents(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if !macos_dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("MacOS"))
    {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if !contents_dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("Contents"))
    {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().ends_with(".app"))
    {
        Some(contents_dir.to_path_buf())
    } else {
        None
    }
}

/// Register a native host runner executable (and, when inside a macOS `.app` bundle, its
/// native bundle code/frameworks/signature/manifest/AOT subtrees) as protected against guest
/// VFS writes, truncation, metadata edits, renames, replacement, removal, and link aliases.
///
/// Ordinary guest data—including `<Bundle>.app/Contents/Resources/Game/`—remains writable.
pub fn protect_native_runner(exe_path: &Path) {
    let canon = resolve_canonical_host(exe_path);
    let mut set = protected_native().write().unwrap_or_else(|e| e.into_inner());
    push_unique_path(&mut set.files, canon.clone());
    if let Some(di) = file_dev_ino(&canon, true) {
        push_unique_inode(&mut set.inodes, di);
    }

    if let Some(contents_dir) = detect_app_bundle_contents(&canon) {
        for sub in ["MacOS", "Frameworks", "PlugIns", "_CodeSignature", "Resources/AotCache"] {
            let dir = resolve_canonical_host(&contents_dir.join(sub));
            push_unique_path(&mut set.subtrees, dir.clone());
            record_dir_file_inodes(&mut set, &dir, 0);
        }
        for file_rel in ["Info.plist", "PkgInfo", "Resources/game.toml"] {
            let f = resolve_canonical_host(&contents_dir.join(file_rel));
            push_unique_path(&mut set.files, f.clone());
            if let Some(di) = file_dev_ino(&f, true) {
                push_unique_inode(&mut set.inodes, di);
            }
        }
    }
}

/// Register a host native artifact subtree (such as the host AOT block-cache directory) as
/// protected against guest VFS writes, truncation, renames, replacement, removal, and link aliases.
pub fn protect_native_subtree(dir: &Path) {
    if dir.as_os_str().is_empty() {
        return;
    }
    let canon = resolve_canonical_host(dir);
    let mut set = protected_native().write().unwrap_or_else(|e| e.into_inner());
    push_unique_path(&mut set.subtrees, canon.clone());
    push_missing_ancestors(&mut set, &canon);
    record_dir_file_inodes(&mut set, &canon, 0);
}

fn push_missing_ancestors(set: &mut ProtectedNativeSet, target: &Path) {
    let mut cur = target.parent();
    while let Some(anc) = cur {
        if anc.as_os_str().is_empty() || std::fs::symlink_metadata(anc).is_ok() {
            break;
        }
        push_unique_path(&mut set.files, anc.to_path_buf());
        cur = anc.parent();
    }
}

/// Register an individual host native file (such as a configured `[native_modules]` `.dylib`,
/// even if placed inside an otherwise guest-writable game directory or not yet present on disk)
/// as protected against guest VFS writes, truncation, renames, replacement, removal, and link
/// aliases. Missing intermediate ancestor directories are also protected so guests cannot
/// create symlinks or directories hijacking an uncreated path, while existing sibling files
/// remain writable.
pub fn protect_native_file(file_path: &Path) {
    if file_path.as_os_str().is_empty() {
        return;
    }
    let canon = resolve_canonical_host(file_path);
    let parent_canon = resolve_parent_canonical_host(file_path);
    let mut set = protected_native().write().unwrap_or_else(|e| e.into_inner());
    push_unique_path(&mut set.files, canon.clone());
    push_unique_path(&mut set.files, parent_canon.clone());
    push_missing_ancestors(&mut set, &canon);
    push_missing_ancestors(&mut set, &parent_canon);
    if let Some(di) = file_dev_ino(file_path, true) {
        push_unique_inode(&mut set.inodes, di);
    }
    if let Some(di) = file_dev_ino(file_path, false) {
        push_unique_inode(&mut set.inodes, di);
    }
}

/// Serialize all currently protected native files, protected subtrees, and native-module
/// authoritative DLL claims for propagation across `CreateProcessW` -> child `port-runner`
/// (so guest-spawned children cannot mutate explicit `--manifest` files, configured
/// `[native_modules]` dylibs, or transitive dependencies, AND fail closed instead of
/// falling back to guest PEs or compiled-in offline builtins for claimed DLLs).
pub fn encode_protected_native() -> String {
    let set = protected_native().read().unwrap_or_else(|e| e.into_inner());
    let auth_dlls = crate::native_authoritative_dlls_snapshot();
    let mut pairs: Vec<(String, String)> =
        Vec::with_capacity(set.files.len() + set.subtrees.len() + auth_dlls.len());
    for f in &set.files {
        pairs.push(("F".to_string(), f.to_string_lossy().into_owned()));
    }
    for d in &set.subtrees {
        pairs.push(("D".to_string(), d.to_string_lossy().into_owned()));
    }
    for dll in auth_dlls {
        pairs.push(("N".to_string(), dll));
    }
    crate::process::encode_env_list(&pairs)
}

/// Apply a serialized protected-native list produced by [`encode_protected_native`] into
/// this process's `ProtectedNativeSet` and authoritative native-module tombstone set,
/// returning the number of entries registered.
pub fn apply_encoded_protected_native(raw: &str) -> usize {
    let Some(pairs) = crate::process::decode_env_list(raw) else {
        return 0;
    };
    let mut count = 0usize;
    for (kind, path_str) in pairs {
        if path_str.is_empty() {
            continue;
        }
        match kind.as_str() {
            "F" => {
                protect_native_file(Path::new(&path_str));
                count += 1;
            }
            "D" => {
                protect_native_subtree(Path::new(&path_str));
                count += 1;
            }
            "N" => {
                crate::mark_native_authoritative_dll(&path_str, true);
                crate::clear_export_overrides_for_dll(&path_str);
                crate::replace_extra_builtin_dll(&path_str, None);
                count += 1;
            }
            _ => {}
        }
    }
    count
}

/// True if `host` (following symlinks or via its canonical parent or inode) targets a
/// protected native runner file or protected bundle subtree that guest VFS operations must
/// not create, write, truncate, modify attributes on, or overwrite.
pub fn is_protected_host_write(host: &Path) -> bool {
    if is_host_private_keystore_path(host) {
        return true;
    }
    let set = protected_native().read().unwrap_or_else(|e| e.into_inner());
    if set.files.is_empty() && set.subtrees.is_empty() && set.inodes.is_empty() {
        return false;
    }
    let canon = resolve_canonical_host(host);
    let parent_join = resolve_parent_canonical_host(host);

    for cand in [&canon, &parent_join] {
        if set.files.iter().any(|f| path_eq_ci(cand, f)) {
            return true;
        }
        if set.subtrees.iter().any(|sub| path_eq_or_under_ci(cand, sub)) {
            return true;
        }
    }
    if !set.inodes.is_empty() {
        if let Some(di) = file_dev_ino(host, true) {
            if set.inodes.contains(&di) {
                return true;
            }
        }
        if let Some(di) = file_dev_ino(host, false) {
            if set.inodes.contains(&di) {
                return true;
            }
        }
    }
    false
}

/// Preflight a guest file open that can create its destination. A dangling
/// leaf link has no canonical target, so the ordinary path guard can check
/// only the link itself. Never create a file through an unverifiable link.
/// Separate this from removal so an ordinary broken link can still be unlinked.
///
/// The check cannot pin the path. Callers must still use exclusive creation
/// for new entries and inspect the opened descriptor before truncation.
pub(crate) fn is_protected_host_open_for_write(host: &Path) -> bool {
    if is_protected_host_write(host) {
        return true;
    }
    match host.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => match host.canonicalize() {
            Ok(target) => is_protected_host_write(&target),
            Err(_) => true,
        },
        Ok(_) => false,
        Err(e) => !matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
    }
}

/// True if `host` targets a protected native file/subtree OR any ancestor directory of a
/// protected native file/subtree (prevents renaming, replacing, or deleting `<App>.app`,
/// `<App>.app/Contents`, or the runner's containing directory).
pub fn is_protected_host_remove_or_rename(host: &Path) -> bool {
    if is_protected_host_write(host) {
        return true;
    }
    let canon = resolve_canonical_host(host);
    let parent_join = resolve_parent_canonical_host(host);
    let ks_root = cached_canonical_keystore_root();
    for cand in [&canon, &parent_join] {
        if path_is_ancestor_of_ci(cand, &ks_root) {
            return true;
        }
    }
    let set = protected_native().read().unwrap_or_else(|e| e.into_inner());
    if set.files.is_empty() && set.subtrees.is_empty() {
        return false;
    }
    for cand in [&canon, &parent_join] {
        if set.files.iter().any(|f| path_is_ancestor_of_ci(cand, f)) {
            return true;
        }
        if set.subtrees.iter().any(|sub| path_is_ancestor_of_ci(cand, sub)) {
            return true;
        }
    }
    false
}

/// True if `host` is a protected file, subtree, or ancestor that guest hardlinks/symlinks
/// must not alias.
pub fn is_protected_host_alias_target(host: &Path) -> bool {
    is_protected_host_remove_or_rename(host)
}

/// Check the open object against native inode exclusions and, on Apple,
/// recheck its current path against native and private keystore exclusions.
pub fn is_protected_fd(fd: i32) -> bool {
    protected_fd_for(fd, is_protected_host_remove_or_rename)
}

/// Opening a parent for an `openat` walk does not remove or rename it.
/// Check the actual child again before permitting any mutation.
pub(crate) fn is_protected_traversal_fd(fd: i32) -> bool {
    protected_fd_for(fd, is_protected_host_write)
}

fn protected_fd_for(fd: i32, check_path: fn(&Path) -> bool) -> bool {
    if fd < 0 {
        return false;
    }
    {
        let set = protected_native().read().unwrap_or_else(|e| e.into_inner());
        if !set.inodes.is_empty() {
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstat(fd, &mut st) } == 0
                && set.inodes.contains(&(st.st_dev as u64, st.st_ino as u64))
            {
                return true;
            }
        }
    }
    // A file can move after it was opened. The private keystore is protected
    // even in processes with no registered native runner or bundle.
    #[cfg(target_vendor = "apple")]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut buf = [0u8; libc::PATH_MAX as usize];
        if unsafe { libc::fcntl(fd, libc::F_GETPATH, buf.as_mut_ptr()) } == 0 {
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            let file = Path::new(std::ffi::OsStr::from_bytes(&buf[..len]));
            return check_path(file);
        }
    }
    false
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) struct ProtectedNativeTestGuard {
        prev: ProtectedNativeSet,
        prev_auth: std::collections::HashSet<String>,
        mount_key: Option<String>,
    }

    impl Drop for ProtectedNativeTestGuard {
        fn drop(&mut self) {
            *protected_native().write().unwrap_or_else(|e| e.into_inner()) = self.prev.clone();
            crate::restore_native_authoritative_dlls_for_test(self.prev_auth.clone());
            if let Some(ref key) = self.mount_key {
                let mut m = MOUNTS.write().unwrap();
                m.retain(|x| &x.key != key);
                drop(m);
                path_cache().write().unwrap().clear();
            }
        }
    }

    pub(crate) fn snapshot_protected_native_for_test() -> ProtectedNativeTestGuard {
        let prev = protected_native().read().unwrap_or_else(|e| e.into_inner()).clone();
        let prev_auth = crate::snapshot_native_authoritative_dlls_for_test();
        ProtectedNativeTestGuard {
            prev,
            prev_auth,
            mount_key: None,
        }
    }

    pub(crate) fn protect_native_runner_scoped_for_test(
        mount_prefix: &str,
        mount_host: &Path,
        exe_path: &Path,
    ) -> ProtectedNativeTestGuard {
        let key = normalize(mount_prefix).trim_end_matches('\\').to_ascii_uppercase();
        add_mount(mount_prefix, mount_host);
        let prev = protected_native().read().unwrap_or_else(|e| e.into_inner()).clone();
        let prev_auth = crate::snapshot_native_authoritative_dlls_for_test();
        protect_native_runner(exe_path);
        ProtectedNativeTestGuard {
            prev,
            prev_auth,
            mount_key: Some(key),
        }
    }

    /// Isolate a native test's Windows paths from the user's drive mappings.
    pub(crate) struct TempMount {
        pub root: PathBuf,
        mount: Option<ScopedMountGuard>,
    }

    impl Drop for TempMount {
        fn drop(&mut self) {
            drop(self.mount.take());
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    pub(crate) fn temp_mount(prefix: &str) -> TempMount {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("win32-mount-{}-{id}", std::process::id()));
            match std::fs::create_dir(&root) {
                Ok(()) => {
                    let mount = Some(scoped_mount_for_test(prefix, &root));
                    return TempMount { root, mount };
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("creating isolated drive for {prefix}: {e}"),
            }
        }
    }

    pub(crate) struct ScopedMountGuard {
        key: String,
        prev: Option<Mount>,
    }

    impl Drop for ScopedMountGuard {
        fn drop(&mut self) {
            let mut m = MOUNTS.write().unwrap_or_else(|e| e.into_inner());
            m.retain(|x| x.key != self.key);
            if let Some(previous) = self.prev.take() {
                m.push(previous);
                m.sort_by(|a, b| b.key.len().cmp(&a.key.len()));
            }
            drop(m);
            path_cache().write().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }

    pub(crate) fn scoped_mount_for_test(win_prefix: &str, host: &Path) -> ScopedMountGuard {
        let display = normalize(win_prefix).trim_end_matches('\\').to_string();
        let key = display.to_ascii_uppercase();
        let prev = {
            let m = MOUNTS.read().unwrap_or_else(|e| e.into_inner());
            m.iter()
                .find(|x| x.key == key)
                .cloned()
        };
        add_mount(win_prefix, host);
        ScopedMountGuard { key, prev }
    }

    #[test]
    fn normalize_paths() {
        assert_eq!(normalize("c:/a/./b/../c"), "C:\\a\\c");
        assert_eq!(normalize("\\\\?\\C:\\x\\y"), "C:\\x\\y");
        assert_eq!(normalize("C:\\"), "C:\\");
        assert_eq!(normalize("C:\\.."), "C:\\");
    }

    #[test]
    fn unc_names_preserve_the_share_and_device_namespace() {
        let expected = r"\\server\share\文.ini";
        for p in [
            r"\\server\share\文.ini",
            r"//server/share/../文.ini",
            r"\/server/\share\.\sub/../../../文.ini",
            r"\\?\uNc\server\share\文.ini",
            r"\\.\UNC\server\share\文.ini",
            r"\??\UNC\server\share\文.ini",
            r"\DosDevices\UNC\server\share\文.ini",
            r"\Device\Mup\server\share\文.ini",
            r"\Device\LanmanRedirector\server\share\文.ini",
            r"\\?\GLOBALROOT\Device\Mup\server\share\文.ini",
            r"\??\GLOBALROOT\Device\LanmanRedirector\server\share\文.ini",
        ] {
            assert!(is_unc_path(p), "{p}");
            assert_eq!(normalize(p), expected, "{p}");
            assert_eq!(absolute(p), expected, "{p}");
            assert_eq!(absolute(&absolute(p)), expected, "{p}");
        }
        assert_eq!(normalize(r"\\server\share\..\.."), r"\\server\share\");
        assert_eq!(absolute(r"\\%TEMP%\share\file"), r"\\%TEMP%\share\file");
        let nt = win32_to_nt_device_path(expected);
        assert_eq!(nt, r"\Device\Mup\server\share\文.ini");
        assert_eq!(nt_device_path_to_win32(&nt).as_deref(), Some(expected));
        assert_eq!(device_name(r"\\server\share\NUL"), None);
        assert_eq!(device_name(r"\\?\UNC\server\share\CONOUT$"), None);
        assert_eq!(device_name(r"\\.\NUL"), Some("NUL"));
        assert_eq!(device_name(r"Q:\app\CON.txt"), Some("CON"));
        for p in [
            r"\\.\pipe\session",
            r"\\?\pipe\session",
            r"//./pipe/session",
            r"\\.\CON",
            r"\\.\PhysicalDrive0",
            r"\\?\C:\file",
            r"\??\C:\file",
            r"\DosDevices\C:\file",
            r"\Device\HarddiskVolume1\file",
            r"\Device\Muppet\file",
            r"\\?\UNCatalog\file",
            r"\rooted",
            r"local\file",
        ] {
            assert!(!is_unc_path(p), "{p}");
        }
    }

    #[test]
    fn unc_requires_an_explicit_share_mount() {
        struct RestoreCwd(String);
        impl Drop for RestoreCwd {
            fn drop(&mut self) {
                *CWD.write().unwrap() = std::mem::take(&mut self.0);
            }
        }
        let _cwd = RestoreCwd(CWD.read().unwrap().clone());
        let base = std::env::temp_dir().join(format!("win32-unc-{}", std::process::id()));
        let local = base.join("local");
        let remote = base.join("remote");
        let _local = scoped_mount_for_test(r"Q:\", &local);
        set_cwd(r"Q:\app");
        assert_eq!(absolute(r"data\file"), r"Q:\app\data\file");
        assert_eq!(absolute(r"\data\file"), r"Q:\data\file");
        assert_eq!(absolute(r"Q:data\file"), r"Q:\app\data\file");
        assert_eq!(absolute(r"\\?\Q:\data\file"), r"Q:\data\file");
        let local_twin = local.join("pf-server").join("share").join("file");
        assert_eq!(to_host(r"Q:\pf-server\share\file"), Some(local_twin));
        let paths = [
            r"\\pf-server\share\file",
            r"//pf-server/share/file",
            r"\\?\UNC\pf-server\share\file",
            r"\??\UNC\pf-server\share\file",
            r"\Device\Mup\pf-server\share\file",
        ];
        for p in paths {
            assert_eq!(to_host(p), None, "{p}");
            assert_eq!(to_host(&absolute(p)), None, "{p}");
        }
        let _server = scoped_mount_for_test(r"\\pf-server", &base);
        for p in [
            r"\\",
            r"\\pf-server",
            r"\\pf-server\",
            r"\\pf-server\..\file",
            r"\\pf-server\share\file",
            r"\\?\UNC\.\Q:\app\file",
            r"\??\UNC\?\Q:\app\file",
        ] {
            assert!(is_unc_path(p), "{p}");
            assert_eq!(to_host(p), None, "{p}");
        }
        let _share = scoped_mount_for_test(r"\\pf-server\Share", &remote);
        for p in paths {
            assert_eq!(to_host(p), Some(remote.join("file")), "{p}");
        }
        assert_eq!(to_host(r"\\PF-SERVER\share\..\..\file"), Some(remote.join("file")));
        assert_eq!(to_host(r"\\pf-server\share2\file"), None);
        assert_eq!(to_host(r"\\other-server\share\file"), None);
        assert_eq!(to_win(&remote.join("file")).as_deref(), Some(r"\\pf-server\Share\file"));
        set_cwd(r"\\pf-server\Share\app");
        assert_eq!(absolute(r"..\..\file"), r"\\pf-server\Share\file");
        assert_eq!(absolute(r"\file"), r"\\pf-server\Share\file");
        assert_eq!(absolute(r"Q:file"), r"Q:\file");
    }

    #[test]
    fn volume_guid_paths_do_not_select_a_local_directory() {
        let volume = "Volume{00000000-0000-0000-0000-000000000001}";
        let local = std::env::temp_dir().join(format!("win32-volume-{}", std::process::id()));
        let _mount = scoped_mount_for_test(&absolute(volume), &local);
        let relative = format!(r"{volume}\leaf");
        assert!(!is_volume_guid_path(&relative));
        assert_eq!(to_host(&relative), Some(local.join("leaf")));
        let canonical = format!(r"\\?\{relative}");
        for prefix in [r"\\?\", r"\\.\", r"\??\", r"\DosDevices\", "//?/"] {
            let name = format!("{prefix}{relative}");
            assert!(is_volume_guid_path(&name), "{name}");
            assert!(!is_unc_path(&name), "{name}");
            assert_eq!(absolute(&name), canonical, "{name}");
            assert_eq!(normalize(&name), canonical, "{name}");
            assert_eq!(to_host(&name), None, "{name}");
        }
        assert_eq!(win32_to_nt_device_path(&canonical), format!(r"\??\{relative}"));
        assert_eq!(device_name(r"\\?\volume{unknown}\NUL"), None);
        assert_eq!(to_host(r"\??\VOLUME{invalid}\..\leaf"), None);
        assert_eq!(absolute(r"\\?\Q:\ordinary"), r"Q:\ordinary");
        assert_eq!(absolute(r"\DosDevices\Q:\ordinary"), r"Q:\ordinary");
    }

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_fixture() -> TempDir {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("win32-path-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        TempDir(dir)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn open_descriptor_tracks_private_keystore_after_rename() {
        use std::fs;
        use std::os::unix::io::AsRawFd;

        // Isolate the configured profile and start with an empty native set.
        // The rest of the test process keeps its own profile and exclusions.
        let Some(root) = std::env::var_os("PORT_TEST_PRIVATE_FD_ROOT") else {
            let dir = temp_fixture();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "path::tests::open_descriptor_tracks_private_keystore_after_rename",
                    "--test-threads=1",
                ])
                .env("TRANSLATOR_HOME", &dir.0)
                .env("PORT_TEST_PRIVATE_FD_ROOT", &dir.0)
                .status()
                .unwrap();
            assert!(status.success());
            assert!(dir.0.join("visible").is_file());
            return;
        };
        let root = PathBuf::from(root);
        assert_eq!(root, default_translator_root());
        let store = capi_keystore_dir();
        fs::create_dir(&store).unwrap();
        let visible = root.join("visible");
        let file = fs::File::options()
            .create_new(true)
            .write(true)
            .open(&visible)
            .unwrap();
        assert!(!is_protected_fd(file.as_raw_fd()));
        let hidden = store.join("private-文");
        fs::rename(&visible, &hidden).unwrap();
        assert!(!is_protected_host_write(&visible));
        assert!(is_protected_host_write(&hidden));
        assert!(is_protected_fd(file.as_raw_fd()));
        fs::rename(&hidden, &visible).unwrap();
        assert!(!is_protected_fd(file.as_raw_fd()));
    }

    #[test]
    fn write_open_checks_dangling_and_resolved_leaf_links() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let temp = temp_fixture();
        let dir = &temp.0;
        let _mount = scoped_mount_for_test(r"Q:\LeafCheck", dir);
        let _protection = snapshot_protected_native_for_test();
        let mapped = |name: &str| to_host(&format!(r"Q:\LeafCheck\{name}")).unwrap();

        // A missing ordinary destination can be created. A dangling link
        // must not be mistaken for a missing ordinary destination.
        let new_file = mapped("new");
        assert!(!is_protected_host_open_for_write(&new_file));
        symlink("new", dir.join("dangling")).unwrap();
        let pending = mapped("dangling");
        assert!(is_protected_host_open_for_write(&pending));
        assert!(!is_protected_host_remove_or_rename(&pending));
        assert!(!new_file.exists());

        let protected = mapped("future");
        protect_native_file(&protected);
        symlink(&protected, dir.join("indirect")).unwrap();
        symlink("indirect", dir.join("chain")).unwrap();
        assert!(is_protected_host_open_for_write(&protected));
        assert!(is_protected_host_open_for_write(&mapped("indirect")));
        assert!(is_protected_host_open_for_write(&mapped("chain")));
        assert!(!protected.exists());
        symlink("cycle", dir.join("cycle")).unwrap();
        assert!(is_protected_host_open_for_write(&mapped("cycle")));

        // A verified, writable target remains accessible through its alias.
        // Re-evaluate the cached name once the target becomes protected.
        fs::write(&new_file, b"keep").unwrap();
        assert!(!is_protected_host_open_for_write(&mapped("dangling")));
        assert!(!is_protected_host_open_for_write(&new_file));
        protect_native_file(&new_file);
        assert!(is_protected_host_open_for_write(&mapped("dangling")));
        assert_eq!(fs::read(&new_file).unwrap(), b"keep");
    }

    #[test]
    fn mount_mapping() {
        let tmp = std::env::temp_dir().join("aw2_path_test");
        std::fs::create_dir_all(tmp.join("Data")).unwrap();
        let _mount = scoped_mount_for_test("Q:\\Game", &tmp);
        assert_eq!(to_host("q:\\game\\Data").unwrap(), tmp.join("Data"));
        let h = to_host("Q:\\GAME\\data").unwrap();
        assert!(h.file_name().unwrap().to_str().unwrap().eq_ignore_ascii_case("Data") && h.exists());
        assert_eq!(to_win(&tmp.join("Data")).unwrap(), "Q:\\Game\\Data");
        assert!(to_host("Z:\\nothing").is_none());
    }

    #[test]
    fn nt_device_path_roundtrip() {
        assert_eq!(
            win32_to_nt_device_path("C:\\Windows\\System32\\kernel32.dll"),
            "\\Device\\HarddiskVolume1\\Windows\\System32\\kernel32.dll"
        );
        assert_eq!(
            nt_device_path_to_win32("\\Device\\HarddiskVolume1\\Windows\\System32\\kernel32.dll").as_deref(),
            Some("C:\\Windows\\System32\\kernel32.dll")
        );
        assert_eq!(
            nt_device_path_to_win32("\\\\?\\GLOBALROOT\\Device\\HarddiskVolume1\\Windows\\System32\\kernel32.dll").as_deref(),
            Some("C:\\Windows\\System32\\kernel32.dll")
        );
        assert_eq!(
            absolute("\\Device\\HarddiskVolume1\\Windows\\System32\\kernel32.dll"),
            "C:\\Windows\\System32\\kernel32.dll"
        );
        assert_eq!(
            win32_to_nt_device_path("Z:\\tmp\\foo.bin"),
            "\\Device\\HarddiskVolume2\\tmp\\foo.bin"
        );
        assert_eq!(
            nt_device_path_to_win32("\\Device\\HarddiskVolume2\\tmp\\foo.bin").as_deref(),
            Some("Z:\\tmp\\foo.bin")
        );
    }
}
