// Wine 12.0-rc2 dlls/ole32/bindctx.c (Copyright 1999 Noomen Hamza),
// dlls/urlmon/bindctx.c (Copyright 2007 Jacek Caban for CodeWeavers),
// and dlls/urlmon/umon.c (Copyright 1999 Ulrich Czekalla, 2002 Huw D M
// Davies, 2005 Jacek Caban). Adapted for native COM, guest calls and
// unaligned Win64 arguments. LGPL-2.1-or-later.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use std::ptr::{null_mut, read_unaligned, write_unaligned};

const IID_IBindCtx: Guid = guid("0000000e-0000-0000-c000-000000000046");
const IID_IAsyncBindCtx: Guid = guid("79eac9d4-baf9-11ce-8c82-00aa004ba90b");
const MK_E_NOTBOUND: HRESULT = 0x8004_01e9u32 as i32;
const BIND_OPTS3_SIZE: usize = 48;

pub(super) unsafe fn invoke(ptr: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot(ptr, slot, args).map_or(E_NOINTERFACE, |hr| hr as HRESULT)
}

impl OwnedComPtr {
    pub(super) unsafe fn retain(ptr: *mut c_void) -> Self {
        com_call_add_ref(ptr);
        Self(ptr)
    }

    pub(super) unsafe fn query(ptr: *mut c_void, iid: &Guid) -> Result<Self, HRESULT> {
        let mut result = null_mut();
        let hr = com_call_qi(ptr, iid, &mut result);
        if hr < 0 {
            Err(hr)
        } else if result.is_null() {
            Err(E_NOINTERFACE)
        } else {
            Ok(Self(result))
        }
    }

    pub(super) fn into_raw(mut self) -> *mut c_void {
        std::mem::replace(&mut self.0, null_mut())
    }
}

#[derive(PartialEq)]
enum Registration {
    Bound,
    Parameter(Option<Vec<u16>>),
}

impl Registration {
    unsafe fn param(key: LPCWSTR) -> Self {
        Self::Parameter((!key.is_null()).then(|| strings::wide_vec_unaligned(key)))
    }
}

struct Entry {
    key: Registration,
    object: Arc<OwnedComPtr>,
}

struct BindState {
    options: [u8; BIND_OPTS3_SIZE],
    entries: Vec<Entry>,
    media_classes: std::collections::BTreeMap<String, Guid>,
}

impl BindState {
    unsafe fn new() -> Self {
        // Prefix-compatible BIND_OPTS, BIND_OPTS2 and BIND_OPTS3 layouts.
        let mut options = [0u8; BIND_OPTS3_SIZE];
        options[..4].copy_from_slice(&(BIND_OPTS3_SIZE as u32).to_le_bytes());
        options[8..12].copy_from_slice(&2u32.to_le_bytes()); // STGM_READWRITE
        options[20..24].copy_from_slice(&0x15u32.to_le_bytes()); // CLSCTX_SERVER
        options[24..28].copy_from_slice(&crate::kernel32::string::GetThreadLocale().to_le_bytes());
        Self {
            options,
            entries: Vec::new(),
            media_classes: std::collections::BTreeMap::new(),
        }
    }
}

enum Context {
    Local(Mutex<BindState>),
    // CreateAsyncBindCtxEx provides a distinct identity, but all operations
    // on the backing context must remain visible to its other users.
    Async(OwnedComPtr),
}

type BindCtx = ComObj<Context>;

// CLSID overrides belong to a bind context, including async wrappers of
// the same context. Native contexts own the map and release it with their
// final reference. A foreign IBindCtx has no exposed media-class storage.
pub(super) unsafe fn with_media_classes<R>(
    mut ptr: *mut c_void,
    operation: impl FnOnce(&mut std::collections::BTreeMap<String, Guid>) -> R,
) -> Result<R, HRESULT> {
    loop {
        if ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        if read_unaligned(ptr.cast::<*const usize>()) != vtbl() {
            log::warn!("URLMON media type classes require a native IBindCtx");
            return Err(E_NOINTERFACE);
        }
        match BindCtx::inner(ptr.cast()) {
            Context::Local(local) => {
                let mut state = local.lock().unwrap_or_else(|e| e.into_inner());
                return Ok(operation(&mut state.media_classes));
            }
            Context::Async(base) => ptr = base.0,
        }
    }
}

unsafe extern "win64" fn query_interface(
    this: *mut BindCtx,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !this.is_null() && matches!(BindCtx::inner(this), Context::Async(_)) {
        qi_helper(this, iid, out, &[IID_IBindCtx, IID_IAsyncBindCtx])
    } else {
        qi_helper(this, iid, out, &[IID_IBindCtx])
    }
}

