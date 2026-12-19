//! Resolve logical ranges against the runtime layout. In particular table offsets
//! are in descriptors, root offsets are in bytes, and static order is significant.
use super::{arrays, invalid, unsupported, Result};
use crate::{
    root_signature::flags, DescriptorRangeType as Class, ResourceLocation, ResourceType,
    RootDescriptorKind, RootParameterKind, RootParameterLayoutKind as Param, RootSignature,
    RootSignatureVersion,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Raw,
    /// SRV of a top-level acceleration structure. The root address or table
    /// entry points to the header declared by `ACCELERATION_STRUCTURE_MSL`.
    AccelerationStructure,
    Structured {
        stride: u32,
    },
    ConstantBuffer {
        bytes: u32,
    },
    Sampler,
    /// DXIL component type. The descriptor selects storage width and conversion.
    TypedBuffer {
        component: u32,
    },
    /// Logical D3D dimension. Native shaders require a height-one Metal 2D
    /// view for mipmaps, filtering and offsets. Keep this distinct from a
    /// D3D Texture2D even if the physical extent is identical.
    Texture1d {
        component: u32,
    },
    /// A height-one Metal 2D array view. The second DXIL coordinate is a slice.
    Texture1dArray {
        component: u32,
    },
    /// Component type from DXIL metadata (signed, unsigned, float, normalized).
    Texture2d {
        component: u32,
    },
    Texture2dArray {
        component: u32,
    },
    Texture3d {
        component: u32,
    },
    TextureCube {
        component: u32,
    },
    TextureCubeArray {
        component: u32,
    },
}

impl ResourceKind {
    /// The declaration can use a scalar Metal depth view. The operation
    /// selects this contract and the renderer must still prove D32 storage.
    pub(crate) fn supports_depth(self) -> bool {
        matches!(
            self,
            Self::Texture1d { component: 9 }
                | Self::Texture1dArray { component: 9 }
                | Self::Texture2d { component: 9 }
                | Self::Texture2dArray { component: 9 }
        )
    }

    /// DXIL component type for ordinary color textures. The view must match
    /// both the dimension and numeric category. Signed = 4, unsigned = 5,
    /// float = 9, signed normalized = 13, unsigned normalized = 14.
    pub fn texture_component(self) -> Option<u32> {
        match self {
            Self::Texture1d { component }
            | Self::Texture1dArray { component }
            | Self::Texture2d { component }
            | Self::Texture2dArray { component }
            | Self::Texture3d { component }
            | Self::TextureCube { component }
            | Self::TextureCubeArray { component } => Some(component),
            _ => None,
        }
    }

    pub(super) fn dxil(self) -> u32 {
        match self {
            Self::Raw => 11,
            Self::AccelerationStructure => 16,
            Self::Structured { .. } => 12,
            Self::ConstantBuffer { .. } => 13,
            Self::Sampler => 14,
            Self::Texture1d { .. } => 1,
            Self::Texture2d { .. } => 2,
            Self::TypedBuffer { .. } => 10,
            Self::Texture3d { .. } => 4,
            Self::TextureCube { .. } => 5,
            Self::Texture1dArray { .. } => 6,
            Self::Texture2dArray { .. } => 7,
            Self::TextureCubeArray { .. } => 9,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Resource {
    pub class: Class,
    pub id: u32,
    pub space: u32,
    pub register: u32,
    /// Inclusive logical upper bound. Only the metadata count distinguishes
    /// an unbounded range from a finite range ending at UINT_MAX.
    pub upper: Option<u32>,
    pub kind: ResourceKind,
    pub comparison_sampler: bool,
    pub raster_ordered: bool,
    pub globally_coherent: bool,
    pub counter: bool,
    pub name: String,
}

/// Where a register is supplied. All root offsets are bytes at buffer 2.
/// Table indices count 24-byte entries, including for static samplers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    Root {
        offset: u32,
    },
    Constants {
        offset: u32,
        words: u32,
    },
    Table {
        offset: u32,
        index: u32,
    },
    StaticSampler {
        offset: u32,
        index: u32,
    },
    /// Absolute index in the currently bound resource (0) or sampler (1)
    /// heap, chosen by class. There is no root parameter for this binding.
    Heap {
        index: u32,
    },
}

/// LOD contract on this sampler. During verification accumulate the
/// strongest operation. Keep old operations distinct on cache import.
/// Explicit also covers fixed gathers and, on old plans only, gradients
/// with the separate zero_bias constraint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum SamplerLod {
    #[default]
    Unknown,
    Explicit,
    Implicit,
    InstructionBias,
    Gradient,
    ImplicitGradient,
    BiasedGradient,
    /// All operations support biased footprints and select isotropic LOD
    /// on logical lines and volumes. Only needed in stages using those
    /// shapes. Older footprint libraries did not distinguish them.
    DimensionAware,
}

impl SamplerLod {
    /// Positive evidence that all derivative lookups use the checked
    /// footprint implementation when bias or an instruction clamp needs it.
    pub fn has_footprint(self) -> bool {
        matches!(
            self,
            Self::Gradient | Self::ImplicitGradient | Self::BiasedGradient | Self::DimensionAware
        )
    }
}

