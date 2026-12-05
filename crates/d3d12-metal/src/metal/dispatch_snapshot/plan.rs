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
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    let declarations = ranges(dxil, rts0)?;
    if declarations.iter().map(|s| s.count as usize).sum::<usize>() > MAX_BINDINGS {
        return Err("oversized PSV relocation list".into());
    }
    expand(&declarations, |_, _| Ok(1))
}

impl Source {
    fn advance(self, n: u32) -> Result<Self, String> {
        match self {
            Self::Table { parameter, offset } => {
                Ok(Self::Table { parameter, offset: offset.checked_add(n).ok_or("table offset overflow")? })
            }
            Self::StaticSampler(i) => Ok(Self::StaticSampler(i + n as usize)),
            other if n == 0 => Ok(other),
            _ => Err("noncontiguous root mapping for PSV array".into()),
        }
    }
}

impl Slot {
    pub(super) fn array_uav(self) -> bool {
        self.class == Class::Uav
            && self.psv_type == 6
            && self.psv_kind == 7
            && matches!(self.source, Source::Table { .. })
    }

    fn texture_2d(self) -> bool {
        self.class == Class::Srv
            && self.psv_type == 3
            && self.psv_kind == 2
            && matches!(self.source, Source::Table { .. })
    }

    pub(super) fn texture_array(self) -> bool {
        self.count > 1 && self.texture_2d()
    }

    pub(super) fn fixed_texture(self) -> bool {
        self.count == 1 && self.texture_2d()
    }
}

// The caller can group omitted registers, but can never supply the extent or
// cross a declaration boundary. Bound actual relocations even for sparse files.
pub(super) fn expand(
    declarations: &[Slot],
    mut span: impl FnMut(Slot, usize) -> Result<u32, String>,
) -> Result<Vec<Slot>, String> {
    let mut slots = Vec::new();
    for &first in declarations {
        let mut n = 0;
        while n < first.count {
            if slots.len() >= MAX_BINDINGS {
                return Err("oversized PSV relocation list".into());
            }
            let slot = Slot { register: first.register + n, source: first.source.advance(n)?, ..first };
            let len = span(slot, slots.len())?;
            if len == 0 || len > first.count - n {
                return Err(format!("invalid relocation span {len} at {slot:?}"));
            }
            slots.push(slot);
            n += len;
        }
    }
    Ok(slots)
}

struct Mapping {
    first: u32,
    last: u32,
    source: Option<Source>,
}

#[derive(Default)]
struct Space {
    declared: Vec<(usize, dxil_metal::dxbc::PsvResource)>,
    mapped: Vec<Mapping>,
}

