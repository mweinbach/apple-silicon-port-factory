// Ported from Wine 11.23 dlls/uiautomationcore/ (LGPL-2.1-or-later)
//! `uiautomationcore.dll`: Windows UI Automation (UIA) Core runtime.
//!
//! Implements:
//! - Reserved sentinel COM objects (`UiaGetReservedNotSupportedValue`,
//!   `UiaGetReservedMixedAttributeValue`)
//! - Host HWND provider (`UiaHostProviderFromHwnd` -> `IRawElementProviderSimple`),
//!   provider marshaling (`UiaReturnRawElementProvider`, `UiaHasServerSideProvider`,
//!   `UiaDisconnectProvider`, `UiaDisconnectAllProviders`, `UiaProviderFromIAccessible`)
//! - UIA node handles (`UiaNodeFromHandle`, `UiaNodeFromProvider`, `UiaNodeFromFocus`,
//!   `UiaGetRootNode`, `UiaNodeRelease`, `UiaGetPropertyValue`, `UiaGetRuntimeId`,
//!   `UiaHUiaNodeFromVariant`, `UiaNavigate`, `UiaFind`, `UiaGetUpdatedCache`)
//! - Event raising & listener management (`UiaClientsAreListening`, `UiaAddEvent`,
//!   `UiaRemoveEvent`, `UiaEventAddWindow`, `UiaEventRemoveWindow`,
//!   `UiaRaiseAutomationEvent`, `UiaRaiseAutomationPropertyChangedEvent`,
//!   `UiaRaiseStructureChangedEvent`, `UiaRaiseAsyncContentLoadedEvent`,
//!   `UiaRaiseNotificationEvent`, `UiaRaiseTextEditTextChangedEvent`,
//!   `UiaRaiseChangesEvent`)
//! - GUID-to-ID registry (`UiaLookupId` across Properties, Patterns, Events, ControlTypes)
//! - COM class factory (`DllGetClassObject` for `CLSID_CUIAutomation` / `CLSID_CUIAutomation8`).

use crate::com::{
    ComObj, Guid, IID_IClassFactory, IID_IUnknown, com_add_ref, com_call_add_ref,
    com_call_release, com_call_slot, guid, qi_helper, read_guid, register_vtbl_struct,
    write_null_out,
};
use crate::misc::oleacc::Variant;
use crate::misc::oleaut32::{SafeArrayAccessData, SafeArrayCreateVector, SafeArrayUnaccessData, SysAllocString};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, HWND, S_FALSE, S_OK, TRUE,
};
use crate::user32::window::{GetWindowTextW, IsWindow};
use crate::{Export, Ptr};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod cache;
use cache::from_point;
mod pattern;
use pattern::{move_to, resize, rotate, set_percent, set_range};
pub use pattern::{
    DockPattern_SetDockPosition, ExpandCollapsePattern_Collapse, ExpandCollapsePattern_Expand,
    GridPattern_GetItem, InvokePattern_Invoke, ItemContainerPattern_FindItemByProperty,
    LegacyIAccessiblePattern_DoDefaultAction, LegacyIAccessiblePattern_GetIAccessible, LegacyIAccessiblePattern_Select,
    LegacyIAccessiblePattern_SetValue, MultipleViewPattern_GetViewName, MultipleViewPattern_SetCurrentView,
    ScrollItemPattern_ScrollIntoView, ScrollPattern_Scroll, SelectionItemPattern_AddToSelection,
    SelectionItemPattern_RemoveFromSelection, SelectionItemPattern_Select, SynchronizedInputPattern_Cancel,
    SynchronizedInputPattern_StartListening, TextPattern_GetSelection, TextPattern_GetVisibleRanges,
    TextPattern_RangeFromChild, TextPattern_RangeFromPoint, TextPattern_get_DocumentRange,
    TextPattern_get_SupportedTextSelection, TextRange_AddToSelection, TextRange_Clone,
    TextRange_Compare, TextRange_CompareEndpoints, TextRange_ExpandToEnclosingUnit,
    TextRange_FindAttribute, TextRange_FindText, TextRange_GetAttributeValue,
    TextRange_GetBoundingRectangles, TextRange_GetChildren, TextRange_GetEnclosingElement,
    TextRange_GetText, TextRange_Move, TextRange_MoveEndpointByRange,
    TextRange_MoveEndpointByUnit, TextRange_RemoveFromSelection, TextRange_ScrollIntoView,
    TextRange_Select, TogglePattern_Toggle, UiaGetErrorDescription,
    UiaGetPatternProvider, UiaHPatternObjectFromVariant, UiaHTextRangeFromVariant,
    UiaPatternRelease, UiaSetFocus, UiaTextRangeRelease,
    ValuePattern_SetValue, VirtualizedItemPattern_Realize, WindowPattern_Close,
    WindowPattern_SetWindowVisualState, WindowPattern_WaitForInputIdle,
};
// @exports DockPattern_SetDockPosition ExpandCollapsePattern_Collapse ExpandCollapsePattern_Expand
// @exports GridPattern_GetItem InvokePattern_Invoke ItemContainerPattern_FindItemByProperty
// @exports LegacyIAccessiblePattern_DoDefaultAction LegacyIAccessiblePattern_GetIAccessible LegacyIAccessiblePattern_Select
// @exports LegacyIAccessiblePattern_SetValue MultipleViewPattern_GetViewName MultipleViewPattern_SetCurrentView
// @exports ScrollItemPattern_ScrollIntoView ScrollPattern_Scroll SelectionItemPattern_AddToSelection
// @exports SelectionItemPattern_RemoveFromSelection SelectionItemPattern_Select SynchronizedInputPattern_Cancel
// @exports SynchronizedInputPattern_StartListening TextPattern_GetSelection TextPattern_GetVisibleRanges
// @exports TextPattern_RangeFromChild TextPattern_RangeFromPoint TextPattern_get_DocumentRange
// @exports TextPattern_get_SupportedTextSelection TextRange_AddToSelection TextRange_Clone
// @exports TextRange_Compare TextRange_CompareEndpoints TextRange_ExpandToEnclosingUnit
// @exports TextRange_FindAttribute TextRange_FindText TextRange_GetAttributeValue
// @exports TextRange_GetBoundingRectangles TextRange_GetChildren TextRange_GetEnclosingElement
// @exports TextRange_GetText TextRange_Move TextRange_MoveEndpointByRange
// @exports TextRange_MoveEndpointByUnit TextRange_RemoveFromSelection TextRange_ScrollIntoView
// @exports TextRange_Select TogglePattern_Toggle UiaGetErrorDescription
// @exports UiaGetPatternProvider UiaHPatternObjectFromVariant UiaHTextRangeFromVariant
// @exports UiaPatternRelease UiaSetFocus UiaTextRangeRelease
// @exports ValuePattern_SetValue VirtualizedItemPattern_Realize WindowPattern_Close
// @exports WindowPattern_SetWindowVisualState WindowPattern_WaitForInputIdle

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// 1. UIA GUIDs, HRESULTs & constants
// ---------------------------------------------------------------------------

pub const IID_IRAW_ELEMENT_PROVIDER_SIMPLE: Guid = guid("d6dd68d1-86fd-4332-8666-9abedea2d24c");
pub const IID_IUI_AUTOMATION: Guid = guid("30cbe57d-d9d0-452a-ab13-7ac5ac4825ee");
pub const IID_IUI_AUTOMATION2: Guid = guid("34723aff-0c9d-49d0-9896-7ab52df8cd8a");
pub const CLSID_CUI_AUTOMATION: Guid = guid("ff48dba4-60ef-4201-aa87-54103eef594e");
pub const CLSID_CUI_AUTOMATION8: Guid = guid("e22ad333-b25f-460c-83d0-0581107395c9");

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const UIA_E_ELEMENTNOTAVAILABLE: HRESULT = 0x8004_0201u32 as i32;

const UIA_ROOT_OBJECT_ID: isize = -25;
const PROVIDER_OPTIONS_SERVER_SIDE_PROVIDER: i32 = 0x2;

const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_UNKNOWN: u16 = 13;

// Common Property IDs
const UIA_RUNTIME_ID_PROP: i32 = 30000;
const UIA_BOUNDING_RECT_PROP: i32 = 30001;
const UIA_PROCESS_ID_PROP: i32 = 30002;
const UIA_CONTROL_TYPE_PROP: i32 = 30003;
const UIA_LOCALIZED_CONTROL_TYPE_PROP: i32 = 30004;
const UIA_NAME_PROP: i32 = 30005;
const UIA_ACCELERATOR_KEY_PROP: i32 = 30006;
const UIA_ACCESS_KEY_PROP: i32 = 30007;
const UIA_HAS_KEYBOARD_FOCUS_PROP: i32 = 30008;
const UIA_IS_KEYBOARD_FOCUSABLE_PROP: i32 = 30009;
const UIA_IS_ENABLED_PROP: i32 = 30010;
const UIA_AUTOMATION_ID_PROP: i32 = 30011;
const UIA_CLASS_NAME_PROP: i32 = 30012;
const UIA_HELP_TEXT_PROP: i32 = 30013;
const UIA_CLICKABLE_POINT_PROP: i32 = 30014;
const UIA_CULTURE_PROP: i32 = 30015;
const UIA_IS_CONTROL_ELEMENT_PROP: i32 = 30016;
const UIA_IS_CONTENT_ELEMENT_PROP: i32 = 30017;
const UIA_LABELED_BY_PROP: i32 = 30018;
const UIA_IS_PASSWORD_PROP: i32 = 30019;
const UIA_NATIVE_WINDOW_HANDLE_PROP: i32 = 30020;
const UIA_ITEM_TYPE_PROP: i32 = 30021;
const UIA_IS_OFFSCREEN_PROP: i32 = 30022;
const UIA_ORIENTATION_PROP: i32 = 30023;
const UIA_FRAMEWORK_ID_PROP: i32 = 30024;
const UIA_IS_REQUIRED_FOR_FORM_PROP: i32 = 30025;
const UIA_ITEM_STATUS_PROP: i32 = 30026;
const UIA_VALUE_VALUE_PROP: i32 = 30045;
const UIA_VALUE_IS_READ_ONLY_PROP: i32 = 30046;
const UIA_PROVIDER_DESCRIPTION_PROP: i32 = 30107;

