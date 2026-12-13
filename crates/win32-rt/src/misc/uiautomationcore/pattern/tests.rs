use super::*;
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, qi_helper, register_vtable,
    ComObj, IID_IUnknown,
};
use crate::misc::oleaut32::{
    SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetVartype,
    SafeArrayPutElement, SysFreeString, SysStringLen, VariantClear,
};
use crate::misc::uiautomationcore::{
    UiaDisconnectProvider, UiaGetUpdatedCache, UiaNodeFromProvider, UiaNodeRelease,
    IID_IRAW_ELEMENT_PROVIDER_SIMPLE,
};
use std::cell::Cell;

#[derive(Default)]
struct State {
    iid: Guid,
    pattern: *mut c_void,
    calls: Cell<usize>,
    release: Cell<HANDLE>,
    coordinates: Cell<[f64; 2]>,
}

type Obj = *mut ComObj<State>;

unsafe extern "win64" fn qi(this: Obj, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let requested = iid.read_unaligned();
    let own = ComObj::inner(this).iid;
    if requested != own && requested != IID_IUnknown {
        out.write_unaligned(null_mut());
        return E_NOINTERFACE;
    }
    qi_helper(this, iid, out, &[own])
}

fn vtable() -> [usize; 21] {
    let mut table = [0; 21];
    table[0] = qi as *const () as usize;
    table[1] = com_add_ref::<State> as *const () as usize;
    table[2] = com_release::<State> as *const () as usize;
    table
}

fn object(table: &[usize; 21], iid: Guid, pattern: *mut c_void) -> Obj {
    ComObj::new(
        table.as_ptr(),
        State {
            iid,
            pattern,
            ..State::default()
        },
    )
}

fn variant(vt: u16, ptr: *mut c_void) -> Variant {
    Variant {
        vt,
        r1: 0,
        r2: 0,
        r3: 0,
        val1: ptr as u64,
        val2: 0,
    }
}

unsafe extern "win64" fn get_pattern(this: Obj, kind: i32, out: *mut *mut c_void) -> HRESULT {
    let pattern = ComObj::inner(this).pattern;
    if kind == 10000 {
        com_call_add_ref(pattern);
        out.write_unaligned(pattern);
    } else {
        out.write_unaligned(null_mut());
    }
    S_OK
}

unsafe extern "win64" fn get_property(_this: Obj, kind: i32, out: *mut Variant) -> HRESULT {
    out.write_unaligned(Variant {
        vt: 3,
        r1: 0,
        r2: 0,
        r3: 0,
        val1: kind as u64,
        val2: 0,
    });
    S_OK
}

unsafe extern "win64" fn click(this: Obj) -> HRESULT {
    let state = ComObj::inner(this);
    let handle = state.release.replace(null_mut());
    if !handle.is_null() && UiaPatternRelease(handle) != TRUE {
        return E_FAIL;
    }
    state.calls.set(state.calls.get() + 1);
    S_OK
}

