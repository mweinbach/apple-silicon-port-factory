//! Retail Windows 10 x64 `urlmon.dll` guest-local implementations for the
//! remaining Wine 12 `urlmon.spec` exceptions, verified via read-only static
//! disassembly (`llvm-objdump -p -d --no-show-raw-insn`) of Microsoft
//! `urlmon.dll` `11.0.14393.9611` x64 (ImageBase `0x180000000`, timestamp
//! `0x6ac8d4a9`, SHA256
//! `f974429fae8cddfaf2bb0ac819b5c42ee24394cace21d6359fb8d2d5e5078d12`):
//!
//! - `CDLGetLongPathNameA` (Wine 12 ordinal `1`, named; retail ord `126`, RVA
//!   `0xb4140`): `unsafe extern "win64" fn(LPSTR, LPCSTR, u32) -> u32`.
//!   Swaps `rcx`/`rdx` (`lpszLongPath` first, `lpszShortPath` second) and
//!   tail-jumps to `api-ms-win-core-file-l1-2-1.dll!GetLongPathNameA`
//!   (`0x1801219b8`).
//! - `CDLGetLongPathNameW` (Wine 12 ordinal `2`, named; retail ord `127`, RVA
//!   `0xb4160`): `unsafe extern "win64" fn(LPWSTR, LPCWSTR, u32) -> u32`.
//!   Swaps `rcx`/`rdx` and tail-jumps to
//!   `api-ms-win-core-file-l1-2-1.dll!GetLongPathNameW` (`0x1801219b0`).
//! - `GetMarkOfTheWeb` (named; retail ord `189`, RVA `0xfa410..0xfa4ef`,
//!   helpers `0xf9e6c`, `0xfa010`, `0xf9cc4`, `0xf9d50`):
//!   `unsafe extern "win64" fn(LPCSTR, LPCSTR, u32, *mut LPSTR) -> HRESULT`.
//!   Uses `CreateUriFromMultiByteString` (`0x0300_2b80`), inspects `IUri`
//!   scheme (`FTP=1`/`HTTP=2`/`HTTPS=11`) and property mask `0x44a0`
//!   (`FRAGMENT | PASSWORD | QUERY | USER_NAME`), strips those properties via
//!   `CreateIUriBuilder` + `RemoveProperties(0x44a0)` + `CreateUriSimple` +
//!   `GetDisplayUri`, and allocates
//!   `"<!-- saved from url=(%04d)<url> -->\r\n"` with `LocalAlloc(LMEM_FIXED)`
//!   (freed by the caller via `LocalFree`).
//! - `PrivateCoInstall` (named; retail ord `212`, RVA `0xb3e50..0xb3f6a`,
//!   called by `CoInstall` `0xb3da0`):
//!   `unsafe extern "win64" fn(*mut c_void, u32, *const c_void, *const c_void, LPWSTR) -> HRESULT`.
//!   Unpacks `uCLSSPEC` (`TYSPEC_CLSID=0`, `TYSPEC_FILEEXT=1`,
//!   `TYSPEC_MIMETYPE=2`, `TYSPEC_PROGID=3` -> `CLSIDFromString` + HKCR
//!   fallback, `4..=6`) and `QUERYCONTEXT` (`dwContext` at `+0`,
//!   `dwVersionHi/Lo` at `+0x18/+0x1c`), satisfies already-registered guest
//!   class factories (verifying Active Setup version when requested), and
//!   routes unsatisfied code bases through offline `AsyncInstallDistributionUnit`
//!   suppression (`CS_E_PACKAGE_NOTFOUND` when no code base is given).
//! - `URLDownloadA` (named; retail ord `229`, RVA `0xe6e30..0xe6e8a`, helper
//!   `0x638f8`): converts `szURL` via `CP_ACP` (`MultiByteToWideChar`) and
//!   calls `URLDownloadW(pCaller, wszURL, dwReserved, lpfnCB, 0)`.
//! - `URLDownloadW` (named; retail ord `234`, RVA `0xe6e90..0xe7123`):
//!   `unsafe extern "win64" fn(*mut c_void, LPCWSTR, u32, *mut c_void, u32) -> HRESULT`.
//!   Discovers `IBindHost` (`{fc4801a1-2ba9-11cf-a229-00aa003d7352}`) from
//!   `pCaller` via `IServiceProvider`, `IOleObject::GetClientSite ->
//!   IServiceProvider`, or `IObjectWithSite::GetSite(IID_IServiceProvider)`;
//!   delegates to `IBindHost::CreateMoniker` + `IBindHost::MonikerBindToStorage`
//!   (`IID_IStream`) when available, otherwise creates a moniker via
//!   `CreateURLMonikerEx(NULL, szURL, &pmk, URL_MK_UNIFORM)` and binds via
//!   `CreateAsyncBindCtx(0, lpfnCB, NULL, &pbc)` + `IMoniker::BindToStorage`
//!   (`IID_IStream`).
//! - `UrlMkBuildVersion` (named; retail ord `242`, RVA `0xa6d60`):
//!   `unsafe extern "win64" fn() -> u32`, returning `0x0017_0001`
//!   (`mov eax, 0x170001; ret`).
//! - `ZonesReInit` (named; retail ord `247`, RVA `0xfa8d0..0xfa935`):
//!   `unsafe extern "win64" fn(u32) -> HRESULT`. Re-reads guest registry
//!   `HKLM\Software\Policies\Microsoft\Windows\CurrentVersion\Internet Settings\`
//!   value `Security_HKLM_only` via `SHRegGetUSValueW` (`fIgnoreHKCU = TRUE`,
//!   4-byte default = cached value), converts `LSTATUS` via
//!   `HRESULT_FROM_WIN32`, and invalidates the guest `IEHarden` zone cache via
//!   `features::flush_zones_cache()`.
//!
//! # Reassessed & withheld `urlmon.dll` Wine 12 exceptions
//! - `CoInternetGetProtocolFlags` (retail ord `141`, RVA `0x7ef60`) and
//!   `GetClassURL` (retail ord `183`, RVA `0x7ef60`) are ICF-merged onto the
//!   same 6-byte body `mov eax, 0x80004001; ret` (unconditional `E_NOTIMPL`).
//!   Because both are failure-only in retail `urlmon.dll`, they are withheld
//!   and remain Wine 12 exceptions.
//!
//! # Scope and limitations
//! - Strictly guest-local: no host network access, no host identity or host
//!   Group Policy queries, and no ActiveX/CAB installer execution.
//! - `URLDownloadA`/`URLDownloadW` without a guest `IBindHost` only bind local
//!   guest `file://` URLs through `UrlMonikerObj::BindToStorage`; non-local
//!   network URLs fail cleanly with `INET_E_UNKNOWN_PROTOCOL` or
//!   `INET_E_INVALID_URL`.
//! - `PrivateCoInstall` never downloads or executes code; it succeeds only for
//!   already-registered guest COM class factories (subject to Active Setup
//!   version checks) and otherwise returns `CS_E_PACKAGE_NOTFOUND` or offline
//!   install policy errors (`INET_E_CODE_INSTALL_SUPPRESSED`, `E_ACCESSDENIED`,
//!   `INET_E_INVALID_URL`).
//! - `ZonesReInit` operates solely on the virtual guest registry and guest
//!   zone cache (`IEHarden`), never host Windows security policies.
//! - `GetMarkOfTheWeb` follows retail `11.0.14393.9611` (`0xfa428..0xfa496`)
//!   in formatting `(%04d)` from the original `strlen(pszURL)` while sizing the
//!   `LocalAlloc` buffer to fit the full output without truncating `" -->\r\n"`.

use super::callback::IID_IServiceProvider;
use super::features::flush_zones_cache;
use super::{
    AsyncInstallDistributionUnit, CreateAsyncBindCtx, CreateIUriBuilder, CreateURLMonikerEx,
    CreateUriFromMultiByteString, GetClassFileOrMime, OwnedComPtr, URL_MK_UNIFORM, URL_SCHEME_FTP,
    URL_SCHEME_HTTP, URL_SCHEME_HTTPS,
};
use crate::com::{
    com_call_qi, com_call_release, com_call_slot_raw, guid, Guid, IID_IClassFactory, IID_IStream,
};
use crate::kernel32::file::{GetLongPathNameA, GetLongPathNameW};
use crate::kernel32::memory::{read_terminated_bytes, LocalAlloc};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::ole32::{find_registered_class_object, parse_guid_str, CLSIDFromString};
use crate::misc::oleaut32::{SysFreeString, SysStringLen};
use crate::misc::shlwapi::SHRegGetUSValueW;
use crate::strings;
use crate::teb::set_last_error;
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_SUCCESS};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, LPCSTR, LPCWSTR, LPSTR,
    LPWSTR, S_OK, TRUE,
};
use crate::user32::guest;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of, addr_of_mut, null, null_mut, read_unaligned, write_unaligned};
use std::sync::atomic::{AtomicU32, Ordering};

