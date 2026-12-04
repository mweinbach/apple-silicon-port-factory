//! DXIL named metadata. References in NODE records are one-based (0 = null).
//! NAMED_NODE operands and VALUE's LLVM value number are zero-based.
use super::{
    bindings::{Resource, ResourceKind as Kind},
    invalid,
    ir::*,
    stream, unsupported, Result,
};
use crate::{bitcode::METADATA_BLOCK, dxbc, DescriptorRangeType as Class};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Metadata<'a> {
    nodes: Vec<&'a stream::Record>,
    names: BTreeMap<String, &'a [u64]>,
}

impl<'a> Metadata<'a> {
    pub fn parse(module: &'a stream::Block) -> Result<Self> {
        let mut m = Self {
            nodes: vec![],
            names: BTreeMap::new(),
        };
        for block in module.children(METADATA_BLOCK) {
            let mut records = block.records.iter();
            while let Some(r) = records.next() {
                match r.code {
                    1 | 2 | 3 | 5 => m.nodes.push(r),
                    4 => {
                        let name = stream::string(&r.data)?;
                        let data = &records
                            .next()
                            .filter(|n| n.code == 10)
                            .ok_or_else(|| invalid("missing named metadata"))?
                            .data;
                        if m.names.insert(name, data).is_some() {
                            return Err(invalid("duplicate named metadata"));
                        }
                    }
                    6 => {} // Kind definitions do not allocate metadata IDs.
                    code => return Err(unsupported(format!("metadata record {code}"))),
                }
            }
        }
        Ok(m)
    }

