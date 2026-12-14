//! Verified Win64 `windows.storage.dll` ordinal `#873` (`SHIconIndexFromPIDL`)
//! replacing the Wine 12 stub row in `db/wine12_exports.tsv`:
//!
//! - Ordinal `#873` (ordinal-only, no named export):
//!   - Wine 12 `dlls/windows.storage/windows.storage.spec` line 58: `873 stub @`.
//!   - Retail Windows 11 24H2 x64 `windows.storage.dll` (`10.0.26100.863`,
//!     SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!     ImageBase `0x180000000`, matching public `Windows.Storage.pdb` GUID
//!     `3D78230DF041182ABEE03363FBB753851`, SHA-256
//!     `706a78772d03ec8e8b28d668c05c977bc86f166a4a91ef193d4fb46c7d770916`):
//!     export `#873` (ordinal-only) -> `SHIconIndexFromPIDL` at RVA `0xd6550` ->
//!     `SHGetIconIndexFromPIDL` (`0xd65e4`) -> `_GetILIndexGivenPXIcon` (`0xd7074`),
//!     `Shell_GetStockImageIndex` (`0xd6e00`), `GetFallbackIcon` (`0xd83b4`),
//!     `IExtractIcon_Extract` (`0xd8588`), `_CreateThumbnailHandler` (`0x2244b0`),
//!     `SHAddIconsToCache` (`0x2fca10`).
//!   - Historical ordinal conflict check (zero reuse across Windows versions):
//!     - Windows XP SP3 `shell32.dll` (`6.0.2900.5512`, SHA-256
//!       `7c201e812138e2b9cbc2aa94e41d5573775d893b8104833a997acc79486d9a3a`): `#873` absent.
//!     - Windows Server 2003 SP2 `shell32.dll` (`6.0.3790.3959`, SHA-256
//!       `67ac468670ece5d1376642c37aeb47b96da681ac227a14444770274dafdfaba6`): `#873` absent.
//!     - Windows 10 RTM `shell32.dll` (`10.0.10240.18608`, SHA-256
//!       `26c3eabfe46d8bec1dcecb5fefd36f1b5143f02746f592127d0330abe34770f5`,
//!       PDB `55871FC63CBA4530B4203F0D338370B11`): `#873` (ordinal-only) =
//!       `SHIconIndexFromPIDL` at RVA `0x91570`, identical 4-arg Win64 ABI.
//!     - Windows 11 24H2 `shell32.dll` (`10.0.26100.863`, SHA-256
//!       `79a12c14b5a6f8a9be1c0434fd08ba062991b179bb6e0d94f2ec54d622e5a94d`,
//!       PDB `097E6A6C9A16D5B2955E4DDB47CF9BC41`): `#873` (ordinal-only) =
//!       `SHIconIndexFromPIDL` at RVA `0x2156c0`, delay-load thunk to `windows.storage.dll!#873`.
//!
//! # Verified Win64 ABI & behavioral semantics
//! - Signature:
//!   `HRESULT WINAPI SHIconIndexFromPIDL(IShellFolder *psf, PCUITEMID_CHILD pidl, UINT uFlags, int *piIconIndex)`
//! - Queries `psf` for `IShellIcon` (`{000214e5-0000-0000-c000-000000000046}`) and delegates to
//!   `SHGetIconIndexFromPIDL(psf, psi, pidl, uFlags, piIconIndex)`, releasing `psi` before return.
//! - Initializes `*piIconIndex = -1`. If `psi` is present, invokes `psi->GetIconOf(pidl, uFlags, &idx)`:
//!   returns `S_OK` or `E_PENDING` immediately when `idx != -1`; otherwise falls through.
//! - Preloads `*piIconIndex = Shell_GetStockImageIndex(SIID_DOCNOASSOC)`. When `uFlags & 0x4000 != 0`,
//!   returns `E_PENDING` immediately without requesting an icon extractor.
//! - When `pidl != NULL`, tries `IThumbnailHandlerFactory::GetThumbnailHandler(pidl, pbc, IID_IExtractIconW, &pxiW)`
//!   (attaching `IBindCtx` with `L"GetAsyncHandler"` when `uFlags & 0x820 != 0`), falling back to
//!   `IShellFolder::GetUIObjectOf(..., IID_IExtractIconW)` when `uFlags & 0x820 == 0`. If that fails,
//!   returns `E_PENDING` when `uFlags & GIL_ASYNC != 0`, else falls back to `IID_IExtractIconA`.
//!   When `pidl == NULL`, calls `GetUIObjectOf(NULL, 0, NULL, IID_IExtractIconW)` then `IID_IExtractIconA`.
//! - Resolves icon locations and extracted `HICON`s directly against the runtime's real 5-size Shell
//!   system image lists (`SHGetImageList` / `Shell_GetImageLists` / `SHGetStockIconInfo` /
//!   `Shell_GetCachedImageIndexW` / `SHDefExtractIconW` / `shell32` `#148`), keeping `ShellImages`
//!   synchronized with `FileIconInit(FALSE)` and `Global_WindowsStorage_Untyped_rgshil`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::ptr::{null_mut, read_unaligned, write_unaligned};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use crate::com::{
    com_add_ref, com_call_qi, com_call_slot_raw, com_release, guid, qi_from_table, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid,
};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::string::MultiByteToWideChar;
use crate::misc::combase::interface::method as com_method;
use crate::misc::ole32::CreateBindCtx;
use crate::misc::shell32;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, HWND,
    LPCWSTR, LPWSTR, S_FALSE, S_OK,
};
use crate::user32::cursor::{icon_only_dimensions, CopyIcon, DestroyIcon};
use crate::user32::misc::GetSystemMetrics;

const IID_ISHELL_ICON: Guid = guid("000214e5-0000-0000-c000-000000000046");
const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_ITHUMBNAIL_HANDLER_FACTORY: Guid = guid("e35b4b2e-00da-4bc1-9f13-38bc11f5d417");
static IID_IEXTRACT_ICON_W: Guid = guid("000214fa-0000-0000-c000-000000000046");
static IID_IEXTRACT_ICON_A: Guid = guid("000214eb-0000-0000-c000-000000000046");

const E_PENDING: HRESULT = 0x8000_000Au32 as i32;

// GIL_* input flags (shlobj_core.h + verified retail Windows.Storage.dll RVAs 0xd6648, 0xd6757).
const GIL_OPENICON: u32 = 0x0001;
const GIL_FORSHELL: u32 = 0x0002;
const GIL_ASYNC: u32 = 0x0020;
const GIL_DEFAULTICON: u32 = 0x0040;
const GIL_ASYNC_HANDLER_FLAG: u32 = 0x0800;
const GIL_ASYNC_ONLY_FLAG: u32 = 0x4000;

// GIL_* output flags from IExtractIcon::GetIconLocation.
const GIL_SIMULATEDOC: u32 = 0x0001;
const GIL_PERINSTANCE: u32 = 0x0002;
const GIL_NOTFILENAME: u32 = 0x0008;
const GIL_DONTCACHE: u32 = 0x0010;
const GIL_SHIELD: u32 = 0x0200;
const GIL_FORCENOSHIELD: u32 = 0x0400;

// SHSTOCKICONID values used by Shell_GetStockImageIndex / GetFallbackIcon (0xd663d, 0xd83ed..0xd842b).
const SIID_DOCNOASSOC: i32 = 0;
const SIID_DOCASSOC: i32 = 1;
const SIID_APPLICATION: i32 = 2;
const SIID_FOLDER: i32 = 3;

const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_FALLBACK_MASK: u32 = 0x2400_2000;
const SHGFI_SYSICONINDEX: u32 = 0x0000_4000;

const SM_CXICON: i32 = 11;
const SM_CXSMICON: i32 = 49;

const CP_ACP: u32 = 0;
const MAX_PATH: usize = 260;
const MAX_PIDL_BYTES: usize = 0x10_0000;
const STOCK_INFO_SIZE: usize = 24 + MAX_PATH * 2;
const PROXY_ITEM_TYPE: u8 = 0x71;

static NEXT_DONTCACHE_ID: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Private bounded ownership & revalidated guest COM helpers
// ---------------------------------------------------------------------------

struct OwnedCom(*mut c_void);

impl OwnedCom {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() || com_method(ptr, 2).is_err() {
            return None;
        }
        Some(Self(ptr))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() && com_method(self.0, 2).is_ok() {
                let _ = com_call_slot_raw(self.0, 2, &[]);
            }
        }
    }
}

struct OwnedIcon(usize);

impl OwnedIcon {
    fn empty() -> Self {
        Self(0)
    }

    fn from_raw(handle: usize) -> Self {
        // Never adopt a cursor or invalid handle; DestroyIcon must only run on real icons.
        if handle != 0 && icon_only_dimensions(handle).is_some() {
            Self(handle)
        } else {
            Self(0)
        }
    }

