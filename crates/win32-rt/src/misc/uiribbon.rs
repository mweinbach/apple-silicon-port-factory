//! uiribbon.dll: Windows Ribbon Framework (`CLSID_UIRibbonFramework`,
//! `CLSID_UIRibbonImageFromBitmapFactory`, `IUIFramework`, `IUIRibbon`,
//! `IUIImageFromBitmap`, `IUIImage`).
//!
//! Ported from Wine 11.23 dlls/uiribbon/ (LGPL-2.1-or-later).

use crate::com::{
    self, com_add_ref, com_release, guid, qi_helper, ComObj, Guid, IID_IClassFactory,
};
use crate::misc::gdi32;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub(crate) const CLSID_UIRIBBON_FRAMEWORK: Guid = guid("926749fa-2615-4987-8845-c33e65f2b957");
pub(crate) const CLSID_UIRIBBON_IMAGE_FROM_BITMAP_FACTORY: Guid =
    guid("0f7434b6-59b6-4250-999e-d168d6ae4293");

pub(crate) const IID_IUI_FRAMEWORK: Guid = guid("f4f0385d-6872-43a8-ad09-4c339cb3f5c5");
pub(crate) const IID_IUI_RIBBON: Guid = guid("803982ab-370a-4f7e-a9e7-8784036a6e26");
pub(crate) const IID_IUI_IMAGE_FROM_BITMAP: Guid = guid("18aba7f3-4c1c-4ba2-bf6c-f5c3326fa816");
pub(crate) const IID_IUI_IMAGE: Guid = guid("23c8c838-4de6-436b-ab01-5554bb7c30dd");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const UI_OWNERSHIP_TRANSFER: u32 = 0;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}
const _: () = assert!(std::mem::size_of::<PropertyKey>() == 20);

// ---------------------------------------------------------------------------
// IUIRibbon (6 vtable slots)
// ---------------------------------------------------------------------------

struct RibbonViewObj {
    height: u32,
}

fn ribbon_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            rib_qi as *const () as usize,
            com_add_ref::<RibbonViewObj> as *const () as usize,
            rib_release as *const () as usize,
            rib_get_height as *const () as usize,
            rib_load_settings as *const () as usize,
            rib_save_settings as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn rib_qi(
    this: *mut ComObj<RibbonViewObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUI_RIBBON])
}

