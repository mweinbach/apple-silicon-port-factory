//! PDH retail translation, 009 counter-add, and VB log-file-size helpers.
//!
//! ABI and behavior verified via read-only `llvm-objdump` inspection of Windows
//! x64 `pdh.dll` 10.0 (`PdhTranslate009CounterW` @ `0x1adb0`,
//! `PdhTranslateLocaleCounterW` @ `0x1b6f0`, shared translation core @
//! `0x10560`, internal ANSI wrapper @ `0x189c4` called by
//! `PdhAddEnglishCounterA` @ `0x17a10`, wide-to-ANSI output writer @ `0x15840`,
//! `PdhAddEnglishCounterW` @ `0x14260`, and `PdhVbGetLogFileSize` @ `0x2d360`),
//! with legacy A / 009 export stack sizes corroborated by mingw-w64
//! `lib32/pdh.def` (`@12` / `@16`).
//!
//! Translation leverages only the existing live guest counter catalog exposed
//! by `paths::objects_for_source` / `paths::items_for_source` (plus `% Processor
//! Utility` accepted by `parse_counter_path`), optionally mapped through guest
//! `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Perflib\{009,CurrentLanguage}`
//! `REG_MULTI_SZ` `"Counter"` tables when present. Unknown objects/counters are
//! never fabricated. Legacy XP/2003 `PdhPla*`, `PdhiPla*`, and
//! `PlaTimeInfoToMilliSeconds` are absent from retail Win10+ `pdh.dll` and
//! public headers and are intentionally omitted here.

use super::*;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory;
use crate::kernel32::string::{mb_to_wide, wide_to_mb, GetSystemDefaultUILanguage};
use crate::strings::to_wide_z;
use std::mem::size_of;
use std::ptr::null_mut;

const PDH_CSTATUS_BAD_COUNTERNAME: i32 = 0xC000_0BC0u32 as i32;
const PDH_INSUFFICIENT_BUFFER: i32 = 0xC000_0BC2u32 as i32;
const PDH_MAX_COUNTER_PATH: usize = 2048;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_MULTI_SZ: u32 = 7;
const MAX_PERFLIB_BYTES: usize = 4 * 1024 * 1024;
const PERFLIB_ROOT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Perflib";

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

unsafe fn read_perflib_counter_table(subkey: &str) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    let full = format!("{PERFLIB_ROOT}\\{subkey}");
    let full_w = to_wide_z(&full);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, full_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0
        || hkey.is_null()
    {
        return out;
    }
    let _guard = RegKeyGuard(hkey);

    let val_w = to_wide_z("Counter");
    let mut ty: u32 = 0;
    let mut byte_len: u32 = 0;
    if RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut byte_len,
    ) != 0
        || ty != REG_MULTI_SZ
    {
        return out;
    }
    let len = byte_len as usize;
    if len < 4 || len % 2 != 0 || len > MAX_PERFLIB_BYTES {
        return out;
    }

    let mut raw = vec![0u8; len];
    let mut actual: u32 = byte_len;
    if RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut actual,
    ) != 0
        || ty != REG_MULTI_SZ
    {
        return out;
    }
    let actual_len = (actual as usize).min(raw.len());
    let words: Vec<u16> = raw[..actual_len - (actual_len % 2)]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();

    let mut entries = Vec::new();
    let mut start = 0usize;
    for (idx, &w) in words.iter().enumerate() {
        if w == 0 {
            if idx == start {
                break;
            }
            entries.push(String::from_utf16_lossy(&words[start..idx]));
            start = idx + 1;
        }
    }

    let mut iter = entries.into_iter();
    while let (Some(id_str), Some(name)) = (iter.next(), iter.next()) {
        if let Ok(id) = id_str.trim().parse::<u32>() {
            if id != 0 && !name.is_empty() {
                out.entry(id).or_insert(name);
            }
        }
    }
    out
}

unsafe fn load_perflib_locale_maps() -> (HashMap<u32, String>, HashMap<u32, String>) {
    let en = read_perflib_counter_table("009");
    if en.is_empty() {
        return (en, HashMap::new());
    }
    let loc = read_perflib_counter_table("CurrentLanguage");
    if !loc.is_empty() {
        return (en, loc);
    }
    let primary = GetSystemDefaultUILanguage() & 0x03FF;
    if primary != 0 && primary != 0x009 {
        let sub = format!("{primary:03X}");
        let by_lang = read_perflib_counter_table(&sub);
        if !by_lang.is_empty() {
            return (en, by_lang);
        }
    }
    (en, HashMap::new())
}

