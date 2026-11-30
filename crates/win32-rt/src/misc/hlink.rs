// Ported from Wine 11.23 dlls/hlink/ (LGPL-2.1-or-later)
//! `hlink.dll`: Microsoft Hyperlinking Runtime.
//!
//! Implements:
//! - `CLSID_StdHlink`: `IHlink`, `IPersistStream` (binary `HLINK_SAVE_MAGIC` serialization),
//!   and `IDataObject`.
//! - `CLSID_StdHlinkBrowseContext`: `IHlinkBrowseContext` with navigation stack, `IEnumHLITEM`,
//!   window info (`HLBWINFO`), and registered object table.
//! - `HlinkCreateExtensionServices`: `IExtensionServices`, `IAuthenticate`, `IHttpNegotiate`.
//! - Hyperlink creation, cloning, parsing, navigation, special references, shortcut checks,
//!   URL translation, and parameter extraction APIs.

use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW};
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release,
    guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::urlmon;
use crate::strings;
use crate::types::err::*;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (3, "HlinkCreateFromMoniker"),
    (4, "HlinkCreateFromString"),
    (5, "HlinkCreateFromData"),
    (6, "HlinkCreateBrowseContext"),
    (7, "HlinkClone"),
    (8, "HlinkNavigateToStringReference"),
    (9, "HlinkOnNavigate"),
    (10, "HlinkNavigate"),
    (11, "HlinkUpdateStackItem"),
    (12, "HlinkOnRenameDocument"),
    (14, "HlinkResolveMonikerForData"),
    (15, "HlinkResolveStringForData"),
    (16, "OleSaveToStreamEx"),
    (18, "HlinkParseDisplayName"),
    (20, "HlinkQueryCreateFromData"),
    (21, "HlinkSetSpecialReference"),
    (22, "HlinkGetSpecialReference"),
    (23, "HlinkCreateShortcut"),
    (24, "HlinkResolveShortcut"),
    (25, "HlinkIsShortcut"),
    (26, "HlinkResolveShortcutToString"),
    (27, "HlinkCreateShortcutFromString"),
    (28, "HlinkGetValueFromParams"),
    (29, "HlinkCreateShortcutFromMoniker"),
    (30, "HlinkResolveShortcutToMoniker"),
    (31, "HlinkTranslateURL"),
    (32, "HlinkCreateExtensionServices"),
    (33, "HlinkPreprocessMoniker"),
];

// ---------------------------------------------------------------------------
// Retained COM pointer helper (never drops or calls COM under a Mutex)
// ---------------------------------------------------------------------------

struct RetainedCom(usize);

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                com_call_release(self.0 as *mut c_void);
            }
        }
    }
}

impl RetainedCom {
    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

// ---------------------------------------------------------------------------
// Constants, CLSIDs, IIDs
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const CO_E_ALREADYINITIALIZED: HRESULT = 0x8004_01F1u32 as HRESULT;
const STG_E_READFAULT: HRESULT = 0x8003_001Eu32 as HRESULT;
const DRAGDROP_S_DROP: HRESULT = 0x0004_0100;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const REG_SZ: u32 = 1;

pub const CLSID_StdHlink: Guid = guid("79eac9d0-baf9-11ce-8c82-00aa004ba90b");
pub const CLSID_StdHlinkBrowseContext: Guid = guid("79eac9d1-baf9-11ce-8c82-00aa004ba90b");
const CLSID_FileMoniker: Guid = guid("00000303-0000-0000-c000-000000000046");

pub const IID_IHlink: Guid = guid("79eac9c3-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IHlinkSite: Guid = guid("79eac9c2-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IHlinkTarget: Guid = guid("79eac9c4-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IHlinkFrame: Guid = guid("79eac9c5-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IEnumHLITEM: Guid = guid("79eac9c6-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IHlinkBrowseContext: Guid = guid("79eac9c7-baf9-11ce-8c82-00aa004ba90b");
pub const IID_IExtensionServices: Guid = guid("79eac9cb-baf9-11ce-8c82-00aa004ba90b");

const IID_IAuthenticate: Guid = guid("79eac9d0-baf9-11ce-8c82-00aa004ba90b");
const IID_IHttpNegotiate: Guid = guid("79eac9d2-baf9-11ce-8c82-00aa004ba90b");
const IID_IMoniker: Guid = guid("0000000f-0000-0000-c000-000000000046");
const IID_IPersistStream: Guid = guid("00000109-0000-0000-c000-000000000046");
const IID_IDataObject: Guid = guid("0000010e-0000-0000-c000-000000000046");
const IID_IBindCtx: Guid = guid("0000000e-0000-0000-c000-000000000046");

// HLINKSETF
const HLINKSETF_TARGET: u32 = 0x0000_0001;
const HLINKSETF_LOCATION: u32 = 0x0000_0002;

// HLINKGETREF
const HLINKGETREF_DEFAULT: u32 = 0;
const HLINKGETREF_ABSOLUTE: u32 = 1;
const HLINKGETREF_RELATIVE: u32 = 2;

// HLINKMISC
const HLINKMISC_RELATIVE: u32 = 0x0000_0001;

// HLSR
const HLSR_HOME: u32 = 0;
const HLSR_SEARCHPAGE: u32 = 1;
const HLSR_HISTORYFOLDER: u32 = 2;

// HLID special values
const HLID_PREVIOUS: u32 = 0xFFFF_FFFF;
const HLID_NEXT: u32 = 0xFFFF_FFFE;
const HLID_CURRENT: u32 = 0xFFFF_FFFD;
const HLID_STACKBOTTOM: u32 = 0xFFFF_FFFC;
const HLID_STACKTOP: u32 = 0xFFFF_FFFB;

// HLQF
const HLQF_ISVALID: u32 = 0x0000_0001;
const HLQF_ISCURRENT: u32 = 0x0000_0002;

// HLNF
const HLNF_CREATENOHISTORY: u32 = 0x0000_0020;

// MKSYS
const MKSYS_FILEMONIKER: u32 = 2;

// PersistStream binary header constants
const HLINK_SAVE_MAGIC: u32 = 0x0000_0002;
const HLINK_SAVE_MONIKER_PRESENT: u32 = 0x01;
const HLINK_SAVE_MONIKER_IS_ABSOLUTE: u32 = 0x02;
const HLINK_SAVE_LOCATION_PRESENT: u32 = 0x08;
const HLINK_SAVE_FRIENDLY_PRESENT: u32 = 0x10;
const HLINK_SAVE_TARGET_FRAME_PRESENT: u32 = 0x80;

static MODULE_REFS: AtomicU32 = AtomicU32::new(0);
static SPECIAL_REFS: LazyLock<Mutex<HashMap<u32, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_module() {
    MODULE_REFS.fetch_add(1, Ordering::AcqRel);
}

fn unlock_module() {
    let _ = MODULE_REFS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
        Some(v.saturating_sub(1))
    });
}

unsafe fn alloc_co_wide(s: &str) -> LPWSTR {
    let wide = strings::to_wide_z(s);
    let byte_len = wide.len() * 2;
    let mem = CoTaskMemAlloc(byte_len) as *mut u8;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, mem, byte_len);
    mem as LPWSTR
}

unsafe fn alloc_co_wide_opt(s: Option<&str>) -> LPWSTR {
    match s {
        Some(v) => alloc_co_wide(v),
        None => std::ptr::null_mut(),
    }
}

// ---------------------------------------------------------------------------
// Minimal IBindCtx + FileMoniker (IMoniker + IPersistStream)
// ---------------------------------------------------------------------------

type SimpleBindCtxObj = ComObj<()>;
static BIND_CTX_VTBL: OnceLock<[usize; 13]> = OnceLock::new();

unsafe extern "win64" fn bc_qi(
    this: *mut SimpleBindCtxObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IBindCtx])
}
unsafe extern "win64" fn bc_ok() -> HRESULT {
    S_OK
}
unsafe extern "win64" fn bc_not_impl() -> HRESULT {
    E_NOTIMPL
}

fn bind_ctx_vtbl() -> *const usize {
    register_vtable_once(&BIND_CTX_VTBL, || {
        [
            bc_qi as *const () as usize,
            com_add_ref::<()> as *const () as usize,
            com_release::<()> as *const () as usize,
            bc_ok as *const () as usize,       // RegisterObjectBound
            bc_ok as *const () as usize,       // RevokeObjectBound
            bc_ok as *const () as usize,       // ReleaseBoundObjects
            bc_ok as *const () as usize,       // SetBindOptions
            bc_not_impl as *const () as usize, // GetBindOptions
            bc_not_impl as *const () as usize, // GetRunningObjectTable
            bc_ok as *const () as usize,       // RegisterObjectParam
            bc_not_impl as *const () as usize, // GetObjectParam
            bc_not_impl as *const () as usize, // EnumObjectParam
            bc_ok as *const () as usize,       // RevokeObjectParam
        ]
    })
}

fn create_simple_bind_ctx() -> *mut c_void {
    ComObj::new(bind_ctx_vtbl(), ()) as *mut c_void
}

struct FileMonikerInner {
    path: Mutex<String>,
}

type FileMonikerObj = ComObj<FileMonikerInner>;
static FILE_MONIKER_VTBL: OnceLock<[usize; 23]> = OnceLock::new();

unsafe extern "win64" fn fm_qi(
    this: *mut FileMonikerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMoniker, IID_IPersistStream, IID_IPersist])
}

unsafe extern "win64" fn fm_get_class_id(
    _this: *mut FileMonikerObj,
    p_clsid: *mut Guid,
) -> HRESULT {
    if p_clsid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_clsid, CLSID_FileMoniker);
    S_OK
}

