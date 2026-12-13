// Ported from Wine 11.23 dlls/windows.storage.applicationdata/ (LGPL-2.1-or-later)
//! windows.storage.applicationdata.dll: WinRT `Windows.Storage.ApplicationData`
//! (`IApplicationDataStatics`, `IApplicationData`, `IApplicationDataContainer`,
//! `IPropertySet`/`IMap<HSTRING, IInspectable*>`) backed by the VFS `C:\Users\...`
//! directories from `crate::misc::windows_storage`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::windows_storage::{create_storage_folder, user_vfs_base, IID_IStorageFolder};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;

const RC_APPLICATION_DATA: &str = "Windows.Storage.ApplicationData";
const RC_APPLICATION_DATA_CONTAINER: &str = "Windows.Storage.ApplicationDataContainer";
const RC_PROPERTY_SET: &str = "Windows.Foundation.Collections.PropertySet";

// Exact WinRT IIDs from Wine 11.23 IDLs
pub(crate) const IID_IApplicationDataStatics: Guid =
    guid("5612147b-e843-45e3-94d8-06169e3c8e17");
pub(crate) const IID_IApplicationData: Guid =
    guid("c3da6fb7-b744-4b45-b0b8-223a0938d0dc");
pub(crate) const IID_IApplicationDataContainer: Guid =
    guid("c5aefd1e-f467-40ba-8566-ab640a441e1d");
const IID_IPropertySet: Guid = guid("8a43ed9f-f4e6-4421-acf9-1dab2986820c");
const IID_IMap_HSTRING_IInspectable: Guid = guid("1b0d3570-0877-5ec2-8a2c-3b9539506aca");
const IID_IMapView_HSTRING_IInspectable: Guid = guid("bb78502a-f79d-54fa-92c9-90c5039fdf7e");

const LOCALITY_LOCAL: i32 = 0;
const LOCALITY_ROAMING: i32 = 1;
const CREATE_DISPOSITION_EXISTING: i32 = 1;
const ROAMING_STORAGE_QUOTA_KB: u64 = 100;

unsafe fn write_iids(out_count: *mut u32, out_iids: *mut *mut Guid, list: &[Guid]) -> HRESULT {
    if out_count.is_null() || out_iids.is_null() {
        return E_INVALIDARG;
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let buf = if bytes == 0 {
        std::ptr::null_mut()
    } else {
        let p = CoTaskMemAlloc(bytes);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p as *mut u8, bytes);
        p as *mut Guid
    };
    std::ptr::write_unaligned(out_count, list.len() as u32);
    std::ptr::write_unaligned(out_iids, buf);
    S_OK
}

unsafe fn write_hstring(out: *mut usize, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(text) {
        Ok(hs) => {
            std::ptr::write_unaligned(out, hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

// ============================================================================
// Reference-counted COM guard (never invokes COM while holding a Mutex)
// ============================================================================

/// Reference-counted ownership guard for a single COM reference stored inside a
/// free-threaded (`IAgileObject`) collection.
///
/// Cloning `Arc<RetainedCom>` under a mutex keeps the underlying COM object alive
/// after unlocking without invoking `AddRef`/`Release` while holding the mutex.
/// `IUnknown::Release` only runs when the last `Arc` drops (always outside any mutex).
struct RetainedCom(usize);

impl RetainedCom {
    /// Wrap an already-owned COM reference (caller transfers 1 ref without AddRef).
    fn from_owned(ptr: *mut c_void) -> Arc<Self> {
        Arc::new(Self(ptr as usize))
    }

    /// AddRef `ptr` (outside any mutex) and return a guard owning that reference.
    unsafe fn retain(ptr: *mut c_void) -> Arc<Self> {
        com_call_add_ref(ptr);
        Arc::new(Self(ptr as usize))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

// ============================================================================
// PropertySet: IPropertySet + IMap<HSTRING, IInspectable*>
// ============================================================================

pub(super) mod sets;
use sets::{Owner as PropertyOwner, RPC_E_WRONG_THREAD};

struct PropertySetData {
    owner: PropertyOwner,
    entries: Mutex<HashMap<String, Option<Arc<RetainedCom>>>>,
}

impl Drop for PropertySetData {
    fn drop(&mut self) {
        let drained: Vec<Option<Arc<RetainedCom>>> = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        drop(drained);
    }
}

#[repr(C)]
struct PropertySetObj {
    vtbl_map: *const usize,
    vtbl_pset: *const usize,
    refcount: AtomicU32,
    data: Arc<PropertySetData>,
}

impl Drop for PropertySetObj {
    fn drop(&mut self) {
        sets::unregister(std::ptr::addr_of_mut!(self.vtbl_pset).cast());
        sets::unregister(std::ptr::addr_of_mut!(self.vtbl_map).cast());
    }
}

static PSET_MAP_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
static PSET_PSET_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

impl PropertySetObj {
    unsafe fn from_map(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_pset(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_pset)) as *mut Self
    }
    unsafe fn add_ref_impl(&self) -> u32 {
        self.refcount.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refcount.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let owner = (&(*this).data).owner;
        if !owner.allows() {
            return RPC_E_WRONG_THREAD;
        }
        let iface_ptr = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || (iid == IID_IAgileObject && owner == PropertyOwner::Agile)
            || iid == IID_IMap_HSTRING_IInspectable
        {
            std::ptr::addr_of_mut!((*this).vtbl_map) as *mut c_void
        } else if iid == IID_IPropertySet {
            std::ptr::addr_of_mut!((*this).vtbl_pset) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).add_ref_impl();
        std::ptr::write_unaligned(ppv, iface_ptr);
        S_OK
    }
}

unsafe extern "win64" fn pset_map_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    PropertySetObj::qi_impl(PropertySetObj::from_map(this), riid, ppv)
}
unsafe extern "win64" fn pset_map_add_ref(this: *mut c_void) -> u32 {
    (*PropertySetObj::from_map(this)).add_ref_impl()
}
unsafe extern "win64" fn pset_map_release(this: *mut c_void) -> u32 {
    PropertySetObj::release_impl(PropertySetObj::from_map(this))
}
unsafe extern "win64" fn pset_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IPropertySet, IID_IMap_HSTRING_IInspectable])
}
unsafe extern "win64" fn pset_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_PROPERTY_SET)
}
unsafe extern "win64" fn pset_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn pset_lookup(
    this: *mut c_void,
    key: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    let obj = &*PropertySetObj::from_map(this);
    if !obj.data.owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let key_str = match super::combase::checked_hstring(key) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let found: Option<Option<Arc<RetainedCom>>> = {
        let guard = obj.data.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key_str).cloned()
    };
    match found {
        Some(opt_guard) => {
            let p = if let Some(h) = opt_guard {
                let ptr = h.as_ptr();
                com_call_add_ref(ptr);
                drop(h);
                ptr
            } else {
                std::ptr::null_mut()
            };
            std::ptr::write_unaligned(out, p);
            S_OK
        }
        None => E_BOUNDS,
    }
}