fn eq_ci(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

fn localized_for_english(
    eng: &str,
    en_by_id: &HashMap<u32, String>,
    loc_by_id: &HashMap<u32, String>,
) -> String {
    if en_by_id.is_empty() || loc_by_id.is_empty() {
        return eng.to_owned();
    }
    let mut best: Option<(u32, &str)> = None;
    for (&id, en_name) in en_by_id {
        if eq_ci(en_name, eng) {
            if let Some(loc_name) = loc_by_id.get(&id).filter(|s| !s.is_empty()) {
                if best.map_or(true, |(cur_id, _)| id < cur_id) {
                    best = Some((id, loc_name.as_str()));
                }
            }
        }
    }
    best.map_or_else(|| eng.to_owned(), |(_, loc)| loc.to_owned())
}

struct NamePair {
    eng: String,
    loc: String,
}

struct ObjectCatalog {
    object: NamePair,
    counters: Vec<NamePair>,
}

unsafe fn build_guest_catalog() -> Vec<ObjectCatalog> {
    let Ok(objects) = paths::objects_for_source(&sources::Source::Live, None) else {
        return Vec::new();
    };
    let (en_by_id, loc_by_id) = load_perflib_locale_maps();
    let mut catalog = Vec::with_capacity(objects.len());
    for obj in objects {
        let mut raw_counters = paths::items_for_source(&sources::Source::Live, None, &obj)
            .map(|(c, _)| c)
            .unwrap_or_default();
        if (obj.eq_ignore_ascii_case("Processor")
            || obj.eq_ignore_ascii_case("Processor Information"))
            && !raw_counters
                .iter()
                .any(|c| c.eq_ignore_ascii_case("% Processor Utility"))
        {
            raw_counters.push("% Processor Utility".to_owned());
        }
        let counters = raw_counters
            .into_iter()
            .map(|c| NamePair {
                loc: localized_for_english(&c, &en_by_id, &loc_by_id),
                eng: c,
            })
            .collect();
        let loc_obj = localized_for_english(&obj, &en_by_id, &loc_by_id);
        catalog.push(ObjectCatalog {
            object: NamePair {
                eng: obj,
                loc: loc_obj,
            },
            counters,
        });
    }
    catalog
}

struct ParsedPath<'a> {
    machine: Option<&'a str>,
    object: &'a str,
    parent: Option<&'a str>,
    instance: Option<&'a str>,
    index: u32,
    counter: &'a str,
}

fn parse_instance_part(s: &str) -> Option<(Option<&str>, &str, u32)> {
    let (parent, rest) = if let Some((p, rest)) = s.split_once('/') {
        if p.is_empty() || p.contains(['#', '\\']) {
            return None;
        }
        (Some(p), rest)
    } else {
        (None, s)
    };
    let (name, index) = if let Some((name, idx_str)) = rest.split_once('#') {
        if idx_str.is_empty() || !idx_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (name, idx_str.parse::<u32>().ok()?)
    } else {
        (rest, 0)
    };
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    Some((parent, name, index))
}

fn parse_translate_path(path: &str) -> Option<ParsedPath<'_>> {
    if path.encode_utf16().count() > PDH_MAX_COUNTER_PATH {
        return None;
    }
    let (machine, rest) = if let Some(unc) = path.strip_prefix(r"\\") {
        let (machine, rest) = unc.split_once('\\')?;
        if machine.is_empty() {
            return None;
        }
        (Some(machine), rest)
    } else {
        (None, path.strip_prefix('\\')?)
    };
    let (obj_part, counter) = rest.split_once('\\')?;
    if counter.is_empty() || counter.contains('\\') {
        return None;
    }
    let (object, parent, instance, index) = if let Some((obj, tail)) = obj_part.split_once('(') {
        let inner = tail.strip_suffix(')')?;
        let (parent, inst, idx) = parse_instance_part(inner)?;
        (obj, parent, Some(inst), idx)
    } else {
        (obj_part, None, None, 0)
    };
    if object.is_empty() || object.contains(')') {
        return None;
    }
    Some(ParsedPath {
        machine,
        object,
        parent,
        instance,
        index,
        counter,
    })
}

/// Matches Windows `_o_wcstol(s, NULL, 10) != 0` used by `pdh.dll` (`0x108a9`,
/// `0x10e27`) to allow numeric Perflib IDs to pass through unchanged.
fn is_nonzero_wcstol(s: &str) -> bool {
    let trimmed = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (neg, digits) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let mut seen = false;
    let mut acc: u64 = 0;
    for b in digits.bytes() {
        if !b.is_ascii_digit() {
            break;
        }
        seen = true;
        acc = acc.saturating_mul(10).saturating_add(u64::from(b - b'0'));
        if acc > (i32::MAX as u64) + 1 {
            acc = (i32::MAX as u64) + 1;
        }
    }
    if !seen {
        return false;
    }
    let val: i32 = if neg {
        if acc >= (i32::MAX as u64) + 1 {
            i32::MIN
        } else {
            -(acc as i32)
        }
    } else if acc >= i32::MAX as u64 {
        i32::MAX
    } else {
        acc as i32
    };
    val != 0
}

