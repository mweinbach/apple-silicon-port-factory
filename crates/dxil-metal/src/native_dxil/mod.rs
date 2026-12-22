#![doc = include_str!("README.md")]

mod arrays;
mod bindings;
mod cfg;
mod convergence;
mod decode;
mod dispatch;
mod emit;
mod extrema;
mod fused;
mod quantized;
mod refactor;
pub mod geometry;
mod graphics;
mod guards;
pub mod packed_filter;
pub use packed_filter as cube_filter;
pub mod heap_lod;
pub mod indexed;
pub mod indexed_raw;
mod ir;
mod inspect;
mod math;
mod memory;
pub(crate) mod mesh;

/// Validate original mesh interfaces without creating a Metal pipeline.
pub fn check_mesh_link(amplification: Option<&[u8]>, mesh: &[u8], pixel: Option<&[u8]>) -> std::result::Result<(), crate::Error> {
    mesh::check_link(amplification, mesh, pixel).map(drop)
}
mod metadata;
mod guarded;
pub mod inactive;
pub mod mip;
pub mod sampler;
mod optimize;
mod overwrite;
mod precision;
mod raster_order;
pub mod ray;
mod ray_query;
mod request;
mod stream;
pub mod tessellation;
mod texture;
mod tiles;
mod typed_buffer;
mod unsigned64;
mod verify;
mod wave;

pub use arrays::RootIndex;
pub use bindings::{Binding, ResourceAccess, ResourceKind, SamplerLod};
pub use dispatch::DispatchUses;
pub use graphics::link_pixel_writes;
pub use guards::PhiRefinement;
pub use inspect::{compute_descriptor_limits, compute_texture_load_components};
pub use memory::uav::{CounterView, UavOrdering};
pub use optimize::{Optimization, Passes};
pub use overwrite::witness as image_witness;
pub use overwrite::{ImageOffset, ImageStore, ImageStores};
pub use raster_order::requires_raster_order;
pub(crate) use raster_order::validate_bindings as validate_ordered_bindings;
pub use ray_query::ACCELERATION_STRUCTURE_MSL;
pub use tiles::TiledStores;
pub use wave::ComputeWaveRequirement;

use crate::{dxbc, CompileRequest, ShaderReflection, ShaderStage, StageInfo};
use std::fmt;

// Portable mesh groups validate the exact requested exports on cache hits.
pub(crate) const OBJECT_ENTRY: &str = "port_object";
pub(crate) const MESH_ENTRY: &str = "port_mesh";
pub(crate) const FRAGMENT_ENTRY: &str = "port_fragment";
/// Paired entries with a draw-time vertex pulling layout and flat, unclamped
/// system values. Ordinary vertex descriptors cannot be used with this ABI.
pub const ORDERED_VERTEX_ENTRY: &str = "pf_ordered_vertex_v1";
pub const ORDERED_FRAGMENT_ENTRY: &str = "pf_ordered_fragment_v1";
/// Unprojected pixel exports. Requires ORDERED_VERTEX_ENTRY and its draw ABI.
pub const STANDALONE_ORDERED_FRAGMENT_ENTRY: &str = "pf_standalone_ordered_fragment_v1";

/// Only an explicit capability decline is eligible for a compatibility producer.
/// This importer checks its IR invariants, not DXIL signatures or full DXC validity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Invalid(String),
    Unsupported(String),
}

impl Error {
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }

    fn at(self, where_: impl fmt::Display) -> Self {
        match self {
            Self::Invalid(s) => invalid(format!("{where_}: {s}")),
            Self::Unsupported(s) => unsupported(format!("{where_}: {s}")),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid DXIL request: {s}"),
            Self::Unsupported(s) => write!(f, "unsupported native DXIL: {s}"),
        }
    }
}
impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;
fn invalid(s: impl Into<String>) -> Error {
    Error::Invalid(s.into())
}
fn unsupported(s: impl Into<String>) -> Error {
    Error::Unsupported(s.into())
}

/// How a compute translation handles potentially ambiguous source behavior.
/// These describe emitted code. Actual participation, collisions and use of
/// unspecified bits can depend on dispatch inputs. An empty list is not a
/// general proof that every execution is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupRefinement {
    /// Lanes taking an empty return also attend this shared rendezvous.
    /// A partially participating source group would have undefined behavior.
    /// Coordinates refer to the original instruction within the entry.
    PaddedBarrier { block: usize, instruction: usize },
    /// Plain stores that may coincide use one atomic word. Allocation IDs
    /// are local to this entry's imported SSA.
    SerializedStores { allocation: usize },
    /// The source supplies no initial bits. Metal chooses zero for this
    /// word of a checked shared append. Word offsets are zero-based.
    UnspecifiedSharedWord { allocation: usize, word: u32 },
}

/// A fragment operation that needed quad-wide evaluation on the final graph.
/// The flags describe possibilities at translation time, not observed pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct FragmentGradient {
    /// Original DXIL location and operation.
    pub block: usize,
    pub instruction: usize,
    pub opcode: u32,
    /// Some neighbors may bypass the source instruction.
    pub masked: bool,
    /// A masked spatial operand may be a computed temporary. D3D leaves its
    /// gradient undefined if the quad actually splits at this instruction.
    pub temporary: bool,
    /// Texture or sampler selection may vary within the quad.
    pub indexed: bool,
    /// At least one such index lacks the nonuniform annotation. Actual
    /// divergence of that index is outside the source guarantee.
    pub unmarked_index: bool,
}

/// Source and metadata for the existing root-signature ABI. The Metal entry is
/// `reflection.function_name`. Native reflection has no converter JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Translation {
    pub msl: String,
    pub group_refinements: Vec<GroupRefinement>,
    pub reflection: ShaderReflection,
    /// Logical resources and possible accesses. These do not establish
    /// non-aliasing, residency, descriptor stability or barrier elision.
    pub access: Vec<ResourceAccess>,
    /// Possible gaps in source ordering, before strengthening in Metal.
    pub uav_ordering: UavOrdering,
    pub source_entry: String,
    /// Explicit incoming values the source proof could not exclude. Includes
    /// linked bodies (in particular the hull patch-constant function).
    pub phi_refinements: Vec<PhiRefinement>,
    /// Widened sites on the final graph, even when optional passes are off.
    pub fragment_gradients: Vec<FragmentGradient>,
    /// Ordered explanations of the optional changes applied to checked SSA.
    pub optimizations: Vec<Optimization>,
}

