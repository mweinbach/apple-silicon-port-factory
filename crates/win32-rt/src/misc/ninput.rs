// Ported from Wine 11.23 dlls/ninput/ (LGPL-2.1-or-later)
//! `ninput.dll`: Windows Interaction Context API (`HINTERACTIONCONTEXT`).
//!
//! Provides opaque handle-validated interaction context lifecycle, property
//! management (`MEASUREMENT_UNITS`, `INTERACTION_UI_FEEDBACK`, `FILTER_POINTERS`),
//! per-interaction configuration flags (`MANIPULATION`, `TAP`, `SECONDARY_TAP`,
//! `HOLD`, `DRAG`, `CROSS_SLIDE`), cross-slide / inertia / mouse-wheel / pivot
//! parameters, pointer registration (`AddPointerInteractionContext` /
//! `RemovePointerInteractionContext`), pointer packet buffering & frame
//! processing with tap/manipulation output callback dispatch, and state queries.

use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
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

pub static ORDINALS: &[(u16, &str)] = &[(2502, "NINPUT_2502")];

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
pub const MOUSE_WHEEL_PARAMETER_DELTA_SCALE: u32 = 4;
pub const MOUSE_WHEEL_PARAMETER_DELTA_ROTATION: u32 = 5;
pub const MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_X: u32 = 6;
pub const MOUSE_WHEEL_PARAMETER_PAGE_TRANSLATION_Y: u32 = 7;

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

