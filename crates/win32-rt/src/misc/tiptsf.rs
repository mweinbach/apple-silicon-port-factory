// Ported from Wine 11.23 dlls/tiptsf/ and include/peninputpanel.idl (LGPL-2.1-or-later)
//! `tiptsf.dll`: Tablet PC Input Panel Text Services Framework integration.
//!
//! Provides `CLSID_TextInputPanel` (`ITextInputPanel` COM interface, 28 slots)
//! with stateful property and event-sink management, plus caret tracking and
//! hook exports from `tiptsf.spec`.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HRESULT, HWND, S_FALSE, S_OK, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 include/peninputpanel.idl
pub const CLSID_TextInputPanel: Guid = guid("f9b189d7-228b-4f2b-8650-b97f59e02c8c");
pub const IID_ITextInputPanel: Guid = guid("6b6a65a5-6af3-46c2-b6ea-56cd1f80df71");
pub const IID_ITextInputPanelEventSink: Guid = guid("27560408-8e64-4fe1-804e-421201584b31");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// InteractionMode enum
pub const InteractionMode_InPlace: i32 = 0;
pub const InteractionMode_Floating: i32 = 1;
pub const InteractionMode_DockedTop: i32 = 2;
pub const InteractionMode_DockedBottom: i32 = 3;

// InPlaceState enum
pub const InPlaceState_Auto: i32 = 0;
pub const InPlaceState_HoverTarget: i32 = 1;
pub const InPlaceState_Expanded: i32 = 2;

// InPlaceDirection enum
pub const InPlaceDirection_Auto: i32 = 0;
pub const InPlaceDirection_Bottom: i32 = 1;
pub const InPlaceDirection_Top: i32 = 2;

// PanelInputArea enum
pub const PanelInputArea_Auto: i32 = 0;
pub const PanelInputArea_Keyboard: i32 = 1;
pub const PanelInputArea_WritingPad: i32 = 2;
pub const PanelInputArea_CharacterPad: i32 = 3;

// CorrectionMode enum
pub const CorrectionMode_NotVisible: i32 = 0;
pub const CorrectionMode_PreInsertion: i32 = 1;
pub const CorrectionMode_PostInsertionCollapsed: i32 = 2;
pub const CorrectionMode_PostInsertionExpanded: i32 = 3;

// CorrectionPosition enum
pub const CorrectionPosition_Auto: i32 = 0;
pub const CorrectionPosition_Bottom: i32 = 1;
pub const CorrectionPosition_Top: i32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TipRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

const _: () = assert!(std::mem::size_of::<TipRect>() == 16);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

static TRACKED_CARET_HWNDS: LazyLock<Mutex<HashSet<usize>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

// ---------------------------------------------------------------------------
// ITextInputPanel (28 vtable slots: IUnknown 3 + 25 methods)
// ---------------------------------------------------------------------------

struct PanelState {
    attached_edit_window: usize,
    interaction_mode: i32,
    default_in_place_state: i32,
    current_in_place_state: i32,
    default_input_area: i32,
    current_input_area: i32,
    correction_mode: i32,
    preferred_direction: i32,
    expand_post_insertion_correction: bool,
    in_place_visible_on_focus: bool,
    visible: bool,
    bounding_rect: TipRect,
    hover_x: i32,
    hover_y: i32,
    sinks: Vec<(usize, u32)>,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            attached_edit_window: 0,
            interaction_mode: InteractionMode_InPlace,
            default_in_place_state: InPlaceState_Auto,
            current_in_place_state: InPlaceState_Auto,
            default_input_area: PanelInputArea_Auto,
            current_input_area: PanelInputArea_Keyboard,
            correction_mode: CorrectionMode_NotVisible,
            preferred_direction: InPlaceDirection_Auto,
            expand_post_insertion_correction: false,
            in_place_visible_on_focus: true,
            visible: false,
            bounding_rect: TipRect::default(),
            hover_x: 0,
            hover_y: 0,
            sinks: Vec::new(),
        }
    }
}

struct TextInputPanelInner {
    state: Mutex<PanelState>,
}

