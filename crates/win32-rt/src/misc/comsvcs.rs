// Ported from Wine 11.23 dlls/comsvcs/ (LGPL-2.1-or-later)
//! `comsvcs.dll`: COM+ Services (`DispenserManager` / `IDispenserManager` /
//! `IHolder`, `SharedPropertyGroupManager` / `ISharedPropertyGroup` /
//! `ISharedProperty`, `NewMoniker`, `CoGetObjectContext` / `GetObjectContext`,
//! and COM+ service domain exports).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_call_slot, com_call_slot_raw,
    com_release, guid, qi_helper, read_guid, register_vtable_once, write_guid, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IDispatch, IID_IPersist, IID_IUnknown,
};
use crate::misc::ole32;
use crate::misc::oleaut32::{VariantClear, VariantCopy};
use crate::strings::{read_wide_z, read_wide_z_opt, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(5, "CosGetCallContext")];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & Constants (Wine 11.23 include/comsvcs.idl)
// ---------------------------------------------------------------------------

pub const CLSID_DispenserManager: Guid = guid("ecabb0c0-7f19-11d2-978e-0000f8757e2a");
pub const CLSID_SharedPropertyGroupManager: Guid = guid("2a005c11-a5de-11cf-9e66-00aa00a3f464");
pub const CLSID_NewMoniker: Guid = guid("ecabafc6-7f19-11d2-978e-0000f8757e2a");

pub const IID_IHolder: Guid = guid("bf6a1850-2b45-11cf-be10-00aa00a2fa25");
pub const IID_IDispenserDriver: Guid = guid("208b3651-2b48-11cf-be10-00aa00a2fa25");
pub const IID_IDispenserManager: Guid = guid("5cb31e10-2b5f-11cf-be10-00aa00a2fa25");
pub const IID_ISharedProperty: Guid = guid("2a005c01-a5de-11cf-9e66-00aa00a3f464");
pub const IID_ISharedPropertyGroup: Guid = guid("2a005c07-a5de-11cf-9e66-00aa00a3f464");
pub const IID_ISharedPropertyGroupManager: Guid = guid("2a005c0d-a5de-11cf-9e66-00aa00a3f464");
pub const IID_IParseDisplayName: Guid = guid("0000011a-0000-0000-c000-000000000046");
pub const IID_IMoniker: Guid = guid("0000000f-0000-0000-c000-000000000046");
pub const IID_IPersistStream: Guid = guid("00000109-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CONTEXT_E_NOCONTEXT: HRESULT = 0x8004_E004u32 as i32;
const MK_E_SYNTAX: HRESULT = 0x8004_01E4u32 as i32;
const E_UNEXPECTED_HR: HRESULT = 0x8000_FFFFu32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Driver COM wrapper (safe to clone out of Mutex before calling guest vtable)
// ---------------------------------------------------------------------------

struct DriverRef(usize);

impl DriverRef {
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for DriverRef {
    fn drop(&mut self) {
        let p = self.as_ptr();
        if !p.is_null() {
            unsafe {
                com_call_release(p);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// IHolder (11 slots: IUnknown + 8 IHolder methods)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct PooledResource {
    resid: usize,
    in_use: bool,
}

struct HolderState {
    driver: Option<Arc<DriverRef>>,
    pool: Vec<PooledResource>,
    closed: bool,
}

struct HolderInner {
    state: Mutex<HolderState>,
}

impl Drop for HolderInner {
    fn drop(&mut self) {
        let driver_opt = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.driver.take()
        };
        drop(driver_opt);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PHolder = *mut ComObj<HolderInner>;

unsafe extern "win64" fn holder_qi(
    this: PHolder,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IHolder])
}

unsafe extern "win64" fn holder_alloc_resource(
    this: PHolder,
    typeid: usize,
    presid: *mut usize,
) -> HRESULT {
    if this.is_null() || presid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(presid, 0);
    let (driver, candidates) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(drv) = st.driver.as_ref().map(Arc::clone) else {
            return E_UNEXPECTED_HR;
        };
        let list: Vec<usize> = st.pool.iter().filter(|r| !r.in_use).map(|r| r.resid).collect();
        (drv, list)
    };

    // Rate pooled resources outside Mutex.
    let mut best_rating: u32 = 0;
    let mut best_resid: Option<usize> = None;
    for resid in candidates {
        let mut rating: u32 = 0;
        let hr = com_call_slot_raw(
            driver.as_ptr(),
            4, // IDispenserDriver::RateResource
            &[typeid as u64, resid as u64, 0, &mut rating as *mut u32 as u64],
        )
        .map(|v| v as HRESULT)
        .unwrap_or(E_FAIL);
        if hr >= 0 && rating > best_rating {
            best_rating = rating;
            best_resid = Some(resid);
            if rating >= 100 {
                break;
            }
        }
    }

    if let Some(chosen) = best_resid {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.pool.iter_mut().find(|r| r.resid == chosen && !r.in_use) {
            entry.in_use = true;
            std::ptr::write_unaligned(presid, chosen);
            return S_OK;
        }
    }

    // Create a new resource via IDispenserDriver::CreateResource (slot 3) outside Mutex.
    let mut new_resid: usize = 0;
    let mut ttl: i32 = 60;
    let hr = com_call_slot(
        driver.as_ptr(),
        3,
        typeid as u64,
        &mut new_resid as *mut usize as u64,
        &mut ttl as *mut i32 as u64,
    );
    if hr < 0 {
        return hr;
    }
    {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pool.push(PooledResource {
            resid: new_resid,
            in_use: true,
        });
    }
    std::ptr::write_unaligned(presid, new_resid);
    S_OK
}

unsafe extern "win64" fn holder_free_resource(this: PHolder, resid: usize) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let driver = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.pool.iter_mut().find(|r| r.resid == resid) {
            entry.in_use = false;
        }
        st.driver.as_ref().map(Arc::clone)
    };
    if let Some(drv) = driver {
        let _ = com_call_slot(drv.as_ptr(), 6, resid as u64, 0, 0); // ResetResource
    }
    S_OK
}

unsafe extern "win64" fn holder_track_resource(this: PHolder, resid: usize) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.pool.iter().any(|r| r.resid == resid) {
        st.pool.push(PooledResource {
            resid,
            in_use: true,
        });
    }
    S_OK
}

