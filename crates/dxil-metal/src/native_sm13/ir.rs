//! Register IR. Keep original offsets through validation, liveness and MSL.
use super::*;
use std::collections::BTreeMap;

pub(super) type Masks = BTreeMap<Register, u8>;

pub(super) struct Program {
    pub version: Version,
    pub declarations: BTreeMap<Register, Io>,
    pub samplers: BTreeMap<u16, Dimension>,
    pub definitions: BTreeMap<Register, [u32; 4]>,
    pub code: Vec<Instruction>,
    pub end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sampling {
    Implicit,
    Project,
    Bias,
    Level,
    Grad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Mov,
    Add,
    Sub,
    Mad,
    Mul,
    Rcp,
    Rsq,
    Dp3,
    Dp4,
    Min,
    Max,
    Slt,
    Sge,
    Exp,
    ExpParts,
    Log,
    Lit,
    Dst,
    Lrp,
    Frc,
    Matrix { width: u8, rows: u8 },
    Pow,
    Crs,
    Abs,
    Nrm,
    SinCos,
    Cnd,
    Cmp,
    Dp2Add,
    Dsx,
    Dsy,
    TexCoord,
    Sample(Sampling),
    Kill,
    Phase,
    If,
    IfCompare(u8),
    Else,
    EndIf,
    Rep,
    EndRep,
}
impl Op {
    pub fn flow(self) -> bool {
        matches!(
            self,
            Self::Phase
                | Self::If
                | Self::IfCompare(_)
                | Self::Else
                | Self::EndIf
                | Self::Rep
                | Self::EndRep
        )
    }
    pub fn derivatives(self) -> bool {
        matches!(
            self,
            Self::Dsx
                | Self::Dsy
                | Self::Sample(Sampling::Implicit | Sampling::Project | Sampling::Bias)
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Dest {
    pub reg: Register,
    pub mask: u8,
    pub saturate: bool,
    pub shift: i8,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Source {
    pub reg: Register,
    pub swizzle: u8,
    pub modifier: u8,
    /// a0 component for a relative constant access.
    pub relative: Option<u8>,
}
impl Source {
    pub fn plain(reg: Register) -> Self {
        Self {
            reg,
            swizzle: 0xe4,
            modifier: 0,
            relative: None,
        }
    }
    pub fn component(self, lane: u8) -> u8 {
        (self.swizzle >> (2 * lane)) & 3
    }
    fn read_mask(self, lanes: u8) -> u8 {
        let mut mask = 0;
        for i in 0..4 {
            if lanes & (1 << i) != 0 {
                mask |= 1 << self.component(i);
            }
        }
        // ps_1_4 projective division uses the original z or w before selection.
        mask | match self.modifier {
            9 => 4,
            10 => 8,
            _ => 0,
        }
    }
}

#[derive(Debug)]
pub(super) struct Instruction {
    pub at: usize,
    pub op: Op,
    pub dst: Option<Dest>,
    pub src: Vec<Source>,
    /// Second half of an SM1 RGB/alpha pair. Both read the pre-pair registers.
    pub coissued: bool,
}

impl Instruction {
    pub fn new(at: usize, op: Op, dst: Option<Dest>, src: Vec<Source>) -> Self {
        Self {
            at,
            op,
            dst,
            src,
            coissued: false,
        }
    }

    pub fn can_pair(&self, other: &Self) -> bool {
        use Op::*;
        let lane = |i: &Self| match (i.op, i.dst?) {
            (Mov | Add | Sub | Mad | Mul | Lrp | Cmp | Dp3, d)
                if matches!(d.reg, Register::Temp(_)) && d.mask == 7 =>
            {
                Some(false)
            }
            (Mov | Add | Sub | Mad | Mul | Lrp | Cmp, d)
                if matches!(d.reg, Register::Temp(_)) && d.mask == 8 =>
            {
                Some(true)
            }
            _ => None,
        };
        !self.coissued && matches!((lane(self), lane(other)), (Some(a), Some(b)) if a != b)
    }

    /// Components consumed before the source swizzle. Used for both definite
    /// assignment and link requirements (e.g. a 2D TEX does not read t0.zw).
    pub fn reads(&self, program: &Program) -> Vec<(Register, u8)> {
        use Op::*;
        use Register::*;
        let mask = self.dst.map_or(15, |d| d.mask);
        let mut reads = Vec::new();
        for (n, &s) in self.src.iter().enumerate() {
            let lanes = match self.op {
                Rcp | Rsq | Exp | ExpParts | Log | Pow | SinCos | If | IfCompare(_) | Rep => 1,
                Dp3 | Crs => 7,
                Dp4 => 15,
                Nrm => 7 | (mask & 8),
                Lit => 11,
                Dst => {
                    if n == 0 {
                        6
                    } else {
                        10
                    }
                }
                Dp2Add => {
                    if n == 2 {
                        1
                    } else {
                        3
                    }
                }
                Kill => {
                    if program.version.major == 1 {
                        7
                    } else {
                        15
                    }
                }
                TexCoord if program.version.early_pixel() => 7,
                Matrix { width, .. } => (1 << width) - 1,
                Sample(mode) => {
                    let Sampler(slot) = self.src[1].reg else {
                        unreachable!()
                    };
                    let coords = if program.samplers[&slot] == Dimension::D2 {
                        3
                    } else {
                        7
                    };
                    if n == 1 {
                        15
                    } else if n == 0
                        && matches!(mode, Sampling::Project | Sampling::Bias | Sampling::Level)
                    {
                        coords | 8
                    } else {
                        coords
                    }
                }
                _ => mask,
            };
            if let Some(lane) = s.relative {
                reads.push((Address, 1 << lane));
            }
            reads.push((s.reg, s.read_mask(lanes)));
        }
        reads
    }
}

impl Program {
    pub fn is_output(&self, r: Register) -> bool {
        use Register::*;
        matches!(r, Position | Color(_) | Output(_) | Target(_) | Depth)
            || (!self.version.vertex() && self.version.major == 1 && r == Temp(0))
    }

    pub fn is_input(&self, r: Register) -> bool {
        use Register::*;
        matches!(r, Input(_) | Coord(_) | VPos | VFace)
            || matches!(r, Texture(_)) && !self.version.early_pixel()
    }

    pub fn io(&self, register: Register, mask: u8) -> Io {
        use Register::*;
        let semantic = match register {
            Position => Some(Semantic::POSITION),
            Color(n) | Target(n) => Some(Semantic::color(n as u8)),
            Temp(0) => Some(Semantic::color(0)),
            Depth => Some(Semantic {
                usage: 12,
                index: 0,
            }),
            Input(n) if !self.version.vertex() && self.version.major < 3 => {
                Some(Semantic::color(n as u8))
            }
            Coord(n) | Texture(n) => Some(Semantic::texcoord(n as u8)),
            Output(n) if self.version.major < 3 => Some(Semantic::texcoord(n as u8)),
            _ => self.declarations.get(&register).and_then(|d| d.semantic),
        };
        Io {
            register,
            semantic,
            mask,
        }
    }
}
