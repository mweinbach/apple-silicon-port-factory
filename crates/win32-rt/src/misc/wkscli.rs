//! Workstation Service client entry points. The NetAPI-shared functions
//! continue to use the existing provider bindings.

// @exports NetJoinDomain NetUnjoinDomain NetRenameMachineInDomain NetGetJoinableOUs
// @exports NetAddAlternateComputerName NetRemoveAlternateComputerName NetSetPrimaryComputerName NetEnumerateComputerNames
pub use super::netapi32::workstation::{
    NetAddAlternateComputerName, NetEnumerateComputerNames, NetGetJoinableOUs, NetJoinDomain,
    NetRemoveAlternateComputerName, NetRenameMachineInDomain, NetSetPrimaryComputerName,
    NetUnjoinDomain,
};
// @exports NetWkstaTransportAdd NetWkstaTransportDel
pub use super::netapi32::transports::{NetWkstaTransportAdd, NetWkstaTransportDel};

mod wkstats;
// @exports NetWkstaStatisticsGet
pub use wkstats::NetWkstaStatisticsGet;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
