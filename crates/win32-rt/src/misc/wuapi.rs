// Ported from Wine 11.23 dlls/wuapi/ and include/wuapi.idl (LGPL-2.1-or-later)
//! `wuapi.dll`: Windows Update Agent (WUA) COM API.
//!
//! Exposes `CLSID_UpdateSession` (`IUpdateSession`), `CLSID_AutomaticUpdates`
//! (`IAutomaticUpdates` + `IAutomaticUpdatesSettings`), `CLSID_SystemInformation`
//! (`ISystemInformation`), `CLSID_UpdateInstaller` (`IUpdateInstaller`), and
//! `CLSID_WindowsUpdateAgentInfo` (`IWindowsUpdateAgentInfo`), along with
//! `IUpdateSearcher`, `IUpdateDownloader`, `ISearchResult`, `IUpdateCollection`,
//! `ICategoryCollection`, `IUpdateExceptionCollection`, and
//! `IUpdateHistoryEntryCollection`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, ComPtr, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::misc::oleaut32::SysAllocString;
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & constants (wuapi.idl)
// ---------------------------------------------------------------------------

pub const CLSID_AUTOMATIC_UPDATES: Guid = guid("bfe18e9c-6d87-4450-b37c-e02f0b373803");
pub const CLSID_UPDATE_INSTALLER: Guid = guid("d2e0fe7f-d23e-48e1-93c0-6fa8cc346474");
pub const CLSID_UPDATE_SESSION: Guid = guid("4cb43d7f-7eee-4906-8698-60da1c38f2fe");
pub const CLSID_SYSTEM_INFORMATION: Guid = guid("c01b9ba0-bea7-41ba-b604-d0a36f469133");
pub const CLSID_WINDOWS_UPDATE_AGENT_INFO: Guid = guid("c2e88c2f-6f5b-4aaa-894b-55c847ad3a2d");

pub const IID_IAUTOMATIC_UPDATES_SETTINGS: Guid = guid("2ee48f22-af3c-405f-8970-f71be12ee9a2");
pub const IID_IAUTOMATIC_UPDATES: Guid = guid("673425bf-c082-4c7c-bdfd-569464b8e0ce");
pub const IID_IWEB_PROXY: Guid = guid("174c81fe-aecd-4dae-b8a0-2c6318dd86a8");
pub const IID_IUPDATE_SESSION: Guid = guid("816858a4-260d-4260-933a-2585f1abc76b");
pub const IID_ICATEGORY_COLLECTION: Guid = guid("3a56bfb8-576c-43f7-9335-fe4838fd7e37");
pub const IID_IUPDATE_EXCEPTION_COLLECTION: Guid = guid("503626a3-8e14-4729-9355-0fe664bd2321");
pub const IID_IUPDATE_COLLECTION: Guid = guid("07f7438c-7709-4ca5-b518-91279288134e");
pub const IID_ISEARCH_RESULT: Guid = guid("d40cff62-e08c-4498-941a-01e25f0fd33c");
pub const IID_IUPDATE_HISTORY_ENTRY_COLLECTION: Guid = guid("a7f04f3c-a290-435b-aadf-a116c3357a5c");
pub const IID_IUPDATE_SEARCHER: Guid = guid("8f45abf1-f9ae-4b95-a933-f0f66e5056ea");
pub const IID_IUPDATE_DOWNLOADER: Guid = guid("68f1c6f9-7ecc-4666-a464-247fe12496c3");
pub const IID_IUPDATE_INSTALLER: Guid = guid("7b929c68-ccdc-4226-96b1-8724600b54c2");
pub const IID_ISYSTEM_INFORMATION: Guid = guid("ade87bf7-7b56-4275-8fab-b9b0e591844b");
pub const IID_IWINDOWS_UPDATE_AGENT_INFO: Guid = guid("85713fa1-7796-4fa2-be3b-e2d6124dd373");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;

// Enumerations (wuapi.idl)
pub const DP_NORMAL: i32 = 2;
pub const SS_DEFAULT: i32 = 0;
pub const AUNL_DISABLED: i32 = 1;
pub const ORC_SUCCEEDED: i32 = 2;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WuVariant {
    pub vt: u16,
    pub res1: u16,
    pub res2: u16,
    pub res3: u16,
    pub val1: u64,
    pub val2: u64,
}
const _: () = assert!(std::mem::size_of::<WuVariant>() == 24);

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

