//! Verified guest-local retail Windows 10/11 x64 `combase.dll` COM+ object
//! context producer (`CLSID_ObjectContext`), context/service-domain exports,
//! and channel server-HRESULT propagation replacing Wine 12 stub entries in
//! `db/wine12_exports.tsv`:
//! - `CoCreateObjectInContext`
//! - `CoPushServiceDomain`
//! - `CoPopServiceDomain`
//! - `DcomChannelSetHResult`
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `combase.dll` `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`,
//!    `combase.pdb` SHA-256 `bed589f4ba82761a893764e1ccf51c34b26af7d78d2e8743692cae2c72cdbafc`):
//!   - `CLSID_ObjectContext` (`{00000335-0000-0000-c000-000000000046}`, RVA
//!     `0x1db9c0`) -> `CObjectContextCF_CreateInstance` (`0xd1ef0`) ->
//!     `CObjectContext::CreateObjectContext` (`0x72248`) in `combase.dll`'s
//!     internal class table (`0x1d2c30`).
//!   - `CObjectContext` (`??_7CObjectContext@@6BIObjContext@@@`, RVA `0x1b8888`,
//!     16 primary slots: `IUnknown` + `IContext` (`SetProperty` `0xcf530`,
//!     `RemoveProperty` `0x15e350`, `GetProperty` `0x469a0`, `EnumContextProps`
//!     `0xcf3d0`) + `IObjContext` (`Freeze` `0x467d0`, `DoCallback` `0xcf2a0`,
//!     `SetContextMarshaler`/`GetContextMarshaler`, `SetContextFlags` `0x15e420`,
//!     `ClearContextFlags` `0x15d4a0`, `GetContextFlags` `0x15d680`,
//!     `FreezeWithApartmentSet` `0x46830`, `InternalContextCallback` `0x46340`);
//!     secondary interfaces `IID_IContextCallback` `{000001da-...}`,
//!     `IID_IComThreadingInfo` `{000001ce-...}`, `IID_IGetContextId`
//!     `{000001dd-...}`; primary also responds to `IID_IStdObjectContext`
//!     `{000001c9-...}`).
//!   - `CoPushServiceDomain` (ord `232`, RVA `0x164f20`):
//!     `HRESULT WINAPI CoPushServiceDomain(IObjContext *pObjCtx)`.
//!     Validates `pObjCtx` (`IsValidInterface` -> `E_INVALIDARG`), checks
//!     `IsApartmentInitialized` (`CO_E_NOTINITIALIZED`), then invokes
//!     `EnterServiceDomain` (`0x15b01c`) -> `pObjCtx->vtable[8]` (`DoCallback`,
//!     `pfnCallback = NULL, pParam = NULL, riid = GUID_NULL, iMethod = -1`) ->
//!     `InternalContextCallback` (`0x46340`: unfrozen/null apartment ->
//!     `E_INVALIDARG`) -> `PerformCallback` (`0x47abc`: `current == target &&
//!     pfn == NULL` -> `E_INVALIDARG`) -> `ObtainPolicySet` / `DeterminePolicySet`
//!     (`0x42c54`: QIs properties for `IID_IPolicyMaker` `{000001c4-...}`, calls
//!     slot 5 on server props and slot 3 on client props with `IID_IPolicySet`
//!     `{000001c3-...}`) -> `SwitchForCallback` (`0x7563c` + `0x134b8c`) ->
//!     `EnterForCallback` (`0x74bec`: `SwitchContext`, `CPolicySet::Notify`) ->
//!     `PushServiceDomainContext` (`0x15e118`).
//!   - `CoPopServiceDomain` (ord `231`, RVA `0x164f00`):
//!     `HRESULT WINAPI CoPopServiceDomain(IObjContext **ppObjCtx)`.
//!     Null `ppObjCtx` -> `E_INVALIDARG`; forwards to `LeaveServiceDomain`
//!     (`0x15b3cc`): zeroes `*ppObjCtx`, verifies non-empty per-thread service
//!     domain stack whose top `server_ctx == GetCurrentContext()` (else
//!     `CONTEXT_E_NOCONTEXT` `0x8004e004`), pops via `PopServiceDomainContext`
//!     (`0x15e044`), fires `EnterAfterCallback` (`SYNCLEAVE` reverse) restoring
//!     saved context and `SwitchAfterCallback` (`SYNCRETURN` reverse), returning
//!     an AddRef'd `IObjContext*` in `*ppObjCtx`.
//!   - `CoCreateObjectInContext` (ord `183`, RVA `0x15c790`):
//!     `HRESULT WINAPI CoCreateObjectInContext(IUnknown *pUnk, IObjContext *pCtx, REFIID riid, void **ppv)`.
//!     Zeroes `*ppv`, rejects `IID_IStdIdentity` (`{0000001b-...}`) and
//!     `IID_INoMarshal` (`{ecc8691b-...}`) via `CStdWrapper::IsNotImplInterface`
//!     (`0xbc69c`) with `E_NOINTERFACE`, QIs `pCtx` for `IID_IStdObjectContext`
//!     (else `E_INVALIDARG`), requires COM initialized (`CO_E_NOTINITIALIZED`),
//!     rejects `pCtx == GetCurrentContext()` (`E_INVALIDARG`), runs
//!     `PerformCallback(pServerCtx, CreateWrapper, ...)` (`0x15a9f0`): QIs `pUnk`
//!     for `riid` inside `pServerCtx`, finds/creates `CStdWrapper`, returns the
//!     wrapper directly for `IUnknown`/`IStdWrapper`/`IMarshal`/`IMarshal2`
//!     (`0xa2678`) or creates proxy+stub+`CCtxChnl` via `IPSFactoryBuffer`
//!     (`0xa27f0`), enforcing client-context affinity (`RPC_E_WRONG_THREAD`
//!     `0x8001010e` in `CStdWrapper::QueryInterface` `0xa2490`).
//! - Retail x64 `combase.dll` `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`,
//!    `combase.pdb` SHA-256 `bdf656fc7daea74fb2ee9ede96c6e6128f11e13cd0ea44316e51112e9291813e`):
//!   - Verified identical ABI, parameter validation, and dispatch for
//!     `CoPopServiceDomain` (ord `313`, RVA `0x1aa2b0` -> `LeaveServiceDomain`
//!     `0x141294`), `CoPushServiceDomain` (ord `314`, RVA `0x1aa2d0` ->
//!     `DoCallback` slot `+0x40`), and `CoCreateObjectInContext` (ord `262`, RVA
//!     `0x1a6080` -> `IID_IStdObjectContext` + `CreateWrapper` `0x1a5910`).
//! - `DcomChannelSetHResult` & `CCtxCall` / `CRpcCall` evidence across 3 builds:
//!   - Win10 `10.0.10240.16384`: ord `273`, RVA `0xb7b10`.
//!   - Win11 `10.0.22621.317` (SHA-256 `8114983b37d555c35466a528285ba610aa87bb336a3ac90f925e1a73c893f75e`,
//!     `combase.pdb` GUID `3E27B0DC43CA2CFFB5D5D62BD22CDCA5` age `1`):
//!     - `DcomChannelSetHResult` (ord `361`, RVA `0x1cefc0`) tail-jumps to
//!       `DcomChannelSetHResultInternal` (`0x39ff0`):
//!       `HRESULT WINAPI DcomChannelSetHResult(LPVOID pvReserved, ULONG *pulReserved, HRESULT appsHR)`.
//!     - When `pvReserved == NULL`, calls `PrivSetServerHRESULTInTLS` (`0x1d3100`):
//!       non-null `pulReserved` -> `E_INVALIDARG`; `appsHR == 0` -> `S_OK`;
//!       uninitialized TLS (`gs:[0x30]+0x1758 == NULL`) -> `CO_E_NOTINITIALIZED`;
//!       no active server call (`[tls+0x38] == NULL`) -> `RPC_E_CALL_COMPLETE`
//!       (`0x80010117`); missing `CCtxCall` (`[call+0x80] == NULL`) ->
//!       `E_UNEXPECTED`; otherwise writes `appsHR` to `CCtxCall+0x7c` and
//!       returns `S_OK`.
//!     - When `pvReserved != NULL`, dereferences `pCall = *(CBaseCall**)pvReserved`:
//!       null `*pvReserved` or `appsHR == 0` -> `S_OK`; resolves `CCtxCall*`
//!       and writes `appsHR` to `CCtxCall+0x7c` (ignoring `pulReserved`).
//!     - `CCtxChnl::GetBuffer` (`0xd8d40`) -> `CreateClientCallObject` (`0x81154`)
//!       stores live client `CCtxCall` in `RPCOLEMESSAGE::reserved1`;
//!       `CCtxChnl::SendReceive` (`0x7f520`) installs a live server `CCtxCall`
//!       in `RPCOLEMESSAGE::reserved1` and TLS across `SYNCENTER` /
//!       `IRpcStubBuffer::Invoke` / `SYNCLEAVE`, then restores client
//!       `reserved1` and destroys the server `CCtxCall`; `CCtxChnl::FreeBuffer`
//!       (`0x80e90`) -> `FreeCallObject` (`0x80ec0`) frees client `CCtxCall`
//!       and clears `RPCOLEMESSAGE::reserved1`.
//!     - `CPolicySet::FillBuffer` (`0xe0994`, at `0xe0ad0` and `0xe0a61`) copies
//!       `CCtxCall+0x7c` into `CRpcCall+0x4c` and leave buffer header `+0x18`,
//!       and `CPolicySet::Notify` (`0xe0b10`, at `0xe0e86`) copies leave header
//!       `+0x18` into client `CRpcCall+0x4c`.
//!     - `CRpcCall` (`QueryInterface` `0x1f47a0`): primary `IID_ICall`
//!       `{000001d6-...}` (`??_7CRpcCall@@6BICall@@@` `0x280540`, 6 slots:
//!       `IUnknown` + `GetCallInfo` `0x150ba0` + `Nullify` `0x1f4630` +
//!       `GetServerHR` `0x1f4470`), secondary `IID_IRpcCall` `{000001c5-...}`
//!       (`??_7CRpcCall@@6BIRpcCall@@@` `0x280500`, `GetRpcOleMessage` `0xfe2f0`),
//!       secondary `IID_ICallInfo` `{000001dc-...}`
//!       (`??_7CRpcCall@@6BICallInfo@@@` `0x280520`, `GetCallSource` `0xfe2d0`).
//!   - Win11 `10.0.26100.863`: `DcomChannelSetHResult` ord `362`, RVA `0x1745b0`
//!     -> `0x5f900` (verified identical branches, error codes, and `CCtxCall+0x7c`).
//!
//! # Parent wiring
//! - `crates/win32-rt/src/misc/combase.rs`:
//!   - `pub(super) mod ctx171;`
//!   - `pub use ctx171::{CoCreateObjectInContext, CoPopServiceDomain, CoPushServiceDomain, DcomChannelSetHResult};`
//!   - `// @exports CoCreateObjectInContext CoPopServiceDomain CoPushServiceDomain DcomChannelSetHResult`
//!   - In `current_context_token()`:
//!     `ctx171::current_service_context_token().or_else(ctx171::default_apartment_context_token)`
//!   - In `CoGetObjectContext(iid, out)` (immediately after `write_null_out(out)`):
//!     `if let Some(hr) = ctx171::query_active_service_context(iid, out) { return hr; }`
//!   - In `CoGetDefaultContext(apartment, iid, out)`:
//!     replace `current_context_token()` with `ctx171::default_apartment_context_token()`.
//!   - In `set_proxy_apartment(mta: Option<bool>)`:
//!     if `mta.is_none()` call `ctx171::uninitialize_thread();`.
//!   - In `retire_apartment(id: ApartmentId)`:
//!     call `ctx171::uninitialize_apartment(id);`.
//! - `crates/win32-rt/src/misc/ole32.rs`:
//!   - In `create_resolved` (right after `builtin::create_instance`):
//!     `if let Some(hr) = super::combase::ctx171::create_instance(c, i, outer, out) { return hr; }`
//!   - In `cf_create_instance` (right after `builtin::known_class`):
//!     `if super::combase::ctx171::known_class(clsid) { return super::combase::ctx171::factory_create(clsid, riid.cast(), outer, ppv); }`
//!   - In `is_registered_com_class`:
//!     `|| super::combase::ctx171::known_class(crate::com::Guid::from_bytes(*clsid))`
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    current_apartment_id, interface, ole_tls, ApartmentId, CoCreateGuid, CoGetApartmentType,
    CoGetClassObject, CoGetPSClsid, CoTaskMemAlloc, CoTaskMemFree, APTTYPE_CURRENT, APTTYPE_MAINSTA,
    APTTYPE_MTA, APTTYPE_STA, CO_E_NOTINITIALIZED, IID_IContext, IID_IContextCallback,
    IID_INoMarshal, IID_IObjContext, REGDB_E_IIDNOTREG,
};
use crate::com::{guid, register_vtable_once, Guid, IID_IMarshal, IID_IUnknown};
use crate::misc::oleaut32::marshal::check;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_FALSE,
    S_OK,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::pin::Pin;
use std::ptr::{null_mut, write_unaligned};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

pub(in crate::misc) const CLSID_OBJECT_CONTEXT: Guid =
    guid("00000335-0000-0000-c000-000000000046");

const IID_IENUM_CONTEXT_PROPS: Guid = guid("000001c1-0000-0000-c000-000000000046");
const IID_IPOLICY: Guid = guid("000001c2-0000-0000-c000-000000000046");
const IID_IPOLICY_SET: Guid = guid("000001c3-0000-0000-c000-000000000046");
const IID_IPOLICY_MAKER: Guid = guid("000001c4-0000-0000-c000-000000000046");
const IID_IRPC_CALL: Guid = guid("000001c5-0000-0000-c000-000000000046");
const IID_ISTD_OBJECT_CONTEXT: Guid = guid("000001c9-0000-0000-c000-000000000046");
const IID_ISTD_WRAPPER: Guid = guid("000001ca-0000-0000-c000-000000000046");
const IID_ICOM_THREADING_INFO: Guid = guid("000001ce-0000-0000-c000-000000000046");
const IID_IMARSHAL2: Guid = guid("000001cf-0000-0000-c000-000000000046");
const IID_ICALL: Guid = guid("000001d6-0000-0000-c000-000000000046");
const IID_ICALL_INFO: Guid = guid("000001dc-0000-0000-c000-000000000046");
const IID_IGET_CONTEXT_ID: Guid = guid("000001dd-0000-0000-c000-000000000046");
const IID_ISTD_IDENTITY: Guid = guid("0000001b-0000-0000-c000-000000000046");
const IID_IPS_FACTORY_BUFFER: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");
const IID_IRPC_CHANNEL_BUFFER: Guid = guid("d5f56b60-593b-101a-b569-08002b2dbf7a");
const IID_IRPC_CHANNEL_BUFFER2: Guid = guid("594f31d0-7f19-11d0-b194-00a0c90dc8bf");

const CONTEXT_E_NOCONTEXT: HRESULT = 0x8004_E004u32 as i32;
const CO_E_OBJNOTCONNECTED: HRESULT = 0x8004_01FDu32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010Eu32 as i32;
const RPC_E_DISCONNECTED: HRESULT = 0x8001_0108u32 as i32;
const RPC_E_CALL_COMPLETE: HRESULT = 0x8001_0117u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const CLSCTX_INPROC_SERVER: u32 = 0x1;
const MSHCTX_CROSSCTX: u32 = 4;
const NDR_LOCAL_DATA_REPRESENTATION: u32 = 0x0000_0010;
const DCOM_PROTOCOL_VERSION: u32 = 0x0007_0005;

const CTXFLAG_FROZEN: u32 = 0x1;

// Retail CPolicySet::DeliverEvents / AddPolicy event masks (combase.dll 0x1344a8).
const CTXTYPE_CALL: u32 = 0x0001;
const CTXTYPE_ENTER: u32 = 0x0002;
const CTXTYPE_LEAVE: u32 = 0x0004;
const CTXTYPE_RETURN: u32 = 0x0008;
const CTXTYPE_VALID_MASK: u32 = CTXTYPE_CALL | CTXTYPE_ENTER | CTXTYPE_LEAVE | CTXTYPE_RETURN;

const CALLTYPE_SYNCCALL: u32 = 1;
const CALLTYPE_SYNCENTER: u32 = 2;
const CALLTYPE_SYNCLEAVE: u32 = 3;
const CALLTYPE_SYNCRETURN: u32 = 4;

const CALLSOURCE_CROSSCTX: u32 = 1;

// Bounded resource caps for registries, properties, policies, frames, and RPC buffers.
const MAX_OBJECT_CONTEXTS: usize = 4096;
const MAX_ENUM_PROPS: usize = 4096;
const MAX_POLICY_SETS: usize = 4096;
const MAX_CALL_OBJECTS: usize = 4096;
const MAX_CTX_CALLS: usize = 4096;
const MAX_CTX_CHANNELS: usize = 4096;
const MAX_WRAPPERS: usize = 4096;

const MAX_CONTEXT_PROPS: usize = 256;
const MAX_SERVICE_DOMAIN_DEPTH: usize = 128;
const MAX_CALLBACK_DEPTH: usize = 64;
const MAX_ACTIVE_SERVER_CALLS: usize = 64;
const MAX_POLICIES_PER_SET: usize = 64;
const MAX_IFACES_PER_WRAPPER: usize = 64;
const MAX_CTX_ENTRIES_PER_WRAPPER: usize = 128;

const MAX_CTX_CHANNEL_BUFFER: usize = 16 * 1024 * 1024;
const MAX_BUFFERS_PER_CHANNEL: usize = 64;
const MAX_TOTAL_CHANNEL_BUFFER_BYTES: usize = 32 * 1024 * 1024;
const MAX_GLOBAL_CHANNEL_BUFFER_BYTES: usize = 64 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
struct ContextProperty {
    policy_id: Guid,
    flags: u32,
    _pad: u32,
    p_unk: *mut c_void,
}

const _: () = {
    assert!(size_of::<ContextProperty>() == 32);
    assert!(offset_of!(ContextProperty, flags) == 16);
    assert!(offset_of!(ContextProperty, p_unk) == 24);
};

#[repr(C)]
#[derive(Clone, Copy)]
struct RpcOleMessage {
    reserved1: *mut c_void,
    data_representation: u32,
    _pad0: u32,
    buffer: *mut c_void,
    cb_buffer: u32,
    i_method: u32,
    reserved2: [*mut c_void; 5],
    rpc_flags: u32,
    _pad1: u32,
}

const _: () = {
    assert!(size_of::<RpcOleMessage>() == 80);
    assert!(offset_of!(RpcOleMessage, data_representation) == 8);
    assert!(offset_of!(RpcOleMessage, buffer) == 16);
    assert!(offset_of!(RpcOleMessage, cb_buffer) == 24);
    assert!(offset_of!(RpcOleMessage, i_method) == 28);
    assert!(offset_of!(RpcOleMessage, reserved2) == 32);
    assert!(offset_of!(RpcOleMessage, rpc_flags) == 72);
};

// ---------------------------------------------------------------------------
// Guest-visible vtable-only shells (zero private data exposed to guest code)
// ---------------------------------------------------------------------------

#[repr(C)]
struct GuestObjectContextShell {
    vtbl_obj_context: *const usize,
    vtbl_callback: *const usize,
    vtbl_threading: *const usize,
    vtbl_ctx_id: *const usize,
}

#[repr(C)]
struct EnumContextPropsShell {
    vtbl: *const usize,
}

#[repr(C)]
struct PolicyCallShell {
    vtbl_call: *const usize,
    vtbl_rpc_call: *const usize,
    vtbl_call_info: *const usize,
}

#[repr(C)]
struct PolicySetShell {
    vtbl: *const usize,
}

#[repr(C)]
struct CtxChannelShell {
    vtbl: *const usize,
}

#[repr(C)]
struct StdWrapperShell {
    vtbl: *const usize,
}

const _: () = {
    assert!(size_of::<GuestObjectContextShell>() == 4 * size_of::<usize>());
    assert!(size_of::<EnumContextPropsShell>() == size_of::<usize>());
    assert!(size_of::<PolicyCallShell>() == 3 * size_of::<usize>());
    assert!(size_of::<PolicySetShell>() == size_of::<usize>());
    assert!(size_of::<CtxChannelShell>() == size_of::<usize>());
    assert!(size_of::<StdWrapperShell>() == size_of::<usize>());
};

pub(super) struct PinnedShell<S>(Pin<Box<std::cell::UnsafeCell<S>>>);

// SAFETY: Every shell struct S stores only immutable static vtable pointers
// (`*const usize`). The allocation remains heap-pinned for the entire lifetime
// of the enclosing `Arc<State>`, and Rust code never reads private state from it.
unsafe impl<S> Send for PinnedShell<S> {}
unsafe impl<S> Sync for PinnedShell<S> {}

impl<S> PinnedShell<S> {
    pub(super) fn new(shell: S) -> (Self, usize) {
        let pinned = Self(Box::pin(std::cell::UnsafeCell::new(shell)));
        let addr = pinned.0.get() as usize;
        (pinned, addr)
    }
}

// ---------------------------------------------------------------------------
// Bounded pinned live identity registries (resurrection-proof, no drop-under-lock)
// ---------------------------------------------------------------------------

struct LiveEntry<T> {
    refs: u32,
    state: Arc<T>,
}

struct LiveRegistry<T> {
    max_entries: usize,
    entries: Mutex<HashMap<usize, LiveEntry<T>>>,
}

impl<T> LiveRegistry<T> {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn insert(&self, ptr: usize, state: Arc<T>) -> Result<(), HRESULT> {
        let (res, rejected) = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= self.max_entries {
                (Err(E_OUTOFMEMORY), Some(state))
            } else if map.try_reserve(1).is_err() {
                (Err(E_OUTOFMEMORY), Some(state))
            } else if map.contains_key(&ptr) {
                (Err(E_UNEXPECTED), Some(state))
            } else {
                map.insert(ptr, LiveEntry { refs: 1, state });
                (Ok(()), None)
            }
        };
        drop(rejected);
        res
    }

    fn is_live(&self, ptr: usize) -> bool {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&ptr).is_some_and(|e| e.refs > 0)
    }

    fn get(&self, ptr: usize) -> Option<Arc<T>> {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&ptr)
            .filter(|e| e.refs > 0)
            .map(|e| Arc::clone(&e.state))
    }

    fn add_ref(&self, ptr: usize) -> u32 {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&ptr) else {
            return 0;
        };
        if entry.refs == 0 {
            return 0;
        }
        entry.refs = entry.refs.saturating_add(1);
        entry.refs
    }

    fn acquire_com_ref(&self, ptr: usize) -> Option<(Arc<T>, u32)> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get_mut(&ptr)?;
        if entry.refs == 0 {
            return None;
        }
        let next = entry.refs.checked_add(1)?;
        entry.refs = next;
        Some((Arc::clone(&entry.state), next))
    }

    fn release(&self, ptr: usize) -> (u32, Option<Arc<T>>) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&ptr) else {
            return (0, None);
        };
        if entry.refs == u32::MAX {
            return (u32::MAX, None);
        }
        if entry.refs <= 1 {
            let removed = map.remove(&ptr);
            (0, removed.map(|e| e.state))
        } else {
            entry.refs -= 1;
            (entry.refs, None)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WrapperKeyBinding {
    Active(usize),
    Reactivating(usize),
}

impl WrapperKeyBinding {
    #[inline]
    fn ptr(self) -> usize {
        match self {
            Self::Active(p) | Self::Reactivating(p) => p,
        }
    }
}

struct WrapperRegistryInner {
    live: HashMap<usize, LiveEntry<StdWrapperState>>,
    by_key: HashMap<(usize, usize), WrapperKeyBinding>,
}

struct WrapperRegistry {
    max_entries: usize,
    inner: Mutex<WrapperRegistryInner>,
}

impl WrapperRegistry {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            inner: Mutex::new(WrapperRegistryInner {
                live: HashMap::new(),
                by_key: HashMap::new(),
            }),
        }
    }

    fn is_live(&self, ptr: usize) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.live.get(&ptr).is_some_and(|e| e.refs > 0)
    }

    fn get(&self, ptr: usize) -> Option<Arc<StdWrapperState>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .live
            .get(&ptr)
            .filter(|e| e.refs > 0)
            .map(|e| Arc::clone(&e.state))
    }

    fn add_ref(&self, ptr: usize) -> u32 {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = inner.live.get_mut(&ptr) else {
            return 0;
        };
        if entry.refs == 0 {
            return 0;
        }
        entry.refs = entry.refs.saturating_add(1);
        entry.refs
    }

    fn acquire_com_ref(&self, ptr: usize) -> Option<(Arc<StdWrapperState>, u32)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry = inner.live.get_mut(&ptr)?;
        if entry.refs == 0 {
            return None;
        }
        let next = entry.refs.checked_add(1)?;
        entry.refs = next;
        Some((Arc::clone(&entry.state), next))
    }

    fn acquire_by_key(&self, key: (usize, usize)) -> Result<Option<Arc<StdWrapperState>>, HRESULT> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&binding) = inner.by_key.get(&key) {
            let ptr = binding.ptr();
            if let Some(entry) = inner.live.get_mut(&ptr) {
                if entry.refs > 0 && !entry.state.disconnected.load(Ordering::Acquire) {
                    return match binding {
                        WrapperKeyBinding::Active(_) => {
                            let next = entry.refs.checked_add(1).ok_or(E_OUTOFMEMORY)?;
                            entry.refs = next;
                            Ok(Some(Arc::clone(&entry.state)))
                        }
                        WrapperKeyBinding::Reactivating(_) => Err(RPC_E_DISCONNECTED),
                    };
                }
            }
            inner.by_key.remove(&key);
        }
        if inner.live.len() >= self.max_entries {
            return Err(E_OUTOFMEMORY);
        }
        Ok(None)
    }

    fn insert_or_acquire(
        &self,
        key: (usize, usize),
        candidate: Arc<StdWrapperState>,
    ) -> Result<(Arc<StdWrapperState>, bool), HRESULT> {
        let (res, dropped) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut existing_res = None;
            if let Some(&binding) = inner.by_key.get(&key) {
                let ptr = binding.ptr();
                if let Some(entry) = inner.live.get_mut(&ptr) {
                    if entry.refs > 0 && !entry.state.disconnected.load(Ordering::Acquire) {
                        existing_res = Some(match binding {
                            WrapperKeyBinding::Active(_) => match entry.refs.checked_add(1) {
                                Some(next) => {
                                    entry.refs = next;
                                    Ok((Arc::clone(&entry.state), false))
                                }
                                None => Err(E_OUTOFMEMORY),
                            },
                            WrapperKeyBinding::Reactivating(_) => Err(RPC_E_DISCONNECTED),
                        });
                    }
                }
                if existing_res.is_none() {
                    inner.by_key.remove(&key);
                }
            }
            if let Some(existing) = existing_res {
                (existing, Some(candidate))
            } else if inner.live.len() >= self.max_entries
                || inner.live.try_reserve(1).is_err()
                || inner.by_key.try_reserve(1).is_err()
            {
                (Err(E_OUTOFMEMORY), Some(candidate))
            } else {
                let ptr = candidate.base_ptr;
                if inner.live.contains_key(&ptr) {
                    (Err(E_UNEXPECTED), Some(candidate))
                } else {
                    match super::light187::register_wrapper_locked(
                        key.0,
                        key.1,
                        candidate.apartment,
                        ptr,
                    ) {
                        Ok(()) => {
                            inner.live.insert(
                                ptr,
                                LiveEntry {
                                    refs: 1,
                                    state: Arc::clone(&candidate),
                                },
                            );
                            inner.by_key.insert(key, WrapperKeyBinding::Active(ptr));
                            (Ok((candidate, true)), None)
                        }
                        Err(hr) => (Err(hr), Some(candidate)),
                    }
                }
            }
        };
        drop(dropped);
        res
    }

    fn remove_matching_keys(
        by_key: &mut HashMap<(usize, usize), WrapperKeyBinding>,
        ctx: usize,
        ptr: usize,
        unks: [usize; 3],
    ) {
        for unk in unks {
            if unk != 0 {
                let key = (unk, ctx);
                if by_key.get(&key).map(|b| b.ptr()) == Some(ptr) {
                    by_key.remove(&key);
                }
            }
        }
    }

    fn disconnect_and_detach_wrapper(&self, state: &StdWrapperState) {
        let dead_id = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (dead_id, srv_key, pend_key) =
                super::light187::detach_wrapper_locked(state.base_ptr);
            let canon = state.canonical_unk.load(Ordering::Acquire);
            Self::remove_matching_keys(
                &mut inner.by_key,
                state.server_ctx_ptr,
                state.base_ptr,
                [canon, srv_key, pend_key],
            );
            dead_id
        };
        drop(dead_id);
    }

    fn release(&self, ptr: usize) -> (u32, Option<Arc<StdWrapperState>>) {
        let (rem, removed, dead_id) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = inner.live.get_mut(&ptr) else {
                return (0, None);
            };
            if entry.refs == u32::MAX {
                return (u32::MAX, None);
            }
            if entry.refs <= 1 {
                let removed = inner.live.remove(&ptr).map(|e| e.state);
                let (dead_id, srv_key, pend_key) = super::light187::detach_wrapper_locked(ptr);
                if let Some(ref state) = removed {
                    let canon = state.canonical_unk.load(Ordering::Acquire);
                    Self::remove_matching_keys(
                        &mut inner.by_key,
                        state.server_ctx_ptr,
                        ptr,
                        [canon, srv_key, pend_key],
                    );
                }
                (0, removed, dead_id)
            } else {
                entry.refs -= 1;
                (entry.refs, None, None)
            }
        };
        drop(dead_id);
        (rem, removed)
    }

    fn snapshot_for_apartment(&self, id: ApartmentId) -> Vec<Arc<StdWrapperState>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .live
            .values()
            .filter(|e| e.refs > 0 && e.state.apartment == id)
            .map(|e| Arc::clone(&e.state))
            .collect()
    }
}

/// RAII wrapper pin acquired under `WRAPPERS` lock and released strictly outside
/// all internal locks via `std_wrapper_release_ptr`.
pub(super) struct PinnedWrapper(Option<Arc<StdWrapperState>>);

impl Drop for PinnedWrapper {
    fn drop(&mut self) {
        if let Some(state) = self.0.take() {
            let base = state.base_ptr;
            unsafe {
                std_wrapper_release_ptr(base);
            }
            drop(state);
        }
    }
}

/// Guard holding the Level-1 `WRAPPERS` lock for atomic dual-registry
/// coordination with `light187::REGISTRY` (Level 2).
pub(super) struct WrapperRegistryHandle<'a> {
    inner: MutexGuard<'a, WrapperRegistryInner>,
}

impl<'a> WrapperRegistryHandle<'a> {
    pub(super) fn pin_live_wrapper(&mut self, ptr: usize) -> Result<PinnedWrapper, HRESULT> {
        let Some(entry) = self.inner.live.get_mut(&ptr) else {
            return Err(CO_E_OBJNOTCONNECTED);
        };
        if entry.refs == 0 || entry.state.disconnected.load(Ordering::Acquire) {
            return Err(CO_E_OBJNOTCONNECTED);
        }
        let next = entry.refs.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        entry.refs = next;
        Ok(PinnedWrapper(Some(Arc::clone(&entry.state))))
    }

    pub(super) fn remove_key_if_matches(&mut self, key: (usize, usize), ptr: usize) {
        if self.inner.by_key.get(&key).map(|b| b.ptr()) == Some(ptr) {
            self.inner.by_key.remove(&key);
        }
    }

    pub(super) fn clear_canonical_unk(&self, ptr: usize) {
        if let Some(entry) = self.inner.live.get(&ptr) {
            entry.state.canonical_unk.store(0, Ordering::Release);
        }
    }

    pub(super) fn has_live_key(&mut self, key: (usize, usize)) -> bool {
        if let Some(&binding) = self.inner.by_key.get(&key) {
            let ptr = binding.ptr();
            let live = self
                .inner
                .live
                .get(&ptr)
                .is_some_and(|e| e.refs > 0 && !e.state.disconnected.load(Ordering::Acquire));
            if live {
                return true;
            }
            self.inner.by_key.remove(&key);
        }
        false
    }

    pub(super) fn try_reserve_key(&mut self) -> Result<(), HRESULT> {
        self.inner.by_key.try_reserve(1).map_err(|_| E_OUTOFMEMORY)
    }

    pub(super) fn insert_reactivating_key(&mut self, key: (usize, usize), ptr: usize) {
        self.inner
            .by_key
            .insert(key, WrapperKeyBinding::Reactivating(ptr));
    }

    pub(super) fn get_live_server_unk(&self, ptr: usize) -> Option<Arc<CheckedComRef>> {
        let entry = self.inner.live.get(&ptr)?;
        if entry.refs == 0 || entry.state.disconnected.load(Ordering::Acquire) {
            return None;
        }
        let inner = entry.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected || inner.deactivated {
            return None;
        }
        let guard = entry
            .state
            .server_unk
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(Arc::clone)
    }

    pub(super) fn commit_reactivate_wrapper(
        &mut self,
        ptr: usize,
        canon_raw: usize,
        held_unk: Arc<CheckedComRef>,
    ) -> Result<(), Arc<CheckedComRef>> {
        let Some(entry) = self.inner.live.get(&ptr) else {
            return Err(held_unk);
        };
        if entry.refs == 0 || entry.state.disconnected.load(Ordering::Acquire) {
            return Err(held_unk);
        }
        let ctx = entry.state.server_ctx_ptr;
        if self
            .inner
            .by_key
            .get(&(canon_raw, ctx))
            .is_none_or(|b| *b != WrapperKeyBinding::Reactivating(ptr))
        {
            return Err(held_unk);
        }
        {
            let mut inner = entry.state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disconnected || !inner.deactivated {
                return Err(held_unk);
            }
            let mut srv_guard = entry
                .state
                .server_unk
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if srv_guard.is_some() {
                return Err(held_unk);
            }
            *srv_guard = Some(held_unk);
            inner.deactivated = false;
            inner.server_epoch = inner.server_epoch.wrapping_add(1);
            entry.state.canonical_unk.store(canon_raw, Ordering::Release);
        }
        if let Some(slot) = self.inner.by_key.get_mut(&(canon_raw, ctx)) {
            *slot = WrapperKeyBinding::Active(ptr);
        }
        Ok(())
    }
}

