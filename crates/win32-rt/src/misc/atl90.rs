//! ATL 9.0. Adapted from Wine 12.0-rc2 dlls/atl90/atl90.spec,
//! dlls/atl/atl.c and dlls/atl/atl_ax.c, and include/atlbase.h.
//! Copyright 2006 Andrey Turkin, 2012 Stefan Leichter and Jacek Caban
//! for CodeWeavers. LGPL-2.1-or-later.
//! Object maps use the same inline cache ABI as ATL 8. Per-user registration
//! is per DLL, just like the version-specific window classes.

use super::atl;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

pub use super::atl::{
    AtlAdvise, AtlAxAttachControl, AtlAxCreateControl, AtlAxCreateControlEx, AtlAxCreateDialogA,
    AtlAxCreateDialogW, AtlAxDialogBoxA, AtlAxDialogBoxW, AtlAxGetControl, AtlAxGetHost,
    AtlComPtrAssign, AtlComQIPtrAssign, AtlCreateTargetDC, AtlDevModeW2A, AtlFreeMarshalStream,
    AtlGetObjectSourceInterface, AtlHiMetricToPixel, AtlInternalQueryInterface,
    AtlMarshalPtrInProc, AtlPixelToHiMetric, AtlRegisterClassCategoriesHelper, AtlSetErrorInfo,
    AtlUnadvise, AtlUnmarshalPtr, AtlWaitWithMessageLoop,
};
// @exports AtlAdvise AtlUnadvise AtlFreeMarshalStream AtlMarshalPtrInProc AtlUnmarshalPtr
// @exports AtlWaitWithMessageLoop AtlSetErrorInfo AtlCreateTargetDC AtlHiMetricToPixel AtlPixelToHiMetric
// @exports AtlDevModeW2A AtlComPtrAssign AtlComQIPtrAssign AtlInternalQueryInterface AtlAxDialogBoxW
// @exports AtlAxDialogBoxA AtlAxCreateDialogW AtlAxCreateDialogA AtlAxCreateControl AtlAxCreateControlEx
// @exports AtlAxAttachControl AtlAxGetControl AtlAxGetHost AtlRegisterClassCategoriesHelper
// @exports AtlGetObjectSourceInterface

pub use super::atl::{
    AtlIPersistPropertyBag_Load, AtlIPersistPropertyBag_Save, AtlIPersistStreamInit_Load,
    AtlIPersistStreamInit_Save,
};
// @exports AtlIPersistStreamInit_Load AtlIPersistStreamInit_Save
// @exports AtlIPersistPropertyBag_Load AtlIPersistPropertyBag_Save

pub use super::atl110::{
    AtlAxCreateControlLic, AtlAxCreateControlLicEx, AtlCallTermFunc, AtlCreateRegistrar,
    AtlLoadTypeLib, AtlModuleAddTermFunc, AtlUpdateRegistryFromResourceD,
    AtlWinModuleAddCreateWndData, AtlWinModuleExtractCreateWndData, AtlWinModuleInit,
    AtlWinModuleRegisterClassExA, AtlWinModuleRegisterClassExW, AtlWinModuleRegisterWndClassInfoA,
    AtlWinModuleRegisterWndClassInfoW, AtlWinModuleTerm,
};
// @exports AtlUpdateRegistryFromResourceD AtlWinModuleAddCreateWndData AtlWinModuleExtractCreateWndData
// @exports AtlWinModuleRegisterWndClassInfoW AtlWinModuleRegisterWndClassInfoA AtlLoadTypeLib
// @exports AtlModuleAddTermFunc AtlAxCreateControlLic AtlAxCreateControlLicEx AtlCreateRegistrar
// @exports AtlWinModuleRegisterClassExW AtlWinModuleRegisterClassExA AtlCallTermFunc AtlWinModuleInit
// @exports AtlWinModuleTerm

