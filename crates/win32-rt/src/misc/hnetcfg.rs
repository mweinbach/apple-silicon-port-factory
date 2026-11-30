// Ported from Wine 11.23 dlls/hnetcfg/ and include/{netfw,icftypes,natupnp}.idl (LGPL-2.1-or-later)
//! `hnetcfg.dll`: Windows Firewall & UPnP NAT COM runtime.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and
//! `DllUnregisterServer` backing:
//! - `CLSID_NetFwMgr` (`INetFwMgr`, `INetFwPolicy`, `INetFwProfile`,
//!   `INetFwAuthorizedApplications`, `INetFwAuthorizedApplication`,
//!   `INetFwOpenPorts`, `INetFwOpenPort`, `INetFwServices`, `INetFwService`,
//!   `INetFwRemoteAdminSettings`, `INetFwIcmpSettings`)
//! - `CLSID_NetFwPolicy2` (`INetFwPolicy2`, `INetFwRules`, `INetFwRule`/`2`/`3`,
//!   `INetFwServiceRestriction`)
//! - `CLSID_NetFwAuthorizedApplication`, `CLSID_NetFwOpenPort`, `CLSID_NetFwRule`
//! - `CLSID_UPnPNAT` (`IUPnPNAT`, `IStaticPortMappingCollection`,
//!   `IStaticPortMapping`, `IDynamicPortMappingCollection`, `INATEventManager`)

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release,
    guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IDispatch, IID_IUnknown,
};
use crate::misc::oleaut32::SysAllocString;
use crate::strings::{read_wide_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, LCID, LONG, LPVOID,
    S_FALSE, S_OK, UINT, ULONG, WORD,
};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (netfw.idl / natupnp.idl)
// ---------------------------------------------------------------------------

pub const CLSID_NET_FW_MGR: Guid = guid("304ce942-6e39-40d8-943a-b913c40c9cd4");
pub const CLSID_NET_FW_POLICY2: Guid = guid("e2b3c97f-6ae1-41ac-817a-f6f92166d7dd");
pub const CLSID_NET_FW_AUTHORIZED_APPLICATION: Guid =
    guid("ec9846b3-2762-4a6b-a214-6acb603462d2");
pub const CLSID_NET_FW_OPEN_PORT: Guid = guid("0ca545c6-37ad-4a6c-bf92-9f7610067ef5");
pub const CLSID_NET_FW_RULE: Guid = guid("2c5bc43e-3369-4c33-ab0c-be9469677af4");
pub const CLSID_UPNP_NAT: Guid = guid("ae1e00aa-3fd5-403c-8a27-2bbdc30cd0e1");

pub const IID_INET_FW_MGR: Guid = guid("f7898af5-cac4-4632-a2ec-da06e5111af2");
pub const IID_INET_FW_POLICY: Guid = guid("d46d2478-9ac9-4008-9dc7-5563ce5536cc");
pub const IID_INET_FW_POLICY2: Guid = guid("98325047-c671-4174-8d81-defcd3f03186");
pub const IID_INET_FW_PROFILE: Guid = guid("174a0dda-e9f9-449d-993b-21ab667ca456");
pub const IID_INET_FW_AUTHORIZED_APPLICATION: Guid =
    guid("b5e64ffa-c2c5-444e-a301-fb5e00018050");
pub const IID_INET_FW_AUTHORIZED_APPLICATIONS: Guid =
    guid("644efd52-ccf9-486c-97a2-39f352570b30");
pub const IID_INET_FW_OPEN_PORT: Guid = guid("e0483ba0-47ff-4d9c-a6d6-7741d0b195f7");
pub const IID_INET_FW_OPEN_PORTS: Guid = guid("c0e9d7fa-e07e-430a-b19a-090ce82d92e2");
pub const IID_INET_FW_SERVICE: Guid = guid("79fd57c8-908e-4a36-9888-d5b3f0a444cf");
pub const IID_INET_FW_SERVICES: Guid = guid("79649bb4-903e-421b-94c9-79848e79f6ee");
pub const IID_INET_FW_REMOTE_ADMIN_SETTINGS: Guid =
    guid("d4becddf-6f73-4a83-b832-9c66874cd20e");
pub const IID_INET_FW_ICMP_SETTINGS: Guid = guid("a6207b2e-7cdd-426a-951e-5e1cbc5afead");
pub const IID_INET_FW_RULE: Guid = guid("af230d27-baba-4e42-aced-f524f22cfce2");
pub const IID_INET_FW_RULE2: Guid = guid("9c27c8da-189b-4dde-89f7-8b39a316782c");
pub const IID_INET_FW_RULE3: Guid = guid("b21563ff-d696-4222-ab46-4e89b73ab34a");
pub const IID_INET_FW_RULES: Guid = guid("9c4c6277-5027-441e-afae-ca1f542da009");
pub const IID_INET_FW_SERVICE_RESTRICTION: Guid = guid("8267bbe3-f890-491c-b7b6-2db1ef0e5d2b");

pub const IID_IUPNP_NAT: Guid = guid("b171c812-cc76-485a-94d8-b6b3a2794e99");
pub const IID_ISTATIC_PORT_MAPPING_COLLECTION: Guid =
    guid("cd1f3e77-66d6-4664-82c7-36dbb641d0f1");
pub const IID_ISTATIC_PORT_MAPPING: Guid = guid("6f10711f-729b-41e5-93b8-f21d0f818df1");
pub const IID_IDYNAMIC_PORT_MAPPING_COLLECTION: Guid =
    guid("b60de00f-156e-4e8d-9ec1-3a2342c10899");
pub const IID_INAT_EVENT_MANAGER: Guid = guid("624bd588-9060-4109-b0b0-1adbbcac32df");
pub const IID_IENUM_VARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as HRESULT;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as HRESULT;

const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;
const VT_BOOL: u16 = 11;
const VT_DISPATCH: u16 = 9;
const VT_EMPTY: u16 = 0;

// Enums from icftypes.idl
const NET_FW_PROFILE_STANDARD: i32 = 1;
const NET_FW_PROFILE2_PRIVATE: i32 = 2;
const NET_FW_PROFILE2_ALL: i32 = 0x7FFF_FFFF;
const NET_FW_IP_VERSION_ANY: i32 = 2;
const NET_FW_SCOPE_ALL: i32 = 0;
const NET_FW_IP_PROTOCOL_TCP: i32 = 6;
const NET_FW_RULE_DIR_IN: i32 = 1;
const NET_FW_ACTION_ALLOW: i32 = 1;
const NET_FW_MODIFY_STATE_OK: i32 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn write_variant_bool(v: *mut u8, val: bool) {
    if v.is_null() {
        return;
    }
    std::ptr::write_bytes(v, 0, 24);
    std::ptr::write_unaligned(v as *mut u16, VT_BOOL);
    std::ptr::write_unaligned(
        v.add(8) as *mut i16,
        if val { VARIANT_TRUE } else { VARIANT_FALSE },
    );
}

unsafe fn write_variant_dispatch(v: *mut u8, disp: *mut c_void) {
    std::ptr::write_bytes(v, 0, 24);
    std::ptr::write_unaligned(v as *mut u16, VT_DISPATCH);
    std::ptr::write_unaligned(v.add(8) as *mut *mut c_void, disp);
}

// ---------------------------------------------------------------------------
// Shared firewall & UPnP NAT state database
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct FwAppData {
    name: String,
    image_path: String,
    ip_version: i32,
    scope: i32,
    remote_addresses: String,
    enabled: bool,
}

impl Default for FwAppData {
    fn default() -> Self {
        Self {
            name: String::new(),
            image_path: String::new(),
            ip_version: NET_FW_IP_VERSION_ANY,
            scope: NET_FW_SCOPE_ALL,
            remote_addresses: "*".to_string(),
            enabled: true,
        }
    }
}

#[derive(Clone)]
struct FwPortData {
    name: String,
    ip_version: i32,
    protocol: i32,
    port: i32,
    scope: i32,
    remote_addresses: String,
    enabled: bool,
    built_in: bool,
}

impl Default for FwPortData {
    fn default() -> Self {
        Self {
            name: String::new(),
            ip_version: NET_FW_IP_VERSION_ANY,
            protocol: NET_FW_IP_PROTOCOL_TCP,
            port: 0,
            scope: NET_FW_SCOPE_ALL,
            remote_addresses: "*".to_string(),
            enabled: true,
            built_in: false,
        }
    }
}

#[derive(Clone)]
struct FwRuleData {
    name: String,
    description: String,
    app_name: String,
    service_name: String,
    protocol: i32,
    local_ports: String,
    remote_ports: String,
    local_addresses: String,
    remote_addresses: String,
    icmp_types: String,
    direction: i32,
    interface_types: String,
    enabled: bool,
    grouping: String,
    profiles: i32,
    edge_traversal: bool,
    action: i32,
    edge_traversal_options: i32,
    local_app_package_id: String,
    local_user_owner: String,
    local_user_auth_list: String,
    remote_user_auth_list: String,
    remote_machine_auth_list: String,
    secure_flags: i32,
}

impl Default for FwRuleData {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            app_name: String::new(),
            service_name: String::new(),
            protocol: 256, // NET_FW_IP_PROTOCOL_ANY
            local_ports: "*".to_string(),
            remote_ports: "*".to_string(),
            local_addresses: "*".to_string(),
            remote_addresses: "*".to_string(),
            icmp_types: "*".to_string(),
            direction: NET_FW_RULE_DIR_IN,
            interface_types: "All".to_string(),
            enabled: false,
            grouping: String::new(),
            profiles: NET_FW_PROFILE2_ALL,
            edge_traversal: false,
            action: NET_FW_ACTION_ALLOW,
            edge_traversal_options: 0,
            local_app_package_id: String::new(),
            local_user_owner: String::new(),
            local_user_auth_list: String::new(),
            remote_user_auth_list: String::new(),
            remote_machine_auth_list: String::new(),
            secure_flags: 0,
        }
    }
}

#[derive(Clone)]
struct UpnpMappingData {
    external_ip: String,
    external_port: i32,
    internal_port: i32,
    protocol: String,
    internal_client: String,
    enabled: bool,
    description: String,
}

