//! DirectComposition / Windows.UI.Composition effect description runtime
//! (historical `dcomp.dll` names, using the `wuceffects.dll` 17763 ABI
//! and the original `dcomp.dll` 14393 ABI for restricted blur streams).
//!
//! # Verified Win64 ABI & Wire Format Evidence (`wuceffects.dll` 17763.9020 + public PDB)
//!
//! - `CreateEffectDescription(IGraphicsEffect*, IIterable<HSTRING>*, IEffectDescription**) -> HRESULT`
//!   (RVA `0x6ef0` -> `TraverseGraphicsEffectGraph` @ `0x16438`).
//! - `SerializeEffectDescription(const IEffectDescription*, ISerializedEffectDescription**) -> HRESULT`
//!   (RVA `0x6f80` -> `FlattenedEffectGraph::Serialize` @ `0x11ecc`).
//! - `DeserializeEffectDescription(const void*, u32, IEffectDescription**) -> HRESULT`
//!   (RVA `0x70e0` -> `FlattenedEffectGraph::FlattenedEffectGraph(const void*, u32)` @ `0x11b38`).
//! - `CompileEffectDescription` (RVA `0x7170`) supports deserialized graphs of external
//!   blur nodes. `CreateEffectDescription` adds composite wrappers that require FXC.
//! - `IEffectDescription` (`FlattenedEffectGraph` vtable @ `0x21df0`, 19 slots):
//!   - 0  (`+0x00`): `AddRef() -> u32`
//!   - 1  (`+0x08`): `Release() -> u32`
//!   - 2  (`+0x10`): `GetAnimatablePropertyCount() -> u32` (`0xfec0`)
//!   - 3  (`+0x18`): `GetAnimatablePropertyDesc(u32, HSTRING*, u32*, void*) -> void` (`0xff70`)
//!   - 4  (`+0x20`): `GetGraphInputCount() -> u32` (`0xfcb0`)
//!   - 5  (`+0x28`): `GetInputName(u32, HSTRING*) -> void` (`0xfe60`)
//!   - 6  (`+0x30`): `GetSubgraphCount() -> u32` (`0xfcd0`)
//!   - 7  (`+0x38`): `GetSubgraphInputCount(u32) -> u32` (`0xfcf0`)
//!   - 8  (`+0x40`): `FindAnimatableProperty(HSTRING, u32*) -> u8` (`0x10040`)
//!   - 9  (`+0x48`): `FindInput(HSTRING, u32*) -> u8` (`0xfef0`)
//!   - 10 (`+0x50`): `IsInputTransformed(u32) -> u8` (`0xfe00`)
//!   - 11 (`+0x58`): `DoesInputHaveBorder(u32) -> u8` (`0xfe20`)
//!   - 12 (`+0x60`): `IsExternallyImplementedSubgraph(u32, GUID*) -> u8` (`0xfd30`)
//!   - 13 (`+0x68`): `CreateEffectInstance(IEffectInstance**) -> HRESULT` (`0x100c0`, returns `E_NOTIMPL`)
//!   - 14 (`+0x70`): `GetNodeCount() -> u32` (`0xf310`)
//!   - 15 (`+0x78`): `GetGraphStringForTelemetry(IWrappedString**) -> HRESULT` (`0x10810`)
//!   - 16 (`+0x80`): `IsEquivalentTo(const IEffectDescription*) -> u8` (`0x10120`)
//!   - 17 (`+0x88`): `GetHash() -> u32` (`0x10310`)
//!   - 18 (`+0x90`): `HasBlurEffectNode() -> u8` (`0x103b0`)
//! - `ISerializedEffectDescription` (vtable @ `0x21b30`, 4 slots):
//!   - 0 (`+0x00`): `AddRef() -> u32`
//!   - 1 (`+0x08`): `Release() -> u32`
//!   - 2 (`+0x10`): `GetBufferSize() -> u32` (`0x6f60`)
//!   - 3 (`+0x18`): `GetBuffer() -> *const u8` (`0x6f70`)
//! - `IWrappedString` (vtable @ `0x21dc0`, 3 slots):
//!   - 0 (`+0x00`): `AddRef() -> u32`
//!   - 1 (`+0x08`): `Release() -> u32`
//!   - 2 (`+0x10`): `Get() -> *const u8` (`0xf2f0`)
//!
//! # Private Rust Ownership
//!
//! Guest-visible object allocations contain only a single vtable pointer (`GuestComStub`).
//! All refcounts, `FlattenedEffectGraph` structures, serialized buffers, and telemetry strings
//! live strictly inside private Rust maps keyed by stub address, so guest writes to object
//! memory can never corrupt Rust ownership or trigger UB.

mod compiled;
mod rs1;
pub use compiled::CompileEffectDescription;

use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid, IID_IPropertyValue, IID_IUnknown};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::misc::combase::{checked_hstring, rust_to_hstring, WindowsDeleteString};
use crate::misc::ole32::CoTaskMemFree;
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Verified WinRT / D2D Interop IIDs
// ---------------------------------------------------------------------------

#[allow(non_upper_case_globals)]
const IID_IGraphicsEffect: Guid = guid("cb51c0ce-8fe6-4636-b202-861faa07d8f3");
#[allow(non_upper_case_globals)]
const IID_IGraphicsEffectD2D1Interop: Guid = guid("2fc57384-a068-44d7-a331-30982fcf7177");
#[allow(non_upper_case_globals)]
const IID_ICompositionEffectSourceParameter: Guid = guid("858ab13a-3292-4e4e-b3bb-2b6c6544a6ee");
#[allow(non_upper_case_globals)]
const IID_IIterable_HSTRING: Guid = guid("e2fcc7c1-3bfc-5a0b-b2b0-72e769d1cb7e");

const GUID_NULL: Guid = Guid::from_bytes([0u8; 16]);

// ---------------------------------------------------------------------------
// Verified Constants from `wuceffects.dll` 17763.9020
// ---------------------------------------------------------------------------

// `DCOMPOSITION_EXPRESSION_TYPE` values verified from `wuceffects.dll` metadata & `GetType`.
const EXPR_TYPE_NONE: u32 = 0x00;
const EXPR_TYPE_SCALAR: u32 = 0x12;
const EXPR_TYPE_VECTOR2: u32 = 0x23;
const EXPR_TYPE_VECTOR3: u32 = 0x34;
const EXPR_TYPE_VECTOR4: u32 = 0x45;
const EXPR_TYPE_COLOR: u32 = 0x46;
const EXPR_TYPE_MATRIX3X2: u32 = 0x68;
const EXPR_TYPE_MATRIX4X4: u32 = 0x109;

// `GRAPHICS_EFFECT_PROPERTY_MAPPING` (`AnimatableProperties::GetType` @ `0x42fc`).
const MAPPING_DIRECT: u32 = 1;
const MAPPING_VECTORX: u32 = 2;
const MAPPING_VECTORY: u32 = 3;
const MAPPING_VECTORZ: u32 = 4;
const MAPPING_VECTORW: u32 = 5;
const MAPPING_RADIANS_TO_DEGREES: u32 = 7;
const MAPPING_COLOR_TO_VECTOR3: u32 = 9;
const MAPPING_COLOR_TO_VECTOR4: u32 = 10;

// `Windows.Foundation.PropertyType` values accepted by `Traverser::VisitEffectProperty` (`0x15c24`).
const PT_INT32: i32 = 4;
const PT_UINT32: i32 = 5;
const PT_SINGLE: i32 = 8;
const PT_BOOLEAN: i32 = 11;
const PT_SINGLE_ARRAY: i32 = 1032;

// `EffectNodeInputType` values verified from `GetGraphString` (`0x1048c`) & `VisitEffectInputs`.
const INPUT_TYPE_NONE: u32 = 0;
const INPUT_TYPE_NODE: u32 = 1;
const INPUT_TYPE_NAMED_INPUT: u32 = 2;
const INPUT_TYPE_SUBGRAPH: u32 = 3;

// Exact structural limits from `FlattenedEffectGraph` deserializer (`0x11f58..0x125ff`).
const MAX_NAMED_INPUTS: usize = 4;
const MAX_SUBGRAPHS: usize = 5;
const MAX_EFFECT_NODES: usize = 25;
const MAX_ANIMATABLE_PROPS: usize = 375;
const MAX_NAME_UNITS: usize = 100;
const MAX_ANIM_NAME_UNITS: usize = MAX_NAME_UNITS * 2 + 1;
const MAX_GRAPH_DEPTH: usize = 64;
const MAX_WIRE_BYTES: usize = 1024 * 1024;

// Radians-per-degree factor verified from `ReverseMapValue` (`0x180027310` = `0x3c8efa35`).
const DEG_TO_RAD_F32: f32 = f32::from_bits(0x3c8e_fa35);

// ---------------------------------------------------------------------------
// Verified 31 Built-In EffectTypes & 114 PropertyMetadata Definitions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputCountRule {
    Exact0,
    Exact1,
    Exact2,
    Range1To16,
}

