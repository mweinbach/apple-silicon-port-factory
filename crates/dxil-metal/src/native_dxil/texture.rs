//! Textures and size queries. Keep sampler identity dynamic even for
//! static samplers. The runtime stores bias separately from the sampler state.
//! See ResourceAccess::check_descriptor for required dispatch checks.
//! See texture/README.md for the logical 1D and physical Metal view contract.
use super::{
    bindings::{Binding, Plan, ResourceAccess, ResourceKind as Kind},
    emit::{buffer, table, value},
    invalid,
    ir::*,
    unsupported,
    verify::overload,
    Result,
};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

mod explicit;
pub(super) use explicit::check_sampling;

/// Coordinate arity, offset arity and the array axis are independent. For
/// example a 2D array takes three coordinates but only two address offsets.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    metal: &'static str,
    axes: usize,
    array: bool,
    cube: bool,
}

pub(super) fn shape(kind: Kind) -> Result<Shape> {
    let (metal, axes, array, cube) = match kind {
        // Metal's 1D types have no mip chain. The renderer supplies a single
        // row per mip. Keep DXIL arity until the final Metal argument list.
        Kind::Texture1d { .. } => ("texture2d", 1, false, false),
        Kind::Texture1dArray { .. } => ("texture2d_array", 1, true, false),
        Kind::Texture2d { .. } => ("texture2d", 2, false, false),
        Kind::Texture2dArray { .. } => ("texture2d_array", 2, true, false),
        Kind::Texture3d { .. } => ("texture3d", 3, false, false),
        Kind::TextureCube { .. } => ("texturecube", 3, false, true),
        Kind::TextureCubeArray { .. } => ("texturecube_array", 3, true, true),
        _ => return Err(invalid("expected a color texture")),
    };
    Ok(Shape {
        metal,
        axes,
        array,
        cube,
    })
}

fn component(kind: Kind) -> Result<(Scalar, &'static str)> {
    Ok(match kind.texture_component() {
        Some(4) => (Scalar::U32, "int"),
        Some(5) => (Scalar::U32, "uint"),
        Some(9 | 13 | 14) => (Scalar::F32, "float"),
        _ => return Err(invalid("expected a color texture")),
    })
}

pub(super) fn dimension_mask(r: &ResourceAccess) -> u32 {
    let Ok(s) = shape(r.kind) else { return 1 };
    // Cube dimensions describe a face. Array size follows the spatial
    // extents, including in y for a 1D array. SRV level count is always w.
    let extents = if s.cube { 2 } else { s.axes } + usize::from(s.array);
    ((1 << extents) - 1) | (u32::from(r.class == Class::Srv) << 3)
}

fn absent(ir: &Shader, id: Id) -> Result<()> {
    if ir.undef(id) {
        Ok(())
    } else {
        Err(invalid(format!(
            "unexpected coordinate, offset or mip %{id}"
        )))
    }
}

impl Shape {
    /// Supply the synthetic row only after checking all logical operands.
    /// Sample at its center even with linear filtering and V border mode.
    /// Integer coordinates, offsets and both derivatives use zero for Y.
    fn spatial(self, ty: &str, values: &str, row: &str) -> String {
        if self.axes == 1 {
            format!("{ty}2({values}, {row})")
        } else {
            format!("{ty}{}({values})", self.axes)
        }
    }

    fn sample_offset(self, offsets: &[i32]) -> String {
        let values = offsets
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        self.spatial("int", &values, "0")
    }

    pub(super) fn coordinates(self, ir: &Shader, ids: &[Id]) -> Result<()> {
        let count = self.axes + usize::from(self.array);
        if count > ids.len() {
            return Err(invalid("missing texture coordinate"));
        }
        for &id in &ids[..count] {
            ir.defined(id)?;
        }
        for &id in &ids[count..] {
            absent(ir, id)?;
        }
        Ok(())
    }

    pub(super) fn offsets(self, ir: &Shader, ids: &[Id]) -> Result<Vec<i32>> {
        let count = if self.cube { 0 } else { self.axes };
        if count > ids.len() {
            return Err(invalid("missing texture offset"));
        }
        for &id in &ids[count..] {
            absent(ir, id)?;
        }
        if ids[..count].iter().all(|&id| ir.undef(id)) {
            return Ok(vec![0; count]);
        }
        ids[..count]
            .iter()
            .map(|&id| {
                if matches!(ir.value(id)?.data, Data::Result) {
                    return Err(unsupported("dynamic texture offset"));
                }
                let n = ir.uint(id)? as i32;
                if !(-8..=7).contains(&n) {
                    return Err(unsupported(format!(
                        "texture offset {n} outside Metal range"
                    )));
                }
                Ok(n)
            })
            .collect()
    }