#[derive(Default)]
struct FirewallDb {
    firewall_enabled: BTreeMap<i32, bool>,
    exceptions_not_allowed: bool,
    notifications_disabled: bool,
    unicast_disabled: bool,
    block_all_inbound: BTreeMap<i32, bool>,
    default_inbound: BTreeMap<i32, i32>,
    default_outbound: BTreeMap<i32, i32>,
    apps: BTreeMap<String, FwAppData>,
    ports: BTreeMap<(i32, i32), FwPortData>,
    rules: BTreeMap<String, FwRuleData>,
    upnp_static: BTreeMap<(i32, String), UpnpMappingData>,
}

fn fw_db() -> &'static Mutex<FirewallDb> {
    static DB: OnceLock<Mutex<FirewallDb>> = OnceLock::new();
    DB.get_or_init(|| Mutex::new(FirewallDb::default()))
}

// Generic IDispatch stub methods shared by dual interfaces
unsafe extern "win64" fn disp_get_type_info_count(_this: LPVOID, pctinfo: *mut UINT) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn disp_get_type_info(
    _this: LPVOID,
    _itinfo: UINT,
    _lcid: LCID,
    pptinfo: *mut LPVOID,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}
unsafe extern "win64" fn disp_get_ids_of_names(
    _this: LPVOID,
    _riid: *const Guid,
    _names: *const *const u16,
    _cnames: UINT,
    _lcid: LCID,
    _dispids: *mut i32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}
unsafe extern "win64" fn disp_invoke(
    _this: LPVOID,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: LCID,
    _flags: WORD,
    _params: LPVOID,
    _result: LPVOID,
    _excep: LPVOID,
    _arg_err: *mut UINT,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// IEnumVARIANT for Firewall collections (holds raw COM pointers; releases outside locks)
// ---------------------------------------------------------------------------

struct EnumVariantInner {
    state: Mutex<(Vec<usize>, usize)>,
}

impl Drop for EnumVariantInner {
    fn drop(&mut self) {
        let ptrs: Vec<usize> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.0)
        };
        for p in ptrs {
            unsafe {
                com_call_release(p as *mut c_void);
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn enum_var_qi(
    this: *mut ComObj<EnumVariantInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_VARIANT])
}

unsafe extern "win64" fn enum_var_next(
    this: *mut ComObj<EnumVariantInner>,
    celt: ULONG,
    rgvar: *mut u8,
    pcelt_fetched: *mut ULONG,
) -> HRESULT {
    if rgvar.is_null() && celt > 0 {
        return E_POINTER;
    }
    let taken: Vec<usize> = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let avail = st.0.len().saturating_sub(st.1);
        let n = avail.min(celt as usize);
        let slice = st.0[st.1..st.1 + n].to_vec();
        st.1 += n;
        slice
    };
    for (i, ptr) in taken.iter().enumerate() {
        com_call_add_ref(*ptr as *mut c_void);
        write_variant_dispatch(rgvar.add(i * 24), *ptr as *mut c_void);
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, taken.len() as ULONG);
    }
    if taken.len() == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_var_skip(this: *mut ComObj<EnumVariantInner>, celt: ULONG) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let avail = st.0.len().saturating_sub(st.1);
    let step = avail.min(celt as usize);
    st.1 += step;
    if step == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn enum_var_reset(this: *mut ComObj<EnumVariantInner>) -> HRESULT {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1 = 0;
    S_OK
}

unsafe extern "win64" fn enum_var_clone(
    this: *mut ComObj<EnumVariantInner>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    let (items, pos) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.0.clone(), st.1)
    };
    for &p in &items {
        com_call_add_ref(p as *mut c_void);
    }
    let cloned = create_enum_variant(items, pos);
    std::ptr::write_unaligned(ppenum, cloned);
    S_OK
}

fn enum_variant_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        enum_var_qi as *const () as usize,
        com_add_ref::<EnumVariantInner> as *const () as usize,
        com_release::<EnumVariantInner> as *const () as usize,
        enum_var_next as *const () as usize,
        enum_var_skip as *const () as usize,
        enum_var_reset as *const () as usize,
        enum_var_clone as *const () as usize,
    ])
}

fn create_enum_variant(items: Vec<usize>, pos: usize) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        enum_variant_vtbl(),
        EnumVariantInner {
            state: Mutex::new((items, pos)),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// INetFwAuthorizedApplication
// ---------------------------------------------------------------------------

struct FwAppInner {
    data: Mutex<FwAppData>,
}
impl Drop for FwAppInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn fw_app_qi(this: *mut ComObj<FwAppInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_AUTHORIZED_APPLICATION, IID_IDispatch])
}
unsafe extern "win64" fn fw_app_get_name(this: *mut ComObj<FwAppInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn fw_app_put_name(this: *mut ComObj<FwAppInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).name = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn fw_app_get_image(this: *mut ComObj<FwAppInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).image_path.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn fw_app_put_image(this: *mut ComObj<FwAppInner>, v: *const u16) -> HRESULT {
    if v.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).image_path = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn fw_app_get_ip_version(this: *mut ComObj<FwAppInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).ip_version);
    S_OK
}
unsafe extern "win64" fn fw_app_put_ip_version(this: *mut ComObj<FwAppInner>, v: i32) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).ip_version = v;
    S_OK
}
unsafe extern "win64" fn fw_app_get_scope(this: *mut ComObj<FwAppInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).scope);
    S_OK
}
unsafe extern "win64" fn fw_app_put_scope(this: *mut ComObj<FwAppInner>, v: i32) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).scope = v;
    S_OK
}
unsafe extern "win64" fn fw_app_get_remote_addrs(this: *mut ComObj<FwAppInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).remote_addresses.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn fw_app_put_remote_addrs(this: *mut ComObj<FwAppInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).remote_addresses = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn fw_app_get_enabled(this: *mut ComObj<FwAppInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let en = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).enabled;
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_app_put_enabled(this: *mut ComObj<FwAppInner>, v: i16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).enabled = v != 0;
    S_OK
}

fn fw_app_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_app_qi as *const () as usize,
        com_add_ref::<FwAppInner> as *const () as usize,
        com_release::<FwAppInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_app_get_name as *const () as usize,
        fw_app_put_name as *const () as usize,
        fw_app_get_image as *const () as usize,
        fw_app_put_image as *const () as usize,
        fw_app_get_ip_version as *const () as usize,
        fw_app_put_ip_version as *const () as usize,
        fw_app_get_scope as *const () as usize,
        fw_app_put_scope as *const () as usize,
        fw_app_get_remote_addrs as *const () as usize,
        fw_app_put_remote_addrs as *const () as usize,
        fw_app_get_enabled as *const () as usize,
        fw_app_put_enabled as *const () as usize,
    ])
}

fn create_fw_app(data: FwAppData) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(fw_app_vtbl(), FwAppInner { data: Mutex::new(data) }) as *mut c_void
}

// ---------------------------------------------------------------------------
// INetFwAuthorizedApplications
// ---------------------------------------------------------------------------

struct FwAppsInner;
impl Drop for FwAppsInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn fw_apps_qi(this: *mut ComObj<FwAppsInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_AUTHORIZED_APPLICATIONS, IID_IDispatch])
}
unsafe extern "win64" fn fw_apps_get_count(_this: *mut ComObj<FwAppsInner>, count: *mut LONG) -> HRESULT {
    if count.is_null() { return E_POINTER; }
    let n = fw_db().lock().unwrap_or_else(|e| e.into_inner()).apps.len() as LONG;
    std::ptr::write_unaligned(count, n);
    S_OK
}
unsafe extern "win64" fn fw_apps_add(_this: *mut ComObj<FwAppsInner>, app: *mut c_void) -> HRESULT {
    if app.is_null() { return E_POINTER; }
    // Read fields via COM vtable OUTSIDE the db lock!
    let mut name_bstr: *mut u16 = std::ptr::null_mut();
    let mut img_bstr: *mut u16 = std::ptr::null_mut();
    let mut enabled: i16 = VARIANT_TRUE;
    let _ = com_call_slot(app, 7, (&mut name_bstr as *mut *mut u16) as u64, 0, 0);
    let _ = com_call_slot(app, 9, (&mut img_bstr as *mut *mut u16) as u64, 0, 0);
    let _ = com_call_slot(app, 17, (&mut enabled as *mut i16) as u64, 0, 0);
    let name = read_wide_z(name_bstr, DEFAULT_MAX_STR_LEN);
    let image_path = read_wide_z(img_bstr, DEFAULT_MAX_STR_LEN);
    crate::misc::oleaut32::SysFreeString(name_bstr);
    crate::misc::oleaut32::SysFreeString(img_bstr);
    if image_path.is_empty() {
        return E_INVALIDARG;
    }
    let key = image_path.to_ascii_lowercase();
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).apps.insert(
        key,
        FwAppData {
            name,
            image_path,
            enabled: enabled != 0,
            ..FwAppData::default()
        },
    );
    S_OK
}
unsafe extern "win64" fn fw_apps_remove(_this: *mut ComObj<FwAppsInner>, image: *const u16) -> HRESULT {
    if image.is_null() { return E_INVALIDARG; }
    let key = read_wide_z(image, DEFAULT_MAX_STR_LEN).to_ascii_lowercase();
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).apps.remove(&key);
    S_OK
}
unsafe extern "win64" fn fw_apps_item(
    _this: *mut ComObj<FwAppsInner>,
    image: *const u16,
    out_app: *mut *mut c_void,
) -> HRESULT {
    if out_app.is_null() { return E_POINTER; }
    write_null_out(out_app);
    if image.is_null() { return E_INVALIDARG; }
    let key = read_wide_z(image, DEFAULT_MAX_STR_LEN).to_ascii_lowercase();
    let found = fw_db().lock().unwrap_or_else(|e| e.into_inner()).apps.get(&key).cloned();
    match found {
        Some(data) => {
            std::ptr::write_unaligned(out_app, create_fw_app(data));
            S_OK
        }
        None => HRESULT_FILE_NOT_FOUND,
    }
}
unsafe extern "win64" fn fw_apps_new_enum(_this: *mut ComObj<FwAppsInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let items: Vec<FwAppData> = fw_db().lock().unwrap_or_else(|e| e.into_inner()).apps.values().cloned().collect();
    let ptrs: Vec<usize> = items.into_iter().map(|d| create_fw_app(d) as usize).collect();
    std::ptr::write_unaligned(out, create_enum_variant(ptrs, 0));
    S_OK
}

