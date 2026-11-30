// Ported from Wine 11.23 dlls/xolehlp/ (LGPL-2.1-or-later)
//! `xolehlp.dll`: MS DTC (Distributed Transaction Coordinator) Helper Library
//! (`DtcGetTransactionManager`, `DtcGetTransactionManagerC`,
//! `DtcGetTransactionManagerEx`, `DtcGetTransactionManagerExA/W`,
//! `GetDtcLocaleResourceHandle`) and DTC COM objects (`ITransactionDispenser`,
//! `ITransaction`, `ITransactionOptions`, `IResourceManagerFactory2`,
//! `IResourceManager`, `ITransactionImportWhereabouts`, `ITransactionImport`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IUnknown,
};
use crate::strings::{read_ansi_z_opt, read_wide_z_opt, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// DTC IIDs & Constants (Wine 11.23 include/transact.idl, txcoord.idl, txdtc.idl)
// ---------------------------------------------------------------------------

pub const IID_ITransaction: Guid = guid("0fb15084-af41-11ce-bd2b-204c4f4f5020");
pub const IID_ITransactionDispenser: Guid = guid("3a6ad9e1-23b9-11cf-ad60-00aa00a74ccd");
pub const IID_ITransactionOptions: Guid = guid("3a6ad9e0-23b9-11cf-ad60-00aa00a74ccd");
pub const IID_ITransactionImportWhereabouts: Guid = guid("0141fda4-8fc0-11ce-bd18-204c4f4f5020");
pub const IID_ITransactionImport: Guid = guid("e1cf9b5a-8745-11ce-a9ba-00aa006c3706");
pub const IID_IResourceManager: Guid = guid("13741d21-87eb-11ce-8081-0080c758527e");
pub const IID_IResourceManagerFactory: Guid = guid("13741d20-87eb-11ce-8081-0080c758527e");
pub const IID_IResourceManagerFactory2: Guid = guid("6b369c21-fbd2-11d1-8f47-00c04f8ee57d");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const XACT_E_ALREADYINPROGRESS: HRESULT = 0x8004_D018u32 as i32;
const XACT_E_NOTRANSACTION: HRESULT = 0x8004_D00Eu32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XACTTRANSINFO {
    pub uow: [u8; 16],
    pub iso_level: i32,
    pub iso_flags: u32,
    pub grf_tc_supported: u32,
    pub grf_rm_supported: u32,
    pub grf_tc_supported_retaining: u32,
    pub grf_rm_supported_retaining: u32,
}
const _: () = assert!(std::mem::size_of::<XACTTRANSINFO>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct XACTOPT {
    pub ul_timeout: u32,
    pub sz_description: [u8; 40],
}
const _: () = assert!(std::mem::size_of::<XACTOPT>() == 44);

// ---------------------------------------------------------------------------
// IResourceManager (7 slots)
// ---------------------------------------------------------------------------

struct ResourceManagerInner;
type PResMgr = *mut ComObj<ResourceManagerInner>;

unsafe extern "win64" fn rm_qi(
    this: PResMgr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IResourceManager])
}

unsafe extern "win64" fn rm_enlist(
    _this: PResMgr,
    _p_transaction: *mut c_void,
    _p_res: *mut c_void,
    _p_uow: *mut [u8; 16],
    _p_iso_level: *mut i32,
    pp_enlist: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enlist);
    E_NOTIMPL
}

unsafe extern "win64" fn rm_reenlist(
    _this: PResMgr,
    _p_prep_info: *const u8,
    _cb_prep_info: u32,
    _l_timeout: u32,
    _p_xact_stat: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn rm_reenlistment_complete(_this: PResMgr) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn rm_get_dtc(
    _this: PResMgr,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    create_transaction_manager(riid, ppv)
}

fn resource_manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rm_qi as *const () as usize,
            com_add_ref::<ResourceManagerInner> as *const () as usize,
            com_release::<ResourceManagerInner> as *const () as usize,
            rm_enlist as *const () as usize,
            rm_reenlist as *const () as usize,
            rm_reenlistment_complete as *const () as usize,
            rm_get_dtc as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ITransactionOptions (5 slots)
// ---------------------------------------------------------------------------

struct TxOptionsInner {
    opts: Mutex<XACTOPT>,
}
type PTxOpts = *mut ComObj<TxOptionsInner>;

unsafe extern "win64" fn txopt_qi(
    this: PTxOpts,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ITransactionOptions])
}

unsafe extern "win64" fn txopt_set_options(this: PTxOpts, p_opts: *const XACTOPT) -> HRESULT {
    if this.is_null() || p_opts.is_null() {
        return E_INVALIDARG;
    }
    let val = std::ptr::read_unaligned(p_opts);
    let mut st = ComObj::inner(this).opts.lock().unwrap_or_else(|e| e.into_inner());
    *st = val;
    S_OK
}

