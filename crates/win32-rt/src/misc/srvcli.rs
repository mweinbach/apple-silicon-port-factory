//! Server Service client entry points. MinGW srvcli.def and MS-SRVS
//! NetprName* and NetprPath* specify the same server-first argument lists
//! used by NetAPI's I_Net* exports. Keep one implementation per operation.

mod srv65;
// @exports LocalAliasGet LocalShareAdd LocalShareDelEx LocalShareEnum LocalShareEnumEx LocalShareGetInfo LocalShareGetInfoEx LocalShareSetInfo
pub use srv65::{
    LocalAliasGet, LocalShareAdd, LocalShareDelEx, LocalShareEnum, LocalShareEnumEx,
    LocalShareGetInfo, LocalShareGetInfoEx, LocalShareSetInfo,
};

// @exports I_NetDfsGetVersion I_NetServerSetServiceBits I_NetServerSetServiceBitsEx
// @exports NetpsNameCanonicalize NetpsNameCompare NetpsNameValidate NetpsPathCanonicalize NetpsPathCompare NetpsPathType
pub use super::netapi32::{
    I_NetDfsGetVersion,
    I_NetServerSetServiceBits, I_NetServerSetServiceBitsEx,
    I_NetNameCanonicalize as NetpsNameCanonicalize, I_NetNameCompare as NetpsNameCompare,
    I_NetNameValidate as NetpsNameValidate, I_NetPathCanonicalize as NetpsPathCanonicalize,
    I_NetPathCompare as NetpsPathCompare, I_NetPathType as NetpsPathType,
};
// @exports NetServerAliasAdd NetServerAliasDel NetServerAliasEnum
pub use super::netapi32::aliases::{NetServerAliasAdd, NetServerAliasDel, NetServerAliasEnum};
// @exports NetServerComputerNameAdd NetServerComputerNameDel NetServerTransportAdd NetServerTransportAddEx NetServerTransportDel NetServerTransportEnum
pub use super::netapi32::transports::{
    NetServerComputerNameAdd, NetServerComputerNameDel, NetServerTransportAdd,
    NetServerTransportAddEx, NetServerTransportDel, NetServerTransportEnum,
};

// @exports NetServerStatisticsGet
pub use super::netapi32::browser_stats::NetServerStatisticsGet;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
