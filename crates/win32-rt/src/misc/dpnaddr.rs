//! Wine 12.0-rc2 dlls/dpnaddr/dpnaddr.spec (LGPL-2.1-or-later).
//! Only the address factory is exposed. The provider owns the COM object.

// @exports DirectPlay8AddressCreate
pub use super::dpnet::DirectPlay8Create as DirectPlay8AddressCreate;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[cfg(test)]
mod tests {
    use crate::com::Guid;
    use crate::types::HRESULT;
    use std::ffi::c_void;

    #[test]
    fn directplay_factories_expose_only_their_own_forward() {
        let provider = crate::lookup("dpnet.dll", "DirectPlay8Create").unwrap();
        let _: unsafe extern "win64" fn(*const Guid, *mut *mut c_void, *mut c_void) -> HRESULT =
            super::DirectPlay8AddressCreate;
        let _: unsafe extern "win64" fn(*const Guid, *mut *mut c_void, *mut c_void) -> HRESULT =
            crate::misc::dpnlobby::DirectPlay8LobbyCreate;
        for (dll, name, sibling) in [
            ("dpnaddr.dll", "DirectPlay8AddressCreate", "DirectPlay8LobbyCreate"),
            ("dpnlobby.dll", "DirectPlay8LobbyCreate", "DirectPlay8AddressCreate"),
        ] {
            assert_eq!(crate::lookup(dll, name), Some(provider));
            for absent in [sibling, "DirectPlay8Create", "DllGetClassObject", "DllCanUnloadNow"] {
                assert!(crate::lookup(dll, absent).is_none(), "{dll}!{absent}");
            }
            assert!(crate::lookup("dpnet.dll", name).is_none());
        }
    }
}
