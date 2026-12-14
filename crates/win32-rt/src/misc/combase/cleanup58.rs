//! Verified guest-local retail Windows 10 x64 `combase.dll` object disconnect
//! callback exports replacing Wine 12 stub entries in `db/wine12_exports.tsv`:
//! `InternalCoRegisterDisconnectCallback` and
//! `InternalCoUnregisterDisconnectCallback`.
//!
//! # Factual ABI & behavior evidence
//! Static read-only inspection of retail Windows 10 x64 `combase.dll`
//! (`llvm-objdump -d --x86-asm-syntax=intel`) corroborated with retail
//! `ole32.dll` delay-load caller (`api-ms-win-core-com-private-l1-1-0.dll`
//! callsite RVA `0x01c955` and unregister callsites `0x01b088`, `0x01c80a`,
//! `0x03f503`):
//!
//! - `InternalCoRegisterDisconnectCallback` (retail `combase.dll` `#483`,
//!   thunk RVA `0x17b940` -> body RVA `0x16c424..0x16c4e0`, helper
//!   `CStdMarshal::RegisterDisconnectCallback` RVA `0x16c4e8..0x16c5c1`):
//!   `HRESULT WINAPI InternalCoRegisterDisconnectCallback(IUnknown *pUnk,
//!    DWORD dwFlags, void *pCallback, void *pvCookie, void **ppRegistration)`.
//!   - Calls `CoGetStandardMarshal(&IID_IUnknown, pUnk, MSHCTX_NOSHAREDMEM (1),
//!     NULL, dwFlags, &pMarshal)` (RVA `0x0a0170`), which:
//!     - Rejects invalid `dwFlags` bits (`dwFlags & 0x7ff8_ffc0 != 0`) with
//!       `E_INVALIDARG` (`0x80070057`, RVA `0x0a01da`).
//!     - Requires an initialized COM apartment (`CO_E_NOTINITIALIZED` /
//!       `0x800401F0`, RVA `0x0a01ea`).
//!     - Rejects objects supporting `IID_INoMarshal`
//!       (`{ecc8691b-c1db-4dc0-855e-65f6c551af49}`) with `CO_E_NOT_SUPPORTED`
//!       (`0x80004021`, RVA `0x0a0209..0x0a05a1`).
//!     - For `pUnk == NULL`, produces a client-side standard identity
//!       (`SMFLAGS_CLIENT_SIDE = 0x1`), which `RegisterDisconnectCallback`
//!       rejects with `E_UNEXPECTED` (`0x8000FFFF`, RVA `0x16c500`).
//!   - Queries `IID_IStdIdentity` (`{0000001b-0000-0000-c000-000000000046}`)
//!     and calls `CStdMarshal::RegisterDisconnectCallback(pCallback, pvCookie,
//!     ppRegistration)`:
//!     - Rejects client-side (`0x1`) or disconnected/disconnecting (`0xa` =
//!       `SMFLAGS_DISCONNECTED | SMFLAGS_PENDINGDISCONNECT`) identities with
//!       `E_UNEXPECTED` (`0x8000FFFF`, RVA `0x16c500..0x16c51a`).
//!     - Allocates a 32-byte list node (`{ Flink, Blink, pCallback, pvCookie }`;
//!       `E_OUTOFMEMORY` on failure), invokes `pCallback->AddRef()` directly via
//!       vtable slot 1 (`+0x08`, no `QueryInterface`), prepends the node at the
//!       head of `CStdMarshal + 0xc0` under `gComLock` (LIFO order), and writes
//!       the opaque registration cookie to `*ppRegistration`.
//!
//! - `CStdMarshal::NotifyDisconnectCallbacks` (RVA `0x11e66c..0x11e786`,
//!   called from `CStdMarshal::DisconnectWorker` RVA `0x1864d3`, reached by
//!   `CoDisconnectObject` RVA `0x0907f0` -> `CStdMarshal::DisconnectObject`
//!   `0x08ffe0` and by apartment teardown):
//!   - Pops one node at a time from the head of `+0xc0` (LIFO) under lock,
//!     clears `node->pCallback = NULL`, self-links the node, releases the lock,
//!     invokes `pCallback->lpVtbl[3](pCallback, pvCookie)` (`+0x18`, ignoring
//!     its return value), and then invokes `pCallback->lpVtbl[2](pCallback)`
//!     (`Release`, `+0x10`) before re-acquiring the lock for the next node.
//!
//! - `InternalCoUnregisterDisconnectCallback` (retail `combase.dll` `#486`,
//!   RVA `0x172eb0..0x172f33`):
//!   `HRESULT WINAPI InternalCoUnregisterDisconnectCallback(void *pRegistration)`.
//!   - Rejects `pRegistration == NULL` with `E_INVALIDARG` (`0x80070057`).
//!   - Does not require COM to remain initialized on the calling thread.
//!   - Unlinks the node under lock (a safe no-op if already popped by
//!     `NotifyDisconnectCallbacks`), releases `pCallback` outside the lock only
//!     if not already fired, frees the registration handle, and returns `S_OK`.
//!
//! # Scope and limitations
//! - Tracks process-local guest COM objects by `(ApartmentId, canonical IUnknown)`
//!   (and cross-apartment disconnect for `IAgileObject` objects). No out-of-proc
//!   OXID/RPCSS rundown or client-side proxy `CStdIdentity` objects exist in
//!   this runtime.
//! - Uses an opaque handle table (rather than raw guest heap pointers) so
//!   unknown or double-unregistered cookies return `E_INVALIDARG` safely
//!   instead of risking use-after-free, while fired cookies remain valid until
//!   unregistered (bounded FIFO cap for abandoned cookies).
//! - Validates `ppRegistration` writability and callback vtable slots 1
//!   (`AddRef`), 2 (`Release`), and 3 (`OnDisconnect`) before every indirect
//!   call.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    current_apartment_id, interface, ole32, ApartmentId, CO_E_NOTINITIALIZED, CO_E_NOT_SUPPORTED,
    E_UNEXPECTED, IID_INoMarshal,
};
use crate::com::{IID_IAgileObject, IID_IUnknown};
use crate::misc::oleaut32::marshal::check;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex, MutexGuard};

