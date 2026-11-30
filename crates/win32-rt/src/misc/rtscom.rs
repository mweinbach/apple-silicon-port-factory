// Ported from Wine 11.23 dlls/rtscom/ and include/rtscom.idl (LGPL-2.1-or-later)
//
// Tablet PC RealTimeStylus COM server (`rtscom.dll`): implements
// `CLSID_RealTimeStylus` (`IRealTimeStylus`) with sync/async plugin management,
// window/input-rect configuration, custom stylus queues, and packet description
// queries.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};

use crate::com::{Guid, IID_IClassFactory, IID_IUnknown};
use crate::misc::ole32;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT,
    S_FALSE, S_OK, TRUE,
};
use crate::Export;

pub static EXTRA_EXPORTS: &[Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub const CLSID_REAL_TIME_STYLUS: Guid = Guid::new(
    0xe26b_366d,
    0xf998,
    0x43ce,
    [0x83, 0x6f, 0xcb, 0x6d, 0x90, 0x44, 0x32, 0xb0],
);
pub const IID_IREAL_TIME_STYLUS: Guid = Guid::new(
    0xa8bb_5d22,
    0x3144,
    0x4a7b,
    [0x93, 0xcd, 0xf3, 0x4a, 0x16, 0xbe, 0x51, 0x3a],
);
pub const IID_ISTYLUS_PLUGIN: Guid = Guid::new(
    0xa814_36d8,
    0x4757,
    0x4fd1,
    [0xa1, 0x85, 0x13, 0x3f, 0x97, 0xc6, 0xc5, 0x45],
);
pub const IID_ISTYLUS_SYNC_PLUGIN: Guid = Guid::new(
    0xa157_b174,
    0x482f,
    0x4d71,
    [0xa3, 0xf6, 0x3a, 0x41, 0xdd, 0xd1, 0x1b, 0xe9],
);
pub const IID_ISTYLUS_ASYNC_PLUGIN: Guid = Guid::new(
    0xa7cc_a85a,
    0x31bc,
    0x4cd2,
    [0xaa, 0xdc, 0x32, 0x89, 0xa3, 0xaf, 0x11, 0xc8],
);

// Standard Tablet PC packet property GUIDs
pub const GUID_PACKETPROPERTY_X: Guid = Guid::new(
    0x598a_6a8f,
    0x52c0,
    0x4ba0,
    [0x93, 0xaf, 0xaf, 0x35, 0x74, 0x11, 0xa5, 0x61],
);
pub const GUID_PACKETPROPERTY_Y: Guid = Guid::new(
    0xb53f_9f75,
    0x04e0,
    0x4498,
    [0xa7, 0xee, 0xc3, 0x0d, 0xbb, 0x5a, 0x90, 0x11],
);
pub const GUID_PACKETPROPERTY_NORMAL_PRESSURE: Guid = Guid::new(
    0x7307_502d,
    0xf9f4,
    0x4e18,
    [0xb3, 0xf2, 0x2c, 0x30, 0x16, 0x39, 0x01, 0x55],
);

const PROPERTY_UNITS_DEFAULT: u32 = 0;
const PROPERTY_UNITS_CENTIMETERS: u32 = 2;

const STYLUS_QUEUE_SYNC: u32 = 1;
const STYLUS_QUEUE_ASYNC_IMMEDIATE: u32 = 2;
const STYLUS_QUEUE_ASYNC: u32 = 3;

const VIRTUAL_TABLET_CONTEXT_ID: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PROPERTY_METRICS {
    pub n_logical_min: i32,
    pub n_logical_max: i32,
    pub units: u32,
    pub f_resolution: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PACKET_PROPERTY {
    pub guid: Guid,
    pub property_metrics: PROPERTY_METRICS,
}

static LIVE_OBJECTS: AtomicUsize = AtomicUsize::new(0);
static SERVER_LOCKS: AtomicUsize = AtomicUsize::new(0);

#[inline]
unsafe fn write_null_out<T>(ppv: *mut *mut T) {
    if !ppv.is_null() {
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    }
}

#[repr(transparent)]
struct SyncVtable<const N: usize>([*const c_void; N]);
unsafe impl<const N: usize> Sync for SyncVtable<N> {}

fn register_vtable_once<const N: usize>(once: &Once, vtable: &'static SyncVtable<N>) {
    once.call_once(|| {
        for &slot in &vtable.0 {
            if !slot.is_null() {
                crate::register_native_va(slot as u64, slot as usize);
            }
        }
    });
}

unsafe fn com_call_add_ref(unk: *mut c_void) {
    if unk.is_null() {
        return;
    }
    let vtbl = std::ptr::read_unaligned(unk as *const *const usize);
    if vtbl.is_null() {
        return;
    }
    let fn_addr = std::ptr::read_unaligned(vtbl.add(1));
    if fn_addr != 0 {
        let _ = crate::call_guest8(fn_addr, unk as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn com_call_release(unk: *mut c_void) {
    if unk.is_null() {
        return;
    }
    let vtbl = std::ptr::read_unaligned(unk as *const *const usize);
    if vtbl.is_null() {
        return;
    }
    let fn_addr = std::ptr::read_unaligned(vtbl.add(2));
    if fn_addr != 0 {
        let _ = crate::call_guest8(fn_addr, unk as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Owned reference to an external COM interface pointer. Always construct and
/// drop outside any `Mutex` guard so COM `AddRef`/`Release` never runs under a lock.
struct RetainedCom(usize);

impl RetainedCom {
    unsafe fn retain(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            return None;
        }
        com_call_add_ref(ptr);
        Some(Arc::new(Self(ptr as usize)))
    }

    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                com_call_release(self.0 as *mut c_void);
            }
        }
    }
}

struct CustomStylusItem {
    _queue: u32,
    _guid: Guid,
    _data: Vec<u8>,
}

struct RtsState {
    enabled: bool,
    hwnd: usize,
    input_rect: RECT,
    sync_plugins: Vec<Arc<RetainedCom>>,
    async_plugins: Vec<Arc<RetainedCom>>,
    child_rts: Option<Arc<RetainedCom>>,
    all_tablets_mode: bool,
    use_mouse_for_input: bool,
    single_tablet: Option<Arc<RetainedCom>>,
    custom_queue: Vec<CustomStylusItem>,
    desired_packet_props: Vec<Guid>,
}

impl RtsState {
    fn new() -> Self {
        Self {
            enabled: false,
            hwnd: 0,
            input_rect: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            sync_plugins: Vec::new(),
            async_plugins: Vec::new(),
            child_rts: None,
            all_tablets_mode: true,
            use_mouse_for_input: false,
            single_tablet: None,
            custom_queue: Vec::new(),
            desired_packet_props: vec![
                GUID_PACKETPROPERTY_X,
                GUID_PACKETPROPERTY_Y,
                GUID_PACKETPROPERTY_NORMAL_PRESSURE,
            ],
        }
    }
}

#[repr(C)]
struct RealTimeStylusObj {
    vtable: *const SyncVtable<34>,
    refs: AtomicU32,
    state: Mutex<RtsState>,
}

static RTS_VT: SyncVtable<34> = SyncVtable([
    rts_qi as *const c_void,
    rts_add_ref as *const c_void,
    rts_release as *const c_void,
    rts_get_enabled as *const c_void,
    rts_put_enabled as *const c_void,
    rts_get_hwnd as *const c_void,
    rts_put_hwnd as *const c_void,
    rts_get_window_input_rect as *const c_void,
    rts_put_window_input_rect as *const c_void,
    rts_add_sync_plugin as *const c_void,
    rts_remove_sync_plugin as *const c_void,
    rts_remove_all_sync_plugins as *const c_void,
    rts_get_sync_plugin as *const c_void,
    rts_get_sync_plugin_count as *const c_void,
    rts_add_async_plugin as *const c_void,
    rts_remove_async_plugin as *const c_void,
    rts_remove_all_async_plugins as *const c_void,
    rts_get_async_plugin as *const c_void,
    rts_get_async_plugin_count as *const c_void,
    rts_get_child_rts as *const c_void,
    rts_putref_child_rts as *const c_void,
    rts_add_custom_data as *const c_void,
    rts_clear_queues as *const c_void,
    rts_set_all_tablets_mode as *const c_void,
    rts_set_single_tablet_mode as *const c_void,
    rts_get_tablet as *const c_void,
    rts_get_tcid_from_tablet as *const c_void,
    rts_get_tablet_from_tcid as *const c_void,
    rts_get_all_tcids as *const c_void,
    rts_get_styluses as *const c_void,
    rts_get_stylus_for_id as *const c_void,
    rts_set_desired_packet_desc as *const c_void,
    rts_get_desired_packet_desc as *const c_void,
    rts_get_packet_desc_data as *const c_void,
]);
static RTS_ONCE: Once = Once::new();

fn create_real_time_stylus() -> *mut RealTimeStylusObj {
    register_vtable_once(&RTS_ONCE, &RTS_VT);
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    Box::into_raw(Box::new(RealTimeStylusObj {
        vtable: &RTS_VT,
        refs: AtomicU32::new(1),
        state: Mutex::new(RtsState::new()),
    }))
}

unsafe extern "win64" fn rts_qi(
    this: *mut RealTimeStylusObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = std::ptr::read_unaligned(riid);
    if iid == IID_IUnknown || iid == IID_IREAL_TIME_STYLUS {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn rts_add_ref(this: *mut RealTimeStylusObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn rts_release(this: *mut RealTimeStylusObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let (syncs, asyncs, child, tablet) = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::take(&mut st.sync_plugins),
                std::mem::take(&mut st.async_plugins),
                st.child_rts.take(),
                st.single_tablet.take(),
            )
        };
        drop(syncs);
        drop(asyncs);
        drop(child);
        drop(tablet);
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn rts_get_enabled(
    this: *mut RealTimeStylusObj,
    pf_enable: *mut BOOL,
) -> HRESULT {
    if pf_enable.is_null() {
        return E_POINTER;
    }
    let en = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled;
    std::ptr::write_unaligned(pf_enable, if en { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn rts_put_enabled(this: *mut RealTimeStylusObj, f_enable: BOOL) -> HRESULT {
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.enabled = f_enable != FALSE;
    S_OK
}

unsafe extern "win64" fn rts_get_hwnd(
    this: *mut RealTimeStylusObj,
    phwnd: *mut usize,
) -> HRESULT {
    if phwnd.is_null() {
        return E_POINTER;
    }
    let h = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).hwnd;
    std::ptr::write_unaligned(phwnd, h);
    S_OK
}

unsafe extern "win64" fn rts_put_hwnd(this: *mut RealTimeStylusObj, hwnd: usize) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).hwnd = hwnd;
    S_OK
}

unsafe extern "win64" fn rts_get_window_input_rect(
    this: *mut RealTimeStylusObj,
    prc: *mut RECT,
) -> HRESULT {
    if prc.is_null() {
        return E_POINTER;
    }
    let rc = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_rect;
    std::ptr::write_unaligned(prc, rc);
    S_OK
}

unsafe extern "win64" fn rts_put_window_input_rect(
    this: *mut RealTimeStylusObj,
    prc: *const RECT,
) -> HRESULT {
    if prc.is_null() {
        return E_INVALIDARG;
    }
    let rc = std::ptr::read_unaligned(prc);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .input_rect = rc;
    S_OK
}

unsafe extern "win64" fn rts_add_sync_plugin(
    this: *mut RealTimeStylusObj,
    index: u32,
    plugin: *mut c_void,
) -> HRESULT {
    let Some(retained) = RetainedCom::retain(plugin) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let idx = index as usize;
    if idx > st.sync_plugins.len() {
        drop(st);
        drop(retained);
        return E_INVALIDARG;
    }
    st.sync_plugins.insert(idx, retained);
    S_OK
}

unsafe extern "win64" fn rts_remove_sync_plugin(
    this: *mut RealTimeStylusObj,
    index: u32,
    ppi_plugin: *mut *mut c_void,
) -> HRESULT {
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = index as usize;
        if idx >= st.sync_plugins.len() {
            return E_INVALIDARG;
        }
        st.sync_plugins.remove(idx)
    };
    if !ppi_plugin.is_null() {
        let p = removed.ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(ppi_plugin, p);
    }
    drop(removed);
    S_OK
}

unsafe extern "win64" fn rts_remove_all_sync_plugins(this: *mut RealTimeStylusObj) -> HRESULT {
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut st.sync_plugins)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn rts_get_sync_plugin(
    this: *mut RealTimeStylusObj,
    index: u32,
    ppi_plugin: *mut *mut c_void,
) -> HRESULT {
    if ppi_plugin.is_null() {
        return E_POINTER;
    }
    write_null_out(ppi_plugin);
    let item = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.sync_plugins.get(index as usize).cloned()
    };
    let Some(item) = item else {
        return E_INVALIDARG;
    };
    let p = item.ptr();
    com_call_add_ref(p);
    std::ptr::write_unaligned(ppi_plugin, p);
    S_OK
}

unsafe extern "win64" fn rts_get_sync_plugin_count(
    this: *mut RealTimeStylusObj,
    pc_plugins: *mut u32,
) -> HRESULT {
    if pc_plugins.is_null() {
        return E_POINTER;
    }
    let n = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sync_plugins
        .len() as u32;
    std::ptr::write_unaligned(pc_plugins, n);
    S_OK
}

unsafe extern "win64" fn rts_add_async_plugin(
    this: *mut RealTimeStylusObj,
    index: u32,
    plugin: *mut c_void,
) -> HRESULT {
    let Some(retained) = RetainedCom::retain(plugin) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let idx = index as usize;
    if idx > st.async_plugins.len() {
        drop(st);
        drop(retained);
        return E_INVALIDARG;
    }
    st.async_plugins.insert(idx, retained);
    S_OK
}

unsafe extern "win64" fn rts_remove_async_plugin(
    this: *mut RealTimeStylusObj,
    index: u32,
    ppi_plugin: *mut *mut c_void,
) -> HRESULT {
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let idx = index as usize;
        if idx >= st.async_plugins.len() {
            return E_INVALIDARG;
        }
        st.async_plugins.remove(idx)
    };
    if !ppi_plugin.is_null() {
        let p = removed.ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(ppi_plugin, p);
    }
    drop(removed);
    S_OK
}

unsafe extern "win64" fn rts_remove_all_async_plugins(this: *mut RealTimeStylusObj) -> HRESULT {
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut st.async_plugins)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn rts_get_async_plugin(
    this: *mut RealTimeStylusObj,
    index: u32,
    ppi_plugin: *mut *mut c_void,
) -> HRESULT {
    if ppi_plugin.is_null() {
        return E_POINTER;
    }
    write_null_out(ppi_plugin);
    let item = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.async_plugins.get(index as usize).cloned()
    };
    let Some(item) = item else {
        return E_INVALIDARG;
    };
    let p = item.ptr();
    com_call_add_ref(p);
    std::ptr::write_unaligned(ppi_plugin, p);
    S_OK
}

unsafe extern "win64" fn rts_get_async_plugin_count(
    this: *mut RealTimeStylusObj,
    pc_plugins: *mut u32,
) -> HRESULT {
    if pc_plugins.is_null() {
        return E_POINTER;
    }
    let n = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .async_plugins
        .len() as u32;
    std::ptr::write_unaligned(pc_plugins, n);
    S_OK
}

unsafe extern "win64" fn rts_get_child_rts(
    this: *mut RealTimeStylusObj,
    ppi_rts: *mut *mut c_void,
) -> HRESULT {
    if ppi_rts.is_null() {
        return E_POINTER;
    }
    write_null_out(ppi_rts);
    let child = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.child_rts.clone()
    };
    if let Some(c) = child {
        let p = c.ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(ppi_rts, p);
    }
    S_OK
}

unsafe extern "win64" fn rts_putref_child_rts(
    this: *mut RealTimeStylusObj,
    pi_rts: *mut c_void,
) -> HRESULT {
    let retained = RetainedCom::retain(pi_rts);
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.child_rts, retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn rts_add_custom_data(
    this: *mut RealTimeStylusObj,
    sq: u32,
    p_guid_id: *const Guid,
    cb_data: u32,
    pb_data: *const u8,
) -> HRESULT {
    if p_guid_id.is_null() || (cb_data > 0 && pb_data.is_null()) || cb_data > 0x7fff {
        return E_INVALIDARG;
    }
    if sq != STYLUS_QUEUE_SYNC && sq != STYLUS_QUEUE_ASYNC_IMMEDIATE && sq != STYLUS_QUEUE_ASYNC {
        return E_INVALIDARG;
    }
    let guid = std::ptr::read_unaligned(p_guid_id);
    let mut data = vec![0u8; cb_data as usize];
    if cb_data > 0 {
        std::ptr::copy_nonoverlapping(pb_data, data.as_mut_ptr(), cb_data as usize);
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.custom_queue.push(CustomStylusItem {
        _queue: sq,
        _guid: guid,
        _data: data,
    });
    S_OK
}

unsafe extern "win64" fn rts_clear_queues(this: *mut RealTimeStylusObj) -> HRESULT {
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .custom_queue
        .clear();
    S_OK
}

unsafe extern "win64" fn rts_set_all_tablets_mode(
    this: *mut RealTimeStylusObj,
    f_use_mouse_for_input: BOOL,
) -> HRESULT {
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.all_tablets_mode = true;
        st.use_mouse_for_input = f_use_mouse_for_input != FALSE;
        st.single_tablet.take()
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn rts_set_single_tablet_mode(
    this: *mut RealTimeStylusObj,
    pi_tablet: *mut c_void,
) -> HRESULT {
    let Some(retained) = RetainedCom::retain(pi_tablet) else {
        return E_INVALIDARG;
    };
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.all_tablets_mode = false;
        std::mem::replace(&mut st.single_tablet, Some(retained))
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn rts_get_tablet(
    this: *mut RealTimeStylusObj,
    ppi_tablet: *mut *mut c_void,
) -> HRESULT {
    if ppi_tablet.is_null() {
        return E_POINTER;
    }
    write_null_out(ppi_tablet);
    let tablet = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.single_tablet.clone()
    };
    let Some(t) = tablet else {
        return E_INVALIDARG;
    };
    let p = t.ptr();
    com_call_add_ref(p);
    std::ptr::write_unaligned(ppi_tablet, p);
    S_OK
}

unsafe extern "win64" fn rts_get_tcid_from_tablet(
    _this: *mut RealTimeStylusObj,
    pi_tablet: *mut c_void,
    ptcid: *mut u32,
) -> HRESULT {
    if ptcid.is_null() {
        return E_POINTER;
    }
    if pi_tablet.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ptcid, VIRTUAL_TABLET_CONTEXT_ID);
    S_OK
}

unsafe extern "win64" fn rts_get_tablet_from_tcid(
    this: *mut RealTimeStylusObj,
    tcid: u32,
    ppi_tablet: *mut *mut c_void,
) -> HRESULT {
    if ppi_tablet.is_null() {
        return E_POINTER;
    }
    write_null_out(ppi_tablet);
    if tcid != VIRTUAL_TABLET_CONTEXT_ID {
        return E_INVALIDARG;
    }
    let tablet = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.single_tablet.clone()
    };
    let Some(t) = tablet else {
        return E_NOTIMPL;
    };
    let p = t.ptr();
    com_call_add_ref(p);
    std::ptr::write_unaligned(ppi_tablet, p);
    S_OK
}

unsafe extern "win64" fn rts_get_all_tcids(
    this: *mut RealTimeStylusObj,
    pc_tcid_count: *mut u32,
    pp_tcids: *mut *mut u32,
) -> HRESULT {
    if pc_tcid_count.is_null() || pp_tcids.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_tcids);
    let enabled = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled;
    if !enabled {
        std::ptr::write_unaligned(pc_tcid_count, 0);
        return S_OK;
    }
    let buf = ole32::CoTaskMemAlloc(std::mem::size_of::<u32>()) as *mut u32;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(buf, VIRTUAL_TABLET_CONTEXT_ID);
    std::ptr::write_unaligned(pc_tcid_count, 1);
    std::ptr::write_unaligned(pp_tcids, buf);
    S_OK
}

unsafe extern "win64" fn rts_get_styluses(
    _this: *mut RealTimeStylusObj,
    ppi_cursors: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppi_cursors);
    E_NOTIMPL
}

