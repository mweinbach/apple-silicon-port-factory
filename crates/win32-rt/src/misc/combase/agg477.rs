//! Verified guest-local retail Windows 10/11 x64 `combase.dll` COM aggregated
//! identity and client/handler identity exports replacing Wine 12 stub entries
//! in `db/wine12_exports.tsv`:
//! - `InternalCreateCAggId`
//! - `InternalCreateIdentityHandler`
//!
//! # Static binary & PDB evidence
//! Inspected statically via Capstone / `llvm-objdump` disassembly and MSF
//! `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `combase.dll` `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`):
//!   - `InternalCreateCAggId` (ord `397`, RVA `0xcdf30`):
//!     `HRESULT WINAPI InternalCreateCAggId(REFCLSID rclsid, void **ppAggId)`.
//!     Allocates 48-byte (`0x30`) `CAggId`, queries unmarshaling policy, runs
//!     `CAggId::CAggId(rclsid, policy, 0, &hr)`, writes `*ppAggId`, returns `hr`.
//!   - `InternalCreateIdentityHandler` (ord `398`, RVA `0x169c00`):
//!     `HRESULT WINAPI InternalCreateIdentityHandler(IUnknown *pUnkOuter, REFIID riid, void **ppv)`.
//!     Calls `CreateIdentityHandler(pUnkOuter, 0x401, NULL, GetCurrentApartmentId(), riid, ppv)`.
//! - Retail x64 `combase.dll` `10.0.22621.317`
//!   (SHA-256 `8114983b37d555c35466a528285ba610aa87bb336a3ac90f925e1a73c893f75e`,
//!    `combase.pdb` GUID `3E27B0DC43CA2CFFB5D5D62BD22CDCA5` age `1`):
//!   - `InternalCreateCAggId` (ord `487`, RVA `0x1deea0` -> `CAggId::CAggId` `0x59268`):
//!     Constructs controlling outer `CAggId` (`??_7CAggId@@6B@` `0x27d2f8`, 5 slots:
//!     `QueryInterface` `0x33bd0`, `AddRef` `0xfde10`, `Release` `0x82a60`,
//!     `QueryMultipleInterfaces` `0x1dedb0`, `SetHandler` `0x73660`), creates inner
//!     `CStdIdentity` via `CreateIdentityHandler(this, 0x801, NULL, aptId, IID_IStdIdentity, &m_pStdId)`
//!     and stores `*rclsid` in `m_pStdId->_clsidHandler` (`+0x30`).
//!   - `CAggId::IsImplementedInterface` (`0x33c38`): implements `IID_IUnknown`,
//!     `IID_IMultiQI` (`{00000020-...}`), `IID_IAggregatedIdentity` (`{00000039-...}`)
//!     returning `this`, and `IID_IStdIdentity` (`{0000001b-...}`) returning `m_pStdId`
//!     (whose `AddRef`/`Release`/`QI` delegate back to `CAggId`).
//!   - `CAggId::SetHandler` (`0x73660`): atomic `cmpxchg` from `NULL` -> `pUnk`,
//!     `AddRef`s `pUnk` on first set (`S_OK`), returns `E_FAIL` (`0x80004005`) if
//!     already set.
//!   - `CAggId::QueryInterface` (`0x33bd0` + cold `0x15e3e2` -> `CAggId::CreateHandler`
//!     `0x59314` -> `CreateHandler` `0x59394`): when `m_pUnkHandler == NULL`, lazily
//!     invokes `CoCreateInstance(&clsid, this, CLSCTX_INPROC_HANDLER | CLSCTX_NO_CUSTOM_MARSHAL (0x402), IID_IUnknown, &pUnk)`,
//!     binds it with `SetHandler(pUnk)` and releases the temporary ref, then delegates
//!     `m_pUnkHandler->QueryInterface(riid, ppv)`.
//!   - `CAggId::QueryMultipleInterfaces` (`0x1dedb0`): resolves `CAggId`'s own
//!     interfaces locally and delegates unresolved entries to `m_pUnkHandler`'s
//!     `IMultiQI::QueryMultipleInterfaces`.
//!   - `InternalCreateIdentityHandler` (ord `488`, RVA `0x1df7e0` -> `CreateIdentityHandler`
//!     `0x83e74` -> `CStdIdentity::CStdIdentity` `0xf29a0`):
//!     Creates client/handler `CStdIdentity` (`dwFlags = 0x401`, ORing `0x10`
//!     `STDID_AGGREGATED` when `pUnkOuter != NULL`, `CStdMarshal::_dwFlags = 0x209`
//!     including `SMFLAGS_CLIENT_SIDE (0x1)` and `SMFLAGS_DISCONNECTED (0x8)`,
//!     initial `m_cLocks = 1`, bound to `GetCurrentApartmentId()`).
//!   - `CInternalUnk::QueryInterface` (`0xf5230` -> `QueryMultipleInterfacesLocal`
//!     `0xf6cf0`):
//!     - Enforces apartment affinity (`RPC_E_WRONG_THREAD` `0x8001010e`).
//!     - Standalone (`pUnkOuter == NULL`): exposes `IUnknown`, `IMarshal`, `IMarshal2`,
//!       `IStdIdentity`, `IProxyManager`, `IMultiQI`, `IClientSecurity`, `IRpcOptions`,
//!       `ICallFactory`, `IForegroundTransfer`, `IProxyServerIdentity`; rejects
//!       `IInternalUnknown`, `IAgileObject`, `INoMarshal`, `IAggregatedIdentity`,
//!       `IServerSecurity`, and unknown IIDs with `E_NOINTERFACE`.
//!     - Aggregated (`pUnkOuter != NULL`, `STDID_AGGREGATED` at `0xf730a`): exposes
//!       non-delegating `IUnknown` & `IInternalUnknown`, plus delegating `IMarshal`,
//!       `IMarshal2`, `IStdIdentity`, `IProxyManager`; rejects `IMultiQI`,
//!       `IClientSecurity`, `IRpcOptions`, `ICallFactory`, `IForegroundTransfer`,
//!       `IProxyServerIdentity` via `QueryInterface` (`E_NOINTERFACE`) and instead
//!       exposes them through `IInternalUnknown::QueryInternalInterface` (`0x00e8e0`,
//!       which returns `E_NOTIMPL` if not aggregated).
//!   - Verified sub-interface behavior:
//!     - `IProxyManager` (`0x285a40`): `CreateServer` (`0x1df0c0`, requires `0x400`
//!       else `E_NOTIMPL`, checks apartment and COM init), `IsConnected` (`0x1507d0`,
//!       `!(flags & 0xa)` -> `FALSE` initially), `LockConnection` (`0x1df450`,
//!       requires `0x401` else `E_NOTIMPL`, `S_OK` on MTA, tracks `m_cLocks` on STA
//!       and calls `RemoteChangeRef` -> `PreventDisconnect` `0x6cd80` ->
//!       `CO_E_OBJNOTCONNECTED` when transitioning to `1`), `Disconnect` (`0x1df340`),
//!       `GetConnectionStatus` (`0x0fd250`, returns `m_hrConnect`, `S_OK` initially).
//!     - `IMarshal` / `IMarshal2` (`0x285aa8`): `GetUnmarshalClass` (`0x511f0`,
//!       `CLSID_StdMarshal`), `GetMarshalSizeMax` (`0xa6c20`), `MarshalInterface`
//!       (`0xf0a90`), `UnmarshalInterface` (`0x396c0`, standard `OBJREF` only,
//!       rejects `OBJREF_CUSTOM`), `ReleaseMarshalData` (`0x17140`), `DisconnectObject`
//!       (`0x39670`, `S_OK` on client side after apartment check).
//!     - `IMultiQI` (`0x1df510`): `S_OK` / `S_FALSE` / `E_NOINTERFACE` per retail `1df6c8`.
//!     - `IProxyServerIdentity` (`0x77550` / `0x77250`), `IForegroundTransfer`
//!       (`0x15e20`), `IRpcOptions` (`0x67690` / `0x678e0`), `IClientSecurity`
//!       (`0x85530` / `0x869b0` / `0x5ae50`), `ICallFactory` (`0x150550`): exact
//!       retail disconnected-client validation and error contracts.
//! - Retail x64 `combase.dll` `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`):
//!   - `InternalCreateCAggId` (ord `488`, RVA `0x1afa20`) and
//!     `InternalCreateIdentityHandler` (ord `489`, RVA `0x1b01f0`): identical ABI
//!     and dispatch.
//! - Retail x64 `ole32.dll`
//!   (SHA-256 `694bea2e6015f6756ca36245d39cca570ec543a49d02ac68de1a0aad430d129c`):
//!   - Real consumer `CDefObject::Create` (`0x098258`, called by
//!     `OleCreateEmbeddingHelper` `0x09b490` and `0x0a0220`): invokes
//!     `InternalCreateCAggId` (`0x0982b1`) and binds handler via
//!     `IAggregatedIdentity::SetHandler`.
//!   - Real consumer `CreateRemoteHandler` (`0x098500`, called from `0x02e24c`):
//!     invokes `InternalCreateIdentityHandler(pUnkOuter, &IID_IUnknown, &pUnkInner)`
//!     (`0x098611`).
//!
//! # Parent wiring
//! - `crates/win32-rt/src/misc/combase.rs`:
//!   - `mod agg477;`
//!   - `pub use agg477::{InternalCreateCAggId, InternalCreateIdentityHandler};`
//!   - `// @exports InternalCreateCAggId InternalCreateIdentityHandler`
//!
//! # Scope and limitations
//! - Implements genuine process-local COM identity, outer/inner aggregation,
//!   `IAggregatedIdentity::SetHandler`, lazy in-proc handler activation via
//!   `CoCreateInstance(..., CLSCTX_INPROC_HANDLER | CLSCTX_NO_CUSTOM_MARSHAL)`,
//!   `IInternalUnknown::QueryInternalInterface`, `IMultiQI`, STA/MTA apartment
//!   affinity (`RPC_E_WRONG_THREAD`), and local standard `OBJREF` unmarshaling
//!   and marshal-data release through `IMarshal`/`IMarshal2`.
//! - No out-of-process DCOM/RPCSS server launch (`IProxyManager::CreateServer`
//!   honestly returns `CO_E_NOT_SUPPORTED`) and no network/OXID proxy channels.
//!
//! # Hardening invariants
//! - All guest-visible COM shells (`AggIdShell`, `StdIdentityShell`) live in
//!   private [`crate::heap::ProcessView`] allocations containing only vtable
//!   pointers so guest `HeapFree` cannot prematurely free them and guest memory
//!   holds zero mutable refcounts or internal state.
//! - Every COM method validates `this` against private live tables
//!   (`LIVE_AGG_IDS`, `LIVE_STD_IDS`, bounded by `MAX_LIVE_OBJECTS`), rejects
//!   forged or stale pointers, pins live objects across callbacks, validates
//!   guest pointers via `check` / `OutputSpan`, uses `read_unaligned` /
//!   `write_unaligned`, and drops all mutexes before invoking any guest COM
//!   callback.
//! - Stored `outer`, `handler`, lazy-created handlers, and `IMultiQI` /
//!   standard-marshaler interfaces are pinned with [`interface::MethodWatch`]
//!   so freed, reused, or vtable-tampered targets are rejected before dispatch.
//! - Reentry during `IAggregatedIdentity::SetHandler`, lazy handler activation
//!   (`CoCreateInstance`), and outer/handler delegation is controlled by an
//!   explicit handler state machine (`creating` flag + `HandlerState`) and
//!   thread-local cycle guards: nested lazy creation and delegation cycles are
//!   blocked while a legitimate reentrant `SetHandler` winner during
//!   `CoCreateInstance` is preserved and the losing creation result is released.
//! - Guest-callable `ppv` and `MULTI_QI` buffers are watched with
//!   [`crate::heap::OutputSpan`] across callbacks with rollback on publish
//!   failure, and all guest-visible call arguments/outputs are staged in
//!   private [`crate::heap::ProcessView`] scratch allocations (never host stack).
//! - Apartment affinity tracks exact STA and MTA generations from
//!   [`current_apartment_id`] and rejects closing apartments.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::interface::MethodWatch;
use super::{
    current_apartment_id, interface, ApartmentId, CO_E_NOTINITIALIZED, CO_E_NOT_SUPPORTED,
};
use crate::com::{guid, register_vtable_once, Guid, IID_IMarshal, IID_IUnknown};
use crate::heap::{OutputSpan, ProcessView};
use crate::misc::ole32;
use crate::misc::oleaut32::marshal::check;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HRESULT, S_FALSE, S_OK,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

const CO_E_OBJNOTCONNECTED: HRESULT = 0x8004_01FDu32 as i32;
const RPC_E_WRONG_THREAD: HRESULT = 0x8001_010Eu32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;

const MAX_LIVE_OBJECTS: usize = 4096;
const MAX_MULTI_QI: usize = 4096;
const MULTI_QI_BYTES: usize = 24;
const STD_OBJREF_SIZE: u32 = 88;

const CLSCTX_INPROC_HANDLER: u32 = 0x2;
const CLSCTX_NO_CUSTOM_MARSHAL: u32 = 0x400;
const MSHCTX_INPROC: u32 = 3;
const MSHCTX_CROSSCTX: u32 = 5;
const INVALID_MSHLFLAGS_MASK: u32 = 0x7ff8_ffc0;

// CStdIdentity::m_dwFlags bits (verified against combase.dll 10.0.22621.317).
const STDID_CLIENT: u32 = 0x0001;
const STDID_AGGREGATED: u32 = 0x0010;
const STDID_HAVEHANDLER: u32 = 0x0400;
const STDID_NOIEC: u32 = 0x0800;

// CStdMarshal::_dwFlags bits (verified against combase.dll 10.0.22621.317).
const SMFLAGS_CLIENT_SIDE: u32 = 0x0001;
const SMFLAGS_PENDINGDISCONNECT: u32 = 0x0002;
const SMFLAGS_DISCONNECTED: u32 = 0x0008;
const SMFLAGS_HANDLER: u32 = 0x0200;

// Retail RPCOPT_PROPERTIES set bitmask from CRpcOptions::Set (0x676d8):
// bits 1, 4, 5, 8, 16 (COMBND_RPCTIMEOUT, CALL_LOCALITY/RESERVED, etc.).
const RPCOPT_SET_MASK: u32 = 0x0001_0132;
const RPCOPT_MAX_PROP: u32 = 16;

// Retail IIDs / CLSIDs verified against combase.dll 10.0.22621.317 + combase.pdb.
const IID_IPROXY_MANAGER: Guid = guid("00000008-0000-0000-c000-000000000046");
const IID_ISTD_IDENTITY: Guid = guid("0000001b-0000-0000-c000-000000000046");
const IID_IMULTI_QI: Guid = guid("00000020-0000-0000-c000-000000000046");
const IID_IINTERNAL_UNKNOWN: Guid = guid("00000021-0000-0000-c000-000000000046");
const IID_IAGGREGATED_IDENTITY: Guid = guid("00000039-0000-0000-c000-000000000046");
const IID_ICLIENT_SECURITY: Guid = guid("0000013d-0000-0000-c000-000000000046");
const IID_IRPC_OPTIONS: Guid = guid("00000144-0000-0000-c000-000000000046");
const IID_IFOREGROUND_TRANSFER: Guid = guid("00000145-0000-0000-c000-000000000046");
const IID_IMARSHAL2: Guid = guid("000001cf-0000-0000-c000-000000000046");
const IID_ICALL_FACTORY: Guid = guid("1c733a30-2a1c-11ce-ade5-00aa0044773d");
const IID_IPROXY_SERVER_IDENTITY: Guid = guid("5524fe34-8da7-40a8-8165-e8b37a8b4a4b");
const CLSID_STD_MARSHAL: Guid = guid("00000017-0000-0000-c000-000000000046");

// StdIdentityShell interface slot indices (9 vtable pointer slots = 72 bytes).
const SLOT_PROXY_MGR: usize = 0; // IProxyManager / IStdIdentity (outer-delegating)
const SLOT_MARSHAL: usize = 1; // IMarshal / IMarshal2 (outer-delegating)
const SLOT_CLIENT_SEC: usize = 2; // IClientSecurity (outer-delegating)
const SLOT_RPC_OPT: usize = 3; // IRpcOptions (outer-delegating)
const SLOT_CALL_FACTORY: usize = 4; // ICallFactory (outer-delegating)
const SLOT_FG_TRANSFER: usize = 5; // IForegroundTransfer (outer-delegating)
const SLOT_PROXY_SERVER_ID: usize = 6; // IProxyServerIdentity (outer-delegating)
const SLOT_INTERNAL_UNK: usize = 7; // IInternalUnknown (non-delegating CInternalUnk)
const SLOT_MULTI_QI: usize = 8; // IMultiQI / canonical inner IUnknown (non-delegating CInternalUnk)
const STD_IDENTITY_SLOTS: usize = 9;

// ============================================================================
// Guest memory, apartment generation, MethodWatch & reentry helpers
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IdentityApartment {
    Sta(u64),
    Mta(u64),
    Uninitialized,
}

fn current_identity_apartment() -> IdentityApartment {
    if ole32::thread_state_closing() {
        return IdentityApartment::Uninitialized;
    }
    match current_apartment_id() {
        Some(ApartmentId::Sta(id)) => IdentityApartment::Sta(id),
        Some(ApartmentId::Mta(id)) => IdentityApartment::Mta(id),
        None => IdentityApartment::Uninitialized,
    }
}

#[inline]
fn apartment_matches(owner: IdentityApartment) -> bool {
    !ole32::thread_state_closing() && current_identity_apartment() == owner
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && check(addr as *const u8, len, false).is_ok())
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    len == 0
        || (addr != 0
            && addr.checked_add(len).is_some()
            && check(addr as *const u8, len, true).is_ok())
}

#[inline]
unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if !readable_range(ptr as usize, size_of::<Guid>()) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
unsafe fn write_guest<T: Copy>(out: *mut T, value: T) -> Result<(), HRESULT> {
    if !writable_range(out as usize, size_of::<T>()) {
        return Err(E_POINTER);
    }
    out.write_unaligned(value);
    Ok(())
}

#[inline]
unsafe fn clear_guest_ptr(out: *mut *mut c_void) -> Result<(), HRESULT> {
    write_guest(out, null_mut())
}

#[inline]
unsafe fn capture_out_ptr(out: *mut *mut c_void) -> Result<OutputSpan, HRESULT> {
    let span = OutputSpan::capture(out as usize, size_of::<*mut c_void>(), writable_range)
        .ok_or(E_POINTER)?;
    if !span.publish(None, || out.write_unaligned(null_mut())) {
        return Err(E_POINTER);
    }
    Ok(span)
}

#[inline]
fn add_ref_u32(refs: &mut u32) -> u32 {
    *refs = refs.saturating_add(1);
    *refs
}

#[inline]
fn release_u32(refs: &mut u32) -> Option<u32> {
    if *refs == u32::MAX {
        return Some(u32::MAX);
    }
    if *refs <= 1 {
        None
    } else {
        *refs -= 1;
        Some(*refs)
    }
}

#[inline]
unsafe fn is_valid_iunknown(ptr: *mut c_void) -> bool {
    !ptr.is_null()
        && interface::method(ptr, 0).is_ok()
        && interface::method(ptr, 1).is_ok()
        && interface::method(ptr, 2).is_ok()
}

/// Pinned COM `IUnknown` identity (`QueryInterface`, `AddRef`, `Release`)
/// backed by [`MethodWatch`], preventing stale/freed/vtable-tampered dispatch.
#[derive(Clone)]
struct WatchedUnknown {
    ptr: usize,
    watch: Arc<MethodWatch<3>>,
}

impl WatchedUnknown {
    unsafe fn capture(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        let watch = MethodWatch::capture(ptr, [0, 1, 2]).map_err(|_| E_INVALIDARG)?;
        Ok(Self {
            ptr: ptr as usize,
            watch: Arc::new(watch),
        })
    }

