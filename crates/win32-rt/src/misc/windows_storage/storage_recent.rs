//! Verified `windows.storage.dll` RecentDocs / FrequentPlaces exports:
//! - `STORAGE_AddItemToRecentDocs` (Win11 `#534`, RVA `0x334820` -> `0x18028094c` -> `0x1802809b8`)
//! - `STORAGE_AddNewFolderToFrequentPlaces` (Win11 `#535`, RVA `0x51e9c0` -> `0x18050499c`)
//! - `STORAGE_SHAddToRecentDocsEx` (Win11 `#556`, RVA `0x51eaa0` -> `0x1802803fc`, link extractor `0x180280eec`)
//!
//! # Static ABI & behavior evidence (retail x64 `windows.storage.dll`, `xcrun llvm-objdump -p/-d`)
//! - `STORAGE_AddItemToRecentDocs(pidl, pszPath, pszAppId, pszProcessName, fAddToRecent, dwFlags, dwOrigin, fNotify) -> void`:
//!   Rejects executable targets via `PathIsExe(pszPath)` when not in link mode, resolves
//!   `hwnd = GetShellWindow()` and `GetWindowThreadProcessId(hwnd, &shellPid)`, falls back to
//!   `GetModuleFileNameW(NULL, ...)` when `pszProcessName == NULL`, packs a 60-byte (`0x3c`)
//!   header followed by 4-byte-aligned trailing payloads (`pszPath` at `+0x3c`, optional `pidl`,
//!   `pszProcessName`, `pszAppId`, `pszArguments`, `pszTitle`, `pszDescription`,
//!   `pszIconLocation`) into `SHAllocShared`, and posts `PostMessageW(hwnd, 0x0412, hShared, shellPid)`.
//! - `STORAGE_AddNewFolderToFrequentPlaces(pidl) -> HRESULT`:
//!   Resolves `IShellItem` via `SHCreateItemFromIDList(pidl, &IID_IShellItem, &psi)` and its parent
//!   via `IShellItem::GetParent(&psiParent)`, fetches both PIDLs and `SIGDN_DESKTOPABSOLUTEPARSING`
//!   (`0x80028000`) display names, and calls `STORAGE_AddItemToRecentDocs` twice with AppID
//!   `"Microsoft.Windows.Explorer"` (`fAddToRecent=TRUE, dwFlags=0, dwOrigin=9, fNotify=FALSE` for
//!   the folder, then `dwOrigin=12, fNotify=TRUE` for its parent).
//! - `STORAGE_SHAddToRecentDocsEx(uFlags, pv, dwFlags) -> void`:
//!   When `pv == NULL`, performs a non-destructive guest MRU clear (`shell32::SHAddToRecentDocs(0, NULL)`).
//!   When `pv != NULL`, enforces `SHRestricted(REST_NORECENTDOCSHISTORY)` and dispatches `SHARD_*`
//!   kinds `1..=8` (`PIDL`, `PATHA`, `PATHW`, `APPIDINFO`, `APPIDINFOIDLIST`, `LINK`,
//!   `APPIDINFOLINK`, `SHELLITEM`). Link kinds (`6`, `7`) validate `IShellLinkW` and its
//!   `IPropertyStore` (`PKEY_AppUserModel_IsDestListSeparator` rejection, `PKEY_Link_Arguments`,
//!   `PKEY_Title`, `GetDescription`, `GetIconLocation`) and post with `fIsLink = 1` (bypassing
//!   `PathIsExe`). When no guest shell window is registered, non-link kinds fall back to the
//!   guest-local `shell32::SHAddToRecentDocs` MRU provider.
//!
//! # Documented omissions (no fake/inert success, no destructive cleanup, no external services)
//! - `STORAGE_ClearDestinationsForAllApps` (`#540`, RVA `0x51ea00` -> `0x180517588`):
//!   `HRESULT(DWORD dwFlags)` enumerates and destructively mutates/deletes (`DeleteFileW`)
//!   `<FOLDERID_Recent>\AutomaticDestinations\*.automaticDestinations-ms` and
//!   `CustomDestinations\*.customDestinations-ms`. Omitted because `win32-rt` has no Jump List
//!   destination-list store provider and avoids destructive file cleanup.
//! - `_CleanRecentDocs` (`#625`, RVA `0x506050`):
//!   `HRESULT(void)` deletes `HKCU\...\RecentDocs`, runs wildcard
//!   `SHFileOperationWithAdditionalFlags(FO_DELETE, "<FOLDERID_Recent>\\*.lnk", 0x1694)`, and
//!   requires `CoCreateInstance(CLSID_HomeFolderSettings, IID_IHomeFolderSettings)`
//!   (`{f0ae1542-f497-484b-a175-a20db09144ba}` / `{e9c5ef8d-fd41-4f72-ba87-eb03bad5817c}`) before
//!   `SHChangeNotify` and `S_OK`. Omitted due to destructive wildcard deletion and unimplemented
//!   external HomeFolder service.
//! - `STORAGE_MakeDestinationItem` (`#553`, RVA `0x51ea80` -> `0x1800b4a70`):
//!   7-arg `HRESULT(IShellItem*, IApplicationResolver*, LPCWSTR, DWORD, LPCWSTR, DWORD, LPWSTR*)`
//!   depends on undocumented `CLSID_StartMenuCacheAndAppResolver` / `IApplicationResolver`
//!   (`{660b90c8-73a9-4b58-8cae-355b7f55341b}` / `{de25675a-72de-44b4-9373-05170450c140}`),
//!   `IShellItem::BindToHandler(BHID_EnumAssocHandlers)` (unsupported by `ShellItemObj`), and
//!   `IShellItem2::Update` `"ExplicitProgid"`/`"ExplicitApplication"` bind-context injection.

use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, ComPtr, Guid, IID_IPersistIDList,
    IID_IShellItem,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::module::GetModuleFileNameW;
use crate::kernel32::process::GetCurrentProcessId;
use crate::kernel32::string::mb_to_wide;
use crate::misc::combase::interface::method as validate_com_slot;
use crate::misc::ole32::{CoTaskMemFree, PropVariantClear};
use crate::misc::shell32::{
    self, ILFree, PathIsExe, SHAddToRecentDocs, SHCreateItemFromIDList, SHGetNameFromIDList,
    SHParseDisplayName, SHRestricted,
};
use crate::misc::shlwapi::{SHAllocShared, SHFreeShared};
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::message::PostMessageW;
use crate::user32::window::{GetShellWindow, GetWindowThreadProcessId};
use crate::user32::{LPARAM, WPARAM};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const PACKET_HEADER_SIZE: usize = 0x3c;
const WM_SHELL_ADD_RECENT_DOC: u32 = 0x0412;

const REST_NORECENTDOCSHISTORY: u32 = 0x4000_0002;
const SIGDN_DESKTOPABSOLUTEPARSING: u32 = 0x8002_8000;
const SLGP_RAWPATH: u64 = 0x0004;

const MAX_RECENT_WCHARS: usize = 0x0824;
const MAX_SHORT_WCHARS: usize = 260;
const MAX_PIDL_BYTES: usize = 0x10_0000;

const FLAG_NO_NOTIFY: u32 = 0x01;
const FLAG_IS_LINK: u32 = 0x02;
const FLAG_ADD_TO_RECENT: u32 = 0x04;

const SHARD_PIDL: u32 = 1;
const SHARD_PATHA: u32 = 2;
const SHARD_PATHW: u32 = 3;
const SHARD_APPIDINFO: u32 = 4;
const SHARD_APPIDINFOIDLIST: u32 = 5;
const SHARD_LINK: u32 = 6;
const SHARD_APPIDINFOLINK: u32 = 7;
const SHARD_SHELLITEM: u32 = 8;