/// Runs `f` while holding the Level-1 `WRAPPERS` lock.
pub(super) fn with_wrappers_locked<R>(f: impl FnOnce(&mut WrapperRegistryHandle<'_>) -> R) -> R {
    let mut handle = WrapperRegistryHandle {
        inner: WRAPPERS.inner.lock().unwrap_or_else(|e| e.into_inner()),
    };
    f(&mut handle)
}

static OBJECT_CONTEXTS: LazyLock<LiveRegistry<GuestContextState>> =
    LazyLock::new(|| LiveRegistry::new(MAX_OBJECT_CONTEXTS));
static ENUM_PROPS: LazyLock<LiveRegistry<EnumContextPropsState>> =
    LazyLock::new(|| LiveRegistry::new(MAX_ENUM_PROPS));
static POLICY_SETS: LazyLock<LiveRegistry<PolicySetState>> =
    LazyLock::new(|| LiveRegistry::new(MAX_POLICY_SETS));
static CALL_OBJECTS: LazyLock<LiveRegistry<PolicyCallState>> =
    LazyLock::new(|| LiveRegistry::new(MAX_CALL_OBJECTS));
static CTX_CHANNELS: LazyLock<LiveRegistry<CtxChannelState>> =
    LazyLock::new(|| LiveRegistry::new(MAX_CTX_CHANNELS));
static WRAPPERS: LazyLock<WrapperRegistry> = LazyLock::new(|| WrapperRegistry::new(MAX_WRAPPERS));

static GLOBAL_CHANNEL_BUFFER_BYTES: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Private live CCtxCall registry (monotonic non-reused opaque handles)
// ---------------------------------------------------------------------------

static NEXT_CHANNEL_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CTX_CALL_TOKEN: AtomicU64 = AtomicU64::new(1);

// Non-zero, 8-byte aligned, monotonically unique opaque CCtxCall tokens
// (never dereferenced as pointers and immune to allocator address reuse).
const CTX_CALL_TOKEN_BASE: u64 = 0x0000_7C43_0000_0000;

fn next_channel_id() -> u64 {
    NEXT_CHANNEL_ID.fetch_add(1, Ordering::Relaxed)
}

fn next_ctx_call_token() -> Result<usize, HRESULT> {
    let seq = NEXT_CTX_CALL_TOKEN
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n <= (u64::MAX - CTX_CALL_TOKEN_BASE) / 8).then(|| n + 1)
        })
        .map_err(|_| E_OUTOFMEMORY)?;
    let tok = CTX_CALL_TOKEN_BASE + seq * 8;
    usize::try_from(tok).map_err(|_| E_OUTOFMEMORY)
}

struct CtxCallState {
    token: usize,
    channel_id: u64,
    active: AtomicBool,
    // Retail CCtxCall+0x7c (_hrServer), written by DcomChannelSetHResult and
    // read by CPolicySet::FillBuffer (0xe0ad0) -> CRpcCall::GetServerHR (0x1f4470).
    server_hr: Mutex<HRESULT>,
}

impl CtxCallState {
    fn set_server_hr(&self, hr: HRESULT) {
        *self.server_hr.lock().unwrap_or_else(|e| e.into_inner()) = hr;
    }

    fn get_server_hr(&self) -> HRESULT {
        *self.server_hr.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct CtxCallRegistry {
    max_entries: usize,
    entries: Mutex<HashMap<usize, Arc<CtxCallState>>>,
}

impl CtxCallRegistry {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn create(&self, channel_id: u64) -> Result<Arc<CtxCallState>, HRESULT> {
        let token = next_ctx_call_token()?;
        let state = Arc::new(CtxCallState {
            token,
            channel_id,
            active: AtomicBool::new(true),
            server_hr: Mutex::new(S_OK),
        });
        let (res, rejected) = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= self.max_entries || map.try_reserve(1).is_err() {
                (Err(E_OUTOFMEMORY), Some(state))
            } else if map.contains_key(&token) {
                (Err(E_UNEXPECTED), Some(state))
            } else {
                map.insert(token, Arc::clone(&state));
                (Ok(state), None)
            }
        };
        drop(rejected);
        res
    }

    fn get_active(&self, token: usize) -> Option<Arc<CtxCallState>> {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&token)
            .filter(|c| c.active.load(Ordering::Acquire))
            .map(Arc::clone)
    }

    // Serialize the write with retirement. A successful lookup alone cannot
    // guarantee that the channel is still dispatching when we store the HR.
    fn update_hr(&self, token: usize, hr: HRESULT) -> bool {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(call) = map.get(&token) else { return false };
        call.set_server_hr(hr);
        true
    }

    fn retire(&self, token: usize) {
        let removed = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let item = map.remove(&token);
            if let Some(ref call) = item {
                call.active.store(false, Ordering::Release);
            }
            item
        };
        drop(removed);
    }
}

static CTX_CALLS: LazyLock<CtxCallRegistry> =
    LazyLock::new(|| CtxCallRegistry::new(MAX_CTX_CALLS));

// ---------------------------------------------------------------------------
// Checked unaligned memory, runtime COM & executable guest method validation
// ---------------------------------------------------------------------------

#[inline]
pub(super) unsafe fn read_guid_checked(p: *const Guid) -> Option<Guid> {
    if p.is_null() || check(p.cast(), size_of::<Guid>(), false).is_err() {
        return None;
    }
    Some(p.read_unaligned())
}

#[inline]
pub(super) unsafe fn clear_out_ptr(out: *mut *mut c_void) -> Result<(), HRESULT> {
    if out.is_null() || check(out.cast(), size_of::<*mut c_void>(), true).is_err() {
        return Err(E_POINTER);
    }
    write_unaligned(out, null_mut());
    Ok(())
}

#[inline]
pub(super) unsafe fn write_out_ptr(out: *mut *mut c_void, value: *mut c_void) -> Result<(), HRESULT> {
    if out.is_null() || check(out.cast(), size_of::<*mut c_void>(), true).is_err() {
        return Err(E_POINTER);
    }
    write_unaligned(out, value);
    Ok(())
}

#[inline]
unsafe fn write_u32_checked(out: *mut u32, value: u32) -> Result<(), HRESULT> {
    if out.is_null() || check(out.cast(), size_of::<u32>(), true).is_err() {
        return Err(E_INVALIDARG);
    }
    write_unaligned(out, value);
    Ok(())
}

#[inline]
unsafe fn write_i32_checked(out: *mut i32, value: i32) -> Result<(), HRESULT> {
    if out.is_null() || check(out.cast(), size_of::<i32>(), true).is_err() {
        return Err(E_INVALIDARG);
    }
    write_unaligned(out, value);
    Ok(())
}

#[inline]
unsafe fn write_guid_checked(out: *mut Guid, value: Guid) -> Result<(), HRESULT> {
    if out.is_null() || check(out.cast(), size_of::<Guid>(), true).is_err() {
        return Err(E_POINTER);
    }
    write_unaligned(out, value);
    Ok(())
}

fn runtime_image_base() -> usize {
    static BASE: OnceLock<usize> = OnceLock::new();
    *BASE.get_or_init(|| unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(guest_ctx_qi as *const () as *const c_void, &mut info) != 0 {
            info.dli_fbase as usize
        } else {
            0
        }
    })
}

fn is_in_runtime_image(addr: usize) -> bool {
    let base = runtime_image_base();
    if base == 0 || addr == 0 {
        return false;
    }
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        libc::dladdr(addr as *const c_void, &mut info) != 0 && info.dli_fbase as usize == base
    }
}

fn is_default_context_token(ptr: usize) -> bool {
    if ptr == 0 {
        return false;
    }
    if ptr == *super::MTA_CONTEXT_TOKEN {
        return true;
    }
    if super::STA_CONTEXT_TOKEN
        .try_with(|token| token.0 == ptr)
        .unwrap_or(false)
    {
        return true;
    }
    super::MAIN_STA_TOKEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|tok| tok.0 == ptr)
}

fn is_default_context_callback(ptr: usize) -> bool {
    ptr.checked_sub(offset_of!(super::ContextObj, vtbl_callback))
        .is_some_and(is_default_context_token)
}

fn is_spliced_internal_com_target(target: usize) -> bool {
    let matches_slice = |s: &[usize]| s.contains(&target);
    GUEST_CTX_OBJ_VTBL.get().is_some_and(|v| matches_slice(v))
        || GUEST_CTX_CB_VTBL.get().is_some_and(|v| matches_slice(v))
        || GUEST_CTX_THD_VTBL.get().is_some_and(|v| matches_slice(v))
        || GUEST_CTX_ID_VTBL.get().is_some_and(|v| matches_slice(v))
        || ENUM_PROPS_VTBL.get().is_some_and(|v| matches_slice(v))
        || POLICY_CALL_VTBL.get().is_some_and(|v| matches_slice(v))
        || POLICY_RPC_CALL_VTBL.get().is_some_and(|v| matches_slice(v))
        || POLICY_CALL_INFO_VTBL.get().is_some_and(|v| matches_slice(v))
        || POLICY_SET_VTBL.get().is_some_and(|v| matches_slice(v))
        || CTX_CHANNEL_VTBL.get().is_some_and(|v| matches_slice(v))
        || STD_WRAPPER_VTBL.get().is_some_and(|v| matches_slice(v))
        || super::OBJ_CONTEXT_VTBL
            .get()
            .is_some_and(|v| matches_slice(v))
        || super::CONTEXT_CALLBACK_VTBL
            .get()
            .is_some_and(|v| matches_slice(v))
        || super::light187::is_internal_vtable_target(target)
}

fn check_known_runtime_com_vtable(
    obj: usize,
    vtbl: *const usize,
    slot: usize,
) -> Option<Result<usize, HRESULT>> {
    if let Some(table) = GUEST_CTX_OBJ_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && OBJECT_CONTEXTS.is_live(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = GUEST_CTX_CB_VTBL.get() {
        if vtbl == table.as_ptr() {
            let live = obj
                .checked_sub(offset_of!(GuestObjectContextShell, vtbl_callback))
                .is_some_and(|base| OBJECT_CONTEXTS.is_live(base));
            return Some(if slot < table.len() && live {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = GUEST_CTX_THD_VTBL.get() {
        if vtbl == table.as_ptr() {
            let live = obj
                .checked_sub(offset_of!(GuestObjectContextShell, vtbl_threading))
                .is_some_and(|base| OBJECT_CONTEXTS.is_live(base));
            return Some(if slot < table.len() && live {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = GUEST_CTX_ID_VTBL.get() {
        if vtbl == table.as_ptr() {
            let live = obj
                .checked_sub(offset_of!(GuestObjectContextShell, vtbl_ctx_id))
                .is_some_and(|base| OBJECT_CONTEXTS.is_live(base));
            return Some(if slot < table.len() && live {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = ENUM_PROPS_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && ENUM_PROPS.is_live(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = POLICY_CALL_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && CALL_OBJECTS.is_live(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = POLICY_RPC_CALL_VTBL.get() {
        if vtbl == table.as_ptr() {
            let live = obj
                .checked_sub(offset_of!(PolicyCallShell, vtbl_rpc_call))
                .is_some_and(|base| CALL_OBJECTS.is_live(base));
            return Some(if slot < table.len() && live {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = POLICY_CALL_INFO_VTBL.get() {
        if vtbl == table.as_ptr() {
            let live = obj
                .checked_sub(offset_of!(PolicyCallShell, vtbl_call_info))
                .is_some_and(|base| CALL_OBJECTS.is_live(base));
            return Some(if slot < table.len() && live {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = POLICY_SET_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && POLICY_SETS.is_live(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = CTX_CHANNEL_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && CTX_CHANNELS.is_live(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = STD_WRAPPER_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && WRAPPERS.is_live(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = super::OBJ_CONTEXT_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && is_default_context_token(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(table) = super::CONTEXT_CALLBACK_VTBL.get() {
        if vtbl == table.as_ptr() {
            return Some(if slot < table.len() && is_default_context_callback(obj) {
                Ok(table[slot])
            } else {
                Err(E_POINTER)
            });
        }
    }
    if let Some(known) = super::light187::check_known_vtable(obj, vtbl, slot) {
        return Some(known);
    }
    None
}

/// Validates a direct `PFNCONTEXTCALL` callback function pointer.
///
/// Under guest execution (`has_guest_dispatcher()`), strictly accepts only
/// live executable guest PE code or committed executable guest VM pages.
/// In host unit tests without a guest dispatcher, accepts executable functions
/// inside the runtime/test binary image (never host dylibs or non-executable data).
fn validate_callback_fn(target: usize) -> Result<usize, HRESULT> {
    if target == 0 {
        return Err(E_POINTER);
    }
    if crate::has_guest_dispatcher() {
        if crate::unwind::is_validated_guest_callback_target(target)
            && crate::kernel32::threadpool::valid_callback(target)
        {
            return Ok(target);
        }
        return Err(E_POINTER);
    }
    if !is_spliced_internal_com_target(target)
        && is_in_runtime_image(target)
        && crate::kernel32::threadpool::valid_callback(target)
        && interface::validate_function(target).is_ok()
    {
        return Ok(target);
    }
    Err(E_POINTER)
}

/// Validates a COM interface method at `obj->lpVtbl[slot]`.
///
/// Accepts:
/// 1. Checked live `ctx171` / `combase` runtime COM objects matching their exact
///    static vtable and slot bounds.
/// 2. Executable guest COM methods in live guest PE `.text` or committed
///    executable guest VM (`is_validated_guest_callback_target` + `valid_callback`).
/// 3. Other checked runtime COM methods inside the `win32-rt` image registered
///    for dispatch (never host dylibs, unregistered host text, spliced internal
///    context methods, or non-executable data).
unsafe fn checked_com_method(obj: *mut c_void, slot: usize) -> Result<usize, HRESULT> {
    if obj.is_null() || check(obj.cast(), size_of::<usize>(), false).is_err() {
        return Err(E_POINTER);
    }
    let vtbl = obj.cast::<*const usize>().read_unaligned();
    let len = slot
        .checked_add(1)
        .and_then(|n| n.checked_mul(size_of::<usize>()))
        .ok_or(E_POINTER)?;
    if vtbl.is_null() || check(vtbl.cast(), len, false).is_err() {
        return Err(E_POINTER);
    }
    if let Some(known) = check_known_runtime_com_vtable(obj as usize, vtbl, slot) {
        return known;
    }
    let target = vtbl.add(slot).read_unaligned();
    if target == 0 {
        return Err(E_NOTIMPL);
    }
    // Reject forged vtables splicing our internal ctx171/ContextObj methods.
    if is_spliced_internal_com_target(target) {
        return Err(E_POINTER);
    }
    if crate::unwind::is_validated_guest_callback_target(target)
        && crate::kernel32::threadpool::valid_callback(target)
    {
        return if cfg!(target_arch = "x86_64") || crate::has_guest_dispatcher() {
            Ok(target)
        } else {
            Err(E_POINTER)
        };
    }
    if is_in_runtime_image(target) && interface::validate_function(target).is_ok() {
        return Ok(target);
    }
    Err(E_POINTER)
}

#[inline]
pub(super) unsafe fn is_valid_interface(ptr: *mut c_void) -> bool {
    !ptr.is_null()
        && checked_com_method(ptr, 0).is_ok()
        && checked_com_method(ptr, 1).is_ok()
        && checked_com_method(ptr, 2).is_ok()
}

unsafe fn checked_call_method(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> Result<HRESULT, HRESULT> {
    let target = checked_com_method(obj, slot)?;
    Ok(crate::call_guest8(target, obj as u64, a1, a2, a3, a4, a5, 0, 0) as HRESULT)
}

unsafe fn checked_add_ref(obj: *mut c_void) -> Result<u32, HRESULT> {
    let target = checked_com_method(obj, 1)?;
    Ok(crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0) as u32)
}

unsafe fn checked_release(obj: *mut c_void) {
    if !obj.is_null() {
        if let Ok(target) = checked_com_method(obj, 2) {
            let _ = crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

/// RAII wrapper around a COM interface pointer whose `Release` always rechecks
/// the vtable and method target via `checked_release`.
pub(super) struct CheckedComRef(usize);

impl CheckedComRef {
    fn from_retained(ptr: *mut c_void) -> Self {
        debug_assert!(!ptr.is_null());
        Self(ptr as usize)
    }

    pub(super) unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        let add_ref = checked_com_method(ptr, 1)?;
        checked_com_method(ptr, 2)?;
        let _ = crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(ptr as usize))
    }

    #[inline]
    pub(super) fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    #[inline]
    pub(super) fn as_usize(&self) -> usize {
        self.0
    }

    #[inline]
    pub(super) fn into_raw(self) -> *mut c_void {
        let p = self.0 as *mut c_void;
        std::mem::forget(self);
        p
    }
}

impl Drop for CheckedComRef {
    fn drop(&mut self) {
        unsafe {
            checked_release(self.0 as *mut c_void);
        }
    }
}

pub(super) unsafe fn checked_query(obj: *mut c_void, iid: &Guid) -> Result<CheckedComRef, HRESULT> {
    let target = checked_com_method(obj, 0)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        target,
        obj as u64,
        (iid as *const Guid) as u64,
        (&mut out as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr != S_OK || out.is_null() {
        return Err(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    if checked_com_method(out, 2).is_err() {
        return Err(E_POINTER);
    }
    Ok(CheckedComRef::from_retained(out))
}

// ---------------------------------------------------------------------------
// Apartment & thread-local active context / service-domain stack
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum ContextTarget {
    Guest(Arc<GuestContextState>),
    Default(usize),
}

impl ContextTarget {
    fn ptr(&self) -> usize {
        match self {
            Self::Guest(s) => s.base_ptr,
            Self::Default(p) => *p,
        }
    }

    fn try_acquire_owned(&self) -> Result<OwnedContextRef, HRESULT> {
        match self {
            Self::Guest(s) => {
                let (state, _) = OBJECT_CONTEXTS
                    .acquire_com_ref(s.base_ptr)
                    .ok_or(E_INVALIDARG)?;
                Ok(OwnedContextRef::guest(state))
            }
            Self::Default(p) => {
                if !is_default_context_token(*p) {
                    return Err(E_INVALIDARG);
                }
                unsafe {
                    super::context_add_ref(*p as *mut super::ContextObj);
                }
                Ok(OwnedContextRef::default_ctx(*p))
            }
        }
    }
}

enum OwnedContextInner {
    Guest(Arc<GuestContextState>),
    Default(usize),
}

struct OwnedContextRef(Option<OwnedContextInner>);

impl OwnedContextRef {
    fn guest(state: Arc<GuestContextState>) -> Self {
        Self(Some(OwnedContextInner::Guest(state)))
    }

    fn default_ctx(ptr: usize) -> Self {
        Self(Some(OwnedContextInner::Default(ptr)))
    }

    fn ptr(&self) -> usize {
        match self.0.as_ref() {
            Some(OwnedContextInner::Guest(s)) => s.base_ptr,
            Some(OwnedContextInner::Default(p)) => *p,
            None => 0,
        }
    }

    fn guest_base(&self) -> Option<usize> {
        match self.0.as_ref() {
            Some(OwnedContextInner::Guest(s)) => Some(s.base_ptr),
            _ => None,
        }
    }

    fn to_target(&self) -> Option<ContextTarget> {
        match self.0.as_ref() {
            Some(OwnedContextInner::Guest(s)) => Some(ContextTarget::Guest(Arc::clone(s))),
            Some(OwnedContextInner::Default(p)) => Some(ContextTarget::Default(*p)),
            None => None,
        }
    }

    fn try_clone_owned(&self) -> Result<Self, HRESULT> {
        self.to_target()
            .ok_or(E_INVALIDARG)?
            .try_acquire_owned()
    }

    fn into_raw(mut self) -> *mut c_void {
        match self.0.take() {
            Some(OwnedContextInner::Guest(state)) => {
                let ptr = state.base_ptr as *mut c_void;
                drop(state);
                ptr
            }
            Some(OwnedContextInner::Default(ptr)) => ptr as *mut c_void,
            None => null_mut(),
        }
    }
}

impl Drop for OwnedContextRef {
    fn drop(&mut self) {
        match self.0.take() {
            Some(OwnedContextInner::Guest(state)) => {
                let base = state.base_ptr;
                unsafe {
                    guest_ctx_release_base(base);
                }
                drop(state);
            }
            Some(OwnedContextInner::Default(ptr)) => unsafe {
                super::context_release(ptr as *mut super::ContextObj);
            },
            None => {}
        }
    }
}

struct OwnedPolicySet(Option<Arc<PolicySetState>>);

impl OwnedPolicySet {
    fn new(state: Arc<PolicySetState>) -> Self {
        Self(Some(state))
    }

    fn state(&self) -> Option<&Arc<PolicySetState>> {
        self.0.as_ref()
    }

    fn ptr(&self) -> usize {
        self.0.as_ref().map_or(0, |s| s.base_ptr)
    }
}

impl Drop for OwnedPolicySet {
    fn drop(&mut self) {
        if let Some(state) = self.0.take() {
            let base = state.base_ptr;
            unsafe {
                policy_set_release_ptr(base);
            }
            drop(state);
        }
    }
}

struct OwnedPolicyCall(Option<Arc<PolicyCallState>>);

impl OwnedPolicyCall {
    fn new(state: Arc<PolicyCallState>) -> Self {
        Self(Some(state))
    }

    fn state(&self) -> Option<&Arc<PolicyCallState>> {
        self.0.as_ref()
    }

    fn ptr(&self) -> usize {
        self.0.as_ref().map_or(0, |s| s.base_ptr)
    }
}

impl Drop for OwnedPolicyCall {
    fn drop(&mut self) {
        if let Some(state) = self.0.take() {
            let base = state.base_ptr;
            unsafe {
                policy_call_release_ptr(base);
            }
            drop(state);
        }
    }
}

struct ServiceDomainFrame {
    saved_ctx: Option<OwnedContextRef>,
    server_ctx: OwnedContextRef,
    policy_set: OwnedPolicySet,
}

thread_local! {
    static ACTIVE_CONTEXT: RefCell<Option<OwnedContextRef>> = const { RefCell::new(None) };
    static SERVICE_DOMAIN_STACK: RefCell<Vec<ServiceDomainFrame>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_SERVER_CALLS: RefCell<Vec<Arc<CtxCallState>>> = const { RefCell::new(Vec::new()) };
    static LOGICAL_THREAD_ID: Cell<Guid> = const { Cell::new(Guid::ZERO) };
    static THREAD_UNINIT_EPOCH: Cell<u64> = const { Cell::new(0) };
    static CALLBACK_DEPTH: Cell<usize> = const { Cell::new(0) };
    static WRAPPER_ADDREF_WATCH: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) };
}

struct ActiveServerCallGuard {
    call: Arc<CtxCallState>,
    p_msg: *mut RpcOleMessage,
    saved_reserved1: *mut c_void,
    msg_installed: bool,
    tls_pushed: bool,
}

impl ActiveServerCallGuard {
    unsafe fn enter(
        call: Arc<CtxCallState>,
        p_msg: *mut RpcOleMessage,
        saved_reserved1: *mut c_void,
    ) -> Result<Self, HRESULT> {
        let pushed = ACTIVE_SERVER_CALLS
            .try_with(|s| {
                let mut stack = s.borrow_mut();
                if stack.len() >= MAX_ACTIVE_SERVER_CALLS || stack.try_reserve(1).is_err() {
                    false
                } else {
                    stack.push(Arc::clone(&call));
                    true
                }
            })
            .unwrap_or(false);
        if !pushed {
            CTX_CALLS.retire(call.token);
            return Err(E_OUTOFMEMORY);
        }
        let mut guard = Self {
            call,
            p_msg,
            saved_reserved1,
            msg_installed: false,
            tls_pushed: true,
        };
        if check(p_msg.cast(), size_of::<RpcOleMessage>(), true).is_err() {
            return Err(E_POINTER);
        }
        let mut msg = p_msg.read_unaligned();
        msg.reserved1 = guard.call.token as *mut c_void;
        write_unaligned(p_msg, msg);
        guard.msg_installed = true;
        Ok(guard)
    }

    unsafe fn finish(mut self) -> Result<(), HRESULT> {
        self.restore_and_retire()
    }

    unsafe fn restore_and_retire(&mut self) -> Result<(), HRESULT> {
        let mut restore_res = Ok(());
        if self.msg_installed {
            self.msg_installed = false;
            if check(self.p_msg.cast(), size_of::<RpcOleMessage>(), true).is_ok() {
                let mut msg = self.p_msg.read_unaligned();
                msg.reserved1 = self.saved_reserved1;
                write_unaligned(self.p_msg, msg);
            } else {
                restore_res = Err(E_POINTER);
            }
        }
        if self.tls_pushed {
            self.tls_pushed = false;
            let token = self.call.token;
            let popped = ACTIVE_SERVER_CALLS
                .try_with(|s| {
                    let mut stack = s.borrow_mut();
                    stack
                        .iter()
                        .rposition(|c| c.token == token)
                        .map(|idx| stack.remove(idx))
                })
                .ok()
                .flatten();
            drop(popped);
        }
        CTX_CALLS.retire(self.call.token);
        restore_res
    }
}

impl Drop for ActiveServerCallGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = self.restore_and_retire();
        }
    }
}

fn thread_uninit_epoch() -> u64 {
    THREAD_UNINIT_EPOCH.try_with(Cell::get).unwrap_or(0)
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter() -> Result<Self, HRESULT> {
        let ok = CALLBACK_DEPTH
            .try_with(|d| {
                let cur = d.get();
                if cur >= MAX_CALLBACK_DEPTH {
                    false
                } else {
                    d.set(cur + 1);
                    true
                }
            })
            .unwrap_or(false);
        if ok {
            Ok(Self)
        } else {
            Err(E_OUTOFMEMORY)
        }
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        let _ = CALLBACK_DEPTH.try_with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct WrapperAddRefWatch {
    active: bool,
}

impl WrapperAddRefWatch {
    fn start(wrapper_ptr: usize) -> Self {
        let active = WRAPPER_ADDREF_WATCH
            .try_with(|w| {
                w.borrow_mut().push((wrapper_ptr, 0));
                true
            })
            .unwrap_or(false);
        Self { active }
    }

    fn finish(mut self) -> u32 {
        if !self.active {
            return 0;
        }
        self.active = false;
        WRAPPER_ADDREF_WATCH
            .try_with(|w| w.borrow_mut().pop().map_or(0, |(_, count)| count))
            .unwrap_or(0)
    }
}

impl Drop for WrapperAddRefWatch {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = WRAPPER_ADDREF_WATCH.try_with(|w| {
                w.borrow_mut().pop();
            });
        }
    }
}

fn note_wrapper_add_ref(wrapper_ptr: usize) {
    let _ = WRAPPER_ADDREF_WATCH.try_with(|w| {
        let mut watch = w.borrow_mut();
        for (ptr, count) in watch.iter_mut() {
            if *ptr == wrapper_ptr {
                *count = count.saturating_add(1);
            }
        }
    });
}

/// Returns the current apartment's default context token (MTA or STA empty
/// context), ignoring any pushed service domain. Matches retail
/// `CoGetDefaultContext(APTTYPE_CURRENT, ...)` (`combase.dll` `0x15ce24`).
pub(super) fn default_apartment_context_token() -> Option<usize> {
    match current_apartment_id()? {
        ApartmentId::Mta(_) => Some(*super::MTA_CONTEXT_TOKEN),
        ApartmentId::Sta(_) => Some(super::STA_CONTEXT_TOKEN.with(|token| token.0)),
    }
}

/// Returns the active service-domain context token when a service domain or
/// cross-context callback is active on the current COM-initialized thread.
pub(super) fn current_service_context_token() -> Option<usize> {
    current_apartment_id()?;
    ACTIVE_CONTEXT
        .try_with(|c| c.borrow().as_ref().map(OwnedContextRef::ptr))
        .ok()
        .flatten()
}

/// Snapshot the same identity that IGetContextId exposes, without calling
/// through the guest-writable interface while the verifier is checking TLS.
pub(super) fn service_context_identity() -> Option<(usize, Guid)> {
    current_apartment_id()?;
    ACTIVE_CONTEXT.try_with(|active| {
        let active = active.borrow();
        let OwnedContextInner::Guest(state) = active.as_ref()?.0.as_ref()? else {
            return None;
        };
        let current = OBJECT_CONTEXTS.get(state.base_ptr)?;
        Arc::ptr_eq(state, &current).then_some((state.base_ptr, state.context_id))
    }).ok().flatten()
}

/// Queries the active service-domain context when one is installed on the
/// current thread, returning `None` to fall back to the apartment default
/// `ContextObj`.
pub(super) unsafe fn query_active_service_context(
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    current_apartment_id()?;
    let base = ACTIVE_CONTEXT
        .try_with(|c| c.borrow().as_ref().and_then(OwnedContextRef::guest_base))
        .ok()
        .flatten()?;
    if OBJECT_CONTEXTS.is_live(base) {
        Some(guest_ctx_qi_base(base, iid, out))
    } else {
        None
    }
}

fn current_active_context_target() -> Option<ContextTarget> {
    let default = default_apartment_context_token()?;
    let active = ACTIVE_CONTEXT
        .try_with(|c| c.borrow().as_ref().and_then(OwnedContextRef::to_target))
        .ok()
        .flatten();
    Some(active.unwrap_or(ContextTarget::Default(default)))
}

fn current_logical_tid() -> Guid {
    LOGICAL_THREAD_ID.with(|cell| {
        let cur = cell.get();
        if cur != Guid::ZERO {
            return cur;
        }
        let mut g = Guid::ZERO;
        unsafe {
            let _ = CoCreateGuid((&mut g as *mut Guid).cast());
        }
        if g == Guid::ZERO {
            g = guid("00000001-0000-4000-8000-000000000001");
        }
        cell.set(g);
        g
    })
}

/// Called from `combase::set_proxy_apartment(None)` immediately after
/// `PROXY_APARTMENT` has been replaced with `None`.
///
/// Bumps the thread uninit epoch and drains all thread-local context and
/// service-domain state BEFORE calling `ole_tls::refresh()` or invoking any
/// COM `Release` callbacks, so reentrant guest callbacks (including re-entering
/// `CoInitializeEx`, `CoPushServiceDomain`, `CoPopServiceDomain`, or
/// `CoUninitialize`) never observe stale frames, never hit `RefCell` borrow
/// conflicts, and never have newly initialized state clobbered on return.
pub(super) fn uninitialize_thread() {
    let _ = THREAD_UNINIT_EPOCH.try_with(|e| e.set(e.get().wrapping_add(1)));
    let server_calls = ACTIVE_SERVER_CALLS
        .try_with(|s| std::mem::take(&mut *s.borrow_mut()))
        .unwrap_or_default();
    let frames = SERVICE_DOMAIN_STACK
        .try_with(|s| std::mem::take(&mut *s.borrow_mut()))
        .unwrap_or_default();
    let active = ACTIVE_CONTEXT
        .try_with(|c| c.borrow_mut().take())
        .unwrap_or(None);
    let _ = LOGICAL_THREAD_ID.try_with(|c| c.set(Guid::ZERO));
    ole_tls::refresh();
    // Retire and drop drained state strictly outside all TLS borrows and internal locks.
    for call in server_calls {
        CTX_CALLS.retire(call.token);
        drop(call);
    }
    for frame in frames.into_iter().rev() {
        drop(frame.policy_set);
        drop(frame.saved_ctx);
        drop(frame.server_ctx);
    }
    drop(active);
}

/// Called from `combase::retire_apartment(id)` when an apartment retires.
/// Disconnects any live cross-context wrappers owned by `id` outside all
/// internal locks without modifying COM refcounts (zero resurrection).
pub(super) fn uninitialize_apartment(id: ApartmentId) {
    let wrappers_to_disconnect = WRAPPERS.snapshot_for_apartment(id);
    for state in wrappers_to_disconnect {
        unsafe {
            wrapper_disconnect_internal(&state);
        }
    }
}

// ---------------------------------------------------------------------------
// Producer: CLSID_ObjectContext ({00000335-0000-0000-c000-000000000046})
// ---------------------------------------------------------------------------

pub(in crate::misc) fn known_class(clsid: Guid) -> bool {
    clsid == CLSID_OBJECT_CONTEXT
}

pub(in crate::misc) unsafe fn create_instance(
    clsid: Guid,
    iid: Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if clsid != CLSID_OBJECT_CONTEXT {
        return None;
    }
    if clear_out_ptr(out).is_err() {
        return Some(E_POINTER);
    }
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    Some(create_guest_object_context(&iid, out))
}

pub(in crate::misc) unsafe fn factory_create(
    clsid: Guid,
    iid: *const Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(out).is_err() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(iid) else {
        return E_INVALIDARG;
    };
    create_instance(clsid, iid, outer, out).unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

// ---------------------------------------------------------------------------
// GuestObjectContext (CObjectContext)
// ---------------------------------------------------------------------------

struct StoredProperty {
    policy_id: Guid,
    flags: u32,
    p_unk: Arc<CheckedComRef>,
}

struct GuestContextInner {
    dead: bool,
    flags: u32,
    apartment: Option<ApartmentId>,
    marshaler: Option<Arc<CheckedComRef>>,
    props: Vec<StoredProperty>,
}

struct GuestContextState {
    _shell: PinnedShell<GuestObjectContextShell>,
    base_ptr: usize,
    context_id: Guid,
    inner: Mutex<GuestContextInner>,
}

impl GuestContextState {
    fn subobj_ptr(&self, offset: usize) -> *mut c_void {
        (self.base_ptr + offset) as *mut c_void
    }
}

static GUEST_CTX_OBJ_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
static GUEST_CTX_CB_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static GUEST_CTX_THD_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GUEST_CTX_ID_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn guest_ctx_obj_vtbl() -> *const usize {
    register_vtable_once(&GUEST_CTX_OBJ_VTBL, || {
        [
            guest_ctx_qi as *const () as usize,
            guest_ctx_add_ref as *const () as usize,
            guest_ctx_release as *const () as usize,
            guest_ctx_set_property as *const () as usize,
            guest_ctx_remove_property as *const () as usize,
            guest_ctx_get_property as *const () as usize,
            guest_ctx_enum_props as *const () as usize,
            guest_ctx_freeze as *const () as usize,
            guest_ctx_do_callback as *const () as usize,
            guest_ctx_set_marshaler as *const () as usize,
            guest_ctx_get_marshaler as *const () as usize,
            guest_ctx_set_flags as *const () as usize,
            guest_ctx_clear_flags as *const () as usize,
            guest_ctx_get_flags as *const () as usize,
            guest_ctx_freeze_with_apartment as *const () as usize,
            guest_ctx_internal_callback as *const () as usize,
        ]
    })
}

fn guest_ctx_cb_vtbl() -> *const usize {
    register_vtable_once(&GUEST_CTX_CB_VTBL, || {
        [
            guest_ctx_cb_qi as *const () as usize,
            guest_ctx_cb_add_ref as *const () as usize,
            guest_ctx_cb_release as *const () as usize,
            guest_ctx_callback as *const () as usize,
        ]
    })
}

fn guest_ctx_thd_vtbl() -> *const usize {
    register_vtable_once(&GUEST_CTX_THD_VTBL, || {
        [
            guest_ctx_thd_qi as *const () as usize,
            guest_ctx_thd_add_ref as *const () as usize,
            guest_ctx_thd_release as *const () as usize,
            guest_ctx_get_apt_type as *const () as usize,
            guest_ctx_get_thd_type as *const () as usize,
            guest_ctx_get_logical_tid as *const () as usize,
            guest_ctx_set_logical_tid as *const () as usize,
        ]
    })
}

fn guest_ctx_id_vtbl() -> *const usize {
    register_vtable_once(&GUEST_CTX_ID_VTBL, || {
        [
            guest_ctx_id_qi as *const () as usize,
            guest_ctx_id_add_ref as *const () as usize,
            guest_ctx_id_release as *const () as usize,
            guest_ctx_get_context_id as *const () as usize,
        ]
    })
}

unsafe fn create_guest_object_context(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let mut ctx_id = Guid::ZERO;
    let _ = CoCreateGuid((&mut ctx_id as *mut Guid).cast());
    if ctx_id == Guid::ZERO {
        ctx_id = guid("00000335-0000-4000-8000-000000000001");
    }
    let (shell, base_ptr) = PinnedShell::new(GuestObjectContextShell {
        vtbl_obj_context: guest_ctx_obj_vtbl(),
        vtbl_callback: guest_ctx_cb_vtbl(),
        vtbl_threading: guest_ctx_thd_vtbl(),
        vtbl_ctx_id: guest_ctx_id_vtbl(),
    });
    let state = Arc::new(GuestContextState {
        _shell: shell,
        base_ptr,
        context_id: ctx_id,
        inner: Mutex::new(GuestContextInner {
            dead: false,
            flags: 0,
            apartment: None,
            marshaler: None,
            props: Vec::new(),
        }),
    });
    if let Err(hr) = OBJECT_CONTEXTS.insert(base_ptr, state) {
        return hr;
    }

    let hr = guest_ctx_qi_base(base_ptr, iid, out);
    guest_ctx_release_base(base_ptr);
    hr
}

#[inline]
fn guest_ctx_base_from_subobj(p: *mut c_void, offset: usize) -> Option<usize> {
    (p as usize).checked_sub(offset)
}

fn guest_ctx_from_cb(p: *mut c_void) -> Option<Arc<GuestContextState>> {
    let base = guest_ctx_base_from_subobj(p, offset_of!(GuestObjectContextShell, vtbl_callback))?;
    OBJECT_CONTEXTS.get(base)
}

fn guest_ctx_from_thd(p: *mut c_void) -> Option<Arc<GuestContextState>> {
    let base = guest_ctx_base_from_subobj(p, offset_of!(GuestObjectContextShell, vtbl_threading))?;
    OBJECT_CONTEXTS.get(base)
}

fn guest_ctx_from_id(p: *mut c_void) -> Option<Arc<GuestContextState>> {
    let base = guest_ctx_base_from_subobj(p, offset_of!(GuestObjectContextShell, vtbl_ctx_id))?;
    OBJECT_CONTEXTS.get(base)
}

unsafe fn guest_ctx_qi_base(
    base: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    if !OBJECT_CONTEXTS.is_live(base) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let offset = if iid == IID_IUnknown
        || iid == IID_IContext
        || iid == IID_IObjContext
        || iid == IID_ISTD_OBJECT_CONTEXT
    {
        0
    } else if iid == IID_IContextCallback {
        offset_of!(GuestObjectContextShell, vtbl_callback)
    } else if iid == IID_ICOM_THREADING_INFO {
        offset_of!(GuestObjectContextShell, vtbl_threading)
    } else if iid == IID_IGET_CONTEXT_ID {
        offset_of!(GuestObjectContextShell, vtbl_ctx_id)
    } else {
        return E_NOINTERFACE;
    };
    let Some((state, _)) = OBJECT_CONTEXTS.acquire_com_ref(base) else {
        return E_INVALIDARG;
    };
    let subobj = state.subobj_ptr(offset);
    if write_out_ptr(ppv, subobj).is_err() {
        guest_ctx_release_base(base);
        return E_POINTER;
    }
    S_OK
}

unsafe fn guest_ctx_release_base(base: usize) -> u32 {
    let (remaining, dead) = OBJECT_CONTEXTS.release(base);
    if let Some(state) = dead {
        let (props, marshaler) = {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.dead = true;
            (std::mem::take(&mut inner.props), inner.marshaler.take())
        };
        // Release guest property objects and marshaler strictly outside all locks.
        drop(props);
        drop(marshaler);
        drop(state);
    }
    remaining
}

unsafe extern "win64" fn guest_ctx_qi(
    this: *mut GuestObjectContextShell,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    guest_ctx_qi_base(this as usize, riid, ppv)
}

unsafe extern "win64" fn guest_ctx_add_ref(this: *mut GuestObjectContextShell) -> u32 {
    OBJECT_CONTEXTS.add_ref(this as usize)
}

unsafe extern "win64" fn guest_ctx_release(this: *mut GuestObjectContextShell) -> u32 {
    guest_ctx_release_base(this as usize)
}

unsafe extern "win64" fn guest_ctx_cb_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) =
        guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_callback))
    else {
        let _ = clear_out_ptr(ppv);
        return E_INVALIDARG;
    };
    guest_ctx_qi_base(base, riid, ppv)
}

unsafe extern "win64" fn guest_ctx_cb_add_ref(this: *mut c_void) -> u32 {
    guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_callback))
        .map_or(0, |base| OBJECT_CONTEXTS.add_ref(base))
}

unsafe extern "win64" fn guest_ctx_cb_release(this: *mut c_void) -> u32 {
    guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_callback))
        .map_or(0, |base| guest_ctx_release_base(base))
}

unsafe extern "win64" fn guest_ctx_thd_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) =
        guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_threading))
    else {
        let _ = clear_out_ptr(ppv);
        return E_INVALIDARG;
    };
    guest_ctx_qi_base(base, riid, ppv)
}

unsafe extern "win64" fn guest_ctx_thd_add_ref(this: *mut c_void) -> u32 {
    guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_threading))
        .map_or(0, |base| OBJECT_CONTEXTS.add_ref(base))
}

unsafe extern "win64" fn guest_ctx_thd_release(this: *mut c_void) -> u32 {
    guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_threading))
        .map_or(0, |base| guest_ctx_release_base(base))
}

unsafe extern "win64" fn guest_ctx_id_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) =
        guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_ctx_id))
    else {
        let _ = clear_out_ptr(ppv);
        return E_INVALIDARG;
    };
    guest_ctx_qi_base(base, riid, ppv)
}

unsafe extern "win64" fn guest_ctx_id_add_ref(this: *mut c_void) -> u32 {
    guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_ctx_id))
        .map_or(0, |base| OBJECT_CONTEXTS.add_ref(base))
}

unsafe extern "win64" fn guest_ctx_id_release(this: *mut c_void) -> u32 {
    guest_ctx_base_from_subobj(this, offset_of!(GuestObjectContextShell, vtbl_ctx_id))
        .map_or(0, |base| guest_ctx_release_base(base))
}

// IContext::SetProperty (slot 3) — retail combase.dll 0xcf530.
unsafe extern "win64" fn guest_ctx_set_property(
    this: *mut GuestObjectContextShell,
    rpolicy_id: *const Guid,
    flags: u32,
    p_unk: *mut c_void,
) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if p_unk.is_null() || !is_valid_interface(p_unk) {
        return E_INVALIDARG;
    }
    let Some(policy_id) = read_guid_checked(rpolicy_id) else {
        return E_INVALIDARG;
    };
    // Pre-check before invoking guest AddRef so duplicate/frozen calls never touch pUnk.
    {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if (inner.flags & CTXFLAG_FROZEN) != 0 {
            return E_FAIL;
        }
        if inner.props.iter().any(|p| p.policy_id == policy_id) {
            return E_FAIL;
        }
        if inner.props.len() >= MAX_CONTEXT_PROPS {
            return E_OUTOFMEMORY;
        }
    }
    // Retain pUnk strictly outside all locks before publishing into inner.props.
    let held = match CheckedComRef::retain(p_unk) {
        Ok(r) => Arc::new(r),
        Err(hr) => return hr,
    };
    let (res, rejected) = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.dead {
            (Err(E_INVALIDARG), Some(held))
        } else if (inner.flags & CTXFLAG_FROZEN) != 0 {
            (Err(E_FAIL), Some(held))
        } else if inner.props.iter().any(|p| p.policy_id == policy_id) {
            (Err(E_FAIL), Some(held))
        } else if inner.props.len() >= MAX_CONTEXT_PROPS || inner.props.try_reserve(1).is_err() {
            (Err(E_OUTOFMEMORY), Some(held))
        } else {
            inner.props.push(StoredProperty {
                policy_id,
                flags,
                p_unk: held,
            });
            (Ok(()), None)
        }
    };
    drop(rejected);
    match res {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

// IContext::RemoveProperty (slot 4) — retail combase.dll 0x15e350.
unsafe extern "win64" fn guest_ctx_remove_property(
    this: *mut GuestObjectContextShell,
    rpolicy_id: *const Guid,
) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let Some(policy_id) = read_guid_checked(rpolicy_id) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if (inner.flags & CTXFLAG_FROZEN) != 0 {
            return E_FAIL;
        }
        if let Some(pos) = inner.props.iter().position(|p| p.policy_id == policy_id) {
            Some(inner.props.remove(pos))
        } else {
            None
        }
    };
    drop(removed);
    S_OK
}

// IContext::GetProperty (slot 5) — retail combase.dll 0x469a0.
unsafe extern "win64" fn guest_ctx_get_property(
    this: *mut GuestObjectContextShell,
    rguid: *const Guid,
    p_flags: *mut u32,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(pp_unk).is_err() {
        return E_POINTER;
    }
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let Some(policy_id) = read_guid_checked(rguid) else {
        return E_INVALIDARG;
    };
    if p_flags.is_null() || check(p_flags.cast(), size_of::<u32>(), true).is_err() {
        return E_INVALIDARG;
    }
    let found = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .props
            .iter()
            .find(|p| p.policy_id == policy_id)
            .map(|p| (p.flags, Arc::clone(&p.p_unk)))
    };
    if let Some((flags, held)) = found {
        let caller_ref = match CheckedComRef::retain(held.as_ptr()) {
            Ok(r) => r,
            Err(hr) => {
                drop(held);
                return hr;
            }
        };
        drop(held);
        // Revalidate both output pointers strictly after guest AddRef callback.
        if check(p_flags.cast(), size_of::<u32>(), true).is_err()
            || check(pp_unk.cast(), size_of::<*mut c_void>(), true).is_err()
        {
            drop(caller_ref);
            return E_POINTER;
        }
        write_unaligned(p_flags, flags);
        write_unaligned(pp_unk, caller_ref.into_raw());
    }
    S_OK
}

// IContext::EnumContextProps (slot 6) — retail combase.dll 0xcf3d0.
unsafe extern "win64" fn guest_ctx_enum_props(
    this: *mut GuestObjectContextShell,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(pp_enum).is_err() {
        return E_POINTER;
    }
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let snapshot: Vec<(Guid, u32, Arc<CheckedComRef>)> = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .props
            .iter()
            .map(|p| (p.policy_id, p.flags, Arc::clone(&p.p_unk)))
            .collect()
    };
    let mut owned_items = Vec::new();
    if owned_items.try_reserve(snapshot.len()).is_err() {
        drop(snapshot);
        return E_OUTOFMEMORY;
    }
    for (pid, flags, held) in snapshot {
        let retained = match CheckedComRef::retain(held.as_ptr()) {
            Ok(r) => Arc::new(r),
            Err(hr) => {
                drop(held);
                drop(owned_items);
                return hr;
            }
        };
        drop(held);
        owned_items.push((pid, flags, retained));
    }
    let enum_ptr = match create_enum_context_props(owned_items, 0) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    // Revalidate pp_enum after property AddRef callbacks.
    if write_out_ptr(pp_enum, enum_ptr).is_err() {
        enum_props_release_ptr(enum_ptr as usize);
        return E_POINTER;
    }
    S_OK
}

// IObjContext::Freeze (slot 7 / Reserved1) — retail combase.dll 0x467d0.
unsafe extern "win64" fn guest_ctx_freeze(this: *mut GuestObjectContextShell) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let already_frozen = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (inner.flags & CTXFLAG_FROZEN) != 0
    };
    if already_frozen {
        return S_OK;
    }
    let Some(apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if (inner.flags & CTXFLAG_FROZEN) == 0 {
        inner.apartment = Some(apt);
        inner.flags |= CTXFLAG_FROZEN;
    }
    S_OK
}

