//! Verified legacy CLR runtime, error-posting, class-factory, and Fusion exports
//! for `mscoree.dll` and `mscorwks.dll`.
//!
//! Primary-source Win64 signatures and semantics:
//! - `RuntimeOpenImage`, `RuntimeOSHandle`, `RuntimeReleaseHandle` (`mscoree.dll`):
//!   SSCLI 1.0 `clr/src/vm/cormap.cpp`, SSCLI 2.0 `clr/src/inc/corpriv.h` &
//!   `clr/src/vm/peimage.cpp`, CoreCLR `src/inc/corpriv.h`.
//! - `PostError` (`mscoree.dll` @18) & `PostErrorVA` (`mscorwks.dll`):
//!   SSCLI 1.0 `clr/src/dlls/mscoree/sscoree.rotordef`, SSCLI 2.0 & CoreCLR
//!   `src/inc/posterror.h` & `src/utilcode/posterror.cpp`.
//! - `DllGetClassObjectInternal` (`mscorwks.dll`):
//!   SSCLI 1.0/2.0 `clr/src/dlls/mscoree/mscoree.cpp`, `clr/src/md/compiler/classfactory.cpp`,
//!   and CoreCLR `src/dlls/mscoree/mscoree.cpp`.
//! - `GetHistoryFileDirectory` (`mscorwks.dll`):
//!   SSCLI 1.0/2.0 `clr/src/inc/fusionpriv.idl`, SSCLI 2.0 `clr/src/fusion/binder/bindhelpers.cpp`,
//!   and Microsoft Learn `GetHistoryFileDirectory`.
//! - `CopyPDBs` (`mscorwks.dll`):
//!   SSCLI 1.0/2.0 `clr/src/fusion/utils/helpers.cpp` & `clr/src/inc/fusionpriv.idl`,
//!   Wine 12 `dlls/fusion/fusion.spec`.
//! - `PreBindAssembly` & `PreBindAssemblyEx` (`mscorwks.dll`):
//!   SSCLI 1.0/2.0 `clr/src/inc/fusionpriv.idl` & `clr/src/fusion/binder/naming.cpp`,
//!   Microsoft Learn `PreBindAssemblyEx`.

use super::runtime::{file_error, ReadHandle};
use crate::com::{
    com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid,
    IID_IClassFactory, IID_IUnknown,
};
use crate::kernel32::{
    file::{CopyFileW, GetFileSizeEx, ReadFile},
    memory::{self, inaccessible, read_terminated_text, GuestReservation},
    process::FormatMessageW,
};
use crate::misc::clr::COR_E_BADIMAGEFORMAT;
use crate::misc::combase::{interface::method, CreateErrorInfo, SetErrorInfo};
use crate::misc::fusion::{
    CreateAssemblyNameObject, ASM_NAME_ARCHITECTURE, ASM_NAME_CODEBASE_URL, ASM_NAME_CULTURE,
    ASM_NAME_PUBLIC_KEY_TOKEN, CANOF_PARSE_DISPLAY_NAME, PE_AMD64, PE_ARM, PE_I386, PE_IA64,
    PE_MSIL,
};
use crate::misc::rometadata::{CLSID_CorMetaDataDispenser, CLSID_CorMetaDataDispenserRuntime};
use crate::misc::shell32::SHGetFolderPathW;
use crate::strings::to_wide_z;
use crate::types::*;
use crate::va::{win64_varargs_thunk, VaList};
use pe_image::Pe;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

const E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const E_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32;
const E_NO_MORE_ITEMS: HRESULT = 0x8007_0103u32 as i32;
const COR_E_STACKOVERFLOW: HRESULT = 0x8007_03E9u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const FUSION_E_REF_DEF_MISMATCH: HRESULT = 0x8013_1040u32 as i32;

const CSIDL_LOCAL_APPDATA: i32 = 0x001C;
const MAX_IMAGE_BYTES: i64 = 512 * 1024 * 1024;
const MAX_POLICY_BYTES: usize = 4 * 1024 * 1024;
const MAX_URL_CHARS: usize = 2084;

const CLSID_COR_RUNTIME_HOST_GUID: Guid = guid("cb2f6723-ab3a-11d2-9c40-00c04fa30a3e");
const CLSID_CLR_RUNTIME_HOST_GUID: Guid = guid("90f1a06e-7712-4762-86b5-7a5eba6bdb02");
const IID_ICOR_RUNTIME_HOST_GUID: Guid = guid("cb2f6722-ab3a-11d2-9c40-00c04fa30a3e");
const IID_ICLR_RUNTIME_HOST_GUID: Guid = guid("90f1a06c-7712-4762-86b5-7a5eba6bdb02");
const IID_IERROR_INFO_GUID: Guid = guid("1cf2b120-547d-101b-8e65-08002b2bd119");

// ---------------------------------------------------------------------------
// Safe RAII wrapper for guest/native COM pointers returned from out-params
// ---------------------------------------------------------------------------

struct OwnedCom(*mut c_void);