const EXPLORER_APP_ID: &str = "Microsoft.Windows.Explorer";
const ORIGIN_FREQUENT_FOLDER: u32 = 9;
const ORIGIN_FREQUENT_PARENT: u32 = 12;

const VT_BOOL: u16 = 11;
const VT_LPWSTR: u16 = 31;

const IID_IPERSIST_FOLDER2: Guid = guid("1ac3d9f0-175c-11d1-95be-00609797ea4f");
const IID_IPROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

const _: () = assert!(std::mem::size_of::<PropertyKey>() == 20);

const PKEY_IS_DEST_LIST_SEPARATOR: PropertyKey = PropertyKey {
    fmtid: guid("9f4c2855-9f79-4b39-a8d0-e1d42de1d5f3"),
    pid: 6,
};
const PKEY_LINK_ARGUMENTS: PropertyKey = PropertyKey {
    fmtid: guid("436f2667-14e2-4feb-b30a-146c53b5b674"),
    pid: 100,
};
const PKEY_TITLE: PropertyKey = PropertyKey {
    fmtid: guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9"),
    pid: 2,
};

struct PidlGuard(*mut u8);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ILFree(self.0) };
        }
    }
}

struct CoTaskStrGuard(LPWSTR);

impl Drop for CoTaskStrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(self.0.cast()) };
        }
    }
}

struct PropVarGuard([u8; 24]);

impl PropVarGuard {
    fn zeroed() -> Self {
        Self([0u8; 24])
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    fn vt(&self) -> u16 {
        u16::from_le_bytes([self.0[0], self.0[1]])
    }

    fn bool_val(&self) -> i16 {
        i16::from_le_bytes([self.0[8], self.0[9]])
    }

    fn pwsz_val(&self) -> LPCWSTR {
        unsafe { self.0.as_ptr().add(8).cast::<LPCWSTR>().read_unaligned() }
    }
}

impl Drop for PropVarGuard {
    fn drop(&mut self) {
        unsafe {
            PropVariantClear(self.0.as_mut_ptr());
        }
    }
}

#[inline]
fn align4(len: usize) -> Option<usize> {
    len.checked_add(3).map(|n| n & !3)
}

unsafe fn read_wide_bytes_z_checked(ptr: LPCWSTR, max_units: usize) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    let mut bytes = read_terminated_bytes::<2>(ptr as usize, max_units).ok()?;
    bytes.try_reserve_exact(2).ok()?;
    bytes.extend_from_slice(&[0, 0]);
    Some(bytes)
}