fn fw_apps_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_apps_qi as *const () as usize,
        com_add_ref::<FwAppsInner> as *const () as usize,
        com_release::<FwAppsInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_apps_get_count as *const () as usize,
        fw_apps_add as *const () as usize,
        fw_apps_remove as *const () as usize,
        fw_apps_item as *const () as usize,
        fw_apps_new_enum as *const () as usize,
    ])
}

fn create_fw_apps() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(fw_apps_vtbl(), FwAppsInner) as *mut c_void
}

// ---------------------------------------------------------------------------
// INetFwOpenPort & INetFwOpenPorts
// ---------------------------------------------------------------------------

struct FwPortInner {
    data: Mutex<FwPortData>,
}
impl Drop for FwPortInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn fw_port_qi(this: *mut ComObj<FwPortInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_OPEN_PORT, IID_IDispatch])
}
unsafe extern "win64" fn fw_port_get_name(this: *mut ComObj<FwPortInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn fw_port_put_name(this: *mut ComObj<FwPortInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).name = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn fw_port_get_ip_version(this: *mut ComObj<FwPortInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).ip_version);
    S_OK
}
unsafe extern "win64" fn fw_port_put_ip_version(this: *mut ComObj<FwPortInner>, v: i32) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).ip_version = v;
    S_OK
}
unsafe extern "win64" fn fw_port_get_protocol(this: *mut ComObj<FwPortInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).protocol);
    S_OK
}
unsafe extern "win64" fn fw_port_put_protocol(this: *mut ComObj<FwPortInner>, v: i32) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).protocol = v;
    S_OK
}
unsafe extern "win64" fn fw_port_get_port(this: *mut ComObj<FwPortInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).port);
    S_OK
}
unsafe extern "win64" fn fw_port_put_port(this: *mut ComObj<FwPortInner>, v: i32) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).port = v;
    S_OK
}
unsafe extern "win64" fn fw_port_get_scope(this: *mut ComObj<FwPortInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).scope);
    S_OK
}
unsafe extern "win64" fn fw_port_put_scope(this: *mut ComObj<FwPortInner>, v: i32) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).scope = v;
    S_OK
}
unsafe extern "win64" fn fw_port_get_remote_addrs(this: *mut ComObj<FwPortInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).remote_addresses.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn fw_port_put_remote_addrs(this: *mut ComObj<FwPortInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).remote_addresses = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn fw_port_get_enabled(this: *mut ComObj<FwPortInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let en = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).enabled;
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_port_put_enabled(this: *mut ComObj<FwPortInner>, v: i16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).enabled = v != 0;
    S_OK
}
unsafe extern "win64" fn fw_port_get_built_in(this: *mut ComObj<FwPortInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let bi = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).built_in;
    std::ptr::write_unaligned(out, if bi { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

fn fw_port_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_port_qi as *const () as usize,
        com_add_ref::<FwPortInner> as *const () as usize,
        com_release::<FwPortInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_port_get_name as *const () as usize,
        fw_port_put_name as *const () as usize,
        fw_port_get_ip_version as *const () as usize,
        fw_port_put_ip_version as *const () as usize,
        fw_port_get_protocol as *const () as usize,
        fw_port_put_protocol as *const () as usize,
        fw_port_get_port as *const () as usize,
        fw_port_put_port as *const () as usize,
        fw_port_get_scope as *const () as usize,
        fw_port_put_scope as *const () as usize,
        fw_port_get_remote_addrs as *const () as usize,
        fw_port_put_remote_addrs as *const () as usize,
        fw_port_get_enabled as *const () as usize,
        fw_port_put_enabled as *const () as usize,
        fw_port_get_built_in as *const () as usize,
    ])
}

fn create_fw_port(data: FwPortData) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(fw_port_vtbl(), FwPortInner { data: Mutex::new(data) }) as *mut c_void
}

struct FwPortsInner;
impl Drop for FwPortsInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn fw_ports_qi(this: *mut ComObj<FwPortsInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_OPEN_PORTS, IID_IDispatch])
}
unsafe extern "win64" fn fw_ports_get_count(_this: *mut ComObj<FwPortsInner>, out: *mut LONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, fw_db().lock().unwrap_or_else(|e| e.into_inner()).ports.len() as LONG);
    S_OK
}
unsafe extern "win64" fn fw_ports_add(_this: *mut ComObj<FwPortsInner>, port_obj: *mut c_void) -> HRESULT {
    if port_obj.is_null() { return E_POINTER; }
    let mut name_bstr: *mut u16 = std::ptr::null_mut();
    let mut proto = NET_FW_IP_PROTOCOL_TCP;
    let mut port = 0i32;
    let mut enabled: i16 = VARIANT_TRUE;
    let _ = com_call_slot(port_obj, 7, (&mut name_bstr as *mut *mut u16) as u64, 0, 0);
    let _ = com_call_slot(port_obj, 11, (&mut proto as *mut i32) as u64, 0, 0);
    let _ = com_call_slot(port_obj, 13, (&mut port as *mut i32) as u64, 0, 0);
    let _ = com_call_slot(port_obj, 19, (&mut enabled as *mut i16) as u64, 0, 0);
    let name = read_wide_z(name_bstr, DEFAULT_MAX_STR_LEN);
    crate::misc::oleaut32::SysFreeString(name_bstr);
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).ports.insert(
        (port, proto),
        FwPortData {
            name,
            protocol: proto,
            port,
            enabled: enabled != 0,
            ..FwPortData::default()
        },
    );
    S_OK
}
unsafe extern "win64" fn fw_ports_remove(_this: *mut ComObj<FwPortsInner>, port: LONG, proto: i32) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).ports.remove(&(port, proto));
    S_OK
}
unsafe extern "win64" fn fw_ports_item(_this: *mut ComObj<FwPortsInner>, port: LONG, proto: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let found = fw_db().lock().unwrap_or_else(|e| e.into_inner()).ports.get(&(port, proto)).cloned();
    match found {
        Some(d) => { std::ptr::write_unaligned(out, create_fw_port(d)); S_OK }
        None => HRESULT_FILE_NOT_FOUND,
    }
}
unsafe extern "win64" fn fw_ports_new_enum(_this: *mut ComObj<FwPortsInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let items: Vec<FwPortData> = fw_db().lock().unwrap_or_else(|e| e.into_inner()).ports.values().cloned().collect();
    let ptrs: Vec<usize> = items.into_iter().map(|d| create_fw_port(d) as usize).collect();
    std::ptr::write_unaligned(out, create_enum_variant(ptrs, 0));
    S_OK
}

fn fw_ports_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_ports_qi as *const () as usize,
        com_add_ref::<FwPortsInner> as *const () as usize,
        com_release::<FwPortsInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_ports_get_count as *const () as usize,
        fw_ports_add as *const () as usize,
        fw_ports_remove as *const () as usize,
        fw_ports_item as *const () as usize,
        fw_ports_new_enum as *const () as usize,
    ])
}

fn create_fw_ports() -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(fw_ports_vtbl(), FwPortsInner) as *mut c_void
}

// ---------------------------------------------------------------------------
// INetFwServices, INetFwService, INetFwRemoteAdminSettings, INetFwIcmpSettings
// ---------------------------------------------------------------------------

struct FwServiceInner {
    svc_type: i32,
    enabled: Mutex<bool>,
}
impl Drop for FwServiceInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
unsafe extern "win64" fn fw_svc_qi(this: *mut ComObj<FwServiceInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_SERVICE, IID_IDispatch])
}
unsafe extern "win64" fn fw_svc_get_name(this: *mut ComObj<FwServiceInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let nm = match ComObj::inner(this).svc_type {
        0 => "File and Printer Sharing",
        1 => "UPnP Framework",
        2 => "Remote Desktop",
        _ => "Service",
    };
    std::ptr::write_unaligned(out, alloc_bstr(nm));
    S_OK
}
unsafe extern "win64" fn fw_svc_get_type(this: *mut ComObj<FwServiceInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).svc_type);
    S_OK
}
unsafe extern "win64" fn fw_svc_get_customized(_this: *mut ComObj<FwServiceInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_FALSE);
    S_OK
}
unsafe extern "win64" fn fw_svc_get_ip_version(_this: *mut ComObj<FwServiceInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NET_FW_IP_VERSION_ANY);
    S_OK
}
unsafe extern "win64" fn fw_svc_put_ip_version(_this: *mut ComObj<FwServiceInner>, _v: i32) -> HRESULT { S_OK }
unsafe extern "win64" fn fw_svc_get_scope(_this: *mut ComObj<FwServiceInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NET_FW_SCOPE_ALL);
    S_OK
}
unsafe extern "win64" fn fw_svc_put_scope(_this: *mut ComObj<FwServiceInner>, _v: i32) -> HRESULT { S_OK }
unsafe extern "win64" fn fw_svc_get_remote_addrs(_this: *mut ComObj<FwServiceInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, alloc_bstr("*"));
    S_OK
}
unsafe extern "win64" fn fw_svc_put_remote_addrs(_this: *mut ComObj<FwServiceInner>, _v: *const u16) -> HRESULT { S_OK }
unsafe extern "win64" fn fw_svc_get_enabled(this: *mut ComObj<FwServiceInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let en = *ComObj::inner(this).enabled.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_svc_put_enabled(this: *mut ComObj<FwServiceInner>, v: i16) -> HRESULT {
    *ComObj::inner(this).enabled.lock().unwrap_or_else(|e| e.into_inner()) = v != 0;
    S_OK
}
unsafe extern "win64" fn fw_svc_get_open_ports(_this: *mut ComObj<FwServiceInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_fw_ports());
    S_OK
}
fn fw_svc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_svc_qi as *const () as usize,
        com_add_ref::<FwServiceInner> as *const () as usize,
        com_release::<FwServiceInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_svc_get_name as *const () as usize,
        fw_svc_get_type as *const () as usize,
        fw_svc_get_customized as *const () as usize,
        fw_svc_get_ip_version as *const () as usize,
        fw_svc_put_ip_version as *const () as usize,
        fw_svc_get_scope as *const () as usize,
        fw_svc_put_scope as *const () as usize,
        fw_svc_get_remote_addrs as *const () as usize,
        fw_svc_put_remote_addrs as *const () as usize,
        fw_svc_get_enabled as *const () as usize,
        fw_svc_put_enabled as *const () as usize,
        fw_svc_get_open_ports as *const () as usize,
    ])
}