/// Metal function constant name carrying proven binding-invariant bits for
/// `native_dxil` specialization. Value `0` is always the conservative default
/// with every runtime check enabled.
pub const PF_SPEC_FLAGS_FC_NAME: &str = "pf_spec_flags";
/// `MTLDataTypeUInt` (33).
pub const PF_SPEC_FLAGS_MTL_TYPE: u32 = 33;
/// Per-access bitmask (`uint64_t`, bit `i` = `access[i]` proven non-null).
/// Default `0` falls back to `pf_spec_flags` and runtime null checks.
pub const PF_SPEC_NON_NULL_FC_NAME: &str = "pf_spec_non_null";
/// Per-access bitmask (`uint64_t`, bit `i` = `access[i]` proven null or in an
/// excluded inactive-SRV group whose unused slot is zeroed). Default `0`.
pub const PF_SPEC_NULL_FC_NAME: &str = "pf_spec_null";
/// `MTLDataTypeULong` (85).
pub const PF_SPEC_MASK_MTL_TYPE: u32 = 85;
/// Every non-excluded bound static/singleton texture descriptor is non-null
/// (including any projected sibling mip views when `PFMips` validates `allowed`).
pub const PF_SPEC_ALL_NON_NULL: u32 = 1 << 0;
/// Every bound sampler has zero `MipLODBias` bits.
pub const PF_SPEC_ZERO_BIAS: u32 = 1 << 1;
/// Every bound texture descriptor has zero `ResourceMinLODClamp` bits.
pub const PF_SPEC_ZERO_MIN_LOD: u32 = 1 << 2;
/// No bound texture carries packed/half-float software-filter metadata.
pub const PF_SPEC_NO_PACKED_FILTER: u32 = 1 << 3;
/// Mip projection is inactive (`pf_mips->allowed == 0`); the private root
/// wrapper is still unwrapped when tagged.
pub const PF_SPEC_NO_MIP_PROJECT: u32 = 1 << 4;
/// Inactive-SRV exclusion is inactive (`pf_args[n].report == nullptr`); the
/// private root wrapper is still unwrapped when tagged.
pub const PF_SPEC_NO_INACTIVE: u32 = 1 << 5;
/// Every bound sampler has zero extended/border software-filter limit bits.
pub const PF_SPEC_ORDINARY_SAMPLER: u32 = 1 << 6;
/// Every singleton CBV is non-null, 16-byte aligned, and at least as large as
/// its declared bytes.
pub const PF_SPEC_CBV_IN_BOUNDS: u32 = 1 << 7;
/// Every non-excluded bound singleton buffer SRV descriptor is non-null
/// (bounds checks stay).
pub const PF_SPEC_SRV_NON_NULL: u32 = 1 << 8;
/// Every bound singleton `StructuredBuffer` view has `size % stride == 0` and
/// `offset % pf_spec_structured_align(stride) == 0` (no partial tail records;
/// aligned wide loads).
pub const PF_SPEC_WHOLE_RECORDS: u32 = 1 << 9;
/// Every bound singleton buffer UAV descriptor is non-null (bounds checks stay).
pub const PF_SPEC_UAV_NON_NULL: u32 = 1 << 10;
/// Per-group inactive-SRV exclusion flags (groups 0..4). Bit `11 + g` proves
/// `pf_args[g].report == nullptr` while still unwrapping `pf_args->original`.
pub const PF_SPEC_NO_INACTIVE_0: u32 = 1 << 11;
pub const PF_SPEC_NO_INACTIVE_1: u32 = 1 << 12;
pub const PF_SPEC_NO_INACTIVE_2: u32 = 1 << 13;
pub const PF_SPEC_NO_INACTIVE_3: u32 = 1 << 14;
/// Omit byte/record bounds checks on non-guarded, non-atomic, non-counter SRV/UAV
/// buffers once non-null is established (matching MSC `irc.compat.bounds_checking = 0`).
pub const PF_SPEC_UNCHECKED_BUFFERS: u32 = 1 << 15;
/// Every bound singleton typed buffer descriptor is a non-null native
/// `texture_buffer` view (`typed(meta) && format(meta) == 0`).
pub const PF_SPEC_NATIVE_TYPED_BUFFERS: u32 = 1 << 16;
/// Caller bound the original root argument buffer directly at `[[buffer(2)]]`
/// (no `PFInactive` or `PFMips` private-root wrapper is active).
pub const PF_SPEC_DIRECT_ROOT: u32 = 1 << 17;
/// Per-group proven-active inactive-SRV exclusion flags (groups 0..4). Bit `18 + g`
/// proves `pf_private` is set and `pf_args[g].report != nullptr` (the kernel still
/// executes and reports the predicate check).
pub const PF_SPEC_EXCLUDED_0: u32 = 1 << 18;
pub const PF_SPEC_EXCLUDED_1: u32 = 1 << 19;
pub const PF_SPEC_EXCLUDED_2: u32 = 1 << 20;
pub const PF_SPEC_EXCLUDED_3: u32 = 1 << 21;
/// Mip projection is proven active (`*tag == MARKER` and `pf_mips->allowed != 0u`);
/// the kernel still validates the runtime `SampleLevel` operand and writes the report.
pub const PF_SPEC_MIP_PROJECTED: u32 = 1 << 22;
/// Host may dispatch a wider physical threadgroup and the kernel virtualizes
/// `group`, `local_id`, `local_index` (and `pf_sub` for packed modes) back to
/// the declared DXIL `[numthreads]`.
pub const PF_SPEC_COALESCE_TG: u32 = 1 << 23;

/// MSC-equivalent static specialization bits baked directly into `pf_spec_flags`
/// under `Profile::Compat` (when `no_fragment_faults` is enabled) so graphics,
/// mesh, and unguarded compute shaders require zero function constants or
/// runtime PSO re-specialization.
///
/// `PF_SPEC_NATIVE_TYPED_BUFFERS` is intentionally omitted here because Apple9
/// still routes unsupported formats such as `RGB32` through outlined software
/// typed-buffer helpers (`pf_tb::load_sw`). `PF_SPEC_ZERO_BIAS` and
/// `PF_SPEC_ZERO_MIN_LOD` are added when `SAMPLER_LOD_BIAS` is clear (matching
/// MSC).
pub const PF_SPEC_COMPAT_BAKED: u32 = PF_SPEC_ALL_NON_NULL
    | PF_SPEC_NO_PACKED_FILTER
    | PF_SPEC_ORDINARY_SAMPLER
    | PF_SPEC_CBV_IN_BOUNDS
    | PF_SPEC_SRV_NON_NULL
    | PF_SPEC_WHOLE_RECORDS
    | PF_SPEC_UAV_NON_NULL
    | PF_SPEC_UNCHECKED_BUFFERS;

/// Compiler-proven threadgroup coalescing contract emitted in `ShaderReflection::json`
/// for opt-in `compat` compute kernels (`Profile::Strict` and non-eligible kernels
/// keep `TgCoalesce::None` and leave `json` empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TgCoalesce {
    #[default]
    None,
    /// Barrier-free, shared-memory-free, wave/quad-free: any integer multiple
    /// `[tx * fx, ty * fy, tz * fz]` up to `cap` total threads is sound.
    Any(u32),
    /// Barrier-free, shared-memory-free, quad-free, with `orig_total % 32 == 0`
    /// and wave intrinsics: widen only the outermost non-1 dimension up to `cap`
    /// total threads so every 32-lane SIMDgroup stays identical to the original layout.
    Outer(u32),
    /// Single-SIMDgroup (`orig_total == 32`) kernel with shared memory replicated
    /// `k` times and `simdgroup_barrier` synchronization: widen only the outermost
    /// non-1 dimension by up to `k` (`k` in `2..=16`, power of two).
    SimdPacked(u32),
    /// Multi-SIMDgroup (`orig_total` in `64..=256`, `% 32 == 0`) kernel without wave
    /// intrinsics whose shared-only barriers (at most 2, so multi-stage reductions
    /// are not serialized across packed groups) and any `mip_guard` sample checks are
    /// all unconditional (outside loops, separating entry from every return): widen
    /// only the outermost non-1 dimension by an exact divisor `k` (`2..=16`) via
    /// `dispatchThreadgroups` with shared memory replicated `k` times, preserving
    /// every 32-lane SIMDgroup's exact membership and lane order.
    GroupPacked(u32),
}

impl TgCoalesce {
    /// Maximum physical threads per threadgroup targeted by this contract
    /// (`0` for [`Self::None`]).
    #[inline]
    pub const fn max_threads(self, orig_total: u32) -> u32 {
        match self {
            Self::None => 0,
            Self::Any(cap) | Self::Outer(cap) => {
                if cap > 1024 {
                    1024
                } else {
                    cap
                }
            }
            Self::SimdPacked(k) => {
                let n = k.saturating_mul(32);
                if n > 1024 { 1024 } else { n }
            }
            Self::GroupPacked(k) => {
                let n = k.saturating_mul(orig_total);
                if n > 1024 { 1024 } else { n }
            }
        }
    }

    fn tag(self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Any(cap) => Some(format!("any{cap}")),
            Self::Outer(cap) => Some(format!("outer{cap}")),
            Self::SimdPacked(k) => Some(format!("simd{k}")),
            Self::GroupPacked(k) => Some(format!("group{k}")),
        }
    }

    fn parse_tag(tag: &str) -> Self {
        if let Some(n) = tag.strip_prefix("any") {
            return n
                .parse::<u32>()
                .ok()
                .filter(|&c| c.is_power_of_two() && (64..=1024).contains(&c))
                .map_or(Self::None, Self::Any);
        }
        if let Some(n) = tag.strip_prefix("outer") {
            return n
                .parse::<u32>()
                .ok()
                .filter(|&c| c.is_power_of_two() && (64..=1024).contains(&c))
                .map_or(Self::None, Self::Outer);
        }
        if let Some(n) = tag.strip_prefix("simd") {
            return n
                .parse::<u32>()
                .ok()
                .filter(|&k| k.is_power_of_two() && (2..=16).contains(&k))
                .map_or(Self::None, Self::SimdPacked);
        }
        if let Some(n) = tag.strip_prefix("group") {
            return n
                .parse::<u32>()
                .ok()
                .filter(|&k| (2..=16).contains(&k))
                .map_or(Self::None, Self::GroupPacked);
        }
        Self::None
    }

    pub fn to_reflection_json(self) -> String {
        self.tag()
            .map_or_else(String::new, |tag| format!("{{\"tg_coalesce\":\"{tag}\"}}"))
    }

    pub fn from_reflection_json(s: &str) -> Self {
        let rest = s
            .strip_prefix("{\"compat\":true,\"tg_coalesce\":\"")
            .or_else(|| s.strip_prefix("{\"tg_coalesce\":\""));
        rest.and_then(|r| r.strip_suffix("\"}"))
            .map_or(Self::None, Self::parse_tag)
    }
}

