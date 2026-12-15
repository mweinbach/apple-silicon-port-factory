//! Guest-local `kernelbase.dll` timezone cache (`TzSpecificCache`) and
//! `InvalidateTzSpecificCache` export replacing the Wine 12 stub row in
//! `db/wine12_exports.tsv`.
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p` and
//! `-d --no-show-raw-insn --print-imm-hex` plus CodeView `S_PUB32` inspection
//! against Microsoft Windows 7 SP1 x64 `kernelbase.dll` (`6.1.7601.17514`,
//! MSDL key `4CE7C78C6b000`, SHA-256
//! `21aa4779fc21e762178517268c95467238c92851ad9160bffc36b2379c58337f`,
//! PDB `kernelbase.pdb` `FF31C2F3216C4621A7F009584AC0D68F2` SHA-256
//! `77d48cad94497a2d61bb2db32fa0945870f7682367da9b79c6313d9a770e9cfb`) and
//! cross-checked against retail Windows 10/11 x64 `kernelbase.dll` (SHA-256
//! `4b402f3f1d9638d19ae35f2450aa183f02db38a76aa6ade8ca3e2a4c3947bfb7`):
//!
//! - `InvalidateTzSpecificCache` (Win7 ordinal `#388`, RVA `0x3d890`; removed
//!   in Windows 8+):
//!   `VOID WINAPI InvalidateTzSpecificCache(VOID)`.
//!   Opens the process-wide `TzSpecificCache` (`OpenTzSpecificCache` RVA
//!   `0x19880`, global `0x61870`, `0x750`-byte heap block = 8-byte `SRWLOCK` +
//!   4-byte `NextSlot` + 4 × `0x1d0`-byte slots = `0x740` bytes), acquires the
//!   exclusive lock (`RtlAcquireSRWLockExclusive`), zeroes `NextSlot` (`+0x08`)
//!   and all 4 cache slots (`+0x10..+0x750`), releases the lock
//!   (`RtlReleaseSRWLockExclusive`), and returns `VOID` while preserving
//!   `LastError` (corroborated by `SetLocalTime` calling
//!   `InvalidateTzSpecificCache` at RVA `0x3d9dd` after setting `LastError` on
//!   failure).
//! - Consumers in Win7 `kernelbase.dll`:
//!   - `GetTimeZoneInformationCacheForYear` (RVA `0x19330`, lookup helper RVA
//!     `0x19130`): called by `GetTimeZoneInformationForYear` (RVA `0x42710`),
//!     `SystemTimeToTzSpecificLocalTime` (RVA `0x19440`), and
//!     `TzSpecificLocalTimeToSystemTime` (RVA `0x42470`). Caches resolved
//!     172-byte `TIME_ZONE_INFORMATION` (`+0x110`) per `(year, key/local)` in
//!     the 4-slot ring buffer with a 1-second TTL (`0x989680` = `10_000_000`
//!     100ns ticks against `SystemTime`, rejecting `>= 1s` expiration and
//!     backwards clock jumps).
//!   - `GetCutoverTime` (RVA `0x196c0`, store cold path RVA `0x250e8`): caches
//!     computed 64-bit `(StandardCutover, DaylightCutover)` transition times
//!     (`+0x1c0`, `+0x1c8`) in the same 4-slot ring buffer, populating matching
//!     slots in-place when available.
//!
//! # Live config and registry generation semantics
//! In addition to Win7's 4-slot ring eviction, 1-second TTL, and explicit
//! `InvalidateTzSpecificCache()` flush, cached entries are tagged with:
//! - Guest registry generation (`TZ_REGISTRY_GENERATION`), advanced by
//!   `note_tz_registry_write` on writes/deletes/renames touching
//!   `HKLM\Software\Microsoft\Windows NT\CurrentVersion\Time Zones` (including
//!   ancestors and `RegOverridePredefKey`-redirected paths) or
//!   `SYSTEM\CurrentControlSet\Control\TimeZoneInformation`, and by
//!   `note_tz_registry_override` when `HKLM` is remapped via
//!   `RegOverridePredefKey`.
//! - Live NLS cache generation (`NlsGetCacheUpdateCount`) for MUI string
//!   localization (`RegLoadMUIStringW`).
//! - Live process `TZ` environment value for local-zone and host-fallback
//!   resolution.
//! - Mid-computation invalidation generation check so a concurrent
//!   `InvalidateTzSpecificCache()` or registry write cannot be poisoned by an
//!   in-flight miss recomputation.
//!
//! # Historical time/calendar limits
//! `calendar507` shares the generated Gregorian record and counted offsets
//! with NTDLL. The following differences rule out generalizing that path:
//! - `GetCalendar` (Win7 `#193` RVA `0xcfe0`; Win11 RVA `0x56760`):
//!   returns a raw `PCALINFO` pointer into Windows' private `locale.nls` table
//!   with build-specific stride (`0x48` on Win7 vs dynamic `wCalendarInfoSize`
//!   on Win10) and incompatible `PLOC_HASH` dereference offsets (`+0x00` vs
//!   `+0x52`/`+0x54`).
//! - `GetPtrCalData` (Win7 `#281` RVA `0x36b10`; Win10 `#762` RVA `0x11fa00`):
//!   takes private `locale.nls` `pCalInfo`/`pOffsetArray` pointers and changed
//!   `CAL_JAPAN` (`3`) return indirection incompatibly between Win7
//!   (`g_JapaneseEraTable[Index]->pData`, double deref) and Win10
//!   (`g_JapaneseEraTable[Index]`, single deref).
//! - `GetPtrCalDataArray` (Win7 `#282` RVA `0x42800`; Win10 `#763` RVA
//!   `0x887d0`): returns Windows' private `g_JapaneseEraTable` (`ERA_DATA**`)
//!   for `CAL_JAPAN` or a raw `pCalInfo + Offset` word pointer into
//!   `locale.nls`.
//! - `GetEraNameCountedString` (Win7 `#220` RVA `0x43500`; Win11 RVA
//!   `0x87070`): takes private `PCALINFO` and changed its 4th parameter ABI
//!   incompatibly between Win10 RTM (`BOOL bAbbrev`) and Win11 (`CALTYPE`).
//! - `kernel32.dll!SetDaylightFlag`: legacy Win9x/Me helper absent from Win7
//!   SP1 x64 and Win10/11 x64 retail exports.
//!
//! All state stays strictly process-local inside the guest runtime; no host
//! clock, host timezone, or host registry state is modified.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::OsString;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::types::{now_filetime, HANDLE};

