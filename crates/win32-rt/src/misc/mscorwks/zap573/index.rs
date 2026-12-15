//! Bounded guest-registry reader for the .NET 2.0 `CNgenIndex` ZAP snapshot.
//!
//! Independently verified against retail AMD64 `mscorwks.dll`
//! (ImageBase `0x6427f330000`) and `mscorwks.pdb`:
//! - Root key (`CIndexMgr::OpenIndex`, RVA `0x209210`):
//!   `HKLM\Software\Microsoft\Fusion\NativeImagesIndex\v2.0.50727_64`
//!   (`L"%ws\%ws_64"` with `L"Software\Microsoft\Fusion\NativeImagesIndex"`
//!   and `v2.0.50727`).
//! - Snapshot header (`CNgenIndex::Init`, RVA `0x209320`;
//!   `CIndexMgr::GetDefaultProperties`, RVA `0x2443c8`):
//!   `LatestIndex` (`REG_DWORD`, 4 bytes) on `v2.0.50727_64`;
//!   `index%x` subkey directly under `v2.0.50727_64` with non-empty
//!   `NIUsageMask` (`REG_BINARY`), 1-based bit `idx - 1`
//!   (`byte = (idx - 1) >> 3`, `mask = 1 << ((idx - 1) & 7)`).
//! - Entry tree (`CIndexMgr::GetAllNIs`, RVA `0x576490`;
//!   `CIndexMgr::GetMatchingNIs`, RVA `0xfcf78` / cold `0x470f52`;
//!   `CNgenIndex::LoadAllNIEntries`, RVA `0x5ebb00`;
//!   `CNgenIndex::LoadNIEntries`, RVA `0x5ec840`;
//!   `CNgenIndex::LoadNIEntry`, RVA `0x1fba0c`):
//!   `NI` lives directly under the `v2.0.50727_64` root (NOT under `index%x`),
//!   at `NI\<hash1>\<hash2>\<idx>` in lowercase hex (`%x`).
//! - Simple-name bucket hash (`CAssemblyName::GetHash`, RVA `0x13f8e0` ->
//!   `HashString`, RVA `0x13d040`):
//!   UTF-16 code units with ASCII-only `A..=Z` -> `a..=z`,
//!   `h = h.wrapping_mul(0x1003f).wrapping_add(u)`, reduced by unsigned
//!   remainder `% 0x7fff_ffff`.
//! - Entry fields (`CIndexMgr::LoadNIEntry`, RVA `0x1d55d0`, flags `0x2d`):
//!   required `DisplayName` (`REG_SZ`, non-empty), `ConfigMask` (`REG_DWORD`,
//!   4 bytes), `ConfigString` (`REG_SZ`), and `MVID` (`REG_BINARY`, 16 bytes).
//!
//! No file I/O (the parent holds the pinned `index%x.dat` sentinel) and no
//! host registry access. `entries()` reads the entire snapshot atomically under
//! a single private `with_machine_registry` lock without opening guest handles
//! or using `unsafe`, and rejects `HKLM\Software\Microsoft\Fusion\CacheLocation`
//! overrides with `E_NOTIMPL`.

use crate::advapi32::{registry_dword, with_machine_registry, RegistryRead};
use crate::types::{err, E_NOTIMPL, E_OUTOFMEMORY};

const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;

/// Verified `CNgenIndex` / `CIndexMgr` corruption HRESULT (`0x80131046`).
const FUSION_E_INDEX_CORRUPTION: i32 = 0x8013_1046u32 as i32;

const FUSION_ROOT: &str = r"Software\Microsoft\Fusion";
const INDEX_ROOT: &str = r"Software\Microsoft\Fusion\NativeImagesIndex\v2.0.50727_64";
const HASH_MULT: u32 = 0x1003f;
const HASH_MODULO: u32 = 0x7fff_ffff;

const MAX_USAGE_MASK_BYTES: usize = 8192;
const MAX_STRING_WCHARS: usize = 4096;
const MAX_HASH1_KEYS: usize = 4096;
const MAX_HASH2_KEYS: usize = 256;
const MAX_IDX_KEYS: usize = 64;
const MAX_TOTAL_ENUM_KEYS: usize = 16_384;
const MAX_ENTRIES: usize = 4096;
const MAX_TOTAL_STRING_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub display: String,
    pub config_mask: u32,
    pub config: String,
    pub mvid: [u8; 16],
}

