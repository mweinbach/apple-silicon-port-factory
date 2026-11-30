// Ported from Wine 11.23 dlls/dataexchange/ (LGPL-2.1-or-later)
//! `dataexchange.dll`: WinRT `Windows.ApplicationModel.DataTransfer.DragDrop.Core.CoreDragDropManager`
//! activation factory and `IDragDropManagerInterop` desktop window interop.

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, ComPtr, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, HRESULTs, and IIDs (<windows.applicationmodel.datatransfer.dragdrop.core.idl>
// & <dragdropinterop.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const HRESULT_ERROR_INVALID_WINDOW_HANDLE: HRESULT = 0x8007_0578u32 as i32;

pub const IID_ICoreDragDropManager: Guid = guid("7d56d344-8464-4faf-aa49-37ea6e2d7bd1");
pub const IID_ICoreDragDropManagerStatics: Guid = guid("9542fdca-da12-4c1c-8d06-041db29733c3");
pub const IID_IDragDropManagerInterop: Guid = guid("5ad8cba7-4c01-4dac-9074-827894292d63");

const CLASS_CORE_DRAG_DROP_MANAGER: &str =
    "Windows.ApplicationModel.DataTransfer.DragDrop.Core.CoreDragDropManager";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT_TOKEN: AtomicI64 = AtomicI64::new(1);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_ICoreDragDropManager, "ICoreDragDropManager");
        name_iid(IID_ICoreDragDropManagerStatics, "ICoreDragDropManagerStatics");
        name_iid(IID_IDragDropManagerInterop, "IDragDropManagerInterop");
    });
}