impl Drop for TextInputPanelInner {
    fn drop(&mut self) {
        let sinks = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.sinks)
        };
        // Release all advised COM sinks strictly outside the Mutex lock.
        for (ptr, _) in sinks {
            if ptr != 0 {
                unsafe { com_call_release(ptr as *mut c_void) };
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PPanel = *mut ComObj<TextInputPanelInner>;

unsafe extern "win64" fn panel_qi(
    this: PPanel,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ITextInputPanel])
}

unsafe extern "win64" fn panel_get_attached_edit_window(
    this: PPanel,
    window: *mut HWND,
) -> HRESULT {
    if window.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(window, st.attached_edit_window as HWND);
    S_OK
}

unsafe extern "win64" fn panel_put_attached_edit_window(this: PPanel, window: HWND) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.attached_edit_window = window as usize;
    S_OK
}

unsafe extern "win64" fn panel_get_current_interaction_mode(
    this: PPanel,
    mode: *mut i32,
) -> HRESULT {
    if mode.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(mode, st.interaction_mode);
    S_OK
}

unsafe extern "win64" fn panel_get_default_in_place_state(
    this: PPanel,
    state: *mut i32,
) -> HRESULT {
    if state.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(state, st.default_in_place_state);
    S_OK
}

unsafe extern "win64" fn panel_put_default_in_place_state(this: PPanel, state: i32) -> HRESULT {
    if this.is_null() || !(InPlaceState_Auto..=InPlaceState_Expanded).contains(&state) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.default_in_place_state = state;
    st.current_in_place_state = state;
    S_OK
}

unsafe extern "win64" fn panel_get_current_in_place_state(
    this: PPanel,
    state: *mut i32,
) -> HRESULT {
    if state.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(state, st.current_in_place_state);
    S_OK
}

unsafe extern "win64" fn panel_get_default_input_area(this: PPanel, area: *mut i32) -> HRESULT {
    if area.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(area, st.default_input_area);
    S_OK
}

unsafe extern "win64" fn panel_put_default_input_area(this: PPanel, area: i32) -> HRESULT {
    if this.is_null() || !(PanelInputArea_Auto..=PanelInputArea_CharacterPad).contains(&area) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.default_input_area = area;
    if area != PanelInputArea_Auto {
        st.current_input_area = area;
    }
    S_OK
}

unsafe extern "win64" fn panel_get_current_input_area(this: PPanel, area: *mut i32) -> HRESULT {
    if area.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(area, st.current_input_area);
    S_OK
}

unsafe extern "win64" fn panel_get_current_correction_mode(
    this: PPanel,
    mode: *mut i32,
) -> HRESULT {
    if mode.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(mode, st.correction_mode);
    S_OK
}

unsafe extern "win64" fn panel_get_preferred_in_place_direction(
    this: PPanel,
    direction: *mut i32,
) -> HRESULT {
    if direction.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(direction, st.preferred_direction);
    S_OK
}

unsafe extern "win64" fn panel_put_preferred_in_place_direction(
    this: PPanel,
    direction: i32,
) -> HRESULT {
    if this.is_null() || !(InPlaceDirection_Auto..=InPlaceDirection_Top).contains(&direction) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.preferred_direction = direction;
    S_OK
}

unsafe extern "win64" fn panel_get_expand_post_insertion_correction(
    this: PPanel,
    expand: *mut BOOL,
) -> HRESULT {
    if expand.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        expand,
        if st.expand_post_insertion_correction {
            TRUE
        } else {
            FALSE
        },
    );
    S_OK
}

unsafe extern "win64" fn panel_put_expand_post_insertion_correction(
    this: PPanel,
    expand: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.expand_post_insertion_correction = expand != 0;
    S_OK
}

unsafe extern "win64" fn panel_get_in_place_visible_on_focus(
    this: PPanel,
    visible: *mut BOOL,
) -> HRESULT {
    if visible.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        visible,
        if st.in_place_visible_on_focus {
            TRUE
        } else {
            FALSE
        },
    );
    S_OK
}