unsafe extern "win64" fn fm_is_dirty(_this: *mut FileMonikerObj) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn fm_load(this: *mut FileMonikerObj, p_stm: *mut c_void) -> HRESULT {
    if this.is_null() || p_stm.is_null() {
        return E_INVALIDARG;
    }
    match read_stream_wstring(p_stm) {
        Ok(s) => {
            *(*this).inner.path.lock().unwrap_or_else(|e| e.into_inner()) = s;
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn fm_save(
    this: *mut FileMonikerObj,
    p_stm: *mut c_void,
    _clear_dirty: BOOL,
) -> HRESULT {
    if this.is_null() || p_stm.is_null() {
        return E_INVALIDARG;
    }
    let s = (*this).inner.path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    write_stream_wstring(p_stm, &s)
}

unsafe extern "win64" fn fm_get_size_max(this: *mut FileMonikerObj, pcb: *mut u64) -> HRESULT {
    if pcb.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = (*this).inner.path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(pcb, 4 + ((s.encode_utf16().count() + 1) * 2) as u64);
    S_OK
}

unsafe extern "win64" fn fm_not_impl() -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn fm_is_equal(this: *mut FileMonikerObj, other: *mut c_void) -> HRESULT {
    if this.is_null() || other.is_null() {
        return S_FALSE;
    }
    let my_path = (*this).inner.path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let other_name = moniker_display_name(other).unwrap_or_default();
    if my_path.eq_ignore_ascii_case(&other_name) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn fm_hash(this: *mut FileMonikerObj, pdw_hash: *mut u32) -> HRESULT {
    if pdw_hash.is_null() {
        return E_POINTER;
    }
    let s = (*this).inner.path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut h: u32 = 2166136261;
    for b in s.bytes() {
        h ^= b.to_ascii_lowercase() as u32;
        h = h.wrapping_mul(16777619);
    }
    std::ptr::write_unaligned(pdw_hash, h);
    S_OK
}

unsafe extern "win64" fn fm_get_display_name(
    this: *mut FileMonikerObj,
    _pbc: *mut c_void,
    _pmk_to_left: *mut c_void,
    ppsz_display_name: *mut LPWSTR,
) -> HRESULT {
    if ppsz_display_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_display_name);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = (*this).inner.path.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mem = alloc_co_wide(&s);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppsz_display_name, mem);
    S_OK
}

unsafe extern "win64" fn fm_is_system_moniker(
    _this: *mut FileMonikerObj,
    pdw_mksys: *mut u32,
) -> HRESULT {
    if pdw_mksys.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_mksys, MKSYS_FILEMONIKER);
    S_OK
}

fn file_moniker_vtbl() -> *const usize {
    register_vtable_once(&FILE_MONIKER_VTBL, || {
        [
            fm_qi as *const () as usize,
            com_add_ref::<FileMonikerInner> as *const () as usize,
            com_release::<FileMonikerInner> as *const () as usize,
            fm_get_class_id as *const () as usize,
            fm_is_dirty as *const () as usize,
            fm_load as *const () as usize,
            fm_save as *const () as usize,
            fm_get_size_max as *const () as usize,
            fm_not_impl as *const () as usize, // BindToObject
            fm_not_impl as *const () as usize, // BindToStorage
            fm_not_impl as *const () as usize, // Reduce
            fm_not_impl as *const () as usize, // ComposeWith
            fm_not_impl as *const () as usize, // Enum
            fm_is_equal as *const () as usize,
            fm_hash as *const () as usize,
            fm_not_impl as *const () as usize, // IsRunning
            fm_not_impl as *const () as usize, // GetTimeOfLastChange
            fm_not_impl as *const () as usize, // Inverse
            fm_not_impl as *const () as usize, // CommonPrefixWith
            fm_not_impl as *const () as usize, // RelativePathTo
            fm_get_display_name as *const () as usize,
            fm_not_impl as *const () as usize, // ParseDisplayName
            fm_is_system_moniker as *const () as usize,
        ]
    })
}

fn create_file_moniker_obj(path: String) -> *mut c_void {
    ComObj::new(file_moniker_vtbl(), FileMonikerInner { path: Mutex::new(path) }) as *mut c_void
}

unsafe fn create_moniker_for_target(target: &str) -> Result<*mut c_void, HRESULT> {
    // Scheme with >= 2 chars before ':' -> URL moniker; otherwise FileMoniker.
    if let Some(colon) = target.find(':') {
        if colon > 1 {
            let wide = strings::to_wide_z(target);
            let mut mk: *mut c_void = std::ptr::null_mut();
            let hr = urlmon::CreateURLMoniker(std::ptr::null_mut(), wide.as_ptr(), &mut mk);
            if hr >= 0 && !mk.is_null() {
                return Ok(mk);
            }
        }
    }
    Ok(create_file_moniker_obj(target.to_string()))
}

unsafe fn moniker_display_name(mk: *mut c_void) -> Option<String> {
    if mk.is_null() {
        return None;
    }
    let bc = create_simple_bind_ctx();
    let mut name: LPWSTR = std::ptr::null_mut();
    // IMoniker::GetDisplayName is slot 20
    let hr = com_call_slot_raw(mk, 20, &[bc as u64, 0, &mut name as *mut LPWSTR as u64])
        .unwrap_or(E_FAIL as u64) as HRESULT;
    com_call_release(bc);
    if hr >= 0 && !name.is_null() {
        let s = strings::from_wide(name);
        CoTaskMemFree(name as *mut c_void);
        Some(s)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Stream helpers for IPersistStream
// ---------------------------------------------------------------------------

unsafe fn stream_read_exact(stm: *mut c_void, buf: &mut [u8]) -> Result<(), HRESULT> {
    let mut got: u32 = 0;
    // ISequentialStream::Read is slot 3
    let hr = com_call_slot_raw(
        stm,
        3,
        &[buf.as_mut_ptr() as u64, buf.len() as u64, &mut got as *mut u32 as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if got as usize != buf.len() {
        return Err(STG_E_READFAULT);
    }
    Ok(())
}

unsafe fn stream_write_all(stm: *mut c_void, buf: &[u8]) -> Result<(), HRESULT> {
    let mut written: u32 = 0;
    // ISequentialStream::Write is slot 4
    let hr = com_call_slot_raw(
        stm,
        4,
        &[buf.as_ptr() as u64, buf.len() as u64, &mut written as *mut u32 as u64],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok(())
}

unsafe fn write_stream_wstring(stm: *mut c_void, s: &str) -> HRESULT {
    let wide = strings::to_wide_z(s);
    let len = wide.len() as u32;
    if let Err(hr) = stream_write_all(stm, &len.to_le_bytes()) {
        return hr;
    }
    let mut bytes = Vec::with_capacity(wide.len() * 2);
    for u in wide {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    match stream_write_all(stm, &bytes) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe fn read_stream_wstring(stm: *mut c_void) -> Result<String, HRESULT> {
    let mut len_bytes = [0u8; 4];
    stream_read_exact(stm, &mut len_bytes)?;
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len == 0 || len > 1024 * 1024 {
        return Err(E_FAIL);
    }
    let mut raw = vec![0u8; len * 2];
    stream_read_exact(stm, &mut raw)?;
    let mut units = Vec::with_capacity(len);
    for i in 0..len {
        let u = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Ok(String::from_utf16_lossy(&units))
}

// ---------------------------------------------------------------------------
// StdHlink (IHlink + IPersistStream + IDataObject)
// ---------------------------------------------------------------------------

struct HlinkState {
    friendly_name: Option<String>,
    location: Option<String>,
    target_frame: Option<String>,
    moniker: Option<Arc<RetainedCom>>,
    site: Option<Arc<RetainedCom>>,
    site_data: u32,
    absolute: bool,
    dirty: bool,
}

#[repr(C)]
struct HlinkObj {
    vtbl_hlink: *const usize,
    vtbl_persist: *const usize,
    vtbl_data: *const usize,
    refs: AtomicU32,
    state: Mutex<HlinkState>,
}

static HLINK_VTBL: OnceLock<[usize; 17]> = OnceLock::new();
static HLINK_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static HLINK_DO_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

impl HlinkObj {
    unsafe fn from_persist(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_persist);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_data(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_data);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn persist_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_persist);
        (this as *mut u8).add(off) as *mut c_void
    }
    unsafe fn data_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_data);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        if iid == IID_IUnknown || iid == IID_IHlink {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IPersist || iid == IID_IPersistStream {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::persist_iface(this));
            S_OK
        } else if iid == IID_IDataObject {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::data_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let released = {
                let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
                (st.moniker.take(), st.site.take())
            };
            drop(released);
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

unsafe fn resolve_moniker(this: *mut HlinkObj, which_ref: u32) -> Result<Option<*mut c_void>, HRESULT> {
    let ref_type = if which_ref == HLINKGETREF_DEFAULT {
        HLINKGETREF_RELATIVE
    } else {
        which_ref
    };
    let (mk, site, site_data) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.moniker.clone(), st.site.clone(), st.site_data)
    };
    if let Some(ref m) = mk {
        let mut mksys: u32 = 0;
        let hr = com_call_slot_raw(m.ptr(), 22, &[&mut mksys as *mut u32 as u64])
            .unwrap_or(S_FALSE as u64) as HRESULT;
        if hr == S_OK && mksys != 0 {
            com_call_add_ref(m.ptr());
            return Ok(Some(m.ptr()));
        }
    }
    if ref_type == HLINKGETREF_ABSOLUTE {
        if let Some(ref s) = site {
            let mut hls_mk: *mut c_void = std::ptr::null_mut();
            // IHlinkSite::GetMoniker is slot 4
            let hr = com_call_slot_raw(
                s.ptr(),
                4,
                &[site_data as u64, 2, 1, &mut hls_mk as *mut *mut c_void as u64],
            )
            .unwrap_or(E_FAIL as u64) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            if let Some(ref m) = mk {
                let mut composed: *mut c_void = std::ptr::null_mut();
                // IMoniker::ComposeWith is slot 11
                let comp_hr = com_call_slot_raw(
                    hls_mk,
                    11,
                    &[m.ptr() as u64, FALSE as u64, &mut composed as *mut *mut c_void as u64],
                )
                .unwrap_or(E_FAIL as u64) as HRESULT;
                com_call_release(hls_mk);
                return if comp_hr >= 0 { Ok(Some(composed)) } else { Err(comp_hr) };
            }
            return Ok(if hls_mk.is_null() { None } else { Some(hls_mk) });
        }
    }
    if let Some(m) = mk {
        com_call_add_ref(m.ptr());
        Ok(Some(m.ptr()))
    } else {
        Ok(None)
    }
}

unsafe extern "win64" fn hl_qi(
    this: *mut HlinkObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    HlinkObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn hl_add_ref(this: *mut HlinkObj) -> u32 {
    HlinkObj::add_ref_impl(this)
}
unsafe extern "win64" fn hl_release(this: *mut HlinkObj) -> u32 {
    HlinkObj::release_impl(this)
}

unsafe extern "win64" fn hl_set_hlink_site(
    this: *mut HlinkObj,
    pihl_site: *mut c_void,
    dw_site_data: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_site = if !pihl_site.is_null() {
        com_call_add_ref(pihl_site);
        Some(Arc::new(RetainedCom(pihl_site as usize)))
    } else {
        None
    };
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.site_data = dw_site_data;
        st.dirty = true;
        std::mem::replace(&mut st.site, new_site)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn hl_get_hlink_site(
    this: *mut HlinkObj,
    ppihl_site: *mut *mut c_void,
    pdw_site_data: *mut u32,
) -> HRESULT {
    if ppihl_site.is_null() {
        return E_POINTER;
    }
    write_null_out(ppihl_site);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (site, site_data) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.site.clone(), st.site_data)
    };
    if let Some(s) = site {
        com_call_add_ref(s.ptr());
        std::ptr::write_unaligned(ppihl_site, s.ptr());
        if !pdw_site_data.is_null() {
            std::ptr::write_unaligned(pdw_site_data, site_data);
        }
    }
    S_OK
}

unsafe extern "win64" fn hl_set_moniker_reference(
    this: *mut HlinkObj,
    grf_hlsetf: u32,
    pmk_target: *mut c_void,
    pwz_location: LPCWSTR,
) -> HRESULT {
    if this.is_null() || grf_hlsetf == 0 {
        return E_INVALIDARG;
    }
    if (grf_hlsetf & (HLINKSETF_TARGET | HLINKSETF_LOCATION)) == 0 {
        return grf_hlsetf as HRESULT;
    }
    let mut old_mk = None;
    if (grf_hlsetf & HLINKSETF_TARGET) != 0 {
        let (new_mk, is_abs) = if !pmk_target.is_null() {
            com_call_add_ref(pmk_target);
            let abs = moniker_display_name(pmk_target).is_some_and(|n| n.contains(':'));
            (Some(Arc::new(RetainedCom(pmk_target as usize))), abs)
        } else {
            (None, false)
        };
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        old_mk = std::mem::replace(&mut st.moniker, new_mk);
        st.absolute = is_abs;
        st.dirty = true;
    }
    drop(old_mk);
    if (grf_hlsetf & HLINKSETF_LOCATION) != 0 {
        let loc = strings::from_wide_opt(pwz_location).filter(|s| !s.is_empty());
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.location = loc;
        st.dirty = true;
    }
    S_OK
}

unsafe extern "win64" fn hl_get_moniker_reference(
    this: *mut HlinkObj,
    dw_which_ref: u32,
    ppimk_target: *mut *mut c_void,
    ppwz_location: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !ppimk_target.is_null() {
        write_null_out(ppimk_target);
        match resolve_moniker(this, dw_which_ref) {
            Ok(Some(mk)) => std::ptr::write_unaligned(ppimk_target, mk),
            Ok(None) => {}
            Err(hr) => {
                write_null_out(ppwz_location);
                return hr;
            }
        }
    }
    if !ppwz_location.is_null() {
        let loc = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).location.clone();
        std::ptr::write_unaligned(ppwz_location, alloc_co_wide_opt(loc.as_deref()));
    }
    S_OK
}

unsafe extern "win64" fn hl_set_string_reference(
    this: *mut HlinkObj,
    grf_hlsetf: u32,
    pwz_target: LPCWSTR,
    pwz_location: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let valid = HLINKSETF_TARGET | HLINKSETF_LOCATION;
    if grf_hlsetf > valid && grf_hlsetf < (0u32.wrapping_sub(valid)) {
        return grf_hlsetf as HRESULT;
    }
    if (grf_hlsetf & HLINKSETF_TARGET) != 0 {
        let target_opt = strings::from_wide_opt(pwz_target).filter(|s| !s.is_empty());
        if let Some(target) = target_opt {
            match create_moniker_for_target(&target) {
                Ok(mk) => {
                    let hr = hl_set_moniker_reference(this, HLINKSETF_TARGET, mk, std::ptr::null());
                    com_call_release(mk);
                    if hr < 0 {
                        return hr;
                    }
                }
                Err(hr) => return hr,
            }
        } else {
            let old = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).moniker.take();
            drop(old);
        }
    }
    if (grf_hlsetf & HLINKSETF_LOCATION) != 0 {
        let loc = strings::from_wide_opt(pwz_location).filter(|s| !s.is_empty());
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.location = loc;
        st.dirty = true;
    }
    S_OK
}

unsafe extern "win64" fn hl_get_string_reference(
    this: *mut HlinkObj,
    dw_which_ref: u32,
    ppwz_target: *mut LPWSTR,
    ppwz_location: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if dw_which_ref != u32::MAX
        && (dw_which_ref & !(HLINKGETREF_DEFAULT | HLINKGETREF_ABSOLUTE | HLINKGETREF_RELATIVE)) != 0
    {
        write_null_out(ppwz_target);
        write_null_out(ppwz_location);
        return E_INVALIDARG;
    }
    if !ppwz_target.is_null() {
        write_null_out(ppwz_target);
        match resolve_moniker(this, dw_which_ref) {
            Ok(Some(mk)) => {
                let name = moniker_display_name(mk);
                com_call_release(mk);
                std::ptr::write_unaligned(ppwz_target, alloc_co_wide_opt(name.as_deref()));
            }
            Ok(None) => {}
            Err(hr) => {
                write_null_out(ppwz_location);
                return hr;
            }
        }
    }
    if !ppwz_location.is_null() {
        let loc = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).location.clone();
        std::ptr::write_unaligned(ppwz_location, alloc_co_wide_opt(loc.as_deref()));
    }
    S_OK
}

unsafe extern "win64" fn hl_set_friendly_name(
    this: *mut HlinkObj,
    pwz_friendly_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.friendly_name = strings::from_wide_opt(pwz_friendly_name);
    st.dirty = true;
    S_OK
}

unsafe extern "win64" fn hl_get_friendly_name(
    this: *mut HlinkObj,
    _grf_hlfnamef: u32,
    ppwz_friendly_name: *mut LPWSTR,
) -> HRESULT {
    if ppwz_friendly_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppwz_friendly_name);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let explicit = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).friendly_name.clone();
    if let Some(ref name) = explicit {
        std::ptr::write_unaligned(ppwz_friendly_name, alloc_co_wide(name));
        return S_OK;
    }
    match resolve_moniker(this, HLINKGETREF_DEFAULT) {
        Ok(Some(mk)) => {
            let disp = moniker_display_name(mk);
            com_call_release(mk);
            std::ptr::write_unaligned(ppwz_friendly_name, alloc_co_wide_opt(disp.as_deref()));
            S_OK
        }
        Ok(None) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn hl_set_target_frame_name(
    this: *mut HlinkObj,
    pwz_target_frame_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.target_frame = strings::from_wide_opt(pwz_target_frame_name);
    st.dirty = true;
    S_OK
}

unsafe extern "win64" fn hl_get_target_frame_name(
    this: *mut HlinkObj,
    ppwz_target_frame_name: *mut LPWSTR,
) -> HRESULT {
    if ppwz_target_frame_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppwz_target_frame_name);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let frame = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).target_frame.clone();
    let Some(f) = frame else {
        return S_FALSE;
    };
    let mem = alloc_co_wide(&f);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppwz_target_frame_name, mem);
    S_OK
}

