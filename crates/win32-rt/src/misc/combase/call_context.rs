//! COM call-context helpers. Adapted from Wine 12.0-rc2
//! dlls/combase/combase.c and include/objidlbase.idl.
//! Copyright 2005 Juan Lang, 2005-2006 Robert Shearman (CodeWeavers).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{interface, CoGetCallContext};
use crate::com::{guid, ComPtr, Guid};
use crate::types::{E_NOINTERFACE, HRESULT};
use std::ffi::c_void;

const SERVER: Guid = guid("0000013e-0000-0000-c000-000000000046");

// The guest's current call object supplies the policy. There is no host
// identity operation or ambient fallback. Hold the QI reference even if a
// callback changes the current context before returning.
unsafe fn server(slot: usize, args: [u64; 7]) -> Result<HRESULT, HRESULT> {
    let mut raw = std::ptr::null_mut();
    let hr = CoGetCallContext(&SERVER, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    if raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    interface::method(raw, 2)?;
    let context = ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?;
    let target = interface::method(context.as_ptr(), slot)?;
    Ok(crate::call_guest8(
        target, raw as u64, args[0], args[1], args[2], args[3], args[4], args[5], args[6],
    ) as HRESULT)
}

pub unsafe extern "win64" fn CoQueryClientBlanket(
    authn_service: *mut u32,
    authz_service: *mut u32,
    principal: *mut *mut u16,
    authn_level: *mut u32,
    imp_level: *mut u32,
    privileges: *mut *mut c_void,
    capabilities: *mut u32,
) -> HRESULT {
    server(
        3,
        [
            authn_service as u64,
            authz_service as u64,
            principal as u64,
            authn_level as u64,
            imp_level as u64,
            privileges as u64,
            capabilities as u64,
        ],
    )
    .unwrap_or_else(|hr| hr)
}

pub unsafe extern "win64" fn CoImpersonateClient() -> HRESULT {
    server(4, [0; 7]).unwrap_or_else(|hr| hr)
}

pub unsafe extern "win64" fn CoRevertToSelf() -> HRESULT {
    server(5, [0; 7]).unwrap_or_else(|hr| hr)
}

#[cfg(test)]
mod tests {
    use super::super::{CoSwitchCallContext, RPC_E_CALL_COMPLETE};
    use super::*;
    use crate::com::{register_vtable_once, IID_IUnknown};
    use crate::types::{E_FAIL, E_INVALIDARG, E_POINTER, S_FALSE, S_OK};
    use std::ptr::null_mut;
    use std::sync::OnceLock;

    #[repr(C)]
    struct Context {
        table: *const usize,
        refs: u32,
        calls: u32,
        available: bool,
    }

    unsafe extern "win64" fn qi(
        this: *mut Context,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let iid = iid.read_unaligned();
        if iid != IID_IUnknown && (iid != SERVER || !(*this).available) {
            out.write_unaligned(null_mut());
            return E_NOINTERFACE;
        }
        out.write_unaligned(this.cast());
        add(this);
        S_OK
    }
    unsafe extern "win64" fn add(this: *mut Context) -> u32 {
        (*this).refs += 1;
        (*this).refs
    }
    unsafe extern "win64" fn release(this: *mut Context) -> u32 {
        (*this).refs -= 1;
        (*this).refs
    }
    unsafe extern "win64" fn query(
        this: *mut Context,
        first: *mut u32,
        second: *mut u32,
        principal: *mut *mut u16,
        fourth: *mut u32,
        fifth: *mut u32,
        token: *mut *mut c_void,
        last: *mut u32,
    ) -> HRESULT {
        if (*this).refs != 2
            || first.is_null()
            || !second.is_null()
            || !principal.is_null()
            || !fourth.is_null()
            || !fifth.is_null()
            || token.is_null()
            || last.is_null()
        {
            return E_INVALIDARG;
        }
        (*this).calls += 1;
        first.write_unaligned(0x1357);
        token.write_unaligned(this.cast());
        last.write_unaligned(0x89ab_cdef);
        S_FALSE
    }
    unsafe extern "win64" fn fourth(this: *mut Context) -> HRESULT {
        (*this).calls += 10;
        E_FAIL
    }
    unsafe extern "win64" fn fifth(this: *mut Context) -> HRESULT {
        let mut prior = null_mut();
        if CoSwitchCallContext(null_mut(), &mut prior) != S_OK || prior != this.cast() {
            return E_FAIL;
        }
        (*this).calls += 100;
        S_OK
    }

    #[test]
    fn dispatch_is_borrowed_thread_local_and_reentrant() {
        unsafe {
            static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
            let mut ctx = Context {
                table: register_vtable_once(&TABLE, || {
                    [
                        qi as *const () as usize,
                        add as *const () as usize,
                        release as *const () as usize,
                        query as *const () as usize,
                        fourth as *const () as usize,
                        fifth as *const () as usize,
                        0,
                    ]
                }),
                refs: 1,
                calls: 0,
                available: false,
            };
            let raw = std::ptr::addr_of_mut!(ctx).cast();
            let mut prior = null_mut();
            let query: unsafe extern "win64" fn(
                *mut u32,
                *mut u32,
                *mut *mut u16,
                *mut u32,
                *mut u32,
                *mut *mut c_void,
                *mut u32,
            ) -> HRESULT = CoQueryClientBlanket;
            assert_eq!(CoImpersonateClient(), RPC_E_CALL_COMPLETE);
            assert_eq!(CoSwitchCallContext(raw, null_mut()), E_POINTER);
            assert_eq!(CoSwitchCallContext(raw, &mut prior), S_OK);
            assert!(prior.is_null());
            assert_eq!(CoImpersonateClient(), E_NOINTERFACE);
            ctx.available = true;
            assert_eq!(
                std::thread::spawn(|| CoRevertToSelf()).join().unwrap(),
                RPC_E_CALL_COMPLETE
            );
            let mut marker = [0x5au8; 6];
            let output = marker.as_mut_ptr().add(1).cast::<u32>();
            let mut service = 0;
            let mut token = null_mut();
            assert_eq!(
                query(
                    &mut service,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut token,
                    output
                ),
                S_FALSE
            );
            assert_eq!(
                (service, token, output.read_unaligned()),
                (0x1357, raw, 0x89ab_cdef)
            );
            assert_eq!((marker[0], marker[5]), (0x5a, 0x5a));
            assert_eq!((ctx.refs, ctx.calls), (1, 1));
            assert_eq!(CoImpersonateClient(), E_FAIL);
            assert_eq!((ctx.refs, ctx.calls), (1, 11));
            assert_eq!(CoRevertToSelf(), S_OK);
            assert_eq!((ctx.refs, ctx.calls), (1, 111));
            assert_eq!(CoRevertToSelf(), RPC_E_CALL_COMPLETE);
            for (name, function) in [
                ("CoQueryClientBlanket", CoQueryClientBlanket as *const ()),
                ("CoImpersonateClient", CoImpersonateClient as *const ()),
                ("CoRevertToSelf", CoRevertToSelf as *const ()),
            ] {
                assert_eq!(crate::lookup("combase.dll", name), Some(function));
                assert_eq!(crate::lookup("ole32.dll", name), Some(function));
            }
        }
    }
}