    #[inline]
    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        self.watch.target(slot)
    }

    unsafe fn call_add_ref(&self) -> Result<u32, HRESULT> {
        let target = self.watch.target(1)?;
        Ok(crate::call_guest8(target, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32)
    }

    unsafe fn call_release(&self) -> Result<u32, HRESULT> {
        let target = self.watch.target(2)?;
        Ok(crate::call_guest8(target, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32)
    }

    unsafe fn call_qi(&self, riid: *const Guid, out: *mut *mut c_void) -> Result<HRESULT, HRESULT> {
        let target = self.watch.target(0)?;
        Ok(crate::call_guest8(
            target,
            self.ptr as u64,
            riid as u64,
            out as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT)
    }
}

unsafe fn safe_release_fresh(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    if let Ok(watch) = MethodWatch::capture(ptr, [2]) {
        if let Ok(target) = watch.target(2) {
            let _ = crate::call_guest8(target, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

#[repr(C)]
struct StagedQiBuf {
    iid: Guid,
    out: *mut c_void,
}

#[repr(C)]
struct StagedCreateBuf {
    clsid: [u8; 16],
    iid: [u8; 16],
    out: *mut c_void,
}

#[repr(C)]
struct StagedMarshalBuf {
    iid_marshal: Guid,
    std_m: *mut c_void,
    iid_target: Guid,
    out: *mut c_void,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveOp {
    AggSetHandler(usize),
    AggLazyCreate(usize),
    AggDelegateQi(usize),
    AggDelegateMqi(usize),
    StdOuterQi(usize),
    StdOuterAddRef(usize),
    StdOuterRelease(usize),
}

thread_local! {
    static ACTIVE_OPS: RefCell<Vec<ActiveOp>> = const { RefCell::new(Vec::new()) };
}

struct ActiveOpGuard {
    op: ActiveOp,
}

impl ActiveOpGuard {
    fn enter(op: ActiveOp) -> Option<Self> {
        ACTIVE_OPS.with(|stack| {
            let mut s = stack.borrow_mut();
            if s.contains(&op) {
                return None;
            }
            s.push(op);
            Some(Self { op })
        })
    }
}

impl Drop for ActiveOpGuard {
    fn drop(&mut self) {
        ACTIVE_OPS.with(|stack| {
            let mut s = stack.borrow_mut();
            if let Some(pos) = s.iter().rposition(|x| *x == self.op) {
                s.remove(pos);
            }
        });
    }
}

// ============================================================================
// CStdIdentity (client/handler standard identity object)
// ============================================================================

#[repr(C)]
#[allow(dead_code)]
struct StdIdentityShell {
    vtbls: [*const usize; STD_IDENTITY_SLOTS],
}

struct StdIdEntry {
    refs: u32,
    flags: u32,
    marshal_flags: u32,
    apt: IdentityApartment,
    outer: Option<WatchedUnknown>,
    owned_by_agg: bool,
    lock_count: u32,
    hr_connect: HRESULT,
    _shell: ProcessView,
}

static LIVE_STD_IDS: LazyLock<Mutex<HashMap<usize, StdIdEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[inline]
fn std_base<const SLOT: usize>(this: *mut c_void) -> Option<usize> {
    let addr = this as usize;
    let offset = SLOT * size_of::<usize>();
    if addr < offset || addr == 0 {
        return None;
    }
    Some(addr - offset)
}

#[inline]
fn std_slot_ptr(base: usize, slot: usize) -> *mut c_void {
    (base + slot * size_of::<usize>()) as *mut c_void
}

fn create_std_identity_raw(
    outer: Option<WatchedUnknown>,
    owned_by_agg: bool,
    base_flags: u32,
    apt: IdentityApartment,
) -> Result<usize, HRESULT> {
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
    }
    let shell = ProcessView::new(size_of::<StdIdentityShell>()).ok_or(E_OUTOFMEMORY)?;
    let base = shell.as_ptr() as usize;
    unsafe {
        let ptr = shell.as_ptr().cast::<StdIdentityShell>();
        ptr.write_unaligned(StdIdentityShell {
            vtbls: [
                std_vtbl_proxy_manager(),
                std_vtbl_marshal(),
                std_vtbl_client_security(),
                std_vtbl_rpc_options(),
                std_vtbl_call_factory(),
                std_vtbl_foreground_transfer(),
                std_vtbl_proxy_server_identity(),
                std_vtbl_internal_unknown(),
                std_vtbl_multi_qi(),
            ],
        });
    }
    let flags = if outer.is_some() {
        base_flags | STDID_AGGREGATED
    } else {
        base_flags
    };
    let entry = StdIdEntry {
        refs: 1,
        flags,
        marshal_flags: SMFLAGS_CLIENT_SIDE | SMFLAGS_DISCONNECTED | SMFLAGS_HANDLER,
        apt,
        outer,
        owned_by_agg,
        lock_count: 1,
        hr_connect: S_OK,
        _shell: shell,
    };
    let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= MAX_LIVE_OBJECTS || table.try_reserve(1).is_err() {
        drop(table);
        drop(entry);
        return Err(E_OUTOFMEMORY);
    }
    table.insert(base, entry);
    Ok(base)
}

fn std_inner_add_ref_by_base(base: usize) -> u32 {
    let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&base) {
        add_ref_u32(&mut entry.refs)
    } else {
        0
    }
}

fn std_inner_release_by_base(base: usize) -> u32 {
    let removed = {
        let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return 0;
        };
        // Keep CAggId-owned inner CStdIdentity alive until CAggId itself releases it,
        // so a forged non-delegating Release cannot prematurely free the shell.
        if entry.owned_by_agg && entry.refs <= 1 {
            return 1;
        }
        match release_u32(&mut entry.refs) {
            Some(rem) => return rem,
            None => table.remove(&base),
        }
    };
    drop(removed);
    0
}

fn std_release_owned_by_agg(base: usize) {
    let removed = {
        let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return;
        };
        entry.owned_by_agg = false;
        match release_u32(&mut entry.refs) {
            Some(_) => None,
            None => table.remove(&base),
        }
    };
    drop(removed);
}

enum QiResolution {
    Inner(*mut c_void),
    OuterDelegating {
        ptr: *mut c_void,
        outer: WatchedUnknown,
        apt: IdentityApartment,
    },
}

enum AcquiredRelease {
    Inner(usize),
    Outer(WatchedUnknown),
}

struct AcquiredItf {
    ptr: *mut c_void,
    release: AcquiredRelease,
}

impl AcquiredItf {
    unsafe fn release_now(self) {
        match self.release {
            AcquiredRelease::Inner(base) => {
                std_inner_release_by_base(base);
            }
            AcquiredRelease::Outer(outer) => {
                let _ = outer.call_release();
            }
        }
    }
}

fn std_resolve_inner_qi_locked(
    base: usize,
    entry: &mut StdIdEntry,
    iid: Guid,
) -> Result<QiResolution, HRESULT> {
    if !apartment_matches(entry.apt) {
        return Err(RPC_E_WRONG_THREAD);
    }
    let aggregated = (entry.flags & STDID_AGGREGATED) != 0;

    // Non-delegating inner interfaces (CInternalUnk).
    if iid == IID_IUnknown {
        add_ref_u32(&mut entry.refs);
        return Ok(QiResolution::Inner(std_slot_ptr(base, SLOT_MULTI_QI)));
    }
    if iid == IID_IINTERNAL_UNKNOWN {
        if aggregated {
            add_ref_u32(&mut entry.refs);
            return Ok(QiResolution::Inner(std_slot_ptr(base, SLOT_INTERNAL_UNK)));
        }
        return Err(E_NOINTERFACE);
    }

    // Interfaces exposed via CInternalUnk::QueryInterface in BOTH standalone
    // and aggregated modes (IMarshal, IMarshal2, IStdIdentity, IProxyManager).
    let delegating_slot = if iid == IID_IMarshal || iid == IID_IMARSHAL2 {
        Some(SLOT_MARSHAL)
    } else if iid == IID_ISTD_IDENTITY || iid == IID_IPROXY_MANAGER {
        Some(SLOT_PROXY_MGR)
    } else {
        None
    };
    if let Some(slot) = delegating_slot {
        let ptr = std_slot_ptr(base, slot);
        return match entry.outer.as_ref() {
            Some(outer) => {
                // Pin base across outer->AddRef() so the shell cannot vanish mid-call.
                add_ref_u32(&mut entry.refs);
                Ok(QiResolution::OuterDelegating {
                    ptr,
                    outer: outer.clone(),
                    apt: entry.apt,
                })
            }
            None => {
                add_ref_u32(&mut entry.refs);
                Ok(QiResolution::Inner(ptr))
            }
        };
    }

    // Retail QueryMultipleInterfacesLocal (0xf730a): when aggregated,
    // CInternalUnk::QueryInterface rejects IMultiQI / IClientSecurity /
    // IRpcOptions / ICallFactory / IForegroundTransfer / IProxyServerIdentity
    // (they are obtained via IInternalUnknown::QueryInternalInterface instead).
    if aggregated {
        return Err(E_NOINTERFACE);
    }

    let standalone_slot = if iid == IID_IMULTI_QI {
        Some(SLOT_MULTI_QI)
    } else if iid == IID_ICLIENT_SECURITY {
        Some(SLOT_CLIENT_SEC)
    } else if iid == IID_IRPC_OPTIONS {
        Some(SLOT_RPC_OPT)
    } else if iid == IID_ICALL_FACTORY {
        Some(SLOT_CALL_FACTORY)
    } else if iid == IID_IFOREGROUND_TRANSFER {
        Some(SLOT_FG_TRANSFER)
    } else if iid == IID_IPROXY_SERVER_IDENTITY {
        Some(SLOT_PROXY_SERVER_ID)
    } else {
        None
    };

    if let Some(slot) = standalone_slot {
        add_ref_u32(&mut entry.refs);
        Ok(QiResolution::Inner(std_slot_ptr(base, slot)))
    } else {
        Err(E_NOINTERFACE)
    }
}

unsafe fn std_retain_resolution(
    base: usize,
    resolution: QiResolution,
    min_extra_pins: u32,
) -> Result<(AcquiredItf, bool), HRESULT> {
    match resolution {
        QiResolution::Inner(ptr) => Ok((
            AcquiredItf {
                ptr,
                release: AcquiredRelease::Inner(base),
            },
            false,
        )),
        QiResolution::OuterDelegating { ptr, outer, apt } => {
            let add_res = outer.call_add_ref();
            let added = match add_res {
                Ok(n) if n > 0 => true,
                Ok(_) => false,
                Err(hr) => {
                    std_inner_release_by_base(base);
                    return Err(hr);
                }
            };
            if !added {
                std_inner_release_by_base(base);
                return Err(E_FAIL);
            }
            let still_live = {
                let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
                table
                    .get(&base)
                    .is_some_and(|e| e.refs > min_extra_pins || e.owned_by_agg)
            };
            let apt_ok = apartment_matches(apt);
            if !still_live || !apt_ok {
                let _ = outer.call_release();
                std_inner_release_by_base(base);
                return Err(if !apt_ok {
                    RPC_E_WRONG_THREAD
                } else {
                    E_INVALIDARG
                });
            }
            Ok((
                AcquiredItf {
                    ptr,
                    release: AcquiredRelease::Outer(outer),
                },
                true,
            ))
        }
    }
}

unsafe fn std_inner_qi_resolved(
    base: usize,
    iid: Guid,
    out_span: &OutputSpan,
    out: *mut *mut c_void,
) -> HRESULT {
    let resolution = {
        let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return E_INVALIDARG;
        };
        std_resolve_inner_qi_locked(base, entry, iid)
    };
    let resolution = match resolution {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let (acquired, pinned) = match std_retain_resolution(base, resolution, 1) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let ptr = acquired.ptr;
    let published = out_span.publish(None, || out.write_unaligned(ptr));
    if !published {
        acquired.release_now();
        if pinned {
            std_inner_release_by_base(base);
        }
        return E_POINTER;
    }
    if pinned {
        std_inner_release_by_base(base);
    }
    S_OK
}

unsafe fn std_inner_qi_impl(
    base: usize,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    let Ok(out_span) = capture_out_ptr(out) else {
        return E_POINTER;
    };
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    std_inner_qi_resolved(base, iid, &out_span, out)
}

// --- Non-delegating CInternalUnk IUnknown methods (slots 7 & 8) ---

unsafe extern "win64" fn std_inner_qi<const SLOT: usize>(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT>(this) else {
        return E_INVALIDARG;
    };
    std_inner_qi_impl(base, riid, out)
}

unsafe extern "win64" fn std_inner_add_ref<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = std_base::<SLOT>(this) else {
        return 0;
    };
    std_inner_add_ref_by_base(base)
}

unsafe extern "win64" fn std_inner_release<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = std_base::<SLOT>(this) else {
        return 0;
    };
    std_inner_release_by_base(base)
}

// --- Delegating outer IUnknown methods (slots 0..6) ---

unsafe extern "win64" fn std_outer_qi<const SLOT: usize>(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT>(this) else {
        return E_INVALIDARG;
    };
    let outer = {
        let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return E_INVALIDARG;
        };
        match entry.outer.as_ref() {
            Some(o) => {
                add_ref_u32(&mut entry.refs);
                Some(o.clone())
            }
            None => None,
        }
    };
    let Some(outer_ref) = outer else {
        return std_inner_qi_impl(base, riid, out);
    };

    let Ok(out_span) = capture_out_ptr(out) else {
        std_inner_release_by_base(base);
        return E_POINTER;
    };
    let Ok(iid) = read_guest_guid(riid) else {
        std_inner_release_by_base(base);
        return E_POINTER;
    };
    let Some(_guard) = ActiveOpGuard::enter(ActiveOp::StdOuterQi(base)) else {
        std_inner_release_by_base(base);
        return E_UNEXPECTED;
    };
    let Some(scratch) = ProcessView::new(size_of::<StagedQiBuf>()) else {
        std_inner_release_by_base(base);
        return E_OUTOFMEMORY;
    };
    let raw = scratch.as_ptr().cast::<StagedQiBuf>();
    let scratch_base = raw as usize;
    let scratch_len = size_of::<StagedQiBuf>();
    addr_of_mut!((*raw).iid).write_unaligned(iid);
    addr_of_mut!((*raw).out).write_unaligned(null_mut());

    let hr = match outer_ref.call_qi(addr_of!((*raw).iid), addr_of_mut!((*raw).out)) {
        Ok(hr) => hr,
        Err(hr) => {
            drop(scratch);
            std_inner_release_by_base(base);
            return hr;
        }
    };
    let result_ptr = if readable_range(scratch_base, scratch_len) {
        addr_of!((*raw).out).read_unaligned()
    } else {
        null_mut()
    };
    drop(scratch);

    if hr >= 0 {
        let published = out_span.publish(None, || out.write_unaligned(result_ptr));
        if !published {
            safe_release_fresh(result_ptr);
            std_inner_release_by_base(base);
            return E_POINTER;
        }
    }
    std_inner_release_by_base(base);
    hr
}

unsafe extern "win64" fn std_outer_add_ref<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = std_base::<SLOT>(this) else {
        return 0;
    };
    let outer = {
        let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return 0;
        };
        match entry.outer.as_ref() {
            Some(o) => Some(o.clone()),
            None => return add_ref_u32(&mut entry.refs),
        }
    };
    if let Some(outer_ref) = outer {
        let Some(_guard) = ActiveOpGuard::enter(ActiveOp::StdOuterAddRef(base)) else {
            return 0;
        };
        return outer_ref.call_add_ref().unwrap_or(0);
    }
    0
}

unsafe extern "win64" fn std_outer_release<const SLOT: usize>(this: *mut c_void) -> u32 {
    let Some(base) = std_base::<SLOT>(this) else {
        return 0;
    };
    let outer = {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return 0;
        };
        entry.outer.clone()
    };
    if let Some(outer_ref) = outer {
        let Some(_guard) = ActiveOpGuard::enter(ActiveOp::StdOuterRelease(base)) else {
            return 0;
        };
        outer_ref.call_release().unwrap_or(0)
    } else {
        std_inner_release_by_base(base)
    }
}

// --- IInternalUnknown::QueryInternalInterface (slot 7, method 3) ---
// Verified against combase.dll 10.0.22621.317 RVA 0x00e8e0 + cold 0x15e332.

unsafe extern "win64" fn std_query_internal_interface(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_INTERNAL_UNK>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    let Ok(out_span) = capture_out_ptr(out) else {
        return E_POINTER;
    };
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    let resolution = {
        let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return E_INVALIDARG;
        };
        if !apartment_matches(entry.apt) {
            return RPC_E_WRONG_THREAD;
        }
        if (entry.flags & STDID_AGGREGATED) == 0 {
            return E_NOTIMPL;
        }
        if iid == IID_IUnknown || iid == IID_IMULTI_QI {
            add_ref_u32(&mut entry.refs);
            Ok(QiResolution::Inner(std_slot_ptr(base, SLOT_MULTI_QI)))
        } else if iid == IID_IINTERNAL_UNKNOWN {
            add_ref_u32(&mut entry.refs);
            Ok(QiResolution::Inner(std_slot_ptr(base, SLOT_INTERNAL_UNK)))
        } else {
            let slot = if iid == IID_ISTD_IDENTITY || iid == IID_IPROXY_MANAGER {
                Some(SLOT_PROXY_MGR)
            } else if iid == IID_ICLIENT_SECURITY {
                Some(SLOT_CLIENT_SEC)
            } else if iid == IID_IRPC_OPTIONS {
                Some(SLOT_RPC_OPT)
            } else if iid == IID_ICALL_FACTORY {
                Some(SLOT_CALL_FACTORY)
            } else if iid == IID_IFOREGROUND_TRANSFER {
                Some(SLOT_FG_TRANSFER)
            } else if iid == IID_IPROXY_SERVER_IDENTITY {
                Some(SLOT_PROXY_SERVER_ID)
            } else {
                None
            };
            match slot {
                Some(s) => {
                    let ptr = std_slot_ptr(base, s);
                    match entry.outer.as_ref() {
                        Some(outer) => {
                            add_ref_u32(&mut entry.refs);
                            Ok(QiResolution::OuterDelegating {
                                ptr,
                                outer: outer.clone(),
                                apt: entry.apt,
                            })
                        }
                        None => {
                            add_ref_u32(&mut entry.refs);
                            Ok(QiResolution::Inner(ptr))
                        }
                    }
                }
                None => Err(E_NOINTERFACE),
            }
        }
    };
    let resolution = match resolution {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let (acquired, pinned) = match std_retain_resolution(base, resolution, 1) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let ptr = acquired.ptr;
    let published = out_span.publish(None, || out.write_unaligned(ptr));
    if !published {
        acquired.release_now();
        if pinned {
            std_inner_release_by_base(base);
        }
        return E_POINTER;
    }
    if pinned {
        std_inner_release_by_base(base);
    }
    S_OK
}

// --- IMultiQI::QueryMultipleInterfaces (slot 8, method 3) ---
// Verified against combase.dll 10.0.22621.317 RVA 0x1df510.

enum MqiInput {
    Prepopulated,
    Pending(Guid),
    BadIid,
}

enum MqiOutput {
    Prepopulated,
    Resolved(AcquiredItf),
    Failed(HRESULT),
}

unsafe fn release_mqi_outputs(outputs: Vec<MqiOutput>) {
    for item in outputs {
        if let MqiOutput::Resolved(acq) = item {
            acq.release_now();
        }
    }
}

unsafe extern "win64" fn std_query_multiple_interfaces(
    this: *mut c_void,
    c_mqis: u32,
    p_mqis: *mut u8,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_MULTI_QI>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        if !apartment_matches(entry.apt) {
            return RPC_E_WRONG_THREAD;
        }
    }
    let count = c_mqis as usize;
    if count == 0 {
        return S_OK;
    }
    if count > MAX_MULTI_QI {
        return E_INVALIDARG;
    }
    let Some(total_bytes) = count.checked_mul(MULTI_QI_BYTES) else {
        return E_INVALIDARG;
    };
    let Some(mqis_span) = OutputSpan::capture(p_mqis as usize, total_bytes, writable_range) else {
        return E_POINTER;
    };

    // Snapshot raw MULTI_QI fields under the watch lock (pure memory reads only),
    // then validate and read guest GUIDs outside the watch/VM lock.
    let mut raw_slots = vec![(std::ptr::null::<Guid>(), null_mut::<c_void>()); count];
    let snap_ok = mqis_span.publish(None, || {
        for (i, entry) in raw_slots.iter_mut().enumerate() {
            let slot = p_mqis.add(i * MULTI_QI_BYTES);
            let p_iid = slot.cast::<*const Guid>().read_unaligned();
            let existing_itf = slot.add(8).cast::<*mut c_void>().read_unaligned();
            *entry = (p_iid, existing_itf);
        }
    });
    if !snap_ok {
        return E_POINTER;
    }
    let mut inputs = Vec::with_capacity(count);
    for (p_iid, existing_itf) in raw_slots {
        if !existing_itf.is_null() {
            inputs.push(MqiInput::Prepopulated);
            continue;
        }
        match read_guest_guid(p_iid) {
            Ok(iid) => inputs.push(MqiInput::Pending(iid)),
            Err(_) => inputs.push(MqiInput::BadIid),
        }
    }

    if std_inner_add_ref_by_base(base) == 0 {
        return E_INVALIDARG;
    }

    let mut outputs = Vec::with_capacity(count);
    let mut inner_hits = 0u32;
    let mut succeeded = 0usize;

    for input in inputs {
        match input {
            MqiInput::Prepopulated => {
                outputs.push(MqiOutput::Prepopulated);
                succeeded += 1;
            }
            MqiInput::BadIid => {
                outputs.push(MqiOutput::Failed(E_POINTER));
            }
            MqiInput::Pending(iid) => {
                let resolution = {
                    let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(entry) = table.get_mut(&base) else {
                        drop(table);
                        release_mqi_outputs(outputs);
                        std_inner_release_by_base(base);
                        return E_INVALIDARG;
                    };
                    std_resolve_inner_qi_locked(base, entry, iid)
                };
                match resolution {
                    Ok(res) => {
                        let is_inner = matches!(res, QiResolution::Inner(_));
                        match std_retain_resolution(base, res, 2u32.saturating_add(inner_hits)) {
                            Ok((acq, pinned)) => {
                                if pinned {
                                    std_inner_release_by_base(base);
                                }
                                if is_inner {
                                    inner_hits = inner_hits.saturating_add(1);
                                }
                                outputs.push(MqiOutput::Resolved(acq));
                                succeeded += 1;
                            }
                            Err(hr) if hr == RPC_E_WRONG_THREAD || hr == E_INVALIDARG => {
                                release_mqi_outputs(outputs);
                                std_inner_release_by_base(base);
                                return hr;
                            }
                            Err(hr) => {
                                outputs.push(MqiOutput::Failed(hr));
                            }
                        }
                    }
                    Err(RPC_E_WRONG_THREAD) => {
                        release_mqi_outputs(outputs);
                        std_inner_release_by_base(base);
                        return RPC_E_WRONG_THREAD;
                    }
                    Err(hr) => {
                        outputs.push(MqiOutput::Failed(hr));
                    }
                }
            }
        }
    }

    let published = mqis_span.publish(None, || {
        for (i, item) in outputs.iter().enumerate() {
            let slot = p_mqis.add(i * MULTI_QI_BYTES);
            match item {
                MqiOutput::Prepopulated => {}
                MqiOutput::Resolved(acq) => {
                    slot.add(8).cast::<*mut c_void>().write_unaligned(acq.ptr);
                    slot.add(16).cast::<HRESULT>().write_unaligned(S_OK);
                }
                MqiOutput::Failed(hr) => {
                    slot.add(8).cast::<*mut c_void>().write_unaligned(null_mut());
                    slot.add(16).cast::<HRESULT>().write_unaligned(*hr);
                }
            }
        }
    });
    if !published {
        release_mqi_outputs(outputs);
        std_inner_release_by_base(base);
        return E_POINTER;
    }

    std_inner_release_by_base(base);
    if succeeded == count {
        S_OK
    } else if succeeded > 0 {
        S_FALSE
    } else {
        E_NOINTERFACE
    }
}