unsafe extern "win64" fn hl_get_misc_status(this: *mut HlinkObj, pdw_status: *mut u32) -> HRESULT {
    if pdw_status.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let abs = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).absolute;
    std::ptr::write_unaligned(pdw_status, if abs { 0 } else { HLINKMISC_RELATIVE });
    S_OK
}

unsafe extern "win64" fn hl_navigate(
    this: *mut HlinkObj,
    flags: u32,
    user_bind_ctx: *mut c_void,
    _bind_callback: *mut c_void,
    browse_ctx: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (location, site, site_data) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.location.clone(), st.site.clone(), st.site_data)
    };
    let mut hr = match resolve_moniker(this, HLINKGETREF_ABSOLUTE) {
        Ok(Some(mk)) => {
            let res = if !browse_ctx.is_null() {
                let mut unk: *mut c_void = std::ptr::null_mut();
                // IHlinkBrowseContext::GetObject is slot 4
                let mut r = com_call_slot_raw(
                    browse_ctx,
                    4,
                    &[mk as u64, TRUE as u64, &mut unk as *mut *mut c_void as u64],
                )
                .unwrap_or(E_FAIL as u64) as HRESULT;
                if r != S_OK {
                    let bc = if !user_bind_ctx.is_null() {
                        com_call_add_ref(user_bind_ctx);
                        user_bind_ctx
                    } else {
                        create_simple_bind_ctx()
                    };
                    // IMoniker::BindToObject is slot 8
                    r = com_call_slot_raw(
                        mk,
                        8,
                        &[
                            bc as u64,
                            0,
                            &IID_IUnknown as *const Guid as u64,
                            &mut unk as *mut *mut c_void as u64,
                        ],
                    )
                    .unwrap_or(E_FAIL as u64) as HRESULT;
                    com_call_release(bc);
                }
                if r == S_OK && !unk.is_null() {
                    let mut target: *mut c_void = std::ptr::null_mut();
                    r = com_call_qi(unk, &IID_IHlinkTarget, &mut target);
                    com_call_release(unk);
                    if r == S_OK && !target.is_null() {
                        let _ = com_call_slot_raw(target, 3, &[browse_ctx as u64]);
                        let loc_w = location.as_deref().map(strings::to_wide_z);
                        r = com_call_slot_raw(
                            target,
                            5,
                            &[flags as u64, loc_w.as_ref().map_or(0, |v| v.as_ptr() as u64)],
                        )
                        .unwrap_or(E_FAIL as u64) as HRESULT;
                        com_call_release(target);
                    }
                }
                r
            } else {
                // Without browse_ctx, navigation resolves the target without launching host apps.
                if moniker_display_name(mk).is_some() {
                    DRAGDROP_S_DROP
                } else {
                    E_FAIL
                }
            };
            com_call_release(mk);
            res
        }
        Ok(None) => S_OK,
        Err(e) => e,
    };
    if let Some(s) = site {
        // IHlinkSite::OnNavigationComplete is slot 6
        let _ = com_call_slot_raw(s.ptr(), 6, &[site_data as u64, 0, hr as u64, 0]);
    }
    if hr == DRAGDROP_S_DROP {
        hr = DRAGDROP_S_DROP;
    }
    hr
}

unsafe extern "win64" fn hl_set_additional_params(
    _this: *mut HlinkObj,
    _params: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn hl_get_additional_params(
    _this: *mut HlinkObj,
    pp_params: *mut LPWSTR,
) -> HRESULT {
    write_null_out(pp_params);
    E_NOTIMPL
}

// IPersistStream on StdHlink
unsafe extern "win64" fn hl_ps_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    HlinkObj::qi_impl(HlinkObj::from_persist(iface), riid, ppv)
}
unsafe extern "win64" fn hl_ps_add_ref(iface: *mut c_void) -> u32 {
    HlinkObj::add_ref_impl(HlinkObj::from_persist(iface))
}
unsafe extern "win64" fn hl_ps_release(iface: *mut c_void) -> u32 {
    HlinkObj::release_impl(HlinkObj::from_persist(iface))
}
unsafe extern "win64" fn hl_ps_get_class_id(_iface: *mut c_void, p_clsid: *mut Guid) -> HRESULT {
    if p_clsid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_clsid, CLSID_StdHlink);
    S_OK
}
unsafe extern "win64" fn hl_ps_is_dirty(iface: *mut c_void) -> HRESULT {
    let this = HlinkObj::from_persist(iface);
    if (*this).state.lock().unwrap_or_else(|e| e.into_inner()).dirty {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn hl_ps_load(iface: *mut c_void, p_stm: *mut c_void) -> HRESULT {
    if p_stm.is_null() {
        return E_INVALIDARG;
    }
    let this = HlinkObj::from_persist(iface);
    let mut hdr = [0u8; 8];
    if stream_read_exact(p_stm, &mut hdr).is_err() {
        return E_FAIL;
    }
    let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let flags = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if magic != HLINK_SAVE_MAGIC {
        return E_FAIL;
    }

    let mut frame = None;
    let mut friendly = None;
    let mut new_mk: Option<Arc<RetainedCom>> = None;
    let mut loc = None;
    let is_abs = (flags & HLINK_SAVE_MONIKER_IS_ABSOLUTE) != 0;

    if (flags & HLINK_SAVE_TARGET_FRAME_PRESENT) != 0 {
        match read_stream_wstring(p_stm) {
            Ok(s) => frame = Some(s),
            Err(hr) => return hr,
        }
    }
    if (flags & HLINK_SAVE_FRIENDLY_PRESENT) != 0 {
        match read_stream_wstring(p_stm) {
            Ok(s) => friendly = Some(s),
            Err(hr) => return hr,
        }
    }
    if (flags & HLINK_SAVE_MONIKER_PRESENT) != 0 {
        let mut clsid_bytes = [0u8; 16];
        if let Err(hr) = stream_read_exact(p_stm, &mut clsid_bytes) {
            return hr;
        }
        let target_str = match read_stream_wstring(p_stm) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        let mk = match create_moniker_for_target(&target_str) {
            Ok(m) => m,
            Err(hr) => return hr,
        };
        new_mk = Some(Arc::new(RetainedCom(mk as usize)));
    }
    if (flags & HLINK_SAVE_LOCATION_PRESENT) != 0 {
        match read_stream_wstring(p_stm) {
            Ok(s) => loc = Some(s),
            Err(hr) => return hr,
        }
    }

    let old_mk = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.target_frame = frame;
        st.friendly_name = friendly;
        st.location = loc;
        st.absolute = is_abs;
        st.dirty = false;
        std::mem::replace(&mut st.moniker, new_mk)
    };
    drop(old_mk);
    S_OK
}

unsafe extern "win64" fn hl_ps_save(
    iface: *mut c_void,
    p_stm: *mut c_void,
    clear_dirty: BOOL,
) -> HRESULT {
    if p_stm.is_null() {
        return E_INVALIDARG;
    }
    let this = HlinkObj::from_persist(iface);
    let mk_opt = match resolve_moniker(this, HLINKGETREF_DEFAULT) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let (frame, friendly, loc, is_abs) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.target_frame.clone(),
            st.friendly_name.clone(),
            st.location.clone(),
            st.absolute,
        )
    };
    let mut flags: u32 = 0;
    if mk_opt.is_some() {
        flags |= HLINK_SAVE_MONIKER_PRESENT;
    }
    if is_abs {
        flags |= HLINK_SAVE_MONIKER_IS_ABSOLUTE;
    }
    if loc.is_some() {
        flags |= HLINK_SAVE_LOCATION_PRESENT;
    }
    if friendly.is_some() {
        flags |= HLINK_SAVE_FRIENDLY_PRESENT | 0x04;
    }
    if frame.is_some() {
        flags |= HLINK_SAVE_TARGET_FRAME_PRESENT;
    }

    let mut hdr = [0u8; 8];
    hdr[..4].copy_from_slice(&HLINK_SAVE_MAGIC.to_le_bytes());
    hdr[4..].copy_from_slice(&flags.to_le_bytes());
    let mut hr = match stream_write_all(p_stm, &hdr) {
        Ok(()) => S_OK,
        Err(e) => e,
    };
    if hr >= 0 {
        if let Some(ref f) = frame {
            hr = write_stream_wstring(p_stm, f);
        }
    }
    if hr >= 0 {
        if let Some(ref fr) = friendly {
            hr = write_stream_wstring(p_stm, fr);
        }
    }
    if hr >= 0 {
        if let Some(mk) = mk_opt {
            let mut clsid = CLSID_FileMoniker;
            let _ = com_call_slot_raw(mk, 3, &[&mut clsid as *mut Guid as u64]);
            let disp = moniker_display_name(mk).unwrap_or_default();
            if let Err(e) = stream_write_all(p_stm, &clsid.to_bytes()) {
                hr = e;
            } else {
                hr = write_stream_wstring(p_stm, &disp);
            }
        }
    }
    if hr >= 0 {
        if let Some(ref l) = loc {
            hr = write_stream_wstring(p_stm, l);
        }
    }
    if let Some(mk) = mk_opt {
        com_call_release(mk);
    }
    if hr >= 0 && clear_dirty != FALSE {
        (*this).state.lock().unwrap_or_else(|e| e.into_inner()).dirty = false;
    }
    hr
}

