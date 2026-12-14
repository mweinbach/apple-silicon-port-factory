//! Window input hints exposed via ITfContext::GetAppProperty(GUID_PROP_INPUTSCOPE).
//!
//! Wine 12.0-rc2 include/inputscope.idl (mingw-w64, public domain) and the
//! Windows SDK inputscope.h define this ABI. XML and SRGS are opaque hints
//! for a text service. No external XML resources are parsed or loaded here.

use super::abi::*;
use super::thread_mgr::current_tid;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::oleaut32::{SysAllocStringLen, SysFreeString};
use crate::user32::window::Window;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Arc, Weak};

pub(super) const GUID_PROP_INPUTSCOPE: Guid =
    crate::com::guid("1713dd5a-68e7-4a5b-9af6-592a595c778d");
const IID_INPUT_SCOPE: Guid = crate::com::guid("fde1eaee-6924-4cdf-91e7-da38cff5559d");
const IS_DEFAULT: i32 = 0;
const IS_PHRASELIST: i32 = -1;
const IS_REGULAREXPRESSION: i32 = -2;
const IS_SRGS: i32 = -3;
const IS_XML: i32 = -4;

#[derive(Default)]
struct Scope {
    ids: Vec<i32>,
    phrases: Vec<Vec<u16>>,
    regex: Option<Vec<u16>>,
    srgs: Option<Vec<u16>>,
    xml: Option<Vec<u16>>,
}

// The documented teardown is SetInputScope(IS_DEFAULT). Keep only a weak
// reference to the window in case a caller omits it. Never reuse an old
// association for another window with the same numeric HWND.
struct Association {
    window: Weak<Window>,
    scope: Arc<Scope>,
}

thread_local! {
    static SCOPES: RefCell<HashMap<usize, Association>> = RefCell::new(HashMap::new());
}

fn owned_window(hwnd: usize) -> Option<Arc<Window>> {
    crate::user32::window::get(hwnd).filter(|w| w.tid == current_tid())
}

fn live_scope(hwnd: usize) -> Option<Arc<Scope>> {
    let owner = owned_window(hwnd);
    SCOPES.with_borrow_mut(|values| {
        let association = values.get(&hwnd)?;
        if owner.is_some_and(|w| association.window.ptr_eq(&Arc::downgrade(&w))) {
            Some(Arc::clone(&association.scope))
        } else {
            values.remove(&hwnd);
            None
        }
    })
}

fn publish(hwnd: HWND, build: impl FnOnce() -> Result<Scope, HRESULT>) -> HRESULT {
    let Some(window) = owned_window(hwnd as usize) else {
        return E_INVALIDARG;
    };
    let scope = match build() {
        Ok(s) => s,
        Err(error) => return error,
    };
    SCOPES.with_borrow_mut(|values| {
        values.retain(|_, entry| entry.window.strong_count() != 0);
        // A failed update never erases the previous association.
        if scope.ids.is_empty() || scope.ids == [IS_DEFAULT] {
            values.remove(&(hwnd as usize));
        } else {
            values.insert(
                hwnd as usize,
                Association {
                    window: Arc::downgrade(&window),
                    scope: Arc::new(scope),
                },
            );
        }
    });
    S_OK
}

// Keep exact UTF-16 units, including unpaired surrogates. The shared guest
// reader handles protected pages and unaligned terminators spanning pages.
fn string(ptr: LPCWSTR) -> Result<Vec<u16>, HRESULT> {
    let bytes = crate::kernel32::memory::read_terminated_bytes::<2>(
        ptr as usize,
        crate::strings::DEFAULT_MAX_STR_LEN,
    )
    .map_err(|error| match error {
        err::ERROR_NOT_ENOUGH_MEMORY => E_OUTOFMEMORY,
        _ => E_INVALIDARG,
    })?;
    let mut units = Vec::new();
    units
        .try_reserve_exact(bytes.len() / 2)
        .map_err(|_| E_OUTOFMEMORY)?;
    units.extend(
        bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]])),
    );
    Ok(units)
}