fn hr(code: u32) -> i32 {
    if (code as i32) <= 0 {
        code as i32
    } else {
        (0x8007_0000 | (code & 0xffff)) as i32
    }
}

/// Read `LatestIndex` (`REG_DWORD`) from `v2.0.50727_64` without allocating a
/// guest registry handle. Returns `Ok(None)` if the root key or value is absent.
pub(super) fn latest() -> Result<Option<u32>, i32> {
    match registry_dword(true, INDEX_ROOT, "LatestIndex") {
        Ok(value) => Ok(value),
        Err(err::ERROR_INVALID_DATA) => Err(FUSION_E_INDEX_CORRUPTION),
        Err(code) => Err(hr(code)),
    }
}

fn read_dword(view: &RegistryRead<'_>, sub: &str, field: &str) -> Result<Option<u32>, i32> {
    let Some((ty, data)) = view.value(sub, field) else {
        return Ok(None);
    };
    if ty != REG_DWORD || data.len() != 4 {
        return Err(FUSION_E_INDEX_CORRUPTION);
    }
    Ok(Some(u32::from_le_bytes([
        data[0], data[1], data[2], data[3],
    ])))
}

fn ensure_latest(view: &RegistryRead<'_>, expected: u32) -> Result<(), i32> {
    if read_dword(view, INDEX_ROOT, "LatestIndex")? == Some(expected) {
        Ok(())
    } else {
        Err(FUSION_E_INDEX_CORRUPTION)
    }
}

/// `CAssemblyName::GetHash(pName, 0, 0x7fffffff)` (`0x13f8e0`) ->
/// `HashString(szName, 0, 0, FALSE)` (`0x13d040`).
fn hash_simple_name(name: &str) -> u32 {
    let mut hash = 0u32;
    for unit in name.encode_utf16() {
        let folded = if (0x0041..=0x005a).contains(&unit) {
            unit + 0x20
        } else {
            unit
        };
        hash = hash.wrapping_mul(HASH_MULT).wrapping_add(folded as u32);
    }
    hash % HASH_MODULO
}

fn usage_mask_active(mask: &[u8], idx: u32) -> bool {
    let Some(bit) = idx.checked_sub(1) else {
        return false;
    };
    let byte_idx = (bit >> 3) as usize;
    mask.get(byte_idx)
        .is_some_and(|&byte| (byte & (1u8 << (bit & 7))) != 0)
}

fn parse_hex_id(name: &str) -> Option<u32> {
    if name.is_empty() || name.len() > 8 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if name.len() > 1 && name.as_bytes()[0] == b'0' {
        return None;
    }
    u32::from_str_radix(name, 16).ok()
}

fn read_usage_mask<'a>(view: &'a RegistryRead<'_>, index: u32) -> Result<&'a [u8], i32> {
    let sub = format!(r"{INDEX_ROOT}\index{index:x}");
    let Some((ty, data)) = view.value(&sub, "NIUsageMask") else {
        return Err(FUSION_E_INDEX_CORRUPTION);
    };
    if ty != REG_BINARY || data.is_empty() {
        return Err(FUSION_E_INDEX_CORRUPTION);
    }
    if data.len() > MAX_USAGE_MASK_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    Ok(data)
}

fn read_sz_capped(
    view: &RegistryRead<'_>,
    sub: &str,
    field: &str,
    allow_empty: bool,
) -> Result<String, i32> {
    let Some((ty, data)) = view.value(sub, field) else {
        return Err(FUSION_E_INDEX_CORRUPTION);
    };
    if ty != REG_SZ {
        return Err(FUSION_E_INDEX_CORRUPTION);
    }
    let max_bytes = (MAX_STRING_WCHARS + 1) * 2;
    if data.len() > max_bytes {
        return Err(E_OUTOFMEMORY);
    }
    if (data.len() & 1) != 0 || !data.ends_with(&[0, 0]) {
        return Err(FUSION_E_INDEX_CORRUPTION);
    }
    let mut text = String::new();
    let mut wchars = 0usize;
    for decoded in char::decode_utf16(
        data[..data.len() - 2]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
    ) {
        let ch = decoded.map_err(|_| FUSION_E_INDEX_CORRUPTION)?;
        if ch == '\0' {
            return Err(FUSION_E_INDEX_CORRUPTION);
        }
        wchars += ch.len_utf16();
        if wchars > MAX_STRING_WCHARS {
            return Err(E_OUTOFMEMORY);
        }
        text.push(ch);
    }
    if !allow_empty && text.is_empty() {
        return Err(FUSION_E_INDEX_CORRUPTION);
    }
    Ok(text)
}

