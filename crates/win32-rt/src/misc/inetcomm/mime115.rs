//! Historical `inetcomm.dll` `MimeEdit*` and `HrAthGetFileName*` exports.
//!
//! Static ABI, flag, vtable, and error-code evidence verified via read-only
//! `xcrun llvm-objdump -p -d --no-show-raw-insn` against the SHA-256 verified
//! retail Windows 10 x64 `inetcomm.dll` (`ImageBase = 0x180000000`) and its
//! matched Microsoft PDB (`inetcomm.pdb`), corroborated with official Windows
//! SDK / Wine 12 `include/mimeole.idl` (`MimeEdit*` C declarations, historical
//! Outlook Express 5/6 XP/Server 2003 ABI), `include/mshtml.idl`
//! (`IHTMLDocument2`, `IHTMLElement`, `IHTMLBodyElement`, `IHTMLStyle`,
//! `IHTMLElementCollection`), and `include/commdlg.h` (`OPENFILENAMEA/W`):
//!
//! # Implemented exports (7)
//! 1. `HrAthGetFileName` (ord #28, RVA `0x8cc60`) — `OPENFILENAMEA` wrapper
//!    setting `OFN_NOCHANGEDIR` (`0x8`), seeding null `lpstrInitialDir` from
//!    the shared `LAST_OPEN_DIR` (`0x1800fac50`, refreshed via
//!    `CSIDL_PERSONAL` if absent), dispatching `GetOpenFileNameA` (`fOpen != 0`)
//!    or `GetSaveFileNameA` (`fOpen == 0`), updating `LAST_OPEN_DIR` via
//!    `PathIsDirectoryW` + `PathRemoveFileSpecW` on acceptance, returning
//!    `S_OK` on accept or `E_FAIL` on cancel/failure.
//! 2. `HrAthGetFileNameW` (ord #29, RVA `0x8cd90`) — Unicode `OPENFILENAMEW`
//!    counterpart of `HrAthGetFileName`.
//! 3. `MimeEditDocumentFromStream` (ord #43, RVA `0x624f0`, helper
//!    `HrCreateSyncTridentFromStream` `0x707c0`) — rewinds and reads an HTML
//!    `IStream`, parses document structure (title, `<base>`, `<body>`
//!    background/style/innerHTML/innerText, `<style>` body background-image,
//!    `<img>`, `<bgsound>`, `<embed>`), and returns a COM HTML document
//!    implementing `IHTMLDocument2`, `IHTMLDocument`, `IDispatch`,
//!    `IPersistStreamInit`, `IPersist`, and `IUnknown` (with `IHTMLElement`,
//!    `IHTMLBodyElement`, `IHTMLStyle`, and `IHTMLElementCollection`).
//! 4. `MimeEditGetBackgroundImageUrl` (ord #44, RVA `0x62510`, helper
//!    `GetBackgroundImage` `0x7019c`, `CBGImage::Init_CBGImage` `0x81b6c`,
//!    `UnWrapStyleSheetUrl` `0x715b8`) — QIs `IID_IHTMLDocument2`, extracts
//!    the document body background image from `IHTMLBodyElement::get_background`
//!    (slot 8), `IHTMLElement::get_style` (slot 16) ->
//!    `IHTMLStyle::get_backgroundImage` (slot 26, CSS `url(...)` unwrapped,
//!    `"none"` ignored), `getAttribute("background")`, stylesheet rule, or
//!    HTML fallback, resolves relative URLs against `<base href>` / document
//!    URL via `UrlCombineW`, returns `BSTR` (`S_OK`) or `E_FAIL` when absent.
//! 5. `MimeEditCreateMimeDocument` (ord #42, RVA `0x623d0`, helpers
//!    `SaveAsMHTML` `0x71e30`, `CPackager::PackageData` `0x71aa8`,
//!    `_BuildCollectionTable` `0x71ef0`) — QIs `IID_IHTMLDocument2`, extracts
//!    HTML (`dwFlags & 0x1`) and/or plain text (`dwFlags & 0x2`) and optional
//!    guest-local related resources (`0x4` images/backgrounds, `0x10` bgsounds,
//!    `0x20` embeds) resolved strictly from `pMsgSrc` or guest VFS `file://`
//!    paths (never outbound networking), and produces a real parsed
//!    `IMimeMessage` via `MimeOleCreateMessage` + RFC 2046/2557 MIME stream
//!    loading.
//! 6. `MimeEditIsSafeToRun` (ord #45, RVA `0x62590`, helper `IsSafeToRun`
//!    `0x6faa4`) — classifies an ANSI filename/path against Windows dangerous
//!    attachment policy (`shlwapi::AssocIsDangerous` including guest registry
//!    `EditFlags & FTA_ALWAYS_UNSAFE`, plus OE/AES Level-1 unsafe extensions
//!    and trailing dot/space normalization), returning `MIMEEDIT_S_OPENFILE`
//!    (`0x000C1750`) when safe, `MIMEEDIT_E_USERCANCEL` (`0x800C1703`) when
//!    unsafe/blocked, `E_FAIL` for empty/invalid paths, or `E_INVALIDARG` for
//!    null/unreadable pointers.
//! 7. `MimeEditViewSource` (ord #46, RVA `0x625f0`, helper
//!    `CViewSource::ViewSource` `0x6f168`, `_DlgProc` `0x6f460`) — ensures
//!    RichEdit classes are registered, reads the raw RFC-2822 message source
//!    via `IMimeMessage::GetMessageSource` (slot 9), creates a real modeless
//!    USER32 dialog with a read-only `RichEdit20W` child control (ID `0x64`),
//!    populates it with the message source, handles `WM_SIZE`, `WM_COMMAND`
//!    (`0x66` copy / `0x69` select-all), and `WM_CLOSE`, shows the window, and
//!    returns `S_OK`.
//!
//! # Scope and limitations
//! - Strictly guest-local: zero outbound network fetches, zero host shell
//!   execution, zero host credential/keychain access.
//! - `HrDoAttachmentVerb`, `HrSaveAttachmentAs`, `CreateIMAPTransport2`,
//!   `CreateNNTPTransport`, `CreateRASTransport`, and `EssSignCertificate*`
//!   remain intentionally unresolved outside this module.

use super::{
    CoTaskMemAlloc, CoTaskMemFree, MimeOleCreateMessage, MimeOleGetBodyPropA, BOOL, DWORD,
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HBODY, HRESULT,
    IID_IMimeBody, IID_IMimeMessage, IID_IMimeMessageTree, IID_IPersistStreamInit, LPCSTR, LPSTR,
    LPVOID, MIME_E_NOT_FOUND, S_FALSE, S_OK, TRUE,
};
use crate::com::{
    com_call_qi, com_call_release, com_call_slot_raw, guid, read_guid, register_vtable_once,
    write_guid, write_null_out, Guid, IID_IDispatch, IID_IPersist, IID_IUnknown,
};
use crate::kernel32::memory::{is_guest_vm_addr, read_terminated_bytes};
use crate::kernel32::string::{MultiByteToWideChar, WideCharToMultiByte};
use crate::misc::comdlg32::{
    GetOpenFileNameA, GetOpenFileNameW, GetSaveFileNameA, GetSaveFileNameW,
};
use crate::misc::mshtml;
use crate::misc::ole32::memory_stream;
use crate::misc::oleaut32::{
    SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound, SysAllocString, SysFreeString,
    VariantClear, VariantInit,
};
use crate::misc::riched20::register_richedit_class;
use crate::misc::riched32::ensure_richedit10_class;
use crate::misc::shcore::SHCreateStreamOnFileEx;
use crate::misc::shell32::{PathFindExtensionW, PathIsDirectoryW, PathRemoveFileSpecW};
use crate::misc::shlwapi::{AssocIsDangerous, UrlCombineW};
use crate::strings::{from_wide, to_wide_z};
use crate::types::{E_FAIL, HWND};
use crate::user32::{
    self, dialog, guest,
    message::SendMessageW,
    window::{DestroyWindow, IsWindow, MoveWindow, ShowWindow},
    wm, ws, LPARAM, LRESULT, WPARAM,
};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Verified constants, GUIDs & limits
// ---------------------------------------------------------------------------

pub const MIMEEDIT_S_OPENFILE: HRESULT = 0x000C_1750u32 as i32;
pub const MIMEEDIT_E_CANTLOADRICHEDIT: HRESULT = 0x800C_1702u32 as i32;
pub const MIMEEDIT_E_USERCANCEL: HRESULT = 0x800C_1703u32 as i32;

const CLSID_HTML_DOCUMENT: Guid = guid("25336920-03f9-11cf-8fd0-00aa00686f13");
const IID_IHTML_DOCUMENT: Guid = guid("626fc520-a41e-11cf-a731-00a0c9082637");
const IID_IHTML_DOCUMENT2: Guid = guid("332c4425-26cb-11d0-b483-00c04fd90119");
const IID_IHTML_ELEMENT: Guid = guid("3050f1ff-98b5-11cf-bb82-00aa00bdce0b");
const IID_IHTML_BODY_ELEMENT: Guid = guid("3050f1d8-98b5-11cf-bb82-00aa00bdce0b");
const IID_IHTML_STYLE: Guid = guid("3050f25e-98b5-11cf-bb82-00aa00bdce0b");
const IID_IHTML_ELEMENT_COLLECTION: Guid = guid("3050f21f-98b5-11cf-bb82-00aa00bdce0b");

const MHTML_HTML: DWORD = 0x0000_0001;
const MHTML_PLAIN: DWORD = 0x0000_0002;
const MHTML_IMAGES: DWORD = 0x0000_0004;
const MHTML_BGSOUNDS: DWORD = 0x0000_0010;
const MHTML_ACTIVEMOVIE: DWORD = 0x0000_0020;

const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_SIZE_V400: usize = 136;
const OFN_SIZE_MODERN: usize = 152;
const OFN_OFF_FILE: usize = 0x30;
const OFN_OFF_MAXFILE: usize = 0x38;
const OFN_OFF_INITIAL_DIR: usize = 0x50;
const OFN_OFF_FLAGS: usize = 0x60;

const IBL_ROOT: DWORD = 0;
const IBL_FIRST: DWORD = 2;
const IBL_NEXT: DWORD = 4;
const IET_BINARY: DWORD = 0;

const STGM_READ: u32 = 0x0000_0000;
const STGM_SHARE_DENY_NONE: u32 = 0x0000_0040;

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

const MAX_PATH_WCHARS: usize = 260;
const MAX_SCAN_CHARS: usize = 32768;
const MAX_HTML_STREAM_BYTES: usize = 16 * 1024 * 1024;
const MAX_HTML_TAGS: usize = 16_384;
const MAX_TAG_ATTRS: usize = 64;
const MAX_COLLECTED_URLS: usize = 512;
const MAX_CSS_BYTES: usize = 256 * 1024;
const MAX_CSS_RULES: usize = 1024;
const MAX_RESOURCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TOTAL_RESOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_EMBEDDED_RESOURCES: usize = 64;
const MAX_VIEW_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_WRITE_ELEMENTS: usize = 4096;
const MAX_HEADER_VALUE_CHARS: usize = 1024;

const IDC_VIEW_SOURCE_EDIT: i32 = 0x64;
const IDCANCEL_ID: u16 = 2;
const IDM_VIEW_SOURCE_COPY: u16 = 0x66;
const IDM_VIEW_SOURCE_SELECTALL: u16 = 0x69;
const WM_COPY: u32 = 0x0301;
const EM_SETSEL: u32 = 0x00B1;
const EM_LIMITTEXT: u32 = 0x00C5;
const EM_EXLIMITTEXT: u32 = wm::USER + 53;
const SIZE_MINIMIZED: WPARAM = 1;
const ES_MULTILINE: u32 = 0x0004;
const ES_AUTOVSCROLL: u32 = 0x0040;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_READONLY: u32 = 0x0800;
const SW_SHOW: i32 = 5;

// ---------------------------------------------------------------------------
// Checked guest memory & validated COM dispatch helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a_len != 0
        && b_len != 0
        && a < b.saturating_add(b_len)
        && b < a.saturating_add(a_len)
}

unsafe fn valid_bytes(ptr: *const u8, len: usize, write: bool) -> bool {
    if len == 0 {
        return true;
    }
    !ptr.is_null() && guest::valid(ptr as usize, len, write)
}

/// Validates a caller output span and rejects aliasing against any of our own
/// live COM interface headers. Must NOT be called while holding a `LIVE_*` lock.
unsafe fn valid_out_bytes(ptr: *const u8, len: usize) -> bool {
    valid_bytes(ptr, len, true) && !overlaps_own_com_header(ptr as usize, len)
}

unsafe fn is_on_current_stack(addr: usize, len: usize) -> bool {
    let Some(end) = addr.checked_add(len) else {
        return true;
    };
    let teb = crate::teb::current_raw();
    if !teb.is_null() {
        let hi: usize = crate::teb::field(teb, crate::teb::off::STACK_BASE);
        let lo: usize = crate::teb::field(teb, crate::teb::off::STACK_LIMIT);
        if lo < hi && addr < hi && end > lo {
            return true;
        }
    }
    #[cfg(target_vendor = "apple")]
    {
        let me = libc::pthread_self();
        let hi = libc::pthread_get_stackaddr_np(me) as usize;
        let sz = libc::pthread_get_stacksize_np(me);
        let lo = hi.saturating_sub(sz);
        if lo < hi && addr < hi && end > lo {
            return true;
        }
    }
    false
}

/// Rejects guest-allocated, Win32-heap-allocated, stack-allocated, misaligned,
/// unreadable, or zero-refcount forged copies of external host Rust COM objects
/// (`shcore::FileStream`, `mshtml`).
unsafe fn valid_external_host_com_obj(obj: LPVOID, min_size: usize, refs_offset: usize) -> bool {
    let addr = obj as usize;
    if addr <= u16::MAX as usize || addr % size_of::<usize>() != 0 {
        return false;
    }
    if is_guest_vm_addr(addr) || crate::heap::is_ours(obj) || is_on_current_stack(addr, min_size) {
        return false;
    }
    if !guest::valid(addr, min_size, false) {
        return false;
    }
    if refs_offset.checked_add(size_of::<u32>()).is_none_or(|end| end > min_size) {
        return false;
    }
    let refs = ptr::read_unaligned((addr + refs_offset) as *const u32);
    refs > 0 && refs < 0x1000_0000
}

unsafe fn mshtml_vtables() -> (usize, usize, usize, usize) {
    static VTBLS: OnceLock<(usize, usize, usize, usize)> = OnceLock::new();
    *VTBLS.get_or_init(|| {
        let doc = mshtml::create_html_document(None);
        if doc.is_null() {
            return (0, 0, 0, 0);
        }
        let doc_vt = ptr::read_unaligned(doc as *const usize);
        let mut ps: *mut c_void = null_mut();
        let ps_vt = if com_call_qi(doc, &IID_IPersistStreamInit, &mut ps) == S_OK && !ps.is_null() {
            let vt = ptr::read_unaligned(ps as *const usize);
            let _ = com_call_release(ps);
            vt
        } else {
            0
        };
        let mut body: *mut c_void = null_mut();
        let elem_vt = if com_call_slot_raw(doc, 9, &[&mut body as *mut *mut c_void as u64])
            == Some(S_OK as u64)
            && !body.is_null()
        {
            let vt = ptr::read_unaligned(body as *const usize);
            let _ = com_call_release(body);
            vt
        } else {
            0
        };
        let mut imgs: *mut c_void = null_mut();
        let coll_vt = if com_call_slot_raw(doc, 11, &[&mut imgs as *mut *mut c_void as u64])
            == Some(S_OK as u64)
            && !imgs.is_null()
        {
            let vt = ptr::read_unaligned(imgs as *const usize);
            let _ = com_call_release(imgs);
            vt
        } else {
            0
        };
        let _ = com_call_release(doc);
        (doc_vt, ps_vt, elem_vt, coll_vt)
    })
}