unsafe extern "win64" fn pset_get_size(this: *mut c_void, out: *mut u32) -> HRESULT {
    let obj = &*PropertySetObj::from_map(this);
    if !obj.data.owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let len = obj.data.entries.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(out, len);
    S_OK
}

unsafe extern "win64" fn pset_has_key(this: *mut c_void, key: usize, out: *mut u8) -> HRESULT {
    let obj = &*PropertySetObj::from_map(this);
    if !obj.data.owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let key_str = match super::combase::checked_hstring(key) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let has = obj.data.entries.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&key_str);
    std::ptr::write_unaligned(out, u8::from(has));
    S_OK
}

unsafe extern "win64" fn pset_get_view(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    let obj = &*PropertySetObj::from_map(this);
    if !obj.data.owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let snapshot: Vec<(String, Option<Arc<RetainedCom>>)> = {
        let guard = obj.data.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    std::ptr::write_unaligned(out, create_map_view(snapshot, obj.data.owner));
    S_OK
}

unsafe extern "win64" fn pset_insert(
    this: *mut c_void,
    key: usize,
    value: *mut c_void,
    out_replaced: *mut u8,
) -> HRESULT {
    let obj = &*PropertySetObj::from_map(this);
    if !obj.data.owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out_replaced.is_null() {
        return E_POINTER;
    }
    let key_str = match super::combase::checked_hstring(key) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let retained = if value.is_null() {
        None
    } else {
        for slot in 0..=2 {
            if let Err(hr) = super::combase::interface::method(value, slot) {
                return hr;
            }
        }
        Some(RetainedCom::retain(value))
    };
    let prev = {
        let mut guard = obj.data.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key_str, retained)
    };
    let replaced = prev.is_some();
    drop(prev);
    std::ptr::write_unaligned(out_replaced, u8::from(replaced));
    S_OK
}

unsafe extern "win64" fn pset_remove(this: *mut c_void, key: usize) -> HRESULT {
    let obj = &*PropertySetObj::from_map(this);
    if !obj.data.owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    let key_str = match super::combase::checked_hstring(key) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    let removed = {
        let mut guard = obj.data.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&key_str)
    };
    let existed = removed.is_some();
    drop(removed);
    if existed {
        S_OK
    } else {
        E_BOUNDS
    }
}

unsafe extern "win64" fn pset_clear(this: *mut c_void) -> HRESULT {
    let obj = &*PropertySetObj::from_map(this);
    if !obj.data.owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    let old_vals: Vec<Option<Arc<RetainedCom>>> = {
        let mut guard = obj.data.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().map(|(_, v)| v).collect()
    };
    drop(old_vals);
    S_OK
}

unsafe extern "win64" fn pset_pset_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    PropertySetObj::qi_impl(PropertySetObj::from_pset(this), riid, ppv)
}
unsafe extern "win64" fn pset_pset_add_ref(this: *mut c_void) -> u32 {
    (*PropertySetObj::from_pset(this)).add_ref_impl()
}
unsafe extern "win64" fn pset_pset_release(this: *mut c_void) -> u32 {
    PropertySetObj::release_impl(PropertySetObj::from_pset(this))
}

