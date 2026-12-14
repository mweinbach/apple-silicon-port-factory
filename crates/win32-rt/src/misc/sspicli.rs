//! SSPI client helpers. Shared security package exports forward to secur32.
pub(super) mod retail;
// @exports SspiGetComputerNameForSPN
pub use retail::SspiGetComputerNameForSPN;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