/// True when `reflection.json` carries the canonical [`Profile::Compat`]
/// marker (distinct from [`Profile::Strict`] and [`Profile::DebugFaults`], which
/// keep fault reporting and strict admission enabled).
pub fn is_compat_reflection_json(s: &str) -> bool {
    if s == "{\"compat\":true}" {
        return true;
    }
    s.strip_prefix("{\"compat\":true,\"tg_coalesce\":\"")
        .and_then(|r| r.strip_suffix("\"}"))
        .is_some_and(|tag| TgCoalesce::parse_tag(tag) != TgCoalesce::None)
}

/// True when `reflection.json` is an accepted canonical native payload for `stage`.
/// Strict shaders keep an empty string; `Profile::Compat` stages may carry
/// `{"compat":true}`, and compute may additionally carry a valid `tg_coalesce` tag.
pub fn allows_native_reflection_json(stage: ShaderStage, s: &str) -> bool {
    if s.is_empty() || s == "{\"compat\":true}" {
        return true;
    }
    if stage != ShaderStage::Compute {
        return false;
    }
    if is_compat_reflection_json(s) {
        return true;
    }
    s.strip_prefix("{\"tg_coalesce\":\"")
        .and_then(|r| r.strip_suffix("\"}"))
        .is_some_and(|tag| TgCoalesce::parse_tag(tag) != TgCoalesce::None)
}

fn compute_reflection_json(compat_fast: bool, mode: TgCoalesce) -> String {
    if compat_fast {
        match mode.tag() {
            Some(tag) => format!("{{\"compat\":true,\"tg_coalesce\":\"{tag}\"}}"),
            None => "{\"compat\":true}".to_owned(),
        }
    } else {
        mode.to_reflection_json()
    }
}

/// Return the per-group inactive-SRV exclusion bit for `group` (`0..4`).
pub const fn pf_spec_no_inactive_bit(group: u32) -> Option<u32> {
    match group {
        0 => Some(PF_SPEC_NO_INACTIVE_0),
        1 => Some(PF_SPEC_NO_INACTIVE_1),
        2 => Some(PF_SPEC_NO_INACTIVE_2),
        3 => Some(PF_SPEC_NO_INACTIVE_3),
        _ => None,
    }
}

/// Return the per-group proven-excluded inactive-SRV bit for `group` (`0..4`).
pub const fn pf_spec_excluded_bit(group: u32) -> Option<u32> {
    match group {
        0 => Some(PF_SPEC_EXCLUDED_0),
        1 => Some(PF_SPEC_EXCLUDED_1),
        2 => Some(PF_SPEC_EXCLUDED_2),
        3 => Some(PF_SPEC_EXCLUDED_3),
        _ => None,
    }
}

/// Required byte alignment for `PF_SPEC_WHOLE_RECORDS` on a structured buffer
/// with element `stride` (16 for 16-byte multiples, 8 for 8-byte, else 4).
pub const fn pf_spec_structured_align(stride: u32) -> u32 {
    if stride % 16 == 0 {
        16
    } else if stride % 8 == 0 {
        8
    } else {
        4
    }
}

/// True when `r` either uses no function constants or declares solely a subset
/// of the known native specialization constants (`pf_spec_flags`,
/// `pf_spec_non_null`, `pf_spec_null`) with unique names and matching types.
pub fn allows_native_function_constants(r: &ShaderReflection) -> bool {
    if !r.needs_function_constants {
        return r.function_constants.is_empty();
    }
    if r.function_constants.is_empty() || r.function_constants.len() > 3 {
        return false;
    }
    let mut seen = [false; 3];
    for c in &r.function_constants {
        let slot = match (c.name.as_str(), c.ty) {
            (PF_SPEC_FLAGS_FC_NAME, PF_SPEC_FLAGS_MTL_TYPE) => 0,
            (PF_SPEC_NON_NULL_FC_NAME, PF_SPEC_MASK_MTL_TYPE) => 1,
            (PF_SPEC_NULL_FC_NAME, PF_SPEC_MASK_MTL_TYPE) => 2,
            _ => return false,
        };
        if seen[slot] {
            return false;
        }
        seen[slot] = true;
    }
    true
}

/// Native DXIL lowering contract.
///
/// - [`Profile::Strict`] (default): preserves the existing D3D11.3 software-reference
///   filtering, rounding, and fault-reporting semantics.
/// - [`Profile::Compat`]: opt-in MSC-compatible profile using hardware texture
///   sampling/gather and fast-math where DXIL allows (honoring `!dx.precise`,
///   `DisableMathRefactoring`, `DisableOptimizations`, and
///   `DISABLE_NAN_INF_OPTIMIZATION`), with fault-free fragment early-Z.
/// - [`Profile::DebugFaults`]: [`Profile::Compat`] with fragment sparse/indexed
///   fault reporting kept enabled (`no_fragment_faults = false`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Strict,
    Compat,
    DebugFaults,
}

impl Default for Profile {
    fn default() -> Self {
        if cfg!(feature = "profile-compat") {
            Self::Compat
        } else if cfg!(feature = "profile-debug-faults") {
            Self::DebugFaults
        } else {
            Self::Strict
        }
    }
}

impl Profile {
    /// Parse a profile name (`""` or `"strict"` -> [`Self::Strict`],
    /// `"compat"` or `"auto"` -> [`Self::Compat`], `"debug-faults"` /
    /// `"debug_faults"` -> [`Self::DebugFaults`]).
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "strict" => Ok(Self::Strict),
            "compat" | "auto" => Ok(Self::Compat),
            "debug-faults" | "debug_faults" => Ok(Self::DebugFaults),
            _ => Err(invalid(format!(
                "unknown PORT_SHADER_PROFILE {raw:?}, expected strict, compat, auto, or debug-faults"
            ))),
        }
    }

    /// Parse `PORT_SHADER_PROFILE` (unset -> [`Self::default()`], honoring
    /// compile-time `profile-compat` / `profile-debug-faults` features).
    pub fn from_env() -> Result<Self> {
        match std::env::var("PORT_SHADER_PROFILE") {
            Err(std::env::VarError::NotPresent) => Ok(Self::default()),
            Ok(raw) => Self::parse(&raw),
            Err(_) => Err(invalid("PORT_SHADER_PROFILE must be UTF-8")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Compat => "compat",
            Self::DebugFaults => "debug-faults",
        }
    }

    /// True for [`Self::Compat`] and [`Self::DebugFaults`].
    pub const fn is_compat(self) -> bool {
        matches!(self, Self::Compat | Self::DebugFaults)
    }
}

/// Translate a single original shader under an explicit [`Profile`].
pub fn translate_with_profile(
    req: &CompileRequest<'_>,
    profile: Profile,
    rtz_half_pack: bool,
) -> Result<Translation> {
    let passes = match profile {
        Profile::Strict => Passes::default(),
        Profile::Compat => Passes::compat(rtz_half_pack),
        Profile::DebugFaults => Passes {
            no_fragment_faults: false,
            ..Passes::compat(rtz_half_pack)
        },
    };
    translate_with_passes(req, passes)
}

/// Translate a single original shader. An omitted stage or entry is derived
/// from the container and its entry metadata. No external compiler is loaded.
/// Before compute dispatch, check the final pipeline width against
/// [`ComputeWaveRequirement::from_dxil`] for this same input.
pub fn translate(req: &CompileRequest<'_>) -> Result<Translation> {
    translate_with_passes(req, Passes::default())
}

/// Inspect the same accepted request as [translate], including all linked
/// bodies. Pure source analysis, with no device, toolchain, cache or policy IO.
/// Empty means the original edge proof succeeded for every missing input.
pub fn phi_refinements(req: &CompileRequest<'_>) -> Result<Vec<PhiRefinement>> {
    Ok(translate(req)?.phi_refinements)
}

/// Diagnose requests for which no explicit unspecified PHI input may reach
/// an observation. This additional source proof makes no claim of bitwise
/// agreement with another compiler.
pub fn translate_strict(req: &CompileRequest<'_>) -> Result<Translation> {
    let t = translate(req)?;
    if let Some(edge) = t.phi_refinements.first() {
        return Err(unsupported(&edge.reason).at(&edge.entry));
    }
    Ok(t)
}

