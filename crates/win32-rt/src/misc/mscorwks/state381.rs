//! Guest-local user state manager (`mscorwks.dll!GetUserStateManagerInternal`).
//!
//! Corroborated against retail Win64 `mscorwks.dll` and `mscorwks.pdb`:
//! - `GetUserStateManagerInternal` (RVA `0x2b9ee0`) -> `isocom_GetUserStateManager`
//!   (RVA `0x2bcdf0`):
//!   `HRESULT STDAPICALLTYPE GetUserStateManagerInternal(DWORD dwFlags, HANDLE hToken, REFIID riid, IUnknown **ppv)`.
//!   Zeroes `*ppv` up front, validates `dwFlags == 0` (`E_INVALIDARG`), `ppv != NULL`
//!   (`E_POINTER`), and delegates to `CStateManager::Create` (`0x379100`) /
//!   `Internal_QueryInterface` (`0x378e60`) supporting `IID_IUnknown` and
//!   `IID_IStateManager` (`{07662534-750b-4ed5-9cfb-1c5bc5acfd07}`, RVA `0x2460`).
//! - `IStateManager` tear-off vtable (RVA `0x179b8`, 7 slots `0..6`):
//!   - 0..2: `QueryInterface`, `AddRef`, `Release`
//!   - 3: `PrepareApplicationState` (`0x378d10` -> `0x3786a0`): validates
//!     `ISTATE_MANAGER_PREPARE_APPLICATION_STATE_INPUTS` (`cbSize >= 8`,
//!     `(dwFlags & 1) != 0`, `cbSize >= 16`, non-null `pContext`), returns
//!     `E_NOTIMPL` (CDF golden-state production `0x363900` is unimplemented).
//!   - 4: `SetApplicationRunningState` (`0x378d20` -> `0x378880` -> `0x2e2da0` ->
//!     `0x3652d0`): validates `dwFlags == 0`, `pContext != NULL`, `ulState` in
//!     `{1 (STARTING), 2 (RUNNING)}`, optional `pulDisposition` (zeroed up front).
//!     Reads the application's `IDefinitionAppId` via guest `IActContext::GetAppId`,
//!     persists `HasRunBefore` (`REG_BINARY`, `[1u8]`) under
//!     `HKCU\Software\Classes\Software\Microsoft\Windows\CurrentVersion\Deployment\SideBySide\2.0\StateManager\Applications\<AppIdKeyForm>`
//!     and `LastRunVersion` (`REG_BINARY`, UTF-8 formatted `IDefinitionAppId`) under
//!     `...\StateManager\Families\<Family|LocationGroup|IdentityGroup>`.
//!     Returns exact retail dispositions: `0x0000_0001` (`STARTING`),
//!     `0x0002_0002` (`RUNNING_FIRST_TIME`), `0x0000_0002` (`RUNNING`); returns
//!     `E_NOTIMPL` when a newer same-family upgrade would require CDF
//!     `PerformMigration` (`0x364a40`).
//!   - 5: `GetApplicationStateFilesystemLocation` (`0x378d40` -> `0x3789f0` ->
//!     `0x2e2f50` -> `0x361df0` / `0x361f24`): validates `dwFlags == 0`,
//!     `pAppId != NULL`, `ppszPath != NULL` (zeroed up front), returns `E_NOTIMPL`
//!     when `pCoordinateList != NULL` (`0x378a94`) or `pComponent != NULL` (after
//!     `ConvertIn` validation, `0x361eee`). Resolves `<LocalAppData>` via guest
//!     `SHGetSpecialFolderPathW(CSIDL_LOCAL_APPDATA)` (fallback
//!     `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders\Local AppData`),
//!     reads or generates the 24-char Base32 `StateStore_RandomString` under
//!     `HKCU\...\StateManager` (`0x35c710`, alphabet RVA `0x29bd0`, 8.3 split `0x425850`),
//!     computes bit-exact `RtlGenerateDefinitionAppIdUnicodeKeyForm` (`0x3043e0`),
//!     and returns `<LocalAppData>\Apps\2.0\Data\<rand1>\<rand2>\<AppIdKeyForm>\Data`
//!     allocated with `CoTaskMemAlloc`.
//!   - 6: `Scavenge` (`0x378d70` -> `0x378c40` -> `0x3663e0`): zeroes optional
//!     `pulDisposition`, validates `dwFlags == 0`, returns `E_NOTIMPL`.
//!
//! Security & containment boundaries:
//! - Strictly process-local / guest-registry-local; never touches host user tokens
//!   (`hToken != NULL` returns `E_NOTIMPL`) or host raw filesystem paths.
//! - Published `IStateManager` objects live in `PrivateComTable` with private headers.
//! - Every guest pointer is bounds-checked and accessed unaligned; every output pointer
//!   written after guest COM callbacks is tracked with `OutputSpan` so retired heap
//!   outputs return `E_POINTER` without mutating state or corrupting freed memory.
//! - All guest COM dispatches go through `combase::interface::method` with no internal
//!   lock held across reentry.

use crate::advapi32::user_value_transaction;
use crate::misc::combase::malloc;
use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::heap::OutputSpan;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32::SHGetSpecialFolderPathW;
use crate::strings::to_wide_z;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, LPCWSTR, LPWSTR, S_FALSE, S_OK,
};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::{Arc, LazyLock, OnceLock};

// ---------------------------------------------------------------------------
// Corroborated IIDs, HRESULTs, constants, and bounded limits
// ---------------------------------------------------------------------------

const IID_ISTATE_MANAGER: Guid = guid("07662534-750b-4ed5-9cfb-1c5bc5acfd07");
const IID_IACT_CONTEXT: Guid = guid("0af57545-a72a-4fbe-813c-8554ed7d4528");
const IID_IDEFINITION_APPID: Guid = guid("d91e12d8-98ed-47fa-9936-39421283d59b");
const IID_IDEFINITION_IDENTITY: Guid = guid("587bf538-4d90-4a3c-9ef1-58a200a8a9e7");
const IID_IENUM_DEFINITION_IDENTITY: Guid = guid("f3549d9c-fc73-4793-9c00-1cd204254c0c");
const IID_IENUM_IDENTITY_ATTRIBUTE: Guid = guid("9cdaae75-246e-4b00-a26d-b9aec137a3eb");

// Verified in retail mscorwks.dll (0x366003 / 0x3661bc / 0x2bce0d): HRESULT_FROM_WIN32(ERROR_INTERNAL_ERROR).
const E_INTERNAL_ERROR: HRESULT = 0x8007_054Fu32 as i32;

// Verified in IStateManager_SetApplicationRunningState (0x378901..0x378909) and
// CDefaultStateManager::SetApplicationRunningState (0x365354..0x36535c).
const RUNNING_STATE_STARTING: u32 = 1;
const RUNNING_STATE_RUNNING: u32 = 2;

// Verified in CDefaultStateManager::SetApplicationRunningState (0x365c54, 0x365a0f, 0x3662db).
const DISP_STARTING: u32 = 0x0000_0001;
const DISP_RUNNING: u32 = 0x0000_0002;
const DISP_RUNNING_FIRST_TIME: u32 = 0x0002_0002;

// Verified in GetUserStateStoreRootKey (0x35c136, RVA 0x74f8) and storepaths_CStateStore (0x35b790, RVA 0x7540).
const STATE_MANAGER_REG_ROOT: &str =
    r"Software\Classes\Software\Microsoft\Windows\CurrentVersion\Deployment\SideBySide\2.0\StateManager";
const SHELL_FOLDERS_REG_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders";
const VALUE_STATE_STORE_RANDOM_STRING: &str = "StateStore_RandomString";
const VALUE_HAS_RUN_BEFORE: &str = "HasRunBefore";
const VALUE_LAST_RUN_VERSION: &str = "LastRunVersion";
const VALUE_LOCAL_APPDATA: &str = "Local AppData";

// Verified at mscorwks.dll RVA 0x29bd0 (pBase32Encode 0x425520).
const RETAIL_BASE32_ALPHABET: &[u8; 32] = b"0123456789ABCDEGHJKLMNOPQRTVWXYZ";

const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const CSIDL_LOCAL_APPDATA: i32 = 0x001C;

// Bounded resource caps.
const MAX_LIVE_STATE_MANAGERS: usize = 128;
const MAX_APP_PATH_ITEMS: usize = 32;
const MAX_IDENTITY_ATTRS: usize = 64;
const MAX_STR_CHARS: usize = 4096;
const MAX_REG_VALUE_BYTES: usize = 16 * 1024;
const MAX_INPUT_STRUCT_SIZE: usize = 4096;

