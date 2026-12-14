//! Server Service client entry points. MinGW srvcli.def and MS-SRVS
//! NetprName* and NetprPath* specify the same server-first argument lists
//! used by NetAPI's I_Net* exports. Keep one implementation per operation.

// @exports NetpsNameCanonicalize NetpsNameCompare NetpsNameValidate NetpsPathCanonicalize NetpsPathCompare NetpsPathType
pub use super::netapi32::{
    I_NetNameCanonicalize as NetpsNameCanonicalize, I_NetNameCompare as NetpsNameCompare,
    I_NetNameValidate as NetpsNameValidate, I_NetPathCanonicalize as NetpsPathCanonicalize,
    I_NetPathCompare as NetpsPathCompare, I_NetPathType as NetpsPathType,
};
// @exports NetServerAliasAdd NetServerAliasDel NetServerAliasEnum
pub use super::netapi32::aliases::{NetServerAliasAdd, NetServerAliasDel, NetServerAliasEnum};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
