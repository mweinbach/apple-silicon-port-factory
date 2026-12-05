//! Win64 and LP64 Vulkan layouts. Only Stage, Compute and Graphics are copied
//! back into host pipeline arrays. The other structs may be read-only prefixes.

use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Header {
    pub ty: u32,
    pub next: *const Header,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Stage {
    pub header: Header,
    pub flags: u32,
    pub stage: u32,
    pub module: u64,
    pub name: *const c_char,
    pub specialization: *const Specialization,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Specialization {
    pub count: u32,
    pub entries: *const SpecEntry,
    pub size: usize,
    pub data: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct SpecEntry {
    pub id: u32,
    pub offset: u32,
    pub size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Compute {
    pub header: Header,
    pub flags: u32,
    pub stage: Stage,
    pub layout: u64,
    pub base: u64,
    pub base_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Graphics {
    pub header: Header,
    pub flags: u32,
    pub count: u32,
    pub stages: *const Stage,
    pub vertex_input: *const c_void,
    pub input_assembly: *const c_void,
    pub tessellation: *const c_void,
    pub viewport: *const c_void,
    pub raster: *const Raster,
    pub samples: *const Samples,
    pub depth: *const c_void,
    pub blend: *const c_void,
    pub dynamic: *const Dynamic,
    pub layout: u64,
    pub render_pass: u64,
    pub subpass: u32,
    pub base: u64,
    pub base_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Raster {
    pub header: Header,
    pub flags: u32,
    pub depth_clamp: u32,
    pub discard: u32,
    pub polygon_mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Samples {
    pub header: Header,
    pub flags: u32,
    pub count: u32,
    pub sample_shading: u32,
    pub min_shading: f32,
    pub mask: *const u32,
    pub alpha_to_coverage: u32,
    pub alpha_to_one: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Dynamic {
    pub header: Header,
    pub flags: u32,
    pub count: u32,
    pub states: *const u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct SetInfo {
    pub header: Header,
    pub flags: u32,
    pub count: u32,
    pub bindings: *const SetBinding,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct SetBinding {
    pub binding: u32,
    pub kind: u32,
    pub count: u32,
    pub stages: u32,
    pub immutable_samplers: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct LayoutInfo {
    pub header: Header,
    pub flags: u32,
    pub count: u32,
    pub sets: *const u64,
    pub push_count: u32,
    pub pushes: *const Push,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Push {
    pub stages: u32,
    pub offset: u32,
    pub size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct RenderPassInfo {
    pub header: Header,
    pub flags: u32,
    pub count: u32,
    pub attachments: *const Attachment,
    pub subpass_count: u32,
    pub subpasses: *const Subpass,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Attachment {
    pub flags: u32,
    pub format: u32,
    pub samples: u32,
    pub ops_and_layouts: [u32; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Subpass {
    pub flags: u32,
    pub bind_point: u32,
    pub input_count: u32,
    pub inputs: *const c_void,
    pub color_count: u32,
    pub colors: *const Reference,
    pub resolves: *const c_void,
    pub depth: *const Reference,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Rendering {
    pub header: Header,
    pub view_mask: u32,
    pub count: u32,
    pub formats: *const u32,
    pub depth: u32,
    pub stencil: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Reference {
    pub attachment: u32,
    pub layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Attachment2 {
    pub header: Header,
    pub attachment: Attachment,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Reference2 {
    pub header: Header,
    pub reference: Reference,
    pub aspect_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Subpass2 {
    pub header: Header,
    pub flags: u32,
    pub bind_point: u32,
    pub view_mask: u32,
    pub input_count: u32,
    pub inputs: *const Reference2,
    pub color_count: u32,
    pub colors: *const Reference2,
    pub resolves: *const Reference2,
    pub depth: *const Reference2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct VertexInput {
    pub header: Header,
    pub flags: u32,
    pub binding_count: u32,
    pub bindings: *const [u32; 3],
    pub attribute_count: u32,
    pub attributes: *const [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Assembly {
    pub header: Header,
    pub flags: u32,
    pub topology: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CacheInfo {
    pub header: Header,
    pub flags: u32,
    pub initial_size: usize,
}

const _: () = {
    assert!(size_of::<Reference>() == 8 && size_of::<Attachment>() == 36);
    assert!(size_of::<Reference2>() == 32 && size_of::<Attachment2>() == 56);
    assert!(offset_of!(Subpass2, colors) == 48 && offset_of!(Subpass2, depth) == 64);
    assert!(offset_of!(VertexInput, attributes) == 40 && offset_of!(Assembly, topology) == 20);
    assert!(offset_of!(CacheInfo, initial_size) == 24);
    assert!(size_of::<Stage>() == 48 && offset_of!(Stage, module) == 24);
    assert!(size_of::<Compute>() == 96 && offset_of!(Compute, layout) == 72);
    assert!(size_of::<Graphics>() == 144 && offset_of!(Graphics, layout) == 104);
    assert!(offset_of!(Graphics, samples) == 72 && offset_of!(Graphics, dynamic) == 96);
    assert!(size_of::<Specialization>() == 32 && size_of::<SpecEntry>() == 16);
    assert!(size_of::<SetBinding>() == 24 && offset_of!(SetInfo, bindings) == 24);
    assert!(size_of::<Push>() == 12 && offset_of!(LayoutInfo, pushes) == 40);
    assert!(offset_of!(RenderPassInfo, subpasses) == 40 && offset_of!(Subpass, colors) == 32);
    assert!(offset_of!(Samples, mask) == 32 && offset_of!(Rendering, formats) == 24);
};
