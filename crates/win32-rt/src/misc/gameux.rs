// Ported from Wine 11.23 dlls/gameux/ (LGPL-2.1-or-later)
//! `gameux.dll`: Windows Games Explorer COM server (`IGameExplorer`, `IGameExplorer2`,
//! `IGameStatisticsMgr`, and `IGameStatistics`).

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IClassFactory,
    IID_IUnknown,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "GameUxShimW")];

// ---------------------------------------------------------------------------
// Constants, CLSIDs, and IIDs (<gameux.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;

// GAME_INSTALL_SCOPE
pub const GIS_NOT_INSTALLED: i32 = 1;
pub const GIS_CURRENT_USER: i32 = 2;
pub const GIS_ALL_USERS: i32 = 3;

// GAMESTATS_OPEN_TYPE
pub const GAMESTATS_OPEN_OPENORCREATE: i32 = 0;
pub const GAMESTATS_OPEN_OPENONLY: i32 = 1;

// GAMESTATS_OPEN_RESULT
pub const GAMESTATS_OPEN_CREATED: i32 = 0;
pub const GAMESTATS_OPEN_OPENED: i32 = 1;

// Wine 11.23 gameux statistics limits
const MAX_CATEGORY_LENGTH: usize = 60;
const MAX_NAME_LENGTH: usize = 30;
const MAX_VALUE_LENGTH: usize = 30;
const MAX_CATEGORIES: usize = 10;
const MAX_STATS_PER_CATEGORY: usize = 10;

pub const CLSID_GameExplorer: Guid = guid("9a5ea990-3034-4d6f-9128-01f3c61022bc");
pub const CLSID_GameStatistics: Guid = guid("dbc85a2c-c0dc-4961-b6e2-d28b62c11ad4");

pub const IID_IGameExplorer: Guid = guid("e7b2fb72-d728-49b3-a5f2-18ebf5f1349e");
pub const IID_IGameExplorer2: Guid = guid("86874aa7-a1ed-450d-a7eb-b89e20b2fff3");
pub const IID_IGameStatistics: Guid = guid("3887c9ca-04a0-42ae-bc4c-5fa6c7721145");
pub const IID_IGameStatisticsMgr: Guid = guid("aff3ea11-e70e-407d-95dd-35e612c41ce2");

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(CLSID_GameExplorer, "CLSID_GameExplorer");
        name_iid(CLSID_GameStatistics, "CLSID_GameStatistics");
        name_iid(IID_IGameExplorer, "IGameExplorer");
        name_iid(IID_IGameExplorer2, "IGameExplorer2");
        name_iid(IID_IGameStatistics, "IGameStatistics");
        name_iid(IID_IGameStatisticsMgr, "IGameStatisticsMgr");
    });
}

// ---------------------------------------------------------------------------
// Unaligned UTF-16 helpers
// ---------------------------------------------------------------------------

unsafe fn read_wide_z_unaligned(p: LPCWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut units = Vec::new();
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(p.add(i));
        if u == 0 {
            break;
        }
        units.push(u);
        i += 1;
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn alloc_cotask_wide(s: &str) -> Result<LPWSTR, HRESULT> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let bytes = (units.len() + 1) * 2;
    let mem = CoTaskMemAlloc(bytes) as LPWSTR;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(
            units.as_ptr() as *const u8,
            mem as *mut u8,
            units.len() * 2,
        );
    }
    std::ptr::write_unaligned(mem.add(units.len()), 0u16);
    Ok(mem)
}

fn truncate_utf16_units(s: &str, max_units: usize) -> (String, bool) {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() <= max_units {
        (s.to_string(), false)
    } else {
        (String::from_utf16_lossy(&units[..max_units]), true)
    }
}

// ---------------------------------------------------------------------------
// In-process Game Explorer & Statistics registry
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct GameRecord {
    gdf_binary_path: String,
    install_dir: String,
    scope: i32,
}

#[derive(Clone, Debug, Default)]
struct StatEntry {
    name: String,
    value: String,
}

