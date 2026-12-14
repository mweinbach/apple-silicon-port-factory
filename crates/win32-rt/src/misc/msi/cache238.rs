//! Guest-local `msi.dll` feature-state cache (`g_FeatureCache`) and
//! `MsiInvalidateFeatureCache` (ordinal `#191`) export replacing the Wine 12
//! stub row in `db/wine12_exports.tsv`.
//!
//! # Static factual ABI & behavioral evidence
//! Verified read-only via PE export tables, CodeView NB10/RSDS records, PDB
//! `S_PUB32` symbols, and `xcrun llvm-objdump -d --no-show-raw-insn` against
//! retail Microsoft `msi.dll` binaries (never loaded or executed):
//!
//! 1. **Windows Installer 2.0 (`msi.dll` `2.0.2600.2`, Jan 26 2002, x86)**:
//!    PE key `3C52820F1fd000`, ImageBase `0x770f0000`, SHA-256
//!    `415b437648e241b61ab8073b6eaeb5b275f6e42b5ba27a22939633e6c0c18091`:
//!    - `MsiInvalidateFeatureCache` (ord `#191`, RVA `0x7d621`, `0x7716d621`):
//!      `VOID WINAPI MsiInvalidateFeatureCache(VOID)` (0 stack args, `ret`).
//!      Loads `ecx = &g_FeatureCache` (`0x77233d84`) and tail-jumps to
//!      `CFeatureCache::Invalidate` (`0x771f8e7e`).
//!    - `CFeatureCache::Invalidate` (`0x771f8e7e`): optionally logs
//!      `"FEATURECACHE: Entering Invalidate"`, initializes/acquires the cache
//!      semaphore (`0x14(%esi)`), resets the `0x1000`-byte (`4096`-byte)
//!      ring buffer (`start = 0x7723aed8`, `end = 0x7723bed8`, `head = tail =
//!      start`, zeroing header/hash words at `0x771f8dec`), releases the
//!      semaphore, and returns `VOID`.
//!    - Shared config-change counter (`0x7723bed8`, named
//!      `Global\_MsiFeatureCacheCount` at `0x77118884` / `0x77107070`):
//!      checked via `0x771c7081` on every `Lookup` (`0x771f8ed8`) and `Store`
//!      (`0x771f8fed`); a generation mismatch invalidates `g_FeatureCache`
//!      before serving or inserting entries.
//!    - Record byte charge (`0x771f90c9`): `0x4a + 2 * feature_utf16_len`
//!      (`8`-byte header + `64`-byte packed product UTF-16 + `2 * (len + 1)`
//!      NUL-terminated feature UTF-16), FIFO-evicting oldest entries from
//!      `head` when free space in the `4096`-byte ring is insufficient.
//!    - Genuine consumers in MSI 2.0: `QueryFeatureStatePackedW` (`0x7717f742`)
//!      and `QueryFeatureStatePackedA` (`0x7718179x`) — called by
//!      `MsiQueryFeatureState{A,W}`, `MsiUseFeature*`, `MsiProvideComponent*`,
//!      and `MsiProvideAssembly*` — consult `Lookup` (`0x771f8ed8`) and
//!      populate on miss via `Store` (`0x771f8fed`), skipping negative/error
//!      results (e.g. `0x7717fb73` `cmpl $-4`).
//!
//! 2. **Windows Installer 3.1 / 4.5 / 5.0 (x86 & x64 — zero ABI conflict)**:
//!    - XP x64 / Server 2003 SP1 MSI 3.1 (`42764D78449000`, SHA-256
//!      `78be8c5febcc11ee4ee040c9ccb6c7ac31648fc342c4ed2755bda69b22d1a64e`,
//!      RVA `0x1c7d60`) & MSI 3.1 x86 (`42764C852c6000`, SHA-256
//!      `13742a97d7b5910026f0c6cff9e36920a63e04cfb7f63a30ccd4ac92a1cc88eb`,
//!      RVA `0xc62df`): `8b c0 c3` (`mov eax, eax; ret`).
//!    - Server 2003 SP2 x64 MSI 4.5 (`483438AE50f000`, SHA-256
//!      `9de504bc74eb4a6a5b1dba5d4a64c25e50ba6fa08d2bf8b3d44920e466b5171c`,
//!      RVA `0x1b1b28`): `c2 00 00` (`retq $0x0`).
//!    - Windows 10 x64 `5.0.10240.18132` (`5C5A49E333e000`, SHA-256
//!      `04705d13b9d4fcad6b78730edb8b632698a5fa34f9dbcdd2b3682720b8552c6b`,
//!      PDB `419E62F727574E4DAD2947790D4346BE1`, RVA `0x12200`), Windows 10
//!      x86 `5.0.10240.18215` (`5CCBDEEC38a000`, RVA `0x97090`), Windows 11
//!      x64 `5.0.26100.712` (`BE3EDBA0342000`, RVA `0x127720`), Windows 11 x86
//!      `5.0.26100.712` (`AE0ECA092bb000`, RVA `0x89ff0`), Windows 11 x64
//!      `5.0.28000.1516` (`B251095B351000`, RVA `0x12d840`): `c2 00 00` /
//!      `c3`, ICF-folded with `void` methods (`_guard_check_icall_nop`,
//!      `CBaseElementEnumerator::Dispose`, `CMsiMemoryStream::Flush`).
//!    All versions agree on `VOID WINAPI MsiInvalidateFeatureCache(VOID)` with
//!    `LastError` preservation.
//!
//! # Live coherence & bounded guest-local ownership
//! - Entries live strictly in a private process-local bounded FIFO ring
//!   (`MAX_CACHE_BYTES = 4096`, `MAX_CACHE_ENTRIES = 64`), holding owned keys.
//! - Cache lock is a leaf lock (never held across registry I/O or `compute`).
//! - Mid-computation generation revalidation ensures concurrent invalidation,
//!   registry writes, `RegOverridePredefKey`, or offline-context switches
//!   cannot poison the cache with stale states.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Retail MSI 2.0 `g_FeatureCache` ring buffer span (`0x7723bed8 - 0x7723aed8`).
const MAX_CACHE_BYTES: usize = 4096;
/// Hard cap on simultaneously cached feature entries.
const MAX_CACHE_ENTRIES: usize = 64;
/// Fixed header + 32-char UTF-16 packed product + NUL overhead per retail MSI 2.0 (`0x4a`).
const ENTRY_BASE_BYTES: usize = 0x4a;

