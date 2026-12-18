//! Native descriptor admission for D3D command lists.
//!
//! Recording fixes root bytes, register layout and heap addresses. Submission
//! resolves volatile slots again, validates each possible view and retains the
//! actual backing objects through the queue timeline. See
//! `docs/design/NATIVE_DESCRIPTOR_ADMISSION.md`.
mod aliases;
pub(super) mod array_uav;
pub(super) mod axis;
pub(super) mod cube;
mod packed_filter;
mod empty;
mod guarded;
pub(super) mod handoff;
mod inactive;
mod indexed;
mod inputs;
mod line;
mod mip;
mod ordered;
pub(crate) mod policy;
mod r32;
mod read_write;
mod record;
mod registry;
pub(super) mod slice;
pub(crate) mod spec;
mod storage;
mod submission;
mod tables;
mod tiles;
mod typed_buffer;
mod validate;
mod view_lod;
mod views;

pub(super) use registry::{compat_relaxed_placements, native_sampler_layout, BufferAddress, ColorClear, FragmentPipeline, RecordedResource};

/// True when `Profile::Compat` runs with non-strict admission so `Close` and
/// `ExecuteCommandLists` may replay asynchronously on the command-stream thread
/// (matching the MSC path) while deferring `retire_native_access` in FIFO order.
#[inline]
pub fn compat_async_replay() -> bool {
    compat_relaxed_placements()
}
pub(super) use registry::draw_copy;
pub(super) use registry::render_load;
#[cfg(target_os = "macos")]
pub(super) use validate::check_component;

pub use registry::{AliasingBarrier, IndirectBuffer};

#[cfg(target_os = "macos")]
pub(super) use views::{sampler_fact, valid_mapping};

pub(super) use inputs::Input;
pub(super) use indexed::draw::record as record_draw;
pub use policy::{AdmissionMode, NativeHardwareCaps};
pub(super) use r32::render_image as r32_render_image;
pub(super) use record::record_with;
pub(crate) use spec::{live_flags, shader_has_native_spec, PF_SPEC_ALL_MASK};
pub(super) use view_lod::SamplePair;
pub(super) use registry::{bound_heaps, BoundHeap};
pub(super) use registry::{
    enabled, note_counter, register_heap, unregister_heap, Generation, Registration,
};
pub use registry::{resource_heap, sampler_heap};
#[cfg(target_os = "macos")]
pub(super) use submission::admit;
pub(super) use submission::{admit_observed, attach, begin, split_feedback, trace_completion, write_feedback, WriteFeedback};
pub(super) use registry::{ClearWrite, ConfirmedWrites};
pub(super) use views::{note_buffer, note_sampler, note_texture};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupKind {
    Graphics { indexed: bool, view_lod: Option<SamplePair> },
    Compute,
    IndirectCompute,
    // Shader tables and acceleration structures can reach other resources.
    OtherCompute,
}

pub(super) struct Group {
    pub(super) direct: bool,
    pub(super) fragment_reader: bool,
    pub(super) handoff: Option<std::sync::Arc<handoff::Arguments>>,
    pub(super) plain_indirect: bool,
    pub(super) tiles: Option<std::sync::Arc<tiles::Arguments>>,
    pub(super) empty: Option<std::sync::Arc<empty::Arguments>>,
    pub(super) end: usize,
    pub(super) input_end: usize,
    pub(super) kind: GroupKind,
    pub(super) tables: Option<tables::Arguments>,
    pub(super) line_heap: Option<std::sync::Arc<line::Heap>>,
    pub(super) projection: Option<std::sync::Arc<mip::Arguments>>,
    pub(super) inactive: Option<std::sync::Arc<inactive::Arguments>>,
    pub(super) indexed: Option<std::sync::Arc<indexed::Arguments>>,
    pub(super) draw: Option<std::sync::Arc<indexed::draw::Arguments>>,
    /// Set only on the one-time first-dispatch probe of a `Profile::Compat`
    /// compute pipeline when `AdmissionMode::Auto` checks for view projections.
    pub(super) admission_probe: Option<std::sync::Arc<std::sync::atomic::AtomicU8>>,
}

pub(super) enum Step {
    Group(Group),
    ColorClear(ColorClear),
    Access(RecordedResource),
    Alias(AliasingBarrier),
    DepthHandoff(Box<registry::DepthHandoff>),
}

/// Allocated only once a list records native work or placement dependencies.
#[derive(Default)]
pub(super) struct Plan {
    pub(super) copy_images: Vec<std::sync::Arc<draw_copy::Image>>,
    visibility_depth: Option<std::sync::Arc<indexed::draw::visibility::Image>>,
    // Only successfully encoded whole clears may enter this list. These
    // observations never replace ordered Step::Access validation.
    pub(super) encoded_clears: Vec<ClearWrite>,
    render_draws: Vec<render_load::Draw>,
    load_point: Option<std::sync::Arc<render_load::Point>>,
    // Feedback for the original command buffer covers only the prefix
    // when a classic temporal pass splits a logical recording.
    pub(super) temporal_passes: usize,
    pub(super) has_direct: bool,
    pub(super) has_plain_indirect: bool,
    pub(super) has_indirect_image_reader: bool,
    pub(super) checks_indirect_images: bool,
    // A possible color reader must follow the last opaque scaler pass,
    // including any split into a new Metal command buffer.
    pub(super) color_start: usize,
    // Only a whole clear may look back through an explicitly ordered
    // classic temporal split for a possible plain indirect reader.
    pub(super) indirect_clear_start: usize,
    // First issued fragment candidate since the last alias or opaque cut.
    // Only an ordered classic split can carry this across command buffers.
    pub(super) fragment_clear_start: Option<usize>,
    pub(super) roots: tables::Roots,
    line_cache: Option<line::Layout>,
    pub(super) rays: Vec<crate::rt::native::DispatchCheck>,
    pub(super) checks: Vec<record::Check>,
    pub(super) steps: Vec<Step>,
    pub(super) error: Option<String>,
    // Flat storage for non-descriptor operands. The same allocation can
    // legitimately appear on opposite sides of a barrier in different groups.
    pub(super) inputs: Vec<Input>,
    depth_order: Option<Box<registry::DepthOrder>>,
    depth: registry::DepthPlan,
}

impl Plan {
    pub(in crate::metal) fn set_admission_probe(
        &mut self,
        probe: std::sync::Arc<std::sync::atomic::AtomicU8>,
    ) {
        if let Some(Step::Group(group)) = self.steps.last_mut() {
            group.admission_probe = Some(probe);
        }
    }
}