unsafe extern "win64" fn txopt_get_options(this: PTxOpts, p_opts: *mut XACTOPT) -> HRESULT {
    if this.is_null() || p_opts.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).opts.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_opts, *st);
    S_OK
}

fn tx_options_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            txopt_qi as *const () as usize,
            com_add_ref::<TxOptionsInner> as *const () as usize,
            com_release::<TxOptionsInner> as *const () as usize,
            txopt_set_options as *const () as usize,
            txopt_get_options as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ITransaction (6 slots: IUnknown + Commit, Abort, GetTransactionInfo)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum TxOutcome {
    Active,
    Committed,
    Aborted,
}

struct TxInner {
    info: Mutex<(XACTTRANSINFO, TxOutcome)>,
}
type PTx = *mut ComObj<TxInner>;

unsafe extern "win64" fn tx_qi(this: PTx, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ITransaction])
}

unsafe extern "win64" fn tx_commit(
    this: PTx,
    f_retaining: BOOL,
    _grf_tc: u32,
    _grf_rm: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner());
    if st.1 != TxOutcome::Active {
        return XACT_E_NOTRANSACTION;
    }
    if f_retaining != 0 {
        st.0.uow = crate::misc::new_guid();
    } else {
        st.1 = TxOutcome::Committed;
    }
    S_OK
}

unsafe extern "win64" fn tx_abort(
    this: PTx,
    _pboid_reason: *const c_void,
    f_retaining: BOOL,
    _f_async: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner());
    if st.1 != TxOutcome::Active {
        return XACT_E_NOTRANSACTION;
    }
    if f_retaining != 0 {
        st.0.uow = crate::misc::new_guid();
    } else {
        st.1 = TxOutcome::Aborted;
    }
    S_OK
}

unsafe extern "win64" fn tx_get_info(this: PTx, pinfo: *mut XACTTRANSINFO) -> HRESULT {
    if this.is_null() || pinfo.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pinfo, st.0);
    S_OK
}

fn transaction_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tx_qi as *const () as usize,
            com_add_ref::<TxInner> as *const () as usize,
            com_release::<TxInner> as *const () as usize,
            tx_commit as *const () as usize,
            tx_abort as *const () as usize,
            tx_get_info as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DTC Transaction Manager (multi-interface via shared Arc<TxMgrCore>)
// ---------------------------------------------------------------------------

struct TxMgrCore {
    whereabouts: Vec<u8>,
}

struct TxMgrFace {
    core: Arc<TxMgrCore>,
}

type PTxMgrFace = *mut ComObj<TxMgrFace>;

unsafe fn txmgr_qi_common(
    core: &Arc<TxMgrCore>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let vtbl = if iid == IID_IUnknown || iid == IID_ITransactionDispenser {
        tx_dispenser_vtbl()
    } else if iid == IID_IResourceManagerFactory || iid == IID_IResourceManagerFactory2 {
        rm_factory2_vtbl()
    } else if iid == IID_ITransactionImportWhereabouts {
        tx_whereabouts_vtbl()
    } else if iid == IID_ITransactionImport {
        tx_import_vtbl()
    } else {
        crate::com::warn_qi_failed_once("xolehlp::TransactionManager", &iid);
        return E_NOINTERFACE;
    };
    let face = ComObj::new(vtbl, TxMgrFace { core: Arc::clone(core) });
    std::ptr::write_unaligned(ppv, face as *mut c_void);
    S_OK
}

unsafe extern "win64" fn txmgr_face_qi(
    this: PTxMgrFace,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    txmgr_qi_common(&ComObj::inner(this).core, riid, ppv)
}

unsafe extern "win64" fn disp_get_options_object(
    _this: PTxMgrFace,
    pp_options: *mut *mut c_void,
) -> HRESULT {
    if pp_options.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_options);
    let obj = ComObj::new(
        tx_options_vtbl(),
        TxOptionsInner {
            opts: Mutex::new(XACTOPT {
                ul_timeout: 0,
                sz_description: [0u8; 40],
            }),
        },
    );
    std::ptr::write_unaligned(pp_options, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn disp_begin_transaction(
    _this: PTxMgrFace,
    punk_outer: *mut c_void,
    iso_level: i32,
    iso_flags: u32,
    _p_options: *mut c_void,
    pp_transaction: *mut *mut c_void,
) -> HRESULT {
    if pp_transaction.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_transaction);
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let info = XACTTRANSINFO {
        uow: crate::misc::new_guid(),
        iso_level,
        iso_flags,
        grf_tc_supported: 0,
        grf_rm_supported: 0,
        grf_tc_supported_retaining: 0,
        grf_rm_supported_retaining: 0,
    };
    let tx = ComObj::new(
        transaction_vtbl(),
        TxInner {
            info: Mutex::new((info, TxOutcome::Active)),
        },
    );
    std::ptr::write_unaligned(pp_transaction, tx as *mut c_void);
    S_OK
}

