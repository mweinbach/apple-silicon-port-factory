//! Resource operations have different address and result swizzles. Record the
//! view kind and used lanes here, before constructing Metal access expressions.
use super::ir::{controls, Dest, Program};
use super::operand::{Extensions, Operand, Reader, Reg, Select};
use super::Error::{Invalid, Unsupported};
use super::{Error, Key, Resource, Scalar};
use crate::{DescriptorRangeType as Class, ShaderStage};

#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    Binding(Key),
    Shared(u32),
}

#[derive(Debug)]
pub(super) enum Sample {
    Implicit,
    Level(Operand),
    Grad(Operand, Operand),
    Bias(Operand),
    Gather(u8, Option<Operand>),
    Compare { reference: Operand, level_zero: bool },
    GatherCompare { reference: Operand, offset: Option<Operand> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AtomicOp {
    And,
    Or,
    Xor,
    Add,
    IMax,
    IMin,
    UMax,
    UMin,
    Exch,
    CmpStore,
}

#[derive(Debug)]
pub(super) enum Action {
    Load { coord: Operand, member: Option<Operand> },
    Store { coord: Operand, member: Option<Operand>, mask: u8, value: Operand },
    Sample { coord: Operand, sampler: Key, mode: Sample },
    TextureSize { mip: Operand, mode: u32 },
    BufferSize,
    Atomic { op: AtomicOp, coord: Operand, compare: Option<Operand>, value: Operand },
    Counter { increment: bool },
}

#[derive(Debug)]
pub(super) struct Memory {
    pub target: Target,
    pub resource: Resource,
    pub offset: [i32; 2],
    pub result: Option<(Dest, [u8; 4])>,
    pub action: Action,
}

impl Resource {
    pub(super) fn dimension(self) -> (u32, u32) {
        match self {
            Self::TypedBuffer(_) => (1, 0),
            Self::Texture2D(_) => (3, 0),
            Self::TextureCube(_) => (6, 0),
            Self::Texture2DArray(_) => (8, 0),
            Self::RawBuffer => (11, 0),
            Self::StructuredBuffer { stride } => (12, stride),
            _ => (0, 0),
        }
    }

    pub(super) fn texture(self) -> bool {
        matches!(self, Self::Texture2D(_) | Self::Texture2DArray(_) | Self::TextureCube(_))
    }

    pub(super) fn coord_mask(self) -> u8 {
        match self {
            Self::Texture2D(_) => 3,
            Self::Texture2DArray(_) | Self::TextureCube(_) => 7,
            _ => 1,
        }
    }
}

impl Memory {
    pub fn decode(p: &mut Program, op: u32, flags: u32, ext: Extensions, r: &mut Reader<'_>) -> Result<Self, Error> {
        controls(flags, if op == 61 { 0x1800 } else { 0 })?;
        if matches!(op, 178 | 179) {
            if ext.offset.is_some() || ext.dimension.is_some() || ext.returns.is_some() {
                return Err(Invalid("unexpected extension on UAV counter operation".into()));
            }
            let dst = p.dest(r.operand()?, true)?;
            if dst.is_some_and(|d| d.mask.count_ones() != 1) {
                return Err(Invalid("UAV counter destination must select one lane".into()));
            }
            let handle = r.operand()?;
            handle.plain()?;
            if handle.select != Select::None {
                return Err(Invalid("unexpected component selection on UAV counter handle".into()));
            }
            let key = handle.handle(Class::Uav)?;
            let stage = p.stage;
            let resource = {
                let d = p.access(key, true, true)?;
                let Resource::StructuredBuffer { stride } = d.resource else {
                    return Err(Invalid("UAV counter requires a structured UAV".into()));
                };
                if !matches!(stage, ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment) {
                    return Err(Unsupported("UAV counter in linked pre-raster stage".into()));
                }
                if stride == 256 {
                    return Err(Unsupported(
                        "256-byte counter UAV may encode NVAPI shader extensions (unknown extension slot)".into(),
                    ));
                }
                d.counter = true;
                d.resource
            };
            return Ok(Self {
                target: Target::Binding(key),
                resource,
                offset: [0, 0],
                result: dst.map(|d| (d, [0, 1, 2, 3])),
                action: Action::Counter { increment: op == 178 },
            });
        }
        if matches!(op, 169..=177 | 180..=189) {
            if ext.offset.is_some() || ext.dimension.is_some() || ext.returns.is_some() {
                return Err(Invalid("unexpected extension on atomic operation".into()));
            }
            let has_ret = op >= 180;
            let dst = if has_ret {
                let d = p.dest(r.operand()?, true)?;
                if d.is_some_and(|d| d.mask.count_ones() != 1) {
                    return Err(Invalid("atomic destination must select one lane".into()));
                }
                d
            } else {
                None
            };
            let handle = r.operand()?;
            handle.plain()?;
            if !matches!(handle.select, Select::None | Select::Mask(1)) {
                return Err(Invalid("unexpected component selection on atomic handle".into()));
            }
            let (target, resource) = match handle.reg {
                Reg::Handle(key @ (Class::Uav, _)) => {
                    let d = p.access(key, true, true)?;
                    if !matches!(d.resource, Resource::RawBuffer | Resource::StructuredBuffer { .. }) {
                        return Err(Unsupported("typed/texture atomics".into()));
                    }
                    d.atomic = true;
                    (Target::Binding(key), d.resource)
                }
                Reg::Shared(id) => {
                    let g = p.shared.get_mut(&id).ok_or_else(|| Invalid(format!("undeclared g{id}")))?;
                    g.atomic = true;
                    (
                        Target::Shared(id),
                        g.stride.map_or(Resource::RawBuffer, |stride| Resource::StructuredBuffer { stride }),
                    )
                }
                _ => return Err(Invalid(format!("invalid atomic operand {:?}", handle.reg))),
            };
            let atomic_op = match op {
                169 | 181 => AtomicOp::And,
                170 | 182 => AtomicOp::Or,
                171 | 183 => AtomicOp::Xor,
                172 | 185 => AtomicOp::CmpStore,
                173 | 180 => AtomicOp::Add,
                174 | 186 => AtomicOp::IMax,
                175 | 187 => AtomicOp::IMin,
                176 | 188 => AtomicOp::UMax,
                177 | 189 => AtomicOp::UMin,
                184 => AtomicOp::Exch,
                _ => unreachable!(),
            };
            let mask = if resource == Resource::RawBuffer { 1 } else { 3 };
            let coord = p.source(r, mask)?;
            let compare = if matches!(op, 172 | 185) { Some(p.source(r, 1)?) } else { None };
            let value = p.source(r, 1)?;
            return Ok(Self {
                target,
                resource,
                offset: [0, 0],
                result: dst.map(|d| (d, [0, 1, 2, 3])),
                action: Action::Atomic { op: atomic_op, coord, compare, value },
            });
        }
        let write = matches!(op, 164 | 166 | 168);
        let dst = if write { None } else { p.dest(r.operand()?, false)? };
        // For stores the handle is the destination, for loads it follows
        // the address (including the structured member's byte offset).
        let first = r.operand()?;
        let coord = if op == 121 {
            None
        } else if write {
            Some(r.operand()?)
        } else {
            Some(first)
        };
        let member = if matches!(op, 167 | 168) { Some(p.source(r, 1)?) } else { None };
        let programmable = if matches!(op, 127 | 128) { Some(p.source(r, 3)?) } else { None };
        let handle = if write || op == 121 { first } else { r.operand()? };
        handle.plain()?;
        let (target, resource, returns, uav) = match handle.reg {
            Reg::Handle(key @ (Class::Srv | Class::Uav, _)) => {
                let d = p.access(key, !write, write)?;
                (Target::Binding(key), d.resource, d.returns, key.0 == Class::Uav)
            }
            Reg::Shared(id) => {
                let g = p.shared.get_mut(&id).ok_or_else(|| Invalid(format!("undeclared g{id}")))?;
                (
                    Target::Shared(id),
                    g.stride.map_or(Resource::RawBuffer, |stride| Resource::StructuredBuffer { stride }),
                    None,
                    true,
                )
            }
            _ => return Err(Invalid(format!("invalid resource operand {:?}", handle.reg))),
        };
        if let Some(dim) = ext.dimension {
            if dim != resource.dimension() {
                return Err(Invalid(format!("extended dimension {dim:?} disagrees with {resource:?}")));
            }
        }
        if let Some(t) = ext.returns {
            // Untyped raw and structured loads use MIXED followed by UNUSED.
            if !returns.map_or(matches!(t, 0x9996 | 0x6666), |v| t == v) {
                return Err(Invalid(format!("extended return type {t:#x} disagrees with {resource:?}")));
            }
        }
        let [x, y, z] = ext.offset.unwrap_or_default();
        let cube = matches!(resource, Resource::TextureCube(_));
        if cube && (ext.offset.is_some() || matches!(op, 45 | 127 | 128)) {
            return Err(Invalid("cube SRVs cannot use ld or texel offsets".into()));
        }
        if ext.offset.is_some() && (!resource.texture() || !matches!(op, 45 | 69..=74 | 109 | 126) || z != 0) {
            return Err(Unsupported(format!("texel offset {:?} on {resource:?}", ext.offset)));
        }
        let result = dst.map(|d| handle.lanes().map(|s| (d, s))).transpose()?;
        let bad = || Invalid(format!("instruction incompatible with {target:?} ({resource:?})"));
        let action = match op {
            45 | 163 | 165 | 167 => {
                let valid = match op {
                    45 => !uav && (resource.texture() || matches!(resource, Resource::TypedBuffer(_))),
                    163 => uav && (resource.texture() || matches!(resource, Resource::TypedBuffer(_))),
                    165 => resource == Resource::RawBuffer,
                    _ => matches!(resource, Resource::StructuredBuffer { .. }),
                };
                if !valid {
                    return Err(bad());
                }
                if op == 45 {
                    if let Target::Binding(key) = target {
                        let d = p.access(key, true, false)?;
                        if d.comparison {
                            return Err(Unsupported("mixing comparison and ordinary access on the same texture".into()));
                        }
                        d.non_comparison = true;
                    }
                }
                let mask = resource.coord_mask() | if op == 45 && resource.texture() { 8 } else { 0 };
                Action::Load { coord: p.value(coord.unwrap(), mask)?, member }
            }
            164 | 166 | 168 => {
                let valid = match op {
                    164 => resource.texture() || matches!(resource, Resource::TypedBuffer(_)),
                    166 => resource == Resource::RawBuffer,
                    _ => matches!(resource, Resource::StructuredBuffer { .. }),
                };
                if !uav || !valid {
                    return Err(bad());
                }
                let mask = handle.mask()?;
                if (op == 164 && mask != 15) || !matches!(mask, 1 | 3 | 7 | 15) {
                    return Err(Invalid(format!("invalid store mask {mask:#x}")));
                }
                Action::Store {
                    coord: p.value(coord.unwrap(), resource.coord_mask())?,
                    member,
                    mask,
                    value: p.source(r, mask)?,
                }
            }
            69..=74 | 109 | 126..=128 => {
                if uav || !resource.texture() {
                    return Err(bad());
                }
                if !matches!(
                    resource,
                    Resource::Texture2D(Scalar::Float)
                        | Resource::Texture2DArray(Scalar::Float)
                        | Resource::TextureCube(Scalar::Float)
                ) {
                    return Err(Unsupported(format!("sampling {resource:?}")));
                }
                if matches!(op, 69 | 70 | 74) && p.stage != ShaderStage::Fragment {
                    return Err(Unsupported("implicit LOD outside pixel stage".into()));
                }
                let compare = matches!(op, 70 | 71 | 126 | 128);
                if let Target::Binding(key) = target {
                    let d = p.access(key, true, false)?;
                    if (compare && d.non_comparison) || (!compare && d.comparison) {
                        return Err(Unsupported("mixing comparison and ordinary access on the same texture".into()));
                    }
                    if compare {
                        d.comparison = true;
                    } else {
                        d.non_comparison = true;
                    }
                }
                let s = r.operand()?;
                let sampler = s.handle(Class::Sampler)?;
                {
                    let sd = p.access(sampler, true, false)?;
                    if (compare && sd.non_comparison) || (!compare && sd.comparison) {
                        return Err(Unsupported("mixing comparison and ordinary access on the same sampler".into()));
                    }
                    if compare {
                        sd.comparison = true;
                    } else {
                        sd.non_comparison = true;
                    }
                }
                let mode = match op {
                    69 => Sample::Implicit,
                    70 | 71 => {
                        if s.select != Select::None {
                            return Err(Invalid("unexpected component selection on comparison sampler".into()));
                        }
                        Sample::Compare { reference: p.source(r, 1)?, level_zero: op == 71 }
                    }
                    72 => Sample::Level(p.source(r, 1)?),
                    73 => {
                        let mask = if cube { 7 } else { 3 };
                        Sample::Grad(p.source(r, mask)?, p.source(r, mask)?)
                    }
                    74 => Sample::Bias(p.source(r, 1)?),
                    109 | 127 => {
                        let Select::One(channel) = s.select else {
                            return Err(Invalid("gather4 requires a sampler channel".into()));
                        };
                        Sample::Gather(channel, programmable)
                    }
                    126 | 128 => {
                        if !matches!(s.select, Select::None | Select::One(0)) {
                            return Err(Invalid("gather4_c requires default or .x sampler channel".into()));
                        }
                        Sample::GatherCompare { reference: p.source(r, 1)?, offset: programmable }
                    }
                    _ => unreachable!(),
                };
                Action::Sample { coord: p.value(coord.unwrap(), resource.coord_mask())?, sampler, mode }
            }
            61 => {
                if !resource.texture() || flags >> 11 == 3 {
                    return Err(bad());
                }
                Action::TextureSize { mip: p.value(coord.unwrap(), 1)?, mode: flags >> 11 }
            }
            121 if !resource.texture() && matches!(target, Target::Binding(_)) => Action::BufferSize,
            _ => return Err(bad()),
        };
        Ok(Self { target, resource, offset: [x, y], result, action })
    }
}
