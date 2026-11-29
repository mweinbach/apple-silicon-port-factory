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
use std::sync::{Mutex, OnceLock};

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

struct AsyncActionState {
    status: i32,
    error_code: HRESULT,
    completed_set: bool,
    completed_handler: usize,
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
            let mut st = self.state.lock().unwrap();
            let h = st.completed_handler;
            st.completed_handler = 0;
            h
        };
        if handler != 0 {
            unsafe { com_call_release(handler as *mut c_void) };
        }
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
    if !handler.is_null() {
        com_call_add_ref(handler);
    }
    let immediate: Result<Option<(usize, i32)>, HRESULT> = {
        let mut st = (*obj).state.lock().unwrap();
        if st.status == ASYNC_STATUS_CLOSED {
            Err(E_ILLEGAL_METHOD_CALL)
        } else if st.completed_set {
            Err(E_ILLEGAL_DELEGATE_ASSIGNMENT)
        } else {
            st.completed_set = true;
            if handler.is_null() {
                Ok(None)
            } else if st.status != ASYNC_STATUS_STARTED {
                st.completed_invoked = true;
                Ok(Some((handler as usize, st.status)))
            } else {
                st.completed_handler = handler as usize;
                Ok(None)
            }
        }
    };
    match immediate {
        Err(hr) => {
            if !handler.is_null() {
                com_call_release(handler);
            }
            hr
        }
        Ok(Some((h_val, status))) => {
            let h_ptr = h_val as *mut c_void;
            let action_ptr = std::ptr::addr_of_mut!((*obj).vtbl_action) as *mut c_void;
            let _ = com_call_slot(h_ptr, 3, action_ptr as u64, status as u32 as u64, 0);
            com_call_release(h_ptr);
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
    let h_val = {
        let st = obj.state.lock().unwrap();
        if st.status == ASYNC_STATUS_CLOSED {
            return E_ILLEGAL_METHOD_CALL;
        }
        st.completed_handler
    };
    if h_val != 0 {
        let p = h_val as *mut c_void;
        com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
    }
    S_OK
}

unsafe extern "win64" fn act_get_results(this: *mut c_void) -> HRESULT {
    let obj = &*AsyncActionObj::from_slot(this, 0);
    let st = obj.state.lock().unwrap();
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
    let st = obj.state.lock().unwrap();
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
    let st = obj.state.lock().unwrap();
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
    let st = obj.state.lock().unwrap();
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.error_code);
    S_OK
}
unsafe extern "win64" fn info_cancel(this: *mut c_void) -> HRESULT {
    let obj = &*AsyncActionObj::from_slot(this, 1);
    let mut st = obj.state.lock().unwrap();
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
        let mut st = obj.state.lock().unwrap();
        st.status = ASYNC_STATUS_CLOSED;
        let h = st.completed_handler;
        st.completed_handler = 0;
        h
    };
    if old_handler != 0 {
        com_call_release(old_handler as *mut c_void);
    }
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
            completed_handler: 0,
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
                    let st = (*obj).state.lock().unwrap();
                    st.status == ASYNC_STATUS_CANCELED || st.status == ASYNC_STATUS_CLOSED
                };

                let hr = if already_canceled {
                    S_OK
                } else {
                    com_call_slot(h, 3, action_iface as u64, 0, 0)
                };
                com_call_release(h);

                let notify: Option<(usize, i32)> = {
                    let mut st = (*obj).state.lock().unwrap();
                    if st.status == ASYNC_STATUS_STARTED {
                        if hr < 0 {
                            st.status = ASYNC_STATUS_ERROR;
                            st.error_code = hr;
                        } else {
                            st.status = ASYNC_STATUS_COMPLETED;
                        }
                    }
                    if st.completed_handler != 0 && !st.completed_invoked {
                        st.completed_invoked = true;
                        let cb = st.completed_handler;
                        st.completed_handler = 0;
                        Some((cb, st.status))
                    } else {
                        None
                    }
                };

                if let Some((cb_val, final_status)) = notify {
                    let cb_ptr = cb_val as *mut c_void;
                    let _ =
                        com_call_slot(cb_ptr, 3, action_iface as u64, final_status as u32 as u64, 0);
                    com_call_release(cb_ptr);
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
    use std::sync::Arc;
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
