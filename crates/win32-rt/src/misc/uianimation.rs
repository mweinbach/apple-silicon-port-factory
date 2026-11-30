//! uianimation.dll: Windows Animation Manager COM runtime (`IUIAnimationManager`,
//! `IUIAnimationTimer`, `IUIAnimationTimerUpdateHandler`, `IUIAnimationVariable`,
//! `IUIAnimationTransition`, `IUIAnimationStoryboard`,
//! `IUIAnimationTransitionLibrary`, `IUIAnimationTransitionFactory`).
//!
//! Ported from Wine 11.23 dlls/uianimation/ (LGPL-2.1-or-later).

use crate::com::{
    self, com_add_ref, com_release, guid, qi_helper, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub(crate) const CLSID_UIANIMATION_TIMER: Guid = guid("bfcd4a0c-06b6-4384-b768-0daa792c380e");
pub(crate) const CLSID_UIANIMATION_MANAGER: Guid = guid("4c1fc63a-695c-47e8-a339-1a194be3d0b8");
pub(crate) const CLSID_UIANIMATION_TRANSITION_FACTORY: Guid =
    guid("8a9b1cdd-fcd7-419c-8b44-42fd17db1887");
pub(crate) const CLSID_UIANIMATION_TRANSITION_LIBRARY: Guid =
    guid("1d6322ad-aa85-4ef5-a828-86d71067d145");

pub(crate) const IID_IUIANIMATION_MANAGER: Guid = guid("9169896c-ac8d-4e7d-94e5-67fa4dc2f2e8");
pub(crate) const IID_IUIANIMATION_TIMER: Guid = guid("6b0efad1-a053-41d6-9085-33a689144665");
pub(crate) const IID_IUIANIMATION_TIMER_UPDATE_HANDLER: Guid =
    guid("195509b7-5d5e-4e3e-b278-ee3759b367ad");
pub(crate) const IID_IUIANIMATION_VARIABLE: Guid = guid("8ceeb155-2849-4ce5-9448-91ff70e1e4d9");
pub(crate) const IID_IUIANIMATION_TRANSITION: Guid = guid("dc6ce252-f731-41cf-b610-614b6ca049ad");
pub(crate) const IID_IUIANIMATION_STORYBOARD: Guid = guid("a8ff128f-9bf9-4af1-9e67-e5e410defb84");
pub(crate) const IID_IUIANIMATION_TRANSITION_LIBRARY: Guid =
    guid("ca5a14b1-d24f-48b8-8fe4-c78169ba954e");
pub(crate) const IID_IUIANIMATION_TRANSITION_FACTORY: Guid =
    guid("fcd91e03-3e3b-45ad-bbb1-6dfc8153743d");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const UI_E_OBJECT_SEALED: HRESULT = 0x802A_0101u32 as i32;

// Enum values from uianimation.idl
const UI_ANIMATION_MANAGER_IDLE: u32 = 0;
const UI_ANIMATION_MANAGER_BUSY: u32 = 1;

const UI_ANIMATION_ROUNDING_NEAREST: u32 = 0;
const UI_ANIMATION_ROUNDING_FLOOR: u32 = 1;
const UI_ANIMATION_ROUNDING_CEILING: u32 = 2;

const UI_ANIMATION_SCHEDULING_ALREADY_SCHEDULED: u32 = 2;
const UI_ANIMATION_SCHEDULING_SUCCEEDED: u32 = 3;

const UI_ANIMATION_STORYBOARD_BUILDING: u32 = 0;
const UI_ANIMATION_STORYBOARD_SCHEDULED: u32 = 1;
const UI_ANIMATION_STORYBOARD_CANCELLED: u32 = 2;
const UI_ANIMATION_STORYBOARD_PLAYING: u32 = 3;
const UI_ANIMATION_STORYBOARD_FINISHED: u32 = 5;

const UI_ANIMATION_UPDATE_NO_CHANGE: u32 = 0;
const UI_ANIMATION_UPDATE_VARIABLES_CHANGED: u32 = 1;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT_KEYFRAME: AtomicUsize = AtomicUsize::new(1);

// ---------------------------------------------------------------------------
// Transition Model & IUIAnimationTransition (7 vtable slots)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum TransitionKind {
    Instantaneous { final_value: f64 },
    Constant { duration: f64 },
    Discrete { delay: f64, final_value: f64, hold: f64 },
    Linear { duration: f64, final_value: f64 },
    LinearSpeed { speed: f64, final_value: f64 },
    AccelerateDecelerate { duration: f64, final_value: f64 },
    SinusoidalRange { duration: f64, min: f64, max: f64, period: f64 },
    Cubic { duration: f64, final_value: f64 },
    SmoothStop { max_duration: f64, final_value: f64 },
    Custom { duration: f64 },
}

#[derive(Clone)]
struct TransitionInner {
    kind: TransitionKind,
    initial_value: f64,
    initial_velocity: f64,
    has_initial: bool,
}

impl TransitionInner {
    fn duration(&self) -> f64 {
        match self.kind {
            TransitionKind::Instantaneous { .. } => 0.0,
            TransitionKind::Constant { duration } => duration.max(0.0),
            TransitionKind::Discrete { delay, hold, .. } => (delay + hold).max(0.0),
            TransitionKind::Linear { duration, .. } => duration.max(0.0),
            TransitionKind::LinearSpeed { speed, final_value } => {
                if speed.abs() > f64::EPSILON && self.has_initial {
                    (final_value - self.initial_value).abs() / speed.abs()
                } else {
                    0.0
                }
            }
            TransitionKind::AccelerateDecelerate { duration, .. } => duration.max(0.0),
            TransitionKind::SinusoidalRange { duration, .. } => duration.max(0.0),
            TransitionKind::Cubic { duration, .. } => duration.max(0.0),
            TransitionKind::SmoothStop { max_duration, .. } => max_duration.max(0.0),
            TransitionKind::Custom { duration } => duration.max(0.0),
        }
    }

    fn final_value(&self, start: f64) -> f64 {
        match self.kind {
            TransitionKind::Instantaneous { final_value }
            | TransitionKind::Discrete { final_value, .. }
            | TransitionKind::Linear { final_value, .. }
            | TransitionKind::LinearSpeed { final_value, .. }
            | TransitionKind::AccelerateDecelerate { final_value, .. }
            | TransitionKind::Cubic { final_value, .. }
            | TransitionKind::SmoothStop { final_value, .. } => final_value,
            TransitionKind::Constant { .. } | TransitionKind::Custom { .. } => start,
            TransitionKind::SinusoidalRange { min, max, .. } => 0.5 * (min + max),
        }
    }

