//! Derive the complete relocation list twice, when recording and when loading.
//! A broad signature can contain unbounded tables that this shader never uses.
//! Include every element of a finite declaration. For an unbounded one,
//! use its finite signature range or prove a prefix from every DXIL selector.

use super::*;
use dxil_metal::dxbc::{Container, ProgramKind};
use dxil_metal::{
    DescriptorRangeType as Class, RootDescriptorKind as D, RootParameterKind, RootParameterLayoutKind as P,
    RootSignatureDesc,
};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Constants(usize),
    Root(usize),
    Table { parameter: usize, offset: u32 },
    StaticSampler(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub class: Class,
    pub space: u32,
    pub register: u32,
    /// First register and length of the relocated prefix of this PSV range.
    pub first_register: u32,
    pub count: u32,
    pub psv_type: u32,
    pub psv_kind: u32,
    pub source: Source,
}

pub(super) fn signature(bytes: &[u8]) -> Result<RootSignatureDesc, String> {
    let rs = RootSignatureDesc::from_rts0(bytes).map_err(|e| e.to_string())?;
    if rs.parameters.len() > 64
        || rs.static_samplers.len() > 2048
        || rs.parameters.iter().any(|p| {
            matches!(p.kind,
            RootParameterKind::Constants { num_32bit_values, .. } if !(1..=64).contains(&num_32bit_values))
        })
    {
        return Err("invalid root signature size".into());
    }
    Ok(rs)
}

