//! Windows.Storage 10.0.26100.863 x64, ordinal 880, RVA 5659b0..5659da.
//! CreateAutoListParser activates DOMDocument60 in-process with the caller's IID.

use crate::com::Guid;
use crate::misc::{combase::interface::method, msxml3::CLSID_DOMDocument60, ole32::CoCreateInstance};
use crate::types::{E_FAIL, E_POINTER, HRESULT, LPVOID};
use std::ptr::null_mut;

pub(super) unsafe extern "win64" fn create_auto_list_parser(
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !super::views226::valid_out_slice(out, 1) {
        return E_POINTER;
    }
    if iid.is_null() || !crate::misc::shell32::accessible(iid, 1, false) {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    let requested = iid.read_unaligned();
    out.write_unaligned(null_mut());
    // A registered class factory or activation filter may reenter the guest.
    let mut object = null_mut();
    let hr = CoCreateInstance(
        CLSID_DOMDocument60.to_bytes().as_ptr(),
        null_mut(),
        1,
        requested.to_bytes().as_ptr(),
        &mut object,
    );
    if hr < 0 {
        return hr;
    }
    if object.is_null() {
        return E_FAIL;
    }
    let Ok(release) = method(object, 2) else {
        return E_POINTER;
    };
    if !super::views226::valid_out_slice(out, 1)
        || (object as usize).abs_diff(out as usize) < size_of::<LPVOID>()
    {
        crate::call_guest8(release, object as u64, 0, 0, 0, 0, 0, 0, 0);
        return E_POINTER;
    }
    out.write_unaligned(object);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msxml3::IID_IXMLDOMDocument3;
    use crate::types::{E_NOINTERFACE, S_OK};

    #[test]
    fn activates_requested_dom_interface_and_snapshots_aliased_iid() {
        unsafe {
            let mut bytes = [0u8; 17];
            bytes[1..].copy_from_slice(&IID_IXMLDOMDocument3.to_bytes());
            let p = bytes.as_mut_ptr().add(1);
            assert_eq!(create_auto_list_parser(p.cast(), p.cast()), S_OK);
            let doc = p.cast::<LPVOID>().read_unaligned();
            assert!(!doc.is_null());
            crate::com::com_call_release(doc);
            assert_eq!(create_auto_list_parser(&Guid::ZERO, p.cast()), E_NOINTERFACE);
            assert!(p.cast::<LPVOID>().read_unaligned().is_null());
            assert_eq!(create_auto_list_parser(&IID_IXMLDOMDocument3, null_mut()), E_POINTER);
        }
    }
}
