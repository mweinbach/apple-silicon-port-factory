//! Win7 SP1 AMD64 `cryptui.dll` `EnrollmentCOMObjectFactory_getInstance`
//! (export `#50`, RVA `0x028fd8..0x029088`, matched `cryptui.pdb`).
//!
//! Generic process-local COM lazy-cache helper:
//! - Returns `E_INVALIDARG` immediately when `ppvOut == NULL`.
//! - If `*pfCoInit == FALSE`, calls `CoInitialize(NULL)`; on `hr >= 0` sets
//!   `*pfCoInit = TRUE`.
//! - If `*ppCached == NULL`, calls
//!   `CoCreateInstance(rclsid, NULL, CLSCTX_INPROC_SERVER, riid, ppCached)`
//!   requiring strictly `S_OK`.
//! - On any failure (including `CoInitialize` failure or non-`S_OK`
//!   `CoCreateInstance`), releases any non-null cached/created interface,
//!   clears `*ppCached = NULL`, and leaves `*ppvOut` unchanged.
//! - On success, calls `AddRef()` on `*ppCached`, stores it in `*ppvOut`, and
//!   returns `S_OK` (or propagates `CoInitialize`'s `S_FALSE` when reusing a
//!   prior cached instance).
//!
//! No certificate/enrollment logic; strictly generic local COM with watched
//! disjoint checked unaligned outputs (`OutputBatch`), `MethodWatch` callback
//! lifetime protection, rollback on output retirement, and same-slot reentry
//! rejection.

use crate::{
    com::Guid,
    heap::ProcessView,
    kernel32::guest::{self, OutputBatch},
    misc::{combase::interface::MethodWatch, ole32},
    types::{BOOL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK, TRUE},
};
use std::{
    cell::RefCell,
    ffi::c_void,
    mem::size_of,
    ptr::{addr_of, addr_of_mut, null_mut},
};

const CLSCTX_INPROC_SERVER: u32 = 1;
const SLOT_ADD_REF: usize = 1;
const SLOT_RELEASE: usize = 2;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;
const MAX_DEPTH: usize = 16;

#[repr(C)]
struct StagedCreate {
    clsid: [u8; 16],
    iid: [u8; 16],
    out: *mut c_void,
}

thread_local! {
    static ACTIVE: RefCell<Vec<[(usize, usize); 3]>> = const { RefCell::new(Vec::new()) };
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.0.saturating_add(b.1) && b.0 < a.0.saturating_add(a.1)
}

fn watch_overlaps_outputs<const N: usize>(
    watch: &MethodWatch<N>,
    ranges: [(usize, usize); 3],
) -> bool {
    ranges
        .into_iter()
        .any(|(addr, len)| watch.overlaps(addr..addr.saturating_add(len)))
}

struct ActiveGuard;

impl ActiveGuard {
    fn enter(ranges: [(usize, usize); 3]) -> Option<Self> {
        ACTIVE.with(|cell| {
            let mut stack = cell.borrow_mut();
            if stack.len() >= MAX_DEPTH {
                return None;
            }
            let conflicts = stack.iter().any(|active| {
                active
                    .iter()
                    .any(|&a| ranges.iter().any(|&b| ranges_overlap(a, b)))
            });
            if conflicts {
                return None;
            }
            stack.push(ranges);
            Some(Self)
        })
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.with(|cell| {
            cell.borrow_mut().pop();
        });
    }
}

struct CoInitGuard {
    active: bool,
}

impl CoInitGuard {
    fn new(active: bool) -> Self {
        Self { active }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for CoInitGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                ole32::CoUninitialize();
            }
        }
    }
}

unsafe fn invoke_watched(obj: *mut c_void, watch: &MethodWatch<2>, slot: usize) -> bool {
    let Ok(target) = watch.target(slot) else {
        return false;
    };
    let _ = crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0);
    true
}