#[derive(Clone, Debug)]
struct StatCategory {
    title: String,
    stats: Vec<StatEntry>,
}

impl Default for StatCategory {
    fn default() -> Self {
        Self {
            title: String::new(),
            stats: vec![StatEntry::default(); MAX_STATS_PER_CATEGORY],
        }
    }
}

#[derive(Clone, Debug)]
struct GameStatsData {
    categories: Vec<StatCategory>,
    last_played_category: u32,
}

impl Default for GameStatsData {
    fn default() -> Self {
        Self {
            categories: vec![StatCategory::default(); MAX_CATEGORIES],
            last_played_category: 0,
        }
    }
}

#[derive(Default)]
struct GameUxStore {
    games: HashMap<Guid, GameRecord>,
    stats_by_path: HashMap<String, GameStatsData>,
}

static STORE: LazyLock<Mutex<GameUxStore>> = LazyLock::new(|| Mutex::new(GameUxStore::default()));

fn normalize_path_key(p: &str) -> String {
    p.to_ascii_lowercase()
}

// ---------------------------------------------------------------------------
// GameExplorer COM object (dual-vtable: IGameExplorer + IGameExplorer2)
// ---------------------------------------------------------------------------

#[repr(C)]
struct GameExplorerObj {
    ge1_vtbl: *const usize,
    ge2_vtbl: *const usize,
    refs: AtomicU32,
}

impl GameExplorerObj {
    unsafe fn from_ge2(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, ge2_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe fn create_game_explorer() -> *mut GameExplorerObj {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(GameExplorerObj {
        ge1_vtbl: ge1_vtbl(),
        ge2_vtbl: ge2_vtbl(),
        refs: AtomicU32::new(1),
    }))
}

unsafe extern "win64" fn ge1_qi(
    this: *mut GameExplorerObj,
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
    if iid == IID_IUnknown || iid == IID_IGameExplorer {
        ge1_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IGameExplorer2 {
        ge1_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).ge2_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn ge1_add_ref(this: *mut GameExplorerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ge1_release(this: *mut GameExplorerObj) -> u32 {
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

unsafe extern "win64" fn ge1_add_game(
    this: *mut GameExplorerObj,
    gdf_binary_path: LPCWSTR,
    install_directory: LPCWSTR,
    install_scope: i32,
    p_instance_id: *mut Guid,
) -> HRESULT {
    if this.is_null() || p_instance_id.is_null() {
        return E_INVALIDARG;
    }
    if install_scope != GIS_CURRENT_USER && install_scope != GIS_ALL_USERS {
        return E_INVALIDARG;
    }
    let Some(gdf_path) = read_wide_z_unaligned(gdf_binary_path) else {
        return E_INVALIDARG;
    };
    let install_dir = read_wide_z_unaligned(install_directory).unwrap_or_default();

    let mut id = std::ptr::read_unaligned(p_instance_id);
    if id == Guid::ZERO {
        id = Guid::from_bytes(crate::misc::new_guid());
        std::ptr::write_unaligned(p_instance_id, id);
    }

    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    store.games.insert(
        id,
        GameRecord {
            gdf_binary_path: gdf_path,
            install_dir,
            scope: install_scope,
        },
    );
    S_OK
}

// Note: `GUID` is 16 bytes, passed by hidden pointer in Win64 x64 ABI.
unsafe extern "win64" fn ge1_remove_game(
    this: *mut GameExplorerObj,
    instance_id: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(id) = read_guid(instance_id) else {
        return E_INVALIDARG;
    };
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if store.games.remove(&id).is_some() {
        S_OK
    } else {
        HRESULT_ERROR_FILE_NOT_FOUND
    }
}

unsafe extern "win64" fn ge1_update_game(
    this: *mut GameExplorerObj,
    instance_id: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(id) = read_guid(instance_id) else {
        return E_INVALIDARG;
    };
    let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = store.games.get(&id) {
        let _ = (&rec.gdf_binary_path, &rec.install_dir, rec.scope);
        S_OK
    } else {
        HRESULT_ERROR_FILE_NOT_FOUND
    }
}

unsafe extern "win64" fn ge1_verify_access(
    this: *mut GameExplorerObj,
    _gdf_binary_path: LPCWSTR,
    has_access: *mut BOOL,
) -> HRESULT {
    if this.is_null() || has_access.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(has_access, TRUE);
    S_OK
}

unsafe extern "win64" fn ge2_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    ge1_qi(GameExplorerObj::from_ge2(iface), riid, ppv)
}

unsafe extern "win64" fn ge2_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ge1_add_ref(GameExplorerObj::from_ge2(iface))
}

unsafe extern "win64" fn ge2_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ge1_release(GameExplorerObj::from_ge2(iface))
}

unsafe extern "win64" fn ge2_install_game(
    iface: *mut c_void,
    binary_gdf_path: LPCWSTR,
    install_directory: LPCWSTR,
    install_scope: i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    if install_scope != GIS_CURRENT_USER && install_scope != GIS_ALL_USERS {
        return E_INVALIDARG;
    }
    let Some(gdf_path) = read_wide_z_unaligned(binary_gdf_path) else {
        return E_INVALIDARG;
    };
    let install_dir = read_wide_z_unaligned(install_directory).unwrap_or_default();
    let key = normalize_path_key(&gdf_path);

    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, rec)) = store
        .games
        .iter_mut()
        .find(|(_, r)| normalize_path_key(&r.gdf_binary_path) == key)
    {
        rec.install_dir = install_dir;
        rec.scope = install_scope;
        return S_OK;
    }
    let id = Guid::from_bytes(crate::misc::new_guid());
    store.games.insert(
        id,
        GameRecord {
            gdf_binary_path: gdf_path,
            install_dir,
            scope: install_scope,
        },
    );
    S_OK
}

