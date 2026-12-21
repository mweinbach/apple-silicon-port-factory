//! Validate declarations and instruction operands before generating MSL.
//! DXBC already has structured flow. Preserve its nesting and block exits.
//! The resulting register IR keeps every instruction's source word offset.
use super::alu::Alu;
use super::binding;
use super::memory::Memory;
use super::operand::{Extensions, Index, Local, Operand, Reader, Reg, Select};
use super::signature::{self, lanes, SignatureElement};
use super::tokens::{self, Instruction};
use super::Error::{Invalid, Unsupported};
use super::{Binding, Error, Key, Resource, Scalar};
use crate::{dxbc::Container, DescriptorRangeType as Class, RootSignature, ShaderStage};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug)]
pub(super) struct Decl {
    pub resource: Resource,
    pub returns: Option<u32>,
    pub read: bool,
    pub write: bool,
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
    GroupBarrier,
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
    pub group: Option<[u32; 3]>,
    pub inputs: Vec<SignatureElement>,
    pub outputs: Vec<SignatureElement>,
    pub locals: BTreeMap<Local, u8>,
    pub resources: HashMap<Key, Decl>,
    pub shared: BTreeMap<u32, Shared>,
    pub immediate: Vec<[u32; 4]>,
    pub code: Vec<Step>,
    pub discards: bool,
    pub early_depth: bool,
    temps: Option<u32>,
    globals: bool,
    written: BTreeMap<Local, u8>,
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
        let instructions = tokens::instructions(words)?;
        let mut p = Self {
            stage,
            geometry: Default::default(),
            optimizations: Default::default(),
            group: None,
            inputs: signature::parse(c, stage, true)?,
            outputs: signature::parse(c, stage, false)?,
            locals: BTreeMap::new(),
            resources: HashMap::new(),
            shared: BTreeMap::new(),
            immediate: vec![],
            code: vec![],
            discards: false,
            early_depth: false,
            temps: None,
            globals: false,
            written: BTreeMap::new(),
        };
        let mut blocks = vec![];
        for i in instructions {
            p.instruction(&i, &mut blocks).map_err(|e| e.at(i.word, i.opcode()))?;
        }
        if !blocks.is_empty() {
            return Err(Invalid(format!("unterminated block {:?}", blocks.last().unwrap())));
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
                let location = binding::resolve(root, self.stage, key, d.resource, i)?;
                Ok(Binding {
                    class: key.0,
                    register: key.1,
                    resource: d.resource,
                    location,
                    read: d.read,
                    write: d.write,
                    filter_samplers: None,
                })
            })
            .collect()
    }

    fn instruction(&mut self, i: &Instruction<'_>, blocks: &mut Vec<Block>) -> Result<(), Error> {
        let opcode = i.opcode();
        let token = i.words[0];
        let flags = token & 0xfff800;
        if opcode == 53 {
            return match token >> 11 {
                0 | 1 => Ok(()), // comments and debug metadata
                3 if self.code.is_empty() && self.immediate.is_empty() => {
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
        let mut r = Reader(&i.words[1..]);
        if matches!(opcode,88..=90 | 92..=104 | 106 | 143 | 155..=162 | 206) {
            if !self.code.is_empty() {
                return Err(Invalid("declaration after executable code".into()));
            }
            if token >> 31 != 0 {
                return Err(Unsupported("extended declaration".into()));
            }
            self.declare(opcode, flags, &mut r)?;
            return r.finish();
        }
        if matches!(blocks.last(),Some(Block::Switch(labels)) if labels.is_empty()) && !matches!(opcode, 6 | 10 | 23) {
            return Err(Invalid("instruction before first switch label".into()));
        }
        let op = if matches!(opcode,45 | 61 | 69 | 72..=74 | 109 | 121 | 127 | 163..=171 | 173) {
            let ext = Extensions::read(token, &mut r)?;
            Op::Memory(Memory::decode(self, opcode, flags, ext, &mut r)?)
        } else if matches!(opcode, 70 | 71 | 126 | 128) {
            return Err(Unsupported("comparison sample or comparison gather".into()));
        } else if token >> 31 != 0 {
            return Err(Unsupported("extended non-resource instruction".into()));
        } else if let Some(alu) = Alu::decode(opcode) {
            if matches!(alu, Alu::Ddx | Alu::Ddy | Alu::CoarseX | Alu::CoarseY) && self.stage != ShaderStage::Fragment {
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
                    0x1800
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
                190 if self.stage == ShaderStage::Compute && flags == 0x1800 => Op::GroupBarrier,
                190 => return Err(Unsupported(format!("sync scope {flags:#x}"))),
                123 | 125 => return Err(Unsupported("fine derivatives".into())),
                105 => return Err(Unsupported("indexable temporary arrays".into())),
                178 | 179 => return Err(Unsupported("UAV append/consume counter".into())),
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

    fn declare(&mut self, op: u32, flags: u32, r: &mut Reader<'_>) -> Result<(), Error> {
        match op {
            92..=94 | 143 | 206 if self.stage == ShaderStage::Geometry => self.geometry.declare(op, flags, r)?,
            92..=94 | 143 | 206 => return Err(Invalid("geometry declaration outside geometry shader".into())),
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
                        if op == 158 && flags & 0x0080_0000 != 0 {
                            return Err(Unsupported("structured UAV with order-preserving counter".into()));
                        }
                        controls(flags, 0)?;
                        let resource = if matches!(op, 158 | 162) {
                            Resource::StructuredBuffer { stride: stride(r.word()?)? }
                        } else {
                            Resource::RawBuffer
                        };
                        (a.handle(if op <= 158 { Class::Uav } else { Class::Srv })?, resource)
                    }
                    _ => unreachable!(),
                };
                if self.resources.insert(key, Decl { resource, returns, read: false, write: false }).is_some() {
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
            (_, Local::Vertex(..)) | (ShaderStage::Geometry, Local::Input(_)) => {
                return Err(Invalid(format!("invalid primitive input {local:?}")))
            }
            _ => local,
        };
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
        let Reg::Local(local @ (Local::Temp(_) | Local::Output(_) | Local::Depth)) = a.reg else {
            return Err(Invalid(format!("invalid destination {:?}", a.reg)));
        };
        let mask = a.mask()?;
        self.local(local, mask)?;
        *self.written.entry(local).or_default() |= mask;
        Ok(Some(Dest { local, mask }))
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
            _ => return Err(Invalid(format!("invalid value source {:?}", a.reg))),
        };
        if let Some(Index { relative: Some((local, lane)), .. }) = index {
            self.local(local, 1 << lane)?;
        }
        Ok(a)
    }

    pub fn access(&mut self, key: Key, read: bool, write: bool) -> Result<&Decl, Error> {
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
