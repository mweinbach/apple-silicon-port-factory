//! Resolve all primary and hit-group exports as one compilation unit. The
//! identifier layout is deterministic and can be rebuilt by a cache-only
//! player without invoking Metal or translating any shader instructions.
use super::{invalid, parse, unsupported, Result};
use crate::{
    dxbc::ProgramKind::{self, *},
    hash::{hash128, KeyHasher},
    native_dxil::{Optimization, Passes, ResourceAccess},
    root_signature::{flags, RootSignature, RootSignatureDesc},
};
use std::{collections::BTreeMap, sync::Arc};

/// Kernel entry in the one library emitted for this complete state object.
pub const ENTRY: &str = "pf_dispatch_rays";

#[derive(Clone, Copy)]
pub struct Export<'a> {
    pub dxil: &'a [u8],
    /// Original decorated or unambiguous undecorated DXIL name.
    pub entry: &'a str,
}

/// The presence of an intersection shader selects procedural geometry.
#[derive(Clone, Copy)]
pub enum Program<'a> {
    RayGeneration(Export<'a>),
    Miss(Export<'a>),
    Callable(Export<'a>),
    HitGroup {
        closest: Option<Export<'a>>,
        any: Option<Export<'a>>,
        intersection: Option<Export<'a>>,
    },
}

impl<'a> Program<'a> {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::RayGeneration(_) => "PFLaunch",
            Self::Miss(_) => "PFMiss",
            Self::Callable(_) => "PFCallable",
            Self::HitGroup {
                intersection: Some(_),
                ..
            } => "PFProcedural",
            Self::HitGroup { .. } => "PFTriangle",
        }
    }

    pub(super) fn stages(self) -> impl Iterator<Item = (ProgramKind, Export<'a>)> {
        let stages = match self {
            Self::RayGeneration(e) => [Some((RayGeneration, e)), None, None],
            Self::Miss(e) => [Some((Miss, e)), None, None],
            Self::Callable(e) => [Some((Callable, e)), None, None],
            Self::HitGroup {
                closest,
                any,
                intersection,
            } => [
                closest.map(|e| (ClosestHit, e)),
                any.map(|e| (AnyHit, e)),
                intersection.map(|e| (Intersection, e)),
            ],
        };
        stages.into_iter().flatten()
    }
}

pub struct Record<'a> {
    /// State object export after aliases and collection resolution.
    pub name: &'a str,
    pub program: Program<'a>,
    /// Resolved once for the entire record, including every hit group member.
    pub local_root: Option<&'a RootSignature>,
}

pub struct Pipeline<'a> {
    pub global_root: Option<&'a RootSignature>,
    pub max_payload_bytes: u32,
    pub max_attribute_bytes: u32,
    pub max_trace_depth: u32,
    pub flags: u32,
    pub records: Vec<Record<'a>>,
}

/// The renderer copies these four words verbatim into its 32-byte identifiers.
/// Slot zero is the D3D null shader. The last word distinguishes linked states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Identity of the complete ordered input and record ABI.
    pub key: u128,
    pub identifiers: BTreeMap<String, [u64; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub record: String,
    pub entry: String,
    pub kind: ProgramKind,
    pub payload_bytes: u32,
    pub attribute_bytes: u32,
    /// Sampler links are relative to this export's global rows.
    pub global: Vec<ResourceAccess>,
    pub local: Vec<ResourceAccess>,
    /// Checked changes in this entry, with original DXIL positions.
    pub optimizations: Vec<Optimization>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    pub msl: String,
    pub layout: Layout,
    pub stages: Vec<Stage>,
}

pub(super) fn local_bytes(r: &Record<'_>) -> u32 {
    r.local_root.map_or(0, |rs| rs.layout().size)
}