pub use super::atl80::{
    AtlComModuleGetClassObject, AtlComModuleRegisterClassObjects, AtlComModuleRevokeClassObjects,
    AtlComModuleUnregisterServer,
};
// @exports AtlComModuleGetClassObject AtlComModuleRegisterClassObjects AtlComModuleRevokeClassObjects
// @exports AtlComModuleUnregisterServer

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (10, "AtlAdvise"),
    (11, "AtlUnadvise"),
    (12, "AtlFreeMarshalStream"),
    (13, "AtlMarshalPtrInProc"),
    (14, "AtlUnmarshalPtr"),
    (15, "AtlComModuleGetClassObject"),
    (17, "AtlComModuleRegisterClassObjects"),
    (20, "AtlComModuleRevokeClassObjects"),
    (22, "AtlComModuleUnregisterServer"),
    (23, "AtlUpdateRegistryFromResourceD"),
    (24, "AtlWaitWithMessageLoop"),
    (25, "AtlSetErrorInfo"),
    (26, "AtlCreateTargetDC"),
    (27, "AtlHiMetricToPixel"),
    (28, "AtlPixelToHiMetric"),
    (29, "AtlDevModeW2A"),
    (30, "AtlComPtrAssign"),
    (31, "AtlComQIPtrAssign"),
    (32, "AtlInternalQueryInterface"),
    (34, "AtlGetVersion"),
    (35, "AtlAxDialogBoxW"),
    (36, "AtlAxDialogBoxA"),
    (37, "AtlAxCreateDialogW"),
    (38, "AtlAxCreateDialogA"),
    (39, "AtlAxCreateControl"),
    (40, "AtlAxCreateControlEx"),
    (41, "AtlAxAttachControl"),
    (42, "AtlAxWinInit"),
    (43, "AtlWinModuleAddCreateWndData"),
    (44, "AtlWinModuleExtractCreateWndData"),
    (45, "AtlWinModuleRegisterWndClassInfoW"),
    (46, "AtlWinModuleRegisterWndClassInfoA"),
    (47, "AtlAxGetControl"),
    (48, "AtlAxGetHost"),
    (49, "AtlRegisterClassCategoriesHelper"),
    (50, "AtlIPersistStreamInit_Load"),
    (51, "AtlIPersistStreamInit_Save"),
    (52, "AtlIPersistPropertyBag_Load"),
    (53, "AtlIPersistPropertyBag_Save"),
    (54, "AtlGetObjectSourceInterface"),
    (56, "AtlLoadTypeLib"),
    (58, "AtlModuleAddTermFunc"),
    (59, "AtlAxCreateControlLic"),
    (60, "AtlAxCreateControlLicEx"),
    (61, "AtlCreateRegistrar"),
    (62, "AtlWinModuleRegisterClassExW"),
    (63, "AtlWinModuleRegisterClassExA"),
    (64, "AtlCallTermFunc"),
    (65, "AtlWinModuleInit"),
    (66, "AtlWinModuleTerm"),
    (67, "AtlSetPerUserRegistration"),
    (68, "AtlGetPerUserRegistration"),
];

pub unsafe extern "win64" fn AtlGetVersion(_reserved: *mut c_void) -> DWORD {
    0x0900
}

pub unsafe extern "win64" fn AtlAxWinInit() -> BOOL {
    atl::atl_ax_win_init_with_names(
        &["AtlAxWin90", "AtlAxWinLic90"],
        atl::CS_GLOBALCLASS | atl::CS_DBLCLKS,
    )
}

static PER_USER_REGISTRATION: AtomicBool = AtomicBool::new(false);

pub unsafe extern "win64" fn AtlSetPerUserRegistration(enable: u8) -> HRESULT {
    PER_USER_REGISTRATION.store(enable != 0, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn AtlGetPerUserRegistration(enabled: *mut u8) -> HRESULT {
    if enabled.is_null() {
        return E_POINTER;
    }
    enabled.write(u8::from(PER_USER_REGISTRATION.load(Ordering::Acquire)));
    S_OK
}