fn wide_units_z_to_le_bytes(units_z: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units_z.len() * 2);
    for &u in units_z {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn wide_buf_to_le_bytes_z(buf: &[u16]) -> Vec<u8> {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let mut out = Vec::with_capacity((end + 1) * 2);
    for &u in &buf[..end] {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

fn wide_le_bytes_z_to_units(bytes_z: &[u8]) -> Vec<u16> {
    let mut units = Vec::with_capacity(bytes_z.len() / 2);
    for pair in bytes_z.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    if units.last() != Some(&0) {
        units.push(0);
    }
    units
}

unsafe fn read_pidl_bytes_checked(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() {
        return None;
    }
    let mut off = 0usize;
    loop {
        let addr = (pidl as usize).checked_add(off)?;
        if inaccessible(addr, 2, false).is_some() {
            return None;
        }
        let cb = pidl.add(off).cast::<u16>().read_unaligned() as usize;
        if cb == 0 {
            let total = off.checked_add(2)?;
            let mut out = Vec::new();
            out.try_reserve_exact(total).ok()?;
            std::ptr::copy_nonoverlapping(pidl, out.as_mut_ptr(), total);
            out.set_len(total);
            return Some(out);
        }
        if cb < 2 || off.checked_add(cb)? > MAX_PIDL_BYTES {
            return None;
        }
        if inaccessible(addr, cb, false).is_some() {
            return None;
        }
        off += cb;
    }
}

/// Validates that `raw` has readable, executable vtable entries for `AddRef`,
/// `Release`, and every caller-requested slot, then retains a `ComPtr` so the
/// object stays alive across reentrant guest callbacks.
unsafe fn retain_checked(raw: *mut c_void, slots: &[usize]) -> Result<ComPtr, HRESULT> {
    if raw.is_null() {
        return Err(E_INVALIDARG);
    }
    validate_com_slot(raw, 1)?;
    validate_com_slot(raw, 2)?;
    for &slot in slots {
        validate_com_slot(raw, slot)?;
    }
    ComPtr::retain(raw).ok_or(E_INVALIDARG)
}

unsafe fn query_checked(obj: &ComPtr, iid: &Guid, slots: &[usize]) -> Result<ComPtr, HRESULT> {
    validate_com_slot(obj.as_ptr(), 0)?;
    let mut raw: *mut c_void = null_mut();
    let hr = com_call_qi(obj.as_ptr(), iid, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    if raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    // Validate Release before adopting so a malformed guest object cannot
    // jump to a non-executable address on drop.
    if validate_com_slot(raw, 2).is_err() {
        return Err(E_POINTER);
    }
    let owned = ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?;
    for &slot in slots {
        validate_com_slot(owned.as_ptr(), slot)?;
    }
    Ok(owned)
}

unsafe fn get_idlist_checked(obj: &ComPtr) -> Result<PidlGuard, HRESULT> {
    for iid in [&IID_IPersistIDList, &IID_IPERSIST_FOLDER2] {
        match query_checked(obj, iid, &[5]) {
            Ok(persist) => {
                let mut pidl: *mut u8 = null_mut();
                let hr = com_call_slot(persist.as_ptr(), 5, &mut pidl as *mut *mut u8 as u64, 0, 0);
                if hr < 0 {
                    return Err(hr);
                }
                if pidl.is_null() || read_pidl_bytes_checked(pidl).is_none() {
                    if !pidl.is_null() {
                        ILFree(pidl);
                    }
                    return Err(E_FAIL);
                }
                return Ok(PidlGuard(pidl));
            }
            Err(E_NOINTERFACE) => continue,
            Err(hr) => return Err(hr),
        }
    }
    Err(E_NOINTERFACE)
}

unsafe fn get_display_name_checked(item: &ComPtr) -> Result<CoTaskStrGuard, HRESULT> {
    validate_com_slot(item.as_ptr(), 5)?;
    let mut raw_name: LPWSTR = null_mut();
    let hr = com_call_slot(
        item.as_ptr(),
        5,
        SIGDN_DESKTOPABSOLUTEPARSING as u64,
        &mut raw_name as *mut LPWSTR as u64,
        0,
    );
    if hr < 0 {
        if !raw_name.is_null() {
            CoTaskMemFree(raw_name.cast());
        }
        return Err(hr);
    }
    if raw_name.is_null() {
        return Err(E_FAIL);
    }
    Ok(CoTaskStrGuard(raw_name))
}

unsafe fn get_parent_checked(item: &ComPtr) -> Result<ComPtr, HRESULT> {
    validate_com_slot(item.as_ptr(), 4)?;
    let mut raw_parent: *mut c_void = null_mut();
    let hr = com_call_slot(
        item.as_ptr(),
        4,
        &mut raw_parent as *mut *mut c_void as u64,
        0,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    if raw_parent.is_null() {
        return Err(E_FAIL);
    }
    validate_com_slot(raw_parent, 2)?;
    let parent = ComPtr::from_raw(raw_parent).ok_or(E_FAIL)?;
    validate_com_slot(parent.as_ptr(), 0)?;
    validate_com_slot(parent.as_ptr(), 5)?;
    Ok(parent)
}

struct RecentDocPacket<'a> {
    path_bytes_z: &'a [u8],
    pidl_bytes: Option<&'a [u8]>,
    process_name_bytes_z: Option<&'a [u8]>,
    app_id_bytes_z: Option<&'a [u8]>,
    args_bytes_z: Option<&'a [u8]>,
    title_bytes_z: Option<&'a [u8]>,
    desc_bytes_z: Option<&'a [u8]>,
    icon_path_bytes_z: Option<&'a [u8]>,
    icon_index: i32,
    inner_flags: u32,
    dw_flags: u32,
    dw_origin: u32,
}

unsafe fn post_recent_docs_packet(req: &RecentDocPacket<'_>) {
    if (req.inner_flags & FLAG_IS_LINK) == 0 {
        let path_units = wide_le_bytes_z_to_units(req.path_bytes_z);
        if PathIsExe(path_units.as_ptr()) != FALSE {
            return;
        }
    }

    let hwnd = GetShellWindow();
    if hwnd.is_null() {
        return;
    }
    let mut shell_pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut shell_pid);

    let fallback_proc: Option<Vec<u8>> = if req.process_name_bytes_z.is_none() {
        let mut buf = [0u16; MAX_SHORT_WCHARS];
        let n = GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), MAX_SHORT_WCHARS as u32);
        if n > 0 && buf[0] != 0 {
            Some(wide_buf_to_le_bytes_z(&buf))
        } else {
            None
        }
    } else {
        None
    };
    let proc_bytes = req.process_name_bytes_z.or(fallback_proc.as_deref());

    let Some(path_aligned) = align4(req.path_bytes_z.len()) else {
        return;
    };
    let mut total = match PACKET_HEADER_SIZE.checked_add(path_aligned) {
        Some(n) => n,
        None => return,
    };

    let opt_slices: [Option<&[u8]>; 7] = [
        req.pidl_bytes,
        proc_bytes,
        req.app_id_bytes_z,
        req.args_bytes_z,
        req.title_bytes_z,
        req.desc_bytes_z,
        req.icon_path_bytes_z,
    ];
    let mut offsets = [0u32; 7];
    for (idx, slice) in opt_slices.iter().enumerate() {
        if let Some(bytes) = slice {
            let Ok(off) = u32::try_from(total) else {
                return;
            };
            let Some(aligned) = align4(bytes.len()) else {
                return;
            };
            let Some(next) = total.checked_add(aligned) else {
                return;
            };
            offsets[idx] = off;
            total = next;
        }
    }

    let Ok(total_u32) = u32::try_from(total) else {
        return;
    };
    let mut packet = Vec::new();
    if packet.try_reserve_exact(total).is_err() {
        return;
    }
    packet.resize(total, 0);

    let write_u32 = |buf: &mut [u8], off: usize, v: u32| {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };
    write_u32(&mut packet, 0x00, PACKET_HEADER_SIZE as u32);
    write_u32(&mut packet, 0x04, offsets[0]); // pidl
    write_u32(&mut packet, 0x08, offsets[1]); // pszProcessName
    write_u32(&mut packet, 0x0c, offsets[2]); // pszAppId
    write_u32(&mut packet, 0x10, offsets[3]); // pszArguments
    write_u32(&mut packet, 0x14, offsets[4]); // pszTitle
    write_u32(&mut packet, 0x18, offsets[5]); // pszDescription
    write_u32(&mut packet, 0x1c, offsets[6]); // pszIconLocation
    write_u32(&mut packet, 0x20, GetCurrentProcessId());
    write_u32(
        &mut packet,
        0x24,
        u32::from((req.inner_flags & FLAG_IS_LINK) != 0),
    );
    write_u32(&mut packet, 0x28, req.icon_index as u32);
    write_u32(
        &mut packet,
        0x2c,
        u32::from((req.inner_flags & FLAG_ADD_TO_RECENT) != 0),
    );
    write_u32(&mut packet, 0x30, req.dw_flags);
    write_u32(&mut packet, 0x34, req.dw_origin);
    packet[0x38] = u8::from((req.inner_flags & FLAG_NO_NOTIFY) == 0);

    packet[PACKET_HEADER_SIZE..PACKET_HEADER_SIZE + req.path_bytes_z.len()]
        .copy_from_slice(req.path_bytes_z);
    for (idx, slice) in opt_slices.iter().enumerate() {
        if let Some(bytes) = slice {
            let off = offsets[idx] as usize;
            packet[off..off + bytes.len()].copy_from_slice(bytes);
        }
    }

    let shared = SHAllocShared(packet.as_ptr().cast(), total_u32, shell_pid);
    if shared.is_null() {
        return;
    }
    if PostMessageW(
        hwnd,
        WM_SHELL_ADD_RECENT_DOC,
        shared as WPARAM,
        shell_pid as LPARAM,
    ) == FALSE
    {
        SHFreeShared(shared, shell_pid);
    }
}

struct LinkMetadata {
    path_bytes_z: Vec<u8>,
    args_bytes_z: Vec<u8>,
    title_bytes_z: Vec<u8>,
    desc_bytes_z: Option<Vec<u8>>,
    icon_path_bytes_z: Option<Vec<u8>>,
    icon_index: i32,
}

unsafe fn extract_link_metadata(link_raw: *mut c_void) -> Result<LinkMetadata, HRESULT> {
    // IShellLinkW slots: 0=QI, 1=AddRef, 2=Release, 3=GetPath, 6=GetDescription, 16=GetIconLocation.
    let link = retain_checked(link_raw, &[0, 3, 6, 16])?;

    let mut path_buf = vec![0u16; MAX_RECENT_WCHARS];
    let hr = com_call_slot_raw(
        link.as_ptr(),
        3,
        &[
            path_buf.as_mut_ptr() as u64,
            MAX_RECENT_WCHARS as u64,
            0,
            SLGP_RAWPATH,
        ],
    )
    .ok_or(E_FAIL)? as HRESULT;
    // Retail requires exact S_OK (0) from IShellLinkW::GetPath.
    if hr != S_OK {
        return Err(if hr < 0 { hr } else { E_INVALIDARG });
    }
    let path_bytes_z = wide_buf_to_le_bytes_z(&path_buf);

    // IPropertyStore slot 5 = GetValue.
    let prop_store = query_checked(&link, &IID_IPROPERTY_STORE, &[5])?;

    // Reject Jump List separator links (PKEY_AppUserModel_IsDestListSeparator == VARIANT_TRUE).
    {
        let mut pv = PropVarGuard::zeroed();
        let hr = com_call_slot(
            prop_store.as_ptr(),
            5,
            &PKEY_IS_DEST_LIST_SEPARATOR as *const PropertyKey as u64,
            pv.as_mut_ptr() as u64,
            0,
        );
        if hr >= 0 && pv.vt() == VT_BOOL && pv.bool_val() == -1 {
            return Err(E_INVALIDARG);
        }
    }

    let read_prop_wide = |pkey: &PropertyKey| -> Result<Vec<u8>, HRESULT> {
        let mut pv = PropVarGuard::zeroed();
        let hr = com_call_slot(
            prop_store.as_ptr(),
            5,
            pkey as *const PropertyKey as u64,
            pv.as_mut_ptr() as u64,
            0,
        );
        if hr < 0 {
            return Err(hr);
        }
        if pv.vt() != VT_LPWSTR {
            return Err(E_INVALIDARG);
        }
        read_wide_bytes_z_checked(pv.pwsz_val(), MAX_RECENT_WCHARS).ok_or(E_INVALIDARG)
    };

    let args_bytes_z = read_prop_wide(&PKEY_LINK_ARGUMENTS)?;
    let title_bytes_z = read_prop_wide(&PKEY_TITLE)?;

    let mut desc_buf = [0u16; MAX_SHORT_WCHARS];
    let desc_hr = com_call_slot(
        link.as_ptr(),
        6,
        desc_buf.as_mut_ptr() as u64,
        MAX_SHORT_WCHARS as u64,
        0,
    );
    let desc_bytes_z = (desc_hr >= 0).then(|| wide_buf_to_le_bytes_z(&desc_buf));

    let mut icon_buf = [0u16; MAX_SHORT_WCHARS];
    let mut icon_index = 0i32;
    let icon_hr = com_call_slot(
        link.as_ptr(),
        16,
        icon_buf.as_mut_ptr() as u64,
        MAX_SHORT_WCHARS as u64,
        &mut icon_index as *mut i32 as u64,
    );
    let icon_path_bytes_z = (icon_hr >= 0).then(|| wide_buf_to_le_bytes_z(&icon_buf));

    Ok(LinkMetadata {
        path_bytes_z,
        args_bytes_z,
        title_bytes_z,
        desc_bytes_z,
        icon_path_bytes_z,
        icon_index,
    })
}

unsafe fn read_optional_wide_bytes_z(ptr: LPCWSTR) -> Result<Option<Vec<u8>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    read_wide_bytes_z_checked(ptr, MAX_RECENT_WCHARS)
        .map(Some)
        .ok_or(())
}

