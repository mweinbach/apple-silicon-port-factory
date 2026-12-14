// Configuration handling adapted from Wine 12.0-rc2 dlls/ninput/main.c
// (LGPL-2.1-or-later), Copyright 2018 Andrey Gusev.
// The packet recognizer and newer Windows SDK APIs are native implementations.
//! `ninput.dll`: Windows Interaction Context API (`HINTERACTIONCONTEXT`).
//!
//! Provides opaque handle-validated interaction context lifecycle, property
//! management (`MEASUREMENT_UNITS`, `INTERACTION_UI_FEEDBACK`, `FILTER_POINTERS`),
//! per-interaction configuration flags (`MANIPULATION`, `TAP`, `SECONDARY_TAP`,
//! `HOLD`, `DRAG`, `CROSS_SLIDE`), cross-slide / inertia / mouse-wheel / pivot
//! parameters, pointer registration (`AddPointerInteractionContext` /
//! `RemovePointerInteractionContext`), pointer packet buffering & frame
//! processing with tap, hold and manipulation output callbacks, and state queries.
//! Hold timing is driven by packet timestamps. No background timer is created.

mod recognition;

use recognition::{Gesture, Group, Settings, MAX_TOUCH_COUNT};

use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

mod retail;
mod pen175;

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "DefaultInputHandler", ptr: crate::Ptr(pen175::DefaultInputHandler as *const ()) },
    crate::Export { name: "#2506", ptr: crate::Ptr(pen175::ConfigureDownlevelInput as *const ()) },
    crate::Export { name: "#2500", ptr: crate::Ptr(retail::GetInertiaEndInteractionContext as *const ()) },
    crate::Export { name: "#2501", ptr: crate::Ptr(retail::ProcessInertiaWithTimeInteractionContext as *const ()) },
    crate::Export { name: "#2503", ptr: crate::Ptr(retail::TransformOutputInteractionContext as *const ()) },
    crate::Export { name: "#2504", ptr: crate::Ptr(retail::SetInertiaInitialTimeInteractionContext as *const ()) },
    crate::Export { name: "#2505", ptr: crate::Ptr(retail::OutputPredictionInteractionContext as *const ()) },

    crate::Export {
        name: "SetTapParameterInteractionContext",
        ptr: crate::Ptr(crate::bridge_entry!(set_tap_parameter_impl)),
    },
    crate::Export {
        name: "SetHoldParameterInteractionContext",
        ptr: crate::Ptr(crate::bridge_entry!(set_hold_parameter_impl)),
    },
    crate::Export {
        name: "SetTranslationParameterInteractionContext",
        ptr: crate::Ptr(crate::bridge_entry!(set_translation_parameter_impl)),
    },
    crate::Export {
        name: "SetInertiaParameterInteractionContext",
        ptr: crate::Ptr(crate::bridge_entry!(set_inertia_parameter_impl)),
    },
    crate::Export {
        name: "SetMouseWheelParameterInteractionContext",
        ptr: crate::Ptr(crate::bridge_entry!(set_mouse_wheel_parameter_impl)),
    },
    crate::Export {
        name: "SetPivotInteractionContext",
        ptr: crate::Ptr(crate::bridge_entry!(set_pivot_impl)),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DefaultInputHandler"),
    (2500, "#2500"),
    (2501, "#2501"),
    (2502, "NINPUT_2502"),
    (2503, "#2503"),
    (2504, "#2504"),
    (2505, "#2505"),
    (2506, "#2506"),
];

// ---------------------------------------------------------------------------
// Constants & Win64 ABI Structures (<interactioncontext.h>, <winuser.h>)
// ---------------------------------------------------------------------------

const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;

pub const INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS: u32 = 1;
pub const INTERACTION_CONTEXT_PROPERTY_INTERACTION_UI_FEEDBACK: u32 = 2;
pub const INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS: u32 = 3;

pub const INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_HIMETRIC: u32 = 1;
pub const INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN: u32 = 2;

pub const INTERACTION_ID_NONE: u32 = 0;
pub const INTERACTION_ID_MANIPULATION: u32 = 1;
pub const INTERACTION_ID_TAP: u32 = 2;
pub const INTERACTION_ID_SECONDARY_TAP: u32 = 3;
pub const INTERACTION_ID_HOLD: u32 = 4;
pub const INTERACTION_ID_DRAG: u32 = 5;
pub const INTERACTION_ID_CROSS_SLIDE: u32 = 6;

pub const INTERACTION_FLAG_NONE: u32 = 0x0000_0000;
pub const INTERACTION_FLAG_BEGIN: u32 = 0x0000_0001;
pub const INTERACTION_FLAG_END: u32 = 0x0000_0002;
pub const INTERACTION_FLAG_CANCEL: u32 = 0x0000_0004;
pub const INTERACTION_FLAG_INERTIA: u32 = 0x0000_0008;

pub const INTERACTION_CONFIGURATION_FLAG_NONE: u32 = 0x0000_0000;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION: u32 = 0x0000_0001;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X: u32 = 0x0000_0002;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_Y: u32 = 0x0000_0004;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION: u32 = 0x0000_0008;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING: u32 = 0x0000_0010;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA: u32 = 0x0000_0020;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION_INERTIA: u32 = 0x0000_0040;
pub const INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING_INERTIA: u32 = 0x0000_0080;
pub const INTERACTION_CONFIGURATION_FLAG_TAP: u32 = 0x0000_0001;

pub const INTERACTION_STATE_IDLE: u32 = 0;
pub const INTERACTION_STATE_IN_INTERACTION: u32 = 1;
pub const INTERACTION_STATE_POSSIBLE_DOUBLE_TAP: u32 = 2;

pub const INERTIA_PARAMETER_TRANSLATION_DECELERATION: u32 = 1;
pub const INERTIA_PARAMETER_TRANSLATION_DISPLACEMENT: u32 = 2;
pub const INERTIA_PARAMETER_ROTATION_DECELERATION: u32 = 3;
pub const INERTIA_PARAMETER_ROTATION_ANGLE: u32 = 4;
pub const INERTIA_PARAMETER_EXPANSION_DECELERATION: u32 = 5;
pub const INERTIA_PARAMETER_EXPANSION_EXPANSION: u32 = 6;

pub const MOUSE_WHEEL_PARAMETER_CHAR_TRANSLATION_X: u32 = 1;
pub const MOUSE_WHEEL_PARAMETER_CHAR_TRANSLATION_Y: u32 = 2;
pub const MOUSE_WHEEL_PARAMETER_DELTA_SCALE: u32 = 3;
pub const MOUSE_WHEEL_PARAMETER_DELTA_ROTATION: u32 = 4;
pub const MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_X: u32 = 5;
pub const MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_Y: u32 = 6;

pub const CROSS_SLIDE_THRESHOLD_SELECT_START: u32 = 0;
pub const CROSS_SLIDE_THRESHOLD_SPEED_BUMP_START: u32 = 1;
pub const CROSS_SLIDE_THRESHOLD_SPEED_BUMP_END: u32 = 2;
pub const CROSS_SLIDE_THRESHOLD_REARRANGE_START: u32 = 3;
pub const CROSS_SLIDE_THRESHOLD_COUNT: u32 = 4;

