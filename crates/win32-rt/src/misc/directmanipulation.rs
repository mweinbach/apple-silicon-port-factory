// Ported from Wine 11.23 dlls/directmanipulation/ (LGPL-2.1-or-later)
//! `directmanipulation.dll`: Direct Manipulation COM server.
//!
//! Exposes `DllGetClassObject`, `DllCanUnloadNow`, `DllGetActivationFactory`,
//! `DllRegisterServer`, `DllUnregisterServer`, and `InitializeDManipHook` for:
//! - `CLSID_DirectManipulationManager` / `CLSID_DirectManipulationSharedManager`:
//!   `IDirectManipulationManager`, `IDirectManipulationManager2`,
//!   `IDirectManipulationUpdateManager`, `IDirectManipulationViewport`,
//!   `IDirectManipulationViewport2`, `IDirectManipulationPrimaryContent`, and
//!   `IDirectManipulationContent`.
//! - `CLSID_DCompManipulationCompositor`: `IDirectManipulationCompositor`,
//!   `IDirectManipulationCompositor2`, and `IDirectManipulationFrameInfoProvider`.
//!
//! All floating-point COM methods (`ZoomToRect`, `SetSnapInterval`,
//! `SetSnapCoordinate`, `SetZoomBoundaries`) use `crate::win64_bridge!` for
//! exact Win64 XMM marshaling on ARM64.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release,
    guid, name_iid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, ComPtr,
    Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (<directmanipulation.idl>)
// ---------------------------------------------------------------------------

pub const CLSID_DirectManipulationManager: Guid =
    guid("54e211b6-3650-4f75-8334-fa359598e1c5");
pub const CLSID_DirectManipulationSharedManager: Guid =
    guid("99793286-77cc-4b57-96db-3b354f6f9fb5");
pub const CLSID_DCompManipulationCompositor: Guid =
    guid("79dea627-a08a-43ac-8ef5-6900b9299126");

pub const IID_IDirectManipulationFrameInfoProvider: Guid =
    guid("fb759dba-6f4c-4c01-874e-19c8a05907f9");
pub const IID_IDirectManipulationManager: Guid =
    guid("fbf5d3b4-70c7-4163-9322-5a6f660d6fbc");
pub const IID_IDirectManipulationManager2: Guid =
    guid("fa1005e9-3d16-484c-bfc9-62b61e56ec4e");
pub const IID_IDirectManipulationContent: Guid =
    guid("b89962cb-3d89-442b-bb58-5098fa0f9f16");
pub const IID_IDirectManipulationPrimaryContent: Guid =
    guid("c12851e4-1698-4625-b9b1-7ca3ec18630b");
pub const IID_IDirectManipulationUpdateHandler: Guid =
    guid("790b6337-64f8-4ff5-a269-b32bc2af27a7");
pub const IID_IDirectManipulationUpdateManager: Guid =
    guid("b0ae62fd-be34-46e7-9caa-d361facbb9cc");
pub const IID_IDirectManipulationCompositor: Guid =
    guid("537a0825-0387-4efa-b62f-71eb1f085a7e");
pub const IID_IDirectManipulationCompositor2: Guid =
    guid("d38c7822-f1cb-43cb-b4b9-ac0c767a412e");
pub const IID_IDirectManipulationViewport: Guid =
    guid("28b85a3d-60a0-48bd-9ba1-5ce8d9ea3a6d");
pub const IID_IDirectManipulationViewport2: Guid =
    guid("923ccaac-61e1-4385-b726-017af189882a");

pub const DIRECTMANIPULATION_BUILDING: u32 = 0;
pub const DIRECTMANIPULATION_ENABLED: u32 = 1;
pub const DIRECTMANIPULATION_DISABLED: u32 = 2;
pub const DIRECTMANIPULATION_RUNNING: u32 = 3;
pub const DIRECTMANIPULATION_INERTIA: u32 = 4;
pub const DIRECTMANIPULATION_READY: u32 = 5;
pub const DIRECTMANIPULATION_SUSPENDED: u32 = 6;

const IDENTITY_3X2: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
const _: () = assert!(std::mem::size_of::<RECT>() == 16);

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static NEXT_COOKIE: AtomicU32 = AtomicU32::new(1);
static FRAME_SEQ: AtomicU64 = AtomicU64::new(1);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (CLSID_DirectManipulationManager, "CLSID_DirectManipulationManager"),
            (CLSID_DirectManipulationSharedManager, "CLSID_DirectManipulationSharedManager"),
            (CLSID_DCompManipulationCompositor, "CLSID_DCompManipulationCompositor"),
            (IID_IDirectManipulationFrameInfoProvider, "IDirectManipulationFrameInfoProvider"),
            (IID_IDirectManipulationManager, "IDirectManipulationManager"),
            (IID_IDirectManipulationManager2, "IDirectManipulationManager2"),
            (IID_IDirectManipulationContent, "IDirectManipulationContent"),
            (IID_IDirectManipulationPrimaryContent, "IDirectManipulationPrimaryContent"),
            (IID_IDirectManipulationUpdateHandler, "IDirectManipulationUpdateHandler"),
            (IID_IDirectManipulationUpdateManager, "IDirectManipulationUpdateManager"),
            (IID_IDirectManipulationCompositor, "IDirectManipulationCompositor"),
            (IID_IDirectManipulationCompositor2, "IDirectManipulationCompositor2"),
            (IID_IDirectManipulationViewport, "IDirectManipulationViewport"),
            (IID_IDirectManipulationViewport2, "IDirectManipulationViewport2"),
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

unsafe fn read_matrix6(ptr: *const f32, count: u32) -> Result<[f32; 6], HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    if count != 6 {
        return Err(E_INVALIDARG);
    }
    let mut m = [0.0f32; 6];
    for (i, slot) in m.iter_mut().enumerate() {
        let v = std::ptr::read_unaligned(ptr.add(i));
        if !v.is_finite() {
            return Err(E_INVALIDARG);
        }
        *slot = v;
    }
    Ok(m)
}

