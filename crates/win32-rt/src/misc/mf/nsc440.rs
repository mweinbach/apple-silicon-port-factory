//! Verified retail `mf.dll` export:
//! - `MFCreateNSCByteStreamPlugin`
//!
//! # Static factual ABI evidence (AMD64 Windows 10 `10.0.14393`)
//! - `mf.dll` (`SHA-256 8d675919bdffa5bbd4f462e922391b9cdbc3be58be89e31ac0e430ef65832e31`,
//!   `TimeDateStamp 0x5789999b`, `SizeOfImage 0x92000`), ordinal `#46`, RVA `0x3cfb0`:
//!   `HRESULT WINAPI MFCreateNSCByteStreamPlugin(REFIID riid, void **ppvHandler);`
//!   - `0x3cfb0`: `sub rsp, 0x38`
//!   - `0x3cfb4`: `mov qword ptr [rsp + 0x20], rdx` (`ppvHandler`)
//!   - `0x3cfb9`: `mov r9, rcx` (`riid`)
//!   - `0x3cfbc`: `xor edx, edx` (`pUnkOuter = NULL`)
//!   - `0x3cfbe`: `lea rcx, [rip + 0x379db]` -> RVA `0x749a0`
//!     `CLSID_NSCByteStreamPlugin = {b084785c-dde0-4d30-8ca8-05a373e185be}`
//!   - `0x3cfc5`: `lea r8d, [rdx + 1]` (`CLSCTX_INPROC_SERVER = 1`)
//!   - `0x3cfc9`: `call [api-ms-win-core-com-l1-1-1.dll!CoCreateInstance]`
//!   - `0x3cfcf`: `add rsp, 0x38; ret`
//! - `mfnetsrc.dll` (`SHA-256 685b70df7478f6ccd2d5f40797b845ddcb7b9dfc532227ba4c4ad83ce74ff5f8`):
//!   carries `CLSID_NSCByteStreamPlugin` (`{b084785c-dde0-4d30-8ca8-05a373e185be}`) at file
//!   offset `0x1364a8` and `IID_IMFByteStreamHandler` (`{bb420aa4-765b-4a1f-91fe-d6a8a143924c}`)
//!   at `0x135c10` / `0x13f868`.
//!
//! # Isolation & security boundary
//! - Strictly guest-only isolated: zero built-in pretend NSC handler, zero external network
//!   or credentials, zero host COM.
//! - Activates only through in-process guest COM registration (`CoCreateInstance` with
//!   `CLSCTX_INPROC_SERVER`).
//! - Stages `CLSID`, `REFIID`, and output pointer inside a per-call [`ProcessView`], watches
//!   the caller's output slot across callbacks with [`OutputSpan`], enforces bounded reentrancy,
//!   and revalidates returned guest COM vtable slots via [`crate::misc::combase::interface::method`]
//!   before publishing or releasing.
//!
//! # Parent wiring
//! In `crates/win32-rt/src/misc/mf.rs`:
//! - `mod nsc440;`
//! - `pub use nsc440::MFCreateNSCByteStreamPlugin;`
//! - `// @exports MFCreateNSCByteStreamPlugin`
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use crate::com::{guid, Guid};
use crate::heap::{OutputSpan, ProcessView};
use crate::kernel32::guest;
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::method;
use crate::misc::combase::malloc;
use crate::misc::mfasfsrcsnk::IID_IMFByteStreamHandler;
use crate::misc::ole32::CoCreateInstance;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT};

/// `CLSID_NSCByteStreamPlugin` (`mf.dll` RVA `0x749a0`, `mfnetsrc.dll` file offset `0x1364a8`).
const CLSID_NSC_BYTE_STREAM_PLUGIN: Guid = guid("b084785c-dde0-4d30-8ca8-05a373e185be");

const CLSCTX_INPROC_SERVER: u32 = 1;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;

const MAX_REENTRANCY_DEPTH: u8 = 8;
const STAGED_ARGS_BYTES: usize = 40;
const IUNKNOWN_SLOT_COUNT: usize = 3;
const BYTE_STREAM_HANDLER_SLOT_COUNT: usize = 7;

const _: () = {
    assert!(size_of::<Guid>() == 16);
    assert!(size_of::<*mut c_void>() == 8);
    assert!(STAGED_ARGS_BYTES == size_of::<Guid>() * 2 + size_of::<*mut c_void>());
};

thread_local! {
    static REENTRANCY_DEPTH: Cell<u8> = const { Cell::new(0) };
}

struct DepthGuard;

impl DepthGuard {
    #[inline]
    fn enter() -> Option<Self> {
        let depth = REENTRANCY_DEPTH.get();
        if depth >= MAX_REENTRANCY_DEPTH {
            return None;
        }
        REENTRANCY_DEPTH.set(depth + 1);
        Some(Self)
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        REENTRANCY_DEPTH.set(REENTRANCY_DEPTH.get().saturating_sub(1));
    }
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || addr.checked_add(len).is_none() {
        return false;
    }
    if inaccessible(addr, len, true).is_some() {
        return false;
    }
    !unsafe { malloc::extent(addr as *mut c_void) }.is_some_and(|size| size < len)
}