/// Validates a COM object and resolves its vtable slot method pointer in a
/// single snapshot (preventing double-read TOCTOU and rejecting guest forged
/// copies of native COM objects or stolen native method pointers).
unsafe fn resolve_com_method(obj: LPVOID, slot: usize) -> Option<usize> {
    let ptr_size = size_of::<usize>();
    if obj.is_null()
        || (obj as usize) <= u16::MAX as usize
        || !guest::valid(obj as usize, ptr_size, false)
    {
        return None;
    }
    let vtbl = ptr::read_unaligned(obj as *const *const usize);
    let vtbl_bytes = slot.checked_add(1)?.checked_mul(ptr_size)?;
    if vtbl.is_null()
        || (vtbl as usize) <= u16::MAX as usize
        || !guest::valid(vtbl as usize, vtbl_bytes, false)
    {
        return None;
    }

    // Our own COM objects: strictly verify live-instance table membership so
    // neither guest forged copies nor released/stale pointers can ever dispatch.
    if vtbl == mime_doc_vtbl() {
        return (slot < 116 && is_live_doc(obj))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if vtbl == mime_doc_ps_vtbl() {
        return (slot < 9 && is_live_doc_persist(obj))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if vtbl == mime_elem_vtbl() {
        return (slot < 94 && is_live_elem(obj))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if vtbl == mime_body_vtbl() {
        return (slot < 9 && is_live_body_elem(obj))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if vtbl == mime_style_vtbl() {
        return (slot < 27 && is_live_style(obj))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if vtbl == mime_coll_vtbl() {
        return (slot < 13 && is_live_coll(obj))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }

    // OLE32 HGlobal IStream tracks live instances directly.
    if crate::misc::ole32::is_hglobal_stream(obj, vtbl) {
        return (slot < 14)
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }

    // External host COM objects in sibling modules: reject guest/stack/heap
    // forged copies before allowing dispatch into their native vtables.
    if vtbl == super::msg_vtbl() {
        return (slot < 56 && super::live_mime::<super::MimeMessageInner>(obj, vtbl))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if vtbl == super::body_vtbl() {
        return (slot < 43 && super::live_mime::<super::MimeBodyInner>(obj, vtbl))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if crate::misc::shcore::is_file_stream_table(vtbl) {
        return (slot < 14 && valid_external_host_com_obj(obj, 24, 8))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }

    let vtbl_addr = vtbl as usize;
    let (ms_doc, ms_ps, ms_elem, ms_coll) = mshtml_vtables();
    if ms_doc != 0 && vtbl_addr == ms_doc {
        let ok = slot < 116
            && valid_external_host_com_obj(obj, 32, 24)
            && (ms_ps == 0 || ptr::read_unaligned((obj as usize + 8) as *const usize) == ms_ps);
        return ok
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if ms_ps != 0 && vtbl_addr == ms_ps {
        let base = (obj as usize).checked_sub(ptr_size)?;
        let ok = slot < 9
            && valid_external_host_com_obj(base as LPVOID, 32, 24)
            && ptr::read_unaligned(base as *const usize) == ms_doc;
        return ok
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if ms_elem != 0 && vtbl_addr == ms_elem {
        return (slot < 94 && valid_external_host_com_obj(obj, 24, 8))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }
    if ms_coll != 0 && vtbl_addr == ms_coll {
        return (slot < 13 && valid_external_host_com_obj(obj, 16, 8))
            .then(|| ptr::read_unaligned(vtbl.add(slot)))
            .filter(|&m| m != 0);
    }

    // Guest COM object: must be a valid executable guest callback on a thread
    // permitted to invoke guest code (never a stolen host Mach-O function).
    let method = ptr::read_unaligned(vtbl.add(slot));
    if method != 0
        && user32::misc::can_invoke_guest_hooks_on_this_thread()
        && crate::kernel32::threadpool::valid_callback(method)
    {
        Some(method)
    } else {
        None
    }
}

unsafe fn valid_com_slot(obj: LPVOID, slot: usize) -> bool {
    resolve_com_method(obj, slot).is_some()
}

unsafe fn safe_com_call(obj: LPVOID, slot: usize, args: &[u64]) -> HRESULT {
    let Some(method) = resolve_com_method(obj, slot) else {
        return E_INVALIDARG;
    };
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(
        method,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ) as HRESULT
}

unsafe fn safe_com_qi(obj: LPVOID, iid: &Guid, out: &mut LPVOID) -> HRESULT {
    *out = null_mut();
    let Some(method) = resolve_com_method(obj, 0) else {
        return E_INVALIDARG;
    };
    crate::call_guest8(
        method,
        obj as u64,
        iid as *const Guid as u64,
        out as *mut LPVOID as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT
}

unsafe fn safe_com_release(obj: LPVOID) {
    if !obj.is_null() {
        if let Some(method) = resolve_com_method(obj, 2) {
            let _ = crate::call_guest8(method, obj as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe fn safe_free_bstr(b: *mut u16) {
    let addr = b as usize;
    if addr > 4 && crate::heap::is_ours((addr - 4) as *mut c_void) {
        SysFreeString(b);
    }
}

unsafe fn safe_cotask_free(p: LPVOID) {
    if !p.is_null() && crate::heap::is_ours(p) {
        CoTaskMemFree(p);
    }
}

unsafe fn read_bstr_checked(bstr: *const u16) -> Option<String> {
    if bstr.is_null() {
        return None;
    }
    let bytes = read_terminated_bytes::<2>(bstr as usize, MAX_SCAN_CHARS).ok()?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

unsafe fn read_bstr_arg(bstr: *const u16) -> Result<String, HRESULT> {
    if bstr.is_null() {
        return Ok(String::new());
    }
    read_bstr_checked(bstr).ok_or(E_INVALIDARG)
}

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() || !valid_out_bytes(out.cast(), size_of::<*mut u16>()) {
        return E_POINTER;
    }
    let b = alloc_bstr(s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_unaligned(out, b);
    S_OK
}

unsafe fn istream_rewind(stm: LPVOID) {
    let mut new_pos = 0u64;
    let _ = safe_com_call(
        stm,
        5,
        &[0u64, 0u64, &mut new_pos as *mut u64 as u64],
    );
}

unsafe fn istream_read_all(stm: LPVOID, max_bytes: usize, rewind: bool) -> Result<Vec<u8>, HRESULT> {
    if !valid_com_slot(stm, 3) {
        return Err(E_INVALIDARG);
    }
    if rewind {
        istream_rewind(stm);
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let mut read = 0u32;
        let hr = safe_com_call(
            stm,
            3,
            &[
                buf.as_mut_ptr() as u64,
                buf.len() as u64,
                &mut read as *mut u32 as u64,
            ],
        );
        if hr < 0 {
            return Err(hr);
        }
        let n = read as usize;
        if n > buf.len() {
            return Err(E_FAIL);
        }
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(E_OUTOFMEMORY);
        }
        out.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
        out.extend_from_slice(&buf[..n]);
        if hr == S_FALSE {
            break;
        }
    }
    Ok(out)
}

unsafe fn istream_write_all(stm: LPVOID, bytes: &[u8]) -> HRESULT {
    if !valid_com_slot(stm, 4) {
        return E_INVALIDARG;
    }
    let mut off = 0usize;
    while off < bytes.len() {
        let chunk = (bytes.len() - off).min(65536);
        let mut written = 0u32;
        let hr = safe_com_call(
            stm,
            4,
            &[
                bytes.as_ptr().add(off) as u64,
                chunk as u64,
                &mut written as *mut u32 as u64,
            ],
        );
        if hr < 0 {
            return hr;
        }
        if written == 0 || (written as usize) > chunk {
            return E_FAIL;
        }
        off += written as usize;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Text decoding, HTML/CSS parsing, and base64 encoding
// ---------------------------------------------------------------------------

fn decode_html_bytes(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_string();
    }
    // Fall back to byte-preserving ISO-8859-1 / Windows-1252.
    body.iter().map(|&b| b as char).collect()
}

fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn find_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            // Bounded scan: only look ahead at most 13 bytes for `;` (O(N) worst-case).
            let scan_end = (i + 1 + 13).min(bytes.len());
            if let Some(semi) = bytes[i + 1..scan_end].iter().position(|&b| b == b';') {
                if semi <= 12 {
                    let ent = &input[i + 1..i + 1 + semi];
                    let decoded = match ent {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        "nbsp" => Some(' '),
                        _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                            u32::from_str_radix(&ent[2..], 16)
                                .ok()
                                .and_then(char::from_u32)
                        }
                        _ if ent.starts_with('#') => {
                            ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                        }
                        _ => None,
                    };
                    if let Some(ch) = decoded {
                        out.push(ch);
                        i += semi + 2;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Retail `UnWrapStyleSheetUrl` (`0x1800715b8`): unwraps CSS `url(...)`,
/// returning `None` for empty strings or `"none"` (case-insensitive).
fn unwrap_css_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    let inner = if let Some(open) = trimmed.find('(') {
        if let Some(close) = trimmed[open + 1..].find(')') {
            &trimmed[open + 1..open + 1 + close]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let mut cleaned = inner.trim();
    if cleaned.len() >= 2
        && ((cleaned.starts_with('"') && cleaned.ends_with('"'))
            || (cleaned.starts_with('\'') && cleaned.ends_with('\'')))
    {
        cleaned = cleaned[1..cleaned.len() - 1].trim();
    }
    if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(decode_html_entities(cleaned))
    }
}

/// Parse `background-image:` or `background: ... url(...)` from a CSS
/// declaration list (e.g. inline `style="..."` or `body { ... }`).
fn extract_css_bg_image_prop(decls: &str) -> Option<String> {
    let mut fallback = None;
    for (idx, part) in decls.split(';').enumerate() {
        if idx >= MAX_TAG_ATTRS {
            break;
        }
        let Some((name, val)) = part.split_once(':') else {
            continue;
        };
        let key = name.trim();
        let val = val.trim();
        if key.eq_ignore_ascii_case("background-image") {
            return unwrap_css_url(val);
        }
        if key.eq_ignore_ascii_case("background") {
            if let Some(pos) = find_ascii_ci(val.as_bytes(), b"url(") {
                if let Some(u) = unwrap_css_url(&val[pos..]) {
                    fallback = Some(u);
                }
            }
        }
    }
    fallback
}

fn strip_css_comments(css: &str) -> String {
    let mut limit = css.len().min(MAX_CSS_BYTES);
    while limit > 0 && !css.is_char_boundary(limit) {
        limit -= 1;
    }
    let slice = &css[..limit];
    let bytes = slice.as_bytes();
    let mut out = String::with_capacity(slice.len());
    let mut i = 0usize;
    let mut copied = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out.push_str(&slice[copied..i]);
            if let Some(end) = slice[i + 2..].find("*/") {
                i = i + 2 + end + 2;
                copied = i;
                continue;
            }
            copied = slice.len();
            break;
        }
        i += 1;
    }
    out.push_str(&slice[copied..]);
    out
}

fn selector_matches_body(selector: &str) -> bool {
    selector.split(',').take(MAX_TAG_ATTRS).any(|sel| {
        let s = sel.trim();
        if s.eq_ignore_ascii_case("body") {
            return true;
        }
        let b = s.as_bytes();
        if b.len() >= 5 && b[b.len() - 5..].eq_ignore_ascii_case(b" body") {
            return true;
        }
        if b.len() >= 5 && b[..4].eq_ignore_ascii_case(b"body") && matches!(b[4], b'.' | b'#') {
            return true;
        }
        false
    })
}

/// Parse `<style>` text for `body { ... background-image: url(...); }`.
fn extract_stylesheet_body_bg(css: &str) -> Option<String> {
    let cleaned = strip_css_comments(css);
    let mut rest = cleaned.as_str();
    let mut rules = 0usize;
    while let Some(open) = rest.find('{') {
        if rules >= MAX_CSS_RULES {
            break;
        }
        rules += 1;
        let selector = rest[..open].trim();
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            break;
        };
        let decls = &after[..close];
        if selector_matches_body(selector) {
            if let Some(url) = extract_css_bg_image_prop(decls) {
                return Some(url);
            }
        }
        rest = &after[close + 1..];
    }
    None
}

#[derive(Clone, Debug)]
struct HtmlTag {
    name: String,
    closing: bool,
    attrs: Vec<(String, String)>,
    start: usize,
    end: usize,
}

impl HtmlTag {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_html_tags(html: &str) -> Vec<HtmlTag> {
    let mut tags = Vec::new();
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len && tags.len() < MAX_HTML_TAGS {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if html[i..].starts_with("<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i = i + 4 + end + 3;
                continue;
            }
            break;
        }
        let start = i;
        i += 1;
        let closing = i < len && bytes[i] == b'/';
        if closing {
            i += 1;
        }
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            continue;
        }
        let name = html[name_start..i].to_ascii_lowercase();
        let mut attrs = Vec::new();
        while i < len {
            while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
                i += 1;
            }
            if i >= len || bytes[i] == b'>' {
                if i < len {
                    i += 1;
                }
                break;
            }
            let k_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            let key = html[k_start..i].to_ascii_lowercase();
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let val = if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let v_start = i;
                    while i < len && bytes[i] != quote {
                        i += 1;
                    }
                    let v = if attrs.len() < MAX_TAG_ATTRS {
                        decode_html_entities(&html[v_start..i])
                    } else {
                        String::new()
                    };
                    if i < len {
                        i += 1;
                    }
                    v
                } else {
                    let v_start = i;
                    while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    if attrs.len() < MAX_TAG_ATTRS {
                        decode_html_entities(&html[v_start..i])
                    } else {
                        String::new()
                    }
                }
            } else {
                String::new()
            };
            if !key.is_empty() && attrs.len() < MAX_TAG_ATTRS {
                attrs.push((key, val));
            }
        }
        let tag_end = i;
        let is_open_script = !closing && name == "script";
        let is_open_style = !closing && name == "style";
        tags.push(HtmlTag {
            name,
            closing,
            attrs,
            start,
            end: tag_end,
        });
        if is_open_script {
            if let Some(pos) = find_ascii_ci(&bytes[i..], b"</script") {
                i += pos;
                if let Some(gt) = bytes[i..].iter().position(|&b| b == b'>') {
                    i += gt + 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        } else if is_open_style {
            if let Some(pos) = find_ascii_ci(&bytes[i..], b"</style") {
                i += pos;
            } else {
                break;
            }
        }
    }
    tags
}

fn strip_html_to_text(html: &str) -> String {
    let mut out = String::new();
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut no_more_gt = false;
    let mut skip_until: Option<&[u8]> = None;
    while i < len {
        if let Some(close_prefix) = skip_until {
            if let Some(pos) = find_ascii_ci(&bytes[i..], close_prefix) {
                i += pos + close_prefix.len();
                if let Some(gt) = bytes[i..].iter().position(|&b| b == b'>') {
                    i += gt + 1;
                    skip_until = None;
                    continue;
                }
            }
            break;
        }
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                }
                break;
            }
            if !no_more_gt {
                if let Some(gt) = bytes[i + 1..].iter().position(|&b| b == b'>') {
                    let raw_tag = html[i + 1..i + 1 + gt].trim();
                    let is_closing = raw_tag.starts_with('/');
                    let name_part = raw_tag
                        .trim_start_matches('/')
                        .split(|c: char| c.is_ascii_whitespace() || c == '/')
                        .next()
                        .unwrap_or("");
                    if !is_closing && name_part.eq_ignore_ascii_case("script") {
                        skip_until = Some(b"</script");
                    } else if !is_closing && name_part.eq_ignore_ascii_case("style") {
                        skip_until = Some(b"</style");
                    } else if (name_part.eq_ignore_ascii_case("br")
                        || (is_closing
                            && (name_part.eq_ignore_ascii_case("p")
                                || name_part.eq_ignore_ascii_case("div")
                                || name_part.eq_ignore_ascii_case("tr")
                                || name_part.eq_ignore_ascii_case("li")
                                || name_part.eq_ignore_ascii_case("h1")
                                || name_part.eq_ignore_ascii_case("h2")
                                || name_part.eq_ignore_ascii_case("h3"))))
                        && !out.ends_with('\n')
                        && !out.is_empty()
                    {
                        out.push_str("\r\n");
                    }
                    i += gt + 2;
                    continue;
                } else {
                    no_more_gt = true;
                }
            }
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    decode_html_entities(out.trim())
}

fn base64_encode_mime(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4 + data.len() / 54 * 2);
    let mut col = 0usize;
    let mut push_ch = |c: u8| {
        out.push(c as char);
        col += 1;
        if col == 76 {
            out.push_str("\r\n");
            col = 0;
        }
    };
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | (data[i + 2] as u32);
        push_ch(TABLE[((n >> 18) & 0x3F) as usize]);
        push_ch(TABLE[((n >> 12) & 0x3F) as usize]);
        push_ch(TABLE[((n >> 6) & 0x3F) as usize]);
        push_ch(TABLE[(n & 0x3F) as usize]);
        i += 3;
    }
    match data.len() - i {
        1 => {
            let n = (data[i] as u32) << 16;
            push_ch(TABLE[((n >> 18) & 0x3F) as usize]);
            push_ch(TABLE[((n >> 12) & 0x3F) as usize]);
            push_ch(b'=');
            push_ch(b'=');
        }
        2 => {
            let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
            push_ch(TABLE[((n >> 18) & 0x3F) as usize]);
            push_ch(TABLE[((n >> 12) & 0x3F) as usize]);
            push_ch(TABLE[((n >> 6) & 0x3F) as usize]);
            push_ch(b'=');
        }
        _ => {}
    }
    if col != 0 {
        out.push_str("\r\n");
    }
    out
}

fn infer_mime_type(path_or_url: &str) -> &'static str {
    let clean = path_or_url
        .split(['?', '#'])
        .next()
        .unwrap_or(path_or_url);
    let ext = clean
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "wav" => "audio/wav",
        "mid" | "midi" => "audio/midi",
        "mp3" => "audio/mpeg",
        "css" => "text/css",
        "htm" | "html" => "text/html",
        "txt" => "text/plain",
        "xml" => "text/xml",
        _ => "application/octet-stream",
    }
}

fn sanitize_header_value(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\0' && (c >= ' ' || c == '\t'))
        .take(MAX_HEADER_VALUE_CHARS)
        .collect()
}

fn sanitize_cid(s: &str, fallback_idx: usize) -> String {
    let cleaned: String = s
        .chars()
        .filter(|&c| {
            c > ' '
                && c < '\x7f'
                && !matches!(c, '<' | '>' | '"' | '\\' | '(' | ')' | ',' | ';' | ':')
        })
        .take(256)
        .collect();
    if cleaned.is_empty() {
        format!("mimeedit_part_{fallback_idx}@local")
    } else {
        cleaned
    }
}

fn rewrite_css_urls(css: &str, map: &HashMap<String, String>) -> String {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut copied = 0usize;
    while i < len {
        let Some(rel) = find_ascii_ci(&bytes[i..], b"url(") else {
            break;
        };
        let open_paren = i + rel + 3;
        let Some(close_rel) = bytes[open_paren + 1..].iter().position(|&b| b == b')') else {
            break;
        };
        let close_paren = open_paren + 1 + close_rel;
        let inner_trim = css[open_paren + 1..close_paren].trim();
        let (quote, unquoted) = if inner_trim.len() >= 2
            && ((inner_trim.starts_with('"') && inner_trim.ends_with('"'))
                || (inner_trim.starts_with('\'') && inner_trim.ends_with('\'')))
        {
            (
                Some(&inner_trim[..1]),
                inner_trim[1..inner_trim.len() - 1].trim(),
            )
        } else {
            (None, inner_trim)
        };
        let key = decode_html_entities(unquoted).trim().to_ascii_lowercase();
        if let Some(cid_url) = map.get(&key) {
            out.push_str(&css[copied..open_paren + 1]);
            if let Some(q) = quote {
                out.push_str(q);
                out.push_str(cid_url);
                out.push_str(q);
            } else {
                out.push_str(cid_url);
            }
            copied = close_paren;
        }
        i = close_paren + 1;
    }
    out.push_str(&css[copied..]);
    out
}

fn escape_for_attr_quote(val: &str, quote: Option<u8>) -> String {
    match quote {
        Some(b'"') => val.replace('"', "&quot;"),
        Some(b'\'') => val.replace('\'', "&#39;"),
        _ => val.to_string(),
    }
}

/// Rewrites packaged resource URLs strictly inside resource-bearing HTML
/// attribute values (`src`, `background`, `data`, `body style="...url(...)..."`)
/// and `<style>` CSS `url(...)` rules — never corrupting body text, tag names,
/// or prefix-similar URLs.
fn rewrite_html_resource_urls(html: &str, resources: &[PackagedResource]) -> String {
    let mut map: HashMap<String, String> = HashMap::new();
    for res in resources {
        let orig = res.orig_url.trim();
        if !orig.is_empty() && !starts_with_ascii_ci(orig, "cid:") {
            let cid_url = format!("cid:{}", res.cid);
            map.entry(orig.to_ascii_lowercase())
                .or_insert_with(|| cid_url.clone());
            let loc = res.content_location.trim();
            if !loc.is_empty() && !starts_with_ascii_ci(loc, "cid:") {
                map.entry(loc.to_ascii_lowercase()).or_insert(cid_url);
            }
        }
    }
    if map.is_empty() {
        return html.to_string();
    }

    let bytes = html.as_bytes();
    let len = bytes.len();
    let max_out = len
        .saturating_add(resources.len().saturating_mul(256))
        .min(MAX_HTML_STREAM_BYTES.saturating_mul(2));
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut copied = 0usize;
    let mut tags_seen = 0usize;

    while i < len && tags_seen < MAX_HTML_TAGS {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if html[i..].starts_with("<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i = i + 4 + end + 3;
                continue;
            }
            break;
        }
        tags_seen += 1;
        i += 1;
        let closing = i < len && bytes[i] == b'/';
        if closing {
            i += 1;
        }
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            continue;
        }
        let tag_name = html[name_start..i].to_ascii_lowercase();
        let is_resource_tag = !closing
            && matches!(
                tag_name.as_str(),
                "img" | "body" | "bgsound" | "embed" | "object"
            );

        let mut attrs_seen = 0usize;
        while i < len {
            while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
                i += 1;
            }
            if i >= len || bytes[i] == b'>' {
                if i < len {
                    i += 1;
                }
                break;
            }
            let k_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            let key = &html[k_start..i];
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut val_span: Option<(usize, usize, Option<u8>)> = None;
            if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let v_start = i;
                    while i < len && bytes[i] != quote {
                        i += 1;
                    }
                    val_span = Some((v_start, i, Some(quote)));
                    if i < len {
                        i += 1;
                    }
                } else {
                    let v_start = i;
                    while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    val_span = Some((v_start, i, None));
                }
            }
            attrs_seen += 1;
            if is_resource_tag && attrs_seen <= MAX_TAG_ATTRS {
                if let Some((vs, ve, quote)) = val_span {
                    if key.eq_ignore_ascii_case("src")
                        || key.eq_ignore_ascii_case("background")
                        || key.eq_ignore_ascii_case("data")
                    {
                        let decoded = decode_html_entities(&html[vs..ve]);
                        let lookup = decoded.trim().to_ascii_lowercase();
                        if let Some(cid_url) = map.get(&lookup) {
                            let add_len = (vs - copied) + cid_url.len();
                            if out.len().saturating_add(add_len) <= max_out {
                                out.push_str(&html[copied..vs]);
                                out.push_str(cid_url);
                                copied = ve;
                            }
                        }
                    } else if tag_name == "body" && key.eq_ignore_ascii_case("style") {
                        let decoded = decode_html_entities(&html[vs..ve]);
                        let rewritten = rewrite_css_urls(&decoded, &map);
                        if rewritten != decoded {
                            let escaped = escape_for_attr_quote(&rewritten, quote);
                            let add_len = (vs - copied) + escaped.len();
                            if out.len().saturating_add(add_len) <= max_out {
                                out.push_str(&html[copied..vs]);
                                out.push_str(&escaped);
                                copied = ve;
                            }
                        }
                    }
                }
            }
        }

        if !closing && tag_name == "script" {
            if let Some(pos) = find_ascii_ci(&bytes[i..], b"</script") {
                i += pos;
                if let Some(gt) = bytes[i..].iter().position(|&b| b == b'>') {
                    i += gt + 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        } else if !closing && tag_name == "style" {
            if let Some(pos) = find_ascii_ci(&bytes[i..], b"</style") {
                let css_end = i + pos;
                let css_slice = &html[i..css_end];
                let rewritten = rewrite_css_urls(css_slice, &map);
                if rewritten != css_slice {
                    let add_len = (i - copied) + rewritten.len();
                    if out.len().saturating_add(add_len) <= max_out {
                        out.push_str(&html[copied..i]);
                        out.push_str(&rewritten);
                        copied = css_end;
                    }
                }
                i = css_end;
            } else {
                break;
            }
        }
    }

    out.push_str(&html[copied..]);
    out
}

fn choose_unique_boundary(
    prefix: &str,
    plain: &str,
    html: &str,
    other: Option<&str>,
) -> String {
    for n in 1u32..10_000 {
        let candidate = format!("{prefix}_{n:03}");
        if other.is_some_and(|o| o == candidate) {
            continue;
        }
        if !plain.contains(&candidate) && !html.contains(&candidate) {
            return candidate;
        }
    }
    format!("{prefix}_fallback")
}

// ---------------------------------------------------------------------------
// Real COM HTML Document object returned by MimeEditDocumentFromStream
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct MimeHtmlState {
    raw_html: String,
    title: String,
    url: String,
    base_href: String,
    body_background: String,
    body_style_bg_image: String,
    css_body_bg_image: String,
    body_inner_html: String,
    body_inner_text: String,
    images: Vec<String>,
    bgsounds: Vec<String>,
    embeds: Vec<String>,
    body_attrs: HashMap<String, String>,
    dirty: bool,
    ready_state: String,
}

impl MimeHtmlState {
    fn parse_html(&mut self, html: &str) {
        self.raw_html = html.to_string();
        self.title.clear();
        self.base_href.clear();
        self.body_background.clear();
        self.body_style_bg_image.clear();
        self.css_body_bg_image.clear();
        self.body_inner_html.clear();
        self.body_inner_text.clear();
        self.images.clear();
        self.bgsounds.clear();
        self.embeds.clear();
        self.body_attrs.clear();
        self.ready_state = "complete".to_string();

        let tags = parse_html_tags(html);
        let mut title_start: Option<usize> = None;
        let mut style_start: Option<usize> = None;
        let mut body_start: Option<usize> = None;
        let mut body_end: Option<usize> = None;

        for tag in &tags {
            match (tag.name.as_str(), tag.closing) {
                ("title", false) => title_start = Some(tag.end),
                ("title", true) => {
                    if let Some(s) = title_start.take() {
                        if s <= tag.start && self.title.is_empty() {
                            self.title = decode_html_entities(html[s..tag.start].trim());
                        }
                    }
                }
                ("base", false) => {
                    if self.base_href.is_empty() {
                        if let Some(h) = tag.attr("href") {
                            if !h.trim().is_empty() {
                                self.base_href = h.trim().to_string();
                            }
                        }
                    }
                }
                ("style", false) => style_start = Some(tag.end),
                ("style", true) => {
                    if let Some(s) = style_start.take() {
                        if s <= tag.start && self.css_body_bg_image.is_empty() {
                            if let Some(bg) = extract_stylesheet_body_bg(&html[s..tag.start]) {
                                self.css_body_bg_image = bg;
                            }
                        }
                    }
                }
                ("body", false) => {
                    if body_start.is_none() {
                        body_start = Some(tag.end);
                        for (k, v) in tag.attrs.iter().take(MAX_TAG_ATTRS) {
                            self.body_attrs.insert(k.clone(), v.clone());
                        }
                        if let Some(bg) = tag.attr("background") {
                            if !bg.trim().is_empty() {
                                self.body_background = bg.trim().to_string();
                            }
                        }
                        if let Some(st) = tag.attr("style") {
                            if let Some(bg) = extract_css_bg_image_prop(st) {
                                self.body_style_bg_image = format!("url({bg})");
                            }
                        }
                    }
                }
                ("body", true) => {
                    if body_start.is_some() && body_end.is_none() {
                        body_end = Some(tag.start);
                    }
                }
                ("img", false) => {
                    if self.images.len() < MAX_COLLECTED_URLS {
                        if let Some(src) = tag.attr("src") {
                            let s = src.trim();
                            if !s.is_empty() {
                                self.images.push(s.to_string());
                            }
                        }
                    }
                }
                ("bgsound", false) => {
                    if self.bgsounds.len() < MAX_COLLECTED_URLS {
                        if let Some(src) = tag.attr("src") {
                            let s = src.trim();
                            if !s.is_empty() {
                                self.bgsounds.push(s.to_string());
                            }
                        }
                    }
                }
                ("embed", false) => {
                    if self.embeds.len() < MAX_COLLECTED_URLS {
                        if let Some(src) = tag.attr("src") {
                            let s = src.trim();
                            if !s.is_empty() {
                                self.embeds.push(s.to_string());
                            }
                        }
                    }
                }
                ("object", false) => {
                    if self.embeds.len() < MAX_COLLECTED_URLS {
                        if let Some(data) = tag.attr("data") {
                            let s = data.trim();
                            if !s.is_empty() {
                                self.embeds.push(s.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some(bs) = body_start {
            let be = body_end.unwrap_or(html.len()).max(bs);
            self.body_inner_html = html[bs..be].to_string();
            self.body_inner_text = strip_html_to_text(&self.body_inner_html);
        } else {
            self.body_inner_html = html.to_string();
            self.body_inner_text = strip_html_to_text(html);
        }
    }

    fn effective_background_url(&self) -> Option<String> {
        if !self.body_background.trim().is_empty() {
            return Some(self.body_background.trim().to_string());
        }
        if let Some(u) = unwrap_css_url(&self.body_style_bg_image) {
            return Some(u);
        }
        if !self.css_body_bg_image.trim().is_empty() {
            return Some(self.css_body_bg_image.trim().to_string());
        }
        None
    }

    fn serialize_html(&self) -> String {
        if !self.raw_html.is_empty() && !self.dirty {
            return self.raw_html.clone();
        }
        let mut out = String::from("<html><head>");
        if !self.title.is_empty() {
            out.push_str("<title>");
            out.push_str(&self.title);
            out.push_str("</title>");
        }
        if !self.base_href.is_empty() {
            out.push_str("<base href=\"");
            out.push_str(&self.base_href.replace('"', "&quot;"));
            out.push_str("\">");
        }
        if !self.css_body_bg_image.is_empty() {
            out.push_str("<style>body { background-image: url('");
            out.push_str(&self.css_body_bg_image.replace('\'', "%27"));
            out.push_str("'); }</style>");
        }
        out.push_str("</head><body");
        if !self.body_background.is_empty() {
            out.push_str(" background=\"");
            out.push_str(&self.body_background.replace('"', "&quot;"));
            out.push('"');
        }
        if !self.body_style_bg_image.is_empty() {
            out.push_str(" style=\"background-image: ");
            out.push_str(&self.body_style_bg_image.replace('"', "&quot;"));
            out.push('"');
        }
        out.push('>');
        out.push_str(&self.body_inner_html);
        out.push_str("</body></html>");
        out
    }
}

// ---------------------------------------------------------------------------
// Live-instance registries for our 4 COM classes (prevents forged copies,
// stale/freed pointers, and reentrant UAF across guest callbacks)
// ---------------------------------------------------------------------------

struct StyleEntry {
    _header: Box<usize>,
    refs: u32,
    state: Arc<Mutex<MimeHtmlState>>,
}

struct ElemEntry {
    _header: Box<[usize; 2]>,
    refs: u32,
    tag_name: String,
    is_body: bool,
    src_attr: String,
    state: Arc<Mutex<MimeHtmlState>>,
}

struct CollEntry {
    _header: Box<usize>,
    refs: u32,
    tag_name: String,
    items: Vec<String>,
    state: Arc<Mutex<MimeHtmlState>>,
}

struct DocEntry {
    _header: Box<[usize; 2]>,
    refs: u32,
    state: Arc<Mutex<MimeHtmlState>>,
}

static LIVE_STYLES: LazyLock<Mutex<HashMap<usize, StyleEntry>>> = LazyLock::new(Default::default);
static LIVE_ELEMS: LazyLock<Mutex<HashMap<usize, ElemEntry>>> = LazyLock::new(Default::default);
static LIVE_COLLS: LazyLock<Mutex<HashMap<usize, CollEntry>>> = LazyLock::new(Default::default);
static LIVE_DOCS: LazyLock<Mutex<HashMap<usize, DocEntry>>> = LazyLock::new(Default::default);

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let ptr_sz = size_of::<usize>();
    if LIVE_DOCS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|&base| ranges_overlap(addr, len, base, ptr_sz * 2))
    {
        return true;
    }
    if LIVE_ELEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|&base| ranges_overlap(addr, len, base, ptr_sz * 2))
    {
        return true;
    }
    if LIVE_STYLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|&base| ranges_overlap(addr, len, base, ptr_sz))
    {
        return true;
    }
    LIVE_COLLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|&base| ranges_overlap(addr, len, base, ptr_sz))
}

fn is_live_style(p: LPVOID) -> bool {
    !p.is_null()
        && LIVE_STYLES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(p as usize))
}

fn is_live_elem(p: LPVOID) -> bool {
    !p.is_null()
        && LIVE_ELEMS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(p as usize))
}

fn is_live_body_elem(p: LPVOID) -> bool {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        return false;
    };
    LIVE_ELEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&base)
        .is_some_and(|e| e.is_body)
}

fn is_live_coll(p: LPVOID) -> bool {
    !p.is_null()
        && LIVE_COLLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(p as usize))
}

fn is_live_doc(p: LPVOID) -> bool {
    !p.is_null()
        && LIVE_DOCS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(p as usize))
}

