// Ported from Wine 11.23 dlls/dinput/ (LGPL-2.1-or-later)
//! `dinput.dll`: Legacy DirectInput 1–7 COM runtime bridging directly to
//! `crate::misc::dinput8` and the `GameController` / `xinput1_4` backend.
//!
//! Exports:
//! - `DirectInputCreateA` / `DirectInputCreateW` / `DirectInputCreateEx`
//! - `DllGetClassObject` (`CLSID_DirectInput`, `CLSID_DirectInputDevice`)
//! - `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`
//!
//! Supports `IDirectInput{,2,7}{A,W}` and `IDirectInputDevice{,2,7}{A,W}` with
//! canonical `IUnknown` identity across ANSI/Unicode views, legacy DX3–DX7
//! version validation, legacy `DIDEVTYPE_JOYSTICK` / `DIDEVTYPEJOYSTICK_GAMEPAD`
//! device classification, `DIDEVCAPS_DX3` (24 B) + `DIDEVCAPS` (44 B), and full
//! delegation of live gamepad state/buffered events/properties to `dinput8`.

use crate::com::{
    com_add_ref, com_call_release, com_call_slot, com_release, guid, name_iid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IClassFactory,
    IID_IUnknown,
};
use crate::misc::xinput1_4::{self, XUSER_MAX_COUNT};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// DirectInput 1–7 Constants & GUIDs (<dinput.h>)
// ---------------------------------------------------------------------------

const DI_OK: HRESULT = 0;
const DI_NOTATTACHED: HRESULT = 1; // S_FALSE
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DIERR_DEVICENOTREG: HRESULT = 0x8004_0154u32 as i32;
const DIERR_UNSUPPORTED: HRESULT = E_NOTIMPL;
const DIERR_INVALIDPARAM: HRESULT = E_INVALIDARG;
const DIERR_NOINTERFACE: HRESULT = E_NOINTERFACE;
const DIERR_NOTINITIALIZED: HRESULT = 0x8007_0015u32 as i32; // ERROR_NOT_READY
const DIERR_OLDDIRECTINPUTVERSION: HRESULT = 0x8007_047Eu32 as i32;
const DIERR_BETADIRECTINPUTVERSION: HRESULT = 0x8007_0481u32 as i32;

const DIRECTINPUT_VERSION_300: u32 = 0x0300;
const DIRECTINPUT_VERSION_500: u32 = 0x0500;
const DIRECTINPUT_VERSION_50A: u32 = 0x050A;
const DIRECTINPUT_VERSION_5B2: u32 = 0x05B2;
const DIRECTINPUT_VERSION_602: u32 = 0x0602;
const DIRECTINPUT_VERSION_61A: u32 = 0x061A;
const DIRECTINPUT_VERSION_700: u32 = 0x0700;

const DIENUM_STOP: i32 = 0;

// Legacy DirectInput 1–7 device types (<dinput.h>)
const DIDEVTYPE_ALL: u32 = 0;
const DIDEVTYPE_JOYSTICK: u32 = 4;
const DIDEVTYPEJOYSTICK_GAMEPAD: u32 = 4;
const LEGACY_GAMEPAD_DEVTYPE: u32 = DIDEVTYPE_JOYSTICK | (DIDEVTYPEJOYSTICK_GAMEPAD << 8);

const DIEDFL_ATTACHEDONLY: u32 = 0x0000_0001;
const DIEDFL_FORCEFEEDBACK: u32 = 0x0000_0100;
const DIEDFL_INCLUDEALIASES: u32 = 0x0001_0000;
const DIEDFL_INCLUDEPHANTOMS: u32 = 0x0002_0000;
const DIEDFL_VALID_V7: u32 =
    DIEDFL_ATTACHEDONLY | DIEDFL_FORCEFEEDBACK | DIEDFL_INCLUDEALIASES | DIEDFL_INCLUDEPHANTOMS;

pub const CLSID_DirectInput: Guid = guid("25e609e0-b259-11cf-bfc7-444553540000");
pub const CLSID_DirectInputDevice: Guid = guid("25e609e1-b259-11cf-bfc7-444553540000");

pub const IID_IDirectInputA: Guid = guid("89521360-aa8a-11cf-bfc7-444553540000");
pub const IID_IDirectInputW: Guid = guid("89521361-aa8a-11cf-bfc7-444553540000");
pub const IID_IDirectInput2A: Guid = guid("5944e662-aa8a-11cf-bfc7-444553540000");
pub const IID_IDirectInput2W: Guid = guid("5944e663-aa8a-11cf-bfc7-444553540000");
pub const IID_IDirectInput7A: Guid = guid("9a4cb684-236d-11d3-8e9d-00c04f6844ae");
pub const IID_IDirectInput7W: Guid = guid("9a4cb685-236d-11d3-8e9d-00c04f6844ae");

pub const IID_IDirectInputDeviceA: Guid = guid("5944e680-c92e-11cf-bfc7-444553540000");
pub const IID_IDirectInputDeviceW: Guid = guid("5944e681-c92e-11cf-bfc7-444553540000");
pub const IID_IDirectInputDevice2A: Guid = guid("5944e682-c92e-11cf-bfc7-444553540000");
pub const IID_IDirectInputDevice2W: Guid = guid("5944e683-c92e-11cf-bfc7-444553540000");
pub const IID_IDirectInputDevice7A: Guid = guid("57d7c6bc-2356-11d3-8e9d-00c04f6844ae");
pub const IID_IDirectInputDevice7W: Guid = guid("57d7c6bd-2356-11d3-8e9d-00c04f6844ae");

const IID_IDirectInputDevice8A: Guid = guid("54d41080-dc15-4833-a41b-748f73a38179");
const IID_IDirectInput8A: Guid = guid("bf798030-483a-4da2-aa99-5d64ed369700");
const IID_IDirectInput8W: Guid = guid("bf798031-483a-4da2-aa99-5d64ed369700");

// Matching dinput8.rs gamepad product/instance GUID convention so CreateDevice resolves slots 0..4.
const GAMEPAD_VIDPID: u32 = ((xinput1_4::GAMEPAD_PRODUCT_ID as u32) << 16)
    | xinput1_4::GAMEPAD_VENDOR_ID as u32;
const GAMEPAD_PRODUCT_GUID: Guid =
    Guid::new(GAMEPAD_VIDPID, 0, 0, [0, 0, b'P', b'I', b'D', b'V', b'I', b'D']);
const PRODUCT_NAME: &str = "GameController Gamepad";

const fn slot_guid(slot: usize) -> Guid {
    Guid::new(0xD108_0000, 0, 0, [0, 0, b'P', b'A', b'D', 0, 0, slot as u8])
}

