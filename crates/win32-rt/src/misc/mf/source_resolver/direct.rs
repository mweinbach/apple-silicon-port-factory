//! Direct IMFByteStreamHandler activation follows Wine 12.0-rc2,
//! dlls/mfsrcsnk/media_source.c (Copyright 2024 Rémi Bernon for CodeWeavers,
//! LGPL-2.1-or-later). Keep the handler attached to one parser, even when
//! someone has registered that very same class as a local stream handler.
//! Calling the resolver again here would recursively select the class.
use super::*;
use crate::misc::mfasfsrcsnk::IID_IMFByteStreamHandler;
use crate::misc::mferror::MF_E_BYTESTREAM_NOT_SEEKABLE;

pub(super) type Open = unsafe fn(*mut c_void) -> Result<ComPtr, HRESULT>;

pub(super) unsafe fn request(
    input: Option<*mut c_void>,
    flags: u32,
    props: *mut c_void,
    open: Open,
) -> Result<Request, HRESULT> {
    let stream = input.filter(|s| !s.is_null()).ok_or(E_INVALIDARG)?;
    if flags & (RESOLVE_SOURCE | RESOLVE_STREAM) != RESOLVE_SOURCE {
        return Err(E_INVALIDARG);
    }
    let stream = receive_com(|out| com_call_qi(stream, &IID_IMFByteStream, out))?;
    let mut caps = 0u32;
    check_hr(com_call_slot(
        stream.as_ptr(),
        3,
        std::ptr::addr_of_mut!(caps) as u64,
        0,
        0,
    ))?;
    if caps & 4 == 0 {
        return Err(MF_E_BYTESTREAM_NOT_SEEKABLE);
    }
    Ok(Request {
        input: Input::Direct(stream, open),
        url: None,
        flags,
        props: ComPtr::retain(props),
    })
}

unsafe extern "win64" fn query_handler(
    this: *mut Resolver,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFByteStreamHandler])
}

unsafe extern "win64" fn max_bytes(this: *mut Resolver, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match Resolver::inner(this).direct {
        Some((_, 0)) => {
            // A complete frame index needs an arbitrarily long file. No
            // fixed-size prefix can promise resolution in this case.
            log::warn!(target: "mf", "IMFByteStreamHandler needs the entire seekable stream for resolution");
            E_NOTIMPL
        }
        Some((_, n)) => {
            out.write_unaligned(n);
            S_OK
        }
        None => E_UNEXPECTED,
    }
}

pub(crate) unsafe fn create_handler(open: Open, max_probe: u64, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            query_handler as *const () as usize,
            com_add_ref::<Arc<Identity>> as *const () as usize,
            com_release::<Arc<Identity>> as *const () as usize,
            begin_stream as *const () as usize,
            end_stream as *const () as usize,
            cancel as *const () as usize,
            max_bytes as *const () as usize,
        ]
    });
    let owner = Arc::new(Identity {
        direct: Some((open, max_probe)),
    });
    out.write_unaligned(Resolver::new(vtable, owner).cast());
    S_OK
}
