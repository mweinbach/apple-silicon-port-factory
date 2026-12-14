//! Verified guest-local retail Windows 10/11 x64 `combase.dll` object
//! deactivation/reactivation exports (`CIDObject` / `CPIDTable` JITA lifecycle)
//! replacing Wine 12 stub entries in `db/wine12_exports.tsv`:
//! - `CoDeactivateObject`
//! - `CoReactivateObject`
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `combase.dll` `10.0.22621.317`
//!   (SHA-256 `8114983b37d555c35466a528285ba610aa87bb336a3ac90f925e1a73c893f75e`,
//!    `combase.pdb` SHA-256 `517feb58e6e1c1cd37a1ad6819ab7e0600136486575c96d24b4e47ff5bf26755`):
//!   - `CoDeactivateObject` (ord `262`, RVA `0x1ce8d0`):
//!     `HRESULT WINAPI CoDeactivateObject(IUnknown *pUnk, IUnknown **ppCookie)`.
//!     Zeroes `*ppCookie`, QIs `pUnk` for `IID_IUnknown` (failure -> `E_UNEXPECTED`
//!     `0x8000ffff`), looks up `(pCanonUnk, GetCurrentContext())` in `CPIDTable::Lookup`
//!     (`0x7ccdc`; miss -> `CO_E_OBJNOTCONNECTED` `0x800401fd`), invokes
//!     `CIDObject::Deactivate` (`0x1f0d7c`: removes from `CPIDTable`, calls
//!     `CStdWrapper::Deactivate` `0x1cc990` detaching `_pServer` + calling
//!     `pOldServer->Release()` and `pStub->Disconnect()` outside lock, sets
//!     `IDFLAG_DEACTIVATED` `0x100` and clears `_pServer`), and returns AddRef'd
//!     `CIDObject*` in `*ppCookie`.
//!   - `CoReactivateObject` (ord `317`, RVA `0x1ced20`):
//!     `HRESULT WINAPI CoReactivateObject(IUnknown *pUnk, IUnknown *pCookie)`.
//!     Null `pUnk`/`pCookie` -> `E_INVALIDARG`; QIs `pCookie` for `IID_IStdIDObject`
//!     `{000001d1-0000-0000-c000-000000000046}` (failure -> `E_INVALIDARG`); QIs
//!     `pUnk` for `IID_IUnknown` (failure -> `E_UNEXPECTED`); invokes
//!     `CIDObject::Reactivate` (`0x1f1208`: zombied `0x10000` -> `CO_E_OBJNOTCONNECTED`,
//!     `GetCurrentContext() != _pServerCtx` -> `E_FAIL`, not deactivated -> `E_FAIL`,
//!     re-inserts via `CPIDTable::Add` `0x7cf34` returning `E_INVALIDARG` on duplicate
//!     key, clears `IDFLAG_DEACTIVATED`, calls `CStdWrapper::Reactivate` `0x1cd804`
//!     rebinding `_pServer` + `AddRef` + per-interface `QI` + `pStub->Connect` outside
//!     lock).
//!   - `CIDObject` (`??_7CIDObject@@6B@`, RVA `0x282748`, 6 slots):
//!     `QueryInterface` (`0x1f1170`: responds to `IID_IUnknown`, `IID_IComObjIdentity`
//!     `{000001d7-0000-0000-c000-000000000046}`, `IID_IStdIDObject`
//!     `{000001d1-0000-0000-c000-000000000046}`), `AddRef` (`0xfe0c0`), `Release`
//!     (`0x7e960`), `IsServer` (`0xfde50`: `flags & 0x2`), `IsDeactivated` (`0xfddb0`:
//!     `flags & 0x100`), `GetIdentity` (`0x1f0ec0`: null out -> `E_INVALIDARG`,
//!     active -> AddRef'd `_pServer` + `S_OK`, deactivated/zombied -> `*ppUnk = NULL` +
//!     `CO_E_OBJNOTCONNECTED`).
//! - Retail x64 `combase.dll` `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`):
//!   - Confirmed identical ABI, parameter validation, and dispatch for
//!     `CoDeactivateObject` (ord `263`, RVA `0x1a62e0`) and `CoReactivateObject`
//!     (ord `318`, RVA `0x1a6470`).
//!
//! # Withheld candidate export (1 row, intentionally kept as stub)
//! - `CoRetireServer` (Win11 22H2 ord `332` RVA `0x1cedf0`; Win11 24H2 ord `333` RVA `0x1a6530`):
//!   Validates `pguidProcessIdentifier != NULL` (`E_INVALIDARG`) and tail-jumps to
//!   `CRpcResolver::RetireServer` (`0x1c0c04` / `0x19f2d4`), which connects to out-of-process
//!   `rpcss` SCM and invokes `NdrClientCall2` (`RetireServer`) with zero in-process state
//!   mutation or local consumer in `combase.dll`.
//!
//! # Parent wiring
//! - `crates/win32-rt/src/misc/combase.rs`:
//!   - `pub(super) mod light187;`
//!   - `pub use light187::{CoDeactivateObject, CoReactivateObject};`
//!   - `// @exports CoDeactivateObject CoReactivateObject`
//!   - In `retire_apartment(id: ApartmentId)` (right after `ctx171::uninitialize_apartment(id);`):
//!     `light187::uninitialize_apartment(id);`
//!
//! # Hardening invariants
//! - Guest-visible `IdObjectShell` stores only a static vtable pointer (zero guest-visible
//!   refcounts or private fields); all state lives in private `Arc<IdObjectState>` +
//!   `IdRegistry`.
//! - Three-counter lifetime model (`wrapper_owned`, `external_refs`, `transition_pins`)
//!   prevents guest over-release from stealing wrapper ownership, blocks resurrection or
//!   unheld-cookie spoofing (`external_refs == 0`), and pins `CIDObject` across guest
//!   callbacks even under adversarial reentrant `Release`/`DisconnectObject`.
//! - Strict global lock order (`ctx171::WRAPPERS` Level 1 -> `light187::REGISTRY` Level 2
//!   -> per-wrapper `inner`/`server_unk` Level 3) atomically coordinates both registries
//!   with zero guest callbacks or `Arc`/`CheckedComRef` drops under any lock.
//! - Zero raw guest pointers stored or dereferenced: `GetIdentity` clones the wrapper's
//!   `Arc<CheckedComRef>` under locks and revalidates output writability after `AddRef`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::ctx171::{
    checked_query, clear_out_ptr, deactivate_pinned_wrapper, is_valid_interface,
    prepare_reactivate_pinned_wrapper, read_guid_checked, rollback_prepared_reactivation,
    with_wrappers_locked, write_out_ptr, CheckedComRef, PinnedShell, PreparedReactivation,
};
use super::{current_context_token, ApartmentId};
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::misc::oleaut32::marshal::check;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, write_unaligned};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

const IID_ISTD_ID_OBJECT: Guid = guid("000001d1-0000-0000-c000-000000000046");
const IID_ICOM_OBJ_IDENTITY: Guid = guid("000001d7-0000-0000-c000-000000000046");

const CO_E_OBJNOTCONNECTED: HRESULT = 0x8004_01FDu32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;

// Retail CIDObject::_dwState bit flags (combase.dll 0xfde50, 0xfddb0, 0x1f1217).
const IDFLAG_SERVER: u32 = 0x0000_0002;
const IDFLAG_DEACTIVATED: u32 = 0x0000_0100;
const IDFLAG_ZOMBIE: u32 = 0x0001_0000;

const MAX_ID_OBJECTS: usize = 4096;

// ---------------------------------------------------------------------------
// Guest-visible vtable-only CIDObject shell & private Arc state
// ---------------------------------------------------------------------------

#[repr(C)]
struct IdObjectShell {
    vtbl: *const usize,
}

const _: () = {
    assert!(size_of::<IdObjectShell>() == size_of::<usize>());
};

pub(super) struct IdObjectState {
    _shell: PinnedShell<IdObjectShell>,
    base_ptr: usize,
    apartment: ApartmentId,
    server_ctx: usize,
}

// ---------------------------------------------------------------------------
// Bounded private CIDObject registry & CPIDTable
// ---------------------------------------------------------------------------

struct IdLiveEntry {
    state: Arc<IdObjectState>,
    wrapper_owned: bool,
    external_refs: u32,
    transition_pins: u32,
    flags: u32,
    transitioning: bool,
    /// Opaque CPIDTable key for bookkeeping only (never dereferenced as a pointer).
    server_unk_key: usize,
    /// Opaque CPIDTable key reserved during reactivation (never dereferenced as a pointer).
    pending_unk_key: usize,
    /// Attached live `ctx171::StdWrapper` identity (atomically synchronized under Level 1 -> Level 2).
    wrapper_ptr: Option<usize>,
}

impl IdLiveEntry {
    #[inline]
    fn is_guest_live(&self) -> bool {
        self.external_refs > 0
    }

    #[inline]
    fn is_unreferenced(&self) -> bool {
        !self.wrapper_owned && self.external_refs == 0 && self.transition_pins == 0
    }
}

#[derive(Default)]
struct IdRegistry {
    live: HashMap<usize, IdLiveEntry>,
    by_pid: HashMap<(usize, usize), usize>,
    by_wrapper: HashMap<usize, usize>,
}

impl IdRegistry {
    fn remove_pid_if_matches(&mut self, unk_key: usize, ctx: usize, id_ptr: usize) {
        if unk_key != 0 {
            let key = (unk_key, ctx);
            if self.by_pid.get(&key).copied() == Some(id_ptr) {
                self.by_pid.remove(&key);
            }
        }
    }

    fn remove_wrapper_if_matches(&mut self, wrapper: Option<usize>, id_ptr: usize) {
        if let Some(w) = wrapper {
            if self.by_wrapper.get(&w).copied() == Some(id_ptr) {
                self.by_wrapper.remove(&w);
            }
        }
    }
}

static REGISTRY: LazyLock<Mutex<IdRegistry>> = LazyLock::new(Default::default);

/// RAII pin holding a `transition_pins` count across guest callbacks in
/// `CoDeactivateObject` / `CoReactivateObject`. Dropping strictly outside all
/// locks ensures `IdObjectState` cannot be freed mid-callback and is cleanly
/// reclaimed if unreferenced when the transition completes.
struct IdTransitionPin(Option<Arc<IdObjectState>>);

impl Drop for IdTransitionPin {
    fn drop(&mut self) {
        let Some(state) = self.0.take() else {
            return;
        };
        let base = state.base_ptr;
        let dead = {
            let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
            let remove_now = if let Some(entry) = reg.live.get_mut(&base) {
                entry.transition_pins = entry.transition_pins.saturating_sub(1);
                entry.is_unreferenced()
            } else {
                false
            };
            if remove_now {
                if let Some(rec) = reg.live.remove(&base) {
                    reg.remove_pid_if_matches(rec.server_unk_key, rec.state.server_ctx, base);
                    reg.remove_pid_if_matches(rec.pending_unk_key, rec.state.server_ctx, base);
                    reg.remove_wrapper_if_matches(rec.wrapper_ptr, base);
                    Some(rec.state)
                } else {
                    None
                }
            } else {
                None
            }
        };
        drop(dead);
        drop(state);
    }
}

// ---------------------------------------------------------------------------
// CIDObject COM implementation (IUnknown + IComObjIdentity + IStdIDObject)
// ---------------------------------------------------------------------------

static ID_OBJECT_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