unsafe extern "win64" fn rts_get_stylus_for_id(
    _this: *mut RealTimeStylusObj,
    _sid: u32,
    ppi_cursor: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppi_cursor);
    E_NOTIMPL
}

unsafe extern "win64" fn rts_set_desired_packet_desc(
    this: *mut RealTimeStylusObj,
    c_properties: u32,
    p_property_guids: *const Guid,
) -> HRESULT {
    if c_properties > 32 || (c_properties > 0 && p_property_guids.is_null()) {
        return E_INVALIDARG;
    }
    let mut props = Vec::with_capacity(c_properties as usize);
    for i in 0..c_properties as usize {
        props.push(std::ptr::read_unaligned(p_property_guids.add(i)));
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .desired_packet_props = props;
    S_OK
}

unsafe extern "win64" fn rts_get_desired_packet_desc(
    this: *mut RealTimeStylusObj,
    pc_properties: *mut u32,
    pp_property_guids: *mut *mut Guid,
) -> HRESULT {
    if pc_properties.is_null() || pp_property_guids.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_property_guids);
    let props = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .desired_packet_props
        .clone();
    if props.is_empty() {
        std::ptr::write_unaligned(pc_properties, 0);
        return S_OK;
    }
    let bytes = props.len() * std::mem::size_of::<Guid>();
    let buf = ole32::CoTaskMemAlloc(bytes) as *mut Guid;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in props.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), *g);
    }
    std::ptr::write_unaligned(pc_properties, props.len() as u32);
    std::ptr::write_unaligned(pp_property_guids, buf);
    S_OK
}