// Sweep root intervals in register order. Even the interior of an omitted
// run must have exactly one continuous logical-to-physical mapping.
pub(super) fn ranges(dxil: &[u8], rts0: &[u8]) -> Result<Vec<Slot>, String> {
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
    let mut spaces = HashMap::<(Class, u32), Space>::new();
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
    if resources.len() > MAX_BINDINGS {
        return Err("excessive PSV declaration count".into());
    }
    let mut count = 0usize;
    let mut result = Vec::with_capacity(resources.len());
    for (i, mut r) in resources.into_iter().enumerate() {
        let class = match (r.res_type, r.kind) {
            (1, 14) => Class::Sampler,
            (2, 13) => Class::Cbv,
            (3, 1 | 2 | 4 | 5 | 6 | 7 | 9 | 10) | (4, 11) | (5, 12) => Class::Srv,
            (6, 2 | 4 | 7 | 10) | (7, 11) | (8 | 9, 12) => Class::Uav,
            _ => return Err(format!("unsupported or unknown PSV resource {r:?}")),
        };
        if r.upper_bound == u32::MAX {
            r.upper_bound = *limits.get(&(class, r.space, r.lower_bound))
                .ok_or_else(|| format!("unbounded PSV range without a selector proof {r:?}"))?;
        }
        if r.upper_bound == u32::MAX || r.lower_bound > r.upper_bound {
            return Err(format!("unbounded or invalid PSV range {r:?}"));
        }
        count += (r.upper_bound - r.lower_bound + 1) as usize;
        if count > MAX_BINDINGS + MAX_HEAP_ENTRIES as usize {
            return Err(format!("oversized PSV ranges at {r:?}"));
        }
        spaces.entry((class, r.space)).or_default().declared.push((i, r));
    }
    let mut add = |class, space, first, last, source| {
        if let Some(group) = spaces.get_mut(&(class, space)) {
            group.mapped.push(Mapping { first, last, source });
        }
    };
    for (i, p) in layout.parameters.iter().enumerate().filter(|(_, p)| p.visibility == 0) {
        match &p.kind {
            P::Constants { register_space, shader_register, .. } => {
                add(
                    Class::Cbv,
                    *register_space,
                    *shader_register,
                    *shader_register,
                    Some(Source::Constants(i)),
                );
            }
            P::Descriptor { kind, register_space, shader_register } => {
                let class = match kind {
                    D::Cbv => Class::Cbv,
                    D::Srv => Class::Srv,
                    D::Uav => Class::Uav,
                };
                add(class, *register_space, *shader_register, *shader_register, Some(Source::Root(i)));
            }
            P::DescriptorTable { sampler, ranges } => {
                for r in ranges {
                    if r.num_descriptors == Some(0) {
                        continue;
                    }
                    let first = r.base_shader_register;
                    let last = r.num_descriptors.map_or(u32::MAX, |n| first.saturating_add(n - 1));
                    let source = (*sampler == (r.range_type == Class::Sampler))
                        .then_some(Source::Table { parameter: i, offset: r.descriptor_offset });
                    add(r.range_type, r.register_space, first, last, source);
                }
            }
        }
    }
    for (i, s) in rs.static_samplers.iter().enumerate().filter(|(_, s)| s.visibility == 0) {
        add(
            Class::Sampler,
            s.register_space,
            s.shader_register,
            s.shader_register,
            Some(Source::StaticSampler(i)),
        );
    }
    for ((class, space), mut group) in spaces {
        group.declared.sort_unstable_by_key(|(_, r)| r.lower_bound);
        group.mapped.sort_unstable_by_key(|r| r.first);
        let mut previous = None;
        let mut maps = group.mapped.iter().peekable();
        let mut carry = None;
        for (i, r) in group.declared {
            let first = r.lower_bound;
            if previous.is_some_and(|last| first <= last) {
                return Err(format!("duplicate DXIL register in {r:?}"));
            }
            previous = Some(r.upper_bound);
            let mut next = first;
            let mut start: Option<Source> = None;
            for m in carry
                .take()
                .into_iter()
                .chain(std::iter::from_fn(|| maps.next_if(|m| m.first <= r.upper_bound)))
            {
                if m.last < first {
                    continue;
                }
                let lo = m.first.max(first);
                let hi = m.last.min(r.upper_bound);
                if lo < next {
                    return Err(format!("ambiguous root mapping for {r:?}"));
                }
                if lo != next {
                    return Err(format!("no root mapping for {r:?} at {next}"));
                }
                let source = m.source.ok_or("mixed sampler/resource table")?.advance(lo - m.first)?;
                if matches!(source, Source::Root(_)) && !matches!(r.res_type, 2 | 4 | 5 | 7 | 8) {
                    return Err(format!("unsupported root descriptor for {r:?}"));
                }
                if start.get_or_insert(source).advance(lo - first)? != source {
                    return Err(format!("noncontiguous root mapping for PSV array {r:?}"));
                }
                source.advance(hi - lo)?;
                next = hi + 1;
                if m.last > hi {
                    carry = Some(m);
                }
            }
            if next <= r.upper_bound {
                return Err(format!("no root mapping for {r:?} at {next}"));
            }
            result.push((
                i,
                Slot {
                    class,
                    space,
                    register: first,
                    first_register: first,
                    count: next - first,
                    psv_type: r.res_type,
                    psv_kind: r.kind,
                    source: start.ok_or("no root mapping")?,
                },
            ));
        }
    }
    if !result.iter().any(|(_, s)| s.class == Class::Uav) {
        return Err("dispatch has no declared output UAV".into());
    }
    result.sort_unstable_by_key(|(i, _)| *i);
    Ok(result.into_iter().map(|(_, s)| s).collect())
}
