//! cfgmgr32.dll: Configuration Manager power scheme APIs.
//!
//! Device/PnP exports on `cfgmgr32.dll` remain forwarded to `setupapi.dll`
//! through `db/wine12_exports.tsv`; this module hosts the `cfgmgr32.dll`-only
//! power scheme exports backed by the shared guest profile store in `powrprof`.

mod powercfg;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub use powercfg::{
    CM_Apply_PowerScheme, CM_Delete_PowerScheme, CM_Duplicate_PowerScheme, CM_Import_PowerScheme,
    CM_RestoreAll_DefaultPowerSchemes, CM_Restore_DefaultPowerScheme, CM_Set_ActiveScheme,
    CM_Write_UserPowerKey,
};
// @exports CM_Apply_PowerScheme CM_Delete_PowerScheme CM_Duplicate_PowerScheme CM_Import_PowerScheme
// @exports CM_RestoreAll_DefaultPowerSchemes CM_Restore_DefaultPowerScheme CM_Set_ActiveScheme CM_Write_UserPowerKey