pub(super) fn set(hwnd: HWND, id: i32) -> HRESULT {
    publish(hwnd, || {
        Ok(Scope {
            ids: vec![id],
            ..Scope::default()
        })
    })
}

pub(super) unsafe fn set_xml(hwnd: HWND, xml: LPCWSTR) -> HRESULT {
    publish(hwnd, || {
        let text = string(xml)?;
        if text.is_empty() {
            return Err(E_INVALIDARG);
        }
        Ok(Scope {
            ids: vec![IS_XML],
            xml: Some(text),
            ..Scope::default()
        })
    })
}

pub(super) unsafe fn set_many(
    hwnd: HWND,
    ids: *const i32,
    count: u32,
    phrases: *const LPCWSTR,
    n_phrases: u32,
    regex: LPCWSTR,
    srgs: LPCWSTR,
) -> HRESULT {
    publish(hwnd, || {
        if !valid_array(ids, count, false) || !valid_array(phrases, n_phrases, false) {
            return Err(E_INVALIDARG);
        }
        let count = count as usize;
        let n_phrases = n_phrases as usize;
        let mut value = Scope::default();
        value
            .ids
            .try_reserve_exact(count + 3)
            .map_err(|_| E_OUTOFMEMORY)?;
        value
            .phrases
            .try_reserve_exact(n_phrases)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..count {
            value.ids.push(ids.add(i).read_unaligned());
        }
        for i in 0..n_phrases {
            value.phrases.push(string(phrases.add(i).read_unaligned())?);
        }
        if !regex.is_null() {
            value.regex = Some(string(regex)?);
        }
        if !srgs.is_null() {
            value.srgs = Some(string(srgs)?);
        }
        for (flag, present) in [
            (IS_PHRASELIST, !value.phrases.is_empty()),
            (IS_REGULAREXPRESSION, value.regex.is_some()),
            (IS_SRGS, value.srgs.is_some()),
        ] {
            if present && !value.ids.contains(&flag) {
                value.ids.push(flag);
            }
        }
        u32::try_from(value.ids.len()).map_err(|_| E_OUTOFMEMORY)?;
        Ok(value)
    })
}

type ScopeObj = ComObj<Arc<Scope>>;
type BStr = *mut u16;
#[repr(C)]
struct Vtbl {
    qi: unsafe extern "win64" fn(*mut ScopeObj, *const u8, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ScopeObj) -> u32,
    release: unsafe extern "win64" fn(*mut ScopeObj) -> u32,
    get_scopes: unsafe extern "win64" fn(*mut ScopeObj, *mut *mut i32, *mut u32) -> HRESULT,
    get_phrase: unsafe extern "win64" fn(*mut ScopeObj, *mut *mut BStr, *mut u32) -> HRESULT,
    get_regex: unsafe extern "win64" fn(*mut ScopeObj, *mut BStr) -> HRESULT,
    get_srgs: unsafe extern "win64" fn(*mut ScopeObj, *mut BStr) -> HRESULT,
    get_xml: unsafe extern "win64" fn(*mut ScopeObj, *mut BStr) -> HRESULT,
}
const _: () = assert!(std::mem::size_of::<Vtbl>() == 8 * std::mem::size_of::<usize>());
impl_single_qi!(query_interface, ScopeObj, IID_INPUT_SCOPE);

unsafe extern "win64" fn get_scopes(
    this: *mut ScopeObj,
    out: *mut *mut i32,
    count: *mut u32,
) -> HRESULT {
    if !valid_output(out) || !valid_output(count) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    count.write_unaligned(0);
    // A task allocator spy can re-enter TSF during allocation.
    let snapshot = Arc::clone(ComObj::inner(this));
    let ids = &snapshot.ids;
    let bytes = std::mem::size_of_val(ids.as_slice());
    let buffer = CoTaskMemAlloc(bytes).cast::<i32>();
    if buffer.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::copy_nonoverlapping(ids.as_ptr().cast::<u8>(), buffer.cast(), bytes);
    out.write_unaligned(buffer);
    count.write_unaligned(ids.len() as u32);
    S_OK
}

