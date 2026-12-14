//! Verified historical Windows XP SP3 and Windows Server 2003 SP2
//! `shdocvw.dll` ordinal-only (`-noname`) exports:
//! - `#139` `OpenPidlOrderStream`
//! - `#162` `CDDEAuto_Navigate`
//! - `#185` `FireEvent_Quit`
//! - `#187` `SHDGetPageLocation`
//! - `#192` `SHGetHistoryPIDL`
//! - `#200` `SHGetViewStream`
//! - `#203` `NavToUrlUsingIEA`
//! - `#204` `NavToUrlUsingIEW`
//! - `#208` `SearchForElementInHead`
//! - `#209` `JITCoCreateInstance`
//! - `#211` `ClearAutoSuggestForForms`
//! - `#212` `GetLinkInfo`
//!
//! # Retail ABI and behavioral verification
//! Verified via read-only static disassembly (`llvm-objdump`) and OMAP-resolved
//! CodeView RSDS `S_PUB32` symbol tables against authentic historical Microsoft
//! `shdocvw.dll` images from Microsoft Public Symbol Server (MSDL):
//! - Windows XP SP3 x86 (`6.0.2900.5512`, `4802A110171000`, SHA-256
//!   `b113e03877ff2073abac1a7df53a575f15915438c5eb10401ffef7caaea902bc`),
//!   `shdocvw.pdb` (`709A33A5D8EE48BB8A437827FE342C0C2`, SHA-256
//!   `79e4b5934a944fc200a56819e6f45b0afc2563a586b12cae14b74f79f2a7f1d4`):
//!   - `#139` `0x0b6829` (`_OpenPidlOrderStream@16`): builds
//!     `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer<pszKey>\<names>`
//!     from relative PIDL items under `pidlRoot` (or CSIDL `< 0x10000`) and
//!     opens value `"Order"` via `SHOpenRegStream2W`.
//!   - `#162` `0x044abb` -> `0x0ba179` (`_CDDEAuto_Navigate@12`): dispatches
//!     `WM_USER + 0x305` (`0x705`) via `CDDEAuto_Common` (`wParam = 2`
//!     `LocationURL`, `wParam = 1` `Navigate` with `AllowWindowReuse` check and
//!     `IEFrame`/`CabinetWClass` window fallback), or resolves via
//!     `WinList_FindFolderWindow` when `*phwnd == NULL` and `dwFlags == 0`.
//!   - `#185` `0x07958a` (`_FireEvent_Quit@4`): queries `IID_IExpDispSupport`
//!     (`{0d7d1d00-6fc0-11d0-a974-00c04fd705a2}`), calls `FindCIE4ConnectionPoint`
//!     (slot 3) for `DIID_DWebBrowserEvents2` and `DIID_DWebBrowserEvents`,
//!     brackets dispatch with optional `IShellBrowser::EnableModelessSB` (slot 9),
//!     and invokes `DISPID_ONQUIT` (`0xfd`, 0 args) then `DISPID_QUIT` (`0x67`,
//!     1 `VT_BOOL = VARIANT_FALSE` arg).
//!   - `#187` `0x057b30` (`_SHDGetPageLocation@20`): resolves page IDs `0`
//!     (Home/`0x10e`), `1` (Search/`0x10f`), `2` (`Default_Update_URL`), and `3`
//!     (`ChannelsURL`) via `_GetStdLocation` / `_GetDefaultLocation` with
//!     fallback and converts the resulting URL/path into an output PIDL.
//!   - `#192` `0x01fe5c` (cold `0x0416e2`, `_SHGetHistoryPIDL@4`): resolves
//!     `CSIDL_HISTORY | CSIDL_FLAG_CREATE` (`0x8022`), ensures `<dir>\desktop.ini`
//!     (`[.ShellClassInfo]` `ConfirmFileOp=0`, `CLSID={FF393560-C2A7-11CF-BFF4-444553540000}`)
//!     in guest VFS, and parses via `IShellFolder::ParseDisplayName`.
//!   - `#200` `0x0b7749` (`_SHGetViewStream@20`): reads `MRU Size` (default 200)
//!     from `HKCU\<pszStreamMRU>`, resolves/allocates PIDL slot via
//!     `CLSID_MruLongList`/`IID_IMruDataList` (or registry MRU fallback), clears
//!     reused bag keys under `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\<pszStreams>\<slot>`,
//!     and opens `pszName` via `SHOpenRegStream2W`.
//!   - `#203` `0x0b70c6` (`_NavToUrlUsingIEA@8`) & `#204` `0x0b6fe7`
//!     (`_NavToUrlUsingIEW@8`): ANSI wrapper + wide entry checking
//!     `IsIEDefaultBrowser() && fNewWindow == 0` -> `ShellExecuteExW`, otherwise
//!     `CoCreateInstance(CLSID_InternetExplorer, NULL, CLSCTX_LOCAL_SERVER, IID_IWebBrowser2)`
//!     -> `Navigate2` (slot 52) + `put_Visible(1)` (slot 41).
//!   - `#208` `0x0b7ce9` (`_SearchForElementInHead@20`): walks
//!     `IHTMLDocument2::get_all` (slot 8) -> `IHTMLElementCollection::get_length`
//!     (slot 9) / `item` (slot 11), matching `QI(riid)` +
//!     `IHTMLElement::getAttribute(bstrAttr, 0)` (slot 8) case-insensitively
//!     against `pszValue`, stopping at `IHTMLBodyElement` or `IHTMLFrameSetElement`.
//!   - `#209` `0x0b7e74` (`_JITCoCreateInstance@28`): calls
//!     `urlmon::FaultInIEFeature(hwndParent, &uCLSSPEC(TYSPEC_CLSID), &query, dwFlags)`
//!     and on `SUCCEEDED` delegates to `CoCreateInstance`.
//!   - `#211` `0x07cc71` (`_ClearAutoSuggestForForms@4`): validates `dwClear <= 2`,
//!     connects to `pstorec::PStoreCreateInstance`, filters/deletes IntelliForms
//!     items under `{e161255a-37c3-11d2-bcaa-00c04fd929db}` using `"WICK"` index
//!     header flags (bit 0 = password vs form), deletes type/subtype on `0`, and
//!     deletes `HKCU\Software\Microsoft\Internet Explorer\IntelliForms` on `0`/`2`.
//!   - `#212` `0x0b82ad` (`_GetLinkInfo@16`): resolves target URL from `(psf, pidl)`,
//!     queries `wininet::GetUrlCacheEntryInfoExA`, sets `*pfAvailable = FALSE` when
//!     `SHIsGlobalOffline() && MayBeUnavailableOffline(url) && !cached`, and sets
//!     `*pfSticky = TRUE` when cached with `STICKY_CACHE_ENTRY` (`0x4`).
//! - Windows Server 2003 SP2 x86 (`6.0.3790.3959`, `45D70ABA173000`, SHA-256
//!   `891fb47c41487825c1fefe7411ac74f7264aa47da8ab51c2c52e45ffd8d54f83`),
//!   `shdocvw.pdb` (`85A40D0BFA594E1AB6A9592CD4FDBFA82`, SHA-256
//!   `87f0df1ac338cbe220f11b2102ea9d0f609077ff1d702982ef91cea5efa0baf7`):
//!   - `#139` `0x038fed`, `#162` `0x0631ea` -> `0x041deb`, `#185` `0x042b57`,
//!     `#187` `0x0746dd`, `#192` `0x03560d`, `#200` `0x0bdec1`, `#203` `0x0bd907`,
//!     `#204` `0x0bd828`, `#208` `0x0be461`, `#209` `0x0be5ec`, `#211` `0x090aa4`,
//!     `#212` `0x047123`.
//!
//! # Excluded / withheld ordinals
//! - `#102` (`CreateShortcutInDirA`): collides with retail Windows 10
//!   `shdocvw.#102 -> ieframe.#102` (`PromptBrowseInNewProcess`), explicitly
//!   guarded in `shortcuts53.rs`.
//! - `#115` (`CreateFromDesktop`): internal `IETHREADPARAM` 64-bit struct layout
//!   unverified and requires unimplemented `browseui!SHCreateFromDesktop`.
//! - `#116`, `#117`, `#119`, `#120`: pure `GetShdoc401ProcAddress` forwards to
//!   retired `shdoc401.dll` (stubbed forwards).
//! - `#131` (`SHCreateSplashScreen`), `#140` (`DragDrop`), `#152`
//!   (`CShellUIHelper_CreateInstance2`), `#175` (`DetectAndFixAssociations`),
//!   `#176` (`EnsureWebViewRegSettings`), `#188` (`SHIEErrorMsgBox`), `#194`
//!   (`IECleanUpAutomationObject`), `#195` (`IEOnFirstBrowserCreation`), `#196`
//!   (`IEDDE_WindowDestroyed`), `#197` (`IEDDE_NewWindow`), `#223`
//!   (`ResetWebSettings`), `#229` (`SafeOpenPromptForPackager`): require
//!   interactive modal UI/resources, `ShellDDEInit` DDE server state, or
//!   unimplemented IE browser shell/automation subsystems without a genuine
//!   guest-local positive path.
//! - `#161`: ICF-merged `xor eax, eax; ret 4` no-op (`GetLeakDetectionFunctionTable`).
//! - `#199`: named `URLQualifyW` in XP/WS2003 (existing route in `shdocvw.rs`;
//!   conflicted with IE 5.0 `DisplayUrlParseError`).
//! - `#220`: not exported in XP SP3, Server 2003 SP2, or Windows 10.
//!
//! # Scope and limitations
//! - Strictly guest-local: operates only on validated guest memory, guest
//!   registry, guest VFS, guest WinINet cache, guest Protected Storage
//!   (`pstorec`), guest windows, and guest COM objects. Never launches host
//!   processes or opens network connections.
//! - `#162` (`CDDEAuto_Navigate`) returns `E_FAIL` when no existing window or
//!   `WinList` entry can be reused and spawning a new Explorer/IE frame via
//!   `browseui!SHOpenNewFrame` would be required.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    retail, shell_helpers, url_sub, winlist, IsFileUrlW, ParseURLFromOutsideSourceW,
    SHIsGlobalOffline,
};
use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use crate::com::{guid, Guid, IID_IDispatch};
use crate::kernel32::file::{
    GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_SYSTEM, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{read_terminated_bytes, LocalAlloc, LocalFree};
use crate::kernel32::process::{GetCurrentProcessId, GetLastError};
use crate::kernel32::profile::WritePrivateProfileStringW;
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::combase::interface::method;
use crate::misc::{
    ole32, oleaut32, pstorec, shcore, shell32, shlwapi, urlmon, windows_storage, winhttp, wininet,
};
use crate::strings::to_wide_z;
use crate::types::err::{ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT, HWND, LPCSTR,
    LPCWSTR, LPWSTR, S_OK, TRUE,
};
use crate::user32::guest;
use crate::user32::input::{GetAsyncKeyState, SetForegroundWindow};
use crate::user32::message::SendMessageTimeoutA;
use crate::user32::window::{
    FindWindowExW, GetWindowThreadProcessId, IsIconic, IsWindowEnabled, IsWindowVisible,
    ShowWindow, ShowWindowAsync,
};
use crate::user32::LPARAM;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of_mut, null, null_mut, read_unaligned, write_unaligned};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_READ_WRITE: u32 = 0x0002_001F;
const REG_BINARY: u32 = 3;

const LMEM_ZEROINIT: u32 = 0x0040;
const INVALID_HWND: HWND = usize::MAX as HWND;

const CLSCTX_LOCAL_SERVER: u32 = 0x4;
const HRESULT_ERROR_BUSY: HRESULT = 0x8007_00AAu32 as HRESULT;
const WM_IEDDE_DISPATCH: u32 = 0x0705;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
const VK_SHIFT: i32 = 0x10;
const SW_SHOWNORMAL: i32 = 1;
const SW_RESTORE: i32 = 9;

const DISPID_QUIT: i32 = 0x67;
const DISPID_ONQUIT: i32 = 0xFD;
const DISPATCH_METHOD: u64 = 1;
const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;

const STDLOC_START_PAGE: u32 = 0x010e;
const STDLOC_SEARCH_PAGE: u32 = 0x010f;

const CSIDL_HISTORY_CREATE: i32 = 0x8022;
const SHGDN_NORMAL: u32 = 0x0000;
const SHGDN_FORPARSING: u32 = 0x8000;
const STICKY_CACHE_ENTRY: u32 = 0x0000_0004;

const INTERNET_MAX_URL_LENGTH: usize = 0x0824; // 2084
const MAX_PATH_CHARS: usize = 0x0104; // 260
const MAX_PIDL_BYTES: usize = 65536;
const MAX_MRU_SLOTS: u32 = 4096;
const DEFAULT_MRU_SIZE: u32 = 200;

const WICK_MAGIC: u32 = 0x4B43_4957; // "WICK"
const WICK_HEADER_SIZE: u32 = 0x18;
const SHID_ROOT_REGITEM: u8 = 0x1f;
const URLID_URL: u8 = 0x61;
const URLID_FLAG_UNICODE: u8 = 0x80;

const EXPLORER_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";
const IE_MAIN_KEY: &str = r"Software\Microsoft\Internet Explorer\Main";
const IE_INTELLIFORMS_KEY: &str = r"Software\Microsoft\Internet Explorer\IntelliForms";

const CLSID_INTERNET: Guid = guid("871c5380-42a0-1069-a2ea-08002b30309d");
const CLSID_INTERNET_EXPLORER: Guid = guid("0002df01-0000-0000-c000-000000000046");
const CLSID_MRU_LONG_LIST: Guid = guid("53bd6b4e-3780-4693-afc3-7161c2f3ee9c");
const IID_ISHELLFOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_ISHELLBROWSER: Guid = guid("000214e2-0000-0000-c000-000000000046");
const IID_IEXPDISPSUPPORT: Guid = guid("0d7d1d00-6fc0-11d0-a974-00c04fd705a2");
const DIID_DWEBBROWSEREVENTS: Guid = guid("eab22ac2-30c1-11cf-a7eb-0000c05bae0b");
const DIID_DWEBBROWSEREVENTS2: Guid = guid("34a715a0-6587-11d0-924a-0020afc7ac4d");
const IID_IMRUDATALIST: Guid = guid("fe787bcb-0ee8-44fb-8c89-12f508913c40");
const IID_IWEBBROWSER2: Guid = guid("d30c1661-cdaf-11d0-8a3e-00c04fc9e26e");
const IID_IHTML_ELEMENT: Guid = guid("3050f1ff-98b5-11cf-bb82-00aa00bdce0b");
const IID_IHTML_BODY_ELEMENT: Guid = guid("3050f1d8-98b5-11cf-bb82-00aa00bdce0b");
const IID_IHTML_FRAMESET_ELEMENT: Guid = guid("3050f319-98b5-11cf-bb82-00aa00bdce0b");
const GUID_INTELLIFORMS_PSTORE: Guid = guid("e161255a-37c3-11d2-bcaa-00c04fd929db");

#[repr(C)]
#[derive(Clone, Copy)]
struct VariantRaw {
    vt: u16,
    w_reserved1: u16,
    w_reserved2: u16,
    w_reserved3: u16,
    data0: u64,
    data1: u64,
}

impl VariantRaw {
    const fn empty() -> Self {
        Self {
            vt: VT_EMPTY,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            data0: 0,
            data1: 0,
        }
    }
}

const _: () = assert!(size_of::<VariantRaw>() == 24);

#[repr(C)]
struct DispParams {
    rgvarg: *mut VariantRaw,
    rgdispid_named_args: *mut i32,
    c_args: u32,
    c_named_args: u32,
}

