//! Retail Windows 10/11 x64 `mscms.dll` guest-local exports replacing Wine 12
//! stub declarations.
//!
//! # Factual ABI & behavior evidence (retail Windows x64 `mscms.dll`, `llvm-objdump -p/-d`)
//! - `InternalGetPS2CSAFromLCS` (RVA `0x353a0`):
//!   `(lcs: *const c_void, buffer: *mut u8, size: *mut u32) -> BOOL`.
//!   When `buffer` is null, writes `0x800` to `*size` and returns `TRUE`.
//!   When `buffer` is non-null, requires `*size >= 0x800` (else `ERROR_INSUFFICIENT_BUFFER`),
//!   formats a PostScript Level 2 `/CIEBasedABC` color space array from `LOGCOLORSPACE`
//!   gammas (`0x38..0x44`, 16.16 fixed-point) and CIE endpoints (`0x14..0x38`, `FXPT2DOT30`),
//!   and stores the exact byte count written into `*size`.
//! - `InternalGetPS2ColorRenderingDictionary` (RVA `0x35740`, calls `0x35770` with `cb = -1`):
//!   `(profile_data: *const u8, intent: u32, buffer: *mut u8, size: *mut u32, binary: *mut BOOL) -> BOOL`.
//!   Validates a raw big-endian ICC profile buffer (`>= 132` bytes, `'acsp'` signature,
//!   header-bounded tag table) and generates the Level 2 CRD via `postscript::request`.
//! - `InternalGetPS2ColorSpaceArray` (RVA `0x35b00`, calls `0x35b40` with `cb = -1`):
//!   `(profile_data: *const u8, intent: u32, csa_type: u32, buffer: *mut u8, size: *mut u32, binary: *mut BOOL) -> BOOL`.
//!   Validates a raw big-endian ICC profile buffer and generates the Level 2 CSA.
//! - `InternalGetDeviceConfig` (RVA `0x2a2c0`) & `InternalSetDeviceConfig` (RVA `0x43710`):
//!   `(scope, device, device_class, config_type, data, size/cb) -> BOOL`.
//!   Accepts `config_type == 1` (`ProfileEnumMode`, internally mapped to `2`), validates
//!   device class (`mntr`/`prtr`/`scnr`, or `spac`/`camp`/`gmmp` probing those three),
//!   falls back from `USER` to `SYSTEM` on read, and uses standard `ERROR_FILE_NOT_FOUND` /
//!   `ERROR_INSUFFICIENT_BUFFER` sizing semantics.
//! - `InternalWcsAssociateColorProfileWithDevice` (RVA `0x2c850`, calls `0x26f24`):
//!   `(scope, profile, device, set_as_default, advanced_color) -> BOOL`.
//!   Associates an installed ICC profile in SDR or Advanced Color lists, optionally
//!   preserving the current default when `set_as_default == 0`.
//! - `DeviceRenameEvent` (RVA `0x3f6d0`):
//!   `(device_class: u32, old_name: LPCWSTR, new_name: LPCWSTR) -> BOOL`.
//!   Validates `mntr`/`prtr`/`scnr` and non-empty names, short-circuits equal names,
//!   renames `HKCU\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM\ProfileAssociations\<Class>\<old>`
//!   via `NtRenameKey` (succeeding if absent), and migrates in-memory guest associations.
//! - `OpenDisplay` (RVA `0x1f4f0`) & `CloseDisplay` (RVA `0x205d0`):
//!   `OpenDisplay(device, phkey, _reserved, read_only) -> BOOL` requires
//!   `{4D36E96E-E325-11CE-BFC1-08002BE10318}` in `device` (case-insensitive), extracts the
//!   suffix after the last `\` (or `"0000"`), and creates/opens the guest HKLM class subkey
//!   with SAM `0x20001` (read-only) or `0x20007` (read-write). `CloseDisplay(hkey) -> BOOL`
//!   calls `RegCloseKey`, `SetLastError(rc)`, and returns `rc == 0`.
//! - `DccwCreateDisplayProfileAssociationList` (RVA `0x482e0`),
//!   `DccwReleaseDisplayProfileAssociationList` (RVA `0x48340`),
//!   `DccwGetDisplayProfileAssociationList` (RVA `0x48330` -> `0x481f0`),
//!   `DccwSetDisplayProfileAssociationList` (RVA `0x48370`),
//!   `DccwGetGamutSize` (RVA `0x4bce0`, area helper `0x4bb58`):
//!   16-byte `{ LPWSTR multi_sz; DWORD cch; }` monitor association list lifecycle with
//!   `WcsGetUsePerUserProfiles` gating for `USER` scope; `DccwGetGamutSize(HPROFILE, *mut f32)`
//!   transforms RGB primaries to CIE xy and computes `powf(0.5 * p * (p - a) * (p - b) * (p - c), 0.5)`.
//! - `ColorCplInitialize` (`0x27c30`), `ColorCplUninitialize` (`0x46180`),
//!   `ColorCplGetDefaultProfileScope` (`0x45320`), `ColorCplGetDefaultRenderingIntentScope` (`0x45450`),
//!   `ColorCplGetProfileProperties` (`0x454d0` -> `0x1ec34` / `0x55a24`),
//!   `ColorCplReleaseProfileProperties` (`0x45cc0` -> `0x4528c`),
//!   `ColorCplSetUsePerUserProfiles` (`0x45ff0`),
//!   `ColorCplHasSystemWideAssociationListChanged` (`0x45500`),
//!   `ColorCplResetSystemWideAssociationListChangedWarning` (`0x45cf0`),
//!   `ColorCplOverwritePerUserAssociationList` (`0x45b90`),
//!   `ColorCplMergeAssociationLists` (`0x45ad0`),
//!   `ColorCplSaveAssociationList` (`0x45d90`),
//!   `ColorCplLoadAssociationList` (`0x455d0`).
//!
//! # Documented omissions
//! - `InternalRefreshCalibration` (`0x1e440`): pushes physical display calibration LUTs;
//!   omitted rather than returning inert success without host display hardware mutation.
//! - `auth175` handles the guest policy query and `colors187` handles two-profile
//!   preview CRDs separately from the single-profile conversion below.

use super::*;
use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegOpenKeyExW};
use crate::kernel32::memory::{GetProcessHeap, HeapAlloc, HeapFree};
use crate::misc::gdi32::guest_buffer;
use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
use crate::ntdll::{NtRenameKey, RtlNtStatusToDosError, UNICODE_STRING};
use crate::user32::guest::{text, valid};
use std::fmt::Write as _;
use std::ptr::{null, null_mut};

const SCOPE_SYSTEM: u32 = 0;
const SCOPE_USER: u32 = 1;

const CLASS_SCANNER: u32 = u32::from_be_bytes(*b"scnr");
const CLASS_PRINTER: u32 = u32::from_be_bytes(*b"prtr");
const CLASS_COLORSPACE: u32 = u32::from_be_bytes(*b"spac");
const CLASS_CAMP: u32 = u32::from_be_bytes(*b"camp");
const CLASS_GMMP: u32 = u32::from_be_bytes(*b"gmmp");

const CPT_ICC: u32 = 0;
const CPT_DMP: u32 = 1;
const CPT_CAMP: u32 = 2;
const CPT_GMMP: u32 = 3;

const CPST_RGB: u32 = 5;
const CPST_CUSTOM: u32 = 6;

const ERROR_PROFILE_NOT_FOUND: u32 = 2016;
const ERROR_MR_MID_NOT_FOUND: u32 = 0x13d;

const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as HRESULT;
const COLORCPL_E_PER_USER_DISABLED: HRESULT = 0x8004_0002u32 as HRESULT;
const COLORCPL_E_INVALID_FILE: HRESULT = 0x8004_0005u32 as HRESULT;
const COLORCPL_E_PARTIAL_ASSOCIATION: HRESULT = 0x8004_0006u32 as HRESULT;
const COLORCPL_E_NOT_INITIALIZED: HRESULT = 0x8004_0009u32 as HRESULT;

const COINIT_MULTITHREADED: u32 = 0x0;
const COINIT_APARTMENTTHREADED: u32 = 0x2;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_WRITE: u32 = 0x0002_0006;
const DISPLAY_SAM_READ: u32 = 0x0002_0001;
const DISPLAY_SAM_WRITE: u32 = 0x0002_0007;

const MONITOR_CLASS_GUID: &str = "{4D36E96E-E325-11CE-BFC1-08002BE10318}";
const DISPLAY_CLASS_REG_ROOT: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4D36E96E-E325-11CE-BFC1-08002BE10318}";
const ICM_REG_ROOT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM";

const PS2_LCS_MIN_BUFFER: u32 = 0x800;
const MAX_ICC_BYTES: usize = 64 * 1024 * 1024;
const MAX_DEVICE_CONFIG_BYTES: usize = 64 * 1024;
const MAX_ASSOC_FILE_BYTES: usize = 1024 * 1024;

const TAG_DMND: u32 = u32::from_be_bytes(*b"dmnd");
const TAG_DMDD: u32 = u32::from_be_bytes(*b"dmdd");

const COLORCPL_PROPS_SIZE: usize = 0xa8;
const PROP_SIZE: u32 = 0x0001;
const PROP_DATETIME: u32 = 0x0002;
const PROP_COPYRIGHT: u32 = 0x0004;
const PROP_AUTHOR: u32 = 0x0008;
const PROP_DESCRIPTION: u32 = 0x0010;
const PROP_TITLE: u32 = 0x0020;
const PROP_MANUFACTURER: u32 = 0x0040;
const PROP_MODEL: u32 = 0x0080;
const PROP_VERSION: u32 = 0x0100;
const PROP_TYPE: u32 = 0x0200;
const PROP_CLASS: u32 = 0x0800;
const PROP_CMM: u32 = 0x1000;
const PROP_PCS: u32 = 0x2000;
const PROP_DATA_SPACE: u32 = 0x4000;

#[repr(C)]
#[derive(Clone, Copy)]
struct DccwAssocList {
    multi_sz: LPWSTR,
    cch: u32,
    _pad: u32,
}
const _: () = assert!(std::mem::size_of::<DccwAssocList>() == 16);

#[derive(Default)]
struct RetailState {
    /// Guest-local `ProfileEnumMode` / config blobs keyed by `(scope, device_class, device_lower)`.
    device_config: HashMap<(u32, u32, String), Vec<u8>>,
    /// Advanced Color (HDR/WCG) profile associations keyed by `(scope, device_lower)`.
    ac_associations: HashMap<(u32, String), Vec<String>>,
    /// System-wide list snapshots captured when per-user profiles are enabled/reset/synced.
    /// Keyed by `(device_class, device_lower, advanced_color)`.
    system_snapshots: HashMap<(u32, String, bool), Vec<String>>,
    /// Live `DccwCreateDisplayProfileAssociationList` heap allocations.
    dccw_lists: HashMap<usize, (usize, u32)>,
    /// Live heap strings allocated by `ColorCplGetProfileProperties`.
    prop_strings: HashSet<usize>,
}