// AutomationIdentifierType enum
const ID_TYPE_PROPERTY: i32 = 0;
const ID_TYPE_PATTERN: i32 = 1;
const ID_TYPE_EVENT: i32 = 2;
const ID_TYPE_CONTROL_TYPE: i32 = 3;

// ---------------------------------------------------------------------------
// 2. Reserved sentinel COM singletons
// ---------------------------------------------------------------------------

#[repr(C)]
struct ReservedVtbl {
    qi: unsafe extern "win64" fn(*mut ReservedObj, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ReservedObj) -> u32,
    release: unsafe extern "win64" fn(*mut ReservedObj) -> u32,
}

#[repr(C)]
struct ReservedObj {
    vtbl: *const ReservedVtbl,
}

unsafe impl Send for ReservedObj {}
unsafe impl Sync for ReservedObj {}

unsafe extern "win64" fn reserved_qi(
    this: *mut ReservedObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown {
        std::ptr::write_unaligned(ppv, this.cast());
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn reserved_ref(_this: *mut ReservedObj) -> u32 {
    1
}

static RESERVED_VTBL: ReservedVtbl = ReservedVtbl {
    qi: reserved_qi,
    add_ref: reserved_ref,
    release: reserved_ref,
};

fn reserved_not_supported_ptr() -> *mut c_void {
    static OBJ: OnceLock<Box<ReservedObj>> = OnceLock::new();
    let r = OBJ.get_or_init(|| {
        register_vtbl_struct(&RESERVED_VTBL);
        Box::new(ReservedObj { vtbl: &RESERVED_VTBL })
    });
    (&**r as *const ReservedObj).cast_mut().cast()
}

fn reserved_mixed_attribute_ptr() -> *mut c_void {
    static OBJ: OnceLock<Box<ReservedObj>> = OnceLock::new();
    let r = OBJ.get_or_init(|| {
        register_vtbl_struct(&RESERVED_VTBL);
        Box::new(ReservedObj { vtbl: &RESERVED_VTBL })
    });
    (&**r as *const ReservedObj).cast_mut().cast()
}

pub unsafe extern "win64" fn UiaGetReservedNotSupportedValue(value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, reserved_not_supported_ptr());
    S_OK
}

pub unsafe extern "win64" fn UiaGetReservedMixedAttributeValue(value: *mut *mut c_void) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, reserved_mixed_attribute_ptr());
    S_OK
}

// ---------------------------------------------------------------------------
// 3. HWND Host IRawElementProviderSimple COM object
// ---------------------------------------------------------------------------

struct HwndHostProvider {
    hwnd: HWND,
}

#[repr(C)]
struct RawElementProviderSimpleVtbl {
    qi: unsafe extern "win64" fn(*mut ComObj<HwndHostProvider>, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ComObj<HwndHostProvider>) -> u32,
    release: unsafe extern "win64" fn(*mut ComObj<HwndHostProvider>) -> u32,
    get_provider_options: unsafe extern "win64" fn(*mut ComObj<HwndHostProvider>, *mut i32) -> HRESULT,
    get_pattern_provider: unsafe extern "win64" fn(*mut ComObj<HwndHostProvider>, i32, *mut *mut c_void) -> HRESULT,
    get_property_value: unsafe extern "win64" fn(*mut ComObj<HwndHostProvider>, i32, *mut Variant) -> HRESULT,
    get_host_raw_element_provider: unsafe extern "win64" fn(*mut ComObj<HwndHostProvider>, *mut *mut c_void) -> HRESULT,
}

unsafe extern "win64" fn host_prov_qi(
    this: *mut ComObj<HwndHostProvider>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IRAW_ELEMENT_PROVIDER_SIMPLE])
}

unsafe extern "win64" fn host_prov_release(this: *mut ComObj<HwndHostProvider>) -> u32 {
    ComObj::release(this)
}

unsafe extern "win64" fn host_prov_get_options(
    _this: *mut ComObj<HwndHostProvider>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, PROVIDER_OPTIONS_SERVER_SIDE_PROVIDER);
    S_OK
}

unsafe extern "win64" fn host_prov_get_pattern(
    _this: *mut ComObj<HwndHostProvider>,
    _pattern_id: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    S_OK
}

unsafe extern "win64" fn host_prov_get_property(
    this: *mut ComObj<HwndHostProvider>,
    prop_id: i32,
    out: *mut Variant,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, Variant { vt: VT_EMPTY, r1: 0, r2: 0, r3: 0, val1: 0, val2: 0 });
    let hwnd = (*this).inner.hwnd;
    match prop_id {
        UIA_NATIVE_WINDOW_HANDLE_PROP => {
            std::ptr::write_unaligned(
                out,
                Variant { vt: VT_I4, r1: 0, r2: 0, r3: 0, val1: (hwnd as usize as u32) as u64, val2: 0 },
            );
        }
        UIA_PROVIDER_DESCRIPTION_PROP => {
            let w: Vec<u16> = "PortFactory: HWND Provider Proxy\0".encode_utf16().collect();
            let bstr = SysAllocString(w.as_ptr());
            std::ptr::write_unaligned(
                out,
                Variant { vt: VT_BSTR, r1: 0, r2: 0, r3: 0, val1: bstr as usize as u64, val2: 0 },
            );
        }
        UIA_NAME_PROP => {
            let mut buf = [0u16; 256];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n > 0 {
                let bstr = SysAllocString(buf.as_ptr());
                std::ptr::write_unaligned(
                    out,
                    Variant { vt: VT_BSTR, r1: 0, r2: 0, r3: 0, val1: bstr as usize as u64, val2: 0 },
                );
            }
        }
        _ => {}
    }
    S_OK
}

unsafe extern "win64" fn host_prov_get_host(
    _this: *mut ComObj<HwndHostProvider>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    S_OK
}

static HOST_PROV_VTBL: RawElementProviderSimpleVtbl = RawElementProviderSimpleVtbl {
    qi: host_prov_qi,
    add_ref: com_add_ref::<HwndHostProvider>,
    release: host_prov_release,
    get_provider_options: host_prov_get_options,
    get_pattern_provider: host_prov_get_pattern,
    get_property_value: host_prov_get_property,
    get_host_raw_element_provider: host_prov_get_host,
};

pub unsafe extern "win64" fn UiaHostProviderFromHwnd(
    hwnd: HWND,
    provider: *mut *mut c_void,
) -> HRESULT {
    if !provider.is_null() {
        write_null_out(provider);
    }
    if provider.is_null() || IsWindow(hwnd) == FALSE {
        return E_INVALIDARG;
    }
    register_vtbl_struct(&HOST_PROV_VTBL);
    let obj = ComObj::new(
        &HOST_PROV_VTBL as *const RawElementProviderSimpleVtbl as *const usize,
        HwndHostProvider { hwnd },
    );
    std::ptr::write_unaligned(provider, obj.cast());
    S_OK
}

// ---------------------------------------------------------------------------
// 4. Providers, Nodes & LRESULT tokens
// ---------------------------------------------------------------------------

/// Owned COM reference wrapper allowing `UiaGetPropertyValue` to keep a node's
/// provider alive via `Arc::clone` without invoking guest `IUnknown::AddRef`
/// while holding `nodes_table().lock()`.
struct ProviderRef(*mut c_void, Arc<AtomicBool>);

// All views of one live provider share a disconnect flag. A weak entry
// also covers the interval after a callback released the last node while
// an earlier lookup still owns a pattern, cache result or range.
type ProviderStates = Mutex<HashMap<usize, std::sync::Weak<AtomicBool>>>;
static STATES: std::sync::LazyLock<ProviderStates> = std::sync::LazyLock::new(Default::default);

impl ProviderRef {
    fn owned(interface: *mut c_void) -> Arc<Self> {
        let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
        let state = states.entry(interface as usize).or_default();
        let flag = state.upgrade().unwrap_or_else(|| {
            let flag = Arc::new(AtomicBool::new(false));
            *state = Arc::downgrade(&flag);
            flag
        });
        Arc::new(Self(interface, flag))
    }

    fn invalidate(target: Option<usize>) {
        let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
        states.retain(|id, entry| {
            let Some(flag) = entry.upgrade() else { return false };
            if target.is_none_or(|target| target == *id) {
                flag.store(true, Ordering::Release);
                false
            } else {
                true
            }
        });
    }

    fn disconnected(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }

    fn disconnect(&self) {
        self.1.store(true, Ordering::Release);
    }
}
unsafe impl Send for ProviderRef {}
unsafe impl Sync for ProviderRef {}

