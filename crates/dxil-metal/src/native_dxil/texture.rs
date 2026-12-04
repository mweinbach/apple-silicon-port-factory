//! Ordinary color textures and size queries. Keep sampler identity dynamic
//! even for static samplers. The runtime creates their states and stores bias
//! separately in the descriptor. See ResourceAccess::check_descriptor.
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

fn component(kind: Kind) -> Result<(Scalar, &'static str)> {
    Ok(match kind {
        Kind::Texture2d { component: 4 } => (Scalar::U32, "int"),
        Kind::Texture2d { component: 5 } => (Scalar::U32, "uint"),
        Kind::Texture2d {
            component: 9 | 13 | 14,
        } => (Scalar::F32, "float"),
        _ => return Err(invalid("expected a color texture")),
    })
}

pub(super) fn dimension_mask(r: &ResourceAccess) -> u32 {
    match r.kind {
        Kind::Texture2d { .. } if r.class == Class::Srv => 0b1011,
        Kind::Texture2d { .. } => 0b0011,
        _ => 1,
    }
}

pub(super) fn offset(ir: &Shader, ids: &[Id]) -> Result<[i32; 2]> {
    if !ir.undef(ids[2]) || ir.undef(ids[0]) != ir.undef(ids[1]) {
        return Err(invalid("expected zero or two offset components"));
    }
    if ir.undef(ids[0]) {
        return Ok([0, 0]);
    }
    let get = |id| {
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
    };
    Ok([get(ids[0])?, get(ids[1])?])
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
    let r = &ir.resources[n];
    let srv = r.class == Class::Srv;
    let absent = |id| {
        if ir.undef(id) {
            Ok(())
        } else {
            Err(invalid(format!(
                "unexpected coordinate, offset or mip %{id}"
            )))
        }
    };
    match op {
        62 => {
            signature(
                "sampleLevel.f32",
                Ty::Resource(Scalar::F32),
                &[H, H, FLOAT, FLOAT, FLOAT, FLOAT, UINT, UINT, UINT, FLOAT],
            )?;
            let sampler = handle(a[1])?;
            if !srv
                || component(r.kind)?.0 != Scalar::F32
                || ir.resources[sampler].kind != Kind::Sampler
            {
                return Err(unsupported(
                    "sampleLevel requires a float SRV and ordinary sampler",
                ));
            }
            for j in [2, 3, 9] {
                ir.defined(a[j])?;
            }
            absent(a[4])?;
            absent(a[5])?;
            offset(ir, &a[6..9])?;
            plan.access[n].read = true;
            plan.access[n].sampled = true;
            plan.access[sampler].read = true;
        }
        66 => {
            let (scalar, _) = component(r.kind)?;
            let suffix = overload(Ty::Scalar(scalar))?.1;
            signature(
                &format!("textureLoad.{suffix}"),
                Ty::Resource(scalar),
                &[H, UINT, UINT, UINT, UINT, UINT, UINT, UINT],
            )?;
            ir.defined(a[2])?;
            ir.defined(a[3])?;
            absent(a[4])?;
            if srv {
                ir.defined(a[1])?;
                offset(ir, &a[5..8])?;
            } else {
                absent(a[1])?;
                for &id in &a[5..8] {
                    absent(id)?;
                }
            }
            plan.access[n].read = true;
            plan.access[n].texel_load = true;
        }
        67 => {
            let (scalar, _) = component(r.kind)?;
            let t = Ty::Scalar(scalar);
            signature(
                &format!("textureStore.{}", overload(t)?.1),
                Ty::Void,
                &[H, UINT, UINT, UINT, t, t, t, t, BYTE],
            )?;
            if r.class != Class::Uav {
                return Err(invalid("texture store requires UAV"));
            }
            ir.defined(a[1])?;
            ir.defined(a[2])?;
            absent(a[3])?;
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
            match r.kind {
                Kind::Raw | Kind::Structured { .. } | Kind::TypedBuffer { .. } => {
                    absent(a[1])?;
                    if !matches!(plan.access[n].binding, Binding::Table { .. }) {
                        return Err(unsupported("GetDimensions on an unsized root address"));
                    }
                }
                Kind::Texture2d { .. } if srv => ir.defined(a[1])?,
                Kind::Texture2d { .. } => {
                    if !ir.undef(a[1]) && ir.uint(a[1])? != 0 {
                        return Err(invalid("mip on UAV dimensions"));
                    }
                }
                _ => return Err(invalid("GetDimensions resource type")),
            }
            plan.access[n].read = true;
        }
        _ => return Err(invalid("unknown texture operation")),
    }
    Ok(())
}

