//! Local MAPI notification callbacks. ABI from Wine 12.0-rc2
//! include/{mapiutil,mapidefs,mapiguid}.h and dlls/{mapi32,mapistub}/*.spec.
//! Copyright 1998 Justin Bradford, 2004 Jon Griffiths, 2009 Owen Rudge
//! for CodeWeavers. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//! The Wine export is a stub. This implementation uses our COM object
//! lifetime and guest callback dispatcher, without a mail session.

use super::validation::{readable, writable};
use super::*;
use crate::com::{com_add_ref, com_release, qi_helper};
use crate::misc::combase::interface::validate_function;

const IID_ADVISE_SINK: Guid = guid("00020302-0000-0000-c000-000000000046");

struct Sink {
    callback: usize,
    context: usize,
}

impl Drop for Sink {
    fn drop(&mut self) {
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Release);
    }
}

pub(super) unsafe extern "win64" fn query<T>(
    this: *mut ComObj<T>,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !writable(out as usize, 8) || !readable(iid as usize, 16) {
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_ADVISE_SINK])
}

unsafe extern "win64" fn on_notify(
    this: *mut ComObj<Sink>,
    count: ULONG,
    notifications: *mut u8,
) -> LONG {
    if this.is_null()
        || !readable(
            notifications as usize,
            count as usize * super::notifications::RECORD_SIZE,
        )
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    // Copy the two fields before the callback, which may release the sink.
    let (callback, context) = {
        let sink = ComObj::inner(this);
        (sink.callback, sink.context)
    };
    if validate_function(callback).is_err() {
        return MAPI_E_INVALID_PARAMETER;
    }
    crate::call_guest8(
        callback,
        context as u64,
        count as u64,
        notifications as u64,
        0,
        0,
        0,
        0,
        0,
    ) as LONG
}

pub(crate) unsafe extern "win64" fn HrAllocAdviseSink(
    callback: *const c_void,
    context: LPVOID,
    out: *mut LPVOID,
) -> HRESULT {
    if !writable(out as usize, 8) {
        return MAPI_E_INVALID_PARAMETER;
    }
    out.write_unaligned(ptr::null_mut());
    let Ok(callback) = validate_function(callback as usize) else {
        return MAPI_E_INVALID_PARAMETER;
    };
    static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
    let table = register_vtable_once(&VTABLE, || {
        [
            query::<Sink> as *const () as usize,
            com_add_ref::<Sink> as *const () as usize,
            com_release::<Sink> as *const () as usize,
            on_notify as *const () as usize,
        ]
    });
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Release);
    out.write_unaligned(
        ComObj::new(
            table,
            Sink {
                callback,
                context: context as usize,
            },
        )
        .cast(),
    );
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_slot};

    #[derive(Default)]
    struct Receiver {
        count: ULONG,
        address: usize,
    }

    unsafe extern "win64" fn receive(ctx: *mut Receiver, count: ULONG, values: *mut u8) -> LONG {
        ctx.write_unaligned(Receiver {
            count,
            address: values as usize,
        });
        -27
    }

    #[test]
    fn advise_sink_forwards_context_count_and_result_and_supports_iunknown() {
        type Alloc = unsafe extern "win64" fn(*const c_void, LPVOID, *mut LPVOID) -> HRESULT;
        let entry: Alloc = HrAllocAdviseSink;
        let target = receive as *const () as usize;
        crate::register_native_va(target as u64, target);
        for dll in ["mapi32.dll", "mapistub.dll"] {
            unsafe {
                let raw = crate::lookup(dll, "HrAllocAdviseSink@12").unwrap();
                assert_eq!(raw, entry as *const ());
                assert_eq!(Some(raw), crate::lookup_ordinal(dll, 36));
                let alloc = std::mem::transmute::<*const (), Alloc>(raw);
                let mut receiver = Receiver::default();
                let context = ptr::addr_of_mut!(receiver).cast();
                let mut bytes = [0xa5u8; 10];
                let out = bytes.as_mut_ptr().add(1).cast::<LPVOID>();
                assert_eq!(alloc(ptr::null(), context, out), E_INVALIDARG);
                assert!(out.read_unaligned().is_null());
                assert_eq!(alloc(bytes.as_ptr().cast(), context, out), E_INVALIDARG);
                assert_eq!(alloc(target as _, context, ptr::null_mut()), E_INVALIDARG);
                assert_eq!(alloc(target as _, context, out), S_OK);
                assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
                let sink = out.read_unaligned();
                assert_eq!(DllCanUnloadNow(), S_FALSE);
                for iid in [IID_ADVISE_SINK, IID_IUnknown] {
                    let mut iface = ptr::null_mut();
                    assert_eq!(com_call_qi(sink, &iid, &mut iface), S_OK);
                    assert_eq!(iface, sink);
                    assert_eq!(com_call_release(iface), 1);
                }
                let mut other = sink;
                assert_eq!(com_call_qi(sink, &IID_IMalloc, &mut other), E_NOINTERFACE);
                assert!(other.is_null());
                assert_eq!(com_call_slot(sink, 3, 1, 0, 0), E_INVALIDARG);
                assert_eq!(receiver.count, 0);
                let mut data = [0u8; 177];
                let addr = data.as_mut_ptr().add(1) as usize;
                assert_eq!(com_call_slot(sink, 3, 2, addr as u64, 0), -27);
                assert_eq!((receiver.count, receiver.address), (2, addr));
                assert_eq!(com_call_release(sink), 0);
            }
        }
    }
}