static RETAIL_STATE: OnceLock<Mutex<RetailState>> = OnceLock::new();

fn retail_state() -> &'static Mutex<RetailState> {
    RETAIL_STATE.get_or_init(|| Mutex::new(RetailState::default()))
}

#[inline]
fn hr_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        S_OK
    } else if (err as i32) < 0 {
        err as HRESULT
    } else {
        (0x8007_0000u32 | (err & 0xffff)) as HRESULT
    }
}

#[inline]
fn fail_bool(err: u32) -> BOOL {
    set_last_error(err);
    FALSE
}

#[inline]
fn is_device_class(class: u32) -> bool {
    matches!(class, CLASS_MONITOR | CLASS_PRINTER | CLASS_SCANNER)
}

#[inline]
fn is_config_class(class: u32) -> bool {
    is_device_class(class) || matches!(class, CLASS_COLORSPACE | CLASS_CAMP | CLASS_GMMP)
}

unsafe fn read_nonempty_wide(ptr: LPCWSTR, max_units: usize) -> Option<String> {
    text(ptr.cast(), false, max_units).filter(|s| !s.is_empty())
}

unsafe fn heap_alloc_zero(bytes: usize) -> *mut c_void {
    let heap = GetProcessHeap();
    if heap.is_null() {
        return null_mut();
    }
    HeapAlloc(heap, HEAP_ZERO_MEMORY, bytes)
}

unsafe fn heap_free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let heap = GetProcessHeap();
    if !heap.is_null() {
        let _ = HeapFree(heap, 0, ptr);
    }
}

unsafe fn alloc_wide_heap_string(s: &str) -> Option<LPWSTR> {
    let wide = strings::to_wide_z(s);
    let byte_len = wide.len().checked_mul(2)?;
    let mem = heap_alloc_zero(byte_len) as LPWSTR;
    if mem.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), mem.cast::<u8>(), byte_len);
    Some(mem)
}

unsafe fn alloc_multi_sz_heap(names: &[String]) -> Option<(LPWSTR, u32)> {
    if names.is_empty() {
        return Some((null_mut(), 0));
    }
    let mut wide: Vec<u16> = Vec::new();
    for name in names {
        if name.is_empty() {
            continue;
        }
        wide.extend(name.encode_utf16());
        wide.push(0);
    }
    if wide.is_empty() {
        return Some((null_mut(), 0));
    }
    wide.push(0);
    let cch = u32::try_from(wide.len()).ok()?;
    let byte_len = wide.len().checked_mul(2)?;
    let mem = heap_alloc_zero(byte_len) as LPWSTR;
    if mem.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), mem.cast::<u8>(), byte_len);
    Some((mem, cch))
}

unsafe fn parse_multi_sz_guest(ptr: LPCWSTR, cch: u32) -> Option<Vec<String>> {
    if cch == 0 {
        return Some(Vec::new());
    }
    let count = cch as usize;
    let byte_len = count.checked_mul(2)?;
    if byte_len > MAX_ASSOC_FILE_BYTES || !valid(ptr as usize, byte_len, false) {
        return None;
    }
    let mut words = Vec::with_capacity(count);
    let bytes_ptr = ptr.cast::<u8>();
    for i in 0..count {
        let lo = bytes_ptr.add(i * 2).read_unaligned();
        let hi = bytes_ptr.add(i * 2 + 1).read_unaligned();
        words.push(u16::from_le_bytes([lo, hi]));
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < words.len() {
        if words[start] == 0 {
            break;
        }
        let mut end = start;
        while end < words.len() && words[end] != 0 {
            end += 1;
        }
        let entry = String::from_utf16_lossy(&words[start..end]);
        if !entry.is_empty() {
            out.push(entry);
        }
        start = end.saturating_add(1);
    }
    Some(out)
}

unsafe fn query_wcs_per_user(device: &str, class: u32) -> Result<bool, HRESULT> {
    let dev_w = strings::to_wide_z(device);
    let mut enabled: BOOL = FALSE;
    if WcsGetUsePerUserProfiles(dev_w.as_ptr(), class, &mut enabled) == FALSE {
        return Err(hr_from_win32(crate::teb::last_error()));
    }
    Ok(enabled != FALSE)
}

unsafe fn get_association_list(scope: u32, device: &str, advanced_color: bool) -> Vec<String> {
    let key = device.to_ascii_lowercase();
    if advanced_color {
        return retail_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ac_associations
            .get(&(scope, key))
            .cloned()
            .unwrap_or_default();
    }
    if scope == SCOPE_SYSTEM {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .device_associations
            .get(&key)
            .cloned()
            .unwrap_or_default()
    } else {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
            .user_profiles(&key)
    }
}

/// Replaces the association list for `(scope, device, advanced_color)`.
/// Returns the number of profile names that failed to associate (e.g., not installed).
unsafe fn replace_association_list(
    scope: u32,
    device: &str,
    advanced_color: bool,
    profiles: &[String],
) -> usize {
    let key = device.to_ascii_lowercase();

    // Resolve one catalog snapshot before replacing either list. Preserve
    // last-occurrence ordering: the last associated profile is the default.
    let catalog: HashMap<_, _> = collect_candidate_profiles()
        .into_iter()
        .map(|(name, _)| (name.to_ascii_lowercase(), name))
        .collect();
    let mut installed = Vec::new();
    let mut seen = HashSet::new();
    let mut failed = 0;
    for name in profiles.iter().rev() {
        let base = basename_str(name).to_ascii_lowercase();
        if let Some(canonical) = catalog.get(&base) {
            if seen.insert(base) {
                installed.push(canonical.clone());
            }
        } else {
            failed += 1;
        }
    }
    installed.reverse();
    if advanced_color {
        let mut rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
        rs.ac_associations.insert((scope, key), installed);
    } else {
        wcs::replace_profiles(scope, &key, installed);
    }
    failed
}

fn lists_equal_ci(a: &[String], b: &[String]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.eq_ignore_ascii_case(y))
}

unsafe fn update_system_snapshots(device: &str, class: u32) {
    let key = device.to_ascii_lowercase();
    let sdr = get_association_list(SCOPE_SYSTEM, device, false);
    let ac = get_association_list(SCOPE_SYSTEM, device, true);
    let mut rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
    rs.system_snapshots.insert((class, key.clone(), false), sdr);
    rs.system_snapshots.insert((class, key, true), ac);
}

// ---------------------------------------------------------------------------
// Group 1: PostScript Level 2 internal generators
// ---------------------------------------------------------------------------

fn format_ps2_gamma(raw_16_16: u32, out: &mut String) {
    let v = (raw_16_16 as i32 as f64) / 65536.0;
    let rounded = (v * 10000.0 + 0.5).floor() / 10000.0;
    let mut s = format!("{rounded:.4}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s.is_empty() || s == "-0" {
        out.push('0');
    } else {
        out.push_str(&s);
    }
}

fn format_ps2_fxpt2dot30(raw: u32, out: &mut String) {
    let int_part = raw >> 30;
    let _ = write!(out, "{int_part}");
    let mut frac = raw & 0x3fff_ffff;
    if frac != 0 {
        out.push('.');
        for _ in 0..10 {
            if frac == 0 {
                break;
            }
            let prod = (frac as u64) * 10;
            let digit = (prod >> 30) as u8;
            out.push((b'0' + digit) as char);
            frac = (prod as u32) & 0x3fff_ffff;
        }
    }
    out.push(' ');
}