fn pset_map_vtbl() -> *const usize {
    register_vtable_once(&PSET_MAP_VTBL, || {
        [
            pset_map_qi as *const () as usize,
            pset_map_add_ref as *const () as usize,
            pset_map_release as *const () as usize,
            pset_get_iids as *const () as usize,
            pset_get_class_name as *const () as usize,
            pset_get_trust_level as *const () as usize,
            pset_lookup as *const () as usize,
            pset_get_size as *const () as usize,
            pset_has_key as *const () as usize,
            pset_get_view as *const () as usize,
            pset_insert as *const () as usize,
            pset_remove as *const () as usize,
            pset_clear as *const () as usize,
        ]
    })
}

fn pset_pset_vtbl() -> *const usize {
    register_vtable_once(&PSET_PSET_VTBL, || {
        [
            pset_pset_qi as *const () as usize,
            pset_pset_add_ref as *const () as usize,
            pset_pset_release as *const () as usize,
            pset_get_iids as *const () as usize,
            pset_get_class_name as *const () as usize,
            pset_get_trust_level as *const () as usize,
        ]
    })
}

unsafe fn create_property_set() -> *mut c_void {
    create_property_set_for(PropertyOwner::Agile)
}

unsafe fn create_property_set_for(owner: PropertyOwner) -> *mut c_void {
    let raw = Box::into_raw(Box::new(PropertySetObj {
        vtbl_map: pset_map_vtbl(),
        vtbl_pset: pset_pset_vtbl(),
        refcount: AtomicU32::new(1),
        data: Arc::new(PropertySetData { owner, entries: Mutex::new(HashMap::new()) }),
    }));
    let interface = std::ptr::addr_of_mut!((*raw).vtbl_pset).cast();
    sets::register(interface, &(*raw).data);
    sets::register(raw.cast(), &(*raw).data);
    interface
}

// ============================================================================
// IMapView<HSTRING, IInspectable*> snapshot
// ============================================================================

struct MapViewData {
    owner: PropertyOwner,
    entries: HashMap<String, Option<Arc<RetainedCom>>>,
}