impl Drop for ProviderRef {
    fn drop(&mut self) {
        {
            let mut states = STATES.lock().unwrap_or_else(|e| e.into_inner());
            let id = self.0 as usize;
            if Arc::strong_count(&self.1) == 1 && states.get(&id).is_some_and(|entry| {
                entry.as_ptr() == Arc::as_ptr(&self.1)
            }) {
                states.remove(&id);
            }
        }
        if !self.0.is_null() {
            unsafe { com_call_release(self.0) };
        }
    }
}

struct UiaNode {
    hwnd: HWND,
    provider: Option<Arc<ProviderRef>>,
    disconnected: bool,
}
unsafe impl Send for UiaNode {}

impl UiaNode {
    fn disconnect(&mut self) {
        self.disconnected = true;
        if let Some(provider) = &self.provider {
            provider.disconnect();
        }
    }

    fn unavailable(&self) -> bool {
        self.disconnected || self.provider.as_ref().is_some_and(|p| p.disconnected())
    }
}

// Snapshots pin the provider during guest callbacks. No guest reference
// count or provider method is invoked with a handle-table lock held.
fn snapshot(handle: HANDLE) -> Result<UiaNode, HRESULT> {
    let table = nodes_table().lock().unwrap_or_else(|e| e.into_inner());
    let node = table.get(&(handle as usize)).ok_or(E_INVALIDARG)?;
    if node.unavailable() {
        return Err(UIA_E_ELEMENTNOTAVAILABLE);
    }
    Ok(UiaNode { hwnd: node.hwnd, provider: node.provider.clone(), disconnected: false })
}

fn publish_node(node: UiaNode) -> Result<HANDLE, HRESULT> {
    let mut table = nodes_table().lock().unwrap_or_else(|e| e.into_inner());
    table.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    let handle = NEXT_NODE_HANDLE.fetch_add(1, Ordering::Relaxed);
    table.insert(handle, node);
    Ok(handle as HANDLE)
}


static NEXT_UIA_TOKEN: AtomicIsize = AtomicIsize::new(0x0002_0001);
static NEXT_EVENT_HANDLE: AtomicUsize = AtomicUsize::new(0x0003_0001);
static PROVIDER_CALLBACK: AtomicUsize = AtomicUsize::new(0);

fn active_events() -> &'static Mutex<HashMap<usize, HashSet<usize>>> {
    static MAP: OnceLock<Mutex<HashMap<usize, HashSet<usize>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn provider_tokens() -> &'static Mutex<HashMap<isize, (usize, usize)>> {
    // token -> (hwnd, provider_ptr)
    static MAP: OnceLock<Mutex<HashMap<isize, (usize, usize)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hwnd_providers() -> &'static Mutex<HashMap<usize, Arc<ProviderRef>>> {
    // hwnd -> last registered server-side provider
    static MAP: OnceLock<Mutex<HashMap<usize, Arc<ProviderRef>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn nodes_table() -> &'static Mutex<HashMap<usize, UiaNode>> {
    static MAP: OnceLock<Mutex<HashMap<usize, UiaNode>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_NODE_HANDLE: AtomicUsize = AtomicUsize::new(0x0004_0001);

pub unsafe extern "win64" fn UiaClientsAreListening() -> BOOL {
    let listening = !active_events().lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    BOOL::from(listening)
}

pub unsafe extern "win64" fn UiaReturnRawElementProvider(
    hwnd: HWND,
    wparam: usize,
    lparam: isize,
    elprov: *mut c_void,
) -> isize {
    if wparam == 0 && lparam == 0 && elprov.is_null() {
        // Provider cleanup notification on window destruction: drain both
        // hwnd_providers and provider_tokens for this HWND and release outside locks.
        let target_hwnd = hwnd as usize;
        let mut to_release = Vec::new();
        let registered = hwnd_providers().lock().unwrap_or_else(|e| e.into_inner()).remove(&target_hwnd);
        if let Some(provider) = &registered {
            provider.disconnect();
        }
        {
            let mut pt = provider_tokens().lock().unwrap_or_else(|e| e.into_inner());
            pt.retain(|_, (h, p)| {
                if *h == target_hwnd {
                    to_release.push(*p);
                    false
                } else {
                    true
                }
            });
        }
        for p in to_release {
            com_call_release(p as *mut c_void);
        }
        return 0;
    }
    if lparam != UIA_ROOT_OBJECT_ID || elprov.is_null() {
        return 0;
    }
    if pattern::validate_unknown(elprov).is_err() {
        return 0;
    }
    com_call_add_ref(elprov);
    let old = hwnd_providers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hwnd as usize, ProviderRef::owned(elprov));
    drop(old);
    com_call_add_ref(elprov);
    let tok = NEXT_UIA_TOKEN.fetch_add(1, Ordering::Relaxed);
    provider_tokens()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(tok, (hwnd as usize, elprov as usize));
    tok
}

pub unsafe extern "win64" fn UiaHasServerSideProvider(hwnd: HWND) -> BOOL {
    if hwnd.is_null() {
        return FALSE;
    }
    let has = hwnd_providers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&(hwnd as usize));
    BOOL::from(has)
}

pub unsafe extern "win64" fn UiaDisconnectProvider(elprov: *mut c_void) -> HRESULT {
    if elprov.is_null() {
        return E_INVALIDARG;
    }
    let target = elprov as usize;
    let mut to_release = Vec::new();
    let mut registered = Vec::new();
    {
        let mut hp = hwnd_providers().lock().unwrap_or_else(|e| e.into_inner());
        hp.retain(|_, provider| {
            if provider.0 as usize == target {
                provider.disconnect();
                registered.push(Arc::clone(provider));
                false
            } else {
                true
            }
        });
    }
    ProviderRef::invalidate(Some(target));
    {
        let mut pt = provider_tokens().lock().unwrap_or_else(|e| e.into_inner());
        pt.retain(|_, (_, v)| {
            if *v == target {
                to_release.push(*v);
                false
            } else {
                true
            }
        });
    }
    {
        let mut nodes = nodes_table().lock().unwrap_or_else(|e| e.into_inner());
        for node in nodes.values_mut() {
            if node.provider.as_ref().is_some_and(|p| p.0 as usize == target) {
                node.disconnect();
            }
        }
    }
    for p in to_release {
        com_call_release(p as *mut c_void);
    }
    S_OK
}

pub unsafe extern "win64" fn UiaDisconnectAllProviders() -> HRESULT {
    let mut to_release = Vec::new();
    let registered = {
        let mut hp = hwnd_providers().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *hp)
    };
    for provider in registered.values() {
        provider.disconnect();
    }
    ProviderRef::invalidate(None);
    {
        let mut pt = provider_tokens().lock().unwrap_or_else(|e| e.into_inner());
        for (_, (_, v)) in pt.drain() {
            to_release.push(v);
        }
    }
    {
        let mut nodes = nodes_table().lock().unwrap_or_else(|e| e.into_inner());
        for node in nodes.values_mut() {
            node.disconnect();
        }
    }
    for p in to_release {
        com_call_release(p as *mut c_void);
    }
    S_OK
}

pub unsafe extern "win64" fn UiaRegisterProviderCallback(cb: *const c_void) {
    PROVIDER_CALLBACK.store(cb as usize, Ordering::Release);
}

pub unsafe extern "win64" fn UiaNodeFromHandle(hwnd: HWND, out: *mut HANDLE) -> HRESULT {
    if pattern::output(out).is_err() || IsWindow(hwnd) == FALSE {
        return E_INVALIDARG;
    }
    let registered = hwnd_providers().lock().unwrap_or_else(|e| e.into_inner())
        .get(&(hwnd as usize)).cloned();
    let provider = match registered {
        Some(provider) => provider,
        None => {
            let mut raw = std::ptr::null_mut();
            let hr = UiaHostProviderFromHwnd(hwnd, &mut raw);
            if hr < 0 {
                return hr;
            }
            ProviderRef::owned(raw)
        }
    };
    pattern::store(out, publish_node(UiaNode { hwnd, provider: Some(provider), disconnected: false }))
}

pub unsafe extern "win64" fn UiaNodeFromProvider(elprov: *mut c_void, out: *mut HANDLE) -> HRESULT {
    if pattern::output(out).is_err() || pattern::validate_unknown(elprov).is_err() {
        return E_INVALIDARG;
    }
    com_call_add_ref(elprov);
    pattern::store(out, publish_node(UiaNode {
        hwnd: std::ptr::null_mut(),
        provider: Some(ProviderRef::owned(elprov)),
        disconnected: false,
    }))
}