unsafe extern "win64" fn holder_track_resource_s(this: PHolder, resid: usize) -> HRESULT {
    holder_track_resource(this, resid)
}

unsafe extern "win64" fn holder_untrack_resource(
    this: PHolder,
    resid: usize,
    destroy: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let driver = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pool.retain(|r| r.resid != resid);
        if destroy != 0 { st.driver.as_ref().map(Arc::clone) } else { None }
    };
    if let Some(drv) = driver {
        let _ = com_call_slot(drv.as_ptr(), 7, resid as u64, 0, 0); // DestroyResource
    }
    S_OK
}

unsafe extern "win64" fn holder_untrack_resource_s(
    this: PHolder,
    resid: usize,
    destroy: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let driver = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pool.retain(|r| r.resid != resid);
        if destroy != 0 { st.driver.as_ref().map(Arc::clone) } else { None }
    };
    if let Some(drv) = driver {
        let _ = com_call_slot(drv.as_ptr(), 8, resid as u64, 0, 0); // DestroyResourceS
    }
    S_OK
}

unsafe extern "win64" fn holder_close(this: PHolder) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    let (driver_opt, resids) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        let ids: Vec<usize> = st.pool.drain(..).map(|r| r.resid).collect();
        (st.driver.take(), ids)
    };
    if let Some(drv) = driver_opt {
        for resid in resids {
            let _ = com_call_slot(drv.as_ptr(), 7, resid as u64, 0, 0); // DestroyResource
        }
        drop(drv);
    }
    S_OK
}

unsafe extern "win64" fn holder_request_destroy_resource(this: PHolder, resid: usize) -> HRESULT {
    holder_untrack_resource(this, resid, TRUE)
}

fn holder_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            holder_qi as *const () as usize,
            com_add_ref::<HolderInner> as *const () as usize,
            com_release::<HolderInner> as *const () as usize,
            holder_alloc_resource as *const () as usize,
            holder_free_resource as *const () as usize,
            holder_track_resource as *const () as usize,
            holder_track_resource_s as *const () as usize,
            holder_untrack_resource as *const () as usize,
            holder_untrack_resource_s as *const () as usize,
            holder_close as *const () as usize,
            holder_request_destroy_resource as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDispenserManager (5 slots: IUnknown + RegisterDispenser, GetContext)