static MAP_VIEW_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn map_view_qi(
    this: *mut ComObj<MapViewData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let owner = ComObj::inner(this).owner;
    if !owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if owner == PropertyOwner::Agile {
        qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IMapView_HSTRING_IInspectable])
    } else {
        qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IMapView_HSTRING_IInspectable])
    }
}
unsafe extern "win64" fn map_view_get_iids(
    _this: *mut ComObj<MapViewData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IMapView_HSTRING_IInspectable])
}
unsafe extern "win64" fn map_view_get_class_name(
    _this: *mut ComObj<MapViewData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "Windows.Foundation.Collections.IMapView`2<String, Object>")
}
unsafe extern "win64" fn map_view_get_trust_level(
    _this: *mut ComObj<MapViewData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn map_view_lookup(
    this: *mut ComObj<MapViewData>,
    key: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if !ComObj::inner(this).owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let key_str = match super::combase::checked_hstring(key) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    match ComObj::inner(this).entries.get(&key_str) {
        Some(opt_guard) => {
            let p = if let Some(h) = opt_guard {
                let ptr = h.as_ptr();
                com_call_add_ref(ptr);
                ptr
            } else {
                std::ptr::null_mut()
            };
            std::ptr::write_unaligned(out, p);
            S_OK
        }
        None => E_BOUNDS,
    }
}
unsafe extern "win64" fn map_view_get_size(
    this: *mut ComObj<MapViewData>,
    out: *mut u32,
) -> HRESULT {
    if !ComObj::inner(this).owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).entries.len() as u32);
    S_OK
}
unsafe extern "win64" fn map_view_has_key(
    this: *mut ComObj<MapViewData>,
    key: usize,
    out: *mut u8,
) -> HRESULT {
    if !ComObj::inner(this).owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let key_str = match super::combase::checked_hstring(key) {
        Ok(key) => key,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(out, u8::from(ComObj::inner(this).entries.contains_key(&key_str)));
    S_OK
}
unsafe extern "win64" fn map_view_split(
    this: *mut ComObj<MapViewData>,
    first: *mut *mut c_void,
    second: *mut *mut c_void,
) -> HRESULT {
    if !ComObj::inner(this).owner.allows() {
        return RPC_E_WRONG_THREAD;
    }
    if !first.is_null() {
        write_null_out(first);
    }
    if !second.is_null() {
        write_null_out(second);
    }
    S_OK
}

unsafe fn create_map_view(
    items: Vec<(String, Option<Arc<RetainedCom>>)>,
    owner: PropertyOwner,
) -> *mut c_void {
    let vtbl = register_vtable_once(&MAP_VIEW_VTBL, || {
        [
            map_view_qi as *const () as usize,
            com_add_ref::<MapViewData> as *const () as usize,
            com_release::<MapViewData> as *const () as usize,
            map_view_get_iids as *const () as usize,
            map_view_get_class_name as *const () as usize,
            map_view_get_trust_level as *const () as usize,
            map_view_lookup as *const () as usize,
            map_view_get_size as *const () as usize,
            map_view_has_key as *const () as usize,
            map_view_split as *const () as usize,
        ]
    });
    ComObj::new(vtbl, MapViewData { owner, entries: items.into_iter().collect() }) as *mut c_void
}

// ============================================================================
// IApplicationDataContainer
// ============================================================================

struct AppDataContainerData {
    name: String,
    locality: i32,
    values_ptr: usize,
    containers: Mutex<HashMap<String, Arc<RetainedCom>>>,
}

impl Drop for AppDataContainerData {
    fn drop(&mut self) {
        if self.values_ptr != 0 {
            unsafe { com_call_release(self.values_ptr as *mut c_void) };
        }
        let children: Vec<Arc<RetainedCom>> = {
            let mut guard = self.containers.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        drop(children);
    }
}

static CONTAINER_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

unsafe extern "win64" fn container_qi(
    this: *mut ComObj<AppDataContainerData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IInspectable, IID_IAgileObject, IID_IApplicationDataContainer],
    )
}
unsafe extern "win64" fn container_get_iids(
    _this: *mut ComObj<AppDataContainerData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IApplicationDataContainer])
}
unsafe extern "win64" fn container_get_class_name(
    _this: *mut ComObj<AppDataContainerData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_APPLICATION_DATA_CONTAINER)
}
unsafe extern "win64" fn container_get_trust_level(
    _this: *mut ComObj<AppDataContainerData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn container_get_name(
    this: *mut ComObj<AppDataContainerData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, &ComObj::inner(this).name)
}
unsafe extern "win64" fn container_get_locality(
    this: *mut ComObj<AppDataContainerData>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).locality);
    S_OK
}
unsafe extern "win64" fn container_get_values(
    this: *mut ComObj<AppDataContainerData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let p = ComObj::inner(this).values_ptr as *mut c_void;
    com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn container_get_containers(
    _this: *mut ComObj<AppDataContainerData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn container_create_container(
    this: *mut ComObj<AppDataContainerData>,
    name: usize,
    disposition: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let child_name = hstring_to_rust(name);
    if child_name.is_empty() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let existing: Option<Arc<RetainedCom>> = {
        let guard = inner.containers.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&child_name).cloned()
    };
    if let Some(h) = existing {
        let p = h.as_ptr();
        com_call_add_ref(p);
        drop(h);
        std::ptr::write_unaligned(out, p);
        return S_OK;
    }
    if disposition == CREATE_DISPOSITION_EXISTING {
        return 0x8007_0002u32 as i32;
    }
    let created = RetainedCom::from_owned(create_container(child_name.clone(), inner.locality));
    let winner: Result<Arc<RetainedCom>, (Arc<RetainedCom>, Arc<RetainedCom>)> = {
        let mut guard = inner.containers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(other) = guard.get(&child_name).cloned() {
            Err((other, created))
        } else {
            let keep_alive = Arc::clone(&created);
            guard.insert(child_name, created);
            Ok(keep_alive)
        }
    };
    match winner {
        Ok(h) => {
            let p = h.as_ptr();
            com_call_add_ref(p);
            drop(h);
            std::ptr::write_unaligned(out, p);
            S_OK
        }
        Err((existing_h, unused_created)) => {
            drop(unused_created);
            let p = existing_h.as_ptr();
            com_call_add_ref(p);
            drop(existing_h);
            std::ptr::write_unaligned(out, p);
            S_OK
        }
    }
}
unsafe extern "win64" fn container_delete_container(
    this: *mut ComObj<AppDataContainerData>,
    name: usize,
) -> HRESULT {
    let child_name = hstring_to_rust(name);
    let removed: Option<Arc<RetainedCom>> = {
        let mut guard = ComObj::inner(this).containers.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&child_name)
    };
    drop(removed);
    S_OK
}

unsafe fn create_container(name: String, locality: i32) -> *mut c_void {
    let vtbl = register_vtable_once(&CONTAINER_VTBL, || {
        [
            container_qi as *const () as usize,
            com_add_ref::<AppDataContainerData> as *const () as usize,
            com_release::<AppDataContainerData> as *const () as usize,
            container_get_iids as *const () as usize,
            container_get_class_name as *const () as usize,
            container_get_trust_level as *const () as usize,
            container_get_name as *const () as usize,
            container_get_locality as *const () as usize,
            container_get_values as *const () as usize,
            container_get_containers as *const () as usize,
            container_create_container as *const () as usize,
            container_delete_container as *const () as usize,
        ]
    });
    let values = create_property_set();
    ComObj::new(
        vtbl,
        AppDataContainerData {
            name,
            locality,
            values_ptr: values as usize,
            containers: Mutex::new(HashMap::new()),
        },
    ) as *mut c_void
}

// ============================================================================
// IApplicationData
// ============================================================================

struct ApplicationDataState {
    version: AtomicU32,
    next_token: AtomicI64,
    handlers: Mutex<HashMap<i64, Arc<RetainedCom>>>,
    local_settings: usize,
    roaming_settings: usize,
}

