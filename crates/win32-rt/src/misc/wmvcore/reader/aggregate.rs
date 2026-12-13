//! Nondelegating IUnknown for Wine's private sync-reader factory.
//! Based on Wine 12.0-rc2 dlls/winegstreamer/wm_reader.c, Copyright
//! 2012 Austin English, LGPL-2.1-or-later. The controlling unknown is
//! borrowed for the lifetime of the aggregate, as required by COM.
use super::*;
use crate::com::{com_call_qi, com_call_release};

#[repr(C)]
pub(super) struct Identity {
    vtbl: *const usize,
    reader: PSyncReader,
    outer: *mut c_void,
}

unsafe extern "win64" fn inner_qi(
    this: *mut Identity,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(kind) = read_guid(iid) else {
        return E_POINTER;
    };
    if kind == IID_IUnknown {
        inner_add(this);
        out.write_unaligned(this.cast());
        return S_OK;
    }
    if kind == IID_IWMSyncReader || kind == IID_IWMSyncReader2 {
        com_call_add_ref((*this).outer);
        out.write_unaligned((*this).reader.cast());
        return S_OK;
    }
    // Existing reader metadata and profile tearoffs manage their own lifetimes.
    sr_qi((*this).reader, iid, out)
}
unsafe extern "win64" fn inner_add(this: *mut Identity) -> u32 {
    ComObj::add_ref((*this).reader)
}
unsafe extern "win64" fn inner_release(this: *mut Identity) -> u32 {
    ComObj::release((*this).reader)
}

unsafe fn outer(this: PSyncReader) -> *mut c_void {
    ComObj::inner(this).aggregate.as_ref().unwrap().outer
}
unsafe extern "win64" fn delegated_qi(
    this: PSyncReader,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    com_call_qi(outer(this), iid, out)
}
unsafe extern "win64" fn delegated_add(this: PSyncReader) -> u32 {
    com_call_add_ref(outer(this))
}
unsafe extern "win64" fn delegated_release(this: PSyncReader) -> u32 {
    com_call_release(outer(this))
}

pub(in crate::misc) unsafe fn create_wine_sync_reader(
    controller: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if controller.is_null() {
        return create_sync_reader(std::ptr::null_mut(), 0, out);
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut reader = std::ptr::null_mut();
    let hr = create_sync_reader(std::ptr::null_mut(), 0, &mut reader);
    if hr < 0 {
        return hr;
    }
    let reader = reader.cast::<ComObj<SyncReaderInner>>();
    static INNER: OnceLock<[usize; 3]> = OnceLock::new();
    static DELEGATING: OnceLock<[usize; 30]> = OnceLock::new();
    let vtbl = register_vtable_once(&INNER, || {
        [
            inner_qi as *const () as usize,
            inner_add as *const () as usize,
            inner_release as *const () as usize,
        ]
    });
    let identity = (*reader).inner.aggregate.insert(Box::new(Identity {
        vtbl,
        reader,
        outer: controller,
    }));
    let ptr = &mut **identity as *mut Identity;
    // Install the delegated IUnknown slots before exposing any interface.
    (*reader).vtbl = register_vtable_once(&DELEGATING, || {
        let mut slots = sync_reader_vtable().cast::<[usize; 30]>().read_unaligned();
        slots[..3].copy_from_slice(&[
            delegated_qi as *const () as usize,
            delegated_add as *const () as usize,
            delegated_release as *const () as usize,
        ]);
        slots
    });
    out.write_unaligned(ptr.cast());
    S_OK
}