    /// MSL argument list for verified sample coordinates. Array expressions
    /// refer to the non-null descriptor as `t.tex` in the enclosing scope.
    pub(super) fn sample_coords(self, ir: &Shader, ids: &[Id]) -> Result<String> {
        let coords = ids[..self.axes]
            .iter()
            .map(|&id| value(ir, id))
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        let mut args = self.spatial("float", &coords, "0.5f");
        if self.array {
            // D3D rounds a floating array index to nearest-even and clamps
            // to the view. Texel loads use integer indices without this clamp.
            let layer = value(ir, ids[self.axes])?;
            write!(
                args,
                ", uint(min(pf_max(0.0f, rint({layer})), float(t.tex.get_array_size() - 1u)))"
            )
            .unwrap();
        }
        Ok(args)
    }

    fn texel_coords(self, ir: &Shader, ids: &[Id], offsets: &[i32]) -> Result<String> {
        let coords = ids[..self.axes]
            .iter()
            .map(|&id| value(ir, id))
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        let mut args = self.spatial("uint", &coords, "0u");
        if offsets.iter().any(|&x| x != 0) {
            let delta = offsets
                .iter()
                .map(|&x| format!("{}u", x as u32))
                .collect::<Vec<_>>()
                .join(", ");
            write!(args, " + {}", self.spatial("uint", &delta, "0u")).unwrap();
        }
        if self.array {
            write!(args, ", {}", value(ir, ids[self.axes])?).unwrap();
        }
        Ok(args)
    }
}

pub(super) fn verify(
    ir: &Shader,
    plan: &mut Plan,
    i: &Inst,
    op: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    use Ty::Handle as H;
    let a = &i.args;
    let handle = |id: Id| {
        plan.handles
            .get(&id)
            .copied()
            .ok_or_else(|| invalid(format!("unresolved handle %{id}")))
    };
    let n = handle(*a.first().ok_or_else(|| invalid("missing handle"))?)?;
    let r = &plan.access[n];
    let srv = r.class == Class::Srv;
    match op {
        // Graphics validates the stage before forwarding implicit LOD (60, 61, 64).
        64 if !matches!(r.kind, Kind::Texture1d { .. } | Kind::Texture1dArray { .. }) => {
            return Err(unsupported("implicit SampleCmp outside 1D textures"));
        }
        63..=65 => return explicit::verify(ir, plan, i, op, signature),
        60..=62 | 73 => {
            let s = shape(r.kind)?;
            let scalar = component(r.kind)?.0;
            if op != 73 {
                if scalar != Scalar::F32 {
                    return Err(unsupported("integer texture sampling"));
                }
                let (family, len) = match op {
                    60 => ("sample.f32", 10),
                    61 => ("sampleBias.f32", 11),
                    _ => ("sampleLevel.f32", 10),
                };
                let params = [
                    H, H, FLOAT, FLOAT, FLOAT, FLOAT, UINT, UINT, UINT, FLOAT, FLOAT,
                ];
                signature(family, Ty::Resource(scalar), &params[..len])?;
                if op != 60 {
                    ir.defined(a[9])?; // bias or explicit level
                }
                if op != 62 && !ir.undef(a[len - 1]) {
                    ir.defined(a[len - 1])?; // optional instruction LOD clamp
                    if s.axes == 1 {
                        return Err(unsupported("1D sample with per-sample LOD clamp"));
                    }
                }
                s.offsets(ir, &a[6..9])?;
            } else {
                if s.axes == 1 {
                    return Err(invalid("gather on a 1D texture"));
                }
                if s.axes == 3 && !s.cube {
                    return Err(invalid("gather on a volume"));
                }
                signature(
                    &format!("textureGather.{}", overload(Ty::Scalar(scalar))?.1),
                    Ty::Resource(scalar),
                    &[H, H, FLOAT, FLOAT, FLOAT, FLOAT, UINT, UINT, UINT],
                )?;
                if ir.uint(a[8])? > 3 {
                    return Err(invalid("gather channel"));
                }
                s.offsets(ir, &a[6..8])?;
            }
            let sampler = handle(a[1])?;
            if !srv || plan.access[sampler].kind != Kind::Sampler {
                return Err(invalid("sampling requires an SRV and sampler"));
            }
            // Implicit Sample and SampleBias check quad convergence once
            // the whole binding plan is known. Keep the gather restriction.
            if ir.graphics.is_some()
                && op == 73
                && (r.nonuniform || plan.access[sampler].nonuniform)
            {
                return Err(unsupported("nonuniform sampling with implicit derivatives"));
            }
            s.coordinates(ir, &a[2..6])?;
            plan.access[n].read = true;
            plan.access[n].sampled = true;
            plan.access[sampler].read = true;
        }
        66 => {
            let s = shape(r.kind)?;
            if s.cube {
                return Err(invalid("texel load from cube"));
            }
            let scalar = component(r.kind)?.0;
            signature(
                &format!("textureLoad.{}", overload(Ty::Scalar(scalar))?.1),
                Ty::Resource(scalar),
                &[H, UINT, UINT, UINT, UINT, UINT, UINT, UINT],
            )?;
            s.coordinates(ir, &a[2..5])?;
            if srv {
                ir.defined(a[1])?;
                s.offsets(ir, &a[5..8])?;
            } else {
                absent(ir, a[1])?;
                for &id in &a[5..8] {
                    absent(ir, id)?;
                }
            }
            plan.access[n].read = true;
            plan.access[n].texel_load = true;
        }
        67 => {
            let s = shape(r.kind)?;
            let t = Ty::Scalar(component(r.kind)?.0);
            signature(
                &format!("textureStore.{}", overload(t)?.1),
                Ty::Void,
                &[H, UINT, UINT, UINT, t, t, t, t, BYTE],
            )?;
            if r.class != Class::Uav || s.cube {
                return Err(invalid("texture store requires UAV"));
            }
            s.coordinates(ir, &a[1..4])?;
            if ir.uint(a[8])? != 15 {
                return Err(unsupported("partial texture store"));
            }
            for &id in &a[4..8] {
                ir.defined(id)?;
            }
            plan.access[n].write = true;
        }
        72 => {
            signature("getDimensions", Ty::Dimensions, &[H, UINT])?;
            if matches!(
                r.kind,
                Kind::Raw | Kind::Structured { .. } | Kind::TypedBuffer { .. }
            ) {
                absent(ir, a[1])?;
                if !matches!(
                    plan.access[n].binding,
                    Binding::Table { .. } | Binding::Heap { .. }
                ) {
                    return Err(unsupported("GetDimensions on an unsized root address"));
                }
            } else {
                shape(r.kind)?;
                if srv {
                    ir.defined(a[1])?;
                } else if !ir.undef(a[1]) && ir.uint(a[1])? != 0 {
                    return Err(invalid("mip on UAV dimensions"));
                }
            }
            plan.access[n].read = true;
        }
        _ => return Err(invalid("unknown texture operation")),
    }
    Ok(())
}

