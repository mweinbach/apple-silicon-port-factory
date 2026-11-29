// Ported from Wine 11.23 dlls/threadpoolwinrt/ (LGPL-2.1-or-later)
//! threadpoolwinrt.dll: WinRT `Windows.System.Threading.ThreadPool`
//! (`IThreadPoolStatics`: `RunAsync`, `RunWithPriorityAsync`, `RunWithPriorityAndOptionsAsync`)
//! returning real `IAsyncAction` + `IAsyncInfo` objects executed on OS worker threads via
//! `crate::thread::spawn`.

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    register_vtable_once, write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_ILLEGAL_METHOD_CALL: HRESULT = 0x8000_000Eu32 as i32;
const E_ILLEGAL_DELEGATE_ASSIGNMENT: HRESULT = 0x8000_0018u32 as i32;

const RC_THREAD_POOL: &str = "Windows.System.Threading.ThreadPool";

// Exact WinRT IIDs from Wine 11.23 IDLs
const IID_IAsyncInfo: Guid = guid("00000036-0000-0000-c000-000000000046");
pub(crate) const IID_IAsyncAction: Guid = guid("5a648006-843a-4da9-865b-9d26e5dfad7b");
pub(crate) const IID_IThreadPoolStatics: Guid = guid("b6bf67dd-84bd-44f8-ac1c-93ebcb9dba91");

const ASYNC_STATUS_STARTED: i32 = 0;
const ASYNC_STATUS_COMPLETED: i32 = 1;
const ASYNC_STATUS_CANCELED: i32 = 2;
const ASYNC_STATUS_ERROR: i32 = 3;
const ASYNC_STATUS_CLOSED: i32 = 4;

static NEXT_ASYNC_ID: AtomicU32 = AtomicU32::new(1);

unsafe fn write_iids(out_count: *mut u32, out_iids: *mut *mut Guid, list: &[Guid]) -> HRESULT {
    if out_count.is_null() || out_iids.is_null() {
        return E_INVALIDARG;
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let buf = if bytes == 0 {
        std::ptr::null_mut()
    } else {
        let p = CoTaskMemAlloc(bytes);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p as *mut u8, bytes);
        p as *mut Guid
    };
    std::ptr::write_unaligned(out_count, list.len() as u32);
    std::ptr::write_unaligned(out_iids, buf);
    S_OK
}