unsafe fn write_matrix6(ptr: *mut f32, count: u32, m: &[f32; 6]) -> HRESULT {
    if ptr.is_null() {
        return E_POINTER;
    }
    if count != 6 {
        return E_INVALIDARG;
    }
    for (i, &v) in m.iter().enumerate() {
        std::ptr::write_unaligned(ptr.add(i), v);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectManipulationUpdateManager (6 slots)
// ---------------------------------------------------------------------------

struct UpdateManagerInner {
    _live: LiveGuard,
    callbacks: Mutex<HashMap<u32, (usize, Arc<ComPtr>)>>,
}

type PUpdateMgr = *mut ComObj<UpdateManagerInner>;

unsafe extern "win64" fn um_qi(this: PUpdateMgr, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectManipulationUpdateManager])
}

unsafe extern "win64" fn um_register_wait_handle_callback(
    this: PUpdateMgr,
    handle: usize,
    handler: *mut c_void,
    cookie_out: *mut u32,
) -> HRESULT {
    if this.is_null() || handle == 0 || handler.is_null() {
        return E_INVALIDARG;
    }
    if cookie_out.is_null() {
        return E_POINTER;
    }
    let Some(cp) = ComPtr::retain(handler) else {
        return E_INVALIDARG;
    };
    let cp = Arc::new(cp);
    let cookie = NEXT_COOKIE.fetch_add(1, Ordering::Relaxed);
    ComObj::inner(this)
        .callbacks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cookie, (handle, cp));
    std::ptr::write_unaligned(cookie_out, cookie);
    S_OK
}

unsafe extern "win64" fn um_unregister_wait_handle_callback(
    this: PUpdateMgr,
    cookie: u32,
) -> HRESULT {
    if this.is_null() || cookie == 0 {
        return E_INVALIDARG;
    }
    let removed = ComObj::inner(this)
        .callbacks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&cookie);
    // Drop Arc<ComPtr> outside Mutex lock.
    match removed {
        Some(entry) => {
            drop(entry);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn um_update(this: PUpdateMgr, _provider: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let handlers: Vec<Arc<ComPtr>> = {
        let map = ComObj::inner(this)
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.values().map(|(_, cp)| Arc::clone(cp)).collect()
    };
    for h in &handlers {
        if !h.as_ptr().is_null() {
            // IDirectManipulationUpdateHandler::Update is vtable slot 3.
            let _ = com_call_slot(h.as_ptr(), 3, 0, 0, 0);
        }
    }
    drop(handlers);
    S_OK
}

fn update_manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            um_qi as *const () as usize,
            com_add_ref::<UpdateManagerInner> as *const () as usize,
            com_release::<UpdateManagerInner> as *const () as usize,
            um_register_wait_handle_callback as *const () as usize,
            um_unregister_wait_handle_callback as *const () as usize,
            um_update as *const () as usize,
        ]
    })
}

