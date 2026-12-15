// Ported from Wine 11.23 dlls/dcomp/ (LGPL-2.1-or-later)
//! dcomp.dll: DirectComposition device, visual tree, target, surface, transform,
//! clip, animation, effect, and surface-handle runtime.
//!
//! All overloaded DirectComposition COM methods follow MSVC x64 vtable ordering
//! (reverse declaration order relative to `<dcomp.h>`/`dcomp.idl`, so pointer
//! overloads sit in the lower vtable slot and scalar/struct overloads in the
//! higher slot). All floating-point COM methods use `win64_bridge!` +
//! `bridge_entry!` for exact Win64 XMM marshaling on ARM64.

use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::handles::{self, KObject};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

mod composition;
pub(crate) mod frames;
pub(super) mod shared;
pub(super) mod trigger283;
pub(crate) use composition::try_get_activation_factory;
pub use composition::{DllGetActivationFactory, DllGetClassObject};
// @exports DllGetActivationFactory DllGetClassObject

mod visual53;
mod ord307;
mod effect463;
mod fx65;
// @exports CompileEffectDescription CreateEffectDescription DeserializeEffectDescription SerializeEffectDescription
pub use fx65::{CompileEffectDescription, CreateEffectDescription, DeserializeEffectDescription, SerializeEffectDescription};

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#1017", ptr: crate::Ptr(visual53::dcomp_ord_1017 as *const ()) },
    crate::Export { name: "#1019", ptr: crate::Ptr(ord307::dcomp_ord_1019 as *const ()) },
    crate::Export { name: "#1028", ptr: crate::Ptr(ord307::dcomp_ord_1028 as *const ()) },
    crate::Export { name: "#1031", ptr: crate::Ptr(visual53::dcomp_ord_1031 as *const ()) },
    crate::Export { name: "#1033", ptr: crate::Ptr(ord307::dcomp_ord_1033 as *const ()) },
    crate::Export { name: "#1038", ptr: crate::Ptr(visual53::dcomp_ord_1038 as *const ()) },
    crate::Export { name: "#1039", ptr: crate::Ptr(visual53::dcomp_ord_1039 as *const ()) },
    crate::Export { name: "#1040", ptr: crate::Ptr(effect463::dcomp_ord_1040 as *const ()) },
    crate::Export { name: "#1041", ptr: crate::Ptr(visual53::dcomp_ord_1041 as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (1017, "#1017"),
    (1019, "#1019"),
    (1028, "#1028"),
    (1031, "#1031"),
    (1033, "#1033"),
    (1038, "#1038"),
    (1039, "#1039"),
    (1040, "#1040"),
    (1041, "#1041"),
];

// ---------------------------------------------------------------------------
// GUIDs & Constants (<dcomp.idl>, <dcomptypes.idl>, <dcompanimation.idl>)
// ---------------------------------------------------------------------------

pub const IID_IDCompositionDevice: Guid = guid("c37ea93a-e7aa-450d-b16f-9746cb0407f3");
pub const IID_IDCompositionDevice2: Guid = guid("75f6468d-1b8e-447c-9bc6-75fea80b5b25");
pub const IID_IDCompositionDesktopDevice: Guid = guid("5f4633fe-1e08-4cb8-8c75-ce24333f5602");
pub const IID_IDCompositionDevice3: Guid = guid("0987cb06-f916-48bf-8d35-ce7641781bd9");
pub const IID_IDCompositionTarget: Guid = guid("eacdd04c-117e-4e17-88f4-d1b12b0e3d89");
pub const IID_IDCompositionVisual: Guid = guid("4d93059d-097b-4651-9a60-f0f25116e2f3");
pub const IID_IDCompositionVisual2: Guid = guid("e8de1639-4331-4b26-bc5f-6a321d347a85");
pub const IID_IDCompositionSurface: Guid = guid("bb8a4953-2c99-4f5a-96f5-4819027fa3ac");
pub const IID_IDCompositionVirtualSurface: Guid = guid("ae471c51-5f53-4a24-8d3e-d0c39c30b3f0");
pub const IID_IDCompositionSurfaceFactory: Guid = guid("e334bc12-3937-4e02-85eb-fcf4eb30d2c8");
pub const IID_IDCompositionClip: Guid = guid("64ac3703-9d3f-45ec-a109-7cac0e7a13a7");
pub const IID_IDCompositionRectangleClip: Guid = guid("9842ad7d-d9cf-4908-aed7-48b51da5e7c2");
pub const IID_IDCompositionEffect: Guid = guid("ec81b08f-bfcb-4e8d-b193-a915587999e8");
pub const IID_IDCompositionTransform3D: Guid = guid("71185722-246b-41f2-aad1-0443f7f4bfc2");
pub const IID_IDCompositionEffectGroup: Guid = guid("a7929a74-e6b2-4bd6-8b95-4040119ca34d");
pub const IID_IDCompositionTranslateTransform3D: Guid =
    guid("91636d4b-9ba1-4532-aaf7-e3344994d788");
pub const IID_IDCompositionScaleTransform3D: Guid = guid("2a9e9ead-364b-4b15-a7c4-a1997f78b389");
pub const IID_IDCompositionRotateTransform3D: Guid = guid("d8f5b23f-d429-4a91-b55a-d2f45fd75b18");
pub const IID_IDCompositionMatrixTransform3D: Guid = guid("4b3363f0-643b-41b7-b6e0-ccf22d34467c");
pub const IID_IDCompositionTransform: Guid = guid("fd55faa7-37e0-4c20-95d2-9be45bc33f55");
pub const IID_IDCompositionTranslateTransform: Guid = guid("06791122-c6f0-417d-8323-269e987f5954");
pub const IID_IDCompositionScaleTransform: Guid = guid("71fde914-40ef-45ef-bd51-68b037c339f9");
pub const IID_IDCompositionRotateTransform: Guid = guid("641ed83c-ae96-46c5-90dc-32774cc5c6d5");
pub const IID_IDCompositionSkewTransform: Guid = guid("e57aa735-dcdb-4c72-9c61-0591f58889ee");
pub const IID_IDCompositionMatrixTransform: Guid = guid("16cdff07-c503-419c-83f2-0965c7af1fa6");
pub const IID_IDCompositionAnimation: Guid = guid("cbfd91d9-51b2-45e4-b3de-d19ccfb863c5");
pub const IID_IDCompositionFilterEffect: Guid = guid("30c421d5-8cb2-4e9f-b133-37be270d4ac2");
pub const IID_IDCompositionGaussianBlurEffect: Guid = guid("45d4d0b7-1bd4-454e-8894-2bfa68443033");
pub const IID_IDCompositionBrightnessEffect: Guid = guid("6027496e-cb3a-49ab-934f-d798da4f7da6");
pub const IID_IDCompositionColorMatrixEffect: Guid = guid("c1170a22-3ce2-4966-90d4-55408bfc84c4");
pub const IID_IDCompositionShadowEffect: Guid = guid("4ad18ac0-cfd2-4c2f-bb62-96e54fdb6879");
pub const IID_IDCompositionHueRotationEffect: Guid = guid("6db9f920-0770-4781-b0c6-381912f9d167");
pub const IID_IDCompositionSaturationEffect: Guid = guid("a08debda-3258-4fa4-9f16-9174d3fe93b1");
pub const IID_IDCompositionTurbulenceEffect: Guid = guid("a6a55bda-c09c-49f3-9193-a41922c89715");
pub const IID_IDCompositionLinearTransferEffect: Guid =
    guid("4305ee5b-c4a0-4c88-9385-67124e017683");
pub const IID_IDCompositionTableTransferEffect: Guid =
    guid("9b7e82e2-69c5-4eb4-a5f5-a7033f5132cd");
pub const IID_IDCompositionCompositeEffect: Guid = guid("576616c0-a231-494d-a38d-00fd5ec4db46");
pub const IID_IDCompositionBlendEffect: Guid = guid("33ecdc0a-578a-4a11-9c14-0cb90517f9c5");
pub const IID_IDCompositionArithmeticCompositeEffect: Guid =
    guid("3b67dfa8-e3dd-4e61-b640-46c2f3d739dc");
pub const IID_IDCompositionAffineTransform2DEffect: Guid =
    guid("0b74b9e8-cdd6-492f-bbbc-5ed32157026d");

pub const COMPOSITIONOBJECT_READ: u32 = 0x0001;
pub const COMPOSITIONOBJECT_WRITE: u32 = 0x0002;
pub const COMPOSITIONOBJECT_ALL_ACCESS: u32 = COMPOSITIONOBJECT_READ | COMPOSITIONOBJECT_WRITE;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D2D_MATRIX_3X2_F {
    pub m11: f32,
    pub m12: f32,
    pub m21: f32,
    pub m22: f32,
    pub dx: f32,
    pub dy: f32,
}
const _: () = assert!(std::mem::size_of::<D2D_MATRIX_3X2_F>() == 24);

impl D2D_MATRIX_3X2_F {
    const IDENTITY: Self = Self { m11: 1.0, m12: 0.0, m21: 0.0, m22: 1.0, dx: 0.0, dy: 0.0 };
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D3DMATRIX {
    pub m: [[f32; 4]; 4],
}
const _: () = assert!(std::mem::size_of::<D3DMATRIX>() == 64);

impl D3DMATRIX {
    const IDENTITY: Self = Self {
        m: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct D2D_RECT_F {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}
const _: () = assert!(std::mem::size_of::<D2D_RECT_F>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DXGI_RATIONAL {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DCOMPOSITION_FRAME_STATISTICS {
    pub last_frame_time: i64,
    pub current_composition_rate: DXGI_RATIONAL,
    pub current_time: i64,
    pub time_frequency: i64,
    pub next_estimated_frame_time: i64,
}
const _: () = assert!(std::mem::size_of::<DCOMPOSITION_FRAME_STATISTICS>() == 40);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (IID_IDCompositionDevice, "IDCompositionDevice"),
            (IID_IDCompositionDevice2, "IDCompositionDevice2"),
            (IID_IDCompositionDesktopDevice, "IDCompositionDesktopDevice"),
            (IID_IDCompositionDevice3, "IDCompositionDevice3"),
            (IID_IDCompositionTarget, "IDCompositionTarget"),
            (IID_IDCompositionVisual, "IDCompositionVisual"),
            (IID_IDCompositionVisual2, "IDCompositionVisual2"),
            (IID_IDCompositionSurface, "IDCompositionSurface"),
            (IID_IDCompositionVirtualSurface, "IDCompositionVirtualSurface"),
            (IID_IDCompositionSurfaceFactory, "IDCompositionSurfaceFactory"),
            (IID_IDCompositionClip, "IDCompositionClip"),
            (IID_IDCompositionRectangleClip, "IDCompositionRectangleClip"),
            (IID_IDCompositionEffect, "IDCompositionEffect"),
            (IID_IDCompositionTransform3D, "IDCompositionTransform3D"),
            (IID_IDCompositionEffectGroup, "IDCompositionEffectGroup"),
            (IID_IDCompositionTransform, "IDCompositionTransform"),
            (IID_IDCompositionTranslateTransform, "IDCompositionTranslateTransform"),
            (IID_IDCompositionScaleTransform, "IDCompositionScaleTransform"),
            (IID_IDCompositionRotateTransform, "IDCompositionRotateTransform"),
            (IID_IDCompositionSkewTransform, "IDCompositionSkewTransform"),
            (IID_IDCompositionMatrixTransform, "IDCompositionMatrixTransform"),
            (IID_IDCompositionTranslateTransform3D, "IDCompositionTranslateTransform3D"),
            (IID_IDCompositionScaleTransform3D, "IDCompositionScaleTransform3D"),
            (IID_IDCompositionRotateTransform3D, "IDCompositionRotateTransform3D"),
            (IID_IDCompositionMatrixTransform3D, "IDCompositionMatrixTransform3D"),
            (IID_IDCompositionAnimation, "IDCompositionAnimation"),
            (IID_IDCompositionFilterEffect, "IDCompositionFilterEffect"),
        ] {
            name_iid(g, n);
        }
    });
}

// ---------------------------------------------------------------------------
// Kernel Handle Object for `DCompositionCreateSurfaceHandle`
// ---------------------------------------------------------------------------

pub(crate) struct CompositionSurfaceHandle {
    pub(super) id: u64,
    pub(super) access: u32,
    pub(super) rate: Mutex<crate::misc::win32u::surf74::PresentRate>,
}

impl Drop for CompositionSurfaceHandle {
    fn drop(&mut self) {
        crate::misc::win32u::bind309::retire_surface(self.id);
    }
}

impl KObject for CompositionSurfaceHandle {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn type_name(&self) -> &'static str {
        "CompositionSurface"
    }
}

static NEXT_SURFACE_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

/// Resolve the same surface object for DirectComposition and Win32u.
pub(crate) fn composition_surface_info(handle: HANDLE) -> Option<(u64, u32)> {
    let surface = handles::get_as::<CompositionSurfaceHandle>(handle)?;
    Some((surface.id, surface.access))
}

// ---------------------------------------------------------------------------
// IDCompositionAnimation (9 public slots plus SetAnimationTrigger)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
#[derive(Clone, Debug)]
enum AnimSegment {
    Cubic { offset: f64, c0: f32, c1: f32, c2: f32, c3: f32 },
    Sinusoidal { offset: f64, bias: f32, amplitude: f32, frequency: f32, phase: f32 },
    Repeat { offset: f64, duration: f64 },
    End { offset: f64, value: f32 },
}

struct AnimationInner {
    owner: std::sync::Weak<shared::Graph>,
    start: Mutex<trigger283::Start>,
    segments: Mutex<Vec<AnimSegment>>,
}

impl AnimationInner {
    fn ended(&self) -> bool {
        matches!(self.segments.lock().unwrap_or_else(|e| e.into_inner()).last(),
            Some(AnimSegment::End { .. }))
    }

    // IDCompositionAnimation::AddCubic uses seconds relative to the current
    // segment. End replaces the polynomial with a constant at its offset.
    fn sample(&self, now: i64, pending: &mut Vec<Arc<OnceLock<i64>>>) -> Option<f32> {
        let start = self.start.lock().unwrap_or_else(|e| e.into_inner());
        let begin = match &*start {
            trigger283::Start::Implicit(cell) if cell.get().is_none() => {
                pending.push(Arc::clone(cell));
                now
            }
            _ => start.qpc()?,
        };
        let ticks = now.checked_sub(begin)?;
        let seconds = ticks as f64 / crate::kernel32::time::QPC_FREQUENCY as f64;
        let segments = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        for segment in segments.iter().rev() {
            match *segment {
                AnimSegment::End { offset, value } if seconds >= offset => return Some(value),
                AnimSegment::Cubic { offset, c0, c1, c2, c3 } if seconds >= offset => {
                    let t = seconds - offset;
                    let value = (((c3 as f64 * t + c2 as f64) * t + c1 as f64) * t + c0 as f64) as f32;
                    return value.is_finite().then_some(value);
                }
                AnimSegment::Cubic { .. } | AnimSegment::End { .. } => {}
                _ => return None,
            }
        }
        None
    }

    fn append(&self, segment: AnimSegment) -> HRESULT {
        let mut segments = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        let offset = |s: &AnimSegment| match *s {
            AnimSegment::Cubic { offset, .. } | AnimSegment::Sinusoidal { offset, .. }
            | AnimSegment::Repeat { offset, .. } | AnimSegment::End { offset, .. } => offset,
        };
        if matches!(segments.last(), Some(AnimSegment::End { .. }))
            || segments.last().is_some_and(|prev| offset(prev) >= offset(&segment))
            || (segments.is_empty() && matches!(segment, AnimSegment::End { .. }))
        {
            return E_INVALIDARG;
        }
        if segments.len() >= 65536 || segments.try_reserve(1).is_err() {
            return crate::types::E_OUTOFMEMORY;
        }
        segments.push(segment);
        S_OK
    }
}

type PAnim = *mut c_void;
static ANIMATIONS: std::sync::LazyLock<crate::com::private::PrivateComTable<AnimationInner>> =
    std::sync::LazyLock::new(|| crate::com::private::PrivateComTable::new(65536));

unsafe extern "win64" fn anim_qi(this: PAnim, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ANIMATIONS.query_interface(this, riid, ppv,
        &[IID_IDCompositionAnimation, trigger283::IID_IDCompositionAnimationInternal],
        |p| trigger283::valid_output(p as usize))
}
unsafe extern "win64" fn anim_add_ref(this: PAnim) -> u32 {
    ANIMATIONS.add_ref(this)
}
unsafe extern "win64" fn anim_release(this: PAnim) -> u32 {
    ANIMATIONS.release(this).0
}
unsafe extern "win64" fn anim_reset(this: PAnim) -> HRESULT {
    let Some(inner) = ANIMATIONS.pin(this) else { return E_INVALIDARG };
    let mut start = inner.start.lock().unwrap_or_else(|e| e.into_inner());
    *start = trigger283::Start::Implicit(Arc::default());
    inner.segments.lock().unwrap_or_else(|e| e.into_inner()).clear();
    S_OK
}
unsafe extern "win64" fn anim_set_begin_time(this: PAnim, time: i64) -> HRESULT {
    let Some(inner) = ANIMATIONS.pin(this) else { return E_INVALIDARG };
    let mut start = inner.start.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(*start, trigger283::Start::Trigger(_)) || inner.ended() {
        return trigger283::E_ACCESSDENIED;
    }
    *start = trigger283::Start::Absolute(time);
    S_OK
}
unsafe extern "win64" fn anim_add_cubic(
    this: PAnim,
    offset: f64,
    c0: f32,
    c1: f32,
    c2: f32,
    c3: f32,
) -> HRESULT {
    if offset < 0.0 || !offset.is_finite() || ![c0, c1, c2, c3].iter().all(|v| v.is_finite()) {
        return E_INVALIDARG;
    }
    let Some(inner) = ANIMATIONS.pin(this) else { return E_INVALIDARG };
    inner.append(AnimSegment::Cubic { offset, c0, c1, c2, c3 })
}
crate::win64_bridge!(fn anim_add_cubic(PAnim, f64, f32, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn anim_add_sinusoidal(
    this: PAnim,
    offset: f64,
    bias: f32,
    amplitude: f32,
    frequency: f32,
    phase: f32,
) -> HRESULT {
    if offset < 0.0 || !offset.is_finite() || ![bias, amplitude, frequency, phase].iter().all(|v| v.is_finite()) {
        return E_INVALIDARG;
    }
    let Some(inner) = ANIMATIONS.pin(this) else { return E_INVALIDARG };
    inner.append(AnimSegment::Sinusoidal { offset, bias, amplitude, frequency, phase })
}
crate::win64_bridge!(fn anim_add_sinusoidal(PAnim, f64, f32, f32, f32, f32) -> HRESULT);

unsafe extern "win64" fn anim_add_repeat(this: PAnim, offset: f64, duration: f64) -> HRESULT {
    if offset < 0.0 || duration < 0.0 || !offset.is_finite() || !duration.is_finite() {
        return E_INVALIDARG;
    }
    let Some(inner) = ANIMATIONS.pin(this) else { return E_INVALIDARG };
    inner.append(AnimSegment::Repeat { offset, duration })
}
crate::win64_bridge!(fn anim_add_repeat(PAnim, f64, f64) -> HRESULT);

unsafe extern "win64" fn anim_end(this: PAnim, offset: f64, value: f32) -> HRESULT {
    if offset < 0.0 || !offset.is_finite() || !value.is_finite() {
        return E_INVALIDARG;
    }
    let Some(inner) = ANIMATIONS.pin(this) else { return E_INVALIDARG };
    inner.append(AnimSegment::End { offset, value })
}
crate::win64_bridge!(fn anim_end(PAnim, f64, f32) -> HRESULT);

fn anim_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            anim_qi as *const () as usize,
            anim_add_ref as *const () as usize,
            anim_release as *const () as usize,
            anim_reset as *const () as usize,
            anim_set_begin_time as *const () as usize,
            crate::bridge_entry!(anim_add_cubic) as usize,
            crate::bridge_entry!(anim_add_sinusoidal) as usize,
            crate::bridge_entry!(anim_add_repeat) as usize,
            crate::bridge_entry!(anim_end) as usize,
            trigger283::anim_set_animation_trigger as *const () as usize,
        ]
    })
}