// ---------------------------------------------------------------------------
// Shared IDispatch helpers (slots 3..=6)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn disp_get_type_info_count(_this: *mut c_void, pctinfo: *mut UINT) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn disp_get_type_info(
    _this: *mut c_void,
    _itinfo: UINT,
    _lcid: LCID,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names(
    _this: *mut c_void,
    _riid: *const Guid,
    _names: *const LPWSTR,
    c_names: UINT,
    _lcid: LCID,
    dispids: *mut i32,
) -> HRESULT {
    if !dispids.is_null() {
        for i in 0..c_names as usize {
            std::ptr::write_unaligned(dispids.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn disp_invoke(
    _this: *mut c_void,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: LCID,
    _flags: WORD,
    _params: *mut c_void,
    _result: *mut WuVariant,
    _excep: *mut c_void,
    _arg_err: *mut UINT,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// Empty read-only collections (IUpdateCollection, ICategoryCollection,
// IUpdateExceptionCollection, IUpdateHistoryEntryCollection)
// ---------------------------------------------------------------------------

struct EmptyCollection {
    iid: Guid,
}

impl Drop for EmptyCollection {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_empty_collection(iid: Guid) -> *mut ComObj<EmptyCollection> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    if iid == IID_IUPDATE_COLLECTION {
        ComObj::new(update_collection_vtbl(), EmptyCollection { iid })
    } else {
        ComObj::new(readonly_collection_vtbl(), EmptyCollection { iid })
    }
}

unsafe extern "win64" fn coll_qi(
    this: *mut ComObj<EmptyCollection>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let iid = ComObj::inner(this).iid;
    qi_helper(this, riid, ppv, &[IID_IDispatch, iid])
}

unsafe extern "win64" fn coll_get_item(
    _this: *mut ComObj<EmptyCollection>,
    _index: LONG,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_INVALIDARG
}

unsafe extern "win64" fn coll_put_item(
    _this: *mut ComObj<EmptyCollection>,
    _index: LONG,
    _value: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn coll_get_new_enum(
    _this: *mut ComObj<EmptyCollection>,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn coll_get_count(
    _this: *mut ComObj<EmptyCollection>,
    retval: *mut LONG,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, 0);
    S_OK
}

unsafe extern "win64" fn ucoll_get_read_only(
    _this: *mut ComObj<EmptyCollection>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_TRUE);
    S_OK
}

unsafe extern "win64" fn ucoll_add(
    _this: *mut ComObj<EmptyCollection>,
    _val: *mut c_void,
    retval: *mut LONG,
) -> HRESULT {
    if !retval.is_null() {
        std::ptr::write_unaligned(retval, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ucoll_clear(_this: *mut ComObj<EmptyCollection>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn ucoll_copy(
    _this: *mut ComObj<EmptyCollection>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        retval,
        create_empty_collection(IID_IUPDATE_COLLECTION) as *mut c_void,
    );
    S_OK
}

unsafe extern "win64" fn ucoll_insert(
    _this: *mut ComObj<EmptyCollection>,
    _index: LONG,
    _val: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ucoll_remove_at(
    _this: *mut ComObj<EmptyCollection>,
    _index: LONG,
) -> HRESULT {
    E_INVALIDARG
}

fn readonly_collection_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            coll_qi as *const () as usize,
            com_add_ref::<EmptyCollection> as *const () as usize,
            com_release::<EmptyCollection> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            coll_get_item as *const () as usize,
            coll_get_new_enum as *const () as usize,
            coll_get_count as *const () as usize,
        ]
    })
}

fn update_collection_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            coll_qi as *const () as usize,
            com_add_ref::<EmptyCollection> as *const () as usize,
            com_release::<EmptyCollection> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            coll_get_item as *const () as usize,
            coll_put_item as *const () as usize,
            coll_get_new_enum as *const () as usize,
            coll_get_count as *const () as usize,
            ucoll_get_read_only as *const () as usize,
            ucoll_add as *const () as usize,
            ucoll_clear as *const () as usize,
            ucoll_copy as *const () as usize,
            ucoll_insert as *const () as usize,
            ucoll_remove_at as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ISearchResult
// ---------------------------------------------------------------------------

struct SearchResultObj;

impl Drop for SearchResultObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_search_result() -> *mut ComObj<SearchResultObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(search_result_vtbl(), SearchResultObj)
}

unsafe extern "win64" fn sr_qi(
    this: *mut ComObj<SearchResultObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISEARCH_RESULT])
}

unsafe extern "win64" fn sr_get_result_code(
    _this: *mut ComObj<SearchResultObj>,
    retval: *mut i32,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, ORC_SUCCEEDED);
    S_OK
}

unsafe extern "win64" fn sr_get_root_categories(
    _this: *mut ComObj<SearchResultObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        retval,
        create_empty_collection(IID_ICATEGORY_COLLECTION) as *mut c_void,
    );
    S_OK
}

unsafe extern "win64" fn sr_get_updates(
    _this: *mut ComObj<SearchResultObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        retval,
        create_empty_collection(IID_IUPDATE_COLLECTION) as *mut c_void,
    );
    S_OK
}

unsafe extern "win64" fn sr_get_warnings(
    _this: *mut ComObj<SearchResultObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        retval,
        create_empty_collection(IID_IUPDATE_EXCEPTION_COLLECTION) as *mut c_void,
    );
    S_OK
}

fn search_result_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sr_qi as *const () as usize,
            com_add_ref::<SearchResultObj> as *const () as usize,
            com_release::<SearchResultObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            sr_get_result_code as *const () as usize,
            sr_get_root_categories as *const () as usize,
            sr_get_updates as *const () as usize,
            sr_get_warnings as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IUpdateSearcher (25 vtable slots)
// ---------------------------------------------------------------------------

struct UpdateSearcherState {
    can_upgrade: i16,
    client_app_id: String,
    include_superseded: i16,
    server_selection: i32,
    online: i16,
    service_id: String,
}

struct UpdateSearcherObj {
    state: Mutex<UpdateSearcherState>,
}