/// Same importer, verification, ABI and emitter, without optional passes.
pub fn translate_unoptimized(req: &CompileRequest<'_>) -> Result<Translation> {
    translate_with_passes(req, Passes::NONE)
}

/// Select individual transformations for differential tests. A source
/// DisableOptimizations flag suppresses all optional transformations.
pub fn translate_with_passes(req: &CompileRequest<'_>, passes: Passes) -> Result<Translation> {
    compile(req, passes, None, None)
}

/// Debug output for offline inspection. The IR spelling is intentionally
/// unstable and must not be used as a cache key or a serialization format.
#[derive(Debug, Clone, PartialEq)]
pub struct Inspection {
    pub input_ir: String,
    pub output_ir: String,
    pub translation: Translation,
}

/// Return verified SSA dumps as well as bindings, MSL and pass explanations.
pub fn inspect(req: &CompileRequest<'_>, passes: Passes) -> Result<Inspection> {
    let mut dumps = (String::new(), String::new());
    let translation = compile(req, passes, Some(&mut dumps), None)?;
    Ok(Inspection {
        input_ir: dumps.0,
        output_ir: dumps.1,
        translation,
    })
}

fn translate_as(req: &CompileRequest<'_>, helper: Option<ShaderStage>) -> Result<Translation> {
    compile(req, Passes::default(), None, helper)
}

fn checked_module(
    dxil: &[u8],
    expected_stage: Option<ShaderStage>,
) -> Result<(
    dxbc::Container<'_>,
    dxbc::ProgramInfo,
    ShaderStage,
    &'static str,
    stream::Block,
)> {
    let c = dxbc::Container::parse(dxil).map_err(|e| invalid(e.to_string()))?;
    request::container(dxil, &c, expected_stage)?;
    if c.is_sm4_bytecode() {
        return Err(unsupported("legacy SHDR/SHEX bytecode"));
    }
    for tag in [dxbc::FOURCC_PSV0, dxbc::FOURCC_SFI0, dxbc::FOURCC_RTS0] {
        if c.parts.iter().filter(|p| p.fourcc == tag).count() > 1 {
            return Err(invalid(format!(
                "duplicate {} part",
                String::from_utf8_lossy(&tag)
            )));
        }
    }
    let part = c
        .part(dxbc::FOURCC_DXIL)
        .ok_or_else(|| invalid("missing DXIL part"))?;
    let profile =
        dxbc::ProgramInfo::parse(part).ok_or_else(|| invalid("bad DXIL program header"))?;
    let (stage, default_name) = match profile.kind {
        dxbc::ProgramKind::Compute => (ShaderStage::Compute, "port_compute"),
        dxbc::ProgramKind::Vertex => (ShaderStage::Vertex, "port_vertex"),
        dxbc::ProgramKind::Geometry => (ShaderStage::Geometry, "port_geometry"),
        dxbc::ProgramKind::Hull => (ShaderStage::Hull, tessellation::OBJECT_ENTRY),
        dxbc::ProgramKind::Domain => (ShaderStage::Domain, tessellation::DOMAIN_ENTRY),
        dxbc::ProgramKind::Pixel => (ShaderStage::Fragment, FRAGMENT_ENTRY),
        dxbc::ProgramKind::Mesh => (ShaderStage::Mesh, MESH_ENTRY),
        dxbc::ProgramKind::Amplification => (ShaderStage::Amplification, OBJECT_ENTRY),
        other => return Err(unsupported(format!("shader stage {other:?}"))),
    };
    if let Some(expected) = expected_stage.filter(|&s| s != stage) {
        return Err(invalid(format!("expected {expected:?}, got {stage:?}")));
    }
    if profile.major != 6 || profile.minor > 8 || profile.dxil_version >> 8 != 1 {
        return Err(unsupported(format!(
            "profile {} DXIL {:#x}",
            profile.profile(),
            profile.dxil_version
        )));
    }
    if part.len() < 24
        || u32::from_le_bytes(part[4..8].try_into().unwrap()) as usize * 4 != part.len()
        || u32::from_le_bytes(part[16..20].try_into().unwrap()) < 16
    {
        return Err(invalid("invalid DXIL program size or bitcode offset"));
    }
    let bytes =
        crate::bitcode::dxil_part_bitcode(part).ok_or_else(|| invalid("truncated DXIL bitcode"))?;
    let module = stream::module(bytes)?;
    Ok((c, profile, stage, default_name, module))
}