#[test]
fn provider_reentry_preserves_lifetimes_and_disconnect_invalidates_survivors() {
    unsafe {
        let mut action = vtable();
        action[3] = click as *const () as usize;
        let action = register_vtable(action);
        let invoke = object(&action, *pattern_iid(10000).unwrap(), null_mut());
        let mut provider = vtable();
        provider[4] = get_pattern as *const () as usize;
        provider[5] = get_property as *const () as usize;
        let provider = register_vtable(provider);
        let raw = object(&provider, IID_IRAW_ELEMENT_PROVIDER_SIMPLE, invoke.cast());
        let mut node = null_mut();
        assert_eq!(UiaNodeFromProvider(raw.cast(), &mut node), S_OK);
        let mut handle = 1usize as HANDLE;
        assert_eq!(UiaGetPatternProvider(node, 1, &mut handle), E_INVALIDARG);
        assert!(handle.is_null());
        assert_eq!(UiaGetPatternProvider(node, 10002, &mut handle), S_OK);
        assert!(handle.is_null());
        assert_eq!(UiaGetPatternProvider(node, 10000, &mut handle), S_OK);
        assert_eq!(ComObj::ref_count(invoke), 2);
        assert_eq!(TogglePattern_Toggle(handle), E_INVALIDARG);
        assert_eq!(UiaTextRangeRelease(handle), FALSE);
        assert_eq!(UiaNodeRelease(handle), FALSE);
        ComObj::inner(invoke).release.set(handle);
        assert_eq!(InvokePattern_Invoke(handle), S_OK);
        assert_eq!(ComObj::inner(invoke).calls.get(), 1);
        assert_eq!(UiaPatternRelease(handle), FALSE);
        assert_eq!(ComObj::ref_count(invoke), 1);

        // The cache stores an independent class-specific IUnknown.
        let property = 30001i32;
        let kind = 10000i32;
        let mut req = [
            0usize,
            1,
            &property as *const i32 as usize,
            1,
            &kind as *const i32 as usize,
            (1usize << 32) | 1,
        ];
        let mut data = null_mut();
        let mut tree = null_mut();
        assert_eq!(
            UiaGetUpdatedCache(
                node,
                req.as_mut_ptr().cast(),
                0,
                null_mut(),
                &mut data,
                &mut tree
            ),
            S_OK
        );
        assert_eq!(SysStringLen(tree), 2);
        SysFreeString(tree);
        let mut item = std::mem::zeroed::<Variant>();
        let ptr = (&mut item as *mut Variant).cast::<c_void>();
        assert_eq!(SafeArrayGetElement(data.cast(), [0, 1].as_ptr(), ptr), S_OK);
        assert_eq!((item.vt, item.val1), (3, 30001));
        assert_eq!(SafeArrayGetElement(data.cast(), [0, 2].as_ptr(), ptr), S_OK);
        assert_eq!(item.vt, VT_UNKNOWN);
        assert_eq!(UiaHPatternObjectFromVariant(&item, &mut handle), S_OK);
        assert_eq!(VariantClear(ptr.cast()), S_OK);
        assert_eq!(SafeArrayDestroy(data.cast()), S_OK);
        assert_eq!(InvokePattern_Invoke(handle), S_OK);
        assert_eq!(UiaPatternRelease(handle), TRUE);
        assert_eq!(ComObj::ref_count(invoke), 1);

        assert_eq!(UiaGetPatternProvider(node, 10000, &mut handle), S_OK);
        assert_eq!(UiaNodeRelease(node), TRUE);
        assert_eq!(ComObj::ref_count(raw), 2);
        assert_eq!(UiaDisconnectProvider(raw.cast()), S_OK);
        assert_eq!(InvokePattern_Invoke(handle), UIA_E_ELEMENTNOTAVAILABLE);
        assert_eq!(UiaPatternRelease(handle), TRUE);
        assert_eq!(com_release(raw), 0);
        assert_eq!(com_release(invoke), 0);
    }
}

unsafe extern "win64" fn capture_position(this: Obj, x: f64, y: f64) -> HRESULT {
    ComObj::inner(this).coordinates.set([x, y]);
    S_OK
}
crate::win64_bridge!(fn capture_position(Obj, f64, f64) -> HRESULT);

#[test]
fn move_preserves_positional_doubles_and_variant_handles_have_independent_ownership() {
    unsafe {
        let mut methods = vtable();
        methods[3] = crate::bridge_entry!(capture_position) as usize;
        let methods = register_vtable(methods);
        let raw = object(&methods, *pattern_iid(10016).unwrap(), null_mut());
        let mut bytes = [0xa5u8; 26];
        let var = bytes.as_mut_ptr().add(1).cast::<Variant>();
        var.write_unaligned(variant(VT_UNKNOWN, raw.cast()));
        let mut handle = null_mut();
        assert_eq!(UiaHPatternObjectFromVariant(var, &mut handle), S_OK);
        let mut second = null_mut();
        let numeric = variant(VT_I8, handle);
        assert_eq!(
            UiaHTextRangeFromVariant(&numeric, &mut second),
            E_INVALIDARG
        );
        assert_eq!(UiaHPatternObjectFromVariant(&numeric, &mut second), S_OK);
        assert_eq!(UiaPatternRelease(handle), TRUE);
        assert_eq!(UiaPatternRelease(handle), FALSE);
        let target = crate::lookup("uiautomationcore.dll", "TransformPattern_Move").unwrap();
        let x = -200.625f64;
        let y = 7.75f64;
        let (hr, _) = crate::call_guest8_xmm(
            target as usize,
            second as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            [0, x.to_bits() as u128, y.to_bits() as u128, 0],
        );
        assert_eq!(hr as HRESULT, S_OK);
        assert_eq!(ComObj::inner(raw).coordinates.get(), [x, y]);
        assert_eq!(UiaPatternRelease(second), TRUE);
        assert_eq!(com_release(raw), 0);
        assert_eq!((bytes[0], bytes[25]), (0xa5, 0xa5));
    }
}