    fn sample(&self, start: f64, elapsed: f64) -> f64 {
        let dur = self.duration();
        if elapsed <= 0.0 {
            return match self.kind {
                TransitionKind::Instantaneous { final_value } => final_value,
                _ => start,
            };
        }
        if dur <= 0.0 || elapsed >= dur {
            return self.final_value(start);
        }
        let t = (elapsed / dur).clamp(0.0, 1.0);
        match self.kind {
            TransitionKind::Instantaneous { final_value } => final_value,
            TransitionKind::Constant { .. } | TransitionKind::Custom { .. } => start,
            TransitionKind::Discrete { delay, final_value, .. } => {
                if elapsed >= delay { final_value } else { start }
            }
            TransitionKind::Linear { final_value, .. }
            | TransitionKind::LinearSpeed { final_value, .. } => start + (final_value - start) * t,
            TransitionKind::AccelerateDecelerate { final_value, .. }
            | TransitionKind::Cubic { final_value, .. }
            | TransitionKind::SmoothStop { final_value, .. } => {
                // Smoothstep 3t^2 - 2t^3
                let s = t * t * (3.0 - 2.0 * t);
                start + (final_value - start) * s
            }
            TransitionKind::SinusoidalRange { min, max, period, .. } => {
                let mid = 0.5 * (min + max);
                let amp = 0.5 * (max - min);
                let phase = if period > f64::EPSILON {
                    2.0 * std::f64::consts::PI * elapsed / period
                } else {
                    0.0
                };
                mid + amp * phase.sin()
            }
        }
    }
}

struct TransitionObj {
    state: Arc<Mutex<TransitionInner>>,
}

fn transition_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            tr_qi as *const () as usize,
            com_add_ref::<TransitionObj> as *const () as usize,
            tr_release as *const () as usize,
            crate::bridge_entry!(tr_set_initial_value) as usize,
            crate::bridge_entry!(tr_set_initial_velocity) as usize,
            tr_is_duration_known as *const () as usize,
            tr_get_duration as *const () as usize,
        ]
    })
}

fn new_transition(kind: TransitionKind) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(
        transition_vtbl(),
        TransitionObj {
            state: Arc::new(Mutex::new(TransitionInner {
                kind,
                initial_value: 0.0,
                initial_velocity: 0.0,
                has_initial: false,
            })),
        },
    ) as *mut c_void
}

unsafe extern "win64" fn tr_qi(
    this: *mut ComObj<TransitionObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUIANIMATION_TRANSITION])
}

unsafe extern "win64" fn tr_release(this: *mut ComObj<TransitionObj>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn tr_set_initial_value(
    this: *mut ComObj<TransitionObj>,
    value: f64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.initial_value = value;
    st.has_initial = true;
    S_OK
}
crate::win64_bridge!(fn tr_set_initial_value(*mut ComObj<TransitionObj>, f64) -> HRESULT);

unsafe extern "win64" fn tr_set_initial_velocity(
    this: *mut ComObj<TransitionObj>,
    velocity: f64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .initial_velocity = velocity;
    S_OK
}
crate::win64_bridge!(fn tr_set_initial_velocity(*mut ComObj<TransitionObj>, f64) -> HRESULT);

unsafe extern "win64" fn tr_is_duration_known(this: *mut ComObj<TransitionObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    match st.kind {
        TransitionKind::LinearSpeed { .. } if !st.has_initial => S_FALSE,
        _ => S_OK,
    }
}

unsafe extern "win64" fn tr_get_duration(
    this: *mut ComObj<TransitionObj>,
    duration: *mut f64,
) -> HRESULT {
    if this.is_null() || duration.is_null() {
        return E_POINTER;
    }
    let d = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .duration();
    std::ptr::write_unaligned(duration, d);
    S_OK
}

// ---------------------------------------------------------------------------
// IUIAnimationVariable (17 vtable slots)
// ---------------------------------------------------------------------------

struct ActiveAnim {
    start_time: f64,
    start_value: f64,
    transition: TransitionInner,
}

struct VariableState {
    value: f64,
    previous_value: f64,
    final_value: f64,
    lower_bound: f64,
    upper_bound: f64,
    rounding_mode: u32,
    tag_obj: usize,
    tag_id: u32,
    change_handler: usize,
    int_change_handler: usize,
    active: Option<ActiveAnim>,
}

impl VariableState {
    fn clamp(&self, mut v: f64) -> f64 {
        if v.is_nan() {
            return v;
        }
        if !self.lower_bound.is_nan() && v < self.lower_bound {
            v = self.lower_bound;
        }
        if !self.upper_bound.is_nan() && v > self.upper_bound {
            v = self.upper_bound;
        }
        v
    }

    fn round_i32(&self, v: f64) -> i32 {
        let r = match self.rounding_mode {
            UI_ANIMATION_ROUNDING_FLOOR => v.floor(),
            UI_ANIMATION_ROUNDING_CEILING => v.ceil(),
            _ => v.round(),
        };
        r.clamp(i32::MIN as f64, i32::MAX as f64) as i32
    }

    fn advance(&mut self, now: f64) -> bool {
        let Some(ref anim) = self.active else {
            return false;
        };
        let elapsed = (now - anim.start_time).max(0.0);
        let dur = anim.transition.duration();
        let next = self.clamp(anim.transition.sample(anim.start_value, elapsed));
        let changed = (next - self.value).abs() > f64::EPSILON;
        self.previous_value = self.value;
        self.value = next;
        if elapsed >= dur {
            self.active = None;
        }
        changed
    }
}

struct VariableObj {
    state: Arc<Mutex<VariableState>>,
}

fn variable_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            var_qi as *const () as usize,
            com_add_ref::<VariableObj> as *const () as usize,
            var_release as *const () as usize,
            var_get_value as *const () as usize,
            var_get_final_value as *const () as usize,
            var_get_previous_value as *const () as usize,
            var_get_integer_value as *const () as usize,
            var_get_final_integer_value as *const () as usize,
            var_get_previous_integer_value as *const () as usize,
            var_get_current_storyboard as *const () as usize,
            crate::bridge_entry!(var_set_lower_bound) as usize,
            crate::bridge_entry!(var_set_upper_bound) as usize,
            var_set_rounding_mode as *const () as usize,
            var_set_tag as *const () as usize,
            var_get_tag as *const () as usize,
            var_set_change_handler as *const () as usize,
            var_set_int_change_handler as *const () as usize,
        ]
    })
}

fn new_variable(initial: f64) -> (*mut ComObj<VariableObj>, Arc<Mutex<VariableState>>) {
    let state = Arc::new(Mutex::new(VariableState {
        value: initial,
        previous_value: initial,
        final_value: initial,
        lower_bound: f64::NEG_INFINITY,
        upper_bound: f64::INFINITY,
        rounding_mode: UI_ANIMATION_ROUNDING_NEAREST,
        tag_obj: 0,
        tag_id: 0,
        change_handler: 0,
        int_change_handler: 0,
        active: None,
    }));
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(variable_vtbl(), VariableObj { state: state.clone() });
    (obj, state)
}

unsafe extern "win64" fn var_qi(
    this: *mut ComObj<VariableObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUIANIMATION_VARIABLE])
}