/// Retail `InternalGetPS2CSAFromLCS` (RVA `0x353a0`).
pub unsafe extern "win64" fn InternalGetPS2CSAFromLCS(
    lcs: *const c_void,
    buffer: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !valid(
        lcs as usize,
        std::mem::size_of::<LogColorSpacePrefix>(),
        false,
    ) || !valid(size as usize, 4, true)
    {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }
    if buffer.is_null() {
        size.write_unaligned(PS2_LCS_MIN_BUFFER);
        return TRUE;
    }
    let cap = size.read_unaligned();
    if cap < PS2_LCS_MIN_BUFFER {
        return fail_bool(ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest_buffer(buffer, cap as usize, true) {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }

    let pfx = (lcs as *const LogColorSpacePrefix).read_unaligned();
    let mut ps = String::with_capacity(256);
    ps.push_str("\r\n[/CIEBasedABC << /DecodeLMN [{");
    format_ps2_gamma(pfx.gamma_red, &mut ps);
    ps.push_str(" exp} bind {");
    format_ps2_gamma(pfx.gamma_green, &mut ps);
    ps.push_str(" exp} bind {");
    format_ps2_gamma(pfx.gamma_blue, &mut ps);
    ps.push_str(" exp} bind ]/WhitePoint [0.9642 1 0.8249] /MatrixLMN [");
    for v in [
        pfx.red.x as u32,
        pfx.red.y as u32,
        pfx.red.z as u32,
        pfx.green.x as u32,
        pfx.green.y as u32,
        pfx.green.z as u32,
        pfx.blue.x as u32,
        pfx.blue.y as u32,
        pfx.blue.z as u32,
    ] {
        format_ps2_fxpt2dot30(v, &mut ps);
    }
    ps.push_str("]>>]");

    let bytes = ps.as_bytes();
    if bytes.len() > cap as usize {
        return fail_bool(ERROR_INSUFFICIENT_BUFFER);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
    size.write_unaligned(bytes.len() as u32);
    TRUE
}

unsafe fn open_raw_icc_memory_profile(profile_data: *const u8) -> Result<HANDLE, u32> {
    if profile_data.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !valid(profile_data as usize, 132, false) {
        return Err(ERROR_INVALID_PROFILE);
    }
    let mut prefix = [0u8; 132];
    std::ptr::copy_nonoverlapping(profile_data, prefix.as_mut_ptr(), 132);

    let sig = u32::from_be_bytes([prefix[36], prefix[37], prefix[38], prefix[39]]);
    let declared_len = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
    let tag_count =
        u32::from_be_bytes([prefix[128], prefix[129], prefix[130], prefix[131]]) as usize;
    let Some(table_end) = tag_count
        .checked_mul(12)
        .and_then(|n| 132usize.checked_add(n))
    else {
        return Err(ERROR_INVALID_PROFILE);
    };
    if sig != ICC_SIGNATURE
        || declared_len < 132
        || declared_len > MAX_ICC_BYTES
        || table_end > declared_len
        || !valid(profile_data as usize, declared_len, false)
    {
        return Err(ERROR_INVALID_PROFILE);
    }

    let mut copy = vec![0u8; declared_len];
    std::ptr::copy_nonoverlapping(profile_data, copy.as_mut_ptr(), declared_len);
    if !is_valid_icc_profile(&copy) {
        return Err(ERROR_INVALID_PROFILE);
    }
    let prof = PROFILE {
        dw_type: PROFILE_MEMBUFFER,
        p_profile_data: copy.as_mut_ptr() as *mut c_void,
        cb_data_size: declared_len as u32,
    };
    let h = OpenColorProfileW(&prof, PROFILE_READ, 0, 3);
    if h.is_null() {
        return Err(crate::teb::last_error());
    }
    Ok(h)
}

/// Retail `InternalGetPS2ColorRenderingDictionary` (RVA `0x35740`).
pub unsafe extern "win64" fn InternalGetPS2ColorRenderingDictionary(
    profile_data: *const u8,
    intent: u32,
    buffer: *mut u8,
    size: *mut u32,
    binary: *mut BOOL,
) -> BOOL {
    let handle = match open_raw_icc_memory_profile(profile_data) {
        Ok(h) => h,
        Err(err) => return fail_bool(err),
    };
    let ok = postscript::request(
        handle,
        intent,
        postscript::Operand::Dictionary,
        buffer,
        size,
        binary,
    );
    let saved_err = if ok == FALSE {
        crate::teb::last_error()
    } else {
        0
    };
    let _ = CloseColorProfile(handle);
    if ok == FALSE {
        set_last_error(saved_err);
    }
    ok
}

/// Retail `InternalGetPS2ColorSpaceArray` (RVA `0x35b00`).
pub unsafe extern "win64" fn InternalGetPS2ColorSpaceArray(
    profile_data: *const u8,
    intent: u32,
    csa_type: u32,
    buffer: *mut u8,
    size: *mut u32,
    binary: *mut BOOL,
) -> BOOL {
    let handle = match open_raw_icc_memory_profile(profile_data) {
        Ok(h) => h,
        Err(err) => return fail_bool(err),
    };
    let ok = postscript::request(
        handle,
        intent,
        postscript::Operand::Space(csa_type),
        buffer,
        size,
        binary,
    );
    let saved_err = if ok == FALSE {
        crate::teb::last_error()
    } else {
        0
    };
    let _ = CloseColorProfile(handle);
    if ok == FALSE {
        set_last_error(saved_err);
    }
    ok
}

// ---------------------------------------------------------------------------
// Group 2: Device config, WCS internal associate, display keys, device rename
// ---------------------------------------------------------------------------

fn config_probe_classes(class: u32) -> &'static [u32] {
    match class {
        CLASS_MONITOR => &[CLASS_MONITOR],
        CLASS_PRINTER => &[CLASS_PRINTER],
        CLASS_SCANNER => &[CLASS_SCANNER],
        CLASS_COLORSPACE | CLASS_CAMP | CLASS_GMMP => {
            &[CLASS_MONITOR, CLASS_PRINTER, CLASS_SCANNER]
        }
        _ => &[],
    }
}

/// Retail `InternalGetDeviceConfig` (RVA `0x2a2c0`).
pub unsafe extern "win64" fn InternalGetDeviceConfig(
    scope: u32,
    device: LPCWSTR,
    device_class: u32,
    config_type: u32,
    data: *mut u8,
    size: *mut u32,
) -> BOOL {
    if scope > SCOPE_USER
        || config_type != 1
        || !is_config_class(device_class)
        || !valid(size as usize, 4, true)
    {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return fail_bool(ERROR_INVALID_PARAMETER);
    };
    let key = dev.to_ascii_lowercase();
    let classes = config_probe_classes(device_class);

    let payload = {
        let rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
        let find_in_scope = |s: u32| -> Option<Vec<u8>> {
            for &cls in classes {
                if let Some(bytes) = rs.device_config.get(&(s, cls, key.clone())) {
                    return Some(bytes.clone());
                }
            }
            None
        };
        if scope == SCOPE_USER {
            find_in_scope(SCOPE_USER).or_else(|| find_in_scope(SCOPE_SYSTEM))
        } else {
            find_in_scope(SCOPE_SYSTEM)
        }
    };

    let Some(bytes) = payload else {
        return fail_bool(ERROR_FILE_NOT_FOUND);
    };
    let needed = bytes.len() as u32;
    let cap = size.read_unaligned();
    if data.is_null() || cap < needed {
        size.write_unaligned(needed);
        return fail_bool(ERROR_INSUFFICIENT_BUFFER);
    }
    if !guest_buffer(data, bytes.len(), true) {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
    }
    size.write_unaligned(needed);
    TRUE
}

/// Retail `InternalSetDeviceConfig` (RVA `0x43710`).
pub unsafe extern "win64" fn InternalSetDeviceConfig(
    scope: u32,
    device: LPCWSTR,
    device_class: u32,
    config_type: u32,
    data: *const u8,
    size: u32,
) -> BOOL {
    if scope > SCOPE_USER
        || config_type != 1
        || !is_config_class(device_class)
        || (size as usize) > MAX_DEVICE_CONFIG_BYTES
    {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return fail_bool(ERROR_INVALID_PARAMETER);
    };
    let len = size as usize;
    let mut payload = Vec::with_capacity(len);
    if len > 0 {
        if !guest_buffer(data, len, false) {
            return fail_bool(ERROR_INVALID_PARAMETER);
        }
        payload.resize(len, 0);
        std::ptr::copy_nonoverlapping(data, payload.as_mut_ptr(), len);
    }

    let key = dev.to_ascii_lowercase();
    let classes = config_probe_classes(device_class);
    let mut rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
    let target_class = classes
        .iter()
        .copied()
        .find(|&cls| rs.device_config.contains_key(&(scope, cls, key.clone())))
        .unwrap_or(classes[0]);
    rs.device_config.insert((scope, target_class, key), payload);
    TRUE
}

/// Retail `InternalWcsAssociateColorProfileWithDevice` (RVA `0x2c850`).
pub unsafe extern "win64" fn InternalWcsAssociateColorProfileWithDevice(
    scope: u32,
    profile: LPCWSTR,
    device: LPCWSTR,
    set_as_default: BOOL,
    advanced_color: BOOL,
) -> BOOL {
    if scope > SCOPE_USER {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }
    let (Some(prof_name), Some(dev_name)) = (
        read_nonempty_wide(profile, 4096),
        read_nonempty_wide(device, 4096),
    ) else {
        return fail_bool(ERROR_INVALID_PARAMETER);
    };
    let Some((base, _)) = catalog::installed(&prof_name) else {
        return fail_bool(ERROR_PROFILE_NOT_FOUND);
    };
    let key = dev_name.to_ascii_lowercase();

    if advanced_color != FALSE {
        let mut rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
        let list = rs.ac_associations.entry((scope, key)).or_default();
        list.retain(|n| !n.eq_ignore_ascii_case(&base));
        if set_as_default != FALSE || list.is_empty() {
            list.push(base);
        } else {
            list.insert(0, base);
        }
        return TRUE;
    }

    let current = get_association_list(scope, &dev_name, false);
    if set_as_default != FALSE || current.is_empty() {
        if WcsAssociateColorProfileWithDevice(scope, profile, device) == FALSE {
            return FALSE;
        }
        return TRUE;
    }

    // Preserve the current default (last element) by placing the newly associated
    // profile ahead of it.
    let mut updated = current;
    updated.retain(|n| !n.eq_ignore_ascii_case(&base));
    updated.insert(0, base);
    let failed = replace_association_list(scope, &dev_name, false, &updated);
    if failed != 0 {
        return fail_bool(ERROR_PROFILE_NOT_FOUND);
    }
    TRUE
}

fn rename_class_subpath(class: u32) -> Option<&'static str> {
    match class {
        CLASS_MONITOR => Some(r"ProfileAssociations\Display"),
        CLASS_PRINTER => Some(r"ProfileAssociations\Print"),
        CLASS_SCANNER => Some(r"ProfileAssociations\Capture"),
        _ => None,
    }
}

/// Retail `DeviceRenameEvent` (RVA `0x3f6d0`).
pub unsafe extern "win64" fn DeviceRenameEvent(
    device_class: u32,
    old_name: LPCWSTR,
    new_name: LPCWSTR,
) -> BOOL {
    let Some(class_sub) = rename_class_subpath(device_class) else {
        return fail_bool(ERROR_INVALID_PARAMETER);
    };
    let (Some(old_s), Some(new_s)) = (
        read_nonempty_wide(old_name, 4096),
        read_nonempty_wide(new_name, 4096),
    ) else {
        return fail_bool(ERROR_INVALID_PARAMETER);
    };
    if old_s == new_s {
        return TRUE;
    }

    // Rename per-user guest registry key if present (missing key still succeeds).
    let reg_path = format!(r"{ICM_REG_ROOT}\{class_sub}\{old_s}");
    let reg_path_w = strings::to_wide_z(&reg_path);
    let mut hkey: HANDLE = null_mut();
    let open_rc = RegOpenKeyExW(
        HKEY_CURRENT_USER,
        reg_path_w.as_ptr(),
        0,
        KEY_WRITE,
        &mut hkey,
    );
    if open_rc == 0 && !hkey.is_null() {
        let mut new_w = strings::to_wide_z(&new_s);
        let byte_len = new_s.encode_utf16().count().saturating_mul(2);
        let Ok(len16) = u16::try_from(byte_len) else {
            let _ = RegCloseKey(hkey);
            return fail_bool(0x216); // ERROR_ARITHMETIC_OVERFLOW
        };
        let mut us = UNICODE_STRING {
            len: len16,
            max: len16.saturating_add(2),
            buf: new_w.as_mut_ptr(),
        };
        let status = NtRenameKey(hkey, &mut us);
        let _ = RegCloseKey(hkey);
        if status < 0 {
            let dos = RtlNtStatusToDosError(status);
            let err = if dos == ERROR_MR_MID_NOT_FOUND {
                status as u32
            } else {
                dos
            };
            return fail_bool(err);
        }
    } else if open_rc != ERROR_FILE_NOT_FOUND {
        return fail_bool(open_rc);
    }

    // Migrate guest in-memory associations, snapshots, and config entries.
    let old_key = old_s.to_ascii_lowercase();
    let new_key = new_s.to_ascii_lowercase();
    if old_key != new_key {
        let moved = {
            let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
            g.settings.rename_device(&old_key, &new_key, device_class);
            g.device_associations.remove(&old_key).map(|list| {
                g.device_associations.insert(new_key.clone(), list.clone());
                list
            })
        };
        if let Some(list) = moved {
            spool::publish(&old_key, &[]);
            spool::publish(&new_key, &list);
        }
        let mut rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
        for scope in [SCOPE_SYSTEM, SCOPE_USER] {
            if let Some(cfg) = rs
                .device_config
                .remove(&(scope, device_class, old_key.clone()))
            {
                rs.device_config
                    .insert((scope, device_class, new_key.clone()), cfg);
            }
            if let Some(ac) = rs.ac_associations.remove(&(scope, old_key.clone())) {
                rs.ac_associations.insert((scope, new_key.clone()), ac);
            }
        }
        for ac in [false, true] {
            if let Some(snap) = rs
                .system_snapshots
                .remove(&(device_class, old_key.clone(), ac))
            {
                rs.system_snapshots
                    .insert((device_class, new_key.clone(), ac), snap);
            }
        }
    }

    TRUE
}

/// Retail `OpenDisplay` (RVA `0x1f4f0`).
pub unsafe extern "win64" fn OpenDisplay(
    device: LPCWSTR,
    out_key: *mut HANDLE,
    _reserved: usize,
    read_only: BOOL,
) -> BOOL {
    if !valid(out_key as usize, std::mem::size_of::<HANDLE>(), true) {
        return fail_bool(ERROR_INVALID_PARAMETER);
    }
    out_key.write_unaligned(null_mut());
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return fail_bool(ERROR_INVALID_PARAMETER);
    };
    let upper = dev.to_ascii_uppercase();
    if !upper.contains(MONITOR_CLASS_GUID) {
        return FALSE;
    }
    let suffix = match dev.rfind('\\') {
        Some(pos) if pos + 1 < dev.len() => &dev[pos + 1..],
        _ => "0000",
    };
    if suffix.is_empty() || suffix.len() > 200 {
        return FALSE;
    }
    let full_key = format!(r"{DISPLAY_CLASS_REG_ROOT}\{suffix}");
    let full_key_w = strings::to_wide_z(&full_key);
    let sam = if read_only != FALSE {
        DISPLAY_SAM_READ
    } else {
        DISPLAY_SAM_WRITE
    };
    let mut hkey: HANDLE = null_mut();
    let rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        full_key_w.as_ptr(),
        0,
        null_mut(),
        0,
        sam,
        null_mut(),
        &mut hkey,
        null_mut(),
    );
    if rc != 0 {
        set_last_error(rc);
        return FALSE;
    }
    out_key.write_unaligned(hkey);
    (!hkey.is_null()) as BOOL
}

