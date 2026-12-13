//! In-process UI Automation pattern handles and provider dispatch.
//!
//! Win64 declarations follow Microsoft UIAutomationCoreApi.h. Pattern
//! identifiers and provider vtable order follow Wine 12.0-rc2
//! include/{uiautomationclient,uiautomationcore}.idl (Copyright 2012
//! Jacek Caban for CodeWeavers). SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Handles are capabilities for retained COM interfaces. A node and each
//! of its patterns may be released independently. An in-flight call holds
//! its own Arc, including when a provider disconnects itself or recursively
//! releases the pattern during a callback.

use super::{
    guid, publish_node, snapshot, Guid, ProviderRef, UiaNode, Variant, NEXT_NODE_HANDLE,
    UIA_E_ELEMENTNOTAVAILABLE, VT_UNKNOWN,
};
use crate::com::{com_call_qi, ComPtr};
use crate::misc::combase::interface::method;
use crate::misc::oleaut32::{self, marshal::check};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex};

mod text;
pub use text::*;

pub(super) const VT_I8: u16 = 20;
const TEXT_RANGE: i32 = -1;
const RANGE_IID: Guid = guid("5347ad7b-c355-46f8-aff5-909033582f63");
const FRAGMENT: Guid = guid("f7063da8-8359-439c-9297-bbc5299a7d87");
const UIA_E_NOTSUPPORTED: HRESULT = 0x8004_0204u32 as i32;
const PATTERNS: &[(i32, Guid)] = &[
    (10000, guid("54fcb24b-e18e-47a2-b4d3-eccbe77599a2")), // Invoke
    (10001, guid("fb8b03af-3bdf-48d4-bd36-1a65793be168")), // Selection
    (10002, guid("c7935180-6fb3-4201-b174-7df73adbf64a")), // Value
    (10003, guid("36dc7aef-33e6-4691-afe1-2be7274b3d33")), // RangeValue
    (10004, guid("b38b8077-1fc3-42a5-8cae-d40c2215055a")), // Scroll
    (10005, guid("d847d3a5-cab0-4a98-8c32-ecb45c59ad24")), // ExpandCollapse
    (10006, guid("b17d6187-0907-464b-a168-0ef17a1572b1")), // Grid
    (10007, guid("d02541f1-fb81-4d64-ae32-f520f8a6dbd1")), // GridItem
    (10008, guid("6278cab1-b556-4a1a-b4e0-418acc523201")), // MultipleView
    (10009, guid("987df77b-db06-4d77-8f8a-86a9c3bb90b9")), // Window
    (10010, guid("2acad808-b2d4-452d-a407-91ff1ad167b2")), // SelectionItem
    (10011, guid("159bc72c-4ad3-485e-9637-d7052edf0146")), // Dock
    (10012, guid("9c860395-97b3-490a-b52a-858cc22af166")), // Table
    (10013, guid("b9734fa6-771f-4d78-9c90-2517999349cd")), // TableItem
    (10014, guid("3589c92c-63f3-4367-99bb-ada653b77cf2")), // Text
    (10015, guid("56d00bd0-c4f4-433c-a836-1a52a57e0892")), // Toggle
    (10016, guid("6829ddc4-4f91-4ffa-b86f-bd3e2987cb4c")), // Transform
    (10017, guid("2360c714-4bf1-4b26-ba65-9b21316127eb")), // ScrollItem
    (10018, guid("e44c3566-915d-4070-99c6-047bff5a08f5")), // LegacyIAccessible
    (10019, guid("e747770b-39ce-4382-ab30-d8fb3f336f24")), // ItemContainer
    (10020, guid("cb98b665-2d35-4fac-ad35-f3c60d0c0b8b")), // VirtualizedItem
    (10021, guid("29db1a06-02ce-4cf7-9b42-565d4fab20ee")), // SynchronizedInput
    (10022, guid("3ad86ebd-f5ef-483d-bb18-b1042a475d64")), // ObjectModel
    (10023, guid("f95c7e80-bd63-4601-9782-445ebff011fc")), // Annotation
    (10024, guid("0dc5e6ed-3e16-4bf1-8f9a-a979878bc195")), // Text2
    (10025, guid("19b6b649-f5d7-4a6d-bdcb-129252be588a")), // Styles
    (10026, guid("6f6b5d35-5525-4f80-b758-85473832ffc7")), // Spreadsheet
    (10027, guid("eaed4660-7b3d-4879-a2e6-365ce603f3d0")), // SpreadsheetItem
    (10028, guid("4758742f-7ac2-460c-bc48-09fc09308a93")), // Transform2
    (10029, guid("4c2de2b9-c88f-4f88-a111-f1d336b7d1a9")), // TextChild
    (10030, guid("6aa7bbbb-7ff9-497d-904f-d20b897929d8")), // Drag
    (10031, guid("bae82bfd-358a-481c-85a0-d8b4d90a5d61")), // DropTarget
    (10032, guid("ea3605b4-3a05-400e-b5f9-4e91b40f6176")), // TextEdit
    (10033, guid("2062a28a-8c07-4b94-8e12-7037c622aeb8")), // CustomNavigation
];

