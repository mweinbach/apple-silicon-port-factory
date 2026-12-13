//! In-process Protected Media Path (PMP) server and session factories for `mf.dll`.
//!
//! Interface contracts follow Microsoft Media Foundation SDK `mfidl.h`
//! (`MFCreatePMPServer`, `MFCreatePMPMediaSession`, `IMFPMPServer`,
//! `MF_PMP_SERVER_CONTEXT`, `MF_SESSION_SERVER_CONTEXT`) and Wine 12.0-rc2
//! `include/mfidl.idl` (`MFPMPSESSION_CREATION_FLAGS`).
//!
//! Only `MFPMPSESSION_IN_PROCESS` (clear-content local execution) is supported.
//! Out-of-process `mfpmp.exe` and Protected Process Light DRM requests honestly
//! return `E_NOTIMPL`.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::com::{
    com_add_ref, com_call_qi, com_call_slot, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, ComPtr, Guid,
};
use crate::misc::mfplat::{
    E_UNEXPECTED, IID_IMFAttributes, MF_E_ATTRIBUTENOTFOUND,
};
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_OK};

// MFPMPSESSION_CREATION_FLAGS (mfidl.idl)
pub(super) const MFPMPSESSION_UNPROTECTED_PROCESS: u32 = 0x1;
pub(super) const MFPMPSESSION_IN_PROCESS: u32 = 0x2;
const MFPMPSESSION_VALID_FLAGS: u32 = MFPMPSESSION_UNPROTECTED_PROCESS | MFPMPSESSION_IN_PROCESS;

// mfidl.h GUIDs
pub(super) const IID_IMFPMPServer: Guid = guid("994e23af-1cc2-493c-b9fa-46f1cb040fa4");
pub(super) const MF_PMP_SERVER_CONTEXT: Guid = guid("2f00c910-d2cf-4278-8b6a-d077fac3a25f");
pub(super) const MF_SESSION_SERVER_CONTEXT: Guid = guid("afe5b291-50fa-46e8-b9be-0c0c3ce4b3a5");

struct PmpServerInner {
    locks: AtomicU32,
}

type PmpServerObj = ComObj<PmpServerInner>;

unsafe extern "win64" fn pmp_server_qi(
    this: *mut PmpServerObj,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFPMPServer])
}

unsafe extern "win64" fn pmp_lock_process(this: *mut PmpServerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let locks = &PmpServerObj::inner(this).locks;
    if locks
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
        .is_err()
    {
        return E_UNEXPECTED;
    }
    S_OK
}

unsafe extern "win64" fn pmp_unlock_process(this: *mut PmpServerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let locks = &PmpServerObj::inner(this).locks;
    if locks
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
        .is_err()
    {
        return E_UNEXPECTED;
    }
    S_OK
}

unsafe extern "win64" fn pmp_create_object_by_clsid(
    this: *mut PmpServerObj,
    clsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (Some(clsid), Some(riid)) = (read_guid(clsid), read_guid(riid)) else {
        return E_INVALIDARG;
    };
    let clsid_bytes = clsid.to_bytes();
    let riid_bytes = riid.to_bytes();
    const CLSCTX_INPROC_SERVER: u32 = 1;
    crate::misc::ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        riid_bytes.as_ptr(),
        out,
    )
}

fn pmp_server_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            pmp_server_qi as *const () as usize,
            com_add_ref::<PmpServerInner> as *const () as usize,
            com_release::<PmpServerInner> as *const () as usize,
            pmp_lock_process as *const () as usize,
            pmp_unlock_process as *const () as usize,
            pmp_create_object_by_clsid as *const () as usize,
        ]
    })
}

fn create_local_pmp_server() -> *mut c_void {
    PmpServerObj::new(
        pmp_server_vtable(),
        PmpServerInner {
            locks: AtomicU32::new(0),
        },
    )
    .cast()
}