unsafe fn register(local: &Mutex<BindState>, key: Registration, ptr: *mut c_void) -> HRESULT {
    // AddRef, Release and QueryInterface can re-enter IBindCtx. Neither
    // replacing a value nor clearing the table may call them under lock.
    let entry = Entry {
        key,
        object: Arc::new(OwnedComPtr::retain(ptr)),
    };
    let mut state = local.lock().unwrap();
    if matches!(entry.key, Registration::Parameter(Some(_))) {
        if let Some(current) = state.entries.iter_mut().find(|e| e.key == entry.key) {
            let old = std::mem::replace(current, entry);
            drop(state);
            drop(old);
            return S_OK;
        }
    }
    if state.entries.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    state.entries.push(entry);
    S_OK
}

fn revoke(local: &Mutex<BindState>, matches: impl Fn(&Entry) -> bool, missing: HRESULT) -> HRESULT {
    let mut state = local.lock().unwrap();
    let Some(index) = state.entries.iter().position(matches) else {
        return missing;
    };
    let old = state.entries.remove(index);
    drop(state);
    drop(old);
    S_OK
}

unsafe extern "win64" fn register_bound(this: *mut BindCtx, obj: *mut c_void) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 3, &[obj as u64]),
        Context::Local(_) if obj.is_null() => S_OK,
        Context::Local(local) => register(local, Registration::Bound, obj),
    }
}

unsafe extern "win64" fn revoke_bound(this: *mut BindCtx, obj: *mut c_void) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 4, &[obj as u64]),
        Context::Local(_) if obj.is_null() => E_INVALIDARG,
        Context::Local(local) => revoke(local, |e| e.object.0 == obj, MK_E_NOTBOUND),
    }
}

unsafe extern "win64" fn release_all(this: *mut BindCtx) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 5, &[]),
        Context::Local(local) => {
            let old = std::mem::take(&mut local.lock().unwrap().entries);
            drop(old);
            S_OK
        }
    }
}

unsafe extern "win64" fn set_options(this: *mut BindCtx, opts: *const u8) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 6, &[opts as u64]),
        Context::Local(local) => {
            if opts.is_null() {
                return E_POINTER;
            }
            let size = read_unaligned(opts.cast::<u32>()) as usize;
            if size > BIND_OPTS3_SIZE {
                return E_INVALIDARG;
            }
            let mut state = local.lock().unwrap();
            std::ptr::copy_nonoverlapping(opts, state.options.as_mut_ptr(), size);
            S_OK
        }
    }
}

unsafe extern "win64" fn get_options(this: *mut BindCtx, opts: *mut u8) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 7, &[opts as u64]),
        Context::Local(local) => {
            if opts.is_null() {
                return E_POINTER;
            }
            let size = (read_unaligned(opts.cast::<u32>()) as usize).min(BIND_OPTS3_SIZE);
            let state = local.lock().unwrap();
            std::ptr::copy_nonoverlapping(state.options.as_ptr(), opts, size);
            write_unaligned(opts.cast::<u32>(), size as u32);
            S_OK
        }
    }
}

unsafe extern "win64" fn running_object_table(
    this: *mut BindCtx,
    out: *mut *mut c_void,
) -> HRESULT {
    if let Context::Async(base) = BindCtx::inner(this) {
        return invoke(base.0, 8, &[out as u64]);
    }
    if out.is_null() {
        return E_POINTER;
    }
    crate::misc::ole32::GetRunningObjectTable(0, out)
}

unsafe extern "win64" fn register_param(
    this: *mut BindCtx,
    key: LPCWSTR,
    obj: *mut c_void,
) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 9, &[key as u64, obj as u64]),
        Context::Local(_) if obj.is_null() => E_INVALIDARG,
        Context::Local(local) => register(local, Registration::param(key), obj),
    }
}

unsafe extern "win64" fn get_param(
    this: *mut BindCtx,
    key: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 10, &[key as u64, out as u64]),
        Context::Local(local) => {
            if out.is_null() {
                return E_POINTER;
            }
            write_null_out(out);
            let key = Registration::param(key);
            let object = local
                .lock()
                .unwrap()
                .entries
                .iter()
                .find(|e| e.key == key)
                .map(|e| e.object.clone());
            let Some(obj) = object else {
                return E_FAIL;
            };
            com_call_add_ref(obj.0);
            write_unaligned(out, obj.0);
            S_OK
        }
    }
}

unsafe extern "win64" fn enum_params(this: *mut BindCtx, out: *mut *mut c_void) -> HRESULT {
    if let Context::Async(base) = BindCtx::inner(this) {
        return invoke(base.0, 11, &[out as u64]);
    }
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    // Native IBindCtx::EnumObjectParam also returns E_NOTIMPL.
    log::warn!("IBindCtx::EnumObjectParam is unavailable on local bind contexts");
    E_NOTIMPL
}

