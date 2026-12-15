//! SSPI client helpers. Shared security package exports forward to secur32.
pub(super) mod retail;
mod call553;
mod ex2568;
mod target550;
// @exports SspiUnmarshalAuthIdentityInternal
pub use ex2568::SspiUnmarshalAuthIdentityInternal;
// @exports SeciAllocateAndSetCallFlags SeciAllocateAndSetIPAddress SeciFreeCallContext
pub use call553::{SeciAllocateAndSetCallFlags, SeciAllocateAndSetIPAddress, SeciFreeCallContext};
// @exports CredMarshalTargetInfo CredUnmarshalTargetInfo
pub use target550::{CredMarshalTargetInfo, CredUnmarshalTargetInfo};
// @exports SspiGetComputerNameForSPN
pub use retail::SspiGetComputerNameForSPN;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