/// Exact invalid-flag mask from retail `combase.dll!CoGetStandardMarshal`
/// (RVA `0x0a01da`: `test r12d, 0x7ff8ffc0; jne E_INVALIDARG`).
const MSHLFLAGS_INVALID_MASK: u32 = 0x7ff8_ffc0;

/// Upper bound on retained post-disconnect `Fired` cookies for callers that
/// never call `InternalCoUnregisterDisconnectCallback` after disconnect.
const MAX_FIRED_COOKIES: usize = 65_536;

struct Pending {
    owner: ApartmentId,
    canonical: usize,
    agile: bool,
    /// Guest or native COM callback interface pointer with +1 `AddRef` held by
    /// this registration until popped for dispatch or unregistered.
    callback: usize,
    /// Opaque 64-bit context value (`pvCookie`) forwarded as `rdx` to slot 3.
    context: usize,
}

enum Entry {
    Pending(Pending),
    Fired,
}

#[derive(Default)]
struct Registry {
    entries: HashMap<usize, Entry>,
    /// Insertion-ordered pending cookies; popped from the back for LIFO order
    /// matching retail `InsertHeadList` + head pop.
    order: Vec<usize>,
    fired_fifo: VecDeque<usize>,
    /// Active `notify_disconnect` nesting depth per `(ApartmentId, canonical)`.
    disconnecting: HashMap<(ApartmentId, usize), usize>,
    /// Active `notify_disconnect` nesting depth per `canonical` when agile
    /// callbacks are present.
    disconnecting_agile: HashMap<usize, usize>,
    /// Active `InternalCoRegisterDisconnectCallback` calls currently executing
    /// `pCallback->AddRef()` outside the lock, plus disconnect generations so a
    /// synchronous reentrant `CoDisconnectObject` inside `AddRef()` is caught.
    in_flight: HashMap<(ApartmentId, usize), usize>,
    in_flight_agile: HashMap<usize, usize>,
    disconnect_epoch: HashMap<(ApartmentId, usize), u64>,
    disconnect_epoch_agile: HashMap<usize, u64>,
    next_cookie: usize,
}

impl Registry {
    fn alloc_cookie(&mut self) -> usize {
        loop {
            self.next_cookie = self.next_cookie.wrapping_add(1);
            if self.next_cookie != 0 && !self.entries.contains_key(&self.next_cookie) {
                return self.next_cookie;
            }
        }
    }

    fn is_disconnecting(&self, apartment: ApartmentId, canonical: usize, agile: bool) -> bool {
        self.disconnecting.contains_key(&(apartment, canonical))
            || (agile && self.disconnecting_agile.contains_key(&canonical))
    }

    fn begin_in_flight(
        &mut self,
        apartment: ApartmentId,
        canonical: usize,
        agile: bool,
    ) -> (u64, u64) {
        let key = (apartment, canonical);
        *self.in_flight.entry(key).or_insert(0) += 1;
        let epoch = *self.disconnect_epoch.entry(key).or_insert(0);
        let agile_epoch = if agile {
            *self.in_flight_agile.entry(canonical).or_insert(0) += 1;
            *self.disconnect_epoch_agile.entry(canonical).or_insert(0)
        } else {
            0
        };
        (epoch, agile_epoch)
    }