unsafe extern "win64" fn hl_ps_get_size_max(iface: *mut c_void, pcb: *mut u64) -> HRESULT {
    if pcb.is_null() {
        return E_POINTER;
    }
    let this = HlinkObj::from_persist(iface);
    let (frame, friendly, loc) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.target_frame.clone(), st.friendly_name.clone(), st.location.clone())
    };
    let mut sz: u64 = 8;
    let str_sz = |s: &str| 4u64 + ((s.encode_utf16().count() + 1) * 2) as u64;
    if let Some(ref f) = frame {
        sz += str_sz(f);
    }
    if let Some(ref fr) = friendly {
        sz += str_sz(fr);
    }
    if let Ok(Some(mk)) = resolve_moniker(this, HLINKGETREF_DEFAULT) {
        let disp = moniker_display_name(mk).unwrap_or_default();
        com_call_release(mk);
        sz += 16 + str_sz(&disp);
    }
    if let Some(ref l) = loc {
        sz += str_sz(l);
    }
    std::ptr::write_unaligned(pcb, sz);
    S_OK
}

// IDataObject on StdHlink
unsafe extern "win64" fn hl_do_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    HlinkObj::qi_impl(HlinkObj::from_data(iface), riid, ppv)
}
unsafe extern "win64" fn hl_do_add_ref(iface: *mut c_void) -> u32 {
    HlinkObj::add_ref_impl(HlinkObj::from_data(iface))
}
unsafe extern "win64" fn hl_do_release(iface: *mut c_void) -> u32 {
    HlinkObj::release_impl(HlinkObj::from_data(iface))
}
unsafe extern "win64" fn hl_do_not_impl() -> HRESULT {
    E_NOTIMPL
}

fn hlink_vtbl() -> *const usize {
    register_vtable_once(&HLINK_VTBL, || {
        [
            hl_qi as *const () as usize,
            hl_add_ref as *const () as usize,
            hl_release as *const () as usize,
            hl_set_hlink_site as *const () as usize,
            hl_get_hlink_site as *const () as usize,
            hl_set_moniker_reference as *const () as usize,
            hl_get_moniker_reference as *const () as usize,
            hl_set_string_reference as *const () as usize,
            hl_get_string_reference as *const () as usize,
            hl_set_friendly_name as *const () as usize,
            hl_get_friendly_name as *const () as usize,
            hl_set_target_frame_name as *const () as usize,
            hl_get_target_frame_name as *const () as usize,
            hl_get_misc_status as *const () as usize,
            hl_navigate as *const () as usize,
            hl_set_additional_params as *const () as usize,
            hl_get_additional_params as *const () as usize,
        ]
    })
}

fn hlink_ps_vtbl() -> *const usize {
    register_vtable_once(&HLINK_PS_VTBL, || {
        [
            hl_ps_qi as *const () as usize,
            hl_ps_add_ref as *const () as usize,
            hl_ps_release as *const () as usize,
            hl_ps_get_class_id as *const () as usize,
            hl_ps_is_dirty as *const () as usize,
            hl_ps_load as *const () as usize,
            hl_ps_save as *const () as usize,
            hl_ps_get_size_max as *const () as usize,
        ]
    })
}

fn hlink_do_vtbl() -> *const usize {
    register_vtable_once(&HLINK_DO_VTBL, || {
        [
            hl_do_qi as *const () as usize,
            hl_do_add_ref as *const () as usize,
            hl_do_release as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
            hl_do_not_impl as *const () as usize,
        ]
    })
}

unsafe fn create_std_hlink(
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    lock_module();
    let obj = Box::into_raw(Box::new(HlinkObj {
        vtbl_hlink: hlink_vtbl(),
        vtbl_persist: hlink_ps_vtbl(),
        vtbl_data: hlink_do_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(HlinkState {
            friendly_name: None,
            location: None,
            target_frame: None,
            moniker: None,
            site: None,
            site_data: 0,
            absolute: false,
            dirty: false,
        }),
    }));
    let hr = HlinkObj::qi_impl(obj, riid, ppv);
    HlinkObj::release_impl(obj);
    hr
}

// ---------------------------------------------------------------------------
// IEnumHLITEM + StdHlinkBrowseContext (IHlinkBrowseContext)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct HLITEM {
    u_hlid: u32,
    _pad: u32,
    pwz_friendly_name: LPWSTR,
}

const _: () = assert!(std::mem::size_of::<HLITEM>() == 16);

struct EnumHlItemInner {
    items: Vec<(u32, String)>,
    pos: Mutex<usize>,
}

type EnumHlItemObj = ComObj<EnumHlItemInner>;
static ENUM_HLITEM_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn ehl_qi(
    this: *mut EnumHlItemObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumHLITEM])
}
unsafe extern "win64" fn ehl_next(
    this: *mut EnumHlItemObj,
    celt: u32,
    rgelt: *mut HLITEM,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, 0);
    }
    if this.is_null() || rgelt.is_null() {
        return E_INVALIDARG;
    }
    let slice: Vec<(u32, String)> = {
        let mut pos = (*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let avail = (*this).inner.items.len().saturating_sub(*pos);
        let take = (celt as usize).min(avail);
        let out = (&(*this).inner.items)[*pos..*pos + take].to_vec();
        *pos += take;
        out
    };
    for (i, (id, name)) in slice.iter().enumerate() {
        std::ptr::write_unaligned(
            rgelt.add(i),
            HLITEM { u_hlid: *id, _pad: 0, pwz_friendly_name: alloc_co_wide(name) },
        );
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, slice.len() as u32);
    }
    if slice.len() == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn ehl_skip(this: *mut EnumHlItemObj, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut pos = (*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let new_pos = pos.saturating_add(celt as usize);
    if new_pos > (*this).inner.items.len() {
        *pos = (*this).inner.items.len();
        S_FALSE
    } else {
        *pos = new_pos;
        S_OK
    }
}
unsafe extern "win64" fn ehl_reset(this: *mut EnumHlItemObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}
unsafe extern "win64" fn ehl_clone(this: *mut EnumHlItemObj, pp_out: *mut *mut c_void) -> HRESULT {
    if pp_out.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let pos = *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let obj = ComObj::new(
        enum_hlitem_vtbl(),
        EnumHlItemInner { items: (*this).inner.items.clone(), pos: Mutex::new(pos) },
    );
    std::ptr::write_unaligned(pp_out, obj as *mut c_void);
    S_OK
}

fn enum_hlitem_vtbl() -> *const usize {
    register_vtable_once(&ENUM_HLITEM_VTBL, || {
        [
            ehl_qi as *const () as usize,
            com_add_ref::<EnumHlItemInner> as *const () as usize,
            com_release::<EnumHlItemInner> as *const () as usize,
            ehl_next as *const () as usize,
            ehl_skip as *const () as usize,
            ehl_reset as *const () as usize,
            ehl_clone as *const () as usize,
        ]
    })
}

struct RegisteredObj {
    cookie: u32,
    key: String,
    punk: Arc<RetainedCom>,
}

struct NavStackItem {
    hlid: u32,
    link: Arc<RetainedCom>,
}

struct BrowseCtxState {
    window_info: Option<Vec<u8>>,
    links: Vec<NavStackItem>,
    current: Option<usize>,
    next_hlid: u32,
    next_cookie: u32,
    registered: Vec<RegisteredObj>,
}

struct BrowseCtxInner {
    state: Mutex<BrowseCtxState>,
}

impl Drop for BrowseCtxInner {
    fn drop(&mut self) {
        let released = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (std::mem::take(&mut st.links), std::mem::take(&mut st.registered))
        };
        drop(released);
        unlock_module();
    }
}

type BrowseCtxObj = ComObj<BrowseCtxInner>;
static BROWSE_CTX_VTBL: OnceLock<[usize; 17]> = OnceLock::new();

impl BrowseCtxState {
    fn resolve_index(&self, hlid: u32) -> Option<usize> {
        if self.links.is_empty() {
            return None;
        }
        match hlid {
            HLID_PREVIOUS => self.current.and_then(|c| c.checked_sub(1)),
            HLID_NEXT => self.current.and_then(|c| {
                if c + 1 < self.links.len() {
                    Some(c + 1)
                } else {
                    None
                }
            }),
            HLID_CURRENT => self.current,
            HLID_STACKBOTTOM => Some(self.links.len() - 1),
            HLID_STACKTOP => Some(0),
            id => self.links.iter().position(|e| e.hlid == id),
        }
    }
}

unsafe extern "win64" fn hbc_qi(
    this: *mut BrowseCtxObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IHlinkBrowseContext])
}

unsafe extern "win64" fn hbc_register(
    this: *mut BrowseCtxObj,
    _reserved: u32,
    piunk: *mut c_void,
    pimk: *mut c_void,
    pdw_register: *mut u32,
) -> HRESULT {
    if this.is_null() || piunk.is_null() || pimk.is_null() || pdw_register.is_null() {
        return E_INVALIDARG;
    }
    let key = moniker_display_name(pimk).unwrap_or_default().to_ascii_lowercase();
    com_call_add_ref(piunk);
    let retained = Arc::new(RetainedCom(piunk as usize));
    let cookie = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let c = st.next_cookie;
        st.next_cookie = st.next_cookie.wrapping_add(1).max(1);
        st.registered.push(RegisteredObj { cookie: c, key, punk: retained });
        c
    };
    std::ptr::write_unaligned(pdw_register, cookie);
    S_OK
}