pub unsafe extern "win64" fn MFCreatePMPServer(
    dw_creation_flags: u32,
    pp_pmp_server: *mut *mut c_void,
) -> HRESULT {
    if pp_pmp_server.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_pmp_server);
    if (dw_creation_flags & !MFPMPSESSION_VALID_FLAGS) != 0 {
        return E_INVALIDARG;
    }
    if (dw_creation_flags & MFPMPSESSION_IN_PROCESS) == 0 {
        return E_NOTIMPL;
    }
    pp_pmp_server.write_unaligned(create_local_pmp_server());
    S_OK
}

pub unsafe extern "win64" fn MFCreatePMPMediaSession(
    dw_creation_flags: u32,
    p_configuration: *mut c_void,
    pp_media_session: *mut *mut c_void,
    pp_enabler_activate: *mut *mut c_void,
) -> HRESULT {
    if !pp_enabler_activate.is_null() {
        write_null_out(pp_enabler_activate);
    }
    if pp_media_session.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_media_session);
    if (dw_creation_flags & !MFPMPSESSION_VALID_FLAGS) != 0 {
        return E_INVALIDARG;
    }
    if (dw_creation_flags & MFPMPSESSION_IN_PROCESS) == 0 {
        return E_NOTIMPL;
    }

    let pmp_server = if !p_configuration.is_null() {
        let mut attrs_raw: *mut c_void = null_mut();
        if com_call_qi(p_configuration, &IID_IMFAttributes, &mut attrs_raw) < 0 {
            return E_INVALIDARG;
        }
        let Some(attrs) = ComPtr::from_raw(attrs_raw) else {
            return E_UNEXPECTED;
        };
        let mut srv_raw: *mut c_void = null_mut();
        // IMFAttributes::GetUnknown is slot 17.
        let hr = com_call_slot(
            attrs.as_ptr(),
            17,
            (&MF_SESSION_SERVER_CONTEXT as *const Guid) as u64,
            (&IID_IMFPMPServer as *const Guid) as u64,
            (&raw mut srv_raw) as u64,
        );
        if hr >= 0 {
            match ComPtr::from_raw(srv_raw) {
                Some(srv) => srv,
                None => return E_UNEXPECTED,
            }
        } else if hr == MF_E_ATTRIBUTENOTFOUND {
            ComPtr::from_raw(create_local_pmp_server()).expect("new IMFPMPServer is non-null")
        } else {
            return hr;
        }
    } else {
        ComPtr::from_raw(create_local_pmp_server()).expect("new IMFPMPServer is non-null")
    };

    super::session::create_media_session_with_pmp(
        p_configuration,
        Some(pmp_server),
        pp_media_session,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::mfplat::{IID_IMFGetService, MFCreateAttributes, MF_E_SHUTDOWN};
    use crate::types::E_NOINTERFACE;

    #[test]
    fn pmp_server_flags_locks_and_object_creation() {
        unsafe {
            assert_eq!(MFCreatePMPServer(MFPMPSESSION_IN_PROCESS, null_mut()), E_POINTER);

            let mut srv: *mut c_void = 1usize as *mut c_void;
            // Out-of-process / protected PMP requests honestly return E_NOTIMPL.
            assert_eq!(MFCreatePMPServer(0, &mut srv), E_NOTIMPL);
            assert!(srv.is_null());
            assert_eq!(
                MFCreatePMPServer(MFPMPSESSION_UNPROTECTED_PROCESS, &mut srv),
                E_NOTIMPL
            );
            assert_eq!(MFCreatePMPServer(0x80, &mut srv), E_INVALIDARG);

            // Unaligned output for in-process server.
            let mut raw = [0xBBu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(MFCreatePMPServer(MFPMPSESSION_IN_PROCESS, out), S_OK);
            assert_eq!((raw[0], raw[9]), (0xBB, 0xBB));
            let srv = out.read_unaligned();
            assert!(!srv.is_null());

            // Balanced LockProcess / UnlockProcess, rejecting underflow.
            assert_eq!(com_call_slot(srv, 4, 0, 0, 0), E_UNEXPECTED);
            assert_eq!(com_call_slot(srv, 3, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(srv, 3, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(srv, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(srv, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(srv, 4, 0, 0, 0), E_UNEXPECTED);

            // CreateObjectByCLSID activates an in-process COM class (CLSID_FilterGraph).
            let clsid_fg = guid("e436ebb3-524f-11ce-9f53-0020af0ba770");
            let iid_unk = crate::com::IID_IUnknown;
            let mut obj: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    srv,
                    5,
                    (&clsid_fg as *const Guid) as u64,
                    (&iid_unk as *const Guid) as u64,
                    (&raw mut obj) as u64,
                ),
                S_OK
            );
            assert!(!obj.is_null());
            com_call_release(obj);

            // Null / bad arguments on CreateObjectByCLSID.
            assert_eq!(com_call_slot(srv, 5, 0, (&iid_unk as *const Guid) as u64, 0), E_POINTER);
            assert_eq!(
                com_call_slot(srv, 5, 0, (&iid_unk as *const Guid) as u64, (&raw mut obj) as u64),
                E_INVALIDARG
            );
            assert_eq!(com_call_release(srv), 0);
        }
    }

    #[test]
    fn pmp_media_session_shares_server_context_and_honors_shutdown() {
        unsafe {
            let mut enabler: *mut c_void = 1usize as *mut c_void;
            let mut sess: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                MFCreatePMPMediaSession(0, null_mut(), &mut sess, &mut enabler),
                E_NOTIMPL
            );
            assert!(sess.is_null() && enabler.is_null());
            assert_eq!(
                MFCreatePMPMediaSession(MFPMPSESSION_IN_PROCESS, null_mut(), null_mut(), &mut enabler),
                E_POINTER
            );

            // Create an explicit shared IMFPMPServer and pass via MF_SESSION_SERVER_CONTEXT.
            let mut shared_srv: *mut c_void = null_mut();
            assert_eq!(MFCreatePMPServer(MFPMPSESSION_IN_PROCESS, &mut shared_srv), S_OK);
            let mut cfg: *mut c_void = null_mut();
            assert_eq!(MFCreateAttributes(&mut cfg, 1), S_OK);
            // IMFAttributes::SetUnknown is slot 27.
            assert_eq!(
                com_call_slot(
                    cfg,
                    27,
                    (&MF_SESSION_SERVER_CONTEXT as *const Guid) as u64,
                    shared_srv as u64,
                    0,
                ),
                S_OK
            );

            enabler = 1usize as *mut c_void;
            assert_eq!(
                MFCreatePMPMediaSession(MFPMPSESSION_IN_PROCESS, cfg, &mut sess, &mut enabler),
                S_OK
            );
            assert!(!sess.is_null() && enabler.is_null());

            // IMFGetService::GetService(MF_PMP_SERVER_CONTEXT, IID_IMFPMPServer) returns shared_srv.
            let mut gs: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sess, &IID_IMFGetService, &mut gs), S_OK);
            let mut got_srv: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    gs,
                    3,
                    (&MF_PMP_SERVER_CONTEXT as *const Guid) as u64,
                    (&IID_IMFPMPServer as *const Guid) as u64,
                    (&raw mut got_srv) as u64,
                ),
                S_OK
            );
            assert_eq!(got_srv, shared_srv);
            com_call_release(got_srv);

            // Wrong interface IID on MF_PMP_SERVER_CONTEXT returns E_NOINTERFACE.
            assert_eq!(
                com_call_slot(
                    gs,
                    3,
                    (&MF_PMP_SERVER_CONTEXT as *const Guid) as u64,
                    (&IID_IMFAttributes as *const Guid) as u64,
                    (&raw mut got_srv) as u64,
                ),
                E_NOINTERFACE
            );

            // Shutdown (slot 13) prevents subsequent GetService calls.
            assert_eq!(com_call_slot(sess, 13, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(
                    gs,
                    3,
                    (&MF_PMP_SERVER_CONTEXT as *const Guid) as u64,
                    (&IID_IMFPMPServer as *const Guid) as u64,
                    (&raw mut got_srv) as u64,
                ),
                MF_E_SHUTDOWN
            );

            com_call_release(gs);
            com_call_release(sess);
            com_call_release(cfg);
            assert_eq!(com_call_release(shared_srv), 0);
        }
    }
}
