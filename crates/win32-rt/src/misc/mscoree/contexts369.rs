//! CLR private contexts performance counters (`GetPrivateContextsPerfCounters`).
//!
//! Verified against retail x64 PEs and PDBs:
//! - `mscorwks.dll` (2.0): `GetPrivateContextsPerfCounters` (RVA `0x50bc20`) and
//!   `GetPrivateContextsPerfCountersEx` (RVA `0x2af27c`) load
//!   `PerfCounters::m_pPrivatePerf` (RVA `0x8ce628`, statically initialized to
//!   `&PerfCounters::m_garbage` at RVA `0x8e84c0`) and return `m_pPrivatePerf + 0xb0`.
//!   `Context::Context(AppDomain*)` (RVA `0x258e94`, called by
//!   `Context::SetupDefaultContext` RVA `0x258e3c` from `AppDomain::Init` RVA
//!   `0x76c5a4`) increments `DWORD` at `+0xc4` (`Perf_Contexts + 0x14`, `cContexts`).
//!   `Context::~Context()` (RVA `0x29a46c`, called via
//!   `Context::CleanupDefaultContext` RVA `0x29a42c` from `AppDomain::Terminate`
//!   RVA `0x25814c`) decrements `DWORD` at `+0xc4`. Neighboring offsets confirm
//!   the 6-DWORD (`0x18`-byte) `Perf_Contexts` slice: `+0xb8` `cProxies`
//!   (`CRemotingServices::CreateTransparentProxy` RVA `0x690da1`), `+0xbc`
//!   `cClasses` (`EEClass::SetContextfull` RVA `0x5b0806`), `+0xc0` `cObjAlloc`
//!   (RVA `0x4ce856`), `+0xc4` `cContexts`, followed at `+0xc8` by
//!   `Perf_Interop::cCCW` (`ComCallWrapperCache::AddRef/Release` RVAs
//!   `0x29ee34`/`0x2a9ca6`).
//! - `clr.dll` (4.x): `GetPrivateContextsPerfCounters` (RVA `0x1b58e0`) loads
//!   `m_pPrivatePerf` (RVA `0x9458d8`, statically initialized to `m_garbage` at
//!   RVA `0x9458e0`) and returns `m_pPrivatePerf + 0xb0`; context create/destroy
//!   increments/decrements `+0xc4` (RVAs `0x1a2ca6`/`0x1bbb05` and
//!   `0x46aba4`/`0x46acc5`), `+0xbc` (`0x1ba6b0`), `+0xc0` (`0x3ae314`), and
//!   `+0xc8` starts `Perf_Interop::cCCW` (RVAs `0x18404e`/`0x166651`/`0xf8f07`).
//! - `mscoree.dll` / `mscoreei.dll`: `ShellShim_GetPrivateContextsPerfCounters`
//!   (RVA `0x1ab30`, fallback `?GetPrivateContextsPerfCounters@@YAPEAUPerf_Contexts@@XZ`
//!   RVA `0x24688`; `mscoreei.dll` RVA `0x297b0`) binds the process CLR runtime
//!   first and forwards to the runtime's `GetPrivateContextsPerfCounters`,
//!   returning `NULL` if binding fails.
//!
//! Only `cContexts` (the last DWORD) is maintained by the embedded CLR from
//! real AppDomain default-context creation and teardown; the other five
//! remoting/context-bound counters stay zero unless written directly by the guest.

use crate::heap::ProcessView;
use crate::types::HRESULT;
use std::ffi::c_void;
use std::mem::{align_of, offset_of, size_of};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Retail `Perf_Contexts` slice at `PerfCounterIPCControlBlock + 0xb0` (6 DWORDs).
#[repr(C)]
#[allow(dead_code)]
pub(crate) struct PerfContexts {
    pub c_remote_calls: AtomicU32, // +0x00 (private perf +0xb0)
    pub c_channels: AtomicU32,     // +0x04 (private perf +0xb4)
    pub c_proxies: AtomicU32,      // +0x08 (private perf +0xb8)
    pub c_classes: AtomicU32,      // +0x0c (private perf +0xbc)
    pub c_obj_alloc: AtomicU32,    // +0x10 (private perf +0xc0)
    pub c_contexts: AtomicU32,     // +0x14 (private perf +0xc4)
}

const _: () = assert!(size_of::<PerfContexts>() == 24);
const _: () = assert!(align_of::<PerfContexts>() == 4);
const _: () = assert!(offset_of!(PerfContexts, c_remote_calls) == 0);
const _: () = assert!(offset_of!(PerfContexts, c_channels) == 4);
const _: () = assert!(offset_of!(PerfContexts, c_proxies) == 8);
const _: () = assert!(offset_of!(PerfContexts, c_classes) == 12);
const _: () = assert!(offset_of!(PerfContexts, c_obj_alloc) == 16);
const _: () = assert!(offset_of!(PerfContexts, c_contexts) == 20);

struct PerfBlockState {
    view: Option<ProcessView>,
    pending_contexts: i32,
}

impl PerfBlockState {
    const fn new() -> Self {
        Self {
            view: None,
            pending_contexts: 0,
        }
    }