// --- IProxyManager methods (slot 0, methods 3..7) ---
// Verified against combase.dll 10.0.22621.317 ??_7CStdIdentity@@6BIProxyManager@@@.

unsafe extern "win64" fn std_pm_create_server(
    this: *mut c_void,
    rclsid: *const Guid,
    _dw_cls_ctx: u32,
    _pv_reserved: *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_PROXY_MGR>(this) else {
        return E_INVALIDARG;
    };
    let (flags, apt) = {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        (entry.flags, entry.apt)
    };
    if (flags & STDID_HAVEHANDLER) == 0 {
        return E_NOTIMPL;
    }
    if !apartment_matches(apt) {
        return RPC_E_WRONG_THREAD;
    }
    if read_guest_guid(rclsid).is_err() {
        return E_POINTER;
    }
    if ole32::thread_state_closing() || current_apartment_id().is_none() {
        return CO_E_NOTINITIALIZED;
    }
    // Retail calls CRpcResolver::CreateInstance for out-of-proc RPCSS server activation.
    CO_E_NOT_SUPPORTED
}

unsafe extern "win64" fn std_pm_is_connected(this: *mut c_void) -> BOOL {
    let Some(base) = std_base::<SLOT_PROXY_MGR>(this) else {
        return FALSE;
    };
    let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return FALSE;
    };
    ((entry.marshal_flags & (SMFLAGS_PENDINGDISCONNECT | SMFLAGS_DISCONNECTED)) == 0) as BOOL
}

unsafe extern "win64" fn std_pm_lock_connection(
    this: *mut c_void,
    f_lock: BOOL,
    _f_last_unlock_releases: BOOL,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_PROXY_MGR>(this) else {
        return E_INVALIDARG;
    };
    let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get_mut(&base) else {
        return E_INVALIDARG;
    };
    if !apartment_matches(entry.apt) {
        return RPC_E_WRONG_THREAD;
    }
    if (entry.flags & (STDID_HAVEHANDLER | STDID_CLIENT)) != (STDID_HAVEHANDLER | STDID_CLIENT) {
        return E_NOTIMPL;
    }
    // Retail 0x1df4b2: non-STA (MTA) returns S_OK without touching m_cLocks.
    if !matches!(entry.apt, IdentityApartment::Sta(_)) {
        return S_OK;
    }
    if f_lock != 0 {
        entry.lock_count = entry.lock_count.wrapping_add(1);
    } else {
        entry.lock_count = entry.lock_count.wrapping_sub(1);
    }
    if entry.lock_count != 1 {
        return S_OK;
    }
    // Retail 0x1df4d3 -> CStdMarshal::RemoteChangeRef -> PreventDisconnect (0x6cd80).
    if (entry.marshal_flags & (SMFLAGS_PENDINGDISCONNECT | SMFLAGS_DISCONNECTED)) != 0 {
        CO_E_OBJNOTCONNECTED
    } else {
        S_OK
    }
}

unsafe extern "win64" fn std_pm_disconnect(this: *mut c_void) {
    let Some(base) = std_base::<SLOT_PROXY_MGR>(this) else {
        return;
    };
    let mut table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&base) {
        entry.marshal_flags |= SMFLAGS_DISCONNECTED;
    }
}

unsafe extern "win64" fn std_pm_get_connection_status(this: *mut c_void) -> HRESULT {
    let Some(base) = std_base::<SLOT_PROXY_MGR>(this) else {
        return E_INVALIDARG;
    };
    let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get(&base) else {
        return E_INVALIDARG;
    };
    entry.hr_connect
}

// --- IMarshal / IMarshal2 methods (slot 1, methods 3..8) ---
// Verified against combase.dll 10.0.22621.317 ??_7CStdIdentity@@6BCStdMarshal@@@.

unsafe extern "win64" fn std_marshal_get_unmarshal_class(
    this: *mut c_void,
    _riid: *const Guid,
    _pv: *mut c_void,
    _dw_dest_ctx: u32,
    _pv_dest_ctx: *mut c_void,
    _mshlflags: u32,
    p_cid: *mut Guid,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_MARSHAL>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if write_guest(p_cid, CLSID_STD_MARSHAL).is_err() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn std_marshal_get_size_max(
    this: *mut c_void,
    _riid: *const Guid,
    _pv: *mut c_void,
    dw_dest_ctx: u32,
    pv_dest_ctx: *mut c_void,
    mshlflags: u32,
    p_size: *mut u32,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_MARSHAL>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if !writable_range(p_size as usize, size_of::<u32>()) {
        return E_POINTER;
    }
    if dw_dest_ctx > MSHCTX_CROSSCTX
        || !pv_dest_ctx.is_null()
        || (mshlflags & INVALID_MSHLFLAGS_MASK) != 0
    {
        return E_INVALIDARG;
    }
    p_size.write_unaligned(STD_OBJREF_SIZE);
    S_OK
}

unsafe extern "win64" fn std_marshal_interface(
    this: *mut c_void,
    p_stm: *mut c_void,
    riid: *const Guid,
    pv: *mut c_void,
    dw_dest_ctx: u32,
    pv_dest_ctx: *mut c_void,
    mshlflags: u32,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_MARSHAL>(this) else {
        return E_INVALIDARG;
    };
    let apt = {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        entry.apt
    };
    if !apartment_matches(apt) {
        return RPC_E_WRONG_THREAD;
    }
    if p_stm.is_null()
        || pv.is_null()
        || dw_dest_ctx > MSHCTX_CROSSCTX
        || !pv_dest_ctx.is_null()
        || (mshlflags & INVALID_MSHLFLAGS_MASK) != 0
    {
        return E_INVALIDARG;
    }
    if read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    // Disconnected client-side CStdIdentity has no connected IPID to marshal.
    CO_E_OBJNOTCONNECTED
}

unsafe extern "win64" fn std_marshal_unmarshal_interface(
    this: *mut c_void,
    p_stm: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_MARSHAL>(this) else {
        return E_INVALIDARG;
    };
    let apt = {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        entry.apt
    };
    let Ok(out_span) = capture_out_ptr(ppv) else {
        return E_POINTER;
    };
    if !apartment_matches(apt) {
        return RPC_E_WRONG_THREAD;
    }
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    if p_stm.is_null() {
        return E_INVALIDARG;
    }
    if ole32::thread_state_closing() || current_apartment_id().is_none() {
        return CO_E_NOTINITIALIZED;
    }

    if std_inner_add_ref_by_base(base) == 0 {
        return E_INVALIDARG;
    }
    let Some(scratch) = ProcessView::new(size_of::<StagedMarshalBuf>()) else {
        std_inner_release_by_base(base);
        return E_OUTOFMEMORY;
    };
    let raw = scratch.as_ptr().cast::<StagedMarshalBuf>();
    let scratch_base = raw as usize;
    let scratch_len = size_of::<StagedMarshalBuf>();
    addr_of_mut!((*raw).iid_marshal).write_unaligned(IID_IMarshal);
    addr_of_mut!((*raw).std_m).write_unaligned(null_mut());
    addr_of_mut!((*raw).iid_target).write_unaligned(iid);
    addr_of_mut!((*raw).out).write_unaligned(null_mut());

    // Delegate to the runtime's standard-only IMarshal so OBJREF_CUSTOM is
    // rejected (matching retail CStdMarshal::UnmarshalInterface 0x39732) while
    // genuine process-local standard OBJREF streams unmarshal cleanly.
    let hr = interface::InternalCoStdMarshalObject(
        addr_of!((*raw).iid_marshal),
        MSHCTX_INPROC,
        null_mut(),
        addr_of_mut!((*raw).std_m),
    );
    let std_m = if readable_range(scratch_base, scratch_len) {
        addr_of!((*raw).std_m).read_unaligned()
    } else {
        null_mut()
    };
    if hr < 0 || std_m.is_null() {
        drop(scratch);
        std_inner_release_by_base(base);
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let Ok(std_m_watch) = MethodWatch::capture(std_m, [2, 6]) else {
        safe_release_fresh(std_m);
        drop(scratch);
        std_inner_release_by_base(base);
        return E_FAIL;
    };
    let uhr = match std_m_watch.target(6) {
        Ok(target) => crate::call_guest8(
            target,
            std_m as u64,
            p_stm as u64,
            addr_of!((*raw).iid_target) as u64,
            addr_of_mut!((*raw).out) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT,
        Err(hr) => hr,
    };
    if let Ok(rel) = std_m_watch.target(2) {
        let _ = crate::call_guest8(rel, std_m as u64, 0, 0, 0, 0, 0, 0, 0);
    }

    let unmarshaled = if readable_range(scratch_base, scratch_len) {
        addr_of!((*raw).out).read_unaligned()
    } else {
        null_mut()
    };
    drop(scratch);

    if uhr >= 0 {
        let still_live = {
            let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
            table.get(&base).is_some_and(|e| e.refs > 1 || e.owned_by_agg)
        };
        let apt_ok = apartment_matches(apt);
        if !still_live || !apt_ok {
            safe_release_fresh(unmarshaled);
            std_inner_release_by_base(base);
            return if !apt_ok {
                RPC_E_WRONG_THREAD
            } else {
                E_INVALIDARG
            };
        }
        let published = out_span.publish(None, || ppv.write_unaligned(unmarshaled));
        if !published {
            safe_release_fresh(unmarshaled);
            std_inner_release_by_base(base);
            return E_POINTER;
        }
    }
    std_inner_release_by_base(base);
    uhr
}

unsafe extern "win64" fn std_marshal_release_data(
    this: *mut c_void,
    p_stm: *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_MARSHAL>(this) else {
        return E_INVALIDARG;
    };
    if std_inner_add_ref_by_base(base) == 0 {
        return E_INVALIDARG;
    }
    if p_stm.is_null() {
        std_inner_release_by_base(base);
        return E_INVALIDARG;
    }
    let Some(scratch) = ProcessView::new(size_of::<StagedMarshalBuf>()) else {
        std_inner_release_by_base(base);
        return E_OUTOFMEMORY;
    };
    let raw = scratch.as_ptr().cast::<StagedMarshalBuf>();
    let scratch_base = raw as usize;
    let scratch_len = size_of::<StagedMarshalBuf>();
    addr_of_mut!((*raw).iid_marshal).write_unaligned(IID_IMarshal);
    addr_of_mut!((*raw).std_m).write_unaligned(null_mut());

    let hr = interface::InternalCoStdMarshalObject(
        addr_of!((*raw).iid_marshal),
        MSHCTX_INPROC,
        null_mut(),
        addr_of_mut!((*raw).std_m),
    );
    let std_m = if readable_range(scratch_base, scratch_len) {
        addr_of!((*raw).std_m).read_unaligned()
    } else {
        null_mut()
    };
    drop(scratch);
    if hr < 0 || std_m.is_null() {
        std_inner_release_by_base(base);
        return if hr < 0 { hr } else { E_OUTOFMEMORY };
    }
    let Ok(std_m_watch) = MethodWatch::capture(std_m, [2, 7]) else {
        safe_release_fresh(std_m);
        std_inner_release_by_base(base);
        return E_FAIL;
    };
    let rhr = match std_m_watch.target(7) {
        Ok(target) => {
            crate::call_guest8(target, std_m as u64, p_stm as u64, 0, 0, 0, 0, 0, 0) as HRESULT
        }
        Err(hr) => hr,
    };
    if let Ok(rel) = std_m_watch.target(2) {
        let _ = crate::call_guest8(rel, std_m as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    std_inner_release_by_base(base);
    rhr
}

unsafe extern "win64" fn std_marshal_disconnect_object(
    this: *mut c_void,
    _dw_reserved: u32,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_MARSHAL>(this) else {
        return E_INVALIDARG;
    };
    let apt = {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get(&base) else {
            return E_INVALIDARG;
        };
        entry.apt
    };
    if !apartment_matches(apt) {
        return RPC_E_WRONG_THREAD;
    }
    // Retail 0x39694: client-side CStdMarshal::DisconnectObject returns S_OK.
    S_OK
}

// --- IClientSecurity methods (slot 2, methods 3..5) ---

unsafe extern "win64" fn std_cs_query_blanket(
    this: *mut c_void,
    p_proxy: *mut c_void,
    p_authn_svc: *mut u32,
    p_authz_svc: *mut u32,
    p_server_princ_name: *mut *mut u16,
    p_authn_level: *mut u32,
    p_imp_level: *mut u32,
    p_auth_info: *mut *mut c_void,
    p_capabilities: *mut u32,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_CLIENT_SEC>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if !is_valid_iunknown(p_proxy) {
        return E_INVALIDARG;
    }
    // Validate all non-null optional outputs before writing any of them.
    if (!p_authn_svc.is_null() && !writable_range(p_authn_svc as usize, size_of::<u32>()))
        || (!p_authz_svc.is_null() && !writable_range(p_authz_svc as usize, size_of::<u32>()))
        || (!p_server_princ_name.is_null()
            && !writable_range(p_server_princ_name as usize, size_of::<*mut u16>()))
        || (!p_authn_level.is_null() && !writable_range(p_authn_level as usize, size_of::<u32>()))
        || (!p_imp_level.is_null() && !writable_range(p_imp_level as usize, size_of::<u32>()))
        || (!p_auth_info.is_null()
            && !writable_range(p_auth_info as usize, size_of::<*mut c_void>()))
        || (!p_capabilities.is_null()
            && !writable_range(p_capabilities as usize, size_of::<u32>()))
    {
        return E_POINTER;
    }
    // Retail 0x85595..0x855c5 initializes optional out-params before IPID lookup.
    if !p_authn_svc.is_null() {
        p_authn_svc.write_unaligned(10u32);
    }
    if !p_authz_svc.is_null() {
        p_authz_svc.write_unaligned(0u32);
    }
    if !p_server_princ_name.is_null() {
        p_server_princ_name.write_unaligned(null_mut());
    }
    if !p_authn_level.is_null() {
        p_authn_level.write_unaligned(0u32);
    }
    if !p_imp_level.is_null() {
        p_imp_level.write_unaligned(0u32);
    }
    if !p_auth_info.is_null() {
        p_auth_info.write_unaligned(null_mut());
    }
    if !p_capabilities.is_null() {
        p_capabilities.write_unaligned(0u32);
    }
    // FindIPIDEntryByInterface (0x86bfb) returns E_NOINTERFACE when no IPID is bound.
    E_NOINTERFACE
}

unsafe extern "win64" fn std_cs_set_blanket(
    this: *mut c_void,
    p_proxy: *mut c_void,
    _authn_svc: u32,
    _authz_svc: u32,
    _server_princ_name: *const u16,
    _authn_level: u32,
    _imp_level: u32,
    _auth_info: *mut c_void,
    _capabilities: u32,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_CLIENT_SEC>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if !is_valid_iunknown(p_proxy) {
        return E_INVALIDARG;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn std_cs_copy_proxy(
    this: *mut c_void,
    p_proxy: *mut c_void,
    pp_copy: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_CLIENT_SEC>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if clear_guest_ptr(pp_copy).is_err() {
        return E_POINTER;
    }
    if !is_valid_iunknown(p_proxy) {
        return E_INVALIDARG;
    }
    E_NOINTERFACE
}

// --- IRpcOptions methods (slot 3, methods 3..4) ---

unsafe extern "win64" fn std_rpc_opt_set(
    this: *mut c_void,
    p_prx: *mut c_void,
    dw_property: u32,
    _dw_value: usize,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_RPC_OPT>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if !is_valid_iunknown(p_prx)
        || dw_property > RPCOPT_MAX_PROP
        || ((RPCOPT_SET_MASK >> dw_property) & 1) == 0
    {
        return E_INVALIDARG;
    }
    // ProxyToChannel -> FindIPIDEntryByInterface (0x86bfb): no connected channel.
    E_NOINTERFACE
}

unsafe extern "win64" fn std_rpc_opt_query(
    this: *mut c_void,
    p_prx: *mut c_void,
    dw_property: u32,
    pdw_value: *mut usize,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_RPC_OPT>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if !is_valid_iunknown(p_prx)
        || check(pdw_value.cast(), size_of::<usize>(), true).is_err()
        || !matches!(dw_property, 1 | 2)
    {
        return E_INVALIDARG;
    }
    E_NOINTERFACE
}

// --- ICallFactory::CreateCall (slot 4, method 3) ---

unsafe extern "win64" fn std_cf_create_call(
    this: *mut c_void,
    riid: *const Guid,
    p_ctrl_unk: *mut c_void,
    riid2: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_CALL_FACTORY>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if clear_guest_ptr(ppv).is_err() {
        return E_INVALIDARG;
    }
    if read_guest_guid(riid).is_err() {
        return E_POINTER;
    }
    let Ok(iid2) = read_guest_guid(riid2) else {
        return E_POINTER;
    };
    if !p_ctrl_unk.is_null() && iid2 != IID_IUnknown {
        return E_INVALIDARG;
    }
    E_NOINTERFACE
}

// --- IForegroundTransfer::AllowForegroundTransfer (slot 5, method 3) ---

unsafe extern "win64" fn std_fg_allow_transfer(
    this: *mut c_void,
    _lpv_reserved: *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_FG_TRANSFER>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    // Retail 0x15ebd: disconnected client has no connected IPID -> CO_E_OBJNOTCONNECTED.
    CO_E_OBJNOTCONNECTED
}

// --- IProxyServerIdentity methods (slot 6, methods 3..4) ---

unsafe extern "win64" fn std_psi_get_server_pid(
    this: *mut c_void,
    pdw_pid: *mut u32,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_PROXY_SERVER_ID>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if write_guest(pdw_pid, 0u32).is_err() {
        return E_POINTER;
    }
    // Retail 0x775da: disconnected client -> CO_E_OBJNOTCONNECTED.
    CO_E_OBJNOTCONNECTED
}

unsafe extern "win64" fn std_psi_get_server_handle(
    this: *mut c_void,
    _dw_desired_access: u32,
    _b_inherit_handle: BOOL,
    ph_process: *mut *mut c_void,
) -> HRESULT {
    let Some(base) = std_base::<SLOT_PROXY_SERVER_ID>(this) else {
        return E_INVALIDARG;
    };
    {
        let table = LIVE_STD_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    if clear_guest_ptr(ph_process).is_err() {
        return E_POINTER;
    }
    CO_E_OBJNOTCONNECTED
}

// --- CStdIdentity vtable constructors ---

fn std_vtbl_proxy_manager() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_outer_qi::<SLOT_PROXY_MGR> as *const () as usize,
            std_outer_add_ref::<SLOT_PROXY_MGR> as *const () as usize,
            std_outer_release::<SLOT_PROXY_MGR> as *const () as usize,
            std_pm_create_server as *const () as usize,
            std_pm_is_connected as *const () as usize,
            std_pm_lock_connection as *const () as usize,
            std_pm_disconnect as *const () as usize,
            std_pm_get_connection_status as *const () as usize,
        ]
    })
}

fn std_vtbl_marshal() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_outer_qi::<SLOT_MARSHAL> as *const () as usize,
            std_outer_add_ref::<SLOT_MARSHAL> as *const () as usize,
            std_outer_release::<SLOT_MARSHAL> as *const () as usize,
            std_marshal_get_unmarshal_class as *const () as usize,
            std_marshal_get_size_max as *const () as usize,
            std_marshal_interface as *const () as usize,
            std_marshal_unmarshal_interface as *const () as usize,
            std_marshal_release_data as *const () as usize,
            std_marshal_disconnect_object as *const () as usize,
        ]
    })
}

fn std_vtbl_client_security() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_outer_qi::<SLOT_CLIENT_SEC> as *const () as usize,
            std_outer_add_ref::<SLOT_CLIENT_SEC> as *const () as usize,
            std_outer_release::<SLOT_CLIENT_SEC> as *const () as usize,
            std_cs_query_blanket as *const () as usize,
            std_cs_set_blanket as *const () as usize,
            std_cs_copy_proxy as *const () as usize,
        ]
    })
}