// ---------------------------------------------------------------------------
// Corroborated Win64 ABI layouts
// ---------------------------------------------------------------------------

/// `IDENTITY_ATTRIBUTE` (24 bytes on Win64, matching `isolation.rs`).
#[repr(C)]
#[derive(Clone, Copy)]
struct IdentityAttribute {
    psz_namespace: LPCWSTR,
    psz_name: LPCWSTR,
    psz_value: LPCWSTR,
}

/// `ISTATE_MANAGER_PREPARE_APPLICATION_STATE_INPUTS` (16 bytes on Win64;
/// verified in `IStateManager_PrepareApplicationState` `0x3786a0..0x378787`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct PrepareApplicationStateInputs {
    cb_size: u32,
    dw_flags: u32,
    p_context: *mut c_void,
}

const _: () = assert!(size_of::<IdentityAttribute>() == 24);
const _: () = assert!(offset_of!(IdentityAttribute, psz_namespace) == 0);
const _: () = assert!(offset_of!(IdentityAttribute, psz_name) == 8);
const _: () = assert!(offset_of!(IdentityAttribute, psz_value) == 16);

const _: () = assert!(size_of::<PrepareApplicationStateInputs>() == 16);
const _: () = assert!(offset_of!(PrepareApplicationStateInputs, cb_size) == 0);
const _: () = assert!(offset_of!(PrepareApplicationStateInputs, dw_flags) == 4);
const _: () = assert!(offset_of!(PrepareApplicationStateInputs, p_context) == 8);

// ---------------------------------------------------------------------------
// Bounded PrivateComTable for published IStateManager handles
// ---------------------------------------------------------------------------

struct StateManagerHandle;

static LIVE_STATE_MANAGERS: LazyLock<PrivateComTable<StateManagerHandle>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_STATE_MANAGERS));

// ---------------------------------------------------------------------------
// Checked guest memory, OutputSpan, and validated COM helpers
// ---------------------------------------------------------------------------

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_STATE_MANAGERS.overlaps_any(addr, len)
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    addr != 0 && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    addr != 0
        && addr.checked_add(len).is_some()
        && !overlaps_own_com_header(addr, len)
        && inaccessible(addr, len, true).is_none()
}

#[inline]
fn writable_out_ptr(ppv: *mut *mut c_void) -> bool {
    writable_range(ppv as usize, size_of::<*mut c_void>())
}

unsafe fn read_guid_checked(p: *const Guid) -> Result<Guid, HRESULT> {
    if !readable_range(p as usize, size_of::<Guid>()) {
        return Err(E_POINTER);
    }
    Ok(p.read_unaligned())
}

unsafe fn take_cotask_string(raw: LPWSTR) -> Result<String, HRESULT> {
    let bytes = malloc::extent(raw.cast()).ok_or(E_POINTER)?;
    let value = read_terminated_text(raw as usize, true, MAX_STR_CHARS.min(bytes / 2));
    CoTaskMemFree(raw.cast());
    value.map_err(|_| E_POINTER)
}

struct OwnedCom(*mut c_void);

impl OwnedCom {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                if let Ok(release) = validated_com_method(self.0, 2) {
                    crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

unsafe fn com_qi_checked(obj: *mut c_void, iid: &Guid) -> Result<OwnedCom, HRESULT> {
    if obj.is_null() {
        return Err(E_POINTER);
    }
    let qi = validated_com_method(obj, 0)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi,
        obj as u64,
        iid as *const Guid as u64,
        &mut out as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_NOINTERFACE);
    }
    validated_com_method(out, 2)?;
    Ok(OwnedCom(out))
}

// ---------------------------------------------------------------------------
// Identity / AppId snapshot & retail key-form / hash algorithms
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct IdentitySnapshot {
    // Keyed by (ns_non_empty, exact_ns, lowercased_name) -> (exact_ns, display_name, value),
    // matching retail `id_compare_attributes` (0x32e660) sort order.
    attrs: BTreeMap<(bool, String, String), (String, String, String)>,
}

impl IdentitySnapshot {
    fn insert(&mut self, ns: &str, name: &str, value: &str) {
        let key = (!ns.is_empty(), ns.to_string(), name.to_ascii_lowercase());
        self.attrs
            .insert(key, (ns.to_string(), name.to_string(), value.to_string()));
    }

    fn get_null_ns(&self, name_lower: &str) -> Option<&str> {
        self.attrs
            .get(&(false, String::new(), name_lower.to_string()))
            .map(|(_, _, v)| v.as_str())
    }

    fn set_null_ns(&mut self, name: &str, value: &str) {
        self.insert("", name, value);
    }

    fn canonical_eq(&self, other: &Self) -> bool {
        if self.attrs.len() != other.attrs.len() {
            return false;
        }
        self.attrs
            .iter()
            .zip(other.attrs.iter())
            .all(|((k1, (_, _, v1)), (k2, (_, _, v2)))| k1 == k2 && v1.eq_ignore_ascii_case(v2))
    }
}

#[derive(Clone, Debug, Default)]
struct AppIdSnapshot {
    subscription_id: Option<String>,
    codebase: Option<String>,
    components: Vec<IdentitySnapshot>,
}

impl AppIdSnapshot {
    fn canonical_eq(&self, other: &Self) -> bool {
        let opt_eq = |a: &Option<String>, b: &Option<String>| match (a.as_deref(), b.as_deref()) {
            (None | Some(""), None | Some("")) => true,
            (Some(x), Some(y)) => x == y,
            _ => false,
        };
        opt_eq(&self.subscription_id, &other.subscription_id)
            && opt_eq(&self.codebase, &other.codebase)
            && self.components.len() == other.components.len()
            && self
                .components
                .iter()
                .zip(other.components.iter())
                .all(|(a, b)| a.canonical_eq(b))
    }
}

/// Retail `RtlHashLUnicodeString` (`mscorwks.dll` RVA `0x2c1b60`).
fn rtl_hash_lunicode(s: &str, downcase: bool) -> u64 {
    let mut h0 = 0u64;
    let mut h1 = 0u64;
    let mut h2 = 0u64;
    let mut h3 = 0u64;
    let mut idx = 0usize;
    for unit in s.encode_utf16() {
        let c = if downcase && (0x0041..=0x005A).contains(&unit) {
            (unit + 0x0020) as u64
        } else {
            unit as u64
        };
        match idx & 3 {
            0 => h0 = h0.wrapping_mul(0x1_003F).wrapping_add(c),
            1 => h1 = h1.wrapping_mul(0x1_003F).wrapping_add(c),
            2 => h2 = h2.wrapping_mul(0x1_003F).wrapping_add(c),
            _ => h3 = h3.wrapping_mul(0x1_003F).wrapping_add(c),
        }
        idx += 1;
    }
    let mut res = h1.wrapping_mul(0xFFFF_FFDC_0000_0051);
    res = res.wrapping_add(h3);
    res = res.wrapping_add(h0.wrapping_mul(0x0000_01E5_FFFF_FD27));
    res = res.wrapping_add(h2.wrapping_mul(0x0000_0001_FFFF_FFF7));
    res
}

/// Retail `id_UpdatePseudoKey` (`0x422090`) + `CInternalIdentityAttribute::UpdateDerivedData` (`0x422dc0`).
fn rtl_hash_definition_identity(id: &IdentitySnapshot, ignore_version: bool) -> u64 {
    let mut full = 0u64;
    let mut no_ver = 0u64;
    for ((ns_non_empty, ns, name_lower), (_, _, val)) in &id.attrs {
        let ns_hash = if *ns_non_empty {
            rtl_hash_lunicode(ns, false)
        } else {
            0
        };
        let name_hash = if !name_lower.is_empty() {
            rtl_hash_lunicode(name_lower, true)
        } else {
            0
        };
        let name_ns_hash = ns_hash
            .wrapping_mul(0x0000_0001_FFFF_FFF7)
            .wrapping_add(name_hash);
        let val_hash = rtl_hash_lunicode(val, true);
        let attr_hash = name_ns_hash
            .wrapping_mul(0x0000_0001_FFFF_FFF7)
            .wrapping_add(val_hash);
        full = full
            .wrapping_mul(0x0000_0001_FFFF_FFF7)
            .wrapping_add(attr_hash);
        if !(!*ns_non_empty && name_lower == "version") {
            no_ver = no_ver
                .wrapping_mul(0x0000_0001_FFFF_FFF7)
                .wrapping_add(attr_hash);
        }
    }
    if full == 0 {
        full = 1;
    }
    if no_ver == 0 {
        no_ver = 1;
    }
    if ignore_version {
        no_ver
    } else {
        full
    }
}