impl Pipeline<'_> {
    /// Requires the same ordered records, roots, bytecode and configuration
    /// as the compiled state. No module parsing or compiler discovery here.
    pub fn layout(&self) -> Result<Layout> {
        if self.max_trace_depth > 31 || self.max_attribute_bytes > 32 {
            return Err(invalid(
                "DXR recursion depth exceeds 31 or attributes exceed 32 bytes",
            ));
        }
        if self.flags & !0x300 != 0 || self.flags == 0x300 {
            return Err(unsupported(format!("DXR pipeline flags {:#x}", self.flags)));
        }
        if self
            .global_root
            .is_some_and(|rs| rs.desc().flags & flags::LOCAL_ROOT_SIGNATURE != 0)
        {
            return Err(invalid("local signature supplied as global root"));
        }
        if !self
            .records
            .iter()
            .any(|r| matches!(r.program, Program::RayGeneration(_)))
        {
            return Err(unsupported(
                "native executable requires a ray generation export",
            ));
        }
        if self.records.len() > u32::MAX as usize {
            return Err(unsupported("too many ray shader records"));
        }
        let mut key = KeyHasher::new("native DXR shader identifiers v2");
        key.u32(self.max_payload_bytes)
            .u32(self.max_attribute_bytes)
            .u32(self.max_trace_depth)
            .u32(self.flags)
            .u128(self.global_root.map_or(0, RootSignature::hash));
        let mut ids = BTreeMap::new();
        for (index, r) in self.records.iter().enumerate() {
            if r.name.is_empty() || r.name.contains('\0') {
                return Err(invalid("bad ray export name"));
            }
            if let Some(rs) = r.local_root {
                if rs.desc().flags != flags::LOCAL_ROOT_SIGNATURE {
                    return Err(invalid(format!(
                        "{} requires a local root signature",
                        r.name
                    )));
                }
                if !rs.desc().static_samplers.is_empty() {
                    return Err(unsupported(format!("{} local static samplers", r.name)));
                }
                if rs.layout().size > 4064 {
                    return Err(invalid(format!(
                        "{} local root exceeds 4096-byte record",
                        r.name
                    )));
                }
            }
            key.bytes(r.name.as_bytes())
                .bytes(r.program.kind().as_bytes())
                .u128(r.local_root.map_or(0, RootSignature::hash));
            let slot = index as u64 + 1;
            let mut intersection = 0;
            for (kind, e) in r.program.stages() {
                key.bytes(kind.short_name().as_bytes())
                    .bytes(e.entry.as_bytes())
                    .u128(hash128(e.dxil));
                if matches!(kind, AnyHit | Intersection) {
                    intersection = slot;
                }
            }
            if ids
                .insert(r.name.to_string(), [intersection, slot, 0, 0])
                .is_some()
            {
                return Err(invalid(format!("duplicate state export {:?}", r.name)));
            }
        }
        let key = key.finish();
        let stamp = key as u64 | 1;
        for id in ids.values_mut() {
            id[3] = stamp;
        }
        Ok(Layout {
            key,
            identifiers: ids,
        })
    }
}

fn embedded_root(desc: &RootSignatureDesc) -> Result<Arc<RootSignature>> {
    // Validate sizes before constructing the shared u32 root layout.
    let mut words = 0u64;
    for p in &desc.parameters {
        words += match p.kind {
            crate::RootParameterKind::Constants {
                num_32bit_values, ..
            } => u64::from(num_32bit_values),
            crate::RootParameterKind::Descriptor(..) => 2,
            crate::RootParameterKind::DescriptorTable(_) => 1,
        };
    }
    if words > 64 || desc.flags & flags::LOCAL_ROOT_SIGNATURE != 0 {
        return Err(invalid("invalid embedded global root signature"));
    }
    Ok(RootSignature::new_deferred(desc.clone()))
}

/// Translate all linked stages from their original DXIL. No reference
/// conversion or fallback is performed, including for generated dispatch code.
pub fn translate(p: &Pipeline<'_>) -> Result<Translation> {
    translate_with_passes(p, Passes::default())
}