fn is_live_doc_persist(p: LPVOID) -> bool {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        return false;
    };
    LIVE_DOCS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&base)
}

fn lookup_style_state(this: LPVOID) -> Option<Arc<Mutex<MimeHtmlState>>> {
    if this.is_null() {
        return None;
    }
    LIVE_STYLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(this as usize))
        .map(|e| Arc::clone(&e.state))
}

fn lookup_elem_snapshot(this: LPVOID) -> Option<(String, bool, String, Arc<Mutex<MimeHtmlState>>)> {
    if this.is_null() {
        return None;
    }
    LIVE_ELEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(this as usize))
        .map(|e| {
            (
                e.tag_name.clone(),
                e.is_body,
                e.src_attr.clone(),
                Arc::clone(&e.state),
            )
        })
}

fn lookup_body_state(p: LPVOID) -> Option<Arc<Mutex<MimeHtmlState>>> {
    let base = (p as usize).checked_sub(size_of::<usize>())?;
    LIVE_ELEMS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&base)
        .filter(|e| e.is_body)
        .map(|e| Arc::clone(&e.state))
}

fn lookup_doc_state(this: LPVOID) -> Option<Arc<Mutex<MimeHtmlState>>> {
    if this.is_null() {
        return None;
    }
    LIVE_DOCS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(this as usize))
        .map(|e| Arc::clone(&e.state))
}

fn lookup_doc_persist_state(p: LPVOID) -> Option<Arc<Mutex<MimeHtmlState>>> {
    let base = (p as usize).checked_sub(size_of::<usize>())?;
    LIVE_DOCS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&base)
        .map(|e| Arc::clone(&e.state))
}

// --- MimeHtmlStyle (IHTMLStyle, 27 slots: 0..7 IDispatch + 7..26) ---