// POINTER_FLAGS bits (<winuser.h>)
const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
const POINTER_FLAG_UPDATE: u32 = 0x0002_0000;
const POINTER_FLAG_UP: u32 = 0x0004_0000;
const POINTER_FLAG_CANCELED: u32 = 0x0000_8000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct INTERACTION_CONTEXT_CONFIGURATION {
    pub interaction_id: u32,
    pub enable: u32,
}
const _: () = assert!(std::mem::size_of::<INTERACTION_CONTEXT_CONFIGURATION>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CROSS_SLIDE_PARAMETER {
    pub threshold: u32,
    pub distance: f32,
}
const _: () = assert!(std::mem::size_of::<CROSS_SLIDE_PARAMETER>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct POINTER_INFO {
    pub pointer_type: u32,
    pub pointer_id: u32,
    pub frame_id: u32,
    pub pointer_flags: u32,
    pub source_device: usize,
    pub hwnd_target: usize,
    pub pt_pixel_location: POINT,
    pub pt_himetric_location: POINT,
    pub pt_pixel_location_raw: POINT,
    pub pt_himetric_location_raw: POINT,
    pub dw_time: u32,
    pub history_count: u32,
    pub input_data: i32,
    pub dw_key_states: u32,
    pub performance_count: u64,
    pub button_change_type: i32,
}
const _: () = assert!(std::mem::size_of::<POINTER_INFO>() == 96);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MANIPULATION_TRANSFORM {
    pub translation_x: f32,
    pub translation_y: f32,
    pub scale: f32,
    pub expansion: f32,
    pub rotation: f32,
}
const _: () = assert!(std::mem::size_of::<MANIPULATION_TRANSFORM>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MANIPULATION_VELOCITY {
    pub velocity_x: f32,
    pub velocity_y: f32,
    pub velocity_expansion: f32,
    pub velocity_angular: f32,
}
const _: () = assert!(std::mem::size_of::<MANIPULATION_VELOCITY>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct INTERACTION_ARGUMENTS_MANIPULATION {
    pub delta: MANIPULATION_TRANSFORM,
    pub cumulative: MANIPULATION_TRANSFORM,
    pub velocity: MANIPULATION_VELOCITY,
    pub rails_state: u32,
}
const _: () = assert!(std::mem::size_of::<INTERACTION_ARGUMENTS_MANIPULATION>() == 60);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct INTERACTION_CONTEXT_OUTPUT {
    pub interaction_id: u32,
    pub interaction_flags: u32,
    pub input_type: u32,
    pub x: f32,
    pub y: f32,
    pub arguments: INTERACTION_ARGUMENTS_MANIPULATION,
}
const _: () = assert!(std::mem::size_of::<INTERACTION_CONTEXT_OUTPUT>() == 80);

/// The v2 ABI inserts two contact counts before the coordinate fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct INTERACTION_CONTEXT_OUTPUT2 {
    pub interaction_id: u32,
    pub interaction_flags: u32,
    pub input_type: u32,
    pub contact_count: u32,
    pub current_contact_count: u32,
    pub x: f32,
    pub y: f32,
    pub arguments: INTERACTION_ARGUMENTS_MANIPULATION,
}
const _: () = assert!(std::mem::size_of::<INTERACTION_CONTEXT_OUTPUT2>() == 88);

#[derive(Default, Clone, Copy, Debug)]
struct Callback {
    function: usize,
    data: usize,
    version2: bool,
}

// ---------------------------------------------------------------------------
// Interaction Context State Table
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct InteractionContext {
    measurement_units: u32,
    ui_feedback: u32,
    filter_pointers: u32,
    config_flags: [u32; 6],
    registered_pointers: HashSet<u32>,
    buffered_packets: Vec<POINTER_INFO>,
    callback: Callback,
    settings: Settings,
    gesture: Gesture,
    pivot: (f32, f32, f32),
    inertia_params: HashMap<u32, f32>,
    mouse_wheel_params: HashMap<u32, f32>,
    cross_slide_params: [f32; 4],
}

impl InteractionContext {
    fn new() -> Self {
        Self {
            measurement_units: INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_HIMETRIC,
            ui_feedback: TRUE as u32,
            filter_pointers: TRUE as u32,
            config_flags: [INTERACTION_CONFIGURATION_FLAG_NONE; 6],
            registered_pointers: HashSet::new(),
            buffered_packets: Vec::new(),
            callback: Callback::default(),
            settings: Settings::default(),
            gesture: Gesture::default(),
            pivot: (0.0, 0.0, 0.0),
            inertia_params: HashMap::new(),
            mouse_wheel_params: HashMap::new(),
            cross_slide_params: [0.0; 4],
        }
    }

    fn reset(&mut self) {
        *self = Self { callback: self.callback, ..Self::new() };
    }

    fn pointer_coords(&self, info: &POINTER_INFO) -> (f32, f32) {
        if self.measurement_units == INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN {
            (info.pt_pixel_location.x as f32, info.pt_pixel_location.y as f32)
        } else {
            (info.pt_himetric_location.x as f32, info.pt_himetric_location.y as f32)
        }
    }

}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x4E49_0001);
static CONTEXTS: OnceLock<Mutex<HashMap<usize, InteractionContext>>> = OnceLock::new();

fn contexts() -> &'static Mutex<HashMap<usize, InteractionContext>> {
    CONTEXTS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn dispatch_outputs(handle: usize, outputs: &[INTERACTION_CONTEXT_OUTPUT2]) {
    for out in outputs {
        // Callbacks can destroy the context or replace the registration.
        // Snapshot the live registration for each event, then drop the lock.
        let callback = {
            let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
            let Some(ctx) = map.get(&handle) else { return };
            ctx.callback
        };
        if !crate::kernel32::threadpool::valid_callback(callback.function) {
            return;
        }
        let v1;
        let address = if callback.version2 {
            out as *const INTERACTION_CONTEXT_OUTPUT2 as u64
        } else {
            v1 = INTERACTION_CONTEXT_OUTPUT {
                interaction_id: out.interaction_id,
                interaction_flags: out.interaction_flags,
                input_type: out.input_type,
                x: out.x,
                y: out.y,
                arguments: out.arguments,
            };
            &v1 as *const INTERACTION_CONTEXT_OUTPUT as u64
        };
        let _guard = retail::CallbackGuard::enter(handle);
        crate::call_guest8(callback.function, callback.data as u64, address, 0, 0, 0, 0, 0, 0);
    }
}

// ---------------------------------------------------------------------------
// Win64 Exports (ninput.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateInteractionContext(handle: *mut usize) -> HRESULT {
    if handle.is_null() {
        return E_POINTER;
    }
    let id = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, InteractionContext::new());
    std::ptr::write_unaligned(handle, id);
    S_OK
}

pub unsafe extern "win64" fn DestroyInteractionContext(handle: usize) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let removed = contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&handle)
        .is_some();
    if removed {
        S_OK
    } else {
        E_HANDLE
    }
}

