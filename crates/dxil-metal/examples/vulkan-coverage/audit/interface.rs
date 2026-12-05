//! Synthetic descriptors use only the specialized entry and its actual slots.
//! A successful probe says nothing about a Vulkan vertex binding or render pass.

use dxil_metal::spirv_metal::{BindingPlan, MetalSlot};
use naga::{Binding, BuiltIn, ScalarKind, TypeInner};
use objc2::rc::Retained;
use objc2_metal::*;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Float,
    Sint,
    Uint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
struct Shape {
    kind: Kind,
    width: u8,
    lanes: u8,
}

impl Shape {
    fn vertex_format(self) -> Result<MTLVertexFormat, String> {
        use MTLVertexFormat as F;
        let formats = match (self.kind, self.width) {
            (Kind::Float, 4) => [F::Float, F::Float2, F::Float3, F::Float4],
            (Kind::Float, 2) => [F::Half, F::Half2, F::Half3, F::Half4],
            (Kind::Sint, 4) => [F::Int, F::Int2, F::Int3, F::Int4],
            (Kind::Uint, 4) => [F::UInt, F::UInt2, F::UInt3, F::UInt4],
            _ => return Err(format!("no synthetic vertex format for {self:?}")),
        };
        Ok(formats[usize::from(self.lanes) - 1])
    }

    fn color_format(self) -> (MTLPixelFormat, &'static str) {
        use MTLPixelFormat as F;
        match (self.kind, self.lanes) {
            (Kind::Float, 1) => (F::R8Unorm, "r8unorm"),
            (Kind::Float, 2) => (F::RG8Unorm, "rg8unorm"),
            (Kind::Float, 3) => (F::RG11B10Float, "rg11b10float"),
            (Kind::Float, _) => (F::RGBA8Unorm, "rgba8unorm"),
            (Kind::Uint, 1) => (F::R8Uint, "r8uint"),
            (Kind::Uint, 2) => (F::RG8Uint, "rg8uint"),
            (Kind::Uint, _) => (F::RGBA8Uint, "rgba8uint"),
            (Kind::Sint, 1) => (F::R8Sint, "r8sint"),
            (Kind::Sint, 2) => (F::RG8Sint, "rg8sint"),
            (Kind::Sint, _) => (F::RGBA8Sint, "rgba8sint"),
        }
    }
}

#[derive(Default, Serialize)]
struct Ports {
    locations: BTreeMap<u32, Shape>,
    builtins: Vec<String>,
    position: bool,
    point_size: bool,
    point_coord: bool,
}

