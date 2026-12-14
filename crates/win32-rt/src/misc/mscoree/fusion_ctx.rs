//! Fusion application context (`mscorwks.dll!CreateApplicationContext`).
//!
//! Verified against Wine 12 `dlls/fusion/fusion.spec`, Windows 10 SDK `fusion.h`
//! (`IApplicationContext`, IID `{7c23ff90-33af-11d3-95da-00a024a85b51}`), and
//! .NET Reference Source (`mscorlib/microsoft/win32/fusionwrap.cs` `IApplicationContext`).

use crate::com::{com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj, Guid};
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::combase::interface::method;
use crate::strings::to_wide_z;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Mutex, OnceLock};

const E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const E_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32; // HRESULT_FROM_WIN32(ERROR_NOT_FOUND)
const APP_CTX_FLAGS_INTERFACE: u32 = 0x1;
const MAX_CTX_VALUE_BYTES: usize = 16 * 1024 * 1024;

pub(super) const IID_IApplicationContext: Guid = guid("7c23ff90-33af-11d3-95da-00a024a85b51");

// ---------------------------------------------------------------------------
// Safe guest COM interface reference holder
// ---------------------------------------------------------------------------

struct ComRef(*mut c_void);

unsafe impl Send for ComRef {}

impl ComRef {
    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let add_ref = method(ptr, 1)?;
        method(ptr, 2)?;
        crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(ptr))
    }
}

impl Drop for ComRef {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = method(self.0, 2) {
                crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

enum CtxValue {
    Bytes(Vec<u8>),
    Interface(ComRef),
}

struct AppContextState {
    name_obj: Option<ComRef>,
    props: HashMap<String, CtxValue>,
}

struct AppContextInner {
    state: Mutex<AppContextState>,
}

type AppContextObj = ComObj<AppContextInner>;

unsafe extern "win64" fn ctx_qi(
    this: *mut AppContextObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IApplicationContext])
}

unsafe extern "win64" fn ctx_set_name_object(
    this: *mut AppContextObj,
    p_name: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let next = if p_name.is_null() {
        None
    } else {
        match ComRef::retain(p_name) {
            Ok(r) => Some(r),
            Err(hr) => return hr,
        }
    };
    let prev = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.name_obj, next)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ctx_get_name_object(
    this: *mut AppContextObj,
    pp_name: *mut *mut c_void,
) -> HRESULT {
    if pp_name.is_null() || inaccessible(pp_name as usize, size_of::<*mut c_void>(), true).is_some()
    {
        return E_POINTER;
    }
    pp_name.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ptr = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match &st.name_obj {
            Some(r) => r.0,
            None => return S_OK,
        }
    };
    // Call AddRef outside the mutex so guest callbacks cannot deadlock on re-entry.
    let add_ref = match method(ptr, 1) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
    pp_name.write_unaligned(ptr);
    S_OK
}