// ---------------------------------------------------------------------------

struct DispenserManagerInner;

impl Drop for DispenserManagerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDispMgr = *mut ComObj<DispenserManagerInner>;

unsafe extern "win64" fn dm_qi(
    this: PDispMgr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispenserManager])
}

unsafe extern "win64" fn dm_register_dispenser(
    _this: PDispMgr,
    driver: *mut c_void,
    _name: LPCWSTR,
    pp_holder: *mut *mut c_void,
) -> HRESULT {
    if pp_holder.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_holder);
    if driver.is_null() {
        return E_INVALIDARG;
    }
    com_call_add_ref(driver);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let holder = ComObj::new(
        holder_vtbl(),
        HolderInner {
            state: Mutex::new(HolderState {
                driver: Some(Arc::new(DriverRef(driver as usize))),
                pool: Vec::new(),
                closed: false,
            }),
        },
    );
    std::ptr::write_unaligned(pp_holder, holder as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dm_get_context(
    _this: PDispMgr,
    inst_id: *mut usize,
    trans_id: *mut usize,
) -> HRESULT {
    if !inst_id.is_null() {
        std::ptr::write_unaligned(inst_id, NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed) as usize);
    }
    if !trans_id.is_null() {
        std::ptr::write_unaligned(trans_id, 0);
    }
    S_OK
}

fn dispenser_manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dm_qi as *const () as usize,
            com_add_ref::<DispenserManagerInner> as *const () as usize,
            com_release::<DispenserManagerInner> as *const () as usize,
            dm_register_dispenser as *const () as usize,
            dm_get_context as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_dispenser_manager(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(dispenser_manager_vtbl(), DispenserManagerInner);
    let hr = dm_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// SharedProperty / SharedPropertyGroup / SharedPropertyGroupManager
// ---------------------------------------------------------------------------

struct OwnedVariant([u8; 24]);

unsafe impl Send for OwnedVariant {}
unsafe impl Sync for OwnedVariant {}

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(self.0.as_mut_ptr());
        }
    }
}

struct SharedPropertyData {
    value: Mutex<Arc<OwnedVariant>>,
}

struct SharedPropertyInner {
    data: Arc<SharedPropertyData>,
}

impl Drop for SharedPropertyInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PSharedProp = *mut ComObj<SharedPropertyInner>;

unsafe extern "win64" fn sp_qi(
    this: PSharedProp,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISharedProperty])
}

unsafe extern "win64" fn disp_get_type_info_count<T>(
    _this: *mut ComObj<T>,
    pctinfo: *mut u32,
) -> HRESULT {
    if !pctinfo.is_null() {
        std::ptr::write_unaligned(pctinfo, 0);
    }
    S_OK
}

unsafe extern "win64" fn disp_get_type_info<T>(
    _this: *mut ComObj<T>,
    _itinfo: u32,
    _lcid: LCID,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names<T>(
    _this: *mut ComObj<T>,
    _riid: *const Guid,
    _names: *const *const u16,
    _cnames: u32,
    _lcid: LCID,
    _rgdispid: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn disp_invoke<T>(
    _this: *mut ComObj<T>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: LCID,
    _wflags: u16,
    _params: *mut c_void,
    _result: *mut c_void,
    _excep: *mut c_void,
    _argerr: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sp_get_value(this: PSharedProp, pval: *mut u8) -> HRESULT {
    if this.is_null() || pval.is_null() {
        return E_POINTER;
    }
    let val_arc = {
        let guard = ComObj::inner(this).data.value.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(&*guard)
    };
    VariantCopy(pval, val_arc.0.as_ptr())
}

unsafe extern "win64" fn sp_put_value(this: PSharedProp, val: *const u8) -> HRESULT {
    if this.is_null() || val.is_null() {
        return E_POINTER;
    }
    let mut copy = [0u8; 24];
    let hr = VariantCopy(copy.as_mut_ptr(), val);
    if hr < 0 {
        return hr;
    }
    let new_arc = Arc::new(OwnedVariant(copy));
    let old_arc = {
        let mut guard = ComObj::inner(this).data.value.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, new_arc)
    };
    drop(old_arc);
    S_OK
}

fn shared_prop_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sp_qi as *const () as usize,
            com_add_ref::<SharedPropertyInner> as *const () as usize,
            com_release::<SharedPropertyInner> as *const () as usize,
            disp_get_type_info_count::<SharedPropertyInner> as *const () as usize,
            disp_get_type_info::<SharedPropertyInner> as *const () as usize,
            disp_get_ids_of_names::<SharedPropertyInner> as *const () as usize,
            disp_invoke::<SharedPropertyInner> as *const () as usize,
            sp_get_value as *const () as usize,
            sp_put_value as *const () as usize,
        ]
    })
}