struct FwServicesInner;
impl Drop for FwServicesInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn fw_svcs_qi(this: *mut ComObj<FwServicesInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_SERVICES, IID_IDispatch])
}
unsafe extern "win64" fn fw_svcs_count(_this: *mut ComObj<FwServicesInner>, out: *mut LONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 3);
    S_OK
}
unsafe extern "win64" fn fw_svcs_item(_this: *mut ComObj<FwServicesInner>, svc_type: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(
        out,
        ComObj::new(fw_svc_vtbl(), FwServiceInner { svc_type, enabled: Mutex::new(false) }) as *mut c_void,
    );
    S_OK
}
unsafe extern "win64" fn fw_svcs_new_enum(_this: *mut ComObj<FwServicesInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_enum_variant(Vec::new(), 0));
    S_OK
}
fn fw_svcs_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_svcs_qi as *const () as usize,
        com_add_ref::<FwServicesInner> as *const () as usize,
        com_release::<FwServicesInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_svcs_count as *const () as usize,
        fw_svcs_item as *const () as usize,
        fw_svcs_new_enum as *const () as usize,
    ])
}

struct FwRemoteAdminState {
    ip_version: i32,
    scope: i32,
    remote_addresses: String,
    enabled: bool,
}

struct FwRemoteAdminInner {
    state: Mutex<FwRemoteAdminState>,
}
impl Drop for FwRemoteAdminInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}

unsafe extern "win64" fn fw_radmin_qi(
    this: *mut ComObj<FwRemoteAdminInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_REMOTE_ADMIN_SETTINGS, IID_IDispatch])
}
unsafe extern "win64" fn fw_radmin_get_ip_version(
    this: *mut ComObj<FwRemoteAdminInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).ip_version;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn fw_radmin_put_ip_version(
    this: *mut ComObj<FwRemoteAdminInner>,
    v: i32,
) -> HRESULT {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).ip_version = v;
    S_OK
}
unsafe extern "win64" fn fw_radmin_get_scope(
    this: *mut ComObj<FwRemoteAdminInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).scope;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn fw_radmin_put_scope(
    this: *mut ComObj<FwRemoteAdminInner>,
    v: i32,
) -> HRESULT {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).scope = v;
    S_OK
}
unsafe extern "win64" fn fw_radmin_get_remote_addrs(
    this: *mut ComObj<FwRemoteAdminInner>,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).remote_addresses.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn fw_radmin_put_remote_addrs(
    this: *mut ComObj<FwRemoteAdminInner>,
    v: *const u16,
) -> HRESULT {
    let s = if v.is_null() { String::new() } else { read_wide_z(v, DEFAULT_MAX_STR_LEN) };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).remote_addresses = s;
    S_OK
}
unsafe extern "win64" fn fw_radmin_get_enabled(
    this: *mut ComObj<FwRemoteAdminInner>,
    out: *mut i16,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).enabled;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_radmin_put_enabled(
    this: *mut ComObj<FwRemoteAdminInner>,
    v: i16,
) -> HRESULT {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).enabled = v != 0;
    S_OK
}

fn fw_radmin_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_radmin_qi as *const () as usize,
        com_add_ref::<FwRemoteAdminInner> as *const () as usize,
        com_release::<FwRemoteAdminInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_radmin_get_ip_version as *const () as usize,
        fw_radmin_put_ip_version as *const () as usize,
        fw_radmin_get_scope as *const () as usize,
        fw_radmin_put_scope as *const () as usize,
        fw_radmin_get_remote_addrs as *const () as usize,
        fw_radmin_put_remote_addrs as *const () as usize,
        fw_radmin_get_enabled as *const () as usize,
        fw_radmin_put_enabled as *const () as usize,
    ])
}

struct FwIcmpSettingsInner {
    flags: Mutex<[bool; 10]>,
}
impl Drop for FwIcmpSettingsInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn fw_icmp_qi(
    this: *mut ComObj<FwIcmpSettingsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_ICMP_SETTINGS, IID_IDispatch])
}

macro_rules! icmp_flag_accessors {
    ($get_fn:ident, $put_fn:ident, $idx:expr) => {
        unsafe extern "win64" fn $get_fn(
            this: *mut ComObj<FwIcmpSettingsInner>,
            out: *mut i16,
        ) -> HRESULT {
            if out.is_null() { return E_POINTER; }
            let v = ComObj::inner(this).flags.lock().unwrap_or_else(|e| e.into_inner())[$idx];
            std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
            S_OK
        }
        unsafe extern "win64" fn $put_fn(
            this: *mut ComObj<FwIcmpSettingsInner>,
            v: i16,
        ) -> HRESULT {
            ComObj::inner(this).flags.lock().unwrap_or_else(|e| e.into_inner())[$idx] = v != 0;
            S_OK
        }
    };
}

icmp_flag_accessors!(fw_icmp_get_0, fw_icmp_put_0, 0);
icmp_flag_accessors!(fw_icmp_get_1, fw_icmp_put_1, 1);
icmp_flag_accessors!(fw_icmp_get_2, fw_icmp_put_2, 2);
icmp_flag_accessors!(fw_icmp_get_3, fw_icmp_put_3, 3);
icmp_flag_accessors!(fw_icmp_get_4, fw_icmp_put_4, 4);
icmp_flag_accessors!(fw_icmp_get_5, fw_icmp_put_5, 5);
icmp_flag_accessors!(fw_icmp_get_6, fw_icmp_put_6, 6);
icmp_flag_accessors!(fw_icmp_get_7, fw_icmp_put_7, 7);
icmp_flag_accessors!(fw_icmp_get_8, fw_icmp_put_8, 8);
icmp_flag_accessors!(fw_icmp_get_9, fw_icmp_put_9, 9);

fn fw_icmp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_icmp_qi as *const () as usize,
        com_add_ref::<FwIcmpSettingsInner> as *const () as usize,
        com_release::<FwIcmpSettingsInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_icmp_get_0 as *const () as usize,
        fw_icmp_put_0 as *const () as usize,
        fw_icmp_get_1 as *const () as usize,
        fw_icmp_put_1 as *const () as usize,
        fw_icmp_get_2 as *const () as usize,
        fw_icmp_put_2 as *const () as usize,
        fw_icmp_get_3 as *const () as usize,
        fw_icmp_put_3 as *const () as usize,
        fw_icmp_get_4 as *const () as usize,
        fw_icmp_put_4 as *const () as usize,
        fw_icmp_get_5 as *const () as usize,
        fw_icmp_put_5 as *const () as usize,
        fw_icmp_get_6 as *const () as usize,
        fw_icmp_put_6 as *const () as usize,
        fw_icmp_get_7 as *const () as usize,
        fw_icmp_put_7 as *const () as usize,
        fw_icmp_get_8 as *const () as usize,
        fw_icmp_put_8 as *const () as usize,
        fw_icmp_get_9 as *const () as usize,
        fw_icmp_put_9 as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// INetFwProfile, INetFwPolicy, INetFwMgr
// ---------------------------------------------------------------------------

struct FwProfileInner {
    profile_type: i32,
}
impl Drop for FwProfileInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}

unsafe extern "win64" fn fw_profile_qi(this: *mut ComObj<FwProfileInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_PROFILE, IID_IDispatch])
}
unsafe extern "win64" fn fw_profile_get_type(this: *mut ComObj<FwProfileInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).profile_type);
    S_OK
}
unsafe extern "win64" fn fw_profile_get_fw_enabled(this: *mut ComObj<FwProfileInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let pt = ComObj::inner(this).profile_type;
    let en = fw_db().lock().unwrap_or_else(|e| e.into_inner()).firewall_enabled.get(&pt).copied().unwrap_or(false);
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_profile_put_fw_enabled(this: *mut ComObj<FwProfileInner>, v: i16) -> HRESULT {
    let pt = ComObj::inner(this).profile_type;
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).firewall_enabled.insert(pt, v != 0);
    S_OK
}
unsafe extern "win64" fn fw_profile_get_exc_not_allowed(_this: *mut ComObj<FwProfileInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = fw_db().lock().unwrap_or_else(|e| e.into_inner()).exceptions_not_allowed;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_profile_put_exc_not_allowed(_this: *mut ComObj<FwProfileInner>, v: i16) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).exceptions_not_allowed = v != 0;
    S_OK
}
unsafe extern "win64" fn fw_profile_get_notif_disabled(_this: *mut ComObj<FwProfileInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = fw_db().lock().unwrap_or_else(|e| e.into_inner()).notifications_disabled;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_profile_put_notif_disabled(_this: *mut ComObj<FwProfileInner>, v: i16) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).notifications_disabled = v != 0;
    S_OK
}
unsafe extern "win64" fn fw_profile_get_unicast_disabled(_this: *mut ComObj<FwProfileInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = fw_db().lock().unwrap_or_else(|e| e.into_inner()).unicast_disabled;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_profile_put_unicast_disabled(_this: *mut ComObj<FwProfileInner>, v: i16) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).unicast_disabled = v != 0;
    S_OK
}
unsafe extern "win64" fn fw_profile_get_remote_admin(_this: *mut ComObj<FwProfileInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(
        out,
        ComObj::new(
            fw_radmin_vtbl(),
            FwRemoteAdminInner {
                state: Mutex::new(FwRemoteAdminState {
                    ip_version: NET_FW_IP_VERSION_ANY,
                    scope: NET_FW_SCOPE_ALL,
                    remote_addresses: "*".to_string(),
                    enabled: false,
                }),
            },
        ) as *mut c_void,
    );
    S_OK
}
unsafe extern "win64" fn fw_profile_get_icmp(_this: *mut ComObj<FwProfileInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(
        out,
        ComObj::new(fw_icmp_vtbl(), FwIcmpSettingsInner { flags: Mutex::new([true; 10]) }) as *mut c_void,
    );
    S_OK
}
unsafe extern "win64" fn fw_profile_get_open_ports(_this: *mut ComObj<FwProfileInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_fw_ports());
    S_OK
}
unsafe extern "win64" fn fw_profile_get_services(_this: *mut ComObj<FwProfileInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(out, ComObj::new(fw_svcs_vtbl(), FwServicesInner) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn fw_profile_get_apps(_this: *mut ComObj<FwProfileInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_fw_apps());
    S_OK
}

fn fw_profile_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_profile_qi as *const () as usize,
        com_add_ref::<FwProfileInner> as *const () as usize,
        com_release::<FwProfileInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_profile_get_type as *const () as usize,
        fw_profile_get_fw_enabled as *const () as usize,
        fw_profile_put_fw_enabled as *const () as usize,
        fw_profile_get_exc_not_allowed as *const () as usize,
        fw_profile_put_exc_not_allowed as *const () as usize,
        fw_profile_get_notif_disabled as *const () as usize,
        fw_profile_put_notif_disabled as *const () as usize,
        fw_profile_get_unicast_disabled as *const () as usize,
        fw_profile_put_unicast_disabled as *const () as usize,
        fw_profile_get_remote_admin as *const () as usize,
        fw_profile_get_icmp as *const () as usize,
        fw_profile_get_open_ports as *const () as usize,
        fw_profile_get_services as *const () as usize,
        fw_profile_get_apps as *const () as usize,
    ])
}