fn slot_instance_name(slot: usize) -> String {
    format!("Controller (Gamepad {})", slot + 1)
}

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static GAMEPAD_STARTED: AtomicBool = AtomicBool::new(false);

fn ensure_gamepad_started() {
    if !GAMEPAD_STARTED.swap(true, Ordering::AcqRel) {
        crate::macos::gamepad::start();
    }
}

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (CLSID_DirectInput, "CLSID_DirectInput"),
            (CLSID_DirectInputDevice, "CLSID_DirectInputDevice"),
            (IID_IDirectInputA, "IDirectInputA"),
            (IID_IDirectInputW, "IDirectInputW"),
            (IID_IDirectInput2A, "IDirectInput2A"),
            (IID_IDirectInput2W, "IDirectInput2W"),
            (IID_IDirectInput7A, "IDirectInput7A"),
            (IID_IDirectInput7W, "IDirectInput7W"),
            (IID_IDirectInputDeviceA, "IDirectInputDeviceA"),
            (IID_IDirectInputDeviceW, "IDirectInputDeviceW"),
            (IID_IDirectInputDevice2A, "IDirectInputDevice2A"),
            (IID_IDirectInputDevice2W, "IDirectInputDevice2W"),
            (IID_IDirectInputDevice7A, "IDirectInputDevice7A"),
            (IID_IDirectInputDevice7W, "IDirectInputDevice7W"),
        ] {
            name_iid(g, n);
        }
    });
}

struct LiveGuard;
impl LiveGuard {
    fn new() -> Self {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}
impl Drop for LiveGuard {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn check_legacy_version(version: u32) -> HRESULT {
    if version == 0 {
        return DIERR_NOTINITIALIZED;
    }
    if version > DIRECTINPUT_VERSION_700 {
        return DIERR_OLDDIRECTINPUTVERSION;
    }
    match version {
        DIRECTINPUT_VERSION_300
        | DIRECTINPUT_VERSION_500
        | DIRECTINPUT_VERSION_50A
        | DIRECTINPUT_VERSION_5B2
        | DIRECTINPUT_VERSION_602
        | DIRECTINPUT_VERSION_61A
        | DIRECTINPUT_VERSION_700 => DI_OK,
        _ => DIERR_BETADIRECTINPUTVERSION,
    }
}

fn is_di_ansi(iid: &Guid) -> bool {
    *iid == IID_IDirectInputA || *iid == IID_IDirectInput2A || *iid == IID_IDirectInput7A
}

fn is_di_wide(iid: &Guid) -> bool {
    *iid == IID_IDirectInputW || *iid == IID_IDirectInput2W || *iid == IID_IDirectInput7W
}

fn is_dev_ansi(iid: &Guid) -> bool {
    *iid == IID_IDirectInputDeviceA
        || *iid == IID_IDirectInputDevice2A
        || *iid == IID_IDirectInputDevice7A
}

fn is_dev_wide(iid: &Guid) -> bool {
    *iid == IID_IDirectInputDeviceW
        || *iid == IID_IDirectInputDevice2W
        || *iid == IID_IDirectInputDevice7W
}

// ---------------------------------------------------------------------------
// Legacy DIDEVICEINSTANCEA/W structs (<dinput.h>)
// ---------------------------------------------------------------------------

const MAX_PATH: usize = 260;

#[repr(C)]
#[derive(Clone, Copy)]
struct DIDEVICEINSTANCEA {
    dw_size: u32,
    guid_instance: [u8; 16],
    guid_product: [u8; 16],
    dw_dev_type: u32,
    tsz_instance_name: [u8; MAX_PATH],
    tsz_product_name: [u8; MAX_PATH],
    guid_ff_driver: [u8; 16],
    w_usage_page: u16,
    w_usage: u16,
}
const _: () = assert!(std::mem::size_of::<DIDEVICEINSTANCEA>() == 580);

#[repr(C)]
#[derive(Clone, Copy)]
struct DIDEVICEINSTANCEW {
    dw_size: u32,
    guid_instance: [u8; 16],
    guid_product: [u8; 16],
    dw_dev_type: u32,
    tsz_instance_name: [u16; MAX_PATH],
    tsz_product_name: [u16; MAX_PATH],
    guid_ff_driver: [u8; 16],
    w_usage_page: u16,
    w_usage: u16,
}
const _: () = assert!(std::mem::size_of::<DIDEVICEINSTANCEW>() == 1100);

fn copy_ansi_fixed(src: &str, dst: &mut [u8; MAX_PATH]) {
    let bytes = src.as_bytes();
    let n = bytes.len().min(MAX_PATH - 1);
    dst[..n].copy_from_slice(&bytes[..n]);
    dst[n] = 0;
}

fn copy_wide_fixed(src: &str, dst: &mut [u16; MAX_PATH]) {
    for (i, ch) in src.encode_utf16().take(MAX_PATH - 1).enumerate() {
        dst[i] = ch;
    }
}

fn make_legacy_instance_a(slot: usize) -> DIDEVICEINSTANCEA {
    let mut inst = DIDEVICEINSTANCEA {
        dw_size: std::mem::size_of::<DIDEVICEINSTANCEA>() as u32,
        guid_instance: slot_guid(slot).to_bytes(),
        guid_product: GAMEPAD_PRODUCT_GUID.to_bytes(),
        dw_dev_type: LEGACY_GAMEPAD_DEVTYPE,
        tsz_instance_name: [0; MAX_PATH],
        tsz_product_name: [0; MAX_PATH],
        guid_ff_driver: [0; 16],
        w_usage_page: 0x01, // HID Generic Desktop
        w_usage: 0x05,      // Gamepad
    };
    copy_ansi_fixed(&slot_instance_name(slot), &mut inst.tsz_instance_name);
    copy_ansi_fixed(PRODUCT_NAME, &mut inst.tsz_product_name);
    inst
}

fn make_legacy_instance_w(slot: usize) -> DIDEVICEINSTANCEW {
    let mut inst = DIDEVICEINSTANCEW {
        dw_size: std::mem::size_of::<DIDEVICEINSTANCEW>() as u32,
        guid_instance: slot_guid(slot).to_bytes(),
        guid_product: GAMEPAD_PRODUCT_GUID.to_bytes(),
        dw_dev_type: LEGACY_GAMEPAD_DEVTYPE,
        tsz_instance_name: [0; MAX_PATH],
        tsz_product_name: [0; MAX_PATH],
        guid_ff_driver: [0; 16],
        w_usage_page: 0x01,
        w_usage: 0x05,
    };
    copy_wide_fixed(&slot_instance_name(slot), &mut inst.tsz_instance_name);
    copy_wide_fixed(PRODUCT_NAME, &mut inst.tsz_product_name);
    inst
}

// ---------------------------------------------------------------------------
// DirectInput8 backend bridge helper
// ---------------------------------------------------------------------------

unsafe fn com_call_slot4(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let method = std::ptr::read_unaligned(vtbl.add(slot));
    if method == 0 {
        return E_NOTIMPL;
    }
    crate::call_guest8(method, obj as u64, a1, a2, a3, a4, 0, 0, 0) as HRESULT
}

unsafe fn create_di8_backend(wide: bool) -> Result<ComPtr, HRESULT> {
    let iid = if wide {
        IID_IDirectInput8W.to_bytes()
    } else {
        IID_IDirectInput8A.to_bytes()
    };
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = crate::misc::dinput8::DirectInput8Create(
        0x1_0000,
        0x0800,
        &iid,
        &mut out,
        std::ptr::null_mut(),
    );
    if hr != S_OK {
        return Err(hr);
    }
    ComPtr::from_raw(out).ok_or(E_FAIL)
}

unsafe fn create_di8_device_pair(guid: &Guid) -> Result<(ComPtr, ComPtr), HRESULT> {
    let di8_w = create_di8_backend(true)?;
    let mut dev_w: *mut c_void = std::ptr::null_mut();
    let hr_w = com_call_slot(
        di8_w.as_ptr(),
        3, // IDirectInput8W::CreateDevice
        guid as *const Guid as u64,
        &mut dev_w as *mut *mut c_void as u64,
        0,
    );
    if hr_w != DI_OK || dev_w.is_null() {
        return Err(if hr_w != DI_OK { hr_w } else { DIERR_DEVICENOTREG });
    }
    let mut dev_a: *mut c_void = std::ptr::null_mut();
    // ANSI and Unicode views must observe the same acquisition, data format
    // and event queue when a legacy caller switches interfaces.
    let hr_a = crate::com::com_call_qi(dev_w, &IID_IDirectInputDevice8A, &mut dev_a);
    if hr_a != DI_OK || dev_a.is_null() {
        com_call_release(dev_w);
        return Err(if hr_a != DI_OK { hr_a } else { DIERR_DEVICENOTREG });
    }
    Ok((
        ComPtr::from_raw(dev_w).ok_or(DIERR_DEVICENOTREG)?,
        ComPtr::from_raw(dev_a).ok_or(DIERR_DEVICENOTREG)?,
    ))
}

// ---------------------------------------------------------------------------
// LegacyDeviceObj: IDirectInputDevice{,2,7}{W,A} (29 slots each)
// ---------------------------------------------------------------------------

struct LegacyDeviceInner {
    version: u32,
    dev_w: Option<ComPtr>,
    dev_a: Option<ComPtr>,
}

#[repr(C)]
struct LegacyDeviceObj {
    wide_vtbl: *const usize,
    ansi_vtbl: *const usize,
    refs: AtomicU32,
    _live: LiveGuard,
    inner: Mutex<LegacyDeviceInner>,
}

impl LegacyDeviceObj {
    unsafe fn from_iface(iface: *mut c_void, wide: bool) -> *mut Self {
        if wide {
            iface as *mut Self
        } else {
            let off = std::mem::offset_of!(Self, ansi_vtbl);
            (iface as *mut u8).sub(off) as *mut Self
        }
    }