impl Drop for ApplicationDataState {
    fn drop(&mut self) {
        if self.local_settings != 0 {
            unsafe { com_call_release(self.local_settings as *mut c_void) };
        }
        if self.roaming_settings != 0 {
            unsafe { com_call_release(self.roaming_settings as *mut c_void) };
        }
        let to_release: Vec<Arc<RetainedCom>> = {
            let mut guard = self.handlers.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        drop(to_release);
    }
}

static APP_DATA_VTBL: OnceLock<[usize; 19]> = OnceLock::new();

fn app_data_folder_path(subdir: &str) -> String {
    let win_path = format!("{}\\{}", user_vfs_base(), subdir);
    if let Some(host) = crate::path::to_host(&win_path) {
        let _ = std::fs::create_dir_all(&host);
    }
    win_path
}

unsafe extern "win64" fn app_data_qi(
    this: *mut ComObj<ApplicationDataState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IApplicationData])
}
unsafe extern "win64" fn app_data_get_iids(
    _this: *mut ComObj<ApplicationDataState>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IApplicationData])
}
unsafe extern "win64" fn app_data_get_class_name(
    _this: *mut ComObj<ApplicationDataState>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_APPLICATION_DATA)
}
unsafe extern "win64" fn app_data_get_trust_level(
    _this: *mut ComObj<ApplicationDataState>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn app_data_get_version(
    this: *mut ComObj<ApplicationDataState>,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).version.load(Ordering::Relaxed));
    S_OK
}
unsafe extern "win64" fn app_data_set_version_async(
    _this: *mut ComObj<ApplicationDataState>,
    _version: u32,
    _handler: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn app_data_clear_all_async(
    _this: *mut ComObj<ApplicationDataState>,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn app_data_clear_async(
    _this: *mut ComObj<ApplicationDataState>,
    _locality: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn app_data_get_local_settings(
    this: *mut ComObj<ApplicationDataState>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let p = ComObj::inner(this).local_settings as *mut c_void;
    com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn app_data_get_roaming_settings(
    this: *mut ComObj<ApplicationDataState>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let p = ComObj::inner(this).roaming_settings as *mut c_void;
    com_call_add_ref(p);
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn app_data_get_local_folder(
    _this: *mut ComObj<ApplicationDataState>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let folder = create_storage_folder(app_data_folder_path("AppData\\Local\\App"));
    let mut iface = std::ptr::null_mut();
    let hr = com_call_qi(folder, &IID_IStorageFolder, &mut iface);
    com_call_release(folder);
    if hr == S_OK {
        std::ptr::write_unaligned(out, iface);
    }
    hr
}
unsafe extern "win64" fn app_data_get_roaming_folder(
    _this: *mut ComObj<ApplicationDataState>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let folder = create_storage_folder(app_data_folder_path("AppData\\Roaming\\App"));
    let mut iface = std::ptr::null_mut();
    let hr = com_call_qi(folder, &IID_IStorageFolder, &mut iface);
    com_call_release(folder);
    if hr == S_OK {
        std::ptr::write_unaligned(out, iface);
    }
    hr
}
unsafe extern "win64" fn app_data_get_temporary_folder(
    _this: *mut ComObj<ApplicationDataState>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let folder = create_storage_folder(app_data_folder_path("AppData\\Local\\Temp\\App"));
    let mut iface = std::ptr::null_mut();
    let hr = com_call_qi(folder, &IID_IStorageFolder, &mut iface);
    com_call_release(folder);
    if hr == S_OK {
        std::ptr::write_unaligned(out, iface);
    }
    hr
}
unsafe extern "win64" fn app_data_add_data_changed(
    this: *mut ComObj<ApplicationDataState>,
    handler: *mut c_void,
    out_token: *mut i64,
) -> HRESULT {
    if out_token.is_null() {
        return E_POINTER;
    }
    if handler.is_null() {
        return E_INVALIDARG;
    }
    let retained = RetainedCom::retain(handler);
    let inner = ComObj::inner(this);
    let token = inner.next_token.fetch_add(1, Ordering::Relaxed);
    {
        let mut guard = inner.handlers.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(token, retained);
    }
    std::ptr::write_unaligned(out_token, token);
    S_OK
}
unsafe extern "win64" fn app_data_remove_data_changed(
    this: *mut ComObj<ApplicationDataState>,
    token: i64,
) -> HRESULT {
    let removed: Option<Arc<RetainedCom>> = {
        let mut guard = ComObj::inner(this).handlers.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&token)
    };
    drop(removed);
    S_OK
}
unsafe extern "win64" fn app_data_signal_data_changed(
    _this: *mut ComObj<ApplicationDataState>,
) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn app_data_get_roaming_storage_quota(
    _this: *mut ComObj<ApplicationDataState>,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ROAMING_STORAGE_QUOTA_KB);
    S_OK
}

unsafe fn create_application_data() -> *mut c_void {
    let vtbl = register_vtable_once(&APP_DATA_VTBL, || {
        [
            app_data_qi as *const () as usize,
            com_add_ref::<ApplicationDataState> as *const () as usize,
            com_release::<ApplicationDataState> as *const () as usize,
            app_data_get_iids as *const () as usize,
            app_data_get_class_name as *const () as usize,
            app_data_get_trust_level as *const () as usize,
            app_data_get_version as *const () as usize,
            app_data_set_version_async as *const () as usize,
            app_data_clear_all_async as *const () as usize,
            app_data_clear_async as *const () as usize,
            app_data_get_local_settings as *const () as usize,
            app_data_get_roaming_settings as *const () as usize,
            app_data_get_local_folder as *const () as usize,
            app_data_get_roaming_folder as *const () as usize,
            app_data_get_temporary_folder as *const () as usize,
            app_data_add_data_changed as *const () as usize,
            app_data_remove_data_changed as *const () as usize,
            app_data_signal_data_changed as *const () as usize,
            app_data_get_roaming_storage_quota as *const () as usize,
        ]
    });
    let local_settings = create_container(String::new(), LOCALITY_LOCAL);
    let roaming_settings = create_container(String::new(), LOCALITY_ROAMING);
    ComObj::new(
        vtbl,
        ApplicationDataState {
            version: AtomicU32::new(0),
            next_token: AtomicI64::new(1),
            handlers: Mutex::new(HashMap::new()),
            local_settings: local_settings as usize,
            roaming_settings: roaming_settings as usize,
        },
    ) as *mut c_void
}

// ============================================================================
// ApplicationData Activation Factory (IActivationFactory + IApplicationDataStatics)
// ============================================================================

#[repr(C)]
struct AppDataFactory {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refcount: AtomicU32,
}

static FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static STATICS_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static FACTORY_SINGLETON: OnceLock<usize> = OnceLock::new();
static CURRENT_APPDATA: OnceLock<usize> = OnceLock::new();

impl AppDataFactory {
    unsafe fn from_factory(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_statics(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_statics)) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface_ptr = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_factory) as *mut c_void
        } else if iid == IID_IApplicationDataStatics {
            std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface_ptr);
        S_OK
    }
}