fn create_fw_profile(profile_type: i32) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(fw_profile_vtbl(), FwProfileInner { profile_type }) as *mut c_void
}

struct FwPolicyInner;
impl Drop for FwPolicyInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn fw_policy_qi(this: *mut ComObj<FwPolicyInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_POLICY, IID_IDispatch])
}
unsafe extern "win64" fn fw_policy_get_current_profile(_this: *mut ComObj<FwPolicyInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_fw_profile(NET_FW_PROFILE_STANDARD));
    S_OK
}
unsafe extern "win64" fn fw_policy_get_profile_by_type(_this: *mut ComObj<FwPolicyInner>, pt: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if !(0..=2).contains(&pt) { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, create_fw_profile(pt));
    S_OK
}
fn fw_policy_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_policy_qi as *const () as usize,
        com_add_ref::<FwPolicyInner> as *const () as usize,
        com_release::<FwPolicyInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_policy_get_current_profile as *const () as usize,
        fw_policy_get_profile_by_type as *const () as usize,
    ])
}

struct FwMgrInner;
impl Drop for FwMgrInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn fw_mgr_qi(this: *mut ComObj<FwMgrInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_MGR, IID_IDispatch])
}
unsafe extern "win64" fn fw_mgr_get_local_policy(_this: *mut ComObj<FwMgrInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(out, ComObj::new(fw_policy_vtbl(), FwPolicyInner) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn fw_mgr_get_current_profile_type(_this: *mut ComObj<FwMgrInner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NET_FW_PROFILE_STANDARD);
    S_OK
}
unsafe extern "win64" fn fw_mgr_restore_defaults(_this: *mut ComObj<FwMgrInner>) -> HRESULT {
    *fw_db().lock().unwrap_or_else(|e| e.into_inner()) = FirewallDb::default();
    S_OK
}
unsafe extern "win64" fn fw_mgr_is_port_allowed(
    _this: *mut ComObj<FwMgrInner>,
    _image: *const u16,
    _ip_ver: i32,
    _port: LONG,
    _local_addr: *const u16,
    _proto: i32,
    allowed: *mut u8,
    restricted: *mut u8,
) -> HRESULT {
    if allowed.is_null() || restricted.is_null() { return E_POINTER; }
    write_variant_bool(allowed, true);
    write_variant_bool(restricted, false);
    S_OK
}
unsafe extern "win64" fn fw_mgr_is_icmp_allowed(
    _this: *mut ComObj<FwMgrInner>,
    _ip_ver: i32,
    _local_addr: *const u16,
    _icmp_type: u8,
    allowed: *mut u8,
    restricted: *mut u8,
) -> HRESULT {
    if allowed.is_null() || restricted.is_null() { return E_POINTER; }
    write_variant_bool(allowed, true);
    write_variant_bool(restricted, false);
    S_OK
}
fn fw_mgr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_mgr_qi as *const () as usize,
        com_add_ref::<FwMgrInner> as *const () as usize,
        com_release::<FwMgrInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_mgr_get_local_policy as *const () as usize,
        fw_mgr_get_current_profile_type as *const () as usize,
        fw_mgr_restore_defaults as *const () as usize,
        fw_mgr_is_port_allowed as *const () as usize,
        fw_mgr_is_icmp_allowed as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// INetFwRule / INetFwRule2 / INetFwRule3, INetFwRules, INetFwServiceRestriction, INetFwPolicy2
// ---------------------------------------------------------------------------

struct FwRuleInner {
    data: Mutex<FwRuleData>,
}
impl Drop for FwRuleInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}

unsafe extern "win64" fn fw_rule_qi(this: *mut ComObj<FwRuleInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_RULE, IID_INET_FW_RULE2, IID_INET_FW_RULE3, IID_IDispatch])
}
macro_rules! rule_bstr_accessors {
    ($get_fn:ident, $put_fn:ident, $field:ident) => {
        unsafe extern "win64" fn $get_fn(this: *mut ComObj<FwRuleInner>, out: *mut *mut u16) -> HRESULT {
            if out.is_null() { return E_POINTER; }
            let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).$field.clone();
            std::ptr::write_unaligned(out, alloc_bstr(&s));
            S_OK
        }
        unsafe extern "win64" fn $put_fn(this: *mut ComObj<FwRuleInner>, v: *const u16) -> HRESULT {
            ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).$field = read_wide_z(v, DEFAULT_MAX_STR_LEN);
            S_OK
        }
    };
}
macro_rules! rule_i32_accessors {
    ($get_fn:ident, $put_fn:ident, $field:ident) => {
        unsafe extern "win64" fn $get_fn(this: *mut ComObj<FwRuleInner>, out: *mut i32) -> HRESULT {
            if out.is_null() { return E_POINTER; }
            std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).$field);
            S_OK
        }
        unsafe extern "win64" fn $put_fn(this: *mut ComObj<FwRuleInner>, v: i32) -> HRESULT {
            ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).$field = v;
            S_OK
        }
    };
}
macro_rules! rule_bool_accessors {
    ($get_fn:ident, $put_fn:ident, $field:ident) => {
        unsafe extern "win64" fn $get_fn(this: *mut ComObj<FwRuleInner>, out: *mut i16) -> HRESULT {
            if out.is_null() { return E_POINTER; }
            let b = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).$field;
            std::ptr::write_unaligned(out, if b { VARIANT_TRUE } else { VARIANT_FALSE });
            S_OK
        }
        unsafe extern "win64" fn $put_fn(this: *mut ComObj<FwRuleInner>, v: i16) -> HRESULT {
            ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).$field = v != 0;
            S_OK
        }
    };
}

rule_bstr_accessors!(fw_rule_get_name, fw_rule_put_name, name);
rule_bstr_accessors!(fw_rule_get_desc, fw_rule_put_desc, description);
rule_bstr_accessors!(fw_rule_get_app, fw_rule_put_app, app_name);
rule_bstr_accessors!(fw_rule_get_svc, fw_rule_put_svc, service_name);
rule_i32_accessors!(fw_rule_get_proto, fw_rule_put_proto, protocol);
rule_bstr_accessors!(fw_rule_get_lports, fw_rule_put_lports, local_ports);
rule_bstr_accessors!(fw_rule_get_rports, fw_rule_put_rports, remote_ports);
rule_bstr_accessors!(fw_rule_get_laddrs, fw_rule_put_laddrs, local_addresses);
rule_bstr_accessors!(fw_rule_get_raddrs, fw_rule_put_raddrs, remote_addresses);
rule_bstr_accessors!(fw_rule_get_icmp, fw_rule_put_icmp, icmp_types);
rule_i32_accessors!(fw_rule_get_dir, fw_rule_put_dir, direction);
rule_bstr_accessors!(fw_rule_get_iftypes, fw_rule_put_iftypes, interface_types);
rule_bool_accessors!(fw_rule_get_enabled, fw_rule_put_enabled, enabled);
rule_bstr_accessors!(fw_rule_get_grouping, fw_rule_put_grouping, grouping);
rule_i32_accessors!(fw_rule_get_profiles, fw_rule_put_profiles, profiles);
rule_bool_accessors!(fw_rule_get_edge, fw_rule_put_edge, edge_traversal);
rule_i32_accessors!(fw_rule_get_action, fw_rule_put_action, action);
rule_i32_accessors!(fw_rule_get_edge_opts, fw_rule_put_edge_opts, edge_traversal_options);
rule_bstr_accessors!(fw_rule_get_pkg_id, fw_rule_put_pkg_id, local_app_package_id);
rule_bstr_accessors!(fw_rule_get_user_owner, fw_rule_put_user_owner, local_user_owner);
rule_bstr_accessors!(fw_rule_get_local_users, fw_rule_put_local_users, local_user_auth_list);
rule_bstr_accessors!(fw_rule_get_remote_users, fw_rule_put_remote_users, remote_user_auth_list);
rule_bstr_accessors!(fw_rule_get_remote_machines, fw_rule_put_remote_machines, remote_machine_auth_list);
rule_i32_accessors!(fw_rule_get_secure_flags, fw_rule_put_secure_flags, secure_flags);