    fn is_valid(&self) -> bool {
        self.0 != 0
    }

    fn as_raw(&self) -> usize {
        self.0
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if self.0 != 0 && icon_only_dimensions(self.0).is_some() {
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

unsafe fn safe_qi(obj: *mut c_void, iid: &Guid) -> Result<OwnedCom, HRESULT> {
    if obj.is_null() || com_method(obj, 0).is_err() {
        return Err(E_POINTER);
    }
    let mut out: *mut c_void = null_mut();
    let hr = com_call_qi(obj, iid as *const Guid, &mut out);
    if hr < 0 {
        return Err(hr);
    }
    OwnedCom::from_raw(out).ok_or(E_NOINTERFACE)
}

unsafe fn safe_call(obj: *mut c_void, slot: usize, args: &[u64]) -> Result<HRESULT, HRESULT> {
    if obj.is_null() || com_method(obj, slot).is_err() {
        return Err(E_POINTER);
    }
    com_call_slot_raw(obj, slot, args)
        .map(|ret| ret as HRESULT)
        .ok_or(E_POINTER)
}

unsafe fn write_out_index(pi_icon_index: *mut i32, value: i32) -> bool {
    if !shell32::accessible(pi_icon_index, 1, true) {
        return false;
    }
    write_unaligned(pi_icon_index, value);
    true
}

/// Validates and copies a guest `ITEMIDLIST` using checked unaligned reads up to
/// `MAX_PIDL_BYTES` (matching `shell32::pidl_byte_len`).
unsafe fn read_pidl_checked(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() || (pidl as usize) <= u16::MAX as usize {
        return None;
    }
    let extent = crate::heap::size(pidl.cast_mut().cast()).unwrap_or(usize::MAX);
    let mut off = 0usize;
    loop {
        if off.checked_add(2)? > extent {
            return None;
        }
        let field = pidl.wrapping_add(off);
        if inaccessible(field as usize, 2, false).is_some() {
            return None;
        }
        let cb = read_unaligned(field.cast::<u16>()) as usize;
        if cb == 0 {
            let total = off.checked_add(2)?;
            if inaccessible(pidl as usize, total, false).is_some() {
                return None;
            }
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(total).ok()?;
            std::ptr::copy_nonoverlapping(pidl, bytes.as_mut_ptr(), total);
            bytes.set_len(total);
            return Some(bytes);
        }
        if cb < 2 || off.checked_add(cb)? > MAX_PIDL_BYTES {
            return None;
        }
        off += cb;
    }
}

unsafe fn stock_icon_index(siid: i32) -> i32 {
    let mut buf = [0u8; STOCK_INFO_SIZE];
    buf[0..4].copy_from_slice(&(STOCK_INFO_SIZE as u32).to_le_bytes());
    let hr = shell32::SHGetStockIconInfo(siid, SHGFI_SYSICONINDEX, buf.as_mut_ptr());
    if hr < 0 {
        return -1;
    }
    i32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]])
}

// ---------------------------------------------------------------------------
// Async bind-context helper (`L"GetAsyncHandler"` object param, RVA 0xd6760..0xd67cf)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn dummy_qi(
    this: *mut ComObj<()>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_from_table(this, riid, ppv, &[])
}

fn dummy_unknown_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dummy_qi as *const () as usize,
            com_add_ref::<()> as *const () as usize,
            com_release::<()> as *const () as usize,
        ]
    })
}

/// Builds an `IBindCtx` carrying `RegisterObjectParam(L"GetAsyncHandler", CDummyUnknown)`
/// exactly as `SHGetIconIndexFromPIDL` (`0xd6760..0xd67cf`) prepares for
/// `CShellItem::BindToHandler(BHID_ThumbnailHandler, IID_IExtractIconW)`.
unsafe fn create_async_bind_ctx() -> Result<OwnedCom, HRESULT> {
    let mut raw_bc: *mut c_void = null_mut();
    let hr = CreateBindCtx(0, &mut raw_bc);
    if hr < 0 {
        return Err(hr);
    }
    let bc = OwnedCom::from_raw(raw_bc).ok_or(E_FAIL)?;

    // Retail 0xd7453..0xd747e: BIND_OPTS { cbStruct = 16, grfFlags = 0, grfMode = 0, dwTickCountDeadline = 0 }.
    let bind_opts: [u32; 4] = [16, 0, 0, 0];
    let hr = safe_call(bc.as_ptr(), 6, &[bind_opts.as_ptr() as u64])?;
    if hr < 0 {
        return Err(hr);
    }

    let dummy = OwnedCom::from_raw(ComObj::new(dummy_unknown_vtbl(), ()).cast())
        .ok_or(E_OUTOFMEMORY)?;
    // L"GetAsyncHandler\0"
    const GET_ASYNC_HANDLER: [u16; 16] = [
        b'G' as u16,
        b'e' as u16,
        b't' as u16,
        b'A' as u16,
        b's' as u16,
        b'y' as u16,
        b'n' as u16,
        b'c' as u16,
        b'H' as u16,
        b'a' as u16,
        b'n' as u16,
        b'd' as u16,
        b'l' as u16,
        b'e' as u16,
        b'r' as u16,
        0,
    ];
    let hr = safe_call(
        bc.as_ptr(),
        9,
        &[GET_ASYNC_HANDLER.as_ptr() as u64, dummy.as_ptr() as u64],
    )?;
    if hr < 0 {
        return Err(hr);
    }
    Ok(bc)
}

// ---------------------------------------------------------------------------
// Extractor wrapper (IExtractIconW / IExtractIconA)
// ---------------------------------------------------------------------------

enum Extractor {
    Wide(OwnedCom),
    Ansi(OwnedCom),
}

struct IconLocation {
    wide: [u16; MAX_PATH + 1],
    ansi: [u8; MAX_PATH + 1],
    i_icon: i32,
    out_flags: u32,
}

impl IconLocation {
    fn is_star(&self) -> bool {
        self.wide[0] == b'*' as u16 && self.wide[1] == 0
    }
}

unsafe fn ansi_to_wide_fixed(src: &[u8; MAX_PATH + 1]) -> [u16; MAX_PATH + 1] {
    let mut dst = [0u16; MAX_PATH + 1];
    let len = src.iter().position(|&b| b == 0).unwrap_or(MAX_PATH).min(MAX_PATH);
    if len == 0 {
        return dst;
    }
    let written = MultiByteToWideChar(
        CP_ACP,
        0,
        src.as_ptr(),
        len as i32,
        dst.as_mut_ptr(),
        MAX_PATH as i32,
    );
    if written > 0 {
        let n = (written as usize).min(MAX_PATH);
        dst[n] = 0;
    } else {
        for (i, &b) in src[..len].iter().enumerate() {
            dst[i] = b as u16;
        }
        dst[len] = 0;
    }
    dst
}

impl Extractor {
    unsafe fn get_icon_location(&self, req_flags: u32) -> (HRESULT, IconLocation) {
        let mut wide = [0u16; MAX_PATH + 1];
        let mut ansi = [0u8; MAX_PATH + 1];
        let mut i_icon: i32 = -1;
        let mut out_flags: u32 = 0;

        let hr = match self {
            Self::Wide(obj) => {
                let hr = match safe_call(
                    obj.as_ptr(),
                    3,
                    &[
                        req_flags as u64,
                        wide.as_mut_ptr() as u64,
                        MAX_PATH as u64,
                        (&raw mut i_icon) as u64,
                        (&raw mut out_flags) as u64,
                    ],
                ) {
                    Ok(h) => h,
                    Err(h) => h,
                };
                wide[MAX_PATH] = 0;
                hr
            }
            Self::Ansi(obj) => {
                let hr = match safe_call(
                    obj.as_ptr(),
                    3,
                    &[
                        req_flags as u64,
                        ansi.as_mut_ptr() as u64,
                        MAX_PATH as u64,
                        (&raw mut i_icon) as u64,
                        (&raw mut out_flags) as u64,
                    ],
                ) {
                    Ok(h) => h,
                    Err(h) => h,
                };
                ansi[MAX_PATH] = 0;
                wide = ansi_to_wide_fixed(&ansi);
                hr
            }
        };

        (
            hr,
            IconLocation {
                wide,
                ansi,
                i_icon,
                out_flags,
            },
        )
    }