fn read_mvid(view: &RegistryRead<'_>, sub: &str) -> Result<[u8; 16], i32> {
    let Some((ty, data)) = view.value(sub, "MVID") else {
        return Err(FUSION_E_INDEX_CORRUPTION);
    };
    if ty != REG_BINARY {
        return Err(FUSION_E_INDEX_CORRUPTION);
    }
    data.try_into().map_err(|_| FUSION_E_INDEX_CORRUPTION)
}

fn read_entry(view: &RegistryRead<'_>, hash2_sub: &str, idx: u32) -> Result<Entry, i32> {
    let sub = format!(r"{hash2_sub}\{idx:x}");
    let display = read_sz_capped(view, &sub, "DisplayName", false)?;
    let config_mask = read_dword(view, &sub, "ConfigMask")?.ok_or(FUSION_E_INDEX_CORRUPTION)?;
    let config = read_sz_capped(view, &sub, "ConfigString", true)?;
    let mvid = read_mvid(view, &sub)?;
    Ok(Entry {
        display,
        config_mask,
        config,
        mvid,
    })
}

fn enum_hex_subkeys(
    view: &RegistryRead<'_>,
    sub: &str,
    cap: usize,
    budget: &mut usize,
) -> Result<Vec<u32>, i32> {
    let limit = cap.min(*budget);
    let children = view.children(sub, limit).map_err(|code| match code {
        err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => E_OUTOFMEMORY,
        other => hr(other),
    })?;
    *budget -= children.len();
    Ok(children
        .into_iter()
        .filter_map(|name| parse_hex_id(&name))
        .collect())
}

fn collect_hash1_bucket(
    view: &RegistryRead<'_>,
    hash1: u32,
    mask: &[u8],
    budget: &mut usize,
    string_bytes: &mut usize,
    out: &mut Vec<Entry>,
) -> Result<(), i32> {
    let hash1_sub = format!(r"{INDEX_ROOT}\NI\{hash1:x}");
    for hash2 in enum_hex_subkeys(view, &hash1_sub, MAX_HASH2_KEYS, budget)? {
        let hash2_sub = format!(r"{hash1_sub}\{hash2:x}");
        for idx in enum_hex_subkeys(view, &hash2_sub, MAX_IDX_KEYS, budget)? {
            if !usage_mask_active(mask, idx) {
                continue;
            }
            if out.len() >= MAX_ENTRIES {
                return Err(E_OUTOFMEMORY);
            }
            let entry = read_entry(view, &hash2_sub, idx)?;
            let added = entry.display.len().saturating_add(entry.config.len());
            *string_bytes = string_bytes
                .checked_add(added)
                .filter(|&total| total <= MAX_TOTAL_STRING_BYTES)
                .ok_or(E_OUTOFMEMORY)?;
            out.push(entry);
        }
    }
    Ok(())
}

fn read_snapshot(
    view: &RegistryRead<'_>,
    index: u32,
    simple_name: Option<&str>,
) -> Result<Vec<Entry>, i32> {
    if view.value(FUSION_ROOT, "CacheLocation").is_some() {
        return Err(E_NOTIMPL);
    }
    ensure_latest(view, index)?;
    let mask = read_usage_mask(view, index)?;
    let mut budget = MAX_TOTAL_ENUM_KEYS;
    let mut string_bytes = 0usize;
    let mut out = Vec::new();

    if let Some(name) = simple_name {
        let hash1 = hash_simple_name(name);
        collect_hash1_bucket(view, hash1, mask, &mut budget, &mut string_bytes, &mut out)?;
    } else {
        for hash1 in enum_hex_subkeys(
            view,
            &format!(r"{INDEX_ROOT}\NI"),
            MAX_HASH1_KEYS,
            &mut budget,
        )? {
            collect_hash1_bucket(view, hash1, mask, &mut budget, &mut string_bytes, &mut out)?;
        }
    }

    Ok(out)
}