const MAX_PATH_SCAN: usize = 32768;
const MAX_URL_SCAN: usize = 32768;

const URLMON_BUILD_VERSION: u32 = 0x0017_0001; // (23 << 16) | 1 (retail 0xa6d60)

const LMEM_FIXED: u32 = 0;
const MOTW_URI_CREATE_FLAGS: u32 = 0x0300_2b80;
const MOTW_STRIP_MASK: u32 = 0x44a0; // FRAGMENT (1<<5) | PASSWORD (1<<7) | QUERY (1<<10) | USER_NAME (1<<14)
const INTSAFE_E_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as HRESULT;

const CS_E_PACKAGE_NOTFOUND: HRESULT = 0x8004_0164u32 as HRESULT;
const CLSCTX_ALL: u32 = 0x17;
const CLSID_NULL: Guid = Guid::ZERO;
const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const ACTIVE_SETUP_COMPONENTS: &str = r"Software\Microsoft\Active Setup\Installed Components";
const ZONES_POLICY_KEY: &str =
    r"Software\Policies\Microsoft\Windows\CurrentVersion\Internet Settings\";
const ZONES_POLICY_VALUE: &str = "Security_HKLM_only";

const IID_IOLE_OBJECT: Guid = guid("00000112-0000-0000-c000-000000000046");
const IID_IOBJECT_WITH_SITE: Guid = guid("fc4801a3-2ba9-11cf-a229-00aa003d7352");
const IID_IBIND_HOST: Guid = guid("fc4801a1-2ba9-11cf-a229-00aa003d7352");

static SECURITY_HKLM_ONLY: AtomicU32 = AtomicU32::new(0);

pub(super) fn machine_zones_only() -> bool {
    SECURITY_HKLM_ONLY.load(Ordering::Acquire) != 0
}

unsafe fn read_ansi_checked(ptr: LPCSTR, max_bytes: usize) -> Result<Option<Vec<u8>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    read_terminated_bytes::<1>(ptr as usize, max_bytes)
        .map(Some)
        .map_err(|_| ())
}

unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<Option<Vec<u16>>, ()> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|_| ())?;
    Ok(Some(
        bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect(),
    ))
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
    if vtbl.is_null() || !guest::valid(vtbl as usize, vtbl_bytes, false) {
        return false;
    }
    (0..min_slots).all(|slot| {
        let address = vtbl.add(slot).read_unaligned();
        address != 0
            && !crate::is_unregistered_host_text(address)
            && crate::kernel32::memory::query(address).is_some_and(|page| {
                page.state == crate::kernel32::memory::MEM_COMMIT
                    && page.protect & 0xf0 != 0
                    && page.protect & 0x100 == 0
            })
    })
}

unsafe fn release_if_valid(obj: *mut c_void) {
    if !obj.is_null() && valid_com_vtable(obj, 3) {
        let _ = com_call_release(obj);
    }
}

unsafe fn qi_checked(obj: *mut c_void, iid: &Guid, min_slots: usize) -> Option<OwnedComPtr> {
    if obj.is_null() || !valid_com_vtable(obj, 1) {
        return None;
    }
    let mut out: *mut c_void = null_mut();
    let hr = com_call_qi(obj, iid, &mut out);
    if hr < 0 || out.is_null() {
        return None;
    }
    if !valid_com_vtable(out, min_slots.max(3)) {
        return None;
    }
    Some(OwnedComPtr(out))
}

#[inline]
fn hresult_from_win32(err: u32) -> HRESULT {
    let signed = err as i32;
    if signed <= 0 {
        signed
    } else {
        ((err & 0xffff) | 0x8007_0000) as HRESULT
    }
}

/// Retail `CDLGetLongPathNameA` (Wine 12 ordinal `1`; retail ord `126`, RVA `0xb4140`).
/// Parameter order is `(lpszLongPath, lpszShortPath, cchBuffer)` — swapped
/// relative to `kernel32!GetLongPathNameA`.
pub unsafe extern "win64" fn CDLGetLongPathNameA(
    lpsz_long: LPSTR,
    lpsz_short: LPCSTR,
    cch_buffer: u32,
) -> u32 {
    let Ok(Some(mut short_z)) = read_ansi_checked(lpsz_short, MAX_PATH_SCAN) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    short_z.push(0);

    let needed = GetLongPathNameA(short_z.as_ptr(), null_mut(), 0);
    if needed == 0 {
        return 0;
    }
    if lpsz_long.is_null() || cch_buffer < needed {
        return needed;
    }
    let needed_usize = needed as usize;
    if !guest::valid(lpsz_long as usize, needed_usize, true) {
        set_last_error(ERROR_NOACCESS);
        return 0;
    }

    let mut tmp = vec![0u8; needed_usize];
    let written = GetLongPathNameA(short_z.as_ptr(), tmp.as_mut_ptr(), needed);
    if written == 0 || written >= needed {
        return written;
    }
    std::ptr::copy_nonoverlapping(tmp.as_ptr(), lpsz_long, written as usize + 1);
    written
}

/// Retail `CDLGetLongPathNameW` (Wine 12 ordinal `2`; retail ord `127`, RVA `0xb4160`).
/// Parameter order is `(lpszLongPath, lpszShortPath, cchBuffer)` — swapped
/// relative to `kernel32!GetLongPathNameW`.
pub unsafe extern "win64" fn CDLGetLongPathNameW(
    lpsz_long: LPWSTR,
    lpsz_short: LPCWSTR,
    cch_buffer: u32,
) -> u32 {
    let Ok(Some(mut short_z)) = read_wide_checked(lpsz_short, MAX_PATH_SCAN) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    short_z.push(0);

    let needed = GetLongPathNameW(short_z.as_ptr(), null_mut(), 0);
    if needed == 0 {
        return 0;
    }
    if lpsz_long.is_null() || cch_buffer < needed {
        return needed;
    }
    let Some(byte_len) = (needed as usize).checked_mul(2) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if !guest::valid(lpsz_long as usize, byte_len, true) {
        set_last_error(ERROR_NOACCESS);
        return 0;
    }

    let mut tmp = vec![0u16; needed as usize];
    let written = GetLongPathNameW(short_z.as_ptr(), tmp.as_mut_ptr(), needed);
    if written == 0 || written >= needed {
        return written;
    }
    std::ptr::copy_nonoverlapping(
        tmp.as_ptr().cast::<u8>(),
        lpsz_long.cast::<u8>(),
        (written as usize + 1) * 2,
    );
    written
}

/// Retail `UrlMkBuildVersion` (retail ord `242`, RVA `0xa6d60`).
pub unsafe extern "win64" fn UrlMkBuildVersion() -> u32 {
    URLMON_BUILD_VERSION
}

/// Retail `ZonesReInit` (retail ord `247`, RVA `0xfa8d0..0xfa935`).
/// Re-reads guest `HKLM\...\Internet Settings\Security_HKLM_only` via
/// `SHRegGetUSValueW(fIgnoreHKCU = TRUE)` and flushes the guest zones cache.
pub unsafe extern "win64" fn ZonesReInit(_dw_reserved: u32) -> HRESULT {
    flush_zones_cache();

    let key_w = strings::to_wide_z(ZONES_POLICY_KEY);
    let val_w = strings::to_wide_z(ZONES_POLICY_VALUE);
    let default_val = 0u32;
    let mut current = default_val;
    let mut cb_data = size_of::<u32>() as u32;

    let status = SHRegGetUSValueW(
        key_w.as_ptr(),
        val_w.as_ptr(),
        null_mut(),
        addr_of_mut!(current).cast(),
        &mut cb_data,
        TRUE,
        addr_of!(default_val).cast(),
        size_of::<u32>() as u32,
    );
    if status == ERROR_SUCCESS {
        SECURITY_HKLM_ONLY.store(current, Ordering::Release);
        S_OK
    } else {
        hresult_from_win32(status)
    }
}

