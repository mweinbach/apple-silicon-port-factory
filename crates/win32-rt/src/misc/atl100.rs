//! ATL 10.0. Adapted from Wine 12.0-rc2 dlls/atl100/atl100.spec,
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

pub use super::atl110::{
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
pub static ORDINALS: &[(u16, &str)] = super::atl90::ORDINALS;

pub unsafe extern "win64" fn AtlGetVersion(_reserved: *mut c_void) -> DWORD {
    0x0a00
}

pub unsafe extern "win64" fn AtlAxWinInit() -> BOOL {
    atl::atl_ax_win_init_with_names(
        &["AtlAxWin100", "AtlAxWinLic100"],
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
