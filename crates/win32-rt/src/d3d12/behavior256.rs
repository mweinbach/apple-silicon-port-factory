//! Direct3D 12 per-application behavior lookup (`d3d12.dll!GetBehaviorValue`,
//! Wine ordinal `#100`).
//!
//! Static x64 ABI and behavior verified against retail Windows 11 x64:
//! - `d3d12.dll` `10.0.26100.1` (SHA-256
//!   `64050adefd36d4844591b0ec09117af8a75c3662d45d1f9b5533507e70fccb58`):
//!   - Export RVA `0xf8c0` -> `0xf0f4` -> `0x11768`
//!     (PDB `?GetBehaviorValueInternal@@YAHPEBDPEA_K@Z`)
//!   - Signature: `BOOL WINAPI GetBehaviorValue(LPCSTR name, UINT64 *value)`
//! - Wine ordinal `#100` matches Windows 10 `10.0.10240.16384`
//!   (PDB `?GetBehaviorValue@@YAHPEBDPEA_K@Z`).
//!
//! On the first valid query in a process, takes a lazy process-wide snapshot
//! (caching misses as well as hits) of the `D3DBehaviors` `REG_SZ` string from
//! the best-matching subkey under guest-local:
//! 1. `HKCU\Software\Microsoft\Direct3D\Direct3D12\<subkey>`
//! 2. `HKLM\Software\Microsoft\Direct3D\Direct3D12\<subkey>`
//!
//! Subkeys named `MostRecentApplication` (ASCII case-insensitive) are skipped.
//! Each candidate subkey requires an ANSI `Name` `REG_SZ` value (max 260 bytes)
//! and may specify an optional nonzero `Size` `REG_DWORD` that must match the
//! low 32 bits of `GetFileSize` (`0` if inaccessible) for
//! `GetModuleFileNameA(NULL, buf, 260)` opened with `GENERIC_READ` and share
//! mode `7`. The highest-scoring subkey across both roots is chosen before
//! reading `D3DBehaviors`.

use crate::advapi32::{RegCloseKey, RegEnumKeyExA, RegOpenKeyExA, RegQueryValueExA};
use crate::kernel32::file::{CreateFileA, GetFileSize};
use crate::kernel32::memory::{guest_io_accessible, read_terminated_bytes, write_guest_io_bytes};
use crate::kernel32::module::GetModuleFileNameA;
use crate::kernel32::threads::CloseHandle;
use crate::types::{err, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCSTR, TRUE};
use std::ptr::null_mut;
use std::sync::Mutex;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_ALL: u32 = 7;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

const D3D12_REG_SUBKEY: &[u8] = b"Software\\Microsoft\\Direct3D\\Direct3D12\0";
const SKIP_SUBKEY_NAME: &[u8] = b"MostRecentApplication";
const VALUE_NAME: &[u8] = b"Name\0";
const VALUE_SIZE: &[u8] = b"Size\0";
const VALUE_BEHAVIORS: &[u8] = b"D3DBehaviors\0";

/// Maximum ANSI buffer length for `GetModuleFileNameA` and subkey `Name`.
const MAX_PATH_ANSI: usize = 260;

/// Upper bound on enumerated subkeys per registry root.
const MAX_ENUM_SUBKEYS: u32 = 4096;

/// Maximum byte length of a single parsed behavior value (`<= 99` bytes).
const MAX_BEHAVIOR_VALUE_LEN: usize = 99;

/// Upper bound on the `D3DBehaviors` `REG_SZ` byte size read from the registry.
const MAX_BEHAVIORS_BYTES: usize = 64 * 1024;

/// Upper bound (including NUL) when reading the caller's behavior name string.
const MAX_QUERY_NAME_BYTES: usize = 4096;

/// Process-wide lazy snapshot cache:
/// - `None`: not yet snapshotted
/// - `Some(None)`: snapshotted, no matching `D3DBehaviors` entry (cached miss)
/// - `Some(Some(bytes))`: snapshotted `D3DBehaviors` ANSI bytes (excluding NUL)
static BEHAVIOR_CACHE: Mutex<Option<Option<Vec<u8>>>> = Mutex::new(None);