pub unsafe extern "win64" fn UiaNodeRelease(hnode: HANDLE) -> BOOL {
    if hnode.is_null() {
        return FALSE;
    }
    let removed = nodes_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hnode as usize));
    if let Some(node) = removed {
        // Drop `node` (and its `Arc<ProviderRef>`, invoking `com_call_release` on last ref)
        // strictly after `nodes_table()` lock has been released.
        drop(node);
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn UiaGetRootNode(out: *mut HANDLE) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let h = NEXT_NODE_HANDLE.fetch_add(1, Ordering::Relaxed);
    nodes_table().lock().unwrap_or_else(|e| e.into_inner()).insert(
        h,
        UiaNode { hwnd: std::ptr::null_mut(), provider: None, disconnected: false },
    );
    std::ptr::write_unaligned(out, h as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn UiaNodeFromFocus(
    req: *mut c_void,
    out_data: *mut *mut c_void,
    out_tree: *mut *mut u16,
) -> HRESULT {
    cache::focused(req, out_data, out_tree)
}

pub unsafe extern "win64" fn UiaGetPropertyValue(
    hnode: HANDLE,
    prop_id: i32,
    out_val: *mut Variant,
) -> HRESULT {
    if out_val.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        out_val,
        Variant { vt: VT_UNKNOWN, r1: 0, r2: 0, r3: 0, val1: reserved_not_supported_ptr() as usize as u64, val2: 0 },
    );
    // Clone only the Rust `Arc<ProviderRef>` under the lock so guest COM code
    // (`AddRef` / `GetPropertyValue` / `Release`) NEVER runs while holding `nodes_table()`.
    let prov = {
        let map = nodes_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = map.get(&(hnode as usize)) else {
            return E_INVALIDARG;
        };
        if node.unavailable() {
            return UIA_E_ELEMENTNOTAVAILABLE;
        }
        node.provider.as_ref().map(Arc::clone)
    };
    let Some(prov) = prov else {
        return S_OK;
    };
    let mut v = Variant { vt: VT_EMPTY, r1: 0, r2: 0, r3: 0, val1: 0, val2: 0 };
    // IRawElementProviderSimple::GetPropertyValue is slot 5.
    if let Err(hr) = crate::misc::combase::interface::method(prov.0, 5) {
        return hr;
    }
    let hr = com_call_slot(
        prov.0,
        5,
        prop_id as u32 as u64,
        (&mut v as *mut Variant) as u64,
        0,
    );
    drop(prov);
    if hr < 0 {
        return hr;
    }
    if v.vt != VT_EMPTY {
        std::ptr::write_unaligned(out_val, v);
    }
    S_OK
}

pub unsafe extern "win64" fn UiaGetRuntimeId(hnode: HANDLE, out_sa: *mut *mut c_void) -> HRESULT {
    if out_sa.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out_sa);
    let hwnd = {
        let map = nodes_table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = map.get(&(hnode as usize)) else {
            return E_INVALIDARG;
        };
        if node.unavailable() {
            return UIA_E_ELEMENTNOTAVAILABLE;
        }
        node.hwnd
    };
    let sa = SafeArrayCreateVector(VT_I4, 0, 2);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut data: *mut c_void = std::ptr::null_mut();
    if SafeArrayAccessData(sa, &mut data) >= 0 && !data.is_null() {
        let p = data as *mut i32;
        std::ptr::write_unaligned(p, 42); // UIA HWND runtime ID prefix
        std::ptr::write_unaligned(p.add(1), hwnd as usize as i32);
        let _ = SafeArrayUnaccessData(sa);
    }
    std::ptr::write_unaligned(out_sa, sa.cast());
    S_OK
}

pub unsafe extern "win64" fn UiaHUiaNodeFromVariant(
    var: *const Variant,
    out: *mut HANDLE,
) -> HRESULT {
    if pattern::output(out).is_err() {
        return E_INVALIDARG;
    }
    let Ok(value) = pattern::read(var) else { return E_INVALIDARG };
    if value.vt == pattern::VT_I8 {
        if value.val1 == 0 {
            return S_OK;
        }
        return pattern::store(out, snapshot(value.val1 as HANDLE).and_then(publish_node));
    }
    if value.vt == VT_UNKNOWN {
        if value.val1 == 0 {
            return S_OK;
        }
        return match pattern::query(value.val1 as *mut c_void, &IID_IRAW_ELEMENT_PROVIDER_SIMPLE) {
            Ok(simple) => UiaNodeFromProvider(simple.as_ptr(), out),
            Err(hr) => hr,
        };
    }
    E_INVALIDARG
}

pub unsafe extern "win64" fn UiaNavigate(
    _hnode: HANDLE,
    _dir: i32,
    _cond: *mut c_void,
    _req: *mut c_void,
    out_data: *mut *mut c_void,
    out_tree: *mut *mut u16,
) -> HRESULT {
    write_null_out(out_data);
    if !out_tree.is_null() {
        std::ptr::write_unaligned(out_tree, std::ptr::null_mut());
    }
    S_FALSE
}

pub unsafe extern "win64" fn UiaFind(
    _hnode: HANDLE,
    _params: *mut c_void,
    _req: *mut c_void,
    out_data: *mut *mut c_void,
    out_offsets: *mut *mut c_void,
    out_tree: *mut *mut u16,
) -> HRESULT {
    write_null_out(out_data);
    write_null_out(out_offsets);
    if !out_tree.is_null() {
        std::ptr::write_unaligned(out_tree, std::ptr::null_mut());
    }
    S_FALSE
}

pub unsafe extern "win64" fn UiaGetUpdatedCache(
    hnode: HANDLE,
    req: *mut c_void,
    norm: i32,
    cond: *mut c_void,
    out_data: *mut *mut c_void,
    out_tree: *mut *mut u16,
) -> HRESULT {
    cache::updated(hnode, req, norm, cond, out_data, out_tree)
}

pub unsafe extern "win64" fn UiaProviderFromIAccessible(
    pacc: *mut c_void,
    _id_child: i32,
    _flags: u32,
    out_prov: *mut *mut c_void,
) -> HRESULT {
    if out_prov.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out_prov);
    if pacc.is_null() {
        return E_INVALIDARG;
    }
    let mut hwnd: HWND = std::ptr::null_mut();
    let hr = crate::misc::oleacc::WindowFromAccessibleObject(pacc, &mut hwnd);
    if hr >= 0 && !hwnd.is_null() {
        register_vtbl_struct(&HOST_PROV_VTBL);
        let obj = ComObj::new(
            &HOST_PROV_VTBL as *const RawElementProviderSimpleVtbl as *const usize,
            HwndHostProvider { hwnd },
        );
        std::ptr::write_unaligned(out_prov, obj.cast());
        S_OK
    } else {
        E_INVALIDARG
    }
}

// ---------------------------------------------------------------------------
// 5. UIA Event raising & subscription
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn UiaAddEvent(
    _hnode: HANDLE,
    _event_id: i32,
    _cb: *const c_void,
    _scope: i32,
    _props: *const i32,
    _cprops: i32,
    _req: *mut c_void,
    out_event: *mut HANDLE,
) -> HRESULT {
    if out_event.is_null() {
        return E_INVALIDARG;
    }
    let h = NEXT_EVENT_HANDLE.fetch_add(1, Ordering::Relaxed);
    active_events()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, HashSet::new());
    std::ptr::write_unaligned(out_event, h as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn UiaRemoveEvent(hevent: HANDLE) -> HRESULT {
    if hevent.is_null() {
        return E_INVALIDARG;
    }
    active_events()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hevent as usize));
    S_OK
}

pub unsafe extern "win64" fn UiaEventAddWindow(hevent: HANDLE, hwnd: HWND) -> HRESULT {
    let mut map = active_events().lock().unwrap_or_else(|e| e.into_inner());
    let Some(set) = map.get_mut(&(hevent as usize)) else {
        return E_INVALIDARG;
    };
    set.insert(hwnd as usize);
    S_OK
}

pub unsafe extern "win64" fn UiaEventRemoveWindow(hevent: HANDLE, hwnd: HWND) -> HRESULT {
    let mut map = active_events().lock().unwrap_or_else(|e| e.into_inner());
    let Some(set) = map.get_mut(&(hevent as usize)) else {
        return E_INVALIDARG;
    };
    set.remove(&(hwnd as usize));
    S_OK
}