const HKEY_CLASSES_ROOT_LO: u32 = 0x8000_0000;
const HKEY_CURRENT_USER_LO: u32 = 0x8000_0001;
const HKEY_LOCAL_MACHINE_LO: u32 = 0x8000_0002;
const HKEY_USERS_LO: u32 = 0x8000_0003;

static MSI_REGISTRY_GENERATION: AtomicU64 = AtomicU64::new(1);
static MSI_CONFIG_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Eq, PartialEq)]
struct CacheKey {
    context: u32,
    sid: String,
    product: String,
    feature: String,
}

struct CacheEntry {
    key: CacheKey,
    state: INSTALLSTATE,
    byte_charge: usize,
}

struct FeatureCache {
    entries: VecDeque<CacheEntry>,
    used_bytes: usize,
    reg_gen: u64,
    cfg_gen: u64,
}

impl FeatureCache {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            used_bytes: 0,
            reg_gen: msi_registry_generation(),
            cfg_gen: msi_config_generation(),
        }
    }

    fn clear_entries(&mut self) {
        self.entries.clear();
        self.used_bytes = 0;
    }

    fn sync_generations(&mut self, reg_gen: u64, cfg_gen: u64) {
        if self.reg_gen != reg_gen || self.cfg_gen != cfg_gen {
            self.clear_entries();
            self.reg_gen = reg_gen;
            self.cfg_gen = cfg_gen;
        }
    }

    fn lookup(&mut self, key: &CacheKey, reg_gen: u64, cfg_gen: u64) -> Option<INSTALLSTATE> {
        self.sync_generations(reg_gen, cfg_gen);
        self.entries
            .iter()
            .rev()
            .find(|e| e.key == *key)
            .map(|e| e.state)
    }

    fn insert(
        &mut self,
        key: CacheKey,
        state: INSTALLSTATE,
        byte_charge: usize,
        reg_gen: u64,
        cfg_gen: u64,
    ) {
        if byte_charge > MAX_CACHE_BYTES {
            return;
        }
        self.sync_generations(reg_gen, cfg_gen);

        if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
            if let Some(removed) = self.entries.remove(pos) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.byte_charge);
            }
        }

        while (self.used_bytes.saturating_add(byte_charge) > MAX_CACHE_BYTES
            || self.entries.len() >= MAX_CACHE_ENTRIES)
            && !self.entries.is_empty()
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.used_bytes = self.used_bytes.saturating_sub(evicted.byte_charge);
            }
        }

        self.used_bytes = self.used_bytes.saturating_add(byte_charge);
        self.entries.push_back(CacheEntry {
            key,
            state,
            byte_charge,
        });
    }
}

