//! comcat.dll: COM Component Category Manager (`CLSID_StdComponentCategoriesMgr`,
//! `ICatRegister`, `ICatInformation`, `IEnumGUID`, `IEnumCATEGORYINFO`).
//!
//! Ported from Wine 11.23 dlls/comcat/ and dlls/ole32/comcat.c (LGPL-2.1-or-later).

use crate::com::{self, com_add_ref, com_release, guid, qi_helper, ComObj, Guid, IID_IClassFactory, IID_IUnknown};
use crate::misc::ole32;
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub(crate) const CLSID_STD_COMPONENT_CATEGORIES_MGR: Guid =
    guid("0002e005-0000-0000-c000-000000000046");
pub(crate) const IID_IENUM_GUID: Guid = guid("0002e000-0000-0000-c000-000000000046");
pub(crate) const IID_IENUM_CATEGORYINFO: Guid = guid("0002e011-0000-0000-c000-000000000046");
pub(crate) const IID_ICAT_REGISTER: Guid = guid("0002e012-0000-0000-c000-000000000046");
pub(crate) const IID_ICAT_INFORMATION: Guid = guid("0002e013-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CAT_E_CATIDNOEXIST: HRESULT = 0x8004_0160u32 as i32;
const CAT_E_NODESCRIPTION: HRESULT = 0x8004_0161u32 as i32;

const WILDCARD_CATEGORIES: u32 = 0xFFFF_FFFF;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CategoryInfo {
    pub catid: Guid,
    pub lcid: u32,
    pub sz_description: [u16; 128],
}
const _: () = assert!(std::mem::size_of::<CategoryInfo>() == 276);

#[derive(Default)]
struct CategoryStore {
    /// CATID -> (LCID -> description)
    categories: HashMap<Guid, HashMap<u32, String>>,
    /// CLSID -> implemented CATIDs
    class_impl: HashMap<Guid, HashSet<Guid>>,
    /// CLSID -> required CATIDs
    class_req: HashMap<Guid, HashSet<Guid>>,
}

fn cat_store() -> &'static Mutex<CategoryStore> {
    static STORE: OnceLock<Mutex<CategoryStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(CategoryStore::default()))
}

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// IEnumGUID (7 vtable slots)
// ---------------------------------------------------------------------------

struct EnumGuidState {
    items: Vec<Guid>,
    pos: Mutex<usize>,
}

fn enum_guid_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            eg_qi as *const () as usize,
            com_add_ref::<EnumGuidState> as *const () as usize,
            eg_release as *const () as usize,
            eg_next as *const () as usize,
            eg_skip as *const () as usize,
            eg_reset as *const () as usize,
            eg_clone as *const () as usize,
        ]
    })
}

fn new_enum_guid(items: Vec<Guid>, pos: usize) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(
        enum_guid_vtbl(),
        EnumGuidState {
            items,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void
}

unsafe extern "win64" fn eg_qi(
    this: *mut ComObj<EnumGuidState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_GUID])
}

unsafe extern "win64" fn eg_release(this: *mut ComObj<EnumGuidState>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn eg_next(
    this: *mut ComObj<EnumGuidState>,
    celt: u32,
    rgelt: *mut Guid,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 0 && rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *pos < st.items.len() {
        std::ptr::write_unaligned(rgelt.add(fetched as usize), st.items[*pos]);
        *pos += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn eg_skip(this: *mut ComObj<EnumGuidState>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = st.items.len().saturating_sub(*pos);
    let step = (celt as usize).min(rem);
    *pos += step;
    if step == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn eg_reset(this: *mut ComObj<EnumGuidState>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn eg_clone(
    this: *mut ComObj<EnumGuidState>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || ppenum.is_null() {
        return E_POINTER;
    }
    let st = &(*this).inner;
    let cur = *st.pos.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(ppenum, new_enum_guid(st.items.clone(), cur));
    S_OK
}

// ---------------------------------------------------------------------------
// IEnumCATEGORYINFO (7 vtable slots)
// ---------------------------------------------------------------------------

struct EnumCatInfoState {
    items: Vec<CategoryInfo>,
    pos: Mutex<usize>,
}

fn enum_catinfo_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            eci_qi as *const () as usize,
            com_add_ref::<EnumCatInfoState> as *const () as usize,
            eci_release as *const () as usize,
            eci_next as *const () as usize,
            eci_skip as *const () as usize,
            eci_reset as *const () as usize,
            eci_clone as *const () as usize,
        ]
    })
}

fn new_enum_catinfo(items: Vec<CategoryInfo>, pos: usize) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(
        enum_catinfo_vtbl(),
        EnumCatInfoState {
            items,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void
}

unsafe extern "win64" fn eci_qi(
    this: *mut ComObj<EnumCatInfoState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_CATEGORYINFO])
}