pub unsafe extern "win64" fn GetPropertyInteractionContext(
    handle: usize,
    property: u32,
    value: *mut u32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if value.is_null() {
        return E_POINTER;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get(&handle) else {
        return E_HANDLE;
    };
    let v = match property {
        INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS => ctx.measurement_units,
        INTERACTION_CONTEXT_PROPERTY_INTERACTION_UI_FEEDBACK => ctx.ui_feedback,
        INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS => ctx.filter_pointers,
        _ => return E_INVALIDARG,
    };
    std::ptr::write_unaligned(value, v);
    S_OK
}

pub unsafe extern "win64" fn SetPropertyInteractionContext(
    handle: usize,
    property: u32,
    value: u32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    match property {
        INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS => {
            if value != INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_HIMETRIC
                && value != INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN
            {
                return E_INVALIDARG;
            }
            if ctx.measurement_units != value {
                ctx.clear_pending_tap();
            }
            ctx.measurement_units = value;
            S_OK
        }
        INTERACTION_CONTEXT_PROPERTY_INTERACTION_UI_FEEDBACK => {
            if value != FALSE as u32 && value != TRUE as u32 {
                return E_INVALIDARG;
            }
            ctx.ui_feedback = value;
            S_OK
        }
        INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS => {
            if value != FALSE as u32 && value != TRUE as u32 {
                return E_INVALIDARG;
            }
            ctx.filter_pointers = value;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn SetInteractionConfigurationInteractionContext(
    handle: usize,
    count: u32,
    configuration: *const INTERACTION_CONTEXT_CONFIGURATION,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if count == 0 {
        return E_INVALIDARG;
    }
    if let Err(hr) = validate_elements(configuration, count as usize, false) {
        return hr;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    // Keep validation atomic, including duplicate IDs, without reserving a
    // guest-controlled number of intermediate entries.
    let mut next = ctx.config_flags;
    for i in 0..count as usize {
        let cfg = configuration.add(i).read_unaligned();
        if !(INTERACTION_ID_MANIPULATION..=INTERACTION_ID_CROSS_SLIDE).contains(&cfg.interaction_id) {
            return E_INVALIDARG;
        }
        next[(cfg.interaction_id - 1) as usize] = cfg.enable;
    }
    let tap_slot = (INTERACTION_ID_TAP - 1) as usize;
    if ctx.config_flags[tap_slot] != next[tap_slot] {
        ctx.clear_pending_tap();
    }
    ctx.config_flags = next;
    S_OK
}

pub unsafe extern "win64" fn GetInteractionConfigurationInteractionContext(
    handle: usize,
    count: u32,
    configuration: *mut INTERACTION_CONTEXT_CONFIGURATION,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get(&handle) else {
        return E_HANDLE;
    };
    if count == 0 {
        return S_OK;
    }
    if let Err(hr) = validate_elements(configuration.cast_const(), count as usize, true) {
        return hr;
    }
    for i in 0..count as usize {
        let id = configuration.add(i).read_unaligned().interaction_id;
        if !(INTERACTION_ID_MANIPULATION..=INTERACTION_ID_CROSS_SLIDE).contains(&id) {
            return E_INVALIDARG;
        }
    }
    for i in 0..count as usize {
        let item = configuration.add(i);
        let id = item.read_unaligned().interaction_id;
        let Some(&flags) = ctx.config_flags.get(id.wrapping_sub(1) as usize) else {
            return E_INVALIDARG;
        };
        std::ptr::addr_of_mut!((*item).enable).write_unaligned(flags);
    }
    S_OK
}

pub unsafe extern "win64" fn RegisterOutputCallbackInteractionContext(
    handle: usize,
    callback: usize,
    data: *mut c_void,
) -> HRESULT {
    register_callback(handle, callback, data, false)
}

pub unsafe extern "win64" fn RegisterOutputCallbackInteractionContext2(
    handle: usize,
    callback: usize,
    data: *mut c_void,
) -> HRESULT {
    register_callback(handle, callback, data, true)
}

fn register_callback(handle: usize, function: usize, data: *mut c_void, version2: bool) -> HRESULT {
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.callback = Callback { function, data: data as usize, version2 };
    S_OK
}

pub unsafe extern "win64" fn AddPointerInteractionContext(handle: usize, pointer_id: u32) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.registered_pointers.insert(pointer_id);
    S_OK
}

pub unsafe extern "win64" fn RemovePointerInteractionContext(
    handle: usize,
    pointer_id: u32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.registered_pointers.remove(&pointer_id);
    if ctx.filter_pointers != 0 {
        ctx.gesture.remove(pointer_id);
    }
    S_OK
}

fn validate_elements<T>(packets: *const T, count: usize, write: bool) -> Result<(), HRESULT> {
    let bytes = count.checked_mul(std::mem::size_of::<T>()).ok_or(E_INVALIDARG)?;
    if bytes > isize::MAX as usize {
        return Err(E_INVALIDARG);
    }
    if packets.is_null() || crate::kernel32::memory::inaccessible(packets as usize, bytes, write).is_some() {
        return Err(E_POINTER);
    }
    Ok(())
}

pub unsafe extern "win64" fn BufferPointerPacketsInteractionContext(
    handle: usize,
    entries_count: u32,
    pointer_info: *const POINTER_INFO,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if entries_count == 0 {
        return E_INVALIDARG;
    }
    let count = entries_count as usize;
    if let Err(hr) = validate_elements(pointer_info, count, false) {
        return hr;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    let first = pointer_info.read_unaligned();
    let start = ctx.buffered_packets.len();
    if ctx.buffered_packets.try_reserve(count).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        let packet = pointer_info.add(i).read_unaligned();
        if packet.pointer_id != first.pointer_id {
            ctx.buffered_packets.truncate(start);
            return E_INVALIDARG;
        }
        ctx.buffered_packets.push(packet);
    }
    // GetPointerInfoHistory returns the most recent packet first. Standalone
    // packets and already ordered synthetic histories need no reversal.
    let last = ctx.buffered_packets.last().unwrap();
    if last.pointer_flags & POINTER_FLAG_DOWN != 0
        || (first.dw_time.wrapping_sub(last.dw_time) as i32) > 0
        || first.performance_count > last.performance_count
    {
        ctx.buffered_packets[start..].reverse();
    }
    S_OK
}

pub unsafe extern "win64" fn ProcessBufferedPacketsInteractionContext(handle: usize) -> HRESULT {
    let mut outputs = Vec::new();
    {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        for packet in std::mem::take(&mut ctx.buffered_packets) {
            ctx.process_frame(std::slice::from_ref(&packet), &mut outputs);
        }
    }
    dispatch_outputs(handle, &outputs);
    S_OK
}

pub unsafe extern "win64" fn ProcessPointerFramesInteractionContext(
    handle: usize,
    entries_count: u32,
    pointer_count: u32,
    pointer_info: *const POINTER_INFO,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if entries_count == 0 || !(1..=MAX_TOUCH_COUNT).contains(&pointer_count) {
        return E_INVALIDARG;
    }
    let width = pointer_count as usize;
    let Some(total) = (entries_count as usize).checked_mul(width) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = validate_elements(pointer_info, total, false) {
        return hr;
    }
    let mut outputs = Vec::new();
    {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        // The API accepts a rectangular, newest-first history. Validate all
        // frames before changing the recognizer. Contact order may vary.
        let mut packets = Vec::new();
        if packets.try_reserve_exact(total).is_err() {
            return E_OUTOFMEMORY;
        }
        let mut expected = HashSet::with_capacity(width);
        let mut seen = HashSet::with_capacity(width);
        for row in 0..entries_count as usize {
            seen.clear();
            for col in 0..width {
                let packet = pointer_info.add(row * width + col).read_unaligned();
                if !seen.insert(packet.pointer_id) {
                    return E_INVALIDARG;
                }
                packets.push(packet);
            }
            if row == 0 {
                expected.clone_from(&seen);
            } else if expected != seen {
                return E_INVALIDARG;
            }
        }
        for frame in packets.chunks_exact(width).rev() {
            ctx.process_frame(frame, &mut outputs);
        }
    }
    dispatch_outputs(handle, &outputs);
    S_OK
}

pub unsafe extern "win64" fn ProcessInertiaInteractionContext(handle: usize) -> HRESULT {
    process_inertia_at(handle, std::time::Instant::now())
}

unsafe fn process_inertia_at(handle: usize, now: std::time::Instant) -> HRESULT {
    let output = {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        ctx.gesture.tick(now)
    };
    if let Some(output) = output {
        dispatch_outputs(handle, std::slice::from_ref(&output));
    }
    S_OK
}

pub unsafe extern "win64" fn ResetInteractionContext(handle: usize) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.reset();
    S_OK
}

pub unsafe extern "win64" fn StopInteractionContext(handle: usize) -> HRESULT {
    let mut outputs = Vec::new();
    {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        ctx.gesture.cancel(&mut outputs);
        ctx.buffered_packets.clear();
    }
    dispatch_outputs(handle, &outputs);
    S_OK
}

pub unsafe extern "win64" fn GetStateInteractionContext(
    handle: usize,
    pointer_info: *const POINTER_INFO,
    state: *mut u32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if state.is_null() {
        return E_POINTER;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get(&handle) else {
        return E_HANDLE;
    };
    let info = if pointer_info.is_null() {
        None
    } else {
        if let Err(hr) = validate_elements(pointer_info, 1, false) {
            return hr;
        }
        Some(pointer_info.read_unaligned())
    };
    state.write_unaligned(if ctx.gesture.active() {
        INTERACTION_STATE_IN_INTERACTION
    } else if ctx.possible_double_tap(info) {
        INTERACTION_STATE_POSSIBLE_DOUBLE_TAP
    } else {
        INTERACTION_STATE_IDLE
    });
    S_OK
}

pub unsafe extern "win64" fn SetCrossSlideParametersInteractionContext(
    handle: usize,
    threshold_count: u32,
    params: *const CROSS_SLIDE_PARAMETER,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if threshold_count == 0 || threshold_count > CROSS_SLIDE_THRESHOLD_COUNT {
        return E_INVALIDARG;
    }
    if params.is_null() {
        return E_POINTER;
    }
    let mut items = Vec::with_capacity(threshold_count as usize);
    for i in 0..threshold_count as usize {
        let p = std::ptr::read_unaligned(params.add(i));
        if p.threshold >= CROSS_SLIDE_THRESHOLD_COUNT || !p.distance.is_finite() || p.distance < 0.0
        {
            return E_INVALIDARG;
        }
        items.push(p);
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    for p in items {
        ctx.cross_slide_params[p.threshold as usize] = p.distance;
    }
    S_OK
}

pub unsafe extern "win64" fn GetCrossSlideParameterInteractionContext(
    handle: usize,
    threshold: u32,
    distance: *mut f32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if distance.is_null() {
        return E_POINTER;
    }
    if threshold >= CROSS_SLIDE_THRESHOLD_COUNT {
        return E_INVALIDARG;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get(&handle) else {
        return E_HANDLE;
    };
    std::ptr::write_unaligned(distance, ctx.cross_slide_params[threshold as usize]);
    S_OK
}

fn set_recognition_parameter(handle: usize, group: Group, parameter: u32, value: f32) -> HRESULT {
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else { return E_HANDLE };
    ctx.settings.set(group, parameter, value)
}

unsafe fn get_recognition_parameter(handle: usize, group: Group, parameter: u32, value: *mut f32) -> HRESULT {
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get(&handle) else { return E_HANDLE };
    if value.is_null() {
        return E_POINTER;
    }
    let Some(v) = ctx.settings.get(group, parameter) else { return E_INVALIDARG };
    value.write_unaligned(v);
    S_OK
}

unsafe extern "win64" fn set_tap_parameter_impl(handle: usize, parameter: u32, value: f32) -> HRESULT {
    set_recognition_parameter(handle, Group::Tap, parameter, value)
}
crate::win64_bridge!(fn set_tap_parameter_impl(usize, u32, f32) -> HRESULT);

pub unsafe extern "win64" fn GetTapParameterInteractionContext(
    handle: usize,
    parameter: u32,
    value: *mut f32,
) -> HRESULT {
    get_recognition_parameter(handle, Group::Tap, parameter, value)
}

unsafe extern "win64" fn set_hold_parameter_impl(handle: usize, parameter: u32, value: f32) -> HRESULT {
    set_recognition_parameter(handle, Group::Hold, parameter, value)
}
crate::win64_bridge!(fn set_hold_parameter_impl(usize, u32, f32) -> HRESULT);

pub unsafe extern "win64" fn GetHoldParameterInteractionContext(
    handle: usize,
    parameter: u32,
    value: *mut f32,
) -> HRESULT {
    get_recognition_parameter(handle, Group::Hold, parameter, value)
}

unsafe extern "win64" fn set_translation_parameter_impl(handle: usize, parameter: u32, value: f32) -> HRESULT {
    set_recognition_parameter(handle, Group::Translation, parameter, value)
}
crate::win64_bridge!(fn set_translation_parameter_impl(usize, u32, f32) -> HRESULT);

pub unsafe extern "win64" fn GetTranslationParameterInteractionContext(
    handle: usize,
    parameter: u32,
    value: *mut f32,
) -> HRESULT {
    get_recognition_parameter(handle, Group::Translation, parameter, value)
}

unsafe extern "win64" fn set_inertia_parameter_impl(
    handle: usize,
    inertia_parameter: u32,
    value: f32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if !(INERTIA_PARAMETER_TRANSLATION_DECELERATION..=INERTIA_PARAMETER_EXPANSION_EXPANSION)
        .contains(&inertia_parameter)
        || !value.is_finite() || value < 0.0
    {
        return E_INVALIDARG;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    if value == f32::MAX {
        // The SDK uses FLT_MAX to reset an override to the system default.
        ctx.inertia_params.remove(&inertia_parameter);
    } else {
        // Setting a distance clears that axis's deceleration and vice versa.
        let partner = if inertia_parameter % 2 == 0 { inertia_parameter - 1 } else { inertia_parameter + 1 };
        ctx.inertia_params.remove(&partner);
        ctx.inertia_params.insert(inertia_parameter, value);
    }
    S_OK
}
crate::win64_bridge!(fn set_inertia_parameter_impl(usize, u32, f32) -> HRESULT);

pub unsafe fn SetInertiaParameterInteractionContext(
    handle: usize,
    inertia_parameter: u32,
    value: f32,
) -> HRESULT {
    set_inertia_parameter_impl(handle, inertia_parameter, value)
}

pub unsafe extern "win64" fn GetInertiaParameterInteractionContext(
    handle: usize,
    inertia_parameter: u32,
    value: *mut f32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if value.is_null() {
        return E_POINTER;
    }
    if !(INERTIA_PARAMETER_TRANSLATION_DECELERATION..=INERTIA_PARAMETER_EXPANSION_EXPANSION)
        .contains(&inertia_parameter)
    {
        return E_INVALIDARG;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get(&handle) else {
        return E_HANDLE;
    };
    let v = ctx.inertia_params.get(&inertia_parameter).copied().unwrap_or(0.0);
    std::ptr::write_unaligned(value, v);
    S_OK
}

unsafe extern "win64" fn set_mouse_wheel_parameter_impl(
    handle: usize,
    parameter: u32,
    value: f32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if !matches!(
        parameter,
        MOUSE_WHEEL_PARAMETER_CHAR_TRANSLATION_X
            | MOUSE_WHEEL_PARAMETER_CHAR_TRANSLATION_Y
            | MOUSE_WHEEL_PARAMETER_DELTA_SCALE
            | MOUSE_WHEEL_PARAMETER_DELTA_ROTATION
            | MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_X
            | MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_Y
    ) || !value.is_finite()
    {
        return E_INVALIDARG;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.mouse_wheel_params.insert(parameter, value);
    S_OK
}
crate::win64_bridge!(fn set_mouse_wheel_parameter_impl(usize, u32, f32) -> HRESULT);

pub unsafe fn SetMouseWheelParameterInteractionContext(
    handle: usize,
    parameter: u32,
    value: f32,
) -> HRESULT {
    set_mouse_wheel_parameter_impl(handle, parameter, value)
}

pub unsafe extern "win64" fn GetMouseWheelParameterInteractionContext(
    handle: usize,
    parameter: u32,
    value: *mut f32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if value.is_null() {
        return E_POINTER;
    }
    if !matches!(
        parameter,
        MOUSE_WHEEL_PARAMETER_CHAR_TRANSLATION_X
            | MOUSE_WHEEL_PARAMETER_CHAR_TRANSLATION_Y
            | MOUSE_WHEEL_PARAMETER_DELTA_SCALE
            | MOUSE_WHEEL_PARAMETER_DELTA_ROTATION
            | MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_X
            | MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_Y
    ) {
        return E_INVALIDARG;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get(&handle) else {
        return E_HANDLE;
    };
    let v = ctx.mouse_wheel_params.get(&parameter).copied().unwrap_or(0.0);
    std::ptr::write_unaligned(value, v);
    S_OK
}

unsafe extern "win64" fn set_pivot_impl(handle: usize, x: f32, y: f32, radius: f32) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if !x.is_finite() || !y.is_finite() || !radius.is_finite() || radius < 0.0 {
        return E_INVALIDARG;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.pivot = (x, y, radius);
    S_OK
}
crate::win64_bridge!(fn set_pivot_impl(usize, f32, f32, f32) -> HRESULT);

pub unsafe fn SetPivotInteractionContext(handle: usize, x: f32, y: f32, radius: f32) -> HRESULT {
    set_pivot_impl(handle, x, y, radius)
}

/// StopWithTimeInteractionContext, x64 ninput 26100 RVA 0x322f0.
pub unsafe extern "win64" fn NINPUT_2502(handle: usize, timestamp_us: u64) -> HRESULT {
    let mut outputs = Vec::new();
    {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else { return E_HANDLE };
        if retail::is_in_callback(handle) {
            return retail::E_INTERACTION_CONTEXT_REENTRANT_CALL;
        }
        // Stop and discard buffered input before any callback can start a
        // new gesture. Include the final elapsed displacement exactly once.
        match ctx.gesture.tick_guest((timestamp_us / 1000) as u32) {
            Ok(Some(mut out)) => {
                if out.interaction_flags & INTERACTION_FLAG_END == 0 {
                    out.interaction_flags |= INTERACTION_FLAG_END | INTERACTION_FLAG_CANCEL;
                }
                outputs.push(out);
                ctx.gesture = Gesture::default();
            }
            Ok(None) => ctx.gesture.cancel(&mut outputs),
            Err(()) => return retail::E_INTERACTION_CONTEXT_OUT_OF_ORDER_TIMESTAMP,
        }
        ctx.buffered_packets.clear();
    }
    dispatch_outputs(handle, &outputs);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "win64" fn collect_output(data: *mut c_void, out: *const INTERACTION_CONTEXT_OUTPUT) {
        let log = &mut *(data as *mut Vec<INTERACTION_CONTEXT_OUTPUT>);
        log.push(std::ptr::read_unaligned(out));
    }

    unsafe extern "win64" fn collect_output2(data: *mut c_void, out: *const INTERACTION_CONTEXT_OUTPUT2) {
        let log = &mut *data.cast::<Vec<INTERACTION_CONTEXT_OUTPUT2>>();
        log.push(out.read_unaligned());
    }

    fn touch(id: u32, flags: u32, x: i32, y: i32, time: u32) -> POINTER_INFO {
        POINTER_INFO {
            pointer_type: 2,
            pointer_id: id,
            pointer_flags: flags,
            pt_himetric_location: POINT { x, y },
            pt_pixel_location: POINT { x, y },
            dw_time: time,
            ..Default::default()
        }
    }

    #[test]
    fn inertia_callbacks_finish_at_the_requested_distance_and_leave_the_context_idle() {
        unsafe {
            let mut ctx = 0;
            let mut events: Vec<INTERACTION_CONTEXT_OUTPUT2> = Vec::new();
            let cb = collect_output2 as *const () as usize;
            let data = (&mut events as *mut Vec<INTERACTION_CONTEXT_OUTPUT2>).cast();
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            assert_eq!(RegisterOutputCallbackInteractionContext2(ctx, cb, data), S_OK);
            let cfg = INTERACTION_CONTEXT_CONFIGURATION {
                interaction_id: INTERACTION_ID_MANIPULATION,
                enable: INTERACTION_CONFIGURATION_FLAG_MANIPULATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA,
            };
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, u32::MAX, &cfg), E_POINTER);
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, 1, &cfg), S_OK);
            assert_eq!(SetInertiaParameterInteractionContext(ctx, 1, -1.0), E_INVALIDARG);
            assert_eq!(SetInertiaParameterInteractionContext(ctx, 1, 0.5), S_OK);
            assert_eq!(SetInertiaParameterInteractionContext(ctx, 2, 25.0), S_OK);
            let mut deceleration = -1.0;
            assert_eq!(GetInertiaParameterInteractionContext(ctx, 1, &mut deceleration), S_OK);
            assert_eq!(deceleration, 0.0);
            assert_eq!(AddPointerInteractionContext(ctx, 1), S_OK);
            let packets = [
                touch(1, POINTER_FLAG_UP, 20, 0, 30),
                touch(1, POINTER_FLAG_UPDATE, 10, 0, 20),
                touch(1, POINTER_FLAG_DOWN, 0, 0, 10),
            ];
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 3, 1, packets.as_ptr()), S_OK);
            assert_eq!(events.len(), 3);
            assert_eq!(events[2].interaction_flags, INTERACTION_FLAG_INERTIA);
            assert_eq!(events[2].arguments.velocity.velocity_x, 1.0);
            let mut state = 0;
            assert_eq!(GetStateInteractionContext(ctx, std::ptr::null(), &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_IN_INTERACTION);
            let later = std::time::Instant::now() + std::time::Duration::from_secs(1);
            assert_eq!(process_inertia_at(ctx, later), S_OK);
            assert_eq!(ProcessInertiaInteractionContext(ctx), S_OK);
            assert_eq!(events.len(), 4);
            assert_eq!(events[3].interaction_flags, INTERACTION_FLAG_INERTIA | INTERACTION_FLAG_END);
            assert_eq!(events[3].arguments.cumulative.translation_x, 45.0);
            assert_eq!(events[3].arguments.velocity.velocity_x, 0.0);
            assert_eq!(GetStateInteractionContext(ctx, std::ptr::null(), &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_IDLE);
            assert_eq!(DestroyInteractionContext(ctx), S_OK);
        }
    }

    #[test]
    fn double_tap_state_uses_pointer_time_location_and_source_and_survives_id_changes() {
        unsafe {
            let mut ctx = 0;
            let mut events: Vec<INTERACTION_CONTEXT_OUTPUT2> = Vec::new();
            let cb = collect_output2 as *const () as usize;
            let data = (&mut events as *mut Vec<INTERACTION_CONTEXT_OUTPUT2>).cast();
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            assert_eq!(RegisterOutputCallbackInteractionContext2(ctx, cb, data), S_OK);
            let cfg = INTERACTION_CONTEXT_CONFIGURATION { interaction_id: INTERACTION_ID_TAP, enable: 3 };
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, 1, &cfg), S_OK);
            assert_eq!(AddPointerInteractionContext(ctx, 7), S_OK);
            let first = [
                touch(7, POINTER_FLAG_UP, 0, 0, u32::MAX - 45),
                touch(7, POINTER_FLAG_DOWN, 0, 0, u32::MAX - 60),
            ];
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 2, 1, first.as_ptr()), S_OK);
            assert_eq!(RemovePointerInteractionContext(ctx, 7), S_OK);
            assert_eq!(AddPointerInteractionContext(ctx, 9), S_OK);
            let second = [touch(9, POINTER_FLAG_UP, 10, 0, 75), touch(9, POINTER_FLAG_DOWN, 10, 0, 60)];
            let mut state = 0;
            assert_eq!(GetStateInteractionContext(ctx, &second[1], &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_POSSIBLE_DOUBLE_TAP);
            for mismatch in [
                touch(9, POINTER_FLAG_DOWN, 500, 0, 60),
                touch(9, POINTER_FLAG_DOWN, 10, 0, 1000),
                POINTER_INFO { source_device: 33, ..second[1] },
            ] {
                assert_eq!(GetStateInteractionContext(ctx, &mismatch, &mut state), S_OK);
                assert_eq!(state, INTERACTION_STATE_IDLE);
            }
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 2, 1, second.as_ptr()), S_OK);
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].arguments.delta.translation_x.to_bits(), 1);
            assert_eq!(events[1].arguments.delta.translation_x.to_bits(), 2);
            assert_eq!(GetStateInteractionContext(ctx, std::ptr::null(), &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_IDLE);
            assert_eq!(DestroyInteractionContext(ctx), S_OK);
        }
    }

    #[test]
    fn frame_history_filters_contacts_and_preserves_atomicity() {
        unsafe {
            let mut ctx = 0;
            let mut events: Vec<INTERACTION_CONTEXT_OUTPUT2> = Vec::new();
            let cb = collect_output2 as *const () as usize;
            let data = (&mut events as *mut Vec<INTERACTION_CONTEXT_OUTPUT2>).cast();
            assert_eq!(RegisterOutputCallbackInteractionContext2(0, cb, data), E_HANDLE);
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            assert_eq!(RegisterOutputCallbackInteractionContext2(ctx, cb, data), S_OK);
            let cfg = INTERACTION_CONTEXT_CONFIGURATION {
                interaction_id: INTERACTION_ID_MANIPULATION,
                enable: INTERACTION_CONFIGURATION_FLAG_MANIPULATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING,
            };
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, 1, &cfg), S_OK);

            let history = [
                touch(11, POINTER_FLAG_UP, 10, -10, 20),
                touch(12, POINTER_FLAG_UP, 10, 10, 20),
                touch(12, POINTER_FLAG_UPDATE, 10, 10, 10),
                touch(11, POINTER_FLAG_UPDATE, 10, -10, 10),
                touch(11, POINTER_FLAG_DOWN, 0, 0, 0),
                touch(12, POINTER_FLAG_DOWN, 10, 0, 0),
            ];
            let mut storage = [0xacu8; 6 * 96 + 2];
            let input = storage.as_mut_ptr().add(1).cast::<POINTER_INFO>();
            for (i, packet) in history.into_iter().enumerate() {
                input.add(i).write_unaligned(packet);
            }
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, u32::MAX, u32::MAX, input), E_INVALIDARG);
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, u32::MAX, 1, input), E_POINTER);
            assert_eq!(BufferPointerPacketsInteractionContext(ctx, u32::MAX, input), E_POINTER);
            assert_eq!(BufferPointerPacketsInteractionContext(ctx, 1, usize::MAX as *const POINTER_INFO), E_POINTER);
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 3, 2, input), S_OK);
            assert!(events.is_empty()); // No registered contacts under the default filter.
            assert_eq!(AddPointerInteractionContext(ctx, 11), S_OK);
            input.add(2).write_unaligned(history[3]); // duplicate ID
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 3, 2, input), E_INVALIDARG);
            input.add(2).write_unaligned(touch(13, POINTER_FLAG_UPDATE, 0, 0, 10));
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 3, 2, input), E_INVALIDARG);
            assert_eq!(BufferPointerPacketsInteractionContext(ctx, 2, history.as_ptr()), E_INVALIDARG);
            assert_eq!(ProcessBufferedPacketsInteractionContext(ctx), S_OK);
            let mut state = 42;
            assert_eq!(GetStateInteractionContext(ctx, std::ptr::null(), &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_IDLE);
            assert!(events.is_empty());
            input.add(2).write_unaligned(history[2]);
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 3, 2, input), S_OK);
            assert_eq!(events.len(), 3);
            assert_eq!(events[0].interaction_flags, INTERACTION_FLAG_BEGIN);
            assert_eq!((events[0].contact_count, events[0].current_contact_count), (1, 1));
            assert_eq!((events[1].x, events[1].y), (10.0, -10.0));
            assert_eq!(events[1].arguments.delta.translation_x, 10.0);
            assert_eq!(events[1].arguments.delta.translation_y, 0.0); // Y is disabled.
            assert_eq!((events[2].contact_count, events[2].current_contact_count), (1, 0));
            assert_eq!(events[2].interaction_flags, INTERACTION_FLAG_END);

            events.clear();
            assert_eq!(set_translation_parameter_impl(ctx, 0, 2.0), S_OK);
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 3, 2, input), S_OK);
            assert!(events.is_empty());
            assert_eq!(SetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, 0), S_OK);
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 3, 2, input), S_OK);
            assert_eq!(events.len(), 3);
            assert_eq!((events[0].contact_count, events[0].current_contact_count), (2, 2));
            assert_eq!((events[1].x, events[1].y), (10.0, 0.0));
            let delta = events[1].arguments.delta;
            assert_eq!((delta.translation_x, delta.scale, delta.expansion), (5.0, 2.0, 5.0));
            assert!((delta.rotation - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
            assert_eq!((events[2].contact_count, events[2].current_contact_count), (2, 0));
            assert_eq!(events[2].arguments.cumulative.scale, 2.0);
            assert_eq!((storage[0], storage[577]), (0xac, 0xac));
            assert_eq!(DestroyInteractionContext(ctx), S_OK);
        }
    }

    #[test]
    fn gesture_parameters_govern_tap_and_hold_and_reset() {
        unsafe {
            let mut ctx = 0;
            let mut events: Vec<INTERACTION_CONTEXT_OUTPUT2> = Vec::new();
            let cb = collect_output2 as *const () as usize;
            let data = (&mut events as *mut Vec<INTERACTION_CONTEXT_OUTPUT2>).cast();
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            let cfgs = [
                INTERACTION_CONTEXT_CONFIGURATION { interaction_id: INTERACTION_ID_TAP, enable: 1 },
                INTERACTION_CONTEXT_CONFIGURATION { interaction_id: INTERACTION_ID_HOLD, enable: 1 },
            ];
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, 2, cfgs.as_ptr()), S_OK);
            assert_eq!(RegisterOutputCallbackInteractionContext2(ctx, cb, data), S_OK);
            assert_eq!(AddPointerInteractionContext(ctx, 7), S_OK);
            let mut storage = [0xacu8; 6];
            let value = storage.as_mut_ptr().add(1).cast::<f32>();
            assert_eq!(GetTapParameterInteractionContext(ctx, 0, std::ptr::null_mut()), E_POINTER);
            assert_eq!(GetHoldParameterInteractionContext(ctx, 4, value), E_INVALIDARG);
            assert_eq!(set_tap_parameter_impl(ctx, 0, 0.5), E_INVALIDARG);
            assert_eq!(set_tap_parameter_impl(ctx, 0, 2.0), S_OK);
            assert_eq!(set_tap_parameter_impl(ctx, 1, 1.0), E_INVALIDARG);
            assert_eq!(GetTapParameterInteractionContext(ctx, 0, value), S_OK);
            assert_eq!(value.read_unaligned(), 2.0);
            assert_eq!(set_translation_parameter_impl(ctx, 0, f32::NAN), E_INVALIDARG);
            assert_eq!(set_translation_parameter_impl(ctx, 1, 3.0), S_OK);
            assert_eq!(GetTranslationParameterInteractionContext(ctx, 1, value), S_OK);
            assert_eq!(value.read_unaligned(), 3.0);
            assert_eq!(set_hold_parameter_impl(ctx, 2, -1.0), E_INVALIDARG);
            assert_eq!(set_hold_parameter_impl(ctx, 2, 2.0), S_OK);
            assert_eq!(set_hold_parameter_impl(ctx, 3, 200.0), S_OK);
            assert_eq!(GetHoldParameterInteractionContext(ctx, 3, value), S_OK);
            assert_eq!(value.read_unaligned(), 200.0);
            assert_eq!((storage[0], storage[5]), (0xac, 0xac));
            assert_eq!(set_mouse_wheel_parameter_impl(ctx, 3, 1.0), S_OK);
            assert_eq!(set_mouse_wheel_parameter_impl(ctx, 7, 1.0), E_INVALIDARG);

            // Only one contact. The tap count range excludes it until changed.
            let tap = [touch(7, POINTER_FLAG_UP, 0, 0, 80), touch(7, POINTER_FLAG_DOWN, 0, 0, 70)];
            assert_eq!(BufferPointerPacketsInteractionContext(ctx, 2, tap.as_ptr()), S_OK);
            assert_eq!(ProcessBufferedPacketsInteractionContext(ctx), S_OK);
            assert!(events.is_empty());
            assert_eq!(set_tap_parameter_impl(ctx, 0, 1.0), S_OK);
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 2, 1, tap.as_ptr()), S_OK);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].interaction_id, INTERACTION_ID_TAP);
            assert_eq!(events[0].arguments.delta.translation_x.to_bits(), 1);
            events.clear();

            // A press spans the DWORD timestamp wrap and then leaves the radius.
            let hold = [
                touch(7, POINTER_FLAG_UP, 0, 0, 150),
                touch(7, POINTER_FLAG_UPDATE, 100, 0, 140),
                touch(7, POINTER_FLAG_UPDATE, 0, 0, 110),
                touch(7, POINTER_FLAG_DOWN, 0, 0, u32::MAX - 99),
            ];
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 4, 1, hold.as_ptr()), S_OK);
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].interaction_id, INTERACTION_ID_HOLD);
            assert_eq!(events[0].interaction_flags, INTERACTION_FLAG_BEGIN);
            assert_eq!(events[1].interaction_flags, INTERACTION_FLAG_END | INTERACTION_FLAG_CANCEL);
            events.clear();
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 2, 1, hold.as_ptr().add(2)), S_OK);
            assert_eq!(StopInteractionContext(ctx), S_OK);
            assert_eq!(events.len(), 2);
            assert_eq!(events[1].current_contact_count, 0);
            assert_eq!(events[1].interaction_flags, INTERACTION_FLAG_END | INTERACTION_FLAG_CANCEL);
            assert_eq!(ResetInteractionContext(ctx), S_OK);
            assert_eq!(GetTranslationParameterInteractionContext(ctx, 1, value), S_OK);
            assert_eq!(value.read_unaligned(), MAX_TOUCH_COUNT as f32);
            assert_eq!(DestroyInteractionContext(ctx), S_OK);
            assert_eq!(set_hold_parameter_impl(ctx, 3, 100.0), E_HANDLE);
        }
    }

    #[test]
    fn callbacks_replace_across_abis_and_can_destroy_the_context() {
        struct Log {
            ctx: usize,
            first: Option<INTERACTION_CONTEXT_OUTPUT2>,
            second: Option<INTERACTION_CONTEXT_OUTPUT>,
        }
        unsafe extern "win64" fn on_v1(data: *mut c_void, out: *const INTERACTION_CONTEXT_OUTPUT) {
            let log = &mut *data.cast::<Log>();
            log.second = Some(out.read_unaligned());
            DestroyInteractionContext(log.ctx);
        }
        unsafe extern "win64" fn on_v2(data: *mut c_void, out: *const INTERACTION_CONTEXT_OUTPUT2) {
            let log = &mut *data.cast::<Log>();
            log.first = Some(out.read_unaligned());
            RegisterOutputCallbackInteractionContext(log.ctx, on_v1 as *const () as usize, data);
        }
        unsafe {
            let mut log = Log { ctx: 0, first: None, second: None };
            let data = (&mut log as *mut Log).cast();
            assert_eq!(CreateInteractionContext(&mut log.ctx), S_OK);
            let cfg = INTERACTION_CONTEXT_CONFIGURATION { interaction_id: INTERACTION_ID_MANIPULATION, enable: 7 };
            assert_eq!(SetInteractionConfigurationInteractionContext(log.ctx, 1, &cfg), S_OK);
            assert_eq!(RegisterOutputCallbackInteractionContext(log.ctx, on_v1 as *const () as usize, data), S_OK);
            assert_eq!(RegisterOutputCallbackInteractionContext2(log.ctx, on_v2 as *const () as usize, data), S_OK);
            assert_eq!(AddPointerInteractionContext(log.ctx, 1), S_OK);
            let frame = [
                touch(1, POINTER_FLAG_UP, 12, 34, 20),
                touch(1, POINTER_FLAG_UPDATE, 10, 20, 10),
                touch(1, POINTER_FLAG_DOWN, 3, 5, 0),
            ];
            assert_eq!(ProcessPointerFramesInteractionContext(log.ctx, 3, 1, frame.as_ptr()), S_OK);
            let first = log.first.unwrap();
            let second = log.second.unwrap();
            assert_eq!((first.contact_count, first.x, first.y), (1, 3.0, 5.0));
            assert_eq!((second.x, second.y), (10.0, 20.0));
            assert_eq!(second.arguments.delta.translation_x, 7.0);
            assert_eq!(DestroyInteractionContext(log.ctx), E_HANDLE);
        }
    }

    #[test]
    fn context_lifecycle_and_properties() {
        unsafe {
            assert_eq!(CreateInteractionContext(std::ptr::null_mut()), E_POINTER);
            assert_eq!(DestroyInteractionContext(0), E_HANDLE);

            let mut ctx = 0usize;
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            assert_ne!(ctx, 0);

            // Default properties match Windows & Wine tests.
            let mut val = 0u32;
            assert_eq!(
                GetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, &mut val),
                S_OK
            );
            assert_eq!(val, TRUE as u32);
            assert_eq!(
                GetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_INTERACTION_UI_FEEDBACK, &mut val),
                S_OK
            );
            assert_eq!(val, TRUE as u32);
            assert_eq!(
                GetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS, &mut val),
                S_OK
            );
            assert_eq!(val, INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_HIMETRIC);

            // Property updates & validation.
            assert_eq!(
                SetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, FALSE as u32),
                S_OK
            );
            assert_eq!(
                GetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, &mut val),
                S_OK
            );
            assert_eq!(val, FALSE as u32);
            assert_eq!(
                SetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, 2),
                E_INVALIDARG
            );
            assert_eq!(
                SetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS, INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN),
                S_OK
            );
            assert_eq!(SetPropertyInteractionContext(ctx, 0xDEAD_BEEF, 0), E_INVALIDARG);
            assert_eq!(GetPropertyInteractionContext(ctx, 0xDEAD_BEEF, &mut val), E_INVALIDARG);
            assert_eq!(
                GetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, std::ptr::null_mut()),
                E_POINTER
            );
            assert_eq!(SetPropertyInteractionContext(0, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, 0), E_HANDLE);

            // Ordinal 2502.
            assert_eq!(NINPUT_2502(0, 0), E_HANDLE);
            assert_eq!(NINPUT_2502(ctx, 0), S_OK);

            assert_eq!(DestroyInteractionContext(ctx), S_OK);
            // Double destroy returns E_HANDLE.
            assert_eq!(DestroyInteractionContext(ctx), E_HANDLE);
        }
    }

    #[test]
    fn configuration_and_pointer_packet_manipulation_flow() {
        unsafe {
            let mut ctx = 0usize;
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            assert_eq!(
                SetPropertyInteractionContext(
                    ctx,
                    INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS,
                    INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN
                ),
                S_OK
            );

            let cfgs = [
                INTERACTION_CONTEXT_CONFIGURATION {
                    interaction_id: INTERACTION_ID_MANIPULATION,
                    enable: INTERACTION_CONFIGURATION_FLAG_MANIPULATION
                        | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X
                        | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_Y,
                },
                INTERACTION_CONTEXT_CONFIGURATION {
                    interaction_id: INTERACTION_ID_TAP,
                    enable: INTERACTION_CONFIGURATION_FLAG_TAP,
                },
            ];
            assert_eq!(SetInteractionConfigurationInteractionContext(0, 1, cfgs.as_ptr()), E_HANDLE);
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, 0, cfgs.as_ptr()), E_INVALIDARG);
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, 1, std::ptr::null()), E_POINTER);
            assert_eq!(SetInteractionConfigurationInteractionContext(ctx, 2, cfgs.as_ptr()), S_OK);

            let mut out_cfgs = [
                INTERACTION_CONTEXT_CONFIGURATION { interaction_id: INTERACTION_ID_TAP, enable: 0 },
                INTERACTION_CONTEXT_CONFIGURATION { interaction_id: INTERACTION_ID_MANIPULATION, enable: 0 },
            ];
            assert_eq!(GetInteractionConfigurationInteractionContext(ctx, 0, out_cfgs.as_mut_ptr()), S_OK);
            assert_eq!(GetInteractionConfigurationInteractionContext(ctx, 2, out_cfgs.as_mut_ptr()), S_OK);
            assert_eq!(out_cfgs[0].enable, INTERACTION_CONFIGURATION_FLAG_TAP);
            assert_eq!(out_cfgs[1].enable, cfgs[0].enable);

            // Invalid IDs fail validation.
            let mut bad = INTERACTION_CONTEXT_CONFIGURATION { interaction_id: INTERACTION_ID_NONE, enable: 0 };
            assert_eq!(GetInteractionConfigurationInteractionContext(ctx, 1, &mut bad), E_INVALIDARG);

            // Register output callback, buffer down/move/up packets, and process.
            let mut events: Vec<INTERACTION_CONTEXT_OUTPUT> = Vec::new();
            assert_eq!(
                RegisterOutputCallbackInteractionContext(
                    ctx,
                    collect_output as *const () as usize,
                    &mut events as *mut _ as *mut c_void
                ),
                S_OK
            );
            assert_eq!(AddPointerInteractionContext(ctx, 7), S_OK);

            let mut state = 99u32;
            assert_eq!(GetStateInteractionContext(ctx, std::ptr::null(), &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_IDLE);

            let packets = [
                POINTER_INFO {
                    pointer_type: 2,
                    pointer_id: 7,
                    pointer_flags: POINTER_FLAG_DOWN,
                    pt_pixel_location: POINT { x: 100, y: 200 },
                    ..Default::default()
                },
                POINTER_INFO {
                    pointer_type: 2,
                    pointer_id: 7,
                    pointer_flags: POINTER_FLAG_UPDATE,
                    pt_pixel_location: POINT { x: 115, y: 210 },
                    ..Default::default()
                },
                POINTER_INFO {
                    pointer_type: 2,
                    pointer_id: 7,
                    pointer_flags: POINTER_FLAG_UP,
                    pt_pixel_location: POINT { x: 120, y: 225 },
                    ..Default::default()
                },
            ];
            assert_eq!(BufferPointerPacketsInteractionContext(0, 1, packets.as_ptr()), E_HANDLE);
            assert_eq!(BufferPointerPacketsInteractionContext(ctx, 0, packets.as_ptr()), E_INVALIDARG);
            assert_eq!(BufferPointerPacketsInteractionContext(ctx, 1, std::ptr::null()), E_POINTER);
            assert_eq!(BufferPointerPacketsInteractionContext(ctx, 3, packets.as_ptr()), S_OK);
            assert_eq!(ProcessBufferedPacketsInteractionContext(ctx), S_OK);

            assert_eq!(events.len(), 3);
            assert_eq!(events[0].interaction_id, INTERACTION_ID_MANIPULATION);
            assert_eq!(events[0].interaction_flags, INTERACTION_FLAG_BEGIN);
            assert_eq!(events[1].arguments.delta.translation_x, 15.0);
            assert_eq!(events[1].arguments.delta.translation_y, 10.0);
            assert_eq!(events[2].interaction_flags, INTERACTION_FLAG_END);
            assert_eq!(events[2].arguments.cumulative.translation_x, 20.0);
            assert_eq!(events[2].arguments.cumulative.translation_y, 25.0);

            // Parameters & float bridges.
            assert_eq!(SetInertiaParameterInteractionContext(ctx, INERTIA_PARAMETER_TRANSLATION_DECELERATION, 0.002), S_OK);
            let mut f = 0.0f32;
            assert_eq!(GetInertiaParameterInteractionContext(ctx, INERTIA_PARAMETER_TRANSLATION_DECELERATION, &mut f), S_OK);
            assert!((f - 0.002).abs() < 1e-6);

            assert_eq!(SetMouseWheelParameterInteractionContext(ctx, MOUSE_WHEEL_PARAMETER_DELTA_SCALE, 1.25), S_OK);
            assert_eq!(GetMouseWheelParameterInteractionContext(ctx, MOUSE_WHEEL_PARAMETER_DELTA_SCALE, &mut f), S_OK);
            assert!((f - 1.25).abs() < 1e-6);

            assert_eq!(SetPivotInteractionContext(ctx, 50.0, 60.0, 10.0), S_OK);
            assert_eq!(SetPivotInteractionContext(ctx, 50.0, 60.0, -1.0), E_INVALIDARG);

            let cs = CROSS_SLIDE_PARAMETER { threshold: CROSS_SLIDE_THRESHOLD_SELECT_START, distance: 12.5 };
            assert_eq!(SetCrossSlideParametersInteractionContext(ctx, 1, &cs), S_OK);
            assert_eq!(GetCrossSlideParameterInteractionContext(ctx, CROSS_SLIDE_THRESHOLD_SELECT_START, &mut f), S_OK);
            assert!((f - 12.5).abs() < 1e-6);

            // ProcessPointerFrames -> StopInteractionContext -> ResetInteractionContext.
            let down = POINTER_INFO {
                pointer_type: 2,
                pointer_id: 9,
                pointer_flags: POINTER_FLAG_DOWN,
                pt_pixel_location: POINT { x: 10, y: 10 },
                ..Default::default()
            };
            assert_eq!(AddPointerInteractionContext(ctx, 9), S_OK);
            assert_eq!(ProcessPointerFramesInteractionContext(ctx, 1, 1, &down), S_OK);
            assert_eq!(GetStateInteractionContext(ctx, std::ptr::null(), &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_IN_INTERACTION);
            assert_eq!(StopInteractionContext(ctx), S_OK);
            assert_eq!(GetStateInteractionContext(ctx, std::ptr::null(), &mut state), S_OK);
            assert_eq!(state, INTERACTION_STATE_IDLE);
            assert_eq!(ResetInteractionContext(ctx), S_OK);
            assert_eq!(RemovePointerInteractionContext(ctx, 9), S_OK);
            assert_eq!(DestroyInteractionContext(ctx), S_OK);
        }
    }

    #[test]
    fn exports_present_in_ninput_table() {
        for name in [
            "CreateInteractionContext",
            "DestroyInteractionContext",
            "SetPropertyInteractionContext",
            "GetPropertyInteractionContext",
            "SetInteractionConfigurationInteractionContext",
            "GetInteractionConfigurationInteractionContext",
            "RegisterOutputCallbackInteractionContext",
            "RegisterOutputCallbackInteractionContext2",
            "GetTapParameterInteractionContext",
            "SetTapParameterInteractionContext",
            "GetHoldParameterInteractionContext",
            "SetHoldParameterInteractionContext",
            "GetTranslationParameterInteractionContext",
            "SetTranslationParameterInteractionContext",
            "AddPointerInteractionContext",
            "RemovePointerInteractionContext",
            "ProcessPointerFramesInteractionContext",
            "BufferPointerPacketsInteractionContext",
            "ProcessBufferedPacketsInteractionContext",
            "ProcessInertiaInteractionContext",
            "ResetInteractionContext",
            "StopInteractionContext",
            "GetStateInteractionContext",
            "SetInertiaParameterInteractionContext",
            "GetInertiaParameterInteractionContext",
            "SetMouseWheelParameterInteractionContext",
            "GetMouseWheelParameterInteractionContext",
            "SetCrossSlideParametersInteractionContext",
            "GetCrossSlideParameterInteractionContext",
            "SetPivotInteractionContext",
            "NINPUT_2502",
        ] {
            assert!(
                crate::lookup("ninput.dll", name).is_some(),
                "missing ninput.dll export {name}"
            );
        }
    }
}