unsafe extern "win64" fn var_release(this: *mut ComObj<VariableObj>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        let (tag, h1, h2) = {
            let mut st = boxed.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut st.tag_obj, 0),
                std::mem::replace(&mut st.change_handler, 0),
                std::mem::replace(&mut st.int_change_handler, 0),
            )
        };
        if tag != 0 {
            com::com_call_release(tag as *mut c_void);
        }
        if h1 != 0 {
            com::com_call_release(h1 as *mut c_void);
        }
        if h2 != 0 {
            com::com_call_release(h2 as *mut c_void);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn var_get_value(this: *mut ComObj<VariableObj>, value: *mut f64) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_POINTER;
    }
    let v = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner()).value;
    std::ptr::write_unaligned(value, v);
    S_OK
}

unsafe extern "win64" fn var_get_final_value(
    this: *mut ComObj<VariableObj>,
    value: *mut f64,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_POINTER;
    }
    let v = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .final_value;
    std::ptr::write_unaligned(value, v);
    S_OK
}

unsafe extern "win64" fn var_get_previous_value(
    this: *mut ComObj<VariableObj>,
    value: *mut f64,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_POINTER;
    }
    let v = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .previous_value;
    std::ptr::write_unaligned(value, v);
    S_OK
}

unsafe extern "win64" fn var_get_integer_value(
    this: *mut ComObj<VariableObj>,
    value: *mut i32,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.round_i32(st.value));
    S_OK
}

unsafe extern "win64" fn var_get_final_integer_value(
    this: *mut ComObj<VariableObj>,
    value: *mut i32,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.round_i32(st.final_value));
    S_OK
}

unsafe extern "win64" fn var_get_previous_integer_value(
    this: *mut ComObj<VariableObj>,
    value: *mut i32,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_POINTER;
    }
    let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.round_i32(st.previous_value));
    S_OK
}

unsafe extern "win64" fn var_get_current_storyboard(
    _this: *mut ComObj<VariableObj>,
    storyboard: *mut *mut c_void,
) -> HRESULT {
    if storyboard.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(storyboard, std::ptr::null_mut());
    S_OK
}

unsafe extern "win64" fn var_set_lower_bound(
    this: *mut ComObj<VariableObj>,
    bound: f64,
) -> HRESULT {
    if this.is_null() || bound.is_nan() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.lower_bound = bound;
    st.value = st.clamp(st.value);
    st.final_value = st.clamp(st.final_value);
    S_OK
}
crate::win64_bridge!(fn var_set_lower_bound(*mut ComObj<VariableObj>, f64) -> HRESULT);

unsafe extern "win64" fn var_set_upper_bound(
    this: *mut ComObj<VariableObj>,
    bound: f64,
) -> HRESULT {
    if this.is_null() || bound.is_nan() {
        return E_INVALIDARG;
    }
    let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.upper_bound = bound;
    st.value = st.clamp(st.value);
    st.final_value = st.clamp(st.final_value);
    S_OK
}
crate::win64_bridge!(fn var_set_upper_bound(*mut ComObj<VariableObj>, f64) -> HRESULT);

unsafe extern "win64" fn var_set_rounding_mode(
    this: *mut ComObj<VariableObj>,
    mode: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .rounding_mode = mode;
    S_OK
}

unsafe extern "win64" fn var_set_tag(
    this: *mut ComObj<VariableObj>,
    object: *mut c_void,
    id: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !object.is_null() {
        com::com_call_add_ref(object);
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.tag_id = id;
        std::mem::replace(&mut st.tag_obj, object as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn var_get_tag(
    this: *mut ComObj<VariableObj>,
    object: *mut *mut c_void,
    id: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (obj, tid) = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.tag_obj, st.tag_id)
    };
    if !object.is_null() {
        if obj != 0 {
            com::com_call_add_ref(obj as *mut c_void);
        }
        std::ptr::write_unaligned(object, obj as *mut c_void);
    }
    if !id.is_null() {
        std::ptr::write_unaligned(id, tid);
    }
    S_OK
}

unsafe extern "win64" fn var_set_change_handler(
    this: *mut ComObj<VariableObj>,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com::com_call_add_ref(handler);
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.change_handler, handler as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn var_set_int_change_handler(
    this: *mut ComObj<VariableObj>,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com::com_call_add_ref(handler);
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.int_change_handler, handler as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IUIAnimationStoryboard (20 vtable slots)
// ---------------------------------------------------------------------------

struct StoryboardEntry {
    var_state: Arc<Mutex<VariableState>>,
    transition: TransitionInner,
}

struct StoryboardState {
    status: u32,
    start_time: f64,
    elapsed: f64,
    longest_delay: f64,
    tag_obj: usize,
    tag_id: u32,
    handler: usize,
    entries: Vec<StoryboardEntry>,
}

struct StoryboardObj {
    state: Arc<Mutex<StoryboardState>>,
}

fn storyboard_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            sb_qi as *const () as usize,
            com_add_ref::<StoryboardObj> as *const () as usize,
            sb_release as *const () as usize,
            sb_add_transition as *const () as usize,
            crate::bridge_entry!(sb_add_keyframe_at_offset) as usize,
            sb_add_keyframe_after_transition as *const () as usize,
            sb_add_transition_at_keyframe as *const () as usize,
            sb_add_transition_between_keyframes as *const () as usize,
            sb_repeat_between_keyframes as *const () as usize,
            sb_hold_variable as *const () as usize,
            crate::bridge_entry!(sb_set_longest_acceptable_delay) as usize,
            crate::bridge_entry!(sb_schedule) as usize,
            sb_conclude as *const () as usize,
            crate::bridge_entry!(sb_finish) as usize,
            sb_abandon as *const () as usize,
            sb_set_tag as *const () as usize,
            sb_get_tag as *const () as usize,
            sb_get_status as *const () as usize,
            sb_get_elapsed_time as *const () as usize,
            sb_set_event_handler as *const () as usize,
        ]
    })
}

fn new_storyboard() -> (*mut ComObj<StoryboardObj>, Arc<Mutex<StoryboardState>>) {
    let state = Arc::new(Mutex::new(StoryboardState {
        status: UI_ANIMATION_STORYBOARD_BUILDING,
        start_time: 0.0,
        elapsed: 0.0,
        longest_delay: 0.0,
        tag_obj: 0,
        tag_id: 0,
        handler: 0,
        entries: Vec::new(),
    }));
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(storyboard_vtbl(), StoryboardObj { state: state.clone() });
    (obj, state)
}

unsafe extern "win64" fn sb_qi(
    this: *mut ComObj<StoryboardObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUIANIMATION_STORYBOARD])
}

