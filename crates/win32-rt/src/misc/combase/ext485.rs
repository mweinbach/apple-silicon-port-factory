//! Verified guest-local retail Windows 10/11 x64 `combase.dll` NDR extension
//! table initialization, Classic STA modal-loop channel send/receive, and
//! apartment-threaded DLL host class-object creation.
//!
//! # Static binary & PDB evidence
//! Verified statically via `llvm-objdump -d` and MSF `S_PUB32` public symbols
//! from official retail AMD64 Microsoft PE + matching public PDB builds:
//! - Retail x64 `combase.dll` `10.0.22621.317`
//!   (SHA-256 `8114983b37d555c35466a528285ba610aa87bb336a3ac90f925e1a73c893f75e`,
//!    matching `combase.pdb` GUID `3E27B0DC43CA2CFFB5D5D62BD22CDCA5` age `1`),
//!   corroborated with `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`),
//!   `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`),
//!   retail `rpcrt4.dll` + matching `rpcrt4.pdb` (`NdrpLoadNdrOleExtension`
//!   RVA `0x6c5cc`), and retail `ole32.dll` delay-load callers (`0x259a7`,
//!   `0x6fb23`, `0x770a5`):
//!   - `NdrOleInitializeExtension`:
//!     - `10.0.10240.16384` ord `82` RVA `0xbb560` (`ext` 24 slots @ `0x1cc480`,
//!       `fwd` 40 slots @ `0x1cc340`).
//!     - `10.0.22621.317` ord `82` RVA `0x5e110` (`?NdrOleInitializeExtension@@YAJPEAPEBU_NDROLE_EXTENSION_ROUTINES_TABLE@@PEAPEBU_NDR_FWD_ROUTINES@@@Z`,
//!       `ext` 31 slots @ `0x27d800`, `fwd` 40 slots @ `0x27d900`).
//!     - `10.0.26100.863` ord `82` RVA `0x14dc40` (`ext` 31 slots @ `0x285870`,
//!       `fwd` 40 slots @ `0x285970`).
//!     - Calls `NdrLoadOleRoutines` (`0x5e164`), publishes read-only
//!       `_NDROLE_EXTENSION_ROUTINES_TABLE` (31 function pointers, `0xf8` bytes)
//!       into `*ppExtensionTable` and `_NDR_FWD_ROUTINES` (40 function pointers,
//!       `0x140` bytes) into `*ppFwdRoutines`, and returns `S_OK`.
//!   - `InternalCMLSendReceive`:
//!     - `10.0.10240.16384` ord `383` RVA `0x164c90` ->
//!       `CCliModalLoop::CCliModalLoop(0, dwMsgQInputFlag, 0, 0)` (`0x56dd0`) +
//!       retry loop over `CCliModalLoop::SendReceive(pMsg, pulStatus, pChnl)`
//!       (`0x164aac`) while `hr == RPC_E_SERVERCALL_RETRYLATER` (`0x8001010a`),
//!       invoking `IInternalChannelBuffer::SendReceive2` at vtable slot `16`
//!       (`+0x80`).
//!     - Identical retry engine in `10.0.22621.317` `InternalCMLSendReceive2`
//!       (`0x1d6cd0` -> `CCliModalLoop::SendReceiveWithRetry` `0x1d6b04`,
//!       `IsRetryResult` `0x21604`, `CCliModalLoop::HandleRejectedCall`
//!       `0x1d6200`, `CCliModalLoop::WaitBeforeRetry` `0x1d6ba0`,
//!       `CSyncClientCall::SendReceive2` vtable `0x284f18 + 0x80 = 0x88380`).
//!       (`InternalCMLSendReceive` itself was retired to `CO_E_NOT_SUPPORTED` in
//!       `22621` ord `471` `0x1b1cf0` and `26100` ord `472` `0x192140` when
//!       superseded by `InternalCMLSendReceive2`.)
//!   - `InternalDoATClassCreate`:
//!     - `10.0.10240.16384` ord `399` RVA `0x152db0`.
//!     - `10.0.22621.317` ord `489` RVA `0x1026b0` ->
//!       `CDllHost::GetApartmentActivators` (`0x9b168`) +
//!       `CDllHost::GetClassObject(DllHostSmuggledType::2, (u64)pfn, rclsid, riid, ppv)`
//!       (`0x102724`) -> `CDllHost::GetHostProxy` (`0x102814`, `InitChannelIfNecessary`
//!       `0xf3840`, `CO_E_DLLNOTFOUND` `0x800401f8` at `0x1af992` if uninitialized) ->
//!       `CDllHost::DllGetClassObject` (`0x102f40`) on `gATHost`'s dedicated STA
//!       worker thread (`CDllHost::WorkerThread` `0x581ec` / `STAWorkerLoop` `0x587f8`).
//!     - `10.0.26100.863` ord `490` RVA `0x1921c0`.
//!     - Live retail caller: `ole32.dll` RVA `0x259a7`
//!       (`api-ms-win-core-com-private-l1-1-0.dll!InternalDoATClassCreate`).
//!
//! The extension tables expose the local NDR32 runtime. Unsupported wire
//! formats raise an RPC error rather than emitting an approximate packet.

use super::com52::{NdrExtStubInitialize, NdrOleDllGetClassObject};
use super::ctx171::DcomChannelSetHResult;
use super::interface::{
    validate_function, CoGetInterfaceAndReleaseStream, CoMarshalInterThreadInterfaceInStream,
    InputWatch, MethodWatch,
};
use super::{
    current_apartment_id, ApartmentId, CoInitializeEx, COINIT_APARTMENTTHREADED,
    CO_E_NOTINITIALIZED, E_UNEXPECTED,
};
use crate::com::private::PrivateComTable;
use crate::com::{guid, Guid, IID_IAgileObject, IID_IClassFactory, IID_IMarshal, IID_IUnknown};
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::threads::GetCurrentThreadId;
use crate::misc::oleaut32::marshal::check;
use crate::misc::rpcrt4;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, S_FALSE, S_OK, TRUE,
};
use crate::user32::message::{
    DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, PostQuitMessage, TranslateMessage,
    PM_REMOVE, QS_ALLINPUT,
};
use crate::user32::{wm, MSG};
use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

// ---------------------------------------------------------------------------
// Constants & verified retail GUIDs (combase.dll 10.0.22621.317 .rdata)
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CO_E_DLLNOTFOUND: HRESULT = 0x8004_01F8u32 as i32;
const RPC_E_CALL_REJECTED: HRESULT = 0x8001_0001u32 as i32;
const RPC_E_SERVERCALL_RETRYLATER: HRESULT = 0x8001_010Au32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010Eu32 as i32;
const RPC_E_RETRY_ALT: HRESULT = 0x8001_FFFDu32 as i32;
const RPC_E_UNEXPECTED: HRESULT = 0x8001_FFFFu32 as i32;

const RPC_X_BAD_STUB_DATA: i32 = 1783;
const MSHCTX_INPROC: u32 = 3;
const MSHLFLAGS_NORMAL: u32 = 0;

const SERVERCALL_REJECTED: u32 = 1;
const SERVERCALL_RETRYLATER: u32 = 2;