unsafe fn new_animation(device: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !trigger283::valid_output(out as usize) { return E_POINTER; }
    let Some(graph) = shared::Graph::lookup(device) else { return E_INVALIDARG };
    let state = Arc::new(AnimationInner {
        owner: Arc::downgrade(&graph),
        start: Mutex::new(trigger283::Start::Implicit(Arc::default())),
        segments: Mutex::new(Vec::new()),
    });
    match ANIMATIONS.alloc(anim_vtbl(), state) {
        Ok(p) => { out.write_unaligned(p); S_OK }
        Err(hr) => { write_null_out(out); hr }
    }
}

// ---------------------------------------------------------------------------
// Generic Property-Backed Transforms, Clips & Effects
// ---------------------------------------------------------------------------

// External animation interfaces still get COM lifetime calls outside the
// object lock. Only our own animations can participate in graph sampling.
enum AnimationRef {
    Local(usize),
    External { _retained: ComPtr },
}

impl AnimationRef {
    unsafe fn retain(anim: PAnim) -> Option<Self> {
        if ANIMATIONS.contains(anim as usize) {
            return (ANIMATIONS.add_ref(anim) != 0).then_some(Self::Local(anim as usize));
        }
        let mut bytes = [0; size_of::<usize>()];
        crate::kernel32::memory::read_guest_io_bytes(anim.cast(), &mut bytes).ok()?;
        let vtbl = usize::from_le_bytes(bytes);
        if vtbl == anim_vtbl() as usize || vtbl == 0
            || !crate::kernel32::memory::guest_io_accessible(vtbl, 3 * size_of::<usize>(), false)
        {
            return None;
        }
        ComPtr::retain(anim).map(|p| Self::External { _retained: p })
    }

    fn local(&self) -> Option<Arc<AnimationInner>> {
        match self {
            Self::Local(addr) => unsafe { ANIMATIONS.pin(*addr as PAnim) },
            Self::External { .. } => None,
        }
    }
}

impl Drop for AnimationRef {
    fn drop(&mut self) {
        if let Self::Local(addr) = self {
            unsafe { anim_release(*addr as PAnim); }
        }
    }
}

#[derive(Default)]
struct AnimatableProp {
    value: f32,
    anim: Option<AnimationRef>,
}

impl AnimatableProp {
    fn set_scalar(&mut self, v: f32) -> Option<AnimationRef> {
        self.value = v;
        self.anim.take()
    }

    fn set_anim(&mut self, cp: AnimationRef) -> Option<AnimationRef> {
        self.anim.replace(cp)
    }
}

struct TransformState {
    props: Vec<AnimatableProp>,
    matrix2d: D2D_MATRIX_3X2_F,
    matrix3d: D3DMATRIX,
    _children: Vec<ComPtr>,
    extra_transform: Option<ComPtr>,
}

struct TransformInner {
    iids: &'static [Guid],
    state: Mutex<TransformState>,
}

type PTransform = *mut ComObj<TransformInner>;

unsafe extern "win64" fn xform_qi(
    this: PTransform,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, ComObj::inner(this).iids)
}

unsafe fn xform_set_prop_anim(this: PTransform, idx: usize, anim: *mut c_void) -> HRESULT {
    if this.is_null() || anim.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = AnimationRef::retain(anim) else {
        return E_INVALIDARG;
    };
    let mut incoming = Some(cp);
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.props.get_mut(idx) else {
            drop(st);
            drop(incoming);
            return E_INVALIDARG;
        };
        p.set_anim(incoming.take().unwrap())
    };
    drop(old);
    S_OK
}

unsafe fn xform_set_prop_f32(this: PTransform, idx: usize, val: f32) -> HRESULT {
    if this.is_null() || !val.is_finite() {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.props.get_mut(idx) else {
            return E_INVALIDARG;
        };
        p.set_scalar(val)
    };
    drop(old);
    S_OK
}

macro_rules! prop_slot_fns {
    ($anim_fn:ident, $f32_fn:ident, $idx:expr) => {
        unsafe extern "win64" fn $anim_fn(this: PTransform, anim: *mut c_void) -> HRESULT {
            xform_set_prop_anim(this, $idx, anim)
        }
        unsafe extern "win64" fn $f32_fn(this: PTransform, val: f32) -> HRESULT {
            xform_set_prop_f32(this, $idx, val)
        }
        crate::win64_bridge!(fn $f32_fn(PTransform, f32) -> HRESULT);
    };
}

prop_slot_fns!(xp_anim_0, xp_f32_0, 0);
prop_slot_fns!(xp_anim_1, xp_f32_1, 1);
prop_slot_fns!(xp_anim_2, xp_f32_2, 2);
prop_slot_fns!(xp_anim_3, xp_f32_3, 3);
prop_slot_fns!(xp_anim_4, xp_f32_4, 4);
prop_slot_fns!(xp_anim_5, xp_f32_5, 5);
prop_slot_fns!(xp_anim_6, xp_f32_6, 6);
prop_slot_fns!(xp_anim_7, xp_f32_7, 7);
prop_slot_fns!(xp_anim_8, xp_f32_8, 8);
prop_slot_fns!(xp_anim_9, xp_f32_9, 9);
prop_slot_fns!(xp_anim_10, xp_f32_10, 10);
prop_slot_fns!(xp_anim_11, xp_f32_11, 11);

