//! Native DispatchRays links the resolved state once. Export aliases and
//! local-root associations belong to the renderer. DXIL semantics, traversal
//! and record selection belong to the shared shader compiler.
mod link;
mod status;

use super::pipeline::*;
use dxil_metal::{dxbc::ProgramKind, native_dxil::ray, Error, RootSignature};
pub(crate) use link::{Link, Runtime};
pub(crate) use status::{Completion, DispatchCheck, Pending, Status};
use std::collections::HashMap;

fn export(shader: &ShaderExport) -> ray::Export<'_> {
    ray::Export {
        dxil: &shader.dxil,
        entry: &shader.target_name,
    }
}

fn member<'a>(
    desc: &'a StateObjectDesc,
    name: Option<&str>,
    want: ProgramKind,
) -> Result<Option<ray::Export<'a>>, String> {
    let Some(name) = name else { return Ok(None) };
    let shader = desc
        .exports
        .get(name)
        .ok_or_else(|| format!("unresolved {want:?} import {name:?}"))?;
    if shader.kind != want {
        return Err(format!(
            "expected {want:?} import {name:?}, found {:?}",
            shader.kind
        ));
    }
    Ok(Some(export(shader)))
}

fn group_root<'a>(
    desc: &'a StateObjectDesc,
    hg: &HitGroupDesc,
) -> Result<Option<&'a RootSignature>, String> {
    // All constituents execute with the same record bytes. Check every
    // explicit association before applying the default.
    let mut root: Option<&RootSignature> = None;
    for name in [
        Some(hg.export.as_str()),
        hg.closest_hit.as_deref(),
        hg.any_hit.as_deref(),
        hg.intersection.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(rs) = desc.export_local_rs.get(name) {
            if root.is_some_and(|r| r.desc() != rs.desc()) {
                return Err(format!(
                    "incompatible local root associations for hit group {:?}",
                    hg.export
                ));
            }
            root = Some(rs);
        }
    }
    Ok(root.or(desc.default_local_rs.as_deref()))
}

/// Deterministic view of a resolved D3D state. Recreate the same shader
/// identifiers on cache hits with Pipeline::layout, without a compiler.
pub fn pipeline(desc: &StateObjectDesc) -> Result<ray::Pipeline<'_>, Error> {
    if desc.ty != STATE_OBJECT_TYPE_RAYTRACING_PIPELINE || desc.flags != 0 || desc.node_mask > 1 {
        return Err(Error::Unsupported(format!(
            "unsupported native ray state type {}, flags {:#x}, node mask {:#x}",
            desc.ty, desc.flags, desc.node_mask
        )));
    }
    records(desc).map_err(Error::InvalidInput)
}

fn records(desc: &StateObjectDesc) -> Result<ray::Pipeline<'_>, String> {
    use ProgramKind::*;
    let shader = desc
        .shader_config
        .ok_or("native ray state requires a shader configuration")?;
    let config = desc
        .pipeline_config
        .ok_or("native ray state requires a pipeline configuration")?;
    for name in desc.export_local_rs.keys() {
        if !desc.exports.contains_key(name) && !desc.hit_groups.contains_key(name) {
            return Err(format!(
                "local root association names absent export {name:?}"
            ));
        }
    }
    let mut records = vec![];
    for (name, s) in &desc.exports {
        if name != &s.export_name || desc.hit_groups.contains_key(name) {
            return Err(format!("inconsistent or duplicate ray export {name:?}"));
        }
        let program = match s.kind {
            RayGeneration => ray::Program::RayGeneration(export(s)),
            Miss => ray::Program::Miss(export(s)),
            Callable => ray::Program::Callable(export(s)),
            // Hit-stage library functions are only executable via groups.
            Intersection | AnyHit | ClosestHit => continue,
            other => return Err(format!("unsupported ray export {name:?} kind {other:?}")),
        };
        records.push(ray::Record {
            name,
            program,
            local_root: desc.local_rs_for_export(name).map(AsRef::as_ref),
        });
    }
    for (name, h) in &desc.hit_groups {
        if name != &h.export
            || !matches!(
                (h.hit_group_type, h.intersection.is_some()),
                (HIT_GROUP_TYPE_TRIANGLES, false) | (HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE, true)
            )
        {
            return Err(format!(
                "invalid hit group {name:?}, type {}, intersection {:?}",
                h.hit_group_type, h.intersection
            ));
        }
        let program = ray::Program::HitGroup {
            closest: member(desc, h.closest_hit.as_deref(), ClosestHit)?,
            any: member(desc, h.any_hit.as_deref(), AnyHit)?,
            intersection: member(desc, h.intersection.as_deref(), Intersection)?,
        };
        records.push(ray::Record {
            name,
            program,
            local_root: group_root(desc, h)?,
        });
    }
    Ok(ray::Pipeline {
        global_root: desc.global_rs.as_deref(),
        max_payload_bytes: shader.MaxPayloadSizeInBytes,
        max_attribute_bytes: shader.MaxAttributeSizeInBytes,
        max_trace_depth: config.MaxTraceRecursionDepth,
        flags: config.Flags,
        records,
    })
}

pub fn identifiers(layout: ray::Layout) -> HashMap<String, ShaderIdentifier> {
    layout.identifiers.into_iter().map(|(name,[intersection_shader_handle,shader_handle,local_root_signature_samplers_buffer,pad0])|
        (name,ShaderIdentifier{intersection_shader_handle,shader_handle,local_root_signature_samplers_buffer,pad0})
    ).collect()
}

/// Validate the ranges before recording. Record contents may be written by
/// preceding GPU commands. The kernel validates each selected row at use.
pub fn validate_dispatch(d: &DispatchRaysDesc) -> Result<(), String> {
    if d.Width == 0 || d.Height == 0 || d.Depth == 0 {
        return Ok(());
    }
    if (d.Width as u64 * d.Height as u64).saturating_mul(d.Depth as u64) > 1 << 30 {
        return Err("DispatchRays exceeds 2^30 invocations".into());
    }
    let check = |name: &str, start: u64, size: u64, stride: u64| {
        if start == 0
            || start % 64 != 0
            || size < 32
            || start.checked_add(size).is_none()
            || stride % 32 != 0
            || stride > 4096
        {
            Err(format!(
                "invalid {name} shader table address {start:#x}, size {size}, stride {stride}"
            ))
        } else {
            Ok(())
        }
    };
    let r = d.RayGenerationShaderRecord;
    if r.SizeInBytes > 4096 {
        return Err("ray generation record exceeds 4096 bytes".into());
    }
    check("ray generation", r.StartAddress, r.SizeInBytes, 0)?;
    for (name, t) in [
        ("miss", d.MissShaderTable),
        ("hit group", d.HitGroupTable),
        ("callable", d.CallableShaderTable),
    ] {
        if t.SizeInBytes != 0 {
            check(name, t.StartAddress, t.SizeInBytes, t.StrideInBytes)?;
        }
    }
    Ok(())
}