unsafe extern "win64" fn ctx_set(
    this: *mut AppContextObj,
    sz_name: LPCWSTR,
    pv_value: *const c_void,
    cb_value: u32,
    dw_flags: u32,
) -> HRESULT {
    if this.is_null() || sz_name.is_null() {
        return E_INVALIDARG;
    }
    if (dw_flags & !APP_CTX_FLAGS_INTERFACE) != 0 {
        return E_INVALIDARG;
    }
    let Ok(name) = read_terminated_text(sz_name as usize, true, 4096) else {
        return E_POINTER;
    };
    if name.is_empty() {
        return E_INVALIDARG;
    }
    let key = name.to_ascii_lowercase();

    let new_val = if (dw_flags & APP_CTX_FLAGS_INTERFACE) != 0 {
        if pv_value.is_null() {
            None
        } else {
            match ComRef::retain(pv_value.cast_mut()) {
                Ok(r) => Some(CtxValue::Interface(r)),
                Err(hr) => return hr,
            }
        }
    } else if cb_value == 0 {
        if pv_value.is_null() {
            None
        } else {
            Some(CtxValue::Bytes(Vec::new()))
        }
    } else {
        let len = cb_value as usize;
        if len > MAX_CTX_VALUE_BYTES {
            return E_OUTOFMEMORY;
        }
        if pv_value.is_null() || inaccessible(pv_value as usize, len, false).is_some() {
            return E_POINTER;
        }
        let mut buf = vec![0u8; len];
        copy_nonoverlapping(pv_value.cast::<u8>(), buf.as_mut_ptr(), len);
        Some(CtxValue::Bytes(buf))
    };

    let prev = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match new_val {
            Some(v) => st.props.insert(key, v),
            None => st.props.remove(&key),
        }
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ctx_get(
    this: *mut AppContextObj,
    sz_name: LPCWSTR,
    pv_value: *mut c_void,
    pcb_value: *mut u32,
    dw_flags: u32,
) -> HRESULT {
    if pcb_value.is_null() || inaccessible(pcb_value as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    if this.is_null() || sz_name.is_null() || (dw_flags & !APP_CTX_FLAGS_INTERFACE) != 0 {
        return E_INVALIDARG;
    }
    let Ok(name) = read_terminated_text(sz_name as usize, true, 4096) else {
        return E_POINTER;
    };
    if name.is_empty() {
        return E_INVALIDARG;
    }
    let key = name.to_ascii_lowercase();
    let cap = pcb_value.read_unaligned() as usize;

    enum Found {
        Missing,
        Bytes(Vec<u8>),
        Interface(*mut c_void),
    }

    let found = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match st.props.get(&key) {
            None => Found::Missing,
            Some(CtxValue::Bytes(b)) => Found::Bytes(b.clone()),
            Some(CtxValue::Interface(r)) => Found::Interface(r.0),
        }
    };

    match found {
        Found::Missing => {
            pcb_value.write_unaligned(0);
            E_NOT_FOUND
        }
        Found::Interface(ptr) => {
            let needed = size_of::<*mut c_void>();
            pcb_value.write_unaligned(needed as u32);
            if pv_value.is_null() || cap < needed {
                return E_INSUFFICIENT_BUFFER;
            }
            if inaccessible(pv_value as usize, needed, true).is_some() {
                return E_POINTER;
            }
            let add_ref = match method(ptr, 1) {
                Ok(m) => m,
                Err(hr) => return hr,
            };
            crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            pv_value.cast::<*mut c_void>().write_unaligned(ptr);
            S_OK
        }
        Found::Bytes(bytes) => {
            pcb_value.write_unaligned(bytes.len() as u32);
            if pv_value.is_null() || cap < bytes.len() {
                return E_INSUFFICIENT_BUFFER;
            }
            if !bytes.is_empty() {
                if inaccessible(pv_value as usize, bytes.len(), true).is_some() {
                    return E_POINTER;
                }
                copy_nonoverlapping(bytes.as_ptr(), pv_value.cast::<u8>(), bytes.len());
            }
            S_OK
        }
    }
}

fn decode_wide_bytes(bytes: &[u8]) -> Option<String> {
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

unsafe extern "win64" fn ctx_get_dynamic_directory(
    this: *mut AppContextObj,
    wz_dir: LPWSTR,
    pdw_size: *mut u32,
) -> HRESULT {
    if pdw_size.is_null() || inaccessible(pdw_size as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let dir_opt = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = match st.props.get("dynamic_base") {
            Some(CtxValue::Bytes(b)) => decode_wide_bytes(b).filter(|s| !s.is_empty()),
            _ => None,
        };
        base.map(|mut b| {
            let trimmed = b.trim_end_matches(['\\', '/']).to_string();
            b = trimmed;
            if let Some(CtxValue::Bytes(app_b)) = st.props.get("app_name") {
                if let Some(app) = decode_wide_bytes(app_b).filter(|s| !s.is_empty()) {
                    b.push('\\');
                    b.push_str(app.trim_matches(['\\', '/']));
                }
            }
            b
        })
    };
    let Some(dir) = dir_opt else {
        pdw_size.write_unaligned(0);
        return E_NOT_FOUND;
    };
    let words = to_wide_z(&dir);
    let cap = pdw_size.read_unaligned() as usize;
    pdw_size.write_unaligned(words.len() as u32);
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

fn app_ctx_vtable() -> *const usize {
    static VT: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            ctx_qi as *const () as usize,
            com_add_ref::<AppContextInner> as *const () as usize,
            com_release::<AppContextInner> as *const () as usize,
            ctx_set_name_object as *const () as usize,
            ctx_get_name_object as *const () as usize,
            ctx_set as *const () as usize,
            ctx_get as *const () as usize,
            ctx_get_dynamic_directory as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported entry points (`mscorwks.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateApplicationContext(
    p_name: *mut c_void,
    pp_ctx: *mut *mut c_void,
) -> HRESULT {
    if pp_ctx.is_null() || inaccessible(pp_ctx as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    pp_ctx.write_unaligned(null_mut());
    let name_obj = if p_name.is_null() {
        None
    } else {
        match ComRef::retain(p_name) {
            Ok(r) => Some(r),
            Err(hr) => return hr,
        }
    };
    let obj = ComObj::new(
        app_ctx_vtable(),
        AppContextInner {
            state: Mutex::new(AppContextState {
                name_obj,
                props: HashMap::new(),
            }),
        },
    );
    pp_ctx.write_unaligned(obj.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::misc::fusion::{CreateAssemblyNameObject, CANOF_PARSE_DISPLAY_NAME};
    use crate::strings::from_wide;

    #[test]
    fn application_context_stores_properties_interfaces_and_dynamic_dir() {
        let entry: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            CreateApplicationContext;
        assert_eq!(
            crate::lookup("mscorwks.dll", "CreateApplicationContext"),
            Some(entry as *const ())
        );

        unsafe {
            assert_eq!(CreateApplicationContext(null_mut(), null_mut()), E_POINTER);

            let mut name_obj = null_mut();
            assert_eq!(
                CreateAssemblyNameObject(
                    &raw mut name_obj,
                    to_wide_z("AppHost, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null")
                        .as_ptr(),
                    CANOF_PARSE_DISPLAY_NAME,
                    null_mut(),
                ),
                S_OK
            );

            let mut ctx = null_mut();
            assert_eq!(CreateApplicationContext(name_obj, &raw mut ctx), S_OK);
            assert!(!ctx.is_null());

            // QI check.
            let mut alias = null_mut();
            assert_eq!(com_call_qi(ctx, &IID_IApplicationContext, &raw mut alias), S_OK);
            assert_eq!(com_call_release(alias), 1);

            // GetContextNameObject returns retained IAssemblyName.
            let mut got_name = null_mut();
            assert_eq!(
                com_call_slot_raw(ctx, 4, &[(&raw mut got_name) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(got_name, name_obj);
            assert_eq!(com_call_release(got_name), 2);

            // Set and Get byte property with size probe.
            let key_base = to_wide_z("DYNAMIC_BASE");
            let val_base = to_wide_z(r"C:\ShadowRoot");
            let key_app = to_wide_z("APP_NAME");
            let val_app = to_wide_z("MyService");
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        key_base.as_ptr() as u64,
                        val_base.as_ptr() as u64,
                        (val_base.len() * 2) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        key_app.as_ptr() as u64,
                        val_app.as_ptr() as u64,
                        (val_app.len() * 2) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );

            let mut cb = 0u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[key_base.as_ptr() as u64, 0, (&raw mut cb) as u64, 0],
                )
                .unwrap() as HRESULT,
                E_INSUFFICIENT_BUFFER
            );
            assert_eq!(cb as usize, val_base.len() * 2);
            let mut got_bytes = vec![0u8; cb as usize];
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[
                        key_base.as_ptr() as u64,
                        got_bytes.as_mut_ptr() as u64,
                        (&raw mut cb) as u64,
                        0,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(decode_wide_bytes(&got_bytes).as_deref(), Some(r"C:\ShadowRoot"));

            // GetDynamicDirectory combines DYNAMIC_BASE + APP_NAME.
            let mut dir_buf = [0u16; 128];
            let mut dir_cch = dir_buf.len() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    7,
                    &[dir_buf.as_mut_ptr() as u64, (&raw mut dir_cch) as u64],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(from_wide(dir_buf.as_ptr()), r"C:\ShadowRoot\MyService");

            // Store and retrieve an interface property via APP_CTX_FLAGS_INTERFACE.
            let key_if = to_wide_z("CUSTOM_OBJ");
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    5,
                    &[
                        key_if.as_ptr() as u64,
                        name_obj as u64,
                        size_of::<*mut c_void>() as u64,
                        APP_CTX_FLAGS_INTERFACE as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            let mut got_if: *mut c_void = null_mut();
            let mut if_cb = size_of::<*mut c_void>() as u32;
            assert_eq!(
                com_call_slot_raw(
                    ctx,
                    6,
                    &[
                        key_if.as_ptr() as u64,
                        (&raw mut got_if) as u64,
                        (&raw mut if_cb) as u64,
                        APP_CTX_FLAGS_INTERFACE as u64,
                    ],
                )
                .unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(got_if, name_obj);
            assert_eq!(com_call_release(got_if), 3);

            // Releasing ctx releases both name_obj and CUSTOM_OBJ references.
            assert_eq!(com_call_release(ctx), 0);
            assert_eq!(com_call_release(name_obj), 0);
        }
    }

}