unsafe extern "win64" fn xform_set_matrix2d(
    this: PTransform,
    matrix: *const D2D_MATRIX_3X2_F,
) -> HRESULT {
    if this.is_null() || matrix.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).matrix2d =
        matrix.read_unaligned();
    S_OK
}

unsafe extern "win64" fn xform_set_matrix2d_elem_anim(
    this: PTransform,
    row: i32,
    col: i32,
    anim: *mut c_void,
) -> HRESULT {
    if this.is_null() || !(0..3).contains(&row) || !(0..2).contains(&col) || anim.is_null() {
        return E_INVALIDARG;
    }
    xform_set_prop_anim(this, (row * 2 + col) as usize, anim)
}

unsafe extern "win64" fn xform_set_matrix2d_elem_f32(
    this: PTransform,
    row: i32,
    col: i32,
    val: f32,
) -> HRESULT {
    if this.is_null() || !(0..3).contains(&row) || !(0..2).contains(&col) || !val.is_finite() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    match (row, col) {
        (0, 0) => st.matrix2d.m11 = val,
        (0, 1) => st.matrix2d.m12 = val,
        (1, 0) => st.matrix2d.m21 = val,
        (1, 1) => st.matrix2d.m22 = val,
        (2, 0) => st.matrix2d.dx = val,
        (2, 1) => st.matrix2d.dy = val,
        _ => return E_INVALIDARG,
    }
    S_OK
}
crate::win64_bridge!(fn xform_set_matrix2d_elem_f32(PTransform, i32, i32, f32) -> HRESULT);

unsafe extern "win64" fn xform_set_matrix3d(
    this: PTransform,
    matrix: *const D3DMATRIX,
) -> HRESULT {
    if this.is_null() || matrix.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).matrix3d =
        matrix.read_unaligned();
    S_OK
}

unsafe extern "win64" fn xform_set_matrix3d_elem_anim(
    this: PTransform,
    row: i32,
    col: i32,
    anim: *mut c_void,
) -> HRESULT {
    if this.is_null() || !(0..4).contains(&row) || !(0..4).contains(&col) || anim.is_null() {
        return E_INVALIDARG;
    }
    xform_set_prop_anim(this, (row * 4 + col) as usize, anim)
}

unsafe extern "win64" fn xform_set_matrix3d_elem_f32(
    this: PTransform,
    row: i32,
    col: i32,
    val: f32,
) -> HRESULT {
    if this.is_null() || !(0..4).contains(&row) || !(0..4).contains(&col) || !val.is_finite() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.matrix3d.m[row as usize][col as usize] = val;
    S_OK
}
crate::win64_bridge!(fn xform_set_matrix3d_elem_f32(PTransform, i32, i32, f32) -> HRESULT);

unsafe extern "win64" fn effect_group_set_transform3d(
    this: PTransform,
    xform: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = if xform.is_null() { None } else { ComPtr::retain(xform) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.extra_transform, retained)
    };
    drop(old);
    S_OK
}

fn make_prop_obj(
    vtbl: *const usize,
    iids: &'static [Guid],
    prop_count: usize,
    children: Vec<ComPtr>,
) -> PTransform {
    let mut props = Vec::with_capacity(prop_count);
    for _ in 0..prop_count {
        props.push(AnimatableProp::default());
    }
    ComObj::new(
        vtbl,
        TransformInner {
            iids,
            state: Mutex::new(TransformState {
                props,
                matrix2d: D2D_MATRIX_3X2_F::IDENTITY,
                matrix3d: D3DMATRIX::IDENTITY,
                _children: children,
                extra_transform: None,
            }),
        },
    )
}

fn translate_2d_vtbl() -> *const usize {
    static V: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xp_anim_0 as *const () as usize,
            crate::bridge_entry!(xp_f32_0) as usize,
            xp_anim_1 as *const () as usize,
            crate::bridge_entry!(xp_f32_1) as usize,
        ]
    })
}

fn scale_or_skew_2d_vtbl() -> *const usize {
    static V: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xp_anim_0 as *const () as usize,
            crate::bridge_entry!(xp_f32_0) as usize,
            xp_anim_1 as *const () as usize,
            crate::bridge_entry!(xp_f32_1) as usize,
            xp_anim_2 as *const () as usize,
            crate::bridge_entry!(xp_f32_2) as usize,
            xp_anim_3 as *const () as usize,
            crate::bridge_entry!(xp_f32_3) as usize,
        ]
    })
}

fn rotate_2d_or_translate_3d_vtbl() -> *const usize {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xp_anim_0 as *const () as usize,
            crate::bridge_entry!(xp_f32_0) as usize,
            xp_anim_1 as *const () as usize,
            crate::bridge_entry!(xp_f32_1) as usize,
            xp_anim_2 as *const () as usize,
            crate::bridge_entry!(xp_f32_2) as usize,
        ]
    })
}

fn matrix_2d_vtbl() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xform_set_matrix2d as *const () as usize,
            xform_set_matrix2d_elem_anim as *const () as usize,
            crate::bridge_entry!(xform_set_matrix2d_elem_f32) as usize,
        ]
    })
}

fn transform_group_vtbl() -> *const usize {
    static V: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
        ]
    })
}

fn scale_3d_vtbl() -> *const usize {
    static V: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xp_anim_0 as *const () as usize,
            crate::bridge_entry!(xp_f32_0) as usize,
            xp_anim_1 as *const () as usize,
            crate::bridge_entry!(xp_f32_1) as usize,
            xp_anim_2 as *const () as usize,
            crate::bridge_entry!(xp_f32_2) as usize,
            xp_anim_3 as *const () as usize,
            crate::bridge_entry!(xp_f32_3) as usize,
            xp_anim_4 as *const () as usize,
            crate::bridge_entry!(xp_f32_4) as usize,
            xp_anim_5 as *const () as usize,
            crate::bridge_entry!(xp_f32_5) as usize,
        ]
    })
}

fn rotate_3d_vtbl() -> *const usize {
    static V: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xp_anim_0 as *const () as usize,
            crate::bridge_entry!(xp_f32_0) as usize,
            xp_anim_1 as *const () as usize,
            crate::bridge_entry!(xp_f32_1) as usize,
            xp_anim_2 as *const () as usize,
            crate::bridge_entry!(xp_f32_2) as usize,
            xp_anim_3 as *const () as usize,
            crate::bridge_entry!(xp_f32_3) as usize,
            xp_anim_4 as *const () as usize,
            crate::bridge_entry!(xp_f32_4) as usize,
            xp_anim_5 as *const () as usize,
            crate::bridge_entry!(xp_f32_5) as usize,
            xp_anim_6 as *const () as usize,
            crate::bridge_entry!(xp_f32_6) as usize,
        ]
    })
}

fn matrix_3d_vtbl() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xform_set_matrix3d as *const () as usize,
            xform_set_matrix3d_elem_anim as *const () as usize,
            crate::bridge_entry!(xform_set_matrix3d_elem_f32) as usize,
        ]
    })
}

fn effect_group_vtbl() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xp_anim_0 as *const () as usize,
            crate::bridge_entry!(xp_f32_0) as usize,
            effect_group_set_transform3d as *const () as usize,
        ]
    })
}

fn rect_clip_vtbl() -> *const usize {
    static V: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            xform_qi as *const () as usize,
            com_add_ref::<TransformInner> as *const () as usize,
            com_release::<TransformInner> as *const () as usize,
            xp_anim_0 as *const () as usize,
            crate::bridge_entry!(xp_f32_0) as usize,
            xp_anim_1 as *const () as usize,
            crate::bridge_entry!(xp_f32_1) as usize,
            xp_anim_2 as *const () as usize,
            crate::bridge_entry!(xp_f32_2) as usize,
            xp_anim_3 as *const () as usize,
            crate::bridge_entry!(xp_f32_3) as usize,
            xp_anim_4 as *const () as usize,
            crate::bridge_entry!(xp_f32_4) as usize,
            xp_anim_5 as *const () as usize,
            crate::bridge_entry!(xp_f32_5) as usize,
            xp_anim_6 as *const () as usize,
            crate::bridge_entry!(xp_f32_6) as usize,
            xp_anim_7 as *const () as usize,
            crate::bridge_entry!(xp_f32_7) as usize,
            xp_anim_8 as *const () as usize,
            crate::bridge_entry!(xp_f32_8) as usize,
            xp_anim_9 as *const () as usize,
            crate::bridge_entry!(xp_f32_9) as usize,
            xp_anim_10 as *const () as usize,
            crate::bridge_entry!(xp_f32_10) as usize,
            xp_anim_11 as *const () as usize,
            crate::bridge_entry!(xp_f32_11) as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDCompositionFilterEffect (IDCompositionDevice3 effects)
// ---------------------------------------------------------------------------

struct FilterEffectInner {
    iid: Guid,
    inputs: Mutex<Vec<Option<ComPtr>>>,
    params: Mutex<[f32; 20]>,
    modes: Mutex<[u32; 8]>,
}

type PFilterEffect = *mut ComObj<FilterEffectInner>;

unsafe extern "win64" fn filter_qi(
    this: PFilterEffect,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let iid = ComObj::inner(this).iid;
    qi_helper(this, riid, ppv, &[IID_IDCompositionEffect, IID_IDCompositionFilterEffect, iid])
}

unsafe extern "win64" fn filter_set_input(
    this: PFilterEffect,
    index: u32,
    input: *mut c_void,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || index > 16 {
        return E_INVALIDARG;
    }
    let retained = if input.is_null() { None } else { ComPtr::retain(input) };
    let old = {
        let mut ins = ComObj::inner(this).inputs.lock().unwrap_or_else(|e| e.into_inner());
        let idx = index as usize;
        if ins.len() <= idx {
            ins.resize_with(idx + 1, || None);
        }
        std::mem::replace(&mut ins[idx], retained)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn filter_set_u32(this: PFilterEffect, v: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).modes.lock().unwrap_or_else(|e| e.into_inner())[0] = v;
    S_OK
}

unsafe extern "win64" fn filter_set_anim(this: PFilterEffect, anim: *mut c_void) -> HRESULT {
    if this.is_null() || anim.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn filter_set_f32(this: PFilterEffect, v: f32) -> HRESULT {
    if this.is_null() || !v.is_finite() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).params.lock().unwrap_or_else(|e| e.into_inner())[0] = v;
    S_OK
}
crate::win64_bridge!(fn filter_set_f32(PFilterEffect, f32) -> HRESULT);

unsafe extern "win64" fn filter_set_ptr(this: PFilterEffect, ptr: *const c_void) -> HRESULT {
    if this.is_null() || ptr.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn filter_set_elem_anim(
    this: PFilterEffect,
    _a: i32,
    _b: i32,
    anim: *mut c_void,
) -> HRESULT {
    if this.is_null() || anim.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn filter_set_elem_f32(
    this: PFilterEffect,
    _a: i32,
    _b: i32,
    v: f32,
) -> HRESULT {
    if this.is_null() || !v.is_finite() {
        return E_INVALIDARG;
    }
    S_OK
}
crate::win64_bridge!(fn filter_set_elem_f32(PFilterEffect, i32, i32, f32) -> HRESULT);

unsafe extern "win64" fn filter_set_idx_anim(
    this: PFilterEffect,
    _idx: u32,
    anim: *mut c_void,
) -> HRESULT {
    if this.is_null() || anim.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn filter_set_idx_f32(
    this: PFilterEffect,
    _idx: u32,
    v: f32,
) -> HRESULT {
    if this.is_null() || !v.is_finite() {
        return E_INVALIDARG;
    }
    S_OK
}
crate::win64_bridge!(fn filter_set_idx_f32(PFilterEffect, u32, f32) -> HRESULT);

unsafe extern "win64" fn filter_set_table(
    this: PFilterEffect,
    vals: *const f32,
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && vals.is_null()) {
        return E_INVALIDARG;
    }
    S_OK
}

fn new_filter_effect(iid: Guid, vtbl: *const usize) -> PFilterEffect {
    ComObj::new(
        vtbl,
        FilterEffectInner {
            iid,
            inputs: Mutex::new(Vec::new()),
            params: Mutex::new([0.0; 20]),
            modes: Mutex::new([0; 8]),
        },
    )
}

fn gaussian_blur_vtbl() -> *const usize {
    static V: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_u32 as *const () as usize,
        ]
    })
}

fn brightness_vtbl() -> *const usize {
    static V: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
        ]
    })
}