/// Retail `CloseDisplay` (RVA `0x205d0`).
pub unsafe extern "win64" fn CloseDisplay(display_key: HANDLE) -> BOOL {
    let rc = RegCloseKey(display_key);
    set_last_error(rc);
    (rc == 0) as BOOL
}

// ---------------------------------------------------------------------------
// Group 3: DCCW (Display Color Calibration Wizard)
// ---------------------------------------------------------------------------

/// Retail `DccwCreateDisplayProfileAssociationList` (RVA `0x482e0`).
pub unsafe extern "win64" fn DccwCreateDisplayProfileAssociationList(
    out_list: *mut *mut c_void,
) -> HRESULT {
    if !valid(out_list as usize, std::mem::size_of::<*mut c_void>(), true) {
        return E_INVALIDARG;
    }
    out_list.write_unaligned(null_mut());
    let ptr = heap_alloc_zero(std::mem::size_of::<DccwAssocList>());
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    retail_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dccw_lists
        .insert(ptr as usize, (0, 0));
    out_list.write_unaligned(ptr);
    S_OK
}

/// Retail `DccwReleaseDisplayProfileAssociationList` (RVA `0x48340`).
pub unsafe extern "win64" fn DccwReleaseDisplayProfileAssociationList(list: *mut c_void) {
    if list.is_null() {
        return;
    }
    let known = retail_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dccw_lists
        .remove(&(list as usize));

    // Guest-visible fields are not proof of allocation ownership.
    if let Some((owned, _)) = known {
        if owned != 0 {
            heap_free(owned as LPVOID);
        }
        heap_free(list);
    }
}

/// Retail `DccwGetDisplayProfileAssociationList` (RVA `0x48330` -> `0x481f0`).
pub unsafe extern "win64" fn DccwGetDisplayProfileAssociationList(
    list: *mut c_void,
    scope: u32,
    device: LPCWSTR,
) -> HRESULT {
    if !retail_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dccw_lists
        .contains_key(&(list as usize))
        || !valid(list as usize, std::mem::size_of::<DccwAssocList>(), true)
        || scope > SCOPE_USER
    {
        return E_INVALIDARG;
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return E_INVALIDARG;
    };
    if scope == SCOPE_USER
        && !match query_wcs_per_user(&dev, CLASS_MONITOR) {
            Ok(enabled) => enabled,
            Err(hr) => return hr,
        }
    {
        return S_OK;
    }
    let profiles = get_association_list(scope, &dev, false);
    let Some((new_buf, cch)) = alloc_multi_sz_heap(&profiles) else {
        return E_OUTOFMEMORY;
    };

    let mut rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(owned) = rs.dccw_lists.get_mut(&(list as usize)) else {
        drop(rs);
        heap_free(new_buf.cast());
        return E_INVALIDARG;
    };
    let (old, _) = std::mem::replace(owned, (new_buf as usize, cch));
    (list as *mut DccwAssocList).write_unaligned(DccwAssocList {
        multi_sz: new_buf,
        cch,
        _pad: 0,
    });
    drop(rs);
    if old != 0 {
        heap_free(old as LPVOID);
    }
    S_OK
}

/// Retail `DccwSetDisplayProfileAssociationList` (RVA `0x48370`).
pub unsafe extern "win64" fn DccwSetDisplayProfileAssociationList(
    list: *mut c_void,
    scope: u32,
    device: LPCWSTR,
) -> HRESULT {
    if !retail_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dccw_lists
        .contains_key(&(list as usize))
        || !valid(list as usize, std::mem::size_of::<DccwAssocList>(), false)
        || scope > SCOPE_USER
    {
        return E_INVALIDARG;
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return E_INVALIDARG;
    };
    if scope == SCOPE_USER
        && !match query_wcs_per_user(&dev, CLASS_MONITOR) {
            Ok(enabled) => enabled,
            Err(hr) => return hr,
        }
    {
        return S_OK;
    }

    let rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(&(owned, capacity)) = rs.dccw_lists.get(&(list as usize)) else {
        return E_INVALIDARG;
    };
    let header = (list as *const DccwAssocList).read_unaligned();
    if header.multi_sz as usize != owned || header.cch > capacity {
        return E_INVALIDARG;
    }
    let Some(names) = parse_multi_sz_guest(header.multi_sz, header.cch) else {
        return E_INVALIDARG;
    };
    drop(rs);
    if replace_association_list(scope, &dev, false, &names) != 0 {
        return COLORCPL_E_PARTIAL_ASSOCIATION;
    }
    S_OK
}

/// Retail `DccwGetGamutSize` (RVA `0x4bce0`, area helper `0x4bb58`).
pub unsafe extern "win64" fn DccwGetGamutSize(profile: HANDLE, gamut_size: *mut f32) -> HRESULT {
    if !valid(gamut_size as usize, 4, true) {
        return E_INVALIDARG;
    }
    let Some(obj) = get_profile(profile) else {
        return hr_from_win32(ERROR_INVALID_PROFILE);
    };
    let model = {
        let p = obj.lock().unwrap_or_else(|e| e.into_inner());
        if p.model.data_space != SPACE_RGB {
            return E_INVALIDARG;
        }
        p.model.clone()
    };

    let xy = |rgb: [f64; 3]| -> Option<[f32; 2]> {
        let xyz = model.rgb_to_xyz(rgb);
        let sum = (xyz[0] + xyz[1] + xyz[2]) as f32;
        if !sum.is_finite() || sum <= 0.0 {
            return None;
        }
        Some([(xyz[0] as f32) / sum, (xyz[1] as f32) / sum])
    };
    let (Some(r), Some(g), Some(b)) = (
        xy([1.0, 0.0, 0.0]),
        xy([0.0, 1.0, 0.0]),
        xy([0.0, 0.0, 1.0]),
    ) else {
        return E_FAIL;
    };

    let dist = |p0: [f32; 2], p1: [f32; 2]| -> f32 {
        let dx = p0[0] - p1[0];
        let dy = p0[1] - p1[1];
        (dx * dx + dy * dy).sqrt()
    };
    let a = dist(r, g);
    let b_len = dist(g, b);
    let c = dist(b, r);
    // Exact retail formula from `mscms!0x4bb58`: powf(0.5 * p * (p - a) * (p - b) * (p - c), 0.5).
    let p = a + b_len + c;
    let prod = (p * 0.5f32) * (p - a) * (p - b_len) * (p - c);
    let size = if prod > 0.0 { prod.powf(0.5f32) } else { 0.0 };
    gamut_size.write_unaligned(size);
    S_OK
}

// ---------------------------------------------------------------------------
// Group 4: ColorCpl (Color Control Panel)
// ---------------------------------------------------------------------------

thread_local! {
    static CPL_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn cpl_initialized() -> bool {
    CPL_DEPTH.get() != 0
}

/// Retail `ColorCplInitialize` (RVA `0x27c30`).
pub unsafe extern "win64" fn ColorCplInitialize() -> HRESULT {
    let mut hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
    if hr == RPC_E_CHANGED_MODE {
        hr = CoInitializeEx(null_mut(), COINIT_MULTITHREADED);
    }
    if hr >= 0 {
        CPL_DEPTH.set(CPL_DEPTH.get() + 1);
    }
    hr
}

/// Retail `ColorCplUninitialize` (RVA `0x46180`).
pub unsafe extern "win64" fn ColorCplUninitialize() {
    if let Some(n) = CPL_DEPTH.get().checked_sub(1) {
        CPL_DEPTH.set(n);
        CoUninitialize();
    }
}

unsafe fn query_default_profile_name(
    scope: u32,
    ty: u32,
    subtype: u32,
    id: u32,
) -> Result<String, u32> {
    let mut bytes: u32 = 0;
    if WcsGetDefaultColorProfileSize(scope, null(), ty, subtype, id, &mut bytes) == FALSE {
        return Err(crate::teb::last_error());
    }
    let words = (bytes as usize) / 2;
    let mut buf = vec![0u16; words.max(1)];
    if WcsGetDefaultColorProfile(scope, null(), ty, subtype, id, bytes, buf.as_mut_ptr()) == FALSE {
        return Err(crate::teb::last_error());
    }
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..nul]))
}

/// Retail `ColorCplGetDefaultProfileScope` (RVA `0x45320`).
pub unsafe extern "win64" fn ColorCplGetDefaultProfileScope(
    profile_type: u32,
    subtype: u32,
    profile_id: u32,
    scope: *mut u32,
) -> HRESULT {
    if !valid(scope as usize, 4, true) {
        return E_INVALIDARG;
    }
    match profile_type {
        CPT_ICC | CPT_DMP => {
            if !matches!(subtype, CPST_RGB | CPST_CUSTOM) {
                return E_INVALIDARG;
            }
        }
        CPT_CAMP => {}
        CPT_GMMP => {
            if subtype > 3 {
                return E_INVALIDARG;
            }
        }
        _ => return E_INVALIDARG,
    }
    if profile_type != CPT_ICC {
        return hr_from_win32(ERROR_FILE_NOT_FOUND);
    }

    let user_res = query_default_profile_name(SCOPE_USER, CPT_ICC, subtype, profile_id);
    let sys_res = query_default_profile_name(SCOPE_SYSTEM, CPT_ICC, subtype, profile_id);
    match (user_res, sys_res) {
        (Ok(u), Ok(s)) => {
            let resolved = if !u.eq_ignore_ascii_case(&s) {
                SCOPE_USER
            } else {
                SCOPE_SYSTEM
            };
            scope.write_unaligned(resolved);
            S_OK
        }
        (Ok(_), Err(_)) => {
            scope.write_unaligned(SCOPE_USER);
            S_OK
        }
        (Err(_), Ok(_)) => {
            scope.write_unaligned(SCOPE_SYSTEM);
            S_OK
        }
        (Err(e), Err(_)) => hr_from_win32(if e == ERROR_PROFILE_NOT_FOUND {
            ERROR_FILE_NOT_FOUND
        } else {
            e
        }),
    }
}

