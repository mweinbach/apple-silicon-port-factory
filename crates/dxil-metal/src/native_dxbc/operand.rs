//! Decode each operand inside its own instruction boundary. The register
//! file is typeless. A source swizzle selects lanes before a destination mask
//! is applied, even for a sparse write back to the same register.
use super::Error::{Invalid, Unsupported};
use super::{Error, Key};
use crate::DescriptorRangeType as Class;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum IndexReg {
    Temp(u32),
    OutputControlPointId,
    ForkInstanceId,
    JoinInstanceId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Local {
    Temp(u32),
    IndexedTemp(u32, Index),
    /// Internal temporary for repeated static CB reads in one arithmetic run.
    ConstantValue(u32, u32),
    Input(u32),
    Vertex(u32, u32),
    PrimitiveId,
    GsInstanceId,
    OutputControlPointId,
    ForkInstanceId,
    JoinInstanceId,
    DomainLocation,
    Output(u32),
    IndexedOutput(u32, IndexReg, u8),
    Depth,
    Dispatch,
    Group,
    Thread,
    Flat,
}

impl Local {
    pub fn name(self) -> String {
        match self {
            Self::Temp(i) => format!("r{i}"),
            Self::IndexedTemp(..) => unreachable!("indexed temp is emitted via selected/assign"),
            Self::ConstantValue(slot, vector) => format!("pf_b{slot}_v{vector}"),
            Self::Input(i) => format!("v{i}"),
            Self::Vertex(v, i) => format!("v{i}[{v}]"),
            Self::PrimitiveId => "uint4(primitiveID)".into(),
            Self::GsInstanceId => "uint4(gsInstanceID)".into(),
            Self::OutputControlPointId => "uint4(pointID)".into(),
            Self::ForkInstanceId => "uint4(forkInstanceID)".into(),
            Self::JoinInstanceId => "uint4(joinInstanceID)".into(),
            Self::DomainLocation => "vDomain".into(),
            Self::Output(i) => format!("o{i}"),
            Self::IndexedOutput(..) => unreachable!("indexed output is emitted via assign"),
            Self::Depth => "depth_out".into(),
            Self::Dispatch => "dispatch_id".into(),
            Self::Group => "group_id".into(),
            Self::Thread => "thread_id".into(),
            Self::Flat => "flat_id".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Index {
    pub base: u32,
    pub relative: Option<(IndexReg, u8)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reg {
    Local(Local),
    Literal([u32; 4]),
    Constant(u32, Index),
    ImmediateBuffer(Index),
    InputControlPoint(Index, u32),
    OutputControlPoint(Index, u32),
    PatchConstant(Index),
    Handle(Key),
    Shared(u32),
    Stream(u32),
    Null,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Select {
    None,
    Scalar,
    Mask(u8),
    Swizzle([u8; 4]),
    One(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Modifier {
    None,
    Neg,
    Abs,
    AbsNeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Operand {
    pub reg: Reg,
    pub select: Select,
    pub modifier: Modifier,
}

impl Operand {
    pub fn plain(self) -> Result<(), Error> {
        if self.modifier != Modifier::None {
            return Err(Invalid("unexpected operand modifier".into()));
        }
        Ok(())
    }

    pub fn mask(self) -> Result<u8, Error> {
        self.plain()?;
        match self.select {
            Select::Mask(mask @ 1..=15) => Ok(mask),
            Select::Scalar if matches!(
                self.reg,
                Reg::Local(
                    Local::Depth
                        | Local::Flat
                        | Local::PrimitiveId
                        | Local::GsInstanceId
                        | Local::OutputControlPointId
                        | Local::ForkInstanceId
                        | Local::JoinInstanceId
                )
            ) => Ok(1),
            _ => Err(Invalid(format!("expected a write mask on {:?}", self.reg))),
        }
    }

    pub fn lanes(self) -> Result<[u8; 4], Error> {
        match self.select {
            Select::Swizzle(v) => Ok(v),
            Select::One(i) => Ok([i; 4]),
            Select::Scalar => Ok([0; 4]),
            Select::Mask(0) if matches!(self.reg, Reg::Literal(_)) => Ok([0, 1, 2, 3]),
            _ => Err(Invalid(format!("expected source swizzle on {:?}", self.reg))),
        }
    }

    pub fn handle(self, class: Class) -> Result<Key, Error> {
        self.plain()?;
        match self.reg {
            Reg::Handle(k) if k.0 == class => Ok(k),
            _ => Err(Invalid(format!("expected {class:?}, found {:?}", self.reg))),
        }
    }
}

pub(super) struct Reader<'a>(pub &'a [u32]);

impl Reader<'_> {
    pub fn word(&mut self) -> Result<u32, Error> {
        let (&next, tail) = self.0.split_first().ok_or_else(|| Invalid("truncated instruction operand".into()))?;
        self.0 = tail;
        Ok(next)
    }

    pub fn finish(&self) -> Result<(), Error> {
        if !self.0.is_empty() {
            return Err(Invalid(format!("{} extra instruction words", self.0.len())));
        }
        Ok(())
    }

    pub fn operand(&mut self) -> Result<Operand, Error> {
        self.decode(false)
    }

    fn decode(&mut self, nested: bool) -> Result<Operand, Error> {
        let token = self.word()?;
        let select = match token & 3 {
            0 => Select::None,
            1 => Select::Scalar,
            2 => match (token >> 2) & 3 {
                0 => Select::Mask(((token >> 4) & 15) as u8),
                1 => Select::Swizzle(std::array::from_fn(|i| ((token >> (4 + 2 * i)) & 3) as u8)),
                2 => Select::One(((token >> 4) & 3) as u8),
                _ => return Err(Invalid("reserved component selection".into())),
            },
            _ => return Err(Unsupported("N-component operand".into())),
        };
        let modifier = if token >> 31 == 0 {
            Modifier::None
        } else {
            let ext = self.word()?;
            if ext & !0xc0 != 1 {
                return Err(Unsupported(format!("extended operand {ext:#010x} (modifier, precision or indexing)")));
            }
            match (ext >> 6) & 3 {
                0 => Modifier::None,
                1 => Modifier::Neg,
                2 => Modifier::Abs,
                _ => Modifier::AbsNeg,
            }
        };
        let kind = (token >> 12) & 0xff;
        let dimensions = (token >> 20) & 3;
        let expected = match kind {
            1 if dimensions == 2 => 2,
            3 | 8 | 25 | 26 => 2,
            0..=2 | 6 | 7 | 9 | 16 | 27 | 30 | 31 => 1,
            4 | 11..=13 | 22..=24 | 28 | 32..=34 | 36 | 37 => 0,
            _ => return Err(Unsupported(format!("operand register file {kind}"))),
        };
        if dimensions != expected {
            return Err(Invalid(format!("register file {kind} expects {expected} indices, found {dimensions}")));
        }
        if (token & 0x7fff_ffff) >> (22 + 3 * dimensions) != 0 {
            return Err(Invalid("reserved index bits".into()));
        }
        let mut indices = [Index::default(); 2];
        for i in 0..dimensions {
            let repr = (token >> (22 + 3 * i)) & 7;
            if repr > 4 {
                return Err(Invalid(format!("reserved index encoding {repr}")));
            }
            if !matches!(repr, 0 | 2 | 3) {
                return Err(Unsupported(format!("index encoding {repr}")));
            }
            let base = if repr == 2 { 0 } else { self.word()? };
            let relative = if repr == 0 {
                None
            } else {
                if nested || !matches!((kind, i), (2, 0) | (3, 1) | (8, 1) | (9, 0) | (25, 0) | (26, 0) | (27, 0)) {
                    return Err(Unsupported(format!("relative addressing of register file {kind}, index {i}")));
                }
                let rel = self.decode(true)?;
                rel.plain()?;
                let reg = match rel.reg {
                    Reg::Local(Local::Temp(n)) => IndexReg::Temp(n),
                    Reg::Local(Local::OutputControlPointId) => IndexReg::OutputControlPointId,
                    Reg::Local(Local::ForkInstanceId) => IndexReg::ForkInstanceId,
                    Reg::Local(Local::JoinInstanceId) => IndexReg::JoinInstanceId,
                    _ => return Err(Invalid("relative index must use a temporary or phase instance register".into())),
                };
                let lanes = rel.lanes()?;
                if lanes != [lanes[0]; 4] {
                    return Err(Invalid("relative index must select one component".into()));
                }
                Some((reg, lanes[0]))
            };
            indices[i as usize] = Index { base, relative };
        }
        let slot = indices[0].base;
        let reg = match kind {
            0 => Reg::Local(Local::Temp(slot)),
            1 if dimensions == 2 => Reg::Local(Local::Vertex(slot, indices[1].base)),
            1 => Reg::Local(Local::Input(slot)),
            2 => Reg::Local(match indices[0].relative {
                Some((r, l)) => Local::IndexedOutput(indices[0].base, r, l),
                None => Local::Output(slot),
            }),
            3 => Reg::Local(Local::IndexedTemp(slot, indices[1])),
            4 => Reg::Literal(match select {
                Select::Scalar => [self.word()?; 4],
                Select::Mask(0) => [self.word()?, self.word()?, self.word()?, self.word()?],
                _ => return Err(Invalid("malformed immediate32".into())),
            }),
            6 => Reg::Handle((Class::Sampler, slot)),
            7 => Reg::Handle((Class::Srv, slot)),
            8 => Reg::Constant(slot, indices[1]),
            9 => Reg::ImmediateBuffer(indices[0]),
            11 => Reg::Local(Local::PrimitiveId),
            12 => Reg::Local(Local::Depth),
            13 => Reg::Null,
            16 => Reg::Stream(slot),
            22 => Reg::Local(Local::OutputControlPointId),
            23 => Reg::Local(Local::ForkInstanceId),
            24 => Reg::Local(Local::JoinInstanceId),
            25 => Reg::InputControlPoint(indices[0], indices[1].base),
            26 => Reg::OutputControlPoint(indices[0], indices[1].base),
            27 => Reg::PatchConstant(indices[0]),
            28 => Reg::Local(Local::DomainLocation),
            30 => Reg::Handle((Class::Uav, slot)),
            31 => Reg::Shared(slot),
            32 => Reg::Local(Local::Dispatch),
            33 => Reg::Local(Local::Group),
            34 => Reg::Local(Local::Thread),
            36 => Reg::Local(Local::Flat),
            37 => Reg::Local(Local::GsInstanceId),
            _ => unreachable!("checked register file"),
        };
        Ok(Operand { reg, select, modifier })
    }
}

/// Extended opcode words may describe a signed immediate texel offset and
/// redundant resource dimension / return types. Cross-check those against
/// the declaration rather than losing an addressing mode.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Extensions {
    pub offset: Option<[i32; 3]>,
    pub dimension: Option<(u32, u32)>,
    pub returns: Option<u32>,
}

impl Extensions {
    pub fn read(mut token: u32, r: &mut Reader<'_>) -> Result<Self, Error> {
        let mut e = Self::default();
        while token >> 31 != 0 {
            token = r.word()?;
            let v = token & 0x7fff_ffff;
            match v & 63 {
                1 if e.offset.is_none() && v & !0x1ffe01 == 0 => {
                    e.offset = Some(std::array::from_fn(|i| {
                        let n = ((v >> (9 + 4 * i)) & 15) as i32;
                        (n ^ 8) - 8
                    }));
                }
                2 if e.dimension.is_none() && v & !0x7fffc2 == 0 => e.dimension = Some(((v >> 6) & 31, v >> 11)),
                3 if e.returns.is_none() && v & !0x3fffc3 == 0 => e.returns = Some(v >> 6),
                _ => return Err(Unsupported(format!("duplicate or unknown extended opcode {token:#010x}"))),
            }
        }
        Ok(e)
    }
}