pub(super) fn descriptor(r: &ResourceAccess) -> Result<String> {
    if r.comparison {
        return explicit::depth_descriptor(r);
    }
    let access = if r.sampled {
        "sample"
    } else if r.write && (r.texel_load || r.atomic) {
        "read_write"
    } else if r.write {
        "write"
    } else {
        "read"
    };
    descriptor_mode(r, access)
}

fn descriptor_mode(r: &ResourceAccess, access: &str) -> Result<String> {
    let (_, component) = component(r.kind)?;
    let coherence = if r.globally_coherent { ", memory_coherence_device" } else { "" };
    table(
        r,
        &format!(
            "PFTexture<{}<{component}, access::{access}{coherence}>>",
            shape(r.kind)?.metal
        ),
    )
}

pub(super) fn emit(s: &mut String, ir: &Shader, plan: &Plan, i: &Inst, op: u32) -> Result<()> {
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    let resource = |j: usize| &plan.access[plan.handles[&a[j]]];
    let r = resource(0);
    if r.atomic && matches!(op, 66 | 67) {
        return super::memory::atomic::texture::load_store(s, ir, i, r, op);
    }
    let srv = r.class == Class::Srv;
    writeln!(s, "  {{ // {} dx.op {op}", i.loc).unwrap();
    if op == 72 && matches!(r.kind, Kind::Raw | Kind::Structured { .. }) {
        buffer(s, r)?;
        let stride = match r.kind {
            Kind::Structured { stride } => stride,
            _ => 1,
        };
        writeln!(
            s,
            "    v{}.x = p != nullptr ? uint(size) / {stride}u : 0u;\n  }}",
            i.result.unwrap()
        )
        .unwrap();
        return Ok(());
    }
    let dim = shape(r.kind)?;
    let (scalar, elem) = component(r.kind)?;
    let vector = if scalar == Scalar::U32 {
        "uint4"
    } else {
        "float4"
    };
    let read_write = r.needs_texture_read_write(&plan.access);
    let slot = if read_write {
        descriptor_mode(r, "read_write")?
    } else {
        descriptor(r)?
    };
    writeln!(s, "    constant auto& t = {slot};").unwrap();
    if let Some(id) = i.result {
        writeln!(
            s,
            "    v{id} = {}(0);",
            if op == 72 { "uint4" } else { vector }
        )
        .unwrap();
    }
    writeln!(s, "    if (!is_null_texture(t.tex)) {{").unwrap();
    match op {
        63..=65 => explicit::emit(s, ir, plan, i, op)?,
        60..=62 | 73 => {
            writeln!(
                s,
                "      constant auto& smp = {};",
                table(resource(1), "PFSampler")?
            )
            .unwrap();
            let mut args = dim.sample_coords(ir, &a[2..6])?;
            let end = if op == 73 { 8 } else { 9 };
            let offset = dim.offsets(ir, &a[6..end])?;
            if op == 62 {
                writeln!(
                    s,
                    "      float lod = {} + as_type<float>(uint(smp.meta));",
                    v(9)?
                )
                .unwrap();
                args.push_str(", level(lod)");
            } else if matches!(op, 60 | 61) {
                args.push_str(", bias(as_type<float>(uint(smp.meta))");
                if op == 61 {
                    write!(args, " + {}", v(9)?).unwrap();
                }
                args.push(')');
                // This clamp is view-relative. Descriptor validation rejects
                // resource clamps that need the missing MostDetailedMip.
                let clamp = a.len() - 1;
                if !ir.undef(a[clamp]) {
                    write!(args, ", min_lod_clamp({})", v(clamp)?).unwrap();
                }
            }
            if !dim.cube {
                write!(args, ", {}", dim.sample_offset(&offset)).unwrap();
            }
            let method = if op == 73 {
                let channel = ["x", "y", "z", "w"][ir.uint(a[8])? as usize];
                write!(args, ", component::{channel}").unwrap();
                "gather"
            } else {
                "sample"
            };
            let id = i.result.unwrap();
            if r.comparison {
                writeln!(s, "      v{id}.x = t.tex.sample(smp.state, {args});").unwrap();
            } else {
                writeln!(
                    s,
                    "      v{id} = as_type<{vector}>(t.tex.{method}(smp.state, {args}));"
                )
                .unwrap();
            }
        }
        66 => {
            let offsets = dim.offsets(ir, &a[5..8])?;
            let coords = dim.texel_coords(ir, &a[2..5], &offsets)?;
            let mip = if srv {
                format!(", {}", v(1)?)
            } else {
                String::new()
            };
            // Native out-of-range reads preserve absent-channel defaults
            // (notably alpha) and the view's component mapping.
            let id = i.result.unwrap();
            if r.comparison {
                writeln!(s, "      v{id}.x = t.tex.read({coords}{mip});").unwrap();
            } else {
                writeln!(
                    s,
                    "      v{id} = as_type<{vector}>(t.tex.read({coords}{mip}));"
                )
                .unwrap();
            }
        }
        67 => {
            let coords = dim.texel_coords(ir, &a[1..4], &[])?;
            let data = (4..8).map(v).collect::<Result<Vec<_>>>()?.join(", ");
            writeln!(
                s,
                "      t.tex.write(as_type<{elem}4>({vector}({data})), {coords});"
            )
            .unwrap();
            if read_write {
                writeln!(s, "      t.tex.fence();").unwrap();
            }
        }
        72 => {
            let id = i.result.unwrap();
            let level = if srv {
                writeln!(s,"      uint mip = {};\n      v{id}.w = t.tex.get_num_mip_levels();\n      if (mip < v{id}.w) {{",v(1)?).unwrap();
                "mip"
            } else {
                ""
            };
            if dim.axes == 1 {
                writeln!(s, "      v{id}.x = t.tex.get_width({level});").unwrap();
            } else {
                writeln!(
                    s,
                    "      v{id}.xy = uint2(t.tex.get_width({level}), t.tex.get_height({level}));"
                )
                .unwrap();
            }
            if dim.array {
                let lane = if dim.axes == 1 { 'y' } else { 'z' };
                writeln!(s, "      v{id}.{lane} = t.tex.get_array_size();").unwrap();
            } else if dim.axes == 3 && !dim.cube {
                writeln!(s, "      v{id}.z = t.tex.get_depth({level});").unwrap();
            }
            if srv {
                writeln!(s, "      }}").unwrap();
            }
        }
        _ => return Err(invalid("unknown texture emission")),
    }
    s.push_str("    }\n  }\n");
    Ok(())
}