const MAX_LIVE_TYPE_FACTORIES: usize = 256;
const MAX_LIVE_AT_PROXIES: usize = 256;
const MAX_PENDING_AT_REQUESTS: usize = 64;
const MAX_CML_DEPTH: u32 = 16;
const MAX_CML_RETRIES: u32 = 32;
const MAX_AUTO_RETRIES: u32 = 4;
const MAX_SINGLE_RETRY_WAIT_MS: u32 = 250;

const RPCOLEMESSAGE_SIZE: usize = 80;
const STUB_MESSAGE_CHANNEL_OFFSET: usize = 0xE0;

const STUB_SERVER_OFFSET: usize = 0x10;
const STUB_HEADER_SIZE: usize = 0x20;
const STUB_EXT_HEADER_OFFSET: usize = 0x38;

const IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT: usize = 16; // +0x80
const IMESSAGE_FILTER_RETRY_REJECTED_SLOT: usize = 4; // +0x20
const IRPC_CHANNEL2_GET_PROTOCOL_VERSION_SLOT: usize = 8; // +0x40
const IMARSHAL_GET_UNMARSHAL_CLASS_SLOT: usize = 3; // +0x18
const ICLASS_FACTORY_CREATE_INSTANCE_SLOT: usize = 3; // +0x18
const ICLASS_FACTORY_LOCK_SERVER_SLOT: usize = 4; // +0x20

// Verified against retail combase.dll 10.0.22621.317 .rdata.
const CLSID_TYPE_FACTORY: Guid = guid("b5866878-bd99-11d0-b04b-00c04fd91550");
const CLSID_INPROC_FREE_MARSHALER: Guid = guid("0000033a-0000-0000-c000-000000000046");
const IID_ITYPE_FACTORY: Guid = guid("0000002e-0000-0000-c000-000000000046");
const IID_IRPC_CHANNEL_BUFFER2: Guid = guid("594f31d0-7f19-11d0-b194-00a0c90dc8bf");
const IID_ICHANNEL_PROTOCOL_BEHAVIOR: Guid = guid("3165ed86-3609-40ee-a212-a3f52ff1b541");
const IID_IPRIV_STUB_BUFFER: Guid = guid("3e0ac23f-eff6-41f3-b44b-fbfa4544265f");

// ---------------------------------------------------------------------------
// Checked unaligned guest memory helpers
// ---------------------------------------------------------------------------

unsafe fn read_guest<T: Copy>(ptr: *const u8) -> Result<T, HRESULT> {
    check(ptr, size_of::<T>(), false).map_err(|_| E_POINTER)?;
    Ok(ptr.cast::<T>().read_unaligned())
}

unsafe fn clear_out_ptr(out: *mut *mut c_void) -> Result<(), HRESULT> {
    output(out)?
        .publish(None, || out.write_unaligned(null_mut()))
        .then_some(())
        .ok_or(E_POINTER)
}

unsafe fn read_guid_checked(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    check(ptr.cast::<u8>(), size_of::<Guid>(), false).map_err(|_| E_POINTER)?;
    Ok(ptr.read_unaligned())
}

fn writable(addr: usize, len: usize) -> bool {
    check(addr as *const u8, len, true).is_ok()
        && !LIVE_TYPE_FACTORIES.overlaps_any(addr, len)
        && !host::overlaps_proxy(addr, len)
}

unsafe fn output<T>(ptr: *mut T) -> Result<OutputSpan, HRESULT> {
    OutputSpan::capture(ptr as usize, size_of::<T>(), writable).ok_or(E_POINTER)
}

unsafe fn publish_pair<A: Copy, B: Copy>(a: *mut A, x: A, b: *mut B, y: B) -> HRESULT {
    if (a as usize) < (b as usize).saturating_add(size_of::<B>())
        && (b as usize) < (a as usize).saturating_add(size_of::<A>())
    {
        return E_INVALIDARG;
    }
    let (Ok(first), Ok(second)) = (output(a), output(b)) else {
        return E_POINTER;
    };
    if first.publish(Some(&second), || {
        a.write_unaligned(x);
        b.write_unaligned(y);
    }) {
        S_OK
    } else {
        E_POINTER
    }
}

// Retail CStdStubBuffer has an explicit header pointer at +0x38. A
// short rpcproxy.h stub does not establish that layout.
unsafe fn server_info(stub: *mut c_void) -> Result<usize, HRESULT> {
    check(stub.cast(), STUB_EXT_HEADER_OFFSET + 8, false).map_err(|_| E_POINTER)?;
    let header = read_guest::<usize>(stub.cast::<u8>().add(STUB_EXT_HEADER_OFFSET))?;
    // Only support the inline CInterfaceStubVtbl layout. The cached header
    // must belong to this vtable, not a stale or unrelated descriptor.
    if header.checked_add(STUB_HEADER_SIZE) != Some(read_guest::<usize>(stub.cast())?) {
        return Err(E_POINTER);
    }
    let header = header as *const u8;
    check(header, STUB_HEADER_SIZE, false).map_err(|_| E_POINTER)?;
    read_guest(header.add(8))
}

// CTypeFactory::QueryInterface (22621 0x238f70) returns IUnknown and
// ITypeFactory at +0, IClassFactory at +8, with one reference count.
static LIVE_TYPE_FACTORIES: LazyLock<PrivateComTable<(), 2>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_TYPE_FACTORIES));

fn type_factory_vtbl() -> *const usize {
    static VTBL: [crate::Ptr; 4] = [
        crate::Ptr(tf_qi as *const ()),                    // 0
        crate::Ptr(tf_add_ref as *const ()),               // 1
        crate::Ptr(tf_release as *const ()),               // 2
        crate::Ptr(tf_create_from_type_info as *const ()), // 3
    ];
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| crate::com::register_static_ptr_slice(&VTBL));
    VTBL.as_ptr().cast::<usize>()
}

fn type_factory_cf_vtbl() -> *const usize {
    static VTBL: [crate::Ptr; 5] = [
        crate::Ptr(tf_cf_qi as *const ()),              // 0
        crate::Ptr(tf_cf_add_ref as *const ()),         // 1
        crate::Ptr(tf_cf_release as *const ()),         // 2
        crate::Ptr(tf_cf_create_instance as *const ()), // 3
        crate::Ptr(tf_cf_lock_server as *const ()),     // 4
    ];
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| crate::com::register_static_ptr_slice(&VTBL));
    VTBL.as_ptr().cast::<usize>()
}

fn type_factory_base_from_cf(this: *mut c_void) -> Option<usize> {
    (this as usize).checked_sub(size_of::<usize>())
}