/// Possible access through one selection. Multiple selections may overlap
/// or alias. Union their effects and validate all applicable contracts.
/// A texture requires a compatible, resident view at dispatch. A root address
/// carries no bounds; D3D requires the application to keep accesses in range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceAccess {
    pub class: Class,
    /// Direct heap accesses have no register identity. Both fields are then
    /// u32::MAX. Otherwise register and binding.index name the first candidate.
    pub space: u32,
    pub register: u32,
    pub kind: ResourceKind,
    pub binding: Binding,
    /// Size of the candidate interval. None has no proved finite extent.
    /// A constant selection is rebased to its one exact slot.
    pub count: Option<u32>,
    /// Dynamic index's DXIL SSA value number for diagnostics. This is local to
    /// the translated body and cannot be used to narrow the range at runtime.
    pub index_value: Option<u32>,
    /// Optional exact selector derived from one inline root constant.
    /// Keep the full interval unless that word is known for this command.
    pub root_index: Option<super::RootIndex>,
    /// Optional compute entry support for projecting this read onto disjoint
    /// single-level views. Without the private dispatch arguments the kernel
    /// and its caller must both use the ordinary full-view contract.
    pub mip_guard: Option<super::mip::Guard>,
    /// This fixed SRV is unreachable on the specified uniform branch.
    /// Ordinary and indirect arguments still require its full contract.
    pub inactive: Option<super::inactive::Guard>,
    /// Every raw load checks the GPU selector under the private argument ABI.
    pub guarded_raw: bool,
    /// Every use checks the GPU selector before reading a texture descriptor.
    /// Only work with the private arguments and a report can omit unsafe slots.
    pub guarded_texture: bool,
    /// Draws and dispatches have distinct argument and reporting contracts.
    /// Present only on guarded rows of the named graphics stage.
    pub indexed_draw: Option<crate::ShaderStage>,
    /// DXIL permits a lane-varying selection. A false bit is no proof of a
    /// constant slot, even for a single dispatch.
    pub nonuniform: bool,
    /// D3D descriptor range or root descriptor flags, with 1.0 defaults
    /// expanded. Direct heaps and legacy records assume volatility.
    pub flags: u32,
    pub read: bool,
    pub write: bool,
    /// Interlocked access to the data (buffer words or a Metal texture).
    /// Older counter records can conservatively require this path even
    /// when only the independent counter word was updated.
    pub atomic: bool,
    /// All such UAVs share Metal raster order group zero. Requires a supported
    /// fragment pipeline and the typed argument-buffer path, even on cache hits.
    pub raster_ordered: bool,
    /// Device-coherent UAV memory. This changes visibility independently
    /// of the synchronization scope of each source barrier.
    pub globally_coherent: bool,
    /// Requires a live structured UAV counter at every possible slot.
    /// Updates contribute to read/write even when the ticket is dead.
    /// The counter word always requires an atomic view, independently of
    /// whether the data itself uses interlocked operations.
    pub counter: bool,
    /// True if a texture is sampled (as opposed to integer texel reads).
    pub sampled: bool,
    /// True for texture loads and typed buffer loads. A size query alone
    /// does not require a read/write Metal texture.
    pub texel_load: bool,
    /// On a sampler require a comparison filter and its exact predicate.
    /// On an SRV require an identity-mapped Depth32Float view. The 24-byte
    /// slot cannot prove either property. Check the actual view and state.
    pub comparison: bool,
    /// Legacy explicit gradient libraries require a zero sampler LOD bias.
    /// Check the final sampler slot with `check_descriptor` before submission.
    pub zero_bias: bool,
    pub sampler_lod: SamplerLod,
    /// Some records the use or proven absence of an instruction MinLOD
    /// in a shader with native sampler limits and precise mip blending.
    /// None is a non-sampler or a legacy artifact without that proof.
    pub instruction_clamp: Option<bool>,
    /// Nonempty only when every sample applies this image's
    /// resource floor in the packed sampler path. These are sampler row
    /// numbers in the same complete stage plan. Admission must check all
    /// linked selections and supply a view-relative floor. Direct heap
    /// images must start at mip zero. Fixed tables can use a private copy.
    pub heap_lod_samplers: Box<[u32]>,
    /// Every linked sample clamps the requested LOD independently of the
    /// physical tap endpoints. Older links only admit integral minima.
    pub fractional_lod: bool,
    /// Legacy cubes test the entire sampler word for equality to one.
    /// Do not upgrade this proof when re-exporting an older library.
    pub cube_samplers: Option<Box<[u32]>>,
    /// Ordinary sample operands of a library with packed texel filtering.
    /// Each number names a sampler row in this stage before narrowing. An
    /// empty list proves that only gathers set the sampled bit. When the
    /// view floor also has a proof it must name precisely these samplers.
    pub packed_samplers: Option<Box<[u32]>>,
    /// Every linked ordinary sample in this library can filter signed
    /// half texels with authenticated view and sampler words. An older
    /// packed link alone only proves R11G11B10 handling.
    pub float16_filter: bool,
}

impl ResourceAccess {
    pub fn guarded_index(&self) -> bool {
        self.guarded_raw || self.guarded_texture
    }

    /// A direct heap has no table pointer at which to detect optional
    /// arguments. These compute entries require the private directory.
    pub fn guarded_heap(&self) -> bool {
        self.guarded_texture && matches!(self.binding, Binding::Heap { .. })
    }