struct SharedGroupData {
    by_name: Mutex<BTreeMap<String, Arc<SharedPropertyData>>>,
    by_pos: Mutex<BTreeMap<i32, Arc<SharedPropertyData>>>,
}

struct SharedGroupInner {
    group: Arc<SharedGroupData>,
}

impl Drop for SharedGroupInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PSharedGroup = *mut ComObj<SharedGroupInner>;

unsafe extern "win64" fn sg_qi(
    this: PSharedGroup,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISharedPropertyGroup])
}

unsafe extern "win64" fn sg_create_property_by_pos(
    this: PSharedGroup,
    index: i32,
    f_exists: *mut i16,
    pp_prop: *mut *mut c_void,
) -> HRESULT {
    if pp_prop.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_prop);
    if this.is_null() {
        return E_POINTER;
    }
    let (data, existed) = {
        let mut map = ComObj::inner(this).group.by_pos.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&index) {
            (Arc::clone(existing), true)
        } else {
            let d = Arc::new(SharedPropertyData {
                value: Mutex::new(Arc::new(OwnedVariant([0u8; 24]))),
            });
            map.insert(index, Arc::clone(&d));
            (d, false)
        }
    };
    if !f_exists.is_null() {
        std::ptr::write_unaligned(f_exists, if existed { -1i16 } else { 0i16 });
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(shared_prop_vtbl(), SharedPropertyInner { data });
    std::ptr::write_unaligned(pp_prop, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sg_get_property_by_pos(
    this: PSharedGroup,
    index: i32,
    pp_prop: *mut *mut c_void,
) -> HRESULT {
    if pp_prop.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_prop);
    if this.is_null() {
        return E_POINTER;
    }
    let found = {
        let map = ComObj::inner(this).group.by_pos.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&index).map(Arc::clone)
    };
    match found {
        Some(data) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(shared_prop_vtbl(), SharedPropertyInner { data });
            std::ptr::write_unaligned(pp_prop, obj as *mut c_void);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn sg_create_property(
    this: PSharedGroup,
    name: *const u16,
    f_exists: *mut i16,
    pp_prop: *mut *mut c_void,
) -> HRESULT {
    if pp_prop.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_prop);
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let (data, existed) = {
        let mut map = ComObj::inner(this).group.by_name.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&key) {
            (Arc::clone(existing), true)
        } else {
            let d = Arc::new(SharedPropertyData {
                value: Mutex::new(Arc::new(OwnedVariant([0u8; 24]))),
            });
            map.insert(key, Arc::clone(&d));
            (d, false)
        }
    };
    if !f_exists.is_null() {
        std::ptr::write_unaligned(f_exists, if existed { -1i16 } else { 0i16 });
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(shared_prop_vtbl(), SharedPropertyInner { data });
    std::ptr::write_unaligned(pp_prop, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sg_get_property(
    this: PSharedGroup,
    name: *const u16,
    pp_prop: *mut *mut c_void,
) -> HRESULT {
    if pp_prop.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_prop);
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let found = {
        let map = ComObj::inner(this).group.by_name.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&key).map(Arc::clone)
    };
    match found {
        Some(data) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(shared_prop_vtbl(), SharedPropertyInner { data });
            std::ptr::write_unaligned(pp_prop, obj as *mut c_void);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

fn shared_group_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sg_qi as *const () as usize,
            com_add_ref::<SharedGroupInner> as *const () as usize,
            com_release::<SharedGroupInner> as *const () as usize,
            disp_get_type_info_count::<SharedGroupInner> as *const () as usize,
            disp_get_type_info::<SharedGroupInner> as *const () as usize,
            disp_get_ids_of_names::<SharedGroupInner> as *const () as usize,
            disp_invoke::<SharedGroupInner> as *const () as usize,
            sg_create_property_by_pos as *const () as usize,
            sg_get_property_by_pos as *const () as usize,
            sg_create_property as *const () as usize,
            sg_get_property as *const () as usize,
        ]
    })
}