fn id_object_vtbl() -> *const usize {
    register_vtable_once(&ID_OBJECT_VTBL, || {
        [
            id_obj_qi as *const () as usize,
            id_obj_add_ref as *const () as usize,
            id_obj_release as *const () as usize,
            id_obj_is_server as *const () as usize,
            id_obj_is_deactivated as *const () as usize,
            id_obj_get_identity as *const () as usize,
        ]
    })
}

/// Returns `true` if `target` is an internal `CIDObject` vtable method (used by
/// `ctx171` to reject forged guest vtables that splice internal methods).
pub(super) fn is_internal_vtable_target(target: usize) -> bool {
    ID_OBJECT_VTBL.get().is_some_and(|v| v.contains(&target))
}

/// Validates a `CIDObject` vtable dispatch for `ctx171::checked_com_method`.
/// Requires an active external cookie ref (`external_refs > 0`).
pub(super) fn check_known_vtable(
    obj: usize,
    vtbl: *const usize,
    slot: usize,
) -> Option<Result<usize, HRESULT>> {
    let table = ID_OBJECT_VTBL.get()?;
    if vtbl != table.as_ptr() {
        return None;
    }
    let live = {
        let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        reg.live.get(&obj).is_some_and(IdLiveEntry::is_guest_live)
    };
    Some(if slot < table.len() && live {
        Ok(table[slot])
    } else {
        Err(E_POINTER)
    })
}

fn id_obj_release_ptr(ptr: usize) -> u32 {
    let (remaining, dead) = {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let (rem, remove_now) = {
            let Some(entry) = reg.live.get_mut(&ptr) else {
                return 0;
            };
            if entry.external_refs == 0 {
                return 0;
            }
            if entry.external_refs == u32::MAX {
                return u32::MAX;
            }
            entry.external_refs -= 1;
            (entry.external_refs, entry.is_unreferenced())
        };
        if remove_now {
            let dead = if let Some(rec) = reg.live.remove(&ptr) {
                reg.remove_pid_if_matches(rec.server_unk_key, rec.state.server_ctx, ptr);
                reg.remove_pid_if_matches(rec.pending_unk_key, rec.state.server_ctx, ptr);
                reg.remove_wrapper_if_matches(rec.wrapper_ptr, ptr);
                Some(rec.state)
            } else {
                None
            };
            (0, dead)
        } else {
            (rem, None)
        }
    };
    drop(dead);
    remaining
}

// CIDObject::QueryInterface (slot 0) — retail combase.dll 0x1f1170.
unsafe extern "win64" fn id_obj_qi(
    this: *mut IdObjectShell,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(ppv).is_err() {
        return E_POINTER;
    }
    let Some(iid) = read_guid_checked(riid) else {
        return E_INVALIDARG;
    };
    let ptr = this as usize;
    let supported =
        iid == IID_IUnknown || iid == IID_ICOM_OBJ_IDENTITY || iid == IID_ISTD_ID_OBJECT;
    let acquired = {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = reg.live.get_mut(&ptr) else {
            return E_INVALIDARG;
        };
        if !entry.is_guest_live() {
            return E_INVALIDARG;
        }
        if !supported {
            return E_NOINTERFACE;
        }
        let Some(next) = entry.external_refs.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        entry.external_refs = next;
        entry.state.base_ptr as *mut c_void
    };
    if write_out_ptr(ppv, acquired).is_err() {
        id_obj_release_ptr(ptr);
        return E_POINTER;
    }
    S_OK
}

// CIDObject::AddRef (slot 1) — retail combase.dll 0xfe0c0.
unsafe extern "win64" fn id_obj_add_ref(this: *mut IdObjectShell) -> u32 {
    let ptr = this as usize;
    let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = reg.live.get_mut(&ptr) else {
        return 0;
    };
    if !entry.is_guest_live() {
        return 0;
    }
    entry.external_refs = entry.external_refs.saturating_add(1);
    entry.external_refs
}

// CIDObject::Release (slot 2) — retail combase.dll 0x7e960.
unsafe extern "win64" fn id_obj_release(this: *mut IdObjectShell) -> u32 {
    id_obj_release_ptr(this as usize)
}

// CIDObject::IsServer (slot 3) — retail combase.dll 0xfde50.
unsafe extern "win64" fn id_obj_is_server(this: *mut IdObjectShell) -> BOOL {
    let ptr = this as usize;
    let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    reg.live
        .get(&ptr)
        .filter(|e| e.is_guest_live())
        .map_or(0, |e| (e.flags & IDFLAG_SERVER) as BOOL)
}

// CIDObject::IsDeactivated (slot 4) — retail combase.dll 0xfddb0.
unsafe extern "win64" fn id_obj_is_deactivated(this: *mut IdObjectShell) -> BOOL {
    let ptr = this as usize;
    let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    reg.live
        .get(&ptr)
        .filter(|e| e.is_guest_live())
        .map_or(0, |e| (e.flags & IDFLAG_DEACTIVATED) as BOOL)
}

