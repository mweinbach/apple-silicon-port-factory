//! Synthetic descriptors use only the specialized entry and its actual slots.
//! A successful probe says nothing about a Vulkan vertex binding or render pass.

use dxil_metal::spirv_metal::{MetalSlot, PreparedShader, ShaderTranslation};
use dxil_metal::vulkan_shader::program::tessellation::{Field, Semantic};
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

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Removed {
    TriangleAttribute,
    AffineBarycentrics,
}

#[derive(Default, Serialize)]
pub(super) struct Ports {
    locations: BTreeMap<u32, Shape>,
    /// IR locations removed by the checked Metal emission path.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    ir_only_locations: BTreeMap<u32, Removed>,
    builtins: Vec<String>,
    position: bool,
    point_size: bool,
    point_coord: bool,
}

impl Ports {
    /// The patch host emits f32 user(locN) outputs and clip position.
    /// Keep the actual patch inputs on the owning program, never manufacture
    /// an ordinary vertex layout for this function.
    pub(super) fn evaluation(fields: &[Field]) -> Result<Self, String> {
        let mut outputs = Self::default();
        for f in fields {
            match f.semantic {
                Semantic::Position if f.components == 4 && !outputs.position => {
                    outputs.position = true;
                    outputs.builtins.push("Position".into());
                }
                Semantic::Location(n) if (1..=4).contains(&f.components) => {
                    let shape = Shape {
                        kind: Kind::Float,
                        width: 4,
                        lanes: f.components as u8,
                    };
                    if outputs.locations.insert(n, shape).is_some() {
                        return Err(format!("duplicate evaluation output {n}"));
                    }
                }
                _ => return Err(format!("unexpected evaluation output {f:?}")),
            }
        }
        Ok(outputs)
    }

    /// The numeric interface selects a candidate. Metal must actually link it.
    pub(super) fn extra_outputs_for(&self, fragment: &Interface) -> Option<usize> {
        (self.position
            && !(fragment.triangle_only && self.point_size)
            && (!fragment.inputs.point_coord || self.point_size)
            && fragment
                .inputs
                .locations
                .iter()
                .all(|(slot, shape)| self.locations.get(slot) == Some(shape)))
        .then(|| self.locations.len() - fragment.inputs.locations.len())
    }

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
                interpolation,
                blend_src,
                per_primitive,
                ..
            }) => {
                if blend_src.is_some() || *per_primitive {
                    return Err("dual-source or per-primitive interface".into());
                }
                let per_vertex = *interpolation == Some(naga::Interpolation::PerVertex);
                if let Some(&source) = self.ir_only_locations.get(location) {
                    if per_vertex != (source == Removed::TriangleAttribute) {
                        return Err(format!("triangle input mismatch at location {location}"));
                    }
                    return Ok(());
                }
                if per_vertex {
                    return Err(format!("unmapped per-vertex input at location {location}"));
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
    triangle_only: bool,
}

// A link tests a pipeline descriptor. It cannot test argument table contents,
// residency or render-pass synchronization. Accept only contracts whose
// additional obligations do not change this descriptor under default options.
fn check_requirements(
    stage: naga::ShaderStage,
    requirements: &BTreeMap<String, String>,
) -> Result<(), String> {
    use dxil_metal::spirv_metal::extensions::{address, arrays, attachments, image, query, tensor};
    if stage == naga::ShaderStage::Compute {
        return Ok(());
    }
    for (key, contract) in requirements {
        match key.as_str() {
            arrays::REQUIREMENT
            | tensor::REQUIREMENT
            | address::REQUIREMENT
            | query::REQUIREMENT
            | "formatless_storage.v1"
            | "image_exchange.v1"
            | image::SPARSE_TEXTURE => (),
            image::FRAGMENT_REGIONS if stage == naga::ShaderStage::Fragment => {
                // Single-sample color PSO. The scaled viewport, region uniform
                // and expansion into whole logical cells are draw obligations.
                image::FragmentContract::parse(contract).map_err(|e| e.to_string())?;
            }
            "triangle_table.v1" if stage == naga::ShaderStage::Fragment => (),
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
        prepared: &PreparedShader<'_>,
        shader: &ShaderTranslation,
        point_size: bool,
    ) -> Result<Self, String> {
        let module = prepared.module();
        let plan = shader.bindings();
        let requirements = shader.requirements();
        let [entry] = module.entry_points.as_slice() else {
            return Err("expected exactly one specialized entry".into());
        };
        check_requirements(entry.stage, requirements)?;
        let mut inputs = Ports::default();
        let mut outputs = Ports::default();
        // The host table replaces per-vertex arrays. When both weight forms
        // occur, the extra IR location is also absent from the Metal varyings.
        // This establishes which inputs the linker sees, without providing
        // primitive order, clip W or table contents for a draw.
        let triangle_only = shader.triangle_table().is_some();
        if triangle_only != requirements.contains_key("triangle_table.v1") {
            return Err("inconsistent triangle table reflection".into());
        }
        if let Some(table) = shader.triangle_table() {
            for attr in &table.attributes {
                if inputs
                    .ir_only_locations
                    .insert(attr.location, Removed::TriangleAttribute)
                    .is_some()
                {
                    return Err("duplicate triangle table attribute".into());
                }
            }
            if let Some(location) = prepared.barycentric_location() {
                if inputs
                    .ir_only_locations
                    .insert(location, Removed::AffineBarycentrics)
                    .is_some()
                {
                    return Err("overlapping triangle table inputs".into());
                }
            }
        }
        for arg in &entry.function.arguments {
            inputs.add(module, arg.ty, arg.binding.as_ref())?;
        }
        if let Some(result) = &entry.function.result {
            outputs.add(module, result.ty, result.binding.as_ref())?;
        }
        if outputs.point_size != point_size {
            return Err("declared point size disagrees with effective emission mode".into());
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
            triangle_only,
        })
    }

    pub fn extra_outputs_for(&self, fragment: &Self) -> Option<usize> {
        self.outputs.extra_outputs_for(fragment)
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

    pub fn set_colors(
        &self,
        mut set: impl FnMut(usize, MTLPixelFormat, MTLColorWriteMask),
    ) -> Value {
        let mut colors = BTreeMap::new();
        for (&location, shape) in &self.outputs.locations {
            let (format, name) = shape.color_format();
            use MTLColorWriteMask as W;
            let mask = [W::Red, W::Green, W::Blue, W::Alpha]
                .into_iter()
                .take(shape.lanes.into())
                .fold(W::empty(), |m, c| m | c);
            // Reflection above checked the fragment attachment range.
            set(location as usize, format, mask);
            colors.insert(
                location,
                json!({"format":name,"write":&"rgba"[..shape.lanes as usize]}),
            );
        }
        json!(colors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreviewed_or_layered_graphics_contracts_cannot_get_ordinary_links() {
        let fragment = naga::ShaderStage::Fragment;
        let requirements =
            |key: &str, value: Value| BTreeMap::from([(key.to_string(), value.to_string())]);
        assert!(check_requirements(fragment, &requirements("new_interface", json!({}))).is_err());
        let key = dxil_metal::spirv_metal::extensions::attachments::REQUIREMENT;
        for layered in [false, true] {
            let value = json!({"layered":layered,"inputs":[{
                "set":0,"binding":0,"input_attachment_index":0,"numeric":"float",
                "multisampled":false,"source":"stored_color","texture_slot":0
            }]});
            assert_eq!(
                check_requirements(fragment, &requirements(key, value)).is_ok(),
                !layered
            );
        }
    }
}
