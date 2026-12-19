//! Textures and size queries. Keep sampler identity dynamic even for
//! static samplers. The runtime stores bias separately from the sampler state.
//! See ResourceAccess::check_descriptor for required dispatch checks.
//! See texture/README.md for the logical 1D and physical Metal view contract.
//! See texture/GATHER.md for programmable offsets, the snap rule and replay.
use super::{
    bindings::{Binding, Plan, ResourceAccess, ResourceKind as Kind, SamplerLod},
    emit::{bound_buffer, table, value},
    invalid,
    ir::*,
    unsupported,
    verify::overload,
    Result,
};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

mod color;
mod explicit;
pub(super) use color::GradientColor;
mod load_groups;
mod updates;
pub(super) use updates::Updates;
mod sample_guards;
pub(super) use load_groups::{capped_mips, LoadGroups, ReadAxis};
pub(super) use sample_guards::SampleGuards;
mod gather;
mod lod;
pub(super) use explicit::check_sampling;
pub(super) use gather::{
    coord as gather_coord, declarations as gather_declarations, plan_gather_snap,
};
pub(super) use lod::{
    array_fallbacks, direct_fallback, paired_guard, paired_sample, shared_filters,
    shared_gradients, shared_levels, shared_zero_lod, LevelCalls,
};