unsafe extern "win64" fn sb_release(this: *mut ComObj<StoryboardObj>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        let (tag, h) = {
            let mut st = boxed.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut st.tag_obj, 0),
                std::mem::replace(&mut st.handler, 0),
            )
        };
        if tag != 0 {
            com::com_call_release(tag as *mut c_void);
        }
        if h != 0 {
            com::com_call_release(h as *mut c_void);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn sb_add_transition(
    this: *mut ComObj<StoryboardObj>,
    variable: *mut c_void,
    transition: *mut c_void,
) -> HRESULT {
    if this.is_null() || variable.is_null() || transition.is_null() {
        return E_POINTER;
    }
    let mut sb = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if sb.status != UI_ANIMATION_STORYBOARD_BUILDING {
        return UI_E_OBJECT_SEALED;
    }
    let Some(var_obj) = ComObj::<VariableObj>::from_iface(variable, variable_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(tr_obj) = ComObj::<TransitionObj>::from_iface(transition, transition_vtbl()) else {
        return E_INVALIDARG;
    };
    let tr_snap = tr_obj.inner.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    sb.entries.push(StoryboardEntry {
        var_state: var_obj.inner.state.clone(),
        transition: tr_snap,
    });
    S_OK
}

unsafe extern "win64" fn sb_add_keyframe_at_offset(
    _this: *mut ComObj<StoryboardObj>,
    _existing: usize,
    _offset: f64,
    keyframe: *mut usize,
) -> HRESULT {
    if keyframe.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(keyframe, NEXT_KEYFRAME.fetch_add(1, Ordering::Relaxed));
    S_OK
}
crate::win64_bridge!(fn sb_add_keyframe_at_offset(*mut ComObj<StoryboardObj>, usize, f64, *mut usize) -> HRESULT);

unsafe extern "win64" fn sb_add_keyframe_after_transition(
    _this: *mut ComObj<StoryboardObj>,
    _transition: *mut c_void,
    keyframe: *mut usize,
) -> HRESULT {
    if keyframe.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(keyframe, NEXT_KEYFRAME.fetch_add(1, Ordering::Relaxed));
    S_OK
}

unsafe extern "win64" fn sb_add_transition_at_keyframe(
    this: *mut ComObj<StoryboardObj>,
    variable: *mut c_void,
    transition: *mut c_void,
    _start_key: usize,
) -> HRESULT {
    sb_add_transition(this, variable, transition)
}

unsafe extern "win64" fn sb_add_transition_between_keyframes(
    this: *mut ComObj<StoryboardObj>,
    variable: *mut c_void,
    transition: *mut c_void,
    _start_key: usize,
    _end_key: usize,
) -> HRESULT {
    sb_add_transition(this, variable, transition)
}

unsafe extern "win64" fn sb_repeat_between_keyframes(
    _this: *mut ComObj<StoryboardObj>,
    _start_key: usize,
    _end_key: usize,
    _count: i32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn sb_hold_variable(
    _this: *mut ComObj<StoryboardObj>,
    _variable: *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn sb_set_longest_acceptable_delay(
    this: *mut ComObj<StoryboardObj>,
    delay: f64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .longest_delay = delay;
    S_OK
}
crate::win64_bridge!(fn sb_set_longest_acceptable_delay(*mut ComObj<StoryboardObj>, f64) -> HRESULT);

unsafe extern "win64" fn sb_schedule(
    this: *mut ComObj<StoryboardObj>,
    now: f64,
    result: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let entries = {
        let mut sb = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if sb.status != UI_ANIMATION_STORYBOARD_BUILDING {
            if !result.is_null() {
                std::ptr::write_unaligned(result, UI_ANIMATION_SCHEDULING_ALREADY_SCHEDULED);
            }
            return S_OK;
        }
        sb.status = UI_ANIMATION_STORYBOARD_PLAYING;
        sb.start_time = now;
        sb.elapsed = 0.0;
        sb.entries
            .iter()
            .map(|e| (e.var_state.clone(), e.transition.clone()))
            .collect::<Vec<_>>()
    };
    for (var_arc, mut tr) in entries {
        let mut v = var_arc.lock().unwrap_or_else(|e| e.into_inner());
        let start_val = v.value;
        tr.initial_value = start_val;
        tr.has_initial = true;
        v.final_value = v.clamp(tr.final_value(start_val));
        v.active = Some(ActiveAnim {
            start_time: now,
            start_value: start_val,
            transition: tr,
        });
    }
    if !result.is_null() {
        std::ptr::write_unaligned(result, UI_ANIMATION_SCHEDULING_SUCCEEDED);
    }
    S_OK
}
crate::win64_bridge!(fn sb_schedule(*mut ComObj<StoryboardObj>, f64, *mut u32) -> HRESULT);

unsafe extern "win64" fn sb_conclude(this: *mut ComObj<StoryboardObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status = UI_ANIMATION_STORYBOARD_FINISHED;
    S_OK
}

unsafe extern "win64" fn sb_finish(this: *mut ComObj<StoryboardObj>, _deadline: f64) -> HRESULT {
    sb_conclude(this)
}
crate::win64_bridge!(fn sb_finish(*mut ComObj<StoryboardObj>, f64) -> HRESULT);

unsafe extern "win64" fn sb_abandon(this: *mut ComObj<StoryboardObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status = UI_ANIMATION_STORYBOARD_CANCELLED;
    S_OK
}

unsafe extern "win64" fn sb_set_tag(
    this: *mut ComObj<StoryboardObj>,
    object: *mut c_void,
    id: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !object.is_null() {
        com::com_call_add_ref(object);
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.tag_id = id;
        std::mem::replace(&mut st.tag_obj, object as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn sb_get_tag(
    this: *mut ComObj<StoryboardObj>,
    object: *mut *mut c_void,
    id: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (obj, tid) = {
        let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.tag_obj, st.tag_id)
    };
    if !object.is_null() {
        if obj != 0 {
            com::com_call_add_ref(obj as *mut c_void);
        }
        std::ptr::write_unaligned(object, obj as *mut c_void);
    }
    if !id.is_null() {
        std::ptr::write_unaligned(id, tid);
    }
    S_OK
}

unsafe extern "win64" fn sb_get_status(
    this: *mut ComObj<StoryboardObj>,
    status: *mut u32,
) -> HRESULT {
    if this.is_null() || status.is_null() {
        return E_POINTER;
    }
    let s = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status;
    std::ptr::write_unaligned(status, s);
    S_OK
}

unsafe extern "win64" fn sb_get_elapsed_time(
    this: *mut ComObj<StoryboardObj>,
    elapsed: *mut f64,
) -> HRESULT {
    if this.is_null() || elapsed.is_null() {
        return E_POINTER;
    }
    let e = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .elapsed;
    std::ptr::write_unaligned(elapsed, e);
    S_OK
}

unsafe extern "win64" fn sb_set_event_handler(
    this: *mut ComObj<StoryboardObj>,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com::com_call_add_ref(handler);
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.handler, handler as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IUIAnimationManager (22 slots) + IUIAnimationTimerUpdateHandler (6 slots)
// ---------------------------------------------------------------------------

struct ManagerState {
    mode: u32,
    paused: bool,
    default_delay: f64,
    variables: Vec<Arc<Mutex<VariableState>>>,
    storyboards: Vec<Arc<Mutex<StoryboardState>>>,
    event_handler: usize,
    timer_client_handler: usize,
}

#[repr(C)]
struct ManagerObj {
    vtbl_mgr: *const usize,
    vtbl_upd: *const usize,
    refs: AtomicU32,
    state: Mutex<ManagerState>,
}

fn manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            mgr_qi as *const () as usize,
            mgr_add_ref as *const () as usize,
            mgr_release as *const () as usize,
            crate::bridge_entry!(mgr_create_animation_variable) as usize,
            crate::bridge_entry!(mgr_schedule_transition) as usize,
            mgr_create_storyboard as *const () as usize,
            crate::bridge_entry!(mgr_finish_all_storyboards) as usize,
            mgr_abandon_all_storyboards as *const () as usize,
            crate::bridge_entry!(mgr_update) as usize,
            mgr_get_variable_from_tag as *const () as usize,
            mgr_get_storyboard_from_tag as *const () as usize,
            mgr_get_status as *const () as usize,
            mgr_set_animation_mode as *const () as usize,
            mgr_pause as *const () as usize,
            mgr_resume as *const () as usize,
            mgr_set_event_handler as *const () as usize,
            mgr_set_priority_cmp as *const () as usize,
            mgr_set_priority_cmp as *const () as usize,
            mgr_set_priority_cmp as *const () as usize,
            mgr_set_priority_cmp as *const () as usize,
            crate::bridge_entry!(mgr_set_default_delay) as usize,
            mgr_shutdown as *const () as usize,
        ]
    })
}

fn timer_update_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            upd_qi as *const () as usize,
            upd_add_ref as *const () as usize,
            upd_release as *const () as usize,
            crate::bridge_entry!(upd_on_update) as usize,
            upd_set_client_handler as *const () as usize,
            upd_clear_client_handler as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn mgr_from_upd(iface: *mut c_void) -> *mut ManagerObj {
    (iface as *mut u8).sub(std::mem::size_of::<*const usize>()) as *mut ManagerObj
}

unsafe fn mgr_qi_base(base: *mut ManagerObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if base.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = Guid::read(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IUIANIMATION_MANAGER {
        (*base).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IUIANIMATION_TIMER_UPDATE_HANDLER {
        (*base).refs.fetch_add(1, Ordering::AcqRel);
        let p = &raw mut (*base).vtbl_upd as *mut c_void;
        std::ptr::write_unaligned(ppv, p);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe fn mgr_release_base(base: *mut ManagerObj) -> u32 {
    if base.is_null() {
        return 0;
    }
    let prev = (*base).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(base);
        let (h1, h2) = {
            let mut st = boxed.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut st.event_handler, 0),
                std::mem::replace(&mut st.timer_client_handler, 0),
            )
        };
        if h1 != 0 {
            com::com_call_release(h1 as *mut c_void);
        }
        if h2 != 0 {
            com::com_call_release(h2 as *mut c_void);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn mgr_qi(
    this: *mut ManagerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    mgr_qi_base(this, riid, ppv)
}

unsafe extern "win64" fn mgr_add_ref(this: *mut ManagerObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "win64" fn mgr_release(this: *mut ManagerObj) -> u32 {
    mgr_release_base(this)
}

unsafe extern "win64" fn upd_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { mgr_qi_base(mgr_from_upd(this), riid, ppv) }
}

unsafe extern "win64" fn upd_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { (*mgr_from_upd(this)).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}

unsafe extern "win64" fn upd_release(this: *mut c_void) -> u32 {
    if this.is_null() { 0 } else { mgr_release_base(mgr_from_upd(this)) }
}

unsafe extern "win64" fn mgr_create_animation_variable(
    this: *mut ManagerObj,
    initial_value: f64,
    variable: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || variable.is_null() {
        return E_POINTER;
    }
    let (obj, arc) = new_variable(initial_value);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .variables
        .push(arc);
    std::ptr::write_unaligned(variable, obj as *mut c_void);
    S_OK
}
crate::win64_bridge!(fn mgr_create_animation_variable(*mut ManagerObj, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn mgr_schedule_transition(
    _this: *mut ManagerObj,
    variable: *mut c_void,
    transition: *mut c_void,
    timenow: f64,
) -> HRESULT {
    if variable.is_null() || transition.is_null() {
        return E_POINTER;
    }
    let Some(var_obj) = ComObj::<VariableObj>::from_iface(variable, variable_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(tr_obj) = ComObj::<TransitionObj>::from_iface(transition, transition_vtbl()) else {
        return E_INVALIDARG;
    };
    let mut tr = tr_obj.inner.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut v = var_obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let start_val = v.value;
    tr.initial_value = start_val;
    tr.has_initial = true;
    v.final_value = v.clamp(tr.final_value(start_val));
    v.active = Some(ActiveAnim {
        start_time: timenow,
        start_value: start_val,
        transition: tr,
    });
    S_OK
}
crate::win64_bridge!(fn mgr_schedule_transition(*mut ManagerObj, *mut c_void, *mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn mgr_create_storyboard(
    this: *mut ManagerObj,
    storyboard: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || storyboard.is_null() {
        return E_POINTER;
    }
    let (obj, arc) = new_storyboard();
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .storyboards
        .push(arc);
    std::ptr::write_unaligned(storyboard, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mgr_finish_all_storyboards(
    this: *mut ManagerObj,
    _deadline: f64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (vars, sbs) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.variables.clone(), st.storyboards.clone())
    };
    for v in vars {
        let mut vs = v.lock().unwrap_or_else(|e| e.into_inner());
        vs.previous_value = vs.value;
        vs.value = vs.final_value;
        vs.active = None;
    }
    for s in sbs {
        s.lock().unwrap_or_else(|e| e.into_inner()).status = UI_ANIMATION_STORYBOARD_FINISHED;
    }
    S_OK
}
crate::win64_bridge!(fn mgr_finish_all_storyboards(*mut ManagerObj, f64) -> HRESULT);

unsafe extern "win64" fn mgr_abandon_all_storyboards(this: *mut ManagerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (vars, sbs) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.variables.clone(), st.storyboards.clone())
    };
    for v in vars {
        v.lock().unwrap_or_else(|e| e.into_inner()).active = None;
    }
    for s in sbs {
        s.lock().unwrap_or_else(|e| e.into_inner()).status = UI_ANIMATION_STORYBOARD_CANCELLED;
    }
    S_OK
}

unsafe extern "win64" fn mgr_update(
    this: *mut ManagerObj,
    timenow: f64,
    updateresult: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (paused, vars, sbs) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.paused, st.variables.clone(), st.storyboards.clone())
    };
    let mut any_changed = false;
    if !paused {
        for v in vars {
            if v.lock().unwrap_or_else(|e| e.into_inner()).advance(timenow) {
                any_changed = true;
            }
        }
        for s in sbs {
            let mut sb = s.lock().unwrap_or_else(|e| e.into_inner());
            if sb.status == UI_ANIMATION_STORYBOARD_PLAYING
                || sb.status == UI_ANIMATION_STORYBOARD_SCHEDULED
            {
                sb.elapsed = (timenow - sb.start_time).max(0.0);
                let max_dur = sb
                    .entries
                    .iter()
                    .map(|e| e.transition.duration())
                    .fold(0.0f64, f64::max);
                if sb.elapsed >= max_dur {
                    sb.status = UI_ANIMATION_STORYBOARD_FINISHED;
                }
            }
        }
    }
    if !updateresult.is_null() {
        std::ptr::write_unaligned(
            updateresult,
            if any_changed {
                UI_ANIMATION_UPDATE_VARIABLES_CHANGED
            } else {
                UI_ANIMATION_UPDATE_NO_CHANGE
            },
        );
    }
    S_OK
}
crate::win64_bridge!(fn mgr_update(*mut ManagerObj, f64, *mut u32) -> HRESULT);

unsafe extern "win64" fn upd_on_update(
    this: *mut c_void,
    now: f64,
    result: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    mgr_update(mgr_from_upd(this), now, result)
}
crate::win64_bridge!(fn upd_on_update(*mut c_void, f64, *mut u32) -> HRESULT);

unsafe extern "win64" fn upd_set_client_handler(
    this: *mut c_void,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let base = mgr_from_upd(this);
    if !handler.is_null() {
        com::com_call_add_ref(handler);
    }
    let prev = {
        let mut st = (*base).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.timer_client_handler, handler as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn upd_clear_client_handler(this: *mut c_void) -> HRESULT {
    upd_set_client_handler(this, std::ptr::null_mut())
}

unsafe extern "win64" fn mgr_get_variable_from_tag(
    _this: *mut ManagerObj,
    _object: *mut c_void,
    _id: u32,
    variable: *mut *mut c_void,
) -> HRESULT {
    if !variable.is_null() {
        std::ptr::write_unaligned(variable, std::ptr::null_mut());
    }
    E_FAIL
}

unsafe extern "win64" fn mgr_get_storyboard_from_tag(
    _this: *mut ManagerObj,
    _object: *mut c_void,
    _id: u32,
    storyboard: *mut *mut c_void,
) -> HRESULT {
    if !storyboard.is_null() {
        std::ptr::write_unaligned(storyboard, std::ptr::null_mut());
    }
    E_FAIL
}

unsafe extern "win64" fn mgr_get_status(this: *mut ManagerObj, status: *mut u32) -> HRESULT {
    if this.is_null() || status.is_null() {
        return E_POINTER;
    }
    let vars = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .variables
        .clone();
    let busy = vars
        .iter()
        .any(|v| v.lock().unwrap_or_else(|e| e.into_inner()).active.is_some());
    std::ptr::write_unaligned(
        status,
        if busy { UI_ANIMATION_MANAGER_BUSY } else { UI_ANIMATION_MANAGER_IDLE },
    );
    S_OK
}

unsafe extern "win64" fn mgr_set_animation_mode(this: *mut ManagerObj, mode: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).mode = mode;
    S_OK
}

unsafe extern "win64" fn mgr_pause(this: *mut ManagerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).paused = true;
    S_OK
}

unsafe extern "win64" fn mgr_resume(this: *mut ManagerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).paused = false;
    S_OK
}

unsafe extern "win64" fn mgr_set_event_handler(
    this: *mut ManagerObj,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com::com_call_add_ref(handler);
    }
    let prev = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.event_handler, handler as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn mgr_set_priority_cmp(
    _this: *mut ManagerObj,
    _cmp: *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn mgr_set_default_delay(this: *mut ManagerObj, delay: f64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .default_delay = delay;
    S_OK
}
crate::win64_bridge!(fn mgr_set_default_delay(*mut ManagerObj, f64) -> HRESULT);

unsafe extern "win64" fn mgr_shutdown(this: *mut ManagerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (h1, h2) = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.variables.clear();
        st.storyboards.clear();
        (
            std::mem::replace(&mut st.event_handler, 0),
            std::mem::replace(&mut st.timer_client_handler, 0),
        )
    };
    if h1 != 0 {
        com::com_call_release(h1 as *mut c_void);
    }
    if h2 != 0 {
        com::com_call_release(h2 as *mut c_void);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IUIAnimationTimer (10 vtable slots)
// ---------------------------------------------------------------------------

struct TimerState {
    epoch: Instant,
    enabled: bool,
    fps_threshold: u32,
    update_handler: usize,
    event_handler: usize,
}

struct TimerObj {
    state: Mutex<TimerState>,
}

fn timer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            tmr_qi as *const () as usize,
            com_add_ref::<TimerObj> as *const () as usize,
            tmr_release as *const () as usize,
            tmr_set_update_handler as *const () as usize,
            tmr_set_event_handler as *const () as usize,
            tmr_enable as *const () as usize,
            tmr_disable as *const () as usize,
            tmr_is_enabled as *const () as usize,
            tmr_get_time as *const () as usize,
            tmr_set_fps_threshold as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn tmr_qi(
    this: *mut ComObj<TimerObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUIANIMATION_TIMER])
}

unsafe extern "win64" fn tmr_release(this: *mut ComObj<TimerObj>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        let (h1, h2) = {
            let mut st = boxed.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut st.update_handler, 0),
                std::mem::replace(&mut st.event_handler, 0),
            )
        };
        if h1 != 0 {
            com::com_call_release(h1 as *mut c_void);
        }
        if h2 != 0 {
            com::com_call_release(h2 as *mut c_void);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn tmr_set_update_handler(
    this: *mut ComObj<TimerObj>,
    handler: *mut c_void,
    _idle_behavior: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com::com_call_add_ref(handler);
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.update_handler, handler as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn tmr_set_event_handler(
    this: *mut ComObj<TimerObj>,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com::com_call_add_ref(handler);
    }
    let prev = {
        let mut st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.event_handler, handler as usize)
    };
    if prev != 0 {
        com::com_call_release(prev as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn tmr_enable(this: *mut ComObj<TimerObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled = true;
    S_OK
}

unsafe extern "win64" fn tmr_disable(this: *mut ComObj<TimerObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled = false;
    S_OK
}

unsafe extern "win64" fn tmr_is_enabled(this: *mut ComObj<TimerObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let en = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled;
    if en { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn tmr_get_time(this: *mut ComObj<TimerObj>, time: *mut f64) -> HRESULT {
    if this.is_null() || time.is_null() {
        return E_POINTER;
    }
    let secs = (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .epoch
        .elapsed()
        .as_secs_f64();
    std::ptr::write_unaligned(time, secs);
    S_OK
}

unsafe extern "win64" fn tmr_set_fps_threshold(this: *mut ComObj<TimerObj>, fps: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fps_threshold = fps;
    S_OK
}

// ---------------------------------------------------------------------------
// IUIAnimationTransitionLibrary (15 slots) & IUIAnimationTransitionFactory (4 slots)
// ---------------------------------------------------------------------------

struct TransitionLibraryObj;
struct TransitionFactoryObj;

fn library_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            lib_qi as *const () as usize,
            com_add_ref::<TransitionLibraryObj> as *const () as usize,
            lib_release as *const () as usize,
            crate::bridge_entry!(lib_create_instantaneous) as usize,
            crate::bridge_entry!(lib_create_constant) as usize,
            crate::bridge_entry!(lib_create_discrete) as usize,
            crate::bridge_entry!(lib_create_linear) as usize,
            crate::bridge_entry!(lib_create_linear_speed) as usize,
            crate::bridge_entry!(lib_create_sin_vel) as usize,
            crate::bridge_entry!(lib_create_sin_range) as usize,
            crate::bridge_entry!(lib_create_accel_decel) as usize,
            crate::bridge_entry!(lib_create_reversal) as usize,
            crate::bridge_entry!(lib_create_cubic) as usize,
            crate::bridge_entry!(lib_create_smooth_stop) as usize,
            crate::bridge_entry!(lib_create_parabolic) as usize,
        ]
    })
}

unsafe extern "win64" fn lib_qi(
    this: *mut ComObj<TransitionLibraryObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUIANIMATION_TRANSITION_LIBRARY])
}

unsafe extern "win64" fn lib_release(this: *mut ComObj<TransitionLibraryObj>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn lib_create_instantaneous(
    _this: *mut ComObj<TransitionLibraryObj>,
    final_value: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Instantaneous { final_value }));
    S_OK
}
crate::win64_bridge!(fn lib_create_instantaneous(*mut ComObj<TransitionLibraryObj>, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_constant(
    _this: *mut ComObj<TransitionLibraryObj>,
    duration: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Constant { duration }));
    S_OK
}
crate::win64_bridge!(fn lib_create_constant(*mut ComObj<TransitionLibraryObj>, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_discrete(
    _this: *mut ComObj<TransitionLibraryObj>,
    delay: f64,
    final_value: f64,
    hold: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if delay < 0.0 || hold < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Discrete { delay, final_value, hold }));
    S_OK
}
crate::win64_bridge!(fn lib_create_discrete(*mut ComObj<TransitionLibraryObj>, f64, f64, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_linear(
    _this: *mut ComObj<TransitionLibraryObj>,
    duration: f64,
    final_value: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Linear { duration, final_value }));
    S_OK
}
crate::win64_bridge!(fn lib_create_linear(*mut ComObj<TransitionLibraryObj>, f64, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_linear_speed(
    _this: *mut ComObj<TransitionLibraryObj>,
    speed: f64,
    final_value: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if speed <= 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::LinearSpeed { speed, final_value }));
    S_OK
}
crate::win64_bridge!(fn lib_create_linear_speed(*mut ComObj<TransitionLibraryObj>, f64, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_sin_vel(
    _this: *mut ComObj<TransitionLibraryObj>,
    duration: f64,
    _period: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Constant { duration }));
    S_OK
}
crate::win64_bridge!(fn lib_create_sin_vel(*mut ComObj<TransitionLibraryObj>, f64, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_sin_range(
    _this: *mut ComObj<TransitionLibraryObj>,
    duration: f64,
    min: f64,
    max: f64,
    period: f64,
    _slope: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::SinusoidalRange { duration, min, max, period }));
    S_OK
}
crate::win64_bridge!(fn lib_create_sin_range(*mut ComObj<TransitionLibraryObj>, f64, f64, f64, f64, u32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_accel_decel(
    _this: *mut ComObj<TransitionLibraryObj>,
    duration: f64,
    final_value: f64,
    _accel_ratio: f64,
    _decel_ratio: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::AccelerateDecelerate { duration, final_value }));
    S_OK
}
crate::win64_bridge!(fn lib_create_accel_decel(*mut ComObj<TransitionLibraryObj>, f64, f64, f64, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_reversal(
    _this: *mut ComObj<TransitionLibraryObj>,
    duration: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Constant { duration }));
    S_OK
}
crate::win64_bridge!(fn lib_create_reversal(*mut ComObj<TransitionLibraryObj>, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_cubic(
    _this: *mut ComObj<TransitionLibraryObj>,
    duration: f64,
    final_value: f64,
    _final_velocity: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Cubic { duration, final_value }));
    S_OK
}
crate::win64_bridge!(fn lib_create_cubic(*mut ComObj<TransitionLibraryObj>, f64, f64, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_smooth_stop(
    _this: *mut ComObj<TransitionLibraryObj>,
    max_duration: f64,
    final_value: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if max_duration < 0.0 { return E_INVALIDARG; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::SmoothStop { max_duration, final_value }));
    S_OK
}
crate::win64_bridge!(fn lib_create_smooth_stop(*mut ComObj<TransitionLibraryObj>, f64, f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn lib_create_parabolic(
    _this: *mut ComObj<TransitionLibraryObj>,
    final_value: f64,
    _final_velocity: f64,
    _accel: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Instantaneous { final_value }));
    S_OK
}
crate::win64_bridge!(fn lib_create_parabolic(*mut ComObj<TransitionLibraryObj>, f64, f64, f64, *mut *mut c_void) -> HRESULT);

fn tr_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            tf_qi as *const () as usize,
            com_add_ref::<TransitionFactoryObj> as *const () as usize,
            tf_release as *const () as usize,
            tf_create_transition as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn tf_qi(
    this: *mut ComObj<TransitionFactoryObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IUIANIMATION_TRANSITION_FACTORY])
}

unsafe extern "win64" fn tf_release(this: *mut ComObj<TransitionFactoryObj>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn tf_create_transition(
    _this: *mut ComObj<TransitionFactoryObj>,
    interpolator: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if interpolator.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, new_transition(TransitionKind::Custom { duration: 0.0 }));
    S_OK
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum AnimClass {
    Manager,
    Timer,
    TransitionLibrary,
    TransitionFactory,
}

struct AnimFactory {
    kind: AnimClass,
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<AnimFactory> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<AnimFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: *mut ComObj<AnimFactory>) -> u32 {
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
    rem
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<AnimFactory>,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    match (*this).inner.kind {
        AnimClass::Manager => {
            let mgr = Box::into_raw(Box::new(ManagerObj {
                vtbl_mgr: manager_vtbl(),
                vtbl_upd: timer_update_vtbl(),
                refs: AtomicU32::new(1),
                state: Mutex::new(ManagerState {
                    mode: 1,
                    paused: false,
                    default_delay: 0.0,
                    variables: Vec::new(),
                    storyboards: Vec::new(),
                    event_handler: 0,
                    timer_client_handler: 0,
                }),
            }));
            LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            let hr = mgr_qi_base(mgr, riid, ppv);
            let _ = mgr_release_base(mgr);
            hr
        }
        AnimClass::Timer => {
            let tmr = ComObj::new(
                timer_vtbl(),
                TimerObj {
                    state: Mutex::new(TimerState {
                        epoch: Instant::now(),
                        enabled: false,
                        fps_threshold: 30,
                        update_handler: 0,
                        event_handler: 0,
                    }),
                },
            );
            LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            let hr = tmr_qi(tmr, riid, ppv);
            let _ = tmr_release(tmr);
            hr
        }
        AnimClass::TransitionLibrary => {
            let obj = ComObj::new(library_vtbl(), TransitionLibraryObj);
            LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            let hr = lib_qi(obj, riid, ppv);
            let _ = lib_release(obj);
            hr
        }
        AnimClass::TransitionFactory => {
            let obj = ComObj::new(tr_factory_vtbl(), TransitionFactoryObj);
            LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            let hr = tf_qi(obj, riid, ppv);
            let _ = tf_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<AnimFactory>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let Some(clsid) = Guid::read(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let kind = if clsid == CLSID_UIANIMATION_MANAGER {
        AnimClass::Manager
    } else if clsid == CLSID_UIANIMATION_TIMER {
        AnimClass::Timer
    } else if clsid == CLSID_UIANIMATION_TRANSITION_LIBRARY {
        AnimClass::TransitionLibrary
    } else if clsid == CLSID_UIANIMATION_TRANSITION_FACTORY {
        AnimClass::TransitionFactory
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), AnimFactory { kind });
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let hr = cf_qi(cf, riid, ppv);
    let _ = cf_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uianimation_manager_variable_transition_and_timer() {
        unsafe {
            // Instantiate UIAnimationManager
            let mut cf_mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_UIANIMATION_MANAGER, &IID_IClassFactory, &mut cf_mgr), S_OK);
            let mut mgr_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf_mgr as *mut ComObj<AnimFactory>,
                    std::ptr::null_mut(),
                    &IID_IUIANIMATION_MANAGER,
                    &mut mgr_ptr
                ),
                S_OK
            );
            let mgr = mgr_ptr as *mut ManagerObj;

            // Create animation variable starting at 10.0
            let mut var_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(mgr_create_animation_variable(mgr, 10.0, &mut var_ptr), S_OK);
            let var = var_ptr as *mut ComObj<VariableObj>;

            let mut val = 0.0f64;
            assert_eq!(var_get_value(var, &mut val), S_OK);
            assert!((val - 10.0).abs() < 1e-9);

            // Create a 2.0-second linear transition from 10.0 -> 30.0
            let mut tr_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(lib_create_linear(std::ptr::null_mut(), 2.0, 30.0, &mut tr_ptr), S_OK);
            assert_eq!(mgr_schedule_transition(mgr, var_ptr, tr_ptr, 1.0), S_OK);

            // At t = 2.0 (halfway), value should be 20.0
            let mut upd_res = 0u32;
            assert_eq!(mgr_update(mgr, 2.0, &mut upd_res), S_OK);
            assert_eq!(upd_res, UI_ANIMATION_UPDATE_VARIABLES_CHANGED);
            assert_eq!(var_get_value(var, &mut val), S_OK);
            assert!((val - 20.0).abs() < 1e-6);

            // At t = 3.0 (complete), value should be 30.0 and manager idle
            assert_eq!(mgr_update(mgr, 3.0, &mut upd_res), S_OK);
            assert_eq!(var_get_value(var, &mut val), S_OK);
            assert!((val - 30.0).abs() < 1e-6);
            let mut status = 99u32;
            assert_eq!(mgr_get_status(mgr, &mut status), S_OK);
            assert_eq!(status, UI_ANIMATION_MANAGER_IDLE);

            // QI manager for IUIAnimationTimerUpdateHandler
            let mut upd_iface: *mut c_void = std::ptr::null_mut();
            assert_eq!(com::com_call_qi(mgr_ptr, &IID_IUIANIMATION_TIMER_UPDATE_HANDLER, &mut upd_iface), S_OK);
            assert_eq!(com::com_call_release(upd_iface), 1);

            // Timer enable/disable/GetTime
            let mut cf_tmr: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_UIANIMATION_TIMER, &IID_IClassFactory, &mut cf_tmr), S_OK);
            let mut tmr_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf_tmr as *mut ComObj<AnimFactory>,
                    std::ptr::null_mut(),
                    &IID_IUIANIMATION_TIMER,
                    &mut tmr_ptr
                ),
                S_OK
            );
            let tmr = tmr_ptr as *mut ComObj<TimerObj>;
            assert_eq!(tmr_is_enabled(tmr), S_FALSE);
            assert_eq!(tmr_enable(tmr), S_OK);
            assert_eq!(tmr_is_enabled(tmr), S_OK);
            let mut now = -1.0f64;
            assert_eq!(tmr_get_time(tmr, &mut now), S_OK);
            assert!(now >= 0.0);

            assert_eq!(com::com_call_release(tmr_ptr), 0);
            assert_eq!(com::com_call_release(cf_tmr), 0);
            assert_eq!(com::com_call_release(tr_ptr), 0);
            assert_eq!(com::com_call_release(var_ptr), 0);
            assert_eq!(com::com_call_release(mgr_ptr), 0);
            assert_eq!(com::com_call_release(cf_mgr), 0);
        }
    }

    #[test]
    fn uianimation_variable_bounds_handle_inverted_range_and_reject_nan() {
        unsafe {
            let (var, _) = new_variable(5.0);
            let mut val = 0.0f64;

            // Reject NaN bounds with E_INVALIDARG
            assert_eq!(var_set_lower_bound(var, f64::NAN), E_INVALIDARG);
            assert_eq!(var_set_upper_bound(var, f64::NAN), E_INVALIDARG);

            // Set initial range [0.0, 10.0]
            assert_eq!(var_set_lower_bound(var, 0.0), S_OK);
            assert_eq!(var_set_upper_bound(var, 10.0), S_OK);
            assert_eq!(var_get_value(var, &mut val), S_OK);
            assert!((val - 5.0).abs() < 1e-9);

            // Shift range up to [20.0, 30.0] by raising lower bound BEFORE upper bound (no panic!)
            assert_eq!(var_set_lower_bound(var, 20.0), S_OK);
            assert_eq!(var_set_upper_bound(var, 30.0), S_OK);
            assert_eq!(var_get_value(var, &mut val), S_OK);
            assert!((val - 20.0).abs() < 1e-9);

            // Shift range back down to [0.0, 10.0] by lowering upper bound BEFORE lower bound (no panic!)
            assert_eq!(var_set_upper_bound(var, 10.0), S_OK);
            assert_eq!(var_set_lower_bound(var, 0.0), S_OK);
            assert_eq!(var_get_value(var, &mut val), S_OK);
            assert!((val - 10.0).abs() < 1e-9);

            assert_eq!(com::com_call_release(var as *mut c_void), 0);
        }
    }
}