fn tx_dispenser_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            txmgr_face_qi as *const () as usize,
            com_add_ref::<TxMgrFace> as *const () as usize,
            com_release::<TxMgrFace> as *const () as usize,
            disp_get_options_object as *const () as usize,
            disp_begin_transaction as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn rmf_create(
    _this: PTxMgrFace,
    _pguid_rm: *const Guid,
    _psz_rm_name: LPCSTR,
    _p_sink: *mut c_void,
    pp_rm: *mut *mut c_void,
) -> HRESULT {
    if pp_rm.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_rm);
    let rm = ComObj::new(resource_manager_vtbl(), ResourceManagerInner);
    std::ptr::write_unaligned(pp_rm, rm as *mut c_void);
    S_OK
}

unsafe extern "win64" fn rmf_create_ex(
    _this: PTxMgrFace,
    _pguid_rm: *const Guid,
    _psz_rm_name: LPCSTR,
    _p_sink: *mut c_void,
    riid: *const Guid,
    ppv_rm: *mut *mut c_void,
) -> HRESULT {
    if ppv_rm.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv_rm);
    let rm = ComObj::new(resource_manager_vtbl(), ResourceManagerInner);
    let hr = rm_qi(rm, riid, ppv_rm);
    ComObj::release(rm);
    hr
}

fn rm_factory2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            txmgr_face_qi as *const () as usize,
            com_add_ref::<TxMgrFace> as *const () as usize,
            com_release::<TxMgrFace> as *const () as usize,
            rmf_create as *const () as usize,
            rmf_create_ex as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn wb_get_size(this: PTxMgrFace, pcb_whereabouts: *mut u32) -> HRESULT {
    if this.is_null() || pcb_whereabouts.is_null() {
        return E_INVALIDARG;
    }
    let len = ComObj::inner(this).core.whereabouts.len() as u32;
    std::ptr::write_unaligned(pcb_whereabouts, len);
    S_OK
}

unsafe extern "win64" fn wb_get_whereabouts(
    this: PTxMgrFace,
    cb_whereabouts: u32,
    rgb_whereabouts: *mut u8,
    pcb_used: *mut u32,
) -> HRESULT {
    if this.is_null() || rgb_whereabouts.is_null() || pcb_used.is_null() {
        return E_INVALIDARG;
    }
    let wb = &ComObj::inner(this).core.whereabouts;
    let n = wb.len().min(cb_whereabouts as usize);
    if n > 0 {
        std::ptr::copy_nonoverlapping(wb.as_ptr(), rgb_whereabouts, n);
    }
    std::ptr::write_unaligned(pcb_used, n as u32);
    S_OK
}

fn tx_whereabouts_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            txmgr_face_qi as *const () as usize,
            com_add_ref::<TxMgrFace> as *const () as usize,
            com_release::<TxMgrFace> as *const () as usize,
            wb_get_size as *const () as usize,
            wb_get_whereabouts as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn imp_import(
    _this: PTxMgrFace,
    _cb_cookie: u32,
    rgb_cookie: *const u8,
    piid: *const Guid,
    ppv_tx: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv_tx);
    if rgb_cookie.is_null() || piid.is_null() || ppv_tx.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

fn tx_import_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            txmgr_face_qi as *const () as usize,
            com_add_ref::<TxMgrFace> as *const () as usize,
            com_release::<TxMgrFace> as *const () as usize,
            imp_import as *const () as usize,
        ]
    })
}

unsafe fn create_transaction_manager(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let core = Arc::new(TxMgrCore {
        whereabouts: crate::misc::new_guid().to_vec(),
    });
    txmgr_qi_common(&core, riid, ppv)
}

fn is_local_host(host: Option<&str>) -> bool {
    match host {
        None => true,
        Some(s) => {
            let t = s.trim();
            t.is_empty()
                || t == "."
                || t.eq_ignore_ascii_case("localhost")
                || t == "127.0.0.1"
        }
    }
}

// ---------------------------------------------------------------------------
// Exported Win32 APIs (xolehlp.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetDtcLocaleResourceHandle() -> HMODULE {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn DtcGetTransactionManager(
    psz_host: LPCSTR,
    _psz_tm_name: LPCSTR,
    riid: *const Guid,
    _dw_reserved1: u32,
    _wcb_reserved2: u16,
    _pv_reserved2: *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    let host = read_ansi_z_opt(psz_host, DEFAULT_MAX_STR_LEN);
    if !is_local_host(host.as_deref()) {
        return E_NOTIMPL;
    }
    create_transaction_manager(riid, ppv)
}