/// Retail `windows.storage.dll` `#534` (RVA `0x334820` -> `0x18028094c`).
pub unsafe extern "win64" fn STORAGE_AddItemToRecentDocs(
    pidl: *const u8,
    psz_path: LPCWSTR,
    psz_app_id: LPCWSTR,
    psz_process_name: LPCWSTR,
    f_add_to_recent: BOOL,
    dw_flags: u32,
    dw_origin: u32,
    f_notify: BOOL,
) {
    let Some(path_bytes_z) = read_wide_bytes_z_checked(psz_path, MAX_RECENT_WCHARS) else {
        return;
    };
    let pidl_bytes = if pidl.is_null() {
        None
    } else {
        match read_pidl_bytes_checked(pidl) {
            Some(bytes) => Some(bytes),
            None => return,
        }
    };
    let Ok(app_id_bytes_z) = read_optional_wide_bytes_z(psz_app_id) else {
        return;
    };
    let Ok(process_name_bytes_z) = read_optional_wide_bytes_z(psz_process_name) else {
        return;
    };

    let mut inner_flags = 0u32;
    if f_add_to_recent != FALSE {
        inner_flags |= FLAG_ADD_TO_RECENT;
    }
    if f_notify == FALSE {
        inner_flags |= FLAG_NO_NOTIFY;
    }

    post_recent_docs_packet(&RecentDocPacket {
        path_bytes_z: &path_bytes_z,
        pidl_bytes: pidl_bytes.as_deref(),
        process_name_bytes_z: process_name_bytes_z.as_deref(),
        app_id_bytes_z: app_id_bytes_z.as_deref(),
        args_bytes_z: None,
        title_bytes_z: None,
        desc_bytes_z: None,
        icon_path_bytes_z: None,
        icon_index: 0,
        inner_flags,
        dw_flags,
        dw_origin,
    });
}

/// Retail `windows.storage.dll` `#535` (RVA `0x51e9c0` -> `0x18050499c`).
pub unsafe extern "win64" fn STORAGE_AddNewFolderToFrequentPlaces(pidl: *const u8) -> HRESULT {
    let Some(pidl_bytes) = read_pidl_bytes_checked(pidl) else {
        return E_INVALIDARG;
    };

    let mut raw_item: *mut c_void = null_mut();
    let iid_bytes = IID_IShellItem.to_bytes();
    let hr = SHCreateItemFromIDList(pidl_bytes.as_ptr(), iid_bytes.as_ptr(), &mut raw_item);
    if hr < 0 {
        return hr;
    }
    if raw_item.is_null() || validate_com_slot(raw_item, 2).is_err() {
        return E_FAIL;
    }
    let item = match ComPtr::from_raw(raw_item) {
        Some(ptr) => ptr,
        None => return E_FAIL,
    };

    let parent = match get_parent_checked(&item) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let folder_pidl = match get_idlist_checked(&item) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let folder_name = match get_display_name_checked(&item) {
        Ok(n) => n,
        Err(e) => return e,
    };

    let explorer_app = to_wide_z(EXPLORER_APP_ID);
    STORAGE_AddItemToRecentDocs(
        folder_pidl.0,
        folder_name.0,
        explorer_app.as_ptr(),
        null(),
        TRUE,
        0,
        ORIGIN_FREQUENT_FOLDER,
        FALSE,
    );

    let parent_pidl = match get_idlist_checked(&parent) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let parent_name = match get_display_name_checked(&parent) {
        Ok(n) => n,
        Err(e) => return e,
    };

    STORAGE_AddItemToRecentDocs(
        parent_pidl.0,
        parent_name.0,
        explorer_app.as_ptr(),
        null(),
        TRUE,
        0,
        ORIGIN_FREQUENT_PARENT,
        TRUE,
    );

    S_OK
}

unsafe fn read_appid_pair(pv: LPCVOID) -> Option<(*const u8, LPCWSTR)> {
    if pv.is_null() || !shell32::accessible(pv.cast::<u8>(), 16, false) {
        return None;
    }
    let base = pv.cast::<u8>();
    let first = base.cast::<*const u8>().read_unaligned();
    let app_id = base.add(8).cast::<LPCWSTR>().read_unaligned();
    Some((first, app_id))
}

