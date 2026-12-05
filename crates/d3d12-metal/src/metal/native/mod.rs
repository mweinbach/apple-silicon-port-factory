//! Native descriptor admission for D3D command lists.
//!
//! Recording fixes root bytes, register layout and heap addresses. Submission
//! resolves volatile slots again, validates each possible view and retains the
//! actual backing objects through the queue timeline. See
//! `docs/design/NATIVE_DESCRIPTOR_ADMISSION.md`.
mod aliases;
mod inputs;
mod ordered;
mod read_write;
mod record;
mod registry;
mod submission;
mod validate;
mod views;

pub use registry::AliasingBarrier;
pub(super) use registry::RecordedResource;

#[cfg(target_os = "macos")]
pub(super) use views::sampler_fact;

pub(super) use inputs::Input;
pub(super) use record::record;
pub use registry::{resource_heap, sampler_heap};
pub(super) use registry::{bound_heaps, BoundHeap};
pub(super) use registry::{enabled, note_counter, register_heap, unregister_heap, Generation, Registration};
pub(super) use submission::{admit, admit_observed, attach, begin};
pub(super) use views::{note_buffer, note_sampler, note_texture};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupKind {
    Graphics { indexed: bool },
    Compute,
    // Shader tables and acceleration structures can reach other resources.
    OtherCompute,
}

#[derive(Clone, Copy)]
pub(super) struct Group {
    pub(super) end: usize,
    pub(super) input_end: usize,
    pub(super) kind: GroupKind,
}

pub(super) enum Step {
    Group(Group),
    Access(RecordedResource),
    Alias(AliasingBarrier),
}

/// Allocated only once a list records native work or placement dependencies.
#[derive(Default)]
pub(super) struct Plan {
    pub(super) rays: Vec<crate::rt::native::DispatchCheck>,
    pub(super) checks: Vec<record::Check>,
    pub(super) steps: Vec<Step>,
    pub(super) error: Option<String>,
    // Flat storage for non-descriptor operands. The same allocation can
    // legitimately appear on opposite sides of a barrier in different groups.
    pub(super) inputs: Vec<Input>,
}
