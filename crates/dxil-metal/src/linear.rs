//! Compute-only adapter from a D3D12 root image to a flat argument buffer at Metal
//! index 2. Resolve the sources once with [Layout::parse], then supply either MSC
//! reflection or the offsets chosen by another compiler. No Metal or converter calls.
//!
//! Keep the original access plan, residency and barriers. The caller is responsible
//! for shader semantics and valid D3D12 inputs. See `docs/design/LINEAR_COMPUTE.md`.

use std::collections::HashMap;

use crate::dxbc::{Container, ProgramKind, PsvResource, FOURCC_DXIL, FOURCC_PSV0, FOURCC_SFI0};
use crate::root_signature::{flags, RootParameterLayoutKind as Param};
use crate::runtime::DESCRIPTOR_TABLE_ENTRY_SIZE;
use crate::{
    DescriptorRangeType as Class, ResourceType, RootDescriptorKind, RootParameterKind,
    RootSignature, RootSignatureVersion, ShaderReflection, ShaderStage,
};

mod encode;
pub use encode::Bindings;

/// Version of the flat 24-byte entry and inline CBV upload contract.
pub const ABI_VERSION: u32 = 1;
// Bound planning work, per-dispatch alias checks and upload space, including sparse offsets.
const MAX_SLOTS: usize = 256;
const MAX_IMAGE: usize = 64 * 1024;
const STRIDE: u32 = DESCRIPTOR_TABLE_ENTRY_SIZE as u32;
// SFI0 flags for resource/sampler heap indexing, 64 UAVs and additional typed UAV loads.
const DIRECT_HEAPS: u64 = (1 << 25) | (1 << 26);
const SUPPORTED_FEATURES: u64 = (1 << 3) | (1 << 11);
pub const UPLOAD_ALIGNMENT: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Register {
    pub class: Class,
    pub space: u32,
    pub register: u32,
}

impl std::fmt::Display for Register {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let prefix = match self.class {
            Class::Srv => 't',
            Class::Uav => 'u',
            Class::Cbv => 'b',
            Class::Sampler => 's',
        };
        write!(f, "{prefix}{}, space {}", self.register, self.space)
    }
}

/// A byte offset always refers to the first byte of an entry. Array elements each
/// need one entry, in register order and contiguous within that array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub register: Register,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Sampler,
    Cbv,
    Raw,
    Structured,
    Texture2D,
}

/// Offsets are bytes in the original root image. Indices count 24-byte descriptors
/// relative to the table pointer stored there, including explicit holes and APPEND.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Table {
        offset: u32,
        index: u32,
        volatile: bool,
    },
    StaticSampler {
        offset: u32,
        index: u32,
    },
    RootBuffer {
        offset: u32,
    },
    Constants {
        offset: u32,
        bytes: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub slot: Slot,
    pub kind: Kind,
    pub source: Source,
}

/// Validated D3D bindings before choosing any destination offsets.
pub struct Layout {
    root_hash: u128,
    root_bytes: usize,
    // True for a continuation of the previous PSV array.
    entries: Vec<(Register, Kind, Source, bool)>,
}

#[derive(Debug)]
pub struct LinearPlan {
    root_hash: u128,
    root_bytes: usize,
    bindings: Vec<Binding>,
    image_bytes: usize,
    upload_bytes: usize,
}

fn classify(r: PsvResource) -> Result<(Class, Kind), String> {
    match (r.res_type, r.kind) {
        (1, 14) => Ok((Class::Sampler, Kind::Sampler)),
        (2, 13) => Ok((Class::Cbv, Kind::Cbv)),
        (3, 2) => Ok((Class::Srv, Kind::Texture2D)),
        (6, 2) => Ok((Class::Uav, Kind::Texture2D)),
        (4, 11) => Ok((Class::Srv, Kind::Raw)),
        (7, 11) => Ok((Class::Uav, Kind::Raw)),
        (5, 12) => Ok((Class::Srv, Kind::Structured)),
        (8, 12) => Ok((Class::Uav, Kind::Structured)),
        (9, _) => Err(format!("UAV counter in {r:?}")),
        _ => Err(format!("unsupported PSV resource {r:?}")),
    }
}