unsafe extern "win64" fn eci_release(this: *mut ComObj<EnumCatInfoState>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn eci_next(
    this: *mut ComObj<EnumCatInfoState>,
    celt: u32,
    rgelt: *mut CategoryInfo,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 0 && rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *pos < st.items.len() {
        std::ptr::write_unaligned(rgelt.add(fetched as usize), st.items[*pos]);
        *pos += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn eci_skip(this: *mut ComObj<EnumCatInfoState>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = st.items.len().saturating_sub(*pos);
    let step = (celt as usize).min(rem);
    *pos += step;
    if step == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn eci_reset(this: *mut ComObj<EnumCatInfoState>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn eci_clone(
    this: *mut ComObj<EnumCatInfoState>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || ppenum.is_null() {
        return E_POINTER;
    }
    let st = &(*this).inner;
    let cur = *st.pos.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(ppenum, new_enum_catinfo(st.items.clone(), cur));
    S_OK
}

// ---------------------------------------------------------------------------
// StdComponentCategoriesMgr — dual-interface (ICatRegister + ICatInformation)
// ---------------------------------------------------------------------------

#[repr(C)]
struct CatMgrObj {
    vtbl_reg: *const usize,
    vtbl_info: *const usize,
    refs: AtomicU32,
}

fn cat_register_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            reg_qi as *const () as usize,
            reg_add_ref as *const () as usize,
            reg_release as *const () as usize,
            reg_register_categories as *const () as usize,
            reg_unregister_categories as *const () as usize,
            reg_register_class_impl as *const () as usize,
            reg_unregister_class_impl as *const () as usize,
            reg_register_class_req as *const () as usize,
            reg_unregister_class_req as *const () as usize,
        ]
    })
}

fn cat_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            info_qi as *const () as usize,
            info_add_ref as *const () as usize,
            info_release as *const () as usize,
            info_enum_categories as *const () as usize,
            info_get_category_desc as *const () as usize,
            info_enum_classes_of_categories as *const () as usize,
            info_is_class_of_categories as *const () as usize,
            info_enum_impl_categories_of_class as *const () as usize,
            info_enum_req_categories_of_class as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn mgr_from_info(iface: *mut c_void) -> *mut CatMgrObj {
    (iface as *mut u8).sub(std::mem::size_of::<*const usize>()) as *mut CatMgrObj
}

unsafe fn mgr_qi_base(base: *mut CatMgrObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if base.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = Guid::read(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_ICAT_REGISTER {
        (*base).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_ICAT_INFORMATION {
        (*base).refs.fetch_add(1, Ordering::AcqRel);
        let p = &raw mut (*base).vtbl_info as *mut c_void;
        std::ptr::write_unaligned(ppv, p);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe fn mgr_add_ref_base(base: *mut CatMgrObj) -> u32 {
    if base.is_null() {
        return 0;
    }
    (*base).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn mgr_release_base(base: *mut CatMgrObj) -> u32 {
    if base.is_null() {
        return 0;
    }
    let prev = (*base).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(base));
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn reg_qi(
    this: *mut CatMgrObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    mgr_qi_base(this, riid, ppv)
}

unsafe extern "win64" fn reg_add_ref(this: *mut CatMgrObj) -> u32 {
    mgr_add_ref_base(this)
}

unsafe extern "win64" fn reg_release(this: *mut CatMgrObj) -> u32 {
    mgr_release_base(this)
}

unsafe extern "win64" fn info_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    mgr_qi_base(mgr_from_info(this), riid, ppv)
}

unsafe extern "win64" fn info_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    mgr_add_ref_base(mgr_from_info(this))
}

unsafe extern "win64" fn info_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    mgr_release_base(mgr_from_info(this))
}

// --- ICatRegister methods ---

unsafe extern "win64" fn reg_register_categories(
    _this: *mut CatMgrObj,
    c_categories: u32,
    rg_category_info: *const CategoryInfo,
) -> HRESULT {
    if c_categories > 0 && rg_category_info.is_null() {
        return E_POINTER;
    }
    let mut store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..(c_categories as usize) {
        let ci = std::ptr::read_unaligned(rg_category_info.add(i));
        let desc_len = ci
            .sz_description
            .iter()
            .position(|&u| u == 0)
            .unwrap_or(ci.sz_description.len());
        let desc = String::from_utf16_lossy(&ci.sz_description[..desc_len]);
        store
            .categories
            .entry(ci.catid)
            .or_default()
            .insert(ci.lcid, desc);
    }
    S_OK
}

unsafe extern "win64" fn reg_unregister_categories(
    _this: *mut CatMgrObj,
    c_categories: u32,
    rgcatid: *const Guid,
) -> HRESULT {
    if c_categories > 0 && rgcatid.is_null() {
        return E_POINTER;
    }
    let mut store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..(c_categories as usize) {
        let g = std::ptr::read_unaligned(rgcatid.add(i));
        store.categories.remove(&g);
    }
    S_OK
}

unsafe extern "win64" fn reg_register_class_impl(
    _this: *mut CatMgrObj,
    rclsid: *const Guid,
    c_categories: u32,
    rgcatid: *const Guid,
) -> HRESULT {
    let Some(clsid) = Guid::read(rclsid) else {
        return E_POINTER;
    };
    if c_categories > 0 && rgcatid.is_null() {
        return E_POINTER;
    }
    let mut store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    let set = store.class_impl.entry(clsid).or_default();
    for i in 0..(c_categories as usize) {
        set.insert(std::ptr::read_unaligned(rgcatid.add(i)));
    }
    S_OK
}

unsafe extern "win64" fn reg_unregister_class_impl(
    _this: *mut CatMgrObj,
    rclsid: *const Guid,
    c_categories: u32,
    rgcatid: *const Guid,
) -> HRESULT {
    let Some(clsid) = Guid::read(rclsid) else {
        return E_POINTER;
    };
    if c_categories > 0 && rgcatid.is_null() {
        return E_POINTER;
    }
    let mut store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = store.class_impl.get_mut(&clsid) {
        for i in 0..(c_categories as usize) {
            set.remove(&std::ptr::read_unaligned(rgcatid.add(i)));
        }
    }
    S_OK
}

unsafe extern "win64" fn reg_register_class_req(
    _this: *mut CatMgrObj,
    rclsid: *const Guid,
    c_categories: u32,
    rgcatid: *const Guid,
) -> HRESULT {
    let Some(clsid) = Guid::read(rclsid) else {
        return E_POINTER;
    };
    if c_categories > 0 && rgcatid.is_null() {
        return E_POINTER;
    }
    let mut store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    let set = store.class_req.entry(clsid).or_default();
    for i in 0..(c_categories as usize) {
        set.insert(std::ptr::read_unaligned(rgcatid.add(i)));
    }
    S_OK
}

unsafe extern "win64" fn reg_unregister_class_req(
    _this: *mut CatMgrObj,
    rclsid: *const Guid,
    c_categories: u32,
    rgcatid: *const Guid,
) -> HRESULT {
    let Some(clsid) = Guid::read(rclsid) else {
        return E_POINTER;
    };
    if c_categories > 0 && rgcatid.is_null() {
        return E_POINTER;
    }
    let mut store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = store.class_req.get_mut(&clsid) {
        for i in 0..(c_categories as usize) {
            set.remove(&std::ptr::read_unaligned(rgcatid.add(i)));
        }
    }
    S_OK
}

// --- ICatInformation methods ---

fn pick_category_desc<'a>(descs: &'a HashMap<u32, String>, lcid: u32) -> Option<(u32, &'a str)> {
    if let Some(s) = descs.get(&lcid) {
        return Some((lcid, s.as_str()));
    }
    let primary = lcid & 0x3FF;
    if let Some((&k, s)) = descs.iter().find(|(&k, _)| (k & 0x3FF) == primary) {
        return Some((k, s.as_str()));
    }
    if let Some(s) = descs.get(&0x0409) {
        return Some((0x0409, s.as_str()));
    }
    descs.iter().next().map(|(&k, s)| (k, s.as_str()))
}

fn class_matches_categories(
    store: &CategoryStore,
    clsid: &Guid,
    impl_filter: Option<&[Guid]>,
    req_filter: Option<&[Guid]>,
) -> bool {
    if let Some(req_impl) = impl_filter {
        if !req_impl.is_empty() {
            let Some(has_impl) = store.class_impl.get(clsid) else {
                return false;
            };
            if !req_impl.iter().any(|c| has_impl.contains(c)) {
                return false;
            }
        }
    }
    if let Some(allowed_req) = req_filter {
        if let Some(has_req) = store.class_req.get(clsid) {
            if !has_req.iter().all(|c| allowed_req.contains(c)) {
                return false;
            }
        }
    }
    true
}

unsafe fn read_guid_slice(count: u32, ptr: *const Guid) -> Result<Option<Vec<Guid>>, HRESULT> {
    if count == WILDCARD_CATEGORIES {
        return Ok(None);
    }
    if count > 0 && ptr.is_null() {
        return Err(E_POINTER);
    }
    let mut out = Vec::with_capacity((count as usize).min(4096));
    for i in 0..(count as usize) {
        out.push(std::ptr::read_unaligned(ptr.add(i)));
    }
    Ok(Some(out))
}

unsafe extern "win64" fn info_enum_categories(
    _this: *mut c_void,
    lcid: u32,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    let store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for (&catid, descs) in &store.categories {
        let (eff_lcid, desc) = pick_category_desc(descs, lcid).unwrap_or((lcid, ""));
        let mut buf = [0u16; 128];
        let units: Vec<u16> = desc.encode_utf16().take(127).collect();
        buf[..units.len()].copy_from_slice(&units);
        out.push(CategoryInfo {
            catid,
            lcid: eff_lcid,
            sz_description: buf,
        });
    }
    drop(store);
    std::ptr::write_unaligned(ppenum, new_enum_catinfo(out, 0));
    S_OK
}

unsafe extern "win64" fn info_get_category_desc(
    _this: *mut c_void,
    rcatid: *const Guid,
    lcid: u32,
    psz_desc: *mut LPWSTR,
) -> HRESULT {
    if psz_desc.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(psz_desc, std::ptr::null_mut());
    let Some(catid) = Guid::read(rcatid) else {
        return E_POINTER;
    };
    let desc = {
        let store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
        let Some(descs) = store.categories.get(&catid) else {
            return CAT_E_CATIDNOEXIST;
        };
        match pick_category_desc(descs, lcid) {
            Some((_, s)) => s.to_string(),
            None => return CAT_E_NODESCRIPTION,
        }
    };
    let units = crate::strings::to_wide_z(&desc);
    let mem = ole32::CoTaskMemAlloc(units.len() * 2) as LPWSTR;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), u);
    }
    std::ptr::write_unaligned(psz_desc, mem);
    S_OK
}