unsafe extern "win64" fn revoke_param(this: *mut BindCtx, key: LPCWSTR) -> HRESULT {
    match BindCtx::inner(this) {
        Context::Async(base) => invoke(base.0, 12, &[key as u64]),
        Context::Local(local) => {
            let key = Registration::param(key);
            revoke(local, |e| e.key == key, E_FAIL)
        }
    }
}

fn vtbl() -> *const usize {
    static VTABLE: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            query_interface as *const () as usize,
            com_add_ref::<Context> as *const () as usize,
            com_release::<Context> as *const () as usize,
            register_bound as *const () as usize,
            revoke_bound as *const () as usize,
            release_all as *const () as usize,
            set_options as *const () as usize,
            get_options as *const () as usize,
            running_object_table as *const () as usize,
            register_param as *const () as usize,
            get_param as *const () as usize,
            enum_params as *const () as usize,
            revoke_param as *const () as usize,
        ]
    })
}

pub(crate) unsafe extern "win64" fn create_bind_context(
    reserved: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let ctx = Context::Local(Mutex::new(BindState::new()));
    write_unaligned(out, BindCtx::new(vtbl(), ctx).cast());
    S_OK
}

unsafe fn init_context(
    existing: *mut c_void,
    wrap: bool,
    callback: *mut c_void,
    formats: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let base = if existing.is_null() {
        let mut ptr = null_mut();
        let hr = super::create_bind_context(0, &mut ptr);
        if hr < 0 {
            return hr;
        }
        OwnedComPtr(ptr)
    } else {
        OwnedComPtr::retain(existing)
    };
    let ctx = if wrap {
        OwnedComPtr(BindCtx::new(vtbl(), Context::Async(base)).cast())
    } else {
        base
    };
    // BIND_MAYBOTHERUSER, STGM_READWRITE | STGM_SHARE_EXCLUSIVE.
    let options = [16u32, 1, 0x12, 0];
    let hr = invoke(ctx.0, 6, &[options.as_ptr() as u64]);
    if hr < 0 {
        return hr;
    }
    if !formats.is_null() {
        let hr = RegisterFormatEnumerator(ctx.0, formats, 0);
        if hr < 0 {
            return hr;
        }
    }
    if !callback.is_null() {
        let hr = RegisterBindStatusCallback(ctx.0, callback, null_mut(), 0);
        if hr < 0 {
            return hr;
        }
    }
    write_unaligned(out, ctx.into_raw());
    S_OK
}

pub unsafe extern "win64" fn CreateAsyncBindCtx(
    _reserved: u32,
    callback: *mut c_void,
    formats: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || callback.is_null() {
        return E_INVALIDARG;
    }
    init_context(null_mut(), false, callback, formats, out)
}

pub unsafe extern "win64" fn CreateAsyncBindCtxEx(
    existing: *mut c_void,
    _options: u32,
    callback: *mut c_void,
    formats: *mut c_void,
    out: *mut *mut c_void,
    _reserved: u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    init_context(existing, true, callback, formats, out)
}