/// Exact byte length of `TIME_ZONE_INFORMATION` (`0xac`).
pub(crate) const TZI_BYTES: usize = 172;

/// Number of ring-buffer slots in Win7 `TzSpecificCache` (`0x740 / 0x1d0 = 4`).
pub(crate) const TZ_CACHE_SLOTS: usize = 4;

/// Win7 `TzSpecificCache` entry lifetime (`0x989680` = 1 second in 100ns ticks).
pub(crate) const TZ_CACHE_TTL_100NS: u64 = 10_000_000;

const TZI_STANDARD_DATE_OFFSET: usize = 68;
const TZI_DAYLIGHT_DATE_OFFSET: usize = 152;
const SYSTEMTIME_BYTES: usize = 16;

const HKEY_LOCAL_MACHINE_LO: u32 = 0x8000_0002;
const TZ_SUBTREE_SUFFIX: &str = r"software\microsoft\windows nt\currentversion\time zones";
const TZ_SUBTREE_FULL: &str = r"hklm\software\microsoft\windows nt\currentversion\time zones";
const TZ_INFO_SUFFIX: &str = r"system\currentcontrolset\control\timezoneinformation";

static TZ_REGISTRY_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, PartialEq, Eq)]
enum TzSlotKind {
    LocalDefault,
    NamedZone {
        key_lower: String,
        dynamic_disabled: bool,
    },
    ExplicitTzi,
}

#[derive(Clone)]
struct TzCacheSlot {
    insert_time: u64,
    expire_time: u64,
    registry_gen: u64,
    nls_gen: u32,
    tz_env: Option<OsString>,
    year: i64,
    kind: TzSlotKind,
    tzi: Option<[u8; TZI_BYTES]>,
    standard_date: [u8; SYSTEMTIME_BYTES],
    daylight_date: [u8; SYSTEMTIME_BYTES],
    cutovers: Option<(i128, i128)>,
}

impl TzCacheSlot {
    fn is_fresh(&self, now: u64) -> bool {
        now >= self.insert_time && now < self.expire_time
    }

    fn matches_cutover_dates(
        &self,
        year: i64,
        standard_date: &[u8; SYSTEMTIME_BYTES],
        daylight_date: &[u8; SYSTEMTIME_BYTES],
    ) -> bool {
        self.year == year
            && self.standard_date == *standard_date
            && self.daylight_date == *daylight_date
    }
}

struct TzSpecificCache {
    next_slot: u32,
    slots: [Option<TzCacheSlot>; TZ_CACHE_SLOTS],
    #[allow(dead_code)]
    zone_hits: u64,
    #[allow(dead_code)]
    zone_misses: u64,
    #[allow(dead_code)]
    cutover_hits: u64,
    #[allow(dead_code)]
    cutover_misses: u64,
    invalidations: u64,
}

impl TzSpecificCache {
    fn new() -> Self {
        Self {
            next_slot: 0,
            slots: [None, None, None, None],
            zone_hits: 0,
            zone_misses: 0,
            cutover_hits: 0,
            cutover_misses: 0,
            invalidations: 0,
        }
    }

    /// Iterate slot indices from most-recently-inserted backwards, matching
    /// Win7 `TzSpecificCacheLookup` (`0x1915f..0x1919b`).
    fn recent_indices(&self) -> [usize; TZ_CACHE_SLOTS] {
        let mut out = [0usize; TZ_CACHE_SLOTS];
        let mut cursor = self.next_slot.wrapping_sub(1);
        for slot in &mut out {
            *slot = (cursor as usize) & (TZ_CACHE_SLOTS - 1);
            cursor = cursor.wrapping_sub(1);
        }
        out
    }

