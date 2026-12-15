//! cfgmgr32.dll: Configuration Manager power scheme, error mapping, object
//! property write, and local PnP service query APIs.
//!
//! Other device/PnP exports on `cfgmgr32.dll` remain forwarded to `setupapi.dll`
//! through `db/wine12_exports.tsv`; this module hosts the `cfgmgr32.dll`-only
//! power scheme exports backed by `powrprof` plus `cfgmgr32.dll`-only PnP
//! exports backed by `setupapi::cfgmgr` and the guest registry.

mod install294;
// @exports CM_Install_DevNodeW CM_Install_DevNode_ExW
pub use install294::{CM_Install_DevNodeW, CM_Install_DevNode_ExW};
mod pkg301;
// @exports CM_Add_Driver_PackageW CM_Add_Driver_Package_ExW CM_Delete_Driver_PackageW CM_Delete_Driver_Package_ExW
pub use pkg301::{
    CM_Add_Driver_PackageW, CM_Add_Driver_Package_ExW,
    CM_Delete_Driver_PackageW, CM_Delete_Driver_Package_ExW,
};
mod pnp;
mod powercfg;
mod retail;
pub use retail::CMP_Register_Notification;
// @exports CMP_Register_Notification

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub use pnp::{
    CMP_GetServerSideDeviceInstallFlags, CMP_WaitServicesAvailable, CM_MapCrToSpErr,
    DevSetObjectProperties,
};
pub use powercfg::{
    CM_Apply_PowerScheme, CM_Delete_PowerScheme, CM_Duplicate_PowerScheme, CM_Import_PowerScheme,
    CM_RestoreAll_DefaultPowerSchemes, CM_Restore_DefaultPowerScheme, CM_Set_ActiveScheme,
    CM_Write_UserPowerKey,
};
// @exports CM_Apply_PowerScheme CM_Delete_PowerScheme CM_Duplicate_PowerScheme CM_Import_PowerScheme
// @exports CM_RestoreAll_DefaultPowerSchemes CM_Restore_DefaultPowerScheme CM_Set_ActiveScheme CM_Write_UserPowerKey
// @exports CM_MapCrToSpErr DevSetObjectProperties CMP_GetServerSideDeviceInstallFlags CMP_WaitServicesAvailable