    fn end_in_flight(&mut self, apartment: ApartmentId, canonical: usize, agile: bool) {
        let key = (apartment, canonical);
        if let Some(count) = self.in_flight.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                self.in_flight.remove(&key);
                self.disconnect_epoch.remove(&key);
            }
        }
        if agile {
            if let Some(count) = self.in_flight_agile.get_mut(&canonical) {
                *count -= 1;
                if *count == 0 {
                    self.in_flight_agile.remove(&canonical);
                    self.disconnect_epoch_agile.remove(&canonical);
                }
            }
        }
    }

    fn in_flight_epoch_unchanged(
        &self,
        apartment: ApartmentId,
        canonical: usize,
        agile: bool,
        epoch_before: u64,
        agile_epoch_before: u64,
    ) -> bool {
        let epoch_now = self
            .disconnect_epoch
            .get(&(apartment, canonical))
            .copied()
            .unwrap_or(0);
        if epoch_now != epoch_before {
            return false;
        }
        if agile {
            let agile_now = self
                .disconnect_epoch_agile
                .get(&canonical)
                .copied()
                .unwrap_or(0);
            if agile_now != agile_epoch_before {
                return false;
            }
        }
        true
    }

    fn insert_pending(&mut self, pending: Pending) -> Result<usize, HRESULT> {
        self.entries.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.order.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let cookie = self.alloc_cookie();
        self.entries.insert(cookie, Entry::Pending(pending));
        self.order.push(cookie);
        Ok(cookie)
    }

    fn remove_cookie(&mut self, cookie: usize) -> Option<Entry> {
        let entry = self.entries.remove(&cookie)?;
        if matches!(entry, Entry::Pending(_)) {
            if let Some(pos) = self.order.iter().rposition(|&c| c == cookie) {
                self.order.remove(pos);
            }
        }
        Some(entry)
    }

    fn mark_fired(&mut self, cookie: usize) -> Option<Entry> {
        let prev = self.entries.insert(cookie, Entry::Fired);
        self.fired_fifo.push_back(cookie);
        while self.fired_fifo.len() > MAX_FIRED_COOKIES {
            if let Some(oldest) = self.fired_fifo.pop_front() {
                if matches!(self.entries.get(&oldest), Some(Entry::Fired)) {
                    self.entries.remove(&oldest);
                }
            }
        }
        prev
    }

    fn pop_matching(&mut self, apartment: ApartmentId, canonical: usize) -> Option<Pending> {
        let idx = self.order.iter().rposition(|cookie| {
            matches!(
                self.entries.get(cookie),
                Some(Entry::Pending(p))
                    if p.canonical == canonical && (p.owner == apartment || p.agile)
            )
        })?;
        let cookie = self.order.remove(idx);
        match self.mark_fired(cookie) {
            Some(Entry::Pending(pending)) => Some(pending),
            _ => None,
        }
    }

    fn pop_apartment(&mut self, apartment: ApartmentId) -> Option<Pending> {
        let idx = self.order.iter().rposition(|cookie| {
            matches!(
                self.entries.get(cookie),
                Some(Entry::Pending(p)) if p.owner == apartment
            )
        })?;
        let cookie = self.order.remove(idx);
        match self.mark_fired(cookie) {
            Some(Entry::Pending(pending)) => Some(pending),
            _ => None,
        }
    }
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

struct InFlightGuard {
    apartment: ApartmentId,
    canonical: usize,
    agile: bool,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        registry().end_in_flight(self.apartment, self.canonical, self.agile);
    }
}

struct DisconnectGuard {
    apartment: ApartmentId,
    canonical: usize,
    agile: bool,
}

impl Drop for DisconnectGuard {
    fn drop(&mut self) {
        let mut reg = registry();
        let key = (self.apartment, self.canonical);
        if let Some(depth) = reg.disconnecting.get_mut(&key) {
            *depth -= 1;
            if *depth == 0 {
                reg.disconnecting.remove(&key);
            }
        }
        if self.agile {
            if let Some(depth) = reg.disconnecting_agile.get_mut(&self.canonical) {
                *depth -= 1;
                if *depth == 0 {
                    reg.disconnecting_agile.remove(&self.canonical);
                }
            }
        }
    }
}

unsafe fn validate_callback_slots(callback: *mut c_void) -> Result<usize, HRESULT> {
    if callback.is_null() {
        return Err(E_INVALIDARG);
    }
    let add_ref = interface::method(callback, 1)?;
    interface::method(callback, 2)?;
    interface::method(callback, 3)?;
    Ok(add_ref)
}

