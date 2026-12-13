//! Native factories for the three exports in Wine 12.0-rc2
//! dlls/winegstreamer/winegstreamer.spec. The private video entry is
//! specifically an IV50 decoder. No GStreamer runtime is loaded here.
use crate::com::{read_guid, write_null_out, Guid, IID_IUnknown};
use crate::types::{E_NOINTERFACE, E_POINTER, HRESULT};
use std::ffi::c_void;
mod video;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn winegstreamer_create_wm_sync_reader(
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    crate::misc::wmvcore::create_wine_sync_reader(outer, out)
}

pub unsafe extern "win64" fn winegstreamer_create_wma_decoder(
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(kind) = read_guid(iid) else {
        return E_POINTER;
    };
    if !outer.is_null() && kind != IID_IUnknown {
        return E_NOINTERFACE;
    }
    write_null_out(out);
    crate::misc::wmadmod::create_wine_decoder(outer, &kind, out)
}

pub unsafe extern "win64" fn winegstreamer_create_video_decoder(out: *mut *mut c_void) -> HRESULT {
    video::create(out)
}

#[cfg(test)]
mod tests;