unsafe extern "win64" fn panel_put_in_place_visible_on_focus(
    this: PPanel,
    visible: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.in_place_visible_on_focus = visible != 0;
    S_OK
}

unsafe extern "win64" fn panel_get_in_place_bounding_rectangle(
    this: PPanel,
    bounding_rect: *mut TipRect,
) -> HRESULT {
    if bounding_rect.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(bounding_rect, st.bounding_rect);
    S_OK
}

unsafe extern "win64" fn panel_get_pop_up_correction_height(
    _this: PPanel,
    height: *mut i32,
) -> HRESULT {
    if height.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(height, 0);
    S_OK
}

unsafe extern "win64" fn panel_get_pop_down_correction_height(
    _this: PPanel,
    height: *mut i32,
) -> HRESULT {
    if height.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(height, 0);
    S_OK
}

unsafe extern "win64" fn panel_commit_pending_input(_this: PPanel) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn panel_set_in_place_visibility(this: PPanel, visible: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.visible = visible != 0;
    S_OK
}

unsafe extern "win64" fn panel_set_in_place_position(
    this: PPanel,
    x: i32,
    y: i32,
    position: i32,
) -> HRESULT {
    if this.is_null() || !(CorrectionPosition_Auto..=CorrectionPosition_Top).contains(&position) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let width = st.bounding_rect.right.saturating_sub(st.bounding_rect.left);
    let height = st.bounding_rect.bottom.saturating_sub(st.bounding_rect.top);
    st.bounding_rect = TipRect {
        left: x,
        top: y,
        right: x.saturating_add(width),
        bottom: y.saturating_add(height),
    };
    S_OK
}

unsafe extern "win64" fn panel_set_in_place_hover_target_position(
    this: PPanel,
    x: i32,
    y: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.hover_x = x;
    st.hover_y = y;
    S_OK
}

unsafe extern "win64" fn panel_advise(this: PPanel, sink: *mut c_void, mask: u32) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return E_INVALIDARG;
    }
    let sink_key = sink as usize;
    // Check if already advised before calling AddRef outside lock.
    {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.sinks.iter_mut().find(|(p, _)| *p == sink_key) {
            entry.1 = mask;
            return S_OK;
        }
    }
    // Call AddRef strictly outside the Mutex lock.
    com_call_add_ref(sink);
    let duplicate = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.sinks.iter_mut().find(|(p, _)| *p == sink_key) {
            entry.1 = mask;
            true
        } else {
            st.sinks.push((sink_key, mask));
            false
        }
    };
    if duplicate {
        com_call_release(sink);
    }
    S_OK
}

unsafe extern "win64" fn panel_unadvise(this: PPanel, sink: *mut c_void) -> HRESULT {
    if this.is_null() || sink.is_null() {
        return E_INVALIDARG;
    }
    let sink_key = sink as usize;
    let removed = {
        let mut st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.sinks.iter().position(|(p, _)| *p == sink_key) {
            st.sinks.swap_remove(idx);
            true
        } else {
            false
        }
    };
    if removed {
        // Call Release strictly outside the Mutex lock.
        com_call_release(sink);
        S_OK
    } else {
        E_INVALIDARG
    }
}

fn text_input_panel_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 28]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            panel_qi as *const () as usize,
            com_add_ref::<TextInputPanelInner> as *const () as usize,
            com_release::<TextInputPanelInner> as *const () as usize,
            panel_get_attached_edit_window as *const () as usize,
            panel_put_attached_edit_window as *const () as usize,
            panel_get_current_interaction_mode as *const () as usize,
            panel_get_default_in_place_state as *const () as usize,
            panel_put_default_in_place_state as *const () as usize,
            panel_get_current_in_place_state as *const () as usize,
            panel_get_default_input_area as *const () as usize,
            panel_put_default_input_area as *const () as usize,
            panel_get_current_input_area as *const () as usize,
            panel_get_current_correction_mode as *const () as usize,
            panel_get_preferred_in_place_direction as *const () as usize,
            panel_put_preferred_in_place_direction as *const () as usize,
            panel_get_expand_post_insertion_correction as *const () as usize,
            panel_put_expand_post_insertion_correction as *const () as usize,
            panel_get_in_place_visible_on_focus as *const () as usize,
            panel_put_in_place_visible_on_focus as *const () as usize,
            panel_get_in_place_bounding_rectangle as *const () as usize,
            panel_get_pop_up_correction_height as *const () as usize,
            panel_get_pop_down_correction_height as *const () as usize,
            panel_commit_pending_input as *const () as usize,
            panel_set_in_place_visibility as *const () as usize,
            panel_set_in_place_position as *const () as usize,
            panel_set_in_place_hover_target_position as *const () as usize,
            panel_advise as *const () as usize,
            panel_unadvise as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

