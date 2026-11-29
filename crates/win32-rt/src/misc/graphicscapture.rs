// Ported from Wine 11.23 dlls/graphicscapture/ (LGPL-2.1-or-later)
//! `graphicscapture.dll`: WinRT `Windows.Graphics.Capture` activation factory server.
//!
//! Exposes `DllGetActivationFactory`, `DllGetClassObject`, and `DllCanUnloadNow`
//! for WinRT runtime classes:
//! - `Windows.Graphics.Capture.GraphicsCaptureSession` (`IActivationFactory`,
//!   `IGraphicsCaptureSessionStatics::IsSupported` -> `FALSE` honestly)
//! - `Windows.Graphics.Capture.Direct3D11CaptureFramePool` (`IActivationFactory`,
//!   `IDirect3D11CaptureFramePoolStatics`, `IDirect3D11CaptureFramePoolStatics2`)
//! - `Windows.Graphics.Capture.GraphicsCaptureItem` (`IActivationFactory`,
//!   `IGraphicsCaptureItemStatics`, `IGraphicsCaptureItemStatics2`)

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// ---------------------------------------------------------------------------
// WinRT IIDs (<windows.graphics.capture.idl>)
// ---------------------------------------------------------------------------

pub const IID_IGraphicsCaptureSessionStatics: Guid =
    guid("2224a540-5974-49aa-b232-0882536f4cb5");
pub const IID_IDirect3D11CaptureFramePoolStatics: Guid =
    guid("7784056a-67aa-4d53-ae54-1088d5a8ca21");
pub const IID_IDirect3D11CaptureFramePoolStatics2: Guid =
    guid("589b103f-6bbc-5df5-a991-02e28b3b66d5");
pub const IID_IGraphicsCaptureItemStatics: Guid =
    guid("a87ebea5-457c-5788-ab47-0cf1d3637e74");
pub const IID_IGraphicsCaptureItemStatics2: Guid =
    guid("3b92acc9-e584-5862-bf5c-9c316c6d2dbb");

const CLASS_SESSION: &str = "Windows.Graphics.Capture.GraphicsCaptureSession";
const CLASS_FRAME_POOL: &str = "Windows.Graphics.Capture.Direct3D11CaptureFramePool";
const CLASS_ITEM: &str = "Windows.Graphics.Capture.GraphicsCaptureItem";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IGraphicsCaptureSessionStatics, "IGraphicsCaptureSessionStatics");
        name_iid(IID_IDirect3D11CaptureFramePoolStatics, "IDirect3D11CaptureFramePoolStatics");
        name_iid(IID_IDirect3D11CaptureFramePoolStatics2, "IDirect3D11CaptureFramePoolStatics2");
        name_iid(IID_IGraphicsCaptureItemStatics, "IGraphicsCaptureItemStatics");
        name_iid(IID_IGraphicsCaptureItemStatics2, "IGraphicsCaptureItemStatics2");
    });
}

unsafe fn read_hstring(h: usize) -> String {
    if h == 0 {
        return String::new();
    }
    let mut len = 0u32;
    let buf = crate::misc::ole32::WindowsGetStringRawBuffer(h, &mut len);
    if buf.is_null() || len == 0 {
        return String::new();
    }
    crate::strings::read_wide_len(buf, len as usize)
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let units = crate::strings::to_wide(s);
    let mut h = 0usize;
    let hr = crate::misc::ole32::WindowsCreateString(units.as_ptr(), units.len() as u32, &mut h);
    if hr == S_OK {
        std::ptr::write_unaligned(out, h);
    }
    hr
}

unsafe fn write_iids_out(iids: &[Guid], count_out: *mut u32, iids_out: *mut *mut Guid) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = crate::misc::ole32::CoTaskMemAlloc(bytes) as *mut Guid;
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

// ---------------------------------------------------------------------------
// GraphicsCaptureSession Activation Factory (dual-interface)
// ---------------------------------------------------------------------------

#[repr(C)]
struct SessionFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl SessionFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let offset = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(offset) as *mut Self
    }
}

unsafe extern "win64" fn session_factory_qi(
    this: *mut SessionFactory,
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
        session_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IGraphicsCaptureSessionStatics {
        session_factory_add_ref(this);
        let ptr = std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, ptr);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn session_factory_add_ref(this: *mut SessionFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn session_factory_release(this: *mut SessionFactory) -> u32 {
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

unsafe extern "win64" fn session_factory_get_iids(
    this: *mut SessionFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IActivationFactory, IID_IGraphicsCaptureSessionStatics], count_out, iids_out)
}

unsafe extern "win64" fn session_factory_get_runtime_class_name(
    this: *mut SessionFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_SESSION, class_name)
}