fn resolve(rs: &RootSignature, reg: Register, kind: Kind, last: u32) -> Result<Source, String> {
    let mut result = None;
    let mut add = |src| {
        if result.replace(src).is_some() {
            return Err(format!("ambiguous root binding for {reg}"));
        }
        Ok(())
    };
    for (p, desc) in rs.layout().parameters.iter().zip(&rs.desc().parameters) {
        if p.visibility != 0 {
            continue; // Compute sees only D3D12_SHADER_VISIBILITY_ALL.
        }
        let offset = p.offset;
        let matches = |class, space, register| {
            reg == Register {
                class,
                space,
                register,
            }
        };
        match &p.kind {
            Param::Descriptor {
                kind: root_kind,
                shader_register,
                register_space,
            } => {
                let class = match root_kind {
                    RootDescriptorKind::Cbv => Class::Cbv,
                    RootDescriptorKind::Srv => Class::Srv,
                    RootDescriptorKind::Uav => Class::Uav,
                };
                if matches(class, *register_space, *shader_register) {
                    if kind == Kind::Texture2D {
                        return Err(format!("texture {reg} cannot be a root descriptor"));
                    }
                    let RootParameterKind::Descriptor(_, raw) = &desc.kind else {
                        unreachable!()
                    };
                    if !matches!(raw.flags, 0 | 2 | 4 | 8) {
                        return Err(format!("unsupported root descriptor flags for {reg}"));
                    }
                    add(Source::RootBuffer { offset })?;
                }
            }
            Param::Constants {
                shader_register,
                register_space,
                num_32bit_values,
            } => {
                if matches(Class::Cbv, *register_space, *shader_register) {
                    if !(1..=64).contains(num_32bit_values) {
                        return Err(format!("invalid root constant count for {reg}"));
                    }
                    add(Source::Constants {
                        offset,
                        bytes: p.size,
                    })?;
                }
            }
            Param::DescriptorTable { ranges, sampler } => {
                let RootParameterKind::DescriptorTable(raw) = &desc.kind else {
                    unreachable!()
                };
                let mut unbounded = false;
                for (range, raw) in ranges.iter().zip(raw) {
                    if *sampler != (range.range_type == Class::Sampler)
                        || (unbounded
                            && raw.offset_in_descriptors_from_table_start
                                == flags::DESCRIPTOR_RANGE_OFFSET_APPEND)
                        || range.num_descriptors.is_some_and(|n| {
                            n == 0
                                || range.descriptor_offset.checked_add(n).is_none()
                                || range.base_shader_register.checked_add(n - 1).is_none()
                        })
                    {
                        return Err(format!(
                            "invalid table range at root byte {offset}: {raw:?}"
                        ));
                    }
                    unbounded = range.num_descriptors.is_none();
                    let Some(delta) = reg.register.checked_sub(range.base_shader_register) else {
                        continue;
                    };
                    if range.range_type != reg.class
                        || range.register_space != reg.space
                        || range.num_descriptors.is_some_and(|n| delta >= n)
                    {
                        continue;
                    }
                    if range
                        .num_descriptors
                        .is_some_and(|n| last - range.base_shader_register >= n)
                    {
                        return Err(format!("array at {reg} crosses a root range boundary"));
                    }
                    let index = range
                        .descriptor_offset
                        .checked_add(delta)
                        .ok_or_else(|| format!("table index overflow for {reg}"))?;
                    // DATA_VOLATILE is fine. The data itself is still read at execution.
                    let volatile = rs.desc().version == RootSignatureVersion::V1_0
                        || raw.flags & flags::DESCRIPTORS_VOLATILE != 0;
                    // Decline STATIC_KEEPING_BUFFER_BOUNDS_CHECKS until the automatic
                    // pipeline's out-of-bounds behavior is proven for those views.
                    let data = raw.flags & !flags::DESCRIPTORS_VOLATILE;
                    if !matches!(data, 0 | 2 | 4 | 8)
                        || (*sampler && data != 0)
                        || (volatile && data == 8)
                    {
                        return Err(format!(
                            "unsupported range flags {:#x} for {reg}",
                            raw.flags
                        ));
                    }
                    add(Source::Table {
                        offset,
                        index,
                        volatile,
                    })?;
                }
            }
        }
    }
    if let Some(table) = rs.layout().static_samplers {
        for (index, s) in rs.desc().static_samplers.iter().enumerate() {
            if reg.class == Class::Sampler
                && s.visibility == 0
                && reg.space == s.register_space
                && reg.register == s.shader_register
            {
                if s.flags != 0 {
                    return Err(format!("unsupported static sampler flags for {reg}"));
                }
                add(Source::StaticSampler {
                    offset: table.offset,
                    index: index as u32,
                })?;
            }
        }
    }
    result.ok_or_else(|| format!("no compute-visible root binding for {reg}"))
}