unsafe extern "win64" fn ge2_uninstall_game(
    iface: *mut c_void,
    binary_gdf_path: LPCWSTR,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let Some(gdf_path) = read_wide_z_unaligned(binary_gdf_path) else {
        return E_INVALIDARG;
    };
    let key = normalize_path_key(&gdf_path);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let existing = store
        .games
        .iter()
        .find(|(_, r)| normalize_path_key(&r.gdf_binary_path) == key)
        .map(|(&id, _)| id);
    if let Some(id) = existing {
        store.games.remove(&id);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn ge2_check_access(
    iface: *mut c_void,
    _binary_gdf_path: LPCWSTR,
    has_access: *mut BOOL,
) -> HRESULT {
    if iface.is_null() || has_access.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(has_access, TRUE);
    S_OK
}

fn ge1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ge1_qi as *const () as usize,
            ge1_add_ref as *const () as usize,
            ge1_release as *const () as usize,
            ge1_add_game as *const () as usize,
            ge1_remove_game as *const () as usize,
            ge1_update_game as *const () as usize,
            ge1_verify_access as *const () as usize,
        ]
    })
}

fn ge2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ge2_qi as *const () as usize,
            ge2_add_ref as *const () as usize,
            ge2_release as *const () as usize,
            ge2_install_game as *const () as usize,
            ge2_uninstall_game as *const () as usize,
            ge2_check_access as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IGameStatistics COM object
// ---------------------------------------------------------------------------

#[repr(C)]
struct GameStatisticsObj {
    vtbl: *const usize,
    refs: AtomicU32,
    path_key: String,
    data: Mutex<GameStatsData>,
}

unsafe fn create_game_statistics(path_key: String, initial: GameStatsData) -> *mut GameStatisticsObj {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(GameStatisticsObj {
        vtbl: game_stats_vtbl(),
        refs: AtomicU32::new(1),
        path_key,
        data: Mutex::new(initial),
    }))
}