unsafe fn strip_motw_url(url_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut url_z = Vec::with_capacity(url_bytes.len() + 1);
    url_z.extend_from_slice(url_bytes);
    url_z.push(0);

    let mut raw_uri: *mut c_void = null_mut();
    let hr =
        CreateUriFromMultiByteString(url_z.as_ptr(), 0, 0, MOTW_URI_CREATE_FLAGS, 0, &mut raw_uri);
    if hr < 0 || raw_uri.is_null() {
        return None;
    }
    let uri = OwnedComPtr(raw_uri);

    let mut scheme: u32 = 0;
    let hr_scheme = com_call_slot_raw(uri.0, 24, &[addr_of_mut!(scheme) as u64])? as HRESULT;
    if hr_scheme < 0 {
        return None;
    }
    let mut props: u32 = 0;
    let hr_props = com_call_slot_raw(uri.0, 26, &[addr_of_mut!(props) as u64])? as HRESULT;
    if hr_props < 0 {
        return None;
    }
    if !matches!(scheme, URL_SCHEME_FTP | URL_SCHEME_HTTP | URL_SCHEME_HTTPS)
        || (props & MOTW_STRIP_MASK) == 0
    {
        return None;
    }

    let mut raw_builder: *mut c_void = null_mut();
    if CreateIUriBuilder(uri.0, 0, 0, &mut raw_builder) < 0 || raw_builder.is_null() {
        return None;
    }
    let builder = OwnedComPtr(raw_builder);

    let hr_rem = com_call_slot_raw(builder.0, 24, &[MOTW_STRIP_MASK as u64])? as HRESULT;
    if hr_rem < 0 {
        return None;
    }
    let mut raw_stripped: *mut c_void = null_mut();
    let hr_build =
        com_call_slot_raw(builder.0, 3, &[0, 0, addr_of_mut!(raw_stripped) as u64])? as HRESULT;
    if hr_build < 0 || raw_stripped.is_null() {
        return None;
    }
    let stripped = OwnedComPtr(raw_stripped);

    let mut bstr: *mut u16 = null_mut();
    let hr_disp = com_call_slot_raw(stripped.0, 9, &[addr_of_mut!(bstr) as u64])? as HRESULT;
    if hr_disp < 0 || bstr.is_null() {
        if !bstr.is_null() {
            SysFreeString(bstr);
        }
        return None;
    }
    let len = SysStringLen(bstr) as usize;
    let mut units = Vec::with_capacity(len);
    for i in 0..len {
        units.push(read_unaligned(bstr.add(i)));
    }
    SysFreeString(bstr);

    let (ansi, _) = wide_to_mb(0, 0, &units, None).ok()?;
    Some(ansi)
}

/// Retail `GetMarkOfTheWeb` (retail ord `189`, RVA `0xfa410..0xfa4ef`).
/// Allocates `"<!-- saved from url=(%04d)<url> -->\r\n"` via `LocalAlloc(LMEM_FIXED)`
/// (caller releases via `LocalFree`).
pub unsafe extern "win64" fn GetMarkOfTheWeb(
    psz_url: LPCSTR,
    _psz_file: LPCSTR,
    _dw_flags: u32,
    ppsz_mark: *mut LPSTR,
) -> HRESULT {
    if ppsz_mark.is_null() || !guest::valid(ppsz_mark as usize, size_of::<LPSTR>(), true) {
        return E_POINTER;
    }
    write_unaligned(ppsz_mark, null_mut());

    let Ok(Some(url_bytes)) = read_ansi_checked(psz_url, MAX_URL_SCAN) else {
        return E_INVALIDARG;
    };

    let orig_len = url_bytes.len();
    let stripped = strip_motw_url(&url_bytes);
    let effective = stripped.as_deref().unwrap_or(&url_bytes);

    let prefix = format!("<!-- saved from url=({orig_len:04})");
    const SUFFIX: &[u8] = b" -->\r\n";

    let total = match prefix
        .len()
        .checked_add(effective.len())
        .and_then(|n| n.checked_add(SUFFIX.len()))
        .and_then(|n| n.checked_add(1))
        .and_then(|n| u32::try_from(n).ok())
    {
        Some(n) => n as usize,
        None => return INTSAFE_E_ARITHMETIC_OVERFLOW,
    };

    let mem = LocalAlloc(LMEM_FIXED, total).cast::<u8>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }

    let mut dst = mem;
    std::ptr::copy_nonoverlapping(prefix.as_ptr(), dst, prefix.len());
    dst = dst.add(prefix.len());
    std::ptr::copy_nonoverlapping(effective.as_ptr(), dst, effective.len());
    dst = dst.add(effective.len());
    std::ptr::copy_nonoverlapping(SUFFIX.as_ptr(), dst, SUFFIX.len());
    dst = dst.add(SUFFIX.len());
    write_unaligned(dst, 0u8);

    write_unaligned(ppsz_mark, mem);
    S_OK
}

fn parse_active_version(text: &str) -> Result<(u32, u32), HRESULT> {
    let mut parts = text.split([',', '.']);
    let mut next = || {
        let part = parts.next().ok_or(E_FAIL)?.trim();
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(E_FAIL);
        }
        part.parse::<u16>().map(u32::from).map_err(|_| E_FAIL)
    };
    let ms = (next()? << 16) | next()?;
    let ls = (next()? << 16) | next()?;
    if parts.next().is_some() {
        return Err(E_FAIL);
    }
    Ok((ms, ls))
}

fn active_setup_version(class: Guid) -> Result<Option<(u32, u32)>, HRESULT> {
    let key = format!(r"{ACTIVE_SETUP_COMPONENTS}\{class:?}");
    match super::zones::dword(super::zones::HKLM, &key, "IsInstalled")? {
        None | Some(0) => Ok(None),
        Some(1) => {
            let raw = super::zones::registry_text(super::zones::HKLM, &key, "Version")?;
            raw.as_deref().map(parse_active_version).transpose()
        }
        Some(_) => Err(E_FAIL),
    }
}

fn clsid_from_braced_str(text: &str) -> Option<Guid> {
    if !text.starts_with('{') || !text.ends_with('}') || text.len() != 38 {
        return None;
    }
    parse_guid_str(text).map(Guid::from_bytes)
}

fn clsid_from_progid(progid: &str) -> Result<Option<Guid>, HRESULT> {
    if progid.is_empty() || progid.len() > 255 || progid.contains(['\\', '/']) {
        return Err(E_INVALIDARG);
    }
    let Some(raw) = super::zones::registry_text(HKCR, &format!(r"{progid}\CLSID"), "")? else {
        return Ok(None);
    };
    clsid_from_braced_str(&raw).map(Some).ok_or(E_FAIL)
}

unsafe fn resolve_private_clsspec(
    pbc: *mut c_void,
    spec: *const c_void,
) -> Result<Option<Guid>, HRESULT> {
    if !guest::valid(spec as usize, size_of::<u32>(), false) {
        return Err(E_INVALIDARG);
    }
    let tyspec = read_unaligned(spec.cast::<u32>());
    let needed_size = match tyspec {
        0 | 6 => 24,
        1..=5 => 16,
        _ => return Err(E_INVALIDARG),
    };
    if !guest::valid(spec as usize, needed_size, false) {
        return Err(E_INVALIDARG);
    }
    let payload = spec.cast::<u8>().add(8);
    if matches!(tyspec, 0 | 6) {
        return Ok(Some(read_unaligned(payload.cast::<Guid>())));
    }

    let name_ptr = read_unaligned(payload.cast::<LPCWSTR>());
    let Ok(Some(mut units)) = read_wide_checked(name_ptr, MAX_PATH_SCAN) else {
        return Err(E_INVALIDARG);
    };
    if units.is_empty() {
        return Err(E_INVALIDARG);
    }
    let text = String::from_utf16(&units).map_err(|_| E_INVALIDARG)?;
    if text.contains(char::is_control) {
        return Err(E_INVALIDARG);
    }
    units.push(0);

    match tyspec {
        1 => {
            // TYSPEC_FILEEXT
            if !text.starts_with('.') || text.len() > 255 || text.contains(['\\', '/']) {
                return Err(E_INVALIDARG);
            }
            if let Some(progid) = super::zones::registry_text(HKCR, &text, "")? {
                if let Some(id) = clsid_from_progid(&progid)? {
                    return Ok(Some(id));
                }
            }
            let mut clsid = CLSID_NULL;
            let hr = GetClassFileOrMime(pbc, units.as_ptr(), null(), 0, null(), 0, &mut clsid);
            if hr == S_OK && clsid != CLSID_NULL {
                Ok(Some(clsid))
            } else {
                Ok(None)
            }
        }
        2 => {
            // TYSPEC_MIMETYPE
            let mut clsid = CLSID_NULL;
            let hr = GetClassFileOrMime(pbc, null(), null(), 0, units.as_ptr(), 0, &mut clsid);
            if hr == S_OK && clsid != CLSID_NULL {
                Ok(Some(clsid))
            } else if hr == E_INVALIDARG {
                Err(E_INVALIDARG)
            } else {
                Ok(None)
            }
        }
        3 => {
            // TYSPEC_PROGID: retail 0xb3ebf calls CLSIDFromString first, then ProgID lookup.
            let mut raw = [0u8; 16];
            if CLSIDFromString(units.as_ptr(), raw.as_mut_ptr()) == S_OK {
                let id = Guid::from_bytes(raw);
                if id != CLSID_NULL {
                    return Ok(Some(id));
                }
            }
            clsid_from_progid(&text)
        }
        4 => {
            // TYSPEC_FILENAME
            let mut clsid = CLSID_NULL;
            let hr = GetClassFileOrMime(pbc, units.as_ptr(), null(), 0, null(), 0, &mut clsid);
            if hr == S_OK && clsid != CLSID_NULL {
                Ok(Some(clsid))
            } else if hr == E_INVALIDARG {
                Err(E_INVALIDARG)
            } else {
                Ok(None)
            }
        }
        5 => Ok(clsid_from_braced_str(&text)),
        _ => Err(E_INVALIDARG),
    }
}