/// Retail `CBaseAppId::Hash` (`0x303140`) + `RtlHashDefinitionIdentityList` (`0x4032d0`).
fn rtl_hash_definition_app_id(app: &AppIdSnapshot, ignore_version: bool) -> u64 {
    let h_cb = app
        .codebase
        .as_deref()
        .filter(|s| !s.is_empty())
        .map_or(0, |s| rtl_hash_lunicode(s, false));
    let h_sub = app
        .subscription_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map_or(0, |s| rtl_hash_lunicode(s, false));
    let mut h_list = 0u64;
    for comp in &app.components {
        let ch = rtl_hash_definition_identity(comp, ignore_version);
        h_list = h_list.wrapping_mul(0x1_003F).wrapping_add(ch);
    }
    if h_list == 0 {
        h_list = 1;
    }
    h_cb.wrapping_mul(0x1_003F)
        .wrapping_add(h_list)
        .wrapping_mul(0x1_003F)
        .wrapping_add(h_sub)
}

/// Retail `SanitizeOneCharacter` (`0x404790`).
fn sanitize_one_char(ch: char) -> Option<u8> {
    let c = if ch.is_ascii_uppercase() {
        ch.to_ascii_lowercase() as u32
    } else {
        ch as u32
    };
    if (0x30..=0x39).contains(&c)
        || (0x61..=0x7A).contains(&c)
        || c == 0x2D
        || c == 0x2E
        || c == 0x5F
    {
        Some(c as u8)
    } else {
        None
    }
}

/// Retail `SanitizeAndAppend` (`0x4047f0`): keeps up to `max_len` sanitized chars
/// by filling from both ends and writing `..` at `[mid-1..=mid]` on truncation.
fn sanitize_and_append(out: &mut String, sep: Option<char>, raw: &str, max_len: usize) {
    if raw.is_empty() || max_len < 2 {
        return;
    }
    let san: Vec<u8> = raw.chars().filter_map(sanitize_one_char).collect();
    if san.is_empty() {
        return;
    }
    if !out.is_empty() {
        if let Some(s) = sep {
            out.push(s);
        }
    }
    if san.len() <= max_len {
        for &b in &san {
            out.push(b as char);
        }
        return;
    }
    let mut buf = vec![b'?'; max_len];
    let mut front_i = 0usize;
    let mut back_i = san.len() - 1;
    let mut rsi = 0usize;
    let mut r13 = max_len - 1;
    let mut truncated = false;
    while front_i <= back_i {
        let fc = san[front_i];
        front_i += 1;
        let bc = if front_i <= back_i {
            let b = san[back_i];
            back_i -= 1;
            Some(b)
        } else {
            None
        };
        buf[rsi] = fc;
        rsi += 1;
        let Some(b) = bc else {
            break;
        };
        if rsi > r13 {
            truncated = true;
            break;
        }
        buf[r13] = b;
        if r13 == 0 {
            truncated = front_i <= back_i;
            break;
        }
        r13 -= 1;
        if r13 < rsi {
            if front_i <= back_i {
                truncated = true;
            }
            break;
        }
    }
    if truncated && rsi >= 1 && rsi < max_len {
        buf[rsi - 1] = b'.';
        buf[rsi] = b'.';
    }
    for b in buf {
        out.push(b as char);
    }
}

/// Parse a 4-part dotted version into the retail `_FOUR_PART_VERSION` packed `u64`
/// (`major << 48 | minor << 32 | build << 16 | revision`).
fn parse_four_part_version(s: &str) -> Option<(u16, u16, u16, u16, u64)> {
    let mut parts = s.trim().split('.');
    let major = parts.next()?.parse::<u16>().ok()?;
    let minor = parts.next()?.parse::<u16>().ok()?;
    let build = parts.next()?.parse::<u16>().ok()?;
    let rev = parts.next()?.parse::<u16>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let packed = ((major as u64) << 48)
        | ((minor as u64) << 32)
        | ((build as u64) << 16)
        | (rev as u64);
    Some((major, minor, build, rev, packed))
}

/// Retail `RtlGenerateDefinitionAppIdUnicodeKeyForm` (`0x3047f0` -> `0x3043e0`, flags = 0).
fn generate_def_app_id_unicode_key_form(app: &AppIdSnapshot) -> Result<String, HRESULT> {
    let mut out = String::with_capacity(64);
    if let Some(first) = app.components.first() {
        let Some(name) = first.get_null_ns("name").filter(|s| !s.is_empty()) else {
            return Err(E_INVALIDARG);
        };
        sanitize_and_append(&mut out, Some('_'), name, 10);
        if let Some(pkt) = first
            .get_null_ns("publickeytoken")
            .filter(|s| !s.is_empty())
        {
            sanitize_and_append(&mut out, Some('_'), pkt, 16);
        }
        if let Some(ver) = first.get_null_ns("version").filter(|s| !s.is_empty()) {
            let (major, minor, _, _, _) = parse_four_part_version(ver).ok_or(E_INVALIDARG)?;
            out.push_str(&format!("_{major:04x}.{minor:04x}"));
        }
    }
    let hash = rtl_hash_definition_app_id(app, false);
    out.push_str(&format!("_{hash:016x}"));
    Ok(out)
}

/// Retail `CreateFamilyKeyForm` (`0x361040`): prefix `"F"`, sub-AppId with
/// `codebase = app.codebase` and `components = app.components[..len-1]`, hash ignoring version.
fn create_family_key_form(app: &AppIdSnapshot) -> Result<String, HRESULT> {
    let prefix_len = app.components.len().saturating_sub(1);
    let sub = AppIdSnapshot {
        subscription_id: None,
        codebase: app.codebase.clone(),
        components: app.components[..prefix_len].to_vec(),
    };
    let mut out = String::from("F");
    if let Some(first) = sub.components.first() {
        let Some(name) = first.get_null_ns("name").filter(|s| !s.is_empty()) else {
            return Err(E_INVALIDARG);
        };
        sanitize_and_append(&mut out, Some('_'), name, 10);
        if let Some(pkt) = first
            .get_null_ns("publickeytoken")
            .filter(|s| !s.is_empty())
        {
            sanitize_and_append(&mut out, Some('_'), pkt, 16);
        }
    }
    let hash = rtl_hash_definition_app_id(&sub, true);
    out.push_str(&format!("_{hash:016x}"));
    Ok(out)
}

/// Retail `CreateLocationGroupKeyForm` (`0x360220`): prefix `"Gc"`, sub-AppId with
/// `codebase = app.codebase` and `components[0].publicKeyToken = "0000000000000000"`,
/// hash ignoring version.
fn create_location_group_key_form(app: &AppIdSnapshot) -> Result<String, HRESULT> {
    let prefix_len = app.components.len().saturating_sub(1);
    let mut comps = app.components[..prefix_len].to_vec();
    if let Some(first) = comps.first_mut() {
        first.set_null_ns("publicKeyToken", "0000000000000000");
    }
    let sub = AppIdSnapshot {
        subscription_id: None,
        codebase: app.codebase.clone(),
        components: comps,
    };
    let mut out = String::from("Gc");
    if let Some(first) = sub.components.first() {
        let Some(name) = first.get_null_ns("name").filter(|s| !s.is_empty()) else {
            return Err(E_INVALIDARG);
        };
        sanitize_and_append(&mut out, Some('_'), name, 10);
    }
    let hash = rtl_hash_definition_app_id(&sub, true);
    out.push_str(&format!("_{hash:016x}"));
    Ok(out)
}

/// Retail `CreateIdentityGroupKeyForm` (`0x360ab0`): prefix `"Gi"`, sub-AppId with
/// `codebase = None` and `components = app.components[..len-1]`, hash ignoring version.
fn create_identity_group_key_form(app: &AppIdSnapshot) -> Result<String, HRESULT> {
    let prefix_len = app.components.len().saturating_sub(1);
    let sub = AppIdSnapshot {
        subscription_id: None,
        codebase: None,
        components: app.components[..prefix_len].to_vec(),
    };
    let mut out = String::from("Gi");
    if let Some(first) = sub.components.first() {
        let Some(name) = first.get_null_ns("name").filter(|s| !s.is_empty()) else {
            return Err(E_INVALIDARG);
        };
        sanitize_and_append(&mut out, Some('_'), name, 10);
        if let Some(pkt) = first
            .get_null_ns("publickeytoken")
            .filter(|s| !s.is_empty())
        {
            sanitize_and_append(&mut out, Some('_'), pkt, 16);
        }
    }
    let hash = rtl_hash_definition_app_id(&sub, true);
    out.push_str(&format!("_{hash:016x}"));
    Ok(out)
}