unsafe extern "win64" fn factory_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AppDataFactory::qi_impl(AppDataFactory::from_factory(this), riid, ppv)
}
unsafe extern "win64" fn factory_add_ref(this: *mut c_void) -> u32 {
    (*AppDataFactory::from_factory(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn factory_release(this: *mut c_void) -> u32 {
    (*AppDataFactory::from_factory(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn factory_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IApplicationDataStatics])
}
unsafe extern "win64" fn factory_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_APPLICATION_DATA)
}
unsafe extern "win64" fn factory_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn factory_activate_instance(
    _this: *mut c_void,
    instance: *mut *mut c_void,
) -> HRESULT {
    if !instance.is_null() {
        write_null_out(instance);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn statics_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AppDataFactory::qi_impl(AppDataFactory::from_statics(this), riid, ppv)
}
unsafe extern "win64" fn statics_add_ref(this: *mut c_void) -> u32 {
    (*AppDataFactory::from_statics(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn statics_release(this: *mut c_void) -> u32 {
    (*AppDataFactory::from_statics(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn statics_get_current(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let current = *CURRENT_APPDATA.get_or_init(|| create_application_data() as usize)
        as *mut c_void;
    com_call_add_ref(current);
    std::ptr::write_unaligned(out, current);
    S_OK
}

fn factory_instance() -> *mut c_void {
    *FACTORY_SINGLETON.get_or_init(|| {
        let vtbl_f = register_vtable_once(&FACTORY_VTBL, || {
            [
                factory_qi as *const () as usize,
                factory_add_ref as *const () as usize,
                factory_release as *const () as usize,
                factory_get_iids as *const () as usize,
                factory_get_class_name as *const () as usize,
                factory_get_trust_level as *const () as usize,
                factory_activate_instance as *const () as usize,
            ]
        });
        let vtbl_s = register_vtable_once(&STATICS_VTBL, || {
            [
                statics_qi as *const () as usize,
                statics_add_ref as *const () as usize,
                statics_release as *const () as usize,
                factory_get_iids as *const () as usize,
                factory_get_class_name as *const () as usize,
                factory_get_trust_level as *const () as usize,
                statics_get_current as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(AppDataFactory {
            vtbl_factory: vtbl_f,
            vtbl_statics: vtbl_s,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    if class_name == RC_APPLICATION_DATA {
        Some(com_call_qi(factory_instance(), riid, ppv))
    } else {
        None
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.storage.applicationdata.spec)
// ============================================================================

pub unsafe extern "win64" fn CleanupTemporaryState(_reserved: *mut c_void) -> HRESULT {
    if let Some(temp_dir) =
        crate::path::to_host(&format!("{}\\AppData\\Local\\Temp\\App", user_vfs_base()))
    {
        if let Ok(entries) = std::fs::read_dir(&temp_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let _ = std::fs::remove_dir_all(&p);
                } else {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }
    S_OK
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
    use crate::com::com_call_slot;
    use crate::misc::combase::WindowsDeleteString;
    use crate::misc::windows_storage::IID_IStorageItem;

    #[test]
    fn application_data_folders_and_settings() {
        unsafe {
            let cls = rust_to_hstring(RC_APPLICATION_DATA).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IApplicationDataStatics, &mut statics), S_OK);

            // IApplicationDataStatics::get_Current (slot 6)
            let mut app_data: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(statics, 6, &mut app_data as *mut _ as u64, 0, 0), S_OK);
            assert!(!app_data.is_null());

            // get_Version (slot 6)
            let mut ver = 99u32;
            assert_eq!(com_call_slot(app_data, 6, &mut ver as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(ver, 0);

            // get_LocalFolder (12), get_RoamingFolder (13), get_TemporaryFolder (14)
            for (slot, expected_part) in [
                (12usize, "AppData\\Local\\App"),
                (13usize, "AppData\\Roaming\\App"),
                (14usize, "AppData\\Local\\Temp\\App"),
            ] {
                let mut folder = std::ptr::null_mut();
                assert_eq!(com_call_slot(app_data, slot, &mut folder as *mut _ as u64, 0, 0), S_OK);
                let mut item = std::ptr::null_mut();
                assert_eq!(com_call_qi(folder, &IID_IStorageItem, &mut item), S_OK);
                let mut path_hs = 0usize;
                assert_eq!(com_call_slot(item, 12, &mut path_hs as *mut _ as u64, 0, 0), S_OK);
                let path_s = hstring_to_rust(path_hs);
                assert!(path_s.contains(expected_part), "unexpected path: {path_s}");
                WindowsDeleteString(path_hs);
                com_call_release(item);
                com_call_release(folder);
            }

            // get_LocalSettings (slot 10) -> Values map + CreateContainer/DeleteContainer
            let mut settings = std::ptr::null_mut();
            assert_eq!(com_call_slot(app_data, 10, &mut settings as *mut _ as u64, 0, 0), S_OK);

            let mut values = std::ptr::null_mut();
            assert_eq!(com_call_slot(settings, 8, &mut values as *mut _ as u64, 0, 0), S_OK);

            let mut map = std::ptr::null_mut();
            assert_eq!(com_call_qi(values, &IID_IMap_HSTRING_IInspectable, &mut map), S_OK);
            let k = rust_to_hstring("volume").unwrap();
            let mut replaced = 1u8;
            assert_eq!(
                com_call_slot(map, 10, k as u64, app_data as u64, &mut replaced as *mut _ as u64),
                S_OK
            );
            assert_eq!(replaced, 0);

            let mut has = 0u8;
            assert_eq!(com_call_slot(map, 8, k as u64, &mut has as *mut _ as u64, 0), S_OK);
            assert_eq!(has, 1);

            let mut looked_up = std::ptr::null_mut();
            assert_eq!(com_call_slot(map, 6, k as u64, &mut looked_up as *mut _ as u64, 0), S_OK);
            assert_eq!(looked_up, app_data);
            com_call_release(looked_up);

            assert_eq!(com_call_slot(map, 11, k as u64, 0, 0), S_OK);
            WindowsDeleteString(k);

            // CreateContainer (slot 10) & DeleteContainer (slot 11)
            let cname = rust_to_hstring("Graphics").unwrap();
            let mut child: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(settings, 10, cname as u64, 0, &mut child as *mut _ as u64),
                S_OK
            );
            assert!(!child.is_null());
            com_call_release(child);
            assert_eq!(com_call_slot(settings, 11, cname as u64, 0, 0), S_OK);
            WindowsDeleteString(cname);

            // get_RoamingStorageQuota (slot 18)
            let mut quota = 0u64;
            assert_eq!(com_call_slot(app_data, 18, &mut quota as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(quota, ROAMING_STORAGE_QUOTA_KB);

            com_call_release(map);
            com_call_release(values);
            com_call_release(settings);
            com_call_release(app_data);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn property_set_concurrent_lookup_view_insert_remove_clear() {
        struct TrackedVal {
            drops: Arc<AtomicU32>,
        }
        impl Drop for TrackedVal {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        static TRACKED_VAL_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        unsafe extern "win64" fn tv_qi(
            this: *mut ComObj<TrackedVal>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject])
        }
        unsafe extern "win64" fn tv_iids(
            _this: *mut ComObj<TrackedVal>,
            c: *mut u32,
            i: *mut *mut Guid,
        ) -> HRESULT {
            write_iids(c, i, &[])
        }
        unsafe extern "win64" fn tv_name(
            _this: *mut ComObj<TrackedVal>,
            o: *mut usize,
        ) -> HRESULT {
            write_hstring(o, "Test.TrackedVal")
        }
        unsafe extern "win64" fn tv_trust(
            _this: *mut ComObj<TrackedVal>,
            o: *mut i32,
        ) -> HRESULT {
            write_trust_level(o)
        }
        let tv_vtbl = register_vtable_once(&TRACKED_VAL_VTBL, || {
            [
                tv_qi as *const () as usize,
                com_add_ref::<TrackedVal> as *const () as usize,
                com_release::<TrackedVal> as *const () as usize,
                tv_iids as *const () as usize,
                tv_name as *const () as usize,
                tv_trust as *const () as usize,
            ]
        });

        unsafe {
            let pset = create_property_set();
            let mut map: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(pset, &IID_IMap_HSTRING_IInspectable, &mut map), S_OK);
            com_call_release(pset);

            let drops = Arc::new(AtomicU32::new(0));
            let created = Arc::new(AtomicU32::new(0));

            // Writer thread hammers Insert (replace), Remove, Clear with fresh COM objects.
            com_call_add_ref(map);
            let map_w = map as usize;
            let drops_w = Arc::clone(&drops);
            let created_w = Arc::clone(&created);
            let vtbl_addr = tv_vtbl as usize;
            let writer = std::thread::spawn(move || {
                let m = map_w as *mut c_void;
                let vtbl = vtbl_addr as *const usize;
                let keys = ["alpha", "beta", "gamma", "delta"];
                for iter in 0..80usize {
                    let k = rust_to_hstring(keys[iter % keys.len()]).unwrap();
                    let val = ComObj::new(vtbl, TrackedVal { drops: Arc::clone(&drops_w) })
                        as *mut c_void;
                    created_w.fetch_add(1, Ordering::SeqCst);
                    let mut replaced = 0u8;
                    assert_eq!(
                        com_call_slot(m, 10, k as u64, val as u64, &mut replaced as *mut _ as u64),
                        S_OK
                    );
                    com_call_release(val);
                    if iter % 3 == 0 {
                        let _ = com_call_slot(m, 11, k as u64, 0, 0); // Remove
                    }
                    if iter % 11 == 0 {
                        assert_eq!(com_call_slot(m, 12, 0, 0, 0), S_OK); // Clear
                    }
                    WindowsDeleteString(k);
                }
                com_call_release(m);
            });

            // Reader thread hammers Lookup and GetView concurrently.
            com_call_add_ref(map);
            let map_r = map as usize;
            let reader = std::thread::spawn(move || {
                let m = map_r as *mut c_void;
                let keys = ["alpha", "beta", "gamma", "delta"];
                for iter in 0..120usize {
                    let k = rust_to_hstring(keys[iter % keys.len()]).unwrap();
                    let mut found: *mut c_void = std::ptr::null_mut();
                    let hr = com_call_slot(m, 6, k as u64, &mut found as *mut _ as u64, 0);
                    if hr == S_OK && !found.is_null() {
                        com_call_release(found);
                    }
                    let mut view: *mut c_void = std::ptr::null_mut();
                    assert_eq!(com_call_slot(m, 9, &mut view as *mut _ as u64, 0, 0), S_OK);
                    let mut vfound: *mut c_void = std::ptr::null_mut();
                    let vhr = com_call_slot(view, 6, k as u64, &mut vfound as *mut _ as u64, 0);
                    if vhr == S_OK && !vfound.is_null() {
                        com_call_release(vfound);
                    }
                    com_call_release(view);
                    WindowsDeleteString(k);
                }
                com_call_release(m);
            });

            writer.join().unwrap();
            reader.join().unwrap();
            com_call_release(map);

            assert_eq!(
                drops.load(Ordering::SeqCst),
                created.load(Ordering::SeqCst),
                "every inserted COM value must be cleanly released without UAF or leak"
            );
        }
    }

    #[test]
    fn container_concurrent_create_and_delete() {
        unsafe {
            let parent = create_container("Root".to_string(), LOCALITY_LOCAL);
            let mut handles = Vec::new();

            // 2 creator threads racing on overlapping names + 1 deleter thread
            for t in 0..2usize {
                com_call_add_ref(parent);
                let p_addr = parent as usize;
                handles.push(std::thread::spawn(move || {
                    let p = p_addr as *mut c_void;
                    let names = ["Audio", "Video", "Input", "Controls"];
                    for i in 0..80usize {
                        let nm_str = names[(i + t) % names.len()];
                        let nm = rust_to_hstring(nm_str).unwrap();
                        let mut child: *mut c_void = std::ptr::null_mut();
                        assert_eq!(
                            com_call_slot(p, 10, nm as u64, 0, &mut child as *mut _ as u64),
                            S_OK
                        );
                        assert!(!child.is_null());
                        // Exercise returned COM pointer to confirm it is live.
                        let mut got_name: usize = 0;
                        assert_eq!(
                            com_call_slot(child, 6, &mut got_name as *mut _ as u64, 0, 0),
                            S_OK
                        );
                        assert_eq!(hstring_to_rust(got_name), nm_str);
                        WindowsDeleteString(got_name);
                        com_call_release(child);
                        WindowsDeleteString(nm);
                    }
                    com_call_release(p);
                }));
            }

            com_call_add_ref(parent);
            let p_del = parent as usize;
            handles.push(std::thread::spawn(move || {
                let p = p_del as *mut c_void;
                let names = ["Audio", "Video", "Input", "Controls"];
                for i in 0..100usize {
                    let nm = rust_to_hstring(names[i % names.len()]).unwrap();
                    assert_eq!(com_call_slot(p, 11, nm as u64, 0, 0), S_OK);
                    WindowsDeleteString(nm);
                }
                com_call_release(p);
            }));

            for h in handles {
                h.join().unwrap();
            }
            com_call_release(parent);
        }
    }

    #[test]
    fn unknown_class_and_exports_table() {
        unsafe {
            let bad = rust_to_hstring("Windows.Storage.DoesNotExist").unwrap();
            let mut out = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(bad, &mut out), CLASS_E_CLASSNOTAVAILABLE);
            assert!(out.is_null());
            WindowsDeleteString(bad);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            assert_eq!(CleanupTemporaryState(std::ptr::null_mut()), S_OK);
        }
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_storage_applicationdata.dll")
            .expect("windows_storage_applicationdata.dll missing");
        for sym in [
            "CleanupTemporaryState",
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
