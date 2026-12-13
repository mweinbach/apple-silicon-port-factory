//! Aggregated standard IMarshal. See combaseapi.h SMEXF_SERVER and the
//! Microsoft CoGetStdMarshalEx contract. The inner IUnknown owns storage.
//! Its IMarshal delegates identity and reference counting to the outer.

use super::*;
use crate::com::com_call_add_ref;
use std::mem::offset_of;
use std::sync::atomic::AtomicU32;

const SMEXF_SERVER: u32 = 1;
const SMEXF_HANDLER: u32 = 2;

#[repr(C)]
struct Inner {
    outer: *mut c_void,
    marshal: Marshal,
}
type Object = ComObj<Inner>;

unsafe fn outer(this: *mut Marshal) -> *mut c_void {
    let owner = this
        .cast::<u8>()
        .sub(offset_of!(Object, inner.marshal))
        .cast::<Object>();
    Object::inner(owner).outer
}

unsafe extern "win64" fn inner_qi(
    this: *mut Object,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    status((|| {
        out_slot(out)?;
        match iid_at(iid)? {
            IID_IUnknown => {
                com_add_ref(this);
                out.write_unaligned(this.cast());
            }
            IID_IMarshal => {
                let controlling = Object::inner(this).outer;
                method(controlling, 1)?;
                com_call_add_ref(controlling);
                out.write_unaligned(std::ptr::addr_of_mut!((*this).inner.marshal).cast());
            }
            _ => return Err(E_NOINTERFACE),
        }
        Ok(())
    })())
}

unsafe extern "win64" fn marshal_qi(
    this: *mut Marshal,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let owner = outer(this);
    if validate(out, true).is_err() || validate(iid, false).is_err() || method(owner, 0).is_err() {
        return E_POINTER;
    }
    com_call_qi(owner, iid, out)
}
unsafe extern "win64" fn marshal_inc(this: *mut Marshal) -> u32 {
    let owner = outer(this);
    if method(owner, 1).is_err() {
        return 0;
    }
    com_call_add_ref(owner)
}
unsafe extern "win64" fn marshal_dec(this: *mut Marshal) -> u32 {
    let owner = outer(this);
    if method(owner, 2).is_err() {
        return 0;
    }
    com_call_release(owner)
}

unsafe extern "win64" fn marshal_owned(
    this: *mut Marshal,
    stream: *mut c_void,
    iid: *const Guid,
    object: *mut c_void,
    context: u32,
    data: *mut c_void,
    flags: u32,
) -> HRESULT {
    let owner = match query(object, &IID_IUnknown) {
        Ok(owner) => owner,
        Err(hr) => return hr,
    };
    if owner.as_ptr() != outer(this) {
        return E_INVALIDARG;
    }
    standard_marshal(this, stream, iid, object, context, data, flags)
}

pub unsafe extern "win64" fn CoGetStdMarshalEx(
    outer: *mut c_void,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    status((|| {
        out_slot(out)?;
        if outer.is_null() || !matches!(flags, SMEXF_SERVER | SMEXF_HANDLER) {
            return Err(E_INVALIDARG);
        }
        if current_apartment_id().is_none() {
            return Err(CO_E_NOTINITIALIZED);
        }
        // An arbitrary tear-off cannot be used as the controlling unknown.
        let identity = query(outer, &IID_IUnknown)?;
        if identity.as_ptr() != outer {
            return Err(E_INVALIDARG);
        }
        method(outer, 1)?;
        if flags == SMEXF_HANDLER {
            // A handler requires the original system-provided controlling
            // IUnknown from a proxy manager. The local Oi2 proxies are not
            // a DCOM handler manager.
            if crate::misc::rpcrt4::registered_proxy_connected(outer as usize).is_none() {
                return Err(E_INVALIDARG);
            }
            log::warn!("CoGetStdMarshalEx requires a DCOM proxy manager for SMEXF_HANDLER");
            return Err(CO_E_NOT_SUPPORTED);
        }

        static INNER: OnceLock<[usize; 3]> = OnceLock::new();
        static DELEGATE: OnceLock<[usize; 9]> = OnceLock::new();
        let inner = register_vtable_once(&INNER, || {
            [
                inner_qi as *const () as usize,
                com_add_ref::<Inner> as *const () as usize,
                com_release::<Inner> as *const () as usize,
            ]
        });

        let delegate = register_vtable_once(&DELEGATE, || {
            [
                marshal_qi as *const () as usize,
                marshal_inc as *const () as usize,
                marshal_dec as *const () as usize,
                standard_class as *const () as usize,
                standard_size as *const () as usize,
                marshal_owned as *const () as usize,
                standard_unmarshal as *const () as usize,
                standard_release_data as *const () as usize,
                standard_disconnect as *const () as usize,
            ]
        });
        // The outer retains the inner. Holding the outer here would
        // create a cycle. Delegating methods always use its live IUnknown.
        let object = Object::new(
            inner,
            Inner {
                outer,
                marshal: Marshal {
                    vtbl: delegate,
                    refs: AtomicU32::new(0),
                    inner: Standard::new(),
                },
            },
        );
        out.write_unaligned(object.cast());
        Ok(())
    })())
}
