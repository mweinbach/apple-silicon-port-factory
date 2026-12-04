//! Host half of the submission ABI in dispatch.metal. The renderer checks and
//! pins global bindings and entire shader table extents before setting ready.
//! Only local arguments need a GPU lookup because records can be GPU-written.
use crate::DescriptorRangeType as Class;

/// The last pointer in DispatchRaysArgument addresses this shared structure.
/// Read faults only after completion. Each dispatch starts with zeroed fields.
#[derive(Default)]
#[repr(C)]
pub struct Admission {
    pub faults: u32,
    pub ready: u32,
    /// Two adjacent, lexicographically sorted arrays of [u64; 3]. The first
    /// contains [base, length, 0] for each live, pinned buffer. The second
    /// contains [address, length, view_tag] for unambiguous raw/structured views.
    pub permits: u64,
    pub buffers: u32,
    pub views: u32,
    /// Number of 24-byte slots from the bound resource heap base.
    pub heap_slots: u64,
}

const _: () = assert!(size_of::<Admission>() == 32);

/// Distinguish SRV/UAV and the stride that the common slot ABI cannot encode.
/// Use zero stride for raw views. Constant buffers carry their bounds directly.
pub fn view_tag(class: Class, stride: u32) -> u64 {
    (u64::from(stride) << 1) | u64::from(class == Class::Uav)
}