fn color_matrix_vtbl() -> *const usize {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_elem_anim as *const () as usize,
            crate::bridge_entry!(filter_set_elem_f32) as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
        ]
    })
}

fn shadow_vtbl() -> *const usize {
    static V: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_ptr as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
        ]
    })
}

fn single_scalar_effect_vtbl() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
        ]
    })
}

fn turbulence_vtbl() -> *const usize {
    static V: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
        ]
    })
}

fn linear_transfer_vtbl() -> *const usize {
    static V: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_u32 as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_u32 as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_u32 as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
        ]
    })
}

fn table_transfer_vtbl() -> *const usize {
    static V: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_table as *const () as usize,
            filter_set_table as *const () as usize,
            filter_set_table as *const () as usize,
            filter_set_table as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_idx_anim as *const () as usize,
            crate::bridge_entry!(filter_set_idx_f32) as usize,
            filter_set_idx_anim as *const () as usize,
            crate::bridge_entry!(filter_set_idx_f32) as usize,
            filter_set_idx_anim as *const () as usize,
            crate::bridge_entry!(filter_set_idx_f32) as usize,
            filter_set_idx_anim as *const () as usize,
            crate::bridge_entry!(filter_set_idx_f32) as usize,
        ]
    })
}

fn mode_only_effect_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_u32 as *const () as usize,
        ]
    })
}

fn arithmetic_composite_vtbl() -> *const usize {
    static V: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
        ]
    })
}

fn affine_2d_effect_vtbl() -> *const usize {
    static V: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            filter_qi as *const () as usize,
            com_add_ref::<FilterEffectInner> as *const () as usize,
            com_release::<FilterEffectInner> as *const () as usize,
            filter_set_input as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_u32 as *const () as usize,
            filter_set_ptr as *const () as usize,
            filter_set_elem_anim as *const () as usize,
            crate::bridge_entry!(filter_set_elem_f32) as usize,
            filter_set_anim as *const () as usize,
            crate::bridge_entry!(filter_set_f32) as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDCompositionSurface / IDCompositionVirtualSurface / SurfaceFactory
// ---------------------------------------------------------------------------

struct SurfaceState {
    width: u32,
    height: u32,
    _pixel_format: u32,
    _alpha_mode: u32,
    is_virtual: bool,
    drawing: bool,
    suspended: bool,
    _source_handle_id: Option<u64>,
    _source_hwnd: Option<usize>,
}

struct SurfaceInner {
    state: Mutex<SurfaceState>,
}

type PSurface = *mut ComObj<SurfaceInner>;

unsafe extern "win64" fn surf_qi(
    this: PSurface,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    let is_virt = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).is_virtual;
    if is_virt {
        qi_helper(this, riid, ppv, &[IID_IDCompositionSurface, IID_IDCompositionVirtualSurface])
    } else {
        qi_helper(this, riid, ppv, &[IID_IDCompositionSurface])
    }
}

unsafe extern "win64" fn surf_begin_draw(
    this: PSurface,
    update_rect: *const crate::user32::RECT,
    riid: *const Guid,
    update_object: *mut *mut c_void,
    update_offset: *mut crate::user32::POINT,
) -> HRESULT {
    if update_object.is_null() || update_offset.is_null() {
        return E_POINTER;
    }
    write_null_out(update_object);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(_iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.drawing {
        return E_FAIL;
    }
    let (ox, oy) = if update_rect.is_null() {
        (0, 0)
    } else {
        let r = update_rect.read_unaligned();
        if r.left < 0
            || r.top < 0
            || r.right <= r.left
            || r.bottom <= r.top
            || (r.right as u32) > st.width
            || (r.bottom as u32) > st.height
        {
            return E_INVALIDARG;
        }
        (r.left, r.top)
    };
    update_offset.write_unaligned(crate::user32::POINT { x: ox, y: oy });
    // Direct2D / DXGI surface interop is not directly attached to a live DXGI device here.
    st.drawing = false;
    E_NOINTERFACE
}

unsafe extern "win64" fn surf_end_draw(this: PSurface) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.drawing {
        return E_FAIL;
    }
    st.drawing = false;
    st.suspended = false;
    S_OK
}

unsafe extern "win64" fn surf_suspend_draw(this: PSurface) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.drawing || st.suspended {
        return E_FAIL;
    }
    st.suspended = true;
    S_OK
}

unsafe extern "win64" fn surf_resume_draw(this: PSurface) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.drawing || !st.suspended {
        return E_FAIL;
    }
    st.suspended = false;
    S_OK
}

unsafe extern "win64" fn surf_scroll(
    this: PSurface,
    _scroll_rect: *const crate::user32::RECT,
    _clip_rect: *const crate::user32::RECT,
    _offset_x: i32,
    _offset_y: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn surf_resize(this: PSurface, width: u32, height: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.width = width;
    st.height = height;
    S_OK
}

unsafe extern "win64" fn surf_trim(
    this: PSurface,
    rects: *const crate::user32::RECT,
    count: u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && rects.is_null()) {
        return E_INVALIDARG;
    }
    S_OK
}

fn surface_vtbl() -> *const usize {
    static V: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            surf_qi as *const () as usize,
            com_add_ref::<SurfaceInner> as *const () as usize,
            com_release::<SurfaceInner> as *const () as usize,
            surf_begin_draw as *const () as usize,
            surf_end_draw as *const () as usize,
            surf_suspend_draw as *const () as usize,
            surf_resume_draw as *const () as usize,
            surf_scroll as *const () as usize,
            surf_resize as *const () as usize,
            surf_trim as *const () as usize,
        ]
    })
}

fn new_surface(
    width: u32,
    height: u32,
    pixel_format: u32,
    alpha_mode: u32,
    is_virtual: bool,
    source_handle_id: Option<u64>,
    source_hwnd: Option<usize>,
) -> PSurface {
    ComObj::new(
        surface_vtbl(),
        SurfaceInner {
            state: Mutex::new(SurfaceState {
                width,
                height,
                _pixel_format: pixel_format,
                _alpha_mode: alpha_mode,
                is_virtual,
                drawing: false,
                suspended: false,
                _source_handle_id: source_handle_id,
                _source_hwnd: source_hwnd,
            }),
        },
    )
}

struct SurfaceFactoryInner {
    _rendering_device: Option<ComPtr>,
}
type PSurfaceFactory = *mut ComObj<SurfaceFactoryInner>;

unsafe extern "win64" fn sfac_qi(
    this: PSurfaceFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDCompositionSurfaceFactory])
}

unsafe extern "win64" fn sfac_create_surface(
    this: PSurfaceFactory,
    width: u32,
    height: u32,
    pixel_format: u32,
    alpha_mode: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() || width == 0 || height == 0 {
        return E_INVALIDARG;
    }
    out.write_unaligned(
        new_surface(width, height, pixel_format, alpha_mode, false, None, None) as *mut c_void,
    );
    S_OK
}

unsafe extern "win64" fn sfac_create_virtual_surface(
    this: PSurfaceFactory,
    width: u32,
    height: u32,
    pixel_format: u32,
    alpha_mode: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(
        new_surface(width, height, pixel_format, alpha_mode, true, None, None) as *mut c_void,
    );
    S_OK
}

fn surface_factory_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            sfac_qi as *const () as usize,
            com_add_ref::<SurfaceFactoryInner> as *const () as usize,
            com_release::<SurfaceFactoryInner> as *const () as usize,
            sfac_create_surface as *const () as usize,
            sfac_create_virtual_surface as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDCompositionVisual / IDCompositionVisual2 (22 slots, MSVC reversed overloads)
// ---------------------------------------------------------------------------

struct VisualState {
    shared_handle: Option<usize>,
    offset_x: AnimatableProp,
    offset_y: AnimatableProp,
    transform_matrix: D2D_MATRIX_3X2_F,
    transform_obj: Option<ComPtr>,
    transform_parent: Option<ComPtr>,
    effect: Option<ComPtr>,
    interpolation_mode: u32,
    border_mode: u32,
    clip_rect: Option<D2D_RECT_F>,
    clip_obj: Option<ComPtr>,
    content: Option<ComPtr>,
    children: Vec<ComPtr>,
    composite_mode: u32,
    opacity_mode: u32,
    backface_visibility: u32,
    mouse_wheel_hwnd: Option<(usize, bool)>,
    mouse_drag_hwnd: Option<(usize, bool)>,
}

struct VisualInner {
    state: Arc<Mutex<VisualState>>,
}

type PVisual = *mut ComObj<VisualInner>;

unsafe extern "win64" fn vis_qi(
    this: PVisual,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDCompositionVisual, IID_IDCompositionVisual2])
}

// Slot 3: SetOffsetX(IDCompositionAnimation*)  [MSVC reversed overload #2]
unsafe extern "win64" fn vis_set_offset_x_anim(this: PVisual, anim: *mut c_void) -> HRESULT {
    if this.is_null() || anim.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = AnimationRef::retain(anim) else {
        return E_INVALIDARG;
    };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.offset_x.set_anim(cp)
    };
    drop(old);
    S_OK
}

// Slot 4: SetOffsetX(float)  [MSVC reversed overload #1]
unsafe extern "win64" fn vis_set_offset_x_f32(this: PVisual, offset_x: f32) -> HRESULT {
    if this.is_null() || !offset_x.is_finite() {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.offset_x.set_scalar(offset_x)
    };
    drop(old);
    S_OK
}
crate::win64_bridge!(fn vis_set_offset_x_f32(PVisual, f32) -> HRESULT);

// Slot 5: SetOffsetY(IDCompositionAnimation*)
unsafe extern "win64" fn vis_set_offset_y_anim(this: PVisual, anim: *mut c_void) -> HRESULT {
    if this.is_null() || anim.is_null() {
        return E_INVALIDARG;
    }
    let Some(cp) = AnimationRef::retain(anim) else {
        return E_INVALIDARG;
    };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.offset_y.set_anim(cp)
    };
    drop(old);
    S_OK
}

// Slot 6: SetOffsetY(float)
unsafe extern "win64" fn vis_set_offset_y_f32(this: PVisual, offset_y: f32) -> HRESULT {
    if this.is_null() || !offset_y.is_finite() {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.offset_y.set_scalar(offset_y)
    };
    drop(old);
    S_OK
}
crate::win64_bridge!(fn vis_set_offset_y_f32(PVisual, f32) -> HRESULT);

// Slot 7: SetTransform(IDCompositionTransform*)
unsafe extern "win64" fn vis_set_transform_obj(this: PVisual, xform: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = if xform.is_null() { None } else { ComPtr::retain(xform) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.transform_obj, retained)
    };
    drop(old);
    S_OK
}

// Slot 8: SetTransform(const D2D_MATRIX_3X2_F&)
unsafe extern "win64" fn vis_set_transform_mat(
    this: PVisual,
    matrix: *const D2D_MATRIX_3X2_F,
) -> HRESULT {
    if this.is_null() || matrix.is_null() {
        return E_INVALIDARG;
    }
    let m = matrix.read_unaligned();
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.transform_matrix = m;
        st.transform_obj.take()
    };
    drop(old);
    S_OK
}

// Slot 9: SetTransformParent
unsafe extern "win64" fn vis_set_transform_parent(this: PVisual, parent: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = if parent.is_null() { None } else { ComPtr::retain(parent) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.transform_parent, retained)
    };
    drop(old);
    S_OK
}

// Slot 10: SetEffect
unsafe extern "win64" fn vis_set_effect(this: PVisual, effect: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = if effect.is_null() { None } else { ComPtr::retain(effect) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.effect, retained)
    };
    drop(old);
    S_OK
}

// Slot 11: SetBitmapInterpolationMode
unsafe extern "win64" fn vis_set_interp_mode(this: PVisual, mode: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).interpolation_mode = mode;
    S_OK
}

// Slot 12: SetBorderMode
unsafe extern "win64" fn vis_set_border_mode(this: PVisual, mode: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).border_mode = mode;
    S_OK
}

// Slot 13: SetClip(IDCompositionClip*)
unsafe extern "win64" fn vis_set_clip_obj(this: PVisual, clip: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = if clip.is_null() { None } else { ComPtr::retain(clip) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.clip_rect = None;
        std::mem::replace(&mut st.clip_obj, retained)
    };
    drop(old);
    S_OK
}