/// Retail `PrivateCoInstall` (retail ord `212`, RVA `0xb3e50..0xb3f6a`).
/// Resolves `uCLSSPEC` / `QUERYCONTEXT` against already-registered guest class
/// factories and Active Setup metadata, and routes unsatisfied code bases to
/// offline `AsyncInstallDistributionUnit` suppression without network access.
pub unsafe extern "win64" fn PrivateCoInstall(
    pbc: *mut c_void,
    _dw_flags: u32,
    p_class_spec: *const c_void,
    p_query: *const c_void,
    psz_code_base: LPWSTR,
) -> HRESULT {
    if !pbc.is_null() && !valid_com_vtable(pbc, 3) {
        return E_INVALIDARG;
    }
    let Ok(code_base_opt) = read_wide_checked(psz_code_base, MAX_URL_SCAN) else {
        return E_INVALIDARG;
    };

    let (clsctx, requested_version) = if !p_query.is_null() {
        if !guest::valid(p_query as usize, 32, false) {
            return E_INVALIDARG;
        }
        let words = p_query.cast::<u32>();
        let ctx = read_unaligned(words);
        if ctx == 0 {
            return E_INVALIDARG;
        }
        let hi = read_unaligned(words.add(6));
        let lo = read_unaligned(words.add(7));
        (ctx, (hi, lo))
    } else {
        (CLSCTX_ALL, (u32::MAX, u32::MAX))
    };

    if p_class_spec.is_null() && code_base_opt.is_none() {
        return E_INVALIDARG;
    }

    let resolved = if !p_class_spec.is_null() {
        match resolve_private_clsspec(pbc, p_class_spec) {
            Ok(id) => id,
            Err(hr) => return hr,
        }
    } else {
        None
    };

    if let Some(class) = resolved {
        if class == CLSID_NULL && code_base_opt.is_none() {
            return E_INVALIDARG;
        }
        if class != CLSID_NULL {
            if let Some(factory) = find_registered_class_object(&class.to_bytes(), clsctx) {
                let version_ok =
                    if requested_version == (0, 0) || requested_version == (u32::MAX, u32::MAX) {
                        true
                    } else {
                        match active_setup_version(class) {
                            Ok(Some(found)) => found >= requested_version,
                            Ok(None) => false,
                            Err(hr) => return hr,
                        }
                    };
                if version_ok {
                    return match factory.query_interface(&IID_IClassFactory) {
                        Ok(_) => S_OK,
                        Err(hr) => hr,
                    };
                }
            }
        }
    }

    if let Some(mut code_base_z) = code_base_opt {
        code_base_z.push(0);
        AsyncInstallDistributionUnit(
            null(),
            null(),
            null(),
            0,
            0,
            code_base_z.as_ptr(),
            pbc,
            null_mut(),
            0,
        )
    } else {
        CS_E_PACKAGE_NOTFOUND
    }
}