pub(super) fn fixed_uav_2d(r: &ResourceAccess) -> bool {
    r.class == Class::Uav
        && matches!(r.kind, Kind::Texture2d { .. })
        && matches!(r.binding, Binding::Table { .. })
        && r.count == Some(1)
        && r.index_value.is_none()
        && r.root_index.is_none()
        && r.mip_guard.is_none()
        && r.inactive.is_none()
        && !r.guarded_index()
        && !r.nonuniform
        && !r.comparison
        && !r.atomic
        && !r.raster_ordered
        && !r.globally_coherent
}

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
    pub(super) fn spatial_axes(self) -> usize {
        self.axes
    }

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

    pub(super) fn sample_offset(self, offsets: &[i32]) -> String {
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
    pub(super) fn sample_spatial(self, ir: &Shader, ids: &[Id]) -> Result<String> {
        let coords = ids[..self.axes]
            .iter()
            .map(|&id| value(ir, id))
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        Ok(self.spatial("float", &coords, "0.5f"))
    }

    pub(super) fn sample_coords_for(self, ir: &Shader, ids: &[Id], compat: bool) -> Result<String> {
        let mut args = self.sample_spatial(ir, ids)?;
        self.append_layer_for(&mut args, ir, ids, compat)?;
        Ok(args)
    }

    pub(super) fn sample_layer_for(self, ir: &Shader, ids: &[Id], compat: bool) -> Result<String> {
        let id = ids[self.axes];
        if compat {
            if let Ok(v) = ir.value(id) {
                let f = match (v.ty, &v.data) {
                    (FLOAT, Data::Bits(bits)) => Some(f32::from_bits(*bits as u32)),
                    (FLOAT, Data::Zero) => Some(0.0),
                    _ => None,
                };
                if let Some(f) = f {
                    if f.is_nan() || f <= 0.0 {
                        return Ok("0u".to_owned());
                    }
                    if f.is_finite() && f <= u32::MAX as f32 {
                        return Ok(format!("{}u", f.round_ties_even() as u32));
                    }
                }
            }
            let layer = value(ir, id)?;
            // Metal clamps hardware `sample`/`gather` array slices to
            // `[0, array_length - 1]`, matching MSC without querying `get_array_size()`.
            return Ok(format!("uint(fmax(0.0f, rint({layer})))"));
        }
        let layer = value(ir, id)?;
        Ok(format!(
            "uint(min(pf_max(0.0f, rint({layer})), float(t.tex.get_array_size() - 1u)))"
        ))
    }

    fn append_layer_for(
        self,
        args: &mut String,
        ir: &Shader,
        ids: &[Id],
        compat: bool,
    ) -> Result<()> {
        if self.array {
            // D3D rounds a floating array index to nearest-even and clamps
            // to the view. Texel loads use integer indices without this clamp.
            write!(args, ", {}", self.sample_layer_for(ir, ids, compat)?).unwrap();
        }
        Ok(())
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
        63..=65 => return explicit::verify(ir, plan, i, op, signature),
        73 => return gather::verify(ir, plan, i, n, signature),
        60..=62 => {
            let s = shape(r.kind)?;
            let scalar = component(r.kind)?.0;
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
            }
            s.offsets(ir, &a[6..9])?;
            let sampler = handle(a[1])?;
            if !srv || plan.access[sampler].kind != Kind::Sampler {
                return Err(invalid("sampling requires an SRV and sampler"));
            }
            // Implicit samples use the final binding plan for quad execution.
            // The separate fixed-level gather checks live in gather::verify.
            s.coordinates(ir, &a[2..6])?;
            plan.access[n].read = true;
            plan.access[n].sampled = true;
            let smp = &mut plan.access[sampler];
            smp.read = true;
            if op != 62 && !ir.undef(a[len - 1]) {
                smp.instruction_clamp = Some(true);
            }
            smp.sampler_lod = smp.sampler_lod.max(match op {
                60 => SamplerLod::ImplicitGradient,
                61 => SamplerLod::BiasedGradient,
                _ => SamplerLod::Explicit,
            });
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
    table(r, &descriptor_type(r, false)?)
}

pub(super) fn descriptor_type(r: &ResourceAccess, read_write: bool) -> Result<String> {
    if r.comparison {
        return explicit::depth_type(r);
    }
    let access = if read_write || r.write && (r.texel_load || r.atomic) {
        "read_write"
    } else if r.sampled {
        "sample"
    } else if r.write {
        "write"
    } else {
        "read"
    };
    let (_, component) = component(r.kind)?;
    let coherence = if r.globally_coherent {
        ", memory_coherence_device"
    } else {
        ""
    };
    Ok(format!(
        "PFTexture<{}<{component}, access::{access}{coherence}>>",
        shape(r.kind)?.metal
    ))
}

pub(super) fn sampler(plan: &Plan, r: &ResourceAccess) -> Result<String> {
    if plan.ordered.typed(r) {
        plan.ordered.slot(r)
    } else {
        table(r, "PFSampler")
    }
}

pub(super) fn emit(s: &mut String, ir: &Shader, plan: &Plan, i: &Inst, op: u32) -> Result<()> {
    emit_slot(s, ir, plan, i, op, None)
}

pub(super) fn emit_selected_level(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    index: &str,
) -> Result<()> {
    emit_slot(s, ir, plan, i, 62, Some(index))
}

fn emit_load(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    r: &ResourceAccess,
    vector: &str,
) -> Result<()> {
    let a = &i.args;
    let dim = shape(r.kind)?;
    let srv = r.class == Class::Srv;
    let offsets = dim.offsets(ir, &a[5..8])?;
    let coords = dim.texel_coords(ir, &a[2..5], &offsets)?;
    let mip = if srv {
        format!(", {}", value(ir, a[1])?)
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
    Ok(())
}

fn texel_vector(kind: Kind) -> Result<&'static str> {
    Ok(if component(kind)?.0 == Scalar::U32 {
        "uint4"
    } else {
        "float4"
    })
}

fn emit_store(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    r: &ResourceAccess,
    vector: &str,
    read_write: bool,
) -> Result<()> {
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    let dim = shape(r.kind)?;
    let (_, elem) = component(r.kind)?;
    let coords = dim.texel_coords(ir, &a[1..4], &[])?;
    let data = (4..8).map(v).collect::<Result<Vec<_>>>()?.join(", ");
    writeln!(
        s,
        "      t.tex.write(as_type<{elem}4>({vector}({data})), {coords});"
    )
    .unwrap();
    if read_write && !plan.terminal_texture_writes.contains(&i.loc) {
        writeln!(s, "      t.tex.fence();").unwrap();
    }
    Ok(())
}

fn emit_slot(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    op: u32,
    selected: Option<&str>,
) -> Result<()> {
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    let resource = |j: usize| &plan.access[plan.handles[&a[j]]];
    let r = resource(0);
    if r.atomic && matches!(op, 66 | 67) {
        return super::memory::atomic::texture::load_store(s, ir, i, r, op);
    }
    let srv = r.class == Class::Srv;
    writeln!(s, "  {{ // {} dx.op {op}", i.loc).unwrap();
    if op == 72 {
        let id = i.result.unwrap();
        if let Some(&base) = plan.mip_extents.get(&id) {
            if plan.capped_mips.contains(&id) {
                if plan.prepared_spans && r.guarded_texture {
                    // Capped against this same view. The walk proved that even its
                    // last shift leaves at least one texel on both axes. For an
                    // explicit null, the zero base shifted by zero stays zero.
                    writeln!(
                        s,
                        "    uint mip = {};\n    v{id} = uint4(v{base}.xy >> mip, 0u, v{base}.w);\n  }}",
                        v(1)?
                    )
                    .unwrap();
                    return Ok(());
                }
                // A 2D view has at most 16 levels (32768 down to 1).
                // The proven cap bounds the shift by 15, even for an
                // empty view where the cap, base and floor are all zero.
                writeln!(
                    s,
                    "    uint mip = {};
    uint2 floor_size = uint2(uint(v{base}.w != 0u));
    v{id} = uint4(max(floor_size, v{base}.xy >> mip), 0u, v{base}.w);
  }}",
                    v(1)?
                )
                .unwrap();
                return Ok(());
            }
            // The base is the view's own level zero. Halve each dimension
            // with floor and clamp to one. An invalid level keeps the view
            // count but returns zero sizes. A written null has no levels.
            // Bound the shift separately, since select evaluates both arms.
            writeln!(
                s,
                "    uint mip = {};
    uint2 extent = max(uint2(1u), v{base}.xy >> min(mip, 31u));
    v{id} = uint4(select(uint2(0u), extent, bool2(mip < v{base}.w)), 0u, v{base}.w);
  }}",
                v(1)?
            )
            .unwrap();
            return Ok(());
        }
    }
    if op == 72 && matches!(r.kind, Kind::Raw | Kind::Structured { .. }) {
        bound_buffer(s, plan, r)?;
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
    let vector = texel_vector(r.kind)?;
    let read_write = r.needs_texture_read_write_for(&plan.access, plan.compat && !plan.ordered.typed(r));
    let slot = if r.guarded_texture {
        // Only the checked site may select a typed slot. This also covers
        // size queries and repeated uses of the same handle in a loop.
        format!(
            "*reinterpret_cast<constant {}*>(pf_texture_slot)",
            descriptor_type(r, false)?
        )
    } else if plan.ordered.typed(r) {
        plan.ordered.slot(r)?
    } else if let Some(index) = selected {
        let Binding::Table { offset, .. } = r.binding else {
            return Err(invalid("selected sample requires a descriptor table"));
        };
        super::arrays::table_slot(offset, &descriptor_type(r, false)?, index)
    } else {
        table(r, &descriptor_type(r, read_write)?)?
    };
    if let Some(guard) = r.mip_guard {
        if op != 62 {
            return Err(invalid("mip projection requires SampleLevel"));
        }
        super::mip::check_sample(s, &v(9)?, guard.level, plan.compat);
        writeln!(
            s,
            "    constant auto& t = pf_project ? pf_mips->views[pf_level] : {slot};"
        )
        .unwrap();
    } else {
        writeln!(s, "    constant auto& t = {slot};").unwrap();
    }
    if op == 62 && selected.is_none() && plan.level_calls.emit(s, ir, plan, i)? {
        s.push_str("  }\n");
        return Ok(());
    }
    let shared_guard = plan.sample_guards.contains(i);
    if shared_guard {
        if !matches!(op, 62 | 63) || r.mip_guard.is_some() || vector != "float4" {
            return Err(invalid("unexpected shared null check"));
        }
    } else {
        if let Some(id) = i.result {
            writeln!(
                s,
                "    v{id} = {}(0);",
                if op == 72 {
                    "uint4"
                } else if let Some(color) = plan.sample_components.get(&id) {
                    color.msl()
                } else {
                    vector
                }
            )
            .unwrap();
        }
        let spec_non_null = plan.function_constants
            && selected.is_none()
            && !r.guarded_index()
            && !r.guarded_heap()
            && (plan.compat_fast || (r.count == Some(1) && r.index_value.is_none()));
        if spec_non_null {
            let fc = super::PF_SPEC_FLAGS_FC_NAME;
            let bit = super::PF_SPEC_ALL_NON_NULL;
            let nn = super::PF_SPEC_NON_NULL_FC_NAME;
            let kn = super::PF_SPEC_NULL_FC_NAME;
            let idx = super::emit::structured_words::spec_access_bit(plan, r);
            let known_non_null = match (r.inactive, idx) {
                (Some(g), Some(i)) => format!(
                    "(({fc} & {bit}u) != 0u && !pf_exclude{}) || (({nn} & (1ul << {i})) != 0ul && !pf_exclude{})",
                    g.group, g.group
                ),
                (Some(g), None) => format!("(({fc} & {bit}u) != 0u && !pf_exclude{})", g.group),
                (None, Some(i)) => format!("({fc} & {bit}u) != 0u || ({nn} & (1ul << {i})) != 0ul"),
                (None, None) => format!("({fc} & {bit}u) != 0u"),
            };
            if let Some(i) = idx {
                writeln!(
                    s,
                    "    if (({kn} & (1ul << {i})) == 0ul && ({known_non_null} || !is_null_texture(t.tex))) {{"
                )
                .unwrap();
            } else {
                writeln!(s, "    if ({known_non_null} || !is_null_texture(t.tex)) {{").unwrap();
            }
        } else {
            writeln!(s, "    if (!is_null_texture(t.tex)) {{").unwrap();
        }
    }
    match op {
        63..=65 => explicit::emit(s, ir, plan, i, op)?,
        73 => gather::emit(s, ir, plan, i, dim, vector)?,
        60..=62 => {
            if !shared_guard {
                writeln!(
                    s,
                    "      constant auto& smp = {};",
                    sampler(plan, resource(1))?
                )
                .unwrap();
            }
            if let Some((id, leader)) = i
                .result
                .and_then(|id| plan.array_levels.fallback(id).map(|leader| (id, leader)))
            {
                let pos = dim.sample_spatial(ir, &a[2..6])?;
                let layer = dim.sample_layer_for(ir, &a[2..6], plan.compat)?;
                writeln!(
                    s,
                    "      v{id} = pf_array_slow{leader}(t, smp, {pos}, {layer});"
                )
                .unwrap();
            } else if op == 62 {
                let mut level = format!("{} + pf_bias", v(9)?);
                if r.mip_guard.is_some() {
                    level = format!("pf_project ? 0.0f : {level}");
                }
                lod::emit(s, ir, i, plan, None, lod::Operation::Level(level), None)?;
            } else {
                let bias = (op == 61).then(|| v(9)).transpose()?;
                let last = a.len() - 1;
                let minimum = (!ir.undef(a[last])).then(|| v(last)).transpose()?;
                lod::emit(
                    s,
                    ir,
                    i,
                    plan,
                    None,
                    lod::Operation::Implicit { bias },
                    minimum,
                )?;
            }
        }
        66 => emit_load(s, ir, i, r, vector)?,
        67 => emit_store(s, ir, plan, i, r, vector, read_write)?,
        72 if i.result.is_some_and(|id| plan.mip_bases.contains(&id)) => {
            if !srv || !matches!(r.kind, Kind::Texture2d { .. }) || ir.uint(a[1])? != 0 {
                return Err(invalid("invalid level-zero dimension producer"));
            }
            // The surrounding null check dominates all three member calls.
            // Query the base of the bound view directly (MSL section 6.13).
            // The companion rejects zero levels for every live view. Keep
            // the ordinary select for every site outside that proof.
            let id = i.result.unwrap();
            let extent = if plan.prepared_sizes && r.guarded_texture {
                "base".to_owned()
            } else {
                format!("select(uint2(0u), base, bool2(v{id}.w != 0u))")
            };
            let dimensions = if plan.prepared_spans && r.guarded_texture {
                "t.tex.get_width()"
            } else {
                "t.tex.get_width(), t.tex.get_height()"
            };
            writeln!(
                s,
                "      v{id}.w = t.tex.get_num_mip_levels();
      uint2 base = uint2({dimensions});
      v{id}.xy = {extent};"
            )
            .unwrap();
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
    if !shared_guard {
        s.push_str("    }\n");
    }
    s.push_str("  }\n");
    Ok(())
}