fn compile(
    req: &CompileRequest<'_>,
    mut passes: Passes,
    dumps: Option<&mut (String, String)>,
    helper: Option<ShaderStage>,
) -> Result<Translation> {
    let (c, profile, stage, default_name, module) = checked_module(req.dxil, req.expected_stage)?;
    if let Some(e) = req.entry_point {
        request::entry(&module, e)?;
    }
    let opts = req.options;
    // Contraction can suppress an intermediate overflow; reassociation can
    // introduce one. Respect the request before choosing a rounding schedule.
    if opts.compatibility_flags & crate::compat::DISABLE_NAN_INF_OPTIMIZATION != 0 {
        passes.quiet_draw_pairs = false;
        passes.ratio_residuals = false;
        passes.unit_ratio = false;
        passes.quantized_divisions = false;
        passes.numeric_extrema = false;
        passes.fuse_products = false;
        passes.ordered_products = false;
        passes.fuse_dots = false;
        passes.fuse_mad = false;
        passes.hardware_zero_lod = false;
        passes.hardware_volume_zero = false;
    }
    if req.local_root_signature.is_some()
        || opts.ray_tracing.is_some()
        || opts.hit_group_type.is_some()
    {
        return Err(unsupported("local roots or ray tracing options"));
    }
    if opts.function_constant_space.is_some()
        || opts.framebuffer_fetch_space.is_some()
        || opts.compatibility_flags
            & !(crate::compat::BOUNDS_CHECK
                | crate::compat::VERTEX_POSITION_INF_TO_NAN
                | crate::compat::DISABLE_NAN_INF_OPTIMIZATION
                | crate::compat::SAMPLER_LOD_BIAS)
            != 0
        || opts.validation_flags != 0
        || !opts.ignore_debug_info
    {
        return Err(unsupported(format!("compile options {opts:?}")));
    }
    if !opts.ignore_embedded_root_signature && c.part(dxbc::FOURCC_RTS0).is_some() {
        return Err(unsupported("embedded root signature selection"));
    }
    let function_name = if opts.native_ordered_routing {
        if helper.is_some()
            || opts.geometry_tessellation_emulation
            || opts.metal_function_name.is_some()
        {
            return Err(unsupported(
                "ordered routing requires the ordinary linked vertex and pixel stages",
            ));
        }
        match stage {
            ShaderStage::Vertex => ORDERED_VERTEX_ENTRY,
            ShaderStage::Fragment => ORDERED_FRAGMENT_ENTRY,
            _ => return Err(invalid("ordered routing on a non-raster stage")),
        }
    } else {
        opts.metal_function_name.as_deref().unwrap_or(default_name)
    };
    if function_name == STANDALONE_ORDERED_FRAGMENT_ENTRY {
        return Err(invalid("reserved standalone ordered pixel entry"));
    }
    if function_name.is_empty()
        || !function_name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
    {
        return Err(unsupported(format!("Metal entry name {function_name:?}")));
    }
    if opts.native_fragment.is_some() && stage != ShaderStage::Fragment {
        return Err(invalid("fragment targets on a non-pixel stage"));
    }
    if matches!(stage, ShaderStage::Hull | ShaderStage::Domain) {
        if helper.is_some() {
            return Err(invalid(
                "geometry helper requested for a tessellation entry",
            ));
        }
        return tessellation::translate(req, &module, &c, profile, function_name, passes, dumps);
    }
    let mut ir = decode::import_inner(
        &module,
        &c,
        profile,
        passes.quantized_divisions || passes.numeric_extrema,
    )?;
    let ordered = stage == ShaderStage::Fragment && raster_order::requested(&ir)?;
    // The original standalone request has no vertex or attachment state.
    // Preserve even an unused declared index. The ordinary Metal system
    // input would expose the physical (possibly clamped) destination.
    let standalone_route =
        if ordered && !opts.native_ordered_routing && opts.native_fragment.is_none() {
            ir.graphics
                .as_ref()
                .and_then(graphics::Interface::ordered_inputs)
        } else {
            None
        };
    let function_name = if standalone_route.is_some() {
        if opts.metal_function_name.is_some() {
            return Err(unsupported(
                "custom entry name for a standalone ordered pixel",
            ));
        }
        STANDALONE_ORDERED_FRAGMENT_ENTRY
    } else {
        function_name
    };
    let ordered_routing = opts.native_ordered_routing || standalone_route.is_some();
    if ordered_routing && stage == ShaderStage::Fragment {
        if !ordered {
            return Err(invalid(
                "ordered routing requires a raster-ordered pixel shader",
            ));
        }
        // The PS can ignore either or both indices. Any that it does consume
        // must see the leading vertex's original, unclamped bits.
        geometry::forward_indices(&mut ir)?;
    }
    if ordered && opts.geometry_tessellation_emulation {
        return Err(unsupported(
            "raster order through an emulated pre-raster stage",
        ));
    }
    let static_sample_mask = if stage == ShaderStage::Fragment {
        opts.sample_mask.filter(|&m| m != u32::MAX)
    } else {
        None
    };
    if ordered && static_sample_mask.is_some_and(|m| m != 0) {
        return Err(unsupported(
            "raster order requires single-sample coverage (sample_mask 0 or 1)",
        ));
    }
    if stage == ShaderStage::Fragment {
        ir.graphics
            .as_mut()
            .ok_or_else(|| invalid("missing pixel interface"))?
            .sample_mask = static_sample_mask;
    }
    if let Some(targets) = opts.native_fragment {
        crate::fragment::validate(&targets, opts.int_rt_mask).map_err(invalid)?;
        ir.graphics
            .as_mut()
            .ok_or_else(|| invalid("missing pixel interface"))?
            .project_outputs(&targets)?;
        graphics::Interface::link_writes(&mut ir)?;
    } else if stage == ShaderStage::Fragment {
        ir.graphics
            .as_mut()
            .ok_or_else(|| invalid("missing pixel interface"))?
            .standalone_outputs(opts.int_rt_mask)?;
    }
    let (mut plan, mut optimizations) = lower(&mut ir, req, passes, dumps)?;
    plan.compat = passes.compat;
    plan.compat_fast = passes.compat && passes.no_fragment_faults;
    plan.rtz_half_pack = passes.rtz_half_pack;
    plan.fast_math = passes.compat
        && !ir.disable_optimizations
        && !ir.disable_math_refactoring
        && opts.compatibility_flags & crate::compat::DISABLE_NAN_INF_OPTIMIZATION == 0;
    plan.native_min_float = plan.fast_math && stage == ShaderStage::Compute;
    if plan.compat_fast {
        plan.function_constants = passes.function_constants;
    }
    if stage == ShaderStage::Fragment && opts.native_fragment.is_none() {
        graphics::Interface::finish_standalone(&mut ir)?;
    }
    if ordered && !plan.access.iter().any(|a| a.raster_ordered) {
        return Err(unsupported(
            "no live binding for the original raster order requirement",
        ));
    }
    if helper.is_none() && tessellation::is_adapter(req, stage) {
        return tessellation::adapter(req, &ir, stage, plan, optimizations);
    }
    if helper.is_some()
        || stage == ShaderStage::Geometry
        || stage == ShaderStage::Vertex && opts.geometry_tessellation_emulation
    {
        let mode = helper.map_or(geometry::Mode::Entry, geometry::Mode::Helper);
        return geometry::translate(req, &ir, stage, function_name, mode, plan, optimizations);
    }
    let routed = (stage == ShaderStage::Fragment
        && opts.geometry_tessellation_emulation
        && function_name == geometry::ROUTED_FRAGMENT_ENTRY)
        .then(|| geometry::route_fragment(&mut ir, opts))
        .transpose()?;
    let opts = routed.as_ref().unwrap_or(opts);
    let info = match (&ir.graphics, &ir.mesh) {
        (Some(graphics), None) => graphics.reflection(&ir, opts, standalone_route)?,
        (None, Some(mesh)) => mesh.reflection(opts)?,
        (None, None) => StageInfo::Compute {
            threadgroup_size: ir.threads,
        },
        _ => return Err(invalid("multiple stage interfaces")),
    };
    plan.function_constants = passes.function_constants;
    plan.no_fragment_faults = passes.no_fragment_faults && stage == ShaderStage::Fragment;
    plan_emission(
        &mut ir,
        &mut plan,
        stage,
        !ordered_routing && !opts.geometry_tessellation_emulation,
        passes,
        &mut optimizations,
    );
    let visibility = if passes.fragment_visibility
        && stage == ShaderStage::Fragment
        && !ordered_routing
        && !opts.geometry_tessellation_emulation
        && static_sample_mask.is_none()
    {
        indexed::draw::visibility::derive(&ir, &plan, function_name, &mut optimizations)
    } else {
        None
    };
    plan.fragment_visibility = visibility.is_some();
    let (mut msl, fragment_gradients) = emit::source_reporting(
        &ir,
        &plan,
        function_name,
        ordered_routing,
        &mut optimizations,
    )?;
    if let Some(kernel) = visibility {
        msl.push_str(&kernel);
    } else if passes.prepared_gradients
        && stage == ShaderStage::Fragment
        && !ordered_routing
        && !opts.geometry_tessellation_emulation
        && static_sample_mask.is_none()
    {
        indexed::draw::prepared::emit(
            &mut msl,
            &ir,
            &mut plan,
            function_name,
            &fragment_gradients,
            &passes,
            &mut optimizations,
        )?;
    }
    let function_constants =
        inject_spec_constants(&mut msl, &plan, opts.compatibility_flags, true);
    let uses_spec = !function_constants.is_empty();
    let compat_fast = plan.compat_fast;
    let reflection_json = if stage == ShaderStage::Compute {
        compute_reflection_json(compat_fast, plan.tg_coalesce)
    } else if compat_fast {
        "{\"compat\":true}".to_owned()
    } else {
        String::new()
    };
    Ok(Translation {
        msl,
        group_refinements: plan.memory.refinements(&ir),
        reflection: ShaderReflection {
            stage,
            function_name: function_name.to_owned(),
            resources: plan.locations(),
            needs_function_constants: uses_spec,
            function_constants,
            info,
            json: reflection_json,
        },
        uav_ordering: memory::uav::source_ordering(&ir, &plan)?,
        access: plan.access,
        source_entry: ir.entry,
        phi_refinements: ir.refined.into_values().collect(),
        fragment_gradients,
        optimizations,
    })
}

/// Coarse target physical threadgroup cap derived from static SSA value count
/// and filtered texture pressure. Small kernels amortize threadgroup launch
/// rate up to 1024 threads; larger or 2D sample/gather-heavy kernels stay
/// capped so `maxTotalThreadsPerThreadgroup` preserves register occupancy and
/// texture-unit scheduling headroom.
fn coalesce_thread_cap(ir: &ir::Shader) -> u32 {
    let mut values = 0usize;
    let mut filtered_tex = 0usize;
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if i.result.is_some() {
            values += 1;
        }
        if matches!(
            i.op,
            ir::Op::Dx {
                opcode: 60..=65 | 73 | 74 | 223 | 224,
                ..
            }
        ) {
            filtered_tex += 1;
        }
    }
    let mut cap = match values {
        ..256 => 1024,
        256..512 => 512,
        512..1024 if filtered_tex == 0 => 512,
        512..1024 if ir.threads[2] == 1 && filtered_tex >= 8 => 0,
        512..1024 => 256,
        1024..1536 => 128,
        _ => 0,
    };
    if ir.threads[2] == 1 && filtered_tex >= 8 {
        cap = cap.min(128);
    }
    cap
}

/// True when removing `skip` disconnects block `0` from every `Exit::Return` block.
fn separates_entry_from_returns(blocks: &[ir::Block], skip: usize) -> bool {
    if skip == 0 {
        return true;
    }
    let mut seen = vec![false; blocks.len()];
    let mut stack = vec![0usize];
    while let Some(b) = stack.pop() {
        if b == skip || std::mem::replace(&mut seen[b], true) {
            continue;
        }
        if matches!(blocks[b].exit, ir::Exit::Return) {
            return false;
        }
        stack.extend(blocks[b].exit.targets());
    }
    true
}