unsafe fn read_guest_guid(ptr: *const Guid) -> Result<Guid, HRESULT> {
    let addr = ptr as usize;
    if ptr.is_null()
        || addr.checked_add(size_of::<Guid>()).is_none()
        || malloc::extent(ptr as *mut c_void).is_some_and(|size| size < size_of::<Guid>())
    {
        return Err(E_POINTER);
    }
    let bytes = guest::read::<16>(ptr.cast()).map_err(|_| E_POINTER)?;
    Ok(Guid::from_bytes(bytes))
}

unsafe fn validate_interface_slots(obj: *mut c_void, slots: usize) -> Result<(), HRESULT> {
    for slot in 0..slots {
        method(obj, slot)?;
    }
    Ok(())
}

unsafe fn release_checked(obj: *mut c_void) {
    if let Ok(release) = method(obj, 2) {
        let _ = crate::call_guest8(release, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

/// `STDAPI MFCreateNSCByteStreamPlugin(REFIID riid, LPVOID *ppvHandler);`
///
/// Verified `mf.dll` RVA `0x3cfb0`: delegates directly to
/// `CoCreateInstance(&CLSID_NSCByteStreamPlugin, NULL, CLSCTX_INPROC_SERVER, riid, ppvHandler)`.
pub unsafe extern "win64" fn MFCreateNSCByteStreamPlugin(
    riid: *const Guid,
    ppv_handler: *mut *mut c_void,
) -> HRESULT {
    if ppv_handler.is_null() {
        return E_INVALIDARG;
    }
    let Some(out_span) =
        OutputSpan::capture(ppv_handler as usize, size_of::<*mut c_void>(), writable_range)
    else {
        return E_POINTER;
    };

    // Snapshot `riid` before zeroing `*ppv_handler` in case caller buffers alias.
    let iid = match read_guest_guid(riid) {
        Ok(iid) => iid,
        Err(hr) => {
            let _ = out_span.publish(None, || ppv_handler.write_unaligned(null_mut()));
            return hr;
        }
    };
    if !out_span.publish(None, || ppv_handler.write_unaligned(null_mut())) {
        return E_POINTER;
    }

    let Some(_depth) = DepthGuard::enter() else {
        return E_UNEXPECTED;
    };
    let Some(args) = ProcessView::new(STAGED_ARGS_BYTES) else {
        return E_OUTOFMEMORY;
    };

    let clsid_ptr = args.as_ptr().cast::<u8>();
    let iid_ptr = clsid_ptr.add(size_of::<Guid>());
    let staged_out = iid_ptr.add(size_of::<Guid>()).cast::<*mut c_void>();
    std::ptr::copy_nonoverlapping(
        CLSID_NSC_BYTE_STREAM_PLUGIN.to_bytes().as_ptr(),
        clsid_ptr,
        size_of::<Guid>(),
    );
    std::ptr::copy_nonoverlapping(iid.to_bytes().as_ptr(), iid_ptr, size_of::<Guid>());
    staged_out.write_unaligned(null_mut());

    let hr = CoCreateInstance(
        clsid_ptr,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        iid_ptr,
        staged_out,
    );
    if hr < 0 {
        let _ = out_span.publish(None, || ppv_handler.write_unaligned(null_mut()));
        return hr;
    }

    let created = staged_out.read_unaligned();
    if created.is_null() {
        let _ = out_span.publish(None, || ppv_handler.write_unaligned(null_mut()));
        return E_NOINTERFACE;
    }

    // Revalidate the returned COM interface after the guest factory callback.
    if let Err(err_hr) = validate_interface_slots(created, IUNKNOWN_SLOT_COUNT) {
        let _ = out_span.publish(None, || ppv_handler.write_unaligned(null_mut()));
        return err_hr;
    }
    if iid == IID_IMFByteStreamHandler {
        if let Err(err_hr) = validate_interface_slots(created, BYTE_STREAM_HANDLER_SLOT_COUNT) {
            release_checked(created);
            let _ = out_span.publish(None, || ppv_handler.write_unaligned(null_mut()));
            return err_hr;
        }
    }

    if !out_span.publish(None, || ppv_handler.write_unaligned(created)) {
        release_checked(created);
        return E_POINTER;
    }
    hr
}

// ============================================================================
// Native Unit Tests (must remain at bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::private::PrivateComTable;
    use crate::com::{register_vtable_once, IID_IClassFactory, IID_IUnknown};
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::types::{BOOL, E_FAIL, E_NOTIMPL, S_FALSE, S_OK, TRUE};
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, OnceLock};

    const CLSCTX_LOCAL_SERVER: u32 = 4;
    const REGCLS_SINGLEUSE: u32 = 0;
    const REGCLS_MULTIPLEUSE: u32 = 1;
    const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as HRESULT;
    const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
    const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
    const HR_POS_CUSTOM: HRESULT = 0x0004_0123;
    const PAGE_STRIDE: usize = 0x4000;
    const MF_OBJECT_MEDIASOURCE: u32 = 0;
    const IID_UNKNOWN_TEST: Guid = guid("11223344-5566-7788-99aa-bbccddeeff00");

    const MAX_TEST_FACTORIES: usize = 16;
    const MAX_TEST_HANDLERS: usize = 64;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());
    static LIVE_FACTORIES: LazyLock<PrivateComTable<FactoryState>> =
        LazyLock::new(|| PrivateComTable::new(MAX_TEST_FACTORIES));
    static LIVE_HANDLERS: LazyLock<PrivateComTable<HandlerState>> =
        LazyLock::new(|| PrivateComTable::new(MAX_TEST_HANDLERS));

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CreateAction {
        Normal,
        ReturnNullOnSuccess,
        ReturnBrokenHandlerSlot,
        ReturnNullIUnknownSlot,
        ReenterOnce { inner_hr: HRESULT },
        ReenterUnbounded,
        HeapFreeTarget { realloc_sentinel: bool },
        ProtectTargetReadOnly,
        VirtualFreeTarget,
    }

    struct HandlerCounters {
        destroyed: AtomicU32,
        get_max_calls: AtomicU32,
        begin_calls: AtomicU32,
        end_calls: AtomicU32,
        cancel_calls: AtomicU32,
        last_flags: AtomicU32,
    }

    impl HandlerCounters {
        fn new() -> Self {
            Self {
                destroyed: AtomicU32::new(0),
                get_max_calls: AtomicU32::new(0),
                begin_calls: AtomicU32::new(0),
                end_calls: AtomicU32::new(0),
                cancel_calls: AtomicU32::new(0),
                last_flags: AtomicU32::new(0),
            }
        }
    }

    struct HandlerState {
        max_bytes: u64,
        pending: AtomicBool,
        canceled: AtomicBool,
        counters: Arc<HandlerCounters>,
    }

    impl Drop for HandlerState {
        fn drop(&mut self) {
            self.counters.destroyed.fetch_add(1, Ordering::Relaxed);
        }
    }

    struct FactoryState {
        create_hr: Mutex<HRESULT>,
        action: Mutex<CreateAction>,
        refuse_factory_qi: AtomicBool,
        create_calls: AtomicU32,
        lock_calls: AtomicU32,
        next_handler_id: AtomicU32,
        last_outer: AtomicUsize,
        last_iid: Mutex<Guid>,
        watched_target: AtomicUsize,
        reenter_hr: Mutex<Option<HRESULT>>,
        reenter_ptr: AtomicUsize,
        reenter_max_depth_hit: AtomicU32,
        realloc_ptr: AtomicUsize,
        counters: Arc<HandlerCounters>,
    }

    impl FactoryState {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                create_hr: Mutex::new(S_OK),
                action: Mutex::new(CreateAction::Normal),
                refuse_factory_qi: AtomicBool::new(false),
                create_calls: AtomicU32::new(0),
                lock_calls: AtomicU32::new(0),
                next_handler_id: AtomicU32::new(0),
                last_outer: AtomicUsize::new(1),
                last_iid: Mutex::new(Guid::ZERO),
                watched_target: AtomicUsize::new(0),
                reenter_hr: Mutex::new(None),
                reenter_ptr: AtomicUsize::new(0),
                reenter_max_depth_hit: AtomicU32::new(0),
                realloc_ptr: AtomicUsize::new(0),
                counters: Arc::new(HandlerCounters::new()),
            })
        }

        fn reset(&self, create_hr: HRESULT, action: CreateAction) {
            *self.create_hr.lock().unwrap() = create_hr;
            *self.action.lock().unwrap() = action;
            self.refuse_factory_qi.store(false, Ordering::Relaxed);
            self.create_calls.store(0, Ordering::Relaxed);
            self.lock_calls.store(0, Ordering::Relaxed);
            self.next_handler_id.store(0, Ordering::Relaxed);
            self.last_outer.store(1, Ordering::Relaxed);
            *self.last_iid.lock().unwrap() = Guid::ZERO;
            self.watched_target.store(0, Ordering::Relaxed);
            *self.reenter_hr.lock().unwrap() = None;
            self.reenter_ptr.store(0, Ordering::Relaxed);
            self.reenter_max_depth_hit.store(0, Ordering::Relaxed);
            self.realloc_ptr.store(0, Ordering::Relaxed);
            self.counters.destroyed.store(0, Ordering::Relaxed);
            self.counters.get_max_calls.store(0, Ordering::Relaxed);
            self.counters.begin_calls.store(0, Ordering::Relaxed);
            self.counters.end_calls.store(0, Ordering::Relaxed);
            self.counters.cancel_calls.store(0, Ordering::Relaxed);
            self.counters.last_flags.store(0, Ordering::Relaxed);
        }
    }

    fn test_writable_ptr(p: *mut *mut c_void) -> bool {
        writable_range(p as usize, size_of::<*mut c_void>())
            && !LIVE_FACTORIES.overlaps_any(p as usize, size_of::<*mut c_void>())
            && !LIVE_HANDLERS.overlaps_any(p as usize, size_of::<*mut c_void>())
    }

    // ---- PrivateComTable-backed IMFByteStreamHandler fixture ----

    unsafe extern "win64" fn handler_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        LIVE_HANDLERS.query_interface(
            this,
            riid,
            ppv,
            &[IID_IMFByteStreamHandler],
            test_writable_ptr,
        )
    }

    unsafe extern "win64" fn handler_add_ref(this: *mut c_void) -> u32 {
        LIVE_HANDLERS.add_ref(this)
    }

    unsafe extern "win64" fn handler_release(this: *mut c_void) -> u32 {
        let (refs, dropped) = LIVE_HANDLERS.release(this);
        drop(dropped);
        refs
    }

    unsafe extern "win64" fn handler_begin_create_object(
        this: *mut c_void,
        byte_stream: *mut c_void,
        _url: *const u16,
        flags: u32,
        _props: *mut c_void,
        pp_cancel_cookie: *mut *mut c_void,
        callback: *mut c_void,
        _state: *mut c_void,
    ) -> HRESULT {
        let Some(state) = LIVE_HANDLERS.pin(this) else {
            return E_INVALIDARG;
        };
        if !pp_cancel_cookie.is_null() {
            if !writable_range(pp_cancel_cookie as usize, size_of::<*mut c_void>()) {
                return E_POINTER;
            }
            pp_cancel_cookie.write_unaligned(null_mut());
        }
        if byte_stream.is_null() || callback.is_null() {
            return E_INVALIDARG;
        }
        state.counters.last_flags.store(flags, Ordering::Relaxed);
        state.pending.store(true, Ordering::Relaxed);
        state.canceled.store(false, Ordering::Relaxed);
        state.counters.begin_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn handler_end_create_object(
        this: *mut c_void,
        result: *mut c_void,
        object_type: *mut u32,
        pp_object: *mut *mut c_void,
    ) -> HRESULT {
        let Some(state) = LIVE_HANDLERS.pin(this) else {
            return E_INVALIDARG;
        };
        if result.is_null() || object_type.is_null() || pp_object.is_null() {
            return E_INVALIDARG;
        }
        if !writable_range(object_type as usize, size_of::<u32>())
            || !writable_range(pp_object as usize, size_of::<*mut c_void>())
        {
            return E_POINTER;
        }
        pp_object.write_unaligned(null_mut());
        if !state.pending.load(Ordering::Relaxed) || state.canceled.load(Ordering::Relaxed) {
            return E_UNEXPECTED;
        }
        state.pending.store(false, Ordering::Relaxed);
        state.counters.end_calls.fetch_add(1, Ordering::Relaxed);
        object_type.write_unaligned(MF_OBJECT_MEDIASOURCE);
        let _ = LIVE_HANDLERS.add_ref_pinned(this, &state);
        pp_object.write_unaligned(this);
        S_OK
    }

    unsafe extern "win64" fn handler_cancel_object_creation(
        this: *mut c_void,
        _cancel_cookie: *mut c_void,
    ) -> HRESULT {
        let Some(state) = LIVE_HANDLERS.pin(this) else {
            return E_INVALIDARG;
        };
        state.pending.store(false, Ordering::Relaxed);
        state.canceled.store(true, Ordering::Relaxed);
        state.counters.cancel_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn handler_get_max_bytes(
        this: *mut c_void,
        pqw_bytes: *mut u64,
    ) -> HRESULT {
        let Some(state) = LIVE_HANDLERS.pin(this) else {
            return E_INVALIDARG;
        };
        if pqw_bytes.is_null() || !writable_range(pqw_bytes as usize, size_of::<u64>()) {
            return E_POINTER;
        }
        pqw_bytes.write_unaligned(state.max_bytes);
        state.counters.get_max_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    fn handler_vtable() -> *const usize {
        static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
        register_vtable_once(&VTABLE, || {
            [
                handler_qi as *const () as usize,
                handler_add_ref as *const () as usize,
                handler_release as *const () as usize,
                handler_begin_create_object as *const () as usize,
                handler_end_create_object as *const () as usize,
                handler_cancel_object_creation as *const () as usize,
                handler_get_max_bytes as *const () as usize,
            ]
        })
    }

    fn broken_handler_vtable() -> *const usize {
        static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
        register_vtable_once(&VTABLE, || {
            [
                handler_qi as *const () as usize,
                handler_add_ref as *const () as usize,
                handler_release as *const () as usize,
                handler_begin_create_object as *const () as usize,
                handler_end_create_object as *const () as usize,
                handler_cancel_object_creation as *const () as usize,
                0, // NULL slot 6 -> caught by interface::method revalidation
            ]
        })
    }

    // ---- PrivateComTable-backed IClassFactory fixture ----

    unsafe extern "win64" fn factory_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if let Some(state) = LIVE_FACTORIES.pin(this) {
            if state.refuse_factory_qi.load(Ordering::Relaxed)
                && read_guest_guid(riid).is_ok_and(|g| g == IID_IClassFactory)
            {
                if test_writable_ptr(ppv) {
                    ppv.write_unaligned(null_mut());
                }
                return E_NOINTERFACE;
            }
        }
        LIVE_FACTORIES.query_interface(this, riid, ppv, &[IID_IClassFactory], test_writable_ptr)
    }

    unsafe extern "win64" fn factory_add_ref(this: *mut c_void) -> u32 {
        LIVE_FACTORIES.add_ref(this)
    }

    unsafe extern "win64" fn factory_release(this: *mut c_void) -> u32 {
        let (refs, dropped) = LIVE_FACTORIES.release(this);
        drop(dropped);
        refs
    }

    unsafe extern "win64" fn factory_create_instance(
        this: *mut c_void,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let Some(state) = LIVE_FACTORIES.pin(this) else {
            return E_INVALIDARG;
        };
        state.create_calls.fetch_add(1, Ordering::Relaxed);
        state.last_outer.store(outer as usize, Ordering::Relaxed);

        if ppv.is_null() || !writable_range(ppv as usize, size_of::<*mut c_void>()) {
            return E_POINTER;
        }
        let iid = match read_guest_guid(riid) {
            Ok(g) => g,
            Err(hr) => {
                ppv.write_unaligned(null_mut());
                return hr;
            }
        };
        *state.last_iid.lock().unwrap() = iid;
        ppv.write_unaligned(null_mut());

        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        if iid != IID_IUnknown && iid != IID_IMFByteStreamHandler {
            return E_NOINTERFACE;
        }

        let action = *state.action.lock().unwrap();
        let create_hr = *state.create_hr.lock().unwrap();

        match action {
            CreateAction::ReturnNullOnSuccess => return S_OK,
            CreateAction::ReturnNullIUnknownSlot => {
                static ZERO_VTBL: [usize; 3] = [0; 3];
                static ZERO_OBJ: AtomicUsize = AtomicUsize::new(0);
                ZERO_OBJ.store(ZERO_VTBL.as_ptr() as usize, Ordering::Relaxed);
                ppv.write_unaligned(std::ptr::addr_of!(ZERO_OBJ) as *mut c_void);
                return S_OK;
            }
            CreateAction::ReturnBrokenHandlerSlot => {
                let _ = state.next_handler_id.fetch_add(1, Ordering::Relaxed);
                let hstate = Arc::new(HandlerState {
                    max_bytes: 4096,
                    pending: AtomicBool::new(false),
                    canceled: AtomicBool::new(false),
                    counters: Arc::clone(&state.counters),
                });
                let Ok(raw) = LIVE_HANDLERS.alloc(broken_handler_vtable(), hstate) else {
                    return E_OUTOFMEMORY;
                };
                ppv.write_unaligned(raw);
                return S_OK;
            }
            CreateAction::ReenterOnce { inner_hr } => {
                *state.action.lock().unwrap() = CreateAction::Normal;
                let saved_hr = *state.create_hr.lock().unwrap();
                *state.create_hr.lock().unwrap() = inner_hr;
                let mut inner_out: *mut c_void = null_mut();
                let nested = MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut inner_out);
                *state.create_hr.lock().unwrap() = saved_hr;
                *state.reenter_hr.lock().unwrap() = Some(nested);
                state
                    .reenter_ptr
                    .store(inner_out as usize, Ordering::Relaxed);
            }
            CreateAction::ReenterUnbounded => {
                let mut nested_out: *mut c_void = null_mut();
                let nested = MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut nested_out);
                if nested == E_UNEXPECTED && REENTRANCY_DEPTH.get() == MAX_REENTRANCY_DEPTH {
                    state.reenter_max_depth_hit.fetch_add(1, Ordering::Relaxed);
                } else if nested >= 0 && !nested_out.is_null() {
                    release_checked(nested_out);
                }
                return nested;
            }
            CreateAction::HeapFreeTarget { realloc_sentinel } => {
                let target = state.watched_target.swap(0, Ordering::Relaxed) as *mut c_void;
                if !target.is_null() {
                    let heap = GetProcessHeap();
                    let _ = HeapFree(heap, 0, target);
                    if realloc_sentinel {
                        let repl = HeapAlloc(heap, 0, 16);
                        if !repl.is_null() {
                            std::ptr::write_bytes(repl.cast::<u8>(), 0x5a, 16);
                            state.realloc_ptr.store(repl as usize, Ordering::Relaxed);
                        }
                    }
                }
            }
            CreateAction::ProtectTargetReadOnly => {
                let target = state.watched_target.swap(0, Ordering::Relaxed) as *mut c_void;
                if !target.is_null() {
                    let mut old = 0u32;
                    let _ = VirtualProtect(target, PAGE_STRIDE, PAGE_READONLY, &mut old);
                }
            }
            CreateAction::VirtualFreeTarget => {
                let target = state.watched_target.swap(0, Ordering::Relaxed) as *mut c_void;
                if !target.is_null() {
                    let _ = VirtualFree(target, 0, MEM_RELEASE);
                }
            }
            CreateAction::Normal => {}
        }

        if create_hr < 0 {
            return create_hr;
        }

        let id = state.next_handler_id.fetch_add(1, Ordering::Relaxed);
        let hstate = Arc::new(HandlerState {
            max_bytes: 4096 + u64::from(id) * 512,
            pending: AtomicBool::new(false),
            canceled: AtomicBool::new(false),
            counters: Arc::clone(&state.counters),
        });
        let Ok(raw) = LIVE_HANDLERS.alloc(handler_vtable(), hstate) else {
            return E_OUTOFMEMORY;
        };
        ppv.write_unaligned(raw);
        create_hr
    }

    unsafe extern "win64" fn factory_lock_server(this: *mut c_void, _lock: BOOL) -> HRESULT {
        let Some(state) = LIVE_FACTORIES.pin(this) else {
            return E_INVALIDARG;
        };
        state.lock_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    fn factory_vtable() -> *const usize {
        static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTABLE, || {
            [
                factory_qi as *const () as usize,
                factory_add_ref as *const () as usize,
                factory_release as *const () as usize,
                factory_create_instance as *const () as usize,
                factory_lock_server as *const () as usize,
            ]
        })
    }

    struct RevokeGuard(u32);

    impl Drop for RevokeGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = CoRevokeClassObject(self.0);
                }
            }
        }
    }

    unsafe fn call_qi(obj: *mut c_void, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
        let qi = method(obj, 0).expect("valid QI slot");
        crate::call_guest8(qi, obj as u64, iid as *const Guid as u64, out as u64, 0, 0, 0, 0, 0)
            as HRESULT
    }

    unsafe fn call_get_max_bytes(obj: *mut c_void, out: *mut u64) -> HRESULT {
        let f = method(obj, 6).expect("valid GetMaxNumberOfBytesRequiredForResolution slot");
        crate::call_guest8(f, obj as u64, out as u64, 0, 0, 0, 0, 0, 0) as HRESULT
    }

    unsafe fn call_begin_create(
        obj: *mut c_void,
        bs: *mut c_void,
        flags: u32,
        cookie_out: *mut *mut c_void,
        cb: *mut c_void,
    ) -> HRESULT {
        let f = method(obj, 3).expect("valid BeginCreateObject slot");
        crate::call_guest8(
            f,
            obj as u64,
            bs as u64,
            0,
            flags as u64,
            0,
            cookie_out as u64,
            cb as u64,
            0,
        ) as HRESULT
    }

    unsafe fn call_end_create(
        obj: *mut c_void,
        result: *mut c_void,
        obj_type: *mut u32,
        out_obj: *mut *mut c_void,
    ) -> HRESULT {
        let f = method(obj, 4).expect("valid EndCreateObject slot");
        crate::call_guest8(
            f,
            obj as u64,
            result as u64,
            obj_type as u64,
            out_obj as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT
    }

    unsafe fn call_cancel(obj: *mut c_void) -> HRESULT {
        let f = method(obj, 5).expect("valid CancelObjectCreation slot");
        crate::call_guest8(f, obj as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
    }

    #[test]
    fn unregistered_clsid_and_parameter_checks_have_no_pretend_nsc() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut out = 0xdead_beefusize as *mut c_void;
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(MFCreateNSCByteStreamPlugin(null(), &mut out), E_POINTER);
            assert!(out.is_null());

            let ro_page = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READONLY,
            );
            let noaccess = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_NOACCESS,
            );
            assert!(!ro_page.is_null() && !noaccess.is_null());

            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, ro_page.cast()),
                E_POINTER
            );
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, noaccess.cast()),
                E_POINTER
            );
            out = 0x1234usize as *mut c_void;
            assert_eq!(
                MFCreateNSCByteStreamPlugin(noaccess.cast(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());

            let heap = GetProcessHeap();
            let short_out = HeapAlloc(heap, 0, 4);
            let short_iid = HeapAlloc(heap, 0, 8);
            assert!(!short_out.is_null() && !short_iid.is_null());
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, short_out.cast()),
                E_POINTER
            );
            out = 0x5678usize as *mut c_void;
            assert_eq!(
                MFCreateNSCByteStreamPlugin(short_iid.cast(), &mut out),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(HeapFree(heap, 0, short_out), TRUE);
            assert_eq!(HeapFree(heap, 0, short_iid), TRUE);

            // Without a registered guest factory, returns REGDB_E_CLASSNOTREG (no built-in NSC).
            out = 0x9999usize as *mut c_void;
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut out),
                REGDB_E_CLASSNOTREG
            );
            assert!(out.is_null());
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IUnknown, &mut out),
                REGDB_E_CLASSNOTREG
            );
            assert!(out.is_null());

            assert_eq!(VirtualFree(ro_page, 0, MEM_RELEASE), TRUE);
            assert_eq!(VirtualFree(noaccess, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn guest_factory_activation_functional_handler_identity_and_unaligned_io() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let state = FactoryState::new();
            let factory = LIVE_FACTORIES
                .alloc(factory_vtable(), Arc::clone(&state))
                .expect("alloc factory");
            let clsid_bytes = CLSID_NSC_BYTE_STREAM_PLUGIN.to_bytes();

            // 1. LOCAL_SERVER + SINGLEUSE must NOT match CLSCTX_INPROC_SERVER.
            let mut local_cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    factory,
                    CLSCTX_LOCAL_SERVER,
                    REGCLS_SINGLEUSE,
                    &mut local_cookie,
                ),
                S_OK
            );
            let mut out = 0x1usize as *mut c_void;
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut out),
                REGDB_E_CLASSNOTREG
            );
            assert!(out.is_null());
            assert_eq!(state.create_calls.load(Ordering::Relaxed), 0);
            assert_eq!(CoRevokeClassObject(local_cookie), S_OK);

            // 2. Register in-process guest IClassFactory.
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    factory,
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );
            let revoke = RevokeGuard(cookie);

            // 3. Genuine guest-created IMFByteStreamHandler + functional methods + COM identity.
            let mut raw: *mut c_void = null_mut();
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut raw),
                S_OK
            );
            assert!(!raw.is_null());
            assert_eq!(state.create_calls.load(Ordering::Relaxed), 1);
            assert_eq!(state.lock_calls.load(Ordering::Relaxed), 0);
            assert_eq!(state.last_outer.load(Ordering::Relaxed), 0);
            assert_eq!(*state.last_iid.lock().unwrap(), IID_IMFByteStreamHandler);

            let mut max_buf = [0xaau8; 16];
            let unaligned_qw = max_buf.as_mut_ptr().add(3).cast::<u64>();
            assert_eq!(call_get_max_bytes(raw, unaligned_qw), S_OK);
            assert_eq!(unaligned_qw.read_unaligned(), 4096);
            assert_eq!(max_buf[2], 0xaa);
            assert_eq!(max_buf[11], 0xaa);
            assert_eq!(state.counters.get_max_calls.load(Ordering::Relaxed), 1);

            // Functional BeginCreateObject / EndCreateObject / CancelObjectCreation.
            let mut cancel_cookie = 0x77usize as *mut c_void;
            let sentinel_bs = 0x100usize as *mut c_void;
            let sentinel_cb = 0x200usize as *mut c_void;
            let sentinel_res = 0x300usize as *mut c_void;
            assert_eq!(
                call_begin_create(raw, sentinel_bs, 0x21, &mut cancel_cookie, sentinel_cb),
                S_OK
            );
            assert!(cancel_cookie.is_null());
            assert_eq!(state.counters.begin_calls.load(Ordering::Relaxed), 1);
            assert_eq!(state.counters.last_flags.load(Ordering::Relaxed), 0x21);
            let mut obj_type = 99u32;
            let mut media_obj = null_mut();
            assert_eq!(
                call_end_create(raw, sentinel_res, &mut obj_type, &mut media_obj),
                S_OK
            );
            assert_eq!(state.counters.end_calls.load(Ordering::Relaxed), 1);
            assert_eq!(obj_type, MF_OBJECT_MEDIASOURCE);
            assert_eq!(media_obj, raw);
            release_checked(media_obj);
            assert_eq!(call_cancel(raw), S_OK);
            assert_eq!(state.counters.cancel_calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                call_end_create(raw, sentinel_res, &mut obj_type, &mut media_obj),
                E_UNEXPECTED
            );
            assert!(media_obj.is_null());

            // COM identity: QI(IUnknown) == raw == QI(IMFByteStreamHandler).
            let mut unk: *mut c_void = null_mut();
            let mut again: *mut c_void = null_mut();
            let mut bad: *mut c_void = 0x42usize as *mut c_void;
            assert_eq!(call_qi(raw, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, raw);
            assert_eq!(call_qi(unk, &IID_IMFByteStreamHandler, &mut again), S_OK);
            assert_eq!(again, raw);
            assert_eq!(call_qi(raw, &IID_UNKNOWN_TEST, &mut bad), E_NOINTERFACE);
            assert!(bad.is_null());
            release_checked(again);
            release_checked(unk);
            release_checked(raw);
            assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 1);

            // 4. Unaligned riid/ppv and aliased riid == ppv.
            let mut iid_buf = [0xccu8; 24];
            let mut out_buf = [0xddu8; 16];
            iid_buf[1..17].copy_from_slice(&IID_IMFByteStreamHandler.to_bytes());
            let unaligned_iid = iid_buf.as_ptr().add(1).cast::<Guid>();
            let unaligned_out = out_buf.as_mut_ptr().add(3).cast::<*mut c_void>();
            assert_eq!(
                MFCreateNSCByteStreamPlugin(unaligned_iid, unaligned_out),
                S_OK
            );
            assert_eq!(out_buf[2], 0xdd);
            assert_eq!(out_buf[11], 0xdd);
            let h1 = unaligned_out.read_unaligned();
            assert!(!h1.is_null());

            let mut alias_buf = [0xeeu8; 24];
            alias_buf[1..17].copy_from_slice(&IID_IMFByteStreamHandler.to_bytes());
            let alias_iid = alias_buf.as_ptr().add(1).cast::<Guid>();
            let alias_out = alias_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(MFCreateNSCByteStreamPlugin(alias_iid, alias_out), S_OK);
            let h2 = alias_out.read_unaligned();
            assert!(!h2.is_null() && h2 != h1);
            assert_eq!(alias_buf[0], 0xee);

            let mut q1 = 0u64;
            let mut q2 = 0u64;
            assert_eq!(call_get_max_bytes(h1, &mut q1), S_OK);
            assert_eq!(call_get_max_bytes(h2, &mut q2), S_OK);
            assert_ne!(q1, q2);
            release_checked(h1);
            release_checked(h2);
            assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 3);

            // 5. Positive custom HRESULTs, failures, factory QI refusal, and broken vtables.
            for pos_hr in [S_FALSE, HR_POS_CUSTOM] {
                state.reset(pos_hr, CreateAction::Normal);
                let mut h = null_mut();
                assert_eq!(
                    MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut h),
                    pos_hr
                );
                assert!(!h.is_null());
                release_checked(h);
                assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 1);
            }

            for err_hr in [CLASS_E_CLASSNOTAVAILABLE, E_OUTOFMEMORY, E_FAIL] {
                state.reset(err_hr, CreateAction::Normal);
                let mut h = 0x55usize as *mut c_void;
                assert_eq!(
                    MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut h),
                    err_hr
                );
                assert!(h.is_null());
            }

            state.reset(S_OK, CreateAction::Normal);
            let mut h = 0x66usize as *mut c_void;
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_UNKNOWN_TEST, &mut h),
                E_NOINTERFACE
            );
            assert!(h.is_null());

            state.reset(S_OK, CreateAction::Normal);
            state.refuse_factory_qi.store(true, Ordering::Relaxed);
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut h),
                E_NOINTERFACE
            );
            assert_eq!(state.create_calls.load(Ordering::Relaxed), 0);

            state.reset(S_OK, CreateAction::ReturnNullOnSuccess);
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut h),
                E_NOINTERFACE
            );
            assert!(h.is_null());

            state.reset(S_OK, CreateAction::ReturnNullIUnknownSlot);
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IUnknown, &mut h),
                E_NOTIMPL
            );
            assert!(h.is_null());

            state.reset(S_OK, CreateAction::ReturnBrokenHandlerSlot);
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut h),
                E_NOTIMPL
            );
            assert!(h.is_null());
            assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 1);

            drop(revoke);
            let (refs, dropped) = LIVE_FACTORIES.release(factory);
            assert_eq!(refs, 0);
            drop(dropped);
        }
    }

    #[test]
    fn output_watches_and_bounded_reentrancy_prevent_uaf_and_leaks() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let state = FactoryState::new();
            let factory = LIVE_FACTORIES
                .alloc(factory_vtable(), Arc::clone(&state))
                .expect("alloc factory");
            let clsid_bytes = CLSID_NSC_BYTE_STREAM_PLUGIN.to_bytes();
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    factory,
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );
            let revoke = RevokeGuard(cookie);

            // 1. HeapFree + immediate HeapAlloc reuse (ABA) during callback caught by OutputSpan.
            let heap = GetProcessHeap();
            let heap_out = HeapAlloc(heap, 0, 16);
            assert!(!heap_out.is_null());
            state.reset(S_OK, CreateAction::HeapFreeTarget { realloc_sentinel: true });
            state
                .watched_target
                .store(heap_out as usize, Ordering::Relaxed);
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, heap_out.cast()),
                E_POINTER
            );
            // Created handler was cleanly released without leaking.
            assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 1);
            let repl = state.realloc_ptr.load(Ordering::Relaxed) as *mut u8;
            if !repl.is_null() {
                let bytes = std::slice::from_raw_parts(repl, 16);
                assert!(bytes.iter().all(|&b| b == 0x5a));
                assert_eq!(HeapFree(heap, 0, repl.cast()), TRUE);
            }

            // 2. VirtualProtect(PAGE_READONLY) during callback caught by OutputSpan.
            let vm_ro = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!vm_ro.is_null());
            state.reset(S_OK, CreateAction::ProtectTargetReadOnly);
            state
                .watched_target
                .store(vm_ro as usize, Ordering::Relaxed);
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, vm_ro.cast()),
                E_POINTER
            );
            assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 1);
            assert!(vm_ro.cast::<*mut c_void>().read_unaligned().is_null());
            assert_eq!(VirtualFree(vm_ro, 0, MEM_RELEASE), TRUE);

            // 3. VirtualFree during callback caught by OutputSpan GuestReservation generation.
            let vm_free = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!vm_free.is_null());
            state.reset(S_OK, CreateAction::VirtualFreeTarget);
            state
                .watched_target
                .store(vm_free as usize, Ordering::Relaxed);
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, vm_free.cast()),
                E_POINTER
            );
            assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 1);

            // 4. Nested reentrancy succeeds independently without corrupting outer ProcessView.
            state.reset(S_OK, CreateAction::ReenterOnce { inner_hr: S_OK });
            let mut outer = null_mut();
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut outer),
                S_OK
            );
            let inner = state.reenter_ptr.load(Ordering::Relaxed) as *mut c_void;
            assert_eq!(*state.reenter_hr.lock().unwrap(), Some(S_OK));
            assert!(!outer.is_null() && !inner.is_null() && outer != inner);
            assert_eq!(state.create_calls.load(Ordering::Relaxed), 2);
            release_checked(inner);
            release_checked(outer);
            assert_eq!(state.counters.destroyed.load(Ordering::Relaxed), 2);

            // 5. Unbounded recursion hits MAX_REENTRANCY_DEPTH cleanly with E_UNEXPECTED.
            state.reset(S_OK, CreateAction::ReenterUnbounded);
            let mut deep_out = 0x1usize as *mut c_void;
            assert_eq!(
                MFCreateNSCByteStreamPlugin(&IID_IMFByteStreamHandler, &mut deep_out),
                E_UNEXPECTED
            );
            assert!(deep_out.is_null());
            assert_eq!(
                state.create_calls.load(Ordering::Relaxed),
                u32::from(MAX_REENTRANCY_DEPTH)
            );
            assert_eq!(state.reenter_max_depth_hit.load(Ordering::Relaxed), 1);
            assert_eq!(REENTRANCY_DEPTH.get(), 0);

            drop(revoke);
            let (refs, dropped) = LIVE_FACTORIES.release(factory);
            assert_eq!(refs, 0);
            drop(dropped);
        }
    }
}