    /// D3D11.3 §7.18.11 requires isotropic LOD on these dimensions even
    /// when the sampler is anisotropic. Metal sees a line as a 2D texture.
    pub fn samples_line_or_volume(&self) -> bool {
        self.sampled
            && matches!(
                self.kind,
                ResourceKind::Texture1d { .. }
                    | ResourceKind::Texture1dArray { .. }
                    | ResourceKind::Texture3d { .. }
            )
    }

    /// Is the containing Metal argument a statically laid out resource tree?
    /// The layout follows ordinary siblings too. The direct sampler heap is
    /// a separate argument. On submission the entire typed extent must fit,
    /// even when one inline word narrows the set of slots that need inspection.
    pub fn uses_ordered_argument(&self, stage: &[Self]) -> bool {
        let heap = matches!(self.binding, Binding::Heap { .. });
        !(heap && self.class == Class::Sampler)
            && stage
                .iter()
                .any(|r| r.raster_ordered && matches!(r.binding, Binding::Heap { .. }) == heap)
    }

    /// Metal access mode for UAV textures and hardware typed buffers. Two handles (including
    /// different registers) can address the same texture. Keep per-selection
    /// effects exact while requiring a read/write-capable view and fencing
    /// stores if any UAV texel read in this stage could observe them.
    pub fn needs_texture_read_write(&self, stage: &[Self]) -> bool {
        self.needs_texture_read_write_for(stage, false)
    }

    /// Like [`Self::needs_texture_read_write`], but under `compat` (matching
    /// MSC and [`super::memory::atomic::may_alias_for`]) distinct singleton
    /// non-coherent, non-ROV UAV registers are assumed disjoint instead of
    /// forcing a write-only UAV into `access::read_write`.
    pub fn needs_texture_read_write_for(&self, stage: &[Self], compat: bool) -> bool {
        if self.class != Class::Uav {
            return false;
        }
        // Every selection of an ordered texture uses the same read_write
        // field, even when one handle only reads and another only writes.
        if self.raster_ordered {
            return self.kind.texture_component().is_some();
        }
        // Metal texture fences operate on read_write textures. Keep this
        // access mode even if a particular coherent handle only writes.
        if self.globally_coherent && self.kind.texture_component().is_some() {
            return true;
        }
        let may_alias = |other: &Self| {
            if !compat {
                return true;
            }
            let singleton = |a: &Self| {
                a.count == Some(1)
                    && !a.guarded_index()
                    && !a.guarded_heap()
                    && !a.globally_coherent
                    && !a.raster_ordered
            };
            !(singleton(self)
                && singleton(other)
                && (self.space, self.register) != (other.space, other.register))
        };
        if matches!(self.kind, ResourceKind::TypedBuffer { .. }) {
            // An interlocked handle always uses device words. Every other
            // typed UAV could still select a hardware texture at submission.
            return !self.atomic
                && stage.iter().any(|other| {
                    other.class == Class::Uav
                        && !other.atomic
                        && matches!(other.kind, ResourceKind::TypedBuffer { .. })
                        && may_alias(other)
                        && (self.write && other.texel_load || self.texel_load && other.write)
                });
        }
        // An interlocked texture operation reads a texel even when there
        // is no separate TextureLoad. It also requires a live atomic view.
        self.kind.texture_component().is_some()
            && (self.atomic
                || stage.iter().any(|other| {
                    other.class == Class::Uav
                        && other.kind.texture_component().is_some()
                        && may_alias(other)
                        && (self.write && (other.texel_load || other.atomic)
                            || self.texel_load && other.write)
                }))
    }

    pub(super) fn declared(r: &Resource, binding: Binding, flags: u32, count: Option<u32>) -> Self {
        Self {
            class: r.class,
            space: r.space,
            register: r.register,
            kind: r.kind,
            binding,
            count,
            index_value: None,
            root_index: None,
            mip_guard: None,
            inactive: None,
            guarded_raw: false,
            guarded_texture: false,
            indexed_draw: None,
            nonuniform: false,
            flags,
            read: false,
            write: false,
            atomic: false,
            raster_ordered: r.raster_ordered,
            globally_coherent: r.globally_coherent,
            counter: r.counter,
            sampled: false,
            texel_load: false,
            comparison: r.comparison_sampler,
            zero_bias: false,
            instruction_clamp: (r.kind == ResourceKind::Sampler).then_some(false),
            heap_lod_samplers: Box::default(),
            fractional_lod: false,
            cube_samplers: None,
            packed_samplers: None,
            float16_filter: false,
            sampler_lod: if r.kind == ResourceKind::Sampler {
                SamplerLod::Explicit
            } else {
                SamplerLod::Unknown
            },
        }
    }

    /// Resolve candidate slots relative to the final table pointer (or heap
    /// base for direct access). The caller supplies the remaining physical
    /// extent, validates every possible view and keeps it resident. Reject
    /// unrestricted indices. A shorter heap cannot constrain shader arithmetic.
    pub fn descriptor_range(&self, slots: u32) -> Result<std::ops::Range<u32>> {
        let first = match self.binding {
            Binding::Table { index, .. }
            | Binding::StaticSampler { index, .. }
            | Binding::Heap { index } => index,
            _ => return Err(invalid("root argument has no descriptor slot")),
        };
        let count = self
            .count
            .ok_or_else(|| unsupported("unbounded descriptor selection has no proved extent"))?;
        if count == 0 {
            return Err(invalid("empty descriptor selection"));
        }
        // The exclusive end can be one past the final u32 register.
        let end = u64::from(first) + u64::from(count);
        if end > u64::from(slots) {
            return Err(unsupported(format!(
                "descriptor span {first}..{end} exceeds {slots} slots"
            )));
        }
        Ok(first..end as u32)
    }

