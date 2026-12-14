//! Guest-local WinINet W3C P3P 1.0 streaming policy-reference and policy XML
//! parser exports (`wininet.dll`, ordinal-only `-noname`).
//!
//! # Implemented exports (4 `wininet.dll` ordinal-only `-noname` exports)
//! - `#120` `MapResourceToPolicy(pResource, pszPolicy, dwSize, pSignal) -> i32`
//! - `#121` `GetP3PPolicy(pszPolicyURL, hDestination, pszXSLtransform, pSignal) -> i32`
//! - `#122` `FreeP3PObject(hObject) -> i32`
//! - `#123` `GetP3PRequestStatus(hObject) -> i32`
//!
//! # Primary ABI & semantics evidence
//! - Official Microsoft Windows SDK v7.1A `Winineti.h` (lines 1502-1565):
//!   - `struct P3PResource { P3PCURL pszLocation; P3PVERB pszVerb; P3PCURL pszP3PHeaderRef; P3PCURL pszLinkTagRef; struct P3PResource *pContainer; };` (Win64 size 40).
//!   - `struct P3PSignal { HWND hwnd; unsigned int message; HANDLE hEvent; void *pContext; P3PHANDLE hRequest; };` (Win64 size 40).
//!   - `enum P3PStatus`: `P3P_Done/P3P_Success = 0x0`, `P3P_NoPolicy = 0x2`,
//!     `P3P_InProgress = 0x3`, `P3P_Failed = 0x4`, `P3P_NotFound = 0x5`,
//!     `P3P_FormatErr = 0x6`, `P3P_Cancelled = 0x7`, `P3P_NotStarted = 0x8`,
//!     `P3P_XMLError = 0x9`, `P3P_Expired = 0xA`, `P3P_Error = 0xFF`.
//!   - Exact prototypes:
//!     - `INTERNETAPI_(int) MapResourceToPolicy(struct P3PResource *, P3PURL, unsigned long, struct P3PSignal *);`
//!     - `INTERNETAPI_(int) GetP3PPolicy(P3PCURL, HANDLE, P3PCXSL, struct P3PSignal *);`
//!     - `INTERNETAPI_(int) FreeP3PObject(P3PHANDLE);`
//!     - `INTERNETAPI_(int) GetP3PRequestStatus(P3PHANDLE);`
//! - MinGW-w64 `lib32/wininet.def`: confirms Win32 stdcall stack sizes
//!   `MapResourceToPolicy@16`, `GetP3PPolicy@16`, `FreeP3PObject@4`,
//!   `GetP3PRequestStatus@4`.
//! - Retail x64 Windows 10 `wininet.dll` + matched Microsoft `wininet.pdb`:
//!   - `11.00.14393.479` (SHA-256 `002b7559a488bb755df88e13a76209a09515311ee806700f2f63fdade668868e`,
//!     PDB `6155424A31CD4323A2682BFC887D29DB1`, RVA `0x110e20`) and
//!     `11.00.10240.16384` (SHA-256 `75e0ad80fd57f8475987f435316e9c24557b23de20247202c38e07772c70d940`,
//!     PDB `A3234A190D2C4AF6BC482A5D292875F21`, RVA `0x12b6e0`) confirm the exact
//!     `-noname` ordinal slots `#120`..`#123` (deprecated in Win10 to return
//!     `P3P_Error` `0xFF`).
//! - Retail Windows XP SP3 `shdocvw.dll` (`6.0.2900.5512`, MSDL `4802A110171000`,
//!   PDB `709A33A5D8EE48BB8A437827FE342C0C2`) caller disassembly:
//!   - `CPolicyHunt::run` (`0x7e34f89a`): creates manual-reset event in
//!     `P3PSignal::hEvent`, calls `#120` `MapResourceToPolicy(&res, buf, 0x824, &sig)`
//!     at `0x7e34f8e1`, expects `P3P_InProgress (3)` when `pSignal != NULL`,
//!     waits on `hEvent`, frees `sig.hRequest` via `#122` `FreeP3PObject` at
//!     `0x7e34f913`/`0x7e34f999`, and checks `buf[0] != 0`.
//!   - `CPolicyHunt::DownloadPolicyXML` (`0x7e34d810`): opens a temporary Win32
//!     file `HANDLE` with `CreateFileW(..., GENERIC_WRITE, FILE_SHARE_READ, NULL,
//!     CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL)`, calls `#121`
//!     `GetP3PPolicy(url, hFile, NULL, &sig)` at `0x7e34d8ae`, waits on `hEvent`
//!     when `P3P_InProgress (3)` is returned, queries `#123`
//!     `GetP3PRequestStatus(sig.hRequest)` at `0x7e34d8f1`, closes `hFile`, and
//!     parses the XML written to `hFile`.
//! - W3C P3P 1.0 Recommendation (sections 2.2, 2.3, 3.2): policy-reference
//!   precedence (`P3P` header `policyref`, `<link>` ref, `/w3c/p3p.xml`),
//!   `<META><POLICY-REFERENCES><EXPIRY/><POLICY-REF about="...">` wildcard
//!   `<INCLUDE>`/`<EXCLUDE>`/`<METHOD>` evaluation, and `<POLICIES><POLICY>`
//!   fragment selection.
//!
//! # Intentionally left unresolved (7 remaining `wininet.dll` rows)
//! - `InternetOpenServerPushParse` and `InternetServerPushParse`: absent from
//!   retail x64 Windows 10 `wininet.dll` (`10240.16384`, `14393.479`) and their
//!   matched `wininet.pdb` files, absent from WinSDK `WinInet.h`/`Winineti.h`
//!   (v7.1A and Win10), absent from MinGW-w64 `wininet.def`, and absent from
//!   Wine 12 headers (only untyped `@ stub` in `wininet.spec`). Historical
//!   WinINet export indexes confirm both were undocumented 32-bit-only IE4
//!   exports present solely in `wininet.dll` 4.71/4.72 and removed in 5.0+.
//!   No verifiable signature or handle ABI exists.
//! - `ForceNexusLookup` (`14393.479` RVA `0x144660`, `10240.16384` RVA `0x16aa10`)
//!   and `ForceNexusLookupExW` (`14393.479` RVA `0x1446b0`, `10240.16384` RVA
//!   `0x16aa60`): call `PP_InitContext` -> `WININET_SESSION::GetDAInfoFromPPNexus`
//!   -> `PP_FreeContext`, performing outbound HTTPS requests to Microsoft
//!   Passport/Live ID Nexus servers (disallowed by no-external-network and
//!   no-Passport-provider rules).
//! - `InternetAutodialCallback` (`14393.479` RVA `0x108d80`, `10240.16384` RVA
//!   `0x123e40`): reduced to WPP ETW trace logging + `ret` (void no-op) in
//!   retail Windows 10; historically a Winsock2 RAS modem autodial hook.
//! - `ShowCertificate` (`14393.479` RVA `0x14d2e0`, `10240.16384` RVA `0x1734c0`):
//!   absent from WinSDK `WinInet.h`/`Winineti.h`, collapsed in retail Win10 to a
//!   failure-only `ERROR_CALL_NOT_IMPLEMENTED` (`0x78`) stub shared with
//!   `ShowClientAuthCerts` and `ParseX509EncodedCertificateForListBoxEntry`;
//!   second argument struct type is not declared in any public WinSDK header.
//! - `UrlZonesDetach` (`14393.479` RVA `0x148940`, `10240.16384` RVA `0x16eb10`):
//!   `VOID WINAPI UrlZonesDetach(VOID)` releases WinINet's cached process-global
//!   `g_pSecMgr`/`g_pZoneMgr` COM pointers under `g_csZoneMgr`. Existing WinINet
//!   modules in this runtime do not maintain cached COM zone-manager singletons,
//!   so exporting `UrlZonesDetach` alone would be a void no-op.
//!
//! # Documented limits
//! - Strictly guest-local: documents are streamed only from the guest's WinINet
//!   URL cache (`RetrieveUrlCacheEntryStreamA` / `ReadUrlCacheEntryStream`) or
//!   guest VFS `file://` paths (`CreateFileW` / `ReadFile`). Zero external
//!   network requests, zero host filesystem escape, and zero host identity reads.
//! - All allocations, recursion depths, XML token lengths, container chains,
//!   and tracked `P3PHANDLE` object counts are strictly bounded.

use super::{
    InternetTimeToSystemTimeA, IsUrlCacheEntryExpiredA, ReadUrlCacheEntryStream,
    RetrieveUrlCacheEntryStreamA, UnlockUrlCacheEntryStream,
};
use crate::handles;
use crate::kernel32::file::{get_file, CreateFileW, ReadFile, WriteFile};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::threads::SetEvent;
use crate::kernel32::time::SystemTimeToFileTime;
use crate::strings;
use crate::teb;
use crate::thread::defer_lock;
use crate::types::{
    now_filetime, FALSE, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPCSTR, LPSTR, SYSTEMTIME,
    TRUE,
};
use crate::user32::message::PostMessageW;
use crate::user32::window::IsWindow;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null_mut, NonNull};
use std::sync::{LazyLock, Mutex};

// WinSDK v7.1A Winineti.h P3PStatus enum values.
const P3P_SUCCESS: i32 = 0x0;
const P3P_NO_POLICY: i32 = 0x2;
const P3P_IN_PROGRESS: i32 = 0x3;
const P3P_FAILED: i32 = 0x4;
const P3P_NOT_FOUND: i32 = 0x5;
const P3P_FORMAT_ERR: i32 = 0x6;
const P3P_XML_ERROR: i32 = 0x9;
const P3P_EXPIRED: i32 = 0xA;
const P3P_ERROR: i32 = 0xFF;

const URL_LIMIT: usize = 2084; // INTERNET_MAX_URL_LENGTH
const MAX_VERB_BYTES: usize = 64;
const MAX_HEADER_BYTES: usize = 4096;
const MAX_XSL_CHARS: usize = 64 * 1024;
const MAX_P3P_DOC_BYTES: usize = 512 * 1024;
const MAX_CACHE_INFO_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_PROBE_BYTES: usize = 64 * 1024;
const MAX_CONTAINER_DEPTH: usize = 16;
const MAX_XML_DEPTH: usize = 64;
const MAX_TOKEN_BYTES: usize = 4096;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_ATTRS_PER_TAG: usize = 32;
const MAX_POLICY_REFS: usize = 256;
const MAX_RULES_PER_REF: usize = 256;
const MAX_POLICIES: usize = 128;
const MAX_STATEMENTS_PER_POLICY: usize = 128;
const MAX_XSL_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_P3P_OBJECTS: usize = 1024;
const STREAM_CHUNK_BYTES: usize = 4096;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const OPEN_EXISTING: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::misc::wininet) struct P3PResource {
    pub(in crate::misc::wininet) psz_location: LPCSTR,
    pub(in crate::misc::wininet) psz_verb: LPSTR,
    pub(in crate::misc::wininet) psz_p3p_header_ref: LPCSTR,
    pub(in crate::misc::wininet) psz_link_tag_ref: LPCSTR,
    pub(in crate::misc::wininet) p_container: *const P3PResource,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::misc::wininet) struct P3PSignal {
    pub(in crate::misc::wininet) hwnd: HWND,
    pub(in crate::misc::wininet) message: u32,
    pub(in crate::misc::wininet) _pad: u32,
    pub(in crate::misc::wininet) h_event: HANDLE,
    pub(in crate::misc::wininet) p_context: *mut c_void,
    pub(in crate::misc::wininet) h_request: *mut c_void,
}

const _: () = {
    assert!(size_of::<P3PResource>() == 40);
    assert!(offset_of!(P3PResource, psz_location) == 0);
    assert!(offset_of!(P3PResource, psz_verb) == 8);
    assert!(offset_of!(P3PResource, psz_p3p_header_ref) == 16);
    assert!(offset_of!(P3PResource, psz_link_tag_ref) == 24);
    assert!(offset_of!(P3PResource, p_container) == 32);

    assert!(size_of::<P3PSignal>() == 40);
    assert!(offset_of!(P3PSignal, hwnd) == 0);
    assert!(offset_of!(P3PSignal, message) == 8);
    assert!(offset_of!(P3PSignal, h_event) == 16);
    assert!(offset_of!(P3PSignal, p_context) == 24);
    assert!(offset_of!(P3PSignal, h_request) == 32);
};

#[derive(Clone, Copy)]
struct P3pObject {
    status: i32,
}

struct P3pTable {
    next_id: usize,
    objects: HashMap<usize, P3pObject>,
}

