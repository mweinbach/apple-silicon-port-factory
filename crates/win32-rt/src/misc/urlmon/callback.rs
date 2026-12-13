// Wine 12.0-rc2 dlls/urlmon/bindctx.c, adapted for unaligned Win64
// outputs, guest callbacks and re-entrant COM ownership.
// Copyright 2007 Jacek Caban for CodeWeavers.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::binding::invoke;
use super::*;
use std::ptr::{addr_of_mut, null_mut, write_unaligned};

const IID_IBindStatusCallback: Guid = guid("79eac9c1-baf9-11ce-8c82-00aa004ba90b");
const IID_IBindStatusCallbackEx: Guid = guid("aaa74ef9-8ee7-4659-88d9-f8c504da73cc");
const IID_IBindStatusCallbackHolder: Guid = guid("79eac9cc-baf9-11ce-8c82-00aa004ba90b");
pub(super) const IID_IServiceProvider: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
pub(super) const IID_IInternetBindInfo: Guid = guid("79eac9e1-baf9-11ce-8c82-00aa004ba90b");
const HOLDER_NAME: &str = "_BSCB_Holder_";

struct Target {
    callback: OwnedComPtr,
    services: Option<OwnedComPtr>,
}

impl Target {
    unsafe fn new(ptr: *mut c_void) -> Arc<Self> {
        Arc::new(Self {
            callback: OwnedComPtr::retain(ptr),
            services: OwnedComPtr::query(ptr, &IID_IServiceProvider).ok(),
        })
    }
}

#[repr(C)]
struct Interfaces {
    services: *const usize,
    info: *const usize,
    // Snapshot the callback and provider as one unit. Both may be replaced
    // by a nested registration while the previous target is running.
    target: Mutex<Arc<Target>>,
}

type Holder = ComObj<Interfaces>;

unsafe fn target(this: *mut Holder) -> Arc<Target> {
    Holder::inner(this).target.lock().unwrap().clone()
}

unsafe extern "win64" fn query_interface(
    this: *mut Holder,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(id) = read_guid(iid) else {
        return E_POINTER;
    };
    let ptr = if id == IID_IServiceProvider {
        addr_of_mut!((*this).inner.services).cast()
    } else if id == IID_IInternetBindInfo {
        addr_of_mut!((*this).inner.info).cast()
    } else if [
        IID_IUnknown,
        IID_IBindStatusCallback,
        IID_IBindStatusCallbackEx,
        IID_IBindStatusCallbackHolder,
    ]
    .contains(&id)
    {
        this.cast()
    } else {
        return E_NOINTERFACE;
    };
    Holder::add_ref(this);
    write_unaligned(out, ptr);
    S_OK
}

unsafe extern "win64" fn start(this: *mut Holder, _reserved: u32, binding: *mut c_void) -> HRESULT {
    invoke(target(this).callback.0, 3, &[0xff, binding as u64])
}

unsafe extern "win64" fn priority(this: *mut Holder, value: *mut i32) -> HRESULT {
    invoke(target(this).callback.0, 4, &[value as u64])
}

unsafe extern "win64" fn low_resource(this: *mut Holder, reserved: u32) -> HRESULT {
    invoke(target(this).callback.0, 5, &[reserved as u64])
}

unsafe extern "win64" fn progress(
    this: *mut Holder,
    current: u32,
    total: u32,
    status: u32,
    text: LPCWSTR,
) -> HRESULT {
    invoke(
        target(this).callback.0,
        6,
        &[current as u64, total as u64, status as u64, text as u64],
    )
}

unsafe extern "win64" fn stop(this: *mut Holder, result: HRESULT, message: LPCWSTR) -> HRESULT {
    invoke(
        target(this).callback.0,
        7,
        &[result as u32 as u64, message as u64],
    )
}