    unsafe fn extract(
        &self,
        loc: &IconLocation,
        icon_size: u32,
    ) -> (HRESULT, OwnedIcon, OwnedIcon) {
        let mut raw_large: usize = 0;
        let mut raw_small: usize = 0;
        let hr = match self {
            Self::Wide(obj) => match safe_call(
                obj.as_ptr(),
                4,
                &[
                    loc.wide.as_ptr() as u64,
                    loc.i_icon as u32 as u64,
                    (&raw mut raw_large) as u64,
                    (&raw mut raw_small) as u64,
                    icon_size as u64,
                ],
            ) {
                Ok(h) => h,
                Err(h) => h,
            },
            Self::Ansi(obj) => match safe_call(
                obj.as_ptr(),
                4,
                &[
                    loc.ansi.as_ptr() as u64,
                    loc.i_icon as u32 as u64,
                    (&raw mut raw_large) as u64,
                    (&raw mut raw_small) as u64,
                    icon_size as u64,
                ],
            ) {
                Ok(h) => h,
                Err(h) => h,
            },
        };
        (hr, OwnedIcon::from_raw(raw_large), OwnedIcon::from_raw(raw_small))
    }
}

// ---------------------------------------------------------------------------
// Real ShellImages insertion bridge for custom extracted HICONs
// ---------------------------------------------------------------------------
//
// `shell32::wine_icons` owns the 5-size system image lists (`SHIL_LARGE`,
// `SHIL_SMALL`, `SHIL_EXTRALARGE`, `SHIL_SYSSMALL`, `SHIL_JUMBO`) and keeps
// their `HIMAGELIST` counts synchronized with `ShellImages.entries`. To append
// custom guest-extracted `HICON`s without desynchronizing `ShellImages`, we
// pass a bounded internal proxy `IShellFolder` + `IExtractIconW` carrying the
// already-extracted `HICON`s through `shell32` ordinal `#148`
// (`SHMapIDListToImageListIndexAsync`) synchronously.

struct ProxyExtractorState {
    token: [u16; MAX_PATH],
    index: i32,
    gil_flags: u32,
    large: OwnedIcon,
    small: OwnedIcon,
}

unsafe extern "win64" fn proxy_extract_qi(
    this: *mut ComObj<ProxyExtractorState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_from_table(this, riid, ppv, &[(IID_IEXTRACT_ICON_W, this.cast())])
}

unsafe extern "win64" fn proxy_extract_get_location(
    this: *mut ComObj<ProxyExtractorState>,
    _u_flags: u32,
    psz_icon_file: LPWSTR,
    cch_max: u32,
    pi_index: *mut i32,
    pw_flags: *mut u32,
) -> HRESULT {
    if this.is_null() || psz_icon_file.is_null() || pi_index.is_null() || pw_flags.is_null() {
        return E_POINTER;
    }
    let state = ComObj::inner(this);
    let cap = (cch_max as usize).min(MAX_PATH);
    if cap == 0 {
        return E_INVALIDARG;
    }
    for (i, &unit) in state.token[..cap].iter().enumerate() {
        write_unaligned(psz_icon_file.add(i), unit);
    }
    write_unaligned(psz_icon_file.add(cap - 1), 0);
    write_unaligned(pi_index, state.index);
    write_unaligned(pw_flags, state.gil_flags);
    S_OK
}

unsafe extern "win64" fn proxy_extract_extract(
    this: *mut ComObj<ProxyExtractorState>,
    _psz_file: LPCWSTR,
    _n_icon_index: u32,
    phicon_large: *mut usize,
    phicon_small: *mut usize,
    n_icon_size: u32,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let state = ComObj::inner(this);
    if !phicon_large.is_null() {
        write_unaligned(phicon_large, 0);
    }
    if !phicon_small.is_null() {
        write_unaligned(phicon_small, 0);
    }
    let target_w = (n_icon_size & 0xFFFF) as i32;
    let src_large = if target_w > 0 && target_w <= 16 && state.small.is_valid() {
        state.small.as_raw()
    } else if state.large.is_valid() {
        state.large.as_raw()
    } else {
        state.small.as_raw()
    };
    if !phicon_large.is_null() {
        if src_large == 0 {
            return E_FAIL;
        }
        let dup = CopyIcon(src_large);
        if dup == 0 {
            return E_OUTOFMEMORY;
        }
        write_unaligned(phicon_large, dup);
    }
    if !phicon_small.is_null() {
        let src_small = if state.small.is_valid() {
            state.small.as_raw()
        } else {
            state.large.as_raw()
        };
        if src_small != 0 {
            let dup = CopyIcon(src_small);
            if dup != 0 {
                write_unaligned(phicon_small, dup);
            }
        }
    }
    S_OK
}

fn proxy_extractor_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            proxy_extract_qi as *const () as usize,
            com_add_ref::<ProxyExtractorState> as *const () as usize,
            com_release::<ProxyExtractorState> as *const () as usize,
            proxy_extract_get_location as *const () as usize,
            proxy_extract_extract as *const () as usize,
        ]
    })
}

struct ProxyFolderState {
    extractor: *mut ComObj<ProxyExtractorState>,
}

impl Drop for ProxyFolderState {
    fn drop(&mut self) {
        unsafe {
            ComObj::release(self.extractor);
        }
    }
}

unsafe extern "win64" fn proxy_folder_qi(
    this: *mut ComObj<ProxyFolderState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_from_table(this, riid, ppv, &[(IID_ISHELL_FOLDER, this.cast())])
}

unsafe extern "win64" fn proxy_folder_unimpl(_this: *mut ComObj<ProxyFolderState>) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn proxy_folder_get_ui_object_of(
    this: *mut ComObj<ProxyFolderState>,
    _hwnd_owner: HWND,
    _cidl: u32,
    _apidl: *const *const u8,
    riid: *const Guid,
    _rgf_reserved: *mut u32,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IEXTRACT_ICON_W {
        let extractor = ComObj::inner(this).extractor;
        ComObj::add_ref(extractor);
        write_unaligned(ppv, extractor.cast());
        return S_OK;
    }
    E_NOINTERFACE
}

fn proxy_folder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            proxy_folder_qi as *const () as usize,
            com_add_ref::<ProxyFolderState> as *const () as usize,
            com_release::<ProxyFolderState> as *const () as usize,
            proxy_folder_unimpl as *const () as usize, // ParseDisplayName
            proxy_folder_unimpl as *const () as usize, // EnumObjects
            proxy_folder_unimpl as *const () as usize, // BindToObject
            proxy_folder_unimpl as *const () as usize, // BindToStorage
            proxy_folder_unimpl as *const () as usize, // CompareIDs
            proxy_folder_unimpl as *const () as usize, // CreateViewObject
            proxy_folder_unimpl as *const () as usize, // GetAttributesOf
            proxy_folder_get_ui_object_of as *const () as usize, // GetUIObjectOf (slot 10)
            proxy_folder_unimpl as *const () as usize, // GetDisplayNameOf
            proxy_folder_unimpl as *const () as usize, // SetNameOf
        ]
    })
}

fn fnv1a_pair(data: &[u8]) -> [u8; 16] {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0xaf63_dc4c_8601_ec8c;
    for &b in data {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0100_0000_01b3);
        h2 ^= (b as u64).wrapping_add(0x9e);
    }
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&h1.to_le_bytes());
    out[8..16].copy_from_slice(&h2.to_le_bytes());
    out
}

fn build_proxy_pidl(
    pidl_key: &[u8],
    token_wide: &[u16; MAX_PATH + 1],
    i_icon: i32,
    dont_cache: bool,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(48);
    if dont_cache {
        payload.push(1u8);
        let id = NEXT_DONTCACHE_ID.fetch_add(1, Ordering::Relaxed);
        payload.extend_from_slice(&id.to_le_bytes());
    } else {
        payload.push(0u8);
        payload.extend_from_slice(&fnv1a_pair(pidl_key));
        payload.extend_from_slice(&i_icon.to_le_bytes());
        let mut tok_bytes = [0u8; 64];
        let mut n = 0usize;
        for &u in token_wide.iter().take(MAX_PATH) {
            if u == 0 {
                break;
            }
            if n + 2 <= tok_bytes.len() {
                tok_bytes[n..n + 2].copy_from_slice(&u.to_le_bytes());
                n += 2;
            }
        }
        payload.extend_from_slice(&fnv1a_pair(&tok_bytes[..n]));
    }
    let cb = (3 + payload.len()) as u16;
    let mut pidl = Vec::with_capacity(cb as usize + 2);
    pidl.extend_from_slice(&cb.to_le_bytes());
    pidl.push(PROXY_ITEM_TYPE);
    pidl.extend_from_slice(&payload);
    pidl.extend_from_slice(&[0u8, 0u8]);
    pidl
}