fn is_wildcard(s: &str) -> bool {
    s.starts_with('*')
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TranslateMode {
    To009,
    ToLocale,
    Canonical009,
}

fn pair_src(pair: &NamePair, mode: TranslateMode) -> &str {
    match mode {
        TranslateMode::To009 => &pair.loc,
        TranslateMode::ToLocale | TranslateMode::Canonical009 => &pair.eng,
    }
}

fn pair_dst(pair: &NamePair, mode: TranslateMode) -> &str {
    match mode {
        TranslateMode::To009 | TranslateMode::Canonical009 => &pair.eng,
        TranslateMode::ToLocale => &pair.loc,
    }
}

unsafe fn resolve_path(input: &str, mode: TranslateMode) -> Result<String, i32> {
    let parsed = parse_translate_path(input).ok_or(PDH_CSTATUS_BAD_COUNTERNAME)?;
    if let Some(machine) = parsed.machine {
        if !is_local_machine(machine) {
            return Err(PDH_CSTATUS_NO_MACHINE);
        }
    }

    let catalog = build_guest_catalog();
    let matched_obj = catalog
        .iter()
        .find(|entry| eq_ci(pair_src(&entry.object, mode), parsed.object));

    let out_object: &str = if let Some(entry) = matched_obj {
        pair_dst(&entry.object, mode)
    } else if is_nonzero_wcstol(parsed.object) || is_wildcard(parsed.object) {
        parsed.object
    } else {
        return Err(PDH_CSTATUS_NO_OBJECT);
    };

    let matched_ctr = if let Some(entry) = matched_obj {
        entry
            .counters
            .iter()
            .find(|c| eq_ci(pair_src(c, mode), parsed.counter))
            .map(|c| pair_dst(c, mode))
    } else {
        catalog
            .iter()
            .flat_map(|entry| entry.counters.iter())
            .find(|c| eq_ci(pair_src(c, mode), parsed.counter))
            .map(|c| pair_dst(c, mode))
    };

    let out_counter: &str = if let Some(name) = matched_ctr {
        name
    } else if is_nonzero_wcstol(parsed.counter) || is_wildcard(parsed.counter) {
        parsed.counter
    } else {
        return Err(PDH_CSTATUS_NO_COUNTER);
    };

    let mut rebuilt = String::new();
    if let Some(machine) = parsed.machine {
        rebuilt.push_str(r"\\");
        rebuilt.push_str(machine);
    }
    rebuilt.push('\\');
    rebuilt.push_str(out_object);
    if let Some(inst) = parsed.instance {
        rebuilt.push('(');
        if let Some(parent) = parsed.parent {
            rebuilt.push_str(parent);
            rebuilt.push('/');
        }
        rebuilt.push_str(inst);
        if parsed.index != 0 && parsed.index != u32::MAX {
            rebuilt.push('#');
            rebuilt.push_str(&parsed.index.to_string());
        }
        rebuilt.push(')');
    }
    rebuilt.push('\\');
    rebuilt.push_str(out_counter);
    Ok(rebuilt)
}

unsafe fn read_input_path(
    ptr: *const u8,
    wide: bool,
    max_units_with_nul: usize,
) -> Result<String, i32> {
    if ptr.is_null() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let raw = if wide {
        memory::read_terminated_bytes::<2>(ptr as usize, max_units_with_nul)
    } else {
        memory::read_terminated_bytes::<1>(ptr as usize, max_units_with_nul)
    }
    .map_err(|_| PDH_INVALID_ARGUMENT)?;

    if raw.is_empty() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let units = if wide {
        if raw.len() % 2 != 0 {
            return Err(PDH_INVALID_ARGUMENT);
        }
        raw.chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect()
    } else {
        mb_to_wide(0, 0, &raw).map_err(|_| PDH_INVALID_ARGUMENT)?
    };
    String::from_utf16(&units).map_err(|_| PDH_INVALID_ARGUMENT)
}

unsafe fn translate_wide(
    sz_full_counter_path: LPCWSTR,
    sz_buffer: LPWSTR,
    pcch_buffer_size: *mut u32,
    mode: TranslateMode,
) -> i32 {
    if !sources::out(pcch_buffer_size as usize, size_of::<u32>()) {
        return PDH_INVALID_ARGUMENT;
    }
    let cap = pcch_buffer_size.read_unaligned() as usize;
    if cap != 0 {
        let Some(byte_cap) = cap.checked_mul(size_of::<u16>()) else {
            return PDH_INVALID_ARGUMENT;
        };
        if !sources::out(sz_buffer as usize, byte_cap) {
            return PDH_INVALID_ARGUMENT;
        }
        // Match retail pdh.dll (0x1adcf / 0x1b70f): zero first and last slots
        // before inspecting szFullCounterPath.
        sz_buffer.write_unaligned(0);
        sz_buffer.add(cap - 1).write_unaligned(0);
    }

    let input = match read_input_path(sz_full_counter_path.cast(), true, PDH_MAX_COUNTER_PATH + 1) {
        Ok(s) => s,
        Err(status) => return status,
    };
    let rebuilt = match resolve_path(&input, mode) {
        Ok(s) => s,
        Err(status) => return status,
    };

    let wide = to_wide_z(&rebuilt);
    let Ok(needed) = u32::try_from(wide.len()) else {
        return PDH_INVALID_ARGUMENT;
    };
    pcch_buffer_size.write_unaligned(needed);
    if sz_buffer.is_null() || cap < wide.len() {
        return PDH_MORE_DATA;
    }
    paths::copy_units(&wide, sz_buffer.cast());
    ERROR_SUCCESS
}

unsafe fn translate_ansi(
    sz_full_counter_path: LPCSTR,
    sz_buffer: LPSTR,
    pcch_buffer_size: *mut u32,
    mode: TranslateMode,
) -> i32 {
    if !sources::out(pcch_buffer_size as usize, size_of::<u32>()) {
        return PDH_INVALID_ARGUMENT;
    }
    let cap = pcch_buffer_size.read_unaligned() as usize;
    if cap != 0 {
        if !sources::out(sz_buffer as usize, cap) {
            return PDH_INVALID_ARGUMENT;
        }
        // Match retail pdh.dll ANSI helper (0x189ed): zero first and last bytes
        // before inspecting szFullCounterPath.
        sz_buffer.write_unaligned(0);
        sz_buffer.add(cap - 1).write_unaligned(0);
    }

    let input = match read_input_path(sz_full_counter_path, false, PDH_MAX_COUNTER_PATH + 1) {
        Ok(s) => s,
        Err(status) => return status,
    };
    let rebuilt = match resolve_path(&input, mode) {
        Ok(s) => s,
        Err(status) => return status,
    };

    let wide: Vec<u16> = rebuilt.encode_utf16().collect();
    let Ok((mut ansi, _)) = wide_to_mb(0, 0, &wide, None) else {
        return PDH_INVALID_ARGUMENT;
    };
    ansi.push(0);
    let Ok(needed) = u32::try_from(ansi.len()) else {
        return PDH_INVALID_ARGUMENT;
    };
    pcch_buffer_size.write_unaligned(needed);
    if sz_buffer.is_null() || cap < ansi.len() {
        return PDH_MORE_DATA;
    }
    paths::copy_units(&ansi, sz_buffer);
    ERROR_SUCCESS
}

unsafe fn add_009_counter(
    h_query: usize,
    sz_full_counter_path: *const u8,
    wide: bool,
    dw_user_data: usize,
    ph_counter: *mut usize,
) -> i32 {
    if !sources::out(ph_counter as usize, size_of::<usize>()) {
        return PDH_INVALID_ARGUMENT;
    }
    ph_counter.write_unaligned(0);
    // Match PdhAddEnglishCounter{A,W} (0x142b1 / 0x17a57): len + 1 <= 0x800.
    let input = match read_input_path(sz_full_counter_path, wide, PDH_MAX_COUNTER_PATH) {
        Ok(s) => s,
        Err(status) => return status,
    };
    let canonical = match resolve_path(&input, TranslateMode::Canonical009) {
        Ok(s) => s,
        Err(status) => return status,
    };
    let canonical_w = to_wide_z(&canonical);
    PdhAddCounterW(h_query, canonical_w.as_ptr(), dw_user_data, ph_counter)
}

/// Narrow a 64-bit log size following retail `PdhVbGetLogFileSize` (`0x2d38c`):
/// `llSize > 0x8000_0000i64` fails with `PDH_INSUFFICIENT_BUFFER`; otherwise
/// bit 31 is cleared (`btrl $31`) and the resulting 32-bit `LONG` is stored.
fn narrow_vb_log_size(ll_size: i64) -> Result<i32, i32> {
    if ll_size > 0x8000_0000i64 {
        return Err(PDH_INSUFFICIENT_BUFFER);
    }
    Ok(((ll_size as u32) & 0x7FFF_FFFF) as i32)
}

pub unsafe extern "win64" fn PdhTranslate009CounterW(
    sz_full_counter_path: LPCWSTR,
    sz_buffer: LPWSTR,
    pcch_buffer_size: *mut u32,
) -> i32 {
    translate_wide(
        sz_full_counter_path,
        sz_buffer,
        pcch_buffer_size,
        TranslateMode::To009,
    )
}

pub unsafe extern "win64" fn PdhTranslateLocaleCounterW(
    sz_full_counter_path: LPCWSTR,
    sz_buffer: LPWSTR,
    pcch_buffer_size: *mut u32,
) -> i32 {
    translate_wide(
        sz_full_counter_path,
        sz_buffer,
        pcch_buffer_size,
        TranslateMode::ToLocale,
    )
}

pub unsafe extern "win64" fn PdhTranslate009CounterA(
    sz_full_counter_path: LPCSTR,
    sz_buffer: LPSTR,
    pcch_buffer_size: *mut u32,
) -> i32 {
    translate_ansi(
        sz_full_counter_path,
        sz_buffer,
        pcch_buffer_size,
        TranslateMode::To009,
    )
}

pub unsafe extern "win64" fn PdhTranslateLocaleCounterA(
    sz_full_counter_path: LPCSTR,
    sz_buffer: LPSTR,
    pcch_buffer_size: *mut u32,
) -> i32 {
    translate_ansi(
        sz_full_counter_path,
        sz_buffer,
        pcch_buffer_size,
        TranslateMode::ToLocale,
    )
}

pub unsafe extern "win64" fn PdhAdd009CounterW(
    h_query: usize,
    sz_full_counter_path: LPCWSTR,
    dw_user_data: usize,
    ph_counter: *mut usize,
) -> i32 {
    add_009_counter(
        h_query,
        sz_full_counter_path.cast(),
        true,
        dw_user_data,
        ph_counter,
    )
}

pub unsafe extern "win64" fn PdhAdd009CounterA(
    h_query: usize,
    sz_full_counter_path: LPCSTR,
    dw_user_data: usize,
    ph_counter: *mut usize,
) -> i32 {
    add_009_counter(
        h_query,
        sz_full_counter_path,
        false,
        dw_user_data,
        ph_counter,
    )
}

pub unsafe extern "win64" fn PdhVbGetLogFileSize(h_log: usize, l_size: *mut i32) -> i32 {
    if !sources::out(l_size as usize, size_of::<i32>()) {
        return PDH_INVALID_ARGUMENT;
    }
    l_size.write_unaligned(0);
    let mut ll_size: i64 = 0;
    let status = PdhGetLogFileSize(h_log, &mut ll_size);
    if status != ERROR_SUCCESS {
        return status;
    }
    match narrow_vb_log_size(ll_size) {
        Ok(narrowed) => {
            l_size.write_unaligned(narrowed);
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW};
    use crate::strings::{from_ansi, from_wide};
    use std::ptr::null;

    const KEY_WRITE: u32 = 0x0002_0006;

    struct PerflibTestKeys {
        created: Vec<String>,
    }

    impl PerflibTestKeys {
        unsafe fn set_multi_sz(&mut self, subkey: &str, items: &[&str]) {
            let full = format!("{PERFLIB_ROOT}\\{subkey}");
            let full_w = to_wide_z(&full);
            let mut hkey: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    full_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE | KEY_READ,
                    null_mut(),
                    &mut hkey,
                    &mut disp,
                ),
                0
            );
            let _guard = RegKeyGuard(hkey);
            let mut words: Vec<u16> = Vec::new();
            for s in items {
                words.extend(s.encode_utf16());
                words.push(0);
            }
            words.push(0);
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            let val_w = to_wide_z("Counter");
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_w.as_ptr(),
                    0,
                    REG_MULTI_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                ),
                0
            );
            self.created.push(full);
        }
    }

    impl Drop for PerflibTestKeys {
        fn drop(&mut self) {
            unsafe {
                for full in self.created.iter().rev() {
                    let full_w = to_wide_z(full);
                    let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE, full_w.as_ptr());
                }
            }
        }
    }

    #[test]
    fn translate_wide_and_ansi_contracts_wildcards_numeric_and_errors() {
        unsafe {
            let input_w = to_wide_z(r"\processor(_Total#0)\% processor time");
            let mut cch: u32 = 0;
            assert_eq!(
                PdhTranslate009CounterW(input_w.as_ptr(), null_mut(), &mut cch),
                PDH_MORE_DATA
            );
            let expected = r"\Processor(_Total)\% Processor Time";
            assert_eq!(cch as usize, expected.encode_utf16().count() + 1);

            // Non-zero capacity with NULL buffer fails with PDH_INVALID_ARGUMENT.
            let mut bad_cch = cch;
            assert_eq!(
                PdhTranslate009CounterW(input_w.as_ptr(), null_mut(), &mut bad_cch),
                PDH_INVALID_ARGUMENT
            );
            assert_eq!(bad_cch, cch);

            // Short buffer zeroes both ends before returning PDH_MORE_DATA.
            let mut short_buf = [0xBEEFu16; 8];
            let mut short_cch: u32 = 6;
            assert_eq!(
                PdhTranslateLocaleCounterW(
                    input_w.as_ptr(),
                    short_buf.as_mut_ptr(),
                    &mut short_cch
                ),
                PDH_MORE_DATA
            );
            assert_eq!(short_cch, cch);
            assert_eq!(short_buf[0], 0);
            assert_eq!(short_buf[5], 0);
            assert_eq!(short_buf[6], 0xBEEF);

            // Unaligned wide output buffer with canary bytes.
            let mut raw_w = vec![0xCCu8; (cch as usize) * 2 + 2];
            let dst_w = raw_w.as_mut_ptr().add(1).cast::<u16>();
            let mut out_cch = cch;
            assert_eq!(
                PdhTranslate009CounterW(input_w.as_ptr(), dst_w, &mut out_cch),
                ERROR_SUCCESS
            );
            assert_eq!(out_cch, cch);
            assert_eq!(from_wide(dst_w), expected);
            assert_eq!((raw_w[0], raw_w[raw_w.len() - 1]), (0xCC, 0xCC));

            // Preserve UNC local machine, parent/instance/#index, wildcards, and non-zero numeric IDs.
            let cases = [
                (
                    r"\\.\process(parent/app#2)\working set",
                    r"\\.\Process(parent/app#2)\Working Set",
                ),
                (r"\Processor(_Total)\*", r"\Processor(_Total)\*"),
                (r"\*(*)\*", r"\*(*)\*"),
                (r"\*\working set", r"\*\Working Set"),
                (r"\238(_Total)\6", r"\238(_Total)\6"),
                (
                    r"\processor(_Total)\% processor utility",
                    r"\Processor(_Total)\% Processor Utility",
                ),
            ];
            for (src, want) in cases {
                let sw = to_wide_z(src);
                let mut n = 0u32;
                assert_eq!(
                    PdhTranslateLocaleCounterW(sw.as_ptr(), null_mut(), &mut n),
                    PDH_MORE_DATA
                );
                let mut buf = vec![0u16; n as usize];
                assert_eq!(
                    PdhTranslateLocaleCounterW(sw.as_ptr(), buf.as_mut_ptr(), &mut n),
                    ERROR_SUCCESS
                );
                assert_eq!(from_wide(buf.as_ptr()), want);
            }

            // ANSI unaligned round-trip and error probing.
            let src_a = b"\\memory\\available mbytes\0";
            let mut acch = 0u32;
            assert_eq!(
                PdhTranslate009CounterA(src_a.as_ptr(), null_mut(), &mut acch),
                PDH_MORE_DATA
            );
            let mut raw_a = vec![0xDDu8; acch as usize + 2];
            let dst_a = raw_a.as_mut_ptr().add(1);
            assert_eq!(
                PdhTranslateLocaleCounterA(src_a.as_ptr(), dst_a, &mut acch),
                ERROR_SUCCESS
            );
            assert_eq!(from_ansi(dst_a), r"\Memory\Available MBytes");
            assert_eq!((raw_a[0], raw_a[raw_a.len() - 1]), (0xDD, 0xDD));

            // Negative contracts: invalid args (zeroes ends), bad syntax, remote, unknown obj/ctr, 0 ID.
            let mut probe_a = [0xAAu8; 4];
            let mut probe_n = 4u32;
            assert_eq!(
                PdhTranslate009CounterA(null(), probe_a.as_mut_ptr(), &mut probe_n),
                PDH_INVALID_ARGUMENT
            );
            assert_eq!((probe_a[0], probe_a[3]), (0, 0));
            assert_eq!(
                PdhTranslate009CounterW(input_w.as_ptr(), null_mut(), null_mut()),
                PDH_INVALID_ARGUMENT
            );
            let too_long = format!("\\Memory\\{}", "a".repeat(PDH_MAX_COUNTER_PATH));
            let too_long_w = to_wide_z(&too_long);
            let mut zero_n = 0u32;
            assert_eq!(
                PdhTranslate009CounterW(too_long_w.as_ptr(), null_mut(), &mut zero_n),
                PDH_INVALID_ARGUMENT
            );

            let bad_cases = [
                ("not-a-path", PDH_CSTATUS_BAD_COUNTERNAME),
                (
                    r"\\remote-box-invalid\Memory\Available Bytes",
                    PDH_CSTATUS_NO_MACHINE,
                ),
                (r"\NoSuchObject\Available Bytes", PDH_CSTATUS_NO_OBJECT),
                (r"\Memory\% Processor Time", PDH_CSTATUS_NO_COUNTER),
                (r"\0(_Total)\6", PDH_CSTATUS_NO_OBJECT),
                (r"\Processor(_Total)\0", PDH_CSTATUS_NO_COUNTER),
                (r"\*\NoSuchCounter", PDH_CSTATUS_NO_COUNTER),
            ];
            for (bad, expected_code) in bad_cases {
                let bw = to_wide_z(bad);
                let mut n = 0u32;
                assert_eq!(
                    PdhTranslate009CounterW(bw.as_ptr(), null_mut(), &mut n),
                    expected_code,
                    "input={bad}"
                );
            }
        }
    }

    #[test]
    fn perflib_registry_locale_translation_only_maps_existing_guest_counters() {
        unsafe {
            let mut reg = PerflibTestKeys {
                created: Vec::new(),
            };
            reg.set_multi_sz(
                "009",
                &[
                    "238",
                    "Processor",
                    "6",
                    "% Processor Time",
                    "9990",
                    "FakeObject",
                    "9992",
                    "FakeCounter",
                ],
            );
            reg.set_multi_sz(
                "CurrentLanguage",
                &[
                    "238",
                    "Prozessor",
                    "6",
                    "Prozessorzeit (%)",
                    "9990",
                    "GefaelschesObjekt",
                    "9992",
                    "GefaelschesZaehler",
                ],
            );

            let en = to_wide_z(r"\processor(_Total)\% processor time");
            let mut n = 0u32;
            assert_eq!(
                PdhTranslateLocaleCounterW(en.as_ptr(), null_mut(), &mut n),
                PDH_MORE_DATA
            );
            let mut loc_buf = vec![0u16; n as usize];
            assert_eq!(
                PdhTranslateLocaleCounterW(en.as_ptr(), loc_buf.as_mut_ptr(), &mut n),
                ERROR_SUCCESS
            );
            assert_eq!(
                from_wide(loc_buf.as_ptr()),
                r"\Prozessor(_Total)\Prozessorzeit (%)"
            );

            let mut back_n = 0u32;
            assert_eq!(
                PdhTranslate009CounterW(loc_buf.as_ptr(), null_mut(), &mut back_n),
                PDH_MORE_DATA
            );
            let mut back_buf = vec![0u16; back_n as usize];
            assert_eq!(
                PdhTranslate009CounterW(loc_buf.as_ptr(), back_buf.as_mut_ptr(), &mut back_n),
                ERROR_SUCCESS
            );
            assert_eq!(
                from_wide(back_buf.as_ptr()),
                r"\Processor(_Total)\% Processor Time"
            );

            // Registry entries for non-existent objects/counters must never fabricate counters.
            let fake = to_wide_z(r"\FakeObject\FakeCounter");
            let mut fn_n = 0u32;
            assert_eq!(
                PdhTranslateLocaleCounterW(fake.as_ptr(), null_mut(), &mut fn_n),
                PDH_CSTATUS_NO_OBJECT
            );
        }
    }

    #[test]
    fn add_009_counter_and_vb_get_log_file_size_lifecycle_and_overflow() {
        unsafe {
            assert_eq!(narrow_vb_log_size(0), Ok(0));
            assert_eq!(narrow_vb_log_size(i32::MAX as i64), Ok(i32::MAX));
            assert_eq!(narrow_vb_log_size(0x8000_0000i64), Ok(0));
            assert_eq!(
                narrow_vb_log_size(0x8000_0001i64),
                Err(PDH_INSUFFICIENT_BUFFER)
            );
            assert_eq!(narrow_vb_log_size(i64::MAX), Err(PDH_INSUFFICIENT_BUFFER));

            let mut query = 0usize;
            assert_eq!(PdhOpenQueryW(null(), 0, &mut query), ERROR_SUCCESS);

            let mut c_mem = 0xDEADusize;
            let mem_w = to_wide_z(r"\memory\available bytes");
            assert_eq!(
                PdhAdd009CounterW(query, mem_w.as_ptr(), 77, &mut c_mem),
                ERROR_SUCCESS
            );
            assert_ne!(c_mem, 0);

            let mut c_up = 0xDEADusize;
            assert_eq!(
                PdhAdd009CounterA(query, b"\\system\\system up time\0".as_ptr(), 88, &mut c_up),
                ERROR_SUCCESS
            );
            assert_ne!(c_up, 0);

            // Reject invalid arguments and zero *phCounter on error.
            let mut bad_c = 0xCAFEusize;
            assert_eq!(
                PdhAdd009CounterW(query, to_wide_z(r"\NoObj\NoCtr").as_ptr(), 0, &mut bad_c),
                PDH_CSTATUS_NO_OBJECT
            );
            assert_eq!(bad_c, 0);
            bad_c = 0xCAFEusize;
            assert_eq!(
                PdhAdd009CounterW(0, mem_w.as_ptr(), 0, &mut bad_c),
                PDH_INVALID_HANDLE
            );
            assert_eq!(bad_c, 0);
            assert_eq!(
                PdhAdd009CounterA(
                    query,
                    b"\\memory\\available bytes\0".as_ptr(),
                    0,
                    null_mut()
                ),
                PDH_INVALID_ARGUMENT
            );

            assert_eq!(PdhCollectQueryData(query), ERROR_SUCCESS);
            let mut fv = [0u8; 16];
            assert_eq!(
                PdhGetFormattedCounterValue(c_mem, PDH_FMT_LARGE, null_mut(), fv.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert!(i64::from_le_bytes(fv[8..16].try_into().unwrap()) > 0);

            // PdhVbGetLogFileSize against real writable + bound read-only CSV logs.
            let root = std::env::temp_dir().join(format!(
                "pdh-retail-{}-{}",
                std::process::id(),
                now_filetime()
            ));
            std::fs::create_dir(&root).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\", &root);

            let log_w = to_wide_z(r"S:\vb_size.csv");
            let mut log_type: u32 = 0;
            let mut hlog: usize = 0;
            assert_eq!(
                PdhOpenLogW(
                    log_w.as_ptr(),
                    0x0002_0002,
                    &mut log_type,
                    query,
                    0,
                    null(),
                    &mut hlog
                ),
                ERROR_SUCCESS
            );
            assert_eq!(PdhUpdateLogW(hlog, null()), ERROR_SUCCESS);

            let mut ll_size: i64 = 0;
            assert_eq!(PdhGetLogFileSize(hlog, &mut ll_size), ERROR_SUCCESS);
            let mut raw_vb = [0xEEu8; 6];
            let unaligned_vb = raw_vb.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(PdhVbGetLogFileSize(hlog, unaligned_vb), ERROR_SUCCESS);
            let vb1 = unaligned_vb.read_unaligned();
            assert_eq!(vb1 as i64, ll_size);
            assert!(vb1 > 0);
            assert_eq!((raw_vb[0], raw_vb[5]), (0xEE, 0xEE));

            assert_eq!(PdhUpdateLogW(hlog, null()), ERROR_SUCCESS);
            let mut vb2: i32 = 0;
            assert_eq!(PdhVbGetLogFileSize(hlog, &mut vb2), ERROR_SUCCESS);
            assert!(vb2 > vb1);
            assert_eq!(PdhCloseLog(hlog, 0), ERROR_SUCCESS);

            let mut list_w = to_wide_z(r"S:\vb_size.csv");
            list_w.push(0);
            let mut rlog: usize = 0;
            assert_eq!(
                PdhBindInputDataSourceW(&mut rlog, list_w.as_ptr()),
                ERROR_SUCCESS
            );
            let mut rsize: i32 = -1;
            assert_eq!(PdhVbGetLogFileSize(rlog, &mut rsize), ERROR_SUCCESS);
            assert_eq!(rsize, vb2);
            assert_eq!(PdhCloseLog(rlog, 0), ERROR_SUCCESS);

            // Negative PdhVbGetLogFileSize checks.
            let mut sentinel: i32 = 0x1234_5678;
            assert_eq!(
                PdhVbGetLogFileSize(0, &mut sentinel),
                sources::INVALID_SOURCE
            );
            assert_eq!(sentinel, 0);
            sentinel = 0x1234_5678;
            assert_eq!(
                PdhVbGetLogFileSize(0x5A00_FFFF, &mut sentinel),
                PDH_INVALID_HANDLE
            );
            assert_eq!(sentinel, 0);
            assert_eq!(PdhVbGetLogFileSize(0, null_mut()), PDH_INVALID_ARGUMENT);

            assert_eq!(PdhCloseQuery(query), ERROR_SUCCESS);
            let _ = std::fs::remove_file(root.join("vb_size.csv"));
            let _ = std::fs::remove_dir(&root);
        }
    }
}
