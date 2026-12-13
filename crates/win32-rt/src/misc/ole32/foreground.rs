//! Dispatch CoAllowSetForegroundWindow to the supplied COM proxy.
//! Wine 12.0-rc2 include/objidl.idl and ole32.spec define the ABI.
//! The forwarding behavior is documented in Microsoft Learn's
//! CoAllowSetForegroundWindow and IForegroundTransfer pages.
//! Copyright 2002 Ove Kaaven. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{com_call_qi, guid, Guid};
use crate::misc::combase::{instance::owned, interface};
use crate::types::{E_INVALIDARG, HRESULT};
use std::ffi::c_void;

const TRANSFER: Guid = guid("00000145-0000-0000-c000-000000000046");

// The proxy decides if it can accept a transfer. Do not activate a window
// or alter host foreground permissions as a side effect of this call.
pub unsafe extern "win64" fn CoAllowSetForegroundWindow(
    object: *mut c_void,
    reserved: *mut c_void,
) -> HRESULT {
    if !reserved.is_null() || object.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = interface::method(object, 0) {
        return hr;
    }
    let mut raw = std::ptr::null_mut();
    let hr = com_call_qi(object, &TRANSFER, &mut raw);
    let proxy = match owned(hr, raw) {
        Ok(proxy) => proxy,
        Err(hr) => return hr,
    };
    match interface::method(proxy.as_ptr(), 3) {
        Ok(target) => {
            crate::call_guest8(target, proxy.as_usize() as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use crate::types::{E_FAIL, E_NOINTERFACE, S_OK};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    type This = *mut ComObj<Proxy>;
    struct Proxy {
        supported: bool,
        calls: AtomicU32,
    }

    unsafe extern "win64" fn query(this: This, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
        if !ComObj::inner(this).supported {
            out.write_unaligned(null_mut());
            return E_NOINTERFACE;
        }
        qi_helper(this, iid, out, &[TRANSFER])
    }
    unsafe extern "win64" fn transfer(this: This, reserved: *mut c_void) -> HRESULT {
        if !reserved.is_null() || (*this).refs.load(Ordering::Acquire) != 2 {
            return E_INVALIDARG;
        }
        if ComObj::inner(this).calls.fetch_add(1, Ordering::SeqCst) == 0 {
            E_FAIL
        } else {
            S_OK
        }
    }

    #[test]
    fn checked_foreground_proxy_keeps_the_query_reference_and_propagates_denial() {
        let grant: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
            CoAllowSetForegroundWindow;
        assert_eq!(
            crate::lookup("ole32.dll", "CoAllowSetForegroundWindow"),
            Some(grant as *const ())
        );
        static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<Proxy> as *const () as usize,
                com_release::<Proxy> as *const () as usize,
                transfer as *const () as usize,
            ]
        });
        unsafe {
            for supported in [false, true] {
                let obj = ComObj::new(
                    table,
                    Proxy {
                        supported,
                        calls: AtomicU32::new(0),
                    },
                );
                assert_eq!(grant(obj.cast(), obj.cast()), E_INVALIDARG);
                if supported {
                    assert_eq!(grant(obj.cast(), null_mut()), E_FAIL);
                    assert_eq!(grant(obj.cast(), null_mut()), S_OK);
                } else {
                    assert_eq!(grant(obj.cast(), null_mut()), E_NOINTERFACE);
                }
                assert_eq!(
                    ComObj::inner(obj).calls.load(Ordering::SeqCst),
                    if supported { 2 } else { 0 }
                );
                assert_eq!(com_release(obj), 0);
            }
        }
    }
}