// Slot 14: SetClip(const D2D_RECT_F&)
unsafe extern "win64" fn vis_set_clip_rect(this: PVisual, rect: *const D2D_RECT_F) -> HRESULT {
    if this.is_null() || rect.is_null() {
        return E_INVALIDARG;
    }
    let r = rect.read_unaligned();
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.clip_rect = Some(r);
        st.clip_obj.take()
    };
    drop(old);
    S_OK
}

// Slot 15: SetContent
unsafe extern "win64" fn vis_set_content(this: PVisual, content: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = if content.is_null() { None } else { ComPtr::retain(content) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.shared_handle = None;
        std::mem::replace(&mut st.content, retained)
    };
    drop(old);
    S_OK
}

// Slot 16: AddVisual
unsafe extern "win64" fn vis_add_visual(
    this: PVisual,
    visual: *mut c_void,
    insert_above: BOOL,
    reference_visual: *mut c_void,
) -> HRESULT {
    if this.is_null() || visual.is_null() || visual == (this as *mut c_void) {
        return E_INVALIDARG;
    }
    if reference_visual == visual {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(visual) else {
        return E_INVALIDARG;
    };
    let mut incoming = Some(cp);
    let hr = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.children.iter().any(|c| c.as_ptr() == visual) {
            E_INVALIDARG
        } else {
            let pos = if reference_visual.is_null() {
                Some(if insert_above != FALSE { st.children.len() } else { 0 })
            } else {
                st.children
                    .iter()
                    .position(|c| c.as_ptr() == reference_visual)
                    .map(|idx| if insert_above != FALSE { idx + 1 } else { idx })
            };
            if let Some(pos) = pos {
                st.children.insert(pos, incoming.take().unwrap());
                S_OK
            } else {
                E_INVALIDARG
            }
        }
    };
    drop(incoming);
    hr
}

// Slot 17: RemoveVisual
unsafe extern "win64" fn vis_remove_visual(this: PVisual, visual: *mut c_void) -> HRESULT {
    if this.is_null() || visual.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(idx) = st.children.iter().position(|c| c.as_ptr() == visual) else {
            return E_INVALIDARG;
        };
        st.children.remove(idx)
    };
    drop(removed);
    S_OK
}

// Slot 18: RemoveAllVisuals
unsafe extern "win64" fn vis_remove_all_visuals(this: PVisual) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut st.children)
    };
    drop(removed);
    S_OK
}

// Slot 19: SetCompositeMode
unsafe extern "win64" fn vis_set_composite_mode(this: PVisual, mode: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).composite_mode = mode;
    S_OK
}

// Slot 20: IDCompositionVisual2::SetOpacityMode
unsafe extern "win64" fn vis_set_opacity_mode(this: PVisual, mode: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).opacity_mode = mode;
    S_OK
}

// Slot 21: IDCompositionVisual2::SetBackFaceVisibility
unsafe extern "win64" fn vis_set_backface_visibility(this: PVisual, vis: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backface_visibility = vis;
    S_OK
}

fn visual_vtbl() -> *const usize {
    static V: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            vis_qi as *const () as usize,
            com_add_ref::<VisualInner> as *const () as usize,
            com_release::<VisualInner> as *const () as usize,
            vis_set_offset_x_anim as *const () as usize,
            crate::bridge_entry!(vis_set_offset_x_f32) as usize,
            vis_set_offset_y_anim as *const () as usize,
            crate::bridge_entry!(vis_set_offset_y_f32) as usize,
            vis_set_transform_obj as *const () as usize,
            vis_set_transform_mat as *const () as usize,
            vis_set_transform_parent as *const () as usize,
            vis_set_effect as *const () as usize,
            vis_set_interp_mode as *const () as usize,
            vis_set_border_mode as *const () as usize,
            vis_set_clip_obj as *const () as usize,
            vis_set_clip_rect as *const () as usize,
            vis_set_content as *const () as usize,
            vis_add_visual as *const () as usize,
            vis_remove_visual as *const () as usize,
            vis_remove_all_visuals as *const () as usize,
            vis_set_composite_mode as *const () as usize,
            vis_set_opacity_mode as *const () as usize,
            vis_set_backface_visibility as *const () as usize,
        ]
    })
}

fn new_visual() -> PVisual {
    ComObj::new(
        visual_vtbl(),
        VisualInner {
            state: Arc::new(Mutex::new(VisualState {
                shared_handle: None,
                offset_x: AnimatableProp::default(),
                offset_y: AnimatableProp::default(),
                transform_matrix: D2D_MATRIX_3X2_F::IDENTITY,
                transform_obj: None,
                transform_parent: None,
                effect: None,
                interpolation_mode: 0xFFFF_FFFF,
                border_mode: 0xFFFF_FFFF,
                clip_rect: None,
                clip_obj: None,
                content: None,
                children: Vec::new(),
                composite_mode: 0xFFFF_FFFF,
                opacity_mode: 0xFFFF_FFFF,
                backface_visibility: 0xFFFF_FFFF,
                mouse_wheel_hwnd: None,
                mouse_drag_hwnd: None,
            })),
        },
    )
}

// ---------------------------------------------------------------------------
// IDCompositionTarget (4 slots)
// ---------------------------------------------------------------------------

struct TargetInner {
    hwnd: usize,
    topmost: bool,
    root: Mutex<Option<ComPtr>>,
}

type PTarget = *mut ComObj<TargetInner>;

unsafe extern "win64" fn target_qi(
    this: PTarget,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDCompositionTarget])
}

unsafe extern "win64" fn target_set_root(this: PTarget, visual: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = if visual.is_null() { None } else { ComPtr::retain(visual) };
    let old = {
        let mut guard = ComObj::inner(this).root.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, retained)
    };
    drop(old);
    S_OK
}

fn target_vtbl() -> *const usize {
    static V: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            target_qi as *const () as usize,
            com_add_ref::<TargetInner> as *const () as usize,
            com_release::<TargetInner> as *const () as usize,
            target_set_root as *const () as usize,
        ]
    })
}

fn new_target(hwnd: HWND, topmost: bool) -> PTarget {
    ComObj::new(
        target_vtbl(),
        TargetInner { hwnd: hwnd as usize, topmost, root: Mutex::new(None) },
    )
}

// ---------------------------------------------------------------------------
// Multi-interface IDCompositionDevice / Device2 / DesktopDevice / Device3
// ---------------------------------------------------------------------------

struct DeviceState {
    _rendering_device: Option<ComPtr>,
    commit_count: u64,
    last_commit_qpc: i64,
    targets: Vec<ComPtr>,
}

#[repr(C)]
struct DCompDeviceObj {
    vtbl_dev1: *const usize, // offset 0: IDCompositionDevice (canonical IUnknown)
    vtbl_dev2: *const usize, // offset 8: IDCompositionDevice2 / IDCompositionDesktopDevice
    vtbl_dev3: *const usize, // offset 16: IDCompositionDevice3
    refs: AtomicU32,
    valid: AtomicBool,
    state: Mutex<DeviceState>,
    graph: Arc<shared::Graph>,
}

impl DCompDeviceObj {
    fn new(rendering_device: Option<ComPtr>) -> *mut Self {
        let device = Box::into_raw(Box::new(Self {
            graph: Arc::default(),
            vtbl_dev1: device1_vtbl(),
            vtbl_dev2: device2_vtbl(),
            vtbl_dev3: device3_vtbl(),
            refs: AtomicU32::new(1),
            valid: AtomicBool::new(true),
            state: Mutex::new(DeviceState {
                _rendering_device: rendering_device,
                commit_count: 0,
                last_commit_qpc: qpc_now(),
                targets: Vec::new(),
            }),
        }));
        unsafe { shared::Graph::register(device) };
        device
    }

    unsafe fn from_dev1(p: *mut c_void) -> *mut Self {
        p as *mut Self
    }

    unsafe fn from_dev2(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_dev2)) as *mut Self
    }

    unsafe fn from_dev3(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_dev3)) as *mut Self
    }

    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe fn qi(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let ptr = if iid == IID_IUnknown || iid == IID_IDCompositionDevice {
            &raw mut (*this).vtbl_dev1 as *mut c_void
        } else if iid == IID_IDCompositionDevice2 || iid == IID_IDCompositionDesktopDevice
            || iid == trigger283::IID_IDCompositionDesktopDevicePartner {
            &raw mut (*this).vtbl_dev2 as *mut c_void
        } else if iid == IID_IDCompositionDevice3 {
            &raw mut (*this).vtbl_dev3 as *mut c_void
        } else {
            crate::com::warn_qi_failed_once("IDCompositionDevice", &iid);
            return E_NOINTERFACE;
        };
        Self::add_ref(this);
        ppv.write_unaligned(ptr);
        S_OK
    }
}

fn qpc_now() -> i64 {
    let mut t = 0i64;
    unsafe {
        crate::kernel32::time::QueryPerformanceCounter(&mut t);
    }
    t
}

fn qpc_freq() -> i64 {
    let mut f = 0i64;
    unsafe {
        crate::kernel32::time::QueryPerformanceFrequency(&mut f);
    }
    if f > 0 { f } else { 10_000_000 }
}

fn primary_refresh_hz() -> u32 {
    let ms = crate::macos::display::monitors();
    ms.iter()
        .find(|m| m.primary)
        .or_else(|| ms.first())
        .map(|m| m.refresh_hz.max(1))
        .unwrap_or(60)
}

// Shared device operations called by dev1, dev2/desktop, and dev3 thunks:
unsafe fn dev_commit_impl(dev: *mut DCompDeviceObj) -> HRESULT {
    if dev.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*dev).state.lock().unwrap_or_else(|e| e.into_inner());
    let responses = crate::misc::win32u::pending_composition_responses();
    let commit_qpc = qpc_now();
    if let Err(hr) = (*dev).graph.commit(&st.targets, commit_qpc) {
        return hr;
    }
    st.commit_count += 1;
    st.last_commit_qpc = commit_qpc;
    let target_hwnds: Vec<usize> = st
        .targets
        .iter()
        .map(|t| ComObj::<TargetInner>::inner(t.as_ptr().cast()).hwnd)
        .collect();
    drop(st);
    frames::record_commit_frame(commit_qpc, &target_hwnds, responses);
    crate::misc::gdi32::on_composed_frame();
    S_OK
}

unsafe fn dev_wait_commit_impl(dev: *mut DCompDeviceObj) -> HRESULT {
    if dev.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe fn dev_get_frame_stats_impl(
    dev: *mut DCompDeviceObj,
    out: *mut DCOMPOSITION_FRAME_STATISTICS,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if dev.is_null() {
        return E_INVALIDARG;
    }
    let freq = qpc_freq();
    let hz = primary_refresh_hz();
    let now = qpc_now();
    let last = (*dev).state.lock().unwrap_or_else(|e| e.into_inner()).last_commit_qpc;
    let frame_ticks = (freq / hz as i64).max(1);
    out.write_unaligned(DCOMPOSITION_FRAME_STATISTICS {
        last_frame_time: last,
        current_composition_rate: DXGI_RATIONAL { numerator: hz, denominator: 1 },
        current_time: now,
        time_frequency: freq,
        next_estimated_frame_time: now.saturating_add(frame_ticks),
    });
    S_OK
}

unsafe fn dev_create_target_for_hwnd_impl(
    dev: *mut DCompDeviceObj,
    hwnd: HWND,
    topmost: BOOL,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if dev.is_null() || hwnd.is_null() {
        return E_INVALIDARG;
    }
    let target = new_target(hwnd, topmost != FALSE) as *mut c_void;
    if let Some(cp) = ComPtr::retain(target) {
        (*dev).state.lock().unwrap_or_else(|e| e.into_inner()).targets.push(cp);
    }
    out.write_unaligned(target);
    S_OK
}

unsafe fn dev_create_visual_impl(dev: *mut DCompDeviceObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if dev.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned((*dev).graph.create(None));
    S_OK
}

unsafe fn dev_create_surface_factory_impl(
    dev: *mut DCompDeviceObj,
    rendering_device: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if dev.is_null() || rendering_device.is_null() {
        return E_INVALIDARG;
    }
    let rdev = ComPtr::retain(rendering_device);
    let fac = ComObj::new(surface_factory_vtbl(), SurfaceFactoryInner { _rendering_device: rdev });
    out.write_unaligned(fac as *mut c_void);
    S_OK
}

unsafe fn dev_create_surface_impl(
    dev: *mut DCompDeviceObj,
    w: u32,
    h: u32,
    fmt: u32,
    alpha: u32,
    is_virtual: bool,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if dev.is_null() || (!is_virtual && (w == 0 || h == 0)) {
        return E_INVALIDARG;
    }
    out.write_unaligned(new_surface(w, h, fmt, alpha, is_virtual, None, None) as *mut c_void);
    S_OK
}

unsafe fn dev_create_surface_from_handle_impl(
    dev: *mut DCompDeviceObj,
    handle: HANDLE,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if dev.is_null() || handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return E_INVALIDARG;
    }
    let Some((id, _)) = composition_surface_info(handle) else {
        return E_HANDLE;
    };
    let surf = new_surface(0, 0, 0, 0, false, Some(id), None);
    out.write_unaligned(surf as *mut c_void);
    S_OK
}

