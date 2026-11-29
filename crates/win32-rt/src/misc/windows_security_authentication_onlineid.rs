// Ported from Wine 11.23 dlls/windows.security.authentication.onlineid/ (LGPL-2.1-or-later)
//! `windows.security.authentication.onlineid.dll`: WinRT
//! `Windows.Security.Authentication.OnlineId` runtime.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, and `DllGetClassObject` for:
//! - `Windows.Security.Authentication.OnlineId.OnlineIdSystemAuthenticator`
//!   (`IOnlineIdSystemAuthenticatorStatics`, `IOnlineIdSystemAuthenticatorForUser`,
//!   `IOnlineIdSystemTicketResult`, `IOnlineIdSystemIdentity`, `IOnlineIdServiceTicket`)
//! - `Windows.Security.Authentication.OnlineId.OnlineIdServiceTicketRequest`
//!   (`IOnlineIdServiceTicketRequestFactory`, `IOnlineIdServiceTicketRequest`)

use crate::com::{
    com_call_add_ref, com_call_release, guid, name_iid, read_guid, register_vtable_once,
    write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    create_completed_async_obj, write_hstring_out, write_iids_out, write_trust_level,
    CLASS_E_CLASSNOTAVAILABLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.security.authentication.onlineid.idl)
// ---------------------------------------------------------------------------

pub const IID_IOnlineIdServiceTicket: Guid = guid("c95c547f-d781-4a94-acb8-c59874238c26");
pub const IID_IOnlineIdServiceTicketRequest: Guid = guid("297445d3-fb63-4135-8909-4e354c061466");
pub const IID_IOnlineIdServiceTicketRequestFactory: Guid =
    guid("bebb0a08-9e73-4077-9614-08614c0bc245");
pub const IID_IOnlineIdSystemAuthenticatorForUser: Guid =
    guid("5798befb-1de4-4186-a2e6-b563f86aaf44");
pub const IID_IOnlineIdSystemAuthenticatorStatics: Guid =
    guid("85047792-f634-41e3-96a4-5164e902c740");
pub const IID_IOnlineIdSystemIdentity: Guid = guid("743cd20d-b6ca-434d-8124-53ea12685307");
pub const IID_IOnlineIdSystemTicketResult: Guid = guid("db0a5ff8-b098-4acd-9d13-9e640652b5b6");
pub const IID_IAsyncOperation_OnlineIdSystemTicketResult: Guid =
    guid("162f5870-5a4a-503c-987f-a05a1312d8e4");

const CLASS_AUTHENTICATOR: &str =
    "Windows.Security.Authentication.OnlineId.OnlineIdSystemAuthenticator";
const CLASS_TICKET_REQUEST: &str =
    "Windows.Security.Authentication.OnlineId.OnlineIdServiceTicketRequest";

/// `Windows.Security.Authentication.OnlineId.OnlineIdSystemTicketStatus`
const TICKET_STATUS_ERROR: i32 = 1;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IOnlineIdServiceTicket, "IOnlineIdServiceTicket");
        name_iid(
            IID_IOnlineIdServiceTicketRequest,
            "IOnlineIdServiceTicketRequest",
        );
        name_iid(
            IID_IOnlineIdServiceTicketRequestFactory,
            "IOnlineIdServiceTicketRequestFactory",
        );
        name_iid(
            IID_IOnlineIdSystemAuthenticatorForUser,
            "IOnlineIdSystemAuthenticatorForUser",
        );
        name_iid(
            IID_IOnlineIdSystemAuthenticatorStatics,
            "IOnlineIdSystemAuthenticatorStatics",
        );
        name_iid(IID_IOnlineIdSystemIdentity, "IOnlineIdSystemIdentity");
        name_iid(
            IID_IOnlineIdSystemTicketResult,
            "IOnlineIdSystemTicketResult",
        );
    });
}

// ---------------------------------------------------------------------------
// OnlineIdServiceTicketRequest
// ---------------------------------------------------------------------------

#[repr(C)]
struct TicketRequestObj {
    vtbl: *const usize,
    ref_count: AtomicU32,
    service: String,
    policy: String,
}

unsafe extern "win64" fn treq_qi(
    this: *mut TicketRequestObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IOnlineIdServiceTicketRequest
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn treq_add_ref(this: *mut TicketRequestObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn treq_release(this: *mut TicketRequestObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}

unsafe extern "win64" fn treq_get_iids(
    _this: *mut TicketRequestObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IOnlineIdServiceTicketRequest], count_out, iids_out)
}

