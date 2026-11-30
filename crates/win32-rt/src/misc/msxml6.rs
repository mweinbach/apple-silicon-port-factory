// Ported from Wine 11.23 dlls/msxml6/ (LGPL-2.1-or-later)
//! `msxml6.dll`: MSXML 6.0 COM entrypoints forwarding to the shared `msxml3`
//! pure-Rust DOM/XPath/SAX/XMLHTTP engine (`CLSID_DOMDocument60`,
//! `CLSID_FreeThreadedDOMDocument60`, `CLSID_SAXXMLReader60`, `CLSID_SAXAttributes60`,
//! `CLSID_XMLHTTP60`, `CLSID_FreeThreadedXMLHTTP60`, `CLSID_ServerXMLHTTP60`).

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
        CLSID_DOMDocument60, CLSID_FreeThreadedDOMDocument60, CLSID_SAXXMLReader60,
        CLSID_ServerXMLHTTP60, CLSID_XMLHTTP60, IID_ISAXXMLReader, IID_IServerXMLHTTPRequest2,
        IID_IXMLDOMDocument3, IID_IXMLHTTPRequest,
    };
    use crate::misc::oleaut32::{SysAllocString, SysFreeString};
    use crate::strings::to_wide_z;
    use crate::types::S_OK;

    #[test]
    fn msxml6_creates_dom60_sax60_and_xmlhttp60() {
        unsafe {
            for (clsid, iid) in [
                (CLSID_DOMDocument60, IID_IXMLDOMDocument3),
                (CLSID_FreeThreadedDOMDocument60, IID_IXMLDOMDocument3),
                (CLSID_SAXXMLReader60, IID_ISAXXMLReader),
                (CLSID_XMLHTTP60, IID_IXMLHTTPRequest),
                (CLSID_ServerXMLHTTP60, IID_IServerXMLHTTPRequest2),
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
                if clsid == CLSID_DOMDocument60 {
                    let xml_w = to_wide_z("<msxml6><ok>1</ok></msxml6>");
                    let b = SysAllocString(xml_w.as_ptr());
                    let mut ok: i16 = 0;
                    // IXMLDOMDocument::loadXML (slot 65)
                    let lhr = com_call_slot_raw(obj, 65, &[b as u64, &mut ok as *mut i16 as u64])
                        .unwrap() as HRESULT;
                    assert_eq!(lhr, S_OK);
                    assert_eq!(ok, -1);
                    SysFreeString(b);
                }
                com_call_release(obj);
                com_call_release(cf);
            }
        }
    }
}
