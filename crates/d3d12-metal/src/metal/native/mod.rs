//! Native descriptor admission for D3D command lists.
//!
//! Recording fixes root bytes, register layout and heap addresses. Submission
//! resolves volatile slots again, validates each possible view and retains the
//! actual backing objects through the queue timeline. See
//! `docs/design/NATIVE_DESCRIPTOR_ADMISSION.md`.
mod aliases;
mod ordered;
mod packed;
mod record;
mod registry;
mod submission;
mod validate;
mod views;

#[cfg(target_os = "macos")]
pub(super) use views::sampler_fact;

pub(super) use record::record;
pub use registry::{resource_heap, sampler_heap};
pub(super) use registry::{bound_heaps, BoundHeap};
pub(super) use registry::{enabled, note_counter, register_heap, unregister_heap, Generation, Registration};
pub(super) use submission::{admit, admit_observed, attach, begin};
pub(super) use views::{note_buffer, note_sampler, note_texture};

/// Direct compute has no input assembler, attachments or indirect argument
/// buffers outside its shader bindings. Only that path can prove that two
/// overlapping texture placements are never used by the same operation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupKind {
    Graphics,
    DirectCompute,
    OtherCompute,
}

pub(super) struct Group {
    pub(super) end: usize,
    pub(super) kind: GroupKind,
}

/// Allocated only once a list records native work.
#[derive(Default)]
pub(super) struct Plan {
    pub(super) rays: Vec<crate::rt::native::DispatchCheck>,
    pub(super) checks: Vec<record::Check>,
    pub(super) groups: Vec<Group>,
    pub(super) indirect: Vec<(&'static str, u64, u64)>,
}
