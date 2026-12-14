//! Verified ordinal-only `windows.storage.dll` folder-type and top-view
//! description exports replacing the Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `#823` (`SHGetFolderTypeDescription`, Wine 12 `windows.storage.spec` line 45:
//!   `823 stub @`; retail Windows 11 24H2 x64 `windows.storage.dll` `10.0.26100.863`,
//!   SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, RVA `0x0f8400..0x0f841d`; matching public
//!   `Windows.Storage.pdb` SHA-256
//!   `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`).
//! - `#851` (`SHGetTopViewDescription`, Wine 12 `windows.storage.spec` line 55:
//!   `851 stub @`; retail Windows 11 24H2 x64 `windows.storage.dll` RVA
//!   `0x0f8350..0x0f83ef`).
//!
//! # Historical ordinal stability (verified offline against retail x64 DLL + PDB pairs)
//! - `10.0.10240.17976` (Win10 1507): `#823` = `SHGetFolderTypeDescription` (`0x1ed90`),
//!   `#851` = `SHGetTopViewDescription` (`0xe0cf0`).
//! - `10.0.14393.3085` (Win10 1607): `#823` = `SHGetFolderTypeDescription` (`0x15d4d0`),
//!   `#851` = `SHGetTopViewDescription` (`0x15d500`).
//! - `10.0.19041.329` (Win10 2004/22H2): `#823` = `SHGetFolderTypeDescription` (`0x1b1470`),
//!   `#851` = `SHGetTopViewDescription` (`0xed390`).
//! - `10.0.22621.317` (Win11 22H2): `#823` = `SHGetFolderTypeDescription` (`0x79bf0`),
//!   `#851` = `SHGetTopViewDescription` (`0x7b000`).
//! - `10.0.26100.863` (Win11 24H2): `#823` = `SHGetFolderTypeDescription` (`0xf8400`),
//!   `#851` = `SHGetTopViewDescription` (`0xf8350`).
//! - `shell32.dll` `#823` and `#851` are the same two APIs (zero conflict).
//! - Both exports are ordinal-only in retail `windows.storage.dll`.
//!
//! # Verified retail Win64 ABI and COM layouts
//! - `#823`: `HRESULT WINAPI SHGetFolderTypeDescription(const FOLDERTYPEID *pftid, REFIID riid, void **ppv)`
//!   - Returns a process-cached `CFolderTypeDescription` (`QITAB` at `0x64ffa8`):
//!     - `+0x00`: `IFolderTypeDescription` (`e2ba9629-b18f-4e3a-aba5-42d879e79c80`, 22 slots)
//!       and `IUnknown`
//!     - `+0x08`: `IObjectWithCachedState` (`cd17328b-e4ef-4215-a92d-62a914658f82`, 4 slots)
//!   - Lazily loads `HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes\{GUID}`
//!     (and `Parent` chain, `Modifiers`, `TopViews`, `OverrideParentTopViews`, and
//!     `HKCU\...\FolderTypes\{GUID}\DefaultView`).
//! - `#851`: `HRESULT WINAPI SHGetTopViewDescription(const TOPVIEWKEY *ptvk, REFIID riid, void **ppv)`
//!   - `TOPVIEWKEY` is 32 bytes: `FOLDERTYPEID ftid` at `+0x00`, `GUID tvid` at `+0x10`.
//!   - Resolves `CFolderTypeDescription(ptvk->ftid)` and delegates to
//!     `IFolderTypeDescription::GetTopViewByID(&ptvk->tvid, riid, ppv)`.
//! - `CTopViewDescription` (`QITAB` at `0x6506c0`):
//!   - `+0x00`: `ITopViewDescription` (`fe812157-522c-46cb-8d53-6efe3dce2c46`),
//!     `IViewDescription` (`ae8c987d-8797-4ed3-be72-2a47dd938db0`), and `IUnknown` (33 slots)
//!   - `+0x08`: `ITopViewDescriptionPriv` (`f0dc6529-f1a4-4d8c-b199-5cabbc70ad64`, 4 slots)
//!   - `+0x10`: `IObjectWithUserSettings` (`0facb8d2-6ba0-487d-97b1-4d750d5cf395`, 4 slots)
//!   - Reads `HKCU` user overrides before `HKLM` defaults under
//!     `Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes\{FTID}\TopViews\{TVID}`,
//!     persists mutations to `HKCU` via `_WriteBack`, and invalidates related cached
//!     `CFolderTypeDescription` instances.
//! - `GetCategorizerData` delegates `CDateGroupingDescription` creation to
//!   `super::date226::create_date_group_description` (`#910`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32 as reg;
use crate::com::private::PrivateComTable;
use crate::com::{
    guid, register_host_vtable, register_vtable_once, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::propsys::{
    PSGetNameFromPropertyKey, PSGetPropertyDescriptionListFromString, PSGetPropertyKeyFromName,
};
use crate::misc::shcore::SHStrDupW;
use crate::misc::shell32::{accessible, checked_units};
use crate::misc::shlwapi::SHLoadIndirectString;
use crate::strings::to_wide_z;
use crate::types::{
    err, BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER,
    FILETIME, HANDLE, HRESULT, LPCWSTR, LPVOID, LPWSTR, S_OK, UINT,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

// Verified COM IIDs from windows.storage.dll QITABs (0x64ffa8, 0x6506c0).
const IID_IFOLDER_TYPE_DESCRIPTION: Guid = guid("e2ba9629-b18f-4e3a-aba5-42d879e79c80");
const IID_IOBJECT_WITH_CACHED_STATE: Guid = guid("cd17328b-e4ef-4215-a92d-62a914658f82");
const IID_IVIEW_DESCRIPTION: Guid = guid("ae8c987d-8797-4ed3-be72-2a47dd938db0");
const IID_ITOP_VIEW_DESCRIPTION: Guid = guid("fe812157-522c-46cb-8d53-6efe3dce2c46");
const IID_ITOP_VIEW_DESCRIPTION_PRIV: Guid = guid("f0dc6529-f1a4-4d8c-b199-5cabbc70ad64");
const IID_IOBJECT_WITH_USER_SETTINGS: Guid = guid("0facb8d2-6ba0-487d-97b1-4d750d5cf395");
const IID_IPROPERTY_DESCRIPTION: Guid = guid("6f79d558-3e96-4549-a1d1-7d75d2288814");
const IID_IPROPERTY_DESCRIPTION_LIST: Guid = guid("1f9fc1d0-c39b-4b26-817f-011967d3440e");
const IID_IPROPERTY_DESCRIPTION_LIST_INIT: Guid = guid("1c943eb9-337c-46de-a85a-77942b039099");

/// Retail `FOLDERTYPEID_Invalid` written on entry by `GetParentFolderType` (`0x2b00ae`)
/// and `GetModifiedFolderType` (`0x29095b`).
const FOLDERTYPEID_INVALID: Guid = guid("57807898-8c4f-4462-bb63-71042380b109");

const FOLDER_TYPES_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes";

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

/// `FWF_HIDEFILENAMES` / `FWF_NOFILENAMES` (`0x20000`), verified at `0x2aa65e` and `0x57ad2c`.
const FWF_HIDEFILENAMES: u32 = 0x0002_0000;
/// `PERCEIVED_TYPE_CUSTOM` (`-2`), written on entry by `GetPerceivedType` (`0x2e306e`).
const PERCEIVED_TYPE_CUSTOM: i32 = -2;
/// `LAYOUTTYPE_NORMAL` (`1`), written on entry by `GetLayout` (`0x57a29e`).
const LAYOUTTYPE_NORMAL: u32 = 1;
/// `FTVS_PERSIST_PERFOLDER` (`1`), written on entry by `GetViewSettingsPersistence` (`0x57a9be`).
const FTVS_DEFAULT_PERSIST: u32 = 1;

const MAX_LIVE_OBJECTS: usize = 4096;
const MAX_PARENT_HOPS: usize = 16;
const MAX_MODIFIERS: usize = 256;
const MAX_TOPVIEWS: usize = 256;
const MAX_RELATED_FTIDS: usize = 256;
const MAX_PROP_LIST_ITEMS: usize = 512;
const MAX_SORT_COLUMNS: usize = 64;
const MAX_WIDE_INPUT: usize = 32_768;
const MAX_REG_STR_BYTES: usize = 65_536;
const MAX_INDIRECT_CCH: usize = 260;
const MAX_CALLBACK_DEPTH: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct TopViewKey {
    pub(super) ftid: Guid,
    pub(super) tvid: Guid,
}

const _: () = assert!(size_of::<TopViewKey>() == 32);

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

const _: () = assert!(size_of::<PropertyKey>() == 20);

impl PropertyKey {
    const NULL: Self = Self {
        fmtid: Guid::ZERO,
        pid: 0,
    };

    #[inline]
    fn is_null(self) -> bool {
        self.fmtid == Guid::ZERO && self.pid == 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct SortColumn {
    propkey: PropertyKey,
    direction: i32,
}

const _: () = assert!(size_of::<SortColumn>() == 24);

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

const HRESULT_FILE_NOT_FOUND: HRESULT = hresult_from_win32(err::ERROR_FILE_NOT_FOUND);

// ---------------------------------------------------------------------------
// Callback depth guard & checked unaligned memory helpers
// ---------------------------------------------------------------------------

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
    static FTD_LOAD_DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter() -> Option<Self> {
        CALLBACK_DEPTH.with(|c| {
            let cur = c.get();
            if cur >= MAX_CALLBACK_DEPTH {
                return None;
            }
            c.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|c| {
            c.set(c.get().saturating_sub(1));
        });
    }
}

struct FtdLoadDepthGuard;

impl FtdLoadDepthGuard {
    fn enter() -> Option<Self> {
        FTD_LOAD_DEPTH.with(|c| {
            let cur = c.get();
            if cur >= MAX_PARENT_HOPS {
                return None;
            }
            c.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for FtdLoadDepthGuard {
    fn drop(&mut self) {
        FTD_LOAD_DEPTH.with(|c| {
            c.set(c.get().saturating_sub(1));
        });
    }
}

/// Validates that `[out, out + count * size_of::<T>())` is non-null, writable
/// in guest memory, and does not overlap any live private COM header owned by
/// this module.
pub(super) fn valid_out_slice<T>(out: *mut T, count: usize) -> bool {
    let Some(bytes) = count.checked_mul(size_of::<T>()) else {
        return false;
    };
    !out.is_null()
        && accessible(out, count, true)
        && !FTDS.overlaps_any(out as usize, bytes)
        && !TVDS.overlaps_any(out as usize, bytes)
}

#[inline]
fn valid_out<T>(out: *mut T) -> bool {
    valid_out_slice(out, 1)
}

unsafe fn prepare_out_ptr(out: *mut LPVOID) -> Result<(), HRESULT> {
    if !valid_out(out) {
        return Err(E_POINTER);
    }
    write_null_out(out);
    Ok(())
}

unsafe fn prepare_out_lpwstr(out: *mut LPWSTR) -> Result<(), HRESULT> {
    if !valid_out(out) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

unsafe fn read_guid_checked(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn read_tvk_checked(ptr: *const TopViewKey) -> Result<TopViewKey, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn read_pkey_checked(ptr: *const PropertyKey) -> Result<PropertyKey, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

unsafe fn read_wide_string_checked(ptr: LPCWSTR, max_units: usize) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let units = checked_units::<u16>(ptr, max_units).map_err(|code| match code {
        err::ERROR_NOACCESS => E_POINTER,
        err::ERROR_INVALID_PARAMETER => E_INVALIDARG,
        other => hresult_from_win32(other),
    })?;
    if units.len() == max_units {
        return Err(E_INVALIDARG);
    }
    String::from_utf16(&units).map_err(|_| E_INVALIDARG)
}

unsafe fn alloc_sh_str_dup(text: &str, out: *mut LPWSTR) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    let wide = to_wide_z(text);
    let mut mem: LPWSTR = null_mut();
    let hr = SHStrDupW(wide.as_ptr(), &mut mem);
    if hr < 0 {
        return hr;
    }
    if !valid_out(out) {
        if !mem.is_null() {
            CoTaskMemFree(mem.cast());
        }
        return E_POINTER;
    }
    out.write_unaligned(mem);
    S_OK
}

/// Re-validates `obj`'s vtable and `slot` entry once and dispatches the exact
/// validated target pointer without a TOCTOU re-read of the guest vtable.
unsafe fn invoke_checked_slot(
    obj: *mut c_void,
    slot: usize,
    args: &[u64],
) -> Result<HRESULT, HRESULT> {
    let target = checked_com_method(obj, slot)?;
    let mut a = [0u64; 7];
    if args.len() > a.len() {
        return Err(E_INVALIDARG);
    }
    a[..args.len()].copy_from_slice(args);
    Ok(crate::call_guest8(
        target,
        obj as u64,
        a[0],
        a[1],
        a[2],
        a[3],
        a[4],
        a[5],
        a[6],
    ) as u32 as HRESULT)
}

/// Owned COM interface pointer validated at adoption and again before drop.
struct CheckedComPtr(*mut c_void);

impl CheckedComPtr {
    unsafe fn adopt(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_NOINTERFACE);
        }
        checked_com_method(raw, 2)?;
        Ok(Self(raw))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = invoke_checked_slot(self.0, 2, &[]);
            }
            self.0 = null_mut();
        }
    }
}

// ---------------------------------------------------------------------------
// GUID formatting and parsing (SHStringFromGUIDW / GUIDFromStringW)
// ---------------------------------------------------------------------------

fn format_guid_braced(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1,
        g.d2,
        g.d3,
        g.d4[0],
        g.d4[1],
        g.d4[2],
        g.d4[3],
        g.d4[4],
        g.d4[5],
        g.d4[6],
        g.d4[7]
    )
}

fn parse_guid_braced(s: &str) -> Option<Guid> {
    let b = s.trim().as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return None;
    }
    if b[9] != b'-' || b[14] != b'-' || b[19] != b'-' || b[24] != b'-' {
        return None;
    }
    let hex_val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let parse_u32 = |slice: &[u8]| -> Option<u32> {
        let mut v = 0u32;
        for &c in slice {
            v = (v << 4) | u32::from(hex_val(c)?);
        }
        Some(v)
    };
    let parse_u8 = |hi: u8, lo: u8| -> Option<u8> { Some((hex_val(hi)? << 4) | hex_val(lo)?) };
    let d1 = parse_u32(&b[1..9])?;
    let d2 = parse_u32(&b[10..14])? as u16;
    let d3 = parse_u32(&b[15..19])? as u16;
    let mut d4 = [0u8; 8];
    d4[0] = parse_u8(b[20], b[21])?;
    d4[1] = parse_u8(b[22], b[23])?;
    for i in 0..6 {
        d4[2 + i] = parse_u8(b[25 + i * 2], b[26 + i * 2])?;
    }
    Some(Guid { d1, d2, d3, d4 })
}

// ---------------------------------------------------------------------------
// Guest registry helpers (bounded reads/writes, RAII HKEY close)
// ---------------------------------------------------------------------------

struct OwnedRegKey(HANDLE);

impl OwnedRegKey {
    unsafe fn open(root: HANDLE, subkey: &str, sam: u32) -> Result<Self, u32> {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        let rc = reg::RegOpenKeyExW(root, sub_w.as_ptr(), 0, sam, &mut h);
        if rc == err::ERROR_SUCCESS && !h.is_null() {
            Ok(Self(h))
        } else {
            Err(if rc == err::ERROR_SUCCESS {
                err::ERROR_FILE_NOT_FOUND
            } else {
                rc
            })
        }
    }

    unsafe fn create(root: HANDLE, subkey: &str, sam: u32) -> Result<Self, u32> {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        let rc = reg::RegCreateKeyExW(
            root,
            sub_w.as_ptr(),
            0,
            null_mut(),
            0,
            sam,
            null_mut(),
            &mut h,
            null_mut(),
        );
        if rc == err::ERROR_SUCCESS && !h.is_null() {
            Ok(Self(h))
        } else {
            Err(if rc == err::ERROR_SUCCESS {
                err::ERROR_INVALID_PARAMETER
            } else {
                rc
            })
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = reg::RegCloseKey(self.0);
            }
            self.0 = null_mut();
        }
    }
}

unsafe fn reg_query_string(hkey: HANDLE, name: &str) -> Option<String> {
    let name_w = to_wide_z(name);
    let mut ty = 0u32;
    let mut cb = 0u32;
    let rc = reg::RegQueryValueExW(hkey, name_w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut cb);
    if rc != err::ERROR_SUCCESS {
        return None;
    }
    if ty != REG_SZ && ty != REG_EXPAND_SZ {
        return None;
    }
    let len = cb as usize;
    if len > MAX_REG_STR_BYTES {
        return None;
    }
    if len == 0 {
        return Some(String::new());
    }
    let mut buf = vec![0u8; len];
    let mut cb2 = cb;
    let mut ty2 = 0u32;
    let rc2 = reg::RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty2,
        buf.as_mut_ptr(),
        &mut cb2,
    );
    if rc2 != err::ERROR_SUCCESS || (ty2 != REG_SZ && ty2 != REG_EXPAND_SZ) {
        return None;
    }
    let valid_bytes = (cb2 as usize).min(buf.len());
    let units_len = valid_bytes / 2;
    let mut units = Vec::with_capacity(units_len);
    for i in 0..units_len {
        let u = u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16(&units).ok()
}

unsafe fn reg_query_dword(hkey: HANDLE, name: &str) -> Option<u32> {
    let name_w = to_wide_z(name);
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut cb = 4u32;
    let rc = reg::RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        (&mut val as *mut u32).cast(),
        &mut cb,
    );
    if rc == err::ERROR_SUCCESS && ty == REG_DWORD && cb == 4 {
        Some(val)
    } else {
        None
    }
}

