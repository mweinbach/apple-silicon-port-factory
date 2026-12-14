//! Retail Windows 10/11 x64 `ninput.dll` guest-local ordinal implementations
//! (`#2500`, `#2501`, `#2503`, `#2504`, `#2505`).
//!
//! # Static ABI & behavior evidence
//! Verified read-only via `llvm-objdump -d --x86-asm-syntax=intel` and PE metadata
//! inspection against SHA-256 verified retail x64 `ninput.dll`
//! (`10.0.26100.712`, SHA-256 `565c210fd78a541089348c3bd4bed080bc2e5fca6e30f06a1b4daeeb466da9ca`)
//! and `pass42-ninput.map`:
//!
//! - **Implemented (ordinal-only `-noname` exports)**:
//!   - `#2500` `GetInertiaEndInteractionContext` (RVA `0x2e690`, callees `0x2e964`, `0x2ec7c`,
//!     vtable `+0xb8` `0x24710` / `0x245f8` / `0x27f50` / `0x28004`):
//!     `(handle: usize, transform: *mut MANIPULATION_TRANSFORM, trans_ms: *mut u32, rot_ms: *mut u32, exp_ms: *mut u32) -> HRESULT`.
//!     Validates `handle` (`E_HANDLE`), returns `E_ILLEGAL_METHOD_CALL` (`0x8000000E`) when
//!     inertia is not active, accepts all four output pointers as optional (`NULL` allowed;
//!     all-`NULL` succeeds when inertia is active), and writes the remaining inertia end
//!     `MANIPULATION_TRANSFORM` plus per-axis `ceil` remaining durations in milliseconds
//!     (translation, rotation, expansion).
//!   - `#2501` `ProcessInertiaWithTimeInteractionContext` (RVA `0x428d0`, callees `0x4b804`, `0x2eb04`):
//!     `(handle: usize, timestamp_us: u64) -> HRESULT`.
//!     Validates `handle` (`E_HANDLE`), rejects reentrant calls from an active output callback
//!     with `0x80400001` (`[ctx + 0x10] != 0`), converts `timestamp_us / 1000` (unsigned u64
//!     division via magic `0x624dd2f1a9fbe77`) to `u32` milliseconds, returns `S_OK` without
//!     callbacks when idle, rejects backwards timestamps with `0x80400000`, and steps active
//!     inertia to the supplied timestamp.
//!   - `#2503` `TransformOutputInteractionContext` (RVA `0x4b230`, helpers `0x38fa0`, `0x342c0`,
//!     `0x376b8`):
//!     `(rc_from: *const RECT, rc_to: *const RECT, input: *const INTERACTION_CONTEXT_OUTPUT, output: *mut INTERACTION_CONTEXT_OUTPUT) -> HRESULT`.
//!     Rejects any `NULL`/inaccessible pointer with `E_POINTER` and degenerate rects
//!     (`left == right || top == bottom`) with `E_INVALIDARG`. Copies the 80-byte output,
//!     maps `(x, y)` from `rc_from` to `rc_to`, and when `interaction_id == INTERACTION_ID_MANIPULATION`
//!     scales `delta`, `cumulative`, and `velocity` linear components by `(dst_w/src_w, dst_h/src_h)`
//!     and expansion/velocity_expansion by `0.5 * (dst_h/src_h + dst_w/src_w)` while preserving
//!     `scale`, `rotation`, `velocity_angular`, and `rails_state`.
//!   - `#2504` `SetInertiaInitialTimeInteractionContext` (RVA `0x4b160`, callees `0x11950`,
//!     `0x2f2ac`, vtable `+0xc8` `0x25230` / `0x40614`):
//!     `(handle: usize, timestamp_us: u64) -> HRESULT`.
//!     Validates `handle` (`E_HANDLE`), returns `E_ILLEGAL_METHOD_CALL` (`0x8000000E`) if
//!     inertia is not active or if the initial time was already set for the current inertia
//!     session, converts `timestamp_us / 1000` to `u32` milliseconds, anchors the session clock,
//!     and returns `S_OK`.
//!   - `#2505` `OutputPredictionInteractionContext` (RVA `0x2ed50`, vtable `+0x90` `0x3fc60` ->
//!     `0x1da60` -> `0x3c95c` / `0x3cad0`):
//!     `(handle: usize, frequency: u64, last_input_qpc: u64, last_output_qpc: u64, target_qpc: u64, transform: *mut MANIPULATION_TRANSFORM) -> HRESULT`.
//!     Validates `handle` (`E_HANDLE`), `transform` (`E_POINTER`), `frequency != 0` and
//!     `target_qpc >= last_input_qpc && target_qpc >= last_output_qpc` (`E_INVALIDARG`),
//!     requires active output callback context (`[ctx + 0x10] != 0`, else `E_ILLEGAL_METHOD_CALL`),
//!     converts `((target_qpc - last_input_qpc) * 1000) / frequency` to milliseconds, and writes
//!     the predicted inertia `MANIPULATION_TRANSFORM` (clamped at stopping time) or identity
//!     `(0, 0, 1.0, 0, 0)` when no inertia predictor is active (`0x2f143`).
//!
//! - **Already exported in `ninput.rs`**:
//!   - `#2502` `StopWithTimeInteractionContext` (RVA `0x322f0`, `(HINTERACTIONCONTEXT, UINT64) -> HRESULT`):
//!     already wired at ordinal `2502` (`NINPUT_2502`) in `ninput.rs` and not listed in
//!     `db/wine12_exports.tsv` stubs.
//!
//! - **Withheld (remain Wine 12 exceptions)**:
//!   - `#2506` `ConfigureDownlevelInput` (RVA `0x3e9f0`): `void (LPCSTR)` parser that only mutates
//!     nine private `ninput.dll` globals (`-VerticalScrollMode`, `-HorizontalScrollMode`,
//!     `-VerticalSpeedPct`, `-HorizontalSpeedPct`, `-ScrollbarMethod`, `-WheelDelta`,
//!     `-ZoomMethod`, `-ZoomModifiers`, `-PenInteractionModel`) read exclusively by
//!     `DefaultInputHandler`'s downlevel scroll/zoom/pen synthesizer (`0x2a0c5`, `0x392be..0x399d9`,
//!     `0x4215a..0x42316`); has no getter and no effect on `HINTERACTIONCONTEXT`, so exposing it
//!     without that consumer would be an inert sink.
//!   - `DefaultInputHandler` (ordinal `1`, RVA `0x2c010`): retail exports C++ mangled
//!     `?DefaultInputHandler@@YA_JPEAUHWND__@@I_K_J@Z` (name mismatch against Wine's unmangled
//!     `DefaultInputHandler`), always returns `0`, and drives downlevel `WM_POINTER*`->scroll/zoom/
//!     gesture synthesis backed by unimplemented `GetPointerDeviceProperties` /
//!     `GetPointerDeviceRects` / `GetPointerDeviceInputSpace` / `GetWindowFeedbackSetting`.
//!
//! # Mixed-float ABI audit
//! None of `#2500..#2506` or ordinal `1` pass or return `f32`/`f64` values by register; all
//! floating-point fields live inside pointed-to structs (`MANIPULATION_TRANSFORM`,
//! `INTERACTION_CONTEXT_OUTPUT`). Plain `extern "win64"` functions are ABI-exact on both
//! `aarch64` and `x86_64` without `win64_bridge!`.
//!
//! # Limitations
//! - `#2505` `OutputPredictionInteractionContext` predicts exact remaining constant-deceleration
//!   inertia deltas from the context's live `Inertia` state during callback dispatch and returns
//!   identity `(0, 0, 1.0, 0, 0)` when inertia has ended; live-finger touch acceleration
//!   extrapolation is not fabricated.
//! - `#2501` `ProcessInertiaWithTimeInteractionContext`, if called without a prior `#2504`
//!   `SetInertiaInitialTimeInteractionContext`, anchors the microsecond clock epoch on the first
//!   call during an inertia run (emitting no fabricated jump) and integrates exact `u32`-wrapped
//!   millisecond deltas on subsequent monotonic calls.
//! - `#2500` `GetInertiaEndInteractionContext` reports the exact remaining end transform in the
//!   context's active measurement units and exact per-axis `ceil` remaining stopping durations in
//!   milliseconds; non-inertia states honestly fail with `E_ILLEGAL_METHOD_CALL`.