    fn get(&self, id: u64) -> Result<&'a stream::Record> {
        id.checked_sub(1)
            .and_then(|i| self.nodes.get(i as usize))
            .copied()
            .ok_or_else(|| invalid(format!("bad metadata reference {id}")))
    }

    /// Libraries and multi-entry stages can have several operands on a named node.
    pub fn named_nodes(&self, name: &str) -> Result<Vec<u64>> {
        self.names
            .get(name)
            .ok_or_else(|| invalid(format!("missing !{name}")))?
            .iter()
            .map(|id| {
                id.checked_add(1)
                    .ok_or_else(|| invalid("metadata id overflow"))
            })
            .collect()
    }

    pub fn named(&self, name: &str) -> Result<u64> {
        let &[id] = *self
            .names
            .get(name)
            .ok_or_else(|| invalid(format!("missing !{name}")))?
        else {
            return Err(unsupported(format!("multiple or empty !{name}")));
        };
        id.checked_add(1)
            .ok_or_else(|| invalid("metadata id overflow"))
    }

    pub fn node(&self, id: u64) -> Result<&'a [u64]> {
        let r = self.get(id)?;
        if !matches!(r.code, 3 | 5) {
            return Err(invalid(format!("expected metadata node {id}")));
        }
        Ok(&r.data)
    }

    pub fn string(&self, id: u64) -> Result<String> {
        let r = self.get(id)?;
        if r.code != 1 {
            return Err(invalid("expected metadata string"));
        }
        stream::string(&r.data)
    }

    pub fn value(&self, id: u64) -> Result<Id> {
        let r = self.get(id)?;
        match (r.code, &r.data[..]) {
            (2, [_, v]) => Ok(*v as usize),
            _ => Err(invalid("expected metadata value")),
        }
    }

    pub fn uint(&self, ir: &Shader, id: u64) -> Result<u32> {
        let v = self.value(id)?;
        if !matches!(ir.ty(v)?, UINT | BOOL | BYTE) {
            return Err(invalid("expected integer metadata"));
        }
        ir.uint(v)
    }

    pub fn properties(&self, ir: &Shader, id: u64) -> Result<BTreeMap<u32, u64>> {
        let mut props = BTreeMap::new();
        if id != 0 {
            let fields = self.node(id)?;
            if fields.len() % 2 != 0 {
                return Err(invalid("unpaired DXIL property"));
            }
            for pair in fields.chunks_exact(2) {
                if props.insert(self.uint(ir, pair[0])?, pair[1]).is_some() {
                    return Err(invalid("duplicate DXIL property"));
                }
            }
        }
        Ok(props)
    }

    fn resource(&self, ir: &Shader, class: Class, node: u64) -> Result<Resource> {
        let [id, _, name, space, register, count, shape, rest @ ..] = self.node(node)? else {
            return Err(invalid("short dx.resources record"));
        };
        let u = |x: &u64| self.uint(ir, *x);
        if u(count)? != 1 {
            return Err(unsupported(format!(
                "{class:?} descriptor array of length {}",
                u(count)?
            )));
        }
        let shape = u(shape)?;
        let extra = match (class, rest) {
            (Class::Cbv | Class::Sampler, [props]) => props,
            (Class::Srv, [samples, props]) => {
                if u(samples)? != 0 {
                    return Err(unsupported("multisample SRV"));
                }
                props
            }
            (Class::Uav, [coherent, counter, rov, props]) => {
                if u(coherent)? != 0 || u(counter)? != 0 || u(rov)? != 0 {
                    return Err(unsupported("coherent, counter or raster-ordered UAV"));
                }
                props
            }
            _ => return Err(invalid("bad resource fields")),
        };
        let mut props = self.properties(ir, *extra)?;
        let kind = match class {
            Class::Cbv if (1..=65536).contains(&shape) => Kind::ConstantBuffer { bytes: shape },
            Class::Cbv => return Err(unsupported(format!("cbuffer size {shape}"))),
            Class::Sampler if shape == 0 => Kind::Sampler,
            Class::Sampler => return Err(unsupported(format!("sampler kind {shape}"))),
            _ => match shape {
                10 => {
                    let component = u(&props
                        .remove(&0)
                        .ok_or_else(|| invalid("missing typed buffer component type"))?)?;
                    super::typed_buffer::kind(component)?
                }
                11 => Kind::Raw,
                16 => {
                    if class != Class::Srv {
                        return Err(invalid("acceleration structure must be an SRV"));
                    }
                    // DXC describes the opaque resource with an i32 component.
                    if let Some(component) = props.remove(&0) {
                        if u(&component)? != 4 {
                            return Err(invalid("acceleration structure component must be i32"));
                        }
                    }
                    Kind::AccelerationStructure
                }
                12 => {
                    let stride = u(&props
                        .remove(&1)
                        .ok_or_else(|| invalid("missing structure stride"))?)?;
                    if !(4..=2048).contains(&stride) || stride % 4 != 0 {
                        return Err(unsupported(format!("structure stride {stride}")));
                    }
                    Kind::Structured { stride }
                }
                2 | 4 | 5 | 7 | 9 => {
                    let component = u(&props
                        .remove(&0)
                        .ok_or_else(|| invalid("missing texture component type"))?)?;
                    if !matches!(component, 4 | 5 | 9 | 13 | 14) {
                        return Err(unsupported(format!("texture component {component}")));
                    }
                    match shape {
                        2 => Kind::Texture2d { component },
                        4 => Kind::Texture3d { component },
                        7 => Kind::Texture2dArray { component },
                        5 if class == Class::Srv => Kind::TextureCube { component },
                        9 if class == Class::Srv => Kind::TextureCubeArray { component },
                        _ => return Err(invalid("cube UAV")),
                    }
                }
                _ => return Err(unsupported(format!("resource kind {shape}"))),
            },
        };
        if !props.is_empty() {
            return Err(unsupported(format!(
                "resource properties {:?}",
                props.keys()
            )));
        }
        Ok(Resource {
            class,
            id: u(id)?,
            space: u(space)?,
            register: u(register)?,
            name: self.string(*name)?,
            kind,
        })
    }

    pub fn resources(&self, ir: &Shader, id: u64) -> Result<Vec<Resource>> {
        if self.names.contains_key("dx.resources") && self.named("dx.resources")? != id {
            return Err(invalid("entry disagrees with !dx.resources"));
        }
        if id == 0 {
            return Ok(vec![]);
        }
        let classes = self.node(id)?;
        if classes.len() != 4 {
            return Err(invalid("expected four resource classes"));
        }
        let mut ids = BTreeSet::new();
        let mut slots = BTreeSet::new();
        let mut result = Vec::new();
        for (n, &list) in classes.iter().enumerate().filter(|(_, id)| **id != 0) {
            let class = Class::from_raw(n as u32).unwrap();
            for &node in self.node(list)? {
                let r = self.resource(ir, class, node)?;
                if !ids.insert((n, r.id)) || !slots.insert((n, r.space, r.register)) {
                    return Err(invalid("duplicate resource id or register"));
                }
                result.push(r);
            }
        }
        Ok(result)
    }

    pub fn entry(&self, ir: &mut Shader, profile: dxbc::ProgramInfo, function: Id) -> Result<()> {
        let &[model, major, minor] = self.node(self.named("dx.shaderModel")?)? else {
            return Err(invalid("bad !dx.shaderModel"));
        };
        let &[v, rev] = self.node(self.named("dx.version")?)? else {
            return Err(invalid("bad !dx.version"));
        };
        if self.string(model)? != profile.kind.short_name()
            || self.uint(ir, major)? != u32::from(profile.major)
            || self.uint(ir, minor)? != u32::from(profile.minor)
            || self.uint(ir, v)? != profile.dxil_version >> 8
            || self.uint(ir, rev)? != profile.dxil_version & 255
        {
            return Err(invalid("program header disagrees with DXIL metadata"));
        }
        let &[f, name, signatures, resources, props] = self.node(self.named("dx.entryPoints")?)?
        else {
            return Err(invalid("bad !dx.entryPoints"));
        };
        ir.entry = self.string(name)?;
        if self.value(f)? != function
            || ir.entry.is_empty()
            || ir.entry.contains('\0')
            || !matches!(&ir.value(function)?.data, Data::Function(n) if *n==ir.entry)
        {
            return Err(invalid("entry does not name the defined function"));
        }
        ir.resources = self.resources(ir, resources)?;
        let mut props = self.properties(ir, props)?;
        ir.wave = super::wave::entry(self, ir, profile, &mut props)?;
        let mut flags = 0;
        if let Some(id) = props.remove(&0) {
            flags = ir.bits(self.value(id)?)?;
            ir.disable_optimizations = flags & 1 != 0;
            // Disable optimizations/refactoring, raw buffers, all bound, additional
            // typed UAV formats, 64 UAVs, native layout and no-alias permission.
            let mut known = 3
                | 16
                | 256
                | (1 << 13)
                | (1 << 15)
                | (1 << 23)
                | (1 << 33)
                | super::wave::SHADER_FLAG
                | super::graphics::shader_flags(profile.kind)
                | super::tessellation::shader_flags(profile.kind);
            if profile.minor >= 5 && super::ray_query::has_scene(ir) {
                known |= 1 << 25; // RaytracingTier1_1
            }
            if flags & !known != 0 {
                return Err(unsupported(format!("shader flags {:#x}", flags & !known)));
            }
        }
        if profile.kind == dxbc::ProgramKind::Compute {
            if signatures != 0 {
                return Err(unsupported("compute entry with signatures"));
            }
            self.numthreads(ir, &mut props)?;
        } else if matches!(
            profile.kind,
            dxbc::ProgramKind::Hull | dxbc::ProgramKind::Domain
        ) {
            ir.tessellation = Some(super::tessellation::Interface::parse(
                self,
                ir,
                profile.kind,
                signatures,
                &mut props,
            )?);
        } else {
            if profile.kind == dxbc::ProgramKind::Geometry {
                ir.geometry = Some(super::geometry::State::parse(self, ir, props.remove(&1))?);
            }
            ir.graphics = Some(super::graphics::Interface::parse(
                self,
                ir,
                profile.kind,
                signatures,
                flags,
            )?);
        }
        if !props.is_empty() {
            return Err(unsupported(format!(
                "entry properties {:?}",
                props.keys()
            )));
        }
        Ok(())
    }

    fn numthreads(&self, ir: &mut Shader, props: &mut BTreeMap<u32, u64>) -> Result<()> {
        let size = props
            .remove(&4)
            .ok_or_else(|| invalid("missing numthreads"))?;
        let &[x, y, z] = self.node(size)? else {
            return Err(invalid("bad numthreads"));
        };
        ir.threads = [self.uint(ir, x)?, self.uint(ir, y)?, self.uint(ir, z)?];
        let [x, y, z] = ir.threads;
        if x == 0 || y == 0 || z == 0 || z > 64 || x.saturating_mul(y).saturating_mul(z) > 1024 {
            return Err(invalid("invalid compute group dimensions"));
        }
        Ok(())
    }
}