unsafe extern "win64" fn info_ex(
    this: *mut Holder,
    flags: *mut u32,
    info: *mut c_void,
    flags2: *mut u32,
    reserved: *mut u32,
) -> HRESULT {
    let snapshot = target(this);
    if let Ok(extended) = OwnedComPtr::query(snapshot.callback.0, &IID_IBindStatusCallbackEx) {
        invoke(
            extended.0,
            11,
            &[flags as u64, info as u64, flags2 as u64, reserved as u64],
        )
    } else {
        invoke(snapshot.callback.0, 8, &[flags as u64, info as u64])
    }
}

unsafe extern "win64" fn info(this: *mut Holder, flags: *mut u32, info: *mut c_void) -> HRESULT {
    let mut extra = 0;
    let mut reserved = 0;
    info_ex(this, flags, info, &mut extra, &mut reserved)
}

unsafe extern "win64" fn data(
    this: *mut Holder,
    flags: u32,
    size: u32,
    format: *mut u8,
    medium: *mut u8,
) -> HRESULT {
    invoke(
        target(this).callback.0,
        9,
        &[flags as u64, size as u64, format as u64, medium as u64],
    )
}

unsafe extern "win64" fn object(this: *mut Holder, iid: *const Guid, obj: *mut c_void) -> HRESULT {
    invoke(target(this).callback.0, 10, &[iid as u64, obj as u64])
}

fn holder_vtbl() -> *const usize {
    static VTABLE: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query_interface as *const () as usize,
            com_add_ref::<Interfaces> as *const () as usize,
            com_release::<Interfaces> as *const () as usize,
            start as *const () as usize,
            priority as *const () as usize,
            low_resource as *const () as usize,
            progress as *const () as usize,
            stop as *const () as usize,
            info as *const () as usize,
            data as *const () as usize,
            object as *const () as usize,
            info_ex as *const () as usize,
        ]
    })
}

const SERVICE_OFFSET: usize = std::mem::offset_of!(Holder, inner.services);
const INFO_OFFSET: usize = std::mem::offset_of!(Holder, inner.info);

unsafe fn owner<const OFFSET: usize>(ptr: *mut c_void) -> *mut Holder {
    ptr.cast::<u8>().sub(OFFSET).cast()
}

unsafe extern "win64" fn secondary_qi<const OFFSET: usize>(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    query_interface(owner::<OFFSET>(this), iid, out)
}

unsafe extern "win64" fn add_ref<const OFFSET: usize>(this: *mut c_void) -> u32 {
    Holder::add_ref(owner::<OFFSET>(this))
}

unsafe extern "win64" fn release<const OFFSET: usize>(this: *mut c_void) -> u32 {
    Holder::release(owner::<OFFSET>(this))
}

unsafe extern "win64" fn query_service(
    this: *mut c_void,
    service: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || service.is_null() || iid.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let snapshot = target(owner::<SERVICE_OFFSET>(this));
    if com_call_qi(snapshot.callback.0, iid, out) >= 0 {
        return S_OK;
    }
    if let Some(provider) = &snapshot.services {
        if invoke(provider.0, 3, &[service as u64, iid as u64, out as u64]) >= 0 {
            return S_OK;
        }
    }
    write_null_out(out);
    E_NOINTERFACE
}

fn service_vtbl() -> *const usize {
    static VTABLE: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            secondary_qi::<SERVICE_OFFSET> as *const () as usize,
            add_ref::<SERVICE_OFFSET> as *const () as usize,
            release::<SERVICE_OFFSET> as *const () as usize,
            query_service as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn get_bind_info(
    this: *mut c_void,
    flags: *mut u32,
    info: *mut c_void,
) -> HRESULT {
    let snapshot = target(owner::<INFO_OFFSET>(this));
    let Ok(source) = OwnedComPtr::query(snapshot.callback.0, &IID_IInternetBindInfo) else {
        log::warn!("URLMON bind callback does not expose IInternetBindInfo::GetBindInfo");
        return E_NOTIMPL;
    };
    invoke(source.0, 3, &[flags as u64, info as u64])
}

unsafe extern "win64" fn get_bind_string(
    this: *mut c_void,
    kind: u32,
    values: *mut LPWSTR,
    count: u32,
    fetched: *mut u32,
) -> HRESULT {
    let snapshot = target(owner::<INFO_OFFSET>(this));
    let source = match OwnedComPtr::query(snapshot.callback.0, &IID_IInternetBindInfo) {
        Ok(source) => source,
        Err(hr) => return hr,
    };
    invoke(
        source.0,
        4,
        &[kind as u64, values as u64, count as u64, fetched as u64],
    )
}

fn bind_info_vtbl() -> *const usize {
    static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            secondary_qi::<INFO_OFFSET> as *const () as usize,
            add_ref::<INFO_OFFSET> as *const () as usize,
            release::<INFO_OFFSET> as *const () as usize,
            get_bind_info as *const () as usize,
            get_bind_string as *const () as usize,
        ]
    })
}