unsafe extern "win64" fn session_factory_get_trust_level(
    this: *mut SessionFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0); // BaseTrust
    S_OK
}

unsafe extern "win64" fn session_factory_activate_instance(
    _this: *mut SessionFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn session_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        if !ppv.is_null() {
            write_null_out(ppv);
        }
        return E_INVALIDARG;
    }
    session_factory_qi(SessionFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn session_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    session_factory_add_ref(SessionFactory::from_statics(iface))
}

unsafe extern "win64" fn session_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    session_factory_release(SessionFactory::from_statics(iface))
}

unsafe extern "win64" fn session_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    session_factory_get_iids(SessionFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn session_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    session_factory_get_runtime_class_name(SessionFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn session_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    session_factory_get_trust_level(SessionFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn session_statics_is_supported(
    iface: *mut c_void,
    result: *mut u8,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    if result.is_null() {
        return E_POINTER;
    }
    // Honest: Windows Graphics Capture session capture is not active on Apple platforms.
    std::ptr::write_unaligned(result, 0);
    S_OK
}

fn session_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            session_factory_qi as *const () as usize,
            session_factory_add_ref as *const () as usize,
            session_factory_release as *const () as usize,
            session_factory_get_iids as *const () as usize,
            session_factory_get_runtime_class_name as *const () as usize,
            session_factory_get_trust_level as *const () as usize,
            session_factory_activate_instance as *const () as usize,
        ]
    })
}

fn session_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            session_statics_qi as *const () as usize,
            session_statics_add_ref as *const () as usize,
            session_statics_release as *const () as usize,
            session_statics_get_iids as *const () as usize,
            session_statics_get_runtime_class_name as *const () as usize,
            session_statics_get_trust_level as *const () as usize,
            session_statics_is_supported as *const () as usize,
        ]
    })
}

fn create_session_factory() -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(SessionFactory {
        factory_vtbl: session_factory_vtbl(),
        statics_vtbl: session_statics_vtbl(),
        refs: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Direct3D11CaptureFramePool & GraphicsCaptureItem Activation Factories
// ---------------------------------------------------------------------------

#[repr(C)]
struct GenericCaptureFactory {
    factory_vtbl: *const usize,
    statics1_vtbl: *const usize,
    statics2_vtbl: *const usize,
    refs: AtomicU32,
    class_name: &'static str,
    iid_statics1: Guid,
    iid_statics2: Guid,
}

impl GenericCaptureFactory {
    unsafe fn from_statics1(iface: *mut c_void) -> *mut Self {
        let offset = std::mem::offset_of!(Self, statics1_vtbl);
        (iface as *mut u8).sub(offset) as *mut Self
    }
    unsafe fn from_statics2(iface: *mut c_void) -> *mut Self {
        let offset = std::mem::offset_of!(Self, statics2_vtbl);
        (iface as *mut u8).sub(offset) as *mut Self
    }
}

unsafe extern "win64" fn generic_qi(
    this: *mut GenericCaptureFactory,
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
        generic_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == (*this).iid_statics1 {
        generic_add_ref(this);
        let ptr = std::ptr::addr_of_mut!((*this).statics1_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, ptr);
        return S_OK;
    }
    if iid == (*this).iid_statics2 {
        generic_add_ref(this);
        let ptr = std::ptr::addr_of_mut!((*this).statics2_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, ptr);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn generic_add_ref(this: *mut GenericCaptureFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn generic_release(this: *mut GenericCaptureFactory) -> u32 {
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

unsafe extern "win64" fn generic_get_iids(
    this: *mut GenericCaptureFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, (*this).iid_statics1, (*this).iid_statics2],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn generic_get_runtime_class_name(
    this: *mut GenericCaptureFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out((*this).class_name, class_name)
}

unsafe extern "win64" fn generic_get_trust_level(
    this: *mut GenericCaptureFactory,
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

unsafe extern "win64" fn generic_activate_instance(
    _this: *mut GenericCaptureFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn s1_qi(iface: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_qi(GenericCaptureFactory::from_statics1(iface), riid, ppv)
}
unsafe extern "win64" fn s1_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    generic_add_ref(GenericCaptureFactory::from_statics1(iface))
}
unsafe extern "win64" fn s1_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    generic_release(GenericCaptureFactory::from_statics1(iface))
}
unsafe extern "win64" fn s1_get_iids(iface: *mut c_void, c: *mut u32, p: *mut *mut Guid) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_get_iids(GenericCaptureFactory::from_statics1(iface), c, p)
}
unsafe extern "win64" fn s1_get_name(iface: *mut c_void, out: *mut usize) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_get_runtime_class_name(GenericCaptureFactory::from_statics1(iface), out)
}
unsafe extern "win64" fn s1_get_trust(iface: *mut c_void, out: *mut i32) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_get_trust_level(GenericCaptureFactory::from_statics1(iface), out)
}

unsafe extern "win64" fn s2_qi(iface: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_qi(GenericCaptureFactory::from_statics2(iface), riid, ppv)
}
unsafe extern "win64" fn s2_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    generic_add_ref(GenericCaptureFactory::from_statics2(iface))
}
unsafe extern "win64" fn s2_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    generic_release(GenericCaptureFactory::from_statics2(iface))
}
unsafe extern "win64" fn s2_get_iids(iface: *mut c_void, c: *mut u32, p: *mut *mut Guid) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_get_iids(GenericCaptureFactory::from_statics2(iface), c, p)
}
unsafe extern "win64" fn s2_get_name(iface: *mut c_void, out: *mut usize) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_get_runtime_class_name(GenericCaptureFactory::from_statics2(iface), out)
}
unsafe extern "win64" fn s2_get_trust(iface: *mut c_void, out: *mut i32) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    generic_get_trust_level(GenericCaptureFactory::from_statics2(iface), out)
}