/// Cross-check the independent metadata consumed by runtime binding analysis.
/// Older validators omit the entry, dimensions or kind.
pub(super) fn check_container(c: &dxbc::Container<'_>, ir: &Shader) -> Result<()> {
    if c.part(dxbc::FOURCC_SFI0).is_some_and(|d| d.len() != 8) {
        return Err(invalid("bad SFI0"));
    }
    let (stage, features) = match &ir.graphics {
        Some(g) if ir.geometry.is_some() => {
            g.check_container(c)?;
            (2, 0)
        }
        None if ir.tessellation.is_some() => {
            ir.tessellation.as_ref().unwrap().check_container(c)?
        }
        Some(g) => g.check_container(c)?,
        None => (5, 0),
    };
    let mut known = 0x808 | features | super::wave::FEATURE;
    if c.program().is_some_and(|p| p.minor >= 5) && super::ray_query::has_scene(ir) {
        known |= 1 << 20; // D3D_SHADER_REQUIRES_RAYTRACING_TIER_1_1
    }
    let extra = c.feature_flags() & !known;
    if extra != 0 {
        return Err(unsupported(format!(
            "feature flags {:?}",
            dxbc::feature_names(extra)
        )));
    }
    let Some(p) = c.part(dxbc::FOURCC_PSV0) else {
        return Ok(());
    };
    let word = |i: usize| -> Result<u32> {
        Ok(u32::from_le_bytes(
            p.get(i..i + 4)
                .ok_or_else(|| invalid("truncated PSV0"))?
                .try_into()
                .unwrap(),
        ))
    };
    let size = word(0)?;
    if size < 24 || size as usize + 4 > p.len() {
        return Err(invalid("bad PSV0 runtime size"));
    }
    if let Some(gs) = &ir.geometry {
        gs.check_psv(p, size)?;
    }
    if size >= 36 && p[28] != stage {
        return Err(invalid("PSV0 stage disagreement"));
    }
    if stage == 5 && size >= 48 && [word(40)?, word(44)?, word(48)?] != ir.threads {
        return Err(invalid("PSV0 group size disagreement"));
    }
    let mut psv = c
        .psv_resources()
        .ok_or_else(|| invalid("bad PSV0 resources"))?;
    if size >= 52 && c.psv_entry_point().as_deref() != Some(&ir.entry) {
        return Err(invalid("PSV0 entry disagreement"));
    }
    for r in &ir.resources {
        let ty = match (r.class, r.kind) {
            (Class::Sampler, _) => 1,
            (Class::Cbv, _) => 2,
            (Class::Srv, Kind::Raw | Kind::AccelerationStructure) => 4,
            (Class::Srv, Kind::Structured { .. }) => 5,
            (Class::Srv, _) => 3,
            (Class::Uav, Kind::Raw) => 7,
            (Class::Uav, Kind::Structured { .. }) => 8,
            (Class::Uav, _) => 6,
        };
        let i = psv
            .iter()
            .position(|p| {
                p.res_type == ty
                    && p.space == r.space
                    && p.lower_bound == r.register
                    && p.upper_bound == r.register
                    && (p.kind == 0 || p.kind == r.kind.dxil())
            })
            .ok_or_else(|| invalid(format!("PSV0 disagrees with {r:?}")))?;
        psv.swap_remove(i);
    }
    if !psv.is_empty() {
        return Err(invalid("extra PSV0 resources"));
    }
    Ok(())
}