unsafe extern "win64" fn fw_rule_get_interfaces(_this: *mut ComObj<FwRuleInner>, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_bytes(out, 0, 24);
    std::ptr::write_unaligned(out as *mut u16, VT_EMPTY);
    S_OK
}
unsafe extern "win64" fn fw_rule_put_interfaces(_this: *mut ComObj<FwRuleInner>, _v: *const u8) -> HRESULT {
    S_OK
}

fn fw_rule_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 57]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_rule_qi as *const () as usize,
        com_add_ref::<FwRuleInner> as *const () as usize,
        com_release::<FwRuleInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_rule_get_name as *const () as usize,
        fw_rule_put_name as *const () as usize,
        fw_rule_get_desc as *const () as usize,
        fw_rule_put_desc as *const () as usize,
        fw_rule_get_app as *const () as usize,
        fw_rule_put_app as *const () as usize,
        fw_rule_get_svc as *const () as usize,
        fw_rule_put_svc as *const () as usize,
        fw_rule_get_proto as *const () as usize,
        fw_rule_put_proto as *const () as usize,
        fw_rule_get_lports as *const () as usize,
        fw_rule_put_lports as *const () as usize,
        fw_rule_get_rports as *const () as usize,
        fw_rule_put_rports as *const () as usize,
        fw_rule_get_laddrs as *const () as usize,
        fw_rule_put_laddrs as *const () as usize,
        fw_rule_get_raddrs as *const () as usize,
        fw_rule_put_raddrs as *const () as usize,
        fw_rule_get_icmp as *const () as usize,
        fw_rule_put_icmp as *const () as usize,
        fw_rule_get_dir as *const () as usize,
        fw_rule_put_dir as *const () as usize,
        fw_rule_get_interfaces as *const () as usize,
        fw_rule_put_interfaces as *const () as usize,
        fw_rule_get_iftypes as *const () as usize,
        fw_rule_put_iftypes as *const () as usize,
        fw_rule_get_enabled as *const () as usize,
        fw_rule_put_enabled as *const () as usize,
        fw_rule_get_grouping as *const () as usize,
        fw_rule_put_grouping as *const () as usize,
        fw_rule_get_profiles as *const () as usize,
        fw_rule_put_profiles as *const () as usize,
        fw_rule_get_edge as *const () as usize,
        fw_rule_put_edge as *const () as usize,
        fw_rule_get_action as *const () as usize,
        fw_rule_put_action as *const () as usize,
        fw_rule_get_edge_opts as *const () as usize,
        fw_rule_put_edge_opts as *const () as usize,
        fw_rule_get_pkg_id as *const () as usize,
        fw_rule_put_pkg_id as *const () as usize,
        fw_rule_get_user_owner as *const () as usize,
        fw_rule_put_user_owner as *const () as usize,
        fw_rule_get_local_users as *const () as usize,
        fw_rule_put_local_users as *const () as usize,
        fw_rule_get_remote_users as *const () as usize,
        fw_rule_put_remote_users as *const () as usize,
        fw_rule_get_remote_machines as *const () as usize,
        fw_rule_put_remote_machines as *const () as usize,
        fw_rule_get_secure_flags as *const () as usize,
        fw_rule_put_secure_flags as *const () as usize,
    ])
}

fn create_fw_rule(data: FwRuleData) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(fw_rule_vtbl(), FwRuleInner { data: Mutex::new(data) }) as *mut c_void
}

struct FwRulesInner;
impl Drop for FwRulesInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn fw_rules_qi(this: *mut ComObj<FwRulesInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_RULES, IID_IDispatch])
}
unsafe extern "win64" fn fw_rules_count(_this: *mut ComObj<FwRulesInner>, out: *mut LONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, fw_db().lock().unwrap_or_else(|e| e.into_inner()).rules.len() as LONG);
    S_OK
}
unsafe extern "win64" fn fw_rules_add(_this: *mut ComObj<FwRulesInner>, rule: *mut c_void) -> HRESULT {
    if rule.is_null() { return E_POINTER; }
    let mut name_bstr: *mut u16 = std::ptr::null_mut();
    let mut app_bstr: *mut u16 = std::ptr::null_mut();
    let mut grp_bstr: *mut u16 = std::ptr::null_mut();
    let mut proto = 256i32;
    let mut dir = NET_FW_RULE_DIR_IN;
    let mut enabled: i16 = VARIANT_FALSE;
    let mut action = NET_FW_ACTION_ALLOW;
    let _ = com_call_slot(rule, 7, (&mut name_bstr as *mut *mut u16) as u64, 0, 0);
    let _ = com_call_slot(rule, 11, (&mut app_bstr as *mut *mut u16) as u64, 0, 0);
    let _ = com_call_slot(rule, 15, (&mut proto as *mut i32) as u64, 0, 0);
    let _ = com_call_slot(rule, 27, (&mut dir as *mut i32) as u64, 0, 0);
    let _ = com_call_slot(rule, 33, (&mut enabled as *mut i16) as u64, 0, 0);
    let _ = com_call_slot(rule, 35, (&mut grp_bstr as *mut *mut u16) as u64, 0, 0);
    let _ = com_call_slot(rule, 41, (&mut action as *mut i32) as u64, 0, 0);
    let name = read_wide_z(name_bstr, DEFAULT_MAX_STR_LEN);
    let app_name = read_wide_z(app_bstr, DEFAULT_MAX_STR_LEN);
    let grouping = read_wide_z(grp_bstr, DEFAULT_MAX_STR_LEN);
    crate::misc::oleaut32::SysFreeString(name_bstr);
    crate::misc::oleaut32::SysFreeString(app_bstr);
    crate::misc::oleaut32::SysFreeString(grp_bstr);
    if name.is_empty() { return E_INVALIDARG; }
    let key = name.to_ascii_lowercase();
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).rules.insert(
        key,
        FwRuleData {
            name,
            app_name,
            protocol: proto,
            direction: dir,
            enabled: enabled != 0,
            grouping,
            action,
            ..FwRuleData::default()
        },
    );
    S_OK
}
unsafe extern "win64" fn fw_rules_remove(_this: *mut ComObj<FwRulesInner>, name: *const u16) -> HRESULT {
    if name.is_null() { return E_INVALIDARG; }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN).to_ascii_lowercase();
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).rules.remove(&key);
    S_OK
}
unsafe extern "win64" fn fw_rules_item(_this: *mut ComObj<FwRulesInner>, name: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if name.is_null() { return E_INVALIDARG; }
    let key = read_wide_z(name, DEFAULT_MAX_STR_LEN).to_ascii_lowercase();
    let found = fw_db().lock().unwrap_or_else(|e| e.into_inner()).rules.get(&key).cloned();
    match found {
        Some(d) => { std::ptr::write_unaligned(out, create_fw_rule(d)); S_OK }
        None => HRESULT_FILE_NOT_FOUND,
    }
}
unsafe extern "win64" fn fw_rules_new_enum(_this: *mut ComObj<FwRulesInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let items: Vec<FwRuleData> = fw_db().lock().unwrap_or_else(|e| e.into_inner()).rules.values().cloned().collect();
    let ptrs: Vec<usize> = items.into_iter().map(|d| create_fw_rule(d) as usize).collect();
    std::ptr::write_unaligned(out, create_enum_variant(ptrs, 0));
    S_OK
}
fn fw_rules_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_rules_qi as *const () as usize,
        com_add_ref::<FwRulesInner> as *const () as usize,
        com_release::<FwRulesInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_rules_count as *const () as usize,
        fw_rules_add as *const () as usize,
        fw_rules_remove as *const () as usize,
        fw_rules_item as *const () as usize,
        fw_rules_new_enum as *const () as usize,
    ])
}

struct FwSvcRestrInner;
impl Drop for FwSvcRestrInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn fw_sr_qi(this: *mut ComObj<FwSvcRestrInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_SERVICE_RESTRICTION, IID_IDispatch])
}
unsafe extern "win64" fn fw_sr_restrict(_this: *mut ComObj<FwSvcRestrInner>, _s: *const u16, _a: *const u16, _r: i16, _sid: i16) -> HRESULT { S_OK }
unsafe extern "win64" fn fw_sr_is_restricted(_this: *mut ComObj<FwSvcRestrInner>, _s: *const u16, _a: *const u16, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_FALSE);
    S_OK
}
unsafe extern "win64" fn fw_sr_rules(_this: *mut ComObj<FwSvcRestrInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(out, ComObj::new(fw_rules_vtbl(), FwRulesInner) as *mut c_void);
    S_OK
}
fn fw_sr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_sr_qi as *const () as usize,
        com_add_ref::<FwSvcRestrInner> as *const () as usize,
        com_release::<FwSvcRestrInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_sr_restrict as *const () as usize,
        fw_sr_is_restricted as *const () as usize,
        fw_sr_rules as *const () as usize,
    ])
}