/// Read active `NI` entries for `index` from the guest registry under a single
/// private registry snapshot, optionally narrowed to the `NI\<hash1>` bucket
/// for `simple_name`.
pub(super) fn entries(index: u32, simple_name: Option<&str>) -> Result<Vec<Entry>, i32> {
    with_machine_registry(|view| read_snapshot(view, index, simple_name)).map_err(hr)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOverridePredefKey,
        RegSetValueExW,
    };
    use crate::strings::to_wide_z;
    use crate::types::HANDLE;
    use std::ptr::null_mut;
    use std::sync::{Mutex, MutexGuard};

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000f_003f;
    const REG_EXPAND_SZ: u32 = 2;

    struct KeyGuard(HANDLE);

    impl Drop for KeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct SandboxHive {
        _guard: MutexGuard<'static, ()>,
        root_sub: String,
        handle: HANDLE,
    }

    impl SandboxHive {
        fn new(name: &str) -> Self {
            let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root_sub = format!(r"Software\TestZap573Index_{name}");
            let sub_w = to_wide_z(&root_sub);
            unsafe {
                let _ = RegDeleteTreeW(HKCU, sub_w.as_ptr());
                let mut handle = null_mut();
                assert_eq!(
                    RegCreateKeyExW(
                        HKCU,
                        sub_w.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        &mut handle,
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(RegOverridePredefKey(HKLM, handle), err::ERROR_SUCCESS);
                Self {
                    _guard: guard,
                    root_sub,
                    handle,
                }
            }
        }

        fn create_key(&self, sub: &str) -> HANDLE {
            let sub_w = to_wide_z(sub);
            let mut key = null_mut();
            unsafe {
                assert_eq!(
                    RegCreateKeyExW(
                        HKLM,
                        sub_w.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        &mut key,
                        null_mut(),
                    ),
                    err::ERROR_SUCCESS
                );
            }
            key
        }

        fn set_raw(&self, sub: &str, name: &str, ty: u32, data: &[u8]) {
            let key = KeyGuard(self.create_key(sub));
            let name_w = to_wide_z(name);
            unsafe {
                assert_eq!(
                    RegSetValueExW(
                        key.0,
                        name_w.as_ptr(),
                        0,
                        ty,
                        data.as_ptr(),
                        data.len() as u32,
                    ),
                    err::ERROR_SUCCESS
                );
            }
        }

        fn set_dword(&self, sub: &str, name: &str, value: u32) {
            self.set_raw(sub, name, REG_DWORD, &value.to_le_bytes());
        }

        fn set_binary(&self, sub: &str, name: &str, bytes: &[u8]) {
            self.set_raw(sub, name, REG_BINARY, bytes);
        }

        fn set_sz(&self, sub: &str, name: &str, text: &str) {
            let bytes: Vec<u8> = to_wide_z(text)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            self.set_raw(sub, name, REG_SZ, &bytes);
        }

        fn write_ni_entry(&self, hash1: u32, hash2: u32, idx: &str, entry: &Entry) {
            let sub = format!(r"{INDEX_ROOT}\NI\{hash1:x}\{hash2:x}\{idx}");
            self.set_sz(&sub, "DisplayName", &entry.display);
            self.set_dword(&sub, "ConfigMask", entry.config_mask);
            self.set_sz(&sub, "ConfigString", &entry.config);
            self.set_binary(&sub, "MVID", &entry.mvid);
        }
    }

    impl Drop for SandboxHive {
        fn drop(&mut self) {
            let sub_w = to_wide_z(&self.root_sub);
            unsafe {
                let _ = RegOverridePredefKey(HKLM, null_mut());
                let _ = RegCloseKey(self.handle);
                let _ = RegDeleteTreeW(HKCU, sub_w.as_ptr());
            }
        }
    }

    #[test]
    fn hash_simple_name_matches_mscorwks_vectors() {
        // High-bit-set raw hash 0x981938c5 proves unsigned % 0x7fffffff
        // (0x181938c6), not bitwise & 0x7fffffff (0x181938c5).
        assert_eq!(hash_simple_name("mscorlib"), 0x1819_38c6);
        assert_eq!(hash_simple_name("MSCORLIB"), 0x1819_38c6);
        assert_eq!(hash_simple_name("System"), 0x30bc_7c4f);
        assert_eq!(hash_simple_name("SYSTEM"), 0x30bc_7c4f);
        assert_eq!(hash_simple_name("System.Core"), 0x7ac7_27df);
        assert_eq!(hash_simple_name("Sample"), 0x3979_736b);
        assert_eq!(hash_simple_name(""), 0);
        // HashString only folds ASCII 'A'..='Z'; non-ASCII 'Ä' != 'ä'.
        assert_eq!(hash_simple_name("Äbc"), 0x60e5_f745);
        assert_eq!(hash_simple_name("äbc"), 0x70a7_e765);
    }

    #[test]
    fn usage_mask_and_hex_id_helpers() {
        assert!(!usage_mask_active(&[], 0));
        assert!(!usage_mask_active(&[], 1));
        let mask = [0b1000_0001u8, 0b0000_0010u8];
        assert!(!usage_mask_active(&mask, 0));
        assert!(usage_mask_active(&mask, 1));
        assert!(!usage_mask_active(&mask, 2));
        assert!(usage_mask_active(&mask, 8));
        assert!(!usage_mask_active(&mask, 9));
        assert!(usage_mask_active(&mask, 10));
        assert!(!usage_mask_active(&mask, 16));
        assert!(!usage_mask_active(&mask, 17));

        assert_eq!(parse_hex_id("0"), Some(0));
        assert_eq!(parse_hex_id("1"), Some(1));
        assert_eq!(parse_hex_id("a"), Some(0xa));
        assert_eq!(parse_hex_id("A"), Some(0xa));
        assert_eq!(parse_hex_id("181938c6"), Some(0x1819_38c6));
        assert_eq!(parse_hex_id("ffffffff"), Some(u32::MAX));
        for bad in ["", "00", "01", "0a", "100000000", "0x1", "1z", "-1", " 1"] {
            assert_eq!(parse_hex_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn latest_handles_missing_valid_and_corrupt_values() {
        let hive = SandboxHive::new("latest");
        assert_eq!(latest(), Ok(None));

        let _k = KeyGuard(hive.create_key(INDEX_ROOT));
        assert_eq!(latest(), Ok(None));

        hive.set_dword(INDEX_ROOT, "LatestIndex", 0x1a);
        assert_eq!(latest(), Ok(Some(0x1a)));

        hive.set_sz(INDEX_ROOT, "LatestIndex", "1a");
        assert_eq!(latest(), Err(FUSION_E_INDEX_CORRUPTION));

        hive.set_raw(INDEX_ROOT, "LatestIndex", REG_DWORD, &[1, 2]);
        assert_eq!(latest(), Err(FUSION_E_INDEX_CORRUPTION));
    }

    #[test]
    fn entries_reads_root_ni_layout_filters_usage_mask_and_simple_name() {
        let hive = SandboxHive::new("layout");
        hive.set_dword(INDEX_ROOT, "LatestIndex", 0x1a);
        // Active 1-based bits: idx 1 (byte 0 bit 0), idx 3 (byte 0 bit 2), idx 10 (byte 1 bit 1).
        hive.set_binary(
            &format!(r"{INDEX_ROOT}\index1a"),
            "NIUsageMask",
            &[0b0000_0101, 0b0000_0010],
        );

        let e_mscorlib_1 = Entry {
            display: "mscorlib,2.0.0.0,,b77a5c561934e089".to_owned(),
            config_mask: 0,
            config: String::new(),
            mvid: [0x11; 16],
        };
        let e_mscorlib_a = Entry {
            display: "mscorlib,2.0.0.0,,b77a5c561934e089".to_owned(),
            config_mask: 0x02,
            config: "Debug".to_owned(),
            mvid: [0xaa; 16],
        };
        let e_system_3 = Entry {
            display: "System,2.0.0.0,,b77a5c561934e089".to_owned(),
            config_mask: 0x10,
            config: "Profile".to_owned(),
            mvid: [0x33; 16],
        };

        let h_mscorlib = hash_simple_name("mscorlib");
        let h_system = hash_simple_name("System");
        hive.write_ni_entry(h_mscorlib, 0x1111, "1", &e_mscorlib_1);
        hive.write_ni_entry(h_mscorlib, 0x4444, "A", &e_mscorlib_a);
        hive.write_ni_entry(h_system, 0x3333, "3", &e_system_3);

        // Inactive entry (idx 2, bit 1 clear) with missing values must be ignored.
        let _inactive =
            KeyGuard(hive.create_key(&format!(r"{INDEX_ROOT}\NI\{h_mscorlib:x}\2222\2")));
        // Non-canonical and oversized subkeys under NI must be skipped safely.
        let _junk1 = KeyGuard(hive.create_key(&format!(r"{INDEX_ROOT}\NI\nothex\1\1")));
        let _junk2 = KeyGuard(hive.create_key(&format!(r"{INDEX_ROOT}\NI\01\1\1")));
        let _junk3 =
            KeyGuard(hive.create_key(&format!(r"{INDEX_ROOT}\NI\oversized_non_hex_subkey\1\1")));
        // Decoy under index1a\NI must NOT be read (NI is rooted under v2.0.50727_64).
        let decoy = format!(r"{INDEX_ROOT}\index1a\NI\{h_system:x}\9999\1");
        hive.set_sz(&decoy, "DisplayName", "Decoy,1.0.0.0,,");
        hive.set_dword(&decoy, "ConfigMask", 0);
        hive.set_sz(&decoy, "ConfigString", "");
        hive.set_binary(&decoy, "MVID", &[0x99; 16]);

        let all = entries(0x1a, None).unwrap();
        assert_eq!(
            all,
            vec![
                e_mscorlib_1.clone(),
                e_mscorlib_a.clone(),
                e_system_3.clone()
            ]
        );

        let mscorlib_only = entries(0x1a, Some("MSCORLIB")).unwrap();
        assert_eq!(mscorlib_only, vec![e_mscorlib_1, e_mscorlib_a]);

        let system_only = entries(0x1a, Some("system")).unwrap();
        assert_eq!(system_only, vec![e_system_3]);

        assert_eq!(entries(0x1a, Some("Absent.Assembly")), Ok(Vec::new()));
    }

    #[test]
    fn entries_rechecks_latest_and_rejects_missing_or_corrupt_snapshot() {
        let hive = SandboxHive::new("snapshot");
        assert_eq!(entries(1, None), Err(FUSION_E_INDEX_CORRUPTION));

        hive.set_dword(INDEX_ROOT, "LatestIndex", 2);
        // Mismatched index vs LatestIndex fails immediately.
        assert_eq!(entries(1, None), Err(FUSION_E_INDEX_CORRUPTION));
        // Missing index2 subkey fails with corruption.
        assert_eq!(entries(2, None), Err(FUSION_E_INDEX_CORRUPTION));

        let idx_sub = format!(r"{INDEX_ROOT}\index2");
        let _idx_key = KeyGuard(hive.create_key(&idx_sub));
        assert_eq!(entries(2, None), Err(FUSION_E_INDEX_CORRUPTION));

        hive.set_binary(&idx_sub, "NIUsageMask", &[]);
        assert_eq!(entries(2, None), Err(FUSION_E_INDEX_CORRUPTION));

        hive.set_dword(&idx_sub, "NIUsageMask", 1);
        assert_eq!(entries(2, None), Err(FUSION_E_INDEX_CORRUPTION));

        // Valid mask with absent NI root returns an empty list.
        hive.set_binary(&idx_sub, "NIUsageMask", &[0x01]);
        assert_eq!(entries(2, None), Ok(Vec::new()));
    }

    #[test]
    fn entries_rejects_corrupt_active_entry_fields() {
        let hive = SandboxHive::new("corrupt_fields");
        hive.set_dword(INDEX_ROOT, "LatestIndex", 1);
        hive.set_binary(&format!(r"{INDEX_ROOT}\index1"), "NIUsageMask", &[0x01]);

        let h = hash_simple_name("Sample");
        let sub = format!(r"{INDEX_ROOT}\NI\{h:x}\1\1");
        let valid = Entry {
            display: "Sample,1.0.0.0,,".to_owned(),
            config_mask: 7,
            config: "Cfg".to_owned(),
            mvid: [0x42; 16],
        };
        let reset = || {
            let sub_w = to_wide_z(&sub);
            unsafe {
                let _ = RegDeleteTreeW(HKLM, sub_w.as_ptr());
            }
            hive.write_ni_entry(h, 1, "1", &valid);
        };

        // Empty DisplayName.
        reset();
        hive.set_sz(&sub, "DisplayName", "");
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));

        // REG_EXPAND_SZ must not pass as REG_SZ.
        reset();
        let expand_bytes: Vec<u8> = to_wide_z("Sample,1.0.0.0,,")
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        hive.set_raw(&sub, "DisplayName", REG_EXPAND_SZ, &expand_bytes);
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));
        for bad in [
            &expand_bytes[..expand_bytes.len() - 2],
            &[65, 0, 0, 0, 66, 0, 0, 0],
        ] {
            hive.set_raw(&sub, "DisplayName", REG_SZ, bad);
            assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));
        }

        // Bad ConfigMask length / type.
        reset();
        hive.set_raw(&sub, "ConfigMask", REG_DWORD, &[1, 2]);
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));

        // Bad ConfigString type.
        reset();
        hive.set_dword(&sub, "ConfigString", 0);
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));

        // Short / long / wrong-type MVID.
        reset();
        hive.set_binary(&sub, "MVID", &[0x42; 15]);
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));
        reset();
        hive.set_binary(&sub, "MVID", &[0x42; 17]);
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));
        reset();
        hive.set_dword(&sub, "MVID", 0x42);
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));

        // Missing required value on an active key.
        let sub_w = to_wide_z(&sub);
        unsafe {
            let _ = RegDeleteTreeW(HKLM, sub_w.as_ptr());
        }
        hive.set_sz(&sub, "DisplayName", &valid.display);
        hive.set_dword(&sub, "ConfigMask", valid.config_mask);
        hive.set_sz(&sub, "ConfigString", &valid.config);
        assert_eq!(entries(1, Some("Sample")), Err(FUSION_E_INDEX_CORRUPTION));

        // Valid entry succeeds.
        reset();
        assert_eq!(entries(1, Some("Sample")), Ok(vec![valid]));
    }

    #[test]
    fn entries_enforces_size_and_enumeration_caps() {
        let hive = SandboxHive::new("caps");
        hive.set_dword(INDEX_ROOT, "LatestIndex", 1);

        // Oversized NIUsageMask.
        let oversized_mask = vec![0xffu8; MAX_USAGE_MASK_BYTES + 1];
        hive.set_binary(
            &format!(r"{INDEX_ROOT}\index1"),
            "NIUsageMask",
            &oversized_mask,
        );
        assert_eq!(entries(1, None), Err(E_OUTOFMEMORY));

        // Oversized DisplayName.
        hive.set_binary(&format!(r"{INDEX_ROOT}\index1"), "NIUsageMask", &[0x01]);
        let h_big = hash_simple_name("Big");
        let big_entry = Entry {
            display: "A".repeat(MAX_STRING_WCHARS + 1),
            config_mask: 0,
            config: String::new(),
            mvid: [0x55; 16],
        };
        hive.write_ni_entry(h_big, 1, "1", &big_entry);
        assert_eq!(entries(1, Some("Big")), Err(E_OUTOFMEMORY));

        // Subkey enumeration cap on <idx> level.
        let h_many = hash_simple_name("ManyIdx");
        for i in 1..=(MAX_IDX_KEYS + 1) {
            let _k = KeyGuard(hive.create_key(&format!(r"{INDEX_ROOT}\NI\{h_many:x}\1\{i:x}")));
        }
        assert_eq!(entries(1, Some("ManyIdx")), Err(E_OUTOFMEMORY));
    }

    #[test]
    fn entries_rejects_fusion_cache_location_override() {
        let hive = SandboxHive::new("cache_location");
        hive.set_dword(INDEX_ROOT, "LatestIndex", 1);
        hive.set_binary(&format!(r"{INDEX_ROOT}\index1"), "NIUsageMask", &[0x01]);

        hive.set_sz(FUSION_ROOT, "CacheLocation", r"C:\CustomFusionCache");
        assert_eq!(entries(1, None), Err(E_NOTIMPL));
        assert_eq!(entries(1, Some("Sample")), Err(E_NOTIMPL));

        let key = KeyGuard(hive.create_key(FUSION_ROOT));
        let val_w = to_wide_z("CacheLocation");
        unsafe {
            assert_eq!(RegDeleteValueW(key.0, val_w.as_ptr()), err::ERROR_SUCCESS);
        }
        assert_eq!(entries(1, None), Ok(Vec::new()));
    }
}