unsafe fn write_iids_out(iids: &[Guid], count_out: *mut u32, iids_out: *mut *mut Guid) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (i, g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count_out, iids.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// CoreDragDropManager instance
// ---------------------------------------------------------------------------

#[repr(C)]
struct CoreDragDropManagerObj {
    vtbl: *const usize,
    refs: AtomicU32,
    _hwnd: usize,
    concurrent: AtomicBool,
    handlers: Mutex<Vec<(i64, ComPtr)>>,
}

unsafe fn create_core_dragdrop_manager(
    hwnd: HWND,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if crate::user32::window::IsWindow(hwnd) == FALSE {
        return HRESULT_ERROR_INVALID_WINDOW_HANDLE;
    }
    if hwnd == crate::user32::window::GetDesktopWindow() {
        return E_ACCESSDENIED;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(CoreDragDropManagerObj {
        vtbl: manager_vtbl(),
        refs: AtomicU32::new(1),
        _hwnd: hwnd as usize,
        concurrent: AtomicBool::new(false),
        handlers: Mutex::new(Vec::new()),
    }));
    let hr = manager_qi(obj, riid, out);
    manager_release(obj);
    hr
}

unsafe extern "win64" fn manager_qi(
    this: *mut CoreDragDropManagerObj,
    riid: *const Guid,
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
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_ICoreDragDropManager
    {
        manager_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn manager_add_ref(this: *mut CoreDragDropManagerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn manager_release(this: *mut CoreDragDropManagerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let handlers = {
            let mut h = (*this).handlers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *h)
        };
        drop(handlers);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn manager_get_iids(
    this: *mut CoreDragDropManagerObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_ICoreDragDropManager], count_out, iids_out)
}

unsafe extern "win64" fn manager_get_runtime_class_name(
    this: *mut CoreDragDropManagerObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_CORE_DRAG_DROP_MANAGER, class_name)
}

unsafe extern "win64" fn manager_get_trust_level(
    this: *mut CoreDragDropManagerObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn manager_add_target_requested(
    this: *mut CoreDragDropManagerObj,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(handler);
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if let Some(cp) = retained {
        let mut list = (*this).handlers.lock().unwrap_or_else(|e| e.into_inner());
        list.push((tok, cp));
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe extern "win64" fn manager_remove_target_requested(
    this: *mut CoreDragDropManagerObj,
    token: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut list = (*this).handlers.lock().unwrap_or_else(|e| e.into_inner());
        list.iter()
            .position(|(t, _)| *t == token)
            .map(|idx| list.remove(idx).1)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn manager_get_concurrent(
    this: *mut CoreDragDropManagerObj,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, (*this).concurrent.load(Ordering::Acquire) as u8);
    S_OK
}

unsafe extern "win64" fn manager_put_concurrent(
    this: *mut CoreDragDropManagerObj,
    value: u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).concurrent.store(value != 0, Ordering::Release);
    S_OK
}

fn manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            manager_qi as *const () as usize,
            manager_add_ref as *const () as usize,
            manager_release as *const () as usize,
            manager_get_iids as *const () as usize,
            manager_get_runtime_class_name as *const () as usize,
            manager_get_trust_level as *const () as usize,
            manager_add_target_requested as *const () as usize,
            manager_remove_target_requested as *const () as usize,
            manager_get_concurrent as *const () as usize,
            manager_put_concurrent as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DataExchange Activation Factory (triple-vtable: IActivationFactory +
// ICoreDragDropManagerStatics + IDragDropManagerInterop)
// ---------------------------------------------------------------------------

#[repr(C)]
struct DataExchangeFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    interop_vtbl: *const usize,
    refs: AtomicU32,
}

impl DataExchangeFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_interop(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, interop_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn dx_factory_qi(
    this: *mut DataExchangeFactory,
    riid: *const Guid,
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
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        dx_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_ICoreDragDropManagerStatics {
        dx_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    if iid == IID_IDragDropManagerInterop {
        dx_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).interop_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn dx_factory_add_ref(this: *mut DataExchangeFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn dx_factory_release(this: *mut DataExchangeFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn dx_factory_get_iids(
    this: *mut DataExchangeFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_ICoreDragDropManagerStatics,
            IID_IDragDropManagerInterop,
        ],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn dx_factory_get_runtime_class_name(
    this: *mut DataExchangeFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_CORE_DRAG_DROP_MANAGER, class_name)
}

unsafe extern "win64" fn dx_factory_get_trust_level(
    this: *mut DataExchangeFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn dx_factory_activate_instance(
    _this: *mut DataExchangeFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn dx_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    dx_factory_qi(DataExchangeFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn dx_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    dx_factory_add_ref(DataExchangeFactory::from_statics(iface))
}

unsafe extern "win64" fn dx_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    dx_factory_release(DataExchangeFactory::from_statics(iface))
}

unsafe extern "win64" fn dx_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    dx_factory_get_iids(DataExchangeFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn dx_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    dx_factory_get_runtime_class_name(DataExchangeFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn dx_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    dx_factory_get_trust_level(DataExchangeFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn dx_statics_get_for_current_view(
    _iface: *mut c_void,
    value: *mut *mut c_void,
) -> HRESULT {
    write_null_out(value);
    E_NOTIMPL
}

unsafe extern "win64" fn dx_interop_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    dx_factory_qi(DataExchangeFactory::from_interop(iface), riid, ppv)
}

unsafe extern "win64" fn dx_interop_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    dx_factory_add_ref(DataExchangeFactory::from_interop(iface))
}

unsafe extern "win64" fn dx_interop_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    dx_factory_release(DataExchangeFactory::from_interop(iface))
}

unsafe extern "win64" fn dx_interop_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    dx_factory_get_iids(DataExchangeFactory::from_interop(iface), count_out, iids_out)
}

unsafe extern "win64" fn dx_interop_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    dx_factory_get_runtime_class_name(DataExchangeFactory::from_interop(iface), class_name)
}

unsafe extern "win64" fn dx_interop_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    dx_factory_get_trust_level(DataExchangeFactory::from_interop(iface), trust_level)
}

unsafe extern "win64" fn dx_interop_get_for_window(
    iface: *mut c_void,
    hwnd: HWND,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    create_core_dragdrop_manager(hwnd, riid, ppv)
}

fn dx_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dx_factory_qi as *const () as usize,
            dx_factory_add_ref as *const () as usize,
            dx_factory_release as *const () as usize,
            dx_factory_get_iids as *const () as usize,
            dx_factory_get_runtime_class_name as *const () as usize,
            dx_factory_get_trust_level as *const () as usize,
            dx_factory_activate_instance as *const () as usize,
        ]
    })
}

fn dx_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dx_statics_qi as *const () as usize,
            dx_statics_add_ref as *const () as usize,
            dx_statics_release as *const () as usize,
            dx_statics_get_iids as *const () as usize,
            dx_statics_get_runtime_class_name as *const () as usize,
            dx_statics_get_trust_level as *const () as usize,
            dx_statics_get_for_current_view as *const () as usize,
        ]
    })
}