/// Retail `windows.storage.dll` `#556` (RVA `0x51eaa0` -> `0x1802803fc`).
pub unsafe extern "win64" fn STORAGE_SHAddToRecentDocsEx(
    u_flags: UINT,
    pv: LPCVOID,
    dw_flags: u32,
) {
    if pv.is_null() {
        // Non-destructive guest MRU clear (never deletes mounted files).
        SHAddToRecentDocs(0, null());
        return;
    }

    if SHRestricted(REST_NORECENTDOCSHISTORY) != 0 {
        return;
    }

    if GetShellWindow().is_null() {
        // No guest shell window is hosting WM_USER+0x12; validate guest COM
        // callback slots before delegating non-link kinds to the guest-local
        // RecentDocs MRU provider.
        match u_flags {
            SHARD_PIDL | SHARD_PATHA | SHARD_PATHW | SHARD_APPIDINFOIDLIST => {
                SHAddToRecentDocs(u_flags, pv.cast());
            }
            SHARD_APPIDINFO => {
                if let Some((item_ptr, _)) = read_appid_pair(pv) {
                    if retain_checked(item_ptr.cast_mut().cast(), &[0, 5]).is_ok() {
                        SHAddToRecentDocs(u_flags, pv.cast());
                    }
                }
            }
            SHARD_SHELLITEM => {
                if retain_checked(pv.cast_mut().cast(), &[0, 5]).is_ok() {
                    SHAddToRecentDocs(u_flags, pv.cast());
                }
            }
            SHARD_LINK => {
                let _ = extract_link_metadata(pv.cast_mut().cast());
            }
            SHARD_APPIDINFOLINK => {
                if let Some((link_ptr, app_id)) = read_appid_pair(pv) {
                    if read_optional_wide_bytes_z(app_id).is_ok() {
                        let _ = extract_link_metadata(link_ptr.cast_mut().cast());
                    }
                }
            }
            _ => {}
        }
        return;
    }

    match u_flags {
        SHARD_PIDL => {
            let Some(pidl_bytes) = read_pidl_bytes_checked(pv.cast()) else {
                return;
            };
            let mut raw_path: LPWSTR = null_mut();
            if SHGetNameFromIDList(
                pidl_bytes.as_ptr(),
                SIGDN_DESKTOPABSOLUTEPARSING,
                &mut raw_path,
            ) < 0
                || raw_path.is_null()
            {
                if !raw_path.is_null() {
                    CoTaskMemFree(raw_path.cast());
                }
                return;
            }
            let path_guard = CoTaskStrGuard(raw_path);
            STORAGE_AddItemToRecentDocs(
                pidl_bytes.as_ptr(),
                path_guard.0,
                null(),
                null(),
                TRUE,
                dw_flags,
                0,
                TRUE,
            );
        }
        SHARD_PATHA | SHARD_PATHW => {
            let wide_z = if u_flags == SHARD_PATHA {
                let Ok(ansi) = read_terminated_bytes::<1>(pv as usize, MAX_RECENT_WCHARS) else {
                    return;
                };
                let Ok(mut wide) = mb_to_wide(0, 0, &ansi) else {
                    return;
                };
                wide.push(0);
                wide
            } else {
                let Some(bytes_z) = read_wide_bytes_z_checked(pv.cast(), MAX_RECENT_WCHARS) else {
                    return;
                };
                wide_le_bytes_z_to_units(&bytes_z)
            };
            let mut raw_pidl: *mut u8 = null_mut();
            if SHParseDisplayName(wide_z.as_ptr(), null_mut(), &mut raw_pidl, 0, null_mut()) < 0
                || raw_pidl.is_null()
            {
                if !raw_pidl.is_null() {
                    ILFree(raw_pidl);
                }
                return;
            }
            let pidl_guard = PidlGuard(raw_pidl);
            let Some(pidl_bytes) = read_pidl_bytes_checked(pidl_guard.0) else {
                return;
            };
            let path_bytes_z = wide_units_z_to_le_bytes(&wide_z);
            post_recent_docs_packet(&RecentDocPacket {
                path_bytes_z: &path_bytes_z,
                pidl_bytes: Some(&pidl_bytes),
                process_name_bytes_z: None,
                app_id_bytes_z: None,
                args_bytes_z: None,
                title_bytes_z: None,
                desc_bytes_z: None,
                icon_path_bytes_z: None,
                icon_index: 0,
                inner_flags: FLAG_ADD_TO_RECENT,
                dw_flags,
                dw_origin: 0,
            });
        }
        SHARD_APPIDINFO | SHARD_SHELLITEM => {
            let (item_raw, app_id) = if u_flags == SHARD_APPIDINFO {
                let Some((first, app)) = read_appid_pair(pv) else {
                    return;
                };
                (first.cast_mut().cast(), app)
            } else {
                (pv.cast_mut().cast(), null())
            };
            let Ok(app_id_bytes_z) = read_optional_wide_bytes_z(app_id) else {
                return;
            };
            let Ok(item) = retain_checked(item_raw, &[0, 5]) else {
                return;
            };
            let Ok(pidl_guard) = get_idlist_checked(&item) else {
                return;
            };
            let Ok(name_guard) = get_display_name_checked(&item) else {
                return;
            };
            let Some(path_bytes_z) = read_wide_bytes_z_checked(name_guard.0, MAX_RECENT_WCHARS)
            else {
                return;
            };
            let Some(pidl_bytes) = read_pidl_bytes_checked(pidl_guard.0) else {
                return;
            };
            post_recent_docs_packet(&RecentDocPacket {
                path_bytes_z: &path_bytes_z,
                pidl_bytes: Some(&pidl_bytes),
                process_name_bytes_z: None,
                app_id_bytes_z: app_id_bytes_z.as_deref(),
                args_bytes_z: None,
                title_bytes_z: None,
                desc_bytes_z: None,
                icon_path_bytes_z: None,
                icon_index: 0,
                inner_flags: FLAG_ADD_TO_RECENT,
                dw_flags,
                dw_origin: 0,
            });
        }
        SHARD_APPIDINFOIDLIST => {
            let Some((pidl_raw, app_id)) = read_appid_pair(pv) else {
                return;
            };
            let Ok(app_id_bytes_z) = read_optional_wide_bytes_z(app_id) else {
                return;
            };
            let Some(pidl_bytes) = read_pidl_bytes_checked(pidl_raw) else {
                return;
            };
            let mut raw_path: LPWSTR = null_mut();
            if SHGetNameFromIDList(
                pidl_bytes.as_ptr(),
                SIGDN_DESKTOPABSOLUTEPARSING,
                &mut raw_path,
            ) < 0
                || raw_path.is_null()
            {
                if !raw_path.is_null() {
                    CoTaskMemFree(raw_path.cast());
                }
                return;
            }
            let path_guard = CoTaskStrGuard(raw_path);
            let Some(path_bytes_z) = read_wide_bytes_z_checked(path_guard.0, MAX_RECENT_WCHARS)
            else {
                return;
            };
            post_recent_docs_packet(&RecentDocPacket {
                path_bytes_z: &path_bytes_z,
                pidl_bytes: Some(&pidl_bytes),
                process_name_bytes_z: None,
                app_id_bytes_z: app_id_bytes_z.as_deref(),
                args_bytes_z: None,
                title_bytes_z: None,
                desc_bytes_z: None,
                icon_path_bytes_z: None,
                icon_index: 0,
                inner_flags: FLAG_ADD_TO_RECENT,
                dw_flags,
                dw_origin: 0,
            });
        }
        SHARD_LINK | SHARD_APPIDINFOLINK => {
            let (link_raw, app_id) = if u_flags == SHARD_APPIDINFOLINK {
                let Some((first, app)) = read_appid_pair(pv) else {
                    return;
                };
                (first.cast_mut().cast(), app)
            } else {
                (pv.cast_mut().cast(), null())
            };
            let Ok(app_id_bytes_z) = read_optional_wide_bytes_z(app_id) else {
                return;
            };
            let Ok(meta) = extract_link_metadata(link_raw) else {
                return;
            };
            post_recent_docs_packet(&RecentDocPacket {
                path_bytes_z: &meta.path_bytes_z,
                pidl_bytes: None,
                process_name_bytes_z: None,
                app_id_bytes_z: app_id_bytes_z.as_deref(),
                args_bytes_z: Some(&meta.args_bytes_z),
                title_bytes_z: Some(&meta.title_bytes_z),
                desc_bytes_z: meta.desc_bytes_z.as_deref(),
                icon_path_bytes_z: meta.icon_path_bytes_z.as_deref(),
                icon_index: meta.icon_index,
                inner_flags: FLAG_IS_LINK,
                dw_flags: 0,
                dw_origin: 0,
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::com::{
        com_add_ref, com_call_release, com_release, qi_helper, register_vtable_once, ComObj,
    };
    use crate::misc::ole32::CoTaskMemAlloc;
    use crate::misc::shlwapi::{SHLockShared, SHUnlockShared};
    use crate::user32::message::PeekMessageW;
    use crate::user32::window::{CreateWindowExW, DestroyWindow, SetShellWindow};
    use crate::user32::{ws, MSG};
    use std::sync::OnceLock;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const POLICIES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    const KEY_SET_VALUE: u32 = 0x0002;
    const PM_REMOVE: u32 = 0x0001;
    const IID_ISHELL_LINK_W: Guid = guid("000214f9-0000-0000-c000-000000000046");

    struct ShellWindowGuard(HWND);

    impl ShellWindowGuard {
        unsafe fn new() -> Self {
            let class = to_wide_z("STATIC");
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                32,
                32,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            assert_eq!(SetShellWindow(hwnd), TRUE);
            assert_eq!(GetShellWindow(), hwnd);
            Self(hwnd)
        }
    }

    impl Drop for ShellWindowGuard {
        fn drop(&mut self) {
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(
                    &mut msg,
                    self.0,
                    WM_SHELL_ADD_RECENT_DOC,
                    WM_SHELL_ADD_RECENT_DOC,
                    PM_REMOVE,
                ) != FALSE
                {
                    SHFreeShared(msg.wparam as HANDLE, msg.lparam as u32);
                }
                DestroyWindow(self.0);
            }
        }
    }

    struct PolicyGuard;

    impl PolicyGuard {
        unsafe fn set(val: u32) -> Self {
            let mut key: HANDLE = null_mut();
            let sub = to_wide_z(POLICIES);
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_SET_VALUE,
                    null_mut(),
                    &mut key,
                    null_mut(),
                ),
                0
            );
            let name = to_wide_z("NoRecentDocsHistory");
            let bytes = val.to_le_bytes();
            assert_eq!(
                RegSetValueExW(key, name.as_ptr(), 0, 4, bytes.as_ptr(), 4),
                0
            );
            RegCloseKey(key);
            Self
        }
    }

    impl Drop for PolicyGuard {
        fn drop(&mut self) {
            unsafe {
                let mut key: HANDLE = null_mut();
                let sub = to_wide_z(POLICIES);
                if RegCreateKeyExW(
                    HKCU,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_SET_VALUE,
                    null_mut(),
                    &mut key,
                    null_mut(),
                ) == 0
                {
                    let name = to_wide_z("NoRecentDocsHistory");
                    let _ = RegDeleteValueW(key, name.as_ptr());
                    RegCloseKey(key);
                }
            }
        }
    }

    struct DecodedPacket {
        path: String,
        pidl: Option<Vec<u8>>,
        process_name: Option<String>,
        app_id: Option<String>,
        args: Option<String>,
        title: Option<String>,
        desc: Option<String>,
        icon_path: Option<String>,
        process_id: u32,
        is_link: u32,
        icon_index: i32,
        add_to_recent: u32,
        dw_flags: u32,
        dw_origin: u32,
        notify: u8,
    }

    unsafe fn pop_packet(hwnd: HWND) -> Option<DecodedPacket> {
        let mut msg = MSG::default();
        if PeekMessageW(
            &mut msg,
            hwnd,
            WM_SHELL_ADD_RECENT_DOC,
            WM_SHELL_ADD_RECENT_DOC,
            PM_REMOVE,
        ) == FALSE
        {
            return None;
        }
        let shared = msg.wparam as HANDLE;
        let pid = msg.lparam as u32;
        let base = SHLockShared(shared, pid) as *const u8;
        assert!(!base.is_null());

        let rd_u32 = |off: usize| base.add(off).cast::<u32>().read_unaligned();
        let rd_wide = |off: u32| -> Option<String> {
            if off == 0 {
                return None;
            }
            let bytes =
                read_terminated_bytes::<2>(base.add(off as usize) as usize, MAX_RECENT_WCHARS)
                    .ok()?;
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Some(String::from_utf16_lossy(&units))
        };

        let path_off = rd_u32(0x00);
        assert_eq!(path_off, PACKET_HEADER_SIZE as u32);
        let pidl_off = rd_u32(0x04);
        let pidl = if pidl_off != 0 {
            read_pidl_bytes_checked(base.add(pidl_off as usize))
        } else {
            None
        };

        let decoded = DecodedPacket {
            path: rd_wide(path_off).unwrap(),
            pidl,
            process_name: rd_wide(rd_u32(0x08)),
            app_id: rd_wide(rd_u32(0x0c)),
            args: rd_wide(rd_u32(0x10)),
            title: rd_wide(rd_u32(0x14)),
            desc: rd_wide(rd_u32(0x18)),
            icon_path: rd_wide(rd_u32(0x1c)),
            process_id: rd_u32(0x20),
            is_link: rd_u32(0x24),
            icon_index: rd_u32(0x28) as i32,
            add_to_recent: rd_u32(0x2c),
            dw_flags: rd_u32(0x30),
            dw_origin: rd_u32(0x34),
            notify: base.add(0x38).read_unaligned(),
        };

        assert_eq!(SHUnlockShared(base.cast_mut().cast()), TRUE);
        assert_eq!(SHFreeShared(shared, pid), TRUE);
        Some(decoded)
    }

    struct MockLinkState {
        target: String,
        args: String,
        title: String,
        desc: String,
        icon_path: String,
        icon_index: i32,
        separator: bool,
    }

    type MockLinkObj = ComObj<MockLinkState>;
    type MockPropStoreObj = ComObj<*mut MockLinkObj>;

    unsafe fn alloc_cotask_wide(text: &str) -> LPWSTR {
        let wide = to_wide_z(text);
        let p = CoTaskMemAlloc(wide.len() * 2) as LPWSTR;
        assert!(!p.is_null());
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        p
    }

    unsafe extern "win64" fn mock_ps_qi(
        this: *mut MockPropStoreObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IPROPERTY_STORE])
    }

    unsafe extern "win64" fn mock_ps_release(this: *mut MockPropStoreObj) -> u32 {
        let parent = *ComObj::inner(this);
        let rem = com_release::<*mut MockLinkObj>(this);
        if rem == 0 {
            com_call_release(parent.cast());
        }
        rem
    }

    unsafe extern "win64" fn mock_ps_unimpl(_this: *mut MockPropStoreObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_ps_get_value(
        this: *mut MockPropStoreObj,
        key: *const PropertyKey,
        out_pv: *mut u8,
    ) -> HRESULT {
        if key.is_null() || out_pv.is_null() {
            return E_POINTER;
        }
        std::ptr::write_bytes(out_pv, 0, 24);
        let pk = key.read_unaligned();
        let state = ComObj::inner(*ComObj::inner(this));
        if pk.fmtid == PKEY_IS_DEST_LIST_SEPARATOR.fmtid
            && pk.pid == PKEY_IS_DEST_LIST_SEPARATOR.pid
        {
            if state.separator {
                out_pv.cast::<u16>().write_unaligned(VT_BOOL);
                out_pv.add(8).cast::<i16>().write_unaligned(-1);
            }
            return S_OK;
        }
        if pk.fmtid == PKEY_LINK_ARGUMENTS.fmtid && pk.pid == PKEY_LINK_ARGUMENTS.pid {
            out_pv.cast::<u16>().write_unaligned(VT_LPWSTR);
            out_pv
                .add(8)
                .cast::<LPWSTR>()
                .write_unaligned(alloc_cotask_wide(&state.args));
            return S_OK;
        }
        if pk.fmtid == PKEY_TITLE.fmtid && pk.pid == PKEY_TITLE.pid {
            out_pv.cast::<u16>().write_unaligned(VT_LPWSTR);
            out_pv
                .add(8)
                .cast::<LPWSTR>()
                .write_unaligned(alloc_cotask_wide(&state.title));
            return S_OK;
        }
        S_OK
    }

    unsafe fn new_mock_prop_store(parent: *mut MockLinkObj) -> *mut c_void {
        static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_ps_qi as *const () as usize,
                com_add_ref::<*mut MockLinkObj> as *const () as usize,
                mock_ps_release as *const () as usize,
                mock_ps_unimpl as *const () as usize,
                mock_ps_unimpl as *const () as usize,
                mock_ps_get_value as *const () as usize,
                mock_ps_unimpl as *const () as usize,
                mock_ps_unimpl as *const () as usize,
            ]
        });
        ComObj::add_ref(parent);
        ComObj::new(vtbl, parent) as *mut c_void
    }

    unsafe extern "win64" fn mock_link_qi(
        this: *mut MockLinkObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if !riid.is_null() && riid.read_unaligned() == IID_IPROPERTY_STORE {
            ppv.write_unaligned(new_mock_prop_store(this));
            return S_OK;
        }
        qi_helper(this, riid, ppv, &[IID_ISHELL_LINK_W])
    }

    unsafe extern "win64" fn mock_link_unimpl(_this: *mut MockLinkObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_link_get_path(
        this: *mut MockLinkObj,
        buf: LPWSTR,
        cch: i32,
        _pfd: *mut c_void,
        _flags: u32,
    ) -> HRESULT {
        if buf.is_null() || cch <= 0 {
            return E_INVALIDARG;
        }
        let wide = to_wide_z(&ComObj::inner(this).target);
        let n = wide.len().min(cch as usize);
        std::ptr::copy_nonoverlapping(wide.as_ptr(), buf, n);
        *buf.add(n - 1) = 0;
        S_OK
    }

    unsafe extern "win64" fn mock_link_get_desc(
        this: *mut MockLinkObj,
        buf: LPWSTR,
        cch: i32,
    ) -> HRESULT {
        if buf.is_null() || cch <= 0 {
            return E_INVALIDARG;
        }
        let wide = to_wide_z(&ComObj::inner(this).desc);
        let n = wide.len().min(cch as usize);
        std::ptr::copy_nonoverlapping(wide.as_ptr(), buf, n);
        *buf.add(n - 1) = 0;
        S_OK
    }

    unsafe extern "win64" fn mock_link_get_icon(
        this: *mut MockLinkObj,
        buf: LPWSTR,
        cch: i32,
        pi_icon: *mut i32,
    ) -> HRESULT {
        if buf.is_null() || cch <= 0 || pi_icon.is_null() {
            return E_INVALIDARG;
        }
        let state = ComObj::inner(this);
        let wide = to_wide_z(&state.icon_path);
        let n = wide.len().min(cch as usize);
        std::ptr::copy_nonoverlapping(wide.as_ptr(), buf, n);
        *buf.add(n - 1) = 0;
        pi_icon.write_unaligned(state.icon_index);
        S_OK
    }

    fn new_mock_link(state: MockLinkState) -> *mut c_void {
        static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                mock_link_qi as *const () as usize,
                com_add_ref::<MockLinkState> as *const () as usize,
                com_release::<MockLinkState> as *const () as usize,
                mock_link_get_path as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_get_desc as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_get_icon as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
                mock_link_unimpl as *const () as usize,
            ]
        });
        ComObj::new(vtbl, state) as *mut c_void
    }

    #[test]
    fn add_item_to_recent_docs_posts_retail_packet_and_rejects_exes() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let win_dir = String::from(r"C:\Temp\ws_storage_recent_item");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let doc_win = format!(r"{win_dir}\report.txt");
        let exe_win = format!(r"{win_dir}\runner.exe");
        std::fs::write(mount.root.join("report.txt"), b"doc").unwrap();
        std::fs::write(mount.root.join("runner.exe"), b"MZ").unwrap();

        unsafe {
            let shell = ShellWindowGuard::new();
            let doc_w = to_wide_z(&doc_win);
            let mut raw_pidl: *mut u8 = null_mut();
            assert_eq!(
                SHParseDisplayName(doc_w.as_ptr(), null_mut(), &mut raw_pidl, 0, null_mut()),
                S_OK
            );
            let pidl_guard = PidlGuard(raw_pidl);
            let expected_pidl = read_pidl_bytes_checked(pidl_guard.0).unwrap();

            // Place wide path and PIDL at odd offsets to exercise unaligned reads.
            let mut unaligned_path_buf = vec![0xA5u8; doc_w.len() * 2 + 2];
            for (i, &u) in doc_w.iter().enumerate() {
                unaligned_path_buf[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut unaligned_pidl_buf = vec![0x5Au8; expected_pidl.len() + 2];
            unaligned_pidl_buf[1..1 + expected_pidl.len()].copy_from_slice(&expected_pidl);

            let app_w = to_wide_z("Contoso.Editor");
            let proc_w = to_wide_z(r"C:\Apps\editor.exe");
            STORAGE_AddItemToRecentDocs(
                unaligned_pidl_buf.as_ptr().add(1),
                unaligned_path_buf.as_ptr().add(1).cast(),
                app_w.as_ptr(),
                proc_w.as_ptr(),
                TRUE,
                0x1122,
                7,
                FALSE,
            );
            let pkt = pop_packet(shell.0).expect("expected 0x0412 packet");
            assert_eq!(pkt.path, doc_win);
            assert_eq!(pkt.pidl.as_deref(), Some(expected_pidl.as_slice()));
            assert_eq!(pkt.app_id.as_deref(), Some("Contoso.Editor"));
            assert_eq!(pkt.process_name.as_deref(), Some(r"C:\Apps\editor.exe"));
            assert_eq!(pkt.args, None);
            assert_eq!(pkt.title, None);
            assert_eq!(pkt.desc, None);
            assert_eq!(pkt.icon_path, None);
            assert_eq!(pkt.process_id, GetCurrentProcessId());
            assert_eq!(pkt.is_link, 0);
            assert_eq!(pkt.icon_index, 0);
            assert_eq!(pkt.add_to_recent, 1);
            assert_eq!(pkt.dw_flags, 0x1122);
            assert_eq!(pkt.dw_origin, 7);
            assert_eq!(pkt.notify, 0);

            // Executable target rejected; invalid pointers safely ignored.
            let exe_w = to_wide_z(&exe_win);
            STORAGE_AddItemToRecentDocs(null(), exe_w.as_ptr(), null(), null(), TRUE, 0, 0, TRUE);
            STORAGE_AddItemToRecentDocs(null(), null(), null(), null(), TRUE, 0, 0, TRUE);
            STORAGE_AddItemToRecentDocs(
                std::ptr::dangling(),
                doc_w.as_ptr(),
                null(),
                null(),
                TRUE,
                0,
                0,
                TRUE,
            );
            assert!(pop_packet(shell.0).is_none());
        }
    }

    #[test]
    fn add_new_folder_to_frequent_places_posts_folder_and_parent_packets() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let win_dir = String::from(r"C:\Temp\ws_storage_recent_freq");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let parent_win = format!(r"{win_dir}\Projects");
        let child_win = format!(r"{parent_win}\SubFolder");
        std::fs::create_dir_all(mount.root.join("Projects").join("SubFolder")).unwrap();

        unsafe {
            let shell = ShellWindowGuard::new();
            let child_w = to_wide_z(&child_win);
            let mut raw_pidl: *mut u8 = null_mut();
            assert_eq!(
                SHParseDisplayName(child_w.as_ptr(), null_mut(), &mut raw_pidl, 0, null_mut()),
                S_OK
            );
            let pidl_guard = PidlGuard(raw_pidl);

            assert_eq!(STORAGE_AddNewFolderToFrequentPlaces(pidl_guard.0), S_OK);
            let first = pop_packet(shell.0).expect("folder packet");
            assert_eq!(first.path, child_win);
            assert_eq!(first.app_id.as_deref(), Some(EXPLORER_APP_ID));
            assert_eq!(first.add_to_recent, 1);
            assert_eq!(first.dw_flags, 0);
            assert_eq!(first.dw_origin, ORIGIN_FREQUENT_FOLDER);
            assert_eq!(first.notify, 0);

            let second = pop_packet(shell.0).expect("parent packet");
            assert_eq!(second.path, parent_win);
            assert_eq!(second.app_id.as_deref(), Some(EXPLORER_APP_ID));
            assert_eq!(second.add_to_recent, 1);
            assert_eq!(second.dw_flags, 0);
            assert_eq!(second.dw_origin, ORIGIN_FREQUENT_PARENT);
            assert_eq!(second.notify, 1);
            assert!(pop_packet(shell.0).is_none());

            // Negative checks: null and invalid PIDLs.
            assert_eq!(STORAGE_AddNewFolderToFrequentPlaces(null()), E_INVALIDARG);
            assert_eq!(
                STORAGE_AddNewFolderToFrequentPlaces(std::ptr::dangling()),
                E_INVALIDARG
            );
            assert!(pop_packet(shell.0).is_none());
        }
    }

    #[test]
    fn sh_add_to_recent_docs_ex_handles_all_kinds_links_policy_and_bad_vtables() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let win_dir = String::from(r"C:\Temp\ws_storage_recent_ex");
        let mount = crate::path::tests::temp_mount(&win_dir);
        let file_win = format!(r"{win_dir}\notes.txt");
        let file_a = format!("{file_win}\0");
        std::fs::write(mount.root.join("notes.txt"), b"hello").unwrap();

        unsafe {
            let shell = ShellWindowGuard::new();
            let file_w = to_wide_z(&file_win);

            // SHARD_PATHA (2) & SHARD_PATHW (3)
            STORAGE_SHAddToRecentDocsEx(SHARD_PATHA, file_a.as_ptr().cast(), 0x21);
            let pkt_a = pop_packet(shell.0).expect("SHARD_PATHA packet");
            assert_eq!(pkt_a.path, file_win);
            assert!(pkt_a.pidl.is_some());
            assert_eq!(pkt_a.add_to_recent, 1);
            assert_eq!(pkt_a.dw_flags, 0x21);
            assert_eq!(pkt_a.notify, 1);

            STORAGE_SHAddToRecentDocsEx(SHARD_PATHW, file_w.as_ptr().cast(), 0x32);
            let pkt_w = pop_packet(shell.0).expect("SHARD_PATHW packet");
            assert_eq!(pkt_w.path, file_win);
            assert_eq!(pkt_w.dw_flags, 0x32);

            // SHARD_PIDL (1) & unaligned SHARD_APPIDINFOIDLIST (5)
            let mut raw_pidl: *mut u8 = null_mut();
            assert_eq!(
                SHParseDisplayName(file_w.as_ptr(), null_mut(), &mut raw_pidl, 0, null_mut()),
                S_OK
            );
            let pidl_guard = PidlGuard(raw_pidl);
            STORAGE_SHAddToRecentDocsEx(SHARD_PIDL, pidl_guard.0.cast(), 0x10);
            let pkt_pidl = pop_packet(shell.0).expect("SHARD_PIDL packet");
            assert_eq!(pkt_pidl.path, file_win);
            assert_eq!(pkt_pidl.dw_flags, 0x10);

            let app_w = to_wide_z("Example.Notes");
            let mut pair_buf = [0xCCu8; 18];
            let pair_ptr = pair_buf.as_mut_ptr().add(1);
            pair_ptr.cast::<*const u8>().write_unaligned(pidl_guard.0);
            pair_ptr
                .add(8)
                .cast::<LPCWSTR>()
                .write_unaligned(app_w.as_ptr());
            STORAGE_SHAddToRecentDocsEx(SHARD_APPIDINFOIDLIST, pair_ptr.cast(), 0x55);
            let pkt_id5 = pop_packet(shell.0).expect("SHARD_APPIDINFOIDLIST packet");
            assert_eq!(pkt_id5.path, file_win);
            assert_eq!(pkt_id5.app_id.as_deref(), Some("Example.Notes"));
            assert_eq!(pkt_id5.dw_flags, 0x55);

            // SHARD_SHELLITEM (8) & unaligned SHARD_APPIDINFO (4)
            let mut raw_item: *mut c_void = null_mut();
            let iid_si = IID_IShellItem.to_bytes();
            assert_eq!(
                SHCreateItemFromIDList(pidl_guard.0, iid_si.as_ptr(), &mut raw_item),
                S_OK
            );
            let item = ComPtr::from_raw(raw_item).unwrap();
            STORAGE_SHAddToRecentDocsEx(SHARD_SHELLITEM, item.as_ptr(), 0x88);
            let pkt_si = pop_packet(shell.0).expect("SHARD_SHELLITEM packet");
            assert_eq!(pkt_si.path, file_win);
            assert_eq!(pkt_si.dw_flags, 0x88);

            pair_ptr
                .cast::<*mut c_void>()
                .write_unaligned(item.as_ptr());
            STORAGE_SHAddToRecentDocsEx(SHARD_APPIDINFO, pair_ptr.cast(), 0x44);
            let pkt_ai = pop_packet(shell.0).expect("SHARD_APPIDINFO packet");
            assert_eq!(pkt_ai.path, file_win);
            assert_eq!(pkt_ai.app_id.as_deref(), Some("Example.Notes"));
            assert_eq!(pkt_ai.dw_flags, 0x44);

            // SHARD_LINK (6) & unaligned SHARD_APPIDINFOLINK (7) with .exe target (allowed for links)
            let link_raw = new_mock_link(MockLinkState {
                target: r"C:\Apps\tool.exe".into(),
                args: "--open sample".into(),
                title: "Open Sample".into(),
                desc: "Launch sample task".into(),
                icon_path: r"C:\Apps\tool.exe".into(),
                icon_index: 3,
                separator: false,
            });
            let link = ComPtr::from_raw(link_raw).unwrap();
            STORAGE_SHAddToRecentDocsEx(SHARD_LINK, link.as_ptr(), 0x99);
            let pkt_l6 = pop_packet(shell.0).expect("SHARD_LINK packet");
            assert_eq!(pkt_l6.path, r"C:\Apps\tool.exe");
            assert_eq!(pkt_l6.args.as_deref(), Some("--open sample"));
            assert_eq!(pkt_l6.title.as_deref(), Some("Open Sample"));
            assert_eq!(pkt_l6.desc.as_deref(), Some("Launch sample task"));
            assert_eq!(pkt_l6.icon_path.as_deref(), Some(r"C:\Apps\tool.exe"));
            assert_eq!(pkt_l6.icon_index, 3);
            assert_eq!(pkt_l6.is_link, 1);
            assert_eq!(pkt_l6.add_to_recent, 0);
            assert_eq!(pkt_l6.dw_flags, 0);
            assert_eq!(pkt_l6.notify, 1);

            pair_ptr
                .cast::<*mut c_void>()
                .write_unaligned(link.as_ptr());
            STORAGE_SHAddToRecentDocsEx(SHARD_APPIDINFOLINK, pair_ptr.cast(), 0x77);
            let pkt_l7 = pop_packet(shell.0).expect("SHARD_APPIDINFOLINK packet");
            assert_eq!(pkt_l7.app_id.as_deref(), Some("Example.Notes"));
            assert_eq!(pkt_l7.is_link, 1);
            assert_eq!(pkt_l7.icon_index, 3);

            // Separator link rejected.
            let sep_raw = new_mock_link(MockLinkState {
                target: r"C:\Apps\tool.exe".into(),
                args: String::new(),
                title: String::new(),
                desc: String::new(),
                icon_path: String::new(),
                icon_index: 0,
                separator: true,
            });
            let sep = ComPtr::from_raw(sep_raw).unwrap();
            STORAGE_SHAddToRecentDocsEx(SHARD_LINK, sep.as_ptr(), 0);
            assert!(pop_packet(shell.0).is_none());

            // Non-executable vtable slot on fake COM object safely rejected without jumping.
            let fake_code = [0xC3u8; 8];
            let fake_vtbl: [usize; 21] = [fake_code.as_ptr() as usize; 21];
            let fake_obj = fake_vtbl.as_ptr();
            STORAGE_SHAddToRecentDocsEx(SHARD_SHELLITEM, std::ptr::addr_of!(fake_obj).cast(), 0);
            STORAGE_SHAddToRecentDocsEx(SHARD_LINK, std::ptr::addr_of!(fake_obj).cast(), 0);
            assert!(pop_packet(shell.0).is_none());

            // Policy NoRecentDocsHistory = 1 suppresses posting.
            let _pol = PolicyGuard::set(1);
            STORAGE_SHAddToRecentDocsEx(SHARD_PATHW, file_w.as_ptr().cast(), 0);
            assert!(pop_packet(shell.0).is_none());
            drop(_pol);

            // pv == NULL performs non-destructive MRU clear and preserves mounted files.
            STORAGE_SHAddToRecentDocsEx(0, null(), 0);
            assert!(mount.root.join("notes.txt").exists());
            assert_eq!((pair_buf[0], pair_buf[17]), (0xCC, 0xCC));
        }
    }
}