unsafe fn reg_set_string(hkey: HANDLE, name: &str, val: &str) -> Result<(), HRESULT> {
    let name_w = to_wide_z(name);
    let val_w = to_wide_z(val);
    let bytes = val_w.len().checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    if bytes > MAX_REG_STR_BYTES {
        return Err(E_INVALIDARG);
    }
    let rc = reg::RegSetValueExW(
        hkey,
        name_w.as_ptr(),
        0,
        REG_SZ,
        val_w.as_ptr().cast(),
        bytes as u32,
    );
    if rc == err::ERROR_SUCCESS {
        Ok(())
    } else {
        Err(hresult_from_win32(rc))
    }
}

unsafe fn reg_set_dword(hkey: HANDLE, name: &str, val: u32) -> Result<(), HRESULT> {
    let name_w = to_wide_z(name);
    let bytes = val.to_le_bytes();
    let rc = reg::RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4);
    if rc == err::ERROR_SUCCESS {
        Ok(())
    } else {
        Err(hresult_from_win32(rc))
    }
}

unsafe fn reg_enum_subkeys(hkey: HANDLE, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = [0u16; 260];
    for idx in 0..limit {
        let mut cch = buf.len() as u32;
        let rc = reg::RegEnumKeyExW(
            hkey,
            idx as u32,
            buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc == err::ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == err::ERROR_SUCCESS {
            let n = (cch as usize).min(buf.len());
            if let Ok(s) = String::from_utf16(&buf[..n]) {
                out.push(s);
            }
        }
    }
    out
}

unsafe fn reg_enum_string_values(hkey: HANDLE, limit: usize) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut name_buf = [0u16; 260];
    let mut data_buf = [0u8; 256];
    for idx in 0..limit {
        let mut cch = name_buf.len() as u32;
        let mut ty = 0u32;
        let mut cb = data_buf.len() as u32;
        let rc = reg::RegEnumValueW(
            hkey,
            idx as u32,
            name_buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            &mut ty,
            data_buf.as_mut_ptr(),
            &mut cb,
        );
        if rc == err::ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != err::ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
            continue;
        }
        let n_name = (cch as usize).min(name_buf.len());
        let Ok(name) = String::from_utf16(&name_buf[..n_name]) else {
            continue;
        };
        let valid_bytes = (cb as usize).min(data_buf.len());
        let mut units = Vec::with_capacity(valid_bytes / 2);
        for i in 0..(valid_bytes / 2) {
            let u = u16::from_le_bytes([data_buf[i * 2], data_buf[i * 2 + 1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        if let Ok(val) = String::from_utf16(&units) {
            out.push((name, val));
        }
    }
    out
}

unsafe fn load_indirect_display_name(raw_name: &str) -> String {
    if raw_name.is_empty() {
        return String::new();
    }
    let src_w = to_wide_z(raw_name);
    let mut dst = [0u16; MAX_INDIRECT_CCH];
    let hr = SHLoadIndirectString(src_w.as_ptr(), dst.as_mut_ptr(), dst.len() as u32, null_mut());
    if hr >= 0 {
        let end = dst.iter().position(|&c| c == 0).unwrap_or(dst.len());
        if let Ok(s) = String::from_utf16(&dst[..end]) {
            return s;
        }
    }
    // Retail calls SHLoadIndirectString and ignores failure, leaving the buffer empty
    // if resource resolution fails for an `@...` string; for non-indirect strings
    // SHLoadIndirectString always succeeds above.
    String::new()
}

// ---------------------------------------------------------------------------
// Property description list helpers (propsys.dll #416 & PSGetPropertyDescriptionListFromString)
// ---------------------------------------------------------------------------

/// Creates a fresh property description list from a `"prop:..."` string via
/// `propsys.dll` `#416` (`PSCreatePropertyDescriptionList` + `IPropertyDescriptionListInit`),
/// which handles all retail view directives (`+`, `-`, `(width)`, `0/1/2/3`, `*`, `!`, `~`, etc.),
/// falling back to `PSGetPropertyDescriptionListFromString` if `#416` is unavailable.
unsafe fn create_prop_desc_list_from_string(
    proplist: &str,
    riid: &Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let text_w = to_wide_z(proplist);
    let mut out_raw: *mut c_void = null_mut();
    if let Some(create_ptr) = crate::lookup_ordinal("propsys.dll", 416) {
        if !crate::is_wine_stub(create_ptr) {
            let create_fn: unsafe extern "win64" fn(*const u8, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(create_ptr);
            let init_iid = IID_IPROPERTY_DESCRIPTION_LIST_INIT.to_bytes();
            let mut init_raw: *mut c_void = null_mut();
            let hr = create_fn(init_iid.as_ptr(), &mut init_raw);
            if hr < 0 {
                return hr;
            }
            let Ok(init_obj) = CheckedComPtr::adopt(init_raw) else {
                return E_FAIL;
            };
            // IPropertyDescriptionListInit::InitializeFromString is slot 4.
            let hr_init = match invoke_checked_slot(
                init_obj.as_ptr(),
                4,
                &[text_w.as_ptr() as u64],
            ) {
                Ok(hr) => hr,
                Err(hr) => return hr,
            };
            if hr_init < 0 {
                return hr_init;
            }
            // QueryInterface for caller's requested riid (slot 0).
            let hr_qi = match invoke_checked_slot(
                init_obj.as_ptr(),
                0,
                &[riid as *const Guid as u64, &mut out_raw as *mut *mut c_void as u64],
            ) {
                Ok(hr) => hr,
                Err(hr) => return hr,
            };
            if hr_qi < 0 {
                return hr_qi;
            }
            if out_raw.is_null() {
                return E_NOINTERFACE;
            }
            if !valid_out(ppv) {
                let _ = invoke_checked_slot(out_raw, 2, &[]);
                return E_POINTER;
            }
            ppv.write_unaligned(out_raw);
            return S_OK;
        }
    }
    let riid_bytes = riid.to_bytes();
    let hr = PSGetPropertyDescriptionListFromString(text_w.as_ptr(), riid_bytes.as_ptr(), &mut out_raw);
    if hr < 0 {
        return hr;
    }
    if out_raw.is_null() {
        return E_NOINTERFACE;
    }
    if !valid_out(ppv) {
        let _ = invoke_checked_slot(out_raw, 2, &[]);
        return E_POINTER;
    }
    ppv.write_unaligned(out_raw);
    S_OK
}

unsafe fn pkey_from_name(name: &str) -> Option<PropertyKey> {
    if name.is_empty() {
        return None;
    }
    let name_w = to_wide_z(name);
    let mut pk = PropertyKey::NULL;
    let hr = PSGetPropertyKeyFromName(name_w.as_ptr(), (&mut pk as *mut PropertyKey).cast());
    if hr >= 0 {
        Some(pk)
    } else {
        None
    }
}

unsafe fn name_from_pkey(pk: &PropertyKey) -> Option<String> {
    if pk.is_null() {
        return None;
    }
    let mut raw: *mut u16 = null_mut();
    let hr = PSGetNameFromPropertyKey((pk as *const PropertyKey).cast(), &mut raw);
    if hr < 0 || raw.is_null() {
        return None;
    }
    let parsed = read_wide_string_checked(raw, MAX_WIDE_INPUT).ok();
    CoTaskMemFree(raw.cast());
    parsed
}

/// Retail `_StringFromPropertyDescriptionList` (`0x57b2b4`): queries a caller-provided
/// `IPropertyDescriptionList` (with full callback revalidation before every slot call)
/// and serializes it into `"prop:..."`.
unsafe fn string_from_property_description_list(pdl: *mut c_void) -> Result<String, HRESULT> {
    if pdl.is_null() {
        return Err(E_POINTER);
    }
    let _depth = CallbackDepthGuard::enter().ok_or(E_FAIL)?;
    // Revalidate slot 3 (GetCount).
    let mut count = 0u32;
    let hr_cnt = invoke_checked_slot(pdl, 3, &[&mut count as *mut u32 as u64])?;
    if hr_cnt < 0 {
        return Err(hr_cnt);
    }
    if count as usize > MAX_PROP_LIST_ITEMS {
        return Err(E_OUTOFMEMORY);
    }
    let mut out = String::from("prop:");
    let desc_iid = IID_IPROPERTY_DESCRIPTION;
    for i in 0..count {
        // Revalidate slot 4 (GetAt) on every iteration against mid-loop tampering.
        let mut desc_raw: *mut c_void = null_mut();
        let hr_at = invoke_checked_slot(
            pdl,
            4,
            &[
                u64::from(i),
                &desc_iid as *const Guid as u64,
                &mut desc_raw as *mut *mut c_void as u64,
            ],
        )?;
        if hr_at < 0 {
            return Err(hr_at);
        }
        let desc = CheckedComPtr::adopt(desc_raw)?;
        if i > 0 {
            out.push(';');
        }
        // Slot 9: IPropertyDescription::GetViewFlags
        let mut vflags = 0u32;
        let hr_vf = invoke_checked_slot(desc.as_ptr(), 9, &[&mut vflags as *mut u32 as u64])?;
        if hr_vf < 0 {
            return Err(hr_vf);
        }
        if (vflags & 0x0040) != 0 {
            out.push('0');
        } else if (vflags & 0x0080) != 0 {
            out.push('1');
        } else if (vflags & 0x0100) != 0 {
            out.push('2');
        }
        if (vflags & 0x0020) != 0 {
            out.push('*');
        }
        if (vflags & 0x0010) != 0 {
            out.push('-');
        } else {
            out.push('+');
        }
        if (vflags & 0x0004) != 0 {
            out.push('^');
        }
        if (vflags & 0x0002) != 0 {
            out.push('/');
        }
        if (vflags & 0x0001) != 0 {
            out.push('|');
        }
        if (vflags & 0x0200) != 0 {
            out.push('~');
        }
        if (vflags & 0x0008) != 0 {
            out.push('#');
        }
        if (vflags & 0x0800) != 0 {
            out.push('3');
        }
        if (vflags & 0x1000) != 0 {
            out.push('!');
        }
        // Slot 10: IPropertyDescription::GetDefaultColumnWidth
        let mut width = 0u32;
        let hr_w = invoke_checked_slot(desc.as_ptr(), 10, &[&mut width as *mut u32 as u64])?;
        if hr_w < 0 {
            return Err(hr_w);
        }
        out.push_str(&format!("({})", width as i32));
        // Slot 4: IPropertyDescription::GetCanonicalName
        let mut name_raw: *mut u16 = null_mut();
        let hr_n = invoke_checked_slot(desc.as_ptr(), 4, &[&mut name_raw as *mut *mut u16 as u64])?;
        if hr_n < 0 {
            return Err(hr_n);
        }
        if name_raw.is_null() {
            return Err(E_FAIL);
        }
        let name_res = read_wide_string_checked(name_raw, MAX_WIDE_INPUT);
        CoTaskMemFree(name_raw.cast());
        let canonical = name_res?;
        out.push_str(&canonical);
        if out.len() > MAX_REG_STR_BYTES {
            return Err(E_OUTOFMEMORY);
        }
    }
    Ok(out)
}

// ===========================================================================
// 1. CTopViewDescription
//    (ITopViewDescription/IViewDescription + ITopViewDescriptionPriv + IObjectWithUserSettings)
// ===========================================================================

struct TopViewInner {
    /// Raw registry `"Name"` (possibly indirect `@...`), written back by `_WriteBack`.
    raw_name: String,
    /// Display name produced by `SHLoadIndirectString(raw_name)` and returned by `GetTopViewName`.
    display_name: String,
    version: u32,
    view_mode: u32,
    icon_size: u32,
    query_type: u32,
    top_view_state: u32,
    hide_file_names: u32,
    date_categorizer_info: u32,
    child_view_id: Guid,
    group_by: PropertyKey,
    group_ascending: BOOL,
    stack_by: PropertyKey,
    primary_property: PropertyKey,
    primary_settings: u32,
    column_list: Option<String>,
    sort_by_list: Option<String>,
    related_folder_types: Vec<Guid>,
}

struct TopViewState {
    ftid: Guid,
    persisted_ftid: Guid,
    tvid: Guid,
    inner: Mutex<TopViewInner>,
}

impl TopViewState {
    fn persistence_ftid(&self) -> Guid {
        if self.persisted_ftid != Guid::ZERO {
            self.persisted_ftid
        } else {
            self.ftid
        }
    }

    fn persistence_key(&self) -> String {
        format!(
            r"{}\{}\TopViews\{}",
            FOLDER_TYPES_SUBKEY,
            format_guid_braced(&self.persistence_ftid()),
            format_guid_braced(&self.tvid)
        )
    }

    fn persistence_bag_name(&self) -> String {
        format!(
            r"{}\{}",
            format_guid_braced(&self.persistence_ftid()),
            format_guid_braced(&self.tvid)
        )
    }
}

/// Bounded private COM table for `CTopViewDescription` (`[main, priv, user]`).
/// Leaf lock: never held across state locks, registry I/O, callbacks, or drops.
static TVDS: LazyLock<PrivateComTable<TopViewState, 3>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_OBJECTS));

#[inline]
fn obj_from_tvd_priv(this: LPVOID) -> Option<LPVOID> {
    (this as usize)
        .checked_sub(size_of::<usize>())
        .map(|a| a as LPVOID)
}

#[inline]
fn obj_from_tvd_user(this: LPVOID) -> Option<LPVOID> {
    (this as usize)
        .checked_sub(2 * size_of::<usize>())
        .map(|a| a as LPVOID)
}

unsafe fn tvd_release_base(base: LPVOID) -> u32 {
    let (refs, dropped) = TVDS.release(base);
    drop(dropped);
    refs
}

unsafe fn tvd_vtable_main() -> *const usize {
    static VT: OnceLock<[usize; 33]> = OnceLock::new();
    let ptr = register_vtable_once(&VT, || {
        [
            tvd_main_qi as *const () as usize,             // 0
            tvd_main_add_ref as *const () as usize,        // 1
            tvd_main_release as *const () as usize,        // 2
            tvd_get_column_property_list as *const () as usize, // 3
            tvd_get_group_by_property as *const () as usize,    // 4
            tvd_get_view_mode as *const () as usize,       // 5
            tvd_get_icon_size as *const () as usize,       // 6
            tvd_get_folder_flags as *const () as usize,    // 7
            tvd_get_sort_columns as *const () as usize,    // 8
            tvd_not_impl_1 as *const () as usize,          // 9: GetGroupSubsetCount
            tvd_get_top_view_name as *const () as usize,   // 10
            tvd_get_top_view_id as *const () as usize,     // 11
            tvd_get_folder_type as *const () as usize,     // 12
            tvd_get_persistence_bag_name as *const () as usize, // 13
            tvd_get_top_view_state as *const () as usize,  // 14
            tvd_get_query_type as *const () as usize,      // 15
            tvd_not_impl_2 as *const () as usize,          // 16: GetFilterConditions
            tvd_not_impl_2 as *const () as usize,          // 17: GetScope
            tvd_get_child_top_view_id as *const () as usize, // 18
            tvd_get_stack_by_property as *const () as usize, // 19
            tvd_set_stack_by_property as *const () as usize, // 20
            tvd_get_categorizer_data as *const () as usize,  // 21
            tvd_get_top_view_version as *const () as usize,  // 22
            tvd_set_top_view_version as *const () as usize,  // 23
            tvd_get_primary_property as *const () as usize,  // 24
            tvd_get_primary_settings as *const () as usize,  // 25
            tvd_set_column_property_list as *const () as usize, // 26
            tvd_set_group_by_property as *const () as usize, // 27
            tvd_set_view_mode as *const () as usize,       // 28
            tvd_set_icon_size as *const () as usize,       // 29
            tvd_set_folder_flags as *const () as usize,    // 30
            tvd_set_sort_columns as *const () as usize,    // 31
            tvd_not_impl_1 as *const () as usize,          // 32: SetGroupSubsetCount
        ]
    });
    register_host_vtable(IID_ITOP_VIEW_DESCRIPTION, ptr, 33);
    register_host_vtable(IID_IVIEW_DESCRIPTION, ptr, 33);
    ptr
}

unsafe fn tvd_vtable_priv() -> *const usize {
    static VT: OnceLock<[usize; 4]> = OnceLock::new();
    let ptr = register_vtable_once(&VT, || {
        [
            tvd_priv_qi as *const () as usize,
            tvd_priv_add_ref as *const () as usize,
            tvd_priv_release as *const () as usize,
            tvd_add_related_folder_type as *const () as usize,
        ]
    });
    register_host_vtable(IID_ITOP_VIEW_DESCRIPTION_PRIV, ptr, 4);
    ptr
}

unsafe fn tvd_vtable_user() -> *const usize {
    static VT: OnceLock<[usize; 4]> = OnceLock::new();
    let ptr = register_vtable_once(&VT, || {
        [
            tvd_user_qi as *const () as usize,
            tvd_user_add_ref as *const () as usize,
            tvd_user_release as *const () as usize,
            tvd_clear_user_settings as *const () as usize,
        ]
    });
    register_host_vtable(IID_IOBJECT_WITH_USER_SETTINGS, ptr, 4);
    ptr
}

unsafe fn tvd_qi_common(
    base: Option<LPVOID>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let Some(base) = base else {
        return E_INVALIDARG;
    };
    let Some(_pinned) = TVDS.pin(base) else {
        return E_INVALIDARG;
    };
    let offset = if iid == IID_IUnknown
        || iid == IID_ITOP_VIEW_DESCRIPTION
        || iid == IID_IVIEW_DESCRIPTION
    {
        0usize
    } else if iid == IID_ITOP_VIEW_DESCRIPTION_PRIV {
        size_of::<usize>()
    } else if iid == IID_IOBJECT_WITH_USER_SETTINGS {
        2 * size_of::<usize>()
    } else {
        return E_NOINTERFACE;
    };
    if TVDS.add_ref(base) == 0 {
        return if TVDS.pin(base).is_some() {
            E_OUTOFMEMORY
        } else {
            E_INVALIDARG
        };
    }
    if !valid_out(ppv) {
        let _ = tvd_release_base(base);
        return E_POINTER;
    }
    ppv.write_unaligned(base.byte_add(offset));
    S_OK
}

unsafe extern "win64" fn tvd_main_qi(this: *mut c_void, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    tvd_qi_common(Some(this), riid, ppv)
}
unsafe extern "win64" fn tvd_main_add_ref(this: *mut c_void) -> u32 {
    TVDS.add_ref(this)
}
unsafe extern "win64" fn tvd_main_release(this: *mut c_void) -> u32 {
    tvd_release_base(this)
}

unsafe extern "win64" fn tvd_priv_qi(this: *mut c_void, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    tvd_qi_common(obj_from_tvd_priv(this), riid, ppv)
}
unsafe extern "win64" fn tvd_priv_add_ref(this: *mut c_void) -> u32 {
    obj_from_tvd_priv(this).map_or(0, |base| TVDS.add_ref(base))
}
unsafe extern "win64" fn tvd_priv_release(this: *mut c_void) -> u32 {
    obj_from_tvd_priv(this).map_or(0, |base| tvd_release_base(base))
}

unsafe extern "win64" fn tvd_user_qi(this: *mut c_void, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    tvd_qi_common(obj_from_tvd_user(this), riid, ppv)
}
unsafe extern "win64" fn tvd_user_add_ref(this: *mut c_void) -> u32 {
    obj_from_tvd_user(this).map_or(0, |base| TVDS.add_ref(base))
}
unsafe extern "win64" fn tvd_user_release(this: *mut c_void) -> u32 {
    obj_from_tvd_user(this).map_or(0, |base| tvd_release_base(base))
}

unsafe extern "win64" fn tvd_not_impl_1(this: *mut c_void, _a: usize) -> HRESULT {
    if TVDS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn tvd_not_impl_2(this: *mut c_void, _a: usize, _b: usize) -> HRESULT {
    if TVDS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe fn tvd_initialize_from_reg(
    ftid: Guid,
    persisted_ftid: Guid,
    tvid: Guid,
    registered_ftid: &str,
) -> Result<TopViewInner, HRESULT> {
    let p_ftid = if persisted_ftid != Guid::ZERO {
        persisted_ftid
    } else {
        ftid
    };
    let persist_key = format!(
        r"{}\{}\TopViews\{}",
        FOLDER_TYPES_SUBKEY,
        format_guid_braced(&p_ftid),
        format_guid_braced(&tvid)
    );
    // An override shares its parent's persistence bag, but its definition
    // comes from the subkey being enumerated. An empty override deletes it.
    let definition = format!(r"{}\{}\TopViews\{}", FOLDER_TYPES_SUBKEY,
        registered_ftid, format_guid_braced(&tvid));
    let machine = OwnedRegKey::open(HKLM, &definition, KEY_READ).map_err(hresult_from_win32)?;
    let machine_name = reg_query_string(machine.raw(), "Name").ok_or(E_FAIL)?;
    let (hkey, top_view_state) = if let Ok(k) = OwnedRegKey::open(HKCU, &persist_key, KEY_READ) {
        (k, 1u32)
    } else {
        (machine, 0u32)
    };

    // Retail requires "Name" value to exist (`0x107838..0x107848`).
    let raw_name = if top_view_state == 0 {
        machine_name
    } else {
        reg_query_string(hkey.raw(), "Name").ok_or(E_FAIL)?
    };
    let display_name = load_indirect_display_name(&raw_name);
    let version = reg_query_dword(hkey.raw(), "Version").unwrap_or(0);
    let view_mode = reg_query_dword(hkey.raw(), "LogicalViewMode").unwrap_or(u32::MAX);
    let icon_size = reg_query_dword(hkey.raw(), "IconSize").unwrap_or(u32::MAX);
    let query_type = reg_query_dword(hkey.raw(), "QueryType").unwrap_or(0);
    let hide_file_names = reg_query_dword(hkey.raw(), "HideFileNames").unwrap_or(0);
    let date_categorizer_info = reg_query_dword(hkey.raw(), "DateCategorizerInfo").unwrap_or(u32::MAX);
    let child_view_id = reg_query_string(hkey.raw(), "ChildViewID")
        .and_then(|s| parse_guid_braced(&s))
        .unwrap_or(Guid::ZERO);
    let group_by = reg_query_string(hkey.raw(), "GroupBy")
        .and_then(|s| pkey_from_name(&s))
        .unwrap_or(PropertyKey::NULL);
    // Retail initializes GroupAscending to TRUE (1) before reading (`0x107978`).
    let group_ascending = match reg_query_dword(hkey.raw(), "GroupAscending") {
        Some(v) => i32::from(v != 0),
        None => 1,
    };
    let stack_by = reg_query_string(hkey.raw(), "StackBy")
        .and_then(|s| pkey_from_name(&s))
        .unwrap_or(PropertyKey::NULL);
    let primary_property = reg_query_string(hkey.raw(), "PrimaryProperty")
        .and_then(|s| pkey_from_name(&s))
        .unwrap_or(PropertyKey::NULL);
    let primary_settings = reg_query_dword(hkey.raw(), "PrimarySettings").unwrap_or(0);
    let column_list = reg_query_string(hkey.raw(), "ColumnList");
    let sort_by_list = reg_query_string(hkey.raw(), "SortByList");

    Ok(TopViewInner {
        raw_name,
        display_name,
        version,
        view_mode,
        icon_size,
        query_type,
        top_view_state,
        hide_file_names,
        date_categorizer_info,
        child_view_id,
        group_by,
        group_ascending,
        stack_by,
        primary_property,
        primary_settings,
        column_list,
        sort_by_list,
        related_folder_types: Vec::new(),
    })
}

unsafe fn tvd_create(
    ftid: Guid,
    persisted_ftid: Guid,
    tvid: Guid,
    registered_ftid: &str,
) -> Result<LPVOID, HRESULT> {
    let inner = tvd_initialize_from_reg(ftid, persisted_ftid, tvid, registered_ftid)?;
    let state = Arc::new(TopViewState {
        ftid,
        persisted_ftid,
        tvid,
        inner: Mutex::new(inner),
    });
    TVDS.alloc_interfaces(
        [tvd_vtable_main(), tvd_vtable_priv(), tvd_vtable_user()],
        state,
    )
}

unsafe fn tvd_update_related_folder_types(state: &TopViewState) {
    let mut targets = Vec::new();
    targets.push(state.ftid);
    {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        targets.extend_from_slice(&g.related_folder_types);
    }
    let mut visited = HashSet::new();
    for ftid in targets {
        invalidate_cached_ftd_by_guid(ftid, &mut visited);
    }
}

unsafe fn tvd_write_back(state: &TopViewState, mark_customized: bool) -> HRESULT {
    // Snapshot fields under inner lock, then release before registry I/O & cache invalidation.
    let (
        raw_name,
        version,
        view_mode,
        icon_size,
        query_type,
        hide_file_names,
        date_categorizer_info,
        child_view_id,
        group_by,
        group_ascending,
        stack_by,
        primary_property,
        primary_settings,
        column_list,
        sort_by_list,
    ) = {
        let mut g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if mark_customized {
            g.top_view_state = 1;
        }
        (
            g.raw_name.clone(),
            g.version,
            g.view_mode,
            g.icon_size,
            g.query_type,
            g.hide_file_names,
            g.date_categorizer_info,
            g.child_view_id,
            g.group_by,
            g.group_ascending,
            g.stack_by,
            g.primary_property,
            g.primary_settings,
            g.column_list.clone(),
            g.sort_by_list.clone(),
        )
    };

    let key_path = state.persistence_key();
    let hr = match OwnedRegKey::create(HKCU, &key_path, KEY_WRITE) {
        Ok(hkey) => {
            let _ = reg_set_string(hkey.raw(), "Name", &raw_name);
            let _ = reg_set_dword(hkey.raw(), "Version", version);
            let _ = reg_set_dword(hkey.raw(), "LogicalViewMode", view_mode);
            let _ = reg_set_dword(hkey.raw(), "IconSize", icon_size);
            let _ = reg_set_dword(hkey.raw(), "QueryType", query_type);
            let _ = reg_set_dword(hkey.raw(), "HideFileNames", hide_file_names);
            let _ = reg_set_dword(hkey.raw(), "DateCategorizerInfo", date_categorizer_info);
            let _ = reg_set_string(hkey.raw(), "ChildViewID", &format_guid_braced(&child_view_id));
            match name_from_pkey(&group_by) {
                Some(name) => {
                    let _ = reg_set_string(hkey.raw(), "GroupBy", &name);
                }
                None => {
                    let _ = reg_set_string(hkey.raw(), "GroupBy", "");
                }
            }
            let _ = reg_set_dword(hkey.raw(), "GroupAscending", u32::from(group_ascending != 0));
            match name_from_pkey(&stack_by) {
                Some(name) => {
                    let _ = reg_set_string(hkey.raw(), "StackBy", &name);
                }
                None => {
                    let _ = reg_set_string(hkey.raw(), "StackBy", "");
                }
            }
            match name_from_pkey(&primary_property) {
                Some(name) => {
                    let _ = reg_set_string(hkey.raw(), "PrimaryProperty", &name);
                }
                None => {
                    let _ = reg_set_string(hkey.raw(), "PrimaryProperty", "");
                }
            }
            let _ = reg_set_dword(hkey.raw(), "PrimarySettings", primary_settings);
            if let Some(cols) = column_list.as_deref() {
                let _ = reg_set_string(hkey.raw(), "ColumnList", cols);
            }
            if let Some(sort) = sort_by_list.as_deref() {
                let _ = reg_set_string(hkey.raw(), "SortByList", sort);
            }
            S_OK
        }
        Err(rc) => hresult_from_win32(rc),
    };
    tvd_update_related_folder_types(state);
    hr
}

unsafe extern "win64" fn tvd_get_column_property_list(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let col_list = state.inner.lock().unwrap_or_else(|e| e.into_inner()).column_list.clone();
    let Some(text) = col_list else {
        return E_INVALIDARG;
    };
    create_prop_desc_list_from_string(&text, &iid, ppv)
}

unsafe extern "win64" fn tvd_get_group_by_property(
    this: *mut c_void,
    pkey: *mut PropertyKey,
    pf_ascending: *mut BOOL,
) -> HRESULT {
    if !valid_out(pkey) || !valid_out(pf_ascending) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let (pk, asc) = {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.group_by, g.group_ascending)
    };
    pkey.write_unaligned(pk);
    pf_ascending.write_unaligned(asc);
    if pk.is_null() {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn tvd_get_view_mode(this: *mut c_void, pvm: *mut u32) -> HRESULT {
    if !valid_out(pvm) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let vm = state.inner.lock().unwrap_or_else(|e| e.into_inner()).view_mode;
    pvm.write_unaligned(vm);
    if vm == u32::MAX {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn tvd_get_icon_size(this: *mut c_void, p_size: *mut UINT) -> HRESULT {
    if !valid_out(p_size) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let sz = state.inner.lock().unwrap_or_else(|e| e.into_inner()).icon_size;
    p_size.write_unaligned(sz);
    if sz == u32::MAX {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn tvd_get_folder_flags(
    this: *mut c_void,
    p_mask: *mut DWORD,
    p_flags: *mut DWORD,
) -> HRESULT {
    if !valid_out(p_mask) || !valid_out(p_flags) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let hide = state.inner.lock().unwrap_or_else(|e| e.into_inner()).hide_file_names;
    p_mask.write_unaligned(FWF_HIDEFILENAMES);
    p_flags.write_unaligned(if hide != 0 { FWF_HIDEFILENAMES } else { 0 });
    S_OK
}

unsafe extern "win64" fn tvd_get_sort_columns(
    this: *mut c_void,
    rg_cols: *mut SortColumn,
    c_cols_in: UINT,
    pc_cols_out: *mut UINT,
) -> HRESULT {
    if !valid_out(pc_cols_out) {
        return E_POINTER;
    }
    pc_cols_out.write_unaligned(0);
    let cap = c_cols_in as usize;
    if cap > MAX_SORT_COLUMNS {
        return E_INVALIDARG;
    }
    if cap > 0 {
        if !valid_out_slice(rg_cols, cap) {
            return E_POINTER;
        }
        for i in 0..cap {
            rg_cols.add(i).write_unaligned(SortColumn::default());
        }
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let sort_str = state.inner.lock().unwrap_or_else(|e| e.into_inner()).sort_by_list.clone();
    let Some(text) = sort_str else {
        return E_INVALIDARG;
    };
    let mut pdl_raw: *mut c_void = null_mut();
    let hr = create_prop_desc_list_from_string(&text, &IID_IPROPERTY_DESCRIPTION_LIST, &mut pdl_raw);
    if hr < 0 {
        return hr;
    }
    let Ok(pdl) = CheckedComPtr::adopt(pdl_raw) else {
        return E_FAIL;
    };
    let mut total = 0u32;
    let hr_cnt = match invoke_checked_slot(pdl.as_ptr(), 3, &[&mut total as *mut u32 as u64]) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr_cnt < 0 {
        return hr_cnt;
    }
    if total == 0 {
        return E_FAIL;
    }
    if total as usize > MAX_PROP_LIST_ITEMS {
        return E_OUTOFMEMORY;
    }
    let to_copy = (total as usize).min(cap);
    let mut cols = Vec::with_capacity(to_copy);
    let desc_iid = IID_IPROPERTY_DESCRIPTION;
    for i in 0..to_copy {
        let mut desc_raw: *mut c_void = null_mut();
        let hr_at = match invoke_checked_slot(
            pdl.as_ptr(),
            4,
            &[
                i as u64,
                &desc_iid as *const Guid as u64,
                &mut desc_raw as *mut *mut c_void as u64,
            ],
        ) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr_at < 0 {
            return hr_at;
        }
        let Ok(desc) = CheckedComPtr::adopt(desc_raw) else {
            return E_FAIL;
        };
        let mut pk = PropertyKey::NULL;
        let hr_pk = match invoke_checked_slot(desc.as_ptr(), 3, &[&mut pk as *mut PropertyKey as u64]) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr_pk < 0 {
            return hr_pk;
        }
        let mut vflags = 0u32;
        let hr_vf = match invoke_checked_slot(desc.as_ptr(), 9, &[&mut vflags as *mut u32 as u64]) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr_vf < 0 {
            return hr_vf;
        }
        let direction = if (vflags & 0x0010) != 0 { -1 } else { 1 };
        cols.push(SortColumn {
            propkey: pk,
            direction,
        });
    }
    if !valid_out(pc_cols_out) || (!cols.is_empty() && !valid_out_slice(rg_cols, cols.len())) {
        return E_POINTER;
    }
    for (i, col) in cols.iter().enumerate() {
        rg_cols.add(i).write_unaligned(*col);
    }
    pc_cols_out.write_unaligned(cols.len() as u32);
    S_OK
}

unsafe extern "win64" fn tvd_get_top_view_name(this: *mut c_void, ppsz_name: *mut LPWSTR) -> HRESULT {
    if let Err(hr) = prepare_out_lpwstr(ppsz_name) {
        return hr;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let name = state.inner.lock().unwrap_or_else(|e| e.into_inner()).display_name.clone();
    alloc_sh_str_dup(&name, ppsz_name)
}

unsafe extern "win64" fn tvd_get_top_view_id(this: *mut c_void, ptvid: *mut Guid) -> HRESULT {
    if !valid_out(ptvid) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    ptvid.write_unaligned(state.tvid);
    S_OK
}

unsafe extern "win64" fn tvd_get_folder_type(this: *mut c_void, pftid: *mut Guid) -> HRESULT {
    if !valid_out(pftid) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    pftid.write_unaligned(state.ftid);
    S_OK
}

unsafe extern "win64" fn tvd_get_persistence_bag_name(
    this: *mut c_void,
    ppsz_name: *mut LPWSTR,
) -> HRESULT {
    if let Err(hr) = prepare_out_lpwstr(ppsz_name) {
        return hr;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let bag = state.persistence_bag_name();
    alloc_sh_str_dup(&bag, ppsz_name)
}

unsafe extern "win64" fn tvd_get_top_view_state(this: *mut c_void, p_state: *mut u32) -> HRESULT {
    if !valid_out(p_state) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let st = state.inner.lock().unwrap_or_else(|e| e.into_inner()).top_view_state;
    p_state.write_unaligned(st);
    S_OK
}

unsafe extern "win64" fn tvd_get_query_type(this: *mut c_void, p_type: *mut u32) -> HRESULT {
    if !valid_out(p_type) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let qt = state.inner.lock().unwrap_or_else(|e| e.into_inner()).query_type;
    p_type.write_unaligned(qt);
    S_OK
}

/// Retail `_IsOtherTopViewStackedDifferently` (`0x57b10c`): returns `true` when the other
/// top view fails to resolve, has no `StackBy`, or has a different `StackBy` property key.
unsafe fn is_other_top_view_stacked_differently(
    ftid: Guid,
    my_stack_by: PropertyKey,
    other_tvid: Guid,
) -> bool {
    let tvk = TopViewKey {
        ftid,
        tvid: other_tvid,
    };
    let mut raw: *mut c_void = null_mut();
    let hr = sh_get_top_view_description(&tvk, &IID_ITOP_VIEW_DESCRIPTION, &mut raw);
    if hr < 0 || raw.is_null() {
        return true;
    }
    let Ok(other) = CheckedComPtr::adopt(raw) else {
        return true;
    };
    let mut other_stack = PropertyKey::NULL;
    let hr_s = tvd_get_stack_by_property(other.as_ptr(), &mut other_stack);
    if hr_s < 0 {
        true
    } else {
        other_stack != my_stack_by
    }
}

unsafe extern "win64" fn tvd_get_child_top_view_id(this: *mut c_void, ptvid: *mut Guid) -> HRESULT {
    if !valid_out(ptvid) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let (mut result, stack_by) = {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.child_view_id, g.stack_by)
    };
    ptvid.write_unaligned(result);
    if result == Guid::ZERO && !stack_by.is_null() {
        if let Ok((ftd_base, ftd)) = get_or_create_ftd_base(state.ftid) {
            if ftd_ensure_info(&ftd).is_ok() {
                let (default_tvid, all_tvids) = {
                    let g = ftd.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let def = if g.default_view != Guid::ZERO {
                        g.top_views
                            .iter()
                            .find(|e| e.tvid == g.default_view)
                            .map(|e| e.tvid)
                    } else {
                        g.top_views.first().map(|e| e.tvid)
                    };
                    let ids: Vec<Guid> = g.top_views.iter().map(|e| e.tvid).collect();
                    (def, ids)
                };
                if let Some(def) = default_tvid {
                    if is_other_top_view_stacked_differently(state.ftid, stack_by, def) {
                        result = def;
                    }
                }
                if result == Guid::ZERO {
                    for cand in all_tvids {
                        if is_other_top_view_stacked_differently(state.ftid, stack_by, cand) {
                            result = cand;
                            break;
                        }
                    }
                }
            }
            drop(ftd);
            let _ = ftd_release_base(ftd_base);
        }
    }
    if !valid_out(ptvid) {
        return E_POINTER;
    }
    ptvid.write_unaligned(result);
    if result == Guid::ZERO {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn tvd_get_stack_by_property(
    this: *mut c_void,
    pkey: *mut PropertyKey,
) -> HRESULT {
    if !valid_out(pkey) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let pk = state.inner.lock().unwrap_or_else(|e| e.into_inner()).stack_by;
    pkey.write_unaligned(pk);
    if pk.is_null() {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn tvd_set_stack_by_property(
    this: *mut c_void,
    pkey: *const PropertyKey,
) -> HRESULT {
    let pk = match read_pkey_checked(pkey) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    {
        let mut g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.stack_by = pk;
        if !pk.is_null() {
            g.primary_property = pk;
            g.group_by = PropertyKey::NULL;
        }
    }
    tvd_write_back(&state, true)
}

unsafe extern "win64" fn tvd_get_categorizer_data(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let raw_unit = state.inner.lock().unwrap_or_else(|e| e.into_inner()).date_categorizer_info;
    if raw_unit == u32::MAX {
        return E_FAIL;
    }
    // Verified at `0x2f1070..0x2f108a`: `DateCategorizerInfo == 2` maps to `8`.
    let unit = if raw_unit == 2 { 8 } else { raw_unit };
    let zero = FILETIME::from_u64(0);
    super::date226::create_date_group_description(unit, &zero, &zero, &iid, ppv)
}

unsafe extern "win64" fn tvd_get_top_view_version(this: *mut c_void, p_ver: *mut UINT) -> HRESULT {
    if !valid_out(p_ver) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let ver = state.inner.lock().unwrap_or_else(|e| e.into_inner()).version;
    p_ver.write_unaligned(ver);
    S_OK
}

unsafe extern "win64" fn tvd_set_top_view_version(this: *mut c_void, ver: UINT) -> HRESULT {
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    state.inner.lock().unwrap_or_else(|e| e.into_inner()).version = ver;
    // Verified at `0x57b08a`: `SetTopViewVersion` passes `fCustomized = FALSE` (`0`) to `_WriteBack`.
    tvd_write_back(&state, false)
}

unsafe extern "win64" fn tvd_get_primary_property(
    this: *mut c_void,
    pkey: *mut PropertyKey,
) -> HRESULT {
    if !valid_out(pkey) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let pk = state.inner.lock().unwrap_or_else(|e| e.into_inner()).primary_property;
    pkey.write_unaligned(pk);
    if pk.is_null() {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn tvd_get_primary_settings(
    this: *mut c_void,
    p_settings: *mut u32,
) -> HRESULT {
    if !valid_out(p_settings) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let s = state.inner.lock().unwrap_or_else(|e| e.into_inner()).primary_settings;
    p_settings.write_unaligned(s);
    S_OK
}

unsafe extern "win64" fn tvd_set_column_property_list(
    this: *mut c_void,
    pdl: *mut c_void,
) -> HRESULT {
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let serialized = match string_from_property_description_list(pdl) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    state.inner.lock().unwrap_or_else(|e| e.into_inner()).column_list = Some(serialized);
    tvd_write_back(&state, true)
}

unsafe extern "win64" fn tvd_set_group_by_property(
    this: *mut c_void,
    pkey: *const PropertyKey,
    f_ascending: BOOL,
) -> HRESULT {
    let pk = match read_pkey_checked(pkey) {
        Ok(k) => k,
        Err(hr) => return hr,
    };
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    {
        let mut g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.group_by = pk;
        g.group_ascending = f_ascending;
        if !pk.is_null() {
            g.primary_property = pk;
            g.stack_by = PropertyKey::NULL;
        }
    }
    tvd_write_back(&state, true)
}

unsafe extern "win64" fn tvd_set_view_mode(this: *mut c_void, vm: u32) -> HRESULT {
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    state.inner.lock().unwrap_or_else(|e| e.into_inner()).view_mode = vm;
    tvd_write_back(&state, true)
}

unsafe extern "win64" fn tvd_set_icon_size(this: *mut c_void, sz: UINT) -> HRESULT {
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    state.inner.lock().unwrap_or_else(|e| e.into_inner()).icon_size = sz;
    tvd_write_back(&state, true)
}

unsafe extern "win64" fn tvd_set_folder_flags(
    this: *mut c_void,
    dw_mask: DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    if (dw_mask & FWF_HIDEFILENAMES) != 0 {
        state.inner.lock().unwrap_or_else(|e| e.into_inner()).hide_file_names =
            (dw_flags >> 17) & 1;
    }
    tvd_write_back(&state, true)
}

unsafe extern "win64" fn tvd_set_sort_columns(
    this: *mut c_void,
    rg_cols: *const SortColumn,
    c_cols: UINT,
) -> HRESULT {
    let count = c_cols as usize;
    if count > MAX_SORT_COLUMNS {
        return E_INVALIDARG;
    }
    if count > 0 && (rg_cols.is_null() || !accessible(rg_cols, count, false)) {
        return E_POINTER;
    }
    let Some(state) = TVDS.pin(this) else {
        return E_INVALIDARG;
    };
    let mut cols = Vec::with_capacity(count);
    for i in 0..count {
        cols.push(rg_cols.add(i).read_unaligned());
    }
    let mut out = String::from("prop:");
    for (i, col) in cols.iter().enumerate() {
        let Some(name) = name_from_pkey(&col.propkey) else {
            // Match `PSGetPropertyDescription` failure for unknown property keys.
            return 0x8002_802Bu32 as HRESULT; // TYPE_E_ELEMENTNOTFOUND
        };
        if i > 0 {
            out.push(';');
        }
        // Verified at `0x57a60c`: `direction == -1` sets `PDVF_SORTDESCENDING` (`-`), else `+`.
        if col.direction == -1 {
            out.push('-');
        } else {
            out.push('+');
        }
        out.push_str(&name);
        if out.len() > MAX_REG_STR_BYTES {
            return E_OUTOFMEMORY;
        }
    }
    state.inner.lock().unwrap_or_else(|e| e.into_inner()).sort_by_list = Some(out);
    tvd_write_back(&state, true)
}

unsafe extern "win64" fn tvd_add_related_folder_type(
    this: *mut c_void,
    pftid: *const Guid,
) -> HRESULT {
    let ftid = match read_guid_checked(pftid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let Some(state) = obj_from_tvd_priv(this).and_then(|base| TVDS.pin(base)) else {
        return E_INVALIDARG;
    };
    let mut g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if !g.related_folder_types.contains(&ftid) {
        if g.related_folder_types.len() >= MAX_RELATED_FTIDS {
            return E_OUTOFMEMORY;
        }
        g.related_folder_types.push(ftid);
    }
    S_OK
}

unsafe extern "win64" fn tvd_clear_user_settings(this: *mut c_void) -> HRESULT {
    let Some(state) = obj_from_tvd_user(this).and_then(|base| TVDS.pin(base)) else {
        return E_INVALIDARG;
    };
    let key_w = to_wide_z(&state.persistence_key());
    let _ = reg::RegDeleteTreeW(HKCU, key_w.as_ptr());
    tvd_update_related_folder_types(&state);
    S_OK
}

// ===========================================================================
// 2. CFolderTypeDescription (IFolderTypeDescription + IObjectWithCachedState)
// ===========================================================================

struct TopViewEntry {
    tvid: Guid,
    order: u32,
    /// Keeps the `CTopViewDescription` alive in `TVDS` while cached on `CFolderTypeDescription`.
    tvd_base: usize,
}

impl Drop for TopViewEntry {
    fn drop(&mut self) {
        if self.tvd_base != 0 {
            let base = self.tvd_base as LPVOID;
            self.tvd_base = 0;
            unsafe {
                let _ = tvd_release_base(base);
            }
        }
    }
}

#[derive(Default)]
struct FolderTypeInner {
    loaded: bool,
    parent_ftid: Guid,
    canonical_name: String,
    perceived_type: i32,
    theme: String,
    layout_type: u32,
    top_view_persistence: u32,
    view_settings_persistence: u32,
    mode: u32,
    help_topic: Option<String>,
    class_name: Option<String>,
    most_relevant: Option<String>,
    default_view: Guid,
    modifiers: Vec<(String, Guid)>,
    top_views: Vec<TopViewEntry>,
}

struct FolderTypeState {
    ftid: Guid,
    inner: Mutex<FolderTypeInner>,
}

/// Bounded private COM table for `CFolderTypeDescription` (`[main, cached]`).
/// Leaf lock: never held across state locks, registry I/O, callbacks, or drops.
static FTDS: LazyLock<PrivateComTable<FolderTypeState, 2>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_OBJECTS));

#[inline]
fn obj_from_ftd_cached(this: LPVOID) -> Option<LPVOID> {
    (this as usize)
        .checked_sub(size_of::<usize>())
        .map(|a| a as LPVOID)
}

/// Process-local weak cache (`FOLDERTYPEID -> (base_addr, Weak<FolderTypeState>)`), matching
/// retail `g_pftdCache` identity and invalidation semantics while keeping lifetime strictly bounded.
/// Lock ordering: `ftd_cache()` -> `FTDS` (never reverse, never drop `Arc<FolderTypeState>` under lock).
fn ftd_cache() -> &'static Mutex<HashMap<Guid, (usize, Weak<FolderTypeState>)>> {
    static CACHE: OnceLock<Mutex<HashMap<Guid, (usize, Weak<FolderTypeState>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn ftd_release_base(base: LPVOID) -> u32 {
    let (refs, dropped) = {
        let mut cache = ftd_cache().lock().unwrap_or_else(|e| e.into_inner());
        let (refs, dropped) = FTDS.release(base);
        if let Some(ref st) = dropped {
            if cache.get(&st.ftid).is_some_and(|&(b, _)| b == base as usize) {
                cache.remove(&st.ftid);
            }
        }
        (refs, dropped)
    };
    drop(dropped);
    refs
}

unsafe fn ftd_vtable_main() -> *const usize {
    static VT: OnceLock<[usize; 22]> = OnceLock::new();
    let ptr = register_vtable_once(&VT, || {
        [
            ftd_main_qi as *const () as usize,                    // 0
            ftd_main_add_ref as *const () as usize,               // 1
            ftd_main_release as *const () as usize,               // 2
            ftd_get_parent_folder_type as *const () as usize,     // 3
            ftd_get_modified_folder_type as *const () as usize,   // 4
            ftd_get_explorer_command_provider as *const () as usize, // 5
            ftd_get_canonical_name as *const () as usize,         // 6
            ftd_get_perceived_type as *const () as usize,         // 7
            ftd_get_theme as *const () as usize,                  // 8
            ftd_get_layout as *const () as usize,                 // 9
            ftd_get_class as *const () as usize,                  // 10
            ftd_get_help_topic as *const () as usize,             // 11
            ftd_get_top_view_persistence as *const () as usize,   // 12
            ftd_get_view_settings_persistence as *const () as usize, // 13
            ftd_get_folder_type_mode as *const () as usize,       // 14
            ftd_get_most_relevant_property_list as *const () as usize, // 15
            ftd_get_top_view_count as *const () as usize,         // 16
            ftd_get_top_view_at as *const () as usize,            // 17
            ftd_get_top_view_by_id as *const () as usize,         // 18
            ftd_get_default_top_view as *const () as usize,       // 19
            ftd_get_default_top_view_id as *const () as usize,    // 20
            ftd_set_default_top_view_id as *const () as usize,    // 21
        ]
    });
    register_host_vtable(IID_IFOLDER_TYPE_DESCRIPTION, ptr, 22);
    ptr
}

unsafe fn ftd_vtable_cached() -> *const usize {
    static VT: OnceLock<[usize; 4]> = OnceLock::new();
    let ptr = register_vtable_once(&VT, || {
        [
            ftd_cached_qi as *const () as usize,
            ftd_cached_add_ref as *const () as usize,
            ftd_cached_release as *const () as usize,
            ftd_invalidate_cached_state as *const () as usize,
        ]
    });
    register_host_vtable(IID_IOBJECT_WITH_CACHED_STATE, ptr, 4);
    ptr
}

unsafe fn ftd_qi_common(
    base: Option<LPVOID>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let Some(base) = base else {
        return E_INVALIDARG;
    };
    let Some(_pinned) = FTDS.pin(base) else {
        return E_INVALIDARG;
    };
    let offset = if iid == IID_IUnknown || iid == IID_IFOLDER_TYPE_DESCRIPTION {
        0usize
    } else if iid == IID_IOBJECT_WITH_CACHED_STATE {
        size_of::<usize>()
    } else {
        return E_NOINTERFACE;
    };
    if FTDS.add_ref(base) == 0 {
        return if FTDS.pin(base).is_some() {
            E_OUTOFMEMORY
        } else {
            E_INVALIDARG
        };
    }
    if !valid_out(ppv) {
        let _ = ftd_release_base(base);
        return E_POINTER;
    }
    ppv.write_unaligned(base.byte_add(offset));
    S_OK
}

unsafe extern "win64" fn ftd_main_qi(this: *mut c_void, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    ftd_qi_common(Some(this), riid, ppv)
}
unsafe extern "win64" fn ftd_main_add_ref(this: *mut c_void) -> u32 {
    FTDS.add_ref(this)
}
unsafe extern "win64" fn ftd_main_release(this: *mut c_void) -> u32 {
    ftd_release_base(this)
}

unsafe extern "win64" fn ftd_cached_qi(this: *mut c_void, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    ftd_qi_common(obj_from_ftd_cached(this), riid, ppv)
}
unsafe extern "win64" fn ftd_cached_add_ref(this: *mut c_void) -> u32 {
    obj_from_ftd_cached(this).map_or(0, |base| FTDS.add_ref(base))
}
unsafe extern "win64" fn ftd_cached_release(this: *mut c_void) -> u32 {
    obj_from_ftd_cached(this).map_or(0, |base| ftd_release_base(base))
}

/// Returns `(base, Arc<FolderTypeState>)` whose COM refcount in `FTDS` has been
/// incremented by 1 (caller must pair with `ftd_release_base`).
unsafe fn get_or_create_ftd_base(ftid: Guid) -> Result<(LPVOID, Arc<FolderTypeState>), HRESULT> {
    let vt_main = ftd_vtable_main();
    let vt_cached = ftd_vtable_cached();
    let mut deferred_existing: Option<Arc<FolderTypeState>> = None;
    let mut deferred_pin: Option<Arc<FolderTypeState>> = None;
    let res = {
        let mut cache = ftd_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(base_addr, ref weak)) = cache.get(&ftid) {
            let base = base_addr as LPVOID;
            if let Some(existing) = weak.upgrade() {
                if FTDS.add_ref(base) != 0 {
                    Ok((base, existing))
                } else if let Some(pinned) = FTDS.pin(base) {
                    // Entry is live & intact; add_ref returned 0 due to u32::MAX overflow.
                    deferred_pin = Some(pinned);
                    deferred_existing = Some(existing);
                    Err(E_OUTOFMEMORY)
                } else {
                    // Guest tampered with the cached header; evict and create a clean instance.
                    deferred_existing = Some(existing);
                    cache.remove(&ftid);
                    let state = Arc::new(FolderTypeState {
                        ftid,
                        inner: Mutex::new(FolderTypeInner::default()),
                    });
                    match FTDS.alloc_interfaces([vt_main, vt_cached], Arc::clone(&state)) {
                        Ok(new_base) => {
                            cache.insert(ftid, (new_base as usize, Arc::downgrade(&state)));
                            Ok((new_base, state))
                        }
                        Err(hr) => Err(hr),
                    }
                }
            } else {
                cache.remove(&ftid);
                let state = Arc::new(FolderTypeState {
                    ftid,
                    inner: Mutex::new(FolderTypeInner::default()),
                });
                match FTDS.alloc_interfaces([vt_main, vt_cached], Arc::clone(&state)) {
                    Ok(new_base) => {
                        cache.insert(ftid, (new_base as usize, Arc::downgrade(&state)));
                        Ok((new_base, state))
                    }
                    Err(hr) => Err(hr),
                }
            }
        } else {
            if cache.len() >= MAX_LIVE_OBJECTS {
                cache.retain(|_, (_, w)| w.strong_count() > 0);
            }
            if cache.len() >= MAX_LIVE_OBJECTS {
                Err(E_OUTOFMEMORY)
            } else {
                let state = Arc::new(FolderTypeState {
                    ftid,
                    inner: Mutex::new(FolderTypeInner::default()),
                });
                match FTDS.alloc_interfaces([vt_main, vt_cached], Arc::clone(&state)) {
                    Ok(new_base) => {
                        cache.insert(ftid, (new_base as usize, Arc::downgrade(&state)));
                        Ok((new_base, state))
                    }
                    Err(hr) => Err(hr),
                }
            }
        }
    };
    drop(deferred_pin);
    drop(deferred_existing);
    res
}

unsafe fn invalidate_cached_ftd_by_guid(ftid: Guid, visited: &mut HashSet<Guid>) {
    if ftid == Guid::ZERO || !visited.insert(ftid) || visited.len() > MAX_PARENT_HOPS {
        return;
    }
    let live = {
        let cache = ftd_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.get(&ftid).and_then(|(_, w)| w.upgrade())
    };
    if let Some(state) = live {
        ftd_invalidate_inner(&state, visited);
    }
}

unsafe fn ftd_invalidate_inner(state: &FolderTypeState, visited: &mut HashSet<Guid>) {
    let parent = {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.parent_ftid
    };
    if parent != Guid::ZERO {
        invalidate_cached_ftd_by_guid(parent, visited);
    }
    // Move old top_views out before dropping them so we never lock TVDS while holding inner.
    let old_inner = {
        let mut g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    };
    drop(old_inner);
}

unsafe extern "win64" fn ftd_invalidate_cached_state(this: *mut c_void) -> HRESULT {
    let Some(state) = obj_from_ftd_cached(this).and_then(|base| FTDS.pin(base)) else {
        return E_INVALIDARG;
    };
    let mut visited = HashSet::new();
    visited.insert(state.ftid);
    ftd_invalidate_inner(&state, &mut visited);
    S_OK
}

/// Retail `_EnsureCanonicalName` (`0x2c89a0`): lightweight read of `CanonicalName` only.
unsafe fn ftd_ensure_canonical_name(state: &FolderTypeState) -> Result<String, HRESULT> {
    {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !g.canonical_name.is_empty() {
            return Ok(g.canonical_name.clone());
        }
    }
    let root = OwnedRegKey::open(HKLM, FOLDER_TYPES_SUBKEY, KEY_READ)
        .map_err(hresult_from_win32)?;
    let ftid_str = format_guid_braced(&state.ftid);
    let sub = OwnedRegKey::open(root.raw(), &ftid_str, KEY_READ)
        .map_err(hresult_from_win32)?;
    let Some(name) = reg_query_string(sub.raw(), "CanonicalName") else {
        return Err(E_FAIL);
    };
    let mut g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if g.canonical_name.is_empty() {
        g.canonical_name = name.clone();
    }
    Ok(g.canonical_name.clone())
}

/// Retail `_LoadTopViews` (`0x107110`): populates or overrides `data.top_views` from
/// `HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\FolderTypes\<ftid_str>\TopViews`.
unsafe fn ftd_load_top_views_into(
    owner_ftid: Guid,
    data: &mut FolderTypeInner,
    ftid_str: &str,
    is_parent: bool,
) -> Result<(), HRESULT> {
    let tv_path = format!(r"{}\{}\TopViews", FOLDER_TYPES_SUBKEY, ftid_str);
    let Ok(tv_root) = OwnedRegKey::open(HKLM, &tv_path, KEY_READ) else {
        return Ok(());
    };
    let override_parent = reg_query_dword(tv_root.raw(), "OverrideParentTopViews").unwrap_or(0);
    if override_parent == 0 {
        data.top_views.clear();
    } else {
        // Notify parent's cached top views that this child folder type depends on them
        // (`0x107457..0x107506`).
        let parent_ftid = data.parent_ftid;
        if parent_ftid != Guid::ZERO && parent_ftid != owner_ftid {
            let parent_tvids: Vec<Guid> = data.top_views.iter().map(|e| e.tvid).collect();
            for p_tvid in parent_tvids {
                let tvk = TopViewKey {
                    ftid: parent_ftid,
                    tvid: p_tvid,
                };
                let mut tv_raw: *mut c_void = null_mut();
                if sh_get_top_view_description(&tvk, &IID_ITOP_VIEW_DESCRIPTION_PRIV, &mut tv_raw)
                    >= 0
                {
                    if let Ok(priv_obj) = CheckedComPtr::adopt(tv_raw) {
                        let _ = tvd_add_related_folder_type(priv_obj.as_ptr(), &owner_ftid);
                    }
                }
            }
        }
    }

    let subkeys = reg_enum_subkeys(tv_root.raw(), MAX_TOPVIEWS);
    for sub_name in subkeys {
        let Some(tvid) = parse_guid_braced(&sub_name) else {
            continue;
        };
        let persisted_ftid = if override_parent != 0 || is_parent {
            data.parent_ftid
        } else {
            Guid::ZERO
        };
        let created = tvd_create(owner_ftid, persisted_ftid, tvid, ftid_str).ok();

        if override_parent == 0 {
            if let Some(tvd_base) = created {
                if let Some(idx) = data.top_views.iter().position(|e| e.tvid == tvid) {
                    let old_base = std::mem::replace(&mut data.top_views[idx].tvd_base, tvd_base as usize);
                    if old_base != 0 {
                        let _ = tvd_release_base(old_base as LPVOID);
                    }
                } else {
                    let order = OwnedRegKey::open(tv_root.raw(), &sub_name, KEY_READ)
                        .ok()
                        .and_then(|k| reg_query_dword(k.raw(), "Order"))
                        .unwrap_or(0);
                    let pos = data
                        .top_views
                        .iter()
                        .position(|e| e.order >= order)
                        .unwrap_or(data.top_views.len());
                    data.top_views.insert(
                        pos,
                        TopViewEntry {
                            tvid,
                            order,
                            tvd_base: tvd_base as usize,
                        },
                    );
                }
            }
        } else if let Some(idx) = data.top_views.iter().position(|e| e.tvid == tvid) {
            if let Some(new_base) = created {
                let old_base = std::mem::replace(&mut data.top_views[idx].tvd_base, new_base as usize);
                if old_base != 0 {
                    let _ = tvd_release_base(old_base as LPVOID);
                }
            } else {
                // Retail deletes the inherited parent top view when an override subkey has no valid Name (`0x107567`).
                data.top_views.remove(idx);
            }
        } else if let Some(unused_base) = created {
            // Override subkey did not match an existing parent top view; release unused object.
            let _ = tvd_release_base(unused_base);
        }
    }
    Ok(())
}

/// Retail `_LoadFolderTypeInfo` (`0x2c2950`) with bounded parent-chain cycle detection.
unsafe fn ftd_load_info_recursive(
    owner_ftid: Guid,
    data: &mut FolderTypeInner,
    ftid_str: &str,
    is_parent: bool,
    visited: &mut HashSet<String>,
) -> Result<(), HRESULT> {
    if visited.len() >= MAX_PARENT_HOPS {
        return Err(E_FAIL);
    }
    let key_ci = ftid_str.to_ascii_uppercase();
    if !visited.insert(key_ci) {
        return Err(E_FAIL);
    }
    let ft_root = OwnedRegKey::open(HKLM, FOLDER_TYPES_SUBKEY, KEY_READ)
        .map_err(hresult_from_win32)?;
    let ft_key = OwnedRegKey::open(ft_root.raw(), ftid_str, KEY_READ)
        .map_err(hresult_from_win32)?;

    if let Some(parent_str) = reg_query_string(ft_key.raw(), "Parent") {
        let parsed_parent = parse_guid_braced(&parent_str);
        if !is_parent {
            data.parent_ftid = parsed_parent.unwrap_or(Guid::ZERO);
        }
        if let Some(parent_guid) = parsed_parent {
            let canonical_parent = format_guid_braced(&parent_guid);
            // Retail ignores errors from loading the parent and continues loading child fields.
            let _ = ftd_load_info_recursive(owner_ftid, data, &canonical_parent, true, visited);
        }
        // Modifiers are never inherited from Parent (`0x2c2a8a..0x2c2a9e`).
        data.modifiers.clear();
    }

    // CanonicalName is never inherited from Parent (`0x2c2ab0`).
    data.canonical_name = reg_query_string(ft_key.raw(), "CanonicalName").unwrap_or_default();
    if let Some(v) = reg_query_dword(ft_key.raw(), "PerceivedType") {
        data.perceived_type = v as i32;
    }
    if let Some(s) = reg_query_string(ft_key.raw(), "Theme") {
        data.theme = s;
    }
    if let Some(v) = reg_query_dword(ft_key.raw(), "LayoutType") {
        data.layout_type = v;
    }
    if let Some(v) = reg_query_dword(ft_key.raw(), "TopViewPersistence") {
        data.top_view_persistence = v;
    }
    if let Some(v) = reg_query_dword(ft_key.raw(), "ViewSettingsPersistence") {
        data.view_settings_persistence = v;
    }
    if let Some(v) = reg_query_dword(ft_key.raw(), "Mode") {
        data.mode = v;
    }
    if let Some(s) = reg_query_string(ft_key.raw(), "HelpTopic") {
        data.help_topic = Some(s);
    }
    if let Some(s) = reg_query_string(ft_key.raw(), "Class") {
        data.class_name = Some(s);
    }
    if let Some(s) = reg_query_string(ft_key.raw(), "MostRelevant") {
        data.most_relevant = Some(s);
    }

    let mod_path = format!(r"{}\{}\Modifiers", FOLDER_TYPES_SUBKEY, ftid_str);
    if let Ok(mod_key) = OwnedRegKey::open(HKLM, &mod_path, KEY_READ) {
        data.modifiers.clear();
        for (mod_name, guid_str) in reg_enum_string_values(mod_key.raw(), MAX_MODIFIERS) {
            let parsed = parse_guid_braced(&guid_str).unwrap_or(Guid::ZERO);
            data.modifiers.push((mod_name, parsed));
        }
    }

    if let Some(g) = reg_query_string(ft_key.raw(), "DefaultView").and_then(|s| parse_guid_braced(&s)) {
        data.default_view = g;
    }
    // Check per-user HKCU override written by SetDefaultTopViewID.
    let hkcu_ft_path = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, ftid_str);
    if let Ok(hkcu_key) = OwnedRegKey::open(HKCU, &hkcu_ft_path, KEY_READ) {
        if let Some(g) =
            reg_query_string(hkcu_key.raw(), "DefaultView").and_then(|s| parse_guid_braced(&s))
        {
            data.default_view = g;
        }
    }

    ftd_load_top_views_into(owner_ftid, data, ftid_str, is_parent)?;
    // A child can remove the parent's default or replace the entire list.
    // In that case the first entry in the child's order becomes the default.
    if !data.top_views.iter().any(|view| view.tvid == data.default_view) {
        data.default_view = Guid::ZERO;
    }
    data.loaded = true;
    Ok(())
}

/// Ensures `state` has loaded its full `FolderTypes` metadata, constructing the snapshot
/// outside `state.inner` so no locks are nested across registry I/O or parent lookups.
unsafe fn ftd_ensure_info(state: &FolderTypeState) -> Result<(), HRESULT> {
    {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.loaded {
            return Ok(());
        }
    }
    let Some(_depth) = FtdLoadDepthGuard::enter() else {
        return Err(E_FAIL);
    };
    let mut fresh = FolderTypeInner::default();
    let ftid_str = format_guid_braced(&state.ftid);
    let mut visited = HashSet::new();
    ftd_load_info_recursive(state.ftid, &mut fresh, &ftid_str, false, &mut visited)?;

    let discarded = {
        let mut g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.loaded {
            Some(fresh)
        } else {
            let prev = std::mem::replace(&mut *g, fresh);
            Some(prev)
        }
    };
    drop(discarded);
    Ok(())
}

unsafe fn ftd_pin_and_ensure(this: *mut c_void) -> Result<Arc<FolderTypeState>, HRESULT> {
    let Some(state) = FTDS.pin(this) else {
        return Err(E_INVALIDARG);
    };
    ftd_ensure_info(&state)?;
    Ok(state)
}

unsafe extern "win64" fn ftd_get_parent_folder_type(this: *mut c_void, pftid: *mut Guid) -> HRESULT {
    if !valid_out(pftid) {
        return E_POINTER;
    }
    pftid.write_unaligned(FOLDERTYPEID_INVALID);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let parent = state.inner.lock().unwrap_or_else(|e| e.into_inner()).parent_ftid;
    if !valid_out(pftid) {
        return E_POINTER;
    }
    if parent == Guid::ZERO {
        E_FAIL
    } else {
        pftid.write_unaligned(parent);
        S_OK
    }
}

unsafe extern "win64" fn ftd_get_modified_folder_type(
    this: *mut c_void,
    psz_modifier: LPCWSTR,
    pftid: *mut Guid,
) -> HRESULT {
    if !valid_out(pftid) {
        return E_POINTER;
    }
    // Snapshot `psz_modifier` before initializing `*pftid` in case they alias.
    let modifier_res = read_wide_string_checked(psz_modifier, MAX_WIDE_INPUT);
    pftid.write_unaligned(FOLDERTYPEID_INVALID);
    let modifier = match modifier_res {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let found = {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.modifiers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&modifier))
            .map(|(_, guid)| *guid)
    };
    if !valid_out(pftid) {
        return E_POINTER;
    }
    match found {
        Some(g) => {
            pftid.write_unaligned(g);
            S_OK
        }
        None => E_FAIL,
    }
}

unsafe extern "win64" fn ftd_get_explorer_command_provider(
    this: *mut c_void,
    ppcmdp: *mut LPVOID,
) -> HRESULT {
    if let Err(hr) = prepare_out_ptr(ppcmdp) {
        return hr;
    }
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut raw: LPVOID = null_mut();
    let hr = super::verbs137::GetCommandProviderForFolderType(&state.ftid, &mut raw);
    if hr < 0 {
        return hr;
    }
    if raw.is_null() {
        return E_FAIL;
    }
    if !valid_out(ppcmdp) {
        let _ = invoke_checked_slot(raw, 2, &[]);
        return E_POINTER;
    }
    ppcmdp.write_unaligned(raw);
    S_OK
}

unsafe extern "win64" fn ftd_get_canonical_name(this: *mut c_void, ppsz_name: *mut LPWSTR) -> HRESULT {
    if let Err(hr) = prepare_out_lpwstr(ppsz_name) {
        return hr;
    }
    let Some(state) = FTDS.pin(this) else {
        return E_INVALIDARG;
    };
    let name = match ftd_ensure_canonical_name(&state) {
        Ok(n) => n,
        Err(hr) => return hr,
    };
    alloc_sh_str_dup(&name, ppsz_name)
}

unsafe extern "win64" fn ftd_get_perceived_type(this: *mut c_void, p_type: *mut i32) -> HRESULT {
    if !valid_out(p_type) {
        return E_POINTER;
    }
    p_type.write_unaligned(PERCEIVED_TYPE_CUSTOM);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let pt = state.inner.lock().unwrap_or_else(|e| e.into_inner()).perceived_type;
    if !valid_out(p_type) {
        return E_POINTER;
    }
    p_type.write_unaligned(pt);
    if pt == 0 {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn ftd_get_theme(this: *mut c_void, ppsz_theme: *mut LPWSTR) -> HRESULT {
    if let Err(hr) = prepare_out_lpwstr(ppsz_theme) {
        return hr;
    }
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let theme = state.inner.lock().unwrap_or_else(|e| e.into_inner()).theme.clone();
    alloc_sh_str_dup(&theme, ppsz_theme)
}

unsafe extern "win64" fn ftd_get_layout(this: *mut c_void, p_layout: *mut u32) -> HRESULT {
    if !valid_out(p_layout) {
        return E_POINTER;
    }
    p_layout.write_unaligned(LAYOUTTYPE_NORMAL);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let layout = state.inner.lock().unwrap_or_else(|e| e.into_inner()).layout_type;
    if !valid_out(p_layout) {
        return E_POINTER;
    }
    p_layout.write_unaligned(layout);
    if layout == 0 {
        E_FAIL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn ftd_get_class(this: *mut c_void, ppsz_class: *mut LPWSTR) -> HRESULT {
    if let Err(hr) = prepare_out_lpwstr(ppsz_class) {
        return hr;
    }
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let cls = state.inner.lock().unwrap_or_else(|e| e.into_inner()).class_name.clone();
    match cls {
        Some(s) => alloc_sh_str_dup(&s, ppsz_class),
        None => E_NOTIMPL,
    }
}

unsafe extern "win64" fn ftd_get_help_topic(this: *mut c_void, ppsz_help: *mut LPWSTR) -> HRESULT {
    if let Err(hr) = prepare_out_lpwstr(ppsz_help) {
        return hr;
    }
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let help = state.inner.lock().unwrap_or_else(|e| e.into_inner()).help_topic.clone();
    match help {
        Some(s) => alloc_sh_str_dup(&s, ppsz_help),
        None => E_NOTIMPL,
    }
}

unsafe extern "win64" fn ftd_get_top_view_persistence(
    this: *mut c_void,
    p_persist: *mut u32,
) -> HRESULT {
    if !valid_out(p_persist) {
        return E_POINTER;
    }
    p_persist.write_unaligned(0);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let v = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .top_view_persistence;
    if !valid_out(p_persist) {
        return E_POINTER;
    }
    p_persist.write_unaligned(v);
    S_OK
}

unsafe extern "win64" fn ftd_get_view_settings_persistence(
    this: *mut c_void,
    p_persist: *mut u32,
) -> HRESULT {
    if !valid_out(p_persist) {
        return E_POINTER;
    }
    p_persist.write_unaligned(FTVS_DEFAULT_PERSIST);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let v = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .view_settings_persistence;
    if !valid_out(p_persist) {
        return E_POINTER;
    }
    p_persist.write_unaligned(v);
    S_OK
}

unsafe extern "win64" fn ftd_get_folder_type_mode(this: *mut c_void, p_mode: *mut u32) -> HRESULT {
    if !valid_out(p_mode) {
        return E_POINTER;
    }
    p_mode.write_unaligned(0);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let v = state.inner.lock().unwrap_or_else(|e| e.into_inner()).mode;
    if !valid_out(p_mode) {
        return E_POINTER;
    }
    p_mode.write_unaligned(v);
    S_OK
}

unsafe extern "win64" fn ftd_get_most_relevant_property_list(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mr = state.inner.lock().unwrap_or_else(|e| e.into_inner()).most_relevant.clone();
    let Some(text) = mr else {
        return E_INVALIDARG;
    };
    create_prop_desc_list_from_string(&text, &iid, ppv)
}

unsafe extern "win64" fn ftd_get_top_view_count(this: *mut c_void, pc_views: *mut UINT) -> HRESULT {
    if !valid_out(pc_views) {
        return E_POINTER;
    }
    pc_views.write_unaligned(0);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let cnt = state.inner.lock().unwrap_or_else(|e| e.into_inner()).top_views.len() as u32;
    if !valid_out(pc_views) {
        return E_POINTER;
    }
    pc_views.write_unaligned(cnt);
    S_OK
}

unsafe fn qi_retained_tvd(tvd_base: LPVOID, riid: &Guid, ppv: *mut LPVOID) -> HRESULT {
    let hr = tvd_qi_common(Some(tvd_base), riid, ppv);
    let _ = tvd_release_base(tvd_base);
    hr
}

unsafe extern "win64" fn ftd_get_top_view_at(
    this: *mut c_void,
    i_view: UINT,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if (i_view as i32) < 0 {
        return E_FAIL;
    }
    // Retain a live COM ref to the target CTopViewDescription before unlocking state.inner.
    let tvd_base = {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = g.top_views.get(i_view as usize) else {
            return E_FAIL;
        };
        let base = entry.tvd_base as LPVOID;
        if TVDS.add_ref(base) == 0 {
            return E_FAIL;
        }
        base
    };
    qi_retained_tvd(tvd_base, &iid, ppv)
}

unsafe fn ftd_get_top_view_by_id_inner(
    state: &FolderTypeState,
    tvid: Guid,
    riid: &Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    let tvd_base = {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = g.top_views.iter().find(|e| e.tvid == tvid) else {
            return HRESULT_FILE_NOT_FOUND;
        };
        let base = entry.tvd_base as LPVOID;
        if TVDS.add_ref(base) == 0 {
            return HRESULT_FILE_NOT_FOUND;
        }
        base
    };
    qi_retained_tvd(tvd_base, riid, ppv)
}

unsafe extern "win64" fn ftd_get_top_view_by_id(
    this: *mut c_void,
    ptvid: *const Guid,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let tvid = match read_guid_checked(ptvid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    ftd_get_top_view_by_id_inner(&state, tvid, &iid, ppv)
}

unsafe extern "win64" fn ftd_get_default_top_view(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let state = match ftd_pin_and_ensure(this) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let default_id = state.inner.lock().unwrap_or_else(|e| e.into_inner()).default_view;
    if default_id != Guid::ZERO {
        return ftd_get_top_view_by_id_inner(&state, default_id, &iid, ppv);
    }
    let tvd_base = {
        let g = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = g.top_views.first() else {
            return E_FAIL;
        };
        let base = entry.tvd_base as LPVOID;
        if TVDS.add_ref(base) == 0 {
            return E_FAIL;
        }
        base
    };
    qi_retained_tvd(tvd_base, &iid, ppv)
}

unsafe extern "win64" fn ftd_get_default_top_view_id(this: *mut c_void, ptvid: *mut Guid) -> HRESULT {
    if !valid_out(ptvid) {
        return E_POINTER;
    }
    ptvid.write_unaligned(Guid::ZERO);
    let mut tv_raw: *mut c_void = null_mut();
    let hr = ftd_get_default_top_view(this, &IID_ITOP_VIEW_DESCRIPTION, &mut tv_raw);
    if hr < 0 {
        return hr;
    }
    let Ok(tv) = CheckedComPtr::adopt(tv_raw) else {
        return E_FAIL;
    };
    let mut got = Guid::ZERO;
    let hr_id = tvd_get_top_view_id(tv.as_ptr(), &mut got);
    if hr_id < 0 {
        return hr_id;
    }
    if !valid_out(ptvid) {
        return E_POINTER;
    }
    ptvid.write_unaligned(got);
    S_OK
}

unsafe extern "win64" fn ftd_set_default_top_view_id(
    this: *mut c_void,
    ptvid: *const Guid,
) -> HRESULT {
    let tvid = match read_guid_checked(ptvid) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let Some(state) = FTDS.pin(this) else {
        return E_INVALIDARG;
    };
    let key_path = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, format_guid_braced(&state.ftid));
    let Ok(hkey) = OwnedRegKey::create(HKCU, &key_path, KEY_WRITE) else {
        return E_FAIL;
    };
    match reg_set_string(hkey.raw(), "DefaultView", &format_guid_braced(&tvid)) {
        Ok(()) => {
            state.inner.lock().unwrap_or_else(|e| e.into_inner()).default_view = tvid;
            S_OK
        }
        Err(e) => e,
    }
}

// ===========================================================================
// 3. Exported ordinal-only entrypoints (#823 & #851)
// ===========================================================================

/// `windows.storage.dll` ordinal `#823` (`SHGetFolderTypeDescription`, RVA `0x0f8400`).
///
/// `HRESULT WINAPI SHGetFolderTypeDescription(const FOLDERTYPEID *pftid, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn sh_get_folder_type_description(
    pftid: *const Guid,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let ftid = match read_guid_checked(pftid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let (base, state) = match get_or_create_ftd_base(ftid) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let hr = ftd_qi_common(Some(base), &iid, ppv);
    drop(state);
    let _ = ftd_release_base(base);
    hr
}

/// `windows.storage.dll` ordinal `#851` (`SHGetTopViewDescription`, RVA `0x0f8350`).
///
/// `HRESULT WINAPI SHGetTopViewDescription(const TOPVIEWKEY *ptvk, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn sh_get_top_view_description(
    ptvk: *const TopViewKey,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !valid_out(ppv) {
        return E_POINTER;
    }
    let tvk = match read_tvk_checked(ptvk) {
        Ok(k) => k,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    let iid = match read_guid_checked(riid) {
        Ok(g) => g,
        Err(hr) => {
            write_null_out(ppv);
            return hr;
        }
    };
    write_null_out(ppv);
    let (base, state) = match get_or_create_ftd_base(tvk.ftid) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    let hr = ftd_get_top_view_by_id(base, &tvk.tvid, &iid, ppv);
    drop(state);
    let _ = ftd_release_base(base);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_call_slot_raw, com_release, qi_helper, ComObj,
        IID_IStream,
    };
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    const IID_IDATE_GROUPING_DESCRIPTION: Guid = guid("67ba1597-eda6-4554-96a0-2e5a008916f7");
    const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");

    const FT_PARENT: Guid = guid("e2260001-1111-2222-3333-444444442260");
    const FT_CHILD_OVR: Guid = guid("e2260002-1111-2222-3333-444444442260");
    const FT_CHILD_REP: Guid = guid("e2260003-1111-2222-3333-444444442260");
    const FT_MODIFIED: Guid = guid("e2260004-1111-2222-3333-444444442260");
    const FT_CYCLE_A: Guid = guid("e2260005-1111-2222-3333-444444442260");
    const FT_CYCLE_B: Guid = guid("e2260006-1111-2222-3333-444444442260");
    const FT_MISSING: Guid = guid("e2260099-1111-2222-3333-444444442260");

    const TV_ONE: Guid = guid("a2260001-1111-2222-3333-444444442260");
    const TV_TWO: Guid = guid("a2260002-1111-2222-3333-444444442260");
    const TV_THREE: Guid = guid("a2260003-1111-2222-3333-444444442260");
    const TV_MISSING: Guid = guid("a2260099-1111-2222-3333-444444442260");

    const IID_IEXPLORER_COMMAND_PROVIDER: Guid = guid("64961751-0835-43c0-8ffe-d57686530e64");
    const IID_BOGUS: Guid = guid("12345678-9abc-def0-1234-56789abcdef0");

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_STRIDE: usize = 0x4000;

    struct RegCleanup(Vec<(HANDLE, String)>);

    impl RegCleanup {
        fn new() -> Self {
            Self(Vec::new())
        }

        fn track(&mut self, root: HANDLE, subkey: String) {
            self.0.push((root, subkey));
        }
    }

    impl Drop for RegCleanup {
        fn drop(&mut self) {
            for (root, sub) in self.0.iter().rev() {
                unsafe {
                    let w = to_wide_z(sub);
                    let _ = reg::RegDeleteTreeW(*root, w.as_ptr());
                }
            }
        }
    }

    unsafe fn set_reg_str(root: HANDLE, sub: &str, name: &str, val: &str) {
        let k = OwnedRegKey::create(root, sub, KEY_WRITE).expect("create reg key");
        reg_set_string(k.raw(), name, val).expect("set reg sz");
    }

    unsafe fn set_reg_dw(root: HANDLE, sub: &str, name: &str, val: u32) {
        let k = OwnedRegKey::create(root, sub, KEY_WRITE).expect("create reg key");
        reg_set_dword(k.raw(), name, val).expect("set reg dword");
    }

    unsafe fn take_cotask_str(ptr: LPWSTR) -> String {
        assert!(!ptr.is_null());
        let s = read_wide_string_checked(ptr, MAX_WIDE_INPUT).expect("valid wide string");
        CoTaskMemFree(ptr.cast());
        s
    }

    unsafe fn com_qi(obj: *mut c_void, iid: &Guid) -> Result<*mut c_void, HRESULT> {
        let mut out: *mut c_void = null_mut();
        let hr = com_call_slot_raw(
            obj,
            0,
            &[iid as *const Guid as u64, &mut out as *mut *mut c_void as u64],
        )
        .expect("QI slot") as HRESULT;
        if hr >= 0 {
            Ok(out)
        } else {
            Err(hr)
        }
    }

    fn setup_fixture(cleanup: &mut RegCleanup) {
        let p_str = format_guid_braced(&FT_PARENT);
        let c_ovr_str = format_guid_braced(&FT_CHILD_OVR);
        let c_rep_str = format_guid_braced(&FT_CHILD_REP);
        let tv1_str = format_guid_braced(&TV_ONE);
        let tv2_str = format_guid_braced(&TV_TWO);
        let tv3_str = format_guid_braced(&TV_THREE);

        let p_key = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, p_str);
        let c_ovr_key = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, c_ovr_str);
        let c_rep_key = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, c_rep_str);

        cleanup.track(HKLM, p_key.clone());
        cleanup.track(HKCU, p_key.clone());
        cleanup.track(HKLM, c_ovr_key.clone());
        cleanup.track(HKCU, c_ovr_key.clone());
        cleanup.track(HKLM, c_rep_key.clone());
        cleanup.track(HKCU, c_rep_key.clone());

        unsafe {
            // Clear any stale keys first.
            for (r, k) in [
                (HKLM, &p_key),
                (HKCU, &p_key),
                (HKLM, &c_ovr_key),
                (HKCU, &c_ovr_key),
                (HKLM, &c_rep_key),
                (HKCU, &c_rep_key),
            ] {
                let w = to_wide_z(k);
                let _ = reg::RegDeleteTreeW(r, w.as_ptr());
            }

            // Parent folder type with full metadata, Modifiers, and two TopViews (Order 20 & 10).
            set_reg_str(HKLM, &p_key, "CanonicalName", "Views226.Parent");
            set_reg_dw(HKLM, &p_key, "PerceivedType", 3);
            set_reg_str(HKLM, &p_key, "Theme", "Views226Theme");
            set_reg_dw(HKLM, &p_key, "LayoutType", 2);
            set_reg_dw(HKLM, &p_key, "TopViewPersistence", 1);
            set_reg_dw(HKLM, &p_key, "ViewSettingsPersistence", 2);
            set_reg_dw(HKLM, &p_key, "Mode", 4);
            set_reg_str(HKLM, &p_key, "HelpTopic", "mshelp://views226");
            set_reg_str(HKLM, &p_key, "Class", "Views226Class");
            set_reg_str(HKLM, &p_key, "MostRelevant", "prop:System.ItemNameDisplay;System.Size");

            let p_mod = format!(r"{}\Modifiers", p_key);
            set_reg_str(HKLM, &p_mod, "Search", &format_guid_braced(&FT_MODIFIED));

            let p_tv1 = format!(r"{}\TopViews\{}", p_key, tv1_str);
            set_reg_str(HKLM, &p_tv1, "Name", "ParentViewOne");
            set_reg_dw(HKLM, &p_tv1, "Order", 20);
            set_reg_dw(HKLM, &p_tv1, "Version", 5);
            set_reg_dw(HKLM, &p_tv1, "LogicalViewMode", 1);
            set_reg_dw(HKLM, &p_tv1, "IconSize", 48);
            set_reg_dw(HKLM, &p_tv1, "QueryType", 2);
            set_reg_dw(HKLM, &p_tv1, "HideFileNames", 1);
            set_reg_dw(HKLM, &p_tv1, "DateCategorizerInfo", 2); // maps 2 -> 8
            set_reg_str(HKLM, &p_tv1, "GroupBy", "System.DateModified");
            set_reg_dw(HKLM, &p_tv1, "GroupAscending", 0);
            set_reg_str(HKLM, &p_tv1, "PrimaryProperty", "System.ItemNameDisplay");
            set_reg_dw(HKLM, &p_tv1, "PrimarySettings", 7);
            set_reg_str(
                HKLM,
                &p_tv1,
                "ColumnList",
                "prop:0(34)System.ItemNameDisplay;0System.DateModified;1System.Size",
            );
            set_reg_str(
                HKLM,
                &p_tv1,
                "SortByList",
                "prop:-System.DateModified;+System.ItemNameDisplay",
            );

            let p_tv2 = format!(r"{}\TopViews\{}", p_key, tv2_str);
            set_reg_str(HKLM, &p_tv2, "Name", "ParentViewTwo");
            set_reg_dw(HKLM, &p_tv2, "Order", 10);
            set_reg_dw(HKLM, &p_tv2, "LogicalViewMode", 3);
            set_reg_dw(HKLM, &p_tv2, "IconSize", 16);
            set_reg_str(HKLM, &p_tv2, "StackBy", "System.ItemTypeText");

            // Child with OverrideParentTopViews = 1:
            // - inherits Theme, LayoutType, PerceivedType, HelpTopic, Class from Parent
            // - overrides TV_TWO with a new name & view mode
            // - deletes TV_ONE via an empty override subkey (no Name)
            set_reg_str(HKLM, &c_ovr_key, "Parent", &p_str);
            set_reg_str(HKLM, &c_ovr_key, "CanonicalName", "Views226.ChildOverride");
            let c_ovr_tvs = format!(r"{}\TopViews", c_ovr_key);
            set_reg_dw(HKLM, &c_ovr_tvs, "OverrideParentTopViews", 1);
            let c_ovr_tv2 = format!(r"{}\{}", c_ovr_tvs, tv2_str);
            set_reg_str(HKLM, &c_ovr_tv2, "Name", "ChildOverriddenTwo");
            set_reg_dw(HKLM, &c_ovr_tv2, "LogicalViewMode", 4);
            let c_ovr_tv1 = format!(r"{}\{}", c_ovr_tvs, tv1_str);
            let _empty_delete = OwnedRegKey::create(HKLM, &c_ovr_tv1, KEY_WRITE).unwrap();

            // Child with OverrideParentTopViews = 0 (default): replaces TopViews completely.
            set_reg_str(HKLM, &c_rep_key, "Parent", &p_str);
            set_reg_str(HKLM, &c_rep_key, "CanonicalName", "Views226.ChildReplace");
            let c_rep_tv3 = format!(r"{}\TopViews\{}", c_rep_key, tv3_str);
            set_reg_str(HKLM, &c_rep_tv3, "Name", "ChildOnlyThree");
            set_reg_dw(HKLM, &c_rep_tv3, "LogicalViewMode", 2);
            set_reg_str(HKLM, &c_rep_tv3, "ChildViewID", &tv2_str);
        }
    }

    #[test]
    fn folder_type_description_inheritance_overrides_and_invalidation() {
        let mut cleanup = RegCleanup::new();
        setup_fixture(&mut cleanup);

        unsafe {
            // #823 returns same COM identity while cached.
            let mut ftd1: *mut c_void = null_mut();
            let mut ftd2: *mut c_void = null_mut();
            assert_eq!(
                sh_get_folder_type_description(&FT_PARENT, &IID_IFOLDER_TYPE_DESCRIPTION, &mut ftd1),
                S_OK
            );
            assert_eq!(
                sh_get_folder_type_description(&FT_PARENT, &IID_IFOLDER_TYPE_DESCRIPTION, &mut ftd2),
                S_OK
            );
            assert_eq!(ftd1, ftd2);
            assert_eq!(com_call_release(ftd2), 1);

            // Verify all metadata getters on Parent.
            let mut parent_id = Guid::ZERO;
            assert_eq!(ftd_get_parent_folder_type(ftd1, &mut parent_id), E_FAIL);
            assert_eq!(parent_id, FOLDERTYPEID_INVALID);

            let mod_w = to_wide_z("sEaRcH");
            let mut mod_id = Guid::ZERO;
            assert_eq!(ftd_get_modified_folder_type(ftd1, mod_w.as_ptr(), &mut mod_id), S_OK);
            assert_eq!(mod_id, FT_MODIFIED);
            let miss_w = to_wide_z("Missing");
            assert_eq!(ftd_get_modified_folder_type(ftd1, miss_w.as_ptr(), &mut mod_id), E_FAIL);
            assert_eq!(mod_id, FOLDERTYPEID_INVALID);

            let mut cmdp: *mut c_void = null_mut();
            assert_eq!(ftd_get_explorer_command_provider(ftd1, &mut cmdp), S_OK);
            assert!(!cmdp.is_null());
            let q_cmdp = com_qi(cmdp, &IID_IEXPLORER_COMMAND_PROVIDER).expect("IExplorerCommandProvider");
            com_call_release(q_cmdp);
            com_call_release(cmdp);

            let mut raw_s: LPWSTR = null_mut();
            assert_eq!(ftd_get_canonical_name(ftd1, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "Views226.Parent");

            let mut pt = 0i32;
            assert_eq!(ftd_get_perceived_type(ftd1, &mut pt), S_OK);
            assert_eq!(pt, 3);

            assert_eq!(ftd_get_theme(ftd1, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "Views226Theme");

            let mut layout = 0u32;
            assert_eq!(ftd_get_layout(ftd1, &mut layout), S_OK);
            assert_eq!(layout, 2);

            assert_eq!(ftd_get_class(ftd1, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "Views226Class");

            assert_eq!(ftd_get_help_topic(ftd1, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "mshelp://views226");

            let mut tvp = 99u32;
            assert_eq!(ftd_get_top_view_persistence(ftd1, &mut tvp), S_OK);
            assert_eq!(tvp, 1);

            let mut vsp = 99u32;
            assert_eq!(ftd_get_view_settings_persistence(ftd1, &mut vsp), S_OK);
            assert_eq!(vsp, 2);

            let mut mode = 99u32;
            assert_eq!(ftd_get_folder_type_mode(ftd1, &mut mode), S_OK);
            assert_eq!(mode, 4);

            let mut mr_list: *mut c_void = null_mut();
            assert_eq!(
                ftd_get_most_relevant_property_list(ftd1, &IID_IPROPERTY_DESCRIPTION_LIST, &mut mr_list),
                S_OK
            );
            let mut mr_cnt = 0u32;
            assert_eq!(
                com_call_slot_raw(mr_list, 3, &[&mut mr_cnt as *mut u32 as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(mr_cnt, 2);
            com_call_release(mr_list);

            // TopViews sorted by Order ascending: TV_TWO (10) then TV_ONE (20).
            let mut tv_cnt = 0u32;
            assert_eq!(ftd_get_top_view_count(ftd1, &mut tv_cnt), S_OK);
            assert_eq!(tv_cnt, 2);

            let mut def_id = Guid::ZERO;
            assert_eq!(ftd_get_default_top_view_id(ftd1, &mut def_id), S_OK);
            assert_eq!(def_id, TV_TWO);

            // SetDefaultTopViewID writes HKCU and updates GetDefaultTopViewID.
            assert_eq!(ftd_set_default_top_view_id(ftd1, &TV_ONE), S_OK);
            assert_eq!(ftd_get_default_top_view_id(ftd1, &mut def_id), S_OK);
            assert_eq!(def_id, TV_ONE);

            // Child with OverrideParentTopViews = 1 inherits metadata, overrides TV_TWO, deletes TV_ONE.
            let mut ftd_ovr: *mut c_void = null_mut();
            assert_eq!(
                sh_get_folder_type_description(&FT_CHILD_OVR, &IID_IFOLDER_TYPE_DESCRIPTION, &mut ftd_ovr),
                S_OK
            );
            assert_eq!(ftd_get_parent_folder_type(ftd_ovr, &mut parent_id), S_OK);
            assert_eq!(parent_id, FT_PARENT);
            assert_eq!(ftd_get_theme(ftd_ovr, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "Views226Theme");
            // Modifiers are NOT inherited from Parent.
            assert_eq!(ftd_get_modified_folder_type(ftd_ovr, mod_w.as_ptr(), &mut mod_id), E_FAIL);
            assert_eq!(ftd_get_top_view_count(ftd_ovr, &mut tv_cnt), S_OK);
            assert_eq!(tv_cnt, 1);
            let mut tv_ovr: *mut c_void = null_mut();
            assert_eq!(
                ftd_get_top_view_by_id(ftd_ovr, &TV_ONE, &IID_ITOP_VIEW_DESCRIPTION, &mut tv_ovr),
                HRESULT_FILE_NOT_FOUND
            );
            assert_eq!(
                ftd_get_top_view_at(ftd_ovr, 0, &IID_ITOP_VIEW_DESCRIPTION, &mut tv_ovr),
                S_OK
            );
            assert_eq!(tvd_get_top_view_name(tv_ovr, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "ChildOverriddenTwo");
            assert_eq!(tvd_get_persistence_bag_name(tv_ovr, &mut raw_s), S_OK);
            assert_eq!(
                take_cotask_str(raw_s),
                format!(r"{}\{}", format_guid_braced(&FT_PARENT), format_guid_braced(&TV_TWO))
            );
            com_call_release(tv_ovr);

            // IObjectWithCachedState::InvalidateCachedState reloads modified Theme from registry.
            let p_key = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, format_guid_braced(&FT_PARENT));
            set_reg_str(HKLM, &p_key, "Theme", "UpdatedTheme226");
            let cached_iface = com_qi(ftd_ovr, &IID_IOBJECT_WITH_CACHED_STATE).expect("IObjectWithCachedState");
            assert_eq!(ftd_invalidate_cached_state(cached_iface), S_OK);
            com_call_release(cached_iface);
            assert_eq!(ftd_get_theme(ftd_ovr, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "UpdatedTheme226");
            assert_eq!(ftd_get_theme(ftd1, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "UpdatedTheme226");

            // Child with OverrideParentTopViews = 0 replaces TopViews with TV_THREE only.
            let mut ftd_rep: *mut c_void = null_mut();
            assert_eq!(
                sh_get_folder_type_description(&FT_CHILD_REP, &IID_IFOLDER_TYPE_DESCRIPTION, &mut ftd_rep),
                S_OK
            );
            assert_eq!(ftd_get_top_view_count(ftd_rep, &mut tv_cnt), S_OK);
            assert_eq!(tv_cnt, 1);
            assert_eq!(ftd_get_default_top_view_id(ftd_rep, &mut def_id), S_OK);
            assert_eq!(def_id, TV_THREE);

            assert_eq!(com_call_release(ftd_rep), 0);
            assert_eq!(com_call_release(ftd_ovr), 0);
            assert_eq!(com_call_release(ftd1), 0);
        }
    }

    #[test]
    fn top_view_description_getters_setters_categorizer_and_clear_settings() {
        let mut cleanup = RegCleanup::new();
        setup_fixture(&mut cleanup);

        unsafe {
            let tvk1 = TopViewKey {
                ftid: FT_PARENT,
                tvid: TV_ONE,
            };
            let mut tv1: *mut c_void = null_mut();
            assert_eq!(
                sh_get_top_view_description(&tvk1, &IID_ITOP_VIEW_DESCRIPTION, &mut tv1),
                S_OK
            );

            // IViewDescription QI shares identity with ITopViewDescription.
            let ivd = com_qi(tv1, &IID_IVIEW_DESCRIPTION).expect("IViewDescription");
            assert_eq!(ivd, tv1);
            com_call_release(ivd);

            let mut raw_s: LPWSTR = null_mut();
            assert_eq!(tvd_get_top_view_name(tv1, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "ParentViewOne");

            let mut got_tvid = Guid::ZERO;
            let mut got_ftid = Guid::ZERO;
            assert_eq!(tvd_get_top_view_id(tv1, &mut got_tvid), S_OK);
            assert_eq!(tvd_get_folder_type(tv1, &mut got_ftid), S_OK);
            assert_eq!((got_tvid, got_ftid), (TV_ONE, FT_PARENT));

            let mut ver = 0u32;
            let mut vm = 0u32;
            let mut icon = 0u32;
            let mut qtype = 0u32;
            let mut state = 99u32;
            let mut mask = 0u32;
            let mut flags = 0u32;
            assert_eq!(tvd_get_top_view_version(tv1, &mut ver), S_OK);
            assert_eq!(tvd_get_view_mode(tv1, &mut vm), S_OK);
            assert_eq!(tvd_get_icon_size(tv1, &mut icon), S_OK);
            assert_eq!(tvd_get_query_type(tv1, &mut qtype), S_OK);
            assert_eq!(tvd_get_top_view_state(tv1, &mut state), S_OK);
            assert_eq!(tvd_get_folder_flags(tv1, &mut mask, &mut flags), S_OK);
            assert_eq!((ver, vm, icon, qtype, state), (5, 1, 48, 2, 0));
            assert_eq!((mask, flags), (FWF_HIDEFILENAMES, FWF_HIDEFILENAMES));

            // GroupBy, PrimaryProperty, PrimarySettings, ColumnList, SortByList.
            let mut pk = PropertyKey::NULL;
            let mut asc = 99;
            assert_eq!(tvd_get_group_by_property(tv1, &mut pk, &mut asc), S_OK);
            assert!(!pk.is_null());
            assert_eq!(asc, 0);

            let mut prim = PropertyKey::NULL;
            let mut pset = 0u32;
            assert_eq!(tvd_get_primary_property(tv1, &mut prim), S_OK);
            assert!(!prim.is_null());
            assert_eq!(tvd_get_primary_settings(tv1, &mut pset), S_OK);
            assert_eq!(pset, 7);

            let mut cols_pdl: *mut c_void = null_mut();
            assert_eq!(
                tvd_get_column_property_list(tv1, &IID_IPROPERTY_DESCRIPTION_LIST, &mut cols_pdl),
                S_OK
            );
            let mut col_cnt = 0u32;
            assert_eq!(
                com_call_slot_raw(cols_pdl, 3, &[&mut col_cnt as *mut u32 as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(col_cnt, 3);
            com_call_release(cols_pdl);

            let mut sorts = [SortColumn::default(); 4];
            let mut sort_cnt = 0u32;
            assert_eq!(tvd_get_sort_columns(tv1, sorts.as_mut_ptr(), 4, &mut sort_cnt), S_OK);
            assert_eq!(sort_cnt, 2);
            assert_eq!(sorts[0].direction, -1);
            assert_eq!(sorts[1].direction, 1);

            // E_NOTIMPL slots match retail 0x339440.
            assert_eq!(tvd_not_impl_1(tv1, 0), E_NOTIMPL);
            assert_eq!(tvd_not_impl_2(tv1, 0, 0), E_NOTIMPL);

            // GetCategorizerData delegates to super::date226::create_date_group_description:
            // DateCategorizerInfo == 2 maps to 8, and round-trips IPersistStream.
            let mut dgd: *mut c_void = null_mut();
            assert_eq!(tvd_get_categorizer_data(tv1, &IID_IDATE_GROUPING_DESCRIPTION, &mut dgd), S_OK);
            let mut unit = 0u32;
            let mut ft_s = 1u64;
            let mut ft_e = 1u64;
            assert_eq!(
                com_call_slot_raw(
                    dgd,
                    3,
                    &[
                        &mut unit as *mut u32 as u64,
                        &mut ft_s as *mut u64 as u64,
                        &mut ft_e as *mut u64 as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((unit, ft_s, ft_e), (8, 0, 0));
            let new_s = 0x1122_3344_5566_7788u64;
            let new_e = 0x8877_6655_4433_2211u64;
            assert_eq!(
                com_call_slot_raw(
                    dgd,
                    4,
                    &[4u64, &new_s as *const u64 as u64, &new_e as *const u64 as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(
                    dgd,
                    3,
                    &[
                        &mut unit as *mut u32 as u64,
                        &mut ft_s as *mut u64 as u64,
                        &mut ft_e as *mut u64 as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((unit, ft_s, ft_e), (4, new_s, new_e));
            // IPersistStream Save + Load round-trip via mock memory stream.
            let ps = com_qi(dgd, &IID_IPERSIST_STREAM).expect("IPersistStream");
            let mem_stm_vtbl = Box::into_raw(Box::new([
                mock_stm_qi as *const () as usize,
                com_add_ref::<MockStream> as *const () as usize,
                com_release::<MockStream> as *const () as usize,
                mock_stm_read as *const () as usize,
                mock_stm_write as *const () as usize,
            ]));
            crate::com::register_vtable_ptrs(&*mem_stm_vtbl);
            let stm = ComObj::new(
                mem_stm_vtbl.cast(),
                MockStream {
                    data: Mutex::new((Vec::new(), 0)),
                    tamper_read_after_first: AtomicBool::new(false),
                    vtbl_ptr: mem_stm_vtbl,
                },
            );
            assert_eq!(
                com_call_slot_raw(ps, 6, &[stm as usize as u64, 1u64]).unwrap() as HRESULT,
                S_OK
            );
            let zero_ft = 0u64;
            assert_eq!(
                com_call_slot_raw(
                    dgd,
                    4,
                    &[1u64, &zero_ft as *const u64 as u64, &zero_ft as *const u64 as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(ps, 5, &[stm as usize as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(
                    dgd,
                    3,
                    &[
                        &mut unit as *mut u32 as u64,
                        &mut ft_s as *mut u64 as u64,
                        &mut ft_e as *mut u64 as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!((unit, ft_s, ft_e), (4, new_s, new_e));
            // Mid-read vtable tampering on IPersistStream::Load fails with E_POINTER.
            ComObj::inner(stm).data.lock().unwrap().1 = 0;
            ComObj::inner(stm).tamper_read_after_first.store(true, Ordering::Relaxed);
            assert_eq!(
                com_call_slot_raw(ps, 5, &[stm as usize as u64]).unwrap() as HRESULT,
                E_POINTER
            );
            com_release(stm);
            drop(Box::from_raw(mem_stm_vtbl));
            com_call_release(ps);
            com_call_release(dgd);

            // SetTopViewVersion writes back WITHOUT setting top_view_state = 1.
            assert_eq!(tvd_set_top_view_version(tv1, 9), S_OK);
            assert_eq!(tvd_get_top_view_state(tv1, &mut state), S_OK);
            assert_eq!(state, 0);

            // SetColumnPropertyList positive round-trip.
            let mut new_cols_pdl: *mut c_void = null_mut();
            assert_eq!(
                create_prop_desc_list_from_string(
                    "prop:0System.ItemNameDisplay;1System.Size",
                    &IID_IPROPERTY_DESCRIPTION_LIST,
                    &mut new_cols_pdl,
                ),
                S_OK
            );
            assert_eq!(tvd_set_column_property_list(tv1, new_cols_pdl), S_OK);
            com_call_release(new_cols_pdl);

            // SetViewMode / SetIconSize / SetFolderFlags / SetStackByProperty / SetGroupByProperty / SetSortColumns persist to HKCU.
            assert_eq!(tvd_set_view_mode(tv1, 4), S_OK);
            assert_eq!(tvd_set_icon_size(tv1, 96), S_OK);
            assert_eq!(tvd_set_folder_flags(tv1, FWF_HIDEFILENAMES, 0), S_OK);
            let pkey_size = pkey_from_name("System.Size").expect("System.Size");
            let pkey_name = pkey_from_name("System.ItemNameDisplay").expect("System.ItemNameDisplay");
            assert_eq!(tvd_set_stack_by_property(tv1, &pkey_size), S_OK);
            let mut chk_pk = PropertyKey::NULL;
            // Setting StackBy clears GroupBy and updates PrimaryProperty.
            assert_eq!(tvd_get_group_by_property(tv1, &mut chk_pk, &mut asc), E_FAIL);
            assert_eq!(tvd_get_primary_property(tv1, &mut chk_pk), S_OK);
            assert_eq!(chk_pk, pkey_size);
            // Setting GroupBy clears StackBy and updates PrimaryProperty.
            assert_eq!(tvd_set_group_by_property(tv1, &pkey_name, 1), S_OK);
            assert_eq!(tvd_get_stack_by_property(tv1, &mut chk_pk), E_FAIL);
            assert_eq!(tvd_get_group_by_property(tv1, &mut chk_pk, &mut asc), S_OK);
            assert_eq!((chk_pk, asc), (pkey_name, 1));
            assert_eq!(tvd_get_primary_property(tv1, &mut chk_pk), S_OK);
            assert_eq!(chk_pk, pkey_name);
            let new_sorts = [SortColumn {
                propkey: pkey_size,
                direction: -1,
            }];
            assert_eq!(tvd_set_sort_columns(tv1, new_sorts.as_ptr(), 1), S_OK);

            // Re-fetch TV_ONE fresh and verify HKCU persistence + top_view_state == 1.
            com_call_release(tv1);
            let mut tv1_reloaded: *mut c_void = null_mut();
            assert_eq!(
                sh_get_top_view_description(&tvk1, &IID_ITOP_VIEW_DESCRIPTION, &mut tv1_reloaded),
                S_OK
            );
            assert_eq!(tvd_get_top_view_state(tv1_reloaded, &mut state), S_OK);
            assert_eq!(tvd_get_view_mode(tv1_reloaded, &mut vm), S_OK);
            assert_eq!(tvd_get_icon_size(tv1_reloaded, &mut icon), S_OK);
            assert_eq!(tvd_get_top_view_version(tv1_reloaded, &mut ver), S_OK);
            assert_eq!(tvd_get_folder_flags(tv1_reloaded, &mut mask, &mut flags), S_OK);
            assert_eq!((state, vm, icon, ver, flags), (1, 4, 96, 9, 0));
            // StackBy cleared in HKCU when GroupBy superseded it.
            assert_eq!(tvd_get_stack_by_property(tv1_reloaded, &mut chk_pk), E_FAIL);
            assert_eq!(tvd_get_group_by_property(tv1_reloaded, &mut chk_pk, &mut asc), S_OK);
            assert_eq!((chk_pk, asc), (pkey_name, 1));
            let mut reloaded_cols: *mut c_void = null_mut();
            assert_eq!(
                tvd_get_column_property_list(
                    tv1_reloaded,
                    &IID_IPROPERTY_DESCRIPTION_LIST,
                    &mut reloaded_cols,
                ),
                S_OK
            );
            col_cnt = 0;
            assert_eq!(
                com_call_slot_raw(reloaded_cols, 3, &[&mut col_cnt as *mut u32 as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(col_cnt, 2);
            com_call_release(reloaded_cols);

            // ClearUserSettings removes HKCU override and restores HKLM defaults on reload.
            let user_iface = com_qi(tv1_reloaded, &IID_IOBJECT_WITH_USER_SETTINGS).expect("IObjectWithUserSettings");
            assert_eq!(tvd_clear_user_settings(user_iface), S_OK);
            com_call_release(user_iface);
            com_call_release(tv1_reloaded);

            let mut tv1_restored: *mut c_void = null_mut();
            assert_eq!(
                sh_get_top_view_description(&tvk1, &IID_ITOP_VIEW_DESCRIPTION, &mut tv1_restored),
                S_OK
            );
            assert_eq!(tvd_get_top_view_state(tv1_restored, &mut state), S_OK);
            assert_eq!(tvd_get_view_mode(tv1_restored, &mut vm), S_OK);
            assert_eq!((state, vm), (0, 1));
            com_call_release(tv1_restored);

            // Dynamic GetChildTopViewID fallback on stacked TV_TWO finds differently-stacked TV_ONE.
            let tvk2 = TopViewKey {
                ftid: FT_PARENT,
                tvid: TV_TWO,
            };
            let mut tv2: *mut c_void = null_mut();
            assert_eq!(
                sh_get_top_view_description(&tvk2, &IID_ITOP_VIEW_DESCRIPTION, &mut tv2),
                S_OK
            );
            let mut child_id = Guid::ZERO;
            assert_eq!(tvd_get_child_top_view_id(tv2, &mut child_id), S_OK);
            assert_eq!(child_id, TV_ONE);
            com_call_release(tv2);
        }
    }

    struct MockStream {
        data: Mutex<(Vec<u8>, usize)>,
        tamper_read_after_first: AtomicBool,
        vtbl_ptr: *mut [usize; 5],
    }

    unsafe extern "win64" fn mock_stm_qi(
        this: *mut ComObj<MockStream>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IStream])
    }

    unsafe extern "win64" fn mock_stm_read(
        this: *mut ComObj<MockStream>,
        pv: *mut u8,
        cb: u32,
        pcb_read: *mut u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        let mut g = inner.data.lock().unwrap();
        let avail = g.0.len().saturating_sub(g.1);
        let take = (cb as usize).min(avail);
        if take > 0 {
            std::ptr::copy_nonoverlapping(g.0.as_ptr().add(g.1), pv, take);
            g.1 += take;
        }
        if !pcb_read.is_null() {
            pcb_read.write_unaligned(take as u32);
        }
        if inner.tamper_read_after_first.swap(false, Ordering::Relaxed) {
            (*inner.vtbl_ptr)[3] = 0x1000usize;
        }
        S_OK
    }

    unsafe extern "win64" fn mock_stm_write(
        this: *mut ComObj<MockStream>,
        pv: *const u8,
        cb: u32,
        pcb_written: *mut u32,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        let mut g = inner.data.lock().unwrap();
        let slice = std::slice::from_raw_parts(pv, cb as usize);
        g.0.extend_from_slice(slice);
        if !pcb_written.is_null() {
            pcb_written.write_unaligned(cb);
        }
        S_OK
    }

    struct MockBadPdl {
        tamper_after_first: AtomicBool,
        calls: AtomicU32,
        vtbl_ptr: *mut [usize; 5],
    }

    unsafe extern "win64" fn mock_pdl_qi(
        this: *mut ComObj<MockBadPdl>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IPROPERTY_DESCRIPTION_LIST])
    }

    unsafe extern "win64" fn mock_pdl_get_count(
        _this: *mut ComObj<MockBadPdl>,
        pc: *mut u32,
    ) -> HRESULT {
        pc.write_unaligned(2);
        S_OK
    }

    unsafe extern "win64" fn mock_pdl_get_at(
        this: *mut ComObj<MockBadPdl>,
        idx: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        let n = inner.calls.fetch_add(1, Ordering::Relaxed);
        if n == 0 && inner.tamper_after_first.load(Ordering::Relaxed) {
            // Corrupt slot 4 (GetAt) with a non-executable address for iteration 1.
            (*inner.vtbl_ptr)[4] = 0x1000usize;
        }
        let mut list: *mut c_void = null_mut();
        let hr = create_prop_desc_list_from_string(
            "prop:System.ItemNameDisplay;System.Size",
            &IID_IPROPERTY_DESCRIPTION_LIST,
            &mut list,
        );
        if hr < 0 {
            return hr;
        }
        let res = com_call_slot_raw(
            list,
            4,
            &[u64::from(idx), riid as *const Guid as u64, ppv as u64],
        )
        .unwrap() as HRESULT;
        com_call_release(list);
        res
    }

    #[test]
    fn negative_guards_unaligned_cycles_and_callback_tampering() {
        let mut cleanup = RegCleanup::new();
        setup_fixture(&mut cleanup);

        // Parent cycle fixture: FT_CYCLE_A -> FT_CYCLE_B -> FT_CYCLE_A.
        let ca = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, format_guid_braced(&FT_CYCLE_A));
        let cb = format!(r"{}\{}", FOLDER_TYPES_SUBKEY, format_guid_braced(&FT_CYCLE_B));
        cleanup.track(HKLM, ca.clone());
        cleanup.track(HKLM, cb.clone());

        unsafe {
            set_reg_str(HKLM, &ca, "Parent", &format_guid_braced(&FT_CYCLE_B));
            set_reg_str(HKLM, &ca, "CanonicalName", "CycleA");
            set_reg_str(HKLM, &cb, "Parent", &format_guid_braced(&FT_CYCLE_A));
            set_reg_str(HKLM, &cb, "CanonicalName", "CycleB");

            // Null / bad pointers.
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(sh_get_folder_type_description(&FT_PARENT, &IID_IFOLDER_TYPE_DESCRIPTION, null_mut()), E_POINTER);
            assert_eq!(sh_get_folder_type_description(null(), &IID_IFOLDER_TYPE_DESCRIPTION, &mut out), E_POINTER);
            assert!(out.is_null());
            out = 0x1234usize as *mut c_void;
            assert_eq!(sh_get_folder_type_description(&FT_PARENT, null(), &mut out), E_POINTER);
            assert!(out.is_null());
            out = 0x1234usize as *mut c_void;
            assert_eq!(sh_get_folder_type_description(&FT_PARENT, &IID_BOGUS, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            assert_eq!(sh_get_top_view_description(null(), &IID_ITOP_VIEW_DESCRIPTION, &mut out), E_POINTER);
            let tvk_miss = TopViewKey {
                ftid: FT_PARENT,
                tvid: TV_MISSING,
            };
            assert_eq!(
                sh_get_top_view_description(&tvk_miss, &IID_ITOP_VIEW_DESCRIPTION, &mut out),
                HRESULT_FILE_NOT_FOUND
            );
            let tvk_no_ft = TopViewKey {
                ftid: FT_MISSING,
                tvid: TV_ONE,
            };
            assert_eq!(
                sh_get_top_view_description(&tvk_no_ft, &IID_ITOP_VIEW_DESCRIPTION, &mut out),
                HRESULT_FILE_NOT_FOUND
            );

            // Unaligned inputs & outputs + PAGE_NOACCESS guard.
            let guard = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!guard.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(guard.cast::<u8>().add(PAGE_STRIDE).cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                0
            );
            let boundary = guard.cast::<u8>().add(PAGE_STRIDE);
            // Output pointer straddling PAGE_NOACCESS is rejected.
            assert_eq!(
                sh_get_folder_type_description(
                    &FT_PARENT,
                    &IID_IFOLDER_TYPE_DESCRIPTION,
                    boundary.sub(4).cast(),
                ),
                E_POINTER
            );
            // Unaligned valid TopViewKey + output inside writable page succeeds.
            let mut raw_tvk = [0x5Au8; 34];
            raw_tvk.as_mut_ptr().add(1).cast::<TopViewKey>().write_unaligned(TopViewKey {
                ftid: FT_PARENT,
                tvid: TV_ONE,
            });
            let mut raw_out = [0xA5u8; 10];
            assert_eq!(
                sh_get_top_view_description(
                    raw_tvk.as_ptr().add(1).cast(),
                    &IID_ITOP_VIEW_DESCRIPTION,
                    raw_out.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[9]), (0xA5, 0xA5));
            let tv_unaligned = raw_out.as_ptr().add(1).cast::<*mut c_void>().read_unaligned();
            assert!(!tv_unaligned.is_null());

            // Mid-loop vtable tampering in SetColumnPropertyList is rejected with E_POINTER.
            let mut_vtbl = Box::into_raw(Box::new([
                mock_pdl_qi as *const () as usize,
                com_add_ref::<MockBadPdl> as *const () as usize,
                com_release::<MockBadPdl> as *const () as usize,
                mock_pdl_get_count as *const () as usize,
                mock_pdl_get_at as *const () as usize,
            ]));
            crate::com::register_vtable_ptrs(&*mut_vtbl);
            let mock_pdl = ComObj::new(
                mut_vtbl.cast(),
                MockBadPdl {
                    tamper_after_first: AtomicBool::new(true),
                    calls: AtomicU32::new(0),
                    vtbl_ptr: mut_vtbl,
                },
            );
            assert_eq!(tvd_set_column_property_list(tv_unaligned, mock_pdl.cast()), E_POINTER);
            com_release(mock_pdl);
            drop(Box::from_raw(mut_vtbl));
            com_call_release(tv_unaligned);

            // Cycle in Parent terminates cleanly (bounded hops) instead of infinite recursion.
            let mut ftd_cyc: *mut c_void = null_mut();
            assert_eq!(
                sh_get_folder_type_description(&FT_CYCLE_A, &IID_IFOLDER_TYPE_DESCRIPTION, &mut ftd_cyc),
                S_OK
            );
            let mut raw_s: LPWSTR = null_mut();
            assert_eq!(ftd_get_canonical_name(ftd_cyc, &mut raw_s), S_OK);
            assert_eq!(take_cotask_str(raw_s), "CycleA");
            assert_eq!(ftd_get_class(ftd_cyc, &mut raw_s), E_NOTIMPL);
            assert_eq!(ftd_get_help_topic(ftd_cyc, &mut raw_s), E_NOTIMPL);
            com_call_release(ftd_cyc);

            VirtualFree(guard, 0, MEM_RELEASE);

            // Forged COM `this` pointers must be rejected across all private COM entrypoints.
            let mut fake_obj = [0usize; 3];
            let fake_ptr = fake_obj.as_mut_ptr().cast::<c_void>();
            let mut fake_out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(tvd_main_add_ref(fake_ptr), 0);
            assert_eq!(tvd_main_release(fake_ptr), 0);
            assert_eq!(tvd_main_qi(fake_ptr, &IID_IUnknown, &mut fake_out), E_INVALIDARG);
            assert!(fake_out.is_null());
            assert_eq!(tvd_not_impl_1(fake_ptr, 0), E_INVALIDARG);
            assert_eq!(ftd_main_add_ref(fake_ptr), 0);
            assert_eq!(ftd_main_release(fake_ptr), 0);
            assert_eq!(ftd_main_qi(fake_ptr, &IID_IUnknown, &mut fake_out), E_INVALIDARG);
            assert!(fake_out.is_null());

            // Output pointers aliasing live private COM headers are rejected without clobbering.
            let mut ftd_live: *mut c_void = null_mut();
            let mut tv_live: *mut c_void = null_mut();
            let tvk_live = TopViewKey {
                ftid: FT_PARENT,
                tvid: TV_ONE,
            };
            assert_eq!(
                sh_get_folder_type_description(&FT_PARENT, &IID_IFOLDER_TYPE_DESCRIPTION, &mut ftd_live),
                S_OK
            );
            assert_eq!(
                sh_get_top_view_description(&tvk_live, &IID_ITOP_VIEW_DESCRIPTION, &mut tv_live),
                S_OK
            );
            assert_eq!(
                sh_get_folder_type_description(&FT_PARENT, &IID_IFOLDER_TYPE_DESCRIPTION, ftd_live.cast()),
                E_POINTER
            );
            assert_eq!(tvd_get_top_view_id(tv_live, tv_live.cast()), E_POINTER);
            assert_eq!(ftd_get_parent_folder_type(ftd_live, ftd_live.cast()), E_POINTER);

            // riid == ppv aliasing on QI snapshots IID before writing the output interface pointer.
            let mut alias_buf = IID_IOBJECT_WITH_CACHED_STATE;
            let alias_ptr = &mut alias_buf as *mut Guid;
            assert_eq!(
                ftd_main_qi(ftd_live, alias_ptr.cast_const(), alias_ptr.cast()),
                S_OK
            );
            let aliased_cached = alias_ptr.cast::<*mut c_void>().read_unaligned();
            assert!(!aliased_cached.is_null());
            com_call_release(aliased_cached);

            let mut tv_alias_buf = IID_IVIEW_DESCRIPTION;
            let tv_alias_ptr = &mut tv_alias_buf as *mut Guid;
            assert_eq!(
                tvd_main_qi(tv_live, tv_alias_ptr.cast_const(), tv_alias_ptr.cast()),
                S_OK
            );
            let aliased_ivd = tv_alias_ptr.cast::<*mut c_void>().read_unaligned();
            assert_eq!(aliased_ivd, tv_live);
            com_call_release(aliased_ivd);

            // Tampering a live COM header is detected; cache evicts tampered entry cleanly.
            let orig_ftd_vtbl = ftd_live.cast::<usize>().read_unaligned();
            ftd_live.cast::<usize>().write_unaligned(0x1000usize);
            assert_eq!(ftd_main_add_ref(ftd_live), 0);
            assert_eq!(ftd_main_qi(ftd_live, &IID_IUnknown, &mut fake_out), E_INVALIDARG);
            let mut ftd_fresh: *mut c_void = null_mut();
            assert_eq!(
                sh_get_folder_type_description(&FT_PARENT, &IID_IFOLDER_TYPE_DESCRIPTION, &mut ftd_fresh),
                S_OK
            );
            assert_ne!(ftd_fresh, ftd_live);
            // Restore original vtable pointer; release ftd_live before tv_live so ftd_live
            // drops its cached TopViewEntry ref on tv_live first.
            ftd_live.cast::<usize>().write_unaligned(orig_ftd_vtbl);
            assert_eq!(com_call_release(ftd_fresh), 0);
            assert_eq!(com_call_release(ftd_live), 0);
            assert_eq!(com_call_release(tv_live), 0);

            // Bounded private ownership tables and weak cache must have zero leaked entries.
            assert!(!FTDS.contains(ftd_live as usize));
            assert!(!FTDS.contains(ftd_fresh as usize));
            assert!(!FTDS.contains(ftd_cyc as usize));
            assert!(!TVDS.contains(tv_live as usize));
            assert!(!TVDS.contains(tv_unaligned as usize));
            assert!(ftd_cache().lock().unwrap().is_empty());
        }
    }

    #[test]
    fn ordinal_only_visibility_for_823_and_851() {
        for (ord, hidden_name) in [
            (823u16, "SHGetFolderTypeDescription"),
            (851u16, "SHGetTopViewDescription"),
        ] {
            let ptr = crate::lookup_ordinal("windows.storage.dll", ord)
                .unwrap_or_else(|| panic!("missing windows.storage.dll!#{ord}"));
            assert!(
                !crate::is_wine_stub(ptr),
                "windows.storage.dll!#{ord} should resolve to native provider"
            );
            assert_eq!(crate::lookup("windows.storage.dll", hidden_name), None);
            assert_eq!(crate::lookup("windows.storage.dll", &format!("#{ord}")), None);
        }
    }
}