impl P3pTable {
    fn new() -> Self {
        Self {
            // Distinct tagged handle sequence (low bits 01) avoiding kernel/WinINet handle ranges.
            next_id: 0x5033_0001,
            objects: HashMap::new(),
        }
    }

    fn insert(&mut self, status: i32) -> Option<*mut c_void> {
        if self.objects.len() >= MAX_P3P_OBJECTS {
            return None;
        }
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(4);
            if self.next_id < 0x5033_0001 {
                self.next_id = 0x5033_0001;
            }
            if id != 0 && !self.objects.contains_key(&id) {
                self.objects.insert(id, P3pObject { status });
                return Some(id as *mut c_void);
            }
        }
    }

    fn status(&self, handle: *mut c_void) -> Option<i32> {
        if handle.is_null() {
            return None;
        }
        self.objects.get(&(handle as usize)).map(|o| o.status)
    }

    fn remove(&mut self, handle: *mut c_void) -> bool {
        if handle.is_null() {
            return false;
        }
        self.objects.remove(&(handle as usize)).is_some()
    }
}

static P3P_TABLE: LazyLock<Mutex<P3pTable>> = LazyLock::new(|| Mutex::new(P3pTable::new()));

struct SavedLastError(u32);

impl SavedLastError {
    fn capture() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for SavedLastError {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

/// Reads a bounded NUL-terminated UTF-8/ASCII C string from guest memory,
/// verifying page accessibility before every byte so guard-page straddles
/// and unaligned pointers never fault.
unsafe fn read_guest_cstr_bounded(ptr: LPCSTR, max_bytes: usize) -> Result<String, i32> {
    if ptr.is_null() {
        return Err(P3P_ERROR);
    }
    let mut bytes = Vec::new();
    let mut idx = 0usize;
    while idx < max_bytes {
        let Some(addr) = (ptr as usize).checked_add(idx) else {
            return Err(P3P_ERROR);
        };
        if inaccessible(addr, 1, false).is_some() {
            return Err(P3P_ERROR);
        }
        let b = (addr as *const u8).read_unaligned();
        if b == 0 {
            return String::from_utf8(bytes).map_err(|_| P3P_FORMAT_ERR);
        }
        bytes.push(b);
        idx += 1;
    }
    Err(P3P_ERROR)
}

unsafe fn read_guest_opt_cstr(ptr: LPCSTR, max_bytes: usize) -> Result<Option<String>, i32> {
    if ptr.is_null() {
        return Ok(None);
    }
    read_guest_cstr_bounded(ptr, max_bytes).map(Some)
}

unsafe fn read_guest_opt_wstr(ptr: *const u16, max_chars: usize) -> Result<Option<String>, i32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let mut units = Vec::new();
    let mut idx = 0usize;
    while idx < max_chars {
        let Some(byte_off) = idx.checked_mul(2) else {
            return Err(P3P_ERROR);
        };
        let Some(addr) = (ptr as usize).checked_add(byte_off) else {
            return Err(P3P_ERROR);
        };
        if inaccessible(addr, 2, false).is_some() {
            return Err(P3P_ERROR);
        }
        let unit = (addr as *const u16).read_unaligned();
        if unit == 0 {
            return String::from_utf16(&units)
                .map(Some)
                .map_err(|_| P3P_FORMAT_ERR);
        }
        units.push(unit);
        idx += 1;
    }
    Err(P3P_ERROR)
}

unsafe fn write_guest_cstr(dst: LPSTR, cap: usize, value: &str) -> Result<(), i32> {
    let bytes = value.as_bytes();
    let needed = bytes.len().checked_add(1).ok_or(P3P_ERROR)?;
    if needed > cap {
        return Err(P3P_ERROR);
    }
    if inaccessible(dst as usize, needed, true).is_some() {
        return Err(P3P_ERROR);
    }
    for (i, &b) in bytes.iter().enumerate() {
        dst.add(i).write_unaligned(b);
    }
    dst.add(bytes.len()).write_unaligned(0);
    Ok(())
}

#[derive(Clone, Copy)]
struct ParsedSignal {
    ptr: NonNull<P3PSignal>,
    hwnd: HWND,
    message: u32,
    h_event: HANDLE,
    p_context: *mut c_void,
}

unsafe fn validate_signal(signal: *mut P3PSignal) -> Result<Option<ParsedSignal>, i32> {
    let Some(ptr) = NonNull::new(signal) else {
        return Ok(None);
    };
    if inaccessible(ptr.as_ptr() as usize, size_of::<P3PSignal>(), true).is_some() {
        return Err(P3P_ERROR);
    }
    let raw = ptr.as_ptr().read_unaligned();
    // Clear OUT hRequest up front so failure never leaves a stale handle.
    (ptr.as_ptr() as *mut u8)
        .add(offset_of!(P3PSignal, h_request))
        .cast::<*mut c_void>()
        .write_unaligned(null_mut());
    Ok(Some(ParsedSignal {
        ptr,
        hwnd: raw.hwnd,
        message: raw.message,
        h_event: raw.h_event,
        p_context: raw.p_context,
    }))
}

/// Allocates a tracked `P3PHANDLE`, writes `pSignal->hRequest`, notifies
/// `hEvent` and/or `hwnd` with zero internal locks held, and returns
/// `P3P_IN_PROGRESS` (matching retail `shdocvw.dll` caller contract).
unsafe fn finish_with_signal(sig: Option<ParsedSignal>, final_status: i32) -> i32 {
    let Some(sig) = sig else {
        return final_status;
    };
    // Opening a guest file can break an oplock and reenter guest code.
    if inaccessible(sig.ptr.as_ptr() as usize, size_of::<P3PSignal>(), true).is_some() {
        return P3P_ERROR;
    }
    let handle = {
        let mut table = defer_lock(&P3P_TABLE);
        table.insert(final_status)
    };
    let Some(handle) = handle else {
        return P3P_ERROR;
    };
    (sig.ptr.as_ptr() as *mut u8)
        .add(offset_of!(P3PSignal, h_request))
        .cast::<*mut c_void>()
        .write_unaligned(handle);
    if !sig.h_event.is_null() && sig.h_event != INVALID_HANDLE_VALUE {
        let _ = SetEvent(sig.h_event);
    }
    if !sig.hwnd.is_null() && sig.message != 0 && IsWindow(sig.hwnd) == TRUE {
        let _ = PostMessageW(
            sig.hwnd,
            sig.message,
            final_status as usize,
            sig.p_context as isize,
        );
    }
    P3P_IN_PROGRESS
}

// ============================================================================
// URL parsing, RFC 3986 relative resolution, and file:// guest-VFS decoding
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    authority: String,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl ParsedUrl {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() >= URL_LIMIT
            || trimmed.bytes().any(|b| b < 0x20 || b == 0x7F)
        {
            return None;
        }
        let (scheme_part, rest) = trimmed.split_once("://")?;
        if scheme_part.is_empty()
            || !scheme_part.as_bytes()[0].is_ascii_alphabetic()
            || !scheme_part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return None;
        }
        let scheme = scheme_part.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https" | "file") {
            return None;
        }
        let (before_frag, fragment) = match rest.split_once('#') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (rest, None),
        };
        let (before_query, query) = match before_frag.split_once('?') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (before_frag, None),
        };
        let (authority, path) = match before_query.find('/') {
            Some(pos) => (
                before_query[..pos].to_string(),
                before_query[pos..].to_string(),
            ),
            None => (before_query.to_string(), "/".to_string()),
        };
        if scheme != "file" && authority.is_empty() {
            return None;
        }
        Some(Self {
            scheme,
            authority,
            path,
            query,
            fragment,
        })
    }

    fn without_fragment(&self) -> String {
        let mut s = format!("{}://{}{}", self.scheme, self.authority, self.path);
        if let Some(q) = &self.query {
            s.push('?');
            s.push_str(q);
        }
        s
    }

    fn path_and_query(&self) -> String {
        match &self.query {
            Some(q) => format!("{}?{}", self.path, q),
            None => self.path.clone(),
        }
    }

    fn well_known_prf(&self) -> Option<String> {
        if matches!(self.scheme.as_str(), "http" | "https") && !self.authority.is_empty() {
            Some(format!("{}://{}/w3c/p3p.xml", self.scheme, self.authority))
        } else {
            None
        }
    }
}

fn normalize_dot_segments(path: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    let leading_slash = path.starts_with('/');
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            other => segs.push(other),
        }
    }
    let mut out = String::new();
    if leading_slash {
        out.push('/');
    }
    out.push_str(&segs.join("/"));
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

fn resolve_relative_url(base: &ParsedUrl, raw_ref: &str) -> Option<String> {
    let r = raw_ref.trim();
    if r.is_empty() || r.len() >= URL_LIMIT || r.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return None;
    }
    if let Some(abs) = ParsedUrl::parse(r) {
        let mut s = abs.without_fragment();
        if let Some(f) = abs.fragment {
            s.push('#');
            s.push_str(&f);
        }
        return Some(s);
    }
    if let Some(rest) = r.strip_prefix("//") {
        let candidate = format!("{}:{}", base.scheme, format!("//{rest}"));
        return ParsedUrl::parse(&candidate).map(|u| {
            let mut s = u.without_fragment();
            if let Some(f) = u.fragment {
                s.push('#');
                s.push_str(&f);
            }
            s
        });
    }
    if r.contains("://") {
        // Unsupported scheme (e.g. javascript:, data:, ftp:).
        return None;
    }
    if let Some(frag) = r.strip_prefix('#') {
        return Some(format!("{}#{}", base.without_fragment(), frag));
    }
    let (before_frag, frag) = match r.split_once('#') {
        Some((a, b)) => (a, Some(b)),
        None => (r, None),
    };
    let (ref_path, ref_query) = match before_frag.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (before_frag, None),
    };
    let combined_path = if ref_path.is_empty() {
        base.path.clone()
    } else if ref_path.starts_with('/') {
        normalize_dot_segments(ref_path)
    } else {
        let dir = match base.path.rfind('/') {
            Some(pos) => &base.path[..=pos],
            None => "/",
        };
        normalize_dot_segments(&format!("{dir}{ref_path}"))
    };
    let mut out = format!("{}://{}{}", base.scheme, base.authority, combined_path);
    if let Some(q) = ref_query {
        out.push('?');
        out.push_str(q);
    } else if ref_path.is_empty() {
        if let Some(q) = &base.query {
            out.push('?');
            out.push_str(q);
        }
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    if out.len() >= URL_LIMIT {
        return None;
    }
    Some(out)
}

/// Extracts a policy reference URI from either a direct URL or an HTTP `P3P:`
/// response header containing `policyref="..."` (W3C P3P 1.0 §2.2.2).
fn extract_header_policyref(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = if trimmed
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("p3p:"))
    {
        trimmed[4..].trim()
    } else {
        trimmed
    };
    // Search for case-insensitive `policyref=` token.
    let lower = body.to_ascii_lowercase();
    if let Some(pos) = lower.find("policyref") {
        let after = body[pos + "policyref".len()..].trim_start();
        if let Some(rhs) = after.strip_prefix('=') {
            let rhs = rhs.trim_start();
            if let Some(quoted) = rhs.strip_prefix('"') {
                let end = quoted.find('"')?;
                let uri = quoted[..end].trim();
                return (!uri.is_empty()).then(|| uri.to_string());
            } else {
                let end = rhs
                    .find(|c: char| c.is_ascii_whitespace() || c == ',' || c == ';')
                    .unwrap_or(rhs.len());
                let uri = rhs[..end].trim();
                return (!uri.is_empty()).then(|| uri.to_string());
            }
        }
    }
    // If the string starts with `CP=` only (compact policy without policyref),
    // there is no policy reference URL in this field.
    if lower.starts_with("cp=") || lower.contains(" cp=") || lower.contains(",cp=") {
        return None;
    }
    Some(body.to_string())
}

fn percent_decode_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let val = ((hi << 4) | lo) as u8;
            if val == 0 {
                return None;
            }
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Converts a guest-local `file:///C:/...` or `file://localhost/C:/...` URL
/// to a Windows drive path for `kernel32::file::CreateFileW` (strictly inside
/// guest VFS). Rejects remote hosts and `..` path traversal segments.
fn file_url_to_guest_win_path(url: &ParsedUrl) -> Option<String> {
    if url.scheme != "file" {
        return None;
    }
    let decoded = percent_decode_path(&url.path)?;
    let combined = if url.authority.is_empty() || url.authority.eq_ignore_ascii_case("localhost") {
        decoded.strip_prefix('/').unwrap_or(&decoded).to_string()
    } else if url.authority.len() == 2
        && url.authority.as_bytes()[0].is_ascii_alphabetic()
        && url.authority.as_bytes()[1] == b':'
    {
        format!("{}{}", url.authority, decoded)
    } else {
        return None;
    };
    let b = combined.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || (b[2] != b'/' && b[2] != b'\\')
    {
        return None;
    }
    for seg in combined[3..].split(['/', '\\']) {
        if seg == ".." {
            return None;
        }
    }
    Some(combined.replace('/', "\\"))
}