/// Resolve bounded DXIL registers to unique locations in the canonical RTS0.
/// Direct heap permission alone does not imply that a shader reads either heap.
pub fn binding_plan(dxil: &[u8], rts0: &[u8]) -> Result<Vec<Slot>, String> {
    let c = Container::parse(dxil).map_err(|e| e.to_string())?;
    for tag in [*b"DXIL", *b"SFI0", *b"PSV0"] {
        if c.parts.iter().filter(|p| p.fourcc == tag).count() > 1 {
            return Err(format!("ambiguous duplicate {} part", String::from_utf8_lossy(&tag)));
        }
    }
    if c.part(*b"DXIL").is_none() || c.program().is_none_or(|p| p.kind != ProgramKind::Compute) {
        return Err("only direct DXIL compute shaders are supported".into());
    }
    if c.part(*b"SFI0").is_none_or(|s| s.len() != 8) {
        return Err("missing or malformed DXIL feature flags (SFI0)".into());
    }
    let flags = c.feature_flags();
    if flags & ((1 << 25) | (1 << 26) | (1 << 28)) != 0 {
        return Err("direct resource/sampler heap indexing cannot be relocated".into());
    }
    if flags & ((1 << 20) | (1 << 21)) != 0 {
        return Err("ray tracing and sampler feedback require additional resources".into());
    }
    if flags >> 32 != 0 {
        return Err(format!("unsupported extended DXIL feature flags {flags:#x}"));
    }
    let rs = signature(rts0)?;
    let layout = rs.layout();
    let mut slots = Vec::new();
    let mut seen = HashSet::new();
    let resources = c.psv_resources().ok_or("missing or invalid DXIL PSV0 bindings")?;
    // Keep bounded reference captures independent of the native importer.
    // An unbounded capture must establish its limit from the same original
    // program again on load. Never trust a file count or the current heap.
    let limits = if resources.iter().any(|r| r.upper_bound == u32::MAX) {
        let root = dxil_metal::RootSignature::new_deferred(rs.clone());
        dxil_metal::native_dxil::compute_descriptor_limits(dxil, &root)
            .map_err(|e| format!("unbounded PSV selection: {e}"))?
    } else {
        Default::default()
    };
    for mut r in resources {
        let class = match (r.res_type, r.kind) {
            (1, 14) => Class::Sampler,
            (2, 13) => Class::Cbv,
            (3, 2 | 4 | 5 | 7 | 9 | 10) | (4, 11) | (5, 12) => Class::Srv,
            (6, 2 | 4 | 7 | 10) | (7, 11) | (8 | 9, 12) => Class::Uav,
            _ => return Err(format!("unsupported or unknown PSV resource {r:?}")),
        };
        if r.upper_bound == u32::MAX {
            r.upper_bound = *limits.get(&(class, r.space, r.lower_bound))
                .ok_or_else(|| format!("unbounded PSV range without a selector proof {r:?}"))?;
        }
        if r.upper_bound == u32::MAX
            || r.lower_bound > r.upper_bound
            || (r.upper_bound - r.lower_bound) as usize >= MAX_BINDINGS - slots.len()
        {
            return Err(format!("unbounded, invalid or oversized PSV range {r:?}"));
        }
        for reg in r.lower_bound..=r.upper_bound {
            let key = (class, r.space, reg);
            if !seen.insert(key) {
                return Err(format!("duplicate DXIL register {key:?}"));
            }
            let mut source = None;
            let mut found = |s| {
                if source.replace(s).is_some() {
                    return Err(format!("ambiguous root mapping for {key:?}"));
                }
                Ok(())
            };
            for (i, p) in layout.parameters.iter().enumerate().filter(|(_, p)| p.visibility == 0) {
                match &p.kind {
                    P::Constants { register_space, shader_register, .. }
                        if key == (Class::Cbv, *register_space, *shader_register) =>
                    {
                        found(Source::Constants(i))?
                    }
                    P::Descriptor { kind, register_space, shader_register } => {
                        let c = match kind {
                            D::Cbv => Class::Cbv,
                            D::Srv => Class::Srv,
                            D::Uav => Class::Uav,
                        };
                        if key == (c, *register_space, *shader_register) {
                            if !matches!(r.res_type, 2 | 4 | 5 | 7 | 8) {
                                return Err(format!("unsupported root descriptor for {key:?}"));
                            }
                            found(Source::Root(i))?;
                        }
                    }
                    P::DescriptorTable { sampler, ranges } => {
                        for range in ranges {
                            if range.range_type != class || range.register_space != r.space {
                                continue;
                            }
                            let Some(n) = reg.checked_sub(range.base_shader_register) else { continue };
                            if range.num_descriptors.is_some_and(|count| n >= count) {
                                continue;
                            }
                            if *sampler != (class == Class::Sampler) {
                                return Err("mixed sampler/resource table".into());
                            }
                            let offset =
                                range.descriptor_offset.checked_add(n).ok_or("table offset overflow")?;
                            found(Source::Table { parameter: i, offset })?;
                        }
                    }
                    _ => {}
                }
            }
            for (i, s) in rs.static_samplers.iter().enumerate() {
                if s.visibility == 0 && key == (Class::Sampler, s.register_space, s.shader_register) {
                    found(Source::StaticSampler(i))?;
                }
            }
            let source = source.ok_or_else(|| format!("no root mapping for {key:?}"))?;
            if reg != r.lower_bound {
                let contiguous = match (slots.last().map(|s: &Slot| s.source), source) {
                    (
                        Some(Source::Table { parameter: a, offset: i }),
                        Source::Table { parameter: b, offset: j },
                    ) => a == b && i.checked_add(1) == Some(j),
                    (Some(Source::StaticSampler(i)), Source::StaticSampler(j)) => i + 1 == j,
                    _ => false,
                };
                if !contiguous {
                    return Err(format!("noncontiguous root mapping for PSV array {r:?}"));
                }
            }
            slots.push(Slot {
                class,
                space: r.space,
                register: reg,
                first_register: r.lower_bound,
                count: r.upper_bound - r.lower_bound + 1,
                psv_type: r.res_type,
                psv_kind: r.kind,
                source,
            });
        }
    }
    if !slots.iter().any(|s| s.class == Class::Uav) {
        return Err("dispatch has no declared output UAV".into());
    }
    Ok(slots)
}