fn std_vtbl_rpc_options() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_outer_qi::<SLOT_RPC_OPT> as *const () as usize,
            std_outer_add_ref::<SLOT_RPC_OPT> as *const () as usize,
            std_outer_release::<SLOT_RPC_OPT> as *const () as usize,
            std_rpc_opt_set as *const () as usize,
            std_rpc_opt_query as *const () as usize,
        ]
    })
}

fn std_vtbl_call_factory() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_outer_qi::<SLOT_CALL_FACTORY> as *const () as usize,
            std_outer_add_ref::<SLOT_CALL_FACTORY> as *const () as usize,
            std_outer_release::<SLOT_CALL_FACTORY> as *const () as usize,
            std_cf_create_call as *const () as usize,
        ]
    })
}

fn std_vtbl_foreground_transfer() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_outer_qi::<SLOT_FG_TRANSFER> as *const () as usize,
            std_outer_add_ref::<SLOT_FG_TRANSFER> as *const () as usize,
            std_outer_release::<SLOT_FG_TRANSFER> as *const () as usize,
            std_fg_allow_transfer as *const () as usize,
        ]
    })
}

fn std_vtbl_proxy_server_identity() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_outer_qi::<SLOT_PROXY_SERVER_ID> as *const () as usize,
            std_outer_add_ref::<SLOT_PROXY_SERVER_ID> as *const () as usize,
            std_outer_release::<SLOT_PROXY_SERVER_ID> as *const () as usize,
            std_psi_get_server_pid as *const () as usize,
            std_psi_get_server_handle as *const () as usize,
        ]
    })
}

fn std_vtbl_internal_unknown() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_inner_qi::<SLOT_INTERNAL_UNK> as *const () as usize,
            std_inner_add_ref::<SLOT_INTERNAL_UNK> as *const () as usize,
            std_inner_release::<SLOT_INTERNAL_UNK> as *const () as usize,
            std_query_internal_interface as *const () as usize,
        ]
    })
}

fn std_vtbl_multi_qi() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            std_inner_qi::<SLOT_MULTI_QI> as *const () as usize,
            std_inner_add_ref::<SLOT_MULTI_QI> as *const () as usize,
            std_inner_release::<SLOT_MULTI_QI> as *const () as usize,
            std_query_multiple_interfaces as *const () as usize,
        ]
    })
}

// ============================================================================
// CAggId (controlling outer aggregated identity object)
// ============================================================================

#[repr(C)]
#[allow(dead_code)]
struct AggIdShell {
    vtbl: *const usize,
}

enum HandlerState {
    Unbound,
    Binding,
    Bound(WatchedUnknown),
}

struct AggIdEntry {
    refs: u32,
    clsid: Guid,
    creating: bool,
    handler: HandlerState,
    std_id_base: usize,
    _shell: ProcessView,
}

static LIVE_AGG_IDS: LazyLock<Mutex<HashMap<usize, AggIdEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[inline]
fn agg_is_self_or_inner(base: usize, std_id_base: usize, p_unk: *mut c_void) -> bool {
    let addr = p_unk as usize;
    let std_end = std_id_base.saturating_add(STD_IDENTITY_SLOTS * size_of::<usize>());
    addr == base || (addr >= std_id_base && addr < std_end)
}

fn agg_clear_creating(base: usize) {
    let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&base) {
        entry.creating = false;
    }
}

fn agg_reset_binding_to_unbound(base: usize) {
    let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&base) {
        if matches!(entry.handler, HandlerState::Binding) {
            entry.handler = HandlerState::Unbound;
        }
    }
}

fn agg_add_ref_by_base(base: usize) -> u32 {
    let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = table.get_mut(&base) {
        add_ref_u32(&mut entry.refs)
    } else {
        0
    }
}

unsafe fn agg_release_by_base(base: usize) -> u32 {
    let removed = {
        let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return 0;
        };
        match release_u32(&mut entry.refs) {
            Some(rem) => return rem,
            None => table.remove(&base),
        }
    };
    if let Some(entry) = removed {
        if let HandlerState::Bound(ref handler) = entry.handler {
            let _ = handler.call_release();
        }
        std_release_owned_by_agg(entry.std_id_base);
        drop(entry);
    }
    0
}

unsafe fn agg_is_implemented(base: usize, iid: Guid) -> Result<*mut c_void, HRESULT> {
    let (ptr, check_std_base) = {
        let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return Err(E_INVALIDARG);
        };
        if iid == IID_IUnknown || iid == IID_IMULTI_QI || iid == IID_IAGGREGATED_IDENTITY {
            add_ref_u32(&mut entry.refs);
            (base as *mut c_void, None)
        } else if iid == IID_ISTD_IDENTITY {
            // Retail 0x33cbb..0x33cd3 returns m_pStdId and calls m_pStdId->AddRef(),
            // which delegates directly to CAggId::AddRef().
            add_ref_u32(&mut entry.refs);
            (
                std_slot_ptr(entry.std_id_base, SLOT_PROXY_MGR),
                Some(entry.std_id_base),
            )
        } else {
            return Err(E_NOINTERFACE);
        }
    };
    if let Some(std_base) = check_std_base {
        let live = LIVE_STD_IDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&std_base);
        if !live {
            agg_release_by_base(base);
            return Err(E_FAIL);
        }
    }
    Ok(ptr)
}

unsafe fn agg_lazy_create_handler(
    base: usize,
    this: *mut c_void,
    clsid: Guid,
    std_id_base: usize,
) -> Result<WatchedUnknown, HRESULT> {
    let Some(scratch) = ProcessView::new(size_of::<StagedCreateBuf>()) else {
        agg_clear_creating(base);
        return Err(E_OUTOFMEMORY);
    };
    let raw = scratch.as_ptr().cast::<StagedCreateBuf>();
    let scratch_base = raw as usize;
    let scratch_len = size_of::<StagedCreateBuf>();
    addr_of_mut!((*raw).clsid).write_unaligned(clsid.to_bytes());
    addr_of_mut!((*raw).iid).write_unaligned(IID_IUnknown.to_bytes());
    addr_of_mut!((*raw).out).write_unaligned(null_mut());

    let hr = ole32::CoCreateInstance(
        addr_of!((*raw).clsid).cast::<u8>(),
        this,
        CLSCTX_INPROC_HANDLER | CLSCTX_NO_CUSTOM_MARSHAL,
        addr_of!((*raw).iid).cast::<u8>(),
        addr_of_mut!((*raw).out),
    );
    let created = if readable_range(scratch_base, scratch_len) {
        addr_of!((*raw).out).read_unaligned()
    } else {
        null_mut()
    };
    drop(scratch);

    let mut created_watch = if hr >= 0
        && !created.is_null()
        && !agg_is_self_or_inner(base, std_id_base, created)
    {
        WatchedUnknown::capture(created).ok()
    } else {
        None
    };

    enum PostCreate {
        UseWinner(WatchedUnknown),
        BindCreated(WatchedUnknown),
        Fail(HRESULT),
    }

    // Clear `creating` and inspect whether a legitimate reentrant or concurrent
    // SetHandler already bound a winner during CoCreateInstance (matching retail
    // CAggId::CreateHandler -> SetHandler + temp Release and CAggId::QueryInterface
    // reloading m_pUnkHandler at 0x33bfc).
    let post = {
        let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = table.get_mut(&base) {
            entry.creating = false;
            if entry.refs <= 1 {
                PostCreate::Fail(E_INVALIDARG)
            } else {
                match &entry.handler {
                    HandlerState::Bound(winner) => PostCreate::UseWinner(winner.clone()),
                    HandlerState::Binding => PostCreate::Fail(E_UNEXPECTED),
                    HandlerState::Unbound => {
                        if hr < 0 {
                            PostCreate::Fail(hr)
                        } else if created.is_null() {
                            PostCreate::Fail(E_NOINTERFACE)
                        } else if let Some(w) = created_watch.take() {
                            entry.handler = HandlerState::Binding;
                            PostCreate::BindCreated(w)
                        } else {
                            PostCreate::Fail(E_FAIL)
                        }
                    }
                }
            }
        } else {
            PostCreate::Fail(E_INVALIDARG)
        }
    };

    match post {
        PostCreate::Fail(err) => {
            if let Some(loser) = created_watch {
                let _ = loser.call_release();
            }
            Err(err)
        }
        PostCreate::UseWinner(winner) => {
            if let Some(loser) = created_watch {
                let _ = loser.call_release();
            }
            let still_live = LIVE_AGG_IDS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&base)
                .is_some_and(|e| e.refs > 1);
            if !still_live {
                return Err(E_INVALIDARG);
            }
            if winner.target(0).is_err() {
                return Err(E_POINTER);
            }
            Ok(winner)
        }
        PostCreate::BindCreated(created_watch) => {
            // Match retail CAggId::CreateHandler -> SetHandler (AddRef) + temp Release.
            let add_res = created_watch.call_add_ref();
            let add_ok = matches!(add_res, Ok(n) if n > 0)
                && created_watch.target(0).is_ok()
                && created_watch.target(2).is_ok();
            if !add_ok {
                agg_reset_binding_to_unbound(base);
                if matches!(add_res, Ok(n) if n > 0) {
                    let _ = created_watch.call_release();
                }
                let _ = created_watch.call_release();
                return Err(
                    if add_res.is_err()
                        || created_watch.target(0).is_err()
                        || created_watch.target(2).is_err()
                    {
                        E_POINTER
                    } else {
                        E_FAIL
                    },
                );
            }

            let still_externally_live = {
                let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
                let Some(entry) = table.get_mut(&base) else {
                    drop(table);
                    let _ = created_watch.call_release();
                    let _ = created_watch.call_release();
                    return Err(E_INVALIDARG);
                };
                entry.handler = HandlerState::Bound(created_watch.clone());
                entry.refs > 1
            };

            // Release temporary creation ref from CoCreateInstance; CAggId owns its bound ref.
            let _ = created_watch.call_release();
            if !still_externally_live {
                return Err(E_INVALIDARG);
            }
            let still_live_after_rel = LIVE_AGG_IDS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&base)
                .is_some_and(|e| e.refs > 1);
            if !still_live_after_rel {
                return Err(E_INVALIDARG);
            }
            if created_watch.target(0).is_err() {
                return Err(E_POINTER);
            }
            Ok(created_watch)
        }
    }
}

unsafe extern "win64" fn agg_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let base = this as usize;
    if base == 0 {
        return E_INVALIDARG;
    }
    {
        let table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    let Ok(out_span) = capture_out_ptr(ppv) else {
        return E_POINTER;
    };
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    match agg_is_implemented(base, iid) {
        Ok(ptr) => {
            if !out_span.publish(None, || ppv.write_unaligned(ptr)) {
                agg_release_by_base(base);
                return E_POINTER;
            }
            return S_OK;
        }
        Err(E_NOINTERFACE) => {}
        Err(hr) => return hr,
    }

    enum QiHandlerPlan {
        Bound(WatchedUnknown),
        Create { clsid: Guid, std_id_base: usize },
    }

    let plan = {
        let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return E_INVALIDARG;
        };
        match &entry.handler {
            HandlerState::Bound(h) => {
                add_ref_u32(&mut entry.refs);
                QiHandlerPlan::Bound(h.clone())
            }
            HandlerState::Binding => {
                return E_UNEXPECTED;
            }
            HandlerState::Unbound => {
                if entry.creating {
                    return E_UNEXPECTED;
                }
                if ole32::thread_state_closing() {
                    return CO_E_NOTINITIALIZED;
                }
                entry.creating = true;
                add_ref_u32(&mut entry.refs);
                QiHandlerPlan::Create {
                    clsid: entry.clsid,
                    std_id_base: entry.std_id_base,
                }
            }
        }
    };

    // Retail 0x15e3e2 -> CAggId::CreateHandler (0x59314) -> CreateHandler (0x59394).
    let handler = match plan {
        QiHandlerPlan::Bound(h) => h,
        QiHandlerPlan::Create { clsid, std_id_base } => {
            let Some(_lazy_guard) = ActiveOpGuard::enter(ActiveOp::AggLazyCreate(base)) else {
                agg_clear_creating(base);
                agg_release_by_base(base);
                return E_UNEXPECTED;
            };
            match agg_lazy_create_handler(base, this, clsid, std_id_base) {
                Ok(h) => h,
                Err(hr) => {
                    agg_release_by_base(base);
                    return hr;
                }
            }
        }
    };

    let Some(_delegate_guard) = ActiveOpGuard::enter(ActiveOp::AggDelegateQi(base)) else {
        agg_release_by_base(base);
        return E_UNEXPECTED;
    };
    let Some(scratch) = ProcessView::new(size_of::<StagedQiBuf>()) else {
        agg_release_by_base(base);
        return E_OUTOFMEMORY;
    };
    let raw = scratch.as_ptr().cast::<StagedQiBuf>();
    let scratch_base = raw as usize;
    let scratch_len = size_of::<StagedQiBuf>();
    addr_of_mut!((*raw).iid).write_unaligned(iid);
    addr_of_mut!((*raw).out).write_unaligned(null_mut());

    let qhr = match handler.call_qi(addr_of!((*raw).iid), addr_of_mut!((*raw).out)) {
        Ok(hr) => hr,
        Err(hr) => {
            drop(scratch);
            agg_release_by_base(base);
            return hr;
        }
    };
    let result_ptr = if readable_range(scratch_base, scratch_len) {
        addr_of!((*raw).out).read_unaligned()
    } else {
        null_mut()
    };
    drop(scratch);

    if qhr >= 0 {
        let published = out_span.publish(None, || ppv.write_unaligned(result_ptr));
        if !published {
            safe_release_fresh(result_ptr);
            agg_release_by_base(base);
            return E_POINTER;
        }
    }
    agg_release_by_base(base);
    qhr
}

unsafe extern "win64" fn agg_add_ref(this: *mut c_void) -> u32 {
    agg_add_ref_by_base(this as usize)
}

unsafe extern "win64" fn agg_release(this: *mut c_void) -> u32 {
    agg_release_by_base(this as usize)
}

enum AggMqiSlotState {
    Prepopulated,
    LocalHit(*mut c_void),
    BadIid,
    HandlerResult(*mut c_void, HRESULT),
}

unsafe fn agg_rollback_local_hits(base: usize, count: usize) {
    for _ in 0..count {
        agg_release_by_base(base);
    }
}

unsafe extern "win64" fn agg_query_multiple_interfaces(
    this: *mut c_void,
    c_mqis: u32,
    p_mqis: *mut u8,
) -> HRESULT {
    let base = this as usize;
    if base == 0 {
        return E_INVALIDARG;
    }
    {
        let table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if !table.contains_key(&base) {
            return E_INVALIDARG;
        }
    }
    let count = c_mqis as usize;
    if count == 0 {
        return S_OK;
    }
    if count > MAX_MULTI_QI {
        return E_INVALIDARG;
    }
    let Some(total_bytes) = count.checked_mul(MULTI_QI_BYTES) else {
        return E_INVALIDARG;
    };
    let Some(mqis_span) = OutputSpan::capture(p_mqis as usize, total_bytes, writable_range) else {
        return E_POINTER;
    };

    // Snapshot raw MULTI_QI fields under the watch lock (pure memory reads only),
    // then validate and read guest GUIDs outside the watch/VM lock.
    let mut raw_slots = vec![(std::ptr::null::<Guid>(), null_mut::<c_void>()); count];
    let snap_ok = mqis_span.publish(None, || {
        for (i, entry) in raw_slots.iter_mut().enumerate() {
            let slot = p_mqis.add(i * MULTI_QI_BYTES);
            let p_iid = slot.cast::<*const Guid>().read_unaligned();
            let existing_itf = slot.add(8).cast::<*mut c_void>().read_unaligned();
            *entry = (p_iid, existing_itf);
        }
    });
    if !snap_ok {
        return E_POINTER;
    }
    let mut inputs = Vec::with_capacity(count);
    for (p_iid, existing_itf) in raw_slots {
        if !existing_itf.is_null() {
            inputs.push(MqiInput::Prepopulated);
            continue;
        }
        match read_guest_guid(p_iid) {
            Ok(iid) => inputs.push(MqiInput::Pending(iid)),
            Err(_) => inputs.push(MqiInput::BadIid),
        }
    }

    if agg_add_ref_by_base(base) == 0 {
        return E_INVALIDARG;
    }

    let mut slots = Vec::with_capacity(count);
    let mut unresolved: Vec<(usize, Guid)> = Vec::new();
    let mut prepopulated_hits = 0usize;
    let mut local_hits = 0usize;

    for (i, input) in inputs.into_iter().enumerate() {
        match input {
            MqiInput::Prepopulated => {
                slots.push(AggMqiSlotState::Prepopulated);
                prepopulated_hits += 1;
            }
            MqiInput::BadIid => {
                slots.push(AggMqiSlotState::BadIid);
            }
            MqiInput::Pending(iid) => match agg_is_implemented(base, iid) {
                Ok(ptr) => {
                    slots.push(AggMqiSlotState::LocalHit(ptr));
                    local_hits += 1;
                }
                Err(E_NOINTERFACE) => {
                    slots.push(AggMqiSlotState::HandlerResult(null_mut(), E_NOINTERFACE));
                    unresolved.push((i, iid));
                }
                Err(hr) => {
                    agg_rollback_local_hits(base, local_hits);
                    agg_release_by_base(base);
                    return hr;
                }
            },
        }
    }

    let mut handler_hits = 0usize;
    let mut handler_acquired: Vec<*mut c_void> = Vec::new();
    let mut mqi_hr: HRESULT = E_NOINTERFACE;

    if !unresolved.is_empty() {
        let handler_state = {
            let table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = table.get(&base) else {
                drop(table);
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_INVALIDARG;
            };
            match &entry.handler {
                HandlerState::Unbound if entry.creating => Err(E_UNEXPECTED),
                HandlerState::Unbound => Ok(None),
                HandlerState::Bound(h) => Ok(Some(h.clone())),
                HandlerState::Binding => Err(E_UNEXPECTED),
            }
        };
        let handler_opt = match handler_state {
            Ok(v) => v,
            Err(hr) => {
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return hr;
            }
        };

        if let Some(handler) = handler_opt {
            let Some(_delegate_guard) = ActiveOpGuard::enter(ActiveOp::AggDelegateMqi(base)) else {
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_UNEXPECTED;
            };

            // Query handler for IMultiQI via private ProcessView scratch.
            let Some(qi_scratch) = ProcessView::new(size_of::<StagedQiBuf>()) else {
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_OUTOFMEMORY;
            };
            let qi_raw = qi_scratch.as_ptr().cast::<StagedQiBuf>();
            let qi_base = qi_raw as usize;
            let qi_len = size_of::<StagedQiBuf>();
            addr_of_mut!((*qi_raw).iid).write_unaligned(IID_IMULTI_QI);
            addr_of_mut!((*qi_raw).out).write_unaligned(null_mut());

            let qhr = match handler.call_qi(addr_of!((*qi_raw).iid), addr_of_mut!((*qi_raw).out)) {
                Ok(hr) => hr,
                Err(hr) => {
                    drop(qi_scratch);
                    agg_rollback_local_hits(base, local_hits);
                    agg_release_by_base(base);
                    return hr;
                }
            };
            let handler_mqi = if readable_range(qi_base, qi_len) {
                addr_of!((*qi_raw).out).read_unaligned()
            } else {
                null_mut()
            };
            drop(qi_scratch);

            if qhr < 0 || handler_mqi.is_null() {
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return if qhr < 0 { qhr } else { E_NOINTERFACE };
            }
            let Ok(mqi_watch) = MethodWatch::capture(handler_mqi, [2, 3]) else {
                safe_release_fresh(handler_mqi);
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_FAIL;
            };

            // Stage unresolved MULTI_QI entries + their GUIDs in a private ProcessView.
            let unres_count = unresolved.len();
            let Some(mqis_bytes) = unres_count.checked_mul(MULTI_QI_BYTES) else {
                if let Ok(rel) = mqi_watch.target(2) {
                    let _ = crate::call_guest8(rel, handler_mqi as u64, 0, 0, 0, 0, 0, 0, 0);
                }
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_OUTOFMEMORY;
            };
            let Some(guids_bytes) = unres_count.checked_mul(size_of::<Guid>()) else {
                if let Ok(rel) = mqi_watch.target(2) {
                    let _ = crate::call_guest8(rel, handler_mqi as u64, 0, 0, 0, 0, 0, 0, 0);
                }
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_OUTOFMEMORY;
            };
            let Some(stage_bytes) = mqis_bytes.checked_add(guids_bytes) else {
                if let Ok(rel) = mqi_watch.target(2) {
                    let _ = crate::call_guest8(rel, handler_mqi as u64, 0, 0, 0, 0, 0, 0, 0);
                }
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_OUTOFMEMORY;
            };
            let Some(stage) = ProcessView::new(stage_bytes) else {
                if let Ok(rel) = mqi_watch.target(2) {
                    let _ = crate::call_guest8(rel, handler_mqi as u64, 0, 0, 0, 0, 0, 0, 0);
                }
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_OUTOFMEMORY;
            };
            let stage_ptr = stage.as_ptr().cast::<u8>();
            let stage_base = stage_ptr as usize;
            let guids_ptr = stage_ptr.add(mqis_bytes).cast::<Guid>();

            for (k, &(_, iid)) in unresolved.iter().enumerate() {
                let g_ptr = guids_ptr.add(k);
                g_ptr.write_unaligned(iid);
                let s_slot = stage_ptr.add(k * MULTI_QI_BYTES);
                s_slot.cast::<*const Guid>().write_unaligned(g_ptr);
                s_slot.add(8).cast::<*mut c_void>().write_unaligned(null_mut());
                s_slot.add(16).cast::<HRESULT>().write_unaligned(E_NOINTERFACE);
            }

            mqi_hr = match mqi_watch.target(3) {
                Ok(target) => crate::call_guest8(
                    target,
                    handler_mqi as u64,
                    unres_count as u64,
                    stage_ptr as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT,
                Err(hr) => hr,
            };
            if let Ok(rel) = mqi_watch.target(2) {
                let _ = crate::call_guest8(rel, handler_mqi as u64, 0, 0, 0, 0, 0, 0, 0);
            }

            if readable_range(stage_base, stage_bytes) {
                for (k, &(orig_idx, _)) in unresolved.iter().enumerate() {
                    let s_slot = stage_ptr.add(k * MULTI_QI_BYTES);
                    let itf = s_slot.add(8).cast::<*mut c_void>().read_unaligned();
                    let hr = s_slot.add(16).cast::<HRESULT>().read_unaligned();
                    if hr >= 0 && !itf.is_null() {
                        slots[orig_idx] = AggMqiSlotState::HandlerResult(itf, hr);
                        handler_acquired.push(itf);
                        handler_hits += 1;
                    } else if hr >= 0 {
                        slots[orig_idx] = AggMqiSlotState::HandlerResult(null_mut(), E_NOINTERFACE);
                    } else {
                        slots[orig_idx] = AggMqiSlotState::HandlerResult(null_mut(), hr);
                    }
                }
            }
            drop(stage);

            let still_live = LIVE_AGG_IDS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&base)
                .is_some_and(|e| e.refs > (1u32.saturating_add(local_hits as u32)));
            if !still_live {
                for itf in handler_acquired {
                    safe_release_fresh(itf);
                }
                agg_rollback_local_hits(base, local_hits);
                agg_release_by_base(base);
                return E_INVALIDARG;
            }
        }
    }

    let published = mqis_span.publish(None, || {
        for (i, state) in slots.iter().enumerate() {
            let slot = p_mqis.add(i * MULTI_QI_BYTES);
            match state {
                AggMqiSlotState::Prepopulated => {}
                AggMqiSlotState::LocalHit(ptr) => {
                    slot.add(8).cast::<*mut c_void>().write_unaligned(*ptr);
                    slot.add(16).cast::<HRESULT>().write_unaligned(S_OK);
                }
                AggMqiSlotState::BadIid => {
                    slot.add(8).cast::<*mut c_void>().write_unaligned(null_mut());
                    slot.add(16).cast::<HRESULT>().write_unaligned(E_POINTER);
                }
                AggMqiSlotState::HandlerResult(ptr, hr) => {
                    slot.add(8).cast::<*mut c_void>().write_unaligned(*ptr);
                    slot.add(16).cast::<HRESULT>().write_unaligned(*hr);
                }
            }
        }
    });
    if !published {
        for itf in handler_acquired {
            safe_release_fresh(itf);
        }
        agg_rollback_local_hits(base, local_hits);
        agg_release_by_base(base);
        return E_POINTER;
    }

    agg_release_by_base(base);
    let total_hits = prepopulated_hits + local_hits + handler_hits;
    if total_hits == count {
        S_OK
    } else if total_hits > 0 {
        S_FALSE
    } else if mqi_hr < 0 && mqi_hr != E_NOINTERFACE {
        mqi_hr
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn agg_set_handler(
    this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    let base = this as usize;
    if base == 0 {
        return E_INVALIDARG;
    }
    let Some(_set_guard) = ActiveOpGuard::enter(ActiveOp::AggSetHandler(base)) else {
        return E_FAIL;
    };
    let Ok(watched) = WatchedUnknown::capture(p_unk) else {
        return E_INVALIDARG;
    };
    {
        let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return E_INVALIDARG;
        };
        if agg_is_self_or_inner(base, entry.std_id_base, p_unk) {
            return E_INVALIDARG;
        }
        if !matches!(entry.handler, HandlerState::Unbound) {
            return E_FAIL;
        }
        entry.handler = HandlerState::Binding;
        add_ref_u32(&mut entry.refs);
    }

    let add_res = watched.call_add_ref();
    let add_ok = matches!(add_res, Ok(n) if n > 0)
        && watched.target(0).is_ok()
        && watched.target(2).is_ok();
    if !add_ok {
        agg_reset_binding_to_unbound(base);
        if matches!(add_res, Ok(n) if n > 0) {
            let _ = watched.call_release();
        }
        agg_release_by_base(base);
        return if add_res.is_err() || watched.target(0).is_err() || watched.target(2).is_err() {
            E_POINTER
        } else {
            E_FAIL
        };
    }

    {
        let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            drop(table);
            let _ = watched.call_release();
            return E_INVALIDARG;
        };
        entry.handler = HandlerState::Bound(watched);
    }
    agg_release_by_base(base);
    S_OK
}

