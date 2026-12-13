//! Wine 12.0-rc2 dlls/dpnlobby/dpnlobby.spec (LGPL-2.1-or-later).
//! The lobby factory shares dpnet's IUnknown identity and lifetime rules.

// @exports DirectPlay8LobbyCreate
pub use super::dpnet::DirectPlay8Create as DirectPlay8LobbyCreate;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