fn derive_tg_coalesce(ir: &ir::Shader, plan: &bindings::Plan) -> TgCoalesce {
    const MAX_PACKED_TG_BYTES: u64 = 16_384;
    if !plan.compat
        || !plan.function_constants
        || ir.disable_optimizations
        || !wave::is_compute(ir)
        || wave::uses_quad_remap(ir)
        || !plan.memory.tg_locals.is_empty()
        || plan.memory.masked_sync.is_some()
        || plan.memory.payload.is_some()
        || plan.access.iter().any(|a| a.guarded_index())
    {
        return TgCoalesce::None;
    }
    let orig_total = ir
        .threads
        .into_iter()
        .try_fold(1u32, u32::checked_mul)
        .unwrap_or(0);
    let cap = coalesce_thread_cap(ir);
    if orig_total == 0 || orig_total > 512 || orig_total % 32 != 0 || cap <= orig_total {
        return TgCoalesce::None;
    }
    let mut uses_quad = false;
    let mut uses_wave = false;
    let mut has_barrier = false;
    let mut barrier_count = 0usize;
    let mut has_non_local_barrier = false;
    let has_mip_guard = plan.access.iter().any(|a| a.mip_guard.is_some());
    let mut sync_blocks = std::collections::BTreeSet::new();
    for (bi, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if let ir::Op::Dx { opcode, .. } = i.op {
                if matches!(opcode, 121..=123 | 222) {
                    uses_quad = true;
                } else if wave::is_opcode(opcode) {
                    uses_wave = true;
                } else if matches!(opcode, 80 | 244..=246) {
                    has_barrier = true;
                    barrier_count += 1;
                    sync_blocks.insert(bi);
                    if !memory::barrier::is_shared_only_or_noop(ir, i, opcode) {
                        has_non_local_barrier = true;
                    }
                } else if matches!(opcode, 157 | 159) {
                    return TgCoalesce::None;
                } else if has_mip_guard && opcode == 62 {
                    sync_blocks.insert(bi);
                }
            }
        }
    }
    if uses_quad {
        return TgCoalesce::None;
    }
    let tg_bytes: u64 = ir
        .globals
        .values()
        .filter(|g| g.initial.is_none())
        .map(|g| u64::from(g.words).saturating_mul(4))
        .sum();
    let has_tg_globals = ir.globals.values().any(|g| g.initial.is_none());
    if !has_tg_globals && !has_barrier {
        return if uses_wave {
            TgCoalesce::Outer(cap)
        } else {
            TgCoalesce::Any(cap)
        };
    }
    let has_coherent_atomic = plan
        .access
        .iter()
        .any(|r| r.globally_coherent && r.atomic);
    if has_non_local_barrier || has_coherent_atomic {
        return TgCoalesce::None;
    }
    if orig_total == 32 {
        let max_k = (cap / 32).min(16);
        for k in [16u32, 8, 4, 2] {
            if k <= max_k && u64::from(k).saturating_mul(tg_bytes) <= MAX_PACKED_TG_BYTES {
                return TgCoalesce::SimdPacked(k);
            }
        }
        return TgCoalesce::None;
    }
    let has_inactive = plan.access.iter().any(|a| a.inactive.is_some())
        || !plan.inactive_tests.is_empty();
    let has_return = ir.blocks.iter().any(|b| matches!(b.exit, ir::Exit::Return));
    if !uses_wave
        && (64..=256).contains(&orig_total)
        && barrier_count <= 2
        && !has_inactive
        && has_return
        && indexed::contract(&plan.access).is_ok_and(|v| v.is_none())
    {
        let Ok(order) = cfg::order(&ir.blocks) else {
            return TgCoalesce::None;
        };
        let Ok(pred) = cfg::predecessors(&ir.blocks) else {
            return TgCoalesce::None;
        };
        let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
            return TgCoalesce::None;
        };
        let in_loop = |b: usize| loops.values().any(|body| body.contains(&b));
        let all_unconditional = sync_blocks
            .iter()
            .all(|&b| !in_loop(b) && separates_entry_from_returns(&ir.blocks, b));
        if all_unconditional {
            let max_k = (cap / orig_total).min(16);
            let mut best_k = 0u32;
            for k in 2..=max_k {
                if u64::from(k).saturating_mul(tg_bytes) <= MAX_PACKED_TG_BYTES {
                    best_k = k;
                }
            }
            if best_k >= 2 {
                return TgCoalesce::GroupPacked(best_k);
            }
        }
    }
    TgCoalesce::None
}