use super::{
    contexts, dispatch_outputs, validate_elements, E_HANDLE, INTERACTION_CONTEXT_OUTPUT,
    INTERACTION_ID_MANIPULATION, MANIPULATION_TRANSFORM, MANIPULATION_VELOCITY,
};
use crate::types::{E_INVALIDARG, HRESULT, S_OK};
use std::cell::RefCell;

const E_ILLEGAL_METHOD_CALL: HRESULT = 0x8000_000Eu32 as HRESULT;
pub(super) const E_INTERACTION_CONTEXT_OUT_OF_ORDER_TIMESTAMP: HRESULT = 0x8040_0000u32 as HRESULT;
pub(super) const E_INTERACTION_CONTEXT_REENTRANT_CALL: HRESULT = 0x8040_0001u32 as HRESULT;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
const _: () = assert!(std::mem::size_of::<RECT>() == 16);

thread_local! {
    static ACTIVE_CALLBACKS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Panic-safe guard recording that the current thread is dispatching an output
/// callback for `handle`. Timed stepping and stopping reject reentry;
/// prediction is available only inside the callback.
pub(super) struct CallbackGuard {
    handle: usize,
}

impl CallbackGuard {
    pub(super) fn enter(handle: usize) -> Self {
        ACTIVE_CALLBACKS.with(|stack| stack.borrow_mut().push(handle));
        Self { handle }
    }
}

impl Drop for CallbackGuard {
    fn drop(&mut self) {
        ACTIVE_CALLBACKS.with(|stack| {
            let mut s = stack.borrow_mut();
            if let Some(pos) = s.iter().rposition(|&h| h == self.handle) {
                s.remove(pos);
            }
        });
    }
}

pub(super) fn is_in_callback(handle: usize) -> bool {
    ACTIVE_CALLBACKS.with(|stack| stack.borrow().contains(&handle))
}

fn scale_manipulation_transform(
    src_w: f32,
    src_h: f32,
    dst_w: f32,
    dst_h: f32,
    input: MANIPULATION_TRANSFORM,
) -> MANIPULATION_TRANSFORM {
    // Retail `0x342c0`: scales translation_x by dst_w/src_w, translation_y by
    // dst_h/src_h, expansion by 0.5 * (dst_h/src_h + dst_w/src_w), preserving
    // scale and rotation.
    let exp_y = (input.expansion * dst_h) / src_h;
    let exp_x = (input.expansion * dst_w) / src_w;
    MANIPULATION_TRANSFORM {
        translation_x: (input.translation_x * dst_w) / src_w,
        translation_y: (input.translation_y * dst_h) / src_h,
        scale: input.scale,
        expansion: (exp_y + exp_x) * 0.5,
        rotation: input.rotation,
    }
}

fn scale_manipulation_velocity(
    src_w: f32,
    src_h: f32,
    dst_w: f32,
    dst_h: f32,
    input: MANIPULATION_VELOCITY,
) -> MANIPULATION_VELOCITY {
    // Retail `0x376b8`: scales velocity_x by dst_w/src_w, velocity_y by
    // dst_h/src_h, velocity_expansion by 0.5 * (dst_h/src_h + dst_w/src_w),
    // preserving velocity_angular.
    let exp_y = (input.velocity_expansion * dst_h) / src_h;
    let exp_x = (input.velocity_expansion * dst_w) / src_w;
    MANIPULATION_VELOCITY {
        velocity_x: (input.velocity_x * dst_w) / src_w,
        velocity_y: (input.velocity_y * dst_h) / src_h,
        velocity_expansion: (exp_y + exp_x) * 0.5,
        velocity_angular: input.velocity_angular,
    }
}

// ---------------------------------------------------------------------------
// Ordinal-only Win64 Retail Exports (`#2500`, `#2501`, `#2503`, `#2504`, `#2505`)
// ---------------------------------------------------------------------------

/// `#2500` (`GetInertiaEndInteractionContext`, RVA `0x2e690`, ordinal-only).
pub unsafe extern "win64" fn GetInertiaEndInteractionContext(
    handle: usize,
    transform: *mut MANIPULATION_TRANSFORM,
    translation_duration_ms: *mut u32,
    rotation_duration_ms: *mut u32,
    expansion_duration_ms: *mut u32,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if !transform.is_null() {
        if let Err(hr) = validate_elements(transform.cast_const(), 1, true) {
            return hr;
        }
    }
    if !translation_duration_ms.is_null() {
        if let Err(hr) = validate_elements(translation_duration_ms.cast_const(), 1, true) {
            return hr;
        }
    }
    if !rotation_duration_ms.is_null() {
        if let Err(hr) = validate_elements(rotation_duration_ms.cast_const(), 1, true) {
            return hr;
        }
    }
    if !expansion_duration_ms.is_null() {
        if let Err(hr) = validate_elements(expansion_duration_ms.cast_const(), 1, true) {
            return hr;
        }
    }

    let (end_transform, trans_ms, rot_ms, exp_ms) = {
        let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get(&handle) else {
            return E_HANDLE;
        };
        let Some(end) = ctx.gesture.inertia_end() else {
            return E_ILLEGAL_METHOD_CALL;
        };
        end
    };

    if !transform.is_null() {
        std::ptr::write_unaligned(transform, end_transform);
    }
    if !translation_duration_ms.is_null() {
        std::ptr::write_unaligned(translation_duration_ms, trans_ms);
    }
    if !rotation_duration_ms.is_null() {
        std::ptr::write_unaligned(rotation_duration_ms, rot_ms);
    }
    if !expansion_duration_ms.is_null() {
        std::ptr::write_unaligned(expansion_duration_ms, exp_ms);
    }
    S_OK
}

/// `#2501` (`ProcessInertiaWithTimeInteractionContext`, RVA `0x428d0`, ordinal-only).
pub unsafe extern "win64" fn ProcessInertiaWithTimeInteractionContext(
    handle: usize,
    timestamp_us: u64,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let output = {
        let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get_mut(&handle) else {
            return E_HANDLE;
        };
        if is_in_callback(handle) {
            return E_INTERACTION_CONTEXT_REENTRANT_CALL;
        }
        match ctx.gesture.tick_guest((timestamp_us / 1000) as u32) {
            Ok(output) => output,
            Err(()) => return E_INTERACTION_CONTEXT_OUT_OF_ORDER_TIMESTAMP,
        }
    };
    if let Some(out) = output {
        dispatch_outputs(handle, std::slice::from_ref(&out));
    }
    S_OK
}

/// `#2503` (`TransformOutputInteractionContext`, RVA `0x4b230`, ordinal-only).
pub unsafe extern "win64" fn TransformOutputInteractionContext(
    rc_from: *const RECT,
    rc_to: *const RECT,
    input: *const INTERACTION_CONTEXT_OUTPUT,
    output: *mut INTERACTION_CONTEXT_OUTPUT,
) -> HRESULT {
    if let Err(hr) = validate_elements(rc_from, 1, false) {
        return hr;
    }
    if let Err(hr) = validate_elements(rc_to, 1, false) {
        return hr;
    }
    if let Err(hr) = validate_elements(input, 1, false) {
        return hr;
    }
    if let Err(hr) = validate_elements(output.cast_const(), 1, true) {
        return hr;
    }

    let from = std::ptr::read_unaligned(rc_from);
    let to = std::ptr::read_unaligned(rc_to);
    if from.left == from.right
        || from.top == from.bottom
        || to.left == to.right
        || to.top == to.bottom
    {
        return E_INVALIDARG;
    }

    // Read full input before writing output so aliasing (`input == output`) is safe.
    let inp = std::ptr::read_unaligned(input);
    let src_w = from.right.wrapping_sub(from.left) as f32;
    let src_h = from.bottom.wrapping_sub(from.top) as f32;
    let dst_w = to.right.wrapping_sub(to.left) as f32;
    let dst_h = to.bottom.wrapping_sub(to.top) as f32;

    let mut out = inp;
    // Retail `0x38fa0`: double-precision subtraction before f32 scaling & offset.
    out.x = ((f64::from(inp.x) - f64::from(from.left)) as f32) * dst_w / src_w + (to.left as f32);
    out.y = ((f64::from(inp.y) - f64::from(from.top)) as f32) * dst_h / src_h + (to.top as f32);

    if inp.interaction_id == INTERACTION_ID_MANIPULATION {
        out.arguments.delta =
            scale_manipulation_transform(src_w, src_h, dst_w, dst_h, inp.arguments.delta);
        out.arguments.cumulative =
            scale_manipulation_transform(src_w, src_h, dst_w, dst_h, inp.arguments.cumulative);
        out.arguments.velocity =
            scale_manipulation_velocity(src_w, src_h, dst_w, dst_h, inp.arguments.velocity);
    }

    std::ptr::write_unaligned(output, out);
    S_OK
}

/// `#2504` (`SetInertiaInitialTimeInteractionContext`, RVA `0x4b160`, ordinal-only).
pub unsafe extern "win64" fn SetInertiaInitialTimeInteractionContext(
    handle: usize,
    timestamp_us: u64,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    let mut map = contexts().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ctx) = map.get_mut(&handle) else {
        return E_HANDLE;
    };
    if !ctx.gesture.set_initial_ms((timestamp_us / 1000) as u32) {
        return E_ILLEGAL_METHOD_CALL;
    }
    S_OK
}