impl InputCountRule {
    fn accepts(self, count: u32) -> bool {
        match self {
            Self::Exact0 => count == 0,
            Self::Exact1 => count == 1,
            Self::Exact2 => count == 2,
            Self::Range1To16 => (1..=16).contains(&count),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputTypeRule {
    NonNone,  // `0x3f20`: input_type != 0
    OnlyNone, // `0x67f0`: input_type == 0 (Distant/Point/Spot lighting)
    Any,      // `0x3fe0`: SceneLighting
    Never,    // `0x3f30`: WhiteNoise (0 inputs)
}

impl InputTypeRule {
    fn accepts(self, input_type: u32) -> bool {
        match self {
            Self::NonNone => input_type != INPUT_TYPE_NONE,
            Self::OnlyNone => input_type == INPUT_TYPE_NONE,
            Self::Any => true,
            Self::Never => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FloatBounds {
    None,
    ZeroTo1,           // `0x5230`: [0.0, 1.0]
    Neg1To1,           // `0x5f00`: [-1.0, 1.0]
    ZeroTo10000,       // `0x6a80`: [0.0, 10000.0]
    Neg10000To10000,   // `0x6ab0`: [-10000.0, 10000.0]
    Neg2To2,           // `0xf250`: [-2.0, 2.0]
    ZeroTo250,         // `0x14790`: [0.0, 250.0]
    ZeroTo2,           // `0x19d90`: [0.0, 2.0]
    ZeroTo200,         // `0x1af90`: [0.0, 200.0]
    ZeroTo90,          // `0x1afc0`: [0.0, 90.0]
}

impl FloatBounds {
    /// Matches `ClampFloatProperty`: returns `true` if out of bounds (rejects NaN or out of range).
    fn is_out_of_bounds(self, v: f32) -> bool {
        let Some((lo, hi)) = (match self {
            Self::None => None,
            Self::ZeroTo1 => Some((0.0f32, 1.0f32)),
            Self::Neg1To1 => Some((-1.0f32, 1.0f32)),
            Self::ZeroTo10000 => Some((0.0f32, 10000.0f32)),
            Self::Neg10000To10000 => Some((-10000.0f32, 10000.0f32)),
            Self::Neg2To2 => Some((-2.0f32, 2.0f32)),
            Self::ZeroTo250 => Some((0.0f32, 250.0f32)),
            Self::ZeroTo2 => Some((0.0f32, 2.0f32)),
            Self::ZeroTo200 => Some((0.0f32, 200.0f32)),
            Self::ZeroTo90 => Some((0.0f32, 90.0f32)),
        }) else {
            return false;
        };
        !(v >= lo && v <= hi)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeValidator {
    None,
    AffineTransform2D, // `0x4f50`: input[0].type in {NamedInput, Subgraph}
    Blend,             // `0x52c0`: mode < 26 && mode != 4 (Dissolve)
    Border,            // `0x5630`: extend_x < 3 && extend_y < 3 && input[0].type == NamedInput
    ColorMatrix,       // `0x57f0`: alpha_mode in 1..=3
    Composite,         // `0x6080`: mode < 13 && mode != 11 (BoundedSourceCopy)
    GaussianBlur,      // `0x145a0`: border_mode <= 1
    Sepia,             // `0x1a2d0`: alpha_mode in 1..=3
}

#[derive(Clone, Copy)]
struct EffectPropMeta {
    offset: usize,
    expr_type: u32,
    prop_type: i32,
    component_count: u32,
    bounds: FloatBounds,
}

#[derive(Clone, Copy)]
struct EffectTypeSpec {
    clsid: Guid,
    fragment_name: &'static str,
    props_struct_size: usize,
    props: &'static [EffectPropMeta],
    input_count: InputCountRule,
    input_type: InputTypeRule,
    is_externally_implemented: bool,
    is_input_transform: bool,
    is_input_border: bool,
    is_scene_lighting: bool,
    validator: NodeValidator,
}

impl EffectTypeSpec {
    fn allows_chaining(&self) -> bool {
        !self.is_externally_implemented && !self.is_scene_lighting
    }
}

const fn pm(
    offset: usize,
    expr_type: u32,
    prop_type: i32,
    component_count: u32,
    bounds: FloatBounds,
) -> EffectPropMeta {
    EffectPropMeta {
        offset,
        expr_type,
        prop_type,
        component_count,
        bounds,
    }
}

const PROPS_EMPTY: &[EffectPropMeta] = &[];
const PROPS_ARITHMETIC_COMPOSITE: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_VECTOR4, PT_SINGLE, 4, FloatBounds::None),
    pm(16, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
];
const PROPS_AFFINE_TRANSFORM_2D: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
    pm(4, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
    pm(8, EXPR_TYPE_MATRIX3X2, PT_SINGLE, 6, FloatBounds::None),
    pm(32, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo1),
];
const PROPS_BLEND: &[EffectPropMeta] = &[pm(0, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None)];
const PROPS_BORDER: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
    pm(4, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_COLOR_MATRIX: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_NONE, PT_SINGLE, 20, FloatBounds::None),
    pm(80, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
    pm(84, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
];
const PROPS_CONTRAST: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg1To1),
    pm(4, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
];
const PROPS_COMPOSITE: &[EffectPropMeta] =
    &[pm(0, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None)];
const PROPS_CROSS_FADE: &[EffectPropMeta] =
    &[pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo1)];
const PROPS_DISTANT_DIFFUSE: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(4, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(8, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(12, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(16, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(28, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
    pm(36, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_DISTANT_SPECULAR: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(4, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(8, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(12, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(16, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(20, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(32, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
    pm(40, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_EXPOSURE: &[EffectPropMeta] =
    &[pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg2To2)];
const PROPS_FLOOD: &[EffectPropMeta] = &[pm(0, EXPR_TYPE_COLOR, PT_SINGLE, 4, FloatBounds::None)];
const PROPS_GAMMA_TRANSFER: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(4, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(8, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(48, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(12, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(16, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(20, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(49, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(24, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(28, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(32, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(50, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(36, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(40, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(44, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(51, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(52, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
];
const PROPS_GAUSSIAN_BLUR: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo250),
    pm(4, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
    pm(8, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_HUE_ROTATION: &[EffectPropMeta] =
    &[pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None)];
const PROPS_LINEAR_TRANSFER: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(4, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(32, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(8, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(12, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(33, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(16, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(20, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(34, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(24, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(28, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::None),
    pm(35, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
    pm(36, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
];
const PROPS_OPACITY: &[EffectPropMeta] =
    &[pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo1)];
const PROPS_POINT_DIFFUSE: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(12, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(16, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(20, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(32, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
    pm(40, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_POINT_SPECULAR: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(12, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(16, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(20, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(24, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(36, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
    pm(44, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_SATURATION: &[EffectPropMeta] =
    &[pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo2)];
const PROPS_SCENE_LIGHTING: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(4, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(8, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(12, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(16, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_SEPIA: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo1),
    pm(4, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_SPOT_DIFFUSE: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(12, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(24, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo200),
    pm(28, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo90),
    pm(32, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(36, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(40, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(52, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
    pm(60, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_SPOT_SPECULAR: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(12, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(24, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo200),
    pm(28, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo90),
    pm(32, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(36, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::ZeroTo10000),
    pm(40, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg10000To10000),
    pm(44, EXPR_TYPE_VECTOR3, PT_SINGLE, 3, FloatBounds::None),
    pm(56, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
    pm(64, EXPR_TYPE_NONE, PT_UINT32, 1, FloatBounds::None),
];
const PROPS_TEMP_AND_TINT: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg1To1),
    pm(4, EXPR_TYPE_SCALAR, PT_SINGLE, 1, FloatBounds::Neg1To1),
];
const PROPS_TINT: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_COLOR, PT_SINGLE, 4, FloatBounds::None),
    pm(16, EXPR_TYPE_NONE, PT_BOOLEAN, 1, FloatBounds::None),
];
const PROPS_WHITE_NOISE: &[EffectPropMeta] = &[
    pm(0, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
    pm(8, EXPR_TYPE_VECTOR2, PT_SINGLE, 2, FloatBounds::None),
];

#[allow(non_upper_case_globals)]
const CLSID_D2D1Composite: Guid = guid("48fc9f51-f6ac-48f1-8b58-3b28ac46f76d");
#[allow(non_upper_case_globals)]
const CLSID_D2D1GaussianBlur: Guid = guid("1feb6d69-2fe6-4ac9-8c58-1d7f93e7a6a5");

const COMPOSITE_EFFECT_TYPE_IDX: usize = 7;

const EFFECT_TYPES: [EffectTypeSpec; 31] = [
    EffectTypeSpec {
        clsid: guid("c80ecff0-3fd5-4f05-8328-c5d1724b4f0a"),
        fragment_name: "AlphaMask",
        props_struct_size: 0,
        props: PROPS_EMPTY,
        input_count: InputCountRule::Exact2,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("fc151437-049a-4784-a24a-f1c4daf20987"),
        fragment_name: "ArithComp",
        props_struct_size: 20,
        props: PROPS_ARITHMETIC_COMPOSITE,
        input_count: InputCountRule::Exact2,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("6aa97485-6354-4cfc-908c-e4a74f62c96c"),
        fragment_name: "XForm",
        props_struct_size: 36,
        props: PROPS_AFFINE_TRANSFORM_2D,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: true,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::AffineTransform2D,
    },
    EffectTypeSpec {
        clsid: guid("81c5b77b-13f8-4cdd-ad20-c890547ac65d"),
        fragment_name: "Blend",
        props_struct_size: 4,
        props: PROPS_BLEND,
        input_count: InputCountRule::Exact2,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::Blend,
    },
    EffectTypeSpec {
        clsid: guid("2a2d49c0-4acf-43c7-8c6a-7c4a27874d27"),
        fragment_name: "Border",
        props_struct_size: 8,
        props: PROPS_BORDER,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: true,
        is_scene_lighting: false,
        validator: NodeValidator::Border,
    },
    EffectTypeSpec {
        clsid: guid("921f03d6-641c-47df-852d-b4bb6153ae11"),
        fragment_name: "ColorMatrixEffect",
        props_struct_size: 88,
        props: PROPS_COLOR_MATRIX,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::ColorMatrix,
    },
    EffectTypeSpec {
        clsid: guid("b648a78a-0ed5-4f80-a94a-8e825aca6b77"),
        fragment_name: "Contrast",
        props_struct_size: 8,
        props: PROPS_CONTRAST,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    // Index 7 = COMPOSITE_EFFECT_TYPE_IDX
    EffectTypeSpec {
        clsid: CLSID_D2D1Composite,
        fragment_name: "Composite",
        props_struct_size: 4,
        props: PROPS_COMPOSITE,
        input_count: InputCountRule::Range1To16,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::Composite,
    },
    EffectTypeSpec {
        clsid: guid("12f575e8-4db1-485f-9a84-03a07dd3829f"),
        fragment_name: "CrossFade",
        props_struct_size: 4,
        props: PROPS_CROSS_FADE,
        input_count: InputCountRule::Exact2,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("3e7efd62-a32d-46d4-a83c-5278889ac954"),
        fragment_name: "DistantDiffuse",
        props_struct_size: 40,
        props: PROPS_DISTANT_DIFFUSE,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::OnlyNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("428c1ee5-77b8-4450-8ab5-72219c21abda"),
        fragment_name: "DistantSpecular",
        props_struct_size: 44,
        props: PROPS_DISTANT_SPECULAR,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::OnlyNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("b56c8cfa-f634-41ee-bee0-ffa617106004"),
        fragment_name: "Exposure",
        props_struct_size: 4,
        props: PROPS_EXPOSURE,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("61c23c20-ae69-4d8e-94cf-50078df638f2"),
        fragment_name: "Flood",
        props_struct_size: 16,
        props: PROPS_FLOOD,
        input_count: InputCountRule::Exact0,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("409444c4-c419-41a0-b0c1-8cd0c0a18e42"),
        fragment_name: "GammaXfer",
        props_struct_size: 56,
        props: PROPS_GAMMA_TRANSFER,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: CLSID_D2D1GaussianBlur,
        fragment_name: "GaussianBlur",
        props_struct_size: 12,
        props: PROPS_GAUSSIAN_BLUR,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: true,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::GaussianBlur,
    },
    EffectTypeSpec {
        clsid: guid("36dde0eb-3725-42e0-836d-52fb20aee644"),
        fragment_name: "Grayscale",
        props_struct_size: 0,
        props: PROPS_EMPTY,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("0f4458ec-4b32-491b-9e85-bd73f44d3eb6"),
        fragment_name: "HueRotation",
        props_struct_size: 4,
        props: PROPS_HUE_ROTATION,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("e0c3784d-cb39-4e84-b6fd-6b72f0810263"),
        fragment_name: "Invert",
        props_struct_size: 0,
        props: PROPS_EMPTY,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("ad47c8fd-63ef-4acc-9b51-67979c036c06"),
        fragment_name: "LinearXfer",
        props_struct_size: 40,
        props: PROPS_LINEAR_TRANSFER,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("41251ab7-0beb-46f8-9da7-59e93fcce5de"),
        fragment_name: "LuminanceToAlpha",
        props_struct_size: 0,
        props: PROPS_EMPTY,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("811d79a4-de28-4454-8094-c64685f8bd4c"),
        fragment_name: "Opacity",
        props_struct_size: 8,
        props: PROPS_OPACITY,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("b9e303c3-c08c-4f91-8b7b-38656bc48c20"),
        fragment_name: "PointDiffuse",
        props_struct_size: 44,
        props: PROPS_POINT_DIFFUSE,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::OnlyNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("09c3ca26-3ae2-4f09-9ebc-ed3865d53f22"),
        fragment_name: "PointSpecular",
        props_struct_size: 48,
        props: PROPS_POINT_SPECULAR,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::OnlyNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("5cb2d9cf-327d-459f-a0ce-40c0b2086bf7"),
        fragment_name: "Saturation",
        props_struct_size: 4,
        props: PROPS_SATURATION,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("91bb5e52-95d1-4f8b-9a5a-6408b24b8c6a"),
        fragment_name: "SceneLighting",
        props_struct_size: 20,
        props: PROPS_SCENE_LIGHTING,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::Any,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: true,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("3a1af410-5f1d-4dbe-84df-915da79b7153"),
        fragment_name: "Sepia",
        props_struct_size: 8,
        props: PROPS_SEPIA,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::Sepia,
    },
    EffectTypeSpec {
        clsid: guid("818a1105-7932-44f4-aa86-08ae7b2f2c93"),
        fragment_name: "SpotDiffuse",
        props_struct_size: 64,
        props: PROPS_SPOT_DIFFUSE,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::OnlyNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("edae421e-7654-4a37-9db8-71acc1beb3c1"),
        fragment_name: "SpotSpecular",
        props_struct_size: 68,
        props: PROPS_SPOT_SPECULAR,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::OnlyNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("89176087-8af9-4a08-aeb1-895f38db1766"),
        fragment_name: "TempTint",
        props_struct_size: 8,
        props: PROPS_TEMP_AND_TINT,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("36312b17-f7dd-4014-915d-ffca768cf211"),
        fragment_name: "Tint",
        props_struct_size: 20,
        props: PROPS_TINT,
        input_count: InputCountRule::Exact1,
        input_type: InputTypeRule::NonNone,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
    EffectTypeSpec {
        clsid: guid("6152dfc6-9fba-4810-8cba-b280aa27bff6"),
        fragment_name: "WhiteNoise",
        props_struct_size: 16,
        props: PROPS_WHITE_NOISE,
        input_count: InputCountRule::Exact0,
        input_type: InputTypeRule::Never,
        is_externally_implemented: false,
        is_input_transform: false,
        is_input_border: false,
        is_scene_lighting: false,
        validator: NodeValidator::None,
    },
];

fn find_effect_type_index(clsid: Guid) -> Option<usize> {
    if clsid == GUID_NULL {
        return None;
    }
    EFFECT_TYPES.iter().position(|et| et.clsid == clsid)
}

// ---------------------------------------------------------------------------
// Checked Unaligned Guest I/O & Validated COM Callback Helpers
// ---------------------------------------------------------------------------

#[inline]
fn guest_readable(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize && guest_io_accessible(addr, len, false)
}

#[inline]
fn guest_writable(addr: usize, len: usize) -> bool {
    addr > u16::MAX as usize && guest_io_accessible(addr, len, true)
}

unsafe fn write_guest_usize(ptr: *mut u8, val: usize) -> Result<(), HRESULT> {
    if !guest_writable(ptr as usize, size_of::<usize>()) {
        return Err(E_POINTER);
    }
    write_guest_io_bytes(ptr, &val.to_le_bytes()).map_err(|_| E_POINTER)
}

unsafe fn write_guest_u32(ptr: *mut u8, val: u32) -> Result<(), HRESULT> {
    if !guest_writable(ptr as usize, size_of::<u32>()) {
        return Err(E_POINTER);
    }
    write_guest_io_bytes(ptr, &val.to_le_bytes()).map_err(|_| E_POINTER)
}

unsafe fn write_guest_bytes(ptr: *mut u8, data: &[u8]) -> Result<(), HRESULT> {
    if !guest_writable(ptr as usize, data.len()) {
        return Err(E_POINTER);
    }
    write_guest_io_bytes(ptr, data).map_err(|_| E_POINTER)
}

unsafe fn checked_com_slot(object: *mut c_void, slot: usize) -> Result<usize, HRESULT> {
    crate::misc::combase::interface::method(object, slot).map_err(|_| E_INVALIDARG)
}

unsafe fn checked_com_release(object: *mut c_void) {
    if (object as usize) > u16::MAX as usize {
        if let Ok(release) = checked_com_slot(object, 2) {
            let _ = crate::call_guest8(release, object as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe fn checked_com_qi(object: *mut c_void, iid: &Guid) -> Result<*mut c_void, HRESULT> {
    let qi = checked_com_slot(object, 0)?;
    let _release = checked_com_slot(object, 2)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi,
        object as u64,
        iid as *const Guid as u64,
        &mut out as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0 && (out as usize) > u16::MAX as usize {
        Ok(out)
    } else if hr >= 0 {
        Err(E_NOINTERFACE)
    } else {
        Err(hr)
    }
}

/// RAII guard for a guest COM interface acquired via `QueryInterface` or an out-param.
struct GuestComGuard(*mut c_void);

impl GuestComGuard {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for GuestComGuard {
    fn drop(&mut self) {
        unsafe { checked_com_release(self.0) };
    }
}

/// Validate, decode, and release an `HSTRING` returned by a guest COM getter.
/// Only releases `handle` via `WindowsDeleteString` after `checked_hstring` validates it,
/// because `WindowsDeleteString` dereferences non-null handles directly.
unsafe fn take_guest_hstring(handle: usize, max_units: usize) -> Result<String, HRESULT> {
    if handle == 0 {
        return Ok(String::new());
    }
    let decoded = checked_hstring(handle)?;
    let _ = WindowsDeleteString(handle);
    if decoded.encode_utf16().count() > max_units {
        return Err(E_INVALIDARG);
    }
    Ok(decoded)
}

/// Exact `Traverser::IsValidNameFormat` (`0x163d8`):
/// non-empty, length <= 100 UTF-16 units, `[A-Za-z_][A-Za-z0-9_]*`.
fn is_valid_name_format(s: &str) -> bool {
    let mut count = 0usize;
    for (idx, unit) in s.encode_utf16().enumerate() {
        count = idx + 1;
        if count > MAX_NAME_UNITS {
            return false;
        }
        let is_alpha_or_us = matches!(unit, 0x41..=0x5A | 0x61..=0x7A | 0x5F);
        let is_digit = matches!(unit, 0x30..=0x39);
        if !is_alpha_or_us && !(is_digit && idx > 0) {
            return false;
        }
    }
    count > 0
}

/// Exact `AreAnimationNamesEqual` (`0x11370`): ASCII/UTF-16 case-insensitive comparison.
fn anim_names_equal(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

// ---------------------------------------------------------------------------
// FlattenedEffectGraph Data Model (Exact `wuceffects.dll` Semantics)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct NamedInput {
    name: String,
    transform_node_index: i32,
    has_border: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SubgraphInput {
    is_subgraph: bool,
    index: u32,
}

#[derive(Clone, Debug)]
struct EffectSubgraph {
    node_indices: Vec<u32>,
    inputs: Vec<SubgraphInput>,
    has_gaussian_blur: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NodeInput {
    input_type: u32,
    index: u32,
}

#[derive(Clone, Debug)]
struct EffectNode {
    effect_type_idx: usize,
    subgraph_index: u32,
    inputs: Vec<NodeInput>,
    animatable_masks: Vec<u16>,
    raw_props: Vec<u8>,
}

#[derive(Clone, Debug)]
struct AnimatableProperty {
    name: String,
    node_index: u32,
    property_index: u32,
    expr_type: u32,
    mapping: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Revision {
    Dcomp14393,
    Wuc17763,
}

#[derive(Clone, Debug)]
struct FlattenedEffectGraph {
    revision: Revision,
    named_inputs: Vec<NamedInput>,
    subgraphs: Vec<EffectSubgraph>,
    nodes: Vec<EffectNode>,
    animatable_props: Vec<AnimatableProperty>,
}

fn expr_type_byte_len(expr_type: u32) -> Option<usize> {
    match expr_type {
        EXPR_TYPE_SCALAR => Some(4),
        EXPR_TYPE_VECTOR2 => Some(8),
        EXPR_TYPE_VECTOR3 => Some(12),
        EXPR_TYPE_VECTOR4 => Some(16),
        EXPR_TYPE_COLOR => Some(16),
        EXPR_TYPE_MATRIX3X2 => Some(24),
        EXPR_TYPE_MATRIX4X4 => Some(64),
        _ => None,
    }
}

/// Exact `AnimatableProperties::GetType` (`0x42fc`).
fn animatable_expr_type(meta: &EffectPropMeta, mapping: u32) -> Result<u32, HRESULT> {
    if meta.prop_type != PT_SINGLE {
        return Err(E_INVALIDARG);
    }
    let cc = meta.component_count;
    match mapping {
        MAPPING_DIRECT => {
            if expr_type_byte_len(meta.expr_type).is_some() {
                Ok(meta.expr_type)
            } else {
                Err(E_INVALIDARG)
            }
        }
        MAPPING_VECTORX if cc >= 1 => Ok(EXPR_TYPE_SCALAR),
        MAPPING_VECTORY if cc >= 2 => Ok(EXPR_TYPE_SCALAR),
        MAPPING_VECTORZ if cc >= 3 => Ok(EXPR_TYPE_SCALAR),
        MAPPING_VECTORW if cc >= 4 => Ok(EXPR_TYPE_SCALAR),
        MAPPING_RADIANS_TO_DEGREES if cc == 1 => Ok(EXPR_TYPE_SCALAR),
        MAPPING_COLOR_TO_VECTOR3 if cc == 3 => Ok(EXPR_TYPE_COLOR),
        MAPPING_COLOR_TO_VECTOR4 if cc == 4 => Ok(EXPR_TYPE_COLOR),
        _ => Err(E_INVALIDARG),
    }
}

/// Exact `AnimatableProperties::GetTargetPropertyComponentMask` (`0x43cc`).
fn target_component_mask(mapping: u32) -> u16 {
    match mapping {
        MAPPING_VECTORX => 0x0001,
        MAPPING_VECTORY => 0x0002,
        MAPPING_VECTORZ => 0x0004,
        MAPPING_VECTORW => 0x0008,
        MAPPING_COLOR_TO_VECTOR3 => 0x0007,
        _ => 0xFFFF,
    }
}

/// Exact `AnimatableProperties::ReverseMapValue` (`0x44e4`).
/// Returns the exact bytes written to `*out_value` (4, 8, 12, 16, 24, or 64 bytes).
fn reverse_map_value(
    meta: &EffectPropMeta,
    mapping: u32,
    raw_props: &[u8],
) -> Result<(usize, [u8; 64]), HRESULT> {
    let mut out = [0u8; 64];
    let src_len = (meta.component_count as usize)
        .checked_mul(4)
        .ok_or(E_INVALIDARG)?;
    let src_end = meta.offset.checked_add(src_len).ok_or(E_INVALIDARG)?;
    let src = raw_props.get(meta.offset..src_end).ok_or(E_INVALIDARG)?;
    match mapping {
        MAPPING_DIRECT => {
            if src_len > 64 {
                return Err(E_INVALIDARG);
            }
            out[..src_len].copy_from_slice(src);
            Ok((src_len, out))
        }
        MAPPING_VECTORX | MAPPING_VECTORY | MAPPING_VECTORZ | MAPPING_VECTORW => {
            let idx = (mapping - MAPPING_VECTORX) as usize;
            let off = idx * 4;
            let comp = src.get(off..off + 4).ok_or(E_INVALIDARG)?;
            out[..4].copy_from_slice(comp);
            Ok((4, out))
        }
        MAPPING_RADIANS_TO_DEGREES => {
            let f = f32::from_le_bytes(src[0..4].try_into().map_err(|_| E_INVALIDARG)?);
            out[..4].copy_from_slice(&(f * DEG_TO_RAD_F32).to_le_bytes());
            Ok((4, out))
        }
        MAPPING_COLOR_TO_VECTOR3 => {
            if src.len() < 12 {
                return Err(E_INVALIDARG);
            }
            out[..12].copy_from_slice(&src[..12]);
            out[12..16].copy_from_slice(&1.0f32.to_le_bytes());
            Ok((16, out))
        }
        MAPPING_COLOR_TO_VECTOR4 => {
            if src.len() < 16 {
                return Err(E_INVALIDARG);
            }
            out[..16].copy_from_slice(&src[..16]);
            Ok((16, out))
        }
        _ => Err(E_INVALIDARG),
    }
}

fn validate_effect_node(node: &EffectNode) -> Result<(), HRESULT> {
    let spec = &EFFECT_TYPES[node.effect_type_idx];
    if !spec.input_count.accepts(node.inputs.len() as u32) {
        return Err(E_INVALIDARG);
    }
    for inp in &node.inputs {
        if !spec.input_type.accepts(inp.input_type) {
            return Err(E_INVALIDARG);
        }
    }
    if node.raw_props.len() != spec.props_struct_size
        || node.animatable_masks.len() != spec.props.len()
    {
        return Err(E_INVALIDARG);
    }
    // Validate float property bounds (`ClampFloatProperty` rejection in `VisitEffectProperty`).
    for meta in spec.props {
        if meta.bounds != FloatBounds::None {
            let end = meta.offset.checked_add(4).ok_or(E_INVALIDARG)?;
            let slice = node.raw_props.get(meta.offset..end).ok_or(E_INVALIDARG)?;
            let val = f32::from_le_bytes(slice.try_into().map_err(|_| E_INVALIDARG)?);
            if meta.bounds.is_out_of_bounds(val) {
                return Err(E_INVALIDARG);
            }
        }
    }
    // Per-EffectType `Validate` overrides verified from `wuceffects.dll`.
    let read_u32 = |off: usize| -> Result<u32, HRESULT> {
        let s = node.raw_props.get(off..off + 4).ok_or(E_INVALIDARG)?;
        Ok(u32::from_le_bytes(s.try_into().map_err(|_| E_INVALIDARG)?))
    };
    match spec.validator {
        NodeValidator::None => {}
        NodeValidator::AffineTransform2D => {
            let t = node.inputs.first().ok_or(E_INVALIDARG)?.input_type;
            if t != INPUT_TYPE_NAMED_INPUT && t != INPUT_TYPE_SUBGRAPH {
                return Err(E_INVALIDARG);
            }
        }
        NodeValidator::Blend => {
            let mode = read_u32(0)?;
            if mode >= 26 || ((0x03ff_ffefu32 >> mode) & 1) == 0 {
                return Err(E_INVALIDARG);
            }
        }
        NodeValidator::Border => {
            let ex = read_u32(0)?;
            let ey = read_u32(4)?;
            let t = node.inputs.first().ok_or(E_INVALIDARG)?.input_type;
            if ex >= 3 || ey >= 3 || t != INPUT_TYPE_NAMED_INPUT {
                return Err(E_INVALIDARG);
            }
        }
        NodeValidator::ColorMatrix => {
            let alpha_mode = read_u32(80)?;
            if !(1..=3).contains(&alpha_mode) {
                return Err(E_INVALIDARG);
            }
        }
        NodeValidator::Composite => {
            let mode = read_u32(0)?;
            if mode >= 13 || ((0x17ffu32 >> mode) & 1) == 0 {
                return Err(E_INVALIDARG);
            }
        }
        NodeValidator::GaussianBlur => {
            let border_mode = read_u32(8)?;
            if border_mode > 1 {
                return Err(E_INVALIDARG);
            }
        }
        NodeValidator::Sepia => {
            let alpha_mode = read_u32(4)?;
            if !(1..=3).contains(&alpha_mode) {
                return Err(E_INVALIDARG);
            }
        }
    }
    Ok(())
}

impl FlattenedEffectGraph {
    /// Exact `FlattenedEffectGraph::GetHash` (`0x10310`).
    fn compute_hash(&self) -> u32 {
        let mut h: u32 = 0x811c_9dc5;
        for node in &self.nodes {
            let clsid_bytes = EFFECT_TYPES[node.effect_type_idx].clsid.to_bytes();
            let mut fnv: u64 = 0xcbf2_9ce4_8422_2325;
            for &b in &clsid_bytes[..4] {
                fnv ^= b as u64;
                fnv = fnv.wrapping_mul(0x0000_0100_0000_01b3);
            }
            let mix = (fnv as u32)
                .wrapping_add(0x9e37_79b9)
                .wrapping_add(h << 6)
                .wrapping_add(h >> 2);
            h ^= mix;
        }
        h
    }

    /// Exact `FlattenedEffectGraph::HasBlurEffectNode` (`0x103b0`).
    fn has_blur_effect_node(&self) -> bool {
        self.nodes
            .iter()
            .any(|n| EFFECT_TYPES[n.effect_type_idx].clsid == CLSID_D2D1GaussianBlur)
    }

    /// Exact `FlattenedEffectGraph::GetGraphString` (`0x1048c`).
    fn format_graph_string(&self) -> Vec<u8> {
        let mut out = String::new();
        if let Some(root_idx) = self.nodes.len().checked_sub(1) {
            self.append_node_graph_string(&mut out, root_idx, 0);
        }
        let mut bytes = out.into_bytes();
        bytes.push(0);
        bytes
    }

    fn append_node_graph_string(&self, out: &mut String, node_idx: usize, depth: usize) {
        if depth > MAX_EFFECT_NODES {
            return;
        }
        let Some(node) = self.nodes.get(node_idx) else {
            return;
        };
        out.push_str(EFFECT_TYPES[node.effect_type_idx].fragment_name);
        out.push('(');
        for (i, inp) in node.inputs.iter().enumerate() {
            if i > 0 {
                out.push(';');
            }
            match inp.input_type {
                INPUT_TYPE_NONE => out.push_str("None"),
                INPUT_TYPE_NODE => {
                    self.append_node_graph_string(out, inp.index as usize, depth + 1);
                }
                INPUT_TYPE_NAMED_INPUT => {
                    out.push_str(&inp.index.to_string());
                }
                INPUT_TYPE_SUBGRAPH => {
                    if let Some(sg) = self.subgraphs.get(inp.index as usize) {
                        if let Some(&last_node) = sg.node_indices.last() {
                            self.append_node_graph_string(out, last_node as usize, depth + 1);
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(')');
    }

    /// Exact `FlattenedEffectGraph::IsEquivalentTo` (`0x10120`, `0xf64c`, `0xf350`, `0xf39c`).
    fn is_equivalent_to(&self, other: &Self) -> bool {
        if self.nodes.len() != other.nodes.len()
            || self.animatable_props.len() != other.animatable_props.len()
            || self.named_inputs.len() != other.named_inputs.len()
        {
            return false;
        }
        for (a, b) in self.nodes.iter().zip(other.nodes.iter()) {
            if a.subgraph_index != b.subgraph_index
                || a.effect_type_idx != b.effect_type_idx
                || a.inputs != b.inputs
                || a.raw_props != b.raw_props
                || a.animatable_masks != b.animatable_masks
            {
                return false;
            }
        }
        for (a, b) in self
            .animatable_props
            .iter()
            .zip(other.animatable_props.iter())
        {
            if a.node_index != b.node_index
                || a.property_index != b.property_index
                || a.expr_type != b.expr_type
                || a.mapping != b.mapping
            {
                return false;
            }
        }
        for (a, b) in self.named_inputs.iter().zip(other.named_inputs.iter()) {
            if a.transform_node_index != b.transform_node_index {
                return false;
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Traverser (Exact `wuceffects.dll` `TraverseGraphicsEffectGraph` @ `0x16438`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum SubgraphRoot {
    GuestEffect {
        effect: *mut c_void,
        identity: usize,
    },
    /// Synthetic `CSingleInputCompositeEffect` wrapping a `NamedInput` into `GaussianBlur`
    /// (`0x14eea`) or wrapping an externally-implemented root effect (`0x149ab`).
    SyntheticSingleInputCompositeForSource {
        source_param: *mut c_void,
    },
    SyntheticSingleInputCompositeForRoot {
        inner_subgraph_idx: u32,
    },
}

struct NamedEffectRecord {
    name: String,
    interop: GuestComGuard,
    node_index: u32,
}

struct Traverser {
    graph: FlattenedEffectGraph,
    visited_effects: HashSet<usize>,
    subgraph_roots: Vec<SubgraphRoot>,
    /// Maps `ICompositionEffectSourceParameter` canonical identity -> subgraph root index of its
    /// synthetic `CSingleInputCompositeEffect` flattening wrapper (`FindSourceFlatteningEffect`).
    flattened_sources: HashMap<usize, u32>,
    named_effects: Vec<NamedEffectRecord>,
    /// Keep guest effect `IGraphicsEffect` references alive across pass 1 -> pass 2.
    pinned_effects: Vec<GuestComGuard>,
}

impl Traverser {
    fn new() -> Self {
        Self {
            graph: FlattenedEffectGraph {
                revision: Revision::Wuc17763,
                named_inputs: Vec::new(),
                subgraphs: Vec::new(),
                nodes: Vec::new(),
                animatable_props: Vec::new(),
            },
            visited_effects: HashSet::new(),
            subgraph_roots: Vec::new(),
            flattened_sources: HashMap::new(),
            named_effects: Vec::new(),
            pinned_effects: Vec::new(),
        }
    }

    unsafe fn run(
        &mut self,
        root_effect_raw: *mut c_void,
        animatable_properties: *mut c_void,
    ) -> Result<(), HRESULT> {
        let root_gfx = GuestComGuard(checked_com_qi(root_effect_raw, &IID_IGraphicsEffect)?);
        let root_ptr = root_gfx.as_ptr();
        self.pinned_effects.push(root_gfx);

        // Pass 1: Enumerate subgraphs and validate tree shape & effect types (`0x14c1c`).
        self.enumerate_effect_subgraphs(root_ptr, false, false, 0)?;

        // If the root effect itself is externally implemented (`GaussianBlur`), wrap it in
        // a trailing `CSingleInputCompositeEffect` subgraph (`0x14961..0x14a01`).
        let root_interop = GuestComGuard(checked_com_qi(root_ptr, &IID_IGraphicsEffectD2D1Interop)?);
        let root_clsid = read_effect_id(root_interop.as_ptr())?;
        let root_et = find_effect_type_index(root_clsid).ok_or(E_INVALIDARG)?;
        if EFFECT_TYPES[root_et].is_externally_implemented {
            let inner_sg = self
                .subgraph_roots
                .len()
                .checked_sub(1)
                .ok_or(E_INVALIDARG)? as u32;
            self.subgraph_roots
                .push(SubgraphRoot::SyntheticSingleInputCompositeForRoot {
                    inner_subgraph_idx: inner_sg,
                });
        }
        if self.subgraph_roots.is_empty() || self.subgraph_roots.len() > MAX_SUBGRAPHS {
            return Err(E_INVALIDARG);
        }

        // Pass 2: Materialize each subgraph and its nodes (`0x14a1c..0x14ab5`).
        let roots = self.subgraph_roots.clone();
        for (sg_idx, root) in roots.into_iter().enumerate() {
            let mut sg = EffectSubgraph {
                node_indices: Vec::new(),
                inputs: Vec::new(),
                has_gaussian_blur: false,
            };
            match root {
                SubgraphRoot::GuestEffect { effect, .. } => {
                    let _ = self.visit_effect(effect, sg_idx as u32, &mut sg, 0)?;
                }
                SubgraphRoot::SyntheticSingleInputCompositeForSource { source_param } => {
                    self.visit_synthetic_source_composite(source_param, sg_idx as u32, &mut sg)?;
                }
                SubgraphRoot::SyntheticSingleInputCompositeForRoot { inner_subgraph_idx } => {
                    self.visit_synthetic_root_composite(inner_subgraph_idx, sg_idx as u32, &mut sg)?;
                }
            }
            self.graph.subgraphs.push(sg);
        }

        // Pass 3: Resolve animatable properties (`0x15ecc`).
        self.visit_animatable_properties(animatable_properties)?;
        Ok(())
    }

    unsafe fn enumerate_effect_subgraphs(
        &mut self,
        effect_raw: *mut c_void,
        can_chain_into_parent: bool,
        under_external: bool,
        depth: usize,
    ) -> Result<(), HRESULT> {
        if depth > MAX_GRAPH_DEPTH {
            return Err(E_INVALIDARG);
        }
        let unk = GuestComGuard(checked_com_qi(effect_raw, &IID_IUnknown)?);
        let identity = unk.as_ptr() as usize;
        if !self.visited_effects.insert(identity) {
            return Err(E_INVALIDARG); // Non-tree shaped effect graph (cycle or shared node)
        }

        let interop = GuestComGuard(checked_com_qi(effect_raw, &IID_IGraphicsEffectD2D1Interop)?);
        let clsid = read_effect_id(interop.as_ptr())?;
        let et_idx = find_effect_type_index(clsid).ok_or(E_INVALIDARG)?;
        let spec = &EFFECT_TYPES[et_idx];

        if under_external && spec.is_scene_lighting {
            return Err(E_INVALIDARG);
        }

        let allows_chaining = spec.allows_chaining();
        let src_count = read_source_count(interop.as_ptr())?;
        if !spec.input_count.accepts(src_count) {
            return Err(E_INVALIDARG);
        }

        for idx in 0..src_count {
            let src_raw = read_source(interop.as_ptr(), idx)?;
            if src_raw.is_null() {
                if !spec.input_type.accepts(INPUT_TYPE_NONE) {
                    return Err(E_INVALIDARG);
                }
                continue;
            }
            let src_guard = GuestComGuard(src_raw);
            if let Ok(child_gfx_raw) = checked_com_qi(src_guard.as_ptr(), &IID_IGraphicsEffect) {
                let child_gfx = GuestComGuard(child_gfx_raw);
                let child_ptr = child_gfx.as_ptr();
                self.pinned_effects.push(child_gfx);
                self.enumerate_effect_subgraphs(
                    child_ptr,
                    allows_chaining || spec.is_scene_lighting,
                    under_external || spec.is_externally_implemented,
                    depth + 1,
                )?;
            } else if spec.is_externally_implemented {
                // Verify it's a source parameter, then wrap with a synthetic single-input
                // Composite subgraph (`0x14e7d..0x14fda`).
                let param = GuestComGuard(checked_com_qi(
                    src_guard.as_ptr(),
                    &IID_ICompositionEffectSourceParameter,
                )?);
                let param_unk = GuestComGuard(checked_com_qi(param.as_ptr(), &IID_IUnknown)?);
                let param_id = param_unk.as_ptr() as usize;
                if !self.flattened_sources.contains_key(&param_id) {
                    if self.subgraph_roots.len() >= MAX_SUBGRAPHS {
                        return Err(E_INVALIDARG);
                    }
                    let sg_idx = self.subgraph_roots.len() as u32;
                    let param_ptr = param.as_ptr();
                    self.pinned_effects.push(param);
                    self.subgraph_roots.push(
                        SubgraphRoot::SyntheticSingleInputCompositeForSource {
                            source_param: param_ptr,
                        },
                    );
                    self.flattened_sources.insert(param_id, sg_idx);
                }
            }
        }

        if !can_chain_into_parent || !allows_chaining {
            if self.subgraph_roots.len() >= MAX_SUBGRAPHS {
                return Err(E_INVALIDARG);
            }
            self.subgraph_roots.push(SubgraphRoot::GuestEffect {
                effect: effect_raw,
                identity,
            });
        }
        Ok(())
    }

    fn find_subgraph_for_effect(&self, identity: usize) -> Option<u32> {
        self.subgraph_roots
            .iter()
            .position(|r| matches!(r, SubgraphRoot::GuestEffect { identity: id, .. } if *id == identity))
            .map(|i| i as u32)
    }

    fn add_named_input(
        &mut self,
        name: String,
        is_transform: bool,
        is_border: bool,
    ) -> Result<u32, HRESULT> {
        if !is_valid_name_format(&name) {
            return Err(E_INVALIDARG);
        }
        if let Some(idx) = self
            .graph
            .named_inputs
            .iter()
            .position(|ni| anim_names_equal(&ni.name, &name))
        {
            let existing = &self.graph.named_inputs[idx];
            if is_transform
                || existing.transform_node_index != -1
                || is_border
                || existing.has_border
            {
                return Err(E_INVALIDARG);
            }
            return Ok(idx as u32);
        }
        if self.graph.named_inputs.len() >= MAX_NAMED_INPUTS {
            return Err(E_INVALIDARG);
        }
        let idx = self.graph.named_inputs.len() as u32;
        self.graph.named_inputs.push(NamedInput {
            name,
            transform_node_index: -1,
            has_border: is_border,
        });
        Ok(idx)
    }

    fn record_subgraph_input(sg: &mut EffectSubgraph, input: SubgraphInput) {
        if !sg.inputs.contains(&input) {
            sg.inputs.push(input);
        }
    }

    unsafe fn visit_synthetic_source_composite(
        &mut self,
        source_param: *mut c_void,
        sg_idx: u32,
        sg: &mut EffectSubgraph,
    ) -> Result<(), HRESULT> {
        let name = read_source_param_name(source_param)?;
        let input_idx = self.add_named_input(name, false, false)?;
        Self::record_subgraph_input(
            sg,
            SubgraphInput {
                is_subgraph: false,
                index: input_idx,
            },
        );
        if self.graph.nodes.len() >= MAX_EFFECT_NODES {
            return Err(E_INVALIDARG);
        }
        let node = EffectNode {
            effect_type_idx: COMPOSITE_EFFECT_TYPE_IDX,
            subgraph_index: sg_idx,
            inputs: vec![NodeInput {
                input_type: INPUT_TYPE_NAMED_INPUT,
                index: input_idx,
            }],
            animatable_masks: vec![0u16; EFFECT_TYPES[COMPOSITE_EFFECT_TYPE_IDX].props.len()],
            raw_props: vec![0u8; EFFECT_TYPES[COMPOSITE_EFFECT_TYPE_IDX].props_struct_size],
        };
        validate_effect_node(&node)?;
        let node_idx = self.graph.nodes.len() as u32;
        self.graph.nodes.push(node);
        sg.node_indices.push(node_idx);
        Ok(())
    }

    fn visit_synthetic_root_composite(
        &mut self,
        inner_sg_idx: u32,
        sg_idx: u32,
        sg: &mut EffectSubgraph,
    ) -> Result<(), HRESULT> {
        Self::record_subgraph_input(
            sg,
            SubgraphInput {
                is_subgraph: true,
                index: inner_sg_idx,
            },
        );
        if self.graph.nodes.len() >= MAX_EFFECT_NODES {
            return Err(E_INVALIDARG);
        }
        let node = EffectNode {
            effect_type_idx: COMPOSITE_EFFECT_TYPE_IDX,
            subgraph_index: sg_idx,
            inputs: vec![NodeInput {
                input_type: INPUT_TYPE_SUBGRAPH,
                index: inner_sg_idx,
            }],
            animatable_masks: vec![0u16; EFFECT_TYPES[COMPOSITE_EFFECT_TYPE_IDX].props.len()],
            raw_props: vec![0u8; EFFECT_TYPES[COMPOSITE_EFFECT_TYPE_IDX].props_struct_size],
        };
        validate_effect_node(&node)?;
        let node_idx = self.graph.nodes.len() as u32;
        self.graph.nodes.push(node);
        sg.node_indices.push(node_idx);
        Ok(())
    }

    unsafe fn visit_effect(
        &mut self,
        effect_raw: *mut c_void,
        sg_idx: u32,
        sg: &mut EffectSubgraph,
        depth: usize,
    ) -> Result<u32, HRESULT> {
        if depth > MAX_GRAPH_DEPTH {
            return Err(E_INVALIDARG);
        }
        let interop = GuestComGuard(checked_com_qi(effect_raw, &IID_IGraphicsEffectD2D1Interop)?);
        let clsid = read_effect_id(interop.as_ptr())?;
        let et_idx = find_effect_type_index(clsid).ok_or(E_INVALIDARG)?;
        let spec = &EFFECT_TYPES[et_idx];

        let src_count = read_source_count(interop.as_ptr())?;
        if !spec.input_count.accepts(src_count) {
            return Err(E_INVALIDARG);
        }

        // Visit inputs first (post-order node emission within subgraph).
        let mut inputs = Vec::with_capacity(src_count as usize);
        for i in 0..src_count {
            let src_raw = read_source(interop.as_ptr(), i)?;
            if src_raw.is_null() {
                if !spec.input_type.accepts(INPUT_TYPE_NONE) {
                    return Err(E_INVALIDARG);
                }
                inputs.push(NodeInput {
                    input_type: INPUT_TYPE_NONE,
                    index: 0,
                });
                continue;
            }
            let src_guard = GuestComGuard(src_raw);
            if let Ok(param_raw) =
                checked_com_qi(src_guard.as_ptr(), &IID_ICompositionEffectSourceParameter)
            {
                let param = GuestComGuard(param_raw);
                if spec.is_externally_implemented {
                    let param_unk = GuestComGuard(checked_com_qi(param.as_ptr(), &IID_IUnknown)?);
                    let wrapped_sg = *self
                        .flattened_sources
                        .get(&(param_unk.as_ptr() as usize))
                        .ok_or(E_INVALIDARG)?;
                    if !spec.input_type.accepts(INPUT_TYPE_SUBGRAPH) {
                        return Err(E_INVALIDARG);
                    }
                    Self::record_subgraph_input(
                        sg,
                        SubgraphInput {
                            is_subgraph: true,
                            index: wrapped_sg,
                        },
                    );
                    inputs.push(NodeInput {
                        input_type: INPUT_TYPE_SUBGRAPH,
                        index: wrapped_sg,
                    });
                } else {
                    let param_name = read_source_param_name(param.as_ptr())?;
                    let input_idx = self.add_named_input(
                        param_name,
                        spec.is_input_transform,
                        spec.is_input_border,
                    )?;
                    Self::record_subgraph_input(
                        sg,
                        SubgraphInput {
                            is_subgraph: false,
                            index: input_idx,
                        },
                    );
                    if !spec.input_type.accepts(INPUT_TYPE_NAMED_INPUT) {
                        return Err(E_INVALIDARG);
                    }
                    inputs.push(NodeInput {
                        input_type: INPUT_TYPE_NAMED_INPUT,
                        index: input_idx,
                    });
                }
            } else {
                let child_gfx = GuestComGuard(checked_com_qi(
                    src_guard.as_ptr(),
                    &IID_IGraphicsEffect,
                )?);
                let child_unk = GuestComGuard(checked_com_qi(child_gfx.as_ptr(), &IID_IUnknown)?);
                let child_id = child_unk.as_ptr() as usize;
                if let Some(child_sg) = self.find_subgraph_for_effect(child_id) {
                    if !spec.input_type.accepts(INPUT_TYPE_SUBGRAPH) {
                        return Err(E_INVALIDARG);
                    }
                    Self::record_subgraph_input(
                        sg,
                        SubgraphInput {
                            is_subgraph: true,
                            index: child_sg,
                        },
                    );
                    inputs.push(NodeInput {
                        input_type: INPUT_TYPE_SUBGRAPH,
                        index: child_sg,
                    });
                } else {
                    let child_node =
                        self.visit_effect(child_gfx.as_ptr(), sg_idx, sg, depth + 1)?;
                    if !spec.input_type.accepts(INPUT_TYPE_NODE) {
                        return Err(E_INVALIDARG);
                    }
                    inputs.push(NodeInput {
                        input_type: INPUT_TYPE_NODE,
                        index: child_node,
                    });
                }
            }
        }

        // Populate exact binary properties struct (`VisitEffectProperties` @ `0x15b4c`).
        let mut raw_props = vec![0u8; spec.props_struct_size];
        let get_prop = checked_com_slot(interop.as_ptr(), 6)?;
        for (prop_idx, meta) in spec.props.iter().enumerate() {
            let mut pv_raw: *mut c_void = null_mut();
            let hr = crate::call_guest8(
                get_prop,
                interop.as_ptr() as u64,
                prop_idx as u64,
                &mut pv_raw as *mut *mut c_void as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            if (pv_raw as usize) <= u16::MAX as usize {
                return Err(E_INVALIDARG);
            }
            let pv_guard = GuestComGuard(pv_raw);
            visit_effect_property(pv_guard.as_ptr(), meta, &mut raw_props)?;
        }

        if self.graph.nodes.len() >= MAX_EFFECT_NODES {
            return Err(E_INVALIDARG);
        }
        let node = EffectNode {
            effect_type_idx: et_idx,
            subgraph_index: sg_idx,
            inputs,
            animatable_masks: vec![0u16; spec.props.len()],
            raw_props,
        };
        validate_effect_node(&node)?;

        if spec.clsid == CLSID_D2D1GaussianBlur {
            sg.has_gaussian_blur = true;
        }
        let node_idx = self.graph.nodes.len() as u32;
        if spec.is_input_transform {
            if let Some(first) = node.inputs.first() {
                if first.input_type == INPUT_TYPE_NAMED_INPUT {
                    if let Some(ni) = self.graph.named_inputs.get_mut(first.index as usize) {
                        ni.transform_node_index = node_idx as i32;
                    }
                }
            }
        }
        self.graph.nodes.push(node);
        sg.node_indices.push(node_idx);

        // Optional effect name for animatable property lookup (`0x15497..0x15596`).
        let gfx = GuestComGuard(checked_com_qi(effect_raw, &IID_IGraphicsEffect)?);
        let get_name = checked_com_slot(gfx.as_ptr(), 6)?;
        let mut h: usize = 0;
        let hr = crate::call_guest8(
            get_name,
            gfx.as_ptr() as u64,
            &mut h as *mut usize as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let name = take_guest_hstring(h, MAX_NAME_UNITS)?;
        if !name.is_empty() {
            if !is_valid_name_format(&name) {
                return Err(E_INVALIDARG);
            }
            if self
                .named_effects
                .iter()
                .any(|e| anim_names_equal(&e.name, &name))
            {
                return Err(E_INVALIDARG); // Duplicate effect name
            }
            self.named_effects.push(NamedEffectRecord {
                name,
                interop,
                node_index: node_idx,
            });
        }

        Ok(node_idx)
    }

    unsafe fn visit_animatable_properties(
        &mut self,
        iterable_raw: *mut c_void,
    ) -> Result<(), HRESULT> {
        if iterable_raw.is_null() {
            return Ok(());
        }
        if (iterable_raw as usize) <= u16::MAX as usize {
            return Err(E_INVALIDARG);
        }
        let iterable = GuestComGuard(checked_com_qi(iterable_raw, &IID_IIterable_HSTRING)?);
        let first_fn = checked_com_slot(iterable.as_ptr(), 6)?;
        let mut iter_raw: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            first_fn,
            iterable.as_ptr() as u64,
            &mut iter_raw as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if iter_raw.is_null() {
            return Ok(());
        }
        if (iter_raw as usize) <= u16::MAX as usize {
            return Err(E_INVALIDARG);
        }
        let iter = GuestComGuard(iter_raw);
        let cur_fn = checked_com_slot(iter.as_ptr(), 6)?;
        let has_cur_fn = checked_com_slot(iter.as_ptr(), 7)?;
        let move_next_fn = checked_com_slot(iter.as_ptr(), 8)?;

        loop {
            let mut has_cur: u8 = 0;
            let hr = crate::call_guest8(
                has_cur_fn,
                iter.as_ptr() as u64,
                &mut has_cur as *mut u8 as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            if has_cur == 0 {
                break;
            }
            if self.graph.animatable_props.len() >= MAX_ANIMATABLE_PROPS {
                return Err(E_INVALIDARG);
            }
            let mut h: usize = 0;
            let hr = crate::call_guest8(
                cur_fn,
                iter.as_ptr() as u64,
                &mut h as *mut usize as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            let full_name = take_guest_hstring(h, MAX_ANIM_NAME_UNITS)?;
            self.visit_animatable_property(&full_name)?;

            let mut moved: u8 = 0;
            let hr = crate::call_guest8(
                move_next_fn,
                iter.as_ptr() as u64,
                &mut moved as *mut u8 as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            if moved == 0 {
                break;
            }
        }
        Ok(())
    }

    unsafe fn visit_animatable_property(&mut self, full_name: &str) -> Result<(), HRESULT> {
        if full_name.is_empty() {
            return Err(E_INVALIDARG);
        }
        if self
            .graph
            .animatable_props
            .iter()
            .any(|p| anim_names_equal(&p.name, full_name))
        {
            return Err(E_INVALIDARG); // Multiply defined animatable property
        }
        let Some((eff_name, prop_name)) = full_name.split_once('.') else {
            return Err(E_INVALIDARG); // Exact Windows rule: must be `<EffectName>.<PropertyName>`
        };
        if !is_valid_name_format(eff_name) || !is_valid_name_format(prop_name) {
            return Err(E_INVALIDARG);
        }
        let rec = self
            .named_effects
            .iter()
            .find(|e| anim_names_equal(&e.name, eff_name))
            .ok_or(E_INVALIDARG)?;
        let node_index = rec.node_index;
        let interop = rec.interop.as_ptr();

        let get_mapping = checked_com_slot(interop, 4)?;
        let mut wide: Vec<u16> = prop_name.encode_utf16().collect();
        wide.push(0);
        let mut prop_index: u32 = 0;
        let mut mapping: u32 = 0;
        let hr = crate::call_guest8(
            get_mapping,
            interop as u64,
            wide.as_ptr() as u64,
            &mut prop_index as *mut u32 as u64,
            &mut mapping as *mut u32 as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 || mapping == 0 {
            return Err(E_INVALIDARG);
        }

        let node = self
            .graph
            .nodes
            .get_mut(node_index as usize)
            .ok_or(E_INVALIDARG)?;
        let spec = &EFFECT_TYPES[node.effect_type_idx];
        let meta = spec.props.get(prop_index as usize).ok_or(E_INVALIDARG)?;
        let expr_type = animatable_expr_type(meta, mapping)?;
        let mask = target_component_mask(mapping);
        let existing_mask = node.animatable_masks[prop_index as usize];
        if (existing_mask & mask) != 0 {
            return Err(E_INVALIDARG); // Aliasing animatable property components
        }
        node.animatable_masks[prop_index as usize] = existing_mask | mask;

        self.graph.animatable_props.push(AnimatableProperty {
            name: full_name.to_string(),
            node_index,
            property_index: prop_index,
            expr_type,
            mapping,
        });
        Ok(())
    }
}

unsafe fn read_effect_id(interop: *mut c_void) -> Result<Guid, HRESULT> {
    let get_id = checked_com_slot(interop, 3)?;
    let mut clsid = GUID_NULL;
    let hr = crate::call_guest8(
        get_id,
        interop as u64,
        &mut clsid as *mut Guid as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(clsid)
    }
}

unsafe fn read_source_count(interop: *mut c_void) -> Result<u32, HRESULT> {
    let get_src_count = checked_com_slot(interop, 8)?;
    let mut count: u32 = 0;
    let hr = crate::call_guest8(
        get_src_count,
        interop as u64,
        &mut count as *mut u32 as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(count)
    }
}

unsafe fn read_source(interop: *mut c_void, idx: u32) -> Result<*mut c_void, HRESULT> {
    let get_src = checked_com_slot(interop, 7)?;
    let mut src: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        get_src,
        interop as u64,
        idx as u64,
        &mut src as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if !src.is_null() && (src as usize) <= u16::MAX as usize {
        return Err(E_INVALIDARG);
    }
    Ok(src)
}

unsafe fn read_source_param_name(param: *mut c_void) -> Result<String, HRESULT> {
    let get_name = checked_com_slot(param, 6)?;
    let mut h: usize = 0;
    let hr = crate::call_guest8(
        get_name,
        param as u64,
        &mut h as *mut usize as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    take_guest_hstring(h, MAX_NAME_UNITS)
}

/// Exact `Traverser::VisitEffectProperty` (`0x15c24`).
unsafe fn visit_effect_property(
    pv_raw: *mut c_void,
    meta: &EffectPropMeta,
    dst_props: &mut [u8],
) -> Result<(), HRESULT> {
    let pv_iface = GuestComGuard(checked_com_qi(pv_raw, &IID_IPropertyValue)?);
    let pv = pv_iface.as_ptr();
    let get_type = checked_com_slot(pv, 6)?;
    let mut ptype: i32 = 0;
    let hr = crate::call_guest8(
        get_type,
        pv as u64,
        &mut ptype as *mut i32 as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }

    let (base_type, count, bytes): (i32, u32, Vec<u8>) = match ptype {
        PT_INT32 => {
            let f = checked_com_slot(pv, 11)?;
            let mut v = 0i32;
            let hr = crate::call_guest8(f, pv as u64, &mut v as *mut i32 as u64, 0, 0, 0, 0, 0, 0)
                as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            (PT_INT32, 1, v.to_le_bytes().to_vec())
        }
        PT_UINT32 => {
            let f = checked_com_slot(pv, 12)?;
            let mut v = 0u32;
            let hr = crate::call_guest8(f, pv as u64, &mut v as *mut u32 as u64, 0, 0, 0, 0, 0, 0)
                as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            (PT_UINT32, 1, v.to_le_bytes().to_vec())
        }
        PT_SINGLE => {
            let f = checked_com_slot(pv, 15)?;
            let mut v = 0.0f32;
            let hr = crate::call_guest8(f, pv as u64, &mut v as *mut f32 as u64, 0, 0, 0, 0, 0, 0)
                as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            (PT_SINGLE, 1, v.to_le_bytes().to_vec())
        }
        PT_BOOLEAN => {
            let f = checked_com_slot(pv, 18)?;
            let mut v = 0u8;
            let hr = crate::call_guest8(f, pv as u64, &mut v as *mut u8 as u64, 0, 0, 0, 0, 0, 0)
                as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            (PT_BOOLEAN, 1, vec![u8::from(v != 0)])
        }
        PT_SINGLE_ARRAY => {
            let f = checked_com_slot(pv, 33)?;
            let mut arr_count: u32 = 0;
            let mut arr_ptr: *mut u8 = null_mut();
            let hr = crate::call_guest8(
                f,
                pv as u64,
                &mut arr_count as *mut u32 as u64,
                &mut arr_ptr as *mut *mut u8 as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr < 0 {
                return Err(hr);
            }
            let extent = if arr_ptr.is_null() { None } else {
                crate::misc::combase::malloc::extent(arr_ptr.cast())
            };
            let read_res = if arr_count == 0 {
                Ok(Vec::new())
            } else if arr_count != meta.component_count || (arr_ptr as usize) <= u16::MAX as usize {
                Err(E_INVALIDARG)
            } else {
                let byte_len = (arr_count as usize).checked_mul(4).ok_or(E_INVALIDARG)?;
                let mut buf = vec![0u8; byte_len];
                if extent.is_some_and(|n| n >= byte_len) && guest_readable(arr_ptr as usize, byte_len)
                    && read_guest_io_bytes(arr_ptr, &mut buf).is_ok()
                {
                    Ok(buf)
                } else {
                    Err(E_POINTER)
                }
            };
            if extent.is_some() {
                CoTaskMemFree(arr_ptr.cast());
            }
            (PT_SINGLE, arr_count, read_res?)
        }
        _ => return Err(E_INVALIDARG),
    };

    if base_type != meta.prop_type || count != meta.component_count {
        return Err(E_INVALIDARG);
    }
    let end = meta.offset.checked_add(bytes.len()).ok_or(E_INVALIDARG)?;
    let dst = dst_props.get_mut(meta.offset..end).ok_or(E_INVALIDARG)?;
    dst.copy_from_slice(&bytes);

    if meta.bounds != FloatBounds::None {
        let val = f32::from_le_bytes(dst[0..4].try_into().map_err(|_| E_INVALIDARG)?);
        if meta.bounds.is_out_of_bounds(val) {
            return Err(E_INVALIDARG);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Exact `wuceffects.dll` Wire Format Serialization & Deserialization
// (`FlattenedEffectGraph::Serialize` @ `0x11ecc`, ctor @ `0x11b38`)
// ---------------------------------------------------------------------------

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_utf16_string(out: &mut Vec<u8>, s: &str, max_units: usize) -> Result<(), HRESULT> {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() > max_units {
        return Err(E_INVALIDARG);
    }
    push_u32(out, units.len() as u32);
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(())
}

fn serialize_graph(graph: &FlattenedEffectGraph) -> Result<Arc<[u8]>, HRESULT> {
    if graph.named_inputs.len() > MAX_NAMED_INPUTS
        || graph.subgraphs.is_empty()
        || graph.subgraphs.len() > MAX_SUBGRAPHS
        || graph.nodes.is_empty()
        || graph.nodes.len() > MAX_EFFECT_NODES
        || graph.animatable_props.len() > MAX_ANIMATABLE_PROPS
    {
        return Err(E_INVALIDARG);
    }

    let mut out = Vec::with_capacity(256);

    // Section 1: NamedInputs (`0x12600`)
    push_u32(&mut out, graph.named_inputs.len() as u32);
    for ni in &graph.named_inputs {
        push_utf16_string(&mut out, &ni.name, MAX_NAME_UNITS)?;
        out.extend_from_slice(&ni.transform_node_index.to_le_bytes());
        if graph.revision == Revision::Wuc17763 {
            out.push(u8::from(ni.has_border));
        }
    }

    // Section 2: EffectSubgraphs (`0x126f0`)
    push_u32(&mut out, graph.subgraphs.len() as u32);
    for sg in &graph.subgraphs {
        push_u32(&mut out, sg.node_indices.len() as u32);
        for &idx in &sg.node_indices {
            push_u32(&mut out, idx);
        }
        push_u32(&mut out, sg.inputs.len() as u32);
        for inp in &sg.inputs {
            // Exact 8-byte `SubgraphInput`: `{ bool is_subgraph; u8 pad[3]; u32 index; }`
            out.push(u8::from(inp.is_subgraph));
            out.extend_from_slice(&[0u8; 3]);
            push_u32(&mut out, inp.index);
        }
        out.push(u8::from(sg.has_gaussian_blur));
    }

    // Section 3: EffectNodes (`0x12880`)
    push_u32(&mut out, graph.nodes.len() as u32);
    for node in &graph.nodes {
        let spec = &EFFECT_TYPES[node.effect_type_idx];
        out.extend_from_slice(&spec.clsid.to_bytes());
        if graph.revision == Revision::Wuc17763 {
            push_u32(&mut out, node.subgraph_index);
        }
        push_u32(&mut out, node.inputs.len() as u32);
        for inp in &node.inputs {
            push_u32(&mut out, inp.input_type);
            push_u32(&mut out, inp.index);
        }
        for &mask in &node.animatable_masks {
            out.extend_from_slice(&mask.to_le_bytes());
        }
        out.extend_from_slice(&node.raw_props);
    }

    // Section 4: AnimatableProperties (`0x12a14`)
    push_u32(&mut out, graph.animatable_props.len() as u32);
    for ap in &graph.animatable_props {
        push_utf16_string(&mut out, &ap.name, MAX_ANIM_NAME_UNITS)?;
        push_u32(&mut out, ap.node_index);
        push_u32(&mut out, ap.property_index);
        push_u32(&mut out, ap.expr_type);
        push_u32(&mut out, ap.mapping);
    }

    if out.len() > MAX_WIRE_BYTES {
        return Err(E_INVALIDARG);
    }
    Ok(Arc::from(out.into_boxed_slice()))
}

struct WireReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], HRESULT> {
        let end = self.pos.checked_add(len).ok_or(E_INVALIDARG)?;
        if end > self.buf.len() {
            return Err(E_INVALIDARG);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_u8(&mut self) -> Result<u8, HRESULT> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, HRESULT> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, HRESULT> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, HRESULT> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Exact `BufferReader::ReadString` (`0x11a7c`).
    fn read_utf16_string(&mut self, max_units: usize) -> Result<String, HRESULT> {
        let len = self.read_u32()? as usize;
        if len > max_units {
            return Err(E_INVALIDARG);
        }
        let byte_len = len.checked_mul(2).ok_or(E_INVALIDARG)?;
        let raw = self.read_bytes(byte_len)?;
        let mut units = Vec::with_capacity(len);
        for chunk in raw.chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                return Err(E_INVALIDARG);
            }
            units.push(u);
        }
        String::from_utf16(&units).map_err(|_| E_INVALIDARG)
    }
}

fn deserialize_graph(bytes: &[u8]) -> Result<FlattenedEffectGraph, HRESULT> {
    decode_graph(bytes, Revision::Wuc17763).or_else(|hr| {
        decode_graph(bytes, Revision::Dcomp14393).map_err(|_| hr)
    })
}

fn decode_graph(bytes: &[u8], revision: Revision) -> Result<FlattenedEffectGraph, HRESULT> {
    if bytes.is_empty() || bytes.len() > MAX_WIRE_BYTES {
        return Err(E_INVALIDARG);
    }
    let mut r = WireReader::new(bytes);

    // Section 1: NamedInputs (`0x11f58`)
    let input_count = r.read_u32()? as usize;
    let rs1 = revision == Revision::Dcomp14393;
    if input_count > MAX_NAMED_INPUTS || (rs1 && input_count != 1) {
        return Err(E_INVALIDARG);
    }
    let mut named_inputs = Vec::with_capacity(input_count);
    for _ in 0..input_count {
        let name = r.read_utf16_string(MAX_NAME_UNITS)?;
        if !is_valid_name_format(&name) {
            return Err(E_INVALIDARG);
        }
        if named_inputs
            .iter()
            .any(|ni: &NamedInput| anim_names_equal(&ni.name, &name))
        {
            return Err(E_INVALIDARG);
        }
        let transform_node_index = r.read_i32()?;
        let has_border = if rs1 {
            if transform_node_index != -1 {
                return Err(E_INVALIDARG);
            }
            false
        } else {
            match r.read_u8()? {
                0 => false,
                1 => true,
                _ => return Err(E_INVALIDARG),
            }
        };
        named_inputs.push(NamedInput {
            name,
            transform_node_index,
            has_border,
        });
    }

    // Section 2: EffectSubgraphs (`0x120a0`)
    let sg_count = r.read_u32()? as usize;
    if sg_count == 0 || sg_count > MAX_SUBGRAPHS {
        return Err(E_INVALIDARG);
    }
    let mut subgraphs = Vec::with_capacity(sg_count);
    for sg_idx in 0..sg_count {
        let sg_node_count = r.read_u32()? as usize;
        if sg_node_count == 0 || sg_node_count > MAX_EFFECT_NODES {
            return Err(E_INVALIDARG);
        }
        let mut node_indices = Vec::with_capacity(sg_node_count);
        for _ in 0..sg_node_count {
            node_indices.push(r.read_u32()?);
        }
        let sg_in_count = r.read_u32()? as usize;
        if sg_in_count > MAX_NAMED_INPUTS + MAX_SUBGRAPHS {
            return Err(E_INVALIDARG);
        }
        let mut sg_inputs = Vec::with_capacity(sg_in_count);
        for _ in 0..sg_in_count {
            let raw8 = r.read_bytes(8)?;
            let is_subgraph = match raw8[0] {
                0 => false,
                1 => true,
                _ => return Err(E_INVALIDARG),
            };
            let index = u32::from_le_bytes([raw8[4], raw8[5], raw8[6], raw8[7]]);
            if is_subgraph {
                if (index as usize) >= sg_idx {
                    return Err(E_INVALIDARG);
                }
            } else if (index as usize) >= input_count {
                return Err(E_INVALIDARG);
            }
            sg_inputs.push(SubgraphInput { is_subgraph, index });
        }
        let has_gaussian_blur = match r.read_u8()? {
            0 => false,
            1 => true,
            _ => return Err(E_INVALIDARG),
        };
        // The 14393 stream does not store a subgraph index in each
        // node. Only accept the unambiguous one-node-per-stage chain.
        if rs1 && !rs1::chain_stage(sg_idx, &node_indices, &sg_inputs, has_gaussian_blur) {
            return Err(E_INVALIDARG);
        }
        subgraphs.push(EffectSubgraph {
            node_indices,
            inputs: sg_inputs,
            has_gaussian_blur,
        });
    }

    // Section 3: EffectNodes (`0x122d0` + `0x11c48`)
    let node_count = r.read_u32()? as usize;
    if node_count == 0 || node_count > MAX_EFFECT_NODES {
        return Err(E_INVALIDARG);
    }
    let mut nodes = Vec::with_capacity(node_count);
    for cur_node_idx in 0..node_count {
        let clsid_bytes = r.read_bytes(16)?;
        let mut arr = [0u8; 16];
        arr.copy_from_slice(clsid_bytes);
        let clsid = Guid::from_bytes(arr);
        let et_idx = find_effect_type_index(clsid).ok_or(E_INVALIDARG)?;
        let spec = &EFFECT_TYPES[et_idx];

        let subgraph_index = if rs1 {
            if clsid != CLSID_D2D1GaussianBlur {
                return Err(E_INVALIDARG);
            }
            cur_node_idx as u32
        } else {
            r.read_u32()?
        };
        if (subgraph_index as usize) >= sg_count {
            return Err(E_INVALIDARG);
        }
        let node_in_count = r.read_u32()?;
        if !spec.input_count.accepts(node_in_count) {
            return Err(E_INVALIDARG);
        }
        let mut node_inputs = Vec::with_capacity(node_in_count as usize);
        for _ in 0..node_in_count {
            let input_type = r.read_u32()?;
            let index = r.read_u32()?;
            if !spec.input_type.accepts(input_type) {
                return Err(E_INVALIDARG);
            }
            match input_type {
                INPUT_TYPE_NONE => {
                    if index != 0 {
                        return Err(E_INVALIDARG);
                    }
                }
                INPUT_TYPE_NODE => {
                    if (index as usize) >= cur_node_idx {
                        return Err(E_INVALIDARG);
                    }
                }
                INPUT_TYPE_NAMED_INPUT => {
                    if (index as usize) >= input_count {
                        return Err(E_INVALIDARG);
                    }
                }
                INPUT_TYPE_SUBGRAPH => {
                    if (index as usize) >= (subgraph_index as usize) {
                        return Err(E_INVALIDARG);
                    }
                }
                _ => return Err(E_INVALIDARG),
            }
            node_inputs.push(NodeInput { input_type, index });
        }

        let mut animatable_masks = Vec::with_capacity(spec.props.len());
        for meta in spec.props {
            let mask = r.read_u16()?;
            if mask != 0 && meta.prop_type != PT_SINGLE {
                return Err(E_INVALIDARG);
            }
            animatable_masks.push(mask);
        }
        let raw_props = r.read_bytes(spec.props_struct_size)?.to_vec();
        if rs1
            && (raw_props.get(8..12) != Some(&1u32.to_le_bytes()[..])
                || node_inputs.as_slice() != [rs1::source(cur_node_idx)])
        {
            return Err(E_INVALIDARG);
        }

        let node = EffectNode {
            effect_type_idx: et_idx,
            subgraph_index,
            inputs: node_inputs,
            animatable_masks,
            raw_props,
        };
        validate_effect_node(&node)?;
        nodes.push(node);
    }

    // Cross-validate subgraph node references, blur flags, and named input transform indices.
    let mut node_seen_in_subgraph = vec![false; node_count];
    for (sg_idx, sg) in subgraphs.iter().enumerate() {
        let mut computed_blur = false;
        for &ni in &sg.node_indices {
            let idx = ni as usize;
            let node = nodes.get(idx).ok_or(E_INVALIDARG)?;
            if node.subgraph_index as usize != sg_idx || node_seen_in_subgraph[idx] {
                return Err(E_INVALIDARG);
            }
            node_seen_in_subgraph[idx] = true;
            if EFFECT_TYPES[node.effect_type_idx].clsid == CLSID_D2D1GaussianBlur {
                computed_blur = true;
            }
        }
        if sg.has_gaussian_blur != computed_blur {
            return Err(E_INVALIDARG);
        }
    }
    if node_seen_in_subgraph.iter().any(|&seen| !seen) {
        return Err(E_INVALIDARG);
    }
    for ni in &named_inputs {
        if ni.transform_node_index < -1
            || (ni.transform_node_index >= 0 && (ni.transform_node_index as usize) >= node_count)
        {
            return Err(E_INVALIDARG);
        }
    }

    // Section 4: AnimatableProperties (`0x12380`)
    let anim_count = r.read_u32()? as usize;
    if anim_count > MAX_ANIMATABLE_PROPS || (rs1 && anim_count != 0) {
        return Err(E_INVALIDARG);
    }
    let mut seen_masks: Vec<Vec<u16>> = nodes
        .iter()
        .map(|n| vec![0u16; n.animatable_masks.len()])
        .collect();
    let mut animatable_props = Vec::with_capacity(anim_count);
    for _ in 0..anim_count {
        let name = r.read_utf16_string(MAX_ANIM_NAME_UNITS)?;
        let Some((eff_name, prop_name)) = name.split_once('.') else {
            return Err(E_INVALIDARG);
        };
        if !is_valid_name_format(eff_name) || !is_valid_name_format(prop_name) {
            return Err(E_INVALIDARG);
        }
        if animatable_props
            .iter()
            .any(|p: &AnimatableProperty| anim_names_equal(&p.name, &name))
        {
            return Err(E_INVALIDARG);
        }
        let node_index = r.read_u32()?;
        let property_index = r.read_u32()?;
        let expr_type = r.read_u32()?;
        let mapping = r.read_u32()?;
        let node = nodes.get(node_index as usize).ok_or(E_INVALIDARG)?;
        let meta = EFFECT_TYPES[node.effect_type_idx]
            .props
            .get(property_index as usize)
            .ok_or(E_INVALIDARG)?;
        if animatable_expr_type(meta, mapping)? != expr_type {
            return Err(E_INVALIDARG);
        }
        let mask = target_component_mask(mapping);
        let declared = node.animatable_masks[property_index as usize];
        let seen = &mut seen_masks[node_index as usize][property_index as usize];
        if (declared & mask) != mask || (*seen & mask) != 0 {
            return Err(E_INVALIDARG);
        }
        *seen |= mask;
        animatable_props.push(AnimatableProperty {
            name,
            node_index,
            property_index,
            expr_type,
            mapping,
        });
    }
    for (node, seen) in nodes.iter().zip(seen_masks.iter()) {
        if node.animatable_masks != *seen {
            return Err(E_INVALIDARG);
        }
    }

    // Reject trailing garbage bytes.
    if r.pos != bytes.len() {
        return Err(E_INVALIDARG);
    }

    Ok(FlattenedEffectGraph {
        revision,
        named_inputs,
        subgraphs,
        nodes,
        animatable_props,
    })
}

// ---------------------------------------------------------------------------
// Private Rust Ownership Runtime Tables (Guest Stub = VTable Pointer Only)
// ---------------------------------------------------------------------------

#[repr(C)]
struct GuestComStub {
    #[allow(dead_code)]
    vtbl: *const usize,
}

struct SerializedEntry {
    refs: u32,
    bytes: Arc<[u8]>,
}

struct WrappedStringEntry {
    refs: u32,
    cstr: Arc<[u8]>,
}

struct EffectDescEntry {
    refs: u32,
    graph: Arc<FlattenedEffectGraph>,
}

static LIVE_EFFECT_DESCRIPTIONS: LazyLock<Mutex<HashMap<usize, EffectDescEntry>>> =
    LazyLock::new(Default::default);
static LIVE_SERIALIZED_BUFFERS: LazyLock<Mutex<HashMap<usize, SerializedEntry>>> =
    LazyLock::new(Default::default);
static LIVE_WRAPPED_STRINGS: LazyLock<Mutex<HashMap<usize, WrappedStringEntry>>> =
    LazyLock::new(Default::default);

fn alloc_guest_stub(vtbl: *const usize) -> usize {
    Box::into_raw(Box::new(GuestComStub { vtbl })) as usize
}

unsafe fn free_guest_stub(addr: usize) {
    drop(Box::from_raw(addr as *mut GuestComStub));
}

// --- 1. IWrappedString (vtable @ 0x21dc0, 3 slots) ---

unsafe extern "win64" fn wrapped_str_add_ref(this: *mut c_void) -> u32 {
    let mut map = LIVE_WRAPPED_STRINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe extern "win64" fn wrapped_str_release(this: *mut c_void) -> u32 {
    let key = this as usize;
    let removed = {
        let mut map = LIVE_WRAPPED_STRINGS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&key) else {
            return 0;
        };
        if entry.refs > 1 {
            entry.refs -= 1;
            return entry.refs;
        }
        map.remove(&key)
    };
    if removed.is_some() {
        free_guest_stub(key);
    }
    0
}

unsafe extern "win64" fn wrapped_str_get(this: *mut c_void) -> *const u8 {
    let map = LIVE_WRAPPED_STRINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.get(&(this as usize))
        .map(|e| e.cstr.as_ptr())
        .unwrap_or(null())
}

fn wrapped_string_vtbl() -> *const usize {
    static V: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            wrapped_str_add_ref as *const () as usize, // 0 (+0x00) AddRef
            wrapped_str_release as *const () as usize, // 1 (+0x08) Release
            wrapped_str_get as *const () as usize,     // 2 (+0x10) Get
        ]
    })
}

fn new_wrapped_string(cstr_bytes: Vec<u8>) -> *mut c_void {
    let key = alloc_guest_stub(wrapped_string_vtbl());
    let entry = WrappedStringEntry {
        refs: 1,
        cstr: Arc::from(cstr_bytes.into_boxed_slice()),
    };
    LIVE_WRAPPED_STRINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, entry);
    key as *mut c_void
}

// --- 2. ISerializedEffectDescription (vtable @ 0x21b30, 4 slots) ---

unsafe extern "win64" fn ser_add_ref(this: *mut c_void) -> u32 {
    let mut map = LIVE_SERIALIZED_BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

unsafe extern "win64" fn ser_release(this: *mut c_void) -> u32 {
    let key = this as usize;
    let removed = {
        let mut map = LIVE_SERIALIZED_BUFFERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&key) else {
            return 0;
        };
        if entry.refs > 1 {
            entry.refs -= 1;
            return entry.refs;
        }
        map.remove(&key)
    };
    if removed.is_some() {
        free_guest_stub(key);
    }
    0
}

unsafe extern "win64" fn ser_get_size(this: *mut c_void) -> u32 {
    let map = LIVE_SERIALIZED_BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.get(&(this as usize))
        .map(|e| e.bytes.len() as u32)
        .unwrap_or(0)
}

unsafe extern "win64" fn ser_get_buffer(this: *mut c_void) -> *const u8 {
    let map = LIVE_SERIALIZED_BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.get(&(this as usize))
        .map(|e| e.bytes.as_ptr())
        .unwrap_or(null())
}

fn serialized_vtbl() -> *const usize {
    static V: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            ser_add_ref as *const () as usize,    // 0 (+0x00) AddRef
            ser_release as *const () as usize,    // 1 (+0x08) Release
            ser_get_size as *const () as usize,   // 2 (+0x10) GetBufferSize
            ser_get_buffer as *const () as usize, // 3 (+0x18) GetBuffer
        ]
    })
}

fn new_serialized_buffer(bytes: Arc<[u8]>) -> *mut c_void {
    let key = alloc_guest_stub(serialized_vtbl());
    let entry = SerializedEntry { refs: 1, bytes };
    LIVE_SERIALIZED_BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, entry);
    key as *mut c_void
}

// --- 3. IEffectDescription (vtable @ 0x21df0, 19 slots) ---

fn lookup_effect_graph(ptr: *const c_void) -> Option<Arc<FlattenedEffectGraph>> {
    let map = LIVE_EFFECT_DESCRIPTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entry = map.get(&(ptr as usize))?;
    // The map owns the allocation while locked. Only accept intact headers
    // for graph operations. A cached AddRef/Release must still balance the
    // private count even if the guest overwrote its vtable pointer.
    let table = unsafe { ptr.cast::<*const usize>().read_unaligned() };
    (table == entry.graph.description_table()).then(|| entry.graph.clone())
}

unsafe extern "win64" fn fx_desc_add_ref(this: *mut c_void) -> u32 {
    let mut map = LIVE_EFFECT_DESCRIPTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    let Some(next) = entry.refs.checked_add(1) else {
        return 0;
    };
    entry.refs = next;
    next
}

unsafe extern "win64" fn fx_desc_release(this: *mut c_void) -> u32 {
    let key = this as usize;
    let mut map = LIVE_EFFECT_DESCRIPTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&key) else {
        return 0;
    };
    entry.refs -= 1;
    if entry.refs != 0 {
        return entry.refs;
    }
    let _removed = map.remove(&key);
    drop(map);
    free_guest_stub(key);
    0
}

unsafe extern "win64" fn fx_desc_get_animatable_property_count(this: *const c_void) -> u32 {
    lookup_effect_graph(this)
        .map(|g| g.animatable_props.len() as u32)
        .unwrap_or(0)
}

/// Slot 3 (`+0x18`): `void GetAnimatablePropertyDesc(u32, HSTRING*, DCOMPOSITION_EXPRESSION_TYPE*, void*)`
/// Verified `void` return and individually optional out-params (`0xff70`).
unsafe extern "win64" fn fx_desc_get_animatable_property_desc(
    this: *const c_void,
    index: u32,
    out_name: *mut usize,
    out_type: *mut u32,
    out_value: *mut u8,
) {
    if !out_name.is_null() && guest_writable(out_name as usize, size_of::<usize>()) {
        let _ = write_guest_usize(out_name.cast(), 0);
    }
    let Some(graph) = lookup_effect_graph(this) else {
        return;
    };
    let Some(prop) = graph.animatable_props.get(index as usize) else {
        return;
    };

    if !out_name.is_null() && guest_writable(out_name as usize, size_of::<usize>()) {
        if let Ok(hstr) = rust_to_hstring(&prop.name) {
            if write_guest_usize(out_name.cast(), hstr).is_err() {
                let _ = WindowsDeleteString(hstr);
            }
        }
    }
    if !out_type.is_null() && guest_writable(out_type as usize, size_of::<u32>()) {
        let _ = write_guest_u32(out_type.cast(), prop.expr_type);
    }
    if !out_value.is_null() {
        if let Some(node) = graph.nodes.get(prop.node_index as usize) {
            if let Some(meta) = EFFECT_TYPES[node.effect_type_idx]
                .props
                .get(prop.property_index as usize)
            {
                if let Ok((byte_len, buf)) = reverse_map_value(meta, prop.mapping, &node.raw_props)
                {
                    if guest_writable(out_value as usize, byte_len) {
                        let _ = write_guest_bytes(out_value, &buf[..byte_len]);
                    }
                }
            }
        }
    }
}

unsafe extern "win64" fn fx_desc_get_graph_input_count(this: *const c_void) -> u32 {
    lookup_effect_graph(this)
        .map(|g| g.named_inputs.len() as u32)
        .unwrap_or(0)
}

/// Slot 5 (`+0x28`): `void GetInputName(u32, HSTRING*)` (verified `void` return @ `0xfe60`).
unsafe extern "win64" fn fx_desc_get_input_name(
    this: *const c_void,
    index: u32,
    out_name: *mut usize,
) {
    if !guest_writable(out_name as usize, size_of::<usize>()) {
        return;
    }
    let _ = write_guest_usize(out_name.cast(), 0);
    let Some(graph) = lookup_effect_graph(this) else {
        return;
    };
    let Some(ni) = graph.named_inputs.get(index as usize) else {
        return;
    };
    if let Ok(hstr) = rust_to_hstring(&ni.name) {
        if write_guest_usize(out_name.cast(), hstr).is_err() {
            let _ = WindowsDeleteString(hstr);
        }
    }
}

unsafe extern "win64" fn fx_desc_get_subgraph_count(this: *const c_void) -> u32 {
    lookup_effect_graph(this)
        .map(|g| g.subgraphs.len() as u32)
        .unwrap_or(0)
}

unsafe extern "win64" fn fx_desc_get_subgraph_input_count(
    this: *const c_void,
    subgraph_index: u32,
) -> u32 {
    lookup_effect_graph(this)
        .and_then(|g| g.subgraphs.get(subgraph_index as usize).map(|s| s.inputs.len() as u32))
        .unwrap_or(0)
}

unsafe extern "win64" fn fx_desc_find_animatable_property(
    this: *const c_void,
    name: usize,
    out_index: *mut u32,
) -> u8 {
    if !guest_writable(out_index as usize, size_of::<u32>()) {
        return 0;
    }
    let _ = write_guest_u32(out_index.cast(), 0);
    let Some(graph) = lookup_effect_graph(this) else {
        return 0;
    };
    let Ok(needle) = checked_hstring(name) else {
        return 0;
    };
    if let Some(idx) = graph
        .animatable_props
        .iter()
        .position(|p| anim_names_equal(&p.name, &needle))
    {
        if write_guest_u32(out_index.cast(), idx as u32).is_ok() {
            return 1;
        }
    }
    0
}

unsafe extern "win64" fn fx_desc_find_input(
    this: *const c_void,
    name: usize,
    out_index: *mut u32,
) -> u8 {
    if !guest_writable(out_index as usize, size_of::<u32>()) {
        return 0;
    }
    let _ = write_guest_u32(out_index.cast(), 0);
    let Some(graph) = lookup_effect_graph(this) else {
        return 0;
    };
    let Ok(needle) = checked_hstring(name) else {
        return 0;
    };
    if let Some(idx) = graph
        .named_inputs
        .iter()
        .position(|ni| anim_names_equal(&ni.name, &needle))
    {
        if write_guest_u32(out_index.cast(), idx as u32).is_ok() {
            return 1;
        }
    }
    0
}

unsafe extern "win64" fn fx_desc_is_input_transformed(this: *const c_void, index: u32) -> u8 {
    lookup_effect_graph(this)
        .and_then(|g| g.named_inputs.get(index as usize).map(|ni| ni.transform_node_index >= 0))
        .map(u8::from)
        .unwrap_or(0)
}

unsafe extern "win64" fn fx_desc_does_input_have_border(this: *const c_void, index: u32) -> u8 {
    lookup_effect_graph(this)
        .and_then(|g| g.named_inputs.get(index as usize).map(|ni| ni.has_border))
        .map(u8::from)
        .unwrap_or(0)
}

unsafe extern "win64" fn fx_desc_is_externally_implemented_subgraph(
    this: *const c_void,
    subgraph_index: u32,
    out_clsid: *mut Guid,
) -> u8 {
    let Some(graph) = lookup_effect_graph(this) else {
        return 0;
    };
    let Some(sg) = graph.subgraphs.get(subgraph_index as usize) else {
        return 0;
    };
    if sg.node_indices.len() != 1 {
        return 0;
    }
    let Some(node) = graph.nodes.get(sg.node_indices[0] as usize) else {
        return 0;
    };
    let spec = &EFFECT_TYPES[node.effect_type_idx];
    if !spec.is_externally_implemented {
        return 0;
    }
    if !out_clsid.is_null() {
        if !compiled::publish_field(out_clsid as usize, &spec.clsid.to_bytes()) {
            return 0;
        }
    }
    1
}

/// Slot 13 (`+0x68`): `HRESULT CreateEffectInstance(IEffectInstance**)`
/// `IEffectInstance` depends on compiled shader runtime (`ICompiledEffect`); returns `E_NOTIMPL`.
unsafe extern "win64" fn fx_desc_create_effect_instance(
    _this: *const c_void,
    out_instance: *mut *mut c_void,
) -> HRESULT {
    if compiled::capture_output(out_instance).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn fx_desc_get_node_count(this: *const c_void) -> u32 {
    lookup_effect_graph(this)
        .map(|g| g.nodes.len() as u32)
        .unwrap_or(0)
}

unsafe extern "win64" fn fx_desc_get_graph_string_for_telemetry(
    this: *const c_void,
    out_string: *mut *mut c_void,
) -> HRESULT {
    if !guest_writable(out_string as usize, size_of::<*mut c_void>()) {
        return E_POINTER;
    }
    let _ = write_guest_usize(out_string.cast(), 0);
    let Some(graph) = lookup_effect_graph(this) else {
        return E_INVALIDARG;
    };
    let wrapped = new_wrapped_string(graph.format_graph_string());
    if write_guest_usize(out_string.cast(), wrapped as usize).is_err() {
        wrapped_str_release(wrapped);
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn fx_desc_is_equivalent_to(
    this: *const c_void,
    other: *const c_void,
) -> u8 {
    let Some(a) = lookup_effect_graph(this) else {
        return 0;
    };
    let Some(b) = lookup_effect_graph(other) else {
        return 0;
    };
    u8::from(a.is_equivalent_to(&b))
}

unsafe extern "win64" fn fx_desc_get_hash(this: *const c_void) -> u32 {
    lookup_effect_graph(this)
        .map(|g| g.compute_hash())
        .unwrap_or(0)
}

unsafe extern "win64" fn fx_desc_has_blur_effect_node(this: *const c_void) -> u8 {
    lookup_effect_graph(this)
        .map(|g| u8::from(g.has_blur_effect_node()))
        .unwrap_or(0)
}

fn effect_desc_vtbl() -> *const usize {
    static V: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            fx_desc_add_ref as *const () as usize,                           // 0  (+0x00)
            fx_desc_release as *const () as usize,                           // 1  (+0x08)
            fx_desc_get_animatable_property_count as *const () as usize,     // 2  (+0x10)
            fx_desc_get_animatable_property_desc as *const () as usize,      // 3  (+0x18)
            fx_desc_get_graph_input_count as *const () as usize,             // 4  (+0x20)
            fx_desc_get_input_name as *const () as usize,                    // 5  (+0x28)
            fx_desc_get_subgraph_count as *const () as usize,                // 6  (+0x30)
            fx_desc_get_subgraph_input_count as *const () as usize,          // 7  (+0x38)
            fx_desc_find_animatable_property as *const () as usize,          // 8  (+0x40)
            fx_desc_find_input as *const () as usize,                        // 9  (+0x48)
            fx_desc_is_input_transformed as *const () as usize,              // 10 (+0x50)
            fx_desc_does_input_have_border as *const () as usize,            // 11 (+0x58)
            fx_desc_is_externally_implemented_subgraph as *const () as usize,// 12 (+0x60)
            fx_desc_create_effect_instance as *const () as usize,            // 13 (+0x68)
            fx_desc_get_node_count as *const () as usize,                    // 14 (+0x70)
            fx_desc_get_graph_string_for_telemetry as *const () as usize,    // 15 (+0x78)
            fx_desc_is_equivalent_to as *const () as usize,                  // 16 (+0x80)
            fx_desc_get_hash as *const () as usize,                          // 17 (+0x88)
            fx_desc_has_blur_effect_node as *const () as usize,              // 18 (+0x90)
        ]
    })
}

impl FlattenedEffectGraph {
    fn description_table(&self) -> *const usize {
        match self.revision {
            Revision::Dcomp14393 => rs1::description_table(),
            Revision::Wuc17763 => effect_desc_vtbl(),
        }
    }
}

unsafe fn publish_description(
    graph: FlattenedEffectGraph,
    out: crate::kernel32::guest::OutputBatch<1>,
) -> HRESULT {
    let table = graph.description_table();
    let mut map = LIVE_EFFECT_DESCRIPTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if map.len() >= 1024 || map.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    let key = alloc_guest_stub(table);
    map.insert(
        key,
        EffectDescEntry {
            refs: 1,
            graph: Arc::new(graph),
        },
    );
    if !out.publish([&key.to_ne_bytes()]) {
        map.remove(&key);
        free_guest_stub(key);
        return E_POINTER;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Exported Win64 Entry Points (`dcomp.dll` -> `wuceffects.dll`)
// ---------------------------------------------------------------------------

/// `dcomp.dll!CreateEffectDescription` (RVA `0x6ef0` in `wuceffects.dll` 17763.9020)
///
/// `HRESULT CreateEffectDescription(IGraphicsEffect *effect, IIterable<HSTRING> *animatableProperties, IEffectDescription **effectDescription)`
#[allow(non_snake_case)]
pub unsafe extern "win64" fn CreateEffectDescription(
    graphics_effect: *mut c_void,
    animatable_properties: *mut c_void,
    effect_description: *mut *mut c_void,
) -> HRESULT {
    let Some(out) = compiled::capture_output(effect_description) else { return E_POINTER };
    if (graphics_effect as usize) <= u16::MAX as usize {
        return E_INVALIDARG;
    }

    let mut traverser = Traverser::new();
    if let Err(hr) = traverser.run(graphics_effect, animatable_properties) {
        return hr;
    }

    publish_description(traverser.graph, out)
}

/// `dcomp.dll!SerializeEffectDescription` (RVA `0x6f80` in `wuceffects.dll` 17763.9020)
///
/// `HRESULT SerializeEffectDescription(const IEffectDescription *effectDescription, ISerializedEffectDescription **serializedBuffer)`
#[allow(non_snake_case)]
pub unsafe extern "win64" fn SerializeEffectDescription(
    effect_description: *const c_void,
    serialized: *mut *mut c_void,
) -> HRESULT {
    let Some(out) = compiled::capture_output(serialized) else { return E_POINTER };
    let Some(graph) = lookup_effect_graph(effect_description) else {
        return E_INVALIDARG;
    };
    let bytes = match serialize_graph(&graph) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let obj = new_serialized_buffer(bytes);
    if !out.publish([&(obj as usize).to_ne_bytes()]) {
        ser_release(obj);
        return E_POINTER;
    }
    S_OK
}

/// `dcomp.dll!DeserializeEffectDescription` (RVA `0x70e0` in `wuceffects.dll` 17763.9020)
///
/// `HRESULT DeserializeEffectDescription(const void *buffer, UINT32 bufferSize, IEffectDescription **effectDescription)`
#[allow(non_snake_case)]
pub unsafe extern "win64" fn DeserializeEffectDescription(
    buffer: *const c_void,
    buffer_size: u32,
    effect_description: *mut *mut c_void,
) -> HRESULT {
    let Some(out) = compiled::capture_output(effect_description) else { return E_POINTER };
    let size = buffer_size as usize;
    if (buffer as usize) <= u16::MAX as usize || size == 0 || size > MAX_WIRE_BYTES {
        return E_INVALIDARG;
    }
    let Some(input) = crate::kernel32::guest::RecordInput::new(buffer as usize, size) else {
        return E_POINTER;
    };
    let mut raw = vec![0u8; size];
    if !input.copy(buffer.cast(), &mut raw) {
        return E_POINTER;
    }
    let graph = match deserialize_graph(&raw) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    publish_description(graph, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, ComObj, IID_IInspectable};
    use crate::misc::ole32::CoTaskMemAlloc;
    use std::ffi::CStr;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[allow(non_upper_case_globals)]
    const IID_IGraphicsEffectSource: Guid = guid("2d8f9ddc-4339-4eb9-9216-f9deb75658a2");
    #[allow(non_upper_case_globals)]
    const IID_IIterator_HSTRING: Guid = guid("8c304ebb-6615-50a4-8829-879ecd443236");

    #[allow(non_upper_case_globals)]
    const CLSID_D2D12DAffineTransform: Guid = guid("6aa97485-6354-4cfc-908c-e4a74f62c96c");
    #[allow(non_upper_case_globals)]
    const CLSID_D2D1Border: Guid = guid("2a2d49c0-4acf-43c7-8c6a-7c4a27874d27");
    #[allow(non_upper_case_globals)]
    const CLSID_D2D1Flood: Guid = guid("61c23c20-ae69-4d8e-94cf-50078df638f2");
    #[allow(non_upper_case_globals)]
    const CLSID_D2D1Saturation: Guid = guid("5cb2d9cf-327d-459f-a0ce-40c0b2086bf7");

    // --- Test IPropertyValue ---

    enum TestPv {
        Single(f32),
        UInt32(u32),
        SingleArray(Vec<f32>),
    }

    type PTestPv = *mut ComObj<TestPv>;

    unsafe extern "win64" fn tpv_qi(
        this: PTestPv,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IPropertyValue])
    }

    unsafe extern "win64" fn tpv_notimpl(_this: PTestPv) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn tpv_get_type(this: PTestPv, out: *mut i32) -> HRESULT {
        let t = match ComObj::inner(this) {
            TestPv::Single(_) => PT_SINGLE,
            TestPv::UInt32(_) => PT_UINT32,
            TestPv::SingleArray(_) => PT_SINGLE_ARRAY,
        };
        out.write_unaligned(t);
        S_OK
    }

    unsafe extern "win64" fn tpv_get_u32(this: PTestPv, out: *mut u32) -> HRESULT {
        match ComObj::inner(this) {
            TestPv::UInt32(v) => {
                out.write_unaligned(*v);
                S_OK
            }
            _ => E_INVALIDARG,
        }
    }

    unsafe extern "win64" fn tpv_get_f32(this: PTestPv, out: *mut f32) -> HRESULT {
        match ComObj::inner(this) {
            TestPv::Single(v) => {
                out.write_unaligned(*v);
                S_OK
            }
            _ => E_INVALIDARG,
        }
    }

    unsafe extern "win64" fn tpv_get_f32_array(
        this: PTestPv,
        count: *mut u32,
        ptr: *mut *mut f32,
    ) -> HRESULT {
        let TestPv::SingleArray(v) = ComObj::inner(this) else {
            return E_INVALIDARG;
        };
        let bytes = v.len() * 4;
        let raw = CoTaskMemAlloc(bytes).cast::<f32>();
        if raw.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(v.as_ptr(), raw, v.len());
        count.write_unaligned(v.len() as u32);
        ptr.write_unaligned(raw);
        S_OK
    }

    fn tpv_vtbl() -> *const usize {
        static V: OnceLock<[usize; 35]> = OnceLock::new();
        register_vtable_once(&V, || {
            let mut tbl = [tpv_notimpl as *const () as usize; 35];
            tbl[0] = tpv_qi as *const () as usize;
            tbl[1] = com_add_ref::<TestPv> as *const () as usize;
            tbl[2] = com_release::<TestPv> as *const () as usize;
            tbl[6] = tpv_get_type as *const () as usize;
            tbl[12] = tpv_get_u32 as *const () as usize;
            tbl[15] = tpv_get_f32 as *const () as usize;
            tbl[33] = tpv_get_f32_array as *const () as usize;
            tbl
        })
    }

    fn make_pv(v: TestPv) -> *mut c_void {
        ComObj::new(tpv_vtbl(), v).cast()
    }

    // --- Test ICompositionEffectSourceParameter ---

    struct TestSourceParam {
        name: String,
    }

    type PTestSrcParam = *mut ComObj<TestSourceParam>;

    unsafe extern "win64" fn tsp_qi(
        this: PTestSrcParam,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(
            this,
            riid,
            ppv,
            &[
                IID_IInspectable,
                IID_IGraphicsEffectSource,
                IID_ICompositionEffectSourceParameter,
            ],
        )
    }

    unsafe extern "win64" fn tsp_notimpl(_this: PTestSrcParam) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn tsp_get_name(this: PTestSrcParam, out: *mut usize) -> HRESULT {
        match rust_to_hstring(&ComObj::inner(this).name) {
            Ok(h) => {
                out.write_unaligned(h);
                S_OK
            }
            Err(hr) => hr,
        }
    }

    fn tsp_vtbl() -> *const usize {
        static V: OnceLock<[usize; 7]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                tsp_qi as *const () as usize,
                com_add_ref::<TestSourceParam> as *const () as usize,
                com_release::<TestSourceParam> as *const () as usize,
                tsp_notimpl as *const () as usize,
                tsp_notimpl as *const () as usize,
                tsp_notimpl as *const () as usize,
                tsp_get_name as *const () as usize,
            ]
        })
    }

    fn make_source_param(name: &str) -> *mut c_void {
        ComObj::new(tsp_vtbl(), TestSourceParam { name: name.to_string() }).cast()
    }

    // --- Test IGraphicsEffect + IGraphicsEffectD2D1Interop ---

    struct TestEffect {
        clsid: Guid,
        name: String,
        props: Vec<(String, u32, fn() -> *mut c_void)>,
        sources: Mutex<Vec<*mut c_void>>,
    }

    #[repr(C)]
    struct TestEffectObj {
        #[allow(dead_code)]
        vtbl_gfx: *const usize,
        vtbl_interop: *const usize,
        refs: AtomicU32,
        inner: TestEffect,
    }

    unsafe fn teo_from_interop(interop: *mut c_void) -> *mut TestEffectObj {
        (interop as *mut u8)
            .sub(size_of::<*const usize>())
            .cast::<TestEffectObj>()
    }

    unsafe extern "win64" fn teo_qi(
        this: *mut TestEffectObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let id = riid.read_unaligned();
        if id == IID_IUnknown
            || id == IID_IInspectable
            || id == IID_IGraphicsEffect
            || id == IID_IGraphicsEffectSource
        {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(this.cast());
            S_OK
        } else if id == IID_IGraphicsEffectD2D1Interop {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            ppv.write_unaligned(std::ptr::addr_of_mut!((*this).vtbl_interop).cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn teo_add_ref(this: *mut TestEffectObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn teo_release(this: *mut TestEffectObj) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn teo_notimpl(_this: *mut TestEffectObj) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn teo_get_name(this: *mut TestEffectObj, out: *mut usize) -> HRESULT {
        match rust_to_hstring(&(*this).inner.name) {
            Ok(h) => {
                out.write_unaligned(h);
                S_OK
            }
            Err(hr) => hr,
        }
    }

    unsafe extern "win64" fn teo_interop_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        teo_qi(teo_from_interop(this), riid, ppv)
    }

    unsafe extern "win64" fn teo_interop_add_ref(this: *mut c_void) -> u32 {
        teo_add_ref(teo_from_interop(this))
    }

    unsafe extern "win64" fn teo_interop_release(this: *mut c_void) -> u32 {
        teo_release(teo_from_interop(this))
    }

    unsafe extern "win64" fn teo_get_effect_id(this: *mut c_void, out: *mut Guid) -> HRESULT {
        let obj = teo_from_interop(this);
        out.write_unaligned((*obj).inner.clsid);
        S_OK
    }

    unsafe extern "win64" fn teo_get_named_mapping(
        this: *mut c_void,
        name_w: *const u16,
        out_idx: *mut u32,
        out_map: *mut u32,
    ) -> HRESULT {
        let obj = teo_from_interop(this);
        let mut len = 0usize;
        while *name_w.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(name_w, len));
        for (i, (pname, mapping, _)) in (*obj).inner.props.iter().enumerate() {
            if pname == &s {
                out_idx.write_unaligned(i as u32);
                out_map.write_unaligned(*mapping);
                return S_OK;
            }
        }
        E_INVALIDARG
    }

    unsafe extern "win64" fn teo_get_prop_count(this: *mut c_void, out: *mut u32) -> HRESULT {
        let obj = teo_from_interop(this);
        out.write_unaligned((*obj).inner.props.len() as u32);
        S_OK
    }

    unsafe extern "win64" fn teo_get_prop(
        this: *mut c_void,
        idx: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let obj = teo_from_interop(this);
        let Some((_, _, ctor)) = (&(*obj).inner.props).get(idx as usize) else {
            return E_INVALIDARG;
        };
        out.write_unaligned(ctor());
        S_OK
    }

    unsafe extern "win64" fn teo_get_src(
        this: *mut c_void,
        idx: u32,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let obj = teo_from_interop(this);
        let srcs = (*obj).inner.sources.lock().unwrap();
        let Some(&src) = srcs.get(idx as usize) else {
            return E_INVALIDARG;
        };
        if !src.is_null() {
            let add_ref = checked_com_slot(src, 1).unwrap();
            let _ = crate::call_guest8(add_ref, src as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        out.write_unaligned(src);
        S_OK
    }

    unsafe extern "win64" fn teo_get_src_count(this: *mut c_void, out: *mut u32) -> HRESULT {
        let obj = teo_from_interop(this);
        out.write_unaligned((*obj).inner.sources.lock().unwrap().len() as u32);
        S_OK
    }

    fn teo_gfx_vtbl() -> *const usize {
        static V: OnceLock<[usize; 8]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                teo_qi as *const () as usize,
                teo_add_ref as *const () as usize,
                teo_release as *const () as usize,
                teo_notimpl as *const () as usize,
                teo_notimpl as *const () as usize,
                teo_notimpl as *const () as usize,
                teo_get_name as *const () as usize,
                teo_notimpl as *const () as usize,
            ]
        })
    }

    fn teo_interop_vtbl() -> *const usize {
        static V: OnceLock<[usize; 9]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                teo_interop_qi as *const () as usize,
                teo_interop_add_ref as *const () as usize,
                teo_interop_release as *const () as usize,
                teo_get_effect_id as *const () as usize,
                teo_get_named_mapping as *const () as usize,
                teo_get_prop_count as *const () as usize,
                teo_get_prop as *const () as usize,
                teo_get_src as *const () as usize,
                teo_get_src_count as *const () as usize,
            ]
        })
    }

    fn make_effect(
        clsid: Guid,
        name: &str,
        props: Vec<(String, u32, fn() -> *mut c_void)>,
        sources: Vec<*mut c_void>,
    ) -> *mut TestEffectObj {
        Box::into_raw(Box::new(TestEffectObj {
            vtbl_gfx: teo_gfx_vtbl(),
            vtbl_interop: teo_interop_vtbl(),
            refs: AtomicU32::new(1),
            inner: TestEffect {
                clsid,
                name: name.to_string(),
                props,
                sources: Mutex::new(sources),
            },
        }))
    }

    // --- Test IIterable<HSTRING> / IIterator<HSTRING> ---

    struct TestStrIter {
        items: Vec<String>,
        pos: Mutex<usize>,
    }

    type PTestStrIter = *mut ComObj<TestStrIter>;

    unsafe extern "win64" fn tsiter_qi(
        this: PTestStrIter,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IIterator_HSTRING])
    }

    unsafe extern "win64" fn tsiter_notimpl(_this: PTestStrIter) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn tsiter_current(this: PTestStrIter, out: *mut usize) -> HRESULT {
        let pos = *ComObj::inner(this).pos.lock().unwrap();
        let Some(s) = ComObj::inner(this).items.get(pos) else {
            return E_INVALIDARG;
        };
        match rust_to_hstring(s) {
            Ok(h) => {
                out.write_unaligned(h);
                S_OK
            }
            Err(hr) => hr,
        }
    }

    unsafe extern "win64" fn tsiter_has_current(this: PTestStrIter, out: *mut u8) -> HRESULT {
        let pos = *ComObj::inner(this).pos.lock().unwrap();
        out.write_unaligned(u8::from(pos < ComObj::inner(this).items.len()));
        S_OK
    }

    unsafe extern "win64" fn tsiter_move_next(this: PTestStrIter, out: *mut u8) -> HRESULT {
        let mut pos = ComObj::inner(this).pos.lock().unwrap();
        if *pos < ComObj::inner(this).items.len() {
            *pos += 1;
        }
        out.write_unaligned(u8::from(*pos < ComObj::inner(this).items.len()));
        S_OK
    }

    fn tsiter_vtbl() -> *const usize {
        static V: OnceLock<[usize; 9]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                tsiter_qi as *const () as usize,
                com_add_ref::<TestStrIter> as *const () as usize,
                com_release::<TestStrIter> as *const () as usize,
                tsiter_notimpl as *const () as usize,
                tsiter_notimpl as *const () as usize,
                tsiter_notimpl as *const () as usize,
                tsiter_current as *const () as usize,
                tsiter_has_current as *const () as usize,
                tsiter_move_next as *const () as usize,
            ]
        })
    }

    struct TestStrIterable {
        items: Vec<String>,
    }

    type PTestStrIterable = *mut ComObj<TestStrIterable>;

    unsafe extern "win64" fn tsiterable_qi(
        this: PTestStrIterable,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IIterable_HSTRING])
    }

    unsafe extern "win64" fn tsiterable_notimpl(_this: PTestStrIterable) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn tsiterable_first(
        this: PTestStrIterable,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let it = ComObj::new(
            tsiter_vtbl(),
            TestStrIter {
                items: ComObj::inner(this).items.clone(),
                pos: Mutex::new(0),
            },
        );
        out.write_unaligned(it.cast());
        S_OK
    }

    fn tsiterable_vtbl() -> *const usize {
        static V: OnceLock<[usize; 7]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                tsiterable_qi as *const () as usize,
                com_add_ref::<TestStrIterable> as *const () as usize,
                com_release::<TestStrIterable> as *const () as usize,
                tsiterable_notimpl as *const () as usize,
                tsiterable_notimpl as *const () as usize,
                tsiterable_notimpl as *const () as usize,
                tsiterable_first as *const () as usize,
            ]
        })
    }

    fn make_iterable(items: &[&str]) -> *mut c_void {
        ComObj::new(
            tsiterable_vtbl(),
            TestStrIterable {
                items: items.iter().map(|s| (*s).to_string()).collect(),
            },
        )
        .cast()
    }

    fn pv_blur_amount() -> *mut c_void {
        make_pv(TestPv::Single(6.5))
    }
    fn pv_blur_oob() -> *mut c_void {
        make_pv(TestPv::Single(300.0))
    }
    fn pv_u32_0() -> *mut c_void {
        make_pv(TestPv::UInt32(0))
    }
    fn pv_u32_1() -> *mut c_void {
        make_pv(TestPv::UInt32(1))
    }
    fn pv_sat_amount() -> *mut c_void {
        make_pv(TestPv::Single(0.35))
    }
    fn pv_flood_color() -> *mut c_void {
        make_pv(TestPv::SingleArray(vec![0.8, 0.4, 0.2, 1.0]))
    }
    fn pv_mat3x2() -> *mut c_void {
        make_pv(TestPv::SingleArray(vec![1.0, 0.0, 0.0, 1.0, 12.0, -4.0]))
    }
    fn pv_sharpness() -> *mut c_void {
        make_pv(TestPv::Single(0.5))
    }

    #[test]
    fn create_serialize_deserialize_matches_wuceffects_abi_and_wire_format() {
        unsafe {
            let src_a = make_source_param("SourceA");
            let src_b = make_source_param("SourceB");

            let blur = make_effect(
                CLSID_D2D1GaussianBlur,
                "Blur",
                vec![
                    ("BlurAmount".to_string(), MAPPING_DIRECT, pv_blur_amount),
                    ("Optimization".to_string(), MAPPING_DIRECT, pv_u32_0),
                    ("BorderMode".to_string(), MAPPING_DIRECT, pv_u32_1),
                ],
                vec![src_a],
            );
            let sat = make_effect(
                CLSID_D2D1Saturation,
                "Sat",
                vec![("Saturation".to_string(), MAPPING_DIRECT, pv_sat_amount)],
                vec![src_b],
            );
            let flood = make_effect(
                CLSID_D2D1Flood,
                "Tint",
                vec![("Color".to_string(), MAPPING_COLOR_TO_VECTOR4, pv_flood_color)],
                vec![],
            );
            let comp = make_effect(
                CLSID_D2D1Composite,
                "RootComp",
                vec![("Mode".to_string(), MAPPING_DIRECT, pv_u32_0)],
                vec![blur.cast(), sat.cast(), flood.cast(), src_a],
            );

            let anim = make_iterable(&["Blur.BlurAmount", "Sat.Saturation", "Tint.Color"]);

            let mut out_buf = [0xA5u8; 10];
            assert_eq!(
                CreateEffectDescription(
                    comp.cast(),
                    anim,
                    out_buf.as_mut_ptr().add(1).cast::<*mut c_void>(),
                ),
                S_OK
            );
            assert_eq!((out_buf[0], out_buf[9]), (0xA5, 0xA5));
            let desc = usize::from_le_bytes(out_buf[1..9].try_into().unwrap()) as *mut c_void;
            assert!(!desc.is_null());

            // Verify real subgraph splitting:
            // sg 0: synthetic Composite(SourceA), sg 1: GaussianBlur(sg 0), sg 2: Composite(sg 1, Sat(SourceB), Flood(), SourceA)
            assert_eq!(fx_desc_get_subgraph_count(desc), 3);
            assert_eq!(fx_desc_get_subgraph_input_count(desc, 0), 1);
            assert_eq!(fx_desc_get_subgraph_input_count(desc, 1), 1);
            assert_eq!(fx_desc_get_subgraph_input_count(desc, 2), 3);
            assert_eq!(fx_desc_get_node_count(desc), 5);
            assert_eq!(fx_desc_has_blur_effect_node(desc), 1);

            let mut ext_clsid = GUID_NULL;
            assert_eq!(
                fx_desc_is_externally_implemented_subgraph(desc, 0, &mut ext_clsid),
                0
            );
            assert_eq!(
                fx_desc_is_externally_implemented_subgraph(desc, 1, &mut ext_clsid),
                1
            );
            assert_eq!(ext_clsid, CLSID_D2D1GaussianBlur);
            assert_eq!(
                fx_desc_is_externally_implemented_subgraph(desc, 2, null_mut()),
                0
            );

            // Case-insensitive FindInput, GetInputName, and FindAnimatableProperty.
            assert_eq!(fx_desc_get_graph_input_count(desc), 2);
            let mut in_name: usize = 0;
            fx_desc_get_input_name(desc, 0, &mut in_name);
            assert_eq!(take_guest_hstring(in_name, MAX_NAME_UNITS).unwrap(), "SourceA");
            fx_desc_get_input_name(desc, 1, &mut in_name);
            assert_eq!(take_guest_hstring(in_name, MAX_NAME_UNITS).unwrap(), "SourceB");

            let h_a = rust_to_hstring("sourcea").unwrap();
            let h_missing = rust_to_hstring("Missing").unwrap();
            let mut idx = 99u32;
            assert_eq!(fx_desc_find_input(desc, h_a, &mut idx), 1);
            assert_eq!(idx, 0);
            idx = 77;
            assert_eq!(fx_desc_find_input(desc, h_missing, &mut idx), 0);
            assert_eq!(idx, 0); // Verified Windows behavior: clears *out_index to 0 on miss.
            assert_eq!(WindowsDeleteString(h_a), S_OK);
            assert_eq!(WindowsDeleteString(h_missing), S_OK);

            let h_anim_hit = rust_to_hstring("sat.saturation").unwrap();
            let h_anim_miss = rust_to_hstring("Sat.Missing").unwrap();
            idx = 99;
            assert_eq!(fx_desc_find_animatable_property(desc, h_anim_hit, &mut idx), 1);
            assert_eq!(idx, 1);
            idx = 88;
            assert_eq!(fx_desc_find_animatable_property(desc, h_anim_miss, &mut idx), 0);
            assert_eq!(idx, 0);
            assert_eq!(WindowsDeleteString(h_anim_hit), S_OK);
            assert_eq!(WindowsDeleteString(h_anim_miss), S_OK);

            // Exact `void` GetAnimatablePropertyDesc with optional NULL params & exact byte width.
            assert_eq!(fx_desc_get_animatable_property_count(desc), 3);
            let mut pname: usize = 0;
            let mut ptype: u32 = 0;
            let mut scalar_buf = [0xCCu8; 8];
            fx_desc_get_animatable_property_desc(
                desc,
                0,
                &mut pname,
                &mut ptype,
                scalar_buf.as_mut_ptr(),
            );
            assert_eq!(take_guest_hstring(pname, MAX_ANIM_NAME_UNITS).unwrap(), "Blur.BlurAmount");
            assert_eq!(ptype, EXPR_TYPE_SCALAR);
            assert!((f32::from_le_bytes(scalar_buf[0..4].try_into().unwrap()) - 6.5).abs() < 1e-6);
            assert_eq!(&scalar_buf[4..8], &[0xCC; 4]); // Must not overwrite past 4 bytes.

            let mut color_buf = [0xDDu8; 20];
            fx_desc_get_animatable_property_desc(
                desc,
                2,
                null_mut(),
                &mut ptype,
                color_buf.as_mut_ptr(),
            );
            assert_eq!(ptype, EXPR_TYPE_COLOR);
            assert!((f32::from_le_bytes(color_buf[0..4].try_into().unwrap()) - 0.8).abs() < 1e-6);
            assert!((f32::from_le_bytes(color_buf[12..16].try_into().unwrap()) - 1.0).abs() < 1e-6);
            assert_eq!(&color_buf[16..20], &[0xDD; 4]);

            // Slot 13 CreateEffectInstance returns honest E_NOTIMPL.
            let mut inst: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(fx_desc_create_effect_instance(desc, &mut inst), E_NOTIMPL);
            assert!(inst.is_null());

            // Slot 15 GetGraphStringForTelemetry matches exact `GetGraphString`.
            let mut ws: *mut c_void = null_mut();
            assert_eq!(fx_desc_get_graph_string_for_telemetry(desc, &mut ws), S_OK);
            let cstr = CStr::from_ptr(wrapped_str_get(ws).cast()).to_str().unwrap();
            assert_eq!(cstr, "Composite(GaussianBlur(Composite(0));Saturation(1);Flood();0)");
            assert_eq!(wrapped_str_release(ws), 0);

            // Serialize -> verify real wuceffects wire header (named_input_count == 2) -> Deserialize.
            let mut ser_raw: *mut c_void = null_mut();
            assert_eq!(SerializeEffectDescription(desc, &mut ser_raw), S_OK);
            let sz1 = ser_get_size(ser_raw);
            let ptr1 = ser_get_buffer(ser_raw);
            assert!(sz1 > 16 && !ptr1.is_null());
            let bytes1 = std::slice::from_raw_parts(ptr1, sz1 as usize).to_vec();
            assert_eq!(u32::from_le_bytes(bytes1[0..4].try_into().unwrap()), 2);

            let mut odd_wire = vec![0x5Au8; bytes1.len() + 2];
            odd_wire[1..1 + bytes1.len()].copy_from_slice(&bytes1);
            let mut desc2: *mut c_void = null_mut();
            assert_eq!(
                DeserializeEffectDescription(odd_wire.as_ptr().add(1).cast(), sz1, &mut desc2),
                S_OK
            );
            assert_eq!(fx_desc_is_equivalent_to(desc, desc2), 1);
            assert_eq!(fx_desc_get_hash(desc), fx_desc_get_hash(desc2));

            let mut ser2_raw: *mut c_void = null_mut();
            assert_eq!(SerializeEffectDescription(desc2, &mut ser2_raw), S_OK);
            let bytes2 = std::slice::from_raw_parts(
                ser_get_buffer(ser2_raw),
                ser_get_size(ser2_raw) as usize,
            );
            assert_eq!(bytes1.as_slice(), bytes2);

            // Private ownership tamper resistance: corrupting guest-visible stub bytes must not
            // affect Rust refcount or safe release.
            *(desc2 as *mut usize) = 0xDEAD_BEEF_CAFE_BABE;
            assert_eq!(fx_desc_add_ref(desc2), 2);
            assert_eq!(fx_desc_release(desc2), 1);
            assert_eq!(fx_desc_release(desc2), 0);

            assert_eq!(ser_release(ser2_raw), 0);
            assert_eq!(ser_release(ser_raw), 0);
            assert_eq!(fx_desc_release(desc), 0);

            // Stale pointer rejected cleanly.
            let mut stale_out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(SerializeEffectDescription(desc, &mut stale_out), E_INVALIDARG);
            assert!(stale_out.is_null());

            // Verify guest COM refcounts returned cleanly to 1 after CreateEffectDescription.
            assert_eq!((*comp).refs.load(Ordering::Acquire), 1);
            assert_eq!((*blur).refs.load(Ordering::Acquire), 1);
            assert_eq!((*sat).refs.load(Ordering::Acquire), 1);
            assert_eq!((*flood).refs.load(Ordering::Acquire), 1);

            checked_com_release(anim);
            teo_release(comp);
            teo_release(flood);
            teo_release(sat);
            teo_release(blur);
            checked_com_release(src_b);
            checked_com_release(src_a);
        }
    }

    #[test]
    fn transform_border_and_negative_validation_paths() {
        unsafe {
            // Parameter guards.
            assert_eq!(CreateEffectDescription(null_mut(), null_mut(), null_mut()), E_POINTER);
            let mut out: *mut c_void = 0x55usize as *mut c_void;
            assert_eq!(CreateEffectDescription(null_mut(), null_mut(), &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(SerializeEffectDescription(null(), null_mut()), E_POINTER);
            assert_eq!(DeserializeEffectDescription(null(), 0, null_mut()), E_POINTER);
            assert_eq!(DeserializeEffectDescription(null(), 16, &mut out), E_INVALIDARG);

            let src = make_source_param("Input0");

            // AffineTransform2D sets IsInputTransformed(0) == 1.
            let xform = make_effect(
                CLSID_D2D12DAffineTransform,
                "Xf",
                vec![
                    ("InterpolationMode".to_string(), MAPPING_DIRECT, pv_u32_1),
                    ("BorderMode".to_string(), MAPPING_DIRECT, pv_u32_0),
                    ("TransformMatrix".to_string(), MAPPING_DIRECT, pv_mat3x2),
                    ("Sharpness".to_string(), MAPPING_DIRECT, pv_sharpness),
                ],
                vec![src],
            );
            let mut xdesc: *mut c_void = null_mut();
            assert_eq!(CreateEffectDescription(xform.cast(), null_mut(), &mut xdesc), S_OK);
            assert_eq!(fx_desc_is_input_transformed(xdesc, 0), 1);
            assert_eq!(fx_desc_does_input_have_border(xdesc, 0), 0);
            assert_eq!(fx_desc_release(xdesc), 0);

            // Border sets DoesInputHaveBorder(0) == 1.
            let border = make_effect(
                CLSID_D2D1Border,
                "Bdr",
                vec![
                    ("ExtendX".to_string(), MAPPING_DIRECT, pv_u32_1),
                    ("ExtendY".to_string(), MAPPING_DIRECT, pv_u32_1),
                ],
                vec![src],
            );
            let mut bdesc: *mut c_void = null_mut();
            assert_eq!(CreateEffectDescription(border.cast(), null_mut(), &mut bdesc), S_OK);
            assert_eq!(fx_desc_does_input_have_border(bdesc, 0), 1);
            assert_eq!(fx_desc_is_input_transformed(bdesc, 0), 0);

            // Serialize & reject truncated / trailing / mutated wire blobs.
            let mut ser: *mut c_void = null_mut();
            assert_eq!(SerializeEffectDescription(bdesc, &mut ser), S_OK);
            let good = std::slice::from_raw_parts(ser_get_buffer(ser), ser_get_size(ser) as usize).to_vec();
            assert_eq!(
                DeserializeEffectDescription(good.as_ptr().cast(), (good.len() - 1) as u32, &mut out),
                E_INVALIDARG
            );
            let mut with_trailing = good.clone();
            with_trailing.push(0);
            assert_eq!(
                DeserializeEffectDescription(with_trailing.as_ptr().cast(), with_trailing.len() as u32, &mut out),
                E_INVALIDARG
            );
            assert_eq!(ser_release(ser), 0);
            assert_eq!(fx_desc_release(bdesc), 0);

            // Reject unqualified animatable property name (must be `<Effect>.<Property>`) and
            // non-float animatable property (`Bdr.ExtendX` is PT_UINT32).
            let bad_unqual = make_iterable(&["Saturation"]);
            let bad_nonfloat = make_iterable(&["Bdr.ExtendX"]);
            assert_eq!(CreateEffectDescription(border.cast(), bad_unqual, &mut out), E_INVALIDARG);
            assert_eq!(CreateEffectDescription(border.cast(), bad_nonfloat, &mut out), E_INVALIDARG);
            checked_com_release(bad_nonfloat);
            checked_com_release(bad_unqual);

            // Reject out-of-bounds BlurAmount (300.0 > 250.0).
            let bad_blur = make_effect(
                CLSID_D2D1GaussianBlur,
                "BadBlur",
                vec![
                    ("BlurAmount".to_string(), MAPPING_DIRECT, pv_blur_oob),
                    ("Optimization".to_string(), MAPPING_DIRECT, pv_u32_0),
                    ("BorderMode".to_string(), MAPPING_DIRECT, pv_u32_0),
                ],
                vec![src],
            );
            assert_eq!(CreateEffectDescription(bad_blur.cast(), null_mut(), &mut out), E_INVALIDARG);

            // Reject cycle: a -> b -> a.
            let cyc_a = make_effect(
                CLSID_D2D1Saturation,
                "A",
                vec![("Saturation".to_string(), MAPPING_DIRECT, pv_sat_amount)],
                vec![],
            );
            let cyc_b = make_effect(
                CLSID_D2D1Saturation,
                "B",
                vec![("Saturation".to_string(), MAPPING_DIRECT, pv_sat_amount)],
                vec![cyc_a.cast()],
            );
            cyc_a.as_ref().unwrap().inner.sources.lock().unwrap().push(cyc_b.cast());
            assert_eq!(CreateEffectDescription(cyc_a.cast(), null_mut(), &mut out), E_INVALIDARG);
            cyc_a.as_ref().unwrap().inner.sources.lock().unwrap().clear();

            teo_release(cyc_b);
            teo_release(cyc_a);
            teo_release(bad_blur);
            teo_release(border);
            teo_release(xform);
            checked_com_release(src);
        }
    }
}