/// Passes::NONE provides a checked baseline with the same dispatch ABI.
pub fn translate_with_passes(p: &Pipeline<'_>, passes: Passes) -> Result<Translation> {
    let layout = p.layout()?;
    let mut modules = BTreeMap::new();
    let mut embedded = None;
    for r in &p.records {
        for (_, e) in r.program.stages() {
            if let std::collections::btree_map::Entry::Vacant(slot) = modules.entry(e.dxil) {
                let library = parse(e.dxil).map_err(|err| err.at(r.name))?;
                if let Some(desc) = &library.0.global_root {
                    let rs = embedded_root(desc)?;
                    if p.global_root
                        .or(embedded.as_deref())
                        .is_some_and(|other| other.desc() != rs.desc())
                    {
                        return Err(unsupported(format!(
                            "{} conflicts with embedded global root",
                            r.name
                        )));
                    }
                    embedded = Some(rs);
                }
                slot.insert(library);
            }
        }
    }
    let global = p.global_root.or(embedded.as_deref());
    let mut checked = vec![];
    let (mut reader, mut writer) = (None, None);
    for r in &p.records {
        let slot = layout.identifiers[r.name][1];
        let mut attr_sizes = vec![];
        for (kind, e) in r.program.stages() {
            let (info, module, container) = &modules[e.dxil];
            let function = info.resolve(e.entry)?;
            if function.kind != kind {
                return Err(invalid(format!(
                    "{} imports {} as {kind:?}, actual {:?}",
                    r.name, e.entry, function.kind
                )));
            }
            if kind != Callable && function.payload_size > p.max_payload_bytes {
                return Err(invalid(format!(
                    "{} needs {} payload bytes, configured {}",
                    e.entry, function.payload_size, p.max_payload_bytes
                )));
            }
            if function.attribute_size > p.max_attribute_bytes {
                return Err(invalid(format!(
                    "{} needs {} attribute bytes, configured {}",
                    e.entry, function.attribute_size, p.max_attribute_bytes
                )));
            }
            if matches!(kind, ClosestHit | AnyHit) {
                attr_sizes.push(function.attribute_size);
            }
            let stage = super::import::read(
                module,
                container,
                info.profile,
                function,
                global,
                r.local_root,
                p,
                passes,
            )
            .map_err(|err| err.at(format!("record {:?} export {:?}", r.name, e.entry)))?;
            attr_sizes.extend(&stage.report_sizes);
            // All exports share one kernel. A texture written in one export
            // can be loaded in another, even through a different UAV slot.
            for a in &stage.plan.access {
                if a.class == crate::DescriptorRangeType::Uav
                    && a.kind.texture_component().is_some()
                {
                    if a.texel_load {
                        reader.get_or_insert_with(|| a.clone());
                    }
                    if a.write {
                        writer.get_or_insert_with(|| a.clone());
                    }
                }
            }
            checked.push((slot, r.name, e.entry, function, stage));
        }
        if r.program.kind() == "PFTriangle" {
            attr_sizes.push(8);
        }
        if attr_sizes.windows(2).any(|w| w[0] != w[1]) {
            return Err(unsupported(format!(
                "{} incompatible hit attribute sizes {attr_sizes:?}",
                r.name
            )));
        }
    }
    let mut stages = vec![];
    let mut bodies = String::new();
    for (slot, record, entry, function, mut stage) in checked {
        // Give the shared texture emitter witnesses for its access mode and
        // fence decisions. No handle points at these extra effects. Remove
        // them before publishing each export's actual binding contract.
        let own = stage.plan.access.len();
        stage
            .plan
            .access
            .extend(reader.iter().chain(&writer).cloned());
        super::emit::stage(&mut bodies, slot, function.kind, &stage)
            .map_err(|err| err.at(format!("record {record:?} export {entry:?}")))?;
        stage.plan.access.truncate(own);
        let mut report = Stage {
            record: record.into(),
            entry: entry.into(),
            kind: function.kind,
            payload_bytes: function.payload_size,
            attribute_bytes: function.attribute_size,
            global: vec![],
            local: vec![],
            optimizations: stage.optimizations,
        };
        let globals = stage
            .plan
            .access
            .into_iter()
            .zip(stage.local)
            .map(|(access, local)| {
                if local {
                    report.local.push(access);
                    None
                } else {
                    Some(access)
                }
            });
        super::super::packed_filter::append(&mut report.global, globals)?;
        stages.push(report);
    }
    let msl = super::emit::source(p, &layout, &bodies);
    Ok(Translation {
        msl,
        layout,
        stages,
    })
}