// CIDObject::GetIdentity (slot 5) — retail combase.dll 0x1f0ec0.
unsafe extern "win64" fn id_obj_get_identity(
    this: *mut IdObjectShell,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if pp_unk.is_null() || check(pp_unk.cast(), size_of::<*mut c_void>(), true).is_err() {
        return E_INVALIDARG;
    }
    write_unaligned(pp_unk, null_mut());

    enum IdentityLookup {
        Invalid,
        NotConnected,
        Active(Arc<CheckedComRef>),
    }

    let ptr = this as usize;
    let lookup = with_wrappers_locked(|wrappers| {
        let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = reg.live.get(&ptr) else {
            return IdentityLookup::Invalid;
        };
        if !entry.is_guest_live() {
            return IdentityLookup::Invalid;
        }
        if (entry.flags & (IDFLAG_DEACTIVATED | IDFLAG_ZOMBIE)) != 0 || entry.transitioning {
            return IdentityLookup::NotConnected;
        }
        let Some(w_ptr) = entry.wrapper_ptr else {
            return IdentityLookup::NotConnected;
        };
        match wrappers.get_live_server_unk(w_ptr) {
            Some(unk) => IdentityLookup::Active(unk),
            None => IdentityLookup::NotConnected,
        }
    });

    match lookup {
        IdentityLookup::Invalid => E_INVALIDARG,
        IdentityLookup::NotConnected => CO_E_OBJNOTCONNECTED,
        IdentityLookup::Active(held_unk) => {
            let retained = CheckedComRef::retain(held_unk.as_ptr());
            drop(held_unk);
            match retained {
                Ok(caller_ref) => {
                    // Revalidate pp_unk strictly after the guest AddRef callback;
                    // roll back the acquired reference on failure.
                    if write_out_ptr(pp_unk, caller_ref.as_ptr()).is_err() {
                        drop(caller_ref);
                        return E_POINTER;
                    }
                    let _ = caller_ref.into_raw();
                    S_OK
                }
                Err(_) => CO_E_OBJNOTCONNECTED,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Atomic dual-registry lifecycle hooks called by ctx171 and combase
// ---------------------------------------------------------------------------

/// Atomically registers a newly created `ctx171::StdWrapper` in `CPIDTable`
/// while the caller holds Level-1 `ctx171::WRAPPERS`. Enforces `MAX_ID_OBJECTS`
/// and fails before wrapper insertion on capacity overflow or collision.
pub(super) fn register_wrapper_locked(
    canonical_unk: usize,
    server_ctx: usize,
    apartment: ApartmentId,
    wrapper: usize,
) -> Result<(), HRESULT> {
    if canonical_unk == 0 || server_ctx == 0 || wrapper == 0 {
        return Err(E_INVALIDARG);
    }
    let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    if reg.by_wrapper.contains_key(&wrapper)
        || reg.by_pid.contains_key(&(canonical_unk, server_ctx))
    {
        return Err(E_UNEXPECTED);
    }
    if reg.live.len() >= MAX_ID_OBJECTS
        || reg.by_pid.len() >= MAX_ID_OBJECTS
        || reg.by_wrapper.len() >= MAX_ID_OBJECTS
        || reg.live.try_reserve(1).is_err()
        || reg.by_pid.try_reserve(1).is_err()
        || reg.by_wrapper.try_reserve(1).is_err()
    {
        return Err(E_OUTOFMEMORY);
    }
    let (shell, id_ptr) = PinnedShell::new(IdObjectShell {
        vtbl: id_object_vtbl(),
    });
    if reg.live.contains_key(&id_ptr) {
        return Err(E_UNEXPECTED);
    }
    let state = Arc::new(IdObjectState {
        _shell: shell,
        base_ptr: id_ptr,
        apartment,
        server_ctx,
    });
    reg.live.insert(
        id_ptr,
        IdLiveEntry {
            state,
            wrapper_owned: true,
            external_refs: 0,
            transition_pins: 0,
            flags: IDFLAG_SERVER,
            transitioning: false,
            server_unk_key: canonical_unk,
            pending_unk_key: 0,
            wrapper_ptr: Some(wrapper),
        },
    );
    reg.by_pid.insert((canonical_unk, server_ctx), id_ptr);
    reg.by_wrapper.insert(wrapper, id_ptr);
    Ok(())
}

/// Atomically detaches and zombies the `CIDObject` owned by `wrapper` while
/// the caller holds Level-1 `ctx171::WRAPPERS`. Returns `(dead_state,
/// detached_server_unk_key, detached_pending_unk_key)` so the caller cleans
/// matching `WRAPPERS.by_key` entries and drops `dead_state` strictly outside
/// all locks. Idempotent if `wrapper` was already detached.
pub(super) fn detach_wrapper_locked(wrapper: usize) -> (Option<Arc<IdObjectState>>, usize, usize) {
    let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(id_ptr) = reg.by_wrapper.remove(&wrapper) else {
        return (None, 0, 0);
    };
    let Some((ctx, srv_key, pend_key, remove_now)) = reg.live.get_mut(&id_ptr).map(|entry| {
        let ctx = entry.state.server_ctx;
        let srv_key = entry.server_unk_key;
        let pend_key = entry.pending_unk_key;
        entry.flags |= IDFLAG_ZOMBIE;
        entry.server_unk_key = 0;
        entry.pending_unk_key = 0;
        entry.wrapper_ptr = None;
        entry.wrapper_owned = false;
        (ctx, srv_key, pend_key, entry.is_unreferenced())
    }) else {
        return (None, 0, 0);
    };
    reg.remove_pid_if_matches(srv_key, ctx, id_ptr);
    reg.remove_pid_if_matches(pend_key, ctx, id_ptr);
    let dead = if remove_now {
        reg.live.remove(&id_ptr).map(|e| e.state)
    } else {
        None
    };
    (dead, srv_key, pend_key)
}

/// Called from `combase::retire_apartment(id)` to zombie and detach any
/// remaining identities owned by the retiring apartment, dropping dead states
/// strictly outside all locks.
pub(super) fn uninitialize_apartment(id: ApartmentId) {
    let dead_states: Vec<Arc<IdObjectState>> = with_wrappers_locked(|wrappers| {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let matched: Vec<usize> = reg
            .live
            .iter()
            .filter_map(|(&ptr, entry)| (entry.state.apartment == id).then_some(ptr))
            .collect();
        let mut dead = Vec::new();
        for id_ptr in matched {
            let Some((ctx, srv_key, pend_key, detached_w, remove_now)) =
                reg.live.get_mut(&id_ptr).map(|entry| {
                    let ctx = entry.state.server_ctx;
                    let srv_key = entry.server_unk_key;
                    let pend_key = entry.pending_unk_key;
                    let detached_w = entry.wrapper_ptr.take();
                    entry.wrapper_owned = false;
                    entry.flags |= IDFLAG_ZOMBIE;
                    entry.server_unk_key = 0;
                    entry.pending_unk_key = 0;
                    (ctx, srv_key, pend_key, detached_w, entry.is_unreferenced())
                })
            else {
                continue;
            };
            reg.remove_pid_if_matches(srv_key, ctx, id_ptr);
            reg.remove_pid_if_matches(pend_key, ctx, id_ptr);
            reg.remove_wrapper_if_matches(detached_w, id_ptr);
            if let Some(w) = detached_w {
                if srv_key != 0 {
                    wrappers.remove_key_if_matches((srv_key, ctx), w);
                }
                if pend_key != 0 {
                    wrappers.remove_key_if_matches((pend_key, ctx), w);
                }
            }
            if remove_now {
                if let Some(removed) = reg.live.remove(&id_ptr) {
                    dead.push(removed.state);
                }
            }
        }
        dead
    });
    drop(dead_states);
}

// ---------------------------------------------------------------------------
// Exported APIs: CoDeactivateObject & CoReactivateObject
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI CoDeactivateObject(IUnknown *pUnk, IUnknown **ppCookie)`
///
/// Retail `combase.dll` Win11 22H2 ord `262` (`0x1ce8d0`) / 24H2 ord `263` (`0x1a62e0`).
pub unsafe extern "win64" fn CoDeactivateObject(
    p_unk: *mut c_void,
    pp_cookie: *mut *mut c_void,
) -> HRESULT {
    if clear_out_ptr(pp_cookie).is_err() {
        return E_POINTER;
    }
    if p_unk.is_null() || !is_valid_interface(p_unk) {
        return E_INVALIDARG;
    }

    // Retail CoDeactivateObject QIs pUnk for IID_IUnknown -> failure maps to E_UNEXPECTED.
    let canonical = match checked_query(p_unk, &IID_IUnknown) {
        Ok(p) => p,
        Err(_) => return E_UNEXPECTED,
    };
    let canon_raw = canonical.as_usize();

    let Some(cur_ctx) = current_context_token() else {
        drop(canonical);
        return CO_E_OBJNOTCONNECTED;
    };

    // Phase 1: Atomically coordinate both registries under Level 1 -> Level 2,
    // remove active keys from both tables, and pin wrapper + CIDObject across callbacks.
    let (begin_res, dead_on_stale) = with_wrappers_locked(|wrappers| {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let key = (canon_raw, cur_ctx);
        let Some(&id_ptr) = reg.by_pid.get(&key) else {
            return (Err(CO_E_OBJNOTCONNECTED), None);
        };
        let Some((flags, transitioning, transition_pins, wrapper_ptr)) = reg
            .live
            .get(&id_ptr)
            .map(|e| (e.flags, e.transitioning, e.transition_pins, e.wrapper_ptr))
        else {
            reg.by_pid.remove(&key);
            return (Err(CO_E_OBJNOTCONNECTED), None);
        };
        if (flags & (IDFLAG_DEACTIVATED | IDFLAG_ZOMBIE)) != 0 || transitioning {
            return (Err(E_FAIL), None);
        }
        let Some(next_pins) = transition_pins.checked_add(1) else {
            return (Err(E_OUTOFMEMORY), None);
        };
        let Some(w_ptr) = wrapper_ptr else {
            reg.by_pid.remove(&key);
            return (Err(CO_E_OBJNOTCONNECTED), None);
        };

        let pinned_wrapper = match wrappers.pin_live_wrapper(w_ptr) {
            Ok(p) => p,
            Err(hr) => {
                if hr == CO_E_OBJNOTCONNECTED {
                    let stale = reg.live.get_mut(&id_ptr).map(|entry_mut| {
                        let ctx = entry_mut.state.server_ctx;
                        let srv = entry_mut.server_unk_key;
                        let pend = entry_mut.pending_unk_key;
                        entry_mut.wrapper_ptr = None;
                        entry_mut.wrapper_owned = false;
                        entry_mut.flags |= IDFLAG_ZOMBIE;
                        entry_mut.server_unk_key = 0;
                        entry_mut.pending_unk_key = 0;
                        (ctx, srv, pend, entry_mut.is_unreferenced())
                    });
                    let mut dead = None;
                    if let Some((ctx, srv, pend, remove_now)) = stale {
                        reg.remove_pid_if_matches(srv, ctx, id_ptr);
                        reg.remove_pid_if_matches(pend, ctx, id_ptr);
                        reg.remove_wrapper_if_matches(Some(w_ptr), id_ptr);
                        wrappers.remove_key_if_matches(key, w_ptr);
                        if remove_now {
                            dead = reg.live.remove(&id_ptr).map(|e| e.state);
                        }
                    }
                    return (Err(CO_E_OBJNOTCONNECTED), dead);
                }
                return (Err(hr), None);
            }
        };

        let id_pin = {
            let entry_mut = reg.live.get_mut(&id_ptr).unwrap();
            entry_mut.transitioning = true;
            entry_mut.transition_pins = next_pins;
            IdTransitionPin(Some(Arc::clone(&entry_mut.state)))
        };
        reg.by_pid.remove(&key);
        wrappers.remove_key_if_matches(key, w_ptr);
        wrappers.clear_canonical_unk(w_ptr);
        (Ok((id_ptr, id_pin, pinned_wrapper)), None)
    });
    drop(dead_on_stale);

    let (id_ptr, id_pin, pinned_wrapper) = match begin_res {
        Ok(v) => v,
        Err(hr) => {
            drop(canonical);
            return hr;
        }
    };

    // Phase 2: Detach server (server Release + stub Disconnect) strictly outside all locks.
    let backend_ok = deactivate_pinned_wrapper(&pinned_wrapper);

    // Release pinned wrapper and canonical IUnknown refs strictly outside locks
    // BEFORE revalidating pp_cookie so any guest Release callback runs first.
    drop(pinned_wrapper);
    drop(canonical);

    // Phase 3: Commit deactivation state and grant caller's external cookie ref.
    let commit_hr = {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let (hr, detached_w) = if let Some(entry) = reg.live.get_mut(&id_ptr) {
            entry.transitioning = false;
            entry.server_unk_key = 0;
            if backend_ok {
                if let Some(next_ext) = entry.external_refs.checked_add(1) {
                    entry.flags |= IDFLAG_DEACTIVATED;
                    entry.external_refs = next_ext;
                    (S_OK, None)
                } else {
                    entry.flags |= IDFLAG_DEACTIVATED;
                    (E_OUTOFMEMORY, None)
                }
            } else {
                let detached_w = entry.wrapper_ptr.take();
                entry.flags |= IDFLAG_ZOMBIE;
                entry.wrapper_owned = false;
                (CO_E_OBJNOTCONNECTED, detached_w)
            }
        } else {
            (CO_E_OBJNOTCONNECTED, None)
        };
        reg.remove_wrapper_if_matches(detached_w, id_ptr);
        hr
    };

    drop(id_pin);

    if commit_hr < 0 {
        return commit_hr;
    }

    // Revalidate pp_cookie strictly after all guest Release/Disconnect callbacks;
    // roll back the caller's cookie ref if the output pointer became unwritable.
    if write_out_ptr(pp_cookie, id_ptr as *mut c_void).is_err() {
        id_obj_release_ptr(id_ptr);
        return E_POINTER;
    }
    S_OK
}

/// `HRESULT WINAPI CoReactivateObject(IUnknown *pUnk, IUnknown *pCookie)`
///
/// Retail `combase.dll` Win11 22H2 ord `317` (`0x1ced20`) / 24H2 ord `318` (`0x1a6470`).
pub unsafe extern "win64" fn CoReactivateObject(
    p_unk: *mut c_void,
    p_cookie: *mut c_void,
) -> HRESULT {
    if p_cookie.is_null()
        || p_unk.is_null()
        || !is_valid_interface(p_cookie)
        || !is_valid_interface(p_unk)
    {
        return E_INVALIDARG;
    }

    // Retail CoReactivateObject QIs pCookie for IID_IStdIDObject -> failure maps to E_INVALIDARG.
    let std_id = match checked_query(p_cookie, &IID_ISTD_ID_OBJECT) {
        Ok(p) => p,
        Err(_) => return E_INVALIDARG,
    };
    let id_ptr = std_id.as_usize();

    // Verify queried pointer is an authentic guest-live CIDObject (reject forged guest objects).
    let is_authentic = {
        let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        reg.live.get(&id_ptr).is_some_and(IdLiveEntry::is_guest_live)
    };
    if !is_authentic {
        drop(std_id);
        return E_INVALIDARG;
    }

    // Retail CoReactivateObject QIs pUnk for IID_IUnknown -> failure maps to E_UNEXPECTED.
    let canonical = match checked_query(p_unk, &IID_IUnknown) {
        Ok(p) => p,
        Err(_) => {
            drop(std_id);
            return E_UNEXPECTED;
        }
    };
    let canon_raw = canonical.as_usize();
    let cur_ctx = current_context_token();

    // Phase 1: Atomically validate CIDObject + wrapper state, enforce key uniqueness
    // across BOTH registries, reserve both keys, and pin wrapper + CIDObject.
    let (prep_res, dead_on_stale) = with_wrappers_locked(|wrappers| {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let Some((guest_live, flags, server_ctx, transitioning, transition_pins, wrapper_ptr)) =
            reg.live.get(&id_ptr).map(|e| {
                (
                    e.is_guest_live(),
                    e.flags,
                    e.state.server_ctx,
                    e.transitioning,
                    e.transition_pins,
                    e.wrapper_ptr,
                )
            })
        else {
            return (Err(CO_E_OBJNOTCONNECTED), None);
        };
        if !guest_live {
            return (Err(E_INVALIDARG), None);
        }
        if (flags & IDFLAG_ZOMBIE) != 0 {
            return (Err(CO_E_OBJNOTCONNECTED), None);
        }
        if cur_ctx != Some(server_ctx) {
            return (Err(E_FAIL), None);
        }
        if (flags & IDFLAG_DEACTIVATED) == 0 || transitioning {
            return (Err(E_FAIL), None);
        }
        let key = (canon_raw, server_ctx);
        if reg.by_pid.contains_key(&key) || wrappers.has_live_key(key) {
            // Retail CPIDTable::Add (0x7cfbf) returns E_INVALIDARG on duplicate (pUnk, pCtx).
            return (Err(E_INVALIDARG), None);
        }
        if reg.by_pid.len() >= MAX_ID_OBJECTS
            || reg.by_pid.try_reserve(1).is_err()
            || wrappers.try_reserve_key().is_err()
        {
            return (Err(E_OUTOFMEMORY), None);
        }
        let Some(next_pins) = transition_pins.checked_add(1) else {
            return (Err(E_OUTOFMEMORY), None);
        };
        let Some(w_ptr) = wrapper_ptr else {
            return (Err(CO_E_OBJNOTCONNECTED), None);
        };

        let pinned_wrapper = match wrappers.pin_live_wrapper(w_ptr) {
            Ok(p) => p,
            Err(hr) => {
                if hr == CO_E_OBJNOTCONNECTED {
                    let stale = reg.live.get_mut(&id_ptr).map(|entry_mut| {
                        let detached_w = entry_mut.wrapper_ptr.take();
                        entry_mut.wrapper_owned = false;
                        entry_mut.flags |= IDFLAG_ZOMBIE;
                        entry_mut.server_unk_key = 0;
                        entry_mut.pending_unk_key = 0;
                        (detached_w, entry_mut.is_unreferenced())
                    });
                    let mut dead = None;
                    if let Some((detached_w, remove_now)) = stale {
                        reg.remove_wrapper_if_matches(detached_w, id_ptr);
                        if remove_now {
                            dead = reg.live.remove(&id_ptr).map(|e| e.state);
                        }
                    }
                    return (Err(CO_E_OBJNOTCONNECTED), dead);
                }
                return (Err(hr), None);
            }
        };

        let id_pin = {
            let entry_mut = reg.live.get_mut(&id_ptr).unwrap();
            entry_mut.transitioning = true;
            entry_mut.pending_unk_key = canon_raw;
            entry_mut.transition_pins = next_pins;
            IdTransitionPin(Some(Arc::clone(&entry_mut.state)))
        };
        reg.by_pid.insert(key, id_ptr);
        wrappers.insert_reactivating_key(key, w_ptr);
        (Ok((server_ctx, w_ptr, id_pin, pinned_wrapper)), None)
    });
    drop(dead_on_stale);

    let (server_ctx, w_ptr, id_pin, pinned_wrapper) = match prep_res {
        Ok(v) => v,
        Err(hr) => {
            drop(canonical);
            drop(std_id);
            return hr;
        }
    };

    // Phase 2: Retain new server, QI every wrapped interface, and reconnect stubs
    // strictly outside all locks (with automatic partial rollback on failure).
    let prepared = prepare_reactivate_pinned_wrapper(&pinned_wrapper, canonical.as_ptr());

    // Phase 3: Atomically commit both registries or roll back reservations.
    let (final_hr, rollback_prep, drop_stubs) = match prepared {
        Ok(PreparedReactivation {
            held_unk,
            connected_stubs,
        }) => {
            let (hr, rejected_unk) = with_wrappers_locked(|wrappers| {
                let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
                let key = (canon_raw, server_ctx);
                let can_commit = reg.live.get(&id_ptr).is_some_and(|e| {
                    (e.flags & IDFLAG_ZOMBIE) == 0 && e.wrapper_ptr == Some(w_ptr)
                });
                if can_commit {
                    match wrappers.commit_reactivate_wrapper(w_ptr, canon_raw, held_unk) {
                        Ok(()) => {
                            if let Some(entry) = reg.live.get_mut(&id_ptr) {
                                entry.transitioning = false;
                                entry.pending_unk_key = 0;
                                entry.flags &= !IDFLAG_DEACTIVATED;
                                entry.server_unk_key = canon_raw;
                            }
                            (S_OK, None)
                        }
                        Err(rejected) => {
                            if let Some(entry) = reg.live.get_mut(&id_ptr) {
                                entry.transitioning = false;
                                entry.pending_unk_key = 0;
                            }
                            reg.remove_pid_if_matches(canon_raw, server_ctx, id_ptr);
                            wrappers.remove_key_if_matches(key, w_ptr);
                            (CO_E_OBJNOTCONNECTED, Some(rejected))
                        }
                    }
                } else {
                    if let Some(entry) = reg.live.get_mut(&id_ptr) {
                        entry.transitioning = false;
                        entry.pending_unk_key = 0;
                    }
                    reg.remove_pid_if_matches(canon_raw, server_ctx, id_ptr);
                    wrappers.remove_key_if_matches(key, w_ptr);
                    (CO_E_OBJNOTCONNECTED, Some(held_unk))
                }
            });
            match rejected_unk {
                Some(unk) => (
                    hr,
                    Some(PreparedReactivation {
                        held_unk: unk,
                        connected_stubs,
                    }),
                    Vec::new(),
                ),
                None => (hr, None, connected_stubs),
            }
        }
        Err(err_hr) => {
            let hr = with_wrappers_locked(|wrappers| {
                let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
                let key = (canon_raw, server_ctx);
                reg.remove_pid_if_matches(canon_raw, server_ctx, id_ptr);
                wrappers.remove_key_if_matches(key, w_ptr);
                if let Some(entry) = reg.live.get_mut(&id_ptr) {
                    entry.transitioning = false;
                    entry.pending_unk_key = 0;
                    if (entry.flags & IDFLAG_ZOMBIE) != 0 {
                        CO_E_OBJNOTCONNECTED
                    } else {
                        err_hr
                    }
                } else {
                    CO_E_OBJNOTCONNECTED
                }
            });
            (hr, None, Vec::new())
        }
    };

    // Roll back aborted reactivation or drop cloned stub Arcs strictly outside all locks.
    if let Some(prep) = rollback_prep {
        rollback_prepared_reactivation(prep);
    }
    drop(drop_stubs);

    // Phase 4: Release transition pins and COM refs strictly outside all locks.
    drop(pinned_wrapper);
    drop(id_pin);
    drop(canonical);
    drop(std_id);
    final_hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::combase::ctx171::{
        wrapper_registry_counts, CoCreateObjectInContext, CoPopServiceDomain, CoPushServiceDomain,
        CLSID_OBJECT_CONTEXT,
    };
    use crate::misc::combase::{
        current_apartment_id, interface, CoCreateInstance, CoGetContextToken, CoInitializeEx,
        CoRegisterClassObject, CoRegisterPSClsid, CoRevokeClassObject, CoUninitialize,
        IID_IObjContext,
    };
    use std::mem::offset_of;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::Barrier;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const REGCLS_MULTIPLEUSE: u32 = 0x1;
    const RPC_E_DISCONNECTED: HRESULT = 0x8001_0108u32 as i32;
    const IID_ISTD_WRAPPER: Guid = guid("000001ca-0000-0000-c000-000000000046");
    const IID_IPS_FACTORY_BUFFER: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");
    const IID_TEST_PING: Guid = guid("18700001-1234-4567-89ab-cdef01234567");
    const IID_TEST_OTHER: Guid = guid("18700002-1234-4567-89ab-cdef01234567");
    const CLSID_TEST_PS: Guid = guid("18700003-1234-4567-89ab-cdef01234567");

    fn registry_counts() -> (usize, usize, usize) {
        let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        (reg.live.len(), reg.by_pid.len(), reg.by_wrapper.len())
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TestRpcMessage {
        reserved1: *mut c_void,
        data_rep: u32,
        _pad0: u32,
        buffer: *mut c_void,
        cb_buffer: u32,
        i_method: u32,
        reserved2: [*mut c_void; 5],
        rpc_flags: u32,
        _pad1: u32,
    }

    // -----------------------------------------------------------------------
    // Dual-interface mock server with optional reentry & page-protect hooks
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct TestServer {
        vtbl_unk: *const usize,
        vtbl_ping: *const usize,
        refs: AtomicU32,
        ping_count: AtomicU32,
        ping_ctx: AtomicUsize,
        fail_unk_qi: AtomicBool,
        fail_ping_qi: AtomicBool,
        protect_readonly_on_addref: AtomicUsize,
        protect_readonly_on_release: AtomicUsize,
        reenter_disconnect_wrapper: AtomicUsize,
        reenter_deactivate_hr: Mutex<Option<HRESULT>>,
    }

    static SRV_UNK_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    static SRV_PING_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe fn srv_from_ping(p: *mut c_void) -> *mut TestServer {
        (p as usize - offset_of!(TestServer, vtbl_ping)) as *mut TestServer
    }

    unsafe extern "win64" fn srv_qi(
        this: *mut TestServer,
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
            if (*this).fail_unk_qi.load(Ordering::Acquire) {
                return E_NOINTERFACE;
            }
            srv_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_TEST_PING {
            if (*this).fail_ping_qi.load(Ordering::Acquire) {
                return E_NOINTERFACE;
            }
            srv_add_ref(this);
            write_unaligned(
                ppv,
                std::ptr::addr_of_mut!((*this).vtbl_ping) as *mut c_void,
            );
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn srv_add_ref(this: *mut TestServer) -> u32 {
        let r = (*this).refs.fetch_add(1, Ordering::Relaxed) + 1;
        let page = (*this)
            .protect_readonly_on_addref
            .swap(0, Ordering::AcqRel);
        if page != 0 {
            let mut old = 0u32;
            let _ = VirtualProtect(page as *mut c_void, 4096, PAGE_READONLY, &mut old);
        }
        r
    }

    unsafe extern "win64" fn srv_release(this: *mut TestServer) -> u32 {
        let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        let page = (*this)
            .protect_readonly_on_release
            .swap(0, Ordering::AcqRel);
        if page != 0 {
            let mut old = 0u32;
            let _ = VirtualProtect(page as *mut c_void, 4096, PAGE_READONLY, &mut old);
        }
        let disc = (*this)
            .reenter_disconnect_wrapper
            .swap(0, Ordering::AcqRel);
        if disc != 0 {
            let mut nested_cookie: *mut c_void = 1usize as *mut c_void;
            let hr = CoDeactivateObject(this as *mut c_void, &mut nested_cookie);
            *(*this).reenter_deactivate_hr.lock().unwrap() = Some(hr);
            assert!(nested_cookie.is_null());
            let disc_fn = interface::method(disc as *mut c_void, 8).unwrap();
            let _ = crate::call_guest8(disc_fn, disc as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        rem
    }

    unsafe extern "win64" fn srv_ping_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        srv_qi(srv_from_ping(this), riid, ppv)
    }

    unsafe extern "win64" fn srv_ping_add_ref(this: *mut c_void) -> u32 {
        srv_add_ref(srv_from_ping(this))
    }

    unsafe extern "win64" fn srv_ping_release(this: *mut c_void) -> u32 {
        srv_release(srv_from_ping(this))
    }

    unsafe extern "win64" fn srv_ping(this: *mut c_void) -> HRESULT {
        let srv = srv_from_ping(this);
        let mut tok = 0usize;
        if CoGetContextToken(&mut tok) == S_OK {
            (*srv).ping_ctx.store(tok, Ordering::SeqCst);
        }
        (*srv).ping_count.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    fn new_server() -> Box<TestServer> {
        let unk_vtbl = register_vtable_once(&SRV_UNK_VTBL, || {
            [
                srv_qi as *const () as usize,
                srv_add_ref as *const () as usize,
                srv_release as *const () as usize,
            ]
        });
        let ping_vtbl = register_vtable_once(&SRV_PING_VTBL, || {
            [
                srv_ping_qi as *const () as usize,
                srv_ping_add_ref as *const () as usize,
                srv_ping_release as *const () as usize,
                srv_ping as *const () as usize,
            ]
        });
        Box::new(TestServer {
            vtbl_unk: unk_vtbl,
            vtbl_ping: ping_vtbl,
            refs: AtomicU32::new(1),
            ping_count: AtomicU32::new(0),
            ping_ctx: AtomicUsize::new(0),
            fail_unk_qi: AtomicBool::new(false),
            fail_ping_qi: AtomicBool::new(false),
            protect_readonly_on_addref: AtomicUsize::new(0),
            protect_readonly_on_release: AtomicUsize::new(0),
            reenter_disconnect_wrapper: AtomicUsize::new(0),
            reenter_deactivate_hr: Mutex::new(None),
        })
    }

    // -----------------------------------------------------------------------
    // Forged object claiming IID_IStdIDObject (must be rejected)
    // -----------------------------------------------------------------------

    #[repr(C)]
    struct ForgedCookie {
        vtbl: *const usize,
        refs: AtomicU32,
    }

    static FORGED_VTBL: OnceLock<[usize; 3]> = OnceLock::new();

    unsafe extern "win64" fn forged_qi(
        this: *mut ForgedCookie,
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
        if iid == IID_IUnknown || iid == IID_ISTD_ID_OBJECT {
            forged_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn forged_add_ref(this: *mut ForgedCookie) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn forged_release(this: *mut ForgedCookie) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    // -----------------------------------------------------------------------
    // Test IPSFactoryBuffer + IRpcProxyBuffer + IRpcStubBuffer
    // -----------------------------------------------------------------------

    #[derive(Default)]
    struct StubControl {
        fail_next_connect: AtomicBool,
        reenter_disconnect_wrapper: AtomicUsize,
        reenter_release_cookie: AtomicUsize,
        disconnects: AtomicU32,
        connects: AtomicU32,
    }

    #[repr(C)]
    struct TestProxy {
        vtbl_buf: *const usize,
        vtbl_iface: *const usize,
        refs: AtomicU32,
        outer: *mut c_void,
        channel: Mutex<Option<usize>>,
    }

    #[repr(C)]
    struct TestStub {
        vtbl: *const usize,
        refs: AtomicU32,
        server: Mutex<Option<usize>>,
        control: Arc<StubControl>,
    }

    #[repr(C)]
    struct TestPsFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        control: Arc<StubControl>,
    }

    static PROXY_BUF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    static PROXY_IFACE_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    static STUB_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    static PSF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe fn proxy_from_iface(p: *mut c_void) -> *mut TestProxy {
        (p as usize - offset_of!(TestProxy, vtbl_iface)) as *mut TestProxy
    }

    unsafe extern "win64" fn proxy_buf_qi(
        this: *mut TestProxy,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_unaligned(ppv, null_mut());
        if read_guid_checked(riid) == Some(IID_IUnknown) {
            proxy_buf_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn proxy_buf_add_ref(this: *mut TestProxy) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn proxy_buf_release(this: *mut TestProxy) -> u32 {
        let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        if rem == 0 {
            let boxed = Box::from_raw(this);
            let ch = boxed.channel.lock().unwrap().take();
            drop(boxed);
            if let Some(c) = ch {
                com_call_release(c as *mut c_void);
            }
        }
        rem
    }

    unsafe extern "win64" fn proxy_buf_connect(this: *mut TestProxy, ch: *mut c_void) -> HRESULT {
        let old = {
            let mut g = (*this).channel.lock().unwrap();
            if !ch.is_null() {
                g.replace(ch as usize)
            } else {
                g.take()
            }
        };
        if !ch.is_null() {
            com_call_add_ref(ch);
        }
        if let Some(o) = old {
            com_call_release(o as *mut c_void);
        }
        S_OK
    }

    unsafe extern "win64" fn proxy_buf_disconnect(this: *mut TestProxy) {
        let old = (*this).channel.lock().unwrap().take();
        if let Some(o) = old {
            com_call_release(o as *mut c_void);
        }
    }

    unsafe extern "win64" fn proxy_iface_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        com_call_qi((*proxy_from_iface(this)).outer, riid, ppv)
    }

    unsafe extern "win64" fn proxy_iface_add_ref(this: *mut c_void) -> u32 {
        com_call_add_ref((*proxy_from_iface(this)).outer)
    }

    unsafe extern "win64" fn proxy_iface_release(this: *mut c_void) -> u32 {
        com_call_release((*proxy_from_iface(this)).outer)
    }

    unsafe extern "win64" fn proxy_iface_ping(this: *mut c_void) -> HRESULT {
        let proxy = proxy_from_iface(this);
        let ch = match *(*proxy).channel.lock().unwrap() {
            Some(c) => c as *mut c_void,
            None => return RPC_E_DISCONNECTED,
        };
        let mut msg = TestRpcMessage {
            reserved1: null_mut(),
            data_rep: 0,
            _pad0: 0,
            buffer: null_mut(),
            cb_buffer: 8,
            i_method: 3,
            reserved2: [null_mut(); 5],
            rpc_flags: 0,
            _pad1: 0,
        };
        let get_buf = interface::method(ch, 3).unwrap();
        let hr = crate::call_guest8(
            get_buf,
            ch as u64,
            (&mut msg as *mut TestRpcMessage) as u64,
            (&IID_TEST_PING as *const Guid) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return hr;
        }
        let mut status = 0u32;
        let send_recv = interface::method(ch, 4).unwrap();
        let hr_sr = crate::call_guest8(
            send_recv,
            ch as u64,
            (&mut msg as *mut TestRpcMessage) as u64,
            (&mut status as *mut u32) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        let free_buf = interface::method(ch, 5).unwrap();
        let _ = crate::call_guest8(
            free_buf,
            ch as u64,
            (&mut msg as *mut TestRpcMessage) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        hr_sr
    }

    unsafe extern "win64" fn stub_qi(
        this: *mut TestStub,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_unaligned(ppv, null_mut());
        if read_guid_checked(riid) == Some(IID_IUnknown) {
            stub_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn stub_add_ref(this: *mut TestStub) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn stub_release(this: *mut TestStub) -> u32 {
        let rem = (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        if rem == 0 {
            let boxed = Box::from_raw(this);
            let srv = boxed.server.lock().unwrap().take();
            drop(boxed);
            if let Some(s) = srv {
                com_call_release(s as *mut c_void);
            }
        }
        rem
    }

    unsafe extern "win64" fn stub_connect(this: *mut TestStub, srv: *mut c_void) -> HRESULT {
        let ctrl = Arc::clone(&(*this).control);
        ctrl.connects.fetch_add(1, Ordering::SeqCst);
        if ctrl.fail_next_connect.swap(false, Ordering::AcqRel) {
            return E_FAIL;
        }
        let old = {
            let mut g = (*this).server.lock().unwrap();
            if !srv.is_null() {
                g.replace(srv as usize)
            } else {
                g.take()
            }
        };
        if !srv.is_null() {
            com_call_add_ref(srv);
        }
        if let Some(o) = old {
            com_call_release(o as *mut c_void);
        }
        let disc = ctrl
            .reenter_disconnect_wrapper
            .swap(0, Ordering::AcqRel);
        if disc != 0 {
            let disc_fn = interface::method(disc as *mut c_void, 8).unwrap();
            let _ = crate::call_guest8(disc_fn, disc as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        let rel_cookie = ctrl.reenter_release_cookie.swap(0, Ordering::AcqRel);
        if rel_cookie != 0 {
            // Deliberately double-release the cookie mid-Connect to stress transition pinning.
            com_call_release(rel_cookie as *mut c_void);
            com_call_release(rel_cookie as *mut c_void);
        }
        S_OK
    }

    unsafe extern "win64" fn stub_disconnect(this: *mut TestStub) {
        (&(*this).control).disconnects.fetch_add(1, Ordering::SeqCst);
        let old = (*this).server.lock().unwrap().take();
        if let Some(o) = old {
            com_call_release(o as *mut c_void);
        }
    }

    unsafe extern "win64" fn stub_invoke(
        this: *mut TestStub,
        _msg: *mut TestRpcMessage,
        _ch: *mut c_void,
    ) -> HRESULT {
        let srv = match *(*this).server.lock().unwrap() {
            Some(s) => s as *mut c_void,
            None => return RPC_E_DISCONNECTED,
        };
        let ping_fn = interface::method(srv, 3).unwrap();
        crate::call_guest8(ping_fn, srv as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
    }

    unsafe extern "win64" fn stub_noop(_this: *mut TestStub) -> usize {
        0
    }

    unsafe extern "win64" fn psf_qi(
        this: *mut TestPsFactory,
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
        if iid == IID_IUnknown || iid == IID_IPS_FACTORY_BUFFER {
            psf_add_ref(this);
            write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn psf_add_ref(this: *mut TestPsFactory) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn psf_release(this: *mut TestPsFactory) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    unsafe extern "win64" fn psf_create_proxy(
        _this: *mut TestPsFactory,
        outer: *mut c_void,
        riid: *const Guid,
        pp_proxy: *mut *mut c_void,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid_checked(riid) != Some(IID_TEST_PING) {
            return E_NOINTERFACE;
        }
        let buf_vtbl = register_vtable_once(&PROXY_BUF_VTBL, || {
            [
                proxy_buf_qi as *const () as usize,
                proxy_buf_add_ref as *const () as usize,
                proxy_buf_release as *const () as usize,
                proxy_buf_connect as *const () as usize,
                proxy_buf_disconnect as *const () as usize,
            ]
        });
        let iface_vtbl = register_vtable_once(&PROXY_IFACE_VTBL, || {
            [
                proxy_iface_qi as *const () as usize,
                proxy_iface_add_ref as *const () as usize,
                proxy_iface_release as *const () as usize,
                proxy_iface_ping as *const () as usize,
            ]
        });
        let raw = Box::into_raw(Box::new(TestProxy {
            vtbl_buf: buf_vtbl,
            vtbl_iface: iface_vtbl,
            refs: AtomicU32::new(1),
            outer,
            channel: Mutex::new(None),
        }));
        com_call_add_ref(outer);
        write_unaligned(pp_proxy, raw as *mut c_void);
        write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*raw).vtbl_iface) as *mut c_void,
        );
        S_OK
    }

    unsafe extern "win64" fn psf_create_stub(
        this: *mut TestPsFactory,
        riid: *const Guid,
        srv: *mut c_void,
        pp_stub: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid_checked(riid) != Some(IID_TEST_PING) {
            return E_NOINTERFACE;
        }
        let stub_vtbl = register_vtable_once(&STUB_VTBL, || {
            [
                stub_qi as *const () as usize,
                stub_add_ref as *const () as usize,
                stub_release as *const () as usize,
                stub_connect as *const () as usize,
                stub_disconnect as *const () as usize,
                stub_invoke as *const () as usize,
                stub_noop as *const () as usize,
                stub_noop as *const () as usize,
                stub_noop as *const () as usize,
                stub_noop as *const () as usize,
            ]
        });
        com_call_add_ref(srv);
        let raw = Box::into_raw(Box::new(TestStub {
            vtbl: stub_vtbl,
            refs: AtomicU32::new(1),
            server: Mutex::new(Some(srv as usize)),
            control: Arc::clone(&(*this).control),
        }));
        write_unaligned(pp_stub, raw as *mut c_void);
        S_OK
    }

    fn new_ps_factory(control: Arc<StubControl>) -> Box<TestPsFactory> {
        let vtbl = register_vtable_once(&PSF_VTBL, || {
            [
                psf_qi as *const () as usize,
                psf_add_ref as *const () as usize,
                psf_release as *const () as usize,
                psf_create_proxy as *const () as usize,
                psf_create_stub as *const () as usize,
            ]
        });
        Box::new(TestPsFactory {
            vtbl,
            refs: AtomicU32::new(1),
            control,
        })
    }

    unsafe fn call_slot0_void(obj: *mut c_void, slot: usize) -> HRESULT {
        let f = interface::method(obj, slot).unwrap();
        crate::call_guest8(f, obj as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
    }

    unsafe fn call_is_server(cookie: *mut c_void) -> BOOL {
        let f = interface::method(cookie, 3).unwrap();
        crate::call_guest8(f, cookie as u64, 0, 0, 0, 0, 0, 0, 0) as BOOL
    }

    unsafe fn call_is_deactivated(cookie: *mut c_void) -> BOOL {
        let f = interface::method(cookie, 4).unwrap();
        crate::call_guest8(f, cookie as u64, 0, 0, 0, 0, 0, 0, 0) as BOOL
    }

    unsafe fn call_get_identity(cookie: *mut c_void, out: *mut *mut c_void) -> HRESULT {
        let f = interface::method(cookie, 5).unwrap();
        crate::call_guest8(f, cookie as u64, out as u64, 0, 0, 0, 0, 0, 0) as HRESULT
    }

    unsafe fn create_frozen_context() -> *mut c_void {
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
        // IObjContext::Freeze is slot 7.
        assert_eq!(call_slot0_void(ctx, 7), S_OK);
        ctx
    }

    #[test]
    fn validation_errors_and_forged_cookie_rejection() {
        std::thread::spawn(|| unsafe {
            let mut srv = new_server();
            let srv_ptr = (&mut *srv as *mut TestServer).cast::<c_void>();

            // Invalid/null arguments before COM init.
            assert_eq!(CoDeactivateObject(srv_ptr, null_mut()), E_POINTER);
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(CoDeactivateObject(null_mut(), &mut out), E_INVALIDARG);
            assert!(out.is_null());

            // Valid IUnknown while COM is uninitialized -> CO_E_OBJNOTCONNECTED.
            out = 1usize as *mut c_void;
            assert_eq!(CoDeactivateObject(srv_ptr, &mut out), CO_E_OBJNOTCONNECTED);
            assert!(out.is_null());

            // Failing QI(IID_IUnknown) -> E_UNEXPECTED.
            srv.fail_unk_qi.store(true, Ordering::Release);
            out = 1usize as *mut c_void;
            assert_eq!(CoDeactivateObject(srv_ptr, &mut out), E_UNEXPECTED);
            assert!(out.is_null());
            srv.fail_unk_qi.store(false, Ordering::Release);

            // CoReactivateObject null / non-cookie / forged cookie checks.
            assert_eq!(CoReactivateObject(null_mut(), srv_ptr), E_INVALIDARG);
            assert_eq!(CoReactivateObject(srv_ptr, null_mut()), E_INVALIDARG);
            assert_eq!(CoReactivateObject(srv_ptr, srv_ptr), E_INVALIDARG);

            let forged_vtbl = register_vtable_once(&FORGED_VTBL, || {
                [
                    forged_qi as *const () as usize,
                    forged_add_ref as *const () as usize,
                    forged_release as *const () as usize,
                ]
            });
            let mut forged = Box::new(ForgedCookie {
                vtbl: forged_vtbl,
                refs: AtomicU32::new(1),
            });
            let forged_ptr = (&mut *forged as *mut ForgedCookie).cast::<c_void>();
            assert_eq!(CoReactivateObject(srv_ptr, forged_ptr), E_INVALIDARG);
            assert_eq!(forged.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv.refs.load(Ordering::Acquire), 1);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn full_jita_deactivate_reactivate_proxy_rebind_and_zombie_lifecycle() {
        std::thread::spawn(|| unsafe {
            let id_before = registry_counts();
            let wrap_before = wrapper_registry_counts();

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut def_tok = 0usize;
            assert_eq!(CoGetContextToken(&mut def_tok), S_OK);
            assert_ne!(def_tok, 0);

            let ctx1 = create_frozen_context();
            let ctx2 = create_frozen_context();

            let ctrl = Arc::new(StubControl::default());
            let mut psf = new_ps_factory(Arc::clone(&ctrl));
            let mut reg_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    (&CLSID_TEST_PS as *const Guid).cast(),
                    (&mut *psf as *mut TestPsFactory).cast(),
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut reg_cookie,
                ),
                S_OK
            );
            assert_eq!(CoRegisterPSClsid(&IID_TEST_PING, &CLSID_TEST_PS), S_OK);

            let mut srv1 = new_server();
            let mut srv2 = new_server();
            let mut srv3 = new_server();
            let mut srv_other = new_server();
            let srv1_ptr = (&mut *srv1 as *mut TestServer).cast::<c_void>();
            let srv2_ptr = (&mut *srv2 as *mut TestServer).cast::<c_void>();
            let srv3_ptr = (&mut *srv3 as *mut TestServer).cast::<c_void>();
            let srv_other_ptr = (&mut *srv_other as *mut TestServer).cast::<c_void>();

            // Wrap srv1 in ctx1 for IID_TEST_PING (creates wrapper + proxy + stub).
            let mut proxy: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv1_ptr, ctx1, &IID_TEST_PING, &mut proxy),
                S_OK
            );
            assert!(!proxy.is_null());

            // Acquire the wrapper IUnknown as well.
            let mut wrapper: *mut c_void = null_mut();
            assert_eq!(com_call_qi(proxy, &IID_ISTD_WRAPPER, &mut wrapper), S_OK);
            assert!(!wrapper.is_null());

            // Pre-deactivation proxy call dispatches to srv1 inside ctx1.
            assert_eq!(call_slot0_void(proxy, 3), S_OK);
            assert_eq!(srv1.ping_count.load(Ordering::Acquire), 1);
            assert_eq!(srv1.ping_ctx.load(Ordering::Acquire), ctx1 as usize);

            // Wrong context (default context) cannot deactivate srv1.
            let mut bad_cookie: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CoDeactivateObject(srv1_ptr, &mut bad_cookie),
                CO_E_OBJNOTCONNECTED
            );
            assert!(bad_cookie.is_null());

            // Enter ctx1 and deactivate via unaligned output buffer.
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut raw_cookie = [0xA5u8; 10];
            assert_eq!(
                CoDeactivateObject(
                    srv1_ptr,
                    raw_cookie.as_mut_ptr().add(1).cast::<*mut c_void>()
                ),
                S_OK
            );
            assert_eq!(raw_cookie[0], 0xA5);
            assert_eq!(raw_cookie[9], 0xA5);
            let cookie = raw_cookie
                .as_ptr()
                .add(1)
                .cast::<*mut c_void>()
                .read_unaligned();
            assert!(!cookie.is_null());

            // COM released all wrapper + stub refs on srv1 (only caller ref remains).
            assert_eq!(srv1.refs.load(Ordering::Acquire), 1);

            // Second deactivate in ctx1 fails because srv1 was removed from CPIDTable.
            let mut dup_cookie: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CoDeactivateObject(srv1_ptr, &mut dup_cookie),
                CO_E_OBJNOTCONNECTED
            );
            assert!(dup_cookie.is_null());

            // Inspect CIDObject via IID_IComObjIdentity & IID_IStdIDObject.
            let mut id_iface: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(cookie, &IID_ICOM_OBJ_IDENTITY, &mut id_iface),
                S_OK
            );
            assert_eq!(id_iface, cookie);
            com_call_release(id_iface);

            let mut std_id_iface: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(cookie, &IID_ISTD_ID_OBJECT, &mut std_id_iface),
                S_OK
            );
            assert_eq!(std_id_iface, cookie);
            com_call_release(std_id_iface);

            let mut no_iface: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_qi(cookie, &IID_TEST_OTHER, &mut no_iface),
                E_NOINTERFACE
            );
            assert!(no_iface.is_null());

            assert_ne!(call_is_server(cookie), 0);
            assert_ne!(call_is_deactivated(cookie), 0);
            assert_eq!(call_get_identity(cookie, null_mut()), E_INVALIDARG);
            let mut cur_id: *mut c_void = 1usize as *mut c_void;
            assert_eq!(call_get_identity(cookie, &mut cur_id), CO_E_OBJNOTCONNECTED);
            assert!(cur_id.is_null());

            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            assert_eq!(popped, ctx1);
            com_call_release(popped);

            // While deactivated: proxy call fails (stub disconnected), custom QI fails,
            // wrapper's own IStdWrapper QI still succeeds, and wrong-context reactivate fails.
            assert_eq!(call_slot0_void(proxy, 3), RPC_E_DISCONNECTED);
            let mut qi_other: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                com_call_qi(wrapper, &IID_TEST_OTHER, &mut qi_other),
                RPC_E_DISCONNECTED
            );
            assert!(qi_other.is_null());
            let mut qi_wrap: *mut c_void = null_mut();
            assert_eq!(com_call_qi(wrapper, &IID_ISTD_WRAPPER, &mut qi_wrap), S_OK);
            assert_eq!(qi_wrap, wrapper);
            com_call_release(qi_wrap);

            assert_eq!(CoReactivateObject(srv2_ptr, cookie), E_FAIL);

            // Wrong service domain (ctx2) also fails CoReactivateObject with E_FAIL.
            assert_eq!(CoPushServiceDomain(ctx2), S_OK);
            assert_eq!(CoReactivateObject(srv2_ptr, cookie), E_FAIL);
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);

            // Wrap srv_other in ctx1 so (srv_other, ctx1) already exists in CPIDTable.
            let mut other_wrap: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv_other_ptr, ctx1, &IID_IUnknown, &mut other_wrap),
                S_OK
            );

            // Re-enter ctx1: duplicate key fails E_INVALIDARG without corrupting cookie.
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            assert_eq!(CoReactivateObject(srv_other_ptr, cookie), E_INVALIDARG);
            assert_ne!(call_is_deactivated(cookie), 0);

            // Failing QI(IUnknown) on pUnk -> E_UNEXPECTED without corrupting cookie.
            srv2.fail_unk_qi.store(true, Ordering::Release);
            assert_eq!(CoReactivateObject(srv2_ptr, cookie), E_UNEXPECTED);
            srv2.fail_unk_qi.store(false, Ordering::Release);
            assert_ne!(call_is_deactivated(cookie), 0);

            // Reactivate with srv2 -> S_OK, cookie becomes active and reports srv2.
            assert_eq!(CoReactivateObject(srv2_ptr, cookie), S_OK);
            assert_eq!(ctrl.connects.load(Ordering::Acquire), 1);
            assert!(ctrl.disconnects.load(Ordering::Acquire) >= 1);
            assert_eq!(call_is_deactivated(cookie), 0);
            assert_eq!(call_get_identity(cookie, &mut cur_id), S_OK);
            assert_eq!(cur_id, srv2_ptr);
            com_call_release(cur_id);

            // Double reactivate on already-active cookie fails with E_FAIL.
            assert_eq!(CoReactivateObject(srv3_ptr, cookie), E_FAIL);

            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);

            // Calling the EXISTING proxy now dispatches to srv2 inside ctx1!
            assert_eq!(call_slot0_void(proxy, 3), S_OK);
            assert_eq!(srv1.ping_count.load(Ordering::Acquire), 1);
            assert_eq!(srv2.ping_count.load(Ordering::Acquire), 1);
            assert_eq!(srv2.ping_ctx.load(Ordering::Acquire), ctx1 as usize);

            // CoCreateObjectInContext(srv2, ctx1) reuses the exact same live wrapper.
            let mut w2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv2_ptr, ctx1, &IID_IUnknown, &mut w2),
                S_OK
            );
            assert_eq!(w2, wrapper);
            com_call_release(w2);

            // Second JITA cycle deactivates srv2 and returns the same CIDObject identity.
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie2: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv2_ptr, &mut cookie2), S_OK);
            assert_eq!(cookie2, cookie);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);

            // Release wrapper + proxy while deactivated -> zombies cookie, no double-release!
            com_call_release(wrapper);
            com_call_release(proxy);
            com_call_release(other_wrap);
            assert_eq!(srv1.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv_other.refs.load(Ordering::Acquire), 1);

            // Zombied cookie rejects CoReactivateObject and GetIdentity with CO_E_OBJNOTCONNECTED.
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            assert_eq!(CoReactivateObject(srv3_ptr, cookie), CO_E_OBJNOTCONNECTED);
            assert_eq!(call_get_identity(cookie, &mut cur_id), CO_E_OBJNOTCONNECTED);
            assert!(cur_id.is_null());
            assert_eq!(srv3.refs.load(Ordering::Acquire), 1);
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);

            com_call_release(cookie2);
            com_call_release(cookie);
            assert_eq!(CoRevokeClassObject(reg_cookie), S_OK);
            com_call_release(ctx2);
            com_call_release(ctx1);
            CoUninitialize();
            assert_eq!(psf.refs.load(Ordering::Acquire), 1);
            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn secondary_interface_canonicalization_and_reentrant_release_safety() {
        std::thread::spawn(|| unsafe {
            let id_before = registry_counts();
            let wrap_before = wrapper_registry_counts();

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let ctx1 = create_frozen_context();

            // 1. Secondary interface pointers canonicalize to IUnknown on deactivate/reactivate.
            let mut srv1 = new_server();
            let mut srv2 = new_server();
            let srv1_sec = std::ptr::addr_of_mut!(srv1.vtbl_ping) as *mut c_void;
            let srv2_sec = std::ptr::addr_of_mut!(srv2.vtbl_ping) as *mut c_void;
            let srv2_canon = (&mut *srv2 as *mut TestServer).cast::<c_void>();

            let mut wrap: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv1_sec, ctx1, &IID_IUnknown, &mut wrap),
                S_OK
            );
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv1_sec, &mut cookie), S_OK);
            assert!(!cookie.is_null());
            assert_eq!(srv1.refs.load(Ordering::Acquire), 1);

            assert_eq!(CoReactivateObject(srv2_sec, cookie), S_OK);
            let mut id: *mut c_void = null_mut();
            assert_eq!(call_get_identity(cookie, &mut id), S_OK);
            assert_eq!(id, srv2_canon);
            com_call_release(id);
            com_call_release(cookie);

            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            com_call_release(wrap);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);

            // 2. Reentrant CoDeactivateObject + IMarshal::DisconnectObject inside server Release()
            //    must neither deadlock nor UAF, and leaves cookie cleanly zombied.
            let mut srv_reent = new_server();
            let srv_reent_ptr = (&mut *srv_reent as *mut TestServer).cast::<c_void>();
            let mut wrap2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv_reent_ptr, ctx1, &IID_IUnknown, &mut wrap2),
                S_OK
            );
            srv_reent
                .reenter_disconnect_wrapper
                .store(wrap2 as usize, Ordering::Release);

            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie2: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv_reent_ptr, &mut cookie2), S_OK);
            assert!(!cookie2.is_null());
            assert_eq!(
                *srv_reent.reenter_deactivate_hr.lock().unwrap(),
                Some(CO_E_OBJNOTCONNECTED)
            );
            // Because the reentrant callback disconnected wrap2, cookie2 is zombied.
            assert_eq!(
                CoReactivateObject(srv2_canon, cookie2),
                CO_E_OBJNOTCONNECTED
            );
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);

            com_call_release(cookie2);
            com_call_release(wrap2);
            assert_eq!(srv_reent.refs.load(Ordering::Acquire), 1);

            // 3. Apartment teardown zombies live cookies even across CoUninitialize.
            let mut srv_apt = new_server();
            let srv_apt_ptr = (&mut *srv_apt as *mut TestServer).cast::<c_void>();
            let mut wrap3: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv_apt_ptr, ctx1, &IID_IUnknown, &mut wrap3),
                S_OK
            );
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie3: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv_apt_ptr, &mut cookie3), S_OK);
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            com_call_release(ctx1);
            CoUninitialize();

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(CoReactivateObject(srv2_canon, cookie3), CO_E_OBJNOTCONNECTED);
            let mut id3: *mut c_void = 1usize as *mut c_void;
            assert_eq!(call_get_identity(cookie3, &mut id3), CO_E_OBJNOTCONNECTED);
            assert!(id3.is_null());
            com_call_release(cookie3);
            com_call_release(wrap3);
            assert_eq!(srv_apt.refs.load(Ordering::Acquire), 1);
            CoUninitialize();

            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn cookie_ownership_over_release_no_resurrection_and_spliced_vtable_rejection() {
        std::thread::spawn(|| unsafe {
            let id_before = registry_counts();
            let wrap_before = wrapper_registry_counts();

            assert_eq!(size_of::<IdObjectShell>(), size_of::<usize>());
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let ctx1 = create_frozen_context();

            let mut srv1 = new_server();
            let mut srv2 = new_server();
            let srv1_ptr = (&mut *srv1 as *mut TestServer).cast::<c_void>();
            let srv2_ptr = (&mut *srv2 as *mut TestServer).cast::<c_void>();

            // 1. Over-releasing a cookie while active must not steal wrapper ownership
            //    or allow resurrection via stale cookie pointers.
            let mut wrap: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv1_ptr, ctx1, &IID_IUnknown, &mut wrap),
                S_OK
            );
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv1_ptr, &mut cookie), S_OK);
            assert!(!cookie.is_null());
            assert_eq!(CoReactivateObject(srv2_ptr, cookie), S_OK);

            // Release caller's sole external cookie ref -> 0, then hostile over-release -> 0.
            assert_eq!(com_call_release(cookie), 0);
            assert_eq!(com_call_release(cookie), 0);
            assert_eq!(com_call_add_ref(cookie), 0);
            let mut qi_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(com_call_qi(cookie, &IID_IUnknown, &mut qi_out), E_INVALIDARG);
            assert!(qi_out.is_null());
            assert_eq!(call_is_server(cookie), 0);
            assert_eq!(call_is_deactivated(cookie), 0);
            let mut id_out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(call_get_identity(cookie, &mut id_out), E_INVALIDARG);
            assert!(id_out.is_null());
            assert_eq!(CoReactivateObject(srv1_ptr, cookie), E_INVALIDARG);

            // Wrapper's private ownership is still intact: a new CoDeactivateObject re-issues
            // the same CIDObject identity cleanly.
            let mut cookie2: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv2_ptr, &mut cookie2), S_OK);
            assert_eq!(cookie2, cookie);
            assert_ne!(call_is_deactivated(cookie2), 0);

            // Releasing cookie2 while deactivated, then releasing wrapper, must leave zero
            // stale wrapper IDs or entries.
            assert_eq!(com_call_release(cookie2), 0);
            assert_eq!(com_call_release(cookie2), 0);
            assert_eq!(CoReactivateObject(srv1_ptr, cookie2), E_INVALIDARG);

            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            com_call_release(wrap);

            // Dead cookie cannot resurrect after wrapper release either.
            assert_eq!(id_obj_add_ref(cookie2.cast()), 0);
            assert_eq!(id_obj_release(cookie2.cast()), 0);
            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);

            // 2. Spliced internal CIDObject vtable & non-executable data vtables are rejected.
            let mut spliced_vtbl = [
                id_obj_qi as *const () as usize,
                id_obj_add_ref as *const () as usize,
                id_obj_release as *const () as usize,
            ];
            let mut spliced_obj: *mut usize = spliced_vtbl.as_mut_ptr();
            let mut non_exec_buf = [0xC3u8; 16];
            let mut bad_vtbl = [
                non_exec_buf.as_mut_ptr() as usize,
                non_exec_buf.as_mut_ptr() as usize,
                non_exec_buf.as_mut_ptr() as usize,
            ];
            let mut bad_obj: *mut usize = bad_vtbl.as_mut_ptr();

            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CoDeactivateObject((&mut spliced_obj as *mut *mut usize).cast(), &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            out = 1usize as *mut c_void;
            assert_eq!(
                CoDeactivateObject((&mut bad_obj as *mut *mut usize).cast(), &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(
                CoReactivateObject(srv1_ptr, (&mut spliced_obj as *mut *mut usize).cast()),
                E_INVALIDARG
            );
            assert_eq!(
                CoReactivateObject(srv1_ptr, (&mut bad_obj as *mut *mut usize).cast()),
                E_INVALIDARG
            );

            com_call_release(ctx1);
            CoUninitialize();
            assert_eq!(srv1.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);
            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn output_revalidation_and_rollback_across_callbacks() {
        std::thread::spawn(|| unsafe {
            let id_before = registry_counts();
            let wrap_before = wrapper_registry_counts();

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let ctx1 = create_frozen_context();
            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());

            let mut srv1 = new_server();
            let mut srv2 = new_server();
            let srv1_ptr = (&mut *srv1 as *mut TestServer).cast::<c_void>();
            let srv2_ptr = (&mut *srv2 as *mut TestServer).cast::<c_void>();

            let mut wrap: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv1_ptr, ctx1, &IID_IUnknown, &mut wrap),
                S_OK
            );
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv1_ptr, &mut cookie), S_OK);
            assert_eq!(CoReactivateObject(srv2_ptr, cookie), S_OK);

            // 1. GetIdentity output page flipped PAGE_READONLY during server AddRef():
            //    must return E_POINTER and roll back the caller's AddRef!
            let refs_before = srv2.refs.load(Ordering::Acquire);
            srv2.protect_readonly_on_addref
                .store(page as usize, Ordering::Release);
            assert_eq!(call_get_identity(cookie, page.cast()), E_POINTER);
            assert_eq!(srv2.refs.load(Ordering::Acquire), refs_before);

            let mut old = 0u32;
            assert_ne!(VirtualProtect(page, 4096, PAGE_READWRITE, &mut old), 0);

            // 2. CoDeactivateObject output page flipped PAGE_READONLY during server Release():
            //    must return E_POINTER without crashing and roll back the new cookie ref!
            com_call_release(cookie);
            srv2.protect_readonly_on_release
                .store(page as usize, Ordering::Release);
            assert_eq!(CoDeactivateObject(srv2_ptr, page.cast()), E_POINTER);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);

            assert_ne!(VirtualProtect(page, 4096, PAGE_READWRITE, &mut old), 0);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);

            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            com_call_release(wrap);
            com_call_release(ctx1);
            CoUninitialize();

            assert_eq!(srv1.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);
            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn reactivation_partial_failure_rollback_and_reentrant_connect_safety() {
        std::thread::spawn(|| unsafe {
            let id_before = registry_counts();
            let wrap_before = wrapper_registry_counts();

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let ctx1 = create_frozen_context();
            let ctrl = Arc::new(StubControl::default());
            let mut psf = new_ps_factory(Arc::clone(&ctrl));
            let mut reg_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    (&CLSID_TEST_PS as *const Guid).cast(),
                    (&mut *psf as *mut TestPsFactory).cast(),
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut reg_cookie,
                ),
                S_OK
            );
            assert_eq!(CoRegisterPSClsid(&IID_TEST_PING, &CLSID_TEST_PS), S_OK);

            // 1. Partial failure rollback: QI(IID_TEST_PING) fails, then Stub::Connect fails.
            let mut srv1 = new_server();
            let mut srv_no_ping = new_server();
            srv_no_ping.fail_ping_qi.store(true, Ordering::Release);
            let mut srv2 = new_server();
            let srv1_ptr = (&mut *srv1 as *mut TestServer).cast::<c_void>();
            let srv_no_ping_ptr = (&mut *srv_no_ping as *mut TestServer).cast::<c_void>();
            let srv2_ptr = (&mut *srv2 as *mut TestServer).cast::<c_void>();

            let mut proxy: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv1_ptr, ctx1, &IID_TEST_PING, &mut proxy),
                S_OK
            );
            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv1_ptr, &mut cookie), S_OK);

            // QI(IID_TEST_PING) fails -> clean rollback, cookie stays deactivated, zero ref leak.
            assert_eq!(CoReactivateObject(srv_no_ping_ptr, cookie), E_NOINTERFACE);
            assert_eq!(srv_no_ping.refs.load(Ordering::Acquire), 1);
            assert_ne!(call_is_deactivated(cookie), 0);

            // Stub::Connect fails -> clean rollback, cookie stays deactivated, zero ref leak.
            ctrl.fail_next_connect.store(true, Ordering::Release);
            assert_eq!(CoReactivateObject(srv2_ptr, cookie), E_FAIL);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);
            assert_ne!(call_is_deactivated(cookie), 0);

            // Retry with valid srv2 succeeds and rebinds the existing proxy!
            assert_eq!(CoReactivateObject(srv2_ptr, cookie), S_OK);
            assert_eq!(call_is_deactivated(cookie), 0);

            let mut popped: *mut c_void = null_mut();
            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            assert_eq!(call_slot0_void(proxy, 3), S_OK);
            assert_eq!(srv2.ping_count.load(Ordering::Acquire), 1);
            com_call_release(cookie);
            com_call_release(proxy);
            assert_eq!(srv1.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv2.refs.load(Ordering::Acquire), 1);

            // 2. Reentrant DisconnectObject + cookie double-Release inside Stub::Connect:
            //    transition pin keeps cookie alive, commit aborts & rolls back cleanly.
            let mut srv3 = new_server();
            let mut srv4 = new_server();
            let srv3_ptr = (&mut *srv3 as *mut TestServer).cast::<c_void>();
            let srv4_ptr = (&mut *srv4 as *mut TestServer).cast::<c_void>();

            let mut proxy2: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv3_ptr, ctx1, &IID_TEST_PING, &mut proxy2),
                S_OK
            );
            let mut wrap2: *mut c_void = null_mut();
            assert_eq!(com_call_qi(proxy2, &IID_ISTD_WRAPPER, &mut wrap2), S_OK);

            assert_eq!(CoPushServiceDomain(ctx1), S_OK);
            let mut cookie2: *mut c_void = null_mut();
            assert_eq!(CoDeactivateObject(srv3_ptr, &mut cookie2), S_OK);

            ctrl.reenter_disconnect_wrapper
                .store(wrap2 as usize, Ordering::Release);
            ctrl.reenter_release_cookie
                .store(cookie2 as usize, Ordering::Release);
            assert_eq!(CoReactivateObject(srv4_ptr, cookie2), CO_E_OBJNOTCONNECTED);
            assert_eq!(srv4.refs.load(Ordering::Acquire), 1);

            assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
            com_call_release(popped);
            com_call_release(wrap2);
            assert_eq!(call_slot0_void(proxy2, 3), RPC_E_DISCONNECTED);
            com_call_release(proxy2);
            assert_eq!(srv3.refs.load(Ordering::Acquire), 1);
            assert_eq!(srv4.refs.load(Ordering::Acquire), 1);

            assert_eq!(CoRevokeClassObject(reg_cookie), S_OK);
            com_call_release(ctx1);
            CoUninitialize();
            assert_eq!(psf.refs.load(Ordering::Acquire), 1);
            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn bounded_identity_count_and_atomic_overflow_rollback() {
        std::thread::spawn(|| unsafe {
            let id_before = registry_counts();
            let wrap_before = wrapper_registry_counts();

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let ctx1 = create_frozen_context();

            // Fill light187::REGISTRY to MAX_ID_OBJECTS with zombied cookies (so WRAPPERS
            // is completely empty while REGISTRY is at capacity).
            let to_fill = MAX_ID_OBJECTS.saturating_sub(id_before.0);
            let mut srv = new_server();
            let srv_ptr = (&mut *srv as *mut TestServer).cast::<c_void>();
            let mut cookies: Vec<*mut c_void> = Vec::with_capacity(to_fill);

            for _ in 0..to_fill {
                let mut w: *mut c_void = null_mut();
                assert_eq!(
                    CoCreateObjectInContext(srv_ptr, ctx1, &IID_IUnknown, &mut w),
                    S_OK
                );
                assert_eq!(CoPushServiceDomain(ctx1), S_OK);
                let mut c: *mut c_void = null_mut();
                assert_eq!(CoDeactivateObject(srv_ptr, &mut c), S_OK);
                assert!(!c.is_null());
                let mut popped: *mut c_void = null_mut();
                assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
                com_call_release(popped);
                com_call_release(w);
                cookies.push(c);
            }

            assert_eq!(registry_counts().0, MAX_ID_OBJECTS);
            assert_eq!(wrapper_registry_counts(), wrap_before);

            // Next wrapper creation must fail atomically with E_OUTOFMEMORY and leave
            // zero orphaned wrappers or leaked server refs!
            let mut overflow_w: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_IUnknown, &mut overflow_w),
                E_OUTOFMEMORY
            );
            assert!(overflow_w.is_null());
            assert_eq!(srv.refs.load(Ordering::Acquire), 1);
            assert_eq!(wrapper_registry_counts(), wrap_before);

            // Releasing one zombied cookie restores capacity immediately.
            if let Some(one) = cookies.pop() {
                com_call_release(one);
            }
            let mut recovered_w: *mut c_void = null_mut();
            assert_eq!(
                CoCreateObjectInContext(srv_ptr, ctx1, &IID_IUnknown, &mut recovered_w),
                S_OK
            );
            assert!(!recovered_w.is_null());
            com_call_release(recovered_w);

            for c in cookies {
                com_call_release(c);
            }
            com_call_release(ctx1);
            CoUninitialize();

            assert_eq!(srv.refs.load(Ordering::Acquire), 1);
            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn concurrent_lifecycle_and_registry_coordination_race_stress() {
        std::thread::spawn(|| unsafe {
            let id_before = registry_counts();
            let wrap_before = wrapper_registry_counts();

            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let apt = current_apartment_id().unwrap();
            let ctx1 = create_frozen_context();

            // 1. Concurrent CoDeactivateObject vs Release(wrapper) vs uninitialize_apartment:
            //    no deadlock, no UAF, and zero stale wrapper IDs remain afterward.
            for _ in 0..24 {
                let mut srv = new_server();
                let srv_ptr = (&mut *srv as *mut TestServer).cast::<c_void>();
                let mut wrap: *mut c_void = null_mut();
                assert_eq!(
                    CoCreateObjectInContext(srv_ptr, ctx1, &IID_IUnknown, &mut wrap),
                    S_OK
                );
                let wrap_addr = wrap as usize;
                let barrier = Arc::new(Barrier::new(3));

                let b1 = Arc::clone(&barrier);
                let t1 = std::thread::spawn(move || {
                    b1.wait();
                    com_call_release(wrap_addr as *mut c_void);
                });

                let b2 = Arc::clone(&barrier);
                let t2 = std::thread::spawn(move || {
                    b2.wait();
                    uninitialize_apartment(apt);
                });

                assert_eq!(CoPushServiceDomain(ctx1), S_OK);
                barrier.wait();
                let mut cookie: *mut c_void = null_mut();
                let hr = CoDeactivateObject(srv_ptr, &mut cookie);
                t1.join().unwrap();
                t2.join().unwrap();
                let mut popped: *mut c_void = null_mut();
                assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
                com_call_release(popped);

                if hr == S_OK {
                    assert!(!cookie.is_null());
                    com_call_release(cookie);
                } else {
                    assert!(cookie.is_null());
                }
                assert_eq!(srv.refs.load(Ordering::Acquire), 1);
            }

            // 2. Concurrent GetIdentity racing with CoDeactivateObject: Arc<CheckedComRef>
            //    keeps every returned server pointer valid for Release.
            for _ in 0..24 {
                let mut srv = new_server();
                let srv_ptr = (&mut *srv as *mut TestServer).cast::<c_void>();
                let mut wrap: *mut c_void = null_mut();
                assert_eq!(
                    CoCreateObjectInContext(srv_ptr, ctx1, &IID_IUnknown, &mut wrap),
                    S_OK
                );
                assert_eq!(CoPushServiceDomain(ctx1), S_OK);
                let mut cookie: *mut c_void = null_mut();
                assert_eq!(CoDeactivateObject(srv_ptr, &mut cookie), S_OK);
                assert_eq!(CoReactivateObject(srv_ptr, cookie), S_OK);

                let cookie_addr = cookie as usize;
                let barrier = Arc::new(Barrier::new(2));
                let b1 = Arc::clone(&barrier);
                let t1 = std::thread::spawn(move || {
                    b1.wait();
                    for _ in 0..32 {
                        let mut id_out: *mut c_void = null_mut();
                        if call_get_identity(cookie_addr as *mut c_void, &mut id_out) == S_OK {
                            assert!(!id_out.is_null());
                            com_call_release(id_out);
                        }
                    }
                });

                barrier.wait();
                let mut cookie2: *mut c_void = null_mut();
                assert_eq!(CoDeactivateObject(srv_ptr, &mut cookie2), S_OK);
                assert_eq!(cookie2, cookie);
                t1.join().unwrap();

                let mut popped: *mut c_void = null_mut();
                assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
                com_call_release(popped);
                com_call_release(cookie2);
                com_call_release(cookie);
                com_call_release(wrap);
                assert_eq!(srv.refs.load(Ordering::Acquire), 1);
            }

            // 3. Concurrent CoReactivateObject vs Release(wrapper): no diverged keys or
            //    stale wrapper IDs.
            for _ in 0..24 {
                let mut srv1 = new_server();
                let mut srv2 = new_server();
                let srv1_ptr = (&mut *srv1 as *mut TestServer).cast::<c_void>();
                let srv2_ptr = (&mut *srv2 as *mut TestServer).cast::<c_void>();
                let mut wrap: *mut c_void = null_mut();
                assert_eq!(
                    CoCreateObjectInContext(srv1_ptr, ctx1, &IID_IUnknown, &mut wrap),
                    S_OK
                );
                assert_eq!(CoPushServiceDomain(ctx1), S_OK);
                let mut cookie: *mut c_void = null_mut();
                assert_eq!(CoDeactivateObject(srv1_ptr, &mut cookie), S_OK);

                let wrap_addr = wrap as usize;
                let barrier = Arc::new(Barrier::new(2));
                let b1 = Arc::clone(&barrier);
                let t1 = std::thread::spawn(move || {
                    b1.wait();
                    com_call_release(wrap_addr as *mut c_void);
                });

                barrier.wait();
                let _ = CoReactivateObject(srv2_ptr, cookie);
                t1.join().unwrap();

                let mut popped: *mut c_void = null_mut();
                assert_eq!(CoPopServiceDomain(&mut popped), S_OK);
                com_call_release(popped);
                com_call_release(cookie);
                assert_eq!(srv1.refs.load(Ordering::Acquire), 1);
                assert_eq!(srv2.refs.load(Ordering::Acquire), 1);
            }

            com_call_release(ctx1);
            CoUninitialize();
            assert_eq!(registry_counts(), id_before);
            assert_eq!(wrapper_registry_counts(), wrap_before);
        })
        .join()
        .unwrap();
    }
}