/// Retail `ColorCplGetDefaultRenderingIntentScope` (RVA `0x45450`).
pub unsafe extern "win64" fn ColorCplGetDefaultRenderingIntentScope(scope: *mut u32) -> HRESULT {
    if !valid(scope as usize, 4, true) {
        return E_INVALIDARG;
    }
    let mut user_intent: u32 = 0;
    let mut sys_intent: u32 = 0;
    if WcsGetDefaultRenderingIntent(SCOPE_USER, &mut user_intent) == FALSE {
        return hr_from_win32(crate::teb::last_error());
    }
    if WcsGetDefaultRenderingIntent(SCOPE_SYSTEM, &mut sys_intent) == FALSE {
        return hr_from_win32(crate::teb::last_error());
    }
    let resolved = if user_intent != sys_intent {
        SCOPE_USER
    } else {
        SCOPE_SYSTEM
    };
    scope.write_unaligned(resolved);
    S_OK
}

fn decode_icc_text_tag(tag: &[u8]) -> Option<String> {
    if tag.len() < 8 || tag[4..8] != [0; 4] {
        return None;
    }
    match &tag[..4] {
        b"text" => {
            let payload = &tag[8..];
            let end = payload
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(payload.len());
            let s = String::from_utf8_lossy(&payload[..end]).into_owned();
            (!s.is_empty()).then_some(s)
        }
        b"desc" => {
            if tag.len() < 12 {
                return None;
            }
            let count = read_be_u32(tag, 8)? as usize;
            let payload = tag.get(12..12usize.checked_add(count)?)?;
            let end = payload
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(payload.len());
            let s = String::from_utf8_lossy(&payload[..end]).into_owned();
            (!s.is_empty()).then_some(s)
        }
        b"mluc" => {
            if tag.len() < 16 {
                return None;
            }
            let num_records = read_be_u32(tag, 8)? as usize;
            let rec_size = read_be_u32(tag, 12)? as usize;
            if num_records == 0 || rec_size < 12 {
                return None;
            }
            for i in 0..num_records {
                let base = 16usize.checked_add(i.checked_mul(rec_size)?)?;
                let byte_len = read_be_u32(tag, base + 4)? as usize;
                let byte_off = read_be_u32(tag, base + 8)? as usize;
                let slice = tag.get(byte_off..byte_off.checked_add(byte_len)?)?;
                let words: Vec<u16> = slice
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .take_while(|&w| w != 0)
                    .collect();
                let s = String::from_utf16_lossy(&words);
                if !s.is_empty() {
                    return Some(s);
                }
            }
            None
        }
        _ => None,
    }
}

fn fourcc_to_wide5(raw4: &[u8]) -> ([u16; 5], bool) {
    let mut out = [0u16; 5];
    let mut len = 0usize;
    for &b in raw4.iter().take(4) {
        if b == 0 {
            break;
        }
        out[len] = (b as i8 as i16) as u16;
        len += 1;
    }
    out[len] = 0;
    (out, len > 0)
}

unsafe fn write_prop_u32(props: *mut u8, offset: usize, val: u32) {
    props.add(offset).cast::<u32>().write_unaligned(val);
}

unsafe fn write_prop_u16(props: *mut u8, offset: usize, val: u16) {
    props.add(offset).cast::<u16>().write_unaligned(val);
}

unsafe fn write_prop_ptr(props: *mut u8, offset: usize, val: LPWSTR) {
    props.add(offset).cast::<LPWSTR>().write_unaligned(val);
}

unsafe fn store_prop_string(props: *mut u8, offset: usize, text_val: &str) -> Result<(), HRESULT> {
    let Some(mem) = alloc_wide_heap_string(text_val) else {
        return Err(E_OUTOFMEMORY);
    };
    retail_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prop_strings
        .insert(mem as usize);
    write_prop_ptr(props, offset, mem);
    Ok(())
}

/// Retail `ColorCplGetProfileProperties` (RVA `0x454d0` -> `0x1ec34` / `0x55a24`).
pub unsafe extern "win64" fn ColorCplGetProfileProperties(
    profile_name: LPCWSTR,
    props: *mut u8,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let Some(name) = read_nonempty_wide(profile_name, 4096) else {
        return E_INVALIDARG;
    };
    if !valid(props as usize, COLORCPL_PROPS_SIZE, true) {
        return E_INVALIDARG;
    }
    let version = props.cast::<u32>().read_unaligned();
    if version != 1 {
        return E_INVALIDARG;
    }
    let req = props.add(4).cast::<u32>().read_unaligned();
    write_prop_u32(props, 8, 0);

    let Some((data, _)) = load_profile_bytes_from_path(&name) else {
        return hr_from_win32(ERROR_FILE_NOT_FOUND);
    };
    if !is_valid_icc_profile(&data) {
        return hr_from_win32(ERROR_INVALID_PROFILE);
    }
    let Some(hdr) = parse_header(&data) else {
        return hr_from_win32(ERROR_INVALID_PROFILE);
    };

    let mut populated = 0u32;

    if (req & PROP_SIZE) != 0 {
        write_prop_u32(props, 0x10, data.len().min(u32::MAX as usize) as u32);
        populated |= PROP_SIZE;
    }
    if (req & PROP_TYPE) != 0 {
        write_prop_u32(props, 0x78, CPT_ICC);
        populated |= PROP_TYPE;
    }
    if (req & PROP_DATETIME) != 0 {
        // ICC header date/time at bytes 0x18..0x24: year, month, day, hour, minute, second.
        let year = read_be_u16(&data, 0x18).unwrap_or(0);
        let month = read_be_u16(&data, 0x1a).unwrap_or(0);
        let day = read_be_u16(&data, 0x1c).unwrap_or(0);
        let hour = read_be_u16(&data, 0x1e).unwrap_or(0);
        let minute = read_be_u16(&data, 0x20).unwrap_or(0);
        let second = read_be_u16(&data, 0x22).unwrap_or(0);
        write_prop_u16(props, 0x14, year);
        write_prop_u16(props, 0x16, month);
        write_prop_u16(props, 0x18, 0); // wDayOfWeek
        write_prop_u16(props, 0x1a, day);
        write_prop_u16(props, 0x1c, hour);
        write_prop_u16(props, 0x1e, minute);
        write_prop_u16(props, 0x20, second);
        write_prop_u16(props, 0x22, 0); // wMilliseconds
        populated |= PROP_DATETIME;
    }
    if (req & PROP_CLASS) != 0 {
        write_prop_u32(props, 0x80, hdr.ph_class);
        populated |= PROP_CLASS;
    }
    if (req & PROP_COPYRIGHT) != 0 {
        if let Some((_, tag)) = find_tag(&data, TAG_CPRT) {
            if let Some(s) = decode_icc_text_tag(tag) {
                if let Err(hr) = store_prop_string(props, 0x28, &s) {
                    write_prop_u32(props, 8, populated);
                    let _ = ColorCplReleaseProfileProperties(props);
                    return hr;
                }
                populated |= PROP_COPYRIGHT;
            }
        }
    }
    if (req & PROP_DESCRIPTION) != 0 {
        if let Some((_, tag)) = find_tag(&data, TAG_DESC) {
            if let Some(s) = decode_icc_text_tag(tag) {
                if let Err(hr) = store_prop_string(props, 0x38, &s) {
                    write_prop_u32(props, 8, populated);
                    let _ = ColorCplReleaseProfileProperties(props);
                    return hr;
                }
                populated |= PROP_DESCRIPTION;
            }
        }
    }
    if (req & PROP_MANUFACTURER) != 0 {
        let mfg = find_tag(&data, TAG_DMND)
            .and_then(|(_, tag)| decode_icc_text_tag(tag))
            .or_else(|| {
                let (w5, non_empty) = fourcc_to_wide5(&data[0x30..0x34]);
                non_empty.then(|| {
                    let n = w5.iter().position(|&c| c == 0).unwrap_or(w5.len());
                    String::from_utf16_lossy(&w5[..n])
                })
            });
        if let Some(s) = mfg {
            if let Err(hr) = store_prop_string(props, 0x50, &s) {
                write_prop_u32(props, 8, populated);
                let _ = ColorCplReleaseProfileProperties(props);
                return hr;
            }
            populated |= PROP_MANUFACTURER;
        }
    }
    if (req & PROP_MODEL) != 0 {
        let model = find_tag(&data, TAG_DMDD)
            .and_then(|(_, tag)| decode_icc_text_tag(tag))
            .or_else(|| {
                let (w5, non_empty) = fourcc_to_wide5(&data[0x34..0x38]);
                non_empty.then(|| {
                    let n = w5.iter().position(|&c| c == 0).unwrap_or(w5.len());
                    String::from_utf16_lossy(&w5[..n])
                })
            });
        if let Some(s) = model {
            if let Err(hr) = store_prop_string(props, 0x48, &s) {
                write_prop_u32(props, 8, populated);
                let _ = ColorCplReleaseProfileProperties(props);
                return hr;
            }
            populated |= PROP_MODEL;
        }
    }
    if (req & PROP_VERSION) != 0 {
        let major_bcd = data[8];
        let major = ((major_bcd >> 4) as u32) * 10 + ((major_bcd & 0x0f) as u32);
        let minor = (data[9] >> 4) as u32;
        let bugfix = (data[9] & 0x0f) as u32;
        let ver_w = strings::to_wide_z(&format!("{major}.{minor}.{bugfix}"));
        let count = ver_w.len().min(16);
        for (i, &ch) in ver_w[..count].iter().enumerate() {
            write_prop_u16(props, 0x58 + i * 2, ch);
        }
        if count == 16 {
            write_prop_u16(props, 0x58 + 30, 0);
        }
        populated |= PROP_VERSION;
    }
    if (req & PROP_CMM) != 0 {
        let (w5, non_empty) = fourcc_to_wide5(&data[0x04..0x08]);
        if non_empty {
            for (i, &ch) in w5.iter().enumerate() {
                write_prop_u16(props, 0x88 + i * 2, ch);
            }
            populated |= PROP_CMM;
        }
    }
    if (req & PROP_PCS) != 0 {
        let (w5, non_empty) = fourcc_to_wide5(&data[0x14..0x18]);
        if non_empty {
            for (i, &ch) in w5.iter().enumerate() {
                write_prop_u16(props, 0x92 + i * 2, ch);
            }
            populated |= PROP_PCS;
        }
    }
    if (req & PROP_DATA_SPACE) != 0 {
        let (w5, non_empty) = fourcc_to_wide5(&data[0x10..0x14]);
        if non_empty {
            for (i, &ch) in w5.iter().enumerate() {
                write_prop_u16(props, 0x9c + i * 2, ch);
            }
            populated |= PROP_DATA_SPACE;
        }
    }

    write_prop_u32(props, 8, populated);
    S_OK
}