    unsafe fn backend_ptr(&self, wide: bool) -> Option<*mut c_void> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let opt = if wide { &g.dev_w } else { &g.dev_a };
        opt.as_ref().map(|c| c.as_ptr())
    }
}

unsafe fn dev_qi_common(
    this: *mut LegacyDeviceObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return DIERR_INVALIDPARAM;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || is_dev_wide(&iid) {
        dev_add_ref_common(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return DI_OK;
    }
    if is_dev_ansi(&iid) {
        dev_add_ref_common(this);
        let ptr = std::ptr::addr_of_mut!((*this).ansi_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, ptr);
        return DI_OK;
    }
    DIERR_NOINTERFACE
}

unsafe fn dev_add_ref_common(this: *mut LegacyDeviceObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn dev_release_common(this: *mut LegacyDeviceObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (dw, da) = {
            let mut g = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
            (g.dev_w.take(), g.dev_a.take())
        };
        drop(dw);
        drop(da);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe fn dev_forward(
    iface: *mut c_void,
    wide: bool,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
) -> HRESULT {
    if iface.is_null() {
        return DIERR_INVALIDPARAM;
    }
    let this = LegacyDeviceObj::from_iface(iface, wide);
    let Some(backend) = (*this).backend_ptr(wide) else {
        return DIERR_NOTINITIALIZED;
    };
    com_call_slot4(backend, slot, a1, a2, a3, a4)
}

unsafe fn dev_get_capabilities_common(
    iface: *mut c_void,
    wide: bool,
    caps_ptr: *mut u8,
) -> HRESULT {
    if iface.is_null() {
        return DIERR_INVALIDPARAM;
    }
    if caps_ptr.is_null() {
        return E_POINTER;
    }
    let this = LegacyDeviceObj::from_iface(iface, wide);
    let Some(backend) = (*this).backend_ptr(wide) else {
        return DIERR_NOTINITIALIZED;
    };
    let req_size = std::ptr::read_unaligned(caps_ptr as *const u32);
    if req_size != 24 && req_size != 44 {
        return DIERR_INVALIDPARAM;
    }
    let mut full = [0u8; 44];
    full[0..4].copy_from_slice(&44u32.to_le_bytes());
    let hr = com_call_slot(backend, 3, full.as_mut_ptr() as u64, 0, 0);
    if hr != DI_OK {
        return hr;
    }
    // Translate dwDevType (offset 8) to legacy DirectInput 1–7 DIDEVTYPE_JOYSTICK | GAMEPAD.
    full[0..4].copy_from_slice(&req_size.to_le_bytes());
    full[8..12].copy_from_slice(&LEGACY_GAMEPAD_DEVTYPE.to_le_bytes());
    std::ptr::copy_nonoverlapping(full.as_ptr(), caps_ptr, req_size as usize);
    DI_OK
}

unsafe fn dev_get_device_info_common(
    iface: *mut c_void,
    wide: bool,
    pdidi: *mut u8,
) -> HRESULT {
    let hr = dev_forward(iface, wide, 15, pdidi as u64, 0, 0, 0);
    if hr == DI_OK && !pdidi.is_null() {
        // Offset 36 = dwDevType in DIDEVICEINSTANCEA/W (4 + 16 + 16 = 36).
        std::ptr::write_unaligned(pdidi.add(36) as *mut u32, LEGACY_GAMEPAD_DEVTYPE);
    }
    hr
}

unsafe fn dev_initialize_common(
    iface: *mut c_void,
    wide: bool,
    hinst: usize,
    version: u32,
    rguid: *const Guid,
) -> HRESULT {
    if iface.is_null() || hinst == 0 {
        return DIERR_INVALIDPARAM;
    }
    let hr = check_legacy_version(version);
    if hr != DI_OK {
        return hr;
    }
    let Some(g) = read_guid(rguid) else {
        return E_POINTER;
    };
    let this = LegacyDeviceObj::from_iface(iface, wide);
    let already_bound = (*this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dev_w
        .is_some();
    if !already_bound {
        ensure_gamepad_started();
        let (dw, da) = match create_di8_device_pair(&g) {
            Ok(pair) => pair,
            Err(e) => return e,
        };
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.version = version;
        st.dev_w = Some(dw);
        st.dev_a = Some(da);
    } else {
        (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).version = version;
    }
    DI_OK
}

macro_rules! define_dev_methods {
    ($pfx:ident, $wide:expr) => {
        mod $pfx {
            use super::*;
            pub unsafe extern "win64" fn qi(i: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
                dev_qi_common(LegacyDeviceObj::from_iface(i, $wide), r, p)
            }
            pub unsafe extern "win64" fn add_ref(i: *mut c_void) -> u32 {
                dev_add_ref_common(LegacyDeviceObj::from_iface(i, $wide))
            }
            pub unsafe extern "win64" fn release(i: *mut c_void) -> u32 {
                dev_release_common(LegacyDeviceObj::from_iface(i, $wide))
            }
            pub unsafe extern "win64" fn get_capabilities(i: *mut c_void, c: *mut u8) -> HRESULT {
                dev_get_capabilities_common(i, $wide, c)
            }
            pub unsafe extern "win64" fn enum_objects(i: *mut c_void, cb: usize, pv: *mut c_void, f: u32) -> HRESULT {
                dev_forward(i, $wide, 4, cb as u64, pv as u64, f as u64, 0)
            }
            pub unsafe extern "win64" fn get_property(i: *mut c_void, g: *const Guid, h: *mut c_void) -> HRESULT {
                dev_forward(i, $wide, 5, g as u64, h as u64, 0, 0)
            }
            pub unsafe extern "win64" fn set_property(i: *mut c_void, g: *const Guid, h: *const c_void) -> HRESULT {
                dev_forward(i, $wide, 6, g as u64, h as u64, 0, 0)
            }
            pub unsafe extern "win64" fn acquire(i: *mut c_void) -> HRESULT {
                dev_forward(i, $wide, 7, 0, 0, 0, 0)
            }
            pub unsafe extern "win64" fn unacquire(i: *mut c_void) -> HRESULT {
                dev_forward(i, $wide, 8, 0, 0, 0, 0)
            }
            pub unsafe extern "win64" fn get_device_state(i: *mut c_void, cb: u32, buf: *mut c_void) -> HRESULT {
                dev_forward(i, $wide, 9, cb as u64, buf as u64, 0, 0)
            }
            pub unsafe extern "win64" fn get_device_data(i: *mut c_void, cb: u32, dod: *mut c_void, n: *mut u32, f: u32) -> HRESULT {
                dev_forward(i, $wide, 10, cb as u64, dod as u64, n as u64, f as u64)
            }
            pub unsafe extern "win64" fn set_data_format(i: *mut c_void, df: *const c_void) -> HRESULT {
                dev_forward(i, $wide, 11, df as u64, 0, 0, 0)
            }
            pub unsafe extern "win64" fn set_event_notification(i: *mut c_void, ev: usize) -> HRESULT {
                dev_forward(i, $wide, 12, ev as u64, 0, 0, 0)
            }
            pub unsafe extern "win64" fn set_cooperative_level(i: *mut c_void, hwnd: usize, f: u32) -> HRESULT {
                dev_forward(i, $wide, 13, hwnd as u64, f as u64, 0, 0)
            }
            pub unsafe extern "win64" fn get_object_info(i: *mut c_void, o: *mut u8, obj: u32, how: u32) -> HRESULT {
                dev_forward(i, $wide, 14, o as u64, obj as u64, how as u64, 0)
            }
            pub unsafe extern "win64" fn get_device_info(i: *mut c_void, d: *mut u8) -> HRESULT {
                dev_get_device_info_common(i, $wide, d)
            }
            pub unsafe extern "win64" fn run_control_panel(i: *mut c_void, hwnd: usize, f: u32) -> HRESULT {
                dev_forward(i, $wide, 16, hwnd as u64, f as u64, 0, 0)
            }
            pub unsafe extern "win64" fn initialize(i: *mut c_void, h: usize, v: u32, g: *const Guid) -> HRESULT {
                dev_initialize_common(i, $wide, h, v, g)
            }
            pub unsafe extern "win64" fn create_effect(i: *mut c_void, g: *const Guid, e: *const c_void, o: *mut *mut c_void, u: *mut c_void) -> HRESULT {
                dev_forward(i, $wide, 18, g as u64, e as u64, o as u64, u as u64)
            }
            pub unsafe extern "win64" fn enum_effects(i: *mut c_void, cb: usize, pv: *mut c_void, t: u32) -> HRESULT {
                dev_forward(i, $wide, 19, cb as u64, pv as u64, t as u64, 0)
            }
            pub unsafe extern "win64" fn get_effect_info(i: *mut c_void, e: *mut c_void, g: *const Guid) -> HRESULT {
                dev_forward(i, $wide, 20, e as u64, g as u64, 0, 0)
            }
            pub unsafe extern "win64" fn get_ff_state(i: *mut c_void, o: *mut u32) -> HRESULT {
                dev_forward(i, $wide, 21, o as u64, 0, 0, 0)
            }
            pub unsafe extern "win64" fn send_ff_cmd(i: *mut c_void, f: u32) -> HRESULT {
                dev_forward(i, $wide, 22, f as u64, 0, 0, 0)
            }
            pub unsafe extern "win64" fn enum_created_effects(i: *mut c_void, cb: usize, pv: *mut c_void, f: u32) -> HRESULT {
                dev_forward(i, $wide, 23, cb as u64, pv as u64, f as u64, 0)
            }
            pub unsafe extern "win64" fn escape(i: *mut c_void, e: *mut c_void) -> HRESULT {
                dev_forward(i, $wide, 24, e as u64, 0, 0, 0)
            }
            pub unsafe extern "win64" fn poll(i: *mut c_void) -> HRESULT {
                dev_forward(i, $wide, 25, 0, 0, 0, 0)
            }
            pub unsafe extern "win64" fn send_device_data(i: *mut c_void, cb: u32, dod: *const c_void, n: *mut u32, f: u32) -> HRESULT {
                dev_forward(i, $wide, 26, cb as u64, dod as u64, n as u64, f as u64)
            }
            pub unsafe extern "win64" fn enum_effects_in_file(i: *mut c_void, s: *const u8, cb: usize, pv: *mut c_void, f: u32) -> HRESULT {
                dev_forward(i, $wide, 27, s as u64, cb as u64, pv as u64, f as u64)
            }
            pub unsafe extern "win64" fn write_effect_to_file(i: *mut c_void, s: *const u8, n: u32, rg: *const c_void, f: u32) -> HRESULT {
                dev_forward(i, $wide, 28, s as u64, n as u64, rg as u64, f as u64)
            }
            pub fn vtbl() -> *const usize {
                static VTBL: OnceLock<[usize; 29]> = OnceLock::new();
                register_vtable_once(&VTBL, || {
                    [
                        qi as *const () as usize,
                        add_ref as *const () as usize,
                        release as *const () as usize,
                        get_capabilities as *const () as usize,
                        enum_objects as *const () as usize,
                        get_property as *const () as usize,
                        set_property as *const () as usize,
                        acquire as *const () as usize,
                        unacquire as *const () as usize,
                        get_device_state as *const () as usize,
                        get_device_data as *const () as usize,
                        set_data_format as *const () as usize,
                        set_event_notification as *const () as usize,
                        set_cooperative_level as *const () as usize,
                        get_object_info as *const () as usize,
                        get_device_info as *const () as usize,
                        run_control_panel as *const () as usize,
                        initialize as *const () as usize,
                        create_effect as *const () as usize,
                        enum_effects as *const () as usize,
                        get_effect_info as *const () as usize,
                        get_ff_state as *const () as usize,
                        send_ff_cmd as *const () as usize,
                        enum_created_effects as *const () as usize,
                        escape as *const () as usize,
                        poll as *const () as usize,
                        send_device_data as *const () as usize,
                        enum_effects_in_file as *const () as usize,
                        write_effect_to_file as *const () as usize,
                    ]
                })
            }
        }
    };
}

define_dev_methods!(dev_w_vtbl, true);
define_dev_methods!(dev_a_vtbl, false);

fn new_legacy_device(version: u32, pair: Option<(ComPtr, ComPtr)>) -> *mut LegacyDeviceObj {
    let (dev_w, dev_a) = match pair {
        Some((w, a)) => (Some(w), Some(a)),
        None => (None, None),
    };
    Box::into_raw(Box::new(LegacyDeviceObj {
        wide_vtbl: dev_w_vtbl::vtbl(),
        ansi_vtbl: dev_a_vtbl::vtbl(),
        refs: AtomicU32::new(1),
        _live: LiveGuard::new(),
        inner: Mutex::new(LegacyDeviceInner { version, dev_w, dev_a }),
    }))
}

// ---------------------------------------------------------------------------
// DirectInput7Obj: IDirectInput{,2,7}{W,A} (10 slots each)
// ---------------------------------------------------------------------------

struct DirectInput7Inner {
    version: u32,
    di8_w: Option<ComPtr>,
    di8_a: Option<ComPtr>,
}

#[repr(C)]
struct DirectInput7Obj {
    wide_vtbl: *const usize,
    ansi_vtbl: *const usize,
    refs: AtomicU32,
    _live: LiveGuard,
    inner: Mutex<DirectInput7Inner>,
}

impl DirectInput7Obj {
    unsafe fn from_iface(iface: *mut c_void, wide: bool) -> *mut Self {
        if wide {
            iface as *mut Self
        } else {
            let off = std::mem::offset_of!(Self, ansi_vtbl);
            (iface as *mut u8).sub(off) as *mut Self
        }
    }
}

unsafe fn di7_qi_common(
    this: *mut DirectInput7Obj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return DIERR_INVALIDPARAM;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || is_di_wide(&iid) {
        di7_add_ref_common(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return DI_OK;
    }
    if is_di_ansi(&iid) {
        di7_add_ref_common(this);
        let ptr = std::ptr::addr_of_mut!((*this).ansi_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, ptr);
        return DI_OK;
    }
    DIERR_NOINTERFACE
}

unsafe fn di7_add_ref_common(this: *mut DirectInput7Obj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn di7_release_common(this: *mut DirectInput7Obj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (dw, da) = {
            let mut g = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
            (g.di8_w.take(), g.di8_a.take())
        };
        drop(dw);
        drop(da);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe fn di7_create_device_ex_common(
    this: *mut DirectInput7Obj,
    rguid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return DIERR_INVALIDPARAM;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(g) = read_guid(rguid) else {
        return E_POINTER;
    };
    let Some(want_iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let version = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).version;
    if version == 0 {
        return DIERR_NOTINITIALIZED;
    }
    ensure_gamepad_started();
    let pair = match create_di8_device_pair(&g) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let dev = new_legacy_device(version, Some(pair));
    let hr = dev_qi_common(dev, &want_iid, out);
    dev_release_common(dev);
    hr
}

unsafe fn di7_enum_devices_common(
    this: *mut DirectInput7Obj,
    wide: bool,
    dev_type: u32,
    cb: usize,
    pv_ref: *mut c_void,
    flags: u32,
) -> HRESULT {
    if this.is_null() || cb == 0 {
        return DIERR_INVALIDPARAM;
    }
    if dev_type > DIDEVTYPE_JOYSTICK || (flags & !DIEDFL_VALID_V7) != 0 {
        return DIERR_INVALIDPARAM;
    }
    let version = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).version;
    if version == 0 {
        return DIERR_NOTINITIALIZED;
    }
    ensure_gamepad_started();
    // Force feedback is not exposed on XInput / GameController pads; only ALL or JOYSTICK matches.
    if (flags & DIEDFL_FORCEFEEDBACK) != 0
        || (dev_type != DIDEVTYPE_ALL && dev_type != DIDEVTYPE_JOYSTICK)
    {
        return DI_OK;
    }
    for slot in 0..XUSER_MAX_COUNT {
        if xinput1_4::slot_state(slot).is_none() {
            continue;
        }
        let cont = if wide {
            let mut inst = make_legacy_instance_w(slot);
            crate::call_guest8(
                cb,
                (&mut inst as *mut DIDEVICEINSTANCEW) as u64,
                pv_ref as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as i32
        } else {
            let mut inst = make_legacy_instance_a(slot);
            crate::call_guest8(
                cb,
                (&mut inst as *mut DIDEVICEINSTANCEA) as u64,
                pv_ref as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as i32
        };
        if cont == DIENUM_STOP {
            break;
        }
    }
    DI_OK
}

unsafe fn di7_get_device_status_common(this: *mut DirectInput7Obj, rguid: *const Guid) -> HRESULT {
    if this.is_null() {
        return DIERR_INVALIDPARAM;
    }
    let Some(g) = read_guid(rguid) else {
        return E_POINTER;
    };
    let version = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).version;
    if version == 0 {
        return DIERR_NOTINITIALIZED;
    }
    ensure_gamepad_started();
    for slot in 0..XUSER_MAX_COUNT {
        if slot_guid(slot) == g && xinput1_4::slot_state(slot).is_some() {
            return DI_OK;
        }
    }
    DI_NOTATTACHED
}

unsafe fn di7_run_control_panel_common(
    this: *mut DirectInput7Obj,
    _hwnd: usize,
    flags: u32,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return DIERR_INVALIDPARAM;
    }
    let version = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).version;
    if version == 0 {
        return DIERR_NOTINITIALIZED;
    }
    DIERR_UNSUPPORTED
}

unsafe fn di7_initialize_common(
    this: *mut DirectInput7Obj,
    hinst: usize,
    version: u32,
) -> HRESULT {
    if this.is_null() || hinst == 0 {
        return DIERR_INVALIDPARAM;
    }
    let hr = check_legacy_version(version);
    if hr != DI_OK {
        return hr;
    }
    ensure_gamepad_started();
    let (di8_w, di8_a) = (create_di8_backend(true).ok(), create_di8_backend(false).ok());
    let (old_w, old_a) = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.version == 0 {
            st.version = version;
        }
        let ow = if st.di8_w.is_none() {
            st.di8_w = di8_w;
            None
        } else {
            di8_w
        };
        let oa = if st.di8_a.is_none() {
            st.di8_a = di8_a;
            None
        } else {
            di8_a
        };
        (ow, oa)
    };
    drop(old_w);
    drop(old_a);
    DI_OK
}

unsafe fn di7_find_device_common(
    this: *mut DirectInput7Obj,
    wide: bool,
    rguid_class: *const Guid,
    name: *const u16,
    out_guid: *mut Guid,
) -> HRESULT {
    if this.is_null() || name.is_null() || out_guid.is_null() {
        return DIERR_INVALIDPARAM;
    }
    let version = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).version;
    if version == 0 {
        return DIERR_NOTINITIALIZED;
    }
    let backend = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if wide {
            st.di8_w.as_ref().map(|c| c.as_ptr())
        } else {
            st.di8_a.as_ref().map(|c| c.as_ptr())
        }
    };
    if let Some(ptr) = backend {
        return com_call_slot(
            ptr,
            8, // IDirectInput8::FindDevice
            rguid_class as u64,
            name as u64,
            out_guid as u64,
        );
    }
    DIERR_DEVICENOTREG
}

macro_rules! define_di7_methods {
    ($pfx:ident, $wide:expr) => {
        mod $pfx {
            use super::*;
            pub unsafe extern "win64" fn qi(i: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
                di7_qi_common(DirectInput7Obj::from_iface(i, $wide), r, p)
            }
            pub unsafe extern "win64" fn add_ref(i: *mut c_void) -> u32 {
                di7_add_ref_common(DirectInput7Obj::from_iface(i, $wide))
            }
            pub unsafe extern "win64" fn release(i: *mut c_void) -> u32 {
                di7_release_common(DirectInput7Obj::from_iface(i, $wide))
            }
            pub unsafe extern "win64" fn create_device(i: *mut c_void, g: *const Guid, o: *mut *mut c_void, u: *mut c_void) -> HRESULT {
                let iid = if $wide { &IID_IDirectInputDeviceW } else { &IID_IDirectInputDeviceA };
                di7_create_device_ex_common(DirectInput7Obj::from_iface(i, $wide), g, iid, o, u)
            }
            pub unsafe extern "win64" fn enum_devices(i: *mut c_void, t: u32, cb: usize, pv: *mut c_void, f: u32) -> HRESULT {
                di7_enum_devices_common(DirectInput7Obj::from_iface(i, $wide), $wide, t, cb, pv, f)
            }
            pub unsafe extern "win64" fn get_device_status(i: *mut c_void, g: *const Guid) -> HRESULT {
                di7_get_device_status_common(DirectInput7Obj::from_iface(i, $wide), g)
            }
            pub unsafe extern "win64" fn run_control_panel(i: *mut c_void, h: usize, f: u32) -> HRESULT {
                di7_run_control_panel_common(DirectInput7Obj::from_iface(i, $wide), h, f)
            }
            pub unsafe extern "win64" fn initialize(i: *mut c_void, h: usize, v: u32) -> HRESULT {
                di7_initialize_common(DirectInput7Obj::from_iface(i, $wide), h, v)
            }
            pub unsafe extern "win64" fn find_device(i: *mut c_void, c: *const Guid, n: *const u16, o: *mut Guid) -> HRESULT {
                di7_find_device_common(DirectInput7Obj::from_iface(i, $wide), $wide, c, n, o)
            }
            pub unsafe extern "win64" fn create_device_ex(i: *mut c_void, g: *const Guid, r: *const Guid, o: *mut *mut c_void, u: *mut c_void) -> HRESULT {
                di7_create_device_ex_common(DirectInput7Obj::from_iface(i, $wide), g, r, o, u)
            }
            pub fn vtbl() -> *const usize {
                static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
                register_vtable_once(&VTBL, || {
                    [
                        qi as *const () as usize,
                        add_ref as *const () as usize,
                        release as *const () as usize,
                        create_device as *const () as usize,
                        enum_devices as *const () as usize,
                        get_device_status as *const () as usize,
                        run_control_panel as *const () as usize,
                        initialize as *const () as usize,
                        find_device as *const () as usize,
                        create_device_ex as *const () as usize,
                    ]
                })
            }
        }
    };
}

define_di7_methods!(di7_w_vtbl, true);
define_di7_methods!(di7_a_vtbl, false);

fn new_directinput7() -> *mut DirectInput7Obj {
    Box::into_raw(Box::new(DirectInput7Obj {
        wide_vtbl: di7_w_vtbl::vtbl(),
        ansi_vtbl: di7_a_vtbl::vtbl(),
        refs: AtomicU32::new(1),
        _live: LiveGuard::new(),
        inner: Mutex::new(DirectInput7Inner {
            version: 0,
            di8_w: None,
            di8_a: None,
        }),
    }))
}

// ---------------------------------------------------------------------------
// IClassFactory (CLSID_DirectInput & CLSID_DirectInputDevice)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    DirectInput,
    DirectInputDevice,
}

struct ClassFactoryInner {
    kind: FactoryKind,
}

type PFactory = *mut ComObj<ClassFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return DIERR_INVALIDPARAM;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    match ComObj::inner(this).kind {
        FactoryKind::DirectInput => {
            let obj = new_directinput7();
            let hr = di7_qi_common(obj, riid, ppv);
            di7_release_common(obj);
            hr
        }
        FactoryKind::DirectInputDevice => {
            let dev = new_legacy_device(0, None);
            let hr = dev_qi_common(dev, riid, ppv);
            dev_release_common(dev);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(_this: PFactory, f_lock: BOOL) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            com_release::<ClassFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 Exports (dinput.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DirectInputCreateEx(
    hinst: usize,
    version: u32,
    iid: *const Guid,
    out: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    register_iid_names();
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(g) = read_guid(iid) else {
        return E_POINTER;
    };
    if !is_di_ansi(&g) && !is_di_wide(&g) {
        return DIERR_NOINTERFACE;
    }
    let obj = new_directinput7();
    let hr_init = di7_initialize_common(obj, hinst, version);
    if hr_init != DI_OK {
        di7_release_common(obj);
        return hr_init;
    }
    let hr = di7_qi_common(obj, &g, out);
    di7_release_common(obj);
    hr
}

pub unsafe extern "win64" fn DirectInputCreateA(
    hinst: usize,
    version: u32,
    out: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    DirectInputCreateEx(hinst, version, &IID_IDirectInput7A, out, outer)
}

pub unsafe extern "win64" fn DirectInputCreateW(
    hinst: usize,
    version: u32,
    out: *mut *mut c_void,
    outer: *mut c_void,
) -> HRESULT {
    DirectInputCreateEx(hinst, version, &IID_IDirectInput7W, out, outer)
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    let kind = if clsid == CLSID_DirectInput {
        FactoryKind::DirectInput
    } else if clsid == CLSID_DirectInputDevice {
        FactoryKind::DirectInputDevice
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let fac = ComObj::new(class_factory_vtbl(), ClassFactoryInner { kind });
    let hr = cf_qi(fac, riid, ppv);
    com_release(fac);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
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
    use crate::com::com_call_qi;
    use crate::misc::xinput1_4::{backend_connect, backend_disconnect, backend_update, DeviceInfo, GcPad};

    static SERIAL: Mutex<()> = Mutex::new(());

    unsafe extern "win64" fn collect_a(inst: *const DIDEVICEINSTANCEA, ctx: *mut c_void) -> i32 {
        let v = &mut *(ctx as *mut Vec<DIDEVICEINSTANCEA>);
        v.push(std::ptr::read_unaligned(inst));
        1 // DIENUM_CONTINUE
    }

    unsafe extern "win64" fn collect_w(inst: *const DIDEVICEINSTANCEW, ctx: *mut c_void) -> i32 {
        let v = &mut *(ctx as *mut Vec<DIDEVICEINSTANCEW>);
        v.push(std::ptr::read_unaligned(inst));
        1 // DIENUM_CONTINUE
    }

    #[test]
    fn directinput_create_versions_and_com_factory() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut di: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectInputCreateW(0, DIRECTINPUT_VERSION_700, &mut di, std::ptr::null_mut()), DIERR_INVALIDPARAM);
            assert_eq!(DirectInputCreateW(0x1000, 0, &mut di, std::ptr::null_mut()), DIERR_NOTINITIALIZED);
            assert_eq!(DirectInputCreateW(0x1000, 0x0800, &mut di, std::ptr::null_mut()), DIERR_OLDDIRECTINPUTVERSION);
            assert_eq!(DirectInputCreateW(0x1000, 0x0400, &mut di, std::ptr::null_mut()), DIERR_BETADIRECTINPUTVERSION);
            assert_eq!(DirectInputCreateEx(0x1000, DIRECTINPUT_VERSION_700, &IID_IUnknown, &mut di, std::ptr::null_mut()), DIERR_NOINTERFACE);

            assert_eq!(DirectInputCreateA(0x1000, DIRECTINPUT_VERSION_500, &mut di, std::ptr::null_mut()), DI_OK);
            assert!(!di.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // QI between ANSI and Unicode + canonical IUnknown identity.
            let mut di_w: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(di, &IID_IDirectInput7W, &mut di_w), DI_OK);
            assert_ne!(di_w, di);
            let mut unk_from_a: *mut c_void = std::ptr::null_mut();
            let mut unk_from_w: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(di, &IID_IUnknown, &mut unk_from_a), DI_OK);
            assert_eq!(com_call_qi(di_w, &IID_IUnknown, &mut unk_from_w), DI_OK);
            assert_eq!(unk_from_a, unk_from_w);
            com_call_release(unk_from_a);
            com_call_release(unk_from_w);
            com_call_release(di_w);
            com_call_release(di);

            // DllGetClassObject for CLSID_DirectInput.
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectInput, &IID_IClassFactory, &mut fac), S_OK);
            let mut di2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    fac,
                    3,
                    0,
                    &IID_IDirectInput2W as *const Guid as u64,
                    &mut di2 as *mut *mut c_void as u64,
                ),
                DI_OK
            );
            // Calling GetDeviceStatus before Initialize returns DIERR_NOTINITIALIZED.
            assert_eq!(
                com_call_slot(di2, 5, &slot_guid(0) as *const Guid as u64, 0, 0),
                DIERR_NOTINITIALIZED
            );
            assert_eq!(
                com_call_slot(di2, 7, 0x1000, DIRECTINPUT_VERSION_700 as u64, 0),
                DI_OK
            );
            com_call_release(di2);
            com_call_release(fac);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn enum_and_live_device_bridge_to_dinput8_gamepad() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            for s in 0..XUSER_MAX_COUNT {
                backend_disconnect(s);
            }
            backend_connect(0, DeviceInfo { name: "LegacyPad".into(), wireless: false, rumble: false, battery: None });
            backend_update(0, GcPad { a: true, lx: 0.5, ..Default::default() }.to_xinput());