/// `BOOL WINAPI GetBehaviorValue(LPCSTR name, UINT64 *value)`
///
/// Exported by `d3d12.dll` (name and Wine ordinal `#100`).
pub unsafe extern "win64" fn GetBehaviorValue(name: LPCSTR, value: *mut u64) -> BOOL {
    get_behavior_value_cached(&BEHAVIOR_CACHE, name, value, || snapshot_current_process())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MatchScore {
    Prefix(usize),
    Basename,
    Exact,
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Core implementation parameterized over cache slot and snapshot resolver so
/// unit tests can exercise lazy initialization and cached misses deterministically.
unsafe fn get_behavior_value_cached<F>(
    cache: &Mutex<Option<Option<Vec<u8>>>>,
    name: LPCSTR,
    value: *mut u64,
    resolver: F,
) -> BOOL
where
    F: FnOnce() -> Option<Vec<u8>>,
{
    if name.is_null() {
        return FALSE;
    }
    let Ok(query_name) = read_terminated_bytes::<1>(name as usize, MAX_QUERY_NAME_BYTES) else {
        return FALSE;
    };
    if query_name.is_empty() {
        return FALSE;
    }
    if !value.is_null() && !guest_io_accessible(value as usize, std::mem::size_of::<u64>(), true) {
        return FALSE;
    }

    let parsed = {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = guard.get_or_insert_with(resolver);
        snapshot
            .as_deref()
            .and_then(|behaviors| lookup_behavior_token(behaviors, &query_name))
    };

    let Some(result) = parsed else {
        return FALSE;
    };

    if !value.is_null()
        && write_guest_io_bytes(value.cast::<u8>(), &result.to_le_bytes()).is_err()
    {
        return FALSE;
    }
    TRUE
}

/// Capture the current process executable path and file size, then resolve
/// `D3DBehaviors` from the guest-local registry.
unsafe fn snapshot_current_process() -> Option<Vec<u8>> {
    let mut exe_buf = [0u8; MAX_PATH_ANSI];
    let len = GetModuleFileNameA(null_mut(), exe_buf.as_mut_ptr(), MAX_PATH_ANSI as u32) as usize;
    if len == 0 || len >= MAX_PATH_ANSI {
        return None;
    }
    let used = len.min(MAX_PATH_ANSI - 1);
    exe_buf[used] = 0;
    let nul_pos = exe_buf[..=used]
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(used);
    let exe_path = &exe_buf[..nul_pos];
    if exe_path.is_empty() {
        return None;
    }
    let exe_size = query_exe_file_size(exe_path);
    snapshot_from_registry(exe_path, exe_size)
}

/// Open `exe_path` with `GENERIC_READ` and share mode `7` (`READ | WRITE | DELETE`)
/// and return the low 32 bits of `GetFileSize`, or `0` if inaccessible.
unsafe fn query_exe_file_size(exe_path: &[u8]) -> u32 {
    if exe_path.is_empty() || exe_path.contains(&0) {
        return 0;
    }
    let mut path_z = Vec::with_capacity(exe_path.len() + 1);
    path_z.extend_from_slice(exe_path);
    path_z.push(0);

    let handle = CreateFileA(
        path_z.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_ALL,
        null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return 0;
    }
    crate::teb::set_last_error(0);
    let low = GetFileSize(handle, null_mut());
    let last_err = crate::teb::last_error();
    let _ = CloseHandle(handle);
    if low == u32::MAX && last_err != err::ERROR_SUCCESS {
        0
    } else {
        low
    }
}

/// Scan guest-local `HKCU` then `HKLM` `Software\Microsoft\Direct3D\Direct3D12\<subkey>`,
/// pick the single best-scoring subkey across both roots, and read its
/// `D3DBehaviors` `REG_SZ` value.
unsafe fn snapshot_from_registry(exe_path: &[u8], exe_size: u32) -> Option<Vec<u8>> {
    if exe_path.is_empty() {
        return None;
    }

    let mut best: Option<(MatchScore, RegKeyGuard)> = None;

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut h_root: HANDLE = null_mut();
        if RegOpenKeyExA(root, D3D12_REG_SUBKEY.as_ptr(), 0, KEY_READ, &mut h_root)
            != err::ERROR_SUCCESS
            || h_root.is_null()
        {
            continue;
        }
        let root_guard = RegKeyGuard(h_root);

        for index in 0..MAX_ENUM_SUBKEYS {
            let mut sub_buf = [0u8; MAX_PATH_ANSI];
            let mut cch = sub_buf.len() as u32;
            let rc = RegEnumKeyExA(
                root_guard.0,
                index,
                sub_buf.as_mut_ptr(),
                &mut cch,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if rc == err::ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == err::ERROR_MORE_DATA {
                continue;
            }
            if rc != err::ERROR_SUCCESS {
                break;
            }

            let sub_len = (cch as usize).min(sub_buf.len() - 1);
            sub_buf[sub_len] = 0;
            let sub_name = &sub_buf[..sub_len];
            if sub_name.is_empty() || sub_name.eq_ignore_ascii_case(SKIP_SUBKEY_NAME) {
                continue;
            }

            let mut h_sub: HANDLE = null_mut();
            if RegOpenKeyExA(root_guard.0, sub_buf.as_ptr(), 0, KEY_READ, &mut h_sub)
                != err::ERROR_SUCCESS
                || h_sub.is_null()
            {
                continue;
            }
            let sub_guard = RegKeyGuard(h_sub);

            if !subkey_size_matches(sub_guard.0, exe_size) {
                continue;
            }

            let Some(cand_name) = read_subkey_name(sub_guard.0) else {
                continue;
            };

            let Some(score) = score_candidate(exe_path, &cand_name) else {
                continue;
            };
            if score == MatchScore::Exact {
                return read_d3d_behaviors(sub_guard.0);
            }

            let replace = match best {
                None => true,
                Some((best_score, _)) => score > best_score,
            };
            if replace {
                best = Some((score, sub_guard));
            }
        }
    }

    let (_, winning_key) = best?;
    read_d3d_behaviors(winning_key.0)
}

/// Optional `Size` nonzero `REG_DWORD` must equal `exe_size`.
unsafe fn subkey_size_matches(h_sub: HANDLE, exe_size: u32) -> bool {
    let mut size_bytes = [0u8; 4];
    let mut cb = size_bytes.len() as u32;
    let mut ty = 0u32;
    let rc = RegQueryValueExA(
        h_sub,
        VALUE_SIZE.as_ptr(),
        null_mut(),
        &mut ty,
        size_bytes.as_mut_ptr(),
        &mut cb,
    );
    if rc == err::ERROR_SUCCESS && ty == REG_DWORD && cb == 4 {
        let required = u32::from_le_bytes(size_bytes);
        if required != 0 && required != exe_size {
            return false;
        }
    }
    true
}

/// Required `Name` `REG_SZ` value, max 260 ANSI bytes.
unsafe fn read_subkey_name(h_sub: HANDLE) -> Option<Vec<u8>> {
    let mut buf = [0u8; MAX_PATH_ANSI];
    let mut cb = buf.len() as u32;
    let mut ty = 0u32;
    let rc = RegQueryValueExA(
        h_sub,
        VALUE_NAME.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    if rc != err::ERROR_SUCCESS || ty != REG_SZ || cb == 0 {
        return None;
    }
    let raw = &buf[..(cb as usize).min(MAX_PATH_ANSI)];
    let trimmed = raw.iter().position(|&b| b == 0).map_or(raw, |p| &raw[..p]);
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_vec())
}

/// Read `D3DBehaviors` `REG_SZ` from the chosen winning subkey.
unsafe fn read_d3d_behaviors(h_sub: HANDLE) -> Option<Vec<u8>> {
    let mut ty = 0u32;
    let mut cb = 0u32;
    let rc = RegQueryValueExA(
        h_sub,
        VALUE_BEHAVIORS.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut cb,
    );
    if rc != err::ERROR_SUCCESS || ty != REG_SZ || cb == 0 || (cb as usize) > MAX_BEHAVIORS_BYTES {
        return None;
    }
    let mut buf = vec![0u8; cb as usize];
    let mut read_cb = cb;
    let mut read_ty = 0u32;
    let rc2 = RegQueryValueExA(
        h_sub,
        VALUE_BEHAVIORS.as_ptr(),
        null_mut(),
        &mut read_ty,
        buf.as_mut_ptr(),
        &mut read_cb,
    );
    if rc2 != err::ERROR_SUCCESS || read_ty != REG_SZ {
        return None;
    }
    buf.truncate((read_cb as usize).min(buf.len()));
    if let Some(nul) = buf.iter().position(|&b| b == 0) {
        buf.truncate(nul);
    }
    Some(buf)
}

/// Score a candidate `Name` against `exe_path` using ASCII case-insensitive rules:
/// 1. Exact path (`MatchScore::Exact`)
/// 2. Basename match when candidate has no `\` and `exe_path` has `\` (`MatchScore::Basename`)
/// 3. Strictly-shorter prefix with `>= 2` backslashes (`MatchScore::Prefix(cand.len())`)
fn score_candidate(exe_path: &[u8], candidate: &[u8]) -> Option<MatchScore> {
    if exe_path.is_empty() || candidate.is_empty() {
        return None;
    }
    if candidate.eq_ignore_ascii_case(exe_path) {
        return Some(MatchScore::Exact);
    }
    if !candidate.contains(&b'\\') {
        if let Some(last_slash) = exe_path.iter().rposition(|&b| b == b'\\') {
            let basename = &exe_path[last_slash + 1..];
            if !basename.is_empty() && candidate.eq_ignore_ascii_case(basename) {
                return Some(MatchScore::Basename);
            }
        }
        return None;
    }
    if candidate.len() < exe_path.len() {
        let backslash_count = candidate.iter().filter(|&&b| b == b'\\').count();
        if backslash_count >= 2 && exe_path[..candidate.len()].eq_ignore_ascii_case(candidate) {
            return Some(MatchScore::Prefix(candidate.len()));
        }
    }
    None
}

/// Find the first case-sensitive `Key=Value` token separated by `;` (final `;`
/// optional), require `Value.len() <= 99`, parse as signed 32-bit decimal C
/// `atoi`, and sign-extend to `u64`.
fn lookup_behavior_token(behaviors: &[u8], query_name: &[u8]) -> Option<u64> {
    if query_name.is_empty() {
        return None;
    }
    for token in behaviors.split(|&b| b == b';') {
        let Some(eq) = token.iter().position(|&b| b == b'=') else {
            continue;
        };
        let tok_key = &token[..eq];
        if tok_key != query_name {
            continue;
        }
        let tok_val = &token[eq + 1..];
        if tok_val.len() > MAX_BEHAVIOR_VALUE_LEN {
            return None;
        }
        let signed = parse_c_atoi(tok_val);
        return Some((signed as i64) as u64);
    }
    None
}

/// Parse a decimal signed 32-bit integer matching Windows CRT `atoi`
/// (`(int)strtol(s, NULL, 10)` on LLP64): skip leading ASCII C whitespace,
/// accept optional `+`/`-`, accumulate decimal digits until the first non-digit,
/// and clamp out-of-range magnitudes to `i32::MAX` / `i32::MIN`.
fn parse_c_atoi(bytes: &[u8]) -> i32 {
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let mut negative = false;
    if i < bytes.len() {
        match bytes[i] {
            b'-' => {
                negative = true;
                i += 1;
            }
            b'+' => {
                i += 1;
            }
            _ => {}
        }
    }
    let limit: u64 = if negative {
        (i32::MAX as u64) + 1
    } else {
        i32::MAX as u64
    };
    let mut acc: u64 = 0;
    let mut overflow = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        let d = (bytes[i] - b'0') as u64;
        acc = acc.saturating_mul(10).saturating_add(d);
        if acc > limit {
            overflow = true;
            acc = limit;
        }
        i += 1;
    }
    if overflow {
        return if negative { i32::MIN } else { i32::MAX };
    }
    if negative {
        if acc == (i32::MAX as u64) + 1 {
            i32::MIN
        } else {
            -(acc as i32)
        }
    } else {
        acc as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExA, RegDeleteTreeA, RegSetValueExA};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_EXPAND_SZ: u32 = 2;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;

    struct D3d12RegCleanup;

    impl Drop for D3d12RegCleanup {
        fn drop(&mut self) {
            unsafe {
                let _ = RegDeleteTreeA(HKEY_CURRENT_USER, D3D12_REG_SUBKEY.as_ptr());
                let _ = RegDeleteTreeA(HKEY_LOCAL_MACHINE, D3D12_REG_SUBKEY.as_ptr());
            }
        }
    }

    struct GlobalCacheReset;

    impl Drop for GlobalCacheReset {
        fn drop(&mut self) {
            *BEHAVIOR_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    unsafe fn create_app_subkey(root: HANDLE, subkey: &str) -> RegKeyGuard {
        let mut full = format!("Software\\Microsoft\\Direct3D\\Direct3D12\\{subkey}");
        full.push('\0');
        let mut h: HANDLE = null_mut();
        let rc = RegCreateKeyExA(
            root,
            full.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_ALL_ACCESS,
            null_mut(),
            &mut h,
            null_mut(),
        );
        assert_eq!(rc, err::ERROR_SUCCESS, "RegCreateKeyExA({subkey}) failed");
        assert!(!h.is_null());
        RegKeyGuard(h)
    }

    unsafe fn set_reg_sz(h: HANDLE, name: &str, val: &str) {
        let mut n = name.as_bytes().to_vec();
        n.push(0);
        let mut v = val.as_bytes().to_vec();
        v.push(0);
        let rc = RegSetValueExA(h, n.as_ptr(), 0, REG_SZ, v.as_ptr(), v.len() as u32);
        assert_eq!(rc, err::ERROR_SUCCESS);
    }

    unsafe fn set_reg_dword(h: HANDLE, name: &str, val: u32) {
        let mut n = name.as_bytes().to_vec();
        n.push(0);
        let bytes = val.to_le_bytes();
        let rc = RegSetValueExA(h, n.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4);
        assert_eq!(rc, err::ERROR_SUCCESS);
    }

    #[test]
    fn score_candidate_ranks_exact_basename_and_prefix() {
        let exe = br"C:\Program Files\Studio\Game\App.exe";

        // Exact (ASCII case-insensitive)
        assert_eq!(
            score_candidate(exe, br"c:\program files\studio\game\app.exe"),
            Some(MatchScore::Exact)
        );
        // Basename (no backslash in candidate, backslash in exe)
        assert_eq!(score_candidate(exe, b"APP.EXE"), Some(MatchScore::Basename));
        assert_eq!(score_candidate(exe, b"other.exe"), None);
        // Candidate with backslash cannot match as basename
        assert_eq!(score_candidate(exe, br"Game\App.exe"), None);
        // Exe without backslash cannot use basename rule (only exact)
        assert_eq!(score_candidate(b"App.exe", b"app.exe"), Some(MatchScore::Exact));
        assert_eq!(score_candidate(b"App.exe", b"other.exe"), None);

        // Prefix requires strictly shorter AND >= 2 backslashes
        assert_eq!(score_candidate(exe, br"C:\"), None);
        assert_eq!(score_candidate(exe, br"C:\Program Files"), None);
        assert_eq!(
            score_candidate(exe, br"c:\program files\"),
            Some(MatchScore::Prefix(17))
        );
        assert_eq!(
            score_candidate(exe, br"C:\Program Files\Studio\Game\"),
            Some(MatchScore::Prefix(29))
        );
        // Ordering: Exact > Basename > longer Prefix > shorter Prefix
        assert!(MatchScore::Exact > MatchScore::Basename);
        assert!(MatchScore::Basename > MatchScore::Prefix(29));
        assert!(MatchScore::Prefix(29) > MatchScore::Prefix(17));
        // Strictly shorter: longer candidate never matches
        assert_eq!(
            score_candidate(exe, br"C:\Program Files\Studio\Game\App.exe\extra"),
            None
        );
        // Empty inputs
        assert_eq!(score_candidate(exe, b""), None);
        assert_eq!(score_candidate(b"", b"App.exe"), None);
    }

    #[test]
    fn parse_c_atoi_and_behavior_tokens() {
        assert_eq!(parse_c_atoi(b"0"), 0);
        assert_eq!(parse_c_atoi(b"42"), 42);
        assert_eq!(parse_c_atoi(b"+77"), 77);
        assert_eq!(parse_c_atoi(b"-1"), -1);
        assert_eq!(parse_c_atoi(b" \t\r\n\x0b\x0c -123abc"), -123);
        assert_eq!(parse_c_atoi(b"2147483647"), i32::MAX);
        assert_eq!(parse_c_atoi(b"2147483648"), i32::MAX);
        assert_eq!(parse_c_atoi(b"-2147483648"), i32::MIN);
        assert_eq!(parse_c_atoi(b"-2147483649"), i32::MIN);
        assert_eq!(parse_c_atoi(b"0x10"), 0);
        assert_eq!(parse_c_atoi(b"abc"), 0);
        assert_eq!(parse_c_atoi(b""), 0);

        let v99 = format!("{}7", "0".repeat(98));
        let v100 = format!("{}8", "0".repeat(99));
        let line = format!(
            "First=11;First=22;Neg=-1;Min=-2147483648;Key=5;key=6;MyKey=9;\
             Max99={v99};TooLong={v100};DupLong={v100};DupLong=3;NoEq;Empty=;Tail=123"
        );
        let bytes = line.as_bytes();

        assert_eq!(lookup_behavior_token(bytes, b"First"), Some(11));
        assert_eq!(lookup_behavior_token(bytes, b"Neg"), Some(u64::MAX));
        assert_eq!(
            lookup_behavior_token(bytes, b"Min"),
            Some(0xFFFF_FFFF_8000_0000)
        );
        assert_eq!(lookup_behavior_token(bytes, b"Key"), Some(5));
        assert_eq!(lookup_behavior_token(bytes, b"key"), Some(6));
        assert_eq!(lookup_behavior_token(bytes, b"KEY"), None);
        assert_eq!(lookup_behavior_token(bytes, b"Max99"), Some(7));
        assert_eq!(lookup_behavior_token(bytes, b"TooLong"), None);
        // First matching token exceeds 99 bytes -> fail without falling through.
        assert_eq!(lookup_behavior_token(bytes, b"DupLong"), None);
        assert_eq!(lookup_behavior_token(bytes, b"NoEq"), None);
        assert_eq!(lookup_behavior_token(bytes, b"Empty"), Some(0));
        assert_eq!(lookup_behavior_token(bytes, b"Tail"), Some(123));
        assert_eq!(lookup_behavior_token(bytes, b""), None);
    }

    #[test]
    fn registry_selection_rules_across_roots_size_and_skip() {
        let _cleanup = D3d12RegCleanup;
        let exe = br"C:\Apps\Studio\Demo\target.exe";
        let exe_size = 0x12345u32;

        unsafe {
            let _ = RegDeleteTreeA(HKEY_CURRENT_USER, D3D12_REG_SUBKEY.as_ptr());
            let _ = RegDeleteTreeA(HKEY_LOCAL_MACHINE, D3D12_REG_SUBKEY.as_ptr());

            // 1. MostRecentApplication must always be skipped.
            {
                let k = create_app_subkey(HKEY_CURRENT_USER, "MostRecentApplication");
                set_reg_sz(k.0, "Name", r"C:\Apps\Studio\Demo\target.exe");
                set_reg_dword(k.0, "Size", exe_size);
                set_reg_sz(k.0, "D3DBehaviors", "Pick=999");
            }
            assert_eq!(snapshot_from_registry(exe, exe_size), None);

            // 2. Nonzero Size mismatch skipped; zero Size accepted; HKLM exact beats HKCU basename.
            {
                let k_bad_sz = create_app_subkey(HKEY_CURRENT_USER, "01_bad_size");
                set_reg_sz(k_bad_sz.0, "Name", r"C:\Apps\Studio\Demo\target.exe");
                set_reg_dword(k_bad_sz.0, "Size", exe_size + 1);
                set_reg_sz(k_bad_sz.0, "D3DBehaviors", "Pick=888");

                let k_bad_type = create_app_subkey(HKEY_CURRENT_USER, "02_bad_name_type");
                let exp = b"target.exe\0";
                assert_eq!(
                    RegSetValueExA(
                        k_bad_type.0,
                        VALUE_NAME.as_ptr(),
                        0,
                        REG_EXPAND_SZ,
                        exp.as_ptr(),
                        exp.len() as u32,
                    ),
                    err::ERROR_SUCCESS
                );
                set_reg_sz(k_bad_type.0, "D3DBehaviors", "Pick=777");

                let k_long_name = create_app_subkey(HKEY_CURRENT_USER, "03_over_260_name");
                let over_260 = "a".repeat(260); // 261 bytes with NUL > 260
                set_reg_sz(k_long_name.0, "Name", &over_260);
                set_reg_sz(k_long_name.0, "D3DBehaviors", "Pick=666");

                let k_hkcu_base = create_app_subkey(HKEY_CURRENT_USER, "04_hkcu_base");
                set_reg_sz(k_hkcu_base.0, "Name", "TARGET.EXE");
                set_reg_dword(k_hkcu_base.0, "Size", 0);
                set_reg_sz(k_hkcu_base.0, "D3DBehaviors", "Pick=200");

                let k_hklm_pref = create_app_subkey(HKEY_LOCAL_MACHINE, "05_hklm_pref");
                set_reg_sz(k_hklm_pref.0, "Name", r"C:\Apps\Studio\");
                set_reg_sz(k_hklm_pref.0, "D3DBehaviors", "Pick=100");
            }
            // HKCU basename beats HKLM prefix.
            assert_eq!(
                snapshot_from_registry(exe, exe_size).as_deref(),
                Some(b"Pick=200".as_slice())
            );

            // Adding HKLM exact path with matching nonzero Size beats HKCU basename across roots.
            {
                let k_hklm_exact = create_app_subkey(HKEY_LOCAL_MACHINE, "06_hklm_exact");
                set_reg_sz(k_hklm_exact.0, "Name", r"c:\apps\studio\demo\TARGET.EXE");
                set_reg_dword(k_hklm_exact.0, "Size", exe_size);
                set_reg_sz(k_hklm_exact.0, "D3DBehaviors", "Pick=300");
            }
            assert_eq!(
                snapshot_from_registry(exe, exe_size).as_deref(),
                Some(b"Pick=300".as_slice())
            );
            // If exe is inaccessible (size 0), nonzero Size on HKLM exact no longer matches -> falls back to HKCU basename (Size=0).
            assert_eq!(
                snapshot_from_registry(exe, 0).as_deref(),
                Some(b"Pick=200".as_slice())
            );

            // Adding HKCU exact path WITHOUT D3DBehaviors wins score across roots -> returns None (no fallback to HKLM exact!).
            {
                let k_hkcu_exact_empty = create_app_subkey(HKEY_CURRENT_USER, "07_hkcu_exact_nobeh");
                set_reg_sz(k_hkcu_exact_empty.0, "Name", r"C:\Apps\Studio\Demo\target.exe");
            }
            assert_eq!(snapshot_from_registry(exe, exe_size), None);
        }
    }

    #[test]
    fn lazy_cache_persists_hits_and_misses_and_checks_memory() {
        let hit_cache: Mutex<Option<Option<Vec<u8>>>> = Mutex::new(None);
        let hit_calls = AtomicUsize::new(0);

        unsafe {
            // Allocate 2 pages (0x4000 stride) with second page PAGE_NOACCESS.
            let base = VirtualAlloc(
                null_mut(),
                2 * PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!base.is_null());
            let guard = base.add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_ne!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                0
            );

            // Read-only page for output negative test.
            let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                as *mut u8;
            assert!(!ro_page.is_null());
            assert_ne!(
                VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                0
            );

            // First valid call initializes snapshot once.
            let mut out: u64 = 0xDEAD_BEEF_CAFE_BABE;
            assert_eq!(
                get_behavior_value_cached(&hit_cache, b"Alpha\0".as_ptr(), &mut out, || {
                    hit_calls.fetch_add(1, Ordering::Relaxed);
                    Some(b"Alpha=42;Beta=-5".to_vec())
                }),
                TRUE
            );
            assert_eq!(out, 42);
            assert_eq!(hit_calls.load(Ordering::Relaxed), 1);

            // Second call reuses snapshot without invoking resolver.
            assert_eq!(
                get_behavior_value_cached(&hit_cache, b"Beta\0".as_ptr(), &mut out, || {
                    hit_calls.fetch_add(1, Ordering::Relaxed);
                    Some(b"Beta=999".to_vec())
                }),
                TRUE
            );
            assert_eq!(out, (-5i64) as u64);
            assert_eq!(hit_calls.load(Ordering::Relaxed), 1);

            // NULL value allowed probe.
            assert_eq!(
                get_behavior_value_cached(&hit_cache, b"Alpha\0".as_ptr(), null_mut(), || None),
                TRUE
            );
            assert_eq!(
                get_behavior_value_cached(&hit_cache, b"Missing\0".as_ptr(), null_mut(), || None),
                FALSE
            );

            // Miss leaves output untouched.
            out = 0x1122_3344_5566_7788;
            assert_eq!(
                get_behavior_value_cached(&hit_cache, b"Missing\0".as_ptr(), &mut out, || None),
                FALSE
            );
            assert_eq!(out, 0x1122_3344_5566_7788);

            // Unaligned name flush against guard page (ends with NUL at guard - 1).
            let name_flush = guard.sub(6);
            std::ptr::copy_nonoverlapping(b"Alpha\0".as_ptr(), name_flush, 6);
            // Unaligned output (odd address, flush against guard - 1 at guard - 9..guard - 1).
            let out_unaligned = guard.sub(15);
            assert_eq!(
                get_behavior_value_cached(
                    &hit_cache,
                    name_flush,
                    out_unaligned.cast::<u64>(),
                    || None,
                ),
                TRUE
            );
            assert_eq!(out_unaligned.cast::<u64>().read_unaligned(), 42);

            // Unterminated name running into PAGE_NOACCESS -> FALSE, output untouched.
            let name_unterm = guard.sub(5);
            std::ptr::copy_nonoverlapping(b"Alpha".as_ptr(), name_unterm, 5);
            out = 0xAAAA_BBBB_CCCC_DDDD;
            assert_eq!(
                get_behavior_value_cached(&hit_cache, name_unterm, &mut out, || None),
                FALSE
            );
            assert_eq!(out, 0xAAAA_BBBB_CCCC_DDDD);

            // Guard pointer / NULL / empty name / straddling output / read-only output -> FALSE.
            assert_eq!(
                get_behavior_value_cached(&hit_cache, guard, &mut out, || None),
                FALSE
            );
            assert_eq!(
                get_behavior_value_cached(&hit_cache, std::ptr::null(), &mut out, || None),
                FALSE
            );
            assert_eq!(
                get_behavior_value_cached(&hit_cache, b"\0".as_ptr(), &mut out, || None),
                FALSE
            );
            assert_eq!(
                get_behavior_value_cached(
                    &hit_cache,
                    b"Alpha\0".as_ptr(),
                    guard.sub(4).cast::<u64>(),
                    || None,
                ),
                FALSE
            );
            assert_eq!(
                get_behavior_value_cached(
                    &hit_cache,
                    b"Alpha\0".as_ptr(),
                    ro_page.cast::<u64>(),
                    || None,
                ),
                FALSE
            );

            // Cache misses are cached too: first call returns None, second call never re-queries.
            let miss_cache: Mutex<Option<Option<Vec<u8>>>> = Mutex::new(None);
            let miss_calls = AtomicUsize::new(0);
            out = 0x9988_7766_5544_3322;
            assert_eq!(
                get_behavior_value_cached(&miss_cache, b"Alpha\0".as_ptr(), &mut out, || {
                    miss_calls.fetch_add(1, Ordering::Relaxed);
                    None
                }),
                FALSE
            );
            assert_eq!(out, 0x9988_7766_5544_3322);
            assert_eq!(miss_calls.load(Ordering::Relaxed), 1);

            assert_eq!(
                get_behavior_value_cached(&miss_cache, b"Alpha\0".as_ptr(), &mut out, || {
                    miss_calls.fetch_add(1, Ordering::Relaxed);
                    Some(b"Alpha=1".to_vec())
                }),
                FALSE
            );
            assert_eq!(out, 0x9988_7766_5544_3322);
            assert_eq!(miss_calls.load(Ordering::Relaxed), 1);

            // Missing file returns 0 from query_exe_file_size.
            assert_eq!(query_exe_file_size(br"C:\NoSuchDir_256\Missing.exe"), 0);

            // Direct exported entry point smoke test with reset guard.
            {
                let _reset = GlobalCacheReset;
                *BEHAVIOR_CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(Some(b"Smoke=-7".to_vec()));
                let mut v = 0u64;
                assert_eq!(GetBehaviorValue(b"Smoke\0".as_ptr(), &mut v), TRUE);
                assert_eq!(v, (-7i64) as u64);
                assert_eq!(GetBehaviorValue(std::ptr::null(), &mut v), FALSE);
                assert_eq!(v, (-7i64) as u64);
            }

            assert_ne!(
                VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                0
            );
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
            assert_ne!(
                VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                0
            );
            assert_ne!(VirtualFree(ro_page.cast(), 0, MEM_RELEASE), 0);
        }
    }
}