fn global_shared_groups() -> &'static Mutex<BTreeMap<String, Arc<SharedGroupData>>> {
    static GROUPS: OnceLock<Mutex<BTreeMap<String, Arc<SharedGroupData>>>> = OnceLock::new();
    GROUPS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

struct GroupManagerInner;

impl Drop for GroupManagerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PGroupMgr = *mut ComObj<GroupManagerInner>;

unsafe extern "win64" fn gm_qi(
    this: PGroupMgr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISharedPropertyGroupManager])
}

unsafe extern "win64" fn gm_create_property_group(
    _this: PGroupMgr,
    name: *const u16,
    _isolation: *mut i32,
    _release_mode: *mut i32,
    f_exists: *mut i16,
    pp_group: *mut *mut c_void,
) -> HRESULT {
    if pp_group.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_group);
    if name.is_null() {
        return E_INVALIDARG;
    }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let (group, existed) = {
        let mut map = global_shared_groups().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&key) {
            (Arc::clone(existing), true)
        } else {
            let g = Arc::new(SharedGroupData {
                by_name: Mutex::new(BTreeMap::new()),
                by_pos: Mutex::new(BTreeMap::new()),
            });
            map.insert(key, Arc::clone(&g));
            (g, false)
        }
    };
    if !f_exists.is_null() {
        std::ptr::write_unaligned(f_exists, if existed { -1i16 } else { 0i16 });
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(shared_group_vtbl(), SharedGroupInner { group });
    std::ptr::write_unaligned(pp_group, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn gm_get_group(
    _this: PGroupMgr,
    name: *const u16,
    pp_group: *mut *mut c_void,
) -> HRESULT {
    if pp_group.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_group);
    if name.is_null() {
        return E_INVALIDARG;
    }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    let found = {
        let map = global_shared_groups().lock().unwrap_or_else(|e| e.into_inner());
        map.get(&key).map(Arc::clone)
    };
    match found {
        Some(group) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(shared_group_vtbl(), SharedGroupInner { group });
            std::ptr::write_unaligned(pp_group, obj as *mut c_void);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn gm_get_new_enum(_this: PGroupMgr, retval: *mut *mut c_void) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

fn group_manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            gm_qi as *const () as usize,
            com_add_ref::<GroupManagerInner> as *const () as usize,
            com_release::<GroupManagerInner> as *const () as usize,
            disp_get_type_info_count::<GroupManagerInner> as *const () as usize,
            disp_get_type_info::<GroupManagerInner> as *const () as usize,
            disp_get_ids_of_names::<GroupManagerInner> as *const () as usize,
            disp_invoke::<GroupManagerInner> as *const () as usize,
            gm_create_property_group as *const () as usize,
            gm_get_group as *const () as usize,
            gm_get_new_enum as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// NewMoniker (IParseDisplayName + IMoniker)
// ---------------------------------------------------------------------------

struct NewMonikerInner {
    clsid: Guid,
}

impl Drop for NewMonikerInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PNewMoniker = *mut ComObj<NewMonikerInner>;

unsafe extern "win64" fn nm_qi(
    this: PNewMoniker,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPersist, IID_IPersistStream, IID_IMoniker])
}

unsafe extern "win64" fn nm_get_class_id(_this: PNewMoniker, pclsid: *mut Guid) -> HRESULT {
    if pclsid.is_null() {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_NewMoniker);
    S_OK
}

unsafe extern "win64" fn nm_is_dirty(_this: PNewMoniker) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn nm_load(_this: PNewMoniker, _pstm: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn nm_save(
    _this: PNewMoniker,
    _pstm: *mut c_void,
    _clear: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn nm_get_size_max(_this: PNewMoniker, pcb: *mut u64) -> HRESULT {
    if !pcb.is_null() {
        std::ptr::write_unaligned(pcb, 16);
    }
    S_OK
}

unsafe extern "win64" fn nm_bind_to_object(
    this: PNewMoniker,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let clsid = ComObj::inner(this).clsid;
    let clsid_bytes = clsid.to_bytes();
    ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        std::ptr::null_mut(),
        0x17, // CLSCTX_ALL
        riid as *const u8,
        ppv,
    )
}

unsafe extern "win64" fn nm_unimpl_1(_this: PNewMoniker) -> HRESULT {
    E_NOTIMPL
}

fn new_moniker_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 23]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nm_qi as *const () as usize,
            com_add_ref::<NewMonikerInner> as *const () as usize,
            com_release::<NewMonikerInner> as *const () as usize,
            nm_get_class_id as *const () as usize,
            nm_is_dirty as *const () as usize,
            nm_load as *const () as usize,
            nm_save as *const () as usize,
            nm_get_size_max as *const () as usize,
            nm_bind_to_object as *const () as usize,
            nm_unimpl_1 as *const () as usize, // BindToStorage
            nm_unimpl_1 as *const () as usize, // Reduce
            nm_unimpl_1 as *const () as usize, // ComposeWith
            nm_unimpl_1 as *const () as usize, // Enum
            nm_unimpl_1 as *const () as usize, // IsEqual
            nm_unimpl_1 as *const () as usize, // Hash
            nm_unimpl_1 as *const () as usize, // IsRunning
            nm_unimpl_1 as *const () as usize, // GetTimeOfLastChange
            nm_unimpl_1 as *const () as usize, // Inverse
            nm_unimpl_1 as *const () as usize, // CommonPrefixWith
            nm_unimpl_1 as *const () as usize, // RelativePathTo
            nm_unimpl_1 as *const () as usize, // GetDisplayName
            nm_unimpl_1 as *const () as usize, // ParseDisplayName
            nm_unimpl_1 as *const () as usize, // IsSystemMoniker
        ]
    })
}