unsafe extern "win64" fn hbc_get_object(
    this: *mut BrowseCtxObj,
    pimk: *mut c_void,
    _bind_if_root: BOOL,
    ppiunk: *mut *mut c_void,
) -> HRESULT {
    if ppiunk.is_null() {
        return E_POINTER;
    }
    write_null_out(ppiunk);
    if this.is_null() || pimk.is_null() {
        return E_INVALIDARG;
    }
    let key = moniker_display_name(pimk).unwrap_or_default().to_ascii_lowercase();
    let found = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.registered.iter().find(|r| r.key == key).map(|r| Arc::clone(&r.punk))
    };
    if let Some(arc) = found {
        com_call_add_ref(arc.ptr());
        std::ptr::write_unaligned(ppiunk, arc.ptr());
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn hbc_revoke(this: *mut BrowseCtxObj, dw_register: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.registered.iter().position(|r| r.cookie == dw_register) {
            Some(st.registered.remove(idx))
        } else {
            None
        }
    };
    if let Some(r) = removed {
        drop(r);
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn hbc_set_browse_window_info(
    this: *mut BrowseCtxObj,
    phlbwi: *const u8,
) -> HRESULT {
    if this.is_null() || phlbwi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(phlbwi as *const u32) as usize;
    if cb < 4 || cb > 4096 {
        return E_INVALIDARG;
    }
    let mut copy = vec![0u8; cb];
    std::ptr::copy_nonoverlapping(phlbwi, copy.as_mut_ptr(), cb);
    (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).window_info = Some(copy);
    S_OK
}

unsafe extern "win64" fn hbc_get_browse_window_info(
    this: *mut BrowseCtxObj,
    phlbwi: *mut u8,
) -> HRESULT {
    if this.is_null() || phlbwi.is_null() {
        return E_INVALIDARG;
    }
    let info = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).window_info.clone();
    match info {
        Some(bytes) => {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), phlbwi, bytes.len());
            S_OK
        }
        None => {
            std::ptr::write_unaligned(phlbwi as *mut u32, 0u32);
            S_OK
        }
    }
}

unsafe extern "win64" fn hbc_set_initial_hlink(
    this: *mut BrowseCtxObj,
    pimk_target: *mut c_void,
    pwz_location: LPCWSTR,
    pwz_friendly_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.links.is_empty() {
            return CO_E_ALREADYINITIALIZED;
        }
    }
    let mut link: *mut c_void = std::ptr::null_mut();
    let hr = HlinkCreateFromMoniker(
        pimk_target,
        pwz_location,
        pwz_friendly_name,
        std::ptr::null_mut(),
        0,
        std::ptr::null_mut(),
        &IID_IHlink,
        &mut link,
    );
    if hr < 0 || link.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let retained = Arc::new(RetainedCom(link as usize));
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.links.is_empty() {
        drop(st);
        drop(retained);
        return CO_E_ALREADYINITIALIZED;
    }
    let id = st.next_hlid;
    st.next_hlid += 1;
    st.links.push(NavStackItem { hlid: id, link: retained });
    st.current = Some(0);
    S_OK
}

unsafe extern "win64" fn hbc_on_navigate_hlink(
    this: *mut BrowseCtxObj,
    grf_hlnf: u32,
    pmk_target: *mut c_void,
    pwz_location: LPCWSTR,
    pwz_friendly_name: LPCWSTR,
    pu_hlid: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (grf_hlnf & HLNF_CREATENOHISTORY) != 0 {
        if !pu_hlid.is_null() {
            std::ptr::write_unaligned(pu_hlid, 0);
        }
        return S_OK;
    }
    let mut link: *mut c_void = std::ptr::null_mut();
    let hr = HlinkCreateFromMoniker(
        pmk_target,
        pwz_location,
        pwz_friendly_name,
        std::ptr::null_mut(),
        0,
        std::ptr::null_mut(),
        &IID_IHlink,
        &mut link,
    );
    if hr < 0 || link.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let retained = Arc::new(RetainedCom(link as usize));
    let (id, discarded) = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let discarded = if let Some(cur) = st.current {
            if cur + 1 < st.links.len() {
                st.links.drain((cur + 1)..).collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let id = st.next_hlid;
        st.next_hlid += 1;
        st.links.push(NavStackItem { hlid: id, link: retained });
        st.current = Some(st.links.len() - 1);
        (id, discarded)
    };
    drop(discarded);
    if !pu_hlid.is_null() {
        std::ptr::write_unaligned(pu_hlid, id);
    }
    S_OK
}

unsafe extern "win64" fn hbc_update_hlink(
    this: *mut BrowseCtxObj,
    hlid: u32,
    target: *mut c_void,
    location: LPCWSTR,
    friendly_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.resolve_index(hlid).is_none() {
            return E_INVALIDARG;
        }
    }
    let mut link: *mut c_void = std::ptr::null_mut();
    let hr = HlinkCreateFromMoniker(
        target,
        location,
        friendly_name,
        std::ptr::null_mut(),
        0,
        std::ptr::null_mut(),
        &IID_IHlink,
        &mut link,
    );
    if hr < 0 || link.is_null() {
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let retained = Arc::new(RetainedCom(link as usize));
    let old = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.resolve_index(hlid) {
            Some(std::mem::replace(&mut st.links[idx].link, retained))
        } else {
            drop(st);
            drop(retained);
            return E_INVALIDARG;
        }
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn hbc_enum_navigation_stack(
    this: *mut BrowseCtxObj,
    _reserved: u32,
    grf_hlfnamef: u32,
    ppienum: *mut *mut c_void,
) -> HRESULT {
    if ppienum.is_null() {
        return E_POINTER;
    }
    write_null_out(ppienum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let snapshot: Vec<(u32, Arc<RetainedCom>)> = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.links.iter().map(|e| (e.hlid, Arc::clone(&e.link))).collect()
    };
    let mut items = Vec::with_capacity(snapshot.len());
    for (id, link) in snapshot {
        let mut fname: LPWSTR = std::ptr::null_mut();
        // IHlink::GetFriendlyName is slot 10
        let hr = com_call_slot_raw(
            link.ptr(),
            10,
            &[grf_hlfnamef as u64, &mut fname as *mut LPWSTR as u64],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT;
        let name = if hr >= 0 && !fname.is_null() {
            let s = strings::from_wide(fname);
            CoTaskMemFree(fname as *mut c_void);
            s
        } else {
            String::new()
        };
        items.push((id, name));
    }
    let obj = ComObj::new(enum_hlitem_vtbl(), EnumHlItemInner { items, pos: Mutex::new(0) });
    std::ptr::write_unaligned(ppienum, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn hbc_query_hlink(
    this: *mut BrowseCtxObj,
    grf_hlqf: u32,
    u_hlid: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = st.resolve_index(u_hlid) else {
        return S_FALSE;
    };
    if (grf_hlqf & HLQF_ISCURRENT) != 0 && st.current != Some(idx) {
        return S_FALSE;
    }
    if (grf_hlqf & (HLQF_ISVALID | HLQF_ISCURRENT)) != 0 || grf_hlqf == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn hbc_get_hlink(
    this: *mut BrowseCtxObj,
    hlid: u32,
    ppihl: *mut *mut c_void,
) -> HRESULT {
    if ppihl.is_null() {
        return E_POINTER;
    }
    write_null_out(ppihl);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let found = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.resolve_index(hlid).map(|i| Arc::clone(&st.links[i].link))
    };
    if let Some(link) = found {
        com_call_add_ref(link.ptr());
        std::ptr::write_unaligned(ppihl, link.ptr());
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn hbc_set_current_hlink(this: *mut BrowseCtxObj, hlid: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = st.resolve_index(hlid) else {
        return E_FAIL;
    };
    st.current = Some(idx);
    S_OK
}

unsafe extern "win64" fn hbc_clone(
    this: *mut BrowseCtxObj,
    piunk_outer: *mut c_void,
    riid: *const Guid,
    ppiunk_obj: *mut *mut c_void,
) -> HRESULT {
    if ppiunk_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(ppiunk_obj);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (win_info, links_copy, cur, next_hlid) = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let l: Vec<NavStackItem> = st
            .links
            .iter()
            .map(|e| NavStackItem { hlid: e.hlid, link: Arc::clone(&e.link) })
            .collect();
        (st.window_info.clone(), l, st.current, st.next_hlid)
    };
    if !piunk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    lock_module();
    let cloned = ComObj::new(
        browse_ctx_vtbl(),
        BrowseCtxInner {
            state: Mutex::new(BrowseCtxState {
                window_info: win_info,
                links: links_copy,
                current: cur,
                next_hlid,
                next_cookie: 1,
                registered: Vec::new(),
            }),
        },
    );
    let hr = com_call_qi(cloned as *mut c_void, riid, ppiunk_obj);
    com_call_release(cloned as *mut c_void);
    hr
}

unsafe extern "win64" fn hbc_close(this: *mut BrowseCtxObj, _reserved: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let released = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.current = None;
        (std::mem::take(&mut st.links), std::mem::take(&mut st.registered))
    };
    drop(released);
    S_OK
}

fn browse_ctx_vtbl() -> *const usize {
    register_vtable_once(&BROWSE_CTX_VTBL, || {
        [
            hbc_qi as *const () as usize,
            com_add_ref::<BrowseCtxInner> as *const () as usize,
            com_release::<BrowseCtxInner> as *const () as usize,
            hbc_register as *const () as usize,
            hbc_get_object as *const () as usize,
            hbc_revoke as *const () as usize,
            hbc_set_browse_window_info as *const () as usize,
            hbc_get_browse_window_info as *const () as usize,
            hbc_set_initial_hlink as *const () as usize,
            hbc_on_navigate_hlink as *const () as usize,
            hbc_update_hlink as *const () as usize,
            hbc_enum_navigation_stack as *const () as usize,
            hbc_query_hlink as *const () as usize,
            hbc_get_hlink as *const () as usize,
            hbc_set_current_hlink as *const () as usize,
            hbc_clone as *const () as usize,
            hbc_close as *const () as usize,
        ]
    })
}

unsafe fn create_browse_ctx(
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    lock_module();
    let obj = ComObj::new(
        browse_ctx_vtbl(),
        BrowseCtxInner {
            state: Mutex::new(BrowseCtxState {
                window_info: None,
                links: Vec::new(),
                current: None,
                next_hlid: 1,
                next_cookie: 1,
                registered: Vec::new(),
            }),
        },
    );
    let hr = com_call_qi(obj as *mut c_void, riid, ppv);
    com_call_release(obj as *mut c_void);
    hr
}

// ---------------------------------------------------------------------------
// ExtensionServices (IExtensionServices + IAuthenticate + IHttpNegotiate)
// ---------------------------------------------------------------------------

struct ExtServState {
    hwnd: usize,
    username: Option<String>,
    password: Option<String>,
    headers: Option<String>,
}

#[repr(C)]
struct ExtServObj {
    vtbl_ext: *const usize,
    vtbl_auth: *const usize,
    vtbl_http: *const usize,
    refs: AtomicU32,
    state: Mutex<ExtServState>,
}

static EXTSERV_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static EXTSERV_AUTH_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static EXTSERV_HTTP_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl ExtServObj {
    unsafe fn from_auth(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_auth);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_http(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_http);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn auth_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_auth);
        (this as *mut u8).add(off) as *mut c_void
    }
    unsafe fn http_iface(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_http);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
        if iid == IID_IUnknown || iid == IID_IExtensionServices {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IAuthenticate {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::auth_iface(this));
            S_OK
        } else if iid == IID_IHttpNegotiate {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::http_iface(this));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

fn normalize_headers(h: Option<String>) -> Option<String> {
    h.map(|s| {
        if !s.is_empty() && !s.ends_with('\n') && !s.ends_with('\r') {
            format!("{s}\r\n")
        } else {
            s
        }
    })
}

unsafe extern "win64" fn es_qi(
    this: *mut ExtServObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ExtServObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn es_add_ref(this: *mut ExtServObj) -> u32 {
    ExtServObj::add_ref_impl(this)
}
unsafe extern "win64" fn es_release(this: *mut ExtServObj) -> u32 {
    ExtServObj::release_impl(this)
}
unsafe extern "win64" fn es_set_headers(this: *mut ExtServObj, headers: LPCWSTR) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).headers =
        normalize_headers(strings::from_wide_opt(headers));
    S_OK
}
unsafe extern "win64" fn es_set_auth(
    this: *mut ExtServObj,
    hwnd: HWND,
    username: LPCWSTR,
    password: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.hwnd = hwnd as usize;
    st.username = strings::from_wide_opt(username);
    st.password = strings::from_wide_opt(password);
    S_OK
}

unsafe extern "win64" fn es_auth_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ExtServObj::qi_impl(ExtServObj::from_auth(iface), riid, ppv)
}
unsafe extern "win64" fn es_auth_add_ref(iface: *mut c_void) -> u32 {
    ExtServObj::add_ref_impl(ExtServObj::from_auth(iface))
}
unsafe extern "win64" fn es_auth_release(iface: *mut c_void) -> u32 {
    ExtServObj::release_impl(ExtServObj::from_auth(iface))
}
unsafe extern "win64" fn es_auth_authenticate(
    iface: *mut c_void,
    phwnd: *mut HWND,
    psz_user: *mut LPWSTR,
    psz_pass: *mut LPWSTR,
) -> HRESULT {
    if phwnd.is_null() || psz_user.is_null() || psz_pass.is_null() {
        return E_INVALIDARG;
    }
    let this = ExtServObj::from_auth(iface);
    let (hwnd, user, pass) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.hwnd, st.username.clone(), st.password.clone())
    };
    std::ptr::write_unaligned(phwnd, hwnd as HWND);
    std::ptr::write_unaligned(psz_user, alloc_co_wide_opt(user.as_deref()));
    std::ptr::write_unaligned(psz_pass, alloc_co_wide_opt(pass.as_deref()));
    S_OK
}