    fn alloc_slot(&mut self) -> usize {
        let idx = (self.next_slot as usize) & (TZ_CACHE_SLOTS - 1);
        self.next_slot = self.next_slot.wrapping_add(1);
        idx
    }

    fn invalidate(&mut self) {
        self.next_slot = 0;
        for slot in &mut self.slots {
            *slot = None;
        }
        self.invalidations = self.invalidations.wrapping_add(1);
    }
}

static TZ_CACHE: OnceLock<Mutex<TzSpecificCache>> = OnceLock::new();

fn tz_cache() -> &'static Mutex<TzSpecificCache> {
    TZ_CACHE.get_or_init(|| Mutex::new(TzSpecificCache::new()))
}

fn current_nls_gen() -> u32 {
    unsafe { crate::kernel32::nls_more::kernelbase::NlsGetCacheUpdateCount() }
}

fn current_tz_env() -> Option<OsString> {
    std::env::var_os("TZ")
}

fn extract_transition_dates(
    tzi: &[u8; TZI_BYTES],
) -> ([u8; SYSTEMTIME_BYTES], [u8; SYSTEMTIME_BYTES]) {
    let mut standard = [0u8; SYSTEMTIME_BYTES];
    let mut daylight = [0u8; SYSTEMTIME_BYTES];
    standard.copy_from_slice(&tzi[TZI_STANDARD_DATE_OFFSET..TZI_STANDARD_DATE_OFFSET + SYSTEMTIME_BYTES]);
    daylight.copy_from_slice(&tzi[TZI_DAYLIGHT_DATE_OFFSET..TZI_DAYLIGHT_DATE_OFFSET + SYSTEMTIME_BYTES]);
    (standard, daylight)
}

fn is_path_segment_boundary(haystack: &[u8], start: usize, len: usize) -> bool {
    let before_ok = start == 0 || haystack[start - 1] == b'\\';
    let end = start + len;
    let after_ok = end == haystack.len() || haystack[end] == b'\\';
    before_ok && after_ok
}