impl Drop for UpdateSearcherObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_update_searcher() -> *mut ComObj<UpdateSearcherObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        update_searcher_vtbl(),
        UpdateSearcherObj {
            state: Mutex::new(UpdateSearcherState {
                can_upgrade: VARIANT_FALSE,
                client_app_id: String::new(),
                include_superseded: VARIANT_FALSE,
                server_selection: SS_DEFAULT,
                online: VARIANT_FALSE,
                service_id: String::new(),
            }),
        },
    )
}

unsafe extern "win64" fn us_search_qi(
    this: *mut ComObj<UpdateSearcherObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IUPDATE_SEARCHER])
}

unsafe extern "win64" fn us_search_get_can_upgrade(
    this: *mut ComObj<UpdateSearcherObj>,
    retval: *mut i16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .can_upgrade;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn us_search_put_can_upgrade(
    this: *mut ComObj<UpdateSearcherObj>,
    value: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .can_upgrade = value;
    S_OK
}

unsafe extern "win64" fn us_search_get_client_app_id(
    this: *mut ComObj<UpdateSearcherObj>,
    retval: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id
        .clone();
    let b = alloc_bstr(&s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(retval, b);
    S_OK
}

unsafe extern "win64" fn us_search_put_client_app_id(
    this: *mut ComObj<UpdateSearcherObj>,
    value: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if value.is_null() { String::new() } else { from_wide(value) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id = s;
    S_OK
}

unsafe extern "win64" fn us_search_get_include_superseded(
    this: *mut ComObj<UpdateSearcherObj>,
    retval: *mut i16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .include_superseded;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn us_search_put_include_superseded(
    this: *mut ComObj<UpdateSearcherObj>,
    value: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .include_superseded = value;
    S_OK
}

unsafe extern "win64" fn us_search_get_server_selection(
    this: *mut ComObj<UpdateSearcherObj>,
    retval: *mut i32,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .server_selection;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn us_search_put_server_selection(
    this: *mut ComObj<UpdateSearcherObj>,
    value: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .server_selection = value;
    S_OK
}

unsafe extern "win64" fn us_search_begin_search(
    _this: *mut ComObj<UpdateSearcherObj>,
    _criteria: *const u16,
    _on_completed: *mut c_void,
    _state: *const WuVariant,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn us_search_end_search(
    _this: *mut ComObj<UpdateSearcherObj>,
    _job: *mut c_void,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn us_search_escape_string(
    _this: *mut ComObj<UpdateSearcherObj>,
    unescaped: *const u16,
    retval: *mut *mut u16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    write_null_out(retval);
    if unescaped.is_null() {
        return E_INVALIDARG;
    }
    let escaped = from_wide(unescaped).replace('\'', "''");
    let b = alloc_bstr(&escaped);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(retval, b);
    S_OK
}

unsafe extern "win64" fn us_search_query_history(
    _this: *mut ComObj<UpdateSearcherObj>,
    start_index: LONG,
    count: LONG,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    write_null_out(retval);
    if start_index < 0 || count < 0 {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        retval,
        create_empty_collection(IID_IUPDATE_HISTORY_ENTRY_COLLECTION) as *mut c_void,
    );
    S_OK
}

unsafe extern "win64" fn us_search_search(
    _this: *mut ComObj<UpdateSearcherObj>,
    _criteria: *const u16,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, create_search_result() as *mut c_void);
    S_OK
}

unsafe extern "win64" fn us_search_get_online(
    this: *mut ComObj<UpdateSearcherObj>,
    retval: *mut i16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .online;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn us_search_put_online(
    this: *mut ComObj<UpdateSearcherObj>,
    value: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .online = value;
    S_OK
}

unsafe extern "win64" fn us_search_get_total_history_count(
    _this: *mut ComObj<UpdateSearcherObj>,
    retval: *mut LONG,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, 0);
    S_OK
}

unsafe extern "win64" fn us_search_get_service_id(
    this: *mut ComObj<UpdateSearcherObj>,
    retval: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .service_id
        .clone();
    let b = alloc_bstr(&s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(retval, b);
    S_OK
}

unsafe extern "win64" fn us_search_put_service_id(
    this: *mut ComObj<UpdateSearcherObj>,
    value: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if value.is_null() { String::new() } else { from_wide(value) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .service_id = s;
    S_OK
}

fn update_searcher_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            us_search_qi as *const () as usize,
            com_add_ref::<UpdateSearcherObj> as *const () as usize,
            com_release::<UpdateSearcherObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            us_search_get_can_upgrade as *const () as usize,
            us_search_put_can_upgrade as *const () as usize,
            us_search_get_client_app_id as *const () as usize,
            us_search_put_client_app_id as *const () as usize,
            us_search_get_include_superseded as *const () as usize,
            us_search_put_include_superseded as *const () as usize,
            us_search_get_server_selection as *const () as usize,
            us_search_put_server_selection as *const () as usize,
            us_search_begin_search as *const () as usize,
            us_search_end_search as *const () as usize,
            us_search_escape_string as *const () as usize,
            us_search_query_history as *const () as usize,
            us_search_search as *const () as usize,
            us_search_get_online as *const () as usize,
            us_search_put_online as *const () as usize,
            us_search_get_total_history_count as *const () as usize,
            us_search_get_service_id as *const () as usize,
            us_search_put_service_id as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IUpdateDownloader (18 vtable slots)
// ---------------------------------------------------------------------------

struct UpdateDownloaderState {
    client_app_id: String,
    is_forced: i16,
    priority: i32,
    updates: Option<Arc<ComPtr>>,
}

struct UpdateDownloaderObj {
    state: Mutex<UpdateDownloaderState>,
}

impl Drop for UpdateDownloaderObj {
    fn drop(&mut self) {
        let u = self.state.lock().unwrap_or_else(|e| e.into_inner()).updates.take();
        drop(u);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_update_downloader() -> *mut ComObj<UpdateDownloaderObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        update_downloader_vtbl(),
        UpdateDownloaderObj {
            state: Mutex::new(UpdateDownloaderState {
                client_app_id: String::new(),
                is_forced: VARIANT_FALSE,
                priority: DP_NORMAL,
                updates: None,
            }),
        },
    )
}

unsafe extern "win64" fn ud_qi(
    this: *mut ComObj<UpdateDownloaderObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IUPDATE_DOWNLOADER])
}

unsafe extern "win64" fn ud_get_client_app_id(
    this: *mut ComObj<UpdateDownloaderObj>,
    retval: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id
        .clone();
    let b = alloc_bstr(&s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(retval, b);
    S_OK
}

unsafe extern "win64" fn ud_put_client_app_id(
    this: *mut ComObj<UpdateDownloaderObj>,
    value: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if value.is_null() { String::new() } else { from_wide(value) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id = s;
    S_OK
}

unsafe extern "win64" fn ud_get_is_forced(
    this: *mut ComObj<UpdateDownloaderObj>,
    retval: *mut i16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_forced;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn ud_put_is_forced(
    this: *mut ComObj<UpdateDownloaderObj>,
    value: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_forced = value;
    S_OK
}

unsafe extern "win64" fn ud_get_priority(
    this: *mut ComObj<UpdateDownloaderObj>,
    retval: *mut i32,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .priority;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn ud_put_priority(
    this: *mut ComObj<UpdateDownloaderObj>,
    value: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .priority = value;
    S_OK
}

unsafe extern "win64" fn ud_get_updates(
    this: *mut ComObj<UpdateDownloaderObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    write_null_out(retval);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let u = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .updates
        .clone();
    if let Some(arc) = u {
        let p = arc.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(retval, p);
    }
    S_OK
}

unsafe extern "win64" fn ud_put_updates(
    this: *mut ComObj<UpdateDownloaderObj>,
    value: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(value).map(Arc::new);
    let prev = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.updates, retained)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ud_begin_download(
    _this: *mut ComObj<UpdateDownloaderObj>,
    _on_progress: *mut c_void,
    _on_completed: *mut c_void,
    _state: *const WuVariant,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ud_download(
    _this: *mut ComObj<UpdateDownloaderObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ud_end_download(
    _this: *mut ComObj<UpdateDownloaderObj>,
    _job: *mut c_void,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

fn update_downloader_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ud_qi as *const () as usize,
            com_add_ref::<UpdateDownloaderObj> as *const () as usize,
            com_release::<UpdateDownloaderObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            ud_get_client_app_id as *const () as usize,
            ud_put_client_app_id as *const () as usize,
            ud_get_is_forced as *const () as usize,
            ud_put_is_forced as *const () as usize,
            ud_get_priority as *const () as usize,
            ud_put_priority as *const () as usize,
            ud_get_updates as *const () as usize,
            ud_put_updates as *const () as usize,
            ud_begin_download as *const () as usize,
            ud_download as *const () as usize,
            ud_end_download as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IUpdateInstaller (28 vtable slots)
// ---------------------------------------------------------------------------

struct UpdateInstallerState {
    client_app_id: String,
    is_forced: i16,
    parent_hwnd: usize,
    parent_window: Option<Arc<ComPtr>>,
    updates: Option<Arc<ComPtr>>,
    allow_source_prompts: i16,
}

struct UpdateInstallerObj {
    state: Mutex<UpdateInstallerState>,
}

impl Drop for UpdateInstallerObj {
    fn drop(&mut self) {
        let (pw, u) = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (g.parent_window.take(), g.updates.take())
        };
        drop(pw);
        drop(u);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_update_installer() -> *mut ComObj<UpdateInstallerObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        update_installer_vtbl(),
        UpdateInstallerObj {
            state: Mutex::new(UpdateInstallerState {
                client_app_id: String::new(),
                is_forced: VARIANT_FALSE,
                parent_hwnd: 0,
                parent_window: None,
                updates: None,
                allow_source_prompts: VARIANT_TRUE,
            }),
        },
    )
}

unsafe extern "win64" fn ui_qi(
    this: *mut ComObj<UpdateInstallerObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IUPDATE_INSTALLER])
}

unsafe extern "win64" fn ui_get_client_app_id(
    this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id
        .clone();
    let b = alloc_bstr(&s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(retval, b);
    S_OK
}

unsafe extern "win64" fn ui_put_client_app_id(
    this: *mut ComObj<UpdateInstallerObj>,
    value: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if value.is_null() { String::new() } else { from_wide(value) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id = s;
    S_OK
}

unsafe extern "win64" fn ui_get_is_forced(
    this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut i16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_forced;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn ui_put_is_forced(
    this: *mut ComObj<UpdateInstallerObj>,
    value: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_forced = value;
    S_OK
}

unsafe extern "win64" fn ui_get_parent_hwnd(
    this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut HWND,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let h = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parent_hwnd;
    std::ptr::write_unaligned(retval, h as HWND);
    S_OK
}

unsafe extern "win64" fn ui_put_parent_hwnd(
    this: *mut ComObj<UpdateInstallerObj>,
    value: HWND,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parent_hwnd = value as usize;
    S_OK
}

unsafe extern "win64" fn ui_put_parent_window(
    this: *mut ComObj<UpdateInstallerObj>,
    value: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(value).map(Arc::new);
    let prev = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.parent_window, retained)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ui_get_parent_window(
    this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    write_null_out(retval);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let pw = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parent_window
        .clone();
    if let Some(arc) = pw {
        let p = arc.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(retval, p);
    }
    S_OK
}

unsafe extern "win64" fn ui_get_updates(
    this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    write_null_out(retval);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let u = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .updates
        .clone();
    if let Some(arc) = u {
        let p = arc.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(retval, p);
    }
    S_OK
}

unsafe extern "win64" fn ui_put_updates(
    this: *mut ComObj<UpdateInstallerObj>,
    value: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(value).map(Arc::new);
    let prev = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.updates, retained)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ui_begin_install(
    _this: *mut ComObj<UpdateInstallerObj>,
    _p: *mut c_void,
    _c: *mut c_void,
    _s: *const WuVariant,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ui_begin_uninstall(
    _this: *mut ComObj<UpdateInstallerObj>,
    _p: *mut c_void,
    _c: *mut c_void,
    _s: *const WuVariant,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ui_end_install(
    _this: *mut ComObj<UpdateInstallerObj>,
    _job: *mut c_void,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ui_end_uninstall(
    _this: *mut ComObj<UpdateInstallerObj>,
    _job: *mut c_void,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ui_install(
    _this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ui_run_wizard(
    _this: *mut ComObj<UpdateInstallerObj>,
    _title: *const u16,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ui_get_is_busy(
    _this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn ui_uninstall(
    _this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    write_null_out(retval);
    E_NOTIMPL
}

unsafe extern "win64" fn ui_get_allow_source_prompts(
    this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut i16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allow_source_prompts;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn ui_put_allow_source_prompts(
    this: *mut ComObj<UpdateInstallerObj>,
    value: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allow_source_prompts = value;
    S_OK
}

unsafe extern "win64" fn ui_get_reboot_required_before_installation(
    _this: *mut ComObj<UpdateInstallerObj>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_FALSE);
    S_OK
}

fn update_installer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 28]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ui_qi as *const () as usize,
            com_add_ref::<UpdateInstallerObj> as *const () as usize,
            com_release::<UpdateInstallerObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            ui_get_client_app_id as *const () as usize,
            ui_put_client_app_id as *const () as usize,
            ui_get_is_forced as *const () as usize,
            ui_put_is_forced as *const () as usize,
            ui_get_parent_hwnd as *const () as usize,
            ui_put_parent_hwnd as *const () as usize,
            ui_put_parent_window as *const () as usize,
            ui_get_parent_window as *const () as usize,
            ui_get_updates as *const () as usize,
            ui_put_updates as *const () as usize,
            ui_begin_install as *const () as usize,
            ui_begin_uninstall as *const () as usize,
            ui_end_install as *const () as usize,
            ui_end_uninstall as *const () as usize,
            ui_install as *const () as usize,
            ui_run_wizard as *const () as usize,
            ui_get_is_busy as *const () as usize,
            ui_uninstall as *const () as usize,
            ui_get_allow_source_prompts as *const () as usize,
            ui_put_allow_source_prompts as *const () as usize,
            ui_get_reboot_required_before_installation as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IUpdateSession (15 vtable slots)
// ---------------------------------------------------------------------------

struct UpdateSessionState {
    client_app_id: String,
    web_proxy: Option<Arc<ComPtr>>,
}

struct UpdateSessionObj {
    state: Mutex<UpdateSessionState>,
}

impl Drop for UpdateSessionObj {
    fn drop(&mut self) {
        let wp = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .web_proxy
            .take();
        drop(wp);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_update_session() -> *mut ComObj<UpdateSessionObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        update_session_vtbl(),
        UpdateSessionObj {
            state: Mutex::new(UpdateSessionState {
                client_app_id: String::new(),
                web_proxy: None,
            }),
        },
    )
}

unsafe extern "win64" fn us_qi(
    this: *mut ComObj<UpdateSessionObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IUPDATE_SESSION])
}

unsafe extern "win64" fn us_get_client_app_id(
    this: *mut ComObj<UpdateSessionObj>,
    retval: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id
        .clone();
    let b = alloc_bstr(&s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(retval, b);
    S_OK
}

unsafe extern "win64" fn us_put_client_app_id(
    this: *mut ComObj<UpdateSessionObj>,
    value: *const u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if value.is_null() { String::new() } else { from_wide(value) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .client_app_id = s;
    S_OK
}

unsafe extern "win64" fn us_get_read_only(
    _this: *mut ComObj<UpdateSessionObj>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn us_get_web_proxy(
    this: *mut ComObj<UpdateSessionObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    write_null_out(retval);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let wp = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .web_proxy
        .clone();
    if let Some(arc) = wp {
        let p = arc.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(retval, p);
    }
    S_OK
}

unsafe extern "win64" fn us_put_web_proxy(
    this: *mut ComObj<UpdateSessionObj>,
    value: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(value).map(Arc::new);
    let prev = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.web_proxy, retained)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn us_create_update_searcher(
    _this: *mut ComObj<UpdateSessionObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, create_update_searcher() as *mut c_void);
    S_OK
}

unsafe extern "win64" fn us_create_update_downloader(
    _this: *mut ComObj<UpdateSessionObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, create_update_downloader() as *mut c_void);
    S_OK
}

unsafe extern "win64" fn us_create_update_installer(
    _this: *mut ComObj<UpdateSessionObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, create_update_installer() as *mut c_void);
    S_OK
}

fn update_session_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            us_qi as *const () as usize,
            com_add_ref::<UpdateSessionObj> as *const () as usize,
            com_release::<UpdateSessionObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            us_get_client_app_id as *const () as usize,
            us_put_client_app_id as *const () as usize,
            us_get_read_only as *const () as usize,
            us_get_web_proxy as *const () as usize,
            us_put_web_proxy as *const () as usize,
            us_create_update_searcher as *const () as usize,
            us_create_update_downloader as *const () as usize,
            us_create_update_installer as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ISystemInformation (9 vtable slots)
// ---------------------------------------------------------------------------

struct SystemInfoObj;

impl Drop for SystemInfoObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_system_info() -> *mut ComObj<SystemInfoObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(system_info_vtbl(), SystemInfoObj)
}

unsafe extern "win64" fn si_qi(
    this: *mut ComObj<SystemInfoObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISYSTEM_INFORMATION])
}

unsafe extern "win64" fn si_get_oem_hardware_support_link(
    _this: *mut ComObj<SystemInfoObj>,
    retval: *mut *mut u16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    let b = alloc_bstr("");
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(retval, b);
    S_OK
}

unsafe extern "win64" fn si_get_reboot_required(
    _this: *mut ComObj<SystemInfoObj>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_FALSE);
    S_OK
}

fn system_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            si_qi as *const () as usize,
            com_add_ref::<SystemInfoObj> as *const () as usize,
            com_release::<SystemInfoObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            si_get_oem_hardware_support_link as *const () as usize,
            si_get_reboot_required as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IAutomaticUpdatesSettings (17 vtable slots) & IAutomaticUpdates (14 slots)
// ---------------------------------------------------------------------------

struct AuSettingsState {
    notification_level: i32,
    scheduled_day: i32,
    scheduled_time: i32,
}

struct AuSettingsObj {
    state: Mutex<AuSettingsState>,
}

impl Drop for AuSettingsObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_au_settings() -> *mut ComObj<AuSettingsObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        au_settings_vtbl(),
        AuSettingsObj {
            state: Mutex::new(AuSettingsState {
                notification_level: AUNL_DISABLED,
                scheduled_day: 0,
                scheduled_time: 3,
            }),
        },
    )
}

unsafe extern "win64" fn aus_qi(
    this: *mut ComObj<AuSettingsObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IAUTOMATIC_UPDATES_SETTINGS])
}

unsafe extern "win64" fn aus_get_notification_level(
    this: *mut ComObj<AuSettingsObj>,
    retval: *mut i32,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .notification_level;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn aus_put_notification_level(
    this: *mut ComObj<AuSettingsObj>,
    value: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .notification_level = value;
    S_OK
}

unsafe extern "win64" fn aus_get_read_only(
    _this: *mut ComObj<AuSettingsObj>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn aus_get_required(
    _this: *mut ComObj<AuSettingsObj>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn aus_get_sched_day(
    this: *mut ComObj<AuSettingsObj>,
    retval: *mut i32,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scheduled_day;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn aus_put_sched_day(
    this: *mut ComObj<AuSettingsObj>,
    value: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scheduled_day = value;
    S_OK
}

unsafe extern "win64" fn aus_get_sched_time(
    this: *mut ComObj<AuSettingsObj>,
    retval: *mut LONG,
) -> HRESULT {
    if this.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scheduled_time;
    std::ptr::write_unaligned(retval, v);
    S_OK
}

unsafe extern "win64" fn aus_put_sched_time(
    this: *mut ComObj<AuSettingsObj>,
    value: LONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scheduled_time = value;
    S_OK
}

unsafe extern "win64" fn aus_refresh(_this: *mut ComObj<AuSettingsObj>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn aus_save(_this: *mut ComObj<AuSettingsObj>) -> HRESULT {
    S_OK
}

fn au_settings_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            aus_qi as *const () as usize,
            com_add_ref::<AuSettingsObj> as *const () as usize,
            com_release::<AuSettingsObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            aus_get_notification_level as *const () as usize,
            aus_put_notification_level as *const () as usize,
            aus_get_read_only as *const () as usize,
            aus_get_required as *const () as usize,
            aus_get_sched_day as *const () as usize,
            aus_put_sched_day as *const () as usize,
            aus_get_sched_time as *const () as usize,
            aus_put_sched_time as *const () as usize,
            aus_refresh as *const () as usize,
            aus_save as *const () as usize,
        ]
    })
}

struct AutoUpdatesObj {
    paused: Mutex<bool>,
}

impl Drop for AutoUpdatesObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_auto_updates() -> *mut ComObj<AutoUpdatesObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(auto_updates_vtbl(), AutoUpdatesObj { paused: Mutex::new(false) })
}

unsafe extern "win64" fn au_qi(
    this: *mut ComObj<AutoUpdatesObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IAUTOMATIC_UPDATES])
}

unsafe extern "win64" fn au_detect_now(_this: *mut ComObj<AutoUpdatesObj>) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn au_pause(this: *mut ComObj<AutoUpdatesObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).paused.lock().unwrap_or_else(|e| e.into_inner()) = true;
    S_OK
}

unsafe extern "win64" fn au_resume(this: *mut ComObj<AutoUpdatesObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).paused.lock().unwrap_or_else(|e| e.into_inner()) = false;
    S_OK
}

unsafe extern "win64" fn au_show_settings_dialog(_this: *mut ComObj<AutoUpdatesObj>) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn au_get_settings(
    _this: *mut ComObj<AutoUpdatesObj>,
    retval: *mut *mut c_void,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, create_au_settings() as *mut c_void);
    S_OK
}

unsafe extern "win64" fn au_get_service_enabled(
    _this: *mut ComObj<AutoUpdatesObj>,
    retval: *mut i16,
) -> HRESULT {
    if retval.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(retval, VARIANT_FALSE);
    S_OK
}

unsafe extern "win64" fn au_enable_service(_this: *mut ComObj<AutoUpdatesObj>) -> HRESULT {
    E_NOTIMPL
}

fn auto_updates_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            au_qi as *const () as usize,
            com_add_ref::<AutoUpdatesObj> as *const () as usize,
            com_release::<AutoUpdatesObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            au_detect_now as *const () as usize,
            au_pause as *const () as usize,
            au_resume as *const () as usize,
            au_show_settings_dialog as *const () as usize,
            au_get_settings as *const () as usize,
            au_get_service_enabled as *const () as usize,
            au_enable_service as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IWindowsUpdateAgentInfo (8 vtable slots)
// ---------------------------------------------------------------------------

struct AgentInfoObj;

impl Drop for AgentInfoObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_agent_info() -> *mut ComObj<AgentInfoObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(agent_info_vtbl(), AgentInfoObj)
}

unsafe extern "win64" fn ai_qi(
    this: *mut ComObj<AgentInfoObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IWINDOWS_UPDATE_AGENT_INFO])
}

unsafe extern "win64" fn ai_get_info(
    _this: *mut ComObj<AgentInfoObj>,
    var_info_id: *const WuVariant,
    retval: *mut WuVariant,
) -> HRESULT {
    if var_info_id.is_null() || retval.is_null() {
        return E_POINTER;
    }
    let id = std::ptr::read_unaligned(var_info_id);
    if id.vt != VT_BSTR || id.val1 == 0 {
        return E_INVALIDARG;
    }
    let key = from_wide(id.val1 as usize as *const u16);
    let mut out = WuVariant::default();
    if key.eq_ignore_ascii_case("ApiMajorVersion") {
        out.vt = VT_I4;
        out.val1 = 2;
    } else if key.eq_ignore_ascii_case("ApiMinorVersion") {
        out.vt = VT_I4;
        out.val1 = 0;
    } else if key.eq_ignore_ascii_case("ProductVersionString") {
        let b = alloc_bstr("10.0.19041.1");
        if b.is_null() {
            return E_OUTOFMEMORY;
        }
        out.vt = VT_BSTR;
        out.val1 = b as usize as u64;
    } else {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(retval, out);
    S_OK
}

fn agent_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ai_qi as *const () as usize,
            com_add_ref::<AgentInfoObj> as *const () as usize,
            com_release::<AgentInfoObj> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            ai_get_info as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports (wuapi.spec)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum WuClass {
    UpdateSession,
    AutomaticUpdates,
    SystemInformation,
    UpdateInstaller,
    AgentInfo,
}

struct WuClassFactory {
    kind: WuClass,
}

impl Drop for WuClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn wucf_qi(
    this: *mut ComObj<WuClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn wucf_create_instance(
    this: *mut ComObj<WuClassFactory>,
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
    if this.is_null() {
        return E_INVALIDARG;
    }
    match ComObj::inner(this).kind {
        WuClass::UpdateSession => {
            let obj = create_update_session();
            let hr = us_qi(obj, riid, ppv);
            com_release(obj);
            hr
        }
        WuClass::AutomaticUpdates => {
            let obj = create_auto_updates();
            let hr = au_qi(obj, riid, ppv);
            com_release(obj);
            hr
        }
        WuClass::SystemInformation => {
            let obj = create_system_info();
            let hr = si_qi(obj, riid, ppv);
            com_release(obj);
            hr
        }
        WuClass::UpdateInstaller => {
            let obj = create_update_installer();
            let hr = ui_qi(obj, riid, ppv);
            com_release(obj);
            hr
        }
        WuClass::AgentInfo => {
            let obj = create_agent_info();
            let hr = ai_qi(obj, riid, ppv);
            com_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn wucf_lock_server(
    _this: *mut ComObj<WuClassFactory>,
    lock: BOOL,
) -> HRESULT {
    if lock != FALSE {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn wucf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wucf_qi as *const () as usize,
            com_add_ref::<WuClassFactory> as *const () as usize,
            com_release::<WuClassFactory> as *const () as usize,
            wucf_create_instance as *const () as usize,
            wucf_lock_server as *const () as usize,
        ]
    })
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
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    let kind = if clsid == CLSID_UPDATE_SESSION {
        WuClass::UpdateSession
    } else if clsid == CLSID_AUTOMATIC_UPDATES {
        WuClass::AutomaticUpdates
    } else if clsid == CLSID_SYSTEM_INFORMATION {
        WuClass::SystemInformation
    } else if clsid == CLSID_UPDATE_INSTALLER {
        WuClass::UpdateInstaller
    } else if clsid == CLSID_WINDOWS_UPDATE_AGENT_INFO {
        WuClass::AgentInfo
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(wucf_vtbl(), WuClassFactory { kind });
    let hr = wucf_qi(cf, riid, ppv);
    com_release(cf);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::oleaut32::SysFreeString;

    #[test]
    fn update_session_searcher_downloader_installer_flow() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_UPDATE_SESSION, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IUPDATE_SESSION as *const Guid as u64,
                    &mut sess as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(cf);

            // ClientApplicationID round-trip.
            let app_id = alloc_bstr("TestUpdater");
            assert_eq!(com_call_slot(sess, 8, app_id as u64, 0, 0), S_OK);
            SysFreeString(app_id);
            let mut got_id: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 7, &mut got_id as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(got_id), "TestUpdater");
            SysFreeString(got_id);

            // CreateUpdateSearcher -> Search & EscapeString.
            let mut searcher: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 12, &mut searcher as *mut _ as u64, 0, 0), S_OK);
            assert!(!searcher.is_null());

            let raw = alloc_bstr("Title='Foo'");
            let mut esc: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(searcher, 17, raw as u64, &mut esc as *mut _ as u64, 0), S_OK);
            assert_eq!(from_wide(esc), "Title=''Foo''");
            SysFreeString(raw);
            SysFreeString(esc);

            let mut sr: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(searcher, 19, 0, &mut sr as *mut _ as u64, 0), S_OK);
            let mut code = -1i32;
            assert_eq!(com_call_slot(sr, 7, &mut code as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(code, ORC_SUCCEEDED);
            let mut updates: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sr, 9, &mut updates as *mut _ as u64, 0, 0), S_OK);
            let mut count = -1i32;
            assert_eq!(com_call_slot(updates, 10, &mut count as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(count, 0);
            com_call_release(updates);
            com_call_release(sr);
            com_call_release(searcher);

            // CreateUpdateDownloader & CreateUpdateInstaller.
            let mut dl: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 13, &mut dl as *mut _ as u64, 0, 0), S_OK);
            com_call_release(dl);

            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sess, 14, &mut inst as *mut _ as u64, 0, 0), S_OK);
            let mut busy = VARIANT_TRUE;
            assert_eq!(com_call_slot(inst, 23, &mut busy as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(busy, VARIANT_FALSE);
            com_call_release(inst);
            com_call_release(sess);
        }
    }

    #[test]
    fn system_info_auto_updates_and_agent_info() {
        unsafe {
            // ISystemInformation
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_SYSTEM_INFORMATION, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut si: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_ISYSTEM_INFORMATION as *const Guid as u64,
                    &mut si as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(cf);
            let mut reboot = VARIANT_TRUE;
            assert_eq!(com_call_slot(si, 8, &mut reboot as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(reboot, VARIANT_FALSE);
            com_call_release(si);

            // IAutomaticUpdates + IAutomaticUpdatesSettings
            assert_eq!(
                DllGetClassObject(&CLSID_AUTOMATIC_UPDATES, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut au: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IAUTOMATIC_UPDATES as *const Guid as u64,
                    &mut au as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(cf);
            assert_eq!(com_call_slot(au, 8, 0, 0, 0), S_OK); // Pause
            assert_eq!(com_call_slot(au, 9, 0, 0, 0), S_OK); // Resume
            let mut settings: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(au, 11, &mut settings as *mut _ as u64, 0, 0), S_OK);
            let mut level = 0i32;
            assert_eq!(com_call_slot(settings, 7, &mut level as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(level, AUNL_DISABLED);
            com_call_release(settings);
            com_call_release(au);

            // IWindowsUpdateAgentInfo
            assert_eq!(
                DllGetClassObject(&CLSID_WINDOWS_UPDATE_AGENT_INFO, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut ai: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IWINDOWS_UPDATE_AGENT_INFO as *const Guid as u64,
                    &mut ai as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(cf);
            let k = alloc_bstr("ApiMajorVersion");
            let id_var = WuVariant { vt: VT_BSTR, val1: k as usize as u64, ..Default::default() };
            let mut res = WuVariant::default();
            assert_eq!(
                com_call_slot(
                    ai,
                    7,
                    &id_var as *const WuVariant as u64,
                    &mut res as *mut WuVariant as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(res.vt, VT_I4);
            assert_eq!(res.val1, 2);
            SysFreeString(k);
            com_call_release(ai);

            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_wuapi_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("wuapi.dll", sym).is_some(),
                "missing export wuapi.dll!{sym}"
            );
        }
    }
}