fn create_update_manager() -> *mut c_void {
    ComObj::new(
        update_manager_vtbl(),
        UpdateManagerInner {
            _live: LiveGuard::new(),
            callbacks: Mutex::new(HashMap::new()),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// PrimaryContent (dual-interface: IDirectManipulationPrimaryContent + IDirectManipulationContent)
// ---------------------------------------------------------------------------

struct PrimaryContentState {
    content_rect: RECT,
    output_transform: [f32; 6],
    content_transform: [f32; 6],
    zoom_min: f32,
    zoom_max: f32,
    horiz_align: u32,
    vert_align: u32,
    snap_intervals: HashMap<u32, (f32, f32)>,
    snap_points: HashMap<u32, Vec<f32>>,
    snap_types: HashMap<u32, u32>,
    snap_coords: HashMap<u32, (u32, f32)>,
    tag: Option<(Option<ComPtr>, u32)>,
}

#[repr(C)]
struct PrimaryContentObj {
    primary_vtbl: *const usize,
    content_vtbl: *const usize,
    refs: AtomicU32,
    _live: LiveGuard,
    viewport_raw: AtomicUsize,
    state: Mutex<PrimaryContentState>,
}

impl PrimaryContentObj {
    unsafe fn from_content(iface: *mut c_void) -> *mut Self {
        let offset = std::mem::offset_of!(Self, content_vtbl);
        (iface as *mut u8).sub(offset) as *mut Self
    }
}

unsafe extern "win64" fn primary_qi(
    this: *mut PrimaryContentObj,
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
    if iid == IID_IUnknown || iid == IID_IDirectManipulationPrimaryContent {
        primary_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDirectManipulationContent {
        primary_add_ref(this);
        let ptr = std::ptr::addr_of_mut!((*this).content_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, ptr);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn primary_add_ref(this: *mut PrimaryContentObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn primary_release(this: *mut PrimaryContentObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        // Take tag out of Mutex before dropping so COM Release runs without holding lock.
        let tag = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).tag.take();
        drop(tag);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn primary_set_snap_interval_impl(
    this: *mut PrimaryContentObj,
    motion: u32,
    interval: f32,
    offset: f32,
) -> HRESULT {
    if this.is_null() || !interval.is_finite() || interval < 0.0 || !offset.is_finite() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snap_intervals
        .insert(motion, (interval, offset));
    S_OK
}
crate::win64_bridge!(fn primary_set_snap_interval_impl(*mut PrimaryContentObj, u32, f32, f32) -> HRESULT);

unsafe extern "win64" fn primary_set_snap_points(
    this: *mut PrimaryContentObj,
    motion: u32,
    points: *const f32,
    count: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if count > 0 && points.is_null() {
        return E_POINTER;
    }
    let mut pts = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let v = std::ptr::read_unaligned(points.add(i));
        if !v.is_finite() {
            return E_INVALIDARG;
        }
        pts.push(v);
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snap_points
        .insert(motion, pts);
    S_OK
}

unsafe extern "win64" fn primary_set_snap_type(
    this: *mut PrimaryContentObj,
    motion: u32,
    snap_type: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snap_types
        .insert(motion, snap_type);
    S_OK
}

unsafe extern "win64" fn primary_set_snap_coordinate_impl(
    this: *mut PrimaryContentObj,
    motion: u32,
    coordinate: u32,
    origin: f32,
) -> HRESULT {
    if this.is_null() || !origin.is_finite() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snap_coords
        .insert(motion, (coordinate, origin));
    S_OK
}
crate::win64_bridge!(fn primary_set_snap_coordinate_impl(*mut PrimaryContentObj, u32, u32, f32) -> HRESULT);

unsafe extern "win64" fn primary_set_zoom_boundaries_impl(
    this: *mut PrimaryContentObj,
    minimum: f32,
    maximum: f32,
) -> HRESULT {
    if this.is_null()
        || !minimum.is_finite()
        || !maximum.is_finite()
        || minimum <= 0.0
        || maximum < minimum
    {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.zoom_min = minimum;
    st.zoom_max = maximum;
    S_OK
}
crate::win64_bridge!(fn primary_set_zoom_boundaries_impl(*mut PrimaryContentObj, f32, f32) -> HRESULT);

unsafe extern "win64" fn primary_set_horizontal_alignment(
    this: *mut PrimaryContentObj,
    alignment: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).horiz_align = alignment;
    S_OK
}

unsafe extern "win64" fn primary_set_vertical_alignment(
    this: *mut PrimaryContentObj,
    alignment: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).vert_align = alignment;
    S_OK
}

unsafe extern "win64" fn primary_get_inertia_end_transform(
    this: *mut PrimaryContentObj,
    matrix: *mut f32,
    count: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let m = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_transform;
    write_matrix6(matrix, count, &m)
}

unsafe extern "win64" fn primary_get_center_point(
    this: *mut PrimaryContentObj,
    x: *mut f32,
    y: *mut f32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if x.is_null() || y.is_null() {
        return E_POINTER;
    }
    let r = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .content_rect;
    std::ptr::write_unaligned(x, (r.left + r.right) as f32 * 0.5);
    std::ptr::write_unaligned(y, (r.top + r.bottom) as f32 * 0.5);
    S_OK
}

unsafe extern "win64" fn content_qi(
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
    primary_qi(PrimaryContentObj::from_content(iface), riid, ppv)
}

unsafe extern "win64" fn content_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    primary_add_ref(PrimaryContentObj::from_content(iface))
}

unsafe extern "win64" fn content_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    primary_release(PrimaryContentObj::from_content(iface))
}

unsafe extern "win64" fn content_get_content_rect(iface: *mut c_void, size: *mut RECT) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    if size.is_null() {
        return E_POINTER;
    }
    let this = PrimaryContentObj::from_content(iface);
    let r = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .content_rect;
    std::ptr::write_unaligned(size, r);
    S_OK
}

unsafe extern "win64" fn content_set_content_rect(iface: *mut c_void, size: *const RECT) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    if size.is_null() {
        return E_POINTER;
    }
    let this = PrimaryContentObj::from_content(iface);
    let r = std::ptr::read_unaligned(size);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .content_rect = r;
    S_OK
}

unsafe extern "win64" fn content_get_viewport(
    iface: *mut c_void,
    riid: *const Guid,
    object: *mut *mut c_void,
) -> HRESULT {
    if object.is_null() {
        return E_POINTER;
    }
    write_null_out(object);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = PrimaryContentObj::from_content(iface);
    let vp = (*this).viewport_raw.load(Ordering::Acquire) as *mut c_void;
    if vp.is_null() {
        return E_FAIL;
    }
    com_call_qi(vp, riid, object)
}

unsafe extern "win64" fn content_get_tag(
    iface: *mut c_void,
    riid: *const Guid,
    object: *mut *mut c_void,
    id_out: *mut u32,
) -> HRESULT {
    if !object.is_null() {
        write_null_out(object);
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = PrimaryContentObj::from_content(iface);
    let (raw, id) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some((ref cp, id)) = st.tag else {
            return E_FAIL;
        };
        (cp.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null_mut()), id)
    };
    if !id_out.is_null() {
        std::ptr::write_unaligned(id_out, id);
    }
    if !object.is_null() {
        if raw.is_null() {
            return S_OK;
        }
        return com_call_qi(raw, riid, object);
    }
    S_OK
}

unsafe extern "win64" fn content_set_tag(
    iface: *mut c_void,
    object: *mut c_void,
    id: u32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = PrimaryContentObj::from_content(iface);
    let new_tag = ComPtr::retain(object);
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.tag.replace((new_tag, id))
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn content_get_output_transform(
    iface: *mut c_void,
    matrix: *mut f32,
    count: u32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = PrimaryContentObj::from_content(iface);
    let m = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_transform;
    write_matrix6(matrix, count, &m)
}

unsafe extern "win64" fn content_get_content_transform(
    iface: *mut c_void,
    matrix: *mut f32,
    count: u32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = PrimaryContentObj::from_content(iface);
    let m = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .content_transform;
    write_matrix6(matrix, count, &m)
}

unsafe extern "win64" fn content_sync_content_transform(
    iface: *mut c_void,
    matrix: *const f32,
    count: u32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let m = match read_matrix6(matrix, count) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    let this = PrimaryContentObj::from_content(iface);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.content_transform = m;
    st.output_transform = m;
    S_OK
}

fn primary_content_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            primary_qi as *const () as usize,
            primary_add_ref as *const () as usize,
            primary_release as *const () as usize,
            crate::bridge_entry!(primary_set_snap_interval_impl) as usize,
            primary_set_snap_points as *const () as usize,
            primary_set_snap_type as *const () as usize,
            crate::bridge_entry!(primary_set_snap_coordinate_impl) as usize,
            crate::bridge_entry!(primary_set_zoom_boundaries_impl) as usize,
            primary_set_horizontal_alignment as *const () as usize,
            primary_set_vertical_alignment as *const () as usize,
            primary_get_inertia_end_transform as *const () as usize,
            primary_get_center_point as *const () as usize,
        ]
    })
}