unsafe extern "win64" fn info_enum_classes_of_categories(
    _this: *mut c_void,
    c_implemented: u32,
    rgcatid_impl: *const Guid,
    c_required: u32,
    rgcatid_req: *const Guid,
    ppenum_clsid: *mut *mut c_void,
) -> HRESULT {
    if ppenum_clsid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppenum_clsid, std::ptr::null_mut());
    let impl_filter = match read_guid_slice(c_implemented, rgcatid_impl) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let req_filter = match read_guid_slice(c_required, rgcatid_req) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let matched: Vec<Guid> = {
        let store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
        let mut all_clsids: HashSet<Guid> = store.class_impl.keys().copied().collect();
        all_clsids.extend(store.class_req.keys().copied());
        all_clsids
            .into_iter()
            .filter(|c| {
                class_matches_categories(&store, c, impl_filter.as_deref(), req_filter.as_deref())
            })
            .collect()
    };
    std::ptr::write_unaligned(ppenum_clsid, new_enum_guid(matched, 0));
    S_OK
}

unsafe extern "win64" fn info_is_class_of_categories(
    _this: *mut c_void,
    rclsid: *const Guid,
    c_implemented: u32,
    rgcatid_impl: *const Guid,
    c_required: u32,
    rgcatid_req: *const Guid,
) -> HRESULT {
    let Some(clsid) = Guid::read(rclsid) else {
        return E_POINTER;
    };
    let impl_filter = match read_guid_slice(c_implemented, rgcatid_impl) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let req_filter = match read_guid_slice(c_required, rgcatid_req) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
    if class_matches_categories(&store, &clsid, impl_filter.as_deref(), req_filter.as_deref()) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn info_enum_impl_categories_of_class(
    _this: *mut c_void,
    rclsid: *const Guid,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppenum, std::ptr::null_mut());
    let Some(clsid) = Guid::read(rclsid) else {
        return E_POINTER;
    };
    let cats: Vec<Guid> = {
        let store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
        store
            .class_impl
            .get(&clsid)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    };
    std::ptr::write_unaligned(ppenum, new_enum_guid(cats, 0));
    S_OK
}