unsafe extern "win64" fn frame_pool_create_unsupported(
    _iface: *mut c_void,
    _device: *mut c_void,
    _pixel_format: i32,
    _num_buffers: i32,
    _size: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn item_create_from_visual_unsupported(
    _iface: *mut c_void,
    _visual: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn item_try_create_from_id_unsupported(
    _iface: *mut c_void,
    _id: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    E_NOTIMPL
}

fn generic_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            generic_qi as *const () as usize,
            generic_add_ref as *const () as usize,
            generic_release as *const () as usize,
            generic_get_iids as *const () as usize,
            generic_get_runtime_class_name as *const () as usize,
            generic_get_trust_level as *const () as usize,
            generic_activate_instance as *const () as usize,
        ]
    })
}

fn frame_pool_s1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            s1_qi as *const () as usize,
            s1_add_ref as *const () as usize,
            s1_release as *const () as usize,
            s1_get_iids as *const () as usize,
            s1_get_name as *const () as usize,
            s1_get_trust as *const () as usize,
            frame_pool_create_unsupported as *const () as usize,
        ]
    })
}

fn frame_pool_s2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            s2_qi as *const () as usize,
            s2_add_ref as *const () as usize,
            s2_release as *const () as usize,
            s2_get_iids as *const () as usize,
            s2_get_name as *const () as usize,
            s2_get_trust as *const () as usize,
            frame_pool_create_unsupported as *const () as usize,
        ]
    })
}

fn item_s1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            s1_qi as *const () as usize,
            s1_add_ref as *const () as usize,
            s1_release as *const () as usize,
            s1_get_iids as *const () as usize,
            s1_get_name as *const () as usize,
            s1_get_trust as *const () as usize,
            item_create_from_visual_unsupported as *const () as usize,
        ]
    })
}

fn item_s2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            s2_qi as *const () as usize,
            s2_add_ref as *const () as usize,
            s2_release as *const () as usize,
            s2_get_iids as *const () as usize,
            s2_get_name as *const () as usize,
            s2_get_trust as *const () as usize,
            item_try_create_from_id_unsupported as *const () as usize,
            item_try_create_from_id_unsupported as *const () as usize,
        ]
    })
}

fn create_frame_pool_factory() -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(GenericCaptureFactory {
        factory_vtbl: generic_factory_vtbl(),
        statics1_vtbl: frame_pool_s1_vtbl(),
        statics2_vtbl: frame_pool_s2_vtbl(),
        refs: AtomicU32::new(1),
        class_name: CLASS_FRAME_POOL,
        iid_statics1: IID_IDirect3D11CaptureFramePoolStatics,
        iid_statics2: IID_IDirect3D11CaptureFramePoolStatics2,
    })) as *mut c_void
}