    fn ensure(&mut self, cache: &AtomicUsize) -> *mut PerfContexts {
        if let Some(view) = self.view.as_ref() {
            return view.as_ptr().cast();
        }
        let Some(view) = ProcessView::new(size_of::<PerfContexts>()) else {
            return null_mut();
        };
        let ptr = view.as_ptr().cast::<PerfContexts>();
        if (ptr as usize) % align_of::<PerfContexts>() != 0 {
            return null_mut();
        }
        let pending = self.pending_contexts;
        self.pending_contexts = 0;
        if pending != 0 {
            // Seed before publishing `cache` so the first reader sees prior live contexts.
            unsafe {
                (*ptr).c_contexts.store(pending as u32, Ordering::Relaxed);
            }
        }
        cache.store(ptr as usize, Ordering::Release);
        self.view = Some(view);
        ptr
    }

    fn adjust(&mut self, delta: i32) {
        if let Some(view) = self.view.as_ref() {
            let ptr = view.as_ptr().cast::<PerfContexts>();
            unsafe {
                (*ptr).c_contexts.fetch_add(delta as u32, Ordering::AcqRel);
            }
        } else {
            self.pending_contexts = self.pending_contexts.wrapping_add(delta);
        }
    }
}

static BLOCK_PTR: AtomicUsize = AtomicUsize::new(0);
static STATE: Mutex<PerfBlockState> = Mutex::new(PerfBlockState::new());

