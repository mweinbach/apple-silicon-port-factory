// Ported from Wine 11.23 dlls/msdaps/ (LGPL-2.1-or-later)
//! `msdaps.dll`: OLE DB Proxy/Stub Factory and Row/Rowset Marshaling Server.
//!
//! Exposes `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and
//! `DllUnregisterServer` with COM class factories for `CLSID_PSFactoryBuffer`
//! (`IPSFactoryBuffer`) and the OLE DB row/rowset server and proxy marshalers
//! (`IWineRowServer`, `IMarshal`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IMarshal,
};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (dlls/msdaps/msdaps.idl & row_server.idl)
// ---------------------------------------------------------------------------

pub const CLSID_PSFactoryBuffer: Guid = guid("06210e88-01f5-11d1-b512-0080c781c384");
pub const CLSID_wine_row_server: Guid = guid("38248178-cf6d-11de-abe5-000c2916d865");
pub const CLSID_wine_row_proxy: Guid = guid("38248179-cf6d-11de-abe5-000c2916d865");
pub const CLSID_wine_rowset_server: Guid = guid("3824817a-cf6d-11de-abe5-000c2916d865");
pub const CLSID_wine_rowset_proxy: Guid = guid("3824817b-cf6d-11de-abe5-000c2916d865");

pub const IID_IPSFactoryBuffer: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");
pub const IID_IWineRowServer: Guid = guid("38248178-cf6d-11de-abe5-000c2916d865");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DB_E_BADACCESSORHANDLE: HRESULT = 0x8004_0E00u32 as i32;

static ACTIVE_LOCKS: AtomicU32 = AtomicU32::new(0);
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// IPSFactoryBuffer (5 slots: IUnknown + CreateProxy, CreateStub)
// ---------------------------------------------------------------------------

struct PsFactoryInner;

impl Drop for PsFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn psf_qi(
    this: *mut ComObj<PsFactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPSFactoryBuffer])
}

unsafe extern "win64" fn psf_create_proxy(
    _this: *mut ComObj<PsFactoryInner>,
    _unk_outer: *mut c_void,
    riid: *const Guid,
    pp_proxy: *mut *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_proxy);
    write_null_out(ppv);
    if riid.is_null() || pp_proxy.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn psf_create_stub(
    _this: *mut ComObj<PsFactoryInner>,
    riid: *const Guid,
    _unk_server: *mut c_void,
    pp_stub: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_stub);
    if riid.is_null() || pp_stub.is_null() {
        return E_POINTER;
    }
    E_NOINTERFACE
}

static PS_FACTORY_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn ps_factory_vtbl() -> *const usize {
    register_vtable_once(&PS_FACTORY_VTBL, || {
        [
            psf_qi as *const () as usize,
            com_add_ref::<PsFactoryInner> as *const () as usize,
            com_release::<PsFactoryInner> as *const () as usize,
            psf_create_proxy as *const () as usize,
            psf_create_stub as *const () as usize,
        ]
    })
}

fn create_ps_factory() -> *mut ComObj<PsFactoryInner> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(ps_factory_vtbl(), PsFactoryInner)
}

// ---------------------------------------------------------------------------
// IMarshal implementation (9 slots: IUnknown + 6 IMarshal methods)
// ---------------------------------------------------------------------------

struct MarshalInner {
    unmarshal_clsid: Guid,
}

impl Drop for MarshalInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn marshal_qi(
    this: *mut ComObj<MarshalInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMarshal])
}

unsafe extern "win64" fn marshal_get_unmarshal_class(
    this: *mut ComObj<MarshalInner>,
    _riid: *const Guid,
    _pv: *mut c_void,
    _dest_context: u32,
    _pv_dest_context: *mut c_void,
    _mshlflags: u32,
    p_cid: *mut Guid,
) -> HRESULT {
    if p_cid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_cid, ComObj::inner(this).unmarshal_clsid);
    S_OK
}

unsafe extern "win64" fn marshal_get_marshal_size_max(
    _this: *mut ComObj<MarshalInner>,
    _riid: *const Guid,
    _pv: *mut c_void,
    _dest_context: u32,
    _pv_dest_context: *mut c_void,
    _mshlflags: u32,
    p_size: *mut u32,
) -> HRESULT {
    if p_size.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_size, 16);
    S_OK
}