// IObjContext::DoCallback (slot 8 / Reserved2) — retail combase.dll 0xcf2a0.
unsafe extern "win64" fn guest_ctx_do_callback(
    this: *mut GuestObjectContextShell,
    pfn_callback: *const c_void,
    p_param: *mut c_void,
    riid: *const Guid,
    i_method: u32,
) -> HRESULT {
    guest_ctx_internal_callback(this, pfn_callback, p_param, riid, i_method as i32, null_mut())
}

// IObjContext::SetContextMarshaler (slot 9 / Reserved3)
unsafe extern "win64" fn guest_ctx_set_marshaler(
    this: *mut GuestObjectContextShell,
    p_marshaler: *mut c_void,
) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if !p_marshaler.is_null() && !is_valid_interface(p_marshaler) {
        return E_INVALIDARG;
    }
    {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if (inner.flags & CTXFLAG_FROZEN) != 0 {
            return E_UNEXPECTED;
        }
    }
    let next = if p_marshaler.is_null() {
        None
    } else {
        match CheckedComRef::retain(p_marshaler) {
            Ok(r) => Some(Arc::new(r)),
            Err(hr) => return hr,
        }
    };
    let (res, to_drop) = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.dead {
            (Err(E_INVALIDARG), next)
        } else if (inner.flags & CTXFLAG_FROZEN) != 0 {
            (Err(E_UNEXPECTED), next)
        } else {
            let prev = std::mem::replace(&mut inner.marshaler, next);
            (Ok(()), prev)
        }
    };
    drop(to_drop);
    match res {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

// IObjContext::GetContextMarshaler (slot 10 / Reserved4)
unsafe extern "win64" fn guest_ctx_get_marshaler(
    this: *mut GuestObjectContextShell,
    pp_marshaler: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(pp_marshaler).is_err() {
        return E_POINTER;
    }
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let held = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.marshaler.as_ref().map(Arc::clone)
    };
    if let Some(m) = held {
        let caller_ref = match CheckedComRef::retain(m.as_ptr()) {
            Ok(r) => r,
            Err(hr) => {
                drop(m);
                return hr;
            }
        };
        drop(m);
        // Revalidate pp_marshaler after guest AddRef callback.
        if write_out_ptr(pp_marshaler, caller_ref.as_ptr()).is_err() {
            drop(caller_ref);
            return E_POINTER;
        }
        let _ = caller_ref.into_raw();
    }
    S_OK
}

// IObjContext::SetContextFlags (slot 11 / Reserved5) — retail combase.dll 0x15e420.
unsafe extern "win64" fn guest_ctx_set_flags(
    this: *mut GuestObjectContextShell,
    dw_flags: u32,
) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if (inner.flags & CTXFLAG_FROZEN) != 0 {
        return E_UNEXPECTED;
    }
    inner.flags |= dw_flags;
    S_OK
}

// IObjContext::ClearContextFlags (slot 12 / Reserved6) — retail combase.dll 0x15d4a0.
unsafe extern "win64" fn guest_ctx_clear_flags(
    this: *mut GuestObjectContextShell,
    dw_flags: u32,
) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if (inner.flags & CTXFLAG_FROZEN) != 0 {
        return E_UNEXPECTED;
    }
    inner.flags &= !dw_flags;
    S_OK
}

// IObjContext::GetContextFlags (slot 13 / Reserved7) — retail combase.dll 0x15d680.
unsafe extern "win64" fn guest_ctx_get_flags(
    this: *mut GuestObjectContextShell,
    pdw_flags: *mut u32,
) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let flags = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.flags
    };
    if write_u32_checked(pdw_flags, flags).is_err() {
        return E_INVALIDARG;
    }
    S_OK
}

// IObjContext::FreezeWithApartmentSet (slot 14) — retail combase.dll 0x46830.
unsafe extern "win64" fn guest_ctx_freeze_with_apartment(
    this: *mut GuestObjectContextShell,
) -> HRESULT {
    guest_ctx_freeze(this)
}