unsafe fn write_hstring(out: *mut usize, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(text) {
        Ok(hs) => {
            std::ptr::write_unaligned(out, hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

// ============================================================================
// AsyncAction (IAsyncAction + IAsyncInfo)
// ============================================================================

/// Reference-counted ownership guard for a single COM reference held inside `AsyncActionState`.
///
/// Cloning `Arc<RetainedCom>` under the state mutex keeps the COM object alive across
/// concurrent `get_Completed`, worker completion, and `IAsyncInfo::Close` without calling
/// `AddRef`/`Release` while holding the mutex. `IUnknown::Release` only runs when the last
/// `Arc` drops (always outside any mutex).
struct RetainedCom(usize);

impl RetainedCom {
    unsafe fn retain(ptr: *mut c_void) -> Arc<Self> {
        com_call_add_ref(ptr);
        Arc::new(Self(ptr as usize))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

struct AsyncActionState {
    status: i32,
    error_code: HRESULT,
    completed_set: bool,
    completed_handler: Option<Arc<RetainedCom>>,
    completed_invoked: bool,
}

#[repr(C)]
struct AsyncActionObj {
    vtbl_action: *const usize,
    vtbl_info: *const usize,
    refcount: AtomicU32,
    id: u32,
    state: Mutex<AsyncActionState>,
}

static ACTION_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

impl Drop for AsyncActionObj {
    fn drop(&mut self) {
        let handler = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.completed_handler.take()
        };
        drop(handler);
    }
}

impl AsyncActionObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        (*this).refcount.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refcount.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IAsyncAction
        {
            std::ptr::addr_of_mut!((*this).vtbl_action) as *mut c_void
        } else if iid == IID_IAsyncInfo {
            std::ptr::addr_of_mut!((*this).vtbl_info) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        Self::add_ref_impl(this);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn act_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AsyncActionObj::qi_impl(AsyncActionObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn act_ar(this: *mut c_void) -> u32 {
    AsyncActionObj::add_ref_impl(AsyncActionObj::from_slot(this, 0))
}
unsafe extern "win64" fn act_rel(this: *mut c_void) -> u32 {
    AsyncActionObj::release_impl(AsyncActionObj::from_slot(this, 0))
}
unsafe extern "win64" fn act_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IAsyncAction, IID_IAsyncInfo])
}
unsafe extern "win64" fn act_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "Windows.Foundation.IAsyncAction")
}
unsafe extern "win64" fn act_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn act_put_completed(this: *mut c_void, handler: *mut c_void) -> HRESULT {
    let obj = AsyncActionObj::from_slot(this, 0);
    let retained = if handler.is_null() {
        None
    } else {
        Some(RetainedCom::retain(handler))
    };
    let outcome: Result<Option<(Arc<RetainedCom>, i32)>, (HRESULT, Option<Arc<RetainedCom>>)> = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.status == ASYNC_STATUS_CLOSED {
            Err((E_ILLEGAL_METHOD_CALL, retained))
        } else if st.completed_set {
            Err((E_ILLEGAL_DELEGATE_ASSIGNMENT, retained))
        } else {
            st.completed_set = true;
            match retained {
                None => Ok(None),
                Some(h) => {
                    let immediate = if st.status != ASYNC_STATUS_STARTED {
                        st.completed_invoked = true;
                        Some((Arc::clone(&h), st.status))
                    } else {
                        None
                    };
                    // Retain handler until Close() or Drop so get_Completed() works after completion.
                    st.completed_handler = Some(h);
                    Ok(immediate)
                }
            }
        }
    };
    match outcome {
        Err((hr, unused)) => {
            drop(unused);
            hr
        }
        Ok(Some((h, status))) => {
            let action_ptr = std::ptr::addr_of_mut!((*obj).vtbl_action) as *mut c_void;
            let _ = com_call_slot(h.as_ptr(), 3, action_ptr as u64, status as u32 as u64, 0);
            drop(h);
            S_OK
        }
        Ok(None) => S_OK,
    }
}

unsafe extern "win64" fn act_get_completed(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let obj = &*AsyncActionObj::from_slot(this, 0);
    let guard: Option<Arc<RetainedCom>> = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.status == ASYNC_STATUS_CLOSED {
            return E_ILLEGAL_METHOD_CALL;
        }
        st.completed_handler.as_ref().map(Arc::clone)
    };
    if let Some(h) = guard {
        let p = h.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
        drop(h);
    }
    S_OK
}

unsafe extern "win64" fn act_get_results(this: *mut c_void) -> HRESULT {
    let obj = &*AsyncActionObj::from_slot(this, 0);
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    match st.status {
        ASYNC_STATUS_COMPLETED => S_OK,
        ASYNC_STATUS_ERROR => st.error_code,
        ASYNC_STATUS_CANCELED => 0x8007_04C7u32 as i32,
        _ => E_ILLEGAL_METHOD_CALL,
    }
}

unsafe extern "win64" fn info_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AsyncActionObj::qi_impl(AsyncActionObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn info_ar(this: *mut c_void) -> u32 {
    AsyncActionObj::add_ref_impl(AsyncActionObj::from_slot(this, 1))
}
unsafe extern "win64" fn info_rel(this: *mut c_void) -> u32 {
    AsyncActionObj::release_impl(AsyncActionObj::from_slot(this, 1))
}
unsafe extern "win64" fn info_get_id(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*AsyncActionObj::from_slot(this, 1);
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, obj.id);
    S_OK
}
unsafe extern "win64" fn info_get_status(this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*AsyncActionObj::from_slot(this, 1);
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.status);
    S_OK
}
unsafe extern "win64" fn info_get_error_code(this: *mut c_void, out: *mut HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*AsyncActionObj::from_slot(this, 1);
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.error_code);
    S_OK
}
unsafe extern "win64" fn info_cancel(this: *mut c_void) -> HRESULT {
    let obj = &*AsyncActionObj::from_slot(this, 1);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    if st.status == ASYNC_STATUS_STARTED {
        st.status = ASYNC_STATUS_CANCELED;
    }
    S_OK
}
unsafe extern "win64" fn info_close(this: *mut c_void) -> HRESULT {
    let obj = &*AsyncActionObj::from_slot(this, 1);
    let old_handler = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.status = ASYNC_STATUS_CLOSED;
        st.completed_handler.take()
    };
    drop(old_handler);
    S_OK
}