const _: () = assert!(size_of::<DispParams>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
struct ConnectData {
    p_unk: *mut c_void,
    dw_cookie: u32,
    _pad: u32,
}

const _: () = assert!(size_of::<ConnectData>() == 16);

#[repr(C)]
struct DdeNavParams {
    psz_url: LPWSTR,
    _reserved: usize,
}

const _: () = assert!(size_of::<DdeNavParams>() == 16);

#[repr(C)]
struct UClsSpecClsid {
    tyspec: u32,
    _pad: u32,
    clsid: Guid,
}

const _: () = {
    assert!(size_of::<UClsSpecClsid>() == 24);
    assert!(offset_of!(UClsSpecClsid, clsid) == 8);
};

// ---------------------------------------------------------------------------
// Shared checked guest-memory, COM, and PIDL helpers
// ---------------------------------------------------------------------------

unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|_| ())?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect(),
    ))
}

unsafe fn read_ansi_checked(ptr: LPCSTR, max_bytes: usize) -> Result<Option<Vec<u8>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<1>(ptr as usize, max_bytes).map_err(|_| ())?;
    Ok(Some(bytes))
}

// A guest callback may change the next slot, including Release. Validate
// each dispatch rather than treating a readable vtable as executable.
unsafe fn com_call_slot_raw(obj: *mut c_void, slot: usize, args: &[u64]) -> Option<u64> {
    let target = method(obj, slot).ok()?;
    if args.len() > 7 {
        return None;
    }
    let mut a = [0; 7];
    a[..args.len()].copy_from_slice(args);
    Some(crate::call_guest8(
        target, obj as u64, a[0], a[1], a[2], a[3], a[4], a[5], a[6],
    ))
}

unsafe fn com_call_qi(obj: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    com_call_slot_raw(obj, 0, &[iid as u64, out as u64]).map_or(E_POINTER, |v| v as HRESULT)
}

unsafe fn com_call_release(obj: *mut c_void) {
    let _ = com_call_slot_raw(obj, 2, &[]);
}

struct ComPtr(*mut c_void);
impl ComPtr {
    unsafe fn from_raw(raw: *mut c_void) -> Option<Self> {
        method(raw, 2).ok()?;
        Some(Self(raw))
    }
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}
impl Drop for ComPtr {
    fn drop(&mut self) {
        unsafe { com_call_release(self.0) }
    }
}

unsafe fn valid_com_vtable(obj: *mut c_void, min_slots: usize) -> bool {
    let ptr_size = size_of::<usize>();
    if !guest::valid(obj as usize, ptr_size, false) {
        return false;
    }
    let vtbl = read_unaligned(obj as *const *const usize);
    let Some(vtbl_bytes) = min_slots.checked_mul(ptr_size) else {
        return false;
    };
    !vtbl.is_null() && guest::valid(vtbl as usize, vtbl_bytes, false)
}

unsafe fn valid_pidl(pidl: *const u8) -> Option<usize> {
    if pidl.is_null() {
        return None;
    }
    let mut offset = 0usize;
    loop {
        if offset.checked_add(2)? > MAX_PIDL_BYTES {
            return None;
        }
        let item_addr = (pidl as usize).checked_add(offset)?;
        if !guest::valid(item_addr, 2, false) {
            return None;
        }
        let cb = read_unaligned(pidl.add(offset).cast::<u16>()) as usize;
        if cb == 0 {
            return Some(offset + 2);
        }
        if cb < 2 || offset.checked_add(cb)? > MAX_PIDL_BYTES {
            return None;
        }
        if !guest::valid(item_addr, cb, false) {
            return None;
        }
        offset += cb;
    }
}

unsafe fn write_wide_unaligned(dst: LPWSTR, cch_cap: usize, units: &[u16]) {
    if dst.is_null() || cch_cap == 0 {
        return;
    }
    let copy_len = units.len().min(cch_cap.saturating_sub(1));
    for (i, &u) in units[..copy_len].iter().enumerate() {
        write_unaligned(dst.add(i), u);
    }
    write_unaligned(dst.add(copy_len), 0u16);
}

fn wide_eq_ascii_ci(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(&x, &y)| {
        if x == y {
            return true;
        }
        if x <= 0x7f && y <= 0x7f {
            (x as u8).eq_ignore_ascii_case(&(y as u8))
        } else {
            false
        }
    })
}

fn trim_nul(units: &[u16]) -> &[u16] {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    &units[..end]
}

fn looks_like_web_url(units: &[u16]) -> bool {
    let s = trim_nul(units);
    let Some(colon) = s.iter().position(|&u| u == b':' as u16) else {
        return false;
    };
    if colon < 2 {
        return false;
    }
    s[..colon].iter().all(|&u| {
        u <= 0x7f
            && matches!(
                u as u8,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'+' | b'-' | b'.'
            )
    })
}

/// Build an IE `CLSID_Internet` + `URLID_URL` (`0x61`) PIDL allocated via
/// `CoTaskMemAlloc` (freed with `ILFree`).
unsafe fn alloc_url_pidl_wide(url_units: &[u16]) -> *mut u8 {
    let body = trim_nul(url_units);
    let url_bytes = (body.len() + 1).checked_mul(2);
    let Some(url_bytes) = url_bytes else {
        return null_mut();
    };
    let cb1 = match 8usize.checked_add(url_bytes) {
        Some(v) if v <= u16::MAX as usize => v,
        _ => return null_mut(),
    };
    let total = 0x14 + cb1 + 2;
    let raw = ole32::CoTaskMemAlloc(total) as *mut u8;
    if raw.is_null() {
        return null_mut();
    }
    std::ptr::write_bytes(raw, 0, total);
    write_unaligned(raw.cast::<u16>(), 0x0014u16);
    *raw.add(2) = SHID_ROOT_REGITEM;
    *raw.add(3) = 0x80;
    let clsid_bytes = CLSID_INTERNET.to_bytes();
    std::ptr::copy_nonoverlapping(clsid_bytes.as_ptr(), raw.add(4), 16);
    write_unaligned(raw.add(0x14).cast::<u16>(), cb1 as u16);
    *raw.add(0x16) = URLID_URL;
    *raw.add(0x17) = URLID_FLAG_UNICODE;
    for (i, &u) in body.iter().enumerate() {
        write_unaligned(raw.add(0x1c + i * 2).cast::<u16>(), u);
    }
    write_unaligned(raw.add(0x1c + body.len() * 2).cast::<u16>(), 0u16);
    write_unaligned(raw.add(0x14 + cb1).cast::<u16>(), 0u16);
    raw
}

unsafe fn extract_url_from_ie_pidl(pidl: *const u8) -> Option<Vec<u16>> {
    let total = valid_pidl(pidl)?;
    if total < 0x14 + 10 {
        return None;
    }
    let cb0 = read_unaligned(pidl.cast::<u16>()) as usize;
    if cb0 < 0x14 || *pidl.add(2) != SHID_ROOT_REGITEM {
        return None;
    }
    let mut g_bytes = [0u8; 16];
    std::ptr::copy_nonoverlapping(pidl.add(4), g_bytes.as_mut_ptr(), 16);
    if Guid::from_bytes(g_bytes) != CLSID_INTERNET {
        return None;
    }
    let item1 = pidl.add(cb0);
    let cb1 = read_unaligned(item1.cast::<u16>()) as usize;
    if cb1 < 10 || *item1.add(2) != URLID_URL {
        return None;
    }
    let flags = *item1.add(3);
    let payload_len = cb1 - 8;
    if (flags & URLID_FLAG_UNICODE) != 0 {
        let mut out = Vec::new();
        let max_u16 = payload_len / 2;
        for i in 0..max_u16 {
            let u = read_unaligned(item1.add(8 + i * 2).cast::<u16>());
            if u == 0 {
                break;
            }
            out.push(u);
        }
        (!out.is_empty()).then_some(out)
    } else {
        let mut bytes = Vec::new();
        for i in 0..payload_len {
            let b = *item1.add(8 + i);
            if b == 0 {
                break;
            }
            bytes.push(b);
        }
        if bytes.is_empty() {
            return None;
        }
        mb_to_wide(0, 0, &bytes).ok()
    }
}

unsafe fn create_pidl_from_url_or_path(units: &[u16]) -> *mut u8 {
    let s = trim_nul(units);
    if s.is_empty() {
        return null_mut();
    }
    let mut wide_z = Vec::with_capacity(s.len() + 1);
    wide_z.extend_from_slice(s);
    wide_z.push(0);
    let pidl = shell_helpers::ie_create_from_path_cp_with_bc_w(0, wide_z.as_ptr(), null_mut());
    if !pidl.is_null() {
        return pidl;
    }
    if looks_like_web_url(s) {
        return alloc_url_pidl_wide(s);
    }
    null_mut()
}

struct LocalAllocGuard(HANDLE);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// #139 OpenPidlOrderStream
// ---------------------------------------------------------------------------

/// `SHDOCVW.#139` (`OpenPidlOrderStream`, XP SP3 `0x0b6829`, WS2003 SP2 `0x038fed`).
///
/// Opens an `IStream` over the `"Order"` value beneath
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer<pszKey>\<relative display names>`
/// using `SHOpenRegStream2W`.
pub(super) unsafe extern "win64" fn open_pidl_order_stream(
    pidl_root: *const u8,
    pidl_folder: *const u8,
    psz_key: LPCSTR,
    grf_mode: u32,
) -> *mut c_void {
    let suffix_w = match read_ansi_checked(psz_key, 256) {
        Ok(Some(bytes)) => match mb_to_wide(0, 0, &bytes) {
            Ok(w) => w,
            Err(_) => return null_mut(),
        },
        Ok(None) => Vec::new(),
        Err(()) => return null_mut(),
    };

    let mut reg_path: Vec<u16> = EXPLORER_KEY.encode_utf16().collect();
    let remain = INTERNET_MAX_URL_LENGTH.saturating_sub(1 + reg_path.len());
    reg_path.extend_from_slice(&suffix_w[..suffix_w.len().min(remain)]);

    let mut root_alloc: *mut u8 = null_mut();
    let root_ptr: *const u8 = if (pidl_root as usize) >> 16 == 0 {
        let hr = windows_storage::SHGetSpecialFolderLocation(
            null_mut(),
            pidl_root as usize as i32,
            &mut root_alloc,
        );
        if hr < 0 || root_alloc.is_null() {
            return null_mut();
        }
        root_alloc
    } else {
        if valid_pidl(pidl_root).is_none() {
            return null_mut();
        }
        pidl_root
    };

    if !pidl_folder.is_null() {
        if valid_pidl(pidl_folder).is_none() {
            if !root_alloc.is_null() {
                shell32::ILFree(root_alloc);
            }
            return null_mut();
        }
        let clone = shell32::ILClone(pidl_folder);
        if !clone.is_null() {
            let rel = shell32::ILFindChild(root_ptr, clone);
            if !rel.is_null() {
                let mut cur = shell32::ILGetNext(rel);
                let iid_sf = IID_ISHELLFOLDER.to_bytes();
                for _ in 0..256 {
                    if cur.is_null() {
                        break;
                    }
                    let saved_cb = read_unaligned(cur.cast::<u16>());
                    write_unaligned(cur.cast::<u16>(), 0u16);

                    let mut parent: *mut c_void = null_mut();
                    let mut child: *const u8 = null();
                    if shell32::SHBindToParent(clone, iid_sf.as_ptr(), &mut parent, &mut child) >= 0
                    {
                        if let Some(psf) = ComPtr::from_raw(parent) {
                            if valid_com_vtable(psf.as_ptr(), 12) {
                                let mut strret = [0u64; 34];
                                let hr = com_call_slot_raw(
                                    psf.as_ptr(),
                                    11,
                                    &[
                                        child as u64,
                                        SHGDN_NORMAL as u64,
                                        strret.as_mut_ptr() as u64,
                                    ],
                                )
                                .map_or(E_FAIL, |v| v as HRESULT);
                                if hr >= 0 {
                                    let mut name_buf = [0u16; MAX_PATH_CHARS];
                                    if shlwapi::StrRetToBufW(
                                        strret.as_mut_ptr().cast(),
                                        child,
                                        name_buf.as_mut_ptr(),
                                        name_buf.len() as u32,
                                    ) >= 0
                                    {
                                        let seg = trim_nul(&name_buf);
                                        if !seg.is_empty()
                                            && reg_path.len() + 1 < INTERNET_MAX_URL_LENGTH
                                        {
                                            reg_path.push(b'\\' as u16);
                                            let rem = INTERNET_MAX_URL_LENGTH
                                                .saturating_sub(1 + reg_path.len());
                                            reg_path.extend_from_slice(&seg[..seg.len().min(rem)]);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    write_unaligned(cur.cast::<u16>(), saved_cb);
                    cur = shell32::ILGetNext(cur);
                }
            }
            shell32::ILFree(clone);
        }
    }

    if !root_alloc.is_null() {
        shell32::ILFree(root_alloc);
    }

    reg_path.push(0);
    let order_w = to_wide_z("Order");
    shcore::SHOpenRegStream2W(HKCU, reg_path.as_ptr(), order_w.as_ptr(), grf_mode)
}

// ---------------------------------------------------------------------------
// #162 CDDEAuto_Navigate
// ---------------------------------------------------------------------------

unsafe fn send_dde_dispatch_message(hwnd: HWND, cmd: u32, lparam: LPARAM) -> HRESULT {
    let mut pid: u32 = 0;
    let tid = GetWindowThreadProcessId(hwnd, &mut pid);
    if tid == 0 || pid != GetCurrentProcessId() {
        return HRESULT_ERROR_BUSY;
    }
    if IsWindowEnabled(hwnd) == FALSE || IsWindowVisible(hwnd) == FALSE {
        return HRESULT_ERROR_BUSY;
    }
    let mut result: usize = 0;
    let sent = SendMessageTimeoutA(
        hwnd,
        WM_IEDDE_DISPATCH,
        cmd as usize,
        lparam,
        SMTO_ABORTIFHUNG,
        400,
        &mut result,
    );
    if sent != 0 {
        result as i32
    } else {
        HRESULT_ERROR_BUSY
    }
}

unsafe fn find_browser_window_of_class(
    class_name: &str,
    cmd: u32,
    lparam: LPARAM,
) -> (HRESULT, HWND) {
    let class_w = to_wide_z(class_name);
    let mut prev: HWND = null_mut();
    let mut last_hr: HRESULT = E_FAIL;
    for _ in 0..256 {
        let hwnd = FindWindowExW(null_mut(), prev, class_w.as_ptr(), null());
        if hwnd.is_null() {
            return (last_hr, null_mut());
        }
        last_hr = send_dde_dispatch_message(hwnd, cmd, lparam);
        if last_hr >= 0 {
            return (last_hr, hwnd);
        }
        prev = hwnd;
    }
    (last_hr, null_mut())
}

unsafe fn cdde_auto_common(cmd: u32, lparam: LPARAM, phwnd: Option<*mut HWND>) -> HRESULT {
    if let Some(slot) = phwnd {
        let cur = read_unaligned(slot);
        if !cur.is_null() && cur != INVALID_HWND {
            let hr = send_dde_dispatch_message(cur, cmd, lparam);
            if hr != HRESULT_ERROR_BUSY {
                return hr;
            }
        }
    }
    let (mut hr, mut found) = find_browser_window_of_class("IEFrame", cmd, lparam);
    if found.is_null() {
        let (hr2, found2) = find_browser_window_of_class("CabinetWClass", cmd, lparam);
        hr = hr2;
        found = found2;
    }
    if let Some(slot) = phwnd {
        write_unaligned(slot, found);
    }
    hr
}

/// `SHDOCVW.#162` (`CDDEAuto_Navigate`, XP SP3 `0x044abb`/`0x0ba179`,
/// WS2003 SP2 `0x0631ea`/`0x041deb`).
pub(super) unsafe extern "win64" fn cdde_auto_navigate(
    psz_url: LPCWSTR,
    phwnd: *mut HWND,
    dw_flags: u32,
) -> HRESULT {
    if phwnd.is_null() || !guest::valid(phwnd as usize, size_of::<HWND>(), true) {
        return E_INVALIDARG;
    }
    let url_units = match read_wide_checked(psz_url, INTERNET_MAX_URL_LENGTH) {
        Ok(Some(u)) => u,
        Ok(None) => return E_OUTOFMEMORY,
        Err(()) => return E_INVALIDARG,
    };

    let alloc_bytes = (url_units.len() + 1).saturating_mul(2);
    let url_dup_handle = LocalAlloc(LMEM_ZEROINIT, alloc_bytes);
    if url_dup_handle.is_null() {
        return E_OUTOFMEMORY;
    }
    let _url_dup_guard = LocalAllocGuard(url_dup_handle);
    let url_dup = url_dup_handle as LPWSTR;
    for (i, &u) in url_units.iter().enumerate() {
        write_unaligned(url_dup.add(i), u);
    }
    write_unaligned(url_dup.add(url_units.len()), 0u16);

    let mut nav_params = DdeNavParams {
        psz_url: url_dup,
        _reserved: 0,
    };

    let mut hr: HRESULT = E_FAIL;
    let initial_hwnd = read_unaligned(phwnd);
    if !initial_hwnd.is_null() && dw_flags == 0 {
        let mut bstr_url: LPWSTR = null_mut();
        let mut query_hwnd = initial_hwnd;
        hr = cdde_auto_common(
            2,
            &mut bstr_url as *mut LPWSTR as LPARAM,
            Some(&mut query_hwnd),
        );
        let is_empty_url = hr < 0
            || bstr_url.is_null()
            || !guest::valid(bstr_url as usize, 2, false)
            || read_unaligned(bstr_url) == 0;
        if !bstr_url.is_null() {
            oleaut32::SysFreeString(bstr_url);
        }

        let shift_down = GetAsyncKeyState(VK_SHIFT) < 0;
        if !shift_down {
            let allow_reuse = if is_empty_url {
                true
            } else {
                let main_w = to_wide_z(IE_MAIN_KEY);
                let reuse_w = to_wide_z("AllowWindowReuse");
                shlwapi::SHRegGetBoolUSValueW(main_w.as_ptr(), reuse_w.as_ptr(), FALSE, TRUE)
                    != FALSE
            };
            if allow_reuse {
                hr = cdde_auto_common(
                    1,
                    &mut nav_params as *mut DdeNavParams as LPARAM,
                    Some(phwnd),
                );
            }
        }

        if hr >= 0 {
            let target = read_unaligned(phwnd);
            if !target.is_null() && target != INVALID_HWND {
                SetForegroundWindow(target);
                if IsIconic(target) != FALSE {
                    ShowWindowAsync(target, SW_RESTORE);
                }
            }
        }
    }

    let cur_hwnd = read_unaligned(phwnd);
    if cur_hwnd.is_null() || cur_hwnd == INVALID_HWND {
        let pidl = create_pidl_from_url_or_path(&url_units);
        if pidl.is_null() {
            return E_FAIL;
        }
        if dw_flags == 0 {
            let mut found_hwnd: i32 = 0;
            let find_hr = winlist::find_folder(pidl, 0, &mut found_hwnd, null_mut());
            if find_hr == S_OK {
                let target = found_hwnd as isize as usize as HWND;
                write_unaligned(phwnd, target);
                SetForegroundWindow(target);
                ShowWindow(target, SW_SHOWNORMAL);
                hr = S_OK;
            } else {
                // No out-of-process browseui!SHOpenNewFrame browser host exists.
                hr = E_FAIL;
            }
        } else {
            // Forced new-frame launch requires browseui!SHOpenNewFrame.
            hr = E_FAIL;
        }
        shell32::ILFree(pidl);
    }

    hr
}