// ============================================================================
// Guest-local chunked byte stream (WinINet URL cache stream or guest VFS file)
// ============================================================================

enum LocalDocStream {
    CacheStream { handle: HANDLE, modified: u64 },
    VfsFile { handle: HANDLE },
}

impl LocalDocStream {
    /// Opens a strictly guest-local document stream without performing any
    /// network I/O. Returns `Ok(stream)` or `Err(P3PStatus)`.
    unsafe fn open(doc_url: &ParsedUrl) -> Result<Self, i32> {
        let canonical = doc_url.without_fragment();
        let mut cstr = canonical.as_bytes().to_vec();
        cstr.push(0);

        // 1. Check WinINet URL cache first (works for http://, https://, file://).
        let mut info_len: u32 = 0;
        let probe =
            RetrieveUrlCacheEntryStreamA(cstr.as_ptr(), null_mut(), &mut info_len, FALSE, 0);
        if !probe.is_null() {
            let mut modified_ft = FILETIME::default();
            let expired = IsUrlCacheEntryExpiredA(cstr.as_ptr(), 0, &mut modified_ft) == TRUE;
            if expired {
                let _ = UnlockUrlCacheEntryStream(probe, 0);
                return Err(P3P_EXPIRED);
            }
            return Ok(Self::CacheStream {
                handle: probe,
                modified: modified_ft.to_u64(),
            });
        }
        if info_len > 0 && (info_len as usize) <= MAX_CACHE_INFO_BYTES {
            let mut info_buf = vec![0u8; info_len as usize];
            let stream = RetrieveUrlCacheEntryStreamA(
                cstr.as_ptr(),
                info_buf.as_mut_ptr(),
                &mut info_len,
                FALSE,
                0,
            );
            if !stream.is_null() {
                let mut modified_ft = FILETIME::default();
                let expired = IsUrlCacheEntryExpiredA(cstr.as_ptr(), 0, &mut modified_ft) == TRUE;
                if expired {
                    let _ = UnlockUrlCacheEntryStream(stream, 0);
                    return Err(P3P_EXPIRED);
                }
                return Ok(Self::CacheStream {
                    handle: stream,
                    modified: modified_ft.to_u64(),
                });
            }
        }

        // 2. Fall back to guest VFS strictly for `file://` URLs.
        if let Some(win_path) = file_url_to_guest_win_path(doc_url) {
            let wide = strings::to_wide_z(&win_path);
            let h = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if h != INVALID_HANDLE_VALUE && !h.is_null() {
                return Ok(Self::VfsFile { handle: h });
            }
        }

        Err(P3P_NOT_FOUND)
    }

    fn modified_filetime(&self) -> u64 {
        match *self {
            Self::CacheStream { modified, .. } => modified,
            Self::VfsFile { .. } => 0,
        }
    }

    /// Reads the next chunk into `buf`. Returns `Ok(0)` on EOF.
    unsafe fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, i32> {
        match *self {
            Self::CacheStream { handle, .. } => {
                let mut n = buf.len() as u32;
                if ReadUrlCacheEntryStream(handle, 0, buf.as_mut_ptr().cast(), &mut n, 0) == FALSE {
                    return Err(P3P_FAILED);
                }
                Ok(n as usize)
            }
            Self::VfsFile { handle } => {
                let mut n: u32 = 0;
                if ReadFile(
                    handle,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut n,
                    null_mut(),
                ) == FALSE
                {
                    return Err(P3P_FAILED);
                }
                Ok(n as usize)
            }
        }
    }
}

impl Drop for LocalDocStream {
    fn drop(&mut self) {
        unsafe {
            match *self {
                Self::CacheStream { handle, .. } => {
                    let _ = UnlockUrlCacheEntryStream(handle, 0);
                }
                Self::VfsFile { handle } => {
                    let _ = handles::close(handle);
                }
            }
        }
    }
}

// ============================================================================
// Genuine incremental streaming XML 1.0 lexer/parser (zero full-doc buffering)
// ============================================================================