/// Retail `ColorCplReleaseProfileProperties` (RVA `0x45cc0` -> `0x4528c`).
pub unsafe extern "win64" fn ColorCplReleaseProfileProperties(props: *mut u8) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    if !valid(props as usize, COLORCPL_PROPS_SIZE, true) {
        return E_INVALIDARG;
    }
    let mask = props.add(8).cast::<u32>().read_unaligned();
    for (bit, off) in [
        (PROP_COPYRIGHT, 0x28usize),
        (PROP_AUTHOR, 0x30usize),
        (PROP_DESCRIPTION, 0x38usize),
        (PROP_TITLE, 0x40usize),
        (PROP_MODEL, 0x48usize),
        (PROP_MANUFACTURER, 0x50usize),
    ] {
        if (mask & bit) != 0 {
            let p = props.add(off).cast::<LPWSTR>().read_unaligned();
            if !p.is_null() {
                let owned = retail_state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .prop_strings
                    .remove(&(p as usize));
                if owned {
                    heap_free(p.cast());
                }
                write_prop_ptr(props, off, null_mut());
            }
        }
    }
    write_prop_u32(
        props,
        8,
        mask & !(PROP_COPYRIGHT
            | PROP_AUTHOR
            | PROP_DESCRIPTION
            | PROP_TITLE
            | PROP_MODEL
            | PROP_MANUFACTURER),
    );
    S_OK
}

/// Retail `ColorCplSetUsePerUserProfiles` (RVA `0x45ff0`).
pub unsafe extern "win64" fn ColorCplSetUsePerUserProfiles(
    device: LPCWSTR,
    device_class: u32,
    enable: BOOL,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return E_INVALIDARG;
    };
    if !is_device_class(device_class) {
        return E_INVALIDARG;
    }
    let want = enable != FALSE;
    let cur = match query_wcs_per_user(&dev, device_class) {
        Ok(cur) => cur,
        Err(hr) => return hr,
    };
    if cur == want {
        return S_OK;
    }
    if WcsSetUsePerUserProfiles(device, device_class, want as BOOL) == FALSE {
        return hr_from_win32(crate::teb::last_error());
    }
    if want {
        let key = dev.to_ascii_lowercase();
        let sys_sdr = get_association_list(SCOPE_SYSTEM, &dev, false);
        let sys_ac = get_association_list(SCOPE_SYSTEM, &dev, true);
        let mut rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
        rs.ac_associations
            .entry((SCOPE_USER, key.clone()))
            .or_insert_with(|| sys_ac.clone());
        rs.system_snapshots
            .insert((device_class, key.clone(), false), sys_sdr);
        rs.system_snapshots
            .insert((device_class, key, true), sys_ac);
    }
    S_OK
}

/// Retail `ColorCplHasSystemWideAssociationListChanged` (RVA `0x45500`).
pub unsafe extern "win64" fn ColorCplHasSystemWideAssociationListChanged(
    device: LPCWSTR,
    device_class: u32,
    changed: *mut BOOL,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return E_INVALIDARG;
    };
    if !is_device_class(device_class) || !valid(changed as usize, 4, true) {
        return E_INVALIDARG;
    }
    if !match query_wcs_per_user(&dev, device_class) {
        Ok(enabled) => enabled,
        Err(hr) => return hr,
    } {
        return COLORCPL_E_PER_USER_DISABLED;
    }

    let key = dev.to_ascii_lowercase();
    let cur_sdr = get_association_list(SCOPE_SYSTEM, &dev, false);
    let cur_ac = get_association_list(SCOPE_SYSTEM, &dev, true);
    let (snap_sdr, snap_ac) = {
        let rs = retail_state().lock().unwrap_or_else(|e| e.into_inner());
        (
            rs.system_snapshots
                .get(&(device_class, key.clone(), false))
                .cloned()
                .unwrap_or_default(),
            rs.system_snapshots
                .get(&(device_class, key, true))
                .cloned()
                .unwrap_or_default(),
        )
    };
    let is_changed = !lists_equal_ci(&cur_sdr, &snap_sdr) || !lists_equal_ci(&cur_ac, &snap_ac);
    changed.write_unaligned(is_changed as BOOL);
    S_OK
}

/// Retail `ColorCplResetSystemWideAssociationListChangedWarning` (RVA `0x45cf0`).
pub unsafe extern "win64" fn ColorCplResetSystemWideAssociationListChangedWarning(
    device: LPCWSTR,
    device_class: u32,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return E_INVALIDARG;
    };
    if !is_device_class(device_class) {
        return E_INVALIDARG;
    }
    if !match query_wcs_per_user(&dev, device_class) {
        Ok(enabled) => enabled,
        Err(hr) => return hr,
    } {
        return COLORCPL_E_PER_USER_DISABLED;
    }
    update_system_snapshots(&dev, device_class);
    S_OK
}

/// Retail `ColorCplOverwritePerUserAssociationList` (RVA `0x45b90`).
pub unsafe extern "win64" fn ColorCplOverwritePerUserAssociationList(
    device: LPCWSTR,
    device_class: u32,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return E_INVALIDARG;
    };
    if !is_device_class(device_class) {
        return E_INVALIDARG;
    }
    if !match query_wcs_per_user(&dev, device_class) {
        Ok(enabled) => enabled,
        Err(hr) => return hr,
    } {
        return COLORCPL_E_PER_USER_DISABLED;
    }
    let sys_sdr = get_association_list(SCOPE_SYSTEM, &dev, false);
    let sys_ac = get_association_list(SCOPE_SYSTEM, &dev, true);
    if replace_association_list(SCOPE_USER, &dev, false, &sys_sdr) != 0
        || replace_association_list(SCOPE_USER, &dev, true, &sys_ac) != 0
    {
        return COLORCPL_E_PARTIAL_ASSOCIATION;
    }
    update_system_snapshots(&dev, device_class);
    S_OK
}

/// Retail `ColorCplMergeAssociationLists` (RVA `0x45ad0`).
pub unsafe extern "win64" fn ColorCplMergeAssociationLists(
    device: LPCWSTR,
    device_class: u32,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let Some(dev) = read_nonempty_wide(device, 4096) else {
        return E_INVALIDARG;
    };
    if !is_device_class(device_class) {
        return E_INVALIDARG;
    }
    if !match query_wcs_per_user(&dev, device_class) {
        Ok(enabled) => enabled,
        Err(hr) => return hr,
    } {
        return COLORCPL_E_PER_USER_DISABLED;
    }

    for ac in [false, true] {
        let sys_list = get_association_list(SCOPE_SYSTEM, &dev, ac);
        let mut user_list = get_association_list(SCOPE_USER, &dev, ac);
        // Append any newly associated system profiles while keeping existing user entries.
        for name in &sys_list {
            if !user_list.iter().any(|u| u.eq_ignore_ascii_case(name)) {
                user_list.push(name.clone());
            }
        }
        if replace_association_list(SCOPE_USER, &dev, ac, &user_list) != 0 {
            return COLORCPL_E_PARTIAL_ASSOCIATION;
        }
    }
    update_system_snapshots(&dev, device_class);
    S_OK
}

/// Retail `ColorCplSaveAssociationList` (RVA `0x45d90`).
pub unsafe extern "win64" fn ColorCplSaveAssociationList(
    scope: u32,
    device: LPCWSTR,
    device_class: u32,
    filename: LPCWSTR,
    advanced_color: BOOL,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let (Some(dev), Some(path_str)) = (
        read_nonempty_wide(device, 4096),
        read_nonempty_wide(filename, 4096),
    ) else {
        return E_INVALIDARG;
    };
    if scope > SCOPE_USER || !is_device_class(device_class) {
        return E_INVALIDARG;
    }
    let list = get_association_list(scope, &dev, advanced_color != FALSE);
    let mut bytes = Vec::new();
    // Write most recently associated (default) profile first so LoadAssociationList's
    // reverse-order pass restores the exact same default order.
    for entry in list.iter().rev() {
        for u in entry.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        // Retail `0x18008f298`: UTF-16LE CRLF separator (`0x000D`, `0x000A`).
        bytes.extend_from_slice(&[0x0d, 0x00, 0x0a, 0x00]);
    }

    if bytes.len() > MAX_ASSOC_FILE_BYTES {
        return COLORCPL_E_INVALID_FILE;
    }
    let file = match AssociationFile::open(&path_str, true) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    let mut n = 0;
    if !bytes.is_empty()
        && crate::kernel32::file::WriteFile(
            file.0,
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            &mut n,
            null_mut(),
        ) == FALSE
    {
        return hr_from_win32(crate::teb::last_error());
    }
    if n as usize != bytes.len() {
        return hr_from_win32(29);
    }
    S_OK
}

struct AssociationFile(HANDLE);

impl Drop for AssociationFile {
    fn drop(&mut self) {
        unsafe {
            crate::kernel32::threads::CloseHandle(self.0);
        }
    }
}

impl AssociationFile {
    unsafe fn open(name: &str, write: bool) -> Result<Self, HRESULT> {
        let (access, disposition) = if write {
            (0x40000000, 2)
        } else {
            (0x80000000, 3)
        };
        let h = crate::kernel32::file::CreateFileW(
            strings::to_wide_z(name).as_ptr(),
            access,
            1,
            null_mut(),
            disposition,
            0x80,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(hr_from_win32(crate::teb::last_error()));
        }
        Ok(Self(h))
    }
}