fn stable(reg: Register, source: Source) -> Result<(), String> {
    if matches!(source, Source::Table { volatile: true, .. }) {
        Err(format!(
            "volatile descriptors for {reg} require an immutable replay snapshot"
        ))
    } else {
        Ok(())
    }
}

impl Layout {
    /// Requires a validated compute DXIL container. Check actual direct heap requirements
    /// in SFI0, even when the root signature merely permits direct indexing.
    pub fn parse(rs: &RootSignature, dxil: &[u8]) -> Result<Self, String> {
        let c = Container::parse(dxil).map_err(|e| e.to_string())?;
        for part in [FOURCC_DXIL, FOURCC_SFI0, FOURCC_PSV0] {
            if c.parts.iter().filter(|p| p.fourcc == part).count() != 1 {
                return Err(format!(
                    "expected one {} part",
                    String::from_utf8_lossy(&part)
                ));
            }
        }
        if !c
            .program()
            .is_some_and(|p| p.kind == ProgramKind::Compute && p.major == 6 && p.minor <= 6)
            || rs.desc().flags & flags::LOCAL_ROOT_SIGNATURE != 0
        {
            return Err("requires standalone SM 6.0 through 6.6 compute and a global root".into());
        }
        if c.part(FOURCC_SFI0).unwrap().len() != 8 {
            return Err("invalid SFI0 size".into());
        }
        if rs.desc().flags & !0xfff != 0 {
            return Err("unsupported root signature flags".into());
        }
        let mut cost = 0u64;
        for p in &rs.desc().parameters {
            cost += match p.kind {
                RootParameterKind::DescriptorTable(_) => 1,
                RootParameterKind::Descriptor(..) => 2,
                RootParameterKind::Constants {
                    num_32bit_values: n,
                    ..
                } if n > 0 => u64::from(n),
                _ => return Err("empty root constants".into()),
            };
        }
        if cost > 64 {
            return Err("root signature exceeds 64 DWORDs".into());
        }
        if c.feature_flags() & DIRECT_HEAPS != 0 {
            return Err("direct descriptor heap indexing".into());
        }
        // This control has no auxiliary bindings or wave/feature specialization.
        if c.feature_flags() & !SUPPORTED_FEATURES != 0 {
            return Err(format!(
                "unsupported compute features {:#x}",
                c.feature_flags()
            ));
        }
        let mut entries = Vec::new();
        for r in c
            .psv_resources()
            .ok_or("missing or malformed PSV resources")?
        {
            let (class, kind) = classify(r)?;
            if r.upper_bound == u32::MAX || r.upper_bound < r.lower_bound {
                return Err(format!("unbounded or reversed shader range {r:?}"));
            }
            if (r.upper_bound - r.lower_bound) as usize >= MAX_SLOTS - entries.len() {
                return Err(format!("over {MAX_SLOTS} linear descriptors"));
            }
            let mut previous = None;
            for register in r.lower_bound..=r.upper_bound {
                let reg = Register {
                    class,
                    space: r.space,
                    register,
                };
                let source = resolve(rs, reg, kind, r.upper_bound)?;
                if let Some(prev) = previous {
                    if !matches!((prev, source),
                        (Source::Table { offset: a, index: i, .. }, Source::Table { offset: b, index: j, .. })
                        if a == b && i.checked_add(1) == Some(j))
                    {
                        return Err(format!(
                            "array at {reg} requires one contiguous source table"
                        ));
                    }
                }
                entries.push((reg, kind, source, previous.is_some()));
                previous = Some(source);
            }
        }
        if entries.is_empty() {
            return Err("no declared descriptors".into());
        }
        Ok(Self {
            root_hash: rs.hash(),
            root_bytes: rs.layout().size as usize,
            entries,
        })
    }