unsafe extern "win64" fn es_http_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ExtServObj::qi_impl(ExtServObj::from_http(iface), riid, ppv)
}
unsafe extern "win64" fn es_http_add_ref(iface: *mut c_void) -> u32 {
    ExtServObj::add_ref_impl(ExtServObj::from_http(iface))
}
unsafe extern "win64" fn es_http_release(iface: *mut c_void) -> u32 {
    ExtServObj::release_impl(ExtServObj::from_http(iface))
}
unsafe extern "win64" fn es_http_beginning_tx(
    iface: *mut c_void,
    _sz_url: LPCWSTR,
    _sz_headers: LPCWSTR,
    _reserved: u32,
    psz_additional: *mut LPWSTR,
) -> HRESULT {
    if psz_additional.is_null() {
        return E_INVALIDARG;
    }
    let this = ExtServObj::from_http(iface);
    let headers = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).headers.clone();
    std::ptr::write_unaligned(psz_additional, alloc_co_wide_opt(headers.as_deref()));
    S_OK
}
unsafe extern "win64" fn es_http_on_response(
    _iface: *mut c_void,
    _code: u32,
    _resp_headers: LPCWSTR,
    _req_headers: LPCWSTR,
    psz_additional: *mut LPWSTR,
) -> HRESULT {
    write_null_out(psz_additional);
    S_OK
}