    /// Check what the runtime slot actually encodes, including the resource
    /// LOD clamp and byte bounds. Call on the final, stable descriptor at
    /// submission, also for static sampler slots. The caller must separately
    /// establish matching view type, format/stride, sampler support, lifetime
    /// and residency. Authenticate the packed format, mapping and sampler
    /// words against live descriptions and every linked row in this stage.
    /// Extended limits require a current library and a checked image pair.
    /// For ordered fragments also check the execution device,
    /// typed argument extents and aliases across every reachable binding.
    /// Root addresses and inline constants have no slot.
    pub fn check_descriptor(&self, slot: &crate::runtime::DescriptorTableEntry) -> Result<()> {
        if self.counter {
            return Err(unsupported(
                "structured UAV counter requires a live atomic counter view",
            ));
        }
        if self.atomic
            && self.kind.texture_component().is_some()
            && *slot != crate::runtime::DescriptorTableEntry::NULL
        {
            return Err(unsupported(
                "atomic texture requires a live view, format and ShaderAtomic usage check",
            ));
        }
        if self.instruction_clamp == Some(true) && slot.metadata >> 32 == 0 {
            return Err(unsupported(
                "instruction MinLOD needs verified sampler limits",
            ));
        }
        self.check_slot(slot)
    }

    /// Shared MSC tables have no high word. The caller must authenticate
    /// the original description of the final slot and supply its limits.
    /// The clamped MSL path defaults to unrestricted isotropic linear mips.
    pub fn check_shared_sampler(
        &self,
        slot: &crate::runtime::DescriptorTableEntry,
        limits: Option<u32>,
    ) -> Result<()> {
        if self.kind != ResourceKind::Sampler
            || self.instruction_clamp != Some(true)
            || slot.metadata >> 32 != 0
            || self.counter
            || self.atomic
        {
            return Err(invalid("expected a shared sampler slot"));
        }
        if !super::sampler::full_linear(limits) || f32::from_bits(slot.metadata as u32) != 0. {
            return Err(unsupported(
                "instruction MinLOD needs verified full-range linear sampler limits",
            ));
        }
        self.check_slot(slot)
    }

    pub(super) fn check_slot(&self, slot: &crate::runtime::DescriptorTableEntry) -> Result<()> {
        use crate::runtime::DescriptorTableEntry;
        if !matches!(
            self.binding,
            Binding::Table { .. } | Binding::StaticSampler { .. } | Binding::Heap { .. }
        ) {
            return Err(invalid("root argument has no descriptor slot"));
        }
        let low = slot.metadata as u32;
        let high = slot.metadata >> 32;
        let ok = match self.kind {
            ResourceKind::TypedBuffer { component } => {
                if !matches!(self.binding, Binding::Table { .. } | Binding::Heap { .. })
                    || self.sampled
                    || self.comparison
                    || self.zero_bias
                    || (self.write && self.class != Class::Uav)
                    || (self.texel_load && !self.read)
                {
                    return Err(invalid("inconsistent typed buffer access"));
                }
                if self.atomic {
                    return super::typed_buffer::atomic::check(self, component, slot);
                }
                return super::typed_buffer::check_descriptor(self.class, component, slot);
            }
            // The D3D result VA is 256-byte aligned. Zero is a null TLAS
            // (defined miss). Only the runtime can establish live AS residency.
            ResourceKind::AccelerationStructure => {
                self.class == Class::Srv
                    && !self.write
                    && !self.atomic
                    && !self.sampled
                    && !self.texel_load
                    && !self.comparison
                    && !self.zero_bias
                    && slot.gpu_va % 256 == 0
                    && slot.texture_view_id == 0
                    && slot.metadata == 0
            }
            // ResourceMinLODClamp is relative to the resource, but this slot
            // carries no MostDetailedMip. Never silently clamp view-relative LOD.
            kind if kind.texture_component().is_some() => {
                if slot == &DescriptorTableEntry::NULL {
                    return Ok(());
                }
                if f32::from_bits(low) != 0.0 {
                    return Err(unsupported("nonzero texture ResourceMinLODClamp"));
                }
                slot.gpu_va == 0
                    && slot.texture_view_id != 0
                    && (high == 0 || super::packed_filter::valid_image(self, high))
            }
            ResourceKind::Sampler => {
                if self.zero_bias && f32::from_bits(low) != 0.0 {
                    return Err(unsupported("nonzero sampler bias with explicit gradients"));
                }
                if self.sampler_lod.has_footprint() && high == 0 && f32::from_bits(low) != 0.0 {
                    return Err(unsupported(
                        "MipLODBias requires representable native sampler limits",
                    ));
                }
                slot.gpu_va != 0
                    && super::sampler::valid_slot(
                        slot.texture_view_id,
                        high as u32,
                        self.comparison,
                    )
                    && f32::from_bits(low).is_finite()
            }
            kind => {
                let unit = match kind {
                    ResourceKind::Structured { stride } => stride,
                    ResourceKind::Raw | ResourceKind::ConstantBuffer { .. } => 4,
                    _ => return Err(unsupported(format!("unchecked descriptor kind {kind:?}"))),
                };
                if slot == &DescriptorTableEntry::NULL {
                    return Ok(());
                }
                slot.gpu_va != 0
                    && slot.gpu_va.is_multiple_of(4)
                    && slot.texture_view_id == 0
                    && high == 0
                    && unit != 0
                    && low.is_multiple_of(unit)
            }
        };
        if ok {
            Ok(())
        } else {
            Err(unsupported(format!(
                "descriptor encoding for {:?}",
                self.kind
            )))
        }
    }
}