trait XmlSink {
    fn on_start_element(&mut self, name: &str, attrs: &[(String, String)]) -> Result<(), i32>;
    fn on_text(&mut self, text: &str) -> Result<(), i32>;
    fn on_end_element(&mut self, name: &str) -> Result<(), i32>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EncodingState {
    Detecting,
    Utf8,
    Utf16Le,
    Utf16Be,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LexState {
    Text,
    Lt,
    TagName,
    TagSpace,
    AttrName,
    AfterAttrName,
    AttrValStart,
    AttrVal(u8),
    SelfCloseEnd,
    EndTagName,
    EndTagSpace,
    Bang,
    BangDash,
    Comment,
    CommentDash1,
    CommentDash2,
    Pi,
    PiQuestion,
    CdataPrefix,
    Cdata,
    CdataBr1,
    CdataBr2,
    Doctype,
}

struct XmlStreamParser {
    enc: EncodingState,
    bom_buf: Vec<u8>,
    utf16_carry: Option<u8>,
    utf16_high_surrogate: Option<u16>,
    utf8_carry: Vec<u8>,

    state: LexState,
    total_bytes: usize,
    saw_root: bool,
    root_closed: bool,
    stack: Vec<String>,
    cur_tag: String,
    cur_attr_name: String,
    cur_attr_val: String,
    cur_attrs: Vec<(String, String)>,
    cur_text: String,
    cdata_prefix: String,
    doctype_depth: usize,
}

impl XmlStreamParser {
    fn new() -> Self {
        Self {
            enc: EncodingState::Detecting,
            bom_buf: Vec::new(),
            utf16_carry: None,
            utf16_high_surrogate: None,
            utf8_carry: Vec::new(),
            state: LexState::Text,
            total_bytes: 0,
            saw_root: false,
            root_closed: false,
            stack: Vec::new(),
            cur_tag: String::new(),
            cur_attr_name: String::new(),
            cur_attr_val: String::new(),
            cur_attrs: Vec::new(),
            cur_text: String::new(),
            cdata_prefix: String::new(),
            doctype_depth: 0,
        }
    }

    fn feed<S: XmlSink>(&mut self, chunk: &[u8], sink: &mut S) -> Result<(), i32> {
        self.total_bytes = self
            .total_bytes
            .checked_add(chunk.len())
            .ok_or(P3P_XML_ERROR)?;
        if self.total_bytes > MAX_P3P_DOC_BYTES {
            return Err(P3P_XML_ERROR);
        }
        let mut slice = chunk;
        if self.enc == EncodingState::Detecting {
            while !slice.is_empty() && self.bom_buf.len() < 3 {
                self.bom_buf.push(slice[0]);
                slice = &slice[1..];
            }
            if self.bom_buf.len() < 3 {
                return Ok(());
            }
            let pending = std::mem::take(&mut self.bom_buf);
            if pending == [0xEF, 0xBB, 0xBF] {
                self.enc = EncodingState::Utf8;
            } else if pending[0] == 0xFF && pending[1] == 0xFE {
                self.enc = EncodingState::Utf16Le;
                self.feed_decoded(&pending[2..], sink)?;
            } else if pending[0] == 0xFE && pending[1] == 0xFF {
                self.enc = EncodingState::Utf16Be;
                self.feed_decoded(&pending[2..], sink)?;
            } else {
                self.enc = EncodingState::Utf8;
                self.feed_decoded(&pending, sink)?;
            }
        }
        if !slice.is_empty() {
            self.feed_decoded(slice, sink)?;
        }
        Ok(())
    }

    fn finish<S: XmlSink>(&mut self, sink: &mut S) -> Result<(), i32> {
        if self.enc == EncodingState::Detecting {
            let pending = std::mem::take(&mut self.bom_buf);
            self.enc = EncodingState::Utf8;
            if !pending.is_empty() && pending != [0xEF, 0xBB, 0xBF] {
                self.feed_decoded(&pending, sink)?;
            }
        }
        if self.utf16_carry.is_some()
            || self.utf16_high_surrogate.is_some()
            || !self.utf8_carry.is_empty()
        {
            return Err(P3P_XML_ERROR);
        }
        if self.state != LexState::Text || !self.stack.is_empty() || !self.saw_root {
            return Err(P3P_XML_ERROR);
        }
        self.flush_text(sink)?;
        Ok(())
    }

    fn feed_decoded<S: XmlSink>(&mut self, bytes: &[u8], sink: &mut S) -> Result<(), i32> {
        match self.enc {
            EncodingState::Utf8 => {
                self.utf8_carry.extend_from_slice(bytes);
                let mut offset = 0usize;
                while offset < self.utf8_carry.len() {
                    match std::str::from_utf8(&self.utf8_carry[offset..]) {
                        Ok(valid) => {
                            let owned = valid.to_string();
                            offset = self.utf8_carry.len();
                            self.feed_str(&owned, sink)?;
                        }
                        Err(e) => {
                            let valid_len = e.valid_up_to();
                            if valid_len > 0 {
                                let valid = std::str::from_utf8(
                                    &self.utf8_carry[offset..offset + valid_len],
                                )
                                .map_err(|_| P3P_XML_ERROR)?
                                .to_string();
                                offset += valid_len;
                                self.feed_str(&valid, sink)?;
                            }
                            if e.error_len().is_some() {
                                return Err(P3P_XML_ERROR);
                            }
                            break;
                        }
                    }
                }
                if offset > 0 {
                    self.utf8_carry.drain(..offset);
                }
                Ok(())
            }
            EncodingState::Utf16Le | EncodingState::Utf16Be => {
                let le = self.enc == EncodingState::Utf16Le;
                let mut decoded = String::with_capacity(bytes.len() / 2);
                let mut it = bytes.iter().copied();
                while let Some(b) = it.next() {
                    let pair = match self.utf16_carry.take() {
                        Some(first) => [first, b],
                        None => {
                            self.utf16_carry = Some(b);
                            continue;
                        }
                    };
                    let unit = if le {
                        u16::from_le_bytes(pair)
                    } else {
                        u16::from_be_bytes(pair)
                    };
                    if let Some(hi) = self.utf16_high_surrogate.take() {
                        if !(0xDC00..=0xDFFF).contains(&unit) {
                            return Err(P3P_XML_ERROR);
                        }
                        let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
                        let ch = char::from_u32(cp).ok_or(P3P_XML_ERROR)?;
                        decoded.push(ch);
                    } else if (0xD800..=0xDBFF).contains(&unit) {
                        self.utf16_high_surrogate = Some(unit);
                    } else if (0xDC00..=0xDFFF).contains(&unit) {
                        return Err(P3P_XML_ERROR);
                    } else {
                        let ch = char::from_u32(unit as u32).ok_or(P3P_XML_ERROR)?;
                        decoded.push(ch);
                    }
                }
                if !decoded.is_empty() {
                    self.feed_str(&decoded, sink)?;
                }
                Ok(())
            }
            EncodingState::Detecting => Err(P3P_XML_ERROR),
        }
    }

    fn flush_text<S: XmlSink>(&mut self, sink: &mut S) -> Result<(), i32> {
        if self.cur_text.is_empty() {
            return Ok(());
        }
        let raw = std::mem::take(&mut self.cur_text);
        if self.stack.is_empty() {
            if raw.chars().any(|c| !is_xml_ws(c)) {
                return Err(P3P_XML_ERROR);
            }
            return Ok(());
        }
        let decoded = unescape_xml(&raw)?;
        sink.on_text(&decoded)
    }

    fn emit_start<S: XmlSink>(&mut self, self_closing: bool, sink: &mut S) -> Result<(), i32> {
        if self.cur_tag.is_empty() || !is_valid_xml_name(&self.cur_tag) {
            return Err(P3P_XML_ERROR);
        }
        if self.stack.is_empty() {
            if self.root_closed {
                return Err(P3P_XML_ERROR);
            }
            self.saw_root = true;
        }
        if self.stack.len() >= MAX_XML_DEPTH {
            return Err(P3P_XML_ERROR);
        }
        let name = std::mem::take(&mut self.cur_tag);
        let attrs = std::mem::take(&mut self.cur_attrs);
        sink.on_start_element(&name, &attrs)?;
        if self_closing {
            sink.on_end_element(&name)?;
            if self.stack.is_empty() {
                self.root_closed = true;
            }
        } else {
            self.stack.push(name);
        }
        Ok(())
    }

    fn emit_end<S: XmlSink>(&mut self, sink: &mut S) -> Result<(), i32> {
        let name = std::mem::take(&mut self.cur_tag);
        let Some(open) = self.stack.pop() else {
            return Err(P3P_XML_ERROR);
        };
        if open != name {
            return Err(P3P_XML_ERROR);
        }
        sink.on_end_element(&name)?;
        if self.stack.is_empty() {
            self.root_closed = true;
        }
        Ok(())
    }

    fn push_attr(&mut self) -> Result<(), i32> {
        if self.cur_attrs.len() >= MAX_ATTRS_PER_TAG || !is_valid_xml_name(&self.cur_attr_name) {
            return Err(P3P_XML_ERROR);
        }
        let name = std::mem::take(&mut self.cur_attr_name);
        if self.cur_attrs.iter().any(|(k, _)| k == &name) {
            return Err(P3P_XML_ERROR);
        }
        let raw_val = std::mem::take(&mut self.cur_attr_val);
        let val = unescape_xml(&raw_val)?;
        self.cur_attrs.push((name, val));
        Ok(())
    }

    fn feed_str<S: XmlSink>(&mut self, text: &str, sink: &mut S) -> Result<(), i32> {
        for ch in text.chars() {
            if ch == '\0' {
                return Err(P3P_XML_ERROR);
            }
            match self.state {
                LexState::Text => {
                    if ch == '<' {
                        self.flush_text(sink)?;
                        self.state = LexState::Lt;
                    } else {
                        if self.cur_text.len() + ch.len_utf8() > MAX_TEXT_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_text.push(ch);
                    }
                }
                LexState::Lt => match ch {
                    '/' => {
                        self.cur_tag.clear();
                        self.state = LexState::EndTagName;
                    }
                    '!' => {
                        self.state = LexState::Bang;
                    }
                    '?' => {
                        self.state = LexState::Pi;
                    }
                    c if is_xml_name_start(c) => {
                        self.cur_tag.clear();
                        self.cur_attrs.clear();
                        self.cur_tag.push(c);
                        self.state = LexState::TagName;
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::TagName => match ch {
                    c if is_xml_ws(c) => self.state = LexState::TagSpace,
                    '>' => {
                        self.emit_start(false, sink)?;
                        self.state = LexState::Text;
                    }
                    '/' => self.state = LexState::SelfCloseEnd,
                    c if is_xml_name_char(c) => {
                        if self.cur_tag.len() + c.len_utf8() > MAX_TOKEN_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_tag.push(c);
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::TagSpace => match ch {
                    c if is_xml_ws(c) => {}
                    '>' => {
                        self.emit_start(false, sink)?;
                        self.state = LexState::Text;
                    }
                    '/' => self.state = LexState::SelfCloseEnd,
                    c if is_xml_name_start(c) => {
                        self.cur_attr_name.clear();
                        self.cur_attr_name.push(c);
                        self.state = LexState::AttrName;
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::AttrName => match ch {
                    '=' => self.state = LexState::AttrValStart,
                    c if is_xml_ws(c) => self.state = LexState::AfterAttrName,
                    c if is_xml_name_char(c) => {
                        if self.cur_attr_name.len() + c.len_utf8() > MAX_TOKEN_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_attr_name.push(c);
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::AfterAttrName => match ch {
                    c if is_xml_ws(c) => {}
                    '=' => self.state = LexState::AttrValStart,
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::AttrValStart => match ch {
                    c if is_xml_ws(c) => {}
                    '"' => {
                        self.cur_attr_val.clear();
                        self.state = LexState::AttrVal(b'"');
                    }
                    '\'' => {
                        self.cur_attr_val.clear();
                        self.state = LexState::AttrVal(b'\'');
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::AttrVal(quote) => {
                    if ch as u32 == quote as u32 {
                        self.push_attr()?;
                        self.state = LexState::TagSpace;
                    } else if ch == '<' {
                        return Err(P3P_XML_ERROR);
                    } else {
                        if self.cur_attr_val.len() + ch.len_utf8() > MAX_TOKEN_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_attr_val.push(ch);
                    }
                }
                LexState::SelfCloseEnd => {
                    if ch == '>' {
                        self.emit_start(true, sink)?;
                        self.state = LexState::Text;
                    } else {
                        return Err(P3P_XML_ERROR);
                    }
                }
                LexState::EndTagName => match ch {
                    '>' => {
                        self.emit_end(sink)?;
                        self.state = LexState::Text;
                    }
                    c if is_xml_ws(c) => {
                        if self.cur_tag.is_empty() {
                            return Err(P3P_XML_ERROR);
                        }
                        self.state = LexState::EndTagSpace;
                    }
                    c if is_xml_name_char(c) => {
                        if self.cur_tag.len() + c.len_utf8() > MAX_TOKEN_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_tag.push(c);
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::EndTagSpace => match ch {
                    c if is_xml_ws(c) => {}
                    '>' => {
                        self.emit_end(sink)?;
                        self.state = LexState::Text;
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::Bang => match ch {
                    '-' => self.state = LexState::BangDash,
                    '[' => {
                        if self.stack.is_empty() {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cdata_prefix.clear();
                        self.state = LexState::CdataPrefix;
                    }
                    'D' | 'd' => {
                        if self.saw_root {
                            return Err(P3P_XML_ERROR);
                        }
                        self.doctype_depth = 1;
                        self.state = LexState::Doctype;
                    }
                    _ => return Err(P3P_XML_ERROR),
                },
                LexState::BangDash => {
                    if ch == '-' {
                        self.state = LexState::Comment;
                    } else {
                        return Err(P3P_XML_ERROR);
                    }
                }
                LexState::Comment => {
                    if ch == '-' {
                        self.state = LexState::CommentDash1;
                    }
                }
                LexState::CommentDash1 => {
                    if ch == '-' {
                        self.state = LexState::CommentDash2;
                    } else {
                        self.state = LexState::Comment;
                    }
                }
                LexState::CommentDash2 => {
                    if ch == '>' {
                        self.state = LexState::Text;
                    } else {
                        // `--` is illegal inside XML comments.
                        return Err(P3P_XML_ERROR);
                    }
                }
                LexState::Pi => {
                    if ch == '?' {
                        self.state = LexState::PiQuestion;
                    }
                }
                LexState::PiQuestion => {
                    if ch == '>' {
                        self.state = LexState::Text;
                    } else if ch != '?' {
                        self.state = LexState::Pi;
                    }
                }
                LexState::CdataPrefix => {
                    self.cdata_prefix.push(ch);
                    if self.cdata_prefix.len() == 6 {
                        if self.cdata_prefix == "CDATA[" {
                            self.state = LexState::Cdata;
                        } else {
                            return Err(P3P_XML_ERROR);
                        }
                    }
                }
                LexState::Cdata => {
                    if ch == ']' {
                        self.state = LexState::CdataBr1;
                    } else {
                        if self.cur_text.len() + ch.len_utf8() > MAX_TEXT_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_text.push(ch);
                    }
                }
                LexState::CdataBr1 => {
                    if ch == ']' {
                        self.state = LexState::CdataBr2;
                    } else {
                        if self.cur_text.len() + 1 + ch.len_utf8() > MAX_TEXT_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_text.push(']');
                        self.cur_text.push(ch);
                        self.state = LexState::Cdata;
                    }
                }
                LexState::CdataBr2 => {
                    if ch == '>' {
                        let raw = std::mem::take(&mut self.cur_text);
                        if !raw.is_empty() {
                            sink.on_text(&raw)?;
                        }
                        self.state = LexState::Text;
                    } else if ch == ']' {
                        if self.cur_text.len() + 1 > MAX_TEXT_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_text.push(']');
                    } else {
                        if self.cur_text.len() + 2 + ch.len_utf8() > MAX_TEXT_BYTES {
                            return Err(P3P_XML_ERROR);
                        }
                        self.cur_text.push_str("]]");
                        self.cur_text.push(ch);
                        self.state = LexState::Cdata;
                    }
                }
                LexState::Doctype => match ch {
                    '<' => {
                        self.doctype_depth = self.doctype_depth.saturating_add(1);
                        if self.doctype_depth > MAX_XML_DEPTH {
                            return Err(P3P_XML_ERROR);
                        }
                    }
                    '>' => {
                        self.doctype_depth -= 1;
                        if self.doctype_depth == 0 {
                            self.state = LexState::Text;
                        }
                    }
                    _ => {}
                },
            }
        }
        Ok(())
    }
}

fn is_xml_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn is_xml_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '_' | ':') || !c.is_ascii()
}

fn is_xml_name_char(c: char) -> bool {
    is_xml_name_start(c) || c.is_ascii_digit() || matches!(c, '-' | '.')
}

fn is_valid_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_xml_name_start(first) && chars.all(is_xml_name_char)
}

fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, rhs)| rhs)
}

fn unescape_xml(raw: &str) -> Result<String, i32> {
    if !raw.contains('&') {
        return Ok(raw.to_string());
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let Some(semi) = after.find(';') else {
            return Err(P3P_XML_ERROR);
        };
        let ent = &after[..semi];
        match ent {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if ent.starts_with('#') => {
                let code = if let Some(hex) = ent
                    .strip_prefix("#x")
                    .or_else(|| ent.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).map_err(|_| P3P_XML_ERROR)?
                } else {
                    ent[1..].parse::<u32>().map_err(|_| P3P_XML_ERROR)?
                };
                if code == 0 {
                    return Err(P3P_XML_ERROR);
                }
                let ch = char::from_u32(code).ok_or(P3P_XML_ERROR)?;
                out.push(ch);
            }
            _ => return Err(P3P_XML_ERROR),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

// ============================================================================
// W3C P3P 1.0 expiry checking & wildcard matching
// ============================================================================

/// Evaluates a P3P `<EXPIRY max-age="..." date="..."/>` element.
/// Returns `Ok(true)` if expired, `Ok(false)` if still valid, or
/// `Err(P3P_FORMAT_ERR)` on malformed attributes.
unsafe fn evaluate_expiry(attrs: &[(String, String)], base_modified_ft: u64) -> Result<bool, i32> {
    let now = now_filetime();
    let mut saw_any = false;
    for (k, v) in attrs {
        if k.eq_ignore_ascii_case("max-age") {
            saw_any = true;
            let secs: i64 = v.trim().parse().map_err(|_| P3P_FORMAT_ERR)?;
            if secs <= 0 {
                return Ok(true);
            }
            if base_modified_ft != 0 {
                let delta = (secs as u64).saturating_mul(10_000_000);
                if base_modified_ft.saturating_add(delta) <= now {
                    return Ok(true);
                }
            }
        } else if k.eq_ignore_ascii_case("date") {
            saw_any = true;
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return Err(P3P_FORMAT_ERR);
            }
            let mut cstr = trimmed.as_bytes().to_vec();
            cstr.push(0);
            let mut st: SYSTEMTIME = std::mem::zeroed();
            let mut ft = FILETIME::default();
            if InternetTimeToSystemTimeA(cstr.as_ptr(), &mut st, 0) == FALSE
                || SystemTimeToFileTime(&st, &mut ft) == FALSE
            {
                return Err(P3P_FORMAT_ERR);
            }
            if ft.to_u64() <= now {
                return Ok(true);
            }
        }
    }
    if !saw_any {
        return Err(P3P_FORMAT_ERR);
    }
    Ok(false)
}

/// W3C P3P 1.0 §2.3.2.1.2 wildcard matcher (`*` matches zero or more chars).
/// Iterative two-pointer algorithm: guaranteed O(n*m) worst-case, zero recursion.
fn p3p_wildcard_match(pattern: &str, candidate: &str) -> bool {
    let p = pattern.as_bytes();
    let s = candidate.as_bytes();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_si = 0usize;

    while si < s.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_si = si;
        } else if pi < p.len() && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn match_p3p_uri_pattern(pattern: &str, resource: &ParsedUrl) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return false;
    }
    if pat.contains("://") {
        let full = resource.without_fragment();
        return p3p_wildcard_match(pat, &full);
    }
    let pq = resource.path_and_query();
    p3p_wildcard_match(pat, &pq)
}

// ============================================================================
// Streaming P3P 1.0 Policy Reference File (PRF) consumer
// ============================================================================

struct PolicyRef {
    about: String,
    includes: Vec<String>,
    excludes: Vec<String>,
    methods: Vec<String>,
}

struct PrfStreamConsumer {
    base_modified_ft: u64,
    depth: usize,
    saw_meta: bool,
    saw_policy_refs: bool,
    in_policy_refs: bool,
    expired: bool,
    current_ref: Option<PolicyRef>,
    capture_field: Option<PrfField>,
    capture_buf: String,
    refs: Vec<PolicyRef>,
}

#[derive(Clone, Copy)]
enum PrfField {
    Include,
    Exclude,
    Method,
}

impl PrfStreamConsumer {
    fn new(base_modified_ft: u64) -> Self {
        Self {
            base_modified_ft,
            depth: 0,
            saw_meta: false,
            saw_policy_refs: false,
            in_policy_refs: false,
            expired: false,
            current_ref: None,
            capture_field: None,
            capture_buf: String::new(),
            refs: Vec::new(),
        }
    }

    fn evaluate(self, resource: &ParsedUrl, verb: &str, prf_url: &ParsedUrl) -> Result<String, i32> {
        if !self.saw_meta || !self.saw_policy_refs {
            return Err(P3P_FORMAT_ERR);
        }
        if self.expired {
            return Err(P3P_EXPIRED);
        }
        for pref in &self.refs {
            let method_ok = pref.methods.is_empty()
                || pref.methods.iter().any(|m| m.eq_ignore_ascii_case(verb));
            if !method_ok {
                continue;
            }
            let included = pref
                .includes
                .iter()
                .any(|pat| match_p3p_uri_pattern(pat, resource));
            if !included {
                continue;
            }
            let excluded = pref
                .excludes
                .iter()
                .any(|pat| match_p3p_uri_pattern(pat, resource));
            if excluded {
                continue;
            }
            return resolve_relative_url(prf_url, &pref.about).ok_or(P3P_FORMAT_ERR);
        }
        Err(P3P_NO_POLICY)
    }
}

impl XmlSink for PrfStreamConsumer {
    fn on_start_element(&mut self, name: &str, attrs: &[(String, String)]) -> Result<(), i32> {
        let lname = local_name(name);
        if self.depth == 0 {
            if !lname.eq_ignore_ascii_case("META") {
                return Err(P3P_FORMAT_ERR);
            }
            self.saw_meta = true;
        } else if self.depth == 1 && lname.eq_ignore_ascii_case("POLICY-REFERENCES") {
            self.saw_policy_refs = true;
            self.in_policy_refs = true;
        } else if self.in_policy_refs && self.depth == 2 {
            if lname.eq_ignore_ascii_case("EXPIRY") {
                if unsafe { evaluate_expiry(attrs, self.base_modified_ft)? } {
                    self.expired = true;
                }
            } else if lname.eq_ignore_ascii_case("POLICY-REF") {
                if self.refs.len() >= MAX_POLICY_REFS {
                    return Err(P3P_FORMAT_ERR);
                }
                let about = attrs
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("about"))
                    .map(|(_, v)| v.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .ok_or(P3P_FORMAT_ERR)?;
                self.current_ref = Some(PolicyRef {
                    about,
                    includes: Vec::new(),
                    excludes: Vec::new(),
                    methods: Vec::new(),
                });
            }
        } else if self.current_ref.is_some() && self.depth == 3 {
            self.capture_buf.clear();
            if lname.eq_ignore_ascii_case("INCLUDE") {
                self.capture_field = Some(PrfField::Include);
            } else if lname.eq_ignore_ascii_case("EXCLUDE") {
                self.capture_field = Some(PrfField::Exclude);
            } else if lname.eq_ignore_ascii_case("METHOD") {
                self.capture_field = Some(PrfField::Method);
            }
        }
        self.depth += 1;
        Ok(())
    }

    fn on_text(&mut self, text: &str) -> Result<(), i32> {
        if self.capture_field.is_some() {
            if self.capture_buf.len() + text.len() > MAX_TOKEN_BYTES {
                return Err(P3P_FORMAT_ERR);
            }
            self.capture_buf.push_str(text);
        }
        Ok(())
    }

    fn on_end_element(&mut self, name: &str) -> Result<(), i32> {
        self.depth = self.depth.saturating_sub(1);
        let lname = local_name(name);
        if self.depth == 3 && self.capture_field.is_some() {
            let field = self.capture_field.take();
            let val = self.capture_buf.trim().to_string();
            self.capture_buf.clear();
            if let (Some(field), Some(pref)) = (field, self.current_ref.as_mut()) {
                if !val.is_empty() {
                    let target = match field {
                        PrfField::Include => &mut pref.includes,
                        PrfField::Exclude => &mut pref.excludes,
                        PrfField::Method => &mut pref.methods,
                    };
                    if target.len() >= MAX_RULES_PER_REF {
                        return Err(P3P_FORMAT_ERR);
                    }
                    target.push(val);
                }
            }
        } else if self.depth == 2 && lname.eq_ignore_ascii_case("POLICY-REF") {
            if let Some(pref) = self.current_ref.take() {
                self.refs.push(pref);
            }
        } else if self.depth == 1 && lname.eq_ignore_ascii_case("POLICY-REFERENCES") {
            self.in_policy_refs = false;
        }
        Ok(())
    }
}

// ============================================================================
// Streaming P3P 1.0 Policy XML parser + local XSL transform
// ============================================================================

#[derive(Clone, Default)]
struct ParsedStatement {
    consequence: String,
    purposes: Vec<String>,
    recipients: Vec<String>,
    retentions: Vec<String>,
    data_refs: Vec<String>,
}

#[derive(Clone)]
struct ParsedPolicy {
    name: String,
    discuri: String,
    opturi: String,
    business_name: String,
    access: Vec<String>,
    statements: Vec<ParsedStatement>,
    serialized_xml: String,
}

struct PolicyStreamConsumer {
    base_modified_ft: u64,
    depth: usize,
    root_is_policies: bool,
    root_is_policy: bool,
    expired: bool,
    policies: Vec<ParsedPolicy>,
    current_policy: Option<ParsedPolicy>,
    policy_start_depth: usize,
    in_entity: bool,
    in_business_name: bool,
    in_access: bool,
    in_statement: bool,
    in_consequence: bool,
    in_purpose: bool,
    in_recipient: bool,
    in_retention: bool,
    current_stmt: Option<ParsedStatement>,
    text_buf: String,
}

impl PolicyStreamConsumer {
    fn new(base_modified_ft: u64) -> Self {
        Self {
            base_modified_ft,
            depth: 0,
            root_is_policies: false,
            root_is_policy: false,
            expired: false,
            policies: Vec::new(),
            current_policy: None,
            policy_start_depth: 0,
            in_entity: false,
            in_business_name: false,
            in_access: false,
            in_statement: false,
            in_consequence: false,
            in_purpose: false,
            in_recipient: false,
            in_retention: false,
            current_stmt: None,
            text_buf: String::new(),
        }
    }

    fn select_policy(&self, fragment: Option<&str>) -> Result<&ParsedPolicy, i32> {
        if !self.root_is_policies && !self.root_is_policy {
            return Err(P3P_FORMAT_ERR);
        }
        if self.expired {
            return Err(P3P_EXPIRED);
        }
        if self.policies.is_empty() {
            return Err(P3P_FORMAT_ERR);
        }
        match fragment {
            Some(frag) if !frag.is_empty() => self
                .policies
                .iter()
                .find(|p| p.name == frag)
                .ok_or(P3P_NOT_FOUND),
            _ => Ok(&self.policies[0]),
        }
    }
}

impl XmlSink for PolicyStreamConsumer {
    fn on_start_element(&mut self, name: &str, attrs: &[(String, String)]) -> Result<(), i32> {
        let lname = local_name(name);
        if self.depth == 0 {
            if lname.eq_ignore_ascii_case("POLICIES") {
                self.root_is_policies = true;
            } else if lname.eq_ignore_ascii_case("POLICY") {
                self.root_is_policy = true;
            }
            // select_policy rejects other roots after the parser has checked
            // the entire document for malformed XML.
        }
        if self.root_is_policies && self.depth == 1 && lname.eq_ignore_ascii_case("EXPIRY") {
            if unsafe { evaluate_expiry(attrs, self.base_modified_ft)? } {
                self.expired = true;
            }
        }

        let is_policy_elem = (self.root_is_policy && self.depth == 0)
            || (self.root_is_policies && self.depth == 1 && lname.eq_ignore_ascii_case("POLICY"));
        if is_policy_elem {
            if self.policies.len() >= MAX_POLICIES {
                return Err(P3P_FORMAT_ERR);
            }
            let pname = attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("name"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let discuri = attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("discuri"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let opturi = attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("opturi"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            self.policy_start_depth = self.depth;
            self.current_policy = Some(ParsedPolicy {
                name: pname,
                discuri,
                opturi,
                business_name: String::new(),
                access: Vec::new(),
                statements: Vec::new(),
                serialized_xml: String::new(),
            });
        }

        if let Some(pol) = self.current_policy.as_mut() {
            if pol.serialized_xml.len() < MAX_P3P_DOC_BYTES {
                pol.serialized_xml.push('<');
                pol.serialized_xml.push_str(name);
                for (k, v) in attrs {
                    pol.serialized_xml.push(' ');
                    pol.serialized_xml.push_str(k);
                    pol.serialized_xml.push_str("=\"");
                    pol.serialized_xml.push_str(&escape_xml_attr(v));
                    pol.serialized_xml.push('"');
                }
                pol.serialized_xml.push('>');
            }
            let rel_depth = self.depth.saturating_sub(self.policy_start_depth);
            if rel_depth == 1 {
                if lname.eq_ignore_ascii_case("ENTITY") {
                    self.in_entity = true;
                } else if lname.eq_ignore_ascii_case("ACCESS") {
                    self.in_access = true;
                } else if lname.eq_ignore_ascii_case("STATEMENT") {
                    if pol.statements.len() < MAX_STATEMENTS_PER_POLICY {
                        self.in_statement = true;
                        self.current_stmt = Some(ParsedStatement::default());
                    }
                }
            } else if self.in_entity && lname.eq_ignore_ascii_case("DATA") {
                if attrs.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("ref") && v.eq_ignore_ascii_case("#business.name")
                }) {
                    self.in_business_name = true;
                    self.text_buf.clear();
                }
            } else if self.in_access && rel_depth == 2 {
                pol.access.push(lname.to_ascii_lowercase());
            } else if self.in_statement {
                if rel_depth == 2 {
                    if lname.eq_ignore_ascii_case("CONSEQUENCE") {
                        self.in_consequence = true;
                        self.text_buf.clear();
                    } else if lname.eq_ignore_ascii_case("PURPOSE") {
                        self.in_purpose = true;
                    } else if lname.eq_ignore_ascii_case("RECIPIENT") {
                        self.in_recipient = true;
                    } else if lname.eq_ignore_ascii_case("RETENTION") {
                        self.in_retention = true;
                    }
                } else if rel_depth == 3 {
                    if let Some(stmt) = self.current_stmt.as_mut() {
                        if self.in_purpose {
                            stmt.purposes.push(lname.to_ascii_lowercase());
                        } else if self.in_recipient {
                            stmt.recipients.push(lname.to_ascii_lowercase());
                        } else if self.in_retention {
                            stmt.retentions.push(lname.to_ascii_lowercase());
                        } else if lname.eq_ignore_ascii_case("DATA") {
                            if let Some((_, v)) =
                                attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case("ref"))
                            {
                                stmt.data_refs.push(v.clone());
                            }
                        }
                    }
                }
            }
        }
        self.depth += 1;
        Ok(())
    }

    fn on_text(&mut self, text: &str) -> Result<(), i32> {
        if let Some(pol) = self.current_policy.as_mut() {
            if pol.serialized_xml.len() + text.len() <= MAX_P3P_DOC_BYTES {
                pol.serialized_xml.push_str(&escape_xml_text(text));
            }
            if self.in_business_name || self.in_consequence {
                if self.text_buf.len() + text.len() <= MAX_TOKEN_BYTES {
                    self.text_buf.push_str(text);
                }
            }
        }
        Ok(())
    }

    fn on_end_element(&mut self, name: &str) -> Result<(), i32> {
        self.depth = self.depth.saturating_sub(1);
        let lname = local_name(name);
        if let Some(pol) = self.current_policy.as_mut() {
            if pol.serialized_xml.len() + name.len() + 3 <= MAX_P3P_DOC_BYTES {
                pol.serialized_xml.push_str("</");
                pol.serialized_xml.push_str(name);
                pol.serialized_xml.push('>');
            }
            let rel_depth = self.depth.saturating_sub(self.policy_start_depth);
            if self.in_business_name && lname.eq_ignore_ascii_case("DATA") {
                pol.business_name = self.text_buf.trim().to_string();
                self.text_buf.clear();
                self.in_business_name = false;
            } else if self.in_consequence && lname.eq_ignore_ascii_case("CONSEQUENCE") {
                if let Some(stmt) = self.current_stmt.as_mut() {
                    stmt.consequence = self.text_buf.trim().to_string();
                }
                self.text_buf.clear();
                self.in_consequence = false;
            } else if rel_depth == 2 && self.in_statement {
                if lname.eq_ignore_ascii_case("PURPOSE") {
                    self.in_purpose = false;
                } else if lname.eq_ignore_ascii_case("RECIPIENT") {
                    self.in_recipient = false;
                } else if lname.eq_ignore_ascii_case("RETENTION") {
                    self.in_retention = false;
                }
            } else if rel_depth == 1 {
                if lname.eq_ignore_ascii_case("ENTITY") {
                    self.in_entity = false;
                } else if lname.eq_ignore_ascii_case("ACCESS") {
                    self.in_access = false;
                } else if lname.eq_ignore_ascii_case("STATEMENT") {
                    self.in_statement = false;
                    if let Some(stmt) = self.current_stmt.take() {
                        pol.statements.push(stmt);
                    }
                }
            }
            if self.depth == self.policy_start_depth && lname.eq_ignore_ascii_case("POLICY") {
                if let Some(done) = self.current_policy.take() {
                    self.policies.push(done);
                }
            }
        }
        Ok(())
    }
}

/// Bounded local XSL stylesheet evaluator for P3P policies.
/// Supports `<xsl:stylesheet>` / `<xsl:transform>` with `<xsl:template>`,
/// `<xsl:value-of select="...">`, `<xsl:for-each select="...">`, literal
/// result elements, and text nodes.
struct XslTransformConsumer<'a> {
    policy: &'a ParsedPolicy,
    depth: usize,
    saw_stylesheet: bool,
    template_depth: Option<usize>,
    for_each_depth: Option<usize>,
    for_each_select: String,
    for_each_ops: Vec<XslOp>,
    output: String,
}

#[derive(Clone)]
enum XslOp {
    Start(String, Vec<(String, String)>),
    End(String),
    Text(String),
    ValueOf(String),
}

impl<'a> XslTransformConsumer<'a> {
    fn new(policy: &'a ParsedPolicy) -> Self {
        Self {
            policy,
            depth: 0,
            saw_stylesheet: false,
            template_depth: None,
            for_each_depth: None,
            for_each_select: String::new(),
            for_each_ops: Vec::new(),
            output: String::new(),
        }
    }

    fn eval_select(&self, expr: &str, stmt: Option<&ParsedStatement>) -> String {
        let e = expr.trim();
        match e {
            "@name" | "POLICY/@name" | "//POLICY/@name" => self.policy.name.clone(),
            "@discuri" | "POLICY/@discuri" | "//POLICY/@discuri" => self.policy.discuri.clone(),
            "@opturi" | "POLICY/@opturi" | "//POLICY/@opturi" => self.policy.opturi.clone(),
            "ENTITY/DATA-GROUP/DATA[@ref='#business.name']"
            | "//DATA[@ref='#business.name']"
            | "business.name" => self.policy.business_name.clone(),
            "ACCESS" | "//ACCESS" => self.policy.access.join(", "),
            "CONSEQUENCE" => stmt.map(|s| s.consequence.clone()).unwrap_or_else(|| {
                self.policy
                    .statements
                    .first()
                    .map(|s| s.consequence.clone())
                    .unwrap_or_default()
            }),
            "PURPOSE" => stmt
                .map(|s| s.purposes.join(", "))
                .unwrap_or_default(),
            "RECIPIENT" => stmt
                .map(|s| s.recipients.join(", "))
                .unwrap_or_default(),
            "RETENTION" => stmt
                .map(|s| s.retentions.join(", "))
                .unwrap_or_default(),
            "DATA-GROUP" => stmt
                .map(|s| s.data_refs.join(", "))
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn append_out(&mut self, s: &str) -> Result<(), i32> {
        if self.output.len() + s.len() > MAX_XSL_OUTPUT_BYTES {
            return Err(P3P_FAILED);
        }
        self.output.push_str(s);
        Ok(())
    }

    fn emit_op(&mut self, op: &XslOp, stmt: Option<&ParsedStatement>) -> Result<(), i32> {
        match op {
            XslOp::Start(name, attrs) => {
                self.append_out("<")?;
                self.append_out(name)?;
                for (k, v) in attrs {
                    self.append_out(" ")?;
                    self.append_out(k)?;
                    self.append_out("=\"")?;
                    self.append_out(&escape_xml_attr(v))?;
                    self.append_out("\"")?;
                }
                self.append_out(">")
            }
            XslOp::End(name) => {
                self.append_out("</")?;
                self.append_out(name)?;
                self.append_out(">")
            }
            XslOp::Text(t) => self.append_out(&escape_xml_text(t)),
            XslOp::ValueOf(sel) => {
                let val = self.eval_select(sel, stmt);
                self.append_out(&escape_xml_text(&val))
            }
        }
    }
}

impl<'a> XmlSink for XslTransformConsumer<'a> {
    fn on_start_element(&mut self, name: &str, attrs: &[(String, String)]) -> Result<(), i32> {
        let lname = local_name(name);
        let is_xsl = name.starts_with("xsl:") || self.depth == 0;
        if self.depth == 0 {
            if !lname.eq_ignore_ascii_case("stylesheet") && !lname.eq_ignore_ascii_case("transform")
            {
                return Err(P3P_FORMAT_ERR);
            }
            self.saw_stylesheet = true;
            self.depth += 1;
            return Ok(());
        }
        if self.template_depth.is_none() {
            if is_xsl && lname.eq_ignore_ascii_case("template") {
                self.template_depth = Some(self.depth);
            }
            self.depth += 1;
            return Ok(());
        }
        if is_xsl && lname.eq_ignore_ascii_case("for-each") && self.for_each_depth.is_none() {
            let sel = attrs
                .iter()
                .find(|(k, _)| k == "select")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            self.for_each_depth = Some(self.depth);
            self.for_each_select = sel;
            self.for_each_ops.clear();
        } else if is_xsl && lname.eq_ignore_ascii_case("value-of") {
            let sel = attrs
                .iter()
                .find(|(k, _)| k == "select")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let op = XslOp::ValueOf(sel);
            if self.for_each_depth.is_some() {
                self.for_each_ops.push(op);
            } else {
                self.emit_op(&op, None)?;
            }
        } else if !is_xsl {
            let op = XslOp::Start(name.to_string(), attrs.to_vec());
            if self.for_each_depth.is_some() {
                self.for_each_ops.push(op);
            } else {
                self.emit_op(&op, None)?;
            }
        }
        self.depth += 1;
        Ok(())
    }

    fn on_text(&mut self, text: &str) -> Result<(), i32> {
        if self.template_depth.is_none() {
            return Ok(());
        }
        let op = XslOp::Text(text.to_string());
        if self.for_each_depth.is_some() {
            self.for_each_ops.push(op);
        } else {
            self.emit_op(&op, None)?;
        }
        Ok(())
    }

    fn on_end_element(&mut self, name: &str) -> Result<(), i32> {
        self.depth = self.depth.saturating_sub(1);
        let is_xsl = name.starts_with("xsl:");
        if self.for_each_depth == Some(self.depth) {
            self.for_each_depth = None;
            let ops = std::mem::take(&mut self.for_each_ops);
            if self.for_each_select.contains("STATEMENT") {
                let stmts = self.policy.statements.clone();
                for stmt in &stmts {
                    for op in &ops {
                        self.emit_op(op, Some(stmt))?;
                    }
                }
            }
            self.for_each_select.clear();
        } else if self.template_depth == Some(self.depth) {
            self.template_depth = None;
        } else if self.template_depth.is_some() && !is_xsl {
            let op = XslOp::End(name.to_string());
            if self.for_each_depth.is_some() {
                self.for_each_ops.push(op);
            } else {
                self.emit_op(&op, None)?;
            }
        }
        Ok(())
    }
}

unsafe fn parse_stream<S: XmlSink>(stream: &mut LocalDocStream, sink: &mut S) -> Result<(), i32> {
    let mut parser = XmlStreamParser::new();
    let mut chunk = [0u8; STREAM_CHUNK_BYTES];
    loop {
        let n = stream.read_chunk(&mut chunk)?;
        if n == 0 {
            break;
        }
        parser.feed(&chunk[..n], sink)?;
    }
    parser.finish(sink)
}

unsafe fn write_all_to_handle(handle: HANDLE, data: &[u8]) -> Result<(), i32> {
    let mut offset = 0usize;
    while offset < data.len() {
        let slice = &data[offset..(offset + STREAM_CHUNK_BYTES).min(data.len())];
        let mut written: u32 = 0;
        if WriteFile(
            handle,
            slice.as_ptr().cast(),
            slice.len() as u32,
            &mut written,
            null_mut(),
        ) == FALSE
            || written == 0
        {
            return Err(P3P_FAILED);
        }
        offset += written as usize;
    }
    Ok(())
}

// ============================================================================
// Core execution logic for #120..#123
// ============================================================================

struct ResourceNode {
    location: ParsedUrl,
    verb: String,
    header_ref: Option<String>,
    link_ref: Option<String>,
}

unsafe fn read_resource_chain(start: *const P3PResource) -> Result<Vec<ResourceNode>, i32> {
    let mut nodes = Vec::new();
    let mut visited = HashSet::new();
    let mut cur = start;
    while !cur.is_null() {
        if nodes.len() >= MAX_CONTAINER_DEPTH || !visited.insert(cur as usize) {
            return Err(P3P_ERROR);
        }
        if inaccessible(cur as usize, size_of::<P3PResource>(), false).is_some() {
            return Err(P3P_ERROR);
        }
        let raw = cur.read_unaligned();
        let loc_str = read_guest_cstr_bounded(raw.psz_location, URL_LIMIT)?;
        let location = ParsedUrl::parse(&loc_str).ok_or(P3P_FORMAT_ERR)?;
        let verb = match read_guest_opt_cstr(raw.psz_verb.cast_const(), MAX_VERB_BYTES)? {
            Some(v) if !v.trim().is_empty() => {
                let t = v.trim();
                if !t.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(P3P_FORMAT_ERR);
                }
                t.to_string()
            }
            _ => "GET".to_string(),
        };
        let header_ref = read_guest_opt_cstr(raw.psz_p3p_header_ref, MAX_HEADER_BYTES)?
            .and_then(|s| extract_header_policyref(&s));
        let link_ref = read_guest_opt_cstr(raw.psz_link_tag_ref, URL_LIMIT)?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        nodes.push(ResourceNode {
            location,
            verb,
            header_ref,
            link_ref,
        });
        cur = raw.p_container;
    }
    if nodes.is_empty() {
        return Err(P3P_ERROR);
    }
    Ok(nodes)
}

unsafe fn map_resource_core(nodes: &[ResourceNode]) -> Result<String, i32> {
    let target = &nodes[0];
    let mut last_error: Option<i32> = None;

    for node in nodes {
        let mut candidates: Vec<(String, bool)> = Vec::new();
        if let Some(ref href) = node.header_ref {
            let resolved = resolve_relative_url(&node.location, href).ok_or(P3P_FORMAT_ERR)?;
            candidates.push((resolved, true));
        }
        if let Some(ref lref) = node.link_ref {
            let resolved = resolve_relative_url(&node.location, lref).ok_or(P3P_FORMAT_ERR)?;
            candidates.push((resolved, true));
        }
        if let Some(wk) = node.location.well_known_prf() {
            if !candidates.iter().any(|(u, _)| u == &wk) {
                candidates.push((wk, false));
            }
        }

        for (cand_str, is_explicit) in candidates {
            let Some(cand_url) = ParsedUrl::parse(&cand_str) else {
                if is_explicit {
                    return Err(P3P_FORMAT_ERR);
                }
                continue;
            };
            let mut stream = match LocalDocStream::open(&cand_url) {
                Ok(s) => s,
                Err(P3P_EXPIRED) => {
                    if is_explicit {
                        return Err(P3P_EXPIRED);
                    }
                    last_error.get_or_insert(P3P_EXPIRED);
                    continue;
                }
                Err(P3P_NOT_FOUND) => {
                    if is_explicit {
                        last_error.get_or_insert(P3P_NOT_FOUND);
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut consumer = PrfStreamConsumer::new(stream.modified_filetime());
            parse_stream(&mut stream, &mut consumer)?;
            match consumer.evaluate(&target.location, &target.verb, &cand_url) {
                Ok(policy_url) => return Ok(policy_url),
                Err(P3P_NO_POLICY) => {
                    last_error = Some(P3P_NO_POLICY);
                }
                Err(e) => return Err(e),
            }
        }
    }

    Err(last_error.unwrap_or(P3P_NO_POLICY))
}

unsafe fn get_policy_core(
    policy_url: &ParsedUrl,
    destination: HANDLE,
    xsl_input: Option<&str>,
) -> i32 {
    let mut stream = match LocalDocStream::open(policy_url) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let mut consumer = PolicyStreamConsumer::new(stream.modified_filetime());
    if let Err(code) = parse_stream(&mut stream, &mut consumer) {
        return code;
    }
    let selected = match consumer.select_policy(policy_url.fragment.as_deref()) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let output_bytes: Vec<u8> = if let Some(xsl_raw) = xsl_input {
        let trimmed = xsl_raw.trim();
        if trimmed.is_empty() {
            return P3P_FORMAT_ERR;
        }
        let mut xsl_consumer = XslTransformConsumer::new(selected);
        if let Some(xsl_url) = ParsedUrl::parse(trimmed) {
            let mut xsl_stream = match LocalDocStream::open(&xsl_url) {
                Ok(s) => s,
                Err(code) => return code,
            };
            if let Err(code) = parse_stream(&mut xsl_stream, &mut xsl_consumer) {
                return code;
            }
        } else {
            let mut parser = XmlStreamParser::new();
            if let Err(code) = parser.feed(trimmed.as_bytes(), &mut xsl_consumer) {
                return code;
            }
            if let Err(code) = parser.finish(&mut xsl_consumer) {
                return code;
            }
        }
        if !xsl_consumer.saw_stylesheet {
            return P3P_FORMAT_ERR;
        }
        xsl_consumer.output.into_bytes()
    } else {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{}",
            selected.serialized_xml
        )
        .into_bytes()
    };

    match write_all_to_handle(destination, &output_bytes) {
        Ok(()) => P3P_SUCCESS,
        Err(code) => code,
    }
}

// ============================================================================
// Ordinal-only (-noname) Win64 entry points (#120..#123)
// ============================================================================

/// Ordinal `#120` (`-noname`): `MapResourceToPolicy`.
///
/// Maps a `P3PResource` (and optional `pContainer` chain) to a P3P policy URL
/// by streaming and evaluating guest-local W3C P3P 1.0 Policy Reference XML.
#[inline(never)]
pub(in crate::misc::wininet) unsafe extern "win64" fn map_resource_to_policy(
    resource: *const P3PResource,
    policy: LPSTR,
    size: u32,
    signal: *mut P3PSignal,
) -> i32 {
    let _saved = SavedLastError::capture();
    let cap = size as usize;
    if resource.is_null() || policy.is_null() || cap == 0 {
        return P3P_ERROR;
    }
    let probe_len = cap.min(MAX_OUTPUT_PROBE_BYTES);
    if inaccessible(policy as usize, probe_len, true).is_some() {
        return P3P_ERROR;
    }
    let sig = match validate_signal(signal) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let nodes = match read_resource_chain(resource) {
        Ok(n) => n,
        Err(code) => return code,
    };
    let final_status = match map_resource_core(&nodes) {
        Ok(url) => match write_guest_cstr(policy, cap, &url) {
            Ok(()) => P3P_SUCCESS,
            Err(code) => code,
        },
        Err(code) => {
            // Clear first byte so callers checking `pszPolicy[0]` (as in
            // retail `shdocvw.dll`) never observe uninitialized buffer contents.
            policy.write_unaligned(0);
            code
        }
    };
    finish_with_signal(sig, final_status)
}

/// Ordinal `#121` (`-noname`): `GetP3PPolicy`.
///
/// Streams and validates a guest-local W3C P3P 1.0 policy XML document
/// (supporting `#fragment` policy selection and optional local XSL transform)
/// and writes the resulting document to the Win32 file `HANDLE` `destination`.
#[inline(never)]
pub(in crate::misc::wininet) unsafe extern "win64" fn get_p3p_policy(
    policy_url: LPCSTR,
    destination: HANDLE,
    xsl_transform: *const u16,
    signal: *mut P3PSignal,
) -> i32 {
    let _saved = SavedLastError::capture();
    if policy_url.is_null()
        || destination.is_null()
        || destination == INVALID_HANDLE_VALUE
        || get_file(destination).is_none()
    {
        return P3P_ERROR;
    }
    let sig = match validate_signal(signal) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let url_str = match read_guest_cstr_bounded(policy_url, URL_LIMIT) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let Some(parsed_url) = ParsedUrl::parse(&url_str) else {
        return P3P_FORMAT_ERR;
    };
    let xsl = match read_guest_opt_wstr(xsl_transform, MAX_XSL_CHARS) {
        Ok(x) => x,
        Err(code) => return code,
    };
    let final_status = get_policy_core(&parsed_url, destination, xsl.as_deref());
    finish_with_signal(sig, final_status)
}

/// Ordinal `#122` (`-noname`): `FreeP3PObject`.
///
/// Releases a `P3PHANDLE` previously returned via `P3PSignal::hRequest`.
#[inline(never)]
pub(in crate::misc::wininet) unsafe extern "win64" fn free_p3p_object(
    object: *mut c_void,
) -> i32 {
    let mut table = defer_lock(&P3P_TABLE);
    if table.remove(object) {
        P3P_SUCCESS
    } else {
        P3P_ERROR
    }
}

/// Ordinal `#123` (`-noname`): `GetP3PRequestStatus`.
///
/// Queries the `P3PStatus` of a live `P3PHANDLE` returned via
/// `P3PSignal::hRequest`.
#[inline(never)]
pub(in crate::misc::wininet) unsafe extern "win64" fn get_p3p_request_status(
    object: *mut c_void,
) -> i32 {
    let table = defer_lock(&P3P_TABLE);
    table.status(object).unwrap_or(P3P_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::SetFilePointerEx;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use crate::misc::wininet::{CommitUrlCacheEntryA, CreateUrlCacheEntryA, DeleteUrlCacheEntryA};
    use std::ptr::null;
    use std::sync::atomic::{AtomicU64, Ordering};

    const NORMAL_CACHE_ENTRY: u32 = 0x0000_0001;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const FILE_BEGIN: u32 = 0;

    static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TestFixture {
        cache_root: std::path::PathBuf,
        work_root: std::path::PathBuf,
        work_guest: String,
        _cache_mount: crate::path::tests::ScopedMountGuard,
        _work_mount: crate::path::tests::ScopedMountGuard,
    }

    impl TestFixture {
        fn new(tag: &str) -> Self {
            let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "wininet-inet132-{tag}-{}-{seq}-{nonce}",
                std::process::id()
            ));
            let cache_root = base.join("cache");
            let work_root = base.join("work");
            std::fs::create_dir_all(&cache_root).unwrap();
            std::fs::create_dir_all(&work_root).unwrap();
            let cache_guest = super::super::cache_files::directory(0x20).unwrap();
            let work_guest = format!(r"C:\inet132_{tag}_{seq}");
            let _cache_mount = crate::path::tests::scoped_mount_for_test(&cache_guest, &cache_root);
            let _work_mount = crate::path::tests::scoped_mount_for_test(&work_guest, &work_root);
            Self {
                cache_root,
                work_root,
                work_guest,
                _cache_mount,
                _work_mount,
            }
        }

        fn make_rw_file(&self, leaf: &str) -> HANDLE {
            let full = format!(r"{}\{leaf}", self.work_guest);
            let wide = strings::to_wide_z(&full);
            unsafe {
                let h = CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                );
                assert_ne!(h, INVALID_HANDLE_VALUE);
                h
            }
        }

        fn write_work_file(&self, leaf: &str, body: &[u8]) -> String {
            let h = self.make_rw_file(leaf);
            unsafe {
                assert!(write_all_to_handle(h, body).is_ok());
                assert_eq!(CloseHandle(h), TRUE);
            }
            let slash_guest = self.work_guest.replace('\\', "/");
            format!("file:///{slash_guest}/{leaf}")
        }
    }

    impl Drop for TestFixture {
        fn drop(&mut self) {
            if let Some(parent) = self.cache_root.parent() {
                let _ = std::fs::remove_dir_all(parent);
            } else {
                let _ = std::fs::remove_dir_all(&self.cache_root);
                let _ = std::fs::remove_dir_all(&self.work_root);
            }
        }
    }

    fn cache_put(url: &str, body: &[u8], expires: FILETIME) {
        unsafe {
            let mut url_z = url.as_bytes().to_vec();
            url_z.push(0);
            let mut path_buf = [0u8; 260];
            assert_eq!(
                CreateUrlCacheEntryA(
                    url_z.as_ptr(),
                    body.len() as u32,
                    null(),
                    path_buf.as_mut_ptr(),
                    0
                ),
                TRUE
            );
            let win_path = strings::read_ansi_z(path_buf.as_ptr(), 260);
            let wide_path = strings::to_wide_z(&win_path);
            let h = CreateFileW(
                wide_path.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert!(write_all_to_handle(h, body).is_ok());
            assert_eq!(CloseHandle(h), TRUE);
            let modified = FILETIME::from_u64(now_filetime());
            assert_eq!(
                CommitUrlCacheEntryA(
                    url_z.as_ptr(),
                    path_buf.as_ptr(),
                    expires,
                    modified,
                    NORMAL_CACHE_ENTRY,
                    null_mut(),
                    0,
                    null(),
                    null(),
                ),
                TRUE
            );
        }
    }

    fn cache_del(url: &str) {
        unsafe {
            let mut url_z = url.as_bytes().to_vec();
            url_z.push(0);
            let _ = DeleteUrlCacheEntryA(url_z.as_ptr());
        }
    }

    fn read_handle_all(h: HANDLE) -> String {
        unsafe {
            assert_eq!(SetFilePointerEx(h, 0, null_mut(), FILE_BEGIN), TRUE);
            let mut out = Vec::new();
            let mut buf = [0u8; 512];
            loop {
                let mut n: u32 = 0;
                assert_eq!(
                    ReadFile(
                        h,
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        &mut n,
                        null_mut()
                    ),
                    TRUE
                );
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n as usize]);
            }
            String::from_utf8(out).unwrap()
        }
    }

    #[test]
    fn streaming_xml_parser_handles_one_byte_chunks_and_utf16_bom() {
        let xml = concat!(
            "<?xml version=\"1.0\"?>\n",
            "<!-- comment with - dash -->\n",
            "<META xmlns=\"http://www.w3.org/2002/01/P3Pv1\">\n",
            "  <POLICY-REFERENCES>\n",
            "    <POLICY-REF about=\"/p3p/main.xml#a&amp;b\">\n",
            "      <INCLUDE><![CDATA[/shop/*]]></INCLUDE>\n",
            "      <EXCLUDE>/shop/admin/*</EXCLUDE>\n",
            "      <METHOD>GET</METHOD>\n",
            "    </POLICY-REF>\n",
            "  </POLICY-REFERENCES>\n",
            "</META>"
        );
        let prf_url = ParsedUrl::parse("https://unit.invalid/w3c/p3p.xml").unwrap();
        let ok_res = ParsedUrl::parse("https://unit.invalid/shop/cart?id=1").unwrap();
        let ex_res = ParsedUrl::parse("https://unit.invalid/shop/admin/panel").unwrap();

        // Feed 1 byte at a time (UTF-8 + BOM) to prove genuine streaming state machine.
        let mut utf8_bom = vec![0xEFu8, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(xml.as_bytes());
        let mut parser = XmlStreamParser::new();
        let mut consumer = PrfStreamConsumer::new(0);
        for b in utf8_bom.chunks(1) {
            parser.feed(b, &mut consumer).unwrap();
        }
        parser.finish(&mut consumer).unwrap();
        assert_eq!(
            consumer.evaluate(&ok_res, "GET", &prf_url).unwrap(),
            "https://unit.invalid/p3p/main.xml#a&b"
        );

        // Feed 1 byte at a time as UTF-16LE with BOM.
        let mut utf16 = vec![0xFFu8, 0xFE];
        for u in xml.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        let mut parser16 = XmlStreamParser::new();
        let mut consumer16 = PrfStreamConsumer::new(0);
        for b in utf16.chunks(1) {
            parser16.feed(b, &mut consumer16).unwrap();
        }
        parser16.finish(&mut consumer16).unwrap();
        assert_eq!(
            consumer16.evaluate(&ex_res, "GET", &prf_url),
            Err(P3P_NO_POLICY)
        );

        // Malformed XML (mismatched tag) -> P3P_XML_ERROR.
        let mut bad_parser = XmlStreamParser::new();
        let mut bad_consumer = PrfStreamConsumer::new(0);
        let bad = b"<META><POLICY-REFERENCES></META>";
        let res = bad_parser
            .feed(bad, &mut bad_consumer)
            .and_then(|_| bad_parser.finish(&mut bad_consumer));
        assert_eq!(res, Err(P3P_XML_ERROR));
    }

    #[test]
    fn wildcard_and_relative_url_resolution() {
        assert!(p3p_wildcard_match("/a/*/c*", "/a/bbb/cdef"));
        assert!(p3p_wildcard_match("*", "/anything/at/all"));
        assert!(!p3p_wildcard_match("/a/*/c", "/a/bbb/d"));
        let base = ParsedUrl::parse("http://site.invalid/dir/sub/p3p.xml").unwrap();
        assert_eq!(
            resolve_relative_url(&base, "../policy.xml#default").as_deref(),
            Some("http://site.invalid/dir/policy.xml#default")
        );
        assert_eq!(
            extract_header_policyref("P3P: policyref=\"/w3c/custom.xml\", CP=\"NOI DSP\"")
                .as_deref(),
            Some("/w3c/custom.xml")
        );
        assert_eq!(extract_header_policyref("CP=\"NOI DSP\""), None);
    }

    #[test]
    fn map_resource_get_policy_status_and_free_roundtrip() {
        let fixture = TestFixture::new("rt");
        let prf_url = "http://p3p-unit.invalid/w3c/p3p.xml";
        let pol_url = "http://p3p-unit.invalid/p3p/policies.xml";
        let prf_xml = br#"<?xml version="1.0"?>
<META xmlns="http://www.w3.org/2002/01/P3Pv1">
  <POLICY-REFERENCES>
    <EXPIRY max-age="86400"/>
    <POLICY-REF about="/p3p/policies.xml#checkout">
      <INCLUDE>/checkout/*</INCLUDE>
      <EXCLUDE>/checkout/internal/*</EXCLUDE>
      <METHOD>POST</METHOD>
    </POLICY-REF>
    <POLICY-REF about="/p3p/policies.xml#general">
      <INCLUDE>/*</INCLUDE>
    </POLICY-REF>
  </POLICY-REFERENCES>
</META>"#;
        let pol_xml = br##"<?xml version="1.0"?>
<POLICIES xmlns="http://www.w3.org/2002/01/P3Pv1">
  <POLICY name="general" discuri="http://p3p-unit.invalid/privacy.html">
    <ENTITY><DATA-GROUP><DATA ref="#business.name">Unit Corp</DATA></DATA-GROUP></ENTITY>
    <ACCESS><nonident/></ACCESS>
    <STATEMENT>
      <CONSEQUENCE>General browsing</CONSEQUENCE>
      <PURPOSE><current/></PURPOSE>
      <RECIPIENT><ours/></RECIPIENT>
      <RETENTION><no-retention/></RETENTION>
    </STATEMENT>
  </POLICY>
  <POLICY name="checkout" discuri="http://p3p-unit.invalid/checkout-privacy.html">
    <ENTITY><DATA-GROUP><DATA ref="#business.name">Unit Checkout</DATA></DATA-GROUP></ENTITY>
    <ACCESS><contact-and-other/></ACCESS>
    <STATEMENT>
      <CONSEQUENCE>Order fulfillment</CONSEQUENCE>
      <PURPOSE><current/><admin/></PURPOSE>
      <RECIPIENT><ours/></RECIPIENT>
      <RETENTION><stated-purpose/></RETENTION>
    </STATEMENT>
  </POLICY>
</POLICIES>"##;

        cache_put(prf_url, prf_xml, FILETIME::default());
        cache_put(pol_url, pol_xml, FILETIME::default());

        unsafe {
            // 1. Synchronous MapResourceToPolicy (POST /checkout/pay -> #checkout).
            let loc = b"http://p3p-unit.invalid/checkout/pay\0";
            let verb = b"POST\0";
            let res = P3PResource {
                psz_location: loc.as_ptr(),
                psz_verb: verb.as_ptr().cast_mut(),
                psz_p3p_header_ref: null(),
                psz_link_tag_ref: null(),
                p_container: null(),
            };
            let mut out = [0xAAu8; 256];
            teb::set_last_error(0x1320);
            let status = map_resource_to_policy(&res, out.as_mut_ptr().add(1), 254, null_mut());
            assert_eq!(status, P3P_SUCCESS);
            assert_eq!(teb::last_error(), 0x1320);
            assert_eq!(out[0], 0xAA);
            assert_eq!(
                strings::read_ansi_z(out.as_ptr().add(1), 254),
                "http://p3p-unit.invalid/p3p/policies.xml#checkout"
            );

            // 2. Async signal MapResourceToPolicy + event + status + free + double-free.
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            let mut sig = P3PSignal {
                hwnd: null_mut(),
                message: 0,
                _pad: 0,
                h_event: ev,
                p_context: 0x1234usize as *mut c_void,
                h_request: null_mut(),
            };
            let loc_ex = b"http://p3p-unit.invalid/checkout/internal/dbg\0";
            let res_ex = P3PResource {
                psz_location: loc_ex.as_ptr(),
                psz_verb: verb.as_ptr().cast_mut(),
                psz_p3p_header_ref: null(),
                psz_link_tag_ref: null(),
                p_container: null(),
            };
            let mut out2 = [0u8; 256];
            assert_eq!(
                map_resource_to_policy(&res_ex, out2.as_mut_ptr(), 256, &mut sig),
                P3P_IN_PROGRESS
            );
            assert!(!sig.h_request.is_null());
            assert_eq!(WaitForSingleObject(ev, 100), 0);
            assert_eq!(get_p3p_request_status(sig.h_request), P3P_SUCCESS);
            assert_eq!(
                strings::read_ansi_z(out2.as_ptr(), 256),
                "http://p3p-unit.invalid/p3p/policies.xml#general"
            );
            assert_eq!(free_p3p_object(sig.h_request), P3P_SUCCESS);
            assert_eq!(get_p3p_request_status(sig.h_request), P3P_ERROR);
            assert_eq!(free_p3p_object(sig.h_request), P3P_ERROR);

            // 3. GetP3PPolicy with #checkout fragment selection (raw XML).
            let h_file = fixture.make_rw_file("raw.xml");
            let mut sig2 = P3PSignal {
                hwnd: null_mut(),
                message: 0,
                _pad: 0,
                h_event: ev,
                p_context: null_mut(),
                h_request: null_mut(),
            };
            let pol_frag = b"http://p3p-unit.invalid/p3p/policies.xml#checkout\0";
            assert_eq!(
                get_p3p_policy(pol_frag.as_ptr(), h_file, null(), &mut sig2),
                P3P_IN_PROGRESS
            );
            assert_eq!(get_p3p_request_status(sig2.h_request), P3P_SUCCESS);
            assert_eq!(free_p3p_object(sig2.h_request), P3P_SUCCESS);
            let xml_written = read_handle_all(h_file);
            assert!(xml_written.contains("name=\"checkout\""));
            assert!(xml_written.contains("Order fulfillment"));
            assert!(!xml_written.contains("General browsing"));
            assert_eq!(CloseHandle(h_file), TRUE);

            // 4. GetP3PPolicy with local XSL transform.
            let h_xsl = fixture.make_rw_file("xsl.out");
            let xsl = strings::to_wide_z(
                "<xsl:stylesheet version=\"1.0\"><xsl:template match=\"/\">\
                 <summary><org><xsl:value-of select=\"//DATA[@ref='#business.name']\"/></org>\
                 <xsl:for-each select=\"//STATEMENT\"><item><xsl:value-of select=\"CONSEQUENCE\"/>:\
                 <xsl:value-of select=\"PURPOSE\"/></item></xsl:for-each></summary>\
                 </xsl:template></xsl:stylesheet>",
            );
            assert_eq!(
                get_p3p_policy(pol_frag.as_ptr(), h_xsl, xsl.as_ptr(), null_mut()),
                P3P_SUCCESS
            );
            let xsl_out = read_handle_all(h_xsl);
            assert_eq!(
                xsl_out,
                "<summary><org>Unit Checkout</org><item>Order fulfillment:current, admin</item></summary>"
            );
            assert_eq!(CloseHandle(h_xsl), TRUE);

            // 5. Guest-VFS file:// PRF + pContainer fallback.
            let vfs_prf_url = fixture.write_work_file(
                "container_prf.xml",
                br#"<META><POLICY-REFERENCES><POLICY-REF about="http://p3p-unit.invalid/p3p/policies.xml#general"><INCLUDE>/*</INCLUDE></POLICY-REF></POLICY-REFERENCES></META>"#,
            );
            let mut vfs_prf_z = vfs_prf_url.into_bytes();
            vfs_prf_z.push(0);
            let parent_loc = b"http://parent.invalid/index.html\0";
            let child_loc = b"http://child-no-prf.invalid/widget.js\0";
            let parent_res = P3PResource {
                psz_location: parent_loc.as_ptr(),
                psz_verb: null_mut(),
                psz_p3p_header_ref: null(),
                psz_link_tag_ref: vfs_prf_z.as_ptr(),
                p_container: null(),
            };
            let child_res = P3PResource {
                psz_location: child_loc.as_ptr(),
                psz_verb: null_mut(),
                psz_p3p_header_ref: null(),
                psz_link_tag_ref: null(),
                p_container: &parent_res,
            };
            let mut out3 = [0u8; 256];
            assert_eq!(
                map_resource_to_policy(&child_res, out3.as_mut_ptr(), 256, null_mut()),
                P3P_SUCCESS
            );
            assert_eq!(
                strings::read_ansi_z(out3.as_ptr(), 256),
                "http://p3p-unit.invalid/p3p/policies.xml#general"
            );
            assert_eq!(CloseHandle(ev), TRUE);

            // 6. Negative cases: null/invalid args, missing fragment, container cycle.
            assert_eq!(
                map_resource_to_policy(null(), out.as_mut_ptr(), 64, null_mut()),
                P3P_ERROR
            );
            assert_eq!(
                map_resource_to_policy(&res, null_mut(), 64, null_mut()),
                P3P_ERROR
            );
            assert_eq!(
                map_resource_to_policy(&res, out.as_mut_ptr(), 0, null_mut()),
                P3P_ERROR
            );
            assert_eq!(
                get_p3p_policy(null(), INVALID_HANDLE_VALUE, null(), null_mut()),
                P3P_ERROR
            );
            assert_eq!(free_p3p_object(null_mut()), P3P_ERROR);
            assert_eq!(get_p3p_request_status(null_mut()), P3P_ERROR);

            let mut cyc = P3PResource {
                psz_location: loc.as_ptr(),
                psz_verb: null_mut(),
                psz_p3p_header_ref: null(),
                psz_link_tag_ref: null(),
                p_container: null(),
            };
            cyc.p_container = &cyc as *const P3PResource;
            assert_eq!(
                map_resource_to_policy(&cyc, out.as_mut_ptr(), 256, null_mut()),
                P3P_ERROR
            );
        }

        cache_del(prf_url);
        cache_del(pol_url);
    }

    #[test]
    fn expired_prf_reports_p3p_expired() {
        let _fixture = TestFixture::new("exp");
        let prf_url = "http://p3p-expired.invalid/w3c/p3p.xml";
        let prf_xml = br#"<META><POLICY-REFERENCES><EXPIRY max-age="0"/><POLICY-REF about="/p.xml"><INCLUDE>/*</INCLUDE></POLICY-REF></POLICY-REFERENCES></META>"#;
        cache_put(prf_url, prf_xml, FILETIME::default());
        unsafe {
            let loc = b"http://p3p-expired.invalid/index.html\0";
            let res = P3PResource {
                psz_location: loc.as_ptr(),
                psz_verb: null_mut(),
                psz_p3p_header_ref: null(),
                psz_link_tag_ref: null(),
                p_container: null(),
            };
            let mut out = [0x55u8; 128];
            assert_eq!(
                map_resource_to_policy(&res, out.as_mut_ptr(), 128, null_mut()),
                P3P_EXPIRED
            );
            assert_eq!(out[0], 0);
        }
        cache_del(prf_url);
    }
}