fn extserv_vtbl() -> *const usize {
    register_vtable_once(&EXTSERV_VTBL, || {
        [
            es_qi as *const () as usize,
            es_add_ref as *const () as usize,
            es_release as *const () as usize,
            es_set_headers as *const () as usize,
            es_set_auth as *const () as usize,
        ]
    })
}
fn extserv_auth_vtbl() -> *const usize {
    register_vtable_once(&EXTSERV_AUTH_VTBL, || {
        [
            es_auth_qi as *const () as usize,
            es_auth_add_ref as *const () as usize,
            es_auth_release as *const () as usize,
            es_auth_authenticate as *const () as usize,
        ]
    })
}
fn extserv_http_vtbl() -> *const usize {
    register_vtable_once(&EXTSERV_HTTP_VTBL, || {
        [
            es_http_qi as *const () as usize,
            es_http_add_ref as *const () as usize,
            es_http_release as *const () as usize,
            es_http_beginning_tx as *const () as usize,
            es_http_on_response as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Class Factory
// ---------------------------------------------------------------------------

enum HlinkClass {
    StdHlink,
    StdHlinkBrowseContext,
}

type HlinkFactoryObj = ComObj<HlinkClass>;
static HLINK_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn hl_cf_qi(
    this: *mut HlinkFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn hl_cf_create(
    this: *mut HlinkFactoryObj,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    match (*this).inner {
        HlinkClass::StdHlink => create_std_hlink(outer, riid, ppv),
        HlinkClass::StdHlinkBrowseContext => create_browse_ctx(outer, riid, ppv),
    }
}
unsafe extern "win64" fn hl_cf_lock(_this: *mut HlinkFactoryObj, f_lock: BOOL) -> HRESULT {
    if f_lock != FALSE {
        lock_module();
    } else {
        unlock_module();
    }
    S_OK
}

fn hlink_cf_vtbl() -> *const usize {
    register_vtable_once(&HLINK_CF_VTBL, || {
        [
            hl_cf_qi as *const () as usize,
            com_add_ref::<HlinkClass> as *const () as usize,
            com_release::<HlinkClass> as *const () as usize,
            hl_cf_create as *const () as usize,
            hl_cf_lock as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MODULE_REFS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let kind = if clsid == CLSID_StdHlink {
        HlinkClass::StdHlink
    } else if clsid == CLSID_StdHlinkBrowseContext {
        HlinkClass::StdHlinkBrowseContext
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(hlink_cf_vtbl(), kind);
    let hr = com_call_qi(cf as *mut c_void, riid, ppv);
    com_call_release(cf as *mut c_void);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn HlinkCreateFromMoniker(
    pimk_trgt: *mut c_void,
    pwz_location: LPCWSTR,
    pwz_friendly_name: LPCWSTR,
    pihl_site: *mut c_void,
    dw_site_data: u32,
    piunk_outer: *mut c_void,
    riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    if ppv_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_obj);
    let mut hl: *mut c_void = std::ptr::null_mut();
    let hr = create_std_hlink(piunk_outer, &IID_IHlink, &mut hl);
    if hr < 0 || hl.is_null() {
        return hr;
    }
    let _ = com_call_slot_raw(
        hl,
        5,
        &[
            (HLINKSETF_LOCATION | HLINKSETF_TARGET) as u64,
            pimk_trgt as u64,
            pwz_location as u64,
        ],
    );
    if !pwz_friendly_name.is_null() {
        let _ = com_call_slot_raw(hl, 9, &[pwz_friendly_name as u64]);
    }
    if !pihl_site.is_null() {
        let _ = com_call_slot_raw(hl, 3, &[pihl_site as u64, dw_site_data as u64]);
    }
    let qi_hr = com_call_qi(hl, riid, ppv_obj);
    com_call_release(hl);
    qi_hr
}

pub unsafe extern "win64" fn HlinkCreateFromString(
    pwz_target: LPCWSTR,
    pwz_location: LPCWSTR,
    pwz_friendly_name: LPCWSTR,
    pihl_site: *mut c_void,
    dw_site_data: u32,
    piunk_outer: *mut c_void,
    riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    if ppv_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_obj);
    let mut hl: *mut c_void = std::ptr::null_mut();
    let hr = create_std_hlink(piunk_outer, &IID_IHlink, &mut hl);
    if hr < 0 || hl.is_null() {
        return hr;
    }
    let target_opt = strings::from_wide_opt(pwz_target);
    let loc_opt = strings::from_wide_opt(pwz_location);
    let (split_tgt, split_loc): (Option<String>, Option<String>) = match target_opt {
        Some(t) => {
            if let Some(hash) = t.find('#') {
                let left = &t[..hash];
                let right = &t[hash + 1..];
                let tgt = if left.is_empty() { None } else { Some(left.to_string()) };
                let loc = loc_opt.or_else(|| Some(right.to_string()));
                (tgt, loc)
            } else {
                (Some(t), loc_opt)
            }
        }
        None => (None, loc_opt),
    };
    let tgt_w = split_tgt.as_deref().map(strings::to_wide_z);
    let loc_w = split_loc.as_deref().map(strings::to_wide_z);
    let _ = com_call_slot_raw(
        hl,
        7,
        &[
            (HLINKSETF_TARGET | HLINKSETF_LOCATION) as u64,
            tgt_w.as_ref().map_or(0, |v| v.as_ptr() as u64),
            loc_w.as_ref().map_or(0, |v| v.as_ptr() as u64),
        ],
    );
    if !pwz_friendly_name.is_null() {
        let _ = com_call_slot_raw(hl, 9, &[pwz_friendly_name as u64]);
    }
    if !pihl_site.is_null() {
        let _ = com_call_slot_raw(hl, 3, &[pihl_site as u64, dw_site_data as u64]);
    }
    let qi_hr = com_call_qi(hl, riid, ppv_obj);
    com_call_release(hl);
    qi_hr
}

pub unsafe extern "win64" fn HlinkCreateFromData(
    _pi_data_obj: *mut c_void,
    _pihl_site: *mut c_void,
    _dw_site_data: u32,
    _piunk_outer: *mut c_void,
    _riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv_obj);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkQueryCreateFromData(_pi_data_obj: *mut c_void) -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn HlinkCreateBrowseContext(
    piunk_outer: *mut c_void,
    riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    create_browse_ctx(piunk_outer, riid, ppv_obj)
}

pub unsafe extern "win64" fn HlinkClone(
    hlink: *mut c_void,
    riid: *const Guid,
    hls: *mut c_void,
    site_data: u32,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if hlink.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let mut target: LPWSTR = std::ptr::null_mut();
    let mut loc: LPWSTR = std::ptr::null_mut();
    // IHlink::GetStringReference is slot 8
    let hr = com_call_slot_raw(
        hlink,
        8,
        &[
            HLINKGETREF_DEFAULT as u64,
            &mut target as *mut LPWSTR as u64,
            &mut loc as *mut LPWSTR as u64,
        ],
    )
    .unwrap_or(E_FAIL as u64) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let mut fname: LPWSTR = std::ptr::null_mut();
    let _ = com_call_slot_raw(hlink, 10, &[0, &mut fname as *mut LPWSTR as u64]);

    let res = HlinkCreateFromString(
        target,
        loc,
        fname,
        hls,
        site_data,
        std::ptr::null_mut(),
        riid,
        ppv,
    );
    if !target.is_null() {
        CoTaskMemFree(target as *mut c_void);
    }
    if !loc.is_null() {
        CoTaskMemFree(loc as *mut c_void);
    }
    if !fname.is_null() {
        CoTaskMemFree(fname as *mut c_void);
    }
    res
}

pub unsafe extern "win64" fn HlinkNavigate(
    phl: *mut c_void,
    phl_frame: *mut c_void,
    grf_hlnf: u32,
    pbc: *mut c_void,
    pbsc: *mut c_void,
    phl_bc: *mut c_void,
) -> HRESULT {
    if !phl_frame.is_null() {
        // IHlinkFrame::Navigate is slot 5
        com_call_slot_raw(
            phl_frame,
            5,
            &[grf_hlnf as u64, pbc as u64, pbsc as u64, phl as u64],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT
    } else if !phl.is_null() {
        // IHlink::Navigate is slot 14
        com_call_slot_raw(
            phl,
            14,
            &[grf_hlnf as u64, pbc as u64, pbsc as u64, phl_bc as u64],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn HlinkOnNavigate(
    phl_frame: *mut c_void,
    phl_bc: *mut c_void,
    grf_hlnf: u32,
    pmk_target: *mut c_void,
    pwz_location: LPCWSTR,
    pwz_friendly_name: LPCWSTR,
    pu_hlid: *mut u32,
) -> HRESULT {
    let mut r = if !phl_bc.is_null() {
        // IHlinkBrowseContext::OnNavigateHlink is slot 9
        com_call_slot_raw(
            phl_bc,
            9,
            &[
                grf_hlnf as u64,
                pmk_target as u64,
                pwz_location as u64,
                pwz_friendly_name as u64,
                pu_hlid as u64,
            ],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT
    } else {
        S_OK
    };
    if !phl_frame.is_null() {
        // IHlinkFrame::OnNavigate is slot 6
        r = com_call_slot_raw(
            phl_frame,
            6,
            &[
                grf_hlnf as u64,
                pmk_target as u64,
                pwz_location as u64,
                pwz_friendly_name as u64,
                0,
            ],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT;
    }
    r
}

pub unsafe extern "win64" fn HlinkNavigateToStringReference(
    pwz_target: LPCWSTR,
    pwz_location: LPCWSTR,
    pihl_site: *mut c_void,
    dw_site_data: u32,
    pihl_frame: *mut c_void,
    grf_hlnf: u32,
    pibc: *mut c_void,
    pibsc: *mut c_void,
    pihl_bc: *mut c_void,
) -> HRESULT {
    let mut hlink: *mut c_void = std::ptr::null_mut();
    let hr = HlinkCreateFromString(
        pwz_target,
        pwz_location,
        std::ptr::null(),
        pihl_site,
        dw_site_data,
        std::ptr::null_mut(),
        &IID_IHlink,
        &mut hlink,
    );
    if hr < 0 {
        return hr;
    }
    let nav_hr = HlinkNavigate(hlink, pihl_frame, grf_hlnf, pibc, pibsc, pihl_bc);
    com_call_release(hlink);
    nav_hr
}

pub unsafe extern "win64" fn HlinkSimpleNavigateToString(
    sz_target: LPCWSTR,
    sz_location: LPCWSTR,
    sz_target_frame_name: LPCWSTR,
    p_unk: *mut c_void,
    pbc: *mut c_void,
    pbsc: *mut c_void,
    grf_hlnf: u32,
    _dw_reserved: u32,
) -> HRESULT {
    let mut hlink: *mut c_void = std::ptr::null_mut();
    let hr = HlinkCreateFromString(
        sz_target,
        sz_location,
        std::ptr::null(),
        std::ptr::null_mut(),
        0,
        std::ptr::null_mut(),
        &IID_IHlink,
        &mut hlink,
    );
    if hr < 0 {
        return hr;
    }
    if !sz_target_frame_name.is_null() {
        let _ = com_call_slot_raw(hlink, 11, &[sz_target_frame_name as u64]);
    }
    let mut frame: *mut c_void = std::ptr::null_mut();
    if !p_unk.is_null() {
        let _ = com_call_qi(p_unk, &IID_IHlinkFrame, &mut frame);
    }
    let nav_hr = HlinkNavigate(hlink, frame, grf_hlnf, pbc, pbsc, std::ptr::null_mut());
    if !frame.is_null() {
        com_call_release(frame);
    }
    com_call_release(hlink);
    nav_hr
}

pub unsafe extern "win64" fn HlinkSimpleNavigateToMoniker(
    pmk_target: *mut c_void,
    sz_location: LPCWSTR,
    sz_target_frame_name: LPCWSTR,
    p_unk: *mut c_void,
    pbc: *mut c_void,
    pbsc: *mut c_void,
    grf_hlnf: u32,
    dw_reserved: u32,
) -> HRESULT {
    let target_str = moniker_display_name(pmk_target);
    let target_w = target_str.as_deref().map(strings::to_wide_z);
    HlinkSimpleNavigateToString(
        target_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        sz_location,
        sz_target_frame_name,
        p_unk,
        pbc,
        pbsc,
        grf_hlnf,
        dw_reserved,
    )
}

pub unsafe extern "win64" fn HlinkNavigateString(p_unk: *mut c_void, sz_target: LPCWSTR) -> HRESULT {
    HlinkSimpleNavigateToString(
        sz_target,
        std::ptr::null(),
        std::ptr::null(),
        p_unk,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        0,
        0,
    )
}

pub unsafe extern "win64" fn HlinkUpdateStackItem(
    frame: *mut c_void,
    bc: *mut c_void,
    hlid: u32,
    target: *mut c_void,
    location: LPCWSTR,
    friendly_name: LPCWSTR,
) -> HRESULT {
    if frame.is_null() && bc.is_null() {
        return E_INVALIDARG;
    }
    if !frame.is_null() {
        // IHlinkFrame::UpdateHlink is slot 7
        com_call_slot_raw(
            frame,
            7,
            &[hlid as u64, target as u64, location as u64, friendly_name as u64],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT
    } else {
        // IHlinkBrowseContext::UpdateHlink is slot 10
        com_call_slot_raw(
            bc,
            10,
            &[hlid as u64, target as u64, location as u64, friendly_name as u64],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT
    }
}

pub unsafe extern "win64" fn HlinkOnRenameDocument(
    _dw_reserved: u32,
    _pihl_bc: *mut c_void,
    _pimk_old: *mut c_void,
    _pimk_new: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkParseDisplayName(
    _pibc: *mut c_void,
    pwz_display_name: LPCWSTR,
    _f_no_force_abs: BOOL,
    pcch_eaten: *mut u32,
    ppimk: *mut *mut c_void,
) -> HRESULT {
    if ppimk.is_null() || pcch_eaten.is_null() {
        return E_POINTER;
    }
    write_null_out(ppimk);
    std::ptr::write_unaligned(pcch_eaten, 0);
    let Some(raw) = strings::from_wide_opt(pwz_display_name) else {
        return E_INVALIDARG;
    };
    let total_units = raw.encode_utf16().count() as u32;
    let mk = if raw.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:")) {
        let stripped = raw.get(5..).unwrap_or("").trim_start_matches('/');
        create_file_moniker_obj(stripped.to_string())
    } else {
        match create_moniker_for_target(&raw) {
            Ok(m) => m,
            Err(hr) => return hr,
        }
    };
    std::ptr::write_unaligned(ppimk, mk);
    std::ptr::write_unaligned(pcch_eaten, total_units);
    S_OK
}

pub unsafe extern "win64" fn HlinkResolveMonikerForData(
    pimk_reference: *mut c_void,
    _reserved: u32,
    pibc: *mut c_void,
    _c_fmtetc: u32,
    _rg_fmtetc: *const c_void,
    _pibsc: *mut c_void,
    _pimk_base: *mut c_void,
) -> HRESULT {
    if pimk_reference.is_null() {
        return E_INVALIDARG;
    }
    let bc = if !pibc.is_null() {
        com_call_add_ref(pibc);
        pibc
    } else {
        create_simple_bind_ctx()
    };
    let mut obj: *mut c_void = std::ptr::null_mut();
    // IMoniker::BindToStorage is slot 9
    let hr = com_call_slot_raw(
        pimk_reference,
        9,
        &[
            bc as u64,
            0,
            &IID_IUnknown as *const Guid as u64,
            &mut obj as *mut *mut c_void as u64,
        ],
    )
    .unwrap_or(E_NOTIMPL as u64) as HRESULT;
    if !obj.is_null() {
        com_call_release(obj);
    }
    com_call_release(bc);
    hr
}

pub unsafe extern "win64" fn HlinkResolveStringForData(
    pwz_reference: LPCWSTR,
    reserved: u32,
    pibc: *mut c_void,
    c_fmtetc: u32,
    rg_fmtetc: *const c_void,
    pibsc: *mut c_void,
    pimk_base: *mut c_void,
) -> HRESULT {
    let mut eaten: u32 = 0;
    let mut mk: *mut c_void = std::ptr::null_mut();
    let hr = HlinkParseDisplayName(pibc, pwz_reference, FALSE, &mut eaten, &mut mk);
    if hr < 0 {
        return hr;
    }
    let res = HlinkResolveMonikerForData(mk, reserved, pibc, c_fmtetc, rg_fmtetc, pibsc, pimk_base);
    com_call_release(mk);
    res
}

pub unsafe extern "win64" fn HlinkIsShortcut(pwz_file_name: LPCWSTR) -> HRESULT {
    let Some(s) = strings::from_wide_opt(pwz_file_name) else {
        return E_INVALIDARG;
    };
    let is_url = s
        .len()
        .checked_sub(4)
        .and_then(|start| s.get(start..))
        .is_some_and(|ext| ext.eq_ignore_ascii_case(".url"));
    if is_url {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn HlinkSetSpecialReference(
    u_reference: u32,
    pwz_reference: LPCWSTR,
) -> HRESULT {
    let value_name = match u_reference {
        HLSR_HOME => "Start Page",
        HLSR_SEARCHPAGE => "Search Page",
        HLSR_HISTORYFOLDER => return E_NOTIMPL,
        _ => return E_INVALIDARG,
    };
    let val = strings::from_wide_opt(pwz_reference).unwrap_or_default();
    SPECIAL_REFS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(u_reference, val.clone());

    let subkey = strings::to_wide_z("Software\\Microsoft\\Internet Explorer\\Main");
    let mut hkey: HANDLE = std::ptr::null_mut();
    if RegCreateKeyExW(
        HKEY_CURRENT_USER,
        subkey.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_WRITE,
        std::ptr::null_mut(),
        &mut hkey,
        std::ptr::null_mut(),
    ) == ERROR_SUCCESS
    {
        let vname = strings::to_wide_z(value_name);
        let wide = strings::to_wide_z(&val);
        let mut bytes = Vec::with_capacity(wide.len() * 2);
        for u in wide {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let _ = RegSetValueExW(
            hkey,
            vname.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
        RegCloseKey(hkey);
    }
    S_OK
}

pub unsafe extern "win64" fn HlinkGetSpecialReference(
    u_reference: u32,
    ppwz_reference: *mut LPWSTR,
) -> HRESULT {
    if ppwz_reference.is_null() {
        return E_POINTER;
    }
    write_null_out(ppwz_reference);
    let value_name = match u_reference {
        HLSR_HOME => "Start Page",
        HLSR_SEARCHPAGE => "Search Page",
        HLSR_HISTORYFOLDER => return E_NOTIMPL,
        _ => return E_INVALIDARG,
    };

    let subkey = strings::to_wide_z("Software\\Microsoft\\Internet Explorer\\Main");
    let mut hkey: HANDLE = std::ptr::null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) == ERROR_SUCCESS {
        let vname = strings::to_wide_z(value_name);
        let mut ty: u32 = 0;
        let mut cb: u32 = 0;
        if RegQueryValueExW(
            hkey,
            vname.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut cb,
        ) == ERROR_SUCCESS
            && cb > 0
        {
            let mut buf = vec![0u8; cb as usize + 2];
            let mut read_cb = cb;
            if RegQueryValueExW(
                hkey,
                vname.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut read_cb,
            ) == ERROR_SUCCESS
            {
                RegCloseKey(hkey);
                let units = (read_cb as usize) / 2;
                let mut w = Vec::with_capacity(units);
                for i in 0..units {
                    let u = u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]]);
                    if u == 0 {
                        break;
                    }
                    w.push(u);
                }
                let s = String::from_utf16_lossy(&w);
                std::ptr::write_unaligned(ppwz_reference, alloc_co_wide(&s));
                return S_OK;
            }
        }
        RegCloseKey(hkey);
    }

    if let Some(cached) = SPECIAL_REFS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&u_reference)
        .cloned()
    {
        std::ptr::write_unaligned(ppwz_reference, alloc_co_wide(&cached));
        return S_OK;
    }

    // HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)
    (0x8007_0000u32 | ERROR_FILE_NOT_FOUND) as HRESULT
}

pub unsafe extern "win64" fn HlinkTranslateURL(
    pwz_url: LPCWSTR,
    grf_flags: u32,
    ppwz_translated_url: *mut LPWSTR,
) -> HRESULT {
    if ppwz_translated_url.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppwz_translated_url);
    let Some(s) = strings::from_wide_opt(pwz_url) else {
        return E_INVALIDARG;
    };
    // Map HlinkTranslateURL flags to TranslateURL rules; output uses CoTaskMemAlloc.
    let trans_flags = if grf_flags == 0 {
        crate::misc::url::TRANSLATEURL_FL_GUESS_PROTOCOL
    } else {
        grf_flags & 0x3
    };
    match crate::misc::url::translate_url_str(&s, trans_flags) {
        Ok(Some(t)) => {
            let mem = alloc_co_wide(&t);
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(ppwz_translated_url, mem);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn HlinkCreateExtensionServices(
    pwz_additional_headers: LPCWSTR,
    phwnd: HWND,
    psz_username: LPCWSTR,
    psz_password: LPCWSTR,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    lock_module();
    let obj = Box::into_raw(Box::new(ExtServObj {
        vtbl_ext: extserv_vtbl(),
        vtbl_auth: extserv_auth_vtbl(),
        vtbl_http: extserv_http_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ExtServState {
            hwnd: phwnd as usize,
            username: strings::from_wide_opt(psz_username),
            password: strings::from_wide_opt(psz_password),
            headers: normalize_headers(strings::from_wide_opt(pwz_additional_headers)),
        }),
    }));
    let hr = ExtServObj::qi_impl(obj, riid, ppv);
    ExtServObj::release_impl(obj);
    hr
}

pub unsafe extern "win64" fn HlinkGetValueFromParams(
    pwz_params: LPCWSTR,
    pwz_name: LPCWSTR,
    ppwz_value: *mut LPWSTR,
) -> HRESULT {
    if ppwz_value.is_null() {
        return E_POINTER;
    }
    write_null_out(ppwz_value);
    let (Some(params), Some(name)) =
        (strings::from_wide_opt(pwz_params), strings::from_wide_opt(pwz_name))
    else {
        return E_INVALIDARG;
    };
    for pair in params.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.trim().eq_ignore_ascii_case(name.trim()) {
                let mem = alloc_co_wide(v.trim());
                if mem.is_null() {
                    return E_OUTOFMEMORY;
                }
                std::ptr::write_unaligned(ppwz_value, mem);
                return S_OK;
            }
        }
    }
    S_FALSE
}

pub unsafe extern "win64" fn OleSaveToStreamEx(
    _p_pstrm: *mut c_void,
    _p_stm: *mut c_void,
    _f_clear_dirty: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkCreateShortcut(
    _grf_hlshortc: u32,
    _pihl: *mut c_void,
    _pwz_dir: LPCWSTR,
    _pwz_file_name: LPCWSTR,
    ppwz_shortcut_file: *mut LPWSTR,
    _dw_reserved: u32,
) -> HRESULT {
    write_null_out(ppwz_shortcut_file);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkCreateShortcutFromMoniker(
    _grf_hlshortc: u32,
    _pimk_target: *mut c_void,
    _pwz_location: LPCWSTR,
    _pwz_dir: LPCWSTR,
    _pwz_file_name: LPCWSTR,
    ppwz_shortcut_file: *mut LPWSTR,
    _dw_reserved: u32,
) -> HRESULT {
    write_null_out(ppwz_shortcut_file);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkCreateShortcutFromString(
    _grf_hlshortc: u32,
    _pwz_target: LPCWSTR,
    _pwz_location: LPCWSTR,
    _pwz_dir: LPCWSTR,
    _pwz_file_name: LPCWSTR,
    ppwz_shortcut_file: *mut LPWSTR,
    _dw_reserved: u32,
) -> HRESULT {
    write_null_out(ppwz_shortcut_file);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkResolveShortcut(
    _pwz_shortcut_file_name: LPCWSTR,
    _pihl_site: *mut c_void,
    _dw_site_data: u32,
    _piunk_outer: *mut c_void,
    _riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv_obj);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkResolveShortcutToMoniker(
    _pwz_shortcut_file_name: LPCWSTR,
    ppimk_target: *mut *mut c_void,
    ppwz_location: *mut LPWSTR,
) -> HRESULT {
    write_null_out(ppimk_target);
    write_null_out(ppwz_location);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkResolveShortcutToString(
    _pwz_shortcut_file_name: LPCWSTR,
    ppwz_target: *mut LPWSTR,
    ppwz_location: *mut LPWSTR,
) -> HRESULT {
    write_null_out(ppwz_target);
    write_null_out(ppwz_location);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkPreprocessMoniker(
    _pibc: *mut c_void,
    pimk_in: *mut c_void,
    ppimk_out: *mut *mut c_void,
) -> HRESULT {
    if ppimk_out.is_null() {
        return E_POINTER;
    }
    write_null_out(ppimk_out);
    if pimk_in.is_null() {
        return E_INVALIDARG;
    }
    com_call_add_ref(pimk_in);
    std::ptr::write_unaligned(ppimk_out, pimk_in);
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CreateStreamOnHGlobal;

    #[test]
    fn hlink_create_clone_persist_and_helpers() {
        unsafe {
            // HlinkIsShortcut
            let url_file = strings::to_wide_z("C:\\Desktop\\site.URL");
            let txt_file = strings::to_wide_z("notes.txt");
            assert_eq!(HlinkIsShortcut(url_file.as_ptr()), S_OK);
            assert_eq!(HlinkIsShortcut(txt_file.as_ptr()), S_FALSE);
            assert_eq!(HlinkIsShortcut(std::ptr::null()), E_INVALIDARG);

            // HlinkCreateFromString with #fragment split
            let target = strings::to_wide_z("https://example.com/page#section2");
            let fname = strings::to_wide_z("Example Page");
            let mut hl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                HlinkCreateFromString(
                    target.as_ptr(),
                    std::ptr::null(),
                    fname.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &IID_IHlink,
                    &mut hl,
                ),
                S_OK
            );
            assert!(!hl.is_null());

            let mut out_tgt: LPWSTR = std::ptr::null_mut();
            let mut out_loc: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    hl,
                    8,
                    &[
                        HLINKGETREF_DEFAULT as u64,
                        &mut out_tgt as *mut LPWSTR as u64,
                        &mut out_loc as *mut LPWSTR as u64,
                    ]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(strings::from_wide(out_tgt), "https://example.com/page");
            assert_eq!(strings::from_wide(out_loc), "section2");
            CoTaskMemFree(out_tgt as *mut c_void);
            CoTaskMemFree(out_loc as *mut c_void);

            // HlinkClone
            let mut cloned: *mut c_void = std::ptr::null_mut();
            assert_eq!(HlinkClone(hl, &IID_IHlink, std::ptr::null_mut(), 0, &mut cloned), S_OK);
            let mut out_fn: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(cloned, 10, &[0, &mut out_fn as *mut LPWSTR as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(strings::from_wide(out_fn), "Example Page");
            CoTaskMemFree(out_fn as *mut c_void);
            com_call_release(cloned);

            // IPersistStream Save + Load roundtrip
            let mut ps: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(hl, &IID_IPersistStream, &mut ps), S_OK);
            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stm), S_OK);
            assert_eq!(
                com_call_slot_raw(ps, 6, &[stm as u64, TRUE as u64]).unwrap() as HRESULT,
                S_OK
            );
            // Seek back to 0 (IStream::Seek is slot 5: (this, dlibMove: i64, dwOrigin: u32, plibNewPosition))
            assert_eq!(com_call_slot_raw(stm, 5, &[0, 0, 0]).unwrap() as HRESULT, S_OK);

            let mut hl2: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_std_hlink(std::ptr::null_mut(), &IID_IHlink, &mut hl2), S_OK);
            let mut ps2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(hl2, &IID_IPersistStream, &mut ps2), S_OK);
            assert_eq!(com_call_slot_raw(ps2, 5, &[stm as u64]).unwrap() as HRESULT, S_OK);
            let mut loaded_loc: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    hl2,
                    8,
                    &[HLINKGETREF_DEFAULT as u64, 0, &mut loaded_loc as *mut LPWSTR as u64]
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(strings::from_wide(loaded_loc), "section2");
            CoTaskMemFree(loaded_loc as *mut c_void);

            com_call_release(ps2);
            com_call_release(hl2);
            com_call_release(stm);
            com_call_release(ps);
            com_call_release(hl);

            // HlinkSetSpecialReference / HlinkGetSpecialReference
            let home = strings::to_wide_z("https://home.example.com/");
            assert_eq!(HlinkSetSpecialReference(HLSR_HOME, home.as_ptr()), S_OK);
            let mut got_home: LPWSTR = std::ptr::null_mut();
            assert_eq!(HlinkGetSpecialReference(HLSR_HOME, &mut got_home), S_OK);
            assert_eq!(strings::from_wide(got_home), "https://home.example.com/");
            CoTaskMemFree(got_home as *mut c_void);

            // HlinkGetValueFromParams
            let params = strings::to_wide_z("foo=bar&lang=en-US");
            let key = strings::to_wide_z("lang");
            let mut val: LPWSTR = std::ptr::null_mut();
            assert_eq!(HlinkGetValueFromParams(params.as_ptr(), key.as_ptr(), &mut val), S_OK);
            assert_eq!(strings::from_wide(val), "en-US");
            CoTaskMemFree(val as *mut c_void);

            // HlinkCreateExtensionServices
            let hdrs = strings::to_wide_z("X-Test: 1");
            let user = strings::to_wide_z("alice");
            let pass = strings::to_wide_z("secret");
            let mut es: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                HlinkCreateExtensionServices(
                    hdrs.as_ptr(),
                    0x10usize as HWND,
                    user.as_ptr(),
                    pass.as_ptr(),
                    std::ptr::null_mut(),
                    &IID_IHttpNegotiate,
                    &mut es,
                ),
                S_OK
            );
            let mut out_hdrs: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(es, 3, &[0, 0, 0, &mut out_hdrs as *mut LPWSTR as u64]).unwrap()
                    as HRESULT,
                S_OK
            );
            assert_eq!(strings::from_wide(out_hdrs), "X-Test: 1\r\n");
            CoTaskMemFree(out_hdrs as *mut c_void);
            com_call_release(es);

            // BrowseContext navigation stack + UpdateStackItem
            let mut bc: *mut c_void = std::ptr::null_mut();
            assert_eq!(HlinkCreateBrowseContext(std::ptr::null_mut(), &IID_IHlinkBrowseContext, &mut bc), S_OK);
            let mut eaten: u32 = 0;
            let mut mk: *mut c_void = std::ptr::null_mut();
            let u1 = strings::to_wide_z("https://one.example/");
            assert_eq!(
                HlinkParseDisplayName(std::ptr::null_mut(), u1.as_ptr(), FALSE, &mut eaten, &mut mk),
                S_OK
            );
            assert_eq!(eaten, 20);
            let f1 = strings::to_wide_z("Page One");
            assert_eq!(
                com_call_slot_raw(bc, 8, &[mk as u64, 0, f1.as_ptr() as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut hlid2: u32 = 0;
            let f2 = strings::to_wide_z("Page Two");
            assert_eq!(
                HlinkOnNavigate(std::ptr::null_mut(), bc, 0, mk, std::ptr::null(), f2.as_ptr(), &mut hlid2),
                S_OK
            );
            assert!(hlid2 >= 2);
            let f2_upd = strings::to_wide_z("Page Two Updated");
            assert_eq!(
                HlinkUpdateStackItem(std::ptr::null_mut(), bc, HLID_CURRENT, mk, std::ptr::null(), f2_upd.as_ptr()),
                S_OK
            );
            com_call_release(mk);
            com_call_release(bc);

            // HlinkNavigateString
            assert_eq!(HlinkNavigateString(std::ptr::null_mut(), u1.as_ptr()), DRAGDROP_S_DROP);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