unsafe extern "win64" fn gs_qi(
    this: *mut GameStatisticsObj,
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
    if iid == IID_IUnknown || iid == IID_IGameStatistics {
        gs_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn gs_add_ref(this: *mut GameStatisticsObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn gs_release(this: *mut GameStatisticsObj) -> u32 {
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

unsafe extern "win64" fn gs_get_max_category_length(
    _this: *mut GameStatisticsObj,
    cch: *mut u32,
) -> HRESULT {
    if cch.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(cch, MAX_CATEGORY_LENGTH as u32);
    S_OK
}

unsafe extern "win64" fn gs_get_max_name_length(
    _this: *mut GameStatisticsObj,
    cch: *mut u32,
) -> HRESULT {
    if cch.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(cch, MAX_NAME_LENGTH as u32);
    S_OK
}

unsafe extern "win64" fn gs_get_max_value_length(
    _this: *mut GameStatisticsObj,
    cch: *mut u32,
) -> HRESULT {
    if cch.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(cch, MAX_VALUE_LENGTH as u32);
    S_OK
}

unsafe extern "win64" fn gs_get_max_categories(
    _this: *mut GameStatisticsObj,
    max_out: *mut u16,
) -> HRESULT {
    if max_out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(max_out, MAX_CATEGORIES as u16);
    S_OK
}

unsafe extern "win64" fn gs_get_max_stats_per_category(
    _this: *mut GameStatisticsObj,
    max_out: *mut u16,
) -> HRESULT {
    if max_out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(max_out, MAX_STATS_PER_CATEGORY as u16);
    S_OK
}

unsafe extern "win64" fn gs_set_category_title(
    this: *mut GameStatisticsObj,
    category_index: u16,
    title: LPCWSTR,
) -> HRESULT {
    if this.is_null() || category_index as usize >= MAX_CATEGORIES {
        return E_INVALIDARG;
    }
    let Some(raw) = read_wide_z_unaligned(title) else {
        return E_INVALIDARG;
    };
    let (trunc, was_trunc) = truncate_utf16_units(&raw, MAX_CATEGORY_LENGTH);
    let mut data = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
    data.categories[category_index as usize].title = trunc;
    if was_trunc { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn gs_get_category_title(
    this: *mut GameStatisticsObj,
    category_index: u16,
    p_title: *mut LPWSTR,
) -> HRESULT {
    if p_title.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(p_title);
    if this.is_null() || category_index as usize >= MAX_CATEGORIES {
        return E_INVALIDARG;
    }
    let title = {
        let data = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        data.categories[category_index as usize].title.clone()
    };
    if !title.is_empty() {
        match alloc_cotask_wide(&title) {
            Ok(ptr) => std::ptr::write_unaligned(p_title, ptr),
            Err(hr) => return hr,
        }
    }
    S_OK
}

unsafe extern "win64" fn gs_get_statistic(
    this: *mut GameStatisticsObj,
    category_index: u16,
    stat_index: u16,
    p_name: *mut LPWSTR,
    p_value: *mut LPWSTR,
) -> HRESULT {
    if p_name.is_null() || p_value.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(p_name);
    write_null_out(p_value);
    if this.is_null()
        || category_index as usize >= MAX_CATEGORIES
        || stat_index as usize >= MAX_STATS_PER_CATEGORY
    {
        return E_INVALIDARG;
    }
    let entry = {
        let data = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        data.categories[category_index as usize].stats[stat_index as usize].clone()
    };
    if !entry.name.is_empty() {
        match alloc_cotask_wide(&entry.name) {
            Ok(ptr) => std::ptr::write_unaligned(p_name, ptr),
            Err(hr) => return hr,
        }
    }
    if !entry.value.is_empty() {
        match alloc_cotask_wide(&entry.value) {
            Ok(ptr) => std::ptr::write_unaligned(p_value, ptr),
            Err(hr) => return hr,
        }
    }
    S_OK
}

unsafe extern "win64" fn gs_set_statistic(
    this: *mut GameStatisticsObj,
    category_index: u16,
    stat_index: u16,
    name: LPCWSTR,
    value: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(raw_name) = read_wide_z_unaligned(name) else {
        return S_FALSE;
    };
    if category_index as usize >= MAX_CATEGORIES || stat_index as usize >= MAX_STATS_PER_CATEGORY {
        return E_INVALIDARG;
    }
    let (trunc_name, name_trunc) = truncate_utf16_units(&raw_name, MAX_NAME_LENGTH);
    let (trunc_val, val_trunc) = if let Some(raw_val) = read_wide_z_unaligned(value) {
        truncate_utf16_units(&raw_val, MAX_VALUE_LENGTH)
    } else {
        (String::new(), false)
    };
    let mut data = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
    let st = &mut data.categories[category_index as usize].stats[stat_index as usize];
    st.name = trunc_name;
    st.value = trunc_val;
    if name_trunc || val_trunc {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn gs_save(this: *mut GameStatisticsObj, _track_changes: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let snapshot = {
        let data = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
        data.clone()
    };
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    store
        .stats_by_path
        .insert((*this).path_key.clone(), snapshot);
    S_OK
}

unsafe extern "win64" fn gs_set_last_played_category(
    this: *mut GameStatisticsObj,
    category_index: u32,
) -> HRESULT {
    if this.is_null() || category_index as usize >= MAX_CATEGORIES {
        return E_INVALIDARG;
    }
    let mut data = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
    data.last_played_category = category_index;
    S_OK
}

unsafe extern "win64" fn gs_get_last_played_category(
    this: *mut GameStatisticsObj,
    p_category_index: *mut u32,
) -> HRESULT {
    if this.is_null() || p_category_index.is_null() {
        return E_INVALIDARG;
    }
    let data = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_category_index, data.last_played_category);
    S_OK
}

fn game_stats_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            gs_qi as *const () as usize,
            gs_add_ref as *const () as usize,
            gs_release as *const () as usize,
            gs_get_max_category_length as *const () as usize,
            gs_get_max_name_length as *const () as usize,
            gs_get_max_value_length as *const () as usize,
            gs_get_max_categories as *const () as usize,
            gs_get_max_stats_per_category as *const () as usize,
            gs_set_category_title as *const () as usize,
            gs_get_category_title as *const () as usize,
            gs_get_statistic as *const () as usize,
            gs_set_statistic as *const () as usize,
            gs_save as *const () as usize,
            gs_set_last_played_category as *const () as usize,
            gs_get_last_played_category as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IGameStatisticsMgr COM object
// ---------------------------------------------------------------------------

#[repr(C)]
struct GameStatisticsMgrObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe fn create_game_statistics_mgr() -> *mut GameStatisticsMgrObj {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(GameStatisticsMgrObj {
        vtbl: game_stats_mgr_vtbl(),
        refs: AtomicU32::new(1),
    }))
}

unsafe extern "win64" fn gsm_qi(
    this: *mut GameStatisticsMgrObj,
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
    if iid == IID_IUnknown || iid == IID_IGameStatisticsMgr {
        gsm_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn gsm_add_ref(this: *mut GameStatisticsMgrObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn gsm_release(this: *mut GameStatisticsMgrObj) -> u32 {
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

unsafe extern "win64" fn gsm_get_game_statistics(
    this: *mut GameStatisticsMgrObj,
    gdf_binary_path: LPCWSTR,
    open_type: i32,
    p_open_result: *mut i32,
    ppi_stats: *mut *mut c_void,
) -> HRESULT {
    if ppi_stats.is_null() {
        return E_POINTER;
    }
    write_null_out(ppi_stats);
    if this.is_null() || p_open_result.is_null() {
        return E_INVALIDARG;
    }
    let Some(path) = read_wide_z_unaligned(gdf_binary_path) else {
        return E_INVALIDARG;
    };
    let key = normalize_path_key(&path);
    let existing = {
        let store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        store.stats_by_path.get(&key).cloned()
    };
    let (data, result_code) = match existing {
        Some(d) => (d, GAMESTATS_OPEN_OPENED),
        None if open_type == GAMESTATS_OPEN_OPENORCREATE => {
            (GameStatsData::default(), GAMESTATS_OPEN_CREATED)
        }
        None => return HRESULT_ERROR_FILE_NOT_FOUND,
    };
    let obj = create_game_statistics(key, data);
    std::ptr::write_unaligned(p_open_result, result_code);
    std::ptr::write_unaligned(ppi_stats, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn gsm_remove_game_statistics(
    this: *mut GameStatisticsMgrObj,
    gdf_binary_path: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(path) = read_wide_z_unaligned(gdf_binary_path) else {
        return E_INVALIDARG;
    };
    let key = normalize_path_key(&path);
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if store.stats_by_path.remove(&key).is_some() {
        S_OK
    } else {
        HRESULT_ERROR_FILE_NOT_FOUND
    }
}

fn game_stats_mgr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            gsm_qi as *const () as usize,
            gsm_add_ref as *const () as usize,
            gsm_release as *const () as usize,
            gsm_get_game_statistics as *const () as usize,
            gsm_remove_game_statistics as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_GameExplorer and CLSID_GameStatistics
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum GameUxClass {
    Explorer,
    Statistics,
}

#[repr(C)]
struct GameUxClassFactory {
    vtbl: *const usize,
    refs: AtomicU32,
    class: GameUxClass,
}

unsafe extern "win64" fn cf_qi(
    this: *mut GameUxClassFactory,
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
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        cf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn cf_add_ref(this: *mut GameUxClassFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cf_release(this: *mut GameUxClassFactory) -> u32 {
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

unsafe extern "win64" fn cf_create_instance(
    this: *mut GameUxClassFactory,
    p_unk_outer: *mut c_void,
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
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    match (*this).class {
        GameUxClass::Explorer => {
            let obj = create_game_explorer();
            let hr = ge1_qi(obj, riid, ppv);
            ge1_release(obj);
            hr
        }
        GameUxClass::Statistics => {
            let obj = create_game_statistics_mgr();
            let hr = gsm_qi(obj, riid, ppv);
            gsm_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(_this: *mut GameUxClassFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported gameux.dll entry points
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
        return E_INVALIDARG;
    };
    let class = if clsid == CLSID_GameExplorer {
        GameUxClass::Explorer
    } else if clsid == CLSID_GameStatistics {
        GameUxClass::Statistics
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = Box::into_raw(Box::new(GameUxClassFactory {
        vtbl: cf_vtbl(),
        refs: AtomicU32::new(1),
        class,
    }));
    let hr = cf_qi(cf, riid, ppv);
    cf_release(cf);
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

pub unsafe extern "win64" fn GameUxShimW() -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn game_explorer_and_game_explorer2_lifecycle() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_GameExplorer, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            // Create IGameExplorer via IClassFactory::CreateInstance (slot 3)
            let mut ge1: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IGameExplorer as *const Guid as u64,
                    &mut ge1 as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!ge1.is_null());

            // AddGame generates GUID when GUID_NULL
            let gdf = wide_z("C:\\Games\\Sample\\Sample.exe");
            let dir = wide_z("C:\\Games\\Sample");
            let mut inst_id = Guid::ZERO;
            let hr = com_call_slot_raw(
                ge1,
                3,
                &[
                    gdf.as_ptr() as u64,
                    dir.as_ptr() as u64,
                    GIS_CURRENT_USER as u64,
                    &mut inst_id as *mut Guid as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_ne!(inst_id, Guid::ZERO);

            // VerifyAccess -> TRUE
            let mut has_access: BOOL = FALSE;
            assert_eq!(
                com_call_slot(
                    ge1,
                    6,
                    gdf.as_ptr() as u64,
                    &mut has_access as *mut BOOL as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(has_access, TRUE);

            // QI IGameExplorer2 and verify InstallGame / CheckAccess / UninstallGame
            let mut ge2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ge1, &IID_IGameExplorer2, &mut ge2), S_OK);
            let mut access2: BOOL = FALSE;
            assert_eq!(
                com_call_slot(
                    ge2,
                    5,
                    gdf.as_ptr() as u64,
                    &mut access2 as *mut BOOL as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(access2, TRUE);

            // RemoveGame via IGameExplorer (slot 4)
            assert_eq!(
                com_call_slot(ge1, 4, &inst_id as *const Guid as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(ge1, 4, &inst_id as *const Guid as u64, 0, 0),
                HRESULT_ERROR_FILE_NOT_FOUND
            );

            com_call_release(ge2);
            com_call_release(ge1);
            com_call_release(cf);
        }
    }

    #[test]
    fn game_statistics_mgr_and_persistence() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_GameStatistics, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IGameStatisticsMgr as *const Guid as u64,
                    &mut mgr as *mut *mut c_void as u64,
                ),
                S_OK
            );

            let path = wide_z("C:\\Games\\StatsTest\\StatsTest.exe");
            let mut open_res: i32 = -1;
            let mut stats: *mut c_void = std::ptr::null_mut();

            // OpenOnly before creation fails
            let hr_missing = com_call_slot_raw(
                mgr,
                3,
                &[
                    path.as_ptr() as u64,
                    GAMESTATS_OPEN_OPENONLY as u64,
                    &mut open_res as *mut i32 as u64,
                    &mut stats as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_missing, HRESULT_ERROR_FILE_NOT_FOUND);

            // OpenOrCreate succeeds with GAMESTATS_OPEN_CREATED
            let hr_create = com_call_slot_raw(
                mgr,
                3,
                &[
                    path.as_ptr() as u64,
                    GAMESTATS_OPEN_OPENORCREATE as u64,
                    &mut open_res as *mut i32 as u64,
                    &mut stats as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_create, S_OK);
            assert_eq!(open_res, GAMESTATS_OPEN_CREATED);

            let cat = wide_z("Campaign");
            assert_eq!(com_call_slot(stats, 8, 0, cat.as_ptr() as u64, 0), S_OK);
            let sname = wide_z("Score");
            let sval = wide_z("9999");
            let hr_set = com_call_slot_raw(
                stats,
                11,
                &[0, 0, sname.as_ptr() as u64, sval.as_ptr() as u64],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_set, S_OK);
            assert_eq!(com_call_slot(stats, 12, FALSE as u64, 0, 0), S_OK); // Save
            com_call_release(stats);

            // Reopen with OpenOnly -> GAMESTATS_OPEN_OPENED and exact saved values
            let mut stats2: *mut c_void = std::ptr::null_mut();
            let hr_open = com_call_slot_raw(
                mgr,
                3,
                &[
                    path.as_ptr() as u64,
                    GAMESTATS_OPEN_OPENONLY as u64,
                    &mut open_res as *mut i32 as u64,
                    &mut stats2 as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_open, S_OK);
            assert_eq!(open_res, GAMESTATS_OPEN_OPENED);

            let mut out_name: LPWSTR = std::ptr::null_mut();
            let mut out_val: LPWSTR = std::ptr::null_mut();
            let hr_get = com_call_slot_raw(
                stats2,
                10,
                &[
                    0,
                    0,
                    &mut out_name as *mut LPWSTR as u64,
                    &mut out_val as *mut LPWSTR as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr_get, S_OK);
            assert_eq!(read_wide_z_unaligned(out_name).as_deref(), Some("Score"));
            assert_eq!(read_wide_z_unaligned(out_val).as_deref(), Some("9999"));
            CoTaskMemFree(out_name as *mut c_void);
            CoTaskMemFree(out_val as *mut c_void);
            com_call_release(stats2);

            // RemoveGameStatistics cleans up
            assert_eq!(com_call_slot(mgr, 4, path.as_ptr() as u64, 0, 0), S_OK);
            com_call_release(mgr);
            com_call_release(cf);
        }
    }

    #[test]
    fn exports_present_in_gameux_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "GameUxShimW",
        ] {
            assert!(
                crate::lookup("gameux.dll", name).is_some(),
                "missing gameux.dll export {name}"
            );
        }
        assert!(ORDINALS
            .iter()
            .any(|&(ord, nm)| ord == 1 && nm == "GameUxShimW"));
    }
}