/// Complete the stage-specific proofs and scheduling after lowering.
/// These decisions can append sites to the optimization report without
/// changing the verified SSA instructions.
fn plan_emission(
    ir: &mut ir::Shader,
    plan: &mut bindings::Plan,
    stage: ShaderStage,
    ordinary_draw: bool,
    passes: Passes,
    optimizations: &mut Vec<Optimization>,
) {
    if passes.compat {
        if stage == ShaderStage::Compute {
            if passes.no_fragment_faults {
                compute_guards_compat(ir, plan);
            } else {
                compute_guards(ir, plan);
            }
            if passes.structured_words {
                plan.structured_words = emit::StructuredWords::derive(ir, plan, optimizations);
                if passes.record_reads && !plan.structured_words.is_empty() {
                    plan.record_reads = emit::RecordReads::derive(ir, plan, optimizations);
                }
            }
            if passes.shared_vectors {
                plan.memory.plan_vectors(ir, optimizations);
            }
            if passes.private_loop_bounds {
                plan.memory.plan_private_tables(ir, optimizations);
            }
            plan.memory.plan_scalar_locals(ir, optimizations);
            plan.memory.plan_tg_locals(ir, optimizations);
            plan.tg_coalesce = derive_tg_coalesce(ir, plan);
            match plan.tg_coalesce {
                TgCoalesce::SimdPacked(k) => {
                    plan.memory.group_pack = k;
                    plan.memory.single_simd_pack = true;
                }
                TgCoalesce::GroupPacked(k) => {
                    plan.memory.group_pack = k;
                    plan.memory.single_simd_pack = false;
                }
                TgCoalesce::None | TgCoalesce::Any(_) | TgCoalesce::Outer(_) => {}
            }
        } else {
            if ordinary_draw && !passes.no_fragment_faults {
                indexed::draw::derive(stage, ir, plan);
            }
            heap_lod::derive(ir, plan);
            if matches!(stage, ShaderStage::Mesh | ShaderStage::Amplification)
                && passes.shared_vectors
            {
                plan.memory.plan_vectors(ir, optimizations);
            }
            if passes.private_loop_bounds {
                plan.memory.plan_private_tables(ir, optimizations);
            }
            plan.memory.plan_scalar_locals(ir, optimizations);
        }
        if !passes.rtz_half_pack && !ir.disable_optimizations {
            plan.half_narrow = true;
        }
        return;
    }
    if stage == ShaderStage::Compute {
        compute_guards(ir, plan);
        if passes.half_narrow && !ir.disable_optimizations {
            for i in ir.blocks.iter().flat_map(|b| &b.code) {
                if matches!(i.op, ir::Op::Dx { opcode: 130, .. }) {
                    plan.half_narrow = true;
                    optimizations.push(Optimization::inst(
                        "half_narrow",
                        i,
                        "pack a legacy half using bounded integer shifts",
                    ));
                }
            }
        }
        if passes.checked_cbv {
            plan.checked_cbv = emit::CheckedCbv::derive(ir, plan, optimizations);
        }
        if passes.compute_root_rows {
            emit::ConstantRows::plan_compute(ir, plan, optimizations);
        }
        if passes.structured_words {
            plan.structured_words = emit::StructuredWords::derive(ir, plan, optimizations);
            if passes.record_reads && !plan.structured_words.is_empty() {
                plan.record_reads = emit::RecordReads::derive(ir, plan, optimizations);
            }
            if passes.static_fields && !plan.structured_words.is_empty() {
                emit::StructuredWords::mark_static(ir, plan, optimizations);
                if passes.static_runs {
                    emit::RecordReads::mark_static_runs(ir, plan, optimizations);
                }
            }
            if (passes.record_limits || passes.record_tails) && !plan.structured_words.is_empty() {
                emit::RecordReads::refine_compute(ir, plan, passes, optimizations);
            }
        }
        if passes.cbv_spans && !passes.table_rows {
            emit::CheckedCbv::mark_spans(ir, plan, optimizations, false);
        }
        if passes.shared_vectors {
            plan.memory.plan_vectors(ir, optimizations);
        }
        if passes.private_loop_bounds {
            plan.memory.plan_private_tables(ir, optimizations);
        }
        if passes.reciprocal {
            refactor::plan_reciprocals(ir, plan, passes.unit_ratio, optimizations);
        }
        if passes.fuse_products {
            plan.fusions = fused::derive(ir, optimizations);
        } else if passes.ordered_products && plan.memory.masked_sync.is_none() {
            plan.fusions = fused::weighted::derive(ir, plan, optimizations);
        }
        if passes.loop_values {
            plan.loop_values = optimize::LoopValues::derive(ir, plan, optimizations);
        }
        if passes.gather_snap && !ir.disable_optimizations {
            texture::plan_gather_snap(ir, plan, optimizations);
        }
        if passes.gather_runs && !passes.loop_values && !passes.sample_join {
            plan.gather_runs = emit::GatherRuns::derive(ir, plan, optimizations);
            plan.gather_switch = passes.gather_switch;
        }
        if passes.sample_runs {
            ir.sample_runs = emit::SampleRuns::derive(ir, plan, optimizations);
        }
        if passes.sample_join {
            ir.sample_joins = emit::SampleJoins::derive(
                ir,
                plan,
                optimizations,
                passes.sample_priority && passes.branch_regions,
            );
        }
        if passes.share_zero_lod {
            plan.inline_zero_view = passes.inline_zero_view;
            plan.packed_zero_lod = passes.packed_zero_lod && plan.plane_fma;
            optimize::share_zero_lod(ir, plan, optimizations);
        }
        if passes.level_calls {
            plan.level_calls = texture::LevelCalls::derive(ir, plan, optimizations);
            if passes.level_zero_route {
                plan.level_calls.route_zero(ir, optimizations);
            }
        }
        if passes.hardware_zero_lod || passes.hardware_volume_zero {
            optimize::hardware_zero_lod(ir, plan, &passes, optimizations);
        }
        if passes.sample_components {
            texture::LevelCalls::plan_components(ir, plan, optimizations);
        }
        if passes.paired_zero && passes.hardware_zero_lod && !passes.loop_values && !passes.sample_join {
            let mut paired = emit::PairedZero::derive(ir, plan, optimizations);
            if passes.sample_loop
                && !passes.sample_runs
                && !passes.ordered_products
                && !passes.texture_updates
            {
                paired.reconstruct(ir, plan, optimizations);
            }
            if passes.paired_floor {
                paired.specialize(ir, plan, optimizations);
            }
            plan.paired_zero = paired;
        }
        if passes.quantized_divisions && !passes.loop_values && !plan.paired_zero.active() {
            plan.quantized_divisions = quantized::derive(ir, plan, optimizations);
        }
        if passes.numeric_extrema
            && !passes.loop_values
            && !plan.paired_zero.active()
            && !passes.sample_join
            && !passes.sample_runs
        {
            plan.extrema = extrema::derive(ir, plan, optimizations).unwrap_or_default();
        }
        if passes.view_runs
            && passes.hardware_zero_lod
            && !passes.loop_values
            && !passes.sample_join
            && !passes.sample_runs
            && !passes.texture_updates
        {
            plan.view_runs = emit::ViewRuns::derive(ir, plan, optimizations);
        }
        if passes.array_zero_runs && !passes.loop_values && !passes.sample_join {
            let active = passes.active_array_zero
                && passes.hardware_zero_lod
                && ir.can_refactor_float
                && !passes.sample_runs
                && !passes.texture_updates;
            plan.array_levels = emit::ArrayLevels::derive(ir, plan, active, optimizations);
        }
        if passes.ordered_levels || passes.cube_width {
            texture::LevelCalls::plan_ordinary(ir, plan, passes, optimizations);
        }
        if passes.live_sampler {
            for i in texture::LevelCalls::live_samplers(ir, plan) {
                plan.live_samplers.insert(i.result.unwrap());
                optimizations.push(Optimization::inst(
                    "live_sampler",
                    i,
                    "check the current packed image and sampler before simplifying mip selection",
                ));
            }
        }
    } else {
        if ordinary_draw {
            indexed::draw::derive(stage, ir, plan);
            if stage == ShaderStage::Fragment && passes.record_reads {
                plan.record_reads = emit::RecordReads::derive(ir, plan, optimizations);
            }
            if passes.fragment_tail {
                emit::plan_fragment_tail(ir, &passes, plan, optimizations);
            }
            if passes.reuse_texture_slots {
                optimize::reuse_texture_slots(ir, plan, optimizations);
                if passes.mip_extents {
                    optimize::mip_extents(ir, plan, optimizations);
                    if passes.capped_mips {
                        texture::capped_mips(ir, plan, optimizations);
                    }
                }
                if passes.group_texture_loads {
                    plan.texture_loads =
                        texture::LoadGroups::derive(ir, plan, optimizations, passes.distinct_mips);
                }
            }
        }
        heap_lod::derive(ir, plan);
        if ordinary_draw && passes.quad_read_loops {
            plan.quad_read_loops = emit::QuadReadLoops::derive(
                ir,
                plan,
                optimizations,
                passes.iteration_vote,
                passes.latch_copies,
            );
        }
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.share_texture_base {
        optimize::share_texture_base(ir, plan, optimizations, passes);
        if passes.share_pages {
            plan.page_runs = indexed::draw::PageRuns::derive(ir, plan, passes, optimizations);
        }
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.output_vectors {
        plan.output_vectors = graphics::OutputVectors::derive(ir, optimizations);
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.channel_vectors {
        plan.memory.plan_channels(ir, optimizations);
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.constant_srvs {
        plan.constant_srvs = emit::ConstantSrvs::derive(ir, plan, passes.srv_bounds, optimizations);
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.constant_cbv {
        optimize::constant_cbv(ir, plan, optimizations);
        if passes.entry_words {
            plan.entry_words = emit::EntryWords::derive(ir, plan, optimizations);
        }
        if passes.constant_rows {
            plan.constant_rows = emit::ConstantRows::derive(ir, plan, optimizations);
        }
    }
    if stage == ShaderStage::Fragment
        && ordinary_draw
        && (passes.coordinate_casts || passes.coordinate_fractions)
    {
        optimize::coordinate_bounds(ir, plan, passes, optimizations);
    }
    if passes.table_rows && (stage == ShaderStage::Compute || ordinary_draw) {
        emit::CheckedCbv::mark_spans(ir, plan, optimizations, true);
    }
    if passes.draw_half_carry
        && ordinary_draw
        && stage != ShaderStage::Compute
        && !ir.disable_optimizations
    {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if matches!(i.op, ir::Op::Dx { opcode: 131, .. }) {
                plan.half_widen = math::HalfWiden::Carry;
                optimizations.push(Optimization::inst(
                    "draw_half_carry",
                    i,
                    "widen a finite half and restore the original exponent-31 sign and payload",
                ));
            }
        }
        if passes.draw_half_pairs && plan.half_widen == math::HalfWiden::Carry {
            plan.quiet_pairs = passes.quiet_draw_pairs;
            plan.half_pairs = emit::HalfPairs::derive(ir, plan, optimizations);
        }
    }
    if passes.observed_halves && stage == ShaderStage::Compute {
        plan.observed_halves = optimize::ObservedHalves::derive(ir, plan, optimizations);
    }
    if passes.guarded_floors && stage == ShaderStage::Compute {
        plan.guarded_floors = optimize::GuardedFloors::derive(ir, plan, optimizations);
    }
    if passes.predicated_scalars
        && !ir.disable_optimizations
        && (stage == ShaderStage::Compute || (stage == ShaderStage::Fragment && ordinary_draw))
    {
        optimize::predicate_scalars(
            ir,
            plan,
            optimizations,
            math::Predicated {
                compact_ftou: passes.compact_ftou,
                bounded_fraction: passes.bounded_fraction && stage == ShaderStage::Compute,
            },
        );
    }
    if stage == ShaderStage::Fragment && passes.share_gradients && ordinary_draw {
        optimize::share_gradients(ir, plan, optimizations, passes.short_gradient_lines);
    }
    if stage == ShaderStage::Fragment && passes.share_filters && ordinary_draw {
        optimize::share_filters(ir, plan, optimizations);
        if passes.share_levels {
            optimize::share_levels(ir, plan, optimizations, passes.level_endpoints);
            if passes.packed_taps && plan.short_gradient_lines && !plan.shared_gradients.is_empty()
            {
                if let Some(first) = ir
                    .blocks
                    .iter()
                    .flat_map(|b| &b.code)
                    .find(|i| i.result.is_some_and(|id| plan.shared_levels.contains(&id)))
                {
                    plan.packed_taps = true;
                    optimizations.push(Optimization::inst(
                        "packed_taps",
                        first,
                        "reuse the zero-offset packed gradient reader for explicit mip levels",
                    ));
                }
            }
        }
    }
    if passes.primary_mip && (!plan.shared_levels.is_empty() || !plan.shared_gradients.is_empty()) {
        plan.primary_mip = true;
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if i.result.is_some_and(|id| {
                plan.shared_gradients.contains(&id) || plan.shared_levels.contains(&id)
            }) {
                optimizations.push(Optimization::inst(
                    "primary_mip",
                    i,
                    "select one primary level before the ordinary 2D mip fetch",
                ));
            }
        }
    }
    if stage == ShaderStage::Compute && passes.texture_updates && !ir.disable_optimizations {
        plan.texture_updates = texture::Updates::derive(ir, plan, optimizations);
    }
    if stage == ShaderStage::Compute && passes.cube_unit_solo && plan.shared_cube_taps {
        plan.unit_cube = emit::UnitCube::derive(ir, plan, passes.cube_unit_run6, optimizations);
        if passes.cube_cell_reads {
            plan.unit_cube.enable_cells(ir, optimizations);
        }
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.shared_sample_guards {
        plan.sample_guards = texture::SampleGuards::derive(ir, plan, &passes, optimizations);
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.repeat_levels {
        plan.level_runs =
            indexed::draw::LevelRuns::derive(ir, plan, passes.inert_channels, optimizations);
    }
    if stage == ShaderStage::Fragment && ordinary_draw && passes.null_regions {
        ir.null_regions = emit::NullRegions::derive(ir, plan, passes.mip_pairs, optimizations);
    }
}

fn compute_guards(ir: &ir::Shader, plan: &mut bindings::Plan) {
    mip::derive(ir, plan);
    inactive::derive(ir, plan);
    // Preserve an existing, independently proved private argument.
    indexed::derive(ir, plan);
    // Run after projections and guarded selections, including when
    // reconstructing the complete plan from the original request.
    heap_lod::derive(ir, plan);
}

fn compute_guards_compat(ir: &ir::Shader, plan: &mut bindings::Plan) {
    mip::derive(ir, plan);
    inactive::derive(ir, plan);
    // In compat fast mode, descriptor-table dynamic indexing reads directly
    // from the bound table without a `PFIndexedDispatch` directory or fault
    // atomics; direct-heap guards still require `heap::derive`.
    indexed::derive_heap_only(ir, plan);
    heap_lod::derive(ir, plan);
}

pub(in crate::native_dxil) fn inject_spec_constants(
    msl: &mut String,
    plan: &bindings::Plan,
    compat_flags: u32,
    allow_dynamic: bool,
) -> Vec<crate::FunctionConstant> {
    if !plan.function_constants {
        return Vec::new();
    }
    let uses_flags = msl.contains(PF_SPEC_FLAGS_FC_NAME);
    let uses_non_null = msl.contains(PF_SPEC_NON_NULL_FC_NAME);
    let uses_null = msl.contains(PF_SPEC_NULL_FC_NAME);
    if !uses_flags && !uses_non_null && !uses_null {
        return Vec::new();
    }
    let mut decl = String::new();
    let mut function_constants = Vec::new();
    if plan.compat_fast {
        let mut baked = PF_SPEC_COMPAT_BAKED;
        if compat_flags & crate::compat::SAMPLER_LOD_BIAS == 0 {
            baked |= PF_SPEC_ZERO_BIAS | PF_SPEC_ZERO_MIN_LOD;
        }
        let has_dynamic = allow_dynamic
            && (plan
                .access
                .iter()
                .any(|a| a.mip_guard.is_some() || a.inactive.is_some())
                || plan.tg_coalesce != TgCoalesce::None);
        if uses_flags {
            if has_dynamic {
                decl.push_str(&format!(
                    "constant uint {PF_SPEC_FLAGS_FC_NAME} [[function_constant(0)]];\n#define {PF_SPEC_FLAGS_FC_NAME} ({PF_SPEC_FLAGS_FC_NAME} | {baked:#x}u)\n"
                ));
                function_constants.push(crate::FunctionConstant {
                    name: PF_SPEC_FLAGS_FC_NAME.to_owned(),
                    ty: PF_SPEC_FLAGS_MTL_TYPE,
                });
            } else {
                decl.push_str(&format!(
                    "#ifndef PF_SPEC_FLAGS_BAKED\n#define PF_SPEC_FLAGS_BAKED\nconstant uint {PF_SPEC_FLAGS_FC_NAME} = {baked:#x}u;\n#endif\n"
                ));
            }
        }
        if uses_non_null {
            decl.push_str(&format!(
                "#ifndef PF_SPEC_NON_NULL_BAKED\n#define PF_SPEC_NON_NULL_BAKED\nconstant ulong {PF_SPEC_NON_NULL_FC_NAME} = 0ul;\n#endif\n"
            ));
        }
        if uses_null {
            decl.push_str(&format!(
                "#ifndef PF_SPEC_NULL_BAKED\n#define PF_SPEC_NULL_BAKED\nconstant ulong {PF_SPEC_NULL_FC_NAME} = 0ul;\n#endif\n"
            ));
        }
    } else {
        if uses_flags {
            decl.push_str(&format!(
                "constant uint {PF_SPEC_FLAGS_FC_NAME} [[function_constant(0)]];\n"
            ));
            function_constants.push(crate::FunctionConstant {
                name: PF_SPEC_FLAGS_FC_NAME.to_owned(),
                ty: PF_SPEC_FLAGS_MTL_TYPE,
            });
        }
        if uses_non_null {
            decl.push_str(&format!(
                "constant ulong {PF_SPEC_NON_NULL_FC_NAME} [[function_constant(1)]];\n"
            ));
            function_constants.push(crate::FunctionConstant {
                name: PF_SPEC_NON_NULL_FC_NAME.to_owned(),
                ty: PF_SPEC_MASK_MTL_TYPE,
            });
        }
        if uses_null {
            decl.push_str(&format!(
                "constant ulong {PF_SPEC_NULL_FC_NAME} [[function_constant(2)]];\n"
            ));
            function_constants.push(crate::FunctionConstant {
                name: PF_SPEC_NULL_FC_NAME.to_owned(),
                ty: PF_SPEC_MASK_MTL_TYPE,
            });
        }
    }
    const ANCHOR: &str = "using namespace metal;\n";
    if let Some(pos) = msl.find(ANCHOR) {
        msl.insert_str(pos + ANCHOR.len(), &decl);
    } else {
        msl.insert_str(0, &decl);
    }
    function_constants
}

// Translation (including early-return adapters) and compute proof
// queries must number and link exactly the same final resource operands.
// The original-consumer query skips optimization but still needs the links.
fn link_access(
    ir: &mut ir::Shader,
    root: Option<&crate::RootSignature>,
    plan: &mut bindings::Plan,
    passes: Option<Passes>,
) -> Result<Vec<Optimization>> {
    let mut changes = match passes {
        Some(passes) => optimize::run(ir, root, plan, passes)?,
        None => Vec::new(),
    };
    packed_filter::derive(ir, plan);
    if let Some(p) = passes.filter(|p| p.fixed_axis) {
        optimize::fixed_axis(ir, plan, &mut changes, p.zero_offset_axis);
    }
    if passes.is_some_and(|p| p.plane_words) {
        optimize::plane_words(ir, plan, &mut changes);
    }
    if let Some(p) = passes.filter(|p| p.rgb_words) {
        optimize::rgb_words(ir, plan, &mut changes, p);
    }
    if passes.is_some_and(|p| p.direct_zero_lod) {
        optimize::direct_zero_lod(ir, plan, &mut changes);
    }
    Ok(changes)
}

/// Hull and patch share a module but have independent SSA and binding plans.
/// Append both functions when the caller requests the verified dumps.
fn lower(
    ir: &mut ir::Shader,
    req: &CompileRequest<'_>,
    passes: Passes,
    mut dumps: Option<&mut (String, String)>,
) -> Result<(bindings::Plan, Vec<Optimization>)> {
    let mut plan = verify::prepare(ir, req.root_signature)?;
    if let Some(d) = dumps.as_deref_mut() {
        d.0.push_str(&ir.dump());
    }
    let changes = link_access(ir, req.root_signature, &mut plan, Some(passes))?;
    if let Some(d) = dumps {
        d.1.push_str(&ir.dump());
    }
    Ok((plan, changes))
}

#[cfg(test)]
mod tests;
