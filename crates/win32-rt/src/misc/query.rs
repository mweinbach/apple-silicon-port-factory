// Ported from Wine 11.23 dlls/query/ and include/ntquery.h, include/cierror.h (LGPL-2.1-or-later)
//! `query.dll`: Windows Indexing Service / Content Indexer query and IFilter
//! entry points (`LocateCatalogsA/W`, `CIState`, `CIMakeICommand`, `CIShutdown`,
//! `LoadIFilter`, `BindIFilterFromStorage`, `BindIFilterFromStream`, and the
//! full Wine 11.23 `query.spec` export surface).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::com::{write_null_out, Guid};
use crate::types::err::ERROR_SUCCESS;
use crate::types::{
    DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, LPCSTR, LPCWSTR, LPSTR, LPWSTR, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Content Indexer HRESULT constants (Wine include/cierror.h)
pub const CI_E_ALREADY_INITIALIZED: HRESULT = 0x8004_180Au32 as i32;
pub const CI_E_NOT_INITIALIZED: HRESULT = 0x8004_180Bu32 as i32;
pub const CI_E_BUFFERTOOSMALL: HRESULT = 0x8004_180Cu32 as i32;
pub const CI_E_PROPERTY_NOT_CACHED: HRESULT = 0x8004_180Du32 as i32;
pub const CI_E_INVALID_STATE: HRESULT = 0x8004_180Fu32 as i32;
pub const CI_E_FILTERING_DISABLED: HRESULT = 0x8004_1810u32 as i32;
pub const CI_E_DISK_FULL: HRESULT = 0x8004_1811u32 as i32;
pub const CI_E_SHUTDOWN: HRESULT = 0x8004_1812u32 as i32;
pub const CI_E_WORKID_NOTVALID: HRESULT = 0x8004_1813u32 as i32;
pub const CI_E_NOT_FOUND: HRESULT = 0x8004_1815u32 as i32;
pub const CI_E_USE_DEFAULT_PID: HRESULT = 0x8004_1816u32 as i32;
pub const CI_E_DUPLICATE_NOTIFICATION: HRESULT = 0x8004_1817u32 as i32;
pub const CI_E_UPDATES_DISABLED: HRESULT = 0x8004_1818u32 as i32;
pub const CI_E_INVALID_FLAGS_COMBINATION: HRESULT = 0x8004_1819u32 as i32;
pub const CI_E_OUTOFSEQ_INCREMENT_DATA: HRESULT = 0x8004_181Au32 as i32;
pub const CI_E_SHARING_VIOLATION: HRESULT = 0x8004_181Bu32 as i32;
pub const CI_E_LOGON_FAILURE: HRESULT = 0x8004_181Cu32 as i32;
pub const CI_E_NO_CATALOG: HRESULT = 0x8004_181Du32 as i32;
pub const CI_E_STRANGE_PAGEORSECTOR_SIZE: HRESULT = 0x8004_181Eu32 as i32;
pub const CI_E_TIMEOUT: HRESULT = 0x8004_181Fu32 as i32;
pub const CI_E_NOT_RUNNING: HRESULT = 0x8004_1820u32 as i32;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CI_STATE {
    pub cbStruct: DWORD,
    pub cWordList: DWORD,
    pub cPersistentIndex: DWORD,
    pub cQueries: DWORD,
    pub cDocuments: DWORD,
    pub cFreshTest: DWORD,
    pub dwMergeProgress: DWORD,
    pub eState: DWORD,
    pub cFilteredDocuments: DWORD,
    pub cTotalDocuments: DWORD,
    pub cPendingScans: DWORD,
    pub dwIndexSize: DWORD,
    pub cUniqueKeys: DWORD,
    pub cSeqQDocuments: DWORD,
    pub dwPropCacheSize: DWORD,
}

const _: () = assert!(std::mem::size_of::<CI_STATE>() == 60);

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 query.spec + Windows ntquery.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CIState(
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
    p_ci_state: *mut CI_STATE,
) -> HRESULT {
    if p_ci_state.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(p_ci_state as *const u32);
    if cb < std::mem::size_of::<CI_STATE>() as u32 {
        return E_INVALIDARG;
    }
    if SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
        CI_E_SHUTDOWN
    } else {
        CI_E_NOT_RUNNING
    }
}