// ---------------------------------------------------------------------------
// #185 FireEvent_Quit
// ---------------------------------------------------------------------------

unsafe fn invoke_connection_point_sinks(cp: *mut c_void, dispid: i32, args: &mut [VariantRaw]) {
    if !valid_com_vtable(cp, 8) {
        return;
    }
    let mut cp_iid = Guid::ZERO;
    let has_iid = com_call_slot_raw(cp, 3, &[&mut cp_iid as *mut Guid as u64])
        .map_or(E_FAIL, |v| v as HRESULT)
        >= 0;

    let mut enum_raw: *mut c_void = null_mut();
    let hr = com_call_slot_raw(cp, 7, &[&mut enum_raw as *mut *mut c_void as u64])
        .map_or(E_FAIL, |v| v as HRESULT);
    if hr < 0 {
        return;
    }
    let Some(penum) = ComPtr::from_raw(enum_raw) else {
        return;
    };
    if !valid_com_vtable(penum.as_ptr(), 4) {
        return;
    }

    let mut dp = DispParams {
        rgvarg: if args.is_empty() {
            null_mut()
        } else {
            args.as_mut_ptr()
        },
        rgdispid_named_args: null_mut(),
        c_args: args.len() as u32,
        c_named_args: 0,
    };

    for _ in 0..256 {
        let mut cd = ConnectData {
            p_unk: null_mut(),
            dw_cookie: 0,
            _pad: 0,
        };
        let mut fetched: u32 = 0;
        let next_hr = com_call_slot_raw(
            penum.as_ptr(),
            3,
            &[
                1,
                &mut cd as *mut ConnectData as u64,
                &mut fetched as *mut u32 as u64,
            ],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if next_hr != S_OK || fetched == 0 {
            break;
        }
        let Some(sink) = ComPtr::from_raw(cd.p_unk) else {
            continue;
        };
        if !valid_com_vtable(sink.as_ptr(), 3) {
            continue;
        }
        let mut disp_raw: *mut c_void = null_mut();
        let mut qi_hr = E_FAIL;
        if has_iid {
            qi_hr = com_call_qi(sink.as_ptr(), &cp_iid, &mut disp_raw);
        }
        if qi_hr < 0 || disp_raw.is_null() {
            qi_hr = com_call_qi(sink.as_ptr(), &IID_IDispatch, &mut disp_raw);
        }
        if qi_hr < 0 {
            continue;
        }
        let Some(disp) = ComPtr::from_raw(disp_raw) else {
            continue;
        };
        if !valid_com_vtable(disp.as_ptr(), 7) {
            continue;
        }
        if let Ok(invoke) = method(disp.as_ptr(), 6) {
            let _ = crate::call_guest9(
                invoke,
                [
                    disp.as_ptr() as u64,
                    u64::from(dispid as u32),
                    &Guid::ZERO as *const Guid as u64,
                    0,
                    DISPATCH_METHOD,
                    &mut dp as *mut DispParams as u64,
                    0,
                    0,
                    0,
                ],
            );
        }
    }
}

unsafe fn fire_event_with_modeless_guard(
    punk: *mut c_void,
    cp: *mut c_void,
    dispid: i32,
    args: &mut [VariantRaw],
) {
    let mut sb_raw: *mut c_void = null_mut();
    let sb = if com_call_qi(punk, &IID_ISHELLBROWSER, &mut sb_raw) >= 0 {
        ComPtr::from_raw(sb_raw).filter(|p| valid_com_vtable(p.as_ptr(), 10))
    } else {
        None
    };
    if let Some(ref browser) = sb {
        let _ = com_call_slot_raw(browser.as_ptr(), 9, &[FALSE as u64]);
    }
    invoke_connection_point_sinks(cp, dispid, args);
    if let Some(ref browser) = sb {
        let _ = com_call_slot_raw(browser.as_ptr(), 9, &[TRUE as u64]);
    }
}

/// `SHDOCVW.#185` (`FireEvent_Quit`, XP SP3 `0x07958a`, WS2003 SP2 `0x042b57`).
pub(super) unsafe extern "win64" fn fire_event_quit(punk: *mut c_void) {
    if !valid_com_vtable(punk, 3) {
        return;
    }
    let mut eds_raw: *mut c_void = null_mut();
    if com_call_qi(punk, &IID_IEXPDISPSUPPORT, &mut eds_raw) < 0 {
        return;
    }
    let Some(eds) = ComPtr::from_raw(eds_raw) else {
        return;
    };
    if !valid_com_vtable(eds.as_ptr(), 4) {
        return;
    }

    let mut cp1_raw: *mut c_void = null_mut();
    let _ = com_call_slot_raw(
        eds.as_ptr(),
        3,
        &[
            &DIID_DWEBBROWSEREVENTS as *const Guid as u64,
            &mut cp1_raw as *mut *mut c_void as u64,
        ],
    );
    let cp1 = ComPtr::from_raw(cp1_raw);

    let mut cp2_raw: *mut c_void = null_mut();
    let _ = com_call_slot_raw(
        eds.as_ptr(),
        3,
        &[
            &DIID_DWEBBROWSEREVENTS2 as *const Guid as u64,
            &mut cp2_raw as *mut *mut c_void as u64,
        ],
    );
    let cp2 = ComPtr::from_raw(cp2_raw);

    drop(eds);

    if let Some(cp) = cp2 {
        fire_event_with_modeless_guard(punk, cp.as_ptr(), DISPID_ONQUIT, &mut []);
    }
    if let Some(cp) = cp1 {
        let mut cancel_arg = [VariantRaw {
            vt: VT_BOOL,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            data0: 0, // VARIANT_FALSE
            data1: 0,
        }];
        fire_event_with_modeless_guard(punk, cp.as_ptr(), DISPID_QUIT, &mut cancel_arg);
    }
}

// ---------------------------------------------------------------------------
// #187 SHDGetPageLocation
// ---------------------------------------------------------------------------

/// Matches retail `?_GetDefaultLocation@@YGJPAGKI@Z` (XP `0x5780f`).
unsafe fn get_default_location_reg(dst: &mut [u16], cch_limit: usize, loc_id: u32) -> HRESULT {
    let root = if loc_id == 3 { HKCU } else { HKLM };
    let key_w = to_wide_z(IE_MAIN_KEY);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(root, key_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return E_FAIL;
    }
    let _key_guard = RegKeyGuard(hkey);

    let val_name = match loc_id {
        2 => "Default_Update_URL",
        3 => "ChannelsURL",
        STDLOC_SEARCH_PAGE => "Default_Search_URL",
        _ => "Default_Page_URL",
    };
    let val_w = to_wide_z(val_name);
    let mut raw_buf = [0u16; INTERNET_MAX_URL_LENGTH];
    let mut cb: u32 = (raw_buf.len() * 2) as u32;
    let mut ty: u32 = 0;
    if RegQueryValueExW(
        hkey,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        raw_buf.as_mut_ptr().cast(),
        &mut cb,
    ) != ERROR_SUCCESS
        || cb < 2
    {
        return E_FAIL;
    }
    let raw_units = (cb as usize / 2).min(raw_buf.len());
    if raw_units < raw_buf.len() {
        raw_buf[raw_units] = 0;
    } else {
        raw_buf[raw_buf.len() - 1] = 0;
    }

    let cap = cch_limit.min(dst.len());
    if cap == 0 {
        return E_FAIL;
    }
    let mut parsed_cap = cap as u32;
    if ParseURLFromOutsideSourceW(
        raw_buf.as_ptr(),
        dst.as_mut_ptr(),
        &mut parsed_cap,
        null_mut(),
    ) == FALSE
    {
        let raw_slice = trim_nul(&raw_buf);
        let n = raw_slice.len().min(cap - 1);
        dst[..n].copy_from_slice(&raw_slice[..n]);
        dst[n] = 0;
    }

    if IsFileUrlW(dst.as_ptr()) != FALSE {
        let mut src_copy = [0u16; INTERNET_MAX_URL_LENGTH];
        let used = trim_nul(dst).len().min(src_copy.len() - 1);
        src_copy[..used].copy_from_slice(&dst[..used]);
        src_copy[used] = 0;
        let mut path_cap = cap as u32;
        let hr = shell32::PathCreateFromUrlW(src_copy.as_ptr(), dst.as_mut_ptr(), &mut path_cap, 0);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

/// Matches retail `?_GetDefaultLocation@@YGJIPAGI@Z` (XP `0x57ae6`).
unsafe fn get_default_location_fallback(id: u32, dst: &mut [u16], cch_limit: usize) -> HRESULT {
    let cap = cch_limit.min(dst.len());
    if cap == 0 {
        return E_FAIL;
    }
    if id == 2 || id == 3 {
        let _ = url_sub::url_sub_load_string(
            null_mut(),
            id + 0x2e4,
            dst.as_mut_ptr(),
            cap as u32,
            0xFFFF_FFFF,
        );
        S_OK
    } else {
        let std_id = if id == 1 {
            STDLOC_SEARCH_PAGE
        } else {
            STDLOC_START_PAGE
        };
        let _ = get_default_location_reg(dst, cap, std_id);
        S_OK
    }
}

/// `SHDOCVW.#187` (`SHDGetPageLocation`, XP SP3 `0x057b30`, WS2003 SP2 `0x0746dd`).
pub(super) unsafe extern "win64" fn shd_get_page_location(
    _hwnd: HWND,
    id: u32,
    psz_path: LPWSTR,
    cch_path: u32,
    ppidl: *mut *mut u8,
) -> HRESULT {
    if ppidl.is_null() || !guest::valid(ppidl as usize, size_of::<*mut u8>(), true) {
        return E_INVALIDARG;
    }
    write_unaligned(ppidl, null_mut());

    let out_cap = if psz_path.is_null() {
        INTERNET_MAX_URL_LENGTH
    } else {
        if cch_path == 0 {
            return E_INVALIDARG;
        }
        let Some(byte_len) = (cch_path as usize).checked_mul(2) else {
            return E_INVALIDARG;
        };
        if !guest::valid(psz_path as usize, byte_len, true) {
            return E_INVALIDARG;
        }
        write_unaligned(psz_path, 0u16);
        (cch_path as usize).min(INTERNET_MAX_URL_LENGTH)
    };

    let mut buf = [0u16; INTERNET_MAX_URL_LENGTH];
    let mut hr = if id == 2 || id == 3 {
        get_default_location_reg(&mut buf, out_cap, id)
    } else {
        let std_id = if id == 1 {
            STDLOC_SEARCH_PAGE
        } else {
            STDLOC_START_PAGE
        };
        url_sub::get_std_location(buf.as_mut_ptr(), out_cap as u32, std_id)
    };

    if hr < 0 {
        hr = get_default_location_fallback(id, &mut buf, out_cap);
        if hr < 0 {
            return hr;
        }
    }

    let mut pidl = create_pidl_from_url_or_path(&buf);
    if pidl.is_null() {
        let _ = get_default_location_fallback(id, &mut buf, out_cap);
        pidl = create_pidl_from_url_or_path(&buf);
    }

    if !psz_path.is_null() {
        write_wide_unaligned(psz_path, cch_path as usize, trim_nul(&buf));
    }

    if !pidl.is_null() {
        write_unaligned(ppidl, pidl);
        S_OK
    } else {
        E_FAIL
    }
}

// ---------------------------------------------------------------------------
// #192 SHGetHistoryPIDL
// ---------------------------------------------------------------------------

/// `SHDOCVW.#192` (`SHGetHistoryPIDL`, XP SP3 `0x01fe5c`, WS2003 SP2 `0x03560d`).
pub(super) unsafe extern "win64" fn sh_get_history_pidl(ppidl: *mut *mut u8) -> HRESULT {
    if ppidl.is_null() || !guest::valid(ppidl as usize, size_of::<*mut u8>(), true) {
        return E_INVALIDARG;
    }
    write_unaligned(ppidl, null_mut());

    let mut dir_buf = [0u16; MAX_PATH_CHARS];
    let hr = shell32::SHGetFolderPathW(
        null_mut(),
        CSIDL_HISTORY_CREATE,
        null_mut(),
        0,
        dir_buf.as_mut_ptr(),
    );
    if hr < 0 || dir_buf[0] == 0 {
        return E_FAIL;
    }

    let mut ini_buf = [0u16; MAX_PATH_CHARS];
    let desktop_ini_w = to_wide_z("desktop.ini");
    let _ = shell32::PathCombineW(
        ini_buf.as_mut_ptr(),
        dir_buf.as_ptr(),
        desktop_ini_w.as_ptr(),
    );
    if ini_buf[0] != 0 && GetFileAttributesW(ini_buf.as_ptr()) == INVALID_FILE_ATTRIBUTES {
        let dir_attrs = GetFileAttributesW(dir_buf.as_ptr());
        if dir_attrs != INVALID_FILE_ATTRIBUTES {
            let _ = SetFileAttributesW(dir_buf.as_ptr(), (dir_attrs & !2) | FILE_ATTRIBUTE_SYSTEM);
        }
        let sec_w = to_wide_z(".ShellClassInfo");
        let confirm_k = to_wide_z("ConfirmFileOp");
        let zero_v = to_wide_z("0");
        let clsid_k = to_wide_z("CLSID");
        let hist_clsid = to_wide_z("{FF393560-C2A7-11CF-BFF4-444553540000}");
        let _ = WritePrivateProfileStringW(
            sec_w.as_ptr(),
            confirm_k.as_ptr(),
            zero_v.as_ptr(),
            ini_buf.as_ptr(),
        );
        let _ = WritePrivateProfileStringW(
            sec_w.as_ptr(),
            clsid_k.as_ptr(),
            hist_clsid.as_ptr(),
            ini_buf.as_ptr(),
        );
    }

    let mut desktop_raw: *mut c_void = null_mut();
    let hr = shell32::SHGetDesktopFolder(&mut desktop_raw);
    if hr < 0 {
        return hr;
    }
    let Some(desktop) = ComPtr::from_raw(desktop_raw) else {
        return E_FAIL;
    };
    if !valid_com_vtable(desktop.as_ptr(), 4) {
        return E_FAIL;
    }

    let mut pidl: *mut u8 = null_mut();
    let parse_hr = com_call_slot_raw(
        desktop.as_ptr(),
        3,
        &[
            0,
            0,
            dir_buf.as_ptr() as u64,
            0,
            addr_of_mut!(pidl) as u64,
            0,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if parse_hr >= 0 && !pidl.is_null() {
        write_unaligned(ppidl, pidl);
        S_OK
    } else if parse_hr < 0 {
        parse_hr
    } else {
        E_FAIL
    }
}

// ---------------------------------------------------------------------------
// #200 SHGetViewStream
// ---------------------------------------------------------------------------

unsafe fn read_reg_dword(root: HANDLE, subkey_w: LPCWSTR, value_w: LPCWSTR) -> Option<u32> {
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(root, subkey_w, 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return None;
    }
    let _g = RegKeyGuard(hkey);
    let mut val: u32 = 0;
    let mut cb: u32 = 4;
    let mut ty: u32 = 0;
    if RegQueryValueExW(
        hkey,
        value_w,
        null_mut(),
        &mut ty,
        (&mut val as *mut u32).cast(),
        &mut cb,
    ) == ERROR_SUCCESS
        && cb == 4
    {
        Some(val)
    } else {
        None
    }
}

unsafe fn clear_bag_slot_values(bags_key: HANDLE, slot_w: LPCWSTR) {
    let mut slot_key: HANDLE = null_mut();
    if RegOpenKeyExW(bags_key, slot_w, 0, KEY_READ_WRITE, &mut slot_key) != ERROR_SUCCESS {
        return;
    }
    let _g = RegKeyGuard(slot_key);
    let mut names: Vec<Vec<u16>> = Vec::new();
    for idx in 0..1024u32 {
        let mut name_buf = [0u16; 128];
        let mut cch: u32 = name_buf.len() as u32;
        let rc = RegEnumValueW(
            slot_key,
            idx,
            name_buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != ERROR_SUCCESS {
            break;
        }
        let n = (cch as usize).min(name_buf.len().saturating_sub(1));
        let mut v = name_buf[..n].to_vec();
        v.push(0);
        names.push(v);
    }
    for name in names {
        let _ = RegDeleteValueW(slot_key, name.as_ptr());
    }
}

/// Registry-backed fallback matching `CLSID_MruLongList` (`HKCU\<pszStreamMRU>`)
/// when no guest COM factory is registered for `CLSID_MruLongList`.
unsafe fn resolve_mru_slot_registry(
    mru_subkey_w: LPCWSTR,
    pidl_bytes: &[u8],
    max_slots: u32,
    allow_create: bool,
) -> Option<(u32, bool)> {
    let mut hkey: HANDLE = null_mut();
    let rc = if allow_create {
        RegCreateKeyExW(
            HKCU,
            mru_subkey_w,
            0,
            null_mut(),
            0,
            KEY_READ_WRITE,
            null_mut(),
            &mut hkey,
            null_mut(),
        )
    } else {
        RegOpenKeyExW(HKCU, mru_subkey_w, 0, KEY_READ, &mut hkey)
    };
    if rc != ERROR_SUCCESS || hkey.is_null() {
        return None;
    }
    let _g = RegKeyGuard(hkey);

    let mru_list_w = to_wide_z("MRUListEx");
    let mut order: Vec<u32> = Vec::new();
    let mut list_cb: u32 = 0;
    if RegQueryValueExW(
        hkey,
        mru_list_w.as_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
        &mut list_cb,
    ) == ERROR_SUCCESS
        && list_cb >= 4
        && (list_cb as usize) <= (MAX_MRU_SLOTS as usize + 1) * 4
    {
        let mut raw = vec![0u8; list_cb as usize];
        if RegQueryValueExW(
            hkey,
            mru_list_w.as_ptr(),
            null_mut(),
            null_mut(),
            raw.as_mut_ptr(),
            &mut list_cb,
        ) == ERROR_SUCCESS
        {
            for chunk in raw[..(list_cb as usize)].chunks_exact(4) {
                let slot = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if slot == u32::MAX {
                    break;
                }
                if !order.contains(&slot) {
                    order.push(slot);
                }
            }
        }
    }

    // Search existing MRU entries for an exact PIDL match.
    for &slot in &order {
        let name_w = to_wide_z(&slot.to_string());
        let mut cb: u32 = 0;
        if RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut cb,
        ) == ERROR_SUCCESS
            && cb as usize == pidl_bytes.len()
        {
            let mut existing = vec![0u8; pidl_bytes.len()];
            if RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                null_mut(),
                null_mut(),
                existing.as_mut_ptr(),
                &mut cb,
            ) == ERROR_SUCCESS
                && existing.as_slice() == pidl_bytes
            {
                if allow_create {
                    order.retain(|&s| s != slot);
                    order.insert(0, slot);
                    let mut out_bytes = Vec::with_capacity((order.len() + 1) * 4);
                    for &s in &order {
                        out_bytes.extend_from_slice(&s.to_le_bytes());
                    }
                    out_bytes.extend_from_slice(&u32::MAX.to_le_bytes());
                    let _ = RegSetValueExW(
                        hkey,
                        mru_list_w.as_ptr(),
                        0,
                        REG_BINARY,
                        out_bytes.as_ptr(),
                        out_bytes.len() as u32,
                    );
                }
                return Some((slot, true));
            }
        }
    }

    if !allow_create {
        return None;
    }

    let limit = max_slots.clamp(1, MAX_MRU_SLOTS);
    let slot = (0..limit)
        .find(|s| !order.contains(s))
        .unwrap_or_else(|| order.pop().unwrap_or(0));

    let name_w = to_wide_z(&slot.to_string());
    if RegSetValueExW(
        hkey,
        name_w.as_ptr(),
        0,
        REG_BINARY,
        pidl_bytes.as_ptr(),
        pidl_bytes.len() as u32,
    ) != ERROR_SUCCESS
    {
        return None;
    }

    order.retain(|&s| s != slot);
    order.insert(0, slot);
    order.truncate(limit as usize);
    let mut out_bytes = Vec::with_capacity((order.len() + 1) * 4);
    for &s in &order {
        out_bytes.extend_from_slice(&s.to_le_bytes());
    }
    out_bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    let _ = RegSetValueExW(
        hkey,
        mru_list_w.as_ptr(),
        0,
        REG_BINARY,
        out_bytes.as_ptr(),
        out_bytes.len() as u32,
    );

    Some((slot, false))
}

/// `SHDOCVW.#200` (`SHGetViewStream`, XP SP3 `0x0b7749`, WS2003 SP2 `0x0bdec1`).
pub(super) unsafe extern "win64" fn sh_get_view_stream(
    pidl: *const u8,
    grf_mode: u32,
    psz_name: LPCWSTR,
    psz_stream_mru: LPCWSTR,
    psz_streams: LPCWSTR,
) -> *mut c_void {
    let Some(pidl_len) = valid_pidl(pidl) else {
        return null_mut();
    };
    let (Ok(Some(name_u)), Ok(Some(mru_u)), Ok(Some(streams_u))) = (
        read_wide_checked(psz_name, MAX_PATH_CHARS),
        read_wide_checked(psz_stream_mru, INTERNET_MAX_URL_LENGTH),
        read_wide_checked(psz_streams, INTERNET_MAX_URL_LENGTH),
    ) else {
        return null_mut();
    };
    if mru_u.is_empty() || streams_u.is_empty() {
        return null_mut();
    }

    let mut name_w = name_u;
    name_w.push(0);
    let mut mru_w = mru_u;
    mru_w.push(0);

    let mru_size_val = to_wide_z("MRU Size");
    let mru_size = read_reg_dword(HKCU, mru_w.as_ptr(), mru_size_val.as_ptr())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_MRU_SIZE)
        .min(MAX_MRU_SLOTS);

    let allow_create = (grf_mode & 3) != 0;

    let mut bags_path: Vec<u16> = EXPLORER_KEY.encode_utf16().collect();
    bags_path.push(b'\\' as u16);
    bags_path.extend_from_slice(&streams_u);
    bags_path.push(0);

    // Prefer guest-registered CLSID_MruLongList if present, else use HKCU MRU fallback.
    let mut mru_obj_raw: *mut c_void = null_mut();
    let clsid_mru = CLSID_MRU_LONG_LIST.to_bytes();
    let iid_mru = IID_IMRUDATALIST.to_bytes();
    let com_hr = shell32::SHCoCreateInstance(
        null(),
        clsid_mru.as_ptr(),
        null_mut(),
        iid_mru.as_ptr(),
        &mut mru_obj_raw,
    );

    let (slot, found, _mru_keepalive) = if com_hr >= 0 {
        let Some(mru_obj) = ComPtr::from_raw(mru_obj_raw) else {
            return null_mut();
        };
        if !valid_com_vtable(mru_obj.as_ptr(), 6) {
            return null_mut();
        }
        // IMruDataList::InitData(uMax, flags=3, hKey=HKCU, pszSubKey, pfnCompare=NULL)
        let init_hr = com_call_slot_raw(
            mru_obj.as_ptr(),
            3,
            &[mru_size as u64, 3, HKCU as u64, mru_w.as_ptr() as u64, 0],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if init_hr < 0 {
            return null_mut();
        }
        let mut found_idx: i32 = 0;
        let find_hr = com_call_slot_raw(
            mru_obj.as_ptr(),
            5,
            &[pidl as u64, pidl_len as u64, addr_of_mut!(found_idx) as u64],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        let found = find_hr >= 0;
        if !found && !allow_create {
            return null_mut();
        }
        let mut slot_out: u32 = 0;
        let add_hr = com_call_slot_raw(
            mru_obj.as_ptr(),
            4,
            &[pidl as u64, pidl_len as u64, addr_of_mut!(slot_out) as u64],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if add_hr < 0 {
            return null_mut();
        }
        (slot_out, found, Some(mru_obj))
    } else {
        let mut pidl_copy = vec![0u8; pidl_len];
        std::ptr::copy_nonoverlapping(pidl, pidl_copy.as_mut_ptr(), pidl_len);
        let Some((slot_out, found)) =
            resolve_mru_slot_registry(mru_w.as_ptr(), &pidl_copy, mru_size, allow_create)
        else {
            return null_mut();
        };
        (slot_out, found, None)
    };

    let mut bags_key: HANDLE = null_mut();
    if RegCreateKeyExW(
        HKCU,
        bags_path.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ_WRITE,
        null_mut(),
        &mut bags_key,
        null_mut(),
    ) != ERROR_SUCCESS
        || bags_key.is_null()
    {
        return null_mut();
    }
    let _bags_guard = RegKeyGuard(bags_key);

    let slot_w = to_wide_z(&slot.to_string());
    if !found {
        clear_bag_slot_values(bags_key, slot_w.as_ptr());
    }

    shcore::SHOpenRegStream2W(bags_key, slot_w.as_ptr(), name_w.as_ptr(), grf_mode)
}

// ---------------------------------------------------------------------------
// #203 NavToUrlUsingIEA & #204 NavToUrlUsingIEW
// ---------------------------------------------------------------------------

/// `SHDOCVW.#204` (`NavToUrlUsingIEW`, XP SP3 `0x0b6fe7`, WS2003 SP2 `0x0bd828`).
pub(super) unsafe extern "win64" fn nav_to_url_using_ie_w(
    psz_url: LPCWSTR,
    f_new_window: u32,
) -> HRESULT {
    let url_units = match read_wide_checked(psz_url, INTERNET_MAX_URL_LENGTH) {
        Ok(Some(u)) => u,
        Ok(None) | Err(()) => return E_INVALIDARG,
    };
    let mut url_z = url_units;
    url_z.push(0);

    if f_new_window == 0 && retail::is_ie_default_browser() != FALSE {
        // Win64 SHELLEXECUTEINFOW (112 bytes): cbSize=112, lpFile=+24, nShow=+48.
        let mut sei = [0u8; 112];
        write_unaligned(sei.as_mut_ptr().cast::<u32>(), 112u32);
        write_unaligned(sei.as_mut_ptr().add(24).cast::<LPCWSTR>(), url_z.as_ptr());
        write_unaligned(sei.as_mut_ptr().add(48).cast::<i32>(), SW_SHOWNORMAL);
        let ok = shell32::ShellExecuteExW(sei.as_mut_ptr());
        return if ok != FALSE { S_OK } else { E_FAIL };
    }

    let mut wb_raw: *mut c_void = null_mut();
    let clsid_ie = CLSID_INTERNET_EXPLORER.to_bytes();
    let iid_wb2 = IID_IWEBBROWSER2.to_bytes();
    let hr = ole32::CoCreateInstance(
        clsid_ie.as_ptr(),
        null_mut(),
        CLSCTX_LOCAL_SERVER,
        iid_wb2.as_ptr(),
        &mut wb_raw,
    );
    if hr < 0 {
        return hr;
    }
    let Some(wb) = ComPtr::from_raw(wb_raw) else {
        return E_FAIL;
    };
    if !valid_com_vtable(wb.as_ptr(), 53) {
        return E_FAIL;
    }

    let bstr = oleaut32::SysAllocString(url_z.as_ptr());
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }

    let v_url = VariantRaw {
        vt: VT_BSTR,
        w_reserved1: 0,
        w_reserved2: 0,
        w_reserved3: 0,
        data0: bstr as u64,
        data1: 0,
    };
    let v_flags = VariantRaw {
        vt: VT_I4,
        w_reserved1: 0,
        w_reserved2: 0,
        w_reserved3: 0,
        data0: 0,
        data1: 0,
    };
    let v_empty = VariantRaw::empty();

    // IWebBrowser2::Navigate2 (slot 52, 0xd0 on x86)
    let _ = com_call_slot_raw(
        wb.as_ptr(),
        52,
        &[
            &v_url as *const VariantRaw as u64,
            &v_flags as *const VariantRaw as u64,
            &v_empty as *const VariantRaw as u64,
            &v_empty as *const VariantRaw as u64,
            &v_empty as *const VariantRaw as u64,
        ],
    );
    // IWebBrowserApp::put_Visible(1) (slot 41, 0xa4 on x86)
    let vis_hr = com_call_slot_raw(wb.as_ptr(), 41, &[1]).map_or(E_FAIL, |v| v as HRESULT);
    oleaut32::SysFreeString(bstr);
    vis_hr
}

/// `SHDOCVW.#203` (`NavToUrlUsingIEA`, XP SP3 `0x0b70c6`, WS2003 SP2 `0x0bd907`).
pub(super) unsafe extern "win64" fn nav_to_url_using_ie_a(
    psz_url: LPCSTR,
    f_new_window: u32,
) -> HRESULT {
    let bytes = match read_ansi_checked(psz_url, INTERNET_MAX_URL_LENGTH) {
        Ok(Some(b)) => b,
        Ok(None) | Err(()) => return E_INVALIDARG,
    };
    let Ok(mut wide) = mb_to_wide(0, 0, &bytes) else {
        return E_INVALIDARG;
    };
    wide.truncate(INTERNET_MAX_URL_LENGTH - 1);
    wide.push(0);
    nav_to_url_using_ie_w(wide.as_ptr(), f_new_window)
}

// ---------------------------------------------------------------------------
// #208 SearchForElementInHead
// ---------------------------------------------------------------------------

/// `SHDOCVW.#208` (`SearchForElementInHead`, XP SP3 `0x0b7ce9`, WS2003 SP2 `0x0be461`).
pub(super) unsafe extern "win64" fn search_for_element_in_head(
    p_doc: *mut c_void,
    psz_attr: LPCWSTR,
    psz_value: LPCWSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !guest::valid(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    write_unaligned(ppv, null_mut());

    if !valid_com_vtable(p_doc, 9)
        || riid.is_null()
        || !guest::valid(riid as usize, size_of::<Guid>(), false)
    {
        return E_INVALIDARG;
    }
    let (Ok(Some(attr_u)), Ok(Some(val_u))) = (
        read_wide_checked(psz_attr, INTERNET_MAX_URL_LENGTH),
        read_wide_checked(psz_value, INTERNET_MAX_URL_LENGTH),
    ) else {
        return E_INVALIDARG;
    };
    let target_iid = read_unaligned(riid);

    let mut attr_z = attr_u;
    attr_z.push(0);
    let bstr_attr = oleaut32::SysAllocString(attr_z.as_ptr());
    if bstr_attr.is_null() {
        return E_OUTOFMEMORY;
    }

    let mut result: HRESULT = E_FAIL;
    let mut coll_raw: *mut c_void = null_mut();
    // IHTMLDocument2::get_all (slot 8)
    let all_hr = com_call_slot_raw(p_doc, 8, &[&mut coll_raw as *mut *mut c_void as u64])
        .map_or(E_FAIL, |v| v as HRESULT);

    if all_hr >= 0 {
        if let Some(coll) = ComPtr::from_raw(coll_raw) {
            if valid_com_vtable(coll.as_ptr(), 12) {
                let mut length: i32 = 0;
                // IHTMLElementCollection::get_length (slot 9)
                let len_hr = com_call_slot_raw(coll.as_ptr(), 9, &[&mut length as *mut i32 as u64])
                    .map_or(E_FAIL, |v| v as HRESULT);
                if len_hr >= 0 && length > 0 {
                    let count = (length as usize).min(65536);
                    let v_empty = VariantRaw::empty();
                    for i in 0..count {
                        let v_idx = VariantRaw {
                            vt: VT_I4,
                            w_reserved1: 0,
                            w_reserved2: 0,
                            w_reserved3: 0,
                            data0: i as u64,
                            data1: 0,
                        };
                        let mut item_raw: *mut c_void = null_mut();
                        // IHTMLElementCollection::item(VARIANT, VARIANT, IDispatch**) (slot 11)
                        // On Win64 & AAPCS64, 24-byte VARIANT by-value args pass by pointer.
                        let item_hr = com_call_slot_raw(
                            coll.as_ptr(),
                            11,
                            &[
                                &v_idx as *const VariantRaw as u64,
                                &v_empty as *const VariantRaw as u64,
                                &mut item_raw as *mut *mut c_void as u64,
                            ],
                        )
                        .map_or(E_FAIL, |v| v as HRESULT);
                        if item_hr != S_OK {
                            continue;
                        }
                        let Some(item) = ComPtr::from_raw(item_raw) else {
                            continue;
                        };
                        if !valid_com_vtable(item.as_ptr(), 3) {
                            continue;
                        }

                        let mut target_raw: *mut c_void = null_mut();
                        if com_call_qi(item.as_ptr(), &target_iid, &mut target_raw) >= 0
                            && !target_raw.is_null()
                        {
                            let mut matched = false;
                            let mut elem_raw: *mut c_void = null_mut();
                            if com_call_qi(item.as_ptr(), &IID_IHTML_ELEMENT, &mut elem_raw) >= 0 {
                                if let Some(elem) = ComPtr::from_raw(elem_raw) {
                                    if valid_com_vtable(elem.as_ptr(), 9) {
                                        let mut attr_val = VariantRaw::empty();
                                        // IHTMLElement::getAttribute(BSTR, LONG, VARIANT*) (slot 8)
                                        let get_hr = com_call_slot_raw(
                                            elem.as_ptr(),
                                            8,
                                            &[
                                                bstr_attr as u64,
                                                0,
                                                &mut attr_val as *mut VariantRaw as u64,
                                            ],
                                        )
                                        .map_or(E_FAIL, |v| v as HRESULT);
                                        if get_hr >= 0
                                            && attr_val.vt == VT_BSTR
                                            && attr_val.data0 != 0
                                        {
                                            if let Ok(Some(got_u)) = read_wide_checked(
                                                attr_val.data0 as LPCWSTR,
                                                INTERNET_MAX_URL_LENGTH,
                                            ) {
                                                if wide_eq_ascii_ci(&got_u, &val_u) {
                                                    matched = true;
                                                }
                                            }
                                        }
                                        let _ = oleaut32::VariantClear(
                                            (&mut attr_val as *mut VariantRaw).cast(),
                                        );
                                    }
                                }
                            }
                            if matched {
                                write_unaligned(ppv, target_raw);
                                result = S_OK;
                                break;
                            } else {
                                com_call_release(target_raw);
                            }
                        } else {
                            // Stop once <BODY> or <FRAMESET> is reached.
                            let mut stop_raw: *mut c_void = null_mut();
                            if com_call_qi(item.as_ptr(), &IID_IHTML_BODY_ELEMENT, &mut stop_raw)
                                >= 0
                            {
                                let _ = ComPtr::from_raw(stop_raw);
                                break;
                            }
                            if com_call_qi(
                                item.as_ptr(),
                                &IID_IHTML_FRAMESET_ELEMENT,
                                &mut stop_raw,
                            ) >= 0
                            {
                                let _ = ComPtr::from_raw(stop_raw);
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    oleaut32::SysFreeString(bstr_attr);
    result
}

// ---------------------------------------------------------------------------
// #209 JITCoCreateInstance
// ---------------------------------------------------------------------------

/// `SHDOCVW.#209` (`JITCoCreateInstance`, XP SP3 `0x0b7e74`, WS2003 SP2 `0x0be5ec`).
pub(super) unsafe extern "win64" fn jit_co_create_instance(
    rclsid: *const Guid,
    p_unk_outer: *mut c_void,
    dw_cls_context: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    hwnd_parent: HWND,
    dw_flags: u32,
) -> HRESULT {
    if ppv.is_null() || !guest::valid(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    write_unaligned(ppv, null_mut());
    if rclsid.is_null()
        || !guest::valid(rclsid as usize, size_of::<Guid>(), false)
        || riid.is_null()
        || !guest::valid(riid as usize, size_of::<Guid>(), false)
    {
        return E_INVALIDARG;
    }

    let clsid = read_unaligned(rclsid);
    let iid = read_unaligned(riid);

    let spec = UClsSpecClsid {
        tyspec: 0, // TYSPEC_CLSID
        _pad: 0,
        clsid,
    };
    let mut query = [0u32; 8];
    let hr = urlmon::FaultInIEFeature(
        hwnd_parent,
        (&spec as *const UClsSpecClsid).cast(),
        query.as_mut_ptr().cast(),
        dw_flags,
    );
    if hr < 0 {
        return hr;
    }

    let clsid_bytes = clsid.to_bytes();
    let iid_bytes = iid.to_bytes();
    ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        p_unk_outer,
        dw_cls_context,
        iid_bytes.as_ptr(),
        ppv,
    )
}

// ---------------------------------------------------------------------------
// #211 ClearAutoSuggestForForms
// ---------------------------------------------------------------------------

unsafe fn pstore_read_item_blob(
    pstore: *mut c_void,
    item_name_w: LPCWSTR,
    prompt: *const pstorec::PstPromptInfo,
) -> Option<Vec<u8>> {
    if !valid_com_vtable(pstore, 18) {
        return None;
    }
    let read_fn = method(pstore, 17).ok()?;
    let mut cb: u32 = 0;
    let mut pb: *mut u8 = null_mut();
    let hr = crate::call_guest9(
        read_fn,
        [
            pstore as u64,
            pstorec::PST_KEY_CURRENT_USER as u64,
            &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
            &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
            item_name_w as u64,
            &mut cb as *mut u32 as u64,
            &mut pb as *mut *mut u8 as u64,
            prompt as u64,
            0,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if hr < 0 || pb.is_null() {
        if !pb.is_null() {
            ole32::CoTaskMemFree(pb.cast());
        }
        return None;
    }
    let len = (cb as usize).min(65536);
    let mut out = vec![0u8; len];
    if len > 0 && guest::valid(pb as usize, len, false) {
        std::ptr::copy_nonoverlapping(pb, out.as_mut_ptr(), len);
    }
    ole32::CoTaskMemFree(pb.cast());
    Some(out)
}

fn wick_index_flags(blob: &[u8]) -> Option<u64> {
    if blob.len() < WICK_HEADER_SIZE as usize {
        return None;
    }
    let magic = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]);
    let hdr_size = u32::from_le_bytes([blob[4], blob[5], blob[6], blob[7]]);
    if magic != WICK_MAGIC || hdr_size != WICK_HEADER_SIZE {
        return None;
    }
    Some(u64::from_le_bytes([
        blob[0x10], blob[0x11], blob[0x12], blob[0x13], blob[0x14], blob[0x15], blob[0x16],
        blob[0x17],
    ]))
}

/// `SHDOCVW.#211` (`ClearAutoSuggestForForms`, XP SP3 `0x07cc71`, WS2003 SP2 `0x090aa4`).
///
/// `dw_clear`: `0` = all forms & passwords + `IntelliForms` key, `1` = forms only,
/// `2` = passwords + `IntelliForms` key.
pub(super) unsafe extern "win64" fn clear_auto_suggest_for_forms(dw_clear: u32) -> HRESULT {
    if dw_clear > 2 {
        return E_INVALIDARG;
    }

    let mut pstore_raw: *mut c_void = null_mut();
    let hr = pstorec::PStoreCreateInstance(&mut pstore_raw, null(), null_mut(), 0);
    if hr < 0 {
        return hr;
    }
    let Some(pstore) = ComPtr::from_raw(pstore_raw) else {
        return E_FAIL;
    };
    if !valid_com_vtable(pstore.as_ptr(), 22) {
        return E_FAIL;
    }

    let mut disp_name = to_wide_z("Internet Explorer");
    let type_info = pstorec::PstTypeInfo {
        cb_size: size_of::<pstorec::PstTypeInfo>() as u32,
        _pad0: 0,
        sz_display_name: disp_name.as_mut_ptr(),
    };
    let ct_hr = com_call_slot_raw(
        pstore.as_ptr(),
        6,
        &[
            pstorec::PST_KEY_CURRENT_USER as u64,
            &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
            &type_info as *const pstorec::PstTypeInfo as u64,
            0,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if ct_hr < 0 && ct_hr != pstorec::PST_E_TYPE_EXISTS {
        return ct_hr;
    }

    let cs_hr = com_call_slot_raw(
        pstore.as_ptr(),
        9,
        &[
            pstorec::PST_KEY_CURRENT_USER as u64,
            &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
            &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
            &type_info as *const pstorec::PstTypeInfo as u64,
            0,
            0,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    if cs_hr < 0 && cs_hr != pstorec::PST_E_TYPE_EXISTS {
        return cs_hr;
    }

    let prompt = pstorec::PstPromptInfo {
        cb_size: size_of::<pstorec::PstPromptInfo>() as u32,
        dw_prompt_flags: 0,
        hwnd_app: null_mut(),
        sz_prompt: null(),
    };
    let string_data_u: Vec<u16> = "StringData".encode_utf16().collect();
    let string_index_u: Vec<u16> = "StringIndex".encode_utf16().collect();

    for _ in 0..64 {
        let mut enum_raw: *mut c_void = null_mut();
        let enum_hr = com_call_slot_raw(
            pstore.as_ptr(),
            21,
            &[
                pstorec::PST_KEY_CURRENT_USER as u64,
                &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                0,
                &mut enum_raw as *mut *mut c_void as u64,
            ],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if enum_hr < 0 {
            break;
        }
        let Some(penum) = ComPtr::from_raw(enum_raw) else {
            break;
        };
        if !valid_com_vtable(penum.as_ptr(), 4) {
            break;
        }

        let mut batch: [LPWSTR; 256] = [null_mut(); 256];
        let mut fetched: u32 = 0;
        let _ = com_call_slot_raw(
            penum.as_ptr(),
            3,
            &[
                batch.len() as u64,
                batch.as_mut_ptr() as u64,
                &mut fetched as *mut u32 as u64,
            ],
        );

        let count = (fetched as usize).min(batch.len());
        let mut deleted_any = false;
        for &item_ptr in &batch[..count] {
            if item_ptr.is_null() {
                continue;
            }
            if let Ok(Some(name_u)) = read_wide_checked(item_ptr, INTERNET_MAX_URL_LENGTH) {
                let should_delete = if dw_clear == 0 {
                    true
                } else {
                    let index_name_w: Vec<u16> = if let Some(colon) =
                        name_u.iter().rposition(|&u| u == b':' as u16)
                    {
                        let suffix = &name_u[colon + 1..];
                        if wide_eq_ascii_ci(suffix, &string_data_u) {
                            let mut v = Vec::with_capacity(colon + 1 + string_index_u.len() + 1);
                            v.extend_from_slice(&name_u[..=colon]);
                            v.extend_from_slice(&string_index_u);
                            v.push(0);
                            v
                        } else {
                            let mut v = name_u.clone();
                            v.push(0);
                            v
                        }
                    } else {
                        let mut v = name_u.clone();
                        v.push(0);
                        v
                    };

                    match pstore_read_item_blob(pstore.as_ptr(), index_name_w.as_ptr(), &prompt) {
                        Some(blob) => match wick_index_flags(&blob) {
                            Some(flags) => {
                                let is_password = (flags & 1) != 0;
                                (is_password && dw_clear == 2) || (!is_password && dw_clear == 1)
                            }
                            None => false,
                        },
                        // Unreadable/orphaned entry is removed, matching retail XP SP3.
                        None => true,
                    }
                };

                if should_delete {
                    let del_hr = com_call_slot_raw(
                        pstore.as_ptr(),
                        16,
                        &[
                            pstorec::PST_KEY_CURRENT_USER as u64,
                            &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                            &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                            item_ptr as u64,
                            &prompt as *const pstorec::PstPromptInfo as u64,
                            0,
                        ],
                    )
                    .map_or(E_FAIL, |v| v as HRESULT);
                    if del_hr >= 0 {
                        deleted_any = true;
                    }
                }
            }
            ole32::CoTaskMemFree(item_ptr.cast());
        }

        if count < batch.len() || !deleted_any {
            break;
        }
    }

    if dw_clear == 0 {
        let _ = com_call_slot_raw(
            pstore.as_ptr(),
            11,
            &[
                pstorec::PST_KEY_CURRENT_USER as u64,
                &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                0,
            ],
        );
        let _ = com_call_slot_raw(
            pstore.as_ptr(),
            8,
            &[
                pstorec::PST_KEY_CURRENT_USER as u64,
                &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                0,
            ],
        );
    }

    if dw_clear == 0 || dw_clear == 2 {
        let key_w = to_wide_z(IE_INTELLIFORMS_KEY);
        let _ = shcore::SHDeleteKeyW(HKCU, key_w.as_ptr());
    }

    S_OK
}

// ---------------------------------------------------------------------------
// #212 GetLinkInfo
// ---------------------------------------------------------------------------

unsafe fn may_be_unavailable_offline(url_w: LPCWSTR) -> bool {
    let mut comp = winhttp::URL_COMPONENTSW {
        dw_struct_size: size_of::<winhttp::URL_COMPONENTSW>() as u32,
        lpsz_scheme: null_mut(),
        dw_scheme_length: 0,
        n_scheme: 0,
        lpsz_host_name: null_mut(),
        dw_host_name_length: 0,
        n_port: 0,
        lpsz_user_name: null_mut(),
        dw_user_name_length: 0,
        lpsz_password: null_mut(),
        dw_password_length: 0,
        lpsz_url_path: null_mut(),
        dw_url_path_length: 0,
        lpsz_extra_info: null_mut(),
        dw_extra_info_length: 0,
    };
    if winhttp::InternetCrackUrlW(url_w, 0, 0, &mut comp) == FALSE {
        return false;
    }
    // INTERNET_SCHEME_FTP(1), GOPHER(2), HTTP(3), HTTPS(4)
    matches!(comp.n_scheme, 1..=4)
}

unsafe fn resolve_link_target_url(psf: *mut c_void, pidl: *const u8) -> Result<Vec<u16>, HRESULT> {
    if !psf.is_null() {
        if !valid_com_vtable(psf, 12) {
            return Err(E_INVALIDARG);
        }
        let mut strret = [0u64; 34];
        let hr = com_call_slot_raw(
            psf,
            11,
            &[
                pidl as u64,
                SHGDN_FORPARSING as u64,
                strret.as_mut_ptr() as u64,
            ],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if hr < 0 {
            return Err(hr);
        }
        let mut out = [0u16; INTERNET_MAX_URL_LENGTH];
        let conv = shlwapi::StrRetToBufW(
            strret.as_mut_ptr().cast(),
            pidl,
            out.as_mut_ptr(),
            out.len() as u32,
        );
        if conv < 0 {
            return Err(conv);
        }
        let slice = trim_nul(&out);
        if slice.is_empty() {
            return Err(E_FAIL);
        }
        return Ok(slice.to_vec());
    }

    if let Some(url) = extract_url_from_ie_pidl(pidl) {
        return Ok(url);
    }

    let mut out = [0u16; INTERNET_MAX_URL_LENGTH];
    let hr = shell_helpers::ie_get_name_and_flags(
        pidl,
        SHGDN_FORPARSING,
        out.as_mut_ptr(),
        out.len() as u32,
        null_mut(),
    );
    if hr < 0 {
        return Err(hr);
    }
    let slice = trim_nul(&out);
    if slice.is_empty() {
        Err(E_FAIL)
    } else {
        Ok(slice.to_vec())
    }
}

/// `SHDOCVW.#212` (`GetLinkInfo`, XP SP3 `0x0b82ad`, WS2003 SP2 `0x047123`).
pub(super) unsafe extern "win64" fn get_link_info(
    psf: *mut c_void,
    pidl: *const u8,
    pf_available: *mut BOOL,
    pf_sticky: *mut BOOL,
) -> HRESULT {
    if !pf_available.is_null() {
        if !guest::valid(pf_available as usize, size_of::<BOOL>(), true) {
            return E_INVALIDARG;
        }
        write_unaligned(pf_available, TRUE);
    }
    if !pf_sticky.is_null() {
        if !guest::valid(pf_sticky as usize, size_of::<BOOL>(), true) {
            return E_INVALIDARG;
        }
        write_unaligned(pf_sticky, FALSE);
    }
    if valid_pidl(pidl).is_none() {
        return E_INVALIDARG;
    }

    let url_units = match resolve_link_target_url(psf, pidl) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let mut url_w = url_units;
    url_w.push(0);

    let (mut url_a, _) = match wide_to_mb(0, 0, &url_w[..url_w.len() - 1], None) {
        Ok(pair) => pair,
        Err(_) => return E_FAIL,
    };
    url_a.push(0);

    let mut buf = vec![0u8; 1024];
    let mut cb = buf.len() as u32;
    let mut cached = wininet::GetUrlCacheEntryInfoExA(
        url_a.as_ptr(),
        buf.as_mut_ptr(),
        &mut cb,
        null_mut(),
        null_mut(),
        null_mut(),
        0,
    ) != FALSE;

    if !cached && GetLastError() == ERROR_INSUFFICIENT_BUFFER && cb > 0 && cb <= 65536 {
        buf.resize(cb as usize, 0);
        cached = wininet::GetUrlCacheEntryInfoExA(
            url_a.as_ptr(),
            buf.as_mut_ptr(),
            &mut cb,
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        ) != FALSE;
    }

    if !pf_available.is_null()
        && SHIsGlobalOffline() != FALSE
        && may_be_unavailable_offline(url_w.as_ptr())
        && !cached
    {
        write_unaligned(pf_available, FALSE);
    }

    // Win64 INTERNET_CACHE_ENTRY_INFOA::dwCacheEntryType sits at offset +24.
    if !pf_sticky.is_null() && cached && buf.len() >= 28 {
        let entry_type = read_unaligned(buf.as_ptr().add(24).cast::<u32>());
        if (entry_type & STICKY_CACHE_ENTRY) != 0 {
            write_unaligned(pf_sticky, TRUE);
        }
    }

    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::SetShellOfflineState;
    use super::*;
    use crate::com::{
        com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, IID_IClassFactory,
        IID_IUnknown,
    };
    use crate::types::{E_NOINTERFACE, FILETIME, S_FALSE};
    use crate::user32::class::{RegisterClassW, UnregisterClassW, WNDCLASS};
    use crate::user32::defproc::DefWindowProcW;
    use crate::user32::window::{CreateWindowExW, DestroyWindow};
    use crate::user32::{LRESULT, WPARAM};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;

    const STGM_READ: u32 = 0x0;
    const STGM_WRITE: u32 = 0x1;
    const STGM_READWRITE: u32 = 0x2;
    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const REG_SZ: u32 = 1;
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const REGCLS_MULTIPLEUSE: u32 = 1;

    static IE107_TEST_LOCK: Mutex<()> = Mutex::new(());

    unsafe fn set_reg_sz(root: HANDLE, subkey: &str, name: &str, val: &str) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = to_wide_z(subkey);
        let name_w = to_wide_z(name);
        let val_w = to_wide_z(val);
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_READ_WRITE,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let _g = RegKeyGuard(hkey);
        let bytes: Vec<u8> = val_w.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            ERROR_SUCCESS
        );
    }

    unsafe fn del_reg_val(root: HANDLE, subkey: &str, name: &str) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = to_wide_z(subkey);
        let name_w = to_wide_z(name);
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ_WRITE, &mut hkey) == ERROR_SUCCESS {
            let _ = RegDeleteValueW(hkey, name_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    #[test]
    fn ordinal_only_registration_matches_wine12_spec() {
        for (ord, ptr, hidden_name) in [
            (
                139u16,
                open_pidl_order_stream as *const (),
                "OpenPidlOrderStream",
            ),
            (162, cdde_auto_navigate as *const (), "CDDEAuto_Navigate"),
            (185, fire_event_quit as *const (), "FireEvent_Quit"),
            (
                187,
                shd_get_page_location as *const (),
                "SHDGetPageLocation",
            ),
            (192, sh_get_history_pidl as *const (), "SHGetHistoryPIDL"),
            (200, sh_get_view_stream as *const (), "SHGetViewStream"),
            (203, nav_to_url_using_ie_a as *const (), "NavToUrlUsingIEA"),
            (204, nav_to_url_using_ie_w as *const (), "NavToUrlUsingIEW"),
            (
                208,
                search_for_element_in_head as *const (),
                "SearchForElementInHead",
            ),
            (
                209,
                jit_co_create_instance as *const (),
                "JITCoCreateInstance",
            ),
            (
                211,
                clear_auto_suggest_for_forms as *const (),
                "ClearAutoSuggestForForms",
            ),
            (212, get_link_info as *const (), "GetLinkInfo"),
        ] {
            assert_eq!(crate::lookup_ordinal("shdocvw.dll", ord), Some(ptr));
            assert!(crate::lookup("shdocvw.dll", hidden_name).is_none());
            assert!(crate::lookup("shdocvw.dll", &format!("#{ord}")).is_none());
        }
    }

    #[test]
    fn open_pidl_order_stream_roundtrips_registry_order_stream() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pf_ie107_ord_{}_{nonce}", std::process::id()));
        let sub = dir.join("SubMenu");
        std::fs::create_dir_all(&sub).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Ie107Ord", &dir);

        unsafe {
            // Invalid pointers must return NULL safely.
            assert!(open_pidl_order_stream(
                0x12345usize as *const u8,
                null(),
                b"\\MenuOrder\\Test\0".as_ptr(),
                STGM_READ
            )
            .is_null());
            assert!(
                open_pidl_order_stream(null(), null(), 0x1234usize as LPCSTR, STGM_READ).is_null()
            );

            let root_pidl = shell32::ILCreateFromPathW(to_wide_z(r"Q:\Ie107Ord").as_ptr());
            let sub_pidl = shell32::ILCreateFromPathW(to_wide_z(r"Q:\Ie107Ord\SubMenu").as_ptr());
            assert!(!root_pidl.is_null() && !sub_pidl.is_null());

            let reg_suffix = format!("\\MenuOrder\\Ie107Test_{nonce}\0");
            let full_reg = format!("{EXPLORER_KEY}\\MenuOrder\\Ie107Test_{nonce}");

            // Reading nonexistent Order stream fails cleanly.
            assert!(
                open_pidl_order_stream(root_pidl, sub_pidl, reg_suffix.as_ptr(), STGM_READ)
                    .is_null()
            );

            // Write payload and close stream, then read back.
            let stm_w =
                open_pidl_order_stream(root_pidl, sub_pidl, reg_suffix.as_ptr(), STGM_WRITE);
            assert!(!stm_w.is_null());
            let payload = b"IE107-ORDER-DATA";
            let mut written: u32 = 0;
            let hr_w = com_call_slot_raw(
                stm_w,
                4,
                &[
                    payload.as_ptr() as u64,
                    payload.len() as u64,
                    &mut written as *mut u32 as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_w, S_OK);
            assert_eq!(written as usize, payload.len());
            com_call_release(stm_w);

            let stm_r = open_pidl_order_stream(root_pidl, sub_pidl, reg_suffix.as_ptr(), STGM_READ);
            assert!(!stm_r.is_null());
            let mut read_buf = [0u8; 32];
            let mut read_n: u32 = 0;
            let hr_r = com_call_slot_raw(
                stm_r,
                3,
                &[
                    read_buf.as_mut_ptr() as u64,
                    payload.len() as u64,
                    &mut read_n as *mut u32 as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_r, S_OK);
            assert_eq!(&read_buf[..read_n as usize], payload);
            com_call_release(stm_r);

            shell32::ILFree(root_pidl);
            shell32::ILFree(sub_pidl);
            let _ = shcore::SHDeleteKeyW(HKCU, to_wide_z(&full_reg).as_ptr());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    static DDE_SEEN_GET: AtomicU32 = AtomicU32::new(0);
    static DDE_SEEN_NAV: AtomicU32 = AtomicU32::new(0);
    static DDE_URL_MATCH: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn dde_test_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_IEDDE_DISPATCH {
            if wp == 2 {
                DDE_SEEN_GET.fetch_add(1, Ordering::SeqCst);
                let out_bstr = lp as *mut LPWSTR;
                if !out_bstr.is_null() {
                    write_unaligned(out_bstr, null_mut());
                }
                return S_OK as LRESULT;
            }
            if wp == 1 {
                DDE_SEEN_NAV.fetch_add(1, Ordering::SeqCst);
                let params = lp as *const DdeNavParams;
                if !params.is_null() {
                    let url_ptr = read_unaligned(params).psz_url;
                    if let Ok(Some(u)) = read_wide_checked(url_ptr, 256) {
                        if String::from_utf16_lossy(&u) == "https://ie107.example/dde" {
                            DDE_URL_MATCH.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
                return S_OK as LRESULT;
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    #[test]
    fn cdde_auto_navigate_dispatches_to_existing_window_and_rejects_bad_args() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let url = to_wide_z("https://ie107.example/dde");
            assert_eq!(
                cdde_auto_navigate(url.as_ptr(), null_mut(), 0),
                E_INVALIDARG
            );
            let mut hwnd: HWND = null_mut();
            assert_eq!(cdde_auto_navigate(null(), &mut hwnd, 0), E_OUTOFMEMORY);
            assert_eq!(
                cdde_auto_navigate(0x1234usize as LPCWSTR, &mut hwnd, 0),
                E_INVALIDARG
            );
            assert_eq!(
                cdde_auto_navigate(url.as_ptr(), 0x1234usize as *mut HWND, 0),
                E_INVALIDARG
            );
            // Forced new frame without SHOpenNewFrame host returns honest E_FAIL.
            hwnd = null_mut();
            assert_eq!(cdde_auto_navigate(url.as_ptr(), &mut hwnd, 1), E_FAIL);

            let class_w = to_wide_z("Ie107DdeTestWnd");
            let wndproc = crate::user32::register_typed_host_wndproc(dde_test_wndproc);
            let wc = WNDCLASS {
                style: 0,
                wndproc,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: class_w.as_ptr() as usize,
            };
            let _ = RegisterClassW(&wc);
            let w = CreateWindowExW(
                0,
                class_w.as_ptr(),
                to_wide_z("Ie107").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                0,
                0,
                120,
                80,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!w.is_null());

            DDE_SEEN_GET.store(0, Ordering::SeqCst);
            DDE_SEEN_NAV.store(0, Ordering::SeqCst);
            DDE_URL_MATCH.store(0, Ordering::SeqCst);

            let mut target_buf = [0u8; 16];
            let unaligned_phwnd = target_buf.as_mut_ptr().add(1).cast::<HWND>();
            write_unaligned(unaligned_phwnd, w);

            assert_eq!(cdde_auto_navigate(url.as_ptr(), unaligned_phwnd, 0), S_OK);
            assert_eq!(DDE_SEEN_GET.load(Ordering::SeqCst), 1);
            assert_eq!(DDE_SEEN_NAV.load(Ordering::SeqCst), 1);
            assert_eq!(DDE_URL_MATCH.load(Ordering::SeqCst), 1);

            DestroyWindow(w);
            let _ = UnregisterClassW(class_w.as_ptr(), null_mut());
        }
    }

    // ---- Mock COM objects for #185 FireEvent_Quit ----

    struct QuitSinkInner {
        on_quit_count: AtomicU32,
        quit_count: AtomicU32,
        last_cancel_vt: AtomicU32,
    }

    static QUIT_SINK_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

    unsafe extern "win64" fn quit_sink_qi(
        this: *mut ComObj<QuitSinkInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_IDispatch,
                DIID_DWEBBROWSEREVENTS,
                DIID_DWEBBROWSEREVENTS2,
            ],
        )
    }

    unsafe extern "win64" fn quit_sink_stub() -> HRESULT {
        E_FAIL
    }

    unsafe extern "win64" fn quit_sink_invoke(
        this: *mut ComObj<QuitSinkInner>,
        dispid: i32,
        _riid: *const Guid,
        _lcid: u32,
        _flags: u16,
        params: *mut DispParams,
        _res: *mut c_void,
        _excep: *mut c_void,
        _arg_err: *mut u32,
    ) -> HRESULT {
        if dispid == DISPID_ONQUIT {
            (*this).inner.on_quit_count.fetch_add(1, Ordering::SeqCst);
            S_OK
        } else if dispid == DISPID_QUIT {
            (*this).inner.quit_count.fetch_add(1, Ordering::SeqCst);
            if !params.is_null() {
                let dp = read_unaligned(params);
                if dp.c_args == 1 && !dp.rgvarg.is_null() {
                    let arg = read_unaligned(dp.rgvarg);
                    (*this)
                        .inner
                        .last_cancel_vt
                        .store(arg.vt as u32, Ordering::SeqCst);
                }
            }
            S_OK
        } else {
            E_FAIL
        }
    }

    struct QuitEnumInner {
        sink: *mut c_void,
        done: AtomicU32,
    }

    static QUIT_ENUM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

    unsafe extern "win64" fn quit_enum_qi(
        this: *mut ComObj<QuitEnumInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IUnknown])
    }

    unsafe extern "win64" fn quit_enum_next(
        this: *mut ComObj<QuitEnumInner>,
        c: u32,
        out: *mut ConnectData,
        fetched: *mut u32,
    ) -> HRESULT {
        if c == 0 || (*this).inner.done.swap(1, Ordering::SeqCst) != 0 {
            if !fetched.is_null() {
                write_unaligned(fetched, 0);
            }
            return S_FALSE;
        }
        let sink = (*this).inner.sink;
        com_add_ref(sink.cast::<ComObj<QuitSinkInner>>());
        write_unaligned(
            out,
            ConnectData {
                p_unk: sink,
                dw_cookie: 1,
                _pad: 0,
            },
        );
        if !fetched.is_null() {
            write_unaligned(fetched, 1);
        }
        S_OK
    }

    struct QuitCpInner {
        iid: Guid,
        sink: *mut c_void,
    }

    static QUIT_CP_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

    unsafe extern "win64" fn quit_cp_qi(
        this: *mut ComObj<QuitCpInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IUnknown])
    }

    unsafe extern "win64" fn quit_cp_get_iid(
        this: *mut ComObj<QuitCpInner>,
        out: *mut Guid,
    ) -> HRESULT {
        write_unaligned(out, (*this).inner.iid);
        S_OK
    }

    unsafe extern "win64" fn quit_cp_enum(
        this: *mut ComObj<QuitCpInner>,
        pp_enum: *mut *mut c_void,
    ) -> HRESULT {
        let vtbl = register_vtable_once(&QUIT_ENUM_VTBL, || {
            [
                quit_enum_qi as *const () as usize,
                com_add_ref::<QuitEnumInner> as *const () as usize,
                com_release::<QuitEnumInner> as *const () as usize,
                quit_enum_next as *const () as usize,
                quit_sink_stub as *const () as usize,
                quit_sink_stub as *const () as usize,
                quit_sink_stub as *const () as usize,
            ]
        });
        let obj = ComObj::new(
            vtbl,
            QuitEnumInner {
                sink: (*this).inner.sink,
                done: AtomicU32::new(0),
            },
        );
        write_unaligned(pp_enum, obj.cast());
        S_OK
    }

    struct QuitEdsInner {
        cp1: *mut c_void,
        cp2: *mut c_void,
    }

    static QUIT_EDS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn quit_eds_qi(
        this: *mut ComObj<QuitEdsInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IEXPDISPSUPPORT])
    }

    unsafe extern "win64" fn quit_eds_find_cp(
        this: *mut ComObj<QuitEdsInner>,
        riid: *const Guid,
        pp_cp: *mut *mut c_void,
    ) -> HRESULT {
        let g = read_unaligned(riid);
        let chosen = if g == DIID_DWEBBROWSEREVENTS {
            (*this).inner.cp1
        } else if g == DIID_DWEBBROWSEREVENTS2 {
            (*this).inner.cp2
        } else {
            return E_NOINTERFACE;
        };
        com_add_ref(chosen.cast::<ComObj<QuitCpInner>>());
        write_unaligned(pp_cp, chosen);
        S_OK
    }

    #[test]
    fn fire_event_quit_dispatches_onquit_and_quit_events() {
        unsafe {
            fire_event_quit(null_mut());
            fire_event_quit(0x1234usize as *mut c_void);

            let sink_vtbl = register_vtable_once(&QUIT_SINK_VTBL, || {
                [
                    quit_sink_qi as *const () as usize,
                    com_add_ref::<QuitSinkInner> as *const () as usize,
                    com_release::<QuitSinkInner> as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_invoke as *const () as usize,
                ]
            });
            let sink = ComObj::new(
                sink_vtbl,
                QuitSinkInner {
                    on_quit_count: AtomicU32::new(0),
                    quit_count: AtomicU32::new(0),
                    last_cancel_vt: AtomicU32::new(0),
                },
            );
            let cp_vtbl = register_vtable_once(&QUIT_CP_VTBL, || {
                [
                    quit_cp_qi as *const () as usize,
                    com_add_ref::<QuitCpInner> as *const () as usize,
                    com_release::<QuitCpInner> as *const () as usize,
                    quit_cp_get_iid as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_cp_enum as *const () as usize,
                ]
            });
            let cp1 = ComObj::new(
                cp_vtbl,
                QuitCpInner {
                    iid: DIID_DWEBBROWSEREVENTS,
                    sink: sink.cast(),
                },
            );
            let cp2 = ComObj::new(
                cp_vtbl,
                QuitCpInner {
                    iid: DIID_DWEBBROWSEREVENTS2,
                    sink: sink.cast(),
                },
            );
            let eds_vtbl = register_vtable_once(&QUIT_EDS_VTBL, || {
                [
                    quit_eds_qi as *const () as usize,
                    com_add_ref::<QuitEdsInner> as *const () as usize,
                    com_release::<QuitEdsInner> as *const () as usize,
                    quit_eds_find_cp as *const () as usize,
                ]
            });
            let eds = ComObj::new(
                eds_vtbl,
                QuitEdsInner {
                    cp1: cp1.cast(),
                    cp2: cp2.cast(),
                },
            );

            fire_event_quit(eds.cast());
            assert_eq!((*sink).inner.on_quit_count.load(Ordering::SeqCst), 1);
            assert_eq!((*sink).inner.quit_count.load(Ordering::SeqCst), 1);
            assert_eq!(
                (*sink).inner.last_cancel_vt.load(Ordering::SeqCst),
                VT_BOOL as u32
            );

            com_release(eds);
            com_release(cp1);
            com_release(cp2);
            com_release(sink);
        }
    }

    #[test]
    fn shd_get_page_location_and_sh_get_history_pidl_resolve_pidls() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _profile = crate::path::tests::temp_mount(r"C:\users");
        unsafe {
            // #187 negative checks
            assert_eq!(
                shd_get_page_location(null_mut(), 0, null_mut(), 0, null_mut()),
                E_INVALIDARG
            );
            let mut pidl: *mut u8 = null_mut();
            let mut path_buf = [0u16; 260];
            assert_eq!(
                shd_get_page_location(null_mut(), 0, path_buf.as_mut_ptr(), 0, &mut pidl),
                E_INVALIDARG
            );

            // #187 positive: id=3 (ChannelsURL in HKCU)
            set_reg_sz(HKCU, IE_MAIN_KEY, "ChannelsURL", "https://ie107.example/ch");
            assert_eq!(
                shd_get_page_location(
                    null_mut(),
                    3,
                    path_buf.as_mut_ptr(),
                    path_buf.len() as u32,
                    &mut pidl,
                ),
                S_OK
            );
            assert!(!pidl.is_null());
            let got = String::from_utf16_lossy(trim_nul(&path_buf));
            assert_eq!(got, "https://ie107.example/ch");
            shell32::ILFree(pidl);
            del_reg_val(HKCU, IE_MAIN_KEY, "ChannelsURL");

            // #192 negative + positive
            assert_eq!(sh_get_history_pidl(null_mut()), E_INVALIDARG);
            assert_eq!(
                sh_get_history_pidl(0x1234usize as *mut *mut u8),
                E_INVALIDARG
            );

            let mut hist_pidl: *mut u8 = null_mut();
            assert_eq!(sh_get_history_pidl(&mut hist_pidl), S_OK);
            assert!(!hist_pidl.is_null());
            assert!(valid_pidl(hist_pidl).is_some());
            shell32::ILFree(hist_pidl);
        }
    }

    #[test]
    fn sh_get_view_stream_roundtrips_bag_stream() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        unsafe {
            let mru_sub = format!(r"Software\Microsoft\Windows\ShellNoRoam\Ie107Mru_{nonce}");
            let bags_sub = format!("Ie107Bags_{nonce}");
            let mru_w = to_wide_z(&mru_sub);
            let bags_w = to_wide_z(&bags_sub);
            let name_w = to_wide_z("ViewState");

            assert!(sh_get_view_stream(
                null(),
                STGM_READ,
                name_w.as_ptr(),
                mru_w.as_ptr(),
                bags_w.as_ptr()
            )
            .is_null());

            let pidl = alloc_url_pidl_wide(&to_wide_z("https://ie107.example/bag"));
            assert!(!pidl.is_null());

            // Read before creation returns NULL.
            assert!(sh_get_view_stream(
                pidl,
                STGM_READ,
                name_w.as_ptr(),
                mru_w.as_ptr(),
                bags_w.as_ptr()
            )
            .is_null());

            let stm_w = sh_get_view_stream(
                pidl,
                STGM_READWRITE,
                name_w.as_ptr(),
                mru_w.as_ptr(),
                bags_w.as_ptr(),
            );
            assert!(!stm_w.is_null());
            let payload = b"BAG-VIEW-107";
            let mut written: u32 = 0;
            let hr = com_call_slot_raw(
                stm_w,
                4,
                &[
                    payload.as_ptr() as u64,
                    payload.len() as u64,
                    &mut written as *mut u32 as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            com_call_release(stm_w);

            let stm_r = sh_get_view_stream(
                pidl,
                STGM_READ,
                name_w.as_ptr(),
                mru_w.as_ptr(),
                bags_w.as_ptr(),
            );
            assert!(!stm_r.is_null());
            let mut out = [0u8; 32];
            let mut read_n: u32 = 0;
            let hr = com_call_slot_raw(
                stm_r,
                3,
                &[
                    out.as_mut_ptr() as u64,
                    payload.len() as u64,
                    &mut read_n as *mut u32 as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(&out[..read_n as usize], payload);
            com_call_release(stm_r);

            shell32::ILFree(pidl);
            let _ = shcore::SHDeleteKeyW(HKCU, mru_w.as_ptr());
            let _ = shcore::SHDeleteKeyW(
                HKCU,
                to_wide_z(&format!("{EXPLORER_KEY}\\{bags_sub}")).as_ptr(),
            );
        }
    }

    // ---- Mock COM objects for #203/#204 NavToUrlUsingIEA/W ----

    static NAV_CALLED: AtomicU32 = AtomicU32::new(0);
    static VIS_CALLED: AtomicU32 = AtomicU32::new(0);

    struct MockWb2Inner;
    static WB2_VTBL: OnceLock<[usize; 53]> = OnceLock::new();

    unsafe extern "win64" fn wb2_qi(
        this: *mut ComObj<MockWb2Inner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IWEBBROWSER2])
    }

    unsafe extern "win64" fn wb2_put_visible(
        _this: *mut ComObj<MockWb2Inner>,
        vis: i16,
    ) -> HRESULT {
        if vis != 0 {
            VIS_CALLED.fetch_add(1, Ordering::SeqCst);
        }
        S_OK
    }

    unsafe extern "win64" fn wb2_navigate2(
        _this: *mut ComObj<MockWb2Inner>,
        url: *const VariantRaw,
        _flags: *const VariantRaw,
        _frame: *const VariantRaw,
        _post: *const VariantRaw,
        _headers: *const VariantRaw,
    ) -> HRESULT {
        if !url.is_null() {
            let v = read_unaligned(url);
            if v.vt == VT_BSTR && v.data0 != 0 {
                if let Ok(Some(u)) = read_wide_checked(v.data0 as LPCWSTR, 256) {
                    let s = String::from_utf16_lossy(&u);
                    if s.starts_with("https://ie107.example/") {
                        NAV_CALLED.fetch_add(1, Ordering::SeqCst);
                        return S_OK;
                    }
                }
            }
        }
        E_FAIL
    }

    struct MockWb2CfInner;
    static WB2_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn wb2_cf_qi(
        this: *mut ComObj<MockWb2CfInner>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IClassFactory])
    }

    unsafe extern "win64" fn wb2_cf_create(
        _this: *mut ComObj<MockWb2CfInner>,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return E_FAIL;
        }
        let vtbl = register_vtable_once(&WB2_VTBL, || {
            let mut t = [quit_sink_stub as *const () as usize; 53];
            t[0] = wb2_qi as *const () as usize;
            t[1] = com_add_ref::<MockWb2Inner> as *const () as usize;
            t[2] = com_release::<MockWb2Inner> as *const () as usize;
            t[41] = wb2_put_visible as *const () as usize;
            t[52] = wb2_navigate2 as *const () as usize;
            t
        });
        let obj = ComObj::new(vtbl, MockWb2Inner);
        let hr = wb2_qi(obj, riid, ppv);
        com_release(obj);
        hr
    }

    #[test]
    fn nav_to_url_using_ie_a_and_w_invoke_webbrowser2_or_reject_invalid() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(nav_to_url_using_ie_w(null(), 1), E_INVALIDARG);
            assert_eq!(
                nav_to_url_using_ie_w(0x1234usize as LPCWSTR, 1),
                E_INVALIDARG
            );
            assert_eq!(nav_to_url_using_ie_a(null(), 1), E_INVALIDARG);
            assert_eq!(
                nav_to_url_using_ie_a(0x1234usize as LPCSTR, 1),
                E_INVALIDARG
            );

            let cf_vtbl = register_vtable_once(&WB2_CF_VTBL, || {
                [
                    wb2_cf_qi as *const () as usize,
                    com_add_ref::<MockWb2CfInner> as *const () as usize,
                    com_release::<MockWb2CfInner> as *const () as usize,
                    wb2_cf_create as *const () as usize,
                    quit_sink_stub as *const () as usize,
                ]
            });
            let cf = ComObj::new(cf_vtbl, MockWb2CfInner);
            let mut cookie: u32 = 0;
            let clsid_bytes = CLSID_INTERNET_EXPLORER.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    cf.cast(),
                    CLSCTX_LOCAL_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );

            NAV_CALLED.store(0, Ordering::SeqCst);
            VIS_CALLED.store(0, Ordering::SeqCst);

            let url_w = to_wide_z("https://ie107.example/wide");
            assert_eq!(nav_to_url_using_ie_w(url_w.as_ptr(), 1), S_OK);
            assert_eq!(
                nav_to_url_using_ie_a(b"https://ie107.example/ansi\0".as_ptr(), 1),
                S_OK
            );
            assert_eq!(NAV_CALLED.load(Ordering::SeqCst), 2);
            assert_eq!(VIS_CALLED.load(Ordering::SeqCst), 2);

            let _ = ole32::CoRevokeClassObject(cookie);
            com_release(cf);
        }
    }

    // ---- Mock DOM objects for #208 SearchForElementInHead ----

    const IID_TEST_LINK_ELEM: Guid = guid("11112222-3333-4444-5555-666677778888");

    struct MockHtmlElem {
        is_body: bool,
        is_target: bool,
        rel_val: &'static str,
    }

    static HTML_ELEM_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

    unsafe extern "win64" fn html_elem_qi(
        this: *mut ComObj<MockHtmlElem>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if (*this).inner.is_body {
            qi_helper(
                this,
                riid,
                ppv,
                &[IID_IHTML_BODY_ELEMENT, IID_IHTML_ELEMENT],
            )
        } else if (*this).inner.is_target {
            qi_helper(this, riid, ppv, &[IID_TEST_LINK_ELEM, IID_IHTML_ELEMENT])
        } else {
            qi_helper(this, riid, ppv, &[IID_IHTML_ELEMENT])
        }
    }

    unsafe extern "win64" fn html_elem_get_attr(
        this: *mut ComObj<MockHtmlElem>,
        attr: LPCWSTR,
        _flags: i32,
        out_var: *mut VariantRaw,
    ) -> HRESULT {
        if let Ok(Some(a)) = read_wide_checked(attr, 64) {
            if String::from_utf16_lossy(&a).eq_ignore_ascii_case("rel") {
                let w = to_wide_z((*this).inner.rel_val);
                let bstr = oleaut32::SysAllocString(w.as_ptr());
                write_unaligned(
                    out_var,
                    VariantRaw {
                        vt: VT_BSTR,
                        w_reserved1: 0,
                        w_reserved2: 0,
                        w_reserved3: 0,
                        data0: bstr as u64,
                        data1: 0,
                    },
                );
                return S_OK;
            }
        }
        write_unaligned(out_var, VariantRaw::empty());
        S_OK
    }

    struct MockHtmlColl {
        elems: Vec<*mut ComObj<MockHtmlElem>>,
    }

    static HTML_COLL_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

    unsafe extern "win64" fn html_coll_qi(
        this: *mut ComObj<MockHtmlColl>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IDispatch])
    }

    unsafe extern "win64" fn html_coll_get_len(
        this: *mut ComObj<MockHtmlColl>,
        out: *mut i32,
    ) -> HRESULT {
        write_unaligned(out, (*this).inner.elems.len() as i32);
        S_OK
    }

    unsafe extern "win64" fn html_coll_item(
        this: *mut ComObj<MockHtmlColl>,
        v_name: *const VariantRaw,
        _v_index: *const VariantRaw,
        out_disp: *mut *mut c_void,
    ) -> HRESULT {
        let v = read_unaligned(v_name);
        if v.vt != VT_I4 {
            return E_INVALIDARG;
        }
        let idx = v.data0 as u32 as usize;
        let Some(&elem) = (&(*this).inner.elems).get(idx) else {
            return E_FAIL;
        };
        com_add_ref(elem);
        write_unaligned(out_disp, elem.cast());
        S_OK
    }

    struct MockHtmlDoc {
        coll: *mut ComObj<MockHtmlColl>,
    }

    static HTML_DOC_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

    unsafe extern "win64" fn html_doc_qi(
        this: *mut ComObj<MockHtmlDoc>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IDispatch])
    }

    unsafe extern "win64" fn html_doc_get_all(
        this: *mut ComObj<MockHtmlDoc>,
        out_coll: *mut *mut c_void,
    ) -> HRESULT {
        com_add_ref((*this).inner.coll);
        write_unaligned(out_coll, (*this).inner.coll.cast());
        S_OK
    }

    #[test]
    fn search_for_element_in_head_finds_before_body_and_stops_at_body() {
        unsafe {
            let attr = to_wide_z("rel");
            let val_icon = to_wide_z("SHORTCUT ICON");
            let val_after = to_wide_z("after-body");
            let mut out: *mut c_void = null_mut();

            assert_eq!(
                search_for_element_in_head(
                    null_mut(),
                    attr.as_ptr(),
                    val_icon.as_ptr(),
                    &IID_TEST_LINK_ELEM,
                    null_mut()
                ),
                E_POINTER
            );
            assert_eq!(
                search_for_element_in_head(
                    null_mut(),
                    attr.as_ptr(),
                    val_icon.as_ptr(),
                    &IID_TEST_LINK_ELEM,
                    &mut out
                ),
                E_INVALIDARG
            );

            let elem_vtbl = register_vtable_once(&HTML_ELEM_VTBL, || {
                [
                    html_elem_qi as *const () as usize,
                    com_add_ref::<MockHtmlElem> as *const () as usize,
                    com_release::<MockHtmlElem> as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    html_elem_get_attr as *const () as usize,
                ]
            });
            let e0 = ComObj::new(
                elem_vtbl,
                MockHtmlElem {
                    is_body: false,
                    is_target: true,
                    rel_val: "stylesheet",
                },
            );
            let e1 = ComObj::new(
                elem_vtbl,
                MockHtmlElem {
                    is_body: false,
                    is_target: true,
                    rel_val: "shortcut icon",
                },
            );
            let e2 = ComObj::new(
                elem_vtbl,
                MockHtmlElem {
                    is_body: true,
                    is_target: false,
                    rel_val: "",
                },
            );
            let e3 = ComObj::new(
                elem_vtbl,
                MockHtmlElem {
                    is_body: false,
                    is_target: true,
                    rel_val: "after-body",
                },
            );

            let coll_vtbl = register_vtable_once(&HTML_COLL_VTBL, || {
                [
                    html_coll_qi as *const () as usize,
                    com_add_ref::<MockHtmlColl> as *const () as usize,
                    com_release::<MockHtmlColl> as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    html_coll_get_len as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    html_coll_item as *const () as usize,
                ]
            });
            let coll = ComObj::new(
                coll_vtbl,
                MockHtmlColl {
                    elems: vec![e0, e1, e2, e3],
                },
            );
            let doc_vtbl = register_vtable_once(&HTML_DOC_VTBL, || {
                [
                    html_doc_qi as *const () as usize,
                    com_add_ref::<MockHtmlDoc> as *const () as usize,
                    com_release::<MockHtmlDoc> as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    quit_sink_stub as *const () as usize,
                    html_doc_get_all as *const () as usize,
                ]
            });
            let doc = ComObj::new(doc_vtbl, MockHtmlDoc { coll });

            // Positive: finds e1 case-insensitively before <BODY>.
            assert_eq!(
                search_for_element_in_head(
                    doc.cast(),
                    attr.as_ptr(),
                    val_icon.as_ptr(),
                    &IID_TEST_LINK_ELEM,
                    &mut out,
                ),
                S_OK
            );
            assert_eq!(out, e1.cast());
            com_call_release(out);

            // Negative: stops at <BODY>, so e3 after <BODY> is not returned.
            out = null_mut();
            assert_eq!(
                search_for_element_in_head(
                    doc.cast(),
                    attr.as_ptr(),
                    val_after.as_ptr(),
                    &IID_TEST_LINK_ELEM,
                    &mut out,
                ),
                E_FAIL
            );
            assert!(out.is_null());

            com_release(doc);
            com_release(coll);
            for e in [e0, e1, e2, e3] {
                com_release(e);
            }
        }
    }

    #[test]
    fn jit_co_create_instance_faults_in_and_creates_registered_class() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        const TEST_CLSID: Guid = guid("a1b2c3d4-e5f6-4789-8abc-def012345678");
        unsafe {
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                jit_co_create_instance(
                    &TEST_CLSID,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IUnknown,
                    null_mut(),
                    null_mut(),
                    0,
                ),
                E_POINTER
            );
            assert_eq!(
                jit_co_create_instance(
                    null(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IUnknown,
                    &mut out,
                    null_mut(),
                    0,
                ),
                E_INVALIDARG
            );
            // FIEF_FLAG_FORCE_JITUI (1) is denied by FaultInIEFeature.
            assert_eq!(
                jit_co_create_instance(
                    &TEST_CLSID,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IUnknown,
                    &mut out,
                    null_mut(),
                    1,
                ),
                E_ACCESSDENIED
            );

            let cf_vtbl = register_vtable_once(&WB2_CF_VTBL, || {
                [
                    wb2_cf_qi as *const () as usize,
                    com_add_ref::<MockWb2CfInner> as *const () as usize,
                    com_release::<MockWb2CfInner> as *const () as usize,
                    wb2_cf_create as *const () as usize,
                    quit_sink_stub as *const () as usize,
                ]
            });
            let cf = ComObj::new(cf_vtbl, MockWb2CfInner);
            let mut cookie: u32 = 0;
            let clsid_bytes = TEST_CLSID.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    cf.cast(),
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );

            assert_eq!(
                jit_co_create_instance(
                    &TEST_CLSID,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IWEBBROWSER2,
                    &mut out,
                    null_mut(),
                    0,
                ),
                S_OK
            );
            assert!(!out.is_null());
            com_call_release(out);

            let _ = ole32::CoRevokeClassObject(cookie);
            com_release(cf);
        }
    }

    #[test]
    fn clear_auto_suggest_for_forms_filters_forms_vs_passwords_and_registry() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(clear_auto_suggest_for_forms(3), E_INVALIDARG);

            // Seed PStore with one form item (flags=0) and one password item (flags=1).
            let mut pstore_raw: *mut c_void = null_mut();
            assert_eq!(
                pstorec::PStoreCreateInstance(&mut pstore_raw, null(), null_mut(), 0),
                S_OK
            );
            let pstore = ComPtr::from_raw(pstore_raw).unwrap();
            let mut disp_name = to_wide_z("Internet Explorer");
            let type_info = pstorec::PstTypeInfo {
                cb_size: size_of::<pstorec::PstTypeInfo>() as u32,
                _pad0: 0,
                sz_display_name: disp_name.as_mut_ptr(),
            };
            let _ = com_call_slot_raw(
                pstore.as_ptr(),
                6,
                &[
                    pstorec::PST_KEY_CURRENT_USER as u64,
                    &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                    &type_info as *const pstorec::PstTypeInfo as u64,
                    0,
                ],
            );
            let _ = com_call_slot_raw(
                pstore.as_ptr(),
                9,
                &[
                    pstorec::PST_KEY_CURRENT_USER as u64,
                    &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                    &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                    &type_info as *const pstorec::PstTypeInfo as u64,
                    0,
                    0,
                ],
            );

            let prompt = pstorec::PstPromptInfo {
                cb_size: size_of::<pstorec::PstPromptInfo>() as u32,
                dw_prompt_flags: 0,
                hwnd_app: null_mut(),
                sz_prompt: null(),
            };
            let vtbl = read_unaligned(pstore.as_ptr() as *const *const usize);
            let write_fn = read_unaligned(vtbl.add(18));

            let make_wick = |flags: u64| -> [u8; 24] {
                let mut b = [0u8; 24];
                b[0..4].copy_from_slice(&WICK_MAGIC.to_le_bytes());
                b[4..8].copy_from_slice(&WICK_HEADER_SIZE.to_le_bytes());
                b[0x10..0x18].copy_from_slice(&flags.to_le_bytes());
                b
            };
            let form_blob = make_wick(0);
            let pwd_blob = make_wick(1);
            let form_idx = to_wide_z("ie107form:StringIndex");
            let pwd_idx = to_wide_z("ie107pwd:StringIndex");

            for (name, blob) in [(&form_idx, &form_blob), (&pwd_idx, &pwd_blob)] {
                let hr = crate::call_guest10(
                    write_fn,
                    [
                        pstore.as_ptr() as u64,
                        pstorec::PST_KEY_CURRENT_USER as u64,
                        &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                        &GUID_INTELLIFORMS_PSTORE as *const Guid as u64,
                        name.as_ptr() as u64,
                        blob.len() as u64,
                        blob.as_ptr() as u64,
                        &prompt as *const pstorec::PstPromptInfo as u64,
                        pstorec::PST_CF_NONE as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT;
                assert_eq!(hr, S_OK);
            }

            set_reg_sz(HKCU, IE_INTELLIFORMS_KEY, "Marker", "1");

            // dwClear=1 removes forms only; password item and IntelliForms key survive.
            assert_eq!(clear_auto_suggest_for_forms(1), S_OK);
            assert!(pstore_read_item_blob(pstore.as_ptr(), form_idx.as_ptr(), &prompt).is_none());
            assert!(pstore_read_item_blob(pstore.as_ptr(), pwd_idx.as_ptr(), &prompt).is_some());

            // dwClear=2 removes password item and IntelliForms registry key.
            assert_eq!(clear_auto_suggest_for_forms(2), S_OK);
            assert!(pstore_read_item_blob(pstore.as_ptr(), pwd_idx.as_ptr(), &prompt).is_none());

            let mut hk: HANDLE = null_mut();
            let key_w = to_wide_z(IE_INTELLIFORMS_KEY);
            assert_ne!(
                RegOpenKeyExW(HKCU, key_w.as_ptr(), 0, KEY_READ, &mut hk),
                ERROR_SUCCESS
            );

            // dwClear=0 succeeds cleanly and removes type/subtype.
            assert_eq!(clear_auto_suggest_for_forms(0), S_OK);
        }
    }

    #[test]
    fn get_link_info_reports_offline_availability_and_sticky_cache_entries() {
        let _lock = IE107_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        static PREV_OFFLINE: AtomicI32 = AtomicI32::new(0);
        unsafe {
            let mut root = [0u16; 260];
            assert_ne!(crate::misc::shell32::SHGetSpecialFolderPathW(null_mut(), root.as_mut_ptr(), 0x20, FALSE), FALSE);
            let cache_dir = format!(r"{}\IE", String::from_utf16_lossy(trim_nul(&root)));
            let _cache = crate::path::tests::temp_mount(&cache_dir);
            PREV_OFFLINE.store(SHIsGlobalOffline(), Ordering::SeqCst);

            let mut avail: BOOL = FALSE;
            let mut sticky: BOOL = TRUE;
            assert_eq!(
                get_link_info(null_mut(), null(), &mut avail, &mut sticky),
                E_INVALIDARG
            );
            assert_eq!(avail, TRUE);
            assert_eq!(sticky, FALSE);

            let url_uncached = "http://ie107.example/uncached-link";
            let pidl_uncached = alloc_url_pidl_wide(&to_wide_z(url_uncached));
            assert!(!pidl_uncached.is_null());

            // Online + uncached -> available=TRUE, sticky=FALSE.
            SetShellOfflineState(FALSE);
            assert_eq!(
                get_link_info(null_mut(), pidl_uncached, &mut avail, &mut sticky),
                S_OK
            );
            assert_eq!(avail, TRUE);
            assert_eq!(sticky, FALSE);

            // Offline + uncached HTTP -> available=FALSE, sticky=FALSE.
            SetShellOfflineState(TRUE);
            assert_eq!(
                get_link_info(null_mut(), pidl_uncached, &mut avail, &mut sticky),
                S_OK
            );
            assert_eq!(avail, FALSE);
            assert_eq!(sticky, FALSE);

            // Commit a sticky WinINet cache entry -> offline available=TRUE, sticky=TRUE.
            let url_sticky = "http://ie107.example/sticky-link";
            let url_sticky_a = b"http://ie107.example/sticky-link\0";
            let mut cache_file = [0u8; 512];
            assert_ne!(
                wininet::CreateUrlCacheEntryA(
                    url_sticky_a.as_ptr(),
                    4,
                    b"htm\0".as_ptr(),
                    cache_file.as_mut_ptr(),
                    0,
                ),
                FALSE
            );
            let zero_ft = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            assert_ne!(
                wininet::CommitUrlCacheEntryA(
                    url_sticky_a.as_ptr(),
                    cache_file.as_ptr(),
                    zero_ft,
                    zero_ft,
                    STICKY_CACHE_ENTRY,
                    null_mut(),
                    0,
                    b"htm\0".as_ptr(),
                    null(),
                ),
                FALSE
            );
            let pidl_sticky = alloc_url_pidl_wide(&to_wide_z(url_sticky));
            assert!(!pidl_sticky.is_null());

            assert_eq!(
                get_link_info(null_mut(), pidl_sticky, &mut avail, &mut sticky),
                S_OK
            );
            assert_eq!(avail, TRUE);
            assert_eq!(sticky, TRUE);

            let _ = wininet::DeleteUrlCacheEntryA(url_sticky_a.as_ptr());
            shell32::ILFree(pidl_uncached);
            shell32::ILFree(pidl_sticky);
            SetShellOfflineState(PREV_OFFLINE.load(Ordering::SeqCst));
        }
    }
}