unsafe fn safe_on_disconnect(callback: usize, context: usize) {
    if let Ok(target) = interface::method(callback as *mut c_void, 3) {
        let _ = crate::call_guest8(target, callback as u64, context as u64, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn safe_release(callback: usize) {
    if let Ok(target) = interface::method(callback as *mut c_void, 2) {
        let _ = crate::call_guest8(target, callback as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// Retail `combase.dll` `#483` (thunk RVA `0x17b940` -> body RVA `0x16c424`):
/// `HRESULT WINAPI InternalCoRegisterDisconnectCallback(IUnknown *pUnk,
///  DWORD dwFlags, void *pCallback, void *pvCookie, void **ppRegistration)`.
pub unsafe extern "win64" fn InternalCoRegisterDisconnectCallback(
    object: *mut c_void,
    flags: u32,
    callback: *mut c_void,
    cookie_context: *mut c_void,
    out_registration: *mut *mut c_void,
) -> HRESULT {
    if check(out_registration.cast(), size_of::<*mut c_void>(), true).is_err() {
        return E_POINTER;
    }
    out_registration.write_unaligned(null_mut());

    if flags & MSHLFLAGS_INVALID_MASK != 0 {
        return E_INVALIDARG;
    }

    let Some(apartment) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }

    if object.is_null() {
        return E_UNEXPECTED;
    }

    if let Err(hr) = validate_callback_slots(callback) {
        return hr;
    }

    let canonical = match interface::query(object, &IID_IUnknown) {
        Ok(unk) => unk,
        Err(hr) => return hr,
    };

    match interface::query(object, &IID_INoMarshal) {
        Ok(_) => return CO_E_NOT_SUPPORTED,
        Err(E_NOINTERFACE) => {}
        Err(hr) => return hr,
    }

    let agile = match interface::query(object, &IID_IAgileObject) {
        Ok(_) => true,
        Err(E_NOINTERFACE) => false,
        Err(hr) => return hr,
    };

    if current_apartment_id() != Some(apartment) || ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }

    // Re-validate callback vtable slots after object QueryInterface calls.
    let add_ref_target = match validate_callback_slots(callback) {
        Ok(target) => target,
        Err(hr) => return hr,
    };

    let canonical_addr = canonical.as_usize();
    let (epoch_before, agile_epoch_before) = {
        let mut reg = registry();
        if reg.is_disconnecting(apartment, canonical_addr, agile) {
            return E_UNEXPECTED;
        }
        reg.begin_in_flight(apartment, canonical_addr, agile)
    };
    let in_flight_guard = InFlightGuard {
        apartment,
        canonical: canonical_addr,
        agile,
    };

    // Invoke pCallback->AddRef() outside the registry lock (matching retail
    // CStdMarshal::RegisterDisconnectCallback RVA 0x16c558).
    let _ = crate::call_guest8(add_ref_target, callback as u64, 0, 0, 0, 0, 0, 0, 0);

    let registration_result = {
        let mut reg = registry();
        if current_apartment_id() != Some(apartment) || ole32::thread_state_closing() {
            Err(CO_E_NOTINITIALIZED)
        } else if reg.is_disconnecting(apartment, canonical_addr, agile)
            || !reg.in_flight_epoch_unchanged(
                apartment,
                canonical_addr,
                agile,
                epoch_before,
                agile_epoch_before,
            )
        {
            Err(E_UNEXPECTED)
        } else if check(out_registration.cast(), size_of::<*mut c_void>(), true).is_err() {
            Err(E_POINTER)
        } else {
            reg.insert_pending(Pending {
                owner: apartment,
                canonical: canonical_addr,
                agile,
                callback: callback as usize,
                context: cookie_context as usize,
            })
        }
    };
    drop(in_flight_guard);

    match registration_result {
        Ok(cookie) => {
            out_registration.write_unaligned(cookie as *mut c_void);
            drop(canonical);
            S_OK
        }
        Err(hr) => {
            safe_release(callback as usize);
            drop(canonical);
            hr
        }
    }
}

/// Retail `combase.dll` `#486` (RVA `0x172eb0..0x172f33`):
/// `HRESULT WINAPI InternalCoUnregisterDisconnectCallback(void *pRegistration)`.
pub unsafe extern "win64" fn InternalCoUnregisterDisconnectCallback(
    registration: *mut c_void,
) -> HRESULT {
    let cookie = registration as usize;
    if cookie == 0 {
        return E_INVALIDARG;
    }

    let pending_callback = {
        let mut reg = registry();
        match reg.remove_cookie(cookie) {
            Some(Entry::Pending(pending)) => Some(pending.callback),
            Some(Entry::Fired) => None,
            None => return E_INVALIDARG,
        }
    };

    if let Some(callback) = pending_callback {
        safe_release(callback);
    }
    S_OK
}

/// Called from `interface::disconnect` (`CoDisconnectObject`) after revoking
/// marshaled packets for `(apartment, canonical)`. Pops and invokes registered
/// disconnect callbacks in LIFO order outside the registry lock, matching
/// retail `CStdMarshal::NotifyDisconnectCallbacks` (RVA `0x11e66c`).
pub(super) unsafe fn notify_disconnect(apartment: ApartmentId, canonical: usize) {
    let has_agile = {
        let mut reg = registry();
        let key = (apartment, canonical);
        if let Some(epoch) = reg.disconnect_epoch.get_mut(&key) {
            *epoch = epoch.wrapping_add(1);
        }
        if let Some(epoch) = reg.disconnect_epoch_agile.get_mut(&canonical) {
            *epoch = epoch.wrapping_add(1);
        }
        if reg.order.is_empty() {
            return;
        }
        let mut has_matching = false;
        let mut has_agile = false;
        for cookie in &reg.order {
            if let Some(Entry::Pending(p)) = reg.entries.get(cookie) {
                if p.canonical == canonical && (p.owner == apartment || p.agile) {
                    has_matching = true;
                    if p.agile {
                        has_agile = true;
                    }
                }
            }
        }
        if !has_matching {
            return;
        }
        *reg.disconnecting.entry(key).or_insert(0) += 1;
        if has_agile {
            *reg.disconnecting_agile.entry(canonical).or_insert(0) += 1;
        }
        has_agile
    };
    let _guard = DisconnectGuard {
        apartment,
        canonical,
        agile: has_agile,
    };

    loop {
        let next = {
            let mut reg = registry();
            reg.pop_matching(apartment, canonical)
        };
        let Some(pending) = next else {
            break;
        };
        safe_on_disconnect(pending.callback, pending.context);
        safe_release(pending.callback);
    }
}

/// Called from `combase::retire_apartment` when an STA or shared MTA shuts
/// down. Fires and releases all remaining callbacks owned by `apartment` in
/// LIFO order outside the registry lock, leaving their cookies in `Fired`
/// state so post-teardown `InternalCoUnregisterDisconnectCallback` succeeds
/// without double-releasing.
pub(super) fn uninitialize(apartment: ApartmentId) {
    loop {
        let next = {
            let mut reg = registry();
            reg.pop_apartment(apartment)
        };
        let Some(pending) = next else {
            break;
        };
        unsafe {
            safe_on_disconnect(pending.callback, pending.context);
            safe_release(pending.callback);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        CoDecrementMTAUsage, CoDisconnectObject, CoIncrementMTAUsage, CoInitializeEx,
        CoUninitialize,
    };
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable, ComObj, Guid};
    use crate::types::E_NOTIMPL;
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default)]
    struct DummyInner {
        no_marshal: bool,
        agile: bool,
    }

    unsafe extern "win64" fn dummy_qi(
        this: *mut ComObj<DummyInner>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        if inner.no_marshal {
            qi_helper(this, iid, out, &[IID_INoMarshal])
        } else if inner.agile {
            qi_helper(this, iid, out, &[IID_IAgileObject])
        } else {
            qi_helper(this, iid, out, &[])
        }
    }

    #[repr(C)]
    struct DualObject {
        primary_vtbl: *const usize,
        secondary_vtbl: *const usize,
        refs: AtomicU32,
    }

    unsafe extern "win64" fn dual_primary_qi(
        this: *mut DualObject,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        if iid.read_unaligned() == IID_IUnknown {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn dual_primary_add_ref(this: *mut DualObject) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn dual_primary_release(this: *mut DualObject) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }

    unsafe extern "win64" fn dual_secondary_qi(
        this: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let primary = this.cast::<u8>().sub(size_of::<*const usize>()).cast::<DualObject>();
        dual_primary_qi(primary, iid, out)
    }

    unsafe extern "win64" fn dual_secondary_add_ref(this: *mut c_void) -> u32 {
        let primary = this.cast::<u8>().sub(size_of::<*const usize>()).cast::<DualObject>();
        dual_primary_add_ref(primary)
    }

    unsafe extern "win64" fn dual_secondary_release(this: *mut c_void) -> u32 {
        let primary = this.cast::<u8>().sub(size_of::<*const usize>()).cast::<DualObject>();
        dual_primary_release(primary)
    }

    struct CallbackState {
        id: u32,
        events: RefCell<Vec<usize>>,
        log_target: Cell<*mut Vec<(u32, usize)>>,
        self_cookie: Cell<*mut c_void>,
        self_unreg_hr: Cell<HRESULT>,
        other_cookie: Cell<*mut c_void>,
        other_unreg_hr: Cell<HRESULT>,
        reregister_same: Cell<*mut c_void>,
        reregister_same_cb: Cell<*mut c_void>,
        reregister_same_hr: Cell<HRESULT>,
        reregister_other: Cell<*mut c_void>,
        reregister_other_cb: Cell<*mut c_void>,
        reregister_other_cookie: Cell<*mut c_void>,
        reregister_other_hr: Cell<HRESULT>,
        disconnect_on_addref: Cell<*mut c_void>,
    }

    impl CallbackState {
        fn new(id: u32) -> Self {
            Self {
                id,
                events: RefCell::new(Vec::new()),
                log_target: Cell::new(null_mut()),
                self_cookie: Cell::new(null_mut()),
                self_unreg_hr: Cell::new(S_OK),
                other_cookie: Cell::new(null_mut()),
                other_unreg_hr: Cell::new(S_OK),
                reregister_same: Cell::new(null_mut()),
                reregister_same_cb: Cell::new(null_mut()),
                reregister_same_hr: Cell::new(S_OK),
                reregister_other: Cell::new(null_mut()),
                reregister_other_cb: Cell::new(null_mut()),
                reregister_other_cookie: Cell::new(null_mut()),
                reregister_other_hr: Cell::new(S_OK),
                disconnect_on_addref: Cell::new(null_mut()),
            }
        }
    }

    unsafe extern "win64" fn cb_qi(
        this: *mut ComObj<CallbackState>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn cb_add_ref(this: *mut ComObj<CallbackState>) -> u32 {
        let refs = com_add_ref(this);
        let state = ComObj::inner(this);
        let victim = state.disconnect_on_addref.replace(null_mut());
        if !victim.is_null() {
            let _ = CoDisconnectObject(victim, 0);
        }
        refs
    }

    unsafe extern "win64" fn cb_on_disconnect(
        this: *mut ComObj<CallbackState>,
        cookie_context: *mut c_void,
    ) -> HRESULT {
        let state = ComObj::inner(this);
        let ctx = cookie_context as usize;
        state.events.borrow_mut().push(ctx);
        let log_ptr = state.log_target.get();
        if !log_ptr.is_null() {
            (*log_ptr).push((state.id, ctx));
        }

        let self_cookie = state.self_cookie.replace(null_mut());
        if !self_cookie.is_null() {
            state
                .self_unreg_hr
                .set(InternalCoUnregisterDisconnectCallback(self_cookie));
        }

        let other_cookie = state.other_cookie.replace(null_mut());
        if !other_cookie.is_null() {
            state
                .other_unreg_hr
                .set(InternalCoUnregisterDisconnectCallback(other_cookie));
        }

        let same_obj = state.reregister_same.replace(null_mut());
        if !same_obj.is_null() {
            let mut out = null_mut();
            state.reregister_same_hr.set(
                InternalCoRegisterDisconnectCallback(
                    same_obj,
                    0,
                    state.reregister_same_cb.get(),
                    0x5a5a as *mut c_void,
                    &mut out,
                ),
            );
        }

        let other_obj = state.reregister_other.replace(null_mut());
        if !other_obj.is_null() {
            let mut out = null_mut();
            let hr = InternalCoRegisterDisconnectCallback(
                other_obj,
                0,
                state.reregister_other_cb.get(),
                0x7777_8888 as *mut c_void,
                &mut out,
            );
            state.reregister_other_hr.set(hr);
            state.reregister_other_cookie.set(out);
        }

        S_OK
    }

    #[test]
    fn register_and_unregister_validate_arguments_and_callbacks() {
        unsafe {
            let dummy_vtbl = register_vtable([
                dummy_qi as *const () as usize,
                com_add_ref::<DummyInner> as *const () as usize,
                com_release::<DummyInner> as *const () as usize,
            ]);
            let cb_vtbl = register_vtable([
                cb_qi as *const () as usize,
                cb_add_ref as *const () as usize,
                com_release::<CallbackState> as *const () as usize,
                cb_on_disconnect as *const () as usize,
            ]);
            let null_slot3_vtbl = register_vtable([
                cb_qi as *const () as usize,
                cb_add_ref as *const () as usize,
                com_release::<CallbackState> as *const () as usize,
                0,
            ]);
            let non_exec_byte = 0xc3u8;
            let bad_slot3_vtbl = [
                cb_vtbl[0],
                cb_vtbl[1],
                cb_vtbl[2],
                &non_exec_byte as *const u8 as usize,
            ];

            let obj = ComObj::new(dummy_vtbl.as_ptr(), DummyInner::default());
            let no_marshal = ComObj::new(
                dummy_vtbl.as_ptr(),
                DummyInner {
                    no_marshal: true,
                    agile: false,
                },
            );
            let cb = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(0));
            let null_slot_cb = ComObj::new(null_slot3_vtbl.as_ptr(), CallbackState::new(0));
            let bad_slot_cb = ComObj::new(bad_slot3_vtbl.as_ptr(), CallbackState::new(0));

            let mut reg: *mut c_void = 0x1234 as *mut c_void;
            assert_eq!(
                InternalCoRegisterDisconnectCallback(obj.cast(), 0, cb.cast(), null_mut(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                InternalCoRegisterDisconnectCallback(obj.cast(), 0x40, cb.cast(), null_mut(), &mut reg),
                E_INVALIDARG
            );
            assert!(reg.is_null());

            reg = 0x1234 as *mut c_void;
            assert_eq!(
                InternalCoRegisterDisconnectCallback(obj.cast(), 0, cb.cast(), null_mut(), &mut reg),
                CO_E_NOTINITIALIZED
            );
            assert!(reg.is_null());

            assert_eq!(InternalCoUnregisterDisconnectCallback(null_mut()), E_INVALIDARG);
            assert_eq!(
                InternalCoUnregisterDisconnectCallback(0xdead_beefusize as *mut c_void),
                E_INVALIDARG
            );

            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);
            assert_eq!(
                InternalCoRegisterDisconnectCallback(null_mut(), 0, cb.cast(), null_mut(), &mut reg),
                E_UNEXPECTED
            );
            assert_eq!(
                InternalCoRegisterDisconnectCallback(obj.cast(), 0, null_mut(), null_mut(), &mut reg),
                E_INVALIDARG
            );
            assert_eq!(
                InternalCoRegisterDisconnectCallback(
                    obj.cast(),
                    0,
                    null_slot_cb.cast(),
                    null_mut(),
                    &mut reg
                ),
                E_NOTIMPL
            );
            assert_eq!(ComObj::ref_count(null_slot_cb), 1);
            assert_eq!(
                InternalCoRegisterDisconnectCallback(
                    obj.cast(),
                    0,
                    bad_slot_cb.cast(),
                    null_mut(),
                    &mut reg
                ),
                E_POINTER
            );
            assert_eq!(ComObj::ref_count(bad_slot_cb), 1);
            assert_eq!(
                InternalCoRegisterDisconnectCallback(
                    no_marshal.cast(),
                    0,
                    cb.cast(),
                    null_mut(),
                    &mut reg
                ),
                CO_E_NOT_SUPPORTED
            );
            assert_eq!(ComObj::ref_count(cb), 1);

            // Unaligned output pointer with sentinel guard bytes.
            let mut raw = [0xa5u8; 10];
            let unaligned = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                InternalCoRegisterDisconnectCallback(
                    obj.cast(),
                    4,
                    cb.cast(),
                    0x42usize as *mut c_void,
                    unaligned
                ),
                S_OK
            );
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
            let cookie = unaligned.read_unaligned();
            assert!(!cookie.is_null());
            assert_eq!(ComObj::ref_count(cb), 2);
            assert_eq!(ComObj::ref_count(obj), 1);

            assert_eq!(InternalCoUnregisterDisconnectCallback(cookie), S_OK);
            assert_eq!(ComObj::ref_count(cb), 1);
            assert_eq!(InternalCoUnregisterDisconnectCallback(cookie), E_INVALIDARG);

            assert_eq!(CoDisconnectObject(obj.cast(), 0), S_OK);
            assert!(ComObj::inner(cb).events.borrow().is_empty());

            CoUninitialize();
            assert_eq!(ComObj::release(bad_slot_cb), 0);
            assert_eq!(ComObj::release(null_slot_cb), 0);
            assert_eq!(ComObj::release(cb), 0);
            assert_eq!(ComObj::release(no_marshal), 0);
            assert_eq!(ComObj::release(obj), 0);
        }
    }

    #[test]
    fn disconnect_notifies_callbacks_lifo_by_canonical_identity_and_allows_post_unregister() {
        unsafe {
            let primary_vtbl = register_vtable([
                dual_primary_qi as *const () as usize,
                dual_primary_add_ref as *const () as usize,
                dual_primary_release as *const () as usize,
            ]);
            let secondary_vtbl = register_vtable([
                dual_secondary_qi as *const () as usize,
                dual_secondary_add_ref as *const () as usize,
                dual_secondary_release as *const () as usize,
            ]);
            let cb_vtbl = register_vtable([
                cb_qi as *const () as usize,
                cb_add_ref as *const () as usize,
                com_release::<CallbackState> as *const () as usize,
                cb_on_disconnect as *const () as usize,
            ]);

            let mut dual = DualObject {
                primary_vtbl: primary_vtbl.as_ptr(),
                secondary_vtbl: secondary_vtbl.as_ptr(),
                refs: AtomicU32::new(1),
            };
            let primary: *mut c_void = std::ptr::addr_of_mut!(dual.primary_vtbl).cast();
            let secondary: *mut c_void = std::ptr::addr_of_mut!(dual.secondary_vtbl).cast();

            let mut order_log: Vec<(u32, usize)> = Vec::new();
            let order_log_ptr = std::ptr::addr_of_mut!(order_log);
            let cb1 = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(1));
            let cb2 = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(2));
            let cb3 = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(3));
            ComObj::inner(cb1).log_target.set(order_log_ptr);
            ComObj::inner(cb2).log_target.set(order_log_ptr);
            ComObj::inner(cb3).log_target.set(order_log_ptr);

            assert_eq!(CoInitializeEx(null_mut(), 2), S_OK);

            let mut c1 = null_mut();
            let mut c2 = null_mut();
            let mut c3 = null_mut();
            let ctx1 = 0x1111_2222_3333_4444usize;
            let ctx2 = 0x5555_6666_7777_8888usize;
            assert_eq!(
                InternalCoRegisterDisconnectCallback(primary, 0, cb1.cast(), ctx1 as *mut c_void, &mut c1),
                S_OK
            );
            assert_eq!(
                InternalCoRegisterDisconnectCallback(secondary, 0, cb2.cast(), ctx2 as *mut c_void, &mut c2),
                S_OK
            );
            assert_eq!(
                InternalCoRegisterDisconnectCallback(primary, 0, cb3.cast(), 0x99usize as *mut c_void, &mut c3),
                S_OK
            );
            assert_eq!(InternalCoUnregisterDisconnectCallback(c3), S_OK);
            assert_eq!(ComObj::ref_count(cb3), 1);

            assert_eq!(CoDisconnectObject(secondary, 0), S_OK);
            assert_eq!(order_log, vec![(2, ctx2), (1, ctx1)]);
            assert_eq!(ComObj::ref_count(cb1), 1);
            assert_eq!(ComObj::ref_count(cb2), 1);
            assert_eq!(dual.refs.load(Ordering::Acquire), 1);

            // Post-disconnect unregister succeeds without double-releasing.
            assert_eq!(InternalCoUnregisterDisconnectCallback(c1), S_OK);
            assert_eq!(InternalCoUnregisterDisconnectCallback(c2), S_OK);
            assert_eq!(ComObj::ref_count(cb1), 1);
            assert_eq!(ComObj::ref_count(cb2), 1);
            assert_eq!(InternalCoUnregisterDisconnectCallback(c1), E_INVALIDARG);

            // Re-registering on the still-live object after disconnect works.
            let mut c4 = null_mut();
            assert_eq!(
                InternalCoRegisterDisconnectCallback(primary, 0, cb1.cast(), 0xabcdu32 as usize as *mut c_void, &mut c4),
                S_OK
            );
            assert_eq!(CoDisconnectObject(primary, 0), S_OK);
            assert_eq!(order_log, vec![(2, ctx2), (1, ctx1), (1, 0xabcd)]);
            assert_eq!(InternalCoUnregisterDisconnectCallback(c4), S_OK);

            CoUninitialize();
            assert_eq!(ComObj::release(cb1), 0);
            assert_eq!(ComObj::release(cb2), 0);
            assert_eq!(ComObj::release(cb3), 0);
        }
    }

    #[test]
    fn disconnect_callback_reentrancy_and_apartment_teardown() {
        unsafe {
            let dummy_vtbl = register_vtable([
                dummy_qi as *const () as usize,
                com_add_ref::<DummyInner> as *const () as usize,
                com_release::<DummyInner> as *const () as usize,
            ]);
            let cb_vtbl = register_vtable([
                cb_qi as *const () as usize,
                cb_add_ref as *const () as usize,
                com_release::<CallbackState> as *const () as usize,
                cb_on_disconnect as *const () as usize,
            ]);

            let obj_x = ComObj::new(dummy_vtbl.as_ptr(), DummyInner::default());
            let obj_y = ComObj::new(dummy_vtbl.as_ptr(), DummyInner::default());
            let cb1 = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(1));
            let cb2 = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(2));
            let cb_y = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(3));
            let cb_addref = ComObj::new(cb_vtbl.as_ptr(), CallbackState::new(4));

            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            let mut usage = null_mut();
            assert_eq!(CoIncrementMTAUsage(&mut usage), S_OK);

            let mut c1 = null_mut();
            let mut c2 = null_mut();
            assert_eq!(
                InternalCoRegisterDisconnectCallback(obj_x.cast(), 0, cb1.cast(), 1usize as *mut c_void, &mut c1),
                S_OK
            );
            assert_eq!(
                InternalCoRegisterDisconnectCallback(obj_x.cast(), 0, cb2.cast(), 2usize as *mut c_void, &mut c2),
                S_OK
            );

            // Configure cb2 (fires first in LIFO) to:
            // 1. Self-unregister c2,
            // 2. Unregister pending sibling c1 before it can run,
            // 3. Attempt reentrant registration on disconnecting obj_x (must fail E_UNEXPECTED),
            // 4. Register cb_y on a different object obj_y (must succeed).
            let s2 = ComObj::inner(cb2);
            s2.self_cookie.set(c2);
            s2.other_cookie.set(c1);
            s2.reregister_same.set(obj_x.cast());
            s2.reregister_same_cb.set(cb1.cast());
            s2.reregister_other.set(obj_y.cast());
            s2.reregister_other_cb.set(cb_y.cast());

            assert_eq!(CoDisconnectObject(obj_x.cast(), 0), S_OK);
            assert_eq!(*ComObj::inner(cb2).events.borrow(), vec![2usize]);
            assert!(ComObj::inner(cb1).events.borrow().is_empty());
            assert_eq!(s2.self_unreg_hr.get(), S_OK);
            assert_eq!(s2.other_unreg_hr.get(), S_OK);
            assert_eq!(s2.reregister_same_hr.get(), E_UNEXPECTED);
            assert_eq!(s2.reregister_other_hr.get(), S_OK);
            assert_eq!(ComObj::ref_count(cb1), 1);
            assert_eq!(ComObj::ref_count(cb2), 1);
            assert_eq!(ComObj::ref_count(cb_y), 2);
            let cy = s2.reregister_other_cookie.get();
            assert!(!cy.is_null());

            // Reentrant CoDisconnectObject during pCallback->AddRef() must abort registration cleanly.
            ComObj::inner(cb_addref)
                .disconnect_on_addref
                .set(obj_x.cast());
            let mut c_abort = 0x1234 as *mut c_void;
            assert_eq!(
                InternalCoRegisterDisconnectCallback(
                    obj_x.cast(),
                    0,
                    cb_addref.cast(),
                    0x99usize as *mut c_void,
                    &mut c_abort
                ),
                E_UNEXPECTED
            );
            assert!(c_abort.is_null());
            assert_eq!(ComObj::ref_count(cb_addref), 1);

            // Shared MTA keeps cb_y alive past CoUninitialize until CoDecrementMTAUsage.
            CoUninitialize();
            assert!(ComObj::inner(cb_y).events.borrow().is_empty());
            assert_eq!(ComObj::ref_count(cb_y), 2);

            assert_eq!(CoDecrementMTAUsage(usage), S_OK);
            assert_eq!(*ComObj::inner(cb_y).events.borrow(), vec![0x7777_8888usize]);
            assert_eq!(ComObj::ref_count(cb_y), 1);

            // Unregistering the fired cookie after apartment teardown still succeeds without double-release.
            assert_eq!(InternalCoUnregisterDisconnectCallback(cy), S_OK);
            assert_eq!(ComObj::ref_count(cb_y), 1);
            assert_eq!(InternalCoUnregisterDisconnectCallback(cy), E_INVALIDARG);

            assert_eq!(ComObj::release(cb_addref), 0);
            assert_eq!(ComObj::release(cb_y), 0);
            assert_eq!(ComObj::release(cb2), 0);
            assert_eq!(ComObj::release(cb1), 0);
            assert_eq!(ComObj::release(obj_y), 0);
            assert_eq!(ComObj::release(obj_x), 0);
        }
    }
}