unsafe fn dev_create_surface_from_hwnd_impl(
    dev: *mut DCompDeviceObj,
    hwnd: HWND,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if dev.is_null() || hwnd.is_null() {
        return E_INVALIDARG;
    }
    let surf = new_surface(0, 0, 0, 0, false, None, Some(hwnd as usize));
    out.write_unaligned(surf as *mut c_void);
    S_OK
}

const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;

const IIDS_TRANSLATE_2D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionTransform,
    IID_IDCompositionTranslateTransform,
];
const IIDS_SCALE_2D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionTransform,
    IID_IDCompositionScaleTransform,
];
const IIDS_ROTATE_2D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionTransform,
    IID_IDCompositionRotateTransform,
];
const IIDS_SKEW_2D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionTransform,
    IID_IDCompositionSkewTransform,
];
const IIDS_MATRIX_2D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionTransform,
    IID_IDCompositionMatrixTransform,
];
const IIDS_XFORM_GROUP: &[Guid] =
    &[IID_IDCompositionEffect, IID_IDCompositionTransform3D, IID_IDCompositionTransform];
const IIDS_TRANSLATE_3D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionTranslateTransform3D,
];
const IIDS_SCALE_3D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionScaleTransform3D,
];
const IIDS_ROTATE_3D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionRotateTransform3D,
];
const IIDS_MATRIX_3D: &[Guid] = &[
    IID_IDCompositionEffect,
    IID_IDCompositionTransform3D,
    IID_IDCompositionMatrixTransform3D,
];
const IIDS_XFORM_3D_GROUP: &[Guid] = &[IID_IDCompositionEffect, IID_IDCompositionTransform3D];
const IIDS_EFFECT_GROUP: &[Guid] = &[IID_IDCompositionEffect, IID_IDCompositionEffectGroup];
const IIDS_RECT_CLIP: &[Guid] = &[IID_IDCompositionClip, IID_IDCompositionRectangleClip];

unsafe fn dev_create_group_impl(
    dev: *mut DCompDeviceObj,
    transforms: *const *mut c_void,
    count: u32,
    iids: &'static [Guid],
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if dev.is_null() || (count > 0 && transforms.is_null()) {
        return E_INVALIDARG;
    }
    let mut children = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let p = transforms.add(i).read_unaligned();
        if p.is_null() {
            return E_INVALIDARG;
        }
        if let Some(cp) = ComPtr::retain(p) {
            children.push(cp);
        }
    }
    out.write_unaligned(make_prop_obj(transform_group_vtbl(), iids, 0, children) as *mut c_void);
    S_OK
}