unsafe fn release_if_valid(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    if let Ok(watch) = MethodWatch::capture(obj, [SLOT_RELEASE]) {
        if let Ok(release_fn) = watch.target(SLOT_RELEASE) {
            let _ = crate::call_guest8(release_fn, obj as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe fn commit_create_failure(
    init_flag: BOOL,
    flag_pin: OutputBatch<1>,
    cache_pin: OutputBatch<1>,
    co_guard: &mut CoInitGuard,
    hr: HRESULT,
) -> HRESULT {
    let ok = if init_flag == FALSE {
        OutputBatch::join([flag_pin, cache_pin])
            .is_some_and(|batch| batch.publish([&TRUE.to_le_bytes(), &[0u8; 8]]))
    } else {
        cache_pin.publish([&[0u8; 8]])
    };
    if ok {
        co_guard.disarm();
        hr
    } else {
        E_POINTER
    }
}

pub unsafe extern "win64" fn EnrollmentCOMObjectFactory_getInstance(
    pf_co_init: *mut BOOL,
    rclsid: *const Guid,
    riid: *const Guid,
    pp_cached: *mut *mut c_void,
    ppv_out: *mut *mut c_void,
) -> HRESULT {
    if ppv_out.is_null() {
        return E_INVALIDARG;
    }
    let ranges = [
        (pf_co_init as usize, size_of::<BOOL>()),
        (pp_cached as usize, size_of::<*mut c_void>()),
        (ppv_out as usize, size_of::<*mut c_void>()),
    ];
    let Some(flag_pin) = OutputBatch::capture([ranges[0]]) else {
        return E_POINTER;
    };
    let Some(cache_pin) = OutputBatch::capture([ranges[1]]) else {
        return E_POINTER;
    };
    let Some(out_pin) = OutputBatch::capture([ranges[2]]) else {
        return E_POINTER;
    };
    if ranges_overlap(ranges[0], ranges[1])
        || ranges_overlap(ranges[0], ranges[2])
        || ranges_overlap(ranges[1], ranges[2])
    {
        return E_POINTER;
    }
    let Some(_active) = ActiveGuard::enter(ranges) else {
        return E_UNEXPECTED;
    };

    let Ok(flag_bytes) = guest::read::<4>(pf_co_init.cast()) else {
        return E_POINTER;
    };
    let init_flag = BOOL::from_le_bytes(flag_bytes);
    let Ok(cached_bytes) = guest::read::<8>(pp_cached.cast()) else {
        return E_POINTER;
    };
    let initial_cached = usize::from_le_bytes(cached_bytes) as *mut c_void;

    let initial_watch = if initial_cached.is_null() {
        None
    } else {
        let Ok(watch) = MethodWatch::capture(initial_cached, [SLOT_ADD_REF, SLOT_RELEASE]) else {
            return E_POINTER;
        };
        if watch_overlaps_outputs(&watch, ranges) {
            return E_POINTER;
        }
        Some(watch)
    };

    let mut hr = S_OK;
    let mut co_guard = CoInitGuard::new(false);
    if init_flag == FALSE {
        hr = ole32::CoInitialize(null_mut());
        if hr < 0 {
            if let Some(watch) = initial_watch {
                let Ok(release_fn) = watch.target(SLOT_RELEASE) else {
                    return E_POINTER;
                };
                if !cache_pin.publish([&[0u8; 8]]) {
                    return E_POINTER;
                }
                let _ = crate::call_guest8(release_fn, initial_cached as u64, 0, 0, 0, 0, 0, 0, 0);
            }
            return hr;
        }
        co_guard = CoInitGuard::new(true);
    }

    if let Some(watch) = initial_watch {
        if watch.target(SLOT_RELEASE).is_err()
            || !invoke_watched(initial_cached, &watch, SLOT_ADD_REF)
        {
            return E_POINTER;
        }
        let ptr_bytes = (initial_cached as usize).to_le_bytes();
        // AddRef can dispatch guest code. Do not return a replacement
        // interface or a pointer whose vtable retired during the call.
        let published =
            if watch.target(SLOT_ADD_REF).is_err() || watch.target(SLOT_RELEASE).is_err() {
                false
            } else if init_flag == FALSE {
                OutputBatch::join([flag_pin, out_pin])
                    .is_some_and(|batch| batch.publish([&TRUE.to_le_bytes(), &ptr_bytes]))
            } else {
                out_pin.publish([&ptr_bytes])
            };
        if !published {
            let _ = invoke_watched(initial_cached, &watch, SLOT_RELEASE);
            return E_POINTER;
        }
        co_guard.disarm();
        return hr;
    }

    if rclsid.is_null() || riid.is_null() {
        return commit_create_failure(init_flag, flag_pin, cache_pin, &mut co_guard, E_INVALIDARG);
    }
    let Ok(clsid_bytes) = guest::read::<16>(rclsid.cast()) else {
        return E_POINTER;
    };
    let Ok(iid_bytes) = guest::read::<16>(riid.cast()) else {
        return E_POINTER;
    };

    let Some(scratch) = ProcessView::new(size_of::<StagedCreate>()) else {
        return E_OUTOFMEMORY;
    };
    let raw = scratch.as_ptr().cast::<StagedCreate>();
    addr_of_mut!((*raw).clsid).write_unaligned(clsid_bytes);
    addr_of_mut!((*raw).iid).write_unaligned(iid_bytes);
    addr_of_mut!((*raw).out).write_unaligned(null_mut());
    let create_hr = ole32::CoCreateInstance(
        addr_of!((*raw).clsid).cast::<u8>(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        addr_of!((*raw).iid).cast::<u8>(),
        addr_of_mut!((*raw).out),
    );
    let created = addr_of!((*raw).out).read_unaligned();
    drop(scratch);

    if create_hr != S_OK {
        release_if_valid(created);
        return commit_create_failure(init_flag, flag_pin, cache_pin, &mut co_guard, create_hr);
    }
    if created.is_null() {
        return E_POINTER;
    }
    let Ok(watch) = MethodWatch::capture(created, [SLOT_ADD_REF, SLOT_RELEASE]) else {
        release_if_valid(created);
        return E_POINTER;
    };
    if watch_overlaps_outputs(&watch, ranges) {
        let _ = invoke_watched(created, &watch, SLOT_RELEASE);
        return E_POINTER;
    }
    if !invoke_watched(created, &watch, SLOT_ADD_REF) {
        let _ = invoke_watched(created, &watch, SLOT_RELEASE);
        return E_POINTER;
    }

    let ptr_bytes = (created as usize).to_le_bytes();
    let published = if watch.target(SLOT_ADD_REF).is_err() || watch.target(SLOT_RELEASE).is_err() {
        false
    } else if init_flag == FALSE {
        OutputBatch::join([flag_pin, cache_pin, out_pin])
            .is_some_and(|batch| batch.publish([&TRUE.to_le_bytes(), &ptr_bytes, &ptr_bytes]))
    } else {
        OutputBatch::join([cache_pin, out_pin])
            .is_some_and(|batch| batch.publish([&ptr_bytes, &ptr_bytes]))
    };
    if !published {
        let _ = invoke_watched(created, &watch, SLOT_RELEASE);
        let _ = invoke_watched(created, &watch, SLOT_RELEASE);
        return E_POINTER;
    }
    co_guard.disarm();
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        com::{
            com_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj,
            IID_IClassFactory, IID_IUnknown,
        },
        types::{E_NOINTERFACE, S_FALSE},
    };
    use std::{
        ptr::null,
        sync::{
            atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering},
            Arc, OnceLock,
        },
    };

    const COINIT_MULTITHREADED: u32 = 0;
    const REGCLS_MULTIPLEUSE: u32 = 1;
    const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as HRESULT;
    const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as HRESULT;

    const CLSID_FACTORY_A: Guid = guid("f5980001-7c2a-4d8e-9b1f-598000000001");
    const CLSID_FACTORY_B: Guid = guid("f5980002-7c2a-4d8e-9b1f-598000000002");
    const CLSID_S_FALSE: Guid = guid("f5980003-7c2a-4d8e-9b1f-598000000003");
    const CLSID_RETIRE: Guid = guid("f5980004-7c2a-4d8e-9b1f-598000000004");
    const CLSID_TAMPER: Guid = guid("f5980005-7c2a-4d8e-9b1f-598000000005");
    const CLSID_REENTER: Guid = guid("f5980006-7c2a-4d8e-9b1f-598000000006");
    const CLSID_UNREGISTERED: Guid = guid("f598ffff-7c2a-4d8e-9b1f-59800000ffff");
    const IID_TEST_OBJ: Guid = guid("f5981001-7c2a-4d8e-9b1f-598000001001");

    static TAMPERED_RELEASES: AtomicU32 = AtomicU32::new(0);

    struct TestObjState {
        drops: Arc<AtomicU32>,
        add_refs: Arc<AtomicU32>,
        releases: Arc<AtomicU32>,
        retire_out: AtomicUsize,
        tamper_vtbl: usize,
    }

    unsafe extern "win64" fn test_obj_qi(
        this: *mut ComObj<TestObjState>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IUnknown, IID_TEST_OBJ])
    }

    unsafe extern "win64" fn test_obj_add_ref(this: *mut ComObj<TestObjState>) -> u32 {
        let st = ComObj::inner(this);
        st.add_refs.fetch_add(1, Ordering::AcqRel);
        let retire = st.retire_out.swap(0, Ordering::AcqRel);
        if retire != 0 {
            assert!(crate::heap::free(retire as *mut c_void));
        }
        if st.tamper_vtbl != 0 {
            (*this).vtbl = st.tamper_vtbl as *const usize;
        }
        ComObj::add_ref(this)
    }

    unsafe extern "win64" fn test_obj_release(this: *mut ComObj<TestObjState>) -> u32 {
        let drops = Arc::clone(&ComObj::inner(this).drops);
        ComObj::inner(this).releases.fetch_add(1, Ordering::AcqRel);
        let rem = ComObj::release(this);
        if rem == 0 {
            drops.fetch_add(1, Ordering::AcqRel);
        }
        rem
    }

    fn test_obj_vtable() -> *const usize {
        static VT: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VT, || {
            [
                test_obj_qi as *const () as usize,
                test_obj_add_ref as *const () as usize,
                test_obj_release as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn tampered_release(_this: *mut c_void) -> u32 {
        TAMPERED_RELEASES.fetch_add(1, Ordering::AcqRel);
        0
    }

    fn tampered_vtable() -> *const usize {
        static VT: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VT, || {
            [
                test_obj_qi as *const () as usize,
                test_obj_add_ref as *const () as usize,
                tampered_release as *const () as usize,
            ]
        })
    }

    struct FactoryState {
        creates: Arc<AtomicU32>,
        drops: Arc<AtomicU32>,
        add_refs: Arc<AtomicU32>,
        releases: Arc<AtomicU32>,
        return_hr: HRESULT,
        retire_out: AtomicUsize,
        tamper_vtbl: usize,
        last_created: Arc<AtomicUsize>,
        on_create: Option<unsafe fn()>,
    }

    unsafe extern "win64" fn factory_qi(
        this: *mut ComObj<FactoryState>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IUnknown, IID_IClassFactory])
    }

    unsafe extern "win64" fn factory_create_instance(
        this: *mut ComObj<FactoryState>,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if !outer.is_null() {
            return 0x8004_0110u32 as HRESULT;
        }
        let st = ComObj::inner(this);
        st.creates.fetch_add(1, Ordering::AcqRel);
        if let Some(hook) = st.on_create {
            hook();
        }
        if riid.is_null() {
            return E_INVALIDARG;
        }
        let iid = riid.read_unaligned();
        if iid != IID_IUnknown && iid != IID_TEST_OBJ {
            return E_NOINTERFACE;
        }
        let obj = ComObj::new(
            test_obj_vtable(),
            TestObjState {
                drops: Arc::clone(&st.drops),
                add_refs: Arc::clone(&st.add_refs),
                releases: Arc::clone(&st.releases),
                retire_out: AtomicUsize::new(st.retire_out.swap(0, Ordering::AcqRel)),
                tamper_vtbl: st.tamper_vtbl,
            },
        );
        st.last_created.store(obj as usize, Ordering::Release);
        ppv.write_unaligned(obj.cast());
        st.return_hr
    }

    unsafe extern "win64" fn factory_lock_server(
        _this: *mut ComObj<FactoryState>,
        _lock: BOOL,
    ) -> HRESULT {
        S_OK
    }

    fn factory_vtable() -> *const usize {
        static VT: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VT, || {
            [
                factory_qi as *const () as usize,
                com_add_ref::<FactoryState> as *const () as usize,
                com_release::<FactoryState> as *const () as usize,
                factory_create_instance as *const () as usize,
                factory_lock_server as *const () as usize,
            ]
        })
    }

    struct RegisteredFactory {
        cookie: u32,
    }

    impl RegisteredFactory {
        unsafe fn register(clsid: Guid, state: FactoryState) -> Self {
            let factory = ComObj::new(factory_vtable(), state);
            let mut cookie = 0u32;
            let bytes = clsid.to_bytes();
            let hr = ole32::CoRegisterClassObject(
                bytes.as_ptr(),
                factory.cast(),
                CLSCTX_INPROC_SERVER,
                REGCLS_MULTIPLEUSE,
                &mut cookie,
            );
            ComObj::release(factory);
            assert_eq!(hr, S_OK);
            assert_ne!(cookie, 0);
            Self { cookie }
        }
    }

    impl Drop for RegisteredFactory {
        fn drop(&mut self) {
            unsafe {
                let _ = ole32::CoRevokeClassObject(self.cookie);
            }
        }
    }

    fn make_state(
        return_hr: HRESULT,
        retire_out: usize,
        tamper_vtbl: usize,
        on_create: Option<unsafe fn()>,
    ) -> (
        FactoryState,
        Arc<AtomicU32>,
        Arc<AtomicU32>,
        Arc<AtomicU32>,
        Arc<AtomicU32>,
        Arc<AtomicUsize>,
    ) {
        let creates = Arc::new(AtomicU32::new(0));
        let drops = Arc::new(AtomicU32::new(0));
        let add_refs = Arc::new(AtomicU32::new(0));
        let releases = Arc::new(AtomicU32::new(0));
        let last_created = Arc::new(AtomicUsize::new(0));
        let state = FactoryState {
            creates: Arc::clone(&creates),
            drops: Arc::clone(&drops),
            add_refs: Arc::clone(&add_refs),
            releases: Arc::clone(&releases),
            return_hr,
            retire_out: AtomicUsize::new(retire_out),
            tamper_vtbl,
            last_created: Arc::clone(&last_created),
            on_create,
        };
        (state, creates, drops, add_refs, releases, last_created)
    }

    fn make_standalone_obj() -> (*mut ComObj<TestObjState>, Arc<AtomicU32>, Arc<AtomicU32>) {
        let drops = Arc::new(AtomicU32::new(0));
        let releases = Arc::new(AtomicU32::new(0));
        let obj = ComObj::new(
            test_obj_vtable(),
            TestObjState {
                drops: Arc::clone(&drops),
                add_refs: Arc::new(AtomicU32::new(0)),
                releases: Arc::clone(&releases),
                retire_out: AtomicUsize::new(0),
                tamper_vtbl: 0,
            },
        );
        (obj, drops, releases)
    }

    #[test]
    fn null_disjoint_unaligned_and_cached_local_com_lifecycle() {
        std::thread::spawn(|| unsafe {
            let (state, creates, drops, add_refs, releases, _) = make_state(S_OK, 0, 0, None);
            let _reg = RegisteredFactory::register(CLSID_FACTORY_A, state);

            // ppvOut NULL -> E_INVALIDARG without touching inputs or COM.
            let mut flag = FALSE;
            let mut cached: *mut c_void = null_mut();
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_FACTORY_A,
                    &IID_TEST_OBJ,
                    &mut cached,
                    null_mut(),
                ),
                E_INVALIDARG
            );
            assert_eq!(flag, FALSE);
            assert!(cached.is_null());

            // Null pfCoInit / ppCached and overlapping outputs -> E_POINTER.
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    null_mut(),
                    &CLSID_FACTORY_A,
                    &IID_TEST_OBJ,
                    &mut cached,
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_FACTORY_A,
                    &IID_TEST_OBJ,
                    null_mut(),
                    &mut out,
                ),
                E_POINTER
            );
            let alias: *mut *mut c_void = &raw mut cached;
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_FACTORY_A,
                    &IID_TEST_OBJ,
                    alias,
                    alias,
                ),
                E_POINTER
            );
            let mut overlap_buf = [0u8; 32];
            let ob = overlap_buf.as_mut_ptr();
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    ob.add(3).cast(),
                    &CLSID_FACTORY_A,
                    &IID_TEST_OBJ,
                    ob.add(1).cast(),
                    &mut out,
                ),
                E_POINTER
            );

            // Cached object vptr overlapping ppvOut -> E_POINTER.
            let (obj_overlap, overlap_drops, _) = make_standalone_obj();
            let mut cached_overlap: *mut c_void = obj_overlap.cast();
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    null(),
                    null(),
                    &mut cached_overlap,
                    obj_overlap.cast(),
                ),
                E_POINTER
            );
            assert_eq!(test_obj_release(obj_overlap), 0);
            assert_eq!(overlap_drops.load(Ordering::Acquire), 1);

            // Unaligned disjoint outputs and unaligned GUID inputs succeed.
            let mut packed = [0u8; 96];
            let base = packed.as_mut_ptr();
            let p_flag = base.add(1).cast::<BOOL>();
            base.add(7)
                .cast::<[u8; 16]>()
                .write_unaligned(CLSID_FACTORY_A.to_bytes());
            base.add(25)
                .cast::<[u8; 16]>()
                .write_unaligned(IID_TEST_OBJ.to_bytes());
            let p_clsid = base.add(7).cast::<Guid>().cast_const();
            let p_iid = base.add(25).cast::<Guid>().cast_const();
            let p_cached = base.add(43).cast::<*mut c_void>();
            let p_out = base.add(53).cast::<*mut c_void>();

            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(p_flag, p_clsid, p_iid, p_cached, p_out),
                S_OK
            );
            assert_eq!(p_flag.read_unaligned(), TRUE);
            let created = p_cached.read_unaligned();
            assert!(!created.is_null());
            assert_eq!(p_out.read_unaligned(), created);
            assert_eq!(creates.load(Ordering::Acquire), 1);
            assert_eq!(add_refs.load(Ordering::Acquire), 1);
            assert_eq!(ComObj::ref_count(created.cast::<ComObj<TestObjState>>()), 2);

            // Second call reuses cache without invoking CoCreateInstance or reading GUIDs.
            let mut out2: *mut c_void = null_mut();
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(p_flag, null(), null(), p_cached, &mut out2),
                S_OK
            );
            assert_eq!(out2, created);
            assert_eq!(creates.load(Ordering::Acquire), 1);
            assert_eq!(add_refs.load(Ordering::Acquire), 2);
            assert_eq!(ComObj::ref_count(created.cast::<ComObj<TestObjState>>()), 3);

            assert_eq!(test_obj_release(out2.cast()), 2);
            assert_eq!(test_obj_release(created.cast()), 1);
            assert_eq!(test_obj_release(created.cast()), 0);
            assert_eq!(releases.load(Ordering::Acquire), 3);
            assert_eq!(drops.load(Ordering::Acquire), 1);
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn prior_cache_propagates_coinit_s_false_and_failures_clean_up_cache() {
        // 1. Prior cache propagates CoInitialize S_FALSE on an already-STA thread.
        std::thread::spawn(|| unsafe {
            assert_eq!(ole32::CoInitialize(null_mut()), S_OK);
            let (obj, drops, releases) = make_standalone_obj();
            let mut flag = FALSE;
            let mut cached: *mut c_void = obj.cast();
            let mut out: *mut c_void = null_mut();
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    null(),
                    null(),
                    &mut cached,
                    &mut out,
                ),
                S_FALSE
            );
            assert_eq!(flag, TRUE);
            assert_eq!(cached, obj.cast());
            assert_eq!(out, obj.cast());
            assert_eq!(ComObj::ref_count(obj), 2);
            assert_eq!(test_obj_release(out.cast()), 1);
            assert_eq!(test_obj_release(cached.cast()), 0);
            assert_eq!(releases.load(Ordering::Acquire), 2);
            assert_eq!(drops.load(Ordering::Acquire), 1);
            ole32::CoUninitialize();
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();

        // 2. CoInitialize failure (MTA -> RPC_E_CHANGED_MODE) releases non-null cache,
        //    clears *ppCached, keeps *pfCoInit == FALSE, and leaves *ppvOut unchanged.
        std::thread::spawn(|| unsafe {
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED),
                S_OK
            );
            let (obj, drops, releases) = make_standalone_obj();
            let sentinel = 0xdead_beefusize as *mut c_void;
            let mut flag = FALSE;
            let mut cached: *mut c_void = obj.cast();
            let mut out = sentinel;
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_UNREGISTERED,
                    &IID_IUnknown,
                    &mut cached,
                    &mut out,
                ),
                RPC_E_CHANGED_MODE
            );
            assert_eq!(flag, FALSE);
            assert!(cached.is_null());
            assert_eq!(out, sentinel);
            assert_eq!(releases.load(Ordering::Acquire), 1);
            assert_eq!(drops.load(Ordering::Acquire), 1);
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();

        // 3. CoCreateInstance returning non-S_OK (S_FALSE) with a non-null interface
        //    still fails, releases that interface, clears cache, sets flag=1, and leaves out unchanged.
        std::thread::spawn(|| unsafe {
            let (state, creates, drops, _, releases, _) = make_state(S_FALSE, 0, 0, None);
            let _reg = RegisteredFactory::register(CLSID_S_FALSE, state);
            let sentinel = 0x55aa_55aausize as *mut c_void;
            let mut flag = FALSE;
            let mut cached: *mut c_void = null_mut();
            let mut out = sentinel;
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_S_FALSE,
                    &IID_TEST_OBJ,
                    &mut cached,
                    &mut out,
                ),
                S_FALSE
            );
            assert_eq!(creates.load(Ordering::Acquire), 1);
            assert_eq!(flag, TRUE);
            assert!(cached.is_null());
            assert_eq!(out, sentinel);
            assert_eq!(releases.load(Ordering::Acquire), 1);
            assert_eq!(drops.load(Ordering::Acquire), 1);

            // Unregistered class with flag already TRUE fails cleanly without touching out.
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_UNREGISTERED,
                    &IID_IUnknown,
                    &mut cached,
                    &mut out,
                ),
                REGDB_E_CLASSNOTREG
            );
            assert!(cached.is_null());
            assert_eq!(out, sentinel);
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn rollback_on_retired_output_tampered_vtable_and_reentry() {
        // 1. Output retired inside AddRef rolls back both COM refs, CoInitialize, and all outputs.
        std::thread::spawn(|| unsafe {
            let out_heap = crate::heap::alloc(8, true).cast::<*mut c_void>();
            assert!(!out_heap.is_null());
            let (state, _, drops, add_refs, releases, _) =
                make_state(S_OK, out_heap as usize, 0, None);
            let _reg = RegisteredFactory::register(CLSID_RETIRE, state);

            let mut flag = FALSE;
            let mut cached: *mut c_void = null_mut();
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_RETIRE,
                    &IID_TEST_OBJ,
                    &mut cached,
                    out_heap,
                ),
                E_POINTER
            );
            assert_eq!(flag, FALSE);
            assert!(cached.is_null());
            assert_eq!(add_refs.load(Ordering::Acquire), 1);
            assert_eq!(releases.load(Ordering::Acquire), 2);
            assert_eq!(drops.load(Ordering::Acquire), 1);
            // STA CoInitialize was rolled back, so MTA initialization succeeds on this thread.
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED),
                S_OK
            );
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();

        // 2. Even with live outputs, a replaced vtable must not be
        // published or invoked during rollback.
        std::thread::spawn(|| unsafe {
            let mut out = null_mut();
            let before = TAMPERED_RELEASES.load(Ordering::Acquire);
            let (state, _, drops, _, _, last_created) =
                make_state(S_OK, 0, tampered_vtable() as usize, None);
            let _reg = RegisteredFactory::register(CLSID_TAMPER, state);

            let mut flag = FALSE;
            let mut cached: *mut c_void = null_mut();
            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_TAMPER,
                    &IID_TEST_OBJ,
                    &mut cached,
                    &mut out,
                ),
                E_POINTER
            );
            assert_eq!(flag, FALSE);
            assert!(cached.is_null());
            assert!(out.is_null());
            assert_eq!(TAMPERED_RELEASES.load(Ordering::Acquire), before);
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED),
                S_OK
            );
            ole32::CoUninitialize();

            let obj = last_created.load(Ordering::Acquire) as *mut ComObj<TestObjState>;
            assert!(!obj.is_null());
            (*obj).vtbl = test_obj_vtable();
            assert_eq!(test_obj_release(obj), 1);
            assert_eq!(test_obj_release(obj), 0);
            assert_eq!(drops.load(Ordering::Acquire), 1);
        })
        .join()
        .unwrap();

        // 3. Same-slot reentry during CoCreateInstance returns E_UNEXPECTED while
        //    disjoint nested activation succeeds cleanly.
        struct ReenterCtx {
            outer_flag: usize,
            outer_cache: usize,
            same_slot_hr: AtomicI32,
            disjoint_hr: AtomicI32,
        }
        thread_local! {
            static REENTER_CTX: RefCell<Option<Arc<ReenterCtx>>> = const { RefCell::new(None) };
        }
        unsafe fn reenter_hook() {
            let ctx = REENTER_CTX.with(|c| c.borrow().clone()).unwrap();
            let mut tmp_out: *mut c_void = null_mut();
            let same_hr = EnrollmentCOMObjectFactory_getInstance(
                ctx.outer_flag as *mut BOOL,
                &CLSID_FACTORY_B,
                &IID_TEST_OBJ,
                ctx.outer_cache as *mut *mut c_void,
                &mut tmp_out,
            );
            ctx.same_slot_hr.store(same_hr, Ordering::Release);
            assert!(tmp_out.is_null());

            let mut inner_flag = FALSE;
            let mut inner_cache: *mut c_void = null_mut();
            let mut inner_out: *mut c_void = null_mut();
            let nested_hr = EnrollmentCOMObjectFactory_getInstance(
                &mut inner_flag,
                &CLSID_FACTORY_B,
                &IID_TEST_OBJ,
                &mut inner_cache,
                &mut inner_out,
            );
            ctx.disjoint_hr.store(nested_hr, Ordering::Release);
            assert_eq!(inner_flag, TRUE);
            assert!(!inner_cache.is_null());
            assert_eq!(inner_out, inner_cache);
            assert_eq!(test_obj_release(inner_out.cast()), 1);
            assert_eq!(test_obj_release(inner_cache.cast()), 0);
            ole32::CoUninitialize();
        }

        std::thread::spawn(|| unsafe {
            let (state_b, creates_b, drops_b, _, _, _) = make_state(S_OK, 0, 0, None);
            let _reg_b = RegisteredFactory::register(CLSID_FACTORY_B, state_b);
            let (state_r, creates_r, drops_r, _, _, _) = make_state(S_OK, 0, 0, Some(reenter_hook));
            let _reg_r = RegisteredFactory::register(CLSID_REENTER, state_r);

            let mut flag = FALSE;
            let mut cached: *mut c_void = null_mut();
            let mut out: *mut c_void = null_mut();
            let ctx = Arc::new(ReenterCtx {
                outer_flag: (&raw mut flag) as usize,
                outer_cache: (&raw mut cached) as usize,
                same_slot_hr: AtomicI32::new(S_OK),
                disjoint_hr: AtomicI32::new(E_POINTER),
            });
            REENTER_CTX.with(|c| *c.borrow_mut() = Some(Arc::clone(&ctx)));

            assert_eq!(
                EnrollmentCOMObjectFactory_getInstance(
                    &mut flag,
                    &CLSID_REENTER,
                    &IID_TEST_OBJ,
                    &mut cached,
                    &mut out,
                ),
                S_OK
            );
            REENTER_CTX.with(|c| *c.borrow_mut() = None);

            assert_eq!(ctx.same_slot_hr.load(Ordering::Acquire), E_UNEXPECTED);
            assert_eq!(ctx.disjoint_hr.load(Ordering::Acquire), S_OK);
            assert_eq!(creates_r.load(Ordering::Acquire), 1);
            assert_eq!(creates_b.load(Ordering::Acquire), 1);
            assert_eq!(drops_b.load(Ordering::Acquire), 1);
            assert_eq!(flag, TRUE);
            assert!(!cached.is_null());
            assert_eq!(out, cached);
            assert_eq!(test_obj_release(out.cast()), 1);
            assert_eq!(test_obj_release(cached.cast()), 0);
            assert_eq!(drops_r.load(Ordering::Acquire), 1);
            ole32::CoUninitialize();
            assert_eq!(
                ole32::CoInitializeEx(null_mut(), COINIT_MULTITHREADED),
                S_OK
            );
            ole32::CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