type Hr<T> = Result<T, HRESULT>;

pub(super) unsafe fn read<T: Copy>(value: *const T) -> Hr<T> {
    check(value.cast(), size_of::<T>(), false).map_err(|_| E_INVALIDARG)?;
    Ok(value.read_unaligned())
}

// Used only for pure [out] pointers to POD scalars, handles and VARIANTs.
// Keep guest storage out of callback arguments until the operation succeeds.
pub(super) unsafe fn output<T>(out: *mut T) -> Hr<()> {
    check(out.cast(), size_of::<T>(), true).map_err(|_| E_INVALIDARG)?;
    out.cast::<u8>().write_bytes(0, size_of::<T>());
    Ok(())
}

pub(super) unsafe fn store<T>(out: *mut T, result: Hr<T>) -> HRESULT {
    match result {
        Ok(value) => {
            out.write_unaligned(value);
            S_OK
        }
        Err(hr) => hr,
    }
}

fn success(hr: HRESULT) -> Hr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

pub(super) unsafe fn validate_unknown(object: *mut c_void) -> Hr<()> {
    for slot in 0..3 {
        method(object, slot)?;
    }
    Ok(())
}

pub(super) unsafe fn query(object: *mut c_void, iid: &Guid) -> Hr<ComPtr> {
    method(object, 0)?;
    let mut result = null_mut();
    success(com_call_qi(object, iid, &mut result))?;
    if result.is_null() {
        return Err(E_NOINTERFACE);
    }
    method(result, 2)?;
    let owned = ComPtr::from_raw(result).ok_or(E_NOINTERFACE)?;
    validate_unknown(result)?;
    Ok(owned)
}

unsafe fn invoke(object: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    let target = match method(object, slot) {
        Ok(address) => address,
        Err(hr) => return hr,
    };
    let mut words = [0u64; 4];
    words[..args.len()].copy_from_slice(args);
    let [a, b, c, d] = words;
    crate::call_guest8(target, object as u64, a, b, c, d, 0, 0, 0) as HRESULT
}

// COM returns an already AddRef'd pointer. Adopt it only after checking
// Release. A successful null result represents e.g. a failed FindText match.
unsafe fn take_interface(raw: *mut c_void) -> Hr<Option<ComPtr>> {
    if raw.is_null() {
        return Ok(None);
    }
    method(raw, 2)?;
    let value = ComPtr::from_raw(raw).ok_or(E_NOINTERFACE)?;
    validate_unknown(raw)?;
    Ok(Some(value))
}

pub(super) struct Object {
    kind: i32,
    target: Arc<ProviderRef>,
    root: Arc<ProviderRef>,
}

impl Object {
    fn new(kind: i32, value: ComPtr, source: Option<&Arc<ProviderRef>>) -> Arc<Self> {
        let target = ProviderRef::owned(value.into_raw());
        let root = Arc::clone(source.unwrap_or(&target));
        Arc::new(Self { kind, target, root })
    }

    fn available(&self) -> Hr<()> {
        if self.target.disconnected() || self.root.disconnected() {
            Err(UIA_E_ELEMENTNOTAVAILABLE)
        } else {
            Ok(())
        }
    }

    fn supports(&self, kind: i32) -> bool {
        self.kind == kind || matches!((self.kind, kind), (10024 | 10032, 10014) | (10028, 10016))
    }

    unsafe fn call(&self, slot: usize, args: &[u64]) -> HRESULT {
        if let Err(hr) = self.available() {
            return hr;
        }
        invoke(self.target.0, slot, args)
    }
}

static OBJECTS: LazyLock<Mutex<HashMap<usize, Arc<Object>>>> = LazyLock::new(Default::default);