unsafe extern "win64" fn treq_get_rcn(_this: *mut TicketRequestObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_TICKET_REQUEST, out)
}

unsafe extern "win64" fn treq_get_trust(_this: *mut TicketRequestObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn treq_get_service(this: *mut TicketRequestObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).service, out)
}

unsafe extern "win64" fn treq_get_policy(this: *mut TicketRequestObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).policy, out)
}

fn ticket_request_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            treq_qi as *const () as usize,
            treq_add_ref as *const () as usize,
            treq_release as *const () as usize,
            treq_get_iids as *const () as usize,
            treq_get_rcn as *const () as usize,
            treq_get_trust as *const () as usize,
            treq_get_service as *const () as usize,
            treq_get_policy as *const () as usize,
        ]
    })
}

fn create_ticket_request(service: String, policy: String) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(TicketRequestObj {
        vtbl: ticket_request_vtbl(),
        ref_count: AtomicU32::new(1),
        service,
        policy,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// OnlineIdSystemTicketResult
// ---------------------------------------------------------------------------

#[repr(C)]
struct TicketResultObj {
    vtbl: *const usize,
    ref_count: AtomicU32,
    status: i32,
    extended_error: HRESULT,
}

unsafe extern "win64" fn tres_qi(
    this: *mut TicketResultObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IOnlineIdSystemTicketResult
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn tres_add_ref(this: *mut TicketResultObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn tres_release(this: *mut TicketResultObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}

unsafe extern "win64" fn tres_get_iids(
    _this: *mut TicketResultObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IOnlineIdSystemTicketResult], count_out, iids_out)
}

unsafe extern "win64" fn tres_get_rcn(_this: *mut TicketResultObj, out: *mut usize) -> HRESULT {
    write_hstring_out(
        "Windows.Security.Authentication.OnlineId.OnlineIdSystemTicketResult",
        out,
    )
}

unsafe extern "win64" fn tres_get_trust(_this: *mut TicketResultObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn tres_get_identity(
    _this: *mut TicketResultObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    S_OK
}

unsafe extern "win64" fn tres_get_status(this: *mut TicketResultObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).status);
    S_OK
}

unsafe extern "win64" fn tres_get_extended_error(
    this: *mut TicketResultObj,
    out: *mut HRESULT,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).extended_error);
    S_OK
}

fn ticket_result_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tres_qi as *const () as usize,
            tres_add_ref as *const () as usize,
            tres_release as *const () as usize,
            tres_get_iids as *const () as usize,
            tres_get_rcn as *const () as usize,
            tres_get_trust as *const () as usize,
            tres_get_identity as *const () as usize,
            tres_get_status as *const () as usize,
            tres_get_extended_error as *const () as usize,
        ]
    })
}