impl Ports {
    fn add(
        &mut self,
        module: &naga::Module,
        ty: naga::Handle<naga::Type>,
        binding: Option<&Binding>,
    ) -> Result<(), String> {
        let inner = &module.types[ty].inner;
        match binding {
            None => {
                let TypeInner::Struct { members, .. } = inner else {
                    return Err("unbound interface value".into());
                };
                for member in members {
                    self.add(module, member.ty, member.binding.as_ref())?;
                }
            }
            Some(Binding::BuiltIn(b)) => {
                self.position |= matches!(b, BuiltIn::Position { .. });
                self.point_size |= matches!(b, BuiltIn::PointSize);
                self.point_coord |= matches!(b, BuiltIn::PointCoord);
                self.builtins.push(format!("{b:?}"));
            }
            Some(Binding::Location {
                location,
                blend_src,
                per_primitive,
                ..
            }) => {
                if blend_src.is_some() || *per_primitive {
                    return Err("dual-source or per-primitive interface".into());
                }
                let (scalar, lanes) = match inner {
                    TypeInner::Scalar(s) => (*s, 1),
                    TypeInner::Vector { scalar, size } => (*scalar, *size as u8),
                    _ => return Err(format!("non-scalar/vector at location {location}")),
                };
                let kind = match scalar.kind {
                    ScalarKind::Float => Kind::Float,
                    ScalarKind::Sint => Kind::Sint,
                    ScalarKind::Uint => Kind::Uint,
                    _ => return Err(format!("non-numeric location {location}")),
                };
                let shape = Shape {
                    kind,
                    width: scalar.width,
                    lanes,
                };
                if self.locations.insert(*location, shape).is_some() {
                    return Err(format!("duplicate location {location}"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Interface {
    inputs: Ports,
    outputs: Ports,
    vertex_buffer: Option<usize>,
}

/// Preserve an explicit source point size in a point pipeline. Enabling the
/// option for every vertex would also synthesize an output when none exists.
pub fn has_point_size(module: &naga::Module) -> bool {
    fn contains(m: &naga::Module, ty: naga::Handle<naga::Type>, binding: Option<&Binding>) -> bool {
        match binding {
            Some(Binding::BuiltIn(BuiltIn::PointSize)) => true,
            None => match &m.types[ty].inner {
                TypeInner::Struct { members, .. } => members
                    .iter()
                    .any(|s| contains(m, s.ty, s.binding.as_ref())),
                _ => false,
            },
            _ => false,
        }
    }
    module.entry_points[0]
        .function
        .result
        .as_ref()
        .is_some_and(|r| contains(module, r.ty, r.binding.as_ref()))
}

// A link tests a pipeline descriptor. It cannot test argument table contents,
// residency or render-pass synchronization. Accept only contracts whose
// additional obligations do not change this descriptor under default options.
fn check_requirements(
    stage: naga::ShaderStage,
    requirements: &BTreeMap<String, String>,
) -> Result<(), String> {
    use dxil_metal::spirv_metal::extensions::{arrays, attachments};
    if stage == naga::ShaderStage::Compute {
        return Ok(());
    }
    for (key, contract) in requirements {
        match key.as_str() {
            arrays::REQUIREMENT
            | "physical_storage_buffer.v1"
            | "ray_query.v1"
            | "sparse_texture_v1" => (),
            attachments::REQUIREMENT if stage == naga::ShaderStage::Fragment => {
                let value: attachments::Requirements =
                    serde_json::from_str(contract).map_err(|e| e.to_string())?;
                if value.layered
                    || !value.inputs.iter().all(|i| {
                        i.source == attachments::Source::StoredColor && i.texture_slot.is_some()
                    })
                {
                    return Err("attachment contract needs explicit render-pass state".into());
                }
            }
            _ => return Err(format!("no checked graphics probe layout for {key}")),
        }
    }
    Ok(())
}

impl Interface {
    pub fn reflect(
        module: &naga::Module,
        plan: &BindingPlan,
        requirements: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let [entry] = module.entry_points.as_slice() else {
            return Err("expected exactly one specialized entry".into());
        };
        check_requirements(entry.stage, requirements)?;
        let mut inputs = Ports::default();
        let mut outputs = Ports::default();
        for arg in &entry.function.arguments {
            inputs.add(module, arg.ty, arg.binding.as_ref())?;
        }
        if let Some(result) = &entry.function.result {
            outputs.add(module, result.ty, result.binding.as_ref())?;
        }
        let mut vertex_buffer = None;
        if entry.stage == naga::ShaderStage::Vertex && !inputs.locations.is_empty() {
            let free = (0..31u8)
                .rev()
                .find(|i| {
                    Some(*i) != plan.sizes_buffer
                        && Some(*i) != plan.push_constants.map(|p| p.buffer)
                        && !plan
                            .resources
                            .iter()
                            .any(|r| r.slot == MetalSlot::Buffer(*i))
                })
                .ok_or("no free vertex buffer slot")?;
            for (&loc, shape) in &inputs.locations {
                if loc >= 31 {
                    return Err(format!("vertex location {loc} exceeds 30"));
                }
                shape.vertex_format()?;
            }
            vertex_buffer = Some(free.into());
        }
        if entry.stage == naga::ShaderStage::Fragment && outputs.locations.keys().any(|&i| i >= 8) {
            return Err("fragment output exceeds attachment 7".into());
        }
        if entry.stage == naga::ShaderStage::Fragment
            && outputs
                .locations
                .values()
                .any(|s| s.lanes == 3 && s.kind != Kind::Float)
        {
            return Err("no three-channel integer color format in this probe".into());
        }
        Ok(Self {
            inputs,
            outputs,
            vertex_buffer,
        })
    }

    /// The numeric interface selects a candidate. Metal must actually link it.
    pub fn extra_outputs_for(&self, fragment: &Self) -> Option<usize> {
        (self.outputs.position
            && (!fragment.inputs.point_coord || self.outputs.point_size)
            && fragment
                .inputs
                .locations
                .iter()
                .all(|(slot, shape)| self.outputs.locations.get(slot) == Some(shape)))
        .then(|| self.outputs.locations.len() - fragment.inputs.locations.len())
    }

    pub fn topology(&self) -> (MTLPrimitiveTopologyClass, &'static str) {
        if self.outputs.point_size {
            (MTLPrimitiveTopologyClass::Point, "point")
        } else {
            (MTLPrimitiveTopologyClass::Triangle, "triangle")
        }
    }

    pub fn vertex_descriptor(&self) -> Result<(Retained<MTLVertexDescriptor>, Value), String> {
        let desc = MTLVertexDescriptor::new();
        let mut attributes = Vec::new();
        let stride = 16 * self.inputs.locations.len();
        if let Some(buffer) = self.vertex_buffer {
            // Each input occupies its own 16-byte region in a per-vertex stream.
            // Reflection above checked index limits and the supported shapes.
            unsafe {
                desc.layouts()
                    .objectAtIndexedSubscript(buffer)
                    .setStride(stride)
            };
            for (i, (&location, shape)) in self.inputs.locations.iter().enumerate() {
                let format = shape.vertex_format()?;
                let offset = 16 * i;
                unsafe {
                    let attr = desc
                        .attributes()
                        .objectAtIndexedSubscript(location as usize);
                    attr.setBufferIndex(buffer);
                    attr.setOffset(offset);
                    attr.setFormat(format);
                }
                attributes.push(
                    json!({"location": location, "offset": offset, "mtl_vertex_format": format.0}),
                );
            }
        }
        Ok((
            desc,
            json!({"buffer": self.vertex_buffer, "stride": stride, "attributes": attributes}),
        ))
    }

    pub fn set_colors(&self, desc: &MTL4RenderPipelineDescriptor) -> Value {
        let mut colors = BTreeMap::new();
        for (&location, shape) in &self.outputs.locations {
            let (format, name) = shape.color_format();
            use MTLColorWriteMask as W;
            let mask = [W::Red, W::Green, W::Blue, W::Alpha]
                .into_iter()
                .take(shape.lanes.into())
                .fold(W::empty(), |m, c| m | c);
            // Reflection above checked the fragment attachment range.
            unsafe {
                let target = desc
                    .colorAttachments()
                    .objectAtIndexedSubscript(location as usize);
                target.setPixelFormat(format);
                target.setWriteMask(mask);
            };
            colors.insert(
                location,
                json!({"format":name,"write":&"rgba"[..shape.lanes as usize]}),
            );
        }
        json!(colors)
    }
}
