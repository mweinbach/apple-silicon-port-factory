//! Snapshot only the attachment and vertex interface that changes stage
//! lowering. MoltenVK still receives the guest's full pass and fixed state.

use super::{abi::*, invalid, read, state, unsupported, Failure};
use dxil_metal::vulkan_shader::{GraphicsState, VertexAttribute, VertexBinding};
use std::ffi::c_void;

pub(super) struct Pass {
    subpasses: Vec<Result<Attachments, Failure>>,
    legacy: bool,
}

#[derive(Clone, Default)]
struct Attachments {
    colors: Vec<u32>,
    depth: u32,
    stencil: u32,
    samples: Option<u32>,
}

impl Attachments {
    fn add(&mut self, attachment: Option<Attachment>, depth: bool) -> Result<(), Failure> {
        if let Some(a) = attachment {
            if self
                .samples
                .replace(a.samples)
                .is_some_and(|s| s != a.samples)
            {
                return Err(unsupported("mixed attachment sample counts"));
            }
            if depth {
                if a.format != 127 {
                    self.depth = a.format;
                }
                if a.format >= 127 {
                    self.stencil = a.format;
                }
            }
        }
        if !depth {
            self.colors.push(attachment.map_or(0, |a| a.format));
        }
        Ok(())
    }
}

// VkRenderPassCreateInfo2 shares this prefix with VkRenderPassCreateInfo.
// Its arrays have different element types and strides.
unsafe fn attachment(info: &RenderPassInfo, index: u32) -> Result<Option<Attachment>, Failure> {
    if index == u32::MAX {
        return Ok(None);
    }
    if index >= info.count {
        return Err(invalid("subpass attachment index"));
    }
    let i = index as usize;
    Ok(Some(if info.header.ty == 38 {
        read(info.attachments.wrapping_add(i), "attachment")?
    } else {
        let a = read(
            info.attachments.cast::<Attachment2>().wrapping_add(i),
            "attachment2",
        )?;
        if a.header.ty != 1_000_109_000 || !a.header.next.is_null() {
            return Err(unsupported("attachment2 chain"));
        }
        a.attachment
    }))
}

unsafe fn reference2(r: *const Reference2) -> Result<u32, Failure> {
    let r = read(r, "attachment reference2")?;
    if r.header.ty != 1_000_109_001 || !r.header.next.is_null() {
        return Err(unsupported("attachment reference2 chain"));
    }
    Ok(r.reference.attachment)
}

unsafe fn subpass(
    info: &RenderPassInfo,
    i: usize,
    legacy: &mut bool,
) -> Result<Attachments, Failure> {
    let mut out = Attachments::default();
    if info.header.ty == 38 {
        let s = read(info.subpasses.wrapping_add(i), "subpass")?;
        if s.flags != 0 || s.bind_point != 0 || s.input_count != 0 || s.color_count > 8 {
            return Err(unsupported("direct render pass subpass"));
        }
        for j in 0..s.color_count as usize {
            let r = read(s.colors.wrapping_add(j), "attachment reference")?;
            out.add(attachment(info, r.attachment)?, false)?;
        }
        if !s.depth.is_null() {
            out.add(attachment(info, s.depth.read_unaligned().attachment)?, true)?;
        }
        *legacy = info.count == 1
            && info.subpass_count == 1
            && s.resolves.is_null()
            && s.depth.is_null()
            && out.samples == Some(1)
            && out.colors.len() == 1
            && state::color_format(out.colors[0]);
    } else {
        let s = read(
            info.subpasses.cast::<Subpass2>().wrapping_add(i),
            "subpass2",
        )?;
        if s.header.ty != 1_000_109_002
            || !s.header.next.is_null()
            || s.flags != 0
            || s.bind_point != 0
            || s.input_count != 0
            || s.view_mask != 0
            || s.color_count > 8
        {
            return Err(unsupported("direct render pass subpass2"));
        }
        for j in 0..s.color_count as usize {
            out.add(
                attachment(info, reference2(s.colors.wrapping_add(j))?)?,
                false,
            )?;
        }
        if !s.depth.is_null() {
            out.add(attachment(info, reference2(s.depth)?)?, true)?;
        }
    }
    Ok(out)
}

pub(super) unsafe fn pass(ptr: *const c_void) -> Result<Pass, Failure> {
    let info = read(ptr.cast::<RenderPassInfo>(), "render pass")?;
    if !matches!(info.header.ty, 38 | 1_000_109_004)
        || !info.header.next.is_null()
        || info.flags != 0
    {
        return Err(unsupported("render pass flags or chain"));
    }
    let mut legacy = false;
    let subpasses = (0..info.subpass_count as usize)
        .map(|i| subpass(&info, i, &mut legacy))
        .collect();
    Ok(Pass { subpasses, legacy })
}

impl Pass {
    pub(super) fn simple(&self) -> Result<(), Failure> {
        if self.legacy {
            Ok(())
        } else {
            Err(unsupported("direct fragment render pass attachments"))
        }
    }
}

