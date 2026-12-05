//! Vulkan stage linkage and the Metal vertex descriptor contract. Keep the
//! guest's actual input state. MoltenVK indexes attributes by location and
//! maps vertex binding B to Metal buffer 30-B (including instance streams).

use super::{invalid, unsupported, Failure, GraphicsState};
use naga::{Binding, BuiltIn as B, Handle, Module, Scalar, ScalarKind as K, Type, TypeInner};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Value(Scalar, u32);

#[derive(Default)]
pub(super) struct Interface {
    pub inputs: BTreeMap<u32, Value>,
    pub fetch_widths: BTreeMap<u32, (u32, u32)>,
    outputs: BTreeMap<u32, Value>,
    position: bool,
}

fn format(f: u32, vertex: bool) -> Result<(K, u32, u32), Failure> {
    // VkFormat, numeric type after vertex fetch or before attachment conversion,
    // component count and byte size. Normalized channels present as floats.
    let (kind, count, width) = match f {
        9 | 10 => (K::Float, 1, 1),
        13 => (K::Uint, 1, 1),
        14 => (K::Sint, 1, 1),
        16 | 17 => (K::Float, 2, 1),
        20 => (K::Uint, 2, 1),
        21 => (K::Sint, 2, 1),
        23 | 24 if vertex => (K::Float, 3, 1),
        27 if vertex => (K::Uint, 3, 1),
        28 if vertex => (K::Sint, 3, 1),
        37 | 38 | 44 | 51 | 52 => (K::Float, 4, 1),
        43 | 50 | 57 if !vertex => (K::Float, 4, 1),
        41 | 55 => (K::Uint, 4, 1),
        42 | 56 => (K::Sint, 4, 1),
        58 | 64 if !vertex => (K::Float, 4, 1),
        68 if !vertex => (K::Uint, 4, 1),
        70..=97 => {
            let count = (f - 70) / 7 + 1;
            let kind = match (f - 70) % 7 {
                0 | 1 | 6 => K::Float,
                4 => K::Uint,
                5 => K::Sint,
                _ => return Err(unsupported(format!("scaled format {f}"))),
            };
            (kind, count, 2)
        }
        98..=109 => (
            [K::Uint, K::Sint, K::Float][((f - 98) % 3) as usize],
            (f - 98) / 3 + 1,
            4,
        ),
        122 if !vertex => return Ok((K::Float, 3, 4)),
        _ => {
            return Err(unsupported(format!(
                "{} format {f}",
                if vertex { "vertex" } else { "color" }
            )))
        }
    };
    Ok((kind, count, count * width))
}

pub(super) fn check_graphics(g: &GraphicsState) -> Result<(), Failure> {
    if g.topology > 4
        || !matches!(g.samples, 1 | 2 | 4 | 8)
        || g.colors.len() > 8
        || !matches!(g.depth, 0 | 124..=126 | 128..=130)
        || !matches!(g.stencil, 0 | 127..=130)
    {
        return Err(unsupported(
            "direct topology, sample count or attachment layout",
        ));
    }
    for &f in &g.colors {
        if f != 0 {
            format(f, false)?;
        }
    }
    let mut bindings = BTreeMap::new();
    for b in &g.bindings {
        if b.binding >= 31 || b.rate > 1 || bindings.insert(b.binding, b.stride).is_some() {
            return Err(unsupported("vertex binding index, rate or duplicate"));
        }
    }
    let mut locations = BTreeSet::new();
    for a in &g.attributes {
        let stride = *bindings
            .get(&a.binding)
            .ok_or_else(|| invalid("missing vertex binding"))?;
        let (_, _, bytes) = format(a.format, true)?;
        let end = a
            .offset
            .checked_add(bytes)
            .ok_or_else(|| invalid("vertex offset overflow"))?;
        if a.location >= 31 || !locations.insert(a.location) || (stride != 0 && end > stride) {
            return Err(unsupported(
                "vertex location or attribute crossing a stride",
            ));
        }
    }
    Ok(())
}

// MoltenVK reserves the whole range up to the largest declared binding,
// even when a shader does not consume it. A nonzero offset in a zero-stride
// stream also contributes to its conservative translated-binding count.
pub(super) fn reserved(g: &GraphicsState) -> u32 {
    let streams = g.bindings.iter().map(|b| b.binding + 1).max().unwrap_or(0);
    streams
        + g.attributes
            .iter()
            .filter(|a| {
                a.offset != 0
                    && g.bindings
                        .iter()
                        .any(|b| b.binding == a.binding && b.stride == 0)
            })
            .count() as u32
}