unsafe extern "win64" fn info_enum_req_categories_of_class(
    _this: *mut c_void,
    rclsid: *const Guid,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppenum, std::ptr::null_mut());
    let Some(clsid) = Guid::read(rclsid) else {
        return E_POINTER;
    };
    let cats: Vec<Guid> = {
        let store = cat_store().lock().unwrap_or_else(|e| e.into_inner());
        store
            .class_req
            .get(&clsid)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    };
    std::ptr::write_unaligned(ppenum, new_enum_guid(cats, 0));
    S_OK
}

pub(crate) unsafe fn create_std_component_categories_mgr(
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
    let obj = Box::into_raw(Box::new(CatMgrObj {
        vtbl_reg: cat_register_vtbl(),
        vtbl_info: cat_info_vtbl(),
        refs: AtomicU32::new(1),
    }));
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let hr = mgr_qi_base(obj, riid, ppv);
    let _ = mgr_release_base(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

struct ComCatFactory;

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ComCatFactory> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<ComCatFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: *mut ComObj<ComCatFactory>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<ComCatFactory>,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_std_component_categories_mgr(punk_outer, riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<ComCatFactory>,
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
    if clsid != CLSID_STD_COMPONENT_CATEGORIES_MGR {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(factory_vtbl(), ComCatFactory);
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
    fn comcat_register_query_and_enumerate_categories() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_STD_COMPONENT_CATEGORIES_MGR, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            // Create ICatRegister via IClassFactory::CreateInstance (slot 3)
            let cf_vtbl = *(cf as *const *const usize);
            let create_inst: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*cf_vtbl.add(3));
            let mut cat_reg: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_inst(cf, std::ptr::null_mut(), &IID_ICAT_REGISTER, &mut cat_reg), S_OK);

            // QI across to ICatInformation and back to IUnknown (canonical identity)
            let mut cat_info: *mut c_void = std::ptr::null_mut();
            assert_eq!(com::com_call_qi(cat_reg, &IID_ICAT_INFORMATION, &mut cat_info), S_OK);
            let mut unk1: *mut c_void = std::ptr::null_mut();
            let mut unk2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com::com_call_qi(cat_reg, &IID_IUnknown, &mut unk1), S_OK);
            assert_eq!(com::com_call_qi(cat_info, &IID_IUnknown, &mut unk2), S_OK);
            assert_eq!(unk1, unk2);
            com::com_call_release(unk1);
            com::com_call_release(unk2);

            // Register category + class implementation
            let test_cat = guid("11111111-2222-3333-4444-555555555555");
            let test_clsid = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            let mut ci = CategoryInfo {
                catid: test_cat,
                lcid: 0x0409,
                sz_description: [0u16; 128],
            };
            let label = crate::strings::to_wide("Test Control Category");
            ci.sz_description[..label.len()].copy_from_slice(&label);

            let reg_vtbl = *(cat_reg as *const *const usize);
            let reg_cats: unsafe extern "win64" fn(*mut c_void, u32, *const CategoryInfo) -> HRESULT =
                std::mem::transmute(*reg_vtbl.add(3));
            let reg_impl: unsafe extern "win64" fn(*mut c_void, *const Guid, u32, *const Guid) -> HRESULT =
                std::mem::transmute(*reg_vtbl.add(5));
            assert_eq!(reg_cats(cat_reg, 1, &ci), S_OK);
            assert_eq!(reg_impl(cat_reg, &test_clsid, 1, &test_cat), S_OK);

            // Query description and IsClassOfCategories
            let info_vtbl = *(cat_info as *const *const usize);
            let get_desc: unsafe extern "win64" fn(*mut c_void, *const Guid, u32, *mut LPWSTR) -> HRESULT =
                std::mem::transmute(*info_vtbl.add(4));
            let is_of_cat: unsafe extern "win64" fn(*mut c_void, *const Guid, u32, *const Guid, u32, *const Guid) -> HRESULT =
                std::mem::transmute(*info_vtbl.add(6));
            let enum_classes: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, u32, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*info_vtbl.add(5));

            let mut desc_ptr: LPWSTR = std::ptr::null_mut();
            assert_eq!(get_desc(cat_info, &test_cat, 0x0409, &mut desc_ptr), S_OK);
            assert_eq!(crate::strings::from_wide(desc_ptr), "Test Control Category");
            ole32::CoTaskMemFree(desc_ptr as *mut c_void);

            assert_eq!(is_of_cat(cat_info, &test_clsid, 1, &test_cat, 0, std::ptr::null()), S_OK);

            let mut enum_clsid: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                enum_classes(cat_info, 1, &test_cat, 0, std::ptr::null(), &mut enum_clsid),
                S_OK
            );
            let eg_vtbl = *(enum_clsid as *const *const usize);
            let eg_next_fn: unsafe extern "win64" fn(*mut c_void, u32, *mut Guid, *mut u32) -> HRESULT =
                std::mem::transmute(*eg_vtbl.add(3));
            let mut out_g = Guid::ZERO;
            let mut fetched = 0u32;
            assert_eq!(eg_next_fn(enum_clsid, 1, &mut out_g, &mut fetched), S_OK);
            assert_eq!(fetched, 1);
            assert_eq!(out_g, test_clsid);
            assert_eq!(com::com_call_release(enum_clsid), 0);

            assert_eq!(com::com_call_release(cat_info), 1);
            assert_eq!(com::com_call_release(cat_reg), 0);
            assert_eq!(com::com_call_release(cf), 0);
        }
    }
}