pub(super) unsafe fn registered(ctx: *mut c_void) -> Option<OwnedComPtr> {
    let mut raw = null_mut::<c_void>();
    let key = strings::to_wide_z(HOLDER_NAME);
    if invoke(ctx, 10, &[key.as_ptr() as u64, addr_of_mut!(raw) as u64]) < 0 || raw.is_null() {
        return None;
    }
    let unk = OwnedComPtr(raw);
    OwnedComPtr::query(unk.0, &IID_IBindStatusCallback).ok()
}

unsafe fn native_holder(ptr: &OwnedComPtr) -> Option<&Interfaces> {
    if !ptr.0.cast::<Holder>().is_aligned() {
        return None;
    }
    Holder::from_iface(ptr.0, holder_vtbl()).map(|obj| &obj.inner)
}

pub unsafe extern "win64" fn RegisterBindStatusCallback(
    ctx: *mut c_void,
    callback: *mut c_void,
    previous: *mut *mut c_void,
    _reserved: u32,
) -> HRESULT {
    if ctx.is_null() || callback.is_null() {
        return E_INVALIDARG;
    }
    let current = registered(ctx);
    if let Some(holder) = current.as_ref().and_then(|p| native_holder(p)) {
        if current.as_ref().is_some_and(|p| p.0 == callback) {
            return E_INVALIDARG;
        }
        let replacement = Target::new(callback);
        let old = std::mem::replace(&mut *holder.target.lock().unwrap(), replacement);
        if !previous.is_null() {
            com_call_add_ref(old.callback.0);
            write_unaligned(previous, old.callback.0);
        }
        return S_OK;
    }

    let key = strings::to_wide_z(HOLDER_NAME);
    if current.is_some() {
        invoke(ctx, 12, &[key.as_ptr() as u64]);
    }
    let holder = OwnedComPtr(
        Holder::new(
            holder_vtbl(),
            Interfaces {
                services: service_vtbl(),
                info: bind_info_vtbl(),
                target: Mutex::new(Target::new(callback)),
            },
        )
        .cast(),
    );
    let hr = invoke(ctx, 9, &[key.as_ptr() as u64, holder.0 as u64]);
    if hr < 0 {
        return hr;
    }
    if !previous.is_null() {
        write_unaligned(previous, current.map_or(null_mut(), OwnedComPtr::into_raw));
    }
    S_OK
}