fn feature_cache() -> &'static Mutex<FeatureCache> {
    static CACHE: OnceLock<Mutex<FeatureCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(FeatureCache::new()))
}

fn entry_byte_charge(feature: &str) -> usize {
    let utf16_units = feature.encode_utf16().count();
    ENTRY_BASE_BYTES.saturating_add(utf16_units.saturating_mul(2))
}

fn is_cacheable_state(state: INSTALLSTATE) -> bool {
    matches!(
        state,
        INSTALLSTATE_ADVERTISED
            | INSTALLSTATE_ABSENT
            | INSTALLSTATE_LOCAL
            | INSTALLSTATE_SOURCE
            | INSTALLSTATE_DEFAULT
    )
}

/// Current guest MSI registry generation counter.
pub(in crate::misc::msi) fn msi_registry_generation() -> u64 {
    MSI_REGISTRY_GENERATION.load(Ordering::Acquire)
}

/// Current guest MSI configuration / invalidation generation counter.
pub(in crate::misc::msi) fn msi_config_generation() -> u64 {
    MSI_CONFIG_GENERATION.load(Ordering::Acquire)
}

/// Offline hives and root overrides can put Installer data under any key.
/// A rename or subtree deletion may report only its parent. Use one atomic
/// increment per write rather than guessing which paths affect this cache.
pub(crate) fn note_msi_registry_write() {
    MSI_REGISTRY_GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Advance the guest MSI registry generation counter when `HKCR`, `HKCU`,
/// `HKLM`, or `HKU` is remapped or restored via `RegOverridePredefKey`.
pub(crate) fn note_msi_registry_override(root: HANDLE) {
    let raw = root as usize;
    let hi = raw >> 32;
    let lo = raw as u32;
    if (hi == 0 || hi == 0xFFFF_FFFF)
        && matches!(
            lo,
            HKEY_CLASSES_ROOT_LO | HKEY_CURRENT_USER_LO | HKEY_LOCAL_MACHINE_LO | HKEY_USERS_LO
        )
    {
        MSI_REGISTRY_GENERATION.fetch_add(1, Ordering::AcqRel);
    }
}

/// Invalidate all cached feature states and advance the MSI configuration
/// generation counter (invoked by `MsiInvalidateFeatureCache`, offline
/// servicing context switches, and `MsiDeleteUserData` teardown commits).
pub(in crate::misc::msi) fn note_msi_config_change() {
    let mut cache = feature_cache().lock().unwrap_or_else(|e| e.into_inner());
    let cfg_gen = MSI_CONFIG_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    let reg_gen = msi_registry_generation();
    cache.clear_entries();
    cache.reg_gen = reg_gen;
    cache.cfg_gen = cfg_gen;
}

/// Look up `(context, sid, packed_product, feature)` in the bounded guest-local
/// feature-state cache, computing on miss outside the cache lock and
/// revalidating generations before storing.
pub(in crate::misc::msi) fn cached_feature_state<F>(
    context: u32,
    sid: &str,
    packed_product: &str,
    feature: &str,
    compute: F,
) -> Result<INSTALLSTATE, u32>
where
    F: FnOnce() -> Result<INSTALLSTATE, u32>,
{
    let charge = entry_byte_charge(feature);
    if charge > MAX_CACHE_BYTES {
        return compute();
    }

    let key = CacheKey {
        context,
        sid: sid.to_ascii_uppercase(),
        product: packed_product.to_ascii_uppercase(),
        // Match the guest registry's value-name comparison exactly.
        feature: feature.to_ascii_lowercase(),
    };

    let (reg_gen, cfg_gen) = {
        let mut cache = feature_cache().lock().unwrap_or_else(|e| e.into_inner());
        let reg_gen = msi_registry_generation();
        let cfg_gen = msi_config_generation();
        if let Some(hit) = cache.lookup(&key, reg_gen, cfg_gen) {
            return Ok(hit);
        }
        (reg_gen, cfg_gen)
    };

    let result = compute()?;
    if is_cacheable_state(result)
        && msi_registry_generation() == reg_gen
        && msi_config_generation() == cfg_gen
    {
        let mut cache = feature_cache().lock().unwrap_or_else(|e| e.into_inner());
        if msi_registry_generation() == reg_gen && msi_config_generation() == cfg_gen {
            cache.insert(key, result, charge, reg_gen, cfg_gen);
        }
    }
    Ok(result)
}

/// `VOID WINAPI MsiInvalidateFeatureCache(VOID)` (retail `msi.dll` ord `#191`).
///
/// Clears the process-local bounded feature-state cache and advances the MSI
/// feature-cache generation so subsequent feature queries (`MsiQueryFeatureState*`,
/// `MsiUseFeature*`, `MsiQueryFeatureStateFromDescriptor*`) recompute live state
/// from guest MSI registration. Preserves `LastError`.
pub unsafe extern "win64" fn MsiInvalidateFeatureCache() {
    note_msi_config_change();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW,
    };
    use crate::kernel32::process::{GetLastError, SetLastError};
    use std::cell::Cell;
    use std::ptr::{null, null_mut};

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000f_003f;
    const REG_SZ: u32 = 1;
    const MSI_B85: &[u8; 85] =
        b"!$%&'()*+,-.0123456789=?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_`abcdefghijklmnopqrstuvwxyz{}~";

    fn pack_guid(guid: &str) -> String {
        let mut digits = [0u8; 32];
        for (dst, ch) in digits
            .iter_mut()
            .zip(guid.bytes().filter(|b| b.is_ascii_hexdigit()))
        {
            *dst = ch.to_ascii_uppercase();
        }
        digits[..8].reverse();
        digits[8..12].reverse();
        digits[12..16].reverse();
        for pair in digits[16..].chunks_exact_mut(2) {
            pair.reverse();
        }
        String::from_utf8(digits.to_vec()).unwrap()
    }

    fn encode_b85_guid(guid: &str) -> String {
        let hex: Vec<u8> = guid.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
        assert_eq!(hex.len(), 32);
        let parse_byte = |i: usize| -> u8 {
            u8::from_str_radix(std::str::from_utf8(&hex[i * 2..i * 2 + 2]).unwrap(), 16).unwrap()
        };
        let mut bytes = [0u8; 16];
        // Data1 (u32 LE)
        bytes[0] = parse_byte(3);
        bytes[1] = parse_byte(2);
        bytes[2] = parse_byte(1);
        bytes[3] = parse_byte(0);
        // Data2 (u16 LE)
        bytes[4] = parse_byte(5);
        bytes[5] = parse_byte(4);
        // Data3 (u16 LE)
        bytes[6] = parse_byte(7);
        bytes[7] = parse_byte(6);
        // Data4 (8 raw bytes)
        for i in 8..16 {
            bytes[i] = parse_byte(i);
        }
        let mut out = String::with_capacity(20);
        for chunk in 0..4 {
            let mut v = u32::from_le_bytes([
                bytes[chunk * 4],
                bytes[chunk * 4 + 1],
                bytes[chunk * 4 + 2],
                bytes[chunk * 4 + 3],
            ]);
            for _ in 0..5 {
                out.push(MSI_B85[(v % 85) as usize] as char);
                v /= 85;
            }
        }
        out
    }

    struct ScopedRegKey {
        root: HANDLE,
        subkey: String,
    }

    impl ScopedRegKey {
        unsafe fn create_set(root: HANDLE, subkey: &str, value_name: &str, value: &str) -> Self {
            let mut hk: HANDLE = null_mut();
            let mut disp: u32 = 0;
            let rc = RegCreateKeyExW(
                root,
                to_wide_z(subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hk,
                &mut disp,
            );
            assert_eq!(rc, ERROR_SUCCESS, "RegCreateKeyExW({subkey})");
            let wide = to_wide_z(value);
            let rc = RegSetValueExW(
                hk,
                to_wide_z(value_name).as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr().cast::<u8>(),
                (wide.len() * 2) as u32,
            );
            assert_eq!(rc, ERROR_SUCCESS, "RegSetValueExW({subkey}\\{value_name})");
            assert_eq!(RegCloseKey(hk), ERROR_SUCCESS);
            Self {
                root,
                subkey: subkey.to_owned(),
            }
        }

        unsafe fn set(&self, value_name: &str, value: &str) {
            let mut hk: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    self.root,
                    to_wide_z(&self.subkey).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hk,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            let wide = to_wide_z(value);
            assert_eq!(
                RegSetValueExW(
                    hk,
                    to_wide_z(value_name).as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr().cast::<u8>(),
                    (wide.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hk), ERROR_SUCCESS);
        }
    }

    impl Drop for ScopedRegKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegDeleteTreeW(self.root, to_wide_z(&self.subkey).as_ptr());
            }
        }
    }

    fn cache_metrics() -> (usize, usize) {
        let cache = feature_cache().lock().unwrap_or_else(|e| e.into_inner());
        (cache.entries.len(), cache.used_bytes)
    }

    #[test]
    fn export_and_ordinal_191_resolve_without_wine_stub() {
        let by_name = crate::lookup("msi.dll", "MsiInvalidateFeatureCache")
            .expect("MsiInvalidateFeatureCache export");
        let by_ord = crate::lookup_ordinal("msi.dll", 191).expect("msi.dll ordinal #191");
        assert_eq!(by_name, MsiInvalidateFeatureCache as *const ());
        assert_eq!(by_ord, by_name);
        assert!(!crate::is_wine_stub(by_name));
    }

    #[test]
    fn invalidate_clears_cache_forces_recompute_and_preserves_lasterror() {
        unsafe {
            SetLastError(0x1357_2468);
            MsiInvalidateFeatureCache();
            assert_eq!(GetLastError(), 0x1357_2468);
        }
        assert_eq!(cache_metrics(), (0, 0));

        let calls = Cell::new(0u32);
        let prod = pack_guid("{8A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D}");
        let sid = "S-1-5-18";

        let s1 = cached_feature_state(4, sid, &prod, "CoreFeature", || {
            calls.set(calls.get() + 1);
            Ok(INSTALLSTATE_LOCAL)
        });
        assert_eq!(s1, Ok(INSTALLSTATE_LOCAL));
        assert_eq!(calls.get(), 1);
        assert_eq!(cache_metrics(), (1, entry_byte_charge("CoreFeature")));

        // Warm hit (case-insensitive feature lookup) must not invoke compute.
        let s2 = cached_feature_state(4, sid, &prod, "COREFEATURE", || {
            calls.set(calls.get() + 1);
            Ok(INSTALLSTATE_ABSENT)
        });
        assert_eq!(s2, Ok(INSTALLSTATE_LOCAL));
        assert_eq!(calls.get(), 1);

        // Explicit MsiInvalidateFeatureCache clears entries and preserves LastError.
        unsafe {
            SetLastError(0xDEAD_BEEF);
            MsiInvalidateFeatureCache();
            assert_eq!(GetLastError(), 0xDEAD_BEEF);
        }
        assert_eq!(cache_metrics(), (0, 0));

        // Subsequent query recomputes fresh state and repopulates cache.
        let s3 = cached_feature_state(4, sid, &prod, "CoreFeature", || {
            calls.set(calls.get() + 1);
            Ok(INSTALLSTATE_ABSENT)
        });
        assert_eq!(s3, Ok(INSTALLSTATE_ABSENT));
        assert_eq!(calls.get(), 2);
        assert_eq!(cache_metrics(), (1, entry_byte_charge("CoreFeature")));
    }

    #[test]
    fn mid_flight_invalidation_and_errors_do_not_poison_cache() {
        unsafe { MsiInvalidateFeatureCache() };
        let prod = pack_guid("{11223344-5566-4777-8888-99AABBCCDDEE}");

        // Callback / reentrant invalidation while compute is in-flight must not
        // poison the cache with potentially stale state.
        let calls = Cell::new(0u32);
        let res = cached_feature_state(4, "S-1-5-18", &prod, "InFlight", || {
            calls.set(calls.get() + 1);
            unsafe { MsiInvalidateFeatureCache() };
            Ok(INSTALLSTATE_LOCAL)
        });
        assert_eq!(res, Ok(INSTALLSTATE_LOCAL));
        assert_eq!(calls.get(), 1);
        assert_eq!(cache_metrics(), (0, 0));

        // Next call recomputes cleanly because the mid-flight result was not stored.
        let res2 = cached_feature_state(4, "S-1-5-18", &prod, "InFlight", || {
            calls.set(calls.get() + 1);
            Ok(INSTALLSTATE_SOURCE)
        });
        assert_eq!(res2, Ok(INSTALLSTATE_SOURCE));
        assert_eq!(calls.get(), 2);
        assert_eq!(cache_metrics().0, 1);

        // Error and non-positive states are never cached.
        let err = cached_feature_state(4, "S-1-5-18", &prod, "Missing", || {
            Err(ERROR_UNKNOWN_FEATURE)
        });
        assert_eq!(err, Err(ERROR_UNKNOWN_FEATURE));
        let neg =
            cached_feature_state(4, "S-1-5-18", &prod, "Unknown", || Ok(INSTALLSTATE_UNKNOWN));
        assert_eq!(neg, Ok(INSTALLSTATE_UNKNOWN));
        let sa = cached_feature_state(4, "S-1-5-18", &prod, "SrcAbsent", || {
            Ok(INSTALLSTATE_SOURCEABSENT)
        });
        assert_eq!(sa, Ok(INSTALLSTATE_SOURCEABSENT));
        assert_eq!(cache_metrics().0, 1);
    }

    #[test]
    fn bounded_ring_evicts_fifo_within_4096_bytes_and_64_entries() {
        unsafe { MsiInvalidateFeatureCache() };
        let prod = pack_guid("{22334455-6677-4888-9999-AABBCCDDEEFF}");

        // Fill with 80 distinct features -> bounded to <= 4096 bytes and <= 64 entries.
        for i in 0..80u32 {
            let feat = format!("Feature_{i:02}_BoundedRing");
            let r = cached_feature_state(4, "S-1-5-18", &prod, &feat, || Ok(INSTALLSTATE_LOCAL));
            assert_eq!(r, Ok(INSTALLSTATE_LOCAL));
            let (count, bytes) = cache_metrics();
            assert!(count <= MAX_CACHE_ENTRIES, "count={count}");
            assert!(bytes <= MAX_CACHE_BYTES, "bytes={bytes}");
        }

        // Oldest entry (Feature_00) was evicted; newest entry (Feature_79) is still cached.
        let mut oldest_recomputed = false;
        assert_eq!(
            cached_feature_state(4, "S-1-5-18", &prod, "Feature_00_BoundedRing", || {
                oldest_recomputed = true;
                Ok(INSTALLSTATE_ADVERTISED)
            }),
            Ok(INSTALLSTATE_ADVERTISED)
        );
        assert!(oldest_recomputed, "oldest entry must have been evicted");

        let mut newest_recomputed = false;
        assert_eq!(
            cached_feature_state(4, "S-1-5-18", &prod, "Feature_79_BoundedRing", || {
                newest_recomputed = true;
                Ok(INSTALLSTATE_ABSENT)
            }),
            Ok(INSTALLSTATE_LOCAL)
        );
        assert!(!newest_recomputed, "newest entry must still be cached");

        // Oversized feature name (> 4096 byte charge) bypasses cache without error.
        let huge = "X".repeat(2500);
        let mut huge_calls = 0u32;
        assert_eq!(
            cached_feature_state(4, "S-1-5-18", &prod, &huge, || {
                huge_calls += 1;
                Ok(INSTALLSTATE_LOCAL)
            }),
            Ok(INSTALLSTATE_LOCAL)
        );
        assert_eq!(huge_calls, 1);

        unsafe { MsiInvalidateFeatureCache() };
        assert_eq!(cache_metrics(), (0, 0));
    }

    #[test]
    fn registry_write_and_override_generation_coherence() {
        let g0 = msi_registry_generation();
        note_msi_registry_write();
        assert_eq!(msi_registry_generation(), g0 + 1);
        note_msi_registry_override(HKLM);
        assert_eq!(msi_registry_generation(), g0 + 2);

        note_msi_registry_override(HKCU);
        assert_eq!(msi_registry_generation(), g0 + 3);

        // Non-MSI root (HKEY_CURRENT_CONFIG = 0x8000_0005) does not churn MSI generation.
        note_msi_registry_override(0x8000_0005usize as HANDLE);
        assert_eq!(msi_registry_generation(), g0 + 3);
    }

    #[test]
    fn real_msi_consumers_integrate_with_feature_cache_and_invalidation() {
        let product = "{D9E8F7A6-B5C4-4321-9876-543210FEDCBA}";
        let component = "{A1B2C3D4-E5F6-4789-ABCD-EF0123456789}";
        let prod_key = pack_guid(product);
        let comp_key = pack_guid(component);
        let prod_b85 = encode_b85_guid(product);
        let comp_b85 = encode_b85_guid(component);

        let w_prod = to_wide_z(product);
        let w_feat = to_wide_z("Core");
        let a_prod = format!("{product}\0");
        let a_feat = b"Core\0";
        let desc_str = format!("{prod_b85}Core>{comp_b85}");
        let w_desc = to_wide_z(&desc_str);
        let a_desc = format!("{desc_str}\0");

        unsafe {
            MsiInvalidateFeatureCache();

            let cls_feat = ScopedRegKey::create_set(
                HKLM,
                &format!(r"Software\Classes\Installer\Features\{prod_key}"),
                "Core",
                "",
            );
            let _cls_prod = ScopedRegKey::create_set(
                HKLM,
                &format!(r"Software\Classes\Installer\Products\{prod_key}"),
                "ProductName",
                "Cache238Test",
            );
            let _ud_feat = ScopedRegKey::create_set(
                HKLM,
                &format!(
                    r"Software\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18\Products\{prod_key}\Features"
                ),
                "Core",
                &comp_b85,
            );
            let ud_comp = ScopedRegKey::create_set(
                HKLM,
                &format!(
                    r"Software\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18\Components\{comp_key}"
                ),
                &prod_key,
                r"C:\Cache238\core.dll",
            );

            // Consumer 1: MsiQueryFeatureStateW/A populates cache with INSTALLSTATE_LOCAL.
            assert_eq!(
                MsiQueryFeatureStateW(w_prod.as_ptr(), w_feat.as_ptr()),
                INSTALLSTATE_LOCAL
            );
            assert_eq!(
                MsiQueryFeatureStateA(a_prod.as_ptr(), a_feat.as_ptr()),
                INSTALLSTATE_LOCAL
            );
            assert!(cache_metrics().0 >= 1);

            // Consumer 2: MsiQueryFeatureStateExW with unaligned output pointer.
            let mut raw = [0xAAu8; 8];
            let unaligned_out = raw.as_mut_ptr().add(1).cast::<INSTALLSTATE>();
            assert_eq!(
                MsiQueryFeatureStateExW(w_prod.as_ptr(), null(), 4, w_feat.as_ptr(), unaligned_out),
                ERROR_SUCCESS
            );
            assert_eq!(unaligned_out.read_unaligned(), INSTALLSTATE_LOCAL);
            assert_eq!((raw[0], raw[5]), (0xAA, 0xAA));

            // Consumer 3: MsiQueryFeatureStateFromDescriptor{A,W}.
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorA(a_desc.as_ptr()),
                INSTALLSTATE_LOCAL
            );
            assert_eq!(
                MsiQueryFeatureStateFromDescriptorW(w_desc.as_ptr()),
                INSTALLSTATE_LOCAL
            );

            // Consumer 4: MsiUseFeatureW / MsiGetFeatureUsageW.
            assert_eq!(
                MsiUseFeatureW(w_prod.as_ptr(), w_feat.as_ptr()),
                INSTALLSTATE_LOCAL
            );
            let mut usage_count = 0u32;
            let mut usage_date = 0u16;
            assert_eq!(
                MsiGetFeatureUsageW(
                    w_prod.as_ptr(),
                    w_feat.as_ptr(),
                    &mut usage_count,
                    &mut usage_date
                ),
                ERROR_SUCCESS
            );
            assert!(usage_count >= 1);

            // Live registry state change (LOCAL -> SOURCE -> ABSENT) reflects immediately.
            ud_comp.set(&prod_key, r"01bin\core.dll");
            assert_eq!(
                MsiQueryFeatureStateW(w_prod.as_ptr(), w_feat.as_ptr()),
                INSTALLSTATE_SOURCE
            );

            cls_feat.set("Core", "\u{6}");
            assert_eq!(
                MsiQueryFeatureStateW(w_prod.as_ptr(), w_feat.as_ptr()),
                INSTALLSTATE_ABSENT
            );

            // Explicit MsiInvalidateFeatureCache clears cache and preserves LastError.
            SetLastError(0x2380_1910);
            MsiInvalidateFeatureCache();
            assert_eq!(GetLastError(), 0x2380_1910);
            assert_eq!(cache_metrics(), (0, 0));

            // Re-query after invalidation still reads live INSTALLSTATE_ABSENT.
            assert_eq!(
                MsiQueryFeatureStateW(w_prod.as_ptr(), w_feat.as_ptr()),
                INSTALLSTATE_ABSENT
            );

            // Per-user RegOverridePredefKey coherence check.
            let user_prod = "{E0F1A2B3-C4D5-4678-9ABC-DEF012345678}";
            let user_key = pack_guid(user_prod);
            let w_user_prod = to_wide_z(user_prod);
            let alt_root = r"Software\PortFactoryTest\Cache238Override";
            let _override_feat = ScopedRegKey::create_set(
                HKCU,
                &format!(r"{alt_root}\Software\Microsoft\Installer\Features\{user_key}"),
                "UserFeat",
                "",
            );
            let mut h_alt: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    to_wide_z(alt_root).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_alt,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            struct ScopedOverride(HANDLE);
            impl Drop for ScopedOverride {
                fn drop(&mut self) {
                    unsafe {
                        let _ = RegOverridePredefKey(self.0, null_mut());
                    }
                }
            }

            assert_eq!(RegOverridePredefKey(HKCU, h_alt), ERROR_SUCCESS);
            let _override_guard = ScopedOverride(HKCU);
            assert_eq!(
                MsiQueryFeatureStateW(w_user_prod.as_ptr(), to_wide_z("UserFeat").as_ptr()),
                INSTALLSTATE_ADVERTISED
            );
            drop(_override_guard);
            assert_eq!(RegCloseKey(h_alt), ERROR_SUCCESS);
            assert_eq!(
                MsiQueryFeatureStateW(w_user_prod.as_ptr(), to_wide_z("UserFeat").as_ptr()),
                INSTALLSTATE_UNKNOWN
            );
            let _ = RegDeleteTreeW(HKCU, to_wide_z(alt_root).as_ptr());
        }
    }
}