fn create_ticket_result_error(extended_error: HRESULT) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(TicketResultObj {
        vtbl: ticket_result_vtbl(),
        ref_count: AtomicU32::new(1),
        status: TICKET_STATUS_ERROR,
        extended_error,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// OnlineIdSystemAuthenticatorForUser
// ---------------------------------------------------------------------------

struct AuthenticatorState {
    application_id: Guid,
    user: usize, // *mut c_void (IUser*), AddRef'd
}

#[repr(C)]
struct AuthenticatorObj {
    vtbl: *const usize,
    ref_count: AtomicU32,
    state: Mutex<AuthenticatorState>,
}

unsafe extern "win64" fn auth_qi(
    this: *mut AuthenticatorObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IOnlineIdSystemAuthenticatorForUser
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn auth_add_ref(this: *mut AuthenticatorObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn auth_release(this: *mut AuthenticatorObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let user_ptr = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let p = st.user;
            st.user = 0;
            p
        };
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        if user_ptr != 0 {
            com_call_release(user_ptr as *mut c_void);
        }
    }
    prev - 1
}

unsafe extern "win64" fn auth_get_iids(
    _this: *mut AuthenticatorObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[IID_IOnlineIdSystemAuthenticatorForUser],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn auth_get_rcn(_this: *mut AuthenticatorObj, out: *mut usize) -> HRESULT {
    write_hstring_out(
        "Windows.Security.Authentication.OnlineId.OnlineIdSystemAuthenticatorForUser",
        out,
    )
}

unsafe extern "win64" fn auth_get_trust(_this: *mut AuthenticatorObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn auth_get_ticket_async(
    _this: *mut AuthenticatorObj,
    request: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    if request.is_null() {
        return E_INVALIDARG;
    }
    // No Microsoft Online ID service is available locally; complete with an honest Error result.
    let result = create_ticket_result_error(E_FAIL);
    let op = create_completed_async_obj(
        IID_IAsyncOperation_OnlineIdSystemTicketResult,
        "Windows.Foundation.IAsyncOperation`1<Windows.Security.Authentication.OnlineId.OnlineIdSystemTicketResult>",
        result,
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}

// Win64 ABI passes 16-byte GUID by hidden pointer.
unsafe extern "win64" fn auth_put_application_id(
    this: *mut AuthenticatorObj,
    value: *const Guid,
) -> HRESULT {
    let Some(g) = read_guid(value) else {
        return E_INVALIDARG;
    };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.application_id = g;
    S_OK
}

unsafe extern "win64" fn auth_get_application_id(
    this: *mut AuthenticatorObj,
    out: *mut Guid,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let g = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .application_id;
    std::ptr::write_unaligned(out, g);
    S_OK
}

unsafe extern "win64" fn auth_get_user(
    this: *mut AuthenticatorObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let user_ptr = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user as *mut c_void;
    if !user_ptr.is_null() {
        com_call_add_ref(user_ptr);
    }
    std::ptr::write_unaligned(out, user_ptr);
    S_OK
}

fn authenticator_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            auth_qi as *const () as usize,
            auth_add_ref as *const () as usize,
            auth_release as *const () as usize,
            auth_get_iids as *const () as usize,
            auth_get_rcn as *const () as usize,
            auth_get_trust as *const () as usize,
            auth_get_ticket_async as *const () as usize,
            auth_put_application_id as *const () as usize,
            auth_get_application_id as *const () as usize,
            auth_get_user as *const () as usize,
        ]
    })
}

unsafe fn create_authenticator_for_user(user: *mut c_void) -> *mut c_void {
    if !user.is_null() {
        com_call_add_ref(user);
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(AuthenticatorObj {
        vtbl: authenticator_vtbl(),
        ref_count: AtomicU32::new(1),
        state: Mutex::new(AuthenticatorState {
            application_id: Guid::ZERO,
            user: user as usize,
        }),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Activation Factory: OnlineIdSystemAuthenticator
// ---------------------------------------------------------------------------

#[repr(C)]
struct AuthenticatorFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    ref_count: AtomicU32,
}

impl AuthenticatorFactoryObj {
    #[inline]
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn afac_qi(
    this: *mut AuthenticatorFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IOnlineIdSystemAuthenticatorStatics {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, &mut (*this).vtbl_statics as *mut _ as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn afac_add_ref(this: *mut AuthenticatorFactoryObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn afac_release(this: *mut AuthenticatorFactoryObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}

unsafe extern "win64" fn afac_get_iids(
    _this: *mut AuthenticatorFactoryObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_IOnlineIdSystemAuthenticatorStatics,
        ],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn afac_get_rcn(
    _this: *mut AuthenticatorFactoryObj,
    out: *mut usize,
) -> HRESULT {
    write_hstring_out(CLASS_AUTHENTICATOR, out)
}

unsafe extern "win64" fn afac_get_trust(
    _this: *mut AuthenticatorFactoryObj,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn afac_activate(
    _this: *mut AuthenticatorFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn astat_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    afac_qi(AuthenticatorFactoryObj::from_statics(p), riid, ppv)
}

unsafe extern "win64" fn astat_add_ref(p: *mut c_void) -> u32 {
    afac_add_ref(AuthenticatorFactoryObj::from_statics(p))
}

unsafe extern "win64" fn astat_release(p: *mut c_void) -> u32 {
    afac_release(AuthenticatorFactoryObj::from_statics(p))
}

unsafe extern "win64" fn astat_get_iids(
    p: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    afac_get_iids(AuthenticatorFactoryObj::from_statics(p), c, i)
}

unsafe extern "win64" fn astat_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    afac_get_rcn(AuthenticatorFactoryObj::from_statics(p), out)
}

unsafe extern "win64" fn astat_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    afac_get_trust(AuthenticatorFactoryObj::from_statics(p), out)
}

unsafe extern "win64" fn astat_get_default(
    _p: *mut c_void,
    value_out: *mut *mut c_void,
) -> HRESULT {
    if value_out.is_null() {
        return E_POINTER;
    }
    let auth = create_authenticator_for_user(std::ptr::null_mut());
    std::ptr::write_unaligned(value_out, auth);
    S_OK
}

unsafe extern "win64" fn astat_get_for_user(
    _p: *mut c_void,
    user: *mut c_void,
    value_out: *mut *mut c_void,
) -> HRESULT {
    if value_out.is_null() {
        return E_POINTER;
    }
    write_null_out(value_out);
    if user.is_null() {
        return E_INVALIDARG;
    }
    let auth = create_authenticator_for_user(user);
    std::ptr::write_unaligned(value_out, auth);
    S_OK
}

fn authenticator_factory_vtbls() -> (*const usize, *const usize) {
    static VTBL_F: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_S: OnceLock<[usize; 8]> = OnceLock::new();
    let f = register_vtable_once(&VTBL_F, || {
        [
            afac_qi as *const () as usize,
            afac_add_ref as *const () as usize,
            afac_release as *const () as usize,
            afac_get_iids as *const () as usize,
            afac_get_rcn as *const () as usize,
            afac_get_trust as *const () as usize,
            afac_activate as *const () as usize,
        ]
    });
    let s = register_vtable_once(&VTBL_S, || {
        [
            astat_qi as *const () as usize,
            astat_add_ref as *const () as usize,
            astat_release as *const () as usize,
            astat_get_iids as *const () as usize,
            astat_get_rcn as *const () as usize,
            astat_get_trust as *const () as usize,
            astat_get_default as *const () as usize,
            astat_get_for_user as *const () as usize,
        ]
    });
    (f, s)
}

fn create_authenticator_factory() -> *mut c_void {
    let (vf, vs) = authenticator_factory_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(AuthenticatorFactoryObj {
        vtbl_factory: vf,
        vtbl_statics: vs,
        ref_count: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Activation Factory: OnlineIdServiceTicketRequest
// ---------------------------------------------------------------------------

#[repr(C)]
struct TicketRequestFactoryObj {
    vtbl_factory: *const usize,
    vtbl_req_factory: *const usize,
    ref_count: AtomicU32,
}

impl TicketRequestFactoryObj {
    #[inline]
    unsafe fn from_req_factory(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
}

unsafe extern "win64" fn trfac_qi(
    this: *mut TicketRequestFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IOnlineIdServiceTicketRequestFactory {
        (*this).ref_count.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, &mut (*this).vtbl_req_factory as *mut _ as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn trfac_add_ref(this: *mut TicketRequestFactoryObj) -> u32 {
    (*this).ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn trfac_release(this: *mut TicketRequestFactoryObj) -> u32 {
    let prev = (*this).ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this));
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    prev - 1
}

unsafe extern "win64" fn trfac_get_iids(
    _this: *mut TicketRequestFactoryObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_IOnlineIdServiceTicketRequestFactory,
        ],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn trfac_get_rcn(
    _this: *mut TicketRequestFactoryObj,
    out: *mut usize,
) -> HRESULT {
    write_hstring_out(CLASS_TICKET_REQUEST, out)
}

unsafe extern "win64" fn trfac_get_trust(
    _this: *mut TicketRequestFactoryObj,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn trfac_activate(
    _this: *mut TicketRequestFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn trrf_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    trfac_qi(TicketRequestFactoryObj::from_req_factory(p), riid, ppv)
}

unsafe extern "win64" fn trrf_add_ref(p: *mut c_void) -> u32 {
    trfac_add_ref(TicketRequestFactoryObj::from_req_factory(p))
}

unsafe extern "win64" fn trrf_release(p: *mut c_void) -> u32 {
    trfac_release(TicketRequestFactoryObj::from_req_factory(p))
}

unsafe extern "win64" fn trrf_get_iids(
    p: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    trfac_get_iids(TicketRequestFactoryObj::from_req_factory(p), c, i)
}

unsafe extern "win64" fn trrf_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    trfac_get_rcn(TicketRequestFactoryObj::from_req_factory(p), out)
}

unsafe extern "win64" fn trrf_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    trfac_get_trust(TicketRequestFactoryObj::from_req_factory(p), out)
}

unsafe extern "win64" fn trrf_create_request(
    _p: *mut c_void,
    service: usize,
    policy: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let svc = hstring_to_rust(service);
    if svc.is_empty() {
        return E_INVALIDARG;
    }
    let pol = hstring_to_rust(policy);
    std::ptr::write_unaligned(out, create_ticket_request(svc, pol));
    S_OK
}

unsafe extern "win64" fn trrf_create_request_advanced(
    _p: *mut c_void,
    service: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let svc = hstring_to_rust(service);
    if svc.is_empty() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, create_ticket_request(svc, String::new()));
    S_OK
}

fn ticket_request_factory_vtbls() -> (*const usize, *const usize) {
    static VTBL_F: OnceLock<[usize; 7]> = OnceLock::new();
    static VTBL_RF: OnceLock<[usize; 8]> = OnceLock::new();
    let f = register_vtable_once(&VTBL_F, || {
        [
            trfac_qi as *const () as usize,
            trfac_add_ref as *const () as usize,
            trfac_release as *const () as usize,
            trfac_get_iids as *const () as usize,
            trfac_get_rcn as *const () as usize,
            trfac_get_trust as *const () as usize,
            trfac_activate as *const () as usize,
        ]
    });
    let rf = register_vtable_once(&VTBL_RF, || {
        [
            trrf_qi as *const () as usize,
            trrf_add_ref as *const () as usize,
            trrf_release as *const () as usize,
            trrf_get_iids as *const () as usize,
            trrf_get_rcn as *const () as usize,
            trrf_get_trust as *const () as usize,
            trrf_create_request as *const () as usize,
            trrf_create_request_advanced as *const () as usize,
        ]
    });
    (f, rf)
}

fn create_ticket_request_factory() -> *mut c_void {
    let (vf, vrf) = ticket_request_factory_vtbls();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(TicketRequestFactoryObj {
        vtbl_factory: vf,
        vtbl_req_factory: vrf,
        ref_count: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Internal lookup + DLL Exports
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    let factory = match class_name {
        CLASS_AUTHENTICATOR => create_authenticator_factory(),
        CLASS_TICKET_REQUEST => create_ticket_request_factory(),
        _ => return None,
    };
    let qi_fn: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(std::ptr::read_unaligned(
            std::ptr::read_unaligned(factory as *const *const usize),
        ));
    let hr = qi_fn(factory, iid, out);
    com_call_release(factory);
    Some(hr)
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory_out: *mut *mut c_void,
) -> HRESULT {
    if factory_out.is_null() {
        return E_POINTER;
    }
    write_null_out(factory_out);
    if activatable_class_id == 0 {
        return E_INVALIDARG;
    }
    let class_name = hstring_to_rust(activatable_class_id);
    match try_get_activation_factory(&class_name, &IID_IActivationFactory, factory_out) {
        Some(hr) => hr,
        None => CLASS_E_CLASSNOTAVAILABLE,
    }
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

// ---------------------------------------------------------------------------
// Tests (kept at bottom of file for build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};
    use crate::misc::windows_devices_enumeration::rt::{ASYNC_STATUS_COMPLETED, IID_IAsyncInfo};

    unsafe fn vtbl_slot(obj: *mut c_void, idx: usize) -> usize {
        let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
        std::ptr::read_unaligned(vtbl.add(idx))
    }

    #[test]
    fn authenticator_default_appid_and_ticket_async() {
        unsafe {
            let cls = rust_to_hstring(CLASS_AUTHENTICATOR).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            assert!(!factory.is_null());
            WindowsDeleteString(cls);

            let qi: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(factory, 0));
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                qi(factory, &IID_IOnlineIdSystemAuthenticatorStatics, &mut statics),
                S_OK
            );
            com_call_release(factory);

            let get_default: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(statics, 6));
            let mut auth: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_default(statics, &mut auth), S_OK);
            assert!(!auth.is_null());
            com_call_release(statics);

            // ApplicationId put/get round-trip (16-byte GUID passed by pointer on Win64)
            let app_id = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let put_app_id: unsafe extern "win64" fn(*mut c_void, *const Guid) -> HRESULT =
                std::mem::transmute(vtbl_slot(auth, 7));
            let get_app_id: unsafe extern "win64" fn(*mut c_void, *mut Guid) -> HRESULT =
                std::mem::transmute(vtbl_slot(auth, 8));
            assert_eq!(put_app_id(auth, &app_id), S_OK);
            let mut read_back = Guid::ZERO;
            assert_eq!(get_app_id(auth, &mut read_back), S_OK);
            assert_eq!(read_back, app_id);

            // Create a ticket request
            let req_cls = rust_to_hstring(CLASS_TICKET_REQUEST).unwrap();
            let mut req_fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(req_cls, &mut req_fac), S_OK);
            WindowsDeleteString(req_cls);

            let rqi: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(req_fac, 0));
            let mut rstat: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                rqi(req_fac, &IID_IOnlineIdServiceTicketRequestFactory, &mut rstat),
                S_OK
            );
            com_call_release(req_fac);

            let create_req: unsafe extern "win64" fn(
                *mut c_void,
                usize,
                usize,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(rstat, 6));
            let svc = rust_to_hstring("xboxlive.com").unwrap();
            let pol = rust_to_hstring("MBI_SSL").unwrap();
            let mut req: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_req(rstat, svc, pol, &mut req), S_OK);
            WindowsDeleteString(svc);
            WindowsDeleteString(pol);
            com_call_release(rstat);

            let get_svc: unsafe extern "win64" fn(*mut c_void, *mut usize) -> HRESULT =
                std::mem::transmute(vtbl_slot(req, 6));
            let get_pol: unsafe extern "win64" fn(*mut c_void, *mut usize) -> HRESULT =
                std::mem::transmute(vtbl_slot(req, 7));
            let mut h_svc = 0usize;
            let mut h_pol = 0usize;
            assert_eq!(get_svc(req, &mut h_svc), S_OK);
            assert_eq!(get_pol(req, &mut h_pol), S_OK);
            assert_eq!(hstring_to_rust(h_svc), "xboxlive.com");
            assert_eq!(hstring_to_rust(h_pol), "MBI_SSL");
            WindowsDeleteString(h_svc);
            WindowsDeleteString(h_pol);

            // GetTicketAsync returns completed async op with honest Error status
            let get_ticket_async: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(auth, 6));
            let mut op: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_ticket_async(auth, req, &mut op), S_OK);
            assert!(!op.is_null());

            let op_qi: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(op, 0));
            let mut info: *mut c_void = std::ptr::null_mut();
            assert_eq!(op_qi(op, &IID_IAsyncInfo, &mut info), S_OK);
            let get_status: unsafe extern "win64" fn(*mut c_void, *mut i32) -> HRESULT =
                std::mem::transmute(vtbl_slot(info, 7));
            let mut status = -1i32;
            assert_eq!(get_status(info, &mut status), S_OK);
            assert_eq!(status, ASYNC_STATUS_COMPLETED);
            com_call_release(info);

            let get_results: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(op, 8));
            let mut result: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_results(op, &mut result), S_OK);
            assert!(!result.is_null());

            let get_id: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(result, 6));
            let get_tstatus: unsafe extern "win64" fn(*mut c_void, *mut i32) -> HRESULT =
                std::mem::transmute(vtbl_slot(result, 7));
            let get_err: unsafe extern "win64" fn(*mut c_void, *mut HRESULT) -> HRESULT =
                std::mem::transmute(vtbl_slot(result, 8));
            let mut ident: *mut c_void = 0x1234 as *mut c_void;
            let mut tstatus = -1i32;
            let mut err: HRESULT = 0;
            assert_eq!(get_id(result, &mut ident), S_OK);
            assert!(ident.is_null());
            assert_eq!(get_tstatus(result, &mut tstatus), S_OK);
            assert_eq!(tstatus, TICKET_STATUS_ERROR);
            assert_eq!(get_err(result, &mut err), S_OK);
            assert_eq!(err, E_FAIL);

            com_call_release(result);
            com_call_release(op);
            com_call_release(req);
            com_call_release(auth);
        }
    }

    #[test]
    fn unknown_class_and_dll_exports() {
        unsafe {
            let bad = rust_to_hstring("Windows.Security.Authentication.OnlineId.Bogus").unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetActivationFactory(bad, &mut fac),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(fac.is_null());
            WindowsDeleteString(bad);

            let mut cls_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&IID_IUnknown, &IID_IUnknown, &mut cls_obj),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(DllCanUnloadNow() == S_OK || DllCanUnloadNow() == S_FALSE);
        }
    }
}