pub unsafe extern "win64" fn UiaRaiseAutomationEvent(
    provider: *mut c_void,
    _event_id: i32,
) -> HRESULT {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn UiaRaiseAutomationPropertyChangedEvent(
    provider: *mut c_void,
    _prop_id: i32,
    _old_val: *const Variant,
    _new_val: *const Variant,
) -> HRESULT {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn UiaRaiseStructureChangedEvent(
    provider: *mut c_void,
    _change_type: i32,
    _runtime_id: *const i32,
    _runtime_id_len: i32,
) -> HRESULT {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn uia_raise_async_content_loaded_event_impl(
    provider: *mut c_void,
    _state: i32,
    _percent_complete: f64,
) -> HRESULT {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
crate::win64_bridge!(fn uia_raise_async_content_loaded_event_impl(*mut c_void, i32, f64) -> HRESULT);

pub unsafe extern "win64" fn UiaRaiseNotificationEvent(
    provider: *mut c_void,
    _kind: i32,
    _processing: i32,
    _display_str: *mut u16,
    _activity_id: *mut u16,
) -> HRESULT {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn UiaRaiseTextEditTextChangedEvent(
    provider: *mut c_void,
    _change_type: i32,
    _changed_data: *mut c_void,
) -> HRESULT {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn UiaRaiseChangesEvent(
    provider: *mut c_void,
    _event_id_count: i32,
    _changes: *const c_void,
) -> HRESULT {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// 6. UiaLookupId (Property / Pattern / Event / ControlType GUID tables)
// ---------------------------------------------------------------------------

const PROPERTY_GUIDS: &[(Guid, i32)] = &[
    (guid("a39eebfa-7fba-4c89-b4d4-b99e2de7d160"), UIA_RUNTIME_ID_PROP),
    (guid("7bbfe8b2-3bfc-48dd-b729-c794b846e9a1"), UIA_BOUNDING_RECT_PROP),
    (guid("40499998-9c31-4245-a403-87320e59eaf6"), UIA_PROCESS_ID_PROP),
    (guid("ca774fea-28ac-4bc2-94ca-acec6d6c10a3"), UIA_CONTROL_TYPE_PROP),
    (guid("8763404f-a1bd-452a-89c4-3f01d3833806"), UIA_LOCALIZED_CONTROL_TYPE_PROP),
    (guid("c3a6921b-4a99-44f1-bca6-61187052c431"), UIA_NAME_PROP),
    (guid("514865df-2557-4cb9-aeed-6ced084ce52c"), UIA_ACCELERATOR_KEY_PROP),
    (guid("06827b12-a7f9-4a15-917c-ffa5ad3eb0a7"), UIA_ACCESS_KEY_PROP),
    (guid("cf8afd39-3f46-4800-9656-b2bf12529905"), UIA_HAS_KEYBOARD_FOCUS_PROP),
    (guid("f7b8552a-0859-4b37-b9cb-51e72092f29f"), UIA_IS_KEYBOARD_FOCUSABLE_PROP),
    (guid("2109427f-da60-4fed-bf1b-264bdce6eb3a"), UIA_IS_ENABLED_PROP),
    (guid("c82c0500-b60e-4310-a267-303c531f8ee5"), UIA_AUTOMATION_ID_PROP),
    (guid("157b7215-894f-4b65-84e2-aac0da08b16b"), UIA_CLASS_NAME_PROP),
    (guid("08555685-0977-45c7-a7a6-abaf5684121a"), UIA_HELP_TEXT_PROP),
    (guid("0196903b-b203-4818-a9f3-f08e675f2341"), UIA_CLICKABLE_POINT_PROP),
    (guid("e2d74f27-3d79-4dc2-b88b-3044963a8afb"), UIA_CULTURE_PROP),
    (guid("95f35085-abcc-4afd-a5f4-dbb46c230fdb"), UIA_IS_CONTROL_ELEMENT_PROP),
    (guid("4bda64a8-f5d8-480b-8155-ef2e89adb672"), UIA_IS_CONTENT_ELEMENT_PROP),
    (guid("e5b8924b-fc8a-4a35-8031-cf78ac43e55e"), UIA_LABELED_BY_PROP),
    (guid("e8482eb1-687c-497b-bebc-03be53ec1454"), UIA_IS_PASSWORD_PROP),
    (guid("5196b33b-380a-4982-95e1-91f3ef60e024"), UIA_NATIVE_WINDOW_HANDLE_PROP),
    (guid("cdda434d-6222-413b-a68a-325dd1d40f39"), UIA_ITEM_TYPE_PROP),
    (guid("03c3d160-db79-42db-a2ef-1c231eede507"), UIA_IS_OFFSCREEN_PROP),
    (guid("a01eee62-3884-4415-887e-678ec21e39ba"), UIA_ORIENTATION_PROP),
    (guid("dbfd9900-7e1a-4f58-b61b-7063120f773b"), UIA_FRAMEWORK_ID_PROP),
    (guid("4f5f43cf-59fb-4bde-a270-602e5e1141e9"), UIA_IS_REQUIRED_FOR_FORM_PROP),
    (guid("51de0321-3973-43e7-8913-0b08e813c37f"), UIA_ITEM_STATUS_PROP),
    (guid("e95f5e64-269f-4a85-ba99-4092c3ea2986"), UIA_VALUE_VALUE_PROP),
    (guid("eb090f30-e24c-4799-a705-0d247bc037f8"), UIA_VALUE_IS_READ_ONLY_PROP),
    (guid("dca5708a-c16b-4cd9-b889-beb16a804904"), UIA_PROVIDER_DESCRIPTION_PROP),
];

const PATTERN_GUIDS: &[(Guid, i32)] = &[
    (guid("d976c2fc-66ea-4a6e-b28f-c24c7546ad37"), 10000), // Invoke
    (guid("66e3b7e8-d821-4d25-8761-435d2c8b253f"), 10001), // Selection
    (guid("17faad9e-c877-475b-b933-77332779b637"), 10002), // Value
    (guid("18b00d87-b1c9-476a-bfbd-5f0bdb926f63"), 10003), // RangeValue
    (guid("895fa4b4-759d-4c50-8e15-03460672003c"), 10004), // Scroll
    (guid("ae05efa2-f9d1-428a-834c-53a5c52f9b8b"), 10005), // ExpandCollapse
    (guid("260a2ccb-93a8-4e44-a4c1-3df397f2b02b"), 10006), // Grid
    (guid("f2d5c877-a462-4957-a2a5-2c96b303bc63"), 10007), // GridItem
    (guid("547a6ae4-113f-47c4-850f-db4dfa466b1d"), 10008), // MultipleView
    (guid("27901735-c760-4994-ad11-5919e606b110"), 10009), // Window
    (guid("9bc64eeb-87c7-4b28-94bb-4d9fa437b6ef"), 10010), // SelectionItem
    (guid("9cbaa846-83c8-428d-827f-7e6063fe0620"), 10011), // Dock
    (guid("c415218e-a028-461e-aa92-8f925cf79351"), 10012), // Table
    (guid("df1343bd-1888-4a29-a50c-b92e6de37f6f"), 10013), // TableItem
    (guid("8615f05d-7de5-44fd-a679-2ca4b46033a8"), 10014), // Text
    (guid("0b419760-e2f4-43ff-8c5f-9457c82b56e9"), 10015), // Toggle
    (guid("24b46fdb-587e-49f1-9c4a-d8e98b664b7b"), 10016), // Transform
    (guid("4591d005-a803-4d5c-b4d5-8d2800f906a7"), 10017), // ScrollItem
    (guid("54cc0a9f-3395-48af-ba8d-73f85690f3e0"), 10018), // LegacyIAccessible
    (guid("3d13da0f-8b9a-4a99-85fa-c5c9a69f1ed4"), 10019), // ItemContainer
    (guid("f510173e-2e71-45e9-a6e5-62f6ed8289d5"), 10020), // VirtualizedItem
    (guid("05c288a6-c47b-488b-b653-33977a551b8b"), 10021), // SynchronizedInput
    (guid("498479a2-5b22-448d-b6e4-647490860698"), 10024), // Text2
];

const EVENT_GUIDS: &[(Guid, i32)] = &[
    (guid("3f4b97ff-2edc-451d-bca4-95a3188d5b03"), 20000), // ToolTipOpened
    (guid("276d71ef-24a9-49b6-8e97-da98b401bbcd"), 20001), // ToolTipClosed
    (guid("59977961-3edd-4b11-b13b-676b2a2a6ca9"), 20002), // StructureChanged
    (guid("ebe2e945-66ca-4ed1-9ff8-2ad7df0a1b08"), 20003), // MenuOpened
    (guid("2527fba1-8d7a-4630-a4cc-e66315942f52"), 20004), // AutomationPropertyChanged
    (guid("b68a1f17-f60d-41a7-a3cc-b05292155fe0"), 20005), // AutomationFocusChanged
    (guid("5fdee11c-d2fa-4fb9-904e-5cbee894d5ef"), 20006), // AsyncContentLoaded
    (guid("3cf1266e-1582-4041-acd7-88a35a965297"), 20007), // MenuClosed
    (guid("ed7d6544-a6bd-4595-9bae-3d28946cc715"), 20008), // LayoutInvalidated
    (guid("dfd699f0-c915-49dd-b422-dde785c3d24b"), 20009), // Invoke_Invoked
    (guid("3c822dd1-c407-4dba-91dd-79d4aed0aec6"), 20010), // ElementAddedToSelection
    (guid("097fa8a9-7079-41af-8b9c-0934d8305e5c"), 20011), // ElementRemovedFromSelection
    (guid("b9c7dbfb-4ebe-4532-aaf4-008cf647233c"), 20012), // ElementSelected
    (guid("cac14904-16b4-4b53-8e47-4cb1df267bb7"), 20013), // Selection_Invalidated
    (guid("918edaa1-71b3-49ae-9741-79beb8d358f3"), 20014), // Text_TextSelectionChanged
    (guid("4a342082-f483-48c4-ac11-a84b435e2a84"), 20015), // Text_TextChanged
    (guid("d3e81d06-de45-4f2f-9633-de9e02fb65af"), 20016), // Window_WindowOpened
    (guid("edf141f8-fa67-4e22-bbf7-944e05735ee2"), 20017), // Window_WindowClosed
    (guid("102d5e90-e6a9-41b6-b1c5-a9b1929d9510"), 20024), // LiveRegionChanged
    (guid("72c5a2f7-9788-480f-b8eb-4dee00f6186f"), 20035), // Notification
];

const CONTROL_TYPE_GUIDS: &[(Guid, i32)] = &[
    (guid("5a78e369-c6a1-4f33-a9d7-79f20d0c788e"), 50000), // Button
    (guid("8913eb88-00e5-46bc-8e4e-14a786e165a1"), 50001), // Calendar
    (guid("fb50f922-a3db-49c0-8bc3-06dad55778e2"), 50002), // CheckBox
    (guid("54cb426c-2f33-4fff-aaa1-aef60dac5deb"), 50003), // ComboBox
    (guid("6504a5c8-2c86-4f87-ae7b-1abddc810cf9"), 50004), // Edit
    (guid("8a56022c-b00d-4d15-8ff0-5b6b266e5e02"), 50005), // Hyperlink
    (guid("2d3736e4-6b16-4c57-a962-f93260a75243"), 50006), // Image
    (guid("7b3717f2-44d1-4a58-98a8-f12a9b8f78e2"), 50007), // ListItem
    (guid("9b149ee1-7cca-4cfc-9af1-cac7bddd3031"), 50008), // List
    (guid("2e9b1440-0ea8-41fd-b374-c1ea6f503cd1"), 50009), // Menu
    (guid("cc384250-0e7b-4ae8-95ae-a08f261b52ee"), 50010), // MenuBar
    (guid("f45225d3-d0a0-49d8-9834-9a000d2aeddc"), 50011), // MenuItem
    (guid("228c9f86-c36c-47bb-9fb6-a5834bfc53a4"), 50012), // ProgressBar
    (guid("3bdb49db-fe2c-4483-b3e1-e57f219440c6"), 50013), // RadioButton
    (guid("daf34b36-5065-4946-b22f-92595fc0751a"), 50014), // ScrollBar
    (guid("b033c24b-3b35-4cea-b609-763682fa660b"), 50015), // Slider
    (guid("60cc4b38-3cb1-4161-b442-c6b726c17825"), 50016), // Spinner
    (guid("d45e7d1b-5873-475f-95a4-0433e1f1b00a"), 50017), // StatusBar
    (guid("38cd1f2d-337a-4bd2-a5e3-adb469e30bd3"), 50018), // Tab
    (guid("2c6a634f-921b-4e6e-b26e-08fcb0798f4c"), 50019), // TabItem
    (guid("ae9772dc-d331-4f09-be20-7e6dfaf07b0a"), 50020), // Text
    (guid("8f06b751-e182-4e98-8893-2284543a7dce"), 50021), // ToolBar
    (guid("05ddc6d1-2137-4768-98ea-73f52f7134f3"), 50022), // ToolTip
    (guid("7561349c-d241-43f4-9908-b5f091bee611"), 50023), // Tree
    (guid("62c9feb9-8ffc-4878-a3a4-96b030315c18"), 50024), // TreeItem
    (guid("f29ea0c3-adb7-430a-ba90-e52c7313e6ed"), 50025), // Custom
    (guid("ad50aa1c-e8c8-4774-ae1b-dd86df0b3bdc"), 50026), // Group
    (guid("701ca877-e310-4dd6-b644-797e4faea213"), 50027), // Thumb
    (guid("84b783af-d103-4b0a-8415-e73942410f4b"), 50028), // DataGrid
    (guid("a0177842-d94f-42a5-814b-6068addc8da5"), 50029), // DataItem
    (guid("3cd6bb6f-6f08-4562-b229-e4e2fc7a9eb4"), 50030), // Document
    (guid("7011f01f-4ace-4901-b461-920a6f1ca650"), 50031), // SplitButton
    (guid("e13a7242-f462-4f4d-aec1-53b28d6c3290"), 50032), // Window
    (guid("5c2b3f5b-9182-42a3-8dec-8c04c1ee634d"), 50033), // Pane
    (guid("5b90cbce-78fb-4614-82b6-554d74718e67"), 50034), // Header
    (guid("e6bc12cb-7c8e-49cf-b168-4a93a32bebb0"), 50035), // HeaderItem
    (guid("773bfa0e-5bc4-4deb-921b-de7b3206229e"), 50036), // Table
    (guid("98aa55bf-3bb0-4b65-836e-2ea30dbc171f"), 50037), // TitleBar
    (guid("8767eba3-2a63-4ab0-ac8d-aa50e23de978"), 50038), // Separator
    (guid("5fd34a43-061e-42c8-b589-9dccf74bc43a"), 50039), // SemanticZoom
    (guid("6114908d-cc02-4d37-875b-b530c7139554"), 50040), // AppBar
];

pub unsafe extern "win64" fn UiaLookupId(id_type: i32, guid_ptr: *const Guid) -> i32 {
    let Some(g) = read_guid(guid_ptr) else {
        return 0;
    };
    let table = match id_type {
        ID_TYPE_PROPERTY => PROPERTY_GUIDS,
        ID_TYPE_PATTERN => PATTERN_GUIDS,
        ID_TYPE_EVENT => EVENT_GUIDS,
        ID_TYPE_CONTROL_TYPE => CONTROL_TYPE_GUIDS,
        _ => return 0,
    };
    table.iter().find(|(entry, _)| *entry == g).map_or(0, |(_, id)| *id)
}

// ---------------------------------------------------------------------------
// 7. CUIAutomation / CUIAutomation8 COM class factory
// ---------------------------------------------------------------------------

struct UiaAutomationClient {
    is_v8: bool,
    auto_set_focus: AtomicBool,
    connection_timeout: AtomicU32,
    transaction_timeout: AtomicU32,
}

type UiaStubMethod = unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>) -> HRESULT;

/// Full 64-slot COM vtable covering `IUnknown` (slots 0..3), `IUIAutomation`
/// (slots 3..58, 55 methods), and `IUIAutomation2` (slots 58..64, 6 methods).
#[repr(C)]
struct UiaAutomationVtbl {
    // IUnknown (slots 0..2)
    qi: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>) -> u32,
    release: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>) -> u32,
    // IUIAutomation slots 3..=40 (CompareElements .. RemoveFocusChangedEventHandler)
    methods_3_40: [UiaStubMethod; 38],
    // Slot 41: RemoveAllEventHandlers
    remove_all_event_handlers: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>) -> HRESULT,
    // IUIAutomation slots 42..=52 (IntNativeArrayToSafeArray .. PollForPotentialSupportedProperties)
    methods_42_52: [UiaStubMethod; 11],
    // Slot 53: CheckNotSupported
    check_not_supported: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, *const Variant, *mut BOOL) -> HRESULT,
    // Slot 54: get_ReservedNotSupportedValue
    get_reserved_not_supported: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, *mut *mut c_void) -> HRESULT,
    // Slot 55: get_ReservedMixedAttributeValue
    get_reserved_mixed_attribute: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, *mut *mut c_void) -> HRESULT,
    // IUIAutomation slots 56..=57 (ElementFromIAccessible, ElementFromIAccessibleBuildCache)
    methods_56_57: [UiaStubMethod; 2],
    // IUIAutomation2 slots 58..=63
    get_auto_set_focus: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, *mut BOOL) -> HRESULT,
    put_auto_set_focus: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, BOOL) -> HRESULT,
    get_connection_timeout: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, *mut u32) -> HRESULT,
    put_connection_timeout: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, u32) -> HRESULT,
    get_transaction_timeout: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, *mut u32) -> HRESULT,
    put_transaction_timeout: unsafe extern "win64" fn(*mut ComObj<UiaAutomationClient>, u32) -> HRESULT,
}
const _: () = assert!(std::mem::size_of::<UiaAutomationVtbl>() == 64 * std::mem::size_of::<usize>());