unsafe fn resolve_bind_host(pcaller: *mut c_void) -> Option<OwnedComPtr> {
    if pcaller.is_null() || !valid_com_vtable(pcaller, 3) {
        return None;
    }

    // Retail 0x1800e6ed5..0x1800e6fb6:
    // 1. pCaller->QueryInterface(IID_IServiceProvider)
    // 2. Else pCaller->QI(IID_IOleObject) -> GetClientSite() -> QI(IID_IServiceProvider)
    // 3. Else pCaller->QI(IID_IObjectWithSite) -> GetSite(IID_IServiceProvider)
    let sp = if let Some(sp) = qi_checked(pcaller, &IID_IServiceProvider, 4) {
        Some(sp)
    } else if let Some(ole_obj) = qi_checked(pcaller, &IID_IOLE_OBJECT, 5) {
        let mut raw_site: *mut c_void = null_mut();
        let hr = com_call_slot_raw(ole_obj.0, 4, &[addr_of_mut!(raw_site) as u64])
            .map_or(E_FAIL, |v| v as HRESULT);
        if hr >= 0 && !raw_site.is_null() && valid_com_vtable(raw_site, 3) {
            let site = OwnedComPtr(raw_site);
            qi_checked(site.0, &IID_IServiceProvider, 4)
        } else {
            None
        }
    } else if let Some(ows) = qi_checked(pcaller, &IID_IOBJECT_WITH_SITE, 5) {
        let mut raw_sp: *mut c_void = null_mut();
        let hr = com_call_slot_raw(
            ows.0,
            4,
            &[
                std::ptr::from_ref(&IID_IServiceProvider) as u64,
                addr_of_mut!(raw_sp) as u64,
            ],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        if hr >= 0 && !raw_sp.is_null() && valid_com_vtable(raw_sp, 4) {
            Some(OwnedComPtr(raw_sp))
        } else {
            None
        }
    } else {
        None
    };

    let sp = sp?;
    let mut raw_bh: *mut c_void = null_mut();
    let service = IID_IBIND_HOST;
    let sid = addr_of!(service) as u64;
    let hr = com_call_slot_raw(sp.0, 3, &[sid, sid, addr_of_mut!(raw_bh) as u64])
        .map_or(E_FAIL, |v| v as HRESULT);
    if hr >= 0 && !raw_bh.is_null() && valid_com_vtable(raw_bh, 5) {
        Some(OwnedComPtr(raw_bh))
    } else {
        None
    }
}

/// Retail `URLDownloadW` (retail ord `234`, RVA `0xe6e90..0xe7123`).
/// Discovers an optional `IBindHost` from `pcaller` or binds a local guest
/// `file://` URL moniker via `CreateURLMonikerEx(..., URL_MK_UNIFORM)` +
/// `CreateAsyncBindCtx` + `IMoniker::BindToStorage(IID_IStream)`.
pub unsafe extern "win64" fn URLDownloadW(
    pcaller: *mut c_void,
    sz_url: LPCWSTR,
    _dw_reserved: u32,
    lpfn_cb: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    let Ok(Some(mut url_z)) = read_wide_checked(sz_url, MAX_URL_SCAN) else {
        return E_INVALIDARG;
    };
    url_z.push(0);

    if !pcaller.is_null() && !valid_com_vtable(pcaller, 3) {
        return E_INVALIDARG;
    }
    if !lpfn_cb.is_null() && !valid_com_vtable(lpfn_cb, 3) {
        return E_INVALIDARG;
    }

    if let Some(bind_host) = resolve_bind_host(pcaller) {
        let mut raw_pmk: *mut c_void = null_mut();
        let hr_mk = com_call_slot_raw(
            bind_host.0,
            3,
            &[url_z.as_ptr() as u64, 0, addr_of_mut!(raw_pmk) as u64, 0],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        let _pmk =
            (!raw_pmk.is_null() && valid_com_vtable(raw_pmk, 3)).then(|| OwnedComPtr(raw_pmk));
        if hr_mk < 0 {
            return hr_mk;
        }
        if _pmk.is_none() || !valid_com_vtable(bind_host.0, 5) {
            return E_FAIL;
        }
        let mut raw_stream: *mut c_void = null_mut();
        let hr_bind = com_call_slot_raw(
            bind_host.0,
            4,
            &[
                raw_pmk as u64,
                0,
                lpfn_cb as u64,
                std::ptr::from_ref(&IID_IStream) as u64,
                addr_of_mut!(raw_stream) as u64,
            ],
        )
        .map_or(E_FAIL, |v| v as HRESULT);
        release_if_valid(raw_stream);
        return hr_bind;
    }

    if !lpfn_cb.is_null() && !valid_com_vtable(lpfn_cb, 11) {
        return E_INVALIDARG;
    }

    let mut raw_pmk: *mut c_void = null_mut();
    let hr_mk = CreateURLMonikerEx(null_mut(), url_z.as_ptr(), &mut raw_pmk, URL_MK_UNIFORM);
    if hr_mk < 0 || raw_pmk.is_null() {
        return if hr_mk < 0 { hr_mk } else { E_FAIL };
    }
    let pmk = OwnedComPtr(raw_pmk);

    let mut raw_pbc: *mut c_void = null_mut();
    let hr_bc = CreateAsyncBindCtx(0, lpfn_cb, null_mut(), &mut raw_pbc);
    if hr_bc < 0 || raw_pbc.is_null() {
        return if hr_bc < 0 { hr_bc } else { E_FAIL };
    }
    let pbc = OwnedComPtr(raw_pbc);

    if !valid_com_vtable(pmk.0, 10) {
        return E_FAIL;
    }
    let mut raw_stream: *mut c_void = null_mut();
    let hr_bind = com_call_slot_raw(
        pmk.0,
        9,
        &[
            pbc.0 as u64,
            0,
            std::ptr::from_ref(&IID_IStream) as u64,
            addr_of_mut!(raw_stream) as u64,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);
    release_if_valid(raw_stream);
    hr_bind
}

/// Retail `URLDownloadA` (retail ord `229`, RVA `0xe6e30..0xe6e8a`).
/// Converts `sz_url` via `CP_ACP` and delegates to `URLDownloadW`.
pub unsafe extern "win64" fn URLDownloadA(
    pcaller: *mut c_void,
    sz_url: LPCSTR,
    dw_reserved: u32,
    lpfn_cb: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    let Ok(Some(ansi)) = read_ansi_checked(sz_url, MAX_URL_SCAN) else {
        return E_INVALIDARG;
    };
    let Ok(mut wide) = mb_to_wide(0, 0, &ansi) else {
        return E_INVALIDARG;
    };
    wide.push(0);
    URLDownloadW(pcaller, wide.as_ptr(), dw_reserved, lpfn_cb, 0)
}

#[cfg(test)]
mod tests {
    use super::super::media::INET_E_CODE_INSTALL_SUPPRESSED;
    use super::super::{
        CLSID_StdURLMoniker, DllGetClassObject, IsInternetESCEnabledLocal, RegisterMediaTypeClass,
        E_ABORT, INET_E_INVALID_URL, INET_E_RESOURCE_NOT_FOUND, INET_E_DOWNLOAD_FAILURE,
    };
    use super::*;
    use crate::com::{
        com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, IID_IUnknown,
    };
    use crate::kernel32::memory::LocalFree;
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::path::tests::scoped_mount_for_test;
    use crate::teb::last_error;
    use crate::types::err::ERROR_FILE_NOT_FOUND;
    use crate::types::E_NOINTERFACE;
    use std::sync::{Mutex, OnceLock};

    const IID_IBIND_STATUS_CALLBACK: Guid = guid("79eac9c1-baf9-11ce-8c82-00aa004ba90b");

    #[test]
    fn retail_exports_registered_and_failure_only_stay_stubs() {
        for (name, expected) in [
            ("CDLGetLongPathNameA", CDLGetLongPathNameA as *const ()),
            ("CDLGetLongPathNameW", CDLGetLongPathNameW as *const ()),
            ("GetMarkOfTheWeb", GetMarkOfTheWeb as *const ()),
            ("PrivateCoInstall", PrivateCoInstall as *const ()),
            ("URLDownloadA", URLDownloadA as *const ()),
            ("URLDownloadW", URLDownloadW as *const ()),
            ("ZonesReInit", ZonesReInit as *const ()),
        ] {
            let ptr = crate::lookup("urlmon.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        // A constant-return function can be duplicated across codegen units.
        let version = crate::lookup("urlmon.dll", "UrlMkBuildVersion").unwrap();
        assert!(!crate::is_wine_stub(version));
        let version: unsafe extern "win64" fn() -> u32 = unsafe { std::mem::transmute(version) };
        assert_eq!(unsafe { version() }, 0x0017_0001);
        assert_eq!(
            crate::lookup_ordinal("urlmon.dll", 1),
            Some(CDLGetLongPathNameA as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("urlmon.dll", 2),
            Some(CDLGetLongPathNameW as *const ())
        );

        for withheld in ["CoInternetGetProtocolFlags", "GetClassURL"] {
            let ptr = crate::lookup("urlmon.dll", withheld).expect(withheld);
            assert!(crate::is_wine_stub(ptr), "{withheld} must stay wine stub");
        }
    }

    #[test]
    fn cdl_get_long_path_name_swaps_args_and_handles_unaligned_buffers() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("urlmon_cdl_{nonce}"));
        std::fs::create_dir_all(dir.join("SubDir")).unwrap();
        std::fs::write(dir.join("SubDir").join("Note.txt"), b"ok").unwrap();
        let _mount = scoped_mount_for_test("Q:\\CdlTest", &dir);

        unsafe {
            // Negative: null and unmapped input paths fail cleanly.
            set_last_error(ERROR_SUCCESS);
            assert_eq!(CDLGetLongPathNameA(null_mut(), null(), 0), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CDLGetLongPathNameW(null_mut(), null(), 0), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CDLGetLongPathNameW(null_mut(), 0x1000usize as LPCWSTR, 0),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Missing file propagates ERROR_FILE_NOT_FOUND.
            let missing_a = b"Q:\\CdlTest\\SubDir\\nope.txt\0";
            assert_eq!(CDLGetLongPathNameA(null_mut(), missing_a.as_ptr(), 0), 0);
            assert_eq!(last_error(), ERROR_FILE_NOT_FOUND);

            // Positive ANSI: case normalization + length probe + unaligned output + aliasing.
            let input_a = b"Q:\\CdlTest\\subdir\\note.txt\0";
            let needed_a = CDLGetLongPathNameA(null_mut(), input_a.as_ptr(), 0);
            assert_eq!(
                needed_a as usize,
                b"Q:\\CdlTest\\SubDir\\Note.txt".len() + 1
            );
            assert_eq!(
                CDLGetLongPathNameA(0x1000usize as LPSTR, input_a.as_ptr(), needed_a),
                0
            );
            assert_eq!(last_error(), ERROR_NOACCESS);

            let mut odd_a = vec![0x5au8; needed_a as usize + 2];
            let got_a = CDLGetLongPathNameA(odd_a.as_mut_ptr().add(1), input_a.as_ptr(), needed_a);
            assert_eq!(got_a, needed_a - 1);
            assert_eq!(
                &odd_a[1..1 + got_a as usize],
                b"Q:\\CdlTest\\SubDir\\Note.txt"
            );
            assert_eq!(odd_a[1 + got_a as usize], 0);
            assert_eq!((odd_a[0], *odd_a.last().unwrap()), (0x5a, 0x5a));

            // In-place aliasing (lpsz_long == lpsz_short).
            let mut alias_a = input_a.to_vec();
            let got_alias =
                CDLGetLongPathNameA(alias_a.as_mut_ptr(), alias_a.as_ptr(), alias_a.len() as u32);
            assert_eq!(got_alias as usize, b"Q:\\CdlTest\\SubDir\\Note.txt".len());
            assert_eq!(
                &alias_a[..got_alias as usize],
                b"Q:\\CdlTest\\SubDir\\Note.txt"
            );

            // Positive Wide: unaligned input and unaligned output.
            let input_w = strings::to_wide_z(r"Q:\CdlTest\subdir\note.txt");
            let mut odd_in_w = vec![0x33u8; input_w.len() * 2 + 2];
            for (i, &u) in input_w.iter().enumerate() {
                write_unaligned(odd_in_w.as_mut_ptr().add(1 + i * 2).cast::<u16>(), u);
            }
            let in_ptr = odd_in_w.as_ptr().add(1).cast::<u16>();
            let needed_w = CDLGetLongPathNameW(null_mut(), in_ptr, 0);
            assert_eq!(needed_w as usize, r"Q:\CdlTest\SubDir\Note.txt".len() + 1);

            let mut odd_out_w = vec![0xa5u8; needed_w as usize * 2 + 2];
            let out_ptr = odd_out_w.as_mut_ptr().add(1).cast::<u16>();
            let got_w = CDLGetLongPathNameW(out_ptr, in_ptr, needed_w);
            assert_eq!(got_w, needed_w - 1);
            let mut decoded = Vec::with_capacity(got_w as usize);
            for i in 0..got_w as usize {
                decoded.push(read_unaligned(out_ptr.add(i)));
            }
            assert_eq!(
                String::from_utf16(&decoded).unwrap(),
                r"Q:\CdlTest\SubDir\Note.txt"
            );
            assert_eq!(read_unaligned(out_ptr.add(got_w as usize)), 0);
            assert_eq!((odd_out_w[0], *odd_out_w.last().unwrap()), (0xa5, 0xa5));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn urlmk_build_version_and_zones_reinit_guest_registry() {
        unsafe {
            assert_eq!(UrlMkBuildVersion(), 0x0017_0001);

            let pol_key = strings::to_wide_z(
                r"Software\Policies\Microsoft\Windows\CurrentVersion\Internet Settings",
            );
            let pol_val = strings::to_wide_z(ZONES_POLICY_VALUE);
            let zm_key = strings::to_wide_z(super::super::zones::ZONE_MAP);
            let esc_val = strings::to_wide_z("IEHarden");

            // Baseline ZonesReInit succeeds with absent policy value.
            let _ = crate::advapi32::RegDeleteKeyValueW(
                super::super::zones::HKLM,
                pol_key.as_ptr(),
                pol_val.as_ptr(),
            );
            SECURITY_HKLM_ONLY.store(0, Ordering::Release);
            assert_eq!(ZonesReInit(0), S_OK);
            assert_eq!(SECURITY_HKLM_ONLY.load(Ordering::Acquire), 0);

            // Setting HKLM Security_HKLM_only = 1 is picked up by ZonesReInit.
            let one = 1u32;
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    super::super::zones::HKLM,
                    pol_key.as_ptr(),
                    pol_val.as_ptr(),
                    4,
                    addr_of!(one).cast(),
                    4,
                ),
                0
            );
            assert_eq!(ZonesReInit(0), S_OK);
            assert_eq!(SECURITY_HKLM_ONLY.load(Ordering::Acquire), 1);

            // Setting HKCU IEHarden and calling ZonesReInit invalidates the ESC cache.
            let before_esc = IsInternetESCEnabledLocal();
            let toggled: u32 = if before_esc == 0 { 1 } else { 0 };
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    super::super::zones::HKCU,
                    zm_key.as_ptr(),
                    esc_val.as_ptr(),
                    4,
                    addr_of!(toggled).cast(),
                    4,
                ),
                0
            );
            assert_eq!(IsInternetESCEnabledLocal(), before_esc);
            assert_eq!(ZonesReInit(0), S_OK);
            assert_eq!(IsInternetESCEnabledLocal(), toggled as i32);

            // Cleanup guest registry keys and restore cache.
            let _ = crate::advapi32::RegDeleteKeyValueW(
                super::super::zones::HKLM,
                pol_key.as_ptr(),
                pol_val.as_ptr(),
            );
            let _ = crate::advapi32::RegDeleteKeyValueW(
                super::super::zones::HKCU,
                zm_key.as_ptr(),
                esc_val.as_ptr(),
            );
            SECURITY_HKLM_ONLY.store(0, Ordering::Release);
            assert_eq!(ZonesReInit(0), S_OK);
        }
    }

    #[test]
    fn get_mark_of_the_web_strips_sensitive_components_and_uses_local_alloc() {
        unsafe {
            // Negative checks.
            assert_eq!(
                GetMarkOfTheWeb(b"http://example.com/\0".as_ptr(), null(), 0, null_mut()),
                E_POINTER
            );
            assert_eq!(
                GetMarkOfTheWeb(
                    b"http://example.com/\0".as_ptr(),
                    null(),
                    0,
                    0x1000usize as *mut LPSTR
                ),
                E_POINTER
            );

            let mut odd_out = [0x77u8; 16];
            let out_ptr = odd_out.as_mut_ptr().add(1).cast::<LPSTR>();
            write_unaligned(out_ptr, 0xdead_beefusize as LPSTR);
            assert_eq!(GetMarkOfTheWeb(null(), null(), 0, out_ptr), E_INVALIDARG);
            assert!(read_unaligned(out_ptr).is_null());
            assert_eq!(
                GetMarkOfTheWeb(0x1000usize as LPCSTR, null(), 0, out_ptr),
                E_INVALIDARG
            );
            assert!(read_unaligned(out_ptr).is_null());

            // Plain HTTP URL (no strip needed).
            let plain = b"http://example.com/page.html\0";
            assert_eq!(GetMarkOfTheWeb(plain.as_ptr(), null(), 0, out_ptr), S_OK);
            let p1 = read_unaligned(out_ptr);
            assert!(!p1.is_null());
            assert_eq!(
                strings::from_ansi(p1),
                "<!-- saved from url=(0028)http://example.com/page.html -->\r\n"
            );
            assert!(LocalFree(p1.cast()).is_null());
            assert_eq!((odd_out[0], odd_out[9]), (0x77, 0x77));

            // HTTPS URL with userinfo, query, and fragment -> stripped via IUriBuilder(0x44a0).
            let sensitive = b"https://alice:secret@Example.COM/docs/index.html?token=42#top\0";
            assert_eq!(
                GetMarkOfTheWeb(sensitive.as_ptr(), null(), 0, out_ptr),
                S_OK
            );
            let p2 = read_unaligned(out_ptr);
            assert!(!p2.is_null());
            assert_eq!(
                strings::from_ansi(p2),
                "<!-- saved from url=(0061)https://example.com/docs/index.html -->\r\n"
            );
            assert!(LocalFree(p2.cast()).is_null());

            // Non-http/https/ftp scheme (about:internet) is preserved verbatim.
            let about = b"about:internet\0";
            assert_eq!(GetMarkOfTheWeb(about.as_ptr(), null(), 0, out_ptr), S_OK);
            let p3 = read_unaligned(out_ptr);
            assert!(!p3.is_null());
            assert_eq!(
                strings::from_ansi(p3),
                "<!-- saved from url=(0014)about:internet -->\r\n"
            );
            assert!(LocalFree(p3.cast()).is_null());
        }
    }

    #[test]
    fn private_co_install_checks_registered_classes_and_suppresses_remote_install() {
        struct RegGuard(u32);
        impl Drop for RegGuard {
            fn drop(&mut self) {
                unsafe {
                    CoRevokeClassObject(self.0);
                }
            }
        }

        let clsid = guid("6a1f9c22-41bb-4d8e-9b7a-1234567890ef");
        let reg_path = format!(r"{ACTIVE_SETUP_COMPONENTS}\{clsid:?}");
        let reg_key = strings::to_wide_z(&reg_path);
        let installed_name = strings::to_wide_z("IsInstalled");
        let version_name = strings::to_wide_z("Version");
        let version_val = strings::to_wide_z("2,0,0,5");

        unsafe {
            assert_eq!(
                PrivateCoInstall(null_mut(), 0, null(), null(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                PrivateCoInstall(
                    null_mut(),
                    0,
                    0x1000usize as *const c_void,
                    null(),
                    null_mut()
                ),
                E_INVALIDARG
            );

            // Unregistered CLSID with no code base -> CS_E_PACKAGE_NOTFOUND.
            let mut spec_buf = [0x44u8; 32];
            let spec = spec_buf.as_mut_ptr().add(1);
            write_unaligned(spec.cast::<u32>(), 0u32); // TYSPEC_CLSID
            write_unaligned(spec.add(8).cast::<Guid>(), clsid);
            assert_eq!(
                PrivateCoInstall(null_mut(), 0x400, spec.cast(), null(), null_mut()),
                CS_E_PACKAGE_NOTFOUND
            );

            // Unregistered CLSID with remote code base -> INET_E_CODE_INSTALL_SUPPRESSED.
            let mut code_url = strings::to_wide_z("https://packages.invalid/ctrl.cab");
            assert_eq!(
                PrivateCoInstall(
                    null_mut(),
                    0x400,
                    spec.cast(),
                    null(),
                    code_url.as_mut_ptr()
                ),
                INET_E_CODE_INSTALL_SUPPRESSED
            );

            // Bad code base URL -> INET_E_INVALID_URL.
            let mut bad_url = strings::to_wide_z("not-a-valid-url");
            assert_eq!(
                PrivateCoInstall(null_mut(), 0, null(), null(), bad_url.as_mut_ptr()),
                INET_E_INVALID_URL
            );

            // Register a live guest class factory for clsid.
            let mut factory_raw: *mut c_void = null_mut();
            assert_eq!(
                DllGetClassObject(
                    std::ptr::from_ref(&CLSID_StdURLMoniker).cast(),
                    std::ptr::from_ref(&IID_IClassFactory).cast(),
                    &mut factory_raw
                ),
                S_OK
            );
            let factory = OwnedComPtr(factory_raw);
            let mut cookie = 0u32;
            let clsid_bytes = clsid.to_bytes();
            assert_eq!(
                CoRegisterClassObject(clsid_bytes.as_ptr(), factory.0, 1, 1, &mut cookie),
                S_OK
            );
            let _reg = RegGuard(cookie);

            // Live factory + NULL pQuery -> S_OK even if code base is provided.
            assert_eq!(
                PrivateCoInstall(
                    null_mut(),
                    0x400,
                    spec.cast(),
                    null(),
                    code_url.as_mut_ptr()
                ),
                S_OK
            );

            // Unaligned QUERYCONTEXT requesting version (2,0,0,5).
            let mut qbuf = [0x99u8; 36];
            let query = qbuf.as_mut_ptr().add(1).cast::<u32>();
            write_unaligned(query, 1u32); // CLSCTX_INPROC_SERVER
            write_unaligned(query.add(6), 0x0002_0000u32);
            write_unaligned(query.add(7), 0x0000_0005u32);
            // Active Setup version not yet set -> falls back to suppression / package not found.
            assert_eq!(
                PrivateCoInstall(null_mut(), 0, spec.cast(), query.cast(), null_mut()),
                CS_E_PACKAGE_NOTFOUND
            );

            let one = 1u32;
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    super::super::zones::HKLM,
                    reg_key.as_ptr(),
                    installed_name.as_ptr(),
                    4,
                    addr_of!(one).cast(),
                    4
                ),
                0
            );
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    super::super::zones::HKLM,
                    reg_key.as_ptr(),
                    version_name.as_ptr(),
                    1,
                    version_val.as_ptr().cast(),
                    (version_val.len() * 2) as u32
                ),
                0
            );
            assert_eq!(
                PrivateCoInstall(null_mut(), 0x400, spec.cast(), query.cast(), null_mut()),
                S_OK
            );
            assert_eq!((qbuf[0], qbuf[35]), (0x99, 0x99));

            // TYSPEC_PROGID with braced CLSID string (matching retail CLSIDFromString path).
            let clsid_w = strings::to_wide_z(&format!("{clsid:?}"));
            let mut prog_spec = [0u8; 24];
            write_unaligned(prog_spec.as_mut_ptr().cast::<u32>(), 3u32);
            write_unaligned(
                prog_spec.as_mut_ptr().add(8).cast::<LPCWSTR>(),
                clsid_w.as_ptr(),
            );
            assert_eq!(
                PrivateCoInstall(
                    null_mut(),
                    0,
                    prog_spec.as_ptr().cast(),
                    query.cast(),
                    null_mut()
                ),
                S_OK
            );

            // TYSPEC_MIMETYPE resolved through a native IBindCtx's RegisterMediaTypeClass.
            let mut pbc_raw: *mut c_void = null_mut();
            assert_eq!(super::super::create_bind_context(0, &mut pbc_raw), S_OK);
            let pbc = OwnedComPtr(pbc_raw);
            let mime_a = b"application/x-retail-privatecoinstall\0".as_ptr();
            assert_eq!(RegisterMediaTypeClass(pbc.0, 1, &mime_a, &clsid, 0), S_OK);
            let mime_w = strings::to_wide_z("application/x-retail-privatecoinstall");
            let mut mime_spec = [0u8; 24];
            write_unaligned(mime_spec.as_mut_ptr().cast::<u32>(), 2u32);
            write_unaligned(
                mime_spec.as_mut_ptr().add(8).cast::<LPCWSTR>(),
                mime_w.as_ptr(),
            );
            assert_eq!(
                PrivateCoInstall(
                    pbc.0,
                    0,
                    mime_spec.as_ptr().cast(),
                    query.cast(),
                    null_mut()
                ),
                S_OK
            );

            let _ = crate::advapi32::RegDeleteKeyValueW(
                super::super::zones::HKLM,
                reg_key.as_ptr(),
                installed_name.as_ptr(),
            );
            let _ = crate::advapi32::RegDeleteKeyValueW(
                super::super::zones::HKLM,
                reg_key.as_ptr(),
                version_name.as_ptr(),
            );
            let _ = crate::advapi32::RegDeleteKeyW(super::super::zones::HKLM, reg_key.as_ptr());
        }
    }

    struct TestBscState {
        started: u32,
        progress: u32,
        data_bytes: Vec<u8>,
        stopped_hr: Option<HRESULT>,
        abort_on_progress: bool,
    }
    type TestBsc = ComObj<Mutex<TestBscState>>;

    unsafe extern "win64" fn bsc_qi(
        this: *mut TestBsc,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IBIND_STATUS_CALLBACK])
    }
    unsafe extern "win64" fn bsc_on_start(
        this: *mut TestBsc,
        _reserved: u32,
        _binding: *mut c_void,
    ) -> HRESULT {
        TestBsc::inner(this).lock().unwrap().started += 1;
        S_OK
    }
    unsafe extern "win64" fn bsc_get_priority(_this: *mut TestBsc, out: *mut i32) -> HRESULT {
        if !out.is_null() {
            write_unaligned(out, 0);
        }
        S_OK
    }
    unsafe extern "win64" fn bsc_on_low_res(_this: *mut TestBsc, _res: u32) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn bsc_on_progress(
        this: *mut TestBsc,
        _cur: u32,
        _max: u32,
        _code: u32,
        _text: LPCWSTR,
    ) -> HRESULT {
        let mut st = TestBsc::inner(this).lock().unwrap();
        st.progress += 1;
        if st.abort_on_progress {
            E_ABORT
        } else {
            S_OK
        }
    }
    unsafe extern "win64" fn bsc_on_stop(
        this: *mut TestBsc,
        hr: HRESULT,
        _err: LPCWSTR,
    ) -> HRESULT {
        TestBsc::inner(this).lock().unwrap().stopped_hr = Some(hr);
        S_OK
    }
    unsafe extern "win64" fn bsc_get_bind_info(
        _this: *mut TestBsc,
        grf: *mut u32,
        _info: *mut c_void,
    ) -> HRESULT {
        if !grf.is_null() {
            write_unaligned(grf, 0);
        }
        S_OK
    }
    unsafe extern "win64" fn bsc_on_data(
        this: *mut TestBsc,
        _flags: u32,
        _size: u32,
        _fmt: *mut c_void,
        stg: *const u64,
    ) -> HRESULT {
        if !stg.is_null() {
            let stream = read_unaligned(stg.add(1)) as *mut c_void;
            if !stream.is_null() {
                let mut buf = [0u8; 64];
                let mut read = 0u32;
                let _ = com_call_slot_raw(
                    stream,
                    3,
                    &[
                        buf.as_mut_ptr() as u64,
                        buf.len() as u64,
                        addr_of_mut!(read) as u64,
                    ],
                );
                TestBsc::inner(this)
                    .lock()
                    .unwrap()
                    .data_bytes
                    .extend_from_slice(&buf[..read as usize]);
            }
        }
        S_OK
    }
    unsafe extern "win64" fn bsc_on_object(
        _this: *mut TestBsc,
        _iid: *const Guid,
        _unk: *mut c_void,
    ) -> HRESULT {
        S_OK
    }

    fn make_test_bsc(abort_on_progress: bool) -> *mut TestBsc {
        static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
        let vt = register_vtable_once(&VTBL, || {
            [
                bsc_qi as *const () as usize,
                com_add_ref::<Mutex<TestBscState>> as *const () as usize,
                com_release::<Mutex<TestBscState>> as *const () as usize,
                bsc_on_start as *const () as usize,
                bsc_get_priority as *const () as usize,
                bsc_on_low_res as *const () as usize,
                bsc_on_progress as *const () as usize,
                bsc_on_stop as *const () as usize,
                bsc_get_bind_info as *const () as usize,
                bsc_on_data as *const () as usize,
                bsc_on_object as *const () as usize,
            ]
        });
        TestBsc::new(
            vt,
            Mutex::new(TestBscState {
                started: 0,
                progress: 0,
                data_bytes: Vec::new(),
                stopped_hr: None,
                abort_on_progress,
            }),
        )
    }

    struct BindHostState {
        created_urls: Vec<String>,
        bound_calls: u32,
        saw_cb: bool,
    }
    type TestBindHost = ComObj<Mutex<BindHostState>>;

    unsafe extern "win64" fn bh_qi(
        this: *mut TestBindHost,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IBIND_HOST, IID_IServiceProvider])
    }
    unsafe extern "win64" fn bh_create_moniker(
        this: *mut TestBindHost,
        name: LPCWSTR,
        _pbc: *mut c_void,
        ppmk: *mut *mut c_void,
        _reserved: u32,
    ) -> HRESULT {
        if !name.is_null() {
            TestBindHost::inner(this)
                .lock()
                .unwrap()
                .created_urls
                .push(strings::from_wide(name));
        }
        CreateURLMonikerEx(null_mut(), name, ppmk, URL_MK_UNIFORM)
    }
    unsafe extern "win64" fn bh_bind_storage(
        this: *mut TestBindHost,
        _pmk: *mut c_void,
        _pbc: *mut c_void,
        bsc: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            write_unaligned(ppv, null_mut());
        }
        if crate::com::read_guid(riid) != Some(IID_IStream) {
            return E_NOINTERFACE;
        }
        let mut st = TestBindHost::inner(this).lock().unwrap();
        st.bound_calls += 1;
        st.saw_cb = !bsc.is_null();
        S_OK
    }

    // Dual-purpose COM objects exercising all three retail IBindHost discovery paths:
    // direct IServiceProvider, IOleObject::GetClientSite, and IObjectWithSite::GetSite.
    struct SpHostState {
        bind_host: *mut TestBindHost,
    }
    type TestSpHost = ComObj<SpHostState>;
    unsafe extern "win64" fn sp_qi(
        this: *mut TestSpHost,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IServiceProvider])
    }
    unsafe extern "win64" fn sp_query_service(
        this: *mut TestSpHost,
        sid: *const Guid,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        write_unaligned(out, null_mut());
        if crate::com::read_guid(sid) == Some(IID_IBIND_HOST)
            && crate::com::read_guid(iid) == Some(IID_IBIND_HOST)
        {
            let bh = TestSpHost::inner(this).bind_host.cast::<c_void>();
            com_add_ref::<Mutex<BindHostState>>(bh.cast());
            write_unaligned(out, bh);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    struct SiteWrapperState {
        sp: *mut TestSpHost,
    }
    type TestOleObj = ComObj<SiteWrapperState>;
    unsafe extern "win64" fn ole_qi(
        this: *mut TestOleObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IOLE_OBJECT])
    }
    unsafe extern "win64" fn ole_set_client_site(
        _this: *mut TestOleObj,
        _site: *mut c_void,
    ) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn ole_get_client_site(
        this: *mut TestOleObj,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let sp = TestOleObj::inner(this).sp.cast::<c_void>();
        com_add_ref::<SpHostState>(sp.cast());
        write_unaligned(out, sp);
        S_OK
    }

    type TestOws = ComObj<SiteWrapperState>;
    unsafe extern "win64" fn ows_qi(
        this: *mut TestOws,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IOBJECT_WITH_SITE])
    }
    unsafe extern "win64" fn ows_set_site(_this: *mut TestOws, _site: *mut c_void) -> HRESULT {
        S_OK
    }
    unsafe extern "win64" fn ows_get_site(
        this: *mut TestOws,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        write_unaligned(out, null_mut());
        if crate::com::read_guid(iid) == Some(IID_IServiceProvider) {
            let sp = TestOws::inner(this).sp.cast::<c_void>();
            com_add_ref::<SpHostState>(sp.cast());
            write_unaligned(out, sp);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    #[test]
    fn url_download_a_and_w_stream_local_files_and_honor_bind_host() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("urlmon_dl_{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("payload.txt"), b"hello-url-download").unwrap();
        let _mount = scoped_mount_for_test("Q:\\DlTest", &dir);

        unsafe {
            // Negative inputs.
            assert_eq!(
                URLDownloadW(null_mut(), null(), 0, null_mut(), 0),
                E_INVALIDARG
            );
            assert_eq!(
                URLDownloadA(null_mut(), null(), 0, null_mut(), 0),
                E_INVALIDARG
            );
            assert_eq!(
                URLDownloadW(null_mut(), 0x1000usize as LPCWSTR, 0, null_mut(), 0),
                E_INVALIDARG
            );

            // Without IBindHost and with NULL callback -> CreateAsyncBindCtx returns E_INVALIDARG.
            let url_w = strings::to_wide_z("file:///Q:/DlTest/payload.txt");
            assert_eq!(
                URLDownloadW(null_mut(), url_w.as_ptr(), 0, null_mut(), 0),
                E_INVALIDARG
            );

            // Positive W: local file stream delivered to guest IBindStatusCallback.
            let bsc_w = make_test_bsc(false);
            assert_eq!(
                URLDownloadW(null_mut(), url_w.as_ptr(), 0, bsc_w.cast(), 0),
                S_OK
            );
            {
                let st = TestBsc::inner(bsc_w).lock().unwrap();
                assert_eq!(st.started, 1);
                assert!(st.progress >= 2);
                assert_eq!(st.data_bytes, b"hello-url-download");
                assert_eq!(st.stopped_hr, Some(S_OK));
            }
            assert_eq!(com_call_release(bsc_w.cast()), 0);

            // Positive A: ANSI URL delegates to URLDownloadW and delivers stream.
            let bsc_a = make_test_bsc(false);
            let url_a = b"file:///Q:/DlTest/payload.txt\0";
            assert_eq!(
                URLDownloadA(null_mut(), url_a.as_ptr(), 0, bsc_a.cast(), 0),
                S_OK
            );
            {
                let st = TestBsc::inner(bsc_a).lock().unwrap();
                assert_eq!(st.data_bytes, b"hello-url-download");
                assert_eq!(st.stopped_hr, Some(S_OK));
            }
            assert_eq!(com_call_release(bsc_a.cast()), 0);

            // Callback abort propagates E_ABORT.
            let bsc_abort = make_test_bsc(true);
            assert_eq!(
                URLDownloadW(null_mut(), url_w.as_ptr(), 0, bsc_abort.cast(), 0),
                E_ABORT
            );
            assert_eq!(com_call_release(bsc_abort.cast()), 0);

            // Missing local file and non-local network URL fail cleanly offline.
            let bsc_err = make_test_bsc(false);
            let missing = strings::to_wide_z("file:///Q:/DlTest/missing.txt");
            assert_eq!(
                URLDownloadW(null_mut(), missing.as_ptr(), 0, bsc_err.cast(), 0),
                INET_E_RESOURCE_NOT_FOUND
            );
            let remote = strings::to_wide_z("https://offline.invalid/payload.txt");
            assert_eq!(
                URLDownloadW(null_mut(), remote.as_ptr(), 0, bsc_err.cast(), 0),
                INET_E_DOWNLOAD_FAILURE
            );
            assert_eq!(com_call_release(bsc_err.cast()), 0);

            // Positive IBindHost path via IServiceProvider caller.
            static BH_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let bh_vt = register_vtable_once(&BH_VTBL, || {
                [
                    bh_qi as *const () as usize,
                    com_add_ref::<Mutex<BindHostState>> as *const () as usize,
                    com_release::<Mutex<BindHostState>> as *const () as usize,
                    bh_create_moniker as *const () as usize,
                    bh_bind_storage as *const () as usize,
                ]
            });
            let bh = TestBindHost::new(
                bh_vt,
                Mutex::new(BindHostState {
                    created_urls: Vec::new(),
                    bound_calls: 0,
                    saw_cb: false,
                }),
            );
            static SP_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
            let sp_vt = register_vtable_once(&SP_VTBL, || {
                [
                    sp_qi as *const () as usize,
                    com_add_ref::<SpHostState> as *const () as usize,
                    com_release::<SpHostState> as *const () as usize,
                    sp_query_service as *const () as usize,
                ]
            });
            let sp = TestSpHost::new(sp_vt, SpHostState { bind_host: bh });

            let mut dummy_unk: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sp.cast(), &IID_IUnknown, &mut dummy_unk), S_OK);
            assert_eq!(com_call_release(dummy_unk), 1);

            assert_eq!(
                URLDownloadW(sp.cast(), url_w.as_ptr(), 0, null_mut(), 0),
                S_OK
            );
            {
                let st = TestBindHost::inner(bh).lock().unwrap();
                assert_eq!(st.created_urls, vec!["file:///Q:/DlTest/payload.txt"]);
                assert_eq!(st.bound_calls, 1);
                assert!(!st.saw_cb);
            }

            // IBindHost discovery via IOleObject::GetClientSite -> IServiceProvider.
            static OLE_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let ole_vt = register_vtable_once(&OLE_VTBL, || {
                [
                    ole_qi as *const () as usize,
                    com_add_ref::<SiteWrapperState> as *const () as usize,
                    com_release::<SiteWrapperState> as *const () as usize,
                    ole_set_client_site as *const () as usize,
                    ole_get_client_site as *const () as usize,
                ]
            });
            let ole_obj = TestOleObj::new(ole_vt, SiteWrapperState { sp });
            assert_eq!(
                URLDownloadW(ole_obj.cast(), url_w.as_ptr(), 0, null_mut(), 0),
                S_OK
            );
            assert_eq!(TestBindHost::inner(bh).lock().unwrap().bound_calls, 2);
            assert_eq!(com_call_release(ole_obj.cast()), 0);

            // IBindHost discovery via IObjectWithSite::GetSite(IID_IServiceProvider).
            static OWS_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let ows_vt = register_vtable_once(&OWS_VTBL, || {
                [
                    ows_qi as *const () as usize,
                    com_add_ref::<SiteWrapperState> as *const () as usize,
                    com_release::<SiteWrapperState> as *const () as usize,
                    ows_set_site as *const () as usize,
                    ows_get_site as *const () as usize,
                ]
            });
            let ows = TestOws::new(ows_vt, SiteWrapperState { sp });
            assert_eq!(
                URLDownloadA(ows.cast(), url_a.as_ptr(), 0, null_mut(), 0),
                S_OK
            );
            assert_eq!(TestBindHost::inner(bh).lock().unwrap().bound_calls, 3);
            assert_eq!(com_call_release(ows.cast()), 0);

            assert_eq!(com_call_release(sp.cast()), 0);
            assert_eq!(com_call_release(bh.cast()), 0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