struct NewMonikerParserInner;

impl Drop for NewMonikerParserInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PNewMonikerParser = *mut ComObj<NewMonikerParserInner>;

unsafe extern "win64" fn nmp_qi(
    this: PNewMonikerParser,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IParseDisplayName])
}

unsafe extern "win64" fn nmp_parse_display_name(
    _this: PNewMonikerParser,
    _pbc: *mut c_void,
    psz_display_name: LPCWSTR,
    pch_eaten: *mut u32,
    ppmk_out: *mut *mut c_void,
) -> HRESULT {
    if ppmk_out.is_null() {
        return E_POINTER;
    }
    write_null_out(ppmk_out);
    let Some(name) = read_wide_z_opt(psz_display_name, DEFAULT_MAX_STR_LEN) else {
        return MK_E_SYNTAX;
    };
    let Some(prefix) = name.get(..4) else {
        return MK_E_SYNTAX;
    };
    if !prefix.eq_ignore_ascii_case("new:") {
        return MK_E_SYNTAX;
    }
    let Some(tail) = name.get(4..) else {
        return MK_E_SYNTAX;
    };
    let wtail: Vec<u16> = tail.encode_utf16().chain(std::iter::once(0)).collect();
    let mut clsid_bytes = [0u8; 16];
    let hr = ole32::CLSIDFromString(wtail.as_ptr(), clsid_bytes.as_mut_ptr());
    let ok = if hr == S_OK {
        true
    } else {
        ole32::CLSIDFromProgID(wtail.as_ptr(), clsid_bytes.as_mut_ptr()) == S_OK
    };
    if !ok {
        return MK_E_SYNTAX;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let mk = ComObj::new(
        new_moniker_vtbl(),
        NewMonikerInner {
            clsid: Guid::from_bytes(clsid_bytes),
        },
    );
    std::ptr::write_unaligned(ppmk_out, mk as *mut c_void);
    if !pch_eaten.is_null() {
        std::ptr::write_unaligned(pch_eaten, name.encode_utf16().count() as u32);
    }
    S_OK
}

fn new_moniker_parser_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nmp_qi as *const () as usize,
            com_add_ref::<NewMonikerParserInner> as *const () as usize,
            com_release::<NewMonikerParserInner> as *const () as usize,
            nmp_parse_display_name as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

struct ComSvcsClassFactory {
    clsid: Guid,
}

impl Drop for ComSvcsClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PComSvcsCf = *mut ComObj<ComSvcsClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PComSvcsCf,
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
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if ComObj::inner(this).clsid == CLSID_NewMoniker && iid == IID_IParseDisplayName {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let p = ComObj::new(new_moniker_parser_vtbl(), NewMonikerParserInner);
        std::ptr::write_unaligned(ppv, p as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cf_create_instance(
    this: PComSvcsCf,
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
    let clsid = ComObj::inner(this).clsid;
    if clsid == CLSID_DispenserManager {
        create_dispenser_manager(riid, ppv)
    } else if clsid == CLSID_SharedPropertyGroupManager {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(group_manager_vtbl(), GroupManagerInner);
        let hr = gm_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else if clsid == CLSID_NewMoniker {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(new_moniker_parser_vtbl(), NewMonikerParserInner);
        let hr = nmp_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

unsafe extern "win64" fn cf_lock_server(_this: PComSvcsCf, flock: BOOL) -> HRESULT {
    if flock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn comsvcs_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ComSvcsClassFactory> as *const () as usize,
            com_release::<ComSvcsClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported Win32 APIs (comsvcs.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_DispenserManager
        && clsid != CLSID_SharedPropertyGroupManager
        && clsid != CLSID_NewMoniker
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(comsvcs_cf_vtbl(), ComSvcsClassFactory { clsid });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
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

pub unsafe extern "win64" fn CoGetObjectContext(
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CONTEXT_E_NOCONTEXT
}

pub unsafe extern "win64" fn GetObjectContext(pp_instance_context: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_instance_context);
    CONTEXT_E_NOCONTEXT
}

pub unsafe extern "win64" fn CosGetCallContext(
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CONTEXT_E_NOCONTEXT
}

pub unsafe extern "win64" fn CoCreateActivity(
    _p_iunknown: *mut c_void,
    _riid: *const Guid,
    pp_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_obj);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CoEnterServiceDomain(_p_config_object: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CoLeaveServiceDomain(_p_unk_status: *mut c_void) {}

pub unsafe extern "win64" fn CoLoadServices(
    _p_guid_process_id: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    E_NOTIMPL
}

pub unsafe extern "win64" fn ComSvcsExceptionFilter(
    _p_ep: *mut c_void,
    _p_method: LPCWSTR,
    _p_obj: *mut c_void,
) -> i32 {
    0 // EXCEPTION_CONTINUE_SEARCH
}

pub unsafe extern "win64" fn ComSvcsLogError(
    _hr_error: HRESULT,
    _i_error_message_code: i32,
    _wsz_info: LPCWSTR,
    _f_failfast: BOOL,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DispManGetContext(
    inst_id: *mut usize,
    trans_id: *mut usize,
) -> HRESULT {
    if !inst_id.is_null() {
        std::ptr::write_unaligned(inst_id, NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed) as usize);
    }
    if !trans_id.is_null() {
        std::ptr::write_unaligned(trans_id, 0);
    }
    S_OK
}

pub unsafe extern "win64" fn GetMTAThreadPoolMetrics(
    _p_metrics: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetManagedExtensions(dw_exts: *mut u32) -> HRESULT {
    if !dw_exts.is_null() {
        std::ptr::write_unaligned(dw_exts, 0);
    }
    S_OK
}

pub unsafe extern "win64" fn GetTrkSvrObject(
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    E_NOTIMPL
}

pub unsafe extern "win64" fn MTSCreateActivity(
    _riid: *const Guid,
    pp_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_obj);
    E_NOTIMPL
}

pub unsafe extern "win64" fn MiniDumpW(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    _lpsz_cmd_line: LPCWSTR,
    _n_cmd_show: i32,
) {
}

pub unsafe extern "win64" fn RecycleSurrogate(_l_reason_code: i32) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SafeRef(rid: *const Guid, p_unk: *mut c_void) -> *mut c_void {
    if rid.is_null() || p_unk.is_null() {
        return std::ptr::null_mut();
    }
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = crate::com::com_call_qi(p_unk, rid, &mut out);
    if hr == S_OK { out } else { std::ptr::null_mut() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn comsvcs_dispenser_shared_props_and_context() {
        unsafe {
            let mut ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoGetObjectContext(&IID_IUnknown, &mut ctx), CONTEXT_E_NOCONTEXT);
            assert_eq!(GetObjectContext(&mut ctx), CONTEXT_E_NOCONTEXT);
            assert_eq!(CosGetCallContext(&IID_IUnknown, &mut ctx), CONTEXT_E_NOCONTEXT);

            // DispenserManager via DllGetClassObject
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DispenserManager, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut dm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IDispenserManager as *const Guid as u64, &mut dm as *mut _ as u64),
                S_OK
            );
            let mut inst_id: usize = 0;
            let mut trans_id: usize = 99;
            assert_eq!(
                com_call_slot(dm, 4, &mut inst_id as *mut _ as u64, &mut trans_id as *mut _ as u64, 0),
                S_OK
            );
            assert_ne!(inst_id, 0);
            assert_eq!(trans_id, 0);
            com_call_release(dm);
            com_call_release(cf);

            // SharedPropertyGroupManager -> SharedPropertyGroup -> SharedProperty
            let mut gm_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_SharedPropertyGroupManager, &IID_IClassFactory, &mut gm_cf),
                S_OK
            );
            let mut gm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    gm_cf,
                    3,
                    0,
                    &IID_ISharedPropertyGroupManager as *const Guid as u64,
                    &mut gm as *mut _ as u64
                ),
                S_OK
            );
            let gname = to_wide_z("TestGroup");
            let mut iso: i32 = 0;
            let mut rel: i32 = 0;
            let mut exists: i16 = 0;
            let mut grp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    gm,
                    7,
                    &[
                        gname.as_ptr() as u64,
                        &mut iso as *mut _ as u64,
                        &mut rel as *mut _ as u64,
                        &mut exists as *mut _ as u64,
                        &mut grp as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u64)
            );
            let pname = to_wide_z("Counter");
            let mut pexists: i16 = 0;
            let mut prop: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    grp,
                    9,
                    pname.as_ptr() as u64,
                    &mut pexists as *mut _ as u64,
                    &mut prop as *mut _ as u64
                ),
                S_OK
            );
            let mut v_in = [0u8; 24];
            v_in[0..2].copy_from_slice(&3u16.to_le_bytes()); // VT_I4
            v_in[8..12].copy_from_slice(&777i32.to_le_bytes());
            assert_eq!(com_call_slot(prop, 8, v_in.as_ptr() as u64, 0, 0), S_OK);
            let mut v_out = [0u8; 24];
            assert_eq!(com_call_slot(prop, 7, v_out.as_mut_ptr() as u64, 0, 0), S_OK);
            assert_eq!(i32::from_le_bytes(v_out[8..12].try_into().unwrap()), 777);

            // Roundtrip VT_BSTR through Arc<OwnedVariant> put/get/overwrite
            let bstr1 = crate::misc::oleaut32::SysAllocString(to_wide_z("First").as_ptr());
            let mut vb1 = [0u8; 24];
            vb1[0..2].copy_from_slice(&8u16.to_le_bytes()); // VT_BSTR
            vb1[8..16].copy_from_slice(&(bstr1 as usize as u64).to_le_bytes());
            assert_eq!(com_call_slot(prop, 8, vb1.as_ptr() as u64, 0, 0), S_OK);
            let _ = VariantClear(vb1.as_mut_ptr());

            let mut vb_out = [0u8; 24];
            assert_eq!(com_call_slot(prop, 7, vb_out.as_mut_ptr() as u64, 0, 0), S_OK);
            let out_ptr = u64::from_le_bytes(vb_out[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(read_wide_z(out_ptr, 32), "First");
            let _ = VariantClear(vb_out.as_mut_ptr());

            com_call_release(prop);
            com_call_release(grp);
            com_call_release(gm);
            com_call_release(gm_cf);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
        }
    }
}