pub(super) struct Plan {
    /// Executed SSA sites for the inactive proofs. Local to final emission.
    pub inactive_tests: Vec<(super::inactive::Site, super::inactive::Guard)>,
    /// Allow single-entry groups in the checked compute schedule.
    pub group_guards: bool,
    /// Place mutually exclusive single-entry regions inside the original edge.
    pub branch_regions: bool,
    pub nested_branches: bool,
    pub direct_loop_exits: bool,
    pub carried_exits: bool,
    pub rotated_exits: Option<super::optimize::Rotation>,
    /// Structured iterations before a subsequent fragment derivative.
    pub quad_read_loops: super::emit::QuadReadLoops,
    /// Fixed offsets within a single checked structured SRV element.
    pub record_reads: super::emit::RecordReads,
    /// Whole blocks scheduled after the last fragment collective.
    pub fragment_tail: super::emit::FragmentTail,
    /// Result to the packed plane helper kind (line or single location).
    pub shared_filters: BTreeMap<super::ir::Id, bool>,
    /// Explicit 2D levels with a common filter and a per-site LOD operand.
    pub shared_levels: std::collections::BTreeSet<super::ir::Id>,
    /// Combine the first fetch for point, boundary and blended mips.
    pub primary_mip: bool,
    /// Direct integral endpoints in the ordinary shared SampleLevel path.
    pub level_endpoints: bool,
    /// Explicit 2D gradients whose full filter body is shared.
    pub shared_gradients: std::collections::BTreeSet<super::ir::Id>,
    /// Specialize one and two samples on the ordinary shared gradient path.
    pub short_gradient_lines: bool,
    pub packed_taps: bool,
    /// Result to whether the 2D explicit-zero helper must apply a view floor.
    pub shared_zero_lod: BTreeMap<super::ir::Id, bool>,
    pub inline_zero_view: bool,
    pub view_runs: super::emit::ViewRuns,
    pub gather_switch: bool,
    pub half_narrow: bool,
    pub packed_zero_lod: bool,
    pub paired_zero: super::emit::PairedZero,
    /// Explicit +0 samples allowed to use the device's interpolation precision.
    pub hardware_zero_lod: std::collections::BTreeSet<super::ir::Id>,
    pub array_levels: super::emit::ArrayLevels,
    pub level_calls: super::texture::LevelCalls,
    pub sample_components: BTreeMap<super::ir::Id, super::texture::GradientColor>,
    /// Use paired 32-bit words on an authenticated unsigned view.
    pub rgb_words: bool,
    pub rgb_split: bool,
    pub rgb_fold: bool,
    pub uniform_cube: bool,
    pub cached_cube: bool,
    pub cube_centers: bool,
    /// Use a bounded binary32 plane or a single-word corner numerator.
    pub cube_weights: bool,
    pub cube_terms: bool,
    /// Snap and fetch once for both the narrow RGB and wide cube filters.
    pub shared_cube_taps: bool,
    /// Read complete, interior horizontal pairs with Metal 4.1.
    pub cube_row_reads: bool,
    /// Rechecked fixed cube identity and independent terminal region.
    pub unit_cube: super::emit::UnitCube,
    /// Fixed compute SampleLevel sites eligible for a live metadata check.
    pub live_samplers: std::collections::BTreeSet<super::ir::Id>,
    /// Explicit packed levels with no instruction minimum or resource floor.
    pub ordered_levels: std::collections::BTreeSet<super::ir::Id>,
    /// Cube sites using the active view's width at level zero.
    pub cube_width: std::collections::BTreeSet<super::ir::Id>,
    /// Use two unsigned words for signed planar and cube sums.
    pub plane_words: bool,
    /// Round packed spatial coordinates with one fused operation on bounded axes.
    pub fixed_axis: bool,
    pub zero_offset_axis: bool,
    /// Some means hardware saturation was requested. Even an empty
    /// allowlist must keep the independent coordinate proofs disabled.
    pub native_saturates: Option<std::collections::BTreeSet<super::ir::Id>>,
    pub ordered_saturate: bool,
    pub numeric_saturate: bool,
    pub bounded_saturates: std::collections::BTreeSet<super::ir::Id>,
    // Positive-only square root arguments with a positive-zero fallback.
    pub positive_roots: std::collections::BTreeSet<super::ir::Id>,
    // Literal bounds, closed mip calculations or verified insensitive uses.
    pub numeric_extrema: std::collections::BTreeSet<super::ir::Id>,
    pub complement_comparisons: bool,
    pub half_widen: super::math::HalfWiden,
    pub half_pairs: super::emit::HalfPairs,
    pub quiet_pairs: bool,
    pub observed_halves: super::optimize::ObservedHalves,
    pub predicated_scalars: Option<super::math::Predicated>,
    pub fuse_mad: bool,
    pub fuse_dots: bool,
    /// Specialize the unsigned volume accumulator when its eight taps fit.
    pub volume_weights: bool,
    /// Fuse two exact volume planes and round once across depth.
    pub volume_fma: bool,
    pub volume_terms: bool,
    pub volume_planes: bool,
    pub unscaled_planes: bool,
    pub projected_planes: bool,
    /// Only for zero-offset 3D SampleLevel with a live packed-format check.
    pub volume_interior: bool,
    pub volume_offsets: bool,
    /// Share the 2D footprint and use exact intermediate rows when possible.
    pub plane_fma: bool,
    /// Pixel texture accesses covered by a prior selection on every incoming path.
    pub reused_texture_slots: std::collections::BTreeSet<super::ir::Id>,
    pub texture_loads: super::texture::LoadGroups,
    pub texture_updates: super::texture::Updates,
    pub sample_guards: super::texture::SampleGuards,
    pub memory: super::memory::Layout,
    pub ordered: super::raster_order::Layout,
    pub access: Vec<ResourceAccess>,
    /// SSA handle to access record. Different selections of a declaration
    /// may have distinct records. Direct heaps have no declaration.
    pub handles: BTreeMap<usize, usize>,
    pub selections: arrays::Selections,
    /// Ordinary buffer lanes to issue. Root SRVs and UAVs have no bound,
    /// so a legacy load must never invent reads of unused adjacent words.
    pub load_lanes: BTreeMap<usize, u32>,
    /// Fixed field layouts for checked word indexing of compute SRV tables.
    pub structured_words: BTreeMap<super::ir::Id, super::emit::StructuredWords>,
    /// Only the compute emitter uses this proof. Binding and hazard facts stay intact.
    pub terminal_texture_writes: std::collections::BTreeSet<super::ir::Location>,
    /// Each invocation owns exactly one complete mesh vertex.
    pub direct_mesh_export: bool,
    /// A single explicit level-zero result eligible for a live descriptor check.
    pub direct_zero_lod: Option<super::ir::Id>,
    pub fusions: BTreeMap<super::ir::Id, super::fused::Action>,
    pub reciprocals: std::collections::BTreeSet<super::ir::Id>,
    pub unit_ratios: std::collections::BTreeSet<super::ir::Id>,
    pub quantized_divisions: std::collections::BTreeSet<super::ir::Id>,
    pub extrema: super::extrema::Extrema,
    pub coordinate_casts: BTreeMap<super::ir::Id, super::optimize::CoordinateCast>,
    pub coordinate_clamps: BTreeMap<super::ir::Id, usize>,
    pub coordinate_fractions: std::collections::BTreeSet<super::ir::Id>,
    /// Direct comparison of a finite fractional part with the exact float one.
    pub fraction_tests: BTreeMap<super::ir::Id, (super::ir::Id, bool)>,
    pub constant_cbv: std::collections::BTreeSet<super::ir::Id>,
    pub entry_words: super::emit::EntryWords,
    pub constant_rows: super::emit::ConstantRows,
    pub checked_cbv: super::emit::CheckedCbv,
    pub guarded_floors: super::optimize::GuardedFloors,
    pub loop_values: super::optimize::LoopValues,
    pub output_vectors: super::graphics::OutputVectors,
    pub constant_srvs: super::emit::ConstantSrvs,
    pub shared_texture_base: bool,
    pub predicated_pages: bool,
    pub conditional_page_address: bool,
    pub directory_loads: bool,
    pub directory_owner: bool,
    pub fragment_visibility: bool,
    pub prepared_gradients: bool,
    pub prepared_squares: bool,
    pub prepared_endpoints: bool,
    pub prepared_spans: bool,
    pub prepared_inert: bool,
    pub prepared_planes: bool,
    pub prepared_color: super::texture::GradientColor,
    pub prepared_sizes: bool,
    pub prepared_single_lines: std::collections::BTreeSet<super::ir::Id>,
    pub prepared_regions: std::collections::BTreeSet<super::ir::Id>,
    /// Only populated while emitting the alternate fragment of a checked draw.
    pub prepared_reads: std::collections::BTreeSet<super::ir::Id>,
    pub page_runs: super::indexed::draw::PageRuns,
    pub gather_runs: super::emit::GatherRuns,
    pub gather_snap: bool,
    pub level_runs: super::indexed::draw::LevelRuns,
    pub mip_extents: BTreeMap<super::ir::Id, super::ir::Id>,
    pub capped_mips: std::collections::BTreeSet<super::ir::Id>,
    pub mip_bases: std::collections::BTreeSet<super::ir::Id>,
    pub compat: bool,
    pub compat_fast: bool,
    pub fast_math: bool,
    pub native_min_float: bool,
    pub rtz_half_pack: bool,
    pub function_constants: bool,
    pub no_fragment_faults: bool,
    pub tg_coalesce: super::TgCoalesce,
    locations: BTreeMap<u32, ResourceLocation>,
}