unsafe extern "win64" fn get_phrase(
    this: *mut ScopeObj,
    out: *mut *mut BStr,
    count: *mut u32,
) -> HRESULT {
    if !valid_output(out) || !valid_output(count) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    count.write_unaligned(0);
    let snapshot = Arc::clone(ComObj::inner(this));
    let phrases = &snapshot.phrases;
    if phrases.is_empty() {
        return S_FALSE;
    }
    let result = CoTaskMemAlloc(phrases.len() * std::mem::size_of::<BStr>()).cast::<BStr>();
    if result.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, text) in phrases.iter().enumerate() {
        let value = SysAllocStringLen(text.as_ptr(), text.len() as u32);
        if value.is_null() {
            for j in 0..i {
                SysFreeString(result.add(j).read_unaligned());
            }
            CoTaskMemFree(result.cast());
            return E_OUTOFMEMORY;
        }
        result.add(i).write_unaligned(value);
    }
    out.write_unaligned(result);
    count.write_unaligned(phrases.len() as u32);
    S_OK
}

unsafe fn text(value: &Option<Vec<u16>>, out: *mut BStr) -> HRESULT {
    if !valid_output(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(ptr::null_mut());
    let Some(value) = value else { return S_FALSE };
    let result = SysAllocStringLen(value.as_ptr(), value.len() as u32);
    if result.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(result);
    S_OK
}

unsafe extern "win64" fn get_regex(this: *mut ScopeObj, out: *mut BStr) -> HRESULT {
    text(&ComObj::inner(this).regex, out)
}

unsafe extern "win64" fn get_srgs(this: *mut ScopeObj, out: *mut BStr) -> HRESULT {
    text(&ComObj::inner(this).srgs, out)
}

unsafe extern "win64" fn get_xml(this: *mut ScopeObj, out: *mut BStr) -> HRESULT {
    text(&ComObj::inner(this).xml, out)
}

static VTABLE: Vtbl = Vtbl {
    qi: query_interface,
    add_ref: com_add_ref::<Arc<Scope>>,
    release: com_release::<Arc<Scope>>,
    get_scopes,
    get_phrase,
    get_regex,
    get_srgs,
    get_xml,
};

fn new_scope_obj(scope: Arc<Scope>) -> *mut ScopeObj {
    register_vtable_ptrs(&[
        query_interface as *const () as usize,
        com_add_ref::<Arc<Scope>> as *const () as usize,
        com_release::<Arc<Scope>> as *const () as usize,
        get_scopes as *const () as usize,
        get_phrase as *const () as usize,
        get_regex as *const () as usize,
        get_srgs as *const () as usize,
        get_xml as *const () as usize,
    ]);
    ComObj::new(ptr::addr_of!(VTABLE).cast(), scope)
}

/// Direct and tracked properties both resolve the current window at read
/// time. A later scope replacement must not invalidate the resulting value.
pub(super) fn snapshot(hwnd: usize) -> Option<OwnedVariant> {
    let snapshot = live_scope(hwnd)?;
    let object = new_scope_obj(snapshot);
    Some(unsafe { OwnedVariant::adopt_unknown(object.cast()) })
}

pub(super) unsafe fn get_interface(hwnd: HWND, out: *mut *mut c_void) -> HRESULT {
    if !valid_output(out) {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if hwnd.is_null() || crate::user32::window::IsWindow(hwnd) == FALSE {
        return E_INVALIDARG;
    }
    let scope = live_scope(hwnd as usize).unwrap_or_else(|| {
        Arc::new(Scope {
            ids: vec![IS_DEFAULT],
            ..Scope::default()
        })
    });
    let object = new_scope_obj(scope);
    ptr::write_unaligned(out, object.cast());
    S_OK
}

pub(super) fn has_scope(hwnd: usize) -> bool {
    live_scope(hwnd).is_some()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::misc::msctf::context::{ITfContextVtbl, ITfDocumentMgrVtbl};
    use crate::misc::msctf::range::{IEnumTfPropertyValueVtbl, ITfReadOnlyPropertyVtbl};
    use crate::misc::msctf::range::{ITfPropertyVtbl, PropertyObj};
    use crate::misc::msctf::thread_mgr::ITfThreadMgrExVtbl;
    use crate::misc::msctf::{SetInputScope, SetInputScopeXML, SetInputScopes, TF_CreateThreadMgr};
    use crate::misc::oleaut32::SysStringLen;
    use crate::strings::to_wide_z;
    use crate::user32::window::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

    pub(crate) unsafe fn message_window() -> HWND {
        let hwnd = CreateWindowExW(
            0,
            to_wide_z("Static").as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE as HWND,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    unsafe fn check_bstr(value: BStr, expected: &str) {
        let expected = to_wide_z(expected);
        assert!(!value.is_null());
        assert_eq!(SysStringLen(value) as usize, expected.len() - 1);
        for (i, unit) in expected.iter().enumerate() {
            assert_eq!(value.add(i).read_unaligned(), *unit);
        }
        SysFreeString(value);
    }

    unsafe fn check_ids(obj: *mut ScopeObj, expected: &[i32]) {
        let mut raw = [0xa5u8; 14];
        let out = raw.as_mut_ptr().add(1).cast::<*mut i32>();
        let count = raw.as_mut_ptr().add(9).cast::<u32>();
        assert_eq!((VTABLE.get_scopes)(obj, out, count), S_OK);
        assert_eq!(count.read_unaligned() as usize, expected.len());
        let scopes = out.read_unaligned();
        for (i, id) in expected.iter().enumerate() {
            assert_eq!(scopes.add(i).read_unaligned(), *id);
        }
        assert_eq!((raw[0], raw[13]), (0xa5, 0xa5));
        CoTaskMemFree(scopes.cast());
    }

    #[test]
    fn destroyed_windows_lose_their_association_without_revoking_readers() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = message_window();
            let text = to_wide_z("<inputscope/>");
            assert_eq!(SetInputScopeXML(hwnd, text.as_ptr()), S_OK);
            let retained = live_scope(hwnd as usize).unwrap();
            assert_ne!(DestroyWindow(hwnd), 0);
            assert!(!has_scope(hwnd as usize));
            assert!(snapshot(hwnd as usize).is_none());
            assert!(SCOPES.with_borrow(|values| !values.contains_key(&(hwnd as usize))));
            assert_eq!(retained.xml.as_deref(), Some(&text[..text.len() - 1]));
            let next = message_window();
            assert!(!has_scope(next as usize));
            assert_ne!(DestroyWindow(next), 0);
        }
    }

    #[test]
    fn associated_window_scope_returns_owned_hints_and_survives_replacement() {
        let _lock = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = message_window();
            let set_xml: unsafe extern "win64" fn(HWND, LPCWSTR) -> HRESULT = SetInputScopeXML;
            let mut tm = ptr::null_mut();
            assert_eq!(TF_CreateThreadMgr(&mut tm), S_OK);
            let tm_vt = &**tm.cast::<*const ITfThreadMgrExVtbl>();
            let mut client = 0;
            assert_eq!((tm_vt.activate)(tm, &mut client), S_OK);
            let mut dm = ptr::null_mut();
            assert_eq!((tm_vt.create_document_mgr)(tm, &mut dm), S_OK);
            let dm_vt = &**dm.cast::<*const ITfDocumentMgrVtbl>();
            let (mut ctx, mut ec) = (ptr::null_mut(), 0);
            assert_eq!(
                (dm_vt.create_context)(dm, client, 0, ptr::null_mut(), &mut ctx, &mut ec),
                S_OK
            );
            assert_eq!((dm_vt.push)(dm, ctx), S_OK);
            let ctx_vt = &**ctx.cast::<*const ITfContextVtbl>();
            let mut property = ptr::null_mut();
            assert_eq!(
                (ctx_vt.get_app_property)(ctx, guid_as_ptr(&GUID_PROP_INPUTSCOPE), &mut property),
                S_OK
            );
            let prop_vt = &**property.cast::<*const ITfPropertyVtbl>();
            // Track the same GUID once in each namespace. Only the application
            // entry can see the HWND association.
            let keys = [guid_as_ptr(&GUID_PROP_INPUTSCOPE)];
            let mut tracked = ptr::null_mut();
            assert_eq!(
                (ctx_vt.track_properties)(
                    ctx,
                    keys.as_ptr(),
                    1,
                    usize::MAX as *const _,
                    1,
                    &mut tracked
                ),
                E_INVALIDARG
            );
            assert!(tracked.is_null());
            assert_eq!(
                (ctx_vt.track_properties)(ctx, keys.as_ptr(), 1, keys.as_ptr(), 1, &mut tracked),
                S_OK
            );
            let tracked_vt = &**tracked.cast::<*const ITfReadOnlyPropertyVtbl>();
            let tracked_scope = |present: bool| {
                let mut ranges = ptr::null_mut();
                assert_eq!(
                    (tracked_vt.enum_ranges)(tracked.cast(), ec, &mut ranges, ptr::null_mut()),
                    S_OK
                );
                let ranges_vt = &**ranges.cast::<*const IEnumTfComVtbl>();
                let mut range = ptr::null_mut();
                assert_eq!(
                    (ranges_vt.next)(ranges.cast(), 1, &mut range, ptr::null_mut()),
                    if present { S_OK } else { S_FALSE }
                );
                assert_eq!(!range.is_null(), present);
                com_call_release(ranges);
                if present {
                    // An explicitly scoped enumeration clones the caller's
                    // range and returns its own reference to the same context.
                    assert_eq!(
                        (prop_vt.enum_ranges)(property.cast(), ec, &mut ranges, range),
                        S_OK
                    );
                    let mut copy = ptr::null_mut();
                    let vt = &**ranges.cast::<*const IEnumTfComVtbl>();
                    assert_eq!(
                        (vt.next)(ranges.cast(), 1, &mut copy, ptr::null_mut()),
                        S_OK
                    );
                    assert_ne!(copy, range);
                    com_call_release(ranges);
                    let mut owner = ptr::null_mut::<c_void>();
                    assert_eq!(
                        com_call_slot(copy, 24, ptr::addr_of_mut!(owner) as u64, 0, 0),
                        S_OK
                    );
                    assert_eq!(owner, ctx);
                    com_call_release(owner);
                    com_call_release(copy);
                }

                let mut raw = [0xcdu8; 26];
                let variant = raw.as_mut_ptr().add(1);
                assert_eq!(
                    (tracked_vt.get_value)(tracked.cast(), ec, range, variant),
                    S_OK
                );
                if !range.is_null() {
                    com_call_release(range);
                }
                assert_eq!((raw[0], raw[25]), (0xcd, 0xcd));
                assert_eq!(variant.cast::<u16>().read_unaligned(), VT_UNKNOWN);
                let values = variant.add(8).cast::<*mut c_void>().read_unaligned();
                let value_vt = &**values.cast::<*const IEnumTfPropertyValueVtbl>();
                let mut rows = [0xacu8; 82];
                let out = rows.as_mut_ptr().add(1).cast::<TF_PROPERTYVAL>();
                let mut count = 0xabu32;
                assert_eq!(
                    (value_vt.next)(values.cast(), 2, usize::MAX as *mut _, &mut count),
                    E_INVALIDARG
                );
                assert_eq!(count, 0);
                assert_eq!(
                    (value_vt.next)(values.cast(), 2, out, usize::MAX as *mut _),
                    E_INVALIDARG
                );
                assert_eq!(rows, [0xac; 82]);
                assert_eq!((value_vt.next)(values.cast(), 2, out, &mut count), S_OK);
                assert_eq!(count, 2);
                com_call_release(values);
                assert_eq!((rows[0], rows[81]), (0xac, 0xac));
                let [plain, app] = out.cast::<[TF_PROPERTYVAL; 2]>().read_unaligned();
                assert_eq!(plain.guid_id, GUID_PROP_INPUTSCOPE);
                assert_eq!(app.guid_id, GUID_PROP_INPUTSCOPE);
                assert_eq!(plain.var_value, [0; 24]);
                assert_eq!(
                    app.var_value.as_ptr().cast::<u16>().read_unaligned(),
                    if present { VT_UNKNOWN } else { VT_EMPTY }
                );
                app.var_value
                    .as_ptr()
                    .add(8)
                    .cast::<*mut ScopeObj>()
                    .read_unaligned()
            };
            let get = || {
                let mut raw = [0xcdu8; 26];
                let var = raw.as_mut_ptr().add(1);
                let hr =
                    (prop_vt.get_value)(property.cast::<PropertyObj>(), ec, ptr::null_mut(), var);
                assert_eq!((raw[0], raw[25]), (0xcd, 0xcd));
                if hr == S_FALSE {
                    assert_eq!(var.cast::<u16>().read_unaligned(), VT_EMPTY);
                    return ptr::null_mut();
                }
                assert_eq!(hr, S_OK);
                assert_eq!(var.cast::<u16>().read_unaligned(), VT_UNKNOWN);
                var.add(8).cast::<*mut ScopeObj>().read_unaligned()
            };

            let xml = "<inputscope>語</inputscope>";
            let mut unaligned = vec![0xab];
            for unit in to_wide_z(xml) {
                unaligned.extend_from_slice(&unit.to_le_bytes());
            }
            assert_eq!(set_xml(hwnd, unaligned.as_ptr().add(1).cast()), S_OK);
            unaligned.fill(0);
            assert!(get().is_null());
            assert!(tracked_scope(false).is_null());
            let mut prev = ptr::null_mut();
            assert_eq!((tm_vt.associate_focus)(tm, hwnd, dm, &mut prev), S_OK);
            assert!(prev.is_null());
            assert_eq!(set_xml(hwnd, ptr::null()), E_INVALIDARG);
            let raw_hwnd = hwnd as usize;
            assert_eq!(
                std::thread::spawn(move || { SetInputScope(raw_hwnd as HWND, 57) })
                    .join()
                    .unwrap(),
                E_INVALIDARG
            );
            let first = get();
            assert!(!first.is_null());
            check_ids(first, &[IS_XML]);
            let retained = tracked_scope(true);
            assert!(!retained.is_null());
            check_ids(retained, &[IS_XML]);
            // Another context can use the same numeric edit cookie. Its
            // range must never select this context's application property.
            let (mut other, mut cookie) = (ptr::null_mut(), 0);
            assert_eq!(
                (dm_vt.create_context)(dm, client, 0, ptr::null_mut(), &mut other, &mut cookie),
                S_OK
            );
            assert_eq!((dm_vt.push)(dm, other), S_OK);
            let mut foreign = ptr::null_mut();
            assert_eq!((ctx_vt.get_start)(other, cookie, &mut foreign), S_OK);
            let mut variant = [0xabu8; 24];
            let out = variant.as_mut_ptr();
            for (edit, range, error) in [
                (ec ^ 0x4000_0000, ptr::null_mut(), TF_E_NOLOCK),
                (ec, usize::MAX as *mut _, E_INVALIDARG),
                (ec, foreign, E_INVALIDARG),
            ] {
                let mut ranges = foreign;
                assert_eq!(
                    (prop_vt.get_value)(property.cast(), edit, range, out),
                    error
                );
                assert_eq!(variant, [0; 24]);
                assert_eq!(
                    (tracked_vt.get_value)(tracked.cast(), edit, range, out),
                    error
                );
                assert_eq!(variant, [0; 24]);
                assert_eq!(
                    (prop_vt.enum_ranges)(property.cast(), edit, &mut ranges, range),
                    error
                );
                assert!(ranges.is_null());
                assert_eq!(
                    (tracked_vt.enum_ranges)(tracked.cast(), edit, &mut ranges, range),
                    error
                );
                assert!(ranges.is_null());
            }
            com_call_release(foreign);
            assert_eq!((dm_vt.pop)(dm, 0), S_OK);
            assert_eq!(com_call_release(other), 0);
            assert_eq!((dm_vt.pop)(dm, TF_POPF_ALL), S_OK);
            assert!(get().is_null());
            assert!(tracked_scope(false).is_null());
            let mut detached = property;
            assert_eq!(
                (ctx_vt.get_app_property)(ctx, keys[0], &mut detached),
                TF_E_DISCONNECTED
            );
            assert!(detached.is_null());
            assert_eq!(
                (ctx_vt.track_properties)(ctx, ptr::null(), 0, keys.as_ptr(), 1, &mut detached),
                TF_E_DISCONNECTED
            );
            assert!(detached.is_null());
            assert_eq!((dm_vt.push)(dm, ctx), S_OK);
            let restored = get();
            assert!(!restored.is_null());
            check_ids(restored, &[IS_XML]);
            assert_eq!((VTABLE.release)(restored), 0);
            let mut queried = ptr::null_mut();
            assert_eq!(
                (VTABLE.qi)(first, guid_as_ptr(&IID_INPUT_SCOPE), &mut queried),
                S_OK
            );
            assert_eq!(queried, first.cast());
            com_call_release(queried);

            let mut ids = [0xacu8; 5];
            ids[1..].copy_from_slice(&57i32.to_le_bytes());
            let phrase = to_wide_z("two words");
            let phrases = [phrase.as_ptr()];
            assert_eq!(
                SetInputScopes(
                    hwnd,
                    ids.as_ptr().add(1).cast(),
                    1,
                    phrases.as_ptr(),
                    1,
                    to_wide_z("[A-Z]+").as_ptr(),
                    to_wide_z("<grammar/>").as_ptr(),
                ),
                S_OK
            );
            assert_eq!(
                SetInputScopes(
                    hwnd,
                    ptr::null(),
                    0,
                    ptr::null(),
                    1,
                    ptr::null(),
                    ptr::null(),
                ),
                E_INVALIDARG
            );
            let second = get();
            assert!(!second.is_null());
            check_ids(second, &[57, IS_PHRASELIST, IS_REGULAREXPRESSION, IS_SRGS]);
            let tracked_second = tracked_scope(true);
            check_ids(
                tracked_second,
                &[57, IS_PHRASELIST, IS_REGULAREXPRESSION, IS_SRGS],
            );
            assert_eq!((VTABLE.release)(tracked_second), 0);
            let mut value = ptr::null_mut();
            assert_eq!((VTABLE.get_xml)(first, &mut value), S_OK);
            check_bstr(value, xml);
            assert_eq!((VTABLE.get_xml)(second, &mut value), S_FALSE);
            assert!(value.is_null());
            assert_eq!((VTABLE.get_regex)(second, &mut value), S_OK);
            check_bstr(value, "[A-Z]+");
            assert_eq!((VTABLE.get_srgs)(second, &mut value), S_OK);
            check_bstr(value, "<grammar/>");
            let (mut words, mut n) = (ptr::null_mut(), 0);
            assert_eq!((VTABLE.get_phrase)(second, &mut words, &mut n), S_OK);
            assert_eq!(n, 1);
            check_bstr(words.read_unaligned(), "two words");
            CoTaskMemFree(words.cast());
            assert_eq!(SetInputScope(hwnd, IS_DEFAULT), S_OK);
            assert!(get().is_null());
            assert!(tracked_scope(false).is_null());
            assert_eq!((VTABLE.get_xml)(retained, &mut value), S_OK);
            check_bstr(value, xml);
            assert_eq!((VTABLE.release)(retained), 0);
            assert_eq!((VTABLE.release)(first), 0);
            assert_eq!((VTABLE.release)(second), 0);

            assert_eq!(
                (tm_vt.associate_focus)(tm, hwnd, ptr::null_mut(), &mut prev),
                S_OK
            );
            assert_eq!(prev, dm);
            com_call_release(prev);
            assert_ne!(DestroyWindow(hwnd), 0);
            assert_eq!(SetInputScope(hwnd, 57), E_INVALIDARG);
            com_call_release(property);
            com_call_release(tracked);
            assert_eq!((dm_vt.pop)(dm, TF_POPF_ALL), S_OK);
            com_call_release(ctx);
            com_call_release(dm);
            assert_eq!((tm_vt.deactivate)(tm), S_OK);
            com_call_release(tm);
        }
    }
}