struct TipClassFactory;

impl Drop for TipClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<TipClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PClassFac,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PClassFac,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let panel = ComObj::new(
        text_input_panel_vtbl(),
        TextInputPanelInner {
            state: Mutex::new(PanelState::default()),
        },
    );
    let hr = panel_qi(panel, riid, ppv);
    ComObj::release(panel);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PClassFac, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<TipClassFactory> as *const () as usize,
            com_release::<TipClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 tiptsf.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AdviseHook(_hwnd: HWND, _flags: u32) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn UnadviseHook(_hwnd: HWND) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn StartCaretTracking(hwnd: HWND) -> HRESULT {
    if hwnd.is_null() {
        return E_INVALIDARG;
    }
    TRACKED_CARET_HWNDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hwnd as usize);
    S_OK
}

pub unsafe extern "win64" fn EndCaretTracking(hwnd: HWND) -> HRESULT {
    if hwnd.is_null() {
        return E_INVALIDARG;
    }
    TRACKED_CARET_HWNDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hwnd as usize));
    S_OK
}

pub unsafe extern "win64" fn ProcessCaretEvents(
    _hwnd: HWND,
    _event: u32,
    _id_object: i32,
    _id_child: i32,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn ProcessCiceroCaretEvent(
    _hwnd: HWND,
    _event: u32,
    _id_object: i32,
    _id_child: i32,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn RestrictedModeMsgWndProc(
    _hwnd: HWND,
    _msg: u32,
    _wparam: usize,
    _lparam: isize,
) -> isize {
    0
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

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
    if clsid != CLSID_TextInputPanel {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if riid.is_null() {
        return E_INVALIDARG;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), TipClassFactory);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot_raw, IID_IUnknown};
    use crate::types::E_NOINTERFACE;

    struct DummySink;

    unsafe extern "win64" fn dummy_sink_qi(
        this: *mut ComObj<DummySink>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_ITextInputPanelEventSink])
    }

    fn dummy_sink_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                dummy_sink_qi as *const () as usize,
                com_add_ref::<DummySink> as *const () as usize,
                com_release::<DummySink> as *const () as usize,
            ]
        })
    }

    #[test]
    fn exports_present_in_tiptsf_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "tiptsf.dll")
            .expect("tiptsf.dll registered");
        for sym in [
            "AdviseHook",
            "EndCaretTracking",
            "ProcessCaretEvents",
            "ProcessCiceroCaretEvent",
            "RestrictedModeMsgWndProc",
            "StartCaretTracking",
            "UnadviseHook",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn text_input_panel_properties_and_sink_refcounting() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_TextInputPanel, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut panel: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        &IID_ITextInputPanel as *const Guid as u64,
                        &mut panel as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert!(!panel.is_null());

            // Attached edit window roundtrip.
            let hwnd = 0x1234_5678usize as HWND;
            assert_eq!(
                com_call_slot_raw(panel, 4, &[hwnd as u64]),
                Some(S_OK as u32 as u64)
            );
            let mut got_hwnd: HWND = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(panel, 3, &[&mut got_hwnd as *mut _ as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(got_hwnd, hwnd);

            // DefaultInPlaceState & DefaultInputArea validation + roundtrip.
            assert_eq!(
                com_call_slot_raw(panel, 7, &[InPlaceState_Expanded as u64]),
                Some(S_OK as u32 as u64)
            );
            let mut st: i32 = -1;
            assert_eq!(
                com_call_slot_raw(panel, 8, &[&mut st as *mut _ as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(st, InPlaceState_Expanded);
            assert_eq!(
                com_call_slot_raw(panel, 7, &[99]),
                Some(E_INVALIDARG as u32 as u64)
            );

            assert_eq!(
                com_call_slot_raw(panel, 10, &[PanelInputArea_WritingPad as u64]),
                Some(S_OK as u32 as u64)
            );
            let mut area: i32 = -1;
            assert_eq!(
                com_call_slot_raw(panel, 11, &[&mut area as *mut _ as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(area, PanelInputArea_WritingPad);

            // Position + bounding rectangle read via unaligned buffer.
            assert_eq!(
                com_call_slot_raw(panel, 24, &[100, 200, CorrectionPosition_Bottom as u64]),
                Some(S_OK as u32 as u64)
            );
            let mut raw = [0u8; 24];
            let unaligned_rect = raw.as_mut_ptr().add(1) as *mut TipRect;
            assert_eq!(
                com_call_slot_raw(panel, 19, &[unaligned_rect as u64]),
                Some(S_OK as u32 as u64)
            );
            let r = std::ptr::read_unaligned(unaligned_rect);
            assert_eq!(r.left, 100);
            assert_eq!(r.top, 200);

            // Advise / Unadvise sink refcounting.
            let sink = ComObj::new(dummy_sink_vtbl(), DummySink);
            assert_eq!(ComObj::ref_count(sink), 1);
            assert_eq!(
                com_call_slot_raw(panel, 26, &[sink as u64, 0xFFFF]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(ComObj::ref_count(sink), 2);
            // Re-advising same sink updates mask without double AddRef.
            assert_eq!(
                com_call_slot_raw(panel, 26, &[sink as u64, 0x00FF]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(ComObj::ref_count(sink), 2);
            assert_eq!(
                com_call_slot_raw(panel, 27, &[sink as u64]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(ComObj::ref_count(sink), 1);
            // Unadvising again returns E_INVALIDARG.
            assert_eq!(
                com_call_slot_raw(panel, 27, &[sink as u64]),
                Some(E_INVALIDARG as u32 as u64)
            );

            // Advise once more and verify Panel Drop releases it.
            assert_eq!(
                com_call_slot_raw(panel, 26, &[sink as u64, 1]),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(ComObj::ref_count(sink), 2);

            // Unknown IID returns E_NOINTERFACE.
            let mut bad: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    panel,
                    0,
                    &[&Guid::ZERO as *const Guid as u64, &mut bad as *mut _ as u64]
                ),
                Some(E_NOINTERFACE as u32 as u64)
            );
            assert!(bad.is_null());

            // IID_IUnknown succeeds.
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    panel,
                    0,
                    &[
                        &IID_IUnknown as *const Guid as u64,
                        &mut unk as *mut _ as u64
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert_eq!(unk, panel);
            com_call_release(unk);

            com_call_release(panel);
            assert_eq!(ComObj::ref_count(sink), 1);
            ComObj::release(sink);

            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn caret_tracking_and_hook_exports() {
        unsafe {
            let hwnd = 0x2000usize as HWND;
            assert_eq!(StartCaretTracking(std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(StartCaretTracking(hwnd), S_OK);
            assert_eq!(ProcessCaretEvents(hwnd, 0x800B, -8, 0), S_OK);
            assert_eq!(ProcessCiceroCaretEvent(hwnd, 0x800B, -8, 0), S_OK);
            assert_eq!(EndCaretTracking(hwnd), S_OK);
            assert_eq!(EndCaretTracking(std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(AdviseHook(hwnd, 0), E_NOTIMPL);
            assert_eq!(UnadviseHook(hwnd), E_NOTIMPL);
            assert_eq!(RestrictedModeMsgWndProc(hwnd, 0, 0, 0), 0);
        }
    }
}