fn publish(object: Arc<Object>) -> Hr<HANDLE> {
    let mut table = OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    object.available()?;
    table.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    let handle = NEXT_NODE_HANDLE.fetch_add(1, Ordering::Relaxed);
    table.insert(handle, object);
    Ok(handle as HANDLE)
}

fn lookup(handle: HANDLE) -> Hr<Arc<Object>> {
    let table = OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    let entry = table.get(&(handle as usize)).ok_or(E_INVALIDARG)?;
    entry.available()?;
    Ok(Arc::clone(entry))
}

fn get(handle: HANDLE, kind: i32) -> Hr<Arc<Object>> {
    let object = lookup(handle)?;
    if !object.supports(kind) {
        return Err(E_INVALIDARG);
    }
    Ok(object)
}

fn release(handle: HANDLE, range: bool) -> BOOL {
    let removed = {
        let mut table = OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
        let id = handle as usize;
        if !table
            .get(&id)
            .is_some_and(|obj| (obj.kind == TEXT_RANGE) == range)
        {
            return FALSE;
        }
        table.remove(&id)
    };
    drop(removed);
    TRUE
}

pub unsafe extern "win64" fn UiaPatternRelease(handle: HANDLE) -> BOOL {
    release(handle, false)
}

pub unsafe extern "win64" fn UiaTextRangeRelease(handle: HANDLE) -> BOOL {
    release(handle, true)
}

pub(super) fn pattern_iid(kind: i32) -> Hr<&'static Guid> {
    PATTERNS
        .iter()
        .find_map(|(id, iid)| (*id == kind).then_some(iid))
        .ok_or(E_INVALIDARG)
}

pub(super) unsafe fn acquire(node: &UiaNode, kind: i32) -> Hr<Option<Arc<Object>>> {
    let iid = pattern_iid(kind)?;
    if node.unavailable() {
        return Err(UIA_E_ELEMENTNOTAVAILABLE);
    }
    let Some(provider) = &node.provider else {
        return Ok(None);
    };
    let mut raw = null_mut();
    // IRawElementProviderSimple::GetPatternProvider returns IUnknown, not
    // necessarily the interface pointer for this control pattern.
    success(invoke(
        provider.0,
        4,
        &[kind as u64, &mut raw as *mut _ as u64],
    ))?;
    let Some(unknown) = take_interface(raw)? else {
        return Ok(None);
    };
    let value = query(unknown.as_ptr(), iid)?;
    let object = Object::new(kind, value, Some(provider));
    object.available()?;
    Ok(Some(object))
}

pub unsafe extern "win64" fn UiaGetPatternProvider(
    node: HANDLE,
    kind: i32,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let result = snapshot(node)
        .and_then(|node| acquire(&node, kind))
        .and_then(|object| object.map_or(Ok(null_mut()), publish));
    store(out, result)
}

unsafe fn variant_handle(value: Variant, range: bool) -> Hr<HANDLE> {
    match value.vt {
        VT_I8 | VT_UNKNOWN if value.val1 == 0 => Ok(null_mut()),
        VT_I8 => {
            let object = lookup(value.val1 as HANDLE)?;
            if (object.kind == TEXT_RANGE) != range {
                return Err(E_INVALIDARG);
            }
            publish(object)
        }
        VT_UNKNOWN => {
            let unknown = value.val1 as *mut c_void;
            validate_unknown(unknown)?;
            if range {
                let value = query(unknown, &RANGE_IID)?;
                return publish(Object::new(TEXT_RANGE, value, None));
            }
            for (kind, iid) in PATTERNS {
                match query(unknown, iid) {
                    Ok(value) => return publish(Object::new(*kind, value, None)),
                    Err(E_NOINTERFACE) => (),
                    Err(hr) => return Err(hr),
                }
            }
            Err(E_NOINTERFACE)
        }
        _ => Err(E_INVALIDARG),
    }
}

pub unsafe extern "win64" fn UiaHPatternObjectFromVariant(
    value: *const Variant,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    store(out, read(value).and_then(|v| variant_handle(v, false)))
}

pub unsafe extern "win64" fn UiaHTextRangeFromVariant(
    value: *const Variant,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    store(out, read(value).and_then(|v| variant_handle(v, true)))
}

