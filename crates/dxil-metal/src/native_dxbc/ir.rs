//! Validate declarations and instruction operands before generating MSL.
//! DXBC already has structured flow. Preserve its nesting and block exits.
//! The resulting register IR keeps every instruction's source word offset.
use super::alu::Alu;
use super::binding;
use super::memory::Memory;
use super::operand::{Extensions, Index, IndexReg, Local, Operand, Reader, Reg, Select};
use super::signature::{self, lanes, SignatureElement};
use super::tess::{HullPhase, PhaseKind, TessDecls, Tessellation};
use super::tokens::{self, Instruction};
use super::Error::{Invalid, Unsupported};
use super::{Binding, Error, Key, Resource, Scalar};
use crate::{
    dxbc::Container, signature::SignatureKind, DescriptorRangeType as Class, RootSignature,
    ShaderStage,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug)]
pub(super) struct Decl {
    pub resource: Resource,
    pub returns: Option<u32>,
    pub read: bool,
    pub write: bool,
    pub counter: bool,
    pub comparison: bool,
    pub non_comparison: bool,
    pub atomic: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Shared {
    pub stride: Option<u32>,
    pub bytes: u32,
    pub atomic: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Dest {
    pub local: Local,
    pub mask: u8,
}

#[derive(Debug)]
pub(super) struct Condition {
    pub src: Operand,
    pub nonzero: bool,
}

#[derive(Debug)]
pub(super) enum Jump {
    Break,
    Continue,
    Return,
    Discard,
}

#[derive(Debug)]
pub(super) enum Op {
    Alu { op: Alu, dst: [Option<Dest>; 2], args: Vec<Operand>, saturate: bool },
    Memory(Memory),
    If(Condition),
    Else,
    Loop,
    Switch(Operand),
    Case(Option<u32>),
    End,
    Jump(Jump, Option<Condition>),
    Barrier { sync: bool, shared: bool, uav: bool, device: bool },
    Stream { emit: bool, cut: bool },
}

#[derive(Debug)]
pub(super) struct Step {
    pub word: usize,
    pub opcode: u32,
    pub op: Op,
}

#[derive(Debug, PartialEq)]
enum Block {
    If,
    Else,
    Loop,
    Switch(BTreeSet<Option<u32>>),
}

#[derive(Debug)]
pub(super) struct Program {
    pub stage: ShaderStage,
    pub optimizations: super::Optimizations,
    pub geometry: super::registers::Declarations,
    pub tess: Option<Tessellation>,
    pub phases: Vec<HullPhase>,
    pub group: Option<[u32; 3]>,
    pub inputs: Vec<SignatureElement>,
    pub outputs: Vec<SignatureElement>,
    pub patch_constants: Vec<SignatureElement>,
    pub locals: BTreeMap<Local, u8>,
    pub indexable_temps: BTreeMap<u32, (u32, u32)>,
    pub resources: HashMap<Key, Decl>,
    pub shared: BTreeMap<u32, Shared>,
    pub immediate: Vec<[u32; 4]>,
    pub code: Vec<Step>,
    pub discards: bool,
    pub early_depth: bool,
    temps: Option<u32>,
    globals: bool,
    written: BTreeMap<Local, u8>,
    tess_decls: TessDecls,
    phase: PhaseKind,
    phase_instances: Option<u32>,
    phase_vicp: [u8; 32],
    phase_vocp: [u8; 32],
    phase_vpc: [u8; 32],
    phase_out: [u8; 32],
    phase_indexed_output: bool,
    phase_vicp_count: Option<u32>,
}

const SAT: u32 = 1 << 13;
const TEST_NONZERO: u32 = 1 << 18;
const PRECISE: u32 = 0x780000;

pub(super) fn controls(actual: u32, allowed: u32) -> Result<(), Error> {
    if actual & !allowed != 0 {
        return Err(Unsupported(format!("instruction flags {:#x}", actual & !allowed)));
    }
    Ok(())
}

impl Program {
    pub fn decode(stage: ShaderStage, c: &Container<'_>, words: &[u32]) -> Result<Self, Error> {
        if matches!(stage, ShaderStage::Hull | ShaderStage::Domain) && (words[0] & 0xffff) != 0x50 {
            return Err(Invalid("hull and domain shaders require SM5.0".into()));
        }
        let instructions = tokens::instructions(words)?;
        let patch_constants = if matches!(stage, ShaderStage::Hull | ShaderStage::Domain) {
            signature::parse_kind(c, stage, SignatureKind::PatchConstant)?
        } else {
            vec![]
        };
        let mut p = Self {
            stage,
            geometry: Default::default(),
            tess: None,
            phases: vec![],
            optimizations: Default::default(),
            group: None,
            inputs: signature::parse(c, stage, true)?,
            outputs: signature::parse(c, stage, false)?,
            patch_constants,
            locals: BTreeMap::new(),
            indexable_temps: BTreeMap::new(),
            resources: HashMap::new(),
            shared: BTreeMap::new(),
            immediate: vec![],
            code: vec![],
            discards: false,
            early_depth: false,
            temps: None,
            globals: false,
            written: BTreeMap::new(),
            tess_decls: TessDecls::default(),
            phase: if stage == ShaderStage::Hull { PhaseKind::None } else { PhaseKind::Main },
            phase_instances: None,
            phase_vicp: [0; 32],
            phase_vocp: [0; 32],
            phase_vpc: [0; 32],
            phase_out: [0; 32],
            phase_indexed_output: false,
            phase_vicp_count: None,
        };
        let mut blocks = vec![];
        for i in instructions {
            p.instruction(&i, &mut blocks).map_err(|e| e.at(i.word, i.opcode()))?;
        }
        if !blocks.is_empty() {
            return Err(Invalid(format!("unterminated block {:?}", blocks.last().unwrap())));
        }
        if stage == ShaderStage::Hull {
            if matches!(p.phase, PhaseKind::None | PhaseKind::HullDecls) {
                return Err(Invalid("hull shader missing phase".into()));
            }
            p.finish_hull_phase(&blocks)?;
            p.tess_decls.validate(stage)?;
            let tess = p.tess_decls.info;
            p.tess = Some(tess);
            let has_cp = p.phases.iter().any(|ph| ph.kind == PhaseKind::ControlPoint);
            if !has_cp {
                if tess.inputs != tess.outputs {
                    return Err(Invalid("pass-through hull shader requires equal input and output control point counts".into()));
                }
                for out in &mut p.outputs {
                    let Some(inp) = p.inputs.iter_mut().find(|i| {
                        i.register == out.register && i.scalar == out.scalar && out.mask & !i.mask == 0
                    }) else {
                        return Err(Invalid(format!(
                            "pass-through hull output {}{} has no matching input",
                            out.semantic_name, out.semantic_index
                        )));
                    };
                    out.declared_mask = out.mask;
                    inp.declared_mask |= out.mask;
                }
            }
            return Ok(p);
        }
        if stage == ShaderStage::Domain {
            p.tess_decls.validate(stage)?;
            let tess = p.tess_decls.info;
            if p.phase_vicp_count.is_some_and(|n| n != tess.inputs) {
                return Err(Invalid("domain vicp count disagrees with dcl_input_control_point_count".into()));
            }
            if let Some(&mask) = p.locals.get(&Local::DomainLocation) {
                let valid = if tess.domain == 2 { 7 } else { 3 };
                if mask & !valid != 0 {
                    return Err(Invalid(format!("vDomain mask {mask:#x} invalid for domain {}", tess.domain)));
                }
            }
            p.tess = Some(tess);
        }
        if stage == ShaderStage::Geometry {
            p.geometry.validate()?;
            if (words[0] & 0xffff) < 0x50
                && (p.geometry.has_instances() || p.locals.contains_key(&Local::GsInstanceId))
            {
                return Err(Invalid("geometry instancing requires SM5".into()));
            }
            if p.locals.contains_key(&Local::GsInstanceId) && !p.geometry.has_instances() {
                return Err(Invalid("vGSInstanceID requires dcl_gsinstances".into()));
            }
        }
        if stage == ShaderStage::Compute {
            if p.group.is_none() {
                return Err(Invalid("missing dcl_thread_group".into()));
            }
            if !p.inputs.is_empty() || !p.outputs.is_empty() {
                return Err(Invalid("compute has graphics signatures".into()));
            }
        }
        for row in &p.inputs {
            if row.read_write_mask & row.mask & !row.declared_mask != 0 {
                return Err(Invalid(format!(
                    "missing input declaration for {}{}",
                    row.semantic_name, row.semantic_index
                )));
            }
        }
        if stage == ShaderStage::Domain {
            for row in &p.patch_constants {
                if row.read_write_mask & row.mask & !row.declared_mask != 0 {
                    return Err(Invalid(format!(
                        "missing patch constant declaration for {}{}",
                        row.semantic_name, row.semantic_index
                    )));
                }
            }
        }
        for row in &p.outputs {
            let written = p.written.get(&row.local(false)).copied().unwrap_or(0);
            if row.mask & !row.read_write_mask & !written != 0 {
                return Err(Invalid(format!("missing write to {}{}", row.semantic_name, row.semantic_index)));
            }
        }
        Ok(p)
    }

    pub fn bindings(&self, root: Option<&RootSignature>) -> Result<Vec<Binding>, Error> {
        let mut used: Vec<_> = self.resources.iter().filter(|(_, d)| d.read || d.write).collect();
        used.sort_by_key(|(k, _)| (k.0 as u32, k.1));
        used.into_iter()
            .enumerate()
            .map(|(i, (&key, d))| {
                if d.counter {
                    if !matches!(self.stage, ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment) {
                        return Err(Unsupported("UAV counter in linked pre-raster stage".into()));
                    }
                    if matches!(d.resource, Resource::StructuredBuffer { stride: 256 }) {
                        return Err(Unsupported(
                            "256-byte counter UAV may encode NVAPI shader extensions (unknown extension slot)".into(),
                        ));
                    }
                }
                let location = binding::resolve(root, self.stage, key, d.resource, i)?;
                if d.counter
                    && !matches!(location, super::Location::Table { .. } | super::Location::Linear { .. })
                {
                    return Err(Invalid(format!("UAV counter {} needs a descriptor slot", binding::name(key))));
                }
                Ok(Binding {
                    class: key.0,
                    register: key.1,
                    resource: d.resource,
                    location,
                    read: d.read,
                    write: d.write,
                    counter: d.counter,
                    comparison: d.comparison,
                    atomic: d.atomic,
                    filter_samplers: None,
                })
            })
            .collect()
    }

    fn finish_hull_phase(&mut self, blocks: &[Block]) -> Result<(), Error> {
        if !blocks.is_empty() {
            return Err(Invalid("unterminated block at hull phase boundary".into()));
        }
        if matches!(self.phase, PhaseKind::ControlPoint | PhaseKind::Fork | PhaseKind::Join) {
            if !matches!(self.code.last().map(|s| &s.op), Some(Op::Jump(Jump::Return, None))) {
                return Err(Invalid("hull phase missing trailing ret".into()));
            }
            if let Some(n) = self.phase_vicp_count {
                if n != self.tess_decls.info.inputs {
                    return Err(Invalid("hull vicp count disagrees with dcl_input_control_point_count".into()));
                }
            }
            let instances = self.phase_instances.unwrap_or(1);
            self.phases.push(HullPhase {
                kind: self.phase,
                instances,
                locals: std::mem::take(&mut self.locals),
                indexable_temps: std::mem::take(&mut self.indexable_temps),
                code: std::mem::take(&mut self.code),
                has_indexed_output: self.phase_indexed_output,
            });
            self.temps = None;
            self.written.clear();
            self.phase_instances = None;
            self.phase_vicp = [0; 32];
            self.phase_vocp = [0; 32];
            self.phase_vpc = [0; 32];
            self.phase_out = [0; 32];
            self.phase_indexed_output = false;
            self.phase_vicp_count = None;
        }
        Ok(())
    }

    fn index_reg(&mut self, reg: IndexReg, lane: u8) -> Result<(), Error> {
        match reg {
            IndexReg::Temp(n) => self.local(Local::Temp(n), 1 << lane),
            IndexReg::OutputControlPointId => {
                if self.stage == ShaderStage::Hull && self.phase == PhaseKind::ControlPoint {
                    Ok(())
                } else {
                    Err(Invalid("vOutputControlPointID outside hull control-point phase".into()))
                }
            }
            IndexReg::ForkInstanceId => {
                if self.stage == ShaderStage::Hull && self.phase == PhaseKind::Fork {
                    Ok(())
                } else {
                    Err(Invalid("vForkInstanceID outside hull fork phase".into()))
                }
            }
            IndexReg::JoinInstanceId => {
                if self.stage == ShaderStage::Hull && self.phase == PhaseKind::Join {
                    Ok(())
                } else {
                    Err(Invalid("vJoinInstanceID outside hull join phase".into()))
                }
            }
        }
    }

    fn instruction(&mut self, i: &Instruction<'_>, blocks: &mut Vec<Block>) -> Result<(), Error> {
        let opcode = i.opcode();
        let token = i.words[0];
        let flags = token & 0xfff800;
        if opcode == 53 {
            return match token >> 11 {
                0 | 1 => Ok(()), // comments and debug metadata
                3 if self.code.is_empty()
                    && self.immediate.is_empty()
                    && (self.stage != ShaderStage::Hull || self.phase == PhaseKind::HullDecls) =>
                {
                    let data = &i.words[2..];
                    if data.is_empty() || !data.len().is_multiple_of(4) || data.len() > 4096 * 4 {
                        return Err(Invalid("invalid immediate constant buffer length".into()));
                    }
                    self.immediate = data.chunks_exact(4).map(|v| v.try_into().unwrap()).collect();
                    Ok(())
                }
                3 => Err(Invalid("late or duplicate immediate constant buffer".into())),
                class => Err(Unsupported(format!("custom data class {class}"))),
            };
        }
        if matches!(opcode, 113..=116) {
            if self.stage != ShaderStage::Hull {
                return Err(Invalid("hull phase opcode outside hull shader".into()));
            }
            if token >> 31 != 0 || flags != 0 || i.words.len() != 1 {
                return Err(Invalid("malformed hull phase marker".into()));
            }
            let next = match (opcode, self.phase) {
                (113, PhaseKind::None) => PhaseKind::HullDecls,
                (114, PhaseKind::HullDecls) => {
                    self.tess_decls.validate(ShaderStage::Hull)?;
                    PhaseKind::ControlPoint
                }
                (115, PhaseKind::HullDecls | PhaseKind::ControlPoint | PhaseKind::Fork) => {
                    self.tess_decls.validate(ShaderStage::Hull)?;
                    PhaseKind::Fork
                }
                (116, PhaseKind::HullDecls | PhaseKind::ControlPoint | PhaseKind::Fork | PhaseKind::Join) => {
                    self.tess_decls.validate(ShaderStage::Hull)?;
                    PhaseKind::Join
                }
                _ => return Err(Invalid(format!("unexpected hull phase {opcode:#x} after {:?}", self.phase))),
            };
            self.finish_hull_phase(blocks)?;
            self.phase = next;
            return Ok(());
        }
        if self.stage == ShaderStage::Hull && self.phase == PhaseKind::None {
            return Err(Invalid("hull shader must begin with hs_decls".into()));
        }
        let mut r = Reader(&i.words[1..]);
        if matches!(opcode, 88..=106 | 143 | 147..=162 | 206) {
            if !self.code.is_empty() {
                return Err(Invalid("declaration after executable code".into()));
            }
            if token >> 31 != 0 {
                return Err(Unsupported("extended declaration".into()));
            }
            self.declare(opcode, flags, &mut r)?;
            return r.finish();
        }
        if self.stage == ShaderStage::Hull && self.phase == PhaseKind::HullDecls {
            return Err(Invalid("executable instruction inside hs_decls".into()));
        }
        if matches!(blocks.last(),Some(Block::Switch(labels)) if labels.is_empty()) && !matches!(opcode, 6 | 10 | 23) {
            return Err(Invalid("instruction before first switch label".into()));
        }
        let op = if matches!(opcode, 45 | 61 | 69..=74 | 109 | 121 | 126..=128 | 163..=189) {
            let ext = Extensions::read(token, &mut r)?;
            Op::Memory(Memory::decode(self, opcode, flags, ext, &mut r)?)
        } else if token >> 31 != 0 {
            return Err(Unsupported("extended non-resource instruction".into()));
        } else if let Some(alu) = Alu::decode(opcode) {
            if matches!(alu, Alu::Ddx | Alu::Ddy | Alu::CoarseX | Alu::CoarseY | Alu::FineX | Alu::FineY)
                && self.stage != ShaderStage::Fragment
            {
                return Err(Invalid("derivative outside pixel shader".into()));
            }
            controls(flags, SAT | PRECISE)?;
            let saturate = flags & SAT != 0;
            if saturate && alu.result() != Scalar::Float && !matches!(alu, Alu::Mov | Alu::Movc) {
                return Err(Invalid(format!("saturate on integer {alu:?}")));
            }
            let pair = alu.second().is_some();
            let dst = [self.dest(r.operand()?, pair)?, if pair { self.dest(r.operand()?, true)? } else { None }];
            let mask = dst.iter().flatten().fold(0, |m, d| m | d.mask);
            if mask == 0 {
                return Err(Invalid("both destinations are null".into()));
            }
            if let [Some(a), Some(b)] = dst {
                if a.local == b.local && a.mask & b.mask != 0 {
                    return Err(Invalid("overlapping destinations".into()));
                }
            }
            let args =
                alu.inputs().iter().map(|_| self.source(&mut r, alu.read_mask(mask))).collect::<Result<_, _>>()?;
            Op::Alu { op: alu, dst, args, saturate }
        } else {
            let conditional = matches!(opcode, 3 | 8 | 13 | 31 | 63);
            controls(
                flags,
                if conditional {
                    TEST_NONZERO
                } else if opcode == 190 {
                    0x7800
                } else {
                    0
                },
            )?;
            let cond = if conditional {
                let src = self.condition(&mut r)?;
                Some(Condition { src, nonzero: flags & TEST_NONZERO != 0 })
            } else {
                None
            };
            match opcode {
                2 | 3 if !blocks.iter().any(|b| matches!(b, Block::Loop | Block::Switch(_))) => {
                    return Err(Invalid("break outside loop or switch".into()))
                }
                7 | 8 if !blocks.contains(&Block::Loop) => return Err(Invalid("continue outside loop".into())),
                2 | 3 => Op::Jump(Jump::Break, cond),
                7 | 8 => Op::Jump(Jump::Continue, cond),
                9 | 19 | 20 | 117..=119 if self.stage == ShaderStage::Geometry => {
                    self.geometry.event(opcode, &mut r)?
                }
                9 | 19 | 20 | 117..=119 => return Err(Invalid("geometry event outside geometry shader".into())),
                13 if self.stage == ShaderStage::Fragment => {
                    self.discards = true;
                    Op::Jump(Jump::Discard, cond)
                }
                13 => return Err(Invalid("discard outside pixel shader".into())),
                31 => {
                    blocks.push(Block::If);
                    Op::If(cond.unwrap())
                }
                18 if blocks.last() == Some(&Block::If) => {
                    *blocks.last_mut().unwrap() = Block::Else;
                    Op::Else
                }
                48 => {
                    blocks.push(Block::Loop);
                    Op::Loop
                }
                21 if matches!(blocks.last(), Some(Block::If | Block::Else)) => {
                    blocks.pop();
                    Op::End
                }
                22 if blocks.last() == Some(&Block::Loop) => {
                    blocks.pop();
                    Op::End
                }
                76 => {
                    blocks.push(Block::Switch(BTreeSet::new()));
                    Op::Switch(self.condition(&mut r)?)
                }
                6 | 10 => {
                    let Some(Block::Switch(labels)) = blocks.last_mut() else {
                        return Err(Invalid("label outside switch".into()));
                    };
                    // Empty labels may share one body. D3D disallows falling
                    // through a nonempty body to the next label.
                    match self.code.last().map(|s| &s.op) {
                        Some(
                            Op::Switch(_) | Op::Case(_) | Op::Jump(Jump::Break | Jump::Continue | Jump::Return, None),
                        ) => (),
                        Some(Op::End) => {
                            return Err(Unsupported(
                                "switch label following nested branch without explicit exit".into(),
                            ))
                        }
                        _ => return Err(Invalid("switch case falls through".into())),
                    }
                    let label = if opcode == 6 {
                        let a = r.operand()?;
                        a.plain()?;
                        let (Reg::Literal(v), Select::Scalar) = (a.reg, a.select) else {
                            return Err(Invalid("expected integer case literal".into()));
                        };
                        Some(v[0])
                    } else {
                        None
                    };
                    if !labels.insert(label) {
                        return Err(Invalid("duplicate switch label".into()));
                    }
                    Op::Case(label)
                }
                23 if matches!(blocks.last(), Some(Block::Switch(_))) => {
                    blocks.pop();
                    Op::End
                }
                23 => return Err(Invalid("mismatched endswitch".into())),
                18 | 21 | 22 => return Err(Invalid("mismatched else/endif/endloop".into())),
                58 => return r.finish(),
                62 | 63 => Op::Jump(Jump::Return, cond),
                190 if self.stage == ShaderStage::Compute => {
                    if flags == 0 {
                        return Err(Invalid("sync requires at least one scope flag".into()));
                    }
                    if flags & 0x6000 == 0x6000 {
                        return Err(Invalid("sync cannot combine group and global UAV scopes".into()));
                    }
                    Op::Barrier {
                        sync: flags & 0x0800 != 0,
                        shared: flags & 0x1000 != 0,
                        uav: flags & 0x6000 != 0,
                        device: flags & 0x4000 != 0,
                    }
                }
                190 => return Err(Invalid("sync outside compute shader".into())),
                191..=202 => return Err(Unsupported("double precision".into())),
                _ => return Err(Unsupported(format!("unimplemented instruction {opcode}"))),
            }
        };
        if blocks.len() > 64 {
            return Err(Invalid("control flow nesting exceeds 64".into()));
        }
        r.finish()?;
        self.code.push(Step { word: i.word, opcode, op });
        Ok(())
    }

    fn condition(&mut self, r: &mut Reader<'_>) -> Result<Operand, Error> {
        let src = self.source(r, 1)?;
        src.plain()?;
        let lanes = src.lanes()?;
        if lanes != [lanes[0]; 4] {
            return Err(Invalid("condition must select a scalar".into()));
        }
        Ok(src)
    }

    fn declare_tess_sig(
        rows: &mut [SignatureElement],
        reg: u32,
        mask: u8,
        system: u32,
        allow_plain_sysval: bool,
    ) -> Result<(), Error> {
        let mut covered = 0u8;
        for row in rows.iter_mut().filter(|s| s.register == reg && s.mask & mask != 0) {
            let bits = row.mask & mask;
            if system != 0 && row.system_value != system {
                return Err(Invalid(format!(
                    "conflicting system value {system} for {}{} (expected {})",
                    row.semantic_name, row.semantic_index, row.system_value
                )));
            }
            if system == 0 && !allow_plain_sysval && row.system_value != 0 {
                return Err(Invalid(format!(
                    "missing system value declaration for {}{}",
                    row.semantic_name, row.semantic_index
                )));
            }
            row.declared_mask |= bits;
            covered |= bits;
        }
        if covered != mask {
            return Err(Invalid(format!("signature does not cover register {reg} mask {mask:#x}")));
        }
        Ok(())
    }

    fn declare(&mut self, op: u32, flags: u32, r: &mut Reader<'_>) -> Result<(), Error> {
        if self.stage == ShaderStage::Hull {
            let is_global = matches!(op, 88..=90 | 106 | 147..=152 | 156..=162);
            if self.phase == PhaseKind::HullDecls && !is_global {
                return Err(Invalid(format!("declaration {op:#x} disallowed inside hs_decls")));
            }
            if self.phase != PhaseKind::HullDecls && is_global {
                return Err(Invalid(format!("global declaration {op:#x} outside hs_decls")));
            }
        }
        match op {
            91 => {
                controls(flags, 0)?;
                let a = r.operand()?;
                let _mask = a.mask()?;
                let count = r.word()?;
                let base = match a.reg {
                    Reg::Local(Local::Input(b) | Local::Output(b) | Local::Vertex(_, b))
                    | Reg::InputControlPoint(Index { relative: None, .. }, b)
                    | Reg::OutputControlPoint(Index { relative: None, .. }, b)
                    | Reg::PatchConstant(Index { base: b, relative: None }) => b,
                    _ => return Err(Invalid("invalid dcl_indexrange operand".into())),
                };
                if count == 0 || base.checked_add(count).is_none_or(|e| e > 32) {
                    return Err(Invalid(format!("invalid dcl_indexrange {base}..+{count}")));
                }
            }
            92..=94 | 143 | 206 if self.stage == ShaderStage::Geometry => self.geometry.declare(op, flags, r)?,
            92..=94 | 143 | 206 => return Err(Invalid("geometry declaration outside geometry shader".into())),
            147..=152 if matches!(self.stage, ShaderStage::Hull | ShaderStage::Domain) => {
                self.tess_decls.declare(self.stage, op, flags, r)?;
            }
            147..=152 => return Err(Invalid("tessellation declaration outside hull/domain shader".into())),
            153 if self.stage == ShaderStage::Hull && self.phase == PhaseKind::Fork => {
                controls(flags, 0)?;
                let n = r.word()?;
                if !(1..=1024).contains(&n) || self.phase_instances.replace(n).is_some() {
                    return Err(Invalid(format!("invalid or duplicate fork phase instance count {n}")));
                }
            }
            154 if self.stage == ShaderStage::Hull && self.phase == PhaseKind::Join => {
                controls(flags, 0)?;
                let n = r.word()?;
                if !(1..=1024).contains(&n) || self.phase_instances.replace(n).is_some() {
                    return Err(Invalid(format!("invalid or duplicate join phase instance count {n}")));
                }
            }
            153 | 154 => return Err(Invalid("hull instance count declaration in wrong phase".into())),
            95..=103 if matches!(self.stage, ShaderStage::Hull | ShaderStage::Domain) => {
                let input = op <= 100;
                if matches!(op, 98..=100) {
                    return Err(Invalid("pixel input declaration outside pixel shader".into()));
                }
                controls(flags, 0)?;
                let a = r.operand()?;
                let mask = a.mask()?;
                let system = if matches!(op, 96 | 97 | 102 | 103) { r.word()? } else { 0 };
                if input {
                    match a.reg {
                        Reg::Local(Local::PrimitiveId) => {
                            if op != 95 || a.select != Select::Scalar {
                                return Err(Invalid("invalid vPrim declaration".into()));
                            }
                            self.locals.insert(Local::PrimitiveId, 1);
                            if let Some(row) = self.inputs.iter_mut().find(|s| s.register == u32::MAX) {
                                row.declared_mask = 1;
                            }
                        }
                        Reg::Local(Local::OutputControlPointId)
                            if self.stage == ShaderStage::Hull && self.phase == PhaseKind::ControlPoint =>
                        {
                            if op != 95 || a.select != Select::Scalar {
                                return Err(Invalid("invalid vOutputControlPointID declaration".into()));
                            }
                            self.locals.insert(Local::OutputControlPointId, 1);
                        }
                        Reg::Local(Local::ForkInstanceId)
                            if self.stage == ShaderStage::Hull && self.phase == PhaseKind::Fork =>
                        {
                            if op != 95 || a.select != Select::Scalar {
                                return Err(Invalid("invalid vForkInstanceID declaration".into()));
                            }
                            self.locals.insert(Local::ForkInstanceId, 1);
                        }
                        Reg::Local(Local::JoinInstanceId)
                            if self.stage == ShaderStage::Hull && self.phase == PhaseKind::Join =>
                        {
                            if op != 95 || a.select != Select::Scalar {
                                return Err(Invalid("invalid vJoinInstanceID declaration".into()));
                            }
                            self.locals.insert(Local::JoinInstanceId, 1);
                        }
                        Reg::Local(Local::DomainLocation) if self.stage == ShaderStage::Domain => {
                            if op != 95 || self.locals.insert(Local::DomainLocation, mask).is_some() {
                                return Err(Invalid("invalid or duplicate vDomain declaration".into()));
                            }
                        }
                        Reg::InputControlPoint(Index { base: count, relative: None }, reg) if reg < 32 => {
                            if !(1..=32).contains(&count)
                                || self.phase_vicp_count.is_some_and(|old| old != count)
                            {
                                return Err(Invalid(format!("invalid or conflicting vicp count {count}")));
                            }
                            self.phase_vicp_count = Some(count);
                            Self::declare_tess_sig(&mut self.inputs, reg, mask, system, true)?;
                            self.phase_vicp[reg as usize] |= mask;
                        }
                        Reg::OutputControlPoint(Index { base: count, relative: None }, reg)
                            if self.stage == ShaderStage::Hull
                                && matches!(self.phase, PhaseKind::Fork | PhaseKind::Join)
                                && reg < 32 =>
                        {
                            if count != self.tess_decls.info.outputs {
                                return Err(Invalid(format!("vocp count {count} disagrees with hull outputs")));
                            }
                            Self::declare_tess_sig(&mut self.outputs, reg, mask, system, true)?;
                            self.phase_vocp[reg as usize] |= mask;
                        }
                        Reg::PatchConstant(Index { base: reg, relative: None })
                            if reg < 32
                                && (self.stage == ShaderStage::Domain
                                    || (self.stage == ShaderStage::Hull && self.phase == PhaseKind::Join)) =>
                        {
                            Self::declare_tess_sig(&mut self.patch_constants, reg, mask, system, true)?;
                            self.phase_vpc[reg as usize] |= mask;
                        }
                        _ => return Err(Invalid(format!("invalid tessellation input {:?} in {:?}", a.reg, self.phase))),
                    }
                } else {
                    let Reg::Local(Local::Output(reg)) = a.reg else {
                        return Err(Invalid(format!("invalid tessellation output {:?}", a.reg)));
                    };
                    if reg >= 32 {
                        return Err(Invalid(format!("tessellation output o{reg} out of range")));
                    }
                    let target = if self.stage == ShaderStage::Hull
                        && matches!(self.phase, PhaseKind::Fork | PhaseKind::Join)
                    {
                        &mut self.patch_constants
                    } else {
                        &mut self.outputs
                    };
                    signature::declare(target, false, Local::Output(reg), mask, system, 0)?;
                    self.phase_out[reg as usize] |= mask;
                    *self.locals.entry(Local::Output(reg)).or_default() |= mask;
                }
            }
            95..=103 => {
                let input = op <= 100;
                let ps = matches!(op, 98..=100);
                controls(flags, if ps { 0x7800 } else { 0 })?;
                let a = r.operand()?;
                let mask = a.mask()?;
                let Reg::Local(local) = a.reg else { return Err(Invalid("invalid stage register".into())) };
                if self.stage == ShaderStage::Geometry
                    && matches!(local, Local::PrimitiveId | Local::GsInstanceId)
                {
                    if op != 95 || a.select != Select::Scalar || self.locals.insert(local, mask).is_some() {
                        return Err(Invalid(format!("invalid or duplicate geometry system input {local:?}")));
                    }
                    // These registers stand outside the per-vertex array.
                    // Some containers also list vPrim in the input signature.
                    if local == Local::PrimitiveId {
                        if let Some(row) = self.inputs.iter_mut().find(|s| s.register == u32::MAX) {
                            row.declared_mask = 1;
                        }
                    }
                    return Ok(());
                }
                let local = if self.stage == ShaderStage::Geometry && input {
                    let Local::Vertex(n, reg) = local else {
                        return Err(Invalid("geometry input requires a primitive vertex count".into()));
                    };
                    self.geometry.vertices(n)?;
                    Local::Input(reg)
                } else {
                    local
                };
                let system = if matches!(op, 96 | 97 | 99 | 100 | 102 | 103) { r.word()? } else { 0 };
                if self.stage == ShaderStage::Compute {
                    let valid = match local {
                        Local::Dispatch | Local::Group | Local::Thread => 7,
                        Local::Flat => 1,
                        _ => 0,
                    };
                    if op != 95 || mask & !valid != 0 || self.locals.contains_key(&local) {
                        return Err(Invalid(format!("invalid compute input {local:?} mask {mask:#x}")));
                    }
                } else {
                    if (input && (ps != (self.stage == ShaderStage::Fragment) || !matches!(local, Local::Input(_))))
                        || (!input && !matches!(local, Local::Output(_) | Local::Depth))
                    {
                        return Err(Invalid(format!("wrong stage declaration for {local:?}")));
                    }
                    signature::declare(
                        if input { &mut self.inputs } else { &mut self.outputs },
                        input,
                        local,
                        mask,
                        system,
                        flags >> 11,
                    )?;
                }
                *self.locals.entry(local).or_default() |= mask;
            }
            104 => {
                controls(flags, 0)?;
                let n = r.word()?;
                if n > 4096 || self.temps.replace(n).is_some() {
                    return Err(Invalid("invalid or duplicate dcl_temps".into()));
                }
            }
            105 => {
                controls(flags, 0)?;
                let slot = r.word()?;
                let count = r.word()?;
                let comps = r.word()?;
                let used: u32 = self.indexable_temps.values().map(|&(c, _)| c).sum();
                if slot >= 4096
                    || count == 0
                    || !(1..=4).contains(&comps)
                    || count > 4096 - used
                    || self.indexable_temps.insert(slot, (count, comps)).is_some()
                {
                    return Err(Invalid(format!(
                        "invalid or duplicate dcl_indexableTemp x{slot}[{count}], {comps}"
                    )));
                }
            }
            106 => {
                // Conservatively keep instruction order and precision even if
                // refactoring is permitted. Raw/structured enablement is a cap.
                controls(flags, 0x800 | 0x2000 | 0x4000)?;
                if self.globals {
                    return Err(Invalid("duplicate dcl_globalFlags".into()));
                }
                self.globals = true;
                self.early_depth = flags & 0x2000 != 0;
                if self.early_depth && self.stage != ShaderStage::Fragment {
                    return Err(Invalid("early depth outside pixel shader".into()));
                }
            }
            155 => {
                controls(flags, 0)?;
                if self.stage != ShaderStage::Compute || self.group.is_some() {
                    return Err(Invalid("unexpected dcl_thread_group".into()));
                }
                self.group = Some(tokens::group_size([r.word()?, r.word()?, r.word()?])?);
            }
            159 | 160 => {
                controls(flags, 0)?;
                let a = r.operand()?;
                a.plain()?;
                let Reg::Shared(id) = a.reg else { return Err(Invalid("expected group-shared register".into())) };
                let stride = if op == 160 { Some(stride(r.word()?)?) } else { None };
                let bytes = r
                    .word()?
                    .checked_mul(stride.unwrap_or(1))
                    .ok_or_else(|| Invalid("group-shared size overflow".into()))?;
                let used: u32 = self.shared.values().map(|g| g.bytes).sum();
                if self.stage != ShaderStage::Compute
                    || bytes == 0
                    || !bytes.is_multiple_of(4)
                    || bytes > 32768 - used
                    || self.shared.insert(id, Shared { stride, bytes, atomic: false }).is_some()
                {
                    return Err(Invalid(format!("invalid group-shared allocation g{id} ({bytes} bytes)")));
                }
            }
            _ => {
                let a = r.operand()?;
                a.plain()?;
                let mut returns = None;
                let mut counter = false;
                let (key, resource) = match op {
                    89 => {
                        controls(flags, 0x800)?;
                        let Reg::Constant(slot, Index { base: vectors, relative: None }) = a.reg else {
                            return Err(Invalid("expected constant buffer declaration".into()));
                        };
                        if vectors == 0 {
                            return Err(Unsupported("unsized constant buffer declaration".into()));
                        }
                        if vectors > 4096 {
                            return Err(Invalid(format!("cb{slot} has {vectors} vectors")));
                        }
                        ((Class::Cbv, slot), Resource::ConstantBuffer { vectors })
                    }
                    90 => {
                        controls(flags, 0)?;
                        (a.handle(Class::Sampler)?, Resource::Sampler)
                    }
                    88 | 156 => {
                        controls(flags, 0xf800)?;
                        let raw = r.word()?;
                        let t = scalar(raw)?;
                        returns = Some(raw);
                        let resource = match flags >> 11 {
                            1 => Resource::TypedBuffer(t),
                            3 => Resource::Texture2D(t),
                            6 if op == 88 => Resource::TextureCube(t),
                            6 => return Err(Invalid("a cube cannot be bound as a UAV".into())),
                            8 => Resource::Texture2DArray(t),
                            n => return Err(Unsupported(format!("typed resource dimension {n}"))),
                        };
                        (a.handle(if op == 88 { Class::Srv } else { Class::Uav })?, resource)
                    }
                    157 | 158 | 161 | 162 => {
                        controls(flags, if op == 158 { 0x0080_0000 } else { 0 })?;
                        counter = op == 158 && flags & 0x0080_0000 != 0;
                        let resource = if matches!(op, 158 | 162) {
                            Resource::StructuredBuffer { stride: stride(r.word()?)? }
                        } else {
                            Resource::RawBuffer
                        };
                        (a.handle(if op <= 158 { Class::Uav } else { Class::Srv })?, resource)
                    }
                    _ => unreachable!(),
                };
                if self
                    .resources
                    .insert(
                        key,
                        Decl {
                            resource,
                            returns,
                            read: false,
                            write: false,
                            counter,
                            comparison: false,
                            non_comparison: false,
                            atomic: false,
                        },
                    )
                    .is_some()
                {
                    return Err(Invalid(format!("duplicate declaration for {}", binding::name(key))));
                }
            }
        }
        Ok(())
    }

    fn local(&mut self, local: Local, mask: u8) -> Result<(), Error> {
        let local = match (self.stage, local) {
            // dcl_gsinstances itself makes this scalar available. Some
            // producers additionally declare it with dcl_input.
            (ShaderStage::Geometry, Local::GsInstanceId)
                if self.geometry.has_instances() && mask == 1 => return Ok(()),
            (ShaderStage::Geometry, Local::Vertex(i, reg)) if i < self.geometry.info.input_vertices => {
                Local::Input(reg)
            }
            (ShaderStage::Hull, Local::OutputControlPointId)
                if self.phase == PhaseKind::ControlPoint && mask == 1 => return Ok(()),
            (ShaderStage::Hull, Local::ForkInstanceId)
                if self.phase == PhaseKind::Fork && mask == 1 => return Ok(()),
            (ShaderStage::Hull, Local::JoinInstanceId)
                if self.phase == PhaseKind::Join && mask == 1 => return Ok(()),
            (_, Local::Vertex(..)) | (ShaderStage::Geometry, Local::Input(_)) => {
                return Err(Invalid(format!("invalid primitive input {local:?}")))
            }
            _ => local,
        };
        if let Local::IndexedTemp(slot, idx) = local {
            let Some(&(count, comps)) = self.indexable_temps.get(&slot) else {
                return Err(Invalid(format!("undeclared x{slot}")));
            };
            let valid_mask = (1u8 << comps) - 1;
            if mask & !valid_mask != 0 {
                return Err(Invalid(format!("x{slot} lanes {mask:#x} exceed {comps} components")));
            }
            if idx.relative.is_none() && idx.base >= count {
                return Err(Invalid(format!("x{slot}[{}] exceeds {count}", idx.base)));
            }
            if let Some((reg, lane)) = idx.relative {
                self.index_reg(reg, lane)?;
            }
            return Ok(());
        }
        if let Local::Temp(i) = local {
            if i >= self.temps.unwrap_or(0) {
                return Err(Invalid(format!("r{i} outside dcl_temps")));
            }
            self.locals.insert(local, 15);
        }
        if self.locals.get(&local).copied().unwrap_or(0) & mask != mask {
            return Err(Invalid(format!("undeclared {local:?} lanes {mask:#x}")));
        }
        Ok(())
    }

    pub fn dest(&mut self, a: Operand, allow_null: bool) -> Result<Option<Dest>, Error> {
        a.plain()?;
        if allow_null && a.reg == Reg::Null && a.select == Select::None {
            return Ok(None);
        }
        let mask = a.mask()?;
        match a.reg {
            Reg::Local(local @ (Local::Temp(_) | Local::IndexedTemp(..) | Local::Output(_) | Local::Depth)) => {
                self.local(local, mask)?;
                if !matches!(local, Local::IndexedTemp(..)) {
                    *self.written.entry(local).or_default() |= mask;
                }
                Ok(Some(Dest { local, mask }))
            }
            Reg::Local(local @ Local::IndexedOutput(base, idx_reg, lane))
                if self.stage == ShaderStage::Hull
                    && matches!(self.phase, PhaseKind::Fork | PhaseKind::Join) =>
            {
                if base >= 32 {
                    return Err(Invalid(format!("indexed output base o{base} out of range")));
                }
                self.index_reg(idx_reg, lane)?;
                self.phase_indexed_output = true;
                Ok(Some(Dest { local, mask }))
            }
            _ => Err(Invalid(format!("invalid destination {:?}", a.reg))),
        }
    }

    pub fn source(&mut self, r: &mut Reader<'_>, mask: u8) -> Result<Operand, Error> {
        self.value(r.operand()?, mask)
    }

    pub fn value(&mut self, a: Operand, mask: u8) -> Result<Operand, Error> {
        let swizzle = a.lanes()?;
        let used = lanes(mask).fold(0, |m, i| m | (1 << swizzle[i as usize]));
        let index = match a.reg {
            Reg::Local(local) => {
                self.local(local, used)?;
                None
            }
            Reg::Literal(_) => None,
            Reg::Constant(slot, index) => {
                let d = self.access((Class::Cbv, slot), true, false)?;
                let Resource::ConstantBuffer { vectors } = d.resource else { unreachable!() };
                if index.relative.is_none() && index.base >= vectors {
                    return Err(Invalid(format!("cb{slot}[{}] exceeds {vectors} vectors", index.base)));
                }
                Some(index)
            }
            Reg::ImmediateBuffer(index) => {
                if self.immediate.is_empty()
                    || (index.relative.is_none() && index.base as usize >= self.immediate.len())
                {
                    return Err(Invalid("immediate constant buffer absent or index out of range".into()));
                }
                Some(index)
            }
            Reg::InputControlPoint(cp, reg) => {
                if !matches!(self.stage, ShaderStage::Hull | ShaderStage::Domain) || reg >= 32 {
                    return Err(Invalid(format!("invalid vicp[{cp:?}][{reg}]")));
                }
                let limit = self.phase_vicp_count.unwrap_or(self.tess_decls.info.inputs);
                if cp.relative.is_none() && cp.base >= limit {
                    return Err(Invalid(format!("vicp control point {} exceeds {limit}", cp.base)));
                }
                if self.phase_vicp[reg as usize] & used != used {
                    return Err(Invalid(format!("undeclared vicp[*][{reg}] lanes {used:#x}")));
                }
                Some(cp)
            }
            Reg::OutputControlPoint(cp, reg) => {
                if self.stage != ShaderStage::Hull
                    || !matches!(self.phase, PhaseKind::Fork | PhaseKind::Join)
                    || reg >= 32
                {
                    return Err(Invalid(format!("invalid vocp[{cp:?}][{reg}]")));
                }
                let limit = self.tess_decls.info.outputs;
                if cp.relative.is_none() && cp.base >= limit {
                    return Err(Invalid(format!("vocp control point {} exceeds {limit}", cp.base)));
                }
                if self.phase_vocp[reg as usize] & used != used {
                    return Err(Invalid(format!("undeclared vocp[*][{reg}] lanes {used:#x}")));
                }
                Some(cp)
            }
            Reg::PatchConstant(idx) => {
                if !(self.stage == ShaderStage::Domain
                    || (self.stage == ShaderStage::Hull && self.phase == PhaseKind::Join))
                {
                    return Err(Invalid("vpc read outside domain or hull join phase".into()));
                }
                if idx.relative.is_none() {
                    if idx.base >= 32 || self.phase_vpc[idx.base as usize] & used != used {
                        return Err(Invalid(format!("undeclared vpc{} lanes {used:#x}", idx.base)));
                    }
                } else if idx.base >= 32 || self.phase_vpc.iter().all(|&m| m & used == 0) {
                    return Err(Invalid(format!("undeclared indexed vpc lanes {used:#x}")));
                }
                Some(idx)
            }
            _ => return Err(Invalid(format!("invalid value source {:?}", a.reg))),
        };
        if let Some(Index { relative: Some((reg, lane)), .. }) = index {
            self.index_reg(reg, lane)?;
        }
        Ok(a)
    }

    pub fn access(&mut self, key: Key, read: bool, write: bool) -> Result<&mut Decl, Error> {
        let d = self.resources.get_mut(&key).ok_or_else(|| Invalid(format!("undeclared {}", binding::name(key))))?;
        d.read |= read;
        d.write |= write;
        Ok(d)
    }
}

fn stride(n: u32) -> Result<u32, Error> {
    if n == 0 || !n.is_multiple_of(4) || n > 2048 {
        return Err(Invalid(format!("structured stride {n}")));
    }
    Ok(n)
}

fn scalar(returns: u32) -> Result<Scalar, Error> {
    match returns {
        0x1111 | 0x2222 | 0x5555 => Ok(Scalar::Float),
        0x3333 => Ok(Scalar::Int),
        0x4444 => Ok(Scalar::Uint),
        _ => Err(Unsupported(format!("resource return types {returns:#06x}"))),
    }
}
