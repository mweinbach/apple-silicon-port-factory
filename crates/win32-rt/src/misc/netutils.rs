//! Net Win32 API utility entry points (`netutils.dll`). Name validation and
//! double-NUL list traversal share their implementations with `netapi32`.
//! References: [MS-SRVS] 3.1.1.9 & 3.1.4.33, MinGW-w64 `lib32/netutils.def`.

// @exports NetpIsComputerNameValid NetpIsDomainNameValid NetpIsGroupNameValid NetpIsRemoteNameValid NetpIsShareNameValid NetpIsUserNameValid NetpwListTraverse
pub use super::netapi32::helpers::{
    NetpIsComputerNameValid, NetpIsDomainNameValid, NetpIsGroupNameValid, NetpIsRemoteNameValid,
    NetpIsShareNameValid, NetpIsUserNameValid, NetpwListTraverse,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