fn content_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            content_qi as *const () as usize,
            content_add_ref as *const () as usize,
            content_release as *const () as usize,
            content_get_content_rect as *const () as usize,
            content_set_content_rect as *const () as usize,
            content_get_viewport as *const () as usize,
            content_get_tag as *const () as usize,
            content_set_tag as *const () as usize,
            content_get_output_transform as *const () as usize,
            content_get_content_transform as *const () as usize,
            content_sync_content_transform as *const () as usize,
        ]
    })
}

fn create_primary_content(viewport_raw: usize) -> *mut PrimaryContentObj {
    Box::into_raw(Box::new(PrimaryContentObj {
        primary_vtbl: primary_content_vtbl(),
        content_vtbl: content_vtbl(),
        refs: AtomicU32::new(1),
        _live: LiveGuard::new(),
        viewport_raw: AtomicUsize::new(viewport_raw),
        state: Mutex::new(PrimaryContentState {
            content_rect: RECT::default(),
            output_transform: IDENTITY_3X2,
            content_transform: IDENTITY_3X2,
            zoom_min: 0.1,
            zoom_max: 10.0,
            horiz_align: 0,
            vert_align: 0,
            snap_intervals: HashMap::new(),
            snap_points: HashMap::new(),
            snap_types: HashMap::new(),
            snap_coords: HashMap::new(),
            tag: None,
        }),
    }))
}

// ---------------------------------------------------------------------------
// IDirectManipulationViewport2 (34 slots)
// ---------------------------------------------------------------------------

struct ViewportState {
    status: u32,
    rect: RECT,
    viewport_transform: [f32; 6],
    display_transform: [f32; 6],
    options: u32,
    configurations: HashSet<u32>,
    active_configuration: u32,
    manual_gesture: u32,
    chaining: u32,
    input_mode: u32,
    update_mode: u32,
    contacts: HashSet<u32>,
    tag: Option<(Option<ComPtr>, u32)>,
    event_handlers: HashMap<u32, (usize, Arc<ComPtr>)>,
    behaviors: HashMap<u32, ComPtr>,
    extra_contents: Vec<ComPtr>,
    primary: Option<ComPtr>,
}

struct ViewportInner {
    _live: LiveGuard,
    state: Mutex<ViewportState>,
}

type PViewport = *mut ComObj<ViewportInner>;

unsafe extern "win64" fn vp_qi(this: PViewport, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDirectManipulationViewport, IID_IDirectManipulationViewport2],
    )
}

unsafe extern "win64" fn vp_release(this: PViewport) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        // Extract owned COM references while locked, detach back-pointer, then drop outside lock.
        let (tag, handlers, behaviors, extra, primary) = {
            let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref prim) = st.primary {
                let p = prim.as_ptr() as *mut PrimaryContentObj;
                if !p.is_null() {
                    (*p).viewport_raw.store(0, Ordering::Release);
                }
            }
            (
                st.tag.take(),
                std::mem::take(&mut st.event_handlers),
                std::mem::take(&mut st.behaviors),
                std::mem::take(&mut st.extra_contents),
                st.primary.take(),
            )
        };
        drop(tag);
        drop(handlers);
        drop(behaviors);
        drop(extra);
        drop(primary);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe fn vp_transition_status(this: PViewport, new_status: u32) {
    let (prev, handlers) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.status;
        st.status = new_status;
        if prev == new_status {
            return;
        }
        let hs: Vec<Arc<ComPtr>> = st.event_handlers.values().map(|(_, cp)| Arc::clone(cp)).collect();
        (prev, hs)
    };
    // Invoke IDirectManipulationViewportEventHandler::OnViewportStatusChanged (slot 3) outside lock.
    for h in &handlers {
        if !h.as_ptr().is_null() {
            let _ = com_call_slot(h.as_ptr(), 3, this as u64, new_status as u64, prev as u64);
        }
    }
    drop(handlers);
}

unsafe extern "win64" fn vp_enable(this: PViewport) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    vp_transition_status(this, DIRECTMANIPULATION_READY);
    S_OK
}

unsafe extern "win64" fn vp_disable(this: PViewport) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    vp_transition_status(this, DIRECTMANIPULATION_DISABLED);
    S_OK
}

unsafe extern "win64" fn vp_set_contact(this: PViewport, id: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contacts
        .insert(id);
    S_OK
}

unsafe extern "win64" fn vp_release_contact(this: PViewport, id: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contacts
        .remove(&id);
    S_OK
}

unsafe extern "win64" fn vp_release_all_contacts(this: PViewport) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contacts
        .clear();
    S_OK
}

unsafe extern "win64" fn vp_get_status(this: PViewport, status: *mut u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if status.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status;
    std::ptr::write_unaligned(status, s);
    S_OK
}

unsafe extern "win64" fn vp_get_tag(
    this: PViewport,
    riid: *const Guid,
    object: *mut *mut c_void,
    id_out: *mut u32,
) -> HRESULT {
    if !object.is_null() {
        write_null_out(object);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (raw, id) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some((ref cp, id)) = st.tag else {
            return E_FAIL;
        };
        (cp.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null_mut()), id)
    };
    if !id_out.is_null() {
        std::ptr::write_unaligned(id_out, id);
    }
    if !object.is_null() && !raw.is_null() {
        return com_call_qi(raw, riid, object);
    }
    S_OK
}

unsafe extern "win64" fn vp_set_tag(this: PViewport, object: *mut c_void, id: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cp = ComPtr::retain(object);
    let old = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tag
        .replace((cp, id));
    drop(old);
    S_OK
}

unsafe extern "win64" fn vp_get_viewport_rect(this: PViewport, rect: *mut RECT) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if rect.is_null() {
        return E_POINTER;
    }
    let r = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rect;
    std::ptr::write_unaligned(rect, r);
    S_OK
}

unsafe extern "win64" fn vp_set_viewport_rect(this: PViewport, rect: *const RECT) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if rect.is_null() {
        return E_POINTER;
    }
    let r = std::ptr::read_unaligned(rect);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rect = r;
    S_OK
}