unsafe extern "win64" fn marshal_marshal_interface(
    _this: *mut ComObj<MarshalInner>,
    p_stm: *mut c_void,
    riid: *const Guid,
    _pv: *mut c_void,
    _dest_context: u32,
    _pv_dest_context: *mut c_void,
    _mshlflags: u32,
) -> HRESULT {
    if p_stm.is_null() || riid.is_null() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn marshal_unmarshal_interface(
    _this: *mut ComObj<MarshalInner>,
    p_stm: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if p_stm.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn marshal_release_marshal_data(
    _this: *mut ComObj<MarshalInner>,
    p_stm: *mut c_void,
) -> HRESULT {
    if p_stm.is_null() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn marshal_disconnect_object(
    _this: *mut ComObj<MarshalInner>,
    _dw_reserved: u32,
) -> HRESULT {
    S_OK
}

static MARSHAL_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

fn marshal_vtbl() -> *const usize {
    register_vtable_once(&MARSHAL_VTBL, || {
        [
            marshal_qi as *const () as usize,
            com_add_ref::<MarshalInner> as *const () as usize,
            com_release::<MarshalInner> as *const () as usize,
            marshal_get_unmarshal_class as *const () as usize,
            marshal_get_marshal_size_max as *const () as usize,
            marshal_marshal_interface as *const () as usize,
            marshal_unmarshal_interface as *const () as usize,
            marshal_release_marshal_data as *const () as usize,
            marshal_disconnect_object as *const () as usize,
        ]
    })
}

fn create_marshal_obj(unmarshal_clsid: Guid) -> *mut ComObj<MarshalInner> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(marshal_vtbl(), MarshalInner { unmarshal_clsid })
}

// ---------------------------------------------------------------------------
// IWineRowServer (25 slots: 3 IUnknown + 22 IWineRowServer methods)
// ---------------------------------------------------------------------------

struct AccessorRec {
    flags: u32,
    refs: u32,
}

struct RowServerState {
    inner_unk: usize,
    next_accessor: usize,
    accessors: Vec<(usize, AccessorRec)>,
}

struct RowServerInner {
    marshal: usize,
    state: Mutex<RowServerState>,
}

impl Drop for RowServerInner {
    fn drop(&mut self) {
        let (marshal_ptr, inner_ptr) = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let inner = g.inner_unk;
            g.inner_unk = 0;
            (self.marshal, inner)
        };
        unsafe {
            if inner_ptr != 0 {
                com_call_release(inner_ptr as *mut c_void);
            }
            if marshal_ptr != 0 {
                com_release(marshal_ptr as *mut ComObj<MarshalInner>);
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn server_qi(
    this: *mut ComObj<RowServerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWineRowServer])
}

unsafe extern "win64" fn server_set_inner_unk(
    this: *mut ComObj<RowServerInner>,
    inner: *mut c_void,
) -> HRESULT {
    // Never invoke COM AddRef/Release while holding the mutex.
    if !inner.is_null() {
        com_call_add_ref(inner);
    }
    let old = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = g.inner_unk;
        g.inner_unk = inner as usize;
        prev
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn server_get_marshal(
    this: *mut ComObj<RowServerInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let m = ComObj::inner(this).marshal as *mut ComObj<MarshalInner>;
    com_add_ref(m);
    std::ptr::write_unaligned(out, m as *mut c_void);
    S_OK
}

unsafe extern "win64" fn server_get_columns(
    _this: *mut ComObj<RowServerInner>,
    _num_cols: usize,
    _in_data: *mut c_void,
    _out_data: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_source_rowset(
    _this: *mut ComObj<RowServerInner>,
    _riid: *const Guid,
    pp_rowset: *mut *mut c_void,
    _ph_row: *mut usize,
) -> HRESULT {
    write_null_out(pp_rowset);
    E_NOTIMPL
}

unsafe extern "win64" fn server_open(
    _this: *mut ComObj<RowServerInner>,
    _outer: *mut c_void,
    _col_id: *const c_void,
    _rguid_col_type: *const Guid,
    _dw_bind_flags: u32,
    _riid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe extern "win64" fn server_set_columns(
    _this: *mut ComObj<RowServerInner>,
    _num_cols: usize,
    _in_data: *mut c_void,
    _out_data: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_add_ref_rows(
    _this: *mut ComObj<RowServerInner>,
    _c_rows: usize,
    _rgh_rows: *const usize,
    _rg_ref_counts: *mut u32,
    _rg_row_status: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_data(
    _this: *mut ComObj<RowServerInner>,
    _h_row: usize,
    _h_accessor: usize,
    _p_data: *mut c_void,
    _cb_data: usize,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_next_rows(
    _this: *mut ComObj<RowServerInner>,
    _h_reserved: usize,
    _l_rows_offset: isize,
    _c_rows: isize,
    pc_rows_obtained: *mut usize,
    _prgh_rows: *mut *mut usize,
) -> HRESULT {
    if !pc_rows_obtained.is_null() {
        std::ptr::write_unaligned(pc_rows_obtained, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn server_release_rows(
    _this: *mut ComObj<RowServerInner>,
    _c_rows: usize,
    _rgh_rows: *const usize,
    _rg_row_options: *const u32,
    _rg_ref_counts: *mut u32,
    _rg_row_status: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_restart_position(
    _this: *mut ComObj<RowServerInner>,
    _h_reserved: usize,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_compare(
    _this: *mut ComObj<RowServerInner>,
    _h_reserved: usize,
    _cb1: usize,
    _pb1: *const u8,
    _cb2: usize,
    _pb2: *const u8,
    _p_comp: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_rows_at(
    _this: *mut ComObj<RowServerInner>,
    _h_reserved1: usize,
    _h_reserved2: usize,
    _cb_bm: usize,
    _pb_bm: *const u8,
    _l_offset: isize,
    _c_rows: isize,
    pc_rows_obtained: *mut usize,
    _prgh_rows: *mut *mut usize,
) -> HRESULT {
    if !pc_rows_obtained.is_null() {
        std::ptr::write_unaligned(pc_rows_obtained, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_rows_by_bookmark(
    _this: *mut ComObj<RowServerInner>,
    _h_reserved: usize,
    _c_rows: usize,
    _rgcb: *const usize,
    _rgpb: *const *const u8,
    _rgh_rows: *mut usize,
    _rg_status: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_hash(
    _this: *mut ComObj<RowServerInner>,
    _h_reserved: usize,
    _c_bm: usize,
    _rgcb: *const usize,
    _rgpb: *const *const u8,
    _rg_hashes: *mut usize,
    _rg_status: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_properties(
    _this: *mut ComObj<RowServerInner>,
    _c_sets: u32,
    _rg_sets: *const c_void,
    pc_prop_sets: *mut u32,
    prg_prop_sets: *mut *mut c_void,
) -> HRESULT {
    if !pc_prop_sets.is_null() {
        std::ptr::write_unaligned(pc_prop_sets, 0);
    }
    write_null_out(prg_prop_sets);
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_referenced_rowset(
    _this: *mut ComObj<RowServerInner>,
    _ordinal: usize,
    _riid: *const Guid,
    pp_ref: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_ref);
    E_NOTIMPL
}

unsafe extern "win64" fn server_get_specification(
    _this: *mut ComObj<RowServerInner>,
    _riid: *const Guid,
    pp_spec: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_spec);
    E_NOTIMPL
}

unsafe extern "win64" fn server_add_ref_accessor(
    this: *mut ComObj<RowServerInner>,
    h_accessor: usize,
    pc_ref_count: *mut u32,
) -> HRESULT {
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some((_, rec)) = g.accessors.iter_mut().find(|(h, _)| *h == h_accessor) else {
        return DB_E_BADACCESSORHANDLE;
    };
    rec.refs = rec.refs.saturating_add(1);
    if !pc_ref_count.is_null() {
        std::ptr::write_unaligned(pc_ref_count, rec.refs);
    }
    S_OK
}

unsafe extern "win64" fn server_create_accessor(
    this: *mut ComObj<RowServerInner>,
    dw_flags: u32,
    _c_bindings: usize,
    _rg_bindings: *const c_void,
    _cb_row_size: usize,
    ph_accessor: *mut usize,
    _rg_status: *mut u32,
) -> HRESULT {
    if ph_accessor.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = g.next_accessor;
    g.next_accessor = g.next_accessor.wrapping_add(1).max(1);
    g.accessors.push((
        h,
        AccessorRec {
            flags: dw_flags,
            refs: 1,
        },
    ));
    std::ptr::write_unaligned(ph_accessor, h);
    S_OK
}

unsafe extern "win64" fn server_get_bindings(
    this: *mut ComObj<RowServerInner>,
    h_accessor: usize,
    pdw_flags: *mut u32,
    pc_bindings: *mut usize,
    prg_bindings: *mut *mut c_void,
) -> HRESULT {
    if pdw_flags.is_null() || pc_bindings.is_null() || prg_bindings.is_null() {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some((_, rec)) = g.accessors.iter().find(|(h, _)| *h == h_accessor) else {
        return DB_E_BADACCESSORHANDLE;
    };
    std::ptr::write_unaligned(pdw_flags, rec.flags);
    std::ptr::write_unaligned(pc_bindings, 0);
    std::ptr::write_unaligned(prg_bindings, std::ptr::null_mut());
    S_OK
}

unsafe extern "win64" fn server_release_accessor(
    this: *mut ComObj<RowServerInner>,
    h_accessor: usize,
    pc_ref_count: *mut u32,
) -> HRESULT {
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(idx) = g.accessors.iter().position(|(h, _)| *h == h_accessor) else {
        return DB_E_BADACCESSORHANDLE;
    };
    g.accessors[idx].1.refs = g.accessors[idx].1.refs.saturating_sub(1);
    let rem = g.accessors[idx].1.refs;
    if rem == 0 {
        g.accessors.remove(idx);
    }
    if !pc_ref_count.is_null() {
        std::ptr::write_unaligned(pc_ref_count, rem);
    }
    S_OK
}

static ROW_SERVER_VTBL: OnceLock<[usize; 25]> = OnceLock::new();

fn row_server_vtbl() -> *const usize {
    register_vtable_once(&ROW_SERVER_VTBL, || {
        [
            server_qi as *const () as usize,
            com_add_ref::<RowServerInner> as *const () as usize,
            com_release::<RowServerInner> as *const () as usize,
            server_set_inner_unk as *const () as usize,
            server_get_marshal as *const () as usize,
            server_get_columns as *const () as usize,
            server_get_source_rowset as *const () as usize,
            server_open as *const () as usize,
            server_set_columns as *const () as usize,
            server_add_ref_rows as *const () as usize,
            server_get_data as *const () as usize,
            server_get_next_rows as *const () as usize,
            server_release_rows as *const () as usize,
            server_restart_position as *const () as usize,
            server_compare as *const () as usize,
            server_get_rows_at as *const () as usize,
            server_get_rows_by_bookmark as *const () as usize,
            server_hash as *const () as usize,
            server_get_properties as *const () as usize,
            server_get_referenced_rowset as *const () as usize,
            server_get_specification as *const () as usize,
            server_add_ref_accessor as *const () as usize,
            server_create_accessor as *const () as usize,
            server_get_bindings as *const () as usize,
            server_release_accessor as *const () as usize,
        ]
    })
}

fn create_row_server_obj(proxy_clsid: Guid) -> *mut ComObj<RowServerInner> {
    let marshal = create_marshal_obj(proxy_clsid) as usize;
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        row_server_vtbl(),
        RowServerInner {
            marshal,
            state: Mutex::new(RowServerState {
                inner_unk: 0,
                next_accessor: 1,
                accessors: Vec::new(),
            }),
        },
    )
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    RowServer,
    RowProxy,
    RowsetServer,
    RowsetProxy,
}

struct ClassFactoryInner {
    kind: FactoryKind,
}

impl Drop for ClassFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<ClassFactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<ClassFactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if ppv.is_null() || riid.is_null() {
        return E_POINTER;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let kind = ComObj::inner(this).kind;
    match kind {
        FactoryKind::RowServer => {
            let obj = create_row_server_obj(CLSID_wine_row_proxy);
            let hr = server_qi(obj, &iid, ppv);
            com_release(obj);
            hr
        }
        FactoryKind::RowProxy => {
            let obj = create_marshal_obj(CLSID_wine_row_proxy);
            let hr = marshal_qi(obj, &iid, ppv);
            com_release(obj);
            hr
        }
        FactoryKind::RowsetServer => {
            let obj = create_row_server_obj(CLSID_wine_rowset_proxy);
            let hr = server_qi(obj, &iid, ppv);
            com_release(obj);
            hr
        }
        FactoryKind::RowsetProxy => {
            let obj = create_marshal_obj(CLSID_wine_rowset_proxy);
            let hr = marshal_qi(obj, &iid, ppv);
            com_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<ClassFactoryInner>,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != 0 {
        ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = ACTIVE_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

static CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn cf_vtbl() -> *const usize {
    register_vtable_once(&CF_VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            com_release::<ClassFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

fn create_cf(kind: FactoryKind) -> *mut ComObj<ClassFactoryInner> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(cf_vtbl(), ClassFactoryInner { kind })
}

// ---------------------------------------------------------------------------
// Exported DLL entry points (msdaps.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    let (Some(clsid), Some(iid)) = (read_guid(rclsid), read_guid(riid)) else {
        return E_POINTER;
    };

    if clsid == CLSID_PSFactoryBuffer {
        let obj = create_ps_factory();
        let hr = psf_qi(obj, &iid, ppv);
        com_release(obj);
        return hr;
    }

    let kind = if clsid == CLSID_wine_row_server {
        FactoryKind::RowServer
    } else if clsid == CLSID_wine_row_proxy {
        FactoryKind::RowProxy
    } else if clsid == CLSID_wine_rowset_server {
        FactoryKind::RowsetServer
    } else if clsid == CLSID_wine_rowset_proxy {
        FactoryKind::RowsetProxy
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };

    let cf = create_cf(kind);
    let hr = cf_qi(cf, &iid, ppv);
    com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_LOCKS.load(Ordering::Acquire) == 0 && ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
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
    fn ps_factory_buffer_and_row_server_roundtrip() {
        unsafe {
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            // 1. IPSFactoryBuffer
            let mut psf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IPSFactoryBuffer, &mut psf),
                S_OK
            );
            assert!(!psf.is_null());
            let mut proxy: *mut c_void = std::ptr::null_mut();
            let mut ppv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                psf_create_proxy(
                    psf as *mut ComObj<PsFactoryInner>,
                    std::ptr::null_mut(),
                    &crate::com::IID_IUnknown,
                    &mut proxy,
                    &mut ppv
                ),
                E_NOINTERFACE
            );
            assert_eq!(com_release(psf as *mut ComObj<PsFactoryInner>), 0);

            // 2. Row server class factory -> IWineRowServer -> IMarshal + Accessors
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_wine_row_server, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let cf_obj = cf as *mut ComObj<ClassFactoryInner>;
            assert_eq!(cf_lock_server(cf_obj, 1), S_OK);
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut srv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(cf_obj, std::ptr::null_mut(), &IID_IWineRowServer, &mut srv),
                S_OK
            );
            let srv_obj = srv as *mut ComObj<RowServerInner>;

            let mut m: *mut c_void = std::ptr::null_mut();
            assert_eq!(server_get_marshal(srv_obj, &mut m), S_OK);
            let mut cid = Guid::ZERO;
            assert_eq!(
                marshal_get_unmarshal_class(
                    m as *mut ComObj<MarshalInner>,
                    &crate::com::IID_IUnknown,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut cid
                ),
                S_OK
            );
            assert_eq!(cid, CLSID_wine_row_proxy);
            assert_eq!(com_release(m as *mut ComObj<MarshalInner>), 1);

            let mut h_acc = 0usize;
            assert_eq!(
                server_create_accessor(
                    srv_obj,
                    2,
                    0,
                    std::ptr::null(),
                    0,
                    &mut h_acc,
                    std::ptr::null_mut()
                ),
                S_OK
            );
            assert_ne!(h_acc, 0);
            let mut flags = 0u32;
            let mut nbind = 99usize;
            let mut pbind: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                server_get_bindings(srv_obj, h_acc, &mut flags, &mut nbind, &mut pbind),
                S_OK
            );
            assert_eq!(flags, 2);
            assert_eq!(nbind, 0);
            assert!(pbind.is_null());
            let mut refs = 99u32;
            assert_eq!(server_release_accessor(srv_obj, h_acc, &mut refs), S_OK);
            assert_eq!(refs, 0);
            assert_eq!(
                server_release_accessor(srv_obj, h_acc, &mut refs),
                DB_E_BADACCESSORHANDLE
            );

            assert_eq!(com_release(srv_obj), 0);
            assert_eq!(cf_lock_server(cf_obj, 0), S_OK);
            assert_eq!(com_release(cf_obj), 0);

            // Unknown CLSID -> CLASS_E_CLASSNOTAVAILABLE
            let mut dummy: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut dummy),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(dummy.is_null());
        }
    }

    #[test]
    fn exports_present_in_msdaps_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("msdaps.dll"))
            .expect("msdaps.dll registered");
        for name in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "missing msdaps.dll!{name}"
            );
        }
    }
}
