// Ported from Wine 11.23 dlls/windows.gaming.ui.gamebar/ (LGPL-2.1-or-later)
//! windows.gaming.ui.gamebar.dll: WinRT `Windows.Gaming.UI.GameBar` (`IGameBarStatics`).

use crate::com::{
    com_call_add_ref, com_call_release, guid, read_guid, register_vtable_once, write_null_out,
    Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const RUNTIME_CLASS_GAMEBAR: &str = "Windows.Gaming.UI.GameBar";

const IID_IGameBarStatics: Guid = guid("1db9a292-cc78-4173-be45-b61e67283ea7");

struct HandlerEntry {
    token: i64,
    handler: usize,
}

static NEXT_TOKEN: AtomicI64 = AtomicI64::new(1);
static VISIBILITY_HANDLERS: LazyLock<Mutex<Vec<HandlerEntry>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static INPUT_REDIRECT_HANDLERS: LazyLock<Mutex<Vec<HandlerEntry>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

unsafe fn register_handler(
    list: &Mutex<Vec<HandlerEntry>>,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if handler.is_null() {
        return E_INVALIDARG;
    }
    com_call_add_ref(handler);
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    {
        let mut guard = list.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(HandlerEntry {
            token: tok,
            handler: handler as usize,
        });
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe fn unregister_handler(list: &Mutex<Vec<HandlerEntry>>, token: i64) -> HRESULT {
    let removed = {
        let mut guard = list.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = guard.iter().position(|e| e.token == token) {
            Some(guard.remove(pos).handler as *mut c_void)
        } else {
            None
        }
    };
    if let Some(h) = removed {
        com_call_release(h);
    }
    S_OK
}

#[repr(C)]
struct GameBarFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static STATICS_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

unsafe fn from_statics(p: *mut c_void) -> *mut GameBarFactoryObj {
    let off = std::mem::offset_of!(GameBarFactoryObj, vtbl_statics);
    (p as *mut u8).sub(off) as *mut GameBarFactoryObj
}

unsafe extern "win64" fn factory_qi(
    this: *mut GameBarFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IGameBarStatics {
        factory_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn factory_add_ref(this: *mut GameBarFactoryObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn factory_release(this: *mut GameBarFactoryObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn factory_get_iids(
    _this: *mut GameBarFactoryObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    let list = [IID_IActivationFactory, IID_IGameBarStatics];
    let mem = CoTaskMemAlloc(std::mem::size_of_val(&list)) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}

unsafe extern "win64" fn factory_get_runtime_class_name(
    _this: *mut GameBarFactoryObj,
    class_name: *mut usize,
) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(RUNTIME_CLASS_GAMEBAR) {
        Ok(h) => {
            std::ptr::write_unaligned(class_name, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn factory_get_trust_level(
    _this: *mut GameBarFactoryObj,
    trust: *mut i32,
) -> HRESULT {
    if trust.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust, 0);
    S_OK
}

unsafe extern "win64" fn factory_activate_instance(
    _this: *mut GameBarFactoryObj,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn statics_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    factory_qi(from_statics(p), riid, ppv)
}

unsafe extern "win64" fn statics_add_ref(p: *mut c_void) -> u32 {
    factory_add_ref(from_statics(p))
}

unsafe extern "win64" fn statics_release(p: *mut c_void) -> u32 {
    factory_release(from_statics(p))
}

unsafe extern "win64" fn statics_get_iids(
    p: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    factory_get_iids(from_statics(p), count, iids)
}

unsafe extern "win64" fn statics_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    factory_get_runtime_class_name(from_statics(p), out)
}

unsafe extern "win64" fn statics_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    factory_get_trust_level(from_statics(p), out)
}

unsafe extern "win64" fn statics_add_visibility_changed(
    _p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    register_handler(&VISIBILITY_HANDLERS, handler, token)
}

unsafe extern "win64" fn statics_remove_visibility_changed(
    _p: *mut c_void,
    token: i64,
) -> HRESULT {
    unregister_handler(&VISIBILITY_HANDLERS, token)
}

unsafe extern "win64" fn statics_add_is_input_redirected_changed(
    _p: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    register_handler(&INPUT_REDIRECT_HANDLERS, handler, token)
}

unsafe extern "win64" fn statics_remove_is_input_redirected_changed(
    _p: *mut c_void,
    token: i64,
) -> HRESULT {
    unregister_handler(&INPUT_REDIRECT_HANDLERS, token)
}

unsafe extern "win64" fn statics_get_visible(_p: *mut c_void, value: *mut u8) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 0);
    S_OK
}

unsafe extern "win64" fn statics_get_is_input_redirected(
    _p: *mut c_void,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(value, 0);
    S_OK
}

fn factory_vtbl() -> *const usize {
    register_vtable_once(&FACTORY_VTBL, || {
        [
            factory_qi as *const () as usize,
            factory_add_ref as *const () as usize,
            factory_release as *const () as usize,
            factory_get_iids as *const () as usize,
            factory_get_runtime_class_name as *const () as usize,
            factory_get_trust_level as *const () as usize,
            factory_activate_instance as *const () as usize,
        ]
    })
}

fn statics_vtbl() -> *const usize {
    register_vtable_once(&STATICS_VTBL, || {
        [
            statics_qi as *const () as usize,
            statics_add_ref as *const () as usize,
            statics_release as *const () as usize,
            statics_get_iids as *const () as usize,
            statics_get_rcn as *const () as usize,
            statics_get_trust as *const () as usize,
            statics_add_visibility_changed as *const () as usize,
            statics_remove_visibility_changed as *const () as usize,
            statics_add_is_input_redirected_changed as *const () as usize,
            statics_remove_is_input_redirected_changed as *const () as usize,
            statics_get_visible as *const () as usize,
            statics_get_is_input_redirected as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if class_name == RUNTIME_CLASS_GAMEBAR {
        let obj = Box::into_raw(Box::new(GameBarFactoryObj {
            vtbl_factory: factory_vtbl(),
            vtbl_statics: statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        let hr = factory_qi(obj, iid, out);
        factory_release(obj);
        return Some(hr);
    }
    None
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_slot};
    use crate::misc::combase::WindowsDeleteString;

    #[repr(C)]
    struct DummyHandler {
        vtbl: *const usize,
        refs: AtomicU32,
    }

    static DUMMY_HANDLER_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn dh_qi(
        this: *mut DummyHandler,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid(riid) == Some(IID_IUnknown) {
            dh_add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            write_null_out(ppv);
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn dh_add_ref(this: *mut DummyHandler) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn dh_release(this: *mut DummyHandler) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn dh_invoke(
        _this: *mut DummyHandler,
        _sender: *mut c_void,
        _args: *mut c_void,
    ) -> HRESULT {
        S_OK
    }

    fn dummy_handler_vtbl() -> *const usize {
        register_vtable_once(&DUMMY_HANDLER_VTBL, || {
            [
                dh_qi as *const () as usize,
                dh_add_ref as *const () as usize,
                dh_release as *const () as usize,
                dh_invoke as *const () as usize,
            ]
        })
    }

    #[test]
    fn gamebar_statics_and_event_tokens() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let cls = rust_to_hstring(RUNTIME_CLASS_GAMEBAR).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            assert!(!factory.is_null());
            let _ = WindowsDeleteString(cls);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IGameBarStatics, &mut statics), S_OK);
            assert!(!statics.is_null());

            let mut visible: u8 = 1;
            let mut redirected: u8 = 1;
            assert_eq!(com_call_slot(statics, 10, &mut visible as *mut u8 as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(statics, 11, &mut redirected as *mut u8 as u64, 0, 0), S_OK);
            assert_eq!(visible, 0);
            assert_eq!(redirected, 0);

            // Null pointer validation
            assert_eq!(com_call_slot(statics, 10, 0, 0, 0), E_POINTER);
            assert_eq!(com_call_slot(statics, 11, 0, 0, 0), E_POINTER);

            // Register/unregister event tokens
            let h = Box::into_raw(Box::new(DummyHandler {
                vtbl: dummy_handler_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let mut tok1: i64 = 0;
            let mut tok2: i64 = 0;
            assert_eq!(
                com_call_slot(statics, 6, h as u64, &mut tok1 as *mut i64 as u64, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(statics, 8, h as u64, &mut tok2 as *mut i64 as u64, 0),
                S_OK
            );
            assert_ne!(tok1, 0);
            assert_ne!(tok2, 0);
            assert_ne!(tok1, tok2);
            assert_eq!((*h).refs.load(Ordering::Acquire), 3);

            assert_eq!(com_call_slot(statics, 7, tok1 as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(statics, 9, tok2 as u64, 0, 0), S_OK);
            assert_eq!((*h).refs.load(Ordering::Acquire), 1);
            assert_eq!(com_call_release(h as *mut c_void), 0);

            // Unknown class fails cleanly
            let bad = rust_to_hstring("Windows.Gaming.UI.Unknown").unwrap();
            let mut bad_f: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(bad, &mut bad_f), CLASS_E_CLASSNOTAVAILABLE);
            assert!(bad_f.is_null());
            let _ = WindowsDeleteString(bad);

            com_call_release(statics);
            com_call_release(factory);
        }
    }

    #[test]
    fn exports_present_in_windows_gaming_ui_gamebar_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_gaming_ui_gamebar.dll")
            .expect("windows_gaming_ui_gamebar.dll missing");
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