unsafe extern "win64" fn vp_zoom_to_rect_impl(
    this: PViewport,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    _animate: BOOL,
) -> HRESULT {
    if this.is_null()
        || !left.is_finite()
        || !top.is_finite()
        || !right.is_finite()
        || !bottom.is_finite()
        || right <= left
        || bottom <= top
    {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let vp_w = (st.rect.right - st.rect.left) as f32;
    let vp_h = (st.rect.bottom - st.rect.top) as f32;
    if vp_w > 0.0 && vp_h > 0.0 {
        let sx = vp_w / (right - left);
        let sy = vp_h / (bottom - top);
        let s = sx.min(sy);
        st.viewport_transform = [s, 0.0, 0.0, s, -left * s, -top * s];
    }
    S_OK
}
crate::win64_bridge!(fn vp_zoom_to_rect_impl(PViewport, f32, f32, f32, f32, BOOL) -> HRESULT);

unsafe extern "win64" fn vp_set_viewport_transform(
    this: PViewport,
    matrix: *const f32,
    count: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let m = match read_matrix6(matrix, count) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .viewport_transform = m;
    S_OK
}

unsafe extern "win64" fn vp_sync_display_transform(
    this: PViewport,
    matrix: *const f32,
    count: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let m = match read_matrix6(matrix, count) {
        Ok(m) => m,
        Err(hr) => return hr,
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .display_transform = m;
    S_OK
}

unsafe extern "win64" fn vp_get_primary_content(
    this: PViewport,
    riid: *const Guid,
    object: *mut *mut c_void,
) -> HRESULT {
    if object.is_null() {
        return E_POINTER;
    }
    write_null_out(object);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let raw_primary = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.primary.is_none() {
            let p = create_primary_content(this as usize) as *mut c_void;
            st.primary = ComPtr::from_raw(p);
        }
        st.primary.as_ref().unwrap().as_ptr()
    };
    // QI outside lock.
    com_call_qi(raw_primary, riid, object)
}

unsafe extern "win64" fn vp_add_content(this: PViewport, content: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(content) else {
        return E_INVALIDARG;
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extra_contents
        .push(cp);
    S_OK
}

unsafe extern "win64" fn vp_remove_content(this: PViewport, content: *mut c_void) -> HRESULT {
    if this.is_null() || content.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.extra_contents.iter().position(|c| c.as_ptr() == content) {
            Some(st.extra_contents.remove(idx))
        } else {
            None
        }
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn vp_set_viewport_options(this: PViewport, options: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .options = options;
    S_OK
}

unsafe extern "win64" fn vp_add_configuration(this: PViewport, configuration: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .configurations
        .insert(configuration);
    S_OK
}

unsafe extern "win64" fn vp_remove_configuration(this: PViewport, configuration: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .configurations
        .remove(&configuration);
    S_OK
}

unsafe extern "win64" fn vp_activate_configuration(this: PViewport, configuration: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.configurations.insert(configuration);
    st.active_configuration = configuration;
    S_OK
}

unsafe extern "win64" fn vp_set_manual_gesture(this: PViewport, configuration: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .manual_gesture = configuration;
    S_OK
}

unsafe extern "win64" fn vp_set_chaining(this: PViewport, enabled_types: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .chaining = enabled_types;
    S_OK
}

unsafe extern "win64" fn vp_add_event_handler(
    this: PViewport,
    window: usize,
    event_handler: *mut c_void,
    cookie_out: *mut u32,
) -> HRESULT {
    if this.is_null() || event_handler.is_null() {
        return E_INVALIDARG;
    }
    if cookie_out.is_null() {
        return E_POINTER;
    }
    let Some(cp) = ComPtr::retain(event_handler) else {
        return E_INVALIDARG;
    };
    let cp = Arc::new(cp);
    let cookie = NEXT_COOKIE.fetch_add(1, Ordering::Relaxed);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .event_handlers
        .insert(cookie, (window, cp));
    std::ptr::write_unaligned(cookie_out, cookie);
    S_OK
}

unsafe extern "win64" fn vp_remove_event_handler(this: PViewport, cookie: u32) -> HRESULT {
    if this.is_null() || cookie == 0 {
        return E_INVALIDARG;
    }
    let removed = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .event_handlers
        .remove(&cookie);
    match removed {
        Some(entry) => {
            drop(entry);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn vp_set_input_mode(this: PViewport, mode: u32) -> HRESULT {
    if this.is_null() || mode > 1 {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_mode = mode;
    S_OK
}

unsafe extern "win64" fn vp_set_update_mode(this: PViewport, mode: u32) -> HRESULT {
    if this.is_null() || mode > 1 {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update_mode = mode;
    S_OK
}

unsafe extern "win64" fn vp_stop(this: PViewport) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    vp_transition_status(this, DIRECTMANIPULATION_READY);
    S_OK
}

unsafe extern "win64" fn vp_abandon(this: PViewport) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    vp_transition_status(this, DIRECTMANIPULATION_DISABLED);
    let (handlers, behaviors, extra) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.contacts.clear();
        (
            std::mem::take(&mut st.event_handlers),
            std::mem::take(&mut st.behaviors),
            std::mem::take(&mut st.extra_contents),
        )
    };
    drop(handlers);
    drop(behaviors);
    drop(extra);
    S_OK
}

unsafe extern "win64" fn vp_add_behavior(
    this: PViewport,
    behavior: *mut c_void,
    cookie_out: *mut u32,
) -> HRESULT {
    if this.is_null() || behavior.is_null() {
        return E_INVALIDARG;
    }
    if cookie_out.is_null() {
        return E_POINTER;
    }
    let Some(cp) = ComPtr::retain(behavior) else {
        return E_INVALIDARG;
    };
    let cookie = NEXT_COOKIE.fetch_add(1, Ordering::Relaxed);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .behaviors
        .insert(cookie, cp);
    std::ptr::write_unaligned(cookie_out, cookie);
    S_OK
}

unsafe extern "win64" fn vp_remove_behavior(this: PViewport, cookie: u32) -> HRESULT {
    if this.is_null() || cookie == 0 {
        return E_INVALIDARG;
    }
    let removed = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .behaviors
        .remove(&cookie);
    match removed {
        Some(entry) => {
            drop(entry);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn vp_remove_all_behaviors(this: PViewport) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = std::mem::take(
        &mut ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .behaviors,
    );
    drop(removed);
    S_OK
}

fn viewport_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 34]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            vp_qi as *const () as usize,
            com_add_ref::<ViewportInner> as *const () as usize,
            vp_release as *const () as usize,
            vp_enable as *const () as usize,
            vp_disable as *const () as usize,
            vp_set_contact as *const () as usize,
            vp_release_contact as *const () as usize,
            vp_release_all_contacts as *const () as usize,
            vp_get_status as *const () as usize,
            vp_get_tag as *const () as usize,
            vp_set_tag as *const () as usize,
            vp_get_viewport_rect as *const () as usize,
            vp_set_viewport_rect as *const () as usize,
            crate::bridge_entry!(vp_zoom_to_rect_impl) as usize,
            vp_set_viewport_transform as *const () as usize,
            vp_sync_display_transform as *const () as usize,
            vp_get_primary_content as *const () as usize,
            vp_add_content as *const () as usize,
            vp_remove_content as *const () as usize,
            vp_set_viewport_options as *const () as usize,
            vp_add_configuration as *const () as usize,
            vp_remove_configuration as *const () as usize,
            vp_activate_configuration as *const () as usize,
            vp_set_manual_gesture as *const () as usize,
            vp_set_chaining as *const () as usize,
            vp_add_event_handler as *const () as usize,
            vp_remove_event_handler as *const () as usize,
            vp_set_input_mode as *const () as usize,
            vp_set_update_mode as *const () as usize,
            vp_stop as *const () as usize,
            vp_abandon as *const () as usize,
            vp_add_behavior as *const () as usize,
            vp_remove_behavior as *const () as usize,
            vp_remove_all_behaviors as *const () as usize,
        ]
    })
}

fn create_viewport() -> *mut c_void {
    ComObj::new(
        viewport_vtbl(),
        ViewportInner {
            _live: LiveGuard::new(),
            state: Mutex::new(ViewportState {
                status: DIRECTMANIPULATION_BUILDING,
                rect: RECT::default(),
                viewport_transform: IDENTITY_3X2,
                display_transform: IDENTITY_3X2,
                options: 0,
                configurations: HashSet::new(),
                active_configuration: 0,
                manual_gesture: 0,
                chaining: 0,
                input_mode: 0,
                update_mode: 0,
                contacts: HashSet::new(),
                tag: None,
                event_handlers: HashMap::new(),
                behaviors: HashMap::new(),
                extra_contents: Vec::new(),
                primary: None,
            }),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IDirectManipulationManager2 (11 slots)
// ---------------------------------------------------------------------------

struct ManagerState {
    update_manager: Option<ComPtr>,
    active_windows: HashSet<usize>,
    hit_test_targets: HashMap<usize, (usize, u32)>,
}

struct ManagerInner {
    _live: LiveGuard,
    state: Mutex<ManagerState>,
}

type PManager = *mut ComObj<ManagerInner>;

unsafe extern "win64" fn mgr_qi(this: PManager, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDirectManipulationManager, IID_IDirectManipulationManager2],
    )
}

unsafe extern "win64" fn mgr_release(this: PManager) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let um = (*this)
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update_manager
            .take();
        drop(um);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mgr_activate(this: PManager, window: usize) -> HRESULT {
    if this.is_null() || window == 0 {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active_windows
        .insert(window);
    S_OK
}

unsafe extern "win64" fn mgr_deactivate(this: PManager, window: usize) -> HRESULT {
    if this.is_null() || window == 0 {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active_windows
        .remove(&window);
    S_OK
}

unsafe extern "win64" fn mgr_register_hit_test_target(
    this: PManager,
    window: usize,
    hittest: usize,
    hit_type: u32,
) -> HRESULT {
    if this.is_null() || window == 0 {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hit_test_targets
        .insert(window, (hittest, hit_type));
    S_OK
}

unsafe extern "win64" fn mgr_process_input(
    this: PManager,
    msg: *const c_void,
    handled: *mut BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if msg.is_null() || handled.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(handled, FALSE);
    S_OK
}

unsafe extern "win64" fn mgr_get_update_manager(
    this: PManager,
    riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    write_null_out(obj);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid != IID_IUnknown && iid != IID_IDirectManipulationUpdateManager {
        return E_NOINTERFACE;
    }
    let raw_um = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.update_manager.is_none() {
            st.update_manager = ComPtr::from_raw(create_update_manager());
        }
        st.update_manager.as_ref().unwrap().as_ptr()
    };
    com_call_add_ref(raw_um);
    std::ptr::write_unaligned(obj, raw_um);
    S_OK
}

unsafe extern "win64" fn mgr_create_viewport(
    this: PManager,
    _frame: *mut c_void,
    _window: usize,
    riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    write_null_out(obj);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid != IID_IUnknown
        && iid != IID_IDirectManipulationViewport
        && iid != IID_IDirectManipulationViewport2
    {
        return E_NOINTERFACE;
    }
    std::ptr::write_unaligned(obj, create_viewport());
    S_OK
}

unsafe extern "win64" fn mgr_create_content(
    this: PManager,
    _frame: *mut c_void,
    _clsid: *const Guid,
    _riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if !obj.is_null() {
        write_null_out(obj);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mgr_create_behavior(
    this: PManager,
    _clsid: *const Guid,
    _riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if !obj.is_null() {
        write_null_out(obj);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

fn manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mgr_qi as *const () as usize,
            com_add_ref::<ManagerInner> as *const () as usize,
            mgr_release as *const () as usize,
            mgr_activate as *const () as usize,
            mgr_deactivate as *const () as usize,
            mgr_register_hit_test_target as *const () as usize,
            mgr_process_input as *const () as usize,
            mgr_get_update_manager as *const () as usize,
            mgr_create_viewport as *const () as usize,
            mgr_create_content as *const () as usize,
            mgr_create_behavior as *const () as usize,
        ]
    })
}

fn create_manager() -> *mut c_void {
    ComObj::new(
        manager_vtbl(),
        ManagerInner {
            _live: LiveGuard::new(),
            state: Mutex::new(ManagerState {
                update_manager: None,
                active_windows: HashSet::new(),
                hit_test_targets: HashMap::new(),
            }),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// DCompManipulationCompositor (dual-interface: Compositor2 + FrameInfoProvider)
// ---------------------------------------------------------------------------

struct CompositorState {
    update_manager: Option<ComPtr>,
    contents: Vec<ComPtr>,
}

#[repr(C)]
struct CompositorObj {
    compositor_vtbl: *const usize,
    provider_vtbl: *const usize,
    refs: AtomicU32,
    _live: LiveGuard,
    state: Mutex<CompositorState>,
}

impl CompositorObj {
    unsafe fn from_provider(iface: *mut c_void) -> *mut Self {
        let offset = std::mem::offset_of!(Self, provider_vtbl);
        (iface as *mut u8).sub(offset) as *mut Self
    }
}

unsafe extern "win64" fn comp_qi(
    this: *mut CompositorObj,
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
        || iid == IID_IDirectManipulationCompositor
        || iid == IID_IDirectManipulationCompositor2
    {
        comp_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDirectManipulationFrameInfoProvider {
        comp_add_ref(this);
        let ptr = std::ptr::addr_of_mut!((*this).provider_vtbl) as *mut c_void;
        std::ptr::write_unaligned(ppv, ptr);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn comp_add_ref(this: *mut CompositorObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn comp_release(this: *mut CompositorObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (um, contents) = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            (st.update_manager.take(), std::mem::take(&mut st.contents))
        };
        drop(um);
        drop(contents);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn comp_add_content(
    this: *mut CompositorObj,
    content: *mut c_void,
    _device: *mut c_void,
    _parent: *mut c_void,
    _child: *mut c_void,
) -> HRESULT {
    if this.is_null() || content.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(content) else {
        return E_INVALIDARG;
    };
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contents
        .push(cp);
    S_OK
}

unsafe extern "win64" fn comp_remove_content(
    this: *mut CompositorObj,
    content: *mut c_void,
) -> HRESULT {
    if this.is_null() || content.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.contents.iter().position(|c| c.as_ptr() == content) {
            Some(st.contents.remove(idx))
        } else {
            None
        }
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn comp_set_update_manager(
    this: *mut CompositorObj,
    manager: *mut c_void,
) -> HRESULT {
    if this.is_null() || manager.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(manager) else {
        return E_INVALIDARG;
    };
    let old = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .update_manager
        .replace(cp);
    drop(old);
    S_OK
}

unsafe extern "win64" fn comp_flush(this: *mut CompositorObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn comp_add_content_cross_process(
    this: *mut CompositorObj,
    content: *mut c_void,
    device: *mut c_void,
    parent: *mut c_void,
    child: *mut c_void,
) -> HRESULT {
    comp_add_content(this, content, device, parent, child)
}

unsafe extern "win64" fn prov_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    comp_qi(CompositorObj::from_provider(iface), riid, ppv)
}

unsafe extern "win64" fn prov_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    comp_add_ref(CompositorObj::from_provider(iface))
}

unsafe extern "win64" fn prov_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    comp_release(CompositorObj::from_provider(iface))
}

unsafe extern "win64" fn prov_get_next_frame_info(
    iface: *mut c_void,
    time: *mut u64,
    process: *mut u64,
    composition: *mut u64,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let seq = FRAME_SEQ.fetch_add(1, Ordering::Relaxed);
    let t = seq.saturating_mul(16_666_667); // 60 Hz frame pacing in ns
    if !time.is_null() {
        std::ptr::write_unaligned(time, t);
    }
    if !process.is_null() {
        std::ptr::write_unaligned(process, t + 4_000_000);
    }
    if !composition.is_null() {
        std::ptr::write_unaligned(composition, t + 8_000_000);
    }
    S_OK
}

fn compositor_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            comp_qi as *const () as usize,
            comp_add_ref as *const () as usize,
            comp_release as *const () as usize,
            comp_add_content as *const () as usize,
            comp_remove_content as *const () as usize,
            comp_set_update_manager as *const () as usize,
            comp_flush as *const () as usize,
            comp_add_content_cross_process as *const () as usize,
        ]
    })
}

fn provider_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            prov_qi as *const () as usize,
            prov_add_ref as *const () as usize,
            prov_release as *const () as usize,
            prov_get_next_frame_info as *const () as usize,
        ]
    })
}

fn create_compositor() -> *mut c_void {
    Box::into_raw(Box::new(CompositorObj {
        compositor_vtbl: compositor_vtbl(),
        provider_vtbl: provider_vtbl(),
        refs: AtomicU32::new(1),
        _live: LiveGuard::new(),
        state: Mutex::new(CompositorState {
            update_manager: None,
            contents: Vec::new(),
        }),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    Manager,
    Compositor,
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
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj = match ComObj::inner(this).kind {
        FactoryKind::Manager => create_manager(),
        FactoryKind::Compositor => create_compositor(),
    };
    let hr = com_call_qi(obj, riid, ppv);
    com_call_release(obj);
    hr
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
// DLL Exports (directmanipulation.dll)
// ---------------------------------------------------------------------------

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
    let kind = if clsid == CLSID_DirectManipulationManager
        || clsid == CLSID_DirectManipulationSharedManager
    {
        FactoryKind::Manager
    } else if clsid == CLSID_DCompManipulationCompositor {
        FactoryKind::Compositor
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

pub unsafe extern "win64" fn DllGetActivationFactory(
    _activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn InitializeDManipHook(_a: usize, _b: usize) -> BOOL {
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_viewport_primary_content_and_compositor_flow() {
        unsafe {
            assert_eq!(DllGetClassObject(std::ptr::null(), &IID_IClassFactory, std::ptr::null_mut()), E_POINTER);
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&IID_IUnknown, &IID_IClassFactory, &mut fac),
                CLASS_E_CLASSNOTAVAILABLE
            );

            // Create DirectManipulationManager2 via class factory.
            assert_eq!(
                DllGetClassObject(&CLSID_DirectManipulationManager, &IID_IClassFactory, &mut fac),
                S_OK
            );
            let mut mgr: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(
                fac,
                3, // IClassFactory::CreateInstance
                0,
                &IID_IDirectManipulationManager2 as *const Guid as u64,
                &mut mgr as *mut *mut c_void as u64,
            );
            assert_eq!(hr, S_OK);
            assert!(!mgr.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // GetUpdateManager (slot 7) returns the same cached update manager instance.
            let mut um1: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    mgr,
                    7,
                    &IID_IDirectManipulationUpdateManager as *const Guid as u64,
                    &mut um1 as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let mut um2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    mgr,
                    7,
                    &IID_IDirectManipulationUpdateManager as *const Guid as u64,
                    &mut um2 as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(um1, um2);

            // CreateViewport (slot 8, 4 args beyond `this`).
            let mut vp: *mut c_void = std::ptr::null_mut();
            let vtbl = std::ptr::read_unaligned(mgr as *const *const usize);
            let create_vp_fn = std::ptr::read_unaligned(vtbl.add(8));
            assert_eq!(
                crate::call_guest8(
                    create_vp_fn,
                    mgr as u64,
                    0,
                    0x1234,
                    &IID_IDirectManipulationViewport2 as *const Guid as u64,
                    &mut vp as *mut *mut c_void as u64,
                    0,
                    0,
                    0,
                ) as HRESULT,
                S_OK
            );
            assert!(!vp.is_null());

            // Enable/Disable + rect round-trip on viewport.
            let mut status = 99u32;
            assert_eq!(com_call_slot(vp, 8, &mut status as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!(status, DIRECTMANIPULATION_BUILDING);
            assert_eq!(com_call_slot(vp, 3, 0, 0, 0), S_OK); // Enable
            assert_eq!(com_call_slot(vp, 8, &mut status as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!(status, DIRECTMANIPULATION_READY);

            let r_in = RECT { left: 0, top: 0, right: 800, bottom: 600 };
            assert_eq!(com_call_slot(vp, 12, &r_in as *const RECT as u64, 0, 0), S_OK);
            let mut r_out = RECT::default();
            assert_eq!(com_call_slot(vp, 11, &mut r_out as *mut RECT as u64, 0, 0), S_OK);
            assert_eq!(r_out, r_in);

            // GetPrimaryContent (slot 16) + dual-interface QI to IDirectManipulationContent.
            let mut prim: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    vp,
                    16,
                    &IID_IDirectManipulationPrimaryContent as *const Guid as u64,
                    &mut prim as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            let mut content: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(prim, &IID_IDirectManipulationContent, &mut content), S_OK);
            assert_ne!(content, prim);

            // SetContentRect / GetContentRect + SyncContentTransform / GetOutputTransform.
            let cr = RECT { left: 10, top: 20, right: 410, bottom: 320 };
            assert_eq!(com_call_slot(content, 4, &cr as *const RECT as u64, 0, 0), S_OK);
            let mut cr_out = RECT::default();
            assert_eq!(com_call_slot(content, 3, &mut cr_out as *mut RECT as u64, 0, 0), S_OK);
            assert_eq!(cr_out, cr);

            let m_in = [2.0f32, 0.0, 0.0, 2.0, 10.0, -5.0];
            assert_eq!(com_call_slot(content, 10, m_in.as_ptr() as u64, 6, 0), S_OK);
            let mut m_out = [0.0f32; 6];
            assert_eq!(com_call_slot(content, 8, m_out.as_mut_ptr() as u64, 6, 0), S_OK);
            assert_eq!(m_out, m_in);

            // Float bridge method test directly via impl.
            assert_eq!(primary_set_zoom_boundaries_impl(prim as *mut PrimaryContentObj, 0.5, 4.0), S_OK);
            assert_eq!(primary_set_zoom_boundaries_impl(prim as *mut PrimaryContentObj, 5.0, 2.0), E_INVALIDARG);

            // Compositor + FrameInfoProvider.
            let mut cfac: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DCompManipulationCompositor, &IID_IClassFactory, &mut cfac),
                S_OK
            );
            let mut comp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cfac,
                    3,
                    0,
                    &IID_IDirectManipulationCompositor2 as *const Guid as u64,
                    &mut comp as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(comp, 5, um1 as u64, 0, 0), S_OK); // SetUpdateManager
            let mut prov: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(comp, &IID_IDirectManipulationFrameInfoProvider, &mut prov), S_OK);
            let (mut t, mut p, mut c) = (0u64, 0u64, 0u64);
            assert_eq!(
                com_call_slot(
                    prov,
                    3,
                    &mut t as *mut u64 as u64,
                    &mut p as *mut u64 as u64,
                    &mut c as *mut u64 as u64,
                ),
                S_OK
            );
            assert!(t > 0 && p > t && c > p);

            // Clean release of every object.
            com_call_release(prov);
            com_call_release(comp);
            com_call_release(cfac);
            com_call_release(content);
            com_call_release(prim);
            com_call_release(vp);
            com_call_release(um2);
            com_call_release(um1);
            com_call_release(mgr);
            com_call_release(fac);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_directmanipulation_table() {
        for name in [
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllRegisterServer",
            "DllUnregisterServer",
            "InitializeDManipHook",
        ] {
            assert!(
                crate::lookup("directmanipulation.dll", name).is_some(),
                "missing directmanipulation.dll export {name}"
            );
        }
    }
}