unsafe fn spawn_async_action(work_handler: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if work_handler.is_null() {
        return E_INVALIDARG;
    }

    let v_act = register_vtable_once(&ACTION_VTBL, || {
        [
            act_qi as *const () as usize,
            act_ar as *const () as usize,
            act_rel as *const () as usize,
            act_iids as *const () as usize,
            act_name as *const () as usize,
            act_trust as *const () as usize,
            act_put_completed as *const () as usize,
            act_get_completed as *const () as usize,
            act_get_results as *const () as usize,
        ]
    });
    let v_info = register_vtable_once(&INFO_VTBL, || {
        [
            info_qi as *const () as usize,
            info_ar as *const () as usize,
            info_rel as *const () as usize,
            act_iids as *const () as usize,
            act_name as *const () as usize,
            act_trust as *const () as usize,
            info_get_id as *const () as usize,
            info_get_status as *const () as usize,
            info_get_error_code as *const () as usize,
            info_cancel as *const () as usize,
            info_close as *const () as usize,
        ]
    });

    // Refcount starts at 2: one for caller, one for background worker thread
    let raw = Box::into_raw(Box::new(AsyncActionObj {
        vtbl_action: v_act,
        vtbl_info: v_info,
        refcount: AtomicU32::new(2),
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        state: Mutex::new(AsyncActionState {
            status: ASYNC_STATUS_STARTED,
            error_code: S_OK,
            completed_set: false,
            completed_handler: None,
            completed_invoked: false,
        }),
    }));

    com_call_add_ref(work_handler);
    let action_addr = raw as usize;
    let handler_addr = work_handler as usize;

    let res = crate::thread::spawn(
        Box::new(move || -> u32 {
            unsafe {
                let obj = action_addr as *mut AsyncActionObj;
                let action_iface = std::ptr::addr_of_mut!((*obj).vtbl_action) as *mut c_void;
                let h = handler_addr as *mut c_void;

                let already_canceled = {
                    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
                    st.status == ASYNC_STATUS_CANCELED || st.status == ASYNC_STATUS_CLOSED
                };

                let hr = if already_canceled {
                    S_OK
                } else {
                    com_call_slot(h, 3, action_iface as u64, 0, 0)
                };
                com_call_release(h);

                let notify: Option<(Arc<RetainedCom>, i32)> = {
                    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.status == ASYNC_STATUS_STARTED {
                        if hr < 0 {
                            st.status = ASYNC_STATUS_ERROR;
                            st.error_code = hr;
                        } else {
                            st.status = ASYNC_STATUS_COMPLETED;
                        }
                    }
                    if !st.completed_invoked {
                        if let Some(cb) = st.completed_handler.as_ref().map(Arc::clone) {
                            st.completed_invoked = true;
                            // Retain completed_handler in state for get_Completed() after completion.
                            Some((cb, st.status))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };

                if let Some((cb, final_status)) = notify {
                    let _ = com_call_slot(
                        cb.as_ptr(),
                        3,
                        action_iface as u64,
                        final_status as u32 as u64,
                        0,
                    );
                    drop(cb);
                }

                AsyncActionObj::release_impl(obj);
            }
            0
        }),
        0,
        false,
        false,
    );

    match res {
        Ok(_thread_obj) => {
            std::ptr::write_unaligned(out, raw as *mut c_void);
            S_OK
        }
        Err(_) => {
            com_call_release(work_handler);
            AsyncActionObj::release_impl(raw);
            AsyncActionObj::release_impl(raw);
            E_OUTOFMEMORY
        }
    }
}

// ============================================================================
// ThreadPool Activation Factory (IActivationFactory + IThreadPoolStatics)
// ============================================================================

#[repr(C)]
struct ThreadPoolFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
}

static TPF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static TPF_STAT_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static TPF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl ThreadPoolFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_IThreadPoolStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn tpf_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ThreadPoolFactoryObj::qi_impl(ThreadPoolFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn tpf_fac_ar(this: *mut c_void) -> u32 {
    (*ThreadPoolFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn tpf_fac_rel(this: *mut c_void) -> u32 {
    (*ThreadPoolFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn tpf_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ThreadPoolFactoryObj::qi_impl(ThreadPoolFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn tpf_stat_ar(this: *mut c_void) -> u32 {
    (*ThreadPoolFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn tpf_stat_rel(this: *mut c_void) -> u32 {
    (*ThreadPoolFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn tpf_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IThreadPoolStatics])
}
unsafe extern "win64" fn tpf_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_THREAD_POOL)
}
unsafe extern "win64" fn tpf_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn tpf_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn tp_run_async(
    _this: *mut c_void,
    handler: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    spawn_async_action(handler, out)
}
unsafe extern "win64" fn tp_run_with_priority_async(
    _this: *mut c_void,
    handler: *mut c_void,
    _priority: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    spawn_async_action(handler, out)
}
unsafe extern "win64" fn tp_run_with_priority_and_options_async(
    _this: *mut c_void,
    handler: *mut c_void,
    _priority: i32,
    _options: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    spawn_async_action(handler, out)
}

fn threadpool_factory() -> *mut c_void {
    *TPF_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&TPF_FAC_VTBL, || {
            [
                tpf_fac_qi as *const () as usize,
                tpf_fac_ar as *const () as usize,
                tpf_fac_rel as *const () as usize,
                tpf_iids as *const () as usize,
                tpf_name as *const () as usize,
                tpf_trust as *const () as usize,
                tpf_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&TPF_STAT_VTBL, || {
            [
                tpf_stat_qi as *const () as usize,
                tpf_stat_ar as *const () as usize,
                tpf_stat_rel as *const () as usize,
                tpf_iids as *const () as usize,
                tpf_name as *const () as usize,
                tpf_trust as *const () as usize,
                tp_run_async as *const () as usize,
                tp_run_with_priority_async as *const () as usize,
                tp_run_with_priority_and_options_async as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(ThreadPoolFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    if class_name == RC_THREAD_POOL {
        Some(com_call_qi(threadpool_factory(), riid, ppv))
    } else {
        None
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 threadpoolwinrt.spec)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
    use crate::misc::combase::WindowsDeleteString;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    struct TestWorkHandler {
        ran: Arc<AtomicBool>,
    }
    static TEST_WH_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn wh_qi(
        this: *mut ComObj<TestWorkHandler>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IAgileObject])
    }
    unsafe extern "win64" fn wh_invoke(
        this: *mut ComObj<TestWorkHandler>,
        _op: *mut c_void,
    ) -> HRESULT {
        ComObj::inner(this).ran.store(true, Ordering::SeqCst);
        S_OK
    }

    struct TestCompletedHandler {
        completed_status: Arc<AtomicU32>,
    }
    static TEST_CH_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn ch_qi(
        this: *mut ComObj<TestCompletedHandler>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IAgileObject])
    }
    unsafe extern "win64" fn ch_invoke(
        this: *mut ComObj<TestCompletedHandler>,
        _op: *mut c_void,
        status: i32,
    ) -> HRESULT {
        ComObj::inner(this).completed_status.store(status as u32, Ordering::SeqCst);
        S_OK
    }

    #[test]
    fn threadpool_run_async_executes_and_completes() {
        unsafe {
            let cls = rust_to_hstring(RC_THREAD_POOL).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IThreadPoolStatics, &mut statics), S_OK);

            let ran = Arc::new(AtomicBool::new(false));
            let wh_vtbl = register_vtable_once(&TEST_WH_VTBL, || {
                [
                    wh_qi as *const () as usize,
                    com_add_ref::<TestWorkHandler> as *const () as usize,
                    com_release::<TestWorkHandler> as *const () as usize,
                    wh_invoke as *const () as usize,
                ]
            });
            let wh = ComObj::new(wh_vtbl, TestWorkHandler { ran: Arc::clone(&ran) }) as *mut c_void;

            let mut action: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(statics, 6, wh as u64, &mut action as *mut _ as u64, 0),
                S_OK
            );
            assert!(!action.is_null());

            let completed_status = Arc::new(AtomicU32::new(99));
            let ch_vtbl = register_vtable_once(&TEST_CH_VTBL, || {
                [
                    ch_qi as *const () as usize,
                    com_add_ref::<TestCompletedHandler> as *const () as usize,
                    com_release::<TestCompletedHandler> as *const () as usize,
                    ch_invoke as *const () as usize,
                ]
            });
            let ch = ComObj::new(
                ch_vtbl,
                TestCompletedHandler { completed_status: Arc::clone(&completed_status) },
            ) as *mut c_void;

            assert_eq!(com_call_slot(action, 6, ch as u64, 0, 0), S_OK);

            let deadline = Instant::now() + Duration::from_secs(5);
            while completed_status.load(Ordering::SeqCst) == 99 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(ran.load(Ordering::SeqCst), "work item handler did not run");
            assert_eq!(completed_status.load(Ordering::SeqCst), ASYNC_STATUS_COMPLETED as u32);

            assert_eq!(com_call_slot(action, 8, 0, 0, 0), S_OK);

            let mut info = std::ptr::null_mut();
            assert_eq!(com_call_qi(action, &IID_IAsyncInfo, &mut info), S_OK);
            let mut status = 99i32;
            assert_eq!(com_call_slot(info, 7, &mut status as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(status, ASYNC_STATUS_COMPLETED);

            com_call_release(info);
            com_call_release(ch);
            com_call_release(wh);
            com_call_release(action);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn get_completed_retained_after_completion_and_safe_under_concurrent_close() {
        struct TrackedCompleted {
            status: Arc<AtomicU32>,
            drops: Arc<AtomicU32>,
        }
        impl Drop for TrackedCompleted {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
            }
        }
        static TRACKED_CH_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        unsafe extern "win64" fn tch_qi(
            this: *mut ComObj<TrackedCompleted>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[IID_IAgileObject])
        }
        unsafe extern "win64" fn tch_invoke(
            this: *mut ComObj<TrackedCompleted>,
            _op: *mut c_void,
            st: i32,
        ) -> HRESULT {
            ComObj::inner(this).status.store(st as u32, Ordering::SeqCst);
            S_OK
        }

        let ch_vtbl = register_vtable_once(&TRACKED_CH_VTBL, || {
            [
                tch_qi as *const () as usize,
                com_add_ref::<TrackedCompleted> as *const () as usize,
                com_release::<TrackedCompleted> as *const () as usize,
                tch_invoke as *const () as usize,
            ]
        });
        let wh_vtbl = register_vtable_once(&TEST_WH_VTBL, || {
            [
                wh_qi as *const () as usize,
                com_add_ref::<TestWorkHandler> as *const () as usize,
                com_release::<TestWorkHandler> as *const () as usize,
                wh_invoke as *const () as usize,
            ]
        });

        unsafe {
            // 1. get_Completed continues to return handler AFTER worker finishes, until Close().
            let ran = Arc::new(AtomicBool::new(false));
            let wh = ComObj::new(wh_vtbl, TestWorkHandler { ran: Arc::clone(&ran) }) as *mut c_void;
            let mut action: *mut c_void = std::ptr::null_mut();
            assert_eq!(spawn_async_action(wh, &mut action), S_OK);
            com_call_release(wh);

            let status = Arc::new(AtomicU32::new(99));
            let drops = Arc::new(AtomicU32::new(0));
            let ch = ComObj::new(
                ch_vtbl,
                TrackedCompleted { status: Arc::clone(&status), drops: Arc::clone(&drops) },
            ) as *mut c_void;
            assert_eq!(com_call_slot(action, 6, ch as u64, 0, 0), S_OK);
            // Release caller's ref so AsyncActionObj holds the sole retained ref.
            com_call_release(ch);

            let deadline = Instant::now() + Duration::from_secs(5);
            while status.load(Ordering::SeqCst) == 99 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(status.load(Ordering::SeqCst), ASYNC_STATUS_COMPLETED as u32);
            assert_eq!(drops.load(Ordering::SeqCst), 0, "handler must remain retained after completion");

            // get_Completed after completion returns the same handler pointer (AddRef'd).
            let mut got: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(action, 7, &mut got as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(got, ch);
            com_call_release(got);
            assert_eq!(drops.load(Ordering::SeqCst), 0);

            // IAsyncInfo::Close releases the retained handler and makes get_Completed fail.
            let mut info: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(action, &IID_IAsyncInfo, &mut info), S_OK);
            assert_eq!(com_call_slot(info, 10, 0, 0, 0), S_OK); // Close
            let drop_deadline = Instant::now() + Duration::from_secs(2);
            while drops.load(Ordering::SeqCst) < 1 && Instant::now() < drop_deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(drops.load(Ordering::SeqCst), 1, "Close must release completed handler");

            let mut after_close: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(action, 7, &mut after_close as *mut _ as u64, 0, 0),
                E_ILLEGAL_METHOD_CALL
            );
            assert!(after_close.is_null());

            com_call_release(info);
            com_call_release(action);

            // 1b. put_Completed called AFTER action already completed still retains handler for get_Completed.
            let ran2 = Arc::new(AtomicBool::new(false));
            let wh2 = ComObj::new(wh_vtbl, TestWorkHandler { ran: Arc::clone(&ran2) }) as *mut c_void;
            let mut action2: *mut c_void = std::ptr::null_mut();
            assert_eq!(spawn_async_action(wh2, &mut action2), S_OK);
            com_call_release(wh2);
            let mut info2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(action2, &IID_IAsyncInfo, &mut info2), S_OK);
            let done_deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let mut cur_st = ASYNC_STATUS_STARTED;
                assert_eq!(com_call_slot(info2, 7, &mut cur_st as *mut _ as u64, 0, 0), S_OK);
                if cur_st == ASYNC_STATUS_COMPLETED || Instant::now() >= done_deadline {
                    assert_eq!(cur_st, ASYNC_STATUS_COMPLETED);
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let st2 = Arc::new(AtomicU32::new(99));
            let drops2 = Arc::new(AtomicU32::new(0));
            let ch2 = ComObj::new(
                ch_vtbl,
                TrackedCompleted { status: Arc::clone(&st2), drops: Arc::clone(&drops2) },
            ) as *mut c_void;
            assert_eq!(com_call_slot(action2, 6, ch2 as u64, 0, 0), S_OK);
            com_call_release(ch2);
            assert_eq!(st2.load(Ordering::SeqCst), ASYNC_STATUS_COMPLETED as u32);
            let mut got2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(action2, 7, &mut got2 as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(got2, ch2);
            com_call_release(got2);
            com_call_release(info2);
            com_call_release(action2);
            let drop2_deadline = Instant::now() + Duration::from_secs(2);
            while drops2.load(Ordering::SeqCst) < 1 && Instant::now() < drop2_deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(drops2.load(Ordering::SeqCst), 1);

            // 2. Concurrent get_Completed vs worker completion + Close stress test (zero UAF / leaks).
            const ITERS: u32 = 32;
            let stress_drops = Arc::new(AtomicU32::new(0));
            for _ in 0..ITERS {
                let r = Arc::new(AtomicBool::new(false));
                let w = ComObj::new(wh_vtbl, TestWorkHandler { ran: r }) as *mut c_void;
                let mut act: *mut c_void = std::ptr::null_mut();
                assert_eq!(spawn_async_action(w, &mut act), S_OK);
                com_call_release(w);

                let st = Arc::new(AtomicU32::new(99));
                let c = ComObj::new(
                    ch_vtbl,
                    TrackedCompleted { status: st, drops: Arc::clone(&stress_drops) },
                ) as *mut c_void;
                assert_eq!(com_call_slot(act, 6, c as u64, 0, 0), S_OK);
                com_call_release(c);

                let mut inf: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_qi(act, &IID_IAsyncInfo, &mut inf), S_OK);

                com_call_add_ref(act);
                let act_addr = act as usize;
                let reader = std::thread::spawn(move || {
                    let a = act_addr as *mut c_void;
                    for _ in 0..64 {
                        let mut p: *mut c_void = std::ptr::null_mut();
                        let hr = com_call_slot(a, 7, &mut p as *mut _ as u64, 0, 0);
                        if hr == S_OK && !p.is_null() {
                            com_call_release(p);
                        }
                    }
                    com_call_release(a);
                });

                let inf_addr = inf as usize;
                let closer = std::thread::spawn(move || {
                    let i = inf_addr as *mut c_void;
                    let _ = com_call_slot(i, 10, 0, 0, 0); // Close
                    com_call_release(i);
                });

                reader.join().unwrap();
                closer.join().unwrap();
                com_call_release(act);
            }

            let wait_deadline = Instant::now() + Duration::from_secs(5);
            while stress_drops.load(Ordering::SeqCst) < ITERS && Instant::now() < wait_deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(stress_drops.load(Ordering::SeqCst), ITERS);
        }
    }

    #[test]
    fn exports_present_in_threadpoolwinrt_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "threadpoolwinrt.dll")
            .expect("threadpoolwinrt.dll missing");
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