impl Plan {
    pub fn indexed_draw(&self) -> Option<crate::ShaderStage> {
        self.access.iter().find_map(|a| a.indexed_draw)
    }

    pub fn locations(&self) -> Vec<ResourceLocation> {
        self.locations.values().cloned().collect()
    }

    pub fn new(
        resources: &[Resource],
        rs: Option<&RootSignature>,
        visibility: u32,
    ) -> Result<Self> {
        let mut plan = Self {
            inactive_tests: Vec::new(),
            group_guards: false,
            branch_regions: false,
            nested_branches: false,
            direct_loop_exits: false,
            carried_exits: false,
            rotated_exits: None,
            quad_read_loops: Default::default(),
            record_reads: Default::default(),
            fragment_tail: Default::default(),
            shared_filters: Default::default(),
            shared_levels: Default::default(),
            primary_mip: false,
            level_endpoints: false,
            shared_gradients: Default::default(),
            short_gradient_lines: false,
            packed_taps: false,
            shared_zero_lod: Default::default(),
            packed_zero_lod: false,
            inline_zero_view: false,
            view_runs: Default::default(),
            gather_switch: false,
            half_narrow: false,
            paired_zero: Default::default(),
            hardware_zero_lod: Default::default(),
            array_levels: Default::default(),
            level_calls: Default::default(),
            sample_components: Default::default(),
            rgb_words: false,
            rgb_split: false,
            rgb_fold: false,
            uniform_cube: false,
            cached_cube: false,
            cube_centers: false,
            cube_weights: false,
            cube_terms: false,
            shared_cube_taps: false,
            cube_row_reads: false,
            unit_cube: Default::default(),
            live_samplers: Default::default(),
            ordered_levels: Default::default(),
            cube_width: Default::default(),
            plane_words: false,
            fixed_axis: false,
            zero_offset_axis: false,
            native_saturates: None,
            ordered_saturate: false,
            numeric_saturate: false,
            bounded_saturates: Default::default(),
            numeric_extrema: Default::default(),
            positive_roots: Default::default(),
            complement_comparisons: false,
            half_widen: super::math::HalfWiden::Integer,
            half_pairs: Default::default(),
            quiet_pairs: false,
            observed_halves: Default::default(),
            predicated_scalars: None,
            fuse_mad: false,
            fuse_dots: false,
            volume_weights: false,
            volume_fma: false,
            volume_terms: false,
            volume_planes: false,
            unscaled_planes: false,
            projected_planes: false,
            volume_interior: false,
            volume_offsets: false,
            plane_fma: false,
            reused_texture_slots: Default::default(),
            texture_loads: Default::default(),
            texture_updates: Default::default(),
            sample_guards: Default::default(),
            memory: Default::default(),
            ordered: Default::default(),
            access: vec![],
            handles: BTreeMap::new(),
            selections: arrays::Selections::new(rs),
            structured_words: BTreeMap::new(),
            load_lanes: BTreeMap::new(),
            terminal_texture_writes: Default::default(),
            direct_mesh_export: false,
            direct_zero_lod: None,
            fusions: BTreeMap::new(),
            reciprocals: Default::default(),
            unit_ratios: Default::default(),
            quantized_divisions: Default::default(),
            extrema: Default::default(),
            coordinate_casts: Default::default(),
            coordinate_clamps: Default::default(),
            coordinate_fractions: Default::default(),
            fraction_tests: Default::default(),
            constant_cbv: Default::default(),
            entry_words: Default::default(),
            constant_rows: Default::default(),
            checked_cbv: Default::default(),
            guarded_floors: Default::default(),
            loop_values: Default::default(),
            output_vectors: Default::default(),
            constant_srvs: Default::default(),
            shared_texture_base: false,
            predicated_pages: false,
            conditional_page_address: false,
            directory_loads: false,
            directory_owner: false,
            fragment_visibility: false,
            prepared_gradients: false,
            prepared_squares: false,
            prepared_endpoints: false,
            prepared_spans: false,
            prepared_inert: false,
            prepared_planes: false,
            prepared_color: Default::default(),
            prepared_sizes: false,
            prepared_single_lines: Default::default(),
            prepared_regions: Default::default(),
            prepared_reads: Default::default(),
            page_runs: Default::default(),
            gather_runs: Default::default(),
            gather_snap: false,
            level_runs: Default::default(),
            mip_extents: Default::default(),
            capped_mips: Default::default(),
            mip_bases: Default::default(),
            compat: false,
            compat_fast: false,
            fast_math: false,
            native_min_float: false,
            rtz_half_pack: false,
            function_constants: false,
            no_fragment_faults: false,
            tg_coalesce: super::TgCoalesce::None,
            locations: BTreeMap::new(),
        };
        if let Some(rs) = rs {
            for p in &rs.desc().parameters {
                if let RootParameterKind::DescriptorTable(ranges) = &p.kind {
                    arrays::check_table(ranges)?;
                }
            }
        }
        for r in resources {
            let rs = rs.ok_or_else(|| {
                unsupported(
                    "resources require an explicit root signature (linear layout unavailable)",
                )
            })?;
            let (binding, flags, count) = resolve(r, rs, visibility)?;
            let (offset, size_bytes, resource_type) = match binding {
                Binding::Constants { offset, words } => {
                    (offset, u64::from(words) * 4, ResourceType::Constant)
                }
                Binding::Root { offset } => (
                    offset,
                    8,
                    match r.class {
                        Class::Cbv => ResourceType::Cbv,
                        Class::Srv => ResourceType::Srv,
                        Class::Uav => ResourceType::Uav,
                        Class::Sampler => return Err(invalid("root sampler")),
                    },
                ),
                Binding::Table { offset, .. } | Binding::StaticSampler { offset, .. } => {
                    (offset, 8, ResourceType::Table)
                }
                Binding::Heap { .. } => return Err(invalid("direct heap in root layout")),
            };
            let table = resource_type == ResourceType::Table;
            plan.locations
                .entry(offset)
                .or_insert_with(|| ResourceLocation {
                    resource_type,
                    space: if table { u32::MAX } else { r.space },
                    slot: if table { u32::MAX } else { r.register },
                    top_level_offset: offset,
                    size_bytes,
                    name: if table { String::new() } else { r.name.clone() },
                });
            plan.access
                .push(ResourceAccess::declared(r, binding, flags, count));
        }
        Ok(plan)
    }
}