fn agg_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            agg_qi as *const () as usize,
            agg_add_ref as *const () as usize,
            agg_release as *const () as usize,
            agg_query_multiple_interfaces as *const () as usize,
            agg_set_handler as *const () as usize,
        ]
    })
}

// ============================================================================
// Exported combase.dll entry points
// ============================================================================

/// Retail Win10/11 x64 `combase.dll!InternalCreateCAggId`:
/// `HRESULT WINAPI InternalCreateCAggId(REFCLSID rclsid, void **ppAggId)`.
pub unsafe extern "win64" fn InternalCreateCAggId(
    rclsid: *const Guid,
    pp_agg_id: *mut *mut c_void,
) -> HRESULT {
    let Ok(out_span) = capture_out_ptr(pp_agg_id) else {
        return E_POINTER;
    };
    let Ok(clsid) = read_guest_guid(rclsid) else {
        return E_POINTER;
    };
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    {
        let table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_OBJECTS {
            return E_OUTOFMEMORY;
        }
    }

    let Some(shell) = ProcessView::new(size_of::<AggIdShell>()) else {
        return E_OUTOFMEMORY;
    };
    let agg_base = shell.as_ptr() as usize;
    shell
        .as_ptr()
        .cast::<AggIdShell>()
        .write_unaligned(AggIdShell { vtbl: agg_vtbl() });

    let Ok(agg_outer) = WatchedUnknown::capture(agg_base as *mut c_void) else {
        drop(shell);
        return E_OUTOFMEMORY;
    };

    let apt = current_identity_apartment();
    let std_id_base = match create_std_identity_raw(
        Some(agg_outer),
        true,
        STDID_CLIENT | STDID_NOIEC,
        apt,
    ) {
        Ok(base) => base,
        Err(hr) => {
            drop(shell);
            return hr;
        }
    };

    let entry = AggIdEntry {
        refs: 1,
        clsid,
        creating: false,
        handler: HandlerState::Unbound,
        std_id_base,
        _shell: shell,
    };
    {
        let mut table = LIVE_AGG_IDS.lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_OBJECTS || table.try_reserve(1).is_err() {
            drop(table);
            std_release_owned_by_agg(std_id_base);
            drop(entry);
            return E_OUTOFMEMORY;
        }
        table.insert(agg_base, entry);
    }

    if !out_span.publish(None, || pp_agg_id.write_unaligned(agg_base as *mut c_void)) {
        agg_release_by_base(agg_base);
        return E_POINTER;
    }
    S_OK
}