fn dx_interop_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dx_interop_qi as *const () as usize,
            dx_interop_add_ref as *const () as usize,
            dx_interop_release as *const () as usize,
            dx_interop_get_iids as *const () as usize,
            dx_interop_get_runtime_class_name as *const () as usize,
            dx_interop_get_trust_level as *const () as usize,
            dx_interop_get_for_window as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported dataexchange.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetActivationFactory(
    class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(class_id);
    if name == CLASS_CORE_DRAG_DROP_MANAGER {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(DataExchangeFactory {
            factory_vtbl: dx_factory_vtbl(),
            statics_vtbl: dx_statics_vtbl(),
            interop_vtbl: dx_interop_vtbl(),
            refs: AtomicU32::new(1),
        }));
        std::ptr::write_unaligned(factory, obj as *mut c_void);
        return S_OK;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn dataexchange_factory_interop_and_window_validation() {
        unsafe {
            let cname = rust_to_hstring(CLASS_CORE_DRAG_DROP_MANAGER).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            // Identity check: QI IInspectable through statics returns same pointer as factory
            let mut insp1: *mut c_void = std::ptr::null_mut();
            let mut statics: *mut c_void = std::ptr::null_mut();
            let mut insp2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IInspectable, &mut insp1), S_OK);
            assert_eq!(
                com_call_qi(factory, &IID_ICoreDragDropManagerStatics, &mut statics),
                S_OK
            );
            assert_eq!(com_call_qi(statics, &IID_IInspectable, &mut insp2), S_OK);
            assert_eq!(insp1, insp2);
            com_call_release(insp2);
            com_call_release(insp1);

            let mut interop: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(statics, &IID_IDragDropManagerInterop, &mut interop),
                S_OK
            );

            // NULL HWND -> HRESULT_FROM_WIN32(ERROR_INVALID_WINDOW_HANDLE)
            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    interop,
                    6,
                    0,
                    &IID_ICoreDragDropManager as *const Guid as u64,
                    &mut mgr as *mut *mut c_void as u64,
                ),
                HRESULT_ERROR_INVALID_WINDOW_HANDLE
            );

            // Desktop HWND -> E_ACCESSDENIED (when IsWindow(desktop) is true) or invalid window handle
            let desktop = crate::user32::window::GetDesktopWindow();
            let hr_desk = com_call_slot(
                interop,
                6,
                desktop as u64,
                &IID_ICoreDragDropManager as *const Guid as u64,
                &mut mgr as *mut *mut c_void as u64,
            );
            assert!(hr_desk == E_ACCESSDENIED || hr_desk == HRESULT_ERROR_INVALID_WINDOW_HANDLE);

            com_call_release(interop);
            com_call_release(statics);
            com_call_release(factory);

            // Direct CoreDragDropManager instance property toggle & refcount check
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let direct_mgr = Box::into_raw(Box::new(CoreDragDropManagerObj {
                vtbl: manager_vtbl(),
                refs: AtomicU32::new(1),
                _hwnd: 0,
                concurrent: AtomicBool::new(false),
                handlers: Mutex::new(Vec::new()),
            })) as *mut c_void;
            let mut conc: u8 = 1;
            assert_eq!(
                com_call_slot(direct_mgr, 8, &mut conc as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(conc, 0);
            assert_eq!(com_call_slot(direct_mgr, 9, 1, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(direct_mgr, 8, &mut conc as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(conc, 1);
            com_call_release(direct_mgr);

            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_dataexchange_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
        ] {
            assert!(
                crate::lookup("dataexchange.dll", name).is_some(),
                "missing dataexchange.dll export {name}"
            );
        }
    }
}