unsafe fn guest_ctx_internal_callback_state(
    state: Arc<GuestContextState>,
    pfn_callback: *const c_void,
    p_param: *mut c_void,
    riid: *const Guid,
    _i_method: i32,
    _p_unk: *mut c_void,
) -> HRESULT {
    let target_apt = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if (inner.flags & CTXFLAG_FROZEN) == 0 {
            return E_INVALIDARG;
        }
        inner.apartment
    };
    let Some(target_apt) = target_apt else {
        return E_INVALIDARG;
    };
    let Some(cur_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    if target_apt != cur_apt {
        return RPC_E_WRONG_THREAD;
    }
    let _iid = if riid.is_null() {
        Guid::ZERO
    } else if let Some(g) = read_guid_checked(riid) {
        g
    } else {
        return E_INVALIDARG;
    };
    let target = ContextTarget::Guest(state);
    if pfn_callback.is_null() {
        enter_service_domain_target(target)
    } else {
        let callback = match validate_callback_fn(pfn_callback as usize) {
            Ok(cb) => cb,
            Err(hr) => return hr,
        };
        perform_callback_in_context(target, || {
            crate::call_guest8(callback, p_param as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
        })
    }
}

// IObjContext::InternalContextCallback (slot 15) — retail combase.dll 0x46340.
unsafe extern "win64" fn guest_ctx_internal_callback(
    this: *mut GuestObjectContextShell,
    pfn_callback: *const c_void,
    p_param: *mut c_void,
    riid: *const Guid,
    i_method: i32,
    p_unk: *mut c_void,
) -> HRESULT {
    let Some(state) = OBJECT_CONTEXTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    guest_ctx_internal_callback_state(state, pfn_callback, p_param, riid, i_method, p_unk)
}

// IContextCallback::ContextCallback (slot 3) — retail combase.dll 0x46620.
unsafe extern "win64" fn guest_ctx_callback(
    this: *mut c_void,
    pfn_callback: *const c_void,
    p_param: *mut c_void,
    riid: *const Guid,
    i_method: i32,
    p_unk: *mut c_void,
) -> HRESULT {
    let Some(state) = guest_ctx_from_cb(this) else {
        return E_INVALIDARG;
    };
    if pfn_callback.is_null() {
        return E_INVALIDARG;
    }
    guest_ctx_internal_callback_state(state, pfn_callback, p_param, riid, i_method, p_unk)
}

// IComThreadingInfo methods — retail combase.dll 0x461e0..0x462c8.
unsafe extern "win64" fn guest_ctx_get_apt_type(
    this: *mut c_void,
    p_apt_type: *mut i32,
) -> HRESULT {
    let Some(_state) = guest_ctx_from_thd(this) else {
        return E_INVALIDARG;
    };
    if p_apt_type.is_null() {
        return E_INVALIDARG;
    }
    let mut apt = APTTYPE_CURRENT;
    let mut qual = 0i32;
    if CoGetApartmentType(&mut apt, &mut qual) < 0 {
        return E_FAIL;
    }
    if write_i32_checked(p_apt_type, apt).is_err() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn guest_ctx_get_thd_type(
    this: *mut c_void,
    p_thd_type: *mut i32,
) -> HRESULT {
    let Some(_state) = guest_ctx_from_thd(this) else {
        return E_INVALIDARG;
    };
    if p_thd_type.is_null() {
        return E_INVALIDARG;
    }
    let mut apt = APTTYPE_CURRENT;
    let mut qual = 0i32;
    if CoGetApartmentType(&mut apt, &mut qual) < 0 {
        return E_FAIL;
    }
    // THDTYPE_BLOCKMESSAGES (0) for MTA, THDTYPE_PROCESSMESSAGES (1) for STA/MainSTA.
    let thd_type = if apt == APTTYPE_STA || apt == APTTYPE_MAINSTA {
        1
    } else if apt == APTTYPE_MTA {
        0
    } else {
        return E_FAIL;
    };
    if write_i32_checked(p_thd_type, thd_type).is_err() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn guest_ctx_get_logical_tid(
    this: *mut c_void,
    p_guid: *mut Guid,
) -> HRESULT {
    let Some(_state) = guest_ctx_from_thd(this) else {
        return E_INVALIDARG;
    };
    if write_guid_checked(p_guid, current_logical_tid()).is_err() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn guest_ctx_set_logical_tid(
    this: *mut c_void,
    rguid: *const Guid,
) -> HRESULT {
    let Some(_state) = guest_ctx_from_thd(this) else {
        return E_INVALIDARG;
    };
    let Some(g) = read_guid_checked(rguid) else {
        return E_INVALIDARG;
    };
    LOGICAL_THREAD_ID.with(|cell| cell.set(g));
    S_OK
}

// IGetContextId::GetContextId (slot 3) — retail combase.dll 0x15d6a0.
unsafe extern "win64" fn guest_ctx_get_context_id(
    this: *mut c_void,
    p_guid: *mut Guid,
) -> HRESULT {
    let Some(state) = guest_ctx_from_id(this) else {
        return E_INVALIDARG;
    };
    if write_guid_checked(p_guid, state.context_id).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IEnumContextProps (CEnumContextProps)
// ---------------------------------------------------------------------------

struct EnumPropsInner {
    items: Vec<(Guid, u32, Arc<CheckedComRef>)>,
    index: usize,
}

struct EnumContextPropsState {
    _shell: PinnedShell<EnumContextPropsShell>,
    base_ptr: usize,
    inner: Mutex<EnumPropsInner>,
}

static ENUM_PROPS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn enum_props_vtbl() -> *const usize {
    register_vtable_once(&ENUM_PROPS_VTBL, || {
        [
            enum_props_qi as *const () as usize,
            enum_props_add_ref as *const () as usize,
            enum_props_release as *const () as usize,
            enum_props_next as *const () as usize,
            enum_props_skip as *const () as usize,
            enum_props_reset as *const () as usize,
            enum_props_clone as *const () as usize,
            enum_props_count as *const () as usize,
        ]
    })
}

fn create_enum_context_props(
    items: Vec<(Guid, u32, Arc<CheckedComRef>)>,
    index: usize,
) -> Result<*mut c_void, HRESULT> {
    let (shell, base_ptr) = PinnedShell::new(EnumContextPropsShell {
        vtbl: enum_props_vtbl(),
    });
    let state = Arc::new(EnumContextPropsState {
        _shell: shell,
        base_ptr,
        inner: Mutex::new(EnumPropsInner { items, index }),
    });
    ENUM_PROPS.insert(base_ptr, state)?;
    Ok(base_ptr as *mut c_void)
}

unsafe fn enum_props_release_ptr(ptr: usize) -> u32 {
    let (remaining, dead) = ENUM_PROPS.release(ptr);
    if let Some(state) = dead {
        let items = {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut inner.items)
        };
        drop(items);
        drop(state);
    }
    remaining
}

unsafe extern "win64" fn enum_props_qi(
    this: *mut EnumContextPropsShell,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let ptr = this as usize;
    if !ENUM_PROPS.is_live(ptr) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IENUM_CONTEXT_PROPS {
        let Some((state, _)) = ENUM_PROPS.acquire_com_ref(ptr) else {
            return E_INVALIDARG;
        };
        if write_out_ptr(ppv, state.base_ptr as *mut c_void).is_err() {
            enum_props_release_ptr(ptr);
            return E_POINTER;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn enum_props_add_ref(this: *mut EnumContextPropsShell) -> u32 {
    ENUM_PROPS.add_ref(this as usize)
}

unsafe extern "win64" fn enum_props_release(this: *mut EnumContextPropsShell) -> u32 {
    enum_props_release_ptr(this as usize)
}

unsafe extern "win64" fn enum_props_next(
    this: *mut EnumContextPropsShell,
    celt: u32,
    p_props: *mut ContextProperty,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    let Some(state) = ENUM_PROPS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if !pcelt_fetched.is_null() && write_u32_checked(pcelt_fetched, 0).is_err() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    if celt == 0 {
        return S_OK;
    }
    let want = (celt as usize).min(MAX_CONTEXT_PROPS);
    let byte_len = match want.checked_mul(size_of::<ContextProperty>()) {
        Some(n) => n,
        None => return E_INVALIDARG,
    };
    if p_props.is_null() || check(p_props.cast(), byte_len, true).is_err() {
        return E_POINTER;
    }
    let batch: Vec<(Guid, u32, Arc<CheckedComRef>)> = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.items.len().saturating_sub(inner.index);
        let take = want.min(avail);
        let slice: Vec<(Guid, u32, Arc<CheckedComRef>)> = inner.items
            [inner.index..inner.index + take]
            .iter()
            .map(|(g, f, r)| (*g, *f, Arc::clone(r)))
            .collect();
        inner.index += take;
        slice
    };
    let mut retained: Vec<(Guid, u32, CheckedComRef)> = Vec::new();
    if retained.try_reserve(batch.len()).is_err() {
        drop(batch);
        return E_OUTOFMEMORY;
    }
    for (policy_id, flags, held) in batch {
        let caller_ref = match CheckedComRef::retain(held.as_ptr()) {
            Ok(r) => r,
            Err(hr) => {
                drop(held);
                drop(retained);
                return hr;
            }
        };
        drop(held);
        retained.push((policy_id, flags, caller_ref));
    }
    // Revalidate output buffer and pcelt_fetched strictly after all AddRef callbacks.
    let write_bytes = retained.len().saturating_mul(size_of::<ContextProperty>());
    if (write_bytes > 0 && check(p_props.cast(), write_bytes, true).is_err())
        || (!pcelt_fetched.is_null() && check(pcelt_fetched.cast(), size_of::<u32>(), true).is_err())
    {
        drop(retained);
        return E_POINTER;
    }
    let fetched = retained.len() as u32;
    for (i, (policy_id, flags, caller_ref)) in retained.into_iter().enumerate() {
        write_unaligned(
            p_props.add(i),
            ContextProperty {
                policy_id,
                flags,
                _pad: 0,
                p_unk: caller_ref.into_raw(),
            },
        );
    }
    if !pcelt_fetched.is_null() {
        write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_props_skip(this: *mut EnumContextPropsShell, celt: u32) -> HRESULT {
    let Some(state) = ENUM_PROPS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.items.len().saturating_sub(inner.index);
    let step = (celt as usize).min(avail);
    inner.index += step;
    if step == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_props_reset(this: *mut EnumContextPropsShell) -> HRESULT {
    let Some(state) = ENUM_PROPS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.index = 0;
    S_OK
}

unsafe extern "win64" fn enum_props_clone(
    this: *mut EnumContextPropsShell,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(pp_enum).is_err() {
        return E_POINTER;
    }
    let Some(state) = ENUM_PROPS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let (snapshot, index) = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cloned_items: Vec<(Guid, u32, Arc<CheckedComRef>)> = inner
            .items
            .iter()
            .map(|(g, f, r)| (*g, *f, Arc::clone(r)))
            .collect();
        (cloned_items, inner.index)
    };
    let mut owned_items = Vec::new();
    if owned_items.try_reserve(snapshot.len()).is_err() {
        drop(snapshot);
        return E_OUTOFMEMORY;
    }
    for (pid, flags, held) in snapshot {
        let retained = match CheckedComRef::retain(held.as_ptr()) {
            Ok(r) => Arc::new(r),
            Err(hr) => {
                drop(held);
                drop(owned_items);
                return hr;
            }
        };
        drop(held);
        owned_items.push((pid, flags, retained));
    }
    let cloned = match create_enum_context_props(owned_items, index) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if write_out_ptr(pp_enum, cloned).is_err() {
        enum_props_release_ptr(cloned as usize);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn enum_props_count(
    this: *mut EnumContextPropsShell,
    pcelt: *mut u32,
) -> HRESULT {
    let Some(state) = ENUM_PROPS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let count = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.items.len() as u32
    };
    if write_u32_checked(pcelt, count).is_err() {
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Policy Engine: ICall/IRpcCall/ICallInfo (CRpcCall) + IPolicySet + IPolicy
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct PolicyCallMetadata {
    identity: usize,
    iid: Guid,
    p_message: usize,
    i_method: u32,
    call_source: u32,
    server_hr: HRESULT,
}

impl Default for PolicyCallMetadata {
    fn default() -> Self {
        Self {
            identity: 0,
            iid: Guid::ZERO,
            p_message: 0,
            i_method: 0,
            call_source: CALLSOURCE_CROSSCTX,
            server_hr: S_OK,
        }
    }
}

struct PolicyCallInner {
    identity: usize,
    iid: Guid,
    p_message: usize,
    i_method: u32,
    call_source: u32,
    nullified_hr: HRESULT,
    server_hr: HRESULT,
}

struct PolicyCallState {
    _shell: PinnedShell<PolicyCallShell>,
    base_ptr: usize,
    inner: Mutex<PolicyCallInner>,
}

impl PolicyCallState {
    fn subobj_ptr(&self, offset: usize) -> *mut c_void {
        (self.base_ptr + offset) as *mut c_void
    }
}

// Retail CRpcCall vtables (combase.dll 10.0.22621.317):
// - ICall (+0x00, 0x280540, 6 slots): QI, AddRef, Release, GetCallInfo, Nullify, GetServerHR
// - IRpcCall (+0x08, 0x280500, 4 slots): QI, AddRef, Release, GetRpcOleMessage
// - ICallInfo (+0x10, 0x280520, 4 slots): QI, AddRef, Release, GetCallSource
static POLICY_CALL_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static POLICY_RPC_CALL_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static POLICY_CALL_INFO_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn policy_call_vtbl() -> *const usize {
    register_vtable_once(&POLICY_CALL_VTBL, || {
        [
            policy_call_qi as *const () as usize,
            policy_call_add_ref as *const () as usize,
            policy_call_release as *const () as usize,
            policy_call_get_info as *const () as usize,
            policy_call_nullify as *const () as usize,
            policy_call_get_server_hr as *const () as usize,
        ]
    })
}

fn policy_rpc_call_vtbl() -> *const usize {
    register_vtable_once(&POLICY_RPC_CALL_VTBL, || {
        [
            policy_rpc_call_qi as *const () as usize,
            policy_rpc_call_add_ref as *const () as usize,
            policy_rpc_call_release as *const () as usize,
            policy_rpc_call_get_message as *const () as usize,
        ]
    })
}

fn policy_call_info_vtbl() -> *const usize {
    register_vtable_once(&POLICY_CALL_INFO_VTBL, || {
        [
            policy_call_info_qi as *const () as usize,
            policy_call_info_add_ref as *const () as usize,
            policy_call_info_release as *const () as usize,
            policy_call_info_get_source as *const () as usize,
        ]
    })
}

fn create_policy_call(meta: &PolicyCallMetadata) -> Result<OwnedPolicyCall, HRESULT> {
    let (shell, base_ptr) = PinnedShell::new(PolicyCallShell {
        vtbl_call: policy_call_vtbl(),
        vtbl_rpc_call: policy_rpc_call_vtbl(),
        vtbl_call_info: policy_call_info_vtbl(),
    });
    let state = Arc::new(PolicyCallState {
        _shell: shell,
        base_ptr,
        inner: Mutex::new(PolicyCallInner {
            identity: meta.identity,
            iid: meta.iid,
            p_message: meta.p_message,
            i_method: meta.i_method & 0x7fff,
            call_source: meta.call_source,
            nullified_hr: S_OK,
            server_hr: meta.server_hr,
        }),
    });
    CALL_OBJECTS.insert(base_ptr, Arc::clone(&state))?;
    Ok(OwnedPolicyCall::new(state))
}

unsafe fn policy_call_release_ptr(ptr: usize) -> u32 {
    let (remaining, dead) = CALL_OBJECTS.release(ptr);
    drop(dead);
    remaining
}

#[inline]
fn policy_call_base_from_subobj(p: *mut c_void, offset: usize) -> Option<usize> {
    (p as usize).checked_sub(offset)
}

fn policy_call_from_rpc(p: *mut c_void) -> Option<Arc<PolicyCallState>> {
    let base = policy_call_base_from_subobj(p, offset_of!(PolicyCallShell, vtbl_rpc_call))?;
    CALL_OBJECTS.get(base)
}

fn policy_call_from_info(p: *mut c_void) -> Option<Arc<PolicyCallState>> {
    let base = policy_call_base_from_subobj(p, offset_of!(PolicyCallShell, vtbl_call_info))?;
    CALL_OBJECTS.get(base)
}

// CRpcCall::QueryInterface — retail combase.dll 0x1f47a0.
unsafe fn policy_call_qi_base(
    base: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    if !CALL_OBJECTS.is_live(base) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let offset = if iid == IID_IUnknown || iid == IID_ICALL {
        0
    } else if iid == IID_IRPC_CALL {
        offset_of!(PolicyCallShell, vtbl_rpc_call)
    } else if iid == IID_ICALL_INFO {
        offset_of!(PolicyCallShell, vtbl_call_info)
    } else {
        return E_NOINTERFACE;
    };
    let Some((state, _)) = CALL_OBJECTS.acquire_com_ref(base) else {
        return E_INVALIDARG;
    };
    if write_out_ptr(ppv, state.subobj_ptr(offset)).is_err() {
        policy_call_release_ptr(base);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn policy_call_qi(
    this: *mut PolicyCallShell,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    policy_call_qi_base(this as usize, riid, ppv)
}

unsafe extern "win64" fn policy_call_add_ref(this: *mut PolicyCallShell) -> u32 {
    CALL_OBJECTS.add_ref(this as usize)
}

unsafe extern "win64" fn policy_call_release(this: *mut PolicyCallShell) -> u32 {
    policy_call_release_ptr(this as usize)
}

// CRpcCall::GetCallInfo (ICall slot 3) — retail combase.dll 0x150ba0.
unsafe extern "win64" fn policy_call_get_info(
    this: *mut PolicyCallShell,
    pp_identity: *mut *const c_void,
    p_iid: *mut Guid,
    p_method: *mut u32,
    p_hr: *mut HRESULT,
) -> HRESULT {
    let Some(state) = CALL_OBJECTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if (!pp_identity.is_null()
        && check(pp_identity.cast(), size_of::<*const c_void>(), true).is_err())
        || (!p_iid.is_null() && check(p_iid.cast(), size_of::<Guid>(), true).is_err())
        || (!p_method.is_null() && check(p_method.cast(), size_of::<u32>(), true).is_err())
        || (!p_hr.is_null() && check(p_hr.cast(), size_of::<HRESULT>(), true).is_err())
    {
        return E_POINTER;
    }
    let (identity, iid, i_method, nullified_hr) = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        (inner.identity, inner.iid, inner.i_method, inner.nullified_hr)
    };
    if !pp_identity.is_null() {
        write_unaligned(pp_identity, identity as *const c_void);
    }
    if !p_iid.is_null() {
        write_unaligned(p_iid, iid);
    }
    if !p_method.is_null() {
        write_unaligned(p_method, i_method);
    }
    if !p_hr.is_null() {
        write_unaligned(p_hr, nullified_hr);
    }
    S_OK
}

// CRpcCall::Nullify (ICall slot 4) — retail combase.dll 0x1f4630.
unsafe extern "win64" fn policy_call_nullify(this: *mut PolicyCallShell, hr: HRESULT) -> HRESULT {
    let Some(state) = CALL_OBJECTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.nullified_hr == S_OK {
        inner.nullified_hr = hr;
    }
    S_OK
}

// CRpcCall::GetServerHR (ICall slot 5) — retail combase.dll 0x1f4470.
unsafe extern "win64" fn policy_call_get_server_hr(
    this: *mut PolicyCallShell,
    p_hr: *mut HRESULT,
) -> HRESULT {
    let Some(state) = CALL_OBJECTS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if p_hr.is_null() {
        return S_OK;
    }
    if check(p_hr.cast(), size_of::<HRESULT>(), true).is_err() {
        return E_POINTER;
    }
    let hr = state.inner.lock().unwrap_or_else(|e| e.into_inner()).server_hr;
    write_unaligned(p_hr, hr);
    S_OK
}

unsafe extern "win64" fn policy_rpc_call_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = policy_call_base_from_subobj(this, offset_of!(PolicyCallShell, vtbl_rpc_call))
    else {
        let _ = clear_out_ptr(ppv);
        return E_INVALIDARG;
    };
    policy_call_qi_base(base, riid, ppv)
}

unsafe extern "win64" fn policy_rpc_call_add_ref(this: *mut c_void) -> u32 {
    policy_call_base_from_subobj(this, offset_of!(PolicyCallShell, vtbl_rpc_call))
        .map_or(0, |base| CALL_OBJECTS.add_ref(base))
}

unsafe extern "win64" fn policy_rpc_call_release(this: *mut c_void) -> u32 {
    policy_call_base_from_subobj(this, offset_of!(PolicyCallShell, vtbl_rpc_call))
        .map_or(0, |base| policy_call_release_ptr(base))
}

// CRpcCall::GetRpcOleMessage (IRpcCall slot 3) — retail combase.dll 0xfe2f0.
unsafe extern "win64" fn policy_rpc_call_get_message(
    this: *mut c_void,
    pp_msg: *mut *mut RpcOleMessage,
) -> HRESULT {
    if clear_out_ptr(pp_msg.cast()).is_err() {
        return E_POINTER;
    }
    let Some(state) = policy_call_from_rpc(this) else {
        return E_INVALIDARG;
    };
    let msg = state.inner.lock().unwrap_or_else(|e| e.into_inner()).p_message;
    write_unaligned(pp_msg, msg as *mut RpcOleMessage);
    S_OK
}

unsafe extern "win64" fn policy_call_info_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) =
        policy_call_base_from_subobj(this, offset_of!(PolicyCallShell, vtbl_call_info))
    else {
        let _ = clear_out_ptr(ppv);
        return E_INVALIDARG;
    };
    policy_call_qi_base(base, riid, ppv)
}

unsafe extern "win64" fn policy_call_info_add_ref(this: *mut c_void) -> u32 {
    policy_call_base_from_subobj(this, offset_of!(PolicyCallShell, vtbl_call_info))
        .map_or(0, |base| CALL_OBJECTS.add_ref(base))
}

unsafe extern "win64" fn policy_call_info_release(this: *mut c_void) -> u32 {
    policy_call_base_from_subobj(this, offset_of!(PolicyCallShell, vtbl_call_info))
        .map_or(0, |base| policy_call_release_ptr(base))
}

// CRpcCall::GetCallSource (ICallInfo slot 3) — retail combase.dll 0xfe2d0.
unsafe extern "win64" fn policy_call_info_get_source(
    this: *mut c_void,
    p_source: *mut u32,
) -> HRESULT {
    if p_source.is_null() || check(p_source.cast(), size_of::<u32>(), true).is_err() {
        return E_POINTER;
    }
    let Some(state) = policy_call_from_info(this) else {
        return E_INVALIDARG;
    };
    let src = state
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .call_source;
    write_unaligned(p_source, src);
    S_OK
}

struct PolicyEntry {
    ctx_event: u32,
    policy_id: Guid,
    policy: Arc<CheckedComRef>,
}

struct PolicySetInner {
    dead: bool,
    frozen: bool,
    entries: Vec<PolicyEntry>,
}

struct PolicySetState {
    _shell: PinnedShell<PolicySetShell>,
    base_ptr: usize,
    inner: Mutex<PolicySetInner>,
}

static POLICY_SET_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn policy_set_vtbl() -> *const usize {
    register_vtable_once(&POLICY_SET_VTBL, || {
        [
            policy_set_qi as *const () as usize,
            policy_set_add_ref as *const () as usize,
            policy_set_release as *const () as usize,
            policy_set_add_policy as *const () as usize,
        ]
    })
}

fn create_policy_set() -> Result<OwnedPolicySet, HRESULT> {
    let (shell, base_ptr) = PinnedShell::new(PolicySetShell {
        vtbl: policy_set_vtbl(),
    });
    let state = Arc::new(PolicySetState {
        _shell: shell,
        base_ptr,
        inner: Mutex::new(PolicySetInner {
            dead: false,
            frozen: false,
            entries: Vec::new(),
        }),
    });
    POLICY_SETS.insert(base_ptr, Arc::clone(&state))?;
    Ok(OwnedPolicySet::new(state))
}

unsafe fn policy_set_release_ptr(ptr: usize) -> u32 {
    let (remaining, dead) = POLICY_SETS.release(ptr);
    if let Some(state) = dead {
        let entries = {
            let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.dead = true;
            std::mem::take(&mut inner.entries)
        };
        drop(entries);
        drop(state);
    }
    remaining
}

unsafe extern "win64" fn policy_set_qi(
    this: *mut PolicySetShell,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let ptr = this as usize;
    if !POLICY_SETS.is_live(ptr) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IPOLICY_SET {
        let Some((state, _)) = POLICY_SETS.acquire_com_ref(ptr) else {
            return E_INVALIDARG;
        };
        if write_out_ptr(ppv, state.base_ptr as *mut c_void).is_err() {
            policy_set_release_ptr(ptr);
            return E_POINTER;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn policy_set_add_ref(this: *mut PolicySetShell) -> u32 {
    POLICY_SETS.add_ref(this as usize)
}

unsafe extern "win64" fn policy_set_release(this: *mut PolicySetShell) -> u32 {
    policy_set_release_ptr(this as usize)
}

// IPolicySet::AddPolicy (slot 3) — retail combase.dll 0x15ed40.
unsafe extern "win64" fn policy_set_add_policy(
    this: *mut PolicySetShell,
    ctx_event: u32,
    rguid: *const Guid,
    p_unk: *mut c_void,
) -> HRESULT {
    let Some(state) = POLICY_SETS.get(this as usize) else {
        return E_INVALIDARG;
    };
    let Some(policy_id) = read_guid_checked(rguid) else {
        return E_INVALIDARG;
    };
    if p_unk.is_null() || !is_valid_interface(p_unk) {
        return E_INVALIDARG;
    }
    if (ctx_event & CTXTYPE_VALID_MASK) == 0 || (ctx_event & !CTXTYPE_VALID_MASK) != 0 {
        return E_INVALIDARG;
    }
    // Pre-check before guest QI so frozen/duplicate/full sets don't call into pUnk.
    {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.frozen {
            return E_FAIL;
        }
        if inner
            .entries
            .iter()
            .any(|e| e.policy_id == policy_id && (e.ctx_event & ctx_event) != 0)
        {
            return E_FAIL;
        }
        if inner.entries.len() >= MAX_POLICIES_PER_SET {
            return E_OUTOFMEMORY;
        }
    }
    // Retail CPolicySet::AddPolicy QIs pUnk for IID_IPolicy (0x15ee9b) outside lock.
    let policy_ref = match checked_query(p_unk, &IID_IPOLICY) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    // Verify requested IPolicy notification slots are callable before storing.
    let slots_ok = ((ctx_event & CTXTYPE_CALL) == 0
        || checked_com_method(policy_ref.as_ptr(), 3).is_ok())
        && ((ctx_event & CTXTYPE_ENTER) == 0
            || checked_com_method(policy_ref.as_ptr(), 4).is_ok())
        && ((ctx_event & CTXTYPE_LEAVE) == 0
            || checked_com_method(policy_ref.as_ptr(), 5).is_ok())
        && ((ctx_event & CTXTYPE_RETURN) == 0
            || checked_com_method(policy_ref.as_ptr(), 6).is_ok());
    if !slots_ok {
        drop(policy_ref);
        return E_POINTER;
    }
    let policy_arc = Arc::new(policy_ref);
    let (res, rejected) = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.dead {
            (Err(E_INVALIDARG), Some(policy_arc))
        } else if inner.frozen {
            (Err(E_FAIL), Some(policy_arc))
        } else if inner
            .entries
            .iter()
            .any(|e| e.policy_id == policy_id && (e.ctx_event & ctx_event) != 0)
        {
            (Err(E_FAIL), Some(policy_arc))
        } else if inner.entries.len() >= MAX_POLICIES_PER_SET || inner.entries.try_reserve(1).is_err()
        {
            (Err(E_OUTOFMEMORY), Some(policy_arc))
        } else {
            inner.entries.push(PolicyEntry {
                ctx_event,
                policy_id,
                policy: policy_arc,
            });
            (Ok(()), None)
        }
    };
    drop(rejected);
    match res {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

fn snapshot_context_prop_unks(ctx: &ContextTarget) -> Vec<Arc<CheckedComRef>> {
    let ContextTarget::Guest(state) = ctx else {
        return Vec::new();
    };
    let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.props.iter().map(|p| Arc::clone(&p.p_unk)).collect()
}

// Retail DeterminePolicySet (`combase.dll` `0x42c54` + `0x124ebd`..`0x124fa4`).
unsafe fn determine_policy_set(
    client_ctx: &ContextTarget,
    server_ctx: &ContextTarget,
) -> Result<OwnedPolicySet, HRESULT> {
    let ps = create_policy_set()?;
    let ps_ptr = ps.ptr();

    // Server context properties: QI for IID_IPolicyMaker, call slot 5 (+0x28)
    // for local (PSFLAG_LOCAL = 0x40) policy determination.
    let server_props = snapshot_context_prop_unks(server_ctx);
    let mut hr = S_OK;
    for unk in server_props {
        if hr >= 0 {
            if let Ok(maker) = checked_query(unk.as_ptr(), &IID_IPOLICY_MAKER) {
                hr = match checked_call_method(
                    maker.as_ptr(),
                    5,
                    ps_ptr as u64,
                    client_ctx.ptr() as u64,
                    server_ctx.ptr() as u64,
                    0,
                    0,
                ) {
                    Ok(call_hr) => call_hr,
                    Err(err_hr) => err_hr,
                };
                drop(maker);
            }
        }
        drop(unk);
    }

    // Client context properties: QI for IID_IPolicyMaker, call slot 3 (+0x18).
    let client_props = snapshot_context_prop_unks(client_ctx);
    for unk in client_props {
        if hr >= 0 {
            if let Ok(maker) = checked_query(unk.as_ptr(), &IID_IPOLICY_MAKER) {
                hr = match checked_call_method(
                    maker.as_ptr(),
                    3,
                    ps_ptr as u64,
                    client_ctx.ptr() as u64,
                    server_ctx.ptr() as u64,
                    0,
                    0,
                ) {
                    Ok(call_hr) => call_hr,
                    Err(err_hr) => err_hr,
                };
                drop(maker);
            }
        }
        drop(unk);
    }

    if hr < 0 {
        drop(ps);
        return Err(hr);
    }
    if let Some(state) = ps.state() {
        state.inner.lock().unwrap_or_else(|e| e.into_inner()).frozen = true;
    }
    Ok(ps)
}

// Retail CPolicySet::DeliverEvents / FillBuffer / Notify (`combase.dll` `0xe0994`, `0xe0b10`, `0xe0eb4`).
unsafe fn deliver_policy_events(
    ps: &OwnedPolicySet,
    call_type: u32,
    meta: &PolicyCallMetadata,
) -> HRESULT {
    let Some(ps_state) = ps.state() else {
        return S_OK;
    };
    let (mask, slot, reverse) = match call_type {
        CALLTYPE_SYNCCALL => (CTXTYPE_CALL, 3usize, false),
        CALLTYPE_SYNCENTER => (CTXTYPE_ENTER, 4usize, false),
        CALLTYPE_SYNCLEAVE => (CTXTYPE_LEAVE, 5usize, true),
        CALLTYPE_SYNCRETURN => (CTXTYPE_RETURN, 6usize, true),
        _ => return E_UNEXPECTED,
    };

    let targets: Vec<Arc<CheckedComRef>> = {
        let inner = ps_state.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<Arc<CheckedComRef>> = inner
            .entries
            .iter()
            .filter(|e| (e.ctx_event & mask) != 0)
            .map(|e| Arc::clone(&e.policy))
            .collect();
        if reverse {
            list.reverse();
        }
        list
    };
    if targets.is_empty() {
        return S_OK;
    }

    let call_obj = match create_policy_call(meta) {
        Ok(c) => c,
        Err(hr) => {
            drop(targets);
            return hr;
        }
    };
    let call_ptr = call_obj.ptr();
    let mut final_hr = S_OK;
    for p in targets {
        if final_hr >= 0 {
            let hr = match checked_call_method(p.as_ptr(), slot, call_ptr as u64, 0, 0, 0, 0) {
                Ok(h) => h,
                Err(h) => h,
            };
            if hr < 0 {
                final_hr = hr;
                if let Some(cs) = call_obj.state() {
                    let mut inner = cs.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if inner.nullified_hr == S_OK {
                        inner.nullified_hr = hr;
                    }
                }
            }
        }
        drop(p);
    }
    if let Some(cs) = call_obj.state() {
        let mut inner = cs.inner.lock().unwrap_or_else(|e| e.into_inner());
        if final_hr >= 0 && inner.nullified_hr < 0 {
            final_hr = inner.nullified_hr;
        }
        // Detach stack RPCOLEMESSAGE pointer before releasing so any guest that
        // retained an AddRef'd CRpcCall never observes a dangling message pointer.
        inner.p_message = 0;
    }
    drop(call_obj);
    final_hr
}

// ---------------------------------------------------------------------------
// Context switching & service-domain enter/leave
// ---------------------------------------------------------------------------

fn switch_thread_context(next: Option<OwnedContextRef>) -> Option<OwnedContextRef> {
    let prev = ACTIVE_CONTEXT
        .try_with(|c| c.replace(next))
        .unwrap_or(None);
    ole_tls::refresh();
    prev
}

unsafe fn perform_callback_in_context<F>(target: ContextTarget, body: F) -> HRESULT
where
    F: FnOnce() -> HRESULT,
{
    let Some(start_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let Some(client) = current_active_context_target() else {
        return CO_E_NOTINITIALIZED;
    };
    let _depth_guard = match CallbackDepthGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if client.ptr() == target.ptr() {
        return body();
    }
    let start_epoch = thread_uninit_epoch();
    let ps = match determine_policy_set(&client, &target) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(ps);
        return CO_E_NOTINITIALIZED;
    }

    let default_meta = PolicyCallMetadata::default();
    let call_hr = deliver_policy_events(&ps, CALLTYPE_SYNCCALL, &default_meta);
    if call_hr < 0 {
        drop(ps);
        return call_hr;
    }
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(ps);
        return CO_E_NOTINITIALIZED;
    }

    let target_owned = match target.try_acquire_owned() {
        Ok(t) => t,
        Err(hr) => {
            drop(ps);
            return hr;
        }
    };
    let saved = switch_thread_context(Some(target_owned));
    let enter_hr = deliver_policy_events(&ps, CALLTYPE_SYNCENTER, &default_meta);

    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        // Thread uninitialized inside SYNCENTER: do not run body or restore stale saved context.
        drop(saved);
        drop(ps);
        return if enter_hr < 0 {
            enter_hr
        } else {
            CO_E_NOTINITIALIZED
        };
    }

    let body_hr = if enter_hr >= 0 { body() } else { enter_hr };

    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        // Thread uninitialized inside body(): do not restore stale saved context.
        drop(saved);
        drop(ps);
        return body_hr;
    }

    let leave_hr = deliver_policy_events(&ps, CALLTYPE_SYNCLEAVE, &default_meta);

    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(saved);
        drop(ps);
        return if body_hr < 0 {
            body_hr
        } else if leave_hr < 0 {
            leave_hr
        } else {
            CO_E_NOTINITIALIZED
        };
    }

    let prev = switch_thread_context(saved);
    drop(prev);

    let ret_hr = deliver_policy_events(&ps, CALLTYPE_SYNCRETURN, &default_meta);
    drop(ps);

    if body_hr < 0 {
        body_hr
    } else if leave_hr < 0 {
        leave_hr
    } else {
        ret_hr
    }
}

unsafe fn enter_service_domain_target(target: ContextTarget) -> HRESULT {
    let Some(start_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let Some(client) = current_active_context_target() else {
        return CO_E_NOTINITIALIZED;
    };
    // Retail PerformCallback (0x47b06 -> 0x126bfa): current == target with
    // pfnCallback == NULL returns E_INVALIDARG.
    if client.ptr() == target.ptr() {
        return E_INVALIDARG;
    }
    let depth = SERVICE_DOMAIN_STACK.with(|s| s.borrow().len());
    if depth >= MAX_SERVICE_DOMAIN_DEPTH {
        return E_OUTOFMEMORY;
    }
    let _depth_guard = match CallbackDepthGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let start_epoch = thread_uninit_epoch();

    let ps = match determine_policy_set(&client, &target) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(ps);
        return CO_E_NOTINITIALIZED;
    }

    let default_meta = PolicyCallMetadata::default();
    let call_hr = deliver_policy_events(&ps, CALLTYPE_SYNCCALL, &default_meta);
    if call_hr < 0 {
        drop(ps);
        return call_hr;
    }
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(ps);
        return CO_E_NOTINITIALIZED;
    }

    let target_active = match target.try_acquire_owned() {
        Ok(t) => t,
        Err(hr) => {
            drop(ps);
            return hr;
        }
    };
    let target_frame = match target.try_acquire_owned() {
        Ok(t) => t,
        Err(hr) => {
            drop(target_active);
            drop(ps);
            return hr;
        }
    };

    let saved = switch_thread_context(Some(target_active));
    let enter_hr = deliver_policy_events(&ps, CALLTYPE_SYNCENTER, &default_meta);

    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(saved);
        drop(target_frame);
        drop(ps);
        return if enter_hr < 0 {
            enter_hr
        } else {
            CO_E_NOTINITIALIZED
        };
    }

    if enter_hr < 0 {
        let _ = deliver_policy_events(&ps, CALLTYPE_SYNCLEAVE, &default_meta);
        if thread_uninit_epoch() == start_epoch && current_apartment_id() == Some(start_apt) {
            let prev = switch_thread_context(saved);
            drop(prev);
            let _ = deliver_policy_events(&ps, CALLTYPE_SYNCRETURN, &default_meta);
        } else {
            drop(saved);
        }
        drop(target_frame);
        drop(ps);
        return enter_hr;
    }

    // Re-check stack frame bound strictly after all callbacks before pushing.
    let pushed = SERVICE_DOMAIN_STACK.with(|s| {
        let mut stack = s.borrow_mut();
        if stack.len() >= MAX_SERVICE_DOMAIN_DEPTH || stack.try_reserve(1).is_err() {
            Err((saved, target_frame, ps))
        } else {
            stack.push(ServiceDomainFrame {
                saved_ctx: saved,
                server_ctx: target_frame,
                policy_set: ps,
            });
            Ok(())
        }
    });
    if let Err((saved, target_frame, ps)) = pushed {
        let _ = deliver_policy_events(&ps, CALLTYPE_SYNCLEAVE, &default_meta);
        if thread_uninit_epoch() == start_epoch && current_apartment_id() == Some(start_apt) {
            let prev = switch_thread_context(saved);
            drop(prev);
            let _ = deliver_policy_events(&ps, CALLTYPE_SYNCRETURN, &default_meta);
        } else {
            drop(saved);
        }
        drop(target_frame);
        drop(ps);
        return E_OUTOFMEMORY;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Exported Service Domain APIs
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI CoPushServiceDomain(IObjContext *pObjCtx)`
pub unsafe extern "win64" fn CoPushServiceDomain(p_obj_ctx: *mut c_void) -> HRESULT {
    if p_obj_ctx.is_null() || !is_valid_interface(p_obj_ctx) {
        return E_INVALIDARG;
    }
    let Some(default_tok) = default_apartment_context_token() else {
        return CO_E_NOTINITIALIZED;
    };

    // Pushing the apartment's default ContextObj (combase.rs slot 8 is a void
    // reserved placeholder) routes straight to our verified service-domain path.
    if p_obj_ctx as usize == default_tok {
        return enter_service_domain_target(ContextTarget::Default(default_tok));
    }

    // Fast path for live GuestObjectContext keeping Arc pinned across dispatch.
    if let Some(state) = OBJECT_CONTEXTS.get(p_obj_ctx as usize) {
        let guid_null = Guid::ZERO;
        return guest_ctx_internal_callback_state(
            state,
            null_mut(),
            null_mut(),
            &guid_null,
            -1,
            null_mut(),
        );
    }

    // Retail EnterServiceDomain (combase.dll 0x15b01c / Win11 0x1aa2fc):
    // invokes pObjCtx->vtable[8](pObjCtx, NULL, NULL, &GUID_NULL, -1).
    let guid_null = Guid::ZERO;
    match checked_call_method(
        p_obj_ctx,
        8,
        0,
        0,
        (&guid_null as *const Guid) as u64,
        u32::MAX as u64,
        0,
    ) {
        Ok(hr) => hr,
        Err(hr) => hr,
    }
}

/// `HRESULT WINAPI CoPopServiceDomain(IObjContext **ppObjCtx)`
pub unsafe extern "win64" fn CoPopServiceDomain(pp_obj_ctx: *mut *mut c_void) -> HRESULT {
    if pp_obj_ctx.is_null() || check(pp_obj_ctx.cast(), size_of::<*mut c_void>(), true).is_err() {
        return E_INVALIDARG;
    }
    write_unaligned(pp_obj_ctx, null_mut());

    let Some(start_apt) = current_apartment_id() else {
        return CONTEXT_E_NOCONTEXT;
    };
    let Some(current) = current_active_context_target() else {
        return CONTEXT_E_NOCONTEXT;
    };
    let start_epoch = thread_uninit_epoch();

    let popped = SERVICE_DOMAIN_STACK.with(|s| {
        let mut stack = s.borrow_mut();
        let top = stack.last()?;
        if top.server_ctx.ptr() != current.ptr() {
            return None;
        }
        stack.pop()
    });
    let Some(frame) = popped else {
        return CONTEXT_E_NOCONTEXT;
    };

    // Caller receives one AddRef'd reference to the popped IObjContext on success.
    let caller_ctx = match frame.server_ctx.try_clone_owned() {
        Ok(c) => c,
        Err(hr) => {
            drop(frame.policy_set);
            drop(frame.saved_ctx);
            drop(frame.server_ctx);
            return hr;
        }
    };

    let default_meta = PolicyCallMetadata::default();
    let leave_hr = deliver_policy_events(&frame.policy_set, CALLTYPE_SYNCLEAVE, &default_meta);

    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        // Thread uninitialized inside SYNCLEAVE: do not restore stale saved_ctx.
        drop(frame.saved_ctx);
        drop(frame.server_ctx);
        drop(frame.policy_set);
        drop(caller_ctx);
        return if leave_hr < 0 {
            leave_hr
        } else {
            CO_E_NOTINITIALIZED
        };
    }

    let prev = switch_thread_context(frame.saved_ctx);
    drop(prev);
    drop(frame.server_ctx);

    let ret_hr = deliver_policy_events(&frame.policy_set, CALLTYPE_SYNCRETURN, &default_meta);
    drop(frame.policy_set);

    let final_hr = if leave_hr < 0 { leave_hr } else { ret_hr };
    if final_hr < 0 {
        drop(caller_ctx);
        return final_hr;
    }

    // Revalidate pp_obj_ctx strictly after SYNCLEAVE and SYNCRETURN callbacks.
    if check(pp_obj_ctx.cast(), size_of::<*mut c_void>(), true).is_err() {
        drop(caller_ctx);
        return E_POINTER;
    }
    write_unaligned(pp_obj_ctx, caller_ctx.into_raw());
    S_OK
}

// ---------------------------------------------------------------------------
// Cross-Context Wrapper (`CStdWrapper` + `CCtxChnl`) for CoCreateObjectInContext
// ---------------------------------------------------------------------------

struct ChannelBuffers {
    entries: HashMap<usize, usize>,
    client_calls: HashSet<usize>,
    total_bytes: usize,
    pending_count: usize,
}

struct ChannelState {
    id: u64,
    wrapper_ptr: usize,
    iid: Guid,
    server_ctx: OwnedContextRef,
    disconnected: AtomicBool,
    stub_buf: Mutex<Option<Arc<CheckedComRef>>>,
    buffers: Mutex<ChannelBuffers>,
}

impl ChannelState {
    fn drain_all_buffers(&self) {
        let (leftover, freed_bytes, leftover_calls) = {
            let mut bufs = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            let mut total = 0usize;
            let mut ptrs = Vec::with_capacity(bufs.entries.len());
            for (ptr, sz) in bufs.entries.drain() {
                ptrs.push(ptr);
                total = total.saturating_add(sz);
            }
            let calls: Vec<usize> = bufs.client_calls.drain().collect();
            bufs.total_bytes = bufs.total_bytes.saturating_sub(total);
            (ptrs, total, calls)
        };
        for tok in leftover_calls {
            CTX_CALLS.retire(tok);
        }
        if freed_bytes > 0 {
            GLOBAL_CHANNEL_BUFFER_BYTES.fetch_sub(freed_bytes, Ordering::AcqRel);
        }
        unsafe {
            for p in leftover {
                CoTaskMemFree(p as *mut c_void);
            }
        }
    }
}

impl Drop for ChannelState {
    fn drop(&mut self) {
        self.drain_all_buffers();
        let stub = self
            .stub_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(stub);
    }
}

fn try_reserve_global_buffer_bytes(alloc_sz: usize) -> bool {
    let mut cur = GLOBAL_CHANNEL_BUFFER_BYTES.load(Ordering::Acquire);
    loop {
        let Some(next) = cur.checked_add(alloc_sz) else {
            return false;
        };
        if next > MAX_GLOBAL_CHANNEL_BUFFER_BYTES {
            return false;
        }
        match GLOBAL_CHANNEL_BUFFER_BYTES.compare_exchange_weak(
            cur,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

struct CtxChannelState {
    _shell: PinnedShell<CtxChannelShell>,
    base_ptr: usize,
    channel: Arc<ChannelState>,
}

static CTX_CHANNEL_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

fn ctx_channel_vtbl() -> *const usize {
    register_vtable_once(&CTX_CHANNEL_VTBL, || {
        [
            ctx_channel_qi as *const () as usize,
            ctx_channel_add_ref as *const () as usize,
            ctx_channel_release as *const () as usize,
            ctx_channel_get_buffer as *const () as usize,
            ctx_channel_send_receive as *const () as usize,
            ctx_channel_free_buffer as *const () as usize,
            ctx_channel_get_dest_ctx as *const () as usize,
            ctx_channel_is_connected as *const () as usize,
            ctx_channel_get_protocol_version as *const () as usize,
        ]
    })
}

fn create_ctx_channel(channel: Arc<ChannelState>) -> Result<*mut c_void, HRESULT> {
    let (shell, base_ptr) = PinnedShell::new(CtxChannelShell {
        vtbl: ctx_channel_vtbl(),
    });
    let state = Arc::new(CtxChannelState {
        _shell: shell,
        base_ptr,
        channel,
    });
    CTX_CHANNELS.insert(base_ptr, state)?;
    Ok(base_ptr as *mut c_void)
}

unsafe fn ctx_channel_release_ptr(ptr: usize) -> u32 {
    let (remaining, dead) = CTX_CHANNELS.release(ptr);
    if let Some(state) = dead {
        state.channel.drain_all_buffers();
        drop(state);
    }
    remaining
}

unsafe extern "win64" fn ctx_channel_qi(
    this: *mut CtxChannelShell,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let ptr = this as usize;
    if !CTX_CHANNELS.is_live(ptr) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IRPC_CHANNEL_BUFFER || iid == IID_IRPC_CHANNEL_BUFFER2 {
        let Some((state, _)) = CTX_CHANNELS.acquire_com_ref(ptr) else {
            return E_INVALIDARG;
        };
        if write_out_ptr(ppv, state.base_ptr as *mut c_void).is_err() {
            ctx_channel_release_ptr(ptr);
            return E_POINTER;
        }
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn ctx_channel_add_ref(this: *mut CtxChannelShell) -> u32 {
    CTX_CHANNELS.add_ref(this as usize)
}

unsafe extern "win64" fn ctx_channel_release(this: *mut CtxChannelShell) -> u32 {
    ctx_channel_release_ptr(this as usize)
}

unsafe extern "win64" fn ctx_channel_get_buffer(
    this: *mut CtxChannelShell,
    p_msg: *mut RpcOleMessage,
    riid: *const Guid,
) -> HRESULT {
    let Some(ch_state) = CTX_CHANNELS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if p_msg.is_null() || check(p_msg.cast(), size_of::<RpcOleMessage>(), true).is_err() {
        return E_INVALIDARG;
    }
    if read_guid_checked(riid).is_none() {
        return E_INVALIDARG;
    }
    if ch_state.channel.disconnected.load(Ordering::Acquire) {
        return RPC_E_DISCONNECTED;
    }
    let mut msg = p_msg.read_unaligned();
    let size = msg.cb_buffer as usize;
    if size > MAX_CTX_CHANNEL_BUFFER {
        return E_OUTOFMEMORY;
    }
    let existing_call = msg.reserved1 as usize;
    let need_client_call = if existing_call != 0 {
        // Retail CCtxChnl::GetBuffer (0xd8d7c): preserve an active CCtxCall
        // belonging to this channel (e.g. server reply buffer inside Stub::Invoke
        // or repeated client GetBuffer) and reject forged/stale/foreign handles.
        match CTX_CALLS.get_active(existing_call) {
            Some(call) if call.channel_id == ch_state.channel.id => false,
            _ => return E_INVALIDARG,
        }
    } else {
        true
    };
    let alloc_sz = size.max(1);

    if !try_reserve_global_buffer_bytes(alloc_sz) {
        return E_OUTOFMEMORY;
    }
    // Reserve per-channel buffer/call count & byte budget before calling CoTaskMemAlloc.
    let budget_ok = {
        let mut bufs = ch_state
            .channel
            .buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ch_state.channel.disconnected.load(Ordering::Acquire) {
            Err(RPC_E_DISCONNECTED)
        } else if bufs.entries.len().saturating_add(bufs.pending_count) >= MAX_BUFFERS_PER_CHANNEL
            || (need_client_call
                && (bufs.client_calls.len().saturating_add(bufs.pending_count)
                    >= MAX_BUFFERS_PER_CHANNEL
                    || bufs.client_calls.try_reserve(1).is_err()))
            || bufs
                .total_bytes
                .checked_add(alloc_sz)
                .is_none_or(|n| n > MAX_TOTAL_CHANNEL_BUFFER_BYTES)
            || bufs.entries.try_reserve(1).is_err()
        {
            Err(E_OUTOFMEMORY)
        } else {
            bufs.total_bytes += alloc_sz;
            bufs.pending_count += 1;
            Ok(())
        }
    };
    if let Err(hr) = budget_ok {
        GLOBAL_CHANNEL_BUFFER_BYTES.fetch_sub(alloc_sz, Ordering::AcqRel);
        return hr;
    }

    let rollback_pending = |channel: &ChannelState, sz: usize, new_call_tok: Option<usize>| {
        let mut bufs = channel.buffers.lock().unwrap_or_else(|e| e.into_inner());
        bufs.pending_count = bufs.pending_count.saturating_sub(1);
        bufs.total_bytes = bufs.total_bytes.saturating_sub(sz);
        drop(bufs);
        GLOBAL_CHANNEL_BUFFER_BYTES.fetch_sub(sz, Ordering::AcqRel);
        if let Some(tok) = new_call_tok {
            CTX_CALLS.retire(tok);
        }
    };

    let new_client_call = if need_client_call {
        match CTX_CALLS.create(ch_state.channel.id) {
            Ok(c) => Some(c.token),
            Err(hr) => {
                rollback_pending(&ch_state.channel, alloc_sz, None);
                return hr;
            }
        }
    } else {
        None
    };

    // CoTaskMemAlloc may invoke a registered IMallocSpy callback: keep strictly outside locks.
    let buf = CoTaskMemAlloc(alloc_sz);
    if buf.is_null() {
        rollback_pending(&ch_state.channel, alloc_sz, new_client_call);
        return E_OUTOFMEMORY;
    }
    std::ptr::write_bytes(buf as *mut u8, 0, alloc_sz);

    // Revalidate disconnect state and p_msg writability after CoTaskMemAlloc.
    if ch_state.channel.disconnected.load(Ordering::Acquire) {
        rollback_pending(&ch_state.channel, alloc_sz, new_client_call);
        CoTaskMemFree(buf);
        return RPC_E_DISCONNECTED;
    }
    if check(p_msg.cast(), size_of::<RpcOleMessage>(), true).is_err() {
        rollback_pending(&ch_state.channel, alloc_sz, new_client_call);
        CoTaskMemFree(buf);
        return E_POINTER;
    }

    let commit_res = {
        let mut bufs = ch_state
            .channel
            .buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        bufs.pending_count = bufs.pending_count.saturating_sub(1);
        if ch_state.channel.disconnected.load(Ordering::Acquire) {
            bufs.total_bytes = bufs.total_bytes.saturating_sub(alloc_sz);
            Err(RPC_E_DISCONNECTED)
        } else if bufs.entries.try_reserve(1).is_err()
            || (new_client_call.is_some() && bufs.client_calls.try_reserve(1).is_err())
        {
            bufs.total_bytes = bufs.total_bytes.saturating_sub(alloc_sz);
            Err(E_OUTOFMEMORY)
        } else {
            bufs.entries.insert(buf as usize, alloc_sz);
            if let Some(tok) = new_client_call {
                bufs.client_calls.insert(tok);
            }
            Ok(())
        }
    };
    if let Err(hr) = commit_res {
        GLOBAL_CHANNEL_BUFFER_BYTES.fetch_sub(alloc_sz, Ordering::AcqRel);
        if let Some(tok) = new_client_call {
            CTX_CALLS.retire(tok);
        }
        CoTaskMemFree(buf);
        return hr;
    }

    if let Some(tok) = new_client_call {
        msg.reserved1 = tok as *mut c_void;
    }
    msg.buffer = buf;
    msg.data_representation = NDR_LOCAL_DATA_REPRESENTATION;
    write_unaligned(p_msg, msg);
    S_OK
}

unsafe fn perform_channel_call_in_context<F>(
    channel: &ChannelState,
    target: ContextTarget,
    p_msg: *mut RpcOleMessage,
    msg_snapshot: RpcOleMessage,
    body: F,
) -> HRESULT
where
    F: FnOnce() -> HRESULT,
{
    let Some(start_apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let Some(client) = current_active_context_target() else {
        return CO_E_NOTINITIALIZED;
    };
    let _depth_guard = match CallbackDepthGuard::enter() {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let server_call = match CTX_CALLS.create(channel.id) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let saved_reserved1 = msg_snapshot.reserved1;

    if client.ptr() == target.ptr() {
        let guard = match ActiveServerCallGuard::enter(server_call, p_msg, saved_reserved1) {
            Ok(g) => g,
            Err(hr) => return hr,
        };
        let body_hr = body();
        let restore_res = guard.finish();
        return if body_hr < 0 {
            body_hr
        } else if let Err(hr) = restore_res {
            hr
        } else {
            body_hr
        };
    }

    let start_epoch = thread_uninit_epoch();
    let ps = match determine_policy_set(&client, &target) {
        Ok(p) => p,
        Err(hr) => {
            CTX_CALLS.retire(server_call.token);
            return hr;
        }
    };
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        CTX_CALLS.retire(server_call.token);
        drop(ps);
        return CO_E_NOTINITIALIZED;
    }

    let call_meta = PolicyCallMetadata {
        identity: channel.wrapper_ptr,
        iid: channel.iid,
        p_message: p_msg as usize,
        i_method: msg_snapshot.i_method & 0x7fff,
        call_source: CALLSOURCE_CROSSCTX,
        server_hr: S_OK,
    };

    let call_hr = deliver_policy_events(&ps, CALLTYPE_SYNCCALL, &call_meta);
    if call_hr < 0 {
        CTX_CALLS.retire(server_call.token);
        drop(ps);
        return call_hr;
    }
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        CTX_CALLS.retire(server_call.token);
        drop(ps);
        return CO_E_NOTINITIALIZED;
    }

    let target_owned = match target.try_acquire_owned() {
        Ok(t) => t,
        Err(hr) => {
            CTX_CALLS.retire(server_call.token);
            drop(ps);
            return hr;
        }
    };
    let saved = switch_thread_context(Some(target_owned));

    let guard = match ActiveServerCallGuard::enter(server_call, p_msg, saved_reserved1) {
        Ok(g) => g,
        Err(hr) => {
            let prev = switch_thread_context(saved);
            drop(prev);
            drop(ps);
            return hr;
        }
    };

    let enter_hr = deliver_policy_events(&ps, CALLTYPE_SYNCENTER, &call_meta);
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(guard);
        drop(saved);
        drop(ps);
        return if enter_hr < 0 {
            enter_hr
        } else {
            CO_E_NOTINITIALIZED
        };
    }

    let body_hr = if enter_hr >= 0 { body() } else { enter_hr };
    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(guard);
        drop(saved);
        drop(ps);
        return body_hr;
    }

    // Retail CPolicySet::FillBuffer (combase.dll 0xe0ad0 & 0xe0a61):
    // propagate CCtxCall+0x7c (_hrServer) into CRpcCall+0x4c for SYNCLEAVE and
    // into the client SYNCRETURN notification (CPolicySet::Notify 0xe0e86).
    let captured_server_hr = guard.call.get_server_hr();
    let leave_meta = PolicyCallMetadata {
        server_hr: captured_server_hr,
        ..call_meta
    };
    let leave_hr = deliver_policy_events(&ps, CALLTYPE_SYNCLEAVE, &leave_meta);

    if thread_uninit_epoch() != start_epoch || current_apartment_id() != Some(start_apt) {
        drop(guard);
        drop(saved);
        drop(ps);
        return if body_hr < 0 {
            body_hr
        } else if leave_hr < 0 {
            leave_hr
        } else {
            CO_E_NOTINITIALIZED
        };
    }

    // Retail CCtxChnl::SendReceive (0x7f8ec..0x7f8ef): restore RPCOLEMESSAGE::reserved1
    // and retire the server CCtxCall before switching back to client context.
    let restore_res = guard.finish();

    let prev = switch_thread_context(saved);
    drop(prev);

    let ret_hr = deliver_policy_events(&ps, CALLTYPE_SYNCRETURN, &leave_meta);
    drop(ps);

    if body_hr < 0 {
        body_hr
    } else if leave_hr < 0 {
        leave_hr
    } else if let Err(hr) = restore_res {
        hr
    } else {
        ret_hr
    }
}

unsafe extern "win64" fn ctx_channel_send_receive(
    this: *mut CtxChannelShell,
    p_msg: *mut RpcOleMessage,
    p_status: *mut u32,
) -> HRESULT {
    let Some(ch_state) = CTX_CHANNELS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if !p_status.is_null() && write_u32_checked(p_status, 0).is_err() {
        return E_POINTER;
    }
    if p_msg.is_null() || check(p_msg.cast(), size_of::<RpcOleMessage>(), true).is_err() {
        return E_INVALIDARG;
    }
    let msg_snapshot = p_msg.read_unaligned();
    if (msg_snapshot.cb_buffer as usize) > MAX_CTX_CHANNEL_BUFFER {
        return E_INVALIDARG;
    }
    let existing_call = msg_snapshot.reserved1 as usize;
    if existing_call != 0 {
        match CTX_CALLS.get_active(existing_call) {
            Some(call) if call.channel_id == ch_state.channel.id => {}
            _ => return E_INVALIDARG,
        }
    }
    if ch_state.channel.disconnected.load(Ordering::Acquire) {
        return RPC_E_DISCONNECTED;
    }
    let stub = {
        let guard = ch_state
            .channel
            .stub_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(Arc::clone)
    };
    let Some(stub) = stub else {
        return RPC_E_DISCONNECTED;
    };
    let Some(server_ctx) = ch_state.channel.server_ctx.to_target() else {
        drop(stub);
        return RPC_E_DISCONNECTED;
    };
    let ch_ptr = ch_state.base_ptr;
    let hr = perform_channel_call_in_context(
        &ch_state.channel,
        server_ctx,
        p_msg,
        msg_snapshot,
        || {
            // IRpcStubBuffer::Invoke (slot 5): Invoke(pRpcMsg, pRpcChannelBuffer)
            match checked_call_method(
                stub.as_ptr(),
                5,
                p_msg as u64,
                ch_ptr as u64,
                0,
                0,
                0,
            ) {
                Ok(h) => h,
                Err(h) => h,
            }
        },
    );
    drop(stub);
    // Revalidate p_status strictly after Invoke and policy callbacks.
    if !p_status.is_null()
        && write_u32_checked(p_status, if hr < 0 { hr as u32 } else { 0 }).is_err()
    {
        return E_POINTER;
    }
    hr
}

unsafe extern "win64" fn ctx_channel_free_buffer(
    this: *mut CtxChannelShell,
    p_msg: *mut RpcOleMessage,
) -> HRESULT {
    let Some(ch_state) = CTX_CHANNELS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if p_msg.is_null() || check(p_msg.cast(), size_of::<RpcOleMessage>(), true).is_err() {
        return E_INVALIDARG;
    }
    let mut msg = p_msg.read_unaligned();
    let buf = msg.buffer as usize;
    let call_tok = msg.reserved1 as usize;
    let (removed_sz, retired_call) = {
        let mut bufs = ch_state
            .channel
            .buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let removed_sz = if buf != 0 {
            if let Some(sz) = bufs.entries.remove(&buf) {
                bufs.total_bytes = bufs.total_bytes.saturating_sub(sz);
                Some(sz)
            } else {
                None
            }
        } else {
            None
        };
        let retired_call = if call_tok != 0 && bufs.client_calls.remove(&call_tok) {
            Some(call_tok)
        } else {
            None
        };
        (removed_sz, retired_call)
    };
    msg.buffer = null_mut();
    msg.cb_buffer = 0;
    if retired_call.is_some() {
        msg.reserved1 = null_mut();
    }
    write_unaligned(p_msg, msg);
    if let Some(tok) = retired_call {
        CTX_CALLS.retire(tok);
    }
    if let Some(sz) = removed_sz {
        GLOBAL_CHANNEL_BUFFER_BYTES.fetch_sub(sz, Ordering::AcqRel);
        CoTaskMemFree(buf as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn ctx_channel_get_dest_ctx(
    this: *mut CtxChannelShell,
    pdw_dest_ctx: *mut u32,
    ppv_dest_ctx: *mut *mut c_void,
) -> HRESULT {
    if !CTX_CHANNELS.is_live(this as usize) {
        return E_INVALIDARG;
    }
    if write_u32_checked(pdw_dest_ctx, MSHCTX_CROSSCTX).is_err() {
        return E_INVALIDARG;
    }
    if !ppv_dest_ctx.is_null() && clear_out_ptr(ppv_dest_ctx).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn ctx_channel_is_connected(this: *mut CtxChannelShell) -> HRESULT {
    let Some(ch_state) = CTX_CHANNELS.get(this as usize) else {
        return E_INVALIDARG;
    };
    if ch_state.channel.disconnected.load(Ordering::Acquire) {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn ctx_channel_get_protocol_version(
    this: *mut CtxChannelShell,
    pdw_version: *mut u32,
) -> HRESULT {
    if !CTX_CHANNELS.is_live(this as usize) {
        return E_INVALIDARG;
    }
    if write_u32_checked(pdw_version, DCOM_PROTOCOL_VERSION).is_err() {
        return E_INVALIDARG;
    }
    S_OK
}

#[derive(Clone)]
struct WrappedIfaceEntry {
    iid: Guid,
    proxy_iface: usize,
    proxy_buf: Arc<CheckedComRef>,
    channel_state: Arc<ChannelState>,
}

struct StdWrapperInner {
    disconnected: bool,
    deactivated: bool,
    server_epoch: u64,
    client_contexts: HashSet<usize>,
    ifaces: Vec<WrappedIfaceEntry>,
}

struct StdWrapperState {
    _shell: PinnedShell<StdWrapperShell>,
    base_ptr: usize,
    apartment: ApartmentId,
    canonical_unk: AtomicUsize,
    server_ctx_ptr: usize,
    disconnected: AtomicBool,
    server_ctx: OwnedContextRef,
    server_unk: Mutex<Option<Arc<CheckedComRef>>>,
    inner: Mutex<StdWrapperInner>,
}

static STD_WRAPPER_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

fn std_wrapper_vtbl() -> *const usize {
    register_vtable_once(&STD_WRAPPER_VTBL, || {
        [
            std_wrapper_qi as *const () as usize,
            std_wrapper_add_ref as *const () as usize,
            std_wrapper_release as *const () as usize,
            std_wrapper_get_unmarshal_class as *const () as usize,
            std_wrapper_get_marshal_size_max as *const () as usize,
            std_wrapper_marshal_interface as *const () as usize,
            std_wrapper_unmarshal_interface as *const () as usize,
            std_wrapper_release_marshal_data as *const () as usize,
            std_wrapper_disconnect_object as *const () as usize,
        ]
    })
}

fn is_not_impl_interface(iid: &Guid) -> bool {
    *iid == IID_ISTD_IDENTITY || *iid == IID_INoMarshal
}

fn is_wrapper_impl_interface(iid: &Guid) -> bool {
    *iid == IID_IUnknown
        || *iid == IID_ISTD_WRAPPER
        || *iid == IID_IMarshal
        || *iid == IID_IMARSHAL2
}

unsafe fn find_or_create_wrapper(
    canonical_unk: *mut c_void,
    server_ctx: &ContextTarget,
    apt: ApartmentId,
) -> Result<(Arc<StdWrapperState>, bool), HRESULT> {
    let canonical_addr = canonical_unk as usize;
    let server_ctx_ptr = server_ctx.ptr();
    let key = (canonical_addr, server_ctx_ptr);
    if let Some(existing) = WRAPPERS.acquire_by_key(key)? {
        return Ok((existing, false));
    }

    // Retain server_unk and server_ctx strictly outside internal locks.
    let held_unk = Arc::new(CheckedComRef::retain(canonical_unk)?);
    let held_ctx = match server_ctx.try_acquire_owned() {
        Ok(c) => c,
        Err(hr) => {
            drop(held_unk);
            return Err(hr);
        }
    };

    let (shell, base_ptr) = PinnedShell::new(StdWrapperShell {
        vtbl: std_wrapper_vtbl(),
    });
    let candidate = Arc::new(StdWrapperState {
        _shell: shell,
        base_ptr,
        apartment: apt,
        canonical_unk: AtomicUsize::new(canonical_addr),
        server_ctx_ptr,
        disconnected: AtomicBool::new(false),
        server_ctx: held_ctx,
        server_unk: Mutex::new(Some(held_unk)),
        inner: Mutex::new(StdWrapperInner {
            disconnected: false,
            deactivated: false,
            server_epoch: 0,
            client_contexts: HashSet::new(),
            ifaces: Vec::new(),
        }),
    });

    WRAPPERS.insert_or_acquire(key, candidate)
}

unsafe fn wrapper_disconnect_internal(state: &Arc<StdWrapperState>) {
    let entries = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected {
            return;
        }
        inner.disconnected = true;
        inner.server_epoch = inner.server_epoch.wrapping_add(1);
        state.disconnected.store(true, Ordering::Release);
        // Aggregated interface pointers live in the proxy buffer, but their
        // AddRef/Release delegate to the wrapper. Disconnect the transport
        // now and retain the buffers until the wrapper's final Release.
        // Snapshot only private Arcs: Disconnect can reenter the wrapper.
        inner.ifaces.clone()
    };
    WRAPPERS.disconnect_and_detach_wrapper(state);
    for entry in entries {
        entry
            .channel_state
            .disconnected
            .store(true, Ordering::Release);
        let stub = entry
            .channel_state
            .stub_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        // IRpcProxyBuffer::Disconnect (slot 4) outside all locks.
        let _ = checked_call_method(entry.proxy_buf.as_ptr(), 4, 0, 0, 0, 0, 0);
        drop(entry.proxy_buf);
        if let Some(s) = stub {
            // IRpcStubBuffer::Disconnect (slot 4) outside all locks.
            let _ = checked_call_method(s.as_ptr(), 4, 0, 0, 0, 0, 0);
            drop(s);
        }
        entry.channel_state.drain_all_buffers();
        drop(entry.channel_state);
    }
}

/// Detaches the server `IUnknown` and disconnects every live stub on a pinned
/// `StdWrapper` strictly outside registry locks (`CoDeactivateObject` Phase 2).
pub(super) unsafe fn deactivate_pinned_wrapper(pinned: &PinnedWrapper) -> bool {
    let Some(state) = pinned.0.as_ref() else {
        return false;
    };
    let (old_unk, channels) = {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected || inner.deactivated {
            return false;
        }
        inner.deactivated = true;
        inner.server_epoch = inner.server_epoch.wrapping_add(1);
        let old_unk = state
            .server_unk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        state.canonical_unk.store(0, Ordering::Release);
        let channels: Vec<Arc<ChannelState>> = inner
            .ifaces
            .iter()
            .map(|e| Arc::clone(&e.channel_state))
            .collect();
        (old_unk, channels)
    };
    // Release old server and disconnect every active stub strictly outside locks.
    drop(old_unk);
    for ch in channels {
        let stub = {
            let guard = ch.stub_buf.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(Arc::clone)
        };
        if let Some(s) = stub {
            let _ = checked_call_method(s.as_ptr(), 4, 0, 0, 0, 0, 0);
            drop(s);
        }
    }
    true
}

/// Server reference and reconnected stubs prepared outside locks for
/// `CoReactivateObject`; must either be committed or rolled back outside locks.
pub(super) struct PreparedReactivation {
    pub(super) held_unk: Arc<CheckedComRef>,
    pub(super) connected_stubs: Vec<Arc<CheckedComRef>>,
}

/// Retains `canonical_unk`, queries every wrapped interface IID, and reconnects
/// each active stub strictly outside all locks. On any failure, disconnects
/// every stub already connected in this attempt and releases `canonical_unk`.
pub(super) unsafe fn prepare_reactivate_pinned_wrapper(
    pinned: &PinnedWrapper,
    canonical_unk: *mut c_void,
) -> Result<PreparedReactivation, HRESULT> {
    let Some(state) = pinned.0.as_ref() else {
        return Err(CO_E_OBJNOTCONNECTED);
    };
    let held_unk = Arc::new(CheckedComRef::retain(canonical_unk)?);
    let ifaces: Vec<(Guid, Arc<ChannelState>)> = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected {
            drop(inner);
            drop(held_unk);
            return Err(CO_E_OBJNOTCONNECTED);
        }
        if !inner.deactivated {
            drop(inner);
            drop(held_unk);
            return Err(E_FAIL);
        }
        inner
            .ifaces
            .iter()
            .map(|e| (e.iid, Arc::clone(&e.channel_state)))
            .collect()
    };

    let mut connected_stubs: Vec<Arc<CheckedComRef>> = Vec::with_capacity(ifaces.len());
    for (iid, ch) in ifaces {
        if state.disconnected.load(Ordering::Acquire) || ch.disconnected.load(Ordering::Acquire) {
            rollback_prepared_reactivation(PreparedReactivation {
                held_unk,
                connected_stubs,
            });
            return Err(CO_E_OBJNOTCONNECTED);
        }
        let stub = {
            let guard = ch.stub_buf.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(Arc::clone)
        };
        let Some(stub) = stub else {
            rollback_prepared_reactivation(PreparedReactivation {
                held_unk,
                connected_stubs,
            });
            return Err(CO_E_OBJNOTCONNECTED);
        };
        let iface = match checked_query(held_unk.as_ptr(), &iid) {
            Ok(p) => p,
            Err(hr) => {
                drop(stub);
                rollback_prepared_reactivation(PreparedReactivation {
                    held_unk,
                    connected_stubs,
                });
                return Err(hr);
            }
        };
        let conn_res = checked_call_method(stub.as_ptr(), 3, iface.as_ptr() as u64, 0, 0, 0, 0);
        drop(iface);
        match conn_res {
            Ok(hr) if hr >= 0 => {
                connected_stubs.push(stub);
            }
            Ok(hr) | Err(hr) => {
                drop(stub);
                rollback_prepared_reactivation(PreparedReactivation {
                    held_unk,
                    connected_stubs,
                });
                return Err(hr);
            }
        }
    }

    Ok(PreparedReactivation {
        held_unk,
        connected_stubs,
    })
}

/// Disconnects stubs connected during a failed/aborted reactivation attempt and
/// releases the retained server reference strictly outside all locks.
pub(super) unsafe fn rollback_prepared_reactivation(prep: PreparedReactivation) {
    for stub in prep.connected_stubs {
        let _ = checked_call_method(stub.as_ptr(), 4, 0, 0, 0, 0, 0);
        drop(stub);
    }
    drop(prep.held_unk);
}

unsafe fn wrapper_create_iface_proxy(
    wrapper: &Arc<StdWrapperState>,
    iid: &Guid,
    server_iface: *mut c_void,
    expected_epoch: u64,
) -> Result<*mut c_void, HRESULT> {
    // Return cached proxy interface if already constructed for this IID.
    let cached = {
        let inner = wrapper.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected || inner.deactivated || inner.server_epoch != expected_epoch {
            return Err(RPC_E_DISCONNECTED);
        }
        if let Some(entry) = inner.ifaces.iter().find(|e| e.iid == *iid) {
            Some((entry.proxy_iface as *mut c_void, Arc::clone(&entry.proxy_buf)))
        } else if inner.ifaces.len() >= MAX_IFACES_PER_WRAPPER {
            return Err(E_OUTOFMEMORY);
        } else {
            None
        }
    };
    if let Some((iface, keep_proxy_alive)) = cached {
        let res = checked_add_ref(iface);
        drop(keep_proxy_alive);
        res?;
        return Ok(iface);
    }

    // Look up IPSFactoryBuffer via CoGetPSClsid + CoGetClassObject outside locks.
    let mut ps_clsid = Guid::ZERO;
    let hr_ps = CoGetPSClsid(iid, &mut ps_clsid);
    if hr_ps < 0 {
        return Err(if hr_ps == REGDB_E_IIDNOTREG {
            REGDB_E_IIDNOTREG
        } else {
            hr_ps
        });
    }
    let mut psfb_raw: *mut c_void = null_mut();
    let hr_cf = CoGetClassObject(
        (&ps_clsid as *const Guid).cast(),
        CLSCTX_INPROC_SERVER,
        null_mut(),
        (&IID_IPS_FACTORY_BUFFER as *const Guid).cast(),
        &mut psfb_raw,
    );
    if hr_cf < 0 || psfb_raw.is_null() {
        return Err(if hr_cf < 0 { hr_cf } else { REGDB_E_IIDNOTREG });
    }
    if !is_valid_interface(psfb_raw)
        || checked_com_method(psfb_raw, 3).is_err()
        || checked_com_method(psfb_raw, 4).is_err()
    {
        checked_release(psfb_raw);
        return Err(E_POINTER);
    }
    let psfb = CheckedComRef::from_retained(psfb_raw);

    // IPSFactoryBuffer::CreateProxy(this, pUnkOuter, riid, ppProxy, ppv) (slot 3)
    let mut proxy_buf_raw: *mut c_void = null_mut();
    let mut proxy_iface: *mut c_void = null_mut();
    let hr_proxy = match checked_call_method(
        psfb.as_ptr(),
        3,
        wrapper.base_ptr as u64,
        (iid as *const Guid) as u64,
        (&mut proxy_buf_raw as *mut *mut c_void) as u64,
        (&mut proxy_iface as *mut *mut c_void) as u64,
        0,
    ) {
        Ok(h) => h,
        Err(h) => {
            drop(psfb);
            return Err(h);
        }
    };
    if hr_proxy < 0
        || proxy_buf_raw.is_null()
        || proxy_iface.is_null()
        || !is_valid_interface(proxy_buf_raw)
        || checked_com_method(proxy_buf_raw, 3).is_err()
        || checked_com_method(proxy_buf_raw, 4).is_err()
        || !is_valid_interface(proxy_iface)
    {
        drop(psfb);
        checked_release(proxy_iface);
        checked_release(proxy_buf_raw);
        return Err(if hr_proxy < 0 {
            hr_proxy
        } else if proxy_buf_raw.is_null() || proxy_iface.is_null() {
            E_NOINTERFACE
        } else {
            E_POINTER
        });
    }
    let proxy_buf = Arc::new(CheckedComRef::from_retained(proxy_buf_raw));

    // IPSFactoryBuffer::CreateStub(this, riid, pUnkServer, ppStub) (slot 4)
    let mut stub_buf_raw: *mut c_void = null_mut();
    let hr_stub = match checked_call_method(
        psfb.as_ptr(),
        4,
        (iid as *const Guid) as u64,
        server_iface as u64,
        (&mut stub_buf_raw as *mut *mut c_void) as u64,
        0,
        0,
    ) {
        Ok(h) => h,
        Err(h) => {
            drop(psfb);
            checked_release(proxy_iface);
            drop(proxy_buf);
            return Err(h);
        }
    };
    drop(psfb);
    if hr_stub < 0
        || stub_buf_raw.is_null()
        || !is_valid_interface(stub_buf_raw)
        || checked_com_method(stub_buf_raw, 4).is_err()
        || checked_com_method(stub_buf_raw, 5).is_err()
    {
        checked_release(proxy_iface);
        drop(proxy_buf);
        checked_release(stub_buf_raw);
        return Err(if hr_stub < 0 {
            hr_stub
        } else if stub_buf_raw.is_null() {
            E_NOINTERFACE
        } else {
            E_POINTER
        });
    }
    let stub_buf = Arc::new(CheckedComRef::from_retained(stub_buf_raw));

    let ch_server_ctx = match wrapper.server_ctx.try_clone_owned() {
        Ok(c) => c,
        Err(hr) => {
            checked_release(proxy_iface);
            drop(proxy_buf);
            let _ = checked_call_method(stub_buf.as_ptr(), 4, 0, 0, 0, 0, 0);
            drop(stub_buf);
            return Err(hr);
        }
    };
    let channel_state = Arc::new(ChannelState {
        id: next_channel_id(),
        wrapper_ptr: wrapper.base_ptr,
        iid: *iid,
        server_ctx: ch_server_ctx,
        disconnected: AtomicBool::new(false),
        stub_buf: Mutex::new(Some(stub_buf)),
        buffers: Mutex::new(ChannelBuffers {
            entries: HashMap::new(),
            client_calls: HashSet::new(),
            total_bytes: 0,
            pending_count: 0,
        }),
    });
    let channel = match create_ctx_channel(Arc::clone(&channel_state)) {
        Ok(ch) => ch,
        Err(hr) => {
            channel_state.disconnected.store(true, Ordering::Release);
            let s = channel_state
                .stub_buf
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            checked_release(proxy_iface);
            drop(proxy_buf);
            if let Some(sp) = s {
                let _ = checked_call_method(sp.as_ptr(), 4, 0, 0, 0, 0, 0);
                drop(sp);
            }
            drop(channel_state);
            return Err(hr);
        }
    };

    // IRpcProxyBuffer::Connect(this, pRpcChannelBuffer) (slot 3)
    let conn_res = checked_call_method(proxy_buf.as_ptr(), 3, channel as u64, 0, 0, 0, 0);
    // Connect AddRefs the channel if it retains it; always release our creation ref.
    ctx_channel_release_ptr(channel as usize);
    let hr_conn = match conn_res {
        Ok(h) => h,
        Err(h) => h,
    };
    if hr_conn < 0 {
        channel_state.disconnected.store(true, Ordering::Release);
        let s = channel_state
            .stub_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        checked_release(proxy_iface);
        drop(proxy_buf);
        if let Some(sp) = s {
            let _ = checked_call_method(sp.as_ptr(), 4, 0, 0, 0, 0, 0);
            drop(sp);
        }
        channel_state.drain_all_buffers();
        drop(channel_state);
        return Err(hr_conn);
    }

    enum PublishOutcome {
        Published,
        UseExisting(*mut c_void, Arc<CheckedComRef>),
        Failed(HRESULT),
    }

    let (outcome, cleanup) = {
        let mut inner = wrapper.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected || inner.deactivated || inner.server_epoch != expected_epoch {
            (
                PublishOutcome::Failed(RPC_E_DISCONNECTED),
                Some((proxy_buf, channel_state)),
            )
        } else if let Some(existing) = inner.ifaces.iter().find(|e| e.iid == *iid) {
            (
                PublishOutcome::UseExisting(
                    existing.proxy_iface as *mut c_void,
                    Arc::clone(&existing.proxy_buf),
                ),
                Some((proxy_buf, channel_state)),
            )
        } else if inner.ifaces.len() >= MAX_IFACES_PER_WRAPPER
            || inner.ifaces.try_reserve(1).is_err()
        {
            (
                PublishOutcome::Failed(E_OUTOFMEMORY),
                Some((proxy_buf, channel_state)),
            )
        } else {
            inner.ifaces.push(WrappedIfaceEntry {
                iid: *iid,
                proxy_iface: proxy_iface as usize,
                proxy_buf,
                channel_state,
            });
            (PublishOutcome::Published, None)
        }
    };

    if let Some((pb, cs)) = cleanup {
        cs.disconnected.store(true, Ordering::Release);
        let s = cs
            .stub_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let _ = checked_call_method(pb.as_ptr(), 4, 0, 0, 0, 0, 0);
        checked_release(proxy_iface);
        drop(pb);
        if let Some(sp) = s {
            let _ = checked_call_method(sp.as_ptr(), 4, 0, 0, 0, 0, 0);
            drop(sp);
        }
        cs.drain_all_buffers();
        drop(cs);
    }

    match outcome {
        PublishOutcome::Published => Ok(proxy_iface),
        PublishOutcome::UseExisting(existing_iface, keep_alive) => {
            let res = checked_add_ref(existing_iface);
            drop(keep_alive);
            res?;
            Ok(existing_iface)
        }
        PublishOutcome::Failed(hr) => Err(hr),
    }
}

unsafe fn std_wrapper_release_ptr(ptr: usize) -> u32 {
    let (remaining, dead) = WRAPPERS.release(ptr);
    if let Some(state) = dead {
        wrapper_disconnect_internal(&state);
        let server_unk = state
            .server_unk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(unk) = server_unk {
            // Release server_unk inside server_ctx when the apartment is still active.
            if current_apartment_id() == Some(state.apartment) {
                if let Some(target) = state.server_ctx.to_target() {
                    let mut unk_slot = Some(unk);
                    let _ = perform_callback_in_context(target, || {
                        drop(unk_slot.take());
                        S_OK
                    });
                    drop(unk_slot);
                } else {
                    drop(unk);
                }
            } else {
                drop(unk);
            }
        }
        drop(state);
    }
    remaining
}

// CStdWrapper::QueryInterface (slot 0) — retail combase.dll 0xa2490.
unsafe extern "win64" fn std_wrapper_qi(
    this: *mut StdWrapperShell,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let ptr = this as usize;
    let Some(state) = WRAPPERS.get(ptr) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let Some(cur_ctx) = current_active_context_target() else {
        return CO_E_NOTINITIALIZED;
    };
    // Retail CStdWrapper::QueryInterface validates client context in CtxEntry
    // list and returns RPC_E_WRONG_THREAD (0x8001010e) on mismatch.
    {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected {
            return RPC_E_DISCONNECTED;
        }
        if !inner.client_contexts.contains(&cur_ctx.ptr()) {
            return RPC_E_WRONG_THREAD;
        }
    }
    if is_not_impl_interface(&iid) {
        return E_NOINTERFACE;
    }
    if is_wrapper_impl_interface(&iid) {
        let Some((live_state, _)) = WRAPPERS.acquire_com_ref(ptr) else {
            return RPC_E_DISCONNECTED;
        };
        if write_out_ptr(ppv, live_state.base_ptr as *mut c_void).is_err() {
            std_wrapper_release_ptr(ptr);
            return E_POINTER;
        }
        return S_OK;
    }

    let (server_unk, server_epoch) = {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.disconnected || inner.deactivated {
            return RPC_E_DISCONNECTED;
        }
        let guard = state.server_unk.lock().unwrap_or_else(|e| e.into_inner());
        let Some(unk) = guard.as_ref().map(Arc::clone) else {
            return RPC_E_DISCONNECTED;
        };
        (unk, inner.server_epoch)
    };
    let Some(server_ctx) = state.server_ctx.to_target() else {
        drop(server_unk);
        return RPC_E_DISCONNECTED;
    };
    let mut wrapped_out: *mut c_void = null_mut();
    let hr = perform_callback_in_context(server_ctx, || {
        let iface = match checked_query(server_unk.as_ptr(), &iid) {
            Ok(p) => p,
            Err(h) => return h,
        };
        let res = wrapper_create_iface_proxy(&state, &iid, iface.as_ptr(), server_epoch);
        drop(iface);
        match res {
            Ok(p) => {
                wrapped_out = p;
                S_OK
            }
            Err(h) => h,
        }
    });
    drop(server_unk);
    if hr < 0 {
        return hr;
    }
    // Revalidate ppv strictly after cross-context proxy creation callbacks.
    if write_out_ptr(ppv, wrapped_out).is_err() {
        checked_release(wrapped_out);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn std_wrapper_add_ref(this: *mut StdWrapperShell) -> u32 {
    let refs = WRAPPERS.add_ref(this as usize);
    if refs > 0 {
        note_wrapper_add_ref(this as usize);
    }
    refs
}

unsafe extern "win64" fn std_wrapper_release(this: *mut StdWrapperShell) -> u32 {
    std_wrapper_release_ptr(this as usize)
}

unsafe extern "win64" fn std_wrapper_get_unmarshal_class(
    this: *mut StdWrapperShell,
    _riid: *const Guid,
    _pv: *mut c_void,
    _dw_dest_ctx: u32,
    _pv_dest_ctx: *mut c_void,
    _mshlflags: u32,
    _p_cid: *mut Guid,
) -> HRESULT {
    if !WRAPPERS.is_live(this as usize) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn std_wrapper_get_marshal_size_max(
    this: *mut StdWrapperShell,
    _riid: *const Guid,
    _pv: *mut c_void,
    _dw_dest_ctx: u32,
    _pv_dest_ctx: *mut c_void,
    _mshlflags: u32,
    _p_size: *mut u32,
) -> HRESULT {
    if !WRAPPERS.is_live(this as usize) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn std_wrapper_marshal_interface(
    this: *mut StdWrapperShell,
    _p_stm: *mut c_void,
    _riid: *const Guid,
    _pv: *mut c_void,
    _dw_dest_ctx: u32,
    _pv_dest_ctx: *mut c_void,
    _mshlflags: u32,
) -> HRESULT {
    if !WRAPPERS.is_live(this as usize) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn std_wrapper_unmarshal_interface(
    this: *mut StdWrapperShell,
    _p_stm: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    if !WRAPPERS.is_live(this as usize) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn std_wrapper_release_marshal_data(
    this: *mut StdWrapperShell,
    _p_stm: *mut c_void,
) -> HRESULT {
    if !WRAPPERS.is_live(this as usize) {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn std_wrapper_disconnect_object(
    this: *mut StdWrapperShell,
    _dw_reserved: u32,
) -> HRESULT {
    let Some(state) = WRAPPERS.get(this as usize) else {
        return E_INVALIDARG;
    };
    wrapper_disconnect_internal(&state);
    S_OK
}

// ---------------------------------------------------------------------------
// Exported CoCreateObjectInContext
// ---------------------------------------------------------------------------

unsafe fn resolve_std_object_context(
    p_ctx: *mut c_void,
    default_tok: usize,
) -> Result<OwnedContextRef, HRESULT> {
    if p_ctx as usize == default_tok {
        return ContextTarget::Default(default_tok).try_acquire_owned();
    }
    if let Some((state, _)) = OBJECT_CONTEXTS.acquire_com_ref(p_ctx as usize) {
        return Ok(OwnedContextRef::guest(state));
    }
    let std_ctx = match checked_query(p_ctx, &IID_ISTD_OBJECT_CONTEXT) {
        Ok(p) => p,
        Err(_) => return Err(E_INVALIDARG),
    };
    let raw = std_ctx.as_usize();
    if let Some((state, _)) = OBJECT_CONTEXTS.acquire_com_ref(raw) {
        drop(std_ctx);
        Ok(OwnedContextRef::guest(state))
    } else if raw == default_tok {
        let owned = ContextTarget::Default(default_tok).try_acquire_owned()?;
        drop(std_ctx);
        Ok(owned)
    } else {
        drop(std_ctx);
        Err(E_INVALIDARG)
    }
}

/// `HRESULT WINAPI CoCreateObjectInContext(IUnknown *pUnk, IObjContext *pCtx, REFIID riid, void **ppv)`
pub unsafe extern "win64" fn CoCreateObjectInContext(
    p_unk: *mut c_void,
    p_ctx: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    if p_unk.is_null()
        || p_ctx.is_null()
        || !is_valid_interface(p_unk)
        || !is_valid_interface(p_ctx)
    {
        return E_INVALIDARG;
    }
    if is_not_impl_interface(&iid) {
        return E_NOINTERFACE;
    }

    let Some(apt) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let Some(default_tok) = default_apartment_context_token() else {
        return CO_E_NOTINITIALIZED;
    };

    let server_ctx_owned = match resolve_std_object_context(p_ctx, default_tok) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let Some(server_ctx) = server_ctx_owned.to_target() else {
        return E_INVALIDARG;
    };

    if let ContextTarget::Guest(ref state) = server_ctx {
        let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if (inner.flags & CTXFLAG_FROZEN) == 0 {
            return E_INVALIDARG;
        }
        if inner.apartment != Some(apt) {
            return RPC_E_WRONG_THREAD;
        }
    }

    let Some(client_ctx) = current_active_context_target() else {
        return CO_E_NOTINITIALIZED;
    };
    // Retail CoCreateObjectInContext (0x15c831): server_ctx == client_ctx -> E_INVALIDARG.
    if client_ctx.ptr() == server_ctx.ptr() {
        return E_INVALIDARG;
    }

    let mut wrapped_out: *mut c_void = null_mut();
    let hr = perform_callback_in_context(server_ctx.clone(), || {
        // Inside server_ctx: QI pUnk for requested riid and canonical IUnknown.
        let requested_iface = match checked_query(p_unk, &iid) {
            Ok(p) => p,
            Err(h) => return h,
        };
        let canonical = match checked_query(p_unk, &IID_IUnknown) {
            Ok(p) => p,
            Err(h) => {
                drop(requested_iface);
                return h;
            }
        };

        let (wrapper, _created) = match find_or_create_wrapper(canonical.as_ptr(), &server_ctx, apt)
        {
            Ok(pair) => pair,
            Err(h) => {
                drop(canonical);
                drop(requested_iface);
                return h;
            }
        };
        drop(canonical);

        // Register client_ctx as an authorized calling context for this wrapper.
        let server_epoch = {
            let mut inner = wrapper.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disconnected || inner.deactivated {
                drop(inner);
                drop(requested_iface);
                std_wrapper_release_ptr(wrapper.base_ptr);
                return RPC_E_DISCONNECTED;
            }
            if !inner.client_contexts.contains(&client_ctx.ptr()) {
                if inner.client_contexts.len() >= MAX_CTX_ENTRIES_PER_WRAPPER
                    || inner.client_contexts.try_reserve(1).is_err()
                {
                    drop(inner);
                    drop(requested_iface);
                    std_wrapper_release_ptr(wrapper.base_ptr);
                    return E_OUTOFMEMORY;
                }
                inner.client_contexts.insert(client_ctx.ptr());
            }
            inner.server_epoch
        };

        if is_wrapper_impl_interface(&iid) {
            drop(requested_iface);
            wrapped_out = wrapper.base_ptr as *mut c_void;
            return S_OK;
        }

        let watch = WrapperAddRefWatch::start(wrapper.base_ptr);
        let proxy_res =
            wrapper_create_iface_proxy(&wrapper, &iid, requested_iface.as_ptr(), server_epoch);
        let added_outer_refs = watch.finish();
        drop(requested_iface);
        match proxy_res {
            Ok(proxy_iface) => {
                // If an aggregating proxy AddRef'd the outer wrapper on this thread,
                // release our temporary find_or_create_wrapper ref so the caller's
                // single Release tears down cleanly.
                if added_outer_refs > 0 {
                    std_wrapper_release_ptr(wrapper.base_ptr);
                }
                wrapped_out = proxy_iface;
                S_OK
            }
            Err(h) => {
                std_wrapper_release_ptr(wrapper.base_ptr);
                h
            }
        }
    });
    drop(server_ctx);
    drop(server_ctx_owned);

    if hr < 0 {
        return hr;
    }
    // Revalidate ppv strictly after cross-context wrapper & proxy callbacks.
    if write_out_ptr(ppv, wrapped_out).is_err() {
        checked_release(wrapped_out);
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Exported DcomChannelSetHResult
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI DcomChannelSetHResult(LPVOID pvReserved, ULONG *pulReserved, HRESULT appsHR)`
///
/// Retail `combase.dll`:
/// - Win10 `10.0.10240.16384` ord `273` (`0xb7b10`)
/// - Win11 `10.0.22621.317` ord `361` (`0x1cefc0` -> `DcomChannelSetHResultInternal`
///   `0x39ff0` / `PrivSetServerHRESULTInTLS` `0x1d3100`)
/// - Win11 `10.0.26100.863` ord `362` (`0x1745b0` -> `0x5f900`)
///
/// Records a non-zero server application `HRESULT` on the active `CCtxCall`
/// (retail `CCtxCall+0x7c`), consumed during `SYNCLEAVE` (`CPolicySet::FillBuffer`
/// `0xe0ad0`) and `SYNCRETURN` (`CPolicySet::Notify` `0xe0e86`) via
/// `CRpcCall::GetServerHR` (`0x1f4470`).
pub unsafe extern "win64" fn DcomChannelSetHResult(
    pv_reserved: *mut c_void,
    pul_reserved: *mut u32,
    apps_hr: HRESULT,
) -> HRESULT {
    if pv_reserved.is_null() {
        // Retail PrivSetServerHRESULTInTLS(pulReserved, appsHR) (22621 0x1d3100 / 26100 0x5f939).
        if !pul_reserved.is_null() {
            return E_INVALIDARG;
        }
        if apps_hr == S_OK {
            return S_OK;
        }
        if current_apartment_id().is_none() {
            return CO_E_NOTINITIALIZED;
        }
        let active_call = ACTIVE_SERVER_CALLS
            .try_with(|s| s.borrow().last().map(Arc::clone))
            .ok()
            .flatten();
        let Some(call) = active_call else {
            return RPC_E_CALL_COMPLETE;
        };
        if !call.active.load(Ordering::Acquire) {
            return E_UNEXPECTED;
        }
        call.set_server_hr(apps_hr);
        return S_OK;
    }

    // Retail direct CBaseCall** (&RPCOLEMESSAGE::reserved1) path (22621 0x39ff0 / 26100 0x5f919).
    if check(pv_reserved.cast(), size_of::<usize>(), false).is_err() {
        return E_POINTER;
    }
    let call_handle = pv_reserved.cast::<usize>().read_unaligned();
    if call_handle == 0 || apps_hr == S_OK {
        return S_OK;
    }
    if !CTX_CALLS.update_hr(call_handle, apps_hr) {
        return E_INVALIDARG;
    }
    S_OK
}

#[cfg(test)]
pub(super) fn wrapper_registry_counts() -> (usize, usize) {
    let inner = WRAPPERS.inner.lock().unwrap_or_else(|e| e.into_inner());
    (inner.live.len(), inner.by_key.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release, IID_IClassFactory};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::combase::{
        CoCreateInstance, CoGetContextToken, CoGetDefaultContext, CoGetObjectContext,
        CoInitializeEx, CoRegisterClassObject, CoRegisterPSClsid, CoRevokeClassObject,
        CoUninitialize,
    };
    use std::sync::atomic::AtomicU32;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const REGCLS_MULTIPLEUSE: u32 = 1;
    const IID_TEST_IFACE: Guid = guid("c1710001-1234-4567-89ab-cdef01234567");
    const CLSID_TEST_PS: Guid = guid("c1710002-1234-4567-89ab-cdef01234567");
    const PROP_ID_A: Guid = guid("c1710010-1234-4567-89ab-cdef01234567");
    const PROP_ID_B: Guid = guid("c1710011-1234-4567-89ab-cdef01234567");
    const POLICY_ID_1: Guid = guid("c1710020-1234-4567-89ab-cdef01234567");
    const POLICY_ID_2: Guid = guid("c1710021-1234-4567-89ab-cdef01234567");

    // -----------------------------------------------------------------------
    // Mock server COM object recording active context token on QI/Release/Invoke
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct MockServer {
        vtbl: *const usize,
        refs: AtomicU32,
        qi_ctx: AtomicUsize,
        release_ctx: AtomicUsize,
        invoke_ctx: AtomicUsize,
        invoke_count: AtomicU32,
        support_test_iface: bool,
    }

    static MOCK_SERVER_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn mock_srv_qi(
        this: *mut MockServer,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_unaligned(ppv, null_mut());
        let mut tok = 0usize;
        if CoGetContextToken(&mut tok) == S_OK {
            (*this).qi_ctx.store(tok, Ordering::SeqCst);
        }
        let Some(iid) = read_guid_checked(riid) else {
            return E_INVALIDARG;
        };
        if iid == IID_IUnknown || ((*this).support_test_iface && iid == IID_TEST_IFACE) {
            mock_srv_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_srv_add_ref(this: *mut MockServer) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_srv_release(this: *mut MockServer) -> u32 {
        let mut tok = 0usize;
        if CoGetContextToken(&mut tok) == S_OK {
            (*this).release_ctx.store(tok, Ordering::SeqCst);
        }
        (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_srv_ping(this: *mut MockServer) -> HRESULT {
        let mut tok = 0usize;
        if CoGetContextToken(&mut tok) == S_OK {
            (*this).invoke_ctx.store(tok, Ordering::SeqCst);
        }
        (*this).invoke_count.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    fn new_mock_server(support_test_iface: bool) -> Box<MockServer> {
        let vtbl = register_vtable_once(&MOCK_SERVER_VTBL, || {
            [
                mock_srv_qi as *const () as usize,
                mock_srv_add_ref as *const () as usize,
                mock_srv_release as *const () as usize,
                mock_srv_ping as *const () as usize,
            ]
        });
        Box::new(MockServer {
            vtbl,
            refs: AtomicU32::new(1),
            qi_ctx: AtomicUsize::new(0),
            release_ctx: AtomicUsize::new(0),
            invoke_ctx: AtomicUsize::new(0),
            invoke_count: AtomicU32::new(0),
            support_test_iface,
        })
    }

    // -----------------------------------------------------------------------
    // Mock PolicyMaker + Policy recording ordered events
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct MockPolicy {
        vtbl_maker: *const usize,
        vtbl_policy: *const usize,
        refs: AtomicU32,
        tag: u32,
        policy_id: Guid,
        log: *const Mutex<Vec<(u32, u32)>>,
    }

    static MOCK_MAKER_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    static MOCK_POLICY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

    unsafe fn mock_policy_from_pol(p: *mut c_void) -> *mut MockPolicy {
        ((p as usize) - offset_of!(MockPolicy, vtbl_policy)) as *mut MockPolicy
    }

    unsafe extern "win64" fn mock_maker_qi(
        this: *mut MockPolicy,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_unaligned(ppv, null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IPOLICY_MAKER {
            mock_maker_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IPOLICY {
            mock_maker_add_ref(this);
            write_unaligned(
                ppv,
                std::ptr::addr_of_mut!((*this).vtbl_policy) as *mut c_void,
            );
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_maker_add_ref(this: *mut MockPolicy) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_maker_release(this: *mut MockPolicy) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_maker_add_policies(
        this: *mut MockPolicy,
        ps: *mut c_void,
        _client_ctx: *mut c_void,
        _server_ctx: *mut c_void,
    ) -> HRESULT {
        let pol = std::ptr::addr_of_mut!((*this).vtbl_policy) as *mut c_void;
        let pid = (*this).policy_id;
        checked_call_method(
            ps,
            3,
            (CTXTYPE_CALL | CTXTYPE_ENTER | CTXTYPE_LEAVE | CTXTYPE_RETURN) as u64,
            (&pid as *const Guid) as u64,
            pol as u64,
            0,
            0,
        )
        .unwrap_or(E_FAIL)
    }

    unsafe extern "win64" fn mock_pol_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        mock_maker_qi(mock_policy_from_pol(this), riid, ppv)
    }

    unsafe extern "win64" fn mock_pol_add_ref(this: *mut c_void) -> u32 {
        mock_maker_add_ref(mock_policy_from_pol(this))
    }

    unsafe extern "win64" fn mock_pol_release(this: *mut c_void) -> u32 {
        mock_maker_release(mock_policy_from_pol(this))
    }

    unsafe fn record_pol_event(this: *mut c_void, kind: u32) -> HRESULT {
        let obj = mock_policy_from_pol(this);
        // Re-entrant COM query proves no internal lock is held during policy callbacks.
        let mut tok = 0usize;
        let _ = CoGetContextToken(&mut tok);
        (*(*obj).log)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(((*obj).tag, kind));
        S_OK
    }

    unsafe extern "win64" fn mock_pol_call(this: *mut c_void, _call: *mut c_void) -> HRESULT {
        record_pol_event(this, CALLTYPE_SYNCCALL)
    }
    unsafe extern "win64" fn mock_pol_enter(this: *mut c_void, _call: *mut c_void) -> HRESULT {
        record_pol_event(this, CALLTYPE_SYNCENTER)
    }
    unsafe extern "win64" fn mock_pol_leave(this: *mut c_void, _call: *mut c_void) -> HRESULT {
        record_pol_event(this, CALLTYPE_SYNCLEAVE)
    }
    unsafe extern "win64" fn mock_pol_return(this: *mut c_void, _call: *mut c_void) -> HRESULT {
        record_pol_event(this, CALLTYPE_SYNCRETURN)
    }

    fn new_mock_policy(tag: u32, policy_id: Guid, log: &Mutex<Vec<(u32, u32)>>) -> Box<MockPolicy> {
        let vtbl_maker = register_vtable_once(&MOCK_MAKER_VTBL, || {
            [
                mock_maker_qi as *const () as usize,
                mock_maker_add_ref as *const () as usize,
                mock_maker_release as *const () as usize,
                mock_maker_add_policies as *const () as usize,
                mock_maker_add_policies as *const () as usize,
                mock_maker_add_policies as *const () as usize,
            ]
        });
        let vtbl_policy = register_vtable_once(&MOCK_POLICY_VTBL, || {
            [
                mock_pol_qi as *const () as usize,
                mock_pol_add_ref as *const () as usize,
                mock_pol_release as *const () as usize,
                mock_pol_call as *const () as usize,
                mock_pol_enter as *const () as usize,
                mock_pol_leave as *const () as usize,
                mock_pol_return as *const () as usize,
            ]
        });
        Box::new(MockPolicy {
            vtbl_maker,
            vtbl_policy,
            refs: AtomicU32::new(1),
            tag,
            policy_id,
            log: log as *const _,
        })
    }

    // -----------------------------------------------------------------------
    // Mock IPSFactoryBuffer + Proxy + Stub for CoCreateObjectInContext custom IID
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct MockProxy {
        vtbl_buf: *const usize,
        vtbl_iface: *const usize,
        refs: AtomicU32,
        outer: *mut c_void,
        channel: Mutex<Option<usize>>,
    }

    #[repr(C)]
    struct MockStub {
        vtbl: *const usize,
        refs: AtomicU32,
        server: Mutex<Option<usize>>,
    }

    #[repr(C)]
    struct MockPsFactory {
        vtbl: *const usize,
        refs: AtomicU32,
    }

    static MOCK_PSF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    static MOCK_PROXY_BUF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    static MOCK_PROXY_IFACE_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    static MOCK_STUB_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

    unsafe fn proxy_from_iface(p: *mut c_void) -> *mut MockProxy {
        ((p as usize) - offset_of!(MockProxy, vtbl_iface)) as *mut MockProxy
    }

    unsafe extern "win64" fn mock_proxy_buf_qi(
        this: *mut MockProxy,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_unaligned(ppv, null_mut());
        if riid.read_unaligned() == IID_IUnknown {
            mock_proxy_buf_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_proxy_buf_add_ref(this: *mut MockProxy) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_proxy_buf_release(this: *mut MockProxy) -> u32 {
        let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        if rem == 0 {
            let ch = (*this)
                .channel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            drop(Box::from_raw(this));
            if let Some(c) = ch {
                checked_release(c as *mut c_void);
            }
        }
        rem
    }

    unsafe extern "win64" fn mock_proxy_connect(
        this: *mut MockProxy,
        channel: *mut c_void,
    ) -> HRESULT {
        let _ = com_call_add_ref(channel);
        let prev = (*this)
            .channel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(channel as usize);
        if let Some(old) = prev {
            checked_release(old as *mut c_void);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_proxy_disconnect(this: *mut MockProxy) {
        let prev = (*this)
            .channel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(old) = prev {
            checked_release(old as *mut c_void);
        }
    }

    unsafe extern "win64" fn mock_proxy_iface_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let p = proxy_from_iface(this);
        com_call_qi((*p).outer, riid, ppv)
    }

    unsafe extern "win64" fn mock_proxy_iface_add_ref(this: *mut c_void) -> u32 {
        let p = proxy_from_iface(this);
        com_call_add_ref((*p).outer)
    }

    unsafe extern "win64" fn mock_proxy_iface_release(this: *mut c_void) -> u32 {
        let p = proxy_from_iface(this);
        com_call_release((*p).outer)
    }

    unsafe extern "win64" fn mock_proxy_iface_ping(this: *mut c_void) -> HRESULT {
        let p = proxy_from_iface(this);
        let ch = *(*p).channel.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ch_ptr) = ch else {
            return RPC_E_DISCONNECTED;
        };
        let mut msg = RpcOleMessage {
            reserved1: null_mut(),
            data_representation: 0,
            _pad0: 0,
            buffer: null_mut(),
            cb_buffer: 4,
            i_method: 3,
            reserved2: [null_mut(); 5],
            rpc_flags: 0,
            _pad1: 0,
        };
        let mut status = 0u32;
        let hr_buf = checked_call_method(
            ch_ptr as *mut c_void,
            3,
            (&mut msg as *mut RpcOleMessage) as u64,
            (&IID_TEST_IFACE as *const Guid) as u64,
            0,
            0,
            0,
        )
        .unwrap_or(E_FAIL);
        if hr_buf < 0 {
            return hr_buf;
        }
        let hr_send = checked_call_method(
            ch_ptr as *mut c_void,
            4,
            (&mut msg as *mut RpcOleMessage) as u64,
            (&mut status as *mut u32) as u64,
            0,
            0,
            0,
        )
        .unwrap_or(E_FAIL);
        let _ = checked_call_method(
            ch_ptr as *mut c_void,
            5,
            (&mut msg as *mut RpcOleMessage) as u64,
            0,
            0,
            0,
            0,
        );
        hr_send
    }

    unsafe extern "win64" fn mock_stub_qi(
        this: *mut MockStub,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_unaligned(ppv, null_mut());
        if riid.read_unaligned() == IID_IUnknown {
            mock_stub_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_stub_add_ref(this: *mut MockStub) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_stub_release(this: *mut MockStub) -> u32 {
        let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        if rem == 0 {
            let srv = (*this)
                .server
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            drop(Box::from_raw(this));
            if let Some(s) = srv {
                checked_release(s as *mut c_void);
            }
        }
        rem
    }

    unsafe extern "win64" fn mock_stub_connect(
        this: *mut MockStub,
        p_unk: *mut c_void,
    ) -> HRESULT {
        let _ = com_call_add_ref(p_unk);
        let prev = (*this)
            .server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(p_unk as usize);
        if let Some(old) = prev {
            checked_release(old as *mut c_void);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_stub_disconnect(this: *mut MockStub) {
        let prev = (*this)
            .server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(old) = prev {
            checked_release(old as *mut c_void);
        }
    }

    unsafe extern "win64" fn mock_stub_invoke(
        this: *mut MockStub,
        _p_msg: *mut RpcOleMessage,
        _p_ch: *mut c_void,
    ) -> HRESULT {
        let srv = *(*this).server.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = srv else {
            return RPC_E_DISCONNECTED;
        };
        checked_call_method(s as *mut c_void, 3, 0, 0, 0, 0, 0).unwrap_or(E_FAIL)
    }

    unsafe extern "win64" fn mock_stub_noop(_this: *mut MockStub) -> usize {
        0
    }

    unsafe extern "win64" fn mock_psf_qi(
        this: *mut MockPsFactory,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_unaligned(ppv, null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IPS_FACTORY_BUFFER {
            mock_psf_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_psf_add_ref(this: *mut MockPsFactory) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_psf_release(this: *mut MockPsFactory) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_psf_create_proxy(
        _this: *mut MockPsFactory,
        p_unk_outer: *mut c_void,
        riid: *const Guid,
        pp_proxy: *mut *mut c_void,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if riid.read_unaligned() != IID_TEST_IFACE {
            return E_NOINTERFACE;
        }
        let vtbl_buf = register_vtable_once(&MOCK_PROXY_BUF_VTBL, || {
            [
                mock_proxy_buf_qi as *const () as usize,
                mock_proxy_buf_add_ref as *const () as usize,
                mock_proxy_buf_release as *const () as usize,
                mock_proxy_connect as *const () as usize,
                mock_proxy_disconnect as *const () as usize,
            ]
        });
        let vtbl_iface = register_vtable_once(&MOCK_PROXY_IFACE_VTBL, || {
            [
                mock_proxy_iface_qi as *const () as usize,
                mock_proxy_iface_add_ref as *const () as usize,
                mock_proxy_iface_release as *const () as usize,
                mock_proxy_iface_ping as *const () as usize,
            ]
        });
        let raw = Box::into_raw(Box::new(MockProxy {
            vtbl_buf,
            vtbl_iface,
            refs: AtomicU32::new(1),
            outer: p_unk_outer,
            channel: Mutex::new(None),
        }));
        let _ = com_call_add_ref(p_unk_outer);
        write_unaligned(pp_proxy, raw as *mut c_void);
        write_unaligned(ppv, std::ptr::addr_of_mut!((*raw).vtbl_iface) as *mut c_void);
        S_OK
    }

    unsafe extern "win64" fn mock_psf_create_stub(
        _this: *mut MockPsFactory,
        riid: *const Guid,
        p_unk_server: *mut c_void,
        pp_stub: *mut *mut c_void,
    ) -> HRESULT {
        if riid.read_unaligned() != IID_TEST_IFACE {
            return E_NOINTERFACE;
        }
        let vtbl = register_vtable_once(&MOCK_STUB_VTBL, || {
            let noop = mock_stub_noop as *const () as usize;
            [
                mock_stub_qi as *const () as usize,
                mock_stub_add_ref as *const () as usize,
                mock_stub_release as *const () as usize,
                mock_stub_connect as *const () as usize,
                mock_stub_disconnect as *const () as usize,
                mock_stub_invoke as *const () as usize,
                noop,
                noop,
                noop,
                noop,
            ]
        });
        let _ = com_call_add_ref(p_unk_server);
        let raw = Box::into_raw(Box::new(MockStub {
            vtbl,
            refs: AtomicU32::new(1),
            server: Mutex::new(Some(p_unk_server as usize)),
        }));
        write_unaligned(pp_stub, raw as *mut c_void);
        S_OK
    }

    fn new_mock_ps_factory() -> Box<MockPsFactory> {
        let vtbl = register_vtable_once(&MOCK_PSF_VTBL, || {
            [
                mock_psf_qi as *const () as usize,
                mock_psf_add_ref as *const () as usize,
                mock_psf_release as *const () as usize,
                mock_psf_create_proxy as *const () as usize,
                mock_psf_create_stub as *const () as usize,
            ]
        });
        Box::new(MockPsFactory {
            vtbl,
            refs: AtomicU32::new(1),
        })
    }

    #[test]
    fn clsid_object_context_properties_enum_flags_and_freeze() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // Both CoCreateInstance and CoGetClassObject expose CLSID_ObjectContext.
            let mut cf: *mut c_void = null_mut();
            assert_eq!(
                CoGetClassObject(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    CLSCTX_INPROC_SERVER,
                    null_mut(),
                    (&IID_IClassFactory as *const Guid).cast(),
                    &mut cf,
                ),
                S_OK
            );
            assert!(!cf.is_null());
            let mut ctx_from_cf: *mut c_void = null_mut();
            assert_eq!(
                checked_call_method(
                    cf,
                    3,
                    0,
                    (&IID_IObjContext as *const Guid) as u64,
                    (&mut ctx_from_cf as *mut *mut c_void) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert!(!ctx_from_cf.is_null());
            com_call_release(ctx_from_cf);
            com_call_release(cf);

            let mut ctx: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx,
                ),
                S_OK
            );
            assert!(!ctx.is_null());

            // Reject aggregation.
            let dummy = new_mock_server(false);
            let mut agg_out: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    (&*dummy as *const MockServer) as *mut c_void,
                    CLSCTX_INPROC_SERVER,
                    (&IID_IUnknown as *const Guid).cast(),
                    &mut agg_out,
                ),
                CLASS_E_NOAGGREGATION
            );
            assert!(agg_out.is_null());

            // Property lifecycle: SetProperty, duplicate reject, GetProperty, RemoveProperty, EnumContextProps.
            let prop_a = new_mock_server(false);
            let prop_b = new_mock_server(false);
            let pa = (&*prop_a as *const MockServer) as *mut c_void;
            let pb = (&*prop_b as *const MockServer) as *mut c_void;

            assert_eq!(
                checked_call_method(ctx, 3, (&PROP_ID_A as *const Guid) as u64, 0x11, 0, 0, 0),
                Ok(E_INVALIDARG)
            );
            assert_eq!(
                checked_call_method(
                    ctx,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0x11,
                    pa as u64,
                    0,
                    0
                ),
                Ok(S_OK)
            );
            assert_eq!(prop_a.refs.load(Ordering::Acquire), 2);
            // Duplicate policyId rejected with E_FAIL.
            assert_eq!(
                checked_call_method(
                    ctx,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0x22,
                    pb as u64,
                    0,
                    0
                ),
                Ok(E_FAIL)
            );
            assert_eq!(
                checked_call_method(
                    ctx,
                    3,
                    (&PROP_ID_B as *const Guid) as u64,
                    0x33,
                    pb as u64,
                    0,
                    0
                ),
                Ok(S_OK)
            );

            // Unaligned GetProperty check.
            let mut raw_flags = [0xAAu8; 6];
            let mut raw_unk = [0x55u8; 10];
            assert_eq!(
                checked_call_method(
                    ctx,
                    5,
                    (&PROP_ID_A as *const Guid) as u64,
                    raw_flags.as_mut_ptr().add(1) as u64,
                    raw_unk.as_mut_ptr().add(1) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(raw_flags[0], 0xAA);
            assert_eq!(raw_flags[5], 0xAA);
            assert_eq!(raw_unk[0], 0x55);
            assert_eq!(raw_unk[9], 0x55);
            assert_eq!(raw_flags.as_ptr().add(1).cast::<u32>().read_unaligned(), 0x11);
            let got_a = raw_unk
                .as_ptr()
                .add(1)
                .cast::<*mut c_void>()
                .read_unaligned();
            assert_eq!(got_a, pa);
            com_call_release(got_a);

            // EnumContextProps: Count, Next, Reset, Skip, Clone.
            let mut enum_ptr: *mut c_void = null_mut();
            assert_eq!(
                checked_call_method(
                    ctx,
                    6,
                    (&mut enum_ptr as *mut *mut c_void) as u64,
                    0,
                    0,
                    0,
                    0
                ),
                Ok(S_OK)
            );
            let mut count = 0u32;
            assert_eq!(
                checked_call_method(enum_ptr, 7, (&mut count as *mut u32) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_eq!(count, 2);
            let mut items = [ContextProperty {
                policy_id: Guid::ZERO,
                flags: 0,
                _pad: 0,
                p_unk: null_mut(),
            }; 2];
            let mut fetched = 0u32;
            assert_eq!(
                checked_call_method(
                    enum_ptr,
                    3,
                    2,
                    items.as_mut_ptr() as u64,
                    (&mut fetched as *mut u32) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(fetched, 2);
            assert_eq!(items[0].policy_id, PROP_ID_A);
            assert_eq!(items[1].policy_id, PROP_ID_B);
            com_call_release(items[0].p_unk);
            com_call_release(items[1].p_unk);
            com_call_release(enum_ptr);

            // RemoveProperty works before Freeze, fails after Freeze.
            assert_eq!(
                checked_call_method(ctx, 4, (&PROP_ID_B as *const Guid) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_eq!(prop_b.refs.load(Ordering::Acquire), 1);

            // Context flags + IGetContextId + Freeze.
            assert_eq!(checked_call_method(ctx, 11, 0x40, 0, 0, 0, 0), Ok(S_OK));
            let mut flags = 0u32;
            assert_eq!(
                checked_call_method(ctx, 13, (&mut flags as *mut u32) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_eq!(flags, 0x40);
            assert_eq!(checked_call_method(ctx, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(
                checked_call_method(ctx, 13, (&mut flags as *mut u32) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_eq!(flags & CTXFLAG_FROZEN, CTXFLAG_FROZEN);
            assert_eq!(
                checked_call_method(
                    ctx,
                    3,
                    (&PROP_ID_B as *const Guid) as u64,
                    0,
                    pb as u64,
                    0,
                    0
                ),
                Ok(E_FAIL)
            );
            assert_eq!(
                checked_call_method(ctx, 4, (&PROP_ID_A as *const Guid) as u64, 0, 0, 0, 0),
                Ok(E_FAIL)
            );
            assert_eq!(
                checked_call_method(ctx, 11, 0x80, 0, 0, 0, 0),
                Ok(E_UNEXPECTED)
            );

            let mut id_iface: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ctx, &IID_IGET_CONTEXT_ID, &mut id_iface), S_OK);
            let mut ctx_id = Guid::ZERO;
            assert_eq!(
                checked_call_method(id_iface, 3, (&mut ctx_id as *mut Guid) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_ne!(ctx_id, Guid::ZERO);
            com_call_release(id_iface);

            com_call_release(ctx);
            assert_eq!(prop_a.refs.load(Ordering::Acquire), 1);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn service_domain_push_pop_nesting_and_policy_ordering() {
        std::thread::spawn(|| unsafe {
            // Uninitialized validation.
            let mut pop_out: *mut c_void = 1 as *mut c_void;
            assert_eq!(CoPushServiceDomain(null_mut()), E_INVALIDARG);
            assert_eq!(CoPopServiceDomain(null_mut()), E_INVALIDARG);
            assert_eq!(CoPopServiceDomain(&mut pop_out), CONTEXT_E_NOCONTEXT);
            assert!(pop_out.is_null());

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut def_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut def_tok), S_OK);

            // Create two contexts with IPolicyMaker properties.
            let log = Mutex::new(Vec::<(u32, u32)>::new());
            let pol1 = new_mock_policy(1, POLICY_ID_1, &log);
            let pol2 = new_mock_policy(2, POLICY_ID_2, &log);

            let mut ctx1: *mut c_void = null_mut();
            let mut ctx2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx1,
                ),
                S_OK
            );
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx2,
                ),
                S_OK
            );

            // Unfrozen context cannot be pushed.
            assert_eq!(CoPushServiceDomain(ctx1), E_INVALIDARG);

            assert_eq!(
                checked_call_method(
                    ctx1,
                    3,
                    (&POLICY_ID_1 as *const Guid) as u64,
                    0,
                    (&*pol1 as *const MockPolicy) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(
                checked_call_method(
                    ctx1,
                    3,
                    (&POLICY_ID_2 as *const Guid) as u64,
                    0,
                    (&*pol2 as *const MockPolicy) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(checked_call_method(ctx1, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(checked_call_method(ctx2, 7, 0, 0, 0, 0, 0), Ok(S_OK));

            // Push ctx1 -> active context becomes ctx1, default context remains def_tok.
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cur_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut cur_tok), S_OK);
            assert_eq!(cur_tok, ctx1 as usize);

            let mut active_obj: *mut c_void = null_mut();
            assert_eq!(CoGetObjectContext(&IID_IObjContext, &mut active_obj), S_OK);
            assert_eq!(active_obj, ctx1);
            com_call_release(active_obj);

            let mut def_obj: *mut c_void = null_mut();
            assert_eq!(
                CoGetDefaultContext(APTTYPE_CURRENT, &IID_IObjContext, &mut def_obj),
                S_OK
            );
            assert_eq!(def_obj as usize, def_tok);
            com_call_release(def_obj);

            // Pushing the already-current context returns E_INVALIDARG.
            assert_eq!(CoPushServiceDomain(ctx1), E_INVALIDARG);

            // Forward policy order on enter: Call(1), Call(2), Enter(1), Enter(2).
            assert_eq!(
                *log.lock().unwrap(),
                vec![
                    (1, CALLTYPE_SYNCCALL),
                    (2, CALLTYPE_SYNCCALL),
                    (1, CALLTYPE_SYNCENTER),
                    (2, CALLTYPE_SYNCENTER),
                ]
            );
            log.lock().unwrap().clear();

            // Nested push ctx2 -> pop returns ctx2, restores ctx1.
            assert_eq!(CoPushServiceDomain(ctx2), S_OK);
            assert_eq!(CoGetContextToken(&mut cur_tok), S_OK);
            assert_eq!(cur_tok, ctx2 as usize);

            // Unaligned CoPopServiceDomain check.
            let mut raw_pop = [0xC3u8; 10];
            assert_eq!(
                CoPopServiceDomain(raw_pop.as_mut_ptr().add(1).cast()),
                S_OK
            );
            assert_eq!(raw_pop[0], 0xC3);
            assert_eq!(raw_pop[9], 0xC3);
            let popped2 = raw_pop
                .as_ptr()
                .add(1)
                .cast::<*mut c_void>()
                .read_unaligned();
            assert_eq!(popped2, ctx2);
            com_call_release(popped2);
            assert_eq!(CoGetContextToken(&mut cur_tok), S_OK);
            assert_eq!(cur_tok, ctx1 as usize);

            log.lock().unwrap().clear();
            let mut popped1: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped1), S_OK);
            assert_eq!(popped1, ctx1);
            com_call_release(popped1);
            assert_eq!(CoGetContextToken(&mut cur_tok), S_OK);
            assert_eq!(cur_tok, def_tok);

            // Reverse policy order on leave: Leave(2), Leave(1), Return(2), Return(1).
            assert_eq!(
                *log.lock().unwrap(),
                vec![
                    (2, CALLTYPE_SYNCLEAVE),
                    (1, CALLTYPE_SYNCLEAVE),
                    (2, CALLTYPE_SYNCRETURN),
                    (1, CALLTYPE_SYNCRETURN),
                ]
            );

            // Extra pop returns CONTEXT_E_NOCONTEXT.
            assert_eq!(CoPopServiceDomain(&mut popped1), CONTEXT_E_NOCONTEXT);
            assert!(popped1.is_null());

            com_call_release(ctx2);
            com_call_release(ctx1);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn create_object_in_context_wrapper_affinity_and_proxy_channel() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut def_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut def_tok), S_OK);

            let mut ctx1: *mut c_void = null_mut();
            let mut ctx2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx1,
                ),
                S_OK
            );
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx2,
                ),
                S_OK
            );
            assert_eq!(checked_call_method(ctx1, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(checked_call_method(ctx2, 7, 0, 0, 0, 0, 0), Ok(S_OK));

            let srv = new_mock_server(true);
            let srv_ptr = (&*srv as *const MockServer) as *mut c_void;

            // Error contracts: null, IStdIdentity, INoMarshal, non-context, same context.
            let mut out: *mut c_void = 1 as *mut c_void;
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_IUnknown, null_mut()),
                E_POINTER
            );
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_ISTD_IDENTITY, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_INoMarshal, &mut out),
                E_NOINTERFACE
            );
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, srv_ptr, &IID_IUnknown, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, def_tok as *mut c_void, &IID_IUnknown, &mut out),
                E_INVALIDARG
            );

            // Unregistered custom IID returns REGDB_E_IIDNOTREG.
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_TEST_IFACE, &mut out),
                REGDB_E_IIDNOTREG
            );
            assert!(out.is_null());

            // Wrap for IID_IUnknown: server QI observes ctx1; wrapper enforces client-context affinity.
            let mut wrapped: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_IUnknown, &mut wrapped),
                S_OK
            );
            assert!(!wrapped.is_null());
            assert_ne!(wrapped, srv_ptr);
            assert_eq!(srv.qi_ctx.load(Ordering::SeqCst), ctx1 as usize);

            let mut std_w: *mut c_void = null_mut();
            assert_eq!(com_call_qi(wrapped, &IID_ISTD_WRAPPER, &mut std_w), S_OK);
            assert_eq!(std_w, wrapped);
            com_call_release(std_w);

            // Switching to ctx2 makes QI on the wrapper fail with RPC_E_WRONG_THREAD.
            assert_eq!(CoPushServiceDomain(ctx2), S_OK);
            assert_eq!(
                com_call_qi(wrapped, &IID_IUnknown, &mut std_w),
                RPC_E_WRONG_THREAD
            );
            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);

            // Register custom IPSFactoryBuffer for IID_TEST_IFACE and invoke across contexts.
            let psf = new_mock_ps_factory();
            let mut reg_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    (&CLSID_TEST_PS as *const Guid).cast(),
                    (&*psf as *const MockPsFactory) as *mut c_void,
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut reg_cookie,
                ),
                S_OK
            );
            assert_eq!(CoRegisterPSClsid(&IID_TEST_IFACE, &CLSID_TEST_PS), S_OK);

            let mut proxy_iface: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_TEST_IFACE, &mut proxy_iface),
                S_OK
            );
            assert!(!proxy_iface.is_null());
            assert_eq!(
                checked_call_method(proxy_iface, 3, 0, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_eq!(srv.invoke_count.load(Ordering::SeqCst), 1);
            assert_eq!(srv.invoke_ctx.load(Ordering::SeqCst), ctx1 as usize);
            // Caller context restored to default after cross-context method call.
            let mut after_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut after_tok), S_OK);
            assert_eq!(after_tok, def_tok);

            com_call_release(proxy_iface);
            com_call_release(wrapped);
            assert_eq!(srv.release_ctx.load(Ordering::SeqCst), ctx1 as usize);
            assert_eq!(srv.refs.load(Ordering::Acquire), 1);

            assert_eq!(CoRevokeClassObject(reg_cookie), S_OK);
            com_call_release(ctx2);
            com_call_release(ctx1);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    // -----------------------------------------------------------------------
    // Regression tests: object lifetime races, resurrection, secondary-iface
    // reentrant Release UAF, callback validation, output revalidation, bounds,
    // and uninitialize_thread callback reentry after PROXY_APARTMENT cleared.
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct HookComObj {
        vtbl: *const usize,
        refs: AtomicU32,
        on_add_ref: Option<unsafe fn(*mut HookComObj)>,
        on_release: Option<unsafe fn(*mut HookComObj)>,
        arg0: AtomicUsize,
        arg1: AtomicUsize,
        hits: AtomicU32,
    }

    static HOOK_COM_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

    unsafe extern "win64" fn hook_qi(
        this: *mut HookComObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_unaligned(ppv, null_mut());
        let Some(iid) = read_guid_checked(riid) else {
            return E_INVALIDARG;
        };
        if iid == IID_IUnknown {
            hook_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn hook_add_ref(this: *mut HookComObj) -> u32 {
        let next = (*this).refs.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(f) = (*this).on_add_ref {
            f(this);
        }
        next
    }

    unsafe extern "win64" fn hook_release(this: *mut HookComObj) -> u32 {
        let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        if let Some(f) = (*this).on_release {
            f(this);
        }
        rem
    }

    fn new_hook_obj(
        on_add_ref: Option<unsafe fn(*mut HookComObj)>,
        on_release: Option<unsafe fn(*mut HookComObj)>,
    ) -> Box<HookComObj> {
        let vtbl = register_vtable_once(&HOOK_COM_VTBL, || {
            [
                hook_qi as *const () as usize,
                hook_add_ref as *const () as usize,
                hook_release as *const () as usize,
            ]
        });
        Box::new(HookComObj {
            vtbl,
            refs: AtomicU32::new(1),
            on_add_ref,
            on_release,
            arg0: AtomicUsize::new(0),
            arg1: AtomicUsize::new(0),
            hits: AtomicU32::new(0),
        })
    }

    #[test]
    fn prevent_resurrection_and_reentrant_release_uaf_including_secondary_interfaces() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // 1. Property Release callback tries to resurrect & re-release primary and
            //    secondary interfaces on the dying GuestObjectContext.
            unsafe fn reenter_dying_ctx(h: *mut HookComObj) {
                (*h).hits.fetch_add(1, Ordering::SeqCst);
                let primary = (*h).arg0.load(Ordering::Acquire) as *mut c_void;
                let cb_iface = (*h).arg1.load(Ordering::Acquire) as *mut c_void;
                let thd_iface = (primary as usize
                    + offset_of!(GuestObjectContextShell, vtbl_threading))
                    as *mut c_void;
                let id_iface = (primary as usize
                    + offset_of!(GuestObjectContextShell, vtbl_ctx_id))
                    as *mut c_void;

                assert_eq!(guest_ctx_add_ref(primary.cast()), 0);
                assert_eq!(guest_ctx_release(primary.cast()), 0);
                assert_eq!(guest_ctx_cb_add_ref(cb_iface), 0);
                assert_eq!(guest_ctx_cb_release(cb_iface), 0);
                assert_eq!(guest_ctx_thd_add_ref(thd_iface), 0);
                assert_eq!(guest_ctx_thd_release(thd_iface), 0);
                assert_eq!(guest_ctx_id_add_ref(id_iface), 0);
                assert_eq!(guest_ctx_id_release(id_iface), 0);

                let mut out: *mut c_void = 1 as *mut c_void;
                assert_eq!(guest_ctx_qi(primary.cast(), &IID_IUnknown, &mut out), E_INVALIDARG);
                assert!(out.is_null());
                assert_eq!(guest_ctx_cb_qi(cb_iface, &IID_IUnknown, &mut out), E_INVALIDARG);
                assert!(out.is_null());
                let mut g = Guid::ZERO;
                assert_eq!(guest_ctx_get_context_id(id_iface, &mut g), E_INVALIDARG);
                let mut apt = 0i32;
                assert_eq!(guest_ctx_get_apt_type(thd_iface, &mut apt), E_INVALIDARG);
            }

            let mut ctx: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx,
                ),
                S_OK
            );
            let mut cb_iface: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ctx, &IID_IContextCallback, &mut cb_iface), S_OK);

            let hook = new_hook_obj(None, Some(reenter_dying_ctx));
            hook.arg0.store(ctx as usize, Ordering::Release);
            hook.arg1.store(cb_iface as usize, Ordering::Release);
            assert_eq!(
                checked_call_method(
                    ctx,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0,
                    (&*hook as *const HookComObj) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(hook.refs.load(Ordering::Acquire), 2);

            // Release primary, then release last ref via secondary IContextCallback.
            assert_eq!(com_call_release(ctx), 1);
            assert_eq!(com_call_release(cb_iface), 0);
            assert_eq!(hook.hits.load(Ordering::SeqCst), 1);
            assert_eq!(hook.refs.load(Ordering::Acquire), 1);

            // 2. Reentrant Release of last ref via secondary IContextCallback inside ContextCallback.
            unsafe extern "win64" fn release_self_in_cb(param: *mut c_void) -> HRESULT {
                let cb_ptr = param;
                let rem = com_call_release(cb_ptr);
                // Active context + perform_callback_in_context keeps ref alive until return.
                assert!(rem >= 1);
                S_OK
            }

            let mut ctx2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx2,
                ),
                S_OK
            );
            assert_eq!(checked_call_method(ctx2, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            let mut cb2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ctx2, &IID_IContextCallback, &mut cb2), S_OK);
            assert_eq!(com_call_release(ctx2), 1); // Only cb2 owns a caller ref now.

            assert_eq!(
                checked_call_method(
                    cb2,
                    3,
                    (release_self_in_cb as *const () as usize) as u64,
                    cb2 as u64,
                    (&IID_IContextCallback as *const Guid) as u64,
                    5,
                    0,
                ),
                Ok(S_OK)
            );
            // Context was cleanly torn down when ContextCallback finished; cannot resurrect.
            assert_eq!(guest_ctx_cb_add_ref(cb2), 0);
            assert_eq!(guest_ctx_add_ref(ctx2.cast()), 0);

            // 3. StdWrapper server Release callback cannot resurrect dying wrapper.
            unsafe fn reenter_dying_wrapper(h: *mut HookComObj) {
                let wrapper = (*h).arg0.load(Ordering::Acquire) as *mut c_void;
                // QI temporaries are also released during creation, before
                // the caller receives its first wrapper pointer.
                if wrapper.is_null() {
                    return;
                }
                (*h).hits.fetch_add(1, Ordering::SeqCst);
                assert_eq!(std_wrapper_add_ref(wrapper.cast()), 0);
                assert_eq!(std_wrapper_release(wrapper.cast()), 0);
                let mut out: *mut c_void = 1 as *mut c_void;
                assert_eq!(
                    std_wrapper_qi(wrapper.cast(), &IID_IUnknown, &mut out),
                    E_INVALIDARG
                );
                assert!(out.is_null());
            }

            let mut ctx3: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx3,
                ),
                S_OK
            );
            assert_eq!(checked_call_method(ctx3, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            let srv = new_hook_obj(None, Some(reenter_dying_wrapper));
            let mut wrapped: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(
                    (&*srv as *const HookComObj) as *mut c_void,
                    ctx3,
                    &IID_IUnknown,
                    &mut wrapped,
                ),
                S_OK
            );
            srv.arg0.store(wrapped as usize, Ordering::Release);
            assert_eq!(com_call_release(wrapped), 0);
            assert_eq!(srv.hits.load(Ordering::SeqCst), 1);
            assert_eq!(srv.refs.load(Ordering::Acquire), 1);

            com_call_release(ctx3);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn callback_validation_and_output_revalidation_reject_hazards() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            let mut ctx: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx,
                ),
                S_OK
            );

            // 1. Non-executable callback function pointer and host dylib target rejected.
            let mut non_exec_data = [0xC3u8; 16];
            assert_eq!(checked_call_method(ctx, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            let mut cb_iface: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ctx, &IID_IContextCallback, &mut cb_iface), S_OK);
            assert_eq!(
                checked_call_method(
                    cb_iface,
                    3,
                    non_exec_data.as_mut_ptr() as u64,
                    0,
                    (&IID_IContextCallback as *const Guid) as u64,
                    5,
                    0,
                ),
                Ok(E_POINTER)
            );
            let dylib_fn = libc::strlen as *const () as usize;
            assert_eq!(
                checked_call_method(
                    cb_iface,
                    3,
                    dylib_fn as u64,
                    0,
                    (&IID_IContextCallback as *const Guid) as u64,
                    5,
                    0,
                ),
                Ok(E_POINTER)
            );
            com_call_release(cb_iface);
            com_call_release(ctx);

            // 2. Forged COM object with non-executable vtable or spliced internal methods rejected.
            let mut bad_vtbl = [
                non_exec_data.as_mut_ptr() as usize,
                non_exec_data.as_mut_ptr() as usize,
                non_exec_data.as_mut_ptr() as usize,
            ];
            let mut bad_obj: *mut usize = bad_vtbl.as_mut_ptr();
            let mut spliced_vtbl = [
                guest_ctx_qi as *const () as usize,
                guest_ctx_add_ref as *const () as usize,
                guest_ctx_release as *const () as usize,
            ];
            let mut spliced_obj: *mut usize = spliced_vtbl.as_mut_ptr();

            let mut ctx2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx2,
                ),
                S_OK
            );
            assert_eq!(
                checked_call_method(
                    ctx2,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0,
                    (&mut bad_obj as *mut *mut usize) as u64,
                    0,
                    0,
                ),
                Ok(E_INVALIDARG)
            );
            assert_eq!(
                checked_call_method(
                    ctx2,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0,
                    (&mut spliced_obj as *mut *mut usize) as u64,
                    0,
                    0,
                ),
                Ok(E_INVALIDARG)
            );
            assert_eq!(
                CoPushServiceDomain((&mut spliced_obj as *mut *mut usize).cast()),
                E_INVALIDARG
            );

            // 3. Output revalidation: property AddRef marks output page PAGE_READONLY mid-GetProperty.
            unsafe fn protect_page_readonly(h: *mut HookComObj) {
                let page = (*h).arg0.load(Ordering::Acquire) as *mut c_void;
                if !page.is_null() {
                    (*h).arg0.store(0, Ordering::Release);
                    let mut old = 0u32;
                    let _ = VirtualProtect(page, 4096, PAGE_READONLY, &mut old);
                }
            }

            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());

            let prop = new_hook_obj(Some(protect_page_readonly), None);
            assert_eq!(
                checked_call_method(
                    ctx2,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0x77,
                    (&*prop as *const HookComObj) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(prop.refs.load(Ordering::Acquire), 2);

            // Arm output-page protection flip for GetProperty's AddRef callback.
            prop.arg0.store(page as usize, Ordering::Release);
            let mut flags = 0u32;
            let hr = checked_call_method(
                ctx2,
                5,
                (&PROP_ID_A as *const Guid) as u64,
                (&mut flags as *mut u32) as u64,
                page as u64,
                0,
                0,
            );
            assert_eq!(hr, Ok(E_POINTER));
            // Ref acquired for caller must have been rolled back on revalidation failure!
            assert_eq!(prop.refs.load(Ordering::Acquire), 2);

            let mut old = 0u32;
            assert_ne!(VirtualProtect(page, 4096, PAGE_READWRITE, &mut old), 0);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            com_call_release(ctx2);
            assert_eq!(prop.refs.load(Ordering::Acquire), 1);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn bounded_rpc_buffers_policies_and_service_domain_frames() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut def_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut def_tok), S_OK);

            // 1. Bounded RPC channel buffers (single cap + per-channel count cap + cleanup).
            let global_bytes_before = GLOBAL_CHANNEL_BUFFER_BYTES.load(Ordering::Acquire);
            let server_ctx_owned = ContextTarget::Default(def_tok).try_acquire_owned().unwrap();
            let ch_state = Arc::new(ChannelState {
                id: next_channel_id(),
                wrapper_ptr: 0,
                iid: IID_TEST_IFACE,
                server_ctx: server_ctx_owned,
                disconnected: AtomicBool::new(false),
                stub_buf: Mutex::new(None),
                buffers: Mutex::new(ChannelBuffers {
                    entries: HashMap::new(),
                    client_calls: HashSet::new(),
                    total_bytes: 0,
                    pending_count: 0,
                }),
            });
            let ch = create_ctx_channel(Arc::clone(&ch_state)).unwrap();

            let mut big_msg = RpcOleMessage {
                reserved1: null_mut(),
                data_representation: 0,
                _pad0: 0,
                buffer: null_mut(),
                cb_buffer: (MAX_CTX_CHANNEL_BUFFER as u32) + 1,
                i_method: 3,
                reserved2: [null_mut(); 5],
                rpc_flags: 0,
                _pad1: 0,
            };
            assert_eq!(
                checked_call_method(
                    ch,
                    3,
                    (&mut big_msg as *mut RpcOleMessage) as u64,
                    (&IID_TEST_IFACE as *const Guid) as u64,
                    0,
                    0,
                    0,
                ),
                Ok(E_OUTOFMEMORY)
            );

            let mut msgs = Vec::new();
            for _ in 0..MAX_BUFFERS_PER_CHANNEL {
                let mut m = RpcOleMessage {
                    reserved1: null_mut(),
                    data_representation: 0,
                    _pad0: 0,
                    buffer: null_mut(),
                    cb_buffer: 64,
                    i_method: 3,
                    reserved2: [null_mut(); 5],
                    rpc_flags: 0,
                    _pad1: 0,
                };
                assert_eq!(
                    checked_call_method(
                        ch,
                        3,
                        (&mut m as *mut RpcOleMessage) as u64,
                        (&IID_TEST_IFACE as *const Guid) as u64,
                        0,
                        0,
                        0,
                    ),
                    Ok(S_OK)
                );
                assert!(!m.buffer.is_null());
                msgs.push(m);
            }
            let mut overflow_msg = RpcOleMessage {
                reserved1: null_mut(),
                data_representation: 0,
                _pad0: 0,
                buffer: null_mut(),
                cb_buffer: 64,
                i_method: 3,
                reserved2: [null_mut(); 5],
                rpc_flags: 0,
                _pad1: 0,
            };
            assert_eq!(
                checked_call_method(
                    ch,
                    3,
                    (&mut overflow_msg as *mut RpcOleMessage) as u64,
                    (&IID_TEST_IFACE as *const Guid) as u64,
                    0,
                    0,
                    0,
                ),
                Ok(E_OUTOFMEMORY)
            );
            // Freeing one buffer restores capacity; releasing channel drains remaining buffers.
            assert_eq!(
                checked_call_method(ch, 5, (&mut msgs[0] as *mut RpcOleMessage) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_eq!(
                checked_call_method(
                    ch,
                    3,
                    (&mut overflow_msg as *mut RpcOleMessage) as u64,
                    (&IID_TEST_IFACE as *const Guid) as u64,
                    0,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            com_call_release(ch);
            drop(ch_state);
            assert_eq!(
                GLOBAL_CHANNEL_BUFFER_BYTES.load(Ordering::Acquire),
                global_bytes_before
            );

            // 2. Bounded PolicySet entries (MAX_POLICIES_PER_SET).
            let ps = create_policy_set().unwrap();
            let log = Mutex::new(Vec::<(u32, u32)>::new());
            let mut pols = Vec::new();
            for i in 0..=MAX_POLICIES_PER_SET {
                let mut pid = POLICY_ID_1;
                pid.d1 = pid.d1.wrapping_add(i as u32);
                let pol = new_mock_policy(i as u32, pid, &log);
                let hr = checked_call_method(
                    ps.ptr() as *mut c_void,
                    3,
                    CTXTYPE_CALL as u64,
                    (&pid as *const Guid) as u64,
                    (&*pol as *const MockPolicy) as u64,
                    0,
                    0,
                );
                if i < MAX_POLICIES_PER_SET {
                    assert_eq!(hr, Ok(S_OK));
                } else {
                    assert_eq!(hr, Ok(E_OUTOFMEMORY));
                }
                pols.push(pol);
            }
            drop(ps);
            for pol in &pols {
                assert_eq!(pol.refs.load(Ordering::Acquire), 1);
            }

            // 3. Bounded service-domain frame stack (MAX_SERVICE_DOMAIN_DEPTH).
            let mut ctx_a: *mut c_void = null_mut();
            let mut ctx_b: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx_a,
                ),
                S_OK
            );
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx_b,
                ),
                S_OK
            );
            assert_eq!(checked_call_method(ctx_a, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(checked_call_method(ctx_b, 7, 0, 0, 0, 0, 0), Ok(S_OK));

            for i in 0..MAX_SERVICE_DOMAIN_DEPTH {
                let target = if i % 2 == 0 { ctx_a } else { ctx_b };
                assert_eq!(CoPushServiceDomain(target), S_OK);
            }
            let overflow_target = if MAX_SERVICE_DOMAIN_DEPTH % 2 == 0 {
                ctx_a
            } else {
                ctx_b
            };
            assert_eq!(CoPushServiceDomain(overflow_target), E_OUTOFMEMORY);

            for i in (0..MAX_SERVICE_DOMAIN_DEPTH).rev() {
                let expected = if i % 2 == 0 { ctx_a } else { ctx_b };
                let mut popped: *mut c_void = null_mut();
                assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
                assert_eq!(popped, expected);
                com_call_release(popped);
            }
            let mut cur_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut cur_tok), S_OK);
            assert_eq!(cur_tok, def_tok);

            com_call_release(ctx_b);
            com_call_release(ctx_a);

            // 4. Bounded recursive ContextCallback depth (MAX_CALLBACK_DEPTH).
            struct RecurseParam {
                cb_a: *mut c_void,
                cb_b: *mut c_void,
                depth: usize,
            }
            unsafe extern "win64" fn recurse_cb(param: *mut c_void) -> HRESULT {
                let p = &mut *(param as *mut RecurseParam);
                p.depth += 1;
                let next_cb = if p.depth % 2 == 0 { p.cb_a } else { p.cb_b };
                checked_call_method(
                    next_cb,
                    3,
                    (recurse_cb as *const () as usize) as u64,
                    param as u64,
                    (&IID_IContextCallback as *const Guid) as u64,
                    5,
                    0,
                )
                .unwrap_or(E_FAIL)
            }
            let mut rctx_a: *mut c_void = null_mut();
            let mut rctx_b: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut rctx_a,
                ),
                S_OK
            );
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut rctx_b,
                ),
                S_OK
            );
            assert_eq!(checked_call_method(rctx_a, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(checked_call_method(rctx_b, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            let mut rcb_a: *mut c_void = null_mut();
            let mut rcb_b: *mut c_void = null_mut();
            assert_eq!(com_call_qi(rctx_a, &IID_IContextCallback, &mut rcb_a), S_OK);
            assert_eq!(com_call_qi(rctx_b, &IID_IContextCallback, &mut rcb_b), S_OK);
            let mut rparam = RecurseParam {
                cb_a: rcb_a,
                cb_b: rcb_b,
                depth: 0,
            };
            assert_eq!(
                checked_call_method(
                    rcb_a,
                    3,
                    (recurse_cb as *const () as usize) as u64,
                    (&mut rparam as *mut RecurseParam) as u64,
                    (&IID_IContextCallback as *const Guid) as u64,
                    5,
                    0,
                ),
                Ok(E_OUTOFMEMORY)
            );
            assert_eq!(rparam.depth, MAX_CALLBACK_DEPTH);
            com_call_release(rcb_b);
            com_call_release(rcb_a);
            com_call_release(rctx_b);
            com_call_release(rctx_a);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn uninitialize_thread_after_proxy_apartment_cleared_handles_callback_reentry() {
        std::thread::spawn(|| unsafe {
            // Subtest A: Property Release callback during CoUninitialize() (after
            // PROXY_APARTMENT was replaced(None)) probes COM, re-initializes COM,
            // pushes a fresh service domain, and uninitializes cleanly without borrow
            // conflicts or clobbering.
            unsafe fn reenter_during_uninit(h: *mut HookComObj) {
                (*h).hits.fetch_add(1, Ordering::SeqCst);
                let mut tok = 0usize;
                assert_eq!(CoGetContextToken(&mut tok), CO_E_NOTINITIALIZED);
                let mut pop_out: *mut c_void = 1 as *mut c_void;
                assert_eq!(CoPopServiceDomain(&mut pop_out), CONTEXT_E_NOCONTEXT);
                assert!(pop_out.is_null());

                // Re-initialize COM inside uninitialize_thread() callback and nest push/uninit!
                assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                let mut inner_ctx: *mut c_void = null_mut();
                assert_eq!(
                    CoCreateInstance(
                        (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                        null_mut(),
                        CLSCTX_INPROC_SERVER,
                        (&IID_IObjContext as *const Guid).cast(),
                        &mut inner_ctx,
                    ),
                    S_OK
                );
                assert_eq!(checked_call_method(inner_ctx, 7, 0, 0, 0, 0, 0), Ok(S_OK));
                assert_eq!(CoPushServiceDomain(inner_ctx), S_OK);
                let mut inner_tok = 0usize;
                assert_eq!(CoGetContextToken(&mut inner_tok), S_OK);
                assert_eq!(inner_tok, inner_ctx as usize);

                if (*h).arg0.load(Ordering::Acquire) == 1 {
                    // Leave inner_ctx active across outer uninitialize_thread return!
                    (*h).arg1.store(inner_ctx as usize, Ordering::Release);
                } else {
                    // Nested CoUninitialize() inside outer uninitialize_thread() callback!
                    com_call_release(inner_ctx);
                    CoUninitialize();
                }
            }

            // Case 1: Nested CoInitializeEx + CoPushServiceDomain + CoUninitialize.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut ctx1: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx1,
                ),
                S_OK
            );
            let hook1 = new_hook_obj(None, Some(reenter_during_uninit));
            hook1.arg0.store(0, Ordering::Release);
            assert_eq!(
                checked_call_method(
                    ctx1,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0,
                    (&*hook1 as *const HookComObj) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(checked_call_method(ctx1, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            com_call_release(ctx1); // Service domain + ACTIVE_CONTEXT hold the only remaining refs.
            CoUninitialize();
            assert_eq!(hook1.hits.load(Ordering::SeqCst), 1);
            assert_eq!(hook1.refs.load(Ordering::Acquire), 1);

            // Case 2: Re-initializing COM and leaving a fresh service domain active inside
            // uninitialize_thread() callback must not be clobbered when outer unwind returns.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut ctx2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx2,
                ),
                S_OK
            );
            let hook2 = new_hook_obj(None, Some(reenter_during_uninit));
            hook2.arg0.store(1, Ordering::Release);
            assert_eq!(
                checked_call_method(
                    ctx2,
                    3,
                    (&PROP_ID_A as *const Guid) as u64,
                    0,
                    (&*hook2 as *const HookComObj) as u64,
                    0,
                    0,
                ),
                Ok(S_OK)
            );
            assert_eq!(checked_call_method(ctx2, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(CoPushServiceDomain(ctx2), S_OK);
            com_call_release(ctx2);
            CoUninitialize();
            assert_eq!(hook2.hits.load(Ordering::SeqCst), 1);
            let surviving_ctx = hook2.arg1.load(Ordering::Acquire) as *mut c_void;
            assert!(!surviving_ctx.is_null());
            let mut cur_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut cur_tok), S_OK);
            assert_eq!(cur_tok, surviving_ctx as usize);
            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            assert_eq!(popped, surviving_ctx);
            com_call_release(popped);
            com_call_release(surviving_ctx);
            CoUninitialize();

            // Case 3: Calling CoUninitialize() inside ContextCallback must not resurrect
            // stale saved_ctx on return.
            unsafe extern "win64" fn uninit_in_context_cb(_param: *mut c_void) -> HRESULT {
                CoUninitialize();
                S_OK
            }
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut def_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut def_tok), S_OK);
            let mut ctx3: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx3,
                ),
                S_OK
            );
            assert_eq!(checked_call_method(ctx3, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            let mut cb3: *mut c_void = null_mut();
            assert_eq!(com_call_qi(ctx3, &IID_IContextCallback, &mut cb3), S_OK);
            assert_eq!(
                checked_call_method(
                    cb3,
                    3,
                    (uninit_in_context_cb as *const () as usize) as u64,
                    0,
                    (&IID_IContextCallback as *const Guid) as u64,
                    5,
                    0,
                ),
                Ok(S_OK)
            );
            com_call_release(cb3);
            com_call_release(ctx3);
            // Thread must remain cleanly uninitialized, and re-init sees default context.
            assert_eq!(CoGetContextToken(&mut cur_tok), CO_E_NOTINITIALIZED);
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(CoGetContextToken(&mut cur_tok), S_OK);
            assert_eq!(cur_tok, def_tok);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn concurrent_context_and_wrapper_lifetime_race_stress() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // Stress concurrent primary/secondary AddRef/QI/GetContextId/Release against final Release.
            for _ in 0..32 {
                let mut ctx: *mut c_void = null_mut();
                assert_eq!(
                    CoCreateInstance(
                        (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                        null_mut(),
                        CLSCTX_INPROC_SERVER,
                        (&IID_IObjContext as *const Guid).cast(),
                        &mut ctx,
                    ),
                    S_OK
                );
                let mut id_iface: *mut c_void = null_mut();
                assert_eq!(com_call_qi(ctx, &IID_IGET_CONTEXT_ID, &mut id_iface), S_OK);

                let ctx_addr = ctx as usize;
                let id_addr = id_iface as usize;
                let barrier = Arc::new(std::sync::Barrier::new(3));

                let b1 = Arc::clone(&barrier);
                let t1 = std::thread::spawn(move || {
                    b1.wait();
                    for _ in 0..64 {
                        let mut g = Guid::ZERO;
                        let _ = guest_ctx_get_context_id(id_addr as *mut c_void, &mut g);
                        let mut out: *mut c_void = null_mut();
                        if guest_ctx_id_qi(id_addr as *mut c_void, &IID_IUnknown, &mut out) == S_OK
                        {
                            guest_ctx_release(out.cast());
                        }
                    }
                });

                let b2 = Arc::clone(&barrier);
                let t2 = std::thread::spawn(move || {
                    b2.wait();
                    let _ = guest_ctx_id_release(id_addr as *mut c_void);
                });

                barrier.wait();
                let _ = guest_ctx_release(ctx_addr as *mut GuestObjectContextShell);
                t1.join().unwrap();
                t2.join().unwrap();

                // Dead context must never resurrect after all refs drop.
                assert_eq!(guest_ctx_add_ref(ctx_addr as *mut GuestObjectContextShell), 0);
                assert_eq!(guest_ctx_id_add_ref(id_addr as *mut c_void), 0);
            }

            // Stress concurrent uninitialize_apartment racing with StdWrapper release.
            let apt = current_apartment_id().unwrap();
            let mut ctx_srv: *mut c_void = null_mut();
            assert_eq!(
                CoCreateInstance(
                    (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    (&IID_IObjContext as *const Guid).cast(),
                    &mut ctx_srv,
                ),
                S_OK
            );
            assert_eq!(checked_call_method(ctx_srv, 7, 0, 0, 0, 0, 0), Ok(S_OK));

            for _ in 0..16 {
                let srv = new_mock_server(false);
                let srv_ptr = (&*srv as *const MockServer) as *mut c_void;
                let mut wrapped: *mut c_void = null_mut();
                assert_eq!(
                    CoCreateObjectInContext(srv_ptr, ctx_srv, &IID_IUnknown, &mut wrapped),
                    S_OK
                );
                let w_addr = wrapped as usize;
                let barrier = Arc::new(std::sync::Barrier::new(2));
                let b1 = Arc::clone(&barrier);
                let t1 = std::thread::spawn(move || {
                    b1.wait();
                    uninitialize_apartment(apt);
                });
                barrier.wait();
                let _ = std_wrapper_release(w_addr as *mut StdWrapperShell);
                t1.join().unwrap();
                assert_eq!(std_wrapper_add_ref(w_addr as *mut StdWrapperShell), 0);
                assert_eq!(srv.refs.load(Ordering::Acquire), 1);
            }

            com_call_release(ctx_srv);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn dcom_channel_set_hresult_validation_and_tls_errors() {
        std::thread::spawn(|| unsafe {
            let mut dummy_ul = 0u32;
            let mut null_slot: *mut c_void = null_mut();
            let mut forged_slot: *mut c_void = 0x0000_1234_5678_0008usize as *mut c_void;

            // Pre-initialization TLS path (PrivSetServerHRESULTInTLS).
            assert_eq!(
                DcomChannelSetHResult(null_mut(), &mut dummy_ul, S_OK),
                E_INVALIDARG
            );
            assert_eq!(
                DcomChannelSetHResult(null_mut(), &mut dummy_ul, E_FAIL),
                E_INVALIDARG
            );
            assert_eq!(DcomChannelSetHResult(null_mut(), null_mut(), S_OK), S_OK);
            assert_eq!(
                DcomChannelSetHResult(null_mut(), null_mut(), E_FAIL),
                CO_E_NOTINITIALIZED
            );

            // Direct handle path negative checks.
            assert_eq!(
                DcomChannelSetHResult(0x1000usize as *mut c_void, null_mut(), E_FAIL),
                E_POINTER
            );
            assert_eq!(
                DcomChannelSetHResult((&mut null_slot as *mut *mut c_void).cast(), null_mut(), E_FAIL),
                S_OK
            );
            assert_eq!(
                DcomChannelSetHResult(
                    (&mut forged_slot as *mut *mut c_void).cast(),
                    null_mut(),
                    S_OK
                ),
                S_OK
            );
            assert_eq!(
                DcomChannelSetHResult(
                    (&mut forged_slot as *mut *mut c_void).cast(),
                    null_mut(),
                    E_FAIL
                ),
                E_INVALIDARG
            );

            // Initialized COM with no active server channel call -> RPC_E_CALL_COMPLETE.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(
                DcomChannelSetHResult(null_mut(), &mut dummy_ul, S_OK),
                E_INVALIDARG
            );
            assert_eq!(DcomChannelSetHResult(null_mut(), null_mut(), S_OK), S_OK);
            assert_eq!(
                DcomChannelSetHResult(null_mut(), null_mut(), E_FAIL),
                RPC_E_CALL_COMPLETE
            );
            assert_eq!(
                DcomChannelSetHResult(null_mut(), null_mut(), S_FALSE),
                RPC_E_CALL_COMPLETE
            );
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn dcom_channel_set_hresult_cctxcall_lifecycle_and_get_server_hr_consumer() {
        const E_ABORT_HR: HRESULT = 0x8000_4004u32 as i32;
        const CUSTOM_HR_DIRECT: HRESULT = 0x8004_7201u32 as i32;
        const CUSTOM_HR_TLS: HRESULT = 0x8004_7202u32 as i32;
        const CUSTOM_HR_OVERWRITE: HRESULT = 0x8004_7203u32 as i32;
        const CUSTOM_HR_REPLY: HRESULT = 0x8004_7204u32 as i32;
        const CUSTOM_HR_NULLIFY: HRESULT = 0x8004_7205u32 as i32;
        const CUSTOM_HR_OUTER: HRESULT = 0x8004_7206u32 as i32;
        const CUSTOM_HR_INNER: HRESULT = 0x8004_7207u32 as i32;
        const IID_DCOM_TEST: Guid = guid("d2070001-1234-4567-89ab-cdef01234567");
        const CLSID_DCOM_PS: Guid = guid("d2070002-1234-4567-89ab-cdef01234567");
        const DCOM_POLICY_ID: Guid = guid("d2070003-1234-4567-89ab-cdef01234567");

        #[derive(Default)]
        struct PolicyTrace {
            events: Vec<(u32, HRESULT)>,
            call_info_ok: bool,
            rpc_msg_seen: bool,
            call_source_ok: bool,
            return_tls_hr: HRESULT,
            return_stale_hr: HRESULT,
            probe_return_tls: bool,
            nullify_on_hr: Option<HRESULT>,
            retained_call: Option<usize>,
            saved_server_token: usize,
            ro_page: usize,
        }

        #[repr(C)]
        struct DcomPolicy {
            vtbl_maker: *const usize,
            vtbl_policy: *const usize,
            refs: AtomicU32,
            trace: *const Mutex<PolicyTrace>,
        }

        static DCOM_MAKER_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        static DCOM_POLICY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

        unsafe fn dcom_pol_from_pol(p: *mut c_void) -> *mut DcomPolicy {
            ((p as usize) - offset_of!(DcomPolicy, vtbl_policy)) as *mut DcomPolicy
        }

        unsafe extern "win64" fn dp_maker_qi(
            this: *mut DcomPolicy,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_unaligned(ppv, null_mut());
            let iid = riid.read_unaligned();
            if iid == IID_IUnknown || iid == IID_IPOLICY_MAKER {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else if iid == IID_IPOLICY {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                write_unaligned(
                    ppv,
                    std::ptr::addr_of_mut!((*this).vtbl_policy) as *mut c_void,
                );
                S_OK
            } else {
                E_NOINTERFACE
            }
        }

        unsafe extern "win64" fn dp_maker_add_ref(this: *mut DcomPolicy) -> u32 {
            (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
        }

        unsafe extern "win64" fn dp_maker_release(this: *mut DcomPolicy) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
        }

        unsafe extern "win64" fn dp_maker_noop_ok(
            _this: *mut DcomPolicy,
            _ps: *mut c_void,
            _client_ctx: *mut c_void,
            _server_ctx: *mut c_void,
        ) -> HRESULT {
            S_OK
        }

        unsafe extern "win64" fn dp_maker_add_policies(
            this: *mut DcomPolicy,
            ps: *mut c_void,
            _client_ctx: *mut c_void,
            _server_ctx: *mut c_void,
        ) -> HRESULT {
            let pol = std::ptr::addr_of_mut!((*this).vtbl_policy) as *mut c_void;
            checked_call_method(
                ps,
                3,
                (CTXTYPE_CALL | CTXTYPE_ENTER | CTXTYPE_LEAVE | CTXTYPE_RETURN) as u64,
                (&DCOM_POLICY_ID as *const Guid) as u64,
                pol as u64,
                0,
                0,
            )
            .unwrap_or(E_FAIL)
        }

        unsafe extern "win64" fn dp_pol_qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            dp_maker_qi(dcom_pol_from_pol(this), riid, ppv)
        }

        unsafe extern "win64" fn dp_pol_add_ref(this: *mut c_void) -> u32 {
            dp_maker_add_ref(dcom_pol_from_pol(this))
        }

        unsafe extern "win64" fn dp_pol_release(this: *mut c_void) -> u32 {
            dp_maker_release(dcom_pol_from_pol(this))
        }

        unsafe fn dp_handle_event(this: *mut c_void, kind: u32, p_call: *mut c_void) -> HRESULT {
            let obj = dcom_pol_from_pol(this);
            // Query IID_ICall, IID_IRpcCall, IID_ICallInfo and inspect GetServerHR.
            let mut icall: *mut c_void = null_mut();
            assert_eq!(com_call_qi(p_call, &IID_ICALL, &mut icall), S_OK);
            assert_eq!(icall, p_call);

            // Unaligned GetServerHR + NULL phr -> S_OK.
            assert_eq!(checked_call_method(icall, 5, 0, 0, 0, 0, 0), Ok(S_OK));
            let mut raw_hr = [0xAAu8; 6];
            assert_eq!(
                checked_call_method(icall, 5, raw_hr.as_mut_ptr().add(1) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            assert_eq!(raw_hr[0], 0xAA);
            assert_eq!(raw_hr[5], 0xAA);
            let got_hr = raw_hr.as_ptr().add(1).cast::<HRESULT>().read_unaligned();

            let mut irpc: *mut c_void = null_mut();
            assert_eq!(com_call_qi(p_call, &IID_IRPC_CALL, &mut irpc), S_OK);
            let mut p_msg: *mut RpcOleMessage = null_mut();
            assert_eq!(
                checked_call_method(
                    irpc,
                    3,
                    (&mut p_msg as *mut *mut RpcOleMessage) as u64,
                    0,
                    0,
                    0,
                    0
                ),
                Ok(S_OK)
            );
            com_call_release(irpc);

            let mut iinfo: *mut c_void = null_mut();
            assert_eq!(com_call_qi(p_call, &IID_ICALL_INFO, &mut iinfo), S_OK);
            let mut src = 0u32;
            assert_eq!(
                checked_call_method(iinfo, 3, (&mut src as *mut u32) as u64, 0, 0, 0, 0),
                Ok(S_OK)
            );
            com_call_release(iinfo);

            let mut ident: *const c_void = null_mut();
            let mut iid = Guid::ZERO;
            let mut method = 0u32;
            let mut call_hr = 123i32;
            assert_eq!(
                checked_call_method(
                    icall,
                    3,
                    (&mut ident as *mut *const c_void) as u64,
                    (&mut iid as *mut Guid) as u64,
                    (&mut method as *mut u32) as u64,
                    (&mut call_hr as *mut HRESULT) as u64,
                    0,
                ),
                Ok(S_OK)
            );

            let mut tr = (*(*obj).trace).lock().unwrap_or_else(|e| e.into_inner());
            tr.events.push((kind, got_hr));
            if !p_msg.is_null() {
                tr.rpc_msg_seen = true;
            }
            if src == CALLSOURCE_CROSSCTX {
                tr.call_source_ok = true;
            }
            if !ident.is_null() && iid == IID_DCOM_TEST && method == 3 && call_hr == S_OK {
                tr.call_info_ok = true;
            }
            if tr.ro_page != 0 && kind == CALLTYPE_SYNCLEAVE {
                assert_eq!(
                    checked_call_method(icall, 5, tr.ro_page as u64, 0, 0, 0, 0),
                    Ok(E_POINTER)
                );
            }
            if kind == CALLTYPE_SYNCLEAVE && tr.retained_call.is_none() && !p_msg.is_null() {
                let _ = com_call_add_ref(p_call);
                tr.retained_call = Some(p_call as usize);
            }
            if kind == CALLTYPE_SYNCLEAVE && tr.nullify_on_hr == Some(got_hr) {
                assert_eq!(
                    checked_call_method(icall, 4, E_ABORT_HR as u64, 0, 0, 0, 0),
                    Ok(S_OK)
                );
            }
            let saved_tok = tr.saved_server_token;
            let do_probe_ret = tr.probe_return_tls;
            drop(tr);

            if kind == CALLTYPE_SYNCRETURN && do_probe_ret && saved_tok != 0 {
                let tls_res = DcomChannelSetHResult(null_mut(), null_mut(), E_FAIL);
                let mut slot = saved_tok as *mut c_void;
                let stale_res =
                    DcomChannelSetHResult((&mut slot as *mut *mut c_void).cast(), null_mut(), E_FAIL);
                let mut tr2 = (*(*obj).trace).lock().unwrap_or_else(|e| e.into_inner());
                tr2.return_tls_hr = tls_res;
                tr2.return_stale_hr = stale_res;
            }

            com_call_release(icall);
            S_OK
        }

        unsafe extern "win64" fn dp_call(this: *mut c_void, call: *mut c_void) -> HRESULT {
            dp_handle_event(this, CALLTYPE_SYNCCALL, call)
        }
        unsafe extern "win64" fn dp_enter(this: *mut c_void, call: *mut c_void) -> HRESULT {
            dp_handle_event(this, CALLTYPE_SYNCENTER, call)
        }
        unsafe extern "win64" fn dp_leave(this: *mut c_void, call: *mut c_void) -> HRESULT {
            dp_handle_event(this, CALLTYPE_SYNCLEAVE, call)
        }
        unsafe extern "win64" fn dp_return(this: *mut c_void, call: *mut c_void) -> HRESULT {
            dp_handle_event(this, CALLTYPE_SYNCRETURN, call)
        }

        #[derive(Clone, Copy)]
        enum StubAction {
            NoOp,
            Direct(HRESULT),
            Tls(HRESULT),
            TlsOverwrite(HRESULT, HRESULT),
            ServerReplyGetBuffer(HRESULT),
            NestedCall(HRESULT, usize),
            ProtectMsgReadOnly(usize),
            UninitInInvoke,
        }

        struct StubControl {
            action: StubAction,
            seen_server_token: usize,
            uninit_tls_after: HRESULT,
            uninit_direct_after: HRESULT,
        }

        #[repr(C)]
        struct DcomProxy {
            vtbl_buf: *const usize,
            vtbl_iface: *const usize,
            refs: AtomicU32,
            outer: *mut c_void,
            channel: Mutex<Option<usize>>,
            last_client_token: AtomicUsize,
            msg_page: AtomicUsize,
            pre_send_set_hr: Mutex<Option<HRESULT>>,
        }

        #[repr(C)]
        struct DcomStub {
            vtbl: *const usize,
            refs: AtomicU32,
            ctrl: *const Mutex<StubControl>,
            trace: *const Mutex<PolicyTrace>,
        }

        #[repr(C)]
        struct DcomPsFactory {
            vtbl: *const usize,
            refs: AtomicU32,
            ctrl: *const Mutex<StubControl>,
            trace: *const Mutex<PolicyTrace>,
            last_proxy: AtomicUsize,
        }

        static DP_PSF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        static DP_PBUF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        static DP_PIFACE_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        static DP_STUB_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

        unsafe fn dproxy_from_iface(p: *mut c_void) -> *mut DcomProxy {
            ((p as usize) - offset_of!(DcomProxy, vtbl_iface)) as *mut DcomProxy
        }

        unsafe extern "win64" fn dpb_qi(
            this: *mut DcomProxy,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_unaligned(ppv, null_mut());
            if riid.read_unaligned() == IID_IUnknown {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn dpb_add_ref(this: *mut DcomProxy) -> u32 {
            (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn dpb_release(this: *mut DcomProxy) -> u32 {
            let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
            if rem == 0 {
                let ch = (*this)
                    .channel
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                drop(Box::from_raw(this));
                if let Some(c) = ch {
                    checked_release(c as *mut c_void);
                }
            }
            rem
        }
        unsafe extern "win64" fn dpb_connect(this: *mut DcomProxy, ch: *mut c_void) -> HRESULT {
            let _ = com_call_add_ref(ch);
            let prev = (*this)
                .channel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(ch as usize);
            if let Some(old) = prev {
                checked_release(old as *mut c_void);
            }
            S_OK
        }
        unsafe extern "win64" fn dpb_disconnect(this: *mut DcomProxy) {
            let prev = (*this)
                .channel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(old) = prev {
                checked_release(old as *mut c_void);
            }
        }

        unsafe extern "win64" fn dpi_qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            com_call_qi((*dproxy_from_iface(this)).outer, riid, ppv)
        }
        unsafe extern "win64" fn dpi_add_ref(this: *mut c_void) -> u32 {
            com_call_add_ref((*dproxy_from_iface(this)).outer)
        }
        unsafe extern "win64" fn dpi_release(this: *mut c_void) -> u32 {
            com_call_release((*dproxy_from_iface(this)).outer)
        }
        unsafe extern "win64" fn dpi_invoke(this: *mut c_void) -> HRESULT {
            let p = dproxy_from_iface(this);
            let ch = *(*p).channel.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ch_ptr) = ch else {
                return RPC_E_DISCONNECTED;
            };
            // Invoke may uninitialize COM and disconnect the proxy. The caller
            // still needs its own reference through FreeBuffer.
            let Ok(_pin) = CheckedComRef::retain(ch_ptr as *mut c_void) else {
                return RPC_E_DISCONNECTED;
            };
            let custom_page = (*p).msg_page.load(Ordering::Acquire) as *mut RpcOleMessage;
            let mut stack_msg = RpcOleMessage {
                reserved1: null_mut(),
                data_representation: 0,
                _pad0: 0,
                buffer: null_mut(),
                cb_buffer: 16,
                i_method: 3,
                reserved2: [null_mut(); 5],
                rpc_flags: 0,
                _pad1: 0,
            };
            let msg_ptr = if custom_page.is_null() {
                &mut stack_msg as *mut RpcOleMessage
            } else {
                write_unaligned(custom_page, stack_msg);
                custom_page
            };
            let hr_buf = checked_call_method(
                ch_ptr as *mut c_void,
                3,
                msg_ptr as u64,
                (&IID_DCOM_TEST as *const Guid) as u64,
                0,
                0,
                0,
            )
            .unwrap_or(E_FAIL);
            if hr_buf < 0 {
                return hr_buf;
            }
            let client_tok = (*msg_ptr).reserved1 as usize;
            assert_ne!(client_tok, 0);
            (*p).last_client_token.store(client_tok, Ordering::Release);

            if let Some(pre_hr) = (*p)
                .pre_send_set_hr
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                assert_eq!(
                    DcomChannelSetHResult(
                        std::ptr::addr_of_mut!((*msg_ptr).reserved1).cast(),
                        null_mut(),
                        pre_hr,
                    ),
                    S_OK
                );
            }

            let mut status = 0u32;
            let hr_send = checked_call_method(
                ch_ptr as *mut c_void,
                4,
                msg_ptr as u64,
                (&mut status as *mut u32) as u64,
                0,
                0,
                0,
            )
            .unwrap_or(E_FAIL);
            if custom_page.is_null() {
                assert_eq!((*msg_ptr).reserved1 as usize, client_tok);
                assert_eq!(
                    checked_call_method(ch_ptr as *mut c_void, 5, msg_ptr as u64, 0, 0, 0, 0),
                    Ok(S_OK)
                );
                if current_apartment_id().is_some() {
                    assert!((*msg_ptr).reserved1.is_null());
                }
            }
            hr_send
        }

        unsafe extern "win64" fn dstub_qi(
            this: *mut DcomStub,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_unaligned(ppv, null_mut());
            if riid.read_unaligned() == IID_IUnknown {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn dstub_add_ref(this: *mut DcomStub) -> u32 {
            (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn dstub_release(this: *mut DcomStub) -> u32 {
            let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
            if rem == 0 {
                drop(Box::from_raw(this));
            }
            rem
        }
        unsafe extern "win64" fn dstub_connect(_this: *mut DcomStub, _unk: *mut c_void) -> HRESULT {
            S_OK
        }
        unsafe extern "win64" fn dstub_disconnect(_this: *mut DcomStub) {}
        unsafe extern "win64" fn dstub_noop(_this: *mut DcomStub) -> usize {
            0
        }
        unsafe extern "win64" fn dstub_invoke(
            this: *mut DcomStub,
            p_msg: *mut RpcOleMessage,
            p_ch: *mut c_void,
        ) -> HRESULT {
            let srv_tok = (*p_msg).reserved1 as usize;
            assert_ne!(srv_tok, 0);
            let action = {
                let mut c = (*(*this).ctrl).lock().unwrap_or_else(|e| e.into_inner());
                c.seen_server_token = srv_tok;
                c.action
            };
            {
                let mut tr = (*(*this).trace).lock().unwrap_or_else(|e| e.into_inner());
                tr.saved_server_token = srv_tok;
            }
            match action {
                StubAction::NoOp => S_OK,
                StubAction::Direct(hr) => {
                    // Use unaligned handle copy + non-null pulReserved (ignored on direct path)
                    // followed by S_OK (must NOT clobber CCtxCall+0x7c).
                    let mut raw_slot = [0x55u8; 10];
                    write_unaligned(raw_slot.as_mut_ptr().add(1).cast::<usize>(), srv_tok);
                    let mut ignored_ul = 0xDEAD_BEEFu32;
                    assert_eq!(
                        DcomChannelSetHResult(
                            raw_slot.as_mut_ptr().add(1).cast(),
                            &mut ignored_ul,
                            hr,
                        ),
                        S_OK
                    );
                    assert_eq!(raw_slot[0], 0x55);
                    assert_eq!(raw_slot[9], 0x55);
                    assert_eq!(
                        DcomChannelSetHResult(
                            std::ptr::addr_of_mut!((*p_msg).reserved1).cast(),
                            null_mut(),
                            S_OK,
                        ),
                        S_OK
                    );
                    S_OK
                }
                StubAction::Tls(hr) => {
                    assert_eq!(DcomChannelSetHResult(null_mut(), null_mut(), hr), S_OK);
                    assert_eq!(DcomChannelSetHResult(null_mut(), null_mut(), S_OK), S_OK);
                    S_OK
                }
                StubAction::TlsOverwrite(hr1, hr2) => {
                    assert_eq!(DcomChannelSetHResult(null_mut(), null_mut(), hr1), S_OK);
                    assert_eq!(DcomChannelSetHResult(null_mut(), null_mut(), hr2), S_OK);
                    S_OK
                }
                StubAction::ServerReplyGetBuffer(hr) => {
                    (*p_msg).cb_buffer = 24;
                    assert_eq!(
                        checked_call_method(
                            p_ch,
                            3,
                            p_msg as u64,
                            (&IID_DCOM_TEST as *const Guid) as u64,
                            0,
                            0,
                            0,
                        ),
                        Ok(S_OK)
                    );
                    // Server-side GetBuffer must preserve active server CCtxCall token.
                    assert_eq!((*p_msg).reserved1 as usize, srv_tok);
                    assert_eq!(
                        DcomChannelSetHResult(
                            std::ptr::addr_of_mut!((*p_msg).reserved1).cast(),
                            null_mut(),
                            hr,
                        ),
                        S_OK
                    );
                    S_OK
                }
                StubAction::NestedCall(outer_hr, inner_proxy_addr) => {
                    assert_eq!(
                        DcomChannelSetHResult(null_mut(), null_mut(), outer_hr),
                        S_OK
                    );
                    {
                        let mut c = (*(*this).ctrl).lock().unwrap_or_else(|e| e.into_inner());
                        c.action = StubAction::Tls(CUSTOM_HR_INNER);
                    }
                    assert_eq!(
                        checked_call_method(inner_proxy_addr as *mut c_void, 3, 0, 0, 0, 0, 0),
                        Ok(S_OK)
                    );
                    S_OK
                }
                StubAction::ProtectMsgReadOnly(page) => {
                    assert_eq!(
                        DcomChannelSetHResult(null_mut(), null_mut(), CUSTOM_HR_TLS),
                        S_OK
                    );
                    let mut old = 0u32;
                    assert_ne!(
                        VirtualProtect(page as *mut c_void, 4096, PAGE_READONLY, &mut old),
                        0
                    );
                    S_OK
                }
                StubAction::UninitInInvoke => {
                    assert_eq!(
                        DcomChannelSetHResult(null_mut(), null_mut(), CUSTOM_HR_TLS),
                        S_OK
                    );
                    CoUninitialize();
                    let tls_after = DcomChannelSetHResult(null_mut(), null_mut(), E_FAIL);
                    let mut slot = srv_tok as *mut c_void;
                    let dir_after = DcomChannelSetHResult(
                        (&mut slot as *mut *mut c_void).cast(),
                        null_mut(),
                        E_FAIL,
                    );
                    let mut c = (*(*this).ctrl).lock().unwrap_or_else(|e| e.into_inner());
                    c.uninit_tls_after = tls_after;
                    c.uninit_direct_after = dir_after;
                    S_OK
                }
            }
        }

        unsafe extern "win64" fn dpsf_qi(
            this: *mut DcomPsFactory,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_unaligned(ppv, null_mut());
            let iid = riid.read_unaligned();
            if iid == IID_IUnknown || iid == IID_IPS_FACTORY_BUFFER {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn dpsf_add_ref(this: *mut DcomPsFactory) -> u32 {
            (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn dpsf_release(this: *mut DcomPsFactory) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
        }
        unsafe extern "win64" fn dpsf_create_proxy(
            this: *mut DcomPsFactory,
            outer: *mut c_void,
            riid: *const Guid,
            pp_proxy: *mut *mut c_void,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if riid.read_unaligned() != IID_DCOM_TEST {
                return E_NOINTERFACE;
            }
            let vtbl_buf = register_vtable_once(&DP_PBUF_VTBL, || {
                [
                    dpb_qi as *const () as usize,
                    dpb_add_ref as *const () as usize,
                    dpb_release as *const () as usize,
                    dpb_connect as *const () as usize,
                    dpb_disconnect as *const () as usize,
                ]
            });
            let vtbl_iface = register_vtable_once(&DP_PIFACE_VTBL, || {
                [
                    dpi_qi as *const () as usize,
                    dpi_add_ref as *const () as usize,
                    dpi_release as *const () as usize,
                    dpi_invoke as *const () as usize,
                ]
            });
            let raw = Box::into_raw(Box::new(DcomProxy {
                vtbl_buf,
                vtbl_iface,
                refs: AtomicU32::new(1),
                outer,
                channel: Mutex::new(None),
                last_client_token: AtomicUsize::new(0),
                msg_page: AtomicUsize::new(0),
                pre_send_set_hr: Mutex::new(None),
            }));
            (*this).last_proxy.store(raw as usize, Ordering::Release);
            let _ = com_call_add_ref(outer);
            write_unaligned(pp_proxy, raw as *mut c_void);
            write_unaligned(ppv, std::ptr::addr_of_mut!((*raw).vtbl_iface) as *mut c_void);
            S_OK
        }
        unsafe extern "win64" fn dpsf_create_stub(
            this: *mut DcomPsFactory,
            riid: *const Guid,
            _server: *mut c_void,
            pp_stub: *mut *mut c_void,
        ) -> HRESULT {
            if riid.read_unaligned() != IID_DCOM_TEST {
                return E_NOINTERFACE;
            }
            let vtbl = register_vtable_once(&DP_STUB_VTBL, || {
                let noop = dstub_noop as *const () as usize;
                [
                    dstub_qi as *const () as usize,
                    dstub_add_ref as *const () as usize,
                    dstub_release as *const () as usize,
                    dstub_connect as *const () as usize,
                    dstub_disconnect as *const () as usize,
                    dstub_invoke as *const () as usize,
                    noop,
                    noop,
                    noop,
                    noop,
                ]
            });
            let raw = Box::into_raw(Box::new(DcomStub {
                vtbl,
                refs: AtomicU32::new(1),
                ctrl: (*this).ctrl,
                trace: (*this).trace,
            }));
            write_unaligned(pp_stub, raw as *mut c_void);
            S_OK
        }

        #[repr(C)]
        struct SimpleDcomServer {
            vtbl: *const usize,
            refs: AtomicU32,
        }
        static SIMPLE_DCOM_SRV_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        unsafe extern "win64" fn sds_qi(
            this: *mut SimpleDcomServer,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_unaligned(ppv, null_mut());
            let iid = riid.read_unaligned();
            if iid == IID_IUnknown || iid == IID_DCOM_TEST {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn sds_add_ref(this: *mut SimpleDcomServer) -> u32 {
            (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn sds_release(this: *mut SimpleDcomServer) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
        }

        std::thread::spawn(|| unsafe {
            let calls_before = CTX_CALLS
                .entries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len();
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            let trace = Mutex::new(PolicyTrace::default());
            let ctrl = Mutex::new(StubControl {
                action: StubAction::NoOp,
                seen_server_token: 0,
                uninit_tls_after: 0,
                uninit_direct_after: 0,
            });

            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
            assert!(!ro_page.is_null());
            trace.lock().unwrap().ro_page = ro_page as usize;

            let vtbl_maker = register_vtable_once(&DCOM_MAKER_VTBL, || {
                [
                    dp_maker_qi as *const () as usize,
                    dp_maker_add_ref as *const () as usize,
                    dp_maker_release as *const () as usize,
                    dp_maker_noop_ok as *const () as usize,
                    dp_maker_noop_ok as *const () as usize,
                    dp_maker_add_policies as *const () as usize,
                ]
            });
            let vtbl_policy = register_vtable_once(&DCOM_POLICY_VTBL, || {
                [
                    dp_pol_qi as *const () as usize,
                    dp_pol_add_ref as *const () as usize,
                    dp_pol_release as *const () as usize,
                    dp_call as *const () as usize,
                    dp_enter as *const () as usize,
                    dp_leave as *const () as usize,
                    dp_return as *const () as usize,
                ]
            });
            let policy = Box::new(DcomPolicy {
                vtbl_maker,
                vtbl_policy,
                refs: AtomicU32::new(1),
                trace: &trace as *const _,
            });

            let mut ctx1: *mut c_void = null_mut();
            let mut ctx2: *mut c_void = null_mut();
            for ctx_out in [&mut ctx1, &mut ctx2] {
                assert_eq!(
                    CoCreateInstance(
                        (&CLSID_OBJECT_CONTEXT as *const Guid).cast(),
                        null_mut(),
                        CLSCTX_INPROC_SERVER,
                        (&IID_IObjContext as *const Guid).cast(),
                        ctx_out,
                    ),
                    S_OK
                );
                assert_eq!(
                    checked_call_method(
                        *ctx_out,
                        3,
                        (&DCOM_POLICY_ID as *const Guid) as u64,
                        0,
                        (&*policy as *const DcomPolicy) as u64,
                        0,
                        0,
                    ),
                    Ok(S_OK)
                );
                assert_eq!(checked_call_method(*ctx_out, 7, 0, 0, 0, 0, 0), Ok(S_OK));
            }

            let psf_vtbl = register_vtable_once(&DP_PSF_VTBL, || {
                [
                    dpsf_qi as *const () as usize,
                    dpsf_add_ref as *const () as usize,
                    dpsf_release as *const () as usize,
                    dpsf_create_proxy as *const () as usize,
                    dpsf_create_stub as *const () as usize,
                ]
            });
            let psf = Box::new(DcomPsFactory {
                vtbl: psf_vtbl,
                refs: AtomicU32::new(1),
                ctrl: &ctrl as *const _,
                trace: &trace as *const _,
                last_proxy: AtomicUsize::new(0),
            });
            let mut reg_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    (&CLSID_DCOM_PS as *const Guid).cast(),
                    (&*psf as *const DcomPsFactory) as *mut c_void,
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut reg_cookie,
                ),
                S_OK
            );
            assert_eq!(CoRegisterPSClsid(&IID_DCOM_TEST, &CLSID_DCOM_PS), S_OK);

            let srv_vtbl = register_vtable_once(&SIMPLE_DCOM_SRV_VTBL, || {
                [
                    sds_qi as *const () as usize,
                    sds_add_ref as *const () as usize,
                    sds_release as *const () as usize,
                ]
            });
            let srv1 = Box::new(SimpleDcomServer {
                vtbl: srv_vtbl,
                refs: AtomicU32::new(1),
            });
            let srv2 = Box::new(SimpleDcomServer {
                vtbl: srv_vtbl,
                refs: AtomicU32::new(1),
            });

            let mut proxy1: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(
                    (&*srv1 as *const SimpleDcomServer) as *mut c_void,
                    ctx1,
                    &IID_DCOM_TEST,
                    &mut proxy1,
                ),
                S_OK
            );
            let raw_proxy1 = psf.last_proxy.load(Ordering::Acquire) as *mut DcomProxy;
            assert!(!raw_proxy1.is_null());

            // 1. Baseline call: no DcomChannelSetHResult -> GetServerHR == S_OK, CRpcCall info valid.
            {
                let mut tr = trace.lock().unwrap();
                tr.events.clear();
                tr.probe_return_tls = true;
            }
            ctrl.lock().unwrap().action = StubAction::NoOp;
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            {
                let mut tr = trace.lock().unwrap();
                tr.probe_return_tls = false;
                assert_eq!(
                    tr.events,
                    vec![
                        (CALLTYPE_SYNCCALL, S_OK),
                        (CALLTYPE_SYNCENTER, S_OK),
                        (CALLTYPE_SYNCLEAVE, S_OK),
                        (CALLTYPE_SYNCRETURN, S_OK),
                    ]
                );
                assert!(tr.call_info_ok);
                assert!(tr.rpc_msg_seen);
                assert!(tr.call_source_ok);
                assert_eq!(tr.return_tls_hr, RPC_E_CALL_COMPLETE);
                assert_eq!(tr.return_stale_hr, E_INVALIDARG);
            }
            // Retained CRpcCall after SendReceive must return NULL from GetRpcOleMessage (no dangling ptr).
            if let Some(retained) = trace.lock().unwrap().retained_call.take() {
                let mut irpc: *mut c_void = null_mut();
                assert_eq!(
                    com_call_qi(retained as *mut c_void, &IID_IRPC_CALL, &mut irpc),
                    S_OK
                );
                let mut msg_out: *mut RpcOleMessage = 1 as *mut RpcOleMessage;
                assert_eq!(
                    checked_call_method(
                        irpc,
                        3,
                        (&mut msg_out as *mut *mut RpcOleMessage) as u64,
                        0,
                        0,
                        0,
                        0,
                    ),
                    Ok(S_OK)
                );
                assert!(msg_out.is_null());
                com_call_release(irpc);
                com_call_release(retained as *mut c_void);
            }

            // 2. Direct handle path (&pMsg->reserved1, unaligned, non-null pulReserved ignored, S_OK no-clobber).
            trace.lock().unwrap().events.clear();
            ctrl.lock().unwrap().action = StubAction::Direct(CUSTOM_HR_DIRECT);
            // Also verify pre-SendReceive write to client reserved1 does not leak into server CCtxCall.
            *(*raw_proxy1).pre_send_set_hr.lock().unwrap() = Some(E_FAIL);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(
                trace.lock().unwrap().events,
                vec![
                    (CALLTYPE_SYNCCALL, S_OK),
                    (CALLTYPE_SYNCENTER, S_OK),
                    (CALLTYPE_SYNCLEAVE, CUSTOM_HR_DIRECT),
                    (CALLTYPE_SYNCRETURN, CUSTOM_HR_DIRECT),
                ]
            );
            // Server token != client token, and both are retired after SendReceive + FreeBuffer.
            let srv_tok = ctrl.lock().unwrap().seen_server_token;
            let cli_tok = (*raw_proxy1).last_client_token.load(Ordering::Acquire);
            assert_ne!(srv_tok, cli_tok);
            let mut stale_srv = srv_tok as *mut c_void;
            let mut stale_cli = cli_tok as *mut c_void;
            assert_eq!(
                DcomChannelSetHResult((&mut stale_srv as *mut *mut c_void).cast(), null_mut(), E_FAIL),
                E_INVALIDARG
            );
            assert_eq!(
                DcomChannelSetHResult((&mut stale_cli as *mut *mut c_void).cast(), null_mut(), E_FAIL),
                E_INVALIDARG
            );

            // 3. TLS path (PrivSetServerHRESULTInTLS), positive S_FALSE, and non-zero overwrite.
            trace.lock().unwrap().events.clear();
            ctrl.lock().unwrap().action = StubAction::Tls(CUSTOM_HR_TLS);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(
                trace.lock().unwrap().events,
                vec![
                    (CALLTYPE_SYNCCALL, S_OK),
                    (CALLTYPE_SYNCENTER, S_OK),
                    (CALLTYPE_SYNCLEAVE, CUSTOM_HR_TLS),
                    (CALLTYPE_SYNCRETURN, CUSTOM_HR_TLS),
                ]
            );

            trace.lock().unwrap().events.clear();
            ctrl.lock().unwrap().action = StubAction::Tls(S_FALSE);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(
                trace.lock().unwrap().events,
                vec![
                    (CALLTYPE_SYNCCALL, S_OK),
                    (CALLTYPE_SYNCENTER, S_OK),
                    (CALLTYPE_SYNCLEAVE, S_FALSE),
                    (CALLTYPE_SYNCRETURN, S_FALSE),
                ]
            );

            trace.lock().unwrap().events.clear();
            ctrl.lock().unwrap().action = StubAction::TlsOverwrite(CUSTOM_HR_TLS, CUSTOM_HR_OVERWRITE);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(
                trace.lock().unwrap().events,
                vec![
                    (CALLTYPE_SYNCCALL, S_OK),
                    (CALLTYPE_SYNCENTER, S_OK),
                    (CALLTYPE_SYNCLEAVE, CUSTOM_HR_OVERWRITE),
                    (CALLTYPE_SYNCRETURN, CUSTOM_HR_OVERWRITE),
                ]
            );

            // 4. Server-side GetBuffer inside Stub::Invoke preserves server CCtxCall.
            trace.lock().unwrap().events.clear();
            ctrl.lock().unwrap().action = StubAction::ServerReplyGetBuffer(CUSTOM_HR_REPLY);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(
                trace.lock().unwrap().events,
                vec![
                    (CALLTYPE_SYNCCALL, S_OK),
                    (CALLTYPE_SYNCENTER, S_OK),
                    (CALLTYPE_SYNCLEAVE, CUSTOM_HR_REPLY),
                    (CALLTYPE_SYNCRETURN, CUSTOM_HR_REPLY),
                ]
            );

            // 5. Policy Leave observes GetServerHR and Nullify(E_ABORT) propagates to caller.
            trace.lock().unwrap().events.clear();
            trace.lock().unwrap().nullify_on_hr = Some(CUSTOM_HR_NULLIFY);
            ctrl.lock().unwrap().action = StubAction::Direct(CUSTOM_HR_NULLIFY);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(E_ABORT_HR));
            trace.lock().unwrap().nullify_on_hr = None;

            // 6. Nested cross-context calls isolate outer & inner server_hr stacks.
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut proxy2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(
                    (&*srv2 as *const SimpleDcomServer) as *mut c_void,
                    ctx2,
                    &IID_DCOM_TEST,
                    &mut proxy2,
                ),
                S_OK
            );
            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);

            trace.lock().unwrap().events.clear();
            ctrl.lock().unwrap().action = StubAction::NestedCall(CUSTOM_HR_OUTER, proxy2 as usize);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(
                trace.lock().unwrap().events,
                vec![
                    (CALLTYPE_SYNCCALL, S_OK),
                    (CALLTYPE_SYNCENTER, S_OK),
                    (CALLTYPE_SYNCCALL, S_OK),
                    (CALLTYPE_SYNCENTER, S_OK),
                    (CALLTYPE_SYNCLEAVE, CUSTOM_HR_INNER),
                    (CALLTYPE_SYNCRETURN, CUSTOM_HR_INNER),
                    (CALLTYPE_SYNCLEAVE, CUSTOM_HR_OUTER),
                    (CALLTYPE_SYNCRETURN, CUSTOM_HR_OUTER),
                ]
            );
            com_call_release(proxy2);

            // 7. Forged reserved1 handle rejected by GetBuffer / SendReceive.
            {
                let ch_ptr = (*raw_proxy1).channel.lock().unwrap().unwrap() as *mut c_void;
                let mut forged_msg = RpcOleMessage {
                    reserved1: 0x0000_7C43_FFFF_FFF8usize as *mut c_void,
                    data_representation: 0,
                    _pad0: 0,
                    buffer: null_mut(),
                    cb_buffer: 16,
                    i_method: 3,
                    reserved2: [null_mut(); 5],
                    rpc_flags: 0,
                    _pad1: 0,
                };
                assert_eq!(
                    checked_call_method(
                        ch_ptr,
                        3,
                        (&mut forged_msg as *mut RpcOleMessage) as u64,
                        (&IID_DCOM_TEST as *const Guid) as u64,
                        0,
                        0,
                        0,
                    ),
                    Ok(E_INVALIDARG)
                );
                let mut status = 0u32;
                assert_eq!(
                    checked_call_method(
                        ch_ptr,
                        4,
                        (&mut forged_msg as *mut RpcOleMessage) as u64,
                        (&mut status as *mut u32) as u64,
                        0,
                        0,
                        0,
                    ),
                    Ok(E_INVALIDARG)
                );
            }

            // 8. Mid-callback PAGE_READONLY flip on p_msg safely returns E_POINTER.
            let msg_page =
                VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!msg_page.is_null());
            (*raw_proxy1)
                .msg_page
                .store(msg_page as usize, Ordering::Release);
            ctrl.lock().unwrap().action = StubAction::ProtectMsgReadOnly(msg_page as usize);
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(E_POINTER));
            let mut old = 0u32;
            assert_ne!(VirtualProtect(msg_page, 4096, PAGE_READWRITE, &mut old), 0);
            {
                let ch_ptr = (*raw_proxy1).channel.lock().unwrap().unwrap() as *mut c_void;
                assert_eq!(
                    checked_call_method(ch_ptr, 5, msg_page as u64, 0, 0, 0, 0),
                    Ok(S_OK)
                );
            }
            (*raw_proxy1).msg_page.store(0, Ordering::Release);
            assert_ne!(VirtualFree(msg_page, 0, MEM_RELEASE), 0);

            // 9. CoUninitialize() inside Stub::Invoke drains ACTIVE_SERVER_CALLS and retires CCtxCall.
            ctrl.lock().unwrap().action = StubAction::UninitInInvoke;
            assert_eq!(checked_call_method(proxy1, 3, 0, 0, 0, 0, 0), Ok(S_OK));
            assert_eq!(ctrl.lock().unwrap().uninit_tls_after, CO_E_NOTINITIALIZED);
            assert_eq!(ctrl.lock().unwrap().uninit_direct_after, E_INVALIDARG);
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(
                DcomChannelSetHResult(null_mut(), null_mut(), E_FAIL),
                RPC_E_CALL_COMPLETE
            );

            com_call_release(proxy1);
            assert_eq!(CoRevokeClassObject(reg_cookie), S_OK);
            com_call_release(ctx2);
            com_call_release(ctx1);
            assert_ne!(VirtualFree(ro_page, 0, MEM_RELEASE), 0);
            CoUninitialize();

            assert_eq!(
                CTX_CALLS
                    .entries
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .len(),
                calls_before
            );
            assert_eq!(srv1.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);
        })
        .join()
        .unwrap();
    }
}