pub unsafe extern "win64" fn RevokeBindStatusCallback(
    ctx: *mut c_void,
    callback: *mut c_void,
) -> HRESULT {
    if ctx.is_null() || callback.is_null() {
        return E_INVALIDARG;
    }
    if let Some(current) = registered(ctx) {
        let matches = match native_holder(&current) {
            Some(holder) => holder.target.lock().unwrap().callback.0 == callback,
            None => current.0 == callback,
        };
        if matches {
            let key = strings::to_wide_z(HOLDER_NAME);
            invoke(ctx, 12, &[key.as_ptr() as u64]);
        }
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Listener {
        context: AtomicUsize,
        replacement: AtomicUsize,
        progress: AtomicU32,
        provider_queries: AtomicU32,
        extended: bool,
    }
    type Mock = ComObj<Listener>;

    unsafe extern "win64" fn mock_qi(
        this: *mut Mock,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let listener = Mock::inner(this);
        let id = read_guid(iid).unwrap();
        if id == IID_IServiceProvider {
            listener.provider_queries.fetch_add(1, Ordering::Relaxed);
        }
        if id == IID_IBindStatusCallback
            || id == IID_IUnknown
            || (id == IID_IBindStatusCallbackEx && listener.extended)
        {
            Mock::add_ref(this);
            write_unaligned(out, this.cast());
            return S_OK;
        }
        write_null_out(out);
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_start(
        _this: *mut Mock,
        value: u32,
        _binding: *mut c_void,
    ) -> HRESULT {
        if value == 0xff {
            S_OK
        } else {
            E_FAIL
        }
    }

    unsafe extern "win64" fn mock_progress(
        this: *mut Mock,
        current: u32,
        maximum: u32,
        status: u32,
        text: LPCWSTR,
    ) -> HRESULT {
        if maximum != 100 || status != 5 || strings::from_wide(text) != "sample" {
            return E_INVALIDARG;
        }
        let listener = Mock::inner(this);
        let replacement = listener.replacement.swap(0, Ordering::AcqRel);
        if replacement != 0 {
            let ctx = listener.context.load(Ordering::Acquire) as *mut c_void;
            let hr = RegisterBindStatusCallback(ctx, replacement as *mut c_void, null_mut(), 0);
            if hr < 0 {
                return hr;
            }
        }
        // The old listener stays alive through reentrant replacement.
        listener.progress.store(current, Ordering::Release);
        S_FALSE
    }

    unsafe extern "win64" fn mock_info(
        _this: *mut Mock,
        flags: *mut u32,
        _info: *mut c_void,
    ) -> HRESULT {
        write_unaligned(flags, 0x1234);
        S_OK
    }

    unsafe extern "win64" fn mock_info_ex(
        _this: *mut Mock,
        flags: *mut u32,
        _info: *mut c_void,
        extra: *mut u32,
        _reserved: *mut u32,
    ) -> HRESULT {
        write_unaligned(flags, 0x5678);
        write_unaligned(extra, 0x55);
        S_OK
    }

    fn listener(extended: bool) -> OwnedComPtr {
        static VTABLE: OnceLock<[usize; 12]> = OnceLock::new();
        let table = register_vtable_once(&VTABLE, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<Listener> as *const () as usize,
                com_release::<Listener> as *const () as usize,
                mock_start as *const () as usize,
                0,
                0,
                mock_progress as *const () as usize,
                0,
                mock_info as *const () as usize,
                0,
                0,
                mock_info_ex as *const () as usize,
            ]
        });
        OwnedComPtr(
            Mock::new(
                table,
                Listener {
                    extended,
                    ..Listener::default()
                },
            )
            .cast(),
        )
    }

    #[test]
    fn callback_holder_forwards_and_survives_reentrant_replacement() {
        unsafe {
            let first = listener(false);
            let second = listener(true);
            let mut ctx = null_mut();
            assert_eq!(CreateAsyncBindCtx(0, first.0, null_mut(), &mut ctx), S_OK);
            let context = OwnedComPtr(ctx);
            let state = Mock::inner(first.0.cast());
            assert_eq!(state.provider_queries.load(Ordering::Acquire), 1);
            assert_eq!(Mock::ref_count(first.0.cast()), 2);
            let held = registered(ctx).unwrap();
            assert_ne!(held.0, first.0);
            assert_eq!(
                OwnedComPtr::query(held.0, &IID_IBindStatusCallbackHolder)
                    .unwrap()
                    .0,
                held.0
            );
            let provider = OwnedComPtr::query(held.0, &IID_IServiceProvider).unwrap();
            assert_ne!(provider.0, held.0);
            assert_eq!(
                OwnedComPtr::query(provider.0, &IID_IUnknown).unwrap().0,
                held.0
            );
            let mut flags = 0u32;
            let flag_out = addr_of_mut!(flags) as u64;
            assert_eq!(invoke(held.0, 3, &[1, 0]), S_OK);
            assert_eq!(invoke(held.0, 8, &[flag_out, 0]), S_OK);
            assert_eq!(flags, 0x1234);
            let bind_info = OwnedComPtr::query(held.0, &IID_IInternetBindInfo).unwrap();
            assert_eq!(invoke(bind_info.0, 3, &[flag_out, 0]), E_NOTIMPL);
            assert_eq!(flags, 0x1234);
            drop(bind_info);
            state.context.store(ctx as usize, Ordering::Release);
            state
                .replacement
                .store(second.0 as usize, Ordering::Release);
            let text = strings::to_wide_z("sample");
            assert_eq!(
                invoke(held.0, 6, &[23, 100, 5, text.as_ptr() as u64]),
                S_FALSE
            );
            assert_eq!(state.progress.load(Ordering::Acquire), 23);
            assert_eq!(Mock::ref_count(first.0.cast()), 1);
            assert_eq!(registered(ctx).unwrap().0, held.0);
            let mut extra = 0u32;
            assert_eq!(
                invoke(held.0, 11, &[flag_out, 0, addr_of_mut!(extra) as u64, 0]),
                S_OK
            );
            assert_eq!((flags, extra), (0x5678, 0x55));
            assert_eq!(RevokeBindStatusCallback(ctx, first.0), S_OK);
            assert!(registered(ctx).is_some());
            let mut bytes = [0x78u8; 10];
            let previous = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(RegisterBindStatusCallback(ctx, first.0, previous, 0), S_OK);
            assert_eq!(previous.read_unaligned(), second.0);
            assert_eq!(com_call_release(previous.read_unaligned()), 1);
            assert_eq!((bytes[0], bytes[9]), (0x78, 0x78));
            assert_eq!(RevokeBindStatusCallback(ctx, first.0), S_OK);
            assert!(registered(ctx).is_none());
            drop(context);
            drop(provider);
            assert_eq!(Mock::ref_count(first.0.cast()), 2);
            drop(held);
            assert_eq!(Mock::ref_count(first.0.cast()), 1);
        }
    }

    unsafe extern "win64" fn mock_bind(
        _this: *mut c_void,
        ctx: *mut c_void,
        left: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !left.is_null() || read_guid(iid) != Some(IID_IBindStatusCallback) {
            return E_INVALIDARG;
        }
        let Some(callback) = registered(ctx) else {
            return E_FAIL;
        };
        write_unaligned(out, callback.into_raw());
        S_OK
    }

    #[test]
    fn async_moniker_dispatches_bind_to_object_with_a_live_callback() {
        static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
        unsafe {
            let mut vtbl = register_vtable_once(&VTABLE, || {
                [0, 0, 0, 0, 0, 0, 0, 0, mock_bind as *const () as usize]
            });
            let moniker = addr_of_mut!(vtbl).cast();
            let callback = listener(false);
            let mut result = callback.0;
            assert_eq!(
                BindAsyncMoniker(
                    moniker,
                    0,
                    null_mut(),
                    &IID_IBindStatusCallback,
                    &mut result
                ),
                E_INVALIDARG
            );
            assert!(result.is_null());
            assert_eq!(
                BindAsyncMoniker(
                    moniker,
                    0,
                    callback.0,
                    &IID_IBindStatusCallback,
                    &mut result
                ),
                S_OK
            );
            assert!(!result.is_null());
            assert_eq!(invoke(result, 3, &[0, 0]), S_OK);
            assert_eq!(com_call_release(result), 0);
            assert_eq!(Mock::ref_count(callback.0.cast()), 1);
            assert_eq!(
                RegisterBindStatusCallback(null_mut(), callback.0, null_mut(), 0),
                E_INVALIDARG
            );
            assert_eq!(
                RevokeBindStatusCallback(null_mut(), callback.0),
                E_INVALIDARG
            );
        }
    }
}