impl Interface {
    fn field(
        &mut self,
        module: &Module,
        g: Option<&GraphicsState>,
        input: bool,
        ty: Handle<Type>,
        binding: Option<&Binding>,
    ) -> Result<(), Failure> {
        use naga::ShaderStage::{Compute, Fragment, Vertex};
        let stage = module.entry_points[0].stage;
        let Some(binding) = binding else {
            let TypeInner::Struct { members, .. } = &module.types[ty].inner else {
                return Err(invalid("unbound stage value"));
            };
            for m in members {
                self.field(module, g, input, m.ty, m.binding.as_ref())?;
            }
            return Ok(());
        };
        if let Binding::BuiltIn(b) = binding {
            return match (stage, input, b) {
                (Vertex, false, B::Position { invariant: false }) => {
                    self.position = true;
                    Ok(())
                }
                (
                    Vertex,
                    true,
                    B::VertexIndex | B::InstanceIndex | B::BaseVertex | B::BaseInstance,
                )
                | (Vertex, false, B::PointSize)
                | (Fragment, true, B::Position { .. } | B::FrontFacing | B::SampleIndex)
                | (
                    Compute,
                    true,
                    B::GlobalInvocationId
                    | B::LocalInvocationId
                    | B::LocalInvocationIndex
                    | B::WorkGroupId
                    | B::WorkGroupSize
                    | B::NumWorkGroups,
                ) => Ok(()),
                (Fragment, true, B::PointCoord) if g.is_some_and(|g| g.topology == 0) => Ok(()),
                (Fragment, false, B::FragDepth) if g.is_some_and(|g| g.depth != 0) => Ok(()),
                _ => Err(unsupported(format!("direct {stage:?} builtin {b:?}"))),
            };
        }
        let Binding::Location {
            location,
            blend_src: None,
            per_primitive: false,
            ..
        } = *binding
        else {
            return Err(unsupported("dual-source or per-primitive stage value"));
        };
        let value = match module.types[ty].inner {
            TypeInner::Scalar(s) => Value(s, 1),
            TypeInner::Vector { size, scalar } => Value(scalar, size as u32),
            _ => return Err(unsupported(format!("stage value at location {location}"))),
        };
        let g = g.ok_or_else(|| invalid("location on compute stage"))?;
        if stage == Vertex && input {
            let a = g
                .attributes
                .iter()
                .find(|a| a.location == location)
                .ok_or_else(|| unsupported(format!("missing vertex attribute {location}")))?;
            let (kind, count, _) = format(a.format, true)?;
            if value.0.kind != kind || value.0.width != 4 {
                return Err(unsupported(format!(
                    "vertex attribute {location} format {} does not match {value:?}",
                    a.format
                )));
            }
            if count != value.1 {
                self.fetch_widths.insert(location, (count, value.1));
            }
        }
        if stage == Fragment && !input {
            let f = *g
                .colors
                .get(location as usize)
                .ok_or_else(|| unsupported(format!("no color attachment {location}")))?;
            if format(f, false)?.0 != value.0.kind {
                return Err(unsupported(format!(
                    "fragment output {location} mismatches color format {f}"
                )));
            }
        }
        let map = if input {
            &mut self.inputs
        } else {
            &mut self.outputs
        };
        if map.insert(location, value).is_some() {
            return Err(invalid("duplicate stage location"));
        }
        Ok(())
    }
}

pub(super) fn reflect(module: &Module, g: Option<&GraphicsState>) -> Result<Interface, Failure> {
    let ep = &module.entry_points[0];
    let mut io = Interface::default();
    for a in &ep.function.arguments {
        io.field(module, g, true, a.ty, a.binding.as_ref())?;
    }
    if let Some(r) = &ep.function.result {
        io.field(module, g, false, r.ty, r.binding.as_ref())?;
    }
    if ep.stage == naga::ShaderStage::Vertex && !io.position {
        return Err(unsupported("rasterizing vertex needs Position"));
    }
    Ok(io)
}

pub(super) fn link(vertex: &Interface, fragment: &Interface) -> Result<(), Failure> {
    // Naga emits matching user locations for the two stages. The fragment
    // declaration selects interpolation, including flat and no-perspective.
    for (location, value) in &fragment.inputs {
        if vertex.outputs.get(location) != Some(value) {
            return Err(unsupported(format!(
                "varying location {location} needs {value:?}, vertex provides {:?}",
                vertex.outputs.get(location)
            )));
        }
    }
    Ok(())
}