fn create_item_factory() -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(GenericCaptureFactory {
        factory_vtbl: generic_factory_vtbl(),
        statics1_vtbl: item_s1_vtbl(),
        statics2_vtbl: item_s2_vtbl(),
        refs: AtomicU32::new(1),
        class_name: CLASS_ITEM,
        iid_statics1: IID_IGraphicsCaptureItemStatics,
        iid_statics2: IID_IGraphicsCaptureItemStatics2,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// DLL Exports (graphicscapture.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let class_name = read_hstring(activatable_class_id);
    let obj = match class_name.as_str() {
        CLASS_SESSION => create_session_factory(),
        CLASS_FRAME_POOL => create_frame_pool_factory(),
        CLASS_ITEM => create_item_factory(),
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    };
    std::ptr::write_unaligned(factory, obj);
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !ppv.is_null() {
        write_null_out(ppv);
    }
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

    unsafe fn make_hstr(s: &str) -> usize {
        let w = crate::strings::to_wide(s);
        let mut h = 0usize;
        assert_eq!(
            crate::misc::ole32::WindowsCreateString(w.as_ptr(), w.len() as u32, &mut h),
            S_OK
        );
        h
    }

    #[test]
    fn graphics_capture_session_statics_and_refcounts() {
        unsafe {
            assert_eq!(DllGetActivationFactory(0, std::ptr::null_mut()), E_POINTER);

            let unknown_id = make_hstr("Windows.Graphics.Capture.DoesNotExist");
            let mut factory: *mut c_void = 1 as *mut c_void;
            assert_eq!(DllGetActivationFactory(unknown_id, &mut factory), CLASS_E_CLASSNOTAVAILABLE);
            assert!(factory.is_null());
            crate::misc::ole32::WindowsDeleteString(unknown_id);

            let class_id = make_hstr(CLASS_SESSION);
            assert_eq!(DllGetActivationFactory(class_id, &mut factory), S_OK);
            assert!(!factory.is_null());
            crate::misc::ole32::WindowsDeleteString(class_id);

            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // QI IUnknown, IInspectable, IAgileObject, IGraphicsCaptureSessionStatics.
            for iid in [IID_IUnknown, IID_IInspectable, IID_IAgileObject, IID_IActivationFactory] {
                let mut p: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(factory, &iid, &mut p), S_OK);
                assert_eq!(p, factory);
                assert_eq!(com_call_release(p), 1);
            }

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IGraphicsCaptureSessionStatics, &mut statics), S_OK);
            assert!(!statics.is_null());
            assert_ne!(statics, factory);

            // Canonical IUnknown identity back from secondary interface.
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(statics, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, factory);
            assert_eq!(com_call_release(unk), 2);

            // IGraphicsCaptureSessionStatics::IsSupported (slot 6) -> FALSE honestly.
            let mut supported: u8 = 2;
            let hr = com_call_slot(statics, 6, &mut supported as *mut u8 as u64, 0, 0);
            assert_eq!(hr, S_OK);
            assert_eq!(supported, 0);

            // IInspectable::GetRuntimeClassName (slot 4) & GetTrustLevel (slot 5).
            let mut rcn = 0usize;
            assert_eq!(com_call_slot(statics, 4, &mut rcn as *mut usize as u64, 0, 0), S_OK);
            assert_eq!(read_hstring(rcn), CLASS_SESSION);
            crate::misc::ole32::WindowsDeleteString(rcn);

            let mut trust = -1i32;
            assert_eq!(com_call_slot(statics, 5, &mut trust as *mut i32 as u64, 0, 0), S_OK);
            assert_eq!(trust, 0);

            assert_eq!(com_call_release(statics), 1);
            assert_eq!(com_call_release(factory), 0);
        }
    }

    #[test]
    fn frame_pool_and_item_factories_and_class_object() {
        unsafe {
            let mut ppv: *mut c_void = 1 as *mut c_void;
            assert_eq!(DllGetClassObject(&IID_IUnknown, &IID_IUnknown, &mut ppv), CLASS_E_CLASSNOTAVAILABLE);
            assert!(ppv.is_null());

            let fp_id = make_hstr(CLASS_FRAME_POOL);
            let mut fp_fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(fp_id, &mut fp_fac), S_OK);
            crate::misc::ole32::WindowsDeleteString(fp_id);

            let mut s1: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fp_fac, &IID_IDirect3D11CaptureFramePoolStatics, &mut s1), S_OK);
            assert_eq!(com_call_release(s1), 1);
            assert_eq!(com_call_release(fp_fac), 0);

            let item_id = make_hstr(CLASS_ITEM);
            let mut item_fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(item_id, &mut item_fac), S_OK);
            crate::misc::ole32::WindowsDeleteString(item_id);

            let mut is2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(item_fac, &IID_IGraphicsCaptureItemStatics2, &mut is2), S_OK);
            assert_eq!(com_call_release(is2), 1);
            assert_eq!(com_call_release(item_fac), 0);
        }
    }

    #[test]
    fn exports_present_in_graphicscapture_table() {
        for name in ["DllGetActivationFactory", "DllGetClassObject", "DllCanUnloadNow"] {
            assert!(
                crate::lookup("graphicscapture.dll", name).is_some(),
                "missing graphicscapture.dll export {name}"
            );
        }
    }
}