pub unsafe extern "win64" fn BindAsyncMoniker(
    moniker: *mut c_void,
    _options: u32,
    callback: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if moniker.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let mut context = null_mut();
    let hr = CreateAsyncBindCtx(0, callback, null_mut(), &mut context);
    if hr < 0 {
        return hr;
    }
    let context = OwnedComPtr(context);
    // IMoniker::BindToObject. The result belongs to the caller.
    invoke(moniker, 8, &[context.0 as u64, 0, iid as u64, out as u64])
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn test_uri() -> OwnedComPtr {
        let mut ptr = null_mut();
        assert_eq!(
            CreateUri(strings::to_wide_z("about:blank").as_ptr(), 0, 0, &mut ptr),
            S_OK
        );
        OwnedComPtr(ptr)
    }

    #[test]
    fn async_context_preserves_borrowed_input_and_delegates_bind_options() {
        unsafe {
            let mut ptr = 7usize as *mut c_void;
            assert_eq!(
                CreateAsyncBindCtx(0, null_mut(), null_mut(), &mut ptr),
                E_INVALIDARG
            );
            assert_eq!(ptr as usize, 7);
            assert_eq!(create_bind_context(1, &mut ptr), E_INVALIDARG);
            assert!(ptr.is_null());
            assert_eq!(create_bind_context(0, &mut ptr), S_OK);
            let parent = OwnedComPtr(ptr);
            let mut bytes = [0xa3u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(
                CreateAsyncBindCtxEx(parent.0, 0, null_mut(), null_mut(), out, 0),
                S_OK
            );
            let wrapper = OwnedComPtr(read_unaligned(out));
            assert_ne!(wrapper.0, parent.0);
            assert_eq!((bytes[0], bytes[9]), (0xa3, 0xa3));
            assert_eq!(BindCtx::ref_count(parent.0.cast()), 2);
            assert_eq!(
                OwnedComPtr::query(wrapper.0, &IID_IAsyncBindCtx).unwrap().0,
                wrapper.0
            );
            assert_eq!(
                OwnedComPtr::query(parent.0, &IID_IAsyncBindCtx).err(),
                Some(E_NOINTERFACE)
            );
            let mut options = [0x5au8; 52];
            let opts = options.as_mut_ptr().add(1).cast::<u32>();
            write_unaligned(opts, 50);
            assert_eq!(invoke(parent.0, 7, &[opts as u64]), S_OK);
            assert_eq!(read_unaligned(opts), 48);
            assert_eq!(read_unaligned(opts.add(1)), 1);
            assert_eq!(read_unaligned(opts.add(2)), 0x12);
            assert_eq!(read_unaligned(opts.add(3)), 0);
            assert_eq!(read_unaligned(opts.add(5)), 0x15);
            assert_eq!((options[0], options[49]), (0x5a, 0x5a));
            write_unaligned(opts, 49);
            assert_eq!(invoke(wrapper.0, 6, &[opts as u64]), E_INVALIDARG);
            write_unaligned(opts, 16);
            write_unaligned(opts.add(3), 700);
            assert_eq!(invoke(wrapper.0, 6, &[opts as u64]), S_OK);
            write_unaligned(opts.add(3), 0);
            assert_eq!(invoke(parent.0, 7, &[opts as u64]), S_OK);
            assert_eq!(read_unaligned(opts.add(3)), 700);
            assert_eq!(invoke(wrapper.0, 7, &[0]), E_POINTER);
            drop(wrapper);
            assert_eq!(BindCtx::ref_count(parent.0.cast()), 1);
        }
    }

    #[test]
    fn bound_object_and_named_parameter_lifetimes_are_independent() {
        unsafe {
            let first = test_uri();
            let second = test_uri();
            let refs = |ptr: &OwnedComPtr| ComObj::<UriInner>::ref_count(ptr.0.cast());
            let mut ctx = null_mut();
            assert_eq!(
                CreateAsyncBindCtxEx(null_mut(), 0, null_mut(), null_mut(), &mut ctx, 0),
                S_OK
            );
            let context = OwnedComPtr(ctx);
            let key = strings::to_wide_z("Key");
            let name = key.as_ptr() as u64;
            assert_eq!(invoke(ctx, 3, &[first.0 as u64]), S_OK);
            assert_eq!(invoke(ctx, 9, &[name, first.0 as u64]), S_OK);
            assert_eq!(refs(&first), 3);
            assert_eq!(invoke(ctx, 4, &[first.0 as u64]), S_OK);
            assert_eq!(invoke(ctx, 4, &[second.0 as u64]), MK_E_NOTBOUND);
            assert_eq!(invoke(ctx, 9, &[name, second.0 as u64]), S_OK);
            assert_eq!((refs(&first), refs(&second)), (1, 2));
            let mut value = first.0;
            let out = std::ptr::addr_of_mut!(value) as u64;
            let wrong_key = strings::to_wide_z("key");
            assert_eq!(invoke(ctx, 10, &[wrong_key.as_ptr() as u64, out]), E_FAIL);
            assert!(value.is_null());
            assert_eq!(invoke(ctx, 10, &[name, out]), S_OK);
            assert_eq!(value, second.0);
            assert_eq!(refs(&second), 3);
            assert_eq!(invoke(ctx, 12, &[name]), S_OK);
            assert_eq!(invoke(ctx, 12, &[name]), E_FAIL);
            assert_eq!(com_call_release(value), 1);
            assert_eq!(invoke(ctx, 9, &[0, second.0 as u64]), S_OK);
            assert_eq!(RegisterFormatEnumerator(ctx, first.0, 0), S_OK);
            assert_eq!((refs(&first), refs(&second)), (2, 2));
            assert_eq!(invoke(ctx, 5, &[]), S_OK);
            assert_eq!((refs(&first), refs(&second)), (1, 1));
            assert_eq!(invoke(ctx, 10, &[0, out]), E_FAIL);
            assert!(value.is_null());
            assert_eq!(invoke(ctx, 11, &[out]), E_NOTIMPL);
            assert_eq!(invoke(ctx, 9, &[name, 0]), E_INVALIDARG);
            drop(context);
        }
    }
}