pub unsafe extern "win64" fn UiaGetErrorDescription(description: *mut *mut u16) -> BOOL {
    if output(description).is_err() {
        return FALSE;
    }
    let mut raw = null_mut();
    if oleaut32::GetErrorInfo(0, &mut raw) != S_OK {
        return FALSE;
    }
    let Ok(Some(info)) = take_interface(raw) else {
        return FALSE;
    };
    let mut text: *mut u16 = null_mut();
    // IErrorInfo::GetDescription transfers a BSTR to the client.
    let hr = invoke(info.as_ptr(), 5, &[&mut text as *mut _ as u64]);
    if hr < 0 || text.is_null() {
        return FALSE;
    }
    description.write_unaligned(text);
    TRUE
}

pub unsafe extern "win64" fn UiaSetFocus(handle: HANDLE) -> HRESULT {
    let node = match snapshot(handle) {
        Ok(node) => node,
        Err(hr) => return hr,
    };
    if let Some(provider) = &node.provider {
        match query(provider.0, &FRAGMENT) {
            Ok(fragment) => return invoke(fragment.as_ptr(), 7, &[]),
            Err(E_NOINTERFACE) => (),
            Err(hr) => return hr,
        }
    }
    if node.hwnd.is_null() {
        return UIA_E_NOTSUPPORTED;
    }
    if super::IsWindow(node.hwnd) == FALSE {
        return UIA_E_ELEMENTNOTAVAILABLE;
    }
    use crate::user32::input::{GetFocus, SetFocus};
    SetFocus(node.hwnd);
    if GetFocus() == node.hwnd {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe fn direct(handle: HANDLE, kind: i32, slot: usize, args: &[u64]) -> HRESULT {
    match get(handle, kind) {
        Ok(object) => object.call(slot, args),
        Err(hr) => hr,
    }
}

// Stage the provider's [out] parameter locally. A failed callback may
// have written garbage. Do not expose it or treat it as an owned value.
unsafe fn with_output<T: Copy>(object: &Object, slot: usize, args: &[u64], initial: T) -> Hr<T> {
    let mut words = [0u64; 4];
    words[..args.len()].copy_from_slice(args);
    let mut value = initial;
    words[args.len()] = &mut value as *mut T as u64;
    success(object.call(slot, &words))?;
    Ok(value)
}

unsafe fn scalar<T: Copy + Default>(
    handle: HANDLE,
    kind: i32,
    slot: usize,
    args: &[u64],
    out: *mut T,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let value = get(handle, kind).and_then(|obj| with_output(&obj, slot, args, T::default()));
    store(out, value)
}

unsafe fn node_result(object: &Object, slot: usize, args: &[u64]) -> Hr<HANDLE> {
    let raw = with_output(object, slot, args, null_mut::<c_void>())?;
    let Some(provider) = take_interface(raw)? else {
        return Ok(null_mut());
    };
    object.available()?;
    publish_node(UiaNode {
        hwnd: null_mut(),
        provider: Some(ProviderRef::owned(provider.into_raw())),
        disconnected: false,
    })
}

unsafe fn set_value(handle: HANDLE, kind: i32, slot: usize, value: *const u16) -> HRESULT {
    if read(value).is_err() {
        return E_INVALIDARG;
    }
    direct(handle, kind, slot, &[value as u64])
}

pub unsafe extern "win64" fn DockPattern_SetDockPosition(handle: HANDLE, position: i32) -> HRESULT {
    if !(0..=5).contains(&position) {
        return E_INVALIDARG;
    }
    direct(handle, 10011, 3, &[position as u64])
}

pub unsafe extern "win64" fn ExpandCollapsePattern_Expand(handle: HANDLE) -> HRESULT {
    direct(handle, 10005, 3, &[])
}

pub unsafe extern "win64" fn ExpandCollapsePattern_Collapse(handle: HANDLE) -> HRESULT {
    direct(handle, 10005, 4, &[])
}

pub unsafe extern "win64" fn GridPattern_GetItem(
    handle: HANDLE,
    row: i32,
    column: i32,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() || row < 0 || column < 0 {
        return E_INVALIDARG;
    }
    let result =
        get(handle, 10006).and_then(|obj| node_result(&obj, 3, &[row as u64, column as u64]));
    store(out, result)
}

pub unsafe extern "win64" fn InvokePattern_Invoke(handle: HANDLE) -> HRESULT {
    direct(handle, 10000, 3, &[])
}

// Win64 passes 24-byte VARIANTs by reference to a 16-byte-aligned copy.
#[repr(align(16))]
struct ByValue(Variant);

pub unsafe extern "win64" fn ItemContainerPattern_FindItemByProperty(
    handle: HANDLE,
    after: HANDLE,
    property: i32,
    value: *const Variant,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let result = (|| {
        let value = ByValue(read(value)?);
        let obj = get(handle, 10019)?;
        let start = if after.is_null() {
            None
        } else {
            Some(snapshot(after)?.provider.ok_or(E_INVALIDARG)?)
        };
        let raw = start.as_ref().map_or(null_mut(), |p| p.0);
        node_result(
            &obj,
            3,
            &[
                raw as u64,
                property as u32 as u64,
                &value.0 as *const _ as u64,
            ],
        )
    })();
    store(out, result)
}

pub unsafe extern "win64" fn LegacyIAccessiblePattern_Select(
    handle: HANDLE,
    flags: i32,
) -> HRESULT {
    direct(handle, 10018, 3, &[flags as u32 as u64])
}

pub unsafe extern "win64" fn LegacyIAccessiblePattern_DoDefaultAction(handle: HANDLE) -> HRESULT {
    direct(handle, 10018, 4, &[])
}

pub unsafe extern "win64" fn LegacyIAccessiblePattern_SetValue(
    handle: HANDLE,
    value: *const u16,
) -> HRESULT {
    set_value(handle, 10018, 5, value)
}

pub unsafe extern "win64" fn LegacyIAccessiblePattern_GetIAccessible(
    handle: HANDLE,
    out: *mut *mut c_void,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let result = get(handle, 10018).and_then(|obj| {
        let raw = with_output(&obj, 6, &[], null_mut())?;
        Ok(take_interface(raw)?.map_or(null_mut(), ComPtr::into_raw))
    });
    store(out, result)
}

pub unsafe extern "win64" fn MultipleViewPattern_GetViewName(
    handle: HANDLE,
    view: i32,
    out: *mut *mut u16,
) -> HRESULT {
    scalar(handle, 10008, 3, &[view as u32 as u64], out)
}

pub unsafe extern "win64" fn MultipleViewPattern_SetCurrentView(
    handle: HANDLE,
    view: i32,
) -> HRESULT {
    direct(handle, 10008, 4, &[view as u32 as u64])
}

pub unsafe extern "win64" fn ScrollItemPattern_ScrollIntoView(handle: HANDLE) -> HRESULT {
    direct(handle, 10017, 3, &[])
}

pub unsafe extern "win64" fn ScrollPattern_Scroll(
    handle: HANDLE,
    horizontal: i32,
    vertical: i32,
) -> HRESULT {
    if !(0..=4).contains(&horizontal) || !(0..=4).contains(&vertical) {
        return E_INVALIDARG;
    }
    direct(handle, 10004, 3, &[horizontal as u64, vertical as u64])
}

pub unsafe extern "win64" fn SelectionItemPattern_Select(handle: HANDLE) -> HRESULT {
    direct(handle, 10010, 3, &[])
}

pub unsafe extern "win64" fn SelectionItemPattern_AddToSelection(handle: HANDLE) -> HRESULT {
    direct(handle, 10010, 4, &[])
}

pub unsafe extern "win64" fn SelectionItemPattern_RemoveFromSelection(handle: HANDLE) -> HRESULT {
    direct(handle, 10010, 5, &[])
}

pub unsafe extern "win64" fn SynchronizedInputPattern_StartListening(
    handle: HANDLE,
    input_type: i32,
) -> HRESULT {
    if !matches!(input_type, 1 | 2 | 4 | 8 | 16 | 32) {
        return E_INVALIDARG;
    }
    direct(handle, 10021, 3, &[input_type as u64])
}

pub unsafe extern "win64" fn SynchronizedInputPattern_Cancel(handle: HANDLE) -> HRESULT {
    direct(handle, 10021, 4, &[])
}

pub unsafe extern "win64" fn TogglePattern_Toggle(handle: HANDLE) -> HRESULT {
    direct(handle, 10015, 3, &[])
}

pub unsafe extern "win64" fn ValuePattern_SetValue(handle: HANDLE, value: *const u16) -> HRESULT {
    set_value(handle, 10002, 3, value)
}

pub unsafe extern "win64" fn VirtualizedItemPattern_Realize(handle: HANDLE) -> HRESULT {
    direct(handle, 10020, 3, &[])
}

pub unsafe extern "win64" fn WindowPattern_SetWindowVisualState(
    handle: HANDLE,
    state: i32,
) -> HRESULT {
    if !(0..=2).contains(&state) {
        return E_INVALIDARG;
    }
    direct(handle, 10009, 3, &[state as u64])
}

pub unsafe extern "win64" fn WindowPattern_Close(handle: HANDLE) -> HRESULT {
    direct(handle, 10009, 4, &[])
}

pub unsafe extern "win64" fn WindowPattern_WaitForInputIdle(
    handle: HANDLE,
    milliseconds: i32,
    out: *mut BOOL,
) -> HRESULT {
    scalar(handle, 10009, 5, &[milliseconds as u32 as u64], out)
}

// Positional XMM1 and XMM2 carry the doubles on both edges of the bridge.
// The fourth integer argument is used by ElementProviderFromPoint only.
pub(super) unsafe fn doubles(
    object: *mut c_void,
    slot: usize,
    first: f64,
    second: f64,
    fourth: u64,
) -> HRESULT {
    let address = match method(object, slot) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if !cfg!(target_arch = "x86_64")
        && !crate::has_guest_xmm_dispatcher()
        && crate::unwind::is_validated_guest_callback_target(address)
    {
        return E_NOTIMPL;
    }
    let (x, y) = (first.to_bits(), second.to_bits());
    crate::call_guest8_xmm(
        address,
        object as u64,
        x,
        y,
        fourth,
        0,
        0,
        0,
        0,
        [0, x as u128, y as u128, 0],
    )
    .0 as HRESULT
}

unsafe fn floating(handle: HANDLE, kind: i32, slot: usize, x: f64, y: f64) -> HRESULT {
    match get(handle, kind) {
        Ok(object) => doubles(object.target.0, slot, x, y, 0),
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn set_range(handle: HANDLE, value: f64) -> HRESULT {
    floating(handle, 10003, 3, value, 0.0)
}
crate::win64_bridge!(fn set_range(HANDLE, f64) -> HRESULT);

pub(super) unsafe extern "win64" fn set_percent(handle: HANDLE, x: f64, y: f64) -> HRESULT {
    if [x, y]
        .iter()
        .any(|v| *v != -1.0 && !(0.0..=100.0).contains(v))
    {
        return E_INVALIDARG;
    }
    floating(handle, 10004, 4, x, y)
}
crate::win64_bridge!(fn set_percent(HANDLE, f64, f64) -> HRESULT);

pub(super) unsafe extern "win64" fn move_to(handle: HANDLE, x: f64, y: f64) -> HRESULT {
    floating(handle, 10016, 3, x, y)
}
crate::win64_bridge!(fn move_to(HANDLE, f64, f64) -> HRESULT);

pub(super) unsafe extern "win64" fn resize(handle: HANDLE, width: f64, height: f64) -> HRESULT {
    floating(handle, 10016, 4, width, height)
}
crate::win64_bridge!(fn resize(HANDLE, f64, f64) -> HRESULT);

pub(super) unsafe extern "win64" fn rotate(handle: HANDLE, degrees: f64) -> HRESULT {
    floating(handle, 10016, 5, degrees, 0.0)
}
crate::win64_bridge!(fn rotate(HANDLE, f64) -> HRESULT);

// A cache column represents exactly one pattern even if the provider
// implements several interfaces. Its IUnknown exposes only that pattern.
unsafe extern "win64" fn cached_qi(
    this: *mut crate::com::ComObj<Arc<Object>>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if output(out).is_err() {
        return E_POINTER;
    }
    let Ok(id) = read(iid) else { return E_POINTER };
    if id == crate::com::IID_IUnknown {
        return crate::com::qi_helper(this, iid, out, &[]);
    }
    let object = crate::com::ComObj::inner(this);
    if pattern_iid(object.kind) != Ok(&id) {
        return E_NOINTERFACE;
    }
    if let Err(hr) = object.available() {
        return hr;
    }
    store(out, query(object.target.0, &id).map(ComPtr::into_raw))
}

pub(super) unsafe fn cached(object: Arc<Object>) -> *mut c_void {
    use crate::com::{com_add_ref, com_release, ComObj};
    static TABLE: std::sync::OnceLock<[usize; 3]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        crate::com::register_vtable([
            cached_qi as *const () as usize,
            com_add_ref::<Arc<Object>> as *const () as usize,
            com_release::<Arc<Object>> as *const () as usize,
        ])
    });
    ComObj::new(table.as_ptr(), object).cast()
}

#[cfg(test)]
mod tests;