unsafe fn tf_qi_common(base: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let iid = read_guid_checked(riid);
    let Ok(out) = output(ppv) else {
        return E_POINTER;
    };
    let base = base as *mut c_void;
    let Some(state) = LIVE_TYPE_FACTORIES.pin(base) else {
        return E_INVALIDARG;
    };
    let ptr = match iid {
        Ok(iid) if iid == IID_IUnknown || iid == IID_ITYPE_FACTORY => base,
        Ok(iid) if iid == IID_IClassFactory => base.byte_add(8),
        other => {
            if !out.publish(None, || ppv.write_unaligned(null_mut())) {
                return E_POINTER;
            }
            return other.err().unwrap_or(E_NOINTERFACE);
        }
    };
    if LIVE_TYPE_FACTORIES.add_ref_pinned(base, &state) == 0 {
        return E_INVALIDARG;
    }
    if !out.publish(None, || ppv.write_unaligned(ptr)) {
        LIVE_TYPE_FACTORIES.release_pinned(base, &state);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn tf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    tf_qi_common(this as usize, riid, ppv)
}

unsafe extern "win64" fn tf_add_ref(this: *mut c_void) -> u32 {
    LIVE_TYPE_FACTORIES.add_ref(this)
}

unsafe extern "win64" fn tf_release(this: *mut c_void) -> u32 {
    LIVE_TYPE_FACTORIES.release(this).0
}

/// `ITypeFactory::CreateFromTypeInfo(ITypeInfo *pTypeInfo, REFIID riid, IUnknown **ppv)`
/// Verified against retail `combase.dll` `10.0.22621.317` `CTypeFactory::CreateFromTypeInfo` (`0x238960`).
unsafe extern "win64" fn tf_create_from_type_info(
    this: *mut c_void,
    p_type_info: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let iid = read_guid_checked(riid);
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    if LIVE_TYPE_FACTORIES.pin(this).is_none() || p_type_info.is_null() || iid.is_err() {
        return E_INVALIDARG;
    }
    // 0x238960 constructs CTypeMarshal, not a proxy or stub buffer.
    E_NOTIMPL
}

unsafe extern "win64" fn tf_cf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = type_factory_base_from_cf(this) else {
        let _ = clear_out_ptr(ppv);
        return E_INVALIDARG;
    };
    tf_qi_common(base, riid, ppv)
}

unsafe extern "win64" fn tf_cf_add_ref(this: *mut c_void) -> u32 {
    type_factory_base_from_cf(this)
        .map(|base| tf_add_ref(base as *mut c_void))
        .unwrap_or(0)
}

unsafe extern "win64" fn tf_cf_release(this: *mut c_void) -> u32 {
    type_factory_base_from_cf(this)
        .map(|base| tf_release(base as *mut c_void))
        .unwrap_or(0)
}

unsafe extern "win64" fn tf_cf_create_instance(
    this: *mut c_void,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let iid = read_guid_checked(riid);
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(base) = type_factory_base_from_cf(this) else {
        return E_INVALIDARG;
    };
    if LIVE_TYPE_FACTORIES.pin(base as *mut c_void).is_none() {
        return E_INVALIDARG;
    }
    // 0x238c00 constructs CTypeMarshal; its QI (0x239060) accepts only
    // IUnknown, ITypeMarshal and IMarshal. It never creates another factory.
    match iid {
        Err(hr) => hr,
        Ok(iid)
            if iid == IID_IUnknown
                || iid == IID_IMarshal
                || iid == guid("0000002d-0000-0000-c000-000000000046") =>
        {
            E_NOTIMPL
        }
        Ok(_) => E_NOINTERFACE,
    }
}