unsafe extern "win64" fn uia_client_qi(
    this: *mut ComObj<UiaAutomationClient>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let iids: &[Guid] = if (*this).inner.is_v8 {
        &[IID_IUI_AUTOMATION, IID_IUI_AUTOMATION2]
    } else {
        &[IID_IUI_AUTOMATION]
    };
    qi_helper(this, riid, ppv, iids)
}

unsafe extern "win64" fn uia_client_release(this: *mut ComObj<UiaAutomationClient>) -> u32 {
    ComObj::release(this)
}

unsafe extern "win64" fn uia_client_not_impl(_this: *mut ComObj<UiaAutomationClient>) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn uia_client_remove_all_handlers(
    _this: *mut ComObj<UiaAutomationClient>,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn uia_client_check_not_supported(
    _this: *mut ComObj<UiaAutomationClient>,
    value: *const Variant,
    is_not_supported: *mut BOOL,
) -> HRESULT {
    if is_not_supported.is_null() {
        return E_POINTER;
    }
    if value.is_null() {
        std::ptr::write_unaligned(is_not_supported, FALSE);
        return E_INVALIDARG;
    }
    let v = std::ptr::read_unaligned(value);
    let matched = v.vt == VT_UNKNOWN && (v.val1 as usize) == (reserved_not_supported_ptr() as usize);
    std::ptr::write_unaligned(is_not_supported, BOOL::from(matched));
    S_OK
}

unsafe extern "win64" fn uia_client_get_reserved_not_supported(
    _this: *mut ComObj<UiaAutomationClient>,
    out_val: *mut *mut c_void,
) -> HRESULT {
    UiaGetReservedNotSupportedValue(out_val)
}

unsafe extern "win64" fn uia_client_get_reserved_mixed_attribute(
    _this: *mut ComObj<UiaAutomationClient>,
    out_val: *mut *mut c_void,
) -> HRESULT {
    UiaGetReservedMixedAttributeValue(out_val)
}

unsafe extern "win64" fn uia_client_get_auto_set_focus(
    this: *mut ComObj<UiaAutomationClient>,
    out_val: *mut BOOL,
) -> HRESULT {
    if out_val.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_val, BOOL::from((*this).inner.auto_set_focus.load(Ordering::Acquire)));
    S_OK
}

