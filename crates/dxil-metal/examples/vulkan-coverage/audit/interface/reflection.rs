//! Read the compiler's versioned stage reflection on both paths. A prior
//! probe can supply expected evidence, but never supplies a device descriptor.

use super::{check_requirements, Kind, Ports, Removed, ShaderStage, Shape};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub(super) struct Metadata {
    stage: String,
    binding_abi: String,
    point_size: bool,
    ir_interface: Ir,
    bindings: Vec<Slot>,
    push_constant_buffer: Option<u8>,
    sizes_buffer: Option<u8>,
    #[serde(default)]
    requirements: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Slot {
    metal: String,
    index: u8,
}

#[derive(Deserialize)]
struct Ir {
    before_extension_emission: bool,
    inputs: Vec<Leaf>,
    outputs: Vec<Leaf>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Leaf {
    Builtin {
        builtin: String,
    },
    Location {
        location: u32,
        scalar: String,
        width_bytes: u8,
        lanes: u8,
        array_length: Option<u32>,
        interpolation: Option<String>,
        blend_src: Option<u32>,
        per_primitive: bool,
    },
}

#[derive(Deserialize)]
struct TriangleTable {
    topology: String,
    ir_affine_location: Option<u32>,
    per_vertex: Vec<Attribute>,
}

#[derive(Deserialize)]
struct Attribute {
    location: u32,
}

impl Metadata {
    pub(super) fn parse(stage: ShaderStage, reflection: &Value) -> Result<Self, String> {
        let m = Self::deserialize(reflection).map_err(|e| format!("stage reflection: {e}"))?;
        if m.stage != format!("{stage:?}")
            || !m.ir_interface.before_extension_emission
            || !matches!(
                m.binding_abi.as_str(),
                "direct-metal-v1" | "direct-metal-arrays-v1"
            )
            || m.bindings
                .iter()
                .any(|r| !matches!(r.metal.as_str(), "buffer" | "texture" | "sampler"))
        {
            return Err("unexpected stage or binding interface".into());
        }
        check_requirements(stage, &m.requirements)?;
        Ok(m)
    }

    pub(super) fn uses_buffer(&self, i: u8) -> bool {
        self.push_constant_buffer == Some(i)
            || self.sizes_buffer == Some(i)
            || self
                .bindings
                .iter()
                .any(|r| r.metal == "buffer" && r.index == i)
    }

    pub(super) fn ports(&self) -> Result<(Ports, Ports, bool), String> {
        // Per-vertex arrays and the temporary weight location are replaced
        // during emission. Preserve their host requirements for any real draw.
        let mut removed = BTreeMap::new();
        let table = self.requirements.get("triangle_table.v1");
        if let Some(value) = table {
            let t: TriangleTable = serde_json::from_str(value).map_err(|e| e.to_string())?;
            if t.topology != "triangle_list" {
                return Err("unexpected triangle table topology".into());
            }
            for a in t.per_vertex {
                if removed
                    .insert(a.location, Removed::TriangleAttribute)
                    .is_some()
                {
                    return Err("duplicate triangle table attribute".into());
                }
            }
            if let Some(i) = t.ir_affine_location {
                if removed.insert(i, Removed::AffineBarycentrics).is_some() {
                    return Err("overlapping triangle table inputs".into());
                }
            }
        }
        let inputs = ports(&self.ir_interface.inputs, removed)?;
        let outputs = ports(&self.ir_interface.outputs, BTreeMap::new())?;
        if outputs.point_size != self.point_size {
            return Err("declared point size disagrees with effective emission mode".into());
        }
        Ok((inputs, outputs, table.is_some()))
    }
}

fn ports(leaves: &[Leaf], mut removed: BTreeMap<u32, Removed>) -> Result<Ports, String> {
    let mut out = Ports::default();
    for leaf in leaves {
        match leaf {
            Leaf::Builtin { builtin } => {
                match builtin.as_str() {
                    "Position { invariant: true }" | "Position { invariant: false }" => {
                        out.position = true
                    }
                    "PointSize" => out.point_size = true,
                    "PointCoord" => out.point_coord = true,
                    _ => (),
                }
                out.builtins.push(builtin.clone());
            }
            Leaf::Location {
                location,
                scalar,
                width_bytes,
                lanes,
                array_length,
                interpolation,
                blend_src,
                per_primitive,
            } => {
                if blend_src.is_some() || *per_primitive {
                    return Err("dual-source or per-primitive interface".into());
                }
                if !(1..=4).contains(lanes) || !matches!(width_bytes, 2 | 4) {
                    return Err(format!("unsupported shape at location {location}"));
                }
                let per_vertex = interpolation.as_deref() == Some("PerVertex");
                if let Some(source) = removed.remove(location) {
                    let valid = match source {
                        Removed::TriangleAttribute => per_vertex && *array_length == Some(3),
                        Removed::AffineBarycentrics => {
                            interpolation.as_deref() == Some("Linear")
                                && array_length.is_none()
                                && scalar == "Float"
                                && *width_bytes == 4
                                && *lanes == 3
                        }
                    };
                    if !valid {
                        return Err(format!("triangle input mismatch at location {location}"));
                    }
                    out.ir_only_locations.insert(*location, source);
                    continue;
                }
                if per_vertex || array_length.is_some() {
                    return Err(format!(
                        "unmapped array or per-vertex input at location {location}"
                    ));
                }
                let kind = match scalar.as_str() {
                    "Float" => Kind::Float,
                    "Sint" => Kind::Sint,
                    "Uint" => Kind::Uint,
                    _ => return Err(format!("non-numeric location {location}")),
                };
                let shape = Shape {
                    kind,
                    width: *width_bytes,
                    lanes: *lanes,
                };
                if out.ir_only_locations.contains_key(location)
                    || out.locations.insert(*location, shape).is_some()
                {
                    return Err(format!("duplicate location {location}"));
                }
            }
        }
    }
    if !removed.is_empty() {
        return Err("missing triangle table inputs".into());
    }
    Ok(out)
}