unsafe extern "win64" fn tf_cf_lock_server(this: *mut c_void, _f_lock: BOOL) -> HRESULT {
    let Some(base) = type_factory_base_from_cf(this) else {
        return E_INVALIDARG;
    };
    // CTypeFactory::LockServer (0xfd130) is a leaf returning S_OK.
    if LIVE_TYPE_FACTORIES.pin(base as *mut c_void).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

/// Retail `combase.dll` `10.0.22621.317` `RpcDllGetClassObject` (`0x239610`).
unsafe extern "win64" fn rpc_dll_get_class_object(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let clsid = read_guid_checked(rclsid);
    let iid = read_guid_checked(riid);
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let (Ok(clsid), Ok(iid)) = (clsid, iid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_TYPE_FACTORY {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let state = Arc::new(());
    let base = match LIVE_TYPE_FACTORIES
        .alloc_interfaces([type_factory_vtbl(), type_factory_cf_vtbl()], state.clone())
    {
        Ok(base) => base,
        Err(hr) => return hr,
    };
    let hr = tf_qi_common(base as usize, &iid, ppv);
    LIVE_TYPE_FACTORIES.release_pinned(base, &state);
    hr
}

// Requires the loaded server module and the complete COM registration,
// not a single hard-coded InprocServer32 value.
unsafe extern "win64" fn rpc_dll_register_server() -> HRESULT {
    E_NOTIMPL
}

/// Hold an owned QI result across a callback. Never release through a
/// substituted object or vtable. The queried IID and out slot are private.
struct ChannelRef {
    ptr: *mut c_void,
    release: MethodWatch<1>,
}

impl Drop for ChannelRef {
    fn drop(&mut self) {
        unsafe {
            if let Ok(target) = self.release.target(2) {
                crate::call_guest8(target, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn query_channel(ptr: *mut c_void, iid: Guid) -> Result<ChannelRef, HRESULT> {
    let watch = MethodWatch::capture(ptr, [0])?;
    let scratch = ProcessView::new(24).ok_or(E_OUTOFMEMORY)?;
    let arg = scratch.as_ptr();
    arg.cast::<Guid>().write_unaligned(iid);
    let out = arg.byte_add(16).cast::<*mut c_void>();
    out.write_unaligned(null_mut());
    let hr = crate::call_guest8(
        watch.target(0)?,
        ptr as u64,
        arg as u64,
        out as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr != S_OK {
        return Err(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    let result = read_guest::<*mut c_void>(out.cast())?;
    if (result as usize).wrapping_sub(arg as usize) < 24 {
        return Err(E_POINTER);
    }
    let owned = ChannelRef {
        ptr: result,
        release: MethodWatch::capture(result, [2])?,
    };
    watch.target(0)?;
    Ok(owned)
}

/// Retail `combase.dll` `10.0.22621.317` `NdrCreateServerInterfaceFromStub` (`0xdedc0`).
unsafe extern "win64" fn ndr_create_server_interface_from_stub(
    p_stub: *mut c_void,
    p_server_if: *mut u8,
) -> HRESULT {
    const RPC_SERVER_INTERFACE_SIZE: usize = 0x60;
    const MIDL_SERVER_INFO_MIN_SIZE: usize = 0x30;
    const MIDL_STUB_DESC_MIN_SIZE: usize = 0x80;
    const RPCFLG_HAS_MULTI_SYNTAXES: u32 = 1 << 25;

    if p_stub.is_null() || p_server_if.is_null() {
        return E_INVALIDARG;
    }
    let Some(out) = OutputSpan::capture(p_server_if as usize, RPC_SERVER_INTERFACE_SIZE, writable)
    else {
        return E_POINTER;
    };
    let Ok(input) = MethodWatch::capture(p_stub, [0]) else {
        return E_POINTER;
    };
    match query_channel(p_stub, IID_IPRIV_STUB_BUFFER) {
        Ok(private) => drop(private),
        Err(E_NOINTERFACE) => return S_OK, // retail 0xdee7b: no multi-syntax metadata
        Err(hr) => return hr,
    }
    if input.target(0).is_err() {
        return E_POINTER;
    }
    let Ok(p_server_info) = server_info(p_stub) else {
        return E_POINTER;
    };
    if p_server_info == 0 {
        return S_OK;
    }
    if check(p_server_info as *const u8, MIDL_SERVER_INFO_MIN_SIZE, false).is_err() {
        return E_POINTER;
    }
    let Ok(p_stub_desc) = read_guest::<usize>(p_server_info as *const u8) else {
        return E_POINTER;
    };
    if check(p_stub_desc as *const u8, MIDL_STUB_DESC_MIN_SIZE, false).is_err() {
        return E_POINTER;
    }
    let version = read_guest::<u32>((p_stub_desc as *const u8).add(0x4C)).unwrap_or(0);
    let midl_ver = read_guest::<u32>((p_stub_desc as *const u8).add(0x58)).unwrap_or(0);
    let m_flags = read_guest::<u32>((p_stub_desc as *const u8).add(0x78)).unwrap_or(0);
    if (0x60000..=0xA000C).contains(&version)
        && midl_ver >= 0x6000142
        && (m_flags & RPCFLG_HAS_MULTI_SYNTAXES) != 0
    {
        let Ok(ts_ptr) = read_guest::<usize>((p_server_info as *const u8).add(0x28)) else {
            return E_POINTER;
        };
        let Ok(ts) = read_guest::<[u8; 20]>(ts_ptr as *const u8) else {
            return E_POINTER;
        };
        if !out.publish(None, || {
            p_server_if.add(0x18).cast::<[u8; 20]>().write_unaligned(ts);
            let flags = p_server_if.add(0x58).cast::<u32>();
            flags.write_unaligned(flags.read_unaligned() | RPCFLG_HAS_MULTI_SYNTAXES);
            p_server_if
                .add(0x50)
                .cast::<usize>()
                .write_unaligned(p_server_info);
        }) {
            return E_POINTER;
        }
    }
    S_OK
}

/// The local NDR32 runtime does not produce the private delegating stub
/// referenced at -8 by retail 0xdebf0. Never probe before a guest object.
unsafe extern "win64" fn ndr_get_base_interface_from_stub(
    p_stub: *mut c_void,
    pp_base_stub: *mut *mut c_void,
    p_base_iid: *mut Guid,
) -> HRESULT {
    if !writable(pp_base_stub as usize, 8) || !writable(p_base_iid as usize, 16) {
        return E_POINTER;
    }
    pp_base_stub.write_unaligned(null_mut());
    if p_stub.is_null() {
        S_FALSE
    } else {
        E_NOTIMPL
    }
}

/// Honest unimplemented async DCOM NDR client/NDR64 stubs (`_NDR_FWD_ROUTINES` slots 19, 21, 22).
unsafe extern "win64" fn ndrp_dcom_async_client_call(
    _p_stub_desc: *const c_void,
    _p_format: *const u8,
    _p_stack: *mut u8,
    _flag: u8,
) -> isize {
    E_NOTIMPL as isize
}

unsafe extern "win64" fn ndr64p_dcom_async_client_call(
    _p_proxy_info: *const c_void,
    _n_proc_num: u32,
    _p_return_value: *mut c_void,
    _p_stack: *mut u8,
) -> isize {
    E_NOTIMPL as isize
}

unsafe extern "win64" fn ndr64_dcom_async_stub_call(
    _p_this: *mut c_void,
    _p_channel: *mut c_void,
    _p_rpc_msg: *mut c_void,
    _pdw_stub_phase: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// _NDROLE_EXTENSION_ROUTINES_TABLE helpers (31 slots, +0x000..+0x0f0)
// ---------------------------------------------------------------------------

/// Slot 0 (`+0x000`): `void NdrExtGetCallMethod(void *pStub, MIDL_SERVER_INFO **ppServerInfo, const SERVER_ROUTINE **ppfn)`
/// Verified against `combase.dll` `10.0.22621.317` `0x100530`.
unsafe extern "win64" fn ndr_ext_get_call_method(
    p_stub: *mut c_void,
    pp_server_info: *mut *const c_void,
    ppfn: *mut *const c_void,
) {
    let get = || -> Result<_, HRESULT> {
        let server = ndr_ext_get_server_object(p_stub);
        let table = read_guest::<usize>(server.cast())?;
        check(table as *const u8, 8, false).map_err(|_| E_POINTER)?;
        let info = server_info(p_stub)?;
        Ok(publish_pair(
            pp_server_info,
            info as *const c_void,
            ppfn,
            table as *const c_void,
        ))
    };
    if get() != Ok(S_OK) {
        rpcrt4::RpcRaiseException(RPC_X_BAD_STUB_DATA);
    }
}

/// Slot 1 (`+0x008`): `void *NdrExtGetServerObject(void *pStub)`
/// Verified against `combase.dll` `10.0.22621.317` `0x100550`.
unsafe extern "win64" fn ndr_ext_get_server_object(p_stub: *mut c_void) -> *mut c_void {
    if check(p_stub.cast(), STUB_SERVER_OFFSET + 8, false).is_err() {
        return null_mut();
    }
    read_guest::<usize>(p_stub.cast::<u8>().add(STUB_SERVER_OFFSET)).unwrap_or(0) as *mut c_void
}

/// Slot 5 (`+0x028`): `HRESULT DcomChannelSetClientHResult(void *pvReserved, HRESULT hr, BOOL fServer)`
/// Verified against `combase.dll` `10.0.22621.317` `0x22fd0`.
unsafe extern "win64" fn dcom_channel_set_client_hresult(
    _pv_reserved: *mut c_void,
    _hr: HRESULT,
    _f_server: BOOL,
) -> HRESULT {
    // The client call record at 0x23048 is distinct from the server HRESULT.
    E_NOTIMPL
}

/// Slot 8 (`+0x040`): `void NdrExtFreeInterfacePointer(unsigned char *pMemory)`
/// Verified against `combase.dll` `10.0.22621.317` `0x519e0`.
unsafe extern "win64" fn ndr_ext_free_interface_pointer(p_memory: *mut u8) {
    if let Ok(release) = MethodWatch::capture(p_memory.cast(), [2]) {
        drop(ChannelRef {
            ptr: p_memory.cast(),
            release,
        });
    }
}

/// Slot 9 (`+0x048`): `void NdrExtInterfacePointerMemorySize(PMIDL_STUB_MESSAGE pStubMsg, PFORMAT_STRING pFormat)`
unsafe extern "win64" fn ndr_ext_interface_pointer_memory_size(
    p_stub_msg: *mut u8,
    p_format: *const u8,
) {
    let _ = rpcrt4::NdrInterfacePointerMemorySize(p_stub_msg, p_format);
}

/// Slot 11 (`+0x058`): `void NdrExtInterfacePointerUnmarshall(PMIDL_STUB_MESSAGE, unsigned char **, PFORMAT_STRING)`
unsafe extern "win64" fn ndr_ext_interface_pointer_unmarshall(
    p_stub_msg: *mut u8,
    pp_memory: *mut *mut u8,
    p_format: *const u8,
) {
    let _ = rpcrt4::NdrInterfacePointerUnmarshall(p_stub_msg, pp_memory, p_format, 0);
}

// Only slots 16 and 23 use the channel in the supported extension subset.
// Snapshot its identity before QI. The caller may revoke the stub message
// or the output while servicing QI, the method itself or Release.
unsafe fn channel_call(stub: *mut u8, iid: Guid, slot: usize, arg: u64) -> Result<i32, HRESULT> {
    let input = InputWatch::capture(stub as usize, STUB_MESSAGE_CHANNEL_OFFSET + 8)?;
    let field = stub.add(STUB_MESSAGE_CHANNEL_OFFSET);
    let channel = read_guest::<*mut c_void>(field)?;
    if channel.is_null() {
        return Err(E_FAIL);
    }
    let original = MethodWatch::capture(channel, [0])?;
    let same = || {
        input.live()
            && read_guest::<*mut c_void>(field) == Ok(channel)
            && original.target(0).is_ok()
    };
    let object = query_channel(channel, iid)?;
    if !same() {
        return Err(E_POINTER);
    }
    let method = MethodWatch::capture(object.ptr, [slot])?;
    let value = crate::call_guest8(
        method.target(slot)?,
        object.ptr as u64,
        arg,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    method.target(slot)?;
    drop(object);
    if !same() {
        return Err(E_POINTER);
    }
    Ok(value as i32)
}

/// 22621 0x234350: IRpcChannelBuffer2::GetProtocolVersion.
unsafe extern "win64" fn ndr_ext_get_com_protocol_version(
    stub: *mut u8,
    version: *mut u32,
) -> HRESULT {
    let Ok(out) = output(version) else {
        return E_POINTER;
    };
    let Some(temp) = ProcessView::new(4) else {
        return E_OUTOFMEMORY;
    };
    temp.as_ptr().cast::<u32>().write_unaligned(0);
    match channel_call(
        stub,
        IID_IRPC_CHANNEL_BUFFER2,
        IRPC_CHANNEL2_GET_PROTOCOL_VERSION_SLOT,
        temp.as_ptr() as u64,
    ) {
        Ok(S_OK) => {
            let Ok(v) = read_guest::<u32>(temp.as_ptr().cast()) else {
                return E_POINTER;
            };
            if out.publish(None, || version.write_unaligned(v)) {
                S_OK
            } else {
                E_POINTER
            }
        }
        Ok(hr) | Err(hr) => hr,
    }
}

/// 22621 0x52410: IChannelProtocolBehavior, slot 5.
unsafe extern "win64" fn channel_use_fixed_wire_rep(stub: *mut u8) -> BOOL {
    channel_call(stub, IID_ICHANNEL_PROTOCOL_BEHAVIOR, 5, 0).unwrap_or(FALSE)
}

// The runtime has no NDR64 proxy engine, UDT format provider, call-object
// initializer or system-handle transport. These Win64 slots have no HRESULT
// channel. Raise RPC_S_CANNOT_SUPPORT without inspecting the caller's args.
unsafe extern "win64" fn unsupported_ndr_format() -> *mut u8 {
    rpcrt4::RpcRaiseException(1764);
    null_mut()
}

unsafe extern "win64" fn ndr_ext_setup_client_interface(
    _this: *mut c_void,
    _stub: *mut u8,
    _proxy: *const u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ndr_ext_negotiate_transfer_syntax(
    _this: *mut c_void,
    _stub: *mut u8,
    _proxy: *const u8,
    _context: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

// Static read-only routine tables returned by NdrOleInitializeExtension
// ---------------------------------------------------------------------------

fn ndr_ole_extension_table() -> *const c_void {
    static EXT_TABLE: [crate::Ptr; 31] = [
        crate::Ptr(ndr_ext_get_call_method as *const ()), // 0
        crate::Ptr(ndr_ext_get_server_object as *const ()), // 1
        crate::Ptr(NdrExtStubInitialize as *const ()),    // 2
        crate::Ptr(rpcrt4::NdrStubGetBuffer as *const ()), // 3
        crate::Ptr(DcomChannelSetHResult as *const ()),   // 4
        crate::Ptr(dcom_channel_set_client_hresult as *const ()), // 5
        crate::Ptr(rpcrt4::NdrInterfacePointerBufferSize as *const ()), // 6
        crate::Ptr(rpcrt4::NdrProxyInitialize as *const ()), // 7
        crate::Ptr(ndr_ext_free_interface_pointer as *const ()), // 8
        crate::Ptr(ndr_ext_interface_pointer_memory_size as *const ()), // 9
        crate::Ptr(rpcrt4::NdrInterfacePointerMarshall as *const ()), // 10
        crate::Ptr(ndr_ext_interface_pointer_unmarshall as *const ()), // 11
        crate::Ptr(unsupported_ndr_format as *const ()),  // 12
        crate::Ptr(rpcrt4::NdrProxyGetBuffer as *const ()), // 13
        crate::Ptr(rpcrt4::NdrProxySendReceive as *const ()), // 14
        crate::Ptr(rpcrt4::NdrProxyFreeBuffer as *const ()), // 15
        crate::Ptr(ndr_ext_get_com_protocol_version as *const ()), // 16
        crate::Ptr(unsupported_ndr_format as *const ()),  // 17
        crate::Ptr(unsupported_ndr_format as *const ()),  // 18
        crate::Ptr(unsupported_ndr_format as *const ()),  // 19
        crate::Ptr(unsupported_ndr_format as *const ()),  // 20
        crate::Ptr(unsupported_ndr_format as *const ()),  // 21
        crate::Ptr(unsupported_ndr_format as *const ()),  // 22
        crate::Ptr(channel_use_fixed_wire_rep as *const ()), // 23
        crate::Ptr(unsupported_ndr_format as *const ()),  // 24
        crate::Ptr(unsupported_ndr_format as *const ()),  // 25
        crate::Ptr(unsupported_ndr_format as *const ()),  // 26
        crate::Ptr(unsupported_ndr_format as *const ()),  // 27
        crate::Ptr(unsupported_ndr_format as *const ()),  // 28
        crate::Ptr(ndr_ext_setup_client_interface as *const ()), // 29
        crate::Ptr(ndr_ext_negotiate_transfer_syntax as *const ()), // 30
    ];
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| crate::com::register_static_ptr_slice(&EXT_TABLE));
    EXT_TABLE.as_ptr().cast::<c_void>()
}

fn ndr_fwd_routines_table() -> *const c_void {
    static FWD_TABLE: [crate::Ptr; 40] = [
        crate::Ptr(rpcrt4::CStdStubBuffer_AddRef as *const ()), // 0
        crate::Ptr(rpcrt4::CStdStubBuffer_Connect as *const ()), // 1
        crate::Ptr(rpcrt4::CStdStubBuffer_CountRefs as *const ()), // 2
        crate::Ptr(rpcrt4::CStdStubBuffer_DebugServerQueryInterface as *const ()), // 3
        crate::Ptr(rpcrt4::CStdStubBuffer_DebugServerRelease as *const ()), // 4
        crate::Ptr(rpcrt4::CStdStubBuffer_Disconnect as *const ()), // 5
        crate::Ptr(rpcrt4::CStdStubBuffer_Invoke as *const ()), // 6
        crate::Ptr(rpcrt4::CStdStubBuffer_IsIIDSupported as *const ()), // 7
        crate::Ptr(rpcrt4::CStdStubBuffer_QueryInterface as *const ()), // 8
        crate::Ptr(rpcrt4::CreateProxyFromTypeInfo as *const ()), // 9
        crate::Ptr(rpcrt4::CreateStubFromTypeInfo as *const ()), // 10
        crate::Ptr(rpc_dll_get_class_object as *const ()),      // 11
        crate::Ptr(rpc_dll_register_server as *const ()),       // 12
        crate::Ptr(rpcrt4::IUnknown_AddRef_Proxy as *const ()), // 13
        crate::Ptr(rpcrt4::IUnknown_QueryInterface_Proxy as *const ()), // 14
        crate::Ptr(rpcrt4::IUnknown_Release_Proxy as *const ()), // 15
        crate::Ptr(rpcrt4::NdrCStdStubBuffer2_Release as *const ()), // 16
        crate::Ptr(rpcrt4::NdrCStdStubBuffer_Release as *const ()), // 17
        crate::Ptr(ndr_create_server_interface_from_stub as *const ()), // 18
        crate::Ptr(ndrp_dcom_async_client_call as *const ()),   // 19
        crate::Ptr(rpcrt4::NdrDcomAsyncStubCall as *const ()),  // 20
        crate::Ptr(ndr64p_dcom_async_client_call as *const ()), // 21
        crate::Ptr(ndr64_dcom_async_stub_call as *const ()),    // 22
        crate::Ptr(rpcrt4::NdrDllCanUnloadNow as *const ()),    // 23
        crate::Ptr(NdrOleDllGetClassObject as *const ()),       // 24
        crate::Ptr(rpcrt4::NdrDllRegisterProxy as *const ()),   // 25
        crate::Ptr(rpcrt4::NdrDllUnregisterProxy as *const ()), // 26
        crate::Ptr(ndr_get_base_interface_from_stub as *const ()), // 27
        crate::Ptr(rpcrt4::NdrOleAllocate as *const ()),        // 28
        crate::Ptr(rpcrt4::NdrOleFree as *const ()),            // 29
        crate::Ptr(rpcrt4::NdrStubForwardingFunction as *const ()), // 30
        crate::Ptr(rpcrt4::NdrStubInitializeMarshall as *const ()), // 31
        crate::Ptr(rpcrt4::NdrpCreateProxy as *const ()),       // 32
        crate::Ptr(rpcrt4::NdrpCreateStub as *const ()),        // 33
        crate::Ptr(rpcrt4::NdrpGetProcFormatString as *const ()), // 34
        crate::Ptr(rpcrt4::NdrpGetTypeFormatString as *const ()), // 35
        crate::Ptr(rpcrt4::NdrpGetTypeGenCookie as *const ()),  // 36
        crate::Ptr(rpcrt4::NdrpReleaseTypeFormatString as *const ()), // 37
        crate::Ptr(rpcrt4::NdrpReleaseTypeGenCookie as *const ()), // 38
        crate::Ptr(rpcrt4::NdrpVarVtOfTypeDesc as *const ()),   // 39
    ];
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| crate::com::register_static_ptr_slice(&FWD_TABLE));
    FWD_TABLE.as_ptr().cast::<c_void>()
}

/// `HRESULT WINAPI NdrOleInitializeExtension(const NDROLE_EXTENSION_ROUTINES_TABLE **ppExtensionTable, const NDR_FWD_ROUTINES **ppFwdRoutines)`
///
/// Verified across retail `combase.dll` `10.0.10240.16384` (ord `82`, RVA `0xbb560`),
/// `10.0.22621.317` (ord `82`, RVA `0x5e110`, matching `combase.pdb`), and
/// `10.0.26100.863` (ord `82`, RVA `0x14dc40`).
pub unsafe extern "win64" fn NdrOleInitializeExtension(
    pp_extension_table: *mut *const c_void,
    pp_fwd_routines: *mut *const c_void,
) -> HRESULT {
    publish_pair(
        pp_extension_table,
        ndr_ole_extension_table(),
        pp_fwd_routines,
        ndr_fwd_routines_table(),
    )
}

// ===========================================================================
mod host;
mod modal;
pub(super) use host::{request_host_shutdown, stop_last_host};
pub use host::{InternalCallerIsAppContainer, InternalDoATClassCreate};
pub use modal::InternalCMLSendReceive;

// Native unit tests (must stay at bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;
    use crate::com::{com_call_qi, com_call_release, register_vtable_once};
    use crate::misc::combase::interface::method as com_method;
    use crate::misc::combase::wait::CoRegisterMessageFilter;
    use crate::misc::combase::{CoCreateFreeThreadedMarshaler, CoGetApartmentType, CoUninitialize};
    use crate::misc::ole32::Ole32DllGetClassObject;
    use std::sync::atomic::{AtomicI32, AtomicUsize};

    const COINIT_MULTITHREADED: u32 = 0x0;
    const CLSID_STD_GLOBAL_INTERFACE_TABLE: Guid = guid("00000323-0000-0000-c000-000000000046");
    const CLSID_TEST_AT_FACTORY: Guid = guid("48500001-1234-5678-9abc-def012345678");
    const CLSID_TEST_FTM_FACTORY: Guid = guid("48500002-1234-5678-9abc-def012345678");

    #[test]
    fn ndr_ole_initialize_extension_tables_and_type_factory() {
        unsafe {
            let mut ext: *const c_void = null();
            let mut fwd: *const c_void = null();
            assert_eq!(NdrOleInitializeExtension(null_mut(), &mut fwd), E_POINTER);
            assert_eq!(NdrOleInitializeExtension(&mut ext, null_mut()), E_POINTER);
            assert_eq!(NdrOleInitializeExtension(&mut ext, &mut fwd), S_OK);
            assert!(!ext.is_null());
            assert!(!fwd.is_null());

            let ext_slots = std::slice::from_raw_parts(ext.cast::<usize>(), 31);
            let fwd_slots = std::slice::from_raw_parts(fwd.cast::<usize>(), 40);
            assert!(ext_slots.iter().all(|&p| p != 0));
            assert!(fwd_slots.iter().all(|&p| p != 0));
            assert_eq!(ext_slots[2], NdrExtStubInitialize as *const () as usize);
            assert_eq!(ext_slots[4], DcomChannelSetHResult as *const () as usize);
            assert_eq!(fwd_slots[24], NdrOleDllGetClassObject as *const () as usize);

            // Exercise NdrpOleAllocate / NdrpOleFree through _NDR_FWD_ROUTINES[28..=29].
            type AllocFn = unsafe extern "win64" fn(usize) -> *mut c_void;
            type FreeFn = unsafe extern "win64" fn(*mut c_void);
            let alloc_fn: AllocFn = std::mem::transmute(fwd_slots[28]);
            let free_fn: FreeFn = std::mem::transmute(fwd_slots[29]);
            let blk = alloc_fn(64);
            assert!(!blk.is_null());
            free_fn(blk);

            // Exercise RpcDllGetClassObject through _NDR_FWD_ROUTINES[11].
            type DllGetCoFn =
                unsafe extern "win64" fn(*const Guid, *const Guid, *mut *mut c_void) -> HRESULT;
            let get_co: DllGetCoFn = std::mem::transmute(fwd_slots[11]);
            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                get_co(&CLSID_TEST_AT_FACTORY, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(
                get_co(&CLSID_TYPE_FACTORY, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());
            let mut tf: *mut c_void = null_mut();
            assert_eq!(com_call_qi(cf, &IID_ITYPE_FACTORY, &mut tf), S_OK);
            assert!(!tf.is_null());
            assert_eq!(com_call_release(tf), 1);
            assert_eq!(com_call_release(cf), 0);

            // Exercise NdrGetBaseInterfaceFromStub (_NDR_FWD_ROUTINES[27]) on null stub -> S_FALSE.
            type GetBaseFn =
                unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut Guid) -> HRESULT;
            let get_base: GetBaseFn = std::mem::transmute(fwd_slots[27]);
            let mut base_stub = 1usize as *mut c_void;
            let mut base_iid = Guid::ZERO;
            assert_eq!(get_base(null_mut(), &mut base_stub, &mut base_iid), S_FALSE);
            assert!(base_stub.is_null());
        }
    }

    // Minimal IInternalChannelBuffer mock for native InternalCMLSendReceive tests.
    #[repr(C)]
    struct MockChannel {
        vtbl: *const usize,
        fail_count: AtomicU32,
        calls: AtomicU32,
        fail_hr: HRESULT,
    }

    unsafe extern "win64" fn mock_chnl_qi(
        _this: *mut c_void,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            *ppv = null_mut();
        }
        E_NOINTERFACE
    }
    unsafe extern "win64" fn mock_chnl_ref(_this: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn mock_chnl_stub(_this: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mock_chnl_send_receive2(
        this: *mut c_void,
        _p_msg: *mut u8,
        pul_status: *mut u32,
    ) -> HRESULT {
        let ch = &*(this as *const MockChannel);
        let idx = ch.calls.fetch_add(1, Ordering::SeqCst);
        if idx < ch.fail_count.load(Ordering::SeqCst) {
            *pul_status = 0x55;
            return ch.fail_hr;
        }
        *pul_status = 0x485;
        S_OK
    }

    fn mock_chnl_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_chnl_qi as *const () as usize,
                mock_chnl_ref as *const () as usize,
                mock_chnl_ref as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_stub as *const () as usize,
                mock_chnl_send_receive2 as *const () as usize, // slot 16 (+0x80)
            ]
        })
    }

    #[repr(C)]
    struct MockFilter {
        vtbl: *const usize,
        retry_rc: AtomicU32,
        retry_calls: AtomicU32,
    }

    unsafe extern "win64" fn mock_filter_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if *riid == IID_IUnknown {
            *ppv = this;
            S_OK
        } else {
            *ppv = null_mut();
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mock_filter_ref(_this: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn mock_filter_incoming(
        _this: *mut c_void,
        _cat: u32,
        _htask: HANDLE,
        _tick: u32,
        _info: *mut c_void,
    ) -> u32 {
        0
    }
    unsafe extern "win64" fn mock_filter_retry(
        this: *mut c_void,
        _htask: HANDLE,
        _tick: u32,
        _reject_type: u32,
    ) -> u32 {
        let f = &*(this as *const MockFilter);
        f.retry_calls.fetch_add(1, Ordering::SeqCst);
        f.retry_rc.load(Ordering::SeqCst)
    }
    unsafe extern "win64" fn mock_filter_pending(
        _this: *mut c_void,
        _htask: HANDLE,
        _tick: u32,
        _pending: u32,
    ) -> u32 {
        2
    }

    fn mock_filter_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_filter_qi as *const () as usize,
                mock_filter_ref as *const () as usize,
                mock_filter_ref as *const () as usize,
                mock_filter_incoming as *const () as usize,
                mock_filter_retry as *const () as usize,
                mock_filter_pending as *const () as usize,
            ]
        })
    }

    #[test]
    fn internal_cml_send_receive_sta_retry_and_cancel() {
        std::thread::spawn(|| unsafe {
            let mut msg = [0u8; RPCOLEMESSAGE_SIZE];
            let mut status = 0u32;
            let mut chnl = MockChannel {
                vtbl: mock_chnl_vtbl(),
                fail_count: AtomicU32::new(0),
                calls: AtomicU32::new(0),
                fail_hr: RPC_E_SERVERCALL_RETRYLATER,
            };

            // Uninitialized -> CO_E_NOTINITIALIZED.
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut MockChannel).cast()
                ),
                CO_E_NOTINITIALIZED
            );

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // Immediate S_OK.
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut MockChannel).cast()
                ),
                S_OK
            );
            assert_eq!(status, 0x485);
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);

            // Retry with IMessageFilter returning 0 (immediate retry) succeeds on attempt 3.
            chnl.calls.store(0, Ordering::SeqCst);
            chnl.fail_count.store(2, Ordering::SeqCst);
            let mut filter = MockFilter {
                vtbl: mock_filter_vtbl(),
                retry_rc: AtomicU32::new(0),
                retry_calls: AtomicU32::new(0),
            };
            assert_eq!(
                CoRegisterMessageFilter((&mut filter as *mut MockFilter).cast(), null_mut()),
                S_OK
            );
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut MockChannel).cast()
                ),
                S_OK
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 3);
            assert_eq!(filter.retry_calls.load(Ordering::SeqCst), 2);
            assert_eq!(status, 0x485);

            // Filter returning -1 cancels with RPC_E_CALL_REJECTED.
            chnl.calls.store(0, Ordering::SeqCst);
            chnl.fail_count.store(5, Ordering::SeqCst);
            filter.retry_rc.store(u32::MAX, Ordering::SeqCst);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut MockChannel).cast()
                ),
                RPC_E_CALL_REJECTED
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);

            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    // Mock STA class factory for InternalDoATClassCreate native tests.
    static HOST_CREATE_TID: AtomicU32 = AtomicU32::new(0);
    static HOST_CREATE_APT: AtomicI32 = AtomicI32::new(-1);
    static HOST_LOCK_TID: AtomicU32 = AtomicU32::new(0);
    static HOST_LOCK_COUNT: AtomicU32 = AtomicU32::new(0);
    static HOST_RELEASE_TID: AtomicU32 = AtomicU32::new(0);

    #[repr(C)]
    struct TestStaFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        ftm: AtomicUsize,
    }

    unsafe extern "win64" fn test_cf_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let cf = &*(this as *const TestStaFactory);
        if *riid == IID_IUnknown || *riid == IID_IClassFactory {
            cf.refs.fetch_add(1, Ordering::SeqCst);
            *ppv = this;
            return S_OK;
        }
        let ftm = cf.ftm.load(Ordering::Acquire) as *mut c_void;
        if *riid == IID_IMarshal && !ftm.is_null() {
            return com_call_qi(ftm, riid, ppv);
        }
        *ppv = null_mut();
        E_NOINTERFACE
    }
    unsafe extern "win64" fn test_cf_add_ref(this: *mut c_void) -> u32 {
        let cf = &*(this as *const TestStaFactory);
        cf.refs.fetch_add(1, Ordering::SeqCst) + 1
    }
    unsafe extern "win64" fn test_cf_release(this: *mut c_void) -> u32 {
        let cf = &*(this as *const TestStaFactory);
        let prev = cf.refs.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            HOST_RELEASE_TID.store(GetCurrentThreadId(), Ordering::SeqCst);
            let ftm = cf.ftm.swap(0, Ordering::AcqRel) as *mut c_void;
            if !ftm.is_null() {
                com_call_release(ftm);
            }
            drop(Box::from_raw(this as *mut TestStaFactory));
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "win64" fn test_cf_create_instance(
        _this: *mut c_void,
        punk_outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !punk_outer.is_null() {
            *ppv = null_mut();
            return CLASS_E_NOAGGREGATION;
        }
        if *riid != IID_IUnknown && *riid != IID_IClassFactory {
            *ppv = null_mut();
            return E_NOINTERFACE;
        }
        let obj = Box::into_raw(Box::new(TestStaFactory {
            vtbl: test_cf_vtbl(),
            refs: AtomicU32::new(1),
            ftm: AtomicUsize::new(0),
        }));
        *ppv = obj.cast();
        S_OK
    }
    unsafe extern "win64" fn test_cf_lock_server(_this: *mut c_void, f_lock: BOOL) -> HRESULT {
        HOST_LOCK_TID.store(GetCurrentThreadId(), Ordering::SeqCst);
        if f_lock != FALSE {
            HOST_LOCK_COUNT.fetch_add(1, Ordering::SeqCst);
        }
        S_OK
    }

    fn test_cf_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                test_cf_qi as *const () as usize,
                test_cf_add_ref as *const () as usize,
                test_cf_release as *const () as usize,
                test_cf_create_instance as *const () as usize,
                test_cf_lock_server as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn test_dll_get_class_object(
        rclsid: *const Guid,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        HOST_CREATE_TID.store(GetCurrentThreadId(), Ordering::SeqCst);
        let mut apt_type = -1i32;
        let mut qual = -1i32;
        if CoGetApartmentType(&mut apt_type, &mut qual) == S_OK {
            HOST_CREATE_APT.store(apt_type, Ordering::SeqCst);
        }
        if *rclsid != CLSID_TEST_AT_FACTORY && *rclsid != CLSID_TEST_FTM_FACTORY {
            *ppv = null_mut();
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let obj = Box::into_raw(Box::new(TestStaFactory {
            vtbl: test_cf_vtbl(),
            refs: AtomicU32::new(1),
            ftm: AtomicUsize::new(0),
        }));
        if *rclsid == CLSID_TEST_FTM_FACTORY {
            let mut ftm: *mut c_void = null_mut();
            if CoCreateFreeThreadedMarshaler(obj.cast(), &mut ftm) == S_OK {
                (*obj).ftm.store(ftm as usize, Ordering::Release);
            }
        }
        let hr = test_cf_qi(obj.cast(), riid, ppv);
        test_cf_release(obj.cast());
        hr
    }

    #[test]
    fn internal_do_at_class_create_runs_on_sta_host_thread() {
        std::thread::spawn(|| unsafe {
            let pfn = test_dll_get_class_object as *const () as usize;
            crate::register_native_va(pfn as u64, pfn);
            let ole_pfn = Ole32DllGetClassObject as *const () as usize;
            crate::register_native_va(ole_pfn as u64, ole_pfn);

            // Uninitialized thread -> CO_E_DLLNOTFOUND (retail 22621 0x1af992).
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(
                    pfn as *const c_void,
                    &CLSID_TEST_AT_FACTORY,
                    &IID_IClassFactory,
                    &mut out,
                ),
                CO_E_DLLNOTFOUND
            );

            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            let mta_tid = GetCurrentThreadId();

            // 1. Apartment-bound STA IClassFactory runs on dedicated STA host thread.
            HOST_CREATE_TID.store(0, Ordering::SeqCst);
            HOST_CREATE_APT.store(-1, Ordering::SeqCst);
            HOST_LOCK_TID.store(0, Ordering::SeqCst);
            HOST_LOCK_COUNT.store(0, Ordering::SeqCst);
            HOST_RELEASE_TID.store(0, Ordering::SeqCst);
            assert_eq!(
                InternalDoATClassCreate(
                    pfn as *const c_void,
                    &CLSID_TEST_AT_FACTORY,
                    &IID_IClassFactory,
                    &mut out,
                ),
                S_OK
            );
            assert!(!out.is_null());
            let host_tid = HOST_CREATE_TID.load(Ordering::SeqCst);
            assert_ne!(host_tid, 0);
            assert_ne!(host_tid, mta_tid);
            // The worker is the main STA if no other STA was initialized first.
            assert!(matches!(
                HOST_CREATE_APT.load(Ordering::SeqCst),
                super::super::APTTYPE_STA | super::super::APTTYPE_MAINSTA
            ));

            // LockServer + CreateInstance + Release dispatch on the same STA host thread.
            let lock_fn = com_method(out, ICLASS_FACTORY_LOCK_SERVER_SLOT).unwrap();
            assert_eq!(
                crate::call_guest8(lock_fn, out as u64, TRUE as u64, 0, 0, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            assert_eq!(HOST_LOCK_TID.load(Ordering::SeqCst), host_tid);
            assert_eq!(HOST_LOCK_COUNT.load(Ordering::SeqCst), 1);

            let create_fn = com_method(out, ICLASS_FACTORY_CREATE_INSTANCE_SLOT).unwrap();
            let mut inst: *mut c_void = null_mut();
            assert_eq!(
                crate::call_guest8(
                    create_fn,
                    out as u64,
                    0,
                    &IID_IUnknown as *const Guid as u64,
                    &mut inst as *mut *mut c_void as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                S_OK
            );
            assert!(!inst.is_null());
            assert_eq!(com_call_release(inst), 0);
            assert_eq!(com_call_release(out), 0);
            assert_eq!(HOST_RELEASE_TID.load(Ordering::SeqCst), host_tid);

            // 2. Real existing built-in producer: ole32!Ole32DllGetClassObject.
            let mut git_cf: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(
                    ole_pfn as *const c_void,
                    &CLSID_STD_GLOBAL_INTERFACE_TABLE,
                    &IID_IClassFactory,
                    &mut git_cf,
                ),
                S_OK
            );
            assert!(!git_cf.is_null());
            assert_eq!(com_call_release(git_cf), 0);

            // 3. FTM-aggregated factory marshals cleanly across apartments via stream.
            let mut ftm_cf: *mut c_void = null_mut();
            assert_eq!(
                InternalDoATClassCreate(
                    pfn as *const c_void,
                    &CLSID_TEST_FTM_FACTORY,
                    &IID_IClassFactory,
                    &mut ftm_cf,
                ),
                S_OK
            );
            assert!(!ftm_cf.is_null());
            assert_eq!(com_call_release(ftm_cf), 0);

            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