unsafe extern "win64" fn style_qi(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !valid_out_bytes(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() || !valid_bytes(riid.cast(), size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let mut map = LIVE_STYLES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IHTML_STYLE {
        entry.refs = entry.refs.saturating_add(1);
        drop(map);
        ptr::write_unaligned(ppv, this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn style_add_ref(this: LPVOID) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut map = LIVE_STYLES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe extern "win64" fn style_release(this: LPVOID) -> u32 {
    if this.is_null() {
        return 0;
    }
    let removed = {
        let mut map = LIVE_STYLES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.refs <= 1 {
            map.remove(&(this as usize))
        } else {
            entry.refs -= 1;
            return entry.refs;
        }
    };
    drop(removed);
    0
}

unsafe extern "win64" fn style_disp_tinfo_count(this: LPVOID, pct: *mut u32) -> HRESULT {
    if !is_live_style(this) {
        return E_INVALIDARG;
    }
    if pct.is_null() || !valid_out_bytes(pct.cast(), size_of::<u32>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(pct, 0);
    S_OK
}

unsafe extern "win64" fn style_disp_notimpl(
    this: LPVOID,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
    _e: usize,
) -> HRESULT {
    if !is_live_style(this) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn style_put_bg_image(this: LPVOID, v: *const u16) -> HRESULT {
    let Some(state) = lookup_style_state(this) else {
        return E_INVALIDARG;
    };
    let s = match read_bstr_arg(v) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.body_style_bg_image = s;
    g.dirty = true;
    S_OK
}

unsafe extern "win64" fn style_get_bg_image(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some(state) = lookup_style_state(this) else {
        return E_INVALIDARG;
    };
    let s = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .body_style_bg_image
        .clone();
    write_bstr_out(p, &s)
}

fn mime_style_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 27]> = OnceLock::new();
    let ni = style_disp_notimpl as *const () as usize;
    register_vtable_once(&VTBL, || {
        let mut t = [ni; 27];
        t[0] = style_qi as *const () as usize;
        t[1] = style_add_ref as *const () as usize;
        t[2] = style_release as *const () as usize;
        t[3] = style_disp_tinfo_count as *const () as usize;
        t[25] = style_put_bg_image as *const () as usize;
        t[26] = style_get_bg_image as *const () as usize;
        t
    })
}

fn new_mime_style(state: Arc<Mutex<MimeHtmlState>>) -> *mut c_void {
    let header = Box::new(mime_style_vtbl() as usize);
    let addr = (&*header as *const usize) as usize;
    LIVE_STYLES.lock().unwrap_or_else(|e| e.into_inner()).insert(
        addr,
        StyleEntry {
            _header: header,
            refs: 1,
            state,
        },
    );
    addr as *mut c_void
}

// --- MimeHtmlElement (IHTMLElement 94 slots + secondary IHTMLBodyElement 9 slots) ---

unsafe fn elem_add_ref_by_key(primary: usize, require_body: bool) -> u32 {
    let mut map = LIVE_ELEMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&primary) else {
        return 0;
    };
    if require_body && !entry.is_body {
        return 0;
    }
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe fn elem_release_by_key(primary: usize, require_body: bool) -> u32 {
    let removed = {
        let mut map = LIVE_ELEMS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&primary) else {
            return 0;
        };
        if require_body && !entry.is_body {
            return 0;
        }
        if entry.refs <= 1 {
            map.remove(&primary)
        } else {
            entry.refs -= 1;
            return entry.refs;
        }
    };
    drop(removed);
    0
}

unsafe fn elem_qi_by_key(
    primary: usize,
    require_body: bool,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !valid_out_bytes(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if primary == 0 || riid.is_null() || !valid_bytes(riid.cast(), size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let mut map = LIVE_ELEMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&primary) else {
        return E_INVALIDARG;
    };
    if require_body && !entry.is_body {
        return E_INVALIDARG;
    }
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IHTML_ELEMENT {
        entry.refs = entry.refs.saturating_add(1);
        drop(map);
        ptr::write_unaligned(ppv, primary as *mut c_void);
        S_OK
    } else if entry.is_body && iid == IID_IHTML_BODY_ELEMENT {
        entry.refs = entry.refs.saturating_add(1);
        drop(map);
        ptr::write_unaligned(ppv, (primary + size_of::<usize>()) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn elem_qi(this: LPVOID, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    elem_qi_by_key(this as usize, false, riid, ppv)
}

unsafe extern "win64" fn elem_add_ref(this: LPVOID) -> u32 {
    elem_add_ref_by_key(this as usize, false)
}

unsafe extern "win64" fn elem_release(this: LPVOID) -> u32 {
    elem_release_by_key(this as usize, false)
}

unsafe extern "win64" fn elem_disp_tinfo_count(this: LPVOID, pct: *mut u32) -> HRESULT {
    if !is_live_elem(this) {
        return E_INVALIDARG;
    }
    if pct.is_null() || !valid_out_bytes(pct.cast(), size_of::<u32>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(pct, 0);
    S_OK
}

unsafe extern "win64" fn elem_notimpl(
    this: LPVOID,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
) -> HRESULT {
    if !is_live_elem(this) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn elem_set_attribute(
    this: LPVOID,
    name: *const u16,
    val: *const u8,
    _flags: i32,
) -> HRESULT {
    let Some((_, is_body, _, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    if name.is_null() {
        return E_INVALIDARG;
    }
    let Some(key_raw) = read_bstr_checked(name) else {
        return E_INVALIDARG;
    };
    let key = key_raw.to_ascii_lowercase();
    let text = if !val.is_null() && valid_bytes(val, 24, false) {
        let vt = ptr::read_unaligned(val as *const u16);
        if vt == VT_BSTR {
            let p = ptr::read_unaligned(val.add(8) as *const *const u16);
            match read_bstr_arg(p) {
                Ok(s) => s,
                Err(hr) => return hr,
            }
        } else {
            String::new()
        }
    } else if !val.is_null() {
        return E_INVALIDARG;
    } else {
        String::new()
    };
    if is_body {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        if key == "background" {
            g.body_background = text.clone();
        }
        if g.body_attrs.len() < MAX_TAG_ATTRS || g.body_attrs.contains_key(&key) {
            g.body_attrs.insert(key, text);
        }
        g.dirty = true;
    }
    S_OK
}

unsafe extern "win64" fn elem_get_attribute(
    this: LPVOID,
    name: *const u16,
    _flags: i32,
    out: *mut u8,
) -> HRESULT {
    let Some((_, is_body, src_attr, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    if out.is_null() || !valid_out_bytes(out, 24) {
        return E_POINTER;
    }
    VariantInit(out);
    let key = match read_bstr_arg(name) {
        Ok(s) => s.to_ascii_lowercase(),
        Err(hr) => return hr,
    };
    let val = if is_body {
        let g = state.lock().unwrap_or_else(|e| e.into_inner());
        if key == "background" && !g.body_background.is_empty() {
            Some(g.body_background.clone())
        } else {
            g.body_attrs.get(&key).cloned()
        }
    } else if key == "src" && !src_attr.is_empty() {
        Some(src_attr)
    } else {
        None
    };
    if let Some(s) = val {
        let b = alloc_bstr(&s);
        if b.is_null() {
            return E_OUTOFMEMORY;
        }
        ptr::write_unaligned(out as *mut u16, VT_BSTR);
        ptr::write_unaligned(out.add(8) as *mut *mut u16, b);
    }
    S_OK
}

unsafe extern "win64" fn elem_remove_attribute(
    this: LPVOID,
    name: *const u16,
    _flags: i32,
    pf_success: *mut i16,
) -> HRESULT {
    let Some((_, is_body, _, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    if !pf_success.is_null() && !valid_out_bytes(pf_success.cast(), size_of::<i16>()) {
        return E_POINTER;
    }
    let key = match read_bstr_arg(name) {
        Ok(s) => s.to_ascii_lowercase(),
        Err(hr) => return hr,
    };
    let mut removed = false;
    if is_body {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        if key == "background" && !g.body_background.is_empty() {
            g.body_background.clear();
            removed = true;
        }
        if g.body_attrs.remove(&key).is_some() {
            removed = true;
        }
        if removed {
            g.dirty = true;
        }
    }
    if !pf_success.is_null() {
        ptr::write_unaligned(
            pf_success,
            if removed { VARIANT_TRUE } else { VARIANT_FALSE },
        );
    }
    S_OK
}

unsafe extern "win64" fn elem_get_tag_name(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some((tag_name, _, _, _)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    write_bstr_out(p, &tag_name)
}

unsafe extern "win64" fn elem_get_style(this: LPVOID, p: *mut *mut c_void) -> HRESULT {
    let Some((_, is_body, _, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    if p.is_null() || !valid_out_bytes(p.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    if is_body {
        ptr::write_unaligned(p, new_mime_style(state));
    } else {
        write_null_out(p);
    }
    S_OK
}

unsafe extern "win64" fn elem_put_inner_html(this: LPVOID, v: *const u16) -> HRESULT {
    let Some((_, is_body, _, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    let s = match read_bstr_arg(v) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if is_body {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        g.body_inner_text = strip_html_to_text(&s);
        g.body_inner_html = s;
        g.raw_html.clear();
        g.dirty = true;
    }
    S_OK
}

unsafe extern "win64" fn elem_get_inner_html(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some((_, is_body, _, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    let s = if is_body {
        state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .body_inner_html
            .clone()
    } else {
        String::new()
    };
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_put_inner_text(this: LPVOID, v: *const u16) -> HRESULT {
    let Some((_, is_body, _, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    let s = match read_bstr_arg(v) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if is_body {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        g.body_inner_text = s.clone();
        g.body_inner_html = s;
        g.raw_html.clear();
        g.dirty = true;
    }
    S_OK
}

unsafe extern "win64" fn elem_get_inner_text(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some((_, is_body, _, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    let s = if is_body {
        state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .body_inner_text
            .clone()
    } else {
        String::new()
    };
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn elem_get_outer_html(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some((tag_name, is_body, src_attr, state)) = lookup_elem_snapshot(this) else {
        return E_INVALIDARG;
    };
    let out = if is_body {
        let g = state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.body_background.is_empty() {
            format!(
                "<BODY background=\"{}\">{}</BODY>",
                g.body_background, g.body_inner_html
            )
        } else {
            format!("<BODY>{}</BODY>", g.body_inner_html)
        }
    } else if !src_attr.is_empty() {
        format!("<{tag_name} src=\"{src_attr}\">")
    } else {
        format!("<{tag_name}></{tag_name}>")
    };
    write_bstr_out(p, &out)
}

unsafe extern "win64" fn elem_to_string(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    if !is_live_elem(this) {
        return E_INVALIDARG;
    }
    write_bstr_out(p, "[object HTMLElement]")
}

fn mime_elem_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 94]> = OnceLock::new();
    let ni = elem_notimpl as *const () as usize;
    register_vtable_once(&VTBL, || {
        let mut t = [ni; 94];
        t[0] = elem_qi as *const () as usize;
        t[1] = elem_add_ref as *const () as usize;
        t[2] = elem_release as *const () as usize;
        t[3] = elem_disp_tinfo_count as *const () as usize;
        t[7] = elem_set_attribute as *const () as usize;
        t[8] = elem_get_attribute as *const () as usize;
        t[9] = elem_remove_attribute as *const () as usize;
        t[14] = elem_get_tag_name as *const () as usize;
        t[16] = elem_get_style as *const () as usize;
        t[57] = elem_put_inner_html as *const () as usize;
        t[58] = elem_get_inner_html as *const () as usize;
        t[59] = elem_put_inner_text as *const () as usize;
        t[60] = elem_get_inner_text as *const () as usize;
        t[61] = elem_put_inner_html as *const () as usize;
        t[62] = elem_get_outer_html as *const () as usize;
        t[63] = elem_put_inner_text as *const () as usize;
        t[64] = elem_get_inner_text as *const () as usize;
        t[73] = elem_to_string as *const () as usize;
        t
    })
}

// Secondary IHTMLBodyElement vtable (slots 0..8: IUnknown + IDispatch + put/get_background)
unsafe extern "win64" fn body_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        if !ppv.is_null() && valid_out_bytes(ppv.cast(), size_of::<*mut c_void>()) {
            write_null_out(ppv);
        }
        return E_INVALIDARG;
    };
    elem_qi_by_key(base, true, riid, ppv)
}

unsafe extern "win64" fn body_add_ref(p: *mut c_void) -> u32 {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        return 0;
    };
    elem_add_ref_by_key(base, true)
}

unsafe extern "win64" fn body_release(p: *mut c_void) -> u32 {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        return 0;
    };
    elem_release_by_key(base, true)
}

unsafe extern "win64" fn body_disp_tinfo_count(p: *mut c_void, pct: *mut u32) -> HRESULT {
    if !is_live_body_elem(p) {
        return E_INVALIDARG;
    }
    if pct.is_null() || !valid_out_bytes(pct.cast(), size_of::<u32>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(pct, 0);
    S_OK
}

unsafe extern "win64" fn body_notimpl(
    p: *mut c_void,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
) -> HRESULT {
    if !is_live_body_elem(p) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn body_put_background(p: *mut c_void, v: *const u16) -> HRESULT {
    let Some(state) = lookup_body_state(p) else {
        return E_INVALIDARG;
    };
    let s = match read_bstr_arg(v) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.body_background = s.clone();
    if g.body_attrs.len() < MAX_TAG_ATTRS || g.body_attrs.contains_key("background") {
        g.body_attrs.insert("background".to_string(), s);
    }
    g.dirty = true;
    S_OK
}

unsafe extern "win64" fn body_get_background(p: *mut c_void, out: *mut *mut u16) -> HRESULT {
    let Some(state) = lookup_body_state(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() || !valid_out_bytes(out.cast(), size_of::<*mut u16>()) {
        return E_POINTER;
    }
    let bg = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .body_background
        .clone();
    if bg.is_empty() {
        ptr::write_unaligned(out, null_mut());
        return S_OK;
    }
    write_bstr_out(out, &bg)
}

fn mime_body_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    let ni = body_notimpl as *const () as usize;
    register_vtable_once(&VTBL, || {
        [
            body_qi as *const () as usize,
            body_add_ref as *const () as usize,
            body_release as *const () as usize,
            body_disp_tinfo_count as *const () as usize,
            ni,
            ni,
            ni,
            body_put_background as *const () as usize, // slot 7 (0x38)
            body_get_background as *const () as usize, // slot 8 (0x40)
        ]
    })
}

fn new_mime_element(
    tag_name: &str,
    is_body: bool,
    src_attr: String,
    state: Arc<Mutex<MimeHtmlState>>,
) -> *mut c_void {
    let header = Box::new([mime_elem_vtbl() as usize, mime_body_vtbl() as usize]);
    let addr = header.as_ptr() as usize;
    LIVE_ELEMS.lock().unwrap_or_else(|e| e.into_inner()).insert(
        addr,
        ElemEntry {
            _header: header,
            refs: 1,
            tag_name: tag_name.to_ascii_uppercase(),
            is_body,
            src_attr,
            state,
        },
    );
    addr as *mut c_void
}

// --- MimeHtmlCollection (IHTMLElementCollection, 13 slots) ---

unsafe extern "win64" fn coll_qi(
    this: LPVOID,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || !valid_out_bytes(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() || !valid_bytes(riid.cast(), size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let mut map = LIVE_COLLS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IHTML_ELEMENT_COLLECTION {
        entry.refs = entry.refs.saturating_add(1);
        drop(map);
        ptr::write_unaligned(ppv, this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn coll_add_ref(this: LPVOID) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut map = LIVE_COLLS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe extern "win64" fn coll_release(this: LPVOID) -> u32 {
    if this.is_null() {
        return 0;
    }
    let removed = {
        let mut map = LIVE_COLLS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.refs <= 1 {
            map.remove(&(this as usize))
        } else {
            entry.refs -= 1;
            return entry.refs;
        }
    };
    drop(removed);
    0
}

unsafe extern "win64" fn coll_tinfo_count(this: LPVOID, pct: *mut u32) -> HRESULT {
    if !is_live_coll(this) {
        return E_INVALIDARG;
    }
    if pct.is_null() || !valid_out_bytes(pct.cast(), size_of::<u32>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(pct, 0);
    S_OK
}

unsafe extern "win64" fn coll_notimpl(
    this: LPVOID,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
) -> HRESULT {
    if !is_live_coll(this) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn coll_to_string(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    if !is_live_coll(this) {
        return E_INVALIDARG;
    }
    write_bstr_out(p, "[object HTMLCollection]")
}

unsafe extern "win64" fn coll_get_length(this: LPVOID, p: *mut i32) -> HRESULT {
    let len = {
        let map = LIVE_COLLS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get(&(this as usize)) else {
            return E_INVALIDARG;
        };
        entry.items.len() as i32
    };
    if p.is_null() || !valid_out_bytes(p.cast(), size_of::<i32>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(p, len);
    S_OK
}

unsafe extern "win64" fn coll_item(
    this: LPVOID,
    name: *const u8,
    index: *const u8,
    pdisp: *mut *mut c_void,
) -> HRESULT {
    if !is_live_coll(this) {
        return E_INVALIDARG;
    }
    if pdisp.is_null() || !valid_out_bytes(pdisp.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(pdisp);
    let idx = if !name.is_null() && valid_bytes(name, 24, false) {
        let vt = ptr::read_unaligned(name as *const u16);
        if vt == VT_I4 {
            Some(ptr::read_unaligned(name.add(8) as *const i32))
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        if !index.is_null() && valid_bytes(index, 24, false) {
            let vt = ptr::read_unaligned(index as *const u16);
            if vt == VT_I4 {
                Some(ptr::read_unaligned(index.add(8) as *const i32))
            } else {
                None
            }
        } else {
            None
        }
    });
    if let Some(i) = idx {
        if i >= 0 {
            let found = {
                let map = LIVE_COLLS.lock().unwrap_or_else(|e| e.into_inner());
                map.get(&(this as usize)).and_then(|entry| {
                    entry.items.get(i as usize).map(|src| {
                        (entry.tag_name.clone(), src.clone(), Arc::clone(&entry.state))
                    })
                })
            };
            if let Some((tag_name, src, state)) = found {
                let elem = new_mime_element(&tag_name, false, src, state);
                ptr::write_unaligned(pdisp, elem);
            }
        }
    }
    S_OK
}

fn mime_coll_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    let ni = coll_notimpl as *const () as usize;
    register_vtable_once(&VTBL, || {
        [
            coll_qi as *const () as usize,
            coll_add_ref as *const () as usize,
            coll_release as *const () as usize,
            coll_tinfo_count as *const () as usize,
            ni,
            ni,
            ni,
            coll_to_string as *const () as usize,
            ni,
            coll_get_length as *const () as usize,
            ni,
            coll_item as *const () as usize,
            ni,
        ]
    })
}

fn new_mime_collection(
    tag_name: &str,
    items: Vec<String>,
    state: Arc<Mutex<MimeHtmlState>>,
) -> *mut c_void {
    let header = Box::new(mime_coll_vtbl() as usize);
    let addr = (&*header as *const usize) as usize;
    LIVE_COLLS.lock().unwrap_or_else(|e| e.into_inner()).insert(
        addr,
        CollEntry {
            _header: header,
            refs: 1,
            tag_name: tag_name.to_string(),
            items,
            state,
        },
    );
    addr as *mut c_void
}

// --- MimeHtmlDoc (IHTMLDocument2 116 slots + IPersistStreamInit 9 slots) ---

unsafe fn doc_add_ref_by_key(primary: usize) -> u32 {
    let mut map = LIVE_DOCS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&primary) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe fn doc_release_by_key(primary: usize) -> u32 {
    let removed = {
        let mut map = LIVE_DOCS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&primary) else {
            return 0;
        };
        if entry.refs <= 1 {
            map.remove(&primary)
        } else {
            entry.refs -= 1;
            return entry.refs;
        }
    };
    drop(removed);
    0
}

unsafe fn doc_qi_by_key(primary: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() || !valid_out_bytes(ppv.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if primary == 0 || riid.is_null() || !valid_bytes(riid.cast(), size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let mut map = LIVE_DOCS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&primary) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IDispatch
        || iid == IID_IHTML_DOCUMENT
        || iid == IID_IHTML_DOCUMENT2
    {
        entry.refs = entry.refs.saturating_add(1);
        drop(map);
        ptr::write_unaligned(ppv, primary as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStreamInit {
        entry.refs = entry.refs.saturating_add(1);
        drop(map);
        ptr::write_unaligned(ppv, (primary + size_of::<usize>()) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn doc_qi(this: LPVOID, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    doc_qi_by_key(this as usize, riid, ppv)
}

unsafe extern "win64" fn doc_add_ref(this: LPVOID) -> u32 {
    doc_add_ref_by_key(this as usize)
}

unsafe extern "win64" fn doc_release(this: LPVOID) -> u32 {
    doc_release_by_key(this as usize)
}

unsafe extern "win64" fn doc_tinfo_count(this: LPVOID, pct: *mut u32) -> HRESULT {
    if !is_live_doc(this) {
        return E_INVALIDARG;
    }
    if pct.is_null() || !valid_out_bytes(pct.cast(), size_of::<u32>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(pct, 0);
    S_OK
}

unsafe extern "win64" fn doc_get_ids_of_names(
    this: LPVOID,
    _riid: *const Guid,
    _names: *const *const u16,
    cnames: u32,
    _lcid: u32,
    dispids: *mut i32,
) -> HRESULT {
    if !is_live_doc(this) {
        return E_INVALIDARG;
    }
    if !dispids.is_null() && cnames > 0 {
        let Some(bytes) = (cnames as usize).checked_mul(size_of::<i32>()) else {
            return E_POINTER;
        };
        if !valid_out_bytes(dispids.cast(), bytes) {
            return E_POINTER;
        }
        for i in 0..cnames as usize {
            ptr::write_unaligned(dispids.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn doc_invoke(
    this: LPVOID,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut c_void,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    if !is_live_doc(this) {
        return E_INVALIDARG;
    }
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn doc_notimpl(
    this: LPVOID,
    _a: usize,
    _b: usize,
    _c: usize,
    _d: usize,
) -> HRESULT {
    if !is_live_doc(this) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn doc_get_body(this: LPVOID, p: *mut *mut c_void) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    if p.is_null() || !valid_out_bytes(p.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(p, new_mime_element("BODY", true, String::new(), state));
    S_OK
}

unsafe extern "win64" fn doc_get_images(this: LPVOID, p: *mut *mut c_void) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    if p.is_null() || !valid_out_bytes(p.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    let items = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .images
        .clone();
    ptr::write_unaligned(p, new_mime_collection("IMG", items, state));
    S_OK
}

unsafe extern "win64" fn doc_get_embeds(this: LPVOID, p: *mut *mut c_void) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    if p.is_null() || !valid_out_bytes(p.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    let items = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .embeds
        .clone();
    ptr::write_unaligned(p, new_mime_collection("EMBED", items, state));
    S_OK
}

unsafe extern "win64" fn doc_get_empty_collection(this: LPVOID, p: *mut *mut c_void) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    if p.is_null() || !valid_out_bytes(p.cast(), size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    ptr::write_unaligned(p, new_mime_collection("DIV", Vec::new(), state));
    S_OK
}

unsafe extern "win64" fn doc_put_title(this: LPVOID, v: *const u16) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let s = match read_bstr_arg(v) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.title = s;
    g.dirty = true;
    S_OK
}

unsafe extern "win64" fn doc_get_title(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let s = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .title
        .clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_get_ready_state(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let s = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ready_state
        .clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_put_url(this: LPVOID, v: *const u16) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let s = match read_bstr_arg(v) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    state.lock().unwrap_or_else(|e| e.into_inner()).url = s;
    S_OK
}

unsafe extern "win64" fn doc_get_url(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let s = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .url
        .clone();
    write_bstr_out(p, &s)
}

unsafe extern "win64" fn doc_get_mime_type(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    if !is_live_doc(this) {
        return E_INVALIDARG;
    }
    write_bstr_out(p, "HTML Document")
}

unsafe extern "win64" fn doc_get_file_size(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let len = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .serialize_html()
        .len();
    write_bstr_out(p, &len.to_string())
}

unsafe extern "win64" fn doc_write_impl(this: LPVOID, psa: *mut u8, newline: bool) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let mut appended = String::new();
    if !psa.is_null() {
        if !valid_bytes(psa, 24, false) {
            return E_INVALIDARG;
        }
        let mut lb = 0i32;
        let mut ub = -1i32;
        if SafeArrayGetLBound(psa, 1, &mut lb) == S_OK
            && SafeArrayGetUBound(psa, 1, &mut ub) == S_OK
            && ub >= lb
        {
            let count = ((ub as i64) - (lb as i64) + 1).min(MAX_WRITE_ELEMENTS as i64);
            for offset in 0..count {
                let idx = lb.wrapping_add(offset as i32);
                let mut var = [0u8; 24];
                VariantInit(var.as_mut_ptr());
                if SafeArrayGetElement(psa, &idx, var.as_mut_ptr() as *mut c_void) == S_OK {
                    let vt = ptr::read_unaligned(var.as_ptr() as *const u16);
                    if vt == VT_BSTR {
                        let b = ptr::read_unaligned(var.as_ptr().add(8) as *const *const u16);
                        if let Some(s) = read_bstr_checked(b) {
                            if appended.len().saturating_add(s.len()) > MAX_HTML_STREAM_BYTES {
                                let _ = VariantClear(var.as_mut_ptr());
                                return E_OUTOFMEMORY;
                            }
                            appended.push_str(&s);
                        }
                    } else if vt == VT_I4 {
                        let n = ptr::read_unaligned(var.as_ptr().add(8) as *const i32);
                        appended.push_str(&n.to_string());
                    }
                    let _ = VariantClear(var.as_mut_ptr());
                }
            }
        }
    }
    if newline {
        appended.push('\n');
    }
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    let base_html = if g.dirty {
        g.serialize_html()
    } else {
        g.raw_html.clone()
    };
    if base_html.len().saturating_add(appended.len()) > MAX_HTML_STREAM_BYTES {
        return E_OUTOFMEMORY;
    }
    let mut combined = base_html;
    combined.push_str(&appended);
    g.parse_html(&combined);
    g.dirty = true;
    S_OK
}

unsafe extern "win64" fn doc_write(this: LPVOID, psa: *mut u8) -> HRESULT {
    doc_write_impl(this, psa, false)
}

unsafe extern "win64" fn doc_writeln(this: LPVOID, psa: *mut u8) -> HRESULT {
    doc_write_impl(this, psa, true)
}

unsafe extern "win64" fn doc_close(this: LPVOID) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ready_state = "complete".to_string();
    S_OK
}

unsafe extern "win64" fn doc_clear(this: LPVOID) -> HRESULT {
    let Some(state) = lookup_doc_state(this) else {
        return E_INVALIDARG;
    };
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.parse_html("");
    g.dirty = true;
    S_OK
}

unsafe extern "win64" fn doc_to_string(this: LPVOID, p: *mut *mut u16) -> HRESULT {
    if !is_live_doc(this) {
        return E_INVALIDARG;
    }
    write_bstr_out(p, "[object HTMLDocument]")
}

fn mime_doc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 116]> = OnceLock::new();
    let ni = doc_notimpl as *const () as usize;
    register_vtable_once(&VTBL, || {
        let mut t = [ni; 116];
        t[0] = doc_qi as *const () as usize;
        t[1] = doc_add_ref as *const () as usize;
        t[2] = doc_release as *const () as usize;
        t[3] = doc_tinfo_count as *const () as usize;
        t[5] = doc_get_ids_of_names as *const () as usize;
        t[6] = doc_invoke as *const () as usize;
        t[8] = doc_get_empty_collection as *const () as usize;
        t[9] = doc_get_body as *const () as usize;
        t[11] = doc_get_images as *const () as usize;
        t[16] = doc_put_title as *const () as usize;
        t[17] = doc_get_title as *const () as usize;
        t[22] = doc_get_ready_state as *const () as usize;
        t[24] = doc_get_embeds as *const () as usize;
        t[39] = doc_put_url as *const () as usize;
        t[40] = doc_get_url as *const () as usize;
        t[51] = doc_get_mime_type as *const () as usize;
        t[52] = doc_get_file_size as *const () as usize;
        t[58] = doc_get_title as *const () as usize;
        t[59] = doc_write as *const () as usize;
        t[60] = doc_writeln as *const () as usize;
        t[62] = doc_close as *const () as usize;
        t[63] = doc_clear as *const () as usize;
        t[114] = doc_to_string as *const () as usize;
        t
    })
}

// Secondary IPersistStreamInit vtable (9 slots)
unsafe extern "win64" fn doc_ps_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        if !ppv.is_null() && valid_out_bytes(ppv.cast(), size_of::<*mut c_void>()) {
            write_null_out(ppv);
        }
        return E_INVALIDARG;
    };
    doc_qi_by_key(base, riid, ppv)
}

unsafe extern "win64" fn doc_ps_add_ref(p: *mut c_void) -> u32 {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        return 0;
    };
    doc_add_ref_by_key(base)
}

unsafe extern "win64" fn doc_ps_release(p: *mut c_void) -> u32 {
    let Some(base) = (p as usize).checked_sub(size_of::<usize>()) else {
        return 0;
    };
    doc_release_by_key(base)
}

unsafe extern "win64" fn doc_ps_get_class_id(p: *mut c_void, pclsid: *mut Guid) -> HRESULT {
    if !is_live_doc_persist(p) {
        return E_INVALIDARG;
    }
    if pclsid.is_null() || !valid_out_bytes(pclsid.cast(), size_of::<Guid>()) {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_HTML_DOCUMENT);
    S_OK
}

unsafe extern "win64" fn doc_ps_is_dirty(p: *mut c_void) -> HRESULT {
    let Some(state) = lookup_doc_persist_state(p) else {
        return E_INVALIDARG;
    };
    let dirty = state.lock().unwrap_or_else(|e| e.into_inner()).dirty;
    if dirty { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn doc_ps_load(p: *mut c_void, pstm: *mut c_void) -> HRESULT {
    let Some(state) = lookup_doc_persist_state(p) else {
        return E_INVALIDARG;
    };
    if pstm.is_null() {
        return E_INVALIDARG;
    }
    // Read stream outside the document lock using our Arc snapshot so a
    // reentrant guest IStream::Read cannot deadlock or UAF the document.
    let bytes = match istream_read_all(pstm, MAX_HTML_STREAM_BYTES, false) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let html = decode_html_bytes(&bytes);
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.parse_html(&html);
    g.dirty = false;
    S_OK
}

unsafe extern "win64" fn doc_ps_save(
    p: *mut c_void,
    pstm: *mut c_void,
    clear_dirty: BOOL,
) -> HRESULT {
    let Some(state) = lookup_doc_persist_state(p) else {
        return E_INVALIDARG;
    };
    if pstm.is_null() {
        return E_INVALIDARG;
    }
    let bytes = {
        let g = state.lock().unwrap_or_else(|e| e.into_inner());
        g.serialize_html().into_bytes()
    };
    let hr = istream_write_all(pstm, &bytes);
    if hr >= 0 && clear_dirty != FALSE {
        state.lock().unwrap_or_else(|e| e.into_inner()).dirty = false;
    }
    hr
}

unsafe extern "win64" fn doc_ps_get_size_max(p: *mut c_void, pcb: *mut u64) -> HRESULT {
    let Some(state) = lookup_doc_persist_state(p) else {
        return E_INVALIDARG;
    };
    if pcb.is_null() || !valid_out_bytes(pcb.cast(), size_of::<u64>()) {
        return E_POINTER;
    }
    let len = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .serialize_html()
        .len() as u64;
    ptr::write_unaligned(pcb, len);
    S_OK
}

unsafe extern "win64" fn doc_ps_init_new(p: *mut c_void) -> HRESULT {
    let Some(state) = lookup_doc_persist_state(p) else {
        return E_INVALIDARG;
    };
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    g.parse_html("");
    g.dirty = false;
    S_OK
}

fn mime_doc_ps_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            doc_ps_qi as *const () as usize,
            doc_ps_add_ref as *const () as usize,
            doc_ps_release as *const () as usize,
            doc_ps_get_class_id as *const () as usize,
            doc_ps_is_dirty as *const () as usize,
            doc_ps_load as *const () as usize,
            doc_ps_save as *const () as usize,
            doc_ps_get_size_max as *const () as usize,
            doc_ps_init_new as *const () as usize,
        ]
    })
}

fn new_mime_html_doc(state: MimeHtmlState) -> usize {
    let header = Box::new([mime_doc_vtbl() as usize, mime_doc_ps_vtbl() as usize]);
    let addr = header.as_ptr() as usize;
    LIVE_DOCS.lock().unwrap_or_else(|e| e.into_inner()).insert(
        addr,
        DocEntry {
            _header: header,
            refs: 1,
            state: Arc::new(Mutex::new(state)),
        },
    );
    addr
}

fn as_own_mime_doc_state(p_doc: LPVOID) -> Option<Arc<Mutex<MimeHtmlState>>> {
    lookup_doc_state(p_doc)
}

// ---------------------------------------------------------------------------
// Export 1 & 2: HrAthGetFileName / HrAthGetFileNameW
// ---------------------------------------------------------------------------

unsafe fn update_last_open_dir_from_wide(path_units: &[u16]) {
    if path_units.is_empty() {
        return;
    }
    let mut buf = [0u16; MAX_PATH_WCHARS];
    let n = path_units.len().min(MAX_PATH_WCHARS - 1);
    buf[..n].copy_from_slice(&path_units[..n]);
    buf[n] = 0;
    if PathIsDirectoryW(buf.as_ptr()) == FALSE {
        PathRemoveFileSpecW(buf.as_mut_ptr());
    }
    if PathIsDirectoryW(buf.as_ptr()) == FALSE {
        return;
    }
    let len = buf.iter().position(|&u| u == 0).unwrap_or(MAX_PATH_WCHARS);
    if len > 0 {
        super::retail::set_last_open_dir(buf[..len].to_vec());
    }
}

unsafe fn ath_get_file_name_impl(pofn: *mut u8, f_open: BOOL, wide: bool) -> HRESULT {
    if pofn.is_null() || !valid_out_bytes(pofn, OFN_SIZE_V400) {
        return E_INVALIDARG;
    }
    let l_struct_size = ptr::read_unaligned(pofn as *const u32) as usize;
    if l_struct_size == OFN_SIZE_MODERN && !valid_out_bytes(pofn, OFN_SIZE_MODERN) {
        return E_INVALIDARG;
    }
    if !matches!(l_struct_size, OFN_SIZE_V400 | OFN_SIZE_MODERN) {
        // Delegate invalid lStructSize without mutating caller memory so
        // CommDlgExtendedError() records CDERR_STRUCTSIZE accurately.
        let _ = match (wide, f_open != FALSE) {
            (true, true) => GetOpenFileNameW(pofn),
            (true, false) => GetSaveFileNameW(pofn),
            (false, true) => GetOpenFileNameA(pofn),
            (false, false) => GetSaveFileNameA(pofn),
        };
        return E_FAIL;
    }

    // Retail 0x18008cc8d / 0x18008cdaa: if lpstrInitialDir is NULL, seed it
    // from LAST_OPEN_DIR (refreshed via CSIDL_PERSONAL if needed) into a
    // private guest-heap buffer only when it resolves to an existing directory,
    // then restore and free on return.
    let init_dir_ptr = pofn.add(OFN_OFF_INITIAL_DIR) as *mut *const u8;
    let orig_init_dir = ptr::read_unaligned(init_dir_ptr);
    let mut temp_init_buf: LPVOID = null_mut();

    if orig_init_dir.is_null() {
        let dir_units = super::retail::ensure_last_open_dir();
        if !dir_units.is_empty() {
            let mut dir_z = Vec::with_capacity(dir_units.len() + 1);
            dir_z.extend_from_slice(&dir_units);
            dir_z.push(0);
            if PathIsDirectoryW(dir_z.as_ptr()) != FALSE {
                if wide {
                    let bytes_len = dir_z.len() * 2;
                    let raw = CoTaskMemAlloc(bytes_len);
                    if raw.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    ptr::copy_nonoverlapping(dir_z.as_ptr() as *const u8, raw.cast(), bytes_len);
                    temp_init_buf = raw;
                } else {
                    let needed = WideCharToMultiByte(
                        0,
                        0,
                        dir_units.as_ptr(),
                        dir_units.len() as i32,
                        null_mut(),
                        0,
                        null(),
                        null_mut(),
                    );
                    let cap = if needed > 0 {
                        (needed as usize) + 1
                    } else {
                        String::from_utf16_lossy(&dir_units).len() + 1
                    };
                    let raw = CoTaskMemAlloc(cap);
                    if raw.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    let written = WideCharToMultiByte(
                        0,
                        0,
                        dir_units.as_ptr(),
                        dir_units.len() as i32,
                        raw.cast(),
                        (cap - 1) as i32,
                        null(),
                        null_mut(),
                    );
                    if written > 0 && (written as usize) < cap {
                        ptr::write_unaligned(raw.cast::<u8>().add(written as usize), 0);
                    } else {
                        let s = String::from_utf16_lossy(&dir_units);
                        let n = s.len().min(cap - 1);
                        ptr::copy_nonoverlapping(s.as_ptr(), raw.cast(), n);
                        ptr::write_unaligned(raw.cast::<u8>().add(n), 0);
                    }
                    temp_init_buf = raw;
                }
            }
        }
    }

    // Retail 0x18008cc79 / 0x18008cd9f: OR in OFN_NOCHANGEDIR (0x8).
    let flags_ptr = pofn.add(OFN_OFF_FLAGS) as *mut u32;
    let flags = ptr::read_unaligned(flags_ptr);
    ptr::write_unaligned(flags_ptr, flags | OFN_NOCHANGEDIR);
    if !temp_init_buf.is_null() {
        ptr::write_unaligned(init_dir_ptr, temp_init_buf as *const u8);
    }

    let ok = match (wide, f_open != FALSE) {
        (true, true) => GetOpenFileNameW(pofn),
        (true, false) => GetSaveFileNameW(pofn),
        (false, true) => GetOpenFileNameA(pofn),
        (false, false) => GetSaveFileNameA(pofn),
    };

    // Re-validate pofn after guest hook callback before touching its fields.
    if !temp_init_buf.is_null() {
        if valid_out_bytes(pofn, l_struct_size) {
            let cur_init = ptr::read_unaligned(init_dir_ptr);
            if cur_init == temp_init_buf as *const u8 {
                ptr::write_unaligned(init_dir_ptr, null());
            }
        }
        CoTaskMemFree(temp_init_buf);
    }

    if ok == FALSE {
        return E_FAIL;
    }

    if valid_bytes(pofn, l_struct_size, false) {
        let lpstr_file = ptr::read_unaligned(pofn.add(OFN_OFF_FILE) as *const *const u8);
        let n_max_file = ptr::read_unaligned(pofn.add(OFN_OFF_MAXFILE) as *const u32) as usize;
        let scan_limit = n_max_file.min(MAX_SCAN_CHARS);
        if !lpstr_file.is_null() && scan_limit > 0 {
            if wide {
                if let Ok(bytes) = read_terminated_bytes::<2>(lpstr_file as usize, scan_limit) {
                    let units: Vec<u16> = bytes
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    update_last_open_dir_from_wide(&units);
                }
            } else if let Ok(bytes) = read_terminated_bytes::<1>(lpstr_file as usize, scan_limit) {
                if !bytes.is_empty() {
                    let mut wbuf = [0u16; MAX_PATH_WCHARS];
                    let written = MultiByteToWideChar(
                        0,
                        1, // MB_PRECOMPOSED (retail 0x18008cd09)
                        bytes.as_ptr(),
                        bytes.len() as i32,
                        wbuf.as_mut_ptr(),
                        (MAX_PATH_WCHARS - 1) as i32,
                    );
                    if written > 0 {
                        let n = (written as usize).min(MAX_PATH_WCHARS - 1);
                        update_last_open_dir_from_wide(&wbuf[..n]);
                    } else {
                        let s = String::from_utf8_lossy(&bytes);
                        let units: Vec<u16> = s.encode_utf16().collect();
                        update_last_open_dir_from_wide(&units);
                    }
                }
            }
        }
    }

    S_OK
}

/// Retail `HrAthGetFileName` (ord #28, RVA `0x8cc60`).
pub unsafe extern "win64" fn HrAthGetFileName(pofn: *mut u8, f_open: BOOL) -> HRESULT {
    ath_get_file_name_impl(pofn, f_open, false)
}

/// Retail `HrAthGetFileNameW` (ord #29, RVA `0x8cd90`).
pub unsafe extern "win64" fn HrAthGetFileNameW(pofn: *mut u8, f_open: BOOL) -> HRESULT {
    ath_get_file_name_impl(pofn, f_open, true)
}

// ---------------------------------------------------------------------------
// Export 3: MimeEditDocumentFromStream
// ---------------------------------------------------------------------------

/// Retail `MimeEditDocumentFromStream` (ord #43, RVA `0x624f0`, helper
/// `HrCreateSyncTridentFromStream` `0x707c0`).
pub unsafe extern "win64" fn MimeEditDocumentFromStream(
    pstm: LPVOID,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if pstm.is_null() || ppv.is_null() {
        return E_FAIL;
    }
    if !valid_out_bytes(ppv.cast(), size_of::<LPVOID>())
        || ranges_overlap(
            ppv as usize,
            size_of::<LPVOID>(),
            pstm as usize,
            size_of::<usize>(),
        )
    {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(ppv, null_mut());
    if riid.is_null() || !valid_bytes(riid.cast(), size_of::<Guid>(), false) {
        return E_INVALIDARG;
    }
    let Some(target_iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };

    let bytes = match istream_read_all(pstm, MAX_HTML_STREAM_BYTES, true) {
        Ok(b) => b,
        Err(hr) => return hr,
    };

    // Re-check output span after guest IStream callbacks in case of reentry.
    if !valid_out_bytes(ppv.cast(), size_of::<LPVOID>()) {
        return E_INVALIDARG;
    }

    let html = decode_html_bytes(&bytes);
    let mut state = MimeHtmlState::default();
    state.parse_html(&html);
    state.dirty = false;

    let doc = new_mime_html_doc(state);
    let hr = doc_qi_by_key(doc, &target_iid, ppv);
    doc_release_by_key(doc);
    hr
}

// ---------------------------------------------------------------------------
// Export 4: MimeEditGetBackgroundImageUrl
// ---------------------------------------------------------------------------

unsafe fn combine_with_base_url(base: &str, rel: &str) -> String {
    let base_t = base.trim();
    let rel_t = rel.trim();
    if base_t.is_empty() || rel_t.is_empty() {
        return rel_t.to_string();
    }
    if starts_with_ascii_ci(rel_t, "http:")
        || starts_with_ascii_ci(rel_t, "https:")
        || starts_with_ascii_ci(rel_t, "file:")
        || starts_with_ascii_ci(rel_t, "cid:")
        || starts_with_ascii_ci(rel_t, "mhtml:")
        || starts_with_ascii_ci(rel_t, "data:")
        || starts_with_ascii_ci(rel_t, "about:")
    {
        return rel_t.to_string();
    }
    let base_w = to_wide_z(base_t);
    let rel_w = to_wide_z(rel_t);
    let mut cch = 0u32;
    let _ = UrlCombineW(base_w.as_ptr(), rel_w.as_ptr(), null_mut(), &mut cch, 0);
    if cch == 0 || cch as usize > MAX_SCAN_CHARS {
        return rel_t.to_string();
    }
    let mut out = vec![0u16; (cch as usize) + 1];
    let mut len = out.len() as u32;
    if UrlCombineW(base_w.as_ptr(), rel_w.as_ptr(), out.as_mut_ptr(), &mut len, 0) == S_OK {
        let s = from_wide(out.as_ptr());
        if !s.is_empty() {
            return s;
        }
    }
    rel_t.to_string()
}

unsafe fn read_and_cleanup_variant_bstr(var: &[u8; 24]) -> Option<String> {
    let vt = ptr::read_unaligned(var.as_ptr() as *const u16);
    if vt == VT_BSTR {
        let p = ptr::read_unaligned(var.as_ptr().add(8) as *const *mut u16);
        let out = read_bstr_checked(p);
        safe_free_bstr(p);
        out
    } else if vt == 9 || vt == 13 {
        // VT_DISPATCH / VT_UNKNOWN returned by untrusted COM getAttribute:
        // release through validated COM dispatch instead of raw VariantClear.
        let p = ptr::read_unaligned(var.as_ptr().add(8) as *const LPVOID);
        safe_com_release(p);
        None
    } else {
        None
    }
}

unsafe fn extract_background_from_doc(p_doc: LPVOID) -> Option<String> {
    let mut candidate: Option<String> = None;

    // 1. Query IHTMLDocument2::get_body (slot 9).
    let mut p_body_elem: LPVOID = null_mut();
    if safe_com_call(p_doc, 9, &[&mut p_body_elem as *mut LPVOID as u64]) == S_OK
        && !p_body_elem.is_null()
    {
        // Retail mode 0 (0x180081c30): QI IID_IHTMLBodyElement -> get_background (slot 8).
        let mut p_body_iface: LPVOID = null_mut();
        if safe_com_qi(p_body_elem, &IID_IHTML_BODY_ELEMENT, &mut p_body_iface) == S_OK
            && !p_body_iface.is_null()
        {
            let mut bstr: *mut u16 = null_mut();
            if safe_com_call(p_body_iface, 8, &[&mut bstr as *mut *mut u16 as u64]) == S_OK
                && !bstr.is_null()
            {
                if let Some(s) = read_bstr_checked(bstr) {
                    let t = s.trim();
                    if !t.is_empty() {
                        candidate = Some(t.to_string());
                    }
                }
                safe_free_bstr(bstr);
            }
            safe_com_release(p_body_iface);
        }

        // Retail mode 1 (0x180081bdf): IHTMLElement::get_style (slot 16) ->
        // IHTMLStyle::get_backgroundImage (slot 26) -> UnWrapStyleSheetUrl.
        if candidate.is_none() {
            let mut p_style: LPVOID = null_mut();
            if safe_com_call(p_body_elem, 16, &[&mut p_style as *mut LPVOID as u64]) == S_OK
                && !p_style.is_null()
            {
                let mut bstr: *mut u16 = null_mut();
                if safe_com_call(p_style, 26, &[&mut bstr as *mut *mut u16 as u64]) == S_OK
                    && !bstr.is_null()
                {
                    if let Some(s) = read_bstr_checked(bstr) {
                        candidate = unwrap_css_url(&s);
                    }
                    safe_free_bstr(bstr);
                }
                safe_com_release(p_style);
            }
        }

        // Fallback A: IHTMLElement::getAttribute("background", 0, &var) (slot 8).
        if candidate.is_none() {
            let attr_name = alloc_bstr("background");
            if !attr_name.is_null() {
                let mut var = [0u8; 24];
                VariantInit(var.as_mut_ptr());
                if safe_com_call(
                    p_body_elem,
                    8,
                    &[attr_name as u64, 0u64, var.as_mut_ptr() as u64],
                ) == S_OK
                {
                    if let Some(s) = read_and_cleanup_variant_bstr(&var) {
                        let t = s.trim();
                        if !t.is_empty() {
                            candidate = Some(t.to_string());
                        }
                    }
                }
                safe_free_bstr(attr_name);
            }
        }

        // Fallback B: parse outerHTML of body element if still absent.
        if candidate.is_none() {
            let mut bstr_outer: *mut u16 = null_mut();
            if safe_com_call(p_body_elem, 62, &[&mut bstr_outer as *mut *mut u16 as u64]) == S_OK
                && !bstr_outer.is_null()
            {
                if let Some(outer) = read_bstr_checked(bstr_outer) {
                    let mut tmp = MimeHtmlState::default();
                    tmp.parse_html(&outer);
                    candidate = tmp.effective_background_url();
                }
                safe_free_bstr(bstr_outer);
            }
        }

        safe_com_release(p_body_elem);
    }

    // Retail mode 2 (0x180081bc5): stylesheet `body { background-image: url(...) }`.
    let mut own_base = String::new();
    if let Some(own) = as_own_mime_doc_state(p_doc) {
        let g = own.lock().unwrap_or_else(|e| e.into_inner());
        if candidate.is_none() {
            candidate = g.effective_background_url();
        }
        if !g.base_href.is_empty() {
            own_base = g.base_href.clone();
        }
    }

    // Fallback C: IPersistStreamInit::Save for foreign documents with <style> / <body>.
    if candidate.is_none() || own_base.is_empty() {
        if as_own_mime_doc_state(p_doc).is_none() {
            if let Some(html) = read_doc_via_persist_stream(p_doc) {
                let mut tmp = MimeHtmlState::default();
                tmp.parse_html(&html);
                if candidate.is_none() {
                    candidate = tmp.effective_background_url();
                }
                if own_base.is_empty() {
                    own_base = tmp.base_href;
                }
            }
        }
    }

    let raw_url = candidate?;
    let base_url = if !own_base.is_empty() {
        own_base
    } else {
        let mut bstr_url: *mut u16 = null_mut();
        let mut u = String::new();
        if safe_com_call(p_doc, 40, &[&mut bstr_url as *mut *mut u16 as u64]) == S_OK
            && !bstr_url.is_null()
        {
            if let Some(s) = read_bstr_checked(bstr_url) {
                u = s;
            }
            safe_free_bstr(bstr_url);
        }
        u
    };

    let combined = combine_with_base_url(&base_url, &raw_url);
    if combined.trim().is_empty() {
        None
    } else {
        Some(combined)
    }
}

/// Retail `MimeEditGetBackgroundImageUrl` (ord #44, RVA `0x62510`, helper
/// `GetBackgroundImage` `0x7019c`).
pub unsafe extern "win64" fn MimeEditGetBackgroundImageUrl(
    p_unk: LPVOID,
    pbstr_url: *mut *mut u16,
) -> HRESULT {
    if p_unk.is_null()
        || pbstr_url.is_null()
        || !valid_out_bytes(pbstr_url.cast(), size_of::<*mut u16>())
        || ranges_overlap(
            pbstr_url as usize,
            size_of::<*mut u16>(),
            p_unk as usize,
            size_of::<usize>(),
        )
        || !valid_com_slot(p_unk, 0)
    {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pbstr_url, null_mut());

    let mut p_doc: LPVOID = null_mut();
    let qi_hr = safe_com_qi(p_unk, &IID_IHTML_DOCUMENT2, &mut p_doc);
    if qi_hr < 0 || p_doc.is_null() {
        return if qi_hr < 0 { qi_hr } else { E_NOINTERFACE };
    }

    if !valid_out_bytes(pbstr_url.cast(), size_of::<*mut u16>())
        || ranges_overlap(
            pbstr_url as usize,
            size_of::<*mut u16>(),
            p_doc as usize,
            size_of::<usize>(),
        )
    {
        safe_com_release(p_doc);
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pbstr_url, null_mut());

    let found = extract_background_from_doc(p_doc);
    safe_com_release(p_doc);

    if !valid_out_bytes(pbstr_url.cast(), size_of::<*mut u16>()) {
        return E_INVALIDARG;
    }
    match found {
        Some(url) => {
            let b = alloc_bstr(&url);
            if b.is_null() {
                return E_OUTOFMEMORY;
            }
            ptr::write_unaligned(pbstr_url, b);
            S_OK
        }
        None => E_FAIL,
    }
}

// ---------------------------------------------------------------------------
// Export 5: MimeEditCreateMimeDocument
// ---------------------------------------------------------------------------

unsafe fn read_doc_via_persist_stream(p_doc: LPVOID) -> Option<String> {
    let mut p_ps: LPVOID = null_mut();
    if safe_com_qi(p_doc, &IID_IPersistStreamInit, &mut p_ps) != S_OK || p_ps.is_null() {
        return None;
    }
    let stm = memory_stream(&[]);
    if stm.is_null() {
        safe_com_release(p_ps);
        return None;
    }
    let hr = safe_com_call(p_ps, 6, &[stm as u64, FALSE as u64]);
    safe_com_release(p_ps);
    let out = if hr >= 0 {
        match istream_read_all(stm, MAX_HTML_STREAM_BYTES, true) {
            Ok(bytes) if !bytes.is_empty() => Some(decode_html_bytes(&bytes)),
            _ => None,
        }
    } else {
        None
    };
    safe_com_release(stm);
    out
}

unsafe fn extract_document_content(p_doc: LPVOID) -> (String, String, String, String) {
    // Returns (html, plain_text, title, base_url).
    let mut title = String::new();
    let mut bstr_title: *mut u16 = null_mut();
    if safe_com_call(p_doc, 17, &[&mut bstr_title as *mut *mut u16 as u64]) == S_OK
        && !bstr_title.is_null()
    {
        if let Some(s) = read_bstr_checked(bstr_title) {
            title = s;
        }
        safe_free_bstr(bstr_title);
    }

    let mut base_url = String::new();
    let mut bstr_url: *mut u16 = null_mut();
    if safe_com_call(p_doc, 40, &[&mut bstr_url as *mut *mut u16 as u64]) == S_OK
        && !bstr_url.is_null()
    {
        if let Some(s) = read_bstr_checked(bstr_url) {
            base_url = s;
        }
        safe_free_bstr(bstr_url);
    }

    let mut html = read_doc_via_persist_stream(p_doc).unwrap_or_default();
    let mut plain = String::new();

    let mut p_body: LPVOID = null_mut();
    if safe_com_call(p_doc, 9, &[&mut p_body as *mut LPVOID as u64]) == S_OK && !p_body.is_null() {
        let mut bstr_text: *mut u16 = null_mut();
        if safe_com_call(p_body, 60, &[&mut bstr_text as *mut *mut u16 as u64]) == S_OK
            && !bstr_text.is_null()
        {
            if let Some(s) = read_bstr_checked(bstr_text) {
                plain = s;
            }
            safe_free_bstr(bstr_text);
        }
        if html.is_empty() {
            let mut bstr_outer: *mut u16 = null_mut();
            if safe_com_call(p_body, 62, &[&mut bstr_outer as *mut *mut u16 as u64]) == S_OK
                && !bstr_outer.is_null()
            {
                if let Some(s) = read_bstr_checked(bstr_outer) {
                    html = s;
                }
                safe_free_bstr(bstr_outer);
            }
        }
        if html.is_empty() {
            let mut bstr_inner: *mut u16 = null_mut();
            if safe_com_call(p_body, 58, &[&mut bstr_inner as *mut *mut u16 as u64]) == S_OK
                && !bstr_inner.is_null()
            {
                if let Some(s) = read_bstr_checked(bstr_inner) {
                    html = format!("<html><body>{s}</body></html>");
                }
                safe_free_bstr(bstr_inner);
            }
        }
        safe_com_release(p_body);
    }

    if html.is_empty() && !plain.is_empty() {
        html = format!("<html><body>{plain}</body></html>");
    }
    if plain.is_empty() && !html.is_empty() {
        plain = strip_html_to_text(&html);
    }

    // Always extract <base href> (preferring explicit <base href> over get_URL)
    // and fallback <title>, even when get_title returned a non-empty string.
    if let Some(own) = as_own_mime_doc_state(p_doc) {
        let g = own.lock().unwrap_or_else(|e| e.into_inner());
        if title.is_empty() && !g.title.is_empty() {
            title = g.title.clone();
        }
        if !g.base_href.is_empty() {
            base_url = g.base_href.clone();
        }
    } else if !html.is_empty() {
        let mut st = MimeHtmlState::default();
        st.parse_html(&html);
        if title.is_empty() && !st.title.is_empty() {
            title = st.title;
        }
        if !st.base_href.is_empty() {
            base_url = st.base_href;
        }
    }

    (html, plain, title, base_url)
}

struct PackagedResource {
    orig_url: String,
    cid: String,
    content_type: String,
    content_location: String,
    data: Vec<u8>,
}

fn percent_decode_bytes(s: &str, reject_nul: bool) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(val) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                if reject_nul && val == 0 {
                    return None;
                }
                decoded.push(val);
                i += 3;
                continue;
            }
        }
        if reject_nul && b[i] == 0 {
            return None;
        }
        decoded.push(b[i]);
        i += 1;
    }
    Some(decoded)
}

fn file_url_to_guest_path(url: &str) -> Option<String> {
    if !starts_with_ascii_ci(url, "file://") {
        return None;
    }
    let after_scheme = &url[7..];
    let clean = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let body = if let Some(rest) = clean.strip_prefix('/') {
        rest
    } else if starts_with_ascii_ci(clean, "localhost/") {
        &clean[10..]
    } else {
        clean
    };
    let decoded = percent_decode_bytes(body, true)?;
    let raw_path = String::from_utf8_lossy(&decoded).replace('/', "\\");
    // Only allow guest drive-letter paths (e.g. C:\...), never host POSIX,
    // UNC, ADS (extra ':'), control characters, or wildcards.
    let bytes = raw_path.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    for (idx, ch) in raw_path.chars().enumerate() {
        if (ch as u32) < 0x20 || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') {
            return None;
        }
        if ch == ':' && idx != 1 {
            return None;
        }
    }
    let norm = crate::path::normalize(&raw_path);
    let nb = norm.as_bytes();
    if nb.len() >= 4
        && nb[0].is_ascii_alphabetic()
        && nb[1] == b':'
        && nb[2] == b'\\'
        && !norm[2..].contains(':')
    {
        Some(norm)
    } else {
        None
    }
}

unsafe fn read_prop_a(p_msg: LPVOID, h_body: HBODY, header: &[u8]) -> Option<String> {
    if !valid_com_slot(p_msg, 33) {
        return None;
    }
    let mut psz: LPSTR = null_mut();
    if MimeOleGetBodyPropA(p_msg, h_body, header.as_ptr(), 0, &mut psz) == S_OK && !psz.is_null() {
        let out = read_terminated_bytes::<1>(psz as usize, MAX_SCAN_CHARS)
            .ok()
            .map(|b| String::from_utf8_lossy(&b).trim().to_string());
        safe_cotask_free(psz.cast());
        return out.filter(|s| !s.is_empty());
    }
    None
}

unsafe fn find_part_in_src_message(
    p_msg_src: LPVOID,
    target_url: &str,
    max_bytes: usize,
) -> Option<(Vec<u8>, String, Option<String>)> {
    if max_bytes == 0
        || p_msg_src.is_null()
        || !valid_com_slot(p_msg_src, 19)
        || !valid_com_slot(p_msg_src, 16)
        || !valid_com_slot(p_msg_src, 33)
    {
        return None;
    }
    let target_cid = if starts_with_ascii_ci(target_url, "cid:") {
        let raw = &target_url[4..];
        let decoded = percent_decode_bytes(raw, true)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_else(|| raw.to_string());
        Some(decoded.trim_matches(|c| c == '<' || c == '>').to_string())
    } else {
        None
    };
    let target_mhtml_part = if starts_with_ascii_ci(target_url, "mhtml:") {
        target_url.split_once('!').map(|(_, part)| part)
    } else {
        None
    };

    // Depth-first traversal via IMimeMessageTree::GetBody (slot 19).
    let mut root: HBODY = null_mut();
    if safe_com_call(
        p_msg_src,
        19,
        &[IBL_ROOT as u64, 0u64, &mut root as *mut HBODY as u64],
    ) != S_OK
        || root.is_null()
    {
        return None;
    }

    let mut stack = vec![root];
    let mut visited = HashSet::new();
    let mut steps = 0usize;
    while let Some(h) = stack.pop() {
        if steps >= 256 || !visited.insert(h as usize) {
            continue;
        }
        steps += 1;

        let cid_hdr = read_prop_a(p_msg_src, h, b"Content-ID\0");
        let loc_hdr = read_prop_a(p_msg_src, h, b"Content-Location\0");

        let matched = if let Some(ref want_cid) = target_cid {
            cid_hdr
                .as_deref()
                .map(|c| c.trim_matches(|ch| ch == '<' || ch == '>'))
                .is_some_and(|c| c.eq_ignore_ascii_case(want_cid))
        } else {
            let want = target_mhtml_part.unwrap_or(target_url);
            loc_hdr
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case(want))
                || cid_hdr
                    .as_deref()
                    .map(|c| c.trim_matches(|ch| ch == '<' || ch == '>'))
                    .is_some_and(|c| c.eq_ignore_ascii_case(want))
        };

        if matched {
            let mut p_body: LPVOID = null_mut();
            if safe_com_call(
                p_msg_src,
                16,
                &[
                    h as u64,
                    &IID_IMimeBody as *const Guid as u64,
                    &mut p_body as *mut LPVOID as u64,
                ],
            ) == S_OK
                && !p_body.is_null()
            {
                let mut p_stm: LPVOID = null_mut();
                let hr = safe_com_call(
                    p_body,
                    36, // IMimeBody::GetData
                    &[IET_BINARY as u64, &mut p_stm as *mut LPVOID as u64],
                );
                safe_com_release(p_body);
                if hr == S_OK && !p_stm.is_null() {
                    let data = istream_read_all(p_stm, max_bytes, true).ok();
                    safe_com_release(p_stm);
                    if let Some(bytes) = data {
                        let ctype = read_prop_a(p_msg_src, h, b"Content-Type\0")
                            .unwrap_or_else(|| infer_mime_type(target_url).to_string());
                        let clean_cid = cid_hdr
                            .as_deref()
                            .map(|c| c.trim_matches(|ch| ch == '<' || ch == '>').to_string());
                        return Some((bytes, ctype, clean_cid));
                    }
                }
            }
        }

        // Push next sibling and first child.
        let mut next: HBODY = null_mut();
        if safe_com_call(
            p_msg_src,
            19,
            &[IBL_NEXT as u64, h as u64, &mut next as *mut HBODY as u64],
        ) == S_OK
            && !next.is_null()
        {
            stack.push(next);
        }
        let mut child: HBODY = null_mut();
        if safe_com_call(
            p_msg_src,
            19,
            &[IBL_FIRST as u64, h as u64, &mut child as *mut HBODY as u64],
        ) == S_OK
            && !child.is_null()
        {
            stack.push(child);
        }
    }
    None
}

unsafe fn collect_collection_src_urls(p_doc: LPVOID, slot: usize, out: &mut Vec<String>) {
    let mut p_coll: LPVOID = null_mut();
    if safe_com_call(p_doc, slot, &[&mut p_coll as *mut LPVOID as u64]) != S_OK || p_coll.is_null() {
        return;
    }
    let mut len = 0i32;
    if safe_com_call(p_coll, 9, &[&mut len as *mut i32 as u64]) == S_OK && len > 0 {
        let count = (len as usize).min(MAX_EMBEDDED_RESOURCES.saturating_mul(2));
        let attr_src = alloc_bstr("src");
        if !attr_src.is_null() {
            for idx in 0..count {
                let mut v_idx = [0u8; 24];
                ptr::write_unaligned(v_idx.as_mut_ptr() as *mut u16, VT_I4);
                ptr::write_unaligned(v_idx.as_mut_ptr().add(8) as *mut i32, idx as i32);
                let mut p_elem: LPVOID = null_mut();
                if safe_com_call(
                    p_coll,
                    11,
                    &[
                        v_idx.as_ptr() as u64,
                        v_idx.as_ptr() as u64,
                        &mut p_elem as *mut LPVOID as u64,
                    ],
                ) == S_OK
                    && !p_elem.is_null()
                {
                    let mut var = [0u8; 24];
                    VariantInit(var.as_mut_ptr());
                    if safe_com_call(
                        p_elem,
                        8,
                        &[attr_src as u64, 0u64, var.as_mut_ptr() as u64],
                    ) == S_OK
                    {
                        if let Some(s) = read_and_cleanup_variant_bstr(&var) {
                            let t = s.trim();
                            if !t.is_empty() && out.len() < MAX_COLLECTED_URLS {
                                out.push(t.to_string());
                            }
                        }
                    }
                    safe_com_release(p_elem);
                }
            }
            safe_free_bstr(attr_src);
        }
    }
    safe_com_release(p_coll);
}

unsafe fn collect_local_resources(
    p_doc: LPVOID,
    p_msg_src: LPVOID,
    dw_flags: DWORD,
    html: &str,
    base_url: &str,
) -> Vec<PackagedResource> {
    if dw_flags & (MHTML_IMAGES | MHTML_BGSOUNDS | MHTML_ACTIVEMOVIE) == 0 {
        return Vec::new();
    }
    let mut parsed = MimeHtmlState::default();
    parsed.parse_html(html);

    let mut urls: Vec<String> = Vec::new();
    if dw_flags & MHTML_IMAGES != 0 {
        urls.extend(parsed.images.iter().cloned());
        if let Some(bg) = parsed.effective_background_url() {
            urls.push(bg);
        }
        if let Some(live_bg) = extract_background_from_doc(p_doc) {
            urls.push(live_bg);
        }
        if !is_live_doc(p_doc) {
            collect_collection_src_urls(p_doc, 11, &mut urls);
        }
    }
    if dw_flags & MHTML_BGSOUNDS != 0 {
        urls.extend(parsed.bgsounds.iter().cloned());
    }
    if dw_flags & MHTML_ACTIVEMOVIE != 0 {
        urls.extend(parsed.embeds.iter().cloned());
        if !is_live_doc(p_doc) {
            collect_collection_src_urls(p_doc, 24, &mut urls);
        }
    }

    let mut seen = HashSet::new();
    let mut seen_resolved = HashSet::new();
    let mut used_cids = HashSet::new();
    let mut packaged = Vec::new();
    let mut total_bytes = 0usize;

    for orig in urls {
        if packaged.len() >= MAX_EMBEDDED_RESOURCES || total_bytes >= MAX_TOTAL_RESOURCE_BYTES {
            break;
        }
        let trimmed = orig.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_ascii_lowercase()) {
            continue;
        }
        let resolved = combine_with_base_url(base_url, trimmed);
        if !seen_resolved.insert(resolved.to_ascii_lowercase()) {
            continue;
        }
        let remaining = MAX_TOTAL_RESOURCE_BYTES.saturating_sub(total_bytes);
        let cap = MAX_RESOURCE_BYTES.min(remaining);
        if cap == 0 {
            break;
        }

        let mut make_unique_cid = |preferred: Option<String>, fallback_prefix: &str, idx: usize| {
            let base_cid = match preferred {
                Some(raw) => sanitize_cid(&raw, idx),
                None => format!("{fallback_prefix}_{idx}@local"),
            };
            let mut candidate = base_cid.clone();
            let mut suffix = 2usize;
            while !used_cids.insert(candidate.to_ascii_lowercase()) {
                candidate = format!("{base_cid}.{suffix}");
                suffix += 1;
            }
            candidate
        };

        // 1. Resolve from pMsgSrc if provided (cid:, mhtml:, Content-Location).
        if let Some((data, ctype, existing_cid)) =
            find_part_in_src_message(p_msg_src, &resolved, cap)
                .or_else(|| find_part_in_src_message(p_msg_src, trimmed, cap))
        {
            total_bytes = total_bytes.saturating_add(data.len());
            let cid = make_unique_cid(existing_cid, "mimeedit_part", packaged.len() + 1);
            packaged.push(PackagedResource {
                orig_url: trimmed.to_string(),
                cid,
                content_type: ctype,
                content_location: resolved,
                data,
            });
            continue;
        }

        // 2. Strictly guest-local file:// resolution via guest VFS. Never network!
        if let Some(guest_path) = file_url_to_guest_path(&resolved) {
            let wide_path = to_wide_z(&guest_path);
            let mut p_stm: *mut c_void = null_mut();
            let hr = SHCreateStreamOnFileEx(
                wide_path.as_ptr(),
                STGM_READ | STGM_SHARE_DENY_NONE,
                0,
                FALSE,
                null_mut(),
                &mut p_stm,
            );
            if hr == S_OK && !p_stm.is_null() {
                let data = istream_read_all(p_stm, cap, true).ok();
                safe_com_release(p_stm);
                if let Some(bytes) = data {
                    total_bytes = total_bytes.saturating_add(bytes.len());
                    let cid = make_unique_cid(None, "mimeedit_res", packaged.len() + 1);
                    packaged.push(PackagedResource {
                        orig_url: trimmed.to_string(),
                        cid,
                        content_type: infer_mime_type(&guest_path).to_string(),
                        content_location: resolved,
                        data: bytes,
                    });
                }
            }
        }
    }
    packaged
}

fn compose_mime_document(
    html: &str,
    plain: &str,
    title: &str,
    want_html: bool,
    want_plain: bool,
    resources: &[PackagedResource],
) -> Vec<u8> {
    let remapped_html = rewrite_html_resource_urls(html, resources);

    let mut out = String::new();
    out.push_str("MIME-Version: 1.0\r\n");
    if !title.trim().is_empty() {
        out.push_str("Subject: ");
        out.push_str(&sanitize_header_value(title.trim()));
        out.push_str("\r\n");
    }

    let has_resources = !resources.is_empty();
    let alt_boundary = choose_unique_boundary("----=_MimeEdit_Alt", plain, &remapped_html, None);
    let rel_boundary = choose_unique_boundary(
        "----=_MimeEdit_Rel",
        plain,
        &remapped_html,
        Some(&alt_boundary),
    );

    if !has_resources {
        if want_html && want_plain {
            out.push_str(&format!(
                "Content-Type: multipart/alternative; boundary=\"{alt_boundary}\"\r\n\r\n"
            ));
            out.push_str(&format!("--{alt_boundary}\r\n"));
            out.push_str("Content-Type: text/plain; charset=\"utf-8\"\r\n");
            out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
            out.push_str(plain);
            if !plain.ends_with("\r\n") {
                out.push_str("\r\n");
            }
            out.push_str(&format!("--{alt_boundary}\r\n"));
            out.push_str("Content-Type: text/html; charset=\"utf-8\"\r\n");
            out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
            out.push_str(&remapped_html);
            if !remapped_html.ends_with("\r\n") {
                out.push_str("\r\n");
            }
            out.push_str(&format!("--{alt_boundary}--\r\n"));
        } else if want_html {
            out.push_str("Content-Type: text/html; charset=\"utf-8\"\r\n");
            out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
            out.push_str(&remapped_html);
        } else {
            out.push_str("Content-Type: text/plain; charset=\"utf-8\"\r\n");
            out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
            out.push_str(plain);
        }
        return out.into_bytes();
    }

    // multipart/related carrying body + base64 inline related parts.
    let root_type = if want_html && want_plain {
        "multipart/alternative"
    } else if want_plain && !want_html {
        "text/plain"
    } else {
        "text/html"
    };
    out.push_str(&format!(
        "Content-Type: multipart/related; type=\"{root_type}\"; boundary=\"{rel_boundary}\"\r\n\r\n"
    ));

    if want_html && want_plain {
        out.push_str(&format!("--{rel_boundary}\r\n"));
        out.push_str(&format!(
            "Content-Type: multipart/alternative; boundary=\"{alt_boundary}\"\r\n\r\n"
        ));
        out.push_str(&format!("--{alt_boundary}\r\n"));
        out.push_str("Content-Type: text/plain; charset=\"utf-8\"\r\n");
        out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
        out.push_str(plain);
        if !plain.ends_with("\r\n") {
            out.push_str("\r\n");
        }
        out.push_str(&format!("--{alt_boundary}\r\n"));
        out.push_str("Content-Type: text/html; charset=\"utf-8\"\r\n");
        out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
        out.push_str(&remapped_html);
        if !remapped_html.ends_with("\r\n") {
            out.push_str("\r\n");
        }
        out.push_str(&format!("--{alt_boundary}--\r\n"));
    } else if want_html || !want_plain {
        out.push_str(&format!("--{rel_boundary}\r\n"));
        out.push_str("Content-Type: text/html; charset=\"utf-8\"\r\n");
        out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
        out.push_str(&remapped_html);
        if !remapped_html.ends_with("\r\n") {
            out.push_str("\r\n");
        }
    } else {
        out.push_str(&format!("--{rel_boundary}\r\n"));
        out.push_str("Content-Type: text/plain; charset=\"utf-8\"\r\n");
        out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
        out.push_str(plain);
        if !plain.ends_with("\r\n") {
            out.push_str("\r\n");
        }
    }

    for res in resources {
        out.push_str(&format!("--{rel_boundary}\r\n"));
        out.push_str(&format!(
            "Content-Type: {}\r\n",
            sanitize_header_value(&res.content_type)
        ));
        out.push_str("Content-Transfer-Encoding: base64\r\n");
        out.push_str(&format!(
            "Content-ID: <{}>\r\n",
            sanitize_header_value(&res.cid)
        ));
        if !res.content_location.is_empty() {
            out.push_str(&format!(
                "Content-Location: {}\r\n",
                sanitize_header_value(&res.content_location)
            ));
        }
        out.push_str("\r\n");
        out.push_str(&base64_encode_mime(&res.data));
    }
    out.push_str(&format!("--{rel_boundary}--\r\n"));
    out.into_bytes()
}

/// Retail `MimeEditCreateMimeDocument` (ord #42, RVA `0x623d0`, helpers
/// `SaveAsMHTML` `0x71e30`, `CPackager::PackageData` `0x71aa8`).
pub unsafe extern "win64" fn MimeEditCreateMimeDocument(
    p_unk: LPVOID,
    p_msg_src: LPVOID,
    dw_flags: DWORD,
    pp_msg: *mut LPVOID,
) -> HRESULT {
    if p_unk.is_null()
        || pp_msg.is_null()
        || !valid_out_bytes(pp_msg.cast(), size_of::<LPVOID>())
        || ranges_overlap(
            pp_msg as usize,
            size_of::<LPVOID>(),
            p_unk as usize,
            size_of::<usize>(),
        )
        || !valid_com_slot(p_unk, 0)
    {
        return E_INVALIDARG;
    }
    if !p_msg_src.is_null()
        && (ranges_overlap(
            pp_msg as usize,
            size_of::<LPVOID>(),
            p_msg_src as usize,
            size_of::<usize>(),
        ) || !valid_com_slot(p_msg_src, 0))
    {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pp_msg, null_mut());

    // Retain an owning IMimeMessageTree/IMimeMessage reference on p_msg_src
    // before invoking guest callbacks on p_unk/p_doc so reentrant callbacks
    // cannot free p_msg_src under us.
    let mut p_src_tree: LPVOID = null_mut();
    if !p_msg_src.is_null() {
        let mut src_hr = safe_com_qi(p_msg_src, &IID_IMimeMessageTree, &mut p_src_tree);
        if src_hr < 0 || p_src_tree.is_null() {
            src_hr = safe_com_qi(p_msg_src, &IID_IMimeMessage, &mut p_src_tree);
        }
        if src_hr < 0 || p_src_tree.is_null() {
            return if src_hr < 0 { src_hr } else { E_NOINTERFACE };
        }
    }

    let mut p_doc: LPVOID = null_mut();
    let qi_hr = safe_com_qi(p_unk, &IID_IHTML_DOCUMENT2, &mut p_doc);
    if qi_hr < 0 || p_doc.is_null() {
        safe_com_release(p_src_tree);
        return if qi_hr < 0 { qi_hr } else { E_NOINTERFACE };
    }

    if !valid_out_bytes(pp_msg.cast(), size_of::<LPVOID>())
        || ranges_overlap(
            pp_msg as usize,
            size_of::<LPVOID>(),
            p_doc as usize,
            size_of::<usize>(),
        )
        || (!p_src_tree.is_null()
            && ranges_overlap(
                pp_msg as usize,
                size_of::<LPVOID>(),
                p_src_tree as usize,
                size_of::<usize>(),
            ))
    {
        safe_com_release(p_doc);
        safe_com_release(p_src_tree);
        return E_INVALIDARG;
    }

    let (html, plain, title, base_url) = extract_document_content(p_doc);
    let resources = collect_local_resources(p_doc, p_src_tree, dw_flags, &html, &base_url);
    safe_com_release(p_doc);
    safe_com_release(p_src_tree);

    let mut p_msg_out: LPVOID = null_mut();
    let hr_create = MimeOleCreateMessage(null_mut(), &mut p_msg_out);
    if hr_create < 0 || p_msg_out.is_null() {
        return if hr_create < 0 {
            hr_create
        } else {
            E_OUTOFMEMORY
        };
    }

    // Retail 0x18006244b: InitNew (slot 8) on newly created IMimeMessage.
    let hr_init = safe_com_call(p_msg_out, 8, &[]);
    if hr_init < 0 {
        safe_com_release(p_msg_out);
        return hr_init;
    }

    let want_html = (dw_flags & MHTML_HTML) != 0;
    let want_plain = (dw_flags & MHTML_PLAIN) != 0;
    if want_html || want_plain || !resources.is_empty() {
        let mime_bytes =
            compose_mime_document(&html, &plain, &title, want_html, want_plain, &resources);
        let p_stm = memory_stream(&mime_bytes);
        if p_stm.is_null() {
            safe_com_release(p_msg_out);
            return E_OUTOFMEMORY;
        }
        let hr_load = safe_com_call(p_msg_out, 5, &[p_stm as u64]);
        safe_com_release(p_stm);
        if hr_load < 0 {
            safe_com_release(p_msg_out);
            return hr_load;
        }
    }

    // Re-validate pp_msg after COM callbacks in case of reentry.
    if !valid_out_bytes(pp_msg.cast(), size_of::<LPVOID>())
        || ranges_overlap(
            pp_msg as usize,
            size_of::<LPVOID>(),
            p_msg_out as usize,
            size_of::<usize>(),
        )
    {
        safe_com_release(p_msg_out);
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pp_msg, p_msg_out);
    S_OK
}

// ---------------------------------------------------------------------------
// Export 6: MimeEditIsSafeToRun
// ---------------------------------------------------------------------------

fn is_oe_level1_unsafe_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        ".ade"
            | ".adp"
            | ".app"
            | ".asp"
            | ".bas"
            | ".bat"
            | ".cer"
            | ".chm"
            | ".cmd"
            | ".com"
            | ".cpl"
            | ".crt"
            | ".csh"
            | ".dll"
            | ".exe"
            | ".fxp"
            | ".hlp"
            | ".hta"
            | ".inf"
            | ".ins"
            | ".isp"
            | ".its"
            | ".js"
            | ".jse"
            | ".ksh"
            | ".lnk"
            | ".mad"
            | ".maf"
            | ".mag"
            | ".mam"
            | ".maq"
            | ".mar"
            | ".mas"
            | ".mat"
            | ".mau"
            | ".mav"
            | ".maw"
            | ".mda"
            | ".mdb"
            | ".mde"
            | ".mdt"
            | ".mdw"
            | ".mdz"
            | ".msc"
            | ".msh"
            | ".msh1"
            | ".msh2"
            | ".mshxml"
            | ".msi"
            | ".msp"
            | ".mst"
            | ".ocx"
            | ".ops"
            | ".pcd"
            | ".pif"
            | ".prf"
            | ".prg"
            | ".ps1"
            | ".ps1xml"
            | ".ps2"
            | ".ps2xml"
            | ".psc1"
            | ".psc2"
            | ".pst"
            | ".reg"
            | ".scf"
            | ".scr"
            | ".sct"
            | ".shb"
            | ".shs"
            | ".tmp"
            | ".url"
            | ".vb"
            | ".vbe"
            | ".vbs"
            | ".vsmacros"
            | ".vss"
            | ".vst"
            | ".vsw"
            | ".ws"
            | ".wsc"
            | ".wsf"
            | ".wsh"
    )
}

fn valid_attachment_filename(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let bytes = trimmed.as_bytes();
    // Reject illegal Win32 filename characters (allow drive colon at index 1
    // only after an ASCII drive letter, plus slashes).
    for (idx, ch) in trimmed.chars().enumerate() {
        if (ch as u32) < 0x20 || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') {
            return false;
        }
        if ch == ':' && (idx != 1 || !bytes[0].is_ascii_alphabetic()) {
            return false;
        }
    }
    // Must have a non-empty leaf component that is not just a bare drive spec.
    let leaf = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.']);
    !leaf.is_empty() && !leaf.contains(':')
}

/// Retail `MimeEditIsSafeToRun` (ord #45, RVA `0x62590`, helper `IsSafeToRun`
/// `0x6faa4`).
///
/// Returns:
/// - `MIMEEDIT_S_OPENFILE` (`0x000C1750`, `SUCCEEDED`) when the filename is safe.
/// - `MIMEEDIT_E_USERCANCEL` (`0x800C1703`, `FAILED`) when classified dangerous
///   by `shlwapi::AssocIsDangerous` (including registry `EditFlags`) or the
///   OE/Attachment Execution Services high-risk extension table.
/// - `E_FAIL` (`0x80004005`) for empty or malformed paths (matching
///   `IAttachmentExecute::SetFileName` failure in `IsSafeToRun`).
/// - `E_INVALIDARG` (`0x80070057`) for null or unreadable guest pointers.
pub unsafe extern "win64" fn MimeEditIsSafeToRun(_hwnd: HWND, lpsz_path: LPCSTR) -> HRESULT {
    if lpsz_path.is_null() {
        return E_INVALIDARG;
    }
    let Ok(bytes) = read_terminated_bytes::<1>(lpsz_path as usize, MAX_SCAN_CHARS) else {
        return E_INVALIDARG;
    };
    let path = String::from_utf8_lossy(&bytes);
    if !valid_attachment_filename(&path) {
        return E_FAIL;
    }

    // Strip trailing Win32 spaces/dots before checking the extension so
    // spoofed names like "payload.exe." or "script.bat " cannot bypass checks.
    let normalized = path.trim().trim_end_matches([' ', '.']);
    let wide_z = to_wide_z(normalized);
    let ext_ptr = PathFindExtensionW(wide_z.as_ptr());
    if !ext_ptr.is_null() && ptr::read_unaligned(ext_ptr) != 0 {
        if AssocIsDangerous(ext_ptr) != FALSE {
            return MIMEEDIT_E_USERCANCEL;
        }
        let ext = from_wide(ext_ptr);
        if is_oe_level1_unsafe_ext(&ext) {
            return MIMEEDIT_E_USERCANCEL;
        }
    }
    MIMEEDIT_S_OPENFILE
}

// ---------------------------------------------------------------------------
// Export 7: MimeEditViewSource
// ---------------------------------------------------------------------------

struct PendingViewSource {
    tid: std::thread::ThreadId,
    text_units: Vec<u16>,
    initialized_hwnd: Option<usize>,
    edit_ok: bool,
}

struct LiveViewDialog {
    closing: bool,
}

static NEXT_VIEW_TOKEN: AtomicUsize = AtomicUsize::new(1);
static PENDING_VIEW_SOURCE: LazyLock<Mutex<HashMap<usize, PendingViewSource>>> =
    LazyLock::new(Default::default);
static LIVE_VIEW_DIALOGS: LazyLock<Mutex<HashMap<usize, LiveViewDialog>>> =
    LazyLock::new(Default::default);

struct PendingViewGuard(usize);

impl Drop for PendingViewGuard {
    fn drop(&mut self) {
        PENDING_VIEW_SOURCE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

fn is_live_view_dialog(hdlg: HWND) -> bool {
    !hdlg.is_null()
        && LIVE_VIEW_DIALOGS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(hdlg as usize))
}

fn cleanup_view_source_dialog(hwnd: usize) {
    LIVE_VIEW_DIALOGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
}

unsafe fn close_view_source_dialog(hdlg: HWND) {
    let should_destroy = {
        let mut live = LIVE_VIEW_DIALOGS.lock().unwrap_or_else(|e| e.into_inner());
        match live.get_mut(&(hdlg as usize)) {
            Some(entry) if !entry.closing => {
                entry.closing = true;
                true
            }
            _ => false,
        }
    };
    if should_destroy && IsWindow(hdlg) != FALSE {
        DestroyWindow(hdlg);
    }
}

unsafe extern "win64" fn view_source_dlg_proc(
    hdlg: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if hdlg.is_null() {
        return 0;
    }
    match msg {
        wm::INITDIALOG => {
            // Reject forged/spurious WM_INITDIALOG on an already-live dialog.
            if is_live_view_dialog(hdlg) {
                return 0;
            }
            let token = lparam as usize;
            let cur_tid = std::thread::current().id();
            let text_units = {
                let mut pending = PENDING_VIEW_SOURCE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let Some(entry) = pending.get_mut(&token) else {
                    return 0;
                };
                if entry.tid != cur_tid || entry.initialized_hwnd.is_some() {
                    return 0;
                }
                entry.initialized_hwnd = Some(hdlg as usize);
                std::mem::take(&mut entry.text_units)
            };

            let _ = dialog::set_dialog_cleanup(hdlg as usize, cleanup_view_source_dialog);
            LIVE_VIEW_DIALOGS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(hdlg as usize, LiveViewDialog { closing: false });

            let h_edit = dialog::GetDlgItem(hdlg, IDC_VIEW_SOURCE_EDIT);
            if !h_edit.is_null() {
                let limit = text_units
                    .len()
                    .max(0x0010_0000)
                    .min(MAX_VIEW_SOURCE_BYTES);
                SendMessageW(h_edit, EM_EXLIMITTEXT, 0, limit as LPARAM);
                SendMessageW(h_edit, EM_LIMITTEXT, limit as WPARAM, 0);
                let mut wide_z = Vec::with_capacity(text_units.len() + 1);
                wide_z.extend_from_slice(&text_units);
                wide_z.push(0);
                SendMessageW(h_edit, wm::SETTEXT, 0, wide_z.as_ptr() as LPARAM);
                SendMessageW(h_edit, EM_SETSEL, 0, 0);
                if let Some(entry) = PENDING_VIEW_SOURCE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&token)
                {
                    entry.edit_ok = true;
                }
            }
            1
        }
        wm::SIZE => {
            if !is_live_view_dialog(hdlg) || wparam == SIZE_MINIMIZED {
                return 0;
            }
            let h_edit = dialog::GetDlgItem(hdlg, IDC_VIEW_SOURCE_EDIT);
            if !h_edit.is_null() {
                let w = (lparam as usize & 0xFFFF) as i32;
                let h = ((lparam as usize >> 16) & 0xFFFF) as i32;
                MoveWindow(h_edit, 0, 0, w, h, TRUE);
            }
            0
        }
        wm::COMMAND => {
            if !is_live_view_dialog(hdlg) {
                return 0;
            }
            let id = (wparam & 0xFFFF) as u16;
            if id == IDCANCEL_ID {
                close_view_source_dialog(hdlg);
                return 1;
            }
            let h_edit = dialog::GetDlgItem(hdlg, IDC_VIEW_SOURCE_EDIT);
            if !h_edit.is_null() {
                if id == IDM_VIEW_SOURCE_COPY {
                    SendMessageW(h_edit, WM_COPY, 0, 0);
                    return 1;
                }
                if id == IDM_VIEW_SOURCE_SELECTALL {
                    SendMessageW(h_edit, EM_SETSEL, 0, -1);
                    return 1;
                }
            }
            0
        }
        wm::CLOSE => {
            if !is_live_view_dialog(hdlg) {
                return 0;
            }
            close_view_source_dialog(hdlg);
            1
        }
        wm::DESTROY | wm::NCDESTROY => {
            cleanup_view_source_dialog(hdlg as usize);
            0
        }
        _ => 0,
    }
}

fn build_view_source_template() -> Vec<u8> {
    let mut data = Vec::new();
    let style = ws::POPUP | ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;
    data.extend_from_slice(&style.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // dwExtendedStyle
    for w in [1u16, 20, 20, 320, 220, 0, 0] {
        data.extend_from_slice(&w.to_le_bytes());
    }
    for u in to_wide_z("Message Source") {
        data.extend_from_slice(&u.to_le_bytes());
    }
    // DWORD align before child DLGITEMTEMPLATE.
    data.resize(data.len().next_multiple_of(4), 0);
    let edit_style = ws::CHILD
        | ws::VISIBLE
        | ws::VSCROLL
        | ws::HSCROLL
        | ES_MULTILINE
        | ES_READONLY
        | ES_AUTOVSCROLL
        | ES_AUTOHSCROLL;
    data.extend_from_slice(&edit_style.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // dwExtendedStyle
    for w in [0u16, 0, 320, 220, IDC_VIEW_SOURCE_EDIT as u16] {
        data.extend_from_slice(&w.to_le_bytes());
    }
    for u in to_wide_z("RichEdit20W") {
        data.extend_from_slice(&u.to_le_bytes());
    }
    // Empty initial control text + 0 creation data bytes.
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data
}

/// Retail `MimeEditViewSource` (ord #46, RVA `0x625f0`, helper
/// `CViewSource::ViewSource` `0x6f168`).
pub unsafe extern "win64" fn MimeEditViewSource(hwnd: HWND, p_msg: LPVOID) -> HRESULT {
    if !hwnd.is_null() && IsWindow(hwnd) == FALSE {
        return E_INVALIDARG;
    }

    // Read raw RFC-2822 message source outside any dialog/module locks.
    let mut source_units: Vec<u16> = Vec::new();
    if !p_msg.is_null() {
        if !valid_com_slot(p_msg, 0) {
            return E_INVALIDARG;
        }
        let mut p_msg_iface: LPVOID = null_mut();
        let qi_hr = safe_com_qi(p_msg, &IID_IMimeMessage, &mut p_msg_iface);
        if qi_hr < 0 || p_msg_iface.is_null() {
            return if qi_hr < 0 { qi_hr } else { E_NOINTERFACE };
        }
        if !valid_com_slot(p_msg_iface, 9) {
            safe_com_release(p_msg_iface);
            return E_INVALIDARG;
        }
        let mut p_stm: LPVOID = null_mut();
        let hr = safe_com_call(p_msg_iface, 9, &[&mut p_stm as *mut LPVOID as u64, 0u64]);
        safe_com_release(p_msg_iface);
        if hr == MIME_E_NOT_FOUND {
            // Empty/unpopulated IMimeMessage has no source bytes yet.
        } else if hr < 0 {
            return hr;
        } else if !p_stm.is_null() {
            let bytes_res = istream_read_all(p_stm, MAX_VIEW_SOURCE_BYTES, true);
            safe_com_release(p_stm);
            let bytes = match bytes_res {
                Ok(b) => b,
                Err(e) => return e,
            };
            let text = decode_html_bytes(&bytes);
            source_units = text.encode_utf16().collect();
        }
        // Re-check owner window after guest COM callbacks.
        if !hwnd.is_null() && IsWindow(hwnd) == FALSE {
            return E_INVALIDARG;
        }
    }

    ensure_richedit10_class();
    // RichEdit may already have been registered by another viewer or DLL.
    // Only reuse our own Unicode class, never a guest name collision.
    let class_name = user32::class::ClassName::Name("RichEdit20W".to_string());
    if user32::class::find(&class_name).is_none() {
        register_richedit_class("RichEdit20W", true);
    }
    let expected = user32::register_typed_host_wndproc(crate::misc::riched20::richedit_wndproc_w);
    if !user32::class::find(&class_name).is_some_and(|cls| {
        cls.unicode && cls.wndproc.load(Ordering::Acquire) == expected
    }) {
        return MIMEEDIT_E_CANTLOADRICHEDIT;
    }

    let token = NEXT_VIEW_TOKEN.fetch_add(1, Ordering::Relaxed);
    PENDING_VIEW_SOURCE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            token,
            PendingViewSource {
                tid: std::thread::current().id(),
                text_units: source_units,
                initialized_hwnd: None,
                edit_ok: false,
            },
        );
    let _pending_guard = PendingViewGuard(token);

    let tmpl = build_view_source_template();
    let proc = user32::register_typed_host_wndproc(view_source_dlg_proc);
    let hdlg = dialog::create_modeless_dialog(
        null_mut(),
        tmpl.as_ptr(),
        tmpl.len(),
        hwnd,
        proc,
        token as LPARAM,
    );
    let init_state = PENDING_VIEW_SOURCE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token);
    let (init_hwnd, edit_ok) = init_state
        .map(|st| (st.initialized_hwnd, st.edit_ok))
        .unwrap_or((None, false));

    if hdlg.is_null()
        || init_hwnd != Some(hdlg as usize)
        || !edit_ok
        || IsWindow(hdlg) == FALSE
        || !is_live_view_dialog(hdlg)
    {
        if !hdlg.is_null() && IsWindow(hdlg) != FALSE {
            DestroyWindow(hdlg);
        }
        if !hdlg.is_null() {
            cleanup_view_source_dialog(hdlg as usize);
        }
        return if !hdlg.is_null() && !edit_ok {
            MIMEEDIT_E_CANTLOADRICHEDIT
        } else {
            E_OUTOFMEMORY
        };
    }

    ShowWindow(hdlg, SW_SHOW);
    S_OK
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{
        CreateDirectoryW, CreateFileW, DeleteFileW, GetTempPathW, RemoveDirectoryW, WriteFile,
        FILE_ATTRIBUTE_NORMAL,
    };
    use crate::kernel32::threads::CloseHandle;
    use crate::misc::comdlg32::CommDlgExtendedError;
    use crate::misc::inetcomm::retail::HrGetLastOpenFileDirectoryW;
    use crate::misc::inetcomm::IID_IStream;
    use crate::user32::window::{FindWindowW, GetWindowTextW, SetWindowLongPtrW};
    use std::sync::atomic::AtomicBool;

    const OFN_ENABLEHOOK: u32 = 0x0000_0020;
    const IDOK: usize = 1;
    const IDCANCEL: usize = 2;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;

    static HOOK_SAW_NOCHANGEDIR: AtomicBool = AtomicBool::new(false);
    static HOOK_SAW_INIT_DIR: AtomicBool = AtomicBool::new(false);
    static HOOK_REENTERED_DIR: AtomicBool = AtomicBool::new(false);

    unsafe extern "win64" fn ofn_accept_hook_w(
        hdlg: HWND,
        msg: u32,
        _wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::INITDIALOG && lp != 0 {
            let ofn = lp as *const u8;
            let flags = ptr::read_unaligned(ofn.add(OFN_OFF_FLAGS) as *const u32);
            if flags & OFN_NOCHANGEDIR != 0 {
                HOOK_SAW_NOCHANGEDIR.store(true, Ordering::Relaxed);
            }
            let init_dir = ptr::read_unaligned(ofn.add(OFN_OFF_INITIAL_DIR) as *const *const u16);
            if !init_dir.is_null() {
                HOOK_SAW_INIT_DIR.store(true, Ordering::Relaxed);
            }
            // Re-enter HrGetLastOpenFileDirectoryW inside the hook to verify lock-free reentry.
            let mut dir_buf = [0u16; MAX_PATH_WCHARS];
            if HrGetLastOpenFileDirectoryW(MAX_PATH_WCHARS as i32, dir_buf.as_mut_ptr()) == S_OK {
                HOOK_REENTERED_DIR.store(true, Ordering::Relaxed);
            }
            SendMessageW(hdlg, wm::COMMAND, IDOK, 0);
            return 1;
        }
        0
    }

    unsafe extern "win64" fn ofn_cancel_hook_a(
        hdlg: HWND,
        msg: u32,
        _wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::INITDIALOG && lp != 0 {
            let ofn = lp as *const u8;
            let init_dir = ptr::read_unaligned(ofn.add(OFN_OFF_INITIAL_DIR) as *const *const u8);
            if !init_dir.is_null() {
                HOOK_SAW_INIT_DIR.store(true, Ordering::Relaxed);
            }
            SendMessageW(hdlg, wm::COMMAND, IDCANCEL, 0);
            return 1;
        }
        0
    }

    #[test]
    fn mime_edit_document_bg_and_create_mime_roundtrip() {
        unsafe {
            let html = b"<html><head><title>Mime115 Test</title><base href=\"https://example.invalid/mail/\"></head><body background=\"bg/tile.png\"><p>Hello <b>World</b></p><img src=\"cid:logo@local\"></body></html>";
            let stm = memory_stream(html);
            assert!(!stm.is_null());

            // Null / bad argument checks.
            let mut doc: LPVOID = null_mut();
            assert_eq!(
                MimeEditDocumentFromStream(null_mut(), &IID_IHTML_DOCUMENT2, &mut doc),
                E_FAIL
            );
            assert_eq!(
                MimeEditDocumentFromStream(stm, &IID_IHTML_DOCUMENT2, null_mut()),
                E_FAIL
            );
            assert_eq!(
                MimeEditDocumentFromStream(stm, null(), &mut doc),
                E_INVALIDARG
            );
            // Unsupported interface returns E_NOINTERFACE.
            assert_eq!(
                MimeEditDocumentFromStream(stm, &IID_IStream, &mut doc),
                E_NOINTERFACE
            );
            assert!(doc.is_null());

            // Parse into IHTMLDocument2.
            assert_eq!(
                MimeEditDocumentFromStream(stm, &IID_IHTML_DOCUMENT2, &mut doc),
                S_OK
            );
            assert!(!doc.is_null());
            safe_com_release(stm);

            // Verify MimeEditGetBackgroundImageUrl combines <base href> + <body background>.
            let mut bstr_bg: *mut u16 = null_mut();
            assert_eq!(MimeEditGetBackgroundImageUrl(null_mut(), &mut bstr_bg), E_INVALIDARG);
            assert_eq!(MimeEditGetBackgroundImageUrl(doc, null_mut()), E_INVALIDARG);
            assert_eq!(MimeEditGetBackgroundImageUrl(doc, &mut bstr_bg), S_OK);
            assert!(!bstr_bg.is_null());
            assert_eq!(from_wide(bstr_bg), "https://example.invalid/mail/bg/tile.png");
            SysFreeString(bstr_bg);

            // Verify CSS style background-image + "none" handling on a fresh doc.
            let css_html = b"<html><head><style>body { background-image: url('cid:paper@local'); }</style></head><body>Text</body></html>";
            let stm_css = memory_stream(css_html);
            let mut doc_css: LPVOID = null_mut();
            assert_eq!(
                MimeEditDocumentFromStream(stm_css, &IID_IHTML_DOCUMENT2, &mut doc_css),
                S_OK
            );
            safe_com_release(stm_css);
            let mut bstr_css: *mut u16 = null_mut();
            assert_eq!(MimeEditGetBackgroundImageUrl(doc_css, &mut bstr_css), S_OK);
            assert_eq!(from_wide(bstr_css), "cid:paper@local");
            SysFreeString(bstr_css);
            safe_com_release(doc_css);

            // Document with no background returns E_FAIL and NULL out pointer.
            let no_bg_html = b"<html><body style=\"background-image: none\">Plain</body></html>";
            let stm_nobg = memory_stream(no_bg_html);
            let mut doc_nobg: LPVOID = null_mut();
            assert_eq!(
                MimeEditDocumentFromStream(stm_nobg, &IID_IHTML_DOCUMENT2, &mut doc_nobg),
                S_OK
            );
            safe_com_release(stm_nobg);
            let mut bstr_none: *mut u16 = 1usize as *mut u16;
            assert_eq!(MimeEditGetBackgroundImageUrl(doc_nobg, &mut bstr_none), E_FAIL);
            assert!(bstr_none.is_null());
            safe_com_release(doc_nobg);

            // Build source IMimeMessage containing cid:logo@local, then call MimeEditCreateMimeDocument.
            let src_raw = concat!(
                "MIME-Version: 1.0\r\n",
                "Content-Type: multipart/related; boundary=\"src_b\"\r\n\r\n",
                "--src_b\r\n",
                "Content-Type: text/html\r\n\r\n",
                "<p>src</p>\r\n",
                "--src_b\r\n",
                "Content-Type: image/png\r\n",
                "Content-ID: <logo@local>\r\n",
                "Content-Transfer-Encoding: base64\r\n\r\n",
                "iVBORw0K\r\n",
                "--src_b--\r\n"
            );
            let mut p_src_msg: LPVOID = null_mut();
            assert_eq!(MimeOleCreateMessage(null_mut(), &mut p_src_msg), S_OK);
            let stm_src = memory_stream(src_raw.as_bytes());
            assert_eq!(safe_com_call(p_src_msg, 5, &[stm_src as u64]), S_OK);
            safe_com_release(stm_src);

            let mut p_out_msg: LPVOID = null_mut();
            assert_eq!(
                MimeEditCreateMimeDocument(null_mut(), null_mut(), MHTML_HTML, &mut p_out_msg),
                E_INVALIDARG
            );
            assert_eq!(
                MimeEditCreateMimeDocument(
                    doc,
                    p_src_msg,
                    MHTML_HTML | MHTML_PLAIN | MHTML_IMAGES,
                    &mut p_out_msg
                ),
                S_OK
            );
            assert!(!p_out_msg.is_null());

            // Verify generated IMimeMessage has both HTML and plain bodies plus the related PNG part.
            let mut p_msg_iface: LPVOID = null_mut();
            assert_eq!(safe_com_qi(p_out_msg, &IID_IMimeMessage, &mut p_msg_iface), S_OK);
            safe_com_release(p_msg_iface);

            let mut p_html_stm: LPVOID = null_mut();
            let mut h_html: HBODY = null_mut();
            assert_eq!(
                safe_com_call(
                    p_out_msg,
                    43, // GetTextBody
                    &[
                        2u64, // TXT_HTML
                        6u64, // IET_INETCSET
                        &mut p_html_stm as *mut LPVOID as u64,
                        &mut h_html as *mut HBODY as u64,
                    ],
                ),
                S_OK
            );
            let html_out = String::from_utf8_lossy(
                &istream_read_all(p_html_stm, MAX_HTML_STREAM_BYTES, true).unwrap(),
            )
            .to_string();
            assert!(html_out.contains("Hello <b>World</b>"));
            safe_com_release(p_html_stm);

            let mut p_plain_stm: LPVOID = null_mut();
            let mut h_plain: HBODY = null_mut();
            assert_eq!(
                safe_com_call(
                    p_out_msg,
                    43,
                    &[
                        1u64, // TXT_PLAIN
                        6u64, // IET_INETCSET
                        &mut p_plain_stm as *mut LPVOID as u64,
                        &mut h_plain as *mut HBODY as u64,
                    ],
                ),
                S_OK
            );
            let plain_out = String::from_utf8_lossy(
                &istream_read_all(p_plain_stm, MAX_HTML_STREAM_BYTES, true).unwrap(),
            )
            .to_string();
            assert!(plain_out.contains("Hello World"));
            safe_com_release(p_plain_stm);

            let mut body_count = 0u32;
            assert_eq!(
                safe_com_call(
                    p_out_msg,
                    22,
                    &[u64::MAX, 1u64, &mut body_count as *mut u32 as u64],
                ),
                S_OK
            );
            assert!(body_count >= 5);

            // Verify MimeEditViewSource displays the generated message source in a modeless RichEdit dialog.
            assert_eq!(MimeEditViewSource(null_mut(), p_out_msg), S_OK);
            let title_w = to_wide_z("Message Source");
            let hdlg = FindWindowW(null(), title_w.as_ptr());
            assert!(!hdlg.is_null());
            let h_edit = dialog::GetDlgItem(hdlg, IDC_VIEW_SOURCE_EDIT);
            assert!(!h_edit.is_null());
            let mut text_buf = vec![0u16; 4096];
            let len = GetWindowTextW(h_edit, text_buf.as_mut_ptr(), text_buf.len() as i32);
            assert!(len > 0);
            let shown = from_wide(text_buf.as_ptr());
            assert!(shown.contains("MIME-Version: 1.0"));
            assert!(shown.contains("Subject: Mime115 Test"));
            assert!(shown.contains("cid:logo@local"));
            // Select-all command & close cleanup.
            SendMessageW(hdlg, wm::COMMAND, IDM_VIEW_SOURCE_SELECTALL as WPARAM, 0);
            SendMessageW(hdlg, wm::CLOSE, 0, 0);
            assert_eq!(IsWindow(hdlg), FALSE);

            safe_com_release(p_out_msg);
            safe_com_release(p_src_msg);
            safe_com_release(doc);
        }
    }

    #[test]
    fn mime_edit_is_safe_to_run_policy() {
        unsafe {
            assert_eq!(MimeEditIsSafeToRun(null_mut(), null()), E_INVALIDARG);
            assert_eq!(MimeEditIsSafeToRun(null_mut(), b"\0".as_ptr()), E_FAIL);
            assert_eq!(MimeEditIsSafeToRun(null_mut(), b"bad*name.txt\0".as_ptr()), E_FAIL);
            assert_eq!(
                MimeEditIsSafeToRun(null_mut(), b"report.txt\0".as_ptr()),
                MIMEEDIT_S_OPENFILE
            );
            assert_eq!(
                MimeEditIsSafeToRun(null_mut(), b"C:\\docs\\photo.png\0".as_ptr()),
                MIMEEDIT_S_OPENFILE
            );
            assert_eq!(
                MimeEditIsSafeToRun(null_mut(), b"installer.exe\0".as_ptr()),
                MIMEEDIT_E_USERCANCEL
            );
            assert_eq!(
                MimeEditIsSafeToRun(null_mut(), b"spoofed.exe. \0".as_ptr()),
                MIMEEDIT_E_USERCANCEL
            );
            assert_eq!(
                MimeEditIsSafeToRun(null_mut(), b"macro.vbs\0".as_ptr()),
                MIMEEDIT_E_USERCANCEL
            );
            assert_eq!(
                MimeEditIsSafeToRun(null_mut(), b"help.chm\0".as_ptr()),
                MIMEEDIT_E_USERCANCEL
            );
        }
    }

    #[test]
    fn hr_ath_get_file_name_open_save_and_unaligned() {
        unsafe {
            assert_eq!(HrAthGetFileName(null_mut(), TRUE), E_INVALIDARG);
            assert_eq!(HrAthGetFileNameW(null_mut(), TRUE), E_INVALIDARG);

            // Create a guest VFS directory and file via Win32 temp path APIs.
            let mut temp_root = [0u16; MAX_PATH_WCHARS];
            let tlen = GetTempPathW(MAX_PATH_WCHARS as u32, temp_root.as_mut_ptr()) as usize;
            assert!(tlen > 0 && tlen < MAX_PATH_WCHARS - 64);
            let mut dir_win = from_wide(temp_root.as_ptr());
            let _temp = crate::path::tests::temp_mount(dir_win.trim_end_matches('\\'));
            if !dir_win.ends_with('\\') {
                dir_win.push('\\');
            }
            dir_win.push_str("mime115_native_dir");
            let file_win = format!("{dir_win}\\note.txt");
            let dir_z = to_wide_z(&dir_win);
            let file_z = to_wide_z(&file_win);
            let _ = CreateDirectoryW(dir_z.as_ptr(), null_mut());
            let h = CreateFileW(
                file_z.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h, crate::types::INVALID_HANDLE_VALUE);
            let payload = b"hello mime115";
            let mut written = 0u32;
            assert_eq!(
                WriteFile(
                    h,
                    payload.as_ptr().cast(),
                    payload.len() as u32,
                    &mut written,
                    null_mut(),
                ),
                TRUE
            );
            CloseHandle(h);

            // Place OPENFILENAMEW at an intentionally unaligned (+1) offset.
            let mut raw_ofn = [0u8; OFN_SIZE_MODERN + 8];
            let ofn = raw_ofn.as_mut_ptr().add(1);
            let mut file_buf = [0u16; MAX_PATH_WCHARS];
            file_buf[..file_z.len()].copy_from_slice(&file_z);

            ptr::write_unaligned(ofn as *mut u32, OFN_SIZE_MODERN as u32);
            ptr::write_unaligned(ofn.add(OFN_OFF_FILE) as *mut *mut u16, file_buf.as_mut_ptr());
            ptr::write_unaligned(ofn.add(0x38) as *mut u32, MAX_PATH_WCHARS as u32);
            ptr::write_unaligned(ofn.add(OFN_OFF_FLAGS) as *mut u32, OFN_ENABLEHOOK);
            let hook_addr = user32::register_typed_host_wndproc(ofn_accept_hook_w);
            ptr::write_unaligned(ofn.add(0x78) as *mut usize, hook_addr);

            HOOK_SAW_NOCHANGEDIR.store(false, Ordering::Relaxed);
            HOOK_SAW_INIT_DIR.store(false, Ordering::Relaxed);
            HOOK_REENTERED_DIR.store(false, Ordering::Relaxed);

            assert_eq!(HrAthGetFileNameW(ofn, TRUE), S_OK);
            assert!(HOOK_SAW_NOCHANGEDIR.load(Ordering::Relaxed));
            assert!(HOOK_REENTERED_DIR.load(Ordering::Relaxed));
            // Temporary lpstrInitialDir restored to NULL after call.
            assert!(ptr::read_unaligned(ofn.add(OFN_OFF_INITIAL_DIR) as *const *const u16).is_null());

            // Verify LAST_OPEN_DIR updated to dir_win.
            let mut last_dir = [0u16; MAX_PATH_WCHARS];
            assert_eq!(
                HrGetLastOpenFileDirectoryW(MAX_PATH_WCHARS as i32, last_dir.as_mut_ptr()),
                S_OK
            );
            assert!(from_wide(last_dir.as_ptr()).eq_ignore_ascii_case(&dir_win));

            // Now test ANSI Save dialog with null lpstrInitialDir + cancel hook:
            // verifies LAST_OPEN_DIR seeding into lpstrInitialDir, OFN_NOCHANGEDIR, and E_FAIL on cancel.
            HOOK_SAW_INIT_DIR.store(false, Ordering::Relaxed);
            let mut raw_a = [0u8; OFN_SIZE_MODERN + 8];
            let ofn_a = raw_a.as_mut_ptr().add(3);
            let mut file_a = [0u8; MAX_PATH_WCHARS];
            let init_a = b"note.txt\0";
            file_a[..init_a.len()].copy_from_slice(init_a);

            ptr::write_unaligned(ofn_a as *mut u32, OFN_SIZE_MODERN as u32);
            ptr::write_unaligned(ofn_a.add(OFN_OFF_FILE) as *mut *mut u8, file_a.as_mut_ptr());
            ptr::write_unaligned(ofn_a.add(0x38) as *mut u32, MAX_PATH_WCHARS as u32);
            ptr::write_unaligned(ofn_a.add(OFN_OFF_FLAGS) as *mut u32, OFN_ENABLEHOOK);
            let cancel_addr = user32::register_typed_host_wndproc(ofn_cancel_hook_a);
            ptr::write_unaligned(ofn_a.add(0x78) as *mut usize, cancel_addr);

            assert_eq!(HrAthGetFileName(ofn_a, FALSE), E_FAIL);
            assert!(HOOK_SAW_INIT_DIR.load(Ordering::Relaxed));
            assert!(ptr::read_unaligned(ofn_a.add(OFN_OFF_INITIAL_DIR) as *const *const u8).is_null());
            assert_ne!(
                ptr::read_unaligned(ofn_a.add(OFN_OFF_FLAGS) as *const u32) & OFN_NOCHANGEDIR,
                0
            );

            let _ = DeleteFileW(file_z.as_ptr());
            let _ = RemoveDirectoryW(dir_z.as_ptr());
        }
    }

    unsafe extern "win64" fn noop_dlg_proc(
        _hdlg: HWND,
        _msg: u32,
        _wp: WPARAM,
        _lp: LPARAM,
    ) -> LRESULT {
        0
    }

    #[test]
    fn hardened_com_ownership_forged_copies_and_aliasing() {
        unsafe {
            let html = b"<html><body background=\"bg.png\"><img src=\"a.png\"></body></html>";
            let stm = memory_stream(html);
            let mut doc: LPVOID = null_mut();
            assert_eq!(
                MimeEditDocumentFromStream(stm, &IID_IHTML_DOCUMENT2, &mut doc),
                S_OK
            );
            safe_com_release(stm);

            let mut p_ps: LPVOID = null_mut();
            assert_eq!(safe_com_qi(doc, &IID_IPersistStreamInit, &mut p_ps), S_OK);
            let mut p_body: LPVOID = null_mut();
            assert_eq!(
                safe_com_call(doc, 9, &[&mut p_body as *mut LPVOID as u64]),
                S_OK
            );
            let mut p_body_iface: LPVOID = null_mut();
            assert_eq!(
                safe_com_qi(p_body, &IID_IHTML_BODY_ELEMENT, &mut p_body_iface),
                S_OK
            );
            let mut p_style: LPVOID = null_mut();
            assert_eq!(
                safe_com_call(p_body, 16, &[&mut p_style as *mut LPVOID as u64]),
                S_OK
            );
            let mut p_imgs: LPVOID = null_mut();
            assert_eq!(
                safe_com_call(doc, 11, &[&mut p_imgs as *mut LPVOID as u64]),
                S_OK
            );

            // 1. Forged copies of all 6 own COM interfaces on stack & Win32 heap must be rejected.
            let mut forged_doc = [mime_doc_vtbl() as usize, mime_doc_ps_vtbl() as usize];
            let forged_doc_ptr = forged_doc.as_mut_ptr() as LPVOID;
            let forged_ps_ptr = forged_doc.as_mut_ptr().add(1) as LPVOID;
            let mut forged_elem = [mime_elem_vtbl() as usize, mime_body_vtbl() as usize];
            let forged_elem_ptr = forged_elem.as_mut_ptr() as LPVOID;
            let forged_body_ptr = forged_elem.as_mut_ptr().add(1) as LPVOID;
            let mut forged_style = [mime_style_vtbl() as usize];
            let forged_style_ptr = forged_style.as_mut_ptr() as LPVOID;
            let mut forged_coll = [mime_coll_vtbl() as usize];
            let forged_coll_ptr = forged_coll.as_mut_ptr() as LPVOID;

            for forged in [
                forged_doc_ptr,
                forged_ps_ptr,
                forged_elem_ptr,
                forged_body_ptr,
                forged_style_ptr,
                forged_coll_ptr,
            ] {
                assert!(resolve_com_method(forged, 0).is_none());
            }

            let mut out_ptr: LPVOID = null_mut();
            let mut out_bstr: *mut u16 = null_mut();
            assert_eq!(
                doc_qi(forged_doc_ptr, &IID_IHTML_DOCUMENT2, &mut out_ptr),
                E_INVALIDARG
            );
            assert_eq!(doc_release(forged_doc_ptr), 0);
            assert_eq!(doc_ps_is_dirty(forged_ps_ptr), E_INVALIDARG);
            assert_eq!(
                elem_qi(forged_elem_ptr, &IID_IHTML_ELEMENT, &mut out_ptr),
                E_INVALIDARG
            );
            assert_eq!(body_get_background(forged_body_ptr, &mut out_bstr), E_INVALIDARG);
            assert_eq!(
                style_get_bg_image(forged_style_ptr, &mut out_bstr),
                E_INVALIDARG
            );
            let mut coll_len = 0i32;
            assert_eq!(coll_get_length(forged_coll_ptr, &mut coll_len), E_INVALIDARG);
            assert_eq!(
                MimeEditGetBackgroundImageUrl(forged_doc_ptr, &mut out_bstr),
                E_INVALIDARG
            );
            assert_eq!(
                MimeEditCreateMimeDocument(forged_doc_ptr, null_mut(), MHTML_HTML, &mut out_ptr),
                E_INVALIDARG
            );

            // Heap-forged copy of own doc header.
            let heap_forged = CoTaskMemAlloc(16) as *mut usize;
            assert!(!heap_forged.is_null());
            ptr::write_unaligned(heap_forged, mime_doc_vtbl() as usize);
            ptr::write_unaligned(heap_forged.add(1), mime_doc_ps_vtbl() as usize);
            assert!(resolve_com_method(heap_forged.cast(), 0).is_none());
            assert_eq!(
                MimeEditGetBackgroundImageUrl(heap_forged.cast(), &mut out_bstr),
                E_INVALIDARG
            );
            CoTaskMemFree(heap_forged.cast());

            // 2. Forged copies of external native COM objects (IMimeMessage & mshtml)
            // on stack and Win32 heap must be rejected.
            let mut forged_msg_stack = [super::super::msg_vtbl() as usize, 1usize, 0usize, 0usize];
            assert!(resolve_com_method(forged_msg_stack.as_mut_ptr().cast(), 0).is_none());
            assert_eq!(
                MimeEditViewSource(null_mut(), forged_msg_stack.as_mut_ptr().cast()),
                E_INVALIDARG
            );
            let forged_msg_heap = CoTaskMemAlloc(32) as *mut usize;
            assert!(!forged_msg_heap.is_null());
            ptr::write_unaligned(forged_msg_heap, super::super::msg_vtbl() as usize);
            ptr::write_unaligned(forged_msg_heap.add(1), 1usize);
            assert!(resolve_com_method(forged_msg_heap.cast(), 0).is_none());
            CoTaskMemFree(forged_msg_heap.cast());

            let (ms_doc, ms_ps, _, _) = mshtml_vtables();
            if ms_doc != 0 {
                let mut forged_ms = [ms_doc, ms_ps, 0usize, 1usize];
                assert!(resolve_com_method(forged_ms.as_mut_ptr().cast(), 0).is_none());
                assert_eq!(
                    MimeEditGetBackgroundImageUrl(forged_ms.as_mut_ptr().cast(), &mut out_bstr),
                    E_INVALIDARG
                );
            }

            // 3. Output pointer aliasing our live COM header must be rejected without corruption.
            let saved_vtbl = ptr::read_unaligned(doc as *const usize);
            assert_eq!(
                MimeEditGetBackgroundImageUrl(doc, doc as *mut *mut u16),
                E_INVALIDARG
            );
            assert_eq!(
                MimeEditCreateMimeDocument(doc, null_mut(), MHTML_HTML, doc as *mut LPVOID),
                E_INVALIDARG
            );
            assert_eq!(ptr::read_unaligned(doc as *const usize), saved_vtbl);

            // 4. Passing a non-IMimeMessage COM object to MimeEditViewSource must return E_NOINTERFACE.
            assert_eq!(MimeEditViewSource(null_mut(), doc), E_NOINTERFACE);

            // 5. Release all interfaces and verify stale doc pointer is rejected.
            safe_com_release(p_imgs);
            safe_com_release(p_style);
            safe_com_release(p_body_iface);
            safe_com_release(p_body);
            safe_com_release(p_ps);
            safe_com_release(doc);
            assert!(!is_live_doc(doc));
            assert!(resolve_com_method(doc, 0).is_none());
            assert_eq!(
                MimeEditGetBackgroundImageUrl(doc, &mut out_bstr),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn bounded_parsers_and_url_rewriting_regressions() {
        // Quadratic-guard tests for decode_html_entities and strip_html_to_text.
        let many_amps = "&".repeat(20_000);
        assert_eq!(decode_html_entities(&many_amps).len(), 20_000);
        assert_eq!(decode_html_entities("a&amp;b&#x2F;c&#65;"), "a&b/cA");

        let many_lts = "<".repeat(20_000);
        // A literal '<' with no closing '>' is text, not a tag.
        assert_eq!(strip_html_to_text(&many_lts), many_lts);
        assert_eq!(strip_html_to_text("a < b"), "a < b");
        assert_eq!(
            strip_html_to_text("<script>var x = \"<b>nope</b>\";</script><style>body{}</style><p>Keep</p>"),
            "Keep"
        );

        // CSS comment stripping & selector specificity for body background-image.
        let css = "/* body { background-image: url('commented.png'); } */\
                   .not-body { background-image: url('wrong.png'); }\
                   html, BODY { background-image: url(\"right.png\"); }";
        assert_eq!(
            extract_stylesheet_body_bg(css).as_deref(),
            Some("right.png")
        );

        // file:// URL validation & normalization.
        assert_eq!(
            file_url_to_guest_path("FILE:///C:/dir/pic%201.png").as_deref(),
            Some("C:\\dir\\pic 1.png")
        );
        assert_eq!(
            file_url_to_guest_path("file://localhost/C:/a/../pic.png").as_deref(),
            Some("C:\\pic.png")
        );
        assert!(file_url_to_guest_path("file://server/share/pic.png").is_none());
        assert!(file_url_to_guest_path("file:///etc/passwd").is_none());
        assert!(file_url_to_guest_path("file:///C:/a%00b.png").is_none());
        assert!(file_url_to_guest_path("file:///C:/a:ads.png").is_none());
        assert!(file_url_to_guest_path("file:///C:/a*.png").is_none());

        // Attachment filename edge cases.
        assert!(!valid_attachment_filename("C:"));
        assert!(!valid_attachment_filename("C:."));
        assert!(!valid_attachment_filename("1:bad.txt"));
        assert!(!valid_attachment_filename("foo:bar.txt"));
        assert!(valid_attachment_filename("C:\\folder\\ok.txt"));

        // Attribute/CSS-aware URL rewriter must not corrupt body text or prefix-similar URLs.
        let html = "<html><head><style>body { background-image: url('pic.png'); }</style></head>\
                    <body style=\"background-image: url(pic.png)\">\
                    <p>See pic.png and pic.png2</p>\
                    <img src=\"pic.png\"><img src=\"pic.png2\"></body></html>";
        let res = vec![PackagedResource {
            orig_url: "pic.png".to_string(),
            cid: "img1@local".to_string(),
            content_type: "image/png".to_string(),
            content_location: "file:///C:/pic.png".to_string(),
            data: vec![1, 2, 3],
        }];
        let rewritten = rewrite_html_resource_urls(html, &res);
        assert!(rewritten.contains("<p>See pic.png and pic.png2</p>"));
        assert!(rewritten.contains("<img src=\"cid:img1@local\">"));
        assert!(rewritten.contains("<img src=\"pic.png2\">"));
        assert!(rewritten.contains("url('cid:img1@local')"));
        assert!(rewritten.contains("url(cid:img1@local)"));

        // Unique boundary collision avoidance.
        let b1 = choose_unique_boundary(
            "----=_MimeEdit_Alt",
            "body contains ----=_MimeEdit_Alt_001",
            "",
            None,
        );
        assert_eq!(b1, "----=_MimeEdit_Alt_002");
    }

    #[test]
    fn resource_processing_base_href_with_title_and_mutated_dom() {
        unsafe {
            let mut temp_root = [0u16; MAX_PATH_WCHARS];
            let tlen = GetTempPathW(MAX_PATH_WCHARS as u32, temp_root.as_mut_ptr()) as usize;
            assert!(tlen > 0 && tlen < MAX_PATH_WCHARS - 64);
            let mut dir_win = from_wide(temp_root.as_ptr());
            let _temp = crate::path::tests::temp_mount(dir_win.trim_end_matches('\\'));
            if !dir_win.ends_with('\\') {
                dir_win.push('\\');
            }
            dir_win.push_str("mime115_res_dir");
            let dir_z = to_wide_z(&dir_win);
            let _ = CreateDirectoryW(dir_z.as_ptr(), null_mut());

            let write_guest = |name: &str, data: &[u8]| -> Vec<u16> {
                let p = format!("{dir_win}\\{name}");
                let pz = to_wide_z(&p);
                let h = CreateFileW(
                    pz.as_ptr(),
                    GENERIC_WRITE,
                    0,
                    null_mut(),
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                );
                assert_ne!(h, crate::types::INVALID_HANDLE_VALUE);
                let mut wr = 0u32;
                assert_eq!(
                    WriteFile(h, data.as_ptr().cast(), data.len() as u32, &mut wr, null_mut()),
                    TRUE
                );
                CloseHandle(h);
                pz
            };

            let png_z = write_guest("pic.png", b"\x89PNG\r\n\x1a\n");
            let bg_z = write_guest("bg2.png", b"\x89PNG\r\n\x1a\nBG");
            let wav_z = write_guest("beep.wav", b"RIFF0000WAVE");
            let emb_z = write_guest("clip.bin", b"CLIPDATA");

            let base_url = format!("file:///{}/", dir_win.replace('\\', "/"));
            let html = format!(
                "<html><head><title>Has Explicit Title</title><base href=\"{base_url}\"></head>\
                 <body><p>Literal pic.png and ----=_MimeEdit_Rel_001</p>\
                 <img src=\"pic.png\"><bgsound src=\"beep.wav\"><embed src=\"clip.bin\"></body></html>"
            );
            let stm = memory_stream(html.as_bytes());
            let mut doc: LPVOID = null_mut();
            assert_eq!(
                MimeEditDocumentFromStream(stm, &IID_IHTML_DOCUMENT2, &mut doc),
                S_OK
            );
            safe_com_release(stm);

            // Mutate live DOM body background via IHTMLBodyElement::put_background
            // and verify IPersistStreamInit::Save reflects the dirty DOM mutation.
            let mut p_body: LPVOID = null_mut();
            assert_eq!(
                safe_com_call(doc, 9, &[&mut p_body as *mut LPVOID as u64]),
                S_OK
            );
            let mut p_body_iface: LPVOID = null_mut();
            assert_eq!(
                safe_com_qi(p_body, &IID_IHTML_BODY_ELEMENT, &mut p_body_iface),
                S_OK
            );
            let bg_bstr = alloc_bstr("bg2.png");
            assert_eq!(safe_com_call(p_body_iface, 7, &[bg_bstr as u64]), S_OK);
            safe_free_bstr(bg_bstr);
            safe_com_release(p_body_iface);
            safe_com_release(p_body);

            let saved = read_doc_via_persist_stream(doc).expect("saved HTML");
            assert!(saved.contains("background=\"bg2.png\""));
            assert!(saved.contains(&base_url));

            // Create MIME document with all resource flags enabled; <base href>
            // must resolve relative URLs even though <title> is non-empty.
            let mut p_out_msg: LPVOID = null_mut();
            assert_eq!(
                MimeEditCreateMimeDocument(
                    doc,
                    null_mut(),
                    MHTML_HTML | MHTML_PLAIN | MHTML_IMAGES | MHTML_BGSOUNDS | MHTML_ACTIVEMOVIE,
                    &mut p_out_msg
                ),
                S_OK
            );
            assert!(!p_out_msg.is_null());

            // Verify generated HTML preserved body literal text "Literal pic.png"
            // while rewriting attribute <img src="cid:...">, and packaged all 4 local files.
            let mut p_html_stm: LPVOID = null_mut();
            let mut h_html: HBODY = null_mut();
            assert_eq!(
                safe_com_call(
                    p_out_msg,
                    43,
                    &[
                        2u64,
                        6u64,
                        &mut p_html_stm as *mut LPVOID as u64,
                        &mut h_html as *mut HBODY as u64,
                    ],
                ),
                S_OK
            );
            let html_out = String::from_utf8_lossy(
                &istream_read_all(p_html_stm, MAX_HTML_STREAM_BYTES, true).unwrap(),
            )
            .to_string();
            assert!(html_out.contains("Literal pic.png"));
            assert!(html_out.contains("<img src=\"cid:"));
            assert!(html_out.contains("background=\"cid:"));
            safe_com_release(p_html_stm);

            let mut body_count = 0u32;
            assert_eq!(
                safe_com_call(
                    p_out_msg,
                    22,
                    &[u64::MAX, 1u64, &mut body_count as *mut u32 as u64],
                ),
                S_OK
            );
            // multipart/related + multipart/alternative + plain + html + 4 related parts = 8
            assert_eq!(body_count, 8, "expected exactly 8 MIME parts, got {body_count}");

            safe_com_release(p_out_msg);
            safe_com_release(doc);
            let _ = DeleteFileW(png_z.as_ptr());
            let _ = DeleteFileW(bg_z.as_ptr());
            let _ = DeleteFileW(wav_z.as_ptr());
            let _ = DeleteFileW(emb_z.as_ptr());
            let _ = RemoveDirectoryW(dir_z.as_ptr());
        }
    }

    #[test]
    fn modeless_view_source_lifecycle_hardening() {
        unsafe {
            // 1. Source > 64 KiB verifies EM_EXLIMITTEXT fixes truncation.
            let big_body = "A".repeat(72_000);
            let raw_msg = format!(
                "MIME-Version: 1.0\r\nSubject: BigSource\r\nContent-Type: text/plain\r\n\r\n{big_body}\r\n"
            );
            let mut p_msg: LPVOID = null_mut();
            assert_eq!(MimeOleCreateMessage(null_mut(), &mut p_msg), S_OK);
            let stm = memory_stream(raw_msg.as_bytes());
            assert_eq!(safe_com_call(p_msg, 5, &[stm as u64]), S_OK);
            safe_com_release(stm);

            assert_eq!(MimeEditViewSource(null_mut(), p_msg), S_OK);
            assert!(PENDING_VIEW_SOURCE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty());

            let title_w = to_wide_z("Message Source");
            let hdlg = FindWindowW(null(), title_w.as_ptr());
            assert!(!hdlg.is_null());
            assert!(is_live_view_dialog(hdlg));
            let h_edit = dialog::GetDlgItem(hdlg, IDC_VIEW_SOURCE_EDIT);
            assert!(!h_edit.is_null());
            let text_len = SendMessageW(h_edit, wm::GETTEXTLENGTH, 0, 0) as usize;
            assert!(text_len > 70_000, "expected >70k chars, got {text_len}");

            // Forged/spurious WM_INITDIALOG on a live dialog must be ignored without clearing text.
            SendMessageW(hdlg, wm::INITDIALOG, 0, 999_999);
            assert_eq!(
                SendMessageW(h_edit, wm::GETTEXTLENGTH, 0, 0) as usize,
                text_len
            );
            assert!(is_live_view_dialog(hdlg));

            // IDCANCEL closes modeless dialog cleanly and removes LIVE_VIEW_DIALOGS entry.
            SendMessageW(hdlg, wm::COMMAND, IDCANCEL_ID as WPARAM, 0);
            assert_eq!(IsWindow(hdlg), FALSE);
            assert!(!is_live_view_dialog(hdlg));
            safe_com_release(p_msg);

            // 2. Subclassing DWLP_DLGPROC must still invoke set_dialog_cleanup on DestroyWindow.
            assert_eq!(MimeEditViewSource(null_mut(), null_mut()), S_OK);
            let hdlg2 = FindWindowW(null(), title_w.as_ptr());
            assert!(!hdlg2.is_null());
            assert!(is_live_view_dialog(hdlg2));
            let noop = user32::register_typed_host_wndproc(noop_dlg_proc);
            SetWindowLongPtrW(hdlg2, dialog::DWLP_DLGPROC, noop as isize);
            DestroyWindow(hdlg2);
            assert_eq!(IsWindow(hdlg2), FALSE);
            assert!(!is_live_view_dialog(hdlg2));
        }
    }

    #[test]
    fn file_dialog_semantics_bad_size_and_non_dir_last_open_dir() {
        unsafe {
            // 1. Invalid lStructSize must return E_FAIL, set CDERR_STRUCTSIZE,
            // and NOT mutate Flags or lpstrInitialDir.
            let mut raw = [0u8; OFN_SIZE_MODERN];
            let sentinel_init = 0x1234_5678usize as *const u8;
            ptr::write_unaligned(raw.as_mut_ptr() as *mut u32, 12u32);
            ptr::write_unaligned(raw.as_mut_ptr().add(OFN_OFF_FLAGS) as *mut u32, 0u32);
            ptr::write_unaligned(
                raw.as_mut_ptr().add(OFN_OFF_INITIAL_DIR) as *mut *const u8,
                sentinel_init,
            );
            assert_eq!(HrAthGetFileNameW(raw.as_mut_ptr(), TRUE), E_FAIL);
            assert_eq!(CommDlgExtendedError(), 1); // CDERR_STRUCTSIZE
            assert_eq!(
                ptr::read_unaligned(raw.as_ptr().add(OFN_OFF_FLAGS) as *const u32),
                0
            );
            assert_eq!(
                ptr::read_unaligned(raw.as_ptr().add(OFN_OFF_INITIAL_DIR) as *const *const u8),
                sentinel_init
            );

            // 2. If LAST_OPEN_DIR is poisoned with a regular file path (not a directory),
            // HrAthGetFileNameW must NOT seed that file path into lpstrInitialDir.
            let mut temp_root = [0u16; MAX_PATH_WCHARS];
            let tlen = GetTempPathW(MAX_PATH_WCHARS as u32, temp_root.as_mut_ptr()) as usize;
            assert!(tlen > 0 && tlen < MAX_PATH_WCHARS - 64);
            let mut dir_win = from_wide(temp_root.as_ptr());
            let _temp = crate::path::tests::temp_mount(dir_win.trim_end_matches('\\'));
            if !dir_win.ends_with('\\') {
                dir_win.push('\\');
            }
            dir_win.push_str("mime115_nondir_test");
            let file_win = format!("{dir_win}\\regular.txt");
            let dir_z = to_wide_z(&dir_win);
            let file_z = to_wide_z(&file_win);
            let _ = CreateDirectoryW(dir_z.as_ptr(), null_mut());
            let h = CreateFileW(
                file_z.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(h, crate::types::INVALID_HANDLE_VALUE);
            CloseHandle(h);

            // Poison LAST_OPEN_DIR directly with a file path.
            let file_units: Vec<u16> = file_win.encode_utf16().collect();
            super::super::retail::set_last_open_dir(file_units);

            HOOK_SAW_INIT_DIR.store(false, Ordering::Relaxed);
            let mut ofn = [0u8; OFN_SIZE_MODERN];
            let mut file_buf = [0u16; MAX_PATH_WCHARS];
            file_buf[..file_z.len()].copy_from_slice(&file_z);
            ptr::write_unaligned(ofn.as_mut_ptr() as *mut u32, OFN_SIZE_MODERN as u32);
            ptr::write_unaligned(
                ofn.as_mut_ptr().add(OFN_OFF_FILE) as *mut *mut u16,
                file_buf.as_mut_ptr(),
            );
            ptr::write_unaligned(
                ofn.as_mut_ptr().add(OFN_OFF_MAXFILE) as *mut u32,
                MAX_PATH_WCHARS as u32,
            );
            ptr::write_unaligned(
                ofn.as_mut_ptr().add(OFN_OFF_FLAGS) as *mut u32,
                OFN_ENABLEHOOK,
            );
            let hook_addr = user32::register_typed_host_wndproc(ofn_accept_hook_w);
            ptr::write_unaligned(ofn.as_mut_ptr().add(0x78) as *mut usize, hook_addr);

            assert_eq!(HrAthGetFileNameW(ofn.as_mut_ptr(), TRUE), S_OK);
            assert!(
                !HOOK_SAW_INIT_DIR.load(Ordering::Relaxed),
                "regular file LAST_OPEN_DIR must not be seeded as lpstrInitialDir"
            );

            // Non-existent path must not overwrite the valid LAST_OPEN_DIR.
            let bogus: Vec<u16> = "C:\\nonexistent_mime115_dir_xyz\\file.txt"
                .encode_utf16()
                .collect();
            update_last_open_dir_from_wide(&bogus);
            let mut last_dir = [0u16; MAX_PATH_WCHARS];
            assert_eq!(
                HrGetLastOpenFileDirectoryW(MAX_PATH_WCHARS as i32, last_dir.as_mut_ptr()),
                S_OK
            );
            assert!(from_wide(last_dir.as_ptr()).eq_ignore_ascii_case(&dir_win));

            let _ = DeleteFileW(file_z.as_ptr());
            let _ = RemoveDirectoryW(dir_z.as_ptr());
        }
    }
}