/// Retail `ColorCplLoadAssociationList` (RVA `0x455d0`).
pub unsafe extern "win64" fn ColorCplLoadAssociationList(
    scope: u32,
    device: LPCWSTR,
    device_class: u32,
    filename: LPCWSTR,
    advanced_color: BOOL,
) -> HRESULT {
    if !cpl_initialized() {
        return COLORCPL_E_NOT_INITIALIZED;
    }
    let (Some(dev), Some(path_str)) = (
        read_nonempty_wide(device, 4096),
        read_nonempty_wide(filename, 4096),
    ) else {
        return E_INVALIDARG;
    };
    if scope > SCOPE_USER || !is_device_class(device_class) {
        return E_INVALIDARG;
    }

    let file = match AssociationFile::open(&path_str, false) {
        Ok(file) => file,
        Err(hr) => return hr,
    };
    let mut size = 0;
    if crate::kernel32::file::GetFileSizeEx(file.0, &mut size) == FALSE {
        return hr_from_win32(crate::teb::last_error());
    }
    if !(0..=MAX_ASSOC_FILE_BYTES as i64).contains(&size) || size % 2 != 0 {
        return COLORCPL_E_INVALID_FILE;
    }
    let mut raw = vec![0u8; size as usize];
    let mut n = 0;
    if size != 0
        && crate::kernel32::file::ReadFile(
            file.0,
            raw.as_mut_ptr().cast(),
            size as u32,
            &mut n,
            null_mut(),
        ) == FALSE
    {
        return hr_from_win32(crate::teb::last_error());
    }
    if n as i64 != size {
        return COLORCPL_E_INVALID_FILE;
    }
    let words: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let Ok(content) = String::from_utf16(&words) else {
        return COLORCPL_E_INVALID_FILE;
    };
    let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
    let mut lines: Vec<String> = content
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    // Retail associates loaded lines in reverse order (`18004594a..18004597d`) so the
    // first line in the file becomes the most recently associated (default) profile.
    lines.reverse();

    let failed = replace_association_list(scope, &dev, advanced_color != FALSE, &lines);
    if failed != 0 {
        return COLORCPL_E_PARTIAL_ASSOCIATION;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    fn open_mem_profile(bytes: &[u8]) -> HANDLE {
        let info = PROFILE {
            dw_type: PROFILE_MEMBUFFER,
            p_profile_data: bytes.as_ptr() as *mut c_void,
            cb_data_size: bytes.len() as u32,
        };
        let h = unsafe { OpenColorProfileW(&info, PROFILE_READ, 0, 3) };
        assert!(!h.is_null());
        h
    }

    fn make_alt_srgb_profile(desc: &str) -> Vec<u8> {
        build_icc_rgb_profile(
            desc,
            [0.50, 0.25, 0.02],
            [0.35, 0.68, 0.08],
            [0.12, 0.07, 0.72],
            make_gamma_curv_tag(2.2),
            None,
            None,
        )
    }

    #[test]
    fn internal_ps2_csa_from_lcs_positive_negative_and_unaligned() {
        unsafe {
            let lcs = LogColorSpacePrefix {
                lcs_signature: 0x5053_4f43,
                lcs_version: 0x0400,
                lcs_size: std::mem::size_of::<LogColorSpacePrefix>() as u32,
                lcs_cs_type: LCS_CALIBRATED_RGB,
                lcs_intent: 0,
                red: CIEXYZ {
                    x: 0x2000_0000,
                    y: 0x1000_0000,
                    z: 0x0000_0000,
                },
                green: CIEXYZ {
                    x: 0x1000_0000,
                    y: 0x2000_0000,
                    z: 0x0000_0000,
                },
                blue: CIEXYZ {
                    x: 0x0000_0000,
                    y: 0x0800_0000,
                    z: 0x3000_0000,
                },
                gamma_red: 0x0002_3333,
                gamma_green: 0x0001_0000,
                gamma_blue: 0x0002_0000,
            };
            // Put LCS and size/output at odd byte offsets to verify unaligned safety.
            let mut lcs_slab = vec![0xAAu8; std::mem::size_of::<LogColorSpacePrefix>() + 4];
            std::ptr::copy_nonoverlapping(
                (&lcs as *const LogColorSpacePrefix).cast::<u8>(),
                lcs_slab.as_mut_ptr().add(1),
                std::mem::size_of::<LogColorSpacePrefix>(),
            );
            let unaligned_lcs = lcs_slab.as_ptr().add(1).cast::<c_void>();

            let mut sz_slab = [0xBBu8; 8];
            let unaligned_sz = sz_slab.as_mut_ptr().add(1).cast::<u32>();
            unaligned_sz.write_unaligned(0);

            assert_eq!(
                InternalGetPS2CSAFromLCS(unaligned_lcs, null_mut(), unaligned_sz),
                TRUE
            );
            assert_eq!(unaligned_sz.read_unaligned(), PS2_LCS_MIN_BUFFER);

            // Short buffer fails with ERROR_INSUFFICIENT_BUFFER.
            let mut out_slab = vec![0xCCu8; (PS2_LCS_MIN_BUFFER as usize) + 8];
            unaligned_sz.write_unaligned(PS2_LCS_MIN_BUFFER - 1);
            assert_eq!(
                InternalGetPS2CSAFromLCS(unaligned_lcs, out_slab.as_mut_ptr().add(1), unaligned_sz),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);

            // Full unaligned buffer succeeds and emits valid CIEBasedABC syntax.
            unaligned_sz.write_unaligned(PS2_LCS_MIN_BUFFER);
            assert_eq!(
                InternalGetPS2CSAFromLCS(unaligned_lcs, out_slab.as_mut_ptr().add(1), unaligned_sz),
                TRUE
            );
            let written = unaligned_sz.read_unaligned() as usize;
            assert!(written > 80 && written < PS2_LCS_MIN_BUFFER as usize);
            let text_out = std::str::from_utf8(&out_slab[1..1 + written]).unwrap();
            assert!(text_out.starts_with("\r\n[/CIEBasedABC << /DecodeLMN ["));
            assert!(text_out.contains("/WhitePoint [0.9642 1 0.8249] /MatrixLMN [0.5 0.25 0 "));
            assert!(text_out.ends_with("]>>]"));

            // Negative guards.
            assert_eq!(
                InternalGetPS2CSAFromLCS(null(), null_mut(), unaligned_sz),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalGetPS2CSAFromLCS(unaligned_lcs, null_mut(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn internal_ps2_crd_and_csa_match_public_ps2_and_reject_corrupt_icc() {
        unsafe {
            let icc = builtin_srgb_icc_bytes();
            let mut sz: u32 = 0;
            let mut bin: BOOL = FALSE;

            assert_eq!(
                InternalGetPS2ColorRenderingDictionary(
                    icc.as_ptr(),
                    0,
                    null_mut(),
                    &mut sz,
                    &mut bin
                ),
                TRUE
            );
            assert!(sz > 64);
            let mut crd = vec![0u8; sz as usize];
            assert_eq!(
                InternalGetPS2ColorRenderingDictionary(
                    icc.as_ptr(),
                    0,
                    crd.as_mut_ptr(),
                    &mut sz,
                    &mut bin,
                ),
                TRUE
            );
            assert!(std::str::from_utf8(&crd)
                .unwrap()
                .contains("ColorRenderingType"));

            let mut csa_sz: u32 = 0;
            let mut csa_bin: BOOL = FALSE;
            assert_eq!(
                InternalGetPS2ColorSpaceArray(
                    icc.as_ptr(),
                    0,
                    2,
                    null_mut(),
                    &mut csa_sz,
                    &mut csa_bin
                ),
                TRUE
            );
            let mut csa = vec![0u8; csa_sz as usize];
            assert_eq!(
                InternalGetPS2ColorSpaceArray(
                    icc.as_ptr(),
                    0,
                    2,
                    csa.as_mut_ptr(),
                    &mut csa_sz,
                    &mut csa_bin,
                ),
                TRUE
            );
            assert!(std::str::from_utf8(&csa).unwrap().contains("CIEBasedABC"));

            // Corrupt ICC signature rejected with ERROR_INVALID_PROFILE.
            let mut bad = icc.clone();
            bad[36] = b'X';
            assert_eq!(
                InternalGetPS2ColorRenderingDictionary(
                    bad.as_ptr(),
                    0,
                    null_mut(),
                    &mut sz,
                    &mut bin
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PROFILE);
            assert_eq!(
                InternalGetPS2ColorSpaceArray(null(), 0, 2, null_mut(), &mut csa_sz, &mut csa_bin),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn device_config_open_display_and_rename_event_roundtrip() {
        unsafe {
            let dev = strings::to_wide_z("RETAIL_DEV_CFG_1");
            let renamed = strings::to_wide_z("RETAIL_DEV_CFG_2");

            // Invalid config type rejected.
            let val: u32 = 0x1122_3344;
            assert_eq!(
                InternalSetDeviceConfig(
                    SCOPE_SYSTEM,
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    2,
                    (&val as *const u32).cast(),
                    4,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Set system config, verify USER fallback + insufficient buffer probe.
            assert_eq!(
                InternalSetDeviceConfig(
                    SCOPE_SYSTEM,
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    1,
                    (&val as *const u32).cast(),
                    4,
                ),
                TRUE
            );
            let mut cb: u32 = 0;
            assert_eq!(
                InternalGetDeviceConfig(
                    SCOPE_USER,
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    1,
                    null_mut(),
                    &mut cb
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(cb, 4);

            let mut out: u32 = 0;
            assert_eq!(
                InternalGetDeviceConfig(
                    SCOPE_USER,
                    dev.as_ptr(),
                    CLASS_COLORSPACE,
                    1,
                    (&mut out as *mut u32).cast(),
                    &mut cb,
                ),
                TRUE
            );
            assert_eq!(out, val);

            // Rename migrates device config and succeeds even when HKCU key is absent.
            assert_eq!(
                DeviceRenameEvent(CLASS_MONITOR, dev.as_ptr(), renamed.as_ptr()),
                TRUE
            );
            let mut cb2: u32 = 4;
            let mut out2: u32 = 0;
            assert_eq!(
                InternalGetDeviceConfig(
                    SCOPE_SYSTEM,
                    renamed.as_ptr(),
                    CLASS_MONITOR,
                    1,
                    (&mut out2 as *mut u32).cast(),
                    &mut cb2,
                ),
                TRUE
            );
            assert_eq!(out2, val);
            assert_eq!(
                InternalGetDeviceConfig(
                    SCOPE_SYSTEM,
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    1,
                    (&mut out2 as *mut u32).cast(),
                    &mut cb2,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_FILE_NOT_FOUND);

            // Negative DeviceRenameEvent class.
            assert_eq!(
                DeviceRenameEvent(0x1234_5678, dev.as_ptr(), renamed.as_ptr()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // OpenDisplay / CloseDisplay positive and negative.
            let mon_dev =
                strings::to_wide_z(r"DISPLAY\TEST\{4D36E96E-E325-11CE-BFC1-08002BE10318}\0099");
            let mut hkey: HANDLE = null_mut();
            assert_eq!(OpenDisplay(mon_dev.as_ptr(), &mut hkey, 0, FALSE), TRUE);
            assert!(!hkey.is_null());
            assert_eq!(CloseDisplay(hkey), TRUE);
            assert_eq!(CloseDisplay(hkey), FALSE);

            let bad_dev = strings::to_wide_z(r"DISPLAY\TEST\NO_GUID\0001");
            let mut hbad: HANDLE = 1usize as HANDLE;
            assert_eq!(OpenDisplay(bad_dev.as_ptr(), &mut hbad, 0, TRUE), FALSE);
            assert!(hbad.is_null());
        }
    }

    #[test]
    fn dccw_list_lifecycle_and_gamut_size() {
        unsafe {
            let srgb_h = open_mem_profile(builtin_srgb_icc_bytes());
            let mut gamut_slab = [0xAAu8; 8];
            let unaligned_gamut = gamut_slab.as_mut_ptr().add(1).cast::<f32>();
            assert_eq!(DccwGetGamutSize(srgb_h, unaligned_gamut), S_OK);
            let srgb_gamut = unaligned_gamut.read_unaligned();
            assert!(srgb_gamut.is_finite() && srgb_gamut > 0.1);
            assert_eq!(CloseColorProfile(srgb_h), TRUE);

            // Invalid handle and null output checks.
            assert_eq!(
                DccwGetGamutSize(null_mut(), unaligned_gamut),
                hr_from_win32(ERROR_INVALID_PROFILE)
            );
            assert_eq!(DccwGetGamutSize(srgb_h, null_mut()), E_INVALIDARG);

            // Non-RGB (GRAY) profile returns E_INVALIDARG.
            let mut gray_icc = builtin_srgb_icc_bytes().clone();
            gray_icc[16..20].copy_from_slice(b"GRAY");
            let gray_h = open_mem_profile(&gray_icc);
            assert_eq!(DccwGetGamutSize(gray_h, unaligned_gamut), E_INVALIDARG);
            assert_eq!(CloseColorProfile(gray_h), TRUE);

            // Association list create/get/set/release roundtrip.
            let dev_a = strings::to_wide_z("RETAIL_DCCW_MON_A");
            let dev_b = strings::to_wide_z("RETAIL_DCCW_MON_B");
            let srgb_name = strings::to_wide_z(DEFAULT_SRGB_FILENAME);
            assert_eq!(
                WcsAssociateColorProfileWithDevice(
                    SCOPE_SYSTEM,
                    srgb_name.as_ptr(),
                    dev_a.as_ptr()
                ),
                TRUE
            );

            let mut list: *mut c_void = null_mut();
            assert_eq!(
                DccwCreateDisplayProfileAssociationList(null_mut()),
                E_INVALIDARG
            );
            assert_eq!(DccwCreateDisplayProfileAssociationList(&mut list), S_OK);
            assert!(!list.is_null());

            assert_eq!(
                DccwGetDisplayProfileAssociationList(list, SCOPE_SYSTEM, dev_a.as_ptr()),
                S_OK
            );
            assert_eq!(
                DccwSetDisplayProfileAssociationList(list, SCOPE_SYSTEM, dev_b.as_ptr()),
                S_OK
            );
            let assoc_b = get_association_list(SCOPE_SYSTEM, "RETAIL_DCCW_MON_B", false);
            assert_eq!(assoc_b.len(), 1);
            assert!(assoc_b[0].eq_ignore_ascii_case(DEFAULT_SRGB_FILENAME));

            // Invalid scope rejected.
            assert_eq!(
                DccwGetDisplayProfileAssociationList(list, 2, dev_a.as_ptr()),
                E_INVALIDARG
            );
            DccwReleaseDisplayProfileAssociationList(list);
            DccwReleaseDisplayProfileAssociationList(null_mut());
        }
    }

    #[test]
    fn colorcpl_lifecycle_properties_scopes_and_association_ops() {
        let mount = crate::path::tests::temp_mount(DEFAULT_COLOR_DIR_WIN);
        unsafe {
            // Uninitialized guard (only if no other test left it initialized).
            while cpl_initialized() {
                ColorCplUninitialize();
            }
            let dev = strings::to_wide_z("RETAIL_CPL_MON_1");
            let mut changed: BOOL = FALSE;
            assert_eq!(
                ColorCplHasSystemWideAssociationListChanged(
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    &mut changed
                ),
                COLORCPL_E_NOT_INITIALIZED
            );

            // Default scopes work even before ColorCplInitialize.
            let mut scope: u32 = 99;
            assert_eq!(
                ColorCplGetDefaultRenderingIntentScope(null_mut()),
                E_INVALIDARG
            );
            assert_eq!(ColorCplGetDefaultRenderingIntentScope(&mut scope), S_OK);
            assert_eq!(scope, SCOPE_SYSTEM);

            assert_eq!(
                ColorCplGetDefaultProfileScope(CPT_ICC, CPST_RGB, 0, &mut scope),
                S_OK
            );
            assert_eq!(scope, SCOPE_SYSTEM);
            assert_eq!(
                ColorCplGetDefaultProfileScope(CPT_ICC, 4, 0, &mut scope),
                E_INVALIDARG
            );
            assert_eq!(WcsSetDefaultRenderingIntent(SCOPE_USER, 2), TRUE);
            assert_eq!(ColorCplGetDefaultRenderingIntentScope(&mut scope), S_OK);
            assert_eq!(scope, SCOPE_USER);
            assert_eq!(WcsSetDefaultRenderingIntent(SCOPE_USER, u32::MAX), TRUE);
            assert_eq!(ColorCplGetDefaultRenderingIntentScope(&mut scope), S_OK);
            assert_eq!(scope, SCOPE_SYSTEM);

            assert!(ColorCplInitialize() >= 0);

            // Profile properties: positive + release + bad version negative.
            let srgb_w = strings::to_wide_z(DEFAULT_SRGB_FILENAME);
            let mut props = vec![0u8; COLORCPL_PROPS_SIZE + 4];
            let p_unaligned = props.as_mut_ptr().add(1);
            write_prop_u32(p_unaligned, 0, 2); // bad version
            assert_eq!(
                ColorCplGetProfileProperties(srgb_w.as_ptr(), p_unaligned),
                E_INVALIDARG
            );

            write_prop_u32(p_unaligned, 0, 1);
            let all_mask = PROP_SIZE
                | PROP_DATETIME
                | PROP_COPYRIGHT
                | PROP_DESCRIPTION
                | PROP_MANUFACTURER
                | PROP_MODEL
                | PROP_VERSION
                | PROP_TYPE
                | PROP_CLASS
                | PROP_CMM
                | PROP_PCS
                | PROP_DATA_SPACE;
            write_prop_u32(p_unaligned, 4, all_mask);
            assert_eq!(
                ColorCplGetProfileProperties(srgb_w.as_ptr(), p_unaligned),
                S_OK
            );
            let pop = p_unaligned.add(8).cast::<u32>().read_unaligned();
            assert_eq!(
                pop & (PROP_SIZE | PROP_DESCRIPTION | PROP_VERSION | PROP_CLASS | PROP_CMM),
                PROP_SIZE | PROP_DESCRIPTION | PROP_VERSION | PROP_CLASS | PROP_CMM
            );
            assert_eq!(
                p_unaligned.add(0x80).cast::<u32>().read_unaligned(),
                CLASS_MONITOR
            );
            assert_eq!(ColorCplReleaseProfileProperties(p_unaligned), S_OK);

            // Per-user snapshot / changed / reset / merge / overwrite / save / load.
            let alt_bytes = make_alt_srgb_profile("Retail Alt Profile");
            let alt_win = format!(r"{DEFAULT_COLOR_DIR_WIN}\retail_test_alt.icm");
            std::fs::write(mount.root.join("retail_test_alt.icm"), &alt_bytes).unwrap();
            let alt_w = strings::to_wide_z(&alt_win);
            assert_eq!(InstallColorProfileW(null(), alt_w.as_ptr()), TRUE);

            assert_eq!(
                WcsAssociateColorProfileWithDevice(SCOPE_SYSTEM, srgb_w.as_ptr(), dev.as_ptr()),
                TRUE
            );
            assert_eq!(
                ColorCplHasSystemWideAssociationListChanged(
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    &mut changed
                ),
                COLORCPL_E_PER_USER_DISABLED
            );
            assert_eq!(
                ColorCplSetUsePerUserProfiles(dev.as_ptr(), CLASS_MONITOR, TRUE),
                S_OK
            );
            assert_eq!(
                ColorCplHasSystemWideAssociationListChanged(
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    &mut changed
                ),
                S_OK
            );
            assert_eq!(changed, FALSE);

            // Mutating system list triggers changed == TRUE.
            let alt_base = strings::to_wide_z("retail_test_alt.icm");
            assert_eq!(
                InternalWcsAssociateColorProfileWithDevice(
                    SCOPE_SYSTEM,
                    alt_base.as_ptr(),
                    dev.as_ptr(),
                    FALSE,
                    FALSE,
                ),
                TRUE
            );
            assert_eq!(
                ColorCplHasSystemWideAssociationListChanged(
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    &mut changed
                ),
                S_OK
            );
            assert_eq!(changed, TRUE);

            // Merge pulls alt profile into user list and clears changed warning.
            assert_eq!(
                ColorCplMergeAssociationLists(dev.as_ptr(), CLASS_MONITOR),
                S_OK
            );
            assert_eq!(
                ColorCplHasSystemWideAssociationListChanged(
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    &mut changed
                ),
                S_OK
            );
            assert_eq!(changed, FALSE);

            // Save & Load roundtrip through guest VFS.
            let list_win = format!(r"{DEFAULT_COLOR_DIR_WIN}\retail_assoc_list.txt");
            let list_w = strings::to_wide_z(&list_win);
            assert_eq!(
                ColorCplSaveAssociationList(
                    SCOPE_SYSTEM,
                    dev.as_ptr(),
                    CLASS_MONITOR,
                    list_w.as_ptr(),
                    FALSE
                ),
                S_OK
            );
            let dev2 = strings::to_wide_z("RETAIL_CPL_MON_2");
            assert_eq!(
                ColorCplLoadAssociationList(
                    SCOPE_SYSTEM,
                    dev2.as_ptr(),
                    CLASS_MONITOR,
                    list_w.as_ptr(),
                    FALSE
                ),
                S_OK
            );
            let loaded = get_association_list(SCOPE_SYSTEM, "RETAIL_CPL_MON_2", false);
            assert_eq!(loaded.len(), 2);

            // Odd-byte file rejected with COLORCPL_E_INVALID_FILE.
            if let Some(hp) = vfs::to_host(&list_win) {
                let _ = std::fs::write(&hp, [0x41u8, 0x00, 0x42u8]);
                assert_eq!(
                    ColorCplLoadAssociationList(
                        SCOPE_SYSTEM,
                        dev2.as_ptr(),
                        CLASS_MONITOR,
                        list_w.as_ptr(),
                        FALSE
                    ),
                    COLORCPL_E_INVALID_FILE
                );
                let _ = std::fs::remove_file(&hp);
            }

            // Cleanup.
            assert_eq!(
                ColorCplOverwritePerUserAssociationList(dev.as_ptr(), CLASS_MONITOR),
                S_OK
            );
            assert_eq!(
                ColorCplResetSystemWideAssociationListChangedWarning(dev.as_ptr(), CLASS_MONITOR),
                S_OK
            );
            assert_eq!(
                ColorCplSetUsePerUserProfiles(dev.as_ptr(), CLASS_MONITOR, FALSE),
                S_OK
            );
            let _ = UninstallColorProfileW(null(), alt_base.as_ptr(), TRUE);
            ColorCplUninitialize();
        }
    }
}