unsafe extern "win64" fn rts_get_packet_desc_data(
    this: *mut RealTimeStylusObj,
    _tcid: u32,
    pf_scale_x: *mut f32,
    pf_scale_y: *mut f32,
    pc_packet_properties: *mut u32,
    pp_packet_properties: *mut *mut PACKET_PROPERTY,
) -> HRESULT {
    if pc_packet_properties.is_null() || pp_packet_properties.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_packet_properties);
    if !pf_scale_x.is_null() {
        std::ptr::write_unaligned(pf_scale_x, 1.0f32);
    }
    if !pf_scale_y.is_null() {
        std::ptr::write_unaligned(pf_scale_y, 1.0f32);
    }
    let props = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .desired_packet_props
        .clone();
    if props.is_empty() {
        std::ptr::write_unaligned(pc_packet_properties, 0);
        return S_OK;
    }
    let bytes = props.len() * std::mem::size_of::<PACKET_PROPERTY>();
    let buf = ole32::CoTaskMemAlloc(bytes) as *mut PACKET_PROPERTY;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &guid) in props.iter().enumerate() {
        let metrics = if guid == GUID_PACKETPROPERTY_X || guid == GUID_PACKETPROPERTY_Y {
            PROPERTY_METRICS {
                n_logical_min: 0,
                n_logical_max: 32767,
                units: PROPERTY_UNITS_CENTIMETERS,
                f_resolution: 1000.0,
            }
        } else if guid == GUID_PACKETPROPERTY_NORMAL_PRESSURE {
            PROPERTY_METRICS {
                n_logical_min: 0,
                n_logical_max: 1024,
                units: PROPERTY_UNITS_DEFAULT,
                f_resolution: 1.0,
            }
        } else {
            PROPERTY_METRICS {
                n_logical_min: 0,
                n_logical_max: 1024,
                units: PROPERTY_UNITS_DEFAULT,
                f_resolution: 1.0,
            }
        };
        std::ptr::write_unaligned(
            buf.add(i),
            PACKET_PROPERTY {
                guid,
                property_metrics: metrics,
            },
        );
    }
    std::ptr::write_unaligned(pc_packet_properties, props.len() as u32);
    std::ptr::write_unaligned(pp_packet_properties, buf);
    S_OK
}