// ---------------------------------------------------------------------------
// Interaction Context State Table
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct InteractionContext {
    measurement_units: u32,
    ui_feedback: u32,
    filter_pointers: u32,
    config_flags: [u32; 6],
    active_pointers: HashSet<u32>,
    buffered_packets: Vec<POINTER_INFO>,
    output_callback: usize,
    output_client_data: usize,
    state: u32,
    last_x: f32,
    last_y: f32,
    start_x: f32,
    start_y: f32,
    last_input_type: u32,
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
            active_pointers: HashSet::new(),
            buffered_packets: Vec::new(),
            output_callback: 0,
            output_client_data: 0,
            state: INTERACTION_STATE_IDLE,
            last_x: 0.0,
            last_y: 0.0,
            start_x: 0.0,
            start_y: 0.0,
            last_input_type: 0,
            pivot: (0.0, 0.0, 0.0),
            inertia_params: HashMap::new(),
            mouse_wheel_params: HashMap::new(),
            cross_slide_params: [0.0; 4],
        }
    }

    fn reset(&mut self) {
        self.active_pointers.clear();
        self.buffered_packets.clear();
        self.state = INTERACTION_STATE_IDLE;
        self.last_x = 0.0;
        self.last_y = 0.0;
        self.start_x = 0.0;
        self.start_y = 0.0;
        self.config_flags = [INTERACTION_CONFIGURATION_FLAG_NONE; 6];
        self.measurement_units = INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_HIMETRIC;
        self.ui_feedback = TRUE as u32;
        self.filter_pointers = TRUE as u32;
        self.pivot = (0.0, 0.0, 0.0);
        self.inertia_params.clear();
        self.mouse_wheel_params.clear();
        self.cross_slide_params = [0.0; 4];
    }

    fn pointer_coords(&self, info: &POINTER_INFO) -> (f32, f32) {
        if self.measurement_units == INTERACTION_CONTEXT_PROPERTY_MEASUREMENT_UNITS_SCREEN {
            (info.pt_pixel_location.x as f32, info.pt_pixel_location.y as f32)
        } else {
            (info.pt_himetric_location.x as f32, info.pt_himetric_location.y as f32)
        }
    }

    /// Process a single pointer packet, returning any output events to dispatch
    /// AFTER the global context lock is released.
    fn process_packet(&mut self, info: &POINTER_INFO) -> Vec<INTERACTION_CONTEXT_OUTPUT> {
        let mut outputs = Vec::new();
        let (x, y) = self.pointer_coords(info);
        self.last_input_type = info.pointer_type;

        let manip_enabled = (self.config_flags[(INTERACTION_ID_MANIPULATION - 1) as usize]
            & INTERACTION_CONFIGURATION_FLAG_MANIPULATION)
            != 0;
        let tap_enabled = (self.config_flags[(INTERACTION_ID_TAP - 1) as usize]
            & INTERACTION_CONFIGURATION_FLAG_TAP)
            != 0;

        if (info.pointer_flags & POINTER_FLAG_CANCELED) != 0 {
            if self.state == INTERACTION_STATE_IN_INTERACTION && manip_enabled {
                outputs.push(INTERACTION_CONTEXT_OUTPUT {
                    interaction_id: INTERACTION_ID_MANIPULATION,
                    interaction_flags: INTERACTION_FLAG_END | INTERACTION_FLAG_CANCEL,
                    input_type: info.pointer_type,
                    x,
                    y,
                    arguments: INTERACTION_ARGUMENTS_MANIPULATION {
                        delta: MANIPULATION_TRANSFORM { scale: 1.0, ..Default::default() },
                        cumulative: MANIPULATION_TRANSFORM {
                            translation_x: x - self.start_x,
                            translation_y: y - self.start_y,
                            scale: 1.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                });
            }
            self.active_pointers.remove(&info.pointer_id);
            if self.active_pointers.is_empty() {
                self.state = INTERACTION_STATE_IDLE;
            }
            return outputs;
        }

        if (info.pointer_flags & POINTER_FLAG_DOWN) != 0 {
            self.active_pointers.insert(info.pointer_id);
            self.start_x = x;
            self.start_y = y;
            self.last_x = x;
            self.last_y = y;
            self.state = INTERACTION_STATE_IN_INTERACTION;
            if manip_enabled {
                outputs.push(INTERACTION_CONTEXT_OUTPUT {
                    interaction_id: INTERACTION_ID_MANIPULATION,
                    interaction_flags: INTERACTION_FLAG_BEGIN,
                    input_type: info.pointer_type,
                    x,
                    y,
                    arguments: INTERACTION_ARGUMENTS_MANIPULATION {
                        delta: MANIPULATION_TRANSFORM { scale: 1.0, ..Default::default() },
                        cumulative: MANIPULATION_TRANSFORM { scale: 1.0, ..Default::default() },
                        ..Default::default()
                    },
                });
            }
        } else if (info.pointer_flags & POINTER_FLAG_UPDATE) != 0 {
            if self.state == INTERACTION_STATE_IN_INTERACTION {
                let dx = x - self.last_x;
                let dy = y - self.last_y;
                let cx = x - self.start_x;
                let cy = y - self.start_y;
                self.last_x = x;
                self.last_y = y;
                if manip_enabled {
                    outputs.push(INTERACTION_CONTEXT_OUTPUT {
                        interaction_id: INTERACTION_ID_MANIPULATION,
                        interaction_flags: INTERACTION_FLAG_NONE,
                        input_type: info.pointer_type,
                        x,
                        y,
                        arguments: INTERACTION_ARGUMENTS_MANIPULATION {
                            delta: MANIPULATION_TRANSFORM {
                                translation_x: dx,
                                translation_y: dy,
                                scale: 1.0,
                                ..Default::default()
                            },
                            cumulative: MANIPULATION_TRANSFORM {
                                translation_x: cx,
                                translation_y: cy,
                                scale: 1.0,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    });
                }
            }
        } else if (info.pointer_flags & POINTER_FLAG_UP) != 0 {
            let dx = x - self.last_x;
            let dy = y - self.last_y;
            let cx = x - self.start_x;
            let cy = y - self.start_y;
            self.last_x = x;
            self.last_y = y;
            if self.state == INTERACTION_STATE_IN_INTERACTION {
                if manip_enabled {
                    outputs.push(INTERACTION_CONTEXT_OUTPUT {
                        interaction_id: INTERACTION_ID_MANIPULATION,
                        interaction_flags: INTERACTION_FLAG_END,
                        input_type: info.pointer_type,
                        x,
                        y,
                        arguments: INTERACTION_ARGUMENTS_MANIPULATION {
                            delta: MANIPULATION_TRANSFORM {
                                translation_x: dx,
                                translation_y: dy,
                                scale: 1.0,
                                ..Default::default()
                            },
                            cumulative: MANIPULATION_TRANSFORM {
                                translation_x: cx,
                                translation_y: cy,
                                scale: 1.0,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    });
                }
                if tap_enabled && (cx * cx + cy * cy) <= 100.0 {
                    let mut out = INTERACTION_CONTEXT_OUTPUT {
                        interaction_id: INTERACTION_ID_TAP,
                        interaction_flags: INTERACTION_FLAG_NONE,
                        input_type: info.pointer_type,
                        x,
                        y,
                        arguments: Default::default(),
                    };
                    // `INTERACTION_ARGUMENTS_TAP.count` occupies the first u32 of `arguments`.
                    out.arguments.delta.translation_x = f32::from_bits(1u32);
                    outputs.push(out);
                }
            }
            self.active_pointers.remove(&info.pointer_id);
            if self.active_pointers.is_empty() {
                self.state = INTERACTION_STATE_IDLE;
            }
        }

        outputs
    }
}

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x4E49_0001);
static CONTEXTS: OnceLock<Mutex<HashMap<usize, InteractionContext>>> = OnceLock::new();

fn contexts() -> &'static Mutex<HashMap<usize, InteractionContext>> {
    CONTEXTS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn dispatch_outputs(callback: usize, client_data: usize, outputs: &[INTERACTION_CONTEXT_OUTPUT]) {
    if callback == 0 || outputs.is_empty() {
        return;
    }
    for out in outputs {
        crate::call_guest8(
            callback,
            client_data as u64,
            out as *const INTERACTION_CONTEXT_OUTPUT as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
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
    if configuration.is_null() {
        return E_POINTER;
    }
    let mut items = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let cfg = std::ptr::read_unaligned(configuration.add(i));
        if cfg.interaction_id == INTERACTION_ID_NONE || cfg.interaction_id > INTERACTION_ID_CROSS_SLIDE
        {
            return E_INVALIDARG;
        }
        items.push(cfg);
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    for cfg in items {
        ctx.config_flags[(cfg.interaction_id - 1) as usize] = cfg.enable;
    }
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
    if configuration.is_null() {
        return E_POINTER;
    }
    let mut ids = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let cfg = std::ptr::read_unaligned(configuration.add(i));
        if cfg.interaction_id == INTERACTION_ID_NONE || cfg.interaction_id > INTERACTION_ID_CROSS_SLIDE
        {
            return E_INVALIDARG;
        }
        ids.push(cfg.interaction_id);
    }
    for (i, id) in ids.into_iter().enumerate() {
        let out = INTERACTION_CONTEXT_CONFIGURATION {
            interaction_id: id,
            enable: ctx.config_flags[(id - 1) as usize],
        };
        std::ptr::write_unaligned(configuration.add(i), out);
    }
    S_OK
}

pub unsafe extern "win64" fn RegisterOutputCallbackInteractionContext(
    handle: usize,
    callback: usize,
    data: *mut c_void,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.output_callback = callback;
    ctx.output_client_data = data as usize;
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
    ctx.active_pointers.insert(pointer_id);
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
    ctx.active_pointers.remove(&pointer_id);
    if ctx.active_pointers.is_empty() {
        ctx.state = INTERACTION_STATE_IDLE;
    }
    S_OK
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
    if pointer_info.is_null() {
        return E_POINTER;
    }
    let mut packets = Vec::with_capacity(entries_count as usize);
    for i in 0..entries_count as usize {
        packets.push(std::ptr::read_unaligned(pointer_info.add(i)));
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.buffered_packets.extend(packets);
    S_OK
}

pub unsafe extern "win64" fn ProcessBufferedPacketsInteractionContext(handle: usize) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let (cb, data, outputs) = {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        let packets = std::mem::take(&mut ctx.buffered_packets);
        let mut all_out = Vec::new();
        for pkt in &packets {
            all_out.extend(ctx.process_packet(pkt));
        }
        (ctx.output_callback, ctx.output_client_data, all_out)
    };
    // Lock dropped before invoking guest callback.
    dispatch_outputs(cb, data, &outputs);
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
    if entries_count == 0 || pointer_count == 0 {
        return E_INVALIDARG;
    }
    if pointer_info.is_null() {
        return E_POINTER;
    }
    let Some(total) = (entries_count as usize).checked_mul(pointer_count as usize) else {
        return E_INVALIDARG;
    };
    let mut packets = Vec::with_capacity(total);
    for i in 0..total {
        packets.push(std::ptr::read_unaligned(pointer_info.add(i)));
    }
    let (cb, data, outputs) = {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        let mut all_out = Vec::new();
        for pkt in &packets {
            all_out.extend(ctx.process_packet(pkt));
        }
        (ctx.output_callback, ctx.output_client_data, all_out)
    };
    dispatch_outputs(cb, data, &outputs);
    S_OK
}

pub unsafe extern "win64" fn ProcessInertiaInteractionContext(handle: usize) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&handle) {
        return E_HANDLE;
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
    if handle == 0 {
        return E_HANDLE;
    }
    let (cb, data, output) = {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        let out = if ctx.state == INTERACTION_STATE_IN_INTERACTION
            && (ctx.config_flags[(INTERACTION_ID_MANIPULATION - 1) as usize]
                & INTERACTION_CONFIGURATION_FLAG_MANIPULATION)
                != 0
        {
            Some(INTERACTION_CONTEXT_OUTPUT {
                interaction_id: INTERACTION_ID_MANIPULATION,
                interaction_flags: INTERACTION_FLAG_END,
                input_type: ctx.last_input_type,
                x: ctx.last_x,
                y: ctx.last_y,
                arguments: INTERACTION_ARGUMENTS_MANIPULATION {
                    delta: MANIPULATION_TRANSFORM { scale: 1.0, ..Default::default() },
                    cumulative: MANIPULATION_TRANSFORM {
                        translation_x: ctx.last_x - ctx.start_x,
                        translation_y: ctx.last_y - ctx.start_y,
                        scale: 1.0,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            })
        } else {
            None
        };
        ctx.state = INTERACTION_STATE_IDLE;
        ctx.active_pointers.clear();
        ctx.buffered_packets.clear();
        (ctx.output_callback, ctx.output_client_data, out)
    };
    if let Some(o) = output {
        dispatch_outputs(cb, data, &[o]);
    }
    S_OK
}

pub unsafe extern "win64" fn GetStateInteractionContext(
    handle: usize,
    _pointer_info: *const POINTER_INFO,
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
    std::ptr::write_unaligned(state, ctx.state);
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
        || !value.is_finite()
    {
        return E_INVALIDARG;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    ctx.inertia_params.insert(inertia_parameter, value);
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

/// Undocumented export at ordinal 2502 (matches Wine 11.23 `ninput` conformance tests).
pub unsafe extern "win64" fn NINPUT_2502(
    handle: usize,
    _p1: *mut c_void,
    _p2: *mut c_void,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&handle) {
        return E_HANDLE;
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "win64" fn collect_output(data: *mut c_void, out: *const INTERACTION_CONTEXT_OUTPUT) {
        let log = &mut *(data as *mut Vec<INTERACTION_CONTEXT_OUTPUT>);
        log.push(std::ptr::read_unaligned(out));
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
            assert_eq!(NINPUT_2502(0, std::ptr::null_mut(), std::ptr::null_mut()), E_HANDLE);
            assert_eq!(NINPUT_2502(ctx, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);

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