impl OwnedCom {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = method(self.0, 2) {
                crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 1. RuntimeOpenImage / RuntimeOSHandle / RuntimeReleaseHandle (mscoree.dll)
// ---------------------------------------------------------------------------

static OPEN_IMAGES: LazyLock<Mutex<HashMap<usize, GuestReservation>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_COR_HANDLE: AtomicUsize = AtomicUsize::new(0x434F_5200);

unsafe fn read_guest_file(name: &str, max: i64) -> Result<Vec<u8>, HRESULT> {
    let file = ReadHandle::open(to_wide_z(name).as_ptr()).map_err(file_error)?;
    let mut size = 0;
    if GetFileSizeEx(file.0, &mut size) == FALSE {
        return Err(file_error(crate::teb::last_error()));
    }
    if !(1..=max).contains(&size) {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let mut bytes = vec![0u8; size as usize];
    let mut read = 0;
    if ReadFile(
        file.0,
        bytes.as_mut_ptr().cast(),
        size as u32,
        &mut read,
        null_mut(),
    ) == FALSE
    {
        return Err(file_error(crate::teb::last_error()));
    }
    if read as i64 != size {
        return Err(E_FAIL);
    }
    Ok(bytes)
}

/// `STDAPI RuntimeOpenImage(LPCWSTR pszFileName, HCORMODULE* hHandle)`
pub unsafe extern "win64" fn RuntimeOpenImage(
    psz_file_name: LPCWSTR,
    h_handle: *mut *mut c_void,
) -> HRESULT {
    if h_handle.is_null()
        || inaccessible(h_handle as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    h_handle.write_unaligned(null_mut());
    if psz_file_name.is_null() {
        return E_POINTER;
    }
    let name = match read_terminated_text(psz_file_name as usize, true, 32768) {
        Ok(s) if !s.is_empty() => s,
        Ok(_) => return E_INVALIDARG,
        Err(_) => return E_POINTER,
    };

    // CorLoadOSMap exposes a flat, private copy, not a relocated SEC_IMAGE.
    let bytes = match read_guest_file(&name, MAX_IMAGE_BYTES) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    if Pe::parse(&bytes).is_err() {
        return COR_E_BADIMAGEFORMAT;
    }
    let view = match memory::reserve_guest_owned(bytes.len()) {
        Ok(view) => view,
        Err(e) => return file_error(e),
    };
    if let Err(e) = view.commit(0, view.size()) {
        let _ = memory::release_guest_owned(view);
        return file_error(e);
    }
    if view
        .with_writable(0, bytes.len(), || {
            copy_nonoverlapping(bytes.as_ptr(), view.base() as *mut u8, bytes.len())
        })
        .is_none()
    {
        let _ = memory::release_guest_owned(view);
        return E_FAIL;
    }

    let token = NEXT_COR_HANDLE.fetch_add(0x10, Ordering::Relaxed);
    OPEN_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token, view);
    h_handle.write_unaligned(token as *mut c_void);
    S_OK
}

/// `STDAPI RuntimeOSHandle(HCORMODULE hHandle, HMODULE* hModule)`
pub unsafe extern "win64" fn RuntimeOSHandle(
    h_handle: *mut c_void,
    h_module: *mut HMODULE,
) -> HRESULT {
    if h_module.is_null() || inaccessible(h_module as usize, size_of::<HMODULE>(), true).is_some() {
        return E_POINTER;
    }
    h_module.write_unaligned(null_mut());
    if h_handle.is_null() {
        return E_POINTER;
    }
    let table = OPEN_IMAGES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&(h_handle as usize)) else {
        return E_NOT_FOUND;
    };
    if memory::with_heap_spans(&[(*entry, entry.base(), entry.size(), false)], || ()).is_none() {
        return E_NOT_FOUND;
    }
    h_module.write_unaligned(entry.base() as HMODULE);
    S_OK
}

/// `STDAPI RuntimeReleaseHandle(HCORMODULE hHandle)`
pub unsafe extern "win64" fn RuntimeReleaseHandle(h_handle: *mut c_void) -> HRESULT {
    if h_handle.is_null() {
        return S_OK;
    }
    let entry = OPEN_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(h_handle as usize));
    let Some(entry) = entry else {
        return E_INVALIDARG;
    };
    memory::release_guest_owned(entry).map_or_else(file_error, |_| S_OK)
}

// ---------------------------------------------------------------------------
// 2. PostError (mscoree.dll @18) & PostErrorVA (mscorwks.dll)
// ---------------------------------------------------------------------------

fn is_transient_hr(hr: HRESULT) -> bool {
    hr == E_OUTOFMEMORY || hr == COR_E_STACKOVERFLOW
}

unsafe fn format_printf_template(template: &str, marker: *const u8) -> String {
    if !template.contains('%')
        || marker.is_null()
        || inaccessible(marker as usize, 8, false).is_some()
    {
        return template.to_string();
    }
    let mut va = VaList::new(marker);
    let mut out = String::with_capacity(template.len() + 32);
    let bytes = template.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'%' {
                i += 1;
            }
            out.push_str(&template[start..i]);
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            out.push('%');
            break;
        }
        if bytes[i] == b'%' {
            out.push('%');
            i += 1;
            continue;
        }
        // Skip optional width/precision/length flags (0-9, ., -, +, #, l, h, I, z).
        let mut is_long = false;
        while i < bytes.len()
            && matches!(
                bytes[i],
                b'-' | b'+' | b' ' | b'#' | b'0'..=b'9' | b'.' | b'l' | b'h' | b'w' | b'I' | b'z'
            )
        {
            if bytes[i] == b'l' || bytes[i] == b'w' {
                is_long = true;
            }
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let spec = bytes[i];
        i += 1;
        if inaccessible(va.as_ptr() as usize, 8, false).is_some() {
            break;
        }
        match spec {
            b's' | b'S' => {
                let ptr = va.next_u64() as usize;
                let wide = spec == b's' || is_long;
                let text = read_terminated_text(ptr, wide, 4096).unwrap_or_default();
                out.push_str(&text);
            }
            b'd' | b'i' => {
                let v = va.next_i32();
                out.push_str(&v.to_string());
            }
            b'u' => {
                let v = va.next_u64() as u32;
                out.push_str(&v.to_string());
            }
            b'x' => {
                let v = va.next_u64() as u32;
                out.push_str(&format!("{v:x}"));
            }
            b'X' => {
                let v = va.next_u64() as u32;
                out.push_str(&format!("{v:X}"));
            }
            b'p' => {
                let v = va.next_u64();
                out.push_str(&format!("{v:016X}"));
            }
            b'c' | b'C' => {
                let v = va.next_u64() as u32;
                if let Some(ch) = char::from_u32(v) {
                    out.push(ch);
                }
            }
            _ => {
                out.push('%');
                out.push(spec as char);
            }
        }
    }
    out
}

unsafe fn format_runtime_error_va(hr_rpt: HRESULT, marker: *const u8) -> String {
    const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x0000_1000;
    const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0000_0200;

    let mut buf = [0u16; 512];
    let code = hr_rpt as u32;
    if super::LoadStringRC(code, buf.as_mut_ptr(), buf.len() as i32, 1) == S_OK {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let tmpl = String::from_utf16_lossy(&buf[..len]);
        return format_printf_template(&tmpl, marker);
    }

    let n = FormatMessageW(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        null(),
        code,
        0,
        buf.as_mut_ptr(),
        buf.len() as u32,
        null(),
    ) as usize;
    if n > 0 {
        let slice = &buf[..n.min(buf.len())];
        let mut msg = String::from_utf16_lossy(slice);
        while msg.ends_with('\n') || msg.ends_with('\r') {
            msg.pop();
        }
        if !msg.is_empty() {
            return msg;
        }
    }

    format!("Common Language Runtime Internal error: 0x{code:08x}")
}