unsafe extern "win64" fn rib_release(this: *mut ComObj<RibbonViewObj>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn rib_get_height(
    this: *mut ComObj<RibbonViewObj>,
    cy: *mut u32,
) -> HRESULT {
    if this.is_null() || cy.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(cy, (*this).inner.height);
    S_OK
}

unsafe extern "win64" fn rib_load_settings(
    _this: *mut ComObj<RibbonViewObj>,
    p_stream: *mut c_void,
) -> HRESULT {
    if p_stream.is_null() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn rib_save_settings(
    _this: *mut ComObj<RibbonViewObj>,
    p_stream: *mut c_void,
) -> HRESULT {
    if p_stream.is_null() {
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IUIFramework (12 vtable slots)
// ---------------------------------------------------------------------------

struct FrameworkState {
    initialized: bool,
    frame_hwnd: usize,
    application: usize,
    modes: i32,
    props: HashMap<(u32, PropertyKey), [u8; 24]>,
}

struct FrameworkObj {
    state: Mutex<FrameworkState>,
}

fn framework_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            fw_qi as *const () as usize,
            com_add_ref::<FrameworkObj> as *const () as usize,
            fw_release as *const () as usize,
            fw_initialize as *const () as usize,
            fw_destroy as *const () as usize,
            fw_load_ui as *const () as usize,
            fw_get_view as *const () as usize,
            fw_get_command_property as *const () as usize,
            fw_set_command_property as *const () as usize,
            fw_invalidate_command as *const () as usize,
            fw_flush_invalidations as *const () as usize,
            fw_set_modes as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn fw_qi(
    this: *mut ComObj<FrameworkObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUI_FRAMEWORK])
}

unsafe extern "win64" fn fw_release(this: *mut ComObj<FrameworkObj>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        let app = {
            let mut st = boxed.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut st.application, 0)
        };
        if app != 0 {
            com::com_call_release(app as *mut c_void);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn fw_initialize(
    this: *mut ComObj<FrameworkObj>,
    frame_wnd: HWND,
    application: *mut c_void,
) -> HRESULT {
    if this.is_null() || application.is_null() {
        return E_POINTER;
    }
    if frame_wnd.is_null() {
        return E_INVALIDARG;
    }
    com::com_call_add_ref(application);
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.initialized {
            drop(st);
            com::com_call_release(application);
            return E_UNEXPECTED;
        }
        st.initialized = true;
        st.frame_hwnd = frame_wnd as usize;
        std::mem::replace(&mut st.application, application as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn fw_destroy(this: *mut ComObj<FrameworkObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.initialized = false;
        st.frame_hwnd = 0;
        st.props.clear();
        std::mem::replace(&mut st.application, 0)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn fw_load_ui(
    this: *mut ComObj<FrameworkObj>,
    _instance: HINSTANCE,
    resource_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() || resource_name.is_null() {
        return E_INVALIDARG;
    }
    let init = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !init {
        return E_UNEXPECTED;
    }
    S_OK
}

unsafe extern "win64" fn fw_get_view(
    this: *mut ComObj<FrameworkObj>,
    view_id: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let init = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initialized;
    if !init {
        return E_UNEXPECTED;
    }
    if view_id != 0 {
        return E_INVALIDARG;
    }
    let view = ComObj::new(ribbon_vtbl(), RibbonViewObj { height: 147 });
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let hr = rib_qi(view, riid, ppv);
    let _ = rib_release(view);
    hr
}

unsafe extern "win64" fn fw_get_command_property(
    this: *mut ComObj<FrameworkObj>,
    command_id: u32,
    key: *const PropertyKey,
    value: *mut u8,
) -> HRESULT {
    if this.is_null() || key.is_null() || value.is_null() {
        return E_POINTER;
    }
    let pk = std::ptr::read_unaligned(key);
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(raw) = st.props.get(&(command_id, pk)) {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), value, 24);
        S_OK
    } else {
        std::ptr::write_bytes(value, 0, 24);
        E_FAIL
    }
}

unsafe extern "win64" fn fw_set_command_property(
    this: *mut ComObj<FrameworkObj>,
    command_id: u32,
    key: *const PropertyKey,
    value: *const u8,
) -> HRESULT {
    if this.is_null() || key.is_null() || value.is_null() {
        return E_POINTER;
    }
    let pk = std::ptr::read_unaligned(key);
    let mut raw = [0u8; 24];
    std::ptr::copy_nonoverlapping(value, raw.as_mut_ptr(), 24);
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .props
        .insert((command_id, pk), raw);
    S_OK
}

unsafe extern "win64" fn fw_invalidate_command(
    this: *mut ComObj<FrameworkObj>,
    _command_id: u32,
    _flags: u32,
    _key: *const PropertyKey,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn fw_flush_invalidations(this: *mut ComObj<FrameworkObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn fw_set_modes(this: *mut ComObj<FrameworkObj>, modes: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .modes = modes;
    S_OK
}

// ---------------------------------------------------------------------------
// IUIImage (4 slots) & IUIImageFromBitmap (4 slots)
// ---------------------------------------------------------------------------

struct UiImageObj {
    bitmap: usize,
    owns_bitmap: bool,
}

fn ui_image_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            img_qi as *const () as usize,
            com_add_ref::<UiImageObj> as *const () as usize,
            img_release as *const () as usize,
            img_get_bitmap as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn img_qi(
    this: *mut ComObj<UiImageObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUI_IMAGE])
}

unsafe extern "win64" fn img_release(this: *mut ComObj<UiImageObj>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        if boxed.inner.owns_bitmap && boxed.inner.bitmap != 0 {
            let _ = gdi32::DeleteObject(boxed.inner.bitmap);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn img_get_bitmap(
    this: *mut ComObj<UiImageObj>,
    bitmap: *mut usize,
) -> HRESULT {
    if this.is_null() || bitmap.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(bitmap, (*this).inner.bitmap);
    S_OK
}

struct ImageFactoryObj;

fn image_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            ifb_qi as *const () as usize,
            com_add_ref::<ImageFactoryObj> as *const () as usize,
            ifb_release as *const () as usize,
            ifb_create_image as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn ifb_qi(
    this: *mut ComObj<ImageFactoryObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUI_IMAGE_FROM_BITMAP])
}

unsafe extern "win64" fn ifb_release(this: *mut ComObj<ImageFactoryObj>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn ifb_create_image(
    _this: *mut ComObj<ImageFactoryObj>,
    bitmap: usize,
    options: u32,
    image: *mut *mut c_void,
) -> HRESULT {
    if image.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(image, std::ptr::null_mut());
    if bitmap == 0 {
        return E_INVALIDARG;
    }
    let img = ComObj::new(
        ui_image_vtbl(),
        UiImageObj {
            bitmap,
            owns_bitmap: options == UI_OWNERSHIP_TRANSFER,
        },
    );
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    std::ptr::write_unaligned(image, img as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum RibbonClass {
    Framework,
    ImageFactory,
}

struct RibbonFactory {
    kind: RibbonClass,
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<RibbonFactory> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<RibbonFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: *mut ComObj<RibbonFactory>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<RibbonFactory>,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    match (*this).inner.kind {
        RibbonClass::Framework => {
            let obj = ComObj::new(
                framework_vtbl(),
                FrameworkObj {
                    state: Mutex::new(FrameworkState {
                        initialized: false,
                        frame_hwnd: 0,
                        application: 0,
                        modes: 0,
                        props: HashMap::new(),
                    }),
                },
            );
            LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            let hr = fw_qi(obj, riid, ppv);
            let _ = fw_release(obj);
            hr
        }
        RibbonClass::ImageFactory => {
            let obj = ComObj::new(image_factory_vtbl(), ImageFactoryObj);
            LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            let hr = ifb_qi(obj, riid, ppv);
            let _ = ifb_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<RibbonFactory>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let Some(clsid) = Guid::read(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let kind = if clsid == CLSID_UIRIBBON_FRAMEWORK {
        RibbonClass::Framework
    } else if clsid == CLSID_UIRIBBON_IMAGE_FROM_BITMAP_FACTORY {
        RibbonClass::ImageFactory
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), RibbonFactory { kind });
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let hr = cf_qi(cf, riid, ppv);
    let _ = cf_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uiribbon_framework_view_properties_and_image_factory() {
        unsafe {
            // Create IUIFramework
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_UIRIBBON_FRAMEWORK, &IID_IClassFactory, &mut cf), S_OK);
            let mut fw_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<RibbonFactory>,
                    std::ptr::null_mut(),
                    &IID_IUI_FRAMEWORK,
                    &mut fw_ptr
                ),
                S_OK
            );
            let fw = fw_ptr as *mut ComObj<FrameworkObj>;

            // Use the class factory itself as a valid COM IUnknown for Initialize
            let fake_hwnd = 0x9000usize as HWND;
            assert_eq!(fw_initialize(fw, fake_hwnd, cf), S_OK);

            // GetView(0, IID_IUIRibbon)
            let mut rib_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(fw_get_view(fw, 0, &IID_IUI_RIBBON, &mut rib_ptr), S_OK);
            let mut height = 0u32;
            assert_eq!(rib_get_height(rib_ptr as *mut ComObj<RibbonViewObj>, &mut height), S_OK);
            assert_eq!(height, 147);
            assert_eq!(com::com_call_release(rib_ptr), 0);

            // Command property roundtrip
            let key = PropertyKey { fmtid: IID_IUI_FRAMEWORK, pid: 7 };
            let mut pv_in = [0u8; 24];
            pv_in[0..2].copy_from_slice(&19u16.to_le_bytes()); // VT_UI4
            pv_in[8..12].copy_from_slice(&42u32.to_le_bytes());
            assert_eq!(fw_set_command_property(fw, 1001, &key, pv_in.as_ptr()), S_OK);
            let mut pv_out = [0u8; 24];
            assert_eq!(fw_get_command_property(fw, 1001, &key, pv_out.as_mut_ptr()), S_OK);
            assert_eq!(pv_out, pv_in);

            assert_eq!(fw_destroy(fw), S_OK);
            assert_eq!(com::com_call_release(fw_ptr), 0);
            assert_eq!(com::com_call_release(cf), 0);

            // IUIImageFromBitmap -> IUIImage
            let mut cf_img: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_UIRIBBON_IMAGE_FROM_BITMAP_FACTORY, &IID_IClassFactory, &mut cf_img),
                S_OK
            );
            let mut fac_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf_img as *mut ComObj<RibbonFactory>,
                    std::ptr::null_mut(),
                    &IID_IUI_IMAGE_FROM_BITMAP,
                    &mut fac_ptr
                ),
                S_OK
            );
            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 16, 16);
            let mut img_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ifb_create_image(
                    fac_ptr as *mut ComObj<ImageFactoryObj>,
                    bmp,
                    UI_OWNERSHIP_TRANSFER,
                    &mut img_ptr
                ),
                S_OK
            );
            let mut got_bmp = 0usize;
            assert_eq!(img_get_bitmap(img_ptr as *mut ComObj<UiImageObj>, &mut got_bmp), S_OK);
            assert_eq!(got_bmp, bmp);
            assert_eq!(com::com_call_release(img_ptr), 0);
            assert_eq!(com::com_call_release(fac_ptr), 0);
            assert_eq!(com::com_call_release(cf_img), 0);
            let _ = gdi32::DeleteDC(dc);
        }
    }
}