unsafe extern "win64" fn uia_client_put_auto_set_focus(
    this: *mut ComObj<UiaAutomationClient>,
    val: BOOL,
) -> HRESULT {
    (*this).inner.auto_set_focus.store(val != FALSE, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn uia_client_get_connection_timeout(
    this: *mut ComObj<UiaAutomationClient>,
    out_val: *mut u32,
) -> HRESULT {
    if out_val.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_val, (*this).inner.connection_timeout.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn uia_client_put_connection_timeout(
    this: *mut ComObj<UiaAutomationClient>,
    val: u32,
) -> HRESULT {
    (*this).inner.connection_timeout.store(val, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn uia_client_get_transaction_timeout(
    this: *mut ComObj<UiaAutomationClient>,
    out_val: *mut u32,
) -> HRESULT {
    if out_val.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out_val, (*this).inner.transaction_timeout.load(Ordering::Acquire));
    S_OK
}

unsafe extern "win64" fn uia_client_put_transaction_timeout(
    this: *mut ComObj<UiaAutomationClient>,
    val: u32,
) -> HRESULT {
    (*this).inner.transaction_timeout.store(val, Ordering::Release);
    S_OK
}

static UIA_CLIENT_VTBL: UiaAutomationVtbl = UiaAutomationVtbl {
    qi: uia_client_qi,
    add_ref: com_add_ref::<UiaAutomationClient>,
    release: uia_client_release,
    methods_3_40: [uia_client_not_impl; 38],
    remove_all_event_handlers: uia_client_remove_all_handlers,
    methods_42_52: [uia_client_not_impl; 11],
    check_not_supported: uia_client_check_not_supported,
    get_reserved_not_supported: uia_client_get_reserved_not_supported,
    get_reserved_mixed_attribute: uia_client_get_reserved_mixed_attribute,
    methods_56_57: [uia_client_not_impl; 2],
    get_auto_set_focus: uia_client_get_auto_set_focus,
    put_auto_set_focus: uia_client_put_auto_set_focus,
    get_connection_timeout: uia_client_get_connection_timeout,
    put_connection_timeout: uia_client_put_connection_timeout,
    get_transaction_timeout: uia_client_get_transaction_timeout,
    put_transaction_timeout: uia_client_put_transaction_timeout,
};

/// `pub(crate)` factory for `CLSID_CUIAutomation` and `CLSID_CUIAutomation8`.
pub(crate) unsafe fn create_ui_automation(
    clsid: &Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let is_v8 = if *clsid == CLSID_CUI_AUTOMATION {
        false
    } else if *clsid == CLSID_CUI_AUTOMATION8 {
        true
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    register_vtbl_struct(&UIA_CLIENT_VTBL);
    let obj = ComObj::new(
        &UIA_CLIENT_VTBL as *const UiaAutomationVtbl as *const usize,
        UiaAutomationClient {
            is_v8,
            auto_set_focus: AtomicBool::new(true),
            connection_timeout: AtomicU32::new(2_000),
            transaction_timeout: AtomicU32::new(20_000),
        },
    );
    let hr = uia_client_qi(obj, riid, ppv);
    uia_client_release(obj);
    hr
}

#[repr(C)]
struct UiaClassFactoryVtbl {
    qi: unsafe extern "win64" fn(*mut ComObj<Guid>, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut ComObj<Guid>) -> u32,
    release: unsafe extern "win64" fn(*mut ComObj<Guid>) -> u32,
    create_instance: unsafe extern "win64" fn(*mut ComObj<Guid>, *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    lock_server: unsafe extern "win64" fn(*mut ComObj<Guid>, BOOL) -> HRESULT,
}

unsafe extern "win64" fn uia_cf_qi(this: *mut ComObj<Guid>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn uia_cf_release(this: *mut ComObj<Guid>) -> u32 {
    ComObj::release(this)
}
unsafe extern "win64" fn uia_cf_create_instance(
    this: *mut ComObj<Guid>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !outer.is_null() {
        write_null_out(ppv);
        return CLASS_E_NOAGGREGATION;
    }
    create_ui_automation(&(*this).inner, riid, ppv)
}
unsafe extern "win64" fn uia_cf_lock_server(_this: *mut ComObj<Guid>, _lock: BOOL) -> HRESULT {
    S_OK
}

static UIA_CF_VTBL: UiaClassFactoryVtbl = UiaClassFactoryVtbl {
    qi: uia_cf_qi,
    add_ref: com_add_ref::<Guid>,
    release: uia_cf_release,
    create_instance: uia_cf_create_instance,
    lock_server: uia_cf_lock_server,
};

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid == CLSID_CUI_AUTOMATION || clsid == CLSID_CUI_AUTOMATION8 {
        register_vtbl_struct(&UIA_CF_VTBL);
        let cf = ComObj::new(&UIA_CF_VTBL as *const UiaClassFactoryVtbl as *const usize, clsid);
        let hr = uia_cf_qi(cf, riid, ppv);
        uia_cf_release(cf);
        hr
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "UiaNodeFromPoint", ptr: Ptr(crate::bridge_entry!(from_point)) },
    Export {
        name: "UiaRaiseAsyncContentLoadedEvent",
        ptr: Ptr(crate::bridge_entry!(uia_raise_async_content_loaded_event_impl)),
    },
    Export { name: "RangeValuePattern_SetValue", ptr: Ptr(crate::bridge_entry!(set_range)) },
    Export { name: "ScrollPattern_SetScrollPercent", ptr: Ptr(crate::bridge_entry!(set_percent)) },
    Export { name: "TransformPattern_Move", ptr: Ptr(crate::bridge_entry!(move_to)) },
    Export { name: "TransformPattern_Resize", ptr: Ptr(crate::bridge_entry!(resize)) },
    Export { name: "TransformPattern_Rotate", ptr: Ptr(crate::bridge_entry!(rotate)) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_sentinels_lookup_ids_and_events() {
        unsafe {
            let mut ns: *mut c_void = std::ptr::null_mut();
            let mut ma: *mut c_void = std::ptr::null_mut();
            assert_eq!(UiaGetReservedNotSupportedValue(&mut ns), S_OK);
            assert_eq!(UiaGetReservedMixedAttributeValue(&mut ma), S_OK);
            assert!(!ns.is_null());
            assert!(!ma.is_null());
            assert_ne!(ns, ma);
            assert_eq!(UiaGetReservedNotSupportedValue(std::ptr::null_mut()), E_INVALIDARG);

            // QueryInterface on reserved sentinel returns self for IUnknown, E_NOINTERFACE otherwise.
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::com::com_call_qi(ns, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, ns);
            assert_eq!(crate::com::com_call_qi(ns, &IID_IRAW_ELEMENT_PROVIDER_SIMPLE, &mut unk), E_NOINTERFACE);

            // UiaLookupId across all 4 tables.
            let name_guid = guid("c3a6921b-4a99-44f1-bca6-61187052c431");
            assert_eq!(UiaLookupId(ID_TYPE_PROPERTY, &name_guid), UIA_NAME_PROP);
            let invoke_pat = guid("d976c2fc-66ea-4a6e-b28f-c24c7546ad37");
            assert_eq!(UiaLookupId(ID_TYPE_PATTERN, &invoke_pat), 10000);
            let focus_ev = guid("b68a1f17-f60d-41a7-a3cc-b05292155fe0");
            assert_eq!(UiaLookupId(ID_TYPE_EVENT, &focus_ev), 20005);
            let btn_ct = guid("5a78e369-c6a1-4f33-a9d7-79f20d0c788e");
            assert_eq!(UiaLookupId(ID_TYPE_CONTROL_TYPE, &btn_ct), 50000);
            assert_eq!(UiaLookupId(ID_TYPE_PROPERTY, std::ptr::null()), 0);

            // Event listening toggles cleanly with UiaAddEvent / UiaRemoveEvent.
            assert_eq!(UiaClientsAreListening(), FALSE);
            let mut hev: HANDLE = std::ptr::null_mut();
            assert_eq!(
                UiaAddEvent(
                    std::ptr::null_mut(),
                    20005,
                    std::ptr::null(),
                    1,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut hev
                ),
                S_OK
            );
            assert_eq!(UiaClientsAreListening(), TRUE);
            assert_eq!(UiaRemoveEvent(hev), S_OK);
            assert_eq!(UiaClientsAreListening(), FALSE);

            // Raising events validates provider pointer.
            assert_eq!(UiaRaiseAutomationEvent(std::ptr::null_mut(), 20005), E_INVALIDARG);
            assert_eq!(UiaRaiseAutomationEvent(ns, 20005), S_OK);
            assert_eq!(UiaRaiseStructureChangedEvent(ns, 0, std::ptr::null(), 0), S_OK);
            assert_eq!(uia_raise_async_content_loaded_event_impl(ns, 1, 50.0), S_OK);
        }
    }

    #[test]
    fn provider_return_disconnect_nodes_and_class_factory() {
        unsafe {
            // Invalid HWND fails UiaHostProviderFromHwnd cleanly.
            let mut prov: *mut c_void = std::ptr::null_mut();
            assert_eq!(UiaHostProviderFromHwnd(std::ptr::null_mut(), &mut prov), E_INVALIDARG);

            // Create host provider directly for a synthetic handle via UiaNodeFromProvider.
            register_vtbl_struct(&HOST_PROV_VTBL);
            let raw_prov = ComObj::new(
                &HOST_PROV_VTBL as *const RawElementProviderSimpleVtbl as *const usize,
                HwndHostProvider { hwnd: 0x4567usize as HWND },
            ) as *mut c_void;

            // UiaReturnRawElementProvider + UiaHasServerSideProvider + UiaDisconnectProvider.
            let tok = UiaReturnRawElementProvider(0x4567usize as HWND, 0, UIA_ROOT_OBJECT_ID, raw_prov);
            assert!(tok > 0);
            assert_eq!(UiaHasServerSideProvider(0x4567usize as HWND), TRUE);

            let mut hnode: HANDLE = std::ptr::null_mut();
            assert_eq!(UiaNodeFromProvider(raw_prov, &mut hnode), S_OK);
            assert!(!hnode.is_null());

            // Query UIA_NativeWindowHandlePropertyId via UiaGetPropertyValue.
            let mut prop = Variant { vt: VT_EMPTY, r1: 0, r2: 0, r3: 0, val1: 0, val2: 0 };
            assert_eq!(UiaGetPropertyValue(hnode, UIA_NATIVE_WINDOW_HANDLE_PROP, &mut prop), S_OK);
            assert_eq!(prop.vt, VT_I4);
            assert_eq!(prop.val1 as u32, 0x4567);

            // Disconnect provider marks node unavailable and clears server-side provider map.
            assert_eq!(UiaDisconnectProvider(raw_prov), S_OK);
            assert_eq!(UiaHasServerSideProvider(0x4567usize as HWND), FALSE);
            assert_eq!(UiaGetPropertyValue(hnode, UIA_NATIVE_WINDOW_HANDLE_PROP, &mut prop), UIA_E_ELEMENTNOTAVAILABLE);
            assert_eq!(UiaNodeRelease(hnode), TRUE);
            assert_eq!(UiaDisconnectAllProviders(), S_OK);
            com_call_release(raw_prov);

            // DllGetClassObject for CLSID_CUIAutomation8.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CUI_AUTOMATION8, &IID_IClassFactory, &mut cf), S_OK);
            let mut uia: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(
                cf,
                3,
                0,
                (&IID_IUI_AUTOMATION2 as *const Guid) as u64,
                (&mut uia as *mut *mut c_void) as u64,
            );
            assert_eq!(hr, S_OK);
            assert!(!uia.is_null());
            com_call_release(uia);
            com_call_release(cf);

            assert!(crate::lookup("uiautomationcore.dll", "UiaLookupId").is_some());
            assert!(crate::lookup("uiautomationcore.dll", "UiaRaiseAsyncContentLoadedEvent").is_some());
        }
    }

    #[test]
    fn uia_reentrancy_refcount_cleanup_and_full_64_slot_vtable() {
        struct MockProv {
            refs: AtomicU32,
            reenter_node: AtomicUsize,
        }
        #[repr(C)]
        struct MockProvVtbl {
            qi: unsafe extern "win64" fn(*mut ComObj<MockProv>, *const Guid, *mut *mut c_void) -> HRESULT,
            add_ref: unsafe extern "win64" fn(*mut ComObj<MockProv>) -> u32,
            release: unsafe extern "win64" fn(*mut ComObj<MockProv>) -> u32,
            get_opts: unsafe extern "win64" fn(*mut ComObj<MockProv>, *mut u32) -> HRESULT,
            get_pat: unsafe extern "win64" fn(*mut ComObj<MockProv>, i32, *mut *mut c_void) -> HRESULT,
            get_prop: unsafe extern "win64" fn(*mut ComObj<MockProv>, i32, *mut Variant) -> HRESULT,
            get_host: unsafe extern "win64" fn(*mut ComObj<MockProv>, *mut *mut c_void) -> HRESULT,
        }
        unsafe extern "win64" fn mock_qi(
            this: *mut ComObj<MockProv>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, riid, ppv, &[IID_IRAW_ELEMENT_PROVIDER_SIMPLE])
        }
        unsafe extern "win64" fn mock_add_ref(this: *mut ComObj<MockProv>) -> u32 {
            (*this).inner.refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mock_release(this: *mut ComObj<MockProv>) -> u32 {
            (*this).inner.refs.fetch_sub(1, Ordering::AcqRel) - 1
        }
        unsafe extern "win64" fn mock_get_opts(_this: *mut ComObj<MockProv>, out: *mut u32) -> HRESULT {
            std::ptr::write_unaligned(out, 2);
            S_OK
        }
        unsafe extern "win64" fn mock_get_pat(_this: *mut ComObj<MockProv>, _id: i32, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            S_OK
        }
        unsafe extern "win64" fn mock_get_prop(
            this: *mut ComObj<MockProv>,
            _prop_id: i32,
            out: *mut Variant,
        ) -> HRESULT {
            // Re-enter UiaNodeRelease on the node handle from inside GetPropertyValue;
            // this would deadlock if `nodes_table()` lock were held across COM calls.
            let h = (*this).inner.reenter_node.swap(0, Ordering::AcqRel);
            if h != 0 {
                assert_eq!(UiaNodeRelease(h as HANDLE), TRUE);
            }
            std::ptr::write_unaligned(
                out,
                Variant { vt: VT_I4, r1: 0, r2: 0, r3: 0, val1: 77, val2: 0 },
            );
            S_OK
        }
        unsafe extern "win64" fn mock_get_host(_this: *mut ComObj<MockProv>, out: *mut *mut c_void) -> HRESULT {
            write_null_out(out);
            S_OK
        }
        static MOCK_VTBL: MockProvVtbl = MockProvVtbl {
            qi: mock_qi,
            add_ref: mock_add_ref,
            release: mock_release,
            get_opts: mock_get_opts,
            get_pat: mock_get_pat,
            get_prop: mock_get_prop,
            get_host: mock_get_host,
        };

        unsafe {
            register_vtbl_struct(&MOCK_VTBL);
            let prov = ComObj::new(
                &MOCK_VTBL as *const MockProvVtbl as *const usize,
                MockProv { refs: AtomicU32::new(1), reenter_node: AtomicUsize::new(0) },
            );
            let prov_raw = prov as *mut c_void;

            // 1. Reentrant UiaGetPropertyValue does not deadlock and releases provider ref cleanly.
            let mut hnode: HANDLE = std::ptr::null_mut();
            assert_eq!(UiaNodeFromProvider(prov_raw, &mut hnode), S_OK);
            assert_eq!((*prov).inner.refs.load(Ordering::Acquire), 2);
            (*prov).inner.reenter_node.store(hnode as usize, Ordering::Release);
            let mut val = Variant { vt: VT_EMPTY, r1: 0, r2: 0, r3: 0, val1: 0, val2: 0 };
            assert_eq!(UiaGetPropertyValue(hnode, UIA_NAME_PROP, &mut val), S_OK);
            assert_eq!(val.vt, VT_I4);
            assert_eq!(val.val1, 77);
            assert_eq!((*prov).inner.refs.load(Ordering::Acquire), 1);

            // 2. UiaReturnRawElementProvider + UiaDisconnectProvider leaks zero COM refs.
            let hwnd1 = 0x8811usize as HWND;
            let tok1 = UiaReturnRawElementProvider(hwnd1, 0, UIA_ROOT_OBJECT_ID, prov_raw);
            assert!(tok1 > 0);
            assert_eq!((*prov).inner.refs.load(Ordering::Acquire), 3); // caller + hwnd_providers + provider_tokens
            assert_eq!(UiaDisconnectProvider(prov_raw), S_OK);
            assert_eq!((*prov).inner.refs.load(Ordering::Acquire), 1);

            // 3. UiaReturnRawElementProvider + window-destroy (0, 0, NULL) leaks zero COM refs.
            let hwnd2 = 0x8822usize as HWND;
            let tok2 = UiaReturnRawElementProvider(hwnd2, 0, UIA_ROOT_OBJECT_ID, prov_raw);
            assert!(tok2 > 0);
            assert_eq!((*prov).inner.refs.load(Ordering::Acquire), 3);
            assert_eq!(UiaReturnRawElementProvider(hwnd2, 0, 0, std::ptr::null_mut()), 0);
            assert_eq!((*prov).inner.refs.load(Ordering::Acquire), 1);
            drop(Box::from_raw(prov));

            // 4. CUIAutomation8 full 64-slot vtable dispatch (IUIAutomation + IUIAutomation2).
            let mut uia: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_ui_automation(&CLSID_CUI_AUTOMATION8, &IID_IUI_AUTOMATION2, &mut uia), S_OK);
            // Slot 3: CompareElements -> honest E_NOTIMPL (no OOB jump!)
            assert_eq!(com_call_slot(uia, 3, 0, 0, 0), E_NOTIMPL);
            // Slot 41: RemoveAllEventHandlers -> S_OK
            assert_eq!(com_call_slot(uia, 41, 0, 0, 0), S_OK);
            // Slot 54: get_ReservedNotSupportedValue
            let mut ns_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(uia, 54, (&mut ns_ptr as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert!(!ns_ptr.is_null());
            // Slot 58/59: IUIAutomation2::AutoSetFocus get/put
            let mut asf: BOOL = FALSE;
            assert_eq!(com_call_slot(uia, 58, (&mut asf as *mut BOOL) as u64, 0, 0), S_OK);
            assert_eq!(asf, TRUE);
            assert_eq!(com_call_slot(uia, 59, FALSE as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(uia, 58, (&mut asf as *mut BOOL) as u64, 0, 0), S_OK);
            assert_eq!(asf, FALSE);
            // Slot 62/63: IUIAutomation2::TransactionTimeout get/put (last slot, index 63)
            let mut tto = 0u32;
            assert_eq!(com_call_slot(uia, 63, 45_000u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(uia, 62, (&mut tto as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(tto, 45_000);
            com_call_release(uia);
        }
    }
}