struct FwPolicy2Inner;
impl Drop for FwPolicy2Inner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn fw_p2_qi(this: *mut ComObj<FwPolicy2Inner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INET_FW_POLICY2, IID_IDispatch])
}
unsafe extern "win64" fn fw_p2_current_profile_types(_this: *mut ComObj<FwPolicy2Inner>, out: *mut LONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NET_FW_PROFILE2_PRIVATE);
    S_OK
}
unsafe extern "win64" fn fw_p2_get_fw_enabled(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let en = fw_db().lock().unwrap_or_else(|e| e.into_inner()).firewall_enabled.get(&pt).copied().unwrap_or(false);
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_p2_put_fw_enabled(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, v: i16) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).firewall_enabled.insert(pt, v != 0);
    S_OK
}
unsafe extern "win64" fn fw_p2_get_excluded(_this: *mut ComObj<FwPolicy2Inner>, _pt: i32, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_bytes(out, 0, 24);
    std::ptr::write_unaligned(out as *mut u16, VT_EMPTY);
    S_OK
}
unsafe extern "win64" fn fw_p2_put_excluded(_this: *mut ComObj<FwPolicy2Inner>, _pt: i32, _v: *const u8) -> HRESULT { S_OK }
unsafe extern "win64" fn fw_p2_get_block_inbound(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let b = fw_db().lock().unwrap_or_else(|e| e.into_inner()).block_all_inbound.get(&pt).copied().unwrap_or(false);
    std::ptr::write_unaligned(out, if b { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_p2_put_block_inbound(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, v: i16) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).block_all_inbound.insert(pt, v != 0);
    S_OK
}
unsafe extern "win64" fn fw_p2_get_notif(_this: *mut ComObj<FwPolicy2Inner>, _pt: i32, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = fw_db().lock().unwrap_or_else(|e| e.into_inner()).notifications_disabled;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_p2_put_notif(_this: *mut ComObj<FwPolicy2Inner>, _pt: i32, v: i16) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).notifications_disabled = v != 0;
    S_OK
}
unsafe extern "win64" fn fw_p2_get_unicast(_this: *mut ComObj<FwPolicy2Inner>, _pt: i32, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = fw_db().lock().unwrap_or_else(|e| e.into_inner()).unicast_disabled;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_p2_put_unicast(_this: *mut ComObj<FwPolicy2Inner>, _pt: i32, v: i16) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).unicast_disabled = v != 0;
    S_OK
}
unsafe extern "win64" fn fw_p2_get_rules(_this: *mut ComObj<FwPolicy2Inner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(out, ComObj::new(fw_rules_vtbl(), FwRulesInner) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn fw_p2_get_service_restriction(_this: *mut ComObj<FwPolicy2Inner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(out, ComObj::new(fw_sr_vtbl(), FwSvcRestrInner) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn fw_p2_enable_rule_group(_this: *mut ComObj<FwPolicy2Inner>, _mask: LONG, group: *const u16, enable: i16) -> HRESULT {
    let g = read_wide_z(group, DEFAULT_MAX_STR_LEN);
    let mut db = fw_db().lock().unwrap_or_else(|e| e.into_inner());
    for rule in db.rules.values_mut() {
        if rule.grouping.eq_ignore_ascii_case(&g) {
            rule.enabled = enable != 0;
        }
    }
    S_OK
}
unsafe extern "win64" fn fw_p2_is_rule_group_enabled(_this: *mut ComObj<FwPolicy2Inner>, _mask: LONG, group: *const u16, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let g = read_wide_z(group, DEFAULT_MAX_STR_LEN);
    let db = fw_db().lock().unwrap_or_else(|e| e.into_inner());
    let any_en = db.rules.values().any(|r| r.grouping.eq_ignore_ascii_case(&g) && r.enabled);
    std::ptr::write_unaligned(out, if any_en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn fw_p2_restore_defaults(_this: *mut ComObj<FwPolicy2Inner>) -> HRESULT {
    *fw_db().lock().unwrap_or_else(|e| e.into_inner()) = FirewallDb::default();
    S_OK
}
unsafe extern "win64" fn fw_p2_get_def_in(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let a = fw_db().lock().unwrap_or_else(|e| e.into_inner()).default_inbound.get(&pt).copied().unwrap_or(NET_FW_ACTION_ALLOW);
    std::ptr::write_unaligned(out, a);
    S_OK
}
unsafe extern "win64" fn fw_p2_put_def_in(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, a: i32) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).default_inbound.insert(pt, a);
    S_OK
}
unsafe extern "win64" fn fw_p2_get_def_out(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let a = fw_db().lock().unwrap_or_else(|e| e.into_inner()).default_outbound.get(&pt).copied().unwrap_or(NET_FW_ACTION_ALLOW);
    std::ptr::write_unaligned(out, a);
    S_OK
}
unsafe extern "win64" fn fw_p2_put_def_out(_this: *mut ComObj<FwPolicy2Inner>, pt: i32, a: i32) -> HRESULT {
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).default_outbound.insert(pt, a);
    S_OK
}
unsafe extern "win64" fn fw_p2_is_rg_curr_enabled(this: *mut ComObj<FwPolicy2Inner>, group: *const u16, out: *mut i16) -> HRESULT {
    fw_p2_is_rule_group_enabled(this, NET_FW_PROFILE2_ALL, group, out)
}
unsafe extern "win64" fn fw_p2_modify_state(_this: *mut ComObj<FwPolicy2Inner>, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NET_FW_MODIFY_STATE_OK);
    S_OK
}

fn fw_policy2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 29]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        fw_p2_qi as *const () as usize,
        com_add_ref::<FwPolicy2Inner> as *const () as usize,
        com_release::<FwPolicy2Inner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        fw_p2_current_profile_types as *const () as usize,
        fw_p2_get_fw_enabled as *const () as usize,
        fw_p2_put_fw_enabled as *const () as usize,
        fw_p2_get_excluded as *const () as usize,
        fw_p2_put_excluded as *const () as usize,
        fw_p2_get_block_inbound as *const () as usize,
        fw_p2_put_block_inbound as *const () as usize,
        fw_p2_get_notif as *const () as usize,
        fw_p2_put_notif as *const () as usize,
        fw_p2_get_unicast as *const () as usize,
        fw_p2_put_unicast as *const () as usize,
        fw_p2_get_rules as *const () as usize,
        fw_p2_get_service_restriction as *const () as usize,
        fw_p2_enable_rule_group as *const () as usize,
        fw_p2_is_rule_group_enabled as *const () as usize,
        fw_p2_restore_defaults as *const () as usize,
        fw_p2_get_def_in as *const () as usize,
        fw_p2_put_def_in as *const () as usize,
        fw_p2_get_def_out as *const () as usize,
        fw_p2_put_def_out as *const () as usize,
        fw_p2_is_rg_curr_enabled as *const () as usize,
        fw_p2_modify_state as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// IUPnPNAT + IStaticPortMappingCollection + IStaticPortMapping
// ---------------------------------------------------------------------------

struct StaticMappingInner {
    data: Mutex<UpnpMappingData>,
}
impl Drop for StaticMappingInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn spm_qi(this: *mut ComObj<StaticMappingInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISTATIC_PORT_MAPPING, IID_IDispatch])
}
unsafe extern "win64" fn spm_ext_ip(this: *mut ComObj<StaticMappingInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).external_ip.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn spm_ext_port(this: *mut ComObj<StaticMappingInner>, out: *mut LONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).external_port);
    S_OK
}
unsafe extern "win64" fn spm_int_port(this: *mut ComObj<StaticMappingInner>, out: *mut LONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).internal_port);
    S_OK
}
unsafe extern "win64" fn spm_proto(this: *mut ComObj<StaticMappingInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).protocol.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn spm_client(this: *mut ComObj<StaticMappingInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).internal_client.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn spm_enabled(this: *mut ComObj<StaticMappingInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let en = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).enabled;
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn spm_desc(this: *mut ComObj<StaticMappingInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).description.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn spm_edit_client(this: *mut ComObj<StaticMappingInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).internal_client = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn spm_enable(this: *mut ComObj<StaticMappingInner>, v: i16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).enabled = v != 0;
    S_OK
}
unsafe extern "win64" fn spm_edit_desc(this: *mut ComObj<StaticMappingInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).description = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn spm_edit_port(this: *mut ComObj<StaticMappingInner>, v: LONG) -> HRESULT {
    ComObj::inner(this).data.lock().unwrap_or_else(|e| e.into_inner()).internal_port = v;
    S_OK
}
fn spm_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        spm_qi as *const () as usize,
        com_add_ref::<StaticMappingInner> as *const () as usize,
        com_release::<StaticMappingInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        spm_ext_ip as *const () as usize,
        spm_ext_port as *const () as usize,
        spm_int_port as *const () as usize,
        spm_proto as *const () as usize,
        spm_client as *const () as usize,
        spm_enabled as *const () as usize,
        spm_desc as *const () as usize,
        spm_edit_client as *const () as usize,
        spm_enable as *const () as usize,
        spm_edit_desc as *const () as usize,
        spm_edit_port as *const () as usize,
    ])
}

struct StaticMapCollInner;
impl Drop for StaticMapCollInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn spmc_qi(this: *mut ComObj<StaticMapCollInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISTATIC_PORT_MAPPING_COLLECTION, IID_IDispatch])
}
unsafe extern "win64" fn spmc_new_enum(_this: *mut ComObj<StaticMapCollInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let vals: Vec<UpnpMappingData> = fw_db().lock().unwrap_or_else(|e| e.into_inner()).upnp_static.values().cloned().collect();
    let ptrs: Vec<usize> = vals.into_iter().map(|d| {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        ComObj::new(spm_vtbl(), StaticMappingInner { data: Mutex::new(d) }) as usize
    }).collect();
    std::ptr::write_unaligned(out, create_enum_variant(ptrs, 0));
    S_OK
}
unsafe extern "win64" fn spmc_item(_this: *mut ComObj<StaticMapCollInner>, port: LONG, proto: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let p = read_wide_z(proto, 32).to_ascii_uppercase();
    let found = fw_db().lock().unwrap_or_else(|e| e.into_inner()).upnp_static.get(&(port, p)).cloned();
    match found {
        Some(d) => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(out, ComObj::new(spm_vtbl(), StaticMappingInner { data: Mutex::new(d) }) as *mut c_void);
            S_OK
        }
        None => HRESULT_FILE_NOT_FOUND,
    }
}
unsafe extern "win64" fn spmc_count(_this: *mut ComObj<StaticMapCollInner>, out: *mut LONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, fw_db().lock().unwrap_or_else(|e| e.into_inner()).upnp_static.len() as LONG);
    S_OK
}
unsafe extern "win64" fn spmc_remove(_this: *mut ComObj<StaticMapCollInner>, port: LONG, proto: *const u16) -> HRESULT {
    let p = read_wide_z(proto, 32).to_ascii_uppercase();
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).upnp_static.remove(&(port, p));
    S_OK
}
unsafe extern "win64" fn spmc_add(
    _this: *mut ComObj<StaticMapCollInner>,
    ext_port: LONG,
    proto: *const u16,
    int_port: LONG,
    client: *const u16,
    enabled: i16,
    desc: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    let p = read_wide_z(proto, 32).to_ascii_uppercase();
    let d = UpnpMappingData {
        external_ip: "127.0.0.1".to_string(),
        external_port: ext_port,
        internal_port: int_port,
        protocol: p.clone(),
        internal_client: read_wide_z(client, 256),
        enabled: enabled != 0,
        description: read_wide_z(desc, 256),
    };
    fw_db().lock().unwrap_or_else(|e| e.into_inner()).upnp_static.insert((ext_port, p), d.clone());
    if !out.is_null() {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(out, ComObj::new(spm_vtbl(), StaticMappingInner { data: Mutex::new(d) }) as *mut c_void);
    }
    S_OK
}
fn spmc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        spmc_qi as *const () as usize,
        com_add_ref::<StaticMapCollInner> as *const () as usize,
        com_release::<StaticMapCollInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        spmc_new_enum as *const () as usize,
        spmc_item as *const () as usize,
        spmc_count as *const () as usize,
        spmc_remove as *const () as usize,
        spmc_add as *const () as usize,
    ])
}