/// Retail Win10/11 x64 `combase.dll!InternalCreateIdentityHandler`:
/// `HRESULT WINAPI InternalCreateIdentityHandler(IUnknown *pUnkOuter, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn InternalCreateIdentityHandler(
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Ok(out_span) = capture_out_ptr(ppv) else {
        return E_POINTER;
    };
    let Ok(iid) = read_guest_guid(riid) else {
        return E_POINTER;
    };
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let outer = if punk_outer.is_null() {
        None
    } else {
        let Ok(watched) = WatchedUnknown::capture(punk_outer) else {
            return E_INVALIDARG;
        };
        // Standard COM aggregation rule: when aggregated, only non-delegating
        // IUnknown / IInternalUnknown can hold the initial inner lifetime ref;
        // requesting a delegating interface would drop the inner refcount to 0
        // during CreateIdentityHandler's release of the creation ref.
        if iid != IID_IUnknown && iid != IID_IINTERNAL_UNKNOWN {
            if iid == IID_IMarshal
                || iid == IID_IMARSHAL2
                || iid == IID_ISTD_IDENTITY
                || iid == IID_IPROXY_MANAGER
            {
                return E_INVALIDARG;
            }
            return E_NOINTERFACE;
        }
        Some(watched)
    };

    let apt = current_identity_apartment();
    let base = match create_std_identity_raw(outer, false, STDID_CLIENT | STDID_HAVEHANDLER, apt) {
        Ok(base) => base,
        Err(hr) => return hr,
    };

    // Match retail CreateIdentityHandler (0x83f27..0x83f61):
    // QI on inner unknown, then release the initial creation ref.
    let hr = std_inner_qi_resolved(base, iid, &out_span, ppv);
    std_inner_release_by_base(base);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::IID_INoMarshal;
    use crate::com::{
        com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw,
        com_release, ComObj, IID_IAgileObject, IID_IClassFactory,
    };
    use crate::heap::HEAP_ZERO_MEMORY;
    use crate::kernel32::memory::{GetProcessHeap, HeapAlloc, HeapFree};
    use crate::types::TRUE;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};

    const COINIT_MULTITHREADED: u32 = 0x0;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const REGCLS_MULTIPLEUSE: u32 = 1;
    const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;

    const IID_TEST_CUSTOM: Guid = guid("47700001-4770-4770-a770-000000000001");
    const IID_TEST_MISSING: Guid = guid("47700002-4770-4770-a770-000000000002");
    const CLSID_TEST_HANDLER: Guid = guid("47700010-4770-4770-a770-000000000010");
    const CLSID_TEST_LAZY: Guid = guid("47700011-4770-4770-a770-000000000011");
    const CLSID_TEST_UNREG: Guid = guid("47700012-4770-4770-a770-000000000012");

    #[repr(C)]
    struct MultiQi {
        p_iid: *const Guid,
        p_itf: *mut c_void,
        hr: HRESULT,
    }
    const _: () = assert!(size_of::<MultiQi>() == MULTI_QI_BYTES);

    struct TestOuterState {
        qi_calls: AtomicU32,
        add_refs: AtomicU32,
        releases: AtomicU32,
    }
    type TestOuterObj = ComObj<TestOuterState>;

    unsafe extern "win64" fn test_outer_qi(
        this: *mut TestOuterObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        TestOuterObj::inner(this).qi_calls.fetch_add(1, Ordering::Relaxed);
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_TEST_CUSTOM {
            test_outer_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn test_outer_add_ref(this: *mut TestOuterObj) -> u32 {
        TestOuterObj::inner(this).add_refs.fetch_add(1, Ordering::Relaxed);
        com_add_ref(this)
    }

    unsafe extern "win64" fn test_outer_release(this: *mut TestOuterObj) -> u32 {
        TestOuterObj::inner(this).releases.fetch_add(1, Ordering::Relaxed);
        com_release(this)
    }

    fn make_test_outer() -> *mut TestOuterObj {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                test_outer_qi as *const () as usize,
                test_outer_add_ref as *const () as usize,
                test_outer_release as *const () as usize,
            ]
        });
        TestOuterObj::new(
            vtbl,
            TestOuterState {
                qi_calls: AtomicU32::new(0),
                add_refs: AtomicU32::new(0),
                releases: AtomicU32::new(0),
            },
        )
    }

    struct TestHandlerState {
        outer: *mut c_void,
        mqi_vtbl: *const usize,
        custom_vtbl: *const usize,
        drops: *const AtomicU32,
    }
    type TestHandlerObj = ComObj<TestHandlerState>;

    unsafe extern "win64" fn th_inner_qi(
        this: *mut TestHandlerObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else if iid == IID_IMULTI_QI {
            com_add_ref(this);
            let p = std::ptr::addr_of_mut!((*this).inner.mqi_vtbl);
            out.write_unaligned(p.cast());
            S_OK
        } else if iid == IID_TEST_CUSTOM {
            let outer = TestHandlerObj::inner(this).outer;
            if !outer.is_null() {
                com_call_add_ref(outer);
            } else {
                com_add_ref(this);
            }
            let p = std::ptr::addr_of_mut!((*this).inner.custom_vtbl);
            out.write_unaligned(p.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn th_inner_release(this: *mut TestHandlerObj) -> u32 {
        let drops = TestHandlerObj::inner(this).drops;
        let rem = com_release(this);
        if rem == 0 && !drops.is_null() {
            (*drops).fetch_add(1, Ordering::Relaxed);
        }
        rem
    }

    unsafe fn th_from_mqi(this: *mut c_void) -> *mut TestHandlerObj {
        this.cast::<u8>()
            .sub(std::mem::offset_of!(TestHandlerObj, inner.mqi_vtbl))
            .cast()
    }

    unsafe fn th_from_custom(this: *mut c_void) -> *mut TestHandlerObj {
        this.cast::<u8>()
            .sub(std::mem::offset_of!(TestHandlerObj, inner.custom_vtbl))
            .cast()
    }

    unsafe extern "win64" fn th_mqi_qi(
        this: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        th_inner_qi(th_from_mqi(this), riid, out)
    }

    unsafe extern "win64" fn th_mqi_add_ref(this: *mut c_void) -> u32 {
        com_add_ref(th_from_mqi(this))
    }

    unsafe extern "win64" fn th_mqi_release(this: *mut c_void) -> u32 {
        th_inner_release(th_from_mqi(this))
    }

    unsafe extern "win64" fn th_mqi_query_multiple(
        this: *mut c_void,
        c_mqis: u32,
        p_mqis: *mut MultiQi,
    ) -> HRESULT {
        let owner = th_from_mqi(this);
        let mut ok = 0u32;
        for i in 0..c_mqis {
            let entry = p_mqis.add(i as usize);
            if !(*entry).p_itf.is_null() {
                ok += 1;
                continue;
            }
            let mut ptr: *mut c_void = null_mut();
            let hr = th_inner_qi(owner, (*entry).p_iid, &mut ptr);
            (*entry).p_itf = ptr;
            (*entry).hr = hr;
            if hr >= 0 {
                ok += 1;
            }
        }
        if ok == c_mqis {
            S_OK
        } else if ok > 0 {
            S_FALSE
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn th_custom_qi(
        this: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let owner = th_from_custom(this);
        let outer = TestHandlerObj::inner(owner).outer;
        if !outer.is_null() {
            com_call_qi(outer, riid, out)
        } else {
            th_inner_qi(owner, riid, out)
        }
    }

    unsafe extern "win64" fn th_custom_add_ref(this: *mut c_void) -> u32 {
        let owner = th_from_custom(this);
        let outer = TestHandlerObj::inner(owner).outer;
        if !outer.is_null() {
            com_call_add_ref(outer)
        } else {
            com_add_ref(owner)
        }
    }

    unsafe extern "win64" fn th_custom_release(this: *mut c_void) -> u32 {
        let owner = th_from_custom(this);
        let outer = TestHandlerObj::inner(owner).outer;
        if !outer.is_null() {
            com_call_release(outer)
        } else {
            th_inner_release(owner)
        }
    }

    fn make_test_handler(outer: *mut c_void, drops: &AtomicU32) -> *mut TestHandlerObj {
        static INNER_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        static MQI_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        static CUSTOM_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let inner = register_vtable_once(&INNER_VTBL, || {
            [
                th_inner_qi as *const () as usize,
                com_add_ref::<TestHandlerState> as *const () as usize,
                th_inner_release as *const () as usize,
            ]
        });
        let mqi = register_vtable_once(&MQI_VTBL, || {
            [
                th_mqi_qi as *const () as usize,
                th_mqi_add_ref as *const () as usize,
                th_mqi_release as *const () as usize,
                th_mqi_query_multiple as *const () as usize,
            ]
        });
        let custom = register_vtable_once(&CUSTOM_VTBL, || {
            [
                th_custom_qi as *const () as usize,
                th_custom_add_ref as *const () as usize,
                th_custom_release as *const () as usize,
            ]
        });
        TestHandlerObj::new(
            inner,
            TestHandlerState {
                outer,
                mqi_vtbl: mqi,
                custom_vtbl: custom,
                drops: drops as *const AtomicU32,
            },
        )
    }

    struct LazyFactoryState {
        creates: *const AtomicU32,
        drops: *const AtomicU32,
    }
    type LazyFactoryObj = ComObj<LazyFactoryState>;

    unsafe extern "win64" fn lf_qi(
        this: *mut LazyFactoryObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IClassFactory {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn lf_create_instance(
        this: *mut LazyFactoryObj,
        outer: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if !outer.is_null() && iid != IID_IUnknown {
            return E_NOINTERFACE;
        }
        let st = LazyFactoryObj::inner(this);
        (*st.creates).fetch_add(1, Ordering::Relaxed);
        let h = make_test_handler(outer, &*st.drops);
        out.write_unaligned(h.cast());
        S_OK
    }

    unsafe extern "win64" fn lf_lock_server(_this: *mut LazyFactoryObj, _lock: BOOL) -> HRESULT {
        S_OK
    }

    fn make_lazy_factory(creates: &AtomicU32, drops: &AtomicU32) -> *mut LazyFactoryObj {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                lf_qi as *const () as usize,
                com_add_ref::<LazyFactoryState> as *const () as usize,
                com_release::<LazyFactoryState> as *const () as usize,
                lf_create_instance as *const () as usize,
                lf_lock_server as *const () as usize,
            ]
        });
        LazyFactoryObj::new(
            vtbl,
            LazyFactoryState {
                creates: creates as *const AtomicU32,
                drops: drops as *const AtomicU32,
            },
        )
    }

    #[test]
    fn internal_create_caggid_identity_set_handler_multiqi_and_lazy_create() {
        unsafe {
            assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // Parameter validation
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_HANDLER, null_mut()), E_POINTER);
            assert_eq!(InternalCreateCAggId(std::ptr::null(), &mut out), E_POINTER);
            assert!(out.is_null());

            // Create CAggId and check canonical identity + inner IStdIdentity
            let mut agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_HANDLER, &mut agg), S_OK);
            assert!(!agg.is_null());

            let mut unk: *mut c_void = null_mut();
            let mut mqi: *mut c_void = null_mut();
            let mut agg_ifc: *mut c_void = null_mut();
            let mut std_id: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(com_call_qi(agg, &IID_IMULTI_QI, &mut mqi), S_OK);
            assert_eq!(com_call_qi(agg, &IID_IAGGREGATED_IDENTITY, &mut agg_ifc), S_OK);
            assert_eq!(com_call_qi(agg, &IID_ISTD_IDENTITY, &mut std_id), S_OK);
            assert_eq!(unk, agg);
            assert_eq!(mqi, agg);
            assert_eq!(agg_ifc, agg);
            assert!(!std_id.is_null());
            assert_ne!(std_id, agg);

            // IStdIdentity delegates QI/AddRef/Release back to CAggId and has 0x801 flags.
            let mut back: *mut c_void = null_mut();
            assert_eq!(com_call_qi(std_id, &IID_IUnknown, &mut back), S_OK);
            assert_eq!(back, agg);
            assert_eq!(std_pm_is_connected(std_id), FALSE);
            assert_eq!(std_pm_get_connection_status(std_id), S_OK);
            assert_eq!(
                std_pm_create_server(std_id, &CLSID_TEST_HANDLER, 1, null_mut()),
                E_NOTIMPL
            );
            assert_eq!(std_pm_lock_connection(std_id, TRUE, FALSE), E_NOTIMPL);
            com_call_release(back);

            // IAggregatedIdentity::SetHandler (slot 4)
            assert_eq!(agg_set_handler(agg, null_mut()), E_INVALIDARG);
            let drops1 = AtomicU32::new(0);
            let drops2 = AtomicU32::new(0);
            let h1 = make_test_handler(agg, &drops1);
            let h2 = make_test_handler(agg, &drops2);
            assert_eq!(agg_set_handler(agg, h1.cast()), S_OK);
            assert_eq!(agg_set_handler(agg, h2.cast()), E_FAIL);
            // Release caller's refs; h1 stays alive owned by CAggId, h2 drops now.
            assert_eq!(com_call_release(h1.cast()), 1);
            assert_eq!(com_call_release(h2.cast()), 0);
            assert_eq!(drops1.load(Ordering::Relaxed), 0);
            assert_eq!(drops2.load(Ordering::Relaxed), 1);

            // Delegated custom interface preserves controlling CAggId identity.
            let mut custom: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg, &IID_TEST_CUSTOM, &mut custom), S_OK);
            assert!(!custom.is_null());
            let mut custom_unk: *mut c_void = null_mut();
            assert_eq!(com_call_qi(custom, &IID_IUnknown, &mut custom_unk), S_OK);
            assert_eq!(custom_unk, agg);
            com_call_release(custom_unk);
            com_call_release(custom);

            // IMultiQI: mixed local + delegated + missing
            let mut mqis = [
                MultiQi { p_iid: &IID_IAGGREGATED_IDENTITY, p_itf: null_mut(), hr: E_FAIL },
                MultiQi { p_iid: &IID_TEST_CUSTOM, p_itf: null_mut(), hr: E_FAIL },
                MultiQi { p_iid: &IID_TEST_MISSING, p_itf: null_mut(), hr: E_FAIL },
            ];
            assert_eq!(
                agg_query_multiple_interfaces(agg, 3, mqis.as_mut_ptr().cast()),
                S_FALSE
            );
            assert_eq!(mqis[0].hr, S_OK);
            assert_eq!(mqis[0].p_itf, agg);
            assert_eq!(mqis[1].hr, S_OK);
            assert!(!mqis[1].p_itf.is_null());
            assert_eq!(mqis[2].hr, E_NOINTERFACE);
            assert!(mqis[2].p_itf.is_null());
            com_call_release(mqis[0].p_itf);
            com_call_release(mqis[1].p_itf);

            // Release all refs to CAggId and confirm handler is destroyed.
            com_call_release(std_id);
            com_call_release(agg_ifc);
            com_call_release(mqi);
            com_call_release(unk);
            assert_eq!(com_call_release(agg), 0);
            assert_eq!(drops1.load(Ordering::Relaxed), 1);

            // Lazy CreateHandler via CoRegisterClassObject(CLSCTX_INPROC_HANDLER)
            let creates = AtomicU32::new(0);
            let lazy_drops = AtomicU32::new(0);
            let factory = make_lazy_factory(&creates, &lazy_drops);
            let mut cookie = 0u32;
            let clsid_bytes = CLSID_TEST_LAZY.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    factory.cast(),
                    CLSCTX_INPROC_HANDLER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );
            let mut lazy_agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_LAZY, &mut lazy_agg), S_OK);
            assert_eq!(creates.load(Ordering::Relaxed), 0);
            let mut lazy_custom: *mut c_void = null_mut();
            assert_eq!(com_call_qi(lazy_agg, &IID_TEST_CUSTOM, &mut lazy_custom), S_OK);
            assert_eq!(creates.load(Ordering::Relaxed), 1);
            assert!(!lazy_custom.is_null());
            // Second QI reuses the bound handler without re-creating.
            let mut lazy_custom2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(lazy_agg, &IID_TEST_CUSTOM, &mut lazy_custom2), S_OK);
            assert_eq!(creates.load(Ordering::Relaxed), 1);
            com_call_release(lazy_custom2);
            com_call_release(lazy_custom);
            assert_eq!(com_call_release(lazy_agg), 0);
            assert_eq!(lazy_drops.load(Ordering::Relaxed), 1);
            assert_eq!(ole32::CoRevokeClassObject(cookie), S_OK);
            com_call_release(factory.cast());

            // Unregistered CLSID fails lazy CreateHandler with REGDB_E_CLASSNOTREG.
            let mut unreg_agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_UNREG, &mut unreg_agg), S_OK);
            let mut missing: *mut c_void = null_mut();
            assert_eq!(com_call_qi(unreg_agg, &IID_TEST_CUSTOM, &mut missing), REGDB_E_CLASSNOTREG);
            assert!(missing.is_null());
            assert_eq!(com_call_release(unreg_agg), 0);

            ole32::CoUninitialize();
        }
    }

    #[test]
    fn internal_create_identity_handler_standalone_aggregated_marshal_and_apartment() {
        unsafe {
            assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // Standalone creation + full interface matrix
            let mut unk: *mut c_void = null_mut();
            assert_eq!(InternalCreateIdentityHandler(null_mut(), &IID_IUnknown, &mut unk), S_OK);
            assert!(!unk.is_null());

            let mut marshal: *mut c_void = null_mut();
            let mut marshal2: *mut c_void = null_mut();
            let mut std_id: *mut c_void = null_mut();
            let mut pm: *mut c_void = null_mut();
            let mut mqi: *mut c_void = null_mut();
            let mut cs: *mut c_void = null_mut();
            let mut rpc_opt: *mut c_void = null_mut();
            let mut cf: *mut c_void = null_mut();
            let mut fg: *mut c_void = null_mut();
            let mut psi: *mut c_void = null_mut();

            assert_eq!(com_call_qi(unk, &IID_IMarshal, &mut marshal), S_OK);
            assert_eq!(com_call_qi(unk, &IID_IMARSHAL2, &mut marshal2), S_OK);
            assert_eq!(marshal, marshal2);
            assert_eq!(com_call_qi(unk, &IID_ISTD_IDENTITY, &mut std_id), S_OK);
            assert_eq!(com_call_qi(unk, &IID_IPROXY_MANAGER, &mut pm), S_OK);
            assert_eq!(std_id, pm);
            assert_eq!(com_call_qi(unk, &IID_IMULTI_QI, &mut mqi), S_OK);
            assert_eq!(mqi, unk);
            assert_eq!(com_call_qi(unk, &IID_ICLIENT_SECURITY, &mut cs), S_OK);
            assert_eq!(com_call_qi(unk, &IID_IRPC_OPTIONS, &mut rpc_opt), S_OK);
            assert_eq!(com_call_qi(unk, &IID_ICALL_FACTORY, &mut cf), S_OK);
            assert_eq!(com_call_qi(unk, &IID_IFOREGROUND_TRANSFER, &mut fg), S_OK);
            assert_eq!(com_call_qi(unk, &IID_IPROXY_SERVER_IDENTITY, &mut psi), S_OK);

            // Standalone rejects IInternalUnknown, IAgileObject, INoMarshal, IAggregatedIdentity
            let mut no_ifc: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_qi(unk, &IID_IINTERNAL_UNKNOWN, &mut no_ifc), E_NOINTERFACE);
            assert!(no_ifc.is_null());
            assert_eq!(com_call_qi(unk, &IID_IAgileObject, &mut no_ifc), E_NOINTERFACE);
            assert_eq!(com_call_qi(unk, &IID_INoMarshal, &mut no_ifc), E_NOINTERFACE);
            assert_eq!(com_call_qi(unk, &IID_IAGGREGATED_IDENTITY, &mut no_ifc), E_NOINTERFACE);

            // IProxyManager behavior (0x401)
            assert_eq!(std_pm_is_connected(pm), FALSE);
            assert_eq!(std_pm_get_connection_status(pm), S_OK);
            assert_eq!(std_pm_create_server(pm, &CLSID_TEST_HANDLER, 1, null_mut()), CO_E_NOT_SUPPORTED);
            assert_eq!(std_pm_lock_connection(pm, TRUE, FALSE), S_OK);
            assert_eq!(std_pm_lock_connection(pm, FALSE, FALSE), CO_E_OBJNOTCONNECTED);

            // IMarshal local OBJREF unmarshal + release
            let mut unmarshal_clsid = Guid::ZERO;
            assert_eq!(
                std_marshal_get_unmarshal_class(
                    marshal,
                    &IID_IUnknown,
                    unk,
                    MSHCTX_INPROC,
                    null_mut(),
                    0,
                    &mut unmarshal_clsid,
                ),
                S_OK
            );
            assert_eq!(unmarshal_clsid, CLSID_STD_MARSHAL);
            let mut sz = 0u32;
            assert_eq!(
                std_marshal_get_size_max(marshal, &IID_IUnknown, unk, MSHCTX_INPROC, null_mut(), 0, &mut sz),
                S_OK
            );
            assert_eq!(sz, STD_OBJREF_SIZE);

            let target = make_test_outer();
            let mut stm: *mut c_void = null_mut();
            assert_eq!(ole32::CreateStreamOnHGlobal(null_mut(), TRUE, &mut stm), S_OK);
            assert_eq!(
                interface::CoMarshalInterface(stm, &IID_IUnknown, target.cast(), MSHCTX_INPROC, null_mut(), 0),
                S_OK
            );
            // Seek stream to 0 (IStream::Seek is slot 5: dlibMove=0, dwOrigin=0, plibNewPosition=NULL)
            assert_eq!(com_call_slot_raw(stm, 5, &[0, 0, 0]), Some(0));
            let mut unmarshaled: *mut c_void = null_mut();
            assert_eq!(std_marshal_unmarshal_interface(marshal, stm, &IID_IUnknown, &mut unmarshaled), S_OK);
            assert_eq!(unmarshaled, target.cast());
            assert_eq!(com_call_release(unmarshaled), 1);
            com_call_release(stm);
            assert_eq!(
                std_marshal_interface(marshal, 1usize as *mut c_void, &IID_IUnknown, unk, MSHCTX_INPROC, null_mut(), 0),
                CO_E_OBJNOTCONNECTED
            );

            // IMarshal::ReleaseMarshalData releases a marshaled local stream cleanly.
            let mut stm2: *mut c_void = null_mut();
            assert_eq!(ole32::CreateStreamOnHGlobal(null_mut(), TRUE, &mut stm2), S_OK);
            assert_eq!(
                interface::CoMarshalInterface(stm2, &IID_IUnknown, target.cast(), MSHCTX_INPROC, null_mut(), 0),
                S_OK
            );
            assert_eq!(com_call_slot_raw(stm2, 5, &[0, 0, 0]), Some(0));
            assert_eq!(std_marshal_release_data(marshal, stm2), S_OK);
            com_call_release(stm2);
            assert_eq!(com_call_release(target.cast()), 0);
            assert_eq!(std_marshal_disconnect_object(marshal, 0), S_OK);

            // IMultiQI standalone: all-supported, partial, all-missing
            let mut smqis = [
                MultiQi { p_iid: &IID_IMarshal, p_itf: null_mut(), hr: E_FAIL },
                MultiQi { p_iid: &IID_IPROXY_MANAGER, p_itf: null_mut(), hr: E_FAIL },
                MultiQi { p_iid: &IID_TEST_MISSING, p_itf: null_mut(), hr: E_FAIL },
            ];
            assert_eq!(std_query_multiple_interfaces(mqi, 3, smqis.as_mut_ptr().cast()), S_FALSE);
            assert_eq!(smqis[0].hr, S_OK);
            assert_eq!(smqis[0].p_itf, marshal);
            assert_eq!(smqis[1].hr, S_OK);
            assert_eq!(smqis[1].p_itf, pm);
            assert_eq!(smqis[2].hr, E_NOINTERFACE);
            assert!(smqis[2].p_itf.is_null());
            com_call_release(smqis[0].p_itf);
            com_call_release(smqis[1].p_itf);

            // Disconnected sub-interfaces & ProcessView HeapFree hardening
            assert_eq!(HeapFree(GetProcessHeap(), 0, unk), FALSE);
            assert_eq!(HeapFree(GetProcessHeap(), 0, pm), FALSE);
            std_pm_disconnect(pm);
            assert_eq!(std_pm_is_connected(pm), FALSE);
            let mut pid = 99u32;
            assert_eq!(std_psi_get_server_pid(psi, &mut pid), CO_E_OBJNOTCONNECTED);
            assert_eq!(pid, 0);
            let mut h_proc: *mut c_void = 1usize as *mut c_void;
            assert_eq!(std_psi_get_server_handle(psi, 0x1000, FALSE, &mut h_proc), CO_E_OBJNOTCONNECTED);
            assert!(h_proc.is_null());
            assert_eq!(std_fg_allow_transfer(fg, null_mut()), CO_E_OBJNOTCONNECTED);
            assert_eq!(std_rpc_opt_set(rpc_opt, unk, 99, 0), E_INVALIDARG);
            assert_eq!(std_rpc_opt_set(rpc_opt, unk, 1, 0), E_NOINTERFACE);
            let mut opt_val = 0usize;
            assert_eq!(std_rpc_opt_query(rpc_opt, unk, 99, &mut opt_val), E_INVALIDARG);
            assert_eq!(std_rpc_opt_query(rpc_opt, unk, 2, &mut opt_val), E_NOINTERFACE);
            let mut authn = 0u32;
            assert_eq!(
                std_cs_query_blanket(cs, unk, &mut authn, null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut()),
                E_NOINTERFACE
            );
            assert_eq!(authn, 10);
            let mut copied: *mut c_void = 1usize as *mut c_void;
            assert_eq!(std_cs_copy_proxy(cs, unk, &mut copied), E_NOINTERFACE);
            assert!(copied.is_null());
            let mut call_obj: *mut c_void = 1usize as *mut c_void;
            assert_eq!(std_cf_create_call(cf, &IID_TEST_CUSTOM, unk, &IID_TEST_CUSTOM, &mut call_obj), E_INVALIDARG);
            assert!(call_obj.is_null());
            assert_eq!(std_cf_create_call(cf, &IID_TEST_CUSTOM, null_mut(), &IID_IUnknown, &mut call_obj), E_NOINTERFACE);

            // Cross-thread STA apartment affinity check (RPC_E_WRONG_THREAD)
            let unk_addr = unk as usize;
            let pm_addr = pm as usize;
            let wrong_thread_res = std::thread::spawn(move || {
                assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                let mut p: *mut c_void = null_mut();
                let hr_qi = com_call_qi(unk_addr as *mut c_void, &IID_IUnknown, &mut p);
                let hr_lock = std_pm_lock_connection(pm_addr as *mut c_void, TRUE, FALSE);
                ole32::CoUninitialize();
                (hr_qi, hr_lock)
            })
            .join()
            .unwrap();
            assert_eq!(wrong_thread_res, (RPC_E_WRONG_THREAD, RPC_E_WRONG_THREAD));

            // Release all standalone refs
            for p in [psi, fg, cf, rpc_opt, cs, mqi, pm, std_id, marshal2, marshal] {
                com_call_release(p);
            }
            assert_eq!(com_call_release(unk), 0);

            // Aggregated creation + IInternalUnknown::QueryInternalInterface
            let outer = make_test_outer();
            let mut inner: *mut c_void = null_mut();
            assert_eq!(
                InternalCreateIdentityHandler(outer.cast(), &IID_IMarshal, &mut inner),
                E_INVALIDARG
            );
            assert_eq!(
                InternalCreateIdentityHandler(outer.cast(), &IID_IUnknown, &mut inner),
                S_OK
            );
            // Aggregated CInternalUnk::QI rejects IMultiQI/IRpcOptions, accepts IInternalUnknown & IMarshal
            let mut tmp: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IMULTI_QI, &mut tmp), E_NOINTERFACE);
            assert_eq!(com_call_qi(inner, &IID_IRPC_OPTIONS, &mut tmp), E_NOINTERFACE);

            let mut iiu: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IINTERNAL_UNKNOWN, &mut iiu), S_OK);
            let mut agg_pm: *mut c_void = null_mut();
            let outer_adds_before = TestOuterObj::inner(outer).add_refs.load(Ordering::Relaxed);
            assert_eq!(std_query_internal_interface(iiu, &IID_IPROXY_MANAGER, &mut agg_pm), S_OK);
            assert!(TestOuterObj::inner(outer).add_refs.load(Ordering::Relaxed) > outer_adds_before);

            // Outer-delegated QI on agg_pm invokes TestOuter::QueryInterface
            let mut cust: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg_pm, &IID_TEST_CUSTOM, &mut cust), S_OK);
            assert_eq!(cust, outer.cast());
            assert!(TestOuterObj::inner(outer).qi_calls.load(Ordering::Relaxed) >= 1);
            let outer_rels_before = TestOuterObj::inner(outer).releases.load(Ordering::Relaxed);
            com_call_release(cust);
            com_call_release(agg_pm);
            assert!(TestOuterObj::inner(outer).releases.load(Ordering::Relaxed) >= outer_rels_before + 2);
            com_call_release(iiu);
            assert_eq!(com_call_release(inner), 0);
            assert_eq!(com_call_release(outer.cast()), 0);

            // MTA cross-thread sharing succeeds
            let mta_res = std::thread::spawn(|| {
                assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
                let mut mta_unk: *mut c_void = null_mut();
                assert_eq!(
                    InternalCreateIdentityHandler(null_mut(), &IID_IUnknown, &mut mta_unk),
                    S_OK
                );
                let addr = mta_unk as usize;
                let worker_ok = std::thread::spawn(move || {
                    assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
                    let mut mta_pm: *mut c_void = null_mut();
                    let hr1 = com_call_qi(addr as *mut c_void, &IID_IPROXY_MANAGER, &mut mta_pm);
                    let hr2 = std_pm_lock_connection(mta_pm, TRUE, FALSE);
                    com_call_release(mta_pm);
                    ole32::CoUninitialize();
                    (hr1, hr2)
                })
                .join()
                .unwrap();
                assert_eq!(com_call_release(mta_unk), 0);
                ole32::CoUninitialize();
                worker_ok
            })
            .join()
            .unwrap();
            assert_eq!(mta_res, (S_OK, S_OK));

            ole32::CoUninitialize();
        }
    }

    const CLSID_TEST_REENTRY_LAZY: Guid = guid("47700013-4770-4770-a770-000000000013");
    const CLSID_TEST_REENTRY_LAZY_ROLLBACK: Guid = guid("47700014-4770-4770-a770-000000000014");
    const CLSID_TEST_REENTRY_LAZY_REVOKE: Guid = guid("47700015-4770-4770-a770-000000000015");
    const CLSID_TEST_REENTRY_LAZY_OUTPUT: Guid = guid("47700016-4770-4770-a770-000000000016");

    #[repr(C)]
    struct HeapComObj {
        vtbl: *const usize,
        refs: AtomicU32,
        alt_hits: AtomicU32,
    }

    unsafe extern "win64" fn hc_qi(
        this: *mut HeapComObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_TEST_CUSTOM {
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn hc_add_ref(this: *mut HeapComObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn hc_release(this: *mut HeapComObj) -> u32 {
        let prev = (*this).refs.load(Ordering::Relaxed);
        if prev > 0 {
            (*this).refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1)
        } else {
            0
        }
    }

    unsafe extern "win64" fn alt_qi(
        this: *mut HeapComObj,
        _riid: *const Guid,
        _out: *mut *mut c_void,
    ) -> HRESULT {
        (*this).alt_hits.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn alt_add_ref(this: *mut HeapComObj) -> u32 {
        (*this).alt_hits.fetch_add(1, Ordering::Relaxed);
        2
    }

    unsafe extern "win64" fn alt_release(this: *mut HeapComObj) -> u32 {
        (*this).alt_hits.fetch_add(1, Ordering::Relaxed);
        1
    }

    #[test]
    fn stale_handler_and_outer_method_watch_rejected() {
        static HC_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        static ALT_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let hc_vtbl = register_vtable_once(&HC_VTBL, || {
            [
                hc_qi as *const () as usize,
                hc_add_ref as *const () as usize,
                hc_release as *const () as usize,
            ]
        });
        let alt_vtbl = register_vtable_once(&ALT_VTBL, || {
            [
                alt_qi as *const () as usize,
                alt_add_ref as *const () as usize,
                alt_release as *const () as usize,
            ]
        });

        unsafe {
            assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let heap = GetProcessHeap();

            // 1. CAggId handler: vtable tamper and HeapFree rejected via MethodWatch.
            let hh = HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<HeapComObj>()).cast::<HeapComObj>();
            assert!(!hh.is_null());
            addr_of_mut!((*hh).vtbl).write_unaligned(hc_vtbl);
            (*hh).refs.store(1, Ordering::Relaxed);

            let mut agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_HANDLER, &mut agg), S_OK);
            assert_eq!(agg_set_handler(agg, hh.cast()), S_OK);

            let mut p: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg, &IID_TEST_CUSTOM, &mut p), S_OK);
            assert_eq!(p, hh.cast());
            com_call_release(p);

            // Tamper vtable pointer -> MethodWatch rejects without invoking alt_qi.
            addr_of_mut!((*hh).vtbl).write_unaligned(alt_vtbl);
            p = 1usize as *mut c_void;
            assert_eq!(com_call_qi(agg, &IID_TEST_CUSTOM, &mut p), E_POINTER);
            assert!(p.is_null());
            assert_eq!((*hh).alt_hits.load(Ordering::Relaxed), 0);

            // Restore then HeapFree -> OutputWatch retires, QI & final Release do not dereference freed memory.
            addr_of_mut!((*hh).vtbl).write_unaligned(hc_vtbl);
            assert_eq!(HeapFree(heap, 0, hh.cast()), TRUE);
            assert_eq!(com_call_qi(agg, &IID_TEST_CUSTOM, &mut p), E_POINTER);
            assert!(p.is_null());
            assert_eq!(com_call_release(agg), 0);

            // 2. CStdIdentity outer: vtable tamper and HeapFree rejected via MethodWatch.
            let ho = HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<HeapComObj>()).cast::<HeapComObj>();
            assert!(!ho.is_null());
            addr_of_mut!((*ho).vtbl).write_unaligned(hc_vtbl);
            (*ho).refs.store(1, Ordering::Relaxed);

            let mut inner: *mut c_void = null_mut();
            assert_eq!(InternalCreateIdentityHandler(ho.cast(), &IID_IUnknown, &mut inner), S_OK);
            let mut agg_m: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IMarshal, &mut agg_m), S_OK);

            // Tamper outer vtable -> delegating QI/AddRef/Release & inner QI(IProxyManager) reject cleanly.
            addr_of_mut!((*ho).vtbl).write_unaligned(alt_vtbl);
            assert_eq!(com_call_qi(agg_m, &IID_TEST_CUSTOM, &mut p), E_POINTER);
            assert_eq!(com_call_add_ref(agg_m), 0);
            assert_eq!(com_call_release(agg_m), 0);
            assert_eq!(com_call_qi(inner, &IID_IPROXY_MANAGER, &mut p), E_POINTER);
            assert_eq!((*ho).alt_hits.load(Ordering::Relaxed), 0);

            // Restore then HeapFree -> MethodWatch rejects stale outer cleanly.
            addr_of_mut!((*ho).vtbl).write_unaligned(hc_vtbl);
            assert_eq!(HeapFree(heap, 0, ho.cast()), TRUE);
            assert_eq!(com_call_qi(agg_m, &IID_TEST_CUSTOM, &mut p), E_POINTER);
            assert_eq!(com_call_qi(inner, &IID_IPROXY_MANAGER, &mut p), E_POINTER);
            assert_eq!(com_call_release(inner), 0);

            ole32::CoUninitialize();
        }
    }

    struct ReentryHandlerState {
        agg: AtomicUsize,
        rogue: AtomicUsize,
        did_add_reenter: AtomicBool,
        reenter_set_hr: AtomicI32,
        reenter_qi_custom_hr: AtomicI32,
        reenter_qi_unk_hr: AtomicI32,
        reenter_mqi_hr: AtomicI32,
        cycle_qi: AtomicBool,
        cycle_qi_hr: AtomicI32,
    }
    type ReentryHandlerObj = ComObj<ReentryHandlerState>;

    unsafe extern "win64" fn rh_qi(
        this: *mut ReentryHandlerObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        let st = ReentryHandlerObj::inner(this);
        if iid == IID_TEST_CUSTOM && st.cycle_qi.load(Ordering::Relaxed) {
            let agg = st.agg.load(Ordering::Relaxed) as *mut c_void;
            let mut nested: *mut c_void = null_mut();
            let hr = com_call_qi(agg, &IID_TEST_CUSTOM, &mut nested);
            st.cycle_qi_hr.store(hr, Ordering::Relaxed);
            return E_NOINTERFACE;
        }
        if iid == IID_IUnknown {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn rh_add_ref(this: *mut ReentryHandlerObj) -> u32 {
        let st = ReentryHandlerObj::inner(this);
        if !st.did_add_reenter.swap(true, Ordering::SeqCst) {
            let agg = st.agg.load(Ordering::Relaxed) as *mut c_void;
            let rogue = st.rogue.load(Ordering::Relaxed) as *mut c_void;
            st.reenter_set_hr
                .store(agg_set_handler(agg, rogue), Ordering::Relaxed);
            let mut tmp: *mut c_void = null_mut();
            st.reenter_qi_custom_hr
                .store(com_call_qi(agg, &IID_TEST_CUSTOM, &mut tmp), Ordering::Relaxed);
            let mut u: *mut c_void = null_mut();
            let hr_u = com_call_qi(agg, &IID_IUnknown, &mut u);
            st.reenter_qi_unk_hr.store(hr_u, Ordering::Relaxed);
            if hr_u == S_OK && !u.is_null() {
                com_call_release(u);
            }
            let mut mqi = MultiQi {
                p_iid: &IID_TEST_CUSTOM,
                p_itf: null_mut(),
                hr: E_FAIL,
            };
            st.reenter_mqi_hr.store(
                agg_query_multiple_interfaces(agg, 1, (&mut mqi as *mut MultiQi).cast()),
                Ordering::Relaxed,
            );
        }
        com_add_ref(this)
    }

    unsafe extern "win64" fn zero_add_ref_qi(
        _this: *mut ComObj<()>,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let _ = clear_guest_ptr(out);
        E_NOINTERFACE
    }

    unsafe extern "win64" fn zero_add_ref(_this: *mut ComObj<()>) -> u32 {
        0
    }

    fn make_zero_addref_handler() -> *mut ComObj<()> {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTBL, || {
            [
                zero_add_ref_qi as *const () as usize,
                zero_add_ref as *const () as usize,
                com_release::<()> as *const () as usize,
            ]
        });
        ComObj::new(vtbl, ())
    }

    struct ReentryLazyFactoryState {
        creates: *const AtomicU32,
        drops: *const AtomicU32,
        fail_handler: AtomicUsize,
        winner: AtomicUsize,
        second_loser: AtomicUsize,
        tamper_winner_vtbl: AtomicUsize,
        free_ppv: AtomicUsize,
        reenter_qi_hr: AtomicI32,
        reenter_fail_set_hr: AtomicI32,
        reenter_qi_after_fail_hr: AtomicI32,
        reenter_set_hr: AtomicI32,
        reenter_second_set_hr: AtomicI32,
        reenter_unk_hr: AtomicI32,
    }
    type ReentryLazyFactoryObj = ComObj<ReentryLazyFactoryState>;

    unsafe extern "win64" fn rlf_qi(
        this: *mut ReentryLazyFactoryObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IClassFactory {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn rlf_create_instance(
        this: *mut ReentryLazyFactoryObj,
        outer: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if !outer.is_null() && iid != IID_IUnknown {
            return E_NOINTERFACE;
        }
        let st = ReentryLazyFactoryObj::inner(this);
        (*st.creates).fetch_add(1, Ordering::Relaxed);
        let mut p: *mut c_void = null_mut();
        st.reenter_qi_hr
            .store(com_call_qi(outer, &IID_TEST_CUSTOM, &mut p), Ordering::Relaxed);

        let fail_h = st.fail_handler.load(Ordering::Relaxed) as *mut c_void;
        if !fail_h.is_null() {
            st.reenter_fail_set_hr
                .store(agg_set_handler(outer, fail_h), Ordering::Relaxed);
            let mut p2: *mut c_void = null_mut();
            st.reenter_qi_after_fail_hr
                .store(com_call_qi(outer, &IID_TEST_CUSTOM, &mut p2), Ordering::Relaxed);
        }

        let winner = st.winner.load(Ordering::Relaxed) as *mut c_void;
        if !winner.is_null() {
            st.reenter_set_hr
                .store(agg_set_handler(outer, winner), Ordering::Relaxed);
            let tamper = st.tamper_winner_vtbl.load(Ordering::Relaxed) as *const usize;
            if !tamper.is_null() {
                let hh = winner.cast::<HeapComObj>();
                addr_of_mut!((*hh).vtbl).write_unaligned(tamper);
            }
        }

        let second = st.second_loser.load(Ordering::Relaxed) as *mut c_void;
        if !second.is_null() {
            st.reenter_second_set_hr
                .store(agg_set_handler(outer, second), Ordering::Relaxed);
        }

        let ppv_to_free = st.free_ppv.swap(0, Ordering::SeqCst);
        if ppv_to_free != 0 {
            let _ = HeapFree(GetProcessHeap(), 0, ppv_to_free as *mut c_void);
        }

        let mut u: *mut c_void = null_mut();
        let uhr = com_call_qi(outer, &IID_IUnknown, &mut u);
        st.reenter_unk_hr.store(uhr, Ordering::Relaxed);
        if uhr == S_OK && !u.is_null() {
            com_call_release(u);
        }
        let h = make_test_handler(outer, &*st.drops);
        out.write_unaligned(h.cast());
        S_OK
    }

    unsafe extern "win64" fn rlf_lock_server(
        _this: *mut ReentryLazyFactoryObj,
        _lock: BOOL,
    ) -> HRESULT {
        S_OK
    }

    struct CycleOuterState {
        deleg_iface: AtomicUsize,
        cycle_hr: AtomicI32,
    }
    type CycleOuterObj = ComObj<CycleOuterState>;

    unsafe extern "win64" fn co_qi(
        this: *mut CycleOuterObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_TEST_CUSTOM {
            let st = CycleOuterObj::inner(this);
            let iface = st.deleg_iface.load(Ordering::Relaxed) as *mut c_void;
            let mut nested: *mut c_void = null_mut();
            st.cycle_hr
                .store(com_call_qi(iface, &IID_TEST_CUSTOM, &mut nested), Ordering::Relaxed);
            return E_NOINTERFACE;
        }
        if iid == IID_IUnknown {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            return S_OK;
        }
        E_NOINTERFACE
    }

    #[test]
    fn reentry_during_set_handler_lazy_activation_and_delegation_cycles_blocked() {
        static RH_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        static RLF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        static CO_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        let rh_vtbl = register_vtable_once(&RH_VTBL, || {
            [
                rh_qi as *const () as usize,
                rh_add_ref as *const () as usize,
                com_release::<ReentryHandlerState> as *const () as usize,
            ]
        });
        let rlf_vtbl = register_vtable_once(&RLF_VTBL, || {
            [
                rlf_qi as *const () as usize,
                com_add_ref::<ReentryLazyFactoryState> as *const () as usize,
                com_release::<ReentryLazyFactoryState> as *const () as usize,
                rlf_create_instance as *const () as usize,
                rlf_lock_server as *const () as usize,
            ]
        });
        let co_vtbl = register_vtable_once(&CO_VTBL, || {
            [
                co_qi as *const () as usize,
                com_add_ref::<CycleOuterState> as *const () as usize,
                com_release::<CycleOuterState> as *const () as usize,
            ]
        });

        unsafe {
            assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // 1. Direct self-cycle + SetHandler AddRef reentry + handler->QI cycle
            let mut agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_HANDLER, &mut agg), S_OK);
            let mut std_id: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg, &IID_ISTD_IDENTITY, &mut std_id), S_OK);
            assert_eq!(agg_set_handler(agg, agg), E_INVALIDARG);
            assert_eq!(agg_set_handler(agg, std_id), E_INVALIDARG);
            com_call_release(std_id);

            let rogue_drops = AtomicU32::new(0);
            let rogue = make_test_handler(agg, &rogue_drops);
            let rh = ReentryHandlerObj::new(
                rh_vtbl,
                ReentryHandlerState {
                    agg: AtomicUsize::new(agg as usize),
                    rogue: AtomicUsize::new(rogue as usize),
                    did_add_reenter: AtomicBool::new(false),
                    reenter_set_hr: AtomicI32::new(S_OK),
                    reenter_qi_custom_hr: AtomicI32::new(S_OK),
                    reenter_qi_unk_hr: AtomicI32::new(E_FAIL),
                    reenter_mqi_hr: AtomicI32::new(S_OK),
                    cycle_qi: AtomicBool::new(true),
                    cycle_qi_hr: AtomicI32::new(S_OK),
                },
            );
            assert_eq!(agg_set_handler(agg, rh.cast()), S_OK);
            assert_eq!(ReentryHandlerObj::inner(rh).reenter_set_hr.load(Ordering::Relaxed), E_FAIL);
            assert_eq!(
                ReentryHandlerObj::inner(rh)
                    .reenter_qi_custom_hr
                    .load(Ordering::Relaxed),
                E_UNEXPECTED
            );
            assert_eq!(
                ReentryHandlerObj::inner(rh)
                    .reenter_qi_unk_hr
                    .load(Ordering::Relaxed),
                S_OK
            );
            assert_eq!(
                ReentryHandlerObj::inner(rh)
                    .reenter_mqi_hr
                    .load(Ordering::Relaxed),
                E_UNEXPECTED
            );
            // Rogue was never bound/AddRef'd by CAggId.
            assert_eq!(com_call_release(rogue.cast()), 0);
            assert_eq!(rogue_drops.load(Ordering::Relaxed), 1);

            // Delegated QI cycle back into agg_qi returns E_UNEXPECTED without stack overflow.
            let mut p: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg, &IID_TEST_CUSTOM, &mut p), E_NOINTERFACE);
            assert_eq!(
                ReentryHandlerObj::inner(rh).cycle_qi_hr.load(Ordering::Relaxed),
                E_UNEXPECTED
            );
            assert_eq!(com_call_release(rh.cast()), 1);
            assert_eq!(com_call_release(agg), 0);

            // 2a. Reentry during lazy CoCreateInstance activation:
            //     - nested lazy QI blocked (E_UNEXPECTED),
            //     - failed SetHandler rolls back Binding -> Unbound while keeping creating=true,
            //     - legitimate reentrant SetHandler winner binds (S_OK) and blocks a second SetHandler,
            //     - losing creation result is immediately released and QI delegates to winner.
            let mut lazy_agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_REENTRY_LAZY, &mut lazy_agg), S_OK);
            let creates = AtomicU32::new(0);
            let lazy_drops = AtomicU32::new(0);
            let winner_drops = AtomicU32::new(0);
            let second_drops = AtomicU32::new(0);
            let fail_h = make_zero_addref_handler();
            let winner = make_test_handler(lazy_agg, &winner_drops);
            let second = make_test_handler(lazy_agg, &second_drops);
            let rlf = ReentryLazyFactoryObj::new(
                rlf_vtbl,
                ReentryLazyFactoryState {
                    creates: &creates as *const AtomicU32,
                    drops: &lazy_drops as *const AtomicU32,
                    fail_handler: AtomicUsize::new(fail_h as usize),
                    winner: AtomicUsize::new(winner as usize),
                    second_loser: AtomicUsize::new(second as usize),
                    tamper_winner_vtbl: AtomicUsize::new(0),
                    free_ppv: AtomicUsize::new(0),
                    reenter_qi_hr: AtomicI32::new(S_OK),
                    reenter_fail_set_hr: AtomicI32::new(S_OK),
                    reenter_qi_after_fail_hr: AtomicI32::new(S_OK),
                    reenter_set_hr: AtomicI32::new(E_FAIL),
                    reenter_second_set_hr: AtomicI32::new(S_OK),
                    reenter_unk_hr: AtomicI32::new(E_FAIL),
                },
            );
            let mut cookie = 0u32;
            let clsid_bytes = CLSID_TEST_REENTRY_LAZY.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    rlf.cast(),
                    CLSCTX_INPROC_HANDLER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );
            let mut custom: *mut c_void = null_mut();
            assert_eq!(com_call_qi(lazy_agg, &IID_TEST_CUSTOM, &mut custom), S_OK);
            assert_eq!(custom, addr_of_mut!((*winner).inner.custom_vtbl).cast::<c_void>());
            assert_eq!(creates.load(Ordering::Relaxed), 1);
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf)
                    .reenter_qi_hr
                    .load(Ordering::Relaxed),
                E_UNEXPECTED
            );
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf)
                    .reenter_fail_set_hr
                    .load(Ordering::Relaxed),
                E_FAIL
            );
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf)
                    .reenter_qi_after_fail_hr
                    .load(Ordering::Relaxed),
                E_UNEXPECTED
            );
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf)
                    .reenter_set_hr
                    .load(Ordering::Relaxed),
                S_OK
            );
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf)
                    .reenter_second_set_hr
                    .load(Ordering::Relaxed),
                E_FAIL
            );
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf)
                    .reenter_unk_hr
                    .load(Ordering::Relaxed),
                S_OK
            );
            // Losing CreateInstance result was released immediately; winner is owned by CAggId.
            assert_eq!(lazy_drops.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_release(winner.cast()), 1);
            assert_eq!(winner_drops.load(Ordering::Relaxed), 0);
            assert_eq!(com_call_release(second.cast()), 0);
            assert_eq!(second_drops.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_release(fail_h.cast()), 0);
            com_call_release(custom);
            assert_eq!(com_call_release(lazy_agg), 0);
            assert_eq!(winner_drops.load(Ordering::Relaxed), 1);
            assert_eq!(ole32::CoRevokeClassObject(cookie), S_OK);
            com_call_release(rlf.cast());

            // 2b. Failed reentrant SetHandler during lazy activation rolls back cleanly so primary binds.
            let rb_creates = AtomicU32::new(0);
            let rb_drops = AtomicU32::new(0);
            let fail_h2 = make_zero_addref_handler();
            let rlf_rb = ReentryLazyFactoryObj::new(
                rlf_vtbl,
                ReentryLazyFactoryState {
                    creates: &rb_creates as *const AtomicU32,
                    drops: &rb_drops as *const AtomicU32,
                    fail_handler: AtomicUsize::new(fail_h2 as usize),
                    winner: AtomicUsize::new(0),
                    second_loser: AtomicUsize::new(0),
                    tamper_winner_vtbl: AtomicUsize::new(0),
                    free_ppv: AtomicUsize::new(0),
                    reenter_qi_hr: AtomicI32::new(S_OK),
                    reenter_fail_set_hr: AtomicI32::new(S_OK),
                    reenter_qi_after_fail_hr: AtomicI32::new(S_OK),
                    reenter_set_hr: AtomicI32::new(S_OK),
                    reenter_second_set_hr: AtomicI32::new(S_OK),
                    reenter_unk_hr: AtomicI32::new(E_FAIL),
                },
            );
            let mut rb_cookie = 0u32;
            let rb_clsid_bytes = CLSID_TEST_REENTRY_LAZY_ROLLBACK.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    rb_clsid_bytes.as_ptr(),
                    rlf_rb.cast(),
                    CLSCTX_INPROC_HANDLER,
                    REGCLS_MULTIPLEUSE,
                    &mut rb_cookie,
                ),
                S_OK
            );
            let mut rb_agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_REENTRY_LAZY_ROLLBACK, &mut rb_agg), S_OK);
            let mut rb_custom: *mut c_void = null_mut();
            assert_eq!(com_call_qi(rb_agg, &IID_TEST_CUSTOM, &mut rb_custom), S_OK);
            assert!(!rb_custom.is_null());
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf_rb)
                    .reenter_fail_set_hr
                    .load(Ordering::Relaxed),
                E_FAIL
            );
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf_rb)
                    .reenter_qi_after_fail_hr
                    .load(Ordering::Relaxed),
                E_UNEXPECTED
            );
            assert_eq!(rb_drops.load(Ordering::Relaxed), 0);
            com_call_release(rb_custom);
            assert_eq!(com_call_release(rb_agg), 0);
            assert_eq!(rb_drops.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_release(fail_h2.cast()), 0);
            assert_eq!(ole32::CoRevokeClassObject(rb_cookie), S_OK);
            com_call_release(rlf_rb.cast());

            // 2c. Reentrant winner tampered during CreateInstance is rejected by MethodWatch.
            static HC_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            static ALT_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            let hc_vtbl = register_vtable_once(&HC_VTBL, || {
                [
                    hc_qi as *const () as usize,
                    hc_add_ref as *const () as usize,
                    hc_release as *const () as usize,
                ]
            });
            let alt_vtbl = register_vtable_once(&ALT_VTBL, || {
                [
                    alt_qi as *const () as usize,
                    alt_add_ref as *const () as usize,
                    alt_release as *const () as usize,
                ]
            });
            let heap = GetProcessHeap();
            let winner_hh =
                HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<HeapComObj>()).cast::<HeapComObj>();
            assert!(!winner_hh.is_null());
            addr_of_mut!((*winner_hh).vtbl).write_unaligned(hc_vtbl);
            (*winner_hh).refs.store(1, Ordering::Relaxed);
            let rev_creates = AtomicU32::new(0);
            let rev_loser_drops = AtomicU32::new(0);
            let rlf_rev = ReentryLazyFactoryObj::new(
                rlf_vtbl,
                ReentryLazyFactoryState {
                    creates: &rev_creates as *const AtomicU32,
                    drops: &rev_loser_drops as *const AtomicU32,
                    fail_handler: AtomicUsize::new(0),
                    winner: AtomicUsize::new(winner_hh as usize),
                    second_loser: AtomicUsize::new(0),
                    tamper_winner_vtbl: AtomicUsize::new(alt_vtbl as usize),
                    free_ppv: AtomicUsize::new(0),
                    reenter_qi_hr: AtomicI32::new(S_OK),
                    reenter_fail_set_hr: AtomicI32::new(S_OK),
                    reenter_qi_after_fail_hr: AtomicI32::new(S_OK),
                    reenter_set_hr: AtomicI32::new(E_FAIL),
                    reenter_second_set_hr: AtomicI32::new(S_OK),
                    reenter_unk_hr: AtomicI32::new(E_FAIL),
                },
            );
            let mut rev_cookie = 0u32;
            let rev_clsid_bytes = CLSID_TEST_REENTRY_LAZY_REVOKE.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    rev_clsid_bytes.as_ptr(),
                    rlf_rev.cast(),
                    CLSCTX_INPROC_HANDLER,
                    REGCLS_MULTIPLEUSE,
                    &mut rev_cookie,
                ),
                S_OK
            );
            let mut rev_agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_REENTRY_LAZY_REVOKE, &mut rev_agg), S_OK);
            let mut rev_custom: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_qi(rev_agg, &IID_TEST_CUSTOM, &mut rev_custom), E_POINTER);
            assert!(rev_custom.is_null());
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf_rev)
                    .reenter_set_hr
                    .load(Ordering::Relaxed),
                S_OK
            );
            assert_eq!(rev_loser_drops.load(Ordering::Relaxed), 1);
            assert_eq!((*winner_hh).alt_hits.load(Ordering::Relaxed), 0);
            assert_eq!(com_call_release(rev_agg), 0);
            assert_eq!((*winner_hh).alt_hits.load(Ordering::Relaxed), 0);
            assert_eq!(HeapFree(heap, 0, winner_hh.cast()), TRUE);
            assert_eq!(ole32::CoRevokeClassObject(rev_cookie), S_OK);
            com_call_release(rlf_rev.cast());

            // 2d. Reentrant winner with caller ppv freed during CreateInstance rolls back via OutputSpan.
            let mut out_agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_REENTRY_LAZY_OUTPUT, &mut out_agg), S_OK);
            let out_creates = AtomicU32::new(0);
            let out_loser_drops = AtomicU32::new(0);
            let winner_out_drops = AtomicU32::new(0);
            let winner_out = make_test_handler(out_agg, &winner_out_drops);
            let agg_ppv = HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<*mut c_void>());
            assert!(!agg_ppv.is_null());
            let rlf_out = ReentryLazyFactoryObj::new(
                rlf_vtbl,
                ReentryLazyFactoryState {
                    creates: &out_creates as *const AtomicU32,
                    drops: &out_loser_drops as *const AtomicU32,
                    fail_handler: AtomicUsize::new(0),
                    winner: AtomicUsize::new(winner_out as usize),
                    second_loser: AtomicUsize::new(0),
                    tamper_winner_vtbl: AtomicUsize::new(0),
                    free_ppv: AtomicUsize::new(agg_ppv as usize),
                    reenter_qi_hr: AtomicI32::new(S_OK),
                    reenter_fail_set_hr: AtomicI32::new(S_OK),
                    reenter_qi_after_fail_hr: AtomicI32::new(S_OK),
                    reenter_set_hr: AtomicI32::new(E_FAIL),
                    reenter_second_set_hr: AtomicI32::new(S_OK),
                    reenter_unk_hr: AtomicI32::new(E_FAIL),
                },
            );
            let mut out_cookie = 0u32;
            let out_clsid_bytes = CLSID_TEST_REENTRY_LAZY_OUTPUT.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    out_clsid_bytes.as_ptr(),
                    rlf_out.cast(),
                    CLSCTX_INPROC_HANDLER,
                    REGCLS_MULTIPLEUSE,
                    &mut out_cookie,
                ),
                S_OK
            );
            assert_eq!(com_call_qi(out_agg, &IID_TEST_CUSTOM, agg_ppv.cast()), E_POINTER);
            assert_eq!(
                ReentryLazyFactoryObj::inner(rlf_out)
                    .reenter_set_hr
                    .load(Ordering::Relaxed),
                S_OK
            );
            assert_eq!(out_loser_drops.load(Ordering::Relaxed), 1);
            assert_eq!(com_call_release(winner_out.cast()), 1);
            assert_eq!(winner_out_drops.load(Ordering::Relaxed), 0);
            assert_eq!(com_call_release(out_agg), 0);
            assert_eq!(winner_out_drops.load(Ordering::Relaxed), 1);
            assert_eq!(ole32::CoRevokeClassObject(out_cookie), S_OK);
            com_call_release(rlf_out.cast());

            // 3. Outer->QI delegation cycle back to std_outer_qi blocked with E_UNEXPECTED.
            let co = CycleOuterObj::new(
                co_vtbl,
                CycleOuterState {
                    deleg_iface: AtomicUsize::new(0),
                    cycle_hr: AtomicI32::new(S_OK),
                },
            );
            let mut inner: *mut c_void = null_mut();
            assert_eq!(InternalCreateIdentityHandler(co.cast(), &IID_IUnknown, &mut inner), S_OK);
            let mut agg_m: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IMarshal, &mut agg_m), S_OK);
            CycleOuterObj::inner(co)
                .deleg_iface
                .store(agg_m as usize, Ordering::Relaxed);
            assert_eq!(com_call_qi(agg_m, &IID_TEST_CUSTOM, &mut p), E_NOINTERFACE);
            assert_eq!(
                CycleOuterObj::inner(co).cycle_hr.load(Ordering::Relaxed),
                E_UNEXPECTED
            );
            com_call_release(agg_m);
            assert_eq!(com_call_release(inner), 0);
            assert_eq!(com_call_release(co.cast()), 0);

            ole32::CoUninitialize();
        }
    }

    struct FreeingOuterState {
        free_target: AtomicUsize,
        releases: AtomicU32,
    }
    type FreeingOuterObj = ComObj<FreeingOuterState>;

    unsafe extern "win64" fn fo_qi(
        this: *mut FreeingOuterObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn fo_add_ref(this: *mut FreeingOuterObj) -> u32 {
        let st = FreeingOuterObj::inner(this);
        let t = st.free_target.swap(0, Ordering::SeqCst);
        if t != 0 {
            let _ = HeapFree(GetProcessHeap(), 0, t as *mut c_void);
        }
        com_add_ref(this)
    }

    unsafe extern "win64" fn fo_release(this: *mut FreeingOuterObj) -> u32 {
        FreeingOuterObj::inner(this)
            .releases
            .fetch_add(1, Ordering::Relaxed);
        com_release(this)
    }

    struct ScratchHandlerState {
        outer: *mut c_void,
        mqi_vtbl: *const usize,
        custom_vtbl: *const usize,
        drops: *const AtomicU32,
        caller_riid: AtomicUsize,
        caller_ppv: AtomicUsize,
        free_on_qi: AtomicUsize,
        free_on_mqi: AtomicUsize,
        saw_staged_qi: AtomicBool,
        saw_staged_mqi: AtomicBool,
    }
    type ScratchHandlerObj = ComObj<ScratchHandlerState>;

    unsafe fn sh_from_mqi(this: *mut c_void) -> *mut ScratchHandlerObj {
        this.cast::<u8>()
            .sub(std::mem::offset_of!(ScratchHandlerObj, inner.mqi_vtbl))
            .cast()
    }

    unsafe fn sh_from_custom(this: *mut c_void) -> *mut ScratchHandlerObj {
        this.cast::<u8>()
            .sub(std::mem::offset_of!(ScratchHandlerObj, inner.custom_vtbl))
            .cast()
    }

    unsafe extern "win64" fn sh_inner_release(this: *mut ScratchHandlerObj) -> u32 {
        let drops = ScratchHandlerObj::inner(this).drops;
        let rem = com_release(this);
        if rem == 0 && !drops.is_null() {
            (*drops).fetch_add(1, Ordering::Relaxed);
        }
        rem
    }

    unsafe extern "win64" fn sh_inner_qi(
        this: *mut ScratchHandlerObj,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if clear_guest_ptr(out).is_err() {
            return E_POINTER;
        }
        let Ok(iid) = read_guest_guid(riid) else {
            return E_POINTER;
        };
        let st = ScratchHandlerObj::inner(this);
        if iid == IID_IUnknown {
            com_add_ref(this);
            out.write_unaligned(this.cast());
            S_OK
        } else if iid == IID_IMULTI_QI {
            com_add_ref(this);
            out.write_unaligned(addr_of_mut!((*this).inner.mqi_vtbl).cast());
            S_OK
        } else if iid == IID_TEST_CUSTOM {
            if st.caller_ppv.load(Ordering::Relaxed) != 0 {
                let staged = riid as usize != st.caller_riid.load(Ordering::Relaxed)
                    && out as usize != st.caller_ppv.load(Ordering::Relaxed)
                    && HeapFree(GetProcessHeap(), 0, riid.cast_mut().cast()) == FALSE;
                st.saw_staged_qi.store(staged, Ordering::Relaxed);
            }
            let to_free = st.free_on_qi.swap(0, Ordering::SeqCst);
            if to_free != 0 {
                let _ = HeapFree(GetProcessHeap(), 0, to_free as *mut c_void);
            }
            com_call_add_ref(st.outer);
            out.write_unaligned(addr_of_mut!((*this).inner.custom_vtbl).cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn sh_mqi_qi(
        this: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        sh_inner_qi(sh_from_mqi(this), riid, out)
    }

    unsafe extern "win64" fn sh_mqi_add_ref(this: *mut c_void) -> u32 {
        com_add_ref(sh_from_mqi(this))
    }

    unsafe extern "win64" fn sh_mqi_release(this: *mut c_void) -> u32 {
        sh_inner_release(sh_from_mqi(this))
    }

    unsafe extern "win64" fn sh_mqi_query(
        this: *mut c_void,
        c_mqis: u32,
        p_mqis: *mut MultiQi,
    ) -> HRESULT {
        let owner = sh_from_mqi(this);
        let st = ScratchHandlerObj::inner(owner);
        let caller_buf = st.free_on_mqi.swap(0, Ordering::SeqCst);
        let staged = c_mqis == 1
            && p_mqis as usize != caller_buf
            && HeapFree(GetProcessHeap(), 0, p_mqis.cast()) == FALSE;
        st.saw_staged_mqi.store(staged, Ordering::Relaxed);
        if caller_buf != 0 {
            let _ = HeapFree(GetProcessHeap(), 0, caller_buf as *mut c_void);
        }
        let mut ptr: *mut c_void = null_mut();
        let hr = sh_inner_qi(owner, (*p_mqis).p_iid, &mut ptr);
        (*p_mqis).p_itf = ptr;
        (*p_mqis).hr = hr;
        hr
    }

    unsafe extern "win64" fn sh_custom_qi(
        this: *mut c_void,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let owner = sh_from_custom(this);
        com_call_qi(ScratchHandlerObj::inner(owner).outer, riid, out)
    }

    unsafe extern "win64" fn sh_custom_add_ref(this: *mut c_void) -> u32 {
        let owner = sh_from_custom(this);
        com_call_add_ref(ScratchHandlerObj::inner(owner).outer)
    }

    unsafe extern "win64" fn sh_custom_release(this: *mut c_void) -> u32 {
        let owner = sh_from_custom(this);
        com_call_release(ScratchHandlerObj::inner(owner).outer)
    }

    #[test]
    fn watched_ppv_and_multi_qi_freed_during_callbacks_and_process_view_scratch() {
        static FO_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        static SH_INNER: OnceLock<[usize; 3]> = OnceLock::new();
        static SH_MQI: OnceLock<[usize; 4]> = OnceLock::new();
        static SH_CUSTOM: OnceLock<[usize; 3]> = OnceLock::new();
        let fo_vtbl = register_vtable_once(&FO_VTBL, || {
            [
                fo_qi as *const () as usize,
                fo_add_ref as *const () as usize,
                fo_release as *const () as usize,
            ]
        });
        let sh_inner = register_vtable_once(&SH_INNER, || {
            [
                sh_inner_qi as *const () as usize,
                com_add_ref::<ScratchHandlerState> as *const () as usize,
                sh_inner_release as *const () as usize,
            ]
        });
        let sh_mqi = register_vtable_once(&SH_MQI, || {
            [
                sh_mqi_qi as *const () as usize,
                sh_mqi_add_ref as *const () as usize,
                sh_mqi_release as *const () as usize,
                sh_mqi_query as *const () as usize,
            ]
        });
        let sh_custom = register_vtable_once(&SH_CUSTOM, || {
            [
                sh_custom_qi as *const () as usize,
                sh_custom_add_ref as *const () as usize,
                sh_custom_release as *const () as usize,
            ]
        });

        unsafe {
            assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let heap = GetProcessHeap();

            // 1. CStdIdentity: ppv & MULTI_QI freed during outer->AddRef() caught by OutputSpan + rolled back.
            let fo = FreeingOuterObj::new(
                fo_vtbl,
                FreeingOuterState {
                    free_target: AtomicUsize::new(0),
                    releases: AtomicU32::new(0),
                },
            );
            let mut inner: *mut c_void = null_mut();
            assert_eq!(InternalCreateIdentityHandler(fo.cast(), &IID_IUnknown, &mut inner), S_OK);

            let ppv_buf = HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<*mut c_void>());
            assert!(!ppv_buf.is_null());
            let rels0 = FreeingOuterObj::inner(fo).releases.load(Ordering::Relaxed);
            FreeingOuterObj::inner(fo)
                .free_target
                .store(ppv_buf as usize, Ordering::SeqCst);
            assert_eq!(com_call_qi(inner, &IID_IMarshal, ppv_buf.cast()), E_POINTER);
            assert_eq!(
                FreeingOuterObj::inner(fo).releases.load(Ordering::Relaxed),
                rels0 + 1
            );

            let mut iiu: *mut c_void = null_mut();
            assert_eq!(com_call_qi(inner, &IID_IINTERNAL_UNKNOWN, &mut iiu), S_OK);
            let ppv_buf2 = HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<*mut c_void>());
            assert!(!ppv_buf2.is_null());
            let rels1 = FreeingOuterObj::inner(fo).releases.load(Ordering::Relaxed);
            FreeingOuterObj::inner(fo)
                .free_target
                .store(ppv_buf2 as usize, Ordering::SeqCst);
            assert_eq!(
                std_query_internal_interface(iiu, &IID_IPROXY_MANAGER, ppv_buf2.cast()),
                E_POINTER
            );
            assert_eq!(
                FreeingOuterObj::inner(fo).releases.load(Ordering::Relaxed),
                rels1 + 1
            );

            let mut agg_mqi: *mut c_void = null_mut();
            assert_eq!(
                std_query_internal_interface(iiu, &IID_IMULTI_QI, &mut agg_mqi),
                S_OK
            );
            let std_mqis = HeapAlloc(heap, HEAP_ZERO_MEMORY, MULTI_QI_BYTES).cast::<MultiQi>();
            assert!(!std_mqis.is_null());
            std_mqis.write_unaligned(MultiQi {
                p_iid: &IID_IMarshal,
                p_itf: null_mut(),
                hr: E_FAIL,
            });
            let rels2 = FreeingOuterObj::inner(fo).releases.load(Ordering::Relaxed);
            FreeingOuterObj::inner(fo)
                .free_target
                .store(std_mqis as usize, Ordering::SeqCst);
            assert_eq!(
                std_query_multiple_interfaces(agg_mqi, 1, std_mqis.cast()),
                E_POINTER
            );
            assert_eq!(
                FreeingOuterObj::inner(fo).releases.load(Ordering::Relaxed),
                rels2 + 1
            );
            com_call_release(agg_mqi);
            com_call_release(iiu);
            assert_eq!(com_call_release(inner), 0);
            assert_eq!(com_call_release(fo.cast()), 0);

            // 2. CAggId: ProcessView scratch staging + OutputSpan rollback on freed ppv and MULTI_QI.
            let mut agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_HANDLER, &mut agg), S_OK);
            let drops = AtomicU32::new(0);
            let sh = ScratchHandlerObj::new(
                sh_inner,
                ScratchHandlerState {
                    outer: agg,
                    mqi_vtbl: sh_mqi,
                    custom_vtbl: sh_custom,
                    drops: &drops as *const AtomicU32,
                    caller_riid: AtomicUsize::new(0),
                    caller_ppv: AtomicUsize::new(0),
                    free_on_qi: AtomicUsize::new(0),
                    free_on_mqi: AtomicUsize::new(0),
                    saw_staged_qi: AtomicBool::new(false),
                    saw_staged_mqi: AtomicBool::new(false),
                },
            );
            assert_eq!(agg_set_handler(agg, sh.cast()), S_OK);
            assert_eq!(com_call_release(sh.cast()), 1);

            let agg_ppv = HeapAlloc(heap, HEAP_ZERO_MEMORY, size_of::<*mut c_void>());
            assert!(!agg_ppv.is_null());
            let caller_iid = IID_TEST_CUSTOM;
            let sh_st = ScratchHandlerObj::inner(sh);
            sh_st
                .caller_riid
                .store(&caller_iid as *const Guid as usize, Ordering::Relaxed);
            sh_st
                .caller_ppv
                .store(agg_ppv as usize, Ordering::Relaxed);
            sh_st
                .free_on_qi
                .store(agg_ppv as usize, Ordering::SeqCst);
            assert_eq!(com_call_qi(agg, &caller_iid, agg_ppv.cast()), E_POINTER);
            assert!(sh_st.saw_staged_qi.load(Ordering::Relaxed));

            // Clear QI tracking and test MULTI_QI staging + rollback on freed MULTI_QI buffer.
            sh_st.caller_ppv.store(0, Ordering::Relaxed);
            let agg_mqis = HeapAlloc(heap, HEAP_ZERO_MEMORY, 2 * MULTI_QI_BYTES).cast::<MultiQi>();
            assert!(!agg_mqis.is_null());
            agg_mqis.add(0).write_unaligned(MultiQi {
                p_iid: &IID_IAGGREGATED_IDENTITY,
                p_itf: null_mut(),
                hr: E_FAIL,
            });
            agg_mqis.add(1).write_unaligned(MultiQi {
                p_iid: &IID_TEST_CUSTOM,
                p_itf: null_mut(),
                hr: E_FAIL,
            });
            sh_st
                .free_on_mqi
                .store(agg_mqis as usize, Ordering::SeqCst);
            assert_eq!(
                agg_query_multiple_interfaces(agg, 2, agg_mqis.cast()),
                E_POINTER
            );
            assert!(sh_st.saw_staged_mqi.load(Ordering::Relaxed));

            // Every rolled-back local and handler reference balanced cleanly.
            assert_eq!(com_call_release(agg), 0);
            assert_eq!(drops.load(Ordering::Relaxed), 1);

            ole32::CoUninitialize();
        }
    }

    #[test]
    fn stale_table_forged_slots_owned_inner_and_exact_sta_mta_generations() {
        unsafe {
            assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // 1. Stale table checks after final Release on both CAggId and CStdIdentity.
            let mut agg: *mut c_void = null_mut();
            assert_eq!(InternalCreateCAggId(&CLSID_TEST_HANDLER, &mut agg), S_OK);
            let mut std_id: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg, &IID_ISTD_IDENTITY, &mut std_id), S_OK);

            // Forged non-delegating release on CAggId's inner CStdIdentity cannot destroy it.
            let forged_inner = (std_id as usize + SLOT_MULTI_QI * size_of::<usize>()) as *mut c_void;
            assert_eq!(std_inner_release::<SLOT_MULTI_QI>(forged_inner), 1);
            let mut std_id2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(agg, &IID_ISTD_IDENTITY, &mut std_id2), S_OK);
            assert_eq!(std_id2, std_id);
            com_call_release(std_id2);
            com_call_release(std_id);
            assert_eq!(com_call_release(agg), 0);

            // Post-release calls against stale CAggId pointer fail cleanly via LIVE_AGG_IDS.
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(agg_qi(agg, &IID_IUnknown, &mut out), E_INVALIDARG);
            assert_eq!(agg_add_ref(agg), 0);
            assert_eq!(agg_release(agg), 0);
            assert_eq!(agg_set_handler(agg, agg), E_INVALIDARG);
            assert_eq!(agg_query_multiple_interfaces(agg, 0, null_mut()), E_INVALIDARG);

            let mut unk: *mut c_void = null_mut();
            assert_eq!(InternalCreateIdentityHandler(null_mut(), &IID_IUnknown, &mut unk), S_OK);
            let mut pm: *mut c_void = null_mut();
            assert_eq!(com_call_qi(unk, &IID_IPROXY_MANAGER, &mut pm), S_OK);
            com_call_release(pm);
            assert_eq!(com_call_release(unk), 0);
            assert_eq!(std_inner_qi::<SLOT_MULTI_QI>(unk, &IID_IUnknown, &mut out), E_INVALIDARG);
            assert_eq!(std_pm_is_connected(pm), FALSE);
            assert_eq!(std_pm_get_connection_status(pm), E_INVALIDARG);
            assert_eq!(std_pm_lock_connection(pm, TRUE, FALSE), E_INVALIDARG);

            ole32::CoUninitialize();

            // 2. Exact STA generation on the same thread across CoUninitialize + re-init.
            let sta_gen_res = std::thread::spawn(|| {
                assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                let mut sta_unk: *mut c_void = null_mut();
                assert_eq!(
                    InternalCreateIdentityHandler(null_mut(), &IID_IUnknown, &mut sta_unk),
                    S_OK
                );
                ole32::CoUninitialize();
                let mut p: *mut c_void = null_mut();
                let hr_uninit = com_call_qi(sta_unk, &IID_IUnknown, &mut p);
                assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                let hr_new_sta = com_call_qi(sta_unk, &IID_IUnknown, &mut p);
                assert_eq!(com_call_release(sta_unk), 0);
                ole32::CoUninitialize();
                (hr_uninit, hr_new_sta)
            })
            .join()
            .unwrap();
            assert_eq!(sta_gen_res, (RPC_E_WRONG_THREAD, RPC_E_WRONG_THREAD));

            // 3. Exact MTA generation across full MTA retirement and new MTA lifetime.
            let mta_addr = std::thread::spawn(|| {
                assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
                let mut mta_unk: *mut c_void = null_mut();
                assert_eq!(
                    InternalCreateIdentityHandler(null_mut(), &IID_IUnknown, &mut mta_unk),
                    S_OK
                );
                // Retires MTA generation 1.
                ole32::CoUninitialize();
                mta_unk as usize
            })
            .join()
            .unwrap();

            let mta_gen_res = std::thread::spawn(move || {
                let ptr = mta_addr as *mut c_void;
                let mut p: *mut c_void = null_mut();
                let hr_uninit = com_call_qi(ptr, &IID_IUnknown, &mut p);
                // Starts MTA generation 2 (distinct from retired generation 1).
                assert_eq!(ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
                let hr_new_mta = com_call_qi(ptr, &IID_IUnknown, &mut p);
                assert_eq!(com_call_release(ptr), 0);
                ole32::CoUninitialize();
                (hr_uninit, hr_new_mta)
            })
            .join()
            .unwrap();
            assert_eq!(mta_gen_res, (RPC_E_WRONG_THREAD, RPC_E_WRONG_THREAD));
        }
    }
}