unsafe fn dynamic_rendering(ptr: *const Rendering) -> Result<Attachments, Failure> {
    let r = read(ptr, "dynamic rendering")?;
    if r.view_mask != 0 || r.count > 8 {
        return Err(unsupported("dynamic rendering multiview or color count"));
    }
    let mut colors = Vec::new();
    for i in 0..r.count as usize {
        colors.push(read(r.formats.wrapping_add(i), "dynamic color format")?);
    }
    Ok(Attachments {
        colors,
        depth: r.depth,
        stencil: r.stencil,
        samples: None,
    })
}

pub(super) unsafe fn ordinary_dynamic(ci: &Graphics, whole: bool) -> Result<(), Failure> {
    if !ci.dynamic.is_null() {
        let d = ci.dynamic.read_unaligned();
        let max_states = if whole { 20 } else { 9 };
        if !d.header.next.is_null() || d.count > max_states {
            return Err(unsupported("dynamic state chain"));
        }
        for i in 0..d.count as usize {
            let state = read(d.states.wrapping_add(i), "dynamic state")?;
            match state {
                0..=8 => {}
                // These stay entirely in the driver. Topology, stride,
                // viewport count and discard can change shader requirements
                // or whether pointers below are valid and remain excluded.
                1_000_267_000 | 1_000_267_001 // cull mode, front face
                | 1_000_267_006..=1_000_267_011 // depth and stencil tests
                | 1_000_377_002 | 1_000_377_004 // depth bias and restart enables
                | 1_000_381_000 if whole => {} // color write enable
                _ => return Err(unsupported(format!("extended dynamic state {state}"))),
            }
        }
    }
    Ok(())
}

pub(super) unsafe fn graphics(
    device: usize,
    ci: &Graphics,
    rendering: *const Rendering,
) -> Result<GraphicsState, Failure> {
    // In particular dynamic vertex input, topology and discard can make
    // pointers below ignored. Reject unknown state before touching them.
    ordinary_dynamic(ci, true)?;
    let r = read(ci.raster, "rasterization")?;
    if !r.header.next.is_null() || r.flags != 0 || r.discard != 0 || r.polygon_mode > 1 {
        return Err(unsupported("direct rasterization state"));
    }
    let a = if ci.render_pass == 0 {
        dynamic_rendering(rendering)?
    } else {
        state::render_pass(device, ci.render_pass)?
            .subpasses
            .get(ci.subpass as usize)
            .ok_or_else(|| invalid("subpass index"))?
            .clone()?
    };
    let s = read(ci.samples, "multisample")?;
    if !s.header.next.is_null()
        || s.flags != 0
        || s.sample_shading != 0
        || s.alpha_to_one != 0
        // Vulkan ignores bits above rasterizationSamples. Masking any
        // actual sample may require an extra Metal fragment output.
        || (!s.mask.is_null() && s.mask.read_unaligned().trailing_ones() < s.count)
        || a.samples.is_some_and(|n| n != s.count)
    {
        return Err(unsupported("direct multisample state or sample mask"));
    }
    if !read(ci.viewport.cast::<Header>(), "viewport state")?
        .next
        .is_null()
    {
        return Err(unsupported("viewport chain"));
    }
    let assembly = read(ci.input_assembly.cast::<Assembly>(), "input assembly")?;
    let v = read(ci.vertex_input.cast::<VertexInput>(), "vertex input")?;
    if !assembly.header.next.is_null()
        || assembly.flags != 0
        || !v.header.next.is_null()
        || v.flags != 0
        || v.binding_count > 31
        || v.attribute_count > 31
    {
        return Err(unsupported("vertex input or assembly state"));
    }
    let mut bindings = Vec::new();
    for i in 0..v.binding_count as usize {
        let [binding, stride, rate] = read(v.bindings.wrapping_add(i), "vertex binding")?;
        bindings.push(VertexBinding {
            binding,
            stride,
            rate,
        });
    }
    let mut attributes = Vec::new();
    for i in 0..v.attribute_count as usize {
        let [location, binding, format, offset] =
            read(v.attributes.wrapping_add(i), "vertex attribute")?;
        attributes.push(VertexAttribute {
            location,
            binding,
            format,
            offset,
        });
    }
    bindings.sort_unstable_by_key(|b| b.binding);
    attributes.sort_unstable_by_key(|a| a.location);
    Ok(GraphicsState {
        topology: assembly.topology,
        bindings,
        attributes,
        colors: a.colors,
        depth: a.depth,
        stencil: a.stencil,
        samples: s.count,
    })
}

#[cfg(test)]
impl Pass {
    pub(super) fn formats(&self, i: usize) -> Result<(Vec<u32>, u32, u32), Failure> {
        let a = self.subpasses[i].clone()?;
        Ok((a.colors, a.depth, a.stencil))
    }
}