    /// Cheap rejection before compiling a candidate for live recording.
    pub fn require_live(&self) -> Result<(), String> {
        for &(reg, _, src, _) in &self.entries {
            stable(reg, src)?;
        }
        Ok(())
    }

    /// Enumerate the inputs for a compiler assigning its own offsets. Elements of
    /// each declared array appear together in ascending register order.
    pub fn sources(&self) -> impl ExactSizeIterator<Item = (Register, Kind, Source)> + '_ {
        self.entries.iter().map(|&(r, k, s, _)| (r, k, s))
    }

    /// Use the converter's actual per-register byte offsets, independent of reflection order.
    pub fn with_reflection(self, reflection: &ShaderReflection) -> Result<LinearPlan, String> {
        if reflection.stage != ShaderStage::Compute
            || reflection.needs_function_constants
            || !reflection.function_constants.is_empty()
        {
            return Err("expected compute reflection without function constants".into());
        }
        if reflection.resources.len() > MAX_SLOTS {
            return Err(format!("over {MAX_SLOTS} reflected descriptors"));
        }
        let mut slots = Vec::new();
        for r in &reflection.resources {
            let class = match r.resource_type {
                ResourceType::Srv => Class::Srv,
                ResourceType::Uav => Class::Uav,
                ResourceType::Cbv => Class::Cbv,
                ResourceType::Sampler => Class::Sampler,
                _ => return Err(format!("non-linear reflected entry {r:?}")),
            };
            if r.size_bytes != STRIDE as u64 {
                return Err(format!(
                    "expected a {STRIDE}-byte reflected entry, got {r:?}"
                ));
            }
            slots.push(Slot {
                register: Register {
                    class,
                    space: r.space,
                    register: r.slot,
                },
                offset: r.top_level_offset,
            });
        }
        self.with_offsets(&slots)
    }

    /// A native compiler can supply its own layout without MSC, including holes.
    pub fn with_offsets(self, slots: &[Slot]) -> Result<LinearPlan, String> {
        if slots.len() != self.entries.len() {
            return Err(format!(
                "got {} linear entries, expected {}",
                slots.len(),
                self.entries.len()
            ));
        }
        let mut offsets = HashMap::new();
        let mut spans = Vec::new();
        for &Slot { register, offset } in slots {
            if !offset.is_multiple_of(8) || offset as usize > MAX_IMAGE - STRIDE as usize {
                return Err(format!(
                    "misaligned or oversized offset {offset} for {register}"
                ));
            }
            if offsets.insert(register, offset).is_some() {
                return Err(format!("duplicate linear entry for {register}"));
            }
            spans.push(offset);
        }
        spans.sort_unstable();
        if spans.windows(2).any(|p| p[1] - p[0] < STRIDE) {
            return Err("overlapping linear entries".into());
        }
        let mut bindings = Vec::new();
        let mut inline_count = 0;
        let mut next = 0;
        for (register, kind, source, continuation) in self.entries {
            let offset = offsets.remove(&register).ok_or_else(|| {
                format!("missing or multiply declared linear entry for {register}")
            })?;
            if continuation && offset != next {
                return Err(format!("noncontiguous destination array at {register}"));
            }
            next = offset + STRIDE;
            inline_count += usize::from(matches!(source, Source::Constants { .. }));
            bindings.push(Binding {
                slot: Slot { register, offset },
                kind,
                source,
            });
        }
        debug_assert!(offsets.is_empty());
        let image_bytes = (spans.last().unwrap() + STRIDE) as usize;
        let upload_bytes = if inline_count == 0 {
            image_bytes
        } else {
            image_bytes.next_multiple_of(UPLOAD_ALIGNMENT) + inline_count * UPLOAD_ALIGNMENT
        };
        Ok(LinearPlan {
            root_hash: self.root_hash,
            root_bytes: self.root_bytes,
            bindings,
            image_bytes,
            upload_bytes,
        })
    }
}

impl LinearPlan {
    pub fn root_hash(&self) -> u128 {
        self.root_hash
    }
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }
    /// Flat descriptor image at Metal buffer index 2.
    pub fn image_bytes(&self) -> usize {
        self.image_bytes
    }
    /// Total allocation, including aligned copies of inline constants after the image.
    pub fn upload_bytes(&self) -> usize {
        self.upload_bytes
    }
}

#[cfg(test)]
mod tests;