fn contains_registry_subpath(lower_path: &str, needle: &str) -> bool {
    let bytes = lower_path.as_bytes();
    let mut offset = 0usize;
    while let Some(pos) = lower_path[offset..].find(needle) {
        let start = offset + pos;
        if is_path_segment_boundary(bytes, start, needle.len()) {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn is_tz_relevant_registry_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let trimmed = lower.trim_end_matches('\\');
    if trimmed.is_empty() {
        return false;
    }
    if contains_registry_subpath(trimmed, TZ_SUBTREE_SUFFIX)
        || contains_registry_subpath(trimmed, TZ_INFO_SUFFIX)
    {
        return true;
    }
    // Modifying or deleting an ancestor of `HKLM\...\Time Zones` (e.g.
    // `CurrentVersion`) can add/remove the entire Time Zones subtree.
    if TZ_SUBTREE_FULL.starts_with(trimmed)
        && (TZ_SUBTREE_FULL.len() == trimmed.len()
            || TZ_SUBTREE_FULL.as_bytes()[trimmed.len()] == b'\\')
    {
        return true;
    }
    false
}

/// Current guest timezone registry generation counter.
pub(crate) fn tz_registry_generation() -> u64 {
    TZ_REGISTRY_GENERATION.load(Ordering::Acquire)
}

/// Unconditionally advance the guest timezone registry generation counter.
pub(crate) fn note_tz_registry_mutation() -> u64 {
    TZ_REGISTRY_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1)
}

/// Advance the guest timezone registry generation counter when a guest
/// registry write/create/delete/rename touches timezone keys or ancestors.
pub(crate) fn note_tz_registry_write(path: &str) {
    if is_tz_relevant_registry_path(path) {
        note_tz_registry_mutation();
    }
}

/// Advance the guest timezone registry generation counter when `HKLM` is
/// remapped or restored via `RegOverridePredefKey`.
pub(crate) fn note_tz_registry_override(root: HANDLE) {
    let raw = root as usize;
    let hi = raw >> 32;
    let lo = raw as u32;
    if (hi == 0 || hi == 0xFFFF_FFFF) && lo == HKEY_LOCAL_MACHINE_LO {
        note_tz_registry_mutation();
    }
}

/// Clear all cached timezone entries and reset the ring cursor while
/// preserving `LastError`.
pub(crate) fn invalidate_tz_specific_cache() {
    let mut cache = tz_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.invalidate();
}

fn lookup_or_compute_zone_at<F>(
    now: u64,
    key: Option<&str>,
    year: u16,
    dynamic_disabled: bool,
    compute: F,
) -> Result<[u8; TZI_BYTES], u32>
where
    F: FnOnce() -> Result<[u8; TZI_BYTES], u32>,
{
    let reg_gen = tz_registry_generation();
    let nls_gen = current_nls_gen();
    let tz_env = current_tz_env();
    let want_kind = match key {
        None => TzSlotKind::LocalDefault,
        Some(name) => TzSlotKind::NamedZone {
            key_lower: name.to_ascii_lowercase(),
            dynamic_disabled,
        },
    };
    let year_i64 = i64::from(year);

    let pre_invalidations = {
        let mut cache = tz_cache().lock().unwrap_or_else(|e| e.into_inner());
        let order = cache.recent_indices();
        for idx in order {
            if let Some(slot) = &cache.slots[idx] {
                if slot.is_fresh(now)
                    && slot.year == year_i64
                    && slot.registry_gen == reg_gen
                    && slot.nls_gen == nls_gen
                    && slot.tz_env == tz_env
                    && slot.kind == want_kind
                {
                    if let Some(tzi) = slot.tzi {
                        cache.zone_hits = cache.zone_hits.wrapping_add(1);
                        return Ok(tzi);
                    }
                }
            }
        }
        cache.zone_misses = cache.zone_misses.wrapping_add(1);
        cache.invalidations
    };

    // Never hold `TZ_CACHE` while running `compute` (which reads the guest
    // registry, MUI resources, or local timezone rules).
    let tzi = compute()?;

    // Do not poison a freshly invalidated or concurrently mutated cache.
    if tz_registry_generation() == reg_gen && current_nls_gen() == nls_gen {
        let mut cache = tz_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.invalidations == pre_invalidations {
            let (standard_date, daylight_date) = extract_transition_dates(&tzi);
            let idx = cache.alloc_slot();
            cache.slots[idx] = Some(TzCacheSlot {
                insert_time: now,
                expire_time: now.saturating_add(TZ_CACHE_TTL_100NS),
                registry_gen: reg_gen,
                nls_gen,
                tz_env,
                year: year_i64,
                kind: want_kind,
                tzi: Some(tzi),
                standard_date,
                daylight_date,
                cutovers: None,
            });
        }
    }

    Ok(tzi)
}

/// Look up or compute the 172-byte `TIME_ZONE_INFORMATION` for `(key, year,
/// dynamic_disabled)` using the process-local 4-slot `TzSpecificCache`.
pub(crate) fn lookup_or_compute_zone_for_year<F>(
    key: Option<&str>,
    year: u16,
    dynamic_disabled: bool,
    compute: F,
) -> Result<[u8; TZI_BYTES], u32>
where
    F: FnOnce() -> Result<[u8; TZI_BYTES], u32>,
{
    lookup_or_compute_zone_at(now_filetime(), key, year, dynamic_disabled, compute)
}

fn lookup_or_compute_cutovers_at<F>(
    now: u64,
    tzi: &[u8; TZI_BYTES],
    year: i64,
    compute: F,
) -> Option<(i128, i128)>
where
    F: FnOnce() -> Option<(i128, i128)>,
{
    let (standard_date, daylight_date) = extract_transition_dates(tzi);

    let pre_invalidations = {
        let mut cache = tz_cache().lock().unwrap_or_else(|e| e.into_inner());
        let order = cache.recent_indices();
        for idx in order {
            if let Some(slot) = &cache.slots[idx] {
                if slot.is_fresh(now)
                    && slot.matches_cutover_dates(year, &standard_date, &daylight_date)
                {
                    if let Some(cutovers) = slot.cutovers {
                        cache.cutover_hits = cache.cutover_hits.wrapping_add(1);
                        return Some(cutovers);
                    }
                }
            }
        }
        cache.cutover_misses = cache.cutover_misses.wrapping_add(1);
        cache.invalidations
    };

    let cutovers = compute()?;

    let mut cache = tz_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.invalidations == pre_invalidations {
        // Mirror Win7 `0x25187..0x251ab`: attach computed cutover ticks
        // in-place to an existing fresh slot with the same `(year, rules)`
        // before allocating a new ring slot.
        let order = cache.recent_indices();
        for idx in order {
            if let Some(slot) = &mut cache.slots[idx] {
                if slot.is_fresh(now)
                    && slot.matches_cutover_dates(year, &standard_date, &daylight_date)
                {
                    if slot.cutovers.is_none() {
                        slot.cutovers = Some(cutovers);
                    }
                    return Some(cutovers);
                }
            }
        }
        let reg_gen = tz_registry_generation();
        let nls_gen = current_nls_gen();
        let idx = cache.alloc_slot();
        cache.slots[idx] = Some(TzCacheSlot {
            insert_time: now,
            expire_time: now.saturating_add(TZ_CACHE_TTL_100NS),
            registry_gen: reg_gen,
            nls_gen,
            tz_env: None,
            year,
            kind: TzSlotKind::ExplicitTzi,
            tzi: Some(*tzi),
            standard_date,
            daylight_date,
            cutovers: Some(cutovers),
        });
    }

    Some(cutovers)
}

/// Look up or compute `(daylight_cutover_ticks, standard_cutover_ticks)` for
/// `(tzi, year)` using the process-local 4-slot `TzSpecificCache`.
pub(crate) fn lookup_or_compute_cutovers<F>(
    tzi: &[u8; TZI_BYTES],
    year: i64,
    compute: F,
) -> Option<(i128, i128)>
where
    F: FnOnce() -> Option<(i128, i128)>,
{
    lookup_or_compute_cutovers_at(now_filetime(), tzi, year, compute)
}

/// `VOID WINAPI InvalidateTzSpecificCache(VOID)`
///
/// Clears the guest-local 4-slot `TzSpecificCache` consumed by
/// `GetTimeZoneInformationForYear`, `SystemTimeToTzSpecificLocalTime{,Ex}`,
/// and `TzSpecificLocalTimeToSystemTime{,Ex}`. Preserves `LastError`.
pub unsafe extern "win64" fn InvalidateTzSpecificCache() {
    invalidate_tz_specific_cache();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW,
    };
    use crate::kernel32::time::{
        GetTimeZoneInformationForYear, SystemTimeToTzSpecificLocalTime,
        SystemTimeToTzSpecificLocalTimeEx, TzSpecificLocalTimeToSystemTime,
        TzSpecificLocalTimeToSystemTimeEx,
    };
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{err, FALSE, SYSTEMTIME, TRUE};
    use std::ptr::null_mut;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000f_003f;
    const REG_SZ: u32 = 1;
    const REG_BINARY: u32 = 3;
    const REG_DWORD: u32 = 4;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Stats {
        zone_hits: u64,
        zone_misses: u64,
        cutover_hits: u64,
        cutover_misses: u64,
        invalidations: u64,
        active_slots: usize,
        next_slot: u32,
    }

    fn stats() -> Stats {
        let cache = tz_cache().lock().unwrap_or_else(|e| e.into_inner());
        let active_slots = cache.slots.iter().filter(|s| s.is_some()).count();
        Stats {
            zone_hits: cache.zone_hits,
            zone_misses: cache.zone_misses,
            cutover_hits: cache.cutover_hits,
            cutover_misses: cache.cutover_misses,
            invalidations: cache.invalidations,
            active_slots,
            next_slot: cache.next_slot,
        }
    }

    fn encode_reg_tzi(bias: i32, std_bias: i32, dlt_bias: i32) -> [u8; 44] {
        let mut raw = [0u8; 44];
        raw[0..4].copy_from_slice(&bias.to_le_bytes());
        raw[4..8].copy_from_slice(&std_bias.to_le_bytes());
        raw[8..12].copy_from_slice(&dlt_bias.to_le_bytes());
        raw
    }

    fn make_dtzi(key_name: &str, disabled: bool) -> [u8; 432] {
        let mut buf = [0u8; 432];
        let wide = to_wide_z(key_name);
        for (i, &u) in wide.iter().take(128).enumerate() {
            buf[172 + i * 2..172 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        buf[428] = u8::from(disabled);
        buf
    }

    fn read_bias(tzi: &[u8]) -> i32 {
        i32::from_le_bytes([tzi[0], tzi[1], tzi[2], tzi[3]])
    }

    struct TempZoneKey {
        subkey: String,
    }

    impl TempZoneKey {
        unsafe fn create(zone_name: &str, bias: i32) -> Self {
            let subkey = format!(
                r"Software\Microsoft\Windows NT\CurrentVersion\Time Zones\{zone_name}"
            );
            let mut hkey = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    to_wide_z(&subkey).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            let std_w = to_wide_z("Cache102 Std");
            let dlt_w = to_wide_z("Cache102 Dlt");
            let tzi = encode_reg_tzi(bias, 0, 0);
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    to_wide_z("Std").as_ptr(),
                    0,
                    REG_SZ,
                    std_w.as_ptr().cast(),
                    (std_w.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    to_wide_z("Dlt").as_ptr(),
                    0,
                    REG_SZ,
                    dlt_w.as_ptr().cast(),
                    (dlt_w.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    to_wide_z("TZI").as_ptr(),
                    0,
                    REG_BINARY,
                    tzi.as_ptr(),
                    tzi.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            let mut hdyn = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    hkey,
                    to_wide_z("Dynamic DST").as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hdyn,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            let year_bound = 2024u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(
                    hdyn,
                    to_wide_z("FirstEntry").as_ptr(),
                    0,
                    REG_DWORD,
                    year_bound.as_ptr(),
                    4,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hdyn,
                    to_wide_z("LastEntry").as_ptr(),
                    0,
                    REG_DWORD,
                    year_bound.as_ptr(),
                    4,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hdyn,
                    to_wide_z("2024").as_ptr(),
                    0,
                    REG_BINARY,
                    tzi.as_ptr(),
                    tzi.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hdyn), err::ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
            Self { subkey }
        }

        unsafe fn set_year_bias(&self, year: &str, bias: i32) {
            let dyn_path = format!(r"{}\Dynamic DST", self.subkey);
            let mut hdyn = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    to_wide_z(&dyn_path).as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hdyn,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            let tzi = encode_reg_tzi(bias, 0, 0);
            assert_eq!(
                RegSetValueExW(
                    hdyn,
                    to_wide_z(year).as_ptr(),
                    0,
                    REG_BINARY,
                    tzi.as_ptr(),
                    tzi.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hdyn), err::ERROR_SUCCESS);
        }
    }

    impl Drop for TempZoneKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegDeleteTreeW(HKLM, to_wide_z(&self.subkey).as_ptr());
                InvalidateTzSpecificCache();
            }
        }
    }

    extern "C" {
        fn tzset();
    }

    struct TzEnvGuard(Option<OsString>);

    impl TzEnvGuard {
        fn set(tz: &str) -> Self {
            let prev = std::env::var_os("TZ");
            std::env::set_var("TZ", tz);
            unsafe { tzset() };
            Self(prev)
        }
    }

    impl Drop for TzEnvGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("TZ", v),
                None => std::env::remove_var("TZ"),
            }
            unsafe {
                tzset();
                InvalidateTzSpecificCache();
            }
        }
    }

    #[test]
    fn export_resolves_with_verified_win64_signature() {
        let entry: unsafe extern "win64" fn() = InvalidateTzSpecificCache;
        assert_eq!(
            crate::lookup("kernelbase.dll", "InvalidateTzSpecificCache"),
            Some(entry as *const ())
        );
    }

    #[test]
    fn consumer_populates_hits_and_invalidates_preserving_last_error() {
        unsafe {
            teb::set_last_error(0x1357_2468);
            InvalidateTzSpecificCache();
            assert_eq!(teb::last_error(), 0x1357_2468);

            let s0 = stats();
            assert_eq!(s0.active_slots, 0);
            assert_eq!(s0.next_slot, 0);

            let dtzi_mixed = make_dtzi("Pacific Standard Time", false);
            let dtzi_upper = make_dtzi("PACIFIC STANDARD TIME", false);
            let mut out_raw = [0xA5u8; TZI_BYTES + 2];
            let out_odd = out_raw.as_mut_ptr().add(1);

            // First lookup misses and populates 1 slot.
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi_mixed.as_ptr(), out_odd),
                TRUE
            );
            assert_eq!((out_raw[0], out_raw[TZI_BYTES + 1]), (0xA5, 0xA5));
            assert_eq!(read_bias(&out_raw[1..1 + TZI_BYTES]), 480);
            let s1 = stats();
            assert_eq!(s1.zone_misses, s0.zone_misses + 1);
            assert_eq!(s1.zone_hits, s0.zone_hits);
            assert_eq!(s1.active_slots, 1);

            // Case-insensitive repeat hits the same slot without a new miss.
            let mut out2 = [0u8; TZI_BYTES];
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi_upper.as_ptr(), out2.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&out2[..], &out_raw[1..1 + TZI_BYTES]);
            let s2 = stats();
            assert_eq!(s2.zone_hits, s1.zone_hits + 1);
            assert_eq!(s2.zone_misses, s1.zone_misses);

            // Ex conversion consumes both the cached year-zone entry and cutovers.
            let mut st_raw = [0xCDu8; SYSTEMTIME_BYTES + 2];
            let st_odd = st_raw.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
            let utc = SYSTEMTIME {
                wYear: 2024,
                wMonth: 3,
                wDay: 24,
                wHour: 12,
                ..SYSTEMTIME::default()
            };
            st_odd.write_unaligned(utc);
            assert_eq!(
                SystemTimeToTzSpecificLocalTimeEx(dtzi_mixed.as_ptr(), st_odd, st_odd),
                TRUE
            );
            assert_eq!(st_odd.read_unaligned().wHour, 5);
            assert_eq!((st_raw[0], st_raw[SYSTEMTIME_BYTES + 1]), (0xCD, 0xCD));
            let s3 = stats();
            assert_eq!(s3.zone_hits, s2.zone_hits + 1);
            assert_eq!(s3.cutover_misses, s2.cutover_misses + 1);
            // Cutover attached in-place to the existing slot.
            assert_eq!(s3.active_slots, 1);

            // Reverse conversion hits both the year-zone and cutover caches.
            assert_eq!(
                TzSpecificLocalTimeToSystemTimeEx(dtzi_mixed.as_ptr(), st_odd, st_odd),
                TRUE
            );
            assert_eq!(st_odd.read_unaligned().wHour, 12);
            let s4 = stats();
            assert_eq!(s4.zone_hits, s3.zone_hits + 1);
            assert_eq!(s4.cutover_hits, s3.cutover_hits + 1);

            // Non-Ex conversion with explicit unaligned TZI also hits the cutover cache.
            assert_eq!(
                SystemTimeToTzSpecificLocalTime(out_odd, st_odd, st_odd),
                TRUE
            );
            assert_eq!(st_odd.read_unaligned().wHour, 5);
            assert_eq!(
                TzSpecificLocalTimeToSystemTime(out_odd, st_odd, st_odd),
                TRUE
            );
            assert_eq!(st_odd.read_unaligned().wHour, 12);
            let s5 = stats();
            assert_eq!(s5.cutover_hits, s4.cutover_hits + 2);

            // InvalidateTzSpecificCache clears all slots, resets next_slot, preserves LastError.
            teb::set_last_error(0x2468_ACE0);
            InvalidateTzSpecificCache();
            assert_eq!(teb::last_error(), 0x2468_ACE0);
            let s6 = stats();
            assert_eq!(s6.active_slots, 0);
            assert_eq!(s6.next_slot, 0);
            assert_eq!(s6.invalidations, s5.invalidations + 1);

            // Next lookup must miss and repopulate after invalidation.
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi_mixed.as_ptr(), out2.as_mut_ptr()),
                TRUE
            );
            assert_eq!(&out2[..], &out_raw[1..1 + TZI_BYTES]);
            let s7 = stats();
            assert_eq!(s7.zone_misses, s6.zone_misses + 1);
            assert_eq!(s7.active_slots, 1);
        }
    }

    #[test]
    fn ring_eviction_ttl_and_backwards_clock_behave_like_win7() {
        invalidate_tz_specific_cache();
        let t0 = 133_000_000_000_000_000u64;
        let make_tzi = |bias: i32| {
            let mut b = [0u8; TZI_BYTES];
            b[0..4].copy_from_slice(&bias.to_le_bytes());
            b
        };

        // Fill all 4 ring slots.
        for i in 0..4u16 {
            let key = format!("RingZone{i}");
            let mut calls = 0usize;
            let got = lookup_or_compute_zone_at(t0, Some(&key), 2020 + i, false, || {
                calls += 1;
                Ok(make_tzi(60 * (i as i32 + 1)))
            })
            .unwrap();
            assert_eq!(calls, 1);
            assert_eq!(read_bias(&got), 60 * (i as i32 + 1));
        }
        assert_eq!(stats().active_slots, 4);
        assert_eq!(stats().next_slot, 4);

        // Exact TTL boundary: `t0 + TZ_CACHE_TTL_100NS - 1` hits all 4 slots.
        for i in 0..4u16 {
            let key = format!("RingZone{i}");
            let got = lookup_or_compute_zone_at(
                t0 + TZ_CACHE_TTL_100NS - 1,
                Some(&key),
                2020 + i,
                false,
                || panic!("expected cache hit before TTL"),
            )
            .unwrap();
            assert_eq!(read_bias(&got), 60 * (i as i32 + 1));
        }

        // Backwards clock jump (`t0 - 1`) misses.
        let mut rewound_calls = 0usize;
        let _ = lookup_or_compute_zone_at(t0 - 1, Some("RingZone0"), 2020, false, || {
            rewound_calls += 1;
            Ok(make_tzi(60))
        })
        .unwrap();
        assert_eq!(rewound_calls, 1);

        // 5th distinct entry evicts oldest ring slot (wrapping mod 4).
        invalidate_tz_specific_cache();
        for i in 0..5u16 {
            let key = format!("WrapZone{i}");
            let _ = lookup_or_compute_zone_at(t0, Some(&key), 2024, false, || {
                Ok(make_tzi(10 * i as i32))
            })
            .unwrap();
        }
        assert_eq!(stats().active_slots, 4);
        assert_eq!(stats().next_slot, 5);
        // WrapZone1..=4 remain cached; WrapZone0 was evicted.
        for i in 1..5u16 {
            let key = format!("WrapZone{i}");
            let got = lookup_or_compute_zone_at(t0 + 1, Some(&key), 2024, false, || {
                panic!("WrapZone{i} should still be resident");
            })
            .unwrap();
            assert_eq!(read_bias(&got), 10 * i as i32);
        }
        let mut evicted_calls = 0usize;
        let _ = lookup_or_compute_zone_at(t0 + 1, Some("WrapZone0"), 2024, false, || {
            evicted_calls += 1;
            Ok(make_tzi(0))
        })
        .unwrap();
        assert_eq!(evicted_calls, 1);

        // Exact TTL expiry at `t0 + TZ_CACHE_TTL_100NS` misses.
        let mut expired_calls = 0usize;
        let _ = lookup_or_compute_zone_at(
            t0 + TZ_CACHE_TTL_100NS,
            Some("WrapZone4"),
            2024,
            false,
            || {
                expired_calls += 1;
                Ok(make_tzi(40))
            },
        )
        .unwrap();
        assert_eq!(expired_calls, 1);

        // Cutover cache TTL and invalidation.
        invalidate_tz_specific_cache();
        let tzi_cut = make_tzi(480);
        let mut cut_calls = 0usize;
        let c1 = lookup_or_compute_cutovers_at(t0, &tzi_cut, 2024, || {
            cut_calls += 1;
            Some((111, 222))
        });
        assert_eq!((c1, cut_calls), (Some((111, 222)), 1));
        let c2 = lookup_or_compute_cutovers_at(t0 + TZ_CACHE_TTL_100NS - 1, &tzi_cut, 2024, || {
            panic!("cutover should hit before TTL");
        });
        assert_eq!(c2, Some((111, 222)));
        let c3 = lookup_or_compute_cutovers_at(t0 + TZ_CACHE_TTL_100NS, &tzi_cut, 2024, || {
            cut_calls += 1;
            Some((333, 444))
        });
        assert_eq!((c3, cut_calls), (Some((333, 444)), 2));

        invalidate_tz_specific_cache();
        assert_eq!(stats().active_slots, 0);
        assert_eq!(stats().next_slot, 0);
    }

    #[test]
    fn concurrent_invalidation_mid_compute_does_not_poison_cache() {
        invalidate_tz_specific_cache();
        let t0 = 133_000_000_000_000_000u64;
        let got = lookup_or_compute_zone_at(t0, Some("RaceZone"), 2024, false, || {
            invalidate_tz_specific_cache();
            let mut b = [0u8; TZI_BYTES];
            b[0..4].copy_from_slice(&120i32.to_le_bytes());
            Ok(b)
        })
        .unwrap();
        assert_eq!(read_bias(&got), 120);
        assert_eq!(stats().active_slots, 0);
    }

    #[test]
    fn live_registry_generation_and_tz_env_prevent_stale_reads() {
        // Path filter precision checks.
        let g0 = tz_registry_generation();
        note_tz_registry_write(r"hklm\software\unrelated\key");
        assert_eq!(tz_registry_generation(), g0);
        note_tz_registry_write(
            r"hklm\software\microsoft\windows nt\currentversion\time zones\custom",
        );
        assert_eq!(tz_registry_generation(), g0 + 1);
        note_tz_registry_write(
            r"hklm\redirected\software\microsoft\windows nt\currentversion\time zones\custom",
        );
        assert_eq!(tz_registry_generation(), g0 + 2);
        note_tz_registry_write(r"hklm\software\microsoft\windows nt\currentversion");
        assert_eq!(tz_registry_generation(), g0 + 3);
        note_tz_registry_write(r"hklm\system\currentcontrolset\control\timezoneinformation");
        assert_eq!(tz_registry_generation(), g0 + 4);
        note_tz_registry_override(HKCU);
        assert_eq!(tz_registry_generation(), g0 + 4);
        note_tz_registry_override(HKLM);
        assert_eq!(tz_registry_generation(), g0 + 5);

        unsafe {
            InvalidateTzSpecificCache();
            let temp = TempZoneKey::create("UnitTestCache102Zone", 180);
            let dtzi = make_dtzi("UnitTestCache102Zone", false);
            let mut out = [0u8; TZI_BYTES];

            // Populate cache with bias 180 (UTC-3), then verify warm hit.
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi.as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(read_bias(&out), 180);
            let before_hit = stats();
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi.as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(stats().zone_hits, before_hit.zone_hits + 1);

            // Live registry write immediately bumps generation and updates consumer output.
            let gen_before_write = tz_registry_generation();
            temp.set_year_bias("2024", 300);
            assert!(tz_registry_generation() > gen_before_write);
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi.as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(read_bias(&out), 300);

            // DynamicDaylightTimeDisabled = TRUE uses base TZI (bias 180) and must
            // not collide with the dynamic-enabled (bias 300) cache slot.
            let dtzi_disabled = make_dtzi("UnitTestCache102Zone", true);
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi_disabled.as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(read_bias(&out), 180);
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi.as_ptr(), out.as_mut_ptr()),
                TRUE
            );
            assert_eq!(read_bias(&out), 300);

            // Deleting the custom zone invalidates via registry generation.
            drop(temp);
            assert_eq!(
                GetTimeZoneInformationForYear(2024, dtzi.as_ptr(), out.as_mut_ptr()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // RegOverridePredefKey on HKLM bumps generation cleanly.
            let gen_before_remap = tz_registry_generation();
            assert_eq!(RegOverridePredefKey(HKLM, null_mut()), err::ERROR_SUCCESS);
            assert!(tz_registry_generation() > gen_before_remap);

            // Live TZ environment changes invalidate local-default (`zone == NULL`) lookups.
            {
                let _tz1 = TzEnvGuard::set("UTC");
                let mut tzi_utc = [0u8; TZI_BYTES];
                assert_eq!(
                    GetTimeZoneInformationForYear(2026, std::ptr::null(), tzi_utc.as_mut_ptr()),
                    TRUE
                );
                assert_eq!(read_bias(&tzi_utc), 0);

                let _tz2 = TzEnvGuard::set("Asia/Tokyo");
                let mut tzi_jst = [0u8; TZI_BYTES];
                assert_eq!(
                    GetTimeZoneInformationForYear(2026, std::ptr::null(), tzi_jst.as_mut_ptr()),
                    TRUE
                );
                assert_eq!(read_bias(&tzi_jst), -540);
            }
        }
    }
}