pub unsafe extern "win64" fn LocateCatalogsA(
    pwsz_scope: LPCSTR,
    _i_bm: u32,
    _pwsz_machine: LPSTR,
    pc_machine: *mut u32,
    _pwsz_cat: LPSTR,
    pc_cat: *mut u32,
) -> HRESULT {
    if pwsz_scope.is_null() || pc_machine.is_null() || pc_cat.is_null() {
        return E_INVALIDARG;
    }
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn LocateCatalogsW(
    pwsz_scope: LPCWSTR,
    _i_bm: u32,
    _pwsz_machine: LPWSTR,
    pc_machine: *mut u32,
    _pwsz_cat: LPWSTR,
    pc_cat: *mut u32,
) -> HRESULT {
    if pwsz_scope.is_null() || pc_machine.is_null() || pc_cat.is_null() {
        return E_INVALIDARG;
    }
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn LocateCatalogs(
    pwsz_scope: LPCWSTR,
    i_bm: u32,
    pwsz_machine: LPWSTR,
    pc_machine: *mut u32,
    pwsz_cat: LPWSTR,
    pc_cat: *mut u32,
) -> HRESULT {
    LocateCatalogsW(pwsz_scope, i_bm, pwsz_machine, pc_machine, pwsz_cat, pc_cat)
}

pub unsafe extern "win64" fn LoadIFilter(
    pwcs_path: LPCWSTR,
    p_unk_outer: *mut c_void,
    pp_iunk: *mut *mut c_void,
) -> HRESULT {
    if pp_iunk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_iunk);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if pwcs_path.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn BindIFilterFromStorage(
    p_stg: *mut c_void,
    p_unk_outer: *mut c_void,
    pp_iunk: *mut *mut c_void,
) -> HRESULT {
    if pp_iunk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_iunk);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if p_stg.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn BindIFilterFromStream(
    p_stm: *mut c_void,
    p_unk_outer: *mut c_void,
    pp_iunk: *mut *mut c_void,
) -> HRESULT {
    if pp_iunk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_iunk);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if p_stm.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn LoadBinaryFilter(
    pwcs_path: LPCWSTR,
    pp_iunk: *mut *mut c_void,
) -> HRESULT {
    if pp_iunk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_iunk);
    if pwcs_path.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn LoadTextFilter(
    pwcs_path: LPCWSTR,
    pp_iunk: *mut *mut c_void,
) -> HRESULT {
    if pp_iunk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_iunk);
    if pwcs_path.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn LoadBHIFilter(
    pwcs_path: LPCWSTR,
    p_unk_outer: *mut c_void,
    pp_iunk: *mut *mut c_void,
) -> HRESULT {
    LoadIFilter(pwcs_path, p_unk_outer, pp_iunk)
}

pub unsafe extern "win64" fn CIMakeICommand(
    pp_command: *mut *mut c_void,
    _c_scope: u32,
    _a_depth: *const u32,
    _awcs_scope: *const LPCWSTR,
    _awcs_catalogs: *const LPCWSTR,
    _awcs_machine: *const LPCWSTR,
) -> HRESULT {
    if pp_command.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_command);
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn CICreateCommand(
    pp_command: *mut *mut c_void,
    p_unk_outer: *mut c_void,
    _riid: *const Guid,
    _pwcs_catalog: LPCWSTR,
    _pwcs_machine: LPCWSTR,
) -> HRESULT {
    if pp_command.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_command);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn CIShutdown() -> HRESULT {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn FsCiShutdown() -> HRESULT {
    CIShutdown()
}

pub unsafe extern "win64" fn CIBuildQueryNode(
    _wcs_property: LPCWSTR,
    _db_operator: u32,
    _pvar_property_value: *const c_void,
    pp_tree: *mut *mut c_void,
    _c_properties: u32,
    _p_property: *const c_void,
    _lcid: u32,
) -> HRESULT {
    write_null_out(pp_tree);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CIBuildQueryTree(
    _p_existing_tree: *const c_void,
    _c_bool_op: u32,
    _c_sib_nodes: u32,
    _pp_sib_nodes: *const *const c_void,
    pp_tree: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_tree);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CIRestrictionToFullTree(
    _p_tree: *const c_void,
    _pwsz_columns: LPCWSTR,
    _pwsz_sort_columns: LPCWSTR,
    _pwsz_groupings: LPCWSTR,
    pp_tree: *mut *mut c_void,
    _c_properties: u32,
    _p_properties: *const c_void,
    _lcid: u32,
) -> HRESULT {
    write_null_out(pp_tree);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CITextToSelectTree(
    _pwsz_restriction: LPCWSTR,
    pp_tree: *mut *mut c_void,
    _c_properties: u32,
    _p_properties: *const c_void,
    _lcid: u32,
) -> HRESULT {
    write_null_out(pp_tree);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CITextToSelectTreeEx(
    _pwsz_restriction: LPCWSTR,
    _ul_dialect: u32,
    pp_tree: *mut *mut c_void,
    _c_properties: u32,
    _p_properties: *const c_void,
    _lcid: u32,
) -> HRESULT {
    write_null_out(pp_tree);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CITextToFullTree(
    _pwsz_restriction: LPCWSTR,
    _pwsz_columns: LPCWSTR,
    _pwsz_sort_columns: LPCWSTR,
    _pwsz_groupings: LPCWSTR,
    pp_tree: *mut *mut c_void,
    _c_properties: u32,
    _p_properties: *const c_void,
    _lcid: u32,
) -> HRESULT {
    write_null_out(pp_tree);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CITextToFullTreeEx(
    _pwsz_restriction: LPCWSTR,
    _ul_dialect: u32,
    _pwsz_columns: LPCWSTR,
    _pwsz_sort_columns: LPCWSTR,
    _pwsz_groupings: LPCWSTR,
    pp_tree: *mut *mut c_void,
    _c_properties: u32,
    _p_properties: *const c_void,
    _lcid: u32,
) -> HRESULT {
    write_null_out(pp_tree);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CIGetGlobalPropertyList(pp_list: *mut *mut c_void) -> HRESULT {
    if pp_list.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_list);
    E_NOTIMPL
}

pub unsafe extern "win64" fn SetCatalogState(
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
    _dw_new_state: u32,
    pdw_old_state: *mut u32,
) -> HRESULT {
    if !pdw_old_state.is_null() {
        std::ptr::write_unaligned(pdw_old_state, 0);
    }
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn BeginCacheTransaction(
    pul_token: *mut usize,
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
) -> HRESULT {
    if !pul_token.is_null() {
        std::ptr::write_unaligned(pul_token, 0);
    }
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn EndCacheTransaction(
    _ul_token: usize,
    _f_commit: i32,
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
) -> HRESULT {
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn SetupCache(
    _p_ps: *const c_void,
    _vt: u32,
    _cb_max_len: u32,
    _ul_token: usize,
    _f_can_be_modified: i32,
    _dw_store_level: u32,
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
) -> HRESULT {
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn SetupCacheEx(
    _p_ps: *const c_void,
    _vt: u32,
    _cb_max_len: u32,
    _ul_token: usize,
    _f_can_be_modified: i32,
    _dw_store_level: u32,
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
) -> HRESULT {
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn CreateSecurityStore(_pwcs_cat: LPCWSTR) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn AbortMerges(
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
) -> HRESULT {
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn ForceMasterMerge(
    _pwcs_cat: LPCWSTR,
    _pwcs_machine: LPCWSTR,
) -> HRESULT {
    CI_E_NOT_RUNNING
}

pub unsafe extern "win64" fn StartFWCiSvcWork(_a: usize, _b: usize, _c: usize) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn StopFWCiSvcWork(_a: usize, _b: usize, _c: usize, _d: usize) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CiSvcMain(_argc: u32, _argv: *mut LPWSTR) {}

pub unsafe extern "win64" fn SvcEntry_CiSvc(_argc: u32, _argv: *mut LPWSTR) {}

// Performance counter DLL callbacks (return Win32 DWORD status)
pub unsafe extern "win64" fn InitializeCIPerformanceData(_lp_device_names: LPWSTR) -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn CollectCIPerformanceData(
    _lp_value_name: LPWSTR,
    _lpp_data: *mut *mut c_void,
    lpcb_total_bytes: *mut DWORD,
    lp_num_object_types: *mut DWORD,
) -> DWORD {
    if !lpcb_total_bytes.is_null() {
        std::ptr::write_unaligned(lpcb_total_bytes, 0);
    }
    if !lp_num_object_types.is_null() {
        std::ptr::write_unaligned(lp_num_object_types, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DoneCIPerformanceData() -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn InitializeCIISAPIPerformanceData(_lp_device_names: LPWSTR) -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn CollectCIISAPIPerformanceData(
    lp_value_name: LPWSTR,
    lpp_data: *mut *mut c_void,
    lpcb_total_bytes: *mut DWORD,
    lp_num_object_types: *mut DWORD,
) -> DWORD {
    CollectCIPerformanceData(lp_value_name, lpp_data, lpcb_total_bytes, lp_num_object_types)
}

pub unsafe extern "win64" fn DoneCIISAPIPerformanceData() -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn InitializeFILTERPerformanceData(_lp_device_names: LPWSTR) -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn CollectFILTERPerformanceData(
    lp_value_name: LPWSTR,
    lpp_data: *mut *mut c_void,
    lpcb_total_bytes: *mut DWORD,
    lp_num_object_types: *mut DWORD,
) -> DWORD {
    CollectCIPerformanceData(lp_value_name, lpp_data, lpcb_total_bytes, lp_num_object_types)
}

pub unsafe extern "win64" fn DoneFILTERPerformanceData() -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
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
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;
    use crate::strings::to_wide_z;

    #[test]
    fn exports_present_in_query_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "query.dll")
            .expect("query.dll registered");
        for sym in [
            "LocateCatalogsA",
            "LocateCatalogsW",
            "LocateCatalogs",
            "CIState",
            "CIMakeICommand",
            "CICreateCommand",
            "CIShutdown",
            "FsCiShutdown",
            "LoadIFilter",
            "BindIFilterFromStorage",
            "BindIFilterFromStream",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn query_catalog_state_and_filter_contracts() {
        unsafe {
            SHUTDOWN_REQUESTED.store(false, Ordering::Release);

            // CIState validates pointer & cbStruct, then reports CI_E_NOT_RUNNING.
            let cat = to_wide_z("System");
            let mach = to_wide_z(".");
            assert_eq!(CIState(cat.as_ptr(), mach.as_ptr(), std::ptr::null_mut()), E_INVALIDARG);

            let mut small = CI_STATE {
                cbStruct: 4,
                ..Default::default()
            };
            assert_eq!(CIState(cat.as_ptr(), mach.as_ptr(), &mut small), E_INVALIDARG);

            // Unaligned CI_STATE buffer.
            let mut raw = [0u8; std::mem::size_of::<CI_STATE>() + 4];
            let p_state = raw.as_mut_ptr().add(1) as *mut CI_STATE;
            std::ptr::write_unaligned(
                p_state,
                CI_STATE {
                    cbStruct: std::mem::size_of::<CI_STATE>() as u32,
                    ..Default::default()
                },
            );
            assert_eq!(CIState(cat.as_ptr(), mach.as_ptr(), p_state), CI_E_NOT_RUNNING);

            // LocateCatalogsA / W.
            let mut cm = 64u32;
            let mut cc = 64u32;
            assert_eq!(
                LocateCatalogsA(
                    b"C:\\\0".as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    &mut cm,
                    std::ptr::null_mut(),
                    &mut cc
                ),
                CI_E_NOT_RUNNING
            );
            assert_eq!(
                LocateCatalogsW(
                    to_wide_z("C:\\").as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    &mut cm,
                    std::ptr::null_mut(),
                    &mut cc
                ),
                CI_E_NOT_RUNNING
            );
            assert_eq!(
                LocateCatalogsW(
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut cm,
                    std::ptr::null_mut(),
                    &mut cc
                ),
                E_INVALIDARG
            );

            // CIMakeICommand / LoadIFilter / BindIFilterFromStorage / BindIFilterFromStream.
            let mut cmd = 0x1usize as *mut c_void;
            assert_eq!(
                CIMakeICommand(&mut cmd, 0, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null()),
                CI_E_NOT_RUNNING
            );
            assert!(cmd.is_null());

            let path = to_wide_z("C:\\doc.txt");
            let mut flt = 0x1usize as *mut c_void;
            assert_eq!(LoadIFilter(path.as_ptr(), std::ptr::null_mut(), &mut flt), E_NOTIMPL);
            assert!(flt.is_null());
            assert_eq!(LoadIFilter(path.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()), E_POINTER);
            assert_eq!(LoadIFilter(path.as_ptr(), 0x1usize as *mut c_void, &mut flt), CLASS_E_NOAGGREGATION);

            let dummy = 0x1000usize as *mut c_void;
            flt = 0x1usize as *mut c_void;
            assert_eq!(BindIFilterFromStorage(dummy, std::ptr::null_mut(), &mut flt), E_NOTIMPL);
            assert!(flt.is_null());
            flt = 0x1usize as *mut c_void;
            assert_eq!(BindIFilterFromStream(dummy, std::ptr::null_mut(), &mut flt), E_NOTIMPL);
            assert!(flt.is_null());

            // CIShutdown transitions CIState to CI_E_SHUTDOWN.
            assert_eq!(CIShutdown(), S_OK);
            assert_eq!(CIState(cat.as_ptr(), mach.as_ptr(), p_state), CI_E_SHUTDOWN);
            SHUTDOWN_REQUESTED.store(false, Ordering::Release);

            // Perf counters write 0 cleanly.
            let mut total: DWORD = 99;
            let mut objs: DWORD = 55;
            assert_eq!(InitializeCIPerformanceData(std::ptr::null_mut()), ERROR_SUCCESS);
            assert_eq!(
                CollectCIPerformanceData(std::ptr::null_mut(), std::ptr::null_mut(), &mut total, &mut objs),
                ERROR_SUCCESS
            );
            assert_eq!((total, objs), (0, 0));
            assert_eq!(DoneCIPerformanceData(), ERROR_SUCCESS);

            // COM entry points.
            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut out = 0x1usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
        }
    }
}