unsafe fn fill_error_info(msg: &str, help_context: u32) -> HRESULT {
    let mut create_raw: *mut c_void = null_mut();
    let hr = CreateErrorInfo(&mut create_raw);
    if hr < 0 {
        return hr;
    }
    let Some(create) = OwnedCom::from_raw(create_raw) else {
        return E_FAIL;
    };

    let desc_w = to_wide_z(msg);
    let help_w = to_wide_z("complib.hlp");
    let Ok(set_desc) = method(create.as_ptr(), 5) else {
        return E_FAIL;
    };
    let hr = crate::call_guest8(
        set_desc,
        create.as_ptr() as u64,
        desc_w.as_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }

    let Ok(set_help) = method(create.as_ptr(), 6) else {
        return E_FAIL;
    };
    let hr = crate::call_guest8(
        set_help,
        create.as_ptr() as u64,
        help_w.as_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }

    let Ok(set_ctx) = method(create.as_ptr(), 7) else {
        return E_FAIL;
    };
    let hr = crate::call_guest8(
        set_ctx,
        create.as_ptr() as u64,
        help_context as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }

    let Ok(qi) = method(create.as_ptr(), 0) else {
        return E_FAIL;
    };
    let mut err_raw: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi,
        create.as_ptr() as u64,
        (&IID_IERROR_INFO_GUID as *const Guid) as u64,
        (&mut err_raw as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let Some(err_info) = OwnedCom::from_raw(err_raw) else {
        return E_FAIL;
    };
    SetErrorInfo(0, err_info.as_ptr())
}

/// `extern "C" HRESULT __cdecl PostErrorVA(HRESULT hrRpt, va_list marker)`
pub unsafe extern "win64" fn PostErrorVA(hr_rpt: HRESULT, marker: *const u8) -> HRESULT {
    if hr_rpt >= 0 || is_transient_hr(hr_rpt) {
        return hr_rpt;
    }
    let msg = format_runtime_error_va(hr_rpt, marker);
    let _ = fill_error_info(&msg, (hr_rpt as u32) & 0xFFFF);
    hr_rpt
}

unsafe extern "win64" fn post_error_impl(args: *const u64) -> i32 {
    if args.is_null() || inaccessible(args as usize, 8, false).is_some() {
        return E_INVALIDARG;
    }
    let hr_rpt = args.read_unaligned() as i32;
    PostErrorVA(hr_rpt, args.add(1).cast::<u8>())
}

// `extern "C" HRESULT __cdecl PostError(HRESULT hrRpt, ...)` (mscoree ordinal 18)
win64_varargs_thunk!(PostError => post_error_impl);

// ---------------------------------------------------------------------------
// 3. DllGetClassObjectInternal (mscorwks.dll)
// ---------------------------------------------------------------------------

static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

struct MdClassFactory {
    clsid: Guid,
}

type MdClassFactoryObj = ComObj<MdClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: *mut MdClassFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut MdClassFactoryObj,
    p_unk_outer: *mut c_void,
    riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    if ppv_obj.is_null() || inaccessible(ppv_obj as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    ppv_obj.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if riid.is_null() || inaccessible(riid as usize, size_of::<Guid>(), false).is_some() {
        return E_POINTER;
    }
    let target_iid = riid.read_unaligned();
    let clsid = ComObj::inner(this).clsid;

    if clsid == CLSID_CorMetaDataDispenser || clsid == CLSID_CorMetaDataDispenserRuntime {
        return super::MetaDataGetDispenser(&clsid, &target_iid, ppv_obj);
    }
    if clsid == CLSID_COR_RUNTIME_HOST_GUID {
        if target_iid != IID_ICOR_RUNTIME_HOST_GUID && target_iid != IID_IUnknown {
            return E_NOINTERFACE;
        }
        if let Err(hr) = super::legacy::bind() {
            return hr;
        }
        ppv_obj.write_unaligned(super::get_cor_runtime_host_instance());
        return S_OK;
    }
    if clsid == CLSID_CLR_RUNTIME_HOST_GUID {
        if target_iid != IID_ICLR_RUNTIME_HOST_GUID && target_iid != IID_IUnknown {
            return E_NOINTERFACE;
        }
        if let Err(hr) = super::legacy::bind() {
            return hr;
        }
        ppv_obj.write_unaligned(super::get_clr_runtime_host_instance());
        return S_OK;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

unsafe extern "win64" fn cf_lock_server(_this: *mut MdClassFactoryObj, f_lock: BOOL) -> HRESULT {
    if f_lock != FALSE {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn md_class_factory_vtable() -> *const usize {
    static VT: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<MdClassFactory> as *const () as usize,
            com_release::<MdClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

/// `STDAPI DllGetClassObjectInternal(REFCLSID rclsid, REFIID riid, LPVOID FAR *ppv)`
pub unsafe extern "win64" fn DllGetClassObjectInternal(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || inaccessible(ppv as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if rclsid.is_null()
        || riid.is_null()
        || inaccessible(rclsid as usize, size_of::<Guid>(), false).is_some()
        || inaccessible(riid as usize, size_of::<Guid>(), false).is_some()
    {
        return E_POINTER;
    }
    let clsid = rclsid.read_unaligned();
    let iid = riid.read_unaligned();

    let supported = clsid == CLSID_CorMetaDataDispenser
        || clsid == CLSID_CorMetaDataDispenserRuntime
        || clsid == CLSID_COR_RUNTIME_HOST_GUID
        || clsid == CLSID_CLR_RUNTIME_HOST_GUID;
    if !supported {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IClassFactory && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    let factory = ComObj::new(md_class_factory_vtable(), MdClassFactory { clsid });
    ppv.write_unaligned(factory.cast());
    S_OK
}

// ---------------------------------------------------------------------------
// 4. GetHistoryFileDirectory (mscorwks.dll / fusion.dll)
// ---------------------------------------------------------------------------

/// `STDAPI GetHistoryFileDirectory(LPWSTR wzDir, DWORD *pdwSize)`
pub unsafe extern "win64" fn GetHistoryFileDirectory(
    wz_dir: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if pdw_size.is_null() {
        return E_INVALIDARG;
    }
    if inaccessible(pdw_size as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    let cap = pdw_size.read_unaligned() as usize;
    if wz_dir.is_null() && cap > 0 {
        return E_INVALIDARG;
    }

    let mut base_buf = [0u16; 260];
    let hr = SHGetFolderPathW(
        null_mut(),
        CSIDL_LOCAL_APPDATA,
        null_mut(),
        0,
        base_buf.as_mut_ptr(),
    );
    if hr != S_OK {
        return hr;
    }
    let end = base_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(base_buf.len());
    let local_app_data = String::from_utf16_lossy(&base_buf[..end]);

    let history_dir = format!(
        r"{}\ApplicationHistory",
        local_app_data.trim_end_matches(['\\', '/'])
    );
    let words = to_wide_z(&history_dir);
    let needed = words.len() as u32;
    pdw_size.write_unaligned(needed);

    if wz_dir.is_null() || cap < words.len() {
        return E_INSUFFICIENT_BUFFER;
    }
    let bytes = words.len() * 2;
    if inaccessible(wz_dir as usize, bytes, true).is_some() {
        return E_POINTER;
    }
    copy_nonoverlapping(words.as_ptr().cast::<u8>(), wz_dir.cast::<u8>(), bytes);
    S_OK
}

// ---------------------------------------------------------------------------
// 6. CopyPDBs (mscorwks.dll / fusion.dll)
// ---------------------------------------------------------------------------

fn parse_file_url_to_win_path(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let rest = if lower.starts_with("file:///") {
        &url[8..]
    } else if lower.starts_with("file://") {
        &url[7..]
    } else {
        return None;
    };
    let mut decoded = Vec::with_capacity(rest.len());
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    decoded.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        decoded.push(if bytes[i] == b'/' { b'\\' } else { bytes[i] });
        i += 1;
    }
    let path = String::from_utf8(decoded).ok()?;
    if !matches!(
        path.as_bytes(),
        [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]
    ) || path.contains('\0')
    {
        return None;
    }
    Some(path)
}

fn split_dir_and_name(win_path: &str) -> Option<(String, String)> {
    let sep = win_path.rfind(['\\', '/'])?;
    let dir = &win_path[..=sep];
    let name = &win_path[sep + 1..];
    if name.is_empty() {
        return None;
    }
    Some((dir.to_string(), name.to_string()))
}

fn pdb_filename(module_name: &str) -> String {
    match module_name.rfind('.') {
        Some(dot) if dot > 0 => format!("{}.PDB", &module_name[..dot]),
        _ => format!("{module_name}.PDB"),
    }
}

unsafe fn copy_pdb_if_missing(src_dir: &str, dst_dir: &str, module_name: &str) {
    let pdb = pdb_filename(module_name);
    let src_path = format!("{src_dir}{pdb}");
    let dst_path = format!("{dst_dir}{pdb}");
    if src_path.eq_ignore_ascii_case(&dst_path) {
        return;
    }
    let src_w = to_wide_z(&src_path);
    let dst_w = to_wide_z(&dst_path);
    let _ = CopyFileW(src_w.as_ptr(), dst_w.as_ptr(), TRUE);
}

/// `STDAPI CopyPDBs(IAssembly *pAsm)`
pub unsafe extern "win64" fn CopyPDBs(p_asm: *mut c_void) -> HRESULT {
    if p_asm.is_null() {
        return E_INVALIDARG;
    }
    // Validate required IAssembly vtable slots (SSCLI 1.0/2.0 fusionpriv.idl):
    // 3=GetAssemblyNameDef, 5=GetNextAssemblyModule, 7=GetManifestModulePath, 9=GetAssemblyLocation.
    let Ok(get_name_def) = method(p_asm, 3) else {
        return E_POINTER;
    };
    let Ok(get_next_mod) = method(p_asm, 5) else {
        return E_POINTER;
    };
    let Ok(get_manifest_path) = method(p_asm, 7) else {
        return E_POINTER;
    };
    let Ok(get_location) = method(p_asm, 9) else {
        return E_POINTER;
    };

    // Known process EXEs return E_NOTIMPL from GetAssemblyLocation(NULL) -> S_FALSE.
    let loc_hr = crate::call_guest8(get_location, p_asm as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
    if loc_hr == E_NOTIMPL {
        return S_FALSE;
    }

    let mut name_raw: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        get_name_def,
        p_asm as u64,
        (&mut name_raw as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let Some(name_obj) = OwnedCom::from_raw(name_raw) else {
        return E_FAIL;
    };

    let Ok(get_prop) = method(name_obj.as_ptr(), 4) else {
        return E_POINTER;
    };
    let mut url_buf = vec![0u16; MAX_URL_CHARS + 1];
    let mut cb_url = (MAX_URL_CHARS * 2) as u32;
    let hr = crate::call_guest8(
        get_prop,
        name_obj.as_ptr() as u64,
        ASM_NAME_CODEBASE_URL as u64,
        url_buf.as_mut_ptr() as u64,
        (&mut cb_url as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let url_len = url_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(url_buf.len());
    let url = String::from_utf16_lossy(&url_buf[..url_len]);
    let Some(source_file) = parse_file_url_to_win_path(&url) else {
        return E_INVALIDARG;
    };
    let Some((src_dir, _)) = split_dir_and_name(&source_file) else {
        return E_INVALIDARG;
    };

    let mut manifest_buf = [0u16; 1024];
    let mut cch_manifest = manifest_buf.len() as u32;
    let hr = crate::call_guest8(
        get_manifest_path,
        p_asm as u64,
        manifest_buf.as_mut_ptr() as u64,
        (&mut cch_manifest as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let m_len = manifest_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(manifest_buf.len());
    let manifest_path = String::from_utf16_lossy(&manifest_buf[..m_len]);
    let Some((dst_dir, manifest_name)) = split_dir_and_name(&manifest_path) else {
        return E_INVALIDARG;
    };

    copy_pdb_if_missing(&src_dir, &dst_dir, &manifest_name);

    // Enumerate assembly modules via IAssembly::GetNextAssemblyModule (slot 5)
    // and copy each available module's PDB (IAssemblyModuleImport : IStream ->
    // slot 18 = GetModulePath, slot 19 = IsAvailable).
    for idx in 0..65536u32 {
        let mut mod_raw: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            get_next_mod,
            p_asm as u64,
            idx as u64,
            (&mut mod_raw as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr == E_NO_MORE_ITEMS || hr == S_FALSE {
            return S_OK;
        }
        if hr < 0 {
            return hr;
        }
        let Some(mod_obj) = OwnedCom::from_raw(mod_raw) else {
            return E_FAIL;
        };
        let Ok(is_avail) = method(mod_obj.as_ptr(), 19) else {
            return E_POINTER;
        };
        let avail =
            crate::call_guest8(is_avail, mod_obj.as_ptr() as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
        if avail != FALSE {
            let Ok(get_mod_path) = method(mod_obj.as_ptr(), 18) else {
                return E_POINTER;
            };
            let mut mod_buf = [0u16; 1024];
            let mut mod_cch = mod_buf.len() as u32;
            let hr = crate::call_guest8(
                get_mod_path,
                mod_obj.as_ptr() as u64,
                mod_buf.as_mut_ptr() as u64,
                (&mut mod_cch as *mut u32) as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return hr;
            }
            let len = mod_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(mod_buf.len());
            let mod_path = String::from_utf16_lossy(&mod_buf[..len]);
            let mod_name = mod_path.rsplit(['\\', '/']).next().unwrap_or(&mod_path);
            if !mod_name.is_empty() {
                copy_pdb_if_missing(&src_dir, &dst_dir, mod_name);
            }
        }
    }
    E_FAIL
}

// ---------------------------------------------------------------------------
// 7. PreBindAssembly & PreBindAssemblyEx (mscorwks.dll / fusion.dll)
// ---------------------------------------------------------------------------

unsafe fn app_ctx_get_bytes(p_app_ctx: *mut c_void, get_fn: usize, key: &str) -> Option<Vec<u8>> {
    let key_w = to_wide_z(key);
    let mut cb = 0u32;
    let hr = crate::call_guest8(
        get_fn,
        p_app_ctx as u64,
        key_w.as_ptr() as u64,
        0,
        (&mut cb as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if (hr != S_OK && hr != E_INSUFFICIENT_BUFFER) || cb == 0 || (cb as usize) > MAX_POLICY_BYTES {
        return None;
    }
    let mut buf = vec![0u8; cb as usize];
    let hr = crate::call_guest8(
        get_fn,
        p_app_ctx as u64,
        key_w.as_ptr() as u64,
        buf.as_mut_ptr() as u64,
        (&mut cb as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr != S_OK || cb as usize > buf.len() {
        return None;
    }
    buf.truncate(cb as usize);
    Some(buf)
}

fn wide_bytes_to_string(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

unsafe fn load_app_config_xml(p_app_ctx: *mut c_void, get_fn: usize) -> Option<String> {
    if let Some(disallow) = app_ctx_get_bytes(p_app_ctx, get_fn, "DISALLOW_APP_REDIRECTS") {
        if disallow.iter().any(|&b| b != 0) {
            return None;
        }
    }
    if let Some(blob) = app_ctx_get_bytes(p_app_ctx, get_fn, "APP_CONFIG_BLOB") {
        return super::clr_identity::decode_policy_xml(&blob).ok();
    }
    let cfg_path = app_ctx_get_bytes(p_app_ctx, get_fn, "APP_CFG_LOCAL_FILEPATH")
        .or_else(|| app_ctx_get_bytes(p_app_ctx, get_fn, "APP_CONFIG_FILE"))
        .and_then(|b| wide_bytes_to_string(&b))
        .filter(|s| !s.is_empty())?;

    let resolved = if cfg_path.len() >= 2 && cfg_path.as_bytes()[1] == b':' {
        cfg_path
    } else if let Some(base) = app_ctx_get_bytes(p_app_ctx, get_fn, "APPBASE")
        .and_then(|b| wide_bytes_to_string(&b))
        .filter(|s| !s.is_empty())
    {
        format!(r"{}\{}", base.trim_end_matches(['\\', '/']), cfg_path)
    } else {
        cfg_path
    };

    let bytes = read_guest_file(&resolved, MAX_POLICY_BYTES as i64).ok()?;
    super::clr_identity::decode_policy_xml(&bytes).ok()
}

fn arch_to_str(arch: u32) -> Option<&'static str> {
    match arch {
        PE_MSIL => Some("MSIL"),
        PE_I386 => Some("x86"),
        PE_IA64 => Some("IA64"),
        PE_AMD64 => Some("AMD64"),
        PE_ARM => Some("ARM"),
        _ => None,
    }
}

/// `STDAPI PreBindAssemblyEx(IApplicationContext *pAppCtx, IAssemblyName *pName, IAssembly *pAsmParent, LPCWSTR pwzRuntimeVersion, IAssemblyName **ppNamePostPolicy, LPVOID pvReserved)`
pub unsafe extern "win64" fn PreBindAssemblyEx(
    p_app_ctx: *mut c_void,
    p_name: *mut c_void,
    _p_asm_parent: *mut c_void,
    pwz_runtime_version: LPCWSTR,
    pp_name_post_policy: *mut *mut c_void,
    pv_reserved: *mut c_void,
) -> HRESULT {
    if pp_name_post_policy.is_null() {
        return E_INVALIDARG;
    }
    if inaccessible(pp_name_post_policy as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    pp_name_post_policy.write_unaligned(null_mut());
    if p_app_ctx.is_null() || p_name.is_null() || !pv_reserved.is_null() {
        return E_INVALIDARG;
    }
    if !pwz_runtime_version.is_null()
        && read_terminated_text(pwz_runtime_version as usize, true, 256).is_err()
    {
        return E_POINTER;
    }

    let Ok(ctx_get) = method(p_app_ctx, 6) else {
        return E_POINTER;
    };
    let Ok(name_get_prop) = method(p_name, 4) else {
        return E_POINTER;
    };
    let Ok(name_get_name) = method(p_name, 8) else {
        return E_POINTER;
    };
    let Ok(name_get_ver) = method(p_name, 9) else {
        return E_POINTER;
    };
    let Ok(name_clone) = method(p_name, 11) else {
        return E_POINTER;
    };

    // Read simple name (must be non-empty).
    let mut name_buf = [0u16; 512];
    let mut name_cch = name_buf.len() as u32;
    let hr = crate::call_guest8(
        name_get_name,
        p_name as u64,
        (&mut name_cch as *mut u32) as u64,
        name_buf.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return E_INVALIDARG;
    }
    let name_end = name_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(name_buf.len());
    let simple_name = String::from_utf16_lossy(&name_buf[..name_end]);
    if simple_name.is_empty() {
        return E_INVALIDARG;
    }

    // Must be fully specified (version required, matching CAssemblyName::IsPartial).
    let mut ver_hi = 0u32;
    let mut ver_lo = 0u32;
    let hr = crate::call_guest8(
        name_get_ver,
        p_name as u64,
        (&mut ver_hi as *mut u32) as u64,
        (&mut ver_lo as *mut u32) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return E_INVALIDARG;
    }
    let ver = [
        (ver_hi >> 16) as u16,
        (ver_hi & 0xFFFF) as u16,
        (ver_lo >> 16) as u16,
        (ver_lo & 0xFFFF) as u16,
    ];

    // Check public key token (8 bytes if strongly named).
    let mut pkt = [0u8; 8];
    let mut pkt_cb = 8u32;
    let pkt_hr = crate::call_guest8(
        name_get_prop,
        p_name as u64,
        ASM_NAME_PUBLIC_KEY_TOKEN as u64,
        pkt.as_mut_ptr() as u64,
        (&mut pkt_cb as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let is_strong = pkt_hr == S_OK && pkt_cb == 8;

    // Weakly-named assemblies bypass binding policy and return a cloned IAssemblyName (S_OK).
    if !is_strong {
        let mut cloned: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            name_clone,
            p_name as u64,
            (&mut cloned as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return hr;
        }
        pp_name_post_policy.write_unaligned(cloned);
        return S_OK;
    }

    // Read culture (default neutral).
    let mut cult_buf = [0u16; 128];
    let mut cult_cb = (cult_buf.len() * 2) as u32;
    let cult_hr = crate::call_guest8(
        name_get_prop,
        p_name as u64,
        ASM_NAME_CULTURE as u64,
        cult_buf.as_mut_ptr() as u64,
        (&mut cult_cb as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let culture = if cult_hr == S_OK && cult_cb >= 2 {
        let end = cult_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(cult_buf.len());
        let s = String::from_utf16_lossy(&cult_buf[..end]);
        if s.is_empty() {
            "neutral".to_string()
        } else {
            s
        }
    } else {
        "neutral".to_string()
    };

    // Read optional processor architecture.
    let mut arch = 0u32;
    let mut arch_cb = 4u32;
    let arch_hr = crate::call_guest8(
        name_get_prop,
        p_name as u64,
        ASM_NAME_ARCHITECTURE as u64,
        (&mut arch as *mut u32) as u64,
        (&mut arch_cb as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let arch_val = if arch_hr == S_OK && arch_cb == 4 {
        arch
    } else {
        0
    };

    // Apply <bindingRedirect> policy rules from IApplicationContext if present.
    let mut redirected_ver = ver;
    if let Some(xml) = load_app_config_xml(p_app_ctx, ctx_get) {
        let rules = match super::clr_identity::parse_policy_rules(&xml) {
            Ok(r) => r,
            Err(hr) => return hr,
        };
        for rule in rules {
            if !rule.name.eq_ignore_ascii_case(&simple_name) {
                continue;
            }
            if let Some(rule_tok) = rule.public_key_token {
                if rule_tok != pkt {
                    continue;
                }
            }
            if !rule.culture.eq_ignore_ascii_case(&culture) {
                continue;
            }
            if ver >= rule.old_low && ver <= rule.old_high {
                redirected_ver = rule.new_version;
                break;
            }
        }
    }

    if redirected_ver != ver {
        let mut disp = format!(
            "{}, Version={}.{}.{}.{}, Culture={}, PublicKeyToken={}",
            simple_name,
            redirected_ver[0],
            redirected_ver[1],
            redirected_ver[2],
            redirected_ver[3],
            culture,
            super::clr_identity::format_token_hex(Some(pkt))
        );
        if let Some(a) = arch_to_str(arch_val) {
            disp.push_str(", processorArchitecture=");
            disp.push_str(a);
        }
        let disp_w = to_wide_z(&disp);
        let mut post_name: *mut c_void = null_mut();
        let hr = CreateAssemblyNameObject(
            &mut post_name,
            disp_w.as_ptr(),
            CANOF_PARSE_DISPLAY_NAME,
            null_mut(),
        );
        if hr < 0 {
            return hr;
        }
        pp_name_post_policy.write_unaligned(post_name);
        return FUSION_E_REF_DEF_MISMATCH;
    }

    let mut cloned: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        name_clone,
        p_name as u64,
        (&mut cloned as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    pp_name_post_policy.write_unaligned(cloned);
    S_OK
}

/// `STDAPI PreBindAssembly(IApplicationContext *pAppCtx, IAssemblyName *pName, IAssembly *pAsmParent, IAssemblyName **ppNamePostPolicy, LPVOID pvReserved)`
pub unsafe extern "win64" fn PreBindAssembly(
    p_app_ctx: *mut c_void,
    p_name: *mut c_void,
    p_asm_parent: *mut c_void,
    pp_name_post_policy: *mut *mut c_void,
    pv_reserved: *mut c_void,
) -> HRESULT {
    PreBindAssemblyEx(
        p_app_ctx,
        p_name,
        p_asm_parent,
        null(),
        pp_name_post_policy,
        pv_reserved,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;
    use crate::misc::clr::metadata::test_asm::TestAsmBuilder;
    use crate::misc::combase::GetErrorInfo;
    use crate::misc::mscoree::fusion_ctx::CreateApplicationContext;
    use crate::misc::oleaut32::SysFreeString;
    use crate::strings::from_wide;

    #[test]
    fn runtime_open_image_os_handle_and_release_lifecycle() {
        let root = std::env::temp_dir().join(format!("clr_legacy_img_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr_img_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);

        let pe_bytes = TestAsmBuilder::new("ImgProbe").build();
        std::fs::write(root.join("probe.dll"), &pe_bytes).unwrap();
        std::fs::write(root.join("bad.bin"), b"not a pe image").unwrap();

        let good_w = to_wide_z(&format!(r"{prefix}\probe.dll"));
        let bad_w = to_wide_z(&format!(r"{prefix}\bad.bin"));
        let missing_w = to_wide_z(&format!(r"{prefix}\missing.dll"));

        unsafe {
            // Negative cases.
            assert_eq!(RuntimeOpenImage(good_w.as_ptr(), null_mut()), E_POINTER);
            let mut h_raw = [0xA5u8; 10];
            let h_out = h_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(RuntimeOpenImage(null(), h_out), E_POINTER);
            assert_eq!(
                RuntimeOpenImage(to_wide_z("").as_ptr(), h_out),
                E_INVALIDARG
            );
            assert_eq!(
                RuntimeOpenImage(missing_w.as_ptr(), h_out),
                crate::misc::clr::COR_E_FILENOTFOUND
            );
            assert_eq!(
                RuntimeOpenImage(bad_w.as_ptr(), h_out),
                COR_E_BADIMAGEFORMAT
            );
            assert_eq!(RuntimeOSHandle(null_mut(), null_mut()), E_POINTER);
            assert_eq!(RuntimeReleaseHandle(null_mut()), S_OK);
            assert_eq!(
                RuntimeReleaseHandle(0x1234usize as *mut c_void),
                E_INVALIDARG
            );

            // Positive path with unaligned output pointers and guard bytes.
            assert_eq!(RuntimeOpenImage(good_w.as_ptr(), h_out), S_OK);
            assert_eq!((h_raw[0], h_raw[9]), (0xA5, 0xA5));
            let hcor = h_out.read_unaligned();
            assert!(!hcor.is_null());

            let mut mod_raw = [0x5Au8; 10];
            let mod_out = mod_raw.as_mut_ptr().add(1).cast::<HMODULE>();
            assert_eq!(RuntimeOSHandle(hcor, mod_out), S_OK);
            assert_eq!((mod_raw[0], mod_raw[9]), (0x5A, 0x5A));
            let base = mod_out.read_unaligned();
            assert!(!base.is_null());
            assert_eq!(base.cast::<u16>().read_unaligned(), 0x5A4D); // "MZ"
            base.cast::<u8>().write(0);
            assert_eq!(std::fs::read(root.join("probe.dll")).unwrap(), pe_bytes);

            assert_eq!(RuntimeReleaseHandle(hcor), S_OK);
            let mut stale = null_mut();
            assert_eq!(RuntimeOpenImage(good_w.as_ptr(), &mut stale), S_OK);
            let mut old = null_mut();
            assert_eq!(RuntimeOSHandle(stale, &mut old), S_OK);
            assert_eq!(memory::VirtualFree(old, 0, 0x8000), TRUE);
            let replacement = memory::VirtualAlloc(old, 4096, 0x3000, 4);
            assert_eq!(replacement, old);
            assert_eq!(RuntimeOSHandle(stale, &mut old), E_NOT_FOUND);
            assert!(RuntimeReleaseHandle(stale) < 0);
            assert_eq!(memory::VirtualFree(replacement, 0, 0x8000), TRUE);
            assert_eq!(RuntimeReleaseHandle(hcor), E_INVALIDARG);
            assert_eq!(RuntimeOSHandle(hcor, mod_out), E_NOT_FOUND);
            assert!(mod_out.read_unaligned().is_null());
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn post_error_and_post_error_va_populate_com_error_info() {
        unsafe {
            // Clear any prior thread IErrorInfo.
            SetErrorInfo(0, null_mut());

            // Success / transient HRESULTs do not post IErrorInfo.
            assert_eq!(PostErrorVA(S_OK, null()), S_OK);
            let mut ei: *mut c_void = null_mut();
            assert_eq!(GetErrorInfo(0, &mut ei), S_FALSE);
            assert!(ei.is_null());
            assert_eq!(PostErrorVA(E_OUTOFMEMORY, null()), E_OUTOFMEMORY);
            assert_eq!(GetErrorInfo(0, &mut ei), S_FALSE);

            // Known CLR HRESULT populates real IErrorInfo description, help file, and context.
            const FUSION_INVALID: HRESULT = 0x8013_1047u32 as i32;
            assert_eq!(PostErrorVA(FUSION_INVALID, null()), FUSION_INVALID);
            assert_eq!(GetErrorInfo(0, &mut ei), S_OK);
            assert!(!ei.is_null());
            let mut desc_bstr: *mut u16 = null_mut();
            let mut help_bstr: *mut u16 = null_mut();
            let mut help_ctx = 0u32;
            assert_eq!(
                com_call_slot_raw(ei, 5, &[(&mut desc_bstr as *mut *mut u16) as u64]),
                Some(S_OK as u64)
            );
            assert_eq!(
                com_call_slot_raw(ei, 6, &[(&mut help_bstr as *mut *mut u16) as u64]),
                Some(S_OK as u64)
            );
            assert_eq!(
                com_call_slot_raw(ei, 7, &[(&mut help_ctx as *mut u32) as u64]),
                Some(S_OK as u64)
            );
            assert!(!desc_bstr.is_null());
            assert!(from_wide(desc_bstr).contains("assembly name"));
            assert_eq!(from_wide(help_bstr), "complib.hlp");
            assert_eq!(help_ctx, 0x1047);
            SysFreeString(desc_bstr);
            SysFreeString(help_bstr);
            let _ = com_call_slot_raw(ei, 2, &[]);

            // Unknown CLR HRESULT falls back to SSCLI formatted internal-error message via PostError.
            const UNKNOWN_CLR: HRESULT = 0x8013_9999u32 as i32;
            let slots = [UNKNOWN_CLR as u32 as u64, 0u64];
            assert_eq!(post_error_impl(slots.as_ptr()), UNKNOWN_CLR);
            ei = null_mut();
            assert_eq!(GetErrorInfo(0, &mut ei), S_OK);
            desc_bstr = null_mut();
            assert_eq!(
                com_call_slot_raw(ei, 5, &[(&mut desc_bstr as *mut *mut u16) as u64])
                    .map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert_eq!(
                from_wide(desc_bstr),
                "Common Language Runtime Internal error: 0x80139999"
            );
            SysFreeString(desc_bstr);
            let _ = com_call_slot_raw(ei, 2, &[]);

            #[cfg(not(target_arch = "x86_64"))]
            {
                assert_eq!(
                    PostError(UNKNOWN_CLR as u32 as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
                    UNKNOWN_CLR
                );
                ei = null_mut();
                assert_eq!(GetErrorInfo(0, &mut ei), S_OK);
                assert!(!ei.is_null());
                let _ = com_call_slot_raw(ei, 2, &[]);
            }
        }
    }

    #[test]
    fn class_factory_internal() {
        const UNKNOWN_CLSID: Guid = guid("11111111-2222-3333-4444-555555555555");
        const IID_IMETADATA_DISPENSER: Guid = guid("809c652e-7396-11d2-9771-00a0c9b4d50c");

        unsafe {
            let mut out: *mut c_void = 0xDEADusize as *mut c_void;
            assert_eq!(
                DllGetClassObjectInternal(
                    &CLSID_CorMetaDataDispenser,
                    &IID_IClassFactory,
                    null_mut()
                ),
                E_POINTER
            );
            assert_eq!(
                DllGetClassObjectInternal(&UNKNOWN_CLSID, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            assert_eq!(
                DllGetClassObjectInternal(&CLSID_CorMetaDataDispenser, &UNKNOWN_CLSID, &mut out),
                E_NOINTERFACE
            );

            // Unaligned output pointer for IClassFactory.
            let mut cf_raw = [0x33u8; 10];
            let cf_out = cf_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                DllGetClassObjectInternal(&CLSID_CorMetaDataDispenser, &IID_IClassFactory, cf_out),
                S_OK
            );
            assert_eq!((cf_raw[0], cf_raw[9]), (0x33, 0x33));
            let cf = cf_out.read_unaligned();
            assert!(!cf.is_null());

            // Aggregation rejected.
            let mut disp: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        cf as u64,
                        (&IID_IMETADATA_DISPENSER as *const Guid) as u64,
                        (&mut disp as *mut *mut c_void) as u64,
                    ],
                )
                .map(|v| v as HRESULT),
                Some(CLASS_E_NOAGGREGATION)
            );
            // Positive CreateInstance -> IMetaDataDispenser.
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        (&IID_IMETADATA_DISPENSER as *const Guid) as u64,
                        (&mut disp as *mut *mut c_void) as u64,
                    ],
                )
                .map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert!(!disp.is_null());
            assert_eq!(
                com_call_slot_raw(cf, 4, &[TRUE as u64]).map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert_eq!(
                com_call_slot_raw(cf, 4, &[FALSE as u64]).map(|v| v as HRESULT),
                Some(S_OK)
            );
            let _ = com_call_slot_raw(disp, 2, &[]);
            assert_eq!(com_call_slot_raw(cf, 2, &[]).map(|v| v as u32), Some(0));

            // CLSID_CLRRuntimeHost factory creates ICLRRuntimeHost.
            let mut host_cf: *mut c_void = null_mut();
            assert_eq!(
                DllGetClassObjectInternal(
                    &CLSID_CLR_RUNTIME_HOST_GUID,
                    &IID_IClassFactory,
                    &mut host_cf
                ),
                S_OK
            );
            let mut host: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot_raw(
                    host_cf,
                    3,
                    &[
                        0,
                        (&IID_ICLR_RUNTIME_HOST_GUID as *const Guid) as u64,
                        (&mut host as *mut *mut c_void) as u64,
                    ],
                )
                .map(|v| v as HRESULT),
                Some(S_OK)
            );
            assert!(!host.is_null());
            assert_eq!(
                com_call_slot_raw(host_cf, 2, &[]).map(|v| v as u32),
                Some(0)
            );
        }
    }

    #[test]
    fn history_directory() {
        unsafe {
            assert_eq!(
                GetHistoryFileDirectory(null_mut(), null_mut()),
                E_INVALIDARG
            );
            let mut non_zero = 16u32;
            assert_eq!(
                GetHistoryFileDirectory(null_mut(), &mut non_zero),
                E_INVALIDARG
            );

            // Probe required size with unaligned pdwSize.
            let mut sz_raw = [0x77u8; 6];
            let sz_ptr = sz_raw.as_mut_ptr().add(1).cast::<u32>();
            sz_ptr.write_unaligned(0);
            assert_eq!(
                GetHistoryFileDirectory(null_mut(), sz_ptr),
                E_INSUFFICIENT_BUFFER
            );
            let needed = sz_ptr.read_unaligned();
            assert!(needed > 18 && needed < 260);
            assert_eq!((sz_raw[0], sz_raw[5]), (0x77, 0x77));

            let mut dir_buf = vec![0u16; needed as usize];
            sz_ptr.write_unaligned(needed);
            assert_eq!(GetHistoryFileDirectory(dir_buf.as_mut_ptr(), sz_ptr), S_OK);
            let path = from_wide(dir_buf.as_ptr());
            assert!(path.ends_with(r"\ApplicationHistory"), "got {path}");
        }
    }

    #[test]
    fn copy_pdbs_copies_manifest_and_module_pdbs_from_file_codebase() {
        let root = std::env::temp_dir().join(format!("clr_pdbs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src_dir = root.join("src");
        let dst_dir = root.join("cache");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();
        std::fs::write(src_dir.join("Demo.PDB"), b"MANIFEST_PDB").unwrap();
        std::fs::write(src_dir.join("Helper.PDB"), b"MODULE_PDB").unwrap();

        let prefix = format!(r"C:\test_clr_pdbs_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);
        let codebase_url = format!("file:///{}/src/Demo.dll", prefix.replace('\\', "/"));
        let cache_manifest = format!(r"{prefix}\cache\Demo.dll");
        let cache_mod = format!(r"{prefix}\cache\Helper.netmodule");

        struct FakeName {
            codebase: Vec<u16>,
        }
        unsafe extern "win64" fn name_qi(
            this: *mut ComObj<FakeName>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[])
        }
        unsafe extern "win64" fn name_get_prop(
            this: *mut ComObj<FakeName>,
            prop_id: u32,
            pv: *mut c_void,
            pcb: *mut u32,
        ) -> HRESULT {
            if prop_id != ASM_NAME_CODEBASE_URL {
                return E_INVALIDARG;
            }
            let cb = (ComObj::inner(this).codebase.len() * 2) as u32;
            let cap = pcb.read_unaligned();
            pcb.write_unaligned(cb);
            if pv.is_null() || cap < cb {
                return E_INSUFFICIENT_BUFFER;
            }
            copy_nonoverlapping(
                ComObj::inner(this).codebase.as_ptr().cast::<u8>(),
                pv.cast::<u8>(),
                cb as usize,
            );
            S_OK
        }
        static NAME_VT: OnceLock<[usize; 5]> = OnceLock::new();
        let name_vt = register_vtable_once(&NAME_VT, || {
            [
                name_qi as *const () as usize,
                com_add_ref::<FakeName> as *const () as usize,
                com_release::<FakeName> as *const () as usize,
                0,
                name_get_prop as *const () as usize,
            ]
        });

        struct FakeMod {
            path: Vec<u16>,
        }
        unsafe extern "win64" fn mod_qi(
            this: *mut ComObj<FakeMod>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[])
        }
        unsafe extern "win64" fn mod_get_path(
            this: *mut ComObj<FakeMod>,
            buf: LPWSTR,
            pcch: *mut u32,
        ) -> HRESULT {
            let src = &ComObj::inner(this).path;
            pcch.write_unaligned(src.len() as u32);
            copy_nonoverlapping(src.as_ptr().cast::<u8>(), buf.cast::<u8>(), src.len() * 2);
            S_OK
        }
        unsafe extern "win64" fn mod_is_avail(_this: *mut ComObj<FakeMod>) -> BOOL {
            TRUE
        }
        static MOD_VT: OnceLock<[usize; 20]> = OnceLock::new();
        let mod_vt = register_vtable_once(&MOD_VT, || {
            let mut t = [0usize; 20];
            t[0] = mod_qi as *const () as usize;
            t[1] = com_add_ref::<FakeMod> as *const () as usize;
            t[2] = com_release::<FakeMod> as *const () as usize;
            t[18] = mod_get_path as *const () as usize;
            t[19] = mod_is_avail as *const () as usize;
            t
        });

        struct FakeAsm {
            is_known_exe: bool,
            codebase: Vec<u16>,
            manifest: Vec<u16>,
            module_path: Vec<u16>,
            name_vt: *const usize,
            mod_vt: *const usize,
        }
        unsafe extern "win64" fn asm_qi(
            this: *mut ComObj<FakeAsm>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[])
        }
        unsafe extern "win64" fn asm_get_name(
            this: *mut ComObj<FakeAsm>,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let inner = ComObj::inner(this);
            let obj = ComObj::new(
                inner.name_vt,
                FakeName {
                    codebase: inner.codebase.clone(),
                },
            );
            out.write_unaligned(obj.cast());
            S_OK
        }
        unsafe extern "win64" fn asm_get_next_mod(
            this: *mut ComObj<FakeAsm>,
            idx: u32,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if idx > 0 {
                out.write_unaligned(null_mut());
                return E_NO_MORE_ITEMS;
            }
            let inner = ComObj::inner(this);
            let obj = ComObj::new(
                inner.mod_vt,
                FakeMod {
                    path: inner.module_path.clone(),
                },
            );
            out.write_unaligned(obj.cast());
            S_OK
        }
        unsafe extern "win64" fn asm_get_manifest(
            this: *mut ComObj<FakeAsm>,
            buf: LPWSTR,
            pcch: *mut u32,
        ) -> HRESULT {
            let src = &ComObj::inner(this).manifest;
            pcch.write_unaligned(src.len() as u32);
            copy_nonoverlapping(src.as_ptr().cast::<u8>(), buf.cast::<u8>(), src.len() * 2);
            S_OK
        }
        unsafe extern "win64" fn asm_get_loc(this: *mut ComObj<FakeAsm>, out: *mut u32) -> HRESULT {
            if ComObj::inner(this).is_known_exe {
                return E_NOTIMPL;
            }
            if !out.is_null() {
                out.write_unaligned(2);
            }
            S_OK
        }
        static ASM_VT: OnceLock<[usize; 10]> = OnceLock::new();
        let asm_vt = register_vtable_once(&ASM_VT, || {
            [
                asm_qi as *const () as usize,
                com_add_ref::<FakeAsm> as *const () as usize,
                com_release::<FakeAsm> as *const () as usize,
                asm_get_name as *const () as usize,
                0,
                asm_get_next_mod as *const () as usize,
                0,
                asm_get_manifest as *const () as usize,
                0,
                asm_get_loc as *const () as usize,
            ]
        });

        unsafe {
            assert_eq!(CopyPDBs(null_mut()), E_INVALIDARG);

            let exe_asm = ComObj::new(
                asm_vt,
                FakeAsm {
                    is_known_exe: true,
                    codebase: to_wide_z(&codebase_url),
                    manifest: to_wide_z(&cache_manifest),
                    module_path: to_wide_z(&cache_mod),
                    name_vt,
                    mod_vt,
                },
            );
            assert_eq!(CopyPDBs(exe_asm.cast()), S_FALSE);
            assert_eq!(com_release(exe_asm), 0);

            let http_asm = ComObj::new(
                asm_vt,
                FakeAsm {
                    is_known_exe: false,
                    codebase: to_wide_z("http://example.invalid/Demo.dll"),
                    manifest: to_wide_z(&cache_manifest),
                    module_path: to_wide_z(&cache_mod),
                    name_vt,
                    mod_vt,
                },
            );
            assert_eq!(CopyPDBs(http_asm.cast()), E_INVALIDARG);
            assert_eq!(com_release(http_asm), 0);

            let good_asm = ComObj::new(
                asm_vt,
                FakeAsm {
                    is_known_exe: false,
                    codebase: to_wide_z(&codebase_url),
                    manifest: to_wide_z(&cache_manifest),
                    module_path: to_wide_z(&cache_mod),
                    name_vt,
                    mod_vt,
                },
            );
            assert_eq!(CopyPDBs(good_asm.cast()), S_OK);
            assert_eq!(com_release(good_asm), 0);

            assert_eq!(
                std::fs::read(dst_dir.join("Demo.PDB")).unwrap(),
                b"MANIFEST_PDB"
            );
            assert_eq!(
                std::fs::read(dst_dir.join("Helper.PDB")).unwrap(),
                b"MODULE_PDB"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pre_bind_assembly_evaluates_binding_redirects_and_weak_names() {
        let root = std::env::temp_dir().join(format!("clr_prebind_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let prefix = format!(r"C:\test_clr_prebind_{}", std::process::id());
        crate::path::add_mount(&prefix, &root);

        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<configuration>
  <runtime>
    <assemblyBinding xmlns="urn:schemas-microsoft-com:asm.v1">
      <dependentAssembly>
        <assemblyIdentity name="Contoso.Lib" publicKeyToken="0123456789abcdef" culture="neutral" />
        <bindingRedirect oldVersion="1.0.0.0-1.9.9.9" newVersion="2.0.0.0" />
      </dependentAssembly>
    </assemblyBinding>
  </runtime>
</configuration>"#;
        std::fs::write(root.join("app.config"), xml).unwrap();
        let cfg_win = to_wide_z(&format!(r"{prefix}\app.config"));

        unsafe {
            let mut ctx: *mut c_void = null_mut();
            assert_eq!(CreateApplicationContext(null_mut(), &mut ctx), S_OK);
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        to_wide_z("APP_CONFIG_FILE").as_ptr() as u64,
                        cfg_win.as_ptr() as u64,
                        (cfg_win.len() * 2) as u64,
                        0,
                    ],
                ),
                Some(S_OK as u64)
            );

            // Negative checks.
            let mut post: *mut c_void = null_mut();
            assert_eq!(
                PreBindAssembly(null_mut(), null_mut(), null_mut(), null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                PreBindAssembly(ctx, null_mut(), null_mut(), &mut post, null_mut()),
                E_INVALIDARG
            );

            // Strongly-named assembly matching bindingRedirect -> FUSION_E_REF_DEF_MISMATCH + v2.0.0.0.
            let mut strong: *mut c_void = null_mut();
            let strong_disp = to_wide_z(
                "Contoso.Lib, Version=1.2.3.4, Culture=neutral, PublicKeyToken=0123456789abcdef",
            );
            assert_eq!(
                CreateAssemblyNameObject(
                    &mut strong,
                    strong_disp.as_ptr(),
                    CANOF_PARSE_DISPLAY_NAME,
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(
                PreBindAssemblyEx(
                    ctx,
                    strong,
                    null_mut(),
                    null(),
                    &mut post,
                    1usize as *mut c_void
                ),
                E_INVALIDARG
            );

            let mut out_raw = [0x66u8; 10];
            let out_ptr = out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                PreBindAssemblyEx(
                    ctx,
                    strong,
                    null_mut(),
                    to_wide_z("v4.0.30319").as_ptr(),
                    out_ptr,
                    null_mut(),
                ),
                FUSION_E_REF_DEF_MISMATCH
            );
            assert_eq!((out_raw[0], out_raw[9]), (0x66, 0x66));
            let post_obj = out_ptr.read_unaligned();
            assert!(!post_obj.is_null());
            let mut hi = 0u32;
            let mut lo = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    post_obj,
                    9,
                    &[(&mut hi as *mut u32) as u64, (&mut lo as *mut u32) as u64],
                ),
                Some(S_OK as u64)
            );
            assert_eq!((hi, lo), (0x0002_0000, 0));
            let _ = com_call_slot_raw(post_obj, 2, &[]);
            let _ = com_call_slot_raw(strong, 2, &[]);

            // Unmatched strong name -> S_OK + cloned name.
            let mut other: *mut c_void = null_mut();
            let other_disp = to_wide_z(
                "Other.Lib, Version=3.0.0.0, Culture=neutral, PublicKeyToken=0123456789abcdef",
            );
            assert_eq!(
                CreateAssemblyNameObject(
                    &mut other,
                    other_disp.as_ptr(),
                    CANOF_PARSE_DISPLAY_NAME,
                    null_mut()
                ),
                S_OK
            );
            post = null_mut();
            assert_eq!(
                PreBindAssembly(ctx, other, null_mut(), &mut post, null_mut()),
                S_OK
            );
            assert!(!post.is_null());
            let _ = com_call_slot_raw(post, 2, &[]);
            let _ = com_call_slot_raw(other, 2, &[]);

            // Weak-named assembly -> S_OK + cloned name.
            let mut weak: *mut c_void = null_mut();
            assert_eq!(
                CreateAssemblyNameObject(
                    &mut weak,
                    to_wide_z("WeakLib, Version=1.0.0.0, Culture=neutral").as_ptr(),
                    CANOF_PARSE_DISPLAY_NAME,
                    null_mut(),
                ),
                S_OK
            );
            post = null_mut();
            assert_eq!(
                PreBindAssembly(ctx, weak, null_mut(), &mut post, null_mut()),
                S_OK
            );
            assert!(!post.is_null());
            let _ = com_call_slot_raw(post, 2, &[]);
            let _ = com_call_slot_raw(weak, 2, &[]);

            // Partial assembly name (no version) -> E_INVALIDARG.
            let mut partial: *mut c_void = null_mut();
            assert_eq!(
                CreateAssemblyNameObject(
                    &mut partial,
                    to_wide_z("PartialOnly").as_ptr(),
                    CANOF_PARSE_DISPLAY_NAME,
                    null_mut(),
                ),
                S_OK
            );
            post = null_mut();
            assert_eq!(
                PreBindAssembly(ctx, partial, null_mut(), &mut post, null_mut()),
                E_INVALIDARG
            );
            assert!(post.is_null());
            let _ = com_call_slot_raw(partial, 2, &[]);
            let _ = com_call_slot_raw(ctx, 2, &[]);
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