struct UpnpNatInner;
impl Drop for UpnpNatInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn upnp_qi(this: *mut ComObj<UpnpNatInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUPNP_NAT, IID_IDispatch])
}
unsafe extern "win64" fn upnp_static_coll(_this: *mut ComObj<UpnpNatInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(out, ComObj::new(spmc_vtbl(), StaticMapCollInner) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn upnp_dyn_coll(_this: *mut ComObj<UpnpNatInner>, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    S_OK
}
unsafe extern "win64" fn upnp_ev_mgr(_this: *mut ComObj<UpnpNatInner>, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
fn upnp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        upnp_qi as *const () as usize,
        com_add_ref::<UpnpNatInner> as *const () as usize,
        com_release::<UpnpNatInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        upnp_static_coll as *const () as usize,
        upnp_dyn_coll as *const () as usize,
        upnp_ev_mgr as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    NetFwMgr,
    NetFwPolicy2,
    NetFwApp,
    NetFwOpenPort,
    NetFwRule,
    UpnpNat,
}

struct ClassFactoryInner {
    kind: FactoryKind,
}

unsafe extern "win64" fn cf_qi(this: *mut ComObj<ClassFactoryInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<ClassFactoryInner>,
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
    let obj = match ComObj::inner(this).kind {
        FactoryKind::NetFwMgr => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            ComObj::new(fw_mgr_vtbl(), FwMgrInner) as *mut c_void
        }
        FactoryKind::NetFwPolicy2 => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            ComObj::new(fw_policy2_vtbl(), FwPolicy2Inner) as *mut c_void
        }
        FactoryKind::NetFwApp => create_fw_app(FwAppData::default()),
        FactoryKind::NetFwOpenPort => create_fw_port(FwPortData::default()),
        FactoryKind::NetFwRule => create_fw_rule(FwRuleData::default()),
        FactoryKind::UpnpNat => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            ComObj::new(upnp_vtbl(), UpnpNatInner) as *mut c_void
        }
    };
    let hr = com_call_qi(obj, riid, ppv);
    com_call_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<ClassFactoryInner>, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| Some(c.saturating_sub(1)));
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        cf_qi as *const () as usize,
        com_add_ref::<ClassFactoryInner> as *const () as usize,
        com_release::<ClassFactoryInner> as *const () as usize,
        cf_create_instance as *const () as usize,
        cf_lock_server as *const () as usize,
    ])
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
    let kind = if clsid == CLSID_NET_FW_MGR {
        FactoryKind::NetFwMgr
    } else if clsid == CLSID_NET_FW_POLICY2 {
        FactoryKind::NetFwPolicy2
    } else if clsid == CLSID_NET_FW_AUTHORIZED_APPLICATION {
        FactoryKind::NetFwApp
    } else if clsid == CLSID_NET_FW_OPEN_PORT {
        FactoryKind::NetFwOpenPort
    } else if clsid == CLSID_NET_FW_RULE {
        FactoryKind::NetFwRule
    } else if clsid == CLSID_UPNP_NAT {
        FactoryKind::UpnpNat
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), ClassFactoryInner { kind }) as *mut c_void;
    let hr = com_call_qi(cf, riid, ppv);
    com_call_release(cf);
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

// Keep unused imports clean
const _: fn() -> Arc<()> = || Arc::new(());
const _: DWORD = 0;
const _: HRESULT = E_NOINTERFACE;
const _: Guid = IID_IUnknown;

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn co_create(clsid: &Guid, iid: &Guid) -> *mut c_void {
        let mut cf: *mut c_void = std::ptr::null_mut();
        assert_eq!(DllGetClassObject(clsid, &IID_IClassFactory, &mut cf), S_OK);
        let mut obj: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(cf, 3, 0, (iid as *const Guid) as u64, (&mut obj as *mut *mut c_void) as u64),
            S_OK
        );
        com_call_release(cf);
        obj
    }

    #[test]
    fn net_fw_mgr_profile_and_authorized_apps() {
        unsafe {
            let mgr = co_create(&CLSID_NET_FW_MGR, &IID_INET_FW_MGR);
            let mut policy: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mgr, 7, (&mut policy as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mut profile: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(policy, 7, (&mut profile as *mut *mut c_void) as u64, 0, 0), S_OK);

            // Toggle FirewallEnabled on profile
            let mut enabled: i16 = 0;
            assert_eq!(com_call_slot(profile, 9, VARIANT_TRUE as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(profile, 8, (&mut enabled as *mut i16) as u64, 0, 0), S_OK);
            assert_eq!(enabled, VARIANT_TRUE);

            // Add an authorized application and query it back
            let mut apps: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(profile, 20, (&mut apps as *mut *mut c_void) as u64, 0, 0), S_OK);

            let app = co_create(&CLSID_NET_FW_AUTHORIZED_APPLICATION, &IID_INET_FW_AUTHORIZED_APPLICATION);
            let name_bstr = alloc_bstr("GameClient");
            let img_bstr = alloc_bstr("C:\\Games\\GameClient.exe");
            assert_eq!(com_call_slot(app, 8, name_bstr as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(app, 10, img_bstr as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(apps, 8, app as u64, 0, 0), S_OK);

            let mut fetched: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(apps, 10, img_bstr as u64, (&mut fetched as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert!(!fetched.is_null());
            let mut got_name: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(fetched, 7, (&mut got_name as *mut *mut u16) as u64, 0, 0), S_OK);
            assert_eq!(read_wide_z(got_name, 128), "GameClient");
            crate::misc::oleaut32::SysFreeString(got_name);
            com_call_release(fetched);

            assert_eq!(com_call_slot(apps, 9, img_bstr as u64, 0, 0), S_OK);
            crate::misc::oleaut32::SysFreeString(name_bstr);
            crate::misc::oleaut32::SysFreeString(img_bstr);
            com_call_release(app);
            com_call_release(apps);
            com_call_release(profile);
            com_call_release(policy);
            com_call_release(mgr);
        }
    }

    #[test]
    fn net_fw_policy2_rules_and_upnp_nat() {
        unsafe {
            let p2 = co_create(&CLSID_NET_FW_POLICY2, &IID_INET_FW_POLICY2);
            let mut ptypes: LONG = 0;
            assert_eq!(com_call_slot(p2, 7, (&mut ptypes as *mut LONG) as u64, 0, 0), S_OK);
            assert_eq!(ptypes, NET_FW_PROFILE2_PRIVATE);

            let mut rules: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(p2, 18, (&mut rules as *mut *mut c_void) as u64, 0, 0), S_OK);

            let rule = co_create(&CLSID_NET_FW_RULE, &IID_INET_FW_RULE);
            let rname = alloc_bstr("AllowUDP7777");
            assert_eq!(com_call_slot(rule, 8, rname as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(rule, 34, VARIANT_TRUE as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(rules, 8, rule as u64, 0, 0), S_OK);

            let mut found_rule: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(rules, 10, rname as u64, (&mut found_rule as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert!(!found_rule.is_null());
            com_call_release(found_rule);
            assert_eq!(com_call_slot(rules, 9, rname as u64, 0, 0), S_OK);
            crate::misc::oleaut32::SysFreeString(rname);

            com_call_release(rule);
            com_call_release(rules);
            com_call_release(p2);

            // INetFwIcmpSettings: independent flags (no aliasing across slots 0..9)
            let mgr = co_create(&CLSID_NET_FW_MGR, &IID_INET_FW_MGR);
            let mut policy: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mgr, 7, (&mut policy as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mut prof: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(policy, 7, (&mut prof as *mut *mut c_void) as u64, 0, 0), S_OK);

            let mut icmp: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(prof, 17, (&mut icmp as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(icmp, 8, VARIANT_FALSE as u64, 0, 0), S_OK); // put flag 0 = false
            let mut f0: i16 = 0;
            let mut f1: i16 = 0;
            assert_eq!(com_call_slot(icmp, 7, (&mut f0 as *mut i16) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(icmp, 9, (&mut f1 as *mut i16) as u64, 0, 0), S_OK);
            assert_eq!(f0, VARIANT_FALSE);
            assert_eq!(f1, VARIANT_TRUE);
            com_call_release(icmp);

            // INetFwRemoteAdminSettings: default Scope is NET_FW_SCOPE_ALL (0) and put_Scope persists
            let mut radmin: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(prof, 16, (&mut radmin as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mut scope: i32 = -1;
            assert_eq!(com_call_slot(radmin, 9, (&mut scope as *mut i32) as u64, 0, 0), S_OK);
            assert_eq!(scope, NET_FW_SCOPE_ALL);
            assert_eq!(com_call_slot(radmin, 10, 1u64, 0, 0), S_OK); // NET_FW_SCOPE_LOCAL_SUBNET
            assert_eq!(com_call_slot(radmin, 9, (&mut scope as *mut i32) as u64, 0, 0), S_OK);
            assert_eq!(scope, 1);
            com_call_release(radmin);

            com_call_release(prof);
            com_call_release(policy);
            com_call_release(mgr);

            // UPnPNAT smoke test
            let nat = co_create(&CLSID_UPNP_NAT, &IID_IUPNP_NAT);
            let mut coll: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(nat, 7, (&mut coll as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert!(!coll.is_null());
            com_call_release(coll);
            com_call_release(nat);
        }
    }
}