pub(super) fn descriptor(r: &ResourceAccess) -> Result<String> {
    let (_, component) = component(r.kind)?;
    let access = if r.sampled {
        "sample"
    } else if r.write && r.texel_load {
        "read_write"
    } else if r.write {
        "write"
    } else {
        "read"
    };
    table(
        r,
        &format!("PFTexture<texture2d<{component}, access::{access}>>"),
    )
}

pub(super) fn emit(s: &mut String, ir: &Shader, plan: &Plan, i: &Inst, op: u32) -> Result<()> {
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    let resource = |j: usize| &plan.access[plan.handles[&a[j]]];
    let r = resource(0);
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
    let (scalar, elem) = component(r.kind)?;
    let vector = if scalar == Scalar::U32 {
        "uint4"
    } else {
        "float4"
    };
    writeln!(s, "    constant auto& t = {};", descriptor(r)?).unwrap();
    if let Some(id) = i.result {
        // A genuinely null descriptor has no format defaults or dimensions.
        writeln!(
            s,
            "    v{id} = {}(0);",
            if op == 72 { "uint4" } else { vector }
        )
        .unwrap();
    }
    writeln!(s, "    if (!is_null_texture(t.tex)) {{").unwrap();
    match op {
        62 => {
            let [x, y] = offset(ir, &a[6..9])?;
            writeln!(
                s,
                "      constant auto& smp = {};",
                table(resource(1), "PFSampler")?
            )
            .unwrap();
            writeln!(
                s,
                "      float lod = {} + as_type<float>(uint(smp.meta));",
                v(9)?
            )
            .unwrap();
            writeln!(
                s,
                "      v{} = t.tex.sample(smp.state, float2({}, {}), level(lod), int2({x}, {y}));",
                i.result.unwrap(),
                v(2)?,
                v(3)?
            )
            .unwrap();
        }
        66 => {
            let [x, y] = offset(ir, &a[5..8])?;
            let mip = if srv {
                format!(", {}", v(1)?)
            } else {
                String::new()
            };
            // Native out-of-range reads preserve absent-channel defaults
            // (notably alpha) and the view's component mapping.
            writeln!(
                s,
                "      uint2 xy = uint2({}, {}) + uint2({}u, {}u);",
                v(2)?,
                v(3)?,
                x as u32,
                y as u32
            )
            .unwrap();
            writeln!(
                s,
                "      v{} = as_type<{vector}>(t.tex.read(xy{mip}));",
                i.result.unwrap()
            )
            .unwrap();
        }
        67 => {
            let data = (4..8).map(v).collect::<Result<Vec<_>>>()?.join(", ");
            writeln!(
                s,
                "      t.tex.write(as_type<{elem}4>({vector}({data})), uint2({}, {}));",
                v(1)?,
                v(2)?
            )
            .unwrap();
            if r.texel_load {
                writeln!(s, "      t.tex.fence();").unwrap();
            }
        }
        72 => {
            let id = i.result.unwrap();
            if srv {
                writeln!(s,"      uint mip = {};\n      v{id}.w = t.tex.get_num_mip_levels();\n      if (mip < v{id}.w) v{id}.xy = uint2(t.tex.get_width(mip), t.tex.get_height(mip));",v(1)?).unwrap();
            } else {
                writeln!(
                    s,
                    "      v{id}.xy = uint2(t.tex.get_width(), t.tex.get_height());"
                )
                .unwrap();
            }
        }
        _ => return Err(invalid("unknown texture emission")),
    }
    s.push_str("    }\n  }\n");
    Ok(())
}