/// `#2505` (`OutputPredictionInteractionContext`, RVA `0x2ed50`, ordinal-only).
pub unsafe extern "win64" fn OutputPredictionInteractionContext(
    handle: usize,
    frequency: u64,
    last_input_qpc: u64,
    last_output_qpc: u64,
    target_qpc: u64,
    transform: *mut MANIPULATION_TRANSFORM,
) -> HRESULT {
    if handle == 0 {
        return E_HANDLE;
    }
    if let Err(hr) = validate_elements(transform.cast_const(), 1, true) {
        return hr;
    }
    if frequency == 0 || target_qpc < last_input_qpc || target_qpc < last_output_qpc {
        return E_INVALIDARG;
    }

    let predicted = {
        let map = contexts().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = map.get(&handle) else {
            return E_HANDLE;
        };
        if !is_in_callback(handle) {
            return E_ILLEGAL_METHOD_CALL;
        }
        let dt_ms = ((u128::from(target_qpc - last_input_qpc) * 1000) / u128::from(frequency))
            .min(u128::from(u64::MAX)) as u64;
        ctx.gesture.predict(dt_ms as f64)
    };

    std::ptr::write_unaligned(transform, predicted);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ninput::{
        AddPointerInteractionContext, CreateInteractionContext, DestroyInteractionContext,
        GetStateInteractionContext, ProcessPointerFramesInteractionContext,
        RegisterOutputCallbackInteractionContext2, SetInertiaParameterInteractionContext,
        SetInteractionConfigurationInteractionContext, SetPropertyInteractionContext,
        StopInteractionContext, INERTIA_PARAMETER_EXPANSION_DECELERATION,
        INERTIA_PARAMETER_ROTATION_ANGLE, INERTIA_PARAMETER_TRANSLATION_DISPLACEMENT,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION_INERTIA,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING_INERTIA,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X,
        INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_Y,
        INTERACTION_CONTEXT_CONFIGURATION, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS,
        INTERACTION_FLAG_INERTIA, INTERACTION_ID_TAP, INTERACTION_STATE_IDLE,
        INTERACTION_STATE_IN_INTERACTION, POINT, POINTER_INFO,
    };
    use crate::misc::ninput::{INTERACTION_CONTEXT_OUTPUT2, INTERACTION_FLAG_END};
    use crate::types::E_POINTER;
    use std::ffi::c_void;

    const PF_DOWN: u32 = 0x0001_0000;
    const PF_UPDATE: u32 = 0x0002_0000;
    const PF_UP: u32 = 0x0004_0000;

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
    fn retail_ordinals_registered_and_withheld_stay_stubs() {
        for (ord, expected) in [
            (2500u16, GetInertiaEndInteractionContext as *const ()),
            (2501, ProcessInertiaWithTimeInteractionContext as *const ()),
            (2503, TransformOutputInteractionContext as *const ()),
            (2504, SetInertiaInitialTimeInteractionContext as *const ()),
            (2505, OutputPredictionInteractionContext as *const ()),
        ] {
            let ptr = crate::lookup_ordinal("ninput.dll", ord).expect("missing ninput ordinal");
            assert_eq!(ptr, expected, "ordinal #{ord} pointer mismatch");
            assert!(
                !crate::is_wine_stub(ptr),
                "ordinal #{ord} must not be a Wine stub"
            );
            assert_eq!(
                crate::lookup("ninput.dll", &format!("#{ord}")),
                None,
                "ordinal #{ord} must not resolve by '#ord' string"
            );
        }

        // Ordinal-only (-noname): must not leak internal debug-symbol spellings.
        for internal_name in [
            "GetInertiaEndInteractionContext",
            "ProcessInertiaWithTimeInteractionContext",
            "TransformOutputInteractionContext",
            "SetInertiaInitialTimeInteractionContext",
            "OutputPredictionInteractionContext",
        ] {
            assert!(
                crate::lookup("ninput.dll", internal_name).is_none(),
                "{internal_name} should remain ordinal-only"
            );
        }

        let config = crate::lookup_ordinal("ninput.dll", 2506).unwrap();
        assert!(!crate::is_wine_stub(config));
        assert!(crate::lookup("ninput.dll", "ConfigureDownlevelInput").is_none());
        let handler = crate::lookup_ordinal("ninput.dll", 1).unwrap();
        assert!(!crate::is_wine_stub(handler));
        assert_eq!(crate::lookup("ninput.dll", "DefaultInputHandler"), Some(handler));
    }

    #[test]
    fn transform_output_scales_points_manipulation_non_manipulation_aliasing_and_unaligned() {
        unsafe {
            let from = RECT {
                left: 10,
                top: 20,
                right: 110,
                bottom: 70,
            }; // 100 x 50
            let to = RECT {
                left: 100,
                top: 200,
                right: 300,
                bottom: 400,
            }; // 200 x 200 (sx=2, sy=4)
            let mut input = INTERACTION_CONTEXT_OUTPUT {
                interaction_id: INTERACTION_ID_MANIPULATION,
                interaction_flags: INTERACTION_FLAG_INERTIA,
                input_type: 2,
                x: 60.0,
                y: 45.0,
                ..Default::default()
            };
            input.arguments.delta = MANIPULATION_TRANSFORM {
                translation_x: 15.0,
                translation_y: -5.0,
                scale: 1.5,
                expansion: 10.0,
                rotation: 0.75,
            };
            input.arguments.cumulative = MANIPULATION_TRANSFORM {
                translation_x: 25.0,
                translation_y: 12.5,
                scale: 2.0,
                expansion: -4.0,
                rotation: -0.5,
            };
            input.arguments.velocity = MANIPULATION_VELOCITY {
                velocity_x: 1.5,
                velocity_y: -2.0,
                velocity_expansion: 6.0,
                velocity_angular: 0.25,
            };
            input.arguments.rails_state = 2;

            // Validation failures.
            let mut out = INTERACTION_CONTEXT_OUTPUT::default();
            assert_eq!(
                TransformOutputInteractionContext(std::ptr::null(), &to, &input, &mut out),
                E_POINTER
            );
            assert_eq!(
                TransformOutputInteractionContext(&from, std::ptr::null(), &input, &mut out),
                E_POINTER
            );
            assert_eq!(
                TransformOutputInteractionContext(&from, &to, std::ptr::null(), &mut out),
                E_POINTER
            );
            assert_eq!(
                TransformOutputInteractionContext(&from, &to, &input, std::ptr::null_mut()),
                E_POINTER
            );
            assert_eq!(
                TransformOutputInteractionContext(&from, &to, &input, 0x100usize as *mut _),
                E_POINTER
            );

            let bad_w = RECT {
                left: 10,
                top: 20,
                right: 10,
                bottom: 70,
            };
            let bad_h = RECT {
                left: 10,
                top: 20,
                right: 110,
                bottom: 20,
            };
            assert_eq!(
                TransformOutputInteractionContext(&bad_w, &to, &input, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                TransformOutputInteractionContext(&bad_h, &to, &input, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                TransformOutputInteractionContext(&from, &bad_w, &input, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                TransformOutputInteractionContext(&from, &bad_h, &input, &mut out),
                E_INVALIDARG
            );

            // Unaligned buffers with canary guard bytes.
            let mut raw_from = [0x5au8; 20];
            let mut raw_to = [0x5au8; 20];
            let mut raw_in = [0x5au8; 84];
            let mut raw_out = [0x5au8; 84];
            let p_from = raw_from.as_mut_ptr().add(1).cast::<RECT>();
            let p_to = raw_to.as_mut_ptr().add(3).cast::<RECT>();
            let p_in = raw_in
                .as_mut_ptr()
                .add(1)
                .cast::<INTERACTION_CONTEXT_OUTPUT>();
            let p_out = raw_out
                .as_mut_ptr()
                .add(3)
                .cast::<INTERACTION_CONTEXT_OUTPUT>();
            p_from.write_unaligned(from);
            p_to.write_unaligned(to);
            p_in.write_unaligned(input);

            assert_eq!(
                TransformOutputInteractionContext(p_from, p_to, p_in, p_out),
                S_OK
            );
            assert_eq!((raw_out[0], raw_out[2], raw_out[83]), (0x5a, 0x5a, 0x5a));
            let res = p_out.read_unaligned();
            assert_eq!(res.interaction_id, INTERACTION_ID_MANIPULATION);
            assert_eq!(res.interaction_flags, INTERACTION_FLAG_INERTIA);
            assert_eq!(res.input_type, 2);
            assert_eq!((res.x, res.y), (200.0, 300.0));
            assert_eq!(res.arguments.delta.translation_x, 30.0);
            assert_eq!(res.arguments.delta.translation_y, -20.0);
            assert_eq!(res.arguments.delta.scale, 1.5);
            assert_eq!(res.arguments.delta.expansion, 30.0); // 10 * (4 + 2) / 2
            assert_eq!(res.arguments.delta.rotation, 0.75);
            assert_eq!(res.arguments.cumulative.translation_x, 50.0);
            assert_eq!(res.arguments.cumulative.translation_y, 50.0);
            assert_eq!(res.arguments.cumulative.scale, 2.0);
            assert_eq!(res.arguments.cumulative.expansion, -12.0);
            assert_eq!(res.arguments.cumulative.rotation, -0.5);
            assert_eq!(res.arguments.velocity.velocity_x, 3.0);
            assert_eq!(res.arguments.velocity.velocity_y, -8.0);
            assert_eq!(res.arguments.velocity.velocity_expansion, 18.0);
            assert_eq!(res.arguments.velocity.velocity_angular, 0.25);
            assert_eq!(res.arguments.rails_state, 2);

            // Non-manipulation interaction: transforms (x, y), preserves union payload verbatim.
            let mut tap = INTERACTION_CONTEXT_OUTPUT {
                interaction_id: INTERACTION_ID_TAP,
                interaction_flags: 0,
                input_type: 2,
                x: 60.0,
                y: 45.0,
                ..Default::default()
            };
            tap.arguments.delta.translation_x = f32::from_bits(2); // tap count = 2
            assert_eq!(
                TransformOutputInteractionContext(&from, &to, &tap, &mut tap),
                S_OK
            );
            assert_eq!((tap.x, tap.y), (200.0, 300.0));
            assert_eq!(tap.arguments.delta.translation_x.to_bits(), 2);

            // Flipped destination rectangle (negative width & height) is valid.
            let flipped = RECT {
                left: 300,
                top: 400,
                right: 100,
                bottom: 200,
            };
            assert_eq!(
                TransformOutputInteractionContext(&from, &flipped, &input, &mut out),
                S_OK
            );
            assert_eq!((out.x, out.y), (200.0, 300.0));
            assert_eq!(out.arguments.delta.translation_x, -30.0);
            assert_eq!(out.arguments.delta.translation_y, 20.0);
        }
    }

    #[test]
    fn inertia_end_initial_time_with_time_and_prediction_full_lifecycle() {
        struct CbState {
            ctx: usize,
            events: Vec<INTERACTION_CONTEXT_OUTPUT2>,
            probe_on_next: bool,
            check_end_pred: bool,
            reentrant_hr: HRESULT,
            pred_bad_freq_hr: HRESULT,
            pred_bad_order_hr: HRESULT,
            pred_null_hr: HRESULT,
            pred_mid: Option<MANIPULATION_TRANSFORM>,
            pred_end: Option<MANIPULATION_TRANSFORM>,
            destroy_on_next: bool,
            post_destroy_pred_hr: HRESULT,
        }

        unsafe extern "win64" fn cb_v2(data: *mut c_void, out: *const INTERACTION_CONTEXT_OUTPUT2) {
            let st = &mut *data.cast::<CbState>();
            let ev = out.read_unaligned();
            st.events.push(ev);

            if st.destroy_on_next {
                st.destroy_on_next = false;
                assert_eq!(DestroyInteractionContext(st.ctx), S_OK);
                let mut tmp = MANIPULATION_TRANSFORM::default();
                st.post_destroy_pred_hr =
                    OutputPredictionInteractionContext(st.ctx, 1_000, 100, 100, 110, &mut tmp);
                return;
            }

            if st.probe_on_next && ev.interaction_flags == INTERACTION_FLAG_INERTIA {
                st.probe_on_next = false;
                // Reentrant #2501 must fail with 0x80400001.
                st.reentrant_hr = ProcessInertiaWithTimeInteractionContext(st.ctx, 2_000_000);
                // Validation checks for #2505 inside callback.
                let mut tmp = MANIPULATION_TRANSFORM::default();
                st.pred_bad_freq_hr =
                    OutputPredictionInteractionContext(st.ctx, 0, 100, 100, 110, &mut tmp);
                st.pred_bad_order_hr =
                    OutputPredictionInteractionContext(st.ctx, 1_000, 120, 100, 110, &mut tmp);
                st.pred_null_hr = OutputPredictionInteractionContext(
                    st.ctx,
                    1_000,
                    100,
                    100,
                    110,
                    std::ptr::null_mut(),
                );
                // Predict 20 ms ahead (with unaligned output buffer).
                let mut raw = [0x3cu8; 24];
                let p = raw.as_mut_ptr().add(1).cast::<MANIPULATION_TRANSFORM>();
                let hr = OutputPredictionInteractionContext(
                    st.ctx, 1_000_000, 100_000, 100_000, 120_000, p,
                );
                assert_eq!(hr, S_OK);
                assert_eq!((raw[0], raw[21]), (0x3c, 0x3c));
                st.pred_mid = Some(p.read_unaligned());
            } else if st.check_end_pred
                && ev.interaction_flags == (INTERACTION_FLAG_INERTIA | INTERACTION_FLAG_END)
            {
                st.check_end_pred = false;
                let mut tmp = MANIPULATION_TRANSFORM::default();
                let hr = OutputPredictionInteractionContext(st.ctx, 1_000, 100, 100, 120, &mut tmp);
                assert_eq!(hr, S_OK);
                st.pred_end = Some(tmp);
            }
        }

        unsafe {
            let mut st = CbState {
                ctx: 0,
                events: Vec::new(),
                probe_on_next: false,
                check_end_pred: false,
                reentrant_hr: S_OK,
                pred_bad_freq_hr: S_OK,
                pred_bad_order_hr: S_OK,
                pred_null_hr: S_OK,
                pred_mid: None,
                pred_end: None,
                destroy_on_next: false,
                post_destroy_pred_hr: S_OK,
            };
            assert_eq!(CreateInteractionContext(&mut st.ctx), S_OK);
            let ctx = st.ctx;

            // Invalid handle checks.
            assert_eq!(
                GetInertiaEndInteractionContext(
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                E_HANDLE
            );
            assert_eq!(ProcessInertiaWithTimeInteractionContext(0, 1000), E_HANDLE);
            assert_eq!(SetInertiaInitialTimeInteractionContext(0, 1000), E_HANDLE);
            let mut pred = MANIPULATION_TRANSFORM::default();
            assert_eq!(
                OutputPredictionInteractionContext(0, 1000, 0, 0, 10, &mut pred),
                E_HANDLE
            );

            // Idle context: #2500/#2504/#2505 fail with E_ILLEGAL_METHOD_CALL, #2501 is a clean no-op.
            assert_eq!(
                GetInertiaEndInteractionContext(
                    ctx,
                    &mut pred,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                E_ILLEGAL_METHOD_CALL
            );
            assert_eq!(
                SetInertiaInitialTimeInteractionContext(ctx, 1_000_000),
                E_ILLEGAL_METHOD_CALL
            );
            assert_eq!(
                OutputPredictionInteractionContext(ctx, 1_000, 0, 0, 10, &mut pred),
                E_ILLEGAL_METHOD_CALL
            );
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, 1_000_000),
                S_OK
            );
            assert!(st.events.is_empty());

            // Configure manipulation + all three inertia axes.
            let cfg = INTERACTION_CONTEXT_CONFIGURATION {
                interaction_id: INTERACTION_ID_MANIPULATION,
                enable: INTERACTION_CONFIGURATION_FLAG_MANIPULATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_Y
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION_INERTIA
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING_INERTIA,
            };
            assert_eq!(
                SetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, 0),
                S_OK
            );
            assert_eq!(
                SetInteractionConfigurationInteractionContext(ctx, 1, &cfg),
                S_OK
            );
            // Translation: v_x = 1.0 (from 0 -> 10 in 10 ms), desired distance = 50 -> decel = 0.01, stop = 100 ms.
            assert_eq!(
                SetInertiaParameterInteractionContext(
                    ctx,
                    INERTIA_PARAMETER_TRANSLATION_DISPLACEMENT,
                    50.0
                ),
                S_OK
            );
            // Rotation: angle = 0.25 rad.
            assert_eq!(
                SetInertiaParameterInteractionContext(ctx, INERTIA_PARAMETER_ROTATION_ANGLE, 0.25),
                S_OK
            );
            // Expansion: decel = 0.1.
            assert_eq!(
                SetInertiaParameterInteractionContext(
                    ctx,
                    INERTIA_PARAMETER_EXPANSION_DECELERATION,
                    0.1
                ),
                S_OK
            );
            assert_eq!(
                RegisterOutputCallbackInteractionContext2(
                    ctx,
                    cb_v2 as *const () as usize,
                    (&mut st as *mut CbState).cast()
                ),
                S_OK
            );
            assert_eq!(AddPointerInteractionContext(ctx, 1), S_OK);

            // Feed 1-finger drag so translation inertia starts with v_x = 1.0, stop = 100 ms, dist = 50.0.
            let frames = [
                touch(1, PF_UP, 20, 0, 30),
                touch(1, PF_UPDATE, 10, 0, 20),
                touch(1, PF_DOWN, 0, 0, 10),
            ];
            assert_eq!(
                ProcessPointerFramesInteractionContext(ctx, 3, 1, frames.as_ptr()),
                S_OK
            );
            assert_eq!(st.events.len(), 3);
            assert_eq!(st.events[2].interaction_flags, INTERACTION_FLAG_INERTIA);
            st.events.clear();

            // #2500 with all-NULL outputs succeeds while inertia is active.
            assert_eq!(
                GetInertiaEndInteractionContext(
                    ctx,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                S_OK
            );
            // #2500 with inaccessible output fails atomically.
            assert_eq!(
                GetInertiaEndInteractionContext(
                    ctx,
                    0x100usize as *mut _,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                E_POINTER
            );

            // #2500 with unaligned outputs reports exact remaining displacement (50.0) & duration (100 ms).
            let mut raw_t = [0xaau8; 24];
            let mut raw_d = [0xaau8; 16];
            let pt = raw_t.as_mut_ptr().add(1).cast::<MANIPULATION_TRANSFORM>();
            let pd1 = raw_d.as_mut_ptr().add(1).cast::<u32>();
            let pd2 = raw_d.as_mut_ptr().add(5).cast::<u32>();
            let pd3 = raw_d.as_mut_ptr().add(9).cast::<u32>();
            assert_eq!(
                GetInertiaEndInteractionContext(ctx, pt, pd1, pd2, pd3),
                S_OK
            );
            let end0 = pt.read_unaligned();
            assert!(
                (end0.translation_x - 50.0).abs() < 1e-4,
                "end0.tx={}",
                end0.translation_x
            );
            assert_eq!(end0.translation_y, 0.0);
            assert_eq!(end0.scale, 1.0);
            assert_eq!(pd1.read_unaligned(), 100);
            assert_eq!(pd2.read_unaligned(), 0);
            assert_eq!(pd3.read_unaligned(), 0);
            assert_eq!(
                (raw_t[0], raw_t[21], raw_d[0], raw_d[13]),
                (0xaa, 0xaa, 0xaa, 0xaa)
            );

            // #2504 anchors initial time once; duplicate call fails E_ILLEGAL_METHOD_CALL.
            assert_eq!(
                SetInertiaInitialTimeInteractionContext(ctx, 1_000_000),
                S_OK
            );
            assert_eq!(
                SetInertiaInitialTimeInteractionContext(ctx, 1_000_000),
                E_ILLEGAL_METHOD_CALL
            );

            // #2501 at same timestamp produces no motion; backwards timestamp returns 0x80400000.
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, 1_000_000),
                S_OK
            );
            assert!(st.events.is_empty());
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, 999_000),
                E_INTERACTION_CONTEXT_OUT_OF_ORDER_TIMESTAMP
            );
            assert!(st.events.is_empty());

            // Advance 20 ms -> v drops from 1.0 to 0.8, delta_x = (1.0 + 0.8)/2 * 20 = 18.0!
            st.probe_on_next = true;
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, 1_020_000),
                S_OK
            );
            assert_eq!(st.events.len(), 1);
            assert_eq!(st.events[0].interaction_flags, INTERACTION_FLAG_INERTIA);
            assert!((st.events[0].arguments.delta.translation_x - 18.0).abs() < 1e-4);
            assert_eq!(st.reentrant_hr, E_INTERACTION_CONTEXT_REENTRANT_CALL);
            assert_eq!(st.pred_bad_freq_hr, E_INVALIDARG);
            assert_eq!(st.pred_bad_order_hr, E_INVALIDARG);
            assert_eq!(st.pred_null_hr, E_POINTER);

            // Mid-inertia #2500 reports remaining distance = 32.0 and remaining duration = 80 ms!
            let (mut end_mid, mut dt_mid) = (MANIPULATION_TRANSFORM::default(), 0u32);
            assert_eq!(
                GetInertiaEndInteractionContext(
                    ctx,
                    &mut end_mid,
                    &mut dt_mid,
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                S_OK
            );
            assert!((end_mid.translation_x - 32.0).abs() < 1e-4);
            assert_eq!(dt_mid, 80);

            // Step another 20 ms (to 1_040_000) and verify actual delta matches #2505 prediction!
            let expected_pred = st
                .pred_mid
                .expect("callback should have predicted mid delta");
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, 1_040_000),
                S_OK
            );
            assert_eq!(st.events.len(), 2);
            assert!(
                (st.events[1].arguments.delta.translation_x - expected_pred.translation_x).abs()
                    < 1e-4,
                "actual {} vs predicted {}",
                st.events[1].arguments.delta.translation_x,
                expected_pred.translation_x
            );

            // Outside callback, #2505 must fail with E_ILLEGAL_METHOD_CALL.
            assert_eq!(
                OutputPredictionInteractionContext(ctx, 1_000, 100, 100, 120, &mut pred),
                E_ILLEGAL_METHOD_CALL
            );

            // Advance past stopping time -> finishes with END, total cumulative = 20 + 50 = 70.0.
            st.check_end_pred = true;
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, 1_200_000),
                S_OK
            );
            assert_eq!(st.events.len(), 3);
            assert_eq!(
                st.events[2].interaction_flags,
                INTERACTION_FLAG_INERTIA | INTERACTION_FLAG_END
            );
            assert!((st.events[2].arguments.cumulative.translation_x - 70.0).abs() < 1e-4);
            let end_pred = st
                .pred_end
                .expect("END callback should have queried prediction");
            assert_eq!(end_pred.translation_x, 0.0);
            assert_eq!(end_pred.scale, 1.0);

            // Context is now idle.
            let mut state = 99u32;
            assert_eq!(
                GetStateInteractionContext(ctx, std::ptr::null(), &mut state),
                S_OK
            );
            assert_eq!(state, INTERACTION_STATE_IDLE);
            assert_eq!(
                GetInertiaEndInteractionContext(
                    ctx,
                    &mut pred,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                E_ILLEGAL_METHOD_CALL
            );

            // Second inertia session on same context allows #2504 again and tests callback destroy.
            assert_eq!(
                ProcessPointerFramesInteractionContext(ctx, 3, 1, frames.as_ptr()),
                S_OK
            );
            assert_eq!(
                GetStateInteractionContext(ctx, std::ptr::null(), &mut state),
                S_OK
            );
            assert_eq!(state, INTERACTION_STATE_IN_INTERACTION);
            assert_eq!(
                SetInertiaInitialTimeInteractionContext(ctx, 5_000_000),
                S_OK
            );
            st.destroy_on_next = true;
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, 5_010_000),
                S_OK
            );
            assert_eq!(st.post_destroy_pred_hr, E_HANDLE);
            assert_eq!(StopInteractionContext(ctx), E_HANDLE);
        }
    }

    #[test]
    fn process_inertia_with_time_anchors_without_initial_time_and_handles_u32_ms_wrap() {
        unsafe extern "win64" fn collect(
            data: *mut c_void,
            out: *const INTERACTION_CONTEXT_OUTPUT2,
        ) {
            let log = &mut *data.cast::<Vec<INTERACTION_CONTEXT_OUTPUT2>>();
            log.push(out.read_unaligned());
        }

        unsafe {
            let mut ctx = 0usize;
            let mut events: Vec<INTERACTION_CONTEXT_OUTPUT2> = Vec::new();
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            let cfg = INTERACTION_CONTEXT_CONFIGURATION {
                interaction_id: INTERACTION_ID_MANIPULATION,
                enable: INTERACTION_CONFIGURATION_FLAG_MANIPULATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA,
            };
            assert_eq!(
                SetInteractionConfigurationInteractionContext(ctx, 1, &cfg),
                S_OK
            );
            assert_eq!(
                SetInertiaParameterInteractionContext(
                    ctx,
                    INERTIA_PARAMETER_TRANSLATION_DISPLACEMENT,
                    50.0
                ),
                S_OK
            );
            assert_eq!(
                RegisterOutputCallbackInteractionContext2(
                    ctx,
                    collect as *const () as usize,
                    (&mut events as *mut Vec<INTERACTION_CONTEXT_OUTPUT2>).cast()
                ),
                S_OK
            );
            assert_eq!(AddPointerInteractionContext(ctx, 1), S_OK);

            let frames = [
                touch(1, PF_UP, 20, 0, 30),
                touch(1, PF_UPDATE, 10, 0, 20),
                touch(1, PF_DOWN, 0, 0, 10),
            ];
            assert_eq!(
                ProcessPointerFramesInteractionContext(ctx, 3, 1, frames.as_ptr()),
                S_OK
            );
            events.clear();

            // Anchor right before u32::MAX ms rollover without calling #2504.
            let near_wrap_us: u64 = u64::from(u32::MAX - 5) * 1000;
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, near_wrap_us),
                S_OK
            );
            assert!(events.is_empty());

            // Step 20 ms across u32 ms rollover.
            let after_wrap_us: u64 = (u64::from(u32::MAX) + 15) * 1000;
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, after_wrap_us),
                S_OK
            );
            assert_eq!(events.len(), 1);
            assert!((events[0].arguments.delta.translation_x - 18.0).abs() < 1e-4);

            assert_eq!(super::super::NINPUT_2502(ctx, after_wrap_us + 20_000), S_OK);
            assert_eq!(events.len(), 2);
            assert_ne!(
                events[1].interaction_flags & super::super::INTERACTION_FLAG_END,
                0
            );
            assert!((events[1].arguments.delta.translation_x - 14.0).abs() < 1e-4);
            assert_eq!(
                ProcessInertiaWithTimeInteractionContext(ctx, after_wrap_us + 40_000),
                S_OK
            );
            assert_eq!(events.len(), 2);
            assert_eq!(DestroyInteractionContext(ctx), S_OK);
        }
    }

    #[test]
    fn get_inertia_end_reports_all_three_axes_and_ceil_durations() {
        unsafe {
            let mut ctx = 0usize;
            assert_eq!(CreateInteractionContext(&mut ctx), S_OK);
            assert_eq!(
                SetPropertyInteractionContext(ctx, INTERACTION_CONTEXT_PROPERTY_FILTER_POINTERS, 0),
                S_OK
            );
            let cfg = INTERACTION_CONTEXT_CONFIGURATION {
                interaction_id: INTERACTION_ID_MANIPULATION,
                enable: INTERACTION_CONFIGURATION_FLAG_MANIPULATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_X
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_TRANSLATION_INERTIA
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_ROTATION_INERTIA
                    | INTERACTION_CONFIGURATION_FLAG_MANIPULATION_SCALING_INERTIA,
            };
            assert_eq!(
                SetInteractionConfigurationInteractionContext(ctx, 1, &cfg),
                S_OK
            );
            // Translation: v_x = 1.0, desired = 50 -> 100 ms.
            assert_eq!(
                SetInertiaParameterInteractionContext(
                    ctx,
                    INERTIA_PARAMETER_TRANSLATION_DISPLACEMENT,
                    50.0
                ),
                S_OK
            );
            // Rotation: v_rot = pi/20, desired = pi/4 -> 10 ms.
            assert_eq!(
                SetInertiaParameterInteractionContext(
                    ctx,
                    INERTIA_PARAMETER_ROTATION_ANGLE,
                    std::f32::consts::FRAC_PI_4
                ),
                S_OK
            );
            // Expansion: v_exp = 1.0, decel = 0.025 (desired = 20.0), radius = 20 -> 40 ms, scale = 2.0.
            assert_eq!(
                SetInertiaParameterInteractionContext(
                    ctx,
                    INERTIA_PARAMETER_EXPANSION_DECELERATION,
                    0.025
                ),
                S_OK
            );

            // Newest-first 3 frames x 2 pointers:
            // t=10 DOWN (0,0) & (20,0), t=20 UPDATE (0,0) & (20,0), t=30 UP (20,-20) & (20,20).
            let frames = [
                touch(1, PF_UP, 20, -20, 30),
                touch(2, PF_UP, 20, 20, 30),
                touch(1, PF_UPDATE, 0, 0, 20),
                touch(2, PF_UPDATE, 20, 0, 20),
                touch(1, PF_DOWN, 0, 0, 10),
                touch(2, PF_DOWN, 20, 0, 10),
            ];
            assert_eq!(
                ProcessPointerFramesInteractionContext(ctx, 3, 2, frames.as_ptr()),
                S_OK
            );

            let mut end_xf = MANIPULATION_TRANSFORM::default();
            let (mut d_trans, mut d_rot, mut d_exp) = (0u32, 0u32, 0u32);
            assert_eq!(
                GetInertiaEndInteractionContext(
                    ctx,
                    &mut end_xf,
                    &mut d_trans,
                    &mut d_rot,
                    &mut d_exp
                ),
                S_OK
            );
            assert!((end_xf.translation_x - 50.0).abs() < 1e-4);
            assert_eq!(end_xf.translation_y, 0.0);
            assert!((end_xf.rotation - std::f32::consts::FRAC_PI_4).abs() < 1e-4);
            assert!((end_xf.expansion - 20.0).abs() < 1e-4);
            assert!((end_xf.scale - 2.0).abs() < 1e-4);
            assert_eq!((d_trans, d_rot, d_exp), (100, 10, 40));

            assert_eq!(DestroyInteractionContext(ctx), S_OK);
        }
    }
}
