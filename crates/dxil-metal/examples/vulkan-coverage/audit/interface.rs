//! Synthetic descriptors use only the specialized entry and its actual slots.
//! A successful probe says nothing about a Vulkan vertex binding or render pass.

mod reflection;

use dxil_metal::vulkan_shader::program::tessellation::{Field, Semantic};
use dxil_metal::ShaderStage;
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
    stage: ShaderStage,
    requirements: &BTreeMap<String, String>,
) -> Result<(), String> {
    use dxil_metal::spirv_metal::extensions::{address, arrays, attachments, image, query, tensor};
    if stage == ShaderStage::Compute {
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
            image::FRAGMENT_REGIONS if stage == ShaderStage::Fragment => {
                // Single-sample color PSO. The scaled viewport, region uniform
                // and expansion into whole logical cells are draw obligations.
                image::FragmentContract::parse(contract).map_err(|e| e.to_string())?;
            }
            "triangle_table.v1" if stage == ShaderStage::Fragment => (),
            attachments::REQUIREMENT if stage == ShaderStage::Fragment => {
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
    /// Source builds and library-only replay use the same recorded interface.
    pub fn reflect(stage: ShaderStage, reflection: &Value) -> Result<Self, String> {
        let metadata = reflection::Metadata::parse(stage, reflection)?;
        let (inputs, outputs, triangle_only) = metadata.ports()?;
        let mut vertex_buffer = None;
        if stage == ShaderStage::Vertex && !inputs.locations.is_empty() {
            let free = (0..31u8)
                .rev()
                .find(|i| !metadata.uses_buffer(*i))
                .ok_or("no free vertex buffer slot")?;
            for (&loc, shape) in &inputs.locations {
                if loc >= 31 {
                    return Err(format!("vertex location {loc} exceeds 30"));
                }
                shape.vertex_format()?;
            }
            vertex_buffer = Some(free.into());
        }
        if stage == ShaderStage::Fragment && outputs.locations.keys().any(|&i| i >= 8) {
            return Err("fragment output exceeds attachment 7".into());
        }
        if stage == ShaderStage::Fragment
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
    fn checked_reflection_avoids_used_buffers_and_rejects_bad_descriptors() {
        let vertex = ShaderStage::Vertex;
        let mut reflection = json!({
            "stage":"Vertex","binding_abi":"direct-metal-v1","point_size":false,
            "sizes_buffer":30,"push_constant_buffer":29,
            "bindings":[{"metal":"buffer","index":28},{"metal":"texture","index":27}],
            "ir_interface":{"before_extension_emission":true,
                "inputs":[{"location":0,"scalar":"Float","lanes":3,"width_bytes":4,"per_primitive":false}],
                "outputs":[{"builtin":"Position { invariant: true }"}]}
        });
        let io = Interface::reflect(vertex, &reflection).unwrap();
        assert_eq!(io.vertex_buffer, Some(27));
        assert!(io.outputs.position);
        for (field, value) in [
            ("lanes", json!(0)),
            ("lanes", json!(5)),
            ("location", json!(31)),
            ("array_length", json!(3)),
            ("per_primitive", json!(true)),
            ("blend_src", json!(1)),
        ] {
            let mut bad = reflection.clone();
            bad["ir_interface"]["inputs"][0][field] = value;
            assert!(Interface::reflect(vertex, &bad).is_err(), "{field}");
        }
        reflection["point_size"] = json!(true);
        assert!(Interface::reflect(vertex, &reflection).is_err());
    }

    #[test]
    fn unreviewed_or_layered_graphics_contracts_cannot_get_ordinary_links() {
        let fragment = ShaderStage::Fragment;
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