fn format_identity_utf8(id: &IdentitySnapshot) -> String {
    let mut parts = Vec::with_capacity(id.attrs.len());
    if let Some(name) = id.get_null_ns("name") {
        parts.push(name.to_string());
    }
    for ((ns_non_empty, ns, name_lower), (_, disp, val)) in &id.attrs {
        if !*ns_non_empty && name_lower == "name" {
            continue;
        }
        if *ns_non_empty {
            parts.push(format!("{ns}:{disp}={val}"));
        } else {
            parts.push(format!("{disp}={val}"));
        }
    }
    parts.join(", ")
}

fn format_def_app_id_utf8(app: &AppIdSnapshot) -> String {
    let body = app
        .components
        .iter()
        .map(format_identity_utf8)
        .collect::<Vec<_>>()
        .join("/");
    match app.codebase.as_deref() {
        Some(cb) if !cb.is_empty() => format!("{cb}#{body}"),
        _ => body,
    }
}

fn parse_def_app_id_utf8(raw: &[u8]) -> Option<AppIdSnapshot> {
    let text = std::str::from_utf8(raw).ok()?.trim_end_matches('\0').trim();
    if text.is_empty() || text.len() > MAX_REG_VALUE_BYTES {
        return None;
    }
    let (codebase, rest) = match text.split_once('#') {
        Some((cb, r)) => (
            Some(cb.trim().to_string()).filter(|s| !s.is_empty()),
            r.trim(),
        ),
        None => (None, text),
    };
    if rest.is_empty() {
        return None;
    }
    let mut components = Vec::new();
    for seg in rest.split('/') {
        let seg = seg.trim();
        if seg.is_empty() || components.len() >= MAX_APP_PATH_ITEMS {
            return None;
        }
        let mut id = IdentitySnapshot::default();
        let mut first = true;
        for part in seg.split(',') {
            let part = part.trim();
            if part.is_empty() || id.attrs.len() >= MAX_IDENTITY_ATTRS {
                return None;
            }
            if let Some((lhs, rhs)) = part.split_once('=') {
                let lhs = lhs.trim();
                let mut val = rhs.trim();
                if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                    val = &val[1..val.len() - 1];
                }
                if lhs.is_empty() {
                    return None;
                }
                let (ns, name) = match lhs.split_once(':') {
                    Some((n, k)) if !n.is_empty() && !k.is_empty() => (n.trim(), k.trim()),
                    Some(_) => return None,
                    None => ("", lhs),
                };
                id.insert(ns, name, val);
            } else if first {
                id.insert("", "Name", part);
            } else {
                return None;
            }
            first = false;
        }
        components.push(id);
    }
    Some(AppIdSnapshot {
        subscription_id: None,
        codebase,
        components,
    })
}

// ---------------------------------------------------------------------------
// Validated COM readers for IActContext / IDefinitionAppId / IDefinitionIdentity
// ---------------------------------------------------------------------------