macro_rules! dev_iface_thunks {
    ($mod_pfx:ident, $from:ident) => {
        #[allow(dead_code)]
        mod $mod_pfx {
            use super::*;
            pub unsafe extern "win64" fn qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
                DCompDeviceObj::qi(DCompDeviceObj::$from(this), riid, ppv)
            }
            pub unsafe extern "win64" fn add_ref(this: *mut c_void) -> u32 {
                DCompDeviceObj::add_ref(DCompDeviceObj::$from(this))
            }
            pub unsafe extern "win64" fn release(this: *mut c_void) -> u32 {
                DCompDeviceObj::release(DCompDeviceObj::$from(this))
            }
            pub unsafe extern "win64" fn commit(this: *mut c_void) -> HRESULT {
                dev_commit_impl(DCompDeviceObj::$from(this))
            }
            pub unsafe extern "win64" fn wait_commit(this: *mut c_void) -> HRESULT {
                dev_wait_commit_impl(DCompDeviceObj::$from(this))
            }
            pub unsafe extern "win64" fn get_frame_stats(this: *mut c_void, out: *mut DCOMPOSITION_FRAME_STATISTICS) -> HRESULT {
                dev_get_frame_stats_impl(DCompDeviceObj::$from(this), out)
            }
            pub unsafe extern "win64" fn create_target(this: *mut c_void, hwnd: HWND, topmost: BOOL, out: *mut *mut c_void) -> HRESULT {
                dev_create_target_for_hwnd_impl(DCompDeviceObj::$from(this), hwnd, topmost, out)
            }
            pub unsafe extern "win64" fn create_visual(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                dev_create_visual_impl(DCompDeviceObj::$from(this), out)
            }
            pub unsafe extern "win64" fn create_surface_factory(this: *mut c_void, rdev: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                dev_create_surface_factory_impl(DCompDeviceObj::$from(this), rdev, out)
            }
            pub unsafe extern "win64" fn create_surface(this: *mut c_void, w: u32, h: u32, fmt: u32, alpha: u32, out: *mut *mut c_void) -> HRESULT {
                dev_create_surface_impl(DCompDeviceObj::$from(this), w, h, fmt, alpha, false, out)
            }
            pub unsafe extern "win64" fn create_virtual_surface(this: *mut c_void, w: u32, h: u32, fmt: u32, alpha: u32, out: *mut *mut c_void) -> HRESULT {
                dev_create_surface_impl(DCompDeviceObj::$from(this), w, h, fmt, alpha, true, out)
            }
            pub unsafe extern "win64" fn create_surface_from_handle(this: *mut c_void, handle: HANDLE, out: *mut *mut c_void) -> HRESULT {
                dev_create_surface_from_handle_impl(DCompDeviceObj::$from(this), handle, out)
            }
            pub unsafe extern "win64" fn create_surface_from_hwnd(this: *mut c_void, hwnd: HWND, out: *mut *mut c_void) -> HRESULT {
                dev_create_surface_from_hwnd_impl(DCompDeviceObj::$from(this), hwnd, out)
            }
            pub unsafe extern "win64" fn create_translate_2d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(translate_2d_vtbl(), IIDS_TRANSLATE_2D, 2, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_scale_2d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(scale_or_skew_2d_vtbl(), IIDS_SCALE_2D, 4, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_rotate_2d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(rotate_2d_or_translate_3d_vtbl(), IIDS_ROTATE_2D, 3, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_skew_2d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(scale_or_skew_2d_vtbl(), IIDS_SKEW_2D, 4, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_matrix_2d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(matrix_2d_vtbl(), IIDS_MATRIX_2D, 6, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_transform_group(this: *mut c_void, arr: *const *mut c_void, n: u32, out: *mut *mut c_void) -> HRESULT {
                dev_create_group_impl(DCompDeviceObj::$from(this), arr, n, IIDS_XFORM_GROUP, out)
            }
            pub unsafe extern "win64" fn create_translate_3d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(rotate_2d_or_translate_3d_vtbl(), IIDS_TRANSLATE_3D, 3, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_scale_3d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(scale_3d_vtbl(), IIDS_SCALE_3D, 6, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_rotate_3d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(rotate_3d_vtbl(), IIDS_ROTATE_3D, 7, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_matrix_3d(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(matrix_3d_vtbl(), IIDS_MATRIX_3D, 16, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_transform_3d_group(this: *mut c_void, arr: *const *mut c_void, n: u32, out: *mut *mut c_void) -> HRESULT {
                dev_create_group_impl(DCompDeviceObj::$from(this), arr, n, IIDS_XFORM_3D_GROUP, out)
            }
            pub unsafe extern "win64" fn create_effect_group(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(effect_group_vtbl(), IIDS_EFFECT_GROUP, 1, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_rect_clip(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                if out.is_null() { return E_POINTER; }
                out.write_unaligned(make_prop_obj(rect_clip_vtbl(), IIDS_RECT_CLIP, 12, Vec::new()) as *mut c_void);
                S_OK
            }
            pub unsafe extern "win64" fn create_animation(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
                new_animation(this, out)
            }
            pub unsafe extern "win64" fn check_device_state(this: *mut c_void, valid: *mut BOOL) -> HRESULT {
                if valid.is_null() { return E_POINTER; }
                let dev = DCompDeviceObj::$from(this);
                if dev.is_null() {
                    valid.write_unaligned(FALSE);
                    return E_INVALIDARG;
                }
                valid.write_unaligned(if (*dev).valid.load(Ordering::Acquire) { TRUE } else { FALSE });
                S_OK
            }
        }
    };
}

dev_iface_thunks!(dev1, from_dev1);
dev_iface_thunks!(dev2, from_dev2);
dev_iface_thunks!(dev3, from_dev3);

macro_rules! dev3_effect_ctor {
    ($fn_name:ident, $iid:expr, $vtbl:ident) => {
        unsafe extern "win64" fn $fn_name(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            out.write_unaligned(new_filter_effect($iid, $vtbl()) as *mut c_void);
            S_OK
        }
    };
}

dev3_effect_ctor!(dev3_create_gaussian_blur, IID_IDCompositionGaussianBlurEffect, gaussian_blur_vtbl);
dev3_effect_ctor!(dev3_create_brightness, IID_IDCompositionBrightnessEffect, brightness_vtbl);
dev3_effect_ctor!(dev3_create_color_matrix, IID_IDCompositionColorMatrixEffect, color_matrix_vtbl);
dev3_effect_ctor!(dev3_create_shadow, IID_IDCompositionShadowEffect, shadow_vtbl);
dev3_effect_ctor!(dev3_create_hue_rotation, IID_IDCompositionHueRotationEffect, single_scalar_effect_vtbl);
dev3_effect_ctor!(dev3_create_saturation, IID_IDCompositionSaturationEffect, single_scalar_effect_vtbl);
dev3_effect_ctor!(dev3_create_turbulence, IID_IDCompositionTurbulenceEffect, turbulence_vtbl);
dev3_effect_ctor!(dev3_create_linear_transfer, IID_IDCompositionLinearTransferEffect, linear_transfer_vtbl);
dev3_effect_ctor!(dev3_create_table_transfer, IID_IDCompositionTableTransferEffect, table_transfer_vtbl);
dev3_effect_ctor!(dev3_create_composite, IID_IDCompositionCompositeEffect, mode_only_effect_vtbl);
dev3_effect_ctor!(dev3_create_blend, IID_IDCompositionBlendEffect, mode_only_effect_vtbl);
dev3_effect_ctor!(dev3_create_arithmetic_composite, IID_IDCompositionArithmeticCompositeEffect, arithmetic_composite_vtbl);
dev3_effect_ctor!(dev3_create_affine_2d, IID_IDCompositionAffineTransform2DEffect, affine_2d_effect_vtbl);

fn device1_vtbl() -> *const usize {
    static V: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            dev1::qi as *const () as usize,
            dev1::add_ref as *const () as usize,
            dev1::release as *const () as usize,
            dev1::commit as *const () as usize,
            dev1::wait_commit as *const () as usize,
            dev1::get_frame_stats as *const () as usize,
            dev1::create_target as *const () as usize,
            dev1::create_visual as *const () as usize,
            dev1::create_surface as *const () as usize,
            dev1::create_virtual_surface as *const () as usize,
            dev1::create_surface_from_handle as *const () as usize,
            dev1::create_surface_from_hwnd as *const () as usize,
            dev1::create_translate_2d as *const () as usize,
            dev1::create_scale_2d as *const () as usize,
            dev1::create_rotate_2d as *const () as usize,
            dev1::create_skew_2d as *const () as usize,
            dev1::create_matrix_2d as *const () as usize,
            dev1::create_transform_group as *const () as usize,
            dev1::create_translate_3d as *const () as usize,
            dev1::create_scale_3d as *const () as usize,
            dev1::create_rotate_3d as *const () as usize,
            dev1::create_matrix_3d as *const () as usize,
            dev1::create_transform_3d_group as *const () as usize,
            dev1::create_effect_group as *const () as usize,
            dev1::create_rect_clip as *const () as usize,
            dev1::create_animation as *const () as usize,
            dev1::check_device_state as *const () as usize,
        ]
    })
}

fn device2_vtbl() -> *const usize {
    static V: OnceLock<[usize; 30]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            dev2::qi as *const () as usize,
            dev2::add_ref as *const () as usize,
            dev2::release as *const () as usize,
            dev2::commit as *const () as usize,
            dev2::wait_commit as *const () as usize,
            dev2::get_frame_stats as *const () as usize,
            dev2::create_visual as *const () as usize,
            dev2::create_surface_factory as *const () as usize,
            dev2::create_surface as *const () as usize,
            dev2::create_virtual_surface as *const () as usize,
            dev2::create_translate_2d as *const () as usize,
            dev2::create_scale_2d as *const () as usize,
            dev2::create_rotate_2d as *const () as usize,
            dev2::create_skew_2d as *const () as usize,
            dev2::create_matrix_2d as *const () as usize,
            dev2::create_transform_group as *const () as usize,
            dev2::create_translate_3d as *const () as usize,
            dev2::create_scale_3d as *const () as usize,
            dev2::create_rotate_3d as *const () as usize,
            dev2::create_matrix_3d as *const () as usize,
            dev2::create_transform_3d_group as *const () as usize,
            dev2::create_effect_group as *const () as usize,
            dev2::create_rect_clip as *const () as usize,
            dev2::create_animation as *const () as usize,
            // IDCompositionDesktopDevice extension methods:
            dev2::create_target as *const () as usize,
            dev2::create_surface_from_handle as *const () as usize,
            dev2::create_surface_from_hwnd as *const () as usize,
            trigger283::dev2_create_shared_resource as *const () as usize,
            trigger283::dev2_open_shared_resource_handle as *const () as usize,
            trigger283::dev2_open_shared_resource as *const () as usize,
        ]
    })
}

fn device3_vtbl() -> *const usize {
    static V: OnceLock<[usize; 37]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            dev3::qi as *const () as usize,
            dev3::add_ref as *const () as usize,
            dev3::release as *const () as usize,
            dev3::commit as *const () as usize,
            dev3::wait_commit as *const () as usize,
            dev3::get_frame_stats as *const () as usize,
            dev3::create_visual as *const () as usize,
            dev3::create_surface_factory as *const () as usize,
            dev3::create_surface as *const () as usize,
            dev3::create_virtual_surface as *const () as usize,
            dev3::create_translate_2d as *const () as usize,
            dev3::create_scale_2d as *const () as usize,
            dev3::create_rotate_2d as *const () as usize,
            dev3::create_skew_2d as *const () as usize,
            dev3::create_matrix_2d as *const () as usize,
            dev3::create_transform_group as *const () as usize,
            dev3::create_translate_3d as *const () as usize,
            dev3::create_scale_3d as *const () as usize,
            dev3::create_rotate_3d as *const () as usize,
            dev3::create_matrix_3d as *const () as usize,
            dev3::create_transform_3d_group as *const () as usize,
            dev3::create_effect_group as *const () as usize,
            dev3::create_rect_clip as *const () as usize,
            dev3::create_animation as *const () as usize,
            // IDCompositionDevice3 extension methods:
            dev3_create_gaussian_blur as *const () as usize,
            dev3_create_brightness as *const () as usize,
            dev3_create_color_matrix as *const () as usize,
            dev3_create_shadow as *const () as usize,
            dev3_create_hue_rotation as *const () as usize,
            dev3_create_saturation as *const () as usize,
            dev3_create_turbulence as *const () as usize,
            dev3_create_linear_transfer as *const () as usize,
            dev3_create_table_transfer as *const () as usize,
            dev3_create_composite as *const () as usize,
            dev3_create_blend as *const () as usize,
            dev3_create_arithmetic_composite as *const () as usize,
            dev3_create_affine_2d as *const () as usize,
        ]
    })
}

unsafe fn create_device_common(
    rendering_device: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if iid.is_null() {
        return E_POINTER;
    }
    let rdev = if rendering_device.is_null() {
        None
    } else {
        ComPtr::retain(rendering_device)
    };
    let dev = DCompDeviceObj::new(rdev);
    let hr = DCompDeviceObj::qi(dev, iid, out);
    DCompDeviceObj::release(dev);
    hr
}

// ---------------------------------------------------------------------------
// Exported Win64 Entry Points (`dcomp.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DCompositionCreateDevice(
    dxgi_device: *mut c_void,
    iid: *const Guid,
    device: *mut *mut c_void,
) -> HRESULT {
    create_device_common(dxgi_device, iid, device)
}

pub unsafe extern "win64" fn DCompositionCreateDevice2(
    rendering_device: *mut c_void,
    iid: *const Guid,
    device: *mut *mut c_void,
) -> HRESULT {
    create_device_common(rendering_device, iid, device)
}

pub unsafe extern "win64" fn DCompositionCreateDevice3(
    rendering_device: *mut c_void,
    iid: *const Guid,
    device: *mut *mut c_void,
) -> HRESULT {
    create_device_common(rendering_device, iid, device)
}

pub unsafe extern "win64" fn DCompositionCreateSurfaceHandle(
    desired_access: u32,
    _security_attributes: *const c_void,
    surface_handle: *mut HANDLE,
) -> HRESULT {
    use crate::kernel32::memory;
    let out = surface_handle.cast::<u8>();
    let size = std::mem::size_of::<HANDLE>();
    if !memory::guest_io_accessible(out as usize, size, true) {
        return E_INVALIDARG;
    }
    if desired_access == 0 || (desired_access & !0x001F_FFFF) != 0 {
        let _ = memory::write_guest_io_bytes(out, &0usize.to_le_bytes());
        return E_INVALIDARG;
    }
    let id = NEXT_SURFACE_HANDLE_ID.fetch_add(1, Ordering::Relaxed);
    let h = handles::insert(Arc::new(CompositionSurfaceHandle {
        id,
        access: desired_access,
        rate: Mutex::default(),
    }));
    if !memory::guest_io_accessible(out as usize, size, true)
        || memory::write_guest_io_bytes(out, &(h as usize).to_le_bytes()).is_err()
    {
        handles::close(h);
        return E_INVALIDARG;
    }
    S_OK
}

pub unsafe extern "win64" fn DCompositionAttachMouseWheelToHwnd(
    visual: *mut c_void,
    hwnd: HWND,
    enable: BOOL,
) -> HRESULT {
    if visual.is_null() || hwnd.is_null() {
        return E_INVALIDARG;
    }
    if let Some(vis) = ComObj::<VisualInner>::from_iface(visual, visual_vtbl()) {
        vis.inner.state.lock().unwrap_or_else(|e| e.into_inner()).mouse_wheel_hwnd =
            Some((hwnd as usize, enable != FALSE));
        return S_OK;
    }
    E_INVALIDARG
}

pub unsafe extern "win64" fn DCompositionAttachMouseDragToHwnd(
    visual: *mut c_void,
    hwnd: HWND,
    enable: BOOL,
) -> HRESULT {
    if visual.is_null() || hwnd.is_null() {
        return E_INVALIDARG;
    }
    if let Some(vis) = ComObj::<VisualInner>::from_iface(visual, visual_vtbl()) {
        vis.inner.state.lock().unwrap_or_else(|e| e.into_inner()).mouse_drag_hwnd =
            Some((hwnd as usize, enable != FALSE));
        return S_OK;
    }
    E_INVALIDARG
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DwmFlush() -> HRESULT {
    super::dwmapi::DwmFlush()
}

pub unsafe extern "win64" fn DwmEnableMMCSS(enable: BOOL) -> HRESULT {
    super::dwmapi::DwmEnableMMCSS(enable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = *(obj as *const *const usize);
        let addr = *vtbl.add(slot);
        std::mem::transmute_copy(&addr)
    }

    #[test]
    fn dcomp_multi_interface_device_identity_and_frame_stats() {
        unsafe {
            assert_eq!(DCompositionCreateDevice(std::ptr::null_mut(), &IID_IDCompositionDevice, std::ptr::null_mut()), E_POINTER);

            let mut dev1: *mut c_void = std::ptr::null_mut();
            assert_eq!(DCompositionCreateDevice(std::ptr::null_mut(), &IID_IDCompositionDevice, &mut dev1), S_OK);
            assert!(!dev1.is_null());

            // QI to IDCompositionDevice2, IDCompositionDesktopDevice, IDCompositionDevice3.
            let mut dev2: *mut c_void = std::ptr::null_mut();
            let mut desk: *mut c_void = std::ptr::null_mut();
            let mut dev3: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dev1, &IID_IDCompositionDevice2, &mut dev2), S_OK);
            assert_eq!(com_call_qi(dev2, &IID_IDCompositionDesktopDevice, &mut desk), S_OK);
            assert_eq!(com_call_qi(dev1, &IID_IDCompositionDevice3, &mut dev3), S_OK);
            assert_ne!(dev1, dev2);
            assert_ne!(dev2, dev3);
            assert_eq!(dev2, desk);

            // Canonical IUnknown identity across all interfaces.
            let mut u1: *mut c_void = std::ptr::null_mut();
            let mut u2: *mut c_void = std::ptr::null_mut();
            let mut u3: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dev1, &IID_IUnknown, &mut u1), S_OK);
            assert_eq!(com_call_qi(dev2, &IID_IUnknown, &mut u2), S_OK);
            assert_eq!(com_call_qi(dev3, &IID_IUnknown, &mut u3), S_OK);
            assert_eq!(u1, u2);
            assert_eq!(u2, u3);
            com_call_release(u1);
            com_call_release(u2);
            com_call_release(u3);

            // Commit + GetFrameStatistics + CheckDeviceState.
            let commit: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vtbl_fn(dev1, 3);
            let wait_c: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vtbl_fn(dev1, 4);
            let get_stats: unsafe extern "win64" fn(*mut c_void, *mut DCOMPOSITION_FRAME_STATISTICS) -> HRESULT = vtbl_fn(dev1, 5);
            let check_state: unsafe extern "win64" fn(*mut c_void, *mut BOOL) -> HRESULT = vtbl_fn(dev1, 26);

            assert_eq!(commit(dev1), S_OK);
            assert_eq!(wait_c(dev1), S_OK);
            let mut stats = DCOMPOSITION_FRAME_STATISTICS::default();
            assert_eq!(get_stats(dev1, &mut stats), S_OK);
            assert!(stats.time_frequency > 0);
            assert!(stats.current_composition_rate.numerator >= 1);
            assert_eq!(stats.current_composition_rate.denominator, 1);
            assert!(stats.next_estimated_frame_time > stats.current_time);

            let mut valid = FALSE;
            assert_eq!(check_state(dev1, &mut valid), S_OK);
            assert_eq!(valid, TRUE);

            // CreateGaussianBlurEffect on IDCompositionDevice3 (slot 24).
            let create_blur: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev3, 24);
            let mut blur: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_blur(dev3, &mut blur), S_OK);
            assert!(!blur.is_null());
            let mut filt: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(blur, &IID_IDCompositionFilterEffect, &mut filt), S_OK);
            com_call_release(filt);
            com_call_release(blur);

            com_call_release(dev3);
            com_call_release(desk);
            com_call_release(dev2);
            com_call_release(dev1);
        }
    }

    #[test]
    fn dcomp_visual_tree_transforms_surface_handle_and_mouse_hooks() {
        unsafe {
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(DCompositionCreateDevice2(std::ptr::null_mut(), &IID_IDCompositionDesktopDevice, &mut dev), S_OK);

            // DesktopDevice slots: CreateVisual=6, CreateTranslateTransform=10, CreateAnimation=23, CreateTargetForHwnd=24, CreateSurfaceFromHandle=25.
            let create_visual: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 6);
            let create_translate: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 10);
            let create_anim: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 23);
            let create_target: unsafe extern "win64" fn(*mut c_void, HWND, BOOL, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 24);
            let create_from_handle: unsafe extern "win64" fn(*mut c_void, HANDLE, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 25);

            let mut root: *mut c_void = std::ptr::null_mut();
            let mut child1: *mut c_void = std::ptr::null_mut();
            let mut child2: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_visual(dev, &mut root), S_OK);
            assert_eq!(create_visual(dev, &mut child1), S_OK);
            assert_eq!(create_visual(dev, &mut child2), S_OK);

            // Test MSVC reversed overload order: slot 3 = animation, slot 4 = float (bridged).
            let mut anim: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_anim(dev, &mut anim), S_OK);
            let set_off_x_anim: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vtbl_fn(root, 3);
            assert_eq!(set_off_x_anim(root, anim), S_OK);
            assert_eq!(vis_set_offset_x_f32(root as PVisual, 42.5), S_OK);
            {
                let st = ComObj::inner(root as PVisual).state.lock().unwrap();
                assert!((st.offset_x.value - 42.5).abs() < 1e-5);
                assert!(st.offset_x.anim.is_none());
            }

            // Test bridged entry directly on aarch64 (verifying Win64 xmm1 marshaling).
            #[cfg(target_arch = "aarch64")]
            {
                let bridge_fn: unsafe extern "C" fn(
                    u64, u64, u64, u64, u64, u64, u64, u64,
                    u64, u64, u64, u64, u64, u64, u64, u64,
                    f64, f64, f64, f64,
                ) -> HRESULT = vtbl_fn(root, 6); // SetOffsetY(float)
                let y_bits = f64::from_bits(123.25f32.to_bits() as u64);
                assert_eq!(bridge_fn(root as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0.0, y_bits, 0.0, 0.0), S_OK);
                let st = ComObj::inner(root as PVisual).state.lock().unwrap();
                assert!((st.offset_y.value - 123.25).abs() < 1e-5);
            }

            // Transform & Clip.
            let mut tr: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_translate(dev, &mut tr), S_OK);
            let set_xform_obj: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vtbl_fn(root, 7);
            assert_eq!(set_xform_obj(root, tr), S_OK);

            // Visual tree AddVisual / RemoveVisual / RemoveAllVisuals.
            let add_vis: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL, *mut c_void) -> HRESULT = vtbl_fn(root, 16);
            let rem_vis: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vtbl_fn(root, 17);
            let rem_all: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vtbl_fn(root, 18);
            assert_eq!(add_vis(root, root, TRUE, std::ptr::null_mut()), E_INVALIDARG); // self cycle rejected
            assert_eq!(add_vis(root, child1, TRUE, std::ptr::null_mut()), S_OK);
            assert_eq!(add_vis(root, child1, TRUE, std::ptr::null_mut()), E_INVALIDARG); // duplicate rejected
            assert_eq!(add_vis(root, child2, FALSE, child1), S_OK); // insert below child1 -> [child2, child1]
            {
                let st = ComObj::inner(root as PVisual).state.lock().unwrap();
                assert_eq!(st.children.len(), 2);
                assert_eq!(st.children[0].as_ptr(), child2);
                assert_eq!(st.children[1].as_ptr(), child1);
            }
            assert_eq!(rem_vis(root, child1), S_OK);
            assert_eq!(rem_vis(root, child1), E_INVALIDARG);
            assert_eq!(rem_all(root), S_OK);

            // Target binding.
            let fake_hwnd = 0x10042 as HWND;
            let mut target: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_target(dev, fake_hwnd, TRUE, &mut target), S_OK);
            let set_root: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vtbl_fn(target, 3);
            assert_eq!(set_root(target, root), S_OK);

            // Mouse wheel & drag attachment.
            assert_eq!(DCompositionAttachMouseWheelToHwnd(root, fake_hwnd, TRUE), S_OK);
            assert_eq!(DCompositionAttachMouseDragToHwnd(root, fake_hwnd, TRUE), S_OK);
            assert_eq!(DCompositionAttachMouseWheelToHwnd(std::ptr::null_mut(), fake_hwnd, TRUE), E_INVALIDARG);

            // Surface handle creation + CreateSurfaceFromHandle + CloseHandle.
            let mut h_surf: HANDLE = std::ptr::null_mut();
            assert_eq!(
                DCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_ALL_ACCESS, std::ptr::null(), 1usize as *mut HANDLE),
                E_INVALIDARG
            );
            assert_eq!(DCompositionCreateSurfaceHandle(0, std::ptr::null(), &mut h_surf), E_INVALIDARG);
            assert_eq!(DCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_ALL_ACCESS, std::ptr::null(), &mut h_surf), S_OK);
            assert!(!h_surf.is_null());
            let mut surf: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_from_handle(dev, h_surf, &mut surf), S_OK);
            assert!(!surf.is_null());
            com_call_release(surf);
            assert!(handles::close(h_surf));
            assert_eq!(create_from_handle(dev, h_surf, &mut surf), E_HANDLE);

            com_call_release(target);
            com_call_release(tr);
            com_call_release(anim);
            com_call_release(child2);
            com_call_release(child1);
            com_call_release(root);
            com_call_release(dev);
        }
    }

    #[test]
    fn dcomp_transforms_clips_virtual_surface_and_animation() {
        unsafe {
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(DCompositionCreateDevice(std::ptr::null_mut(), &IID_IDCompositionDevice, &mut dev), S_OK);

            // CreateVirtualSurface (slot 9), CreateMatrixTransform (slot 16), CreateMatrixTransform3D (slot 21), CreateRectangleClip (slot 24), CreateAnimation (slot 25).
            let create_vsurf: unsafe extern "win64" fn(*mut c_void, u32, u32, u32, u32, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 9);
            let create_mat2d: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 16);
            let create_mat3d: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 21);
            let create_clip: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 24);
            let create_anim: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(dev, 25);

            let mut vsurf: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_vsurf(dev, 64, 64, 87, 1, &mut vsurf), S_OK);
            let resize: unsafe extern "win64" fn(*mut c_void, u32, u32) -> HRESULT = vtbl_fn(vsurf, 8);
            assert_eq!(resize(vsurf, 256, 128), S_OK);
            assert_eq!(ComObj::inner(vsurf as PSurface).state.lock().unwrap().width, 256);

            let mut m2: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_mat2d(dev, &mut m2), S_OK);
            let set_m2: unsafe extern "win64" fn(*mut c_void, *const D2D_MATRIX_3X2_F) -> HRESULT = vtbl_fn(m2, 3);
            let custom = D2D_MATRIX_3X2_F { m11: 2.0, m12: 0.0, m21: 0.0, m22: 2.0, dx: 10.0, dy: 20.0 };
            assert_eq!(set_m2(m2, &custom), S_OK);
            assert_eq!(ComObj::inner(m2 as PTransform).state.lock().unwrap().matrix2d, custom);

            let mut m3: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_mat3d(dev, &mut m3), S_OK);
            assert_eq!(xform_set_matrix3d_elem_f32(m3 as PTransform, 3, 0, 5.5), S_OK);
            assert!((ComObj::inner(m3 as PTransform).state.lock().unwrap().matrix3d.m[3][0] - 5.5).abs() < 1e-5);

            let mut clip: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_clip(dev, &mut clip), S_OK);
            assert_eq!(xp_f32_0(clip as PTransform, 12.0), S_OK);
            assert_eq!(xp_f32_3(clip as PTransform, 480.0), S_OK);

            let mut anim: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_anim(dev, &mut anim), S_OK);
            assert_eq!(anim_add_cubic(anim as PAnim, 0.0, 0.0, 1.0, 0.0, 0.0), S_OK);
            assert_eq!(anim_end(anim as PAnim, 1.0, 1.0), S_OK);
            assert_eq!(ANIMATIONS.pin(anim).unwrap().segments.lock().unwrap().len(), 2);
            let reset: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vtbl_fn(anim, 3);
            assert_eq!(reset(anim), S_OK);
            assert!(ANIMATIONS.pin(anim).unwrap().segments.lock().unwrap().is_empty());

            com_call_release(anim);
            com_call_release(clip);
            com_call_release(m3);
            com_call_release(m2);
            com_call_release(vsurf);
            com_call_release(dev);
        }
    }

    #[test]
    fn dcomp_null_this_secondary_interfaces_and_reentrant_com_callbacks() {
        unsafe {
            // 1. Null-this safety on secondary interfaces (dev2/dev3 must not wrap via pointer sub).
            assert_eq!(dev2::add_ref(std::ptr::null_mut()), 0);
            assert_eq!(dev2::release(std::ptr::null_mut()), 0);
            assert_eq!(dev2::commit(std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(dev3::add_ref(std::ptr::null_mut()), 0);
            assert_eq!(dev3::release(std::ptr::null_mut()), 0);
            let mut valid = TRUE;
            assert_eq!(dev1::check_device_state(std::ptr::null_mut(), &mut valid), E_INVALIDARG);
            assert_eq!(valid, FALSE);
            valid = TRUE;
            assert_eq!(dev2::check_device_state(std::ptr::null_mut(), &mut valid), E_INVALIDARG);
            assert_eq!(valid, FALSE);
            valid = TRUE;
            assert_eq!(dev3::check_device_state(std::ptr::null_mut(), &mut valid), E_INVALIDARG);
            assert_eq!(valid, FALSE);

            // 2. Re-entrant COM object whose AddRef/Release lock the owning visual/transform/filter/target.
            struct ReentrantProbe {
                visual: PVisual,
                transform: PTransform,
                filter: PFilterEffect,
                target: PTarget,
                hits: AtomicU32,
            }
            unsafe extern "win64" fn probe_qi(
                this: *mut ComObj<ReentrantProbe>,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                qi_helper(this, riid, ppv, &[])
            }
            unsafe extern "win64" fn probe_add_ref(this: *mut ComObj<ReentrantProbe>) -> u32 {
                let inner = ComObj::inner(this);
                inner.hits.fetch_add(1, Ordering::Relaxed);
                // Re-enter locks that previously would deadlock if held across AddRef.
                let _ = vis_set_composite_mode(inner.visual, 1);
                drop(ComObj::inner(inner.transform).state.lock().unwrap());
                drop(ComObj::inner(inner.filter).inputs.lock().unwrap());
                drop(ComObj::inner(inner.target).root.lock().unwrap());
                com_add_ref(this)
            }
            unsafe extern "win64" fn probe_release(this: *mut ComObj<ReentrantProbe>) -> u32 {
                let inner = ComObj::inner(this);
                inner.hits.fetch_add(1, Ordering::Relaxed);
                // Re-enter locks that previously would deadlock if held across Release.
                let _ = vis_set_composite_mode(inner.visual, 2);
                drop(ComObj::inner(inner.transform).state.lock().unwrap());
                drop(ComObj::inner(inner.filter).inputs.lock().unwrap());
                drop(ComObj::inner(inner.target).root.lock().unwrap());
                com_release(this)
            }
            static PROBE_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
            let vtbl = register_vtable_once(&PROBE_VTBL, || {
                [
                    probe_qi as *const () as usize,
                    probe_add_ref as *const () as usize,
                    probe_release as *const () as usize,
                ]
            });

            let visual = new_visual();
            let xform = make_prop_obj(effect_group_vtbl(), IIDS_EFFECT_GROUP, 1, Vec::new());
            let filter = new_filter_effect(IID_IDCompositionGaussianBlurEffect, gaussian_blur_vtbl());
            let target = new_target(0x10043 as HWND, TRUE != FALSE);

            let probe = ComObj::new(
                vtbl,
                ReentrantProbe {
                    visual,
                    transform: xform,
                    filter,
                    target,
                    hits: AtomicU32::new(0),
                },
            );
            let probe_ptr = probe as *mut c_void;

            // Visual properties + children add/remove/clear (AddRef & Release re-enter visual.state).
            assert_eq!(vis_set_offset_x_anim(visual, probe_ptr), S_OK);
            assert_eq!(vis_set_offset_x_f32(visual, 1.0), S_OK);
            assert_eq!(vis_set_transform_obj(visual, probe_ptr), S_OK);
            assert_eq!(vis_set_transform_mat(visual, &D2D_MATRIX_3X2_F::IDENTITY), S_OK);
            assert_eq!(vis_set_content(visual, probe_ptr), S_OK);
            assert_eq!(vis_set_content(visual, std::ptr::null_mut()), S_OK);
            assert_eq!(vis_add_visual(visual, probe_ptr, TRUE, std::ptr::null_mut()), S_OK);
            assert_eq!(vis_add_visual(visual, probe_ptr, TRUE, std::ptr::null_mut()), E_INVALIDARG); // fails & drops outside lock
            assert_eq!(vis_remove_visual(visual, probe_ptr), S_OK);
            assert_eq!(vis_add_visual(visual, probe_ptr, TRUE, std::ptr::null_mut()), S_OK);
            assert_eq!(vis_remove_all_visuals(visual), S_OK);

            // Transform, effect group, filter input, and target root.
            assert_eq!(xform_set_prop_anim(xform, 0, probe_ptr), S_OK);
            assert_eq!(xform_set_prop_f32(xform, 0, 0.5), S_OK);
            assert_eq!(effect_group_set_transform3d(xform, probe_ptr), S_OK);
            assert_eq!(effect_group_set_transform3d(xform, std::ptr::null_mut()), S_OK);
            assert_eq!(filter_set_input(filter, 0, probe_ptr, 0), S_OK);
            assert_eq!(filter_set_input(filter, 0, std::ptr::null_mut(), 0), S_OK);
            assert_eq!(target_set_root(target, probe_ptr), S_OK);
            assert_eq!(target_set_root(target, std::ptr::null_mut()), S_OK);

            assert!(ComObj::inner(probe).hits.load(Ordering::Relaxed) >= 16);

            com_call_release(probe_ptr);
            com_call_release(target as *mut c_void);
            com_call_release(filter as *mut c_void);
            com_call_release(xform as *mut c_void);
            com_call_release(visual as *mut c_void);
        }
    }
}