// ============================================================================
// Class factory & DLL entry points
// ============================================================================

#[repr(C)]
struct RtsClassFactory {
    vtable: *const SyncVtable<5>,
    refs: AtomicU32,
}

static CF_VT: SyncVtable<5> = SyncVtable([
    cf_qi as *const c_void,
    cf_add_ref as *const c_void,
    cf_release as *const c_void,
    cf_create_instance as *const c_void,
    cf_lock_server as *const c_void,
]);
static CF_ONCE: Once = Once::new();

unsafe extern "win64" fn cf_qi(
    this: *mut RtsClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = std::ptr::read_unaligned(riid);
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cf_add_ref(this: *mut RtsClassFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn cf_release(this: *mut RtsClassFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut RtsClassFactory,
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
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let obj = create_real_time_stylus();
    let hr = rts_qi(obj, riid, ppv);
    rts_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: *mut RtsClassFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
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
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let clsid = std::ptr::read_unaligned(rclsid);
    if clsid != CLSID_REAL_TIME_STYLUS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    register_vtable_once(&CF_ONCE, &CF_VT);
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let cf = Box::into_raw(Box::new(RtsClassFactory {
        vtable: &CF_VT,
        refs: AtomicU32::new(1),
    }));
    let hr = cf_qi(cf, riid, ppv);
    cf_release(cf);
    hr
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

    #[repr(C)]
    struct DummyPlugin {
        vtable: *const SyncVtable<3>,
        refs: AtomicU32,
    }

    static DUMMY_VT: SyncVtable<3> = SyncVtable([
        dummy_qi as *const c_void,
        dummy_add_ref as *const c_void,
        dummy_release as *const c_void,
    ]);
    static DUMMY_ONCE: Once = Once::new();

    unsafe extern "win64" fn dummy_qi(
        _this: *mut DummyPlugin,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        E_NOINTERFACE
    }

    unsafe extern "win64" fn dummy_add_ref(this: *mut DummyPlugin) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn dummy_release(this: *mut DummyPlugin) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    #[test]
    fn real_time_stylus_full_lifecycle() {
        unsafe {
            register_vtable_once(&DUMMY_ONCE, &DUMMY_VT);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_REAL_TIME_STYLUS, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut rts_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut RtsClassFactory,
                    std::ptr::null_mut(),
                    &IID_IREAL_TIME_STYLUS,
                    &mut rts_raw
                ),
                S_OK
            );
            let rts = rts_raw as *mut RealTimeStylusObj;

            // Enabled / HWND / WindowInputRectangle
            assert_eq!(rts_put_hwnd(rts, 0xABCD), S_OK);
            let mut hwnd: usize = 0;
            assert_eq!(rts_get_hwnd(rts, &mut hwnd), S_OK);
            assert_eq!(hwnd, 0xABCD);

            let in_rc = RECT {
                left: 1,
                top: 2,
                right: 800,
                bottom: 600,
            };
            assert_eq!(rts_put_window_input_rect(rts, &in_rc), S_OK);
            let mut out_rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            assert_eq!(rts_get_window_input_rect(rts, &mut out_rc), S_OK);
            assert_eq!((out_rc.left, out_rc.top, out_rc.right, out_rc.bottom), (1, 2, 800, 600));

            // Sync plugin ref-counting
            let mut plug = DummyPlugin {
                vtable: &DUMMY_VT,
                refs: AtomicU32::new(1),
            };
            let plug_ptr = &mut plug as *mut DummyPlugin as *mut c_void;
            assert_eq!(rts_add_sync_plugin(rts, 0, plug_ptr), S_OK);
            assert_eq!(plug.refs.load(Ordering::Acquire), 2);
            let mut count: u32 = 0;
            assert_eq!(rts_get_sync_plugin_count(rts, &mut count), S_OK);
            assert_eq!(count, 1);

            let mut removed: *mut c_void = std::ptr::null_mut();
            assert_eq!(rts_remove_sync_plugin(rts, 0, &mut removed), S_OK);
            assert_eq!(removed, plug_ptr);
            assert_eq!(plug.refs.load(Ordering::Acquire), 2);
            dummy_release(removed as *mut DummyPlugin);
            assert_eq!(plug.refs.load(Ordering::Acquire), 1);

            // Enable and query tablet context IDs & packet description
            assert_eq!(rts_put_enabled(rts, TRUE), S_OK);
            let mut tcids: *mut u32 = std::ptr::null_mut();
            let mut tcid_count: u32 = 0;
            assert_eq!(rts_get_all_tcids(rts, &mut tcid_count, &mut tcids), S_OK);
            assert_eq!(tcid_count, 1);
            assert_eq!(std::ptr::read_unaligned(tcids), VIRTUAL_TABLET_CONTEXT_ID);
            ole32::CoTaskMemFree(tcids as *mut c_void);

            let mut sx: f32 = 0.0;
            let mut sy: f32 = 0.0;
            let mut prop_count: u32 = 0;
            let mut props: *mut PACKET_PROPERTY = std::ptr::null_mut();
            assert_eq!(
                rts_get_packet_desc_data(
                    rts,
                    VIRTUAL_TABLET_CONTEXT_ID,
                    &mut sx,
                    &mut sy,
                    &mut prop_count,
                    &mut props
                ),
                S_OK
            );
            assert_eq!(sx, 1.0);
            assert_eq!(sy, 1.0);
            assert_eq!(prop_count, 3);
            let p0 = std::ptr::read_unaligned(props);
            assert_eq!(p0.guid, GUID_PACKETPROPERTY_X);
            ole32::CoTaskMemFree(props as *mut c_void);

            // Cleanup
            rts_release(rts);
            cf_release(cf as *mut RtsClassFactory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