unsafe fn read_identity_via_com(obj: *mut c_void) -> Result<IdentitySnapshot, HRESULT> {
    let iface = com_qi_checked(obj, &IID_IDEFINITION_IDENTITY)?;

    // Prefer IDefinitionIdentity::EnumAttributes (slot 5) so all attributes (including
    // custom/namespaced attributes) are captured faithfully. Fall back to GetAttribute
    // (slot 3) if a minimal guest COM callback returns E_NOTIMPL on slot 5.
    {
        let enum_attrs_fn = validated_com_method(iface.as_ptr(), 5)?;
        let mut enum_raw: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            enum_attrs_fn,
            iface.as_ptr() as u64,
            &mut enum_raw as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr >= 0 && !enum_raw.is_null() {
            validated_com_method(enum_raw, 2)?;
            let enum_obj = OwnedCom(enum_raw);
            let enum_iface = com_qi_checked(enum_obj.as_ptr(), &IID_IENUM_IDENTITY_ATTRIBUTE)?;
            let mut snap = IdentitySnapshot::default();
            for i in 0..=MAX_IDENTITY_ATTRS {
                let next_fn = validated_com_method(enum_iface.as_ptr(), 3)?;
                let mut attr = IdentityAttribute {
                    psz_namespace: null(),
                    psz_name: null(),
                    psz_value: null(),
                };
                let mut fetched: usize = 0;
                let nhr = crate::call_guest8(
                    next_fn,
                    enum_iface.as_ptr() as u64,
                    1,
                    &mut attr as *mut IdentityAttribute as u64,
                    &mut fetched as *mut usize as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if nhr < 0 {
                    return Err(nhr);
                }
                if fetched == 0 {
                    break;
                }
                if i == MAX_IDENTITY_ATTRS || fetched != 1 {
                    return Err(E_INVALIDARG);
                }
                let ns = if attr.psz_namespace.is_null() {
                    String::new()
                } else {
                    read_terminated_text(attr.psz_namespace as usize, true, MAX_STR_CHARS)
                        .map_err(|_| E_POINTER)?
                };
                if attr.psz_name.is_null() {
                    return Err(E_INVALIDARG);
                }
                let name = read_terminated_text(attr.psz_name as usize, true, MAX_STR_CHARS)
                    .map_err(|_| E_POINTER)?;
                let val = if attr.psz_value.is_null() {
                    String::new()
                } else {
                    read_terminated_text(attr.psz_value as usize, true, MAX_STR_CHARS)
                        .map_err(|_| E_POINTER)?
                };
                if name.is_empty() || snap.attrs.contains_key(&(!ns.is_empty(), ns.clone(), name.to_ascii_lowercase())) {
                    return Err(E_INVALIDARG);
                }
                snap.insert(&ns, &name, &val);
                if nhr == S_FALSE {
                    break;
                }
            }
            return Ok(snap);
        } else if hr >= 0 {
            return Err(E_INVALIDARG);
        } else if hr != E_NOTIMPL {
            return Err(hr);
        }
    }

    let mut snap = IdentitySnapshot::default();
    for attr_name in [
        "Name",
        "Version",
        "Culture",
        "Language",
        "PublicKeyToken",
        "ProcessorArchitecture",
        "Type",
        "VersionScope",
    ] {
        let get_attr = validated_com_method(iface.as_ptr(), 3)?;
        let name_w = to_wide_z(attr_name);
        let mut out_w: LPWSTR = null_mut();
        let hr = crate::call_guest8(
            get_attr,
            iface.as_ptr() as u64,
            0,
            name_w.as_ptr() as u64,
            &mut out_w as *mut LPWSTR as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if !out_w.is_null() {
            let val = take_cotask_string(out_w)?;
            if !val.is_empty() {
                snap.insert("", attr_name, &val);
            }
        }
    }
    Ok(snap)
}

unsafe fn read_optional_cotask_getter(iface: *mut c_void, slot: usize) -> Result<Option<String>, HRESULT> {
    let getter = validated_com_method(iface, slot)?;
    let mut out_w: LPWSTR = null_mut();
    let hr = crate::call_guest8(
        getter,
        iface as u64,
        &mut out_w as *mut LPWSTR as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        if hr == E_NOTIMPL {
            return Ok(None);
        }
        return Err(hr);
    }
    if out_w.is_null() {
        return Ok(None);
    }
    let val = take_cotask_string(out_w)?;
    Ok(Some(val).filter(|s| !s.is_empty()))
}

unsafe fn read_def_app_id_via_com(obj: *mut c_void) -> Result<AppIdSnapshot, HRESULT> {
    let app = com_qi_checked(obj, &IID_IDEFINITION_APPID)?;
    // IDefinitionAppId: slot 3 = get_SubscriptionId, slot 5 = get_Codebase, slot 7 = EnumAppPath.
    let subscription_id = read_optional_cotask_getter(app.as_ptr(), 3)?;
    let codebase = read_optional_cotask_getter(app.as_ptr(), 5)?;

    let enum_app_path = validated_com_method(app.as_ptr(), 7)?;
    let mut enum_raw: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        enum_app_path,
        app.as_ptr() as u64,
        &mut enum_raw as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let mut components = Vec::new();
    if !enum_raw.is_null() {
        validated_com_method(enum_raw, 2)?;
        let enum_obj = OwnedCom(enum_raw);
        let enum_iface = com_qi_checked(enum_obj.as_ptr(), &IID_IENUM_DEFINITION_IDENTITY)?;
        for i in 0..=MAX_APP_PATH_ITEMS {
            let next_fn = validated_com_method(enum_iface.as_ptr(), 3)?;
            let mut item_raw: *mut c_void = null_mut();
            let mut fetched: usize = 0;
            let nhr = crate::call_guest8(
                next_fn,
                enum_iface.as_ptr() as u64,
                1,
                &mut item_raw as *mut *mut c_void as u64,
                &mut fetched as *mut usize as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if nhr < 0 {
                return Err(nhr);
            }
            if nhr == S_FALSE && fetched == 0 && item_raw.is_null() {
                break;
            }
            if item_raw.is_null() {
                return Err(E_INVALIDARG);
            }
            validated_com_method(item_raw, 2)?;
            let item = OwnedCom(item_raw);
            if i == MAX_APP_PATH_ITEMS || fetched != 1 {
                return Err(E_INVALIDARG);
            }
            components.push(read_identity_via_com(item.as_ptr())?);
            if nhr == S_FALSE {
                break;
            }
        }
    }
    let snapshot = AppIdSnapshot {
        subscription_id,
        codebase,
        components,
    };
    if snapshot.components.is_empty() || snapshot.components.iter().any(|c|
        c.get_null_ns("name").is_none_or(str::is_empty)) {
        return Err(E_INVALIDARG);
    }
    if !parse_def_app_id_utf8(format_def_app_id_utf8(&snapshot).as_bytes())
        .is_some_and(|parsed| parsed.canonical_eq(&snapshot)) {
        return Err(E_NOTIMPL);
    }
    Ok(snapshot)
}

unsafe fn read_def_app_id_from_act_context(p_context: *mut c_void) -> Result<AppIdSnapshot, HRESULT> {
    let act_ctx = com_qi_checked(p_context, &IID_IACT_CONTEXT)?;
    // IActContext slot 3 = GetAppId(IDefinitionAppId **ppAppId).
    let get_app_id = validated_com_method(act_ctx.as_ptr(), 3)?;
    let mut app_id_raw: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        get_app_id,
        act_ctx.as_ptr() as u64,
        &mut app_id_raw as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if app_id_raw.is_null() {
        return Err(E_INVALIDARG);
    }
    validated_com_method(app_id_raw, 2)?;
    let app_id = OwnedCom(app_id_raw);
    read_def_app_id_via_com(app_id.as_ptr())
}

// ---------------------------------------------------------------------------
// Guest registry & LocalAppData path helpers (exact retail schema)
// ---------------------------------------------------------------------------

fn registry_error(code: u32) -> HRESULT {
    if code as i32 <= 0 { code as i32 } else { (0x8007_0000 | (code & 0xffff)) as i32 }
}

fn reg_query_value(
    subkey: &str,
    value_name: &str,
) -> Result<Option<(u32, Vec<u8>)>, HRESULT> {
    user_value_transaction(&[(subkey, value_name, None)], false, |old| {
        match old[0] {
            Some((_, bytes)) if bytes.len() > MAX_REG_VALUE_BYTES => Err(E_OUTOFMEMORY as u32),
            item => Ok(item.map(|(ty, data)| (ty, data.to_vec()))),
        }
    }).map_err(registry_error)
}

fn decode_reg_sz(bytes: &[u8]) -> Option<String> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = words.iter().position(|&w| w == 0).unwrap_or(words.len());
    if end + 1 < words.len() {
        return None;
    }
    String::from_utf16(&words[..end]).ok()
}

/// Retail `pBase32Encode` (`0x425520`) on 15 bytes -> 24 Base32 chars using RVA `0x29bd0`.
fn encode_retail_base32(bytes: &[u8; 15]) -> String {
    let mut out = String::with_capacity(24);
    let mut acc: u32 = 0;
    let mut bits: i32 = 0;
    for &b in bytes {
        acc = (acc << 8) | (b as u32);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((acc >> bits) & 0x1F) as usize;
            out.push(RETAIL_BASE32_ALPHABET[idx] as char);
        }
    }
    if bits > 0 {
        let idx = ((acc << (5 - bits)) & 0x1F) as usize;
        out.push(RETAIL_BASE32_ALPHABET[idx] as char);
    }
    out
}

fn generate_random_store_string() -> String {
    let mut bytes = [0u8; 15];
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
    encode_retail_base32(&bytes)
}

/// Retail `FormatRandomStringAsPathElements` (`0x425850`): requires >= 22 chars and
/// splits into two 8.3 path elements (`chars[0..8].chars[8..11]`, `chars[11..19].chars[19..22]`).
fn format_random_string_as_path_elements(s: &str) -> Result<(String, String), HRESULT> {
    if !s.is_ascii() || s.len() < 22 || s.len() > 64 {
        return Err(E_INTERNAL_ERROR);
    }
    if !s.bytes().take(22).all(|b| b.is_ascii_alphanumeric()) {
        return Err(E_INTERNAL_ERROR);
    }
    let first = format!("{}.{}", &s[0..8], &s[8..11]);
    let second = format!("{}.{}", &s[11..19], &s[19..22]);
    Ok((first, second))
}

/// Retail `GetOrGenerateRandomPathComponents` (`0x35c710`) for `storepaths_CStateStore`.
fn get_or_generate_random_path_elements(
    publish: impl FnOnce(String, String) -> Result<(), HRESULT>,
) -> Result<(), HRESULT> {
    let generated = generate_random_store_string();
    let wide = to_wide_z(&generated);
    let raw_bytes: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();
    let entry = (STATE_MANAGER_REG_ROOT, VALUE_STATE_STORE_RANDOM_STRING, Some((REG_SZ, raw_bytes.as_slice())));
    user_value_transaction(&[entry], true, |old| {
        let value = match old[0] {
            None => generated,
            Some((REG_SZ, data)) if data.len() <= 130 => decode_reg_sz(data).ok_or(E_INTERNAL_ERROR as u32)?,
            _ => return Err(E_INTERNAL_ERROR as u32),
        };
        let (a, b) = format_random_string_as_path_elements(&value).map_err(|hr| hr as u32)?;
        publish(a, b).map_err(|hr| hr as u32)
    }).map_err(registry_error)
}

/// Retail `CUserFilesystemLocalAppDataDirectoryPath::FormFullPath` (`0x35b890`):
/// resolves `SHGetSpecialFolderPathW(NULL, buf, CSIDL_LOCAL_APPDATA, FALSE)` first,
/// falling back to `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders\Local AppData`.
unsafe fn resolve_local_app_data() -> Result<String, HRESULT> {
    let mut buf = [0u16; 261];
    if SHGetSpecialFolderPathW(null_mut(), buf.as_mut_ptr(), CSIDL_LOCAL_APPDATA, FALSE) != FALSE {
        let end = buf.iter().position(|&w| w == 0).unwrap_or(buf.len());
        if let Ok(s) = String::from_utf16(&buf[..end]) {
            let trimmed = s.trim_end_matches(['\\', '/']);
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
    }
    if let Some((REG_SZ, bytes)) = reg_query_value(SHELL_FOLDERS_REG_PATH, VALUE_LOCAL_APPDATA)? {
        if let Some(s) = decode_reg_sz(&bytes) {
            let trimmed = s.trim_end_matches(['\\', '/']);
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
    }
    Err(E_FAIL)
}

// ---------------------------------------------------------------------------
// IStateManager (7 slots, RVA 0x179b8, {07662534-750b-4ed5-9cfb-1c5bc5acfd07})
// ---------------------------------------------------------------------------

unsafe extern "win64" fn istate_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_STATE_MANAGERS.query_interface(
        this,
        riid,
        ppv,
        &[IID_ISTATE_MANAGER],
        writable_out_ptr,
    )
}

unsafe extern "win64" fn istate_add_ref(this: *mut c_void) -> u32 {
    LIVE_STATE_MANAGERS.add_ref(this)
}

unsafe extern "win64" fn istate_release(this: *mut c_void) -> u32 {
    LIVE_STATE_MANAGERS.release(this).0
}

/// Slot 3: `PrepareApplicationState(pInputs, pOutputs)` (`0x378d10` -> `0x3786a0`).
unsafe extern "win64" fn istate_prepare_application_state(
    this: *mut c_void,
    p_inputs: *const u8,
    p_outputs: *mut u8,
) -> HRESULT {
    let Some(_handle) = LIVE_STATE_MANAGERS.pin(this) else {
        return E_INVALIDARG;
    };
    if p_inputs.is_null() || !readable_range(p_inputs as usize, 8) {
        return E_POINTER;
    }
    let cb_size = p_inputs.cast::<u32>().read_unaligned() as usize;
    let dw_flags = p_inputs.add(4).cast::<u32>().read_unaligned();
    if cb_size < 8 || cb_size > MAX_INPUT_STRUCT_SIZE {
        return E_INVALIDARG;
    }
    if !readable_range(p_inputs as usize, cb_size) {
        return E_POINTER;
    }
    // Retail 0x37871b..0x378761: FLAG_HAS_CONTEXT (0x1) is required and needs >= 16 bytes.
    if (dw_flags & 1) == 0 || cb_size < size_of::<PrepareApplicationStateInputs>() {
        return E_INVALIDARG;
    }
    let p_context = p_inputs.add(8).cast::<*mut c_void>().read_unaligned();
    if p_context.is_null() {
        return E_POINTER;
    }
    if !p_outputs.is_null() && !writable_range(p_outputs as usize, 8) {
        return E_POINTER;
    }
    E_NOTIMPL
}

/// Slot 4: `SetApplicationRunningState(dwFlags, pContext, ulState, pulDisposition)`
/// (`0x378d20` -> `0x378880` -> `0x2e2da0` -> `0x3652d0`).
unsafe extern "win64" fn istate_set_application_running_state(
    this: *mut c_void,
    dw_flags: u32,
    p_context: *mut c_void,
    ul_state: u32,
    pul_disposition: *mut u32,
) -> HRESULT {
    let Some(_handle) = LIVE_STATE_MANAGERS.pin(this) else {
        return E_INVALIDARG;
    };
    let out_span = if pul_disposition.is_null() {
        None
    } else {
        let Some(span) = OutputSpan::capture(pul_disposition as usize, size_of::<u32>(), writable_range) else {
            return E_POINTER;
        };
        if !span.publish(None, || pul_disposition.write_unaligned(0)) {
            return E_POINTER;
        }
        Some(span)
    };
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    if p_context.is_null() {
        return E_POINTER;
    }
    if ul_state != RUNNING_STATE_STARTING && ul_state != RUNNING_STATE_RUNNING {
        return E_INVALIDARG;
    }

    // Consume guest IActContext -> IDefinitionAppId with no lock held across COM reentry.
    let app = match read_def_app_id_from_act_context(p_context) {
        Ok(a) => a,
        Err(hr) => return hr,
    };
    let app_key = match generate_def_app_id_unicode_key_form(&app) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let family_key = match create_family_key_form(&app) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let loc_group_key = match create_location_group_key_form(&app) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let id_group_key = match create_identity_group_key_form(&app) {
        Ok(k) => k,
        Err(hr) => return hr,
    };

    if !LIVE_STATE_MANAGERS.pin(this).is_some_and(|h| Arc::ptr_eq(&h, &_handle)) {
        return E_INVALIDARG;
    }

    let app_reg_path = format!(r"{STATE_MANAGER_REG_ROOT}\Applications\{app_key}");
    let fam_reg_path = format!(r"{STATE_MANAGER_REG_ROOT}\Families\{family_key}");
    let loc_reg_path = format!(r"{STATE_MANAGER_REG_ROOT}\Families\{loc_group_key}");
    let idg_reg_path = format!(r"{STATE_MANAGER_REG_ROOT}\Families\{id_group_key}");

    let running = ul_state == RUNNING_STATE_RUNNING;
    let encoded = format_def_app_id_utf8(&app);
    let version = running.then_some((REG_BINARY, encoded.as_bytes()));
    let entries = [
        (fam_reg_path.as_str(), VALUE_LAST_RUN_VERSION, version),
        (loc_reg_path.as_str(), VALUE_LAST_RUN_VERSION, version),
        (idg_reg_path.as_str(), VALUE_LAST_RUN_VERSION, version),
        (app_reg_path.as_str(), VALUE_HAS_RUN_BEFORE, running.then_some((REG_BINARY, &[1][..]))),
    ];
    // A single HKCU snapshot covers the three migration keys. Publish the
    // disposition only after all access checks, before the infallible writes.
    user_value_transaction(&entries[..if running { 4 } else { 3 }], false, |old| {
        for (index, item) in old[..3].iter().enumerate() {
            let Some((ty, bytes)) = *item else { continue };
            if ty != REG_BINARY || bytes.len() > MAX_REG_VALUE_BYTES {
                return Err(E_INTERNAL_ERROR as u32);
            }
            let prev_app = parse_def_app_id_utf8(bytes).ok_or(E_INTERNAL_ERROR as u32)?;
            if running {
                continue;
            }
            if prev_app.canonical_eq(&app) {
                continue;
            }
            if prev_app.components.len() != app.components.len() {
                return Err(E_INTERNAL_ERROR as u32);
            }
            let cur_ver = app
                .components
                .last()
                .and_then(|c| c.get_null_ns("version"))
                .and_then(parse_four_part_version)
                .map(|(_, _, _, _, p)| p);
            let prev_ver = prev_app
                .components
                .last()
                .and_then(|c| c.get_null_ns("version"))
                .and_then(parse_four_part_version)
                .map(|(_, _, _, _, p)| p);
            match (cur_ver, prev_ver) {
                (Some(cv), Some(pv)) if cv < pv => {
                    // Retail 0x365ea3 / 0x3660de / 0x366252: downgrade skips migration.
                    break;
                }
                (Some(_), Some(_)) => {
                    // Retail 0x366280..0x3662ac: upgrade triggers PerformMigration (0x364a40).
                    // IdentityGroup additionally checks DoesDeploymentManifestIncludeDeploymentProvider.
                    if index != 2 || app.codebase.as_deref().is_some_and(|s| !s.is_empty()) {
                        return Err(E_NOTIMPL as u32);
                    }
                    break;
                }
                _ => break,
            }
        }
        let disposition = if running {
            match old[3] {
                None => DISP_RUNNING_FIRST_TIME,
                Some((REG_BINARY, [1])) => DISP_RUNNING,
                _ => return Err(E_INTERNAL_ERROR as u32),
            }
        } else {
            DISP_STARTING
        };
        if let Some(ref span) = out_span {
            if !span.publish(None, || pul_disposition.write_unaligned(disposition)) {
                return Err(E_POINTER as u32);
            }
        }
        Ok(S_OK)
    }).unwrap_or_else(registry_error)
}

/// Slot 5: `GetApplicationStateFilesystemLocation(dwFlags, pAppId, pComponent, pCoordinateList, ppszPath)`
/// (`0x378d40` -> `0x3789f0` -> `0x2e2f50` -> `0x361df0` / `0x361f24`).
unsafe extern "win64" fn istate_get_application_state_filesystem_location(
    this: *mut c_void,
    dw_flags: u32,
    p_app_id: *mut c_void,
    p_component: *mut c_void,
    p_coordinate_list: *const c_void,
    ppsz_path: *mut LPWSTR,
) -> HRESULT {
    let Some(_handle) = LIVE_STATE_MANAGERS.pin(this) else {
        return E_INVALIDARG;
    };
    let slot = ppsz_path as usize;
    let Some(out_span) = OutputSpan::capture(slot, size_of::<LPWSTR>(), writable_range) else {
        return E_POINTER;
    };
    if !out_span.publish(None, || ppsz_path.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    if p_app_id.is_null() {
        return E_POINTER;
    }
    // Retail 0x378a94..0x378abd: non-null pCoordinateList immediately returns E_NOTIMPL.
    if !p_coordinate_list.is_null() {
        return E_NOTIMPL;
    }

    // Retail 0x378ad7..0x378b22: ConvertIn(pAppId), then ConvertIn(pComponent) if non-null.
    let app = match read_def_app_id_via_com(p_app_id) {
        Ok(a) => a,
        Err(hr) => return hr,
    };
    if !p_component.is_null() {
        if let Err(hr) = com_qi_checked(p_component, &IID_IDEFINITION_IDENTITY) {
            return hr;
        }
        // Retail 0x361eee..0x361f08: CDefaultStateManager returns STATUS_NOT_IMPLEMENTED -> E_NOTIMPL.
        return E_NOTIMPL;
    }

    // Retail 0x361f24: IdentityToKeyFormWithLessStack<DEFINITION_APPID> -> RtlGenerateDefinitionAppIdUnicodeKeyForm.
    let key_form = match generate_def_app_id_unicode_key_form(&app) {
        Ok(k) => k,
        Err(hr) => return hr,
    };

    if !LIVE_STATE_MANAGERS.pin(this).is_some_and(|h| Arc::ptr_eq(&h, &_handle)) {
        return E_INVALIDARG;
    }
    if !out_span.publish(None, || ()) {
        return E_POINTER;
    }

    let local_app_data = match resolve_local_app_data() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    // Both random directory names are exactly 12 ASCII characters. Allocate
    // before locking HKCU: IMallocSpy can reenter or release this manager.
    let path = |a: &str, b: &str| format!(r"{local_app_data}\Apps\2.0\Data\{a}\{b}\{key_form}\Data");
    let len = (path("", "").encode_utf16().count() + 24 + 1) * 2;
    let raw = CoTaskMemAlloc(len);
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let path_span = OutputSpan::capture(raw as usize, len, writable_range);
    let result = if !LIVE_STATE_MANAGERS.pin(this).is_some_and(|h| Arc::ptr_eq(&h, &_handle)) {
        Err(E_INVALIDARG)
    } else if malloc::extent(raw).is_none_or(|n| n < len)
        || ((raw as usize) < slot + size_of::<LPWSTR>() && slot < (raw as usize).saturating_add(len))
    {
        Err(E_POINTER)
    } else if let Some(ref path_span) = path_span {
        get_or_generate_random_path_elements(|a, b| {
            let wide = to_wide_z(&path(&a, &b));
            if wide.len() * 2 != len || !out_span.publish(Some(path_span), || {
                copy_nonoverlapping(wide.as_ptr().cast::<u8>(), raw.cast::<u8>(), len);
                ppsz_path.write_unaligned(raw.cast());
            }) {
                return Err(E_POINTER);
            }
            Ok(())
        })
    } else {
        Err(E_POINTER)
    };
    if let Err(hr) = result {
        CoTaskMemFree(raw);
        return hr;
    }
    S_OK
}

/// Slot 6: `Scavenge(dwFlags, pulDisposition)` (`0x378d70` -> `0x378c40` -> `0x3663e0`).
unsafe extern "win64" fn istate_scavenge(
    this: *mut c_void,
    dw_flags: u32,
    pul_disposition: *mut u32,
) -> HRESULT {
    let Some(_handle) = LIVE_STATE_MANAGERS.pin(this) else {
        return E_INVALIDARG;
    };
    if !pul_disposition.is_null() {
        if !writable_range(pul_disposition as usize, size_of::<u32>()) {
            return E_POINTER;
        }
        pul_disposition.write_unaligned(0);
    }
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

fn istate_manager_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            istate_qi as *const () as usize,
            istate_add_ref as *const () as usize,
            istate_release as *const () as usize,
            istate_prepare_application_state as *const () as usize,
            istate_set_application_running_state as *const () as usize,
            istate_get_application_state_filesystem_location as *const () as usize,
            istate_scavenge as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported mscorwks.dll!GetUserStateManagerInternal
// ---------------------------------------------------------------------------

/// `STDAPI GetUserStateManagerInternal(DWORD dwFlags, HANDLE hToken, REFIID riid, IUnknown **ppv)`
pub unsafe extern "win64" fn GetUserStateManagerInternal(
    dw_flags: u32,
    h_token: HANDLE,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_res = read_guid_checked(riid);
    if !writable_out_ptr(ppv) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    if !h_token.is_null() {
        return E_NOTIMPL;
    }
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid != IID_IUnknown && iid != IID_ISTATE_MANAGER {
        return E_NOINTERFACE;
    }
    match LIVE_STATE_MANAGERS.alloc(istate_manager_vtable(), Arc::new(StateManagerHandle)) {
        Ok(raw) => {
            ppv.write_unaligned(raw);
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegDeleteValueW, RegOpenKeyExW};
    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;

    const IID_BOGUS: Guid = guid("11223344-5566-7788-99aa-bbccddeeff00");

    #[repr(C)]
    struct ActCtxSourceDefAppId {
        cb_size: u32,
        dw_flags: u32,
        p_app_id: *mut c_void,
    }

    #[repr(C)]
    struct ActCtxSource {
        cb_size: u32,
        dw_flags: u32,
        dw_source_type: u32,
        _pad: u32,
        p_data: *const ActCtxSourceDefAppId,
    }

    #[repr(C)]
    struct ActCtxParams {
        cb_size: u32,
        dw_flags: u32,
        psz_custom_store_list: LPCWSTR,
        psz_culture_list: LPCWSTR,
        psz_proc_arch_list: LPCWSTR,
        p_source: *const ActCtxSource,
        w_proc_arch: u16,
        _pad: u16,
        dw_store_type: u32,
    }

    unsafe fn make_def_app_id(text: &str) -> OwnedCom {
        let mut auth_raw: *mut c_void = null_mut();
        assert_eq!(super::super::GetAppIdAuthority(&mut auth_raw), S_OK);
        let auth = OwnedCom(auth_raw);
        let f = validated_com_method(auth.as_ptr(), 3).unwrap();
        let wide = to_wide_z(text);
        let mut out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            f,
            auth.as_ptr() as u64,
            0,
            wide.as_ptr() as u64,
            &mut out as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        assert_eq!(hr, S_OK);
        assert!(!out.is_null());
        OwnedCom(out)
    }

    unsafe fn make_act_context(def_app_id: *mut c_void) -> OwnedCom {
        let src_data = ActCtxSourceDefAppId {
            cb_size: size_of::<ActCtxSourceDefAppId>() as u32,
            dw_flags: 0,
            p_app_id: def_app_id,
        };
        let src = ActCtxSource {
            cb_size: size_of::<ActCtxSource>() as u32,
            dw_flags: 0,
            dw_source_type: 1, // ACTCTX_SOURCE_DEFINITION
            _pad: 0,
            p_data: &src_data,
        };
        let params = ActCtxParams {
            cb_size: size_of::<ActCtxParams>() as u32,
            dw_flags: 0x10, // ACTCTX_FLAG_SOURCE
            psz_custom_store_list: null(),
            psz_culture_list: null(),
            psz_proc_arch_list: null(),
            p_source: &src,
            w_proc_arch: 0,
            _pad: 0,
            dw_store_type: 0,
        };
        let mut ctx_raw: *mut c_void = null_mut();
        assert_eq!(
            super::super::CreateActContext((&params as *const ActCtxParams).cast(), &mut ctx_raw),
            S_OK
        );
        assert!(!ctx_raw.is_null());
        OwnedCom(ctx_raw)
    }

    #[test]
    fn retail_hash_and_key_form_match_mscorwks_constants() {
        // Exact 64-bit hashes embedded in CInternalIdentityAttribute::UpdateDerivedData (0x422dc0).
        assert_eq!(rtl_hash_lunicode("type", true), 0x0000_CC13_FFFE_D86A);
        assert_eq!(rtl_hash_lunicode("publicKey", true), 0x6B73_4F8B_E94A_C4F6);
        assert_eq!(
            rtl_hash_lunicode("platformScope", true),
            0x847F_3445_195E_DF21
        );
        assert_eq!(rtl_hash_lunicode("name", true), 0x0000_C409_FFFE_E203);

        let mut s = String::new();
        sanitize_and_append(&mut s, Some('_'), "State381App.application", 10);
        assert_eq!(s, "stat..tion");

        let (r1, r2) = format_random_string_as_path_elements("0123456789ABCDEGHJKLMNOP").unwrap();
        assert_eq!(r1, "01234567.89A");
        assert_eq!(r2, "BCDEGHJK.LMN");

        let mut dep = IdentitySnapshot::default();
        dep.insert("", "Name", "State381App.application");
        dep.insert("", "Version", "2.1.0.0");
        dep.insert("", "Culture", "neutral");
        dep.insert("", "PublicKeyToken", "0123456789abcdef");
        dep.insert("", "ProcessorArchitecture", "amd64");

        let mut exe = IdentitySnapshot::default();
        exe.insert("", "Name", "State381App.exe");
        exe.insert("", "Version", "2.1.0.0");
        exe.insert("", "Culture", "neutral");
        exe.insert("", "PublicKeyToken", "0123456789abcdef");
        exe.insert("", "ProcessorArchitecture", "amd64");
        exe.insert("", "Type", "win32");

        let app = AppIdSnapshot {
            subscription_id: None,
            codebase: Some("http://localhost/state381/State381App.application".to_string()),
            components: vec![dep, exe],
        };
        assert_eq!(
            generate_def_app_id_unicode_key_form(&app).unwrap(),
            "stat..tion_0123456789abcdef_0002.0001_1b9b4e8f0d37ceb7"
        );
    }

    #[test]
    fn entrypoint_validation_and_com_lifecycle() {
        unsafe {
            let mut out: *mut c_void = 0xdeadusize as *mut c_void;
            assert_eq!(
                GetUserStateManagerInternal(1, null_mut(), &IID_ISTATE_MANAGER, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());

            out = 0xdeadusize as *mut c_void;
            assert_eq!(
                GetUserStateManagerInternal(0, 4usize as HANDLE, &IID_ISTATE_MANAGER, &mut out),
                E_NOTIMPL
            );
            assert!(out.is_null());

            assert_eq!(
                GetUserStateManagerInternal(0, null_mut(), &IID_ISTATE_MANAGER, null_mut()),
                E_POINTER
            );

            out = 0xdeadusize as *mut c_void;
            assert_eq!(
                GetUserStateManagerInternal(0, null_mut(), null(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            out = 0xdeadusize as *mut c_void;
            assert_eq!(
                GetUserStateManagerInternal(0, null_mut(), &IID_BOGUS, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            let mut sm_raw: *mut c_void = null_mut();
            assert_eq!(
                GetUserStateManagerInternal(0, null_mut(), &IID_ISTATE_MANAGER, &mut sm_raw),
                S_OK
            );
            assert!(!sm_raw.is_null());
            let sm = OwnedCom(sm_raw);

            let mut unk: *mut c_void = null_mut();
            assert_eq!(istate_qi(sm.as_ptr(), &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, sm.as_ptr());
            assert_eq!(istate_release(unk), 1);

            let mut disp: u32 = 99;
            assert_eq!(istate_scavenge(sm.as_ptr(), 1, &mut disp), E_INVALIDARG);
            assert_eq!(disp, 0);
            assert_eq!(istate_scavenge(sm.as_ptr(), 0, &mut disp), E_NOTIMPL);
            assert_eq!(disp, 0);
        }
    }

    #[test]
    fn failed_run_does_not_publish_a_partial_family_or_first_run() {
        use crate::advapi32::{RegCreateKeyW, RegOverridePredefKey};
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                unsafe { RegOverridePredefKey(HKEY_CURRENT_USER, null_mut()); }
            }
        }
        unsafe {
            let mut sm = null_mut();
            assert_eq!(GetUserStateManagerInternal(0, null_mut(), &IID_ISTATE_MANAGER, &mut sm), S_OK);
            let sm = OwnedCom(sm);
            let app = make_def_app_id("Atomic381.application, Version=1.0.0.0/Atomic381.exe, Version=1.0.0.0");
            let ctx = make_act_context(app.as_ptr());
            let snapshot = read_def_app_id_via_com(app.as_ptr()).unwrap();
            let family = format!(r"{STATE_MANAGER_REG_ROOT}\Families\{}", create_family_key_form(&snapshot).unwrap());
            let application = format!(r"{STATE_MANAGER_REG_ROOT}\Applications\{}", generate_def_app_id_unicode_key_form(&snapshot).unwrap());
            let sub = to_wide_z("TestState381Atomic");
            let (mut key, mut reader) = (null_mut(), null_mut());
            assert_eq!(RegCreateKeyW(HKEY_CURRENT_USER, sub.as_ptr(), &mut key), 0);
            assert_eq!(RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, 1, &mut reader), 0);
            let _reset = Reset;
            assert_eq!(RegOverridePredefKey(HKEY_CURRENT_USER, reader), 0);
            let mut disp = 123;
            let run = |out: &mut u32| istate_set_application_running_state(sm.as_ptr(), 0, ctx.as_ptr(), 2, out);
            assert_eq!(run(&mut disp), 0x8007_0005u32 as i32);
            assert_eq!(disp, 0);
            assert_eq!(RegOverridePredefKey(HKEY_CURRENT_USER, key), 0);
            assert_eq!(reg_query_value(&family, VALUE_LAST_RUN_VERSION), Ok(None));
            user_value_transaction(&[(&application, VALUE_HAS_RUN_BEFORE, Some((REG_SZ, &[1, 0])))], false, |_| Ok(())).unwrap();
            assert_eq!(run(&mut disp), E_INTERNAL_ERROR);
            assert_eq!(disp, 0);
            assert_eq!(reg_query_value(&family, VALUE_LAST_RUN_VERSION), Ok(None));
            assert_eq!(reg_query_value(&application, VALUE_HAS_RUN_BEFORE), Ok(Some((REG_SZ, vec![1, 0]))));
            RegCloseKey(reader);
            RegCloseKey(key);
        }
    }

    #[test]
    fn running_state_and_filesystem_location_round_trip_via_act_context() {
        unsafe {
            let mut sm_raw: *mut c_void = null_mut();
            assert_eq!(
                GetUserStateManagerInternal(0, null_mut(), &IID_ISTATE_MANAGER, &mut sm_raw),
                S_OK
            );
            let sm = OwnedCom(sm_raw);

            let app_v2_text = "http://localhost/unit381/Unit381App.application#Unit381App.application, Version=2.1.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64/Unit381App.exe, Version=2.1.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64, Type=win32";
            let app_v1_text = "http://localhost/unit381/Unit381App.application#Unit381App.application, Version=1.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64/Unit381App.exe, Version=1.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64, Type=win32";
            let app_v3_text = "http://localhost/unit381/Unit381App.application#Unit381App.application, Version=3.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64/Unit381App.exe, Version=3.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef, ProcessorArchitecture=amd64, Type=win32";

            let app_v2 = make_def_app_id(app_v2_text);
            let app_v1 = make_def_app_id(app_v1_text);
            let app_v3 = make_def_app_id(app_v3_text);
            let ctx_v2 = make_act_context(app_v2.as_ptr());
            let ctx_v1 = make_act_context(app_v1.as_ptr());
            let ctx_v3 = make_act_context(app_v3.as_ptr());

            let key_v2 =
                generate_def_app_id_unicode_key_form(&read_def_app_id_via_com(app_v2.as_ptr()).unwrap())
                    .unwrap();
            let app_reg_path = format!(r"{STATE_MANAGER_REG_ROOT}\Applications\{key_v2}");

            // Ensure clean initial state for this unit test app key.
            let sub_w = to_wide_z(&app_reg_path);
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey) == 0 {
                let val_w = to_wide_z(VALUE_HAS_RUN_BEFORE);
                RegDeleteValueW(hkey, val_w.as_ptr());
                RegCloseKey(hkey);
            }

            let mut disp: u32 = 99;
            assert_eq!(
                istate_set_application_running_state(
                    sm.as_ptr(),
                    0,
                    ctx_v2.as_ptr(),
                    RUNNING_STATE_STARTING,
                    &mut disp
                ),
                S_OK
            );
            assert_eq!(disp, DISP_STARTING);

            assert_eq!(
                istate_set_application_running_state(
                    sm.as_ptr(),
                    0,
                    ctx_v2.as_ptr(),
                    RUNNING_STATE_RUNNING,
                    &mut disp
                ),
                S_OK
            );
            assert_eq!(disp, DISP_RUNNING_FIRST_TIME);

            // Registry HasRunBefore is genuinely persisted under the exact retail key.
            let (ty, data) = reg_query_value(&app_reg_path, VALUE_HAS_RUN_BEFORE)
                .unwrap()
                .unwrap();
            assert_eq!(ty, REG_BINARY);
            assert_eq!(data, vec![1u8]);

            // Second RUNNING transition returns DISP_RUNNING (2).
            assert_eq!(
                istate_set_application_running_state(
                    sm.as_ptr(),
                    0,
                    ctx_v2.as_ptr(),
                    RUNNING_STATE_RUNNING,
                    &mut disp
                ),
                S_OK
            );
            assert_eq!(disp, DISP_RUNNING);

            // Older version STARTING skips migration -> DISP_STARTING.
            assert_eq!(
                istate_set_application_running_state(
                    sm.as_ptr(),
                    0,
                    ctx_v1.as_ptr(),
                    RUNNING_STATE_STARTING,
                    &mut disp
                ),
                S_OK
            );
            assert_eq!(disp, DISP_STARTING);

            // Newer version STARTING would require CDF PerformMigration -> honest E_NOTIMPL.
            assert_eq!(
                istate_set_application_running_state(
                    sm.as_ptr(),
                    0,
                    ctx_v3.as_ptr(),
                    RUNNING_STATE_STARTING,
                    &mut disp
                ),
                E_NOTIMPL
            );

            // GetApplicationStateFilesystemLocation resolves exact retail path layout.
            let mut path_w: LPWSTR = null_mut();
            assert_eq!(
                istate_get_application_state_filesystem_location(
                    sm.as_ptr(),
                    0,
                    app_v2.as_ptr(),
                    null_mut(),
                    null(),
                    &mut path_w
                ),
                S_OK
            );
            assert!(!path_w.is_null());
            let path = read_terminated_text(path_w as usize, true, MAX_STR_CHARS).unwrap();
            CoTaskMemFree(path_w.cast());

            let (ty, bytes) = reg_query_value(STATE_MANAGER_REG_ROOT, VALUE_STATE_STORE_RANDOM_STRING)
                .unwrap().expect("state location must persist its directory names");
            assert_eq!(ty, REG_SZ);
            let (r1, r2) = format_random_string_as_path_elements(&decode_reg_sz(&bytes).unwrap()).unwrap();
            let expected_suffix = format!(r"\Apps\2.0\Data\{r1}\{r2}\{key_v2}\Data");
            assert!(
                path.ends_with(&expected_suffix),
                "unexpected path: {path} (expected suffix {expected_suffix})"
            );
        }
    }
}