            let mut di_a: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectInputCreateA(0x1000, DIRECTINPUT_VERSION_700, &mut di_a, std::ptr::null_mut()), DI_OK);

            // EnumDevicesA with DIDEVTYPE_JOYSTICK finds slot 0 with legacy devtype 0x0404.
            let mut found_a: Vec<DIDEVICEINSTANCEA> = Vec::new();
            assert_eq!(
                com_call_slot4(
                    di_a,
                    4, // EnumDevices
                    DIDEVTYPE_JOYSTICK as u64,
                    collect_a as *const () as u64,
                    &mut found_a as *mut _ as u64,
                    DIEDFL_ATTACHEDONLY as u64,
                ),
                DI_OK
            );
            assert_eq!(found_a.len(), 1);
            assert_eq!(found_a[0].dw_dev_type, LEGACY_GAMEPAD_DEVTYPE);
            assert_eq!(found_a[0].guid_instance, slot_guid(0).to_bytes());

            // Force feedback filter yields 0 devices (honest).
            let mut ff_w: Vec<DIDEVICEINSTANCEW> = Vec::new();
            let mut di_w: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(di_a, &IID_IDirectInput7W, &mut di_w), DI_OK);
            assert_eq!(
                com_call_slot4(
                    di_w,
                    4,
                    DIDEVTYPE_ALL as u64,
                    collect_w as *const () as u64,
                    &mut ff_w as *mut _ as u64,
                    DIEDFL_FORCEFEEDBACK as u64,
                ),
                DI_OK
            );
            assert!(ff_w.is_empty());

            // GetDeviceStatus returns DI_OK for connected slot 0, DI_NOTATTACHED for slot 1.
            assert_eq!(com_call_slot(di_w, 5, &slot_guid(0) as *const Guid as u64, 0, 0), DI_OK);
            assert_eq!(com_call_slot(di_w, 5, &slot_guid(1) as *const Guid as u64, 0, 0), DI_NOTATTACHED);

            // CreateDeviceEx -> IDirectInputDevice7W backed by dinput8.
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot4(
                    di_w,
                    9, // CreateDeviceEx
                    &slot_guid(0) as *const Guid as u64,
                    &IID_IDirectInputDevice7W as *const Guid as u64,
                    &mut dev as *mut *mut c_void as u64,
                    0,
                ),
                DI_OK
            );
            assert!(!dev.is_null());

            // GetCapabilities supports both DX3 (24B) and DX5-7 (44B) and reports legacy devType.
            let mut caps3 = [0u8; 24];
            caps3[0..4].copy_from_slice(&24u32.to_le_bytes());
            assert_eq!(com_call_slot(dev, 3, caps3.as_mut_ptr() as u64, 0, 0), DI_OK);
            assert_eq!(u32::from_le_bytes(caps3[8..12].try_into().unwrap()), LEGACY_GAMEPAD_DEVTYPE);

            // GetDeviceInfo reports legacy devType.
            let mut info = std::mem::zeroed::<DIDEVICEINSTANCEW>();
            info.dw_size = std::mem::size_of::<DIDEVICEINSTANCEW>() as u32;
            assert_eq!(com_call_slot(dev, 15, &mut info as *mut _ as u64, 0, 0), DI_OK);
            assert_eq!(info.dw_dev_type, LEGACY_GAMEPAD_DEVTYPE);

            // SetDataFormat + SetCooperativeLevel + Acquire + Poll + GetDeviceState + Unacquire through dinput8!
            #[repr(C)]
            struct ObjFmt {
                pguid: *const [u8; 16],
                dw_ofs: u32,
                dw_type: u32,
                dw_flags: u32,
            }
            #[repr(C)]
            struct DataFmt {
                dw_size: u32,
                dw_obj_size: u32,
                dw_flags: u32,
                dw_data_size: u32,
                dw_num_objs: u32,
                rgodf: *const ObjFmt,
            }
            let guid_xaxis = guid("a36d02e0-c9f3-11cf-bfc7-444553540000").to_bytes();
            let guid_btn = guid("a36d02f0-c9f3-11cf-bfc7-444553540000").to_bytes();
            let objs = [
                ObjFmt { pguid: &guid_xaxis, dw_ofs: 0, dw_type: 0x00FF_FF02, dw_flags: 0 },
                ObjFmt { pguid: &guid_btn, dw_ofs: 4, dw_type: 0x00FF_FF0C, dw_flags: 0 },
            ];
            let df = DataFmt {
                dw_size: 32,
                dw_obj_size: 24,
                dw_flags: 1, // DIDF_ABSAXIS
                dw_data_size: 8,
                dw_num_objs: objs.len() as u32,
                rgodf: objs.as_ptr(),
            };
            assert_eq!(com_call_slot(dev, 11, &df as *const _ as u64, 0, 0), DI_OK); // SetDataFormat
            assert_eq!(com_call_slot(dev, 13, 0, 0x0A, 0), DI_OK); // SetCooperativeLevel (NONEXCLUSIVE | BACKGROUND)
            assert_eq!(com_call_slot(dev, 7, 0, 0, 0), DI_OK); // Acquire
            assert_eq!(com_call_slot(dev, 25, 0, 0, 0), DI_OK); // Poll
            let mut state_buf = [0u8; 8];
            assert_eq!(com_call_slot(dev, 9, 8, state_buf.as_mut_ptr() as u64, 0), DI_OK); // GetDeviceState
            let x_axis = i32::from_le_bytes(state_buf[0..4].try_into().unwrap());
            assert!(x_axis > 40000, "expected right-deflected X axis from lx=0.5, got {x_axis}");
            assert_eq!(state_buf[4], 0x80, "expected button A pressed (0x80)");
            let mut dev_a = std::ptr::null_mut();
            assert_eq!(com_call_qi(dev, &IID_IDirectInputDevice7A, &mut dev_a), DI_OK);
            let mut ansi_state = [0u8; 8];
            assert_eq!(com_call_slot(dev_a, 9, 8, ansi_state.as_mut_ptr() as u64, 0), DI_OK);
            assert_eq!(ansi_state, state_buf);
            assert_eq!(com_call_slot(dev_a, 8, 0, 0, 0), DI_OK); // Unacquire
            assert_eq!(com_call_slot(dev, 25, 0, 0, 0), 0x8007_000cu32 as i32); // DIERR_NOTACQUIRED
            com_call_release(dev_a);
            com_call_release(dev);
            com_call_release(di_w);
            com_call_release(di_a);
            backend_disconnect(0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_dinput_table() {
        for name in [
            "DirectInputCreateA",
            "DirectInputCreateW",
            "DirectInputCreateEx",
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("dinput.dll", name).is_some(),
                "missing dinput.dll export {name}"
            );
        }
    }
}