fn ensure_block() -> *mut PerfContexts {
    let cached = BLOCK_PTR.load(Ordering::Acquire);
    if cached != 0 {
        return cached as *mut PerfContexts;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.ensure(&BLOCK_PTR)
}

pub(crate) fn adjust_live_contexts(delta: i32) {
    if delta == 0 {
        return;
    }
    let cached = BLOCK_PTR.load(Ordering::Acquire);
    if cached != 0 {
        // Atomic wrapping delta preserves concurrent guest writes to `cContexts`.
        unsafe {
            (*(cached as *const PerfContexts))
                .c_contexts
                .fetch_add(delta as u32, Ordering::AcqRel);
        }
        return;
    }
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.adjust(delta);
}

pub(crate) fn on_context_created() {
    adjust_live_contexts(1);
}

pub(crate) fn on_context_destroyed() {
    adjust_live_contexts(-1);
}

fn shim_with_bind(bind_fn: impl FnOnce() -> Result<(), HRESULT>) -> *mut c_void {
    if bind_fn().is_err() {
        return null_mut();
    }
    ensure_block().cast()
}

/// `Perf_Contexts *STDAPICALLTYPE GetPrivateContextsPerfCounters(void)` (`mscoree.dll`).
///
/// Binds the process CLR shim via `legacy::bind` before returning the shared
/// writable `Perf_Contexts` block, returning `NULL` if binding fails.
pub unsafe extern "win64" fn GetPrivateContextsPerfCounters() -> *mut c_void {
    shim_with_bind(|| unsafe { super::legacy::bind() })
}

/// `Perf_Contexts *STDAPICALLTYPE GetPrivateContextsPerfCounters(void)` (`mscorwks.dll`).
///
/// Returns the shared writable `Perf_Contexts` block immediately without
/// triggering `mscoree.dll` shim binding.
pub unsafe extern "win64" fn workstation_get_private_contexts_perf_counters() -> *mut c_void {
    ensure_block().cast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{GetProcessHeap, HeapFree, HeapSize};
    use crate::misc::clr;
    use crate::types::{E_FAIL, E_INVALIDARG, S_OK};

    #[test]
    fn pending_deltas_seed_borrowed_view_before_publication() {
        let mut local = PerfBlockState::new();
        let cache = AtomicUsize::new(0);
        local.adjust(2);
        local.adjust(-1);
        let ptr = local.ensure(&cache);
        assert!(!ptr.is_null());
        assert_eq!(cache.load(Ordering::Acquire), ptr as usize);
        unsafe {
            let block = &*ptr;
            assert_eq!(block.c_remote_calls.load(Ordering::Acquire), 0);
            assert_eq!(block.c_channels.load(Ordering::Acquire), 0);
            assert_eq!(block.c_proxies.load(Ordering::Acquire), 0);
            assert_eq!(block.c_classes.load(Ordering::Acquire), 0);
            assert_eq!(block.c_obj_alloc.load(Ordering::Acquire), 0);
            assert_eq!(block.c_contexts.load(Ordering::Acquire), 1);
            assert_eq!(HeapSize(GetProcessHeap(), 0, ptr.cast()), 24);
            assert_eq!(HeapFree(GetProcessHeap(), 0, ptr.cast()), 0);
            block.c_contexts.fetch_add(40, Ordering::AcqRel);
            local.adjust(3);
            local.adjust(-1);
            assert_eq!(block.c_contexts.load(Ordering::Acquire), 43);
        }
        assert_eq!(local.ensure(&cache), ptr);
    }

    #[test]
    fn shim_binding_controls_pointer_and_shares_borrowed_storage() {
        unsafe {
            assert!(shim_with_bind(|| Err(E_FAIL)).is_null());
            let wks = workstation_get_private_contexts_perf_counters();
            assert!(!wks.is_null());
            assert_eq!((wks as usize) % align_of::<PerfContexts>(), 0);
            assert_eq!(shim_with_bind(|| Ok(())), wks);
            assert_eq!(GetPrivateContextsPerfCounters(), wks);
            assert_eq!(HeapSize(GetProcessHeap(), 0, wks.cast_const()), 24);
            assert_eq!(HeapFree(GetProcessHeap(), 0, wks), 0);
            let wks_addr = wks as usize;
            std::thread::spawn(move || {
                assert_eq!(
                    workstation_get_private_contexts_perf_counters() as usize,
                    wks_addr
                );
                assert_eq!(GetPrivateContextsPerfCounters() as usize, wks_addr);
            })
            .join()
            .unwrap();
        }
    }

    #[test]
    fn domain_lifecycle_updates_last_dword_and_preserves_guest_writes() {
        unsafe {
            let raw = workstation_get_private_contexts_perf_counters();
            assert!(!raw.is_null());
            assert_eq!(GetPrivateContextsPerfCounters(), raw);
            let block = &*(raw as *const PerfContexts);

            // Ensure the initial default AppDomain is initialized.
            assert!(!clr::mono_jit_init("DefaultDomain").is_null());
            let base = block.c_contexts.load(Ordering::Acquire);
            assert!(base >= 1);

            // Simulate guest writes to all 6 DWORDs, including an offset on cContexts.
            block.c_remote_calls.store(11, Ordering::Release);
            block.c_channels.store(22, Ordering::Release);
            block.c_proxies.store(33, Ordering::Release);
            block.c_classes.store(44, Ordering::Release);
            block.c_obj_alloc.store(55, Ordering::Release);
            block.c_contexts.fetch_add(70, Ordering::AcqRel);
            let expected_base = base.wrapping_add(70);
            assert_eq!(block.c_contexts.load(Ordering::Acquire), expected_base);

            let dom_a = clr::mscoree_create_domain("Contexts369A");
            assert_eq!(
                block.c_contexts.load(Ordering::Acquire),
                expected_base.wrapping_add(1)
            );
            let dom_b = clr::mscoree_create_domain("Contexts369B");
            assert_eq!(
                block.c_contexts.load(Ordering::Acquire),
                expected_base.wrapping_add(2)
            );

            // Unload once decrements; duplicate/invalid unload does not.
            assert_eq!(clr::mscoree_unload_domain(dom_a), S_OK);
            assert_eq!(
                block.c_contexts.load(Ordering::Acquire),
                expected_base.wrapping_add(1)
            );
            assert_eq!(clr::mscoree_unload_domain(dom_a), E_INVALIDARG);
            assert_eq!(clr::mscoree_unload_domain(0x7fff_ffff), E_INVALIDARG);
            assert_eq!(
                block.c_contexts.load(Ordering::Acquire),
                expected_base.wrapping_add(1)
            );
            assert_eq!(clr::mscoree_unload_domain(dom_b), S_OK);
            assert_eq!(block.c_contexts.load(Ordering::Acquire), expected_base);

            // Embedded CoreCLR domain init + teardown updates cContexts symmetrically.
            let (host, core_dom) = clr::coreclr_initialize("", "Contexts369Core", &[]).unwrap();
            assert_eq!(
                block.c_contexts.load(Ordering::Acquire),
                expected_base.wrapping_add(1)
            );
            assert_eq!(
                clr::coreclr_shutdown(host, core_dom.wrapping_add(1)),
                Err(E_INVALIDARG)
            );
            assert_eq!(
                block.c_contexts.load(Ordering::Acquire),
                expected_base.wrapping_add(1)
            );
            assert_eq!(clr::coreclr_shutdown(host, core_dom), Ok(0));
            assert_eq!(block.c_contexts.load(Ordering::Acquire), expected_base);
            assert_eq!(clr::coreclr_shutdown(host, core_dom), Err(E_INVALIDARG));
            assert_eq!(block.c_contexts.load(Ordering::Acquire), expected_base);

            // Guest-owned fields stayed untouched through CLR domain transitions.
            assert_eq!(block.c_remote_calls.load(Ordering::Acquire), 11);
            assert_eq!(block.c_channels.load(Ordering::Acquire), 22);
            assert_eq!(block.c_proxies.load(Ordering::Acquire), 33);
            assert_eq!(block.c_classes.load(Ordering::Acquire), 44);
            assert_eq!(block.c_obj_alloc.load(Ordering::Acquire), 55);

            // Restore guest edits so subsequent tests in this process see clean counters.
            block.c_remote_calls.store(0, Ordering::Release);
            block.c_channels.store(0, Ordering::Release);
            block.c_proxies.store(0, Ordering::Release);
            block.c_classes.store(0, Ordering::Release);
            block.c_obj_alloc.store(0, Ordering::Release);
            block.c_contexts.fetch_sub(70, Ordering::AcqRel);
            assert_eq!(block.c_contexts.load(Ordering::Acquire), base);
        }
    }
}