pub unsafe extern "win64" fn DtcGetTransactionManagerC(
    psz_host: LPCSTR,
    psz_tm_name: LPCSTR,
    riid: *const Guid,
    dw_reserved1: u32,
    wcb_reserved2: u16,
    pv_reserved2: *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DtcGetTransactionManager(
        psz_host,
        psz_tm_name,
        riid,
        dw_reserved1,
        wcb_reserved2,
        pv_reserved2,
        ppv,
    )
}

pub unsafe extern "win64" fn DtcGetTransactionManagerExA(
    psz_host: LPCSTR,
    _psz_tm_name: LPCSTR,
    riid: *const Guid,
    _grf_options: u32,
    _pv_config_params: *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    let host = read_ansi_z_opt(psz_host, DEFAULT_MAX_STR_LEN);
    if !is_local_host(host.as_deref()) {
        return E_NOTIMPL;
    }
    create_transaction_manager(riid, ppv)
}

pub unsafe extern "win64" fn DtcGetTransactionManagerExW(
    pwsz_host: LPCWSTR,
    _pwsz_tm_name: LPCWSTR,
    riid: *const Guid,
    _grf_options: u32,
    _pv_config_params: *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    let host = read_wide_z_opt(pwsz_host, DEFAULT_MAX_STR_LEN);
    if !is_local_host(host.as_deref()) {
        return E_NOTIMPL;
    }
    create_transaction_manager(riid, ppv)
}

pub unsafe extern "win64" fn DtcGetTransactionManagerEx(
    psz_host: LPCSTR,
    psz_tm_name: LPCSTR,
    riid: *const Guid,
    grf_options: u32,
    pv_config_params: *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DtcGetTransactionManagerExA(psz_host, psz_tm_name, riid, grf_options, pv_config_params, ppv)
}

#[allow(dead_code)]
const _XACT_INPROGRESS_REF: HRESULT = XACT_E_ALREADYINPROGRESS;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::strings::to_wide_z;

    #[test]
    fn dtc_transaction_manager_lifecycle() {
        unsafe {
            let mut disp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DtcGetTransactionManager(
                    std::ptr::null(),
                    std::ptr::null(),
                    &IID_ITransactionDispenser,
                    0,
                    0,
                    std::ptr::null_mut(),
                    &mut disp,
                ),
                S_OK
            );
            assert!(!disp.is_null());

            // Options object roundtrip
            let mut opts: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(disp, 3, &mut opts as *mut _ as u64, 0, 0), S_OK);
            let mut xopt = XACTOPT {
                ul_timeout: 5000,
                sz_description: [0u8; 40],
            };
            xopt.sz_description[..4].copy_from_slice(b"test");
            assert_eq!(com_call_slot(opts, 3, &xopt as *const XACTOPT as u64, 0, 0), S_OK);
            let mut xopt_out = XACTOPT {
                ul_timeout: 0,
                sz_description: [0u8; 40],
            };
            assert_eq!(com_call_slot(opts, 4, &mut xopt_out as *mut XACTOPT as u64, 0, 0), S_OK);
            assert_eq!(xopt_out.ul_timeout, 5000);
            assert_eq!(&xopt_out.sz_description[..4], b"test");

            // BeginTransaction -> GetTransactionInfo -> Commit -> double commit fails
            let mut tx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    disp,
                    4,
                    &[0, 4096, 0, opts as u64, &mut tx as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let mut info = std::mem::zeroed::<XACTTRANSINFO>();
            assert_eq!(com_call_slot(tx, 5, &mut info as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(info.iso_level, 4096);
            assert_eq!(com_call_slot(tx, 3, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(tx, 3, 0, 0, 0), XACT_E_NOTRANSACTION);

            // QI to Whereabouts and ResourceManagerFactory2
            let mut wb: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(disp, &IID_ITransactionImportWhereabouts, &mut wb), S_OK);
            let mut wb_sz = 0u32;
            assert_eq!(com_call_slot(wb, 3, &mut wb_sz as *mut _ as u64, 0, 0), S_OK);
            assert!(wb_sz >= 16);

            com_call_release(wb);
            com_call_release(tx);
            com_call_release(opts);
            com_call_release(disp);

            // Wide & remote host check
            let dot = to_wide_z(".");
            let mut disp2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DtcGetTransactionManagerExW(
                    dot.as_ptr(),
                    std::ptr::null(),
                    &IID_ITransactionDispenser,
                    0,
                    std::ptr::null_mut(),
                    &mut disp2,
                ),
                S_OK
            );
            com_call_release(disp2);

            let remote = b"remote-host\0";
            let mut disp3: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DtcGetTransactionManagerExA(
                    remote.as_ptr(),
                    std::ptr::null(),
                    &IID_ITransactionDispenser,
                    0,
                    std::ptr::null_mut(),
                    &mut disp3,
                ),
                E_NOTIMPL
            );
            assert!(GetDtcLocaleResourceHandle().is_null());
        }
    }
}