unsafe fn materialize_extracted_icon(
    pidl_key: &[u8],
    token_wide: &[u16; MAX_PATH + 1],
    i_icon: i32,
    out_flags: u32,
    u_flags: u32,
    large: &OwnedIcon,
    small: &OwnedIcon,
) -> Option<i32> {
    let dup_large = if large.is_valid() {
        OwnedIcon::from_raw(CopyIcon(large.as_raw()))
    } else {
        OwnedIcon::empty()
    };
    let dup_small = if small.is_valid() {
        OwnedIcon::from_raw(CopyIcon(small.as_raw()))
    } else {
        OwnedIcon::empty()
    };
    if !dup_large.is_valid() && !dup_small.is_valid() {
        return None;
    }

    let mut token = [0u16; MAX_PATH];
    let copy_len = token_wide
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(MAX_PATH - 1)
        .min(MAX_PATH - 1);
    token[..copy_len].copy_from_slice(&token_wide[..copy_len]);
    if copy_len == 0 {
        token[0] = b'_' as u16;
    }

    // Sanitize GIL_SHIELD/GIL_FORCENOSHIELD and strip GIL_DONTCACHE because
    // cache uniqueness is encoded explicitly in `proxy_pidl`.
    let mut gil_flags = GIL_NOTFILENAME | (out_flags & GIL_SIMULATEDOC);
    if (out_flags & (GIL_SHIELD | GIL_FORCENOSHIELD)) == GIL_SHIELD {
        gil_flags |= GIL_SHIELD;
    }

    let extractor = ComObj::new(
        proxy_extractor_vtbl(),
        ProxyExtractorState {
            token,
            index: i_icon,
            gil_flags,
            large: dup_large,
            small: dup_small,
        },
    );
    let folder = OwnedCom::from_raw(
        ComObj::new(proxy_folder_vtbl(), ProxyFolderState { extractor }).cast(),
    )?;

    let proxy_pidl = build_proxy_pidl(
        pidl_key,
        token_wide,
        i_icon,
        (out_flags & GIL_DONTCACHE) != 0,
    );
    let mut idx = -1i32;
    let hr = shell32::SHMapIDListToImageListIndexAsync(
        null_mut(),
        folder.as_ptr(),
        proxy_pidl.as_ptr(),
        u_flags & (GIL_OPENICON | GIL_FORSHELL),
        0,
        null_mut(),
        null_mut(),
        &mut idx,
        null_mut(),
    );
    if hr == S_OK && idx >= 0 {
        Some(idx)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Retail `GetFallbackIcon` (RVA 0xd83b4) and `SHGetIconIndexFromPIDL` (0xd65e4)
// ---------------------------------------------------------------------------

unsafe fn query_folder_attributes(psf: *mut c_void, pidl: *const u8) -> u32 {
    if pidl.is_null() {
        return 0;
    }
    if read_pidl_checked(pidl).is_none() {
        return 0;
    }
    let mut attrs: u32 = SFGAO_FALLBACK_MASK;
    let child_ptr = pidl;
    match safe_call(
        psf,
        9,
        &[
            1u64,
            (&raw const child_ptr) as u64,
            (&raw mut attrs) as u64,
        ],
    ) {
        Ok(hr) if hr >= 0 => attrs,
        _ => 0,
    }
}

/// Retail `GetFallbackIcon` (`Windows.Storage.dll` RVA `0xd83b4`):
/// 1. `dwOutFlags & GIL_SIMULATEDOC` -> `SIID_DOCASSOC` (1)
/// 2. `dwOutFlags & GIL_PERINSTANCE` && `PathIsExe(pszIconFile)` -> `SIID_APPLICATION` (2)
/// 3. `dwAttrs & SFGAO_FOLDER` -> `SIID_FOLDER` (3)
/// 4. Otherwise -> `SIID_DOCNOASSOC` (0)
unsafe fn get_fallback_icon(
    psf: *mut c_void,
    pidl: *const u8,
    out_flags: u32,
    icon_file: &[u16; MAX_PATH + 1],
) -> i32 {
    let attrs = query_folder_attributes(psf, pidl);
    let siid = if (out_flags & GIL_SIMULATEDOC) != 0 {
        SIID_DOCASSOC
    } else if (out_flags & GIL_PERINSTANCE) != 0
        && icon_file[0] != 0
        && shell32::PathIsExe(icon_file.as_ptr()) != 0
    {
        SIID_APPLICATION
    } else if (attrs & SFGAO_FOLDER) != 0 {
        SIID_FOLDER
    } else {
        SIID_DOCNOASSOC
    };
    stock_icon_index(siid)
}

unsafe fn resolve_async_placeholder(
    psf: *mut c_void,
    pidl: *const u8,
    loc_flags: u32,
    extractor: &Extractor,
    first_loc: &IconLocation,
    default_idx: i32,
) -> i32 {
    let (hr_def, def_loc) = extractor.get_icon_location(loc_flags | GIL_DEFAULTICON);
    let flags_for_fallback = if hr_def >= 0 {
        def_loc.out_flags
    } else {
        first_loc.out_flags
    };
    if hr_def == S_OK && def_loc.wide[0] != 0 && (def_loc.out_flags & GIL_NOTFILENAME) == 0 {
        let cached = shell32::Shell_GetCachedImageIndexW(
            def_loc.wide.as_ptr(),
            def_loc.i_icon,
            def_loc.out_flags,
        );
        if cached >= 0 {
            return cached;
        }
    }
    let fb = get_fallback_icon(psf, pidl, flags_for_fallback, &first_loc.wide);
    if fb >= 0 {
        fb
    } else {
        default_idx
    }
}

unsafe fn acquire_extractor(
    psf: *mut c_void,
    pidl: *const u8,
    u_flags: u32,
) -> Result<Extractor, HRESULT> {
    if !pidl.is_null() {
        if read_pidl_checked(pidl).is_none() {
            return Err(E_POINTER);
        }
        let async_handler_req = (u_flags & (GIL_ASYNC | GIL_ASYNC_HANDLER_FLAG)) != 0;

        // Retail 0xd6684..0xd682e + _CreateThumbnailHandler (0x22457e..0x2246cd):
        // Try IThumbnailHandlerFactory::GetThumbnailHandler(pidl, pbc, IID_IExtractIconW, &pxiW).
        if let Ok(thf) = safe_qi(psf, &IID_ITHUMBNAIL_HANDLER_FACTORY) {
            let pbc = if async_handler_req {
                match create_async_bind_ctx() {
                    Ok(bc) => Some(bc),
                    Err(hr) => {
                        if (u_flags & GIL_ASYNC) != 0 {
                            return Err(E_PENDING);
                        }
                        return Err(hr);
                    }
                }
            } else {
                None
            };
            let mut raw_w: *mut c_void = null_mut();
            let hr_thf = safe_call(
                thf.as_ptr(),
                3,
                &[
                    pidl as u64,
                    pbc.as_ref().map_or(0u64, |b| b.as_ptr() as u64),
                    (&raw const IID_IEXTRACT_ICON_W) as u64,
                    (&raw mut raw_w) as u64,
                ],
            );
            drop(pbc);
            drop(thf);
            if let Ok(hr) = hr_thf {
                if hr >= 0 {
                    if let Some(obj) = OwnedCom::from_raw(raw_w) {
                        return Ok(Extractor::Wide(obj));
                    }
                }
            }
        }

        // Retail _CreateThumbnailHandler (0x22466d..0x2246b8): when `GetAsyncHandler` is absent,
        // fall through to BHID_SFUIObject (IShellFolder::GetUIObjectOf(..., IID_IExtractIconW)).
        if !async_handler_req {
            if read_pidl_checked(pidl).is_none() {
                return Err(E_POINTER);
            }
            let child_ptr = pidl;
            let mut raw_w: *mut c_void = null_mut();
            if let Ok(hr) = safe_call(
                psf,
                10,
                &[
                    0,
                    1,
                    (&raw const child_ptr) as u64,
                    (&raw const IID_IEXTRACT_ICON_W) as u64,
                    0,
                    (&raw mut raw_w) as u64,
                ],
            ) {
                if hr >= 0 {
                    if let Some(obj) = OwnedCom::from_raw(raw_w) {
                        return Ok(Extractor::Wide(obj));
                    }
                }
            }
        }

        // Retail 0xd687e..0xd688b: if pidl != NULL && (uFlags & GIL_ASYNC), return E_PENDING.
        if (u_flags & GIL_ASYNC) != 0 {
            return Err(E_PENDING);
        }

        // Retail 0xd688d..0xd69f6: fallback to IShellFolder::GetUIObjectOf(..., IID_IExtractIconA).
        if read_pidl_checked(pidl).is_none() {
            return Err(E_POINTER);
        }
        let child_ptr = pidl;
        let mut raw_a: *mut c_void = null_mut();
        let hr = safe_call(
            psf,
            10,
            &[
                0,
                1,
                (&raw const child_ptr) as u64,
                (&raw const IID_IEXTRACT_ICON_A) as u64,
                0,
                (&raw mut raw_a) as u64,
            ],
        )?;
        if hr < 0 {
            return Err(hr);
        }
        let obj = OwnedCom::from_raw(raw_a).ok_or(E_FAIL)?;
        return Ok(Extractor::Ansi(obj));
    }

    // Retail 0xd6994..0xd69c8: pidl == NULL -> GetUIObjectOf(0, 0, NULL, IID_IExtractIconW),
    // then 0xd688d..0xd69f6 -> GetUIObjectOf(0, 0, NULL, IID_IExtractIconA).
    let mut raw_w: *mut c_void = null_mut();
    if let Ok(hr) = safe_call(
        psf,
        10,
        &[
            0,
            0,
            0,
            (&raw const IID_IEXTRACT_ICON_W) as u64,
            0,
            (&raw mut raw_w) as u64,
        ],
    ) {
        if hr >= 0 {
            if let Some(obj) = OwnedCom::from_raw(raw_w) {
                return Ok(Extractor::Wide(obj));
            }
        }
    }

    let mut raw_a: *mut c_void = null_mut();
    let hr = safe_call(
        psf,
        10,
        &[
            0,
            0,
            0,
            (&raw const IID_IEXTRACT_ICON_A) as u64,
            0,
            (&raw mut raw_a) as u64,
        ],
    )?;
    if hr < 0 {
        return Err(hr);
    }
    let obj = OwnedCom::from_raw(raw_a).ok_or(E_FAIL)?;
    Ok(Extractor::Ansi(obj))
}

unsafe fn get_icon_index_given_extractor(
    psf: *mut c_void,
    pidl: *const u8,
    pidl_key: &[u8],
    u_flags: u32,
    extractor: &Extractor,
    default_idx: i32,
    pi_icon_index: *mut i32,
) -> HRESULT {
    let loc_flags = u_flags | GIL_FORSHELL;
    let (hr_loc, mut loc) = extractor.get_icon_location(loc_flags);

    // Retail 0xd710b..0xd712d: GIL_NOTFILENAME + "*" -> direct system image list index.
    if hr_loc >= 0 && (loc.out_flags & GIL_NOTFILENAME) != 0 && loc.is_star() {
        return if write_out_index(pi_icon_index, loc.i_icon) {
            hr_loc
        } else {
            E_POINTER
        };
    }

    // Retail 0xd7132..0xd7134 & 0xd727e..0xd728d: E_PENDING handling.
    if hr_loc == E_PENDING {
        if (u_flags & GIL_ASYNC) == 0 {
            return if write_out_index(pi_icon_index, default_idx) {
                E_FAIL
            } else {
                E_POINTER
            };
        }
        let idx = resolve_async_placeholder(psf, pidl, loc_flags, extractor, &loc, default_idx);
        return if write_out_index(pi_icon_index, idx) {
            E_PENDING
        } else {
            E_POINTER
        };
    }

    // Retail 0xd713a..0xd713c & 0xd71fb..0xd7215: other negative HRESULTs.
    if hr_loc < 0 {
        return if write_out_index(pi_icon_index, default_idx) {
            hr_loc
        } else {
            E_POINTER
        };
    }

    // Retail 0xd7142..0xd7145 & 0xd7270: empty filename sets GIL_NOTFILENAME.
    if loc.wide[0] == 0 {
        loc.out_flags |= GIL_NOTFILENAME;
    }

    // Retail 0xd715f..0xd7195: cache lookup/resolution for filename locations when not GIL_DONTCACHE.
    if hr_loc == S_OK
        && (loc.out_flags & GIL_DONTCACHE) == 0
        && (loc.out_flags & GIL_NOTFILENAME) == 0
        && loc.wide[0] != 0
    {
        let cached = shell32::Shell_GetCachedImageIndexW(
            loc.wide.as_ptr(),
            loc.i_icon,
            loc.out_flags,
        );
        if cached >= 0 {
            return if write_out_index(pi_icon_index, cached) {
                S_OK
            } else {
                E_POINTER
            };
        }
    }

    // Retail 0xd7196..0xd7199 & 0xd7409: S_FALSE -> default document icon.
    if hr_loc == S_FALSE {
        return if write_out_index(pi_icon_index, default_idx) {
            S_FALSE
        } else {
            E_POINTER
        };
    }

    // Retail 0xd719f..0xd7215: GIL_ASYNC does not invoke Extract; resolves default/fallback -> E_PENDING.
    if (u_flags & GIL_ASYNC) != 0 {
        let idx = resolve_async_placeholder(psf, pidl, loc_flags, extractor, &loc, default_idx);
        return if write_out_index(pi_icon_index, idx) {
            E_PENDING
        } else {
            E_POINTER
        };
    }

    // Retail 0xd7292..0xd7408: synchronous Extract -> optional SHDefExtractIconW -> insert into ShellImages.
    let cx_large = {
        let m = GetSystemMetrics(SM_CXICON);
        if (1..=256).contains(&m) { m as u32 } else { 32 }
    };
    let cx_small = {
        let m = GetSystemMetrics(SM_CXSMICON);
        if (1..=256).contains(&m) { m as u32 } else { 16 }
    };
    let icon_size = ((cx_small & 0xFFFF) << 16) | (cx_large & 0xFFFF);

    let (mut hr_ext, mut large, mut small) = extractor.extract(&loc, icon_size);
    if hr_ext == S_FALSE && (loc.out_flags & GIL_NOTFILENAME) == 0 && loc.wide[0] != 0 {
        let mut raw_l: usize = 0;
        let mut raw_s: usize = 0;
        hr_ext = shell32::SHDefExtractIconW(
            loc.wide.as_ptr(),
            loc.i_icon,
            loc.out_flags,
            &mut raw_l,
            &mut raw_s,
            icon_size,
        );
        large = OwnedIcon::from_raw(raw_l);
        small = OwnedIcon::from_raw(raw_s);
    }

    if hr_ext == S_OK && large.is_valid() {
        if let Some(idx) = materialize_extracted_icon(
            pidl_key,
            &loc.wide,
            loc.i_icon,
            loc.out_flags,
            u_flags,
            &large,
            &small,
        ) {
            return if write_out_index(pi_icon_index, idx) {
                S_OK
            } else {
                E_POINTER
            };
        }
    }

    // Retail 0xd733f..0xd735d: extraction failed -> GetFallbackIcon, return S_FALSE.
    let fb = get_fallback_icon(psf, pidl, loc.out_flags, &loc.wide);
    let final_idx = if fb >= 0 { fb } else { default_idx };
    if write_out_index(pi_icon_index, final_idx) {
        S_FALSE
    } else {
        E_POINTER
    }
}

/// `windows.storage.dll` ordinal `#873` (`SHIconIndexFromPIDL`, ordinal-only).
///
/// Verified Win64 signature (`Windows.Storage.dll` `10.0.26100.863`, RVA `0xd6550`):
/// `HRESULT WINAPI SHIconIndexFromPIDL(IShellFolder *psf, PCUITEMID_CHILD pidl, UINT uFlags, int *piIconIndex)`
pub(super) unsafe extern "win64" fn sh_icon_index_from_pidl(
    psf: *mut c_void,
    pidl: *const u8,
    u_flags: u32,
    pi_icon_index: *mut i32,
) -> HRESULT {
    if !write_out_index(pi_icon_index, -1) {
        return E_POINTER;
    }
    if psf.is_null() || com_method(psf, 0).is_err() {
        return E_POINTER;
    }
    let pidl_snapshot = if !pidl.is_null() {
        match read_pidl_checked(pidl) {
            Some(bytes) => Some(bytes),
            None => return E_INVALIDARG,
        }
    } else {
        None
    };

    // Retail 0xd6569..0xd6592: QueryInterface(IID_IShellIcon, &psi); keep psi alive across SHGetIconIndexFromPIDL.
    let psi = safe_qi(psf, &IID_ISHELL_ICON).ok();

    // Retail 0xd6634..0xd6637 & 0xd6952..0xd6989: IShellIcon::GetIconOf fast path.
    if let Some(ref shell_icon) = psi {
        let mut idx: i32 = -1;
        if let Ok(hr) = safe_call(
            shell_icon.as_ptr(),
            3,
            &[pidl as u64, u_flags as u64, (&raw mut idx) as u64],
        ) {
            if idx != -1 && (hr == S_OK || hr == E_PENDING) {
                return if write_out_index(pi_icon_index, idx) {
                    hr
                } else {
                    E_POINTER
                };
            }
        }
    }

    // Retail 0xd663d..0xd6650: preload stock default document icon; bit 0x4000 returns E_PENDING immediately.
    let default_idx = stock_icon_index(SIID_DOCNOASSOC);
    if !write_out_index(pi_icon_index, default_idx) {
        return E_POINTER;
    }
    if (u_flags & GIL_ASYNC_ONLY_FLAG) != 0 {
        return E_PENDING;
    }

    // Retail 0xd6653..0xd6838 & 0xd687e..0xd69ff: acquire IExtractIconW (via IThumbnailHandlerFactory /
    // GetUIObjectOf) or fall back to IExtractIconA.
    let extractor = match acquire_extractor(psf, pidl, u_flags) {
        Ok(ext) => ext,
        Err(hr) => return hr,
    };

    let psf_fallback_key = (psf as usize).to_le_bytes();
    let pidl_key: &[u8] = match pidl_snapshot.as_deref() {
        Some(bytes) => bytes,
        None => &psf_fallback_key,
    };

    get_icon_index_given_extractor(
        psf,
        pidl,
        pidl_key,
        u_flags,
        &extractor,
        default_idx,
        pi_icon_index,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::misc::comctl32_v6::{ImageList_GetIcon, ImageList_GetImageCount};
    use crate::strings::to_wide_z;
    use crate::types::{NULL, TRUE};
    use crate::user32::cursor::{icon_dimensions, CreateIcon};
    use std::sync::atomic::AtomicU32;

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    unsafe fn make_solid_icon(w: i32, h: i32, bgra: [u8; 4]) -> usize {
        let stride = (w as usize).div_ceil(16) * 2;
        let and = vec![0u8; stride * (h as usize)];
        let mut xor = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..((w as usize) * (h as usize)) {
            xor.extend_from_slice(&bgra);
        }
        let icon = CreateIcon(NULL, w, h, 1, 32, and.as_ptr(), xor.as_ptr());
        assert_ne!(icon, 0);
        icon
    }

    // -----------------------------------------------------------------------
    // Mock COM provider for native unit tests
    // -----------------------------------------------------------------------

    #[derive(Clone)]
    struct MockExtractCfg {
        wide: bool,
        loc_hr: HRESULT,
        loc_file: String,
        loc_index: i32,
        loc_flags: u32,
        def_hr: HRESULT,
        def_file: String,
        def_index: i32,
        def_flags: u32,
        extract_hr: HRESULT,
        extract_bgra: Option<[u8; 4]>,
    }

    impl Default for MockExtractCfg {
        fn default() -> Self {
            Self {
                wide: true,
                loc_hr: S_OK,
                loc_file: String::new(),
                loc_index: 0,
                loc_flags: 0,
                def_hr: E_FAIL,
                def_file: String::new(),
                def_index: -1,
                def_flags: 0,
                extract_hr: E_FAIL,
                extract_bgra: None,
            }
        }
    }

    struct MockExtract {
        cfg: MockExtractCfg,
    }

    unsafe extern "win64" fn mock_ext_qi(
        this: *mut ComObj<MockExtract>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let iid = if ComObj::inner(this).cfg.wide {
            IID_IEXTRACT_ICON_W
        } else {
            IID_IEXTRACT_ICON_A
        };
        qi_from_table(this, riid, ppv, &[(iid, this.cast())])
    }

    unsafe extern "win64" fn mock_ext_loc(
        this: *mut ComObj<MockExtract>,
        u_flags: u32,
        buf: *mut u8,
        cch_max: u32,
        pi_index: *mut i32,
        pw_flags: *mut u32,
    ) -> HRESULT {
        let m = ComObj::inner(this);
        let is_def = (u_flags & GIL_DEFAULTICON) != 0;
        let (hr, text, idx, flags) = if is_def {
            (m.cfg.def_hr, &m.cfg.def_file, m.cfg.def_index, m.cfg.def_flags)
        } else {
            (m.cfg.loc_hr, &m.cfg.loc_file, m.cfg.loc_index, m.cfg.loc_flags)
        };
        if !buf.is_null() && cch_max > 0 {
            if m.cfg.wide {
                let w = to_wide_z(text);
                let n = w.len().min(cch_max as usize);
                for (i, &u) in w[..n].iter().enumerate() {
                    write_unaligned(buf.cast::<u16>().add(i), u);
                }
                write_unaligned(buf.cast::<u16>().add(n - 1), 0);
            } else {
                let bytes = text.as_bytes();
                let n = bytes.len().min((cch_max as usize).saturating_sub(1));
                for (i, &b) in bytes[..n].iter().enumerate() {
                    write_unaligned(buf.add(i), b);
                }
                write_unaligned(buf.add(n), 0);
            }
        }
        if !pi_index.is_null() {
            write_unaligned(pi_index, idx);
        }
        if !pw_flags.is_null() {
            write_unaligned(pw_flags, flags);
        }
        hr
    }

    unsafe extern "win64" fn mock_ext_extract(
        this: *mut ComObj<MockExtract>,
        _file: *const u8,
        _idx: u32,
        phicon_large: *mut usize,
        phicon_small: *mut usize,
        _icon_size: u32,
    ) -> HRESULT {
        let m = ComObj::inner(this);
        if let Some(bgra) = m.cfg.extract_bgra {
            if !phicon_large.is_null() {
                write_unaligned(phicon_large, make_solid_icon(32, 32, bgra));
            }
            if !phicon_small.is_null() {
                write_unaligned(phicon_small, make_solid_icon(16, 16, bgra));
            }
        }
        m.cfg.extract_hr
    }

    fn mock_ext_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_ext_qi as *const () as usize,
                com_add_ref::<MockExtract> as *const () as usize,
                com_release::<MockExtract> as *const () as usize,
                mock_ext_loc as *const () as usize,
                mock_ext_extract as *const () as usize,
            ]
        })
    }

    struct MockFolder {
        shell_icon_vtbl: *const usize,
        thf_vtbl: *const usize,
        expose_shell_icon: bool,
        shell_icon_hr: HRESULT,
        shell_icon_idx: i32,
        protect_page_on_icon_of: usize,
        expose_thf: bool,
        thf_saw_async_param: AtomicU32,
        thf_calls: AtomicU32,
        ui_obj_w_calls: AtomicU32,
        ui_obj_a_calls: AtomicU32,
        ui_obj_saw_zero_cidl: AtomicU32,
        attrs_out: u32,
        extractor_w: Option<MockExtractCfg>,
        extractor_a: Option<MockExtractCfg>,
    }

    unsafe fn folder_from_icon(p: *mut c_void) -> *mut ComObj<MockFolder> {
        p.cast::<u8>()
            .sub(std::mem::offset_of!(ComObj<MockFolder>, inner.shell_icon_vtbl))
            .cast()
    }

    unsafe fn folder_from_thf(p: *mut c_void) -> *mut ComObj<MockFolder> {
        p.cast::<u8>()
            .sub(std::mem::offset_of!(ComObj<MockFolder>, inner.thf_vtbl))
            .cast()
    }

    unsafe extern "win64" fn mf_qi(
        this: *mut ComObj<MockFolder>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let f = ComObj::inner(this);
        let icon_ptr = if f.expose_shell_icon {
            std::ptr::addr_of!((*this).inner.shell_icon_vtbl).cast_mut().cast()
        } else {
            null_mut()
        };
        let thf_ptr = if f.expose_thf {
            std::ptr::addr_of!((*this).inner.thf_vtbl).cast_mut().cast()
        } else {
            null_mut()
        };
        qi_from_table(
            this,
            riid,
            ppv,
            &[
                (IID_ISHELL_FOLDER, this.cast()),
                (IID_ISHELL_ICON, icon_ptr),
                (IID_ITHUMBNAIL_HANDLER_FACTORY, thf_ptr),
            ],
        )
    }

    unsafe extern "win64" fn mf_unimpl(_this: *mut ComObj<MockFolder>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mf_get_attrs(
        this: *mut ComObj<MockFolder>,
        _cidl: u32,
        _apidl: *const *const u8,
        rgf_in_out: *mut u32,
    ) -> HRESULT {
        if !rgf_in_out.is_null() {
            let mask = read_unaligned(rgf_in_out);
            write_unaligned(rgf_in_out, mask & ComObj::inner(this).attrs_out);
        }
        S_OK
    }

    unsafe extern "win64" fn mf_get_ui_obj(
        this: *mut ComObj<MockFolder>,
        _hwnd: HWND,
        cidl: u32,
        _apidl: *const *const u8,
        riid: *const Guid,
        _res: *mut u32,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let f = ComObj::inner(this);
        if cidl == 0 {
            f.ui_obj_saw_zero_cidl.fetch_add(1, Ordering::Relaxed);
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IEXTRACT_ICON_W {
            f.ui_obj_w_calls.fetch_add(1, Ordering::Relaxed);
            if let Some(cfg) = &f.extractor_w {
                let ext = ComObj::new(mock_ext_vtbl(), MockExtract { cfg: cfg.clone() });
                write_unaligned(ppv, ext.cast());
                return S_OK;
            }
            return E_NOINTERFACE;
        }
        if iid == IID_IEXTRACT_ICON_A {
            f.ui_obj_a_calls.fetch_add(1, Ordering::Relaxed);
            if let Some(cfg) = &f.extractor_a {
                let ext = ComObj::new(mock_ext_vtbl(), MockExtract { cfg: cfg.clone() });
                write_unaligned(ppv, ext.cast());
                return S_OK;
            }
            return E_NOINTERFACE;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mf_icon_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        mf_qi(folder_from_icon(this), riid, ppv)
    }
    unsafe extern "win64" fn mf_icon_addref(this: *mut c_void) -> u32 {
        ComObj::add_ref(folder_from_icon(this))
    }
    unsafe extern "win64" fn mf_icon_release(this: *mut c_void) -> u32 {
        ComObj::release(folder_from_icon(this))
    }
    unsafe extern "win64" fn mf_icon_get_icon_of(
        this: *mut c_void,
        _pidl: *const u8,
        _flags: u32,
        out_idx: *mut i32,
    ) -> HRESULT {
        let f = ComObj::inner(folder_from_icon(this));
        if f.protect_page_on_icon_of != 0 {
            let mut old = 0u32;
            let _ = VirtualProtect(
                f.protect_page_on_icon_of as *mut c_void,
                0x4000,
                PAGE_NOACCESS,
                &mut old,
            );
        }
        if !out_idx.is_null() {
            write_unaligned(out_idx, f.shell_icon_idx);
        }
        f.shell_icon_hr
    }

    unsafe extern "win64" fn mf_thf_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        mf_qi(folder_from_thf(this), riid, ppv)
    }
    unsafe extern "win64" fn mf_thf_addref(this: *mut c_void) -> u32 {
        ComObj::add_ref(folder_from_thf(this))
    }
    unsafe extern "win64" fn mf_thf_release(this: *mut c_void) -> u32 {
        ComObj::release(folder_from_thf(this))
    }
    unsafe extern "win64" fn mf_thf_get_handler(
        this: *mut c_void,
        _pidl: *const u8,
        pbc: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let f = ComObj::inner(folder_from_thf(this));
        f.thf_calls.fetch_add(1, Ordering::Relaxed);
        if !pbc.is_null() {
            let key = to_wide_z("GetAsyncHandler");
            let mut param: *mut c_void = null_mut();
            if let Ok(S_OK) = safe_call(pbc, 10, &[key.as_ptr() as u64, (&raw mut param) as u64]) {
                if !param.is_null() {
                    f.thf_saw_async_param.fetch_add(1, Ordering::Relaxed);
                    com_call_release(param);
                }
            }
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IEXTRACT_ICON_W {
            if let Some(cfg) = &f.extractor_w {
                let ext = ComObj::new(mock_ext_vtbl(), MockExtract { cfg: cfg.clone() });
                write_unaligned(ppv, ext.cast());
                return S_OK;
            }
        }
        E_NOINTERFACE
    }

    fn mf_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mf_qi as *const () as usize,
                com_add_ref::<MockFolder> as *const () as usize,
                com_release::<MockFolder> as *const () as usize,
                mf_unimpl as *const () as usize,
                mf_unimpl as *const () as usize,
                mf_unimpl as *const () as usize,
                mf_unimpl as *const () as usize,
                mf_unimpl as *const () as usize,
                mf_unimpl as *const () as usize,
                mf_get_attrs as *const () as usize,
                mf_get_ui_obj as *const () as usize,
                mf_unimpl as *const () as usize,
                mf_unimpl as *const () as usize,
            ]
        })
    }

    fn mf_icon_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mf_icon_qi as *const () as usize,
                mf_icon_addref as *const () as usize,
                mf_icon_release as *const () as usize,
                mf_icon_get_icon_of as *const () as usize,
            ]
        })
    }

    fn mf_thf_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mf_thf_qi as *const () as usize,
                mf_thf_addref as *const () as usize,
                mf_thf_release as *const () as usize,
                mf_thf_get_handler as *const () as usize,
            ]
        })
    }

    fn new_mock_folder(mut f: MockFolder) -> *mut ComObj<MockFolder> {
        f.shell_icon_vtbl = mf_icon_vtbl();
        f.thf_vtbl = mf_thf_vtbl();
        ComObj::new(mf_vtbl(), f)
    }

    fn default_mock_folder() -> MockFolder {
        MockFolder {
            shell_icon_vtbl: std::ptr::null(),
            thf_vtbl: std::ptr::null(),
            expose_shell_icon: false,
            shell_icon_hr: S_FALSE,
            shell_icon_idx: -1,
            protect_page_on_icon_of: 0,
            expose_thf: false,
            thf_saw_async_param: AtomicU32::new(0),
            thf_calls: AtomicU32::new(0),
            ui_obj_w_calls: AtomicU32::new(0),
            ui_obj_a_calls: AtomicU32::new(0),
            ui_obj_saw_zero_cidl: AtomicU32::new(0),
            attrs_out: 0,
            extractor_w: None,
            extractor_a: None,
        }
    }

    fn simple_pidl(tag: u8) -> [u8; 6] {
        [4, 0, 0x72, tag, 0, 0]
    }

    #[test]
    fn null_and_invalid_arguments_rejected() {
        let _guard = serial();
        unsafe {
            assert_eq!(sh_icon_index_from_pidl(null_mut(), std::ptr::null(), 0, null_mut()), E_POINTER);
            let mut idx = 99;
            assert_eq!(sh_icon_index_from_pidl(null_mut(), std::ptr::null(), 0, &mut idx), E_POINTER);
            assert_eq!(idx, -1);

            let folder = new_mock_folder(default_mock_folder());
            let bad_pidl: [u8; 4] = [1, 0, 0, 0]; // cb = 1 (< 2) is invalid
            idx = 55;
            assert_eq!(
                sh_icon_index_from_pidl(folder.cast(), bad_pidl.as_ptr(), 0, &mut idx),
                E_INVALIDARG
            );
            assert_eq!(idx, -1);
            assert_eq!(ComObj::release(folder), 0);
        }
    }

    #[test]
    fn desktop_folder_matches_real_system_image_lists() {
        let _guard = serial();
        let win_dir = format!(r"C:\icon213_test_dir_{}", std::process::id());
        let _mount = crate::path::tests::temp_mount(&win_dir);
        unsafe {
            let mut desktop: *mut c_void = null_mut();
            assert_eq!(shell32::SHGetDesktopFolder(&mut desktop), S_OK);
            let pidl = shell32::ILCreateFromPathW(to_wide_z(&win_dir).as_ptr());
            assert!(!pidl.is_null());

            let mut closed = -1;
            assert_eq!(sh_icon_index_from_pidl(desktop, pidl, 0, &mut closed), S_OK);
            assert!(closed >= 0);

            let mut mapped_large = -1;
            let mapped = shell32::SHMapPIDLToSystemImageListIndex(desktop, pidl, &mut mapped_large);
            assert_eq!(closed, mapped);
            assert_eq!(closed, mapped_large);

            let mut open = -1;
            assert_eq!(
                sh_icon_index_from_pidl(desktop, pidl, GIL_OPENICON, &mut open),
                S_OK
            );
            assert!(open >= 0);
            assert_ne!(open, closed);

            let mut himl_large: *mut c_void = null_mut();
            let mut himl_small: *mut c_void = null_mut();
            assert_eq!(shell32::Shell_GetImageLists(&mut himl_large, &mut himl_small), TRUE);
            assert!(closed < ImageList_GetImageCount(himl_large));
            assert!(open < ImageList_GetImageCount(himl_small));

            let hicon = ImageList_GetIcon(himl_large, closed, 0);
            assert_ne!(hicon, 0);
            assert_eq!(icon_dimensions(hicon), Some((32, 32)));
            assert_eq!(DestroyIcon(hicon), TRUE);

            shell32::ILFree(pidl);
            com_call_release(desktop);
        }
    }

    #[test]
    fn shell_icon_fast_path_and_async_only_flag() {
        let _guard = serial();
        unsafe {
            let pidl = simple_pidl(1);

            // Fast path: IShellIcon::GetIconOf returns S_OK + 42.
            let f1 = new_mock_folder(MockFolder {
                expose_shell_icon: true,
                shell_icon_hr: S_OK,
                shell_icon_idx: 42,
                ..default_mock_folder()
            });
            let mut idx = -1;
            assert_eq!(sh_icon_index_from_pidl(f1.cast(), pidl.as_ptr(), 0, &mut idx), S_OK);
            assert_eq!(idx, 42);
            assert_eq!(ComObj::inner(f1).ui_obj_w_calls.load(Ordering::Relaxed), 0);
            assert_eq!(ComObj::ref_count(f1), 1);
            assert_eq!(ComObj::release(f1), 0);

            // Fast path: IShellIcon::GetIconOf returns E_PENDING + 7.
            let f2 = new_mock_folder(MockFolder {
                expose_shell_icon: true,
                shell_icon_hr: E_PENDING,
                shell_icon_idx: 7,
                ..default_mock_folder()
            });
            idx = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f2.cast(), pidl.as_ptr(), GIL_ASYNC, &mut idx),
                E_PENDING
            );
            assert_eq!(idx, 7);
            assert_eq!(ComObj::release(f2), 0);

            // 0x4000 early-out: returns E_PENDING with stock SIID_DOCNOASSOC without GetUIObjectOf.
            let f3 = new_mock_folder(default_mock_folder());
            idx = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f3.cast(), pidl.as_ptr(), GIL_ASYNC_ONLY_FLAG, &mut idx),
                E_PENDING
            );
            assert_eq!(idx, stock_icon_index(SIID_DOCNOASSOC));
            assert_eq!(ComObj::inner(f3).ui_obj_w_calls.load(Ordering::Relaxed), 0);
            assert_eq!(ComObj::release(f3), 0);
        }
    }

    #[test]
    fn thumbnail_handler_factory_async_and_pending_defaulticon() {
        let _guard = serial();
        unsafe {
            let pidl = simple_pidl(2);
            let shell_dll = format!(r"{}\shell32.dll", crate::kernel32::sysinfo::SYSTEM_DIR);
            let folder_idx =
                shell32::Shell_GetCachedImageIndexW(to_wide_z(&shell_dll).as_ptr(), -4, 0);
            assert!(folder_idx >= 0);

            let f = new_mock_folder(MockFolder {
                expose_thf: true,
                extractor_w: Some(MockExtractCfg {
                    wide: true,
                    loc_hr: E_PENDING,
                    def_hr: S_OK,
                    def_file: shell_dll.clone(),
                    def_index: -4,
                    def_flags: 0,
                    ..Default::default()
                }),
                ..default_mock_folder()
            });

            // With GIL_ASYNC: passes IBindCtx("GetAsyncHandler") to IThumbnailHandlerFactory and retries GIL_DEFAULTICON.
            let mut idx = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f.cast(), pidl.as_ptr(), GIL_ASYNC, &mut idx),
                E_PENDING
            );
            assert_eq!(idx, folder_idx);
            assert_eq!(ComObj::inner(f).thf_calls.load(Ordering::Relaxed), 1);
            assert_eq!(ComObj::inner(f).thf_saw_async_param.load(Ordering::Relaxed), 1);

            // Without GIL_ASYNC: E_PENDING from GetIconLocation becomes E_FAIL with stock(0).
            idx = -1;
            assert_eq!(sh_icon_index_from_pidl(f.cast(), pidl.as_ptr(), 0, &mut idx), E_FAIL);
            assert_eq!(idx, stock_icon_index(SIID_DOCNOASSOC));
            assert_eq!(ComObj::release(f), 0);
        }
    }

    #[test]
    fn star_direct_index_custom_extract_ansi_fallback_and_dontcache() {
        let _guard = serial();
        unsafe {
            // "*" + GIL_NOTFILENAME -> direct index.
            let pidl_star = simple_pidl(3);
            let f_star = new_mock_folder(MockFolder {
                extractor_w: Some(MockExtractCfg {
                    wide: true,
                    loc_hr: S_OK,
                    loc_file: "*".into(),
                    loc_index: 123,
                    loc_flags: GIL_NOTFILENAME,
                    ..Default::default()
                }),
                ..default_mock_folder()
            });
            let mut idx = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f_star.cast(), pidl_star.as_ptr(), 0, &mut idx),
                S_OK
            );
            assert_eq!(idx, 123);
            assert_eq!(ComObj::release(f_star), 0);

            // IExtractIconA fallback with opaque custom HICON materialized into real ShellImages.
            let pidl_a = simple_pidl(4);
            let f_a = new_mock_folder(MockFolder {
                extractor_w: None,
                extractor_a: Some(MockExtractCfg {
                    wide: false,
                    loc_hr: S_OK,
                    loc_file: "ansi_opaque_token".into(),
                    loc_index: 9,
                    loc_flags: GIL_NOTFILENAME,
                    extract_hr: S_OK,
                    extract_bgra: Some([0x10, 0x20, 0xF0, 0xFF]),
                    ..Default::default()
                }),
                ..default_mock_folder()
            });
            let mut idx1 = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f_a.cast(), pidl_a.as_ptr(), 0, &mut idx1),
                S_OK
            );
            assert!(idx1 >= 0);
            assert_eq!(ComObj::inner(f_a).ui_obj_a_calls.load(Ordering::Relaxed), 1);

            let mut idx2 = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f_a.cast(), pidl_a.as_ptr(), 0, &mut idx2),
                S_OK
            );
            assert_eq!(idx1, idx2);

            let mut himl_large: *mut c_void = null_mut();
            assert_eq!(shell32::Shell_GetImageLists(&mut himl_large, null_mut()), TRUE);
            let hicon = ImageList_GetIcon(himl_large, idx1, 0);
            assert_ne!(hicon, 0);
            assert_eq!(DestroyIcon(hicon), TRUE);
            assert_eq!(ComObj::release(f_a), 0);

            // GIL_DONTCACHE allocates a distinct slot on each call.
            let pidl_dc = simple_pidl(5);
            let f_dc = new_mock_folder(MockFolder {
                extractor_w: Some(MockExtractCfg {
                    wide: true,
                    loc_hr: S_OK,
                    loc_file: "dc_token".into(),
                    loc_index: 1,
                    loc_flags: GIL_NOTFILENAME | GIL_DONTCACHE,
                    extract_hr: S_OK,
                    extract_bgra: Some([0x20, 0xE0, 0x30, 0xFF]),
                    ..Default::default()
                }),
                ..default_mock_folder()
            });
            let (mut dc1, mut dc2) = (-1, -1);
            assert_eq!(sh_icon_index_from_pidl(f_dc.cast(), pidl_dc.as_ptr(), 0, &mut dc1), S_OK);
            assert_eq!(sh_icon_index_from_pidl(f_dc.cast(), pidl_dc.as_ptr(), 0, &mut dc2), S_OK);
            assert!(dc1 >= 0 && dc2 >= 0 && dc1 != dc2);
            assert_eq!(ComObj::release(f_dc), 0);
        }
    }

    #[test]
    fn fallback_icons_null_pidl_and_callback_revalidation() {
        let _guard = serial();
        unsafe {
            let pidl = simple_pidl(6);

            // Fallback -> SIID_FOLDER when SFGAO_FOLDER is reported.
            let f_dir = new_mock_folder(MockFolder {
                attrs_out: SFGAO_FOLDER,
                extractor_w: Some(MockExtractCfg {
                    wide: true,
                    loc_hr: S_OK,
                    loc_file: "opaque_fail".into(),
                    loc_index: 0,
                    loc_flags: GIL_NOTFILENAME,
                    extract_hr: E_FAIL,
                    ..Default::default()
                }),
                ..default_mock_folder()
            });
            let mut idx = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f_dir.cast(), pidl.as_ptr(), 0, &mut idx),
                S_FALSE
            );
            assert_eq!(idx, stock_icon_index(SIID_FOLDER));
            assert_eq!(ComObj::release(f_dir), 0);

            // Fallback -> SIID_APPLICATION when GIL_PERINSTANCE + .exe path.
            let f_exe = new_mock_folder(MockFolder {
                extractor_w: Some(MockExtractCfg {
                    wide: true,
                    loc_hr: S_OK,
                    loc_file: r"C:\missing\tool.exe".into(),
                    loc_index: 0,
                    loc_flags: GIL_PERINSTANCE,
                    extract_hr: E_FAIL,
                    ..Default::default()
                }),
                ..default_mock_folder()
            });
            idx = -1;
            assert_eq!(
                sh_icon_index_from_pidl(f_exe.cast(), pidl.as_ptr(), 0, &mut idx),
                S_FALSE
            );
            assert_eq!(idx, stock_icon_index(SIID_APPLICATION));
            assert_eq!(ComObj::release(f_exe), 0);

            // NULL pidl invokes GetUIObjectOf with cidl == 0.
            let f_null = new_mock_folder(MockFolder {
                extractor_w: Some(MockExtractCfg {
                    wide: true,
                    loc_hr: S_OK,
                    loc_file: "*".into(),
                    loc_index: 19,
                    loc_flags: GIL_NOTFILENAME,
                    ..Default::default()
                }),
                ..default_mock_folder()
            });
            idx = -1;
            assert_eq!(sh_icon_index_from_pidl(f_null.cast(), std::ptr::null(), 0, &mut idx), S_OK);
            assert_eq!(idx, 19);
            assert_eq!(ComObj::inner(f_null).ui_obj_saw_zero_cidl.load(Ordering::Relaxed), 1);
            assert_eq!(ComObj::release(f_null), 0);

            // Callback revokes write access to pi_icon_index -> revalidation returns E_POINTER safely.
            let page = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            let f_reval = new_mock_folder(MockFolder {
                expose_shell_icon: true,
                shell_icon_hr: S_OK,
                shell_icon_idx: 33,
                protect_page_on_icon_of: page as usize,
                ..default_mock_folder()
            });
            assert_eq!(
                sh_icon_index_from_pidl(f_reval.cast(), pidl.as_ptr(), 0, page.cast::<i32>()),
                E_POINTER
            );
            assert_eq!(ComObj::release(f_reval), 0);
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
        }
    }
}
