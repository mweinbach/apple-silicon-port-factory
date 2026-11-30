// Ported from Wine 11.23 dlls/msxml/ (LGPL-2.1-or-later)
//! `msxml.dll`: MSXML 1.0/2.0 COM entrypoints forwarding to the shared `msxml3`
//! pure-Rust DOM/XPath/SAX/XMLHTTP engine.

use crate::com::Guid;
use crate::misc::msxml3;
use crate::types::HRESULT;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    msxml3::DllGetClassObject(rclsid, riid, ppv)
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    msxml3::DllCanUnloadNow()
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    msxml3::DllRegisterServer()
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    msxml3::DllUnregisterServer()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw, IID_IClassFactory};
    use crate::misc::msxml3::{
        CLSID_DOMDocument_V1, CLSID_XMLDocument, CLSID_XMLHTTPRequest, IID_IXMLDOMDocument,
        IID_IXMLHTTPRequest,
    };
    use crate::types::S_OK;

    #[test]
    fn msxml_v1_clsids_instantiate() {
        unsafe {
            for (clsid, iid) in [
                (CLSID_DOMDocument_V1, IID_IXMLDOMDocument),
                (CLSID_XMLDocument, IID_IXMLDOMDocument),
                (CLSID_XMLHTTPRequest, IID_IXMLHTTPRequest),
            ] {
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(DllGetClassObject(&clsid, &IID_IClassFactory, &mut cf), S_OK);
                let mut obj: *mut c_void = std::ptr::null_mut();
                let hr = com_call_slot_raw(
                    cf,
                    3,
                    &[0, &iid as *const Guid as u64, &mut obj as *mut *mut c_void as u64],
                )
                .unwrap() as HRESULT;
                assert_eq!(hr, S_OK);
                assert!(!obj.is_null());
                com_call_release(obj);
                com_call_release(cf);
            }
        }
    }
}