unsafe extern "win64" fn clone_range(this: Obj, out: *mut Obj) -> HRESULT {
    ComObj::add_ref(this);
    out.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn compare_ends(
    this: Obj,
    a: i32,
    other: Obj,
    b: i32,
    out: *mut i32,
) -> HRESULT {
    if this != other {
        return E_FAIL;
    }
    out.write_unaligned(a - b);
    S_OK
}

unsafe extern "win64" fn get_selection(this: Obj, out: *mut *mut u8) -> HRESULT {
    let array = SafeArrayCreateVector(VT_UNKNOWN, -1, 1);
    if array.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = SafeArrayPutElement(array, &-1, ComObj::inner(this).pattern);
    if hr < 0 {
        SafeArrayDestroy(array);
        return hr;
    }
    out.write_unaligned(array);
    S_OK
}

unsafe extern "win64" fn move_unit(
    _this: Obj,
    endpoint: i32,
    unit: i32,
    count: i32,
    out: *mut i32,
) -> HRESULT {
    out.write_unaligned(count);
    if endpoint == 1 && unit == 2 {
        S_OK
    } else {
        E_FAIL
    }
}

#[test]
fn text_selection_moves_interface_ownership_and_stages_failed_results() {
    unsafe {
        let mut ranges = vtable();
        ranges[3] = clone_range as *const () as usize;
        ranges[5] = compare_ends as *const () as usize;
        ranges[14] = move_unit as *const () as usize;
        let ranges = register_vtable(ranges);
        let r = object(&ranges, RANGE_IID, null_mut());
        let mut text = vtable();
        text[3] = get_selection as *const () as usize;
        let text = register_vtable(text);
        let p = object(&text, *pattern_iid(10014).unwrap(), r.cast());
        let mut handle = null_mut();
        assert_eq!(
            UiaHPatternObjectFromVariant(&variant(VT_UNKNOWN, p.cast()), &mut handle),
            S_OK
        );
        let mut array = null_mut();
        assert_eq!(TextPattern_GetSelection(handle, &mut array), S_OK);
        let mut kind = 0;
        assert_eq!(SafeArrayGetVartype(array, &mut kind), S_OK);
        assert_eq!(kind, 12);
        let mut item = std::mem::zeroed::<Variant>();
        let ptr = (&mut item as *mut Variant).cast::<c_void>();
        assert_eq!(SafeArrayGetElement(array, &-1, ptr), S_OK);
        assert_eq!((item.vt, item.val1), (VT_UNKNOWN, r as u64));
        let mut selected = null_mut();
        assert_eq!(UiaHTextRangeFromVariant(&item, &mut selected), S_OK);
        assert_eq!(VariantClear(ptr.cast()), S_OK);
        assert_eq!(SafeArrayDestroy(array), S_OK);
        assert_eq!(ComObj::ref_count(r), 2);
        assert_eq!(UiaPatternRelease(handle), TRUE);
        assert_eq!(com_release(p), 0);
        let mut clone = null_mut();
        assert_eq!(TextRange_Clone(selected, &mut clone), S_OK);
        let mut count = 99;
        assert_eq!(
            TextRange_CompareEndpoints(selected, 0, clone, 1, &mut count),
            S_OK
        );
        assert_eq!(count, -1);
        assert_eq!(
            TextRange_MoveEndpointByUnit(clone, 1, 2, -9, &mut count),
            S_OK
        );
        assert_eq!(count, -9);
        assert_eq!(
            TextRange_MoveEndpointByUnit(clone, 0, 2, -7, &mut count),
            E_FAIL
        );
        assert_eq!(count, 0);
        assert_eq!(
            TextRange_CompareEndpoints(clone, 0, selected, 2, &mut count),
            E_INVALIDARG
        );
        assert_eq!(UiaPatternRelease(clone), FALSE);
        assert_eq!(UiaTextRangeRelease(clone), TRUE);
        assert_eq!(UiaTextRangeRelease(selected), TRUE);
        assert_eq!(UiaTextRangeRelease(selected), FALSE);
        assert_eq!(com_release(r), 0);
    }
}

#[test]
fn error_description_consumes_the_current_thread_error_info() {
    unsafe {
        let mut create = null_mut();
        assert_eq!(crate::misc::combase::CreateErrorInfo(&mut create), S_OK);
        let message = [b'a' as u16, b'b' as u16, 0];
        assert_eq!(invoke(create, 5, &[message.as_ptr() as u64]), S_OK);
        let iid = guid("1cf2b120-547d-101b-8e65-08002b2bd119");
        let error = query(create, &iid).unwrap();
        assert_eq!(oleaut32::SetErrorInfo(0, error.as_ptr()), S_OK);
        com_call_release(create);
        let mut text = null_mut();
        assert_eq!(UiaGetErrorDescription(&mut text), TRUE);
        assert_eq!(SysStringLen(text), 2);
        assert_eq!(text.read_unaligned(), b'a' as u16);
        SysFreeString(text);
        assert_eq!(UiaGetErrorDescription(&mut text), FALSE);
        assert!(text.is_null());
    }
}