fn resolve(
    r: &Resource,
    rs: &RootSignature,
    visibility: u32,
) -> Result<(Binding, u32, Option<u32>)> {
    if rs.desc().flags & crate::root_signature::flags::LOCAL_ROOT_SIGNATURE != 0 {
        return Err(invalid("local signature as global root"));
    }
    let found = candidates(r, rs, visibility)?;
    match found[..] {
        [b] => Ok(b),
        _ => Err(invalid(format!(
            "{} visible bindings for {:?} register {} space {}",
            found.len(),
            r.class,
            r.register,
            r.space
        ))),
    }
}

/// Ray exports resolve against both the global root and the record's local root.
pub(super) fn candidates(
    r: &Resource,
    rs: &RootSignature,
    visibility: u32,
) -> Result<Vec<(Binding, u32, Option<u32>)>> {
    // D3D12 reserves bits 6 and 7 for stream output and local signatures.
    // Compute sees only ALL (0), which has no deny bit.
    let deny = match visibility {
        0 => 0,
        1..=5 => 1 << visibility,
        6 | 7 => 1 << (visibility + 2),
        _ => return Err(invalid(format!("unknown stage visibility {visibility}"))),
    };
    if rs.desc().flags & deny != 0 {
        return Err(invalid(format!(
            "root denies stage visibility {visibility}"
        )));
    }
    let visible = |v| v == 0 || v == visibility;
    let contains = |reg| (r.register..=r.upper.unwrap_or(u32::MAX)).contains(&reg);
    let singleton = || {
        if r.upper == Some(r.register) {
            Ok(())
        } else {
            Err(unsupported(
                "descriptor array requires a table range, not root arguments or static samplers",
            ))
        }
    };
    let mut found = Vec::new();
    let v10 = rs.desc().version == RootSignatureVersion::V1_0;
    for (p, desc) in rs.layout().parameters.iter().zip(&rs.desc().parameters) {
        if !visible(p.visibility) {
            continue;
        }
        let offset = p.offset;
        match &p.kind {
            Param::Constants {
                shader_register,
                register_space,
                num_32bit_values,
            } if r.class == Class::Cbv
                && contains(*shader_register)
                && *register_space == r.space =>
            {
                singleton()?;
                found.push((
                    Binding::Constants {
                        offset,
                        words: *num_32bit_values,
                    },
                    0,
                    Some(1),
                ));
            }
            Param::Descriptor {
                kind,
                shader_register,
                register_space,
            } if contains(*shader_register) && *register_space == r.space => {
                let class = match kind {
                    RootDescriptorKind::Cbv => Class::Cbv,
                    RootDescriptorKind::Srv => Class::Srv,
                    RootDescriptorKind::Uav => Class::Uav,
                };
                if class == r.class {
                    singleton()?;
                    if r.counter {
                        return Err(invalid("a UAV counter cannot use a root address"));
                    }
                    if r.kind.texture_component().is_some() {
                        return Err(invalid("texture requires a table"));
                    }
                    if matches!(r.kind, ResourceKind::TypedBuffer { .. }) {
                        return Err(invalid("typed buffer requires a descriptor table"));
                    }
                    let RootParameterKind::Descriptor(_, d) = &desc.kind else {
                        return Err(invalid("root descriptor layout mismatch"));
                    };
                    let flags = if v10 {
                        flags::ROOT_DESCRIPTOR_V1_0_DEFAULT
                    } else {
                        arrays::descriptor_flags(d.flags, None)?
                    };
                    found.push((Binding::Root { offset }, flags, Some(1)));
                }
            }
            Param::DescriptorTable { ranges, .. } => {
                let RootParameterKind::DescriptorTable(declared) = &desc.kind else {
                    return Err(invalid("descriptor table layout mismatch"));
                };
                for (range, d) in ranges.iter().zip(declared) {
                    let Some((index, count)) = arrays::table_span(r, range)? else {
                        continue;
                    };
                    let flags = if !v10 {
                        arrays::descriptor_flags(d.flags, Some(r.class))?
                    } else if r.class == Class::Sampler {
                        flags::RANGE_V1_0_DEFAULT_SAMPLER
                    } else {
                        flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV
                    };
                    found.push((Binding::Table { offset, index }, flags, count));
                }
            }
            _ => {}
        }
    }
    if r.class == Class::Sampler {
        for (i, s) in rs.desc().static_samplers.iter().enumerate() {
            if visible(s.visibility) && s.register_space == r.space && contains(s.shader_register) {
                singleton()?;
                if s.flags != 0 {
                    return Err(unsupported(format!("static sampler flags {:#x}", s.flags)));
                }
                let table = rs
                    .layout()
                    .static_samplers
                    .ok_or_else(|| invalid("missing static sampler table"))?;
                found.push((
                    Binding::StaticSampler {
                        offset: table.offset,
                        index: i as u32,
                    },
                    0,
                    Some(1),
                ));
            }
        }
    }
    Ok(found)
}
